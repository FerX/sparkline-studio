//! App-level material intents use the same history and freshness boundary.
use super::materials_panel::MaterialsAction;
use super::*;
use crate::document::{LayerMode, ProcessingProgram, ProcessingStage, StageRecipe};
use crate::material_contract::{LibraryId, ProcessingFamily, RecipeId};
use crate::materials::{MaterialLibraries, MaterialLibrary, MaterialRecipe};

fn fixture() -> (Studio, tempfile::TempDir, LibraryId, RecipeId) {
    let directory = tempfile::tempdir().unwrap();
    let mut studio = Studio::initialize(&egui::Context::default(), false, None);
    studio.preferences_path = directory.path().join("preferences.json");
    studio.materials_store =
        materials_store::MaterialsStore::load(directory.path().join("materials.json"));
    studio
        .doc
        .add("Synthetic", Geometry::Rectangle, [10., 10.], [20., 10.]);
    let layer_id = studio.doc.active_layer_id();
    let mut image = StageRecipe::line(1_200., 25.);
    image.mode = LayerMode::Image;
    studio
        .doc
        .add_processing_stage(layer_id, 1, "Image", image.clone())
        .unwrap();
    studio.changed();
    let library_id = LibraryId::new("synthetic-library").unwrap();
    let recipe_id = RecipeId::new("synthetic-recipe").unwrap();
    let program = ProcessingProgram::new(
        vec![
            ProcessingStage {
                id: 80,
                name: "Line".into(),
                enabled: true,
                recipe: StageRecipe::line(2_100., 35.),
            },
            ProcessingStage {
                id: 81,
                name: "Image".into(),
                enabled: true,
                recipe: image,
            },
        ],
        1,
    )
    .unwrap();
    let recipe = MaterialRecipe {
        id: recipe_id.clone(),
        name: "Synthetic".into(),
        material: "Test fixture".into(),
        thickness_mm: None,
        description: String::new(),
        program,
    };
    let library = MaterialLibrary::new(library_id.clone(), "Synthetic")
        .unwrap()
        .with_recipe(recipe)
        .unwrap();
    studio.materials_store.catalog = MaterialLibraries::default().with_library(library).unwrap();
    (studio, directory, library_id, recipe_id)
}

fn link(
    studio: &mut Studio,
    library_id: &LibraryId,
    recipe_id: &RecipeId,
    family: ProcessingFamily,
) {
    studio.handle_material_action(MaterialsAction::Link {
        layer_id: studio.doc.active_layer_id(),
        family,
        library_id: library_id.clone(),
        recipe_id: recipe_id.clone(),
        source_revision: studio.revision,
    });
}

#[test]
fn material_link_is_one_undo_transaction_with_stable_redo() {
    let (mut studio, _directory, library, recipe) = fixture();
    let before = studio.doc.clone();
    link(&mut studio, &library, &recipe, ProcessingFamily::Vector);
    let applied = studio.doc.clone();
    assert_eq!(studio.history.undo.len(), 1);
    assert!(applied.layers[0].material_links.vector.is_some());
    assert_eq!(applied.layers[0].speed_mm_min, 2_100.);
    assert_ne!(applied.layers[0].program.stages()[0].id, 80);
    studio.history.undo(&mut studio.doc);
    studio.changed();
    assert_eq!(studio.doc, before);
    studio.history.redo(&mut studio.doc);
    studio.changed();
    assert_eq!(studio.doc, applied);
}

#[test]
fn stale_material_intent_changes_no_program_link_or_history() {
    let (mut studio, _directory, library, recipe) = fixture();
    let before = studio.doc.clone();
    studio.handle_material_action(MaterialsAction::Link {
        layer_id: studio.doc.active_layer_id(),
        family: ProcessingFamily::Vector,
        library_id: library,
        recipe_id: recipe,
        source_revision: studio.revision - 1,
    });
    assert_eq!(studio.doc, before);
    assert!(studio.history.undo.is_empty());
    assert_eq!(studio.notice, studio.notice_text("materials.action_failed"));
    assert!(studio.has_notice_details());
}

#[test]
fn refresh_preserves_other_family_and_missing_catalog_does_not_change_output() {
    let (mut studio, _directory, library_id, recipe_id) = fixture();
    link(
        &mut studio,
        &library_id,
        &recipe_id,
        ProcessingFamily::Vector,
    );
    link(
        &mut studio,
        &library_id,
        &recipe_id,
        ProcessingFamily::Image,
    );
    let image_stage = studio.doc.layers[0]
        .program
        .stages()
        .iter()
        .find(|stage| stage.recipe.mode == LayerMode::Image)
        .unwrap()
        .clone();
    let image_link = studio.doc.layers[0].material_links.image.clone();
    let library = studio.materials_store.catalog.library(&library_id).unwrap();
    let mut recipe = library.recipe(&recipe_id).unwrap().clone();
    let mut stage = recipe.program.stages()[0].clone();
    stage.recipe.speed_mm_min = 4_100.;
    recipe.program = recipe.program.replace_stage(stage.id, stage).unwrap();
    let updated = library.with_recipe(recipe).unwrap();
    studio.materials_store.catalog = studio
        .materials_store
        .catalog
        .with_library(updated)
        .unwrap();
    studio.handle_material_action(MaterialsAction::Refresh {
        layer_id: studio.doc.active_layer_id(),
        family: ProcessingFamily::Vector,
        source_revision: studio.revision,
    });
    assert_eq!(studio.doc.layers[0].speed_mm_min, 4_100.);
    assert_eq!(studio.doc.layers[0].material_links.image, image_link);
    assert!(studio.doc.layers[0].program.stages().contains(&image_stage));
    let before = crate::processing::prepare(&studio.doc, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .export(&AtomicBool::new(false))
        .unwrap();
    studio.materials_store.catalog = MaterialLibraries::default();
    let after = crate::processing::prepare(&studio.doc, &AtomicBool::new(false), |_, _| {})
        .unwrap()
        .export(&AtomicBool::new(false))
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn materials872_favorites_and_recent_survive_restart_without_extra_document_edits() {
    let (mut studio, _dir, library, recipe) = fixture();
    let before = studio.doc.clone();
    let catalog = studio.materials_store.catalog.clone();
    let favorite = MaterialsAction::Favorite {
        library_id: library.clone(),
        recipe_id: recipe.clone(),
    };
    studio.handle_material_action(favorite.clone());
    assert_eq!(studio.doc, before);
    assert!(studio.history.undo.is_empty());
    let saved = crate::preferences::load_preferences(&studio.preferences_path);
    assert!(saved.warning.is_none());
    assert!(saved
        .preferences
        .material_shortcuts
        .favorite(&library, &recipe));
    assert_eq!(
        saved
            .preferences
            .material_shortcuts
            .recent(&library, &recipe),
        None
    );
    link(&mut studio, &library, &recipe, ProcessingFamily::Vector);
    assert_eq!(studio.history.undo.len(), 1);
    studio.handle_material_action(favorite);
    let restored = crate::preferences::load_preferences(&studio.preferences_path).preferences;
    assert!(!restored.material_shortcuts.favorite(&library, &recipe));
    assert_eq!(
        restored.material_shortcuts.recent(&library, &recipe),
        Some(0)
    );
    assert_eq!(studio.materials_store.catalog, catalog);
    assert_eq!(studio.history.undo.len(), 1);
}

#[test]
fn materials872_disk_conflict_preserves_external_settings_and_applied_history() {
    let (mut studio, _dir, library, recipe) = fixture();
    let mut external = studio.preferences.clone();
    external.debug_mode = !external.debug_mode;
    crate::preferences::save_preferences_atomic(&studio.preferences_path, &external).unwrap();
    studio.handle_material_action(MaterialsAction::Favorite {
        library_id: library.clone(),
        recipe_id: recipe.clone(),
    });
    assert!(!studio
        .preferences
        .material_shortcuts
        .favorite(&library, &recipe));
    assert!(studio.has_notice_details());
    let before = studio.doc.clone();
    studio.handle_material_action(MaterialsAction::Apply {
        layer_id: studio.doc.active_layer_id(),
        family: ProcessingFamily::Vector,
        library_id: library.clone(),
        recipe_id: recipe.clone(),
        source_revision: studio.revision,
    });
    assert_eq!(studio.history.undo.len(), 1);
    assert_eq!(
        studio
            .preferences
            .material_shortcuts
            .recent(&library, &recipe),
        None
    );
    assert_eq!(studio.notice, studio.notice_text("materials.recent_failed"));
    assert_eq!(
        crate::preferences::load_preferences(&studio.preferences_path).preferences,
        external
    );
    studio.history.undo(&mut studio.doc);
    assert_eq!(studio.doc, before);
}

#[test]
fn materials872_rejected_actions_do_not_record_usage() {
    let (mut studio, _dir, library, recipe) = fixture();
    studio.handle_material_action(MaterialsAction::Apply {
        layer_id: studio.doc.active_layer_id(),
        family: ProcessingFamily::Vector,
        library_id: library.clone(),
        recipe_id: recipe.clone(),
        source_revision: studio.revision + 1,
    });
    assert!(studio.history.undo.is_empty());
    assert_eq!(
        studio
            .preferences
            .material_shortcuts
            .recent(&library, &recipe),
        None
    );
    assert!(!studio.preferences_path.exists());
}
