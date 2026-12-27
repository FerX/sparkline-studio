//! Host admission for the retained Materials panel.
//!
//! The panel emits typed intents only. This module resolves them against the
//! current catalog/document, publishes catalog files off the UI thread and
//! adopts document proposals through the shared one-history transaction path.

use super::layer_editor::{LayerEditor, LayerEditorAction};
use super::materials_panel::{
    MaterialDestination, MaterialImportReview, MaterialsAction, MaterialsPanelInput,
    RecipeMetadataDraft,
};
use super::*;
use crate::document::{Layer, LayerId};
use crate::material_contract::{LibraryId, MaterialLinks, ProcessingFamily, RecipeId};
use crate::material_operations::{
    adopt_material_proposal, capture_family_program, document_link_status, propose_apply_family,
    propose_link_family, propose_refresh_family, propose_unlink_family,
};
use crate::materials::{
    import_library_as_new, merge_library_recipes, MaterialLibraries, MaterialLibrary,
    MaterialRecipe,
};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

static NEXT_MATERIAL_ID: AtomicU64 = AtomicU64::new(1);

pub(super) struct MaterialProgramEditor {
    editor: LayerEditor,
    library_id: LibraryId,
    recipe_id: RecipeId,
    expected_recipe: MaterialRecipe,
}

enum MaterialFileResult {
    Import(Result<MaterialLibrary, String>),
    Export(Result<(), String>),
}

pub(super) struct MaterialFileJob {
    receiver: mpsc::Receiver<MaterialFileResult>,
}

pub(super) struct MaterialImportReviewState {
    token: u64,
    incoming: MaterialLibrary,
    expected_catalog: MaterialLibraries,
    publishing: bool,
}

impl Studio {
    pub(super) fn materials_contents(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let machine_busy = self.machine_busy();
        let reference_machines = self.machine_ui.material_references();
        let active = self.active_machine_profile();
        let document = &self.doc;
        let catalog = &self.materials_store.catalog;
        let mut destinations = Vec::new();
        for layer in document.active_job_layers() {
            for family in [ProcessingFamily::Vector, ProcessingFamily::Image] {
                if layer
                    .program
                    .stages()
                    .iter()
                    .any(|stage| family.contains(stage.recipe.mode))
                {
                    destinations.push(MaterialDestination {
                        layer_id: layer.id,
                        layer_name: layer.name.as_str(),
                        color: layer.color,
                        family,
                        program: &layer.program,
                        link_status: document_link_status(document, layer.id, catalog, family)
                            .ok()
                            .flatten(),
                    });
                }
            }
        }
        let pending_import = self
            .material_import_review
            .as_ref()
            .filter(|review| !review.publishing)
            .map(|review| MaterialImportReview {
                token: review.token,
                incoming_name: review.incoming.name.as_str(),
                recipe_count: review.incoming.recipes().len(),
                library_identity_conflict: self
                    .materials_store
                    .catalog
                    .library(&review.incoming.id)
                    .is_some(),
                library_name_conflict: self
                    .materials_store
                    .catalog
                    .libraries()
                    .iter()
                    .any(|library| library.name.eq_ignore_ascii_case(&review.incoming.name)),
            });
        let input = MaterialsPanelInput {
            source_revision: self.revision,
            libraries: catalog,
            destinations: &destinations,
            machine_busy,
            storage_busy: self.materials_store.busy()
                || self.material_file_job.is_some()
                || self.materials_program_editor.is_some(),
            storage_notice: self.materials_store.error.as_deref(),
            storage_blocked_reason: self.materials_store.warning.as_deref(),
            active_machine: active.as_ref().map(|m| m.id.as_str()),
            shortcuts: &self.preferences.material_shortcuts,
            reference_machines: &reference_machines,
            pending_import,
        };
        let actions = self.materials_panel.show(ctx, ui, input);
        for action in actions {
            self.handle_material_action(action);
        }
    }

    pub(super) fn poll_materials(&mut self, ctx: &egui::Context) {
        if self.materials_store.poll() {
            let import_publication = self
                .material_import_review
                .as_ref()
                .is_some_and(|review| review.publishing);
            if import_publication && self.materials_store.error.is_none() {
                self.material_import_review = None;
                self.notice = self.notice_text("materials.library_imported");
            } else {
                if import_publication {
                    if let Some(review) = &mut self.material_import_review {
                        review.publishing = false;
                    }
                }
                if let Some(error) = self.materials_store.error.clone() {
                    self.fail_notice("materials.save_failed", error);
                } else {
                    self.notice = self.notice_text("materials.libraries_saved");
                }
            }
            ctx.request_repaint();
        } else if self.materials_store.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
        let Some(job) = &self.material_file_job else {
            return;
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.material_file_job = None;
                self.fail_notice(
                    "materials.file_worker_stopped",
                    "The material file worker stopped unexpectedly",
                );
                return;
            }
        };
        self.material_file_job = None;
        match result {
            MaterialFileResult::Import(Ok(incoming)) => {
                self.materials_store.error = None;
                self.material_import_review = Some(MaterialImportReviewState {
                    token: next_token(),
                    incoming,
                    expected_catalog: self.materials_store.catalog.clone(),
                    publishing: false,
                });
                self.notice = self.notice_text("materials.review_import");
            }
            MaterialFileResult::Import(Err(error)) | MaterialFileResult::Export(Err(error)) => {
                self.materials_store.error = Some(error.clone());
                self.fail_notice("materials.file_operation_failed", error);
            }
            MaterialFileResult::Export(Ok(())) => {
                self.materials_store.error = None;
                self.notice = self.notice_text("materials.library_exported");
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn material_program_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.materials_program_editor.take() else {
            return;
        };
        if self.machine_busy() {
            self.notice = self.notice_text("materials.stop_machine_recipe");
            return;
        }
        match state.editor.show(ctx) {
            LayerEditorAction::None => self.materials_program_editor = Some(state),
            LayerEditorAction::Cancel => {
                self.notice = self.notice_text("materials.recipe_cancelled");
            }
            LayerEditorAction::Apply { layers, .. } => {
                let Some(layer) = layers.into_iter().next() else {
                    self.notice = self.notice_text("materials.recipe_no_program");
                    return;
                };
                let result = self.update_catalog_if_recipe_current(
                    &state.library_id,
                    &state.recipe_id,
                    &state.expected_recipe,
                    |mut recipe| {
                        recipe.program = layer.program;
                        recipe
                    },
                );
                if let Err(error) = result {
                    self.fail_notice("materials.recipe_update_failed", error);
                    self.materials_program_editor = Some(state);
                }
            }
        }
    }

    pub(super) fn handle_material_action(&mut self, action: MaterialsAction) {
        if self.machine_busy() && !matches!(action, MaterialsAction::CancelImport { .. }) {
            self.notice = self.notice_text("materials.stop_machine");
            return;
        }
        let review_action = matches!(
            action,
            MaterialsAction::ConfirmImportAsNew { .. }
                | MaterialsAction::ConfirmImportMerge { .. }
                | MaterialsAction::CancelImport { .. }
        );
        if self.material_import_review.is_some() && !review_action {
            self.notice = self.notice_text("materials.finish_import_review");
            return;
        }
        let result = self.handle_material_action_inner(action);
        if let Err(error) = result {
            self.fail_notice("materials.action_failed", error);
        }
    }

    fn handle_material_action_inner(&mut self, action: MaterialsAction) -> Result<(), String> {
        match action {
            MaterialsAction::Favorite {
                library_id,
                recipe_id,
            } => {
                self.recipe(&library_id, &recipe_id)?;
                self.update_material_shortcuts(library_id, recipe_id, true);
                Ok(())
            }
            MaterialsAction::SelectLibrary { library_id } => {
                let next = self
                    .materials_store
                    .catalog
                    .select_library(&library_id)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::Apply {
                layer_id,
                family,
                library_id,
                recipe_id,
                source_revision,
            } => {
                self.require_revision(source_revision)?;
                self.require_active_job_layer(layer_id)?;
                let recipe = self.recipe(&library_id, &recipe_id)?.clone();
                let proposal = propose_apply_family(&self.doc, layer_id, &recipe, family)
                    .map_err(|error| error.to_string())?;
                self.adopt_material_document(proposal, "materials.recipe_applied")?;
                self.update_material_shortcuts(library_id, recipe_id, false);
                Ok(())
            }
            MaterialsAction::Link {
                layer_id,
                family,
                library_id,
                recipe_id,
                source_revision,
            } => {
                self.require_revision(source_revision)?;
                self.require_active_job_layer(layer_id)?;
                let recipe = self.recipe(&library_id, &recipe_id)?.clone();
                let proposal =
                    propose_link_family(&self.doc, layer_id, library_id.clone(), &recipe, family)
                        .map_err(|error| error.to_string())?;
                self.adopt_material_document(proposal, "materials.recipe_linked")?;
                self.update_material_shortcuts(library_id, recipe_id, false);
                Ok(())
            }
            MaterialsAction::Refresh {
                layer_id,
                family,
                source_revision,
            } => {
                self.require_revision(source_revision)?;
                self.require_active_job_layer(layer_id)?;
                let proposal = propose_refresh_family(
                    &self.doc,
                    layer_id,
                    &self.materials_store.catalog,
                    family,
                )
                .map_err(|error| error.to_string())?;
                self.adopt_material_document(proposal, "materials.link_refreshed")
            }
            MaterialsAction::Unlink {
                layer_id,
                family,
                source_revision,
            } => {
                self.require_revision(source_revision)?;
                self.require_active_job_layer(layer_id)?;
                let proposal = propose_unlink_family(&self.doc, layer_id, family)
                    .map_err(|error| error.to_string())?;
                self.adopt_material_document(proposal, "materials.link_removed")
            }
            MaterialsAction::CaptureRecipe {
                library_id,
                destination_layer_id,
                family,
                metadata,
                source_revision,
            } => {
                self.require_revision(source_revision)?;
                self.require_active_job_layer(destination_layer_id)?;
                let program = capture_family_program(&self.doc, destination_layer_id, family)
                    .map_err(|error| error.to_string())?;
                let id = fresh_recipe_id(&self.materials_store.catalog, &library_id)?;
                let recipe = recipe_from_metadata(id, metadata, program)?;
                let library = self
                    .library(&library_id)?
                    .with_recipe(recipe)
                    .map_err(|error| error.to_string())?;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::CreateLibrary { name } => {
                let id = fresh_library_id(&self.materials_store.catalog)?;
                let library = MaterialLibrary::new(id, name).map_err(|error| error.to_string())?;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::RenameLibrary { library_id, name } => {
                let mut library = self.library(&library_id)?.clone();
                library.name = name;
                library.validate().map_err(|error| error.to_string())?;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::SetLibraryLoaded { library_id, loaded } => {
                let mut library = self.library(&library_id)?.clone();
                library.loaded = loaded;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::DeleteLibrary { library_id } => {
                let next = self
                    .materials_store
                    .catalog
                    .without_library(&library_id)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::ImportLibrary => self.start_material_import(),
            MaterialsAction::ConfirmImportAsNew { token } => {
                let review = self.take_import_review(token)?;
                let (next, _) = import_library_as_new(&review.expected_catalog, &review.incoming)
                    .map_err(|error| error.to_string())?;
                self.publish_reviewed_import(review, next)
            }
            MaterialsAction::ConfirmImportMerge {
                token,
                destination_library_id,
                conflict_policy,
            } => {
                let review = self.take_import_review(token)?;
                let destination = review
                    .expected_catalog
                    .library(&destination_library_id)
                    .ok_or("The destination material library no longer exists")?;
                let (merged, _) =
                    merge_library_recipes(destination, &review.incoming, conflict_policy)
                        .map_err(|error| error.to_string())?;
                let next = review
                    .expected_catalog
                    .with_library(merged)
                    .map_err(|error| error.to_string())?;
                self.publish_reviewed_import(review, next)
            }
            MaterialsAction::CancelImport { token } => {
                if self
                    .material_import_review
                    .as_ref()
                    .is_some_and(|review| review.token == token && !review.publishing)
                {
                    self.material_import_review = None;
                    self.notice = self.notice_text("materials.import_cancelled");
                    Ok(())
                } else if self
                    .material_import_review
                    .as_ref()
                    .is_some_and(|review| review.token == token && review.publishing)
                {
                    Err("Wait for the imported material library to finish saving".into())
                } else {
                    Err("The material import review is no longer current".into())
                }
            }
            MaterialsAction::ExportLibrary { library_id } => self.start_material_export(library_id),
            MaterialsAction::SetReferenceMachine {
                library_id,
                reference,
            } => {
                let mut library = self.library(&library_id)?.clone();
                library.reference_machine = reference;
                library.validate().map_err(|error| error.to_string())?;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::UpdateRecipeMetadata {
                library_id,
                recipe_id,
                metadata,
            } => {
                let expected = self.recipe(&library_id, &recipe_id)?.clone();
                self.update_catalog_if_recipe_current(
                    &library_id,
                    &recipe_id,
                    &expected,
                    |recipe| update_recipe_metadata(recipe, metadata),
                )
            }
            MaterialsAction::UpdateRecipeFromDestination {
                library_id,
                recipe_id,
                destination_layer_id,
                family,
                source_revision,
            } => {
                self.require_revision(source_revision)?;
                self.require_active_job_layer(destination_layer_id)?;
                let program = capture_family_program(&self.doc, destination_layer_id, family)
                    .map_err(|error| error.to_string())?;
                let expected = self.recipe(&library_id, &recipe_id)?.clone();
                self.update_catalog_if_recipe_current(
                    &library_id,
                    &recipe_id,
                    &expected,
                    |mut recipe| {
                        recipe.program = program;
                        recipe
                    },
                )
            }
            MaterialsAction::EditRecipeProgram {
                library_id,
                recipe_id,
            } => self.open_material_program_editor(library_id, recipe_id),
            MaterialsAction::DuplicateRecipe {
                library_id,
                recipe_id,
                name,
            } => {
                let library = self.library(&library_id)?;
                let mut recipe = library
                    .recipe(&recipe_id)
                    .cloned()
                    .ok_or("Material recipe does not exist")?;
                recipe.id = fresh_recipe_id(&self.materials_store.catalog, &library_id)?;
                recipe.name = name;
                recipe.validate().map_err(|error| error.to_string())?;
                let next_library = library
                    .with_recipe(recipe)
                    .map_err(|error| error.to_string())?;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(next_library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
            MaterialsAction::DeleteRecipe {
                library_id,
                recipe_id,
            } => {
                let library = self
                    .library(&library_id)?
                    .without_recipe(&recipe_id)
                    .map_err(|error| error.to_string())?;
                let next = self
                    .materials_store
                    .catalog
                    .with_library(library)
                    .map_err(|error| error.to_string())?;
                self.publish_catalog(next)
            }
        }
    }

    fn update_material_shortcuts(&mut self, library: LibraryId, recipe: RecipeId, favorite: bool) {
        let mut draft = self.preferences.clone();
        let shortcuts = &mut draft.material_shortcuts;
        shortcuts.retain_known(&self.materials_store.catalog);
        if favorite {
            shortcuts.toggle((library, recipe));
        } else {
            shortcuts.remember((library, recipe));
        }
        if draft == self.preferences {
            return;
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let saved = crate::preferences::staged::StagedSave::prepare(
            &self.preferences_path,
            Some(&self.preferences),
            &draft,
            &cancel,
        )
        .and_then(|save| save.publish(&cancel));
        match saved {
            Ok(()) => self.preferences = draft,
            Err(error) => self.fail_notice(
                if favorite {
                    "materials.star_failed"
                } else {
                    "materials.recent_failed"
                },
                error.to_string(),
            ),
        }
    }

    fn adopt_material_document(
        &mut self,
        proposal: crate::material_operations::MaterialDocumentProposal,
        notice_key: &str,
    ) -> Result<(), String> {
        let before = self.doc.clone();
        adopt_material_proposal(&mut self.doc, proposal).map_err(|error| error.to_string())?;
        if self.commit_change(before) {
            self.notice = self.notice_text(notice_key);
        }
        Ok(())
    }

    fn open_material_program_editor(
        &mut self,
        library_id: LibraryId,
        recipe_id: RecipeId,
    ) -> Result<(), String> {
        if self.materials_store.busy() {
            return Err("Wait for the current material library save to finish".into());
        }
        let recipe = self.recipe(&library_id, &recipe_id)?.clone();
        let layer = Layer {
            id: 1,
            job_id: 0,
            name: recipe.name.clone(),
            color: [22, 121, 160],
            palette_key: None,
            enabled: true,
            view_enabled: true,
            air_assist: false,
            program: recipe.program.clone(),
            material_links: MaterialLinks::default(),
        };
        let next_stage_id = recipe
            .program
            .stages()
            .iter()
            .map(|stage| stage.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("Material recipe stage identity overflow")?;
        let editor = LayerEditor::new(
            self.revision,
            &[layer],
            Some(1),
            &self.preferences,
            next_stage_id,
        )?
        .for_material_recipe()
        .with_symbols(&self.preferences_path);
        self.materials_program_editor = Some(MaterialProgramEditor {
            editor,
            library_id,
            recipe_id,
            expected_recipe: recipe,
        });
        Ok(())
    }

    fn update_catalog_if_recipe_current(
        &mut self,
        library_id: &LibraryId,
        recipe_id: &RecipeId,
        expected: &MaterialRecipe,
        update: impl FnOnce(MaterialRecipe) -> MaterialRecipe,
    ) -> Result<(), String> {
        let library = self.library(library_id)?;
        let current = library
            .recipe(recipe_id)
            .ok_or("Material recipe does not exist")?;
        if current != expected {
            return Err("The material recipe changed. Reopen it before applying edits".into());
        }
        let updated = update(current.clone());
        updated.validate().map_err(|error| error.to_string())?;
        let library = library
            .with_recipe(updated)
            .map_err(|error| error.to_string())?;
        let next = self
            .materials_store
            .catalog
            .with_library(library)
            .map_err(|error| error.to_string())?;
        self.publish_catalog(next)
    }

    pub(super) fn publish_catalog(&mut self, catalog: MaterialLibraries) -> Result<(), String> {
        self.materials_store.publish(catalog)?;
        self.notice = self.notice_text("materials.saving");
        Ok(())
    }

    fn publish_reviewed_import(
        &mut self,
        mut review: MaterialImportReviewState,
        catalog: MaterialLibraries,
    ) -> Result<(), String> {
        if self.materials_store.catalog != review.expected_catalog {
            self.material_import_review = Some(review);
            return Err("The material catalog changed. Review the import again".into());
        }
        review.publishing = true;
        self.material_import_review = Some(review);
        if let Err(error) = self.publish_catalog(catalog) {
            if let Some(review) = &mut self.material_import_review {
                review.publishing = false;
            }
            return Err(error);
        }
        Ok(())
    }

    fn take_import_review(&mut self, token: u64) -> Result<MaterialImportReviewState, String> {
        let review = self
            .material_import_review
            .take()
            .ok_or("No material import is awaiting review")?;
        if review.publishing {
            self.material_import_review = Some(review);
            return Err("Wait for the imported material library to finish saving".into());
        }
        if review.token != token {
            self.material_import_review = Some(review);
            return Err("The material import review is no longer current".into());
        }
        Ok(review)
    }

    fn start_material_import(&mut self) -> Result<(), String> {
        if self.material_file_job.is_some() || self.materials_store.busy() {
            return Err("Wait for the current material library operation to finish".into());
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter(self.notice_text("file_filter.materials"), &["json"])
            .pick_file()
        else {
            return Ok(());
        };
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("sparkline-material-import".into())
            .spawn(move || {
                let outcome = crate::material_storage::load_material_libraries(&path);
                let result = match outcome.warning {
                    Some(warning) => Err(warning),
                    None if outcome.libraries.libraries().len() != 1 => Err(
                        "Choose an exported file containing exactly one material library".into(),
                    ),
                    None => Ok(outcome.libraries.libraries()[0].clone()),
                };
                let _ = sender.send(MaterialFileResult::Import(result));
            })
            .map_err(|error| format!("Could not start material import: {error}"))?;
        self.material_file_job = Some(MaterialFileJob { receiver });
        self.notice = self.notice_text("materials.reading");
        Ok(())
    }

    fn start_material_export(&mut self, library_id: LibraryId) -> Result<(), String> {
        if self.material_file_job.is_some() || self.materials_store.busy() {
            return Err("Wait for the current material library operation to finish".into());
        }
        let library = self.library(&library_id)?.clone();
        let Some(path) = rfd::FileDialog::new()
            .add_filter(self.notice_text("file_filter.materials"), &["json"])
            .set_file_name("sparkline-material-library.json")
            .save_file()
        else {
            return Ok(());
        };
        let destination = crate::plan_export::DestinationReview::capture(path, true)?;
        let catalog = MaterialLibraries::default()
            .with_library(library)
            .map_err(|error| error.to_string())?;
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("sparkline-material-export".into())
            .spawn(move || {
                let result =
                    crate::material_storage::export_material_libraries(&destination, &catalog)
                        .map_err(|error| error.to_string());
                let _ = sender.send(MaterialFileResult::Export(result));
            })
            .map_err(|error| format!("Could not start material export: {error}"))?;
        self.material_file_job = Some(MaterialFileJob { receiver });
        self.notice = self.notice_text("materials.exporting");
        Ok(())
    }

    fn require_revision(&self, revision: u64) -> Result<(), String> {
        if revision == self.revision {
            Ok(())
        } else {
            Err("The document changed. Review the material destination again".into())
        }
    }

    fn require_active_job_layer(&self, layer_id: LayerId) -> Result<(), String> {
        if self
            .doc
            .layer(layer_id)
            .is_some_and(|layer| layer.job_id == self.doc.active_job)
        {
            Ok(())
        } else {
            Err("The material destination does not belong to the active Job".into())
        }
    }

    fn library(&self, id: &LibraryId) -> Result<&MaterialLibrary, String> {
        self.materials_store
            .catalog
            .library(id)
            .ok_or_else(|| "Material library does not exist".into())
    }

    fn recipe(&self, library: &LibraryId, recipe: &RecipeId) -> Result<&MaterialRecipe, String> {
        self.library(library)?
            .recipe(recipe)
            .ok_or_else(|| "Material recipe does not exist".into())
    }
}

pub(super) fn recipe_from_metadata(
    id: RecipeId,
    metadata: RecipeMetadataDraft,
    program: crate::document::ProcessingProgram,
) -> Result<MaterialRecipe, String> {
    let recipe = MaterialRecipe {
        id,
        name: metadata.name,
        material: metadata.material,
        thickness_mm: metadata.thickness_mm,
        description: metadata.description,
        program,
    };
    recipe.validate().map_err(|error| error.to_string())?;
    Ok(recipe)
}

fn update_recipe_metadata(
    mut recipe: MaterialRecipe,
    metadata: RecipeMetadataDraft,
) -> MaterialRecipe {
    recipe.name = metadata.name;
    recipe.material = metadata.material;
    recipe.thickness_mm = metadata.thickness_mm;
    recipe.description = metadata.description;
    recipe
}

pub(super) fn fresh_library_id(catalog: &MaterialLibraries) -> Result<LibraryId, String> {
    for _ in 0..1_000 {
        let id = LibraryId::new(format!("library-{}", next_token()))?;
        if catalog.library(&id).is_none() {
            return Ok(id);
        }
    }
    Err("Could not allocate a fresh material library identity".into())
}

pub(super) fn fresh_recipe_id(
    catalog: &MaterialLibraries,
    library: &LibraryId,
) -> Result<RecipeId, String> {
    let library = catalog
        .library(library)
        .ok_or("Material library does not exist")?;
    for _ in 0..1_000 {
        let id = RecipeId::new(format!("recipe-{}", next_token()))?;
        if library.recipe(&id).is_none() {
            return Ok(id);
        }
    }
    Err("Could not allocate a fresh material recipe identity".into())
}

fn next_token() -> u64 {
    let serial = NEXT_MATERIAL_ID.fetch_add(1, AtomicOrdering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    nanos ^ serial.rotate_left(17) ^ u64::from(std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ProcessingProgram, ProcessingStage, StageRecipe};

    fn line_recipe(id: &str, speed_mm_min: f64) -> MaterialRecipe {
        MaterialRecipe {
            id: RecipeId::new(id).unwrap(),
            name: "Cut".into(),
            material: "Birch plywood".into(),
            thickness_mm: Some(3.0),
            description: String::new(),
            program: ProcessingProgram::single(ProcessingStage {
                id: 900,
                name: "Line".into(),
                enabled: true,
                recipe: StageRecipe::line(speed_mm_min, 42.0),
            })
            .unwrap(),
        }
    }

    fn catalog_with_recipe() -> (MaterialLibraries, LibraryId, RecipeId) {
        let library_id = LibraryId::new("test-library").unwrap();
        let recipe = line_recipe("test-recipe", 2_345.0);
        let recipe_id = recipe.id.clone();
        let library = MaterialLibrary::new(library_id.clone(), "Test materials")
            .unwrap()
            .with_recipe(recipe)
            .unwrap();
        let catalog = MaterialLibraries::default().with_library(library).unwrap();
        (catalog, library_id, recipe_id)
    }

    fn studio_with_catalog(catalog: MaterialLibraries) -> Studio {
        let mut studio = Studio::initialize(&egui::Context::default(), false, None);
        studio.materials_store.catalog = catalog;
        studio.materials_store.warning = None;
        studio.materials_store.error = None;
        studio
    }

    #[test]
    fn apply_is_one_document_history_transaction() {
        let (catalog, library_id, recipe_id) = catalog_with_recipe();
        let mut studio = studio_with_catalog(catalog);
        let dir = tempfile::tempdir().unwrap();
        studio.preferences_path = dir.path().join("preferences.json");
        let layer_id = studio.doc.active_layer_id();
        let before = studio.doc.clone();

        studio.handle_material_action(MaterialsAction::Apply {
            layer_id,
            family: ProcessingFamily::Vector,
            library_id,
            recipe_id,
            source_revision: studio.revision,
        });

        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(studio.history.undo[0], before);
        assert_eq!(
            studio
                .doc
                .layer(layer_id)
                .unwrap()
                .primary_stage()
                .speed_mm_min,
            2_345.0
        );
        assert!(studio
            .doc
            .layer(layer_id)
            .unwrap()
            .material_links
            .is_empty());
    }

    #[test]
    fn stale_revision_does_not_mutate_document_or_history() {
        for language in [
            crate::preferences::LanguagePreference::English,
            crate::preferences::LanguagePreference::Italian,
        ] {
            let (catalog, library_id, recipe_id) = catalog_with_recipe();
            let mut studio = studio_with_catalog(catalog);
            studio.preferences.display.language = language;
            let before = studio.doc.clone();

            studio.handle_material_action(MaterialsAction::Apply {
                layer_id: studio.doc.active_layer_id(),
                family: ProcessingFamily::Vector,
                library_id,
                recipe_id,
                source_revision: studio.revision + 1,
            });

            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
            assert_eq!(studio.notice, studio.notice_text("materials.action_failed"));
        }
    }

    #[test]
    fn destination_must_belong_to_active_job() {
        let (catalog, library_id, recipe_id) = catalog_with_recipe();
        let mut studio = studio_with_catalog(catalog);
        let other_job_layer = studio.doc.active_layer_id();
        studio.doc.add_job("Second Job").unwrap();
        let before = studio.doc.clone();

        studio.handle_material_action(MaterialsAction::Apply {
            layer_id: other_job_layer,
            family: ProcessingFamily::Vector,
            library_id,
            recipe_id,
            source_revision: studio.revision,
        });

        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        assert_eq!(studio.notice, studio.notice_text("materials.action_failed"));
    }

    #[test]
    fn failed_import_publication_keeps_review_for_retry() {
        let mut studio = studio_with_catalog(MaterialLibraries::default());
        studio.materials_store.warning = Some("synthetic protected catalog".into());
        studio.material_import_review = Some(MaterialImportReviewState {
            token: 77,
            incoming: MaterialLibrary::new(LibraryId::new("incoming-library").unwrap(), "Incoming")
                .unwrap(),
            expected_catalog: studio.materials_store.catalog.clone(),
            publishing: false,
        });

        studio.handle_material_action(MaterialsAction::ConfirmImportAsNew { token: 77 });

        assert_eq!(
            studio
                .material_import_review
                .as_ref()
                .map(|review| review.token),
            Some(77)
        );
        assert_eq!(studio.notice, studio.notice_text("materials.action_failed"));
    }

    #[test]
    fn asynchronous_import_write_failure_restores_review_for_retry() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("blocked-parent");
        let path = parent.join("materials.json");
        let mut studio = studio_with_catalog(MaterialLibraries::default());
        studio.materials_store = super::super::materials_store::MaterialsStore::load(path);
        std::fs::write(&parent, b"parent became a file").unwrap();
        studio.material_import_review = Some(MaterialImportReviewState {
            token: 88,
            incoming: MaterialLibrary::new(
                LibraryId::new("late-failure-library").unwrap(),
                "Late failure",
            )
            .unwrap(),
            expected_catalog: studio.materials_store.catalog.clone(),
            publishing: false,
        });

        studio.handle_material_action(MaterialsAction::ConfirmImportAsNew { token: 88 });
        assert!(studio.materials_store.busy());
        assert!(studio
            .material_import_review
            .as_ref()
            .is_some_and(|review| review.publishing));

        let context = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while studio.materials_store.busy() {
            studio.poll_materials(&context);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        assert!(studio.materials_store.error.is_some());
        assert!(studio
            .material_import_review
            .as_ref()
            .is_some_and(|review| review.token == 88 && !review.publishing));
        assert!(studio.materials_store.catalog.libraries().is_empty());
    }
}
