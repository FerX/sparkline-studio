//! Sample-derived recipe draft. Catalog persistence stays with MaterialsStore.
use super::*;
use crate::app::layer_editor::{LayerEditor, LayerEditorAction};
use crate::app::materials_panel::RecipeMetadataDraft;
use crate::app::materials_store::MaterialsStore;
use crate::document::{Layer, ProcessingProgram};
use crate::material_contract::MaterialLinks;
use crate::materials::{LibraryId, MaterialLibraries, MaterialLibrary};

pub(super) struct RecipeDraft {
    pub(super) expected_catalog: MaterialLibraries,
    pub(super) expected_source: calibration::StoredCalibration,
    pub(super) source_revision: u64,
    library: Option<LibraryId>,
    new_library: String,
    metadata: RecipeMetadataDraft,
    program: ProcessingProgram,
    program_editor: Option<LayerEditor>,
    pending: Option<MaterialLibraries>,
    error: Option<String>,
}

pub(super) enum RecipeAction {
    None,
    Cancel,
    Done,
    Save(Box<MaterialLibraries>),
}

impl RecipeDraft {
    pub(super) fn new(
        stored: &calibration::StoredCalibration,
        cell: &str,
        catalog: &MaterialLibraries,
        revision: u64,
    ) -> Result<Self, String> {
        let sample = stored.recipe_for_cell(cell).map_err(|e| e.to_string())?;
        let program = sample_program(&sample)?;
        Ok(Self {
            expected_catalog: catalog.clone(),
            expected_source: stored.clone(),
            source_revision: revision,
            library: catalog.active().map(|l| l.id.clone()),
            new_library: String::new(),
            metadata: RecipeMetadataDraft {
                name: format!("Material test · {cell}"),
                material: String::new(),
                thickness_mm: Some(stored.config.material_thickness_mm),
                description: String::new(),
            },
            program,
            program_editor: None,
            pending: None,
            error: None,
        })
    }

    pub(super) fn failed(&mut self, error: String) {
        self.pending = None;
        self.error = Some(error);
    }

    pub(super) fn initialize_name(
        &mut self,
        ctx: &egui::Context,
        cell: &str,
    ) -> Result<(), String> {
        let mut stages = self.program.stages().to_vec();
        for stage in &mut stages {
            let key = match stage.recipe.mode {
                LayerMode::Line => "layer_editor.line",
                LayerMode::Fill | LayerMode::FillLine => "layer_editor.fill",
                LayerMode::Image => "layer_editor.image",
            };
            stage.name = tr(ctx, key);
        }
        let program = ProcessingProgram::new(stages, self.program.global_passes())?;
        self.program = program;
        self.metadata.name =
            text_with(ctx, "lab.recipe.default_name", &[("cell", cell.to_owned())]);
        Ok(())
    }

    fn destination_error(&self) -> Option<&'static str> {
        if let Some(id) = &self.library {
            if self.expected_catalog.library(id).is_none() {
                return Some("lab.recipe.destination_missing");
            }
        } else if self.new_library.trim().is_empty()
            || self.new_library.chars().count() > 200
            || self.new_library.chars().any(char::is_control)
        {
            return Some("lab.recipe.destination_required");
        }
        None
    }

    fn admission_key(&self, store: &MaterialsStore) -> Option<&'static str> {
        if self.expected_catalog != store.catalog {
            Some("lab.recipe.catalog_changed")
        } else if store.warning.is_some() {
            Some("materials_storage_protected")
        } else if store.busy() {
            Some("materials_operation_busy")
        } else {
            self.destination_error().or(self.metadata.validation_key())
        }
    }

    fn catalog_proposal(&self) -> Result<MaterialLibraries, String> {
        if let Some(key) = self.destination_error() {
            return Err(key.into());
        }
        if !self.metadata.valid() {
            return Err("Complete valid recipe details".into());
        }
        let (mut catalog, library_id) = if let Some(id) = &self.library {
            (self.expected_catalog.clone(), id.clone())
        } else {
            let id = super::super::materials::fresh_library_id(&self.expected_catalog)?;
            let library = MaterialLibrary::new(id.clone(), self.new_library.trim())
                .map_err(|e| e.to_string())?;
            (
                self.expected_catalog
                    .with_library(library)
                    .map_err(|e| e.to_string())?,
                id,
            )
        };
        let id = super::super::materials::fresh_recipe_id(&catalog, &library_id)?;
        let recipe = super::super::materials::recipe_from_metadata(
            id,
            self.metadata.clone(),
            self.program.clone(),
        )?;
        let library = catalog
            .library(&library_id)
            .ok_or("Destination library no longer exists")?
            .with_recipe(recipe)
            .map_err(|e| e.to_string())?;
        catalog = catalog.with_library(library).map_err(|e| e.to_string())?;
        Ok(catalog)
    }

    fn poll_save(&mut self, store: &MaterialsStore) -> bool {
        if self.pending.is_some() && !store.busy() {
            if self.pending.as_ref() == Some(&store.catalog) {
                return true;
            }
            self.failed(
                store
                    .error
                    .clone()
                    .unwrap_or_else(|| "The saved catalog did not match this recipe draft".into()),
            );
        }
        false
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        preferences: &Preferences,
        store: &MaterialsStore,
        preferences_path: &std::path::Path,
    ) -> RecipeAction {
        if self.poll_save(store) {
            return RecipeAction::Done;
        }
        if let Some(editor) = &mut self.program_editor {
            match editor.show(ctx) {
                LayerEditorAction::None => {}
                LayerEditorAction::Cancel => self.program_editor = None,
                LayerEditorAction::Apply { layers, .. } => {
                    if let Some(layer) = layers.into_iter().next() {
                        self.program = layer.program;
                    }
                    self.program_editor = None;
                }
            }
            return RecipeAction::None;
        }
        let publishing = self.pending.is_some();
        let mut action = RecipeAction::None;
        let response = egui::Modal::new(egui::Id::new("calibration-new-material-recipe"))
            .frame(egui::Frame::popup(&ctx.style()).inner_margin(egui::Margin::same(14)))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(480., 640.));
                // Metadata rows + description + destination + program action + footer.
                // Include a real feedback line even when currently absent, so validation
                // does not resize the modal while typing.
                let row = ui.spacing().interact_size.y.max(24.);
                let target_height = 96.
                    + 8. * (row + ui.spacing().item_spacing.y)
                    + 64.
                    + if self.library.is_none() {
                        2. * (row + ui.spacing().item_spacing.y)
                    } else {
                        0.
                    };
                ui.set_height((ctx.screen_rect().height() - 64.).clamp(320., target_height));
                ui.heading(tr(ctx, "lab.recipe.title"));
                ui.add_space(8.);
                let feedback = if publishing {
                    Some("lab.recipe.saving")
                } else if self.error.is_some() {
                    Some("lab.recipe.error")
                } else {
                    self.admission_key(store)
                };
                let tone = if publishing {
                    super::super::form_controls::FeedbackTone::Information
                } else if self.error.is_some() {
                    super::super::form_controls::FeedbackTone::Error
                } else {
                    super::super::form_controls::FeedbackTone::Warning
                };
                super::super::form_controls::feedback(ui, feedback, tone);
                let footer = super::super::editor_footer::EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(&mut body, |ui| {
                        ui.add_enabled_ui(!publishing, |ui| {
                            ui.label(tr(ctx, "materials_library"));
                            let selected = self
                                .library
                                .as_ref()
                                .and_then(|id| self.expected_catalog.library(id))
                                .map(|l| l.name.clone())
                                .unwrap_or_else(|| tr(ctx, "lab.recipe.new_library"));
                            egui::ComboBox::from_id_salt("calibration-recipe-library")
                                .width(ui.available_width())
                                .truncate()
                                .selected_text(&selected)
                                .show_ui(ui, |ui| {
                                    let width = ui.available_width();
                                    for library in self.expected_catalog.libraries() {
                                        let response = super::super::form_controls::catalog_row(
                                            ui,
                                            self.library.as_ref() == Some(&library.id),
                                            &library.name,
                                            width,
                                        )
                                        .on_hover_text(&library.name);
                                        if response.clicked() {
                                            self.library = Some(library.id.clone());
                                        }
                                    }
                                    ui.selectable_value(
                                        &mut self.library,
                                        None,
                                        tr(ctx, "lab.recipe.new_library"),
                                    );
                                })
                                .response
                                .on_hover_text(&selected);
                            if self.library.is_none() {
                                ui.label(tr(ctx, "lab.recipe.library_name"));
                                ui.add_sized(
                                    [
                                        ui.available_width(),
                                        super::super::form_controls::FIELD_HEIGHT,
                                    ],
                                    egui::TextEdit::singleline(&mut self.new_library)
                                        .char_limit(200),
                                );
                            }
                            ui.add_space(8.);
                            super::super::materials_panel::metadata_fields_with_feedback(
                                ui,
                                &mut self.metadata,
                                false,
                            );
                            ui.add_space(8.);
                            if ui
                                .add_sized(
                                    [ui.available_width(), 32.],
                                    egui::Button::new(tr(ctx, "lab.recipe.program")),
                                )
                                .clicked()
                            {
                                match self.open_program(preferences) {
                                    Ok(editor) => {
                                        self.program_editor =
                                            Some(editor.with_symbols(preferences_path))
                                    }
                                    Err(error) => self.error = Some(error),
                                }
                            }
                        });
                        if let Some(error) = self.error.as_ref().or(store.warning.as_ref()) {
                            super::super::form_controls::error_details(
                                ui,
                                "lab.recipe.error",
                                error,
                            );
                        }
                    });
                let valid = !publishing && self.admission_key(store).is_none();
                let controls = ui
                    .add_enabled_ui(!publishing, |ui| {
                        footer.actions_with_label(ui, valid, "lab.recipe.save")
                    })
                    .inner;
                if controls.cancel {
                    action = RecipeAction::Cancel;
                }
                if controls.apply {
                    match self.catalog_proposal() {
                        Ok(next) => {
                            self.pending = Some(next.clone());
                            action = RecipeAction::Save(Box::new(next));
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
            });
        if response.should_close() && !publishing {
            action = RecipeAction::Cancel;
        }
        action
    }

    fn open_program(&self, preferences: &Preferences) -> Result<LayerEditor, String> {
        let layer = Layer {
            id: 1,
            job_id: 0,
            name: self.metadata.name.clone(),
            color: [22, 121, 160],
            palette_key: None,
            enabled: true,
            view_enabled: true,
            air_assist: false,
            program: self.program.clone(),
            material_links: MaterialLinks::default(),
        };
        let next = self
            .program
            .stages()
            .iter()
            .map(|s| s.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("Stage identity overflow")?;
        LayerEditor::new(self.source_revision, &[layer], Some(1), preferences, next)
            .map(LayerEditor::for_material_recipe)
    }
}

fn sample_program(sample: &calibration::Recipe) -> Result<ProcessingProgram, String> {
    sample.processing_program()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn stored() -> calibration::StoredCalibration {
        let mut config = CalibrationConfig::default();
        config.horizontal.values = vec![10.125, 42.987654321];
        config.vertical.as_mut().unwrap().values = vec![251.5, 1000.125];
        calibration::StoredCalibration {
            schema_version: 1,
            publication: None,
            config,
            results: vec![],
        }
    }

    fn wait(store: &mut MaterialsStore) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while store.busy() && Instant::now() < deadline {
            store.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!store.busy());
    }

    #[test]
    fn destination_and_catalog_admission_block_before_publication_without_losing_draft() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = MaterialsStore::load(directory.path().join("materials.json"));
        let mut draft = RecipeDraft::new(&stored(), "R2C2", &store.catalog, 7).unwrap();
        assert_eq!(
            draft.admission_key(&store),
            Some("lab.recipe.destination_required")
        );
        draft.new_library = "è".repeat(200);
        assert!(draft.admission_key(&store).is_none());
        draft.new_library.push('x');
        assert!(draft.catalog_proposal().is_err());
        draft.new_library = "Synthetic".into();
        let program = draft.program.clone();
        store.catalog = draft.catalog_proposal().unwrap();
        assert_eq!(
            draft.admission_key(&store),
            Some("lab.recipe.catalog_changed")
        );
        assert_eq!(draft.program, program);
        assert_eq!(draft.new_library, "Synthetic");
    }

    #[test]
    fn generated_recipe_name_uses_active_locale_only_at_creation() {
        use crate::app::localization::{set_locale, UiLocale};
        let ctx = egui::Context::default();
        set_locale(&ctx, UiLocale::Italian);
        let mut draft =
            RecipeDraft::new(&stored(), "R2C2", &MaterialLibraries::default(), 0).unwrap();
        draft.initialize_name(&ctx, "R2C2").unwrap();
        assert_eq!(draft.metadata.name, "Provino materiale · R2C2");
        assert_eq!(draft.program.stages()[0].name, "Riempimento");
        let exact = draft.program.primary().clone();
        draft.metadata.name = "Operator name".into();
        set_locale(&ctx, UiLocale::English);
        assert_eq!(draft.metadata.name, "Operator name");
        assert_eq!(draft.program.stages()[0].name, "Riempimento");
        assert_eq!(draft.program.primary(), &exact);
        let mut fresh =
            RecipeDraft::new(&stored(), "R1C1", &MaterialLibraries::default(), 0).unwrap();
        fresh.initialize_name(&ctx, "R1C1").unwrap();
        assert_eq!(fresh.metadata.name, "Material test · R1C1");
    }

    #[test]
    fn sample_resolution_and_program_match_generated_vector_cells_exactly() {
        for kind in CalibrationKind::ALL {
            let mut stored = stored();
            stored.config.select_kind(kind);
            stored.config.horizontal.values.truncate(2);
            if let Some(axis) = &mut stored.config.vertical {
                axis.values.truncate(2);
            }
            let generated = calibration::generate(
                &stored.config,
                [400., 400.],
                8.,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            let mut doc = Document::default();
            publish_proposal(&mut doc, &generated, None).unwrap();
            crate::calibration_integrity::verify_job(&doc, doc.active_job, &AtomicBool::new(false))
                .unwrap();
            let expanded = crate::calibration_processing::expand_verified_job(
                &doc,
                doc.active_job,
                &AtomicBool::new(false),
            )
            .unwrap();
            for cell in generated.cells {
                let recipe = stored.recipe_for_cell(&cell.id).unwrap();
                assert_eq!(recipe, cell.recipe);
                let program = sample_program(&recipe).unwrap();
                let layer = expanded
                    .layers
                    .iter()
                    .find(|l| l.name == format!("Calibration {}", cell.id))
                    .unwrap();
                assert_eq!(
                    program.primary(),
                    layer.program.primary(),
                    "{kind:?} {}",
                    cell.id
                );
            }
        }
        assert!(stored().recipe_for_cell("R0C1").is_err());
        assert!(stored().recipe_for_cell("R999C1").is_err());
        assert!(stored().recipe_for_cell("R1C999").is_err());
    }

    #[test]
    fn explicit_new_library_and_new_recipe_never_replace_existing_recipes() {
        let mut draft =
            RecipeDraft::new(&stored(), "R2C2", &MaterialLibraries::default(), 7).unwrap();
        assert!(
            draft.catalog_proposal().is_err(),
            "new library needs an explicit name"
        );
        draft.new_library = "Synthetic materials".into();
        draft.metadata.name = "Precise sample".into();
        let first = draft.catalog_proposal().unwrap();
        assert!(draft.expected_catalog.libraries().is_empty());
        let library = &first.libraries()[0];
        assert_eq!(
            library.recipes()[0].program.primary().power_percent,
            42.987654321
        );
        assert_eq!(
            library.recipes()[0].program.primary().speed_mm_min,
            1000.125
        );
        let mut next = RecipeDraft::new(&stored(), "R2C2", &first, 7).unwrap();
        next.library = Some(library.id.clone());
        next.metadata.name = "Precise sample".into();
        let second = next.catalog_proposal().unwrap();
        let saved = second.library(&library.id).unwrap();
        assert_eq!(saved.recipes().len(), 2);
        assert_eq!(saved.recipes()[0], library.recipes()[0]);
        assert_ne!(saved.recipes()[0].id, saved.recipes()[1].id);
        assert_eq!(saved.recipes()[0].name, saved.recipes()[1].name);
    }

    #[test]
    fn async_save_publishes_verified_catalog_without_document_or_history_changes() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("materials.json");
        app.materials_store = MaterialsStore::load(path.clone());
        let source = stored();
        let output = calibration::generate(
            &source.config,
            app.doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut app.doc, &output, None).unwrap();
        let source = super::super::ownership::resolve(&app.doc, app.doc.groups[0].id)
            .unwrap()
            .stored;
        let before = app.doc.clone();
        let editor =
            CalibrationEditor::from_stored(app.doc.page_size(), app.doc.groups[0].id, &source);
        let mut draft =
            RecipeDraft::new(&source, "R2C2", &app.materials_store.catalog, app.revision).unwrap();
        draft.new_library = "Synthetic".into();
        let next = draft.catalog_proposal().unwrap();
        app.save_calibration_recipe(&editor, &draft, next.clone())
            .unwrap();
        draft.pending = Some(next.clone());
        wait(&mut app.materials_store);
        assert!(draft.poll_save(&app.materials_store));
        assert_eq!(app.materials_store.catalog, next);
        assert_eq!(
            crate::material_storage::load_material_libraries(&path).libraries,
            next
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn stale_source_catalog_and_disk_failure_preserve_draft_and_document() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("materials.json");
        app.materials_store = MaterialsStore::load(path.clone());
        let source = stored();
        let output = calibration::generate(
            &source.config,
            app.doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut app.doc, &output, None).unwrap();
        let source = super::super::ownership::resolve(&app.doc, app.doc.groups[0].id)
            .unwrap()
            .stored;
        let editor =
            CalibrationEditor::from_stored(app.doc.page_size(), app.doc.groups[0].id, &source);
        let mut draft = RecipeDraft::new(
            &source,
            "R1C1",
            &app.materials_store.catalog,
            app.revision + 1,
        )
        .unwrap();
        draft.new_library = "Synthetic".into();
        let next = draft.catalog_proposal().unwrap();
        let before = app.doc.clone();
        assert!(app
            .save_calibration_recipe(&editor, &draft, next.clone())
            .is_err());
        draft.source_revision = app.revision;
        app.materials_store.catalog = next.clone();
        assert!(app
            .save_calibration_recipe(&editor, &draft, next.clone())
            .is_err());
        app.materials_store.catalog = MaterialLibraries::default();
        std::fs::write(&path, b"broken catalog").unwrap();
        app.save_calibration_recipe(&editor, &draft, next.clone())
            .unwrap();
        draft.pending = Some(next);
        wait(&mut app.materials_store);
        assert!(!draft.poll_save(&app.materials_store));
        assert!(draft.error.is_some());
        assert!(draft.pending.is_none());
        assert_eq!(draft.new_library, "Synthetic");
        assert_eq!(std::fs::read(&path).unwrap(), b"broken catalog");
        assert!(app.materials_store.catalog.libraries().is_empty());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn image_tone_is_never_silently_dropped_and_program_editor_is_a_draft() {
        let mut source = stored();
        source.config.select_kind(CalibrationKind::Dither);
        let image = RecipeDraft::new(&source, "R1C1", &MaterialLibraries::default(), 0).unwrap();
        assert_eq!(
            image.program.primary().image_tone,
            source.recipe_for_cell("R1C1").unwrap().image_tone()
        );
        let before_image = image.program.clone();
        let _review = image.open_program(&Preferences::default()).unwrap();
        assert_eq!(image.program, before_image);
        let draft = RecipeDraft::new(&stored(), "R1C2", &MaterialLibraries::default(), 0).unwrap();
        let before = draft.program.clone();
        let _editor = draft.open_program(&Preferences::default()).unwrap();
        assert_eq!(draft.program, before);
    }
}
