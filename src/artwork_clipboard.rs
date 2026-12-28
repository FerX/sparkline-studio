//! Dependency-complete, in-process artwork clipboard snapshots.

use crate::{
    commands::Proposal,
    document::{
        ArtworkLocation, ContentSource, Document, Group, Layer, Object, ProcessingProgram,
        MAX_DOCUMENT_OBJECTS,
    },
    linked_artwork::{self, LinkKind, LinkedArtwork},
};
use kurbo::Rect;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_CLIPBOARD_LINKS: usize = 4_096;

/// Immutable selected artwork plus the minimum records required to reproduce it.
/// Cloning this value keeps embedded raster and font `Arc`s shared.
#[derive(Clone, Debug)]
pub struct Snapshot {
    ids: Vec<u64>,
    objects: Vec<Object>,
    groups: Vec<Group>,
    links: Vec<LinkedArtwork>,
    layers: Vec<Layer>,
    bounds: Rect,
    box_lineage: crate::document::box_copies::BoxLineageSnapshot,
}

impl Snapshot {
    /// Complete captured object closure, in source document order.
    pub fn ids(&self) -> &[u64] {
        &self.ids
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Artwork clipboard operation cancelled".into())
    } else {
        Ok(())
    }
}

/// Capture one owner-local, dependency-complete selection without serializing assets.
pub fn capture(source: &Document, ids: &[u64], cancel: &AtomicBool) -> Result<Snapshot, String> {
    let scope = source
        .group_units(ids)
        .ok()
        .and_then(|_| source.group_parent_for_selection(ids));
    capture_in(source, ids, scope, cancel)
}

/// Capture selected units inside an explicit editing scope.
pub fn capture_in(
    source: &Document,
    ids: &[u64],
    scope: Option<crate::document::GroupId>,
    cancel: &AtomicBool,
) -> Result<Snapshot, String> {
    cancelled(cancel)?;
    source.validate()?;
    linked_artwork::require_fresh(source, &source.linked_artwork)?;
    if ids.is_empty() {
        return Err("Select artwork to copy".into());
    }

    let existing = source
        .objects
        .iter()
        .map(|object| object.id)
        .collect::<HashSet<_>>();
    let mut closure = ids.iter().copied().collect::<BTreeSet<_>>();
    if closure.len() != ids.len() || closure.iter().any(|id| !existing.contains(id)) {
        return Err("Clipboard selection contains duplicate or missing artwork".into());
    }

    let parent_members = if let Some(scope) = scope {
        let parent = source
            .groups
            .iter()
            .find(|g| g.id == scope)
            .ok_or("Clipboard group scope is missing")?;
        let members: HashSet<_> = parent.member_ids.iter().copied().collect();
        if ids.iter().any(|id| !members.contains(id)) {
            return Err("Clipboard selection is outside the current group".into());
        }
        Some(members)
    } else {
        None
    };
    // Settle group and link dependencies inside the selected subtree's parent.
    loop {
        cancelled(cancel)?;
        let before = closure.len();
        for group in source.groups.iter().filter(|g| {
            Some(g.id) != scope && scope.is_none_or(|id| source.group_is_ancestor(id, g.id))
        }) {
            if group.member_ids.iter().any(|id| closure.contains(id)) {
                closure.extend(group.member_ids.iter().copied());
            }
        }
        closure = linked_artwork::dependency_closure(
            &source.linked_artwork,
            &closure.iter().copied().collect::<Vec<_>>(),
        );
        if closure.len() > MAX_DOCUMENT_OBJECTS {
            return Err("Artwork clipboard exceeds the 10,000-object document limit".into());
        }
        if closure.len() == before {
            break;
        }
    }
    if closure.iter().any(|id| !existing.contains(id)) {
        return Err("Artwork clipboard dependency closure is incomplete".into());
    }

    if let Some(members) = parent_members {
        if closure.iter().any(|id| !members.contains(id)) {
            return Err("Linked clipboard dependencies extend outside the current group".into());
        }
    }
    let objects = source
        .objects
        .iter()
        .filter(|object| closure.contains(&object.id))
        .cloned()
        .collect::<Vec<_>>();
    let owner = objects
        .first()
        .map(|object| object.location)
        .ok_or("Select artwork to copy")?;
    if objects.iter().any(|object| object.location != owner) {
        return Err("Copy artwork from one Page or one Unplaced collection at a time".into());
    }

    let groups = source
        .groups
        .iter()
        .filter(|group| {
            Some(group.id) != scope
                && scope.is_none_or(|id| source.group_is_ancestor(id, group.id))
                && group.member_ids.iter().any(|id| closure.contains(id))
        })
        .cloned()
        .collect::<Vec<_>>();
    if groups.iter().any(|group| group.source.is_some()) {
        return Err(
            "Generated calibration groups cannot be copied; duplicate their Job instead".into(),
        );
    }
    if groups.iter().any(|group| {
        group.location != owner || group.member_ids.iter().any(|id| !closure.contains(id))
    }) {
        return Err("Clipboard group closure is incomplete".into());
    }

    let links = source
        .linked_artwork
        .iter()
        .filter(|link| link.endpoint_ids().iter().any(|id| closure.contains(id)))
        .cloned()
        .collect::<Vec<_>>();
    if links.len() > MAX_CLIPBOARD_LINKS
        || links
            .iter()
            .any(|link| link.endpoint_ids().iter().any(|id| !closure.contains(id)))
    {
        return Err("Clipboard linked-artwork closure is incomplete or exceeds its limit".into());
    }

    let used_layers = objects
        .iter()
        .map(|object| object.layer_id)
        .collect::<HashSet<_>>();
    let layers = source
        .layers
        .iter()
        .filter(|layer| used_layers.contains(&layer.id))
        .cloned()
        .collect::<Vec<_>>();
    if layers.len() != used_layers.len() {
        return Err("Clipboard artwork references a missing processing layer".into());
    }

    let mut bounds: Option<Rect> = None;
    for object in &objects {
        cancelled(cancel)?;
        let next = object.bounds();
        if !next.x0.is_finite()
            || !next.y0.is_finite()
            || !next.x1.is_finite()
            || !next.y1.is_finite()
        {
            return Err("Clipboard artwork has invalid bounds".into());
        }
        bounds = Some(bounds.map_or(next, |current| current.union(next)));
    }

    let box_lineage = crate::document::box_copies::BoxLineageSnapshot::capture(
        source,
        &closure.iter().copied().collect(),
    );
    Ok(Snapshot {
        ids: source
            .objects
            .iter()
            .filter_map(|object| closure.contains(&object.id).then_some(object.id))
            .collect(),
        objects,
        groups,
        links,
        layers,
        box_lineage,
        bounds: bounds.ok_or("Select artwork to copy")?,
    })
}

/// Paste a snapshot into an existing destination owner as one validated proposal.
pub fn paste(
    target: &Document,
    snapshot: &Snapshot,
    location: ArtworkLocation,
    delta: [f64; 2],
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    cancelled(cancel)?;
    target.validate()?;
    if delta.iter().any(|value| !value.is_finite()) {
        return Err("Clipboard paste offset must be finite".into());
    }
    let bounds = snapshot.bounds();
    let pasted_bounds = Rect::new(
        bounds.x0 + delta[0],
        bounds.y0 + delta[1],
        bounds.x1 + delta[0],
        bounds.y1 + delta[1],
    );
    if !pasted_bounds.x0.is_finite()
        || !pasted_bounds.y0.is_finite()
        || !pasted_bounds.x1.is_finite()
        || !pasted_bounds.y1.is_finite()
    {
        return Err("Clipboard paste bounds must be finite".into());
    }
    let target_job = target
        .location_job(location)
        .ok_or("Clipboard destination does not exist")?;
    if target
        .objects
        .len()
        .checked_add(snapshot.objects.len())
        .is_none_or(|count| count > MAX_DOCUMENT_OBJECTS)
    {
        return Err("Pasting would exceed the 10,000-object document limit".into());
    }

    let mut draft = target.clone();
    let layer_map = map_layers(&mut draft, &snapshot.layers, target_job, cancel)?;
    let mut object_map = HashMap::with_capacity(snapshot.objects.len());
    let mut selection = Vec::with_capacity(snapshot.ids.len());
    for source in &snapshot.objects {
        cancelled(cancel)?;
        let new_id = take_id(&mut draft.next_id, "artwork")?;
        object_map.insert(source.id, new_id);
        let mut object = source.clone();
        object.id = new_id;
        object.location = location;
        object.layer_id = *layer_map
            .get(&source.layer_id)
            .ok_or("Clipboard layer mapping is incomplete")?;
        object.placement = object.placement.translate_world(delta)?;
        draft.objects.push(object);
    }

    // Remap once after the complete map exists. New identifiers may collide with
    // old identifiers, so a staged remap could reinterpret an already-remapped ID.
    for object in draft.objects.iter_mut().rev().take(snapshot.objects.len()) {
        remap_content_ids(&mut object.content_source, &object_map);
    }
    for old in &snapshot.ids {
        selection.push(
            *object_map
                .get(old)
                .ok_or("Clipboard selection remap is incomplete")?,
        );
    }

    cancelled(cancel)?;
    draft.copy_groups(&snapshot.groups, &object_map, Some(location))?;

    let mut links =
        linked_artwork::remap_links(&snapshot.links, &object_map, &mut draft.next_link_id)?;
    for link in &mut links {
        cancelled(cancel)?;
        if let LinkKind::PathArray(spec) = &mut link.kind {
            spec.creation_frame = spec.creation_frame.translate_world(delta)?;
        }
        if let Some(frame) = &mut link.clone_frame {
            frame.coordinate_frame = frame.coordinate_frame.translate_world(delta)?;
            frame.accepted_primary_placement =
                frame.accepted_primary_placement.translate_world(delta)?;
        }
    }
    draft.linked_artwork.extend(links);
    crate::document::box_copies::record_copies(
        &mut draft,
        &snapshot.box_lineage,
        &object_map,
        true,
        None,
        true,
        false,
    )?;
    draft.validate()?;
    linked_artwork::require_fresh(&draft, &draft.linked_artwork)?;
    Ok(Proposal {
        document: draft,
        selection,
    })
}

fn map_layers(
    draft: &mut Document,
    sources: &[Layer],
    target_job: u64,
    cancel: &AtomicBool,
) -> Result<HashMap<u64, u64>, String> {
    let mut mapping = HashMap::new();
    for source in sources {
        cancelled(cancel)?;
        if let Some(existing) = draft.layers.iter().find(|candidate| {
            candidate.job_id == target_job
                && crate::job_layers::recipe_equivalent(source, candidate)
        }) {
            mapping.insert(source.id, existing.id);
            continue;
        }
        if source.palette_key.is_some_and(|key| {
            draft
                .layers
                .iter()
                .any(|layer| layer.job_id == target_job && layer.palette_key == Some(key))
        }) {
            return Err(
                "The destination Job uses this palette color with a different processing recipe"
                    .into(),
            );
        }
        let mut layer = source.clone();
        layer.id = take_id(&mut draft.next_layer_id, "layer")?;
        layer.job_id = target_job;
        let mut stages = Vec::with_capacity(layer.program.stages().len());
        for source_stage in layer.program.stages() {
            cancelled(cancel)?;
            let mut stage = source_stage.clone();
            stage.id = take_id(&mut draft.next_stage_id, "stage")?;
            stages.push(stage);
        }
        layer.program = ProcessingProgram::new(stages, layer.program.global_passes())?;
        layer.name =
            crate::job_layers::unique_layer_name(&layer.name, target_job, draft.layers.iter());
        mapping.insert(source.id, layer.id);
        draft.layers.push(layer);
    }
    Ok(mapping)
}

fn remap_content_ids(content: &mut Option<ContentSource>, ids: &HashMap<u64, u64>) {
    fn visit(content: &mut ContentSource, ids: &HashMap<u64, u64>) {
        match content {
            ContentSource::TextOnPath(source) => {
                source.source_text_id = source.source_text_id.and_then(|id| ids.get(&id).copied());
                source.source_path_id = source.source_path_id.and_then(|id| ids.get(&id).copied());
            }
            ContentSource::Effects(source) => {
                if let Some(nested) = source.source_content.as_deref_mut() {
                    visit(nested, ids);
                }
            }
            ContentSource::Text(_)
            | ContentSource::Image(_)
            | ContentSource::Code(_)
            | ContentSource::Symbol(_)
            | ContentSource::Drawing(_) => {}
        }
    }
    if let Some(content) = content {
        visit(content, ids);
    }
}

fn take_id(next: &mut u64, kind: &str) -> Result<u64, String> {
    let id = *next;
    *next = next
        .checked_add(1)
        .ok_or_else(|| format!("{kind} identifier overflow"))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{GeneratorSource, Geometry, Op, TextOnPathSource, TextSource};
    use crate::material_contract::{LibraryId, MaterialFamilyLink, RecipeId};
    use std::sync::Arc;

    #[test]
    fn capture_group_and_paste_remap_identity_with_one_shared_asset() {
        let cancel = AtomicBool::new(false);
        let mut source = Document::default();
        let first = source.add("A", Geometry::Rectangle, [10., 20.], [30., 15.]);
        let second = source.add("B", Geometry::Rectangle, [50., 20.], [20., 15.]);
        source
            .create_group(source.objects[0].location, "Pair", &[first, second])
            .unwrap();
        let bytes = Arc::new(vec![1, 2, 3, 4]);
        source.objects[0].geometry = Geometry::Image {
            width: 1,
            height: 1,
            rgba: bytes.clone(),
        };
        let snapshot = capture(&source, &[first], &cancel).unwrap();
        assert_eq!(snapshot.ids(), &[first, second]);
        let Geometry::Image { rgba, .. } = &snapshot.objects[0].geometry else {
            panic!("captured image")
        };
        assert!(Arc::ptr_eq(rgba, &bytes));
        let proposal = paste(
            &source,
            &snapshot,
            ArtworkLocation::Page(source.active_page),
            [5., 5.],
            &cancel,
        )
        .unwrap();
        assert_eq!(proposal.selection.len(), 2);
        assert_eq!(proposal.document.groups.len(), 2);
        assert!(proposal
            .selection
            .iter()
            .all(|id| !snapshot.ids().contains(id)));
        proposal.document.validate().unwrap();
    }

    #[test]
    fn capture_rejects_generator_group_without_mutating_source() {
        let cancel = AtomicBool::new(false);
        let mut source = Document::default();
        let a = source.add("A", Geometry::Rectangle, [0., 0.], [10., 10.]);
        let group = source
            .create_group(source.objects[0].location, "Generated", &[a])
            .unwrap();
        source
            .groups
            .iter_mut()
            .find(|g| g.id == group)
            .unwrap()
            .source = Some(GeneratorSource::Calibration(Box::new(
            crate::calibration::StoredCalibration {
                schema_version: 1,
                config: crate::calibration::CalibrationConfig::default(),
                publication: None,
                results: vec![],
            },
        )));
        let before = source.clone();
        assert!(capture(&source, &[a], &cancel)
            .unwrap_err()
            .contains("duplicate their Job"));
        assert_eq!(source, before);
    }

    #[test]
    fn cancelled_capture_and_conflicting_palette_paste_are_atomic() {
        let cancelled = AtomicBool::new(true);
        let mut source = Document::default();
        source.layers[0].palette_key = Some(crate::palette::PaletteKey::Gray);
        source.layers[0].color = crate::palette::PaletteKey::Gray.display_rgb();
        let id = source.add("A", Geometry::Rectangle, [0., 0.], [10., 10.]);
        assert!(capture(&source, &[id], &cancelled).is_err());

        let cancel = AtomicBool::new(false);
        let snapshot = capture(&source, &[id], &cancel).unwrap();
        let mut target = source.clone();
        target.layers[0]
            .update_primary_stage(|stage| stage.speed_mm_min += 1.)
            .unwrap();
        let before = target.clone();
        assert!(paste(
            &target,
            &snapshot,
            ArtworkLocation::Page(target.active_page),
            [5., 5.],
            &cancel,
        )
        .is_err());
        assert_eq!(target, before);
    }

    #[test]
    fn content_references_remap_once_when_old_and_new_identifier_spaces_collide() {
        fn attached(source_text_id: u64, source_path_id: u64) -> Option<ContentSource> {
            Some(ContentSource::TextOnPath(Box::new(TextOnPathSource {
                text: TextSource {
                    content: "Fixture".into(),
                    font_family: "Fixture".into(),
                    font_style: "Regular".into(),
                    font_weight: 400,
                    italic: false,
                    welded: false,
                    bend_angle_degrees: 0.,
                    font_data: Arc::new(vec![1]),
                    face_index: 0,
                    monoline: false,
                    height_mm: 10.,
                    line_height_mm: 10.,
                    letter_spacing_mm: 0.,
                    horizontal_align: 0,
                    vertical_align: 0,
                    uppercase: false,
                },
                text_anchor: None,
                path_ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
                path_origin: [0., 0.],
                path_size: [1., 1.],
                source_text_id: Some(source_text_id),
                source_path_id: Some(source_path_id),
                alignment: 0,
                start_offset_mm: 0.,
                baseline_offset_mm: 0.,
                extra_spacing_mm: 0.,
                reverse_path: false,
                use_kerning: true,
                tolerance_mm: 0.001,
            })))
        }

        // Old 1 -> new 2 collides with another old ID. A staged remap would
        // incorrectly turn the backward reference into 3 on a second pass.
        let ids = HashMap::from([(1, 2), (2, 3)]);
        let mut backward_and_forward = attached(1, 2);
        remap_content_ids(&mut backward_and_forward, &ids);
        let Some(ContentSource::TextOnPath(source)) = backward_and_forward else {
            panic!("text-on-path fixture")
        };
        assert_eq!(source.source_text_id, Some(2));
        assert_eq!(source.source_path_id, Some(3));

        let mut external_reference = attached(99, 1);
        remap_content_ids(&mut external_reference, &ids);
        let Some(ContentSource::TextOnPath(source)) = external_reference else {
            panic!("text-on-path fixture")
        };
        assert_eq!(source.source_text_id, None);
        assert_eq!(source.source_path_id, Some(2));
    }

    #[test]
    fn translated_clone_and_path_array_snapshots_keep_fingerprints_fresh() {
        let cancel = AtomicBool::new(false);

        let mut clone_source = Document::default();
        let a = clone_source.add("A", Geometry::Rectangle, [10., 10.], [10., 10.]);
        let b = clone_source.add("B", Geometry::Ellipse, [30., 10.], [10., 10.]);
        let clone = linked_artwork::create_multi_clone_in_document(
            &clone_source,
            &[a, b],
            [50., 20.],
            &cancel,
        )
        .unwrap();
        let clone_snapshot = capture(&clone.document, &[a], &cancel).unwrap();
        let clone_paste = paste(
            &clone.document,
            &clone_snapshot,
            ArtworkLocation::Page(clone.document.active_page),
            [17., -4.],
            &cancel,
        )
        .unwrap();
        linked_artwork::require_fresh(&clone_paste.document, &clone_paste.document.linked_artwork)
            .unwrap();

        let mut array_source = Document::default();
        let item = array_source.add("Item", Geometry::Rectangle, [10., 10.], [5., 5.]);
        let guide = array_source.add("Guide", Geometry::Rectangle, [30., 30.], [80., 40.]);
        let array = linked_artwork::create_in_document(
            &array_source,
            item,
            LinkKind::PathArray(linked_artwork::LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: crate::placement::AffinePlacement::identity(),
                layout: crate::path_array::PathArraySpec::default(),
            }),
            [0., 0.],
            &cancel,
        )
        .unwrap();
        let array_snapshot = capture(&array.document, &[item], &cancel).unwrap();
        let array_paste = paste(
            &array.document,
            &array_snapshot,
            ArtworkLocation::Page(array.document.active_page),
            [-13., 9.],
            &cancel,
        )
        .unwrap();
        linked_artwork::require_fresh(&array_paste.document, &array_paste.document.linked_artwork)
            .unwrap();
    }

    #[test]
    fn cross_job_paste_preserves_pose_and_clones_layer_with_fresh_stage_ids() {
        let cancel = AtomicBool::new(false);
        let mut source = Document::default();
        source.layers[0].palette_key = None;
        source.layers[0].name = "Custom engraving".into();
        source.layers[0].view_enabled = false;
        source.layers[0].material_links.vector = Some(MaterialFamilyLink {
            library_id: LibraryId::new("workshop").unwrap(),
            recipe_id: RecipeId::new("custom-engraving").unwrap(),
            applied_fingerprint: [7; 32],
        });
        let original_layer = source.layers[0].clone();
        let id = source.add("A", Geometry::Rectangle, [12., 34.], [20., 10.]);
        let source_placement = source.objects[0].placement;
        let snapshot = capture(&source, &[id], &cancel).unwrap();

        let target_job = source.add_job("Target").unwrap();
        let target_page = source
            .pages
            .iter()
            .find(|page| page.job_id == target_job)
            .unwrap()
            .id;
        let proposal = paste(
            &source,
            &snapshot,
            ArtworkLocation::Page(target_page),
            [7., -3.],
            &cancel,
        )
        .unwrap();
        let pasted = proposal
            .document
            .objects
            .iter()
            .find(|object| object.id == proposal.selection[0])
            .unwrap();
        assert_eq!(
            pasted.placement,
            source_placement.translate_world([7., -3.]).unwrap()
        );
        let pasted_layer = proposal
            .document
            .layers
            .iter()
            .find(|layer| layer.id == pasted.layer_id)
            .unwrap();
        assert_eq!(pasted_layer.job_id, target_job);
        assert_ne!(pasted_layer.id, original_layer.id);
        assert_eq!(pasted_layer.view_enabled, original_layer.view_enabled);
        assert_eq!(pasted_layer.material_links, original_layer.material_links);
        assert!(pasted_layer
            .program
            .stages()
            .iter()
            .zip(original_layer.program.stages())
            .all(|(pasted, original)| pasted.id != original.id));
    }
}
