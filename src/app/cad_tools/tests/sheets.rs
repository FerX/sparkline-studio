use super::*;
use crate::{
    document::{ImportedFormat, ImportedSource},
    workspace_canvas as ws,
};

fn sheet() -> Studio {
    let mut a = app();
    a.doc.pages[0].size = [100., 80.];
    a.zoom = 6.;
    a.doc.snapping.enabled = true;
    a.doc.snapping.grid = false;
    a.doc.snapping.nearest = true;
    a.snap = true;
    a
}

#[test]
fn original_and_legacy_axes_leave_adjacent_pages_clickable_in_both_jobs() {
    for version in [38, crate::document::CURRENT_VERSION] {
        let mut a = sheet();
        a.doc.version = version;
        let p1 = a.doc.active_page;
        let j1 = a.doc.active_job;
        let size = a.doc.page_size();
        a.activate_cad(Axes);
        a.cad_step(at(50., 40.), true).unwrap();
        assert_eq!(a.doc.objects.len(), 2);
        let t1 = a.doc.objects[0].layer_id;
        for o in &a.doc.objects {
            assert_eq!(o.drafting.construction, version >= 39);
            let line = o.single_line().unwrap();
            assert!((line.p0.distance(line.p1) - 2. * 100_f64.hypot(80.)).abs() < cad::EPS);
            let guide = a.doc.construction_guide(o).unwrap();
            assert!(guide.admits(Point::new(50., 40.)));
        }
        assert!(a.hit([50., 40.]).is_some());
        assert_eq!(ws::suggest_page_origin(&a.doc, j1), [120., 0.]);
        assert_eq!(ws::suggest_job_origin(&a.doc, size), [0., 100.]);
        assert!(commands::pick(&a.doc, Point::new(130., 40.), 0.01, Parallel).is_err());
        assert!(a.snap_result_with_control([130., 40.1], false).is_none());
        assert!(a.snap_result_with_control([75., 40.1], false).is_some());
        a.doc.snapping.nearest = false;
        assert!(a.snap_result_with_control([0.1, 40.], false).is_none());
        let p2 = a.doc.add_page(j1, "A2", size, [120., 0.]).unwrap();
        a.doc.set_active_page(p2).unwrap();
        a.doc
            .add("Side", Geometry::Rectangle, [10., 15.], [65., 40.]);
        a.doc.add_job("B").unwrap();
        let p3 = a.doc.active_page;
        a.doc.pages[2].origin = [0., 100.];
        a.doc
            .add("Base", Geometry::Rectangle, [12., 10.], [75., 55.]);
        a.doc.set_active_page(p1).unwrap();
        a.tool = Tool::Select;
        for show in [true, false] {
            a.doc.set_layer_visibility(t1, show).unwrap();
            let layout = ws::WorkspaceLayout::from_document(&a.doc);
            for (page, pt) in [(p2, Point::new(130., 40.)), (p3, Point::new(50., 110.))] {
                assert!(a.hit([pt.x, pt.y]).is_none());
                assert_eq!(a.press_page(&layout, pt), Some(page));
                let local = layout.page_at(pt).unwrap().workspace_to_page(pt);
                assert!(a.hit_at_location(page.into(), [local.x, local.y]).is_some());
            }
        }
        a.activate_cad(Through);
        a.cad_step(at(3., 4.), true).unwrap();
        a.activate_page_from_canvas(p2).unwrap();
        assert!(a.cad.reference().is_none());
        a.activate_page_from_canvas(p3).unwrap();
        assert_ne!(a.doc.active_job, j1);
        assert!(commands::pick(&a.doc, Point::new(50., 20.), 0.01, Parallel).is_err());
    }
}

#[test]
fn t1_finite_segments_and_imports_still_occupy_real_space() {
    let mut a = sheet();
    a.doc.version = 38;
    a.activate_cad(Horizontal);
    a.cad_step(at(50., 40.), true).unwrap();
    let o = &mut a.doc.objects[0];
    o.imported_source = Some(ImportedSource {
        format: ImportedFormat::Svg,
        source_sha256: "a".repeat(64),
        element_id: None,
        group_ids: vec![],
    });
    assert!(a.doc.construction_guide(&a.doc.objects[0]).is_none());
    assert!(a.hit([130., 40.]).is_some());
    assert!(ws::suggest_page_origin(&a.doc, a.doc.active_job)[0] > 190.);
    a.doc.objects[0].imported_source = None;
    a.doc.objects[0].name = "Real part".into();
    assert!(a.doc.construction_guide(&a.doc.objects[0]).is_none());
    a.doc.objects[0].name = "CAD guide".into();
    a.doc.objects[0].origin[0] += 2.;
    assert!(a.doc.construction_guide(&a.doc.objects[0]).is_none());
}

#[test]
fn coordinate_input_uses_the_same_construction_and_rejects_empty_guide() {
    let mut a = sheet();
    a.activate_cad(Through);
    for p in [[10.25, 10.25], [25.125, 25.125]] {
        a.cad.point_input = a.page_device_point(a.doc.active_page, p, false);
        a.accept_cad_coordinates();
        assert!(a.cad.error.is_none());
    }
    let g = a
        .doc
        .construction_guide(&a.doc.objects[0])
        .unwrap()
        .visible
        .unwrap();
    assert!(g.p0.distance(Point::ORIGIN) < cad::EPS);
    assert!(g.p1.distance(Point::new(80., 80.)) < cad::EPS);
    let initial = a.doc.clone();
    a.activate_cad(Vertical);
    assert_eq!(a.cad_step(at(100.2, 0.), true), Err(Error::OutsidePage));
    assert_eq!(a.doc, initial);
    assert_eq!(a.history.undo.len(), 1);
    a.undo_action();
    assert!(a.doc.objects.is_empty());
}

#[test]
fn clear_lines_removes_only_page_guides_even_when_hidden_and_undo_restores_the_document() {
    let mut a = sheet();
    let page = a.doc.active_page;
    a.activate_cad(Axes);
    a.cad_step(at(50., 40.), true).unwrap();
    let t1 = a.doc.objects[0].layer_id;
    a.doc.objects[0].name = "Center".into();
    a.activate_cad(Radius);
    a.cad_step(at(25., 35.), true).unwrap();
    a.activate_cad(Half);
    a.cad_step(at(0., 10.), true).unwrap();
    a.cad_step(at(20., 10.), true).unwrap();
    a.activate_cad(Segment);
    a.cad_step(at(15., 22.), true).unwrap();
    let segment = a.doc.objects.last().unwrap().id;
    a.doc.assign_layer(&[segment], t1).unwrap();
    let other = a
        .doc
        .add_page(a.doc.active_job, "B", [100., 80.], [120., 0.])
        .unwrap();
    a.doc.set_active_page(other).unwrap();
    a.activate_cad(Axes);
    a.cad_step(at(50., 40.), true).unwrap();
    a.doc.add_job("Separate").unwrap();
    a.cad_step(at(12., 15.), true).unwrap();
    a.doc.set_active_page(page).unwrap();
    a.doc.set_layer_visibility(t1, false).unwrap();
    let kept = a
        .doc
        .add("Part", Geometry::Rectangle, [10., 10.], [15., 15.]);
    a.activate_cad(Through);
    a.select_single(Some(kept));
    a.cad_step(at(23., 15.), true).unwrap();
    let before = a.doc.clone();
    let mut after = before.clone();
    after.objects.drain(..2);
    let history = a.history.undo.len();
    a.clear_cad_lines();
    assert_eq!(a.doc, after);
    assert_eq!(a.selected_ids(), [kept]);
    assert!(a.cad.reference().is_none());
    assert_eq!(a.history.undo.len(), history + 1);
    a.clear_cad_lines();
    assert_eq!(a.history.undo.len(), history + 1);
    a.undo_action();
    assert_eq!(a.doc, before);
    a.redo_action();
    assert_eq!(a.doc, after);
}

#[test]
fn clear_lines_preserves_imported_geometry_and_uses_the_legacy_signature() {
    for version in [38, crate::document::CURRENT_VERSION] {
        let mut a = sheet();
        a.doc.version = version;
        a.activate_cad(Axes);
        a.cad_step(at(50., 40.), true).unwrap();
        a.doc.objects[0].imported_source = Some(ImportedSource {
            format: ImportedFormat::Svg,
            source_sha256: "a".repeat(64),
            element_id: None,
            group_ids: vec![],
        });
        let mut expected = a.doc.clone();
        expected.objects.pop();
        a.clear_cad_lines();
        assert_eq!(a.doc, expected);
    }
}

#[test]
fn layer_removal_never_converts_construction_axes_to_processing_lines() {
    use crate::commands::layer_removal::{Action, Review};
    let mut app = sheet();
    let destination = app.doc.active_layer_id();
    app.activate_cad(Axes);
    app.cad_step(at(50., 40.), true).unwrap();
    app.doc
        .set_active_layer(app.doc.objects[0].layer_id)
        .unwrap();
    let review = Review::capture(&app.doc);
    assert!(review.guides && review.targets.is_empty());
    assert!(review.propose(&app.doc, Action::Move(destination)).is_err());
    assert!(review
        .propose(&app.doc, Action::Delete)
        .unwrap()
        .objects
        .is_empty());
}
