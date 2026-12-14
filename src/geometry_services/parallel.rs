//! Open Bézier parallels and contact admission in the original curve parameters.

use super::{
    flatten_single_open, proposal, validate_planar_options, GeometryDiagnostic, GeometryError,
    GeometryProposal, LineJoin, OffsetSide, PlanarOptions,
};
use crate::path_contacts::{
    validate_compound, validate_compound_with_join_proof, ContactKind, JoinProof,
    PathValidationError,
};
use kurbo::{
    stroke, BezPath, Cap, Join, ParamCurve, PathEl, PathSeg, Point, Stroke, StrokeOpts, Vec2,
};
use std::sync::atomic::{AtomicBool, Ordering};

/// Produce one validated side of an open-path parallel without stretching either
/// endpoint. Bézier segments are retained where Kurbo can represent the parallel.
pub fn parallel_open(
    path: &BezPath,
    distance_mm: f64,
    side: OffsetSide,
    join: LineJoin,
    options: PlanarOptions,
) -> Result<GeometryProposal, GeometryError> {
    parallel_open_cancellable(
        path,
        distance_mm,
        side,
        join,
        options,
        &AtomicBool::new(false),
    )
}

/// Retain exact output curves while making contact admission interruptible.
pub fn parallel_open_cancellable(
    path: &BezPath,
    distance_mm: f64,
    side: OffsetSide,
    join: LineJoin,
    options: PlanarOptions,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, GeometryError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(GeometryError::Cancelled);
    }
    validate_planar_options(options)?;
    if !distance_mm.is_finite() || distance_mm <= 0.0 {
        return Err(GeometryError::InvalidStrokeWidth);
    }
    // Flattening is used only for conservative topology rejection. The returned
    // parallel is extracted from Kurbo's Bézier stroke below, not this polyline.
    flatten_single_open(path, options.flatten_tolerance_mm)?;
    let style = Stroke::new(2.0 * distance_mm)
        .with_join(match join {
            LineJoin::Bevel => Join::Bevel,
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
        })
        .with_caps(Cap::Butt);
    let outline = stroke(
        path.elements().iter().copied(),
        &style,
        &StrokeOpts::default(),
        options.flatten_tolerance_mm / 4.0,
    );
    let extracted = extract_kurbo_parallel(path, &outline, distance_mm, side, options)?;
    let tolerance = options.flatten_tolerance_mm;
    let signed_distance = match side {
        OffsetSide::Left => distance_mm,
        OffsetSide::Right => -distance_mm,
    };
    let parallel = admit_extracted_parallel(path, extracted, signed_distance, tolerance, cancel)?;
    proposal(
        vec![parallel],
        tolerance,
        vec![GeometryDiagnostic {
            code: "bezier-open-parallel",
            message: format!(
                "Bézier parallel generated with {:.6} mm tolerance and exact endpoint normals",
                tolerance
            ),
        }],
    )
}

fn admit_extracted_parallel(
    source: &BezPath,
    extracted: BezPath,
    signed_distance: f64,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<BezPath, GeometryError> {
    match trim_parallel_loops(&extracted, tolerance, cancel) {
        Ok(trimmed) => Ok(trimmed.unwrap_or(extracted)),
        Err(error) if error.is_contact_failure() => {
            if let Some(source_segment) = cusp_source_segment(source, signed_distance, cancel)? {
                return Err(GeometryError::ParallelCusp { source_segment });
            }
            // Try the full contact proofs on the original curve after the loop pass fails.
            match validate_compound(std::slice::from_ref(&extracted), tolerance, cancel) {
                Ok(_) => Ok(extracted),
                Err(PathValidationError::Cancelled) => Err(GeometryError::Cancelled),
                Err(_) => Err(error.into_geometry_error()),
            }
        }
        Err(error) => Err(error.into_geometry_error()),
    }
}

enum ParallelFailure {
    Validation(PathValidationError),
    LoopRemoval(&'static str),
}

impl ParallelFailure {
    fn is_contact_failure(&self) -> bool {
        matches!(
            self,
            Self::LoopRemoval(_) | Self::Validation(PathValidationError::Contact(_))
        )
    }

    fn into_geometry_error(self) -> GeometryError {
        let reason = match self {
            Self::Validation(PathValidationError::Cancelled) => return GeometryError::Cancelled,
            Self::Validation(error) => error.to_string(),
            Self::LoopRemoval(reason) => reason.to_owned(),
        };
        GeometryError::UnsafeParallel { reason }
    }
}

// Trim only a confirmed interior crossing on the original curve parameters.
// Keep a separate candidate so the extracted path is available for another proof.
fn trim_parallel_loops(
    extracted: &BezPath,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<Option<BezPath>, ParallelFailure> {
    let mut revised = None;
    for _ in 0..256 {
        let path = revised.as_ref().unwrap_or(extracted);
        match validate_compound_with_join_proof(
            std::slice::from_ref(path),
            tolerance,
            cancel,
            JoinProof::AxisAligned,
        ) {
            Ok(_) => return Ok(revised),
            Err(PathValidationError::Contact(contact))
                if matches!(contact.kind, ContactKind::Cross | ContactKind::Ambiguous) =>
            {
                let segments: Vec<_> = path.segments().collect();
                let mut first = contact.first;
                let mut second = contact.second;
                if first.segment_index > second.segment_index {
                    std::mem::swap(&mut first, &mut second);
                }
                let a = segments[first.segment_index];
                let b = segments[second.segment_index];
                let Some((t, u)) =
                    refine_parallel_crossing(a, b, first.parameter, second.parameter)
                else {
                    return Err(ParallelFailure::LoopRemoval(
                        "crossing could not be resolved on the original curves",
                    ));
                };
                if first.segment_index == second.segment_index && t >= u - 1e-10 {
                    return Err(ParallelFailure::LoopRemoval(
                        "crossing parameters do not bound an interior loop",
                    ));
                }
                let mut trimmed = BezPath::new();
                trimmed.move_to(segment_start(&segments[0]));
                for segment in &segments[..first.segment_index] {
                    trimmed.push(segment.as_path_el());
                }
                if t > 1e-12 {
                    trimmed.push(a.subsegment(0.0..t).as_path_el());
                }
                if u < 1.0 - 1e-12 {
                    trimmed.push(b.subsegment(u..1.0).as_path_el());
                }
                for segment in &segments[second.segment_index + 1..] {
                    trimmed.push(segment.as_path_el());
                }
                if trimmed == *path {
                    return Err(ParallelFailure::LoopRemoval(
                        "contact removal made no progress",
                    ));
                }
                revised = Some(trimmed);
            }
            Err(error) => return Err(ParallelFailure::Validation(error)),
        }
    }
    Err(ParallelFailure::LoopRemoval(
        "parallel exceeds the bounded loop-removal limit",
    ))
}

fn cusp_source_segment(
    source: &BezPath,
    distance: f64,
    cancel: &AtomicBool,
) -> Result<Option<usize>, GeometryError> {
    for (index, segment) in source.segments().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(GeometryError::Cancelled);
        }
        let reverses = match segment {
            PathSeg::Line(_) => false,
            PathSeg::Quad(q) => endpoint_offset_reversal(&[q.p1 - q.p0, q.p2 - q.p1], distance),
            PathSeg::Cubic(c) => {
                endpoint_offset_reversal(&[c.p1 - c.p0, c.p2 - c.p1, c.p3 - c.p2], distance)
            }
        };
        if reverses {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

fn endpoint_offset_reversal(edges: &[Vec2], distance: f64) -> bool {
    let scale = edges
        .iter()
        .map(|edge| edge.x.abs().max(edge.y.abs()))
        .fold(0.0, f64::max);
    if !scale.is_finite() || scale == 0.0 {
        return false;
    }
    let chord = edges
        .iter()
        .fold(Vec2::ZERO, |sum, edge| sum + *edge / scale);
    // All derivative control vectors pointing into an open half plane prove
    // that the source derivative cannot vanish between the endpoints.
    let margin = chord.hypot() * 64.0 * f64::EPSILON;
    if !edges.iter().all(|edge| (*edge / scale).dot(chord) > margin) {
        return false;
    }
    let n = edges.len();
    let first = edges[0] / scale;
    let last = edges[n - 1] / scale;
    let weighted_distance = (n - 1) as f64 * (distance / scale);
    let start = offset_factor_sign(first, first, edges[1] / scale, n, weighted_distance);
    let end = offset_factor_sign(last, edges[n - 2] / scale, last, n, weighted_distance);
    matches!((start, end), (Some(a), Some(b)) if a != b)
}

fn offset_factor_sign(
    tangent: Vec2,
    before: Vec2,
    after: Vec2,
    degree: usize,
    weighted_distance: f64,
) -> Option<bool> {
    // Sign of |r'|^3 - d cross(r', r'') at a Bézier endpoint, divided
    // by the square of its degree and by the positive normalization scale^3.
    let speed = degree as f64 * tangent.hypot().powi(3);
    let x = before.x * after.y;
    let y = before.y * after.x;
    let scale = speed + weighted_distance.abs() * (x.abs() + y.abs());
    let value = speed - weighted_distance * (x - y);
    (scale.is_finite() && value.abs() > 64.0 * f64::EPSILON * scale).then_some(value > 0.0)
}

fn parallel_derivative(segment: kurbo::PathSeg, t: f64) -> Vec2 {
    match segment {
        kurbo::PathSeg::Line(line) => line.p1 - line.p0,
        kurbo::PathSeg::Quad(q) => ((q.p1 - q.p0) * (1.0 - t) + (q.p2 - q.p1) * t) * 2.0,
        kurbo::PathSeg::Cubic(c) => {
            ((c.p1 - c.p0) * (1.0 - t) * (1.0 - t)
                + (c.p2 - c.p1) * 2.0 * (1.0 - t) * t
                + (c.p3 - c.p2) * t * t)
                * 3.0
        }
    }
}

fn refine_parallel_crossing(
    first: kurbo::PathSeg,
    second: kurbo::PathSeg,
    mut t: f64,
    mut u: f64,
) -> Option<(f64, f64)> {
    for _ in 0..32 {
        let p = first.eval(t);
        let q = second.eval(u);
        let delta = p - q;
        let scale = 1.0 + p.x.abs().max(p.y.abs()).max(q.x.abs()).max(q.y.abs());
        if delta.hypot() <= 64.0 * f64::EPSILON * scale {
            let a = parallel_derivative(first, t);
            let b = parallel_derivative(second, u);
            return (a.cross(b).abs() > 1e-6 * a.hypot() * b.hypot()).then_some((t, u));
        }
        let a = parallel_derivative(first, t);
        let b = -parallel_derivative(second, u);
        let determinant = a.cross(b);
        if !determinant.is_finite() || determinant.abs() <= f64::EPSILON * a.hypot() * b.hypot() {
            return None;
        }
        t += (-delta).cross(b) / determinant;
        u += a.cross(-delta) / determinant;
        if !t.is_finite()
            || !u.is_finite()
            || !(0.0..=1.0).contains(&t)
            || !(0.0..=1.0).contains(&u)
        {
            return None;
        }
    }
    None
}

fn extract_kurbo_parallel(
    source: &BezPath,
    outline: &BezPath,
    distance: f64,
    side: OffsetSide,
    options: PlanarOptions,
) -> Result<BezPath, GeometryError> {
    let source_segments: Vec<_> = source.segments().collect();
    let first = source_segments.first().ok_or(GeometryError::EmptyPath)?;
    let last = source_segments.last().ok_or(GeometryError::EmptyPath)?;
    let source_start = segment_start(first);
    let source_end = segment_end(last);
    let (start_tangent, _) = segment_tangents(first);
    let (_, end_tangent) = segment_tangents(last);
    let start_normal = vector_left_normal(start_tangent)?;
    let end_normal = vector_left_normal(end_tangent)?;
    let sign = match side {
        OffsetSide::Left => 1.0,
        OffsetSide::Right => -1.0,
    };
    let expected = [
        source_start + start_normal * (sign * distance),
        source_end + end_normal * (sign * distance),
        source_start - start_normal * (sign * distance),
        source_end - end_normal * (sign * distance),
    ];
    let segments: Vec<_> = outline.segments().collect();
    if segments.len() < 4 {
        return Err(GeometryError::AmbiguousParallel);
    }
    let vertices: Vec<_> = segments.iter().map(segment_start).collect();
    let endpoint_tolerance = options.flatten_tolerance_mm;
    let mut indices = [0usize; 4];
    for (slot, point) in expected.iter().enumerate() {
        let (index, error) = vertices
            .iter()
            .enumerate()
            .map(|(index, candidate)| (index, (*candidate - *point).hypot()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .ok_or(GeometryError::AmbiguousParallel)?;
        if error > endpoint_tolerance {
            return Err(GeometryError::AmbiguousParallel);
        }
        indices[slot] = index;
    }
    if indices
        .iter()
        .enumerate()
        .any(|(i, value)| indices[..i].contains(value))
    {
        return Err(GeometryError::AmbiguousParallel);
    }

    let forward_indices = cyclic_indices(segments.len(), indices[0], indices[1], true);
    let backward_indices = cyclic_indices(segments.len(), indices[0], indices[1], false);
    let includes_opposite =
        |route: &[usize]| route.contains(&indices[2]) || route.contains(&indices[3]);
    let (chosen, forward) = match (
        includes_opposite(&forward_indices),
        includes_opposite(&backward_indices),
    ) {
        (false, true) => (forward_indices, true),
        (true, false) => (backward_indices, false),
        _ => return Err(GeometryError::AmbiguousParallel),
    };
    let mut path = BezPath::new();
    path.move_to(expected[0]);
    for index in chosen {
        let segment = if forward {
            segments[index]
        } else {
            segments[(index + segments.len() - 1) % segments.len()].reverse()
        };
        path.push(segment.as_path_el());
    }
    let actual_end = path
        .elements()
        .last()
        .and_then(PathEl::end_point)
        .ok_or(GeometryError::AmbiguousParallel)?;
    if (actual_end - expected[1]).hypot() > endpoint_tolerance {
        return Err(GeometryError::AmbiguousParallel);
    }
    Ok(path)
}

fn cyclic_indices(length: usize, start: usize, end: usize, forward: bool) -> Vec<usize> {
    let mut route = Vec::new();
    let mut index = start;
    while index != end {
        route.push(index);
        index = if forward {
            (index + 1) % length
        } else {
            (index + length - 1) % length
        };
    }
    route
}

fn vector_left_normal(tangent: Vec2) -> Result<Vec2, GeometryError> {
    let length = tangent.hypot();
    if !length.is_finite() || length == 0.0 {
        return Err(GeometryError::AmbiguousParallel);
    }
    Ok(Vec2::new(-tangent.y / length, tangent.x / length))
}

fn segment_start(segment: &kurbo::PathSeg) -> Point {
    segment.eval(0.0)
}

fn segment_end(segment: &kurbo::PathSeg) -> Point {
    segment.eval(1.0)
}

fn segment_tangents(segment: &kurbo::PathSeg) -> (Vec2, Vec2) {
    match segment {
        kurbo::PathSeg::Line(line) => {
            let tangent = line.p1 - line.p0;
            (tangent, tangent)
        }
        kurbo::PathSeg::Quad(quad) => (2.0 * (quad.p1 - quad.p0), 2.0 * (quad.p2 - quad.p1)),
        kurbo::PathSeg::Cubic(cubic) => (3.0 * (cubic.p1 - cubic.p0), 3.0 * (cubic.p3 - cubic.p2)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Affine;

    fn cusp_source() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((32., 35.));
        path.curve_to((29., 35.), (24., 42.), (22., 42.));
        path
    }

    #[test]
    fn stronger_join_proof_admits_unchanged_parallel_after_contact_refusal() {
        let mut extracted = BezPath::new();
        extracted.move_to((1., -4.));
        extracted.curve_to((-4., 1.), (-1., -1.), (0., 0.));
        extracted.curve_to((1., 1.), (-1., 4.), (4., -1.));
        let cancel = AtomicBool::new(false);
        assert!(trim_parallel_loops(&extracted, 0.001, &cancel).is_err());
        assert_eq!(
            admit_extracted_parallel(&extracted, extracted.clone(), 0.001, 0.001, &cancel),
            Ok(extracted.clone())
        );
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            admit_extracted_parallel(&extracted, extracted.clone(), 0.001, 0.001, &cancelled),
            Err(GeometryError::Cancelled)
        );
    }

    #[test]
    fn parallel_admission_refuses_output_that_retraces_a_line_with_a_cubic() {
        let mut extracted = BezPath::new();
        extracted.move_to((0., 0.));
        extracted.line_to((10., 0.));
        extracted.curve_to((9., 0.), (8., 0.), (7., 0.));
        assert!(matches!(
            admit_extracted_parallel(
                &extracted,
                extracted.clone(),
                1.0,
                0.001,
                &AtomicBool::new(false),
            ),
            Err(GeometryError::UnsafeParallel { reason }) if reason.contains("Overlap")
        ));
    }

    #[test]
    fn parallel_cusp_refuses_the_affected_side_and_keeps_the_other_endpoints() {
        let path = cusp_source();
        let options = PlanarOptions::default();
        for (input, left) in [
            (path.clone(), OffsetSide::Left),
            (path.reverse_subpaths(), OffsetSide::Right),
            (
                Affine::translate((10000., 20000.)) * path.clone(),
                OffsetSide::Left,
            ),
        ] {
            for distance in [0.86, 1.0, 1.5] {
                assert_eq!(
                    parallel_open(&input, distance, left, LineJoin::Round, options),
                    Err(GeometryError::ParallelCusp { source_segment: 0 })
                );
            }
        }
        for (side, distance, signed) in [
            (OffsetSide::Left, 0.85, -0.85),
            (OffsetSide::Right, 1.0, 1.0),
            (OffsetSide::Right, 1.5, 1.5),
        ] {
            let result = parallel_open(&path, distance, side, LineJoin::Round, options).unwrap();
            let curve = &result.paths[0];
            assert_eq!(
                curve.elements()[0],
                PathEl::MoveTo((32., 35. + signed).into())
            );
            assert!(
                curve
                    .elements()
                    .last()
                    .and_then(PathEl::end_point)
                    .unwrap()
                    .distance(Point::new(22., 42. + signed))
                    <= result.max_error_mm
            );
            assert!(!curve.elements().contains(&PathEl::ClosePath));
        }
    }
}
