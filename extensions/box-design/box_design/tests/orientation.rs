//! Cut pieces keep the orientation the operator sees while designing.
//!
//! The Design view draws the plan from above: x to the right and the front
//! wall at the bottom. A generated piece is published on a Page whose y axis
//! points down, with its cut-local coordinates only translated. So the local
//! frame of every piece fixes how it looks on the sheet:
//!
//! - horizontal plates (floor, lid plates) must look like the plan: local x is
//!   world +x and local y runs from the back (top) to the front (bottom);
//! - upright pieces stand with their top up: local y is world -z;
//! - pieces across the box (front, back, horizontal dividers) keep plan x;
//! - pieces along the depth (side walls, vertical dividers) are the plan
//!   turned a quarter clockwise: the front end is on the left.
use sparkline_box_design::*;

fn definition() -> BoxDefinition {
    // One vertical divider at 60 mm and one horizontal divider 30 mm behind
    // the front wall, in the left compartment only: nothing is symmetric.
    serde_json::from_value(serde_json::json!({
        "width": 200.0, "depth": 120.0, "height": 40.0, "thickness": 3.0,
        "columns": 2, "rows": 2, "divider_height": 30.0,
        "assembly_references": true, "reference_height": 4.0,
        "wall_layout": {
            "xs": [0.3], "ys": [0.25],
            "vertical": [[true, true, true], [true, true, true]],
            "horizontal": [[true, true], [true, false], [true, true]]
        }
    }))
    .unwrap()
}

fn proposal(definition: BoxDefinition) -> BoxProposal {
    generate(
        &GenerateRequest {
            schema: SCHEMA_V1,
            operation_id: "orientation".into(),
            document_id: "orientation".into(),
            document_revision: 1,
            generation: 1,
            definition,
        },
        &CancellationToken::new(),
    )
    .unwrap()
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
}

fn axis_name(vector: [f64; 3]) -> String {
    let names = ["x", "y", "z"];
    vector
        .iter()
        .enumerate()
        .find(|(_, value)| value.abs() > 0.5)
        .map(|(index, value)| format!("{}{}", if *value > 0.0 { "+" } else { "-" }, names[index]))
        .unwrap_or_else(|| "?".into())
}

/// Page right and page down for a piece, as the plan of the Design view
/// expects them, or `None` for pieces outside this contract.
fn expected(role: &PanelRole, frame: &AssemblyFrameV1) -> Option<([f64; 3], [f64; 3])> {
    const PLUS_X: [f64; 3] = [1.0, 0.0, 0.0];
    const PLUS_Y: [f64; 3] = [0.0, 1.0, 0.0];
    const MINUS_Y: [f64; 3] = [0.0, -1.0, 0.0];
    const DOWN: [f64; 3] = [0.0, 0.0, -1.0];
    match role {
        PanelRole::Floor | PanelRole::LidTop | PanelRole::LidBottom => Some((PLUS_X, MINUS_Y)),
        PanelRole::FrontWall | PanelRole::BackWall | PanelRole::HorizontalDivider => {
            Some((PLUS_X, DOWN))
        }
        PanelRole::LeftWall | PanelRole::RightWall | PanelRole::VerticalDivider => {
            Some((PLUS_Y, DOWN))
        }
        // Lid rims follow their own side; checked by their plane.
        PanelRole::LidSide | PanelRole::LidBrim | PanelRole::LidFang | PanelRole::LidSupport => {
            Some(if frame.u[1].abs() > 0.5 {
                (PLUS_Y, DOWN)
            } else {
                (PLUS_X, DOWN)
            })
        }
        _ => None,
    }
}

fn report(proposal: &BoxProposal) -> Vec<String> {
    let mut wrong = Vec::new();
    for panel in &proposal.panels {
        let frame = panel.assembly_frame.as_ref().expect("explicit frame");
        let measured = format!(
            "{:<22} right {} down {} seen along {}",
            panel.id,
            axis_name(frame.u),
            axis_name(frame.v),
            axis_name(frame.n)
        );
        eprintln!("{measured}");
        if let Some((right, down)) = expected(&panel.role, frame) {
            if !close(frame.u, right) || !close(frame.v, down) {
                wrong.push(measured);
            }
        }
    }
    wrong
}

#[test]
fn every_piece_keeps_the_design_orientation() {
    let wrong = report(&proposal(definition()));
    assert!(
        wrong.is_empty(),
        "pieces not oriented as designed:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn every_lid_plate_keeps_the_design_orientation() {
    for style in [
        "flat",
        "over_the_top",
        "on_top",
        "flat_brim",
        "flat_fang",
        "inset",
    ] {
        let mut definition = definition();
        definition.lid_style = serde_json::from_value(serde_json::json!(style)).unwrap();
        // Brim and fang strips are too narrow for 4 mm piece codes.
        definition.assembly_references = false;
        let wrong = report(&proposal(definition));
        assert!(
            wrong.is_empty(),
            "{style}: pieces not oriented as designed:\n{}",
            wrong.join("\n")
        );
    }
}

/// The floor slot of the divider 30 mm behind the front wall lies in the
/// lower part of the published floor, as in the plan.
#[test]
fn floor_slot_near_the_front_is_drawn_near_the_bottom() {
    let proposal = proposal(definition());
    let floor = proposal
        .panels
        .iter()
        .find(|panel| panel.id == "floor")
        .unwrap();
    let slot = floor
        .marks
        .iter()
        .find_map(|mark| match mark {
            SemanticMark::DividerSlot {
                axis: Axis::Y,
                bounds,
                ..
            } => Some(bounds.clone()),
            _ => None,
        })
        .expect("horizontal divider slot");
    let centre = slot.min_y.midpoint(slot.max_y);
    let from_bottom = floor.bounds.max_y - centre;
    eprintln!(
        "floor {:.1} mm high, horizontal divider slot centre {:.1} mm from the top, {:.1} mm from the bottom",
        floor.bounds.max_y - floor.bounds.min_y,
        centre - floor.bounds.min_y,
        from_bottom
    );
    // 30 mm divider axis plus the 3 mm front wall.
    assert!(
        (from_bottom - 33.0).abs() < 1e-9,
        "slot is {from_bottom} mm from the bottom"
    );
    // Its slot sits under the left compartment, as in the plan.
    assert!(slot.max_x < 3.0 + 60.0);
    // Assembled, the slot still lies under the divider 30 mm behind the
    // front wall, and the plate still fills z from -3 to 0.
    let frame = floor.assembly_frame.as_ref().unwrap();
    let world = |x: f64, y: f64, z: f64| {
        std::array::from_fn::<f64, 3, _>(|axis| {
            frame.origin[axis] + x * frame.u[axis] + y * frame.v[axis] + z * frame.n[axis]
        })
    };
    let assembled = world(slot.min_x.midpoint(slot.max_x), centre, 0.0);
    assert!(
        (assembled[1] - 30.0).abs() < 1e-9,
        "assembled at {assembled:?}"
    );
    assert!((world(0.0, 0.0, 0.0)[2]).abs() < 1e-9);
    assert!((world(0.0, 0.0, 3.0)[2] + 3.0).abs() < 1e-9);
}

/// The piece code stays readable and inside the floor after the turn.
#[test]
fn floor_reference_stays_inside_the_top_left_corner() {
    let proposal = proposal(definition());
    let floor = proposal
        .panels
        .iter()
        .find(|panel| panel.id == "floor")
        .unwrap();
    let origin = floor
        .marks
        .iter()
        .find_map(|mark| match mark {
            SemanticMark::AssemblyReference { origin, .. } => Some(*origin),
            _ => None,
        })
        .unwrap();
    assert!(origin.x < floor.bounds.min_x + 10.0 && origin.y < floor.bounds.min_y + 10.0);
}
