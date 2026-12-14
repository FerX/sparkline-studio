//! Pure rigid copies along exact measured curves; document relationships live elsewhere.
use crate::curve_sampling::{GuideError, MeasuredGuide};
use kurbo::{Affine, BezPath, ParamCurve, PathEl, Point};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_INSTANCES: usize = 4096;
const MAX_ELEMENTS: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode", deny_unknown_fields)]
pub enum PathSpacing {
    Count { count: u32 },
    Spacing { spacing_mm: f64 },
    CountAndSpacing { count: u32, spacing_mm: f64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathArraySpec {
    pub spacing: PathSpacing,
    pub start_offset_mm: f64,
    pub end_offset_mm: f64,
    pub reverse: bool,
    pub align: bool,
    pub phase_degrees: f64,
    pub extra_translation_mm: [f64; 2],
    /// Empty means uniform spacing; otherwise positive repeating interval weights.
    pub pattern: Vec<f64>,
    pub tolerance_mm: f64,
}

impl Default for PathArraySpec {
    fn default() -> Self {
        Self {
            spacing: PathSpacing::Count { count: 4 },
            start_offset_mm: 0.0,
            end_offset_mm: 0.0,
            reverse: false,
            align: false,
            phase_degrees: 0.0,
            extra_translation_mm: [0.0, 0.0],
            pattern: Vec::new(),
            tolerance_mm: 0.001,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathArrayError {
    InvalidSettings,
    InvalidSource,
    Guide(GuideError),
    NoAvailableSpan,
    ResourceLimit,
    Cancelled,
}
impl std::fmt::Display for PathArrayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidSettings => "Use finite offsets, positive spacing/pattern weights and 2–4096 copies",
            Self::InvalidSource => "Select a finite, nonempty vector source",
            Self::Guide(GuideError::MultipleSubpaths) => "Choose a guide containing one connected subpath",
            Self::Guide(GuideError::GuideTooComplex { .. }) => "Guide exceeds the 100,000-element limit",
            Self::Guide(GuideError::EmptyGuide) => "The guide has no measurable segments",
            Self::Guide(_) => "The guide contains invalid geometry or an undefined tangent",
            Self::NoAvailableSpan => "Start and end offsets leave no available guide length",
            Self::ResourceLimit => "Array exceeds 4096 instances or 100,000 output elements; increase spacing or reduce copies",
            Self::Cancelled => "Path Array calculation cancelled",
        };
        f.write_str(message)
    }
}

impl From<GuideError> for PathArrayError {
    fn from(error: GuideError) -> Self {
        Self::Guide(error)
    }
}

pub struct PathArrayLayout {
    pub path: BezPath,
    pub distances_mm: Vec<f64>,
    pub transforms: Vec<Affine>,
    pub guide_length_mm: f64,
}

impl PathArraySpec {
    pub fn validate(&self) -> Result<(), PathArrayError> {
        let count = match self.spacing {
            PathSpacing::Count { count } | PathSpacing::CountAndSpacing { count, .. } => {
                Some(count)
            }
            PathSpacing::Spacing { .. } => None,
        };
        let spacing = match self.spacing {
            PathSpacing::Spacing { spacing_mm }
            | PathSpacing::CountAndSpacing { spacing_mm, .. } => Some(spacing_mm),
            PathSpacing::Count { .. } => None,
        };
        if count.is_some_and(|n| !(2..=MAX_INSTANCES as u32).contains(&n))
            || spacing.is_some_and(|v| !v.is_finite() || v <= 0.0)
            || !self.start_offset_mm.is_finite()
            || self.start_offset_mm < 0.0
            || !self.end_offset_mm.is_finite()
            || self.end_offset_mm < 0.0
            || !self.phase_degrees.is_finite()
            || self.phase_degrees.abs() > 1e9
            || self.extra_translation_mm.iter().any(|v| !v.is_finite())
            || self.pattern.len() > 256
            || self.pattern.iter().any(|v| !v.is_finite() || *v <= 0.0)
            || !self.tolerance_mm.is_finite()
            || !(0.000_001..=0.1).contains(&self.tolerance_mm)
        {
            return Err(PathArrayError::InvalidSettings);
        }
        Ok(())
    }
}

pub fn layout_path_array(
    source: &BezPath,
    reference: Point,
    guide: &BezPath,
    spec: &PathArraySpec,
    cancel: &AtomicBool,
) -> Result<PathArrayLayout, PathArrayError> {
    spec.validate()?;
    check_cancel(cancel)?;
    if source.elements().is_empty()
        || source.segments().next().is_none()
        || source.elements().len() > MAX_ELEMENTS
        || !reference.x.is_finite()
        || !reference.y.is_finite()
        || source
            .elements()
            .iter()
            .any(|element| !finite_element(element))
    {
        return Err(PathArrayError::InvalidSource);
    }
    let measured = MeasuredGuide::new_cancellable(guide, spec.reverse, spec.tolerance_mm, cancel)
        .map_err(|error| {
        if error == GuideError::Cancelled {
            PathArrayError::Cancelled
        } else {
            error.into()
        }
    })?;
    check_cancel(cancel)?;
    let length = measured.length_mm();
    let end = length - spec.end_offset_mm;
    let span = end - spec.start_offset_mm;
    if !span.is_finite() || span <= 0.0 {
        return Err(PathArrayError::NoAvailableSpan);
    }
    let geometrically_closed = guide
        .segments()
        .next()
        .zip(guide.segments().last())
        .is_some_and(|(first, last)| first.eval(0.0) == last.eval(1.0));
    let closed = (matches!(guide.elements().last(), Some(PathEl::ClosePath))
        || geometrically_closed)
        && spec.start_offset_mm == 0.0
        && spec.end_offset_mm == 0.0;
    let weight = |index: usize| {
        if spec.pattern.is_empty() {
            1.0
        } else {
            spec.pattern[index % spec.pattern.len()]
        }
    };
    let (limit, unit) = match spec.spacing {
        PathSpacing::Count { count } => {
            let intervals = count as usize - usize::from(!closed);
            let total: f64 = (0..intervals).map(weight).sum();
            if !total.is_finite() || total <= 0.0 {
                return Err(PathArrayError::InvalidSettings);
            }
            (Some(count as usize), span / total)
        }
        PathSpacing::Spacing { spacing_mm } => (None, spacing_mm),
        PathSpacing::CountAndSpacing { count, spacing_mm } => (Some(count as usize), spacing_mm),
    };
    let mut path = BezPath::new();
    let mut distances = Vec::new();
    let mut transforms = Vec::new();
    let mut distance = spec.start_offset_mm;
    loop {
        check_cancel(cancel)?;
        if distances.len() >= MAX_INSTANCES
            || path.elements().len() + source.elements().len() > MAX_ELEMENTS
        {
            return Err(PathArrayError::ResourceLimit);
        }
        let (point, tangent) = measured.sample(distance.min(end).min(length))?;
        let angle = if spec.align {
            tangent.y.atan2(tangent.x)
        } else {
            0.0
        };
        let rotation = if spec.align {
            angle + spec.phase_degrees.to_radians()
        } else {
            0.0
        };
        let extra = Affine::rotate(rotation)
            * Point::new(spec.extra_translation_mm[0], spec.extra_translation_mm[1]);
        let transform = Affine::translate(-reference.to_vec2())
            .then_rotate(rotation)
            .then_translate(point.to_vec2() + extra.to_vec2());
        let mut item = source.clone();
        item.apply_affine(transform);
        if item
            .elements()
            .iter()
            .any(|element| !finite_element(element))
        {
            return Err(PathArrayError::InvalidSource);
        }
        path.extend(item.elements().iter().copied());
        distances.push(distance);
        transforms.push(transform);
        if limit.is_some_and(|n| distances.len() >= n) {
            break;
        }
        let next = distance + unit * weight(distances.len() - 1);
        if !next.is_finite() || next <= distance {
            return Err(PathArrayError::InvalidSettings);
        }
        // Only rounding-scale slack, never the user geometry tolerance, permits an end anchor.
        let slack = length.abs().max(1.0) * 16.0 * f64::EPSILON;
        if next > end + slack {
            break;
        }
        distance = next.min(end);
    }
    check_cancel(cancel)?;
    Ok(PathArrayLayout {
        path,
        distances_mm: distances,
        transforms,
        guide_length_mm: length,
    })
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), PathArrayError> {
    if cancel.load(Ordering::Relaxed) {
        Err(PathArrayError::Cancelled)
    } else {
        Ok(())
    }
}
fn finite_element(element: &PathEl) -> bool {
    let finite = |p: Point| p.x.is_finite() && p.y.is_finite();
    match *element {
        PathEl::MoveTo(p) | PathEl::LineTo(p) => finite(p),
        PathEl::QuadTo(c, p) => finite(c) && finite(p),
        PathEl::CurveTo(a, b, p) => finite(a) && finite(b) && finite(p),
        PathEl::ClosePath => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Circle, Shape};
    fn line(length: f64) -> BezPath {
        let mut p = BezPath::new();
        p.move_to((0.0, 0.0));
        p.line_to((length, 0.0));
        p
    }
    fn layout(guide: &BezPath, spec: PathArraySpec) -> Result<PathArrayLayout, PathArrayError> {
        layout_path_array(
            &line(2.0),
            Point::ZERO,
            guide,
            &spec,
            &AtomicBool::new(false),
        )
    }
    #[test]
    fn count_spacing_patterns_and_trimmed_reverse_are_exact() {
        let guide = line(100.0);
        let spec = PathArraySpec {
            start_offset_mm: 10.0,
            end_offset_mm: 20.0,
            ..Default::default()
        };
        let result = layout(&guide, spec.clone()).unwrap();
        assert_eq!(result.distances_mm.len(), 4);
        assert!((result.distances_mm[3] - 80.0).abs() < 1e-10);
        let patterned = layout(
            &guide,
            PathArraySpec {
                pattern: vec![1.0, 2.0],
                ..spec.clone()
            },
        )
        .unwrap();
        assert_eq!(patterned.distances_mm, vec![10.0, 27.5, 62.5, 80.0]);
        let reverse = layout(
            &guide,
            PathArraySpec {
                reverse: true,
                ..spec
            },
        )
        .unwrap();
        assert_eq!(reverse.transforms[0] * Point::ZERO, Point::new(90.0, 0.0));
        assert!((reverse.transforms[3] * Point::ZERO).distance(Point::new(20.0, 0.0)) < 1e-10);
        let fixed = PathArraySpec {
            spacing: PathSpacing::Spacing { spacing_mm: 20.0 },
            pattern: vec![1.0, 2.0],
            ..Default::default()
        };
        assert_eq!(
            layout(&guide, fixed.clone()).unwrap().distances_mm,
            vec![0.0, 20.0, 60.0, 80.0]
        );
        assert_eq!(
            layout(
                &guide,
                PathArraySpec {
                    spacing: PathSpacing::CountAndSpacing {
                        count: 2,
                        spacing_mm: 20.0
                    },
                    ..fixed
                }
            )
            .unwrap()
            .distances_mm,
            vec![0.0, 20.0]
        );
    }
    #[test]
    fn closed_count_does_not_repeat_seam_and_trimming_opens_distribution() {
        let guide = Circle::new((0.0, 0.0), 10.0).to_path(0.0001);
        let closed = layout(&guide, Default::default()).unwrap();
        assert_eq!(closed.distances_mm.len(), 4);
        assert!((closed.distances_mm[3] / closed.guide_length_mm - 0.75).abs() < 1e-12);
        let trimmed = layout(
            &guide,
            PathArraySpec {
                end_offset_mm: 1.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!((trimmed.distances_mm[3] - (trimmed.guide_length_mm - 1.0)).abs() < 1e-10);
    }
    #[test]
    fn tangent_phase_translation_and_source_curves_are_rigid() {
        let mut guide = BezPath::new();
        guide.move_to((10.0, 10.0));
        guide.line_to((10.0, 30.0));
        let mut source = BezPath::new();
        source.move_to((2.0, 3.0));
        source.curve_to((4.0, 6.0), (8.0, 6.0), (10.0, 3.0));
        let before = source.clone();
        let result = layout_path_array(
            &source,
            Point::new(2.0, 3.0),
            &guide,
            &PathArraySpec {
                spacing: PathSpacing::Count { count: 2 },
                align: true,
                phase_degrees: 90.0,
                extra_translation_mm: [2.0, 0.0],
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let origin = result.transforms[0] * Point::new(2.0, 3.0);
        assert!(origin.distance(Point::new(8.0, 10.0)) < 1e-10);
        assert_eq!(source, before);
        assert_eq!(
            result
                .path
                .elements()
                .iter()
                .filter(|p| matches!(p, PathEl::CurveTo(..)))
                .count(),
            2
        );
        assert!((result.transforms[0].determinant() - 1.0).abs() < 1e-12);
    }
    #[test]
    fn invalid_parameters_resource_exhaustion_and_cancel_return_no_partial_result() {
        for spec in [
            PathArraySpec {
                pattern: vec![0.0],
                ..Default::default()
            },
            PathArraySpec {
                pattern: vec![f64::INFINITY],
                ..Default::default()
            },
            PathArraySpec {
                spacing: PathSpacing::Spacing { spacing_mm: 0.0 },
                ..Default::default()
            },
            PathArraySpec {
                spacing: PathSpacing::Count { count: 5000 },
                ..Default::default()
            },
        ] {
            assert!(matches!(
                layout(&line(100.0), spec),
                Err(PathArrayError::InvalidSettings)
            ));
        }
        assert!(matches!(
            layout(
                &line(100.0),
                PathArraySpec {
                    start_offset_mm: 101.0,
                    ..Default::default()
                }
            ),
            Err(PathArrayError::NoAvailableSpan)
        ));
        assert!(matches!(
            layout(
                &line(100.0),
                PathArraySpec {
                    spacing: PathSpacing::Spacing { spacing_mm: 0.001 },
                    ..Default::default()
                }
            ),
            Err(PathArrayError::ResourceLimit)
        ));
        assert!(matches!(
            layout_path_array(
                &line(2.0),
                Point::ZERO,
                &line(100.0),
                &Default::default(),
                &AtomicBool::new(true)
            ),
            Err(PathArrayError::Cancelled)
        ));
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn unaligned_phase_is_inactive_and_count_and_spacing_may_stop_early() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.line_to((2.0, 0.0));
        let mut guide = BezPath::new();
        guide.move_to((0.0, 0.0));
        guide.line_to((0.0, 10.0));
        let spec = PathArraySpec {
            spacing: PathSpacing::CountAndSpacing {
                count: 10,
                spacing_mm: 6.0,
            },
            phase_degrees: 90.0,
            extra_translation_mm: [3.0, 2.0],
            ..Default::default()
        };
        let result =
            layout_path_array(&source, Point::ZERO, &guide, &spec, &AtomicBool::new(false))
                .unwrap();
        assert_eq!(result.distances_mm, vec![0.0, 6.0]);
        assert_eq!(result.transforms[0] * Point::ZERO, Point::new(3.0, 2.0));
        assert_eq!(
            result.transforms[0] * Point::new(2.0, 0.0),
            Point::new(5.0, 2.0)
        );
    }
    #[test]
    fn exact_closed_polyline_and_cancellation_during_guide_admission() {
        let mut guide = BezPath::new();
        guide.move_to((0.0, 0.0));
        guide.line_to((10.0, 0.0));
        guide.line_to((0.0, 0.0));
        let measured = MeasuredGuide::new(&guide, false, 0.001).unwrap();
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        source.line_to((1.0, 0.0));
        let result = layout_path_array(
            &source,
            Point::ZERO,
            &guide,
            &Default::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.distances_mm, vec![0.0, 5.0, 10.0, 15.0]);
        assert_eq!(measured.length_mm(), 20.0);
        assert!(matches!(
            MeasuredGuide::new_cancellable(&guide, false, 0.001, &AtomicBool::new(true)),
            Err(GuideError::Cancelled)
        ));
    }
    #[test]
    fn serialized_spec_roundtrips_without_dropping_unknown_settings() {
        let spec = PathArraySpec {
            pattern: vec![1.0, 3.0],
            ..Default::default()
        };
        let serialized = serde_json::to_string(&spec).unwrap();
        assert_eq!(
            serde_json::from_str::<PathArraySpec>(&serialized).unwrap(),
            spec
        );
        let invalid = serialized.replacen('{', "{\"unexpected\":true,", 1);
        assert!(serde_json::from_str::<PathArraySpec>(&invalid).is_err());
    }
}
