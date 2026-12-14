use crate::dto::*;
use crate::{raster, search, verify};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);
impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release)
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub(crate) fn check(&self) -> Result<(), NestError> {
        if self.is_cancelled() {
            Err(NestError::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Default)]
pub struct NestingControl {
    pub cancel: CancellationToken,
    pub stop: CancellationToken,
}
impl NestingControl {
    pub fn request_cancel(&self) {
        self.cancel.cancel()
    }
    pub fn request_stop(&self) {
        self.stop.cancel()
    }
}

pub trait ProgressSink: Send + Sync {
    fn event(&self, event: ProgressEvent);

    /// Delivers an immutable, independently verified proposal while later
    /// portfolio strategies continue improving quality.
    fn verified_proposal(&self, _proposal: &NestOutcome) {}
}
impl<F: Fn(ProgressEvent) + Send + Sync> ProgressSink for F {
    fn event(&self, event: ProgressEvent) {
        self(event)
    }
}
struct NoProgress;
impl ProgressSink for NoProgress {
    fn event(&self, _: ProgressEvent) {}
}

#[derive(Debug, Error)]
pub enum NestError {
    #[error("invalid nesting input: {0}")]
    InvalidInput(String),
    #[error("nesting cancelled")]
    Cancelled,
    #[error("nesting search time budget exhausted")]
    TimeBudget,
    #[error("verification failed: {0}")]
    Verification(String),
    #[error("serialization failed: {0}")]
    Serialization(String),
}

/// Expanded outline vertices (quantity times vertices, over all pieces) up to
/// which exact-contact refinement still follows a complete layout.
const REFINE_DETAIL_LIMIT: u64 = 4096;

#[derive(Default)]
pub struct NestService;
impl NestService {
    pub fn solve(
        &self,
        request: &NestRequest,
        cancel: &CancellationToken,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<NestOutcome, NestError> {
        let control = NestingControl {
            cancel: cancel.clone(),
            stop: CancellationToken::default(),
        };
        let portfolio = self.solve_portfolio(request, &control, progress)?;
        portfolio
            .proposals
            .into_iter()
            .next()
            .ok_or(NestError::TimeBudget)
    }

    pub fn solve_portfolio(
        &self,
        request: &NestRequest,
        control: &NestingControl,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<NestPortfolioOutcome, NestError> {
        self.solve_portfolio_mode(request, control, progress, false)
    }

    /// Repeat complete equal-count sets while retaining independent rigid poses.
    pub fn solve_equal_sets(
        &self,
        request: &NestRequest,
        control: &NestingControl,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<NestPortfolioOutcome, NestError> {
        crate::equal_sets::validate_request(request)?;
        self.solve_portfolio_mode(request, control, progress, true)
    }

    fn solve_portfolio_mode(
        &self,
        request: &NestRequest,
        control: &NestingControl,
        progress: Option<&dyn ProgressSink>,
        equal_sets: bool,
    ) -> Result<NestPortfolioOutcome, NestError> {
        let progress = progress.unwrap_or(&NoProgress);
        let started = Instant::now();
        let deadline = (request.work_budget.max_search_time_ms > 0)
            .then(|| started + Duration::from_millis(request.work_budget.max_search_time_ms));
        let check_budget = || {
            control.cancel.check()?;
            if deadline.is_some_and(|d| Instant::now() >= d) {
                Err(NestError::TimeBudget)
            } else {
                Ok(())
            }
        };
        check_budget()?;
        let bytes =
            serde_json::to_vec(request).map_err(|e| NestError::Serialization(e.to_string()))?;
        if bytes.len() > request.work_budget.max_input_bytes {
            return Err(NestError::InvalidInput(
                "serialized request exceeds max_input_bytes".into(),
            ));
        }
        validate_request_with_checkpoint(request, &check_budget)?;
        for region in request
            .pieces
            .iter()
            .flat_map(|piece| piece.footprint())
            .chain(
                request
                    .sheets
                    .iter()
                    .flat_map(|sheet| sheet.obstacles.iter()),
            )
        {
            crate::analytic::verify_conservative_proxy_with_checkpoint(region, &check_budget)?;
        }
        check_budget()?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let shelf_seed = equal_sets && request.sheets[0].obstacles.is_empty();
        let strategies = if shelf_seed && request.options.prefer_common_lines {
            vec![
                search::SearchStrategy::Shelf,
                search::SearchStrategy::ShelfColumns,
                search::SearchStrategy::ShelfColumnsByType,
                if request.options.spacing_mm == 0.0
                    && request.pieces.iter().any(search::can_pair_triangle)
                {
                    search::SearchStrategy::ShelfPairedTriangles
                } else {
                    search::SearchStrategy::Perimeter
                },
            ]
        } else if shelf_seed {
            vec![
                search::SearchStrategy::Shelf,
                search::SearchStrategy::ShelfColumns,
                // Interlocks what the shelves can only box.
                search::SearchStrategy::Raster,
                search::SearchStrategy::Perimeter,
            ]
        } else {
            vec![
                // A bounded compact seed also works when the user allows only one
                // sheet, where spreading cannot provide an inexpensive fallback.
                search::SearchStrategy::Area,
                // The quick complete answer: its cost follows the number of
                // different shapes, not the quantities.
                search::SearchStrategy::Raster,
                // Only when the bitmap pass left something out.
                search::SearchStrategy::PageSpread,
                search::SearchStrategy::Perimeter,
                search::SearchStrategy::MaxSide,
            ]
        };
        let mut proposals: Vec<NestOutcome> = Vec::new();
        let mut keys = std::collections::HashSet::new();
        let mut total_candidates = 0;
        let mut timed_out = false;
        let mut rejected_geometry = None;
        // Exact-contact refinement pays on plain polygons, where it removes the
        // bitmap's cell gap. On detailed outlines it costs seconds per piece and
        // measured worse than the bitmap layout it would follow.
        let detail: u64 = request
            .pieces
            .iter()
            .map(|piece| {
                let vertices: usize = piece
                    .footprint()
                    .map(|r| r.outer.len() + r.holes.iter().map(Vec::len).sum::<usize>())
                    .sum();
                u64::from(piece.quantity) * vertices as u64
            })
            .sum();
        let refine_contacts = request.options.prefer_common_lines || detail <= REFINE_DETAIL_LIMIT;
        let mut started_strategies = 0;
        for strategy in strategies {
            if started_strategies >= request.work_budget.max_strategies {
                break;
            }
            control.cancel.check()?;
            // Spreading one piece per sheet only helps while nothing is complete,
            // and never fills one sheet with sets.
            if matches!(strategy, search::SearchStrategy::PageSpread)
                && (equal_sets || proposals.first().is_some_and(|proposal| proposal.complete))
            {
                continue;
            }
            // Fill has an answer as soon as one set fits; the other modes when
            // nothing is left out.
            let answered = proposals
                .first()
                .is_some_and(|proposal| equal_sets || proposal.complete);
            if !refine_contacts
                && answered
                && matches!(
                    strategy,
                    search::SearchStrategy::Area
                        | search::SearchStrategy::Perimeter
                        | search::SearchStrategy::MaxSide
                )
            {
                continue;
            }
            started_strategies += 1;
            if equal_sets
                && !request.options.prefer_common_lines
                && proposals.first().is_some_and(|proposal| proposal.complete)
            {
                break;
            }
            if control.stop.is_cancelled() {
                break;
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                timed_out = true;
                break;
            }
            if total_candidates >= request.options.max_candidates {
                break;
            }
            let mut strategy_request = request.clone();
            strategy_request.options.max_candidates =
                request.options.max_candidates - total_candidates;
            if matches!(strategy, search::SearchStrategy::Area) {
                strategy_request.options.max_candidates = strategy_request
                    .options
                    .max_candidates
                    .min(8192)
                    .min((strategy_request.options.max_candidates / 4).max(1));
            }
            // The clock is read on the first call and then on every sixteenth:
            // the collision loops call this once per pair of edges.
            let calls = std::cell::Cell::new(0u32);
            let check_budget = || {
                control.cancel.check()?;
                // Stop abandons only this unfinished trial; Cancel discards the
                // whole portfolio and therefore always takes precedence.
                if control.stop.is_cancelled() {
                    return Err(NestError::Cancelled);
                }
                let call = calls.get();
                calls.set(call.wrapping_add(1));
                if call % 16 != 0 {
                    return Ok(());
                }
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    Err(NestError::TimeBudget)
                } else {
                    Ok(())
                }
            };
            let search_result = if matches!(strategy, search::SearchStrategy::ShelfPairedTriangles)
            {
                search::run_paired_fill(&strategy_request, &control.cancel, progress, &check_budget)
            } else if matches!(strategy, search::SearchStrategy::Raster) {
                raster::run_raster(
                    &strategy_request,
                    &control.cancel,
                    progress,
                    &check_budget,
                    equal_sets,
                )
            } else {
                search::run_search(
                    &strategy_request,
                    &control.cancel,
                    progress,
                    strategy,
                    &check_budget,
                    equal_sets,
                )
            };
            let search::SearchResult {
                mut placements,
                mut unplaced,
                candidates,
                mut area,
                timed_out: strategy_timed_out,
            } = match search_result {
                Ok(value) => value,
                Err(NestError::TimeBudget) => {
                    timed_out = true;
                    break;
                }
                Err(NestError::Cancelled)
                    if control.stop.is_cancelled() && !control.cancel.is_cancelled() =>
                {
                    break;
                }
                Err(error) => return Err(error),
            };
            if equal_sets {
                timed_out |= strategy_timed_out;
                area = crate::equal_sets::retain_complete_sets(
                    request,
                    &mut placements,
                    &mut unplaced,
                    &|| control.cancel.check(),
                )?;
            }
            total_candidates += candidates;
            control.cancel.check()?;
            if equal_sets && placements.is_empty() {
                continue;
            }
            // A rejected partial seed is not a proposal. Keep its exact work
            // count, then give the existing fallback the remaining budget.
            if matches!(strategy, search::SearchStrategy::Area)
                && !unplaced.is_empty()
                && request.options.incomplete_policy == IncompletePolicy::RejectPartial
            {
                continue;
            }
            progress.event(ProgressEvent::Verify {
                placements: placements.len(),
            });
            let mut outcome = build_outcome(
                request, &hash, strategy, placements, unplaced, candidates, area,
            );
            if request.options.prefer_common_lines {
                outcome.objective.shared_cut_mm =
                    crate::contacts::outcome_length(request, &outcome.placements, &|| {
                        control.cancel.check()
                    })?;
            }
            outcome.verification = match verify::verify_outcome_prevalidated(request, &outcome) {
                Ok(receipt) => receipt,
                Err(
                    error @ (verify::VerificationError::Containment(_)
                    | verify::VerificationError::Collision(_)),
                ) if equal_sets || matches!(strategy, search::SearchStrategy::Raster) => {
                    // A bitmap layout the verifier refuses is dropped, never published.
                    rejected_geometry = Some(error);
                    continue;
                }
                Err(error) => return Err(NestError::Verification(error.to_string())),
            };
            progress.verified_proposal(&outcome);
            let key = proposal_key(&outcome);
            if keys.insert(key) {
                proposals.push(outcome);
                rank_verified_proposals(&mut proposals, request.options.prefer_common_lines);
                progress.event(ProgressEvent::Proposal {
                    index: proposals.len(),
                    complete: proposals[0].complete,
                    pages_used: proposals[0].objective.pages_used,
                });
            }
            control.cancel.check()?;
            if control.stop.is_cancelled() {
                break;
            }
        }
        control.cancel.check()?;
        if proposals.is_empty() {
            if let Some(error) = rejected_geometry {
                return Err(NestError::Verification(error.to_string()));
            }
            if timed_out {
                return Err(NestError::TimeBudget);
            }
        }
        Ok(NestPortfolioOutcome {
            schema_version: SCHEMA_VERSION,
            operation_id: request.operation_id.clone(),
            proposals,
            stopped: control.stop.is_cancelled(),
            timed_out,
            total_candidates_tested: total_candidates,
        })
    }
}

fn build_outcome(
    request: &NestRequest,
    hash: &str,
    strategy: search::SearchStrategy,
    placements: Vec<Placement>,
    unplaced: Vec<Unplaced>,
    candidates: u64,
    area: f64,
) -> NestOutcome {
    let pages_used = placements
        .iter()
        .map(|p| &p.sheet_instance_id)
        .collect::<std::collections::HashSet<_>>()
        .len() as u32;
    let mut page_bounds: std::collections::HashMap<&str, [f64; 4]> =
        std::collections::HashMap::new();
    for placement in &placements {
        if let Some(piece) = request
            .pieces
            .iter()
            .find(|p| p.piece_id == placement.piece_id)
        {
            let pivot = piece.pivot_mm.unwrap_or(Point { x: 0., y: 0. });
            // The stock a page needs includes what the piece carries.
            let transformed: Vec<_> = piece
                .footprint()
                .map(|r| crate::geom::transform_region(r, pivot, placement.transform))
                .collect();
            let b = crate::geom::bounds(&transformed);
            page_bounds
                .entry(&placement.sheet_instance_id)
                .and_modify(|v| {
                    v[0] = v[0].min(b[0]);
                    v[1] = v[1].min(b[1]);
                    v[2] = v[2].max(b[2]);
                    v[3] = v[3].max(b[3]);
                })
                .or_insert(b);
        }
    }
    let envelope = page_bounds
        .values()
        .map(|b| (b[2] - b[0]) * (b[3] - b[1]))
        .sum();
    let required_stock_area_mm2 = page_bounds
        .values()
        .map(|b| {
            let margin = request.options.edge_margin_mm * 2.0;
            (b[2] - b[0] + margin) * (b[3] - b[1] + margin)
        })
        .sum();
    let allocated_sheet_area_mm2 = allocated_sheet_area(request, &placements);
    NestOutcome {
        schema_version: SCHEMA_VERSION,
        operation_id: request.operation_id.clone(),
        document_id: request.document_id.clone(),
        document_revision: request.document_revision,
        request_sha256: hash.into(),
        solver_id: format!("sparkline-native-lbf/0.2.0/{strategy:?}"),
        complete: unplaced.is_empty(),
        objective: Objective {
            shared_cut_mm: 0.0,
            pages_used,
            placed_count: placements.len(),
            total_count: request.pieces.iter().map(|p| p.quantity as usize).sum(),
            material_area_mm2: area,
            required_stock_area_mm2,
            allocated_sheet_area_mm2,
            used_envelope_area_mm2: envelope,
        },
        placements,
        unplaced,
        candidates_tested: candidates,
        verification: VerificationReceipt {
            verifier_id: "pending".into(),
            verified: false,
            minimum_clearance_mm: None,
            checked_pairs: 0,
        },
    }
}

fn allocated_sheet_area(request: &NestRequest, placements: &[Placement]) -> f64 {
    let sizes: std::collections::HashMap<_, _> = request
        .sheets
        .iter()
        .map(|sheet| (sheet.sheet_id.as_str(), sheet.size_mm))
        .collect();
    let mut used_instances = std::collections::HashSet::new();
    placements
        .iter()
        .filter(|placement| used_instances.insert(placement.sheet_instance_id.as_str()))
        .filter_map(|placement| sizes.get(placement.sheet_id.as_str()))
        .map(|size| size[0] * size[1])
        .sum()
}

fn proposal_key(outcome: &NestOutcome) -> String {
    let mut values: Vec<_> = outcome
        .placements
        .iter()
        .map(|p| {
            format!(
                "{}|{}|{:.8}|{:.8}|{:.8}",
                p.instance_id,
                p.sheet_instance_id,
                p.transform.rotation_deg,
                p.transform.translation_mm.x,
                p.transform.translation_mm.y
            )
        })
        .collect();
    values.sort();
    values.join(";")
}
/// Apply identical deterministic portfolio policy in the solver and its host.
/// A spread fallback remains available only until a complete stock-saving result
/// dominates it; precise alternate layouts are not discarded by this filter.
pub fn rank_verified_proposals(proposals: &mut Vec<NestOutcome>, shared_cuts: bool) {
    proposals.sort_by(|a, b| {
        if shared_cuts {
            (!a.complete)
                .cmp(&(!b.complete))
                .then(b.objective.placed_count.cmp(&a.objective.placed_count))
                .then(
                    b.objective
                        .shared_cut_mm
                        .total_cmp(&a.objective.shared_cut_mm),
                )
                .then_with(|| compare_outcomes(a, b))
        } else {
            compare_outcomes(a, b)
        }
    });
    // A layout that leaves pieces out is no alternative to a complete one.
    if proposals.iter().any(|p| p.complete) {
        proposals.retain(|p| p.complete);
    }
    let completed: Vec<_> = proposals
        .iter()
        .filter(|p| p.complete)
        .map(|p| {
            (
                p.objective.allocated_sheet_area_mm2,
                p.objective.pages_used,
                p.objective.placed_count,
                p.objective.shared_cut_mm,
            )
        })
        .collect();
    proposals.retain(|p| {
        !p.solver_id.ends_with("/PageSpread")
            || !p.complete
            || !completed.iter().any(|&(area, pages, placed, contact)| {
                placed >= p.objective.placed_count
                    && pages <= p.objective.pages_used
                    && (!shared_cuts || contact >= p.objective.shared_cut_mm)
                    && (area < p.objective.allocated_sheet_area_mm2
                        || (area == p.objective.allocated_sheet_area_mm2
                            && pages < p.objective.pages_used))
            })
    });
    proposals.truncate(3);
}

fn compare_outcomes(a: &NestOutcome, b: &NestOutcome) -> std::cmp::Ordering {
    (!a.complete)
        .cmp(&(!b.complete))
        .then(b.objective.placed_count.cmp(&a.objective.placed_count))
        .then(
            a.objective
                .allocated_sheet_area_mm2
                .total_cmp(&b.objective.allocated_sheet_area_mm2),
        )
        .then(a.objective.pages_used.cmp(&b.objective.pages_used))
        .then(
            a.objective
                .required_stock_area_mm2
                .total_cmp(&b.objective.required_stock_area_mm2),
        )
        .then(
            a.objective
                .used_envelope_area_mm2
                .total_cmp(&b.objective.used_envelope_area_mm2),
        )
        .then(a.candidates_tested.cmp(&b.candidates_tested))
}

pub(crate) fn validate_request(request: &NestRequest) -> Result<(), NestError> {
    validate_request_with_checkpoint(request, &|| Ok(()))
}

const MAX_TOPOLOGY_EDGE_COMPARISONS: u64 = 8_000_000;
const TOPOLOGY_CHECKPOINT_INTERVAL: u64 = 256;

struct TopologyWork<'a> {
    edge_comparisons: u64,
    checkpoint: &'a dyn Fn() -> Result<(), NestError>,
}

impl TopologyWork<'_> {
    fn step(&mut self) -> Result<(), NestError> {
        self.edge_comparisons = self.edge_comparisons.saturating_add(1);
        if self.edge_comparisons > MAX_TOPOLOGY_EDGE_COMPARISONS {
            return Err(NestError::InvalidInput(
                "geometry topology exceeds the edge-comparison work limit".into(),
            ));
        }
        if self.edge_comparisons % TOPOLOGY_CHECKPOINT_INTERVAL == 0 {
            (self.checkpoint)()?;
        }
        Ok(())
    }
}

pub fn validate_request_with_checkpoint(
    request: &NestRequest,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    checkpoint()?;
    if request.schema_version != SCHEMA_VERSION {
        return Err(NestError::InvalidInput(format!(
            "unsupported schema_version {}",
            request.schema_version
        )));
    }
    for s in [&request.operation_id, &request.document_id, &request.job_id] {
        if s.is_empty() {
            return Err(NestError::InvalidInput("stable IDs cannot be empty".into()));
        }
    }
    if request.pieces.is_empty() || request.sheets.is_empty() {
        return Err(NestError::InvalidInput(
            "pieces and sheets cannot be empty".into(),
        ));
    }
    if !request.options.spacing_mm.is_finite()
        || request.options.spacing_mm < 0.0
        || !request.options.edge_margin_mm.is_finite()
        || request.options.edge_margin_mm < 0.0
    {
        return Err(NestError::InvalidInput(
            "spacing and margin must be finite non-negative millimetres".into(),
        ));
    }
    if request.options.max_pages == 0 || request.options.max_candidates == 0 {
        return Err(NestError::InvalidInput(
            "page and candidate budgets must be positive".into(),
        ));
    }
    if request.options.max_axis_candidates < 2
        || request.work_budget.max_input_bytes == 0
        || request.work_budget.max_vertices < 3
        || request.work_budget.max_strategies == 0
        || request.work_budget.max_strategies > 4
    {
        return Err(NestError::InvalidInput(
            "axis, serialized-input and vertex budgets are too small".into(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    let mut members = std::collections::HashSet::new();
    let mut vertices = 0;
    let mut topology_work = TopologyWork {
        edge_comparisons: 0,
        checkpoint,
    };
    for p in &request.pieces {
        checkpoint()?;
        if p.piece_id.is_empty()
            || !ids.insert(&p.piece_id)
            || p.quantity == 0
            || p.regions.is_empty()
            || p.allowed_rotations_deg.is_empty()
        {
            return Err(NestError::InvalidInput(format!(
                "{}: invalid identity, quantity, geometry or rotations",
                p.piece_id
            )));
        }
        if p.member_ids.is_empty()
            || p.member_ids
                .iter()
                .any(|m| m.is_empty() || !members.insert(m))
        {
            return Err(NestError::InvalidInput(format!(
                "{}: members must be stable and globally unique",
                p.piece_id
            )));
        }
        if p.allowed_rotations_deg.iter().any(|x| !x.is_finite()) {
            return Err(NestError::InvalidInput(format!(
                "{}: rotations must be finite",
                p.piece_id
            )));
        }
        for (index, r) in p.regions.iter().enumerate() {
            checkpoint()?;
            validate_region(r, checkpoint, &mut topology_work)?;
            vertices += r.outer.len() + r.holes.iter().map(Vec::len).sum::<usize>();
            for other in &p.regions[..index] {
                // Intrinsic regions describe one already-rigid piece. A material
                // island inside its own hole is valid regardless of whether the
                // user allows other pieces to be packed into hole space.
                let mut topology_checkpoint = || topology_work.step();
                if crate::geom::regions_collide_with_checkpoint(
                    r,
                    other,
                    0.0,
                    true,
                    &mut topology_checkpoint,
                )? {
                    return Err(NestError::InvalidInput(format!(
                        "{}: rigid material regions overlap",
                        p.piece_id
                    )));
                }
            }
        }
        // Clearance is valid geometry of its own; it may overlap this piece.
        for r in &p.clearance {
            checkpoint()?;
            validate_region(r, checkpoint, &mut topology_work)?;
            vertices += r.outer.len() + r.holes.iter().map(Vec::len).sum::<usize>();
        }
    }
    let mut sheet_ids = std::collections::HashSet::new();
    for s in &request.sheets {
        checkpoint()?;
        if s.sheet_id.is_empty()
            || !sheet_ids.insert(&s.sheet_id)
            || s.quantity == 0
            || s.size_mm.iter().any(|x| !x.is_finite() || *x <= 0.0)
            || request.options.edge_margin_mm * 2.0 >= s.size_mm[0].min(s.size_mm[1])
        {
            return Err(NestError::InvalidInput(format!(
                "{}: invalid sheet",
                s.sheet_id
            )));
        }
        for r in &s.obstacles {
            checkpoint()?;
            validate_region(r, checkpoint, &mut topology_work)?;
            vertices += r.outer.len() + r.holes.iter().map(Vec::len).sum::<usize>();
        }
    }
    if vertices > request.work_budget.max_vertices {
        return Err(NestError::InvalidInput(
            "geometry exceeds max_vertices".into(),
        ));
    }
    Ok(())
}

fn validate_region(
    r: &Region,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
    topology_work: &mut TopologyWork<'_>,
) -> Result<(), NestError> {
    use crate::geom::{self, signed_area};
    crate::analytic::validate_proxy_with_checkpoint(r, checkpoint)?;
    for ring in std::iter::once(&r.outer).chain(r.holes.iter()) {
        checkpoint()?;
        if ring.len() < 3
            || ring.iter().any(|p| !p.x.is_finite() || !p.y.is_finite())
            || signed_area(ring).abs() < geom::EPS
        {
            return Err(NestError::InvalidInput(
                "rings must be finite, simple and non-degenerate".into(),
            ));
        }
        let mut topology_checkpoint = || topology_work.step();
        if geom::self_intersects_with_checkpoint(ring, &mut topology_checkpoint)? {
            return Err(NestError::InvalidInput(
                "rings must be finite, simple and non-degenerate".into(),
            ));
        }
    }
    for hole in &r.holes {
        let mut topology_checkpoint = || topology_work.step();
        if geom::ring_boundaries_touch_or_cross_with(&r.outer, hole, &mut topology_checkpoint)? {
            return Err(NestError::InvalidInput(
                "hole boundaries must not touch or cross the outer ring".into(),
            ));
        }
    }
    if r.holes
        .iter()
        .flat_map(|h| h.iter())
        .any(|p| !geom::point_in_ring(*p, &r.outer))
    {
        return Err(NestError::InvalidInput(
            "holes must be inside their outer ring".into(),
        ));
    }
    for (index, hole) in r.holes.iter().enumerate() {
        for other in &r.holes[..index] {
            let mut topology_checkpoint = || topology_work.step();
            if geom::rings_overlap_or_touch_with(hole, other, &mut topology_checkpoint)? {
                return Err(NestError::InvalidInput(
                    "holes must be disjoint and non-nested".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Validate every source before a host removes redundant rigid collision coverage.
pub(crate) fn validate_rigid_regions(
    regions: &[Region],
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    if regions
        .iter()
        .flat_map(|r| std::iter::once(&r.outer).chain(&r.holes))
        .map(Vec::len)
        .sum::<usize>()
        > 200_000
    {
        return Err(NestError::InvalidInput(
            "Rigid capture exceeds its vertex budget".into(),
        ));
    }
    let mut work = TopologyWork {
        edge_comparisons: 0,
        checkpoint,
    };
    for region in regions {
        checkpoint()?;
        validate_region(region, checkpoint, &mut work)?;
    }
    Ok(())
}

#[cfg(test)]
mod objective_tests {
    use super::*;

    fn sheet(id: &str, size_mm: [f64; 2], quantity: u32) -> Sheet {
        Sheet {
            sheet_id: id.into(),
            size_mm,
            quantity,
            obstacles: Vec::new(),
        }
    }

    fn placement(instance: &str, sheet_id: &str, sheet_instance_id: &str) -> Placement {
        Placement {
            instance_id: instance.into(),
            piece_id: "piece".into(),
            member_ids: vec!["member".into()],
            sheet_instance_id: sheet_instance_id.into(),
            sheet_id: sheet_id.into(),
            transform: RigidTransform {
                rotation_deg: 0.0,
                translation_mm: Point { x: 0.0, y: 0.0 },
            },
        }
    }

    fn outcome(
        required_stock: f64,
        allocated: f64,
        pages: u32,
        envelope: f64,
        candidates: u64,
    ) -> NestOutcome {
        NestOutcome {
            schema_version: SCHEMA_VERSION,
            operation_id: "rank".into(),
            document_id: "doc".into(),
            document_revision: 1,
            request_sha256: "0".repeat(64),
            solver_id: "test".into(),
            complete: true,
            placements: Vec::new(),
            unplaced: Vec::new(),
            objective: Objective {
                shared_cut_mm: 0.0,
                pages_used: pages,
                placed_count: 2,
                total_count: 2,
                material_area_mm2: 100.0,
                required_stock_area_mm2: required_stock,
                allocated_sheet_area_mm2: allocated,
                used_envelope_area_mm2: envelope,
            },
            candidates_tested: candidates,
            verification: VerificationReceipt {
                verifier_id: "test".into(),
                verified: true,
                minimum_clearance_mm: None,
                checked_pairs: 0,
            },
        }
    }

    #[test]
    fn allocated_area_counts_each_used_sheet_instance_once_and_ignores_obstacles() {
        let mut request = NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: "area".into(),
            document_id: "doc".into(),
            document_revision: 1,
            job_id: "job".into(),
            pieces: Vec::new(),
            sheets: vec![
                sheet("large", [100.0, 100.0], 1),
                sheet("small", [50.0, 50.0], 2),
            ],
            options: NestOptions::default(),
            work_budget: WorkBudget::default(),
        };
        request.sheets[0].obstacles.push(Region {
            outer: vec![
                Point { x: 1.0, y: 1.0 },
                Point { x: 2.0, y: 1.0 },
                Point { x: 2.0, y: 2.0 },
            ],
            holes: Vec::new(),
            authority: GeometryAuthority::ExactPolygon,
        });
        let placements = vec![
            placement("a", "large", "large#1"),
            placement("b", "large", "large#1"),
            placement("c", "small", "small#1"),
            placement("d", "small", "small#2"),
        ];
        assert_eq!(allocated_sheet_area(&request, &placements), 15_000.0);
        assert_eq!(allocated_sheet_area(&request, &placements[2..3]), 2_500.0);
    }

    #[test]
    fn dominated_spread_fallback_disappears_only_after_complete_better_layout() {
        let mut fallback = outcome(40_000., 1_120_000., 7, 35_000., 7);
        fallback.solver_id = "sparkline-native-lbf/0.2.0/PageSpread".into();
        let compact = outcome(80_000., 160_000., 1, 75_000., 59);
        let mut proposals = vec![fallback.clone()];
        rank_verified_proposals(&mut proposals, false);
        assert_eq!(proposals.len(), 1);
        let mut incomplete = compact.clone();
        incomplete.complete = false;
        proposals.push(incomplete);
        rank_verified_proposals(&mut proposals, false);
        assert!(proposals
            .iter()
            .any(|p| p.solver_id.ends_with("/PageSpread")));
        proposals.push(compact);
        rank_verified_proposals(&mut proposals, false);
        assert!(!proposals
            .iter()
            .any(|p| p.solver_id.ends_with("/PageSpread")));
        fallback.objective.shared_cut_mm = 100.;
        proposals = vec![fallback, outcome(80_000., 160_000., 1, 75_000., 59)];
        rank_verified_proposals(&mut proposals, true);
        assert_eq!(proposals.len(), 2);
    }

    #[test]
    fn one_full_sheet_beats_seven_small_envelopes() {
        let compact = outcome(80_000.0, 160_000.0, 1, 75_000.0, 59);
        let spread = outcome(40_000.0, 1_120_000.0, 7, 35_000.0, 7);
        assert_eq!(
            compare_outcomes(&compact, &spread),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn required_stock_ranking_prefers_compact_layout_on_equal_sheets() {
        let compact = outcome(1_200.0, 10_000.0, 1, 1_000.0, 2);
        let spread = outcome(2_000.0, 10_000.0, 1, 1_800.0, 1);
        assert_eq!(
            compare_outcomes(&compact, &spread),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn equal_required_stock_uses_allocated_area_then_stable_tiebreakers() {
        let one_large = outcome(1_000.0, 10_000.0, 1, 1_000.0, 1);
        let two_small = outcome(1_000.0, 8_000.0, 2, 1_500.0, 2);
        assert_eq!(
            compare_outcomes(&two_small, &one_large),
            std::cmp::Ordering::Less
        );
        let fewer_pages = outcome(1_000.0, 10_000.0, 1, 2_000.0, 8);
        let more_pages = outcome(1_000.0, 10_000.0, 2, 1_000.0, 1);
        assert_eq!(
            compare_outcomes(&fewer_pages, &more_pages),
            std::cmp::Ordering::Less
        );
        let compact = outcome(1_000.0, 10_000.0, 1, 1_000.0, 8);
        assert_eq!(
            compare_outcomes(&compact, &fewer_pages),
            std::cmp::Ordering::Less
        );
        let cheaper_search = outcome(1_000.0, 10_000.0, 1, 1_000.0, 4);
        assert_eq!(
            compare_outcomes(&cheaper_search, &compact),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn required_stock_applies_margin_once_to_transformed_sheet_extents() {
        let mut request = NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: "stock".into(),
            document_id: "doc".into(),
            document_revision: 1,
            job_id: "job".into(),
            pieces: vec![Piece {
                clearance: Vec::new(),
                piece_id: "piece".into(),
                member_ids: vec!["member".into()],
                group_id: None,
                regions: vec![Region {
                    outer: vec![
                        Point { x: 0.0, y: 0.0 },
                        Point { x: 10.0, y: 0.0 },
                        Point { x: 10.0, y: 20.0 },
                        Point { x: 0.0, y: 20.0 },
                    ],
                    holes: Vec::new(),
                    authority: GeometryAuthority::ExactPolygon,
                }],
                quantity: 2,
                pivot_mm: None,
                allowed_rotations_deg: vec![90.0],
            }],
            sheets: vec![sheet("stock", [100.0, 100.0], 1)],
            options: NestOptions::default(),
            work_budget: WorkBudget::default(),
        };
        request.options.edge_margin_mm = 2.0;
        let placements = vec![
            Placement {
                transform: RigidTransform {
                    rotation_deg: 90.0,
                    translation_mm: Point { x: 30.0, y: 10.0 },
                },
                ..placement("piece#1", "stock", "stock#1")
            },
            Placement {
                transform: RigidTransform {
                    rotation_deg: 90.0,
                    translation_mm: Point { x: 60.0, y: 10.0 },
                },
                ..placement("piece#2", "stock", "stock#1")
            },
        ];
        let outcome = build_outcome(
            &request,
            "hash",
            search::SearchStrategy::Area,
            placements,
            Vec::new(),
            1,
            400.0,
        );
        // Rotated extents span 50 x 10 mm; the 2 mm margin is applied once
        // around the combined sheet extent: (50 + 4) * (10 + 4).
        assert_eq!(outcome.objective.used_envelope_area_mm2, 500.0);
        assert_eq!(outcome.objective.required_stock_area_mm2, 756.0);
    }
}

#[cfg(test)]
mod topology_work_tests {
    use super::*;
    use std::cell::Cell;

    fn regular_ring(vertices: usize, radius: f64) -> Vec<Point> {
        (0..vertices)
            .map(|index| {
                let angle = std::f64::consts::TAU * index as f64 / vertices as f64;
                Point {
                    x: radius + radius * angle.cos(),
                    y: radius + radius * angle.sin(),
                }
            })
            .collect()
    }

    fn topology_request(vertices: usize) -> NestRequest {
        NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: "topology-budget".into(),
            document_id: "document".into(),
            document_revision: 1,
            job_id: "job".into(),
            pieces: vec![Piece {
                clearance: Vec::new(),
                piece_id: "piece".into(),
                member_ids: vec!["object".into()],
                group_id: None,
                regions: vec![Region {
                    outer: regular_ring(vertices, 10.0),
                    holes: Vec::new(),
                    authority: GeometryAuthority::ExactPolygon,
                }],
                quantity: 1,
                pivot_mm: None,
                allowed_rotations_deg: vec![0.0],
            }],
            sheets: vec![Sheet {
                sheet_id: "sheet".into(),
                size_mm: [30.0, 30.0],
                quantity: 1,
                obstacles: Vec::new(),
            }],
            options: NestOptions::default(),
            work_budget: WorkBudget::default(),
        }
    }

    #[test]
    fn topology_scan_observes_cancellation_inside_edge_pair_loop() {
        let request = topology_request(100);
        let calls = Cell::new(0_u32);
        let checkpoint = || {
            let next = calls.get() + 1;
            calls.set(next);
            if next >= 6 {
                Err(NestError::Cancelled)
            } else {
                Ok(())
            }
        };

        assert!(matches!(
            validate_request_with_checkpoint(&request, &checkpoint),
            Err(NestError::Cancelled)
        ));
        assert_eq!(calls.get(), 6);
    }

    #[test]
    fn topology_scan_has_an_explicit_edge_comparison_work_limit() {
        let request = topology_request(4_100);

        assert!(matches!(
            validate_request(&request),
            Err(NestError::InvalidInput(message))
                if message.contains("edge-comparison work limit")
        ));
    }
}
