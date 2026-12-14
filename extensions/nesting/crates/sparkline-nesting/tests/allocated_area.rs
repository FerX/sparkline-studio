use sparkline_nesting::*;

fn rect(id: &str, width: f64, height: f64, quantity: u32) -> Piece {
    Piece {
        clearance: Vec::new(),
        piece_id: id.into(),
        member_ids: vec![format!("{id}-member")],
        group_id: None,
        regions: vec![Region {
            outer: vec![
                Point { x: 0.0, y: 0.0 },
                Point { x: width, y: 0.0 },
                Point {
                    x: width,
                    y: height,
                },
                Point { x: 0.0, y: height },
            ],
            holes: Vec::new(),
            authority: GeometryAuthority::ExactPolygon,
        }],
        quantity,
        pivot_mm: None,
        allowed_rotations_deg: vec![0.0],
    }
}

fn request(pieces: Vec<Piece>, sheet_quantity: u32) -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "allocated-area".into(),
        document_id: "document".into(),
        document_revision: 1,
        job_id: "job".into(),
        pieces,
        sheets: vec![Sheet {
            sheet_id: "sheet".into(),
            size_mm: [50.0, 50.0],
            quantity: sheet_quantity,
            obstacles: Vec::new(),
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 0.0,
            edge_margin_mm: 0.0,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::AllowPartial,
            max_pages: sheet_quantity,
            max_candidates: 20_000,
            max_axis_candidates: 32,
        },
        work_budget: WorkBudget::default(),
    }
}

#[test]
fn repeated_instances_on_one_sheet_count_allocated_area_once() {
    let request = request(vec![rect("small", 10.0, 10.0, 2)], 1);
    let outcome = NestService
        .solve(&request, &CancellationToken::default(), None)
        .unwrap();
    assert!(outcome.complete);
    assert_eq!(outcome.objective.pages_used, 1);
    assert_eq!(outcome.objective.allocated_sheet_area_mm2, 2_500.0);
    verify_outcome(&request, &outcome).unwrap();
}

#[test]
fn repeated_sheet_instances_each_contribute_their_real_area() {
    let request = request(vec![rect("large", 40.0, 40.0, 2)], 2);
    let outcome = NestService
        .solve(&request, &CancellationToken::default(), None)
        .unwrap();
    assert!(outcome.complete);
    assert_eq!(outcome.objective.pages_used, 2);
    assert_eq!(outcome.objective.allocated_sheet_area_mm2, 5_000.0);
    verify_outcome(&request, &outcome).unwrap();
}

#[test]
fn partial_result_counts_only_used_sheets_and_obstacles_do_not_change_area() {
    let mut request = request(
        vec![
            rect("fits", 10.0, 10.0, 1),
            rect("too-large", 60.0, 60.0, 1),
        ],
        1,
    );
    request.sheets[0].obstacles.push(Region {
        outer: vec![
            Point { x: 0.0, y: 0.0 },
            Point { x: 5.0, y: 0.0 },
            Point { x: 5.0, y: 5.0 },
            Point { x: 0.0, y: 5.0 },
        ],
        holes: Vec::new(),
        authority: GeometryAuthority::ExactPolygon,
    });
    let outcome = NestService
        .solve(&request, &CancellationToken::default(), None)
        .unwrap();
    assert!(!outcome.complete);
    assert_eq!(outcome.placements.len(), 1);
    assert_eq!(outcome.unplaced.len(), 1);
    assert_eq!(outcome.objective.allocated_sheet_area_mm2, 2_500.0);
    verify_outcome(&request, &outcome).unwrap();
}

#[test]
fn schema_version_one_is_rejected_instead_of_guessing_the_new_objective() {
    let mut request = request(vec![rect("piece", 10.0, 10.0, 1)], 1);
    request.schema_version = 1;
    assert!(matches!(
        NestService.solve(&request, &CancellationToken::default(), None),
        Err(service::NestError::InvalidInput(message))
            if message.contains("unsupported schema_version 1")
    ));
}
