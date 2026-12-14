//! Intermediate shapes between two source paths.
//!
//! Contours pair in order. Both are cut at the nodes of either one, measured as
//! shares of their length, which leaves their shapes unchanged. Corresponding
//! control points are then interpolated.

use crate::effects::operators::{contours, Contour};
use kurbo::{BezPath, CubicBez, ParamCurve, ParamCurveArclen, PathSeg, Point, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_STEPS: u32 = 500;
const MAX_OUTPUT_ELEMENTS: usize = 100_000;
const ACCURACY: f64 = 1e-6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlendError {
    Cancelled,
    Steps,
    ContourCount(usize, usize),
    OpenAndClosed,
    EmptyContour,
    Capacity,
}

impl std::fmt::Display for BlendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("interpolation cancelled"),
            Self::Steps => write!(f, "use 1 to {MAX_STEPS} intermediate shapes"),
            Self::ContourCount(a, b) => write!(
                f,
                "both shapes need the same number of contours, found {a} and {b}"
            ),
            Self::OpenAndClosed => f.write_str("open and closed contours cannot be interpolated"),
            Self::EmptyContour => f.write_str("a contour has no drawable segment"),
            Self::Capacity => f.write_str("the interpolation exceeds the output limit"),
        }
    }
}

/// One path per intermediate shape, ordered from `first` towards `second`.
pub fn blend(
    first: &BezPath,
    second: &BezPath,
    steps: u32,
    cancel: &AtomicBool,
) -> Result<Vec<BezPath>, BlendError> {
    if !(1..=MAX_STEPS).contains(&steps) {
        return Err(BlendError::Steps);
    }
    let a = contours(first);
    let b = contours(second);
    if a.len() != b.len() || a.is_empty() {
        return Err(BlendError::ContourCount(a.len(), b.len()));
    }
    let mut pairs = Vec::with_capacity(a.len());
    let mut elements = 0usize;
    for (a, b) in a.iter().zip(&b) {
        if cancel.load(Ordering::Relaxed) {
            return Err(BlendError::Cancelled);
        }
        if a.closed != b.closed {
            return Err(BlendError::OpenAndClosed);
        }
        if a.segments.is_empty() || b.segments.is_empty() {
            return Err(BlendError::EmptyContour);
        }
        let count = a.segments.len() + b.segments.len();
        elements = elements.saturating_add((count + 2).saturating_mul(steps as usize));
        if elements > MAX_OUTPUT_ELEMENTS {
            return Err(BlendError::Capacity);
        }
        pairs.push(matched(a, b, cancel)?);
    }
    (1..=steps)
        .map(|step| {
            if cancel.load(Ordering::Relaxed) {
                return Err(BlendError::Cancelled);
            }
            let share = f64::from(step) / f64::from(steps + 1);
            let mut output = BezPath::new();
            for (from, to, closed, lines) in &pairs {
                for (index, (a, b)) in from.iter().zip(to).enumerate() {
                    let mix = |p: Point, q: Point| p.lerp(q, share);
                    let c = CubicBez::new(
                        mix(a.p0, b.p0),
                        mix(a.p1, b.p1),
                        mix(a.p2, b.p2),
                        mix(a.p3, b.p3),
                    );
                    if index == 0 {
                        output.move_to(c.p0);
                    }
                    if lines[index] {
                        output.line_to(c.p3);
                    } else {
                        output.curve_to(c.p1, c.p2, c.p3);
                    }
                }
                if *closed {
                    output.close_path();
                }
            }
            Ok(output)
        })
        .collect()
}

type Matched = (Vec<CubicBez>, Vec<CubicBez>, bool, Vec<bool>);

fn matched(a: &Contour, b: &Contour, cancel: &AtomicBool) -> Result<Matched, BlendError> {
    let mut other = b.segments.clone();
    // Travel both closed contours the same way round, and open ones from the
    // closer ends.
    let reverse = if a.closed {
        signed_area(&a.segments) * signed_area(&other) < 0.0
    } else {
        let ends = |s: &[PathSeg]| (s[0].start(), s[s.len() - 1].end());
        let (a0, a1) = ends(&a.segments);
        let (b0, b1) = ends(&other);
        a0.distance(b1) + a1.distance(b0) < a0.distance(b0) + a1.distance(b1)
    };
    if reverse {
        other = other.iter().rev().map(|s| s.reverse()).collect();
    }
    let first = Measured::new(&a.segments);
    let second = Measured::new(&other);
    let shift = if a.closed {
        start_shift(&first, &second, cancel)?
    } else {
        0.0
    };
    // Node positions of both outlines, as shares of the first one's travel.
    let mut cuts: Vec<f64> = first
        .nodes()
        .chain(second.nodes().map(|n| (n - shift).rem_euclid(1.0)))
        .chain([0.0, 1.0])
        .collect();
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
    if cuts.len() > 1 && 1.0 - cuts[cuts.len() - 2] < 1e-7 {
        cuts.remove(cuts.len() - 2);
    }
    let mut from = Vec::with_capacity(cuts.len());
    let mut to = Vec::with_capacity(cuts.len());
    let mut lines = Vec::with_capacity(cuts.len());
    for span in cuts.windows(2) {
        if cancel.load(Ordering::Relaxed) {
            return Err(BlendError::Cancelled);
        }
        let p = first.piece(span[0], span[1]);
        let q = second.piece(span[0] + shift, span[1] + shift);
        lines.push(matches!(p, PathSeg::Line(_)) && matches!(q, PathSeg::Line(_)));
        from.push(p.to_cubic());
        to.push(q.to_cubic());
    }
    Ok((from, to, a.closed, lines))
}

/// An outline addressed by the share of its length.
struct Measured<'a> {
    segments: &'a [PathSeg],
    /// Share at the start of every segment, followed by one.
    shares: Vec<f64>,
    lengths: Vec<f64>,
}

impl<'a> Measured<'a> {
    fn new(segments: &'a [PathSeg]) -> Self {
        let lengths: Vec<f64> = segments.iter().map(|s| s.arclen(ACCURACY)).collect();
        let total: f64 = lengths.iter().sum::<f64>().max(f64::MIN_POSITIVE);
        let mut travelled = 0.0;
        let mut shares: Vec<f64> = lengths
            .iter()
            .map(|length| {
                let share = travelled / total;
                travelled += length;
                share
            })
            .collect();
        shares.push(1.0);
        Self {
            segments,
            shares,
            lengths,
        }
    }

    fn nodes(&self) -> impl Iterator<Item = f64> + '_ {
        self.shares[..self.segments.len()].iter().copied()
    }

    fn segment_at(&self, share: f64) -> usize {
        self.shares
            .partition_point(|s| *s <= share)
            .saturating_sub(1)
            .min(self.segments.len() - 1)
    }

    fn parameter(&self, index: usize, share: f64) -> f64 {
        let span = self.shares[index + 1] - self.shares[index];
        let local = ((share - self.shares[index]) / span.max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
        if local < 1e-6 {
            0.0
        } else if local > 1.0 - 1e-6 {
            1.0
        } else {
            self.segments[index].inv_arclen(self.lengths[index] * local, ACCURACY)
        }
    }

    fn point(&self, share: f64) -> Point {
        let share = share.rem_euclid(1.0);
        let index = self.segment_at(share);
        self.segments[index].eval(self.parameter(index, share))
    }

    /// The part between two shares that lie within one segment. Shares past
    /// one continue around a closed outline.
    fn piece(&self, from: f64, to: f64) -> PathSeg {
        let middle = (0.5 * (from + to)).rem_euclid(1.0);
        let index = self.segment_at(middle);
        let lap = (0.5 * (from + to)).floor();
        self.segments[index]
            .subsegment(self.parameter(index, from - lap)..self.parameter(index, to - lap))
    }
}

/// Where along the second closed outline to begin so that both travel together,
/// comparing them at one position and size.
fn start_shift(
    first: &Measured<'_>,
    second: &Measured<'_>,
    cancel: &AtomicBool,
) -> Result<f64, BlendError> {
    const PROBES: usize = 48;
    const OFFSETS: usize = 360;
    let sample = |outline: &Measured<'_>, shift: f64| -> Vec<Vec2> {
        (0..PROBES)
            .map(|i| outline.point(i as f64 / PROBES as f64 + shift).to_vec2())
            .collect()
    };
    // Compare outlines at the same position and size.
    let normalized = |points: Vec<Vec2>| {
        let center = points.iter().fold(Vec2::ZERO, |sum, p| sum + *p) / PROBES as f64;
        let spread = (points.iter().map(|p| (*p - center).hypot2()).sum::<f64>() / PROBES as f64)
            .sqrt()
            .max(f64::MIN_POSITIVE);
        points.into_iter().map(move |p| (p - center) / spread)
    };
    let reference: Vec<Vec2> = normalized(sample(first, 0.0)).collect();
    // Nodes of the second outline are natural starts; try them and a regular set.
    let mut best = (f64::INFINITY, 0.0);
    for shift in (0..OFFSETS)
        .map(|i| i as f64 / OFFSETS as f64)
        .chain(second.nodes().take(OFFSETS))
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(BlendError::Cancelled);
        }
        let cost: f64 = normalized(sample(second, shift))
            .zip(&reference)
            .map(|(p, q)| (p - *q).hypot2())
            .sum();
        // Prefer the earlier candidate unless clearly better.
        if cost < best.0 * (1.0 - 1e-9) {
            best = (cost, shift);
        }
    }
    Ok(best.1)
}

fn signed_area(segments: &[PathSeg]) -> f64 {
    use kurbo::ParamCurveArea;
    segments.iter().map(|s| s.signed_area()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    #[test]
    fn squares_interpolate_to_evenly_sized_squares_713() {
        let a = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.001);
        // Reversed and starting at another corner.
        let b = kurbo::Rect::new(40.0, 0.0, 70.0, 30.0)
            .to_path(0.001)
            .reverse_subpaths();
        let result = blend(&a, &b, 3, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.len(), 3);
        for (index, path) in result.iter().enumerate() {
            let size = 15.0 + 5.0 * index as f64;
            let x = 10.0 * (index + 1) as f64;
            let bounds = path.bounding_box();
            assert!((bounds.width() - size).abs() < 1e-6, "{bounds:?}");
            assert!((bounds.height() - size).abs() < 1e-6, "{bounds:?}");
            assert!((bounds.x0 - x).abs() < 1e-6, "{bounds:?}");
            let area = path.area().abs();
            assert!((area - size * size).abs() < 1e-4, "{area} {path:?}");
        }
    }

    #[test]
    fn unequal_node_counts_match_and_invalid_pairs_are_refused_713() {
        let cancel = AtomicBool::new(false);
        let square = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.001);
        let circle = kurbo::Circle::new((30.0, 5.0), 5.0).to_path(1e-6);
        let nodes = contours(&circle)[0].segments.len();
        let result = blend(&square, &circle, 1, &cancel).unwrap();
        let made = contours(&result[0])[0].segments.len();
        assert!(made >= nodes.max(4) && made <= nodes + 4, "{made}");
        // The half-way shape keeps the symmetry of both sources.
        let bounds = result[0].bounding_box();
        assert!(
            (bounds.width() - bounds.height()).abs() < 0.05,
            "{bounds:?}"
        );
        let center = bounds.center();
        let radius = |angle: f64| {
            use kurbo::ParamCurveNearest;
            let probe = center + Vec2::new(angle.cos(), angle.sin()) * 100.0;
            result[0]
                .segments()
                .map(|s| s.nearest(probe, 1e-9).distance_sq.sqrt())
                .fold(f64::INFINITY, f64::min)
        };
        for quarter in 1..4 {
            let turned = radius(0.7 + f64::from(quarter) * std::f64::consts::FRAC_PI_2);
            assert!((turned - radius(0.7)).abs() < 0.06, "{quarter}: {turned}");
        }
        let mut open = BezPath::new();
        open.move_to((0.0, 0.0));
        open.line_to((1.0, 1.0));
        assert_eq!(
            blend(&square, &open, 1, &cancel),
            Err(BlendError::OpenAndClosed)
        );
        let mut two = square.clone();
        for element in circle.elements() {
            two.push(*element);
        }
        assert_eq!(
            blend(&square, &two, 1, &cancel),
            Err(BlendError::ContourCount(1, 2))
        );
        assert_eq!(blend(&square, &circle, 0, &cancel), Err(BlendError::Steps));
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            blend(&square, &circle, 1, &cancel),
            Err(BlendError::Cancelled)
        );
    }
}
