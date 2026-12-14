//! Regression tests for modifier selection versus movement intent.
use super::*;

fn app() -> Studio {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let first = app
        .doc
        .add("First", Geometry::Rectangle, [10., 20.], [20., 20.]);
    let second = app
        .doc
        .add("Second", Geometry::Rectangle, [60., 20.], [20., 20.]);
    app.select_single(Some(first));
    app.selection.insert(second);
    app.open_node_editor();
    app.snap = false;
    app
}

fn pointer(app: &mut Studio, p: (f64, f64), phase: NodePointerPhase, shift: bool, ctrl: bool) {
    assert!(app.node_pointer(Point::new(p.0, p.1), phase, shift, ctrl, 1.));
}

fn anchor() -> NodeId {
    NodeId {
        subpath: 0,
        index: 0,
    }
}

#[test]
fn modifier_before_down_moves_selected_cross_owner_group_and_commits_once() {
    let mut app = app();
    let before = app.doc.clone();
    let editor = app.node_editor.as_mut().unwrap();
    editor.each_object(|e| {
        e.selected.insert(anchor());
    });
    let selected = editor.selections();
    pointer(&mut app, (10., 20.), NodePointerPhase::Down, false, true);
    assert!(
        app.node_editor.as_ref().unwrap().drag.is_some(),
        "held modifier must admit a drag"
    );
    pointer(&mut app, (13., 24.), NodePointerPhase::Move, false, true);
    assert_eq!(app.doc, before);
    assert_eq!(app.node_editor.as_ref().unwrap().selections(), selected);
    for (_, model, _) in app.node_editor.as_ref().unwrap().objects() {
        assert_eq!(model.node(anchor()).unwrap().anchor.y, 24.);
    }
    pointer(&mut app, (13., 24.), NodePointerPhase::Up, false, true);
    app.finish_node_jobs();
    assert_eq!(app.history.undo.len(), 1);
    let after = app.doc.clone();
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}

#[test]
fn modifier_click_toggles_on_release_without_snapping_source_or_history() {
    let mut app = app();
    app.snap = true;
    let before = app.doc.clone();
    for shift in [false, true] {
        pointer(
            &mut app,
            (10.2, 20.1),
            NodePointerPhase::Down,
            shift,
            !shift,
        );
        pointer(&mut app, (10.2, 20.1), NodePointerPhase::Up, shift, !shift);
        app.finish_node_jobs();
        assert_eq!(
            app.node_editor.as_ref().unwrap().selection_count(),
            usize::from(!shift)
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn held_shift_moves_without_move_event_and_cancel_restores_provisional_selection() {
    let mut app = app();
    let before = app.doc.clone();
    let selected = app.node_editor.as_ref().unwrap().selections();
    pointer(&mut app, (10., 20.), NodePointerPhase::Down, true, false);
    pointer(&mut app, (18., 23.), NodePointerPhase::Move, true, false);
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(anchor())
            .unwrap()
            .anchor,
        Point::new(18., 20.)
    );
    assert!(app.cancel_node_drag());
    assert_eq!(app.node_editor.as_ref().unwrap().selections(), selected);
    pointer(&mut app, (18., 23.), NodePointerPhase::Up, true, false);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    pointer(&mut app, (10., 20.), NodePointerPhase::Down, true, false);
    pointer(&mut app, (18., 23.), NodePointerPhase::Up, true, false);
    app.finish_node_jobs();
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(anchor())
            .unwrap()
            .anchor,
        Point::new(18., 20.)
    );
    assert_eq!(app.history.undo.len(), 1);
}

#[test]
fn modifier_drag_out_and_back_is_not_a_selection_toggle_or_an_undo_step() {
    let mut app = app();
    let before = app.doc.clone();
    app.node_editor.as_mut().unwrap().selected.insert(anchor());
    pointer(&mut app, (10., 20.), NodePointerPhase::Down, false, true);
    pointer(&mut app, (12., 23.), NodePointerPhase::Move, false, true);
    pointer(&mut app, (10., 20.), NodePointerPhase::Up, false, true);
    app.finish_node_jobs();
    assert!(app
        .node_editor
        .as_ref()
        .unwrap()
        .selected
        .contains(&anchor()));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn held_override_starts_raw_then_stationary_release_and_repress_resolve_snap() {
    let mut app = app();
    app.snap = true;
    app.doc.snapping.enabled = true;
    app.doc.snapping.endpoint = true;
    app.doc.snapping.grid = false;
    app.doc.snapping.alignment = false;
    let before = app.doc.clone();
    pointer(&mut app, (10., 20.), NodePointerPhase::Down, false, true);
    let probe = (59.7, 20.2);
    pointer(&mut app, probe, NodePointerPhase::Move, false, true);
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(anchor())
            .unwrap()
            .anchor,
        Point::new(probe.0, probe.1)
    );
    assert!(app.snap_feedback.is_none());
    pointer(&mut app, probe, NodePointerPhase::Move, false, false);
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(anchor())
            .unwrap()
            .anchor,
        Point::new(60., 20.)
    );
    assert!(app.snap_feedback.is_some());
    pointer(&mut app, probe, NodePointerPhase::Move, false, true);
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(anchor())
            .unwrap()
            .anchor,
        Point::new(probe.0, probe.1)
    );
    assert!(app.snap_feedback.is_none());
    app.cancel_node_drag();
    assert_eq!(app.doc, before);
    assert_eq!(app.node_editor.as_ref().unwrap().selection_count(), 0);
    assert!(app.history.undo.is_empty());
}

#[test]
fn held_modifier_handle_drag_and_stationary_refresh_preserve_click_and_cancel() {
    let mut app = app();
    let source = app.doc.clone();
    let editor = app.node_editor.as_mut().unwrap();
    editor
        .model
        .set_kind(anchor(), NodeKind::Symmetric)
        .unwrap();
    let before = editor.model.clone();
    let handle = before.node(anchor()).unwrap().outgoing.unwrap();
    pointer(
        &mut app,
        (handle.x, handle.y),
        NodePointerPhase::Down,
        false,
        true,
    );
    pointer(
        &mut app,
        (handle.x, handle.y),
        NodePointerPhase::Move,
        true,
        false,
    );
    assert_eq!(app.node_editor.as_ref().unwrap().model, before);
    pointer(
        &mut app,
        (handle.x + 2., handle.y + 3.),
        NodePointerPhase::Move,
        false,
        true,
    );
    assert_eq!(
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(anchor())
            .unwrap()
            .outgoing,
        Some(handle + kurbo::Vec2::new(2., 3.))
    );
    assert!(app.cancel_node_drag());
    let editor = app.node_editor.as_ref().unwrap();
    assert_eq!(editor.model, before);
    assert!(editor.selected.is_empty());
    assert_eq!(app.doc, source);
    assert!(app.history.undo.is_empty());
}

#[test]
fn escape_with_snap_override_held_rolls_back_before_release_without_late_publication() {
    for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::COMMAND] {
        let ctx = egui::Context::default();
        let mut app = app();
        let before = app.doc.clone();
        let models: Vec<_> = app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .map(|(_, m, _)| m.clone())
            .collect();
        let selected = app.node_editor.as_ref().unwrap().selections();
        pointer(&mut app, (10., 20.), NodePointerPhase::Down, false, true);
        pointer(&mut app, (13., 24.), NodePointerPhase::Move, false, true);
        assert!(app.node_editor.as_ref().unwrap().drag.is_some());
        assert_ne!(app.node_editor.as_ref().unwrap().model, models[0]);
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![
                    egui::Event::PointerButton {
                        pos: Pos2::new(100., 100.),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    },
                    egui::Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        let editor = app.node_editor.as_ref().unwrap();
        assert!(
            editor.drag.is_none(),
            "delivered Escape must cancel even with snap override held"
        );
        assert_eq!(
            editor
                .objects()
                .map(|(_, m, _)| m.clone())
                .collect::<Vec<_>>(),
            models
        );
        assert_eq!(editor.selections(), selected);
        pointer(&mut app, (13., 24.), NodePointerPhase::Up, false, true);
        app.finish_node_jobs();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn overflow_in_last_owner_restores_every_live_drag_source_before_painting() {
    let mut app = app();
    let document = app.doc.clone();
    let editor = app.node_editor.as_mut().unwrap();
    editor.selected.insert(anchor());
    // Fault fixture: finite source controls whose translated sum cannot be represented.
    let mut path = kurbo::BezPath::new();
    path.move_to((-10., 0.));
    path.curve_to((-5., 0.), (1e308, 0.), (0., 0.));
    path.curve_to((1.5e308, 0.), (5., 0.), (10., 0.));
    editor.peers[0].model = NodeModel::from_path(&path).unwrap();
    editor.peers[0].selected = BTreeSet::from([NodeId {
        subpath: 0,
        index: 1,
    }]);
    let before = editor.model.clone();
    let peers: Vec<_> = editor
        .peers
        .iter()
        .map(|peer| (peer.object_id, peer.model.clone()))
        .collect();
    let selections = editor.selections();
    editor.drag = Some(NodeDrag {
        target: DragTarget::Anchor(anchor()),
        start: Point::new(10., 20.),
        before: before.clone(),
        peers_before: peers.clone(),
        probe: Point::new(10., 20.),
        shift: false,
        snap_override: false,
        selection_before: None,
        moved: true,
    });

    update_node_drag(editor, Point::new(5e307, 20.), false);

    assert_eq!(editor.model, before);
    for (owner, original) in peers {
        let peer = editor.peers.iter().find(|p| p.object_id == owner).unwrap();
        assert_eq!(peer.model, original);
        assert!(peer.model.to_path().is_ok());
    }
    assert_eq!(editor.selections(), selections);
    assert_eq!(
        editor.error.as_deref(),
        Some(node_error_text(NodeError::NonFinite))
    );
    assert_eq!(app.doc, document);
    assert!(app.history.undo.is_empty());
}
