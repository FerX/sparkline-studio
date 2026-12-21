//! Portable vector tiles. No original file name, XML or resource resolver survives import.
use super::{FillError, Stroke};
use crate::document::{Geometry, Op};
use kurbo::PathEl;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_BYTES: usize = 256 * 1024;
const MAX_OPS: usize = 4096;
const MAX_POINTS: usize = 16384;
const LIMIT: &str = "SVG tile exceeds 256 KiB or 4096 path operations";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Op>")]
pub struct SvgTile(Vec<Op>);

impl TryFrom<Vec<Op>> for SvgTile {
    type Error = &'static str;
    fn try_from(ops: Vec<Op>) -> Result<Self, Self::Error> {
        if ops.is_empty() || ops.len() > MAX_OPS {
            return Err(LIMIT);
        }
        let valid = |p: [f64; 2]| p.into_iter().all(|v| (-32. ..=32.).contains(&v));
        let mut current = None;
        let mut drawn = false;
        for op in &ops {
            match *op {
                Op::M(p) if valid(p) && (current.is_none() || drawn) => {
                    current = Some(p);
                    drawn = false;
                }
                Op::L(p) if current.is_some_and(|q| q != p) && valid(p) => {
                    current = Some(p);
                    drawn = true;
                }
                Op::Q(a, p) if current.is_some() && valid(a) && valid(p) => {
                    current = Some(p);
                    drawn = true;
                }
                Op::C(a, b, p) if current.is_some() && valid(a) && valid(b) && valid(p) => {
                    current = Some(p);
                    drawn = true;
                }
                Op::Z if current.is_some() && drawn => current = None,
                _ => return Err("Invalid or empty SVG tile subpath"),
            }
        }
        if !drawn {
            return Err("Empty SVG tile");
        }
        let b = Geometry::Path { ops: ops.clone() }.bounds([0.; 2], [1.; 2]);
        if b.x0 < -1e-9
            || b.y0 < -1e-9
            || b.x1 > 1. + 1e-9
            || b.y1 > 1. + 1e-9
            || b.width().max(b.height()) <= 0.
        {
            return Err("SVG geometry must stay within the tile");
        }
        Ok(Self(ops))
    }
}
impl SvgTile {
    pub fn read(path: &Path, cancel: &AtomicBool) -> Result<Self, String> {
        let failure = "Cannot read the SVG file";
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let meta = path.metadata().map_err(|_| failure)?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return Err(LIMIT.into());
        }
        let mut data = Vec::new();
        std::fs::File::open(path)
            .map_err(|_| failure)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| failure)?;
        Self::parse(&data, cancel)
    }

    pub fn parse(data: &[u8], cancel: &AtomicBool) -> Result<Self, String> {
        if data.len() > MAX_BYTES {
            return Err(LIMIT.into());
        }
        let ops = crate::svg_io::tile_ops(data, cancel)?;
        let tile = Self::try_from(ops)?;
        tile.strokes(10., cancel)
            .map_err(|error| error.to_string())?;
        Ok(tile)
    }

    /// Center vector artwork in the unit tile without stretching its shorter axis.
    pub(crate) fn from_symbol(
        proposal: &crate::symbols::SymbolPlacementProposal,
    ) -> Result<Self, String> {
        proposal.stored.validate()?;
        let [w, h] = proposal.footprint_mm;
        let side = w.max(h);
        if !w.is_finite() || !h.is_finite() || w < 0. || h < 0. || side <= 0. {
            return Err("Invalid symbol footprint".into());
        }
        let point = |p: kurbo::Point| {
            [
                (p.x + (side - w) / 2.) / side,
                (p.y + (side - h) / 2.) / side,
            ]
        };
        let mut ops = Vec::new();
        for path in &proposal.paths {
            if path.elements().len() > MAX_OPS - ops.len() {
                return Err(LIMIT.into());
            }
            ops.extend(path.elements().iter().map(|el| match *el {
                PathEl::MoveTo(p) => Op::M(point(p)),
                PathEl::LineTo(p) => Op::L(point(p)),
                PathEl::QuadTo(a, p) => Op::Q(point(a), point(p)),
                PathEl::CurveTo(a, b, p) => Op::C(point(a), point(b), point(p)),
                PathEl::ClosePath => Op::Z,
            }));
        }
        Ok(Self::try_from(ops)?)
    }

    pub fn len_ops(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn strokes(&self, side: f64, cancel: &AtomicBool) -> Result<Vec<Stroke>, FillError> {
        use crate::curve_flatten::{self, FlattenError};
        let path = Geometry::Path {
            ops: self.0.clone(),
        }
        .path([0.; 2], [1.; 2]);
        let mut start = None;
        let mut lines: Vec<Stroke> = Vec::new();
        let mut left = MAX_POINTS;
        let result = curve_flatten::flatten(
            path.elements().iter().copied(),
            (0.005 / side).min(0.001),
            cancel,
            4 * 1024 * 1024,
            |el| {
                left = left
                    .checked_sub(1)
                    .ok_or("SVG tile is too detailed for this size")?;
                match el {
                    PathEl::MoveTo(p) => {
                        start = Some([p.x, p.y]);
                        lines.push(vec![[p.x, p.y]]);
                    }
                    PathEl::LineTo(p) => {
                        let line = lines.last_mut().ok_or("Missing SVG stroke")?;
                        let next = [p.x, p.y];
                        if line.last() != Some(&next) {
                            line.push(next);
                        }
                    }
                    PathEl::ClosePath => {
                        let p = start.take().ok_or("Missing SVG start")?;
                        let line = lines.last_mut().ok_or("Missing SVG stroke")?;
                        if line.last() != Some(&p) {
                            line.push(p);
                        }
                    }
                    _ => return Err("Unexpected unflattened SVG curve"),
                }
                Ok(())
            },
        );
        result.map_err(|error| match error {
            FlattenError::Cancelled => FillError::Cancelled,
            FlattenError::Output(detail) => FillError::InvalidGeometry(detail.into()),
            _ => FillError::WorkLimit(LIMIT.into()),
        })?;
        if lines.iter().any(|l| l.len() < 2) {
            return Err(FillError::InvalidGeometry("Empty SVG stroke".into()));
        }
        Ok(lines)
    }
}
