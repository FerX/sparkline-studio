use sparkline_nesting::*;

fn rect(x: f64, y: f64, w: f64, h: f64) -> Region {
    Region {
        outer: vec![
            Point { x, y },
            Point { x: x + w, y },
            Point { x: x + w, y: y + h },
            Point { x, y: y + h },
        ],
        holes: vec![],
        authority: GeometryAuthority::ExactPolygon,
    }
}
fn request(quantity: u32) -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "cancel-op".into(),
        document_id: "doc".into(),
        document_revision: 1,
        job_id: "job".into(),
        pieces: vec![Piece {
            clearance: Vec::new(),
            piece_id: "part".into(),
            member_ids: vec!["object".into()],
            group_id: None,
            regions: vec![rect(0., 0., 8., 8.)],
            quantity,
            pivot_mm: None,
            allowed_rotations_deg: vec![0., 90.],
        }],
        sheets: vec![Sheet {
            sheet_id: "stock".into(),
            size_mm: [400., 400.],
            quantity: 1,
            obstacles: vec![],
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 1.,
            edge_margin_mm: 1.,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::AllowPartial,
            max_pages: 1,
            max_candidates: 1_000_000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget::default(),
    }
}

#[test]
fn cancellation_during_search_is_bounded() {
    let token = CancellationToken::default();
    let callback_token = token.clone();
    let progress = move |event: ProgressEvent| {
        if matches!(event, ProgressEvent::Search { placed: 1, .. }) {
            callback_token.cancel();
        }
    };
    let result = NestService.solve(&request(200), &token, Some(&progress));
    assert!(matches!(result, Err(service::NestError::Cancelled)));
}

#[test]
fn vertex_budget_fails_before_search() {
    let mut r = request(1);
    r.work_budget.max_vertices = 3;
    assert!(matches!(
        NestService.solve(&r, &CancellationToken::default(), None),
        Err(service::NestError::InvalidInput(_))
    ));
}

#[test]
fn stale_fingerprint_is_rejected() {
    let r = request(2);
    let mut out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    out.request_sha256 = "stale".into();
    assert!(verify_outcome(&r, &out).is_err());
}

#[test]
fn obstacle_is_respected() {
    let mut r = request(4);
    r.sheets[0].size_mm = [40., 40.];
    r.sheets[0].obstacles = vec![rect(0., 0., 20., 40.)];
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(out.verification.verified);
    for p in out.placements {
        assert!(p.transform.translation_mm.x >= 21. - 1e-8);
    }
}

#[test]
fn candidate_budget_accounts_for_every_instance() {
    let mut r = request(20);
    r.options.max_candidates = 1;
    r.options.incomplete_policy = IncompletePolicy::AllowPartial;
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert_eq!(out.placements.len() + out.unplaced.len(), 20);
    assert!(out.verification.verified);
}

#[test]
fn duplicate_piece_sheet_and_member_ids_are_rejected() {
    let mut duplicate_piece = request(1);
    duplicate_piece
        .pieces
        .push(duplicate_piece.pieces[0].clone());
    assert!(NestService
        .solve(&duplicate_piece, &CancellationToken::default(), None)
        .is_err());

    let mut duplicate_sheet = request(1);
    duplicate_sheet
        .sheets
        .push(duplicate_sheet.sheets[0].clone());
    assert!(NestService
        .solve(&duplicate_sheet, &CancellationToken::default(), None)
        .is_err());

    let mut duplicate_member = request(1);
    let mut other = duplicate_member.pieces[0].clone();
    other.piece_id = "other".into();
    duplicate_member.pieces.push(other);
    assert!(NestService
        .solve(&duplicate_member, &CancellationToken::default(), None)
        .is_err());
}

#[test]
fn overlapping_regions_in_a_rigid_piece_are_rejected() {
    let mut r = request(1);
    r.pieces[0].regions.push(rect(4., 4., 8., 8.));
    assert!(matches!(
        NestService.solve(&r, &CancellationToken::default(), None),
        Err(service::NestError::InvalidInput(message)) if message.contains("rigid material regions overlap")
    ));
}

#[test]
fn input_byte_budget_is_enforced() {
    let mut r = request(1);
    r.work_budget.max_input_bytes = 1;
    assert!(matches!(
        NestService.solve(&r, &CancellationToken::default(), None),
        Err(service::NestError::InvalidInput(message)) if message.contains("max_input_bytes")
    ));
}

#[test]
fn verifier_rejects_forbidden_rotation_and_out_of_margin_placement() {
    let r = request(1);
    let mut outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    outcome.placements[0].transform.rotation_deg = 45.;
    assert!(matches!(
        verify_outcome(&r, &outcome),
        Err(verify::VerificationError::Transform(_))
    ));

    let mut outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    outcome.placements[0].transform.translation_mm = Point { x: 0., y: 0. };
    assert!(matches!(
        verify_outcome(&r, &outcome),
        Err(verify::VerificationError::Containment(_))
    ));
}

#[test]
fn verifier_rejects_duplicate_and_missing_instance_accounting() {
    let r = request(2);
    let outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    let mut duplicate = outcome.clone();
    duplicate.placements[1].instance_id = duplicate.placements[0].instance_id.clone();
    assert!(matches!(
        verify_outcome(&r, &duplicate),
        Err(verify::VerificationError::Identity(_))
    ));

    let mut missing = outcome;
    missing.placements.pop();
    missing.objective.placed_count -= 1;
    assert!(matches!(
        verify_outcome(&r, &missing),
        Err(verify::VerificationError::Completion(_))
    ));
}

#[test]
fn verifier_rejects_forged_objective() {
    let r = request(2);
    let mut outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    outcome.objective.used_envelope_area_mm2 += 1.;
    assert!(matches!(
        verify_outcome(&r, &outcome),
        Err(verify::VerificationError::Completion(_))
    ));
}

#[test]
fn verifier_rejects_forged_allocated_sheet_area() {
    let r = request(2);
    let mut outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    outcome.objective.allocated_sheet_area_mm2 += 1.0;
    assert!(matches!(
        verify_outcome(&r, &outcome),
        Err(verify::VerificationError::Completion(_))
    ));
}

#[test]
fn verifier_rejects_forged_required_stock_area() {
    let r = request(2);
    let mut outcome = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    outcome.objective.required_stock_area_mm2 += 1.0;
    assert!(matches!(
        verify_outcome(&r, &outcome),
        Err(verify::VerificationError::Completion(_))
    ));
}
