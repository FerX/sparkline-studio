use super::*;
use kurbo::{BezPath, Point};

fn middle() -> (NodeModel, NodeId) {
    let mut path = BezPath::new();
    path.move_to((-10., 0.));
    path.curve_to((-5., 0.), (1e308, 0.), (0., 0.));
    path.curve_to((1.5e308, 0.), (5., 0.), (10., 0.));
    (
        NodeModel::from_path(&path).unwrap(),
        NodeId {
            subpath: 0,
            index: 1,
        },
    )
}

#[test]
fn overflowing_second_control_refuses_without_partial_node_mutation() {
    let (mut model, id) = middle();
    let before = model.clone();
    assert_eq!(
        model.move_anchor(id, Point::new(5e307, 0.)),
        Err(NodeError::NonFinite)
    );
    assert_eq!(model, before);
    assert!(model.to_path().is_ok());
}

#[test]
fn nonrepresentable_delta_is_rejected_even_for_a_line_anchor() {
    let mut path = BezPath::new();
    path.move_to((-1e308, 0.));
    path.line_to((-1e308, 10.));
    let mut model = NodeModel::from_path(&path).unwrap();
    let before = model.clone();
    assert_eq!(
        model.move_anchor(
            NodeId {
                subpath: 0,
                index: 0
            },
            Point::new(1e308, 0.)
        ),
        Err(NodeError::NonFinite)
    );
    assert_eq!(model, before);
}

#[test]
fn unchanged_anchor_preserves_control_source_bits() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.curve_to((-0.0, 5.), (10., 5.), (10., 0.));
    let mut model = NodeModel::from_path(&path).unwrap();
    let id = NodeId {
        subpath: 0,
        index: 0,
    };
    let before = model.node(id).unwrap().outgoing.unwrap().x.to_bits();
    assert_eq!(before, (-0.0_f64).to_bits());
    model.move_anchor(id, Point::ZERO).unwrap();
    assert_eq!(
        model.node(id).unwrap().outgoing.unwrap().x.to_bits(),
        before
    );
}

#[test]
fn finite_translation_keeps_control_vectors_kind_and_other_nodes() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.curve_to((1., 0.), (3., 4.), (5., 4.));
    path.curve_to((7., 4.), (9., 0.), (10., 0.));
    let mut model = NodeModel::from_path(&path).unwrap();
    let id = NodeId {
        subpath: 0,
        index: 1,
    };
    model.set_kind(id, NodeKind::Symmetric).unwrap();
    let before = model.clone();
    let old = before.node(id).unwrap();
    model.move_anchor(id, Point::new(6.5, 3.5)).unwrap();
    let new = model.node(id).unwrap();
    assert_eq!(new.kind, old.kind);
    assert_eq!(
        new.incoming.unwrap() - new.anchor,
        old.incoming.unwrap() - old.anchor
    );
    assert_eq!(
        new.outgoing.unwrap() - new.anchor,
        old.outgoing.unwrap() - old.anchor
    );
    for index in [0, 2] {
        let other = NodeId { index, ..id };
        assert_eq!(model.node(other).unwrap(), before.node(other).unwrap());
    }
    model.move_anchor(id, old.anchor).unwrap();
    assert_eq!(model, before);
}

#[test]
fn invalid_numeric_target_preserves_whole_model() {
    for x in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        let (mut model, id) = middle();
        let before = model.clone();
        assert_eq!(
            model.move_anchor(id, Point::new(x, 1.)),
            Err(NodeError::NonFinite)
        );
        assert_eq!(model, before);
    }
}
