//! Replaces runs of segments with fewer cubics inside a stated distance.
//!
//! Corners sharper than the chosen angle are kept. Every accepted piece is
//! checked in both directions on samples dense enough that the whole curve, not
//! only the samples, stays within the tolerance.

use kurbo::{
    BezPath, CubicBez, Line, ParamCurve, ParamCurveDeriv, ParamCurveNearest, PathEl, PathSeg,
    Point, Vec2,
};

use super::{close_contour, contours, push_segment, unit, Contour, EffectError, Limits};

/// Share of the tolerance used by flattening the source.
const FLATTEN_SHARE: f64 = 0.05;
/// Largest gap between samples, as a share of the tolerance.
const SPACING_SHARE: f64 = 0.25;
const MAX_SAMPLES: usize = 4_000_000;
const REFINEMENTS: usize = 4;
const WINDOW: usize = 24;

#[derive(Clone, Copy)]
struct Sample {
    point: Point,
    /// Unit direction of the source at this sample.
    tangent: Vec2,
}

pub fn simplify(
    path: &BezPath,
    tolerance_mm: f64,
    corner_radians: f64,
    limits: &Limits<'_>,
) -> Result<BezPath, EffectError> {
    if !tolerance_mm.is_finite()
        || tolerance_mm <= 0.0
        || !corner_radians.is_finite()
        || corner_radians < 0.0
    {
        return Err(limits.invalid("simplify needs a positive tolerance and a corner angle"));
    }
    let mut output = BezPath::new();
    let mut samples_used = 0usize;
    for contour in contours(path) {
        limits.check(&output)?;
        let Some(first) = contour.segments.first() else {
            output.move_to(contour.start);
            if contour.closed {
                close_contour(&mut output);
            }
            continue;
        };
        let runs = runs(&contour, corner_radians);
        output.move_to(runs.first().map_or(first.start(), |run| run[0].start()));
        for run in &runs {
            let mut replacement = Vec::new();
            if run.len() > 1 {
                // A single run around a smooth closed contour continues through its seam.
                let looped = contour.closed
                    && runs.len() == 1
                    && smooth(&run[run.len() - 1], &run[0], corner_radians);
                let samples = sample_run(run, looped, tolerance_mm, &mut samples_used, limits)?;
                fit(&samples, tolerance_mm, limits, &mut replacement)?;
            }
            // A run stays original unless the replacement is really smaller.
            let pieces = if replacement.is_empty() || replacement.len() >= run.len() {
                run
            } else {
                &replacement
            };
            for segment in pieces {
                limits.check(&output)?;
                push_segment(&mut output, *segment);
            }
        }
        if contour.closed {
            close_contour(&mut output);
        }
    }
    Ok(output)
}

fn end_tangent(segment: &PathSeg, at_end: bool) -> Option<Vec2> {
    let cubic = segment.to_cubic();
    let points = [cubic.p0, cubic.p1, cubic.p2, cubic.p3];
    let (anchor, others) = if at_end {
        (points[3], [points[2], points[1], points[0]])
    } else {
        (points[0], [points[1], points[2], points[3]])
    };
    let direction = others.into_iter().find_map(|p| unit(p - anchor))?;
    Some(if at_end { -direction } else { direction })
}

fn smooth(before: &PathSeg, after: &PathSeg, corner_radians: f64) -> bool {
    match (end_tangent(before, true), end_tangent(after, false)) {
        (Some(a), Some(b)) => a.cross(b).atan2(a.dot(b)).abs() <= corner_radians,
        _ => false,
    }
}

/// Split a contour at its sharp joins. A closed contour starts at one of them.
fn runs(contour: &Contour, corner_radians: f64) -> Vec<Vec<PathSeg>> {
    let segments = &contour.segments;
    let sharp = |before: &PathSeg, after: &PathSeg| !smooth(before, after, corner_radians);
    let count = segments.len();
    let first = if contour.closed {
        (0..count)
            .find(|&i| sharp(&segments[(i + count - 1) % count], &segments[i]))
            .unwrap_or(0)
    } else {
        0
    };
    let mut result: Vec<Vec<PathSeg>> = Vec::new();
    for offset in 0..count {
        let segment = segments[(first + offset) % count];
        match result.last_mut() {
            Some(run) if !sharp(&run[run.len() - 1], &segment) => run.push(segment),
            _ => result.push(vec![segment]),
        }
    }
    result
}

/// Direction at every node of a smooth run. Between two chords it is the mean of
/// both, which estimates the curve they were flattened from.
fn node_tangents(run: &[PathSeg], looped: bool) -> Vec<Vec2> {
    let count = run.len();
    (0..=count)
        .map(|node| {
            let before = match node {
                0 if looped => end_tangent(&run[count - 1], true),
                0 => None,
                _ => end_tangent(&run[node - 1], true),
            };
            let after = match node {
                n if n == count && looped => end_tangent(&run[0], false),
                n if n == count => None,
                _ => end_tangent(&run[node], false),
            };
            match (before, after) {
                (Some(a), Some(b)) => unit(a + b).unwrap_or(b),
                (a, b) => a.or(b).unwrap_or(Vec2::new(1.0, 0.0)),
            }
        })
        .collect()
}

fn sample_run(
    run: &[PathSeg],
    looped: bool,
    tolerance: f64,
    used: &mut usize,
    limits: &Limits<'_>,
) -> Result<Vec<Sample>, EffectError> {
    let nodes = node_tangents(run, looped);
    let spacing = tolerance * SPACING_SHARE;
    let mut samples = vec![Sample {
        point: run[0].start(),
        tangent: nodes[0],
    }];
    for (index, segment) in run.iter().enumerate() {
        limits.cancelled()?;
        let mut points = Vec::new();
        kurbo::flatten(
            [PathEl::MoveTo(segment.start()), segment_element(*segment)],
            tolerance * FLATTEN_SHARE,
            |element| {
                if let PathEl::LineTo(end) = element {
                    points.push(end);
                }
            },
        );
        let chord_length: f64 = std::iter::once(segment.start())
            .chain(points.iter().copied())
            .zip(points.iter().copied())
            .map(|(a, b)| (b - a).hypot())
            .sum();
        let mut current = segment.start();
        let mut travelled = 0.0;
        for end in points {
            let length = (end - current).hypot();
            let steps = (length / spacing).ceil().max(1.0);
            if !steps.is_finite() || steps > (MAX_SAMPLES - *used) as f64 {
                return Err(limits.approximation());
            }
            let steps = steps as usize;
            *used += steps;
            let chord = unit(end - current).unwrap_or(nodes[index]);
            for step in 1..=steps {
                let fraction = step as f64 / steps as f64;
                let along = (travelled + length * fraction) / chord_length.max(f64::MIN_POSITIVE);
                // A straight source segment turns evenly between its node directions.
                let tangent = match segment {
                    PathSeg::Line(_) => unit(nodes[index].lerp(nodes[index + 1], along)),
                    _ => None,
                }
                .unwrap_or(chord);
                samples.push(Sample {
                    point: current.lerp(end, fraction),
                    tangent,
                });
            }
            travelled += length;
            current = end;
        }
        if let Some(last) = samples.last_mut() {
            last.tangent = nodes[index + 1];
        }
    }
    Ok(samples)
}

fn segment_element(segment: PathSeg) -> PathEl {
    match segment {
        PathSeg::Line(line) => PathEl::LineTo(line.p1),
        PathSeg::Quad(quad) => PathEl::QuadTo(quad.p1, quad.p2),
        PathSeg::Cubic(cubic) => PathEl::CurveTo(cubic.p1, cubic.p2, cubic.p3),
    }
}

/// Distance from each probe to the polyline, searching forward from the last
/// match. A local search can only overstate the distance, so it never admits a
/// curve that should be rejected.
fn follows(probes: impl Iterator<Item = Point>, samples: &[Sample], limit: f64) -> bool {
    let mut at = 0usize;
    for probe in probes {
        let end = (at + WINDOW).min(samples.len() - 1);
        let mut best = (f64::INFINITY, at);
        for index in at.saturating_sub(2)..end {
            let line = Line::new(samples[index].point, samples[index + 1].point);
            let distance = line.nearest(probe, 1e-9).distance_sq;
            if distance < best.0 {
                best = (distance, index);
            }
        }
        if best.0 > limit * limit {
            return false;
        }
        at = best.1;
    }
    true
}

/// Probes along a cubic no farther apart than `spacing`.
fn probes(cubic: CubicBez, spacing: f64) -> impl Iterator<Item = Point> {
    let speed = 3.0
        * [
            cubic.p1 - cubic.p0,
            cubic.p2 - cubic.p1,
            cubic.p3 - cubic.p2,
        ]
        .into_iter()
        .map(Vec2::hypot)
        .fold(0.0, f64::max);
    let count = (speed / spacing).ceil().clamp(1.0, MAX_SAMPLES as f64) as usize;
    (0..=count).map(move |i| cubic.eval(i as f64 / count as f64))
}

/// Worst sample and its distance from the candidate.
fn worst(cubic: CubicBez, samples: &[Sample], limit: f64) -> (usize, f64) {
    let mut result = (samples.len() / 2, 0.0);
    for (index, sample) in samples.iter().enumerate() {
        let distance = cubic.nearest(sample.point, limit * 0.01).distance_sq;
        if distance > result.1 {
            result = (index, distance);
        }
    }
    (result.0, result.1.sqrt())
}

/// Least-squares handle lengths for fixed ends and end directions.
fn handles(samples: &[Sample], parameters: &[f64]) -> CubicBez {
    let first = samples[0];
    let last = samples[samples.len() - 1];
    let (p0, p3) = (first.point, last.point);
    let (t1, t2) = (first.tangent, -last.tangent);
    let mut c = [[0.0f64; 2]; 2];
    let mut x = [0.0f64; 2];
    for (sample, &u) in samples.iter().zip(parameters) {
        let v = 1.0 - u;
        let (b0, b1, b2, b3) = (v * v * v, 3.0 * u * v * v, 3.0 * u * u * v, u * u * u);
        let a1 = t1 * b1;
        let a2 = t2 * b2;
        c[0][0] += a1.dot(a1);
        c[0][1] += a1.dot(a2);
        c[1][1] += a2.dot(a2);
        let rest = sample.point.to_vec2() - p0.to_vec2() * (b0 + b1) - p3.to_vec2() * (b2 + b3);
        x[0] += a1.dot(rest);
        x[1] += a2.dot(rest);
    }
    c[1][0] = c[0][1];
    let chord = (p3 - p0).hypot();
    let determinant = c[0][0] * c[1][1] - c[0][1] * c[1][0];
    let mut length1 = (x[0] * c[1][1] - x[1] * c[0][1]) / determinant;
    let mut length2 = (c[0][0] * x[1] - c[1][0] * x[0]) / determinant;
    let usable = |value: f64| value.is_finite() && value > chord * 1e-6;
    if !usable(length1) || !usable(length2) {
        length1 = chord / 3.0;
        length2 = chord / 3.0;
    }
    CubicBez::new(p0, p0 + t1 * length1, p3 + t2 * length2, p3)
}

fn reparameterize(cubic: CubicBez, samples: &[Sample], parameters: &mut [f64]) {
    let first = cubic.deriv();
    let second = first.deriv();
    for (sample, u) in samples.iter().zip(parameters) {
        let offset = cubic.eval(*u) - sample.point;
        let d1 = first.eval(*u).to_vec2();
        let d2 = second.eval(*u).to_vec2();
        let denominator = d1.dot(d1) + offset.dot(d2);
        if denominator.abs() > 1e-18 {
            let next = *u - offset.dot(d1) / denominator;
            if next.is_finite() {
                *u = next.clamp(0.0, 1.0);
            }
        }
    }
}

fn fit(
    samples: &[Sample],
    tolerance: f64,
    limits: &Limits<'_>,
    output: &mut Vec<PathSeg>,
) -> Result<(), EffectError> {
    // Ranges still to fit, the next one last, so output stays in order.
    let mut pending = vec![(0usize, samples.len() - 1)];
    // What flattening and sample gaps leave of the tolerance.
    let limit = tolerance * (1.0 - FLATTEN_SHARE - SPACING_SHARE * 0.5);
    let spacing = tolerance * SPACING_SHARE;
    while let Some((from, to)) = pending.pop() {
        limits.cancelled()?;
        if output.len() >= limits.maximum {
            return Err(limits.capacity());
        }
        let run = &samples[from..=to];
        let line = Line::new(run[0].point, run[run.len() - 1].point);
        if run.len() < 3 {
            output.push(PathSeg::Line(line));
            continue;
        }
        let straight = run
            .iter()
            .all(|s| line.nearest(s.point, 1e-9).distance_sq <= limit * limit)
            && follows(probes(PathSeg::Line(line).to_cubic(), spacing), run, limit);
        if straight {
            output.push(PathSeg::Line(line));
            continue;
        }
        let mut parameters = Vec::with_capacity(run.len());
        let mut length = 0.0;
        let mut previous = run[0].point;
        for sample in run {
            length += (sample.point - previous).hypot();
            parameters.push(length);
            previous = sample.point;
        }
        for u in &mut parameters {
            *u /= length.max(f64::MIN_POSITIVE);
        }
        let mut split = run.len() / 2;
        let mut accepted = None;
        for attempt in 0..=REFINEMENTS {
            limits.cancelled()?;
            let cubic = handles(run, &parameters);
            let (index, distance) = worst(cubic, run, limit);
            split = index;
            if distance <= limit && follows(probes(cubic, spacing), run, limit) {
                accepted = Some(cubic);
                break;
            }
            // Refining cannot rescue a candidate that is far off.
            if attempt < REFINEMENTS && distance <= limit * 8.0 {
                reparameterize(cubic, run, &mut parameters);
            } else {
                break;
            }
        }
        match accepted {
            Some(cubic) => output.push(PathSeg::Cubic(cubic)),
            None => {
                // Keep both halves long enough to make progress.
                let margin = (run.len() / 8).max(1);
                let split = from + split.clamp(margin, run.len() - 1 - margin);
                pending.push((split, to));
                pending.push((from, split));
            }
        }
    }
    Ok(())
}
