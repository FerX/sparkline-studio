use super::*;
use crate::app::node_editor::arrangement::tests::{fixture, selected, wait};

fn pending() -> (Studio, crate::document::Document) {
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (1, 0)]);
    let before = app.doc.clone();
    app.node_editor.as_mut().unwrap().each_object(|e| {
        let id = *e.selected.first().unwrap();
        let point = e.model.node(id).unwrap().anchor;
        e.model
            .move_anchor(id, point + kurbo::Vec2::new(2., 3.))
            .unwrap();
    });
    app.node_editor.as_mut().unwrap().action = NodeAction::Delete;
    app.node_workbench_sync();
    (app, before)
}

#[test]
fn completed_draft_is_pending_then_one_real_worker_result_publishes_both_owners_once() {
    let (mut app, before) = pending();
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    let e = app.node_editor.as_ref().unwrap();
    assert!(e.arrangement_job.as_ref().unwrap().source_commit());
    assert!(!e.models_committed());
    assert_eq!(e.action, NodeAction::Delete);
    wait(&mut app);
    assert_eq!(app.history.undo.len(), 1);
    assert_ne!(app.doc, before);
    assert_eq!(app.doc.groups, before.groups);
    assert_eq!(app.doc.objects[2], before.objects[2]);
    for (a, b) in app.doc.objects.iter().zip(&before.objects) {
        assert_eq!(
            (a.id, a.location, a.layer_id),
            (b.id, b.location, b.layer_id)
        );
    }
    assert!(app.node_editor.as_ref().unwrap().models_committed());
    assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Delete);
    let after = app.doc.clone();
    for _ in 0..3 {
        app.node_arrangement_update(&egui::Context::default());
        app.node_workbench_sync();
    }
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(app.doc, after);
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}

#[test]
fn escape_cancels_unpublished_draft_and_dropped_receiver_rejects_late_real_thread() {
    let (mut app, before) = pending();
    let job = app
        .node_editor
        .as_mut()
        .unwrap()
        .arrangement_job
        .as_mut()
        .unwrap();
    let input = Arc::clone(&job.snapshot);
    let cancel = Arc::clone(&job.cancel);
    let (tx, rx) = mpsc::channel();
    job.rx = Some(rx);
    app.node_workbench_escape();
    assert!(cancel.load(Ordering::Acquire));
    assert!(input.prepare(&cancel).is_err());
    // An adversarial late producer ignores cancellation; receiver ownership still prevents replay.
    #[allow(clippy::result_large_err)]
    let worker = std::thread::spawn(move || tx.send(input.prepare(&AtomicBool::new(false))));
    assert!(worker.join().unwrap().is_err());
    app.node_arrangement_update(&egui::Context::default());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    let e = app.node_editor.as_ref().unwrap();
    assert!(e.models_committed());
    assert!(!e.working());
}

#[test]
fn ready_source_result_cannot_overwrite_new_revision_owner_selection_or_models() {
    for case in 0..7 {
        let (mut app, _) = pending();
        let job = app
            .node_editor
            .as_mut()
            .unwrap()
            .arrangement_job
            .as_mut()
            .unwrap();
        let result = job.snapshot.prepare(&AtomicBool::new(false));
        assert!(result.is_ok());
        let (tx, rx) = mpsc::channel();
        job.rx = Some(rx);
        tx.send(result).unwrap();
        match case {
            0 => {
                app.doc.name = "Newer document".into();
                app.changed();
            }
            1 => app.node_editor.as_mut().unwrap().selected.clear(),
            2 => {
                app.node_editor
                    .as_mut()
                    .unwrap()
                    .model
                    .move_anchor(
                        NodeId {
                            subpath: 0,
                            index: 0,
                        },
                        Point::new(91., 92.),
                    )
                    .unwrap();
            }
            3 => {
                app.node_editor.as_mut().unwrap().peers.pop();
            }
            4 => {
                app.node_editor
                    .as_mut()
                    .unwrap()
                    .committed
                    .move_anchor(
                        NodeId {
                            subpath: 0,
                            index: 0,
                        },
                        Point::new(91., 92.),
                    )
                    .unwrap();
            }
            5 => {
                app.node_editor.as_mut().unwrap().arrangement_reference = Some(Reference {
                    owner: 1,
                    id: NodeId {
                        subpath: 0,
                        index: 0,
                    },
                    point: Point::ZERO,
                })
            }
            _ => {
                app.node_editor.as_mut().unwrap().peers[0]
                    .model
                    .move_anchor(
                        NodeId {
                            subpath: 0,
                            index: 0,
                        },
                        Point::new(91., 92.),
                    )
                    .unwrap();
            }
        }
        let current = app.doc.clone();
        app.node_arrangement_update(&egui::Context::default());
        assert_eq!(app.doc, current, "case {case}");
        assert!(app.history.undo.is_empty());
        assert!(
            app.node_editor.is_none(),
            "A stale source context must close instead of restoring another owner's draft"
        );
    }
}

#[test]
fn source_worker_failure_and_disconnect_roll_back_and_allow_retry() {
    for disconnected in [false, true] {
        let (mut app, before) = pending();
        let job = app
            .node_editor
            .as_mut()
            .unwrap()
            .arrangement_job
            .as_mut()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        job.rx = Some(rx);
        if !disconnected {
            tx.send(Err("Injected source preparation failure".into()))
                .unwrap();
        }
        drop(tx);
        app.node_arrangement_update(&egui::Context::default());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let e = app.node_editor.as_mut().unwrap();
        assert!(e.models_committed());
        assert!(!e.working());
        assert!(e.error.is_some());
        e.model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(12., 13.),
            )
            .unwrap();
        app.node_workbench_sync();
        wait(&mut app);
        assert_eq!(app.history.undo.len(), 1);
        assert_ne!(app.doc, before);
    }
}

#[test]
fn root_workspace_wakes_a_source_commit_queued_by_canvas_release_without_automation() {
    let ctx = egui::Context::default();
    let mut app = fixture();
    app.fit = false;
    app.offset = Vec2::new(80., 60.);
    app.zoom = 3.;
    assert!(app.automation.is_none());
    let frame = |app: &mut Studio, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1700., 1000.))),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| app.workspace(ctx),
        )
    };
    for _ in 0..3 {
        let _ = frame(&mut app, vec![]);
    }
    let rect = app.view_zoom_rect.unwrap();
    let start = app.screen([10., 10.], rect);
    let end = start + Vec2::new(6., 9.);
    let pointer = |pos, pressed| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let before = app.doc.clone();
    let _ = frame(&mut app, pointer(start, true));
    assert!(app.node_editor.as_ref().unwrap().drag.is_some());
    let output = frame(&mut app, pointer(end, false));
    assert!(app.node_editor.as_ref().unwrap().background_pending());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(20)
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while app.node_editor.as_ref().unwrap().background_pending() {
        let output = frame(&mut app, vec![]);
        if app.node_editor.as_ref().unwrap().background_pending() {
            assert!(
                output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                    <= Duration::from_millis(20)
            );
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.history.undo.len(), 1);
    assert_ne!(app.doc, before);
}

#[test]
fn pending_commit_refuses_tool_replacement_and_persistent_snap_but_allows_completion() {
    let (mut app, before) = pending();
    let cancel = Arc::clone(
        &app.node_editor
            .as_ref()
            .unwrap()
            .arrangement_job
            .as_ref()
            .unwrap()
            .cancel,
    );
    app.activate_tool(Tool::Rectangle);
    app.start_drawing(crate::drawing::DrawingKind::Line);
    app.open_node_editor();
    let layer = app.doc.layers[1].id;
    app.activate_palette_entry(None, Some(layer));
    let ctx = egui::Context::default();
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |ctx| {
            assert!(!app.dispatch_menu(ctx, crate::native_menu::Action::SelectTool));
            let enabled = app.doc.snapping.enabled;
            assert!(!app.change_view_preference(
                ctx,
                crate::app::view_preferences::ViewPreference::Snap(!enabled)
            ));
        },
    );
    assert!(!cancel.load(Ordering::Acquire));
    assert!(app.node_editor.as_ref().unwrap().background_pending());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    wait(&mut app);
    let after = app.doc.clone();
    assert_ne!(after, before);
    assert_eq!(app.history.undo.len(), 1);
    app.activate_tool(Tool::Select);
    assert!(app.node_editor.is_none());
    assert_eq!(app.doc, after);
}

fn maximum_source(closed: bool) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let count = if closed { 99_999 } else { 100_000 };
    let mut ops = Vec::with_capacity(100000);
    for i in 0..count {
        let angle = std::f64::consts::TAU * i as f64 / count as f64;
        let p = [0.5 + 0.4 * angle.cos(), 0.5 + 0.4 * angle.sin()];
        ops.push(if i == 0 {
            crate::document::Op::M(p)
        } else {
            crate::document::Op::L(p)
        });
    }
    if closed {
        ops.push(crate::document::Op::Z);
    }
    let id = app.doc.add(
        "Maximum node source",
        Geometry::Path { ops },
        [0., 0.],
        [100., 100.],
    );
    app.doc.validate().unwrap();
    app.selected = Some(id);
    app.open_node_editor();
    let before = app.doc.clone();
    let e = app.node_editor.as_mut().unwrap();
    let id = NodeId {
        subpath: 0,
        index: 0,
    };
    let point = e.model.node(id).unwrap().anchor;
    e.model
        .move_anchor(id, point + kurbo::Vec2::new(0.1, 0.1))
        .unwrap();
    let start = std::time::Instant::now();
    app.node_workbench_sync();
    let enqueue = start.elapsed();
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.node_editor.as_ref().unwrap().background_pending());
    let wait_start = std::time::Instant::now();
    wait(&mut app);
    eprintln!("100k source commit: enqueue={enqueue:?}; subsequent worker/poll={:?}; debug/headless, not native frame latency",wait_start.elapsed());
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(
        app.node_editor.as_ref().unwrap().model.subpaths()[0]
            .nodes
            .len(),
        count
    );
    app.doc.validate().unwrap();
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
}

#[test]
fn maximum_admitted_open_source_queues_then_finishes_with_one_atomic_history_entry() {
    maximum_source(false);
}
#[test]
fn maximum_admitted_closed_source_queues_then_finishes_with_one_atomic_history_entry() {
    maximum_source(true);
}
