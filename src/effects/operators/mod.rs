//! Pure operators that rewrite whole paths inside the effect stack.
//!
//! Unlike the planar maps, these may change the number of nodes and contours.

use kurbo::{BezPath, ParamCurve, PathEl, PathSeg, Point, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) use super::EffectError;

#[path = "hinge.rs"]
pub mod hinge;
#[path = "knot.rs"]
mod knot;
#[path = "roughen.rs"]
mod roughen;
#[path = "simplify.rs"]
mod simplify;
// The pattern modifier rebuilds its mapped outlines with the same fitter.
pub use simplify::simplify as simplify_path;
#[path = "symmetry.rs"]
pub mod symmetry;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq)]
pub enum PathOperator {
    Simplify {
        tolerance_mm: f64,
        corner_radians: f64,
    },
    Roughen {
        amplitude_mm: f64,
        segment_mm: f64,
        seed: u32,
        smooth: bool,
    },
    Knot {
        gap_mm: f64,
        swap: bool,
    },
    Mirror {
        origin: Point,
        angle: f64,
        keep_original: bool,
    },
    Rotate {
        center: Point,
        copies: u32,
        step: f64,
        mirror_alternate: bool,
    },
    Hinge(hinge::Hinge),
}

/// Cancellation, output capacity and the stage that reports a failure.
pub struct Limits<'a> {
    pub cancel: &'a AtomicBool,
    pub maximum: usize,
    pub stage: usize,
}

impl Limits<'_> {
    pub fn cancelled(&self) -> Result<(), EffectError> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(EffectError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub fn capacity(&self) -> EffectError {
        EffectError::OutputCapacity {
            maximum: self.maximum,
        }
    }

    pub fn check(&self, output: &BezPath) -> Result<(), EffectError> {
        self.cancelled()?;
        if output.elements().len() >= self.maximum {
            return Err(self.capacity());
        }
        Ok(())
    }

    pub fn invalid(&self, reason: &str) -> EffectError {
        EffectError::InvalidStage {
            stage: self.stage,
            reason: reason.into(),
        }
    }

    pub fn approximation(&self) -> EffectError {
        EffectError::ApproximationLimit { stage: self.stage }
    }
}

impl PathOperator {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Simplify { .. } => "simplify",
            Self::Roughen { .. } => "roughen",
            Self::Knot { .. } => "knot",
            Self::Mirror { .. } => "mirror",
            Self::Rotate { .. } => "rotate-copies",
            Self::Hinge(_) => "living-hinge",
        }
    }

    pub fn apply(&self, path: &BezPath, limits: &Limits<'_>) -> Result<BezPath, EffectError> {
        let output = match *self {
            Self::Hinge(settings) => hinge::hinge(path, settings, limits)?,
            Self::Mirror {
                origin,
                angle,
                keep_original,
            } => symmetry::mirror(path, origin, angle, keep_original, limits)?,
            Self::Rotate {
                center,
                copies,
                step,
                mirror_alternate,
            } => symmetry::rotate(path, center, copies, step, mirror_alternate, limits)?,
            Self::Knot { gap_mm, swap } => knot::knot(path, gap_mm, swap, limits)?,
            Self::Simplify {
                tolerance_mm,
                corner_radians,
            } => simplify::simplify(path, tolerance_mm, corner_radians, limits)?,
            Self::Roughen {
                amplitude_mm,
                segment_mm,
                seed,
                smooth,
            } => roughen::roughen(
                path,
                &roughen::Roughen {
                    amplitude_mm,
                    segment_mm,
                    seed,
                    smooth,
                },
                limits,
            )?,
        };
        if output.elements().len() > limits.maximum {
            return Err(limits.capacity());
        }
        Ok(output)
    }
}

/// One contour as drawable segments, including an explicit closing edge.
#[derive(Clone, Debug)]
pub struct Contour {
    pub start: Point,
    pub segments: Vec<PathSeg>,
    pub closed: bool,
}

/// Split a validated path into contours, dropping segments without any extent.
pub fn contours(path: &BezPath) -> Vec<Contour> {
    let mut result: Vec<Contour> = Vec::new();
    let mut current = Point::ORIGIN;
    for &element in path.elements() {
        if let PathEl::MoveTo(point) = element {
            result.push(Contour {
                start: point,
                segments: Vec::new(),
                closed: false,
            });
            current = point;
            continue;
        }
        let Some(contour) = result.last_mut() else {
            continue;
        };
        let segment = match element {
            PathEl::LineTo(end) => PathSeg::Line(kurbo::Line::new(current, end)),
            PathEl::QuadTo(a, end) => PathSeg::Quad(kurbo::QuadBez::new(current, a, end)),
            PathEl::CurveTo(a, b, end) => PathSeg::Cubic(kurbo::CubicBez::new(current, a, b, end)),
            PathEl::ClosePath => {
                contour.closed = true;
                PathSeg::Line(kurbo::Line::new(current, contour.start))
            }
            PathEl::MoveTo(_) => continue,
        };
        current = segment.end();
        if !is_point(segment) {
            contour.segments.push(segment);
        }
    }
    result
}

fn is_point(segment: PathSeg) -> bool {
    let cubic = segment.to_cubic();
    cubic.p0 == cubic.p1 && cubic.p0 == cubic.p2 && cubic.p0 == cubic.p3
}

/// Append a segment whose start is the current point of `output`.
pub fn push_segment(output: &mut BezPath, segment: PathSeg) {
    match segment {
        PathSeg::Line(line) => output.line_to(line.p1),
        PathSeg::Quad(quad) => output.quad_to(quad.p1, quad.p2),
        PathSeg::Cubic(cubic) => output.curve_to(cubic.p1, cubic.p2, cubic.p3),
    }
}

/// Close the current contour without repeating its start as an explicit node.
pub fn close_contour(output: &mut BezPath) {
    let start = output
        .elements()
        .iter()
        .rev()
        .find_map(|element| match element {
            PathEl::MoveTo(point) => Some(*point),
            _ => None,
        });
    if matches!(output.elements().last(), Some(PathEl::LineTo(end)) if Some(*end) == start) {
        output.pop();
    }
    output.close_path();
}

pub fn unit(vector: Vec2) -> Option<Vec2> {
    let length = vector.hypot();
    (length.is_finite() && length > 1e-9).then(|| vector / length)
}
