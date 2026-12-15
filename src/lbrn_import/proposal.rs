//! Detached native document construction. The host alone adopts this reviewed value.
use super::*;
use crate::{
    document::{ArtworkProcessingPolicy, Document, Geometry, Group},
    placement::AffinePlacement,
};
use kurbo::Shape;
use std::result::Result;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{atomic::AtomicBool, Arc},
};

#[derive(Debug)]
pub(crate) struct PreparedLbrn {
    pub document: Document,
    pub partial: bool,
    pub format: PageFormat,
    pub fallback: bool,
}

pub(crate) fn prepare(path: &Path, cancel: &AtomicBool) -> Result<PreparedLbrn, String> {
    use std::io::Read;
    let limits = Limits::default();
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limits.input_bytes as u64 {
        return Err("Choose a nonempty regular LBRN project up to 64 MiB".into());
    }
    let mut original = Vec::with_capacity(metadata.len() as usize);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        check(cancel)?;
        let n = file.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if original.len().saturating_add(n) > limits.input_bytes {
            return Err("LBRN file exceeds 64 MiB".into());
        }
        original.extend_from_slice(&chunk[..n]);
    }
    let parsed = read(Arc::new(original), &limits, cancel).map_err(|e| {
        if e.kind == ErrorKind::Cancelled {
            "Project operation cancelled".into()
        } else {
            e.to_string()
        }
    })?;
    from_project(
        parsed,
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported project.lbrn2"),
        cancel,
    )
}

fn native_path(path: &kurbo::BezPath, bounds: kurbo::Rect) -> (Geometry, [f64; 2], [f64; 2]) {
    // Match native SVG/calibration paths without flattening curves.
    let origin = [bounds.x0, bounds.y0];
    let size = [bounds.width().max(1e-9), bounds.height().max(1e-9)];
    let point = |p: kurbo::Point| [(p.x - origin[0]) / size[0], (p.y - origin[1]) / size[1]];
    let ops = path
        .elements()
        .iter()
        .map(|el| match *el {
            kurbo::PathEl::MoveTo(p) => crate::document::Op::M(point(p)),
            kurbo::PathEl::LineTo(p) => crate::document::Op::L(point(p)),
            kurbo::PathEl::QuadTo(a, b) => crate::document::Op::Q(point(a), point(b)),
            kurbo::PathEl::CurveTo(a, b, c) => crate::document::Op::C(point(a), point(b), point(c)),
            kurbo::PathEl::ClosePath => crate::document::Op::Z,
        })
        .collect();
    (Geometry::Path { ops }, origin, size)
}

pub(crate) fn from_project(
    mut source: LbrnProject,
    filename: &str,
    cancel: &AtomicBool,
) -> Result<PreparedLbrn, String> {
    check(cancel)?;
    let mut document = Document::default();
    document.name = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Imported project")
        .chars()
        .take(128)
        .collect();
    let mut layer_ids = HashMap::new();
    let mut settings_partial = false;
    if source.layers.iter().all(|l| layers::priority(l).is_some()) {
        source.layers.sort_by_key(layers::priority);
    }
    let mut vector_keys = [false; 32];
    for layer in &source.layers {
        if layer.kind == LayerKind::Vector {
            if let Some(slot) = vector_keys.get_mut(layer.index as usize) {
                *slot = true;
            }
        }
    }
    let mut order = HashMap::new();
    for (position, layer) in source.layers.iter().enumerate() {
        check(cancel)?;
        let color = layers::color(layer.index);
        let name = if layer.name.trim().is_empty() {
            format!("Lbrn {} {:?}", layer.index, layer.kind)
        } else {
            layer.name.chars().take(128).collect()
        };
        let mode = if layer.kind == LayerKind::Image {
            crate::document::LayerMode::Image
        } else {
            crate::document::LayerMode::Line
        };
        let reusable = document
            .layers
            .first()
            .filter(|l| layer.index == 0 && layer.kind == LayerKind::Vector && l.name == name)
            .map(|l| l.id);
        let id = if let Some(id) = reusable {
            id
        } else {
            let name = crate::job_layers::unique_layer_name(
                &name,
                document.active_job,
                document.layers.iter(),
            );
            document.add_layer(&name, color, mode, 1000., 20.)?
        };
        let native = document.layers.iter_mut().find(|l| l.id == id).unwrap();
        native.view_enabled = layer.visible;
        native.color = color;
        native.palette_key = layers::key(layer.index)
            .filter(|_| layer.kind == LayerKind::Vector || !vector_keys[layer.index as usize]);
        let assigned = layers::import_recipe(layer, native).is_some();
        settings_partial |= layers::key(layer.index).is_none()
            || (!layer.tool
                && ["speed", "maxPower", "numPasses", "interval"]
                    .iter()
                    .any(|k| layer.settings.contains_key(*k)));
        order.insert(id, position);
        layer_ids.insert(
            (layer.index, layer.kind == LayerKind::Image),
            (id, assigned),
        );
    }
    document
        .layers
        .sort_by_key(|l| order.get(&l.id).copied().unwrap_or(usize::MAX));
    if !source.layers.is_empty() {
        document.set_active_layer(document.layers[0].id)?;
    }
    let parents = source
        .groups
        .iter()
        .map(|g| (g.id, g.parent))
        .collect::<HashMap<_, _>>();
    let mut outer_members = BTreeMap::<usize, Vec<u64>>::new();
    for item in &source.artwork {
        check(cancel)?;
        let (geometry, origin, size) = match &item.geometry {
            ArtworkGeometry::Path(path) => native_path(path, path.bounding_box()),
            ArtworkGeometry::Rectangle { radius_mm, .. } if *radius_mm > 0. => native_path(
                item.rounded_outline
                    .as_ref()
                    .ok_or("Missing rounded rectangle conversion")?,
                super::geometry::bounds(&item.geometry, kurbo::Affine::IDENTITY),
            ),
            ArtworkGeometry::Rectangle {
                width_mm,
                height_mm,
                ..
            } => (
                Geometry::Rectangle,
                [-width_mm / 2., -height_mm / 2.],
                [*width_mm, *height_mm],
            ),
            ArtworkGeometry::Ellipse { radii_mm: [rx, ry] } => {
                (Geometry::Ellipse, [-rx, -ry], [2. * rx, 2. * ry])
            }
            ArtworkGeometry::Bitmap {
                width_px,
                height_px,
                size_mm,
                rgba,
                ..
            } => (
                Geometry::Image {
                    width: *width_px,
                    height: *height_px,
                    rgba: Arc::clone(rgba),
                },
                [-size_mm[0] / 2., -size_mm[1] / 2.],
                *size_mm,
            ),
        };
        let id = document.add(&format!("Lbrn {}", item.id), geometry, origin, size);
        let object = document.objects.last_mut().unwrap();
        object.placement =
            AffinePlacement::new((source.source_to_document * item.transform).as_coeffs())?;
        object.processing_assigned = false;
        let kind = matches!(item.geometry, ArtworkGeometry::Bitmap { .. });
        if let Some(&(layer, assigned)) = layer_ids.get(&(item.layer_index, kind)) {
            object.layer_id = layer;
            object.processing_assigned = assigned && !item.reference_only && item.layer_index < 30;
        }
        let layer = source
            .layers
            .iter()
            .find(|l| l.index == item.layer_index && (l.kind == LayerKind::Image) == kind);
        object.visible = layer.is_none_or(|l| l.visible);
        object.processing_policy = if item.reference_only || item.layer_index >= 30 {
            ArtworkProcessingPolicy::ReferenceOnly
        } else {
            ArtworkProcessingPolicy::Any
        };
        object.color = layers::color(item.layer_index);
        object.stroke_width_mm = 0.15;
        if let Some(mut group) = item.parent {
            while let Some(Some(parent)) = parents.get(&group) {
                group = *parent;
            }
            outer_members.entry(group).or_default().push(id);
        }
    }
    for group in &source.groups {
        if group.parent.is_some() {
            source.compatibility.push(
                IssueKind::UnsupportedContent,
                group.source_range.clone(),
                "Nested group hierarchy flattened; native outer rigid group contains descendants",
                1000,
            );
        }
    }
    if document.objects.is_empty() {
        let reason = source
            .compatibility
            .issues
            .iter()
            .find(|issue| issue.kind == IssueKind::UnsupportedContent)
            .map(|issue| format!(" ({})", issue.message))
            .unwrap_or_default();
        return Err(format!(
            "LBRN project contains no supported artwork to open{reason}"
        ));
    }
    for (source_id, member_ids) in outer_members {
        let id = document.next_group_id;
        document.next_group_id += 1;
        document.groups.push(Group {
            parent_id: None,
            id,
            location: document.active_page.into(),
            name: format!("Group {source_id}"),
            member_ids,
            source: None,
        });
    }
    let bounds = source
        .source_bounds
        .ok_or("LBRN project has no finite artwork extent")?;
    super::page::fit(&mut document, [bounds.width(), bounds.height()], cancel)?;
    let partial = settings_partial || source.compatibility.is_partial();
    document.validate()?;
    check(cancel)?;
    Ok(PreparedLbrn {
        document,
        partial,
        format: PageFormat::Drawing,
        fallback: false,
    })
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        Err("Project operation cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare_xml(body: &str) -> PreparedLbrn {
        let original = Arc::new(
            format!("<LightBurnProject FormatVersion='1'><CutSetting type='Cut'><index Value='0'/></CutSetting><CutSetting_Img type='Image'><index Value='0'/></CutSetting_Img>{body}</LightBurnProject>").into_bytes(),
        );
        let project = read(original, &Limits::default(), &AtomicBool::new(false)).unwrap();
        from_project(project, "drawing.lbrn2", &AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn proposal_keeps_composed_cubics_f64_and_assigns_no_processing() {
        let source = read(
            Arc::new(include_bytes!("../../fixtures/lbrn/compact.lbrn2").to_vec()),
            &Limits::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let expected = source.source_to_document * source.artwork[0].transform;
        let original = Arc::downgrade(&source.original);
        let result = from_project(source, "compact.lbrn2", &AtomicBool::new(false)).unwrap();
        assert!(result.partial);
        assert_eq!(result.document.objects.len(), 4);
        assert_eq!(
            result.document.objects[0].placement.matrix,
            expected.as_coeffs()
        );
        assert!(
            matches!(&result.document.objects[0].geometry, Geometry::Path { ops } if matches!(ops[1], crate::document::Op::C(..)))
        );
        assert!(result
            .document
            .objects
            .iter()
            .all(|o| !o.processing_assigned));
        assert_eq!(
            result.document.objects[3].processing_policy,
            ArtworkProcessingPolicy::ReferenceOnly
        );
        assert!(
            original.upgrade().is_none(),
            "native migration retained the source XML allocation"
        );
        assert!(result
            .document
            .objects
            .iter()
            .all(|o| o.imported_source.is_none()));
    }

    #[test]
    fn proposal_groups_descendants_once_and_reports_flattened_nesting() {
        let result = prepare_xml("<Shape Type='Group'><XForm>1 0 0 1 20 30</XForm><Children><Shape Type='Group'><Children><Shape Type='Rect' CutIndex='0' W='10' H='4' Cr='0'/></Children></Shape><Shape Type='Ellipse' CutIndex='0' Rx='2' Ry='1'/></Children></Shape>");
        assert!(result.partial);
        assert_eq!(result.document.groups.len(), 1);
        assert_eq!(result.document.groups[0].member_ids.len(), 2);
        result.document.validate().unwrap();
    }

    #[test]
    fn source_layers_sharing_a_name_with_the_default_or_each_other_open_730() {
        let original = Arc::new(
            b"<LightBurnProject FormatVersion='1'>\
<CutSetting type='Cut'><index Value='0'/><name Value='C00'/></CutSetting>\
<CutSetting type='Cut'><index Value='2'/><name Value='C00'/></CutSetting>\
<CutSetting_Img type='Image'><index Value='1'/><name Value='C00'/></CutSetting_Img>\
<CutSetting type='Tool'><index Value='31'/><name Value='T2'/></CutSetting>\
<Shape Type='Rect' CutIndex='0' W='10' H='4' Cr='0'/>\
<Shape Type='Rect' CutIndex='2' W='10' H='4' Cr='0'><XForm>1 0 0 1 30 0</XForm></Shape>\
</LightBurnProject>"
                .to_vec(),
        );
        let project = read(original, &Limits::default(), &AtomicBool::new(false)).unwrap();
        let result = from_project(project, "box.lbrn2", &AtomicBool::new(false)).unwrap();
        let document = &result.document;
        let names = document
            .layers
            .iter()
            .map(|l| l.name.as_str())
            .collect::<Vec<_>>();
        // The first vector C00 is the document's own layer, not a second one.
        assert_eq!(names, ["C00", "C00 copy 2", "C00 copy 3", "T2"]);
        assert_eq!(document.objects[0].layer_id, document.layers[0].id);
        assert_eq!(document.objects[1].layer_id, document.layers[1].id);
        assert!(document.objects.iter().all(|o| !o.processing_assigned));
        document.validate().unwrap();
    }

    #[test]
    fn proposal_plain_analytic_geometry_keeps_physical_dimensions() {
        let result = prepare_xml("<Shape Type='Rect' CutIndex='0' W='12.345678901' H='4.25' Cr='0'/><Shape Type='Ellipse' CutIndex='0' Rx='2.125' Ry='1.375'><XForm>1 0 0 1 30 10</XForm></Shape>");
        assert!(!result.partial);
        let object = &result.document.objects[0];
        assert_eq!(object.size, [12.345678901, 4.25]);
        assert_eq!(object.origin, [-12.345678901 / 2., -2.125]);
        assert_eq!(result.document.objects[1].size, [4.25, 2.75]);
    }

    #[test]
    fn proposal_large_native_paths_preserve_world_controls_and_zero_height_lines() {
        let result = prepare_xml("<Shape Type='Path' CutIndex='0'><V vx='1200.125' vy='5' c0x='1205.125' c0y='15'/><V vx='1300.125' vy='5' c1x='1295.125' c1y='15'/><P T='B' p0='0' p1='1'/></Shape>");
        let object = &result.document.objects[0];
        assert_eq!(object.size, [100., 7.5]);
        let path = object
            .placement
            .map_path(object.geometry.path(object.origin, object.size));
        let expected = [
            kurbo::PathEl::MoveTo((0., 7.5).into()),
            kurbo::PathEl::CurveTo((5., -2.5).into(), (95., -2.5).into(), (100., 7.5).into()),
        ];
        assert_eq!(path.elements().len(), expected.len());
        for (actual, expected) in path.elements().iter().zip(expected) {
            let coordinates = |el: kurbo::PathEl| match el {
                kurbo::PathEl::MoveTo(p) => vec![p],
                kurbo::PathEl::CurveTo(a, b, c) => vec![a, b, c],
                _ => panic!("unexpected path operation"),
            };
            for (a, b) in coordinates(*actual).iter().zip(coordinates(expected)) {
                assert!(a.distance(b) < 1e-9, "world control drift: {a:?}, {b:?}");
            }
        }
        let line = prepare_xml("<Shape Type='Path' CutIndex='0'><V vx='1200' vy='50'/><V vx='1300' vy='50'/><P T='L' p0='0' p1='1'/></Shape>");
        assert_eq!(line.document.objects[0].size, [100., 1e-9]);
        assert_eq!(
            line.document.objects[0]
                .geometry
                .path([1200., 50.], [100., 1e-9])
                .elements(),
            &[
                kurbo::PathEl::MoveTo((1200., 50.).into()),
                kurbo::PathEl::LineTo((1300., 50.).into())
            ]
        );
    }

    #[test]
    fn proposal_preserves_long_unicode_project_name() {
        let source = read(
            Arc::new(include_bytes!("../../fixtures/lbrn/compact.lbrn2").to_vec()),
            &Limits::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let filename = format!("{}.lbrn2", "図".repeat(90));
        let result = from_project(source, &filename, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.document.name, "図".repeat(90));
    }

    #[test]
    fn proposal_bitmap_retains_pixel_rows_alpha_and_placement() {
        use base64::Engine;
        use image::ImageEncoder;
        let pixels = [255, 0, 0, 255, 0, 0, 255, 128];
        let mut encoded = Vec::new();
        image::codecs::png::PngEncoder::new(&mut encoded)
            .write_image(&pixels, 1, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(encoded);
        let result = prepare_xml(&format!("<Shape Type='Bitmap' CutIndex='0' W='10' H='20'><XForm>1 0 0 1 30 40</XForm><Data>{data}</Data></Shape>"));
        let object = &result.document.objects[0];
        assert_eq!(object.origin, [-5., -10.]);
        assert_eq!(object.size, [10., 20.]);
        assert!(
            matches!(&object.geometry, Geometry::Image { width:1,height:2,rgba } if rgba.as_slice()==pixels)
        );
    }

    #[test]
    fn proposal_cancellation_and_unsupported_only_leave_no_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.lbrn2");
        std::fs::write(&path, include_bytes!("../../fixtures/lbrn/compact.lbrn2")).unwrap();
        assert_eq!(
            prepare(&path, &AtomicBool::new(true)).unwrap_err(),
            "Project operation cancelled"
        );
        std::fs::write(&path, b"<LightBurnProject FormatVersion='1'><Shape Type='Text' CutIndex='0' Str='No outline'/></LightBurnProject>").unwrap();
        assert!(prepare(&path, &AtomicBool::new(false))
            .unwrap_err()
            .contains("no supported artwork"));
    }
}
