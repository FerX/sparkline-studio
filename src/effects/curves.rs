//! Rebuilds mapped artwork as few cubics with a certified distance bound.
//!
//! Perspective and envelope images of a Bézier segment are (rational) polynomials,
//! so the difference from a candidate cubic is bounded by its Bernstein control
//! hull. The circular bend uses the cubic Hermite remainder instead.

use kurbo::{BezPath, PathEl, Point, Vec2};

use super::{check_cancelled, lerp_point, BendMap, EffectError, MappedLineContext, PreparedMap};
use super::{PatchMap, ProjectiveMap, MAX_SUBDIVISION_DEPTH};

/// Scale-relative allowance for accumulated floating-point rounding.
const ROUNDING_ULPS: f64 = 4096.0;

/// A cubic source under a bicubic patch has degree 18; comparing it with a cubic
/// candidate raises that to 21.
const MAX_TERMS: usize = 22;

/// Pascal's triangle, built once at compile time.
const BINOMIAL: [[f64; MAX_TERMS]; MAX_TERMS] = {
    let mut table = [[0.0; MAX_TERMS]; MAX_TERMS];
    let mut n = 0;
    while n < MAX_TERMS {
        table[n][0] = 1.0;
        let mut k = 1;
        while k <= n {
            table[n][k] = table[n - 1][k - 1] + table[n - 1][k];
            k += 1;
        }
        n += 1;
    }
    table
};

/// Scalar polynomial in the Bernstein basis over `[0, 1]`, kept off the heap.
#[derive(Clone, Copy)]
struct Poly {
    terms: [f64; MAX_TERMS],
    len: usize,
}

impl Poly {
    fn zero(len: usize) -> Self {
        Self {
            terms: [0.0; MAX_TERMS],
            len,
        }
    }

    fn from_fn(len: usize, mut value: impl FnMut(usize) -> f64) -> Self {
        let mut result = Self::zero(len);
        for (index, term) in result.terms[..len].iter_mut().enumerate() {
            *term = value(index);
        }
        result
    }
}

impl std::ops::Deref for Poly {
    type Target = [f64];
    fn deref(&self) -> &[f64] {
        &self.terms[..self.len]
    }
}

fn product(a: &[f64], b: &[f64]) -> Poly {
    let (m, n) = (a.len() - 1, b.len() - 1);
    // Accumulate scaled terms, then remove the scale of the combined degree.
    let mut result = Poly::zero(m + n + 1);
    let mut scaled = [0.0; MAX_TERMS];
    for (j, value) in b.iter().enumerate() {
        scaled[j] = BINOMIAL[n][j] * value;
    }
    for (i, value) in a.iter().enumerate() {
        let left = BINOMIAL[m][i] * value;
        for (term, right) in result.terms[i..=i + n].iter_mut().zip(&scaled) {
            *term += left * right;
        }
    }
    for (term, scale) in result
        .terms
        .iter_mut()
        .zip(&BINOMIAL[m + n])
        .take(m + n + 1)
    {
        *term /= scale;
    }
    result
}

fn halves(values: &Poly) -> (Poly, Poly) {
    let len = values.len;
    let mut work = values.terms;
    let mut left = Poly::zero(len);
    let mut right = Poly::zero(len);
    for level in 0..len {
        let last = len - 1 - level;
        left.terms[level] = work[0];
        right.terms[last] = work[last];
        for i in 0..last {
            work[i] = 0.5 * (work[i] + work[i + 1]);
        }
    }
    (left, right)
}

/// Homogeneous image of one source segment: `(x / w, y / w)`.
#[derive(Clone, Copy)]
struct Image {
    x: Poly,
    y: Poly,
    w: Poly,
}

impl Image {
    fn patch(map: &PatchMap, source: &[Point]) -> Self {
        let degree = source.len() - 1;
        // Bernstein basis of one patch coordinate, composed with the segment.
        let basis = |value: Poly| -> [Poly; 4] {
            let complement = Poly::from_fn(value.len, |i| 1.0 - value[i]);
            let (u2, c2) = (product(&value, &value), product(&complement, &complement));
            let mut result = [
                product(&c2, &complement),
                product(&c2, &value),
                product(&u2, &complement),
                product(&u2, &value),
            ];
            for term in result[1..3].iter_mut().flat_map(|p| &mut p.terms) {
                *term *= 3.0;
            }
            result
        };
        let bu = basis(Poly::from_fn(source.len(), |i| {
            map.frame.local(source[i]).x / map.frame.width
        }));
        let bv = basis(Poly::from_fn(source.len(), |i| {
            map.frame.local(source[i]).y / map.frame.height
        }));
        let mut x = Poly::zero(6 * degree + 1);
        let mut y = x;
        for (basis_u, row) in bu.iter().zip(&map.net) {
            // Sum the controls along v first: four products instead of sixteen.
            let along = |pick: fn(&Point) -> f64| {
                Poly::from_fn(bv[0].len, |k| {
                    row.iter()
                        .zip(&bv)
                        .map(|(control, basis_v)| pick(control) * basis_v[k])
                        .sum()
                })
            };
            let row_x = product(basis_u, &along(|p| p.x));
            let row_y = product(basis_u, &along(|p| p.y));
            for k in 0..x.len {
                x.terms[k] += row_x[k];
                y.terms[k] += row_y[k];
            }
        }
        let w = Poly::from_fn(x.len, |_| 1.0);
        Self { x, y, w }
    }

    fn projective(map: &ProjectiveMap, source: &[Point]) -> Self {
        let m = map.matrix;
        let row = |a: f64, b: f64, c: f64| {
            Poly::from_fn(source.len(), |i| {
                let local = map.frame.local(source[i]);
                a * local.x / map.frame.width + b * local.y / map.frame.height + c
            })
        };
        Self {
            x: row(m[0], m[1], m[2]),
            y: row(m[3], m[4], m[5]),
            w: row(m[6], m[7], m[8]),
        }
    }

    fn halves(&self) -> (Self, Self) {
        let (x0, x1) = halves(&self.x);
        let (y0, y1) = halves(&self.y);
        let (w0, w1) = halves(&self.w);
        (
            Self {
                x: x0,
                y: y0,
                w: w0,
            },
            Self {
                x: x1,
                y: y1,
                w: w1,
            },
        )
    }

    /// Cubic matching both ends and end derivatives, with a bound on its distance
    /// from this image. `None` while the denominator hull is not yet positive.
    fn fit(&self, start: Point, end: Point) -> Option<([Point; 4], f64)> {
        let degree = self.w.len() - 1;
        let minimum = self.w.iter().copied().fold(f64::INFINITY, f64::min);
        if minimum <= 0.0 {
            return None;
        }
        let handle = |at: usize, next: usize, anchor: Point| -> Vec2 {
            let scale = degree as f64 / (3.0 * self.w[at]);
            Vec2::new(
                self.x[next] - self.x[at] - anchor.x * (self.w[next] - self.w[at]),
                self.y[next] - self.y[at] - anchor.y * (self.w[next] - self.w[at]),
            ) * scale
        };
        // `handle` points from the anchor towards the interior at both ends.
        let cubic = [
            start,
            start + handle(0, 1, start),
            end + handle(degree, degree - 1, end),
            end,
        ];
        // Compare numerator and cubic * denominator in the same degree.
        let elevation = [1.0; 4];
        let x = product(&self.x, &elevation);
        let y = product(&self.y, &elevation);
        let cx = product(&cubic.map(|p| p.x), &self.w);
        let cy = product(&cubic.map(|p| p.y), &self.w);
        let distance = (0..x.len())
            .map(|k| (x[k] - cx[k]).hypot(y[k] - cy[k]))
            .fold(0.0, f64::max);
        Some((cubic, distance / minimum))
    }
}

/// One source segment under the circular bend, on a shrinking parameter range.
#[derive(Clone, Copy)]
struct Arc {
    /// Source control points, raised to a cubic.
    source: [Point; 4],
}

impl Arc {
    fn new(source: &[Point]) -> Self {
        let source = match *source {
            [a, b] => [
                a,
                lerp_point(a, b, 1.0 / 3.0),
                lerp_point(a, b, 2.0 / 3.0),
                b,
            ],
            [a, b, c] => [
                a,
                lerp_point(a, b, 2.0 / 3.0),
                lerp_point(c, b, 2.0 / 3.0),
                c,
            ],
            _ => [source[0], source[1], source[2], source[3]],
        };
        Self { source }
    }

    fn halves(&self) -> (Self, Self) {
        let (left, right) = super::split_curve(self.source);
        (Self { source: left }, Self { source: right })
    }

    /// Derivatives below are taken against this piece's own `[0, 1]` parameter, so
    /// the Hermite interval has unit length.
    fn fit(&self, map: &BendMap, start: Point, end: Point) -> ([Point; 4], f64) {
        let p = self.source;
        let sign = map.sweep.signum();
        let turn = map.factor / map.bend.radius_mm;
        let handle = |at: Point, delta: Vec2| -> Vec2 {
            let local = map.frame.local(at);
            let angle = map.start + sign * local.x * turn;
            let radius =
                map.bend.radius_mm - sign * (local.y - map.bend.baseline_mm + map.bend.offset_mm);
            let radial = Vec2::new(angle.cos(), angle.sin());
            let tangent = Vec2::new(-angle.sin(), angle.cos());
            // delta is dP/dt of the source; the factor 3 cancels the Hermite 1/3.
            radial * (-sign * delta.y) + tangent * (radius * sign * turn * delta.x)
        };
        let cubic = [
            start,
            start + handle(p[0], p[1] - p[0]),
            end - handle(p[3], p[3] - p[2]),
            end,
        ];
        let first = [p[1] - p[0], p[2] - p[1], p[3] - p[2]].map(|v| v * 3.0);
        let second = [first[1] - first[0], first[2] - first[1]].map(|v| v * 2.0);
        let third = second[1] - second[0];
        let largest = |values: &[Vec2], pick: fn(Vec2) -> f64| {
            values.iter().map(|v| pick(*v).abs()).fold(0.0, f64::max)
        };
        // Angle derivatives follow x, radius derivatives follow y.
        let a1 = turn * largest(&first, |v| v.x);
        let a2 = turn * largest(&second, |v| v.x);
        let a3 = turn * third.x.abs();
        let r1 = largest(&first, |v| v.y);
        let r2 = largest(&second, |v| v.y);
        let r3 = third.y.abs();
        let r0 = p
            .iter()
            .map(|q| {
                let local = map.frame.local(*q);
                (map.bend.radius_mm - sign * (local.y - map.bend.baseline_mm + map.bend.offset_mm))
                    .abs()
            })
            .fold(0.0, f64::max);
        // Bounds on the derivatives of exp(i * angle), whose fourth angle term is zero.
        let e1 = a1;
        let e2 = a2 + a1 * a1;
        let e3 = a3 + 3.0 * a1 * a2 + a1.powi(3);
        let e4 = 4.0 * a1 * a3 + 3.0 * a2 * a2 + 6.0 * a1 * a1 * a2 + a1.powi(4);
        let fourth = r0 * e4 + 4.0 * r1 * e3 + 6.0 * r2 * e2 + 4.0 * r3 * e1;
        (cubic, fourth / 384.0)
    }
}

// Subdivision keeps pieces on the stack; boxing would allocate on every split.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
enum Piece {
    Image(Image),
    Arc(Arc),
}

impl Piece {
    fn fit(&self, map: &PreparedMap, ends: [Point; 2]) -> Option<([Point; 4], f64)> {
        match (self, map) {
            (Self::Image(image), _) => image.fit(ends[0], ends[1]),
            (Self::Arc(arc), PreparedMap::Bend(bend)) => Some(arc.fit(bend, ends[0], ends[1])),
            (Self::Arc(_), _) => None,
        }
    }

    fn halves(&self) -> (Self, Self) {
        match self {
            Self::Image(image) => {
                let (a, b) = image.halves();
                (Self::Image(a), Self::Image(b))
            }
            Self::Arc(arc) => {
                let (a, b) = arc.halves();
                (Self::Arc(a), Self::Arc(b))
            }
        }
    }

    fn end(&self, map: &PreparedMap) -> Option<Point> {
        match (self, map) {
            (Self::Image(image), _) => {
                let last = image.w.len() - 1;
                Some(Point::new(
                    image.x[last] / image.w[last],
                    image.y[last] / image.w[last],
                ))
            }
            (Self::Arc(arc), PreparedMap::Bend(bend)) => Some(bend.point(arc.source[3])),
            (Self::Arc(_), _) => None,
        }
    }
}

/// Whether the cubic stays within `margin` of its chord, so a line is equivalent.
fn is_chord(cubic: [Point; 4], margin: f64) -> bool {
    let chord = cubic[3] - cubic[0];
    let length_sq = chord.hypot2();
    cubic[1..3].iter().all(|control| {
        let along = if length_sq > 0.0 {
            ((*control - cubic[0]).dot(chord) / length_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (*control - (cubic[0] + chord * along)).hypot() <= margin
    })
}

/// Rebuild one source path, keeping every contour and close marker.
/// Returns the largest certified distance bound among its segments.
pub(super) fn map_path(
    path: &BezPath,
    context: &MappedLineContext<'_>,
) -> Result<(BezPath, f64), EffectError> {
    let mut result = BezPath::new();
    let mut current = Point::ORIGIN;
    let mut start = Point::ORIGIN;
    let mut bound: f64 = 0.0;
    for &element in path.elements() {
        check_cancelled(context.cancelled)?;
        match element {
            PathEl::MoveTo(point) => {
                context.check_room(&result)?;
                result.move_to(context.map.point(point));
                (current, start) = (point, point);
            }
            PathEl::LineTo(end) => {
                bound = bound.max(append_segment(&mut result, context, &[current, end])?);
                current = end;
            }
            PathEl::QuadTo(control, end) => {
                let source = [current, control, end];
                bound = bound.max(append_segment(&mut result, context, &source)?);
                current = end;
            }
            PathEl::CurveTo(first, second, end) => {
                let source = [current, first, second, end];
                bound = bound.max(append_segment(&mut result, context, &source)?);
                current = end;
            }
            PathEl::ClosePath => {
                if current != start {
                    let source = [current, start];
                    bound = bound.max(append_segment(&mut result, context, &source)?);
                }
                context.check_room(&result)?;
                result.close_path();
                current = start;
            }
        }
    }
    Ok((result, bound))
}

/// Append the image of one source segment given by two to four control points.
/// Returns the certified distance bound of what was appended.
fn append_segment(
    output: &mut BezPath,
    context: &MappedLineContext<'_>,
    source: &[Point],
) -> Result<f64, EffectError> {
    let end = source[source.len() - 1];
    let piece = match context.map {
        PreparedMap::Projective(map) => {
            // A homography keeps straight edges straight.
            if source.len() == 2 {
                context.check_room(output)?;
                output.line_to(context.map.point(end));
                return Ok(0.0);
            }
            Piece::Image(Image::projective(map, source))
        }
        PreparedMap::Patch(map) => Piece::Image(Image::patch(map, source)),
        PreparedMap::Bend(_) => Piece::Arc(Arc::new(source)),
        PreparedMap::Affine(_) | PreparedMap::GuideBend(_) => {
            return Err(EffectError::UncertifiableMap {
                stage: context.stage,
            })
        }
    };
    let ends = [context.map.point(source[0]), context.map.point(end)];
    append_piece(output, context, &piece, ends, 0)
}

fn append_piece(
    output: &mut BezPath,
    context: &MappedLineContext<'_>,
    piece: &Piece,
    ends: [Point; 2],
    depth: usize,
) -> Result<f64, EffectError> {
    context.check_room(output)?;
    if let Some((cubic, distance)) = piece.fit(context.map, ends) {
        let scale = cubic
            .iter()
            .map(|p| p.x.abs().max(p.y.abs()))
            .fold(1.0, f64::max);
        let margin = ROUNDING_ULPS * f64::EPSILON * scale;
        // Rounding of the fit itself, plus the chord substitution below.
        let bound = distance + 2.0 * margin;
        if bound.is_finite() && bound <= context.budget {
            if is_chord(cubic, margin) {
                output.line_to(cubic[3]);
            } else {
                output.curve_to(cubic[1], cubic[2], cubic[3]);
            }
            return Ok(bound);
        }
    }
    let limit = EffectError::ApproximationLimit {
        stage: context.stage,
    };
    if depth >= MAX_SUBDIVISION_DEPTH {
        return Err(limit);
    }
    let (left, right) = piece.halves();
    let middle = left.end(context.map).ok_or(limit.clone())?;
    let first = append_piece(output, context, &left, [ends[0], middle], depth + 1)?;
    let second = append_piece(output, context, &right, [middle, ends[1]], depth + 1)?;
    Ok(first.max(second))
}

#[cfg(test)]
mod tests {
    use super::super::{
        envelope_preset, evaluate, evaluate_with_path_limit, CircularBend, Effect, EffectChain,
        EffectStage, EnvelopePreset, Frame, FramePolicy,
    };
    use super::*;
    use crate::effects::BendFit;
    use kurbo::{ParamCurve, ParamCurveNearest, Shape};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn frame() -> Frame {
        Frame::new(0.0, 0.0, 100.0, 50.0).unwrap()
    }

    fn rectangle() -> BezPath {
        kurbo::Rect::new(0.0, 0.0, 100.0, 50.0).to_path(0.001)
    }

    fn mixed() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((100.0, 50.0));
        path.quad_to((60.0, -0.0), (30.0, 40.0));
        path.curve_to((90.0, 50.0), (0.0, 0.0), (10.0, 45.0));
        path.close_path();
        path.move_to((40.0, 20.0));
        path.curve_to((40.0, 20.0), (60.0, 30.0), (60.0, 30.0));
        path
    }

    fn effects() -> Vec<Effect> {
        let point = Point::new;
        let corners = [
            point(10.0, 0.0),
            point(90.0, 5.0),
            point(105.0, 60.0),
            point(0.0, 45.0),
        ];
        let mut all = vec![
            Effect::Perspective { corners },
            Effect::Envelope { corners },
            Effect::CircularBend(CircularBend {
                center: point(50.0, 120.0),
                radius_mm: 90.0,
                start_radians: -2.2,
                sweep_radians: 1.4,
                baseline_mm: 25.0,
                offset_mm: 0.0,
                reverse: false,
                fit: BendFit::StretchToGuide,
            }),
        ];
        let mut net = crate::effects::identity_lattice(frame());
        net[1][1] += Vec2::new(8.0, -6.0);
        net[2][3] += Vec2::new(0.0, 12.0);
        net[0][2] += Vec2::new(-7.0, 0.0);
        all.push(Effect::Lattice { points: net });
        for preset in [
            EnvelopePreset::Arc,
            EnvelopePreset::Wave,
            EnvelopePreset::Bulge,
            EnvelopePreset::Pinch,
        ] {
            all.push(envelope_preset(frame(), preset, 0.15).unwrap());
        }
        all
    }

    fn chain(effects: &[Effect], tolerance_mm: f64) -> EffectChain {
        EffectChain {
            tolerance_mm,
            stages: effects
                .iter()
                .enumerate()
                .map(|(index, effect)| EffectStage {
                    id: index.to_string(),
                    enabled: true,
                    source_frame: frame(),
                    frame_policy: FramePolicy::FitInput,
                    effect: effect.clone(),
                })
                .collect(),
        }
    }

    fn distance(path: &BezPath, point: Point) -> f64 {
        path.segments()
            .map(|s| s.nearest(point, 1.0e-12).distance_sq)
            .fold(f64::INFINITY, f64::min)
            .sqrt()
    }

    fn count(path: &BezPath) -> (usize, usize) {
        path.elements().iter().fold((0, 0), |(l, c), e| match e {
            PathEl::LineTo(_) => (l + 1, c),
            PathEl::CurveTo(..) => (l, c + 1),
            _ => (l, c),
        })
    }

    fn run(source: &BezPath, effect: &Effect, tolerance: f64) -> BezPath {
        evaluate(
            std::slice::from_ref(source),
            &chain(std::slice::from_ref(effect), tolerance),
            &AtomicBool::new(false),
        )
        .unwrap()
        .paths
        .remove(0)
    }

    #[test]
    fn an_aligned_rectangle_keeps_four_sides_712() {
        let effects = effects();
        for effect in &effects[..2] {
            let (lines, curves) = count(&run(&rectangle(), effect, 0.01));
            assert_eq!(curves, 0, "{effect:?}");
            assert!(lines <= 4, "{effect:?}: {lines}");
        }
        for effect in &effects[3..] {
            let (lines, curves) = count(&run(&rectangle(), effect, 0.000_001));
            assert!(lines + curves <= 4, "{effect:?}: {lines} {curves}");
            assert!(curves >= 2, "{effect:?}");
        }
    }

    #[test]
    fn every_result_stays_within_its_reported_bound_in_both_directions_712() {
        for effect in effects() {
            for (source, tolerance) in [(mixed(), 0.01), (mixed(), 0.000_01), (rectangle(), 0.05)] {
                let request = chain(std::slice::from_ref(&effect), tolerance);
                let result = evaluate(
                    std::slice::from_ref(&source),
                    &request,
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert!(result.max_error_mm <= tolerance);
                // Same frame choice as the evaluator, used as an independent sampler.
                let fitted = Frame::covering_bounds(source.bounding_box(), tolerance).unwrap();
                let map = PreparedMap::new(&effect, fitted, 0, tolerance, &AtomicBool::new(false))
                    .unwrap();
                let exact: Vec<Vec<Point>> = source
                    .segments()
                    .map(|s| {
                        (0..=2000)
                            .map(|i| map.point(s.eval(f64::from(i) / 2000.0)))
                            .collect()
                    })
                    .collect();
                for point in exact.iter().flatten().step_by(7) {
                    let gap = distance(&result.paths[0], *point);
                    assert!(
                        gap <= result.max_error_mm + 1.0e-8,
                        "{effect:?} {tolerance}: {gap}"
                    );
                }
                let mut reference = BezPath::new();
                for samples in &exact {
                    reference.move_to(samples[0]);
                    for point in &samples[1..] {
                        reference.line_to(*point);
                    }
                }
                for segment in result.paths[0].segments() {
                    for i in 0..=20 {
                        let gap = distance(&reference, segment.eval(f64::from(i) / 20.0));
                        // The sampled reference has its own sub-micrometre sag.
                        assert!(
                            gap <= result.max_error_mm + 5.0e-5,
                            "{effect:?} {tolerance}: reverse {gap}"
                        );
                    }
                }
                for kind in [
                    |e: &PathEl| matches!(e, PathEl::MoveTo(_)),
                    |e: &PathEl| matches!(e, PathEl::ClosePath),
                ] {
                    assert_eq!(
                        source.elements().iter().filter(|e| kind(e)).count(),
                        result.paths[0]
                            .elements()
                            .iter()
                            .filter(|e| kind(e))
                            .count()
                    );
                }
            }
        }
    }

    #[test]
    fn chained_curve_stages_stay_bounded_cancellable_and_capped_712() {
        let all = effects();
        let request = chain(&[all[3].clone(), all[0].clone(), all[2].clone()], 0.05);
        let source = [rectangle()];
        let cancelled = AtomicBool::new(false);
        let result = evaluate(&source, &request, &cancelled).unwrap();
        assert!(result.max_error_mm <= 0.05);
        let elements = result.paths[0].elements().len();
        assert!(elements < 100, "{elements}");
        assert!(
            matches!(
                evaluate_with_path_limit(&source, &request, &cancelled, source[0].elements().len()),
                Err(EffectError::OutputCapacity { .. })
            ) || elements <= source[0].elements().len()
        );
        cancelled.store(true, Ordering::Relaxed);
        assert!(matches!(
            evaluate(&source, &request, &cancelled),
            Err(EffectError::Cancelled)
        ));
    }

    #[test]
    #[ignore = "measurement"]
    fn report_element_counts_712() {
        for effect in effects() {
            for tolerance in [0.01, 0.05] {
                for (name, source) in [("rect", rectangle()), ("mixed", mixed())] {
                    let started = std::time::Instant::now();
                    let path = run(&source, &effect, tolerance);
                    eprintln!(
                        "{name} {tolerance} {}: {:?} in {:?}",
                        format!("{effect:?}").chars().take(24).collect::<String>(),
                        count(&path),
                        started.elapsed()
                    );
                }
            }
        }
    }
}
