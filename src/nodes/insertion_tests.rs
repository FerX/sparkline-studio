use super::*;

const FIRST: NodeId = NodeId {
    subpath: 0,
    index: 0,
};

#[test]
fn insertion_rejects_unrepresentable_endpoint_spans_without_mutation() {
    for curved in [false, true] {
        for t in [1e-18, 1. - f64::EPSILON] {
            let mut path = BezPath::new();
            path.move_to((1e16, 1e16));
            if curved {
                path.curve_to((1e16 + 2., 1e16), (1e16 + 6., 1e16), (1e16 + 8., 1e16));
            } else {
                path.line_to((1e16 + 8., 1e16));
            }
            let mut model = NodeModel::from_path(&path).unwrap();
            let before = model.clone();
            assert_eq!(
                model.insert_on_segment(FIRST, t),
                Err(NodeError::InvalidParameter),
                "curved={curved}, t={t}"
            );
            assert_eq!(model, before);
        }
    }
}

#[test]
fn insertion_shortens_symmetric_handles_without_relinking_neighbor_lengths() {
    let mut path = BezPath::new();
    path.move_to((-12., 0.));
    path.curve_to((-8., 0.), (-4., 0.), (0., 0.));
    path.curve_to((4., 0.), (8., 0.), (12., 0.));
    path.curve_to((16., 0.), (20., 0.), (24., 0.));
    let mut model = NodeModel::from_path(&path).unwrap();
    let a = NodeId { index: 1, ..FIRST };
    let b = NodeId { index: 2, ..FIRST };
    model.set_kind(a, NodeKind::Symmetric).unwrap();
    model.set_kind(b, NodeKind::Symmetric).unwrap();
    let before = model.clone();
    model.insert_on_segment(a, 0.25).unwrap();
    let shifted_b = NodeId { index: 3, ..FIRST };
    assert_eq!(model.node(a).unwrap().kind, NodeKind::Smooth);
    assert_eq!(model.node(shifted_b).unwrap().kind, NodeKind::Smooth);
    assert_eq!(
        model.node(a).unwrap().incoming,
        before.node(a).unwrap().incoming
    );
    assert_eq!(
        model.node(shifted_b).unwrap().outgoing,
        before.node(b).unwrap().outgoing
    );
    model
        .move_handle(a, HandleSide::Outgoing, Point::new(0., 3.))
        .unwrap();
    assert!(
        (model
            .node(a)
            .unwrap()
            .incoming
            .unwrap()
            .distance(Point::ORIGIN)
            - 4.)
            .abs()
            < 1e-12
    );
}

#[test]
fn insertion_accepts_tiny_representable_spans_and_nonconstant_coincident_curves() {
    let mut tiny = BezPath::new();
    tiny.move_to((0., 0.));
    tiny.line_to((1e-100, 0.));
    let mut model = NodeModel::from_path(&tiny).unwrap();
    model.insert_on_segment(FIRST, 1e-12).unwrap();
    assert!(model.node(NodeId { index: 1, ..FIRST }).unwrap().anchor.x > 0.);

    let mut looped = BezPath::new();
    looped.move_to((0., 0.));
    looped.curve_to((8., 0.), (-8., 0.), (0., 0.));
    let mut model = NodeModel::from_path(&looped).unwrap();
    model.insert_on_segment(FIRST, 0.5).unwrap();
    assert_eq!(
        model.node(NodeId { index: 1, ..FIRST }).unwrap().anchor,
        Point::ORIGIN
    );
    assert_ne!(model.node(FIRST).unwrap().outgoing.unwrap(), Point::ORIGIN);
}
