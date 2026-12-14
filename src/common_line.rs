//! Exact coverage subtraction on finalized machine-grid segments.
//!
//! Callers must qualify recipes and assign one scope per compatible physical pass.
//! This module never infers machining permission from geometric contact.

mod tolerant;

pub fn subtract_with_tolerance(
    segments: &[Segment],
    owners: &[u64],
    tolerance_um: u32,
    limits: Limits,
    cancel: &AtomicBool,
) -> Result<Coverage, String> {
    if tolerance_um == 0 {
        subtract(segments, limits, cancel)
    } else {
        tolerant::subtract_near(segments, owners, tolerance_um, limits, cancel)
    }
}

use std::collections::BTreeMap;
use std::ops::Bound::Excluded;
use std::sync::atomic::{AtomicBool, Ordering};

pub type GridPoint = [i32; 2];

/// Exact recipe identity used before assigning geometric coverage scopes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recipe {
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub total_passes: u32,
}

/// Qualify effective behavior; inactive stored bridge/perforation values do not cut.
pub fn qualify_program(program: &crate::document::ProcessingProgram) -> Result<Recipe, String> {
    program.validate()?;
    let mut enabled = program.stages().iter().filter(|stage| stage.enabled);
    let stage = enabled
        .next()
        .ok_or("Shared cuts require an enabled Line stage")?;
    if enabled.next().is_some()
        || stage.recipe.mode != crate::document::LayerMode::Line
        || stage.recipe.power_percent <= 0.0
    {
        return Err("Shared cuts require exactly one enabled Line stage".into());
    }
    let cut = &stage.recipe.cut;
    if cut.kerf_offset_mm != 0.0
        || cut.overcut_mm != 0.0
        || cut.lead_in_mm != 0.0
        || cut.lead_out_mm != 0.0
        || cut.perforation.enabled
        || cut.bridges.mode != crate::cut_settings::BridgeMode::Disabled
    {
        return Err("Shared cuts require zero kerf, leads and overcut, with bridges and perforation disabled".into());
    }
    Ok(Recipe {
        speed_mm_min: stage.recipe.speed_mm_min,
        power_percent: stage.recipe.power_percent,
        total_passes: stage
            .recipe
            .passes
            .checked_mul(program.global_passes())
            .ok_or("Shared-cut pass count overflow")?,
    })
}

/// Qualify all populated, enabled Line layers in the active Job before removal.
/// Other processing families remain untouched; their stages are not common cuts.
pub fn qualify_document_lines(
    doc: &crate::document::Document,
    cancel: &AtomicBool,
) -> Result<Option<Recipe>, String> {
    use crate::document::{ArtworkProcessingPolicy, LayerMode};
    use kurbo::PathEl;
    let mut expected: Option<Recipe> = None;
    for layer in doc
        .active_job_layers()
        .filter(|layer| layer.is_processing_output())
    {
        check_cancel(cancel)?;
        if !layer
            .program
            .stages()
            .iter()
            .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Line)
        {
            continue;
        }
        let objects: Vec<_> = doc
            .objects
            .iter()
            .filter(|object| {
                object.layer_id == layer.id
                    && !object.is_no_go()
                    && object.visible
                    && object.processing_assigned
                    && object.processing_policy != ArtworkProcessingPolicy::ReferenceOnly
            })
            .collect();
        if objects.is_empty() {
            continue;
        }
        let recipe = qualify_program(&layer.program)?;
        if expected.is_some_and(|value| value != recipe) {
            return Err("Shared cuts require matching speed, power and total passes on populated Line layers".into());
        }
        expected = Some(recipe);
        for object in objects {
            check_cancel(cancel)?;
            let path = object.path();
            let mut open = false;
            let mut has_edge = false;
            let mut contours = 0;
            for element in path.elements() {
                check_cancel(cancel)?;
                match element {
                    PathEl::MoveTo(_) => {
                        if open {
                            return Err("Shared cuts require closed Line contours".into());
                        }
                        open = true;
                        has_edge = false;
                    }
                    PathEl::LineTo(_) | PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                        has_edge = true;
                    }
                    PathEl::ClosePath => {
                        if !open || !has_edge {
                            return Err("Shared cuts require nonempty closed Line contours".into());
                        }
                        contours += 1;
                        open = false;
                    }
                }
            }
            if open || contours == 0 {
                return Err("Shared cuts require nonempty closed Line contours".into());
            }
        }
    }
    Ok(expected)
}

impl Recipe {
    /// Ideal powered motion only; not a controller travel/acceleration estimate.
    pub fn powered_seconds(self, length_mm_per_pass: f64) -> Result<f64, String> {
        if !length_mm_per_pass.is_finite()
            || length_mm_per_pass < 0.0
            || !self.speed_mm_min.is_finite()
            || self.speed_mm_min <= 0.0
            || self.total_passes == 0
        {
            return Err("Shared-cut powered-time inputs are invalid".into());
        }
        let seconds = length_mm_per_pass / self.speed_mm_min * 60.0 * f64::from(self.total_passes);
        if !seconds.is_finite() {
            return Err("Shared-cut powered-time estimate overflow".into());
        }
        Ok(seconds)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: GridPoint,
    pub end: GridPoint,
    /// Stable caller-owned compatible recipe/pass partition.
    pub scope: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fragment {
    pub source_index: usize,
    pub start: GridPoint,
    pub end: GridPoint,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub segments: usize,
    pub fragments: usize,
    pub comparisons: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            segments: 1_000_000,
            fragments: 2_000_000,
            comparisons: 10_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage {
    /// Ordered by source, then original travel direction.
    pub fragments: Vec<Fragment>,
    pub comparisons: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LineKey {
    scope: u64,
    dx: i64,
    dy: i64,
    offset: i128,
}

#[derive(Clone, Copy)]
struct Interval {
    low: GridPoint,
    high: GridPoint,
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn key(segment: Segment) -> Result<LineKey, String> {
    let mut dx = i64::from(segment.end[0]) - i64::from(segment.start[0]);
    let mut dy = i64::from(segment.end[1]) - i64::from(segment.start[1]);
    let divisor = gcd(dx.abs(), dy.abs());
    if divisor == 0 {
        return Err("Shared-cut input contains a zero-length segment".into());
    }
    dx /= divisor;
    dy /= divisor;
    if dx < 0 || (dx == 0 && dy < 0) {
        dx = -dx;
        dy = -dy;
    }
    Ok(LineKey {
        scope: segment.scope,
        dx,
        dy,
        offset: i128::from(dx) * i128::from(segment.start[1])
            - i128::from(dy) * i128::from(segment.start[0]),
    })
}

fn scalar(point: GridPoint, axis: usize) -> i32 {
    point[axis]
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Shared-cut calculation cancelled".into())
    } else {
        Ok(())
    }
}

/// Remove only positive-length exact collinear coverage already emitted in scope.
///
/// Input order owns shared spans deterministically. Every returned endpoint is an
/// existing input endpoint; no interpolation, rounding or extra snapping occurs.
/// Errors return no partial result, including cancellation/resource exhaustion.
pub fn subtract(
    segments: &[Segment],
    limits: Limits,
    cancel: &AtomicBool,
) -> Result<Coverage, String> {
    check_cancel(cancel)?;
    if segments.len() > limits.segments {
        return Err("Shared-cut segment limit exceeded".into());
    }
    let mut lines: BTreeMap<LineKey, BTreeMap<i32, Interval>> = BTreeMap::new();
    let mut result = Coverage {
        fragments: Vec::new(),
        comparisons: 0,
    };
    for (source_index, &segment) in segments.iter().enumerate() {
        check_cancel(cancel)?;
        let line_key = key(segment)?;
        let axis = usize::from(line_key.dx == 0);
        let reversed = scalar(segment.start, axis) > scalar(segment.end, axis);
        let (low, high) = if reversed {
            (segment.end, segment.start)
        } else {
            (segment.start, segment.end)
        };
        let low_value = scalar(low, axis);
        let high_value = scalar(high, axis);
        let intervals = lines.entry(line_key).or_default();
        let mut overlaps = Vec::new();
        if let Some((&start, &interval)) = intervals.range(..=low_value).next_back() {
            if scalar(interval.high, axis) > low_value {
                overlaps
                    .try_reserve(1)
                    .map_err(|_| "Not enough memory for shared-cut overlaps")?;
                overlaps.push((start, interval));
            }
        }
        for (&start, &interval) in intervals.range((Excluded(low_value), Excluded(high_value))) {
            check_cancel(cancel)?;
            result.comparisons = result
                .comparisons
                .checked_add(1)
                .ok_or("Shared-cut comparison count overflow")?;
            if result.comparisons > limits.comparisons {
                return Err("Shared-cut comparison limit exceeded".into());
            }
            overlaps
                .try_reserve(1)
                .map_err(|_| "Not enough memory for shared-cut overlaps")?;
            overlaps.push((start, interval));
        }
        // Charge predecessor work too, even if the interval only touches a point.
        result.comparisons = result
            .comparisons
            .checked_add(1)
            .ok_or("Shared-cut comparison count overflow")?;
        if result.comparisons > limits.comparisons {
            return Err("Shared-cut comparison limit exceeded".into());
        }
        let first_fragment = result.fragments.len();
        let mut cursor = low;
        let mut merged_low = low;
        let mut merged_high = high;
        for (start, interval) in overlaps {
            check_cancel(cancel)?;
            if scalar(interval.low, axis) > scalar(cursor, axis) {
                push_fragment(&mut result, limits, source_index, cursor, interval.low)?;
            }
            if scalar(interval.high, axis) > scalar(cursor, axis) {
                cursor = interval.high;
            }
            if scalar(interval.low, axis) < scalar(merged_low, axis) {
                merged_low = interval.low;
            }
            if scalar(interval.high, axis) > scalar(merged_high, axis) {
                merged_high = interval.high;
            }
            intervals.remove(&start);
        }
        if scalar(cursor, axis) < high_value {
            push_fragment(&mut result, limits, source_index, cursor, high)?;
        }
        intervals.insert(
            scalar(merged_low, axis),
            Interval {
                low: merged_low,
                high: merged_high,
            },
        );
        if reversed {
            result.fragments[first_fragment..].reverse();
            for fragment in &mut result.fragments[first_fragment..] {
                std::mem::swap(&mut fragment.start, &mut fragment.end);
            }
        }
    }
    check_cancel(cancel)?;
    Ok(result)
}

fn push_fragment(
    result: &mut Coverage,
    limits: Limits,
    source_index: usize,
    start: GridPoint,
    end: GridPoint,
) -> Result<(), String> {
    if result.fragments.len() >= limits.fragments {
        return Err("Shared-cut fragment limit exceeded".into());
    }
    result
        .fragments
        .try_reserve(1)
        .map_err(|_| "Not enough memory for shared-cut fragments")?;
    result.fragments.push(Fragment {
        source_index,
        start,
        end,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(start: GridPoint, end: GridPoint, scope: u64) -> Segment {
        Segment { start, end, scope }
    }

    #[test]
    fn fragmented_coverage_respects_amortized_two_per_input_bound_286() {
        for reverse in [false, true] {
            let mut input: Vec<_> = (0..20)
                .map(|i| Segment {
                    start: [i * 200, 0],
                    end: [i * 200 + 100, 0],
                    scope: 1,
                })
                .collect();
            input.push(Segment {
                start: if reverse { [4000, 0] } else { [0, 0] },
                end: if reverse { [0, 0] } else { [4000, 0] },
                scope: 1,
            });
            input.push(Segment {
                start: [0, 0],
                end: [4000, 0],
                scope: 2,
            });
            let output = subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap();
            assert!(output.fragments.len() <= 2 * input.len());
            assert_eq!(
                output
                    .fragments
                    .iter()
                    .filter(|fragment| fragment.source_index == 20)
                    .count(),
                20
            );
            assert_eq!(
                output
                    .fragments
                    .iter()
                    .filter(|fragment| fragment.source_index == 21)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn reversed_partial_and_triple_coverage_preserve_original_direction() {
        let input = [
            segment([2, 0], [4, 0], 1),
            segment([8, 0], [6, 0], 1),
            segment([10, 0], [0, 0], 1),
            segment([1, 0], [9, 0], 1),
        ];
        let output = subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap();
        let third: Vec<_> = output
            .fragments
            .iter()
            .filter(|f| f.source_index == 2)
            .map(|f| (f.start, f.end))
            .collect();
        assert_eq!(
            third,
            vec![([10, 0], [8, 0]), ([6, 0], [4, 0]), ([2, 0], [0, 0])]
        );
        assert!(!output.fragments.iter().any(|f| f.source_index == 3));
    }

    #[test]
    fn independent_passes_crossings_and_near_parallel_lines_are_not_removed() {
        let input = [
            segment([0, 0], [10, 0], 1),
            segment([0, 0], [10, 0], 2),
            segment([5, -5], [5, 5], 1),
            segment([0, 1], [10, 1], 1),
            segment([10, 0], [20, 0], 1),
        ];
        let output = subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap();
        assert_eq!(output.fragments.len(), input.len());
        for (fragment, source) in output.fragments.iter().zip(input) {
            assert_eq!((fragment.start, fragment.end), (source.start, source.end));
        }
    }

    #[test]
    fn diagonal_vertical_and_full_integer_range_use_exact_endpoints() {
        let input = [
            segment([i32::MIN, i32::MIN], [i32::MAX, i32::MAX], 1),
            segment([-10, -10], [10, 10], 1),
            segment([3, -10], [3, 10], 1),
            segment([3, 20], [3, 0], 1),
        ];
        let output = subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap();
        assert!(!output.fragments.iter().any(|f| f.source_index == 1));
        let last = output.fragments.last().unwrap();
        assert_eq!((last.start, last.end), ([3, 20], [3, 10]));
    }

    #[test]
    fn adjacent_squares_keep_seventy_units_and_each_physical_pass() {
        let mut input = Vec::new();
        for scope in [1, 2] {
            for points in [
                [[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]],
                [[10, 0], [20, 0], [20, 10], [10, 10], [10, 0]],
            ] {
                for edge in points.windows(2) {
                    input.push(segment(edge[0], edge[1], scope));
                }
            }
        }
        let output = subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap();
        let length: f64 = output
            .fragments
            .iter()
            .map(|f| {
                (f64::from(f.end[0]) - f64::from(f.start[0]))
                    .hypot(f64::from(f.end[1]) - f64::from(f.start[1]))
            })
            .sum();
        assert_eq!(length, 140.0);
        let recipe = Recipe {
            speed_mm_min: 600.0,
            power_percent: 20.0,
            total_passes: 2,
        };
        assert_eq!(recipe.powered_seconds(80.0).unwrap(), 16.0);
        assert_eq!(recipe.powered_seconds(70.0).unwrap(), 14.0);
    }

    #[test]
    fn recipe_checks_effective_settings_and_rejects_active_augmentation() {
        use crate::document::{ProcessingProgram, ProcessingStage, StageRecipe};
        let mut stage = ProcessingStage {
            id: 1,
            name: "Line".into(),
            enabled: true,
            recipe: StageRecipe::line(600.0, 20.0),
        };
        stage.recipe.passes = 2;
        stage.recipe.cut.bridges.width_mm = 7.0;
        stage.recipe.cut.perforation.skip_mm = 3.0;
        let program = ProcessingProgram::new(vec![stage.clone()], 3).unwrap();
        assert_eq!(qualify_program(&program).unwrap().total_passes, 6);
        stage.recipe.cut.perforation.enabled = true;
        let program = ProcessingProgram::single(stage.clone()).unwrap();
        assert!(qualify_program(&program).is_err());
        stage.recipe.cut.perforation.enabled = false;
        stage.recipe.cut.lead_in_mm = 0.001;
        assert!(qualify_program(&ProcessingProgram::single(stage).unwrap()).is_err());
    }

    #[test]
    fn independent_elementary_cell_oracle_checks_all_short_overlap_orders() {
        // An independent discrete union oracle, not the interval implementation.
        let choices: Vec<_> = (-3..=3)
            .flat_map(|a| (-3..=3).filter(move |&b| b != a).map(move |b| (a, b)))
            .collect();
        for &(a, b) in &choices {
            for &(c, d) in &choices {
                let input = [segment([a, 0], [b, 0], 1), segment([c, 0], [d, 0], 1)];
                let output = subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap();
                let mut already = std::collections::BTreeSet::new();
                for (index, source) in input.iter().enumerate() {
                    let mut expected = std::collections::BTreeSet::new();
                    for cell in
                        source.start[0].min(source.end[0])..source.start[0].max(source.end[0])
                    {
                        if already.insert(cell) {
                            expected.insert(cell);
                        }
                    }
                    let mut actual = std::collections::BTreeSet::new();
                    for fragment in output.fragments.iter().filter(|f| f.source_index == index) {
                        assert_eq!(
                            fragment.start[0] > fragment.end[0],
                            source.start[0] > source.end[0]
                        );
                        for cell in fragment.start[0].min(fragment.end[0])
                            ..fragment.start[0].max(fragment.end[0])
                        {
                            assert!(actual.insert(cell), "A source emitted an interval twice");
                        }
                    }
                    assert_eq!(actual, expected, "Input: {input:?}");
                }
                assert_eq!(
                    subtract(&input, Limits::default(), &AtomicBool::new(false)).unwrap(),
                    output
                );
            }
        }
    }

    #[test]
    fn refusal_is_atomic_for_cancel_degenerate_and_limits() {
        let input = [segment([0, 0], [10, 0], 1)];
        assert!(subtract(&input, Limits::default(), &AtomicBool::new(true)).is_err());
        for limits in [
            Limits {
                segments: 0,
                ..Limits::default()
            },
            Limits {
                fragments: 0,
                ..Limits::default()
            },
            Limits {
                comparisons: 0,
                ..Limits::default()
            },
        ] {
            assert!(subtract(&input, limits, &AtomicBool::new(false)).is_err());
        }
        assert!(subtract(
            &[segment([1, 1], [1, 1], 1)],
            Limits::default(),
            &AtomicBool::new(false)
        )
        .is_err());
    }
}
