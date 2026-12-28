//! Deterministic ordering of finalized, typed machining runs.
//!
//! The optimizer returns only source indexes and allowed orientations. It does
//! not rebuild, round, simplify, or otherwise mutate finalized geometry.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub type GridPoint = [i32; 2];
const MAX_COORDINATE: i32 = 100_000_000;
pub(crate) const CUTOUT_CONTOUR_CONTACT: &str =
    "A nested cut touches or crosses its enclosing cut-out on the final machine grid; increase spacing";
pub(crate) const CUTOUT_RELEASE_ORDER: &str =
    "Cut-out release would precede an inner cut: put inner pieces before their enclosing cut-out and use compatible single-pass stages";

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct ExecutionBucket {
    pub layer_order: u32,
    pub global_repeat: u32,
    pub stage_order: u32,
    pub sub_layer_order: u32,
    pub pass: u32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum DirectionOrder {
    #[default]
    None,
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OptimizationSettings {
    pub enabled: bool,
    /// Host finalization policy; the ordering optimizer never rewrites geometry.
    pub remove_shared_cuts: bool,
    /// Missing values in existing profiles retain exact coverage.
    #[serde(default)]
    pub shared_cut_tolerance_um: u32,
    pub inner_first: bool,
    pub reduce_travel: bool,
    pub best_start: bool,
    pub best_direction: bool,
    pub direction: DirectionOrder,
    pub corners: bool,
    pub reduce_direction_changes: bool,
    pub by_group: bool,
    pub by_priority: bool,
    pub priorities: BTreeMap<u64, u16>,
    pub hide_backlash: bool,
}
impl Default for OptimizationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            remove_shared_cuts: false,
            shared_cut_tolerance_um: 25,
            inner_first: true,
            reduce_travel: true,
            best_start: false,
            best_direction: true,
            direction: DirectionOrder::None,
            corners: false,
            reduce_direction_changes: false,
            by_group: false,
            by_priority: false,
            priorities: BTreeMap::new(),
            hide_backlash: false,
        }
    }
}
impl OptimizationSettings {
    pub fn validate(&self) -> Result<(), String> {
        if self.shared_cut_tolerance_um > 1000 {
            return Err("Shared-cut tolerance must be between 0 and 1 mm".into());
        }
        if self.priorities.len() > 10_000 || self.priorities.values().any(|p| *p > 9_999) {
            return Err("Path optimization priorities must be values from 0 to 9999".into());
        }
        Ok(())
    }
}

/// Versioned value intended for explicit per-Job persistence. Local defaults
/// may seed an editor draft, but must never rewrite an existing Job implicitly.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OptimizationProfile {
    pub version: u8,
    pub settings: OptimizationSettings,
}
impl OptimizationProfile {
    pub fn new(settings: OptimizationSettings) -> Result<Self, String> {
        settings.validate()?;
        Ok(Self {
            version: 1,
            settings,
        })
    }
    pub fn decode(raw: &str) -> Result<Self, String> {
        if raw.len() > 1_048_576 {
            return Err("Optimization profile is oversized".into());
        }
        let profile: Self =
            serde_json::from_str(raw).map_err(|_| "Optimization profile cannot be read")?;
        if profile.version != 1 {
            return Err("Unsupported optimization profile version".into());
        }
        profile.settings.validate()?;
        Ok(profile)
    }
    pub fn encode(&self) -> Result<String, String> {
        if self.version != 1 {
            return Err("Unsupported optimization profile version".into());
        }
        self.settings.validate()?;
        serde_json::to_string(self).map_err(|_| "Optimization profile cannot be written".into())
    }
}

#[derive(Clone, Debug)]
pub struct LineRun {
    /// Final integer-grid vertices; closed contours repeat the first point.
    pub vertices: Arc<Vec<GridPoint>>,
    /// False for perforation, fixed leads, or other phase-sensitive work.
    pub allow_start_rotation: bool,
    /// Applies to open lines only; closed winding is never reversed.
    pub allow_reverse: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AtomicClass {
    FillArea,
    ImageRaster,
    Compound,
}
#[derive(Clone, Debug)]
pub enum AtomicRunKind {
    Line(LineRun),
    Atomic(AtomicClass),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AtomicRoute {
    pub entry: GridPoint,
    pub exit: GridPoint,
    pub first_segment: [GridPoint; 2],
    pub last_segment: [GridPoint; 2],
    pub bounds: [i32; 4],
}
#[derive(Clone, Debug)]
pub struct AtomicRun {
    pub stable_id: u64,
    pub source_id: u64,
    pub group_id: Option<u64>,
    pub priority: u16,
    pub bucket: ExecutionBucket,
    pub kind: AtomicRunKind,
    pub route: AtomicRoute,
    /// Optional strict closed outline for containment only. Machining remains atomic.
    pub containment_outline: Option<Arc<Vec<GridPoint>>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunOrientation {
    Canonical,
    Reversed,
    Rotated { vertex_index: usize },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrderedRun {
    pub input_index: usize,
    pub orientation: RunOrientation,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OptimizationMetrics {
    pub original_travel_mm: f64,
    pub proposed_travel_mm: f64,
    pub compared_candidates: u64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct OptimizationProposal {
    pub ordered: Vec<OrderedRun>,
    pub metrics: OptimizationMetrics,
}
#[derive(Clone, Copy, Debug)]
pub struct OptimizationLimits {
    pub max_runs: usize,
    pub max_vertices: usize,
    pub max_comparisons: u64,
    /// Owned optimizer materialization, excluding caller-owned run payloads.
    pub max_scratch_bytes: usize,
}
impl Default for OptimizationLimits {
    fn default() -> Self {
        Self {
            max_runs: 100_000,
            max_vertices: 10_000_000,
            max_comparisons: 100_000_000,
            max_scratch_bytes: 128 * 1024 * 1024,
        }
    }
}
#[derive(Clone, Debug)]
pub struct OptimizationInput {
    pub start: GridPoint,
    pub runs: Vec<AtomicRun>,
    pub settings: OptimizationSettings,
    pub limits: OptimizationLimits,
}

#[derive(Clone, Copy)]
struct Variant {
    orientation: RunOrientation,
    route: AtomicRoute,
}

const SCRATCH_EXCEEDED: &str = "Path optimization scratch exceeds its memory work limit";

fn reserved<T>(count: usize) -> Result<Vec<T>, String> {
    let mut data = Vec::new();
    data.try_reserve_exact(count)
        .map_err(|_| "Not enough memory for path optimization")?;
    if data.capacity() > count {
        return Err(SCRATCH_EXCEEDED.into());
    }
    Ok(data)
}

fn scratch_bound(input: &OptimizationInput, cancel: &AtomicBool) -> Result<usize, String> {
    let n = input.runs.len();
    if n == 0 {
        return Ok(0);
    }
    let mul = |a: usize, b: usize| a.checked_mul(b).ok_or(SCRATCH_EXCEEDED);
    let add = |a: usize, b: usize| a.checked_add(b).ok_or(SCRATCH_EXCEEDED);
    let base_stride = std::mem::size_of::<u64>() + std::mem::size_of::<OrderedRun>();
    if !input.settings.enabled {
        return Ok(add(mul(n, base_stride)?, 4096)?);
    }
    let mut outlines = 0usize;
    if input.settings.inner_first {
        for (position, run) in input.runs.iter().enumerate() {
            checkpoint(cancel, position)?;
            outlines += usize::from(outline(run).is_some());
        }
    }
    let pairs = mul(outlines, outlines.saturating_sub(1))?;
    let charged_edges = usize::try_from(input.limits.max_comparisons / 16).unwrap_or(usize::MAX);
    let edges = pairs.min(charged_edges);
    // Vec rows grow geometrically from four entries. Include one row's
    // old/new overlap, even though the validation buffer has already gone away.
    let edge_slots = add(mul(edges, 2)?, add(mul(n, 6)?, 4)?)?;
    let stride = base_stride
        + std::mem::size_of::<OrderedRun>()
        + 2 * std::mem::size_of::<usize>()
        + std::mem::size_of::<bool>()
        + std::mem::size_of::<Vec<usize>>()
        + std::mem::size_of::<Option<[i32; 4]>>()
        + std::mem::size_of::<(i32, usize)>();
    Ok(add(
        add(
            mul(n, stride)?,
            mul(edge_slots, std::mem::size_of::<usize>())?,
        )?,
        4096,
    )?)
}

pub fn optimize(
    input: &OptimizationInput,
    cancel: &AtomicBool,
) -> Result<OptimizationProposal, String> {
    input.settings.validate()?;
    cancelled(cancel)?;
    if scratch_bound(input, cancel)? > input.limits.max_scratch_bytes {
        return Err(SCRATCH_EXCEEDED.into());
    }
    validate_input(input, cancel)?;
    let original = travel_original(input.start, &input.runs, cancel)?;
    if !input.settings.enabled {
        let mut ordered = reserved(input.runs.len())?;
        ordered.extend((0..input.runs.len()).map(|i| OrderedRun {
            input_index: i,
            orientation: RunOrientation::Canonical,
        }));
        return Ok(OptimizationProposal {
            ordered,
            metrics: OptimizationMetrics {
                original_travel_mm: original,
                proposed_travel_mm: original,
                compared_candidates: 0,
            },
        });
    }
    let mut indices = reserved(input.runs.len())?;
    indices.extend(0..input.runs.len());
    cancelled(cancel)?;
    indices.sort_unstable_by_key(|index| (input.runs[*index].bucket, *index));
    cancelled(cancel)?;
    let (mut current, mut travel, mut compared) = (input.start, 0.0, 0_u64);
    let mut ordered = reserved(input.runs.len())?;
    let mut start = 0;
    while start < indices.len() {
        cancelled(cancel)?;
        let bucket = input.runs[indices[start]].bucket;
        let mut end = start + 1;
        while end < indices.len() && input.runs[indices[end]].bucket == bucket {
            checkpoint(cancel, end)?;
            end += 1;
        }
        let (part, finish, distance) =
            optimize_bucket(input, &indices[start..end], current, cancel, &mut compared)?;
        ordered.extend(part);
        current = finish;
        travel += distance;
        start = end;
    }
    Ok(OptimizationProposal {
        ordered,
        metrics: OptimizationMetrics {
            original_travel_mm: original,
            proposed_travel_mm: travel,
            compared_candidates: compared,
        },
    })
}

fn validate_input(input: &OptimizationInput, cancel: &AtomicBool) -> Result<(), String> {
    if input.runs.len() > input.limits.max_runs || input.limits.max_comparisons == 0 {
        return Err("Path optimization exceeds the configured work limits".into());
    }
    point_ok(input.start)?;
    let mut ids = reserved(input.runs.len())?;
    for run in &input.runs {
        cancelled(cancel)?;
        if run.stable_id == 0 || run.source_id == 0 {
            return Err("Path optimization run identities must be unique and non-zero".into());
        }
        ids.push(run.stable_id);
    }
    ids.sort_unstable();
    cancelled(cancel)?;
    for (position, pair) in ids.windows(2).enumerate() {
        checkpoint(cancel, position)?;
        if pair[0] == pair[1] {
            return Err("Path optimization run identities must be unique and non-zero".into());
        }
    }
    drop(ids);
    let mut vertices = 0usize;
    for run in &input.runs {
        cancelled(cancel)?;
        if run.priority > 9_999 {
            return Err("Path optimization priority is out of range".into());
        }
        route_ok(run.route)?;
        if let AtomicRunKind::Line(line) = &run.kind {
            line_ok(line, cancel)?;
            let points = line.vertices.as_slice();
            let expected = AtomicRoute {
                entry: points[0],
                exit: *points.last().expect("validated Line has vertices"),
                first_segment: [points[0], points[1]],
                last_segment: [points[points.len() - 2], points[points.len() - 1]],
                bounds: bounds(points, cancel)?,
            };
            if run.route != expected {
                return Err("Line optimization route does not match its finalized vertices".into());
            }
            vertices = vertices
                .checked_add(line.vertices.len())
                .ok_or("Path optimization vertex count overflow")?;
        }
        if let Some(outline) = &run.containment_outline {
            closed_ok(outline, cancel)?;
            vertices = vertices
                .checked_add(outline.len())
                .ok_or("Path optimization vertex count overflow")?;
        }
        if vertices > input.limits.max_vertices {
            return Err("Path optimization has too many finalized vertices".into());
        }
    }
    Ok(())
}
fn point_ok(p: GridPoint) -> Result<(), String> {
    if p.iter().any(|v| v.unsigned_abs() > MAX_COORDINATE as u32) {
        Err("Path optimization coordinate is out of range".into())
    } else {
        Ok(())
    }
}
fn route_ok(r: AtomicRoute) -> Result<(), String> {
    for p in [
        r.entry,
        r.exit,
        r.first_segment[0],
        r.first_segment[1],
        r.last_segment[0],
        r.last_segment[1],
    ] {
        point_ok(p)?;
    }
    point_ok([r.bounds[0], r.bounds[1]])?;
    point_ok([r.bounds[2], r.bounds[3]])?;
    if r.bounds[0] > r.bounds[2] || r.bounds[1] > r.bounds[3] {
        Err("Path optimization run bounds are invalid".into())
    } else {
        Ok(())
    }
}
fn line_ok(line: &LineRun, cancel: &AtomicBool) -> Result<(), String> {
    cancelled(cancel)?;
    if line.vertices.len() < 2 {
        return Err("A Line optimization run contains invalid segments".into());
    }
    for (index, pair) in line.vertices.windows(2).enumerate() {
        checkpoint(cancel, index)?;
        if pair[0] == pair[1] {
            return Err("A Line optimization run contains invalid segments".into());
        }
    }
    for (index, p) in line.vertices.iter().enumerate() {
        checkpoint(cancel, index)?;
        point_ok(*p)?;
    }
    if closed(&line.vertices) && line.vertices.len() < 4 {
        return Err("A closed Line run needs three edges".into());
    }
    Ok(())
}
fn closed_ok(p: &[GridPoint], cancel: &AtomicBool) -> Result<(), String> {
    cancelled(cancel)?;
    if p.len() < 4 || p.first() != p.last() {
        Err("A containment outline must be a complete closed contour".into())
    } else {
        for (index, q) in p.iter().enumerate() {
            checkpoint(cancel, index)?;
            point_ok(*q)?;
        }
        Ok(())
    }
}

fn optimize_bucket(
    input: &OptimizationInput,
    indices: &[usize],
    mut current: GridPoint,
    cancel: &AtomicBool,
    compared: &mut u64,
) -> Result<(Vec<OrderedRun>, GridPoint, f64), String> {
    let deps = containment_dependencies(input, indices, cancel, compared)?;
    let mut remaining = reserved(indices.len())?;
    remaining.extend_from_slice(indices);
    let mut result = reserved(indices.len())?;
    let mut travel = 0.0;
    let (mut active_group, mut previous_heading) = (None, None);
    let mut pending = reserved(input.runs.len())?;
    pending.resize(input.runs.len(), false);
    for &index in indices {
        pending[index] = true;
    }
    while !remaining.is_empty() {
        cancelled(cancel)?;
        let mut best: Option<(Key, usize, Variant)> = None;
        for (position, index) in remaining.iter().copied().enumerate() {
            checkpoint(cancel, position)?;
            let mut blocked = false;
            for (position, dependency) in deps[index].iter().enumerate() {
                checkpoint(cancel, position)?;
                if pending[*dependency] {
                    blocked = true;
                    break;
                }
            }
            if blocked {
                continue;
            }
            let variant = orient(&input.runs[index], current, &input.settings, cancel)?;
            charge(input, compared, 1)?;
            let key = key(
                &input.runs[index],
                index,
                variant,
                current,
                active_group,
                previous_heading,
                &input.settings,
            );
            if best.as_ref().is_none_or(|b| key.cmp(&b.0).is_lt()) {
                best = Some((key, index, variant));
            }
        }
        let (_, index, variant) =
            best.ok_or("Path optimization containment dependencies are inconsistent")?;
        pending[index] = false;
        travel += grid_distance(current, variant.route.entry);
        current = variant.route.exit;
        active_group = input.runs[index].group_id;
        previous_heading = Some(vector(variant.route.last_segment));
        result.push(OrderedRun {
            input_index: index,
            orientation: variant.orientation,
        });
        remaining.retain(|candidate| *candidate != index);
    }
    Ok((result, current, travel))
}

#[derive(Clone, Copy, Debug)]
struct Key {
    priority: u16,
    group_switch: u8,
    directional: i32,
    heading: f64,
    travel: i64,
    stable_id: u64,
    index: usize,
}
impl Key {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .priority
            .cmp(&self.priority)
            .then(self.group_switch.cmp(&other.group_switch))
            .then(self.directional.cmp(&other.directional))
            .then(self.heading.total_cmp(&other.heading))
            .then(self.travel.cmp(&other.travel))
            .then(self.index.cmp(&other.index))
            .then(self.stable_id.cmp(&other.stable_id))
    }
}
fn key(
    run: &AtomicRun,
    index: usize,
    variant: Variant,
    current: GridPoint,
    active_group: Option<u64>,
    previous: Option<[i64; 2]>,
    settings: &OptimizationSettings,
) -> Key {
    let [l, t, r, b] = variant.route.bounds;
    let directional = match settings.direction {
        DirectionOrder::None => 0,
        DirectionOrder::Top => -b,
        DirectionOrder::Bottom => t,
        DirectionOrder::Left => l,
        DirectionOrder::Right => -r,
    };
    let priority = if settings.by_priority {
        settings
            .priorities
            .get(&run.source_id)
            .copied()
            .unwrap_or(run.priority)
    } else {
        0
    };
    Key {
        priority,
        group_switch: u8::from(
            settings.by_group && active_group.is_some() && run.group_id != active_group,
        ),
        directional,
        heading: if settings.reduce_direction_changes {
            previous
                .map(|p| heading_penalty(p, vector(variant.route.first_segment)))
                .unwrap_or(0.0)
        } else {
            0.0
        },
        travel: if settings.reduce_travel {
            distance_squared(current, variant.route.entry)
        } else {
            0
        },
        stable_id: run.stable_id,
        index,
    }
}

fn orient(
    run: &AtomicRun,
    current: GridPoint,
    settings: &OptimizationSettings,
    cancel: &AtomicBool,
) -> Result<Variant, String> {
    cancelled(cancel)?;
    let AtomicRunKind::Line(line) = &run.kind else {
        return Ok(Variant {
            orientation: RunOrientation::Canonical,
            route: run.route,
        });
    };
    let p = line.vertices.as_slice();
    if closed(p)
        && line.allow_start_rotation
        && (settings.best_start || settings.corners || settings.hide_backlash)
    {
        let v = &p[..p.len() - 1];
        // Retain the exact corner-only preference, falling back to every vertex
        // when no corner qualifies, without materializing either candidate list.
        let (mut best_all, mut best_corner) = (None, None);
        for index in 0..v.len() {
            checkpoint(cancel, index)?;
            let key = (
                if settings.hide_backlash {
                    backlash(current, v, index)
                } else {
                    0
                },
                distance_squared(current, v[index]),
                index,
            );
            if best_all.is_none_or(|previous| key < previous) {
                best_all = Some(key);
            }
            if settings.corners
                && corner(v, index)
                && best_corner.is_none_or(|previous| key < previous)
            {
                best_corner = Some(key);
            }
        }
        let start = best_corner
            .or(best_all)
            .ok_or("Closed Line run has no start vertex")?
            .2;
        return Ok(Variant {
            orientation: RunOrientation::Rotated {
                vertex_index: start,
            },
            route: AtomicRoute {
                entry: v[start],
                exit: v[start],
                first_segment: [v[start], v[(start + 1) % v.len()]],
                last_segment: [v[(start + v.len() - 1) % v.len()], v[start]],
                bounds: run.route.bounds,
            },
        });
    }
    if !closed(p)
        && line.allow_reverse
        && settings.best_direction
        && distance_squared(current, *p.last().unwrap()) < distance_squared(current, p[0])
    {
        return Ok(Variant {
            orientation: RunOrientation::Reversed,
            route: AtomicRoute {
                entry: *p.last().unwrap(),
                exit: p[0],
                first_segment: [p[p.len() - 1], p[p.len() - 2]],
                last_segment: [p[1], p[0]],
                bounds: run.route.bounds,
            },
        });
    }
    Ok(Variant {
        orientation: RunOrientation::Canonical,
        route: run.route,
    })
}

fn containment_dependencies(
    input: &OptimizationInput,
    indices: &[usize],
    cancel: &AtomicBool,
    compared: &mut u64,
) -> Result<Vec<Vec<usize>>, String> {
    if !input.settings.inner_first {
        return Ok(vec![Vec::new(); input.runs.len()]);
    }
    collect_containment_dependencies(input, indices, cancel, compared, None)
}

fn collect_containment_dependencies(
    input: &OptimizationInput,
    indices: &[usize],
    cancel: &AtomicBool,
    compared: &mut u64,
    required_sources: Option<&std::collections::HashSet<u64>>,
) -> Result<Vec<Vec<usize>>, String> {
    let mut deps = reserved(input.runs.len())?;
    deps.resize_with(input.runs.len(), Vec::<usize>::new);
    let mut outline_bounds = reserved(input.runs.len())?;
    outline_bounds.resize(input.runs.len(), None);
    for (position, &index) in indices.iter().enumerate() {
        checkpoint(cancel, position)?;
        if let Some(path) = outline(&input.runs[index]) {
            outline_bounds[index] = Some(bounds(path, cancel)?);
        }
    }
    // Strict containment requires a strictly greater left edge. This exact
    // range index skips impossible pairs, without nearest-neighbour heuristics.
    cancelled(cancel)?;
    let mut by_left = reserved(indices.len())?;
    for (position, &index) in indices.iter().enumerate() {
        checkpoint(cancel, position)?;
        if let Some(rect) = outline_bounds[index] {
            by_left.push((rect[0], index));
        }
    }
    by_left.sort_unstable();
    cancelled(cancel)?;
    for &outer in indices {
        if required_sources.is_some_and(|sources| !sources.contains(&input.runs[outer].source_id)) {
            continue;
        }
        let Some(a) = outline(&input.runs[outer]) else {
            continue;
        };
        let ab = outline_bounds[outer].expect("outline bounds were computed together");
        let start = by_left.partition_point(|(left, _)| *left <= ab[0]);
        let end = by_left.partition_point(|(left, _)| *left < ab[2]);
        if start >= end {
            continue;
        }
        for &(_, inner) in &by_left[start..end] {
            cancelled(cancel)?;
            let b = outline(&input.runs[inner]).expect("index contains only outlines");
            if !strict_bounds(
                ab,
                outline_bounds[inner].expect("outline bounds were computed together"),
            ) {
                continue;
            }
            charge(
                input,
                compared,
                (a.len() as u64).saturating_mul(b.len() as u64),
            )?;
            if !paths_touch(a, b, cancel)? && inside(b[0], a, cancel)? {
                let row = &mut deps[outer];
                if row.len() == row.capacity() {
                    let target = row
                        .capacity()
                        .checked_mul(2)
                        .ok_or(SCRATCH_EXCEEDED)?
                        .max(4);
                    row.try_reserve_exact(target - row.len())
                        .map_err(|_| "Not enough memory for path optimization")?;
                    if row.capacity() > target {
                        return Err(SCRATCH_EXCEEDED.into());
                    }
                }
                row.push(inner);
            }
        }
    }
    Ok(deps)
}
fn outline(run: &AtomicRun) -> Option<&[GridPoint]> {
    if let Some(p) = &run.containment_outline {
        return Some(p);
    }
    match &run.kind {
        AtomicRunKind::Line(line) if closed(&line.vertices) => Some(&line.vertices),
        _ => None,
    }
}

/// Release precedence on finalized contours, independent of optional route
/// optimization. Never cross an operator's layer/stage/pass boundary.
///
/// `designated` sources are pieces the operator marked as usable cut-outs: an
/// order that cannot be proven refuses the job. `holed` sources are ordinary
/// artwork with holes: inner cuts still go first wherever the processing order
/// allows it, and contact between contours is only reported by returning true.
pub(crate) fn enforce_cutout_precedence(
    input: &OptimizationInput,
    proposal: &mut OptimizationProposal,
    designated: &std::collections::HashSet<u64>,
    holed: &std::collections::HashSet<u64>,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let sources: std::collections::HashSet<u64> = designated.union(holed).copied().collect();
    let sources = &sources;
    if sources.is_empty() {
        return Ok(false);
    }
    if sources.iter().any(|source| {
        !input.runs.iter().any(|run| {
            run.source_id == *source
                && matches!(&run.kind, AtomicRunKind::Line(line) if closed(&line.vertices))
        })
    }) {
        return Err(
            "Every usable cut-out must have enabled powered Line cuts in the prepared scope".into(),
        );
    }
    let n = input.runs.len();
    let host_count = input
        .runs
        .iter()
        .filter(|r| sources.contains(&r.source_id))
        .count();
    let scratch = n
        .checked_mul(host_count)
        .and_then(|n| n.checked_mul(128))
        .and_then(|n2| n.checked_mul(512).and_then(|base| n2.checked_add(base)))
        .ok_or(SCRATCH_EXCEEDED)?;
    if scratch > input.limits.max_scratch_bytes {
        return Err(SCRATCH_EXCEEDED.into());
    }
    if input.runs.iter().any(|run| {
        sources.contains(&run.source_id)
            && !matches!(&run.kind, AtomicRunKind::Line(line) if closed(&line.vertices))
            && !matches!(
                &run.kind,
                AtomicRunKind::Atomic(AtomicClass::FillArea | AtomicClass::ImageRaster)
            )
    }) {
        return Err("The cut-out boundaries themselves require closed plain Line cuts without augmented cutting options".into());
    }
    let mut compared = 0;
    let indices: Vec<_> = (0..n).collect();
    let mut dependencies =
        collect_containment_dependencies(input, &indices, cancel, &mut compared, Some(sources))?;
    let boxes = input
        .runs
        .iter()
        .map(|r| outline(r).map(|p| bounds(p, cancel)).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    let mut contact = false;
    for (outer, run) in input.runs.iter().enumerate().filter(|(_, r)| {
        sources.contains(&r.source_id)
            && matches!(&r.kind, AtomicRunKind::Line(line) if closed(&line.vertices))
    }) {
        let a = outline(run).unwrap();
        let required = designated.contains(&run.source_id);
        for (inner, other) in input.runs.iter().enumerate() {
            if inner == outer {
                continue;
            }
            cancelled(cancel)?;
            if !matches!(&other.kind,AtomicRunKind::Line(line) if closed(&line.vertices)) {
                if !dependencies[outer].contains(&inner) {
                    dependencies[outer].push(inner);
                }
                continue;
            }
            let ab = boxes[outer].unwrap();
            let Some(bb) = boxes[inner] else {
                continue;
            };
            // Ordinary artwork needs one contact to report; stop looking after it.
            if (required || !contact)
                && bb[0] <= ab[2]
                && bb[1] <= ab[3]
                && bb[2] >= ab[0]
                && bb[3] >= ab[1]
            {
                let b = outline(other).unwrap();
                charge(
                    input,
                    &mut compared,
                    (a.len() as u64).saturating_mul(b.len() as u64),
                )?;
                if paths_touch(a, b, cancel)? {
                    if required {
                        return Err(CUTOUT_CONTOUR_CONTACT.into());
                    }
                    contact = true;
                }
            }
        }
    }
    let mut waiting = vec![0usize; n];
    let mut dependents = vec![Vec::new(); n];
    for (outer, row) in dependencies.iter_mut().enumerate() {
        if !sources.contains(&input.runs[outer].source_id)
            || !matches!(&input.runs[outer].kind, AtomicRunKind::Line(line) if closed(&line.vertices))
        {
            row.clear();
        }
        if !designated.contains(&input.runs[outer].source_id) {
            row.retain(|&inner| input.runs[inner].bucket <= input.runs[outer].bucket);
        }
        for &inner in row.iter() {
            if input.runs[inner].bucket > input.runs[outer].bucket {
                return Err(CUTOUT_RELEASE_ORDER.into());
            }
            dependents[inner].push(outer);
        }
        waiting[outer] = row.len();
    }
    let mut rank = vec![0; n];
    let mut records = vec![None; n];
    for (position, record) in proposal.ordered.iter().enumerate() {
        rank[record.input_index] = position;
        records[record.input_index] = Some(*record);
    }
    let mut ready = std::collections::BTreeSet::new();
    for (i, &count) in waiting.iter().enumerate() {
        if count == 0 {
            ready.insert((input.runs[i].bucket, rank[i], i));
        }
    }
    let mut ordered = Vec::with_capacity(n);
    while let Some((_, _, i)) = ready.pop_first() {
        cancelled(cancel)?;
        ordered.push(records[i].ok_or("Missing finalized cut-out run")?);
        for &outer in &dependents[i] {
            waiting[outer] -= 1;
            if waiting[outer] == 0 {
                ready.insert((input.runs[outer].bucket, rank[outer], outer));
            }
        }
    }
    if ordered.len() != n {
        return Err("Cut-out containment order is inconsistent".into());
    }
    let mut current = input.start;
    let mut distance = 0.0;
    for record in &ordered {
        let run = &input.runs[record.input_index];
        let (entry, exit) = match (&run.kind, record.orientation) {
            (AtomicRunKind::Line(line), RunOrientation::Rotated { vertex_index }) => {
                (line.vertices[vertex_index], line.vertices[vertex_index])
            }
            (_, RunOrientation::Reversed) => (run.route.exit, run.route.entry),
            _ => (run.route.entry, run.route.exit),
        };
        distance += grid_distance(current, entry);
        current = exit;
    }
    proposal.ordered = ordered;
    proposal.metrics.proposed_travel_mm = distance;
    Ok(contact)
}
fn paths_touch(a: &[GridPoint], b: &[GridPoint], cancel: &AtomicBool) -> Result<bool, String> {
    for (i, x) in a.windows(2).enumerate() {
        if i % 128 == 0 {
            cancelled(cancel)?
        }
        for (index, y) in b.windows(2).enumerate() {
            checkpoint(cancel, index)?;
            if segments_touch(x[0], x[1], y[0], y[1]) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
fn segments_touch(a: GridPoint, b: GridPoint, c: GridPoint, d: GridPoint) -> bool {
    let (a1, a2, b1, b2) = (
        cross(a, b, c),
        cross(a, b, d),
        cross(c, d, a),
        cross(c, d, b),
    );
    (a1 == 0 && on_segment(a, b, c))
        || (a2 == 0 && on_segment(a, b, d))
        || (b1 == 0 && on_segment(c, d, a))
        || (b2 == 0 && on_segment(c, d, b))
        || ((a1 > 0) != (a2 > 0) && (b1 > 0) != (b2 > 0))
}
fn cross(a: GridPoint, b: GridPoint, c: GridPoint) -> i64 {
    (i64::from(b[0]) - i64::from(a[0])) * (i64::from(c[1]) - i64::from(a[1]))
        - (i64::from(b[1]) - i64::from(a[1])) * (i64::from(c[0]) - i64::from(a[0]))
}
fn on_segment(a: GridPoint, b: GridPoint, p: GridPoint) -> bool {
    p[0] >= a[0].min(b[0])
        && p[0] <= a[0].max(b[0])
        && p[1] >= a[1].min(b[1])
        && p[1] <= a[1].max(b[1])
}
fn inside(p: GridPoint, polygon: &[GridPoint], cancel: &AtomicBool) -> Result<bool, String> {
    cancelled(cancel)?;
    let mut inside = false;
    for (index, edge) in polygon.windows(2).enumerate() {
        checkpoint(cancel, index)?;
        let (a, b) = (edge[0], edge[1]);
        if (a[1] > p[1]) != (b[1] > p[1]) && (cross(a, b, p) > 0) == (b[1] > a[1]) {
            inside = !inside
        }
    }
    Ok(inside)
}

fn corner(v: &[GridPoint], i: usize) -> bool {
    let (a, b, c) = (v[(i + v.len() - 1) % v.len()], v[i], v[(i + 1) % v.len()]);
    let (u, w) = (
        [i64::from(b[0] - a[0]), i64::from(b[1] - a[1])],
        [i64::from(c[0] - b[0]), i64::from(c[1] - b[1])],
    );
    let l =
        ((u[0] * u[0] + u[1] * u[1]) as f64).sqrt() * ((w[0] * w[0] + w[1] * w[1]) as f64).sqrt();
    l > 0.0 && (u[0] * w[0] + u[1] * w[1]) as f64 / l < (30_f64.to_radians()).cos()
}
fn backlash(current: GridPoint, v: &[GridPoint], i: usize) -> u8 {
    let (e, p) = (v[i], v[(i + v.len() - 1) % v.len()]);
    let incoming = [e[0] - current[0], e[1] - current[1]];
    let closing = [e[0] - p[0], e[1] - p[1]];
    u8::from(incoming[0].signum() != 0 && incoming[0].signum() != closing[0].signum())
        + u8::from(incoming[1].signum() != 0 && incoming[1].signum() != closing[1].signum())
}
fn heading_penalty(a: [i64; 2], b: [i64; 2]) -> f64 {
    let la = ((a[0] * a[0] + a[1] * a[1]) as f64).sqrt();
    let lb = ((b[0] * b[0] + b[1] * b[1]) as f64).sqrt();
    if la == 0.0 || lb == 0.0 {
        0.0
    } else {
        1.0 - (a[0] * b[0] + a[1] * b[1]) as f64 / (la * lb)
    }
}
fn vector(s: [GridPoint; 2]) -> [i64; 2] {
    [
        i64::from(s[1][0]) - i64::from(s[0][0]),
        i64::from(s[1][1]) - i64::from(s[0][1]),
    ]
}
fn bounds(p: &[GridPoint], cancel: &AtomicBool) -> Result<[i32; 4], String> {
    cancelled(cancel)?;
    let mut b = [p[0][0], p[0][1], p[0][0], p[0][1]];
    for (index, q) in p[1..].iter().enumerate() {
        checkpoint(cancel, index)?;
        b = [
            b[0].min(q[0]),
            b[1].min(q[1]),
            b[2].max(q[0]),
            b[3].max(q[1]),
        ]
    }
    Ok(b)
}
fn strict_bounds(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] < b[0] && a[1] < b[1] && a[2] > b[2] && a[3] > b[3]
}
fn closed(p: &[GridPoint]) -> bool {
    p.len() > 3 && p.first() == p.last()
}
fn charge(input: &OptimizationInput, total: &mut u64, n: u64) -> Result<(), String> {
    *total = total.saturating_add(n);
    if *total > input.limits.max_comparisons {
        Err("Path optimization comparison limit exceeded".into())
    } else {
        Ok(())
    }
}
fn checkpoint(cancel: &AtomicBool, index: usize) -> Result<(), String> {
    if index.is_multiple_of(1024) {
        cancelled(cancel)?;
    }
    Ok(())
}
fn cancelled(c: &AtomicBool) -> Result<(), String> {
    if c.load(Ordering::Relaxed) {
        Err("Path optimization cancelled".into())
    } else {
        Ok(())
    }
}
fn distance_squared(a: GridPoint, b: GridPoint) -> i64 {
    let (x, y) = (
        i64::from(a[0]) - i64::from(b[0]),
        i64::from(a[1]) - i64::from(b[1]),
    );
    x * x + y * y
}
fn grid_distance(a: GridPoint, b: GridPoint) -> f64 {
    (distance_squared(a, b) as f64).sqrt() / 1000.0
}
fn travel_original(
    start: GridPoint,
    runs: &[AtomicRun],
    cancel: &AtomicBool,
) -> Result<f64, String> {
    cancelled(cancel)?;
    let mut buckets = BTreeMap::<ExecutionBucket, Vec<&AtomicRun>>::new();
    for (index, run) in runs.iter().enumerate() {
        checkpoint(cancel, index)?;
        buckets.entry(run.bucket).or_default().push(run)
    }
    let (mut p, mut d) = (start, 0.0);
    for bucket in buckets.values() {
        for (index, run) in bucket.iter().enumerate() {
            checkpoint(cancel, index)?;
            d += grid_distance(p, run.route.entry);
            p = run.route.exit
        }
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn mandatory_cutout_order_survives_disabled_optimizer_and_rejects_late_buckets() {
        let bucket = ExecutionBucket::default();
        let mut input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                square(1, 0, 0, 100000, bucket),
                square(1, 20000, 20000, 60000, bucket),
                square(2, 40000, 40000, 10000, bucket),
            ],
            settings: OptimizationSettings {
                enabled: false,
                inner_first: false,
                ..Default::default()
            },
            limits: OptimizationLimits::default(),
        };
        // Helpers use stable_id also as source; make the two host contours
        // uniquely identified while retaining their common source owner.
        input.runs[1].stable_id = 3;
        let cancel = AtomicBool::new(false);
        let mut proposal = optimize(&input, &cancel).unwrap();
        enforce_cutout_precedence(
            &input,
            &mut proposal,
            &[1].into(),
            &Default::default(),
            &cancel,
        )
        .unwrap();
        assert_eq!(
            proposal
                .ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![2, 1, 0]
        );
        input.runs[2].bucket.layer_order = 1;
        let mut proposal = optimize(&input, &cancel).unwrap();
        assert_eq!(
            enforce_cutout_precedence(
                &input,
                &mut proposal,
                &[1].into(),
                &Default::default(),
                &cancel
            )
            .unwrap_err(),
            CUTOUT_RELEASE_ORDER
        );
        input.runs[2].bucket.layer_order = 0;
        let mut proposal = optimize(&input, &cancel).unwrap();
        let stopped = AtomicBool::new(true);
        assert!(enforce_cutout_precedence(
            &input,
            &mut proposal,
            &[1].into(),
            &Default::default(),
            &stopped
        )
        .is_err());
        let mut proposal = optimize(&input, &cancel).unwrap();
        assert!(enforce_cutout_precedence(
            &input,
            &mut proposal,
            &[999].into(),
            &Default::default(),
            &cancel
        )
        .is_err());
        input.runs[2] = square(2, 20000, 40000, 10000, bucket);
        let mut proposal = optimize(&input, &cancel).unwrap();
        assert_eq!(
            enforce_cutout_precedence(
                &input,
                &mut proposal,
                &[1].into(),
                &Default::default(),
                &cancel
            )
            .unwrap_err(),
            CUTOUT_CONTOUR_CONTACT
        );
    }

    #[test]
    fn artwork_with_holes_keeps_inner_cuts_first_but_never_refuses_a_contact_or_late_stage() {
        let bucket = ExecutionBucket::default();
        let mut input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                square(1, 0, 0, 100000, bucket),
                square(2, 40000, 40000, 10000, bucket),
            ],
            settings: OptimizationSettings {
                enabled: false,
                inner_first: false,
                ..Default::default()
            },
            limits: OptimizationLimits::default(),
        };
        let cancel = AtomicBool::new(false);
        let run = |input: &OptimizationInput| {
            let mut proposal = optimize(input, &cancel).unwrap();
            let contact = enforce_cutout_precedence(
                input,
                &mut proposal,
                &Default::default(),
                &[1].into(),
                &cancel,
            )
            .unwrap();
            let order: Vec<_> = proposal.ordered.iter().map(|r| r.input_index).collect();
            (contact, order)
        };
        assert_eq!(run(&input), (false, vec![1, 0]));
        // A later operator stage keeps its place instead of refusing the job.
        input.runs[1].bucket.layer_order = 1;
        assert_eq!(run(&input), (false, vec![0, 1]));
        // Crossing contours are all cut and only reported.
        input.runs[1] = square(2, 95000, 40000, 10000, bucket);
        assert_eq!(run(&input), (true, vec![0, 1]));
    }

    #[test]
    fn mandatory_cutout_order_keeps_opaque_engraving_before_release() {
        let bucket = ExecutionBucket::default();
        let mut outer = square(1, 0, 0, 100000, bucket);
        outer.source_id = 1;
        let mut marking = square(2, 20000, 20000, 10000, bucket);
        marking.kind = AtomicRunKind::Atomic(AtomicClass::ImageRaster);
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![outer, marking],
            settings: OptimizationSettings::default(),
            limits: OptimizationLimits::default(),
        };
        let cancel = AtomicBool::new(false);
        let mut result = optimize(&input, &cancel).unwrap();
        enforce_cutout_precedence(
            &input,
            &mut result,
            &[1].into(),
            &Default::default(),
            &cancel,
        )
        .unwrap();
        assert_eq!(
            result
                .ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![1, 0]
        );
        let mut late = input.clone();
        late.runs[1].bucket.layer_order = 1;
        let mut result = optimize(&late, &cancel).unwrap();
        assert!(enforce_cutout_precedence(
            &late,
            &mut result,
            &[1].into(),
            &Default::default(),
            &cancel
        )
        .is_err());
    }
    fn square(id: u64, x: i32, y: i32, size: i32, bucket: ExecutionBucket) -> AtomicRun {
        let p = Arc::new(vec![
            [x, y],
            [x + size, y],
            [x + size, y + size],
            [x, y + size],
            [x, y],
        ]);
        AtomicRun {
            stable_id: id,
            source_id: id,
            group_id: None,
            priority: 0,
            bucket,
            kind: AtomicRunKind::Line(LineRun {
                vertices: Arc::clone(&p),
                allow_start_rotation: true,
                allow_reverse: false,
            }),
            route: AtomicRoute {
                entry: p[0],
                exit: p[0],
                first_segment: [p[0], p[1]],
                last_segment: [p[3], p[4]],
                bounds: [x, y, x + size, y + size],
            },
            containment_outline: None,
        }
    }
    fn atomic(id: u64, class: AtomicClass, entry: GridPoint, exit: GridPoint) -> AtomicRun {
        AtomicRun {
            stable_id: id,
            source_id: id,
            group_id: None,
            priority: 0,
            bucket: ExecutionBucket::default(),
            kind: AtomicRunKind::Atomic(class),
            route: AtomicRoute {
                entry,
                exit,
                first_segment: [entry, exit],
                last_segment: [entry, exit],
                bounds: [
                    entry[0].min(exit[0]),
                    entry[1].min(exit[1]),
                    entry[0].max(exit[0]),
                    entry[1].max(exit[1]),
                ],
            },
            containment_outline: None,
        }
    }
    fn enabled() -> OptimizationSettings {
        OptimizationSettings {
            enabled: true,
            ..OptimizationSettings::default()
        }
    }

    #[test]
    fn shared_cut_policy_is_explicit_and_old_profiles_default_to_disabled() {
        let old =
            OptimizationProfile::decode(r#"{"version":1,"settings":{"enabled":true}}"#).unwrap();
        assert!(!old.settings.remove_shared_cuts);
        let mut changed = old;
        changed.settings.remove_shared_cuts = true;
        assert_eq!(
            OptimizationProfile::decode(&changed.encode().unwrap()).unwrap(),
            changed
        );
    }

    #[test]
    fn disabled_keeps_exact_order() {
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                atomic(1, AtomicClass::FillArea, [10_000, 0], [11_000, 0]),
                atomic(2, AtomicClass::ImageRaster, [1_000, 0], [2_000, 0]),
            ],
            settings: OptimizationSettings::default(),
            limits: OptimizationLimits::default(),
        };
        let out = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            out.ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert!(out
            .ordered
            .iter()
            .all(|r| r.orientation == RunOrientation::Canonical));
    }
    #[test]
    fn inner_first_precedes_nearest_without_reversing_winding() {
        let bucket = ExecutionBucket::default();
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                square(1, 0, 0, 100_000, bucket),
                square(2, 20_000, 20_000, 10_000, bucket),
            ],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let out = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            out.ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![1, 0]
        );
        assert!(out
            .ordered
            .iter()
            .all(|r| !matches!(r.orientation, RunOrientation::Reversed)));
    }
    #[test]
    fn touching_contours_do_not_create_containment() {
        let bucket = ExecutionBucket::default();
        let input = OptimizationInput {
            start: [100_000, 0],
            runs: vec![
                square(1, 0, 0, 100_000, bucket),
                square(2, 0, 20_000, 10_000, bucket),
            ],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        assert_eq!(
            optimize(&input, &AtomicBool::new(false)).unwrap().ordered[0].input_index,
            0
        );
    }
    #[test]
    fn buckets_never_interleave_and_atomic_runs_stay_canonical() {
        let mut late = atomic(3, AtomicClass::ImageRaster, [1_000, 0], [0, 0]);
        late.bucket.layer_order = 1;
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                atomic(1, AtomicClass::FillArea, [50_000, 0], [60_000, 0]),
                late,
                atomic(2, AtomicClass::Compound, [10_000, 0], [20_000, 0]),
            ],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let out = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            out.ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![2, 0, 1]
        );
        assert!(out
            .ordered
            .iter()
            .all(|r| r.orientation == RunOrientation::Canonical));
    }
    #[test]
    fn open_line_may_reverse_but_source_arc_is_retained() {
        let p = Arc::new(vec![[100_000, 0], [50_000, 0], [1_000, 0]]);
        let run = AtomicRun {
            stable_id: 1,
            source_id: 1,
            group_id: None,
            priority: 0,
            bucket: ExecutionBucket::default(),
            kind: AtomicRunKind::Line(LineRun {
                vertices: Arc::clone(&p),
                allow_start_rotation: false,
                allow_reverse: true,
            }),
            route: AtomicRoute {
                entry: p[0],
                exit: p[2],
                first_segment: [p[0], p[1]],
                last_segment: [p[1], p[2]],
                bounds: [1_000, 0, 100_000, 0],
            },
            containment_outline: None,
        };
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![run],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let out = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.ordered[0].orientation, RunOrientation::Reversed);
        let AtomicRunKind::Line(line) = &input.runs[0].kind else {
            panic!()
        };
        assert!(Arc::ptr_eq(&p, &line.vertices));
    }
    #[test]
    fn atomic_route_bounds_cannot_bypass_coordinate_admission_273() {
        for coordinate in [i32::MIN, i32::MAX, -MAX_COORDINATE - 1, MAX_COORDINATE + 1] {
            for position in 0..4 {
                let mut run = atomic(1, AtomicClass::Compound, [0, 0], [1_000, 0]);
                run.route.bounds[position] = coordinate;
                let input = OptimizationInput {
                    start: [0, 0],
                    runs: vec![run],
                    settings: enabled(),
                    limits: OptimizationLimits::default(),
                };
                assert_eq!(
                    optimize(&input, &AtomicBool::new(false)).unwrap_err(),
                    "Path optimization coordinate is out of range"
                );
                assert_eq!(input.runs[0].route.bounds[position], coordinate);
            }
        }
    }

    #[test]
    fn inner_scan_cancellation_and_uncancelled_equivalence_273() {
        let cancel = AtomicBool::new(false);
        let run = square(1, 10_000, 20_000, 5_000, ExecutionBucket::default());
        let AtomicRunKind::Line(line) = &run.kind else {
            panic!()
        };
        let points = line.vertices.as_slice();
        assert!(line_ok(line, &cancel).is_ok());
        assert!(closed_ok(points, &cancel).is_ok());
        assert_eq!(bounds(points, &cancel).unwrap(), run.route.bounds);
        assert!(inside([11_000, 21_000], points, &cancel).unwrap());
        assert!(!inside([0, 0], points, &cancel).unwrap());
        for corners in [false, true] {
            for hide_backlash in [false, true] {
                for current in [[0, 0], [50_000, 50_000], [12_500, 22_500]] {
                    let settings = OptimizationSettings {
                        best_start: true,
                        corners,
                        hide_backlash,
                        ..enabled()
                    };
                    let v = &points[..points.len() - 1];
                    let expected = (0..v.len())
                        .min_by_key(|index| {
                            (
                                if hide_backlash {
                                    backlash(current, v, *index)
                                } else {
                                    0
                                },
                                distance_squared(current, v[*index]),
                                *index,
                            )
                        })
                        .unwrap();
                    let result = orient(&run, current, &settings, &cancel).unwrap();
                    assert_eq!(
                        result.orientation,
                        RunOrientation::Rotated {
                            vertex_index: expected
                        }
                    );
                    assert_eq!(result.route.entry, v[expected]);
                    assert_eq!(result.route.bounds, run.route.bounds);
                }
            }
        }
        let travel = travel_original([0, 0], std::slice::from_ref(&run), &cancel).unwrap();
        assert_eq!(travel, grid_distance([0, 0], run.route.entry));
        cancel.store(true, Ordering::Release);
        let error = "Path optimization cancelled";
        assert_eq!(line_ok(line, &cancel).unwrap_err(), error);
        assert_eq!(closed_ok(points, &cancel).unwrap_err(), error);
        assert_eq!(bounds(points, &cancel).unwrap_err(), error);
        assert_eq!(
            inside([11_000, 21_000], points, &cancel).unwrap_err(),
            error
        );
        assert_eq!(paths_touch(points, points, &cancel).unwrap_err(), error);
        assert!(orient(&run, [0, 0], &enabled(), &cancel).is_err());
        assert_eq!(travel_original([0, 0], &[], &cancel).unwrap_err(), error);
        assert!(checkpoint(&cancel, 1023).is_ok());
        assert_eq!(checkpoint(&cancel, 1024).unwrap_err(), error);
        for enabled in [false, true] {
            let input = OptimizationInput {
                start: [0, 0],
                runs: vec![],
                settings: OptimizationSettings {
                    enabled,
                    ..OptimizationSettings::default()
                },
                limits: OptimizationLimits::default(),
            };
            assert_eq!(optimize(&input, &cancel).unwrap_err(), error);
        }
        assert_eq!(
            points,
            &[
                [10_000, 20_000],
                [15_000, 20_000],
                [15_000, 25_000],
                [10_000, 25_000],
                [10_000, 20_000]
            ]
        );
    }

    #[test]
    fn owned_scratch_allowance_refuses_atomically_and_exact_boundary_keeps_result_285() {
        let cancel = AtomicBool::new(false);
        let mut input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                square(1, 0, 0, 10000, ExecutionBucket::default()),
                square(2, 1000, 1000, 1000, ExecutionBucket::default()),
            ],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let exact_source = format!("{:?}", input.runs);
        let expected = optimize(&input, &cancel).unwrap();
        let demand = scratch_bound(&input, &cancel).unwrap();
        input.limits.max_scratch_bytes = demand - 1;
        assert_eq!(optimize(&input, &cancel).unwrap_err(), SCRATCH_EXCEEDED);
        assert_eq!(format!("{:?}", input.runs), exact_source);
        input.limits.max_scratch_bytes = demand;
        assert_eq!(optimize(&input, &cancel).unwrap(), expected);
        cancel.store(true, Ordering::Release);
        input.limits.max_scratch_bytes = 0;
        assert_eq!(
            optimize(&input, &cancel).unwrap_err(),
            "Path optimization cancelled"
        );
        assert!(reserved::<u64>(usize::MAX).is_err());
    }

    #[test]
    fn scratch_bound_covers_dense_row_capacity_and_default_maximum_285() {
        let cancel = AtomicBool::new(false);
        let input = OptimizationInput {
            start: [0, 0],
            runs: (0..129)
                .map(|index| {
                    square(
                        index + 1,
                        index as i32,
                        index as i32,
                        10000 - 2 * index as i32,
                        ExecutionBucket::default(),
                    )
                })
                .collect(),
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let mut compared = 0;
        let indices: Vec<_> = (0..input.runs.len()).collect();
        let rows = containment_dependencies(&input, &indices, &cancel, &mut compared).unwrap();
        let materialized = rows.capacity() * std::mem::size_of::<Vec<usize>>()
            + rows
                .iter()
                .map(|row| row.capacity() * std::mem::size_of::<usize>())
                .sum::<usize>();
        assert!(materialized <= scratch_bound(&input, &cancel).unwrap());
        for row in rows {
            assert_eq!(
                row.len(),
                row.iter().copied().collect::<BTreeSet<_>>().len()
            );
        }
        let template = square(1, 0, 0, 10000, ExecutionBucket::default());
        let maximum = OptimizationInput {
            start: [0, 0],
            runs: (0..100000)
                .map(|index| {
                    let mut run = template.clone();
                    run.stable_id = index + 1;
                    run.source_id = index + 1;
                    run
                })
                .collect(),
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        assert!(scratch_bound(&maximum, &cancel).unwrap() <= maximum.limits.max_scratch_bytes);
    }

    #[test]
    fn streamed_start_choice_keeps_corner_filter_and_smooth_fallback_283() {
        let cancel = AtomicBool::new(false);
        let mixed = vec![
            [0, 0],
            [5000, 0],
            [10000, 0],
            [10000, 10000],
            [0, 10000],
            [0, 0],
        ];
        let mut smooth: Vec<_> = (0..40)
            .map(|i| {
                let angle = f64::from(i) * std::f64::consts::TAU / 40.;
                [
                    (angle.cos() * 10000.).round() as i32,
                    (angle.sin() * 10000.).round() as i32,
                ]
            })
            .collect();
        smooth.push(smooth[0]);
        for points in [mixed, smooth] {
            let mut run = square(1, 0, 0, 10000, ExecutionBucket::default());
            run.kind = AtomicRunKind::Line(LineRun {
                vertices: Arc::new(points.clone()),
                allow_start_rotation: true,
                allow_reverse: false,
            });
            run.route.bounds = bounds(&points, &cancel).unwrap();
            let vertices = &points[..points.len() - 1];
            for corners in [false, true] {
                for hide_backlash in [false, true] {
                    for current in [[5000, -1], [10000, 0], [-20000, 4000]] {
                        let settings = OptimizationSettings {
                            best_start: true,
                            corners,
                            hide_backlash,
                            ..enabled()
                        };
                        let mut candidates: Vec<_> = (0..vertices.len()).collect();
                        if corners {
                            let preferred: Vec<_> = candidates
                                .iter()
                                .copied()
                                .filter(|index| corner(vertices, *index))
                                .collect();
                            if !preferred.is_empty() {
                                candidates = preferred;
                            }
                        }
                        let expected = candidates
                            .into_iter()
                            .min_by_key(|index| {
                                (
                                    if hide_backlash {
                                        backlash(current, vertices, *index)
                                    } else {
                                        0
                                    },
                                    distance_squared(current, vertices[*index]),
                                    *index,
                                )
                            })
                            .unwrap();
                        let result = orient(&run, current, &settings, &cancel).unwrap();
                        assert_eq!(
                            result.orientation,
                            RunOrientation::Rotated {
                                vertex_index: expected
                            }
                        );
                        assert_eq!(result.route.entry, vertices[expected]);
                        assert_eq!(result.route.exit, vertices[expected]);
                    }
                }
            }
        }
    }

    #[test]
    fn indexed_containment_matches_full_pair_scan_at_strict_boundaries_284() {
        let cancel = AtomicBool::new(false);
        let mut runs: Vec<_> = (0..29)
            .map(|i| {
                square(
                    i + 1,
                    ((i * 17 % 29) as i32) * 100,
                    ((i * 11 % 29) as i32) * 100,
                    ((i % 7 + 1) as i32) * 1000,
                    ExecutionBucket::default(),
                )
            })
            .collect();
        runs.push(square(40, 0, 0, 1000, ExecutionBucket::default()));
        runs.push(square(41, 0, 0, 500, ExecutionBucket::default()));
        runs.push(square(42, 1000, 0, 1000, ExecutionBucket::default()));
        let mut degenerate = atomic(43, AtomicClass::Compound, [0, 0], [1, 1]);
        degenerate.containment_outline = Some(Arc::new(vec![[0, 0], [0, 10], [0, 20], [0, 0]]));
        runs.push(degenerate);
        let input = OptimizationInput {
            start: [0, 0],
            runs,
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let indices: Vec<_> = (0..input.runs.len()).rev().collect();
        let mut expected = vec![BTreeSet::new(); input.runs.len()];
        let mut expected_compared = 0;
        // Independent retained all-pairs selection; no sorted range assumptions.
        for &outer in &indices {
            let Some(a) = outline(&input.runs[outer]) else {
                continue;
            };
            for &inner in &indices {
                let Some(b) = outline(&input.runs[inner]) else {
                    continue;
                };
                if inner == outer
                    || !strict_bounds(bounds(a, &cancel).unwrap(), bounds(b, &cancel).unwrap())
                {
                    continue;
                }
                expected_compared += (a.len() * b.len()) as u64;
                if !paths_touch(a, b, &cancel).unwrap() && inside(b[0], a, &cancel).unwrap() {
                    expected[outer].insert(inner);
                }
            }
        }
        let mut compared = 0;
        assert_eq!(
            containment_dependencies(&input, &indices, &cancel, &mut compared)
                .unwrap()
                .into_iter()
                .map(|row| row.into_iter().collect::<BTreeSet<_>>())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(compared, expected_compared);
        cancel.store(true, Ordering::Release);
        assert!(containment_dependencies(&input, &indices, &cancel, &mut 0).is_err());
    }

    #[test]
    fn cached_containment_uses_outline_not_machining_route_bounds_283() {
        let cancel = AtomicBool::new(false);
        let frame = square(9, 10000, 10000, 10000, ExecutionBucket::default());
        let mut outer = atomic(1, AtomicClass::Compound, [0, 0], [10, 0]);
        let AtomicRunKind::Line(line) = frame.kind else {
            panic!()
        };
        outer.containment_outline = Some(line.vertices);
        let inner = square(2, 12000, 12000, 1000, ExecutionBucket::default());
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![outer, inner],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let result = optimize(&input, &cancel).unwrap();
        assert_eq!(
            result
                .ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![1, 0]
        );
        assert_eq!(result.metrics.compared_candidates, 27);
    }

    #[test]
    fn extreme_coordinate_admission_never_panics_and_keeps_exact_limits_272() {
        let cases = [
            (i32::MIN, false),
            (i32::MAX, false),
            (-MAX_COORDINATE - 1, false),
            (MAX_COORDINATE + 1, false),
            (-MAX_COORDINATE, true),
            (MAX_COORDINATE, true),
            (-MAX_COORDINATE + 1, true),
            (MAX_COORDINATE - 1, true),
            (-1, true),
            (0, true),
        ];
        for (value, valid) in cases {
            for axis in 0..2 {
                let mut point = [0, 0];
                point[axis] = value;
                assert_eq!(point_ok(point).is_ok(), valid, "{point:?}");
                let input = OptimizationInput {
                    start: point,
                    runs: vec![atomic(1, AtomicClass::Compound, [0, 0], [1_000, 0])],
                    settings: enabled(),
                    limits: OptimizationLimits::default(),
                };
                let result = optimize(&input, &AtomicBool::new(false));
                assert_eq!(result.is_ok(), valid, "{point:?}");
                if let Err(error) = result {
                    assert_eq!(error, "Path optimization coordinate is out of range");
                }
                assert_eq!(input.start, point);
                assert_eq!(input.runs.len(), 1);
            }
        }
    }

    #[test]
    fn quality883_comparison_limit_is_inclusive_and_never_returns_a_partial_order() {
        let cancel = AtomicBool::new(false);
        // Three independent atomic runs require 3 + 2 + 1 candidate comparisons.
        let mut input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                atomic(1, AtomicClass::Compound, [5_000, 0], [6_000, 0]),
                atomic(2, AtomicClass::Compound, [1_000, 0], [2_000, 0]),
                atomic(3, AtomicClass::Compound, [3_000, 0], [4_000, 0]),
            ],
            settings: enabled(),
            limits: OptimizationLimits {
                max_comparisons: 6,
                ..OptimizationLimits::default()
            },
        };
        let complete = optimize(&input, &cancel).unwrap();
        assert_eq!(complete.metrics.compared_candidates, 6);
        assert_eq!(complete.ordered.len(), 3);
        input.limits.max_comparisons = 5;
        assert_eq!(
            optimize(&input, &cancel).unwrap_err(),
            "Path optimization comparison limit exceeded"
        );
        input.limits.max_comparisons = 6;
        assert_eq!(optimize(&input, &cancel).unwrap(), complete);
    }

    #[test]
    fn cancel_and_budget_fail_closed() {
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![atomic(1, AtomicClass::Compound, [0, 0], [1_000, 0])],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        assert_eq!(
            optimize(&input, &AtomicBool::new(true)).unwrap_err(),
            "Path optimization cancelled"
        );
        let mut limited = input;
        limited.limits.max_runs = 0;
        assert!(optimize(&limited, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn deterministic_ties_retain_original_order() {
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![
                atomic(9, AtomicClass::Compound, [10_000, 0], [11_000, 0]),
                atomic(3, AtomicClass::Compound, [-10_000, 0], [-11_000, 0]),
            ],
            settings: enabled(),
            limits: OptimizationLimits::default(),
        };
        let a = optimize(&input, &AtomicBool::new(false)).unwrap();
        let b = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.ordered[0].input_index, 0);
    }
    #[test]
    fn priority_precedes_distance_and_group_continuity_follows() {
        let mut first = atomic(1, AtomicClass::Compound, [1_000, 0], [2_000, 0]);
        first.group_id = Some(8);
        let mut same_group = atomic(2, AtomicClass::Compound, [90_000, 0], [91_000, 0]);
        same_group.group_id = Some(7);
        let mut priority = atomic(3, AtomicClass::Compound, [50_000, 0], [51_000, 0]);
        priority.priority = 20;
        priority.group_id = Some(7);
        let settings = OptimizationSettings {
            enabled: true,
            by_priority: true,
            by_group: true,
            ..OptimizationSettings::default()
        };
        let input = OptimizationInput {
            start: [0, 0],
            runs: vec![first, same_group, priority],
            settings,
            limits: OptimizationLimits::default(),
        };
        let out = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            out.ordered
                .iter()
                .map(|r| r.input_index)
                .collect::<Vec<_>>(),
            vec![2, 1, 0]
        );
    }
    #[test]
    fn closed_start_is_an_existing_vertex_only() {
        let mut settings = enabled();
        settings.best_start = true;
        let input = OptimizationInput {
            start: [101_000, 99_000],
            runs: vec![square(1, 0, 0, 100_000, ExecutionBucket::default())],
            settings,
            limits: OptimizationLimits::default(),
        };
        let out = optimize(&input, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            out.ordered[0].orientation,
            RunOrientation::Rotated { vertex_index: 2 }
        );
    }
    #[test]
    fn profile_is_strict_and_round_trips() {
        let profile = OptimizationProfile::new(enabled()).unwrap();
        let raw = profile.encode().unwrap();
        assert_eq!(OptimizationProfile::decode(&raw).unwrap(), profile);
        assert!(
            OptimizationProfile::decode(r#"{"version":1,"settings":{},"future":true}"#).is_err()
        );
    }
}

#[cfg(test)]
mod tolerance_profile_tests {
    use super::*;
    #[test]
    fn missing_existing_tolerance_is_exact_while_new_settings_use_25_um() {
        let old: OptimizationSettings =
            serde_json::from_str(r#"{"remove_shared_cuts":true}"#).unwrap();
        assert_eq!(old.shared_cut_tolerance_um, 0);
        let new = OptimizationSettings::default();
        assert_eq!(new.shared_cut_tolerance_um, 25);
        let restored: OptimizationSettings =
            serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        assert_eq!(restored, new);
        assert!(OptimizationSettings {
            shared_cut_tolerance_um: 1001,
            ..new
        }
        .validate()
        .is_err());
    }
}
