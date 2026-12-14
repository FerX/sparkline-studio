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
fn request() -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "op".into(),
        document_id: "doc".into(),
        document_revision: 7,
        job_id: "job".into(),
        pieces: vec![Piece {
            clearance: Vec::new(),
            piece_id: "a".into(),
            member_ids: vec!["obj-a".into()],
            group_id: None,
            regions: vec![rect(0., 0., 40., 20.)],
            quantity: 6,
            pivot_mm: None,
            allowed_rotations_deg: vec![0., 90.],
        }],
        sheets: vec![Sheet {
            sheet_id: "page".into(),
            size_mm: [100., 50.],
            quantity: 2,
            obstacles: vec![],
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 2.,
            edge_margin_mm: 1.,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: 2,
            max_candidates: 10000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget::default(),
    }
}

#[test]
fn deterministic_multi_page_and_verified() {
    let s = NestService;
    let a = s
        .solve(&request(), &CancellationToken::default(), None)
        .unwrap();
    let b = s
        .solve(&request(), &CancellationToken::default(), None)
        .unwrap();
    assert_eq!(a.placements, b.placements);
    assert!(a.complete);
    assert!(a.verification.verified);
    assert!(a.objective.pages_used >= 2);
}

#[test]
fn rigid_group_membership_is_preserved() {
    let mut r = request();
    r.pieces[0].member_ids = vec!["outline".into(), "engraving".into()];
    r.pieces[0].regions = vec![rect(0., 0., 20., 10.), rect(25., 0., 5., 5.)];
    r.pieces[0].quantity = 1;
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert_eq!(out.placements[0].member_ids, r.pieces[0].member_ids);
}

#[test]
fn cancellation_is_observed() {
    let token = CancellationToken::default();
    token.cancel();
    assert!(matches!(
        NestService.solve(&request(), &token, None),
        Err(service::NestError::Cancelled)
    ));
}

#[test]
fn invalid_candidate_is_rejected() {
    let r = request();
    let mut out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    // Force the same physical sheet and complete pose: an anytime solver may
    // legitimately put these instances at equal coordinates on different sheets.
    out.placements[1].sheet_instance_id = out.placements[0].sheet_instance_id.clone();
    out.placements[1].sheet_id = out.placements[0].sheet_id.clone();
    out.placements[1].transform = out.placements[0].transform;
    assert!(verify_outcome(&r, &out).is_err());
}

#[test]
fn concave_and_hole_policy() {
    let mut r = request();
    r.pieces = vec![
        Piece {
            clearance: Vec::new(),
            piece_id: "ring".into(),
            member_ids: vec!["ring".into()],
            group_id: None,
            regions: vec![Region {
                outer: rect(0., 0., 50., 50.).outer,
                holes: vec![rect(10., 10., 30., 30.).outer],
                authority: GeometryAuthority::ExactPolygon,
            }],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        },
        Piece {
            clearance: Vec::new(),
            piece_id: "inside".into(),
            member_ids: vec!["inside".into()],
            group_id: None,
            regions: vec![rect(0., 0., 20., 20.)],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        },
    ];
    r.sheets[0].size_mm = [55., 55.];
    r.options.edge_margin_mm = 0.;
    r.options.spacing_mm = 0.;
    r.options.allow_parts_in_holes = true;
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(out.complete, "{out:#?}");
    assert!(out.verification.verified);
}

#[test]
fn hole_placement_requires_explicit_opt_in() {
    let mut r = request();
    r.pieces = vec![
        Piece {
            clearance: Vec::new(),
            piece_id: "ring".into(),
            member_ids: vec!["ring".into()],
            group_id: None,
            regions: vec![Region {
                outer: rect(0., 0., 50., 50.).outer,
                holes: vec![rect(10., 10., 30., 30.).outer],
                authority: GeometryAuthority::ExactPolygon,
            }],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        },
        Piece {
            clearance: Vec::new(),
            piece_id: "inside".into(),
            member_ids: vec!["inside".into()],
            group_id: None,
            regions: vec![rect(0., 0., 20., 20.)],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        },
    ];
    r.sheets[0].size_mm = [55., 55.];
    r.sheets[0].quantity = 1;
    r.options.max_pages = 1;
    r.options.edge_margin_mm = 0.;
    r.options.spacing_mm = 0.;
    r.options.allow_parts_in_holes = false;
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(!out.complete);
    assert!(out.placements.is_empty());
}

#[test]
fn concave_notch_accepts_overlapping_envelopes() {
    let mut r = request();
    r.pieces = vec![
        Piece {
            clearance: Vec::new(),
            piece_id: "l".into(),
            member_ids: vec!["l".into()],
            group_id: None,
            regions: vec![Region {
                outer: vec![
                    Point { x: 0., y: 0. },
                    Point { x: 20., y: 0. },
                    Point { x: 20., y: 8. },
                    Point { x: 8., y: 8. },
                    Point { x: 8., y: 20. },
                    Point { x: 0., y: 20. },
                ],
                holes: vec![],
                authority: GeometryAuthority::ExactPolygon,
            }],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        },
        Piece {
            clearance: Vec::new(),
            piece_id: "notch".into(),
            member_ids: vec!["notch".into()],
            group_id: None,
            regions: vec![rect(0., 0., 11., 11.)],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        },
    ];
    r.sheets[0].size_mm = [20., 20.];
    r.sheets[0].quantity = 1;
    r.options.max_pages = 1;
    r.options.spacing_mm = 0.;
    r.options.edge_margin_mm = 0.;
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(out.complete, "{out:#?}");
    let l = &out
        .placements
        .iter()
        .find(|p| p.piece_id == "l")
        .unwrap()
        .transform
        .translation_mm;
    let n = &out
        .placements
        .iter()
        .find(|p| p.piece_id == "notch")
        .unwrap()
        .transform
        .translation_mm;
    assert!(
        l.x < n.x + 11. && n.x < l.x + 20. && l.y < n.y + 11. && n.y < l.y + 20.,
        "envelopes should overlap"
    );
}

#[test]
fn reject_partial_returns_no_transforms() {
    let mut r = request();
    r.sheets[0].size_mm = [20., 20.];
    r.sheets[0].quantity = 1;
    r.options.max_pages = 1;
    let out = NestService
        .solve(&r, &CancellationToken::default(), None)
        .unwrap();
    assert!(out.placements.is_empty());
    assert!(!out.unplaced.is_empty());
    assert!(!out.complete);
}
