use super::*;
use crate::document::Geometry;

fn fixture() -> Studio {
    let mut app = Studio::initialize(&egui::Context::default(), false, None);
    for name in ["First", "Second"] {
        app.doc.add(name, Geometry::Rectangle, [0., 0.], [20., 20.]);
    }
    app.select_single(Some(1));
    app.selection.insert(2);
    app.open_node_editor();
    app.node_editor.as_mut().unwrap().action = NodeAction::Delete;
    app.offset = Vec2::new(100., 100.);
    app.zoom = 2.;
    app.snap = false;
    app
}
fn request(owner: u64, index: usize) -> Request {
    Request::Delete {
        owner,
        target: deleting::Target::Anchor(NodeId { subpath: 0, index }),
    }
}
fn ready(app: &mut Studio, pick: Request) {
    app.node_repair_hover(Some(pick));
    let ctx = egui::Context::default();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        app.node_trim_update(&ctx);
        if app
            .node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .is_some_and(|s| s.ready.is_some())
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
fn passive_proposal_and_preview_click_never_publish_and_real_pointer_matches_it() {
    let mut app = fixture();
    let before = app.doc.clone();
    ready(&mut app, request(1, 0));
    let e = app.node_editor.as_ref().unwrap();
    let state = e.trimming.as_ref().unwrap();
    let prepared = state.ready.as_ref().unwrap().1.as_ref().ok().unwrap();
    let expected = prepared.model.clone();
    assert_eq!(prepared.overlay.len(), 2);
    assert!(prepared.replacement.is_some());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.node_repair_click(Some(request(1, 0)));
    assert_eq!(app.doc, before);
    app.node_pointer(Point::ORIGIN, NodePointerPhase::Down, false, false, 1.);
    app.finish_node_jobs();
    assert_eq!(app.doc.objects[1], before.objects[1]);
    assert_eq!(
        app.doc.objects[0]
            .node_model(&AtomicBool::new(false))
            .unwrap(),
        expected
    );
    assert_eq!(app.history.undo.len(), 1);
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
}
#[test]
fn pending_and_missing_preview_never_gate_immediate_pointer_deletion() {
    for pending in [false, true] {
        let mut app = fixture();
        let before = app.doc.clone();
        if pending {
            app.node_repair_hover(Some(request(1, 0)));
            app.node_trim_update(&egui::Context::default());
        }
        app.node_pointer(Point::ORIGIN, NodePointerPhase::Down, false, false, 1.);
        app.finish_node_jobs();
        assert_ne!(app.doc, before);
        assert_eq!(app.doc.objects[1], before.objects[1]);
        assert_eq!(app.history.undo.len(), 1);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
}
#[test]
fn changed_target_and_revision_escape_and_visibility_discard_old_proposals() {
    for invalidation in 0..4 {
        let mut app = fixture();
        let before = app.doc.clone();
        ready(&mut app, request(1, 0));
        match invalidation {
            0 => {
                app.node_repair_hover(Some(request(2, 1)));
                let s = app.node_editor.as_ref().unwrap().trimming.as_ref().unwrap();
                assert!(s.ready.is_none());
            }
            1 => {
                app.revision += 1;
                app.node_trim_update(&egui::Context::default());
                assert!(app.node_editor.as_ref().unwrap().trimming.is_none());
            }
            2 => {
                app.node_workbench_escape();
                assert!(app.node_editor.as_ref().unwrap().trimming.is_none());
            }
            _ => {
                visibility::toggle(app.node_editor.as_mut().unwrap());
                assert!(app.node_editor.as_ref().unwrap().trimming.is_none());
            }
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn invalid_minimum_target_has_no_successful_replacement_and_does_not_publish() {
    let mut app = fixture();
    let id = NodeId {
        subpath: 0,
        index: 0,
    };
    app.node_editor
        .as_mut()
        .unwrap()
        .model
        .delete_node(id)
        .unwrap();
    app.node_workbench_sync();
    app.finish_node_jobs();
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    ready(&mut app, request(1, 0));
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .unwrap()
            .outcome(),
        Some(false)
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), undo);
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
                    ui.id().with("delete-canvas"),
                    egui::Sense::click_and_drag(),
                );
                app.node_workbench_frame(ctx, rect, &response);
            });
        },
    );
    app.node_workbench_sync();
}
#[test]
fn actual_canvas_d_bypasses_pending_preview_and_undo_remains_one_transaction() {
    for pending in [false, true] {
        let mut app = fixture();
        let before = app.doc.clone();
        let ctx = egui::Context::default();
        // egui establishes the canvas hit area on its first frame.
        canvas(&mut app, &ctx, Vec::new(), true);
        app.node_editor.as_mut().unwrap().trimming = None;
        if pending {
            app.node_repair_hover(Some(request(1, 0)));
        }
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
        assert_eq!(app.history.undo.len(), 1);
        assert_ne!(app.doc, before);
        assert_eq!(app.doc.objects[1], before.objects[1]);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
}
#[test]
fn actual_canvas_focus_popup_and_ime_release_passive_preview_without_deleting() {
    for barrier in 0..3 {
        let mut app = fixture();
        let ctx = egui::Context::default();
        let before = app.doc.clone();
        canvas(&mut app, &ctx, Vec::new(), true);
        ready(&mut app, request(1, 0));
        let old_caption = app.notice.clone();
        if barrier == 1 {
            ctx.memory_mut(|m| m.open_popup(egui::Id::new("other-popup")));
        }
        let events = if barrier == 2 {
            vec![egui::Event::Ime(egui::ImeEvent::Preedit("d".into()))]
        } else {
            vec![]
        };
        canvas(&mut app, &ctx, events, barrier != 0);
        assert!(app.node_editor.as_ref().unwrap().trimming.is_none());
        assert_ne!(app.notice, old_caption);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn local_q_cycle_releases_the_old_deletion_preview_before_new_target_is_ready() {
    let mut app = fixture();
    let ctx = egui::Context::default();
    let before = app.doc.clone();
    ready(&mut app, request(1, 0));
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Q,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            app.node_pick_frame(ctx, Some(Point::ORIGIN), 1., true);
        },
    );
    assert!(app.node_editor.as_ref().unwrap().trimming.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
