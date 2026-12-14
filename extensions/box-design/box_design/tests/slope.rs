//! A box whose rim slopes from the back wall to the front wall.
//!
//! No reference generator covers this shape, so the checks are geometric:
//! every sloped part is compared with the level box of the same height at the
//! place where the two must agree.
use sparkline_box_design::*;

fn definition() -> BoxDefinition {
    serde_json::from_value(serde_json::json!({
        "width": 180.0, "depth": 120.0, "height": 60.0, "thickness": 3.0,
        "columns": 3, "rows": 2, "divider_height": 30.0
    }))
    .unwrap()
}

fn sloped(back: f64, front: f64) -> BoxDefinition {
    let mut definition = definition();
    definition.height = back;
    definition.front_height = Some(front);
    definition
}

fn level(height: f64) -> BoxDefinition {
    let mut definition = definition();
    definition.height = height;
    definition
}

fn proposal(definition: BoxDefinition) -> BoxProposal {
    generate(
        &GenerateRequest {
            schema: SCHEMA_V1,
            operation_id: "slope".into(),
            document_id: "slope".into(),
            document_revision: 1,
            generation: 1,
            definition,
        },
        &CancellationToken::new(),
    )
    .unwrap()
}

fn panel<'a>(proposal: &'a BoxProposal, id: &str) -> &'a Panel {
    proposal
        .panels
        .iter()
        .find(|panel| panel.id == id)
        .unwrap_or_else(|| panic!("no panel {id}"))
}

fn points(panel: &Panel) -> &[Point] {
    match &panel.outer {
        Contour::Polygon { points, .. } => points,
        _ => panic!("{} is not a polygon", panel.id),
    }
}

/// The contour points on one vertical edge of a wall, as heights above the
/// wall's floor line, which every wall shares.
fn edge_profile(panel: &Panel, floor_y: f64, keep: impl Fn(f64) -> bool) -> Vec<(f64, f64)> {
    let mut profile: Vec<_> = points(panel)
        .iter()
        .filter(|point| keep(point.x) && point.y <= floor_y + 1e-9)
        .map(|point| (point.x, floor_y - point.y))
        .collect();
    profile.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
    profile
}

fn assert_profiles_match(actual: &[(f64, f64)], expected: &[(f64, f64)], what: &str) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "{what}: {actual:?} vs {expected:?}"
    );
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            (a.0 - e.0).abs() < 1e-9 && (a.1 - e.1).abs() < 1e-9,
            "{what}: {a:?} vs {e:?}"
        );
    }
}

fn hole_heights(panel: &Panel, floor_y: f64) -> Vec<(f64, f64)> {
    let mut heights: Vec<_> = panel
        .marks
        .iter()
        .filter_map(|mark| match mark {
            SemanticMark::DividerSlot { bounds, .. } => {
                Some((floor_y - bounds.max_y, floor_y - bounds.min_y))
            }
            _ => None,
        })
        .collect();
    heights.sort_by(|a, b| a.0.total_cmp(&b.0));
    heights.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
    heights
}

#[test]
fn a_level_rim_keeps_its_serialized_form_fingerprint_and_panels() {
    let plain = definition();
    assert!(!serde_json::to_string(&plain)
        .unwrap()
        .contains("front_height"));
    assert!(!plain.sloped());
    // An explicit front height equal to the back is the same geometry.
    let mut explicit = plain.clone();
    explicit.front_height = Some(plain.height);
    assert!(!explicit.sloped());
    let (a, b) = (proposal(plain), proposal(explicit));
    assert_eq!(a.panels, b.panels);
    assert_eq!(a.joints, b.joints);
    assert_ne!(a.definition_fingerprint, b.definition_fingerprint);
}

#[test]
fn front_and_back_walls_are_the_level_walls_of_their_own_height() {
    for (back, front) in [(60.0, 40.0), (40.0, 60.0)] {
        let slope = proposal(sloped(back, front));
        let (level_front, level_back) = (proposal(level(front)), proposal(level(back)));
        assert_eq!(
            panel(&slope, "wall/front").outer,
            panel(&level_front, "wall/front").outer
        );
        assert_eq!(
            panel(&slope, "wall/front").holes,
            panel(&level_front, "wall/front").holes
        );
        assert_eq!(
            panel(&slope, "wall/back").outer,
            panel(&level_back, "wall/back").outer
        );
        assert_eq!(
            panel(&slope, "floor").outer,
            panel(&level_back, "floor").outer
        );
        assert_eq!(slope.panels.len(), level_back.panels.len());
    }
}

#[test]
fn side_walls_are_trapezoids_with_a_straight_top_and_level_corner_joints() {
    for (back, front) in [(60.0, 40.0), (40.0, 60.0)] {
        let definition = sloped(back, front);
        let (depth, rim) = (definition.depth, definition.rim_height());
        let slope = proposal(definition);
        let (level_front, level_back) = (proposal(level(front)), proposal(level(back)));
        for id in ["wall/left", "wall/right"] {
            let wall = panel(&slope, id);
            let contour = points(wall);
            // The top is one straight edge between the two corner heights.
            let front_top = Point {
                x: 0.0,
                y: rim - front,
            };
            let back_top = Point {
                x: depth,
                y: rim - back,
            };
            let start = contour
                .iter()
                .position(|point| *point == front_top)
                .unwrap_or_else(|| panic!("{id}: no front top corner in {contour:?}"));
            assert_eq!(contour[(start + 1) % contour.len()], back_top, "{id}");
            assert!(
                contour.iter().all(|point| {
                    let top = front_top.y
                        + (back_top.y - front_top.y) * (point.x / depth).clamp(0.0, 1.0);
                    point.y >= top - 1e-9
                }),
                "{id}: material above the rim"
            );
            // Each corner joint is the joint of a level box of that height,
            // so it mates with the unchanged front or back wall.
            assert_profiles_match(
                &edge_profile(wall, rim, |x| x <= 1e-9),
                &edge_profile(panel(&level_front, id), front, |x| x <= 1e-9),
                &format!("{id} front corner {back}/{front}"),
            );
            assert_profiles_match(
                &edge_profile(wall, rim, |x| x >= depth - 1e-9),
                &edge_profile(panel(&level_back, id), back, |x| x >= depth - 1e-9),
                &format!("{id} back corner {back}/{front}"),
            );
            // Divider slots keep their distance from the floor.
            assert_eq!(
                hole_heights(wall, rim),
                hole_heights(panel(&level_back, id), back),
                "{id}"
            );
            assert_eq!(wall.holes.len(), panel(&level_back, id).holes.len());
        }
        // The joint records carry each corner's own length.
        let length = |id: &str| {
            slope
                .joints
                .iter()
                .find(|joint| joint.id == id)
                .unwrap_or_else(|| panic!("no joint {id}"))
                .nominal_length
        };
        assert_eq!(length("joint/wall/left/left"), front);
        assert_eq!(length("joint/wall/left/right"), back);
        assert_eq!(length("joint/wall/front/left"), front);
        assert_eq!(length("joint/wall/back/right"), back);
    }
}

#[test]
fn assembled_walls_reach_their_own_heights() {
    let slope = proposal(sloped(60.0, 40.0));
    let top = |id: &str| {
        let wall = panel(&slope, id);
        let frame = wall.assembly_frame.as_ref().unwrap();
        // Local y = 0 is the wall's top; v points down.
        frame.origin[2] + wall.bounds.min_y * frame.v[2]
    };
    assert_eq!(top("wall/front"), 40.0);
    assert_eq!(top("wall/back"), 60.0);
    assert_eq!(top("wall/left"), 60.0);
    assert_eq!(top("wall/right"), 60.0);
}

#[test]
fn flat_dividers_lids_and_splits_are_refused_explicitly_where_unsupported() {
    let field = |definition: BoxDefinition| match validate_definition(&definition) {
        Err(BoxError::InvalidInput { field, .. }) => field,
        other => panic!("expected an input error, got {other:?}"),
    };
    // Flat dividers stay below the lower wall, whichever it is.
    for (back, front) in [(60.0, 40.0), (40.0, 60.0)] {
        let mut tall = sloped(back, front);
        tall.divider_height = 45.0;
        assert_eq!(field(tall), "divider_height");
        let mut fits = sloped(back, front);
        fits.divider_height = 40.0;
        validate_definition(&fits).unwrap();
    }
    let mut lidded = sloped(60.0, 40.0);
    lidded.lid_style = LidStyle::OnTop;
    assert_eq!(field(lidded), "lid_style");
    let mut split = sloped(60.0, 40.0);
    split.split = Some(SplitPolicy {
        usable_width: 100.0,
        usable_height: 100.0,
        rotate: false,
        method: SeamMethod::Finger,
        pitch: 12.0,
        depth: 6.0,
        backing_width: None,
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    assert_eq!(field(split), "split");
    let mut thin = sloped(60.0, 5.0);
    thin.divider_height = 4.0;
    assert_eq!(field(thin), "front_height");
    // The same lid on a level rim is still accepted.
    let mut level = level(60.0);
    level.lid_style = LidStyle::OnTop;
    validate_definition(&level).unwrap();
}

#[test]
fn assembly_references_stay_inside_a_sloped_side_wall() {
    for (back, front) in [(60.0, 30.0), (30.0, 60.0)] {
        let mut definition = sloped(back, front);
        definition.divider_height = 20.0;
        definition.assembly_references = true;
        let (depth, rim) = (definition.depth, definition.rim_height());
        let (height, margin) = (definition.reference_height, definition.reference_margin);
        let slope = proposal(definition.clone());
        for id in ["wall/left", "wall/right"] {
            let origin = panel(&slope, id)
                .marks
                .iter()
                .find_map(|mark| match mark {
                    SemanticMark::AssemblyReference { origin, .. } => Some(*origin),
                    _ => None,
                })
                .unwrap();
            for x in [origin.x, origin.x + 2.0 * height] {
                let top = rim - definition.wall_height_at(x.clamp(0.0, depth));
                assert!(
                    origin.y >= top + margin - 1e-9,
                    "{id} {back}/{front}: code at {origin:?} above the rim at {top}"
                );
            }
        }
        // Parts without a sloping edge keep the position of a level box.
        let mut flat = level(back);
        flat.divider_height = 20.0;
        flat.assembly_references = true;
        let flat = proposal(flat);
        for id in ["wall/back", "floor"] {
            assert_eq!(panel(&slope, id).marks, panel(&flat, id).marks, "{id}");
        }
    }
}
