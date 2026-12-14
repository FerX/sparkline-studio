use sparkline_nesting::*;

fn rect(x: f64, y: f64, width: f64, height: f64) -> Region {
    Region {
        outer: vec![
            Point { x, y },
            Point { x: x + width, y },
            Point {
                x: x + width,
                y: y + height,
            },
            Point { x, y: y + height },
        ],
        holes: Vec::new(),
        authority: GeometryAuthority::ExactPolygon,
    }
}

fn ring_with_hole() -> Region {
    Region {
        outer: rect(0.0, 0.0, 40.0, 40.0).outer,
        holes: vec![rect(8.0, 8.0, 24.0, 24.0).outer],
        authority: GeometryAuthority::ExactPolygon,
    }
}

fn request(regions: Vec<Region>, allow_parts_in_holes: bool) -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "topology".into(),
        document_id: "document".into(),
        document_revision: 1,
        job_id: "job".into(),
        pieces: vec![Piece {
            clearance: Vec::new(),
            piece_id: "compound-piece".into(),
            member_ids: vec!["compound-object".into()],
            group_id: None,
            regions,
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.0],
        }],
        sheets: vec![Sheet {
            sheet_id: "sheet".into(),
            size_mm: [80.0, 80.0],
            quantity: 1,
            obstacles: Vec::new(),
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 0.0,
            edge_margin_mm: 0.0,
            allow_parts_in_holes,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: 1,
            max_candidates: 10_000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget::default(),
    }
}

fn solve(request: &NestRequest) -> Result<NestOutcome, service::NestError> {
    NestService.solve(request, &CancellationToken::default(), None)
}

#[test]
fn intrinsic_island_inside_hole_is_valid_when_external_hole_packing_is_disabled() {
    let request = request(vec![ring_with_hole(), rect(14.0, 14.0, 12.0, 12.0)], false);

    let outcome = solve(&request).expect("intrinsic topology must not depend on packing policy");
    assert!(outcome.complete);
    assert!(outcome.verification.verified);
    assert_eq!(outcome.placements.len(), 1);
}

#[test]
fn intrinsic_island_inside_hole_remains_valid_when_external_hole_packing_is_enabled() {
    let request = request(vec![ring_with_hole(), rect(14.0, 14.0, 12.0, 12.0)], true);

    let outcome = solve(&request).expect("valid intrinsic topology");
    assert!(outcome.complete);
    assert!(outcome.verification.verified);
}

#[test]
fn intrinsic_material_overlap_is_rejected_under_both_hole_policies() {
    for allow_parts_in_holes in [false, true] {
        let request = request(
            vec![ring_with_hole(), rect(0.0, 12.0, 12.0, 12.0)],
            allow_parts_in_holes,
        );

        assert!(matches!(
            solve(&request),
            Err(service::NestError::InvalidInput(message))
                if message.contains("rigid material regions overlap")
        ));
    }
}

#[test]
fn hole_touching_outer_boundary_is_rejected() {
    let malformed = Region {
        outer: rect(0.0, 0.0, 40.0, 40.0).outer,
        holes: vec![rect(0.0, 10.0, 12.0, 12.0).outer],
        authority: GeometryAuthority::ExactPolygon,
    };

    assert!(matches!(
        solve(&request(vec![malformed], false)),
        Err(service::NestError::InvalidInput(message))
            if message.contains("hole boundaries must not touch or cross")
    ));
}

#[test]
fn hole_crossing_a_concave_outer_boundary_is_rejected() {
    let malformed = Region {
        outer: vec![
            Point { x: 0.0, y: 0.0 },
            Point { x: 10.0, y: 0.0 },
            Point { x: 10.0, y: 10.0 },
            Point { x: 6.0, y: 10.0 },
            Point { x: 6.0, y: 4.0 },
            Point { x: 4.0, y: 4.0 },
            Point { x: 4.0, y: 10.0 },
            Point { x: 0.0, y: 10.0 },
        ],
        holes: vec![rect(3.0, 3.0, 4.0, 2.0).outer],
        authority: GeometryAuthority::ExactPolygon,
    };

    assert!(matches!(
        solve(&request(vec![malformed], false)),
        Err(service::NestError::InvalidInput(message))
            if message.contains("hole boundaries must not touch or cross")
    ));
}

#[test]
fn overlapping_sibling_holes_are_rejected() {
    let malformed = Region {
        outer: rect(0.0, 0.0, 50.0, 50.0).outer,
        holes: vec![
            rect(5.0, 5.0, 20.0, 20.0).outer,
            rect(15.0, 15.0, 20.0, 20.0).outer,
        ],
        authority: GeometryAuthority::ExactPolygon,
    };

    assert!(matches!(
        solve(&request(vec![malformed], false)),
        Err(service::NestError::InvalidInput(message))
            if message.contains("holes must be disjoint and non-nested")
    ));
}

#[test]
fn nested_sibling_holes_are_rejected() {
    let malformed = Region {
        outer: rect(0.0, 0.0, 50.0, 50.0).outer,
        holes: vec![
            rect(5.0, 5.0, 30.0, 30.0).outer,
            rect(12.0, 12.0, 5.0, 5.0).outer,
        ],
        authority: GeometryAuthority::ExactPolygon,
    };

    assert!(matches!(
        solve(&request(vec![malformed], false)),
        Err(service::NestError::InvalidInput(message))
            if message.contains("holes must be disjoint and non-nested")
    ));
}

#[test]
fn external_piece_hole_placement_remains_forbidden_without_opt_in() {
    let external_ring = Region {
        outer: rect(0.0, 0.0, 50.0, 50.0).outer,
        holes: vec![rect(10.0, 10.0, 30.0, 30.0).outer],
        authority: GeometryAuthority::ExactPolygon,
    };
    let mut disabled = request(vec![external_ring], false);
    disabled.pieces.push(Piece {
        clearance: Vec::new(),
        piece_id: "external-piece".into(),
        member_ids: vec!["external-object".into()],
        group_id: None,
        regions: vec![rect(0.0, 0.0, 20.0, 20.0)],
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0.0],
    });
    disabled.sheets[0].size_mm = [55.0, 55.0];
    disabled.options.incomplete_policy = IncompletePolicy::AllowPartial;
    let disabled_outcome = solve(&disabled).expect("bounded partial result");
    assert!(!disabled_outcome.complete);
    assert_eq!(disabled_outcome.placements.len(), 1);
}
