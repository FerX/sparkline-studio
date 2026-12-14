use super::*;
use crate::material_contract::{LibraryId, MaterialFamilyLink, RecipeId};

#[test]
fn image_override_requires_explicit_project_upgrade() {
    let mut doc = Document::default();
    let layer = doc.layers.iter_mut().next().unwrap();
    layer
        .update_primary_stage(|r| {
            r.mode = LayerMode::Image;
            r.image_tone = Some(crate::image_tools::ToneSettings::default());
        })
        .unwrap();
    // The retained default artwork is a vector; no processing assignment is claimed.
    for object in &mut doc.objects {
        object.processing_assigned = false;
    }
    doc.version = 17;
    assert!(doc.validate().unwrap_err().contains("schema 18"));
    doc.version = CURRENT_VERSION;
    doc.validate().unwrap();
    let restored: Document = serde_json::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(
        restored.layers[0].program.primary().image_tone,
        Some(crate::image_tools::ToneSettings::default())
    );
}

#[test]
fn layer_display_mask_preserves_sources_and_roundtrips() {
    let mut doc = Document::default();
    doc.add("Shown", Geometry::Rectangle, [10., 10.], [20., 20.]);
    doc.add(
        "Individually hidden",
        Geometry::Ellipse,
        [40., 10.],
        [20., 20.],
    );
    doc.objects[1].visible = false;
    doc.objects[0].processing_assigned = false;
    let original = doc.objects.clone();
    let layer = doc.active_layer_id();
    doc.set_layer_visibility(layer, false).unwrap();
    assert!(doc.objects.iter().all(|o| !doc.artwork_visible(o)));
    assert!(doc.layer(layer).unwrap().enabled);
    assert_eq!(doc.objects, original);
    let encoded = serde_json::to_vec(&doc).unwrap();
    let mut restored: Document = serde_json::from_slice(&encoded).unwrap();
    restored.validate().unwrap();
    assert_eq!(restored, doc);
    restored.set_layer_visibility(layer, true).unwrap();
    assert!(restored.artwork_visible(&restored.objects[0]));
    assert!(!restored.artwork_visible(&restored.objects[1]));
    assert_eq!(restored.objects, original);
    let other_job = restored.add_job("Other Job").unwrap();
    assert_ne!(other_job, doc.active_job);
    let before = restored.clone();
    assert!(restored.set_layer_visibility(layer, false).is_err());
    assert_eq!(restored, before);
}

#[test]
fn old_layer_defaults_to_shown_and_cannot_store_hidden_mask() {
    let mut value = serde_json::to_value(Document::default()).unwrap();
    value["version"] = 13.into();
    value["layers"][0]
        .as_object_mut()
        .unwrap()
        .remove("view_enabled");
    let mut doc: Document = serde_json::from_value(value).unwrap();
    doc.validate().unwrap();
    assert!(doc.layers[0].view_enabled);
    assert!(doc.requires_save_as());
    let original = doc.clone();
    assert!(doc
        .set_layer_visibility(doc.active_layer_id(), false)
        .is_err());
    assert_eq!(doc, original);
    doc.layers[0].view_enabled = false;
    assert!(doc.validate().unwrap_err().contains("schema 14"));
}

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "sparkline-{label}-{}-{}.spark",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn image_bytes(document: &Document) -> Arc<Vec<u8>> {
    document
        .objects
        .iter()
        .find_map(|object| match &object.geometry {
            Geometry::Image { rgba, .. } => Some(Arc::clone(rgba)),
            _ => None,
        })
        .unwrap()
}

#[test]
fn defaults_and_layer_assignment_are_atomic() {
    let mut document = Document::demo();
    assert_eq!(document.version, CURRENT_VERSION);
    assert_eq!(document.page_size(), [300., 220.]);
    assert!(document
        .objects
        .iter()
        .all(|object| object.location.is_page(DEFAULT_PAGE_ID)));
    assert_eq!(document.layers[0].id, DEFAULT_LAYER_ID);
    assert_eq!(document.layers[0].sample_interval_mm, 0.1);
    let image = document
        .add_layer("C02", [225, 180, 40], LayerMode::Image, 1_500., 35.)
        .unwrap();
    assert_eq!(image, 2);
    document.assign_layer(&[1, 2], image).unwrap();
    assert_eq!(document.objects[0].layer_id, image);
    assert_eq!(document.objects[1].layer_id, image);

    let before = document.clone();
    assert!(document
        .assign_layer(&[1, 99_999], DEFAULT_LAYER_ID)
        .is_err());
    assert_eq!(document, before);
    assert!(document.remove_layer(image).is_err());
    assert_eq!(document, before);
    assert!(document.layers[1]
        .update_primary_stage(|stage| stage.sample_interval_mm = 0.)
        .is_err());
    assert_eq!(document, before);
    document.validate().unwrap();
}

#[test]
fn schema_five_without_material_links_defaults_to_independent_layers() {
    let document = Document::default();
    let mut value = serde_json::to_value(&document).unwrap();
    value["layers"][0]
        .as_object_mut()
        .unwrap()
        .remove("material_links");
    let reopened: Document = serde_json::from_value(value).unwrap();
    assert!(reopened.layers[0].material_links.is_empty());
    reopened.validate().unwrap();
}

#[test]
fn schema_five_material_links_roundtrip_without_becoming_execution_authority() {
    let mut document = Document::default();
    let link = MaterialFamilyLink {
        library_id: LibraryId::new("workshop").unwrap(),
        recipe_id: RecipeId::new("birch-cut").unwrap(),
        applied_fingerprint: [19; 32],
    };
    document.layers[0].material_links.vector = Some(link.clone());
    let bytes = serde_json::to_vec(&document).unwrap();
    let reopened: Document = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reopened.layers[0].material_links.vector, Some(link));
    assert_eq!(reopened.layers[0].program, document.layers[0].program);
    reopened.validate().unwrap();
}

#[test]
fn a_material_link_without_its_processing_family_is_rejected() {
    let mut document = Document::default();
    document.layers[0].material_links.image = Some(MaterialFamilyLink {
        library_id: LibraryId::new("library").unwrap(),
        recipe_id: RecipeId::new("image").unwrap(),
        applied_fingerprint: [0; 32],
    });
    assert!(document
        .validate()
        .unwrap_err()
        .contains("Image material link"));
}

#[test]
fn pages_assign_new_artwork_and_switch_active_iteration() {
    let mut document = Document::default();
    let second = document
        .add_page(DEFAULT_JOB_ID, "Page 2", [400., 300.], [320., 0.])
        .unwrap();
    document.set_active_page(second).unwrap();
    document.set_page_size([410., 310.]).unwrap();
    let second_object = document.add(
        "Second-page rectangle",
        Geometry::Rectangle,
        [10., 10.],
        [20., 30.],
    );
    assert_eq!(document.page_size(), [410., 310.]);
    assert_eq!(document.active_objects().count(), 1);
    assert_eq!(document.active_objects().next().unwrap().id, second_object);

    let before = document.clone();
    assert!(document.set_active_page(99_999).is_err());
    assert_eq!(document, before);
    document.set_active_page(DEFAULT_PAGE_ID).unwrap();
    assert_eq!(document.active_objects().count(), 0);
    document.validate().unwrap();
}

#[test]
fn jobs_own_independent_active_layers_and_cross_job_assignment_is_atomic() {
    let mut document = Document::default();
    let first_page = document.active_page;
    let first_layer = document.active_layer_id();
    let first_object = document.add("First", Geometry::Rectangle, [0., 0.], [10., 10.]);
    let second_job = document.add_job("Job 2").unwrap();
    let second_page = document.active_page;
    let second_layer = document.active_layer_id();
    assert_ne!(first_layer, second_layer);
    assert_eq!(document.layer(first_layer).unwrap().job_id, DEFAULT_JOB_ID);
    assert_eq!(document.layer(second_layer).unwrap().job_id, second_job);
    document
        .layers
        .iter_mut()
        .find(|layer| layer.id == second_layer)
        .unwrap()
        .update_primary_stage(|stage| stage.speed_mm_min = 2_345.)
        .unwrap();
    assert_eq!(document.layer(first_layer).unwrap().speed_mm_min, 1_000.);

    let before = document.clone();
    assert!(document
        .assign_layer(&[first_object], second_layer)
        .is_err());
    assert_eq!(document, before);
    document.set_active_page(first_page).unwrap();
    assert_eq!(document.active_layer_id(), first_layer);
    document.set_active_page(second_page).unwrap();
    assert_eq!(document.active_layer_id(), second_layer);
    document.validate().unwrap();
}

#[test]
fn groups_are_atomic_rigid_membership_without_geometry_ownership() {
    let mut document = Document::default();
    let first = document.add("A", Geometry::Rectangle, [0., 0.], [10., 10.]);
    let second = document.add("B", Geometry::Ellipse, [20., 0.], [10., 10.]);
    let group = document
        .create_group(DEFAULT_PAGE_ID, "Pair", &[first, second])
        .unwrap();
    assert_eq!(document.groups[0].member_ids, [first, second]);

    let before = document.clone();
    assert!(document
        .create_group(DEFAULT_PAGE_ID, "Overlap", &[second])
        .is_err());
    assert_eq!(document, before);
    assert!(document
        .create_group(DEFAULT_PAGE_ID, "Duplicate", &[first, first])
        .is_err());
    assert_eq!(document, before);

    document.remove_group(group).unwrap();
    assert!(document.groups.is_empty());
    assert_eq!(document.objects.len(), 2);
    document.validate().unwrap();
}

#[test]
fn retained_text_anchor_requires_schema9_and_roundtrips_without_guessing_old_positions() {
    let mut document = Document::default();
    document.add("Attached", Geometry::Rectangle, [30., 40.], [50., 10.]);
    let source = TextOnPathSource {
        text: TextSource {
            content: "Test".into(),
            font_family: "Fixture".into(),
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.,
            font_data: Arc::new(vec![1, 2, 3]),
            face_index: 0,
            monoline: false,
            height_mm: 10.,
            line_height_mm: 12.,
            letter_spacing_mm: 0.,
            horizontal_align: 0,
            vertical_align: 0,
            uppercase: false,
        },
        text_anchor: Some([12.25, -3.5]),
        path_ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
        path_origin: [0., 0.],
        path_size: [100., 1.],
        source_text_id: Some(1),
        source_path_id: None,
        alignment: 0,
        start_offset_mm: 0.,
        baseline_offset_mm: 0.,
        extra_spacing_mm: 0.,
        reverse_path: false,
        use_kerning: true,
        tolerance_mm: 0.001,
    };
    document.objects[0].content_source = Some(ContentSource::TextOnPath(Box::new(source)));
    document.validate().unwrap();
    let bytes = serde_json::to_vec(&document).unwrap();
    let loaded = Document::load_legacy_bytes(&bytes, temp_path("schema9-text-anchor")).unwrap();
    assert_eq!(loaded.objects, document.objects);
    document.version = 8;
    assert!(document.validate().is_err());
    let Some(ContentSource::TextOnPath(source)) = document.objects[0].content_source.as_mut()
    else {
        unreachable!()
    };
    source.text_anchor = None;
    document.validate().unwrap();
    let bytes = serde_json::to_vec(&document).unwrap();
    let legacy = Document::load_legacy_bytes(&bytes, temp_path("schema8-text-anchor")).unwrap();
    assert!(legacy.requires_save_as());
    assert_eq!(legacy.version, 8);
    assert_eq!(legacy.objects, document.objects);
    let Some(ContentSource::TextOnPath(source)) = document.objects[0].content_source.as_mut()
    else {
        unreachable!()
    };
    source.use_kerning = false;
    assert!(document.validate().is_err());
    document.version = CURRENT_VERSION;
    document.validate().unwrap();
    let bytes = serde_json::to_vec(&document).unwrap();
    let restored = Document::load_legacy_bytes(&bytes, temp_path("schema9-path-options")).unwrap();
    assert_eq!(restored.objects, document.objects);
    document.version = 8;
    let Some(ContentSource::TextOnPath(source)) = document.objects[0].content_source.as_mut()
    else {
        unreachable!()
    };
    source.use_kerning = true;
    source.start_offset_mm = -2.;
    assert!(document.validate().is_err());
    document.version = CURRENT_VERSION;
    document.validate().unwrap();
    let Some(ContentSource::TextOnPath(source)) = document.objects[0].content_source.as_mut()
    else {
        unreachable!()
    };
    source.text_anchor = Some([f64::NAN, 0.]);
    document.version = CURRENT_VERSION;
    assert!(document.validate().is_err());
}

#[test]
fn editable_text_source_shares_font_bytes_and_roundtrips() {
    let mut document = Document::default();
    let object_id = document.add(
        "Editable text",
        Geometry::Path { ops: vec![] },
        [10., 20.],
        [80., 20.],
    );
    let font_data = Arc::new(vec![0, 1, 0, 0, 83, 70, 78, 84]);
    document.objects[0].content_source = Some(ContentSource::Text(TextSource {
        font_style: "Regular".into(),
        font_weight: 400,
        italic: false,
        welded: false,
        bend_angle_degrees: 0.0,
        content: "SparkLine\nText".into(),
        font_family: "Fixture Sans".into(),
        font_data: Arc::clone(&font_data),
        face_index: 0,
        monoline: false,
        height_mm: 12.,
        line_height_mm: 14.,
        letter_spacing_mm: 0.2,
        horizontal_align: 1,
        vertical_align: 2,
        uppercase: false,
    }));
    document.validate().unwrap();
    let cloned = document.clone();
    let cloned_font = match cloned.objects[0].content_source.as_ref().unwrap() {
        ContentSource::Text(source) => &source.font_data,
        _ => panic!("Expected text fixture"),
    };
    assert_eq!(document.objects[0].id, object_id);
    assert!(Arc::ptr_eq(&font_data, cloned_font));

    let path = temp_path("editable-text");
    document.save(&path).unwrap();
    let reopened = Document::load(&path).unwrap();
    assert_eq!(reopened, document);
    fs::remove_file(path).unwrap();

    let mut invalid = document;
    let ContentSource::Text(source) = invalid.objects[0].content_source.as_mut().unwrap() else {
        panic!("Expected text fixture")
    };
    source.horizontal_align = 3;
    assert!(invalid.validate().is_err());
}

#[test]
fn history_roundtrip_shares_assets_and_handles() {
    let mut document = Document::demo();
    let original = document.clone();
    assert!(Arc::ptr_eq(
        &image_bytes(&document),
        &image_bytes(&original)
    ));
    let mut history = History::default();
    document.objects[2].origin[0] += 19.;
    history.record(original.clone(), &document);
    assert!(Arc::ptr_eq(
        &image_bytes(&history.undo[0]),
        &image_bytes(&document)
    ));
    let edited = document.clone();
    history.undo(&mut document);
    assert_eq!(document, original);
    history.redo(&mut document);
    assert_eq!(document, edited);
}

#[test]
fn invalid_geometry_rejected() {
    let mut document = Document::demo();
    document.objects[0].size[0] = f64::NAN;
    assert!(document.validate().is_err());
    let mut document = Document::demo();
    document.objects[3].geometry = Geometry::Image {
        width: u32::MAX,
        height: u32::MAX,
        rgba: Arc::new(vec![]),
    };
    assert!(document.validate().is_err());
}

#[test]
fn curve_bounds_and_atomic_save_roundtrip() {
    let document = Document::demo();
    assert!(document.objects[2].bounds().width() > 90.);
    let path = temp_path("roundtrip");
    document.save(&path).unwrap();
    assert_eq!(Document::load(&path).unwrap(), document);
    let mut second = document.clone();
    second.name = "Second".into();
    second.save(&path).unwrap();
    assert_eq!(Document::load(&path).unwrap(), second);
    fs::remove_file(path).unwrap();
}

#[test]
fn legacy_requires_distinct_save_as_and_preserves_source() {
    let source = temp_path("legacy");
    let target = temp_path("upgraded");
    let legacy = serde_json::json!({
        "version": 1,
        "name": "Legacy",
        "page": [100.0, 80.0],
        "objects": [{
            "id": 1,
            "name": "Old rectangle",
            "origin": [1.0, 2.0],
            "size": [30.0, 20.0],
            "color": [1, 2, 3],
            "fill": null,
            "visible": true,
            "geometry": "Rectangle"
        }],
        "next_id": 2
    });
    fs::write(&source, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let original_bytes = fs::read(&source).unwrap();
    let loaded = Document::load(&source).unwrap();
    assert_eq!(loaded.version, 1);
    assert!(loaded.requires_save_as());
    assert_eq!(loaded.objects[0].layer_id, DEFAULT_LAYER_ID);
    assert_eq!(
        loaded.objects[0].location,
        ArtworkLocation::Page(DEFAULT_PAGE_ID)
    );
    assert_eq!(loaded.page_size(), [100., 80.]);
    assert!(loaded.save(&source).is_err());
    assert!(loaded.save_as_current(&source).is_err());
    assert_eq!(fs::read(&source).unwrap(), original_bytes);

    let saved = loaded.save_as_current(&target).unwrap();
    assert_eq!(saved.version, CURRENT_VERSION);
    assert!(!saved.requires_save_as());
    let reopened = Document::load(&target).unwrap();
    assert_eq!(reopened.version, CURRENT_VERSION);
    assert_eq!(reopened.objects[0].name, "Old rectangle");
    assert_eq!(reopened.pages.len(), 1);
    fs::remove_file(source).unwrap();
    fs::remove_file(target).unwrap();
}

#[test]
fn version_two_requires_save_as_and_retains_layers_and_style() {
    let source = temp_path("version-two");
    let target = temp_path("version-three");
    let legacy = serde_json::json!({
        "version": 2,
        "name": "Layered legacy",
        "page": [210.0, 297.0],
        "objects": [{
            "id": 1,
            "name": "Styled rectangle",
            "origin": [4.0, 5.0],
            "size": [40.0, 20.0],
            "color": [10, 20, 30],
            "fill": [40, 50, 60],
            "stroke_width_mm": 0.7,
            "visible": true,
            "geometry": "Rectangle",
            "layer_id": 0
        }],
        "next_id": 2,
        "layers": [{
            "id": 0,
            "name": "C00",
            "color": [22, 121, 160],
            "mode": "Line",
            "speed_mm_min": 1000.0,
            "power_percent": 20.0,
            "passes": 1,
            "enabled": true,
            "sample_interval_mm": 0.1
        }],
        "next_layer_id": 1,
        "active_layer": 0
    });
    fs::write(&source, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let source_bytes = fs::read(&source).unwrap();
    let loaded = Document::load(&source).unwrap();
    assert_eq!(loaded.version, 2);
    assert!(loaded.requires_save_as());
    assert_eq!(loaded.page_size(), [210., 297.]);
    assert_eq!(loaded.objects[0].stroke_width_mm, 0.7);
    assert_eq!(loaded.objects[0].fill, Some([40, 50, 60]));
    assert_eq!(
        loaded.objects[0].location,
        ArtworkLocation::Page(DEFAULT_PAGE_ID)
    );
    assert!(loaded.save_as_current(&source).is_err());
    assert_eq!(fs::read(&source).unwrap(), source_bytes);

    let upgraded = loaded.save_as_current(&target).unwrap();
    assert_eq!(upgraded.version, CURRENT_VERSION);
    assert_eq!(Document::load(&target).unwrap(), upgraded);
    fs::remove_file(source).unwrap();
    fs::remove_file(target).unwrap();
}

#[test]
fn schema_three_global_layers_become_independent_job_layers_only_on_save_as() {
    let source = temp_path("version-three-job-layers");
    let target = temp_path("version-four-job-layers");
    let mut current = Document::default();
    current.add("Job one", Geometry::Rectangle, [1., 2.], [10., 10.]);
    current.add_job("Job 2").unwrap();
    current.add("Job two", Geometry::Ellipse, [3., 4.], [12., 12.]);
    let mut value = serde_json::to_value(&current).unwrap();
    value["version"] = serde_json::json!(3);
    value["active_layer"] = serde_json::json!(0);
    for job in value["jobs"].as_array_mut().unwrap() {
        job.as_object_mut().unwrap().remove("active_layer");
    }
    value["layers"].as_array_mut().unwrap().truncate(1);
    let layer = value["layers"][0].as_object_mut().unwrap();
    layer.remove("job_id");
    let program = layer.remove("program").unwrap();
    let recipe = &program["stages"][0]["recipe"];
    for key in [
        "mode",
        "speed_mm_min",
        "power_percent",
        "passes",
        "sample_interval_mm",
        "fill",
        "cut",
    ] {
        layer.insert(key.into(), recipe[key].clone());
    }
    layer.insert("outline".into(), serde_json::Value::Null);
    value.as_object_mut().unwrap().remove("next_stage_id");
    value.as_object_mut().unwrap().remove("snapping");
    value["next_layer_id"] = serde_json::json!(1);
    for object in value["objects"].as_array_mut().unwrap() {
        object["layer_id"] = serde_json::json!(0);
    }
    fs::write(&source, serde_json::to_vec(&value).unwrap()).unwrap();
    let source_bytes = fs::read(&source).unwrap();

    let loaded = Document::load(&source).unwrap();
    assert_eq!(loaded.version, 3);
    assert!(loaded.requires_save_as());
    assert_eq!(loaded.layers.len(), 2);
    assert_ne!(loaded.jobs[0].active_layer, loaded.jobs[1].active_layer);
    for object in &loaded.objects {
        let job = loaded
            .pages
            .iter()
            .find(|page| object.location.is_page(page.id))
            .unwrap()
            .job_id;
        assert_eq!(loaded.layer(object.layer_id).unwrap().job_id, job);
    }
    assert!(loaded.save_as_current(&source).is_err());
    assert_eq!(fs::read(&source).unwrap(), source_bytes);

    let upgraded = loaded.save_as_current(&target).unwrap();
    assert_eq!(upgraded.version, CURRENT_VERSION);
    assert_eq!(Document::load(&target).unwrap(), upgraded);
    fs::remove_file(source).unwrap();
    fs::remove_file(target).unwrap();
}

#[test]
fn future_schema_is_rejected() {
    let path = temp_path("future");
    fs::write(&path, br#"{"version":99}"#).unwrap();
    assert!(Document::load(&path).is_err());
    fs::remove_file(path).unwrap();
}

#[test]
fn affine_placement_roundtrips_without_rewriting_identity_objects() {
    let path = temp_path("affine-placement");
    let mut document = Document::default();
    document.add("Identity", Geometry::Rectangle, [1., 2.], [30., 20.]);
    document.add("Rotated", Geometry::Ellipse, [50., 60.], [20., 10.]);
    let center = document.objects[1].bounds().center();
    document.objects[1].placement = document.objects[1]
        .placement
        .rotate_about_world(0.37, center)
        .unwrap()
        .mirror_about_world(crate::placement::MirrorAxis::Vertical, center)
        .unwrap();
    document.save(&path).unwrap();
    let json = fs::read_to_string(&path).unwrap();
    assert_eq!(json.matches("\"placement\"").count(), 1);
    let reopened = Document::load(&path).unwrap();
    assert!(reopened.objects[0].placement.is_identity());
    for (actual, expected) in reopened.objects[1]
        .placement
        .matrix
        .iter()
        .zip(document.objects[1].placement.matrix)
    {
        assert!((actual - expected).abs() < 1e-12);
    }
    for (actual, expected) in reopened.objects[1]
        .path()
        .elements()
        .iter()
        .zip(document.objects[1].path().elements())
    {
        assert_eq!(
            std::mem::discriminant(actual),
            std::mem::discriminant(expected)
        );
    }
    let actual = reopened.objects[1].bounds();
    let expected = document.objects[1].bounds();
    for (actual, expected) in [actual.x0, actual.y0, actual.x1, actual.y1]
        .into_iter()
        .zip([expected.x0, expected.y0, expected.x1, expected.y1])
    {
        assert!((actual - expected).abs() < 1e-10);
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn embedded_asset_budget_accepts_256_mib_but_not_one_byte_more() {
    assert_eq!(
        checked_embedded_asset_total(0, crate::image_tools::MAX_EMBEDDED_ASSET_BYTES).unwrap(),
        crate::image_tools::MAX_EMBEDDED_ASSET_BYTES
    );
    assert!(checked_embedded_asset_total(crate::image_tools::MAX_EMBEDDED_ASSET_BYTES, 1).is_err());
}
