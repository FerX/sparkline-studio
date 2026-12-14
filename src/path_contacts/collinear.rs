//! Contacts on a common straight support in the original curve parameters.

use super::{ambiguous, controls_before_end, cross, project_segment, ContactKind, SegmentContact};
use kurbo::{ParamCurve, ParamCurveExtrema, PathSeg, Point, Vec2};

pub(super) struct ProjectedPair {
    first: Projection,
    second: Projection,
}

impl ProjectedPair {
    pub(super) fn new(first: PathSeg, second: PathSeg, tolerance: f64) -> Option<Self> {
        let (origin, axis) = common_support(first, second, tolerance)?;
        let project = |point: Point| Point::new((point - origin).dot(axis), 0.0);
        Some(Self {
            first: Projection::new(project_segment(first, project))?,
            second: Projection::new(project_segment(second, project))?,
        })
    }

    pub(super) fn contact(
        self,
        first: PathSeg,
        second: PathSeg,
        tolerance: f64,
    ) -> Option<SegmentContact> {
        let low = self
            .first
            .minimum
            .coordinate
            .max(self.second.minimum.coordinate);
        let high = self
            .first
            .maximum
            .coordinate
            .min(self.second.maximum.coordinate);
        let overlap = high - low;
        if overlap < -tolerance {
            return None;
        }
        let coordinate = low.midpoint(high);
        let first_parameter = self.first.parameter_at(coordinate);
        let second_parameter = self.second.parameter_at(coordinate);
        let a = first.eval(first_parameter);
        let b = second.eval(second_parameter);
        if a.distance(b) <= tolerance {
            Some(SegmentContact {
                kind: if overlap > tolerance {
                    ContactKind::Overlap
                } else {
                    ContactKind::Touch
                },
                first_parameter,
                second_parameter,
                point: Some(Point::new(a.x.midpoint(b.x), a.y.midpoint(b.y))),
            })
        } else {
            // A common projected interval without a reliable witness cannot be
            // used to certify the original curves as disjoint.
            (overlap >= 0.0).then(|| ambiguous(first_parameter, second_parameter))
        }
    }
}

fn common_support(first: PathSeg, second: PathSeg, tolerance: f64) -> Option<(Point, Vec2)> {
    let origin = first.start();
    let mut points = controls_before_end(first)
        .into_iter()
        .chain([first.end()])
        .chain(controls_before_end(second))
        .chain([second.end()]);
    let mut extent = 0.0;
    let mut direction = Vec2::ZERO;
    let mut coordinate_scale = Vec2::new(1.0, 1.0);
    for point in points.clone() {
        let delta = point - origin;
        let span = delta.x.abs().max(delta.y.abs());
        if span > extent {
            extent = span;
            direction = delta;
        }
        coordinate_scale.x = coordinate_scale.x.max(point.x.abs());
        coordinate_scale.y = coordinate_scale.y.max(point.y.abs());
    }
    if extent == 0.0 || !extent.is_finite() {
        return None;
    }
    let direction = direction / extent;
    let axis = direction / direction.hypot();
    // Include rounding of stored coordinates after affine transforms. Keep
    // the support test much stricter than the model's proximity tolerance.
    let normal_scale = axis.x.abs() * coordinate_scale.y + axis.y.abs() * coordinate_scale.x;
    let rounding = (16.0 * f64::EPSILON * normal_scale).min(tolerance / 8.0);
    points
        .all(|point| cross(axis, point - origin).abs() <= rounding)
        .then_some((origin, axis))
}

#[derive(Clone, Copy)]
struct Limit {
    coordinate: f64,
    parameter: f64,
}

struct Projection {
    segment: PathSeg,
    minimum: Limit,
    maximum: Limit,
}

impl Projection {
    fn new(segment: PathSeg) -> Option<Self> {
        let start = Limit {
            coordinate: segment.start().x,
            parameter: 0.0,
        };
        if !start.coordinate.is_finite() {
            return None;
        }
        let mut minimum = start;
        let mut maximum = start;
        let parameters = segment.extrema().into_iter().chain([1.0]);
        for parameter in parameters {
            let coordinate = segment.eval(parameter).x;
            if !coordinate.is_finite() {
                return None;
            }
            if coordinate < minimum.coordinate {
                minimum = Limit {
                    coordinate,
                    parameter,
                };
            }
            if coordinate > maximum.coordinate {
                maximum = Limit {
                    coordinate,
                    parameter,
                };
            }
        }
        Some(Self {
            segment,
            minimum,
            maximum,
        })
    }

    fn parameter_at(&self, coordinate: f64) -> f64 {
        let mut below = self.minimum.parameter;
        let mut above = self.maximum.parameter;
        if coordinate <= self.minimum.coordinate {
            return below;
        }
        if coordinate >= self.maximum.coordinate {
            return above;
        }
        // Continuity supplies a root between the extrema, even if the
        // parameter order is reversed or the curve visits the point twice.
        for _ in 0..54 {
            let middle = below.midpoint(above);
            if self.segment.eval(middle).x < coordinate {
                below = middle;
            } else {
                above = middle;
            }
        }
        below.midpoint(above)
    }
}
