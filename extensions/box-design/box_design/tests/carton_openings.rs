use sparkline_box_design::carton::{
    flatten_path, fold_model, generate_carton, validate_carton, Board, CartonDefinition,
    CartonModel, CartonPath, CartonPiece, PanelKind, HANG_HOLE_MARGIN_MM, OPENING_MARGIN_MM,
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

fn path_area(path: &CartonPath) -> f64 {
    let points = flatten_path(path, 0.0005);
    let mut sum = 0.0;
    for index in 0..points.len() {
        let (a, b) = (points[index], points[(index + 1) % points.len()]);
        sum += a.x * b.y - b.x * a.y;
    }
    sum.abs() / 2.0
}

fn refused(definition: &CartonDefinition, expected: &str) {
    match validate_carton(definition) {
        Err(BoxError::InvalidInput { field, .. }) => assert_eq!(field, expected),
        other => panic!("{definition:?}: {other:?}"),
    }
}

#[test]
fn a_thumb_notch_takes_half_a_disc_out_of_the_top_of_the_front_wall() {
    for model in [CartonModel::StraightTuck, CartonModel::ReverseTuck] {
        let plain = definition(model, [100.0, 60.0, 150.0], 0.5);
        let mut notched = plain.clone();
        notched.thumb_notch = Some(20.0);
        let (before, after) = (&pieces(&plain)[0], &pieces(&notched)[0]);
        let lost = path_area(&before.outline) - path_area(&after.outline);
        assert!(
            // The arc is flattened to 0.5 µm over 31 mm of length.
            (lost - std::f64::consts::PI * 100.0 / 2.0).abs() < 0.03,
            "{model:?}: {lost}"
        );
        assert_eq!(before.bounds, after.bounds);
        assert_eq!(before.folds, after.folds);
        // The lowest point of the notch is one radius below the top fold of
        // the front wall, at its middle.
        let front = &after
            .panels
            .iter()
            .find(|panel| panel.kind == PanelKind::Front)
            .unwrap()
            .bounds;
        let middle = (front.min_x + front.max_x) / 2.0;
        let on_outline = flatten_path(&after.outline, 0.0005)
            .iter()
            .any(|p| (p.x - middle).abs() < 1e-6 && (p.y - (front.min_y + 10.0)).abs() < 1e-6);
        assert!(on_outline, "{model:?}");
        assert!(fold_model(&generate_carton(&notched, &CancellationToken::new()).unwrap()).is_ok());
    }
    let mut wide = definition(CartonModel::StraightTuck, [100.0, 60.0, 150.0], 0.5);
    wide.thumb_notch = Some(100.0 - 2.0 * OPENING_MARGIN_MM + 0.1);
    refused(&wide, "thumb_notch");
    let mut small = wide.clone();
    small.thumb_notch = Some(7.9);
    refused(&small, "thumb_notch");
    let mut sleeve = definition(CartonModel::Sleeve, [100.0, 60.0, 150.0], 0.5);
    sleeve.thumb_notch = Some(20.0);
    refused(&sleeve, "thumb_notch");
}

#[test]
fn a_window_is_one_closed_cut_inside_the_front_wall() {
    for model in CartonModel::TUBES {
        let mut carton = definition(model, [100.0, 60.0, 150.0], 0.5);
        carton.window = Some([60.0, 80.0]);
        let blank = &pieces(&carton)[0];
        assert_eq!(blank.cuts.len(), 1);
        let window = &blank.cuts[0];
        assert!(window.closed);
        // Rectangle less the four corners rounded at 3 mm.
        let expected = 60.0 * 80.0 - (4.0 - std::f64::consts::PI) * 9.0;
        assert!((path_area(window) - expected).abs() < 0.01, "{model:?}");
        let front = &blank
            .panels
            .iter()
            .find(|panel| panel.kind == PanelKind::Front)
            .unwrap()
            .bounds;
        for point in flatten_path(window, 0.01) {
            assert!(point.x >= front.min_x + OPENING_MARGIN_MM - 1e-9);
            assert!(point.x <= front.max_x - OPENING_MARGIN_MM + 1e-9);
            assert!(point.y >= front.min_y + OPENING_MARGIN_MM - 1e-9);
            assert!(point.y <= front.max_y - OPENING_MARGIN_MM + 1e-9);
        }
        // Centred across the wall.
        let xs: Vec<f64> = flatten_path(window, 0.01).iter().map(|p| p.x).collect();
        let (low, high) = (
            xs.iter().cloned().fold(f64::INFINITY, f64::min),
            xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        );
        assert!(((low + high) / 2.0 - (front.min_x + front.max_x) / 2.0).abs() < 1e-9);
    }
    let mut wide = definition(CartonModel::Sleeve, [100.0, 60.0, 150.0], 0.5);
    wide.window = Some([91.0, 80.0]);
    refused(&wide, "window");
    let mut tall = wide.clone();
    tall.window = Some([60.0, 141.0]);
    refused(&tall, "window");
    // A thumb notch leaves less height for the window.
    let mut both = definition(CartonModel::StraightTuck, [100.0, 60.0, 150.0], 0.5);
    both.thumb_notch = Some(20.0);
    both.window = Some([60.0, 131.0]);
    refused(&both, "window");
    both.window = Some([60.0, 130.0]);
    assert_eq!(pieces(&both)[0].cuts.len(), 1);
    // Trays have no front window.
    let mut tray = definition(CartonModel::GluedTray, [100.0, 60.0, 30.0], 0.5);
    tray.window = Some([20.0, 10.0]);
    assert!(pieces(&tray)[0].cuts.is_empty());
}

#[test]
fn cross_dividers_are_two_strips_slotted_to_half_their_height() {
    let mut dividers = definition(CartonModel::CrossDividers, [200.0, 120.0, 60.0], 1.5);
    dividers.cells = Some([4, 3]);
    let strips = pieces(&dividers);
    assert_eq!(
        strips
            .iter()
            .map(|piece| piece.id.as_str())
            .collect::<Vec<_>>(),
        ["long-divider", "short-divider"]
    );
    let slot = 1.5 + 0.3;
    for (strip, length, cells) in [(&strips[0], 199.5, 4.0), (&strips[1], 119.5, 3.0)] {
        assert!((strip.bounds.max_x - length).abs() < 1e-9);
        assert!((strip.bounds.max_y - 60.0).abs() < 1e-9);
        assert!(strip.folds.is_empty());
        let expected = length * 60.0 - (cells - 1.0) * slot * 30.0;
        assert!((path_area(&strip.outline) - expected).abs() < 1e-6);
        // Every slot is centred on a cell boundary and reaches mid height.
        let points = flatten_path(&strip.outline, 0.01);
        for index in 1..cells as usize {
            let middle = length / cells * index as f64;
            for edge in [middle - slot / 2.0, middle + slot / 2.0] {
                assert!(points
                    .iter()
                    .any(|p| (p.x - edge).abs() < 1e-9 && (p.y - 30.0).abs() < 1e-9));
            }
        }
    }
    // Defaults to three by two cells.
    let plain = definition(CartonModel::CrossDividers, [200.0, 120.0, 60.0], 1.5);
    let default = pieces(&plain);
    let expected = 199.5 * 60.0 - 2.0 * slot * 30.0;
    assert!((path_area(&default[0].outline) - expected).abs() < 1e-6);
    for cells in [[1, 3], [13, 3], [3, 0]] {
        let mut bad = plain.clone();
        bad.cells = Some(cells);
        refused(&bad, "cells");
    }
    // Cells narrower than 5 mm plus the slot are refused.
    let mut crowded = definition(CartonModel::CrossDividers, [60.0, 120.0, 60.0], 1.5);
    crowded.cells = Some([10, 2]);
    refused(&crowded, "cells");
    let low = definition(CartonModel::CrossDividers, [200.0, 120.0, 8.0], 1.0);
    refused(&low, "height");
}

#[test]
fn openings_and_cells_are_written_only_when_set() {
    let plain = definition(CartonModel::StraightTuck, [100.0, 60.0, 150.0], 0.5);
    let json = serde_json::to_string(&plain).unwrap();
    for field in ["thumb_notch", "window", "cells", "external", "hang_hole"] {
        assert!(!json.contains(field), "{field}");
    }
    let mut set = plain.clone();
    set.thumb_notch = Some(18.0);
    set.window = Some([40.0, 50.0]);
    let json = serde_json::to_string(&set).unwrap();
    assert_eq!(
        serde_json::from_str::<CartonDefinition>(&json).unwrap(),
        set
    );
}

#[test]
fn a_hang_hole_adds_a_header_above_the_back_wall_and_moves_the_top_lid_to_the_front() {
    for model in [CartonModel::StraightTuck, CartonModel::ReverseTuck] {
        for (size, thickness, diameter) in [
            ([100.0, 60.0, 150.0], 0.5, 8.0),
            ([40.0, 20.0, 50.0], 0.3, 4.0),
            ([120.0, 90.0, 60.0], 1.5, 20.0),
        ] {
            let plain = definition(model, size, thickness);
            let mut hung = plain.clone();
            hung.hang_hole = Some(diameter);
            let proposal = generate_carton(&hung, &CancellationToken::new()).unwrap();
            let piece = &proposal.pieces[0];
            let find = |kind| {
                let found: Vec<_> = piece.panels.iter().filter(|p| p.kind == kind).collect();
                found
            };
            let (header, back, front) = (
                find(PanelKind::Header),
                find(PanelKind::Back),
                find(PanelKind::Front),
            );
            assert_eq!((header.len(), back.len(), front.len()), (1, 1, 1));
            let (header, back, front) = (&header[0].bounds, &back[0].bounds, &front[0].bounds);
            // As wide as the back wall, right above it, hole plus two margins tall.
            assert!((header.min_x - back.min_x).abs() < 1e-9);
            assert!((header.max_x - back.max_x).abs() < 1e-9);
            assert!((header.max_y - back.min_y).abs() < 1e-9);
            let tall = diameter + 2.0 * HANG_HOLE_MARGIN_MM;
            assert!((header.max_y - header.min_y - tall).abs() < 1e-9);
            // One round hole in the middle of the header, of the chosen diameter.
            assert_eq!(piece.cuts.len(), 1);
            let hole = flatten_path(&piece.cuts[0], 0.0005);
            let (cx, cy) = (
                (header.min_x + header.max_x) / 2.0,
                (header.min_y + header.max_y) / 2.0,
            );
            for point in &hole {
                let radius = (point.x - cx).hypot(point.y - cy);
                assert!((radius - diameter / 2.0).abs() < 1e-3, "{radius}");
            }
            let disc = std::f64::consts::PI * diameter * diameter / 4.0;
            // The circle is flattened to 0.5 µm of chord error.
            assert!((path_area(&piece.cuts[0]) - disc).abs() < 0.05);
            // The top lid now hinges on the front wall: one lid starts above it.
            let lids = find(PanelKind::Lid);
            let above_front = lids
                .iter()
                .filter(|lid| {
                    lid.bounds.max_y <= front.min_y + 1e-9
                        && lid.bounds.min_x >= front.min_x - 1e-9
                        && lid.bounds.max_x <= front.max_x + 1e-9
                })
                .count();
            assert_eq!(above_front, 1, "{model:?}");
            assert!(lids.iter().all(|lid| lid.bounds.max_y > header.max_y - 1e-9
                || lid.bounds.max_x <= back.min_x + 1e-9
                || lid.bounds.min_x >= back.max_x - 1e-9));
            // The header folds with nothing: it stays in the plane of the back.
            let folded = fold_model(&proposal).unwrap();
            assert_eq!(folded.panels.len(), piece.panels.len());
            let index = folded
                .panels
                .iter()
                .position(|panel| panel.kind == PanelKind::Header)
                .unwrap();
            assert!(folded.panels[index].hinge.is_none());
            assert_eq!(folded.panels[index].parent, Some(0));
            for progress in [0.0, 0.4, 1.0] {
                let pose = folded.pose(progress);
                for (flat, placed) in folded.panels[index].outline.iter().zip(&pose[index]) {
                    assert!((flat.x - placed[0]).abs() < 1e-9 && (flat.y - placed[1]).abs() < 1e-9);
                    assert!(placed[2].abs() < 1e-9);
                }
            }
            // Without the hole the blank is the one it always was.
            assert!(pieces(&plain)[0].cuts.is_empty());
            assert!(pieces(&plain)[0]
                .panels
                .iter()
                .all(|panel| panel.kind != PanelKind::Header));
        }
    }
}

#[test]
fn a_hang_hole_is_refused_where_it_cannot_be_built() {
    let base = definition(CartonModel::StraightTuck, [100.0, 60.0, 150.0], 0.5);
    for diameter in [3.9, 20.1, f64::NAN] {
        let mut wrong = base.clone();
        wrong.hang_hole = Some(diameter);
        refused(&wrong, "hang_hole");
    }
    // A narrow back wall leaves 5 mm of board beside the hole.
    let mut narrow = definition(CartonModel::ReverseTuck, [16.0, 12.0, 60.0], 0.5);
    narrow.hang_hole = Some(6.6);
    refused(&narrow, "hang_hole");
    narrow.hang_hole = Some(6.5);
    assert!(validate_carton(&narrow).is_ok());
    let mut both = base.clone();
    both.hang_hole = Some(8.0);
    both.thumb_notch = Some(18.0);
    refused(&both, "hang_hole");
    for model in [CartonModel::Sleeve, CartonModel::Slotted0201] {
        let mut other = definition(model, [100.0, 60.0, 150.0], 0.5);
        other.hang_hole = Some(8.0);
        refused(&other, "hang_hole");
    }
    // With a window the hole and the window are two separate cuts.
    let mut windowed = base.clone();
    windowed.hang_hole = Some(8.0);
    windowed.window = Some([40.0, 50.0]);
    assert_eq!(pieces(&windowed)[0].cuts.len(), 2);
    let json = serde_json::to_string(&windowed).unwrap();
    assert_eq!(
        serde_json::from_str::<CartonDefinition>(&json).unwrap(),
        windowed
    );
}
