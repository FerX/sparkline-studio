use sparkline_box_design::*;

fn definition() -> BoxDefinition {
    BoxDefinition {
        width: 180.0,
        depth: 120.0,
        height: 60.0,
        front_height: None,
        floor_rise: None,
        thickness: 3.0,
        compartments: true,
        columns: 3,
        rows: 2,
        divider_height: 45.0,
        removed: vec![],
        wall_layout: None,
        wall_links: None,
        finger_width: None,
        finger_space: None,
        joint_clearance: 0.0,
        lid_style: LidStyle::Flat,
        lid_handle: LidHandle::None,
        lid_clearance: 0.1,
        lid_play: 0.3,
        lid_height: 12.0,
        brim_height: 3.0,
        handle_height: 24.0,
        fitted_handles: true,
        handle_width: 0.0,
        handle_axis: HandleAxis::Horizontal,
        handle_clearance: 0.0,
        fang_size: 0.0,
        inset_openings: vec![],
        inset_slot_placement: Default::default(),
        inset_hole_diameter: 20.0,
        inset_slot_length: 30.0,
        inset_slot_width: 10.0,
        inset_slot_inset: 15.0,
        assembly_references: false,
        reference_height: 3.0,
        reference_margin: 2.0,
        split: None,
    }
}
fn request(d: BoxDefinition) -> GenerateRequest {
    GenerateRequest {
        schema: SCHEMA_V1,
        operation_id: "op-1".into(),
        document_id: "doc-1".into(),
        document_revision: 7,
        generation: 2,
        definition: d,
    }
}

#[test]
fn baseline_is_complete_and_deterministic() {
    let r = request(definition());
    let a = generate(&r, &CancellationToken::new()).unwrap();
    let b = generate(&r, &CancellationToken::new()).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.panels.len(), 10);
    assert_eq!(a.panels[0].id, "floor");
    assert_eq!(a.statistics.hole_count, 50);
    assert!(a.joints.len() >= 18);
    assert_eq!(a.document_revision, 7)
}

#[test]
fn nominal_dimensions_and_divider_slots_are_preserved() {
    let p = generate(&request(definition()), &CancellationToken::new()).unwrap();
    let floor = &p.panels[0];
    assert!((floor.bounds.max_x - floor.bounds.min_x - 186.0).abs() < 1e-8);
    assert!((floor.bounds.max_y - floor.bounds.min_y - 126.0).abs() < 1e-8);
    assert_eq!(floor.holes.len(), 28);
    for h in &floor.holes {
        let b = match h {
            Contour::Polygon { points, .. } => {
                let xs: Vec<_> = points.iter().map(|p| p.x).collect();
                (
                    xs.iter().copied().fold(f64::INFINITY, f64::min),
                    xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                )
            }
            _ => panic!(),
        };
        assert!(b.1 - b.0 >= 3.0 - 1e-9)
    }
}

#[test]
fn continuous_dividers_carry_complementary_crossing_slots() {
    let proposal = generate(&request(definition()), &CancellationToken::new()).unwrap();
    let horizontal = proposal
        .panels
        .iter()
        .find(|panel| panel.role == PanelRole::HorizontalDivider)
        .unwrap();
    let vertical: Vec<_> = proposal
        .panels
        .iter()
        .filter(|panel| panel.role == PanelRole::VerticalDivider)
        .collect();

    assert_eq!(horizontal.holes.len(), 2);
    assert_eq!(vertical.len(), 2);
    assert!(vertical.iter().all(|panel| panel.holes.len() == 1));
    assert!(horizontal
        .holes
        .iter()
        .all(|hole| bounds_height(hole) == 22.5));
}

fn bounds_height(contour: &Contour) -> f64 {
    match contour {
        Contour::Polygon { points, .. } => {
            let min = points
                .iter()
                .map(|point| point.y)
                .fold(f64::INFINITY, f64::min);
            let max = points
                .iter()
                .map(|point| point.y)
                .fold(f64::NEG_INFINITY, f64::max);
            max - min
        }
        _ => panic!("expected polygon"),
    }
}

#[test]
fn removed_grid_wall_changes_only_internal_topology() {
    let mut d = definition();
    d.removed.push(RemovedWall {
        axis: Axis::X,
        x: 1,
        y: 0,
    });
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    assert_eq!(
        p.panels
            .iter()
            .filter(|p| p.role == PanelRole::VerticalDivider)
            .count(),
        2
    );
    assert_eq!(
        p.panels
            .iter()
            .filter(|p| p.role == PanelRole::HorizontalDivider)
            .count(),
        1
    )
}

#[test]
fn arbitrary_l_shaped_layout_generates_segment_panels() {
    let mut d = definition();
    d.columns = 1;
    d.rows = 1;
    d.wall_layout = Some(WallLayout {
        xs: vec![0.5],
        ys: vec![0.5],
        vertical: vec![vec![true, true, true], vec![true, false, true]],
        horizontal: vec![vec![true, true], vec![true, false], vec![true, true]],
    });
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    assert_eq!(
        p.panels
            .iter()
            .filter(|p| matches!(
                p.role,
                PanelRole::VerticalDivider | PanelRole::HorizontalDivider
            ))
            .count(),
        2
    )
}

#[test]
fn joint_metadata_is_complementary_and_bounded() {
    let mut d = definition();
    d.joint_clearance = 0.2;
    d.finger_width = Some(7.0);
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    for j in p.joints {
        assert!(j.count >= 1);
        assert!((j.finger - 6.8).abs() < 1e-9);
        assert!((j.space - 6.2).abs() < 1e-9);
        assert!(j.end_remainder >= 0.0)
    }
}

#[test]
fn all_lid_styles_generate_explicit_parts() {
    for style in [
        LidStyle::None,
        LidStyle::Flat,
        LidStyle::OverTheTop,
        LidStyle::OnTop,
        LidStyle::FlatBrim,
        LidStyle::FlatFang,
        LidStyle::Inset,
    ] {
        let mut d = definition();
        d.lid_style = style;
        if style == LidStyle::Inset {
            d.divider_height = 57.0;
            d.inset_openings = vec![InsetOpening::Center, InsetOpening::Left]
        }
        let p = generate(&request(d), &CancellationToken::new()).unwrap();
        assert_eq!(
            p.panels.iter().any(|p| p.role == PanelRole::LidTop),
            style != LidStyle::None
        );
        if style == LidStyle::Inset {
            assert_eq!(
                p.panels
                    .iter()
                    .find(|p| p.role == PanelRole::LidTop)
                    .unwrap()
                    .holes
                    .len(),
                2
            )
        }
    }
}

#[test]
fn handles_create_matching_slot_and_part() {
    for h in [
        LidHandle::LongRounded,
        LidHandle::LongTrapezoid,
        LidHandle::LongDoubleRounded,
        LidHandle::Knob,
    ] {
        let mut d = definition();
        d.lid_handle = h;
        let p = generate(&request(d), &CancellationToken::new()).unwrap();
        assert!(p.panels.iter().any(|p| p.role == PanelRole::Handle));
        assert!(p
            .panels
            .iter()
            .find(|p| p.role == PanelRole::LidTop)
            .unwrap()
            .marks
            .iter()
            .any(|m| matches!(m, SemanticMark::HandleSlot { .. })))
    }
}

#[test]
fn lid_handle_styles_have_distinct_cut_profiles_and_coaxial_slots() {
    for axis in [HandleAxis::Horizontal, HandleAxis::Vertical] {
        let mut outlines = Vec::new();
        for style in [
            LidHandle::LongRounded,
            LidHandle::LongTrapezoid,
            LidHandle::LongDoubleRounded,
            LidHandle::Knob,
        ] {
            let mut d = definition();
            d.lid_handle = style;
            d.handle_width = 40.;
            d.handle_axis = axis;
            let model = generate(&request(d.clone()), &CancellationToken::new()).unwrap();
            let part = model
                .panels
                .iter()
                .find(|p| p.role == PanelRole::Handle)
                .unwrap();
            assert!(
                !outlines.contains(&part.outer),
                "duplicate cut for {style:?}"
            );
            outlines.push(part.outer.clone());
            for plate in model
                .panels
                .iter()
                .filter(|p| matches!(p.role, PanelRole::LidTop | PanelRole::LidBottom))
            {
                let slot = plate
                    .marks
                    .iter()
                    .find_map(|m| match m {
                        SemanticMark::HandleSlot { bounds, .. } => Some(bounds),
                        _ => None,
                    })
                    .unwrap();
                let frame = plate.assembly_frame.as_ref().unwrap();
                assert!(
                    (frame.origin[0] + slot.min_x.midpoint(slot.max_x) - d.width / 2.).abs() < 1e-9
                );
                // Plates are seen from above: local y runs along world -y.
                assert!(
                    (frame.origin[1] + slot.min_y.midpoint(slot.max_y) * frame.v[1] - d.depth / 2.)
                        .abs()
                        < 1e-9
                );
                let (length, thickness) = match axis {
                    HandleAxis::Horizontal => (slot.max_x - slot.min_x, slot.max_y - slot.min_y),
                    HandleAxis::Vertical => (slot.max_y - slot.min_y, slot.max_x - slot.min_x),
                };
                assert!(
                    (length
                        - if style == LidHandle::Knob {
                            40. / 3.
                        } else {
                            40.
                        })
                    .abs()
                        < 1e-9
                );
                assert!((thickness - d.thickness).abs() < 1e-9);
            }
        }
    }
}

#[test]
fn assembly_references_are_grouped_with_every_piece() {
    let mut d = definition();
    d.assembly_references = true;
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    assert!(p.panels.iter().all(|p| p
        .marks
        .iter()
        .any(|m| matches!(m, SemanticMark::AssemblyReference { .. }))));
    let ids: std::collections::HashSet<_> = p
        .panels
        .iter()
        .flat_map(|p| {
            p.marks.iter().filter_map(|m| {
                if let SemanticMark::AssemblyReference { id, .. } = m {
                    Some(id)
                } else {
                    None
                }
            })
        })
        .collect();
    assert_eq!(ids.len(), p.panels.len())
}

#[test]
fn oversized_panels_split_without_changing_parent_envelope() {
    let mut d = definition();
    d.compartments = false;
    d.lid_style = LidStyle::None;
    d.split = Some(SplitPolicy {
        usable_width: 100.0,
        usable_height: 100.0,
        rotate: false,
        method: SeamMethod::Finger,
        pitch: 12.0,
        depth: 1.5,
        backing_width: None,
        panel_overrides: std::collections::BTreeMap::new(),
        panel_methods: std::collections::BTreeMap::new(),
    });
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    let pieces: Vec<_> = p.panels.iter().filter(|p| p.source_id == "floor").collect();
    assert_eq!(pieces.len(), 4);
    let min_x = pieces
        .iter()
        .map(|p| p.bounds.min_x)
        .fold(f64::INFINITY, f64::min);
    let max_x = pieces
        .iter()
        .map(|p| p.bounds.max_x)
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = pieces
        .iter()
        .map(|p| p.bounds.min_y)
        .fold(f64::INFINITY, f64::min);
    let max_y = pieces
        .iter()
        .map(|p| p.bounds.max_y)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!((max_x - min_x - 186.0).abs() < 1e-8);
    assert!((max_y - min_y - 126.0).abs() < 1e-8);
    assert!(pieces
        .iter()
        .all(|p| p.split.as_ref().unwrap().piece_count == 4));
    let shared: Vec<_> = pieces
        .iter()
        .flat_map(|p| p.marks.iter())
        .filter_map(|m| {
            if let SemanticMark::Seam { id, path, .. } = m {
                Some((id, path))
            } else {
                None
            }
        })
        .collect();
    assert!(shared.iter().any(
        |(id, path)| shared.iter().any(|(other, other_path)| *id == *other
            && *path == *other_path
            && !std::ptr::eq(*path, *other_path))
    ));
}

#[test]
fn backing_split_emits_semantic_backing_parts() {
    let mut d = definition();
    d.compartments = false;
    d.lid_style = LidStyle::None;
    d.split = Some(SplitPolicy {
        usable_width: 100.0,
        usable_height: 100.0,
        rotate: false,
        method: SeamMethod::Backing,
        pitch: 12.0,
        depth: 1.5,
        backing_width: Some(18.0),
        panel_overrides: std::collections::BTreeMap::new(),
        panel_methods: std::collections::BTreeMap::new(),
    });
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    assert!(p.panels.iter().any(|p| p.role == PanelRole::BackingStrip))
}

#[test]
fn cancellation_returns_no_partial_proposal() {
    let token = CancellationToken::new();
    token.cancel();
    assert_eq!(
        generate(&request(definition()), &token).unwrap_err(),
        BoxError::Cancelled
    )
}

#[test]
fn invalid_and_unsupported_inputs_are_explicit() {
    let mut d = definition();
    d.thickness = 0.0;
    assert!(matches!(
        generate(&request(d), &CancellationToken::new()),
        Err(BoxError::InvalidInput { .. })
    ));
    let mut d = definition();
    d.wall_links = Some(WallLinks {
        groups: vec![],
        free: vec![],
    });
    assert!(generate(&request(d), &CancellationToken::new()).is_ok())
}

#[test]
fn letter_box_400_fixture_preserves_real_cell_sizes() {
    let mut d = definition();
    d.width = 396.0;
    d.depth = 396.0;
    d.height = 70.0;
    d.columns = 7;
    d.rows = 5;
    d.divider_height = 55.0;
    d.lid_style = LidStyle::Inset;
    d.inset_openings = vec![InsetOpening::Center];
    let p = generate(&request(d), &CancellationToken::new()).unwrap();
    assert_eq!(
        p.panels
            .iter()
            .filter(|p| matches!(p.role, PanelRole::VerticalDivider))
            .count(),
        6
    );
    assert_eq!(
        p.panels
            .iter()
            .filter(|p| matches!(p.role, PanelRole::HorizontalDivider))
            .count(),
        4
    );
    assert!(p
        .panels
        .iter()
        .all(|p| p.bounds.max_x - p.bounds.min_x <= 402.0 + 1e-8))
}

#[test]
fn freshness_guard_checks_all_context_fields() {
    let p = generate(&request(definition()), &CancellationToken::new()).unwrap();
    assert!(PublicationGuard {
        document_id: "doc-1",
        document_revision: 7,
        generation: 2
    }
    .accepts(&p));
    assert!(!PublicationGuard {
        document_id: "doc-1",
        document_revision: 8,
        generation: 2
    }
    .accepts(&p))
}

#[test]
fn split_parts_receive_unique_final_assembly_references() {
    let mut d = definition();
    d.compartments = false;
    d.lid_style = LidStyle::None;
    d.assembly_references = true;
    d.split = Some(SplitPolicy {
        usable_width: 100.0,
        usable_height: 100.0,
        rotate: false,
        method: SeamMethod::Finger,
        pitch: 12.0,
        depth: 1.5,
        backing_width: None,
        panel_overrides: std::collections::BTreeMap::new(),
        panel_methods: std::collections::BTreeMap::new(),
    });
    let proposal = generate(&request(d), &CancellationToken::new()).unwrap();
    assert!(proposal.panels.iter().any(|panel| panel.split.is_some()));
    let mut labels = std::collections::HashSet::new();
    for panel in &proposal.panels {
        let references: Vec<_> = panel
            .marks
            .iter()
            .filter_map(|mark| match mark {
                SemanticMark::AssemblyReference { text, origin, .. } => Some((text, origin)),
                _ => None,
            })
            .collect();
        assert_eq!(references.len(), 1, "{}", panel.id);
        assert!(labels.insert(references[0].0.clone()));
        assert!((references[0].1.x - panel.bounds.min_x - 2.0).abs() < 1e-9);
        assert!((references[0].1.y - panel.bounds.min_y - 2.0).abs() < 1e-9);
    }
}
