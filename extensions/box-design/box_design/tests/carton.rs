use sparkline_box_design::carton::{
    flatten_path, fold_length, generate_carton, recommended_construction, validate_carton, Board,
    CartonDefinition, CartonModel, CartonPiece, PanelKind, PathSegment,
};
use sparkline_box_design::{BoxError, CancellationToken};

fn definition(
    model: CartonModel,
    length: f64,
    width: f64,
    height: f64,
    thickness: f64,
) -> CartonDefinition {
    CartonDefinition {
        model,
        board: if thickness >= 1.5 {
            Board::Corrugated
        } else {
            Board::Paperboard
        },
        length,
        width,
        height,
        thickness,
        glue_flap: None,
        tuck: None,
        corner_radius: None,
        slot_width: None,
        external: false,
        lock_notches: false,
        thumb_notch: None,
        hang_hole: None,
        window: None,
        cells: None,
    }
}

fn blank(definition: &CartonDefinition) -> CartonPiece {
    let proposal = generate_carton(definition, &CancellationToken::new())
        .unwrap_or_else(|error| panic!("{definition:?}: {error}"));
    proposal.pieces.into_iter().next().unwrap()
}

fn panel(piece: &CartonPiece, kind: PanelKind, index: usize) -> (f64, f64) {
    let bounds = &piece
        .panels
        .iter()
        .filter(|panel| panel.kind == kind)
        .nth(index)
        .unwrap_or_else(|| panic!("missing {kind:?} {index}"))
        .bounds;
    (bounds.max_x - bounds.min_x, bounds.max_y - bounds.min_y)
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{actual} is not {expected}"
    );
}

/// Area of the outline, arcs flattened to 1 µm.
fn area(piece: &CartonPiece) -> f64 {
    let points = flatten_path(&piece.outline, 0.001);
    let mut sum = 0.0;
    for index in 0..points.len() {
        let (a, b) = (points[index], points[(index + 1) % points.len()]);
        sum += a.x * b.y - b.x * a.y;
    }
    (sum / 2.0).abs()
}

#[test]
fn every_model_generates_over_a_grid_of_sizes_and_thicknesses() {
    let mut generated = 0;
    for model in CartonModel::ALL {
        for &length in &[20.0, 55.0, 120.0, 400.0] {
            for &width in &[15.0, 40.0, 120.0, 300.0] {
                for &height in &[12.0, 60.0, 180.0, 500.0] {
                    for &thickness in &[0.3, 0.5, 1.0, 1.5, 3.0, 5.0] {
                        let definition = definition(model, length, width, height, thickness);
                        match validate_carton(&definition) {
                            // A refusal names the field; it is never a broken blank.
                            Err(BoxError::InvalidInput { .. }) => continue,
                            Err(other) => panic!("{definition:?}: {other}"),
                            Ok(_) => {}
                        }
                        let piece = blank(&definition);
                        assert!(piece.outline.closed);
                        assert!(area(&piece) > 0.0);
                        assert_eq!(piece.bounds.min_x, 0.0);
                        assert_eq!(piece.bounds.min_y, 0.0);
                        generated += 1;
                    }
                }
            }
        }
    }
    // Most of the grid is buildable: refusals are the exception.
    assert!(generated > 1500, "only {generated} cartons were generated");
}

#[test]
fn tube_walls_follow_the_internal_size_plus_one_thickness() {
    for model in CartonModel::TUBES {
        let piece = blank(&definition(model, 100.0, 60.0, 150.0, 0.5));
        // The front panel gives one thickness to the glue flap lying inside the side wall.
        close(panel(&piece, PanelKind::Front, 0).0, 100.0);
        close(panel(&piece, PanelKind::Back, 0).0, 100.5);
        close(panel(&piece, PanelKind::Side, 0).0, 60.5);
        close(panel(&piece, PanelKind::Side, 1).0, 60.5);
        close(panel(&piece, PanelKind::GlueFlap, 0).0, 15.0);
        let glue = panel(&piece, PanelKind::GlueFlap, 0).0;
        close(piece.bounds.max_x, glue + 100.0 + 60.5 + 100.5 + 60.5);
    }
}

#[test]
fn straight_tuck_blank_has_the_expected_height_lids_and_folds() {
    let definition = definition(CartonModel::StraightTuck, 100.0, 60.0, 150.0, 0.5);
    let construction = recommended_construction(&definition);
    close(construction.tuck, 18.0);
    close(construction.corner_radius, 5.0);
    let piece = blank(&definition);
    // Dust-flap folds are one thickness further apart than the internal height.
    close(panel(&piece, PanelKind::Front, 0).1, 150.5);
    // Each lid: hinge raised by one thickness, depth to the far wall, then the tuck.
    let lid_reach = 0.5 + (60.5 - 0.5) + 18.0;
    close(piece.bounds.max_y, 150.5 + 2.0 * lid_reach);
    close(panel(&piece, PanelKind::Lid, 0).1, 60.0);
    close(
        panel(&piece, PanelKind::Lid, 0).0,
        100.5 - 2.0 * (0.25 + 0.25),
    );
    close(panel(&piece, PanelKind::Tuck, 0).1, 18.0);
    assert_eq!(
        piece
            .panels
            .iter()
            .filter(|p| p.kind == PanelKind::Lid)
            .count(),
        2
    );
    assert_eq!(
        piece
            .panels
            .iter()
            .filter(|p| p.kind == PanelKind::DustFlap)
            .count(),
        4
    );
    // 3 wall folds, 1 glue fold, 2 lids with hinge and tuck fold, 4 dust flaps.
    assert_eq!(piece.folds.len(), 3 + 1 + 4 + 4);
    let arcs = piece
        .outline
        .segments
        .iter()
        .filter(|segment| matches!(segment, PathSegment::Arc { .. }))
        .count();
    assert_eq!(arcs, 4);
}

#[test]
fn reverse_tuck_hinges_its_lids_on_opposite_walls() {
    let straight = blank(&definition(
        CartonModel::StraightTuck,
        100.0,
        60.0,
        150.0,
        0.5,
    ));
    let reverse = blank(&definition(
        CartonModel::ReverseTuck,
        100.0,
        60.0,
        150.0,
        0.5,
    ));
    let lid_columns = |piece: &CartonPiece| {
        piece
            .panels
            .iter()
            .filter(|panel| panel.kind == PanelKind::Lid)
            .map(|panel| panel.bounds.min_x)
            .collect::<Vec<_>>()
    };
    let straight_lids = lid_columns(&straight);
    close(straight_lids[0], straight_lids[1]);
    let reverse_lids = lid_columns(&reverse);
    assert!((reverse_lids[0] - reverse_lids[1]).abs() > 100.0);
    // The lid on the front panel is narrower by the thickness given to the glue flap.
    let widths: Vec<f64> = reverse
        .panels
        .iter()
        .filter(|panel| panel.kind == PanelKind::Lid)
        .map(|panel| panel.bounds.max_x - panel.bounds.min_x)
        .collect();
    close((widths[0] - widths[1]).abs(), 0.5);
    close(reverse.bounds.max_y, straight.bounds.max_y);
    // That lid and its tuck lose a strip one thickness wide, and so does the
    // one-thickness step under its hinge.
    close(
        area(&reverse),
        area(&straight) - 0.5 * (60.0 + 18.0) - 0.5 * 0.5,
    );
}

#[test]
fn slotted_boxes_follow_their_flap_rules() {
    let regular = blank(&definition(
        CartonModel::Slotted0201,
        300.0,
        200.0,
        150.0,
        3.0,
    ));
    // Flap folds are two thicknesses further apart than the internal height.
    close(panel(&regular, PanelKind::Front, 0).1, 156.0);
    // Every flap is half the creased width, so the outer flaps meet in the middle.
    for index in 0..8 {
        close(panel(&regular, PanelKind::Flap, index).1, 101.5);
    }
    close(regular.bounds.max_y, 156.0 + 2.0 * 101.5);
    // 3 wall folds, 1 glue fold, 8 flap hinges.
    assert_eq!(regular.folds.len(), 12);

    let half = blank(&definition(
        CartonModel::HalfSlotted0200,
        300.0,
        200.0,
        150.0,
        3.0,
    ));
    assert_eq!(
        half.panels
            .iter()
            .filter(|p| p.kind == PanelKind::Flap)
            .count(),
        4
    );
    close(half.bounds.max_y, 153.0 + 101.5);

    let overlap = blank(&definition(
        CartonModel::FullOverlap0203,
        300.0,
        200.0,
        150.0,
        3.0,
    ));
    let depths: Vec<f64> = (0..8)
        .map(|i| panel(&overlap, PanelKind::Flap, i).1)
        .collect();
    // Outer flaps cross the whole width; inner flaps stop at the middle of the length.
    assert_eq!(
        depths.iter().filter(|d| (**d - 200.0).abs() < 1e-9).count(),
        4
    );
    assert_eq!(
        depths.iter().filter(|d| (**d - 150.0).abs() < 1e-9).count(),
        4
    );
}

#[test]
fn slots_are_as_wide_as_requested_between_adjacent_flaps() {
    let mut definition = definition(CartonModel::Slotted0201, 300.0, 200.0, 150.0, 3.0);
    definition.slot_width = Some(4.0);
    let piece = blank(&definition);
    let mut flaps: Vec<_> = piece
        .panels
        .iter()
        .filter(|panel| panel.kind == PanelKind::Flap && panel.bounds.min_y < 1.0)
        .map(|panel| (panel.bounds.min_x, panel.bounds.max_x))
        .collect();
    flaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(flaps.len(), 4);
    for pair in flaps.windows(2) {
        close(pair[1].0 - pair[0].1, 4.0);
    }
}

#[test]
fn a_sleeve_is_a_bare_tube_with_four_folds() {
    let piece = blank(&definition(CartonModel::Sleeve, 80.0, 30.0, 120.0, 0.4));
    close(piece.bounds.max_y, 120.0);
    assert_eq!(piece.folds.len(), 4);
    // Only the chamfered glue flap leaves the rectangle of the four walls.
    let walls = (80.0 + 30.4 + 80.4 + 30.4) * 120.0;
    assert!(area(&piece) > walls && area(&piece) < walls + 15.0 * 120.0);
    close(fold_length(&piece), 4.0 * 120.0);
}

#[test]
fn growing_one_dimension_moves_the_blank_by_the_expected_amount() {
    for model in CartonModel::TUBES {
        let base = blank(&definition(model, 120.0, 80.0, 100.0, 1.0));
        let longer = blank(&definition(model, 130.0, 80.0, 100.0, 1.0));
        close(longer.bounds.max_x - base.bounds.max_x, 20.0);
        let taller = blank(&definition(model, 120.0, 80.0, 110.0, 1.0));
        close(taller.bounds.max_y - base.bounds.max_y, 10.0);
        close(taller.bounds.max_x, base.bounds.max_x);
    }
}

#[test]
fn unbuildable_definitions_are_refused_naming_the_field() {
    let field = |definition: &CartonDefinition| match validate_carton(definition) {
        Err(BoxError::InvalidInput { field, .. }) => field,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let base = definition(CartonModel::StraightTuck, 100.0, 60.0, 150.0, 0.5);
    let mut bad = base.clone();
    bad.length = f64::NAN;
    assert_eq!(field(&bad), "length");
    let mut bad = base.clone();
    bad.width = 3.0;
    assert_eq!(field(&bad), "width");
    let mut bad = base.clone();
    bad.thickness = 12.0;
    assert_eq!(field(&bad), "thickness");
    let mut bad = base.clone();
    bad.width = 10.0;
    bad.thickness = 2.0;
    assert_eq!(field(&bad), "thickness");
    let mut bad = base.clone();
    bad.glue_flap = Some(80.0);
    assert_eq!(field(&bad), "glue_flap");
    let mut bad = base.clone();
    bad.tuck = Some(200.0);
    assert_eq!(field(&bad), "tuck");
    let mut bad = base.clone();
    bad.corner_radius = Some(30.0);
    assert_eq!(field(&bad), "corner_radius");
    let mut bad = definition(CartonModel::Slotted0201, 300.0, 200.0, 150.0, 3.0);
    bad.slot_width = Some(90.0);
    assert_eq!(field(&bad), "slot_width");
    assert!(generate_carton(&bad, &CancellationToken::new()).is_err());
}

#[test]
fn a_cancelled_request_returns_nothing() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = generate_carton(
        &definition(CartonModel::Sleeve, 80.0, 30.0, 120.0, 0.4),
        &cancel,
    );
    assert_eq!(result, Err(BoxError::Cancelled));
}

#[test]
fn definitions_round_trip_and_reject_unknown_fields() {
    let mut original = definition(CartonModel::ReverseTuck, 100.0, 60.0, 150.0, 0.5);
    original.tuck = Some(14.0);
    let json = serde_json::to_string(&original).unwrap();
    assert!(json.contains("\"model\":\"reverse_tuck\""));
    assert!(!json.contains("glue_flap"));
    assert_eq!(
        serde_json::from_str::<CartonDefinition>(&json).unwrap(),
        original
    );
    let unknown = json.replace("\"tuck\"", "\"tucks\"");
    assert!(serde_json::from_str::<CartonDefinition>(&unknown).is_err());
}

#[test]
fn generation_is_deterministic() {
    let definition = definition(CartonModel::FullOverlap0203, 310.5, 207.25, 99.125, 2.9);
    let cancel = CancellationToken::new();
    assert_eq!(
        serde_json::to_string(&generate_carton(&definition, &cancel).unwrap()).unwrap(),
        serde_json::to_string(&generate_carton(&definition, &cancel).unwrap()).unwrap()
    );
}

#[test]
fn every_model_has_a_stable_readable_name_in_json() {
    let names: Vec<String> = CartonModel::ALL
        .iter()
        .map(|model| {
            serde_json::to_value(model)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        names,
        [
            "straight_tuck",
            "reverse_tuck",
            "sleeve",
            "slotted_0201",
            "half_slotted_0200",
            "full_overlap_0203",
            "glued_tray",
            "tray_with_lid",
            "crease_test",
            "cross_dividers",
            "lock_tray",
            "mailer_0427",
            "snap_lock_0215",
            "pillow"
        ]
    );
}
