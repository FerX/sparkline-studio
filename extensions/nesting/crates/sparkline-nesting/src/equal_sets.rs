//! Complete-set projection never creates or changes a placement transform.
use crate::{dto::*, service::NestError};
use std::collections::HashMap;

pub(crate) fn validate_request(request: &NestRequest) -> Result<(), NestError> {
    let quantity = request.pieces.first().map(|p| p.quantity).unwrap_or(0);
    if quantity == 0
        || request.pieces.iter().any(|p| p.quantity != quantity)
        || request.sheets.len() != 1
        || request.sheets[0].quantity != 1
        || request.options.incomplete_policy != IncompletePolicy::AllowPartial
    {
        return Err(NestError::InvalidInput("Equal-set Fill requires equal quantities on one finite sheet with partial speculative capacity".into()));
    }
    Ok(())
}

pub fn verify_counts(request: &NestRequest, outcome: &NestOutcome) -> Result<(), NestError> {
    validate_request(request)?;
    let mut counts: HashMap<&str, usize> = request
        .pieces
        .iter()
        .map(|p| (p.piece_id.as_str(), 0))
        .collect();
    for placement in &outcome.placements {
        *counts
            .get_mut(placement.piece_id.as_str())
            .ok_or_else(|| NestError::InvalidInput("Unknown Fill source type".into()))? += 1;
    }
    let copies = counts.values().next().copied().unwrap_or(0);
    if copies == 0 || counts.values().any(|count| *count != copies) {
        return Err(NestError::InvalidInput("Fill requires at least one complete set and the same number of copies for every selected type".into()));
    }
    Ok(())
}

pub(crate) fn retain_complete_sets(
    request: &NestRequest,
    placements: &mut Vec<Placement>,
    unplaced: &mut Vec<Unplaced>,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<f64, NestError> {
    let mut counts: HashMap<&str, usize> = request
        .pieces
        .iter()
        .map(|p| (p.piece_id.as_str(), 0))
        .collect();
    for p in placements.iter() {
        checkpoint()?;
        *counts
            .get_mut(p.piece_id.as_str())
            .ok_or_else(|| NestError::InvalidInput("Unknown Fill type".into()))? += 1;
    }
    let complete = counts.values().min().copied().unwrap_or(0);
    counts.values_mut().for_each(|n| *n = 0);
    let mut area = 0.;
    let mut kept = Vec::with_capacity(placements.len());
    for p in placements.drain(..) {
        checkpoint()?;
        let count = counts.get_mut(p.piece_id.as_str()).unwrap();
        if *count < complete {
            *count += 1;
            let piece = request
                .pieces
                .iter()
                .find(|piece| piece.piece_id == p.piece_id)
                .unwrap();
            area += piece
                .regions
                .iter()
                .map(crate::geom::region_area)
                .sum::<f64>();
            kept.push(p);
        } else {
            unplaced.push(Unplaced {
                instance_id: p.instance_id,
                piece_id: p.piece_id,
                reason_code: "incomplete-set".into(),
                explanation: "Kept only complete sets with equal copies of every selected type."
                    .into(),
            });
        }
    }
    *placements = kept;
    Ok(area)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NestService, NestingControl};
    fn fixture() -> NestRequest {
        let mut request: NestRequest =
            serde_json::from_str(include_str!("../../../fixtures/quality-232/tiles10.json"))
                .unwrap();
        let mut second = request.pieces[0].clone();
        second.piece_id = "second".into();
        second.member_ids = vec!["second-source".into()];
        request.pieces.truncate(1);
        request.pieces[0].quantity = 100;
        second.quantity = 100;
        request.pieces.push(second);
        request.sheets.truncate(1);
        request.sheets[0].quantity = 1;
        request.sheets[0].size_mm = [50., 50.];
        request.options.incomplete_policy = IncompletePolicy::AllowPartial;
        request.options.max_pages = 1;
        request.options.max_candidates = 1000;
        request.work_budget.max_search_time_ms = 2000;
        request
    }
    #[test]
    fn candidate_limit_and_stop_publish_only_balanced_verified_sets() {
        let request = fixture();
        let control = NestingControl::default();
        struct Sink<'a>(&'a NestingControl, &'a NestRequest);
        impl crate::ProgressSink for Sink<'_> {
            fn event(&self, _: ProgressEvent) {}
            fn verified_proposal(&self, outcome: &NestOutcome) {
                verify_counts(self.1, outcome).unwrap();
                crate::verify_outcome(self.1, outcome).unwrap();
                self.0.request_stop();
            }
        }
        let result = NestService
            .solve_equal_sets(&request, &control, Some(&Sink(&control, &request)))
            .unwrap();
        assert!(result.stopped);
        assert!(!result.proposals.is_empty());
        for p in result.proposals {
            verify_counts(&request, &p).unwrap();
        }
        let cancel = NestingControl::default();
        cancel.request_cancel();
        assert!(matches!(
            NestService.solve_equal_sets(&request, &cancel, None),
            Err(NestError::Cancelled)
        ));
    }
    #[test]
    fn zero_complete_sets_and_unequal_capacity_never_publish_a_partial_type() {
        let mut request = fixture();
        request.pieces[1].regions[0].outer.iter_mut().for_each(|p| {
            p.x *= 1000.;
            p.y *= 1000.;
        });
        let result = NestService
            .solve_equal_sets(&request, &NestingControl::default(), None)
            .unwrap();
        assert!(result.proposals.is_empty());
        request.pieces[1].quantity = 2;
        assert!(NestService
            .solve_equal_sets(&request, &NestingControl::default(), None)
            .is_err());
    }

    #[test]
    fn triangular_pair_shares_an_oblique_edge_and_preserves_copy_count() {
        let mut request = fixture();
        request.pieces.truncate(1);
        let piece = &mut request.pieces[0];
        piece.quantity = 2;
        piece.allowed_rotations_deg = vec![0., 180.];
        piece.regions[0].outer = vec![
            Point { x: 0., y: 8. },
            Point { x: 5., y: 0. },
            Point { x: 10., y: 8. },
        ];
        request.options.spacing_mm = 0.;
        request.options.prefer_common_lines = true;
        let portfolio = NestService
            .solve_equal_sets(&request, &NestingControl::default(), None)
            .unwrap();
        let proposal = &portfolio.proposals[0];
        verify_counts(&request, proposal).unwrap();
        crate::verify_outcome(&request, proposal).unwrap();
        assert!(proposal.solver_id.ends_with("/ShelfPairedTriangles"));
        assert_eq!(proposal.placements.len(), 2);
        assert_ne!(
            proposal.placements[0].transform.rotation_deg,
            proposal.placements[1].transform.rotation_deg
        );
        assert!((proposal.objective.shared_cut_mm - 89_f64.sqrt()).abs() < 1e-7);
    }

    #[test]
    fn repeating_triangular_pairs_share_the_edges_between_pairs() {
        let mut request = fixture();
        request.pieces.truncate(1);
        let piece = &mut request.pieces[0];
        piece.quantity = 4;
        piece.allowed_rotations_deg = vec![0., 180.];
        piece.regions[0].outer = vec![
            Point { x: 8., y: 0. },
            Point { x: 0., y: 5. },
            Point { x: 8., y: 10. },
        ];
        request.options.spacing_mm = 0.;
        request.options.prefer_common_lines = true;
        let portfolio = NestService
            .solve_equal_sets(&request, &NestingControl::default(), None)
            .unwrap();
        let proposal = &portfolio.proposals[0];
        crate::verify_outcome(&request, proposal).unwrap();
        assert_eq!(proposal.placements.len(), 4);
        assert!((proposal.objective.shared_cut_mm - (3.0 * 89_f64.sqrt())).abs() < 1e-7);
        request.pieces[0].quantity = 100;
        let portfolio = NestService
            .solve_equal_sets(&request, &NestingControl::default(), None)
            .unwrap();
        let proposal = &portfolio.proposals[0];
        crate::verify_outcome(&request, proposal).unwrap();
        assert!(proposal.placements.len() > 4 && proposal.placements.len() < 100);
    }

    #[test]
    fn shelf_seed_fills_many_rows_with_balanced_verified_copies() {
        let mut request = fixture();
        request.sheets[0].size_mm = [300., 220.];
        request.options.edge_margin_mm = 5.;
        request.options.spacing_mm = 1.;
        request.options.max_candidates = 2000;
        request.work_budget.max_strategies = 1;
        for shared_cuts in [false, true] {
            request.options.prefer_common_lines = shared_cuts;
            if shared_cuts {
                request.options.spacing_mm = 0.;
            }
            let result = NestService
                .solve_equal_sets(&request, &NestingControl::default(), None)
                .unwrap();
            let best = &result.proposals[0];
            verify_counts(&request, best).unwrap();
            crate::verify_outcome(&request, best).unwrap();
            assert!(best.placements.len() >= 100);
            assert!(best.solver_id.ends_with("/Shelf"));
            if shared_cuts {
                assert!(best.objective.shared_cut_mm > 0.);
            }
        }
    }
}

#[cfg(test)]
mod interruption_tests {
    use super::*;
    use crate::{
        search::{run_search, SearchStrategy},
        CancellationToken,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    #[test]
    fn deadline_and_stop_keep_a_complete_set_but_cancel_discards_everything() {
        let mut request: NestRequest =
            serde_json::from_str(include_str!("../../../fixtures/quality-232/tiles10.json"))
                .unwrap();
        request.pieces.truncate(1);
        request.pieces[0].quantity = 20;
        let mut other = request.pieces[0].clone();
        other.piece_id = "other".into();
        other.member_ids = vec!["other".into()];
        request.pieces.push(other);
        request.sheets.truncate(1);
        request.sheets[0].quantity = 1;
        request.sheets[0].size_mm = [100., 100.];
        request.options.incomplete_policy = IncompletePolicy::AllowPartial;
        for kind in 0..3 {
            let reached = AtomicBool::new(false);
            let cancel = CancellationToken::default();
            let progress = |event| {
                if let ProgressEvent::Search { placed, .. } = event {
                    if placed >= 2 {
                        reached.store(true, Ordering::Relaxed);
                        if kind == 2 {
                            cancel.cancel();
                        }
                    }
                }
            };
            let check = || {
                if reached.load(Ordering::Relaxed) {
                    if kind == 0 {
                        Err(NestError::TimeBudget)
                    } else {
                        Err(NestError::Cancelled)
                    }
                } else {
                    Ok(())
                }
            };
            let result = run_search(
                &request,
                &cancel,
                &progress,
                SearchStrategy::Area,
                &check,
                true,
            );
            if kind == 2 {
                assert!(matches!(result, Err(NestError::Cancelled)));
            } else {
                let result = result.unwrap();
                assert_eq!(result.timed_out, kind == 0);
                let mut placed = result.placements;
                let mut unplaced = result.unplaced;
                retain_complete_sets(&request, &mut placed, &mut unplaced, &|| Ok(())).unwrap();
                assert_eq!(placed.len(), 2);
                assert_eq!(placed.iter().filter(|p| p.piece_id == "other").count(), 1);
            }
        }
    }
}
