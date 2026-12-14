//! Exact, bounded arc-length lookup over an unmodified single-subpath guide.
use kurbo::{BezPath, ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathEl, PathSeg, Point, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};
const MAX_GUIDE_ELEMENTS: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub enum GuideError {
    EmptyGuide,
    MultipleSubpaths,
    GuideTooComplex { actual: usize, maximum: usize },
    InvalidGuide,
    InvalidDistance,
    Cancelled,
}

pub struct MeasuredGuide {
    segments: Vec<PathSeg>,
    cumulative: Vec<f64>,
    tolerance: f64,
}
impl MeasuredGuide {
    pub fn new(path: &BezPath, reverse: bool, tolerance: f64) -> Result<Self, GuideError> {
        Self::new_cancellable(path, reverse, tolerance, &AtomicBool::new(false))
    }
    pub fn new_cancellable(
        path: &BezPath,
        reverse: bool,
        tolerance: f64,
        cancel: &AtomicBool,
    ) -> Result<Self, GuideError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(GuideError::Cancelled);
        }
        if !tolerance.is_finite() || !(0.000_001..=10.0).contains(&tolerance) {
            return Err(GuideError::InvalidGuide);
        }
        let segments = validated_segments(path, reverse)?;
        let mut cumulative = Vec::with_capacity(segments.len());
        let mut total = 0.0;
        for segment in &segments {
            if cancel.load(Ordering::Relaxed) {
                return Err(GuideError::Cancelled);
            }
            let length = segment.arclen(tolerance);
            if !length.is_finite() || length < 0.0 {
                return Err(GuideError::InvalidGuide);
            }
            total += length;
            if !total.is_finite() {
                return Err(GuideError::InvalidGuide);
            }
            cumulative.push(total);
        }
        if total <= tolerance {
            return Err(GuideError::InvalidGuide);
        }
        Ok(Self {
            segments,
            cumulative,
            tolerance,
        })
    }
    pub fn length_mm(&self) -> f64 {
        *self.cumulative.last().expect("validated nonempty guide")
    }
    pub fn sample(&self, distance: f64) -> Result<(Point, Vec2), GuideError> {
        if !distance.is_finite() || distance < 0.0 || distance > self.length_mm() {
            return Err(GuideError::InvalidDistance);
        }
        // Match the preceding segment at a joint, preserving existing text behavior.
        let index = self
            .cumulative
            .partition_point(|end| *end < distance)
            .min(self.segments.len() - 1);
        let passed = if index == 0 {
            0.0
        } else {
            self.cumulative[index - 1]
        };
        let segment = self.segments[index];
        let local = (distance - passed).clamp(0.0, self.cumulative[index] - passed);
        let t = segment.inv_arclen(local, self.tolerance);
        let point = segment.eval(t);
        let derivative = segment_derivative(segment, t);
        let magnitude = derivative.hypot();
        if !point.x.is_finite()
            || !point.y.is_finite()
            || !magnitude.is_finite()
            || magnitude <= 1e-12
        {
            return Err(GuideError::InvalidGuide);
        }
        Ok((point, derivative / magnitude))
    }
}

fn validated_segments(guide: &BezPath, reverse: bool) -> Result<Vec<PathSeg>, GuideError> {
    let elements = guide.elements();
    if elements.len() > MAX_GUIDE_ELEMENTS {
        return Err(GuideError::GuideTooComplex {
            actual: elements.len(),
            maximum: MAX_GUIDE_ELEMENTS,
        });
    }
    if elements
        .iter()
        .filter(|element| matches!(element, PathEl::MoveTo(_)))
        .count()
        != 1
    {
        return Err(GuideError::MultipleSubpaths);
    }
    if !elements.iter().all(path_element_is_finite) {
        return Err(GuideError::InvalidGuide);
    }
    let mut segments: Vec<_> = guide.segments().collect();
    if segments.is_empty() {
        return Err(GuideError::EmptyGuide);
    }
    if reverse {
        segments = segments
            .into_iter()
            .rev()
            .map(|segment| segment.reverse())
            .collect();
    }
    Ok(segments)
}

fn path_element_is_finite(element: &PathEl) -> bool {
    let finite = |point: Point| point.x.is_finite() && point.y.is_finite();
    match *element {
        PathEl::MoveTo(point) | PathEl::LineTo(point) => finite(point),
        PathEl::QuadTo(control, point) => finite(control) && finite(point),
        PathEl::CurveTo(first, second, point) => finite(first) && finite(second) && finite(point),
        PathEl::ClosePath => true,
    }
}

fn segment_derivative(segment: PathSeg, t: f64) -> Vec2 {
    match segment {
        PathSeg::Line(line) => line.deriv().eval(t).to_vec2(),
        PathSeg::Quad(quad) => quad.deriv().eval(t).to_vec2(),
        PathSeg::Cubic(cubic) => cubic.deriv().eval(t).to_vec2(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elbow() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        path.line_to((10.0, 20.0));
        path
    }

    #[test]
    fn endpoints_joints_and_reverse_preserve_exact_segment_convention() {
        let path = elbow();
        let original = path.clone();
        let forward = MeasuredGuide::new(&path, false, 0.001).unwrap();
        assert_eq!(forward.length_mm(), 30.0);
        assert_eq!(
            forward.sample(0.0).unwrap(),
            (Point::ZERO, Vec2::new(1.0, 0.0))
        );
        assert_eq!(
            forward.sample(10.0).unwrap(),
            (Point::new(10.0, 0.0), Vec2::new(1.0, 0.0))
        );
        assert_eq!(
            forward.sample(20.0).unwrap(),
            (Point::new(10.0, 10.0), Vec2::new(0.0, 1.0))
        );
        let reverse = MeasuredGuide::new(&path, true, 0.001).unwrap();
        assert_eq!(
            reverse.sample(0.0).unwrap(),
            (Point::new(10.0, 20.0), Vec2::new(0.0, -1.0))
        );
        assert_eq!(reverse.sample(30.0).unwrap().0, Point::ZERO);
        assert_eq!(path, original);
        for invalid in [-0.001, 30.001, f64::NAN, f64::INFINITY] {
            assert_eq!(forward.sample(invalid), Err(GuideError::InvalidDistance));
        }
    }

    #[test]
    fn curved_sampling_uses_original_quadratic_and_cubic_tangents() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.quad_to((10.0, 20.0), (20.0, 0.0));
        path.curve_to((30.0, -20.0), (40.0, -20.0), (50.0, 0.0));
        let measured = MeasuredGuide::new(&path, false, 0.000_001).unwrap();
        let quad_length = path.segments().next().unwrap().arclen(0.000_001);
        let (point, tangent) = measured.sample(quad_length * 0.5).unwrap();
        assert!((point.x - 10.0).abs() < 0.000_01);
        assert!((point.y - 10.0).abs() < 0.000_01);
        assert!(tangent.y.abs() < 0.000_01);
        let (end, tangent) = measured.sample(measured.length_mm()).unwrap();
        assert!((end.x - 50.0).abs() < 0.000_01 && end.y.abs() < 0.000_01);
        assert!((tangent - Vec2::new(10.0, 20.0).normalize()).hypot() < 0.000_01);
    }

    #[test]
    fn invalid_guides_and_undefined_tangents_are_rejected() {
        let mut compound = elbow();
        compound.move_to((50.0, 50.0));
        assert!(matches!(
            MeasuredGuide::new(&compound, false, 0.001),
            Err(GuideError::MultipleSubpaths)
        ));
        let mut empty = BezPath::new();
        empty.move_to((0.0, 0.0));
        assert!(matches!(
            MeasuredGuide::new(&empty, false, 0.001),
            Err(GuideError::EmptyGuide)
        ));
        empty.line_to((f64::NAN, 0.0));
        assert!(matches!(
            MeasuredGuide::new(&empty, false, 0.001),
            Err(GuideError::InvalidGuide)
        ));
        let mut zero = BezPath::new();
        zero.move_to((0.0, 0.0));
        zero.line_to((0.0, 0.0));
        zero.line_to((10.0, 0.0));
        let measured = MeasuredGuide::new(&zero, false, 0.001).unwrap();
        assert_eq!(measured.sample(0.0), Err(GuideError::InvalidGuide));
        assert_eq!(measured.sample(5.0).unwrap().0, Point::new(5.0, 0.0));
        for tolerance in [0.0, f64::NAN, 11.0] {
            assert!(MeasuredGuide::new(&elbow(), false, tolerance).is_err());
        }
    }
}
