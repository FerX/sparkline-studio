//! The bitmap strategy through the public service: every layout it proposes
//! is read back from the independently verified proposals.

use sparkline_nesting::*;
use std::sync::Mutex;

fn polygon(points: &[(f64, f64)]) -> Region {
    Region {
        outer: points.iter().map(|&(x, y)| Point { x, y }).collect(),
        holes: vec![],
        authority: GeometryAuthority::ExactPolygon,
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Region {
    polygon(&[(x, y), (x + w, y), (x + w, y + h), (x, y + h)])
}

/// An L: 30 x 30 with a 20 x 20 notch in the upper right.
fn ell() -> Region {
    polygon(&[
        (0., 0.),
        (30., 0.),
        (30., 10.),
        (10., 10.),
        (10., 30.),
        (0., 30.),
    ])
}

fn piece(id: &str, regions: Vec<Region>, quantity: u32, rotations: &[f64]) -> Piece {
    Piece {
        clearance: Vec::new(),
        piece_id: id.into(),
        member_ids: vec![format!("obj-{id}")],
        group_id: None,
        regions,
        quantity,
        pivot_mm: None,
        allowed_rotations_deg: rotations.to_vec(),
    }
}

fn request(pieces: Vec<Piece>, size: [f64; 2], pages: u32) -> NestRequest {
    NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "op".into(),
        document_id: "doc".into(),
        document_revision: 1,
        job_id: "job".into(),
        pieces,
        sheets: vec![Sheet {
            sheet_id: "page".into(),
            size_mm: size,
            quantity: pages,
            obstacles: vec![],
        }],
        options: NestOptions {
            max_pages: pages,
            ..NestOptions::default()
        },
        work_budget: WorkBudget::default(),
    }
}

#[derive(Default)]
struct Proposals(Mutex<Vec<NestOutcome>>);

impl ProgressSink for Proposals {
    fn event(&self, _: ProgressEvent) {}
    fn verified_proposal(&self, proposal: &NestOutcome) {
        self.0.lock().unwrap().push(proposal.clone());
    }
}

/// The verified bitmap proposal of a request.
fn raster(request: &NestRequest) -> NestOutcome {
    let seen = Proposals::default();
    NestService
        .solve_portfolio(request, &NestingControl::default(), Some(&seen))
        .unwrap();
    let proposal = seen
        .0
        .into_inner()
        .unwrap()
        .into_iter()
        .find(|proposal| proposal.solver_id.ends_with("/Raster"))
        .expect("the bitmap strategy published a verified proposal");
    assert!(proposal.verification.verified);
    verify_outcome(request, &proposal).unwrap();
    proposal
}

/// Twelve half squares on a sheet that holds only six of their boxes. Two
/// halves, one turned 180 degrees, share one square.
fn half_squares() -> NestRequest {
    let half = polygon(&[(0., 0.), (30., 0.), (0., 30.)]);
    let mut request = request(
        vec![piece("half", vec![half], 12, &[0., 180.])],
        [100., 66.],
        1,
    );
    request.options.spacing_mm = 1.0;
    request
}

#[test]
fn copies_interlock_where_their_boxes_would_not_fit() {
    let proposal = raster(&half_squares());
    assert!(proposal.complete);
    assert_eq!(proposal.placements.len(), 12);
    assert_eq!(proposal.objective.pages_used, 1);
    let clearance = proposal.verification.minimum_clearance_mm.unwrap();
    assert!(clearance >= 1.0 - 1e-8, "clearance {clearance}");
    // The bitmap leaves at most a few cells beyond the spacing.
    assert!(clearance < 1.5, "clearance {clearance}");
}

#[test]
fn copies_continue_on_the_next_sheets_and_layouts_repeat() {
    let request = request(
        vec![
            piece("l", vec![ell()], 40, &[0., 90., 180., 270.]),
            piece("bar", vec![rect(0., 0., 28., 6.)], 30, &[0., 90.]),
        ],
        [120., 100.],
        6,
    );
    let first = raster(&request);
    assert!(first.complete);
    assert_eq!(first.placements.len(), 70);
    assert!(first.objective.pages_used > 1);
    assert_eq!(raster(&request).placements, first.placements);
}

#[test]
fn a_piece_that_fills_the_margins_exactly_takes_a_sheet_alone() {
    let mut request = request(
        vec![piece("full", vec![rect(5., 7., 90., 40.)], 2, &[0.])],
        [100., 50.],
        2,
    );
    request.options.edge_margin_mm = 5.0;
    let proposal = raster(&request);
    assert!(proposal.complete);
    assert_eq!(proposal.objective.pages_used, 2);
}

#[test]
fn a_turn_is_used_only_when_allowed() {
    let mut request = request(
        vec![piece("long", vec![rect(0., 0., 60., 10.)], 1, &[0.])],
        [20., 70.],
        1,
    );
    assert!(!raster(&request).complete);
    request.pieces[0].allowed_rotations_deg = vec![0., 90.];
    let proposal = raster(&request);
    assert!(proposal.complete);
    assert_eq!(proposal.placements[0].transform.rotation_deg, 90.);
}

#[test]
fn holes_are_used_only_when_the_request_allows_them() {
    let mut ring = rect(0., 0., 60., 60.);
    ring.holes = vec![vec![
        Point { x: 10., y: 10. },
        Point { x: 50., y: 10. },
        Point { x: 50., y: 50. },
        Point { x: 10., y: 50. },
    ]];
    let mut request = request(
        vec![
            piece("ring", vec![ring], 1, &[0.]),
            piece("coin", vec![rect(0., 0., 20., 20.)], 1, &[0.]),
        ],
        [62., 62.],
        1,
    );
    assert!(!raster(&request).complete);
    request.options.allow_parts_in_holes = true;
    let proposal = raster(&request);
    assert!(proposal.complete);
    assert_eq!(proposal.objective.pages_used, 1);
}

#[test]
fn obstacles_keep_their_spacing() {
    let mut request = request(
        vec![piece("tile", vec![rect(0., 0., 20., 20.)], 6, &[0.])],
        [100., 70.],
        1,
    );
    request.sheets[0].obstacles = vec![rect(40., 0., 20., 70.)];
    request.options.spacing_mm = 2.0;
    let proposal = raster(&request);
    assert!(proposal.complete);
    for placement in &proposal.placements {
        let x = placement.transform.translation_mm.x;
        assert!(x + 20. <= 38. + 1e-8 || x >= 62. - 1e-8, "x {x}");
    }
}

#[test]
fn what_cannot_fit_is_reported_without_transforms() {
    let request = request(
        vec![piece("tile", vec![rect(0., 0., 40., 40.)], 5, &[0.])],
        [100., 50.],
        2,
    );
    let proposal = raster(&request);
    assert!(!proposal.complete);
    assert!(proposal.placements.is_empty());
    assert_eq!(proposal.unplaced.len(), 5);
    assert!(proposal
        .unplaced
        .iter()
        .any(|item| item.reason_code == "no-feasible-placement"));
}

#[test]
fn a_complete_bitmap_layout_removes_proposals_that_leave_pieces_out() {
    let request = half_squares();
    let portfolio = NestService
        .solve_portfolio(&request, &NestingControl::default(), None)
        .unwrap();
    assert!(!portfolio.proposals.is_empty());
    assert!(portfolio.proposals.iter().all(|proposal| proposal.complete));
}

/// The strategies whose verified proposals a request produced.
fn strategies(request: &NestRequest) -> Vec<String> {
    let seen = Proposals::default();
    NestService
        .solve_portfolio(request, &NestingControl::default(), Some(&seen))
        .unwrap();
    seen.0
        .into_inner()
        .unwrap()
        .iter()
        .map(|proposal| proposal.solver_id.rsplit('/').next().unwrap().to_owned())
        .collect()
}

#[test]
fn contact_refinement_follows_plain_polygons_but_not_detailed_outlines() {
    // Twelve triangles: 36 vertices in all. The contact strategies still run.
    let plain = strategies(&half_squares());
    assert!(plain.contains(&"Raster".to_owned()), "{plain:?}");
    assert!(plain.contains(&"Perimeter".to_owned()), "{plain:?}");
    // Thirty 180-sided discs: 5400 vertices. The bitmap layout is complete,
    // so the search ends there instead of refining for seconds per piece.
    let disc: Vec<_> = (0..180)
        .map(|step| {
            let angle = f64::from(step) * std::f64::consts::TAU / 180.0;
            (12.0 * angle.cos(), 12.0 * angle.sin())
        })
        .collect();
    let detailed = request(
        vec![piece("disc", vec![polygon(&disc)], 30, &[0.])],
        [200., 150.],
        1,
    );
    let detailed = strategies(&detailed);
    assert!(detailed.contains(&"Raster".to_owned()), "{detailed:?}");
    assert!(!detailed.contains(&"Perimeter".to_owned()), "{detailed:?}");
    assert!(!detailed.contains(&"MaxSide".to_owned()), "{detailed:?}");
}

/// Fill requests: the same quantity of every type on one sheet.
fn fill(pieces: Vec<Piece>, size: [f64; 2]) -> (NestRequest, Vec<NestOutcome>) {
    let mut request = request(pieces, size, 1);
    request.options.spacing_mm = 1.0;
    request.options.incomplete_policy = IncompletePolicy::AllowPartial;
    let seen = Proposals::default();
    NestService
        .solve_equal_sets(&request, &NestingControl::default(), Some(&seen))
        .unwrap();
    let proposals = seen.0.into_inner().unwrap();
    for proposal in &proposals {
        assert!(proposal.verification.verified);
        verify_outcome(&request, proposal).unwrap();
        equal_sets::verify_counts(&request, proposal).unwrap();
    }
    (request, proposals)
}

fn sets_of(proposals: &[NestOutcome], strategy: &str, types: usize) -> usize {
    proposals
        .iter()
        .find(|proposal| proposal.solver_id.ends_with(strategy))
        .map_or(0, |proposal| proposal.placements.len() / types)
}

#[test]
fn fill_interlocks_more_complete_sets_than_boxes_hold() {
    let half = polygon(&[(0., 0.), (30., 0.), (0., 30.)]);
    let (_, proposals) = fill(
        vec![
            piece("half", vec![half], 40, &[0., 180.]),
            piece("bar", vec![rect(0., 0., 28., 4.)], 40, &[0.]),
        ],
        [100., 76.],
    );
    let boxed = sets_of(&proposals, "/Shelf", 2);
    let interlocked = sets_of(&proposals, "/Raster", 2);
    assert!(boxed >= 1, "the shelves hold {boxed} sets");
    assert!(
        interlocked > boxed,
        "{interlocked} interlocked sets, {boxed} boxed"
    );
}

#[test]
fn fill_stops_at_the_requested_copies_and_is_then_complete() {
    let (request, proposals) = fill(
        vec![
            piece("l", vec![ell()], 2, &[0., 90., 180., 270.]),
            piece("bar", vec![rect(0., 0., 28., 6.)], 2, &[0., 90.]),
        ],
        [200., 200.],
    );
    let best = NestService
        .solve_equal_sets(&request, &NestingControl::default(), None)
        .unwrap()
        .proposals
        .remove(0);
    assert!(best.complete);
    assert_eq!(best.placements.len(), 4);
    assert!(proposals
        .iter()
        .all(|proposal| proposal.placements.len() == 4));
}

#[test]
fn fill_keeps_no_copy_of_a_set_that_did_not_fit() {
    // Many small chips would fit beside the large plates: none is kept
    // beyond the number of plates.
    let (_, proposals) = fill(
        vec![
            piece("plate", vec![rect(0., 0., 60., 40.)], 30, &[0.]),
            piece("chip", vec![rect(0., 0., 5., 5.)], 30, &[0.]),
        ],
        [130., 90.],
    );
    let proposal = proposals
        .iter()
        .find(|proposal| proposal.solver_id.ends_with("/Raster"))
        .expect("the bitmap strategy filled the sheet");
    assert_eq!(proposal.placements.len(), 8);
    assert!(!proposal.complete);
    assert!(proposal
        .unplaced
        .iter()
        .all(|left| left.reason_code == "no-feasible-placement"));
    assert_eq!(proposal.unplaced.len(), 52);
}
