//! Frozen same-input231 corpus. Geometry acceptance is independent of the placer.
use sparkline_nesting::*;

fn qualified(source: &str, max_pages: u32) {
    let request: NestRequest = serde_json::from_str(source).unwrap();
    let portfolio = NestService
        .solve_portfolio(&request, &NestingControl::default(), None)
        .unwrap();
    assert!(!portfolio.proposals.is_empty());
    for outcome in &portfolio.proposals {
        assert!(outcome.complete);
        verify_outcome(&request, outcome).unwrap();
    }
    let best = &portfolio.proposals[0];
    assert!(
        best.objective.pages_used <= max_pages,
        "{}: {:?}",
        request.operation_id,
        best.objective
    );
}
macro_rules! case {
    ($name:ident, $file:literal, $pages:expr) => {
        #[test]
        fn $name() {
            qualified(
                include_str!(concat!("../../../fixtures/quality-232/", $file, ".json")),
                $pages,
            );
        }
    };
}
case!(rectangles10, "tiles10", 1);
case!(rectangles31, "tiles31", 1);
case!(mixed_orientations, "mixed", 1);
case!(concave_interlocking, "concave-l", 1);
case!(admitted_hole_placement, "holes-true", 1);
case!(reserved_holes_remain_reserved, "holes-false", 2);
case!(rigid_compound, "compound", 1);
case!(obstacle_clearance, "obstacle", 1);
case!(heterogeneous_stock, "heterogeneous", 3);
case!(rotation_locked, "locked", 1);
