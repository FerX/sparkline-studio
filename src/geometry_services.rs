//! Pure, transactional geometry-service proposals.
//!
//! The editable source remains a `kurbo::BezPath`. Services validate complete input
//! and output and never mutate the caller's path. Approximation is explicit in the
//! returned metadata; this module does not confuse display or machine quantisation
//! with geometry-operation tolerance.

mod closed_offset;
pub(crate) mod offsets;
mod parallel;

use core::fmt;
pub use parallel::{parallel_open, parallel_open_cancellable};

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::scale::FixedScaleFloatOverlay;
use i_overlay::mesh::float::stroke::offset::StrokeOffset;
use i_overlay::mesh::float::style::{LineCap as OverlayCap, LineJoin as OverlayJoin, StrokeStyle};
use i_overlay::mesh::math::MathMode;
use kurbo::{
    stroke, Affine, Arc, BezPath, Cap, Join, PathEl, Point, Rect, Shape, Stroke, StrokeOpts, Vec2,
};

#[derive(Clone, Debug, PartialEq)]
pub struct GeometryProposal {
    pub paths: Vec<BezPath>,
    pub bounds: Rect,
    /// Upper bound, in document millimetres, introduced by this service.
    pub max_error_mm: f64,
    pub diagnostics: Vec<GeometryDiagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometryDiagnostic {
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeometryError {
    EmptyPath,
    NonFinitePath,
    InvalidPath {
        element: usize,
        reason: &'static str,
    },
    NonFiniteTransform,
    DegenerateTransform,
    InvalidTolerance,
    InvalidStrokeWidth,
    InvalidMiterLimit,
    InvalidGrid,
    OpenContour {
        element: usize,
    },
    DegenerateContour {
        contour: usize,
    },
    EmptyResult,
    AmbiguousParallel,
    Cancelled,
    UnsafeParallel {
        reason: String,
    },
    ParallelCusp {
        source_segment: usize,
    },
    SelfIntersectingInput,
    InvalidSeries,
    UnsupportedFillet {
        element: usize,
    },
    FilletRadiusTooLarge {
        element: usize,
    },
    PlanarOperation {
        reason: String,
    },
    InvalidResult {
        reason: &'static str,
    },
}

impl fmt::Display for GeometryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPath => write!(f, "path contains no drawable segment"),
            Self::NonFinitePath => write!(f, "path contains a non-finite coordinate"),
            Self::InvalidPath { element, reason } => {
                write!(f, "invalid path element {element}: {reason}")
            }
            Self::NonFiniteTransform => write!(f, "transform contains a non-finite value"),
            Self::DegenerateTransform => write!(f, "transform collapses an axis"),
            Self::InvalidTolerance => write!(f, "tolerance must be finite and greater than zero"),
            Self::InvalidStrokeWidth => {
                write!(f, "stroke width must be finite and greater than zero")
            }
            Self::InvalidMiterLimit => {
                write!(f, "miter limit must be finite and at least one")
            }
            Self::InvalidGrid => write!(f, "grid size must be finite and greater than zero"),
            Self::OpenContour { element } => {
                write!(f, "subpath ending at element {element} is not closed")
            }
            Self::DegenerateContour { contour } => {
                write!(
                    f,
                    "flattened contour {contour} has no usable closed region on the requested grid"
                )
            }
            Self::EmptyResult => write!(f, "operation produced no closed region"),
            Self::AmbiguousParallel => write!(
                f,
                "parallel side could not be isolated without changing its endpoints"
            ),
            Self::Cancelled => write!(f, "geometry operation cancelled"),
            Self::UnsafeParallel { reason } => {
                write!(f, "parallel result has unresolved contacts: {reason}")
            }
            Self::ParallelCusp { source_segment } => write!(
                f,
                "The requested offset creates a cusp on source segment {}. Reduce the distance or choose the other side.",
                source_segment + 1
            ),
            Self::SelfIntersectingInput => write!(
                f,
                "open path crosses itself; split it or reduce the operation scope"
            ),
            Self::InvalidSeries => write!(
                f,
                "parallel series count and step must describe a finite non-empty series"
            ),
            Self::UnsupportedFillet { element } => write!(
                f,
                "fillet at element {element} is not a supported line-line corner"
            ),
            Self::FilletRadiusTooLarge { element } => write!(
                f,
                "fillet radius does not fit adjacent segments at element {element}"
            ),
            Self::PlanarOperation { reason } => write!(f, "planar operation failed: {reason}"),
            Self::InvalidResult { reason } => write!(f, "invalid geometry result: {reason}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BooleanOperation {
    Union,
    Difference,
    Intersection,
    Xor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanarOptions {
    /// Maximum deviation introduced while converting curves to line contours.
    pub flatten_tolerance_mm: f64,
    /// Explicit topology grid. This is operation precision, not document precision.
    pub grid_mm: f64,
}

impl Default for PlanarOptions {
    fn default() -> Self {
        Self {
            flatten_tolerance_mm: 0.001,
            grid_mm: 0.001,
        }
    }
}

impl std::error::Error for GeometryError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineJoin {
    Bevel,
    Miter,
    Round,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Square,
    Round,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffsetSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenCap {
    Straight,
    Round,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeriesOptions {
    pub first_distance_mm: f64,
    pub step_mm: f64,
    pub count: usize,
    pub side: OffsetSide,
    pub join: LineJoin,
    pub planar: PlanarOptions,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeOutlineOptions {
    pub width_mm: f64,
    pub tolerance_mm: f64,
    pub join: LineJoin,
    pub start_cap: LineCap,
    pub end_cap: LineCap,
    pub miter_limit: f64,
}

impl Default for StrokeOutlineOptions {
    fn default() -> Self {
        Self {
            width_mm: 1.0,
            tolerance_mm: 0.001,
            join: LineJoin::Round,
            start_cap: LineCap::Round,
            end_cap: LineCap::Round,
            miter_limit: 4.0,
        }
    }
}

/// Validate the structural and numerical invariants required by geometry services.
pub fn validate_path(path: &BezPath) -> Result<(), GeometryError> {
    if !path.is_finite() {
        return Err(GeometryError::NonFinitePath);
    }
    if path.is_empty() {
        return Err(GeometryError::EmptyPath);
    }

    let mut active_subpath = false;
    let mut has_segment = false;
    for (index, element) in path.elements().iter().enumerate() {
        match element {
            PathEl::MoveTo(_) => active_subpath = true,
            PathEl::LineTo(_) | PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                if !active_subpath {
                    return Err(GeometryError::InvalidPath {
                        element: index,
                        reason: "drawable element must follow MoveTo",
                    });
                }
                has_segment = true;
            }
            PathEl::ClosePath => {
                if !active_subpath {
                    return Err(GeometryError::InvalidPath {
                        element: index,
                        reason: "ClosePath must follow an open subpath",
                    });
                }
                active_subpath = false;
            }
        }
    }
    if !has_segment {
        return Err(GeometryError::EmptyPath);
    }
    Ok(())
}

/// Return an exact affine proposal while retaining the source path unchanged.
pub fn transform_path(
    path: &BezPath,
    transform: Affine,
) -> Result<GeometryProposal, GeometryError> {
    validate_path(path)?;
    let coefficients = transform.as_coeffs();
    if coefficients.iter().any(|value| !value.is_finite()) {
        return Err(GeometryError::NonFiniteTransform);
    }
    let determinant = coefficients[0] * coefficients[3] - coefficients[1] * coefficients[2];
    if determinant == 0.0 {
        return Err(GeometryError::DegenerateTransform);
    }

    let mut result = path.clone();
    result.apply_affine(transform);
    proposal(vec![result], 0.0, Vec::new())
}

/// Expand a path's centreline into a closed stroke envelope.
///
/// This is deliberately not a one-sided offset. Callers needing Offset semantics
/// must use the future fixed-grid planar service selected in ADR-008.
pub fn stroke_outline(
    path: &BezPath,
    options: StrokeOutlineOptions,
) -> Result<GeometryProposal, GeometryError> {
    validate_path(path)?;
    if !options.width_mm.is_finite() || options.width_mm <= 0.0 {
        return Err(GeometryError::InvalidStrokeWidth);
    }
    if !options.tolerance_mm.is_finite() || options.tolerance_mm <= 0.0 {
        return Err(GeometryError::InvalidTolerance);
    }
    if !options.miter_limit.is_finite() || options.miter_limit < 1.0 {
        return Err(GeometryError::InvalidMiterLimit);
    }

    let style = Stroke::new(options.width_mm)
        .with_join(match options.join {
            LineJoin::Bevel => Join::Bevel,
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
        })
        .with_miter_limit(options.miter_limit)
        .with_start_cap(map_cap(options.start_cap))
        .with_end_cap(map_cap(options.end_cap));
    let result = stroke(
        path.elements().iter().copied(),
        &style,
        &StrokeOpts::default(),
        options.tolerance_mm,
    );

    proposal(
        vec![result],
        options.tolerance_mm,
        vec![GeometryDiagnostic {
            code: "stroke-outline",
            message: "Result is a closed stroke envelope, not a one-sided offset".into(),
        }],
    )
}

/// Apply a Boolean operation to closed paths through an explicit fixed grid.
///
/// Curves are flattened only in the returned proposal. The source paths remain
/// untouched and the combined flatten/grid error is reported in `max_error_mm`.
pub fn boolean_closed(
    subject: &[BezPath],
    clip: &[BezPath],
    operation: BooleanOperation,
    options: PlanarOptions,
) -> Result<GeometryProposal, GeometryError> {
    validate_planar_options(options)?;
    if subject.is_empty() || clip.is_empty() {
        return Err(GeometryError::EmptyPath);
    }
    let subject_shapes = flatten_closed_paths(subject, options.flatten_tolerance_mm)?;
    let clip_shapes = flatten_closed_paths(clip, options.flatten_tolerance_mm)?;
    validate_contour_material(&subject_shapes, options.grid_mm, 0)?;
    let subject_contours = subject_shapes.iter().map(Vec::len).sum();
    validate_contour_material(&clip_shapes, options.grid_mm, subject_contours)?;
    let rule = match operation {
        BooleanOperation::Union => OverlayRule::Union,
        BooleanOperation::Difference => OverlayRule::Difference,
        BooleanOperation::Intersection => OverlayRule::Intersect,
        BooleanOperation::Xor => OverlayRule::Xor,
    };
    let scale = 1.0 / options.grid_mm;
    let result = subject_shapes
        .overlay_with_fixed_scale_as::<i64>(&clip_shapes, rule, FillRule::EvenOdd, scale)
        .map_err(|error| GeometryError::PlanarOperation {
            reason: format!("fixed-grid overlay rejected its coordinate range: {error:?}"),
        })?;
    planar_proposal(result, options, "fixed-grid-boolean")
}

/// Offset complete closed regions. Positive values grow material; negative values
/// inset it. A collapsed inset is an explicit error rather than an empty success.
pub fn offset_closed(
    paths: &[BezPath],
    distance_mm: f64,
    join: LineJoin,
    options: PlanarOptions,
) -> Result<GeometryProposal, GeometryError> {
    validate_planar_options(options)?;
    if !distance_mm.is_finite() || distance_mm == 0.0 {
        return Err(GeometryError::InvalidStrokeWidth);
    }
    if paths.is_empty() {
        return Err(GeometryError::EmptyPath);
    }
    let shapes = flatten_closed_paths(paths, options.flatten_tolerance_mm)?;
    let angular_step = round_step(distance_mm.abs(), options.flatten_tolerance_mm);
    let overlay_join = match join {
        LineJoin::Bevel => OverlayJoin::Bevel,
        // The angular parameter is a minimum interior angle, not Kurbo's miter ratio.
        LineJoin::Miter => OverlayJoin::Miter(0.01 * core::f64::consts::PI),
        LineJoin::Round => OverlayJoin::Round(angular_step),
    };
    let result = closed_offset::outline(&shapes, distance_mm, &overlay_join, options.grid_mm)?;
    planar_proposal(result, options, "fixed-grid-offset")
}

/// Build a complete closed contour around an open path, with straight or round ends.
pub fn close_open_offset(
    path: &BezPath,
    distance_mm: f64,
    join: LineJoin,
    cap: OpenCap,
    options: PlanarOptions,
) -> Result<GeometryProposal, GeometryError> {
    validate_planar_options(options)?;
    if !distance_mm.is_finite() || distance_mm <= 0.0 {
        return Err(GeometryError::InvalidStrokeWidth);
    }
    let points = flatten_single_open(path, options.flatten_tolerance_mm)?;
    let style = overlay_stroke_style(distance_mm, join, cap, options);
    let result = points
        .stroke_fixed_scale_as::<i64>(style, false, 1.0 / options.grid_mm)
        .map_err(|error| GeometryError::PlanarOperation {
            reason: format!("fixed-grid open contour rejected its coordinate range: {error:?}"),
        })?;
    planar_proposal(result, options, "fixed-grid-open-contour")
}

/// Produce a bounded set of equal-step parallels. The whole series fails if any
/// member cannot be resolved; callers never receive a partial series.
pub fn parallel_series(
    path: &BezPath,
    series: SeriesOptions,
) -> Result<GeometryProposal, GeometryError> {
    validate_planar_options(series.planar)?;
    if series.count == 0
        || series.count > 10_000
        || !series.first_distance_mm.is_finite()
        || series.first_distance_mm <= 0.0
        || !series.step_mm.is_finite()
        || series.step_mm < 0.0
    {
        return Err(GeometryError::InvalidSeries);
    }
    let final_distance =
        series.first_distance_mm + series.step_mm * series.count.saturating_sub(1) as f64;
    if !final_distance.is_finite() {
        return Err(GeometryError::InvalidSeries);
    }

    let mut paths = Vec::with_capacity(series.count);
    for index in 0..series.count {
        let distance = series.first_distance_mm + series.step_mm * index as f64;
        let result = parallel_open(path, distance, series.side, series.join, series.planar)?;
        paths.extend(result.paths);
    }
    proposal(
        paths,
        series.planar.flatten_tolerance_mm,
        vec![GeometryDiagnostic {
            code: "bezier-parallel-series",
            message: format!(
                "{} complete parallels; final distance {:.6} mm",
                series.count, final_distance
            ),
        }],
    )
}

/// Round every eligible corner in a single line-only subpath while retaining exact
/// source lines between corners. Circular fillets are emitted as tolerance-bounded
/// cubic Bézier segments.
pub fn fillet_line_corners(
    path: &BezPath,
    radius_mm: f64,
    tolerance_mm: f64,
) -> Result<GeometryProposal, GeometryError> {
    validate_path(path)?;
    if !radius_mm.is_finite() || radius_mm <= 0.0 {
        return Err(GeometryError::InvalidStrokeWidth);
    }
    if !tolerance_mm.is_finite() || tolerance_mm <= 0.0 {
        return Err(GeometryError::InvalidTolerance);
    }
    let (points, closed) = line_subpath(path)?;
    let minimum = if closed { 3 } else { 2 };
    if points.len() < minimum {
        return Err(GeometryError::EmptyPath);
    }

    let fillets: Vec<Option<Fillet>> = (0..points.len())
        .map(|index| {
            if !closed && (index == 0 || index + 1 == points.len()) {
                Ok(None)
            } else {
                let previous = points[(index + points.len() - 1) % points.len()];
                let next = points[(index + 1) % points.len()];
                make_fillet(previous, points[index], next, radius_mm, index)
            }
        })
        .collect::<Result<_, _>>()?;

    let mut result = BezPath::new();
    if closed {
        let first = fillets[0]
            .as_ref()
            .ok_or(GeometryError::UnsupportedFillet { element: 0 })?;
        result.move_to(first.exit);
        for (index, fillet) in fillets.iter().enumerate().skip(1) {
            let fillet = fillet
                .as_ref()
                .ok_or(GeometryError::UnsupportedFillet { element: index })?;
            result.line_to(fillet.entry);
            append_arc(&mut result, fillet, tolerance_mm);
        }
        result.line_to(first.entry);
        append_arc(&mut result, first, tolerance_mm);
        result.close_path();
    } else {
        result.move_to(points[0]);
        for (index, fillet) in fillets.iter().enumerate().take(points.len() - 1).skip(1) {
            let fillet = fillet
                .as_ref()
                .ok_or(GeometryError::UnsupportedFillet { element: index })?;
            result.line_to(fillet.entry);
            append_arc(&mut result, fillet, tolerance_mm);
        }
        result.line_to(points[points.len() - 1]);
    }
    proposal(
        vec![result],
        tolerance_mm,
        vec![GeometryDiagnostic {
            code: "analytic-line-fillet",
            message: format!("Circular fillets approximated by cubics within {tolerance_mm:.6} mm"),
        }],
    )
}

fn overlay_stroke_style(
    distance: f64,
    join: LineJoin,
    cap: OpenCap,
    options: PlanarOptions,
) -> StrokeStyle<[f64; 2]> {
    let angle = round_step(distance, options.flatten_tolerance_mm);
    let join = match join {
        LineJoin::Bevel => OverlayJoin::Bevel,
        LineJoin::Miter => OverlayJoin::Miter(0.01 * core::f64::consts::PI),
        LineJoin::Round => OverlayJoin::Round(angle),
    };
    let cap = match cap {
        OpenCap::Straight => OverlayCap::Butt,
        OpenCap::Round => OverlayCap::Round(angle),
    };
    StrokeStyle::new(2.0 * distance)
        .line_join(join)
        .start_cap(cap.clone())
        .end_cap(cap)
        .math(MathMode::Float)
}

fn flatten_single_open(path: &BezPath, tolerance: f64) -> Result<Vec<[f64; 2]>, GeometryError> {
    validate_path(path)?;
    let mut points = Vec::new();
    let mut moves = 0usize;
    let mut closed = false;
    kurbo::flatten(
        path.elements().iter().copied(),
        tolerance,
        |element| match element {
            PathEl::MoveTo(point) => {
                moves += 1;
                points.push([point.x, point.y]);
            }
            PathEl::LineTo(point) => points.push([point.x, point.y]),
            PathEl::ClosePath => closed = true,
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => unreachable!("kurbo flatten emits lines"),
        },
    );
    points.dedup();
    if closed || moves != 1 {
        return Err(GeometryError::InvalidPath {
            element: 0,
            reason: "open-path service requires exactly one unclosed subpath",
        });
    }
    if points.len() < 2 {
        return Err(GeometryError::EmptyPath);
    }
    if polyline_self_intersects(&points) {
        return Err(GeometryError::SelfIntersectingInput);
    }
    Ok(points)
}

fn polyline_self_intersects(points: &[[f64; 2]]) -> bool {
    if points.len() < 4 {
        return false;
    }
    for first in 0..points.len() - 1 {
        for second in first + 2..points.len() - 1 {
            if segments_intersect(
                points[first],
                points[first + 1],
                points[second],
                points[second + 1],
            ) {
                return true;
            }
        }
    }
    false
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let on_segment = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        q[0] >= p[0].min(r[0])
            && q[0] <= p[0].max(r[0])
            && q[1] >= p[1].min(r[1])
            && q[1] <= p[1].max(r[1])
    };
    let ab_c = orient(a, b, c);
    let ab_d = orient(a, b, d);
    let cd_a = orient(c, d, a);
    let cd_b = orient(c, d, b);
    if ab_c.signum() != ab_d.signum() && cd_a.signum() != cd_b.signum() {
        return true;
    }
    (ab_c == 0.0 && on_segment(a, c, b))
        || (ab_d == 0.0 && on_segment(a, d, b))
        || (cd_a == 0.0 && on_segment(c, a, d))
        || (cd_b == 0.0 && on_segment(c, b, d))
}

#[derive(Clone, Copy, Debug)]
struct Fillet {
    entry: Point,
    exit: Point,
    center: Point,
    sweep: f64,
}

fn line_subpath(path: &BezPath) -> Result<(Vec<Point>, bool), GeometryError> {
    let mut points = Vec::new();
    let mut closed = false;
    for (index, element) in path.elements().iter().enumerate() {
        match *element {
            PathEl::MoveTo(point) if index == 0 => points.push(point),
            PathEl::LineTo(point) => points.push(point),
            PathEl::ClosePath if index + 1 == path.elements().len() => closed = true,
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                return Err(GeometryError::UnsupportedFillet { element: index });
            }
            _ => {
                return Err(GeometryError::InvalidPath {
                    element: index,
                    reason: "fillet service requires one line-only subpath",
                });
            }
        }
    }
    Ok((points, closed))
}

fn make_fillet(
    previous: Point,
    corner: Point,
    next: Point,
    radius: f64,
    element: usize,
) -> Result<Option<Fillet>, GeometryError> {
    let to_previous = previous - corner;
    let to_next = next - corner;
    let previous_length = to_previous.hypot();
    let next_length = to_next.hypot();
    if previous_length == 0.0 || next_length == 0.0 {
        return Err(GeometryError::UnsupportedFillet { element });
    }
    let u_previous = to_previous / previous_length;
    let u_next = to_next / next_length;
    let cosine = u_previous.dot(u_next).clamp(-1.0, 1.0);
    let angle = cosine.acos();
    if (core::f64::consts::PI - angle).abs() <= 1e-12 {
        return Ok(None);
    }
    if angle <= 1e-9 {
        return Err(GeometryError::UnsupportedFillet { element });
    }
    let tangent_distance = radius / (angle / 2.0).tan();
    if tangent_distance >= previous_length || tangent_distance >= next_length {
        return Err(GeometryError::FilletRadiusTooLarge { element });
    }
    let bisector = (u_previous + u_next).normalize();
    let center_distance = radius / (angle / 2.0).sin();
    let center = corner + bisector * center_distance;
    let entry = corner + u_previous * tangent_distance;
    let exit = corner + u_next * tangent_distance;
    let start = (entry - center).atan2();
    let end = (exit - center).atan2();
    let cross = (-u_previous).cross(u_next);
    let sweep = signed_sweep(start, end, cross.signum());
    Ok(Some(Fillet {
        entry,
        exit,
        center,
        sweep,
    }))
}

fn signed_sweep(start: f64, end: f64, sign: f64) -> f64 {
    let mut delta = end - start;
    if sign >= 0.0 {
        while delta < 0.0 {
            delta += 2.0 * core::f64::consts::PI;
        }
    } else {
        while delta > 0.0 {
            delta -= 2.0 * core::f64::consts::PI;
        }
    }
    delta
}

fn append_arc(path: &mut BezPath, fillet: &Fillet, tolerance: f64) {
    let start_angle = (fillet.entry - fillet.center).atan2();
    let radius = (fillet.entry - fillet.center).hypot();
    path.extend(
        Arc::new(
            fillet.center,
            Vec2::new(radius, radius),
            start_angle,
            fillet.sweep,
            0.0,
        )
        // Kurbo notes a slight possible underestimate around quadrants. Use a
        // four-times tighter internal request while reporting the caller bound.
        .append_iter(tolerance / 4.0),
    );
}

fn validate_planar_options(options: PlanarOptions) -> Result<(), GeometryError> {
    if !options.flatten_tolerance_mm.is_finite() || options.flatten_tolerance_mm <= 0.0 {
        return Err(GeometryError::InvalidTolerance);
    }
    if !options.grid_mm.is_finite()
        || options.grid_mm <= 0.0
        || !(1.0 / options.grid_mm).is_finite()
    {
        return Err(GeometryError::InvalidGrid);
    }
    Ok(())
}

type OverlayShapes = Vec<Vec<Vec<[f64; 2]>>>;

/// Admit each selected contour before the combined operation can discard it.
/// Algebraic area is deliberately not used: an even-odd bow-tie can have zero
/// signed area while still enclosing two valid regions. Preflight results are
/// discarded; the actual operation retains the original flattened coordinates.
fn validate_contour_material(
    shapes: &OverlayShapes,
    grid_mm: f64,
    first_index: usize,
) -> Result<(), GeometryError> {
    for (index, contour) in shapes.iter().flatten().enumerate() {
        let material = contour
            .overlay_with_fixed_scale_as::<i64>(
                contour,
                OverlayRule::Union,
                FillRule::EvenOdd,
                1.0 / grid_mm,
            )
            .map_err(|error| GeometryError::PlanarOperation {
                reason: format!(
                    "fixed-grid contour admission rejected its coordinate range: {error:?}"
                ),
            })?;
        if material.is_empty() {
            return Err(GeometryError::DegenerateContour {
                contour: first_index + index,
            });
        }
    }
    Ok(())
}

fn flatten_closed_paths(
    paths: &[BezPath],
    tolerance_mm: f64,
) -> Result<OverlayShapes, GeometryError> {
    let mut shapes = Vec::with_capacity(paths.len());
    let mut contour_index = 0;
    for path in paths {
        validate_path(path)?;
        let mut contours: Vec<Vec<[f64; 2]>> = Vec::new();
        let mut current: Option<Vec<[f64; 2]>> = None;
        let mut element_index: usize = 0;
        kurbo::flatten(path.elements().iter().copied(), tolerance_mm, |element| {
            element_index += 1;
            match element {
                PathEl::MoveTo(point) => {
                    if let Some(contour) = current.take() {
                        contours.push(contour);
                    }
                    current = Some(vec![[point.x, point.y]]);
                }
                PathEl::LineTo(point) => {
                    if let Some(contour) = &mut current {
                        contour.push([point.x, point.y]);
                    }
                }
                PathEl::ClosePath => {
                    if let Some(contour) = current.take() {
                        contours.push(contour);
                    }
                }
                PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                    unreachable!("kurbo flatten emits lines")
                }
            }
        });
        if current.is_some() {
            return Err(GeometryError::OpenContour {
                element: element_index.saturating_sub(1),
            });
        }
        for contour in &mut contours {
            if contour.len() > 1 && contour.first() == contour.last() {
                contour.pop();
            }
            contour.dedup();
            if contour.len() < 3 {
                return Err(GeometryError::DegenerateContour {
                    contour: contour_index,
                });
            }
            contour_index += 1;
        }
        if contours.is_empty() {
            return Err(GeometryError::EmptyPath);
        }
        shapes.push(contours);
    }
    Ok(shapes)
}

fn planar_proposal(
    shapes: OverlayShapes,
    options: PlanarOptions,
    diagnostic_code: &'static str,
) -> Result<GeometryProposal, GeometryError> {
    if shapes.is_empty() {
        return Err(GeometryError::EmptyResult);
    }
    let mut paths = Vec::with_capacity(shapes.len());
    for shape in shapes {
        let mut path = BezPath::new();
        for contour in shape {
            if contour.len() < 3 {
                return Err(GeometryError::InvalidResult {
                    reason: "topology engine returned a degenerate contour",
                });
            }
            path.move_to((contour[0][0], contour[0][1]));
            for point in &contour[1..] {
                path.line_to((point[0], point[1]));
            }
            path.close_path();
        }
        paths.push(path);
    }
    let grid_radius = options.grid_mm * core::f64::consts::SQRT_2 / 2.0;
    proposal(
        paths,
        options.flatten_tolerance_mm + grid_radius,
        vec![GeometryDiagnostic {
            code: diagnostic_code,
            message: format!(
                "Curves flattened to {:.6} mm and topology quantized to a {:.6} mm grid",
                options.flatten_tolerance_mm, options.grid_mm
            ),
        }],
    )
}

fn round_step(radius: f64, tolerance: f64) -> f64 {
    let cosine = (1.0 - tolerance.min(radius) / radius).clamp(-1.0, 1.0);
    (2.0 * cosine.acos()).clamp(0.01 * core::f64::consts::PI, 0.25 * core::f64::consts::PI)
}

fn map_cap(cap: LineCap) -> Cap {
    match cap {
        LineCap::Butt => Cap::Butt,
        LineCap::Square => Cap::Square,
        LineCap::Round => Cap::Round,
    }
}

fn proposal(
    paths: Vec<BezPath>,
    max_error_mm: f64,
    diagnostics: Vec<GeometryDiagnostic>,
) -> Result<GeometryProposal, GeometryError> {
    if paths.is_empty() {
        return Err(GeometryError::InvalidResult {
            reason: "no output path",
        });
    }
    for path in &paths {
        validate_path(path).map_err(|_| GeometryError::InvalidResult {
            reason: "output path failed validation",
        })?;
    }

    let mut bounds = paths[0].bounding_box();
    for path in &paths[1..] {
        bounds = bounds.union(path.bounding_box());
    }
    if !max_error_mm.is_finite() || max_error_mm < 0.0 || !rect_is_finite(bounds) {
        return Err(GeometryError::InvalidResult {
            reason: "non-finite bounds or error metadata",
        });
    }
    Ok(GeometryProposal {
        paths,
        bounds,
        max_error_mm,
        diagnostics,
    })
}

fn rect_is_finite(rect: Rect) -> bool {
    [rect.x0, rect.y0, rect.x1, rect.y1]
        .iter()
        .all(|value| value.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Point;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn extracted_parallel_resolves_interior_crossing_and_keeps_regular_u_curves() {
        let mut source = BezPath::new();
        source.move_to((30., 30.));
        source.curve_to((30., 40.), (40., 40.), (40., 30.));
        let before = source.clone();
        for side in [OffsetSide::Left, OffsetSide::Right] {
            let valid = parallel_open(&source, 2., side, LineJoin::Round, PlanarOptions::default())
                .unwrap();
            assert_eq!(valid.paths.len(), 1);
        }
        let resolved = parallel_open(
            &source,
            4.,
            OffsetSide::Right,
            LineJoin::Round,
            PlanarOptions::default(),
        )
        .unwrap();
        crate::path_contacts::validate_compound(&resolved.paths, 0.001, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(
            resolved.paths[0].elements()[0].end_point(),
            Some(Point::new(34., 30.))
        );
        assert_eq!(
            resolved.paths[0]
                .elements()
                .last()
                .and_then(PathEl::end_point),
            Some(Point::new(36., 30.))
        );
        assert_eq!(source, before);
        assert_eq!(
            parallel_open_cancellable(
                &source,
                2.,
                OffsetSide::Left,
                LineJoin::Round,
                PlanarOptions::default(),
                &AtomicBool::new(true)
            ),
            Err(GeometryError::Cancelled)
        );
    }

    fn mixed_path() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((1.0, 2.0));
        path.line_to((3.0, 4.0));
        path.quad_to((5.0, 7.0), (8.0, 9.0));
        path.curve_to((9.0, 10.0), (11.0, 12.0), (13.0, 14.0));
        path.close_path();
        path
    }

    #[test]
    fn affine_transform_is_exact_and_does_not_mutate_source() {
        let source = mixed_path();
        let before = source.clone();
        let result = transform_path(&source, Affine::translate((10.0, -2.0))).unwrap();

        assert_eq!(source, before);
        assert_eq!(result.max_error_mm, 0.0);
        assert_eq!(result.paths[0].elements().len(), source.elements().len());
        assert_eq!(
            result.paths[0].elements()[0],
            PathEl::MoveTo(Point::new(11.0, 0.0))
        );
        assert!(matches!(result.paths[0].elements()[2], PathEl::QuadTo(..)));
        assert!(matches!(result.paths[0].elements()[3], PathEl::CurveTo(..)));
        assert_eq!(result.paths[0].elements()[4], PathEl::ClosePath);
    }

    #[test]
    fn invalid_input_and_transform_are_rejected_atomically() {
        let source = mixed_path();
        let before = source.clone();
        assert_eq!(
            transform_path(&source, Affine::scale_non_uniform(0.0, 1.0)),
            Err(GeometryError::DegenerateTransform)
        );
        assert_eq!(source, before);

        let malformed = BezPath::from_vec(vec![
            PathEl::MoveTo(Point::new(0.0, 0.0)),
            PathEl::ClosePath,
            PathEl::LineTo(Point::new(1.0, 2.0)),
        ]);
        assert!(matches!(
            validate_path(&malformed),
            Err(GeometryError::InvalidPath { element: 2, .. })
        ));

        let mut non_finite = BezPath::new();
        non_finite.move_to((0.0, 0.0));
        non_finite.line_to((f64::NAN, 1.0));
        assert_eq!(
            validate_path(&non_finite),
            Err(GeometryError::NonFinitePath)
        );
    }

    #[test]
    fn stroke_outline_caps_change_bounds_and_report_tolerance() {
        let mut line = BezPath::new();
        line.move_to((0.0, 0.0));
        line.line_to((10.0, 0.0));
        let source = line.clone();
        let common = StrokeOutlineOptions {
            width_mm: 2.0,
            tolerance_mm: 0.0005,
            join: LineJoin::Round,
            start_cap: LineCap::Butt,
            end_cap: LineCap::Butt,
            miter_limit: 4.0,
        };

        let butt = stroke_outline(&line, common).unwrap();
        let round = stroke_outline(
            &line,
            StrokeOutlineOptions {
                start_cap: LineCap::Round,
                end_cap: LineCap::Round,
                ..common
            },
        )
        .unwrap();
        assert_eq!(line, source);
        assert_eq!(butt.max_error_mm, common.tolerance_mm);
        assert!((butt.bounds.x0 - 0.0).abs() <= common.tolerance_mm);
        assert!((butt.bounds.x1 - 10.0).abs() <= common.tolerance_mm);
        assert!(round.bounds.x0 < -0.99);
        assert!(round.bounds.x1 > 10.99);
        let elements = round.paths[0].elements();
        let PathEl::MoveTo(start) = elements[0] else {
            unreachable!()
        };
        let end = elements.last().and_then(PathEl::end_point).unwrap();
        assert!((start - end).hypot() <= common.tolerance_mm);
    }

    #[test]
    fn closed_rectangle_outline_is_finite_and_closed() {
        let path = Rect::new(2.0, 3.0, 12.0, 8.0).to_path(0.001);
        let result = stroke_outline(
            &path,
            StrokeOutlineOptions {
                width_mm: 2.0,
                tolerance_mm: 0.001,
                join: LineJoin::Miter,
                start_cap: LineCap::Square,
                end_cap: LineCap::Square,
                miter_limit: 4.0,
            },
        )
        .unwrap();
        assert!(rect_is_finite(result.bounds));
        assert!(result.bounds.x0 <= 1.001 && result.bounds.x1 >= 12.999);
        assert!(
            result.paths[0]
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::ClosePath))
                .count()
                >= 2
        );
    }

    #[test]
    fn invalid_stroke_settings_are_explicit() {
        let mut line = BezPath::new();
        line.move_to((0.0, 0.0));
        line.line_to((1.0, 0.0));

        for (options, expected) in [
            (
                StrokeOutlineOptions {
                    width_mm: 0.0,
                    ..Default::default()
                },
                GeometryError::InvalidStrokeWidth,
            ),
            (
                StrokeOutlineOptions {
                    tolerance_mm: f64::INFINITY,
                    ..Default::default()
                },
                GeometryError::InvalidTolerance,
            ),
            (
                StrokeOutlineOptions {
                    miter_limit: 0.5,
                    ..Default::default()
                },
                GeometryError::InvalidMiterLimit,
            ),
        ] {
            assert_eq!(stroke_outline(&line, options), Err(expected));
        }
    }

    fn area(proposal: &GeometryProposal) -> f64 {
        proposal.paths.iter().map(Shape::area).sum::<f64>().abs()
    }

    #[test]
    fn fixed_grid_booleans_cover_all_operations_without_source_mutation() {
        let left = Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.001);
        let right = Rect::new(5.0, 0.0, 15.0, 10.0).to_path(0.001);
        let left_before = left.clone();
        let options = PlanarOptions::default();

        for (operation, expected_area) in [
            (BooleanOperation::Union, 150.0),
            (BooleanOperation::Difference, 50.0),
            (BooleanOperation::Intersection, 50.0),
            (BooleanOperation::Xor, 100.0),
        ] {
            let result = boolean_closed(
                core::slice::from_ref(&left),
                core::slice::from_ref(&right),
                operation,
                options,
            )
            .unwrap();
            assert!((area(&result) - expected_area).abs() <= 0.02);
            assert_eq!(
                result.max_error_mm,
                options.flatten_tolerance_mm + options.grid_mm * core::f64::consts::SQRT_2 / 2.0
            );
        }
        assert_eq!(left, left_before);
    }

    #[test]
    fn mixed_boolean_input_never_silently_drops_a_collinear_contour() {
        let valid = Rect::new(0., 0., 14., 12.).to_path(0.001);
        let mut invalid = BezPath::new();
        invalid.move_to((60., 70.));
        invalid.line_to((72., 70.));
        invalid.line_to((84., 70.));
        invalid.close_path();
        let before = invalid.clone();
        for operation in [
            BooleanOperation::Union,
            BooleanOperation::Difference,
            BooleanOperation::Intersection,
            BooleanOperation::Xor,
        ] {
            for (subject, clip, index) in [
                (vec![invalid.clone()], vec![valid.clone()], 0),
                (vec![valid.clone()], vec![invalid.clone()], 1),
            ] {
                assert_eq!(
                    boolean_closed(&subject, &clip, operation, PlanarOptions::default()),
                    Err(GeometryError::DegenerateContour { contour: index })
                );
            }
        }
        assert_eq!(invalid, before);
        let mut compound = valid.clone();
        compound.extend(invalid.elements().iter().copied());
        assert_eq!(
            offset_closed(&[compound], 1., LineJoin::Round, PlanarOptions::default()),
            Err(GeometryError::DegenerateContour { contour: 1 })
        );
    }

    #[test]
    fn zero_signed_area_even_odd_bow_tie_remains_valid_material() {
        let mut bow_tie = BezPath::new();
        bow_tie.move_to((0., 0.));
        bow_tie.line_to((10., 10.));
        bow_tie.line_to((0., 10.));
        bow_tie.line_to((10., 0.));
        bow_tie.close_path();
        assert_eq!(bow_tie.area(), 0.);
        let disjoint = Rect::new(20., 0., 30., 10.).to_path(0.001);
        let result = boolean_closed(
            &[bow_tie],
            &[disjoint],
            BooleanOperation::Union,
            PlanarOptions::default(),
        )
        .unwrap();
        assert!((area(&result) - 150.).abs() < 0.001);
    }

    #[test]
    fn contour_collapsing_on_requested_grid_is_not_ignored_in_union() {
        let tiny = Rect::new(0., 0., 0.00001, 0.00001).to_path(0.000001);
        let valid = Rect::new(10., 10., 20., 20.).to_path(0.001);
        assert!(matches!(
            boolean_closed(
                &[tiny],
                &[valid],
                BooleanOperation::Union,
                PlanarOptions::default()
            ),
            Err(GeometryError::DegenerateContour { .. })
        ));
    }

    #[test]
    fn difference_retains_hole_and_concave_offset_is_valid() {
        let outer = Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.001);
        let hole = Rect::new(4.0, 4.0, 6.0, 6.0).to_path(0.001);
        let ring = boolean_closed(
            core::slice::from_ref(&outer),
            core::slice::from_ref(&hole),
            BooleanOperation::Difference,
            PlanarOptions::default(),
        )
        .unwrap();
        assert!((area(&ring) - 96.0).abs() <= 0.02);
        assert_eq!(
            ring.paths[0]
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::ClosePath))
                .count(),
            2
        );

        let mut concave = BezPath::new();
        concave.move_to((0.0, 0.0));
        for point in [
            (10.0, 0.0),
            (10.0, 4.0),
            (4.0, 4.0),
            (4.0, 10.0),
            (0.0, 10.0),
        ] {
            concave.line_to(point);
        }
        concave.close_path();
        let expanded = offset_closed(
            core::slice::from_ref(&concave),
            0.5,
            LineJoin::Bevel,
            PlanarOptions::default(),
        )
        .unwrap();
        assert!(area(&expanded) > concave.area().abs());
        assert!(expanded.bounds.x0 < -0.49 && expanded.bounds.y0 < -0.49);
    }

    #[test]
    fn boolean_union_preserves_an_island_inside_a_curved_hole() {
        let options = PlanarOptions::default();
        let arc_tolerance = 0.0001;
        let mut ring = Rect::new(-20., -20., 20., 20.).to_path(arc_tolerance);
        let hole = kurbo::Circle::new((0., 0.), 10.).to_path(arc_tolerance);
        ring.extend(hole.elements().iter().copied());
        let island = Rect::new(-2., -2., 2., 2.).to_path(arc_tolerance);
        let sources = (ring.clone(), island.clone());

        let result = boolean_closed(
            std::slice::from_ref(&ring),
            std::slice::from_ref(&island),
            BooleanOperation::Union,
            options,
        )
        .unwrap();

        let expected = 1600. - 100. * core::f64::consts::PI + 16.;
        let error = result.max_error_mm + arc_tolerance;
        let area_limit = core::f64::consts::PI * error * (20. + error);
        assert!((area(&result) - expected).abs() <= area_limit);
        assert_eq!(result.paths.len(), 2);
        for (point, material) in [((0., 0.), true), ((6., 0.), false), ((18., 0.), true)] {
            assert_eq!(
                result.paths.iter().any(|p| p.contains(point.into())),
                material
            );
        }
        assert_eq!((ring, island), sources);
    }

    #[test]
    fn closed_offset_keeps_disjoint_regions_with_opposite_winding() {
        let left = Rect::new(0., 0., 10., 10.).to_path(0.001);
        let right = Rect::new(30., 2., 43., 9.)
            .to_path(0.001)
            .reverse_subpaths();
        let paths = [left, right];
        let original = paths.clone();
        let result = offset_closed(&paths, 1., LineJoin::Miter, PlanarOptions::default()).unwrap();

        assert_eq!(result.paths.len(), 2);
        assert!((area(&result) - (12. * 12. + 15. * 9.)).abs() <= 0.01);
        assert_eq!(result.bounds, Rect::new(-1., -1., 44., 11.));
        assert_eq!(paths, original);
    }

    #[test]
    fn closed_offset_preserves_the_hole_of_a_reflected_compound() {
        let mut ring = Rect::new(-10., -10., 10., 10.).to_path(0.001);
        let hole = Rect::new(2., -3., 6., 3.).to_path(0.001).reverse_subpaths();
        ring.extend(hole.elements().iter().copied());
        let mirrored = Affine::scale_non_uniform(-1., 1.) * ring;
        let before = mirrored.clone();

        let result = offset_closed(
            std::slice::from_ref(&mirrored),
            1.,
            LineJoin::Miter,
            PlanarOptions::default(),
        )
        .unwrap();

        assert_eq!(result.bounds, Rect::new(-11., -11., 11., 11.));
        assert_eq!(result.paths.len(), 1);
        assert!((area(&result) - (22. * 22. - 2. * 4.)).abs() <= 0.01);
        assert!(!result.paths[0].contains(Point::new(-4., 0.)));
        assert!(result.paths[0].contains(Point::new(4., 0.)));
        assert_eq!(mirrored, before);
    }

    #[test]
    fn closed_offset_keeps_both_lobes_of_a_crossing_contour() {
        let mut crossing = BezPath::new();
        crossing.move_to((0., 0.));
        crossing.line_to((10., 10.));
        crossing.line_to((0., 10.));
        crossing.line_to((10., 0.));
        crossing.close_path();
        let before = crossing.clone();
        let result = offset_closed(
            std::slice::from_ref(&crossing),
            -0.5,
            LineJoin::Miter,
            PlanarOptions::default(),
        )
        .unwrap();

        let inradius = 5. * (core::f64::consts::SQRT_2 - 1.);
        let expected_area = 50. * ((inradius - 0.5) / inradius).powi(2);
        assert_eq!(result.paths.len(), 2);
        assert!((area(&result) - expected_area).abs() <= 0.08);
        assert!(!result.paths.iter().any(|p| p.contains(Point::new(5., 5.))));
        assert_eq!(crossing, before);
    }

    #[test]
    fn closed_operations_report_a_combined_range_outside_the_fixed_grid() {
        let origin = Rect::new(0., 0., 10., 10.).to_path(0.001);
        let far = Rect::new(1e16, 0., 1e16 + 12., 10.).to_path(0.001);
        let paths = [origin, far];
        let before = paths.clone();
        let options = PlanarOptions::default();

        let result = boolean_closed(&paths[..1], &paths[1..], BooleanOperation::Union, options);
        assert!(matches!(result, Err(GeometryError::PlanarOperation { .. })));
        let result = offset_closed(&paths, 1., LineJoin::Miter, options);
        assert!(matches!(result, Err(GeometryError::PlanarOperation { .. })));
        assert_eq!(paths, before);
    }

    #[test]
    fn closed_offset_preserves_the_previous_grid_for_oriented_material() {
        use i_overlay::mesh::float::{outline::offset::OutlineOffset, style::OutlineStyle};

        let options = PlanarOptions::default();
        let outer = Rect::new(0.1234, 0.4321, 30.5556, 24.4153).to_path(0.001);
        let hole = Rect::new(6.2345, 4.2345, 14.4321, 15.6754)
            .to_path(0.001)
            .reverse_subpaths();
        let mut ring = outer;
        ring.extend(hole.elements().iter().copied());
        let curved_region = kurbo::Circle::new((52.1357, 11.3791), 8.25).to_path(0.0001);
        let sources = [ring, curved_region];
        let shapes = flatten_closed_paths(&sources, options.flatten_tolerance_mm).unwrap();
        for distance in [0.875, -0.875] {
            for (join, previous_join) in [
                (LineJoin::Bevel, OverlayJoin::Bevel),
                (
                    LineJoin::Miter,
                    OverlayJoin::Miter(0.01 * core::f64::consts::PI),
                ),
                (
                    LineJoin::Round,
                    OverlayJoin::Round(round_step(0.875, options.flatten_tolerance_mm)),
                ),
            ] {
                let style = OutlineStyle::new(distance).line_join(previous_join);
                let previous = shapes
                    .outline_fixed_scale(&style, 1. / options.grid_mm)
                    .unwrap();
                let expected = planar_proposal(previous, options, "fixed-grid-offset").unwrap();
                assert_eq!(
                    offset_closed(&sources, distance, join, options).unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn closed_offset_rejects_a_compound_with_no_material_atomically() {
        let valid = Rect::new(0., 0., 12., 12.).to_path(0.001);
        let mut cancelled = Rect::new(30., 0., 40., 10.).to_path(0.001);
        cancelled.extend(cancelled.reverse_subpaths().elements().iter().copied());
        let result = offset_closed(
            &[valid, cancelled],
            1.,
            LineJoin::Bevel,
            PlanarOptions::default(),
        );
        assert!(
            matches!(result, Err(GeometryError::PlanarOperation { reason })
            if reason.contains("compound 1 has no material"))
        );
    }

    #[test]
    fn collapsed_inset_and_open_contours_fail_explicitly() {
        let square = Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.001);
        assert_eq!(
            offset_closed(
                core::slice::from_ref(&square),
                -6.0,
                LineJoin::Round,
                PlanarOptions::default(),
            ),
            Err(GeometryError::EmptyResult)
        );

        let mut open = BezPath::new();
        open.move_to((0.0, 0.0));
        open.line_to((10.0, 0.0));
        assert!(matches!(
            offset_closed(&[open], 1.0, LineJoin::Round, PlanarOptions::default(),),
            Err(GeometryError::OpenContour { .. })
        ));
    }

    fn horizontal_line() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        path
    }

    #[test]
    fn open_parallel_preserves_expected_endpoints_on_both_sides() {
        let source = horizontal_line();
        let before = source.clone();
        for (side, expected_y) in [(OffsetSide::Left, 1.0), (OffsetSide::Right, -1.0)] {
            let result = parallel_open(
                &source,
                1.0,
                side,
                LineJoin::Round,
                PlanarOptions::default(),
            )
            .unwrap();
            let elements = result.paths[0].elements();
            let PathEl::MoveTo(start) = elements[0] else {
                unreachable!()
            };
            let end = elements.last().and_then(PathEl::end_point).unwrap();
            assert!((start.x - 0.0).abs() <= 0.002 && (start.y - expected_y).abs() <= 0.002);
            assert!((end.x - 10.0).abs() <= 0.002 && (end.y - expected_y).abs() <= 0.002);
        }
        assert_eq!(source, before);
    }

    #[test]
    fn curved_parallel_respects_declared_endpoint_and_error_contract() {
        let mut curve = BezPath::new();
        curve.move_to((0.0, 0.0));
        curve.curve_to((3.0, 0.0), (7.0, 5.0), (10.0, 5.0));
        let options = PlanarOptions {
            flatten_tolerance_mm: 0.0005,
            grid_mm: 0.001,
        };
        let result =
            parallel_open(&curve, 1.0, OffsetSide::Left, LineJoin::Round, options).unwrap();
        assert_eq!(result.max_error_mm, options.flatten_tolerance_mm);
        let PathEl::MoveTo(start) = result.paths[0].elements()[0] else {
            unreachable!()
        };
        let end = result.paths[0]
            .elements()
            .last()
            .and_then(PathEl::end_point)
            .unwrap();
        assert!((start.x - 0.0).abs() <= 0.002 && (start.y - 1.0).abs() <= 0.002);
        assert!((end.x - 10.0).abs() <= 0.002 && (end.y - 6.0).abs() <= 0.002);
    }

    #[test]
    fn open_contour_caps_and_parallel_series_are_complete() {
        let source = horizontal_line();
        let straight = close_open_offset(
            &source,
            1.0,
            LineJoin::Round,
            OpenCap::Straight,
            PlanarOptions::default(),
        )
        .unwrap();
        let rounded = close_open_offset(
            &source,
            1.0,
            LineJoin::Round,
            OpenCap::Round,
            PlanarOptions::default(),
        )
        .unwrap();
        assert!((area(&straight) - 20.0).abs() <= 0.05);
        assert!(rounded.bounds.x0 < -0.99 && rounded.bounds.x1 > 10.99);
        assert!(area(&rounded) > area(&straight));

        let series = parallel_series(
            &source,
            SeriesOptions {
                first_distance_mm: 1.0,
                step_mm: 2.0,
                count: 3,
                side: OffsetSide::Left,
                join: LineJoin::Bevel,
                planar: PlanarOptions::default(),
            },
        )
        .unwrap();
        assert_eq!(series.paths.len(), 3);
        for (path, expected_y) in series.paths.iter().zip([1.0, 3.0, 5.0]) {
            let PathEl::MoveTo(start) = path.elements()[0] else {
                unreachable!()
            };
            assert!((start.y - expected_y).abs() <= 0.002);
        }
    }

    #[test]
    fn line_corner_fillet_preserves_bounds_and_uses_bounded_curves() {
        let source = Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.001);
        let before = source.clone();
        let result = fillet_line_corners(&source, 1.0, 0.0001).unwrap();
        assert_eq!(source, before);
        assert!((result.bounds.x0 - 0.0).abs() <= 1e-12);
        assert!((result.bounds.y0 - 0.0).abs() <= 1e-12);
        assert!((result.bounds.x1 - 10.0).abs() <= 1e-12);
        assert!((result.bounds.y1 - 10.0).abs() <= 1e-12);
        assert_eq!(result.max_error_mm, 0.0001);
        assert!(
            result.paths[0]
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::CurveTo(..)))
                .count()
                >= 4
        );
        let expected_area = 100.0 - 4.0 * (1.0 - core::f64::consts::PI / 4.0);
        assert!((result.paths[0].area().abs() - expected_area).abs() <= 0.001);
    }

    #[test]
    fn fillet_and_series_reject_unbounded_requests() {
        let source = Rect::new(0.0, 0.0, 2.0, 2.0).to_path(0.001);
        assert!(matches!(
            fillet_line_corners(&source, 2.0, 0.001),
            Err(GeometryError::FilletRadiusTooLarge { .. })
        ));
        assert_eq!(
            parallel_series(
                &horizontal_line(),
                SeriesOptions {
                    first_distance_mm: 1.0,
                    step_mm: 1.0,
                    count: 0,
                    side: OffsetSide::Left,
                    join: LineJoin::Round,
                    planar: PlanarOptions::default(),
                },
            ),
            Err(GeometryError::InvalidSeries)
        );

        let mut crossing = BezPath::new();
        crossing.move_to((0.0, 0.0));
        crossing.line_to((10.0, 10.0));
        crossing.line_to((0.0, 10.0));
        crossing.line_to((10.0, 0.0));
        assert_eq!(
            parallel_open(
                &crossing,
                1.0,
                OffsetSide::Left,
                LineJoin::Round,
                PlanarOptions::default(),
            ),
            Err(GeometryError::SelfIntersectingInput)
        );
    }
}
