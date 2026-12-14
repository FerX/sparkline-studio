use super::*;
use crate::document::{LayerMode, CURRENT_VERSION, DEFAULT_LAYER_ID};
use std::{fs, path::PathBuf, sync::Arc};

fn studio() -> Studio {
    Studio::initialize(&egui::Context::default(), false, None)
}

fn temp_path(label: &str, extension: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "sparkline-flow-{label}-{}-{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        extension
    ))
}

fn inline_svg() -> &'static [u8] {
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="48" viewBox="0 0 96 48"><path id="outline" d="M 4 4 L 92 4 L 92 44 Z" fill="none" stroke="#e37841" stroke-width="3.7795275590551185"/></svg>"##
}

#[test]
fn create_import_assign_edit_is_one_reversible_transaction_with_shared_asset() {
    let mut app = studio();
    let before = app.doc.clone();
    let rectangle = app
        .doc
        .add("Rectangle", Geometry::Rectangle, [10., 12.], [40., 25.]);
    assert_eq!(svg_io::import(inline_svg(), &mut app.doc).unwrap(), 1);
    let imported_layer = app.doc.objects.last().unwrap().layer_id;
    assert_eq!(imported_layer, DEFAULT_LAYER_ID);
    assert!(!app.doc.objects.last().unwrap().processing_assigned);
    app.doc.assign_layer(&[rectangle], imported_layer).unwrap();

    let pixels = Arc::new(vec![10, 20, 30, 255]);
    let image = app.doc.add(
        "Image",
        Geometry::Image {
            width: 1,
            height: 1,
            rgba: Arc::clone(&pixels),
        },
        [70., 20.],
        [10., 10.],
    );
    let image_layer = app
        .doc
        .add_layer("Image", [30, 40, 50], LayerMode::Image, 1000., 30.)
        .unwrap();
    app.doc.assign_layer(&[image], image_layer).unwrap();
    app.doc
        .objects
        .iter_mut()
        .find(|object| object.id == rectangle)
        .unwrap()
        .origin[0] = 15.25;

    assert!(app.commit_change(before));
    assert_eq!(app.history.undo.len(), 1);
    let final_document = app.doc.clone();
    let final_asset = match &final_document.objects.last().unwrap().geometry {
        Geometry::Image { rgba, .. } => Arc::clone(rgba),
        _ => panic!("expected image"),
    };

    app.history.undo(&mut app.doc);
    assert!(app.doc.objects.is_empty());
    app.history.redo(&mut app.doc);
    assert_eq!(app.doc, final_document);
    let restored_asset = match &app.doc.objects.last().unwrap().geometry {
        Geometry::Image { rgba, .. } => rgba,
        _ => panic!("expected image"),
    };
    assert!(Arc::ptr_eq(&final_asset, restored_asset));
}

#[test]
fn project_roundtrip_and_svg_roundtrip_preserve_geometry_and_stroke_width() {
    // usvg stores parsed SVG lengths/transforms as f32. Account for two f32
    // normalization steps (parse and viewBox transform), not machining tolerance.
    let stroke_bound_mm = 2. * f32::EPSILON as f64 * 4. * 25.4 / 96.;
    let mut document = Document::default();
    svg_io::import(inline_svg(), &mut document).unwrap();
    let expected_width = document.objects[0].stroke_width_mm;
    assert!((expected_width - 1.).abs() <= stroke_bound_mm);

    let project = temp_path("roundtrip", "spark");
    document.save(&project).unwrap();
    assert_eq!(Document::load(&project).unwrap(), document);

    let exported = svg_io::export(&document).unwrap();
    let mut reimported = Document::default();
    svg_io::import(exported.as_bytes(), &mut reimported).unwrap();
    assert!((reimported.objects[0].stroke_width_mm - expected_width).abs() <= stroke_bound_mm);
    let expected_bounds = document.objects[0].bounds();
    let actual_bounds = reimported.objects[0].bounds();
    let coordinate_bound_mm =
        4. * f32::EPSILON as f64 * document.page_size()[0].max(document.page_size()[1]);
    for (actual, expected) in [
        (actual_bounds.x0, expected_bounds.x0),
        (actual_bounds.y0, expected_bounds.y0),
        (actual_bounds.x1, expected_bounds.x1),
        (actual_bounds.y1, expected_bounds.y1),
    ] {
        assert!((actual - expected).abs() <= coordinate_bound_mm);
    }
    fs::remove_file(project).unwrap();
}

#[test]
fn invalid_commit_rolls_back_without_history_or_revision() {
    let mut app = studio();
    let before = app.doc.clone();
    let revision = app.revision;
    app.doc
        .add("Invalid", Geometry::Rectangle, [2., 2.], [-10., 5.]);
    assert!(!app.commit_change(before.clone()));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.history.redo.is_empty());
    assert_eq!(app.revision, revision);
    assert!(!app.notice.is_empty());
}

#[test]
fn legacy_save_as_preserves_source_and_reopens_current_schema() {
    let source = temp_path("legacy-source", "spark");
    let target = temp_path("legacy-target", "spark");
    let legacy = serde_json::json!({
        "version": 1,
        "name": "Legacy",
        "page": [100.0, 80.0],
        "objects": [{
            "id": 1,
            "name": "Old rectangle",
            "origin": [1.0, 2.0],
            "size": [30.0, 20.0],
            "color": [1, 2, 3],
            "fill": null,
            "visible": true,
            "geometry": "Rectangle"
        }],
        "next_id": 2
    });
    fs::write(&source, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let original = fs::read(&source).unwrap();
    let loaded = Document::load(&source).unwrap();
    assert!(loaded.requires_save_as());
    assert!(loaded.save_as_current(&source).is_err());
    assert_eq!(fs::read(&source).unwrap(), original);

    let upgraded = loaded.save_as_current(&target).unwrap();
    assert_eq!(upgraded.version, CURRENT_VERSION);
    assert!(!upgraded.requires_save_as());
    assert_eq!(Document::load(&target).unwrap(), upgraded);
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_file(source).unwrap();
    fs::remove_file(target).unwrap();
}

#[test]
fn linked_source_edits_block_processing_until_current_result_is_resolved() {
    use crate::linked_artwork::{self, LinkKind};
    use std::sync::atomic::AtomicBool;
    let cancel = AtomicBool::new(false);
    let mut document = Document::default();
    let source = document.add("Source", Geometry::Rectangle, [20., 20.], [10., 10.]);
    let proposal =
        linked_artwork::create_in_document(&document, source, LinkKind::Clone, [30., 0.], &cancel)
            .unwrap();
    document = proposal.document;
    crate::processing::prepare(&document, &cancel, |_, _| {}).unwrap();
    document
        .objects
        .iter_mut()
        .find(|object| object.id == source)
        .unwrap()
        .size[0] = 15.;
    assert!(crate::processing::prepare(&document, &cancel, |_, _| {})
        .unwrap_err()
        .contains("stale"));
    document = linked_artwork::resolve_document(&document, &cancel)
        .unwrap()
        .document;
    crate::processing::prepare(&document, &cancel, |_, _| {}).unwrap();
}

#[test]
fn explicit_unassigned_artwork_never_silently_enters_or_disappears_from_processing() {
    let mut studio = studio();
    let id = studio.doc.add(
        "Imported style",
        Geometry::Rectangle,
        [10., 10.],
        [20., 20.],
    );
    let original = studio.doc.objects[0].clone();
    let before = studio.doc.clone();
    studio.doc.unassign_processing(&[id]).unwrap();
    assert!(studio.commit_change(before));
    assert_eq!(studio.doc.objects[0].geometry, original.geometry);
    assert!(!studio.doc.objects[0].processing_assigned);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    assert!(crate::processing::prepare(&studio.doc, &cancel, |_, _| {})
        .unwrap_err()
        .contains("unassigned"));
    let before = studio.doc.clone();
    studio
        .doc
        .assign_layer(&[id], studio.doc.active_layer_id())
        .unwrap();
    assert!(studio.commit_change(before));
    crate::processing::prepare(&studio.doc, &cancel, |_, _| {}).unwrap();
    studio.history.undo(&mut studio.doc);
    assert!(!studio.doc.objects[0].processing_assigned);
    assert!(crate::processing::prepare(&studio.doc, &cancel, |_, _| {}).is_err());
    let before = studio.doc.clone();
    assert!(studio.doc.unassign_processing(&[id, u64::MAX]).is_err());
    assert_eq!(studio.doc, before);
}

#[test]
fn project_json_preserves_original_f64_coordinate_bits() {
    let mut document = Document::default();
    document.add(
        "Precision fixture",
        Geometry::Rectangle,
        [138.35833333333335, 104.70833333333333],
        [23.28333333333333, 10.583333333333332],
    );
    let encoded = serde_json::to_vec(&document).unwrap();
    let reopened: Document = serde_json::from_slice(&encoded).unwrap();
    for (before, after) in document.objects[0]
        .origin
        .iter()
        .zip(reopened.objects[0].origin)
    {
        assert_eq!(before.to_bits(), after.to_bits());
    }
    assert_eq!(reopened, document);
}
