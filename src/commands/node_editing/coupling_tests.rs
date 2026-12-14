use super::*;
use crate::{
    document::{History, Op},
    nodes::{HandleSide, NodeId, NodeKind, NodeModel},
};
use kurbo::Point;

const FIRST: NodeId = NodeId {
    subpath: 0,
    index: 0,
};

#[test]
fn insertion_publishes_shortened_symmetric_intent_and_exact_document_history() {
    let (source, id, original) = published();
    let cancel = AtomicBool::new(false);
    let read = snapshot(&source, id, &cancel).unwrap();
    let proposed = edit(
        &source,
        id,
        &read.version,
        false,
        &Edit::Insert {
            start: FIRST,
            t: 0.25,
        },
        &cancel,
    )
    .unwrap();
    let model = proposed.document.objects[0].node_model(&cancel).unwrap();
    assert_eq!(model.node(FIRST).unwrap().kind, NodeKind::Smooth);
    assert_eq!(
        model.node(FIRST).unwrap().incoming,
        original.node(FIRST).unwrap().incoming
    );
    let mut history = History::default();
    history.record(source.clone(), &proposed.document);
    let mut document = proposed.document.clone();
    history.undo(&mut document);
    assert_eq!(document, source);
    history.redo(&mut document);
    assert_eq!(document, proposed.document);
    assert_eq!(document.objects[0].node_model(&cancel).unwrap(), model);
}

#[test]
fn unchanged_typed_corner_preserves_primitive_and_legacy_policy_without_history() {
    let mut source = Document::default();
    let id = source.add(
        "Unchanged primitive",
        Geometry::Rectangle,
        [0., 0.],
        [20., 20.],
    );
    source.version = 28;
    let cancel = AtomicBool::new(false);
    let read = snapshot(&source, id, &cancel).unwrap();
    let proposed = edit(
        &source,
        id,
        &read.version,
        false,
        &Edit::SetKinds {
            nodes: vec![FIRST],
            constraint: NodeKind::Corner,
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(
        proposed.document, source,
        "An unchanged node command must not convert, upgrade or attach policy"
    );
    let mut history = History::default();
    history.record(source.clone(), &proposed.document);
    assert!(history.undo.is_empty());
}

fn fixture() -> (Document, u64, NodeModel) {
    let mut doc = Document::default();
    let id = doc.add("Curve", Geometry::Rectangle, [0., 0.], [10., 10.]);
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.curve_to((3., 0.), (7., 0.), (10., 0.));
    path.line_to((10., 10.));
    path.curve_to((7., 10.), (-3., 0.), (0., 0.));
    path.close_path();
    crate::commands::replace_path(&mut doc.objects[0], path).unwrap();
    let mut model = doc.objects[0].node_model(&AtomicBool::new(false)).unwrap();
    model.set_kind(FIRST, NodeKind::Symmetric).unwrap();
    (doc, id, model)
}
fn published() -> (Document, u64, NodeModel) {
    let (doc, id, model) = fixture();
    let doc = adopt_models(&doc, &[(id, model.clone())], &AtomicBool::new(false))
        .unwrap()
        .document;
    (doc, id, model)
}

#[test]
fn coupling_only_edit_has_exact_curves_freshness_and_one_document_undo() {
    let (source, id, model) = published();
    let cancel = AtomicBool::new(false);
    let linked = snapshot(&source, id, &cancel).unwrap();
    assert_eq!(linked.model.node(FIRST).unwrap().kind, NodeKind::Symmetric);
    let edited = edit(
        &source,
        id,
        &linked.version,
        false,
        &Edit::SetKinds {
            nodes: vec![FIRST],
            constraint: NodeKind::Corner,
        },
        &cancel,
    )
    .unwrap()
    .document;
    assert_eq!(edited.objects[0].geometry, source.objects[0].geometry);
    assert_eq!(edited.objects[0].path(), source.objects[0].path());
    assert_ne!(edited, source);
    let independent = snapshot(&edited, id, &cancel).unwrap();
    assert_ne!(independent.version, linked.version);
    assert_eq!(
        independent.model.node(FIRST).unwrap().kind,
        NodeKind::Corner
    );
    assert!(edit(
        &edited,
        id,
        &linked.version,
        false,
        &Edit::SetKinds {
            nodes: vec![FIRST],
            constraint: NodeKind::Smooth
        },
        &cancel
    )
    .is_err());
    let mut history = History::default();
    history.record(source.clone(), &edited);
    assert_eq!(history.undo.len(), 1);
    let mut current = edited.clone();
    history.undo(&mut current);
    assert_eq!(current, source);
    let mut restored = current.objects[0].node_model(&cancel).unwrap();
    restored
        .move_handle(FIRST, HandleSide::Outgoing, Point::new(3., 2.))
        .unwrap();
    assert_eq!(
        restored.node(FIRST).unwrap().incoming,
        Some(Point::new(-3., -2.))
    );
    history.redo(&mut current);
    assert_eq!(current, edited);
    let mut restored = current.objects[0].node_model(&cancel).unwrap();
    restored
        .move_handle(FIRST, HandleSide::Outgoing, Point::new(3., 2.))
        .unwrap();
    assert_eq!(
        restored.node(FIRST).unwrap().incoming,
        model.node(FIRST).unwrap().incoming
    );
}

#[test]
fn coupling_survives_real_container_and_legacy_json_reopening() {
    let (source, id, _) = published();
    let cancel = AtomicBool::new(false);
    let folder = std::env::temp_dir().join(format!(
        "sparkline-node-coupling-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("source.spark");
    let receipt = crate::project_storage::save(&source, &path, None, &cancel).unwrap();
    let loaded = crate::project_storage::load(&path, &cancel).unwrap();
    assert_eq!(loaded.document, receipt.document);
    assert_eq!(
        snapshot(&loaded.document, id, &cancel)
            .unwrap()
            .model
            .node(FIRST)
            .unwrap()
            .kind,
        NodeKind::Symmetric
    );
    let legacy = Document::load_legacy_bytes(
        &serde_json::to_vec(&source).unwrap(),
        folder.join("legacy.spark"),
    )
    .unwrap();
    assert_eq!(
        legacy.objects[0]
            .node_model(&cancel)
            .unwrap()
            .node(FIRST)
            .unwrap()
            .kind,
        NodeKind::Symmetric
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn old_source_remains_corner_until_explicit_upgrade_and_save_as_is_retained() {
    let (mut source, id, model) = fixture();
    source.version = 28;
    let loaded = Document::load_legacy_bytes(
        &serde_json::to_vec(&source).unwrap(),
        std::env::temp_dir().join("coupling-old-source.spark"),
    )
    .unwrap();
    assert!(loaded.requires_save_as());
    assert_eq!(
        loaded.objects[0]
            .node_model(&AtomicBool::new(false))
            .unwrap()
            .node(FIRST)
            .unwrap()
            .kind,
        NodeKind::Corner
    );
    let result = adopt_models(&loaded, &[(id, model)], &AtomicBool::new(false))
        .unwrap()
        .document;
    assert_eq!(result.version, crate::document::CURRENT_VERSION);
    assert!(result.requires_save_as());
    assert_eq!(loaded.version, 28);
    assert!(loaded.objects[0].node_coupling.is_none());
    let mut invalid = result.clone();
    invalid.version = 28;
    assert!(invalid.validate().unwrap_err().contains("schema 29"));
    let mut future = serde_json::to_value(&result).unwrap();
    future["version"] = serde_json::json!(crate::document::CURRENT_VERSION + 1);
    assert!(Document::load_legacy_bytes(
        &serde_json::to_vec(&future).unwrap(),
        std::env::temp_dir().join("coupling-future.spark")
    )
    .is_err());
}

#[test]
fn malformed_stale_oversized_and_nonpath_policy_is_rejected_without_repair() {
    let (source, _, _) = published();
    for case in 0..6 {
        let mut broken = source.clone();
        let object = &mut broken.objects[0];
        let policy = object.node_coupling.as_mut().unwrap();
        match case {
            0 => {
                policy.contours[0].pop();
            }
            1 => policy.contours[0] = vec![NodeKind::Corner; 100_001],
            2 => policy.source_sha256 = "0".repeat(64),
            3 => policy.contours.push(vec![NodeKind::Corner; 3]),
            4 => object.geometry = Geometry::Rectangle,
            _ => {
                if let Geometry::Path { ops } = &mut object.geometry {
                    ops.swap(1, 2);
                }
            }
        }
        let before = broken.clone();
        assert!(broken.validate().is_err(), "case {case}");
        assert_eq!(broken, before);
    }
    let mut unknown = serde_json::to_value(&source).unwrap();
    unknown["objects"][0]["node_coupling"]["contours"][0][0] =
        serde_json::json!("auto_unsupported");
    assert!(serde_json::from_value::<Document>(unknown).is_err());
}

#[test]
fn successful_generic_replacement_clears_policy_failed_replacement_preserves_it() {
    let (source, _, _) = published();
    let mut object = source.objects[0].clone();
    assert!(crate::commands::replace_local_path(&mut object, BezPath::new()).is_err());
    assert_eq!(object, source.objects[0]);
    let mut path = BezPath::new();
    path.move_to((20., 0.));
    path.line_to((30., 0.));
    path.line_to((30., 10.));
    path.close_path();
    crate::commands::replace_path(&mut object, path).unwrap();
    assert!(object.node_coupling.is_none());
    let mut changed = source;
    changed.objects[0] = object;
    changed.validate().unwrap();
}

#[test]
fn placement_and_source_copy_keep_intent_without_binding_it_to_absolute_coordinates() {
    let (mut source, _, _) = published();
    let object = &mut source.objects[0];
    let policy = object.node_coupling.clone();
    object.origin = [42., -12.];
    object.size = [50., 33.];
    object.placement = crate::placement::AffinePlacement::new([1., 0.2, 0.3, 1., 10., 5.]).unwrap();
    source.validate().unwrap();
    let cloned = source.objects[0].clone();
    assert_eq!(cloned.node_coupling, policy);
    assert_eq!(
        cloned
            .node_model(&AtomicBool::new(false))
            .unwrap()
            .node(FIRST)
            .unwrap()
            .kind,
        NodeKind::Symmetric
    );
}

#[test]
fn reverse_and_changed_start_permute_durable_policy_with_the_actual_nodes() {
    let (source, id, mut model) = published();
    let original = model.clone();
    model.reverse_contour(0).unwrap();
    let reversed = adopt_models(&source, &[(id, model.clone())], &AtomicBool::new(false))
        .unwrap()
        .document;
    let mut reloaded = reversed.objects[0]
        .node_model(&AtomicBool::new(false))
        .unwrap();
    assert_eq!(reloaded.node(FIRST).unwrap().kind, NodeKind::Symmetric);
    reloaded.reverse_contour(0).unwrap();
    assert_eq!(reloaded, original);
    model
        .set_contour_start(NodeId {
            subpath: 0,
            index: 1,
        })
        .unwrap();
    let shifted = adopt_models(&reversed, &[(id, model)], &AtomicBool::new(false))
        .unwrap()
        .document;
    let restored = shifted.objects[0]
        .node_model(&AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        restored.subpaths()[0]
            .nodes
            .iter()
            .map(|n| n.kind)
            .collect::<Vec<_>>(),
        [NodeKind::Corner, NodeKind::Corner, NodeKind::Symmetric]
    );
}

#[test]
fn multi_owner_cancellation_duplicate_missing_and_empty_reject_atomically() {
    let (mut source, id, model) = published();
    let other = source.add("Peer", Geometry::Rectangle, [30., 0.], [10., 10.]);
    let peer = source.objects[1]
        .node_model(&AtomicBool::new(false))
        .unwrap();
    let before = source.clone();
    for models in [
        vec![],
        vec![(id, model.clone()), (id, peer.clone())],
        vec![(id, model.clone()), (u64::MAX, peer.clone())],
    ] {
        assert!(adopt_models(&source, &models, &AtomicBool::new(false)).is_err());
        assert_eq!(source, before);
    }
    assert!(adopt_models(
        &source,
        &[(id, model.clone()), (other, peer.clone())],
        &AtomicBool::new(true)
    )
    .is_err());
    let proposed = adopt_models(
        &source,
        &[(id, model), (other, peer)],
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        proposed.document, before,
        "Unchanged owners retain primitives and implicit policy"
    );
    assert_eq!(source, before);
}

#[test]
fn rounding_reports_retained_ordinals_and_keeps_other_node_intent() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.line_to((20., 0.));
    path.line_to((20., 20.));
    path.line_to((0., 20.));
    path.close_path();
    let mut model = NodeModel::from_path(&path).unwrap();
    model.set_kind(FIRST, NodeKind::Symmetric).unwrap();
    let input = vec![(
        model.clone(),
        std::collections::BTreeSet::from([NodeId {
            subpath: 0,
            index: 2,
        }]),
    )];
    let rounded = super::rounding::prepare(&input, 2., 1e-4, &AtomicBool::new(false)).unwrap();
    assert_eq!(rounded[0].node(FIRST).unwrap(), model.node(FIRST).unwrap());
    assert!(rounded[0].subpaths()[0].nodes.len() > model.subpaths()[0].nodes.len());
    let mut source = Document::default();
    let id = source.add("Rounded", Geometry::Rectangle, [0., 0.], [20., 20.]);
    let proposed = adopt_models(
        &source,
        &[(id, rounded[0].clone())],
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        proposed.document.objects[0]
            .node_model(&AtomicBool::new(false))
            .unwrap()
            .node(FIRST)
            .unwrap()
            .kind,
        NodeKind::Symmetric
    );
}

#[test]
fn same_node_count_does_not_authorize_reusing_intent_on_another_curve() {
    let (mut source, _, _) = published();
    if let Geometry::Path { ops } = &mut source.objects[0].geometry {
        let Op::C(a, _, _) = &mut ops[1] else {
            panic!("fixture cubic");
        };
        a[0] += 0.01;
    }
    assert!(source.validate().unwrap_err().contains("source changed"));
}

#[test]
fn cancelled_policy_application_never_changes_the_original_model() {
    let (source, _, model) = published();
    let mut target = NodeModel::from_path(&source.objects[0].path()).unwrap();
    let before = target.clone();
    let policy = source.objects[0].node_coupling.as_ref().unwrap();
    assert!(policy
        .apply(
            &source.objects[0].geometry,
            &mut target,
            &AtomicBool::new(true)
        )
        .is_err());
    assert_eq!(target, before);
    assert!(crate::nodes::coupling::Coupling::capture(
        &source.objects[0].geometry,
        &model,
        &AtomicBool::new(true)
    )
    .is_err());
}

#[test]
fn deleting_another_edge_keeps_independent_collinear_interior_handles_independent() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.line_to((20., 0.));
    path.line_to((20., 20.));
    path.line_to((0., 20.));
    path.close_path();
    let mut model = NodeModel::from_path(&path).unwrap();
    model.set_kind(FIRST, NodeKind::Symmetric).unwrap();
    model.set_kind(FIRST, NodeKind::Corner).unwrap();
    model
        .delete_segment(NodeId {
            subpath: 0,
            index: 1,
        })
        .unwrap();
    // Source0 remains interior after opening at source2: [2,3,0,1].
    assert_eq!(
        model
            .node(NodeId {
                subpath: 0,
                index: 2
            })
            .unwrap()
            .kind,
        NodeKind::Corner
    );
}

#[test]
fn split_then_close_uses_one_canonical_seam_and_can_be_persisted() {
    let (source, id, mut model) = published();
    model
        .split_at(NodeId {
            subpath: 0,
            index: 1,
        })
        .unwrap();
    let opened = adopt_models(&source, &[(id, model.clone())], &AtomicBool::new(false))
        .unwrap()
        .document;
    model.close_subpath(0).unwrap();
    let closed = adopt_models(&opened, &[(id, model)], &AtomicBool::new(false))
        .expect("Closing coincident endpoints must produce persistable canonical node intent")
        .document;
    assert_eq!(
        closed.objects[0]
            .node_model(&AtomicBool::new(false))
            .unwrap()
            .subpaths()[0]
            .nodes
            .len(),
        3
    );
}

#[test]
fn shared_seam_close_rejects_two_remaining_anchors_without_mutation() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.line_to((10., 0.));
    path.line_to((0., 0.));
    let mut model = NodeModel::from_path(&path).unwrap();
    let before = model.clone();
    assert!(model.close_subpath(0).is_err());
    assert_eq!(model, before);
}

#[test]
fn binding_binary_encoding_matches_an_independent_all_operation_oracle() {
    let geometry = Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::L([1., 0.]),
            Op::Q([0.8, 0.4], [0.5, 1.]),
            Op::C([0.1, 1.], [-0.1, 0.2], [0., 0.]),
            Op::Z,
        ],
    };
    let model = NodeModel::from_path(&geometry.path([0., 0.], [1., 1.])).unwrap();
    let policy =
        crate::nodes::coupling::Coupling::capture(&geometry, &model, &AtomicBool::new(false))
            .unwrap();
    // Independent Python hashlib + struct.pack('<dd') oracle, including op tags.
    assert_eq!(
        policy.source_sha256,
        "e4827ab78631f6986c8523a5e6da3fd33cf505238060f567f82510f799a01e22"
    );
    let geometry = Geometry::Path {
        ops: (0..5000)
            .map(|i| {
                let p = [i as f64, (i % 2) as f64];
                if i == 0 {
                    Op::M(p)
                } else {
                    Op::L(p)
                }
            })
            .collect(),
    };
    let model = NodeModel::from_path(&geometry.path([0., 0.], [1., 1.])).unwrap();
    let policy =
        crate::nodes::coupling::Coupling::capture(&geometry, &model, &AtomicBool::new(false))
            .unwrap();
    assert_eq!(
        policy.source_sha256,
        "fe45424cb2c87a77bd965230f8e43b93d4b577084290aec061eff0ca94244613"
    );
}
