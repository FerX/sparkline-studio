use super::*;
use crate::{
    gcode_import::ReviewPrimitive,
    machine::FrameAnchor,
    processing::{coordinate_policy::CoordinatePolicy, placement::Placement},
};

fn fixture() -> Plan {
    let mut builder = Builder::new([400.0, 300.0]).unwrap();
    builder
        .append([10_000, 10_000], 0, 0, 0, (1, 1), false)
        .unwrap();
    for point in [
        [30_000, 10_000],
        [30_000, 30_000],
        [10_000, 30_000],
        [10_000, 10_000],
    ] {
        builder
            .append(point, 1, 1_000_000, 200, (1, 1), true)
            .unwrap();
    }
    builder.boundaries.push(5);
    builder.finish(&AtomicBool::new(false)).unwrap()
}

fn manual_placement(initial_um: [i32; 2], translation_um: [i32; 2]) -> Placement {
    Placement {
        policy: CoordinatePolicy::ManualPositioning,
        initial_um,
        translation_um,
        anchor_target: None,
        finish_um: None,
        workspace_mm: [400.0, 300.0],
        signature: format!(
            "manual-{}-{}-{}-{}",
            initial_um[0], initial_um[1], translation_um[0], translation_um[1]
        ),
    }
}

fn profile(policy: CoordinatePolicy) -> MachineExportProfile {
    MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        s_max: 1_000,
        workspace_mm: [400.0, 300.0],
        policy,
    }
}

fn powered_bounds(plan: &Plan) -> [i32; 4] {
    let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    let mut previous = plan.initial_position;
    for index in 0..plan.count {
        let motion = plan.motion(index).unwrap();
        if motion.kind == 1 {
            for point in [previous, motion.end] {
                bounds[0] = bounds[0].min(point[0]);
                bounds[1] = bounds[1].min(point[1]);
                bounds[2] = bounds[2].max(point[0]);
                bounds[3] = bounds[3].max(point[1]);
            }
        }
        previous = motion.end;
    }
    bounds
}

#[test]
fn manual_placement_accepts_negative_axes_and_axis_crossing_route() {
    let cancel = AtomicBool::new(false);
    let placed = fixture()
        .finalize(
            &manual_placement([-10_000, -5_000], [-20_000, -15_000]),
            &cancel,
        )
        .unwrap();

    assert_eq!(
        placed.coordinate_policy,
        CoordinatePolicy::ManualPositioning
    );
    assert_eq!(placed.initial_position, [-10_000, -5_000]);
    assert_eq!(powered_bounds(&placed), [-10_000, -5_000, 10_000, 15_000]);
    assert!(placed.display_bounds[0] < 0.0);
    assert!(placed.display_bounds[1] < 0.0);
    for point in [[-10.0, -5.0], [0.0, 0.0], [10.0, 15.0]] {
        let normalized = placed.display_normalized(point);
        let world = placed.display_world(normalized);
        assert!((world[0] - point[0]).abs() < 1e-12);
        assert!((world[1] - point[1]).abs() < 1e-12);
    }
    placed.validate().unwrap();
}

#[test]
fn all_nine_anchors_place_the_exact_powered_reference_at_negative_target() {
    let cancel = AtomicBool::new(false);
    let base = fixture();
    let target = [-100_000, -120_000];
    for anchor in FrameAnchor::ALL {
        let placed = base
            .clone()
            .finalize(
                &Placement {
                    policy: CoordinatePolicy::ManualPositioning,
                    initial_um: target,
                    translation_um: [0, 0],
                    anchor_target: Some((anchor, target)),
                    finish_um: None,
                    workspace_mm: [400.0, 300.0],
                    signature: format!("negative-anchor-{anchor:?}"),
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(
            crate::machine::frame_anchor(powered_bounds(&placed), anchor),
            target,
            "anchor {anchor:?}"
        );
        placed.validate().unwrap();
    }
}

#[test]
fn signed_finish_is_one_laser_off_terminal_motion() {
    let cancel = AtomicBool::new(false);
    let mut placement = manual_placement([-10_000, -5_000], [-20_000, -15_000]);
    placement.finish_um = Some([-25_000, -30_000]);
    let placed = fixture().finalize(&placement, &cancel).unwrap();
    let last = placed.motion(placed.count - 1).unwrap();

    assert_eq!(placed.final_position, [-25_000, -30_000]);
    assert_eq!(last.end, [-25_000, -30_000]);
    assert_eq!((last.kind, last.feed, last.power), (0, 0, 0));
    assert_eq!(*placed.boundaries.last().unwrap(), placed.count);
    assert_eq!(
        String::from_utf8(placed.export(&cancel).unwrap())
            .unwrap()
            .matches("G0 X-25.000 Y-30.000 S0")
            .count(),
        1
    );
    placed.validate().unwrap();
}

#[test]
fn manual_limits_and_declared_policy_reject_the_same_signed_cases() {
    let cancel = AtomicBool::new(false);
    for initial in [
        [-10_000_000, 0],
        [10_000_000, 0],
        [0, -10_000_000],
        [0, 10_000_000],
    ] {
        fixture()
            .finalize(&manual_placement(initial, [0, 0]), &cancel)
            .unwrap();
    }
    for initial in [
        [-10_000_001, 0],
        [10_000_001, 0],
        [0, -10_000_001],
        [0, 10_000_001],
    ] {
        assert!(fixture()
            .finalize(&manual_placement(initial, [0, 0]), &cancel)
            .is_err());
    }

    let mut endpoint_outside = manual_placement([-9_990_000, 0], [-10_010_001, 0]);
    assert!(fixture().finalize(&endpoint_outside, &cancel).is_err());
    endpoint_outside.translation_um = [0, 0];
    endpoint_outside.finish_um = Some([-10_000_001, 0]);
    assert!(fixture().finalize(&endpoint_outside, &cancel).is_err());

    let mut declared = manual_placement([-1, 0], [-20_000, -15_000]);
    declared.policy = CoordinatePolicy::DeclaredBounds;
    assert!(fixture().finalize(&declared, &cancel).is_err());
}

#[test]
fn exact_signed_export_and_profile_policy_binding_are_preserved() {
    let cancel = AtomicBool::new(false);
    let placed = fixture()
        .finalize(
            &manual_placement([-10_000, -5_000], [-20_000, -15_000]),
            &cancel,
        )
        .unwrap();
    let manual = profile(CoordinatePolicy::ManualPositioning);
    let declared = profile(CoordinatePolicy::DeclaredBounds);
    let bound = placed.export_for_machine(&manual, &cancel).unwrap();
    let text = std::str::from_utf8(&bound.bytes).unwrap();

    assert!(text.contains("G1 X10.000 Y-5.000 F1000.000 S200"));
    assert!(text.contains("G1 X-10.000 Y15.000 F1000.000 S200"));
    assert!(!text.contains("4294967"));
    assert_ne!(
        manual.fingerprint().unwrap(),
        declared.fingerprint().unwrap()
    );
    assert!(placed.export_for_machine(&declared, &cancel).is_err());
}

#[test]
fn complete_signed_program_matches_independent_review_primitives() {
    let cancel = AtomicBool::new(false);
    let placed = fixture()
        .finalize(
            &manual_placement([-10_000, -5_000], [-20_000, -15_000]),
            &cancel,
        )
        .unwrap();
    let machine = profile(CoordinatePolicy::ManualPositioning);
    let emitted = placed.export_for_machine(&machine, &cancel).unwrap();
    let seed = [
        f64::from(placed.initial_position[0]) / 1_000.0,
        f64::from(placed.initial_position[1]) / 1_000.0,
    ];
    let mut source = format!("G0 X{:.3} Y{:.3}\n", seed[0], seed[1]).into_bytes();
    source.extend_from_slice(&emitted.bytes);
    let reviewed = crate::gcode_import::review_bytes(
        &source,
        &machine.external_import_profile(false),
        &cancel,
        |_, _| {},
    )
    .unwrap();
    let mut parsed = reviewed
        .primitives
        .iter()
        .filter(|primitive| matches!(primitive, ReviewPrimitive::Line { .. }))
        .collect::<Vec<_>>();
    if parsed.first().is_some_and(|primitive| {
        matches!(
            **primitive,
            ReviewPrimitive::Line {
                from: [0.0, 0.0],
                to,
                rapid: true,
                ..
            } if to == seed
        )
    }) {
        parsed.remove(0);
    }

    assert_eq!(parsed.len(), placed.count);
    for (index, primitive) in parsed.into_iter().enumerate() {
        let motion = placed.motion(index).unwrap();
        match primitive {
            ReviewPrimitive::Line {
                to,
                rapid,
                feed_mm_min,
                power,
                ..
            } => {
                assert_eq!(
                    *to,
                    [
                        f64::from(motion.end[0]) / 1_000.0,
                        f64::from(motion.end[1]) / 1_000.0,
                    ]
                );
                assert_eq!(*rapid, motion.kind == 0);
                if motion.kind == 0 {
                    assert_eq!(*feed_mm_min, None);
                    assert_eq!(*power, 0.0);
                } else {
                    assert_eq!(*feed_mm_min, Some(f64::from(motion.feed) / 1_000.0));
                    assert!(
                        (*power
                            - ((u64::from(motion.power) * u64::from(machine.s_max) + 500) / 1000)
                                as f64)
                            .abs()
                            < 1e-12
                    );
                }
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn finalizing_a_clone_does_not_change_default_unplaced_identity_or_export() {
    let cancel = AtomicBool::new(false);
    let base = fixture();
    let expected_id = base.id.clone();
    let expected_data = base.data.clone();
    let expected_export = base.export(&cancel).unwrap();

    let finalized = base
        .clone()
        .finalize(
            &manual_placement([-10_000, -5_000], [-20_000, -15_000]),
            &cancel,
        )
        .unwrap();
    assert_ne!(finalized.id, expected_id);
    assert_eq!(base.id, expected_id);
    assert_eq!(base.data, expected_data);
    assert_eq!(base.export(&cancel).unwrap(), expected_export);
    assert_eq!(base.coordinate_policy, CoordinatePolicy::DeclaredBounds);
    assert_eq!(base.display_bounds, [0.0, 0.0, 400.0, 300.0]);
    base.validate().unwrap();
}

#[test]
fn orientation_binds_exact_job_and_frame_endpoints_without_changing_plan_336() {
    use crate::machine::*;
    let cancel = AtomicBool::new(false);
    let plan = fixture();
    let original = plan.data.clone();
    let id = plan.id.clone();
    let mut fingerprints = std::collections::BTreeSet::new();
    for corner in OriginCorner::ALL {
        let mut export = profile(CoordinatePolicy::DeclaredBounds);
        export.origin = corner;
        let bound = plan.export_for_machine(&export, &cancel).unwrap();
        assert!(fingerprints.insert(bound.profile_fingerprint.clone()));
        let text = std::str::from_utf8(&bound.bytes).unwrap();
        for index in 0..plan.count {
            let motion = plan.motion(index).unwrap();
            let p = corner.map_um(motion.end, export.workspace_mm).unwrap();
            assert!(text.contains(&format!(
                "X{} Y{}",
                coordinate_policy::signed_mm(p[0]),
                coordinate_policy::signed_mm(p[1])
            )));
        }
        assert_eq!(bound.source_plan_id, id);
        let machine = MachineProfile {
            id: "origin-test".into(),
            name: "Virtual".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115200,
            workspace_mm: export.workspace_mm,
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: corner,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        };
        for shape in [FrameShape::Rectangle, FrameShape::Hull] {
            let draft = FramePlacementDraft {
                plan_id: id.clone(),
                shape,
                anchor: FrameAnchor::BottomLeft,
                mode: FramePlacementMode::Absolute([10., 10.]),
                feed_mm_min: 1234.,
            };
            let native_start = corner.map_point([7., 8.], export.workspace_mm);
            let proposal =
                build_placed_frame_cancellable(&plan, &machine, &draft, native_start, &cancel)
                    .unwrap();
            let admitted = DirectFrame::admit(&proposal, &cancel).unwrap();
            admitted.validate_profile(&machine).unwrap();
            assert_eq!(
                proposal.start_um,
                quantize_frame_point(native_start).unwrap()
            );
            for p in &proposal.perimeter_um {
                let canonical = corner.map_um(*p, export.workspace_mm).unwrap();
                assert!((10_000..=30_000).contains(&canonical[0]));
                assert!((10_000..=30_000).contains(&canonical[1]));
            }
        }
    }
    assert_eq!(plan.data, original);
    assert_eq!(plan.id, id);
}

#[test]
fn oriented_manual_export_retains_signed_policy_beyond_declared_extent_336() {
    let cancel = AtomicBool::new(false);
    let plan = fixture();
    let mut export = profile(CoordinatePolicy::ManualPositioning);
    export.origin = crate::machine::OriginCorner::LowerRight;
    export.workspace_mm = [15., 15.];
    let bound = plan.export_for_machine(&export, &cancel).unwrap();
    assert!(std::str::from_utf8(&bound.bytes)
        .unwrap()
        .contains("X-15.000"));
    export.policy = CoordinatePolicy::DeclaredBounds;
    assert!(plan.export_for_machine(&export, &cancel).is_err());
}

#[test]
fn air798_whole_job_stops_before_parking_and_external_requires_direct_send() {
    use crate::machine::automation::{Air, AirPlan};
    let cancel = AtomicBool::new(false);
    let mut placement = manual_placement([0, 0], [0, 0]);
    placement.finish_um = Some([5000, 6000]);
    let plan = fixture().finalize(&placement, &cancel).unwrap();
    assert!(!plan.needs_air());
    for air in [Air::M7, Air::M8, Air::External] {
        let mut machine = profile(CoordinatePolicy::ManualPositioning);
        machine.air = AirPlan {
            output: air,
            whole_job: true,
        };
        let bound = plan.export_for_machine(&machine, &cancel).unwrap();
        let code = std::str::from_utf8(&bound.bytes).unwrap();
        let on = std::str::from_utf8(air.command(true)).unwrap();
        let off = std::str::from_utf8(air.command(false)).unwrap();
        assert_eq!(code.matches(on).count(), 1);
        assert_eq!(code.matches(off).count(), 1 + usize::from(air.is_native()));
        assert!(code.find(on).unwrap() < code.find("G1 X").unwrap());
        assert!(code.rfind("G1 X").unwrap() < code.rfind(off).unwrap());
        assert!(code.rfind(off).unwrap() < code.find("G0 X5.000 Y6.000 S0").unwrap());
        let review = crate::plan_export::ExportProfileReview::selected(
            "id".into(),
            "Device".into(),
            machine.clone(),
        )
        .unwrap();
        assert_eq!(
            crate::plan_export::ExportReviewToken::new(1, &plan, review).is_ok(),
            air.is_native()
        );
    }
}
