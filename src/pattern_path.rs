//! Copies of a pattern bent along a guide path.
//!
//! The pattern width follows the guide length and its height the guide normal.
//! The guide is split at its corners and each stretch gets whole copies, so no
//! copy is torn across a corner. Mapped outlines are sampled within the
//! tolerance and then rebuilt with few curves.

use crate::effects::operators::{contours, simplify_path, Limits};
use crate::effects::EffectError;
use kurbo::{BezPath, ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathSeg, Point, Shape, Vec2};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_COPIES: usize = 2_000;
const MAX_SAMPLES: usize = 400_000;
const ACCURACY: f64 = 1e-7;
const CORNER_RADIANS: f64 = 0.26;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatternMode {
    /// Whole copies, stretched slightly to fill each stretch exactly.
    #[default]
    Fill,
    /// Whole copies at their own width, centred on each stretch.
    Keep,
    /// One copy stretched over each stretch.
    Single,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatternSettings {
    pub mode: PatternMode,
    pub spacing_mm: f64,
    pub offset_mm: f64,
    pub flip: bool,
    pub tolerance_mm: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternError {
    Cancelled,
    Settings,
    Pattern,
    Guide,
    NoRoom,
    Capacity,
}

impl std::fmt::Display for PatternError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "pattern calculation cancelled",
            Self::Settings => "spacing, offset or tolerance is outside the supported range",
            Self::Pattern => "the pattern needs a positive width",
            Self::Guide => "the guide needs exactly one drawable contour",
            Self::NoRoom => "the guide is too short for one copy",
            Self::Capacity => "the pattern exceeds the output limit",
        })
    }
}

/// A corner-free stretch of the guide, addressed by arc length.
struct Stretch {
    segments: Vec<(f64, PathSeg)>,
    length: f64,
}

impl Stretch {
    /// Position and unit normal at a distance along the stretch.
    fn at(&self, distance: f64) -> (Point, Vec2) {
        let distance = distance.clamp(0.0, self.length);
        let index = self
            .segments
            .partition_point(|(start, _)| *start <= distance)
            .saturating_sub(1);
        let (start, segment) = self.segments[index];
        let t = segment.inv_arclen(distance - start, ACCURACY);
        let cubic = segment.to_cubic();
        let derivative = cubic.deriv();
        let mut tangent = derivative.eval(t).to_vec2();
        if tangent.hypot() < 1e-9 {
            tangent = derivative.eval(t.clamp(1e-4, 1.0 - 1e-4)).to_vec2();
        }
        let tangent = tangent / tangent.hypot().max(f64::MIN_POSITIVE);
        (segment.eval(t), Vec2::new(-tangent.y, tangent.x))
    }
}

fn stretches(guide: &BezPath) -> Result<Vec<Stretch>, PatternError> {
    let mut parts = contours(guide);
    parts.retain(|c| !c.segments.is_empty());
    let [contour] = parts.as_slice() else {
        return Err(PatternError::Guide);
    };
    let tangent = |s: &PathSeg, t: f64| s.to_cubic().deriv().eval(t).to_vec2();
    let mut result: Vec<Stretch> = Vec::new();
    for segment in &contour.segments {
        let length = segment.arclen(ACCURACY);
        if length <= ACCURACY {
            continue;
        }
        let smooth = result
            .last()
            .and_then(|s| s.segments.last())
            .is_some_and(|(_, previous)| {
                let a = tangent(previous, 1.0 - 1e-6);
                let b = tangent(segment, 1e-6);
                a.cross(b).atan2(a.dot(b)).abs() <= CORNER_RADIANS
            });
        match result.last_mut() {
            Some(stretch) if smooth => {
                stretch.segments.push((stretch.length, *segment));
                stretch.length += length;
            }
            _ => result.push(Stretch {
                segments: vec![(0.0, *segment)],
                length,
            }),
        }
    }
    if result.is_empty() {
        return Err(PatternError::Guide);
    }
    Ok(result)
}

/// Starting distance and horizontal scale of every copy on one stretch.
fn placements(length: f64, width: f64, settings: &PatternSettings) -> Vec<(f64, f64)> {
    let gap = settings.spacing_mm;
    let fitting = ((length + gap) / (width + gap)).floor();
    match settings.mode {
        PatternMode::Single => vec![(0.0, length / width)],
        PatternMode::Fill => {
            // Round to the nearest count, so copies stretch or shrink the least.
            let count = ((length + gap) / (width + gap)).round().max(1.0);
            let scale = (length - gap * (count - 1.0)) / (width * count);
            if scale <= 0.0 || count > MAX_COPIES as f64 {
                return Vec::new();
            }
            (0..count as usize)
                .map(|i| (i as f64 * (width * scale + gap), scale))
                .collect()
        }
        PatternMode::Keep => {
            if fitting < 1.0 || fitting > MAX_COPIES as f64 {
                return Vec::new();
            }
            let used = fitting * width + (fitting - 1.0) * gap;
            (0..fitting as usize)
                .map(|i| ((length - used) * 0.5 + i as f64 * (width + gap), 1.0))
                .collect()
        }
    }
}

/// All copies as one path.
pub fn pattern_along(
    pattern: &BezPath,
    guide: &BezPath,
    settings: &PatternSettings,
    cancel: &AtomicBool,
) -> Result<BezPath, PatternError> {
    let bounds = pattern.bounding_box();
    if !(bounds.width() > 1e-6 && bounds.width().is_finite()) {
        return Err(PatternError::Pattern);
    }
    let width = bounds.width();
    if !(0.001..=10.0).contains(&settings.tolerance_mm)
        || !settings.offset_mm.is_finite()
        || !settings.spacing_mm.is_finite()
        || (settings.mode != PatternMode::Single && settings.spacing_mm <= -0.9 * width)
    {
        return Err(PatternError::Settings);
    }
    let parts = contours(pattern);
    let middle = bounds.center().y;
    let side = if settings.flip { -1.0 } else { 1.0 };
    let mut output = BezPath::new();
    let mut samples = 0usize;
    let mut copies = 0usize;
    for stretch in stretches(guide)? {
        for (start, scale) in placements(stretch.length, width, settings) {
            copies += 1;
            if copies > MAX_COPIES {
                return Err(PatternError::Capacity);
            }
            let map = |point: Point| {
                let (anchor, normal) = stretch.at(start + (point.x - bounds.x0) * scale);
                anchor + normal * ((point.y - middle) * side + settings.offset_mm)
            };
            let mut mapped = BezPath::new();
            for contour in &parts {
                if cancel.load(Ordering::Relaxed) {
                    return Err(PatternError::Cancelled);
                }
                let Some(first) = contour.segments.first() else {
                    continue;
                };
                mapped.move_to(map(first.start()));
                for segment in &contour.segments {
                    // Enough steps that the guide cannot bend unnoticed between them.
                    let reach = segment.to_cubic();
                    let extent = (reach.p1 - reach.p0).hypot()
                        + (reach.p2 - reach.p1).hypot()
                        + (reach.p3 - reach.p2).hypot();
                    let base = (extent * scale / (width * scale / 16.0)).ceil().max(2.0);
                    let base = base.min(4096.0) as usize;
                    for step in 0..base {
                        let from = step as f64 / base as f64;
                        let to = (step + 1) as f64 / base as f64;
                        refine(
                            &mut mapped,
                            &map,
                            segment,
                            (from, to),
                            settings.tolerance_mm * 0.25,
                            0,
                            &mut samples,
                        )?;
                    }
                }
                if contour.closed {
                    mapped.close_path();
                }
            }
            let limits = Limits {
                cancel,
                maximum: crate::document::MAX_PATH_OPERATIONS,
                stage: 0,
            };
            let rebuilt = simplify_path(&mapped, settings.tolerance_mm * 0.7, 0.35, &limits)
                .map_err(|error| match error {
                    EffectError::Cancelled => PatternError::Cancelled,
                    _ => PatternError::Capacity,
                })?;
            if output.elements().len() + rebuilt.elements().len()
                > crate::document::MAX_PATH_OPERATIONS
            {
                return Err(PatternError::Capacity);
            }
            for element in rebuilt.elements() {
                output.push(*element);
            }
        }
    }
    if output.elements().is_empty() {
        return Err(PatternError::NoRoom);
    }
    Ok(output)
}

/// Append chords of the mapped segment, halving until they follow it.
fn refine(
    output: &mut BezPath,
    map: &impl Fn(Point) -> Point,
    segment: &PathSeg,
    (from, to): (f64, f64),
    tolerance: f64,
    depth: usize,
    samples: &mut usize,
) -> Result<(), PatternError> {
    *samples += 1;
    if *samples > MAX_SAMPLES {
        return Err(PatternError::Capacity);
    }
    let a = map(segment.eval(from));
    let b = map(segment.eval(to));
    let chord = kurbo::Line::new(a, b);
    let follows = [0.25, 0.5, 0.75].into_iter().all(|share| {
        use kurbo::ParamCurveNearest;
        let point = map(segment.eval(from + (to - from) * share));
        chord.nearest(point, 1e-9).distance_sq <= tolerance * tolerance
    });
    if follows || depth >= 20 {
        output.line_to(b);
        return Ok(());
    }
    let middle = 0.5 * (from + to);
    refine(
        output,
        map,
        segment,
        (from, middle),
        tolerance,
        depth + 1,
        samples,
    )?;
    refine(
        output,
        map,
        segment,
        (middle, to),
        tolerance,
        depth + 1,
        samples,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::ParamCurveNearest;

    fn settings(mode: PatternMode) -> PatternSettings {
        PatternSettings {
            mode,
            spacing_mm: 0.0,
            offset_mm: 0.0,
            flip: false,
            tolerance_mm: 0.02,
        }
    }

    fn line(from: (f64, f64), to: (f64, f64)) -> BezPath {
        let mut path = BezPath::new();
        path.move_to(from);
        path.line_to(to);
        path
    }

    fn square() -> BezPath {
        kurbo::Rect::new(0.0, -1.0, 4.0, 1.0).to_path(0.001)
    }

    #[test]
    fn only_a_repeated_pattern_needs_the_remembered_gap_to_fit() {
        let cancel = AtomicBool::new(false);
        let guide = line((0., 0.), (22., 0.));
        let render = |s: &PatternSettings| pattern_along(&square(), &guide, s, &cancel);
        let mut s = settings(PatternMode::Single);
        let expected = render(&s).unwrap();
        s.spacing_mm = -4.;
        assert_eq!(render(&s).unwrap(), expected);
        for mode in [PatternMode::Keep, PatternMode::Fill] {
            s.mode = mode;
            assert!(matches!(render(&s), Err(PatternError::Settings)));
        }
        s.mode = PatternMode::Single;
        s.spacing_mm = f64::NAN;
        assert!(matches!(render(&s), Err(PatternError::Settings)));
    }

    #[test]
    fn straight_guide_repeats_the_pattern_without_distortion_713() {
        let cancel = AtomicBool::new(false);
        let guide = line((0.0, 10.0), (22.0, 10.0));
        let keep = pattern_along(&square(), &guide, &settings(PatternMode::Keep), &cancel).unwrap();
        assert_eq!(contours(&keep).len(), 5);
        let bounds = keep.bounding_box();
        assert!((bounds.x0 - 1.0).abs() < 1e-6 && (bounds.x1 - 21.0).abs() < 1e-6);
        assert!((bounds.y0 - 9.0).abs() < 1e-6 && (bounds.y1 - 11.0).abs() < 1e-6);
        let fill = pattern_along(&square(), &guide, &settings(PatternMode::Fill), &cancel).unwrap();
        // 22 mm hold five and a half copies, rounded to six narrower ones.
        assert_eq!(contours(&fill).len(), 6);
        assert!((fill.bounding_box().width() - 22.0).abs() < 1e-6);
        let one =
            pattern_along(&square(), &guide, &settings(PatternMode::Single), &cancel).unwrap();
        assert_eq!(contours(&one).len(), 1);
        assert!((one.area().abs() - 44.0).abs() < 1e-4);
    }

    #[test]
    fn curved_guide_bends_within_tolerance_and_corners_are_respected_713() {
        let cancel = AtomicBool::new(false);
        let circle = kurbo::Circle::new((0.0, 0.0), 30.0).to_path(1e-9);
        let bent =
            pattern_along(&square(), &circle, &settings(PatternMode::Fill), &cancel).unwrap();
        // Both long edges lie on circles one millimetre inside and outside.
        for segment in bent.segments() {
            for i in 0..=20 {
                let radius = segment.eval(f64::from(i) / 20.0).to_vec2().hypot();
                assert!(radius > 29.0 - 0.03 && radius < 31.0 + 0.03, "{radius}");
            }
        }
        let on_outer = bent
            .segments()
            .map(|s| s.nearest(Point::new(0.0, 31.0), 1e-9).distance_sq.sqrt())
            .fold(f64::INFINITY, f64::min)
            .min(
                bent.segments()
                    .map(|s| s.nearest(Point::new(0.0, 29.0), 1e-9).distance_sq.sqrt())
                    .fold(f64::INFINITY, f64::min),
            );
        assert!(on_outer < 2.5, "{on_outer}");
        assert!(bent.elements().len() < 400, "{}", bent.elements().len());
        let frame = kurbo::Rect::new(0.0, 0.0, 40.0, 20.0).to_path(0.001);
        let around =
            pattern_along(&square(), &frame, &settings(PatternMode::Fill), &cancel).unwrap();
        // 10 + 5 + 10 + 5 whole copies, none bent across a corner.
        assert_eq!(contours(&around).len(), 30);
    }

    #[test]
    fn unusable_inputs_and_cancellation_are_reported_713() {
        let cancel = AtomicBool::new(false);
        let guide = line((0.0, 0.0), (2.0, 0.0));
        assert_eq!(
            pattern_along(&square(), &guide, &settings(PatternMode::Keep), &cancel),
            Err(PatternError::NoRoom)
        );
        let mut two = guide.clone();
        two.move_to((0.0, 5.0));
        two.line_to((5.0, 5.0));
        assert_eq!(
            pattern_along(&square(), &two, &settings(PatternMode::Fill), &cancel),
            Err(PatternError::Guide)
        );
        assert_eq!(
            pattern_along(
                &line((0.0, 0.0), (0.0, 1.0)),
                &guide,
                &settings(PatternMode::Fill),
                &cancel
            ),
            Err(PatternError::Pattern)
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            pattern_along(&square(), &guide, &settings(PatternMode::Single), &cancel),
            Err(PatternError::Cancelled)
        );
    }
}
