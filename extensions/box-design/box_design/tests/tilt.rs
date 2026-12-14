//! A box whose floor climbs towards the back between upright walls.
//!
//! No reference generator covers this shape, so the checks are geometric: the
//! generated panels are placed with their assembly frames and compared as
//! solids, which is what the cut parts must do on the table.
use sparkline_box_design::*;

fn definition() -> BoxDefinition {
    serde_json::from_value(serde_json::json!({
        "width": 180.0, "depth": 120.0, "height": 40.0, "thickness": 3.0,
        "columns": 3, "rows": 2, "divider_height": 30.0
    }))
    .unwrap()
}

fn tilted(rise: f64) -> BoxDefinition {
    let mut definition = definition();
    definition.floor_rise = Some(rise);
    definition
}

fn try_proposal(definition: BoxDefinition) -> Result<BoxProposal, BoxError> {
    generate(
        &GenerateRequest {
            schema: SCHEMA_V1,
            operation_id: "tilt".into(),
            document_id: "tilt".into(),
            document_revision: 1,
            generation: 1,
            definition,
        },
        &CancellationToken::new(),
    )
}

fn proposal(definition: BoxDefinition) -> BoxProposal {
    try_proposal(definition).unwrap()
}

fn panel<'a>(proposal: &'a BoxProposal, id: &str) -> &'a Panel {
    proposal
        .panels
        .iter()
        .find(|panel| panel.id == id)
        .unwrap_or_else(|| panic!("no panel {id}"))
}

fn points(contour: &Contour) -> &[Point] {
    match contour {
        Contour::Polygon { points, .. } => points,
        _ => panic!("not a polygon"),
    }
}

fn inside(polygon: &[Point], x: f64, y: f64) -> bool {
    let mut inside = false;
    for (a, b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        if (a.y > y) != (b.y > y) && x < a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x) {
            inside = !inside;
        }
    }
    inside
}

/// Whether a local point lies in the panel's material: inside its outline and
/// outside every opening.
fn material(panel: &Panel, x: f64, y: f64) -> bool {
    inside(points(&panel.outer), x, y) && !panel.holes.iter().any(|hole| inside(points(hole), x, y))
}

fn to_world(panel: &Panel, local: [f64; 3]) -> [f64; 3] {
    let frame = panel.assembly_frame.as_ref().unwrap();
    std::array::from_fn(|axis| {
        frame.origin[axis]
            + local[0] * frame.u[axis]
            + local[1] * frame.v[axis]
            + local[2] * frame.n[axis]
    })
}

fn to_local(panel: &Panel, world: [f64; 3]) -> [f64; 3] {
    let frame = panel.assembly_frame.as_ref().unwrap();
    let relative: [f64; 3] = std::array::from_fn(|axis| world[axis] - frame.origin[axis]);
    [frame.u, frame.v, frame.n]
        .map(|axis| axis.iter().zip(relative).map(|(a, b)| a * b).sum::<f64>())
}

/// Sample points of a panel's material, in the world, kept `skin` away from
/// both faces.
fn samples(panel: &Panel, thickness: f64, step: f64, skin: f64) -> Vec<[f64; 3]> {
    let bounds = &panel.bounds;
    let mut result = Vec::new();
    let mut x = bounds.min_x + step / 3.0;
    while x < bounds.max_x {
        let mut y = bounds.min_y + step / 3.0;
        while y < bounds.max_y {
            if material(panel, x, y) {
                for z in [skin, thickness / 2.0, thickness - skin] {
                    result.push(to_world(panel, [x, y, z]));
                }
            }
            y += step;
        }
        x += step;
    }
    result
}

/// Whether a world point lies inside the panel's material by more than
/// `margin` on every side.
fn deep_inside(panel: &Panel, thickness: f64, world: [f64; 3], margin: f64) -> bool {
    let [x, y, z] = to_local(panel, world);
    z > margin
        && z < thickness - margin
        && [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .iter()
            .all(|(dx, dy)| material(panel, x + dx * margin, y + dy * margin))
}

const STEP: f64 = 0.83;

/// Sample points of `first` that lie more than `margin` inside `second`.
fn overlap(first: &Panel, second: &Panel, thickness: f64, margin: f64) -> usize {
    samples(first, thickness, STEP, 0.05)
        .into_iter()
        .filter(|point| deep_inside(second, thickness, *point, margin))
        .count()
}

/// Sample points of `first` that pass through the slab of `second`: inside
/// its outline and between its faces, whether or not an opening is there.
fn through(first: &Panel, second: &Panel, thickness: f64) -> usize {
    samples(first, thickness, STEP, 0.05)
        .into_iter()
        .filter(|point| {
            let [x, y, z] = to_local(second, *point);
            z > 0.3 && z < thickness - 0.3 && inside(points(&second.outer), x, y)
        })
        .count()
}

fn assert_no_part_occupies_another(definition: BoxDefinition) {
    let thickness = definition.thickness;
    let proposal = proposal(definition);
    for first in &proposal.panels {
        let points = samples(first, thickness, STEP, 0.05);
        for second in proposal
            .panels
            .iter()
            .filter(|second| second.id != first.id)
        {
            let count = points
                .iter()
                .filter(|point| deep_inside(second, thickness, **point, 0.02))
                .count();
            assert_eq!(
                count, 0,
                "{} occupies {} at {count} points",
                first.id, second.id
            );
        }
    }
}

#[test]
fn a_level_floor_keeps_its_serialized_form_and_panels() {
    let plain = definition();
    assert!(!serde_json::to_string(&plain)
        .unwrap()
        .contains("floor_rise"));
    assert!(!plain.tilted());
    let mut zero = plain.clone();
    zero.floor_rise = Some(0.0);
    let (plain, zero) = (proposal(plain), proposal(zero));
    assert_eq!(plain.panels, zero.panels);
    assert_ne!(plain.definition_fingerprint, zero.definition_fingerprint);
}

#[test]
fn the_solid_check_itself_finds_parts_that_collide() {
    // Moving a divider sideways by half a slot must be seen as a collision.
    let definition = tilted(20.0);
    let thickness = definition.thickness;
    let mut proposal = proposal(definition);
    let index = proposal
        .panels
        .iter()
        .position(|panel| panel.role == PanelRole::HorizontalDivider)
        .unwrap();
    proposal.panels[index]
        .assembly_frame
        .as_mut()
        .unwrap()
        .origin[2] -= 1.5;
    let moved = proposal.panels[index].clone();
    let floor = panel(&proposal, "floor");
    assert!(overlap(&moved, floor, thickness, 0.02) > 0);
}

#[test]
fn no_part_occupies_another_on_a_tilted_floor() {
    for rise in [10.0, 30.0, 60.0] {
        assert_no_part_occupies_another(tilted(rise));
    }
}

#[test]
fn no_part_occupies_another_with_clearance_and_a_sloping_rim() {
    let mut definition = tilted(25.0);
    definition.joint_clearance = 0.1;
    definition.front_height = Some(30.0);
    definition.height = 50.0;
    assert_no_part_occupies_another(definition);
}

#[test]
fn no_part_occupies_another_with_dividers_that_end_on_dividers() {
    // Remove inner walls so that dividers end against other dividers on both
    // of their faces.
    let mut definition = tilted(20.0);
    definition.columns = 4;
    definition.rows = 3;
    definition.width = 240.0;
    definition.depth = 180.0;
    definition.removed = vec![
        RemovedWall {
            axis: Axis::X,
            x: 1,
            y: 0,
        },
        RemovedWall {
            axis: Axis::X,
            x: 1,
            y: 2,
        },
        RemovedWall {
            axis: Axis::Y,
            x: 2,
            y: 1,
        },
    ];
    assert_no_part_occupies_another(definition);
}

#[test]
fn the_floor_passes_through_all_four_walls_and_every_divider_through_the_floor() {
    let definition = tilted(30.0);
    let thickness = definition.thickness;
    let proposal = proposal(definition);
    let floor = panel(&proposal, "floor");
    for wall in ["wall/front", "wall/back", "wall/left", "wall/right"] {
        let count = through(floor, panel(&proposal, wall), thickness);
        assert!(count > 20, "the floor enters {wall} at only {count} points");
    }
    for divider in proposal.panels.iter().filter(|panel| {
        matches!(
            panel.role,
            PanelRole::VerticalDivider | PanelRole::HorizontalDivider
        )
    }) {
        let count = through(divider, floor, thickness);
        assert!(
            count > 5,
            "{} enters the floor at only {count} points",
            divider.id
        );
        // And each divider reaches the walls or dividers at its two ends.
        let ends = proposal
            .panels
            .iter()
            .filter(|other| other.id != divider.id && other.id != "floor")
            .filter(|other| through(divider, other, thickness) > 3)
            .count();
        assert!(ends >= 2, "{} is held at {ends} ends", divider.id);
    }
}

#[test]
fn walls_stay_upright_and_stand_on_the_table() {
    let definition = tilted(30.0);
    let thickness = definition.thickness;
    let top = definition.body_top();
    let proposal = proposal(definition);
    for item in &proposal.panels {
        let frame = item.assembly_frame.as_ref().unwrap();
        let corners: Vec<_> = [item.bounds.min_y, item.bounds.max_y]
            .into_iter()
            .map(|y| to_world(item, [item.bounds.min_x, y, 0.0])[2])
            .collect();
        let lowest = corners.iter().copied().fold(f64::INFINITY, f64::min);
        match item.role {
            PanelRole::Floor => {
                // Only the floor leans: 30 mm over 120 mm of depth.
                assert!((frame.n[1] / frame.n[2] + 30.0 / 120.0).abs() < 1e-12);
            }
            PanelRole::FrontWall
            | PanelRole::BackWall
            | PanelRole::LeftWall
            | PanelRole::RightWall => {
                assert_eq!(frame.n[2], 0.0, "{} leans", item.id);
                assert!((lowest + thickness).abs() < 1e-9, "{} floats", item.id);
            }
            _ => assert_eq!(frame.n[2], 0.0, "{} leans", item.id),
        }
    }
    // Level rim setting: the rim climbs with the floor, 30 mm from front to back.
    let front = panel(&proposal, "wall/front");
    let back = panel(&proposal, "wall/back");
    let height = |panel: &Panel| panel.bounds.max_y - panel.bounds.min_y;
    assert!((height(back) - height(front) - 30.0).abs() < 1e-9);
    assert!((to_world(back, [0.0, 0.0, 0.0])[2] - top).abs() < 1e-9);
}

#[test]
fn compartments_keep_their_height_above_the_floor_everywhere() {
    let definition = tilted(30.0);
    let (lift_front, lift_back) = (
        definition.floor_lift_at(0.0),
        definition.floor_lift_at(120.0),
    );
    let proposal = proposal(definition.clone());
    assert!((lift_back - lift_front - 30.0).abs() < 1e-12);
    let rim = |id: &str| to_world(panel(&proposal, id), [0.0, 0.0, 0.0])[2];
    assert!((rim("wall/front") - lift_front - 40.0).abs() < 1e-9);
    assert!((rim("wall/back") - lift_back - 40.0).abs() < 1e-9);
    // A divider from front to back is a parallelogram: 30 mm tall at both ends.
    let divider = proposal
        .panels
        .iter()
        .find(|panel| panel.role == PanelRole::VerticalDivider)
        .unwrap();
    let outline = points(&divider.outer);
    for x in [0.0, 120.0] {
        let edge: Vec<_> = outline.iter().filter(|p| (p.x - x).abs() < 1e-9).collect();
        let low = edge.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let high = edge.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
        assert!((high - low - 30.0).abs() < 1e-9, "at {x}: {low}..{high}");
    }
}

#[test]
fn lids_splitting_and_excessive_rise_are_refused() {
    let field = |definition: BoxDefinition| match try_proposal(definition) {
        Err(BoxError::InvalidInput { field, .. }) => field,
        other => panic!("expected an input error, got {other:?}"),
    };
    let mut lid = tilted(20.0);
    lid.lid_style = LidStyle::OnTop;
    assert_eq!(field(lid), "lid_style");
    let mut split = tilted(20.0);
    split.split = serde_json::from_value(serde_json::json!({
        "usable_width": 100.0, "usable_height": 100.0, "rotate": false,
        "method": "dovetail", "pitch": 12.0, "depth": 3.0
    }))
    .unwrap();
    assert_eq!(field(split), "split");
    assert_eq!(field(tilted(61.0)), "floor_rise");
    assert_eq!(field(tilted(-1.0)), "floor_rise");
    assert_eq!(field(tilted(f64::NAN)), "floor_rise");
}

#[test]
fn assembly_references_stay_on_the_material() {
    let mut definition = tilted(30.0);
    definition.assembly_references = true;
    let proposal = proposal(definition);
    // The parts whose outline the tilt changes where the code is placed.
    for item in proposal.panels.iter().filter(|panel| {
        matches!(
            panel.role,
            PanelRole::Floor | PanelRole::LeftWall | PanelRole::RightWall
        )
    }) {
        for mark in &item.marks {
            let SemanticMark::AssemblyReference { origin, height, .. } = mark else {
                continue;
            };
            for (x, y) in [
                (origin.x, origin.y),
                (origin.x + 2.0 * height, origin.y),
                (origin.x, origin.y + height),
                (origin.x + 2.0 * height, origin.y + height),
            ] {
                assert!(
                    inside(points(&item.outer), x, y),
                    "{}: reference corner {x},{y} is off the part",
                    item.id
                );
            }
        }
    }
}

/// Found with the solid check while building the tilted floor: on a level
/// floor too, divider heights just above a multiple of the joint pitch got
/// wall openings that did not match the divider's tenons.
#[test]
fn divider_tenons_match_the_wall_openings_at_every_height() {
    for height in [12.0, 17.0, 24.0, 27.0, 30.0, 38.0] {
        let mut level = definition();
        level.divider_height = height;
        assert_no_part_occupies_another(level);
        let mut tilted = tilted(20.0);
        tilted.divider_height = height;
        assert_no_part_occupies_another(tilted);
    }
}
