use super::*;
use crate::nodes::NodeKind;
use kurbo::{BezPath, Point};

fn selected() -> (Source, NodeId) {
    let mut path = BezPath::new();
    path.move_to((-10., 0.));
    path.curve_to((-8., 0.), (-6., 8.), (0., 0.));
    path.curve_to((3., -4.), (8., 0.), (10., 0.));
    let mut model = NodeModel::from_path(&path).unwrap();
    let id = NodeId {
        subpath: 0,
        index: 1,
    };
    model.set_kind(id, NodeKind::Corner).unwrap();
    ((71, model, BTreeSet::from([id])), id)
}
fn control(model: &NodeModel, id: NodeId, side: HandleSide) -> Point {
    let node = model.node(id).unwrap();
    match side {
        HandleSide::Incoming => node.incoming.unwrap(),
        HandleSide::Outgoing => node.outgoing.unwrap(),
    }
}

#[test]
fn cardinal_angle_inputs_put_control_exactly_on_requested_axis() {
    for side in [HandleSide::Incoming, HandleSide::Outgoing] {
        for (angle, expected) in [
            (0., Point::new(5., 0.)),
            (90., Point::new(0., -5.)),
            (180., Point::new(-5., 0.)),
            (270., Point::new(0., 5.)),
            (-90., Point::new(0., 5.)),
            (450., Point::new(0., -5.)),
        ] {
            let (input, id) = selected();
            let result = prepare(
                &[input],
                Operation::Handle {
                    side,
                    length: 5.,
                    angle,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(
                control(&result[0].1, id, side),
                expected,
                "{side:?}/{angle}"
            );
        }
    }
}

#[test]
fn canonical_full_turn_keeps_exact_model_for_both_sides_and_all_kinds() {
    for kind in [NodeKind::Corner, NodeKind::Smooth, NodeKind::Symmetric] {
        for side in [HandleSide::Incoming, HandleSide::Outgoing] {
            let (mut input, id) = selected();
            input
                .1
                .move_handle(id, HandleSide::Incoming, Point::new(0., 7.))
                .unwrap();
            input
                .1
                .move_handle(id, HandleSide::Outgoing, Point::new(0., -5.))
                .unwrap();
            input.1.set_kind(id, kind).unwrap();
            let (length, angle) = handle_polar(&input.1, id, side).unwrap();
            let before = input.clone();
            for turns in [-5., -1., 1., 5.] {
                let result = prepare(
                    std::slice::from_ref(&input),
                    Operation::Handle {
                        side,
                        length,
                        angle: angle + turns * 360.,
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert!(result.is_empty(), "{kind:?}/{side:?}/{turns}");
                assert_eq!(input, before);
            }
        }
    }
}

#[test]
fn length_only_edit_scales_original_direction_without_trig_roundtrip() {
    for side in [HandleSide::Incoming, HandleSide::Outgoing] {
        let (input, id) = selected();
        let (length, angle) = handle_polar(&input.1, id, side).unwrap();
        let old = control(&input.1, id, side);
        let opposite = match side {
            HandleSide::Incoming => HandleSide::Outgoing,
            HandleSide::Outgoing => HandleSide::Incoming,
        };
        let result = prepare(
            std::slice::from_ref(&input),
            Operation::Handle {
                side,
                length: length * 2.,
                angle,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            control(&result[0].1, id, side),
            Point::new(old.x * 2., old.y * 2.)
        );
        assert_eq!(
            control(&result[0].1, id, opposite),
            control(&input.1, id, opposite)
        );
        for index in [0, 2] {
            assert_eq!(
                result[0].1.node(NodeId { index, ..id }).unwrap(),
                input.1.node(NodeId { index, ..id }).unwrap()
            );
        }
    }
}

#[test]
fn near_cardinal_input_keeps_its_nonzero_off_axis_component() {
    let (input, id) = selected();
    let result = prepare(
        &[input],
        Operation::Handle {
            side: HandleSide::Outgoing,
            length: 5.,
            angle: 90. + 1e-10,
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let point = control(&result[0].1, id, HandleSide::Outgoing);
    assert!(point.x < 0. && point.x.abs() < 1e-10);
    assert!((point.y + 5.).abs() < 1e-12);
}

#[test]
fn cardinal_edit_preserves_smooth_opposite_length_and_kind() {
    let (mut input, id) = selected();
    input.1.set_kind(id, NodeKind::Smooth).unwrap();
    let before = input.1.clone();
    let result = prepare(
        &[input],
        Operation::Handle {
            side: HandleSide::Outgoing,
            length: 8.,
            angle: 90.,
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let node = result[0].1.node(id).unwrap();
    assert_eq!(node.outgoing, Some(Point::new(0., -8.)));
    assert_eq!(node.incoming, Some(Point::new(0., 10.)));
    assert_eq!(node.kind, NodeKind::Smooth);
    assert_eq!(node.anchor, before.node(id).unwrap().anchor);
}

#[test]
fn wrapped_same_direction_does_not_suppress_an_actual_length_change() {
    let (mut input, id) = selected();
    input
        .1
        .move_handle(id, HandleSide::Outgoing, Point::new(0., -5.))
        .unwrap();
    let result = prepare(
        &[input],
        Operation::Handle {
            side: HandleSide::Outgoing,
            length: 7.,
            angle: 450.,
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(
        control(&result[0].1, id, HandleSide::Outgoing),
        Point::new(0., -7.)
    );
}

#[test]
fn widely_separated_admitted_axis_lengths_remain_exact() {
    for (old_length, length) in [(1e100, 1e-15), (1e-15, 1e100)] {
        let (mut input, id) = selected();
        input
            .1
            .move_handle(id, HandleSide::Outgoing, Point::new(old_length, 0.))
            .unwrap();
        let result = prepare(
            &[input],
            Operation::Handle {
                side: HandleSide::Outgoing,
                length,
                angle: 0.,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            control(&result[0].1, id, HandleSide::Outgoing),
            Point::new(length, 0.)
        );
    }
}

#[test]
fn previously_rejected_nonrepresentable_control_norm_stays_atomic() {
    let (input, _) = selected();
    let before = input.clone();
    assert_eq!(
        prepare(
            std::slice::from_ref(&input),
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 1e308,
                angle: 90.
            },
            &AtomicBool::new(false),
        ),
        Err(NodeError::NonFinite)
    );
    assert_eq!(input, before);
}
