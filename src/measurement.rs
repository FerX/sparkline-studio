//! Read-only measurement and snapping over f64 millimetre paths.

use kurbo::{
    common::{solve_cubic, solve_quadratic, solve_quartic},
    BezPath, Line, ParamCurve, ParamCurveArclen, ParamCurveDeriv, ParamCurveNearest, PathEl, Point,
    Rect, Shape, Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapKind {
    Endpoint,
    Midpoint,
    Center,
    Intersection,
    Perpendicular,
    Tangent,
    Nearest,
    /// The accepted drawing point was moved by the existing Shift angle constraint.
    AngularConstraint,
    Grid,
    BoundingBox,
    Page,
    Alignment,
    EqualSpacing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapResult {
    pub point: Point,
    pub kind: SnapKind,
    pub distance_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MeasureError {
    NonFinite,
    InvalidTolerance,
    MissingReference,
    TooComplex,
}

pub fn snap(
    paths: &[BezPath],
    cursor: Point,
    reference: Option<Point>,
    kinds: &[SnapKind],
    tolerance_mm: f64,
    grid_mm: Option<f64>,
) -> Result<Option<SnapResult>, MeasureError> {
    snap_with_centers(paths, cursor, reference, kinds, tolerance_mm, grid_mm, None)
}

/// Explicit centers preserve source semantics when paths are partial arcs.
/// `None` retains the legacy path-only measurement helper's bbox-center behavior.
pub fn snap_with_centers(
    paths: &[BezPath],
    cursor: Point,
    reference: Option<Point>,
    kinds: &[SnapKind],
    tolerance_mm: f64,
    grid_mm: Option<f64>,
    centers: Option<&[Point]>,
) -> Result<Option<SnapResult>, MeasureError> {
    finite(cursor)?;
    if !tolerance_mm.is_finite() || tolerance_mm <= 0.0 {
        return Err(MeasureError::InvalidTolerance);
    }
    let mut candidates = Vec::new();
    for path in paths {
        for segment in path.segments() {
            if kinds.contains(&SnapKind::Endpoint) {
                candidates.push((segment.start(), SnapKind::Endpoint));
                candidates.push((segment.end(), SnapKind::Endpoint));
            }
            if kinds.contains(&SnapKind::Midpoint) {
                let half_length = segment.arclen(1e-8) / 2.0;
                candidates.push((
                    segment.eval(segment.inv_arclen(half_length, 1e-8)),
                    SnapKind::Midpoint,
                ));
            }
            if kinds.contains(&SnapKind::Perpendicular) {
                if let Some(reference) = reference {
                    let nearest = segment.nearest(reference, 1e-9);
                    let foot = segment.eval(nearest.t);
                    let tangent = segment_tangent(segment, nearest.t);
                    let residual = tangent.dot(reference - foot).abs();
                    let scale = tangent.hypot() * reference.distance(foot).max(1.0);
                    if residual <= 1e-8 * scale.max(1.0) {
                        candidates.push((foot, SnapKind::Perpendicular));
                    }
                }
            }
            if kinds.contains(&SnapKind::Tangent) {
                if let Some(reference) = reference {
                    for point in tangent_points(segment, reference) {
                        candidates.push((point, SnapKind::Tangent));
                    }
                }
            }
            if kinds.contains(&SnapKind::Nearest) {
                let nearest = segment.nearest(cursor, 1e-9);
                candidates.push((segment.eval(nearest.t), SnapKind::Nearest));
            }
        }
        if kinds.contains(&SnapKind::Center) && centers.is_none() {
            candidates.push((path.bounding_box().center(), SnapKind::Center));
        }
    }
    if kinds.contains(&SnapKind::Center) {
        if let Some(centers) = centers {
            for point in centers {
                finite(*point)?;
                candidates.push((*point, SnapKind::Center));
            }
        }
    }
    if kinds.contains(&SnapKind::Intersection) {
        let lines = flattened_lines(paths, (tolerance_mm / 8.0).max(1e-6), 20_000)?;
        let nearby: Vec<_> = lines
            .into_iter()
            .filter(|line| line_near_cursor(*line, cursor, tolerance_mm))
            .collect();
        if nearby.len().saturating_mul(nearby.len()) / 2 > 100_000 {
            return Err(MeasureError::TooComplex);
        }
        for (index, first) in nearby.iter().enumerate() {
            for second in nearby.iter().skip(index + 1) {
                if let Some(point) = line_intersection(*first, *second) {
                    candidates.push((point, SnapKind::Intersection));
                }
            }
        }
    }
    if kinds.contains(&SnapKind::Grid) {
        let step = grid_mm
            .filter(|v| v.is_finite() && *v > 0.0)
            .ok_or(MeasureError::InvalidTolerance)?;
        candidates.push((
            Point::new(
                (cursor.x / step).round() * step,
                (cursor.y / step).round() * step,
            ),
            SnapKind::Grid,
        ));
    }
    Ok(candidates
        .into_iter()
        .filter_map(|(point, kind)| {
            let distance_mm = point.distance(cursor);
            (distance_mm <= tolerance_mm).then_some(SnapResult {
                point,
                kind,
                distance_mm,
            })
        })
        .min_by(|a, b| {
            a.distance_mm
                .total_cmp(&b.distance_mm)
                .then_with(|| snap_priority(a.kind).cmp(&snap_priority(b.kind)))
        }))
}

pub(crate) fn snap_priority(kind: SnapKind) -> u8 {
    match kind {
        SnapKind::Endpoint => 0,
        SnapKind::Intersection => 1,
        SnapKind::Midpoint => 2,
        SnapKind::Center => 3,
        SnapKind::Perpendicular => 4,
        SnapKind::Tangent => 5,
        SnapKind::Nearest => 6,
        SnapKind::AngularConstraint => 7,
        SnapKind::Grid => 8,
        SnapKind::BoundingBox => 9,
        SnapKind::Page => 10,
        SnapKind::Alignment => 11,
        SnapKind::EqualSpacing => 12,
    }
}

/// Finite points where the segment tangent is collinear with the vector from
/// `reference` to the curve point. A collinear straight segment has infinitely
/// many solutions and therefore contributes no deterministic candidate.
fn tangent_points(segment: kurbo::PathSeg, reference: Point) -> Vec<Point> {
    let coefficients = segment_power_coefficients(segment, reference);
    let derivative = coefficients
        .iter()
        .enumerate()
        .skip(1)
        .map(|(degree, coefficient)| *coefficient * degree as f64)
        .collect::<Vec<_>>();
    let mut polynomial = vec![0.0; coefficients.len() + derivative.len() - 1];
    for (i, value) in coefficients.iter().enumerate() {
        for (j, slope) in derivative.iter().enumerate() {
            polynomial[i + j] += value.cross(*slope);
        }
    }
    let scale = polynomial
        .iter()
        .map(|value| value.abs())
        .fold(0.0, f64::max);
    let epsilon = scale.max(1.0) * 1e-12;
    while polynomial
        .last()
        .is_some_and(|value| value.abs() <= epsilon)
    {
        polynomial.pop();
    }
    let roots: Vec<f64> = match polynomial.as_slice() {
        [] | [_] => Vec::new(),
        [c0, c1] => vec![-c0 / c1],
        [c0, c1, c2] => solve_quadratic(*c0, *c1, *c2).into_iter().collect(),
        [c0, c1, c2, c3] => solve_cubic(*c0, *c1, *c2, *c3).into_iter().collect(),
        [c0, c1, c2, c3, c4] => solve_quartic(*c0, *c1, *c2, *c3, *c4).into_iter().collect(),
        _ => Vec::new(),
    };
    let mut points = Vec::new();
    for parameter in roots {
        if !(-1e-10..=1.0 + 1e-10).contains(&parameter) {
            continue;
        }
        let parameter = parameter.clamp(0.0, 1.0);
        let point = segment.eval(parameter);
        let tangent = segment_tangent(segment, parameter);
        let radius = point - reference;
        let denominator = radius.hypot() * tangent.hypot();
        if denominator <= 1e-10 || radius.cross(tangent).abs() > denominator * 1e-8 {
            continue;
        }
        if !points
            .iter()
            .any(|existing: &Point| existing.distance(point) <= 1e-8)
        {
            points.push(point);
        }
    }
    points
}

fn segment_power_coefficients(segment: kurbo::PathSeg, reference: Point) -> Vec<Vec2> {
    match segment {
        kurbo::PathSeg::Line(line) => vec![line.p0 - reference, line.p1 - line.p0],
        kurbo::PathSeg::Quad(curve) => vec![
            curve.p0 - reference,
            2.0 * (curve.p1 - curve.p0),
            curve.p0.to_vec2() - 2.0 * curve.p1.to_vec2() + curve.p2.to_vec2(),
        ],
        kurbo::PathSeg::Cubic(curve) => vec![
            curve.p0 - reference,
            3.0 * (curve.p1 - curve.p0),
            3.0 * (curve.p0.to_vec2() - 2.0 * curve.p1.to_vec2() + curve.p2.to_vec2()),
            -curve.p0.to_vec2() + 3.0 * curve.p1.to_vec2() - 3.0 * curve.p2.to_vec2()
                + curve.p3.to_vec2(),
        ],
    }
}

/// Most segments a path may have for its sides to be measured on hover.
pub const MAX_SIDE_SEGMENTS: usize = 50_000;

/// One side of an outline: the stretch between two consecutive nodes, or the
/// whole outline of a round shape.
#[derive(Clone, Debug, PartialEq)]
pub struct SideMeasure {
    pub length_mm: f64,
    /// Direction of a straight side, in [0, 180).
    pub angle_degrees: Option<f64>,
    /// Diameter when the outline is a circle; the length is its circumference.
    pub diameter_mm: Option<f64>,
    /// Whether the measure covers the whole outline instead of one stretch.
    pub whole_outline: bool,
    /// Both ends of a straight side.
    pub ends: Option<[Point; 2]>,
    /// What was measured, for highlighting.
    pub outline: BezPath,
}

impl SideMeasure {
    /// Horizontal and vertical extent of a straight side.
    pub fn span_mm(&self) -> Option<[f64; 2]> {
        self.ends
            .map(|[start, end]| [(end.x - start.x).abs(), (end.y - start.y).abs()])
    }
}

fn straight(segment: kurbo::PathSeg) -> bool {
    let (start, end) = (segment.start(), segment.end());
    let chord = Line::new(start, end);
    let length = (end - start).hypot();
    let off = |point: Point| {
        if length <= f64::EPSILON {
            (point - start).hypot()
        } else {
            (chord.nearest(point, 1e-12).distance_sq).sqrt()
        }
    };
    match segment {
        kurbo::PathSeg::Line(_) => true,
        kurbo::PathSeg::Quad(quad) => off(quad.p1) <= 1e-9 * length.max(1.),
        kurbo::PathSeg::Cubic(cubic) => {
            off(cubic.p1) <= 1e-9 * length.max(1.) && off(cubic.p2) <= 1e-9 * length.max(1.)
        }
    }
}

/// The side of `path` within `tolerance_mm` of `point`. With `round`, the path
/// is an ellipse outline and is measured whole: a circle also gives its
/// diameter. Returns nothing away from the outline or for oversized paths.
pub fn measure_side(
    path: &BezPath,
    point: Point,
    tolerance_mm: f64,
    round: bool,
) -> Option<SideMeasure> {
    if !(point.x.is_finite() && point.y.is_finite() && tolerance_mm.is_finite()) {
        return None;
    }
    let mut nearest: Option<(f64, kurbo::PathSeg)> = None;
    for (index, segment) in path.segments().enumerate() {
        if index >= MAX_SIDE_SEGMENTS {
            return None;
        }
        let distance = segment.nearest(point, 1e-6).distance_sq;
        if distance.is_finite() && nearest.is_none_or(|(best, _)| distance < best) {
            nearest = Some((distance, segment));
        }
    }
    let (distance, segment) = nearest?;
    if distance > tolerance_mm * tolerance_mm {
        return None;
    }
    if round {
        let lengths: Vec<f64> = path.segments().map(|s| s.arclen(1e-9)).collect();
        let total: f64 = lengths.iter().sum();
        if !(total.is_finite() && total > 0.) {
            return None;
        }
        let even = lengths
            .iter()
            .all(|length| (length - total / lengths.len() as f64).abs() <= 1e-6 * total);
        return Some(SideMeasure {
            length_mm: total,
            angle_degrees: None,
            diameter_mm: even.then_some(total / std::f64::consts::PI),
            whole_outline: true,
            ends: None,
            outline: path.clone(),
        });
    }
    let length_mm = segment.arclen(1e-9);
    if !(length_mm.is_finite() && length_mm > 0.) {
        return None;
    }
    let delta = segment.end() - segment.start();
    let mut outline = BezPath::new();
    outline.move_to(segment.start());
    outline.push(segment.as_path_el());
    Some(SideMeasure {
        length_mm,
        ends: straight(segment).then(|| [segment.start(), segment.end()]),
        angle_degrees: straight(segment)
            // Document y grows downwards; the angle reads as the side looks.
            .then(|| (-delta.y).atan2(delta.x).to_degrees().rem_euclid(180.))
            .map(|angle| {
                if (angle - 180.).abs() < 1e-9 {
                    0.
                } else {
                    angle
                }
            }),
        diameter_mm: None,
        whole_outline: false,
        outline,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoPointMeasure {
    pub first: Point,
    pub second: Point,
    pub dx_mm: f64,
    pub dy_mm: f64,
    pub distance_mm: f64,
    pub angle_degrees: f64,
}
pub fn measure_two_points(first: Point, second: Point) -> Result<TwoPointMeasure, MeasureError> {
    finite(first)?;
    finite(second)?;
    let delta = second - first;
    Ok(TwoPointMeasure {
        first,
        second,
        dx_mm: delta.x,
        dy_mm: delta.y,
        distance_mm: delta.hypot(),
        angle_degrees: delta.y.atan2(delta.x).to_degrees(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectMeasure {
    pub bounds: Rect,
    pub width_mm: f64,
    pub height_mm: f64,
    pub path_length_mm: f64,
    pub signed_area_mm2: Option<f64>,
}

// Green's theorem applies only to entire closed contours. Neither the last
// command nor the first and last points of the whole path suffice for holes.
fn has_closed_contours(path: &BezPath) -> bool {
    let mut start = None;
    let mut last = None;
    let mut drawn = false;
    for &el in path.elements() {
        match el {
            PathEl::MoveTo(p) => {
                if last != start {
                    return false;
                }
                start = Some(p);
                last = start;
            }
            PathEl::LineTo(p) | PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => {
                if start.is_none() {
                    return false;
                }
                drawn = true;
                last = Some(p);
            }
            PathEl::ClosePath => last = start,
        }
    }
    drawn && last == start
}

pub fn measure_object(path: &BezPath) -> Result<ObjectMeasure, MeasureError> {
    if path.elements().is_empty() {
        return Err(MeasureError::NonFinite);
    }
    let bounds = path.bounding_box();
    if ![bounds.x0, bounds.y0, bounds.x1, bounds.y1]
        .iter()
        .all(|v| v.is_finite())
    {
        return Err(MeasureError::NonFinite);
    }
    let path_length_mm = path.segments().map(|segment| segment.arclen(1e-8)).sum();
    Ok(ObjectMeasure {
        bounds,
        width_mm: bounds.width(),
        height_mm: bounds.height(),
        path_length_mm,
        signed_area_mm2: has_closed_contours(path).then(|| path.area()),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoObjectMeasure {
    pub first: Point,
    pub second: Point,
    pub distance_mm: f64,
    pub geometry_error_mm: f64,
}
pub fn measure_two_objects(
    first: &BezPath,
    second: &BezPath,
    error_mm: f64,
) -> Result<TwoObjectMeasure, MeasureError> {
    if !error_mm.is_finite() || error_mm <= 0.0 {
        return Err(MeasureError::InvalidTolerance);
    }
    let a = flattened_path_lines(first, error_mm / 2.0, 20_000)?;
    let b = flattened_path_lines(second, error_mm / 2.0, 20_000)?;
    if a.len().saturating_mul(b.len()) > 2_000_000 {
        return Err(MeasureError::TooComplex);
    }
    let mut best = None;
    for first_line in &a {
        for second_line in &b {
            if let Some(point) = line_intersection(*first_line, *second_line) {
                return Ok(TwoObjectMeasure {
                    first: point,
                    second: point,
                    distance_mm: 0.0,
                    geometry_error_mm: error_mm,
                });
            }
            for point in [first_line.p0, first_line.p1] {
                let nearest = second_line.nearest(point, 1e-12);
                let other = second_line.eval(nearest.t);
                let distance = point.distance(other);
                if best.is_none_or(|(_, _, d)| distance < d) {
                    best = Some((point, other, distance));
                }
            }
            for point in [second_line.p0, second_line.p1] {
                let nearest = first_line.nearest(point, 1e-12);
                let other = first_line.eval(nearest.t);
                let distance = point.distance(other);
                if best.is_none_or(|(_, _, d)| distance < d) {
                    best = Some((other, point, distance));
                }
            }
        }
    }
    let (first, second, distance_mm) = best.ok_or(MeasureError::NonFinite)?;
    Ok(TwoObjectMeasure {
        first,
        second,
        distance_mm,
        geometry_error_mm: error_mm,
    })
}

fn flattened_path_lines(
    path: &BezPath,
    tolerance: f64,
    max: usize,
) -> Result<Vec<Line>, MeasureError> {
    let mut lines = Vec::new();
    let mut current = None;
    let mut subpath_start = None;
    kurbo::flatten(path.elements().iter().copied(), tolerance, |el| match el {
        PathEl::MoveTo(point) => {
            current = Some(point);
            subpath_start = Some(point);
        }
        PathEl::LineTo(point) => {
            if let Some(previous) = current {
                if previous != point {
                    lines.push(Line::new(previous, point));
                }
            }
            current = Some(point);
        }
        PathEl::ClosePath => {
            if let (Some(previous), Some(first)) = (current, subpath_start) {
                if previous != first {
                    lines.push(Line::new(previous, first));
                }
            }
            current = subpath_start;
        }
        _ => unreachable!("kurbo::flatten emits only lines"),
    });
    if lines.len() > max {
        return Err(MeasureError::TooComplex);
    }
    Ok(lines)
}
fn flattened_lines(
    paths: &[BezPath],
    tolerance: f64,
    max: usize,
) -> Result<Vec<Line>, MeasureError> {
    let mut out = Vec::new();
    for p in paths {
        out.extend(flattened_path_lines(p, tolerance, max)?);
        if out.len() > max {
            return Err(MeasureError::TooComplex);
        }
    }
    Ok(out)
}
fn line_intersection(a: Line, b: Line) -> Option<Point> {
    let p = a.p0;
    let r = a.p1 - a.p0;
    let q = b.p0;
    let s = b.p1 - b.p0;
    let cross = r.cross(s);
    if cross.abs() < 1e-12 {
        return None;
    }
    let t = (q - p).cross(s) / cross;
    let u = (q - p).cross(r) / cross;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some(p + t * r)
}
fn line_near_cursor(line: Line, cursor: Point, tolerance: f64) -> bool {
    let min_x = line.p0.x.min(line.p1.x) - tolerance;
    let max_x = line.p0.x.max(line.p1.x) + tolerance;
    let min_y = line.p0.y.min(line.p1.y) - tolerance;
    let max_y = line.p0.y.max(line.p1.y) + tolerance;
    (min_x..=max_x).contains(&cursor.x) && (min_y..=max_y).contains(&cursor.y)
}
fn segment_tangent(segment: kurbo::PathSeg, parameter: f64) -> kurbo::Vec2 {
    let derivative = match segment {
        kurbo::PathSeg::Line(line) => line.deriv().eval(parameter),
        kurbo::PathSeg::Quad(curve) => curve.deriv().eval(parameter),
        kurbo::PathSeg::Cubic(curve) => curve.deriv().eval(parameter),
    };
    kurbo::Vec2::new(derivative.x, derivative.y)
}
fn finite(point: Point) -> Result<(), MeasureError> {
    if point.x.is_finite() && point.y.is_finite() {
        Ok(())
    } else {
        Err(MeasureError::NonFinite)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn translating_a_segment_or_open_arc_never_invents_a_surface() {
        for x in [0., 12., 800.] {
            let mut path = BezPath::new();
            path.move_to((x, 62.));
            path.line_to((
                x + 40. * 12_f64.to_radians().cos(),
                62. - 40. * 12_f64.to_radians().sin(),
            ));
            let line = measure_object(&path).unwrap();
            assert!(line.signed_area_mm2.is_none());
            assert!((line.path_length_mm - 40.).abs() < 1e-10);
            path.quad_to((x + 40., 1.), (x, 62. + 1e-9));
            assert!(measure_object(&path).unwrap().signed_area_mm2.is_none());
            path.close_path();
            assert!(measure_object(&path).unwrap().signed_area_mm2.is_some());
        }
    }

    #[test]
    fn signed_area_requires_all_drawn_contours_closed_and_honors_hole_winding() {
        let mut path = BezPath::new();
        path.move_to((12., 50.));
        path.move_to((15., 25.));
        path.line_to((45., 25.));
        path.line_to((45., 45.));
        path.line_to((15., 45.));
        path.close_path();
        assert_eq!(measure_object(&path).unwrap().signed_area_mm2, Some(600.));
        path.move_to((20., 30.));
        path.line_to((20., 35.));
        path.line_to((25., 35.));
        path.line_to((25., 30.));
        assert_eq!(measure_object(&path).unwrap().signed_area_mm2, None);
        path.line_to((20., 30.));
        assert_eq!(measure_object(&path).unwrap().signed_area_mm2, Some(575.));
        path.move_to((20., 30.));
        path.curve_to((23., 31.), (23., 29.), (25., 30.));
        path.move_to((0., 0.));
        path.line_to((10., 0.));
        path.close_path();
        assert_eq!(measure_object(&path).unwrap().signed_area_mm2, None);
    }

    #[test]
    fn a_side_is_the_stretch_between_two_nodes_with_its_angle() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((30., 0.));
        path.line_to((30., 40.));
        path.close_path();
        let bottom = measure_side(&path, Point::new(12., 0.4), 1., false).unwrap();
        assert!((bottom.length_mm - 30.).abs() < 1e-9);
        assert_eq!(bottom.angle_degrees, Some(0.));
        assert!(!bottom.whole_outline && bottom.diameter_mm.is_none());
        let right = measure_side(&path, Point::new(30.3, 20.), 1., false).unwrap();
        assert!((right.length_mm - 40.).abs() < 1e-9);
        assert!((right.angle_degrees.unwrap() - 90.).abs() < 1e-9);
        // The closing stretch is a side like the others.
        let closing = measure_side(&path, Point::new(15., 20.2), 1., false).unwrap();
        assert!((closing.length_mm - 50.).abs() < 1e-9);
        // A slanted side also gives its horizontal and vertical extent.
        let [x, y] = closing.span_mm().unwrap();
        assert!((x - 30.).abs() < 1e-9 && (y - 40.).abs() < 1e-9);
        assert_eq!(bottom.span_mm(), Some([30., 0.]));
        // It runs from (30, 40) to (0, 0): on screen it falls to the right.
        let slope = 40_f64.atan2(30.).to_degrees();
        assert!((closing.angle_degrees.unwrap() - (180. - slope)).abs() < 1e-9);
        // Away from the outline, or with bad input, nothing is measured.
        assert!(measure_side(&path, Point::new(20., 8.), 1., false).is_none());
        assert!(measure_side(&path, Point::new(f64::NAN, 0.), 1., false).is_none());
        assert!(measure_side(&BezPath::new(), Point::new(0., 0.), 1., false).is_none());
    }

    #[test]
    fn a_curved_side_has_a_length_and_no_angle_and_a_flat_curve_counts_as_straight() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((0., 10.), (20., 10.), (20., 0.));
        path.curve_to((30., 0.), (40., 0.), (50., 0.));
        let arc = measure_side(&path, Point::new(10., 7.5), 1., false).unwrap();
        assert!(arc.length_mm > 20. && arc.angle_degrees.is_none());
        assert!(arc.span_mm().is_none());
        let flat = measure_side(&path, Point::new(35., 0.), 1., false).unwrap();
        assert!((flat.length_mm - 30.).abs() < 1e-6);
        assert_eq!(flat.angle_degrees, Some(0.));
    }

    #[test]
    fn a_circle_gives_circumference_and_diameter_and_an_ellipse_only_its_perimeter() {
        use kurbo::Shape;
        let circle = kurbo::Circle::new((50., 50.), 10.).to_path(1e-9);
        let side = measure_side(&circle, Point::new(60., 50.), 0.5, true).unwrap();
        assert!(side.whole_outline);
        assert!((side.diameter_mm.unwrap() - 20.).abs() < 1e-4, "{side:?}");
        assert!((side.length_mm - 20. * std::f64::consts::PI).abs() < 1e-4);
        let ellipse = kurbo::Ellipse::new((0., 0.), (20., 10.), 0.).to_path(1e-9);
        let side = measure_side(&ellipse, Point::new(20., 0.), 0.5, true).unwrap();
        assert!(side.whole_outline && side.diameter_mm.is_none());
        assert!(side.length_mm > 90. && side.length_mm < 100.);
    }

    use super::*;
    use kurbo::{Circle, CubicBez, Ellipse};
    fn line(a: (f64, f64), b: (f64, f64)) -> BezPath {
        let mut p = BezPath::new();
        p.move_to(a);
        p.line_to(b);
        p
    }
    #[test]
    fn perpendicular_uses_first_measurement_point_not_cursor() {
        let p = line((0., 20.), (100., 20.));
        let result = snap(
            &[p],
            Point::new(35.7, 20.1),
            Some(Point::new(35., 60.)),
            &[SnapKind::Perpendicular],
            100.,
            None,
        )
        .unwrap()
        .unwrap();
        assert!(result.point.distance(Point::new(35., 20.)) < 1e-9);
    }
    #[test]
    fn perpendicular_does_not_accept_a_clamped_endpoint() {
        let p = line((0., 0.), (10., 0.));
        let result = snap(
            &[p],
            Point::new(10., 0.),
            Some(Point::new(20., 5.)),
            &[SnapKind::Perpendicular],
            100.,
            None,
        )
        .unwrap();
        assert_eq!(result, None);
    }
    #[test]
    fn missing_perpendicular_reference_does_not_hide_other_snap_kinds() {
        let p = line((0., 0.), (10., 0.));
        let result = snap(
            &[p],
            Point::new(0.1, 0.),
            None,
            &[SnapKind::Perpendicular, SnapKind::Endpoint],
            1.,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.kind, SnapKind::Endpoint);
    }

    #[test]
    fn nearest_line_candidate_preserves_source_precision() {
        let result = snap(
            &[line((0., 0.), (10., 0.))],
            Point::new(4.25, 0.3),
            None,
            &[SnapKind::Nearest],
            1.0,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.kind, SnapKind::Nearest);
        assert!(result.point.distance(Point::new(4.25, 0.0)) < 1e-12);
    }

    #[test]
    fn circle_tangent_has_known_external_solution() {
        let circle = Circle::new((0.0, 0.0), 10.0).to_path(1e-6);
        let expected = Point::new(5.0, 75.0_f64.sqrt());
        let result = snap(
            &[circle],
            expected + Vec2::new(0.01, -0.01),
            Some(Point::new(20.0, 0.0)),
            &[SnapKind::Tangent],
            0.1,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.kind, SnapKind::Tangent);
        assert!(result.point.distance(expected) < 2e-5, "{:?}", result.point);
    }

    #[test]
    fn ellipse_tangent_has_known_external_solution() {
        let ellipse = Ellipse::new((0.0, 0.0), (10.0, 5.0), 0.0).to_path(1e-6);
        let expected = Point::new(5.0, 18.75_f64.sqrt());
        let result = snap(
            &[ellipse],
            expected + Vec2::new(-0.01, 0.01),
            Some(Point::new(20.0, 0.0)),
            &[SnapKind::Tangent],
            0.1,
            None,
        )
        .unwrap()
        .unwrap();
        assert!(result.point.distance(expected) < 2e-5, "{:?}", result.point);
    }

    #[test]
    fn cubic_tangent_uses_source_bezier_not_flattened_lines() {
        let curve = CubicBez::new((0., 0.), (10. / 3., 0.), (20. / 3., 10. / 3.), (10., 10.));
        let mut path = BezPath::new();
        path.move_to(curve.p0);
        path.curve_to(curve.p1, curve.p2, curve.p3);
        let expected = Point::new(5.0, 2.5);
        let result = snap(
            &[path],
            expected + Vec2::new(0.01, 0.01),
            Some(Point::new(2.5, 0.0)),
            &[SnapKind::Tangent],
            0.1,
            None,
        )
        .unwrap()
        .unwrap();
        assert!(result.point.distance(expected) < 1e-9, "{:?}", result.point);
    }

    #[test]
    fn tangent_rejects_collinear_line_ambiguity_and_far_candidates() {
        let source = line((0., 0.), (10., 0.));
        assert_eq!(
            snap(
                std::slice::from_ref(&source),
                Point::new(5., 0.),
                Some(Point::new(-5., 0.)),
                &[SnapKind::Tangent],
                1.,
                None,
            )
            .unwrap(),
            None
        );
        assert_eq!(
            snap(
                &[source],
                Point::new(50., 50.),
                Some(Point::new(20., 0.)),
                &[SnapKind::Nearest],
                1.,
                None,
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn exact_endpoint_wins_over_nearest_tie() {
        let result = snap(
            &[line((0., 0.), (10., 0.))],
            Point::new(0., 0.),
            None,
            &[SnapKind::Nearest, SnapKind::Endpoint],
            1.,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.kind, SnapKind::Endpoint);
    }
    #[test]
    fn advertised_snap_catalog_matches_independent_analytic_points() {
        let rectangle = Rect::new(20., 20., 40., 40.).to_path(1e-6);
        let cross = vec![line((50., 50.), (70., 70.)), line((50., 70.), (70., 50.))];
        let horizontal = line((20., 20.), (40., 20.));
        let circle = Circle::new((30., 30.), 10.).to_path(1e-6);
        let tangent = Point::new(35., 30. + 75_f64.sqrt());
        let cases = [
            (
                SnapKind::Endpoint,
                vec![rectangle.clone()],
                Point::new(20., 20.),
                None,
                1e-10,
            ),
            (
                SnapKind::Midpoint,
                vec![horizontal.clone()],
                Point::new(30., 20.),
                None,
                1e-10,
            ),
            (
                SnapKind::Center,
                vec![rectangle],
                Point::new(30., 30.),
                None,
                1e-10,
            ),
            (
                SnapKind::Intersection,
                cross,
                Point::new(60., 60.),
                None,
                1e-10,
            ),
            (
                SnapKind::Perpendicular,
                vec![horizontal.clone()],
                Point::new(30., 20.),
                Some(Point::new(30., 45.)),
                1e-10,
            ),
            (
                SnapKind::Tangent,
                vec![circle],
                tangent,
                Some(Point::new(50., 30.)),
                2e-5,
            ),
            (
                SnapKind::Nearest,
                vec![horizontal],
                Point::new(27.25, 20.),
                None,
                1e-10,
            ),
            (SnapKind::Grid, vec![], Point::new(25., 20.), None, 1e-10),
        ];
        for (kind, paths, expected, reference, error) in cases {
            let before = paths.clone();
            let result = snap(
                &paths,
                expected + Vec2::new(0., 0.05),
                reference,
                &[kind],
                0.2,
                Some(5.),
            )
            .unwrap()
            .unwrap();
            assert_eq!(result.kind, kind);
            assert!(
                result.point.distance(expected) <= error,
                "{kind:?}: {:?}",
                result.point
            );
            let repeated = snap(
                &paths,
                expected + Vec2::new(0., 0.05),
                reference,
                &[kind],
                0.2,
                Some(5.),
            )
            .unwrap()
            .unwrap();
            assert_eq!(result, repeated, "{kind:?} must be deterministic");
            assert_eq!(paths, before, "{kind:?} must not change source geometry");
        }
    }

    #[test]
    fn explicit_center_catalog_suppresses_bbox_and_preserves_endpoint_tie_priority() {
        let path = line((100., 100.), (110., 110.));
        let centers = [Point::new(100., 100.)];
        assert!(snap_with_centers(
            std::slice::from_ref(&path),
            Point::new(105., 105.),
            None,
            &[SnapKind::Center],
            0.1,
            None,
            Some(&centers)
        )
        .unwrap()
        .is_none());
        let result = snap_with_centers(
            &[path],
            centers[0],
            None,
            &[SnapKind::Center, SnapKind::Endpoint],
            0.1,
            None,
            Some(&centers),
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.kind, SnapKind::Endpoint);
        assert_eq!(result.point, centers[0]);
    }

    #[test]
    fn two_points_preserve_signed_deltas() {
        let m = measure_two_points(Point::new(10., 20.), Point::new(7., 24.)).unwrap();
        assert_eq!((m.dx_mm, m.dy_mm, m.distance_mm), (-3., 4., 5.));
    }
    #[test]
    fn two_object_distance_reports_bound() {
        let a = line((0., 0.), (0., 10.));
        let b = line((3., 2.), (3., 8.));
        let m = measure_two_objects(&a, &b, 0.001).unwrap();
        assert!((m.distance_mm - 3.).abs() < 1e-9);
        assert_eq!(m.geometry_error_mm, 0.001);
    }

    #[test]
    fn separate_subpaths_do_not_create_phantom_connecting_segments() {
        let mut first = BezPath::new();
        first.move_to((0., 0.));
        first.line_to((0., 1.));
        first.move_to((100., 0.));
        first.line_to((100., 1.));
        let second = line((50., 10.), (50., 11.));
        let measured = measure_two_objects(&first, &second, 0.001).unwrap();
        assert!(measured.distance_mm > 50.0);
    }
}
