use super::*;
use crate::{
    calibration::{CalibrationKind, DitherAlgorithm, Recipe},
    calibration_integrity,
    document::{LayerMode, ProcessingProgram, ProcessingStage, StageRecipe},
    processing::{self, scope::PreparationScope, Plan},
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::atomic::AtomicBool,
};

fn manual_program(recipe: &Recipe, stage_id: u64) -> ProcessingProgram {
    let mode = match recipe.mode {
        ProcessMode::Line => LayerMode::Line,
        ProcessMode::Fill => LayerMode::Fill,
        ProcessMode::Image => LayerMode::Image,
    };
    let mut stage_recipe = StageRecipe::line(recipe.speed_mm_min, recipe.power_percent);
    stage_recipe.mode = mode;
    stage_recipe.image_tone = recipe.image_tone();
    stage_recipe.passes = recipe.passes;
    stage_recipe.sample_interval_mm = recipe.interval_mm;
    stage_recipe.fill.spacing_mm = recipe.interval_mm;
    stage_recipe.fill.angle_degrees = recipe.angle_degrees;
    stage_recipe.fill.overscan_mm = recipe.overscan_mm;
    stage_recipe.fill.bidirectional = recipe.bidirectional;
    stage_recipe.fill.cross_hatch = recipe.cross_hatch;
    ProcessingProgram::single(ProcessingStage {
        id: stage_id,
        name: match mode {
            LayerMode::Fill => "Fill",
            LayerMode::Image => "Image",
            _ => "Line",
        }
        .into(),
        enabled: true,
        recipe: stage_recipe,
    })
    .unwrap()
}

/// Build the historical per-cell publication directly from the saved roles and
/// recipes. This deliberately does not call the compact processing expander.
fn independent_schema3_reference(compact: &Document) -> Document {
    let mut legacy = compact.clone();
    let compact_groups = legacy
        .groups
        .iter()
        .filter_map(|group| {
            let GeneratorSource::Calibration(stored) = group.source.as_ref()?;
            (stored.schema_version == 4).then(|| {
                let manifest = stored
                    .publication
                    .as_ref()
                    .unwrap()
                    .integrity
                    .as_ref()
                    .unwrap();
                (
                    group.id,
                    stored.as_ref().clone(),
                    group.member_ids.clone(),
                    manifest
                        .members
                        .iter()
                        .map(|member| member.role.clone())
                        .collect::<Vec<_>>(),
                )
            })
        })
        .collect::<Vec<_>>();
    assert!(!compact_groups.is_empty());

    let mut generated_by_source: HashMap<u64, Vec<u64>> = HashMap::new();
    for (_, stored, members, roles) in &compact_groups {
        for (&object_id, role) in members.iter().zip(roles) {
            let Some(cell_id) = role.strip_prefix("sample:") else {
                continue;
            };
            let recipe = stored.recipe_for_cell(cell_id).unwrap();
            let object_index = legacy
                .objects
                .iter()
                .position(|object| object.id == object_id)
                .unwrap();
            let source_layer = legacy.objects[object_index].layer_id;
            let color = legacy.objects[object_index].color;
            let layer_id = legacy
                .add_layer_for_job(
                    legacy.active_job,
                    &format!("Legacy calibration {cell_id}"),
                    color,
                    match recipe.mode {
                        ProcessMode::Line => LayerMode::Line,
                        ProcessMode::Fill => LayerMode::Fill,
                        ProcessMode::Image => LayerMode::Image,
                    },
                    recipe.speed_mm_min,
                    recipe.power_percent,
                )
                .unwrap();
            let stage_id = legacy.layer(layer_id).unwrap().program.stages()[0].id;
            legacy
                .layers
                .iter_mut()
                .find(|layer| layer.id == layer_id)
                .unwrap()
                .program = manual_program(&recipe, stage_id);
            legacy.objects[object_index].layer_id = layer_id;
            generated_by_source
                .entry(source_layer)
                .or_default()
                .push(layer_id);
        }
    }

    // Replace each compact Samples layer in-place so processing order remains
    // annotation-first and matches the historical per-cell publication.
    let generated_ids = generated_by_source
        .values()
        .flatten()
        .copied()
        .collect::<BTreeSet<_>>();
    let source_ids = generated_by_source.keys().copied().collect::<BTreeSet<_>>();
    let mut generated = HashMap::new();
    let mut ordinary = Vec::new();
    for layer in std::mem::take(&mut legacy.layers) {
        if generated_ids.contains(&layer.id) {
            generated.insert(layer.id, layer);
        } else {
            ordinary.push(layer);
        }
    }
    let mut ordered = Vec::new();
    for layer in ordinary {
        let source = layer.id;
        if !source_ids.contains(&source) {
            ordered.push(layer);
        }
        if let Some(ids) = generated_by_source.get(&source) {
            for id in ids {
                ordered.push(generated.remove(id).unwrap());
            }
        }
    }
    assert!(generated.is_empty());
    legacy.layers = ordered;
    if let Some(job) = legacy
        .jobs
        .iter_mut()
        .find(|job| job.id == legacy.active_job)
    {
        if let Some(replacement) = generated_by_source
            .get(&job.active_layer)
            .and_then(|ids| ids.first())
        {
            job.active_layer = *replacement;
        }
    }

    for (group_id, _, _, roles) in &compact_groups {
        let group = legacy
            .groups
            .iter_mut()
            .find(|group| group.id == *group_id)
            .unwrap();
        let GeneratorSource::Calibration(stored) = group.source.as_mut().unwrap();
        stored.schema_version = 3;
        stored.publication.as_mut().unwrap().integrity = None;
        let snapshot = legacy
            .groups
            .iter()
            .find(|group| group.id == *group_id)
            .unwrap()
            .clone();
        let manifest =
            calibration_integrity::capture_page(&legacy, &snapshot, roles, &AtomicBool::new(false))
                .unwrap();
        let group = legacy
            .groups
            .iter_mut()
            .find(|group| group.id == *group_id)
            .unwrap();
        let GeneratorSource::Calibration(stored) = group.source.as_mut().unwrap();
        stored.publication.as_mut().unwrap().integrity = Some(manifest);
    }
    legacy.validate().unwrap();
    calibration_integrity::verify_job(&legacy, legacy.active_job, &AtomicBool::new(false)).unwrap();
    legacy
}

fn publish(config: CalibrationConfig, page_size: [f64; 2]) -> Document {
    let proposal =
        calibration::generate(&config, page_size, 8.0, &AtomicBool::new(false), |_, _| {}).unwrap();
    let mut document = Document::default();
    document.set_page_size(page_size).unwrap();
    publish_proposal(&mut document, &proposal, None).unwrap();
    document
}

fn prepared(document: &Document, scope: &PreparationScope) -> Plan {
    processing::prepare_scoped_reported(document, scope, &AtomicBool::new(false), |_| {}).unwrap()
}

fn assert_plan_equivalent(compact: &Document, legacy: &Document, scope: &PreparationScope) {
    let compact_plan = prepared(compact, scope);
    let legacy_plan = prepared(legacy, scope);
    assert_eq!(compact_plan.data, legacy_plan.data);
    assert_eq!(compact_plan.count, legacy_plan.count);
    assert_eq!(compact_plan.boundaries, legacy_plan.boundaries);
    assert_eq!(compact_plan.final_position, legacy_plan.final_position);
    assert_eq!(
        compact_plan.export(&AtomicBool::new(false)).unwrap(),
        legacy_plan.export(&AtomicBool::new(false)).unwrap()
    );
}

#[test]
fn compact_vector_cells_match_independent_schema3_feed_power_pass_and_fill_plans() {
    let cases = [
        CalibrationConfig {
            kind: CalibrationKind::Score,
            horizontal: Sweep::explicit(AxisParameter::Power, vec![17.0, 63.0]).unwrap(),
            vertical: Some(Sweep::explicit(AxisParameter::Speed, vec![411.0, 1_337.0]).unwrap()),
            fixed_recipe: Recipe {
                passes: 3,
                mode: ProcessMode::Line,
                ..Recipe::default()
            },
            headers: false,
            ..CalibrationConfig::default()
        },
        CalibrationConfig {
            kind: CalibrationKind::Passes,
            horizontal: Sweep::explicit(AxisParameter::Passes, vec![1.0, 4.0]).unwrap(),
            vertical: None,
            fixed_recipe: Recipe {
                mode: ProcessMode::Line,
                ..Recipe::default()
            },
            headers: false,
            ..CalibrationConfig::default()
        },
        CalibrationConfig {
            kind: CalibrationKind::FillAngle,
            horizontal: Sweep::explicit(AxisParameter::Angle, vec![0.0, 37.0]).unwrap(),
            vertical: None,
            fixed_recipe: Recipe {
                mode: ProcessMode::Fill,
                cross_hatch: true,
                ..Recipe::default()
            },
            headers: false,
            ..CalibrationConfig::default()
        },
    ];
    for config in cases {
        let compact = publish(config, [220.0, 140.0]);
        let unchanged = compact.clone();
        let legacy = independent_schema3_reference(&compact);
        assert_plan_equivalent(&compact, &legacy, &PreparationScope::ActivePage);
        assert_eq!(compact, unchanged);
    }
}

#[test]
fn compact_image_tone_algorithms_match_independent_schema3_gcode() {
    let config = CalibrationConfig {
        kind: CalibrationKind::Dither,
        horizontal: Sweep::explicit(AxisParameter::Algorithm, vec![0.0, 2.0, 4.0]).unwrap(),
        vertical: None,
        fixed_recipe: Recipe {
            mode: ProcessMode::Image,
            dither: DitherAlgorithm::FloydSteinberg,
            interval_mm: 0.2,
            ..Recipe::default()
        },
        headers: false,
        ..CalibrationConfig::default()
    };
    let compact = publish(config, [180.0, 120.0]);
    let unchanged = compact.clone();
    let legacy = independent_schema3_reference(&compact);
    assert_plan_equivalent(&compact, &legacy, &PreparationScope::ActivePage);
    assert_eq!(compact, unchanged);
}

#[test]
fn multipage_annotations_and_selected_sample_keep_exact_order_and_scope() {
    let config = CalibrationConfig {
        horizontal: Sweep::explicit(AxisParameter::Power, vec![10.0, 40.0, 80.0]).unwrap(),
        vertical: Some(Sweep::explicit(AxisParameter::Speed, vec![300.0, 900.0]).unwrap()),
        headers: true,
        grid_lines: true,
        ..CalibrationConfig::default()
    };
    let mut compact = publish(config, [72.0, 72.0]);
    assert!(
        compact
            .pages
            .iter()
            .filter(|page| page.job_id == compact.active_job)
            .count()
            > 1
    );
    let mut legacy = independent_schema3_reference(&compact);
    let pages = compact
        .pages
        .iter()
        .filter(|page| page.job_id == compact.active_job)
        .map(|page| page.id)
        .collect::<Vec<_>>();
    for page in pages {
        compact.set_active_page(page).unwrap();
        legacy.set_active_page(page).unwrap();
        assert_plan_equivalent(&compact, &legacy, &PreparationScope::ActivePage);
        let sample = compact
            .objects
            .iter()
            .find(|object| object.location.is_page(page) && object.name.starts_with("Sample "))
            .unwrap()
            .id;
        let daily = processing::DailyRequest {
            scope: PreparationScope::Selected {
                roots: BTreeSet::from([sample]),
            },
            placement: None,
        };
        let shown = crate::preview::calculate_daily_with_progress(
            compact.clone(),
            std::sync::Arc::new(AtomicBool::new(false)),
            &daily,
            None,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(shown.legend.len(), 1);
        assert!(shown
            .plan
            .provenance
            .iter()
            .all(|span| span.layer_id == shown.legend[0].layer));
        assert_plan_equivalent(
            &compact,
            &legacy,
            &PreparationScope::Selected {
                roots: BTreeSet::from([sample]),
            },
        );
    }
}

#[test]
fn schema3_roundtrip_schema4_tamper_and_cancel_remain_bounded() {
    let compact = publish(
        CalibrationConfig {
            headers: false,
            ..CalibrationConfig::default()
        },
        [220.0, 140.0],
    );
    let legacy = independent_schema3_reference(&compact);
    let bytes = serde_json::to_vec(&legacy).unwrap();
    let reopened: Document = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reopened, legacy);
    assert_plan_equivalent(&compact, &reopened, &PreparationScope::ActivePage);

    let mut tampered = compact.clone();
    let sample = tampered
        .objects
        .iter_mut()
        .find(|object| object.name.starts_with("Sample "))
        .unwrap();
    sample.origin[0] += 0.01;
    assert!(processing::prepare_reported(&tampered, &AtomicBool::new(false), |_| {}).is_err());

    let cancel = AtomicBool::new(true);
    assert!(processing::prepare_reported(&compact, &cancel, |_| {}).is_err());
    assert_eq!(
        compact,
        publish(
            CalibrationConfig {
                headers: false,
                ..CalibrationConfig::default()
            },
            [220.0, 140.0]
        )
    );
}

#[test]
fn quality870_compact_cells_keep_air_and_legend() {
    use crate::machine::automation::{Air, AirPlan};
    let mut d = publish(
        CalibrationConfig {
            horizontal: Sweep::explicit(AxisParameter::Power, vec![10., 40.]).unwrap(),
            vertical: None,
            headers: false,
            grid_lines: false,
            ..CalibrationConfig::default()
        },
        [220., 140.],
    );
    let layer = d
        .objects
        .iter()
        .find(|o| o.name.starts_with("Sample "))
        .unwrap()
        .layer_id;
    let source = d.layers.iter_mut().find(|l| l.id == layer).unwrap();
    source.air_assist = true;
    source.view_enabled = false;
    let c = AtomicBool::new(false);
    let plan = prepared(&d, &PreparationScope::ActivePage);
    assert!(plan.needs_air());
    assert!(plan.export(&c).is_err());
    let machine = processing::MachineExportProfile {
        air: AirPlan {
            whole_job: false,
            output: Air::M7,
        },
        origin: Default::default(),
        policy: Default::default(),
        s_max: 1000,
        workspace_mm: [400.; 2],
    };
    let bound = plan.export_for_machine(&machine, &c).unwrap();
    assert!(String::from_utf8_lossy(&bound.bytes)
        .lines()
        .any(|l| l == "M7"));
    assert!(plan
        .verification
        .rows
        .iter()
        .any(|r| r.kind == processing::verification::Kind::HiddenOutput && r.layer == layer));
    let mut legacy = independent_schema3_reference(&d);
    for layer in &mut legacy.layers {
        if layer.name.starts_with("Legacy calibration ") {
            layer.air_assist = true;
        }
    }
    let reference = prepared(&legacy, &PreparationScope::ActivePage);
    for whole_job in [false, true] {
        let mut device = machine.clone();
        device.air.whole_job = whole_job;
        assert_eq!(
            plan.export_for_machine(&device, &c).unwrap().bytes,
            reference.export_for_machine(&device, &c).unwrap().bytes
        );
    }
    let preview = crate::preview::calculate(d, std::sync::Arc::new(c)).unwrap();
    assert!(preview.legend.iter().filter(|l| l.air_assist).count() >= 2);
    assert!(plan
        .provenance
        .iter()
        .all(|span| preview.legend.iter().any(|l| l.layer == span.layer_id)));
}
#[test]
fn quality870_legend_covers_all_compact_spans() {
    let d = publish(
        CalibrationConfig {
            headers: true,
            ..CalibrationConfig::default()
        },
        [220., 140.],
    );
    let preview =
        crate::preview::calculate(d, std::sync::Arc::new(AtomicBool::new(false))).unwrap();
    assert!(preview
        .plan
        .provenance
        .iter()
        .all(|span| preview.legend.iter().any(|l| l.layer == span.layer_id)));
}
