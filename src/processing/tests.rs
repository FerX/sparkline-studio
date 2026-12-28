use super::*;
use crate::cut_settings::{BridgeSettings, PerforationSettings};
use crate::document::Op;
use crate::generators::StoredCode;
use crate::image_tools::{Dither, ImageSource, StoredImageEdits, ToneSettings};
use crate::placement::MirrorAxis;
use std::sync::Arc;

fn packed_test_unit(payload: PreparedPayload, route: AtomicRoute, pass: u32) -> PreparedUnit {
    let bucket = ExecutionBucket {
        layer_order: 0,
        global_repeat: 0,
        stage_order: 0,
        sub_layer_order: 0,
        pass,
    };
    PreparedUnit {
        run: AtomicRun {
            stable_id: u64::from(pass),
            source_id: 1,
            group_id: None,
            priority: 0,
            bucket,
            kind: AtomicRunKind::Atomic(AtomicClass::ImageRaster),
            route,
            containment_outline: None,
        },
        payload,
        provenance: UnitProvenance {
            layer_id: 1,
            stage_id: 1,
            stage_name: "Image".into(),
            stage_order: 0,
            global_repeat: 0,
            local_pass: pass,
            sub_layer_order: 0,
        },
    }
}

#[test]
fn packed_raster_ranges_share_storage_and_emit_exact_legacy_capture_bytes() {
    let mut source = Builder::capture([400., 400.]);
    for pass in 1..=3 {
        source
            .append([1000, 1000], 0, 0, 0, (1, pass), false)
            .unwrap();
        source
            .append([3000, 1000], 1, 1000, 200, (2, pass), false)
            .unwrap();
        source
            .append([3000, 2000], 2, 1000, 0, (3, pass), false)
            .unwrap();
        source
            .append([1000, 2000], 1, 1000, 100, (4, pass), false)
            .unwrap();
        source.boundaries.push(source.data.len() / RECORD);
    }
    let boundaries = vec![[0, 4], [4, 8], [8, 12]];
    let cancel = AtomicBool::new(false);
    let actual =
        capture_raster_passes(source.data.clone(), &boundaries, source.page, &cancel).unwrap();
    let reference = split_capture_by_pass(&source).unwrap();
    let mut previous_buffer = None;
    let mut old_output = Builder::new(source.page).unwrap();
    let mut new_output = Builder::new(source.page).unwrap();
    for ((pass, payload, route), (old_pass, old, initial)) in actual.into_iter().zip(reference) {
        assert_eq!(pass, old_pass);
        if let PreparedPayload::Fixed { steps, .. } = &payload {
            if let Some(previous) = previous_buffer.as_ref() {
                assert!(
                    Arc::ptr_eq(previous, &steps.data),
                    "passes must share allocation"
                );
            }
            previous_buffer = Some(Arc::clone(&steps.data));
        } else {
            panic!("fixed range expected");
        }
        let entry = captured_entry(&old, initial).unwrap();
        let (old_payload, old_route) = capture_fixed(old, entry).unwrap();
        assert_eq!(route, old_route);
        packed_test_unit(old_payload, old_route, pass)
            .emit(RunOrientation::Canonical, &mut old_output, &cancel)
            .unwrap();
        packed_test_unit(payload, route, pass)
            .emit(RunOrientation::Canonical, &mut new_output, &cancel)
            .unwrap();
    }
    let before = old_output.finish(&cancel).unwrap();
    let after = new_output.finish(&cancel).unwrap();
    assert_eq!(before.data, after.data);
    assert_eq!(before.id, after.id);
    assert_eq!(before.boundaries, after.boundaries);
    assert_eq!(before.provenance, after.provenance);
    assert_eq!(before.thumbnail, after.thumbnail);
    assert_eq!(before.seconds, after.seconds);
}

#[test]
fn packed_raster_refuses_corrupt_partitions_metadata_and_cancel() {
    let mut source = Builder::capture([400., 400.]);
    source.append([1000, 1000], 0, 0, 0, (1, 1), false).unwrap();
    source
        .append([2000, 1000], 1, 1000, 200, (2, 1), false)
        .unwrap();
    let cancel = AtomicBool::new(false);
    for bounds in [
        vec![],
        vec![[1, 2]],
        vec![[0, 1]],
        vec![[0, 3]],
        vec![[0, 1], [1, 2]],
    ] {
        assert!(capture_raster_passes(source.data.clone(), &bounds, source.page, &cancel).is_err());
    }
    let mut nonfinite = source.data.clone();
    nonfinite[RECORD + 28..RECORD + 36].copy_from_slice(&f64::NAN.to_le_bytes());
    assert!(capture_raster_passes(nonfinite, &[[0, 2]], source.page, &cancel).is_err());
    cancel.store(true, Ordering::Relaxed);
    assert!(
        matches!(capture_raster_passes(source.data.clone(), &[[0,2]], source.page, &cancel), Err(error) if error=="Cancelled")
    );
    cancel.store(false, Ordering::Relaxed);
    let (_, payload, route) = capture_raster_passes(source.data, &[[0, 2]], source.page, &cancel)
        .unwrap()
        .pop()
        .unwrap();
    cancel.store(true, Ordering::Relaxed);
    let mut output = Builder::new(source.page).unwrap();
    assert_eq!(
        packed_test_unit(payload, route, 1)
            .emit(RunOrientation::Canonical, &mut output, &cancel)
            .unwrap_err(),
        "Cancelled"
    );
    assert!(output.data.is_empty());
}

#[test]
fn host164_capture_partitions_preserve_records_and_route() {
    let mut captured = Builder::capture([400., 400.]);
    for pass in 1..=3 {
        captured
            .append([1000, 1000], 0, 0, 0, (1, pass), false)
            .unwrap();
        captured
            .append([2000 + pass as i32, 1000], 1, 1000, 200, (2, pass), false)
            .unwrap();
        captured.boundaries.push(captured.data.len() / RECORD);
    }
    assert!(captured.checkpoints.is_empty());
    assert_eq!(captured.seconds, 0.);
    let parts = split_capture_by_pass(&captured).unwrap();
    assert_eq!(parts.len(), 3);
    for (index, (pass, part, initial)) in parts.into_iter().enumerate() {
        assert_eq!(pass as usize, index + 1);
        let expected =
            Motion::decode(&captured.data[(part.data.len() * index)..][..RECORD]).unwrap();
        let entry = captured_entry(&part, initial).unwrap();
        let (payload, route) = capture_fixed(part, entry).unwrap();
        assert_eq!(entry, expected.end);
        assert_eq!(route.entry, [1000, 1000]);
        assert_eq!(route.exit, [2000 + pass as i32, 1000]);
        let PreparedPayload::Fixed {
            steps, boundaries, ..
        } = payload
        else {
            panic!("fixed payload expected")
        };
        assert_eq!(steps.len(), 1);
        assert_eq!(boundaries, vec![1]);
        assert_eq!(steps.iter().next().unwrap().unwrap().pass, pass);
    }
}

#[test]
fn host164_raster_overlay_matches_sequential_thumbnail_exactly() {
    let mut expected = Builder::new([400., 400.]).unwrap();
    let mut actual = Builder::new([400., 400.]).unwrap();
    let mut overlay = Builder::new([400., 400.]).unwrap();
    overlay.thumb.fill(0);
    expected.line([0, 0], [400000, 400000], 200);
    actual.line([0, 0], [400000, 400000], 200);
    for (origin, power) in [([20., 30.], 300u32), ([25., 35.], 0u32)] {
        let pixels = power.to_le_bytes();
        expected
            .raster_thumb(origin, [10., 10.], 1, 1, &pixels)
            .unwrap();
        overlay
            .raster_thumb(origin, [10., 10.], 1, 1, &pixels)
            .unwrap();
    }
    for (target, raster) in actual
        .thumb
        .chunks_exact_mut(4)
        .zip(overlay.thumb.chunks_exact(4))
    {
        if raster[3] != 0 {
            target.copy_from_slice(raster);
        }
    }
    assert_eq!(actual.thumb, expected.thumb);
}

fn update_layer(
    document: &mut Document,
    index: usize,
    update: impl FnOnce(&mut crate::document::StageRecipe),
) {
    document.layers[index].update_primary_stage(update).unwrap();
}

#[test]
fn resource_ledger_counts_shared_raster_pass_payload_once_247() {
    let req = sparkline_engine::image_plan::ImagePlanRequest {
        origin: [10., 10.],
        size: [2., 2.],
        rotation: 0.,
        workspace: [400., 400.],
        minimum: 0.,
        maximum: 0.5,
        overscan: 0.,
        bidirectional: true,
        feed: 1_000_000,
        power: 1000,
        passes: 3,
    };
    let samples: Vec<u8> = (0..4).flat_map(|_| 0.5f64.to_le_bytes()).collect();
    let cancel = AtomicBool::new(false);
    let (mut data, stats) =
        sparkline_engine::image_plan::image_plan(&req, &samples, 2, 2, &cancel, |_, _| {}).unwrap();
    data.truncate(stats.count * RECORD);
    let capacity = data.capacity();
    let mut units = Vec::new();
    for (pass, payload, route) in
        capture_raster_passes(data, &stats.boundaries, [400., 400.], &cancel).unwrap()
    {
        units.push(PreparedUnit {
            run: AtomicRun {
                stable_id: pass as u64,
                source_id: 1,
                group_id: None,
                priority: 0,
                bucket: ExecutionBucket {
                    layer_order: 0,
                    global_repeat: 0,
                    stage_order: 0,
                    sub_layer_order: 0,
                    pass,
                },
                kind: AtomicRunKind::Atomic(AtomicClass::ImageRaster),
                route,
                containment_outline: None,
            },
            payload,
            provenance: UnitProvenance {
                layer_id: 1,
                stage_id: 1,
                stage_name: String::new(),
                stage_order: 0,
                global_repeat: 0,
                local_pass: pass,
                sub_layer_order: 0,
            },
        });
    }
    let boundary_bytes: usize = units
        .iter()
        .map(|unit| match &unit.payload {
            PreparedPayload::Fixed { boundaries, .. } => {
                boundaries.capacity() * std::mem::size_of::<usize>()
            }
            _ => unreachable!(),
        })
        .sum();
    let mut ledger = PreparedMemory::default();
    let first = ledger.account(&units).unwrap();
    assert_eq!(ledger.retained, capacity + boundary_bytes);
    assert_eq!(ledger.seen.len(), 1);
    assert_eq!(ledger.account(&units).unwrap(), first);
}

#[test]
fn resource_admission_keeps_default_serializer_bytes_and_document_exact_247() {
    let doc = mixed(3);
    let before = doc.clone();
    let cancel = AtomicBool::new(false);
    let plan = prepare(&doc, &cancel, |_, _| {}).unwrap();
    let expected = serialization::serialize(
        &sparkline_engine::serialize::Request {
            count: plan.count,
            pixel_bytes: 0,
            boundaries: plan.boundaries.clone(),
            s_max: 1000,
            final_position: plan.final_position,
        },
        &plan.data,
        &cancel,
        |_, _| {},
    )
    .unwrap();
    let actual = plan
        .export_for_machine(
            &MachineExportProfile {
                air: Default::default(),
                origin: crate::machine::OriginCorner::LowerLeft,
                policy: CoordinatePolicy::DeclaredBounds,
                s_max: 1000,
                workspace_mm: plan.page,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(*actual.bytes, expected);
    assert_eq!(doc, before);
}

fn mixed(p: u32) -> Document {
    let mut d = Document::default();
    d.add("Rect", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let l = d
        .add_layer("Image", [180, 20, 20], LayerMode::Image, 1200., 40.)
        .unwrap();
    update_layer(&mut d, 0, |stage| stage.passes = p);
    update_layer(&mut d, 1, |stage| {
        stage.passes = p;
        stage.sample_interval_mm = 1.;
    });
    let i = d.add(
        "Image",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba: Arc::new(vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ]),
        },
        [50., 10.],
        [2., 2.],
    );
    d.assign_layer(&[i], l).unwrap();
    d
}

fn line_square() -> Document {
    let mut document = Document::default();
    document.objects.clear();
    document.add(
        "Cut square",
        Geometry::Rectangle,
        [10.0, 10.0],
        [20.0, 20.0],
    );
    update_layer(&mut document, 0, |stage| {
        stage.speed_mm_min = 600.0;
        stage.power_percent = 50.0;
    });
    document
}

fn assert_same_plan(actual: &Plan, expected: &Plan) {
    assert_eq!(actual.id, expected.id);
    assert_eq!(actual.data, expected.data);
    assert_eq!(actual.count, expected.count);
    assert_eq!(actual.seconds.to_bits(), expected.seconds.to_bits());
    assert_eq!(
        actual.powered_length_mm.to_bits(),
        expected.powered_length_mm.to_bits()
    );
    assert_eq!(
        actual.travel_length_mm.to_bits(),
        expected.travel_length_mm.to_bits()
    );
    assert_eq!(actual.boundaries, expected.boundaries);
    assert_eq!(actual.provenance, expected.provenance);
    assert_eq!(actual.final_position, expected.final_position);
    assert_eq!(
        actual.page.map(f64::to_bits),
        expected.page.map(f64::to_bits)
    );
    assert_eq!(actual.thumbnail, expected.thumbnail);
    assert_eq!(actual.thumbnail_size, expected.thumbnail_size);
    assert_eq!(actual.checkpoints, expected.checkpoints);
}

#[test]
fn reported_preparation_preserves_plan_and_legacy_artwork_progress() {
    let document = mixed(1);
    let mut legacy_progress = Vec::new();
    let legacy = prepare(&document, &AtomicBool::new(false), |completed, total| {
        legacy_progress.push((completed, total));
    })
    .unwrap();
    let mut reported_progress = Vec::new();
    let reported = prepare_reported(&document, &AtomicBool::new(false), |event| {
        reported_progress.push(event);
    })
    .unwrap();

    assert_same_plan(&reported, &legacy);
    let reported_artwork = reported_progress
        .iter()
        .filter_map(|event| match event {
            PreparationProgress::Artwork { completed, total } => Some((*completed, *total)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reported_artwork, legacy_progress);
}

#[test]
fn reported_preparation_exposes_real_rows_and_indeterminate_tail_phases() {
    let mut events = Vec::new();
    prepare_reported(&mixed(1), &AtomicBool::new(false), |event| {
        events.push(event);
    })
    .unwrap();

    let optimizing = events
        .iter()
        .position(|event| matches!(event, PreparationProgress::Optimizing))
        .unwrap();
    let finalizing = events
        .iter()
        .position(|event| matches!(event, PreparationProgress::Finalizing))
        .unwrap();
    assert!(optimizing < finalizing);
    assert!(events[..optimizing]
        .iter()
        .any(|event| matches!(event, PreparationProgress::RasterRows { .. })));
    assert!(events[..optimizing]
        .iter()
        .any(|event| matches!(event, PreparationProgress::ImagePlanRows { .. })));
    let resource_scan = events
        .iter()
        .position(|event| matches!(event, PreparationProgress::ImageResourceRows { .. }))
        .unwrap();
    let image_plan = events
        .iter()
        .position(|event| matches!(event, PreparationProgress::ImagePlanRows { .. }))
        .unwrap();
    assert!(resource_scan < image_plan && image_plan < optimizing);
    for event in &events[..optimizing] {
        match event {
            PreparationProgress::Artwork { completed, total }
            | PreparationProgress::RasterRows { completed, total }
            | PreparationProgress::ImagePlanRows { completed, total }
            | PreparationProgress::ImageResourceRows { completed, total } => {
                assert!(*total > 0);
                assert!(*completed <= *total);
            }
            PreparationProgress::Optimizing | PreparationProgress::Finalizing => {}
        }
    }
}

#[test]
fn cancellation_in_resource_scan_skips_kernel_plan_and_preserves_document_248() {
    let document = mixed(1);
    let before = document.clone();
    let cancel = AtomicBool::new(false);
    let mut events = Vec::new();
    let result = prepare_reported(&document, &cancel, |event| {
        if matches!(event, PreparationProgress::ImageResourceRows { .. }) {
            cancel.store(true, Ordering::Release);
        }
        events.push(event);
    });
    assert_eq!(result.unwrap_err(), "Cancelled");
    assert!(!events.iter().any(|event| matches!(
        event,
        PreparationProgress::ImagePlanRows { .. } | PreparationProgress::Finalizing
    )));
    assert_eq!(document, before);
}

#[test]
fn reported_preparation_remains_cancellable_without_false_finalization() {
    let document = line_square();
    let cancel = AtomicBool::new(false);
    let mut events = Vec::new();
    let error = prepare_reported(&document, &cancel, |event| {
        events.push(event);
        if matches!(event, PreparationProgress::Artwork { .. }) {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap_err();

    assert_eq!(error, "Path optimization cancelled");
    assert!(events
        .iter()
        .any(|event| matches!(event, PreparationProgress::Artwork { .. })));
    assert!(events
        .iter()
        .any(|event| matches!(event, PreparationProgress::Optimizing)));
    assert!(!events
        .iter()
        .any(|event| matches!(event, PreparationProgress::Finalizing)));
}

#[test]
fn enabled_tool_layers_never_contribute_paths_or_out_of_page_errors() {
    let base = line_square();
    let expected = prepare(&base, &AtomicBool::new(false), |_, _| {}).unwrap();
    for key in [
        crate::palette::PaletteKey::Tool1,
        crate::palette::PaletteKey::Tool2,
    ] {
        let mut document = base.clone();
        let layer = document.resolve_palette_layer(key).unwrap();
        document
            .layers
            .iter_mut()
            .find(|candidate| candidate.id == layer)
            .unwrap()
            .enabled = true;
        let id = document.add(
            "Outside reference",
            Geometry::Rectangle,
            [-100., -100.],
            [500., 500.],
        );
        document.assign_layer(&[id], layer).unwrap();
        let actual = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert_eq!(actual.count, expected.count);
        assert_eq!(
            actual.export(&AtomicBool::new(false)).unwrap(),
            expected.export(&AtomicBool::new(false)).unwrap()
        );
    }
}

#[test]
fn ordered_stages_and_global_repeats_have_complete_provenance() {
    let mut document = line_square();
    let layer_id = document.layers[0].id;
    update_layer(&mut document, 0, |stage| stage.passes = 2);
    let mut outline = crate::document::StageRecipe::line(900.0, 25.0);
    outline.passes = 1;
    document
        .add_processing_stage(layer_id, 1, "Second pass", outline)
        .unwrap();
    let program = document.layers[0].program.with_global_passes(2).unwrap();
    document.replace_layer_program(layer_id, program).unwrap();

    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let order = plan
        .provenance
        .iter()
        .map(|span| {
            (
                span.global_repeat,
                span.stage_order,
                span.local_pass,
                span.stage_name.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        vec![
            (0, 0, 1, "Line"),
            (0, 0, 2, "Line"),
            (0, 1, 1, "Second pass"),
            (1, 0, 1, "Line"),
            (1, 0, 2, "Line"),
            (1, 1, 1, "Second pass"),
        ]
    );
    assert_eq!(plan.provenance[0].start_motion, 0);
    assert_eq!(plan.provenance.last().unwrap().end_motion, plan.count);
    assert!(plan
        .provenance
        .windows(2)
        .all(|pair| pair[0].end_motion == pair[1].start_motion));
    plan.validate().unwrap();
}

#[test]
fn disabled_cut_settings_retain_exact_line_plan_bytes() {
    let document = line_square();
    let first = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let mut explicit = document.clone();
    update_layer(&mut explicit, 0, |stage| stage.cut = CutSettings::default());
    let second = prepare(&explicit, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(first.data, second.data);
    assert_eq!(
        first.export(&AtomicBool::new(false)).unwrap(),
        second.export(&AtomicBool::new(false)).unwrap()
    );
}

#[test]
fn line_finalization_deduplicates_quantized_vertices_but_rejects_collapsed_contours() {
    let mut retained = Document::default();
    retained.objects.clear();
    retained.add(
        "Retained line",
        Geometry::Path {
            ops: vec![Op::M([0.0, 0.0]), Op::L([0.0004, 0.0]), Op::L([1.0, 0.0])],
        },
        [10.0, 10.0],
        [1.0, 1.0],
    );
    let plan = prepare(&retained, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(plan.powered_length_mm > 0.999 && plan.powered_length_mm < 1.001);

    let mut collapsed = retained.clone();
    collapsed.objects[0].geometry = Geometry::Path {
        ops: vec![Op::M([0.0, 0.0]), Op::L([0.0004, 0.0])],
    };
    let error = prepare(&collapsed, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(error.contains("Line contour does not survive"), "{error}");
}

#[test]
fn perforation_and_bridges_are_retained_in_the_complete_export_plan() {
    let mut perforated = line_square();
    update_layer(&mut perforated, 0, |stage| {
        stage.passes = 2;
        stage.cut.perforation = PerforationSettings {
            enabled: true,
            cut_mm: 6.0,
            skip_mm: 2.0,
        };
    });
    let source = perforated.clone();
    let plan = prepare(&perforated, &AtomicBool::new(false), |_, _| {}).unwrap();
    plan.validate().unwrap();
    assert_eq!(perforated, source);
    assert!((0..plan.count)
        .filter_map(|index| plan.motion(index).ok())
        .any(|motion| motion.kind == 0 && motion.segment > 0));
    assert!(
        String::from_utf8(plan.export(&AtomicBool::new(false)).unwrap())
            .unwrap()
            .contains("S0")
    );

    let mut bridged = line_square();
    update_layer(&mut bridged, 0, |stage| {
        stage.cut.bridges = BridgeSettings {
            mode: BridgeMode::Automatic {
                count: 2,
                skip_inner: false,
            },
            width_mm: 2.0,
            power_percent: 25.0,
        };
    });
    let plan = prepare(&bridged, &AtomicBool::new(false), |_, _| {}).unwrap();
    let powers: Vec<_> = (0..plan.count)
        .filter_map(|index| plan.motion(index).ok())
        .filter(|motion| motion.kind == 1)
        .map(|motion| motion.power)
        .collect();
    assert!(powers.contains(&500));
    assert!(powers.contains(&125));
}

#[test]
fn manual_bridges_follow_canonical_anchor_and_stale_anchor_rejects_atomically() {
    let mut document = line_square();
    update_layer(&mut document, 0, |stage| {
        stage.cut.bridges = BridgeSettings {
            mode: BridgeMode::Manual,
            width_mm: 2.0,
            power_percent: 0.0,
        };
    });
    document.objects[0].manual_bridge_anchors = vec![[15.0, 10.0]];
    let before = document.clone();
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(document, before);
    assert!((0..plan.count)
        .filter_map(|index| plan.motion(index).ok())
        .any(|motion| motion.kind == 2 && motion.power == 0));

    document.objects[0].manual_bridge_anchors = vec![[50.0, 50.0]];
    let stale = document.clone();
    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(error.contains("exactly one finalized contour"), "{error}");
    assert_eq!(document, stale);
}

#[test]
fn coincident_manual_anchors_remain_owned_by_their_source_objects() {
    let mut document = line_square();
    document.add(
        "Coincident cut square",
        Geometry::Rectangle,
        [10.0, 10.0],
        [20.0, 20.0],
    );
    update_layer(&mut document, 0, |stage| {
        stage.cut.bridges = BridgeSettings {
            mode: BridgeMode::Manual,
            width_mm: 2.0,
            power_percent: 0.0,
        };
    });
    for object in &mut document.objects {
        object.manual_bridge_anchors = vec![[15.0, 10.0]];
    }

    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let off_spans = (0..plan.count)
        .filter_map(|index| plan.motion(index).ok())
        .filter(|motion| motion.kind == 2)
        .count();
    assert!(off_spans >= 2, "each source object must retain its bridge");
}

#[test]
fn positive_kerf_expands_without_mutating_source_and_open_kerf_fails() {
    let mut document = line_square();
    update_layer(&mut document, 0, |stage| stage.cut.kerf_offset_mm = 1.0);
    let before = document.clone();
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(document, before);
    let powered: Vec<_> = (0..plan.count)
        .filter_map(|index| plan.motion(index).ok())
        .filter(|motion| motion.kind == 1)
        .collect();
    assert!(powered.iter().any(|motion| motion.end[0] == 9_000));
    assert!(powered.iter().any(|motion| motion.end[0] == 31_000));

    let mut open = Document::default();
    open.objects.clear();
    open.add(
        "Open",
        Geometry::Path {
            ops: vec![
                crate::document::Op::M([10.0, 10.0]),
                crate::document::Op::L([20.0, 10.0]),
            ],
        },
        [0.0, 0.0],
        [1.0, 1.0],
    );
    update_layer(&mut open, 0, |stage| stage.cut.kerf_offset_mm = 1.0);
    let error = prepare(&open, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(error.contains("Kerf compensation failed"), "{error}");
}

#[test]
fn prepared_kerf_is_identical_for_both_contour_directions() {
    let mut original = line_square();
    let mut reversed = original.clone();
    let path = reversed.objects[0].path().reverse_subpaths();
    crate::commands::replace_path(&mut reversed.objects[0], path).unwrap();

    for (distance, minimum, maximum) in [(1.0, 9_000, 31_000), (-1.0, 11_000, 29_000)] {
        update_layer(&mut original, 0, |stage| {
            stage.cut.kerf_offset_mm = distance
        });
        update_layer(&mut reversed, 0, |stage| {
            stage.cut.kerf_offset_mm = distance
        });
        let before = reversed.clone();
        let expected = prepare(&original, &AtomicBool::new(false), |_, _| {}).unwrap();
        let result = prepare(&reversed, &AtomicBool::new(false), |_, _| {}).unwrap();

        assert_eq!(result.count, expected.count);
        let mut powered_x = Vec::new();
        for index in 0..result.count {
            let motion = result.motion(index).unwrap();
            assert_eq!(motion, expected.motion(index).unwrap());
            if motion.kind == 1 {
                powered_x.push(motion.end[0]);
            }
        }
        assert_eq!(powered_x.iter().min(), Some(&minimum));
        assert_eq!(powered_x.iter().max(), Some(&maximum));
        assert_eq!(reversed, before);
    }
}

#[test]
fn kerf_still_refuses_source_material_holes() {
    use kurbo::Shape;

    let mut document = line_square();
    let mut compound = document.objects[0].path();
    let inner = kurbo::Rect::new(16., 16., 24., 24.)
        .to_path(0.001)
        .reverse_subpaths();
    compound.extend(inner.elements().iter().copied());
    crate::commands::replace_path(&mut document.objects[0], compound).unwrap();
    update_layer(&mut document, 0, |stage| stage.cut.kerf_offset_mm = 1.);
    let before = document.clone();

    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(
        error.contains("Usable holes currently require plain Line cuts"),
        "{error}"
    );
    assert_eq!(document, before);
}

#[test]
fn artwork_with_holes_cuts_repeated_and_touching_but_marked_cutouts_stay_strict() {
    use kurbo::Shape;

    let mut document = line_square();
    // A hole, plus a third contour crossing the outline as script letters do.
    let mut compound = document.objects[0].path();
    for (rect, reverse) in [
        (kurbo::Rect::new(16., 16., 24., 24.), true),
        (kurbo::Rect::new(26., 12., 36., 18.), false),
    ] {
        let path = rect.to_path(0.001);
        let path = if reverse {
            path.reverse_subpaths()
        } else {
            path
        };
        compound.extend(path.elements().iter().copied());
    }
    crate::commands::replace_path(&mut document.objects[0], compound).unwrap();
    update_layer(&mut document, 0, |stage| stage.passes = 2);
    let before = document.clone();
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(plan.contour_contact);
    assert_eq!(document, before);

    document.objects[0].nesting_role = crate::document::ArtworkNestingRole::CutoutPart;
    assert!(prepare(&document, &AtomicBool::new(false), |_, _| {}).is_err());

    let plain = prepare(&line_square(), &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(!plain.contour_contact);
}

#[test]
fn kerf_refuses_a_new_hole_instead_of_joining_distinct_boundaries() {
    let mut document = line_square();
    let mut outline = BezPath::new();
    outline.move_to((10., 10.));
    for point in [
        (30., 10.),
        (30., 19.),
        (28., 19.),
        (28., 12.),
        (12., 12.),
        (12., 28.),
        (28., 28.),
        (28., 21.),
        (30., 21.),
        (30., 30.),
        (10., 30.),
    ] {
        outline.line_to(point);
    }
    outline.close_path();
    let result = geometry_services::offset_closed(
        std::slice::from_ref(&outline),
        1.5,
        LineJoin::Miter,
        PlanarOptions {
            flatten_tolerance_mm: 0.005,
            grid_mm: 0.001,
        },
    )
    .unwrap();
    assert_eq!(result.paths.len(), 1);
    assert_eq!(split_subpaths(&result.paths[0]).unwrap().len(), 2);

    crate::commands::replace_path(&mut document.objects[0], outline).unwrap();
    update_layer(&mut document, 0, |stage| stage.cut.kerf_offset_mm = 1.5);
    let before = document.clone();
    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(
        error.contains("Kerf compensation split or collapsed a contour"),
        "{error}"
    );
    assert_eq!(document, before);
}

fn diagonal_modules(as_code: bool) -> Document {
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| {
        stage.mode = LayerMode::Fill;
        stage.fill.spacing_mm = 0.5;
    });
    let id = document.add(
        "Diagonal modules",
        Geometry::Path {
            ops: vec![
                Op::M([0.0, 0.0]),
                Op::L([0.5, 0.0]),
                Op::L([0.5, 0.5]),
                Op::L([0.0, 0.5]),
                Op::Z,
                Op::M([0.5, 0.5]),
                Op::L([1.0, 0.5]),
                Op::L([1.0, 1.0]),
                Op::L([0.5, 1.0]),
                Op::Z,
            ],
        },
        [10.0, 10.0],
        [2.0, 2.0],
    );
    if as_code {
        document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap()
            .content_source = Some(ContentSource::Code(Box::new(StoredCode::qr("x"))));
    }
    document
}

#[test]
fn subpaths_touching_at_a_corner_prepare_for_codes_and_ordinary_artwork_749() {
    for as_code in [true, false] {
        let document = diagonal_modules(as_code);
        let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
        plan.validate().unwrap();
        assert_export_matches_plan(&plan);
    }
}

fn touching_and_overlapping_subpaths(
    rule: crate::fill::FillRule,
    order: crate::fill::FillOrder,
) -> Document {
    use crate::fill::contact_fixtures::*;
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| {
        stage.mode = LayerMode::Fill;
        stage.fill.spacing_mm = 0.25;
        stage.fill.rule = rule;
        stage.fill.order = order;
    });
    document.add("Fiore", petals(), PETALS_ORIGIN, PETALS_SIZE);
    document.add("Rosa dei venti", stars(), STARS_ORIGIN, STARS_SIZE);
    document
}

fn powered_length(plan: &Plan) -> f64 {
    let mut position = [0, 0];
    let mut length = 0.0;
    for index in 0..plan.count {
        let motion = plan.motion(index).unwrap();
        if motion.kind == 1 {
            length += dist(position, motion.end);
        }
        position = motion.end;
    }
    length
}

#[test]
fn filled_subpaths_in_contact_prepare_one_plan_for_preview_and_export_749() {
    use crate::fill::{FillOrder, FillRule};
    let mut lengths = Vec::new();
    for rule in [FillRule::EvenOdd, FillRule::NonZero] {
        for order in [FillOrder::Together, FillOrder::Individual] {
            let document = touching_and_overlapping_subpaths(rule, order);
            let before = document.clone();
            let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
            plan.validate().unwrap();
            assert_eq!(document, before);
            assert_export_matches_plan(&plan);
            lengths.push(powered_length(&plan));
        }
    }
    // The order changes the route, never the burned region.
    assert!((lengths[0] - lengths[1]).abs() < 1.0, "{lengths:?}");
    assert!((lengths[2] - lengths[3]).abs() < 1.0, "{lengths:?}");
    // Non-zero also burns the common part of the two stars.
    assert!(lengths[2] > lengths[0] * 1.05, "{lengths:?}");

    // Each object alone prepares too, as in the reproduction.
    for keep in ["Fiore", "Rosa dei venti"] {
        let mut document =
            touching_and_overlapping_subpaths(FillRule::EvenOdd, FillOrder::Together);
        document.objects.retain(|object| object.name == keep);
        prepare(&document, &AtomicBool::new(false), |_, _| {})
            .unwrap()
            .validate()
            .unwrap();
    }
}

#[test]
fn distinct_fill_objects_in_contact_are_refused_by_name_749() {
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| {
        stage.mode = LayerMode::Fill;
        stage.fill.spacing_mm = 1.0;
    });
    document.add("Far", Geometry::Rectangle, [100.0, 100.0], [5.0, 5.0]);
    document.add(
        "Plate \"A\"",
        Geometry::Rectangle,
        [10.0, 10.0],
        [20.0, 20.0],
    );
    document.add(
        "Badge: and more",
        Geometry::Ellipse,
        [25.0, 25.0],
        [20.0, 20.0],
    );
    let before = document.clone();
    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert_eq!(document, before);
    let layer = document.layers[0].name.clone();
    let stage = document.layers[0].program.stages()[0].name.clone();
    assert_eq!(
            error,
            format!(
                "{layer} / {stage}: {FILL_OBJECTS_IN_CONTACT}\"Plate \\\"A\\\"\" and \"Badge: and more\""
            )
        );
    assert_eq!(
        fill_contact(&error),
        Some(FillContact::Between(
            "Plate \"A\"".into(),
            "Badge: and more".into()
        ))
    );
    assert_eq!(
        failure_scope(&document, &error),
        Some(FailureScope::Stage { layer, stage })
    );

    // A hole or an island fully inside another object is still admitted.
    document.objects[2].origin = [15.0, 15.0];
    document.objects[2].size = [10.0, 10.0];
    prepare(&document, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .validate()
        .unwrap();
}

#[test]
fn contour_fill_refuses_subpaths_in_contact_by_object_name_749() {
    let mut document = touching_and_overlapping_subpaths(
        crate::fill::FillRule::EvenOdd,
        crate::fill::FillOrder::Together,
    );
    update_layer(&mut document, 0, |stage| {
        stage.fill.method = FillMethod::Offset;
        stage.fill.spacing_mm = 1.0;
    });
    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(error.contains(CONTOUR_FILL_OBJECT_IN_CONTACT), "{error}");
    assert_eq!(
        fill_contact(&error),
        Some(FillContact::Within("Fiore".into()))
    );
}

#[test]
fn failure_scope_reads_only_names_the_document_really_has_749() {
    let mut document = Document::default();
    let layer = document.layers[0].name.clone();
    let stage = document.layers[0].program.stages()[0].name.clone();
    document.add("Logo", Geometry::Rectangle, [10.0, 10.0], [5.0, 5.0]);
    document.add(
        "Logo: mirrored",
        Geometry::Rectangle,
        [30.0, 10.0],
        [5.0, 5.0],
    );
    assert_eq!(
        failure_scope(&document, &format!("{layer} / {stage}: Invalid contour")),
        Some(FailureScope::Stage {
            layer: layer.clone(),
            stage
        })
    );
    assert_eq!(
        failure_scope(&document, "Logo: Fill requires closed vector artwork"),
        Some(FailureScope::Object("Logo".into()))
    );
    assert_eq!(
        failure_scope(
            &document,
            "Logo: mirrored: Fill requires closed vector artwork"
        ),
        Some(FailureScope::Object("Logo: mirrored".into()))
    );
    for unrelated in [
        "Cancelled",
        "Logotype: no such object",
        "Unknown layer / Unknown stage: Invalid contour",
        &format!("{layer} / Unknown stage: Invalid contour"),
    ] {
        assert_eq!(failure_scope(&document, unrelated), None, "{unrelated}");
    }
    assert_eq!(fill_contact("Layer / Stage: Invalid contour"), None);
    assert_eq!(
        fill_contact(&format!("{FILL_OBJECTS_IN_CONTACT}\"only one\"")),
        None
    );
}

#[test]
fn semantic_code_quiet_footprint_must_remain_on_the_page() {
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| stage.mode = LayerMode::Fill);
    let id = document.add(
        "Code with reserved quiet zone",
        Geometry::Path {
            ops: vec![
                Op::M([0.25, 0.25]),
                Op::L([0.75, 0.25]),
                Op::L([0.75, 0.75]),
                Op::L([0.25, 0.75]),
                Op::Z,
            ],
        },
        [-0.2, 10.0],
        [2.0, 2.0],
    );
    let object = document
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .unwrap();
    assert!(object.bounds().x0 > 0.0);
    object.content_source = Some(ContentSource::Code(Box::new(StoredCode::qr("x"))));

    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(error.contains("exceeds the page"), "{error}");
}

#[test]
fn workspace_page_arrangement_does_not_change_page_local_code_plan() {
    let original = diagonal_modules(true);
    let mut rearranged = original.clone();
    rearranged.pages[0].origin = [725.0, 410.0];
    let first = prepare(&original, &AtomicBool::new(false), |_, _| {}).unwrap();
    let second = prepare(&rearranged, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(first.data, second.data);
    assert_eq!(first.final_position, second.final_position);
}

fn with_tone(mut document: Document, tone: ToneSettings) -> (Document, Arc<Vec<u8>>) {
    let object = document
        .objects
        .iter_mut()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap();
    let (width, height, rgba) = match &object.geometry {
        Geometry::Image {
            width,
            height,
            rgba,
        } => (*width, *height, rgba.clone()),
        _ => unreachable!(),
    };
    let mut edits =
        StoredImageEdits::new(ImageSource::new(width, height, rgba.clone(), object.size).unwrap());
    edits.tone = tone;
    object.content_source = Some(ContentSource::Image(Box::new(edits)));
    (document, rgba)
}
#[test]
fn mixed_export_no_mutation() {
    let d = mixed(1);
    let before = d.clone();
    let p = prepare(&d, &AtomicBool::new(false), |_, _| {}).unwrap();
    p.validate().unwrap();
    assert!(
        String::from_utf8(p.export(&AtomicBool::new(false)).unwrap())
            .unwrap()
            .contains("G1")
    );
    assert_eq!(d, before);
    assert_eq!(p.boundaries.len(), 2);
    assert!(p.thumbnail.chunks_exact(4).any(|x| x[0] < 255))
}

#[test]
fn affine_image_plan_preserves_source_bytes_and_is_deterministic() {
    let mut document = mixed(1);
    let object = document
        .objects
        .iter_mut()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap();
    let original = match &object.geometry {
        Geometry::Image { rgba, .. } => rgba.clone(),
        _ => unreachable!(),
    };
    let center = object.bounds().center();
    object.placement = object
        .placement
        .rotate_about_world(std::f64::consts::FRAC_PI_2, center)
        .unwrap()
        .mirror_about_world(MirrorAxis::Vertical, center)
        .unwrap();
    let first = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let second = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(first.data, second.data);
    first.validate().unwrap();
    let retained = match &document
        .objects
        .iter()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap()
        .geometry
    {
        Geometry::Image { rgba, .. } => rgba,
        _ => unreachable!(),
    };
    assert!(Arc::ptr_eq(&original, retained));
}

#[test]
fn affine_raster_interpolation_is_alpha_safe_and_cancellable() {
    let mut document = mixed(1);
    let object = document
        .objects
        .iter_mut()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap();
    object.placement = object
        .placement
        .rotate_about_world(0.2, object.bounds().center())
        .unwrap();
    let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    else {
        unreachable!()
    };
    let sampled = affine_raster(
        object,
        *width as usize,
        *height as usize,
        rgba,
        8,
        8,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(sampled.len(), 8 * 8 * 4);
    assert!(sampled.chunks_exact(4).any(|pixel| pixel[3] == 0));
    assert_eq!(
        affine_raster(
            object,
            *width as usize,
            *height as usize,
            rgba,
            8,
            8,
            &AtomicBool::new(true),
        )
        .unwrap_err(),
        "Cancelled"
    );
}

#[test]
fn affine_raster_refuses_overflow_budget_and_pre_cancel_before_materialization_292() {
    let document = mixed(1);
    let object = document
        .objects
        .iter()
        .find(|o| matches!(o.geometry, Geometry::Image { .. }))
        .unwrap();
    let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    else {
        unreachable!()
    };
    let run = |w, h, cancel| {
        affine_raster(
            object,
            *width as usize,
            *height as usize,
            rgba,
            w,
            h,
            &AtomicBool::new(cancel),
        )
    };
    assert_eq!(
        run(usize::MAX, 2, false).unwrap_err(),
        "Image sampling overflow"
    );
    assert_eq!(
        run(resources::LIMIT, 1, false).unwrap_err(),
        resources::EXCEEDED
    );
    assert_eq!(run(usize::MAX, 2, true).unwrap_err(), "Cancelled");
}

#[test]
fn stage_image_tone_matches_source_tone_plan_without_changing_artwork() {
    for dither in [
        Dither::None,
        Dither::Threshold,
        Dither::Ordered4x4,
        Dither::FloydSteinberg,
        Dither::Atkinson,
        Dither::Stucki,
    ] {
        let tone = ToneSettings {
            brightness: 0.123456789,
            contrast: 0.2,
            gamma: 1.23456789,
            threshold: 0.4123456789,
            dither,
            ..ToneSettings::default()
        };
        let (expected, _) = with_tone(mixed(1), tone);
        let (mut overridden, pixels) = with_tone(mixed(1), ToneSettings::default());
        let objects = overridden.objects.clone();
        let layer = overridden
            .layers
            .iter_mut()
            .find(|l| l.mode == LayerMode::Image)
            .unwrap();
        layer
            .update_primary_stage(|s| s.image_tone = Some(tone))
            .unwrap();
        let expected_plan = prepare(&expected, &AtomicBool::new(false), |_, _| {}).unwrap();
        let plan = prepare(&overridden, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert_eq!(plan.data, expected_plan.data, "{dither:?}");
        assert_eq!(plan.seconds, expected_plan.seconds);
        assert_eq!(overridden.objects, objects);
        let object = overridden
            .objects
            .iter()
            .find(|o| matches!(o.geometry, Geometry::Image { .. }))
            .unwrap();
        if let Geometry::Image { rgba, .. } = &object.geometry {
            assert!(Arc::ptr_eq(&pixels, rgba));
        }
        let before = plan.id;
        overridden
            .layers
            .iter_mut()
            .find(|l| l.mode == LayerMode::Image)
            .unwrap()
            .update_primary_stage(|s| s.image_tone.as_mut().unwrap().invert = true)
            .unwrap();
        assert_ne!(
            prepare(&overridden, &AtomicBool::new(false), |_, _| {})
                .unwrap()
                .id,
            before
        );
    }
}

#[test]
fn stored_tone_maps_once_to_the_canonical_raster_request() {
    let mut tone = ToneSettings {
        invert: true,
        brightness: 0.2,
        contrast: -0.3,
        gamma: 2.0,
        threshold: 0.37,
        dither: Dither::Ordered4x4,
    };
    let (document, original) = with_tone(mixed(1), tone);
    let object = document
        .objects
        .iter()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap();
    let request = raster_request(object, None, 2, 2, 20, 20);
    assert_eq!(request.mode, "ordered");
    assert_eq!(request.threshold, 0.37);
    assert_eq!(request.brightness, 0.2);
    assert_eq!(request.contrast, -0.3);
    assert_eq!(request.gamma, 2.0);
    assert!(request.negative);

    let inverted = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    tone.invert = false;
    let (plain_document, _) = with_tone(mixed(1), tone);
    let plain = prepare(&plain_document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_ne!(inverted.id, plain.id);
    let retained = match &document
        .objects
        .iter()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap()
        .geometry
    {
        Geometry::Image { rgba, .. } => rgba,
        _ => unreachable!(),
    };
    assert!(Arc::ptr_eq(&original, retained));
}

#[test]
fn threshold_and_ordered_modes_reach_core_without_host_preprocessing() {
    for (dither, expected) in [
        (Dither::Threshold, "threshold"),
        (Dither::Ordered4x4, "ordered"),
    ] {
        let tone = ToneSettings {
            dither,
            threshold: 0.42,
            ..ToneSettings::default()
        };
        let (document, _) = with_tone(mixed(1), tone);
        let object = document
            .objects
            .iter()
            .find(|object| matches!(object.geometry, Geometry::Image { .. }))
            .unwrap();
        let request = raster_request(object, None, 2, 2, 2, 2);
        assert_eq!(request.mode, expected);
        assert_eq!(request.threshold, 0.42);
        let expected_samples = sparkline_engine::raster(
            &request,
            match &object.geometry {
                Geometry::Image { rgba, .. } => rgba,
                _ => unreachable!(),
            },
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(expected_samples.len(), 2 * 2 * 8);
    }
}

#[test]
fn all_white_threshold_image_is_not_accepted_as_an_executable_plan() {
    let mut document = Document::default();
    let image_layer = document
        .add_layer("Image", [20, 20, 20], LayerMode::Image, 1200.0, 30.0)
        .unwrap();
    update_layer(&mut document, 1, |stage| stage.sample_interval_mm = 1.0);
    let rgba = Arc::new([255, 255, 255, 255].repeat(4));
    let image = document.add(
        "White",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba: rgba.clone(),
        },
        [1.0, 1.0],
        [2.0, 2.0],
    );
    document.assign_layer(&[image], image_layer).unwrap();
    let tone = ToneSettings {
        dither: Dither::Threshold,
        ..ToneSettings::default()
    };
    let (document, _) = with_tone(document, tone);
    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(
        error.contains("powered") || error.contains("empty") || error.contains("boundary"),
        "unexpected error: {error}"
    );
}

fn scaled_decimal(value: &str) -> i32 {
    let (whole, fraction) = value.split_once('.').unwrap();
    whole.parse::<i32>().unwrap() * 1000 + fraction.parse::<i32>().unwrap()
}

fn assert_export_matches_plan(plan: &Plan) {
    let text = String::from_utf8(plan.export(&AtomicBool::new(false)).unwrap()).unwrap();
    let mut lines: Vec<_> = text
        .lines()
        .filter(|line| line.starts_with("G0 X") || line.starts_with("G1 X"))
        .collect();
    assert_eq!(lines.remove(0), "G0 X0.000 Y0.000 S0");
    assert_eq!(lines.len(), plan.count);

    for (index, line) in lines.into_iter().enumerate() {
        let motion = plan.motion(index).unwrap();
        let tokens: Vec<_> = line.split_ascii_whitespace().collect();
        let x = scaled_decimal(tokens[1].strip_prefix('X').unwrap());
        let y = scaled_decimal(tokens[2].strip_prefix('Y').unwrap());
        assert_eq!([x, y], motion.end, "endpoint at motion {index}");
        match motion.kind {
            0 => assert_eq!(tokens, ["G0", tokens[1], tokens[2], "S0"]),
            1 => {
                assert_eq!(tokens[0], "G1");
                assert_eq!(
                    scaled_decimal(tokens[3].strip_prefix('F').unwrap()) as u32,
                    motion.feed
                );
                assert_eq!(
                    tokens[4].strip_prefix('S').unwrap().parse::<u32>().unwrap(),
                    motion.power
                );
            }
            2 => {
                assert_eq!(tokens[0], "G1");
                assert_eq!(
                    scaled_decimal(tokens[3].strip_prefix('F').unwrap()) as u32,
                    motion.feed
                );
                assert_eq!(tokens[4], "S0");
            }
            kind => panic!("unexpected retained motion kind {kind}"),
        }
    }

    assert_eq!(
        text.lines().filter(|line| *line == "S0").count(),
        plan.boundaries.len() + 2
    );
    assert_eq!(text.lines().filter(|line| *line == "M5").count(), 2);
    assert!(text.ends_with("M5\nS0\n"));
    let last = plan.motion(plan.count - 1).unwrap();
    assert_eq!(last.end, plan.final_position);
}

#[test]
fn exported_gcode_matches_every_retained_mixed_motion() {
    let plan = prepare(&mixed(2), &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_export_matches_plan(&plan);
}

#[test]
fn external_review_admission_retains_the_exact_reviewed_byte_allocation() {
    let profile = MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
        s_max: 1_000,
        workspace_mm: [400.0, 400.0],
    };
    let import_profile = profile.external_import_profile(true);
    let review = crate::gcode_import::review_bytes_from(
        b"G0X10Y10\nM4S200\nG1X20F400\nM5\n",
        &import_profile,
        Some([0., 0.]),
        &AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap();
    let bound = admit_external_program(&review, &profile, true, &AtomicBool::new(false)).unwrap();
    assert!(Arc::ptr_eq(&bound.bytes, &review.bytes));
    assert_eq!(bound.program_sha256, review.program_sha256);
    assert_eq!(bound.source_plan_id, review.program_sha256);

    let changed = MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        workspace_mm: [300.0, 400.0],
        ..profile
    };
    assert!(admit_external_program(&review, &changed, true, &AtomicBool::new(false)).is_err());
}

fn filled(mode: LayerMode, passes: u32, with_hole: bool) -> Document {
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| {
        stage.mode = if mode == LayerMode::FillLine {
            LayerMode::Fill
        } else {
            mode
        };
        stage.passes = passes;
        stage.fill.spacing_mm = 5.0;
        stage.fill.overscan_mm = 2.0;
    });
    if mode == LayerMode::FillLine {
        let mut outline = crate::document::StageRecipe::line(1_000.0, 20.0);
        outline.passes = passes;
        document
            .add_processing_stage(document.layers[0].id, 1, "Outline", outline)
            .unwrap();
    }
    document.add("Outer", Geometry::Rectangle, [10.0, 10.0], [30.0, 20.0]);
    if with_hole {
        document.add("Hole", Geometry::Rectangle, [20.0, 15.0], [10.0, 10.0]);
    }
    document
}

#[test]
fn concentric_motion_never_burns_across_a_separate_hole() {
    let mut document = filled(LayerMode::Fill, 1, true);
    update_layer(&mut document, 0, |stage| {
        stage.fill.method = crate::fill::FillMethod::Offset;
        stage.fill.overscan_mm = 0.;
        stage.fill.spacing_mm = 1.;
    });
    let before = document.clone();
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let mut start = [0, 0];
    let mut powered = 0;
    for index in 0..plan.count {
        let motion = plan.motion(index).unwrap();
        if motion.kind == 1 {
            powered += 1;
            // Clip each powered segment against the open interior, in output units.
            let page_y = document.page_size()[1] * 1000.;
            let mut range = [0_f64, 1_f64];
            for (axis, low, high) in [(0, 20000., 30000.), (1, page_y - 25000., page_y - 15000.)] {
                let origin = f64::from(start[axis]);
                let delta = f64::from(motion.end[axis]) - origin;
                if delta == 0. {
                    if origin <= low || origin >= high {
                        range = [1., 0.];
                    }
                } else {
                    let a = (low - origin) / delta;
                    let b = (high - origin) / delta;
                    range = [range[0].max(a.min(b)), range[1].min(a.max(b))];
                }
            }
            assert!(range[0] >= range[1], "motion {index} crosses the hole");
        }
        start = motion.end;
    }
    assert!(powered > 8);
    assert_eq!(document, before);
    assert_export_matches_plan(&plan);
}

#[test]
fn page_roundoff_does_not_relax_real_page_or_machine_limits() {
    let mut doc = filled(LayerMode::Line, 1, false);
    doc.objects[0].origin[0] = -f64::EPSILON;
    source_bounds(&doc, &doc.objects[0]).unwrap();
    doc.objects[0].origin[0] = -0.001;
    assert!(source_bounds(&doc, &doc.objects[0])
        .unwrap_err()
        .contains("exceeds the page"));
    assert_eq!(
        CoordinatePolicy::DeclaredBounds
            .validate_point([40001, 0], [40., 20.])
            .unwrap_err(),
        coordinate_policy::WORKSPACE_ERROR
    );
}

#[test]
fn fill_plan_preserves_sources_passes_hole_gaps_and_export() {
    let document = filled(LayerMode::Fill, 2, true);
    let before = document.clone();
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    plan.validate().unwrap();
    assert_eq!(document, before);
    assert_eq!(plan.boundaries.len(), 8);
    assert!(
        (0..plan.count)
            .map(|index| plan.motion(index).unwrap())
            .any(|motion| motion.kind == 2),
        "hole gaps and overscan must be retained as feed-speed laser-off moves"
    );
    assert_eq!(
        (0..plan.count)
            .map(|index| plan.motion(index).unwrap())
            .filter(|motion| motion.kind == 1 && motion.pass == 1)
            .count(),
        (0..plan.count)
            .map(|index| plan.motion(index).unwrap())
            .filter(|motion| motion.kind == 1 && motion.pass == 2)
            .count()
    );
    assert_export_matches_plan(&plan);
}

#[test]
fn selected_native_circle_fill_preserves_source_scope_and_stage_provenance() {
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| {
        stage.mode = LayerMode::Fill;
        stage.fill.spacing_mm = 1.0;
        stage.fill.overscan_mm = 0.0;
    });
    let unselected = document.add(
        "Unselected rectangle",
        Geometry::Rectangle,
        [10.0, 10.0],
        [20.0, 20.0],
    );
    let circle = document.add(
        "Selected native circle",
        Geometry::Ellipse,
        [160.0, 32.0],
        [60.0, 60.0],
    );
    let layer_id = document.layers[0].id;
    let stage = document.layers[0].program.stages()[0].clone();
    let retained = document.clone();
    let scope = scope::PreparationScope::Selected {
        roots: std::collections::BTreeSet::from([circle]),
    };

    let plan = prepare_scoped_reported(&document, &scope, &AtomicBool::new(false), |_| {}).unwrap();

    plan.validate().unwrap();
    assert_eq!(document, retained);
    assert_ne!(circle, unselected);
    let powered = (0..plan.count)
        .map(|index| plan.motion(index).unwrap())
        .filter(|motion| motion.kind == 1)
        .collect::<Vec<_>>();
    assert!(!powered.is_empty());
    assert!(
        powered.iter().all(|motion| motion.end[0] >= 160_000),
        "selected-only Fill must not emit the rectangle at x=10..30 mm"
    );
    assert!(!plan.provenance.is_empty());
    assert!(plan.provenance.iter().all(|span| {
        span.layer_id == layer_id
            && span.stage_id == stage.id
            && span.stage_name == stage.name
            && span.stage_order == 0
            && span.global_repeat == 0
            && span.local_pass == 1
    }));
    assert_eq!(plan.provenance[0].start_motion, 0);
    assert_eq!(plan.provenance.last().unwrap().end_motion, plan.count);
}

#[test]
fn fill_line_completes_fill_before_outlines() {
    let plan = prepare(
        &filled(LayerMode::FillLine, 2, false),
        &AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap();
    // Four fill rows per pass, then one closed outline boundary per pass.
    assert_eq!(plan.boundaries.len(), 10);
    let outline_start = plan.boundaries[7];
    assert!((0..outline_start).all(|index| plan.motion(index).unwrap().segment <= 8));
    assert!((outline_start..plan.count).any(|index| {
        let motion = plan.motion(index).unwrap();
        motion.kind == 1 && motion.pass == 2
    }));
    assert_export_matches_plan(&plan);
}

#[test]
fn schema_four_fill_line_migrates_to_exact_moves_and_gcode() {
    let current = filled(LayerMode::FillLine, 2, false);
    let expected = prepare(&current, &AtomicBool::new(false), |_, _| {}).unwrap();
    let mut legacy = serde_json::to_value(&current).unwrap();
    legacy["version"] = serde_json::json!(4);
    legacy.as_object_mut().unwrap().remove("next_stage_id");
    let layer = legacy["layers"][0].as_object_mut().unwrap();
    let program = layer.remove("program").unwrap();
    let fill = &program["stages"][0]["recipe"];
    let line = &program["stages"][1]["recipe"];
    for key in [
        "speed_mm_min",
        "power_percent",
        "passes",
        "sample_interval_mm",
        "fill",
        "cut",
    ] {
        layer.insert(key.into(), fill[key].clone());
    }
    layer.insert("mode".into(), serde_json::json!("FillLine"));
    layer.insert(
        "outline".into(),
        serde_json::json!({
            "speed_mm_min": line["speed_mm_min"],
            "power_percent": line["power_percent"],
            "passes": line["passes"],
        }),
    );
    let bytes = serde_json::to_vec(&legacy).unwrap();
    let migrated = Document::load_legacy_bytes(&bytes, std::path::PathBuf::new()).unwrap();
    assert!(migrated.requires_save_as());
    assert_eq!(migrated.layers[0].program.stages().len(), 2);
    let actual = prepare(&migrated, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(actual.data, expected.data);
    assert_eq!(actual.boundaries, expected.boundaries);
    let actual_gcode = actual.export(&AtomicBool::new(false)).unwrap();
    assert_eq!(
        actual_gcode,
        expected.export(&AtomicBool::new(false)).unwrap()
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(&actual.data)),
        "825b8ef7593ea9afb18e2eb0ad3c8e5487e79d60a26be9d176bd05cda576c638"
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(&actual_gcode)),
        "40adeef989887d726cba70d29105ee7bec7aba9d11525f252af5300db2893f66"
    );
}

#[derive(serde::Deserialize)]
struct SchemaFourOutputReference {
    name: String,
    schema_four_document: serde_json::Value,
    packed_sha256: String,
    gcode_sha256: String,
    moves: usize,
    boundaries: Vec<usize>,
}

#[test]
fn schema_four_reference_corpus_keeps_exact_moves_and_gcode() {
    let references: Vec<SchemaFourOutputReference> = serde_json::from_str(include_str!(
        "../../tests/fixtures/schema4-processing-output.json"
    ))
    .unwrap();
    assert_eq!(references.len(), 5);
    for reference in references {
        let bytes = serde_json::to_vec(&reference.schema_four_document).unwrap();
        let document = Document::load_legacy_bytes(
            &bytes,
            std::path::PathBuf::from(format!("{}.spark", reference.name)),
        )
        .unwrap();
        assert!(document.requires_save_as(), "{}", reference.name);
        let plan = prepare(&document, &AtomicBool::new(false), |_, _| {})
            .unwrap_or_else(|error| panic!("{}: {error}", reference.name));
        let gcode = plan.export(&AtomicBool::new(false)).unwrap();
        assert_eq!(plan.count, reference.moves, "{}", reference.name);
        assert_eq!(plan.boundaries, reference.boundaries, "{}", reference.name);
        assert_eq!(
            format!("{:x}", Sha256::digest(&plan.data)),
            reference.packed_sha256,
            "{}",
            reference.name
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(&gcode)),
            reference.gcode_sha256,
            "{}",
            reference.name
        );
    }
}

#[test]
fn independent_outline_recipe_changes_only_the_outline_stage() {
    let mut document = filled(LayerMode::FillLine, 1, false);
    let line_id = document.layers[0].program.stages()[1].id;
    let mut line = document.layers[0].program.stages()[1].clone();
    line.recipe.speed_mm_min = 321.0;
    line.recipe.power_percent = 73.0;
    line.recipe.passes = 2;
    document.layers[0].replace_stage(line).unwrap();
    assert_eq!(document.layers[0].program.stages()[1].id, line_id);
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let outline_feed = 321_000;
    let outline_power = 730;
    let outline: Vec<_> = (0..plan.count)
        .map(|index| plan.motion(index).unwrap())
        .filter(|motion| motion.kind == 1 && motion.feed == outline_feed)
        .collect();
    assert!(!outline.is_empty());
    assert!(outline.iter().all(|motion| motion.power == outline_power));
    assert!(outline.iter().any(|motion| motion.pass == 2));
    assert!((0..plan.count)
        .map(|index| plan.motion(index).unwrap())
        .any(|motion| motion.kind == 1 && motion.feed != outline_feed));
}

#[test]
fn offset_fill_emits_source_then_absolute_inset_contours() {
    let mut document = filled(LayerMode::Fill, 1, false);
    update_layer(&mut document, 0, |stage| {
        stage.fill.method = FillMethod::Offset;
        stage.fill.overscan_mm = 0.0;
    });
    let source = document.clone();
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    plan.validate().unwrap();
    assert_eq!(document, source);
    assert_eq!(plan.boundaries.len(), 2);
    assert_export_matches_plan(&plan);
}

#[test]
fn image_row_direction_reaches_the_canonical_plan_without_mutating_pixels() {
    let mut bidirectional = mixed(1);
    let image_layer = bidirectional
        .layers
        .iter()
        .position(|layer| layer.mode == LayerMode::Image)
        .unwrap();
    let pixels = match &bidirectional
        .objects
        .iter()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap()
        .geometry
    {
        Geometry::Image { rgba, .. } => Arc::clone(rgba),
        _ => unreachable!(),
    };
    update_layer(&mut bidirectional, image_layer, |stage| {
        stage.fill.bidirectional = true
    });
    let alternating = prepare(&bidirectional, &AtomicBool::new(false), |_, _| {}).unwrap();
    let mut unidirectional = bidirectional.clone();
    update_layer(&mut unidirectional, image_layer, |stage| {
        stage.fill.bidirectional = false
    });
    let same_direction = prepare(&unidirectional, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_ne!(alternating.id, same_direction.id);
    assert_eq!(alternating.count, same_direction.count);
    assert_eq!(
        alternating.powered_length_mm,
        same_direction.powered_length_mm
    );
    let retained = match &unidirectional
        .objects
        .iter()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .unwrap()
        .geometry
    {
        Geometry::Image { rgba, .. } => rgba,
        _ => unreachable!(),
    };
    assert!(Arc::ptr_eq(&pixels, retained));
}

#[test]
fn fill_rejects_cancelled_open_or_out_of_page_results_without_partial_plan() {
    let document = filled(LayerMode::Fill, 1, false);
    assert_eq!(
        prepare(&document, &AtomicBool::new(true), |_, _| {}).unwrap_err(),
        "Cancelled"
    );

    let mut open = Document::default();
    update_layer(&mut open, 0, |stage| stage.mode = LayerMode::Fill);
    open.add(
        "Open",
        Geometry::Path {
            ops: vec![
                crate::geometry::Op::M([0.0, 0.0]),
                crate::geometry::Op::L([1.0, 0.0]),
            ],
        },
        [10.0, 10.0],
        [30.0, 1.0],
    );
    assert!(prepare(&open, &AtomicBool::new(false), |_, _| {})
        .unwrap_err()
        .contains("closed contours"));

    let mut overscan = filled(LayerMode::Fill, 1, false);
    update_layer(&mut overscan, 0, |stage| stage.fill.overscan_mm = 20.0);
    assert_eq!(
        prepare(&overscan, &AtomicBool::new(false), |_, _| {}).unwrap_err(),
        PAGE_MOTION_ERROR
    );
}
#[test]
fn motion_steps_match_every_start_and_interior_across_checkpoints() {
    let plan = prepare(&mixed(300), &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(plan.count > STRIDE * 2);
    let identity = plan.id.clone();
    let bytes = plan.data.clone();
    let mut starts = vec![0.];
    let mut position = [0, 0];
    for index in 0..plan.count {
        let motion = plan.motion(index).unwrap();
        starts.push(starts.last().unwrap() + duration(position, motion));
        position = motion.end;
    }
    for index in 0..plan.count {
        let start = starts[index];
        let end = starts[index + 1];
        assert_eq!(plan.step_time(start, true), end);
        assert_eq!(
            plan.step_time(start, false),
            starts[index.saturating_sub(1)]
        );
        let inside = start + (end - start) * 0.5;
        assert_eq!(plan.step_time(inside, false), start);
        assert_eq!(plan.step_time(inside, true), end);
    }
    assert_eq!(plan.step_time(plan.seconds, true), plan.seconds);
    assert_eq!(plan.step_time(plan.seconds, false), starts[plan.count - 1]);
    assert_eq!(plan.step_time(-1., false), 0.);
    assert_eq!(plan.step_time(f64::NAN, true), 0.);
    assert_eq!(plan.id, identity);
    assert_eq!(plan.data, bytes);
}

#[test]
fn passes_and_playback() {
    let p = prepare(&mixed(2), &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(p.boundaries.len(), 4);
    assert_eq!(p.boundaries.last(), Some(&p.count));
    assert_eq!(p.position_at(0.), [0., 0.]);
    assert_eq!(
        p.position_at(p.seconds),
        [
            p.final_position[0] as f64 / 1000.,
            p.final_position[1] as f64 / 1000.
        ]
    )
}
#[test]
fn cancel_bounds_no_partial() {
    assert!(prepare(&mixed(1), &AtomicBool::new(true), |_, _| {}).is_err());
    let mut d = Document::default();
    d.add("Bad", Geometry::Rectangle, [-0.001, 2.], [10., 10.]);
    assert!(prepare(&d, &AtomicBool::new(false), |_, _| {}).is_err())
}
#[test]
fn cancellation_after_prepare_rejects_validation_and_export() {
    let plan = prepare(&mixed(1), &AtomicBool::new(false), |_, _| {}).unwrap();
    let cancel = AtomicBool::new(true);
    assert_eq!(plan.validate_with_cancel(&cancel).unwrap_err(), "Cancelled");
    assert_eq!(plan.export(&cancel).unwrap_err(), "Cancelled");
}
#[test]
fn corrupt_decode_checksum_rejected() {
    let p = prepare(&mixed(1), &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(p.motion(p.count).is_err());
    let mut c = p.clone();
    c.data[0] ^= 1;
    assert!(c.validate().is_err());
    assert!(c.export(&AtomicBool::new(false)).is_err());
    let mut t = p;
    t.data.pop();
    assert!(t.validate().is_err())
}
#[test]
fn decimal_ties() {
    assert_eq!(quantize(1.2345).unwrap(), 1235);
    assert_eq!(quantize(-1.2345).unwrap(), -1235);
    assert_eq!(quantize(0.0005).unwrap(), 1);
    assert_eq!(quantize(0.00049999999999999).unwrap(), 0)
}
#[test]
fn machine_binding_preserves_every_coordinate_and_source_identity() {
    let plan = prepare(&mixed(2), &AtomicBool::new(false), |_, _| {}).unwrap();
    let before = plan.data.clone();
    let profile = MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
        s_max: 10_000,
        workspace_mm: [400., 400.],
    };
    let bound = plan
        .export_for_machine(&profile, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(bound.source_plan_id, plan.id);
    assert_eq!(bound.profile_fingerprint, profile.fingerprint().unwrap());
    assert_eq!(
        bound.program_sha256,
        format!("{:x}", Sha256::digest(bound.bytes.as_ref()))
    );
    assert_eq!(plan.data, before);
    let normal_bytes = plan.export(&AtomicBool::new(false)).unwrap();
    let normal = String::from_utf8(normal_bytes).unwrap();
    let machine = std::str::from_utf8(&bound.bytes).unwrap();
    for (a, b) in normal.lines().zip(machine.lines()) {
        let a: Vec<_> = a
            .split_ascii_whitespace()
            .filter(|t| !t.starts_with('S'))
            .collect();
        let b: Vec<_> = b
            .split_ascii_whitespace()
            .filter(|t| !t.starts_with('S'))
            .collect();
        assert_eq!(a, b);
    }
    let powered: Vec<_> = machine.lines().filter(|l| l.starts_with("G1 ")).collect();
    assert!(powered
        .iter()
        .any(|line| line.split_ascii_whitespace().any(|t| t
            .strip_prefix('S')
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(|s| s > 1000))));
    let canonical = plan
        .export_for_machine(
            &MachineExportProfile {
                air: Default::default(),
                origin: crate::machine::OriginCorner::LowerLeft,
                s_max: 1000,
                ..profile.clone()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(canonical.bytes.as_slice(), normal.as_bytes());
    assert!(plan
        .export_for_machine(
            &MachineExportProfile {
                air: Default::default(),
                origin: crate::machine::OriginCorner::LowerLeft,
                policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                s_max: 1000,
                workspace_mm: [1., 1.]
            },
            &AtomicBool::new(false)
        )
        .is_err());
    assert!(plan
        .export_for_machine(&profile, &AtomicBool::new(true))
        .is_err());
}

fn enable_optimization(document: &mut Document, settings: path_optimization::OptimizationSettings) {
    document
        .jobs
        .iter_mut()
        .find(|job| job.id == document.active_job)
        .unwrap()
        .optimization = Some(path_optimization::OptimizationProfile::new(settings).unwrap());
}

#[test]
#[ignore = "explicit grouped performance qualification"]
fn common_cut_preparation_cost() {
    let mut document = Document::default();
    for row in 0..20 {
        for column in 0..20 {
            document.add(
                "Grid",
                Geometry::Rectangle,
                [10.0 + f64::from(column) * 5.0, 10.0 + f64::from(row) * 5.0],
                [5.0, 5.0],
            );
        }
    }
    for shared in [false, true] {
        enable_optimization(
            &mut document,
            path_optimization::OptimizationSettings {
                remove_shared_cuts: shared,
                ..Default::default()
            },
        );
        let mut timings = Vec::new();
        let mut length = 0.0;
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
            timings.push(started.elapsed().as_secs_f64() * 1000.0);
            length = plan.powered_length_mm;
        }
        timings.sort_by(f64::total_cmp);
        assert!((length - if shared { 4200.0 } else { 8000.0 }).abs() < 1e-7);
        println!(
            "COMMON_LINE_BENCH shared={shared} objects=400 median_ms={:.3} powered_mm={length}",
            timings[2]
        );
    }
}

#[test]
fn shared_workspace_refusal_preserves_source_before_allocating_input_286() {
    let doc = Document::default();
    let original = doc.clone();
    let error = shared_cut_fragments(&doc, 0, &[], &[], &AtomicBool::new(false), resources::LIMIT)
        .unwrap_err();
    assert_eq!(error, resources::EXCEEDED);
    assert_eq!(doc, original);
    assert!(shared_cut_fragments(&doc, 0, &[], &[], &AtomicBool::new(true), 0).is_err());
}

#[test]
fn shared_cuts_prepare_one_plan_with_exact_passes_export_and_persistence() {
    let mut document = Document::default();
    document.add("Left", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
    document.add("Right", Geometry::Rectangle, [20.0, 10.0], [10.0, 10.0]);
    update_layer(&mut document, 0, |stage| {
        stage.passes = 2;
    });
    let baseline = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!((baseline.powered_length_mm - 160.0).abs() < 1e-9);
    let artwork = document.objects.clone();
    enable_optimization(
        &mut document,
        path_optimization::OptimizationSettings {
            enabled: true,
            remove_shared_cuts: true,
            ..Default::default()
        },
    );
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!((plan.powered_length_mm - 140.0).abs() < 1e-9);
    assert_eq!(document.objects, artwork);
    plan.validate().unwrap();
    let bytes = plan.export(&AtomicBool::new(false)).unwrap();
    let reopened: Document =
        serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
    reopened.validate().unwrap();
    let restored = prepare(&reopened, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(restored.id, plan.id);
    assert_eq!(restored.data, plan.data);
    assert_eq!(restored.export(&AtomicBool::new(false)).unwrap(), bytes);
    assert!(plan
        .provenance
        .iter()
        .all(|span| span.local_pass == 1 || span.local_pass == 2));
    assert!(prepare(&reopened, &AtomicBool::new(true), |_, _| {}).is_err());
}

#[test]
fn shared_cut_pass_scopes_match_across_layers_with_different_pass_decomposition() {
    let mut document = Document::default();
    document.add("Left", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
    let right = document.add("Right", Geometry::Rectangle, [20.0, 10.0], [10.0, 10.0]);
    update_layer(&mut document, 0, |stage| {
        stage.passes = 2;
        stage.speed_mm_min = 600.0;
    });
    let other = document
        .add_layer("Other", [180, 20, 20], LayerMode::Line, 600.0, 20.0)
        .unwrap();
    document.assign_layer(&[right], other).unwrap();
    let program = document
        .layer(other)
        .unwrap()
        .program
        .with_global_passes(2)
        .unwrap();
    document.replace_layer_program(other, program).unwrap();
    enable_optimization(
        &mut document,
        path_optimization::OptimizationSettings {
            enabled: true,
            remove_shared_cuts: true,
            ..Default::default()
        },
    );
    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!((plan.powered_length_mm - 140.0).abs() < 1e-8);
    assert!(plan
        .provenance
        .iter()
        .any(|span| span.layer_id == other && span.global_repeat == 1));
    let index = document
        .layers
        .iter()
        .position(|layer| layer.id == other)
        .unwrap();
    update_layer(&mut document, index, |stage| {
        stage.power_percent = 21.0;
    });
    let before = document.clone();
    assert!(prepare(&document, &AtomicBool::new(false), |_, _| {}).is_err());
    assert_eq!(document, before);
}

#[test]
fn shared_cuts_refuse_open_paths_and_active_cut_changes_without_mutation() {
    let mut document = Document::default();
    document.add(
        "Open",
        Geometry::Path {
            ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
        },
        [10.0, 10.0],
        [10.0, 1.0],
    );
    enable_optimization(
        &mut document,
        path_optimization::OptimizationSettings {
            remove_shared_cuts: true,
            ..Default::default()
        },
    );
    let before = document.clone();
    assert!(prepare(&document, &AtomicBool::new(false), |_, _| {}).is_err());
    assert_eq!(document, before);
    document.objects.clear();
    document.add("Closed", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
    update_layer(&mut document, 0, |stage| {
        stage.cut.kerf_offset_mm = 0.001;
    });
    let before = document.clone();
    assert!(prepare(&document, &AtomicBool::new(false), |_, _| {}).is_err());
    assert_eq!(document, before);
}

#[test]
fn optimized_line_order_reduces_travel_without_changing_powered_geometry() {
    let mut document = Document::default();
    document.add("Far", Geometry::Rectangle, [220.0, 120.0], [10.0, 10.0]);
    document.add("Near", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
    let canonical = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    enable_optimization(
        &mut document,
        path_optimization::OptimizationSettings {
            enabled: true,
            ..Default::default()
        },
    );
    let optimized = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(optimized.travel_length_mm < canonical.travel_length_mm);
    let mut canonical_powered = (0..canonical.count)
        .filter_map(|i| {
            let m = canonical.motion(i).unwrap();
            (m.kind == 1).then_some(m.end)
        })
        .collect::<Vec<_>>();
    let mut optimized_powered = (0..optimized.count)
        .filter_map(|i| {
            let m = optimized.motion(i).unwrap();
            (m.kind == 1).then_some(m.end)
        })
        .collect::<Vec<_>>();
    canonical_powered.sort();
    optimized_powered.sort();
    assert_eq!(optimized_powered, canonical_powered);
}

#[test]
fn optimized_object_priority_is_applied_inside_the_fixed_bucket() {
    let mut document = Document::default();
    let near = document.add("Near", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
    let far = document.add(
        "Priority",
        Geometry::Rectangle,
        [220.0, 120.0],
        [10.0, 10.0],
    );
    let mut settings = path_optimization::OptimizationSettings {
        enabled: true,
        inner_first: false,
        reduce_travel: false,
        best_direction: false,
        by_priority: true,
        ..Default::default()
    };
    settings.priorities.insert(far, 10);
    settings.priorities.insert(near, 1);
    enable_optimization(&mut document, settings);

    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let first_powered = (0..plan.count)
        .map(|index| plan.motion(index).unwrap())
        .find(|motion| motion.kind == 1)
        .unwrap();
    assert!(first_powered.end[0] >= 220_000);
}

#[test]
fn optimized_image_pass_buckets_never_interleave_later_passes_early() {
    let mut document = Document::default();
    update_layer(&mut document, 0, |stage| {
        stage.mode = LayerMode::Image;
        stage.passes = 2;
        stage.sample_interval_mm = 1.0;
    });
    let rgba = Arc::new([0, 0, 0, 255].repeat(4));
    document.add(
        "Far image",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba: Arc::clone(&rgba),
        },
        [220.0, 120.0],
        [2.0, 2.0],
    );
    document.add(
        "Near image",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba,
        },
        [10.0, 10.0],
        [2.0, 2.0],
    );
    enable_optimization(
        &mut document,
        path_optimization::OptimizationSettings {
            enabled: true,
            ..Default::default()
        },
    );

    let plan = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let passes = (0..plan.count)
        .map(|index| plan.motion(index).unwrap())
        .filter(|motion| motion.kind == 1)
        .map(|motion| motion.pass)
        .collect::<Vec<_>>();
    assert!(!passes.is_empty());
    assert!(passes.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(passes.contains(&1) && passes.contains(&2));
}

#[test]
fn optimized_fill_and_image_runs_preserve_canonical_internal_motion() {
    let mut fill = filled(LayerMode::Fill, 2, true);
    let canonical = prepare(&fill, &AtomicBool::new(false), |_, _| {}).unwrap();
    enable_optimization(
        &mut fill,
        path_optimization::OptimizationSettings {
            enabled: true,
            ..Default::default()
        },
    );
    let optimized = prepare(&fill, &AtomicBool::new(false), |_, _| {}).unwrap();
    let canonical_motion = (0..canonical.count)
        .map(|i| {
            let motion = canonical.motion(i).unwrap();
            (
                motion.end,
                motion.kind,
                motion.feed,
                motion.power,
                motion.segment,
                motion.pass,
            )
        })
        .collect::<Vec<_>>();
    let optimized_motion = (0..optimized.count)
        .map(|i| {
            let motion = optimized.motion(i).unwrap();
            (
                motion.end,
                motion.kind,
                motion.feed,
                motion.power,
                motion.segment,
                motion.pass,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(optimized_motion, canonical_motion);
    assert_eq!(optimized.boundaries, canonical.boundaries);
    let mut image = mixed(2);
    image
        .objects
        .retain(|object| matches!(object.geometry, Geometry::Image { .. }));
    let canonical = prepare(&image, &AtomicBool::new(false), |_, _| {}).unwrap();
    enable_optimization(
        &mut image,
        path_optimization::OptimizationSettings {
            enabled: true,
            ..Default::default()
        },
    );
    let optimized = prepare(&image, &AtomicBool::new(false), |_, _| {}).unwrap();
    let canonical_image = (0..canonical.count)
        .filter_map(|i| {
            let m = canonical.motion(i).unwrap();
            (m.pass > 0 && m.segment > 0 && m.power > 0).then_some((m.end, m.power, m.pass))
        })
        .collect::<Vec<_>>();
    let optimized_image = (0..optimized.count)
        .filter_map(|i| {
            let m = optimized.motion(i).unwrap();
            (m.pass > 0 && m.segment > 0 && m.power > 0).then_some((m.end, m.power, m.pass))
        })
        .collect::<Vec<_>>();
    assert_eq!(optimized_image, canonical_image);
}

#[test]
fn optimization_profile_round_trip_keeps_plan_identity() {
    let mut document = Document::default();
    document.add("A", Geometry::Rectangle, [10.0, 10.0], [20.0, 20.0]);
    enable_optimization(
        &mut document,
        path_optimization::OptimizationSettings {
            enabled: true,
            best_start: true,
            ..Default::default()
        },
    );
    let before = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let bytes = serde_json::to_vec(&document).unwrap();
    let restored: Document = serde_json::from_slice(&bytes).unwrap();
    restored.validate().unwrap();
    let after = prepare(&restored, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(after.data, before.data);
}

#[test]
fn layer_display_mask_never_changes_finalized_plan_bytes() {
    let mut document = Document::default();
    document.add("Machining", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let before = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    document
        .set_layer_visibility(document.active_layer_id(), false)
        .unwrap();
    let after = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(after.data, before.data);
}

#[test]
fn reference_only_artwork_is_visible_but_never_changes_the_plan() {
    let mut document = Document::default();
    document.add("Machining", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let before = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    let reference = document.add("Reference", Geometry::Ellipse, [60., 10.], [5., 5.]);
    document
        .set_processing_policy(&[reference], ArtworkProcessingPolicy::ReferenceOnly)
        .unwrap();
    assert!(document
        .objects
        .iter()
        .any(|object| { object.id == reference && object.visible && !object.processing_assigned }));
    let after = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(after.data, before.data);
}

#[test]
fn preparation805_no_partial_plan_for_mixed_objects_in_a_single_family() {
    let cancel = AtomicBool::new(false);
    for (layer, incompatible, required) in [(0, 1, "Image"), (1, 0, "Line")] {
        let mut doc = mixed(1);
        let id = doc.objects[incompatible].id;
        doc.objects[incompatible].name = "Logo / part: 2".into();
        doc.assign_layer(&[id], doc.layers[layer].id).unwrap();
        let before = doc.clone();
        let error = prepare(&doc, &cancel, |_, _| {}).expect_err("unmatched object was skipped");
        assert!(
            error.contains("Logo / part: 2") && error.contains(required),
            "{error}"
        );
        assert_eq!(doc, before);
        let selected = |roots| scope::PreparationScope::Selected { roots };
        let valid = doc.objects[layer].id;
        let good =
            prepare_scoped_reported(&doc, &selected([valid].into()), &cancel, |_| {}).unwrap();
        assert!(
            prepare_scoped_reported(&doc, &selected([valid, id].into()), &cancel, |_| {}).is_err()
        );
        doc.objects[incompatible].visible = false;
        assert_same_plan(&prepare(&doc, &cancel, |_, _| {}).unwrap(), &good);
    }
}

#[test]
fn preparation805_disabled_stage_cannot_cover_an_incompatible_assignment() {
    let cancel = AtomicBool::new(false);
    let mut doc = mixed(1);
    let layer = doc.layers[1].id;
    doc.assign_layer(&[doc.objects[0].id], layer).unwrap();
    doc.add_processing_stage(
        layer,
        1,
        "Outline",
        crate::document::StageRecipe::line(1000., 20.),
    )
    .unwrap();
    let both = prepare(&doc, &cancel, |_, _| {}).unwrap();
    let mut stage = doc.layers[1].program.stages()[1].clone();
    stage.enabled = false;
    doc.layers[1].replace_stage(stage.clone()).unwrap();
    assert!(prepare(&doc, &cancel, |_, _| {}).is_err());
    stage.enabled = true;
    stage.recipe.power_percent = 0.;
    doc.layers[1].replace_stage(stage).unwrap();
    let image = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert!(image.count < both.count);
    doc.objects.remove(0);
    assert_same_plan(&prepare(&doc, &cancel, |_, _| {}).unwrap(), &image);
}

#[test]
fn preparation805_unmatched_artwork_on_disabled_output_cannot_block_other_layers() {
    let mut doc = line_square();
    let cancel = AtomicBool::new(false);
    let before = prepare(&doc, &cancel, |_, _| {}).unwrap();
    let layer = doc
        .add_layer("Photo", [30, 60, 90], LayerMode::Image, 800., 10.)
        .unwrap();
    let id = doc.add("Extra", Geometry::Rectangle, [70., 30.], [2., 2.]);
    doc.assign_layer(&[id], layer).unwrap();
    doc.set_layer_visibility(layer, false).unwrap();
    assert!(prepare(&doc, &cancel, |_, _| {}).is_err());
    doc.layers[1].enabled = false;
    assert_same_plan(&prepare(&doc, &cancel, |_, _| {}).unwrap(), &before);
}

#[test]
fn plan_admission_independently_rejects_an_assigned_reference() {
    let mut document = Document::default();
    let reference = document.add("Reference", Geometry::Ellipse, [10., 10.], [5., 5.]);
    document
        .set_processing_policy(&[reference], ArtworkProcessingPolicy::ReferenceOnly)
        .unwrap();
    document.objects[0].processing_assigned = true;
    assert!(prepare(&document, &AtomicBool::new(false), |_, _| {})
        .unwrap_err()
        .contains("reference-only"));
}

#[test]
fn plan_admission_independently_rejects_fill_only_on_non_fill_program() {
    let mut document = Document::default();
    document.add("Region", Geometry::Rectangle, [10., 10.], [5., 5.]);
    document.objects[0].processing_policy = ArtworkProcessingPolicy::FillOnly;
    let error = prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert!(error.contains("incompatible with its processing layer"));
}

fn paired_fill(gap: f64, method: FillMethod) -> Document {
    let mut document = Document::default();
    document.set_page_size([160., 40.]).unwrap();
    update_layer(&mut document, 0, |s| {
        s.set_mode(LayerMode::Fill).unwrap();
        s.speed_mm_min = 1200.;
        s.power_percent = 20.;
        s.fill.method = method;
        s.fill.spacing_mm = 0.2;
        s.fill.overscan_mm = if method == FillMethod::Scan { 1. } else { 0. };
    });
    for x in [10., 30. + gap] {
        document.add("Square", Geometry::Rectangle, [x, 10.], [20., 20.]);
    }
    document
}

#[test]
fn automatic_scan_selects_the_faster_manual_plan_with_identical_marking() {
    use crate::fill::FillOrder;
    let cancel = AtomicBool::new(false);
    for (gap, cross, passes, bidirectional) in [
        (1., false, 1, true),
        (80., false, 1, true),
        (80., true, 2, false),
    ] {
        for enabled in [false, true] {
            let mut d = paired_fill(gap, FillMethod::Scan);
            update_layer(&mut d, 0, |s| {
                s.fill.cross_hatch = cross;
                s.fill.bidirectional = bidirectional;
                s.passes = passes;
            });
            assert_eq!(
                d.layers[0].program.stages()[0].recipe.fill.order,
                FillOrder::Automatic
            );
            let plan = |d: &Document| {
                prepare_with_optimization(
                    d,
                    path_optimization::OptimizationSettings {
                        enabled,
                        ..Default::default()
                    },
                    &cancel,
                    |_, _| {},
                )
                .unwrap()
            };
            let auto = plan(&d);
            let powered = |p: &Plan| {
                let mut pos = [0, 0];
                let mut on = vec![];
                for index in 0..p.count {
                    let m = p.motion(index).unwrap();
                    if m.kind == 1 {
                        on.push((pos.min(m.end), pos.max(m.end), m.feed, m.power, m.pass));
                    }
                    pos = m.end;
                }
                on.sort_unstable();
                on
            };
            update_layer(&mut d, 0, |s| s.fill.order = FillOrder::Together);
            let together = plan(&d);
            update_layer(&mut d, 0, |s| s.fill.order = FillOrder::Individual);
            let individual = plan(&d);
            assert!(powered(&together) == powered(&individual));
            let best = if together.seconds <= individual.seconds {
                &together
            } else {
                &individual
            };
            println!("SCAN gap={gap} cross={cross} enabled={enabled} joint={:.2} individual={:.2} auto={:.2}",together.seconds, individual.seconds,auto.seconds);
            assert_eq!(auto.id, best.id);
            assert_eq!(auto.data, best.data);
            assert_eq!(auto.seconds, best.seconds);
            assert_eq!(gap == 1., best.id == together.id);
            assert_export_matches_plan(&auto);
        }
    }
}

#[test]
fn concentric_finishes_each_figure_before_crossing_the_gap_even_in_one_path() {
    use crate::fill::FillOrder;
    for compound in [true, false] {
        let mut d = paired_fill(80., FillMethod::Offset);
        if compound {
            d.objects.clear();
            let mut ops = Vec::new();
            for x in [0., 5. / 6.] {
                ops.extend([
                    Op::M([x, 0.]),
                    Op::L([x + 1. / 6., 0.]),
                    Op::L([x + 1. / 6., 1.]),
                    Op::L([x, 1.]),
                    Op::Z,
                ]);
            }
            d.add(
                "Two letters",
                Geometry::Path { ops },
                [10., 10.],
                [120., 20.],
            );
        }
        for enabled in [false, true] {
            let mut reference = None;
            for order in [
                FillOrder::Automatic,
                FillOrder::Together,
                FillOrder::Individual,
            ] {
                update_layer(&mut d, 0, |s| {
                    s.fill.order = order;
                    s.passes = 2;
                });
                let plan = prepare_with_optimization(
                    &d,
                    path_optimization::OptimizationSettings {
                        enabled,
                        best_start: true,
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                    |_, _| {},
                )
                .unwrap();
                let mut pos = [0, 0];
                let mut jumps = 0;
                let mut off = 0.;
                for i in 0..plan.count {
                    let m = plan.motion(i).unwrap();
                    if m.kind != 1 {
                        off += dist(pos, m.end) / 1000.;
                    }
                    if (pos[0] < 70000) != (m.end[0] < 70000) {
                        jumps += 1;
                        assert_ne!(m.kind, 1);
                    }
                    pos = m.end;
                }
                println!("OFFSET compound={compound} enabled={enabled} jumps={jumps} air={off:.2}");
                assert_eq!(jumps, 1);
                if let Some(previous) = &reference {
                    assert_eq!(previous, &plan.id);
                } else {
                    reference = Some(plan.id.clone());
                    assert_export_matches_plan(&plan);
                }
            }
        }
    }
}

#[test]
fn automatic_keeps_valid_joint_route_when_separate_topology_exceeds_budget() {
    use crate::fill::FillOrder;
    let mut document = paired_fill(80., FillMethod::Scan);
    document.objects.clear();
    let mut ops = Vec::new();
    for index in 0..800 {
        let x = index as f64 / 800.;
        let end = x + 0.5 / 800.;
        ops.extend([
            Op::M([x, 0.]),
            Op::L([end, 0.]),
            Op::L([end, 1.]),
            Op::L([x, 1.]),
            Op::Z,
        ]);
    }
    document.add(
        "Long compound",
        Geometry::Path { ops },
        [10., 10.],
        [140., 0.4],
    );
    let run = |d: &Document| prepare(d, &AtomicBool::new(false), |_, _| {});
    let auto = run(&document).unwrap();
    update_layer(&mut document, 0, |s| s.fill.order = FillOrder::Together);
    assert_eq!(auto.id, run(&document).unwrap().id);
    update_layer(&mut document, 0, |s| s.fill.order = FillOrder::Individual);
    assert!(run(&document).unwrap_err().contains("edge comparisons"));
}

#[test]
fn air792_layers_follow_final_runs_and_survive_document_roundtrip() {
    use crate::machine::automation::Air;
    let cancel = AtomicBool::new(false);
    let mut doc = Document::default();
    doc.add("Left", Geometry::Rectangle, [10., 10.], [10., 10.]);
    let right = doc.add("Right", Geometry::Rectangle, [20., 10.], [10., 10.]);
    let layer = doc
        .add_layer("Other", [180, 20, 20], LayerMode::Line, 600., 20.)
        .unwrap();
    doc.assign_layer(&[right], layer).unwrap();
    update_layer(&mut doc, 0, |stage| {
        stage.speed_mm_min = 600.;
        stage.power_percent = 20.;
    });
    enable_optimization(
        &mut doc,
        path_optimization::OptimizationSettings {
            enabled: true,
            remove_shared_cuts: true,
            ..Default::default()
        },
    );
    let before = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert!(!before.needs_air());
    assert!((before.powered_length_mm - 70.).abs() < 1e-8);
    doc.layers
        .iter_mut()
        .find(|l| l.id == layer)
        .unwrap()
        .air_assist = true;
    let saved = serde_json::to_string(&doc).unwrap();
    assert!(!saved.contains("hooks"));
    let loaded: Document = serde_json::from_str(&saved).unwrap();
    let plan = prepare(&loaded, &cancel, |_, _| {}).unwrap();
    assert_ne!(before.id, plan.id);
    assert!(plan.needs_air());
    assert!((plan.powered_length_mm - 80.).abs() < 1e-8);
    assert!(plan
        .provenance
        .iter()
        .all(|s| s.air_assist == (s.layer_id == layer)));
    let mut profile = MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        workspace_mm: [1000., 1000.],
        s_max: 1000,
        policy: CoordinatePolicy::DeclaredBounds,
    };
    assert!(plan.export(&cancel).is_err());
    assert!(plan.export_for_machine(&profile, &cancel).is_err());
    for air in [Air::M7, Air::M8, Air::External] {
        profile.air.output = air;
        let bound = plan.export_for_machine(&profile, &cancel).unwrap();
        let text = std::str::from_utf8(&bound.bytes).unwrap();
        let on = std::str::from_utf8(air.command(true)).unwrap();
        let off = std::str::from_utf8(air.command(false)).unwrap();
        assert_eq!(text.matches(on).count(), 1);
        assert!(text.find(on) < text.rfind(off));
        assert_eq!(text.matches(off).count(), 1 + usize::from(air.is_native()));
        let snapshot = crate::machine::ExecutionSnapshot::from_bytes(bound.bytes.clone()).unwrap();
        let map = crate::machine::LineMap::build(&snapshot.program, plan.count, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(map.motions_done(usize::MAX), plan.count);
        let review = crate::plan_export::ExportProfileReview::selected(
            "id".into(),
            "Device".into(),
            profile.clone(),
        )
        .unwrap();
        assert_eq!(
            crate::plan_export::ExportReviewToken::new(1, &plan, review).is_ok(),
            air.is_native()
        );
    }
    // The device override covers both layers, without persisting it in either.
    profile.air.output = Air::M8;
    profile.air.whole_job = true;
    let bound = plan.export_for_machine(&profile, &cancel).unwrap();
    let code = std::str::from_utf8(&bound.bytes).unwrap();
    assert_eq!(code.matches("M8\n").count(), 1);
    assert_eq!(code.matches("M9\n").count(), 2);
    assert!(code.find("M8\n").unwrap() < code.find("G1 X").unwrap());
    assert!(code.rfind("M9\n").unwrap() > code.rfind("G1 X").unwrap());
    assert_eq!(serde_json::to_string(&loaded).unwrap(), saved);
    profile.air.whole_job = false;
    for layer in &mut doc.layers {
        layer.air_assist = true;
    }
    let both = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert!((both.powered_length_mm - 70.).abs() < 1e-8);
    profile.air.output = Air::M8;
    let program = both.export_for_machine(&profile, &cancel).unwrap();
    assert_eq!(
        std::str::from_utf8(&program.bytes)
            .unwrap()
            .matches("M8\n")
            .count(),
        1
    );
}

#[test]
fn verify806_closed_shape_cannot_turn_into_a_backtrack() {
    let c = AtomicBool::new(false);
    let mut doc = line_square();
    doc.objects[0].size = [0.0004, 10.];
    let outcome = prepare(&doc, &c, |_, _| {});
    assert!(
        matches!(outcome,Err(ref message) if message.contains("0.001 mm")),
        "expected rejection of a collapsed closed contour"
    );
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.line_to((10., 0.));
    path.close_path();
    assert!(finalized_line_points(&path, 100., &c).is_ok());
    let mut bow = BezPath::new();
    bow.move_to((0., 0.));
    bow.line_to((10., 10.));
    bow.line_to((10., 0.));
    bow.line_to((0., 10.));
    bow.close_path();
    assert!(finalized_line_points(&bow, 100., &c).is_ok());
}

#[test]
fn verify806_duplicate_is_not_a_pass_a_disabled_item_or_a_shared_cut() {
    let c = AtomicBool::new(false);
    let mut doc = line_square();
    update_layer(&mut doc, 0, |s| s.passes = 2);
    let first = doc.objects[0].id;
    let before = prepare(&doc, &c, |_, _| {}).unwrap();
    assert!(!before.verification.needs_confirmation());
    update_layer(&mut doc, 0, |s| s.passes = 1);
    let copy = doc.add("Cut square", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let dup = prepare(&doc, &c, |_, _| {}).unwrap();
    assert!(dup.verification.needs_confirmation());
    let row = &dup.verification.rows[0];
    assert_eq!(
        (row.object, row.other),
        (first, Some((doc.layers[0].id, copy)))
    );
    let selected = scope::PreparationScope::Selected {
        roots: [first].into(),
    };
    assert!(!prepare_scoped_reported(&doc, &selected, &c, |_| {})
        .unwrap()
        .verification
        .needs_confirmation());
    doc.objects[1].visible = false;
    assert!(!prepare(&doc, &c, |_, _| {})
        .unwrap()
        .verification
        .needs_confirmation());
    doc.objects[1].visible = true;
    let settings = path_optimization::OptimizationSettings {
        remove_shared_cuts: true,
        ..Default::default()
    };
    let shared = prepare_with_optimization(&doc, settings, &c, |_, _| {}).unwrap();
    assert!(!shared.verification.needs_confirmation());
    assert!((shared.powered_length_mm - 80.).abs() < 1e-6);
}

#[test]
fn verify806_groups_independent_defects_and_preserves_input() {
    use verification::Kind;
    let mut doc = line_square();
    update_layer(&mut doc, 0, |s| s.mode = LayerMode::Fill);
    doc.objects[0].origin = [-1., 10.];
    doc.add(
        "Open",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([9., 2.])],
        },
        [10., 10.],
        [10., 10.],
    );
    doc.add("Unassigned", Geometry::Rectangle, [60., 10.], [1., 1.]);
    doc.objects[2].processing_assigned = false;
    let before = doc.clone();
    let mut report = verification::Report::default();
    report
        .inspect(
            &doc,
            &scope::PreparationScope::ActivePage,
            &AtomicBool::new(false),
        )
        .unwrap();
    for kind in [Kind::Outside, Kind::Open, Kind::Unassigned] {
        assert!(report.rows.iter().any(|r| r.kind == kind), "{report:?}");
    }
    assert!(report
        .inspect(
            &doc,
            &scope::PreparationScope::ActivePage,
            &AtomicBool::new(true)
        )
        .is_err());
    assert_eq!(doc, before);
}

#[test]
fn motifs812_all_tiles_share_export_preserve_holes_and_repeat_passes() {
    use crate::fill::{pattern::Motif, FillMethod};
    let mut identities = std::collections::BTreeSet::new();
    for motif in Motif::ALL {
        let mut document = filled(LayerMode::Fill, 2, true);
        update_layer(&mut document, 0, |s| {
            s.fill.method = FillMethod::Pattern;
            s.fill.pattern.motif = motif;
            s.fill.pattern.size_mm = 6.;
            s.fill.angle_degrees = 27.;
        });
        let saved = serde_json::to_string(&document).unwrap();
        let copy: Document = serde_json::from_str(&saved).unwrap();
        assert_eq!(document, copy);
        let prepare_plan = || prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
        let plan = prepare_plan();
        assert_same_plan(&plan, &prepare_plan());
        assert_export_matches_plan(&plan);
        let mut counts = [0; 2];
        let mut previous = [0, 0];
        let mut strokes = Vec::new();
        for index in 0..plan.count {
            let m = plan.motion(index).unwrap();
            if m.kind == 1 {
                counts[m.pass as usize - 1] += 1;
                strokes.push((previous, m.end));
                assert_ne!(previous, m.end);
                // Open hole interior, inset by one device-grid unit for rounding.
                for step in 0..=50 {
                    let t = step as f64 / 50.;
                    let at =
                        |axis: usize| previous[axis] as f64 * (1. - t) + m.end[axis] as f64 * t;
                    let (x, y) = (at(0), document.page_size()[1] * 1000. - at(1));
                    assert!((9999. ..=40001.).contains(&x) && (9999. ..=30001.).contains(&y));
                    assert!(
                        !((20001. ..29999.).contains(&x) && (15001. ..24999.).contains(&y)),
                        "{motif:?}: {x} {y}"
                    );
                }
            } else {
                assert_eq!(m.power, 0);
            }
            previous = m.end;
        }
        assert!(counts[0] > 0 && counts[0] == counts[1]);
        assert!(identities.insert(strokes));
        assert_eq!(document, copy);
    }
    assert_eq!(identities.len(), Motif::ALL.len());
}

#[test]
fn motifs812_limits_cancellation_topology_and_legacy_serialization() {
    use crate::fill::*;
    use kurbo::Shape;
    let old = serde_json::to_string(&FillSettings::default()).unwrap();
    assert!(!old.contains("pattern"));
    let mut s = FillSettings {
        method: FillMethod::Pattern,
        ..Default::default()
    };
    let rect = kurbo::Rect::new(0., 0., 100., 100.).to_path(0.01);
    let generate = |s: &FillSettings, stop| {
        crate::fill::generate(std::slice::from_ref(&rect), s, 0.01, &AtomicBool::new(stop))
    };
    assert_eq!(generate(&s, true), Err(FillError::Cancelled));
    s.pattern.size_mm = 0.;
    assert!(s.validate().is_err());
    s.pattern.size_mm = 0.1;
    assert!(matches!(generate(&s, false), Err(FillError::WorkLimit(_))));
    s.pattern.size_mm = 10.;
    let err = crate::fill::generate(&[rect.clone(), rect], &s, 0.01, &AtomicBool::new(false));
    assert!(matches!(err, Err(FillError::TopologyContact { .. })));
    s.cross_hatch = true;
    assert!(s.validate().is_err());
}

#[test]
fn svg813_loads_normalized_curves_and_reopens_without_the_file() {
    use crate::fill::{pattern::SvgTile, FillMethod};
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("private-path.svg");
    let project = temp.path().join("embedded.spark");
    let bytes=br#"<svg viewBox="-10 0 20 10"><g transform="translate(-8 0)" stroke="blue" fill="none"><path d="M0 5 C5 0 10 10 16 5"/><line x1="6" y1="0" x2="6" y2="10"/></g></svg>"#;
    std::fs::write(&file, bytes).unwrap();
    let cancel = AtomicBool::new(false);
    let source = SvgTile::read(&file, &cancel).unwrap();
    let mut doc = filled(LayerMode::Fill, 1, true);
    update_layer(&mut doc, 0, |s| {
        s.fill.method = FillMethod::Pattern;
        s.fill.pattern.svg = Some(source);
    });
    let plan = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert_export_matches_plan(&plan);
    crate::project_storage::save(&doc, &project, None, &cancel).unwrap();
    std::fs::remove_file(file).unwrap();
    let saved = std::fs::read(&project).unwrap();
    for word in ["<svg", "private-path"] {
        assert!(!saved.windows(word.len()).any(|x| x == word.as_bytes()));
    }
    let copy = crate::project_storage::load(&project, &cancel).unwrap();
    assert_eq!(copy.document, doc);
    assert_same_plan(&plan, &prepare(&copy.document, &cancel, |_, _| {}).unwrap());
}

#[test]
fn svg813_fails_closed_for_ambiguous_disabled_and_remote_content() {
    use crate::fill::pattern::SvgTile;
    let cancel = AtomicBool::new(false);
    for body in [
        "",
        "<image href='file:///missing'/>",
        "<script/>",
        "<path d='M1 1L11 7'/>",
        "<path d='M1 1L5 5' display='none'/>",
        "<rect width='2' height='2' onclick='x'/>",
        "<g><use href='#x'/></g>",
        "<path d='M1 2L5 9' fill='url(http://example.invalid)'/>",
        "<line x1='0' x2='5'/>",
        "<path d='M1 0L1 0'/>",
    ] {
        let text = format!("<svg viewBox='0 0 10 10'>{body}</svg>");
        assert!(SvgTile::parse(text.as_bytes(), &cancel).is_err(), "{body}");
    }
    for text in [
        "<svg/>",
        "<!DOCTYPE svg [<!ENTITY x 'test'>]><svg viewBox='0 0 10 10'><path d='M1 1L2 2'/></svg>",
    ] {
        assert!(SvgTile::parse(text.as_bytes(), &cancel).is_err());
    }
    let text = "<svg viewBox='0 0 10 10'><path d='M1 1L5 5'/></svg>";
    assert!(SvgTile::parse(text.as_bytes(), &AtomicBool::new(true)).is_err());
    assert!(SvgTile::parse(&vec![0; 262145], &cancel).is_err());
    assert!(serde_json::from_str::<SvgTile>(r#"[{"M":[0,0]},{"L":[30,1]}]"#).is_err());
    assert!(serde_json::from_str::<SvgTile>(r#"[{"L":[0,0]},{"M":[1,1]}]"#).is_err());
}

#[test]
fn motif815_percentage_and_physical_side_produce_identical_clipped_programs() {
    use crate::fill::{pattern::SvgTile, FillMethod};
    let cancel = AtomicBool::new(false);
    let svg = SvgTile::parse(
        br#"<svg viewBox="0 0 20 10"><path d="M1 1L19 9"/></svg>"#,
        &cancel,
    )
    .unwrap();
    for shape in [Some(svg), None] {
        let mut d = filled(LayerMode::Fill, 1, true);
        update_layer(&mut d, 0, |s| {
            s.fill.method = FillMethod::Pattern;
            s.fill.angle_degrees = 23.;
            s.fill.pattern.svg = shape;
            s.fill.pattern.gap_mm = 2.5;
        });
        let mut by_mm = d.clone();
        let base = prepare(&d, &cancel, |_, _| {}).unwrap();
        update_layer(&mut d, 0, |s| s.fill.pattern.set_scale_percent(50.));
        update_layer(&mut by_mm, 0, |s| s.fill.pattern.size_mm = 5.);
        assert_eq!(by_mm, d);
        let half = prepare(&d, &cancel, |_, _| {}).unwrap();
        assert!(half.count > base.count);
        assert_same_plan(&half, &prepare(&by_mm, &cancel, |_, _| {}).unwrap());
        assert_export_matches_plan(&half);
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("tile.spark");
        crate::project_storage::save(&d, &file, None, &cancel).unwrap();
        let loaded = crate::project_storage::load(&file, &cancel).unwrap();
        assert_eq!(loaded.document, d);
        assert_same_plan(
            &half,
            &prepare(&loaded.document, &cancel, |_, _| {}).unwrap(),
        );
        update_layer(&mut d, 0, |s| s.fill.pattern.set_scale_percent(100.));
        assert_same_plan(&base, &prepare(&d, &cancel, |_, _| {}).unwrap());
    }
}

#[test]
fn motif815_gap_inserts_space_without_stretching_or_cutting_across_tiles() {
    use crate::fill::{pattern::SvgTile, FillMethod};
    let cancel = AtomicBool::new(false);
    let svg = SvgTile::parse(
        br#"<svg viewBox="0 0 10 10"><path d="M0 5L10 5"/></svg>"#,
        &cancel,
    )
    .unwrap();
    let mut doc = Document::default();
    doc.add("Grid", Geometry::Rectangle, [0., 0.], [34., 34.]);
    update_layer(&mut doc, 0, |s| {
        s.mode = LayerMode::Fill;
        s.fill.method = FillMethod::Pattern;
        s.fill.angle_degrees = 0.;
        s.fill.pattern.svg = Some(svg);
        s.fill.pattern.gap_mm = 2.;
        assert_eq!(s.fill.pattern.pitch_mm(), 12.);
    });
    let plan = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert_export_matches_plan(&plan);
    assert!((plan.powered_length_mm - 90.).abs() < 1e-8);
    let mut lines = Vec::new();
    let mut from = [0, 0];
    for i in 0..plan.count {
        let m = plan.motion(i).unwrap();
        if m.kind == 1 {
            assert_eq!(from[1], m.end[1]);
            assert_eq!(from[0].abs_diff(m.end[0]), 10000);
            lines.push((
                from[0].min(m.end[0]),
                (doc.page_size()[1] * 1000.) as i32 - from[1],
            ));
        } else {
            assert_eq!(m.power, 0);
        }
        from = m.end;
    }
    lines.sort();
    assert_eq!(
        lines,
        vec![
            (0, 5000),
            (0, 17000),
            (0, 29000),
            (12000, 5000),
            (12000, 17000),
            (12000, 29000),
            (24000, 5000),
            (24000, 17000),
            (24000, 29000)
        ]
    );
    update_layer(&mut doc, 0, |s| {
        s.fill.pattern.set_scale_percent(150.);
        assert_eq!(s.fill.pattern.pitch_mm(), 17.);
    });
    let scaled = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert!((scaled.powered_length_mm - 60.).abs() < 1e-8);
    update_layer(&mut doc, 0, |s| s.fill.angle_degrees = 90.);
    let rotated = prepare(&doc, &cancel, |_, _| {}).unwrap();
    assert!((rotated.powered_length_mm - 60.).abs() < 1e-8);
    let mut from = [0, 0];
    for i in 0..rotated.count {
        let m = rotated.motion(i).unwrap();
        if m.kind == 1 {
            assert_eq!(from[0], m.end[0]);
        }
        from = m.end;
    }
}

#[test]
fn motif815_zero_gap_reads_old_tiles_and_invalid_gaps_fail_validation() {
    use crate::fill::{FillMethod, FillSettings};
    let mut settings = FillSettings {
        method: FillMethod::Pattern,
        ..Default::default()
    };
    settings.pattern = serde_json::from_str(r#"{"motif":"stars","size_mm":15.0}"#).unwrap();
    assert_eq!(settings.pattern.pitch_mm(), 15.);
    assert!(!serde_json::to_string(&settings).unwrap().contains("gap_mm"));
    for gap in [-0.1, 10_000.1, f64::INFINITY, f64::NAN] {
        settings.pattern.gap_mm = gap;
        assert!(settings.validate().is_err());
    }
}

#[test]
fn fluid842_automatic_scan_plans_a_thousand_disjoint_rectangles() {
    let mut doc = Document::default();
    update_layer(&mut doc, 0, |s| {
        s.set_mode(LayerMode::Fill).unwrap();
        s.fill.method = FillMethod::Scan;
        s.fill.spacing_mm = 0.1;
    });
    for i in 0..1000 {
        doc.add(
            "Tile",
            Geometry::Rectangle,
            [10. + 3. * (i % 40) as f64, 10. + 3. * (i / 40) as f64],
            [2., 2.],
        );
    }
    let before = doc.clone();
    let plan = prepare_with_optimization(
        &doc,
        path_optimization::OptimizationSettings {
            enabled: false,
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap();
    let marks = (0..plan.count)
        .filter(|&i| plan.motion(i).unwrap().power > 0)
        .count();
    assert_eq!(marks, 20000);
    assert_eq!(doc, before);
}

#[test]
fn quality873_offline_review_cannot_authorize_an_assumed_first_feed() {
    let profile = MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        policy: crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning,
        s_max: 1000,
        workspace_mm: [15., 15.],
    };
    let cancel = AtomicBool::new(false);
    let review = crate::gcode_import::review_bytes(
        b"G1 X-9 Y0 F100\n",
        &profile.external_import_profile(false),
        &cancel,
        |_, _| {},
    )
    .unwrap();
    assert!(admit_external_program(&review, &profile, false, &cancel).is_err());
}
