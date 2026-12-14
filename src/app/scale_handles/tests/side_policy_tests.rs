use super::*;

fn event(pos: Pos2, pressed: bool, shift: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers {
            shift,
            ..Default::default()
        },
    }
}
fn movement(target: ScaleTarget, zoom: f32, x: f64, y: f64) -> Vec2 {
    Vec2::new(
        ((target.point[0] - target.opposite[0]) * x * f64::from(zoom)) as f32,
        ((target.point[1] - target.opposite[1]) * y * f64::from(zoom)) as f32,
    )
}

#[test]
fn every_side_deforms_only_its_axis_with_either_numeric_lock() {
    for index in 4..8 {
        for numeric_lock in [false, true] {
            for shift in [false, true] {
                let (mut app, rect) = setup();
                let before = app.doc.clone();
                let bounds = before.objects[0].bounds();
                let target = scale_targets(bounds)[index];
                let start = app.scale_target_screen(target, rect);
                let mut end = start + movement(target, app.zoom, 0.5, 0.5);
                if target.axes[0] {
                    end.y += 17.;
                } else {
                    end.x += 17.;
                }
                assert!(app.scale_handle_event(
                    &event(start, true, shift),
                    rect,
                    true,
                    numeric_lock,
                    false
                ));
                app.scale_handle_event(
                    &egui::Event::PointerMoved(end),
                    rect,
                    true,
                    numeric_lock,
                    false,
                );
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
                app.scale_handle_event(&event(end, false, shift), rect, true, numeric_lock, false);
                let result = app.doc.objects[0].bounds();
                assert!(
                    (result.width() - if target.axes[0] { 90. } else { 60. }).abs() < 1e-8,
                    "side {index}, numeric lock {numeric_lock}"
                );
                assert!(
                    (result.height() - if target.axes[1] { 45. } else { 30. }).abs() < 1e-8,
                    "side {index}, numeric lock {numeric_lock}"
                );
                assert_eq!(app.history.undo.len(), 1);
                if target.axes[0] {
                    assert_eq!([result.y0, result.y1], [bounds.y0, bounds.y1]);
                } else {
                    assert_eq!([result.x0, result.x1], [bounds.x0, bounds.x1]);
                }
                let after = app.doc.clone();
                app.undo_action();
                assert_eq!(app.doc, before);
                app.redo_action();
                assert_eq!(app.doc, after);
            }
        }
    }
}

#[test]
fn side_policy_stays_free_when_numeric_lock_changes_during_drag() {
    let (mut app, rect) = setup();
    let target = scale_targets(app.doc.objects[0].bounds())[5];
    let start = app.scale_target_screen(target, rect);
    let end = start + movement(target, app.zoom, 0.5, 0.5);
    app.scale_handle_event(&button(start, true), rect, true, true, false);
    app.scale_handle_event(&egui::Event::PointerMoved(end), rect, true, false, false);
    app.scale_handle_event(&button(end, false), rect, true, true, false);
    let bounds = app.doc.objects[0].bounds();
    assert!((bounds.width() - 90.).abs() < 1e-8);
    assert_eq!([bounds.y0, bounds.y1], [50., 80.]);
}

#[test]
fn every_corner_stays_proportional_for_both_numeric_lock_values() {
    for index in 0..4 {
        for numeric_lock in [false, true] {
            let (mut app, rect) = setup();
            let before = app.doc.clone();
            let target = scale_targets(before.objects[0].bounds())[index];
            let start = app.scale_target_screen(target, rect);
            let end = start + movement(target, app.zoom, 0.5, 0.1);
            app.scale_handle_event(&button(start, true), rect, true, numeric_lock, false);
            app.scale_handle_event(
                &egui::Event::PointerMoved(end),
                rect,
                true,
                numeric_lock,
                false,
            );
            app.scale_handle_event(&button(end, false), rect, true, numeric_lock, false);
            let bounds = app.doc.objects[0].bounds();
            assert!((bounds.width() - 90.).abs() < 1e-8);
            assert!((bounds.height() - 45.).abs() < 1e-8);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }
}

#[test]
fn side_release_past_opposite_refuses_instead_of_committing_preview() {
    for index in 4..8 {
        let (mut app, rect) = setup();
        let before = app.doc.clone();
        let target = scale_targets(before.objects[0].bounds())[index];
        let start = app.scale_target_screen(target, rect);
        let valid = start + movement(target, app.zoom, 0.5, 0.5);
        let invalid = start + movement(target, app.zoom, -1.5, -1.5);
        app.scale_handle_event(&button(start, true), rect, true, true, false);
        app.scale_handle_event(&egui::Event::PointerMoved(valid), rect, true, true, false);
        app.scale_handle_event(&button(invalid, false), rect, true, true, false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.notice,
            app.notice_text("transform.notice.scale_collapse")
        );
    }
}
