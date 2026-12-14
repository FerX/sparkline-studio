use super::*;
use crate::{
    app::node_editor::arrangement::tests::{fixture, selected, wait},
    nodes::handles::Operation as Handles,
};

#[test]
fn two_owner_handles_publish_once_preserve_selection_and_undo_exact_source_and_policy() {
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (1, 0)]);
    let before = app.doc.clone();
    let ids: BTreeMap<_, _> = app
        .node_editor
        .as_ref()
        .unwrap()
        .objects()
        .map(|(o, _, s)| (o, s.clone()))
        .collect();
    start_handles(&mut app, Handles::Add(HandleSide::Outgoing)).unwrap();
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    wait(&mut app);
    assert_eq!(app.history.undo.len(), 1);
    let after = app.doc.clone();
    assert_eq!(after.groups, before.groups);
    assert_eq!(after.objects[2], before.objects[2]);
    for (a, b) in after.objects.iter().zip(&before.objects) {
        assert_eq!(
            (a.id, a.location, a.layer_id),
            (b.id, b.location, b.layer_id)
        );
    }
    for (o, m, s) in app.node_editor.as_ref().unwrap().objects() {
        assert_eq!(s, &ids[&o]);
        assert!(m.node(*s.first().unwrap()).unwrap().outgoing.is_some());
    }
    start_handles(&mut app, Handles::Add(HandleSide::Outgoing)).unwrap();
    wait(&mut app);
    assert_eq!(app.doc, after);
    assert_eq!(app.history.undo.len(), 1);
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
    // History reload deliberately clears potentially reindexed node selections.
    selected(&mut app, &[(0, 0), (1, 0)]);
    start_handles(&mut app, Handles::Coupling(NodeKind::Smooth)).unwrap();
    wait(&mut app);
    let linked = app.doc.clone();
    let count = app.history.undo.len();
    start_handles(&mut app, Handles::Coupling(NodeKind::Corner)).unwrap();
    wait(&mut app);
    assert_eq!(app.history.undo.len(), count + 1);
    for (a, b) in app.doc.objects.iter().zip(&linked.objects) {
        assert_eq!(a.geometry, b.geometry);
    }
    let broken = app.doc.clone();
    app.node_workbench_history(false);
    assert_eq!(app.doc, linked);
    app.node_workbench_history(true);
    assert_eq!(app.doc, broken);
}

#[test]
fn handle_job_cancel_stale_selection_and_invalid_last_side_never_publish_partial_source() {
    for case in 0..3 {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (1, 0)]);
        let before = app.doc.clone();
        start_handles(&mut app, Handles::Add(HandleSide::Incoming)).unwrap();
        if case == 0 {
            app.node_workbench_escape();
        }
        if case == 1 {
            app.node_editor.as_mut().unwrap().selected.clear();
        }
        if case == 2 {
            app.doc.name = "Newer source".into();
            app.changed();
        }
        let expected = app.doc.clone();
        wait(&mut app);
        assert_eq!(app.doc, expected);
        assert!(app.history.undo.is_empty());
        if case != 2 {
            assert_eq!(app.doc, before);
        }
    }
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (1, 0)]);
    let before = app.doc.clone();
    let owner = app.node_editor.as_ref().unwrap().peers[0].object_id;
    app.node_editor.as_mut().unwrap().each_object(|e| {
        if e.object_id == owner {
            let mut p = kurbo::BezPath::new();
            p.move_to((60., 20.));
            p.line_to((80., 20.));
            e.model = NodeModel::from_path(&p).unwrap();
            e.committed = e.model.clone();
        }
    });
    start_handles(&mut app, Handles::Add(HandleSide::Incoming)).unwrap();
    wait(&mut app);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.node_editor.as_ref().unwrap().error.is_some());
}

#[test]
fn typed_handle_action_and_native_worker_use_identical_source_adoption() {
    let mut app = fixture();
    selected(&mut app, &[(0, 0)]);
    let source = app.doc.clone();
    let owner = app.node_editor.as_ref().unwrap().object_id;
    let cancel = AtomicBool::new(false);
    let version = crate::commands::node_editing::snapshot(&source, owner, &cancel)
        .unwrap()
        .version;
    let operation = Handles::Add(HandleSide::Incoming);
    let typed = crate::commands::node_editing::edit(
        &source,
        owner,
        &version,
        false,
        &crate::commands::node_editing::Edit::Handles {
            nodes: vec![NodeId {
                subpath: 0,
                index: 0,
            }],
            operation,
        },
        &cancel,
    )
    .unwrap();
    start_handles(&mut app, operation).unwrap();
    wait(&mut app);
    assert_eq!(app.doc, typed.document);
    assert_eq!(app.history.undo.len(), 1);
}
