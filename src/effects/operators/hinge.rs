//! Staggered slits that let a flat panel bend (living hinge).
//!
//! Columns of slits cross the closed outline. Neighbouring columns are shifted
//! by half a period so that their bridges never line up.

use kurbo::{Affine, BezPath, PathEl, Point, Shape};

use super::{contours, EffectError, Limits};

const FLATNESS_MM: f64 = 0.005;
const MAX_EDGES: usize = 200_000;
/// Every column looks at every outline edge.
const MAX_WORK: usize = 100_000_000;
const MAX_COLUMNS: usize = 5_000;
/// Slits shorter than this are left out; they would only mark the material.
const MIN_SLIT_MM: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hinge {
    pub cut_mm: f64,
    pub bridge_mm: f64,
    pub spacing_mm: f64,
    /// Direction of the slits; zero runs them along the Y axis.
    pub angle: f64,
    pub keep_outline: bool,
}

pub fn hinge(path: &BezPath, settings: Hinge, limits: &Limits<'_>) -> Result<BezPath, EffectError> {
    let positive = |v: f64| v.is_finite() && v > 0.0;
    if !positive(settings.cut_mm)
        || !positive(settings.bridge_mm)
        || !positive(settings.spacing_mm)
        || !settings.angle.is_finite()
    {
        return Err(limits.invalid("hinge needs positive slit, bridge and spacing"));
    }
    // Work with the slits upright, then turn them back.
    let turn = Affine::rotate_about(settings.angle, path.bounding_box().center());
    let upright = turn.inverse() * path.clone();
    let mut edges: Vec<(Point, Point)> = Vec::new();
    for contour in contours(&upright).into_iter().filter(|c| c.closed) {
        limits.cancelled()?;
        let mut outline = BezPath::new();
        outline.move_to(contour.start);
        for segment in &contour.segments {
            super::push_segment(&mut outline, *segment);
        }
        let mut current = contour.start;
        kurbo::flatten(outline.elements().iter().copied(), FLATNESS_MM, |element| {
            if let PathEl::LineTo(end) = element {
                edges.push((current, end));
                current = end;
            }
        });
        if edges.len() > MAX_EDGES {
            return Err(limits.approximation());
        }
    }
    if edges.is_empty() {
        return Err(limits.invalid("hinge slits need a closed outline"));
    }
    let bounds = edges.iter().fold(
        kurbo::Rect::from_points(edges[0].0, edges[0].1),
        |all, (a, b)| all.union_pt(*a).union_pt(*b),
    );
    let columns = (bounds.width() / settings.spacing_mm).ceil() - 1.0;
    if columns > MAX_COLUMNS as f64 {
        return Err(limits.capacity());
    }
    let columns = columns.max(0.0) as usize;
    if columns.saturating_mul(edges.len()) > MAX_WORK {
        return Err(limits.approximation());
    }
    let first = bounds.center().x - settings.spacing_mm * (columns as f64 - 1.0) * 0.5;
    let period = settings.cut_mm + settings.bridge_mm;
    let mut output = if settings.keep_outline {
        path.clone()
    } else {
        BezPath::new()
    };
    let mut slits = 0usize;
    for column in 0..columns {
        limits.cancelled()?;
        let x = first + settings.spacing_mm * column as f64;
        // Even-odd rule: material lies between successive pairs of crossings.
        let mut crossings: Vec<f64> = edges
            .iter()
            .filter(|(a, b)| (a.x <= x) != (b.x <= x))
            .map(|(a, b)| a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x))
            .collect();
        crossings.sort_by(f64::total_cmp);
        let phase = bounds.center().y + if column % 2 == 0 { 0.0 } else { period * 0.5 };
        for inside in crossings.chunks_exact(2) {
            let (low, high) = (inside[0], inside[1]);
            let mut index = ((low - phase - settings.cut_mm * 0.5) / period).floor();
            loop {
                let from = phase + index * period - settings.cut_mm * 0.5;
                if from >= high {
                    break;
                }
                index += 1.0;
                let (a, b) = (from.max(low), (from + settings.cut_mm).min(high));
                if b - a < MIN_SLIT_MM.min(settings.cut_mm) {
                    continue;
                }
                limits.check(&output)?;
                output.move_to(turn * Point::new(x, a));
                output.line_to(turn * Point::new(x, b));
                slits += 1;
            }
        }
    }
    if slits == 0 {
        return Err(limits.invalid("no slit fits inside the outline with these values"));
    }
    Ok(output)
}
