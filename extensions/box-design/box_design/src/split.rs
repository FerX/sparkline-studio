//! Pure, bounded planning and application of stock-panel seams.
//!
//! Review and manufacturing call the same planner. Manual plans are bound to a
//! signature of the unsplit source panel so stale coordinates are never applied.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    assembly,
    cancel::CancellationToken,
    error::BoxError,
    geometry::{self, bounds, polygon_area, rectangle},
    types::*,
};

const MAX_SEAMS_PER_PANEL: usize = 128;
const MAX_CHILDREN_PER_PANEL: usize = 256;
const MAX_PLANNER_STEPS: usize = 32_768;
const EPS: f64 = 1e-8;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProtectedZoneKind {
    Opening,
    DividerContact,
    Handle,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProtectedZone {
    pub id: String,
    pub kind: ProtectedZoneKind,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlannedSeam {
    pub id: String,
    pub axis: Axis,
    pub position: f64,
    pub low: f64,
    pub high: f64,
    pub group_index: usize,
    pub method: SeamMethod,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SplitPanelPlan {
    pub source_signature: String,
    pub axis: SplitAxis,
    pub primary_positions: Vec<f64>,
    pub secondary_groups: Vec<SecondarySeamGroup>,
    pub method: SeamMethod,
}

impl SplitPanelPlan {
    pub fn as_override(&self) -> PanelSplitOverride {
        PanelSplitOverride {
            source_signature: self.source_signature.clone(),
            axis: self.axis,
            primary_positions: self.primary_positions.clone(),
            secondary_groups: self.secondary_groups.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SplitPanelReview {
    pub panel_id: String,
    pub source_panel: Panel,
    pub source_signature: String,
    pub source_bounds: Bounds,
    pub protected_zones: Vec<ProtectedZone>,
    pub active_plan: Option<SplitPanelPlan>,
    pub suggested_plan: Option<SplitPanelPlan>,
    pub seams: Vec<PlannedSeam>,
    pub child_bounds: Vec<Bounds>,
    pub diagnostics: Vec<Diagnostic>,
    pub valid: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SplitReview {
    pub panels: Vec<SplitPanelReview>,
}

#[derive(Default)]
struct Budget {
    steps: usize,
}

impl Budget {
    fn step(&mut self, cancel: &CancellationToken) -> Result<(), BoxError> {
        if cancel.is_cancelled() {
            return Err(BoxError::Cancelled);
        }
        self.steps += 1;
        if self.steps > MAX_PLANNER_STEPS {
            return Err(BoxError::ResourceLimit {
                message: "split planner operation budget exceeded".into(),
            });
        }
        Ok(())
    }
}

pub fn panel_source_signature(panel: &Panel, thickness: f64) -> Result<String, BoxError> {
    #[derive(Serialize)]
    struct SignedPanel<'a> {
        role: &'a PanelRole,
        outer: &'a Contour,
        holes: &'a [Contour],
        protected_marks: Vec<&'a SemanticMark>,
        thickness: f64,
    }
    let protected_marks = panel
        .marks
        .iter()
        .filter(|mark| {
            matches!(
                mark,
                SemanticMark::DividerSlot { .. } | SemanticMark::HandleSlot { .. }
            )
        })
        .collect();
    let bytes = serde_json::to_vec(&SignedPanel {
        role: &panel.role,
        outer: &panel.outer,
        holes: &panel.holes,
        protected_marks,
        thickness,
    })
    .map_err(|error| BoxError::InvalidRequest {
        message: format!("cannot sign split source panel: {error}"),
    })?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

pub fn review_panels(
    panels: &[Panel],
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
) -> Result<SplitReview, BoxError> {
    let mut budget = Budget::default();
    let mut reviews = Vec::with_capacity(panels.len());
    for panel in panels {
        budget.step(cancel)?;
        reviews.push(review_panel(panel, policy, thickness, cancel, &mut budget)?);
    }
    Ok(SplitReview { panels: reviews })
}

fn review_panel(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
    budget: &mut Budget,
) -> Result<SplitPanelReview, BoxError> {
    budget.step(cancel)?;
    let signature = panel_source_signature(panel, thickness)?;
    let mut diagnostics = Vec::new();
    let protected_zones = protected_zones(panel);
    let method = panel_method(panel, policy, &signature, &mut diagnostics);
    let suggested =
        match suggested_plan(panel, policy, thickness, &signature, method, cancel, budget) {
            Ok(plan) => plan,
            Err(BoxError::Cancelled) => return Err(BoxError::Cancelled),
            Err(error @ BoxError::ResourceLimit { .. }) => return Err(error),
            Err(error) => {
                if !policy.panel_overrides.contains_key(&panel.id) {
                    diagnostics.push(Diagnostic {
                        code: "split_suggestion_unresolved".into(),
                        message: error.to_string(),
                        panel_id: Some(panel.id.clone()),
                    });
                }
                None
            }
        };

    let active = match policy.panel_overrides.get(&panel.id) {
        Some(override_) if override_.source_signature != signature => {
            diagnostics.push(Diagnostic {
                code: "split_stale_source".into(),
                message: "The saved seam plan belongs to different source geometry; recalculate or suggest a new plan.".into(),
                panel_id: Some(panel.id.clone()),
            });
            None
        }
        Some(override_) => Some(SplitPanelPlan {
            source_signature: signature.clone(),
            axis: override_.axis,
            primary_positions: override_.primary_positions.clone(),
            secondary_groups: override_.secondary_groups.clone(),
            method,
        }),
        None => suggested.clone(),
    };

    let mut seams = Vec::new();
    let mut child_bounds = Vec::new();
    if diagnostics.is_empty() {
        if let Some(plan) = &active {
            match validate_plan(panel, plan, policy, thickness, cancel, budget) {
                Ok((candidate_seams, candidates)) => {
                    seams = candidate_seams;
                    child_bounds = candidates;
                }
                Err(error) => {
                    if let Ok(candidate_seams) = describe_plan_seams(panel, plan) {
                        seams = candidate_seams;
                    }
                    diagnostics.push(Diagnostic {
                        code: "split_invalid_plan".into(),
                        message: error.to_string(),
                        panel_id: Some(panel.id.clone()),
                    })
                }
            }
        }
    }
    Ok(SplitPanelReview {
        panel_id: panel.id.clone(),
        source_panel: panel.clone(),
        source_signature: signature,
        source_bounds: panel.bounds.clone(),
        protected_zones,
        active_plan: active,
        suggested_plan: suggested,
        seams,
        child_bounds,
        valid: diagnostics.is_empty(),
        diagnostics,
    })
}

fn panel_method(
    panel: &Panel,
    policy: &SplitPolicy,
    signature: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> SeamMethod {
    match policy.panel_methods.get(&panel.id) {
        Some(override_) if override_.source_signature == signature => override_.method,
        Some(_) => {
            diagnostics.push(Diagnostic {
                code: "split_stale_method".into(),
                message: "The saved panel joint method belongs to different source geometry."
                    .into(),
                panel_id: Some(panel.id.clone()),
            });
            policy.method
        }
        None => policy.method,
    }
}

fn suggested_plan(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    signature: &str,
    method: SeamMethod,
    cancel: &CancellationToken,
    budget: &mut Budget,
) -> Result<Option<SplitPanelPlan>, BoxError> {
    let b = &panel.bounds;
    let width = b.max_x - b.min_x;
    let height = b.max_y - b.min_y;
    let (usable_width, usable_height) = oriented_stock(width, height, policy);
    let nx = (width / usable_width).ceil().max(1.0) as usize;
    let ny = (height / usable_height).ceil().max(1.0) as usize;
    if nx == 1 && ny == 1 {
        return Ok(None);
    }
    if nx.saturating_mul(ny) > MAX_CHILDREN_PER_PANEL {
        return Err(BoxError::ResourceLimit {
            message: format!("{} requires too many split pieces", panel.id),
        });
    }
    let margin = minimum_edge_margin(method, policy.depth, thickness);
    let spacing = 2.0 * policy.depth + 2.5 * thickness;
    let zones = protected_zones(panel);
    let guard = policy.depth + 0.25 * thickness;
    let xs = safe_positions(
        panel,
        SafePositionRequest {
            axis: Axis::X,
            pieces: nx,
            min: b.min_x,
            max: b.max_x,
            low: b.min_y,
            high: b.max_y,
            margin,
            spacing,
            guard,
            zones: &zones,
        },
        cancel,
        budget,
    )?;
    let (axis, primary_positions, secondary_groups) = match (nx > 1, ny > 1) {
        (true, true) => {
            let x_edges = band_edges(b.min_x, b.max_x, &xs);
            let secondary = (0..nx)
                .map(|band_index| {
                    Ok(SecondarySeamGroup {
                        band_index,
                        positions: safe_positions(
                            panel,
                            SafePositionRequest {
                                axis: Axis::Y,
                                pieces: ny,
                                min: b.min_y,
                                max: b.max_y,
                                low: x_edges[band_index],
                                high: x_edges[band_index + 1],
                                margin,
                                spacing,
                                guard,
                                zones: &zones,
                            },
                            cancel,
                            budget,
                        )?,
                    })
                })
                .collect::<Result<Vec<_>, BoxError>>()?;
            (SplitAxis::Xy, xs, secondary)
        }
        (true, false) => (SplitAxis::X, xs, vec![]),
        (false, true) => (
            SplitAxis::Y,
            safe_positions(
                panel,
                SafePositionRequest {
                    axis: Axis::Y,
                    pieces: ny,
                    min: b.min_y,
                    max: b.max_y,
                    low: b.min_x,
                    high: b.max_x,
                    margin,
                    spacing,
                    guard,
                    zones: &zones,
                },
                cancel,
                budget,
            )?,
            vec![],
        ),
        (false, false) => unreachable!(),
    };
    Ok(Some(SplitPanelPlan {
        source_signature: signature.into(),
        axis,
        primary_positions,
        secondary_groups,
        method,
    }))
}

struct SafePositionRequest<'a> {
    axis: Axis,
    pieces: usize,
    min: f64,
    max: f64,
    low: f64,
    high: f64,
    margin: f64,
    spacing: f64,
    guard: f64,
    zones: &'a [ProtectedZone],
}

fn safe_positions(
    panel: &Panel,
    request: SafePositionRequest<'_>,
    cancel: &CancellationToken,
    budget: &mut Budget,
) -> Result<Vec<f64>, BoxError> {
    if request.pieces <= 1 {
        return Ok(vec![]);
    }
    let step = (request.spacing / 4.0).clamp(0.25, 2.0);
    let mut selected = Vec::with_capacity(request.pieces - 1);
    for index in 1..request.pieces {
        let ideal =
            request.min + (request.max - request.min) * index as f64 / request.pieces as f64;
        let remaining = request.pieces - index - 1;
        let lower = (request.min + request.margin)
            .max(selected.last().copied().unwrap_or(request.min) + request.spacing);
        let upper = request.max - request.margin - remaining as f64 * request.spacing;
        let max_steps = (((request.max - request.min) / step).ceil() as usize).min(4096);
        let mut chosen = None;
        for offset_index in 0..=max_steps {
            budget.step(cancel)?;
            for sign in [1.0, -1.0] {
                if offset_index == 0 && sign < 0.0 {
                    continue;
                }
                let candidate = ideal + sign * offset_index as f64 * step;
                if candidate < lower - EPS || candidate > upper + EPS {
                    continue;
                }
                let seam = PlannedSeam {
                    id: "candidate".into(),
                    axis: request.axis,
                    position: candidate,
                    low: request.low,
                    high: request.high,
                    group_index: 0,
                    method: SeamMethod::Backing,
                };
                if request
                    .zones
                    .iter()
                    .all(|zone| !seam_hits_zone(&seam, &zone.bounds, request.guard))
                {
                    chosen = Some(candidate);
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
        }
        let Some(chosen) = chosen else {
            return Err(BoxError::Unsupported {
                message: format!(
                    "{} has no safe seam position near protected geometry",
                    panel.id
                ),
            });
        };
        selected.push(chosen);
    }
    selected.sort_by(f64::total_cmp);
    Ok(selected)
}

fn oriented_stock(width: f64, height: f64, policy: &SplitPolicy) -> (f64, f64) {
    if policy.rotate
        && width <= policy.usable_height
        && height <= policy.usable_width
        && (width > policy.usable_width || height > policy.usable_height)
    {
        (policy.usable_height, policy.usable_width)
    } else {
        (policy.usable_width, policy.usable_height)
    }
}

fn minimum_edge_margin(method: SeamMethod, depth: f64, thickness: f64) -> f64 {
    3.0 * thickness
        + if method == SeamMethod::Backing {
            0.0
        } else {
            depth
        }
}

fn protected_zones(panel: &Panel) -> Vec<ProtectedZone> {
    let mut zones: Vec<_> = panel
        .holes
        .iter()
        .enumerate()
        .map(|(index, hole)| ProtectedZone {
            id: format!("{}/opening/{index}", panel.id),
            kind: ProtectedZoneKind::Opening,
            bounds: bounds(hole),
        })
        .collect();
    for mark in &panel.marks {
        match mark {
            SemanticMark::DividerSlot { id, bounds, .. } => zones.push(ProtectedZone {
                id: id.clone(),
                kind: ProtectedZoneKind::DividerContact,
                bounds: bounds.clone(),
            }),
            SemanticMark::HandleSlot { id, bounds } => zones.push(ProtectedZone {
                id: id.clone(),
                kind: ProtectedZoneKind::Handle,
                bounds: bounds.clone(),
            }),
            _ => {}
        }
    }
    zones
}

fn validate_plan(
    panel: &Panel,
    plan: &SplitPanelPlan,
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
    budget: &mut Budget,
) -> Result<(Vec<PlannedSeam>, Vec<Bounds>), BoxError> {
    if plan.source_signature != panel_source_signature(panel, thickness)? {
        return Err(BoxError::InvalidRequest {
            message: format!("{} seam plan is stale", panel.id),
        });
    }
    let b = &panel.bounds;
    let margin = minimum_edge_margin(plan.method, policy.depth, thickness);
    let spacing = 2.0 * policy.depth + 2.5 * thickness;
    validate_positions(
        "primary seams",
        &plan.primary_positions,
        match plan.axis {
            SplitAxis::Y => b.min_y,
            _ => b.min_x,
        },
        match plan.axis {
            SplitAxis::Y => b.max_y,
            _ => b.max_x,
        },
        margin,
        spacing,
    )?;
    let expected_groups = match plan.axis {
        SplitAxis::Xy => plan.primary_positions.len() + 1,
        _ => 0,
    };
    if plan.secondary_groups.len() != expected_groups {
        return Err(BoxError::input(
            "split.panel_overrides.secondary_groups",
            format!("XY plan requires exactly {expected_groups} secondary groups"),
        ));
    }
    let mut seen = BTreeSet::new();
    for group in &plan.secondary_groups {
        if group.band_index >= expected_groups || !seen.insert(group.band_index) {
            return Err(BoxError::input(
                "split.panel_overrides.secondary_groups",
                "secondary group indexes must be unique and cover each primary band",
            ));
        }
        validate_positions(
            "secondary seams",
            &group.positions,
            b.min_y,
            b.max_y,
            margin,
            spacing,
        )?;
    }
    let count = match plan.axis {
        SplitAxis::X | SplitAxis::Y => plan.primary_positions.len() + 1,
        SplitAxis::Xy => plan
            .secondary_groups
            .iter()
            .map(|group| group.positions.len() + 1)
            .sum(),
    };
    if count <= 1 {
        return Err(BoxError::input(
            "split.panel_overrides",
            "manual split plan must contain at least one seam",
        ));
    }
    if count > MAX_CHILDREN_PER_PANEL
        || plan.primary_positions.len()
            + plan
                .secondary_groups
                .iter()
                .map(|group| group.positions.len())
                .sum::<usize>()
            > MAX_SEAMS_PER_PANEL
    {
        return Err(BoxError::ResourceLimit {
            message: format!("{} manual seam plan exceeds limits", panel.id),
        });
    }

    let mut seams = Vec::new();
    let child_bounds = plan_cells(panel, plan)?;
    validate_cell_partition(&panel.bounds, &child_bounds)?;
    let x_edges = band_edges(b.min_x, b.max_x, &plan.primary_positions);
    match plan.axis {
        SplitAxis::X => {
            for (index, position) in plan.primary_positions.iter().copied().enumerate() {
                seams.push(planned_seam(
                    panel,
                    Axis::X,
                    position,
                    (b.min_y, b.max_y),
                    0,
                    index,
                    plan.method,
                ));
            }
        }
        SplitAxis::Y => {
            for (index, position) in plan.primary_positions.iter().copied().enumerate() {
                seams.push(planned_seam(
                    panel,
                    Axis::Y,
                    position,
                    (b.min_x, b.max_x),
                    0,
                    index,
                    plan.method,
                ));
            }
        }
        SplitAxis::Xy => {
            for (index, position) in plan.primary_positions.iter().copied().enumerate() {
                seams.push(planned_seam(
                    panel,
                    Axis::X,
                    position,
                    (b.min_y, b.max_y),
                    0,
                    index,
                    plan.method,
                ));
            }
            for group in &plan.secondary_groups {
                for (index, position) in group.positions.iter().copied().enumerate() {
                    seams.push(planned_seam(
                        panel,
                        Axis::Y,
                        position,
                        (x_edges[group.band_index], x_edges[group.band_index + 1]),
                        group.band_index,
                        index,
                        plan.method,
                    ));
                }
            }
        }
    }
    let protected = protected_zones(panel);
    let guard = policy.depth + 0.25 * thickness;
    for seam in &seams {
        budget.step(cancel)?;
        for zone in &protected {
            budget.step(cancel)?;
            if seam_hits_zone(seam, &zone.bounds, guard) {
                return Err(BoxError::Unsupported {
                    message: format!("{} crosses protected zone {}", seam.id, zone.id),
                });
            }
        }
    }
    let (stock_w, stock_h) = oriented_stock(b.max_x - b.min_x, b.max_y - b.min_y, policy);
    for child in &child_bounds {
        budget.step(cancel)?;
        let (width, height) = effective_piece_size(child, &seams, plan.method, policy.depth);
        let fits = width <= stock_w + EPS && height <= stock_h + EPS;
        let rotated = policy.rotate && width <= stock_h + EPS && height <= stock_w + EPS;
        if !fits && !rotated {
            return Err(BoxError::Unsupported {
                message: format!(
                    "{} split piece does not fit the usable stock area",
                    panel.id
                ),
            });
        }
    }
    Ok((seams, child_bounds))
}

fn effective_piece_size(
    child: &Bounds,
    seams: &[PlannedSeam],
    method: SeamMethod,
    depth: f64,
) -> (f64, f64) {
    let mut width = child.max_x - child.min_x;
    let mut height = child.max_y - child.min_y;
    if method == SeamMethod::Backing {
        return (width, height);
    }
    // The shared profile is expressed toward positive local X/Y. On the child
    // whose maximum edge owns that seam it protrudes by `depth`; on the mating
    // child whose minimum edge owns it the same path is an inward recess. This
    // is the actual cut envelope, not a symmetric safety allowance.
    if seams.iter().any(|seam| {
        seam.axis == Axis::X
            && (seam.position - child.max_x).abs() <= EPS
            && seam.high > child.min_y + EPS
            && seam.low < child.max_y - EPS
    }) {
        width += depth;
    }
    if seams.iter().any(|seam| {
        seam.axis == Axis::Y
            && (seam.position - child.max_y).abs() <= EPS
            && seam.high > child.min_x + EPS
            && seam.low < child.max_x - EPS
    }) {
        height += depth;
    }
    (width, height)
}

fn describe_plan_seams(panel: &Panel, plan: &SplitPanelPlan) -> Result<Vec<PlannedSeam>, BoxError> {
    let seam_count = plan.primary_positions.len()
        + plan
            .secondary_groups
            .iter()
            .map(|group| group.positions.len())
            .sum::<usize>();
    if seam_count > MAX_SEAMS_PER_PANEL
        || plan
            .primary_positions
            .iter()
            .chain(
                plan.secondary_groups
                    .iter()
                    .flat_map(|group| group.positions.iter()),
            )
            .any(|position| !position.is_finite())
    {
        return Err(BoxError::InvalidRequest {
            message: "candidate seam descriptors are malformed".into(),
        });
    }
    let bounds = &panel.bounds;
    let x_edges = band_edges(bounds.min_x, bounds.max_x, &plan.primary_positions);
    let mut seams = Vec::new();
    match plan.axis {
        SplitAxis::X => {
            for (index, position) in plan.primary_positions.iter().copied().enumerate() {
                seams.push(planned_seam(
                    panel,
                    Axis::X,
                    position,
                    (bounds.min_y, bounds.max_y),
                    0,
                    index,
                    plan.method,
                ));
            }
        }
        SplitAxis::Y => {
            for (index, position) in plan.primary_positions.iter().copied().enumerate() {
                seams.push(planned_seam(
                    panel,
                    Axis::Y,
                    position,
                    (bounds.min_x, bounds.max_x),
                    0,
                    index,
                    plan.method,
                ));
            }
        }
        SplitAxis::Xy => {
            for (index, position) in plan.primary_positions.iter().copied().enumerate() {
                seams.push(planned_seam(
                    panel,
                    Axis::X,
                    position,
                    (bounds.min_y, bounds.max_y),
                    0,
                    index,
                    plan.method,
                ));
            }
            for group in &plan.secondary_groups {
                if group.band_index + 1 >= x_edges.len() {
                    return Err(BoxError::InvalidRequest {
                        message: "secondary seam group is outside its primary band".into(),
                    });
                }
                for (index, position) in group.positions.iter().copied().enumerate() {
                    seams.push(planned_seam(
                        panel,
                        Axis::Y,
                        position,
                        (x_edges[group.band_index], x_edges[group.band_index + 1]),
                        group.band_index,
                        index,
                        plan.method,
                    ));
                }
            }
        }
    }
    Ok(seams)
}

fn validate_positions(
    field: &str,
    positions: &[f64],
    min: f64,
    max: f64,
    margin: f64,
    spacing: f64,
) -> Result<(), BoxError> {
    let mut previous = None;
    for position in positions {
        if !position.is_finite() || *position <= min + margin || *position >= max - margin {
            return Err(BoxError::input(
                "split.panel_overrides",
                format!("{field} must be finite and at least {margin:.3} mm from panel edges"),
            ));
        }
        if let Some(prev) = previous {
            if *position - prev < spacing {
                return Err(BoxError::input(
                    "split.panel_overrides",
                    format!("{field} must be sorted and at least {spacing:.3} mm apart"),
                ));
            }
        }
        previous = Some(*position);
    }
    Ok(())
}

fn band_edges(min: f64, max: f64, positions: &[f64]) -> Vec<f64> {
    let mut edges = Vec::with_capacity(positions.len() + 2);
    edges.push(min);
    edges.extend_from_slice(positions);
    edges.push(max);
    edges
}

fn plan_cells(panel: &Panel, plan: &SplitPanelPlan) -> Result<Vec<Bounds>, BoxError> {
    let b = &panel.bounds;
    let cells = match plan.axis {
        SplitAxis::X => band_edges(b.min_x, b.max_x, &plan.primary_positions)
            .windows(2)
            .map(|x| Bounds {
                min_x: x[0],
                min_y: b.min_y,
                max_x: x[1],
                max_y: b.max_y,
            })
            .collect(),
        SplitAxis::Y => band_edges(b.min_y, b.max_y, &plan.primary_positions)
            .windows(2)
            .map(|y| Bounds {
                min_x: b.min_x,
                min_y: y[0],
                max_x: b.max_x,
                max_y: y[1],
            })
            .collect(),
        SplitAxis::Xy => {
            let x_edges = band_edges(b.min_x, b.max_x, &plan.primary_positions);
            let groups: BTreeMap<_, _> = plan
                .secondary_groups
                .iter()
                .map(|group| (group.band_index, &group.positions))
                .collect();
            let mut cells = Vec::new();
            for band in 0..x_edges.len() - 1 {
                let positions = groups.get(&band).ok_or_else(|| BoxError::InvalidRequest {
                    message: "missing secondary seam group".into(),
                })?;
                for y in band_edges(b.min_y, b.max_y, positions).windows(2) {
                    cells.push(Bounds {
                        min_x: x_edges[band],
                        min_y: y[0],
                        max_x: x_edges[band + 1],
                        max_y: y[1],
                    });
                }
            }
            cells
        }
    };
    Ok(cells)
}

fn validate_cell_partition(source: &Bounds, cells: &[Bounds]) -> Result<(), BoxError> {
    if cells.is_empty() {
        return Err(BoxError::InvalidGeometry {
            message: "split plan produced no connected pieces".into(),
        });
    }
    let expected = (source.max_x - source.min_x) * (source.max_y - source.min_y);
    let actual: f64 = cells
        .iter()
        .map(|cell| (cell.max_x - cell.min_x) * (cell.max_y - cell.min_y))
        .sum();
    if (expected - actual).abs() > expected.abs().max(1.0) * 1e-10 {
        return Err(BoxError::InvalidGeometry {
            message: "split cells do not cover the original nominal bounds".into(),
        });
    }
    for (index, first) in cells.iter().enumerate() {
        if first.min_x < source.min_x - EPS
            || first.min_y < source.min_y - EPS
            || first.max_x > source.max_x + EPS
            || first.max_y > source.max_y + EPS
            || first.max_x - first.min_x <= EPS
            || first.max_y - first.min_y <= EPS
        {
            return Err(BoxError::InvalidGeometry {
                message: "split cell falls outside the original nominal bounds".into(),
            });
        }
        for second in &cells[index + 1..] {
            let overlap_x = first.max_x.min(second.max_x) - first.min_x.max(second.min_x);
            let overlap_y = first.max_y.min(second.max_y) - first.min_y.max(second.min_y);
            if overlap_x > EPS && overlap_y > EPS {
                return Err(BoxError::InvalidGeometry {
                    message: "split cells overlap in their interiors".into(),
                });
            }
        }
    }
    Ok(())
}

fn planned_seam(
    panel: &Panel,
    axis: Axis,
    position: f64,
    span: (f64, f64),
    group_index: usize,
    index: usize,
    method: SeamMethod,
) -> PlannedSeam {
    PlannedSeam {
        id: format!("seam/{}/{:?}/{group_index}/{index}", panel.id, axis).to_lowercase(),
        axis,
        position,
        low: span.0,
        high: span.1,
        group_index,
        method,
    }
}

fn seam_hits_zone(seam: &PlannedSeam, zone: &Bounds, guard: f64) -> bool {
    match seam.axis {
        Axis::X => {
            seam.position >= zone.min_x - guard
                && seam.position <= zone.max_x + guard
                && seam.high >= zone.min_y - guard
                && seam.low <= zone.max_y + guard
        }
        Axis::Y => {
            seam.position >= zone.min_y - guard
                && seam.position <= zone.max_y + guard
                && seam.high >= zone.min_x - guard
                && seam.low <= zone.max_x + guard
        }
    }
}

pub fn suggest_panel_override(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
) -> Result<Option<PanelSplitOverride>, BoxError> {
    if cancel.is_cancelled() {
        return Err(BoxError::Cancelled);
    }
    let signature = panel_source_signature(panel, thickness)?;
    let mut diagnostics = Vec::new();
    let method = panel_method(panel, policy, &signature, &mut diagnostics);
    if !diagnostics.is_empty() {
        return Err(BoxError::InvalidGeometry {
            message: diagnostics
                .into_iter()
                .map(|diagnostic| diagnostic.message)
                .collect::<Vec<_>>()
                .join("; "),
        });
    }
    let mut budget = Budget::default();
    let Some(plan) = suggested_plan(
        panel,
        policy,
        thickness,
        &signature,
        method,
        cancel,
        &mut budget,
    )?
    else {
        return Ok(None);
    };
    validate_plan(panel, &plan, policy, thickness, cancel, &mut budget)?;
    Ok(Some(plan.as_override()))
}

pub fn move_seam(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    seam_id: &str,
    position: f64,
    cancel: &CancellationToken,
) -> Result<PanelSplitOverride, BoxError> {
    edit_seams(panel, policy, thickness, cancel, |plan, seams| {
        let seam = seams
            .iter()
            .find(|seam| seam.id == seam_id)
            .ok_or_else(|| BoxError::InvalidRequest {
                message: format!("unknown seam {seam_id}"),
            })?;
        set_seam_position(plan, seam, position)
    })
}

pub fn center_seam(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    seam_id: &str,
    cancel: &CancellationToken,
) -> Result<PanelSplitOverride, BoxError> {
    edit_seams(panel, policy, thickness, cancel, |plan, seams| {
        let seam = seams
            .iter()
            .find(|seam| seam.id == seam_id)
            .ok_or_else(|| BoxError::InvalidRequest {
                message: format!("unknown seam {seam_id}"),
            })?;
        let mut group: Vec<_> = seams
            .iter()
            .filter(|candidate| {
                candidate.axis == seam.axis
                    && candidate.group_index == seam.group_index
                    && candidate.low == seam.low
                    && candidate.high == seam.high
            })
            .collect();
        group.sort_by(|a, b| a.position.total_cmp(&b.position));
        let index = group
            .iter()
            .position(|candidate| candidate.id == seam.id)
            .ok_or_else(|| BoxError::InvalidRequest {
                message: "selected seam left its validated group".into(),
            })?;
        let bounds = &panel.bounds;
        let low = group.get(index.wrapping_sub(1)).map_or(
            match seam.axis {
                Axis::X => bounds.min_x,
                Axis::Y => bounds.min_y,
            },
            |candidate| candidate.position,
        );
        let high = group.get(index + 1).map_or(
            match seam.axis {
                Axis::X => bounds.max_x,
                Axis::Y => bounds.max_y,
            },
            |candidate| candidate.position,
        );
        set_seam_position(plan, seam, (low + high) / 2.0)
    })
}

pub fn distribute_seam_group(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    seam_id: &str,
    cancel: &CancellationToken,
) -> Result<PanelSplitOverride, BoxError> {
    edit_seams(panel, policy, thickness, cancel, |plan, seams| {
        let selected = seams
            .iter()
            .find(|seam| seam.id == seam_id)
            .ok_or_else(|| BoxError::InvalidRequest {
                message: format!("unknown seam {seam_id}"),
            })?;
        let ids: Vec<_> = seams
            .iter()
            .filter(|seam| {
                seam.axis == selected.axis
                    && seam.group_index == selected.group_index
                    && seam.low == selected.low
                    && seam.high == selected.high
            })
            .map(|seam| seam.id.clone())
            .collect();
        let (min, max) = match selected.axis {
            Axis::X => (panel.bounds.min_x, panel.bounds.max_x),
            Axis::Y => (panel.bounds.min_y, panel.bounds.max_y),
        };
        for (index, id) in ids.iter().enumerate() {
            let seam = seams
                .iter()
                .find(|candidate| &candidate.id == id)
                .ok_or_else(|| BoxError::InvalidRequest {
                    message: "distributed seam left its validated group".into(),
                })?;
            set_seam_position(
                plan,
                seam,
                min + (max - min) * (index + 1) as f64 / (ids.len() + 1) as f64,
            )?;
        }
        Ok(())
    })
}

fn edit_seams<F>(
    panel: &Panel,
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
    edit: F,
) -> Result<PanelSplitOverride, BoxError>
where
    F: FnOnce(&mut SplitPanelPlan, &[PlannedSeam]) -> Result<(), BoxError>,
{
    let mut budget = Budget::default();
    let review = review_panel(panel, policy, thickness, cancel, &mut budget)?;
    if !review.valid {
        return Err(BoxError::InvalidGeometry {
            message: review
                .diagnostics
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; "),
        });
    }
    let mut plan = review.active_plan.ok_or_else(|| BoxError::InvalidRequest {
        message: format!("{} does not require a split", panel.id),
    })?;
    edit(&mut plan, &review.seams)?;
    validate_plan(panel, &plan, policy, thickness, cancel, &mut budget)?;
    Ok(plan.as_override())
}

fn set_seam_position(
    plan: &mut SplitPanelPlan,
    seam: &PlannedSeam,
    position: f64,
) -> Result<(), BoxError> {
    match (plan.axis, seam.axis) {
        (SplitAxis::X, Axis::X) | (SplitAxis::Y, Axis::Y) | (SplitAxis::Xy, Axis::X) => {
            let target = plan
                .primary_positions
                .iter_mut()
                .find(|value| (**value - seam.position).abs() <= EPS)
                .ok_or_else(|| BoxError::InvalidRequest {
                    message: "seam no longer belongs to its plan".into(),
                })?;
            *target = position;
            plan.primary_positions.sort_by(f64::total_cmp);
        }
        (SplitAxis::Xy, Axis::Y) => {
            let group = plan
                .secondary_groups
                .iter_mut()
                .find(|group| group.band_index == seam.group_index)
                .ok_or_else(|| BoxError::InvalidRequest {
                    message: "secondary seam group is missing".into(),
                })?;
            let target = group
                .positions
                .iter_mut()
                .find(|value| (**value - seam.position).abs() <= EPS)
                .ok_or_else(|| BoxError::InvalidRequest {
                    message: "seam no longer belongs to its plan".into(),
                })?;
            *target = position;
            group.positions.sort_by(f64::total_cmp);
        }
        _ => {
            return Err(BoxError::InvalidRequest {
                message: "seam axis does not match its plan".into(),
            })
        }
    }
    Ok(())
}

pub(crate) fn split_panels(
    panels: Vec<Panel>,
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
) -> Result<Vec<Panel>, BoxError> {
    let review = review_panels(&panels, policy, thickness, cancel)?;
    if let Some(failed) = review.panels.iter().find(|panel| !panel.valid) {
        return Err(BoxError::InvalidGeometry {
            message: failed
                .diagnostics
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; "),
        });
    }
    let by_id: BTreeMap<_, _> = review
        .panels
        .iter()
        .map(|review| (review.panel_id.as_str(), review))
        .collect();
    let mut output = Vec::new();
    for panel in panels {
        if cancel.is_cancelled() {
            return Err(BoxError::Cancelled);
        }
        let review = by_id[panel.id.as_str()];
        let Some(plan) = &review.active_plan else {
            output.push(panel);
            continue;
        };
        output.extend(apply_panel_plan(panel, plan, policy, thickness, cancel)?);
    }
    Ok(output)
}

fn apply_panel_plan(
    panel: Panel,
    plan: &SplitPanelPlan,
    policy: &SplitPolicy,
    thickness: f64,
    cancel: &CancellationToken,
) -> Result<Vec<Panel>, BoxError> {
    let cells = plan_cells(&panel, plan)?;
    let mut seams_budget = Budget::default();
    let (seams, _) = validate_plan(&panel, plan, policy, thickness, cancel, &mut seams_budget)?;
    let mut children = Vec::with_capacity(cells.len());
    for (index, cell) in cells.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(BoxError::Cancelled);
        }
        let mut outer = geometry::clip_polygon_rect(
            &panel.outer,
            cell.min_x,
            cell.min_y,
            cell.max_x,
            cell.max_y,
        )?;
        let touching: Vec<_> = seams
            .iter()
            .filter(|seam| seam_touches_cell(seam, cell))
            .collect();
        let mut marks = panel
            .marks
            .iter()
            .filter(|mark| mark_belongs_to_cell(mark, cell))
            .cloned()
            .collect::<Vec<_>>();
        for seam in touching {
            let mut local_seam = seam.clone();
            match seam.axis {
                Axis::X => {
                    local_seam.low = seam.low.max(cell.min_y);
                    local_seam.high = seam.high.min(cell.max_y);
                }
                Axis::Y => {
                    local_seam.low = seam.low.max(cell.min_x);
                    local_seam.high = seam.high.min(cell.max_x);
                }
            }
            let path = seam_profile(&local_seam, policy)?;
            geometry::replace_boundary_with_seam(
                &mut outer,
                match seam.axis {
                    Axis::X => 'x',
                    Axis::Y => 'y',
                },
                seam.position,
                &path,
            )?;
            marks.push(SemanticMark::Seam {
                id: seam.id.clone(),
                method: seam.method,
                path,
            });
        }
        let holes = panel
            .holes
            .iter()
            .filter(|hole| contains_bounds(cell, &bounds(hole)))
            .cloned()
            .collect();
        let mut child = panel.clone();
        child.id = format!("{}/piece/{:02}", panel.id, index + 1);
        child.outer = outer;
        child.holes = holes;
        child.marks = marks;
        child.bounds = bounds(&child.outer);
        child.split = Some(SplitProvenance {
            parent_id: panel.id.clone(),
            piece_index: index,
            piece_count: cells.len(),
            seams: child
                .marks
                .iter()
                .filter_map(|mark| match mark {
                    SemanticMark::Seam { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
        });
        geometry::validate_contour(&child.outer)?;
        children.push(child);
    }
    validate_conservation(&panel, &children)?;
    if plan.method == SeamMethod::Backing {
        let width = policy.backing_width.unwrap_or(6.0 * thickness);
        for seam in seams {
            let (w, h, dx, dy) = match seam.axis {
                Axis::X => (
                    width,
                    seam.high - seam.low,
                    seam.position - width / 2.0,
                    seam.low,
                ),
                Axis::Y => (
                    seam.high - seam.low,
                    width,
                    seam.low,
                    seam.position - width / 2.0,
                ),
            };
            let mut backing = panel.clone();
            backing.id = format!("{}/backing/{}", panel.id, seam.id.replace('/', "-"));
            backing.role = PanelRole::BackingStrip;
            backing.outer = rectangle(w, h);
            backing.holes.clear();
            backing.marks.clear();
            backing.bounds = bounds(&backing.outer);
            backing.assembly_frame = panel
                .assembly_frame
                .as_ref()
                .map(|frame| assembly::translated_local(frame, dx, dy, -thickness));
            backing.split = None;
            children.push(backing);
        }
    }
    Ok(children)
}

fn seam_touches_cell(seam: &PlannedSeam, cell: &Bounds) -> bool {
    match seam.axis {
        Axis::X => {
            ((cell.min_x - seam.position).abs() <= EPS || (cell.max_x - seam.position).abs() <= EPS)
                && cell.max_y > seam.low + EPS
                && cell.min_y < seam.high - EPS
        }
        Axis::Y => {
            ((cell.min_y - seam.position).abs() <= EPS || (cell.max_y - seam.position).abs() <= EPS)
                && cell.max_x > seam.low + EPS
                && cell.min_x < seam.high - EPS
        }
    }
}

fn seam_profile(seam: &PlannedSeam, policy: &SplitPolicy) -> Result<Vec<Point>, BoxError> {
    let length = seam.high - seam.low;
    if seam.method == SeamMethod::Backing {
        return Ok(match seam.axis {
            Axis::X => vec![
                Point {
                    x: seam.position,
                    y: seam.low,
                },
                Point {
                    x: seam.position,
                    y: seam.high,
                },
            ],
            Axis::Y => vec![
                Point {
                    x: seam.low,
                    y: seam.position,
                },
                Point {
                    x: seam.high,
                    y: seam.position,
                },
            ],
        });
    }
    let count = ((length - 2.0 * policy.pitch) / policy.pitch).floor() as usize;
    if count < 1 {
        return Err(BoxError::Unsupported {
            message: format!("{} is too short for the requested seam pitch", seam.id),
        });
    }
    let mut path = Vec::with_capacity(2 + count * 4);
    match seam.axis {
        Axis::X => {
            path.push(Point {
                x: seam.position,
                y: seam.low,
            });
            for index in 0..count {
                let y = seam.low + policy.pitch * (index as f64 + 1.0);
                if seam.method == SeamMethod::Finger {
                    path.extend([
                        Point {
                            x: seam.position,
                            y,
                        },
                        Point {
                            x: seam.position + policy.depth,
                            y,
                        },
                        Point {
                            x: seam.position + policy.depth,
                            y: y + policy.pitch * 0.5,
                        },
                        Point {
                            x: seam.position,
                            y: y + policy.pitch * 0.5,
                        },
                    ]);
                } else {
                    path.extend([
                        Point {
                            x: seam.position,
                            y,
                        },
                        Point {
                            x: seam.position + policy.depth,
                            y: y + policy.pitch * 0.25,
                        },
                        Point {
                            x: seam.position + policy.depth,
                            y: y + policy.pitch * 0.75,
                        },
                        Point {
                            x: seam.position,
                            y: y + policy.pitch,
                        },
                    ]);
                }
            }
            path.push(Point {
                x: seam.position,
                y: seam.high,
            });
        }
        Axis::Y => {
            path.push(Point {
                x: seam.low,
                y: seam.position,
            });
            for index in 0..count {
                let x = seam.low + policy.pitch * (index as f64 + 1.0);
                if seam.method == SeamMethod::Finger {
                    path.extend([
                        Point {
                            x,
                            y: seam.position,
                        },
                        Point {
                            x,
                            y: seam.position + policy.depth,
                        },
                        Point {
                            x: x + policy.pitch * 0.5,
                            y: seam.position + policy.depth,
                        },
                        Point {
                            x: x + policy.pitch * 0.5,
                            y: seam.position,
                        },
                    ]);
                } else {
                    path.extend([
                        Point {
                            x,
                            y: seam.position,
                        },
                        Point {
                            x: x + policy.pitch * 0.25,
                            y: seam.position + policy.depth,
                        },
                        Point {
                            x: x + policy.pitch * 0.75,
                            y: seam.position + policy.depth,
                        },
                        Point {
                            x: x + policy.pitch,
                            y: seam.position,
                        },
                    ]);
                }
            }
            path.push(Point {
                x: seam.high,
                y: seam.position,
            });
        }
    }
    Ok(path)
}

fn contains_bounds(container: &Bounds, inner: &Bounds) -> bool {
    inner.min_x >= container.min_x - EPS
        && inner.max_x <= container.max_x + EPS
        && inner.min_y >= container.min_y - EPS
        && inner.max_y <= container.max_y + EPS
}

fn mark_belongs_to_cell(mark: &SemanticMark, cell: &Bounds) -> bool {
    match mark {
        SemanticMark::AssemblyReference { origin, .. } => {
            origin.x >= cell.min_x - EPS
                && origin.x <= cell.max_x + EPS
                && origin.y >= cell.min_y - EPS
                && origin.y <= cell.max_y + EPS
        }
        SemanticMark::DividerSlot { bounds, .. } | SemanticMark::HandleSlot { bounds, .. } => {
            contains_bounds(cell, bounds)
        }
        SemanticMark::Seam { .. } => false,
    }
}

fn validate_conservation(parent: &Panel, children: &[Panel]) -> Result<(), BoxError> {
    let source_area =
        contour_area(&parent.outer) - parent.holes.iter().map(contour_area).sum::<f64>();
    let child_area = children
        .iter()
        .map(|child| contour_area(&child.outer) - child.holes.iter().map(contour_area).sum::<f64>())
        .sum::<f64>();
    let tolerance = source_area.abs().max(1.0) * 1e-8;
    if (source_area - child_area).abs() > tolerance {
        return Err(BoxError::InvalidGeometry {
            message: format!(
                "{} split pieces do not conserve nominal material area",
                parent.id
            ),
        });
    }
    Ok(())
}

fn contour_area(contour: &Contour) -> f64 {
    match contour {
        Contour::Polygon { points, .. } => polygon_area(points).abs(),
        Contour::Circle { radius, .. } => std::f64::consts::PI * radius * radius,
        Contour::Capsule { start, end, radius } => {
            let length = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
            2.0 * radius * length + std::f64::consts::PI * radius * radius
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> SplitPolicy {
        SplitPolicy {
            usable_width: 100.0,
            usable_height: 100.0,
            rotate: false,
            method: SeamMethod::Finger,
            pitch: 12.0,
            depth: 1.5,
            backing_width: None,
            panel_overrides: BTreeMap::new(),
            panel_methods: BTreeMap::new(),
        }
    }

    fn source_panel() -> Panel {
        let outer = rectangle(190.0, 140.0);
        Panel {
            id: "floor".into(),
            source_id: "floor".into(),
            role: PanelRole::Floor,
            bounds: bounds(&outer),
            outer,
            holes: vec![],
            marks: vec![],
            assembly: AssemblyTransform {
                translate: [0.0; 3],
                rotate_deg: [0.0; 3],
            },
            assembly_frame: None,
            mating_edges: vec![],
            split: None,
        }
    }

    #[test]
    fn old_policy_json_keeps_empty_manual_maps() {
        let json = r#"{"usable_width":100.0,"usable_height":100.0,"method":"finger","pitch":12.0,"depth":1.5}"#;
        let decoded: SplitPolicy = serde_json::from_str(json).unwrap();
        assert!(decoded.panel_overrides.is_empty());
        assert!(decoded.panel_methods.is_empty());
    }

    #[test]
    fn stale_manual_plan_is_reviewed_but_never_applied() {
        let panel = source_panel();
        let mut policy = policy();
        policy.panel_overrides.insert(
            "floor".into(),
            PanelSplitOverride {
                source_signature: "old".into(),
                axis: SplitAxis::X,
                primary_positions: vec![90.0],
                secondary_groups: vec![],
            },
        );
        let review = review_panels(
            std::slice::from_ref(&panel),
            &policy,
            3.0,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(!review.panels[0].valid);
        assert!(split_panels(vec![panel], &policy, 3.0, &CancellationToken::new()).is_err());
    }

    #[test]
    fn xy_secondary_groups_create_independent_rows() {
        let panel = source_panel();
        let mut policy = policy();
        let signature = panel_source_signature(&panel, 3.0).unwrap();
        policy.panel_overrides.insert(
            "floor".into(),
            PanelSplitOverride {
                source_signature: signature,
                axis: SplitAxis::Xy,
                primary_positions: vec![90.0],
                secondary_groups: vec![
                    SecondarySeamGroup {
                        band_index: 0,
                        positions: vec![70.0],
                    },
                    SecondarySeamGroup {
                        band_index: 1,
                        positions: vec![45.0, 95.0],
                    },
                ],
            },
        );
        let review = review_panels(&[panel], &policy, 3.0, &CancellationToken::new()).unwrap();
        assert!(review.panels[0].valid, "{:?}", review.panels[0].diagnostics);
        assert_eq!(review.panels[0].child_bounds.len(), 5);
    }

    #[test]
    fn stock_fit_uses_the_real_directional_seam_envelope() {
        let mut panel = source_panel();
        panel.outer = rectangle(190.0, 90.0);
        panel.bounds = bounds(&panel.outer);
        let mut policy = policy();
        let signature = panel_source_signature(&panel, 3.0).unwrap();
        policy.panel_overrides.insert(
            "floor".into(),
            PanelSplitOverride {
                source_signature: signature.clone(),
                axis: SplitAxis::X,
                primary_positions: vec![90.0],
                secondary_groups: vec![],
            },
        );
        let valid = review_panels(
            std::slice::from_ref(&panel),
            &policy,
            3.0,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(valid.panels[0].valid, "{:?}", valid.panels[0].diagnostics);

        policy.panel_overrides.insert(
            "floor".into(),
            PanelSplitOverride {
                source_signature: signature,
                axis: SplitAxis::X,
                primary_positions: vec![88.0],
                secondary_groups: vec![],
            },
        );
        let too_wide = review_panels(&[panel], &policy, 3.0, &CancellationToken::new()).unwrap();
        assert!(!too_wide.panels[0].valid);
    }

    #[test]
    fn finger_teeth_leave_space_and_generate_simple_child_contours() {
        let mut panel = source_panel();
        panel.outer = rectangle(190.0, 90.0);
        panel.bounds = bounds(&panel.outer);
        let mut policy = policy();
        let signature = panel_source_signature(&panel, 3.0).unwrap();
        policy.panel_overrides.insert(
            "floor".into(),
            PanelSplitOverride {
                source_signature: signature,
                axis: SplitAxis::X,
                primary_positions: vec![90.0],
                secondary_groups: vec![],
            },
        );
        let children = split_panels(vec![panel], &policy, 3.0, &CancellationToken::new()).unwrap();
        assert_eq!(children.len(), 2);
        assert!(children
            .iter()
            .all(|child| geometry::validate_contour(&child.outer).is_ok()));
        let seam = children[0]
            .marks
            .iter()
            .find_map(|mark| match mark {
                SemanticMark::Seam { path, .. } => Some(path),
                _ => None,
            })
            .unwrap();
        assert!(seam.windows(2).all(|segment| segment[0] != segment[1]));
    }

    #[test]
    fn protected_opening_rejects_crossing_move_atomically() {
        let mut panel = source_panel();
        panel.holes.push(rectangle(20.0, 20.0));
        if let Contour::Polygon { points, .. } = panel.holes.last_mut().unwrap() {
            for point in points {
                point.x += 85.0;
                point.y += 50.0;
            }
        }
        let policy = policy();
        let review = review_panels(&[panel], &policy, 3.0, &CancellationToken::new()).unwrap();
        assert!(!review.panels[0].valid);
        assert_eq!(review.panels[0].source_panel.id, "floor");
        assert!(!review.panels[0].diagnostics.is_empty());
    }

    #[test]
    fn move_center_and_distribute_return_complete_validated_drafts() {
        let panel = source_panel();
        let policy = policy();
        let review = review_panels(
            std::slice::from_ref(&panel),
            &policy,
            3.0,
            &CancellationToken::new(),
        )
        .unwrap();
        let seam = &review.panels[0].seams[0];
        let moved = move_seam(
            &panel,
            &policy,
            3.0,
            &seam.id,
            seam.position - 4.0,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(moved
            .primary_positions
            .iter()
            .any(|position| (*position - (seam.position - 4.0)).abs() < EPS));
        let centered =
            center_seam(&panel, &policy, 3.0, &seam.id, &CancellationToken::new()).unwrap();
        assert!(centered
            .primary_positions
            .iter()
            .all(|value| value.is_finite()));
        let distributed =
            distribute_seam_group(&panel, &policy, 3.0, &seam.id, &CancellationToken::new())
                .unwrap();
        assert_eq!(distributed.primary_positions.len(), 1);
    }

    #[test]
    fn panel_method_override_changes_review_without_changing_default() {
        let panel = source_panel();
        let mut policy = policy();
        let signature = panel_source_signature(&panel, 3.0).unwrap();
        policy.panel_methods.insert(
            panel.id.clone(),
            PanelMethodOverride {
                source_signature: signature,
                method: SeamMethod::Backing,
            },
        );
        let review = review_panels(&[panel], &policy, 3.0, &CancellationToken::new()).unwrap();
        assert_eq!(
            review.panels[0].active_plan.as_ref().unwrap().method,
            SeamMethod::Backing
        );
        assert_eq!(policy.method, SeamMethod::Finger);
    }

    #[test]
    fn cancellation_refuses_the_whole_split() {
        let token = CancellationToken::new();
        token.cancel();
        assert_eq!(
            split_panels(vec![source_panel()], &policy(), 3.0, &token),
            Err(BoxError::Cancelled)
        );
    }
}
