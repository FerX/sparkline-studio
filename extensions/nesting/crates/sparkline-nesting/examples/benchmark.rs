use sparkline_nesting::*;
use std::time::Instant;
fn rect(w: f64, h: f64) -> Region {
    Region {
        outer: vec![
            Point { x: 0., y: 0. },
            Point { x: w, y: 0. },
            Point { x: w, y: h },
            Point { x: 0., y: h },
        ],
        holes: vec![],
        authority: GeometryAuthority::ExactPolygon,
    }
}
fn main() {
    for quantity in [10, 50, 200] {
        let request = NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: format!("bench-{quantity}"),
            document_id: "benchmark".into(),
            document_revision: 1,
            job_id: "job".into(),
            pieces: vec![Piece {
                clearance: Vec::new(),
                piece_id: "tile".into(),
                member_ids: vec!["tile-source".into()],
                group_id: None,
                regions: vec![rect(18., 12.)],
                quantity,
                pivot_mm: None,
                allowed_rotations_deg: vec![0., 90.],
            }],
            sheets: vec![Sheet {
                sheet_id: "sheet".into(),
                size_mm: [400., 400.],
                quantity: 4,
                obstacles: vec![],
            }],
            options: NestOptions {
                prefer_common_lines: false,
                spacing_mm: 1.,
                edge_margin_mm: 2.,
                allow_parts_in_holes: false,
                incomplete_policy: IncompletePolicy::RejectPartial,
                max_pages: 4,
                max_candidates: 2_000_000,
                max_axis_candidates: 96,
            },
            work_budget: WorkBudget::default(),
        };
        let start = Instant::now();
        let out = NestService
            .solve(&request, &CancellationToken::default(), None)
            .unwrap();
        println!(
            "quantity={quantity} complete={} pages={} candidates={} elapsed_ms={:.3}",
            out.complete,
            out.objective.pages_used,
            out.candidates_tested,
            start.elapsed().as_secs_f64() * 1000.
        );
    }
}
