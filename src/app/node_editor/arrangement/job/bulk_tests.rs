use super::*;
use crate::app::node_editor::arrangement::tests::{fixture, selected, wait};

#[test]
fn bulk_midpoints_remap_both_owners_and_preserve_frame_groups_and_exact_history() {
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (0, 2), (1, 0), (1, 2)]);
    let before = app.doc.clone();
    let owner = app.node_editor.as_ref().unwrap().object_id;
    app.node_editor.as_mut().unwrap().arrangement_reference = Some(Reference {
        owner,
        id: NodeId {
            subpath: 0,
            index: 0,
        },
        point: Point::new(10., 10.),
    });
    start_bulk(&mut app, selected::Operation::InsertMidpoints).unwrap();
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    wait(&mut app);
    let editor = app.node_editor.as_ref().unwrap();
    assert!(editor.arrangement_reference.is_none());
    for (_, model, ids) in editor.objects() {
        assert_eq!(
            ids,
            &BTreeSet::from([
                NodeId {
                    subpath: 0,
                    index: 1
                },
                NodeId {
                    subpath: 0,
                    index: 4
                }
            ])
        );
        let p = model.subpaths()[0].nodes[0].anchor;
        assert_eq!(
            model
                .node(NodeId {
                    subpath: 0,
                    index: 1
                })
                .unwrap()
                .anchor,
            p + kurbo::Vec2::new(10., 0.)
        );
        assert_eq!(
            model
                .node(NodeId {
                    subpath: 0,
                    index: 4
                })
                .unwrap()
                .anchor,
            p + kurbo::Vec2::new(10., 20.)
        );
    }
    let after = app.doc.clone();
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(after.groups, before.groups);
    assert_eq!(after.objects[2], before.objects[2]);
    for (a, b) in after.objects.iter().zip(&before.objects) {
        assert_eq!(
            (a.id, a.location, a.layer_id),
            (b.id, b.location, b.layer_id)
        );
    }
    app.node_workbench_history(false);
    assert_eq!(app.doc, before);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}

#[test]
fn selected_delete_and_split_use_one_job_and_clear_reindexed_selections() {
    for operation in [selected::Operation::Delete, selected::Operation::Split] {
        let mut app = fixture();
        selected(
            &mut app,
            if operation == selected::Operation::Delete {
                &[(0, 0), (1, 0)]
            } else {
                &[(0, 1)]
            },
        );
        let before = app.doc.clone();
        start_bulk(&mut app, operation).unwrap();
        wait(&mut app);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.node_editor.as_ref().unwrap().selection_count(), 0);
        assert_eq!(app.doc.objects[2], before.objects[2]);
        if operation == selected::Operation::Delete {
            assert!(app
                .node_editor
                .as_ref()
                .unwrap()
                .objects()
                .all(|(_, m, _)| m.subpaths()[0].nodes.len() == 3));
        } else {
            assert!(!app.node_editor.as_ref().unwrap().model.subpaths()[0].closed);
            assert_eq!(app.doc.objects[1], before.objects[1]);
        }
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
}

#[test]
fn bulk_cancel_stale_and_invalid_last_owner_never_publish_partial_results() {
    for case in 0..4 {
        let mut app = fixture();
        selected(
            &mut app,
            if case == 3 {
                &[(0, 0), (1, 0), (1, 1)]
            } else {
                &[(0, 0), (1, 0)]
            },
        );
        let before = app.doc.clone();
        start_bulk(
            &mut app,
            if case == 3 {
                selected::Operation::Delete
            } else {
                selected::Operation::InsertMidpoints
            },
        )
        .unwrap();
        if case == 0 {
            app.node_editor
                .as_mut()
                .unwrap()
                .arrangement_job
                .as_mut()
                .unwrap()
                .launch()
                .unwrap();
            app.node_workbench_escape();
        } else if case == 1 {
            app.node_editor.as_mut().unwrap().selected.clear();
        } else if case == 2 {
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
        if case == 3 {
            assert!(app.node_editor.as_ref().unwrap().error.is_some());
        }
    }
}
