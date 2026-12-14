//! End-to-end plan checks for the laser audit corrections.
use super::*;

#[test]
fn actual_start_orders_the_right_contour_first_without_regenerating_send() {
    let mut doc = Document::default();
    doc.add("Left", Geometry::Rectangle, [10., 10.], [10., 10.]);
    doc.add("Right", Geometry::Rectangle, [150., 10.], [10., 10.]);
    doc.jobs[0].optimization = Some(
        path_optimization::OptimizationProfile::new(path_optimization::OptimizationSettings {
            enabled: true,
            best_start: true,
            inner_first: false,
            ..Default::default()
        })
        .unwrap(),
    );
    let initial = [
        160_000,
        (doc.page_size()[1] * 1000.).round() as i32 - 10_000,
    ];
    let request = DailyRequest {
        scope: scope::PreparationScope::ActivePage,
        placement: Some(placement::Placement {
            policy: CoordinatePolicy::DeclaredBounds,
            initial_um: initial,
            translation_um: [0, 0],
            anchor_target: None,
            finish_um: Some(initial),
            workspace_mm: doc.page_size(),
            signature: "captured-right".into(),
        }),
    };
    let result = crate::preview::calculate_daily_with_progress(
        doc,
        Arc::new(AtomicBool::new(false)),
        &request,
        None,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(result.plan.initial_position, initial);
    assert_eq!(result.plan.motion(0).unwrap().kind, 1);
    assert!(result.plan.motion(0).unwrap().end[0] >= 150_000);
    assert_eq!(result.plan.final_position, initial);
    assert_eq!(
        *result.bound.unwrap().unwrap().bytes,
        result.plan.export(&AtomicBool::new(false)).unwrap()
    );
}

#[test]
fn adjacency_threshold_and_old_profile_reach_preview_and_identical_export() {
    for (gap, tolerance, passes, expected) in [
        (0.002, 25, 1, 70.),
        (0.024, 25, 1, 70.),
        (0.025, 25, 1, 70.),
        (0.026, 25, 1, 80.),
        (0.002, 0, 1, 80.),
        (0.002, 25, 2, 140.),
    ] {
        let mut doc = Document::default();
        doc.add("Left", Geometry::Rectangle, [10., 10.], [10., 10.]);
        doc.add("Right", Geometry::Rectangle, [20. + gap, 10.], [10., 10.]);
        doc.layers[0]
            .update_primary_stage(|stage| stage.passes = passes)
            .unwrap();
        doc.jobs[0].optimization = Some(
            path_optimization::OptimizationProfile::new(path_optimization::OptimizationSettings {
                enabled: true,
                remove_shared_cuts: true,
                shared_cut_tolerance_um: tolerance,
                ..Default::default()
            })
            .unwrap(),
        );
        let original = doc.clone();
        let result = crate::preview::calculate_daily_with_progress(
            doc,
            Arc::new(AtomicBool::new(false)),
            &DailyRequest::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        assert!(
            (result.plan.powered_length_mm - expected).abs() < 1e-8,
            "gap={gap}, tolerance={tolerance}, actual={}",
            result.plan.powered_length_mm
        );
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
        let replan = prepare(&reopened, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert_eq!(result.plan.data, replan.data);
        assert_eq!(
            *result.bound.unwrap().unwrap().bytes,
            replan.export(&AtomicBool::new(false)).unwrap()
        );
    }
}

#[test]
fn playback_motion_reports_powered_and_travel_from_the_retained_timeline() {
    let mut doc = Document::default();
    doc.add("Part", Geometry::Rectangle, [10., 10.], [10., 10.]);
    let plan = prepare(&doc, &AtomicBool::new(false), |_, _| {}).unwrap();
    let (mut time, mut start) = (0., plan.initial_position);
    for index in 0..plan.count {
        let motion = plan.motion(index).unwrap();
        let length = duration(start, motion);
        if length > 0. {
            assert_eq!(plan.motion_at(time + length / 2.), Some(motion));
        }
        start = motion.end;
        time += length;
    }
    assert!(plan.motion_at(plan.seconds).is_none());
}

#[test]
#[ignore = "writes the synthetic laser handoff; requires a new SPARKLINE_LASER_FIXTURE_DIR"]
fn write_laser_audit_native_fixture() {
    let directory = std::path::PathBuf::from(
        std::env::var("SPARKLINE_LASER_FIXTURE_DIR").expect("new fixture directory required"),
    );
    std::fs::create_dir(&directory).unwrap();
    let mut doc = Document::default();
    doc.name = "Laser adjacency - two rectangles".into();
    doc.add("Left 10 mm", Geometry::Rectangle, [10., 10.], [10., 10.]);
    doc.add(
        "Right - gap 0.020 mm",
        Geometry::Rectangle,
        [20.020, 10.],
        [10., 10.],
    );
    doc.jobs[0].optimization = Some(
        path_optimization::OptimizationProfile::new(path_optimization::OptimizationSettings {
            enabled: true,
            remove_shared_cuts: true,
            shared_cut_tolerance_um: 25,
            ..Default::default()
        })
        .unwrap(),
    );
    let cancel = AtomicBool::new(false);
    let plan = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert!((plan.powered_length_mm - 70.).abs() < 1e-8);
    let saved = crate::project_storage::save(
        &doc,
        &directory.join("adjacent-rectangles.sparkline"),
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(saved.document, doc);
    std::fs::write(
        directory.join("adjacent-rectangles.gcode"),
        plan.export(&cancel).unwrap(),
    )
    .unwrap();
    std::fs::write(
        directory.join("oracle.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "gap_mm":0.020, "tolerance_mm":0.025, "passes":1,
            "unoptimized_powered_mm":80., "optimized_powered_mm":70.,
            "plan_id":plan.id, "initial_position":"offline assumed work zero",
            "source_object_count":2, "source_geometry_unchanged":true
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn parametric_star_retains_every_powered_vertex_pass_and_export_from_one_final_plan() {
    use crate::commands::drawing::{propose_generated, DrawingTarget, SourceFrame};
    use crate::drawing::{evaluate_source, DrawingKind, DrawingSource};
    for tips in [5u16, 7, 31] {
        let cancel = AtomicBool::new(false);
        let source = DrawingSource {
            kind: DrawingKind::Star {
                tips,
                inner_ratio: 0.35,
            },
            points: vec![[50., 50.], [60., 50.], [50., 60.]],
            handles: vec![],
            closed: true,
        };
        let proposal = evaluate_source(&source, &cancel).unwrap();
        let mut doc = propose_generated(
            &Document::default(),
            source.kind,
            &proposal,
            &DrawingTarget::Create {
                name: "Star".into(),
                location: 0.into(),
                layer_id: 0,
            },
            SourceFrame::BeforePlacement,
            &cancel,
        )
        .unwrap()
        .document;
        doc.layers[0]
            .update_primary_stage(|stage| stage.passes = 2)
            .unwrap();
        let original = doc.clone();
        let result = crate::preview::calculate_daily_with_progress(
            doc.clone(),
            Arc::new(AtomicBool::new(false)),
            &DailyRequest::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let mut actual = (0..result.plan.count)
            .filter_map(|index| {
                let motion = result.plan.motion(index).unwrap();
                (motion.kind == 1).then_some(motion.end)
            })
            .collect::<Vec<_>>();
        let mut expected = Vec::new();
        for _ in 0..2 {
            for index in 0..u32::from(tips) * 2 {
                let angle = std::f64::consts::PI * f64::from(index) / f64::from(tips);
                let radius = if index % 2 == 0 { 10. } else { 3.5 };
                expected.push([
                    ((50. + radius * angle.cos()) * 1000.).round() as i32,
                    ((doc.page_size()[1] - 50. - radius * angle.sin()) * 1000.).round() as i32,
                ]);
            }
        }
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
        let side =
            (100. + 3.5f64.powi(2) - 70. * (std::f64::consts::PI / f64::from(tips)).cos()).sqrt();
        let perimeter = f64::from(tips) * 2. * side;
        assert!(
            (result.plan.powered_length_mm - perimeter * 2.).abs() < 0.0015 * f64::from(tips) * 4.
        );
        assert_eq!(
            *result.bound.unwrap().unwrap().bytes,
            result.plan.export(&cancel).unwrap()
        );
        assert_eq!(doc, original);
    }
}

#[test]
fn dual_star_preserves_both_tip_sets_in_preview_and_the_same_exported_plan() {
    use crate::commands::drawing::{propose_generated, DrawingTarget, SourceFrame};
    use crate::drawing::{evaluate_source, DrawingKind, DrawingSource};
    for pairs in [5u16, 7] {
        let cancel = AtomicBool::new(false);
        let source = DrawingSource {
            kind: DrawingKind::DualStar {
                pairs,
                inner_ratio: 0.35,
                secondary_ratio: 0.7,
            },
            points: vec![[50., 50.], [60., 50.], [50., 60.]],
            handles: vec![],
            closed: true,
        };
        let proposal = evaluate_source(&source, &cancel).unwrap();
        let mut doc = propose_generated(
            &Document::default(),
            source.kind,
            &proposal,
            &DrawingTarget::Create {
                name: "Dual star".into(),
                location: 0.into(),
                layer_id: 0,
            },
            SourceFrame::BeforePlacement,
            &cancel,
        )
        .unwrap()
        .document;
        doc.layers[0]
            .update_primary_stage(|s| s.passes = 2)
            .unwrap();
        let original = doc.clone();
        let result = crate::preview::calculate_daily_with_progress(
            doc.clone(),
            Arc::new(AtomicBool::new(false)),
            &DailyRequest::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let mut actual = (0..result.plan.count)
            .filter_map(|i| {
                let m = result.plan.motion(i).unwrap();
                (m.kind == 1).then_some(m.end)
            })
            .collect::<Vec<_>>();
        let mut expected = Vec::new();
        for _ in 0..2 {
            for index in 0..u32::from(pairs) * 4 {
                let angle = std::f64::consts::PI * f64::from(index) / (2. * f64::from(pairs));
                let radius = match index % 4 {
                    0 => 10.,
                    2 => 7.,
                    _ => 3.5,
                };
                expected.push([
                    ((50. + radius * angle.cos()) * 1000.).round() as i32,
                    ((doc.page_size()[1] - 50. - radius * angle.sin()) * 1000.).round() as i32,
                ]);
            }
        }
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
        let cos = (std::f64::consts::PI / (2. * f64::from(pairs))).cos();
        let long = (100. + 3.5f64.powi(2) - 70. * cos).sqrt();
        let short = (49. + 3.5f64.powi(2) - 49. * cos).sqrt();
        let perimeter = 2. * f64::from(pairs) * (long + short);
        assert!(
            (result.plan.powered_length_mm - 2. * perimeter).abs() < 0.0015 * f64::from(pairs) * 8.
        );
        assert_eq!(
            *result.bound.unwrap().unwrap().bytes,
            result.plan.export(&cancel).unwrap()
        );
        assert_eq!(doc, original);
    }
}
