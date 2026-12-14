//! Exact source-frame node coordinates and counterclockwise handle polar values.
use crate::nodes::{HandleSide, NodeError, NodeId, NodeModel};
use kurbo::Point;
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    Position {
        x: Option<f64>,
        y: Option<f64>,
    },
    Offset {
        dx: f64,
        dy: f64,
    },
    Handle {
        side: HandleSide,
        length: f64,
        angle: f64,
    },
}
pub use super::SelectedSource as Source;

#[cfg(test)]
mod polar_tests;

/// Read source anchors, never tessellation or normalized object coordinates.
pub fn reference(sources: &[Source]) -> Result<Point, NodeError> {
    let mut min = Point::new(f64::INFINITY, f64::INFINITY);
    let mut max = Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut count = 0;
    let mut first = Point::ZERO;
    for (_, model, ids) in sources {
        for id in ids {
            let p = model.node(*id)?.anchor;
            if !p.is_finite() {
                return Err(NodeError::NonFinite);
            }
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
            if count == 0 {
                first = p;
            }
            count += 1;
            if count > 100_000 {
                return Err(NodeError::TooComplex);
            }
        }
    }
    if count == 0 {
        return Err(NodeError::InsufficientNodes);
    }
    if count == 1 {
        return Ok(first);
    }
    Ok(Point::new(
        min.x * 0.5 + max.x * 0.5,
        min.y * 0.5 + max.y * 0.5,
    ))
}

/// UI polar degrees are CCW from +X; source coordinates have +Y downwards.
pub fn handle_polar(
    model: &NodeModel,
    id: NodeId,
    side: HandleSide,
) -> Result<(f64, f64), NodeError> {
    let node = model.node(id)?;
    let point = match side {
        HandleSide::Incoming => node.incoming,
        HandleSide::Outgoing => node.outgoing,
    }
    .ok_or(NodeError::InvalidParameter)?;
    let v = point - node.anchor;
    let length = v.hypot();
    if !length.is_finite() || length <= f64::EPSILON {
        return Err(NodeError::InvalidParameter);
    }
    Ok((length, (-v.y).atan2(v.x).to_degrees()))
}

fn same_direction(first: f64, second: f64) -> bool {
    first == second || first.rem_euclid(360.) == second.rem_euclid(360.)
}

/// Source +Y points down. Exact cardinal inputs must not acquire trig residue.
fn source_direction(angle: f64) -> kurbo::Vec2 {
    match angle.rem_euclid(360.) {
        0. => kurbo::Vec2::new(1., 0.),
        90. => kurbo::Vec2::new(0., -1.),
        180. => kurbo::Vec2::new(-1., 0.),
        270. => kurbo::Vec2::new(0., 1.),
        degrees => {
            let (sin, cos) = degrees.to_radians().sin_cos();
            kurbo::Vec2::new(cos, -sin)
        }
    }
}

/// Retain the original direction and preserve exactly axis-aligned source vectors.
fn resized_vector(vector: kurbo::Vec2, old_length: f64, length: f64) -> kurbo::Vec2 {
    if vector.x == 0. {
        kurbo::Vec2::new(0., length.copysign(vector.y))
    } else if vector.y == 0. {
        kurbo::Vec2::new(length.copysign(vector.x), 0.)
    } else {
        vector * (length / old_length)
    }
}

/// Preserve input models on every error; only changed owners are returned.
pub fn prepare(
    sources: &[Source],
    operation: Operation,
    cancel: &AtomicBool,
) -> Result<Vec<(u64, NodeModel)>, NodeError> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err(NodeError::Cancelled)
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let mut owners = BTreeSet::new();
    let mut total = 0usize;
    for (owner, model, _) in sources {
        checkpoint()?;
        if !owners.insert(*owner) {
            return Err(NodeError::InvalidParameter);
        }
        total += model
            .subpaths()
            .iter()
            .map(|p| p.nodes.len())
            .sum::<usize>();
        if total > 100_000 {
            return Err(NodeError::TooComplex);
        }
    }
    let center = reference(sources)?;
    let single = sources.iter().map(|(_, _, ids)| ids.len()).sum::<usize>() == 1;
    checkpoint()?;
    let delta = match operation {
        Operation::Position { x, y } => kurbo::Vec2::new(
            x.map_or(0., |x| x - center.x),
            y.map_or(0., |y| y - center.y),
        ),
        Operation::Offset { dx, dy } => kurbo::Vec2::new(dx, dy),
        Operation::Handle { length, angle, .. } => {
            if sources.iter().map(|(_, _, ids)| ids.len()).sum::<usize>() != 1
                || !length.is_finite()
                || length <= f64::EPSILON
                || !angle.is_finite()
            {
                return Err(NodeError::InvalidParameter);
            }
            kurbo::Vec2::ZERO
        }
    };
    if !delta.is_finite() {
        return Err(NodeError::NonFinite);
    }
    let mut output = Vec::new();
    for (owner, before, ids) in sources {
        checkpoint()?;
        if ids.is_empty() {
            continue;
        }
        let mut model = before.clone();
        for (index, id) in ids.iter().enumerate() {
            if index % 256 == 0 {
                checkpoint()?;
            }
            let node = before.node(*id)?;
            match operation {
                Operation::Handle {
                    side,
                    length,
                    angle,
                } => {
                    // Require an existing handle and preserve exact no-op source coordinates.
                    let old = handle_polar(before, *id, side)?;
                    let unchanged_direction = same_direction(old.1, angle);
                    if old.0 != length || !unchanged_direction {
                        let vector = if unchanged_direction {
                            let point = match side {
                                HandleSide::Incoming => node.incoming,
                                HandleSide::Outgoing => node.outgoing,
                            }
                            .ok_or(NodeError::InvalidParameter)?;
                            resized_vector(point - node.anchor, old.0, length)
                        } else {
                            source_direction(angle) * length
                        };
                        model.move_handle(*id, side, node.anchor + vector)?;
                    }
                }
                _ => {
                    let target = if let Operation::Position { x, y } = operation {
                        if single {
                            Point::new(x.unwrap_or(node.anchor.x), y.unwrap_or(node.anchor.y))
                        } else {
                            node.anchor + delta
                        }
                    } else {
                        node.anchor + delta
                    };
                    if target != node.anchor {
                        model.move_anchor(*id, target)?;
                    }
                }
            }
        }
        // Validate translated handles too: finite anchors alone do not prove a finite path.
        model.to_path()?;
        if model != *before {
            output.push((*owner, model));
        }
    }
    checkpoint()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(owner: u64, offset: f64) -> Source {
        let mut p = kurbo::BezPath::new();
        p.move_to((offset, 0.));
        p.curve_to((offset + 3., -4.), (offset + 7., 4.), (offset + 10., 0.));
        (
            owner,
            NodeModel::from_path(&p).unwrap(),
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0,
            }]),
        )
    }
    #[test]
    fn single_absolute_coordinate_is_assigned_directly_without_delta_cancellation() {
        let input = vec![source(1, 1e20)];
        let result = prepare(
            &input,
            Operation::Position {
                x: Some(123.456789012345),
                y: None,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            result[0]
                .1
                .node(NodeId {
                    subpath: 0,
                    index: 0
                })
                .unwrap()
                .anchor
                .x,
            123.456789012345
        );
        let mut tiny = source(1, 0.);
        tiny.1
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(f64::from_bits(1), 0.),
            )
            .unwrap();
        assert_eq!(reference(&[tiny]).unwrap().x, f64::from_bits(1));
    }
    #[test]
    fn position_moves_envelope_center_and_preserves_spacing_and_handles_across_owners() {
        let input = vec![source(1, 10.), source(2, 60.)];
        let result = prepare(
            &input,
            Operation::Position {
                x: Some(100.),
                y: None,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        for (index, (_, model)) in result.iter().enumerate() {
            let id = NodeId {
                subpath: 0,
                index: 0,
            };
            let a = input[index].1.node(id).unwrap();
            let b = model.node(id).unwrap();
            assert_eq!(b.anchor, Point::new(a.anchor.x + 65., a.anchor.y));
            assert_eq!(
                b.outgoing.unwrap() - b.anchor,
                a.outgoing.unwrap() - a.anchor
            );
            assert_eq!(
                model.node(NodeId { index: 1, ..id }).unwrap(),
                input[index].1.node(NodeId { index: 1, ..id }).unwrap()
            );
        }
    }
    #[test]
    fn offset_changes_only_selected_nodes_with_full_fractional_precision() {
        let input = vec![source(1, 0.)];
        let dx = 0.123456789012345;
        let result = prepare(
            &input,
            Operation::Offset { dx, dy: -2.75 },
            &AtomicBool::new(false),
        )
        .unwrap();
        let n = result[0]
            .1
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap();
        assert_eq!(n.anchor, Point::new(dx, -2.75));
        assert_eq!(n.outgoing, Some(Point::new(3. + dx, -6.75)));
    }
    #[test]
    fn polar_boundary_has_ccw_angles_without_a_phantom_open_endpoint_control() {
        let mut s = source(1, 0.);
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        assert!((handle_polar(&s.1, id, HandleSide::Outgoing).unwrap().0 - 5.).abs() < 1e-12);
        s.1.set_kind(id, crate::nodes::NodeKind::Symmetric).unwrap();
        let result = prepare(
            &[s],
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 8.,
                angle: 90.,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let n = result[0].1.node(id).unwrap();
        assert!(n.outgoing.unwrap().distance(Point::new(0., -8.)) < 1e-12);
        assert!(n.incoming.is_none());
    }
    #[test]
    fn no_op_preserves_exact_model_and_missing_handles_never_appear() {
        let input = vec![source(1, 0.)];
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        let (length, angle) = handle_polar(&input[0].1, id, HandleSide::Outgoing).unwrap();
        assert!(prepare(
            &input,
            Operation::Handle {
                side: HandleSide::Outgoing,
                length,
                angle
            },
            &AtomicBool::new(false)
        )
        .unwrap()
        .is_empty());
        assert!(prepare(
            &input,
            Operation::Position {
                x: None,
                y: Some(0.)
            },
            &AtomicBool::new(false)
        )
        .unwrap()
        .is_empty());
        assert!(prepare(
            &input,
            Operation::Handle {
                side: HandleSide::Incoming,
                length: 5.,
                angle: 0.
            },
            &AtomicBool::new(false)
        )
        .is_err());
    }
    #[test]
    fn invalid_last_target_duplicate_owner_and_cancel_do_not_mutate_inputs() {
        let mut input = vec![source(1, 0.), source(2, 20.)];
        let before = input.clone();
        input[1].2.insert(NodeId {
            subpath: 0,
            index: 999,
        });
        assert!(prepare(
            &input,
            Operation::Offset { dx: 5., dy: 3. },
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(input[0], before[0]);
        assert_eq!(
            prepare(
                &before,
                Operation::Offset { dx: 5., dy: 3. },
                &AtomicBool::new(true)
            ),
            Err(NodeError::Cancelled)
        );
        input = vec![source(1, 0.), source(1, 20.)];
        assert!(prepare(
            &input,
            Operation::Offset { dx: 5., dy: 3. },
            &AtomicBool::new(false)
        )
        .is_err());
    }
    #[test]
    fn nonfinite_overflow_and_ambiguous_handle_selection_are_rejected() {
        let input = vec![source(1, 0.)];
        for op in [
            Operation::Position {
                x: Some(f64::NAN),
                y: None,
            },
            Operation::Offset {
                dx: f64::INFINITY,
                dy: 0.,
            },
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 0.,
                angle: 0.,
            },
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 1.,
                angle: f64::NAN,
            },
        ] {
            assert!(prepare(&input, op, &AtomicBool::new(false)).is_err());
        }
        assert!(prepare(
            &[source(1, 0.), source(2, 20.)],
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 1.,
                angle: 0.
            },
            &AtomicBool::new(false)
        )
        .is_err());
        let extreme = vec![source(1, f64::MAX)];
        assert!(prepare(
            &extreme,
            Operation::Offset {
                dx: f64::MAX,
                dy: 0.
            },
            &AtomicBool::new(false)
        )
        .is_err());
    }
}
