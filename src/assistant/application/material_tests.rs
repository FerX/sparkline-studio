use super::*;
use crate::{
    commands::materials::{catalog_version, Edit},
    document::{History, ProcessingProgram, ProcessingStage, StageRecipe},
    material_contract::{LibraryId, ProcessingFamily, RecipeId},
    materials::{MaterialLibraries, MaterialLibrary, MaterialRecipe},
};
use serde_json::json;

pub(crate) fn catalog() -> MaterialLibraries {
    let recipe = MaterialRecipe {
        id: RecipeId::new("cut:variant/\"🪵").unwrap(),
        name: "Plywood cut".into(),
        material: "Wood".into(),
        thickness_mm: Some(3.),
        description: "Recipe notes 🪵 ".repeat(130),
        program: ProcessingProgram::single(ProcessingStage {
            id: 1,
            name: "Cut".into(),
            enabled: true,
            recipe: StageRecipe::line(350., 42.),
        })
        .unwrap(),
    };
    let library = MaterialLibrary::new(LibraryId::new("workshop:🪵").unwrap(), "Workshop")
        .unwrap()
        .with_recipe(recipe)
        .unwrap();
    MaterialLibraries::default().with_library(library).unwrap()
}
fn apply(catalog: &MaterialLibraries, link: bool) -> Edit {
    Edit::Apply {
        library_id: catalog.libraries()[0].id.clone(),
        recipe_id: catalog.libraries()[0].recipes()[0].id.clone(),
        link,
    }
}
pub(crate) fn operation(
    document: &Document,
    catalog: &MaterialLibraries,
    edit: Edit,
) -> ApplicationStep {
    ApplicationStep::EditMaterial {
        layer: EntityRef::Id(document.layers[0].id),
        layer_sha256: crate::commands::processing::layer_version(&document.layers[0]).unwrap(),
        catalog_sha256: catalog_version(catalog).unwrap(),
        family: ProcessingFamily::Vector,
        edit,
    }
}
fn run(
    document: &Document,
    catalog: &MaterialLibraries,
    edit: Edit,
) -> Result<ApplicationProposal, DirectError> {
    let operation = operation(document, catalog, edit);
    assert!(operation.requires_review());
    assert!(!operation.allows_artwork_removal());
    prepare_with_runtime(
        document,
        &[operation],
        &AtomicBool::new(false),
        None,
        None,
        &[],
        Some(&ApplicationRuntime {
            images: &[],
            materials: Some(catalog),
            document_id: "material-fixture",
            revision: 1,
            generation: 1,
            nesting: None,
        }),
    )
}
fn read(
    document: &Document,
    catalog: &MaterialLibraries,
    query: &str,
    offset: usize,
) -> serde_json::Value {
    super::material_read::capture(
        document,
        catalog,
        &crate::assistant::chat::SceneRead {
            family: crate::assistant::chat::ReadFamily::Materials,
            query: query.into(),
            target: None,
            offset,
            limit: 1,
        },
        &AtomicBool::new(false),
    )
    .unwrap()
}
#[test]
fn material_lazy_reads_reconstruct_exact_recipe_with_opaque_ids_and_native_status() {
    let document = Document::default();
    let catalog = catalog();
    let before = document.clone();
    let libraries = read(&document, &catalog, "", 0);
    assert_eq!(libraries["total"], 1);
    let search = read(&document, &catalog, "plywood", 0);
    assert_eq!(search["items"][0]["name"], "Plywood cut");
    let query = search["items"][0]["recipe_query"].as_str().unwrap();
    let mut offset = 0;
    let mut encoded = String::new();
    let mut segments = 0;
    loop {
        let page = read(&document, &catalog, query, offset);
        assert_eq!(page["catalog_sha256"], libraries["catalog_sha256"]);
        for row in page["items"].as_array().unwrap() {
            assert_eq!(row["segment_index"], segments);
            segments += 1;
            encoded.push_str(row["text"].as_str().unwrap());
        }
        if let Some(next) = page["next_offset"].as_u64() {
            offset = next as usize
        } else {
            break;
        }
    }
    assert!(segments > 2);
    assert_eq!(
        serde_json::from_str::<MaterialRecipe>(&encoded).unwrap(),
        catalog.libraries()[0].recipes()[0]
    );
    assert_eq!(
        read(
            &document,
            &catalog,
            &format!("layer:{}", document.layers[0].id),
            0
        )["items"][0]["status"]["kind"],
        "unlinked"
    );
    assert_eq!(document, before);
}
#[test]
fn material_apply_link_refresh_and_unlink_preserve_other_family_objects_and_exact_history() {
    let mut source = Document::default();
    let layer = source.layers[0].id;
    source.add(
        "Peer",
        crate::document::Geometry::Rectangle,
        [10., 15.],
        [20., 30.],
    );
    let mut image = StageRecipe::line(1600., 17.);
    image.set_mode(LayerMode::Image).unwrap();
    let image_id = source
        .add_processing_stage(layer, 1, "Raster", image)
        .unwrap();
    let original = source.clone();
    let catalog = catalog();
    let applied = run(&source, &catalog, apply(&catalog, false))
        .unwrap()
        .document;
    assert!(applied.layers[0].material_links.vector.is_none());
    assert_eq!(
        applied.layers[0].program.stage(image_id),
        source.layers[0].program.stage(image_id)
    );
    let linked = run(&source, &catalog, apply(&catalog, true))
        .unwrap()
        .document;
    assert_eq!(linked.objects, source.objects);
    assert_eq!(linked.pages, source.pages);
    assert_eq!(linked.jobs, source.jobs);
    assert_eq!(&linked.layers[1..], &source.layers[1..]);
    assert_eq!(
        read(&linked, &catalog, &format!("layer:{layer}"), 0)["items"][0]["status"]["kind"],
        "current"
    );
    let mut updated_recipe = catalog.libraries()[0].recipes()[0].clone();
    let mut stage = updated_recipe.program.stages()[0].clone();
    stage.recipe.power_percent = 51.;
    updated_recipe.program = ProcessingProgram::single(stage).unwrap();
    let updated = catalog
        .with_library(catalog.libraries()[0].with_recipe(updated_recipe).unwrap())
        .unwrap();
    assert_eq!(
        read(&linked, &updated, &format!("layer:{layer}"), 0)["items"][0]["status"]["kind"],
        "update_available"
    );
    let refreshed = run(&linked, &updated, Edit::Refresh).unwrap().document;
    assert_eq!(refreshed.layers[0].program.primary().power_percent, 51.);
    assert_eq!(
        refreshed.layers[0].program.stage(image_id),
        source.layers[0].program.stage(image_id)
    );
    let unlinked = run(&refreshed, &updated, Edit::Unlink).unwrap().document;
    assert_eq!(unlinked.layers[0].program, refreshed.layers[0].program);
    assert!(unlinked.layers[0].material_links.vector.is_none());
    let mut history = History::default();
    history.record(original.clone(), &unlinked);
    let mut live = unlinked.clone();
    history.undo(&mut live);
    assert_eq!(live, original);
    history.redo(&mut live);
    assert_eq!(live, unlinked);
    assert_eq!(source, original);
}
#[test]
fn material_native_global_pass_conflicts_stale_catalog_layer_and_cancel_refuse_atomically() {
    let mut source = Document::default();
    let catalog = catalog();
    let layer = source.layers[0].id;
    let mut image = StageRecipe::line(800., 20.);
    image.set_mode(LayerMode::Image).unwrap();
    source
        .add_processing_stage(layer, 1, "Raster", image)
        .unwrap();
    let mut recipe = catalog.libraries()[0].recipes()[0].clone();
    recipe.program = recipe.program.with_global_passes(2).unwrap();
    let conflict = catalog
        .with_library(catalog.libraries()[0].with_recipe(recipe).unwrap())
        .unwrap();
    let before = source.clone();
    assert!(run(&source, &conflict, apply(&conflict, false)).is_err());
    let expected_layer = crate::commands::processing::layer_version(&source.layers[0]).unwrap();
    let expected_catalog = catalog_version(&catalog).unwrap();
    let execute = |doc: &Document, cat: &MaterialLibraries, version: &str, cancel: &AtomicBool| {
        crate::commands::materials::prepare(
            doc,
            layer,
            version,
            cat,
            &expected_catalog,
            ProcessingFamily::Vector,
            &apply(&catalog, true),
            cancel,
        )
    };
    assert!(execute(&source, &conflict, &expected_layer, &AtomicBool::new(false)).is_err());
    assert!(execute(&source, &catalog, "stale", &AtomicBool::new(false)).is_err());
    assert!(execute(&source, &catalog, &expected_layer, &AtomicBool::new(true)).is_err());
    assert_eq!(source, before);
}
#[test]
fn material_ids_at_native_unicode_capacity_and_empty_end_pages_are_readable() {
    let mut recipe = catalog().libraries()[0].recipes()[0].clone();
    recipe.id = RecipeId::new("🪵".repeat(100)).unwrap();
    let catalog = MaterialLibraries::default()
        .with_library(
            MaterialLibrary::new(LibraryId::new("🌳".repeat(100)).unwrap(), "Unicode")
                .unwrap()
                .with_recipe(recipe)
                .unwrap(),
        )
        .unwrap();
    let document = Document::default();
    let selector=json!({"library_id":catalog.libraries()[0].id,"recipe_id":catalog.libraries()[0].recipes()[0].id}).to_string();
    assert!(selector.len() > 256);
    let result = read(&document, &catalog, &selector, 1000);
    assert_eq!(result["items"], json!([]));
    assert!(result["next_offset"].is_null());
    let request = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Materials,
        target: None,
        query: selector,
        offset: 0,
        limit: 100,
    };
    assert!(
        super::material_read::capture(&document, &catalog, &request, &AtomicBool::new(true))
            .is_err()
    );
}
#[test]
fn material_direct_cache_revalidates_catalog_and_lazy_family_schema() {
    use crate::assistant::direct::*;
    let source = Document::default();
    let catalog = catalog();
    let mut session = DirectSession::new("material-fixture".into(), &source, 1, &[]).unwrap();
    let request = DirectRequest {
        protocol_version: DIRECT_PROTOCOL_VERSION,
        document_id: "material-fixture".into(),
        request_id: "apply-once".into(),
        expected_revision: 1,
        command: DirectCommand::ApplicationTransaction {
            steps: vec![operation(&source, &catalog, apply(&catalog, true))],
        },
    };
    session
        .prepare_with_hooks(
            &source,
            1,
            request.clone(),
            &AtomicBool::new(false),
            None,
            None,
            &[],
            None,
            Some(&catalog),
            &[],
        )
        .unwrap();
    let empty = MaterialLibraries::default();
    assert!(session
        .prepare_with_hooks(
            &source,
            1,
            request,
            &AtomicBool::new(false),
            None,
            None,
            &[],
            None,
            Some(&empty),
            &[],
        )
        .is_err());
    let mut scope = crate::assistant::chat_context::SchemaScope::probe();
    assert!(!scope.schema().to_string().contains("edit_material"));
    scope.enable("materials").unwrap();
    assert!(scope.schema().to_string().contains("edit_material"));
}

#[test]
fn material_status_and_unloaded_catalog_admission_use_native_results_without_losing_settings() {
    let source = Document::default();
    let catalog = catalog();
    let linked = run(&source, &catalog, apply(&catalog, true))
        .unwrap()
        .document;
    let id = linked.layers[0].id;
    let mut modified = linked.clone();
    let mut stage = modified.layers[0].program.stages()[0].clone();
    stage.recipe.speed_mm_min += 1.;
    modified.replace_processing_stage(id, stage).unwrap();
    assert_eq!(
        read(&modified, &catalog, &format!("layer:{id}"), 0)["items"][0]["status"]["kind"],
        "modified"
    );
    let missing = read(
        &linked,
        &MaterialLibraries::default(),
        &format!("layer:{id}"),
        0,
    );
    assert_eq!(
        missing["items"][0]["status"],
        json!({"kind":"missing","reason":"library"})
    );
    let no_recipe = catalog
        .with_library(
            catalog.libraries()[0]
                .without_recipe(&catalog.libraries()[0].recipes()[0].id)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        read(&linked, &no_recipe, &format!("layer:{id}"), 0)["items"][0]["status"],
        json!({"kind":"missing","reason":"recipe"})
    );
    let mut library = catalog.libraries()[0].clone();
    library.loaded = false;
    let unloaded = catalog.with_library(library).unwrap();
    assert_eq!(read(&linked, &unloaded, "plywood", 0)["total"], 0);
    assert!(run(&linked, &unloaded, apply(&unloaded, false)).is_err());
    assert!(run(&linked, &unloaded, Edit::Refresh).is_err());
    let unlinked = run(&linked, &unloaded, Edit::Unlink).unwrap().document;
    assert_eq!(unlinked.layers[0].program, linked.layers[0].program);
    let invalid = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Materials,
        target: None,
        query: r#"{"library_id":"invented","execute":true}"#.into(),
        offset: 0,
        limit: 100,
    };
    assert!(
        super::material_read::capture(&source, &catalog, &invalid, &AtomicBool::new(false))
            .is_err()
    );
}

#[test]
fn material_metadata_transport_pages_retain_every_large_opaque_identity() {
    let mut library =
        MaterialLibrary::new(LibraryId::new("🌳".repeat(100)).unwrap(), "Native capacity").unwrap();
    for index in 0..200 {
        let mut recipe = catalog().libraries()[0].recipes()[0].clone();
        recipe.id = RecipeId::new(format!("{index:03}{}", "🪵".repeat(97))).unwrap();
        recipe.description.clear();
        library = library.with_recipe(recipe).unwrap();
    }
    let expected: Vec<_> = library
        .recipes()
        .iter()
        .map(|recipe| json!(recipe.id))
        .collect();
    let query = json!({"library_id":library.id,"recipe_id":null}).to_string();
    let catalog = MaterialLibraries::default().with_library(library).unwrap();
    let mut request = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Materials,
        target: None,
        query,
        offset: 0,
        limit: 100,
    };
    let mut ids = Vec::new();
    let mut partial_transport_page = false;
    loop {
        let page = super::material_read::capture(
            &Document::default(),
            &catalog,
            &request,
            &AtomicBool::new(false),
        )
        .unwrap();
        let rows = page["items"].as_array().unwrap();
        assert!(!rows.is_empty());
        partial_transport_page |= rows.len() < 100 && page["next_offset"].is_u64();
        ids.extend(rows.iter().map(|row| row["recipe_id"].clone()));
        if let Some(next) = page["next_offset"].as_u64() {
            request.offset = next as usize
        } else {
            break;
        }
    }
    assert!(partial_transport_page);
    assert_eq!(ids, expected);
}

#[test]
#[ignore = "Explicit synthetic snapshot-cost qualification; not a universal latency guarantee"]
fn material_catalog_snapshot_capture_cost_at_native_persistence_envelope() {
    let mut largest = MaterialLibraries::default();
    let mut bytes = 0;
    for index in 0..20 {
        let mut library = MaterialLibrary::new(
            LibraryId::new(format!("load-{index}")).unwrap(),
            format!("Load {index}"),
        )
        .unwrap();
        for row in 0..50 {
            let mut recipe = catalog().libraries()[0].recipes()[0].clone();
            recipe.id = RecipeId::new(format!("row-{row}")).unwrap();
            library = library.with_recipe(recipe).unwrap();
        }
        let candidate = largest.with_library(library).unwrap();
        match crate::material_storage::encode_material_libraries(&candidate) {
            Ok(encoded) => {
                largest = candidate;
                bytes = encoded.len();
            }
            Err(_) => break,
        }
    }
    assert!(bytes > crate::materials::MAX_LIBRARY_FILE_BYTES / 2);
    let mut capture = Vec::new();
    let mut equality = Vec::new();
    for _ in 0..30 {
        let started = std::time::Instant::now();
        let snapshot = std::sync::Arc::new(std::hint::black_box(&largest).clone());
        capture.push(started.elapsed().as_micros());
        let started = std::time::Instant::now();
        assert!(std::hint::black_box(&largest) == std::hint::black_box(snapshot.as_ref()));
        equality.push(started.elapsed().as_micros());
    }
    capture.sort_unstable();
    equality.sort_unstable();
    println!("material_snapshot persisted_bytes={bytes} recipes={} samples=30 capture_median_us={} capture_max_us={} equality_median_us={} equality_max_us={}",largest.libraries().iter().map(|library|library.recipes().len()).sum::<usize>(),capture[15],capture[29],equality[15],equality[29]);
}
