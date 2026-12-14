use sparkline_nesting::*;
use std::time::Instant;

fn shape() -> AnalyticShape {
    AnalyticShape::BezierRegion {
        outer: BezierContour {
            start: Point { x: 0.0, y: 0.0 },
            segments: vec![
                BezierSegment::Line {
                    to: Point { x: 50.0, y: 0.0 },
                },
                BezierSegment::Cubic {
                    control1: Point { x: 62.0, y: 0.0 },
                    control2: Point { x: 62.0, y: 20.0 },
                    to: Point { x: 50.0, y: 20.0 },
                },
                BezierSegment::Line {
                    to: Point { x: 28.0, y: 20.0 },
                },
                BezierSegment::Quadratic {
                    control: Point { x: 20.0, y: 30.0 },
                    to: Point { x: 28.0, y: 40.0 },
                },
                BezierSegment::Line {
                    to: Point { x: 50.0, y: 40.0 },
                },
                BezierSegment::Cubic {
                    control1: Point { x: 62.0, y: 40.0 },
                    control2: Point { x: 62.0, y: 60.0 },
                    to: Point { x: 50.0, y: 60.0 },
                },
                BezierSegment::Line {
                    to: Point { x: 0.0, y: 60.0 },
                },
                BezierSegment::Cubic {
                    control1: Point { x: -12.0, y: 60.0 },
                    control2: Point { x: -12.0, y: 0.0 },
                    to: Point { x: 0.0, y: 0.0 },
                },
            ],
        },
        holes: vec![BezierContour {
            start: Point { x: 8.0, y: 15.0 },
            segments: vec![
                BezierSegment::Cubic {
                    control1: Point { x: 26.0, y: 15.0 },
                    control2: Point { x: 26.0, y: 35.0 },
                    to: Point { x: 8.0, y: 35.0 },
                },
                BezierSegment::Cubic {
                    control1: Point { x: -2.0, y: 35.0 },
                    control2: Point { x: -2.0, y: 15.0 },
                    to: Point { x: 8.0, y: 15.0 },
                },
            ],
        }],
    }
}

fn main() {
    let started = Instant::now();
    let region = analytic::certified_proxy(shape(), 0.05, "bezier-example-v1").unwrap();
    let proxy_ms = started.elapsed().as_secs_f64() * 1000.0;
    let vertices = region.outer.len() + region.holes.iter().map(Vec::len).sum::<usize>();
    let request = NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "bezier-example".into(),
        document_id: "synthetic".into(),
        document_revision: 1,
        job_id: "job".into(),
        pieces: vec![Piece {
            clearance: Vec::new(),
            piece_id: "curved".into(),
            member_ids: vec!["curved-object".into()],
            group_id: None,
            regions: vec![region],
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.0, 90.0],
        }],
        sheets: vec![Sheet {
            sheet_id: "stock".into(),
            size_mm: [200.0, 100.0],
            quantity: 1,
            obstacles: vec![],
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: 1.0,
            edge_margin_mm: 1.0,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: 1,
            max_candidates: 100_000,
            max_axis_candidates: 96,
        },
        work_budget: WorkBudget::default(),
    };
    let search_started = Instant::now();
    let result = NestService
        .solve_portfolio(&request, &NestingControl::default(), None)
        .unwrap();
    println!(
        "proxy_vertices={vertices} proxy_ms={proxy_ms:.3} portfolio_ms={:.3} proposals={} complete={}",
        search_started.elapsed().as_secs_f64() * 1000.0,
        result.proposals.len(),
        result.proposals.first().is_some_and(|proposal| proposal.complete)
    );
}
