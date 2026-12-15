//! Finite CAD constructions in page coordinates. No view or document ownership.
pub mod contours;
mod drafting;
pub use drafting::{visible_line, Dimensions, Drafting};
pub mod joints;
mod round;
mod tangents;
use kurbo::{BezPath, Line, Point, Vec2};
pub use round::Round;

pub const EPS: f64 = 1e-7;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    OutsidePage,
    Degenerate,
    NeedLine,
    NeedCircle,
    NeedEdge,
    NoSolution,
    NeedGuides,
    NoRegion,
    Boundary,
    Disconnected,
    Overlap,
    Cancelled,
    Busy,
    ClosedRequired,
    DoesNotFit,
    NoMatch,
    DifferentParts,
    Protected,
    Incompatible,
    Invalid,
    WorkLayer,
    Hidden,
    TooComplex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Axes,
    Through,
    Horizontal,
    Vertical,
    Parallel,
    Perpendicular,
    Bisector,
    Angle,
    Segment,
    Radius,
    Diameter,
    ThreePoints,
    Concentric,
    ArcThree,
    Half,
    TangentPoint,
    TangentPair,
    TangentThree,
    Common,
    Trace,
    Region,
    Fingers,
    ResizeSlots,
    ResizeTabs,
    CurvedSlot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Values {
    pub exact: bool,
    pub x: f64,
    pub y: f64,
    pub angle: f64,
    pub length: f64,
    pub offset: f64,
    pub radius: f64,
    pub diameter: f64,
    pub tangent_diameter: f64,
    pub delta: f64,
    pub reverse: bool,
    pub as_guide: bool,
}
impl Default for Values {
    fn default() -> Self {
        Self {
            exact: false,
            x: 20.,
            y: 20.,
            angle: 30.,
            length: 40.,
            offset: 10.,
            radius: 15.,
            diameter: 30.,
            tangent_diameter: 17.6,
            delta: 5.,
            reverse: false,
            as_guide: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Primitive {
    Line(Line),
    Round(Round),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub point: Point,
    pub primitive: Option<Primitive>,
}
impl Pick {
    pub fn at(point: Point) -> Self {
        Self {
            point,
            primitive: None,
        }
    }
    fn line(self) -> Result<Line> {
        match self.primitive {
            Some(Primitive::Line(line)) => Ok(line),
            _ => Err(Error::NeedLine),
        }
    }
}

impl Mode {
    pub fn construction_line(self) -> bool {
        matches!(
            self,
            Self::Axes
                | Self::Through
                | Self::Horizontal
                | Self::Vertical
                | Self::Parallel
                | Self::Perpendicular
                | Self::Bisector
                | Self::Angle
        )
    }
    pub fn count(self) -> usize {
        match self {
            Self::Through | Self::Parallel | Self::Perpendicular => 2,
            Self::Half | Self::Concentric => 2,
            Self::Bisector
            | Self::ThreePoints
            | Self::ArcThree
            | Self::TangentPoint
            | Self::TangentPair
            | Self::Common => 3,
            Self::TangentThree => 4,
            _ => 1,
        }
    }
    pub fn reference(self, index: usize) -> bool {
        index
            < match self {
                Self::Parallel | Self::Perpendicular | Self::Concentric | Self::TangentPoint => 1,
                Self::TangentPair | Self::Common => 2,
                Self::TangentThree => 3,
                _ => 0,
            }
    }
    pub fn joint(self) -> bool {
        matches!(
            self,
            Self::Fingers | Self::ResizeSlots | Self::ResizeTabs | Self::CurvedSlot
        )
    }
    pub fn round(self) -> bool {
        matches!(
            self,
            Self::Radius
                | Self::Diameter
                | Self::ThreePoints
                | Self::Concentric
                | Self::ArcThree
                | Self::Half
                | Self::TangentPoint
                | Self::TangentPair
                | Self::TangentThree
                | Self::Common
        )
    }
    pub fn guide(self, v: Values) -> bool {
        if self.round() {
            v.as_guide
        } else {
            !self.joint() && !matches!(self, Self::Segment | Self::Trace | Self::Region)
        }
    }
}

impl Primitive {
    pub fn path(self) -> BezPath {
        match self {
            Self::Round(r) => r.path(),
            Self::Line(line) => {
                let mut path = BezPath::new();
                path.move_to(line.p0);
                path.line_to(line.p1);
                path
            }
        }
    }
    pub fn valid(self) -> bool {
        match self {
            Self::Round(r) => r.valid(),
            Self::Line(l) => l.p0.is_finite() && l.p1.is_finite() && l.p0.distance(l.p1) > EPS,
        }
    }
}

pub fn unit(d: Vec2) -> Result<Vec2> {
    let len = d.hypot();
    if len.is_finite() && len > EPS {
        Ok(d / len)
    } else {
        Err(Error::Degenerate)
    }
}
fn normal(d: Vec2) -> Vec2 {
    Vec2::new(-d.y, d.x)
}

/// A segment spanning the whole active page even for an off-page input.
fn construction(p: Point, dir: Vec2, page: [f64; 2]) -> Result<Primitive> {
    let d = unit(dir)?;
    let center = Point::new(page[0] / 2., page[1] / 2.);
    let foot = p + d * (center - p).dot(d);
    let extent = page[0].hypot(page[1]).max(p.distance(foot) + 1.);
    Ok(Primitive::Line(Line::new(
        foot - d * extent,
        foot + d * extent,
    )))
}

pub fn construct(
    mode: Mode,
    picks: &[Pick],
    values: Values,
    page: [f64; 2],
) -> Result<Vec<Primitive>> {
    if picks.len() != mode.count()
        || picks.iter().any(|v| !v.point.is_finite())
        || page.iter().any(|v| !v.is_finite() || *v <= 0.)
    {
        return Err(Error::Invalid);
    }
    let p = picks[0].point;
    let x = Vec2::new(1., 0.);
    let y = Vec2::new(0., 1.);
    let angle = Vec2::from_angle(-values.angle.to_radians());
    let single = match mode {
        Mode::Radius
        | Mode::Diameter
        | Mode::ThreePoints
        | Mode::Concentric
        | Mode::ArcThree
        | Mode::Half => round::construct(mode, picks, values)?,
        Mode::TangentPoint | Mode::TangentPair | Mode::TangentThree | Mode::Common => {
            tangents::choose(mode, picks, values)?
        }
        Mode::Trace
        | Mode::Region
        | Mode::Fingers
        | Mode::ResizeSlots
        | Mode::ResizeTabs
        | Mode::CurvedSlot => return Err(Error::Invalid),
        Mode::Axes => return Ok(vec![construction(p, x, page)?, construction(p, y, page)?]),
        Mode::Through => construction(p, picks[1].point - p, page)?,
        Mode::Horizontal => construction(
            if values.exact {
                Point::new(p.x, values.y)
            } else {
                p
            },
            x,
            page,
        )?,
        Mode::Vertical => construction(
            if values.exact {
                Point::new(values.x, p.y)
            } else {
                p
            },
            y,
            page,
        )?,
        Mode::Angle => construction(p, angle, page)?,
        Mode::Segment => {
            if values.length <= EPS {
                return Err(Error::Invalid);
            }
            Primitive::Line(Line::new(p, p + angle * values.length))
        }
        Mode::Bisector => {
            let v = picks[1].point;
            let first = unit(p - v)?;
            let second = unit(picks[2].point - v)?;
            if first.cross(second).abs() <= 1e-12 {
                return Err(Error::Degenerate);
            }
            construction(v, first + second, page)?
        }
        Mode::Parallel | Mode::Perpendicular => {
            let base = picks[0].line()?;
            let dir = unit(base.p1 - base.p0)?;
            let n = normal(dir);
            let target = picks[1].point;
            if mode == Mode::Perpendicular {
                construction(target, n, page)?
            } else {
                let side = (target - base.p0).dot(n);
                if side.abs() <= EPS || values.offset <= EPS {
                    return Err(Error::Degenerate);
                }
                construction(base.p0 + n * (side.signum() * values.offset), dir, page)?
            }
        }
    };
    if !single.valid() {
        return Err(Error::Degenerate);
    }
    Ok(vec![single])
}

#[cfg(test)]
mod tests;
