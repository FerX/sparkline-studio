//! Profile editing in page millimetres, independent of placement and zoom.
use super::*;
use kurbo::{ParamCurve, PathEl, PathSeg, Shape};
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub count: usize,
    pub margin: f64,
    pub clearance: f64,
    pub thickness: f64,
    pub swap: bool,
    pub old: f64,
    pub replacement: f64,
    pub tolerance: f64,
    pub depth: bool,
    pub radius: f64,
    pub width: f64,
    pub angle: f64,
    pub sweep: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            count: 3,
            margin: 1.,
            clearance: 0.,
            thickness: 3.,
            swap: false,
            old: 3.,
            replacement: 4.,
            tolerance: 0.03,
            depth: false,
            radius: 20.,
            width: 4.,
            angle: 0.,
            sweep: 90.,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Edge {
    pub id: u64,
    pub part: usize,
    pub index: usize,
    pub line: Line,
}

pub struct Contour {
    pub segments: Vec<PathSeg>,
    orientation: f64,
}
impl Contour {
    fn line(&self, i: usize) -> Result<Line> {
        match self.segments.get(i) {
            Some(PathSeg::Line(l)) => Ok(*l),
            _ => Err(Error::NeedLine),
        }
    }
    fn path(&self) -> BezPath {
        let mut path = BezPath::new();
        path.move_to(self.segments[0].start());
        for s in &self.segments {
            path.push(s.as_path_el())
        }
        path.close_path();
        path
    }
}

pub fn contours(path: &BezPath) -> Result<Vec<Contour>> {
    if path.elements().len() > 1024 {
        return Err(Error::TooComplex);
    }
    let mut parts = vec![];
    let mut start = 0;
    for (i, &el) in path.elements().iter().enumerate() {
        if matches!(el, PathEl::MoveTo(_)) && i != start {
            return Err(Error::ClosedRequired);
        }
        if !matches!(el, PathEl::ClosePath) {
            continue;
        }
        let curve = BezPath::from_vec(path.elements()[start..=i].to_vec());
        let segments: Vec<_> = curve.segments().collect();
        if segments.len() < 2
            || curve.area().abs() < EPS
            || segments.iter().any(|s| s.start().distance(s.end()) <= EPS)
        {
            return Err(Error::Degenerate);
        }
        parts.push(Contour {
            segments,
            orientation: curve.area().signum(),
        });
        start = i + 1;
    }
    if start != path.elements().len() || parts.is_empty() {
        return Err(Error::ClosedRequired);
    }
    if parts.len() > 32 {
        return Err(Error::TooComplex);
    }
    if parts.len() > 1 {
        let curves: Vec<_> = parts.iter().map(Contour::path).collect();
        for (i, part) in parts.iter_mut().enumerate() {
            let depth = curves
                .iter()
                .enumerate()
                .filter(|(k, p)| *k != i && p.winding(part.segments[0].start()) != 0)
                .count();
            if depth % 2 == 1 {
                part.orientation *= -1.
            }
        }
    }
    Ok(parts)
}

fn joined(parts: &[Contour]) -> BezPath {
    let mut p = BezPath::new();
    for c in parts {
        for el in c.path().into_elements() {
            p.push(el)
        }
    }
    p
}

pub fn fingers(path: &BezPath, edge: Edge, span: f64, tabs: bool, s: Settings) -> Result<BezPath> {
    if !(1..=64).contains(&s.count)
        || !span.is_finite()
        || s.margin < 0.
        || s.thickness <= EPS
        || !s.thickness.is_finite()
    {
        return Err(Error::Invalid);
    }
    let mut parts = contours(path)?;
    let c = parts.get_mut(edge.part).ok_or(Error::Invalid)?;
    let l = c.line(edge.index)?;
    if l != edge.line {
        return Err(Error::Cancelled);
    }
    let d = unit(l.p1 - l.p0)?;
    let h = normal(d) * c.orientation * if tabs { -s.thickness } else { s.thickness };
    let pitch = (span - 2. * s.margin) / (2 * s.count + 1) as f64;
    let width = pitch
        + if tabs {
            -s.clearance / 2.
        } else {
            s.clearance / 2.
        };
    let length = l.p0.distance(l.p1);
    if !width.is_finite() || span > length + EPS || width <= EPS || 2. * pitch - width <= EPS {
        return Err(Error::DoesNotFit);
    }
    let mut points = vec![l.p0];
    for i in 0..s.count {
        let center = (length - span) * 0.5 + s.margin + (2. * i as f64 + 1.5) * pitch;
        let a = l.p0 + d * (center - width * 0.5);
        let b = l.p0 + d * (center + width * 0.5);
        points.extend([a, a + h, b + h, b]);
    }
    points.push(l.p1);
    c.segments.splice(
        edge.index..=edge.index,
        points
            .windows(2)
            .map(|p| PathSeg::Line(Line::new(p[0], p[1]))),
    );
    Ok(joined(&parts))
}

/// A round-ended slot around a pivot, starting on the given radial axis.
/// Both end caps are true semicircles tangent to the circular boundaries.
pub fn curved_slot(pivot: Point, s: Settings) -> Result<BezPath> {
    let half = s.width / 2.;
    let angle = -s.angle.to_radians();
    let sweep = -s.sweep.to_radians();
    if ![s.width, s.radius, s.angle, s.sweep]
        .iter()
        .all(|v| v.is_finite())
        || half <= EPS
        || s.radius - half <= EPS
        || sweep.abs() <= EPS
        || sweep.abs() >= 2. * PI
        || (sweep.abs() > PI && s.radius * (sweep.abs() / 2.).sin() <= half + EPS)
    {
        return Err(Error::DoesNotFit);
    }
    let arc = |center, radius, start, sweep| {
        Primitive::Round(Round {
            center,
            radius,
            start,
            sweep,
        })
    };
    let cap = PI * sweep.signum();
    let start = pivot + Vec2::from_angle(angle) * s.radius;
    let end = pivot + Vec2::from_angle(angle + sweep) * s.radius;
    let edges = [
        arc(pivot, s.radius + half, angle, sweep),
        arc(end, half, angle + sweep, cap),
        arc(pivot, s.radius - half, angle + sweep, -sweep),
        arc(start, half, angle + PI, cap),
    ];
    if !edges.iter().all(|e| e.valid()) {
        return Err(Error::Invalid);
    }
    super::contours::path(&edges, true)
}

fn set_vertex(segments: &mut [PathSeg], index: usize, point: Point) -> Result<()> {
    let n = segments.len();
    let i = index % n;
    let PathSeg::Line(next) = &mut segments[i] else {
        return Err(Error::Incompatible);
    };
    next.p0 = point;
    let PathSeg::Line(prev) = &mut segments[(i + n - 1) % n] else {
        return Err(Error::Incompatible);
    };
    prev.p1 = point;
    Ok(())
}

fn resize_part(c: &mut Contour, tabs: bool, s: Settings) -> Result<usize> {
    let n = c.segments.len();
    if n < 6 {
        return Ok(0);
    }
    let mut changes = vec![None; n];
    let mut count = 0;
    for i in 0..n {
        // Five consecutive straight edges: shoulder, leg, end, return, shoulder.
        let lines = [
            (i + n - 2) % n,
            (i + n - 1) % n,
            i,
            (i + 1) % n,
            (i + 2) % n,
        ]
        .map(|j| c.line(j));
        let [Ok(before), Ok(left), Ok(end), Ok(right), Ok(after)] = lines else {
            continue;
        };
        let d = unit(end.p1 - end.p0)?;
        let h = left.p1 - left.p0;
        let axis = unit(h)?;
        let width = end.p0.distance(end.p1);
        let depth = h.hypot();
        if axis.dot(d).abs() > 1e-7
            || (h + (right.p1 - right.p0)).hypot() > EPS
            || (unit(before.p1 - before.p0)? - d).hypot() > 1e-7
            || (unit(after.p1 - after.p0)? - d).hypot() > 1e-7
        {
            continue;
        }
        let outward = axis.dot(normal(d)) * c.orientation < 0.;
        let value = if s.depth { depth } else { width };
        if outward != tabs || (value - s.old).abs() > s.tolerance + EPS {
            continue;
        }
        let change = s.replacement - value;
        if change.abs() <= EPS {
            continue;
        }
        let mut assign = |index: usize, p: Point| -> Result<()> {
            if changes[index % n].replace(p).is_some() {
                return Err(Error::Incompatible);
            }
            Ok(())
        };
        if s.depth {
            assign(i, end.p0 + axis * change)?;
            assign(i + 1, end.p1 + axis * change)?;
        } else {
            let shift = d * (change / 2.);
            assign(i + n - 1, left.p0 - shift)?;
            assign(i, end.p0 - shift)?;
            assign(i + 1, end.p1 + shift)?;
            assign(i + 2, right.p1 + shift)?;
        }
        count += 1;
    }
    let before = c.segments.clone();
    for (i, p) in changes.into_iter().enumerate() {
        if let Some(p) = p {
            set_vertex(&mut c.segments, i, p)?
        }
    }
    for (old, new) in before.iter().zip(&c.segments) {
        if let (PathSeg::Line(a), PathSeg::Line(b)) = (old, new) {
            if (b.p1 - b.p0).dot(unit(a.p1 - a.p0)?) <= EPS {
                return Err(Error::DoesNotFit);
            }
        }
    }
    Ok(count)
}

pub fn resize(path: &BezPath, tabs: bool, s: Settings) -> Result<(BezPath, usize)> {
    if ![s.old, s.replacement, s.tolerance]
        .iter()
        .all(|v| v.is_finite())
        || s.old <= EPS
        || s.replacement <= EPS
        || s.tolerance < 0.
        || s.tolerance >= s.old
    {
        return Err(Error::Invalid);
    }
    let mut parts = contours(path)?;
    let mut count = 0;
    for c in &mut parts {
        count += resize_part(c, tabs, s)?
    }
    if count == 0 {
        return Err(Error::NoMatch);
    }
    Ok((joined(&parts), count))
}

#[cfg(test)]
mod tests;
