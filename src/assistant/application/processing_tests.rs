use super::*;
use crate::commands::processing::{layer_version, Edit};
use crate::document::{Geometry, History};

fn step(document: &Document, edit: Edit) -> ApplicationStep {
    ApplicationStep::EditProcessing {
        layer: EntityRef::Id(document.layers[0].id),
        layer_sha256: layer_version(&document.layers[0]).unwrap(),
        edit,
    }
}
fn run(document: &Document, edit: Edit) -> ApplicationProposal {
    let operation = step(document, edit);
    assert!(operation.requires_review());
    assert!(!operation.allows_artwork_removal());
    prepare(document, &[operation], &AtomicBool::new(false), None).unwrap()
}
fn update(stage_id: u64) -> Edit {
    Edit::UpdateStage {
        stage_id,
        name: None,
        enabled: None,
        speed_mm_min: Some(725.),
        power_percent: None,
        passes: None,
        sample_interval_mm: None,
    }
}

#[test]
fn processing_scalar_update_preserves_native_nested_settings_links_peers_and_exact_history() {
    let mut source = Document::default();
    source.add("Preserved", Geometry::Rectangle, [17., 23.], [13., 29.]);
    let id = source.layers[0].id;
    let mut stage = source.layers[0].program.stages()[0].clone();
    stage.recipe.cut.kerf_offset_mm = 0.18;
    let stage_id = stage.id;
    source.replace_processing_stage(id, stage).unwrap();
    let link = crate::material_contract::MaterialFamilyLink {
        library_id: crate::material_contract::LibraryId::new("wood").unwrap(),
        recipe_id: crate::material_contract::RecipeId::new("plywood").unwrap(),
        applied_fingerprint: [71; 32],
    };
    source.layers[0].material_links.vector = Some(link);
    source.validate().unwrap();
    let before = source.clone();
    let proposal = run(&source, update(stage_id));
    let mut expected = before.clone();
    let mut expected_stage = expected.layers[0].program.stages()[0].clone();
    expected_stage.recipe.speed_mm_min = 725.;
    expected
        .replace_processing_stage(id, expected_stage)
        .unwrap();
    assert_eq!(proposal.document, expected);
    assert_eq!(source, before);
    assert_eq!(proposal.notices[0].code, "processing.settings_changed");
    let mut history = History::default();
    history.record(before.clone(), &expected);
    let mut live = expected.clone();
    history.undo(&mut live);
    assert_eq!(live, before);
    history.redo(&mut live);
    assert_eq!(live, expected);
}

#[test]
fn processing_stage_lifecycle_uses_native_ids_and_preserves_other_document_state() {
    let source = Document::default();
    let id = source.layers[0].id;
    let stage = source.layers[0].program.stages()[0].clone();
    let recipe_json = serde_json::to_string(&stage.recipe).unwrap();
    let inserted = run(
        &source,
        Edit::InsertStage {
            index: 1,
            name: "Second".into(),
            recipe_json,
        },
    );
    let created = inserted.document.layers[0].program.stages()[1].id;
    assert!(created >= source.next_stage_id);
    assert!(inserted.notices[0].message.contains(&created.to_string()));
    let duplicated = run(
        &inserted.document,
        Edit::DuplicateStage { stage_id: stage.id },
    );
    assert_eq!(duplicated.document.layers[0].program.stages().len(), 3);
    let moved = run(
        &duplicated.document,
        Edit::MoveStage {
            stage_id: created,
            index: 0,
        },
    );
    assert_eq!(moved.document.layers[0].program.stages()[0].id, created);
    let repeated = run(&moved.document, Edit::GlobalPasses { passes: 4 });
    assert_eq!(repeated.document.layers[0].program.global_passes(), 4);
    let disabled = run(
        &repeated.document,
        Edit::UpdateStage {
            stage_id: created,
            name: None,
            enabled: Some(false),
            speed_mm_min: None,
            power_percent: None,
            passes: None,
            sample_interval_mm: None,
        },
    );
    assert!(
        !disabled.document.layers[0]
            .program
            .stage(created)
            .unwrap()
            .enabled
    );
    let removed = run(&disabled.document, Edit::RemoveStage { stage_id: created });
    assert!(removed.document.layers[0].program.stage(created).is_none());
    let after = &removed.document;
    assert_eq!(after.jobs, source.jobs);
    assert_eq!(after.pages, source.pages);
    assert_eq!(after.objects, source.objects);
    assert_eq!(after.groups, source.groups);
    assert_eq!(&after.layers[1..], &source.layers[1..]);
    assert_eq!(after.layers[0].id, id);
    after.validate().unwrap();
}

#[test]
fn processing_complete_json_rejects_missing_nested_defaults_and_forged_stage_ids() {
    let source = Document::default();
    let mut value = serde_json::to_value(&source.layers[0].program).unwrap();
    value["stages"][0]["recipe"]["power_percent"] = serde_json::json!(31.);
    let replaced = run(
        &source,
        Edit::ReplaceProgram {
            program_json: value.to_string(),
        },
    );
    assert_eq!(
        replaced.document.layers[0].program.primary().power_percent,
        31.
    );
    let mut omitted = value.clone();
    omitted["stages"][0]["recipe"]
        .as_object_mut()
        .unwrap()
        .remove("cut");
    let mut forged = value.clone();
    forged["stages"][0]["id"] = serde_json::json!(source.next_stage_id);
    for data in [omitted, forged] {
        assert!(prepare(
            &source,
            &[step(
                &source,
                Edit::ReplaceProgram {
                    program_json: data.to_string()
                }
            )],
            &AtomicBool::new(false),
            None
        )
        .is_err());
    }
    let mut missing_nested = value;
    missing_nested["stages"][0]["recipe"]["cut"]
        .as_object_mut()
        .unwrap()
        .remove("kerf_offset_mm");
    assert!(prepare(
        &source,
        &[step(
            &source,
            Edit::ReplaceProgram {
                program_json: missing_nested.to_string()
            }
        )],
        &AtomicBool::new(false),
        None
    )
    .is_err());
}

#[test]
fn processing_stale_private_second_step_invalid_policy_and_cancel_publish_nothing() {
    let source = Document::default();
    let before = source.clone();
    let stage_id = source.layers[0].program.stages()[0].id;
    let first = step(&source, Edit::GlobalPasses { passes: 2 });
    let second = step(&source, update(stage_id));
    assert!(prepare(&source, &[first, second], &AtomicBool::new(false), None).is_err());
    assert!(prepare(
        &source,
        &[step(&source, update(stage_id))],
        &AtomicBool::new(true),
        None
    )
    .is_err());
    assert!(prepare(
        &source,
        &[step(&source, Edit::RemoveStage { stage_id })],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert!(prepare(
        &source,
        &[step(&source, Edit::GlobalPasses { passes: 0 })],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(source, before);
    let schema = crate::assistant::chat_schema::reply_schema();
    assert!(schema.to_string().contains("edit_processing"));
    assert_eq!(
        super::capabilities::operation_family("edit_processing"),
        Some("processing")
    );
    assert!(super::capabilities::get("processing").unwrap().available);
}

#[test]
fn processing_policy_and_lazy_schema_keep_native_authority() {
    let mut source = Document::default();
    let object = source.add(
        "Line-only output",
        Geometry::Rectangle,
        [0., 0.],
        [10., 10.],
    );
    source
        .objects
        .iter_mut()
        .find(|value| value.id == object)
        .unwrap()
        .processing_policy = crate::document::ArtworkProcessingPolicy::LineOnly;
    source.validate().unwrap();
    let before = source.clone();
    let mut program = serde_json::to_value(&source.layers[0].program).unwrap();
    program["stages"][0]["recipe"]["mode"] = serde_json::json!("Fill");
    assert!(prepare(
        &source,
        &[step(
            &source,
            Edit::ReplaceProgram {
                program_json: program.to_string()
            }
        )],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let stage_id = source.layers[0].program.stages()[0].id;
    let disable = Edit::UpdateStage {
        stage_id,
        name: None,
        enabled: Some(false),
        speed_mm_min: None,
        power_percent: None,
        passes: None,
        sample_interval_mm: None,
    };
    assert!(prepare(
        &source,
        &[step(&source, disable)],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(source, before);
    let mut scope = crate::assistant::chat_context::SchemaScope::probe();
    assert!(!scope.schema().to_string().contains("edit_processing"));
    scope.enable("processing").unwrap();
    assert!(scope.schema().to_string().contains("edit_processing"));
    let read = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Capabilities,
        target: None,
        query: "processing".into(),
        offset: 0,
        limit: 100,
    };
    let actual = super::read::capture(
        &source,
        &read,
        &crate::symbols::SymbolCatalog::builtins(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(actual["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        actual["items"][0]["schema"]["properties"]["kind"]["enum"][0],
        "edit_processing"
    );
    let decoded: ApplicationStep =
        serde_json::from_value(serde_json::to_value(step(&source, update(stage_id))).unwrap())
            .unwrap();
    assert!(decoded.requires_review());
}

#[test]
fn processing_optional_image_tone_requires_preservation_or_explicit_clear() {
    let mut source = Document::default();
    let id = source.layers[0].id;
    let mut stage = source.layers[0].program.stages()[0].clone();
    stage.recipe.set_mode(LayerMode::Image).unwrap();
    stage.recipe.image_tone = Some(crate::image_tools::ToneSettings::default());
    source.replace_processing_stage(id, stage).unwrap();
    source.validate().unwrap();
    let before = source.clone();
    let mut program = serde_json::to_value(&source.layers[0].program).unwrap();
    program["stages"][0]["recipe"]
        .as_object_mut()
        .unwrap()
        .remove("image_tone");
    assert!(prepare(
        &source,
        &[step(
            &source,
            Edit::ReplaceProgram {
                program_json: program.to_string()
            }
        )],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(source, before);
    program["stages"][0]["recipe"]["image_tone"] = serde_json::Value::Null;
    let cleared = run(
        &source,
        Edit::ReplaceProgram {
            program_json: program.to_string(),
        },
    );
    assert_eq!(
        cleared.document.layers[0].program.primary().image_tone,
        None
    );
    assert_eq!(source, before);
}
