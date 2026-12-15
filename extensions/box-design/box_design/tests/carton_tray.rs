use sparkline_box_design::carton::{
    external_size, flatten_path, fold_model, generate_carton, internal_definition, validate_carton,
    Board, CartonDefinition, CartonModel, CartonPiece, PanelKind,
};
use sparkline_box_design::{BoxError, CancellationToken};

fn definition(model: CartonModel, size: [f64; 3], thickness: f64) -> CartonDefinition {
    CartonDefinition {
        model,
        board: Board::Paperboard,
        length: size[0],
        width: size[1],
        height: size[2],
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

fn pieces(definition: &CartonDefinition) -> Vec<CartonPiece> {
    generate_carton(definition, &CancellationToken::new())
        .unwrap_or_else(|error| panic!("{definition:?}: {error}"))
        .pieces
}

fn area(piece: &CartonPiece) -> f64 {
    let points = flatten_path(&piece.outline, 0.001);
    let mut sum = 0.0;
    for index in 0..points.len() {
        let (a, b) = (points[index], points[(index + 1) % points.len()]);
        sum += a.x * b.y - b.x * a.y;
    }
    sum.abs() / 2.0
}

fn panels(piece: &CartonPiece, kind: PanelKind) -> Vec<(f64, f64)> {
    piece
        .panels
        .iter()
        .filter(|panel| panel.kind == kind)
        .map(|panel| {
            (
                panel.bounds.max_x - panel.bounds.min_x,
                panel.bounds.max_y - panel.bounds.min_y,
            )
        })
        .collect()
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{actual} is not {expected}"
    );
}

#[test]
fn a_glued_tray_has_the_expected_panels_folds_and_area() {
    // 120 x 80 x 30 inside, 0.5 mm board, 15 mm tabs.
    let tray = definition(CartonModel::GluedTray, [120.0, 80.0, 30.0], 0.5);
    let construction = validate_carton(&tray).unwrap();
    close(construction.glue_flap, 15.0);
    let blanks = pieces(&tray);
    assert_eq!(blanks.len(), 1);
    let blank = &blanks[0];
    let (base_length, base_width, wall) = (121.5, 80.5, 30.25);
    assert_eq!(
        panels(blank, PanelKind::Base),
        vec![(base_length, base_width)]
    );
    assert_eq!(panels(blank, PanelKind::Back), vec![(base_length, wall)]);
    assert_eq!(panels(blank, PanelKind::Front), vec![(base_length, wall)]);
    assert_eq!(panels(blank, PanelKind::Side), vec![(wall, base_width); 2]);
    let tabs = panels(blank, PanelKind::CornerTab);
    assert_eq!(tabs.len(), 4);
    for (depth, height) in tabs {
        close(depth, 15.0);
        close(height, wall - 0.5);
    }
    // Four wall folds and four tab folds.
    assert_eq!(blank.folds.len(), 8);
    close(blank.bounds.max_x, base_length + 2.0 * wall);
    close(blank.bounds.max_y, base_width + 2.0 * wall);
    // Base, four walls, four tabs with two chamfers each.
    let chamfer = (0.35_f64 * 15.0).min((wall - 0.5) / 4.0);
    let tab = 15.0 * (wall - 0.5) - 15.0 * chamfer;
    let expected =
        base_length * base_width + 2.0 * base_length * wall + 2.0 * base_width * wall + 4.0 * tab;
    close(area(blank), expected);
}

#[test]
fn trays_generate_over_a_grid_and_refuse_by_naming_the_field() {
    let mut generated = 0;
    for model in [CartonModel::GluedTray, CartonModel::TrayWithLid] {
        for &length in &[30.0, 120.0, 400.0] {
            for &width in &[25.0, 80.0, 300.0] {
                for &height in &[8.0, 30.0, 120.0] {
                    for &thickness in &[0.3, 0.5, 1.5, 3.0] {
                        let tray = definition(model, [length, width, height], thickness);
                        match validate_carton(&tray) {
                            Err(BoxError::InvalidInput { .. }) => continue,
                            Err(other) => panic!("{tray:?}: {other}"),
                            Ok(_) => {}
                        }
                        let blanks = pieces(&tray);
                        let count = if model == CartonModel::TrayWithLid {
                            2
                        } else {
                            1
                        };
                        assert_eq!(blanks.len(), count);
                        for blank in &blanks {
                            assert!(blank.outline.closed);
                            assert_eq!((blank.bounds.min_x, blank.bounds.min_y), (0.0, 0.0));
                            assert!(area(blank) > 0.0);
                        }
                        generated += 1;
                    }
                }
            }
        }
    }
    assert!(generated > 120, "only {generated} trays were generated");
    // A tab deeper than the wall, or two tabs longer than the end wall, name the tab.
    let mut deep = definition(CartonModel::GluedTray, [120.0, 80.0, 30.0], 0.5);
    deep.glue_flap = Some(31.0);
    let mut narrow = definition(CartonModel::GluedTray, [120.0, 20.0, 30.0], 0.5);
    narrow.glue_flap = Some(12.0);
    let mut shallow = definition(CartonModel::GluedTray, [120.0, 80.0, 30.0], 0.5);
    shallow.glue_flap = Some(1.0);
    for tray in [deep, narrow, shallow] {
        match validate_carton(&tray) {
            Err(BoxError::InvalidInput { field, .. }) => assert_eq!(field, "glue_flap"),
            other => panic!("{tray:?}: {other:?}"),
        }
    }
}

#[test]
fn the_lid_clears_the_outside_of_its_base() {
    let boxed = definition(CartonModel::TrayWithLid, [120.0, 80.0, 30.0], 0.5);
    let blanks = pieces(&boxed);
    assert_eq!(
        blanks
            .iter()
            .map(|piece| piece.id.as_str())
            .collect::<Vec<_>>(),
        ["base", "lid"]
    );
    let (base, lid) = (&blanks[0], &blanks[1]);
    let (base_panel, lid_panel) = (
        panels(base, PanelKind::Base)[0],
        panels(lid, PanelKind::Base)[0],
    );
    // Outside of the base: its folds plus one board. Inside of the lid: its
    // folds less three boards along the length and one along the width.
    let outside = (base_panel.0 + 0.5, base_panel.1 + 0.5);
    let inside = (lid_panel.0 - 1.5, lid_panel.1 - 0.5);
    close(inside.0 - outside.0, 1.0);
    close(inside.1 - outside.1, 1.0);
    // Lid walls: two fifths of the base height, at least 10 mm.
    close(panels(lid, PanelKind::Side)[0].0, 12.0 + 0.25);
    let low = definition(CartonModel::TrayWithLid, [120.0, 80.0, 12.0], 0.5);
    close(panels(&pieces(&low)[1], PanelKind::Side)[0].0, 10.0 + 0.25);
}

#[test]
fn external_measures_give_the_same_blank_as_the_matching_internal_ones() {
    for model in CartonModel::ALL
        .into_iter()
        .filter(|model| !model.has_lock_slots() && *model != CartonModel::Pillow)
    {
        let inside = definition(model, [120.0, 80.0, 60.0], 0.5);
        let [length, width, height] = external_size(&inside);
        let mut outside = definition(model, [length, width, height], 0.5);
        outside.external = true;
        let back = internal_definition(&outside);
        close(back.length, 120.0);
        close(back.width, 80.0);
        close(back.height, 60.0);
        assert!(!back.external);
        let (a, b) = (pieces(&inside), pieces(&outside));
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(&b) {
            close(a.bounds.max_x, b.bounds.max_x);
            close(a.bounds.max_y, b.bounds.max_y);
            close(area(a), area(b));
        }
        assert!(length >= 120.0 && width >= 80.0 && height >= 60.0);
    }
    // The flag is not written unless set, so older drafts read unchanged.
    let inside = definition(CartonModel::Sleeve, [120.0, 80.0, 60.0], 0.5);
    assert!(!serde_json::to_string(&inside).unwrap().contains("external"));
    // External measures too small for the board are refused by name.
    let mut tiny = definition(CartonModel::GluedTray, [5.5, 80.0, 30.0], 0.5);
    tiny.external = true;
    assert!(matches!(
        validate_carton(&tiny),
        Err(BoxError::InvalidInput { .. })
    ));
}

#[test]
fn a_folded_tray_stands_its_walls_up_and_lays_its_tabs_on_the_end_walls() {
    let tray = definition(CartonModel::GluedTray, [120.0, 80.0, 30.0], 0.5);
    let proposal = generate_carton(&tray, &CancellationToken::new()).unwrap();
    let model = fold_model(&proposal).unwrap();
    assert_eq!(model.panels.len(), 9);
    assert_eq!(model.panels[0].kind, PanelKind::Base);
    let folded = model.pose(1.0);
    let wall = 30.25;
    let base = &folded[0];
    let (min_x, max_x) = base
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |acc, p| {
            (acc.0.min(p[0]), acc.1.max(p[0]))
        });
    let lift = |points: &[[f64; 3]]| points.iter().map(|p| p[2].abs()).fold(0.0, f64::max);
    assert!(lift(base) < 1e-9);
    for (panel, points) in model.panels.iter().zip(&folded).skip(1) {
        match panel.kind {
            PanelKind::Front | PanelKind::Back | PanelKind::Side => {
                assert!((lift(points) - wall).abs() < 1e-6, "{:?}", panel.kind);
            }
            PanelKind::CornerTab => {
                // Every tab lies in the plane of one of the two end walls.
                let on_end = |x: f64| points.iter().all(|p| (p[0] - x).abs() < 1e-6);
                assert!(on_end(min_x) || on_end(max_x));
                assert!(lift(points) <= wall + 1e-6);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    // Tabs fold after their walls and before the end walls.
    let stage = |kind: PanelKind| {
        model
            .panels
            .iter()
            .find(|panel| panel.kind == kind)
            .unwrap()
            .stage
    };
    assert!(stage(PanelKind::Back) < stage(PanelKind::CornerTab));
    assert!(stage(PanelKind::CornerTab) < stage(PanelKind::Side));
}

#[test]
fn a_crease_test_is_a_strip_with_three_folds_across_it() {
    let strip = definition(CartonModel::CreaseTest, [120.0, 40.0, 60.0], 0.5);
    let blanks = pieces(&strip);
    assert_eq!(blanks.len(), 1);
    let blank = &blanks[0];
    close(blank.bounds.max_x, 120.0);
    close(blank.bounds.max_y, 40.0);
    close(area(blank), 4800.0);
    assert_eq!(blank.folds.len(), 3);
    for (index, fold) in blank.folds.iter().enumerate() {
        close(fold.start.x, 30.0 * (index + 1) as f64);
        close(fold.end.x, fold.start.x);
        close((fold.end.y - fold.start.y).abs(), 40.0);
    }
    assert!(fold_model(&generate_carton(&strip, &CancellationToken::new()).unwrap()).is_ok());
}
