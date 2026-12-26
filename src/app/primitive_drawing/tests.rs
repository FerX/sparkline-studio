use super::*;
use crate::document::Geometry;
use crate::placement::AffinePlacement;
use eframe::egui::{Event, Key, Modifiers, PointerButton, RawInput, Vec2};

fn frame(app: &mut Studio, ctx: &egui::Context, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            events,
            ..Default::default()
        },
        |ctx| app.canvas(ctx),
    )
}

fn fixture(tool: Tool, zoom: f32) -> (Studio, egui::Context, Rect) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let id = app
        .doc
        .add("Existing", Geometry::Rectangle, [1., 1.], [1., 1.]);
    app.saved = app.doc.clone();
    app.select_single(Some(id));
    app.activate_tool(tool);
    app.zoom = zoom;
    app.fit = false;
    app.offset = Vec2::new(30., 30.);
    app.snap = false;
    app.doc.snapping.enabled = false;
    let _ = frame(&mut app, &ctx, vec![]);
    let rect = app.view_zoom_rect.unwrap();
    (app, ctx, rect)
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

#[test]
fn native_drag_events_keep_the_document_confirmed_until_one_exact_commit() {
    let start = [20., 20.];
    let end = [32., 25.];
    for (tool, diameter, ratio, size) in [
        (Tool::Rectangle, false, None, [12., 5.]),
        (Tool::Circle, false, None, [26., 26.]),
        (Tool::Circle, true, None, [13., 13.]),
        (Tool::Ellipse, false, None, [12., 5.]),
        (Tool::Ellipse, false, Some(0.5), [13., 6.5]),
    ] {
        let (mut app, ctx, rect) = fixture(tool, 8.);
        app.circle_diameter = diameter;
        app.ellipse_axis_ratio = ratio;
        let before = app.doc.clone();
        let revision = app.revision;
        let selection = app.selection.clone();
        let start = app.screen(start, rect);
        let end = app.screen(end, rect);
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(start),
                button(start, true, Modifiers::NONE),
            ],
        );
        assert!(app.canvas_drag_active());
        assert!(!app.document_editors_idle());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        let middle = start.lerp(end, 0.5);
        let _ = frame(&mut app, &ctx, vec![Event::PointerMoved(middle)]);
        let rendered = frame(&mut app, &ctx, vec![Event::PointerMoved(end)]);
        let preview = app.primitive_drag.as_ref().unwrap().frame.unwrap();
        assert_eq!(preview.size, size);
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert_eq!(app.selection, selection);
        assert!(app.history.undo.is_empty());
        assert!(rendered.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Path(path) if path.points.len() >= 4)
        }));
        let _ = frame(&mut app, &ctx, vec![button(end, false, Modifiers::NONE)]);
        let object = app.doc.objects.last().unwrap();
        assert_eq!(object.path(), preview.path());
        assert_eq!(object.geometry, preview.kind.geometry());
        assert_eq!(app.selected, Some(object.id));
        assert_eq!(app.revision, revision + 1);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.primitive_drag.is_none());
        app.undo_action();
        assert_eq!(app.doc, before);
    }
}

#[test]
fn a_click_creates_nothing_but_a_real_minimum_size_drag_is_valid() {
    let (mut app, ctx, rect) = fixture(Tool::Rectangle, 50.);
    let start = app.screen([2., 2.], rect);
    let end = app.screen([2.08, 2.08], rect);
    let before = app.doc.clone();
    let revision = app.revision;
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            button(start, false, Modifiers::NONE),
        ],
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            Event::PointerMoved(end),
            button(end, false, Modifiers::NONE),
        ],
    );
    assert_eq!(app.doc.objects.len(), before.objects.len() + 1);
    assert_eq!(app.doc.objects.last().unwrap().size, [0.1, 0.1]);
    assert_eq!(app.history.undo.len(), 1);
}

#[test]
fn release_uses_the_event_modifiers_and_clears_a_collapsed_frame() {
    let (mut app, ctx, rect) = fixture(Tool::Rectangle, 8.);
    let before = app.doc.clone();
    let start = app.screen([10., 10.], rect);
    let end = app.screen([20., 16.], rect);
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            Event::PointerMoved(end),
            button(end, false, Modifiers::SHIFT),
        ],
    );
    assert_eq!(app.doc.objects.last().unwrap().size, [10., 10.]);
    app.undo_action();
    assert_eq!(app.doc, before);
    let revision = app.revision;
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            Event::PointerMoved(end),
            button(start, false, Modifiers::NONE),
        ],
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
}

#[test]
fn temporary_snap_override_changes_the_release_without_changing_the_document_setting() {
    let (mut app, ctx, rect) = fixture(Tool::Rectangle, 8.);
    app.doc.snapping.enabled = true;
    app.doc.snapping.grid = true;
    app.doc.snapping.grid_step_mm = 5.;
    app.snap = true;
    let before = app.doc.clone();
    let start = app.screen([10., 10.], rect);
    let end = app.screen([20.5, 15.5], rect);
    for (mods, expected) in [(Modifiers::NONE, [10., 5.]), (Modifiers::CTRL, [10.5, 5.5])] {
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(start),
                button(start, true, Modifiers::NONE),
                Event::PointerMoved(end),
                button(end, false, mods),
            ],
        );
        assert_eq!(app.doc.objects.last().unwrap().size, expected);
        assert_eq!(app.doc.snapping, before.snapping);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
}

#[test]
fn loss_of_focus_and_escape_discard_the_draft_without_history() {
    for cancel in [
        Event::WindowFocused(false),
        Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ] {
        let (mut app, ctx, rect) = fixture(Tool::Ellipse, 8.);
        let before = app.doc.clone();
        let revision = app.revision;
        let start = app.screen([10., 10.], rect);
        let end = app.screen([20., 16.], rect);
        let _ = frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(start),
                button(start, true, Modifiers::NONE),
                Event::PointerMoved(end),
            ],
        );
        assert!(app.primitive_drag.as_ref().unwrap().frame.is_some());
        let _ = frame(
            &mut app,
            &ctx,
            vec![cancel, button(end, false, Modifiers::NONE)],
        );
        assert!(!app.canvas_drag_active());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn stale_layer_or_external_commit_never_rolls_back_confirmed_work() {
    let (mut app, ctx, rect) = fixture(Tool::Rectangle, 8.);
    let other_layer = app
        .doc
        .add_layer(
            "Second",
            [81, 79, 64],
            crate::document::LayerMode::Line,
            1000.,
            20.,
        )
        .unwrap();
    let start = app.screen([10., 10.], rect);
    let end = app.screen([20., 16.], rect);
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            Event::PointerMoved(end),
        ],
    );
    app.doc.set_active_layer(other_layer).unwrap();
    let confirmed = app.doc.clone();
    let revision = app.revision;
    let _ = frame(&mut app, &ctx, vec![button(end, false, Modifiers::NONE)]);
    assert_eq!(app.doc, confirmed);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            Event::PointerMoved(end),
        ],
    );
    app.doc.name = "Concurrently adopted".into();
    assert!(app.commit_change(confirmed));
    let committed = app.doc.clone();
    let _ = frame(&mut app, &ctx, vec![button(end, false, Modifiers::NONE)]);
    assert_eq!(app.doc, committed);
    assert_eq!(app.revision, revision + 1);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.primitive_drag.is_none());
}

#[test]
fn analytic_frames_keep_the_configured_geometry() {
    let (circle, _) = Mode::CircleRadius
        .frame([20., 20.], [23., 24.], false)
        .unwrap();
    assert_eq!(circle.origin, [15., 15.]);
    assert_eq!(circle.size, [10., 10.]);
    assert_eq!(circle.placement, AffinePlacement::identity());
    let (ellipse, contact) = Mode::EllipseAxes { ratio: 0.5 }
        .frame([10., 10.], [16., 18.], true)
        .unwrap();
    let offset = 5. * 2_f64.sqrt();
    assert!(contact.distance(Point::new(10. + offset, 10. + offset)) < 1e-8);
    assert_eq!(ellipse.size, [10., 5.]);
    assert_eq!(ellipse.kind, PrimitiveKind::Ellipse);
}

#[test]
fn rectangle_by_center_uses_independent_dimensions_and_one_undo() {
    let mut app = Studio::initialize(&egui::Context::default(), false, None);
    app.set_tool(Tool::Rectangle);
    let before = app.doc.clone();
    let input = RectangleInput {
        location: app.doc.active_page.into(),
        center: [30., 35.],
        size: [30., 20.],
    };
    let [x, y] = app.page_device_point(input.location, input.center, true);
    assert!(app.insert_rectangle(input));
    let o = app.doc.objects.last().unwrap();
    assert_eq!(o.origin, [x - 15., y - 10.]);
    assert_eq!(o.size, input.size);
    assert_eq!(o.layer_id, before.active_layer_id());
    app.end_live_shape();
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn fluid842_pan_owns_the_release() {
    use crate::drawing::DrawingKind;
    for test in [
        "click",
        "space-click",
        "space-drag",
        "early-release",
        "single-frame",
        "lost-focus",
        "middle",
    ] {
        let (mut app, ctx, rect) = fixture(Tool::Select, 8.);
        app.start_drawing(DrawingKind::Line);
        let before = app.doc.objects.len();
        let start = app.screen([20., 20.], rect);
        let end = app.screen([40., 40.], rect);
        let key = |pressed| Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(start),
                button(start, true, Modifiers::NONE),
            ],
        );
        frame(&mut app, &ctx, vec![button(start, false, Modifiers::NONE)]);
        let first = app.drawing_session.as_ref().map(|s| s.source_point_count());
        assert_eq!(first, Some(1));
        if test == "single-frame" {
            frame(
                &mut app,
                &ctx,
                vec![
                    Event::PointerMoved(end),
                    key(true),
                    button(end, true, Modifiers::NONE),
                    key(false),
                    button(end, false, Modifiers::NONE),
                ],
            );
        } else if test == "middle" {
            let middle = |pressed| Event::PointerButton {
                pos: end,
                button: PointerButton::Middle,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(
                &mut app,
                &ctx,
                vec![Event::PointerMoved(end), middle(true), middle(false)],
            );
        } else {
            if test != "click" {
                frame(&mut app, &ctx, vec![key(true)]);
            }
            frame(
                &mut app,
                &ctx,
                vec![Event::PointerMoved(end), button(end, true, Modifiers::NONE)],
            );
            if test == "lost-focus" {
                frame(
                    &mut app,
                    &ctx,
                    vec![Event::WindowFocused(false), key(false)],
                );
                frame(&mut app, &ctx, vec![Event::WindowFocused(true)]);
            }
            if test == "early-release" {
                frame(&mut app, &ctx, vec![key(false)]);
            }
            let pos = if test == "space-drag" {
                end + Vec2::new(10., 10.)
            } else {
                end
            };
            frame(&mut app, &ctx, vec![Event::PointerMoved(pos)]);
            frame(&mut app, &ctx, vec![button(pos, false, Modifiers::NONE)]);
            frame(&mut app, &ctx, vec![key(false)]);
        }
        let draw = test == "click";
        assert_eq!(app.doc.objects.len(), before + usize::from(draw), "{test}");
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_point_count(),
            usize::from(!draw)
        );
        assert_eq!(app.history.undo.len(), usize::from(draw));

        if !draw {
            let next = app.screen([50., 45.], rect);
            frame(
                &mut app,
                &ctx,
                vec![
                    Event::PointerMoved(next),
                    button(next, true, Modifiers::NONE),
                ],
            );
            frame(&mut app, &ctx, vec![button(next, false, Modifiers::NONE)]);
            assert_eq!(app.doc.objects.len(), before + 1, "{test}");
            assert_eq!(app.history.undo.len(), 1);
        }
    }
}

#[test]
fn fluid842_modal_owns_keys_and_a_different_tool_discards_only_the_draft() {
    use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};
    for key in [Key::C, Key::Enter, Key::Escape] {
        let (mut app, ctx, _) = fixture(Tool::Select, 8.);
        let original = app.doc.clone();
        app.start_drawing(DrawingKind::Polyline);
        for world in [
            Point::new(20., 20.),
            Point::new(40., 20.),
            Point::new(40., 40.),
        ] {
            app.drawing_event(DrawingEvent::Click {
                world,
                modifiers: DrawingModifiers::default(),
            });
        }
        app.about_open = true;
        frame(
            &mut app,
            &ctx,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_point_count(),
            3
        );
        app.about_open = false;
        for tool in [Tool::Rectangle, Tool::Circle, Tool::Select] {
            app.activate_tool(tool);
            assert_eq!(app.tool, tool);
            assert!(app.drawing_session.is_none());
        }
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn fluid842_focus_loss_discards_pending_handles_and_radial_drags() {
    use crate::drawing::DrawingKind;
    for kind in [
        DrawingKind::BezierPath,
        DrawingKind::Star {
            tips: 5,
            inner_ratio: 0.5,
        },
    ] {
        let (mut app, ctx, rect) = fixture(Tool::Select, 8.);
        app.start_drawing(kind);
        let original = app.doc.clone();
        let start = app.screen([20., 20.], rect);
        let end = app.screen([40., 40.], rect);
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(start),
                button(start, true, Modifiers::NONE),
            ],
        );
        let session = app.drawing_session.as_ref().unwrap();
        assert!(session.is_dragging_handle() || session.is_dragging_radial());
        frame(&mut app, &ctx, vec![Event::WindowFocused(false)]);
        frame(
            &mut app,
            &ctx,
            vec![
                Event::WindowFocused(true),
                Event::PointerMoved(end),
                button(end, false, Modifiers::NONE),
            ],
        );
        let session = app.drawing_session.as_ref().unwrap();
        assert!(!session.is_dragging_handle() && !session.is_dragging_radial());
        assert_eq!(session.source_point_count(), 0);
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
    }
}
