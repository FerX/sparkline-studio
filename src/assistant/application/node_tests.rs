use super::*;
use crate::{commands::node_editing, document::Geometry, nodes::NodeId};

#[test]
fn node_adapter_rejects_stale_compound_edits_and_roundtrips_typed_wire() {
    let mut source = Document::default();
    let id = source.add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 40.]);
    let original = source.clone();
    let cancel = AtomicBool::new(false);
    let step = ApplicationStep::EditNodes {
        object: EntityRef::Id(id),
        node_version: node_editing::snapshot(&source, id, &cancel)
            .unwrap()
            .version,
        convert_to_contours: false,
        edit: node_editing::Edit::MoveAnchors {
            nodes: vec![NodeId {
                subpath: 0,
                index: 0,
            }],
            delta_mm: [4., 0.],
        },
    };
    let wire = serde_json::to_value(&step).unwrap();
    assert_eq!(
        serde_json::from_value::<ApplicationStep>(wire).unwrap(),
        step
    );
    assert!(!step.requires_review());
    assert!(!step.allows_artwork_removal());
    let result = prepare(&source, std::slice::from_ref(&step), &cancel, None).unwrap();
    assert_eq!(result.selection, Some(vec![id]));
    assert_ne!(result.document, source);
    assert!(prepare(&source, &[step.clone(), step], &cancel, None).is_err());
    assert_eq!(source, original);
}

#[test]
fn node_handle_constraint_wire_and_schema_agree() {
    let action = node_editing::Edit::MoveHandle {
        node: NodeId {
            subpath: 0,
            index: 1,
        },
        side: crate::nodes::HandleSide::Incoming,
        position_mm: [3., 4.],
        constraint: crate::nodes::NodeKind::Smooth,
    };
    let wire = serde_json::to_value(&action).unwrap();
    assert_eq!(wire["kind"], "move_handle");
    assert_eq!(wire["constraint"], "smooth");
    assert_eq!(
        serde_json::from_value::<node_editing::Edit>(wire).unwrap(),
        action
    );
    let schema = schema::node_edit_schema();
    assert!(schema["anyOf"][1]["properties"].get("constraint").is_some());
}

#[test]
fn node_topology_edits_preserve_owner_identity_and_exact_history() {
    let cancel = AtomicBool::new(false);
    let mut source = Document::default();
    let id = source.add("Polygon", Geometry::Rectangle, [10., 20.], [30., 40.]);
    let original = source.clone();
    let node = |index| NodeId { subpath: 0, index };
    let apply = |document: &Document, edit| {
        let version = node_editing::snapshot(document, id, &cancel)
            .unwrap()
            .version;
        prepare(
            document,
            &[ApplicationStep::EditNodes {
                object: EntityRef::Id(id),
                node_version: version,
                convert_to_contours: false,
                edit,
            }],
            &cancel,
            None,
        )
        .unwrap()
        .document
    };
    let inserted = apply(
        &source,
        node_editing::Edit::Insert {
            start: node(0),
            t: 0.5,
        },
    );
    let model = node_editing::snapshot(&inserted, id, &cancel)
        .unwrap()
        .model;
    assert_eq!(model.subpaths()[0].nodes.len(), 5);
    assert_eq!(
        model.node(node(1)).unwrap().anchor,
        kurbo::Point::new(25., 20.)
    );
    let deleted = apply(
        &inserted,
        node_editing::Edit::Delete {
            nodes: vec![node(1)],
        },
    );
    assert_eq!(
        node_editing::snapshot(&deleted, id, &cancel)
            .unwrap()
            .model
            .subpaths()[0]
            .nodes
            .len(),
        4
    );
    let opened = apply(&deleted, node_editing::Edit::Split { node: node(0) });
    assert!(
        !node_editing::snapshot(&opened, id, &cancel)
            .unwrap()
            .model
            .subpaths()[0]
            .closed
    );
    let closed = apply(&opened, node_editing::Edit::Close { subpath: 0 });
    assert!(
        node_editing::snapshot(&closed, id, &cancel)
            .unwrap()
            .model
            .subpaths()[0]
            .closed
    );
    assert_eq!(closed.objects[0].id, id);
    assert_eq!(closed.objects[0].name, "Polygon");
    assert_eq!(closed.objects[0].location, original.objects[0].location);
    let mut history = crate::document::History::default();
    history.record(original.clone(), &closed);
    source = closed.clone();
    history.undo(&mut source);
    assert_eq!(source, original);
    history.redo(&mut source);
    assert_eq!(source, closed);
}

#[test]
fn node_handle_symmetric_constraint_changes_only_selected_source_handles() {
    use crate::document::Op;
    let mut source = Document::default();
    let id = source.add(
        "Curve",
        Geometry::Path {
            ops: vec![
                Op::M([0., 0.]),
                Op::C([0.2, 0.], [0.3, 0.5], [0.5, 0.5]),
                Op::C([0.7, 0.5], [0.8, 1.], [1., 1.]),
            ],
        },
        [0., 0.],
        [100., 100.],
    );
    let cancel = AtomicBool::new(false);
    let node = NodeId {
        subpath: 0,
        index: 1,
    };
    let version = node_editing::snapshot(&source, id, &cancel)
        .unwrap()
        .version;
    let result = prepare(
        &source,
        &[ApplicationStep::EditNodes {
            object: EntityRef::Id(id),
            node_version: version,
            convert_to_contours: false,
            edit: node_editing::Edit::MoveHandle {
                node,
                side: crate::nodes::HandleSide::Outgoing,
                position_mm: [60., 70.],
                constraint: crate::nodes::NodeKind::Symmetric,
            },
        }],
        &cancel,
        None,
    )
    .unwrap();
    let model = node_editing::snapshot(&result.document, id, &cancel)
        .unwrap()
        .model;
    let edited = model.node(node).unwrap();
    assert!(edited.anchor.distance(kurbo::Point::new(50., 50.)) < 1e-10);
    assert!(
        edited
            .outgoing
            .unwrap()
            .distance(kurbo::Point::new(60., 70.))
            < 1e-10
    );
    assert!(
        edited
            .incoming
            .unwrap()
            .distance(kurbo::Point::new(40., 30.))
            < 1e-10
    );
    assert_eq!(result.document.objects[0].id, id);
    assert_eq!(source.objects[0].path().elements().len(), 3);
}

#[test]
fn node_linked_output_requires_unlink_and_fresh_read() {
    let mut source = Document::default();
    let id = source.add("Source", Geometry::Rectangle, [10., 20.], [30., 40.]);
    let cancel = AtomicBool::new(false);
    let linked = crate::commands::copies::create(
        &source,
        &[id],
        &crate::commands::copies::CopySpec::Clone,
        None,
        &crate::commands::copies::CopyDestination {
            name: "Clone".into(),
            offset_mm: [50., 0.],
        },
        &cancel,
    )
    .unwrap()
    .document;
    let output = linked.linked_artwork[0].output_id;
    let snapshot = node_editing::snapshot(&linked, output, &cancel).unwrap();
    assert!(snapshot.requires_unlink);
    let step = ApplicationStep::EditNodes {
        object: EntityRef::Id(output),
        node_version: snapshot.version,
        convert_to_contours: false,
        edit: node_editing::Edit::MoveAnchors {
            nodes: vec![NodeId {
                subpath: 0,
                index: 0,
            }],
            delta_mm: [4., 0.],
        },
    };
    assert!(prepare(&linked, std::slice::from_ref(&step), &cancel, None).is_err());
    assert!(prepare(
        &linked,
        &[
            ApplicationStep::UnlinkCopies {
                objects: vec![EntityRef::Id(output)]
            },
            step.clone()
        ],
        &cancel,
        None
    )
    .is_err());
    let unlinked = prepare(
        &linked,
        &[ApplicationStep::UnlinkCopies {
            objects: vec![EntityRef::Id(output)],
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let mut fresh = step;
    if let ApplicationStep::EditNodes { node_version, .. } = &mut fresh {
        *node_version = node_editing::snapshot(&unlinked, output, &cancel)
            .unwrap()
            .version;
    }
    assert!(prepare(&unlinked, &[fresh], &cancel, None).is_ok());
    assert_eq!(linked.linked_artwork.len(), 1);
}

#[test]
fn node_join_connects_open_subpaths_without_deleting_artwork() {
    use crate::document::Op;
    let mut source = Document::default();
    let id = source.add(
        "Two lines",
        Geometry::Path {
            ops: vec![
                Op::M([0., 0.]),
                Op::L([0.4, 0.]),
                Op::M([0.6, 1.]),
                Op::L([1., 1.]),
            ],
        },
        [0., 0.],
        [100., 100.],
    );
    let cancel = AtomicBool::new(false);
    let step = ApplicationStep::EditNodes {
        object: EntityRef::Id(id),
        node_version: node_editing::snapshot(&source, id, &cancel)
            .unwrap()
            .version,
        convert_to_contours: false,
        edit: node_editing::Edit::Join {
            first: NodeId {
                subpath: 0,
                index: 1,
            },
            second: NodeId {
                subpath: 1,
                index: 0,
            },
        },
    };
    let result = prepare(&source, std::slice::from_ref(&step), &cancel, None).unwrap();
    assert!(!step.allows_artwork_removal());
    let model = node_editing::snapshot(&result.document, id, &cancel)
        .unwrap()
        .model;
    assert_eq!(model.subpaths().len(), 1);
    assert_eq!(model.subpaths()[0].nodes.len(), 4);
    assert_eq!(result.document.objects.len(), 1);
    let mut conversion = step;
    if let ApplicationStep::EditNodes {
        convert_to_contours,
        ..
    } = &mut conversion
    {
        *convert_to_contours = true;
    }
    assert!(conversion.requires_review());
}
