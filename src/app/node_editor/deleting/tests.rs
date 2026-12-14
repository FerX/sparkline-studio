use super::*;
use kurbo::{BezPath, ParamCurve};

fn fixture(closed: bool) -> NodeModel {
    let mut p = BezPath::new();
    p.move_to((0., 0.));
    p.curve_to((2., -3.), (8., -2.), (10., 0.));
    p.curve_to((12., 3.), (8., 8.), (10., 10.));
    p.line_to((0., 10.));
    if closed {
        p.close_path();
    }
    p.move_to((30., 30.));
    p.line_to((35., 30.));
    p.line_to((35., 35.));
    p.close_path();
    NodeModel::from_path(&p).unwrap()
}
fn id(index: usize) -> NodeId {
    NodeId { subpath: 0, index }
}
#[test]
fn every_closed_seam_and_interior_proposal_matches_existing_deletion_and_peer_contour() {
    let source = fixture(true);
    let original = source.clone();
    for index in 0..4 {
        let preview = prepare(&source, Target::Anchor(id(index)), &AtomicBool::new(false)).unwrap();
        let mut executed = source.clone();
        executed.delete_node(id(index)).unwrap();
        assert_eq!(preview.model, executed);
        assert_eq!(preview.model.subpaths()[1], source.subpaths()[1]);
        assert_eq!(preview.removed.len(), 2);
        let previous = (index + 3) % 4;
        let next = (index + 1) % 4;
        let replacement = preview.replacement.unwrap();
        assert_eq!(
            replacement.eval(0.),
            source.subpaths()[0].nodes[previous].anchor
        );
        assert_eq!(
            replacement.eval(1.),
            source.subpaths()[0].nodes[next].anchor
        );
        assert_eq!(preview.removed[0], source.segment(id(previous)).unwrap());
        assert_eq!(preview.removed[1], source.segment(id(index)).unwrap());
    }
    assert_eq!(source, original);
}
#[test]
fn open_endpoints_have_no_invented_reconnection_and_interiors_keep_exact_cubic_controls() {
    let source = fixture(false);
    for index in 0..4 {
        let p = prepare(&source, Target::Anchor(id(index)), &AtomicBool::new(false)).unwrap();
        if index == 0 || index == 3 {
            assert_eq!(p.removed.len(), 1);
            assert!(p.replacement.is_none());
        } else {
            assert_eq!(p.removed.len(), 2);
            assert_eq!(p.replacement, Some(p.model.segment(id(index - 1)).unwrap()));
        }
        let mut expected = source.clone();
        expected.delete_node(id(index)).unwrap();
        assert_eq!(p.model, expected);
    }
}
#[test]
fn source_edge_removal_opens_or_splits_without_reconnection() {
    for closed in [false, true] {
        let source = fixture(closed);
        for index in 0..if closed { 4 } else { 3 } {
            let p = prepare(&source, Target::Segment(id(index)), &AtomicBool::new(false)).unwrap();
            assert_eq!(p.removed, [source.segment(id(index)).unwrap()]);
            assert!(p.replacement.is_none());
            let mut expected = source.clone();
            expected.delete_segment(id(index)).unwrap();
            assert_eq!(p.model, expected);
        }
    }
}
#[test]
fn invalid_cardinality_ids_and_cancellation_return_no_proposal_or_source_change() {
    let source = fixture(true);
    let original = source.clone();
    let cancel = AtomicBool::new(true);
    assert!(matches!(
        prepare(&source, Target::Anchor(id(0)), &cancel),
        Err(NodeError::Cancelled)
    ));
    assert!(matches!(
        prepare(&source, Target::Anchor(id(99)), &AtomicBool::new(false)),
        Err(NodeError::InvalidNode)
    ));
    assert!(matches!(
        prepare(
            &source,
            Target::Anchor(NodeId {
                subpath: 1,
                index: 0
            }),
            &AtomicBool::new(false)
        ),
        Err(NodeError::InsufficientNodes)
    ));
    let mut p = BezPath::new();
    p.move_to((0., 0.));
    p.line_to((10., 0.));
    let two = NodeModel::from_path(&p).unwrap();
    assert!(matches!(
        prepare(&two, Target::Anchor(id(0)), &AtomicBool::new(false)),
        Err(NodeError::InsufficientNodes)
    ));
    assert!(matches!(
        prepare(&two, Target::Segment(id(0)), &AtomicBool::new(false)),
        Err(NodeError::EmptyPath)
    ));
    assert_eq!(source, original);
}

#[test]
fn replacement_curve_uses_original_surviving_controls_without_fitting() {
    let source = fixture(true);
    let p = prepare(&source, Target::Anchor(id(1)), &AtomicBool::new(false)).unwrap();
    let expected = kurbo::CubicBez::new((0., 0.), (2., -3.), (8., 8.), (10., 10.));
    assert_eq!(p.replacement, Some(kurbo::PathSeg::Cubic(expected)));
    assert_eq!(
        p.removed[0],
        kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
            (0., 0.),
            (2., -3.),
            (8., -2.),
            (10., 0.)
        ))
    );
    let seam = prepare(&source, Target::Anchor(id(0)), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        seam.replacement,
        Some(kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
            (0., 10.),
            (0., 10.),
            (8., -2.),
            (10., 0.)
        )))
    );
}

#[test]
fn negative_winding_hole_stays_exact_when_outer_corner_is_previewed() {
    use kurbo::Shape;
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.line_to((20., 0.));
    path.line_to((20., 20.));
    path.line_to((0., 20.));
    path.close_path();
    path.move_to((5., 5.));
    path.line_to((5., 10.));
    path.line_to((10., 10.));
    path.line_to((10., 5.));
    path.close_path();
    let source = NodeModel::from_path(&path).unwrap();
    let hole = source.contour_path(1).unwrap();
    assert_eq!(hole.area(), -25.);
    let result = prepare(&source, Target::Anchor(id(0)), &AtomicBool::new(false)).unwrap();
    assert_eq!(result.model.contour_path(1).unwrap(), hole);
    assert_eq!(result.model.subpaths()[1], source.subpaths()[1]);
}
