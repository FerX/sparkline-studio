use super::*;

fn id(index: usize) -> NodeId {
    NodeId { subpath: 0, index }
}
fn curve_chain() -> NodeModel {
    let mut p = BezPath::new();
    p.move_to((-12., 0.));
    p.curve_to((-8., 0.), (-4., 0.), (0., 0.));
    p.curve_to((4., 0.), (8., 0.), (12., 0.));
    p.curve_to((16., 0.), (20., 0.), (24., 0.));
    NodeModel::from_path(&p).unwrap()
}

#[test]
fn conversion_to_curve_keeps_new_handles_independent_of_neighboring_curves() {
    let mut m = curve_chain();
    m.set_segment_curve(id(1), false).unwrap();
    let before = m.clone();
    m.set_segment_curve(id(1), true).unwrap();
    assert_eq!(m.node(id(1)).unwrap().kind, NodeKind::Corner);
    assert_eq!(m.node(id(2)).unwrap().kind, NodeKind::Corner);
    m.move_handle(id(1), HandleSide::Outgoing, Point::new(0., 3.))
        .unwrap();
    assert_eq!(
        m.node(id(1)).unwrap().incoming,
        before.node(id(1)).unwrap().incoming
    );
    m.move_handle(id(2), HandleSide::Incoming, Point::new(12., -3.))
        .unwrap();
    assert_eq!(
        m.node(id(2)).unwrap().outgoing,
        before.node(id(2)).unwrap().outgoing
    );
}

#[test]
fn endpoint_deletion_retracts_only_disconnected_handles_and_resets_endpoint_coupling() {
    for first in [true, false] {
        let mut m = curve_chain();
        m.set_kind(id(1), NodeKind::Symmetric).unwrap();
        m.set_kind(id(2), NodeKind::Symmetric).unwrap();
        let before = m.clone();
        m.delete_node(id(if first { 0 } else { 3 })).unwrap();
        if first {
            assert_eq!(m.node(id(0)).unwrap().incoming, None);
            assert_eq!(
                m.node(id(0)).unwrap().outgoing,
                before.node(id(1)).unwrap().outgoing
            );
            assert_eq!(m.node(id(0)).unwrap().kind, NodeKind::Corner);
            assert_eq!(m.segment(id(0)).unwrap(), before.segment(id(1)).unwrap());
        } else {
            assert_eq!(m.node(id(2)).unwrap().outgoing, None);
            assert_eq!(
                m.node(id(2)).unwrap().incoming,
                before.node(id(2)).unwrap().incoming
            );
            assert_eq!(m.node(id(2)).unwrap().kind, NodeKind::Corner);
            assert_eq!(m.segment(id(1)).unwrap(), before.segment(id(1)).unwrap());
        }
    }
}

#[test]
fn split_boundaries_are_independent_without_moving_remaining_controls() {
    for closed in [true, false] {
        let mut m = curve_chain();
        if closed {
            m.close_subpath(0).unwrap();
        }
        m.set_kind(id(1), NodeKind::Symmetric).unwrap();
        let before = m.clone();
        m.split_at(id(1)).unwrap();
        let ends = m
            .subpaths()
            .iter()
            .flat_map(|p| [p.nodes.first().unwrap(), p.nodes.last().unwrap()])
            .filter(|n| n.anchor == Point::ORIGIN)
            .collect::<Vec<_>>();
        assert_eq!(ends.len(), 2);
        for n in ends {
            assert_eq!(n.kind, NodeKind::Corner);
        }
        let before_path = before.to_path().unwrap();
        let after_path = m.to_path().unwrap();
        let before = before_path.segments().collect::<Vec<_>>();
        let after = after_path.segments().collect::<Vec<_>>();
        for seg in before {
            assert!(after.contains(&seg));
        }
    }
}

#[test]
fn repeated_line_conversion_is_an_exact_noop_including_explicit_intent() {
    let mut m = curve_chain();
    m.set_segment_curve(id(1), false).unwrap();
    m.set_coupling(id(1), NodeKind::Smooth).unwrap();
    let before = m.clone();
    m.set_segment_curve(id(1), false).unwrap();
    assert_eq!(m, before);
}

#[test]
fn conversion_rejects_nonfinite_candidate_controls_before_mutation() {
    let mut p = BezPath::new();
    p.move_to((-f64::MAX, 0.));
    p.line_to((f64::MAX, 0.));
    let mut m = NodeModel::from_path(&p).unwrap();
    let before = m.clone();
    assert_eq!(m.set_segment_curve(id(0), true), Err(NodeError::NonFinite));
    assert_eq!(m, before);
}
