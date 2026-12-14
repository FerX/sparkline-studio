//! Collision-only clearance: artwork a piece carries outside its own outline.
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

fn piece(id: &str, clearance: Vec<Region>) -> Piece {
    Piece {
        piece_id: id.into(),
        member_ids: vec![format!("obj-{id}")],
        group_id: None,
        regions: vec![rect(0., 0., 20., 20.)],
        clearance,
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0.],
    }
}

/// Two 20 mm squares on 45 x 20 mm pages: side by side they need 40 mm.
fn request(clearance: Vec<Region>) -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "op".into(),
        document_id: "doc".into(),
        document_revision: 1,
        job_id: "job".into(),
        pieces: vec![piece("a", clearance), piece("b", vec![])],
        sheets: vec![Sheet {
            sheet_id: "page".into(),
            size_mm: [45., 20.],
            quantity: 2,
            obstacles: vec![],
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 0.,
            edge_margin_mm: 0.,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: 2,
            max_candidates: 10_000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget::default(),
    }
}

fn solve(request: &NestRequest) -> NestOutcome {
    NestService
        .solve(request, &CancellationToken::default(), None)
        .unwrap()
}

#[test]
fn another_piece_stays_out_of_a_carried_clearance() {
    let plain = request(vec![]);
    let free = solve(&plain);
    assert!(free.complete);
    assert_eq!(free.objective.pages_used, 1);

    // Piece "a" carries a mark over the 20 mm to its right.
    let guarded = request(vec![rect(20., 5., 20., 10.)]);
    let outcome = solve(&guarded);
    assert!(outcome.complete);
    assert_eq!(outcome.objective.pages_used, 2);
    verify_outcome(&guarded, &outcome).unwrap();
    // Clearance is not material.
    assert_eq!(
        outcome.objective.material_area_mm2,
        free.objective.material_area_mm2
    );
    // The stock rectangle covers what the piece carries.
    assert!(outcome.objective.used_envelope_area_mm2 > free.objective.used_envelope_area_mm2);
}

#[test]
fn clearance_may_overlap_its_own_material_and_stays_on_the_sheet() {
    // The mark starts inside the square and leaves it by 10 mm.
    let request = request(vec![rect(10., 5., 20., 10.)]);
    let outcome = solve(&request);
    assert!(outcome.complete);
    verify_outcome(&request, &outcome).unwrap();
    for placement in &outcome.placements {
        if placement.piece_id == "a" {
            let x = placement.transform.translation_mm.x;
            assert!(x >= -1e-9 && x + 30. <= 45. + 1e-9, "{x}");
        }
    }
}

#[test]
fn the_independent_verifier_rejects_a_pose_inside_a_clearance() {
    let request = request(vec![rect(20., 5., 20., 10.)]);
    let mut outcome = solve(&request);
    let a = outcome
        .placements
        .iter()
        .find(|placement| placement.piece_id == "a")
        .unwrap()
        .clone();
    // Move "b" onto the page of "a", exactly over the carried mark.
    let b = outcome
        .placements
        .iter_mut()
        .find(|placement| placement.piece_id == "b")
        .unwrap();
    b.sheet_instance_id = a.sheet_instance_id.clone();
    b.transform.translation_mm = Point {
        x: a.transform.translation_mm.x + 20.,
        y: a.transform.translation_mm.y,
    };
    assert!(matches!(
        verify_outcome(&request, &outcome),
        Err(VerificationError::Collision(_))
    ));
}

#[test]
fn requests_without_clearance_keep_their_serialized_form_and_version_two_is_rejected() {
    let plain = request(vec![]);
    assert!(!serde_json::to_string(&plain).unwrap().contains("clearance"));
    let mut old = plain;
    old.schema_version = 2;
    assert!(matches!(
        NestService.solve(&old, &CancellationToken::default(), None),
        Err(service::NestError::InvalidInput(message))
            if message.contains("unsupported schema_version 2")
    ));
}

#[test]
fn invalid_clearance_geometry_is_refused() {
    let degenerate = Region {
        outer: vec![
            Point { x: 0., y: 0. },
            Point { x: 10., y: 0. },
            Point { x: 20., y: 0. },
        ],
        holes: vec![],
        authority: GeometryAuthority::ExactPolygon,
    };
    assert!(NestService
        .solve(
            &request(vec![degenerate]),
            &CancellationToken::default(),
            None
        )
        .is_err());
}
