use super::*;
#[test]
fn custom_colors_are_never_inferred_and_explicit_resolution_is_idempotent() {
    let mut document = Document::default();
    document.layers[0].color = PaletteKey::Blue.display_rgb();
    assert_eq!(document.layers[0].palette_key, None);
    let custom = document.layers[0].clone();
    let id = document.resolve_palette_layer(PaletteKey::Blue).unwrap();
    assert_ne!(id, custom.id);
    assert_eq!(
        document.resolve_palette_layer(PaletteKey::Blue).unwrap(),
        id
    );
    assert_eq!(document.layers[0], custom);
    let keyed = document
        .layers
        .iter_mut()
        .find(|layer| layer.id == id)
        .unwrap();
    keyed.name = "Renamed processing layer".into();
    document.validate().unwrap();
    assert_eq!(
        document.resolve_palette_layer(PaletteKey::Blue).unwrap(),
        id
    );
}
#[test]
fn numeric_badges_do_not_change_with_layer_names_or_canonical_id_order() {
    let mut document = Document::default();
    let custom_id = document.layers[0].id;
    let custom_badge = document.layers[0].palette_label();
    assert_eq!(custom_badge, (u128::from(custom_id) + 30).to_string());
    document.layers[0].name = "Fine engraving".into();
    assert_eq!(document.layers[0].palette_label(), custom_badge);
    let red = document.resolve_palette_layer(PaletteKey::Red).unwrap();
    let layer = document
        .layers
        .iter_mut()
        .find(|layer| layer.id == red)
        .unwrap();
    layer.name = "Cut plywood".into();
    assert_eq!(layer.palette_label(), "02");
    let tool = document.resolve_palette_layer(PaletteKey::Tool1).unwrap();
    let layer = document
        .layers
        .iter_mut()
        .find(|layer| layer.id == tool)
        .unwrap();
    layer.name = "Reference marks".into();
    assert_eq!(layer.palette_label(), "T1");
    document.validate().unwrap();
    let mut last = Layer::default_line();
    last.id = u64::MAX;
    assert_eq!(
        last.palette_label(),
        (u128::from(u64::MAX) + 30).to_string()
    );
}

#[test]
fn canonical_color_and_job_uniqueness_are_validated() {
    let mut document = Document::default();
    let id = document.resolve_palette_layer(PaletteKey::Red).unwrap();
    let other = document.resolve_palette_layer(PaletteKey::Blue).unwrap();
    let mut invalid = document.clone();
    invalid
        .layers
        .iter_mut()
        .find(|layer| layer.id == id)
        .unwrap()
        .color = [1, 2, 3];
    assert!(invalid.validate().unwrap_err().contains("display color"));
    let mut invalid = document.clone();
    let duplicate = invalid
        .layers
        .iter_mut()
        .find(|layer| layer.id == other)
        .unwrap();
    duplicate.palette_key = Some(PaletteKey::Red);
    duplicate.color = PaletteKey::Red.display_rgb();
    assert!(invalid
        .validate()
        .unwrap_err()
        .contains("unique within a Job"));
    let job = document.add_job("Second Job").unwrap();
    document.active_job = job;
    document.active_page = document
        .pages
        .iter()
        .find(|page| page.job_id == job)
        .unwrap()
        .id;
    document.resolve_palette_layer(PaletteKey::Red).unwrap();
    document.validate().unwrap();
}
#[test]
fn schema_five_custom_colors_require_save_as_without_identity_inference() {
    let document = Document::default();
    let mut value = serde_json::to_value(&document).unwrap();
    value["version"] = serde_json::json!(5);
    let loaded = Document::load_legacy_bytes(
        &serde_json::to_vec(&value).unwrap(),
        PathBuf::from("old.spark"),
    )
    .unwrap();
    assert!(loaded.requires_save_as());
    assert!(loaded
        .layers
        .iter()
        .all(|layer| layer.palette_key.is_none()));
    assert_eq!(loaded.layers[0].color, document.layers[0].color);
    assert_eq!(loaded.upgraded_copy().unwrap().version, CURRENT_VERSION);
}

fn imported_source(index: usize) -> ImportedSource {
    ImportedSource {
        format: ImportedFormat::Svg,
        source_sha256: format!("{index:064x}"),
        element_id: Some(format!("element-{index}")),
        group_ids: vec![format!("group-{index}")],
    }
}

#[test]
fn schema10_contributors_roundtrip_and_canonicalize_stably() {
    let mut document = Document::default();
    document.add("Joined", Geometry::Rectangle, [1., 2.], [3., 4.]);
    let first = imported_source(1);
    let second = imported_source(2);
    document.objects[0]
        .set_imported_contributors([first.clone(), second.clone(), first.clone()])
        .unwrap();
    assert!(document.objects[0].imported_source.is_none());
    assert_eq!(
        document.objects[0].contributor_provenance,
        [first.clone(), second.clone()]
    );
    assert_eq!(
        document.objects[0].effective_imported_sources(),
        [first, second]
    );
    document.validate().unwrap();
    let bytes = serde_json::to_vec(&document).unwrap();
    let reopened = Document::load_legacy_bytes(&bytes, PathBuf::from("schema10.spark")).unwrap();
    assert_eq!(reopened, document);
}

#[test]
fn schema10_defaults_empty_multi_parent_membership_and_requires_save_as() {
    let mut document = Document::default();
    let source_id = document.add("Source", Geometry::Rectangle, [0., 0.], [2., 2.]);
    let proposal = crate::linked_artwork::create_in_document(
        &document,
        source_id,
        crate::linked_artwork::LinkKind::Clone,
        [5., 0.],
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    let mut value = serde_json::to_value(&proposal.document).unwrap();
    value["version"] = serde_json::json!(10);
    value["linked_artwork"][0]
        .as_object_mut()
        .unwrap()
        .remove("additional_source_ids");

    let loaded = Document::load_legacy_bytes(
        &serde_json::to_vec(&value).unwrap(),
        PathBuf::from("schema10-single-parent.spark"),
    )
    .unwrap();
    assert_eq!(loaded.version, 10);
    assert!(loaded.requires_save_as());
    assert!(loaded.linked_artwork[0].additional_source_ids.is_empty());
}

#[test]
fn schema10_rejects_multi_parent_clone_membership() {
    let mut document = Document::default();
    let source_id = document.add("First", Geometry::Rectangle, [0., 0.], [2., 2.]);
    let second_id = document.add("Second", Geometry::Rectangle, [4., 0.], [2., 2.]);
    let proposal = crate::linked_artwork::create_in_document(
        &document,
        source_id,
        crate::linked_artwork::LinkKind::Clone,
        [10., 0.],
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    let mut invalid = proposal.document;
    invalid.version = 10;
    invalid.linked_artwork[0].additional_source_ids = vec![second_id];
    assert!(invalid.validate().unwrap_err().contains("schema 11"));
}

#[test]
fn contributor_setter_is_atomic_and_validation_rejects_noncanonical_states() {
    let mut document = Document::default();
    document.add("Source", Geometry::Rectangle, [0., 0.], [2., 2.]);
    let object = &mut document.objects[0];
    object
        .set_imported_contributors([imported_source(1)])
        .unwrap();
    let before = object.clone();
    assert!(object
        .set_imported_contributors((0..=MAX_IMPORTED_CONTRIBUTORS).map(imported_source))
        .is_err());
    assert_eq!(*object, before);
    assert!(object
        .set_imported_contributors(std::iter::repeat_with(|| imported_source(1)))
        .unwrap_err()
        .contains("100,000"));
    assert_eq!(*object, before);

    let mut coexist = document.clone();
    coexist.objects[0].contributor_provenance = vec![imported_source(2), imported_source(3)];
    assert!(coexist.validate().unwrap_err().contains("cannot coexist"));
    let mut singleton = document.clone();
    singleton.objects[0].imported_source = None;
    singleton.objects[0].contributor_provenance = vec![imported_source(2)];
    assert!(singleton
        .validate()
        .unwrap_err()
        .contains("single imported contributor"));
    let mut duplicate = document.clone();
    duplicate.objects[0].imported_source = None;
    duplicate.objects[0].contributor_provenance = vec![imported_source(2), imported_source(2)];
    assert!(duplicate.validate().unwrap_err().contains("duplicates"));
}

#[test]
fn canonical_contributor_helper_stops_consuming_at_unique_limit() {
    let consumed = std::cell::Cell::new(0usize);
    let input = std::iter::from_fn(|| {
        let index = consumed.get();
        consumed.set(index + 1);
        Some(imported_source(index))
    });
    assert!(Object::canonical_imported_contributors(input)
        .unwrap_err()
        .contains("exceeds 1,000 sources"));
    assert_eq!(consumed.get(), MAX_IMPORTED_CONTRIBUTORS + 1);
}

#[test]
fn schema9_defaults_empty_contributors_and_requires_save_as() {
    let document = Document::default();
    let mut value = serde_json::to_value(&document).unwrap();
    value["version"] = serde_json::json!(9);
    for object in value["objects"].as_array_mut().unwrap() {
        object
            .as_object_mut()
            .unwrap()
            .remove("contributor_provenance");
    }
    let loaded = Document::load_legacy_bytes(
        &serde_json::to_vec(&value).unwrap(),
        PathBuf::from("schema9.spark"),
    )
    .unwrap();
    assert_eq!(loaded.version, 9);
    assert!(loaded.requires_save_as());
    assert!(loaded
        .objects
        .iter()
        .all(|object| object.contributor_provenance.is_empty()));

    let mut invalid = document.clone();
    invalid.version = 9;
    let id = invalid.add("Joined", Geometry::Rectangle, [0., 0.], [1., 1.]);
    invalid
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .unwrap()
        .set_imported_contributors([imported_source(1), imported_source(2)])
        .unwrap();
    assert!(invalid.validate().unwrap_err().contains("schema 10"));
}

#[test]
fn page_and_job_copies_preserve_contributor_provenance() {
    let mut document = Document::default();
    document.add("Joined", Geometry::Rectangle, [0., 0.], [2., 2.]);
    document.objects[0]
        .set_imported_contributors([imported_source(1), imported_source(2)])
        .unwrap();
    let expected = document.objects[0].contributor_provenance.clone();
    let page = document.active_page;
    let job = document.active_job;
    let copied_page = document
        .copy_page(
            page,
            job,
            "Copied Page",
            crate::job_layers::LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
    assert_eq!(
        document
            .objects
            .iter()
            .find(|object| object.location.is_page(copied_page))
            .unwrap()
            .contributor_provenance,
        expected
    );
    let copied_job = document.copy_job(job, "Copied Job").unwrap();
    assert!(document.objects.iter().any(|object| {
        document
            .pages
            .iter()
            .any(|page| page.job_id == copied_job && object.location.is_page(page.id))
            && object.contributor_provenance == expected
    }));
}

#[test]
fn schema11_defaults_artwork_policy_to_any_and_requires_save_as() {
    let mut document = Document::default();
    document.add("Legacy", Geometry::Rectangle, [5., 5.], [10., 10.]);
    let mut value = serde_json::to_value(&document).unwrap();
    value["version"] = serde_json::json!(11);
    for object in value["objects"].as_array_mut().unwrap() {
        object.as_object_mut().unwrap().remove("processing_policy");
    }
    let loaded = Document::load_legacy_bytes(
        &serde_json::to_vec(&value).unwrap(),
        PathBuf::from("schema11.spark"),
    )
    .unwrap();
    assert_eq!(loaded.version, 11);
    assert!(loaded.requires_save_as());
    assert_eq!(
        loaded.objects[0].processing_policy,
        ArtworkProcessingPolicy::Any
    );
}

#[test]
fn schema12_defaults_missing_policy_to_any_but_rejects_fill_only() {
    let mut document = Document::default();
    document.add("Legacy", Geometry::Rectangle, [5., 5.], [10., 10.]);
    let mut value = serde_json::to_value(&document).unwrap();
    value["version"] = serde_json::json!(12);
    value["objects"][0]
        .as_object_mut()
        .unwrap()
        .remove("processing_policy");
    let loaded = Document::load_legacy_bytes(
        &serde_json::to_vec(&value).unwrap(),
        PathBuf::from("schema12.spark"),
    )
    .unwrap();
    assert_eq!(loaded.version, 12);
    assert!(loaded.requires_save_as());
    assert_eq!(
        loaded.objects[0].processing_policy,
        ArtworkProcessingPolicy::Any
    );

    value["objects"][0]["processing_policy"] = serde_json::json!("fill_only");
    let error = Document::load_legacy_bytes(
        &serde_json::to_vec(&value).unwrap(),
        PathBuf::from("invalid-schema12-fill-only.spark"),
    )
    .unwrap_err();
    assert!(error.contains("schema 13"));
}

#[test]
fn line_only_assignment_and_program_replacement_are_atomic() {
    let mut document = Document::default();
    let id = document.add("Vector", Geometry::Rectangle, [5., 5.], [10., 10.]);
    document
        .set_processing_policy(&[id], ArtworkProcessingPolicy::LineOnly)
        .unwrap();
    let before_next_stage = document.next_stage_id;
    let before_stage_count = document.layers[0].program.stages().len();
    let mut fill_recipe = StageRecipe::line(500., 30.);
    fill_recipe.mode = LayerMode::Fill;
    assert!(document
        .add_processing_stage(DEFAULT_LAYER_ID, 1, "Fill", fill_recipe)
        .is_err());
    assert_eq!(document.next_stage_id, before_next_stage);
    assert_eq!(
        document.layers[0].program.stages().len(),
        before_stage_count
    );
    let before_layer = document.objects[0].layer_id;
    let image_layer = document
        .add_layer("Image", [120, 20, 20], LayerMode::Image, 1_000., 20.)
        .unwrap();
    assert!(document.assign_layer(&[id], image_layer).is_err());
    assert_eq!(document.objects[0].layer_id, before_layer);

    let before_program = document.layers[0].program.clone();
    let mut fill = before_program.stages()[0].clone();
    fill.recipe.mode = LayerMode::Fill;
    let replacement = ProcessingProgram::single(fill).unwrap();
    assert!(document
        .replace_layer_program(DEFAULT_LAYER_ID, replacement)
        .is_err());
    assert_eq!(document.layers[0].program, before_program);
}

#[test]
fn fill_only_assignment_and_all_program_edits_are_atomic() {
    let mut document = Document::default();
    let id = document.add("Region", Geometry::Rectangle, [5., 5.], [10., 10.]);
    document.unassign_processing(&[id]).unwrap();
    document
        .set_processing_policy(&[id], ArtworkProcessingPolicy::FillOnly)
        .unwrap();
    let fill_layer = document
        .add_layer("Fill", [120, 20, 20], LayerMode::Fill, 1_000., 20.)
        .unwrap();
    document.assign_layer(&[id], fill_layer).unwrap();
    let mut second_fill = StageRecipe::line(700., 15.);
    second_fill.mode = LayerMode::Fill;
    document
        .add_processing_stage(fill_layer, 1, "Second Fill", second_fill)
        .unwrap();
    let accepted = document.clone();

    assert!(document.assign_layer(&[id], DEFAULT_LAYER_ID).is_err());
    assert_eq!(document.objects[0].layer_id, fill_layer);

    let before_next_stage = document.next_stage_id;
    assert!(document
        .add_processing_stage(fill_layer, 1, "Disabled Line", StageRecipe::line(500., 0.),)
        .is_err());
    assert_eq!(document.next_stage_id, before_next_stage);
    assert_eq!(document.layers, accepted.layers);

    let stage = document.layer(fill_layer).unwrap().program.stages()[1].clone();
    let mut incompatible = stage.clone();
    incompatible.enabled = false;
    incompatible.recipe.mode = LayerMode::Line;
    assert!(document
        .replace_processing_stage(fill_layer, incompatible)
        .is_err());
    assert_eq!(document.layers, accepted.layers);

    let mut line = document.layer(fill_layer).unwrap().program.stages()[0].clone();
    line.recipe.mode = LayerMode::Line;
    let incompatible = ProcessingProgram::single(line).unwrap();
    assert!(document
        .replace_layer_program(fill_layer, incompatible)
        .is_err());
    assert_eq!(document.layers, accepted.layers);
    assert_eq!(document.objects, accepted.objects);
}

#[test]
fn reference_only_policy_clears_and_permanently_rejects_assignment() {
    let mut document = Document::default();
    let id = document.add("Reference", Geometry::Ellipse, [5., 5.], [10., 10.]);
    document
        .set_processing_policy(&[id], ArtworkProcessingPolicy::ReferenceOnly)
        .unwrap();
    assert!(!document.objects[0].processing_assigned);
    assert!(document.assign_layer(&[id], DEFAULT_LAYER_ID).is_err());
    assert!(!document.objects[0].processing_assigned);
    document.objects[0].processing_assigned = true;
    assert!(document.validate().is_err());
}
