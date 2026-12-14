use super::*;

fn id(index: usize) -> NodeId {
    NodeId { subpath: 0, index }
}
fn fixture() -> Studio {
    let mut app = Studio::initialize(&egui::Context::default(), false, None);
    let first = app
        .doc
        .add("Curve", Geometry::Rectangle, [100., 100.], [36., 1.]);
    app.doc
        .add("Peer", Geometry::Ellipse, [200., 200.], [10., 10.]);
    let layer = app
        .doc
        .add_layer(
            "Technical",
            [255, 0, 0],
            crate::document::LayerMode::Line,
            1000.,
            20.,
        )
        .unwrap();
    app.doc.assign_layer(&[first], layer).unwrap();
    let mut p = kurbo::BezPath::new();
    p.move_to((100., 100.));
    p.curve_to((104., 100.), (108., 100.), (112., 100.));
    p.curve_to((116., 100.), (120., 100.), (124., 100.));
    p.curve_to((128., 100.), (132., 100.), (136., 100.));
    crate::commands::replace_path(&mut app.doc.objects[0], p).unwrap();
    app.select_single(Some(first));
    app.open_node_editor();
    app
}
fn action(app: &mut Studio, action: NodeAction, hit: NodeHit) {
    workbench::execute(app.node_editor.as_mut().unwrap(), action, Some(hit));
    app.node_workbench_sync();
    app.finish_node_jobs();
}

#[test]
fn topology_conversion_worker_preserves_neighbor_controls_peer_and_exact_history() {
    let mut app = fixture();
    action(&mut app, NodeAction::Line, NodeHit::Segment(id(1), 0.5));
    let line = app.doc.clone();
    let undo = app.history.undo.len();
    action(&mut app, NodeAction::Line, NodeHit::Segment(id(1), 0.5));
    assert_eq!(app.doc, line);
    assert_eq!(app.history.undo.len(), undo);
    action(&mut app, NodeAction::Curve, NodeHit::Segment(id(1), 0.5));
    let converted = app.doc.clone();
    let editor = app.node_editor.as_mut().unwrap();
    assert_eq!(editor.model.node(id(1)).unwrap().kind, NodeKind::Corner);
    let neighbor = editor.model.node(id(1)).unwrap().incoming;
    editor
        .model
        .move_handle(id(1), HandleSide::Outgoing, Point::new(112., 103.))
        .unwrap();
    assert_eq!(editor.model.node(id(1)).unwrap().incoming, neighbor);
    app.node_workbench_sync();
    app.finish_node_jobs();
    let moved = app.doc.clone();
    assert_eq!(moved.objects[1], line.objects[1]);
    assert_eq!(moved.objects[0].layer_id, line.objects[0].layer_id);
    assert_eq!(moved.objects[0].location, line.objects[0].location);
    app.node_workbench_history(false);
    assert_eq!(app.doc, converted);
    app.node_workbench_history(false);
    assert_eq!(app.doc, line);
    app.node_workbench_history(true);
    assert_eq!(app.doc, converted);
    app.node_workbench_history(true);
    assert_eq!(app.doc, moved);
}

#[test]
fn topology_endpoint_removal_has_no_orphan_pick_before_or_after_publication() {
    let mut app = fixture();
    let before = app.doc.clone();
    workbench::execute(
        app.node_editor.as_mut().unwrap(),
        NodeAction::Delete,
        Some(NodeHit::Control(DragTarget::Anchor(id(0)))),
    );
    let editor = app.node_editor.as_ref().unwrap();
    assert_eq!(editor.model.node(id(0)).unwrap().incoming, None);
    assert!(workbench::pick_visible(
        &editor.model,
        Point::new(108., 100.),
        0.1,
        &editor.selected,
        true
    )
    .is_none());
    app.node_workbench_sync();
    app.finish_node_jobs();
    let after = app.doc.clone();
    assert_eq!(after.objects[1], before.objects[1]);
    assert_eq!(app.history.undo.len(), 1);
    let restored = after.objects[0]
        .node_model(&std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    assert_eq!(restored.node(id(0)).unwrap().incoming, None);
    assert_eq!(restored.node(id(0)).unwrap().kind, NodeKind::Corner);
    assert_eq!(
        restored.to_path().unwrap().segments().collect::<Vec<_>>(),
        before.objects[0]
            .path()
            .segments()
            .skip(1)
            .collect::<Vec<_>>()
    );
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}

#[test]
fn topology_break_worker_restores_independent_boundaries_and_exact_source_on_undo() {
    let mut app = fixture();
    action(
        &mut app,
        NodeAction::Symmetric,
        NodeHit::Control(DragTarget::Anchor(id(1))),
    );
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    action(
        &mut app,
        NodeAction::Break,
        NodeHit::Control(DragTarget::Anchor(id(1))),
    );
    let after = app.doc.clone();
    let model = &app.node_editor.as_ref().unwrap().model;
    assert_eq!(model.subpaths().len(), 2);
    let end = model.subpaths()[0].nodes.last().unwrap();
    let start = &model.subpaths()[1].nodes[0];
    assert_eq!(end.anchor, start.anchor);
    assert_eq!(end.kind, NodeKind::Corner);
    assert_eq!(start.kind, NodeKind::Corner);
    assert_eq!(end.outgoing, None);
    assert_eq!(start.incoming, None);
    assert_eq!(after.objects[1], before.objects[1]);
    assert_eq!(app.history.undo.len(), undo + 1);
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}
