use super::*;
use crate::{
    app::node_editor::arrangement::tests::{fixture, selected, wait},
    nodes::joining::Method,
};
fn opened() -> Studio {
    let mut app = fixture();
    app.node_editor = None;
    app.doc.assign_layer(&[1, 2], 0).unwrap();
    for (index, x) in [(0, 0.), (1, 20.)] {
        let mut p = kurbo::BezPath::new();
        p.move_to((x, 0.));
        p.curve_to((x + 3., -4.), (x + 7., 4.), (x + 10., 0.));
        if index == 1 {
            p.move_to((40., 40.));
            p.line_to((50., 40.));
            p.line_to((50., 50.));
            p.close_path();
        }
        crate::commands::replace_path(&mut app.doc.objects[index], p).unwrap();
    }
    app.doc.validate().unwrap();
    app.open_node_editor();
    selected(&mut app, &[(0, 1), (1, 0)]);
    app
}
#[test]
fn cross_owner_join_one_history_restores_consumed_peer_ids_and_models_on_every_undo_redo() {
    for receiver in [1, 2] {
        let mut app = opened();
        let before = app.doc.clone();
        start_joining(
            &mut app,
            joining::Operation::Join {
                method: Method::Bridge,
                receiver,
            },
        )
        .unwrap();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        wait(&mut app);
        let after = app.doc.clone();
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects.len(), 2);
        let e = app.node_editor.as_ref().unwrap();
        assert_eq!(e.object_id, receiver);
        assert_eq!(e.objects().count(), 1);
        assert_eq!(e.history_owners, BTreeSet::from([1, 2]));
        assert!(e.selected.is_empty());
        assert!(e.arrangement_reference.is_none());
        for _ in 0..3 {
            app.node_workbench_history(false);
            assert_eq!(app.doc, before);
            let e = app.node_editor.as_ref().unwrap();
            assert_eq!(
                e.objects().map(|(o, _, _)| o).collect::<BTreeSet<_>>(),
                BTreeSet::from([1, 2])
            );
            assert!(e.models_committed());
            assert_eq!(app.selection, BTreeSet::from([1, 2]));
            app.node_workbench_history(true);
            assert_eq!(app.doc, after);
            let e = app.node_editor.as_ref().unwrap();
            assert_eq!(e.object_id, receiver);
            assert_eq!(e.objects().count(), 1);
            assert!(e.models_committed());
            assert_eq!(app.selection, BTreeSet::from([receiver]));
        }
        assert_eq!(app.doc.objects.last(), before.objects.last());
    }
}
#[test]
fn prepared_cross_owner_result_cannot_delete_after_cancel_or_selection_revision_owner_drift() {
    for case in 0..4 {
        let mut app = opened();
        let before = app.doc.clone();
        start_joining(
            &mut app,
            joining::Operation::Join {
                method: Method::Midpoint,
                receiver: 2,
            },
        )
        .unwrap();
        let job = app
            .node_editor
            .as_mut()
            .unwrap()
            .arrangement_job
            .as_mut()
            .unwrap();
        let output = job.snapshot.prepare(&AtomicBool::new(false));
        assert!(output.is_ok());
        let (tx, rx) = mpsc::channel();
        tx.send(output).unwrap();
        job.rx = Some(rx);
        match case {
            0 => {
                app.node_workbench_escape();
            }
            1 => app.node_editor.as_mut().unwrap().selected.clear(),
            2 => {
                app.doc.name = "Newer source".into();
                app.changed();
            }
            _ => {
                app.node_editor.as_mut().unwrap().peers.pop();
            }
        }
        let expected = app.doc.clone();
        app.node_arrangement_update(&egui::Context::default());
        assert_eq!(app.doc, expected);
        assert!(app.history.undo.is_empty());
        if case != 2 {
            assert_eq!(app.doc, before);
        }
    }
}
#[test]
fn bulk_close_is_one_atomic_job_and_invalid_last_merge_does_not_close_first_owner() {
    let mut app = opened();
    app.node_editor = None;
    for (i, n) in [(0, 4), (1, 3)] {
        let x = i as f64 * 30.;
        let mut p = kurbo::BezPath::new();
        p.move_to((x, 0.));
        p.line_to((x + 20., 0.));
        p.line_to((x + 20., 20.));
        if n == 4 {
            p.line_to((x, 20.));
        }
        crate::commands::replace_path(&mut app.doc.objects[i], p).unwrap();
    }
    app.open_node_editor();
    selected(&mut app, &[(0, 0), (1, 0)]);
    let before = app.doc.clone();
    start_joining(
        &mut app,
        joining::Operation::Close {
            method: Method::Midpoint,
        },
    )
    .unwrap();
    wait(&mut app);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.node_editor.as_ref().unwrap().error.is_some());
    start_joining(
        &mut app,
        joining::Operation::Close {
            method: Method::Bridge,
        },
    )
    .unwrap();
    assert_eq!(app.doc, before);
    wait(&mut app);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app
        .node_editor
        .as_ref()
        .unwrap()
        .objects()
        .all(|(_, m, s)| m.subpaths()[0].closed && s.is_empty()));
    let after = app.doc.clone();
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}
