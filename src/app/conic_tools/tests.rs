use super::*;

fn fixture(mode: Mode) -> (Studio, egui::Context, Rect) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.zoom = 10.;
    app.offset = Vec2::ZERO;
    app.snap = false;
    app.doc.snapping.enabled = false;
    app.start_conic(mode);
    (
        app,
        ctx,
        Rect::from_min_size(Pos2::ZERO, Vec2::new(4000., 4000.)),
    )
}
fn click(app: &mut Studio, ctx: &egui::Context, rect: Rect, point: [f64; 2]) {
    let p = app.screen(point, rect);
    assert!(rect.contains(p));
    app.conic_press(ctx, p);
    app.conic_release(ctx, rect, p, egui::Modifiers::NONE);
}
#[test]
fn both_modes_publish_once_after_third_input_and_share_exact_history() {
    for mode in [Mode::CircleThreePoints, Mode::EllipseCenterAxes] {
        let (mut app, ctx, rect) = fixture(mode);
        let before = app.doc.clone();
        click(&mut app, &ctx, rect, [20., 20.]);
        click(&mut app, &ctx, rect, [30., 20.]);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        click(&mut app, &ctx, rect, [25., 30.]);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert!(matches!(app.doc.objects[0].geometry, Geometry::Ellipse));
        assert_eq!(app.selected, Some(app.doc.objects[0].id));
        let after = app.doc.clone();
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&after).unwrap()).unwrap();
        assert_eq!(after, reopened);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }
}
#[test]
fn invalid_third_input_clears_prior_preview_and_keeps_two_points_for_retry() {
    let (mut app, ctx, rect) = fixture(Mode::CircleThreePoints);
    let before = app.doc.clone();
    click(&mut app, &ctx, rect, [20., 20.]);
    click(&mut app, &ctx, rect, [30., 20.]);
    app.conic_hover(&ctx, [25., 30.], egui::Modifiers::NONE);
    assert!(app.conic.as_ref().unwrap().frame.is_some());
    click(&mut app, &ctx, rect, [40., 20.]);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    let session = app.conic.as_ref().unwrap();
    assert_eq!(session.points.len(), 2);
    assert!(session.frame.is_none());
    assert_eq!(app.notice, app.notice_text("conic.error.collinear"));
    app.conic_hover(&ctx, [25., 30.], egui::Modifiers::NONE);
    assert_eq!(app.notice, app.notice_text("conic.circle.third"));
    click(&mut app, &ctx, rect, [25., 30.]);
    assert_eq!(app.doc.objects.len(), 1);
}
#[test]
fn escape_context_change_and_lost_pointer_do_not_commit_partial_shapes() {
    let (mut app, ctx, rect) = fixture(Mode::EllipseCenterAxes);
    let before = app.doc.clone();
    click(&mut app, &ctx, rect, [20., 20.]);
    app.conic_escape(&ctx);
    assert_eq!(app.doc, before);
    assert!(app.conic.as_ref().unwrap().points.is_empty());
    click(&mut app, &ctx, rect, [20., 20.]);
    click(&mut app, &ctx, rect, [30., 20.]);
    let pos = app.screen([25., 30.], rect);
    app.conic_press(&ctx, pos);
    app.conic.as_mut().unwrap().clear_pointer();
    app.conic_release(&ctx, rect, pos, egui::Modifiers::NONE);
    assert_eq!(app.doc, before);
    assert_eq!(app.conic.as_ref().unwrap().points.len(), 2);
    app.changed();
    assert!(app.conic.as_ref().unwrap().points.is_empty());
    click(&mut app, &ctx, rect, [25., 30.]);
    assert_eq!(app.doc, before);
    assert_eq!(app.conic.as_ref().unwrap().points.len(), 1);
    let pos = app.screen([30., 40.], rect);
    app.conic_press(&ctx, pos);
    app.editing_pool = Some(app.doc.active_job);
    app.conic_release(&ctx, rect, pos, egui::Modifiers::NONE);
    assert!(app.conic.as_ref().unwrap().points.is_empty());
    assert_eq!(app.doc, before);
    app.activate_tool(Tool::Rectangle);
    assert!(app.conic.is_none());
}
#[test]
fn established_point_uses_shared_snap_override_without_changing_preferences() {
    let (mut app, ctx, rect) = fixture(Mode::CircleThreePoints);
    app.doc
        .add("Snap target", Geometry::Rectangle, [20., 20.], [10., 10.]);
    app.snap = true;
    app.doc.snapping.enabled = true;
    click(&mut app, &ctx, rect, [70., 50.]);
    let prefs = app.doc.snapping.clone();
    app.conic_hover(&ctx, [20.2, 20.1], egui::Modifiers::NONE);
    assert!(
        app.conic
            .as_ref()
            .unwrap()
            .hover
            .unwrap()
            .distance(Point::new(20., 20.))
            < 1e-9
    );
    app.conic_hover(&ctx, [20.2, 20.1], egui::Modifiers::CTRL);
    assert_eq!(
        app.conic.as_ref().unwrap().hover,
        Some(Point::new(20.2, 20.1))
    );
    assert_eq!(app.doc.snapping, prefs);
}

#[test]
fn fluid842_reselect_keeps_conic_points_and_switch_discards_only_draft() {
    for mode in [Mode::CircleThreePoints, Mode::EllipseCenterAxes] {
        let (mut app, ctx, rect) = fixture(mode);
        let before = app.doc.clone();
        click(&mut app, &ctx, rect, [20., 20.]);
        app.start_conic(mode);
        assert!(app.conic_input_in_progress());
        app.activate_tool(Tool::Rectangle);
        assert!(app.conic.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
