//! Bounded, view-dependent curve tessellation for canvas rendering.
//!
//! This module never changes the source `BezPath`. It converts a declared physical-pixel
//! error into a conservative local-space tolerance and returns a complete display-only
//! polyline proposal or an error. Callers decide whether a degraded fallback is visible.

use crate::placement::AffinePlacement;
use kurbo::{BezPath, PathEl, Point};
use std::{error::Error, fmt};

pub const TARGET_PHYSICAL_ERROR_PX: f64 = 0.20;
pub const MAX_SOURCE_OPS: usize = 100_000;
pub const MAX_OUTPUT_POINTS: usize = 125_000;

const BUCKETS_PER_OCTAVE: f64 = 4.0;
const MAX_CURVE_DEPTH: u8 = 32;
const MAX_FLATNESS_CHECKS: usize = 500_000;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct QualityBucket {
    /// Quarter-octave exponent. The represented scale is `2^(step / 4)`.
    pub step: i32,
}

impl QualityBucket {
    /// Conservative physical pixels per local millimetre for the whole bucket.
    pub fn upper_screen_scale(self) -> f64 {
        2.0_f64.powf(self.step as f64 / BUCKETS_PER_OCTAVE)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlattenResult {
    pub subpaths: Vec<Vec<[f64; 2]>>,
    pub point_count: usize,
    pub quality_bucket: QualityBucket,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayCurveError {
    InvalidView,
    InvalidPlacement,
    InvalidSource(&'static str),
    SourceTooComplex { operations: usize, maximum: usize },
    ResourceLimit { limit: &'static str, maximum: usize },
}

impl fmt::Display for DisplayCurveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidView => write!(f, "Display scale must be finite and positive"),
            Self::InvalidPlacement => write!(f, "Display placement must be finite and invertible"),
            Self::InvalidSource(reason) => write!(f, "Invalid display curve source: {reason}"),
            Self::SourceTooComplex {
                operations,
                maximum,
            } => write!(
                f,
                "Display curve has {operations} operations; the maximum is {maximum}"
            ),
            Self::ResourceLimit { limit, maximum } => {
                write!(f, "Display curve exceeded {limit} limit ({maximum})")
            }
        }
    }
}

impl Error for DisplayCurveError {}

/// Returns an upward-rounded quarter-octave bucket for the complete screen transform.
///
/// `zoom` is logical points per local millimetre and `pixels_per_point` converts logical
/// points to physical pixels. Translation does not affect curve error. The maximum
/// singular value includes rotation, non-uniform scale and shear from `placement`.
pub fn quality_bucket(
    zoom: f64,
    pixels_per_point: f64,
    placement: AffinePlacement,
) -> Result<QualityBucket, DisplayCurveError> {
    if !zoom.is_finite() || zoom <= 0.0 || !pixels_per_point.is_finite() || pixels_per_point <= 0.0
    {
        return Err(DisplayCurveError::InvalidView);
    }
    placement
        .validate()
        .map_err(|_| DisplayCurveError::InvalidPlacement)?;
    let affine_scale = max_singular_value(placement.matrix)?;
    let screen_scale = zoom * pixels_per_point * affine_scale;
    if !screen_scale.is_finite() || screen_scale <= 0.0 {
        return Err(DisplayCurveError::InvalidView);
    }

    let raw_step = (screen_scale.log2() * BUCKETS_PER_OCTAVE).ceil();
    if !raw_step.is_finite() || raw_step < i32::MIN as f64 || raw_step > i32::MAX as f64 {
        return Err(DisplayCurveError::InvalidView);
    }
    let step = raw_step as i32;
    let upper_screen_scale = 2.0_f64.powf(step as f64 / BUCKETS_PER_OCTAVE);
    if !upper_screen_scale.is_finite() || upper_screen_scale <= 0.0 {
        return Err(DisplayCurveError::InvalidView);
    }
    Ok(QualityBucket { step })
}

pub fn tolerance(bucket: QualityBucket) -> Result<f64, DisplayCurveError> {
    let upper_screen_scale = bucket.upper_screen_scale();
    if !upper_screen_scale.is_finite() || upper_screen_scale <= 0.0 {
        return Err(DisplayCurveError::InvalidView);
    }
    let value = TARGET_PHYSICAL_ERROR_PX / upper_screen_scale;
    if !value.is_finite() || value <= 0.0 {
        return Err(DisplayCurveError::InvalidView);
    }
    Ok(value)
}

/// Adaptively flattens every source subpath, or returns an error without a partial result.
pub fn flatten_result(
    source: &BezPath,
    bucket: QualityBucket,
) -> Result<FlattenResult, DisplayCurveError> {
    let local_tolerance = tolerance(bucket)?;
    validate_source_size(source)?;
    let mut builder = OutputBuilder::new(bucket);
    let mut current = None;
    let mut subpath_start = None;
    let mut checks = 0;

    for element in source.elements().iter().copied() {
        match element {
            PathEl::MoveTo(point) => {
                require_finite(point)?;
                builder.finish_subpath();
                builder.start(point)?;
                current = Some(point);
                subpath_start = Some(point);
            }
            PathEl::LineTo(end) => {
                require_finite(end)?;
                let start = require_current(current)?;
                builder.ensure_start(start)?;
                builder.push(end)?;
                current = Some(end);
            }
            PathEl::QuadTo(control, end) => {
                require_finite(control)?;
                require_finite(end)?;
                let start = require_current(current)?;
                builder.ensure_start(start)?;
                flatten_quad(
                    start,
                    control,
                    end,
                    local_tolerance,
                    &mut checks,
                    &mut builder,
                )?;
                current = Some(end);
            }
            PathEl::CurveTo(control1, control2, end) => {
                require_finite(control1)?;
                require_finite(control2)?;
                require_finite(end)?;
                let start = require_current(current)?;
                builder.ensure_start(start)?;
                flatten_cubic(
                    start,
                    control1,
                    control2,
                    end,
                    local_tolerance,
                    &mut checks,
                    &mut builder,
                )?;
                current = Some(end);
            }
            PathEl::ClosePath => {
                let start = subpath_start.ok_or(DisplayCurveError::InvalidSource(
                    "ClosePath must follow MoveTo",
                ))?;
                require_current(current)?;
                builder.push_if_distinct(start)?;
                builder.finish_subpath();
                // SVG/Kurbo retain the closed subpath's start as the current point.
                // A following drawing element begins there without an explicit MoveTo.
                current = Some(start);
                subpath_start = Some(start);
            }
        }
    }
    builder.finish_subpath();
    Ok(builder.complete())
}

fn max_singular_value(matrix: [f64; 6]) -> Result<f64, DisplayCurveError> {
    let [a, b, c, d, _, _] = matrix;
    // Eigenvalues of A^T A, evaluated without constructing another transform.
    let sum = a * a + b * b + c * c + d * d;
    let det = a * d - b * c;
    let discriminant = (sum * sum - 4.0 * det * det).max(0.0);
    let value = ((sum + discriminant.sqrt()) * 0.5).sqrt();
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(DisplayCurveError::InvalidPlacement)
    }
}

fn validate_source_size(source: &BezPath) -> Result<(), DisplayCurveError> {
    let operations = source.elements().len();
    if operations > MAX_SOURCE_OPS {
        return Err(DisplayCurveError::SourceTooComplex {
            operations,
            maximum: MAX_SOURCE_OPS,
        });
    }
    Ok(())
}

fn require_finite(point: Point) -> Result<(), DisplayCurveError> {
    if point.x.is_finite() && point.y.is_finite() {
        Ok(())
    } else {
        Err(DisplayCurveError::InvalidSource(
            "all coordinates must be finite",
        ))
    }
}

fn require_current(current: Option<Point>) -> Result<Point, DisplayCurveError> {
    current.ok_or(DisplayCurveError::InvalidSource(
        "drawing elements must follow MoveTo",
    ))
}

struct OutputBuilder {
    bucket: QualityBucket,
    subpaths: Vec<Vec<[f64; 2]>>,
    current: Vec<[f64; 2]>,
    point_count: usize,
}

impl OutputBuilder {
    fn new(bucket: QualityBucket) -> Self {
        Self {
            bucket,
            subpaths: Vec::new(),
            current: Vec::new(),
            point_count: 0,
        }
    }

    fn start(&mut self, point: Point) -> Result<(), DisplayCurveError> {
        self.push(point)
    }

    fn ensure_start(&mut self, point: Point) -> Result<(), DisplayCurveError> {
        if self.current.is_empty() {
            self.start(point)?;
        }
        Ok(())
    }

    fn push(&mut self, point: Point) -> Result<(), DisplayCurveError> {
        if self.point_count >= MAX_OUTPUT_POINTS {
            return Err(DisplayCurveError::ResourceLimit {
                limit: "output-point",
                maximum: MAX_OUTPUT_POINTS,
            });
        }
        self.current.push([point.x, point.y]);
        self.point_count += 1;
        Ok(())
    }

    fn push_if_distinct(&mut self, point: Point) -> Result<(), DisplayCurveError> {
        if self.current.last().copied() != Some([point.x, point.y]) {
            self.push(point)?;
        }
        Ok(())
    }

    fn finish_subpath(&mut self) {
        if self.current.len() > 1 {
            self.subpaths.push(std::mem::take(&mut self.current));
        } else {
            self.point_count = self.point_count.saturating_sub(self.current.len());
            self.current.clear();
        }
    }

    fn complete(self) -> FlattenResult {
        FlattenResult {
            subpaths: self.subpaths,
            point_count: self.point_count,
            quality_bucket: self.bucket,
        }
    }
}

fn consume_check(checks: &mut usize) -> Result<(), DisplayCurveError> {
    if *checks >= MAX_FLATNESS_CHECKS {
        return Err(DisplayCurveError::ResourceLimit {
            limit: "curve-comparison",
            maximum: MAX_FLATNESS_CHECKS,
        });
    }
    *checks += 1;
    Ok(())
}

fn flatten_quad(
    p0: Point,
    p1: Point,
    p2: Point,
    tolerance: f64,
    checks: &mut usize,
    output: &mut OutputBuilder,
) -> Result<(), DisplayCurveError> {
    let mut stack = vec![(p0, p1, p2, 0_u8)];
    while let Some((a, b, c, depth)) = stack.pop() {
        consume_check(checks)?;
        if distance_to_segment(b, a, c) <= tolerance {
            output.push(c)?;
            continue;
        }
        if depth >= MAX_CURVE_DEPTH {
            return Err(DisplayCurveError::ResourceLimit {
                limit: "curve-depth",
                maximum: MAX_CURVE_DEPTH as usize,
            });
        }
        let ab = midpoint(a, b);
        let bc = midpoint(b, c);
        let middle = midpoint(ab, bc);
        stack.push((middle, bc, c, depth + 1));
        stack.push((a, ab, middle, depth + 1));
    }
    Ok(())
}

fn flatten_cubic(
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    tolerance: f64,
    checks: &mut usize,
    output: &mut OutputBuilder,
) -> Result<(), DisplayCurveError> {
    let mut stack = vec![(p0, p1, p2, p3, 0_u8)];
    while let Some((a, b, c, d, depth)) = stack.pop() {
        consume_check(checks)?;
        if distance_to_segment(b, a, d).max(distance_to_segment(c, a, d)) <= tolerance {
            output.push(d)?;
            continue;
        }
        if depth >= MAX_CURVE_DEPTH {
            return Err(DisplayCurveError::ResourceLimit {
                limit: "curve-depth",
                maximum: MAX_CURVE_DEPTH as usize,
            });
        }
        let ab = midpoint(a, b);
        let bc = midpoint(b, c);
        let cd = midpoint(c, d);
        let abc = midpoint(ab, bc);
        let bcd = midpoint(bc, cd);
        let middle = midpoint(abc, bcd);
        stack.push((middle, bcd, cd, d, depth + 1));
        stack.push((a, ab, abc, middle, depth + 1));
    }
    Ok(())
}

fn midpoint(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

fn distance_to_segment(point: Point, start: Point, end: Point) -> f64 {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return point.distance(start);
    }
    let projection =
        (((point.x - start.x) * dx + (point.y - start.y) * dy) / length_squared).clamp(0.0, 1.0);
    point.distance(Point::new(
        start.x + projection * dx,
        start.y + projection * dy,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{ParamCurve, PathSeg};

    fn identity_bucket(zoom: f64, dpi: f64) -> QualityBucket {
        quality_bucket(zoom, dpi, AffinePlacement::identity()).unwrap()
    }

    fn point_segment_distance(point: Point, segment: &[[f64; 2]]) -> f64 {
        distance_to_segment(
            point,
            Point::new(segment[0][0], segment[0][1]),
            Point::new(segment[1][0], segment[1][1]),
        )
    }

    fn sampled_error(path_segment: PathSeg, polyline: &[[f64; 2]]) -> f64 {
        (0..=2_000)
            .map(|index| path_segment.eval(index as f64 / 2_000.0))
            .map(|point| {
                polyline
                    .windows(2)
                    .map(|line| point_segment_distance(point, line))
                    .fold(f64::INFINITY, f64::min)
            })
            .fold(0.0, f64::max)
    }

    fn sampled_physical_error(
        path_segment: PathSeg,
        polyline: &[[f64; 2]],
        placement: AffinePlacement,
        zoom: f64,
        dpi: f64,
    ) -> f64 {
        let transformed: Vec<_> = polyline
            .iter()
            .map(|point| placement.map_point(Point::new(point[0], point[1])))
            .collect();
        (0..=2_000)
            .map(|index| path_segment.eval(index as f64 / 2_000.0))
            .map(|point| placement.map_point(point))
            .map(|point| {
                transformed
                    .windows(2)
                    .map(|line| distance_to_segment(point, line[0], line[1]) * zoom * dpi)
                    .fold(f64::INFINITY, f64::min)
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn buckets_round_up_and_reuse_nearby_scales() {
        let a = identity_bucket(3.91, 2.0);
        let b = identity_bucket(3.93, 2.0);
        assert_eq!(a, b);
        assert!(a.upper_screen_scale() >= 3.93 * 2.0);
        let next = identity_bucket(a.upper_screen_scale().next_up(), 1.0);
        assert!(next.step > a.step);
    }

    #[test]
    fn affine_shear_and_dpi_preserve_physical_error_bound() {
        let placement = AffinePlacement::new([2.0, 0.4, 1.25, 0.8, 100.0, -50.0]).unwrap();
        let bucket = quality_bucket(3.91, 2.0, placement).unwrap();
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.curve_to((0.0, 30.0), (40.0, 30.0), (40.0, 0.0));
        let before = source.clone();
        let result = flatten_result(&source, bucket).unwrap();
        assert_eq!(source, before);
        let segment = source.segments().next().unwrap();
        let physical_error =
            sampled_physical_error(segment, &result.subpaths[0], placement, 3.91, 2.0);
        assert!(physical_error <= TARGET_PHYSICAL_ERROR_PX + 1e-9);
    }

    #[test]
    fn quadratic_error_is_bounded_across_zoom_and_dpi() {
        for (zoom, dpi) in [(0.05, 1.0), (3.91, 1.0), (3.91, 2.0), (50.0, 2.0)] {
            let bucket = identity_bucket(zoom, dpi);
            let mut source = BezPath::new();
            source.move_to((0.0, 0.0));
            source.quad_to((20.0, 35.0), (40.0, 0.0));
            let result = flatten_result(&source, bucket).unwrap();
            let error = sampled_error(source.segments().next().unwrap(), &result.subpaths[0]);
            assert!(error * zoom * dpi <= TARGET_PHYSICAL_ERROR_PX + 1e-9);
        }
    }

    #[test]
    fn degenerate_backtracking_curve_is_not_reduced_to_its_endpoint() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.curve_to((50.0, 0.0), (-50.0, 0.0), (0.0, 0.0));
        let result = flatten_result(&source, identity_bucket(4.0, 2.0)).unwrap();
        assert!(result.subpaths[0].len() > 2);
        assert!(result.subpaths[0].iter().any(|point| point[0].abs() > 1.0));
    }

    #[test]
    fn output_budget_fails_atomically() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        // Each bowed quadratic needs at least two display chords at this quality,
        // while the source remains below the operation limit.
        for index in 0..63_000 {
            let x = index as f64;
            source.quad_to((x + 0.5, 1.0), (x + 1.0, 0.0));
        }
        let bucket = identity_bucket(1.0, 1.0);
        assert!(matches!(
            flatten_result(&source, bucket),
            Err(DisplayCurveError::ResourceLimit {
                limit: "output-point",
                ..
            })
        ));
    }

    #[test]
    fn extreme_requested_quality_returns_a_bounded_resource_error() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.curve_to((0.0, 100.0), (100.0, 100.0), (100.0, 0.0));
        assert!(matches!(
            flatten_result(&source, QualityBucket { step: 800 }),
            Err(DisplayCurveError::ResourceLimit { .. })
        ));
    }

    #[test]
    fn source_operation_limit_and_invalid_input_are_rejected() {
        let oversized = BezPath::from_vec(
            std::iter::once(PathEl::MoveTo(Point::ZERO))
                .chain((0..MAX_SOURCE_OPS).map(|_| PathEl::LineTo(Point::new(1.0, 1.0))))
                .collect(),
        );
        assert!(matches!(
            flatten_result(&oversized, identity_bucket(1.0, 1.0)),
            Err(DisplayCurveError::SourceTooComplex { .. })
        ));
        let mut malformed = BezPath::new();
        malformed.move_to((f64::NAN, 2.0));
        malformed.line_to((1.0, 2.0));
        assert!(matches!(
            flatten_result(&malformed, identity_bucket(1.0, 1.0)),
            Err(DisplayCurveError::InvalidSource(_))
        ));
        assert!(quality_bucket(f64::NAN, 1.0, AffinePlacement::identity()).is_err());
    }

    #[test]
    fn close_and_multiple_subpaths_are_complete() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.line_to((1.0, 0.0));
        source.close_path();
        source.move_to((5.0, 5.0));
        source.quad_to((6.0, 8.0), (7.0, 5.0));
        let result = flatten_result(&source, identity_bucket(3.0, 2.0)).unwrap();
        assert_eq!(result.subpaths.len(), 2);
        assert_eq!(result.subpaths[0].first(), result.subpaths[0].last());
    }

    #[test]
    fn drawing_after_close_continues_from_implicit_subpath_start() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.line_to((2.0, 0.0));
        source.close_path();
        source.close_path();
        source.line_to((4.0, 0.0));
        source.quad_to((5.0, 2.0), (6.0, 0.0));

        let result = flatten_result(&source, identity_bucket(3.0, 2.0)).unwrap();
        assert_eq!(result.subpaths.len(), 2);
        assert_eq!(result.subpaths[0], vec![[0.0, 0.0], [2.0, 0.0], [0.0, 0.0]]);
        assert_eq!(result.subpaths[1].first(), Some(&[0.0, 0.0]));
        assert_eq!(result.subpaths[1].last(), Some(&[6.0, 0.0]));
        assert!(result.subpaths[1].len() > 3);
    }
}
