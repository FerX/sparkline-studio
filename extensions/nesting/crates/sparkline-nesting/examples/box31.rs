use sparkline_nesting::*;
use std::time::Instant;

fn rectangle(x: f64, y: f64, w: f64, h: f64) -> Region {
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
fn panel(index: usize) -> Piece {
    let regions = if index % 3 == 0 {
        vec![rectangle(0., 0., 150., 25.), rectangle(0., 35., 150., 25.)]
    } else if index % 3 == 1 {
        vec![Region {
            outer: vec![
                Point { x: 0., y: 0. },
                Point { x: 150., y: 0. },
                Point { x: 150., y: 20. },
                Point { x: 40., y: 20. },
                Point { x: 40., y: 60. },
                Point { x: 0., y: 60. },
            ],
            holes: vec![],
            authority: GeometryAuthority::ExactPolygon,
        }]
    } else {
        vec![rectangle(0., 0., 150., 60.)]
    };
    Piece {
        clearance: Vec::new(),
        piece_id: format!("panel-{index:02}"),
        member_ids: vec![
            format!("panel-{index:02}-cut"),
            format!("panel-{index:02}-label"),
        ],
        group_id: Some(format!("panel-group-{index:02}")),
        regions,
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0., 90.],
    }
}
fn bottom() -> Piece {
    let mut region = rectangle(0., 0., 380., 300.);
    for row in 0..10 {
        for col in 0..16 {
            region
                .holes
                .push(rectangle(12. + col as f64 * 22., 12. + row as f64 * 27., 10., 10.).outer);
        }
    }
    Piece {
        clearance: Vec::new(),
        piece_id: "perforated-bottom".into(),
        member_ids: vec!["bottom-cut".into(), "bottom-reference".into()],
        group_id: Some("bottom-group".into()),
        regions: vec![region],
        quantity: 1,
        pivot_mm: None,
        allowed_rotations_deg: vec![0.],
    }
}
fn main() {
    let mut pieces = vec![bottom()];
    pieces.extend((1..=30).map(panel));
    let request = NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "synthetic-box31".into(),
        document_id: "public-synthetic-box".into(),
        document_revision: 1,
        job_id: "box-job".into(),
        pieces,
        sheets: vec![Sheet {
            sheet_id: "400x400".into(),
            size_mm: [400., 400.],
            quantity: 4,
            obstacles: vec![],
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 1.,
            edge_margin_mm: 0.,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: 4,
            max_candidates: 2_000_000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget {
            max_search_time_ms: 0,
            max_strategies: 3,
            ..WorkBudget::default()
        },
    };
    let start = Instant::now();
    let result = NestService
        .solve_portfolio(&request, &NestingControl::default(), None)
        .unwrap();
    println!(
        "proposals={} candidates={} elapsed_ms={:.3}",
        result.proposals.len(),
        result.total_candidates_tested,
        start.elapsed().as_secs_f64() * 1000.
    );
    for (i, p) in result.proposals.iter().enumerate() {
        println!(
            "proposal={} complete={} placed={} pages={} envelope_mm2={:.3} verified={} strategy={}",
            i + 1,
            p.complete,
            p.objective.placed_count,
            p.objective.pages_used,
            p.objective.used_envelope_area_mm2,
            p.verification.verified,
            p.solver_id
        );
    }
}
