//! Independent small drawing oracle and exact finalized-output pipeline checks.
use super::*;
use crate::machine::{ExecutionSnapshot, OriginCorner};
use crate::plan_export::{
    stage_bound_export, DestinationReview, ExportProfileReview, ExportReviewToken,
};
use std::collections::BTreeMap;

fn drawing() -> Document {
    let mut doc = Document::default();
    doc.add("5 by 3 mm cut", Geometry::Rectangle, [10., 20.], [5., 3.]);
    doc.layers[0]
        .update_primary_stage(|stage| {
            stage.passes = 2;
            stage.speed_mm_min = 900.;
            stage.power_percent = 25.;
        })
        .unwrap();
    let program = doc.layers[0].program.with_global_passes(3).unwrap();
    doc.replace_layer_program(doc.layers[0].id, program)
        .unwrap();
    let reference = doc.add(
        "reference only",
        Geometry::Rectangle,
        [80., 80.],
        [12., 12.],
    );
    let reference_layer = doc
        .resolve_palette_layer(crate::palette::PaletteKey::Tool1)
        .unwrap();
    doc.assign_layer(&[reference], reference_layer).unwrap();
    doc
}
fn map(point: [i32; 2], origin: OriginCorner, page: [f64; 2]) -> [i32; 2] {
    let [x, y] = point;
    let w = (page[0] * 1000.).round() as i32;
    let h = (page[1] * 1000.).round() as i32;
    match origin {
        OriginCorner::LowerLeft => [x, y],
        OriginCorner::LowerRight => [w - x, y],
        OriginCorner::UpperLeft => [x, h - y],
        OriginCorner::UpperRight => [w - x, h - y],
    }
}
fn decimal(word: &str) -> i32 {
    (word[1..].parse::<f64>().unwrap() * 1000.).round() as i32
}
fn edge(a: [i32; 2], b: [i32; 2]) -> ([i32; 2], [i32; 2]) {
    (a.min(b), a.max(b))
}

#[test]
fn literal_drawing_preview_file_and_machine_cursor_agree_across_origins_and_power_scales() {
    let cancel = AtomicBool::new(false);
    let doc = drawing();
    let original = doc.clone();
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("source.spark");
    crate::project_storage::save(&doc, &project, None, &cancel).unwrap();
    let reopened = crate::project_storage::load(&project, &cancel)
        .unwrap()
        .document;
    assert_eq!(reopened, doc);
    for origin in OriginCorner::ALL {
        for s_max in [255, 1000, 10000] {
            let profile = MachineExportProfile {
                air: Default::default(),
                origin,
                s_max,
                workspace_mm: doc.page_size(),
                policy: CoordinatePolicy::DeclaredBounds,
            };
            let result = crate::preview::calculate_daily_with_progress(
                reopened.clone(),
                Arc::new(AtomicBool::new(false)),
                &DailyRequest::default(),
                Some(profile.clone()),
                &mut |_| {},
            )
            .unwrap();
            let plan = result.plan.clone();
            let bound = result.bound.unwrap().unwrap();
            assert_eq!(bound.source_plan_id, plan.id);
            assert!((plan.powered_length_mm - 96.).abs() < 1e-8);
            let h = (plan.page[1] * 1000.).round() as i32;
            let corners = [
                [10000, h - 20000],
                [15000, h - 20000],
                [15000, h - 23000],
                [10000, h - 23000],
            ];
            let mut expected = BTreeMap::new();
            for i in 0..4 {
                expected.insert(
                    edge(
                        map(corners[i], origin, plan.page),
                        map(corners[(i + 1) % 4], origin, plan.page),
                    ),
                    6usize,
                );
            }
            let code = std::str::from_utf8(&bound.bytes).unwrap();
            assert!(code.contains("G21 G17 G90 G94 G54"));
            let lines: Vec<_> = code
                .lines()
                .filter(|l| l.starts_with("G0 X") || l.starts_with("G1 X"))
                .collect();
            assert_eq!(lines.len(), plan.count + 1);
            let mut previous = map([0, 0], origin, plan.page);
            let mut actual = BTreeMap::new();
            for (index, line) in lines.iter().enumerate() {
                let words: Vec<_> = line.split_ascii_whitespace().collect();
                let end = [decimal(words[1]), decimal(words[2])];
                if index == 0 {
                    assert_eq!(end, previous);
                    continue;
                }
                let motion = plan.motion(index - 1).unwrap();
                assert_eq!(end, map(motion.end, origin, plan.page));
                let power = words
                    .last()
                    .unwrap()
                    .strip_prefix('S')
                    .unwrap()
                    .parse::<u32>()
                    .unwrap();
                if power > 0 {
                    assert_eq!(words[0], "G1");
                    assert_eq!(decimal(words[3]), 900000);
                    assert_eq!(power, (s_max * 25 + 50) / 100);
                    *actual.entry(edge(previous, end)).or_insert(0usize) += 1;
                }
                previous = end;
            }
            assert_eq!(actual, expected, "{origin:?} S{s_max}");
            let review = ExportReviewToken::new(
                7,
                &plan,
                ExportProfileReview::selected("fixture".into(), "Fixture".into(), profile).unwrap(),
            )
            .unwrap();
            let target = root.path().join(format!("{origin:?}-{s_max}.gcode"));
            let destination = DestinationReview::capture(target.clone(), false).unwrap();
            let staged = stage_bound_export(
                plan.clone(),
                bound.clone(),
                target.clone(),
                review.clone(),
                &cancel,
            )
            .unwrap();
            staged
                .verify_for_publication(&cancel)
                .unwrap()
                .publish_reviewed(&review, &destination, &cancel)
                .unwrap();
            assert_eq!(std::fs::read(target).unwrap(), *bound.bytes);
            let snapshot = ExecutionSnapshot::new(plan.id.clone(), bound.bytes.clone()).unwrap();
            assert_eq!(snapshot.plan_id, plan.id);
            assert_eq!(snapshot.program_sha256, bound.program_sha256);
            let mut cursor = snapshot.program.cursor(&cancel).unwrap();
            let mut wire = Vec::new();
            while let Some(line) = cursor.next_line(&cancel).unwrap() {
                wire.extend_from_slice(&line);
            }
            assert_eq!(wire, *bound.bytes);
        }
    }
    assert_eq!(doc, original);
}

#[test]
fn signed_manual_placement_and_fractional_finish_preserve_every_reviewed_motion() {
    let doc = drawing();
    let cancel = AtomicBool::new(false);
    let placement = placement::Placement {
        policy: CoordinatePolicy::ManualPositioning,
        initial_um: [-15000, -25000],
        translation_um: [-20000, -(doc.page_size()[1] * 1000.).round() as i32],
        anchor_target: None,
        finish_um: Some([-12500, -18750]),
        workspace_mm: doc.page_size(),
        signature: "independent-signed-fixture".into(),
    };
    let request = DailyRequest {
        scope: scope::PreparationScope::ActivePage,
        placement: Some(placement),
    };
    let profile = MachineExportProfile {
        air: Default::default(),
        origin: OriginCorner::LowerLeft,
        s_max: 255,
        workspace_mm: doc.page_size(),
        policy: CoordinatePolicy::ManualPositioning,
    };
    let result = crate::preview::calculate_daily_with_progress(
        doc,
        Arc::new(AtomicBool::new(false)),
        &request,
        Some(profile),
        &mut |_| {},
    )
    .unwrap();
    let bound = result.bound.unwrap().unwrap();
    let plan = result.plan;
    let code = std::str::from_utf8(&bound.bytes).unwrap();
    let lines: Vec<_> = code
        .lines()
        .filter(|l| l.starts_with("G0 X") || l.starts_with("G1 X"))
        .collect();
    assert_eq!(lines.len(), plan.count);
    assert!(!code.contains("G0 X0.000 Y0.000"));
    let mut previous = [-15000, -25000];
    let mut actual = BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        let words: Vec<_> = line.split_ascii_whitespace().collect();
        let end = [decimal(words[1]), decimal(words[2])];
        let motion = plan.motion(index).unwrap();
        assert_eq!(end, motion.end);
        let power = words
            .last()
            .unwrap()
            .strip_prefix('S')
            .unwrap()
            .parse::<u32>()
            .unwrap();
        if power > 0 {
            assert_eq!(power, 64);
            assert_eq!(decimal(words[3]), 900000);
            *actual.entry(edge(previous, end)).or_insert(0usize) += 1;
        }
        previous = end;
    }
    let corners = [
        [-10000, -20000],
        [-5000, -20000],
        [-5000, -23000],
        [-10000, -23000],
    ];
    let mut expected = BTreeMap::new();
    for i in 0..4 {
        expected.insert(edge(corners[i], corners[(i + 1) % 4]), 6usize);
    }
    assert_eq!(actual, expected);
    assert_eq!(previous, [-12500, -18750]);
    assert_eq!(plan.final_position, previous);
    assert!(lines.last().unwrap().ends_with("S0"));
    let snapshot = ExecutionSnapshot::new(plan.id.clone(), bound.bytes.clone()).unwrap();
    let mut cursor = snapshot.program.cursor(&cancel).unwrap();
    let mut wire = Vec::new();
    while let Some(line) = cursor.next_line(&cancel).unwrap() {
        wire.extend(line);
    }
    assert_eq!(wire, *bound.bytes);
}
