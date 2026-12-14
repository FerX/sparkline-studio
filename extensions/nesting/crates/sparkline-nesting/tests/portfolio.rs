use sparkline_nesting::*;

fn rect(id: &str, w: f64, h: f64) -> Piece {
    Piece {
        clearance: Vec::new(),
        piece_id: id.into(),
        member_ids: vec![format!("{id}-object")],
        group_id: None,
        regions: vec![Region {
            outer: vec![
                Point { x: 0., y: 0. },
                Point { x: w, y: 0. },
                Point { x: w, y: h },
                Point { x: 0., y: h },
            ],
            holes: vec![],
            authority: GeometryAuthority::ExactPolygon,
        }],
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0., 90.],
    }
}
fn request() -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "portfolio".into(),
        document_id: "doc".into(),
        document_revision: 2,
        job_id: "job".into(),
        pieces: vec![
            rect("square", 20., 20.),
            rect("long", 50., 2.),
            rect("medium", 25., 10.),
            rect("small", 9., 8.),
        ],
        sheets: vec![Sheet {
            sheet_id: "stock".into(),
            size_mm: [80., 50.],
            quantity: 2,
            obstacles: vec![],
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 1.,
            edge_margin_mm: 1.,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: 2,
            max_candidates: 100_000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget::default(),
    }
}

#[test]
fn portfolio_is_distinct_verified_and_ranked() {
    let out = NestService
        .solve_portfolio(&request(), &NestingControl::default(), None)
        .unwrap();
    assert!(!out.proposals.is_empty() && out.proposals.len() <= 3);
    assert!(out.proposals.iter().all(|p| p.verification.verified));
    let keys: std::collections::HashSet<_> = out
        .proposals
        .iter()
        .map(|p| {
            p.placements
                .iter()
                .map(|x| {
                    format!(
                        "{}:{:.4}:{:.4}",
                        x.instance_id, x.transform.translation_mm.x, x.transform.translation_mm.y
                    )
                })
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect();
    assert_eq!(keys.len(), out.proposals.len());
    for pair in out.proposals.windows(2) {
        let rank = |value: &sparkline_nesting::NestOutcome| {
            (
                !value.complete,
                std::cmp::Reverse(value.objective.placed_count),
                value.objective.allocated_sheet_area_mm2 as u64,
                value.objective.pages_used,
            )
        };
        assert!(rank(&pair[0]) <= rank(&pair[1]));
    }
}

#[test]
fn stop_keeps_first_verified_proposal() {
    let control = NestingControl::default();
    let callback_control = control.clone();
    let progress = move |event: ProgressEvent| {
        if matches!(event, ProgressEvent::Proposal { .. }) {
            callback_control.request_stop()
        }
    };
    let out = NestService
        .solve_portfolio(&request(), &control, Some(&progress))
        .unwrap();
    assert!(out.stopped);
    assert_eq!(out.proposals.len(), 1);
    assert!(out.proposals[0].verification.verified);
}

#[test]
fn first_proposal_is_a_fast_complete_fallback_for_finite_extra_pages() {
    let mut r = request();
    r.pieces = (0..10)
        .map(|index| rect(&format!("box-panel-{index}"), 300.0, 300.0))
        .collect();
    r.sheets[0].size_mm = [400.0, 400.0];
    r.sheets[0].quantity = 10;
    r.options.max_pages = 10;
    r.options.edge_margin_mm = 5.0;
    r.work_budget.max_search_time_ms = 1_000;

    let control = NestingControl::default();
    let callback_control = control.clone();
    let progress = move |event: ProgressEvent| {
        if matches!(event, ProgressEvent::Proposal { .. }) {
            callback_control.request_stop();
        }
    };
    let out = NestService
        .solve_portfolio(&r, &control, Some(&progress))
        .unwrap();

    assert!(out.stopped);
    assert_eq!(out.proposals.len(), 1);
    assert!(out.proposals[0].complete);
    assert!(out.proposals[0].verification.verified);
    assert_eq!(out.proposals[0].placements.len(), 10);
    assert_eq!(out.proposals[0].objective.pages_used, 10);
}

#[test]
fn anytime_callback_only_receives_independently_verified_proposals() {
    use std::sync::Mutex;

    struct CapturingSink {
        proposals: Mutex<Vec<NestOutcome>>,
    }
    impl ProgressSink for CapturingSink {
        fn event(&self, _: ProgressEvent) {}

        fn verified_proposal(&self, proposal: &NestOutcome) {
            self.proposals.lock().unwrap().push(proposal.clone());
        }
    }

    let sink = CapturingSink {
        proposals: Mutex::new(Vec::new()),
    };
    let out = NestService
        .solve_portfolio(&request(), &NestingControl::default(), Some(&sink))
        .unwrap();
    let streamed = sink.proposals.into_inner().unwrap();

    assert!(!streamed.is_empty());
    assert!(streamed
        .iter()
        .all(|proposal| proposal.verification.verified));
    assert!(streamed.len() >= out.proposals.len());
}

#[test]
fn cancel_discards_instead_of_returning_portfolio() {
    let control = NestingControl::default();
    let callback_control = control.clone();
    let progress = move |event: ProgressEvent| {
        if matches!(event, ProgressEvent::Proposal { .. }) {
            callback_control.request_cancel()
        }
    };
    let result = NestService.solve_portfolio(&request(), &control, Some(&progress));
    assert!(matches!(result, Err(service::NestError::Cancelled)));
}

#[test]
fn wall_clock_budget_is_enforced() {
    let mut r = request();
    r.pieces[0].quantity = 1000;
    r.work_budget.max_search_time_ms = 1;
    let result = NestService.solve_portfolio(&r, &NestingControl::default(), None);
    assert!(matches!(result, Err(service::NestError::TimeBudget)) || result.unwrap().timed_out);
}

#[test]
fn certified_circle_proxy_is_required_exactly() {
    let shape = AnalyticShape::Circle {
        center: Point { x: 12., y: 12. },
        radius_mm: 10.,
    };
    let region = analytic::certified_proxy(shape, 0.02, "circle-source-v1").unwrap();
    assert!(region.outer.len() >= 12);
    let mut r = request();
    r.pieces = vec![Piece {
        clearance: Vec::new(),
        piece_id: "circle".into(),
        member_ids: vec!["circle-object".into()],
        group_id: None,
        regions: vec![region.clone()],
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0.],
    }];
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(out.verification.verified);
    let mut tampered = r;
    tampered.pieces[0].regions[0].outer[0].x += 0.1;
    assert!(matches!(
        NestService.solve(&tampered, &CancellationToken::default(), None),
        Err(service::NestError::InvalidInput(_))
    ));
}

#[test]
fn certified_rotated_ellipse_is_accepted() {
    let shape = AnalyticShape::Ellipse {
        center: Point { x: 15., y: 9. },
        radii_mm: [12., 5.],
        rotation_deg: 27.,
    };
    let region = analytic::certified_proxy(shape, 0.01, "ellipse-source-v1").unwrap();
    let mut r = request();
    r.pieces = vec![Piece {
        clearance: Vec::new(),
        piece_id: "ellipse".into(),
        member_ids: vec!["ellipse-object".into()],
        group_id: None,
        regions: vec![region],
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0., 90.],
    }];
    let outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(outcome.verification.verified);
}

fn concave_bezier_with_hole() -> AnalyticShape {
    AnalyticShape::BezierRegion {
        outer: BezierContour {
            start: Point { x: 0., y: 0. },
            segments: vec![
                BezierSegment::Line {
                    to: Point { x: 50., y: 0. },
                },
                BezierSegment::Cubic {
                    control1: Point { x: 60., y: 0. },
                    control2: Point { x: 60., y: 20. },
                    to: Point { x: 50., y: 20. },
                },
                BezierSegment::Line {
                    to: Point { x: 30., y: 20. },
                },
                BezierSegment::Quadratic {
                    control: Point { x: 24., y: 30. },
                    to: Point { x: 30., y: 40. },
                },
                BezierSegment::Line {
                    to: Point { x: 50., y: 40. },
                },
                BezierSegment::Cubic {
                    control1: Point { x: 60., y: 40. },
                    control2: Point { x: 60., y: 60. },
                    to: Point { x: 50., y: 60. },
                },
                BezierSegment::Line {
                    to: Point { x: 0., y: 60. },
                },
                BezierSegment::Cubic {
                    control1: Point { x: -10., y: 60. },
                    control2: Point { x: -10., y: 0. },
                    to: Point { x: 0., y: 0. },
                },
            ],
        },
        holes: vec![BezierContour {
            start: Point { x: 8., y: 15. },
            segments: vec![
                BezierSegment::Line {
                    to: Point { x: 18., y: 15. },
                },
                BezierSegment::Quadratic {
                    control: Point { x: 22., y: 15. },
                    to: Point { x: 22., y: 19. },
                },
                BezierSegment::Line {
                    to: Point { x: 22., y: 31. },
                },
                BezierSegment::Quadratic {
                    control: Point { x: 22., y: 35. },
                    to: Point { x: 18., y: 35. },
                },
                BezierSegment::Line {
                    to: Point { x: 8., y: 35. },
                },
                BezierSegment::Quadratic {
                    control: Point { x: 4., y: 35. },
                    to: Point { x: 4., y: 31. },
                },
                BezierSegment::Line {
                    to: Point { x: 4., y: 19. },
                },
                BezierSegment::Quadratic {
                    control: Point { x: 4., y: 15. },
                    to: Point { x: 8., y: 15. },
                },
            ],
        }],
    }
}

#[test]
fn certified_concave_bezier_with_hole_is_searchable_and_independently_verified() {
    let region = analytic::certified_proxy(concave_bezier_with_hole(), 0.05, "bezier-v1")
        .expect("certified proxy");
    assert!(!region.holes.is_empty());
    analytic::verify_conservative_proxy(&region).unwrap();
    let mut r = request();
    r.pieces = vec![Piece {
        clearance: Vec::new(),
        piece_id: "curved".into(),
        member_ids: vec!["curved-object".into()],
        group_id: Some("curved-group".into()),
        regions: vec![region],
        quantity: 2,
        pivot_mm: None,
        allowed_rotations_deg: vec![0., 90.],
    }];
    r.sheets[0].size_mm = [140., 80.];
    let outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(outcome.complete, "{outcome:#?}");
    assert!(outcome.verification.verified);
}

#[test]
fn bezier_proxy_tampering_and_open_contours_are_rejected() {
    let mut region =
        analytic::certified_proxy(concave_bezier_with_hole(), 0.05, "bezier-v1").unwrap();
    region.outer[0].x += 0.001;
    assert!(analytic::validate_proxy(&region).is_err());

    let mut open = concave_bezier_with_hole();
    let AnalyticShape::BezierRegion { outer, .. } = &mut open else {
        unreachable!()
    };
    outer.segments.pop();
    assert!(analytic::certified_proxy(open, 0.05, "open").is_err());

    let crossing = AnalyticShape::BezierRegion {
        outer: BezierContour {
            start: Point { x: 0., y: 0. },
            segments: vec![
                BezierSegment::Line {
                    to: Point { x: 20., y: 20. },
                },
                BezierSegment::Line {
                    to: Point { x: 0., y: 20. },
                },
                BezierSegment::Line {
                    to: Point { x: 20., y: 0. },
                },
                BezierSegment::Line {
                    to: Point { x: 0., y: 0. },
                },
            ],
        },
        holes: vec![],
    };
    assert!(analytic::certified_proxy(crossing, 0.05, "crossing").is_err());
}

#[test]
fn bezier_holes_outside_material_are_rejected() {
    let mut shape = concave_bezier_with_hole();
    let AnalyticShape::BezierRegion { holes, .. } = &mut shape else {
        unreachable!()
    };
    holes[0].start.x += 100.;
    for segment in &mut holes[0].segments {
        match segment {
            BezierSegment::Line { to } => to.x += 100.,
            BezierSegment::Quadratic { control, to } => {
                control.x += 100.;
                to.x += 100.;
            }
            BezierSegment::Cubic {
                control1,
                control2,
                to,
            } => {
                control1.x += 100.;
                control2.x += 100.;
                to.x += 100.;
            }
        }
    }
    assert!(analytic::certified_proxy(shape, 0.05, "outside-hole").is_err());
}

#[test]
fn source_bezier_sibling_holes_cannot_touch_before_conservative_offsets() {
    let rect = |x: f64, y: f64, w: f64, h: f64| sparkline_nesting::BezierContour {
        start: Point { x, y },
        segments: vec![
            BezierSegment::Line {
                to: Point { x: x + w, y },
            },
            BezierSegment::Line {
                to: Point { x: x + w, y: y + h },
            },
            BezierSegment::Line {
                to: Point { x, y: y + h },
            },
            BezierSegment::Line { to: Point { x, y } },
        ],
    };
    let shape = AnalyticShape::BezierRegion {
        outer: rect(0., 0., 10., 10.),
        holes: vec![rect(1., 1., 2., 2.), rect(3., 1., 2., 2.)],
    };
    let error = analytic::certified_proxy(shape, 0.05, "touching-source-holes").unwrap_err();
    assert!(error.to_string().contains("touch"));
}

#[test]
fn sub_error_bezier_hole_is_conservatively_filled() {
    let contour = |min: f64, max: f64| BezierContour {
        start: Point { x: min, y: min },
        segments: vec![
            BezierSegment::Line {
                to: Point { x: max, y: min },
            },
            BezierSegment::Line {
                to: Point { x: max, y: max },
            },
            BezierSegment::Line {
                to: Point { x: min, y: max },
            },
            BezierSegment::Line {
                to: Point { x: min, y: min },
            },
        ],
    };
    let region = analytic::certified_proxy(
        AnalyticShape::BezierRegion {
            outer: contour(0., 20.),
            holes: vec![contour(9.9, 10.1)],
        },
        0.5,
        "collapsed-hole",
    )
    .unwrap();
    assert!(region.holes.is_empty());
    analytic::verify_conservative_proxy(&region).unwrap();
}

#[test]
fn host_apply_adapter_rechecks_revision_and_membership() {
    let r = request();
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    let ids = r
        .pieces
        .iter()
        .flat_map(|p| p.member_ids.iter().cloned())
        .collect();
    let commands = prepare_apply(&out, "doc", 2, &ids).unwrap();
    assert_eq!(commands.len(), out.placements.len());
    assert!(prepare_apply(&out, "doc", 3, &ids).is_err());
}

#[test]
fn portfolio_is_repeatable() {
    let service = NestService;
    let first = service
        .solve_portfolio(&request(), &NestingControl::default(), None)
        .unwrap();
    let second = service
        .solve_portfolio(&request(), &NestingControl::default(), None)
        .unwrap();
    assert_eq!(first.proposals, second.proposals);
    assert_eq!(
        first.total_candidates_tested,
        second.total_candidates_tested
    );
}

#[test]
fn unlimited_time_mode_remains_cancellable() {
    let mut r = request();
    r.work_budget.max_search_time_ms = 0;
    let control = NestingControl::default();
    control.request_cancel();
    assert!(matches!(
        NestService.solve_portfolio(&r, &control, None),
        Err(service::NestError::Cancelled)
    ));
}

#[test]
fn bezier_proxy_generation_is_cooperatively_cancellable() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let checks = AtomicUsize::new(0);
    let checkpoint = || {
        if checks.fetch_add(1, Ordering::Relaxed) >= 8 {
            Err(service::NestError::Cancelled)
        } else {
            Ok(())
        }
    };
    assert!(matches!(
        analytic::certified_proxy_with_checkpoint(
            concave_bezier_with_hole(),
            0.001,
            "cancelled-bezier",
            &checkpoint,
        ),
        Err(service::NestError::Cancelled)
    ));
}

#[test]
fn wall_clock_budget_covers_bezier_certificate_validation() {
    let region =
        analytic::certified_proxy(concave_bezier_with_hole(), 0.01, "budget-bezier").unwrap();
    let mut r = request();
    r.pieces = vec![Piece {
        clearance: Vec::new(),
        piece_id: "curved".into(),
        member_ids: vec!["curved-object".into()],
        group_id: None,
        regions: vec![region],
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0.],
    }];
    r.work_budget.max_search_time_ms = 1;
    assert!(matches!(
        NestService.solve_portfolio(&r, &NestingControl::default(), None),
        Err(service::NestError::TimeBudget)
    ));
}

#[test]
fn common_line_objective_is_verified_and_does_not_relax_collisions() {
    let mut request = request();
    request.pieces = vec![rect("left", 10.0, 10.0), rect("right", 10.0, 10.0)];
    request.sheets[0].size_mm = [20.0, 10.0];
    request.options.edge_margin_mm = 0.0;
    request.options.spacing_mm = 0.0;
    request.options.prefer_common_lines = true;
    let portfolio = NestService
        .solve_portfolio(&request, &NestingControl::default(), None)
        .unwrap();
    let best = &portfolio.proposals[0];
    assert!(best.complete);
    assert!((best.objective.shared_cut_mm - 10.0).abs() < 1e-7);
    verify_outcome(&request, best).unwrap();
    let mut forged = best.clone();
    forged.objective.shared_cut_mm += 1.0;
    assert!(verify_outcome(&request, &forged).is_err());
    let mut collision = best.clone();
    collision.placements[1].transform = collision.placements[0].transform;
    assert!(verify_outcome(&request, &collision).is_err());
}

#[test]
fn stop_inside_next_trial_returns_only_previously_verified_portfolio() {
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    let control = NestingControl::default();
    let has_proposal = AtomicBool::new(false);
    let candidates_at_stop = AtomicU64::new(0);
    let searches_after_proposal = AtomicUsize::new(0);
    let verifies_after_stop = AtomicUsize::new(0);
    let progress = |event: ProgressEvent| match event {
        ProgressEvent::Proposal { .. } => has_proposal.store(true, Ordering::Relaxed),
        ProgressEvent::Search {
            candidates_tested, ..
        } if has_proposal.load(Ordering::Relaxed) => {
            searches_after_proposal.fetch_add(1, Ordering::Relaxed);
            candidates_at_stop.store(candidates_tested, Ordering::Relaxed);
            control.request_stop();
        }
        ProgressEvent::Verify { .. } if control.stop.is_cancelled() => {
            verifies_after_stop.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    };
    let out = NestService
        .solve_portfolio(&request(), &control, Some(&progress))
        .unwrap();
    assert!(out.stopped && !out.timed_out);
    assert!(has_proposal.load(Ordering::Relaxed));
    assert!(candidates_at_stop.load(Ordering::Relaxed) > 0);
    assert_eq!(searches_after_proposal.load(Ordering::Relaxed), 1);
    assert_eq!(verifies_after_stop.load(Ordering::Relaxed), 0);
    assert_eq!(out.proposals.len(), 1);
    assert!(out.proposals[0].verification.verified);
}
