//! Split each source curve at exact intersections, never at display vertices.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

impl Primitive {
    pub fn at(self, t: f64) -> Point {
        match self {
            Self::Line(l) => l.p0 + (l.p1 - l.p0) * t,
            Self::Round(r) => r.at(t),
        }
    }
    fn parameter(self, p: Point) -> Option<f64> {
        match self {
            Self::Line(l) => {
                let d = l.p1 - l.p0;
                let t = ((p - l.p0).dot(d) / d.hypot2()).clamp(0., 1.);
                (p.distance(self.at(t)) <= EPS).then_some(t)
            }
            Self::Round(r) => {
                if (r.center.distance(p) - r.radius).abs() <= EPS {
                    r.parameter(p)
                } else {
                    None
                }
            }
        }
    }
    pub fn distance(self, p: Point) -> f64 {
        match self {
            Self::Line(l) => {
                let d = l.p1 - l.p0;
                p.distance(self.at(((p - l.p0).dot(d) / d.hypot2()).clamp(0., 1.)))
            }
            Self::Round(r) if r.parameter(p).is_some() => (r.center.distance(p) - r.radius).abs(),
            _ => p.distance(self.at(0.)).min(p.distance(self.at(1.))),
        }
    }
    pub fn portion(self, lo: f64, hi: f64) -> Self {
        match self {
            Self::Line(_) => Self::Line(Line::new(self.at(lo), self.at(hi))),
            Self::Round(r) => Self::Round(Round {
                start: r.start + r.sweep * lo,
                sweep: r.sweep * (hi - lo),
                ..r
            }),
        }
    }
    pub fn reversed(self) -> Self {
        self.portion(1., 0.)
    }
    fn direction(self) -> Vec2 {
        match self {
            Self::Line(l) => l.p1 - l.p0,
            Self::Round(r) => normal(self.at(0.) - r.center) * r.sweep.signum(),
        }
    }
}

fn coincident(a: Primitive, b: Primitive) -> Result<Vec<Point>> {
    for (u, v) in [(a, b), (b, a)] {
        for t in [0., 1.] {
            if let Some(s) = v.parameter(u.at(t)) {
                if v.at(s).distance(v.at(0.)) > EPS && v.at(s).distance(v.at(1.)) > EPS {
                    return Err(Error::Overlap);
                }
            }
        }
        if v.parameter(u.at(0.5)).is_some() {
            return Err(Error::Overlap);
        }
    }
    Ok(vec![a.at(0.), a.at(1.), b.at(0.), b.at(1.)])
}

fn roots(center: Point, axis: Vec2, radius: f64, offset: f64) -> Vec<Point> {
    if offset.abs() > radius + EPS {
        return vec![];
    }
    let h = ((radius - offset) * (radius + offset)).max(0.).sqrt();
    if h < EPS {
        vec![center]
    } else {
        vec![center - axis * h, center + axis * h]
    }
}

pub fn intersections(a: Primitive, b: Primitive) -> Result<Vec<Point>> {
    let points = match (a, b) {
        (Primitive::Line(l), Primitive::Line(m)) => {
            let u = unit(l.p1 - l.p0)?;
            let v = unit(m.p1 - m.p0)?;
            let d = u.cross(v);
            if d.abs() < 1e-13 {
                if (l.p0 - m.p0).cross(u).abs() > EPS {
                    return Ok(vec![]);
                }
                coincident(a, b)?
            } else {
                vec![l.p0 + u * ((m.p0 - l.p0).cross(v) / d)]
            }
        }
        (Primitive::Line(l), Primitive::Round(c)) | (Primitive::Round(c), Primitive::Line(l)) => {
            let u = unit(l.p1 - l.p0)?;
            let foot = l.p0 + u * ((c.center - l.p0).dot(u));
            roots(foot, u, c.radius, foot.distance(c.center))
        }
        (Primitive::Round(r), Primitive::Round(s)) => {
            let d = r.center.distance(s.center);
            if d <= EPS {
                if (r.radius - s.radius).abs() > EPS {
                    return Ok(vec![]);
                }
                coincident(a, b)?
            } else {
                let u = (s.center - r.center) / d;
                let offset = (d + (r.radius - s.radius) * (r.radius + s.radius) / d) * 0.5;
                roots(r.center + u * offset, normal(u), r.radius, offset)
            }
        }
    };
    Ok(points
        .into_iter()
        .filter(|&p| a.parameter(p).is_some() && b.parameter(p).is_some())
        .collect())
}

const MAX_SPANS: usize = 2048;
pub fn split(input: &[Primitive], cancel: &AtomicBool) -> Result<Vec<Primitive>> {
    if input.is_empty() {
        return Err(Error::NeedGuides);
    }
    if input.len() > 256 {
        return Err(Error::TooComplex);
    }
    let mut breaks = vec![vec![]; input.len()];
    let mut count = 0usize;
    for (i, &a) in input.iter().enumerate() {
        if !a.valid() {
            return Err(Error::Invalid);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        for (j, &b) in input.iter().enumerate().skip(i + 1) {
            for p in intersections(a, b)? {
                for k in [i, j] {
                    let t = input[k].parameter(p).ok_or(Error::Invalid)?;
                    if !breaks[k].iter().any(|&v| input[k].at(v).distance(p) < EPS) {
                        breaks[k].push(t);
                        count += 1;
                        if count > MAX_SPANS * 2 {
                            return Err(Error::TooComplex);
                        }
                    }
                }
            }
        }
    }
    let mut spans = Vec::new();
    for (&e, mut ts) in input.iter().zip(breaks) {
        if matches!(e,Primitive::Round(c) if c.full()) {
            if ts.is_empty() {
                ts.push(0.)
            }
            ts.sort_by(f64::total_cmp);
            ts.push(ts[0] + 1.);
        } else {
            ts.extend([0., 1.]);
            ts.sort_by(f64::total_cmp);
        }
        for w in ts.windows(2) {
            let span = e.portion(w[0], w[1]);
            if span.valid() {
                spans.push(span)
            }
        }
        if spans.len() > MAX_SPANS {
            return Err(Error::TooComplex);
        }
    }
    Ok(spans)
}

mod faces;
pub use faces::Graph;

pub fn path(edges: &[Primitive], closed: bool) -> Result<BezPath> {
    let Some(first) = edges.first() else {
        return Err(Error::Disconnected);
    };
    let start = first.at(0.);
    let mut end = start;
    let mut path = BezPath::new();
    path.move_to(start);
    for &e in edges {
        if e.at(0.).distance(end) > EPS {
            return Err(Error::Disconnected);
        }
        for &el in &e.path().elements()[1..] {
            if !matches!(el, kurbo::PathEl::ClosePath) {
                path.push(el)
            }
        }
        end = e.at(1.);
    }
    if closed {
        if end.distance(start) > EPS {
            return Err(Error::Disconnected);
        }
        path.close_path();
    }
    Ok(path)
}

#[derive(Clone, Default)]
pub struct Trace {
    pub edges: Vec<Primitive>,
    used: Vec<usize>,
}
impl Trace {
    pub fn closed(&self) -> bool {
        self.edges
            .first()
            .zip(self.edges.last())
            .is_some_and(|(first, last)| first.at(0.).distance(last.at(1.)) <= EPS)
    }
    pub fn pop(&mut self) {
        self.edges.pop();
        self.used.pop();
    }
    pub fn step(&mut self, spans: &[Primitive], point: Point, tolerance: f64) -> Result<()> {
        if self.closed() {
            return Err(Error::Disconnected);
        }
        let mut selected = None;
        let mut best = tolerance;
        let mut tied = false;
        for (i, &e) in spans.iter().enumerate() {
            let d = e.distance(point);
            if d < best - EPS {
                selected = Some((i, e));
                best = d;
                tied = false;
            } else if (d - best).abs() < EPS {
                tied = true
            }
        }
        if tied {
            return Err(Error::Boundary);
        }
        let (i, mut e) = selected.ok_or(Error::NeedGuides)?;
        if self.used.contains(&i) {
            return Err(Error::Disconnected);
        }
        if let Some(&last) = self.edges.last() {
            let connected = |p: Point| e.at(0.).distance(p) <= EPS || e.at(1.).distance(p) <= EPS;
            if !connected(last.at(1.)) {
                if self.edges.len() != 1 || !connected(last.at(0.)) {
                    return Err(Error::Disconnected);
                }
                self.edges[0] = last.reversed();
            }
            if self.edges.last().unwrap().at(1.).distance(e.at(0.)) > EPS {
                e = e.reversed()
            }
            let end = e.at(1.);
            if self
                .edges
                .iter()
                .skip(1)
                .any(|p| p.at(0.).distance(end) < EPS)
            {
                return Err(Error::Disconnected);
            }
        } else if point.distance(e.at(1.)) < point.distance(e.at(0.)) {
            e = e.reversed()
        }
        self.used.push(i);
        self.edges.push(e);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
