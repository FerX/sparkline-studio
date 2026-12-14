//! Batch116 input/owner regressions. Uses real canvas input and canonical history.
use super::*;
use crate::document::ArtworkLocation;

fn input(events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
        events,
        modifiers,
        ..Default::default()
    }
}
fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}
fn fixture(tool: Tool) -> (Studio, egui::Context) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.fit = false;
    app.zoom = 1.;
    app.offset = Vec2::ZERO;
    app.snap = false;
    app.doc.pages[0].size = [600., 600.];
    app.activate_tool(tool);
    let _ = ctx.run(input(vec![], egui::Modifiers::NONE), |ctx| app.canvas(ctx));
    (app, ctx)
}
fn begin_drag(app: &mut Studio, ctx: &egui::Context) {
    let start = Pos2::new(150., 180.);
    let _ = ctx.run(
        input(
            vec![
                egui::Event::PointerMoved(start),
                button(start, true),
                egui::Event::PointerMoved(Pos2::new(260., 250.)),
            ],
            egui::Modifiers::NONE,
        ),
        |ctx| app.canvas(ctx),
    );
    assert!(app.canvas_drag_active());
}
#[test]
fn circle_all_quadrants_and_shift_axis_drags_keep_exact_equal_size_one_undo() {
    for (tool, shift, delta) in [
        (Tool::Circle, false, [110., 70.]),
        (Tool::Circle, false, [-110., 70.]),
        (Tool::Circle, false, [110., -70.]),
        (Tool::Circle, false, [-110., -70.]),
        (Tool::Circle, false, [110., 0.]),
        (Tool::Circle, false, [0., -110.]),
        (Tool::Rectangle, true, [110., 0.]),
        (Tool::Ellipse, true, [0., -110.]),
    ] {
        let (mut app, ctx) = fixture(tool);
        app.saved = app.doc.clone();
        let before = app.doc.clone();
        let start = Pos2::new(250., 250.);
        let end = start + Vec2::new(delta[0], delta[1]);
        let mods = egui::Modifiers {
            shift,
            ..Default::default()
        };
        let _ = ctx.run(
            input(
                vec![
                    egui::Event::PointerMoved(start),
                    button(start, true),
                    egui::Event::PointerMoved(end),
                    egui::Event::PointerButton {
                        pos: end,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: mods,
                    },
                ],
                mods,
            ),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.doc.objects.len(), 1, "{tool:?}/{delta:?}");
        let object = &app.doc.objects[0];
        if tool == Tool::Circle {
            let radius = f64::from(delta[0]).hypot(f64::from(delta[1]));
            assert_eq!(object.size, [2. * radius; 2]);
            let center = app.world(start, app.view_zoom_rect.unwrap());
            assert!(
                object
                    .bounds()
                    .center()
                    .distance(Point::new(center[0], center[1]))
                    < 1e-10
            );
        } else {
            assert_eq!(object.size, [110., 110.]);
        }
        assert_eq!(object.location, ArtworkLocation::Page(app.doc.active_page));
        if tool == Tool::Circle {
            assert!(matches!(object.geometry, Geometry::Ellipse));
        }
        app.doc.validate().unwrap();
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc.objects.len(), 1);
    }
}
#[test]
fn cancel_restores_selection_without_phantom_primitive_or_history() {
    let (mut app, ctx) = fixture(Tool::Circle);
    let prior = app
        .doc
        .add("Existing", Geometry::Rectangle, [350., 350.], [20., 20.]);
    app.select_single(Some(prior));
    app.saved = app.doc.clone();
    let before = app.doc.clone();
    begin_drag(&mut app, &ctx);
    assert!(app.primitive_drag.is_some());
    assert_eq!(app.selected, Some(prior));
    assert_eq!(app.doc, before);
    app.activate_tool(Tool::Select);
    assert_eq!(app.doc, before);
    assert_eq!(app.selected_ids(), vec![prior]);
    assert!(!app.dirty());
    assert!(app.history.undo.is_empty());
}
#[test]
fn focus_loss_and_editor_takeover_rollback_unfinished_geometry() {
    for focus_loss in [true, false] {
        let (mut app, ctx) = fixture(Tool::Rectangle);
        let before = app.doc.clone();
        begin_drag(&mut app, &ctx);
        if focus_loss {
            let _ = ctx.run(
                input(
                    vec![egui::Event::WindowFocused(false)],
                    egui::Modifiers::NONE,
                ),
                |ctx| app.canvas(ctx),
            );
        } else {
            app.begin_editor(EditorKind::Measure);
        }
        assert_eq!(app.doc, before);
        assert!(app.primitive_drag.is_none());
        assert!(app.history.undo.is_empty());
        assert!(app.selected_ids().is_empty());
    }
}
#[test]
fn focus_loss_cancels_body_move_but_pointer_departure_does_not_cancel_drawing() {
    let (mut app, ctx) = fixture(Tool::Select);
    let id = app
        .doc
        .add("Body", Geometry::Rectangle, [100., 100.], [100., 100.]);
    let before = app.doc.clone();
    begin_drag(&mut app, &ctx);
    assert!(app.drag.is_some());
    assert_eq!(app.selected, Some(id));
    let _ = ctx.run(
        input(
            vec![egui::Event::WindowFocused(false)],
            egui::Modifiers::NONE,
        ),
        |ctx| app.canvas(ctx),
    );
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.activate_tool(Tool::Circle);
    begin_drag(&mut app, &ctx);
    let _ = ctx.run(
        input(vec![egui::Event::PointerGone], egui::Modifiers::NONE),
        |ctx| app.canvas(ctx),
    );
    assert!(app.primitive_drag.is_some());
    app.cancel_drag();
}
#[test]
fn pan_ends_on_tool_editor_owner_and_focus_changes() {
    for change in 0..4 {
        let (mut app, ctx) = fixture(Tool::Pan);
        app.pan_last = Some(Pos2::new(200., 200.));
        match change {
            0 => app.activate_tool(Tool::Circle),
            1 => app.begin_editor(EditorKind::Measure),
            2 => app.activate_unplaced(app.doc.active_job).unwrap(),
            _ => {
                let _ = ctx.run(
                    input(
                        vec![egui::Event::WindowFocused(false)],
                        egui::Modifiers::NONE,
                    ),
                    |ctx| app.canvas(ctx),
                );
            }
        }
        assert!(app.pan_last.is_none());
    }
}
#[test]
fn modified_shortcuts_do_not_switch_tools_or_fit() {
    let (mut app, ctx) = fixture(Tool::Circle);
    for modifiers in [
        egui::Modifiers::CTRL,
        egui::Modifiers::COMMAND,
        egui::Modifiers::ALT,
        egui::Modifiers::SHIFT,
    ] {
        for key in [Key::V, Key::R, Key::E, Key::H, Key::L, Key::B, Key::F] {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let _ = ctx.run(input(vec![event], modifiers), |ctx| app.shortcuts(ctx));
            assert_eq!(app.tool, Tool::Circle, "{modifiers:?}/{key:?}");
            assert!(!app.fit);
        }
    }
}
#[test]
fn command_c_does_not_close_a_drawing() {
    use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};
    let (mut app, ctx) = fixture(Tool::Select);
    app.start_drawing(DrawingKind::Polyline);
    for world in [
        Point::new(100., 100.),
        Point::new(200., 100.),
        Point::new(200., 200.),
    ] {
        app.drawing_event(DrawingEvent::Click {
            world,
            modifiers: DrawingModifiers::default(),
        });
    }
    let before = app.doc.clone();
    let modifiers = egui::Modifiers::COMMAND;
    let _ = ctx.run(
        input(
            vec![egui::Event::Key {
                key: Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        ),
        |ctx| app.canvas(ctx),
    );
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.drawing_session.is_some());
}
#[test]
fn primitive_press_on_other_page_retains_tool_and_ownership() {
    let (mut app, ctx) = fixture(Tool::Circle);
    let page = app
        .doc
        .add_page(app.doc.active_job, "Second", [300., 300.], [650., 0.])
        .unwrap();
    let before = app.doc.objects.clone();
    let start = Pos2::new(750., 150.);
    let end = Pos2::new(860., 220.);
    let _ = ctx.run(
        input(
            vec![
                egui::Event::PointerMoved(start),
                button(start, true),
                egui::Event::PointerMoved(end),
                button(end, false),
            ],
            egui::Modifiers::NONE,
        ),
        |ctx| app.canvas(ctx),
    );
    assert_eq!(app.doc.active_page, page);
    assert_eq!(app.tool, Tool::Circle);
    assert_eq!(app.doc.objects.len(), before.len() + 1);
    assert_eq!(
        app.doc.objects.last().unwrap().location,
        ArtworkLocation::Page(page)
    );
    let object = app.doc.objects.last().unwrap();
    assert_eq!(object.size, [2. * 110_f64.hypot(70.); 2]);
    let center = app.world(start, app.view_zoom_rect.unwrap());
    assert!(
        object
            .bounds()
            .center()
            .distance(Point::new(center[0], center[1]))
            < 1e-10
    );
    assert_eq!(app.history.undo.len(), 1);
}
#[test]
fn page_wins_overlap_unless_pool_is_explicitly_active() {
    let (mut app, ctx) = fixture(Tool::Select);
    let page_id = app
        .doc
        .add("Page", Geometry::Rectangle, [100., 100.], [100., 100.]);
    let pool_id = app
        .doc
        .add("Pool", Geometry::Rectangle, [100., 100.], [100., 100.]);
    app.doc.move_objects_to_unplaced(&[pool_id]).unwrap();
    let before = app.doc.clone();
    for pool_active in [false, true] {
        if pool_active {
            app.activate_unplaced(app.doc.active_job).unwrap();
        }
        let pos = Pos2::new(150., 180.);
        let _ = ctx.run(
            input(
                vec![
                    egui::Event::PointerMoved(pos),
                    button(pos, true),
                    button(pos, false),
                ],
                egui::Modifiers::NONE,
            ),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(
            app.selected,
            Some(if pool_active { pool_id } else { page_id })
        );
        assert_eq!(app.editing_pool.is_some(), pool_active);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

fn endpoint_fixture_474(tool: Tool, zoom: f32) -> (Studio, egui::Context, u64) {
    let (mut app, ctx) = fixture(tool);
    ctx.enable_accesskit();
    app.zoom = zoom;
    app.snap = true;
    app.doc.snapping = crate::preferences::SnapPreferences {
        enabled: true,
        endpoint: true,
        midpoint: false,
        center: false,
        intersections: false,
        perpendicular: false,
        tangent: false,
        nearest: false,
        grid: false,
        ..Default::default()
    };
    let id = app
        .doc
        .add("Snap target", Geometry::Rectangle, [200., 200.], [40., 30.]);
    app.select_single(Some(id));
    let _ = ctx.run(input(vec![], egui::Modifiers::NONE), |ctx| app.canvas(ctx));
    (app, ctx, id)
}

#[test]
fn first_point_hover_and_circle_center_match_selected_rectangle_corner_474() {
    for zoom in [0.75, 2.] {
        let (mut app, ctx, target) = endpoint_fixture_474(Tool::Circle, zoom);
        let before = app.doc.clone();
        let rect = app.view_zoom_rect.unwrap();
        let start = app.screen([201., 201.], rect);
        let end = app.screen([241., 231.], rect);
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(start)],
                egui::Modifiers::NONE,
            ),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.snap_feedback.unwrap().point, Point::new(200., 200.));
        let _ = ctx.run(input(vec![], egui::Modifiers::NONE), |ctx| app.canvas(ctx));
        assert!(app.snap_feedback.is_some(), "hover survives idle frames");
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let _ = ctx.run(
            input(vec![button(start, true)], egui::Modifiers::NONE),
            |ctx| app.canvas(ctx),
        );
        assert!(app.primitive_drag.is_some());
        assert_eq!(app.snap_feedback.unwrap().point, Point::new(200., 200.));
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(end), button(end, false)],
                egui::Modifiers::NONE,
            ),
            |ctx| app.canvas(ctx),
        );
        let object = app
            .doc
            .objects
            .iter()
            .find(|object| object.id != target)
            .unwrap();
        assert_eq!(object.bounds().center(), Point::new(200., 200.));
        assert_eq!(object.size, [100., 100.]);
        assert_eq!(app.doc.objects[0], before.objects[0]);
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }
}

#[test]
fn primitive_first_point_hover_respects_master_and_clears_on_departure_474() {
    for tool in [Tool::Rectangle, Tool::Circle, Tool::Ellipse] {
        let (mut app, ctx, _) = endpoint_fixture_474(tool, 1.);
        ctx.set_os(egui::os::OperatingSystem::Mac);
        let before = app.doc.clone();
        let rect = app.view_zoom_rect.unwrap();
        let start = app.screen([201., 201.], rect);
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(start)],
                egui::Modifiers::CTRL,
            ),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.snap_feedback.unwrap().point, Point::new(200., 200.));
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(Pos2::new(1., 1.))],
                egui::Modifiers::NONE,
            ),
            |ctx| app.canvas(ctx),
        );
        assert!(app.snap_feedback.is_none());
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(start)],
                egui::Modifiers::NONE,
            ),
            |ctx| app.canvas(ctx),
        );
        assert!(app.snap_feedback.is_some());
        let _ = ctx.run(
            input(vec![egui::Event::PointerGone], egui::Modifiers::NONE),
            |ctx| app.canvas(ctx),
        );
        assert!(app.snap_feedback.is_none());
        app.snap = false;
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(start)],
                egui::Modifiers::CTRL,
            ),
            |ctx| app.canvas(ctx),
        );
        assert!(
            app.snap_feedback.is_none(),
            "initial Ctrl does not invert the master"
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn circle_release_uses_event_control_without_moving_the_snapped_center_474() {
    let (mut app, ctx, target) = endpoint_fixture_474(Tool::Circle, 1.);
    let rect = app.view_zoom_rect.unwrap();
    let start = app.screen([201., 201.], rect);
    let end = app.screen([241., 231.], rect);
    let raw_end = app.world(end, rect);
    let preferences = app.doc.snapping.clone();
    let _ = ctx.run(
        input(
            vec![
                egui::Event::PointerMoved(start),
                button(start, true),
                egui::Event::PointerMoved(end),
            ],
            egui::Modifiers::NONE,
        ),
        |ctx| app.canvas(ctx),
    );
    let _ = ctx.run(
        input(
            vec![egui::Event::PointerButton {
                pos: end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::CTRL,
            }],
            egui::Modifiers::NONE,
        ),
        |ctx| app.canvas(ctx),
    );
    let circle = app
        .doc
        .objects
        .iter()
        .find(|object| object.id != target)
        .unwrap();
    let expected = (raw_end[0] - 200.).hypot(raw_end[1] - 200.);
    assert_eq!(circle.size, [2. * expected; 2]);
    assert!(circle.bounds().center().distance(Point::new(200., 200.)) < 1e-10);
    assert_eq!(app.doc.snapping, preferences);
    assert!(app.snap);
    assert_eq!(app.history.undo.len(), 1);
}
