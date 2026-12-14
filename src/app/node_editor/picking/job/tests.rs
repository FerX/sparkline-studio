use super::*;
use std::time::{Duration, Instant};

fn fixture() -> (Studio, egui::Context) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    for name in ["First", "Second"] {
        app.doc.add(name, Geometry::Rectangle, [0., 0.], [20., 20.]);
    }
    app.select_single(Some(1));
    app.selection.insert(2);
    app.open_node_editor();
    app.snap = false;
    app.offset = Vec2::new(100., 100.);
    app.zoom = 2.;
    app.node_editor.as_mut().unwrap().hover = Some(NodeHit::Control(DragTarget::Anchor(NodeId {
        subpath: 0,
        index: 0,
    })));
    (app, ctx)
}
fn keys(count: usize, backwards: bool) -> Vec<egui::Event> {
    let modifiers = if backwards {
        egui::Modifiers::SHIFT
    } else {
        egui::Modifiers::NONE
    };
    (0..count)
        .flat_map(|_| {
            [false, true].map(|pressed| egui::Event::Key {
                key: Key::Q,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
        })
        .collect()
}
fn tick(
    app: &mut Studio,
    ctx: &egui::Context,
    point: Point,
    events: Vec<egui::Event>,
    eligible: bool,
) {
    let _ = ctx.run(
        egui::RawInput {
            events,
            focused: true,
            ..Default::default()
        },
        |ctx| {
            app.node_pick_frame(ctx, Some(point), 1., eligible);
        },
    );
}
fn wait(app: &mut Studio, ctx: &egui::Context, point: Point) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app
        .node_editor
        .as_ref()
        .unwrap()
        .picking
        .as_ref()
        .is_some_and(State::pending)
    {
        assert!(
            Instant::now() < deadline,
            "actual discovery worker must terminate"
        );
        std::thread::sleep(Duration::from_millis(2));
        tick(app, ctx, point, Vec::new(), true);
    }
}
fn target(app: &Studio) -> Candidate {
    let e = app.node_editor.as_ref().unwrap();
    let s = e.picking.as_ref().unwrap();
    let c = s.ready.as_ref().unwrap().as_ref().unwrap();
    c.targets[c.index]
}
#[test]
fn real_worker_coalesces_steps_wraps_and_preserves_source_selection_and_history() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    let selection = app.node_editor.as_ref().unwrap().selections();
    tick(&mut app, &ctx, Point::ORIGIN, keys(1, false), true);
    let snapshot = app
        .node_editor
        .as_ref()
        .unwrap()
        .picking
        .as_ref()
        .unwrap()
        .snapshot
        .clone();
    tick(&mut app, &ctx, Point::ORIGIN, keys(2, false), true);
    assert!(Arc::ptr_eq(
        &snapshot,
        &app.node_editor
            .as_ref()
            .unwrap()
            .picking
            .as_ref()
            .unwrap()
            .snapshot
    ));
    wait(&mut app, &ctx, Point::ORIGIN);
    assert_eq!(
        target(&app),
        Candidate {
            owner: 2,
            target: DragTarget::Anchor(NodeId {
                subpath: 0,
                index: 0
            })
        }
    );
    tick(&mut app, &ctx, Point::ORIGIN, keys(1, true), true);
    assert_eq!(target(&app).owner, 1);
    assert!(matches!(
        target(&app).target,
        DragTarget::Segment(NodeId { index: 3, .. }, _)
    ));
    tick(&mut app, &ctx, Point::ORIGIN, keys(4, true), true);
    assert_eq!(target(&app).owner, 2);
    tick(&mut app, &ctx, Point::ORIGIN, keys(2, false), true);
    assert_eq!(
        target(&app),
        Candidate {
            owner: 1,
            target: DragTarget::Anchor(NodeId {
                subpath: 0,
                index: 0
            })
        }
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.node_editor.as_ref().unwrap().selections(), selection);
    assert!(app.history.undo.is_empty());
}
#[test]
fn stale_revision_model_selection_visibility_and_owner_sets_never_adopt_results() {
    for change in 0..5 {
        let (mut app, ctx) = fixture();
        let before = app.doc.clone();
        tick(&mut app, &ctx, Point::ORIGIN, keys(1, false), true);
        let e = app.node_editor.as_mut().unwrap();
        match change {
            0 => app.revision += 1,
            1 => e
                .model
                .move_anchor(
                    NodeId {
                        subpath: 0,
                        index: 0,
                    },
                    Point::new(1., 1.),
                )
                .unwrap(),
            2 => {
                e.selected.insert(NodeId {
                    subpath: 0,
                    index: 2,
                });
            }
            3 => e.show_all_handles = false,
            _ => {
                e.peers.pop();
            }
        }
        wait(&mut app, &ctx, Point::ORIGIN);
        assert!(app.node_editor.as_ref().unwrap().picking.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn escape_focus_loss_and_pointer_displacement_cancel_without_late_publication() {
    for cancel in 0..3 {
        let (mut app, ctx) = fixture();
        let before = app.doc.clone();
        tick(&mut app, &ctx, Point::ORIGIN, keys(1, false), true);
        let flag = app
            .node_editor
            .as_ref()
            .unwrap()
            .picking
            .as_ref()
            .unwrap()
            .job
            .as_ref()
            .map(|j| j.cancel.clone());
        match cancel {
            0 => {
                let _ = ctx.run(
                    egui::RawInput {
                        events: vec![egui::Event::Key {
                            key: Key::Escape,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::CTRL,
                        }],
                        ..Default::default()
                    },
                    |ctx| app.shortcuts(ctx),
                );
            }
            1 => tick(&mut app, &ctx, Point::ORIGIN, Vec::new(), false),
            _ => tick(&mut app, &ctx, Point::new(1., 1.), Vec::new(), true),
        }
        assert!(app.node_editor.as_ref().unwrap().picking.is_none());
        if let Some(flag) = flag {
            assert!(flag.load(Ordering::Acquire));
        }
        if cancel == 0 {
            assert_eq!(
                app.notice,
                app.notice_text("node.picking.cancelled"),
                "Escape must not leave a finding-targets message behind"
            );
        }
        for _ in 0..3 {
            tick(&mut app, &ctx, Point::ORIGIN, Vec::new(), true);
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn resolved_pointer_target_moves_only_the_chosen_owner_and_undo_is_exact() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    tick(&mut app, &ctx, Point::ORIGIN, keys(3, false), true);
    wait(&mut app, &ctx, Point::ORIGIN);
    assert_eq!(target(&app).owner, 2);
    assert!(app.node_pointer(Point::ORIGIN, NodePointerPhase::Down, false, false, 1.));
    let e = app.node_editor.as_ref().unwrap();
    assert_eq!(e.object_id, 2);
    assert!(e.picking.is_none());
    assert!(app.node_pointer(Point::new(2., 3.), NodePointerPhase::Move, false, false, 1.));
    assert!(app.node_pointer(Point::new(2., 3.), NodePointerPhase::Up, false, false, 1.));
    app.finish_node_jobs();
    assert_eq!(app.doc.objects[0], before.objects[0]);
    assert_ne!(app.doc.objects[1], before.objects[1]);
    assert_eq!(app.history.undo.len(), 1);
    let after = app.doc.clone();
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}
#[test]
fn pinned_segment_recomputes_source_parameter_and_selection_navigation_clears_it() {
    let (mut app, ctx) = fixture();
    tick(&mut app, &ctx, Point::ORIGIN, keys(1, false), true);
    wait(&mut app, &ctx, Point::ORIGIN);
    let e = app.node_editor.as_ref().unwrap();
    let (owner, hit) = e.pick(Point::new(0.1, 0.), 1.).unwrap();
    assert_eq!(owner, 1);
    assert!(
        matches!(hit, NodeHit::Segment(NodeId { subpath: 0, index: 0 }, t) if (t - 0.005).abs() < 1e-12)
    );
    let e = app.node_editor.as_mut().unwrap();
    selection::apply(e, selection::Selection::Next(false));
    assert!(e.picking.is_none());
    assert_eq!(e.object_id, 1);
    assert_eq!(
        e.selected,
        BTreeSet::from([NodeId {
            subpath: 0,
            index: 0
        }])
    );
    tick(&mut app, &ctx, Point::ORIGIN, Vec::new(), true);
    assert_eq!(
        app.notice,
        app.notice_text("node.notice.instructions"),
        "selection navigation must release the old target caption"
    );
}

#[test]
fn collapsed_handle_can_be_chosen_without_deleting_its_anchor_and_drag_undo_is_exact() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let mut path = kurbo::BezPath::new();
    path.move_to((0., 0.));
    path.curve_to((0., 0.), (20., 0.), (20., 0.));
    path.line_to((30., 10.));
    for name in ["Curve A", "Curve B"] {
        app.doc.add(name, Geometry::Rectangle, [0., 0.], [20., 20.]);
        crate::commands::replace_path(app.doc.objects.last_mut().unwrap(), path.clone()).unwrap();
    }
    app.select_single(Some(1));
    app.selection.insert(2);
    app.open_node_editor();
    app.snap = false;
    let id = NodeId {
        subpath: 0,
        index: 0,
    };
    app.node_editor.as_mut().unwrap().hover = Some(NodeHit::Control(DragTarget::Anchor(id)));
    let before = app.doc.clone();
    tick(&mut app, &ctx, Point::ORIGIN, keys(1, true), true);
    wait(&mut app, &ctx, Point::ORIGIN);
    assert_eq!(
        target(&app),
        Candidate {
            owner: 1,
            target: DragTarget::Handle(id, HandleSide::Outgoing)
        }
    );
    let e = app.node_editor.as_mut().unwrap();
    let model = e.model.clone();
    let hit = e.pick(Point::ORIGIN, 1.).unwrap().1;
    workbench::execute(e, NodeAction::Delete, Some(hit));
    assert_eq!(e.model, model);
    assert_eq!(app.doc, before);
    app.node_pointer(Point::ORIGIN, NodePointerPhase::Down, false, false, 1.);
    app.node_pointer(Point::new(3., 4.), NodePointerPhase::Move, false, false, 1.);
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(id)
            .unwrap()
            .anchor,
        Point::ORIGIN
    );
    app.node_pointer(Point::new(3., 4.), NodePointerPhase::Up, false, false, 1.);
    app.finish_node_jobs();
    assert_eq!(app.doc.objects[1], before.objects[1]);
    assert_eq!(app.history.undo.len(), 1);
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
}

#[test]
fn text_input_and_repeat_keep_keyboard_and_target_ownership() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    let id = egui::Id::new("pick-text-owner");
    let mut text = "12.25".to_owned();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(id));
        });
    });
    ctx.memory_mut(|m| m.request_focus(id));
    canvas(&mut app, &ctx, keys(1, false), true);
    assert!(app.node_editor.as_ref().unwrap().picking.is_none());
    assert!(ctx.input(|i| i.key_pressed(Key::Q)));
    ctx.memory_mut(|m| m.surrender_focus(id));
    tick(&mut app, &ctx, Point::ORIGIN, keys(1, false), true);
    wait(&mut app, &ctx, Point::ORIGIN);
    let old = target(&app);
    tick(
        &mut app,
        &ctx,
        Point::ORIGIN,
        vec![egui::Event::Key {
            key: Key::Q,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: egui::Modifiers::NONE,
        }],
        true,
    );
    assert_eq!(target(&app), old);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
fn canvas(app: &mut Studio, ctx: &egui::Context, mut events: Vec<egui::Event>, focused: bool) {
    events.insert(0, egui::Event::PointerMoved(Pos2::new(100., 100.)));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.))),
            events,
            focused,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.));
                let response = ui.interact(
                    rect,
                    ui.id().with("pick-canvas"),
                    egui::Sense::click_and_drag(),
                );
                app.node_workbench_frame(ctx, rect, &response);
            });
        },
    );
    app.node_workbench_sync();
}
#[test]
fn actual_canvas_q_then_d_edits_the_highlighted_second_owner_with_one_shared_undo() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    canvas(&mut app, &ctx, Vec::new(), true);
    canvas(&mut app, &ctx, Vec::new(), true);
    canvas(&mut app, &ctx, keys(3, false), true);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app
        .node_editor
        .as_ref()
        .unwrap()
        .picking
        .as_ref()
        .is_some_and(State::pending)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
        canvas(&mut app, &ctx, Vec::new(), true);
    }
    assert_eq!(target(&app).owner, 2);
    assert!(app.notice.contains("Second"));
    canvas(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: Key::D,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        true,
    );
    app.finish_node_jobs();
    assert_eq!(app.doc.objects[0], before.objects[0]);
    assert_ne!(app.doc.objects[1], before.objects[1]);
    assert_eq!(app.history.undo.len(), 1);
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
}
#[test]
fn actual_canvas_focus_popup_and_ime_barriers_do_not_steal_q() {
    for barrier in 0..4 {
        let (mut app, ctx) = fixture();
        let before = app.doc.clone();
        canvas(&mut app, &ctx, Vec::new(), true);
        let mut events = keys(1, false);
        if barrier == 1 {
            ctx.memory_mut(|m| m.open_popup(egui::Id::new("other-owner")));
        }
        if barrier == 2 {
            events.push(egui::Event::Ime(egui::ImeEvent::Preedit("q".into())));
        }
        if barrier == 3 {
            for event in &mut events {
                if let egui::Event::Key { modifiers, .. } = event {
                    *modifiers = egui::Modifiers::CTRL;
                }
            }
        }
        canvas(&mut app, &ctx, events, barrier != 0);
        assert!(app.node_editor.as_ref().unwrap().picking.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
