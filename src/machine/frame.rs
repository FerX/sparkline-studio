//! Pure construction of reviewed offline outlines and laser-off Frame proposals.

use super::{CoordinateMode, ExecutionSnapshot, MachineProfile};
use crate::processing::{Motion, Plan};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const MAX_FEED_MM_MIN: f64 = 10_000.0;
const CANCEL_INTERVAL: usize = 256;
pub(crate) const FRAME_MANUAL_LIMIT_UM: i32 = 10_000_000;
const HULL_CHUNK_POINTS: usize = 8_192;
// At eight bytes per point this caps retained hull coordinates at 8 MiB. The
// temporary merge may hold at most twice this amount plus one fixed-size chunk.
pub(crate) const MAX_FRAME_PERIMETER_POINTS: usize = 1_048_576;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameShape {
    Rectangle,
    Hull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl FrameAnchor {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::CenterLeft,
        Self::Center,
        Self::CenterRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FramePlacementMode {
    Absolute([f64; 2]),
    FreshCurrent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FramePlacementDraft {
    pub plan_id: String,
    pub anchor: FrameAnchor,
    pub mode: FramePlacementMode,
    pub shape: FrameShape,
    pub feed_mm_min: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameOutline {
    pub source_plan_id: String,
    pub shape: FrameShape,
    pub source_bounds_um: [i32; 4],
    pub perimeter_um: Vec<[i32; 2]>,
}

#[derive(Clone, Debug)]
pub struct FrameProposal {
    pub source_plan_id: String,
    pub source_bounds_um: [i32; 4],
    pub anchor_target_um: [i32; 2],
    pub translation_um: [i32; 2],
    pub start_um: [i32; 2],
    pub perimeter_um: Vec<[i32; 2]>,
    pub snapshot: ExecutionSnapshot,
}

/// Quantize millimetres to SparkLine's integer micrometre grid.
///
/// This deliberately retains the established half-away-from-zero input rule;
/// rectangle midpoints use a separate exact ties-to-even rule below.
pub fn quantize_frame_point(point_mm: [f64; 2]) -> Result<[i32; 2], String> {
    let mut result = [0; 2];
    for axis in 0..2 {
        let value = point_mm[axis];
        if !value.is_finite() {
            return Err("Frame position must contain finite millimeter coordinates".into());
        }
        let scaled = value * 1_000.0;
        if scaled < i32::MIN as f64 - 0.5 || scaled > i32::MAX as f64 + 0.5 {
            return Err("Frame position is outside the supported coordinate range".into());
        }
        let rounded = scaled.round();
        if rounded < i32::MIN as f64 || rounded > i32::MAX as f64 {
            return Err("Frame position is outside the supported coordinate range".into());
        }
        result[axis] = rounded as i32;
    }
    Ok(result)
}

#[cfg(test)]
pub fn reviewed_motion_bounds(plan: &Plan) -> Result<[i32; 4], String> {
    Ok(
        build_frame_outline_cancellable(plan, FrameShape::Rectangle, &AtomicBool::new(false))?
            .source_bounds_um,
    )
}

pub fn build_frame_outline_cancellable(
    plan: &Plan,
    shape: FrameShape,
    cancel: &AtomicBool,
) -> Result<FrameOutline, String> {
    scan_frame_outline(
        plan.id.clone(),
        plan.framing_motion_count(),
        plan.framing_motion_count() * 36,
        shape,
        |index| plan.motion(index),
        plan.initial_position,
        cancel,
    )
}

fn scan_frame_outline(
    source_plan_id: String,
    count: usize,
    packed_bytes: usize,
    shape: FrameShape,
    mut motion_at: impl FnMut(usize) -> Result<Motion, String>,
    initial_position: [i32; 2],
    cancel: &AtomicBool,
) -> Result<FrameOutline, String> {
    if count == 0 {
        return Err("Frame requires a nonempty reviewed plan".into());
    }
    if count.checked_mul(36) != Some(packed_bytes) {
        return Err("Reviewed plan motion storage is inconsistent".into());
    }

    let mut bounds: Option<[i32; 4]> = None;
    let mut chunk = Vec::with_capacity(HULL_CHUNK_POINTS);
    let mut retained_hull = Vec::new();
    for index in 0..count {
        if index % CANCEL_INTERVAL == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Frame calculation cancelled".into());
        }
        let motion = motion_at(index)?;
        if motion.kind > 2 {
            return Err("Reviewed plan contains an unsupported motion kind".into());
        }
        // The host planner's first packed travel is its artificial approach
        // from the builder origin. `Motion::segment` now identifies source/run
        // geometry and may be nonzero on that approach, unlike the legacy
        // planner's explicit synthetic segment_index zero.
        if index == 0 && motion.kind != 0 {
            push_outline_point(
                initial_position,
                shape,
                &mut bounds,
                &mut chunk,
                &mut retained_hull,
                cancel,
            )?;
        }
        push_outline_point(
            motion.end,
            shape,
            &mut bounds,
            &mut chunk,
            &mut retained_hull,
            cancel,
        )?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Frame calculation cancelled".into());
    }
    let source_bounds_um = bounds.ok_or("Frame requires a nonempty reviewed plan")?;
    let perimeter_um = match shape {
        FrameShape::Rectangle => rectangle_perimeter(source_bounds_um),
        FrameShape::Hull => {
            merge_hull(&mut retained_hull, &mut chunk, cancel)?;
            retained_hull
        }
    };
    if perimeter_um.len() < 2 {
        return Err("Frame bounds are collapsed".into());
    }
    Ok(FrameOutline {
        source_plan_id,
        shape,
        source_bounds_um,
        perimeter_um,
    })
}

fn push_outline_point(
    point: [i32; 2],
    shape: FrameShape,
    bounds: &mut Option<[i32; 4]>,
    chunk: &mut Vec<[i32; 2]>,
    retained_hull: &mut Vec<[i32; 2]>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    extend_bounds(bounds, point);
    if shape == FrameShape::Hull {
        chunk.push(point);
        if chunk.len() == HULL_CHUNK_POINTS {
            merge_hull(retained_hull, chunk, cancel)?;
        }
    }
    Ok(())
}

fn rectangle_perimeter([min_x, min_y, max_x, max_y]: [i32; 4]) -> Vec<[i32; 2]> {
    let mut perimeter = vec![
        [min_x, min_y],
        [max_x, min_y],
        [max_x, max_y],
        [min_x, max_y],
    ];
    perimeter.dedup();
    if perimeter.len() > 1 && perimeter.first() == perimeter.last() {
        perimeter.pop();
    }
    perimeter
}

fn merge_hull(
    retained_hull: &mut Vec<[i32; 2]>,
    chunk: &mut Vec<[i32; 2]>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if chunk.is_empty() {
        return Ok(());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Frame calculation cancelled".into());
    }
    let merged_len = retained_hull
        .len()
        .checked_add(chunk.len())
        .ok_or("Frame hull resource size overflow")?;
    if merged_len > MAX_FRAME_PERIMETER_POINTS + HULL_CHUNK_POINTS {
        return Err(format!(
            "Frame hull exceeds the retained-vertex limit of {MAX_FRAME_PERIMETER_POINTS}"
        ));
    }
    let mut candidates = Vec::new();
    candidates
        .try_reserve_exact(merged_len)
        .map_err(|_| "Not enough memory for the exact Frame hull")?;
    candidates.extend_from_slice(retained_hull);
    candidates.append(chunk);
    let hull = exact_convex_hull(candidates, cancel)?;
    if hull.len() > MAX_FRAME_PERIMETER_POINTS {
        return Err(format!(
            "Frame hull exceeds the retained-vertex limit of {MAX_FRAME_PERIMETER_POINTS}"
        ));
    }
    *retained_hull = hull;
    Ok(())
}

fn exact_convex_hull(
    mut points: Vec<[i32; 2]>,
    cancel: &AtomicBool,
) -> Result<Vec<[i32; 2]>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Frame calculation cancelled".into());
    }
    points.sort_unstable();
    points.dedup();
    if points.len() <= 2 {
        return Ok(points);
    }

    let mut lower = Vec::with_capacity(points.len());
    for (index, point) in points.iter().copied().enumerate() {
        if index % CANCEL_INTERVAL == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Frame calculation cancelled".into());
        }
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], point) <= 0
        {
            lower.pop();
        }
        lower.push(point);
    }
    let mut upper = Vec::with_capacity(points.len());
    for (index, point) in points.iter().copied().rev().enumerate() {
        if index % CANCEL_INTERVAL == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Frame calculation cancelled".into());
        }
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], point) <= 0
        {
            upper.pop();
        }
        upper.push(point);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    Ok(lower)
}

fn cross(origin: [i32; 2], a: [i32; 2], b: [i32; 2]) -> i128 {
    let ax = i128::from(a[0]) - i128::from(origin[0]);
    let ay = i128::from(a[1]) - i128::from(origin[1]);
    let bx = i128::from(b[0]) - i128::from(origin[0]);
    let by = i128::from(b[1]) - i128::from(origin[1]);
    ax * by - ay * bx
}

fn extend_bounds(bounds: &mut Option<[i32; 4]>, point: [i32; 2]) {
    match bounds {
        Some(value) => {
            value[0] = value[0].min(point[0]);
            value[1] = value[1].min(point[1]);
            value[2] = value[2].max(point[0]);
            value[3] = value[3].max(point[1]);
        }
        None => *bounds = Some([point[0], point[1], point[0], point[1]]),
    }
}

fn midpoint_ties_even(a: i32, b: i32) -> i32 {
    let sum = i64::from(a) + i64::from(b);
    let lower = sum.div_euclid(2);
    if sum.rem_euclid(2) == 0 || lower.rem_euclid(2) == 0 {
        lower as i32
    } else {
        (lower + 1) as i32
    }
}

pub fn frame_anchor(bounds: [i32; 4], anchor: FrameAnchor) -> [i32; 2] {
    let [min_x, min_y, max_x, max_y] = bounds;
    let center_x = midpoint_ties_even(min_x, max_x);
    let center_y = midpoint_ties_even(min_y, max_y);
    match anchor {
        FrameAnchor::TopLeft => [min_x, max_y],
        FrameAnchor::TopCenter => [center_x, max_y],
        FrameAnchor::TopRight => [max_x, max_y],
        FrameAnchor::CenterLeft => [min_x, center_y],
        FrameAnchor::Center => [center_x, center_y],
        FrameAnchor::CenterRight => [max_x, center_y],
        FrameAnchor::BottomLeft => [min_x, min_y],
        FrameAnchor::BottomCenter => [center_x, min_y],
        FrameAnchor::BottomRight => [max_x, min_y],
    }
}

pub fn frame_outline_translation(
    outline: &FrameOutline,
    anchor: FrameAnchor,
    target_mm: [f64; 2],
) -> Result<[i32; 2], String> {
    let target_um = quantize_frame_point(target_mm)?;
    outline_translation_to_target(outline, anchor, target_um)
}

fn outline_translation_to_target(
    outline: &FrameOutline,
    anchor: FrameAnchor,
    target_um: [i32; 2],
) -> Result<[i32; 2], String> {
    let source_anchor = frame_anchor(outline.source_bounds_um, anchor);
    let translation = [
        checked_difference(target_um[0], source_anchor[0])?,
        checked_difference(target_um[1], source_anchor[1])?,
    ];
    let [min_x, min_y, max_x, max_y] = outline.source_bounds_um;
    translate([min_x, min_y], translation)?;
    translate([max_x, max_y], translation)?;
    Ok(translation)
}

#[cfg(test)]
pub fn build_placed_rectangle_frame(
    plan: &Plan,
    profile: &MachineProfile,
    draft: &FramePlacementDraft,
    observed_start_mm: [f64; 2],
) -> Result<FrameProposal, String> {
    build_placed_frame_cancellable(
        plan,
        profile,
        draft,
        observed_start_mm,
        &AtomicBool::new(false),
    )
}

pub fn build_placed_frame_cancellable(
    plan: &Plan,
    profile: &MachineProfile,
    draft: &FramePlacementDraft,
    observed_start_mm: [f64; 2],
    cancel: &AtomicBool,
) -> Result<FrameProposal, String> {
    if draft.plan_id != plan.id {
        return Err("Frame source no longer matches the reviewed plan".into());
    }
    let outline = build_frame_outline_cancellable(plan, draft.shape, cancel)?;
    build_placed_outline_cancellable(profile, draft, &outline, observed_start_mm, cancel)
}

/// Build an executable laser-off Frame from an already reviewed exact outline.
///
/// This is the cache-safe connected boundary: the complete outline metadata and
/// canonical geometry are revalidated before any machine program is admitted.
pub fn build_placed_outline_cancellable(
    profile: &MachineProfile,
    draft: &FramePlacementDraft,
    outline: &FrameOutline,
    observed_start_mm: [f64; 2],
    cancel: &AtomicBool,
) -> Result<FrameProposal, String> {
    profile.validate()?;
    if outline.source_plan_id != draft.plan_id {
        return Err("Frame outline no longer matches the reviewed plan".into());
    }
    if outline.shape != draft.shape {
        return Err("Frame outline shape no longer matches the requested shape".into());
    }
    validate_outline(outline, cancel)?;
    if !draft.feed_mm_min.is_finite() || !(1.0..=MAX_FEED_MM_MIN).contains(&draft.feed_mm_min) {
        return Err("Movement speed must be between 1 and 10000 mm/min".into());
    }
    let source_bounds_um = outline.source_bounds_um;
    let start_um = quantize_frame_point(observed_start_mm)?;
    let anchor_target_um = match draft.mode {
        FramePlacementMode::Absolute(point) => quantize_frame_point(point)?,
        FramePlacementMode::FreshCurrent => {
            profile.origin.map_um(start_um, profile.workspace_mm)?
        }
    };
    let translation_um = outline_translation_to_target(outline, draft.anchor, anchor_target_um)?;
    let mut perimeter_um = Vec::new();
    perimeter_um
        .try_reserve_exact(outline.perimeter_um.len())
        .map_err(|_| "Not enough memory for the translated Frame perimeter")?;
    for point in outline.perimeter_um.iter().copied() {
        perimeter_um.push(
            profile
                .origin
                .map_um(translate(point, translation_um)?, profile.workspace_mm)?,
        );
    }
    for point in perimeter_um
        .iter()
        .copied()
        .chain(std::iter::once(start_um))
    {
        if !inside(profile, point) {
            return Err("Frame would leave the declared machine workspace".into());
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Frame calculation cancelled".into());
    }

    let first = nearest_vertex(&perimeter_um, start_um);
    let mut lines = vec![
        "(SparkLine reviewed direct frame v1)".to_owned(),
        "M5".to_owned(),
        "S0".to_owned(),
        "G21 G17 G90 G94 G54 G40 G49 G92.1".to_owned(),
    ];
    for offset in 0..=perimeter_um.len() {
        lines.push(move_line(
            perimeter_um[(first + offset) % perimeter_um.len()],
            draft.feed_mm_min,
        ));
    }
    if start_um != perimeter_um[first] {
        lines.push(move_line(start_um, draft.feed_mm_min));
    }
    lines.extend(["M5".to_owned(), "S0".to_owned()]);
    let bytes = Arc::new(format!("{}\n", lines.join("\n")).into_bytes());
    let snapshot =
        ExecutionSnapshot::new_cancellable(outline.source_plan_id.clone(), bytes, cancel)?;
    Ok(FrameProposal {
        source_plan_id: outline.source_plan_id.clone(),
        source_bounds_um,
        anchor_target_um,
        translation_um,
        start_um,
        perimeter_um,
        snapshot,
    })
}

fn validate_outline(outline: &FrameOutline, cancel: &AtomicBool) -> Result<(), String> {
    if outline.source_plan_id.len() != 64
        || !outline
            .source_plan_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("Frame outline plan identity is invalid".into());
    }
    let [min_x, min_y, max_x, max_y] = outline.source_bounds_um;
    if min_x > max_x || min_y > max_y || outline.perimeter_um.len() < 2 {
        return Err("Frame outline metadata is invalid or collapsed".into());
    }
    let mut actual_bounds = None;
    for (index, point) in outline.perimeter_um.iter().copied().enumerate() {
        if index % CANCEL_INTERVAL == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Frame calculation cancelled".into());
        }
        extend_bounds(&mut actual_bounds, point);
    }
    if actual_bounds != Some(outline.source_bounds_um) {
        return Err("Frame outline bounds do not match its perimeter".into());
    }
    let canonical = match outline.shape {
        FrameShape::Rectangle => rectangle_perimeter(outline.source_bounds_um),
        FrameShape::Hull => {
            let mut vertices = Vec::new();
            vertices
                .try_reserve_exact(outline.perimeter_um.len())
                .map_err(|_| "Not enough memory to validate the exact Frame hull")?;
            vertices.extend_from_slice(&outline.perimeter_um);
            exact_convex_hull(vertices, cancel)?
        }
    };
    if canonical != outline.perimeter_um {
        return Err("Frame outline perimeter is not canonical".into());
    }
    Ok(())
}

fn checked_difference(a: i32, b: i32) -> Result<i32, String> {
    i32::try_from(i64::from(a) - i64::from(b))
        .map_err(|_| "Frame translation exceeds the supported coordinate range".into())
}

fn translate(point: [i32; 2], offset: [i32; 2]) -> Result<[i32; 2], String> {
    Ok([
        point[0]
            .checked_add(offset[0])
            .ok_or("Frame translation exceeds the supported coordinate range")?,
        point[1]
            .checked_add(offset[1])
            .ok_or("Frame translation exceeds the supported coordinate range")?,
    ])
}

fn inside(profile: &MachineProfile, point: [i32; 2]) -> bool {
    match profile.coordinate_mode {
        CoordinateMode::DeclaredBounds => {
            point[0] >= 0
                && point[1] >= 0
                && f64::from(point[0]) <= profile.workspace_mm[0] * 1_000.0
                && f64::from(point[1]) <= profile.workspace_mm[1] * 1_000.0
        }
        CoordinateMode::ManualPositioning => {
            i64::from(point[0]).abs() <= i64::from(FRAME_MANUAL_LIMIT_UM)
                && i64::from(point[1]).abs() <= i64::from(FRAME_MANUAL_LIMIT_UM)
        }
    }
}

fn nearest_vertex(perimeter: &[[i32; 2]], start: [i32; 2]) -> usize {
    (0..perimeter.len())
        .min_by_key(|index| {
            let dx = i128::from(perimeter[*index][0]) - i128::from(start[0]);
            let dy = i128::from(perimeter[*index][1]) - i128::from(start[1]);
            (
                dx * dx + dy * dy,
                perimeter[*index][0],
                perimeter[*index][1],
            )
        })
        .unwrap()
}

fn move_line(point: [i32; 2], feed: f64) -> String {
    format!(
        "G1 X{:.3} Y{:.3} F{feed:.3} S0",
        f64::from(point[0]) / 1_000.0,
        f64::from(point[1]) / 1_000.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{Document, Geometry},
        machine::{HomingAssumption, OriginCorner},
        processing::prepare,
    };

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400.0, 400.0],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn rectangle_plan() -> Plan {
        let mut document = Document::default();
        document.add("Frame", Geometry::Rectangle, [20.0, 30.0], [40.0, 20.0]);
        prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap()
    }

    fn draft(plan: &Plan, anchor: FrameAnchor, mode: FramePlacementMode) -> FramePlacementDraft {
        FramePlacementDraft {
            plan_id: plan.id.clone(),
            anchor,
            mode,
            shape: FrameShape::Rectangle,
            feed_mm_min: 1_000.0,
        }
    }

    fn outline_from_points(points: &[[i32; 2]], shape: FrameShape) -> FrameOutline {
        let motions = points
            .iter()
            .enumerate()
            .map(|(index, point)| Motion {
                end: *point,
                kind: u32::from(index != 0),
                feed: 1,
                power: u32::from(index != 0),
                segment: 0,
                pass: 0,
                distance: index as f64,
            })
            .collect::<Vec<_>>();
        scan_frame_outline(
            "0".repeat(64),
            motions.len(),
            motions.len() * 36,
            shape,
            |index| Ok(motions[index]),
            [0, 0],
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    #[test]
    fn anchors_cover_all_nine_positions_and_midpoints_use_ties_even() {
        let bounds = [-2, -3, 3, 2];
        let expected = [
            [-2, 2],
            [0, 2],
            [3, 2],
            [-2, 0],
            [0, 0],
            [3, 0],
            [-2, -3],
            [0, -3],
            [3, -3],
        ];
        for (anchor, point) in FrameAnchor::ALL.into_iter().zip(expected) {
            assert_eq!(frame_anchor(bounds, anchor), point, "{anchor:?}");
        }
        assert_eq!(frame_anchor([1, 1, 2, 2], FrameAnchor::Center), [2, 2]);
        assert_eq!(
            frame_anchor([-2, -2, -1, -1], FrameAnchor::Center),
            [-2, -2]
        );
    }

    #[test]
    fn offline_translation_quantizes_once_and_rejects_coordinate_overflow() {
        let outline = FrameOutline {
            source_plan_id: "0".repeat(64),
            shape: FrameShape::Rectangle,
            source_bounds_um: [10, 20, 30, 40],
            perimeter_um: vec![[10, 20], [30, 20], [30, 40], [10, 40]],
        };
        assert_eq!(
            frame_outline_translation(&outline, FrameAnchor::Center, [0.1005, -0.2005]).unwrap(),
            [81, -231]
        );
        let overflowing = FrameOutline {
            source_plan_id: "0".repeat(64),
            shape: FrameShape::Rectangle,
            source_bounds_um: [i32::MIN, 0, i32::MAX, 1],
            perimeter_um: vec![[i32::MIN, 0], [i32::MAX, 1]],
        };
        assert!(frame_outline_translation(
            &overflowing,
            FrameAnchor::BottomLeft,
            [i32::MAX as f64 / 1_000.0, 0.0]
        )
        .is_err());
    }

    #[test]
    fn quantization_is_micron_exact_finite_and_symmetric() {
        assert_eq!(
            quantize_frame_point([1.2345, -1.2345]).unwrap(),
            [1235, -1235]
        );
        assert!(quantize_frame_point([f64::NAN, 0.0]).is_err());
        assert!(quantize_frame_point([f64::MAX, 0.0]).is_err());
    }

    #[test]
    fn bounds_exclude_only_the_synthetic_first_origin() {
        let plan = rectangle_plan();
        assert_eq!(
            reviewed_motion_bounds(&plan).unwrap(),
            [20_000, 170_000, 60_000, 190_000]
        );
    }

    #[test]
    fn bounds_keep_a_genuine_first_powered_origin_and_reject_invalid_storage() {
        let motions = [
            Motion {
                end: [10, 0],
                kind: 1,
                feed: 1,
                power: 1,
                segment: 0,
                pass: 0,
                distance: 0.01,
            },
            Motion {
                end: [10, 20],
                kind: 1,
                feed: 1,
                power: 1,
                segment: 0,
                pass: 0,
                distance: 0.03,
            },
        ];
        let outline = scan_frame_outline(
            "0".repeat(64),
            motions.len(),
            motions.len() * 36,
            FrameShape::Rectangle,
            |index| Ok(motions[index]),
            [0, 0],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(outline.source_bounds_um, [0, 0, 10, 20]);
        assert!(scan_frame_outline(
            "0".repeat(64),
            motions.len(),
            1,
            FrameShape::Rectangle,
            |index| Ok(motions[index]),
            [0, 0],
            &AtomicBool::new(false),
        )
        .is_err());
    }

    #[test]
    fn exact_hull_is_canonical_for_concavity_holes_duplicates_and_reversal() {
        let points = [
            [0, 0],
            [10, 0],
            [10, 10],
            [5, 5],
            [7, 3],
            [3, 3],
            [0, 10],
            [0, 0],
            [5, 5],
        ];
        let expected = vec![[0, 0], [10, 0], [10, 10], [0, 10]];
        assert_eq!(
            outline_from_points(&points, FrameShape::Hull).perimeter_um,
            expected
        );
        let mut reversed = points;
        reversed.reverse();
        assert_eq!(
            outline_from_points(&reversed, FrameShape::Hull).perimeter_um,
            expected
        );
    }

    #[test]
    fn hull_removes_collinear_interior_points_but_preserves_triangle_and_line() {
        let triangle = [[0, 0], [5, 0], [10, 0], [10, 10], [0, 0]];
        assert_eq!(
            outline_from_points(&triangle, FrameShape::Hull).perimeter_um,
            vec![[0, 0], [10, 0], [10, 10]]
        );
        let line = [[-10, -5], [0, -5], [20, -5], [0, -5], [-10, -5]];
        assert_eq!(
            outline_from_points(&line, FrameShape::Hull).perimeter_um,
            vec![[-10, -5], [20, -5]]
        );
        assert_eq!(
            outline_from_points(&line, FrameShape::Rectangle).perimeter_um,
            vec![[-10, -5], [20, -5]]
        );
    }

    #[test]
    fn chunked_hull_reduction_is_exact_and_cancellable() {
        let mut points = (0..(HULL_CHUNK_POINTS + 100))
            .map(|index| [index as i32 % 100, index as i32 % 80])
            .collect::<Vec<_>>();
        points.extend([[-1, -2], [200, -2], [200, 160], [-1, 160]]);
        assert_eq!(
            outline_from_points(&points, FrameShape::Hull).perimeter_um,
            vec![[-1, -2], [200, -2], [200, 160], [-1, 160]]
        );

        let motions = [Motion {
            end: [1, 1],
            kind: 0,
            feed: 0,
            power: 0,
            segment: 0,
            pass: 0,
            distance: 0.0,
        }];
        assert!(scan_frame_outline(
            "0".repeat(64),
            1,
            36,
            FrameShape::Hull,
            |index| Ok(motions[index]),
            [0, 0],
            &AtomicBool::new(true),
        )
        .unwrap_err()
        .contains("cancelled"));
    }

    #[test]
    fn legacy_first_travel_rule_and_off_feed_endpoints_define_true_bounds() {
        let motions = [
            Motion {
                end: [10, 10],
                kind: 0,
                feed: 0,
                power: 0,
                segment: 0,
                pass: 0,
                distance: 0.0,
            },
            Motion {
                end: [30, -20],
                kind: 2,
                feed: 1,
                power: 0,
                segment: 1,
                pass: 0,
                distance: 1.0,
            },
        ];
        let exact = scan_frame_outline(
            "0".repeat(64),
            2,
            72,
            FrameShape::Hull,
            |index| Ok(motions[index]),
            [0, 0],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(exact.source_bounds_um, [10, -20, 30, 10]);
        assert_eq!(exact.perimeter_um, vec![[10, 10], [30, -20]]);

        let mut later_source_segment = motions;
        later_source_segment[0].segment = 9;
        let still_excludes_synthetic_origin = scan_frame_outline(
            "0".repeat(64),
            2,
            72,
            FrameShape::Hull,
            |index| Ok(later_source_segment[index]),
            [0, 0],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            still_excludes_synthetic_origin.source_bounds_um,
            [10, -20, 30, 10]
        );
    }

    #[test]
    fn i128_orientation_handles_full_i32_coordinate_span() {
        assert!(
            cross(
                [i32::MIN, i32::MIN],
                [i32::MAX, i32::MIN],
                [i32::MIN, i32::MAX]
            ) > 0
        );
    }

    #[test]
    fn offline_outline_preserves_source_bytes_and_identity() {
        let plan = rectangle_plan();
        let source = (
            plan.id.clone(),
            plan.data.clone(),
            plan.count,
            plan.final_position,
        );
        let outline =
            build_frame_outline_cancellable(&plan, FrameShape::Hull, &AtomicBool::new(false))
                .unwrap();
        assert_eq!(outline.source_plan_id, plan.id);
        assert_eq!(outline.shape, FrameShape::Hull);
        assert_eq!(
            (
                plan.id.clone(),
                plan.data.clone(),
                plan.count,
                plan.final_position
            ),
            source
        );
    }

    #[test]
    fn cached_outline_matches_full_builder_without_rescanning_the_plan() {
        let plan = rectangle_plan();
        let request = draft(
            &plan,
            FrameAnchor::Center,
            FramePlacementMode::Absolute([100.0, 120.0]),
        );
        let outline =
            build_frame_outline_cancellable(&plan, request.shape, &AtomicBool::new(false)).unwrap();
        let cached = build_placed_outline_cancellable(
            &profile(),
            &request,
            &outline,
            [5.0, 6.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let full = build_placed_rectangle_frame(&plan, &profile(), &request, [5.0, 6.0]).unwrap();
        assert_eq!(cached.source_plan_id, full.source_plan_id);
        assert_eq!(cached.source_bounds_um, full.source_bounds_um);
        assert_eq!(cached.translation_um, full.translation_um);
        assert_eq!(cached.perimeter_um, full.perimeter_um);
        assert_eq!(
            cached.snapshot.program.memory_bytes(),
            full.snapshot.program.memory_bytes()
        );
    }

    #[test]
    fn cached_outline_rejects_spoofed_identity_shape_bounds_and_geometry() {
        let plan = rectangle_plan();
        let request = draft(&plan, FrameAnchor::Center, FramePlacementMode::FreshCurrent);
        let outline =
            build_frame_outline_cancellable(&plan, request.shape, &AtomicBool::new(false)).unwrap();
        let build = |candidate: &FrameOutline| {
            build_placed_outline_cancellable(
                &profile(),
                &request,
                candidate,
                [100.0, 120.0],
                &AtomicBool::new(false),
            )
        };

        let mut changed = outline.clone();
        changed.source_plan_id = "f".repeat(64);
        assert!(build(&changed).is_err());
        changed = outline.clone();
        changed.shape = FrameShape::Hull;
        assert!(build(&changed).is_err());
        changed = outline.clone();
        changed.source_bounds_um[2] += 1;
        assert!(build(&changed).is_err());
        changed = outline.clone();
        changed.perimeter_um.swap(1, 2);
        assert!(build(&changed).is_err());
        let mut uppercase_outline = outline;
        uppercase_outline.source_plan_id.make_ascii_uppercase();
        let mut uppercase_request = request;
        uppercase_request.plan_id.make_ascii_uppercase();
        assert!(build_placed_outline_cancellable(
            &profile(),
            &uppercase_request,
            &uppercase_outline,
            [100.0, 120.0],
            &AtomicBool::new(false),
        )
        .is_err());
    }

    #[test]
    fn absolute_placement_preserves_source_and_returns_to_captured_start() {
        let plan = rectangle_plan();
        let original = (
            plan.id.clone(),
            plan.data.clone(),
            plan.count,
            plan.final_position,
        );
        let proposal = build_placed_rectangle_frame(
            &plan,
            &profile(),
            &draft(
                &plan,
                FrameAnchor::Center,
                FramePlacementMode::Absolute([100.0, 120.0]),
            ),
            [5.0, 6.0],
        )
        .unwrap();
        assert_eq!(proposal.anchor_target_um, [100_000, 120_000]);
        assert_eq!(proposal.translation_um, [60_000, -60_000]);
        assert_eq!(
            proposal.perimeter_um,
            [
                [80_000, 110_000],
                [120_000, 110_000],
                [120_000, 130_000],
                [80_000, 130_000]
            ]
        );
        assert_eq!(
            (
                plan.id.clone(),
                plan.data.clone(),
                plan.count,
                plan.final_position
            ),
            original
        );
        let bytes = proposal.snapshot.program.memory_bytes().unwrap();
        let text = std::str::from_utf8(bytes).unwrap();
        assert!(text.contains("G1 X5.000 Y6.000 F1000.000 S0\nM5\nS0\n"));
        assert!(!text.contains("M3") && !text.contains("M4"));
        assert!(text
            .lines()
            .filter(|line| line.starts_with("G1 "))
            .all(|line| line.ends_with(" S0")));
    }

    #[test]
    fn fresh_current_places_anchor_at_and_returns_to_same_observation() {
        let plan = rectangle_plan();
        let proposal = build_placed_rectangle_frame(
            &plan,
            &profile(),
            &draft(
                &plan,
                FrameAnchor::BottomLeft,
                FramePlacementMode::FreshCurrent,
            ),
            [100.0, 120.0],
        )
        .unwrap();
        assert_eq!(proposal.anchor_target_um, [100_000, 120_000]);
        assert_eq!(proposal.start_um, proposal.perimeter_um[0]);
        let bytes = proposal.snapshot.program.memory_bytes().unwrap();
        assert_eq!(
            std::str::from_utf8(bytes)
                .unwrap()
                .matches("X100.000 Y120.000")
                .count(),
            2
        );
    }

    #[test]
    fn nearest_vertex_is_lexicographic_on_distance_ties() {
        let perimeter = [[0, 0], [10, 0], [10, 10], [0, 10]];
        assert_eq!(nearest_vertex(&perimeter, [5, -5]), 0);
        assert_eq!(nearest_vertex(&perimeter, [15, 5]), 1);
    }

    #[test]
    fn rejects_stale_cancelled_invalid_or_out_of_workspace_requests() {
        let plan = rectangle_plan();
        let mut stale = draft(&plan, FrameAnchor::Center, FramePlacementMode::FreshCurrent);
        stale.plan_id = "0".repeat(64);
        assert!(build_placed_rectangle_frame(&plan, &profile(), &stale, [10.0, 10.0]).is_err());

        let outside = draft(
            &plan,
            FrameAnchor::BottomLeft,
            FramePlacementMode::Absolute([390.0, 390.0]),
        );
        assert!(build_placed_rectangle_frame(&plan, &profile(), &outside, [10.0, 10.0]).is_err());

        let cancelled = AtomicBool::new(true);
        let valid = draft(&plan, FrameAnchor::Center, FramePlacementMode::FreshCurrent);
        assert!(build_placed_frame_cancellable(
            &plan,
            &profile(),
            &valid,
            [10.0, 10.0],
            &cancelled
        )
        .unwrap_err()
        .contains("cancelled"));
    }

    #[test]
    fn manual_mode_allows_negative_coordinates_only_inside_its_safety_limit() {
        let plan = rectangle_plan();
        let mut manual = profile();
        manual.coordinate_mode = CoordinateMode::ManualPositioning;
        let valid = draft(
            &plan,
            FrameAnchor::Center,
            FramePlacementMode::Absolute([-100.0, -120.0]),
        );
        assert!(build_placed_rectangle_frame(&plan, &manual, &valid, [-5.0, -6.0]).is_ok());
        let invalid = draft(
            &plan,
            FrameAnchor::Center,
            FramePlacementMode::Absolute([-10_001.0, 0.0]),
        );
        assert!(build_placed_rectangle_frame(&plan, &manual, &invalid, [0.0, 0.0]).is_err());
    }
}
