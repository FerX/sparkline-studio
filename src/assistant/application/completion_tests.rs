//! Independent native outcome checks shared by source and real-provider fixtures.
use super::*;
use crate::commands::processing::{layer_version, Edit};
use crate::document::{ArtworkProcessingPolicy, Geometry, History, Op, StageRecipe};
use kurbo::PathEl;

pub(crate) struct Fixture {
    pub document: Document,
    pub workpiece: u64,
    pub polyline: u64,
    pub source_layer: u64,
    pub target_layer: u64,
    pub peer: u64,
}

pub(crate) fn fixture() -> Fixture {
    let mut document = Document::default();
    let source_layer = document.layers[0].id;
    document
        .layers
        .iter_mut()
        .find(|layer| layer.id == source_layer)
        .unwrap()
        .name = "Program source".into();
    let mut stage = document.layers[0].program.stages()[0].clone();
    stage.name = "Source fill".into();
    stage.recipe.mode = LayerMode::Fill;
    stage.recipe.fill.angle_degrees = 27.25;
    stage.recipe.fill.spacing_mm = 0.23;
    document
        .replace_processing_stage(source_layer, stage)
        .unwrap();
    let mut line = StageRecipe::line(543.25, 31.5);
    line.passes = 4;
    line.sample_interval_mm = 0.17;
    line.cut.kerf_offset_mm = 0.071;
    document
        .add_processing_stage(source_layer, 1, "Source line", line)
        .unwrap();
    let program = document
        .layer(source_layer)
        .unwrap()
        .program
        .with_global_passes(3)
        .unwrap();
    document
        .replace_layer_program(source_layer, program)
        .unwrap();
    let target_layer = document
        .add_layer("Program target", [23, 47, 91], LayerMode::Line, 1200., 25.)
        .unwrap();
    let workpiece = document.add("Workpiece", Geometry::Rectangle, [10., 20.], [30., 40.]);
    document.assign_layer(&[workpiece], target_layer).unwrap();
    document
        .set_processing_policy(&[workpiece], ArtworkProcessingPolicy::LineOnly)
        .unwrap();
    let polyline = document.add(
        "Polyline",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([0.5, 1.]), Op::L([1., 0.])],
        },
        [60., 30.],
        [40., 30.],
    );
    document.assign_layer(&[polyline], source_layer).unwrap();
    let object = document
        .objects
        .iter_mut()
        .find(|o| o.id == polyline)
        .unwrap();
    object.placement = object
        .placement
        .rotate_about_world(18_f64.to_radians(), object.bounds().center())
        .unwrap();
    let peer = document.add(
        "Preserved peer",
        Geometry::Ellipse,
        [200., 180.],
        [10., 15.],
    );
    document.assign_layer(&[peer], source_layer).unwrap();
    document.validate().unwrap();
    Fixture {
        document,
        workpiece,
        polyline,
        source_layer,
        target_layer,
        peer,
    }
}

pub(crate) fn operations(f: &Fixture) -> Vec<ApplicationStep> {
    vec![
        ApplicationStep::Artwork {
            actions: vec![
                DirectAction::UnassignProcessing {
                    object_ids: vec![f.workpiece],
                },
                DirectAction::ConvertPolylineToSmoothCurve {
                    object_ids: vec![f.polyline],
                },
            ],
        },
        ApplicationStep::EditProcessing {
            layer: EntityRef::Id(f.target_layer),
            layer_sha256: layer_version(f.document.layer(f.target_layer).unwrap()).unwrap(),
            edit: Edit::CopyFromLayer {
                source_layer_id: f.source_layer,
                source_layer_sha256: layer_version(f.document.layer(f.source_layer).unwrap())
                    .unwrap(),
            },
        },
    ]
}

pub(crate) fn outcome(before: &Document, after: &Document) -> bool {
    let find = |name: &str| before.objects.iter().find(|o| o.name == name);
    let Some(workpiece) = find("Workpiece") else {
        return false;
    };
    let Some(polyline) = find("Polyline") else {
        return false;
    };
    let Some(actual_workpiece) = after.objects.iter().find(|o| o.id == workpiece.id) else {
        return false;
    };
    let Some(converted) = after.objects.iter().find(|o| o.id == polyline.id) else {
        return false;
    };
    let Some(source) = before.layers.iter().find(|l| l.name == "Program source") else {
        return false;
    };
    let Some(target) = before.layers.iter().find(|l| l.name == "Program target") else {
        return false;
    };
    let Some(actual_target) = after.layer(target.id) else {
        return false;
    };
    if actual_workpiece.processing_assigned
        || !actual_workpiece.visible
        || actual_target.program.global_passes() != source.program.global_passes()
        || actual_target.program.stages().len() != source.program.stages().len()
    {
        return false;
    }
    for (index, (actual, expected)) in actual_target
        .program
        .stages()
        .iter()
        .zip(source.program.stages())
        .enumerate()
    {
        if actual.id != before.next_stage_id + index as u64
            || actual.name != expected.name
            || actual.enabled != expected.enabled
            || actual.recipe != expected.recipe
        {
            return false;
        }
    }
    let Ok(reference) = crate::commands::propose(
        before,
        &[polyline.id],
        crate::commands::ArtworkCommand::ConvertPolylineToSmoothCurve,
    ) else {
        return false;
    };
    if reference
        .document
        .objects
        .iter()
        .find(|object| object.id == polyline.id)
        != Some(converted)
    {
        return false;
    }
    let anchors: Vec<_> = polyline
        .local_path()
        .elements()
        .iter()
        .filter_map(|e| match e {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => Some(*p),
            _ => None,
        })
        .collect();
    let path = converted.local_path();
    if path
        .elements()
        .iter()
        .any(|e| matches!(e, PathEl::LineTo(_) | PathEl::ClosePath))
    {
        return false;
    }
    let endpoints: Vec<_> = path
        .elements()
        .iter()
        .filter_map(|e| match e {
            PathEl::MoveTo(p) | PathEl::CurveTo(_, _, p) => Some(*p),
            _ => None,
        })
        .collect();
    if endpoints.len() != anchors.len()
        || endpoints
            .iter()
            .zip(anchors)
            .any(|(a, b)| a.distance(b) > 1e-9)
    {
        return false;
    }
    let mut normalized = after.clone();
    normalized.next_stage_id = before.next_stage_id;
    normalized
        .layers
        .iter_mut()
        .find(|l| l.id == target.id)
        .unwrap()
        .program = target.program.clone();
    normalized
        .objects
        .iter_mut()
        .find(|o| o.id == workpiece.id)
        .unwrap()
        .processing_assigned = workpiece.processing_assigned;
    let object = normalized
        .objects
        .iter_mut()
        .find(|o| o.id == polyline.id)
        .unwrap();
    object.geometry = polyline.geometry.clone();
    object.origin = polyline.origin;
    object.size = polyline.size;
    object.content_source = polyline.content_source.clone();
    object.snap_centers = polyline.snap_centers.clone();
    // Every other field, including pose, policies, sources, peers, layers and Pages, is exact.
    normalized == *before
        && after.next_stage_id == before.next_stage_id + source.program.stages().len() as u64
}

#[test]
fn native_mixed_actions_copy_complete_program_and_preserve_one_exact_history() {
    let f = fixture();
    let before = f.document.clone();
    let prepared = prepare(&before, &operations(&f), &AtomicBool::new(false), None).unwrap();
    assert!(outcome(&before, &prepared.document));
    assert_eq!(f.document, before);
    assert!(!outcome(&before, &before));
    let mut wrong = prepared.document.clone();
    wrong
        .objects
        .iter_mut()
        .find(|o| o.id == f.peer)
        .unwrap()
        .origin[0] += 1.;
    assert!(!outcome(&before, &wrong));
    let mut history = History::default();
    history.record(before.clone(), &prepared.document);
    assert_eq!(history.undo.len(), 1);
    let mut live = prepared.document.clone();
    history.undo(&mut live);
    assert_eq!(live, before);
    history.redo(&mut live);
    assert_eq!(live, prepared.document);
}

#[test]
fn native_actions_stale_policy_invalid_and_cancelled_batches_are_atomic() {
    let f = fixture();
    let before = f.document.clone();
    let steps = operations(&f);
    // Fill copy is forbidden until native unassignment removes the LineOnly dependency.
    assert!(prepare(&before, &steps[1..], &AtomicBool::new(false), None).is_err());
    assert!(prepare(&before, &steps, &AtomicBool::new(true), None).is_err());
    let mut bad = steps.clone();
    if let ApplicationStep::EditProcessing {
        edit: Edit::CopyFromLayer {
            source_layer_sha256,
            ..
        },
        ..
    } = &mut bad[1]
    {
        *source_layer_sha256 = "0".repeat(64);
    }
    assert!(prepare(&before, &bad, &AtomicBool::new(false), None).is_err());
    bad = steps.clone();
    bad.push(ApplicationStep::Artwork {
        actions: vec![DirectAction::UnassignProcessing {
            object_ids: vec![u64::MAX],
        }],
    });
    assert!(prepare(&before, &bad, &AtomicBool::new(false), None).is_err());
    let mut overflow = before.clone();
    overflow.next_stage_id = u64::MAX;
    let overflow_steps = operations(&Fixture {
        document: overflow.clone(),
        ..f
    });
    // Program IDs cannot overflow even after earlier private artwork changes.
    assert!(prepare(&overflow, &overflow_steps, &AtomicBool::new(false), None).is_err());
    assert_eq!(before, fixture().document);
}

#[test]
fn new_native_action_wire_is_strict_and_portable_copy_noop_keeps_stage_ids() {
    let f = fixture();
    for step in operations(&f) {
        let data = serde_json::to_value(&step).unwrap();
        assert_eq!(
            serde_json::from_value::<ApplicationStep>(data.clone()).unwrap(),
            step
        );
        let mut invalid = data;
        invalid["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ApplicationStep>(invalid).is_err());
    }
    let program = &f.document.layer(f.source_layer).unwrap().program;
    let noop = crate::commands::processing::portable::paste_program(
        &f.document,
        f.source_layer,
        program,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(noop, f.document);
    let mut duplicate = operations(&f);
    duplicate[0] = ApplicationStep::Artwork {
        actions: vec![DirectAction::UnassignProcessing {
            object_ids: vec![f.workpiece, f.workpiece],
        }],
    };
    assert!(prepare(&f.document, &duplicate, &AtomicBool::new(false), None).is_err());
}

#[test]
#[ignore = "Requires pinned real Python worker"]
fn real_python_composes_native_actions_and_complete_program_with_local_reads() {
    let worker = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").expect("Explicit built worker required"),
    );
    let f = fixture();
    let script = r#"
for family in ['boxes', 'nesting', 'series']:
    app.read(family)
app.read('effects', query='$POLYLINE')
source = app.read('processing', query='$SOURCE')['layer_sha256']
target = app.read('processing', query='$TARGET')['layer_sha256']
app.apply([
    {'kind':'artwork', 'actions':[
        {'kind':'unassign_processing', 'object_ids':[$WORKPIECE]},
        {'kind':'convert_polyline_to_smooth_curve', 'object_ids':[$POLYLINE]}
    ]},
    {'kind':'edit_processing', 'layer':$TARGET, 'layer_sha256':target,
     'edit':{'kind':'copy_from_layer','source_layer_id':$SOURCE,'source_layer_sha256':source}}
])
"#
    .replace("$SOURCE", &f.source_layer.to_string())
    .replace("$TARGET", &f.target_layer.to_string())
    .replace("$WORKPIECE", &f.workpiece.to_string())
    .replace("$POLYLINE", &f.polyline.to_string());
    let prepared = crate::assistant::python::prepare(
        &worker,
        &script,
        &f.document,
        1,
        &[],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert!(outcome(&f.document, &prepared.document));
    let failing = format!("{script}\nassert False, 'late failure'\n");
    assert!(crate::assistant::python::prepare(
        &worker,
        &failing,
        &f.document,
        1,
        &[],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(f.document, fixture().document);
}

#[test]
fn portable_copy_rejects_native_tool_layers_and_stale_target_versions() {
    let f = fixture();
    let mut source = f.document.clone();
    let tool = source
        .resolve_palette_layer(crate::palette::PaletteKey::Tool1)
        .unwrap();
    source.validate().unwrap();
    let before = source.clone();
    assert!(crate::commands::processing::portable::paste_program(
        &source,
        tool,
        &source.layer(f.source_layer).unwrap().program,
        &AtomicBool::new(false)
    )
    .is_err());
    let from_tool = ApplicationStep::EditProcessing {
        layer: EntityRef::Id(f.target_layer),
        layer_sha256: layer_version(source.layer(f.target_layer).unwrap()).unwrap(),
        edit: Edit::CopyFromLayer {
            source_layer_id: tool,
            source_layer_sha256: layer_version(source.layer(tool).unwrap()).unwrap(),
        },
    };
    assert!(prepare(&source, &[from_tool], &AtomicBool::new(false), None).is_err());
    let mut steps = operations(&f);
    if let ApplicationStep::EditProcessing { layer_sha256, .. } = &mut steps[1] {
        *layer_sha256 = "0".repeat(64);
    }
    assert!(prepare(&source, &steps, &AtomicBool::new(false), None).is_err());
    assert_eq!(source, before);
}

#[test]
#[ignore = "Explicit authored fixture for one isolated native walkthrough"]
fn prepare_native_completion_fixture() {
    let root = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_AI_COMPLETION_FIXTURE_DIR")
            .expect("Explicit fresh fixture directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    let f = fixture();
    let prepared = prepare(&f.document, &operations(&f), &AtomicBool::new(false), None).unwrap();
    assert!(outcome(&f.document, &prepared.document));
    let saved = crate::project_storage::save(
        &f.document,
        &root.join("fixture.spark"),
        None,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(saved.document, f.document);
    for (name, document) in [
        ("baseline.json", &f.document),
        ("expected.json", &prepared.document),
    ] {
        std::fs::write(
            root.join(name),
            serde_json::to_vec_pretty(document).unwrap(),
        )
        .unwrap();
    }
    std::fs::write(root.join("prompt.txt"), "Make these changes as one undoable operation: remove the processing assignment from Workpiece while leaving it visible; convert Polyline to a smooth interpolating curve with the native command; copy the complete program from Program source to Program target, retaining every stage and global pass. Preserve other objects, positions, layer colors and identities. Do not create artwork copies.").unwrap();
}
