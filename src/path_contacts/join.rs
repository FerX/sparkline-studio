//! Certify an exact adjacent join when subdivided boxes only meet near it.

use super::{controls_before_end, projection::lower_projection, Budget, PathValidationError};
use kurbo::{ParamCurve, PathSeg, Vec2};
use std::sync::atomic::AtomicBool;

pub(super) fn certify(
    first: PathSeg,
    second: PathSeg,
    candidates: &[(f64, f64)],
    tolerance: f64,
    cancel: &AtomicBool,
    budget: &mut Budget,
) -> Result<bool, PathValidationError> {
    if candidates.is_empty() {
        return Ok(false);
    }
    let (incoming, outgoing) = if first.end() == second.start() {
        (first, second)
    } else if second.end() == first.start() {
        (second, first)
    } else {
        return Ok(false);
    };
    let join = incoming.end();
    // Check both original curves before coalescing drops any parameter pairs.
    // The padded terminal boxes can report several nearby points at the join.
    let radius = 4.0 * tolerance;
    for &(first_t, second_t) in candidates {
        budget.step(cancel)?;
        let both_near = first.eval(first_t).distance(join) <= radius
            && second.eval(second_t).distance(join) <= radius;
        if !both_near {
            return Ok(false);
        }
    }
    let reverse_outgoing = outgoing.reverse();
    let normals = [
        Vec2::new(1.0, 0.0),
        Vec2::new(0.0, 1.0),
        join - controls_before_end(incoming)[2],
        controls_before_end(reverse_outgoing)[2] - join,
    ];
    let outward = outgoing.end() - join;
    for mut normal in normals {
        budget.step(cancel)?;
        if !normal.is_finite() || normal == Vec2::ZERO {
            continue;
        }
        if outward.dot(normal) < 0.0 {
            normal = -normal;
        }
        if positive_projection(incoming.reverse(), -normal) && positive_projection(outgoing, normal)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn positive_projection(segment: PathSeg, normal: Vec2) -> bool {
    let origin = segment.start();
    let project = |point| lower_projection(point, origin, normal);
    let end = project(segment.end());
    if !end.is_finite() || end <= 0.0 {
        return false;
    }
    match segment {
        PathSeg::Line(_) => true,
        PathSeg::Quad(quad) => {
            let control = project(quad.p1);
            control.is_finite() && control >= 0.0
        }
        PathSeg::Cubic(cubic) => positive_cubic(project(cubic.p1), project(cubic.p2), end),
    }
}

fn positive_cubic(first: f64, second: f64, end: f64) -> bool {
    if !first.is_finite() || !second.is_finite() || first < 0.0 {
        return false;
    }
    if second >= 0.0 {
        return true;
    }
    // For controls [0, b, c, d], P(t)/t is 3b(1-t)^2 + 3ct(1-t) + dt^2.
    // If c < 0 the quadratic is positive when 3c^2 < 4bd. Compare an
    // upper bound against a lower bound so equality cannot certify a join.
    let upper_square = (3.0 * (second * second).next_up()).next_up();
    let lower_endpoint_product = (4.0 * (first * end).next_down()).next_down();
    upper_square < lower_endpoint_product
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_contacts::{
        validate_compound, validate_compound_with_join_proof, JoinProof, MAX_WORK,
    };
    use kurbo::{Affine, BezPath, Point};

    fn curves(endpoint: f64, control: f64) -> BezPath {
        let mut path = BezPath::new();
        path.move_to((-endpoint, 4.0));
        path.curve_to((control, 2.0), (-1.0, 0.0), (0.0, 0.0));
        path.curve_to((1.0, 0.0), (-control, 2.0), (endpoint, 4.0));
        path
    }

    #[test]
    fn overlapping_hulls_can_have_one_certified_join() {
        let cancel = AtomicBool::new(false);
        let open = curves(4.0, 2.0);
        let mut closed = BezPath::new();
        closed.move_to(Point::ZERO);
        closed.push(open.elements()[2]);
        closed.line_to((-4.0, 4.0));
        closed.push(open.elements()[1]);
        closed.close_path();
        let transform = Affine::translate((4098.5, -123.25)) * Affine::rotate(0.37);
        for (path, is_closed) in [(open, false), (closed, true)] {
            for variant in [path.clone(), path.reverse_subpaths(), transform * path] {
                let paths = [variant];
                for tolerance in [0.001, 0.00001] {
                    let topology = validate_compound(&paths, tolerance, &cancel).unwrap();
                    assert_eq!(topology.components.len(), 1);
                    assert_eq!(topology.components[0].closed, is_closed);
                    assert!(matches!(
                        validate_compound_with_join_proof(
                            &paths,
                            tolerance,
                            &cancel,
                            JoinProof::AxisAligned,
                        ),
                        Err(PathValidationError::Contact(_))
                    ));
                }
            }
        }
    }

    #[test]
    fn tangent_crossing_and_near_tangent_curves_keep_their_remote_contacts() {
        let cancel = AtomicBool::new(false);
        let near = curves(3.0 + 1e-9, 2.0);
        let tangent = curves(3.0, 2.0);
        let cross = curves(3.0, 2.25);
        let mut independent = curves(4.0, 2.0);
        let last = independent.pop().unwrap();
        independent.move_to(Point::ZERO);
        independent.push(last);
        let transform = Affine::translate((4098.5, -123.25)) * Affine::rotate(0.37);
        for path in [near, tangent, cross, independent] {
            for variant in [path.clone(), path.reverse_subpaths(), transform * path] {
                assert!(matches!(
                    validate_compound(&[variant], 0.001, &cancel),
                    Err(PathValidationError::Contact(_))
                ));
            }
        }
    }

    #[test]
    fn the_join_proof_checks_both_parameters_and_consumes_work() {
        let segments: Vec<_> = curves(4.0, 2.0).segments().collect();
        let first = segments[0];
        let second = segments[1];
        let cancel = AtomicBool::new(false);
        let mut budget = Budget::default();
        assert!(!certify(
            first,
            second,
            &[(1.0, 0.0), (1.0, 0.5)],
            0.001,
            &cancel,
            &mut budget,
        )
        .unwrap());
        budget.work = MAX_WORK - 1;
        assert!(matches!(
            certify(first, second, &[(1.0, 0.0)], 0.001, &cancel, &mut budget),
            Err(PathValidationError::ResourceLimit(_))
        ));
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            certify(first, second, &[(1.0, 0.0)], 0.001, &cancelled, &mut budget),
            Err(PathValidationError::Cancelled)
        );
    }

    #[test]
    fn projection_bounds_do_not_turn_a_touch_or_extreme_arithmetic_into_proof() {
        let subnormal = f64::from_bits(1);
        assert!(positive_cubic(0.0, 0.0, 1.0));
        assert!(!positive_cubic(0.0, -1.0, 1.0));
        assert!(!positive_cubic(1.0, -2.0, 3.0));
        assert!(!positive_cubic(subnormal, -subnormal, subnormal));
        assert!(!positive_cubic(f64::MAX, -f64::MAX, f64::MAX));
    }
}
