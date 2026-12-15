use super::*;
use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};

fn fixture() -> (Studio, egui::Context, u64) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.activate_tool(Tool::Rectangle);
    let id = app
        .doc
        .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 40.]);
    app.select_single(Some(id));
    app.saved = app.doc.clone();
    app.bind_created_shape(id);
    (app, ctx, id)
}
#[test]
fn diagnostic_ellipse_uses_both_axes_without_changing_the_source() {
    let (mut app, _, _) = fixture();
    let id = app.doc.add("Oval", Geometry::Ellipse, [4., 5.], [76., 44.]);
    let before = app.doc.clone();
    assert!(app.reveal_live_shape(id, None));
    assert_eq!(app.tool, Tool::Ellipse);
    assert!(matches!(
        app.live_shapes.binding.as_ref().unwrap().parameters,
        Parameters::Ellipse { axes: [76., 44.] }
    ));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

impl Studio {
    fn request_fixture_shape(&mut self, parameters: Parameters) {
        self.request_live_shape(parameters, self.live_shapes.field);
    }
}

fn settle(app: &mut Studio, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_live_shape(ctx));
        if !app.live_shapes.busy() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "live shape worker did not finish"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
fn continuous_updates_use_one_history_entry_and_keep_binding_for_next_edit() {
    let (mut app, ctx, id) = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    app.live_shapes.field = Some(egui::Id::new("width in progress"));
    app.request_fixture_shape(Parameters::Rectangle { size: [50., 60.] });
    settle(&mut app, &ctx);
    assert_eq!(app.doc.objects[0].size, before.objects[0].size);
    assert_eq!(app.live_shapes.displayed_shape().unwrap().size, [50., 60.]);
    assert_eq!(app.revision, revision);
    assert!(!app.dirty());
    assert_eq!(app.history.undo.len(), 0);
    assert!(app.live_shape_current());
    app.request_fixture_shape(Parameters::Rectangle { size: [70., 80.] });
    assert_eq!(app.live_shapes.displayed_shape().unwrap().size, [50., 60.]);
    settle(&mut app, &ctx);
    assert_eq!(app.live_shapes.displayed_shape().unwrap().size, [70., 80.]);
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), 0);
    app.live_shapes.update_field(None, false);
    app.finish_live_shape_transaction();
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.live_shape_current());
    assert_eq!(app.selected, Some(id));
    let after = app.doc.clone();
    app.undo_action();
    assert_eq!(app.doc, before);
    assert!(app.live_shapes.binding.is_none());
    app.redo_action();
    assert_eq!(app.doc, after);
}
#[test]
fn rapid_requests_coalesce_and_cancelled_worker_cannot_publish() {
    let (mut app, ctx, _) = fixture();
    app.request_fixture_shape(Parameters::Rectangle { size: [50., 60.] });
    let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_live_shape(ctx));
    let token = Arc::clone(&app.live_shapes.job.as_ref().unwrap().cancel);
    for value in 61..=100 {
        app.request_fixture_shape(Parameters::Rectangle {
            size: [f64::from(value), 80.],
        });
    }
    assert!(token.load(Ordering::Acquire));
    assert!(app.live_shapes.job.is_some());
    assert_eq!(
        app.live_shapes.draft.as_ref().map(|draft| draft.parameters),
        Some(Parameters::Rectangle { size: [100., 80.] })
    );
    settle(&mut app, &ctx);
    assert_eq!(app.doc.objects[0].size, [100., 80.]);
    assert_eq!(app.history.undo.len(), 1);
}
#[test]
fn selection_tool_revision_and_owner_changes_reject_stale_results() {
    for change in 0..4 {
        let (mut app, ctx, id) = fixture();
        let before = app.doc.clone();
        app.request_fixture_shape(Parameters::Rectangle { size: [50., 60.] });
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_live_shape(ctx));
        match change {
            0 => {
                app.select_single(None);
                app.select_single(Some(id));
            }
            1 => app.activate_tool(Tool::Circle),
            2 => app.changed(),
            _ => {
                app.editing_pool = Some(app.doc.active_job);
            }
        }
        settle(&mut app, &ctx);
        assert_eq!(app.doc, before, "stale context {change}");
        assert!(app.live_shapes.binding.is_none());
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn external_commit_keeps_only_the_confirmed_document_and_cancels_the_preview() {
    let (mut app, ctx, _) = fixture();
    let original = app.doc.clone();
    app.live_shapes.field = Some(egui::Id::new("width in progress"));
    app.request_fixture_shape(Parameters::Rectangle { size: [50., 60.] });
    settle(&mut app, &ctx);
    app.doc.objects[0].name = "Renamed".into();
    assert!(app.commit_change(original.clone()));
    assert_eq!(app.doc.objects[0].size, [30., 40.]);
    assert!(app.live_shapes.displayed_shape().is_none());
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, original);
}

fn inject_result(app: &mut Studio, result: Result<Proposal, String>) -> Arc<AtomicBool> {
    let draft = app.live_shapes.draft.as_mut().unwrap();
    draft.queued = false;
    let (sender, rx) = mpsc::sync_channel(1);
    sender.send(result).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    app.live_shapes.job = Some(Job {
        serial: draft.serial,
        cancel: Arc::clone(&cancel),
        rx,
    });
    cancel
}

fn key(key: Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn escape_and_window_focus_loss_win_against_a_queued_success() {
    for focused in [true, false] {
        let (mut app, ctx, id) = fixture();
        let before = app.doc.clone();
        let revision = app.revision;
        let next = Parameters::Rectangle { size: [53., 68.] };
        let result =
            crate::commands::live_shapes::propose(&before, id, next, &AtomicBool::new(false));
        assert!(result.is_ok());
        app.request_fixture_shape(next);
        let cancel = inject_result(&mut app, result);
        let _ = ctx.run(
            egui::RawInput {
                focused,
                events: if focused {
                    vec![key(Key::Escape)]
                } else {
                    vec![]
                },
                ..Default::default()
            },
            |ctx| {
                app.poll_live_shape(ctx);
                app.shortcuts(ctx);
            },
        );
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert!(!app.continuous_edit_active());
        assert!(app.live_shape_current());
        assert!(app.live_shapes.displayed_shape().is_none());
    }
}

#[test]
fn save_and_preparation_wait_for_confirmation_without_queuing_output() {
    let (mut app, ctx, _) = fixture();
    let original_key = app.build_daily_context().unwrap().key;
    let before = app.doc.clone();
    app.request_fixture_shape(Parameters::Rectangle { size: [35., 45.] });
    assert!(!app.save(false));
    assert!(!app.project_io.is_busy());
    app.start_preview(&ctx);
    assert!(app.job.is_none() && app.daily.action.is_none());
    app.open_pdf_export();
    assert!(!app.pdf_export.active());
    app.open_source_svg_export();
    assert!(app.source_export_job.is_none());
    app.export_plan();
    assert!(app.export_review.is_none());
    assert_eq!(
        app.notice,
        app.notice_text("drawing.live.finish_before_output")
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.build_daily_context().unwrap().key, original_key);
    settle(&mut app, &ctx);
    assert_ne!(app.build_daily_context().unwrap().key, original_key);
    assert!(app.job.is_none() && app.daily.action.is_none());
    assert_eq!(app.history.undo.len(), 1);
}

#[test]
fn returning_to_the_confirmed_value_drops_the_projection_without_history() {
    let (mut app, ctx, _) = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    app.live_shapes.field = Some(egui::Id::new("dragging width"));
    app.request_fixture_shape(Parameters::Rectangle { size: [55., 40.] });
    settle(&mut app, &ctx);
    assert!(app.live_shapes.displayed_shape().is_some());
    app.request_fixture_shape(Parameters::Rectangle { size: [30., 40.] });
    app.live_shapes.update_field(None, false);
    settle(&mut app, &ctx);
    assert!(app.live_shapes.displayed_shape().is_none());
    assert!(!app.continuous_edit_active());
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
}

#[test]
fn focused_width_followed_by_enter_without_input_preserves_exact_dimensions() {
    let (mut app, ctx, id) = fixture();
    app.doc.objects[0].size[0] = 30.123_456_789;
    app.bind_created_shape(id);
    let before = app.doc.clone();
    let mut frame = |events| {
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                app.poll_live_shape(ctx);
                app.live_shape_sidebar(ctx);
            },
        );
    };
    frame(vec![]);
    let width = ctx
        .data(|data| data.get_temp(egui::Id::new(("live-shape-field", "drawing.live.width"))))
        .unwrap();
    ctx.memory_mut(|memory| memory.request_focus(width));
    frame(vec![]);
    assert!(ctx.memory(|memory| memory.has_focus(width)));
    frame(vec![key(Key::Enter)]);
    assert!(!ctx.memory(|memory| memory.has_focus(width)));
    settle(&mut app, &ctx);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

fn workspace_frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 1000.))),
            events,
            ..Default::default()
        },
        |ctx| {
            app.poll_live_shape(ctx);
            app.shortcuts(ctx);
            app.workspace(ctx);
        },
    );
}

fn focus_dimension(ctx: &egui::Context, dimension: &str) -> egui::Id {
    let key = egui::Id::new(("live-shape-field", dimension));
    let id = ctx.data(|data| data.get_temp(key)).unwrap();
    ctx.memory_mut(|memory| memory.request_focus(id));
    id
}

#[test]
fn finishing_width_takes_priority_over_a_canvas_gesture_or_an_unedited_field() {
    for canvas in [true, false] {
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        workspace_frame(&mut app, &ctx, vec![]);
        focus_dimension(&ctx, "drawing.live.width");
        workspace_frame(&mut app, &ctx, vec![]);
        assert!(!app.live_shape_blocks_output());
        workspace_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                egui::Event::Text("55".into()),
            ],
        );
        assert!(app.live_shape_blocks_output());
        let next_field = if canvas {
            let start = Pos2::new(320., 350.);
            let end = Pos2::new(520., 450.);
            workspace_frame(
                &mut app,
                &ctx,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton {
                        pos: start,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerMoved(end),
                    egui::Event::PointerButton {
                        pos: end,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert!(app.primitive_drag.is_none());
            None
        } else {
            let mut height = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 1000.))),
                    ..Default::default()
                },
                |ctx| {
                    height = Some(focus_dimension(ctx, "drawing.live.height"));
                    app.poll_live_shape(ctx);
                    app.workspace(ctx);
                },
            );
            height
        };
        assert_eq!(app.doc, before);
        assert!(app.live_shapes.draft.is_some(), "canvas={canvas}");
        settle(&mut app, &ctx);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.doc.objects[0].size, [55., 40.]);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.live_shapes.field, next_field);
        if next_field.is_some() {
            workspace_frame(&mut app, &ctx, vec![key(Key::Escape)]);
            assert_eq!(app.doc.objects[0].size, [55., 40.]);
            assert!(!app.continuous_edit_active());
        }
    }
}

#[test]
fn polygon_drag_binds_side_length_and_consecutive_creation_keeps_first_shape() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
    let event = |down, p| {
        if down {
            DrawingEvent::PointerDown {
                world: Point::new(p, 20.),
                modifiers: DrawingModifiers::default(),
            }
        } else {
            DrawingEvent::PointerUp {
                world: Point::new(p, 20.),
                modifiers: DrawingModifiers::default(),
            }
        }
    };
    app.drawing_event(event(true, 20.));
    assert!(app.doc.objects.is_empty());
    app.drawing_event(event(false, 30.));
    let id = app.selected.unwrap();
    assert!(app.live_shape_current());
    app.request_fixture_shape(Parameters::Polygon {
        sides: 6,
        side_length: Some(12.),
    });
    settle(&mut app, &ctx);
    let first = app.doc.objects[0].clone();
    let points = first
        .path()
        .elements()
        .iter()
        .filter_map(|e| match e {
            kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => Some(*p),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(points.len(), 6);
    for pair in points.windows(2) {
        assert!((pair[0].distance(pair[1]) - 12.).abs() < 1e-10);
    }
    app.drawing_event(event(true, 60.));
    assert!(app.live_shapes.binding.is_none());
    app.drawing_event(event(false, 70.));
    assert_eq!(app.doc.objects.len(), 2);
    assert_ne!(app.selected, Some(id));
    assert_eq!(app.doc.objects[0], first);
    assert_eq!(
        app.tool,
        Tool::Drawing(DrawingKind::RegularPolygon { sides: 6 })
    );
}
#[test]
fn invalid_numeric_input_never_changes_document_history_or_next_shape_defaults() {
    let (mut app, ctx, _) = fixture();
    let before = app.doc.clone();
    for value in [0., -1., f64::NAN, f64::INFINITY] {
        app.request_fixture_shape(Parameters::Rectangle { size: [value, 40.] });
        settle(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.tool, Tool::Rectangle);
    }
}

#[test]
fn radial_press_drag_release_commits_once_and_escape_discards_only_current_gesture() {
    for kind in [
        DrawingKind::RegularPolygon { sides: 8 },
        DrawingKind::Star {
            tips: 7,
            inner_ratio: 0.4,
        },
    ] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.start_drawing(kind);
        let down = DrawingEvent::PointerDown {
            world: Point::new(20., 20.),
            modifiers: DrawingModifiers::default(),
        };
        app.drawing_event(down);
        app.drawing_event(DrawingEvent::PointerMove {
            world: Point::new(40., 30.),
            modifiers: DrawingModifiers { shift: true },
        });
        assert!(app.doc.objects.is_empty());
        assert!(app.drawing_preview().is_some());
        app.drawing_event(DrawingEvent::PointerUp {
            world: Point::new(40., 30.),
            modifiers: DrawingModifiers { shift: true },
        });
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        let committed = app.doc.clone();
        app.drawing_event(down);
        app.drawing_event(DrawingEvent::Escape);
        assert_eq!(app.doc, committed);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert!(app.doc.objects.is_empty());
    }
}
#[test]
fn coincident_radial_press_release_creates_nothing_and_next_drag_remains_available() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
    for pressed in [true, false] {
        let world = Point::new(20., 20.);
        let modifiers = DrawingModifiers::default();
        app.drawing_event(if pressed {
            DrawingEvent::PointerDown { world, modifiers }
        } else {
            DrawingEvent::PointerUp { world, modifiers }
        });
    }
    assert!(app.doc.objects.is_empty());
    assert!(app.history.undo.is_empty());
    assert_eq!(
        app.drawing_session.as_ref().unwrap().source_point_count(),
        0
    );
    assert!(app.radial_shape_tool());
}
#[test]
fn axis_ellipse_frame_has_exact_defining_endpoints_and_rejects_degeneracy() {
    let (origin, size, pose, end) = axis_ellipse_frame([10., 20.], [6., 8.], 0.4, false).unwrap();
    let a = pose.map_point(Point::new(origin[0], 0.));
    let b = pose.map_point(Point::new(origin[0] + size[0], 0.));
    assert!(a.distance(Point::new(10., 20.)) < 1e-12);
    assert!(b.distance(Point::new(16., 28.)) < 1e-12);
    assert!(end.distance(b) < 1e-12);
    assert_eq!(size, [10., 4.]);
    for (delta, ratio) in [
        ([0., 0.], 0.5),
        ([f64::NAN, 0.], 0.5),
        ([3., 4.], 0.),
        ([3., 4.], f64::INFINITY),
    ] {
        assert!(axis_ellipse_frame([10., 20.], delta, ratio, false).is_none());
    }
}

#[test]
fn dual_star_menu_drag_live_update_and_invalid_input_share_history_and_identity() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let _ = ctx.run(Default::default(), |_| {});
    assert!(app.dispatch_menu(&ctx, crate::native_menu::Action::DrawDualStar));
    app.drawing_event(DrawingEvent::PointerDown {
        world: Point::new(50., 50.),
        modifiers: DrawingModifiers::default(),
    });
    app.drawing_event(DrawingEvent::PointerUp {
        world: Point::new(60., 50.),
        modifiers: DrawingModifiers::default(),
    });
    let created = app.doc.clone();
    let id = app.selected.unwrap();
    assert_eq!(app.doc.objects.len(), 1);
    assert_eq!(app.history.undo.len(), 1);
    app.request_fixture_shape(Parameters::DualStar {
        pairs: 7,
        inner_ratio: 0.3,
        secondary_ratio: 0.65,
    });
    settle(&mut app, &ctx);
    assert_eq!(app.selected, Some(id));
    assert_eq!(app.doc.objects.len(), 1);
    assert_eq!(app.history.undo.len(), 2);
    let edited = app.doc.clone();
    let Some(crate::document::ContentSource::Drawing(source)) = &edited.objects[0].content_source
    else {
        panic!("Dual star missing");
    };
    assert_eq!(
        source.kind,
        DrawingKind::DualStar {
            pairs: 7,
            inner_ratio: 0.3,
            secondary_ratio: 0.65
        }
    );
    app.request_fixture_shape(Parameters::DualStar {
        pairs: 7,
        inner_ratio: 0.8,
        secondary_ratio: 0.65,
    });
    settle(&mut app, &ctx);
    assert_eq!(app.doc, edited);
    assert_eq!(app.history.undo.len(), 2);
    assert_eq!(app.notice, app.notice_text("drawing.dual.invalid"));
    app.undo_action();
    assert_eq!(app.doc, created);
    app.redo_action();
    assert_eq!(app.doc, edited);
}

#[test]
fn dual_star_numeric_return_keeps_invalid_ratio_feedback_and_does_not_finish_empty_draft() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::DualStar {
        pairs: 5,
        inner_ratio: 0.35,
        secondary_ratio: 0.6,
    });
    app.drawing_event(DrawingEvent::PointerDown {
        world: Point::new(50., 50.),
        modifiers: DrawingModifiers::default(),
    });
    app.drawing_event(DrawingEvent::PointerUp {
        world: Point::new(60., 50.),
        modifiers: DrawingModifiers::default(),
    });
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    app.request_fixture_shape(Parameters::DualStar {
        pairs: 5,
        inner_ratio: 0.7,
        secondary_ratio: 0.6,
    });
    let notice = app.notice.clone();
    assert_eq!(notice, app.notice_text("drawing.dual.invalid"));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 800.))),
            focused: true,
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| app.canvas(ctx),
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), undo);
    assert_eq!(app.notice, notice);
    assert!(app
        .drawing_session
        .as_ref()
        .is_some_and(|s| s.source_point_count() == 0));
}

#[test]
fn dual_star_split_text_is_atomic_on_acceptance_and_invalid_final_text_has_no_history() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::DualStar {
        pairs: 5,
        inner_ratio: 0.35,
        secondary_ratio: 0.6,
    });
    app.drawing_event(DrawingEvent::PointerDown {
        world: Point::new(50., 50.),
        modifiers: DrawingModifiers::default(),
    });
    app.drawing_event(DrawingEvent::PointerUp {
        world: Point::new(60., 50.),
        modifiers: DrawingModifiers::default(),
    });
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    fn frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 800.))),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| {
                app.poll_live_shape(ctx);
                app.live_shape_sidebar(ctx);
                app.canvas(ctx);
            },
        );
    }
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(&mut app, &ctx, vec![]);
    let (id, _) = ctx
        .data(|d| {
            d.get_temp::<(egui::Id, Rect)>(egui::Id::new((
                "dual-star-field",
                "journey.drawing.star_inner",
            )))
        })
        .unwrap();
    ctx.memory_mut(|m| m.request_focus(id));
    frame(
        &mut app,
        &ctx,
        vec![
            key(Key::A, egui::Modifiers::COMMAND),
            egui::Event::Text("7".into()),
        ],
    );
    assert_eq!(app.doc, before);
    assert!(!app.live_shapes.busy());
    frame(&mut app, &ctx, vec![egui::Event::Text("0".into())]);
    assert_eq!(app.doc, before);
    assert!(!app.live_shapes.busy());
    frame(&mut app, &ctx, vec![key(Key::Enter, egui::Modifiers::NONE)]);
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), undo);
    assert_eq!(app.notice, app.notice_text("drawing.dual.invalid"));
    frame(&mut app, &ctx, vec![]);
    ctx.memory_mut(|m| m.request_focus(id));
    frame(
        &mut app,
        &ctx,
        vec![
            key(Key::A, egui::Modifiers::COMMAND),
            egui::Event::Text("2".into()),
        ],
    );
    assert_eq!(app.doc, before);
    frame(&mut app, &ctx, vec![egui::Event::Text("5".into())]);
    assert_eq!(app.doc, before);
    frame(&mut app, &ctx, vec![key(Key::Enter, egui::Modifiers::NONE)]);
    settle(&mut app, &ctx);
    let Some(crate::document::ContentSource::Drawing(source)) = &app.doc.objects[0].content_source
    else {
        panic!("Source missing");
    };
    assert_eq!(
        source.kind,
        DrawingKind::DualStar {
            pairs: 5,
            inner_ratio: 0.25,
            secondary_ratio: 0.6
        }
    );
    assert_eq!(app.history.undo.len(), undo + 1);
    assert_ne!(app.notice, app.notice_text("drawing.dual.invalid"));
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn rounding_switch_and_corner_plan_update_the_rectangle_in_single_undo_steps() {
    let (mut app, ctx, id) = fixture();
    let before = app.doc.clone();
    let frame = |app: &mut Studio, events| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 1000.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.poll_live_shape(ctx);
                app.live_shape_sidebar(ctx);
            },
        );
    };
    let click = |app: &mut Studio, key: egui::Id| {
        let target: Rect = ctx
            .data(|data| data.get_temp(key))
            .expect("rendered control");
        let pos = target.center();
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        settle(app, &ctx);
        frame(app, vec![]);
    };
    frame(&mut app, vec![]);
    // The plan appears only once rounding is on.
    assert!(ctx
        .data(|data| data.get_temp::<Rect>(egui::Id::new(("live-shape-corner", 0usize))))
        .is_none());
    click(&mut app, egui::Id::new("live-shape-round-corners"));
    let area = |app: &Studio| {
        use kurbo::Shape;
        app.doc.objects[0].local_path().area().abs()
    };
    // 30 x 40 with the default radius of a fifth of the short side, all corners.
    let quarter_gap = |radius: f64| (1. - std::f64::consts::FRAC_PI_4) * radius * radius;
    assert!((area(&app) - (1200. - 4. * quarter_gap(6.))).abs() < 1e-3);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.live_shape_current());
    assert_eq!(app.selected, Some(id));
    click(&mut app, egui::Id::new(("live-shape-corner", 1usize)));
    assert!((area(&app) - (1200. - 3. * quarter_gap(6.))).abs() < 1e-3);
    assert_eq!(app.history.undo.len(), 2);
    // A radius that no longer fits is refused with its reason; nothing changes.
    let rounded = app.doc.clone();
    app.request_fixture_shape(Parameters::RoundedRectangle {
        size: [30., 40.],
        radius: 15.5,
        corners: [true, false, true, true],
    });
    settle(&mut app, &ctx);
    frame(&mut app, vec![]);
    assert_eq!(app.doc, rounded);
    assert!(app.notice.contains("15.000"), "{}", app.notice);
    // Switching rounding off restores the native rectangle; on again remembers.
    click(&mut app, egui::Id::new("live-shape-round-corners"));
    assert_eq!(app.doc.objects[0].geometry, Geometry::Rectangle);
    assert_eq!(app.doc.objects[0].size, [30., 40.]);
    click(&mut app, egui::Id::new("live-shape-round-corners"));
    assert!((area(&app) - (1200. - 3. * quarter_gap(6.))).abs() < 1e-3);
    while !app.history.undo.is_empty() {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
}

#[test]
fn polygon_rounding_switch_rounds_every_corner_and_keeps_sides_editable() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::RegularPolygon { sides: 6 });
    for world in [Point::new(50., 50.), Point::new(60., 50.)] {
        app.drawing_event(DrawingEvent::Click {
            world,
            modifiers: DrawingModifiers::default(),
        });
    }
    assert!(app.live_shape_current());
    let created = app.doc.clone();
    let steps = app.history.undo.len();
    let frame = |app: &mut Studio, events| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 1000.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.poll_live_shape(ctx);
                app.live_shape_sidebar(ctx);
            },
        );
    };
    let toggle = |app: &mut Studio| {
        let target: Rect = ctx
            .data(|data| data.get_temp(egui::Id::new("live-shape-round-corners")))
            .expect("rounding switch");
        let pos = target.center();
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        settle(app, &ctx);
        frame(app, vec![]);
    };
    let area = |app: &Studio| {
        use kurbo::Shape;
        app.doc.objects.last().unwrap().local_path().area().abs()
    };
    frame(&mut app, vec![]);
    toggle(&mut app);
    // Hexagon of side 10, default radius a fifth of the side.
    let sharp = 1.5 * 3_f64.sqrt() * 100.;
    let lost = |sides: f64, radius: f64| {
        let step = std::f64::consts::PI / sides;
        sides * radius * radius * (step.tan() - step)
    };
    assert!((area(&app) - (sharp - lost(6., 2.))).abs() < 1e-3);
    assert!(app.doc.objects.last().unwrap().content_source.is_none());
    assert_eq!(app.history.undo.len(), steps + 1);
    assert!(app.live_shape_current());
    // Sides still follow the panel while the shape stays bound.
    app.request_fixture_shape(Parameters::RoundedPolygon {
        sides: 8,
        side_length: Some(10.),
        radius: 2.,
    });
    settle(&mut app, &ctx);
    frame(&mut app, vec![]);
    let octagon = 2. * (1. + 2_f64.sqrt()) * 100.;
    assert!((area(&app) - (octagon - lost(8., 2.))).abs() < 1e-3);
    // Beyond the apothem the radius is refused with the largest that fits.
    let rounded = app.doc.clone();
    app.request_fixture_shape(Parameters::RoundedPolygon {
        sides: 8,
        side_length: Some(10.),
        radius: 13.,
    });
    settle(&mut app, &ctx);
    frame(&mut app, vec![]);
    assert_eq!(app.doc, rounded);
    assert!(app.notice.contains("12.071"), "{}", app.notice);
    // Switching off returns the generated polygon with its drawing source.
    toggle(&mut app);
    assert!((area(&app) - octagon).abs() < 1e-9);
    assert!(matches!(
        app.doc.objects.last().unwrap().content_source,
        Some(crate::document::ContentSource::Drawing(_))
    ));
    while app.history.undo.len() > steps {
        app.undo_action();
    }
    assert_eq!(app.doc, created);
}

/// Runs the panel for one frame, and presses a control it recorded.
fn panel_frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 1000.))),
            events,
            ..Default::default()
        },
        |ctx| {
            app.poll_live_shape(ctx);
            app.live_shape_sidebar(ctx);
        },
    );
}
fn panel_click(app: &mut Studio, ctx: &egui::Context, key: impl std::hash::Hash) {
    let target: Rect = ctx
        .data(|data| data.get_temp(egui::Id::new(key)))
        .expect("rendered control");
    let pos = target.center();
    for pressed in [true, false] {
        panel_frame(
            app,
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    settle(app, ctx);
    panel_frame(app, ctx, vec![]);
}

#[test]
fn capsule_switch_follows_the_sides_and_leaves_an_ordinary_rounding_when_off() {
    let (mut app, ctx, _) = fixture();
    let before = app.doc.clone();
    let area = |app: &Studio| {
        use kurbo::Shape;
        app.doc.objects[0].local_path().area().abs()
    };
    let capsule = |width: f64, height: f64| {
        let radius = width.min(height) * 0.5;
        width * height - (4. - std::f64::consts::PI) * radius * radius
    };
    panel_frame(&mut app, &ctx, vec![]);
    // 30 x 40: the ends take half the short side, without rounding switched on first.
    panel_click(&mut app, &ctx, "live-shape-capsule");
    // Arcs of radius 15 may sit off the circle by the emission tolerance.
    assert!((area(&app) - capsule(30., 40.)).abs() < 0.03);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.live_shape_current());
    assert_eq!(
        app.live_shapes.binding.as_ref().unwrap().parameters,
        Parameters::RoundedRectangle {
            size: [30., 40.],
            radius: 15.,
            corners: [true; 4],
        }
    );
    // A capsule is not remembered as a choice of radius.
    assert_eq!(app.live_shapes.rounding_memory, None);
    // Switching it off leaves an ordinary rounding of every corner.
    panel_click(&mut app, &ctx, "live-shape-capsule");
    let quarter_gap = |radius: f64| (1. - std::f64::consts::FRAC_PI_4) * radius * radius;
    assert!((area(&app) - (1200. - 4. * quarter_gap(6.))).abs() < 1e-3);
    // On again, then rounding off altogether: the native rectangle returns.
    panel_click(&mut app, &ctx, "live-shape-capsule");
    assert!((area(&app) - capsule(30., 40.)).abs() < 0.03);
    // The radius follows a side changed in the panel: here the height, typed.
    let height = ctx
        .data(|data| {
            data.get_temp::<egui::Id>(egui::Id::new(("live-shape-field", "drawing.live.height")))
        })
        .expect("height field");
    ctx.memory_mut(|memory| memory.request_focus(height));
    panel_frame(&mut app, &ctx, vec![]);
    panel_frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Text("20".into()),
        ],
    );
    panel_frame(&mut app, &ctx, vec![key(Key::Enter)]);
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert!(
        (area(&app) - capsule(30., 20.)).abs() < 0.03,
        "{} {}",
        area(&app),
        app.notice
    );
    panel_click(&mut app, &ctx, "live-shape-round-corners");
    assert_eq!(app.doc.objects[0].geometry, Geometry::Rectangle);
    while !app.history.undo.is_empty() {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
}

#[test]
fn ring_switch_makes_a_hole_refuses_impossible_diameters_and_returns_the_circle() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.activate_tool(Tool::Circle);
    let id = app
        .doc
        .add("Circle", Geometry::Ellipse, [10., 20.], [40., 40.]);
    app.select_single(Some(id));
    app.saved = app.doc.clone();
    app.bind_created_shape(id);
    let before = app.doc.clone();
    let area = |app: &Studio| {
        use kurbo::Shape;
        app.doc.objects[0].local_path().area().abs()
    };
    let band = |outer: f64, inner: f64| std::f64::consts::PI * (outer * outer - inner * inner);
    panel_frame(&mut app, &ctx, vec![]);
    // Radius 20: the hole starts at half of it.
    select_circle_type(&mut app, &ctx, "drawing.live.ring");
    assert!((area(&app) - band(20., 10.)).abs() < 0.05);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.live_shape_current());
    assert_eq!(app.selected, Some(id));
    assert_eq!(app.doc.objects[0].id, id);
    // The outer radius changes; the hole keeps its diameter and the centre stays.
    app.request_fixture_shape(Parameters::Ring {
        radius: 25.,
        inner_radius: 10.,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert!((area(&app) - band(25., 10.)).abs() < 0.05);
    assert_eq!(app.doc.objects[0].origin, [5., 15.]);
    assert_eq!(app.doc.objects[0].size, [50., 50.]);
    assert_eq!(app.history.undo.len(), 2);
    // A hole as large as the circle, or none at all, is refused with the limit.
    let ring = app.doc.clone();
    for inner_radius in [25., 30., 0., -1.] {
        app.notice.clear();
        app.request_fixture_shape(Parameters::Ring {
            radius: 25.,
            inner_radius,
        });
        settle(&mut app, &ctx);
        panel_frame(&mut app, &ctx, vec![]);
        assert_eq!(app.doc, ring);
        assert!(app.notice.contains("50.000"), "{}", app.notice);
    }
    // Back to the plain circle at the new size; the ring remembers its hole.
    select_circle_type(&mut app, &ctx, "rail.circle");
    assert_eq!(app.doc.objects[0].geometry, Geometry::Ellipse);
    assert_eq!(app.doc.objects[0].size, [50., 50.]);
    select_circle_type(&mut app, &ctx, "drawing.live.ring");
    assert!((area(&app) - band(25., 10.)).abs() < 0.05);
    while !app.history.undo.is_empty() {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
}

fn select_circle_type(app: &mut Studio, ctx: &egui::Context, key: &str) {
    let label = localization::text(ctx, key);
    panel_click(app, ctx, ("choice-tile", label.as_str()));
}

#[test]
fn narrow_circle_panel_uses_illustrated_list_for_the_same_gear_command() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.preferences.panels.right_panel_width = 265.;
    app.activate_tool(Tool::Circle);
    let id = app
        .doc
        .add("Circle", Geometry::Ellipse, [10., 20.], [40., 40.]);
    app.select_single(Some(id));
    app.saved = app.doc.clone();
    app.bind_created_shape(id);
    panel_frame(&mut app, &ctx, vec![]);
    panel_frame(&mut app, &ctx, vec![]);
    panel_click(&mut app, &ctx, ("choice-dropdown", "circle-type"));
    select_circle_type(&mut app, &ctx, "drawing.live.gear");
    assert_eq!(app.doc.objects[0].local_path().elements().len(), 49);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, app.saved);
}

#[test]
fn circle_variants_switch_between_sector_spiral_rosette_and_the_native_circle() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.activate_tool(Tool::Circle);
    let id = app
        .doc
        .add("Circle", Geometry::Ellipse, [10., 20.], [40., 40.]);
    app.select_single(Some(id));
    app.saved = app.doc.clone();
    app.bind_created_shape(id);
    let before = app.doc.clone();
    let path = |app: &Studio| app.doc.objects[0].local_path();
    let area = |app: &Studio| {
        use kurbo::Shape;
        app.doc.objects[0].local_path().area().abs()
    };
    let closed =
        |app: &Studio| matches!(path(app).elements().last(), Some(kurbo::PathEl::ClosePath));
    panel_frame(&mut app, &ctx, vec![]);
    // Sector: a quarter of the circle of radius 20 by default.
    select_circle_type(&mut app, &ctx, "drawing.live.sector");
    assert!((area(&app) - 100. * std::f64::consts::PI).abs() < 0.01);
    assert!(closed(&app));
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(app.selected, Some(id));
    // Spiral: one open contour that ends on the circle.
    select_circle_type(&mut app, &ctx, "drawing.live.spiral");
    assert!(!closed(&app));
    {
        let end = path(&app).segments().last().unwrap();
        use kurbo::ParamCurve;
        assert!(((end.end() - kurbo::Point::new(30., 40.)).hypot() - 20.).abs() < 1e-9);
    }
    assert_eq!(app.history.undo.len(), 2);
    // Rosette: six petals between radius 10 and 20.
    select_circle_type(&mut app, &ctx, "drawing.live.rosette");
    assert!(closed(&app));
    let rosette = std::f64::consts::PI * (15. * 15. + 25. / 2.);
    assert!((area(&app) - rosette).abs() < 1e-3);
    // Gear: twelve straight teeth between radius 16 and 20, one Undo step.
    select_circle_type(&mut app, &ctx, "drawing.live.gear");
    assert!(closed(&app));
    assert_eq!(path(&app).elements().len(), 49);
    let pitch = std::f64::consts::TAU / 12.;
    let gear = 6. * ((400. + 256.) * (0.3 * pitch).sin() + 640. * (0.2 * pitch).sin());
    assert!((area(&app) - gear).abs() < 1e-6);
    assert_eq!(app.history.undo.len(), 4);
    select_circle_type(&mut app, &ctx, "drawing.live.gear");
    assert_eq!(app.history.undo.len(), 4);
    app.request_fixture_shape(Parameters::Gear {
        radius: 20.,
        inner_radius: 16.,
        teeth: 13,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    let thirteen = app.doc.clone();
    assert_eq!(path(&app).elements().len(), 53);
    select_circle_type(&mut app, &ctx, "drawing.live.ring");
    assert!((area(&app) - 300. * std::f64::consts::PI).abs() < 0.1);
    select_circle_type(&mut app, &ctx, "drawing.live.gear");
    assert_eq!(path(&app), thirteen.objects[0].local_path());
    app.request_fixture_shape(Parameters::Gear {
        radius: 20.,
        inner_radius: 20.,
        teeth: 13,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert_eq!(path(&app), thirteen.objects[0].local_path());
    assert_eq!(
        app.notice,
        app.notice_with(
            "drawing.live.gear_root_range",
            &[("max", "40.000".to_owned())]
        )
    );
    select_circle_type(&mut app, &ctx, "drawing.live.rosette");
    // An impossible hole is refused with the limit; a spiral may start at the centre.
    let kept = app.doc.clone();
    app.request_fixture_shape(Parameters::Rosette {
        radius: 20.,
        inner_radius: 20.,
        petals: 6,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert_eq!(app.doc, kept);
    assert!(app.notice.contains("40.000"), "{}", app.notice);
    app.request_fixture_shape(Parameters::Spiral {
        radius: 20.,
        inner_radius: 25.,
        turns: 2.,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert_eq!(app.doc, kept);
    assert!(app.notice.contains("40.000"), "{}", app.notice);
    // The plain circle is the native primitive again.
    select_circle_type(&mut app, &ctx, "rail.circle");
    assert_eq!(app.doc.objects[0].geometry, Geometry::Ellipse);
    assert_eq!(app.doc.objects[0].size, [40., 40.]);
    while !app.history.undo.is_empty() {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
}

#[test]
fn triangle_explains_the_disabled_star_without_modifying_it() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::RegularPolygon { sides: 3 });
    for world in [Point::new(50., 50.), Point::new(60., 50.)] {
        app.drawing_event(DrawingEvent::Click {
            world,
            modifiers: DrawingModifiers::default(),
        });
    }
    let before = app.doc.clone();
    panel_frame(&mut app, &ctx, vec![]);
    let output = ctx.run(Default::default(), |ctx| {
        app.live_shape_sidebar(ctx);
    });
    let note = localization::text(&ctx, "drawing.live.star_step_needs_sides");
    assert!(output
        .shapes
        .iter()
        .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==note)));
    panel_click(&mut app, &ctx, "live-shape-star-step");
    assert_eq!(app.doc, before);
}

#[test]
fn step_star_switch_turns_the_polygon_into_a_pentagram_and_back() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
    for world in [Point::new(50., 50.), Point::new(60., 50.)] {
        app.drawing_event(DrawingEvent::Click {
            world,
            modifiers: DrawingModifiers::default(),
        });
    }
    assert!(app.live_shape_current());
    let created = app.doc.clone();
    let steps = app.history.undo.len();
    let area = |app: &Studio| {
        use kurbo::Shape;
        app.doc.objects.last().unwrap().local_path().area().abs()
    };
    let star =
        |sides: f64, step: f64| sides / 2. * 100. * (std::f64::consts::TAU * step / sides).sin();
    panel_frame(&mut app, &ctx, vec![]);
    panel_click(&mut app, &ctx, "live-shape-star-step");
    assert!((area(&app) - star(5., 2.)).abs() < 1e-9);
    assert!(app.doc.objects.last().unwrap().content_source.is_none());
    assert_eq!(app.history.undo.len(), steps + 1);
    assert!(app.live_shape_current());
    // Sides still follow the panel; a step that no longer fits is refused.
    app.request_fixture_shape(Parameters::StepStar {
        sides: 8,
        side_length: None,
        step: 3,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert!((area(&app) - star(8., 3.)).abs() < 1e-9);
    let kept = app.doc.clone();
    app.request_fixture_shape(Parameters::StepStar {
        sides: 8,
        side_length: None,
        step: 4,
    });
    settle(&mut app, &ctx);
    panel_frame(&mut app, &ctx, vec![]);
    assert_eq!(app.doc, kept);
    assert!(app.notice.contains('3'), "{}", app.notice);
    // Switching off returns the generated polygon with its drawing source.
    panel_click(&mut app, &ctx, "live-shape-star-step");
    assert!(matches!(
        app.doc.objects.last().unwrap().content_source,
        Some(crate::document::ContentSource::Drawing(_))
    ));
    while app.history.undo.len() > steps {
        app.undo_action();
    }
    assert_eq!(app.doc, created);
}
