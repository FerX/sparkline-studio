//! Slots of an inset lid cut as notches on the panel edges.
use sparkline_box_design::*;

fn definition(openings: &[InsetOpening]) -> BoxDefinition {
    let mut definition: BoxDefinition = serde_json::from_value(serde_json::json!({
        "width": 200.0, "depth": 120.0, "height": 60.0, "thickness": 3.0,
        "columns": 2, "rows": 2, "divider_height": 50.0, "lid_style": "inset",
        "inset_slot_placement": "edge"
    }))
    .unwrap();
    definition.inset_openings = openings.to_vec();
    definition
}

fn generated(definition: BoxDefinition) -> Result<BoxProposal, BoxError> {
    generate(
        &GenerateRequest {
            schema: SCHEMA_V1,
            operation_id: "edge-slots".into(),
            document_id: "edge-slots".into(),
            document_revision: 1,
            generation: 1,
            definition,
        },
        &CancellationToken::new(),
    )
}

fn plate(proposal: &BoxProposal) -> &Panel {
    proposal
        .panels
        .iter()
        .find(|panel| panel.role == PanelRole::LidTop)
        .unwrap()
}

#[test]
fn each_edge_slot_is_a_notch_in_the_outline_with_the_entered_sizes() {
    use InsetOpening::*;
    let proposal = generated(definition(&[Center, Top, Bottom, Left, Right])).unwrap();
    let plate = plate(&proposal);
    // Only the center hole stays a hole.
    assert!(matches!(plate.holes[..], [Contour::Circle { .. }]));
    let Contour::Polygon { points, closed } = &plate.outer else {
        panic!("outline is not a polygon");
    };
    assert!(*closed);
    let (w, h) = (199.8, 119.8);
    assert!((plate.bounds.max_x - w).abs() < 1e-9);
    assert!((plate.bounds.max_y - h).abs() < 1e-9);
    let has = |x: f64, y: f64| {
        points
            .iter()
            .any(|p| (p.x - x).abs() < 1e-9 && (p.y - y).abs() < 1e-9)
    };
    // Mouths 30 mm wide in the middle of each edge, 10 mm deep.
    for along in [-15.0, 15.0] {
        assert!(has(w / 2.0 + along, 0.0) && has(w / 2.0 + along, h));
        assert!(has(0.0, h / 2.0 + along) && has(w, h / 2.0 + along));
    }
    for across in [-5.0, 5.0] {
        assert!(has(w / 2.0 + across, 10.0) && has(w / 2.0 + across, h - 10.0));
        assert!(has(10.0, h / 2.0 + across) && has(w - 10.0, h / 2.0 + across));
    }
    let area = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum::<f64>()
        / 2.0;
    // Each notch removes the rectangle less two rounded corners.
    let notch = 30.0 * 10.0 - 2.0 * 100.0 * (1.0 - std::f64::consts::FRAC_PI_4);
    assert!((area - (w * h - 4.0 * notch)).abs() < 0.1, "{area}");
}

#[test]
fn unchosen_edges_stay_straight_and_the_distance_from_the_edge_is_unused() {
    let mut one = definition(&[InsetOpening::Left]);
    let first = generated(one.clone()).unwrap();
    assert!(plate(&first).holes.is_empty());
    one.inset_slot_inset = 40.0;
    assert_eq!(
        plate(&generated(one.clone()).unwrap()).outer,
        plate(&first).outer
    );
    one.inset_openings.clear();
    let Contour::Polygon { points, .. } = plate(&generated(one).unwrap()).outer.clone() else {
        panic!("outline is not a polygon");
    };
    assert_eq!(points.len(), 4);
}

#[test]
fn edge_slots_without_enough_material_are_refused() {
    use InsetOpening::*;
    let refused = |change: &dyn Fn(&mut BoxDefinition), openings: &[InsetOpening]| {
        let mut definition = definition(openings);
        change(&mut definition);
        generated(definition).is_err()
    };
    assert!(refused(&|d| d.inset_slot_length = 198.0, &[Top]));
    assert!(refused(
        &|d| {
            d.inset_slot_length = 119.0;
            d.inset_slot_width = 119.0;
        },
        &[Top]
    ));
    // Opposite notches would meet.
    assert!(refused(
        &|d| {
            d.inset_slot_length = 60.0;
            d.inset_slot_width = 59.5;
        },
        &[Top, Bottom]
    ));
    // Adjacent notches would meet at a corner.
    assert!(refused(
        &|d| {
            d.inset_slot_length = 110.0;
            d.inset_slot_width = 50.0;
        },
        &[Top, Left]
    ));
    assert!(refused(&|d| d.inset_slot_width = 49.0, &[Top, Center]));
    assert!(!refused(&|_| {}, &[Top, Left, Center]));
}

#[test]
fn the_default_placement_is_not_serialized() {
    let mut definition = definition(&[InsetOpening::Top]);
    let edge = serde_json::to_value(&definition).unwrap();
    assert_eq!(edge["inset_slot_placement"], "edge");
    definition.inset_slot_placement = SlotPlacement::Inside;
    let inside = serde_json::to_value(&definition).unwrap();
    assert!(inside.get("inset_slot_placement").is_none());
}
