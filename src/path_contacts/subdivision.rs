//! Certify separation using outward-rounded bounds on Bézier subcurves.

use super::{projection, PathValidationError, MAX_DEPTH};
use kurbo::{ParamCurve, PathSeg, Point, Rect, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};

const PROOF_WORK_PER_PAIR: usize = 8_192;
const PROOF_WORK_PER_VALIDATION: usize = 32_768;

pub(super) fn separates(
    first: PathSeg,
    second: PathSeg,
    tolerance: f64,
    cancel: &AtomicBool,
    work: &mut usize,
) -> Result<bool, PathValidationError> {
    if *work >= PROOF_WORK_PER_VALIDATION {
        return Ok(false);
    }
    let limit = (*work + PROOF_WORK_PER_PAIR).min(PROOF_WORK_PER_VALIDATION);
    let origin = first.start();
    let (Some(first), Some(second)) = (
        CurveBounds::from_segment(first, origin),
        CurveBounds::from_segment(second, origin),
    ) else {
        return Ok(false);
    };
    let mut proof = SeparationProof {
        tolerance,
        cancel,
        work,
        limit,
    };
    proof.certify(&first, &second, 0)
}

#[derive(Clone, Copy)]
struct CurveBounds {
    controls: [Rect; 4],
    count: usize,
}

impl CurveBounds {
    fn from_segment(segment: PathSeg, origin: Point) -> Option<Self> {
        let (points, count) = match segment {
            PathSeg::Quad(quad) => ([quad.p0, quad.p1, quad.p2, Point::ZERO], 3),
            PathSeg::Cubic(cubic) => ([cubic.p0, cubic.p1, cubic.p2, cubic.p3], 4),
            PathSeg::Line(_) => return None,
        };
        let mut controls = [Rect::ZERO; 4];
        for (control, point) in controls.iter_mut().zip(&points[..count]) {
            let relative = *point - origin;
            *control = Rect::new(
                relative.x.next_down(),
                relative.y.next_down(),
                relative.x.next_up(),
                relative.y.next_up(),
            );
            if !control.is_finite() {
                return None;
            }
        }
        Some(Self { controls, count })
    }

    fn split(self) -> Option<[Self; 2]> {
        // Each row of the de Casteljau triangle contributes one control to each half.
        let mut row = self.controls;
        let [mut left, mut right] = [self; 2];
        for level in 1..self.count {
            let last = self.count - 1 - level;
            for index in 0..=last {
                row[index] = midpoint_bounds(row[index], row[index + 1]);
                if !row[index].is_finite() {
                    return None;
                }
            }
            left.controls[level] = row[0];
            right.controls[last] = row[last];
        }
        Some([left, right])
    }

    fn chord(&self) -> Vec2 {
        // These corners only select a direction for the projection of the full bounds.
        let start = self.controls[0];
        let end = self.controls[self.count - 1];
        Vec2::new(end.x0 - start.x0, end.y0 - start.y0)
    }

    fn projection(&self, normal: Vec2) -> Option<(f64, f64)> {
        let lower_at = |rect: Rect, direction: Vec2| {
            let x = if direction.x >= 0.0 { rect.x0 } else { rect.x1 };
            let y = if direction.y >= 0.0 { rect.y0 } else { rect.y1 };
            projection::lower_projection(Point::new(x, y), Point::ZERO, direction)
        };
        let mut lower = f64::INFINITY;
        let mut upper = f64::NEG_INFINITY;
        for &control in &self.controls[..self.count] {
            let control_lower = lower_at(control, normal);
            let control_upper = -lower_at(control, -normal);
            if !control_lower.is_finite() || !control_upper.is_finite() {
                return None;
            }
            lower = lower.min(control_lower);
            upper = upper.max(control_upper);
        }
        Some((lower, upper))
    }
}

fn midpoint_bounds(first: Rect, second: Rect) -> Rect {
    let lower = |a: f64, b: f64| ((a + b).next_down() * 0.5).next_down();
    let upper = |a: f64, b: f64| ((a + b).next_up() * 0.5).next_up();
    Rect::new(
        lower(first.x0, second.x0),
        lower(first.y0, second.y0),
        upper(first.x1, second.x1),
        upper(first.y1, second.y1),
    )
}

struct SeparationProof<'a> {
    tolerance: f64,
    cancel: &'a AtomicBool,
    work: &'a mut usize,
    limit: usize,
}

impl SeparationProof<'_> {
    fn certify(
        &mut self,
        first: &CurveBounds,
        second: &CurveBounds,
        depth: u8,
    ) -> Result<bool, PathValidationError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(PathValidationError::Cancelled);
        }
        if *self.work >= self.limit {
            return Ok(false);
        }
        *self.work += 1;
        let directions = [
            Some(Vec2::new(1.0, 0.0)),
            Some(Vec2::new(0.0, 1.0)),
            projection::chord_normal(first.chord()),
            projection::chord_normal(second.chord()),
        ];
        if directions.into_iter().flatten().any(|normal| {
            let (Some(first), Some(second)) = (first.projection(normal), second.projection(normal))
            else {
                return false;
            };
            projection::gap_exceeds_margin(first, second, normal, self.tolerance)
        }) {
            return Ok(true);
        }
        if depth >= MAX_DEPTH {
            return Ok(false);
        }
        let (Some(first_halves), Some(second_halves)) = (first.split(), second.split()) else {
            return Ok(false);
        };
        for first_half in &first_halves {
            for second_half in &second_halves {
                if !self.certify(first_half, second_half, depth + 1)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_contacts::{segment_contacts, validate_compound};
    use kurbo::{Affine, BezPath, CubicBez};
    use std::f64::consts::FRAC_PI_4;

    fn arches(gap: f64, control_shift: f64) -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.curve_to((4.0, 1.0), (8.0, 1.0), (12.0, 0.0));
        path.move_to((0.0, gap));
        path.quad_to((6.0, 1.5 + control_shift), (12.0, gap));
        path
    }

    #[test]
    fn local_proof_separates_arches_with_overlapping_projections() {
        let cancel = AtomicBool::new(false);
        let turn = Affine::rotate(FRAC_PI_4);
        for (gap, transform) in [
            (0.0023, Affine::IDENTITY),
            (0.00208, turn),
            (0.00208, Affine::translate((1e6, -7e5)) * turn),
            (0.0023, Affine::translate((1e11, -3e10)) * turn),
        ] {
            let path = transform * arches(gap, gap);
            let mut segments = path.segments();
            let first = segments.next().unwrap();
            let second = segments.next().unwrap();
            assert!(!projection::separates(first, second, 0.001));
            for (a, b) in [(first, second), (second.reverse(), first.reverse())] {
                assert!(segment_contacts(a, b, 0.001, &cancel).unwrap().is_empty());
            }
            assert_eq!(
                validate_compound(std::slice::from_ref(&path), 0.001, &cancel)
                    .unwrap()
                    .components
                    .len(),
                2
            );
        }
    }

    #[test]
    fn local_proof_declines_contacts_and_unbounded_arithmetic() {
        let cancel = AtomicBool::new(false);
        for (gap, shift) in [
            (0.002, 0.002),
            (0.00205, 0.00205),
            (0.004, -0.004),
            (0.004, -0.008),
        ] {
            let path = arches(gap, shift);
            let mut segments = path.segments();
            let first = segments.next().unwrap();
            let second = segments.next().unwrap();
            assert!(!separates(first, second, 0.001, &cancel, &mut 0).unwrap());
            assert!(matches!(
                validate_compound(std::slice::from_ref(&path), 0.001, &cancel),
                Err(PathValidationError::Contact(_))
            ));
        }
        let looped = CubicBez::new((0., 0.), (1., 2.), (-1., 2.), (0., 0.)).into();
        let arch = arches(0.0, 0.0).segments().next().unwrap();
        assert!(!separates(looped, arch, 0.001, &cancel, &mut 0).unwrap());
        let huge = |y| CubicBez::new((-f64::MAX, y), (-1.0, y), (1.0, y), (f64::MAX, y)).into();
        assert!(!separates(huge(0.0), huge(0.01), 0.001, &cancel, &mut 0).unwrap());
    }

    #[test]
    fn local_proof_uses_bounded_work_and_honors_cancellation() {
        let path = arches(0.0023, 0.0023);
        let mut segments = path.segments();
        let first = segments.next().unwrap();
        let second = segments.next().unwrap();
        let mut work = PROOF_WORK_PER_VALIDATION - 1;
        let cancel = AtomicBool::new(false);
        assert!(!separates(first, second, 0.001, &cancel, &mut work).unwrap());
        assert_eq!(work, PROOF_WORK_PER_VALIDATION);
        assert!(!separates(first, second, 0.001, &cancel, &mut work).unwrap());

        work = 0;
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            separates(first, second, 0.001, &cancel, &mut work),
            Err(PathValidationError::Cancelled)
        );
        assert_eq!(work, 0);
    }
}
