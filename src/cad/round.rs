use super::*;
use kurbo::{Arc, Shape};
use std::f64::consts::{PI, TAU};

/// Positive sweeps follow the page Y axis (clockwise on screen).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Round {
    pub center: Point,
    pub radius: f64,
    pub start: f64,
    pub sweep: f64,
}

impl Round {
    pub fn circle(center: Point, radius: f64) -> Self {
        Self {
            center,
            radius,
            start: 0.,
            sweep: TAU,
        }
    }
    pub fn valid(self) -> bool {
        self.center.is_finite()
            && self.radius.is_finite()
            && self.radius > EPS
            && self.radius <= 1e7
            && self.start.is_finite()
            && self.sweep.abs() <= TAU + 1e-12
            && self.radius * self.sweep.abs() > EPS
    }
    pub fn full(self) -> bool {
        (self.sweep.abs() - TAU).abs() < 1e-12
    }
    pub fn at(self, t: f64) -> Point {
        self.center + Vec2::from_angle(self.start + t * self.sweep) * self.radius
    }
    pub fn parameter(self, p: Point) -> Option<f64> {
        if self.at(0.).distance(p) < EPS {
            return Some(0.);
        }
        if self.at(1.).distance(p) < EPS {
            return Some(1.);
        }
        let angle = (p - self.center).angle();
        let t = ((angle - self.start) * self.sweep.signum()).rem_euclid(TAU) / self.sweep.abs();
        (t <= 1.).then_some(t)
    }
    pub fn path(self) -> BezPath {
        let mut path = Arc::new(
            self.center,
            (self.radius, self.radius),
            self.start,
            self.sweep,
            0.,
        )
        .to_path(1e-6);
        if self.full() {
            path.close_path()
        }
        path
    }
    pub fn through(a: Point, b: Point, c: Point) -> Result<Self> {
        use crate::conic_construction::{evaluate, Mode};
        let frame = evaluate(Mode::CircleThreePoints, [a, b, c]).map_err(|_| Error::Degenerate)?;
        let radius = frame.size[0] * 0.5;
        let center = Point::new(frame.origin[0] + radius, frame.origin[1] + radius);
        let start = (a - center).angle();
        let sweep = ((c - center).angle() - start).rem_euclid(TAU);
        let sweep = if ((b - center).angle() - start).rem_euclid(TAU) > sweep {
            sweep - TAU
        } else {
            sweep
        };
        let arc = Self {
            center,
            radius,
            start,
            sweep,
        };
        if !arc.valid()
            || [a, b, c]
                .iter()
                .any(|&p| (center.distance(p) - radius).abs() > EPS)
        {
            return Err(Error::Degenerate);
        }
        Ok(arc)
    }
}
pub(super) fn construct(mode: Mode, picks: &[Pick], v: Values) -> Result<Primitive> {
    use Mode::*;
    let p = picks[0].point;
    let r = match mode {
        Radius => Round::circle(p, v.radius),
        Diameter => Round::circle(p, v.diameter * 0.5),
        ThreePoints | ArcThree => {
            let arc = Round::through(p, picks[1].point, picks[2].point)?;
            if mode == ArcThree {
                arc
            } else {
                Round::circle(arc.center, arc.radius)
            }
        }
        Half => {
            let q = picks[1].point;
            let center = p.midpoint(q);
            Round {
                center,
                radius: p.distance(q) * 0.5,
                start: (p - center).angle(),
                sweep: if v.reverse { -PI } else { PI },
            }
        }
        Concentric => {
            let Some(Primitive::Round(base)) = picks[0].primitive else {
                return Err(Error::NeedCircle);
            };
            let side = base.center.distance(picks[1].point) - base.radius;
            if side.abs() <= EPS || v.delta <= EPS {
                return Err(Error::Degenerate);
            }
            Round::circle(base.center, base.radius + side.signum() * v.delta)
        }
        _ => return Err(Error::Invalid),
    };
    Ok(Primitive::Round(r))
}
