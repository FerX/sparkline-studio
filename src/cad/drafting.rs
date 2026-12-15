//! Source-line visibility and non-machining, object-relative annotations.
use super::EPS;
use kurbo::{Line, Point};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drafting {
    pub construction: bool,
    pub dimensions: Option<Dimensions>,
}

impl Drafting {
    pub fn is_empty(&self) -> bool {
        !self.construction && self.dimensions.is_none()
    }
    pub fn validate(self) -> Result<(), String> {
        if let Some(dim) = self.dimensions {
            if self.construction || !dim.valid() {
                return Err("Invalid CAD dimension definition".into());
            }
        }
        Ok(())
    }
}

/// Each requested value is recomputed from its owner in page space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dimensions {
    pub width: bool,
    pub height: bool,
    pub diameter: bool,
    pub radius: bool,
    pub length: bool,
    pub angle: bool,
    pub offset_mm: f64,
    pub reverse: bool,
}

impl Default for Dimensions {
    fn default() -> Self {
        Self {
            width: false,
            height: false,
            diameter: false,
            radius: false,
            length: false,
            angle: false,
            offset_mm: 6.,
            reverse: false,
        }
    }
}

impl Dimensions {
    pub fn valid(self) -> bool {
        (self.width || self.height || self.diameter || self.radius || self.length || self.angle)
            && (0.1..=10_000.).contains(&self.offset_mm)
            && !(self.diameter && self.radius)
    }
}

/// Clip only the parameter interval. These intersections are never source nodes.
pub fn visible_line(line: Line, [w, h]: [f64; 2]) -> Option<Line> {
    let v = line.p1 - line.p0;
    let (mut lo, mut hi) = (0_f64, 1_f64);
    for (start, delta, limit) in [(line.p0.x, v.x, w), (line.p0.y, v.y, h)] {
        if delta.abs() < EPS {
            if start < -EPS || start > limit + EPS {
                return None;
            }
        } else {
            let a = -start / delta;
            let b = (limit - start) / delta;
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
    }
    if (hi - lo) * v.hypot() <= EPS {
        return None;
    }
    let at = |t: f64| {
        let p = line.p0 + v * t;
        Point::new(p.x.clamp(0., w), p.y.clamp(0., h))
    };
    Some(Line::new(at(lo), at(hi)))
}
