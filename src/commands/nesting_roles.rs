use crate::document::{ArtworkNestingRole, Document};
use std::sync::atomic::AtomicBool;

pub(super) fn create_cutout(
    document: &mut Document,
    ids: &[u64],
    cancel: Option<&AtomicBool>,
) -> Result<u64, String> {
    use crate::document::{ArtworkProcessingPolicy, Geometry, LayerMode};
    if document.version < 32 || ids.len() < 2 || ids.len() > 256 {
        return Err("Select an outer boundary and its inner cut-outs in a current project".into());
    }
    let sources: Vec<_> = ids
        .iter()
        .map(|id| {
            document
                .objects
                .iter()
                .find(|o| o.id == *id)
                .ok_or("Cut-out source is missing")
        })
        .collect::<Result<_, _>>()?;
    let first = sources[0];
    if sources.iter().any(|o| {
        o.location != first.location
            || o.layer_id != first.layer_id
            || o.nesting_role != ArtworkNestingRole::Material
            || !o.visible
            || !o.processing_assigned
            || matches!(o.geometry, Geometry::Image { .. } | Geometry::Curve { .. })
            || !o.manual_bridge_anchors.is_empty()
            || o.processing_policy == ArtworkProcessingPolicy::ReferenceOnly
            || o.processing_policy == ArtworkProcessingPolicy::FillOnly
    }) || document
        .groups
        .iter()
        .any(|g| g.member_ids.iter().any(|id| ids.contains(id)))
        || document
            .linked_artwork
            .iter()
            .any(|l| l.endpoint_ids().iter().any(|id| ids.contains(id)))
    {
        return Err(
            "Cut-out boundaries must be independent material on the same Page and Line layer"
                .into(),
        );
    }
    let layer = document
        .layer(first.layer_id)
        .ok_or("Cut-out layer is missing")?;
    if !layer.is_processing_output()
        || layer
            .program
            .stages()
            .iter()
            .any(|s| s.enabled && s.recipe.mode != LayerMode::Line)
    {
        return Err("A usable cut-out requires an enabled Line cutting program".into());
    }
    crate::nesting_host::validate_cutout_program(&layer.program)?;
    let stopped = AtomicBool::new(false);
    let stop = cancel.unwrap_or(&stopped);
    let paths: Vec<_> = sources.iter().map(|o| o.path()).collect();
    if paths.iter().map(|p| p.elements().len()).sum::<usize>()
        > crate::document::MAX_PATH_OPERATIONS
    {
        return Err("Cut-out source exceeds the path operation budget".into());
    }
    use kurbo::Shape;
    for object in &sources {
        let regions = crate::nesting_host::validate_stock_regions(object, stop)?;
        if regions.len() != 1 || !regions[0].holes.is_empty() {
            return Err("Each selected cut-out boundary must be one closed contour".into());
        }
    }
    let outer = (0..paths.len())
        .max_by(|a, b| paths[*a].area().abs().total_cmp(&paths[*b].area().abs()))
        .unwrap();
    let retained_id = sources[outer].id;
    let provenance = sources
        .iter()
        .flat_map(|o| o.effective_imported_sources())
        .collect::<Vec<_>>();
    let mut path = kurbo::BezPath::new();
    for index in (0..paths.len())
        .filter(|i| *i != outer)
        .chain(std::iter::once(outer))
    {
        super::check_cancelled(cancel)?;
        path.extend(paths[index].elements().iter().copied());
    }
    let object = document
        .objects
        .iter_mut()
        .find(|o| o.id == retained_id)
        .unwrap();
    super::replace_path(object, path)?;
    object.content_source = None;
    object.snap_centers = None;
    object.set_imported_contributors(provenance)?;
    object.nesting_role = ArtworkNestingRole::CutoutPart;
    object.processing_policy = ArtworkProcessingPolicy::LineOnly;
    let regions = crate::nesting_host::validate_stock_regions(object, stop)?;
    if regions.len() != 1 || regions[0].holes.len() != ids.len() - 1 {
        return Err(
            "Select one closed outer boundary with strictly contained disjoint holes".into(),
        );
    }
    document
        .objects
        .retain(|o| !ids.contains(&o.id) || o.id == retained_id);
    document.validate()?;
    Ok(retained_id)
}

pub(super) fn set_no_go(
    document: &mut Document,
    ids: &[u64],
    enabled: bool,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    if enabled && document.version < 32 {
        return Err("Use Save As before adding no-go zones to an older project".into());
    }
    for object in document.objects.iter_mut().filter(|o| ids.contains(&o.id)) {
        super::check_cancelled(cancel)?;
        if enabled {
            if !matches!(
                object.nesting_role,
                ArtworkNestingRole::Material | ArtworkNestingRole::NoGo
            ) {
                return Err(
                    "Use independent material artwork, not a follower or cut-out part, as a zone"
                        .into(),
                );
            }
            // Native primitives are simple by construction, including affine ellipses.
            // Re-solving their Bezier proxy topology would add seconds to designation.
            if !matches!(
                object.geometry,
                crate::document::Geometry::Rectangle | crate::document::Geometry::Ellipse
            ) {
                let stopped = AtomicBool::new(false);
                let regions = crate::nesting_host::validate_stock_regions(
                    object,
                    cancel.unwrap_or(&stopped),
                )?;
                if regions.len() != 1 || !regions[0].holes.is_empty() {
                    return Err("A no-go zone requires one solid closed contour".into());
                }
            }
        }
        if !enabled && !object.is_no_go() {
            return Err("Select no-go zones before returning them to artwork".into());
        }
        object.nesting_role = if enabled {
            ArtworkNestingRole::NoGo
        } else {
            ArtworkNestingRole::Material
        };
    }
    document.validate()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::{propose, ArtworkCommand},
        document::Geometry,
    };

    fn fixture() -> (Document, u64, u64) {
        let mut doc = Document::default();
        let piece = doc.add("Part", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let zone = doc.add("Damaged stock", Geometry::Ellipse, [60., 60.], [30., 20.]);
        (doc, piece, zone)
    }

    #[test]
    fn cutout_creation_retains_source_contours_and_real_hole_topology() {
        use kurbo::Shape;
        let mut doc = Document::default();
        let outer = doc.add("Panel", Geometry::Rectangle, [10., 10.], [100., 100.]);
        let hole = doc.add("Waste", Geometry::Ellipse, [30., 30.], [60., 60.]);
        let source = doc.clone();
        let original_area = doc.objects[0].path().area().abs() - doc.objects[1].path().area().abs();
        let result = propose(&doc, &[hole, outer], ArtworkCommand::CreateUsableCutout).unwrap();
        assert_eq!(doc, source);
        assert_eq!(result.selection, vec![outer]);
        assert_eq!(result.document.objects.len(), 1);
        let object = &result.document.objects[0];
        assert_eq!(object.nesting_role, ArtworkNestingRole::CutoutPart);
        let cancel = AtomicBool::new(false);
        crate::nesting_host::validate_stock_regions(object, &cancel).unwrap();
        let regions = crate::nesting_host::box_refresh_regions(object).unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].holes.len(), 1);
        assert!((regions[0].outer.len() as f64) > 0.);
        // Source subpaths retain their exact native outline within floating-point
        // coordinate normalization, rather than passing through a Boolean grid.
        let sum = object.path();
        let mut expected = kurbo::BezPath::new();
        expected.extend(doc.objects[1].path().elements().iter().copied());
        expected.extend(doc.objects[0].path().elements().iter().copied());
        assert_eq!(sum.elements().len(), expected.elements().len());
        for (a, b) in sum.segments().zip(expected.segments()) {
            use kurbo::ParamCurve;
            for t in [0., 0.25, 0.5, 0.75, 1.] {
                assert!(a.eval(t).distance(b.eval(t)) < 1e-11);
            }
        }
        assert!(original_area > 0.);
        let restored: Document =
            serde_json::from_slice(&serde_json::to_vec(&result.document).unwrap()).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored, result.document);
    }

    #[test]
    fn cutout_creation_refuses_ambiguous_and_touching_sources_atomically() {
        let mut doc = Document::default();
        let a = doc.add("A", Geometry::Rectangle, [10., 10.], [100., 100.]);
        let b = doc.add("B", Geometry::Rectangle, [10., 30.], [30., 30.]);
        let before = doc.clone();
        assert!(propose(&doc, &[a, b], ArtworkCommand::CreateUsableCutout).is_err());
        assert_eq!(doc, before);
        doc.objects[1].origin = [150., 150.];
        assert!(propose(&doc, &[a, b], ArtworkCommand::CreateUsableCutout).is_err());
        doc.objects[1].origin = [30., 30.];
        doc.objects[1].nesting_role = ArtworkNestingRole::Follower;
        assert!(propose(&doc, &[a, b], ArtworkCommand::CreateUsableCutout).is_err());
    }

    #[test]
    fn hole_cutting_order_covers_existing_compounds_and_ignores_hidden_sources() {
        let mut doc = Document::default();
        let mut path = kurbo::BezPath::new();
        for rect in [
            kurbo::Rect::new(10., 10., 90., 90.),
            kurbo::Rect::new(25., 25., 75., 75.),
        ] {
            use kurbo::Shape;
            path.extend(rect.to_path(0.001).elements().iter().copied());
        }
        let host = doc.add("Existing compound", Geometry::Rectangle, [0., 0.], [1., 1.]);
        crate::commands::replace_path(&mut doc.objects[0], path).unwrap();
        let inner = doc.add("Nested part", Geometry::Rectangle, [40., 40.], [10., 10.]);
        let cancel = AtomicBool::new(false);
        assert!(crate::nesting_host::source_has_material_holes(&doc.objects[0], &cancel).unwrap());
        let plan = crate::processing::prepare(&doc, &cancel, |_, _| {}).unwrap();
        // The first powered move must belong to the small inner piece even though
        // the ordinary compound was first in source order and optimization is off.
        let first = (0..plan.count)
            .map(|i| plan.motion(i).unwrap())
            .find(|m| m.power > 0)
            .unwrap();
        assert!((40_000..=50_000).contains(&first.end[0]));
        doc.objects[0].nesting_role = ArtworkNestingRole::CutoutPart;
        doc.objects[0].processing_policy = crate::document::ArtworkProcessingPolicy::LineOnly;
        doc.objects[0].visible = false;
        let hidden = crate::processing::prepare(&doc, &cancel, |_, _| {}).unwrap();
        let mut removed = doc.clone();
        removed.objects.retain(|o| o.id != host);
        assert_eq!(
            hidden.data,
            crate::processing::prepare(&removed, &cancel, |_, _| {})
                .unwrap()
                .data
        );
        doc.objects[0].visible = true;
        doc.layers[0].program = doc.layers[0].program.with_global_passes(2).unwrap();
        let error = crate::processing::prepare(&doc, &cancel, |_, _| {}).unwrap_err();
        assert!(error.contains("one global repeat"), "{error}");
        assert!(doc.objects.iter().any(|o| o.id == inner));
    }

    #[test]
    fn no_go_round_trip_preserves_geometry_and_processing_and_rejects_legacy() {
        let (doc, _, zone) = fixture();
        let proposal = propose(&doc, &[zone], ArtworkCommand::SetNoGo { enabled: true }).unwrap();
        let mut expected = doc.clone();
        expected.objects[1].nesting_role = ArtworkNestingRole::NoGo;
        assert_eq!(proposal.document, expected);
        let restored: Document =
            serde_json::from_slice(&serde_json::to_vec(&proposal.document).unwrap()).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored, proposal.document);
        assert_eq!(
            propose(
                &restored,
                &[zone],
                ArtworkCommand::SetNoGo { enabled: false }
            )
            .unwrap()
            .document,
            doc
        );
        let mut old = doc.clone();
        old.version = 31;
        assert!(propose(&old, &[zone], ArtworkCommand::SetNoGo { enabled: true }).is_err());
        let mut invalid = restored;
        invalid.version = 31;
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn no_go_never_emits_even_after_layer_reassignment_and_hidden_zones_block() {
        let (doc, piece, zone) = fixture();
        let mut marked = propose(&doc, &[zone], ArtworkCommand::SetNoGo { enabled: true })
            .unwrap()
            .document;
        let cancel = AtomicBool::new(false);
        // Compare the canonical active-page plan directly with the same document
        // after removing only the no-go reference object.
        let mut only_part = marked.clone();
        only_part.objects.retain(|o| o.id != zone);
        marked
            .assign_layer(&[zone], marked.objects[0].layer_id)
            .unwrap();
        let a = crate::processing::prepare(&marked, &cancel, |_, _| {}).unwrap();
        let b = crate::processing::prepare(&only_part, &cancel, |_, _| {}).unwrap();
        assert_eq!(a.data, b.data);
        let mut zones_only = marked.clone();
        zones_only.objects.retain(|o| o.is_no_go());
        assert!(
            crate::common_line::qualify_document_lines(&zones_only, &cancel)
                .unwrap()
                .is_none()
        );
        assert!(crate::svg_io::object_svg(&marked.objects[1]).is_empty());
        assert!(crate::svg_io::observation_object_svg(&marked.objects[1]).contains("<path"));
        assert!(crate::processing::scope::PreparationScope::Selected {
            roots: [zone].into()
        }
        .resolve(&marked)
        .is_err());
        marked.objects[1].visible = false;
        let capture = crate::nesting_host::capture_document(&marked, 1, &[piece], 0.05).unwrap();
        let settings = crate::nesting_host::NestingSettings {
            destination: crate::nesting_host::NestingDestination::ActivePage,
            ..Default::default()
        };
        let request = capture.request(&settings).unwrap();
        assert_eq!(request.pieces.len(), 1);
        assert_eq!(request.sheets[0].obstacles.len(), 1);
        assert!(crate::nesting_host::capture_document(&marked, 1, &[zone], 0.05).is_err());
    }

    #[test]
    fn no_go_rejects_open_grouped_and_out_of_page_without_mutating_source() {
        let (mut tiny, _, tiny_zone) = fixture();
        tiny.objects[1].size = [1e-8, 1e-8];
        assert!(propose(
            &tiny,
            &[tiny_zone],
            ArtworkCommand::SetNoGo { enabled: true }
        )
        .is_err());
        let (mut doc, piece, zone) = fixture();
        doc.create_group(doc.objects[0].location, "Kit", &[piece, zone])
            .unwrap();
        let saved = doc.clone();
        assert!(propose(&doc, &[zone], ArtworkCommand::SetNoGo { enabled: true }).is_err());
        assert_eq!(doc, saved);
        doc.groups.clear();
        doc.objects[1].origin = [-1., 2.];
        assert!(propose(&doc, &[zone], ArtworkCommand::SetNoGo { enabled: true }).is_err());
        doc.objects[1].origin = [60., 60.];
        doc.objects[1].geometry = Geometry::Curve {
            points: [[0., 0.], [1., 0.], [2., 1.], [3., 1.]],
        };
        assert!(propose(&doc, &[zone], ArtworkCommand::SetNoGo { enabled: true }).is_err());
    }
}
