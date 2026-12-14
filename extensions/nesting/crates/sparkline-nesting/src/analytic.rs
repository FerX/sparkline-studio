//! Reproducible conservative proxies for supported analytic closed paths.
use crate::dto::{AnalyticShape, BezierContour, BezierSegment, GeometryAuthority, Point, Region};
use crate::service::NestError;
use geo::{Area, BooleanOps, Coord, Distance, Euclidean, LineString, MultiPolygon, Polygon};

const MAX_PROXY_VERTICES: usize = 200_000;
const MAX_SUBDIVISION_DEPTH: usize = 24;
const CAPSULE_SIDES: usize = 32;

pub fn certified_proxy(
    shape: AnalyticShape,
    max_error_mm: f64,
    source_digest: impl Into<String>,
) -> Result<Region, NestError> {
    certified_proxy_with_checkpoint(shape, max_error_mm, source_digest, &|| Ok(()))
}

pub fn certified_proxy_with_checkpoint(
    shape: AnalyticShape,
    max_error_mm: f64,
    source_digest: impl Into<String>,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<Region, NestError> {
    checkpoint()?;
    if !max_error_mm.is_finite() || max_error_mm <= 0.0 {
        return Err(NestError::InvalidInput(
            "analytic proxy error must be finite and positive".into(),
        ));
    }
    let source_digest = source_digest.into();
    if source_digest.is_empty() {
        return Err(NestError::InvalidInput(
            "analytic proxy requires a source digest".into(),
        ));
    }
    let (outer, holes) = match &shape {
        AnalyticShape::Circle { radius_mm, .. } => {
            validate_radius(*radius_mm)?;
            (ellipse_ring(&shape, max_error_mm)?, vec![])
        }
        AnalyticShape::Ellipse { radii_mm, .. } => {
            validate_radius(radii_mm[0])?;
            validate_radius(radii_mm[1])?;
            (ellipse_ring(&shape, max_error_mm)?, vec![])
        }
        AnalyticShape::BezierRegion { outer, holes } => {
            let polygon = conservative_bezier_polygon(outer, holes, max_error_mm, checkpoint)?;
            let outer = ring_from_geo(polygon.exterior());
            let holes = polygon.interiors().iter().map(ring_from_geo).collect();
            (outer, holes)
        }
    };
    Ok(Region {
        outer,
        holes,
        authority: GeometryAuthority::AnalyticProxy {
            shape,
            max_error_mm,
            conservative: true,
            source_digest,
        },
    })
}

fn validate_radius(radius: f64) -> Result<(), NestError> {
    if !radius.is_finite() || radius <= 0.0 {
        Err(NestError::InvalidInput(
            "analytic radii must be finite and positive".into(),
        ))
    } else {
        Ok(())
    }
}

fn ellipse_ring(shape: &AnalyticShape, max_error_mm: f64) -> Result<Vec<Point>, NestError> {
    let radius = match shape {
        AnalyticShape::Circle { radius_mm, .. } => *radius_mm,
        AnalyticShape::Ellipse { radii_mm, .. } => radii_mm[0].max(radii_mm[1]),
        AnalyticShape::BezierRegion { .. } => unreachable!(),
    };
    // Circumscribed regular polygon error: r * (sec(pi/n) - 1).
    let ratio = (1.0 + max_error_mm / radius).max(1.0 + f64::EPSILON);
    let n = ((std::f64::consts::PI / (1.0 / ratio).acos()).ceil() as usize).clamp(12, 4096);
    let sec = 1.0 / (std::f64::consts::PI / n as f64).cos();
    Ok((0..n)
        .map(|i| {
            let theta = (i as f64 + 0.5) * std::f64::consts::TAU / n as f64;
            match shape {
                AnalyticShape::Circle { center, radius_mm } => Point {
                    x: center.x + radius_mm * sec * theta.cos(),
                    y: center.y + radius_mm * sec * theta.sin(),
                },
                AnalyticShape::Ellipse {
                    center,
                    radii_mm,
                    rotation_deg,
                } => {
                    let x = radii_mm[0] * sec * theta.cos();
                    let y = radii_mm[1] * sec * theta.sin();
                    let (s, c) = rotation_deg.to_radians().sin_cos();
                    Point {
                        x: center.x + x * c - y * s,
                        y: center.y + x * s + y * c,
                    }
                }
                AnalyticShape::BezierRegion { .. } => unreachable!(),
            }
        })
        .collect())
}

fn conservative_bezier_polygon(
    outer: &BezierContour,
    holes: &[BezierContour],
    max_error_mm: f64,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<Polygon<f64>, NestError> {
    // The source curve is within flatness of every emitted chord by the convex-hull
    // property. A capsule of reserve around each chord therefore contains the curve.
    // flatness + circumscribed capsule radius stays below max_error_mm.
    let flatness = max_error_mm * 0.25;
    let reserve = max_error_mm * 0.5;
    let outer_points = flatten_contour(outer, flatness, checkpoint)?;
    validate_simple_source_ring(&outer_points, "outer")?;
    let mut hole_points: Vec<Vec<Point>> = Vec::with_capacity(holes.len());
    let mut comparisons = 0u64;
    let mut topology_checkpoint = || {
        checkpoint()?;
        comparisons += 1;
        if comparisons > 8_000_000 {
            return Err(NestError::InvalidInput(
                "Bezier hole topology comparison budget exceeded".into(),
            ));
        }
        Ok(())
    };
    for hole in holes {
        checkpoint()?;
        let points = flatten_contour(hole, flatness, checkpoint)?;
        validate_simple_source_ring(&points, "hole")?;
        if crate::geom::ring_boundaries_touch_or_cross_with(
            &outer_points,
            &points,
            &mut topology_checkpoint,
        )? {
            return Err(NestError::InvalidInput(
                "Bezier holes must not touch or cross the outer contour".into(),
            ));
        }
        for existing in &hole_points {
            if crate::geom::rings_overlap_or_touch_with(
                existing,
                &points,
                &mut topology_checkpoint,
            )? {
                return Err(NestError::InvalidInput(
                    "Bezier holes must be disjoint and must not touch".into(),
                ));
            }
        }
        if points
            .iter()
            .any(|point| !crate::geom::point_in_ring(*point, &outer_points))
        {
            return Err(NestError::InvalidInput(
                "Bezier holes must be inside the outer contour".into(),
            ));
        }
        let polygon = polygon_from_points(&points)?;
        if hole_points.iter().any(|existing: &Vec<Point>| {
            polygon
                .intersection(&polygon_from_points(existing).expect("validated source ring"))
                .unsigned_area()
                > 1e-12
        }) {
            return Err(NestError::InvalidInput(
                "Bezier holes must not overlap".into(),
            ));
        }
        hole_points.push(points);
    }
    let mut material = MultiPolygon(vec![polygon_from_points(&outer_points)?]);
    for segment in closed_segments(&outer_points) {
        checkpoint()?;
        material = material.union(&capsule(segment.0, segment.1, reserve));
    }
    for points in &hole_points {
        checkpoint()?;
        let mut core = MultiPolygon(vec![polygon_from_points(points)?]);
        for segment in closed_segments(points) {
            checkpoint()?;
            core = core.difference(&capsule(segment.0, segment.1, reserve));
            if core.0.is_empty() {
                break;
            }
        }
        for polygon in core.0 {
            material = material.difference(&polygon);
        }
    }
    if material.0.len() != 1 {
        return Err(NestError::InvalidInput(
            "Bezier proxy is disconnected or topologically ambiguous at this error bound".into(),
        ));
    }
    let polygon = material.0.remove(0);
    let vertex_count = polygon.exterior().0.len()
        + polygon
            .interiors()
            .iter()
            .map(|ring| ring.0.len())
            .sum::<usize>();
    if vertex_count > MAX_PROXY_VERTICES {
        return Err(NestError::InvalidInput(
            "Bezier proxy exceeds the certified vertex limit".into(),
        ));
    }
    Ok(polygon)
}

fn validate_simple_source_ring(points: &[Point], label: &str) -> Result<(), NestError> {
    if crate::geom::self_intersects(points) {
        return Err(NestError::InvalidInput(format!(
            "Bezier {label} contour must be simple and have an explicit fill topology"
        )));
    }
    Ok(())
}

pub(crate) fn flatten_contour(
    contour: &BezierContour,
    tolerance: f64,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<Vec<Point>, NestError> {
    checkpoint()?;
    if contour.segments.is_empty()
        || !finite(contour.start)
        || contour
            .segments
            .iter()
            .any(|segment| !segment_finite(segment))
    {
        return Err(NestError::InvalidInput(
            "Bezier contours require finite closed segments".into(),
        ));
    }
    let mut output = vec![contour.start];
    let mut current = contour.start;
    for segment in &contour.segments {
        checkpoint()?;
        match *segment {
            BezierSegment::Line { to } => output.push(to),
            BezierSegment::Quadratic { control, to } => {
                flatten_quad(current, control, to, tolerance, 0, &mut output, checkpoint)?
            }
            BezierSegment::Cubic {
                control1,
                control2,
                to,
            } => flatten_cubic(
                current,
                control1,
                control2,
                to,
                tolerance,
                0,
                &mut output,
                checkpoint,
            )?,
        }
        current = segment.end();
        if output.len() > MAX_PROXY_VERTICES {
            return Err(NestError::InvalidInput(
                "Bezier contour exceeds the certified vertex limit".into(),
            ));
        }
    }
    if distance(current, contour.start) > 1e-9 {
        return Err(NestError::InvalidInput(
            "Bezier contours must close explicitly at their start point".into(),
        ));
    }
    output.pop();
    output.dedup_by(|a, b| distance(*a, *b) <= 1e-12);
    if output.len() < 3 {
        return Err(NestError::InvalidInput(
            "Bezier contour is degenerate after certified subdivision".into(),
        ));
    }
    Ok(output)
}

impl BezierSegment {
    fn end(&self) -> Point {
        match *self {
            Self::Line { to } | Self::Quadratic { to, .. } | Self::Cubic { to, .. } => to,
        }
    }
}

fn flatten_quad(
    p0: Point,
    p1: Point,
    p2: Point,
    tolerance: f64,
    depth: usize,
    output: &mut Vec<Point>,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    checkpoint()?;
    if point_segment_distance(p1, p0, p2) <= tolerance {
        output.push(p2);
        return Ok(());
    }
    if depth >= MAX_SUBDIVISION_DEPTH {
        return Err(NestError::InvalidInput(
            "quadratic proxy exceeded the subdivision depth".into(),
        ));
    }
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let p012 = midpoint(p01, p12);
    flatten_quad(p0, p01, p012, tolerance, depth + 1, output, checkpoint)?;
    flatten_quad(p012, p12, p2, tolerance, depth + 1, output, checkpoint)
}

#[allow(clippy::too_many_arguments)]
fn flatten_cubic(
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    tolerance: f64,
    depth: usize,
    output: &mut Vec<Point>,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    checkpoint()?;
    if point_segment_distance(p1, p0, p3).max(point_segment_distance(p2, p0, p3)) <= tolerance {
        output.push(p3);
        return Ok(());
    }
    if depth >= MAX_SUBDIVISION_DEPTH {
        return Err(NestError::InvalidInput(
            "cubic proxy exceeded the subdivision depth".into(),
        ));
    }
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let p23 = midpoint(p2, p3);
    let p012 = midpoint(p01, p12);
    let p123 = midpoint(p12, p23);
    let p0123 = midpoint(p012, p123);
    flatten_cubic(
        p0,
        p01,
        p012,
        p0123,
        tolerance,
        depth + 1,
        output,
        checkpoint,
    )?;
    flatten_cubic(
        p0123,
        p123,
        p23,
        p3,
        tolerance,
        depth + 1,
        output,
        checkpoint,
    )
}

fn polygon_from_points(points: &[Point]) -> Result<Polygon<f64>, NestError> {
    let mut coords: Vec<_> = points.iter().copied().map(coord).collect();
    coords.push(coords[0]);
    let polygon = Polygon::new(LineString::new(coords), vec![]);
    if polygon.unsigned_area() <= 1e-12 {
        return Err(NestError::InvalidInput(
            "Bezier contour has no usable enclosed area".into(),
        ));
    }
    Ok(polygon)
}

fn capsule(a: Point, b: Point, radius: f64) -> Polygon<f64> {
    if distance(a, b) <= 1e-12 {
        return circle(a, radius);
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length = (dx * dx + dy * dy).sqrt();
    let nx = -dy / length * radius;
    let ny = dx / length * radius;
    let rectangle = Polygon::new(
        LineString::new(vec![
            Coord {
                x: a.x + nx,
                y: a.y + ny,
            },
            Coord {
                x: b.x + nx,
                y: b.y + ny,
            },
            Coord {
                x: b.x - nx,
                y: b.y - ny,
            },
            Coord {
                x: a.x - nx,
                y: a.y - ny,
            },
            Coord {
                x: a.x + nx,
                y: a.y + ny,
            },
        ]),
        vec![],
    );
    let joined = rectangle
        .union(&circle(a, radius))
        .union(&circle(b, radius));
    joined.0.into_iter().next().unwrap_or(rectangle)
}

fn circle(center: Point, radius: f64) -> Polygon<f64> {
    let scale = radius / (std::f64::consts::PI / CAPSULE_SIDES as f64).cos();
    let mut coords: Vec<_> = (0..CAPSULE_SIDES)
        .map(|index| {
            let angle = index as f64 * std::f64::consts::TAU / CAPSULE_SIDES as f64;
            Coord {
                x: center.x + scale * angle.cos(),
                y: center.y + scale * angle.sin(),
            }
        })
        .collect();
    coords.push(coords[0]);
    Polygon::new(LineString::new(coords), vec![])
}

fn ring_from_geo(ring: &LineString<f64>) -> Vec<Point> {
    let mut points: Vec<_> = ring.0.iter().map(|p| Point { x: p.x, y: p.y }).collect();
    if points.len() > 1 && distance(points[0], *points.last().unwrap()) <= 1e-12 {
        points.pop();
    }
    points
}

fn closed_segments(points: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
        .take(points.len())
}

fn coord(point: Point) -> Coord<f64> {
    Coord {
        x: point.x,
        y: point.y,
    }
}
fn finite(point: Point) -> bool {
    point.x.is_finite() && point.y.is_finite()
}
fn segment_finite(segment: &BezierSegment) -> bool {
    match *segment {
        BezierSegment::Line { to } => finite(to),
        BezierSegment::Quadratic { control, to } => finite(control) && finite(to),
        BezierSegment::Cubic {
            control1,
            control2,
            to,
        } => finite(control1) && finite(control2) && finite(to),
    }
}
fn midpoint(a: Point, b: Point) -> Point {
    Point {
        x: (a.x + b.x) * 0.5,
        y: (a.y + b.y) * 0.5,
    }
}
fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}
fn point_segment_distance(point: Point, a: Point, b: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length_squared = dx * dx + dy * dy;
    if length_squared <= 1e-30 {
        distance(point, a)
    } else {
        let t = (((point.x - a.x) * dx + (point.y - a.y) * dy) / length_squared).clamp(0.0, 1.0);
        distance(
            point,
            Point {
                x: a.x + t * dx,
                y: a.y + t * dy,
            },
        )
    }
}

pub fn validate_proxy(region: &Region) -> Result<(), NestError> {
    validate_proxy_with_checkpoint(region, &|| Ok(()))
}

pub fn validate_proxy_with_checkpoint(
    region: &Region,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    checkpoint()?;
    match &region.authority {
        GeometryAuthority::ExactPolygon => Ok(()),
        GeometryAuthority::AnalyticProxy {
            shape,
            max_error_mm,
            conservative,
            source_digest,
        } => {
            if !*conservative || source_digest.is_empty() {
                return Err(NestError::InvalidInput(
                    "analytic proxy requires a conservative receipt and source digest".into(),
                ));
            }
            let expected = certified_proxy_with_checkpoint(
                shape.clone(),
                *max_error_mm,
                source_digest.clone(),
                checkpoint,
            )?;
            if expected.outer.len() != region.outer.len()
                || expected.holes.len() != region.holes.len()
                || expected
                    .outer
                    .iter()
                    .zip(&region.outer)
                    .any(|(a, b)| distance(*a, *b) > 1e-9)
                || expected.holes.iter().zip(&region.holes).any(|(a, b)| {
                    a.len() != b.len() || a.iter().zip(b).any(|(p, q)| distance(*p, *q) > 1e-9)
                })
            {
                return Err(NestError::InvalidInput(
                    "analytic proxy geometry does not match its certificate".into(),
                ));
            }
            Ok(())
        }
    }
}

/// Independent acceptance witness used by the final verifier. It samples the
/// analytic source at a much tighter bound, then uses `geo` boolean operations and
/// Euclidean distance rather than the search predicates or equality receipt alone.
pub fn verify_conservative_proxy(region: &Region) -> Result<(), NestError> {
    verify_conservative_proxy_with_checkpoint(region, &|| Ok(()))
}

pub fn verify_conservative_proxy_with_checkpoint(
    region: &Region,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    checkpoint()?;
    let GeometryAuthority::AnalyticProxy {
        shape,
        max_error_mm,
        ..
    } = &region.authority
    else {
        return Ok(());
    };
    let AnalyticShape::BezierRegion { outer, holes } = shape else {
        return Ok(());
    };
    let witness_tolerance = *max_error_mm / 64.0;
    let source_outer = flatten_contour(outer, witness_tolerance, checkpoint)?;
    let source_holes: Vec<_> = holes
        .iter()
        .map(|hole| flatten_contour(hole, witness_tolerance, checkpoint))
        .collect::<Result<_, _>>()?;
    let mut source = polygon_from_points(&source_outer)?;
    source = Polygon::new(
        source.exterior().clone(),
        source_holes
            .iter()
            .map(|points| polygon_from_points(points).map(|polygon| polygon.exterior().clone()))
            .collect::<Result<_, _>>()?,
    );
    let proxy = Polygon::new(
        line_string(&region.outer),
        region.holes.iter().map(|ring| line_string(ring)).collect(),
    );
    if source.difference(&proxy).unsigned_area() > 1e-8 {
        return Err(NestError::Verification(
            "Bezier proxy does not conservatively contain the source witness".into(),
        ));
    }
    let source_boundaries: Vec<_> = std::iter::once(source.exterior())
        .chain(source.interiors().iter())
        .collect();
    let allowed = *max_error_mm * 1.05 + 1e-9;
    for point in proxy
        .exterior()
        .points()
        .chain(proxy.interiors().iter().flat_map(|ring| ring.points()))
    {
        checkpoint()?;
        let distance = source_boundaries
            .iter()
            .map(|ring| Euclidean::distance(&point, *ring))
            .fold(f64::INFINITY, f64::min);
        if distance > allowed {
            return Err(NestError::Verification(format!(
                "Bezier proxy exceeds its declared error bound: {distance} > {allowed}"
            )));
        }
    }
    Ok(())
}

fn line_string(points: &[Point]) -> LineString<f64> {
    let mut coords: Vec<_> = points.iter().copied().map(coord).collect();
    if let Some(first) = coords.first().copied() {
        coords.push(first);
    }
    LineString::new(coords)
}
