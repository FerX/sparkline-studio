//! Signed contact constraints in a local (x, y, radius) frame.
use super::*;
use kurbo::ParamCurveNearest;

#[derive(Clone, Copy)]
struct Plane([f64; 3], f64);
type V = [f64; 3];
fn cross([a, b, c]: V, [x, y, z]: V) -> V {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn mul(a: V, t: f64) -> V {
    a.map(|u| u * t)
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn constraints(planes: &[Plane], cone: Option<(Vec2, f64)>) -> Vec<V> {
    let [Plane(a, u), Plane(b, v), ..] = *planes else {
        return vec![];
    };
    let d = cross(a, b);
    let len2 = dot(d, d);
    if len2 <= 1e-24 {
        return vec![];
    }
    let base = mul(cross(add(mul(b, u), mul(a, -v)), d), 1. / len2);
    let axis = mul(d, 1. / len2.sqrt());
    if let Some(Plane(n, w)) = planes.get(2) {
        let det = dot(*n, axis);
        if det.abs() <= 1e-12 {
            return vec![];
        }
        return vec![add(base, mul(axis, (w - dot(*n, base)) / det))];
    }
    let Some((q, k)) = cone else { return vec![] };
    let [dx, dy, dr] = axis;
    let [x, y, r] = add(base, [-q.x, -q.y, k]);
    kurbo::common::solve_quadratic(
        x * x + y * y - r * r,
        2. * (x * dx + y * dy - r * dr),
        dx * dx + dy * dy - dr * dr,
    )
    .into_iter()
    .map(|t| add(base, mul(axis, t)))
    .collect()
}

fn contact(edge: Primitive, c: Round, sign: f64) -> bool {
    match edge {
        Primitive::Line(l) => {
            let v = l.p1 - l.p0;
            let t = (c.center - l.p0).dot(v) / v.hypot2();
            let nearest = l.p0 + v * t.clamp(0., 1.);
            (c.center.distance(nearest) - c.radius).abs() <= EPS
                && (nearest - (l.p0 + v * t)).hypot() <= EPS
        }
        Primitive::Round(a) => {
            let distance = c.radius + sign * a.radius;
            if distance.abs() <= EPS {
                return false;
            }
            let contact = a.center + (c.center - a.center) * (sign * a.radius / distance);
            (c.center.distance(a.center) - distance.abs()).abs() <= EPS
                && (a.radius - contact.distance(a.center)).abs() <= EPS
                && (c.radius - contact.distance(c.center)).abs() <= EPS
                && a.parameter(contact).is_some()
        }
    }
}

fn candidates(edges: &[Primitive], fixed: Option<f64>) -> Result<Vec<Round>> {
    if edges.len() + usize::from(fixed.is_some()) != 3
        || fixed.is_some_and(|r| !r.is_finite() || r <= EPS)
    {
        return Err(Error::Invalid);
    }
    let origin = match edges[0] {
        Primitive::Round(r) => r.center,
        Primitive::Line(l) => l.p0,
    };
    let mut result: Vec<Round> = vec![];
    for mask in 0..1 << edges.len() {
        let sign = |i: usize| if mask & (1usize << i) == 0 { 1. } else { -1. };
        let mut planes = Vec::with_capacity(3);
        if let Some(r) = fixed {
            planes.push(Plane([0., 0., 1.], r))
        }
        let mut cone: Option<(Vec2, f64)> = None;
        for (i, &edge) in edges.iter().enumerate() {
            match edge {
                Primitive::Line(l) => {
                    let n = normal(unit(l.p1 - l.p0)?);
                    planes.push(Plane([n.x, n.y, -sign(i)], (l.p0 - origin).dot(n)));
                }
                Primitive::Round(r) => {
                    let q = r.center - origin;
                    let k = r.radius * sign(i);
                    if let Some((o, s)) = cone {
                        planes.push(Plane(
                            [q.x - o.x, q.y - o.y, k - s],
                            (q.hypot2() - o.hypot2() - k * k + s * s) * 0.5,
                        ));
                    } else {
                        cone = Some((q, k))
                    }
                }
            }
        }
        for [x, y, r] in constraints(&planes, cone) {
            let c = Round::circle(origin + Vec2::new(x, y), r);
            if c.valid()
                && fixed.is_none_or(|value| (r - value).abs() <= EPS)
                && edges
                    .iter()
                    .enumerate()
                    .all(|(i, &e)| contact(e, c, sign(i)))
                && !result
                    .iter()
                    .any(|a| a.center.distance(c.center) < EPS && (a.radius - r).abs() < EPS)
            {
                result.push(c)
            }
        }
    }
    Ok(result)
}

fn common(a: Round, b: Round) -> Result<Vec<Line>> {
    let v = b.center - a.center;
    let d = unit(v)?;
    let mut lines = Vec::new();
    for s in [1., -1.] {
        let cosine = (a.radius - s * b.radius) / v.hypot();
        if cosine.abs() >= 1. {
            continue;
        }
        let sine = (1. - cosine * cosine).sqrt();
        for k in [sine, -sine] {
            let n = d * cosine + normal(d) * k;
            let p = a.center + n * a.radius;
            let q = b.center + n * (s * b.radius);
            if p.distance(q) > EPS && a.parameter(p).is_some() && b.parameter(q).is_some() {
                lines.push(Line::new(p, q))
            }
        }
    }
    Ok(lines)
}

pub(super) fn choose(mode: Mode, picks: &[Pick], v: Values) -> Result<Primitive> {
    let target = picks.last().ok_or(Error::Invalid)?.point;
    if mode == Mode::Common {
        let (Some(Primitive::Round(a)), Some(Primitive::Round(b))) =
            (picks[0].primitive, picks[1].primitive)
        else {
            return Err(Error::NeedCircle);
        };
        let score = |l: &Line| l.nearest(target, EPS).distance_sq;
        return common(a, b)?
            .into_iter()
            .min_by(|a, b| score(a).total_cmp(&score(b)))
            .map(Primitive::Line)
            .ok_or(Error::NoSolution);
    }
    let mut edges = Vec::new();
    for (i, p) in picks.iter().enumerate().take(picks.len() - 1) {
        if mode == Mode::TangentPoint && i == 1 {
            edges.push(Primitive::Round(Round::circle(p.point, 0.)))
        } else {
            edges.push(p.primitive.ok_or(Error::NeedEdge)?)
        }
    }
    let fixed = (mode != Mode::TangentThree).then_some(v.tangent_diameter / 2.);
    let score = |c: &Round| c.center.distance(target);
    candidates(&edges, fixed)?
        .into_iter()
        .min_by(|a, b| score(a).total_cmp(&score(b)))
        .map(Primitive::Round)
        .ok_or(Error::NoSolution)
}

#[cfg(test)]
mod tests;
