use super::*;
use crate::{project_storage, svg_io};
use kurbo::Shape;

const NOTCH:&[u8]=br##"<svg xmlns="http://www.w3.org/2000/svg" width="90mm" height="70mm" viewBox="0 0 90 70">
<path id="test-panel" d="M8 43 H15 V48 H18 V43 H28 V38 H31 V43 H40 V60 H8 Z" fill="none" stroke="#000000" stroke-width="0.2"/>
</svg>"##;

fn fixture() -> Studio {
    let mut a = Studio::initialize(&egui::Context::default(), false, None);
    a.doc.pages[0].size = [90., 70.];
    a.doc.snapping.grid = true;
    a.doc.snapping.grid_step_mm = 1.;
    a.doc
        .add("Panel A", Geometry::Rectangle, [7., 10.], [32., 18.]);
    a.doc
        .add("Panel B", Geometry::Rectangle, [51., 10.], [32., 18.]);
    assert_eq!(svg_io::import(NOTCH, &mut a.doc).unwrap(), 1);
    // Import centers artwork on the sheet. Place the sample below both panels.
    let part = &mut a.doc.objects[2];
    let b = part.path().bounding_box();
    part.placement = part
        .placement
        .translate_world([8. - b.x0, 38. - b.y0])
        .unwrap();
    a.doc.validate().unwrap();
    a.zoom = 8.;
    a
}

fn confirm(a: &mut Studio) {
    let ctx = egui::Context::default();
    for _ in 0..500 {
        let j = &mut a.cad.joinery;
        j.update(a.revision, a.doc.active_page, a.cad.mode, &ctx)
            .unwrap();
        if j.ready.is_some() {
            a.commit_joinery().unwrap();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("joint validation did not complete")
}

#[test]
fn changing_snap_cannot_discard_a_picked_edge() {
    let ctx = egui::Context::default();
    let mut a = fixture();
    let before = a.doc.clone();
    a.activate_cad(Fingers);
    a.joinery_step(Point::new(15., 10.), true).unwrap();
    a.toggle_cad_snap(&ctx);
    assert_eq!(a.doc, before);
    assert_eq!(a.cad.joinery.edges.len(), 1);
    assert!(a.history.undo.is_empty());
    a.cad.cancel();
    a.toggle_cad_snap(&ctx);
    assert_ne!(a.doc.snapping.enabled, before.snapping.enabled);
}

#[test]
fn joint_preview_is_one_history_step_and_preserves_import_identity() {
    let mut a = fixture();
    let before = a.doc.clone();
    a.activate_cad(Fingers);
    a.joinery_step(Point::new(15., 10.), true).unwrap();
    assert_eq!(
        a.joinery_step(Point::new(11., 28.), true),
        Err(Error::DifferentParts)
    );
    a.joinery_step(Point::new(58., 10.), true).unwrap();
    assert_eq!(a.doc, before);
    let preview = a.cad.joinery.preview.as_ref().unwrap();
    assert_eq!(preview.edits.len(), 2);
    assert_eq!(a.commit_joinery(), Err(Error::Busy));
    confirm(&mut a);
    let pair = a.doc.clone();
    assert_eq!(a.history.undo.len(), 1);
    assert!(pair.objects[0].path().area().abs() > 32. * 18.);
    assert!(pair.objects[1].path().area().abs() < 32. * 18.);
    assert_eq!(pair.objects[2], before.objects[2]);
    a.undo_action();
    assert_eq!(a.doc, before);
    a.redo_action();
    assert_eq!(a.doc, pair);

    let original = &before.objects[2];
    let bounds = original.path().bounding_box();
    let click = Point::new(bounds.x0 + 3., bounds.y1);
    for mode in [ResizeSlots, ResizeTabs] {
        a.activate_cad(mode);
        a.joinery_step(click, true).unwrap();
        assert_eq!(a.cad.joinery.preview.as_ref().unwrap().count, 1);
        confirm(&mut a);
        let o = &a.doc.objects[2];
        assert_eq!(o.id, original.id);
        assert!(o.imported_source.is_some());
        assert_eq!(o.imported_source, original.imported_source);
        assert_eq!(o.placement, original.placement);
        assert_eq!(o.layer_id, original.layer_id);
        assert_eq!(o.processing_assigned, original.processing_assigned);
    }
    a.activate_cad(CurvedSlot);
    a.joinery_step(Point::new(60., 58.), false).unwrap();
    let preview = a.cad.joinery.slot.clone().unwrap();
    a.joinery_step(Point::new(60., 58.), true).unwrap();
    assert_eq!(a.doc.objects.len(), 4);
    for (i, obj) in a.doc.objects.iter().enumerate() {
        let bounds = obj.path().bounding_box();
        for other in &a.doc.objects[..i] {
            assert!(bounds.intersect(other.path().bounding_box()).area() <= 1e-8);
        }
    }
    assert!((a.doc.objects[3].path().area() - preview.area()).abs() < 1e-7);
    let dir = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let save = |doc: &Document, path: &std::path::Path| {
        project_storage::save(doc, path, None, &cancel).unwrap();
        let back = project_storage::load(path, &cancel).unwrap().document;
        assert_eq!(back, *doc)
    };
    save(&a.doc, &dir.path().join("cad.spark"));
    // Opt-in reproduction of the two synthetic review files in a fresh directory.
    if let Some(output) = std::env::var_os("SPARKLINE_CAD_FIXTURE_DIR") {
        let output = std::path::PathBuf::from(output);
        std::fs::create_dir(&output).unwrap();
        save(&before, &output.join("CAD-prima.spark"));
        save(&a.doc, &output.join("CAD-finitura.spark"));
        std::fs::write(output.join("incavi.svg"), NOTCH).unwrap();
    }
}

#[test]
fn interference_or_cancellation_never_writes_the_proposal() {
    let mut a = fixture();
    a.activate_cad(Fingers);
    a.cad.joinery.settings.thickness = 30.;
    a.joinery_step(Point::new(15., 10.), true).unwrap();
    a.joinery_step(Point::new(58., 10.), true).unwrap();
    let before = a.doc.clone();
    let draft = a.cad.joinery.preview.as_ref().unwrap();
    assert_eq!(
        joint::validate(draft, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert_eq!(
        joint::validate(draft, &AtomicBool::new(false)),
        Err(Error::Incompatible)
    );
    a.activate_cad(Segment);
    assert!(a.cad.joinery.preview.is_none());
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
}

#[test]
fn placement_and_layer_are_retained_on_rotated_profiles() {
    let mut a = fixture();
    let pose = a.doc.objects[0]
        .placement
        .rotate_about_world(0.42, Point::new(23., 19.))
        .unwrap();
    a.doc.objects[0].placement = pose;
    let layer = a
        .doc
        .resolve_palette_layer(crate::palette::PaletteKey::Blue)
        .unwrap();
    a.doc.objects[1].layer_id = layer;
    a.activate_cad(Fingers);
    a.joinery_step(pose.map_point(Point::new(16., 10.)), true)
        .unwrap();
    a.joinery_step(Point::new(62., 28.), true).unwrap();
    confirm(&mut a);
    assert_eq!(a.doc.objects[0].placement, pose);
    assert_eq!(a.doc.objects[1].layer_id, layer);
}
