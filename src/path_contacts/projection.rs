//! Conservative projection bounds for Bézier control points.

use super::controls_before_end;
use kurbo::{ParamCurve, PathSeg, Point, Vec2};

/// A strict projection gap beyond the contact radius proves separation in mm.
pub(super) fn separates(first: PathSeg, second: PathSeg, tolerance: f64) -> bool {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return false;
    }
    let origin = first.start();
    [first.end() - origin, second.end() - second.start()]
        .into_iter()
        .filter_map(chord_normal)
        .any(|normal| {
            let (Some(first), Some(second)) = (
                projection_bounds(first, origin, normal),
                projection_bounds(second, origin, normal),
            ) else {
                return false;
            };
            gap_exceeds_margin(first, second, normal, tolerance)
        })
}

pub(super) fn chord_normal(chord: Vec2) -> Option<Vec2> {
    let scale = chord.x.abs().max(chord.y.abs());
    (chord.is_finite() && scale > 0.0).then(|| Vec2::new(-chord.y / scale, chord.x / scale))
}

pub(super) fn gap_exceeds_margin(
    (first_lower, first_upper): (f64, f64),
    (second_lower, second_upper): (f64, f64),
    normal: Vec2,
    tolerance: f64,
) -> bool {
    // The proof uses this exact f64 direction, with its own upper norm bound.
    let norm_squared_upper =
        ((normal.x * normal.x).next_up() + (normal.y * normal.y).next_up()).next_up();
    let norm_upper = norm_squared_upper.sqrt().next_up();
    let required = (2.0 * tolerance * norm_upper).next_up();
    let gap = (second_lower - first_upper).max(first_lower - second_upper);
    gap.is_finite() && gap.next_down() > required
}

fn projection_bounds(segment: PathSeg, origin: Point, normal: Vec2) -> Option<(f64, f64)> {
    let mut lower = f64::INFINITY;
    let mut upper = f64::NEG_INFINITY;
    for point in controls_before_end(segment)
        .into_iter()
        .chain([segment.end()])
    {
        let point_lower = lower_projection(point, origin, normal);
        let point_upper = -lower_projection(point, origin, -normal);
        if !point_lower.is_finite() || !point_upper.is_finite() {
            return None;
        }
        // Bernstein weights are nonnegative and sum to one.
        lower = lower.min(point_lower);
        upper = upper.max(point_upper);
    }
    Some((lower, upper))
}

pub(super) fn lower_projection(point: Point, origin: Point, normal: Vec2) -> f64 {
    let x = lower_projected_component(point.x, origin.x, normal.x);
    let y = lower_projected_component(point.y, origin.y, normal.y);
    if x == 0.0 || y == 0.0 {
        return x + y;
    }
    (x + y).next_down()
}

fn lower_projected_component(coordinate: f64, origin: f64, normal: f64) -> f64 {
    if coordinate == origin || normal == 0.0 {
        return 0.0;
    }
    let difference = coordinate - origin;
    let bound = if normal > 0.0 {
        difference.next_down()
    } else {
        difference.next_up()
    };
    (bound * normal).next_down()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_contacts::{
        segment_contacts, validate_compound, validate_compound_with_join_proof, JoinProof,
        PathValidationError,
    };
    use kurbo::{Affine, BezPath, CubicBez, QuadBez};
    use std::f64::consts::FRAC_PI_4;
    use std::sync::atomic::AtomicBool;

    fn pair(gap: f64, second_control: f64) -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.curve_to((3.0, 0.00002), (7.0, 0.00002), (10.0, 0.0));
        path.move_to((1.0, gap));
        path.quad_to((5.0, second_control), (9.0, gap));
        path
    }

    #[test]
    fn validates_oblique_curves_with_a_certified_gap() {
        let cancel = AtomicBool::new(false);
        let aligned = pair(0.0025, 0.00252);
        let rotated = Affine::rotate(FRAC_PI_4) * aligned.clone();
        let moved = Affine::translate((1.0e11, -3.0e10)) * rotated.clone();
        for path in [aligned, rotated.clone(), rotated.reverse_subpaths(), moved] {
            let mut segments = path.segments();
            assert!(segment_contacts(
                segments.next().unwrap(),
                segments.next().unwrap(),
                0.001,
                &cancel,
            )
            .unwrap()
            .is_empty());
            let topology = validate_compound(std::slice::from_ref(&path), 0.001, &cancel).unwrap();
            assert_eq!(topology.components.len(), 2);
            assert!(topology
                .components
                .iter()
                .all(|component| !component.closed));
        }
        assert!(matches!(
            validate_compound_with_join_proof(&[rotated], 0.001, &cancel, JoinProof::AxisAligned),
            Err(PathValidationError::Contact(_))
        ));
    }

    #[test]
    fn margin_contact_and_crossing_still_reach_contact_validation() {
        let cancel = AtomicBool::new(false);
        for path in [pair(0.0014, 0.00142), pair(0.005, -0.01)] {
            let oblique = Affine::rotate(FRAC_PI_4) * path;
            let mut segments = oblique.segments();
            assert!(!separates(
                segments.next().unwrap(),
                segments.next().unwrap(),
                0.001,
            ));
            assert!(matches!(
                validate_compound(std::slice::from_ref(&oblique), 0.001, &cancel),
                Err(PathValidationError::Contact(_))
            ));
        }
        let first = QuadBez::new((0.0, 0.0), (1.0, 1.0), (2.0, 0.0)).into();
        let shared_vertex = QuadBez::new((2.0, 0.0), (3.0, -1.0), (4.0, 0.0)).into();
        assert!(!separates(first, shared_vertex, 0.001));
        assert!(!segment_contacts(first, shared_vertex, 0.001, &cancel)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn projected_gap_requires_a_strict_margin_and_finite_chord() {
        let baseline = QuadBez::new((0.0, 0.0), (1.0, 0.0), (2.0, 0.0)).into();
        let shifted = |gap| QuadBez::new((0.0, gap), (1.0, gap), (2.0, gap)).into();
        assert!(!separates(baseline, shifted(0.002), 0.001));
        assert!(separates(baseline, shifted(0.00201), 0.001));
        assert!(!separates(baseline, shifted(0.0), -0.001));

        let closed = QuadBez::new((0.0, 0.0), (1.0, 1.0), (0.0, 0.0)).into();
        let huge = |y| CubicBez::new((-f64::MAX, y), (-1.0, y), (1.0, y), (f64::MAX, y)).into();
        assert!(!separates(closed, closed, 0.001));
        assert!(!separates(huge(0.0), huge(0.01), 0.001));
    }
}
