//! Retained UI state and typed intents for the local material catalog.
//!
//! This module deliberately does not mutate the document or the catalog.  The
//! application host admits every returned action against the current document
//! revision and persists catalog changes atomically.

use super::localization::{text, text_with};
use crate::document::{LayerId, ProcessingProgram};
use crate::material_operations::{MaterialLinkStatus, ProcessingFamily};
use crate::materials::{
    LibraryId, MachineReference, MaterialLibraries, MaterialLibrary, MaterialRecipe,
    RecipeConflictPolicy, RecipeId,
};
use eframe::egui;

#[derive(Clone, Copy, Debug)]
pub(super) struct MaterialDestination<'a> {
    pub layer_id: LayerId,
    pub layer_name: &'a str,
    pub color: [u8; 3],
    pub family: ProcessingFamily,
    pub program: &'a ProcessingProgram,
    pub link_status: Option<MaterialLinkStatus>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MaterialsPanelInput<'a> {
    pub source_revision: u64,
    pub libraries: &'a MaterialLibraries,
    pub destinations: &'a [MaterialDestination<'a>],
    pub machine_busy: bool,
    pub storage_busy: bool,
    /// Persistent, recoverable catalog I/O feedback. It does not by itself
    /// disable retrying a catalog mutation.
    pub storage_notice: Option<&'a str>,
    /// A protection reason such as an unreadable existing file that must not be
    /// overwritten. The host clears it only after an explicit recovery path.
    pub storage_blocked_reason: Option<&'a str>,
    pub reference_machines: &'a [MachineReference],
    pub pending_import: Option<MaterialImportReview<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MaterialImportReview<'a> {
    pub token: u64,
    pub incoming_name: &'a str,
    pub recipe_count: usize,
    pub library_identity_conflict: bool,
    pub library_name_conflict: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RecipeMetadataDraft {
    pub name: String,
    pub material: String,
    pub thickness_mm: Option<f64>,
    pub description: String,
}

impl RecipeMetadataDraft {
    fn from_recipe(recipe: &MaterialRecipe) -> Self {
        Self {
            name: recipe.name.clone(),
            material: recipe.material.clone(),
            thickness_mm: recipe.thickness_mm,
            description: recipe.description.clone(),
        }
    }

    pub(super) fn validation_key(&self) -> Option<&'static str> {
        if !plain_name_valid(&self.name) {
            Some("materials.validation.name")
        } else if self.material.chars().count() > 200 || self.material.chars().any(char::is_control)
        {
            Some("materials.validation.material")
        } else if self.description.chars().count() > 2_000
            || self
                .description
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            Some("materials.validation.description")
        } else if self
            .thickness_mm
            .is_some_and(|v| !v.is_finite() || !(0.001..=10_000.).contains(&v))
        {
            Some("materials.validation.thickness")
        } else {
            None
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.validation_key().is_none()
    }
}

/// Side-effect-free requests. IDs for new libraries and recipes are allocated
/// by the host service, never derived from user-visible names in this panel.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MaterialsAction {
    SelectLibrary {
        library_id: LibraryId,
    },
    Apply {
        layer_id: LayerId,
        family: ProcessingFamily,
        library_id: LibraryId,
        recipe_id: RecipeId,
        source_revision: u64,
    },
    Link {
        layer_id: LayerId,
        family: ProcessingFamily,
        library_id: LibraryId,
        recipe_id: RecipeId,
        source_revision: u64,
    },
    Refresh {
        layer_id: LayerId,
        family: ProcessingFamily,
        source_revision: u64,
    },
    Unlink {
        layer_id: LayerId,
        family: ProcessingFamily,
        source_revision: u64,
    },
    CaptureRecipe {
        library_id: LibraryId,
        destination_layer_id: LayerId,
        family: ProcessingFamily,
        metadata: RecipeMetadataDraft,
        source_revision: u64,
    },
    CreateLibrary {
        name: String,
    },
    RenameLibrary {
        library_id: LibraryId,
        name: String,
    },
    SetLibraryLoaded {
        library_id: LibraryId,
        loaded: bool,
    },
    DeleteLibrary {
        library_id: LibraryId,
    },
    ImportLibrary,
    ConfirmImportAsNew {
        token: u64,
    },
    ConfirmImportMerge {
        token: u64,
        destination_library_id: LibraryId,
        conflict_policy: RecipeConflictPolicy,
    },
    CancelImport {
        token: u64,
    },
    ExportLibrary {
        library_id: LibraryId,
    },
    SetReferenceMachine {
        library_id: LibraryId,
        reference: Option<MachineReference>,
    },
    UpdateRecipeMetadata {
        library_id: LibraryId,
        recipe_id: RecipeId,
        metadata: RecipeMetadataDraft,
    },
    UpdateRecipeFromDestination {
        library_id: LibraryId,
        recipe_id: RecipeId,
        destination_layer_id: LayerId,
        family: ProcessingFamily,
        source_revision: u64,
    },
    EditRecipeProgram {
        library_id: LibraryId,
        recipe_id: RecipeId,
    },
    DuplicateRecipe {
        library_id: LibraryId,
        recipe_id: RecipeId,
        name: String,
    },
    DeleteRecipe {
        library_id: LibraryId,
        recipe_id: RecipeId,
    },
}

/// UI admission mirrors the existing family checks without parsing backend text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecipeAdmission {
    SelectRecipe,
    SelectDestination,
    DestinationFamilyMissing,
    RecipeFamilyMissing,
    GlobalPassesDiffer,
}

impl RecipeAdmission {
    fn key(self) -> &'static str {
        match self {
            Self::SelectRecipe => "materials_choose_recipe",
            Self::SelectDestination => "materials_select_destination",
            Self::DestinationFamilyMissing => "materials_destination_family_missing",
            Self::RecipeFamilyMissing => "materials_recipe_family_missing",
            Self::GlobalPassesDiffer => "materials_global_passes_differ",
        }
    }
}

#[derive(Clone, Debug)]
enum InlineForm {
    CreateLibrary {
        name: String,
    },
    RenameLibrary {
        id: LibraryId,
        name: String,
    },
    CaptureRecipe {
        metadata: RecipeMetadataDraft,
    },
    EditRecipe {
        library: LibraryId,
        recipe: RecipeId,
        metadata: RecipeMetadataDraft,
    },
    DuplicateRecipe {
        library: LibraryId,
        recipe: RecipeId,
        name: String,
    },
    ConfirmDeleteLibrary {
        id: LibraryId,
        name: String,
    },
    ConfirmDeleteRecipe {
        library: LibraryId,
        recipe: RecipeId,
        name: String,
    },
    ReferenceMachine {
        library: LibraryId,
        selected: Option<String>,
    },
}

pub(super) struct MaterialsPanel {
    search: String,
    selected_library: Option<LibraryId>,
    selected_recipe: Option<RecipeId>,
    manager_library: Option<LibraryId>,
    manager_recipe: Option<RecipeId>,
    destination_index: usize,
    manager_open: bool,
    form: Option<InlineForm>,
    import_merge: bool,
    import_policy: RecipeConflictPolicy,
}

impl Default for MaterialsPanel {
    fn default() -> Self {
        Self {
            search: String::new(),
            selected_library: None,
            selected_recipe: None,
            manager_library: None,
            manager_recipe: None,
            destination_index: 0,
            manager_open: false,
            form: None,
            import_merge: false,
            import_policy: RecipeConflictPolicy::KeepExisting,
        }
    }
}

impl MaterialsPanel {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn has_modal(&self) -> bool {
        self.manager_open
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
    ) -> Vec<MaterialsAction> {
        self.repair_selection(input.libraries, input.destinations.len());
        let mut actions = Vec::new();
        if let Some(notice) = input.storage_notice {
            super::form_controls::error_details(ui, "materials_storage_notice", notice);
        }
        if let Some(reason) = input.storage_blocked_reason {
            super::form_controls::error_details(ui, "materials_storage_protected", reason);
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(text(ctx, "ui_review.recipe_library"));
            if ui.button(text(ctx, "materials_manage")).clicked() {
                self.manager_open = true;
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("materials-panel-body")
            .max_height(ui.available_height())
            .show(ui, |ui| {
                self.library_selector(ui, input, &mut actions);
                material_field(ui, "materials_search", |ui, caption| {
                    super::form_controls::text_field(
                        ui,
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text(text(ctx, "materials_search_hint")),
                    )
                    .labelled_by(caption);
                });
                ui.separator();

                // Bound recipe browsing; the outer body keeps all actions reachable.
                let list_height = (ui.available_height() - 290.0).clamp(60.0, 240.0);
                egui::ScrollArea::vertical()
                    .id_salt("materials-recipes")
                    .max_height(list_height)
                    .show(ui, |ui| self.recipe_tree(ui, input.libraries, &mut actions));
                ui.separator();
                ui.strong(text(ctx, "ui_review.apply_recipe"));
                self.destination_selector(ui, input.destinations);
                egui::ScrollArea::vertical()
                    .id_salt("material-recipe-summary")
                    .max_height(74.0)
                    .show(ui, |ui| self.recipe_summary(ui, input.libraries));
                self.primary_actions(ui, input, &mut actions);
            });

        self.manager(ctx, input, &mut actions);
        actions
    }

    fn repair_selection(&mut self, libraries: &MaterialLibraries, destinations: usize) {
        // The catalog is adopted only after its asynchronous disk publication.
        // Browsing the manager must not retarget the compact panel or vice versa.
        let published = libraries
            .active()
            .or_else(|| libraries.libraries().iter().find(|library| library.loaded))
            .map(|library| library.id.clone());
        if self.selected_library != published {
            self.selected_library = published;
            self.selected_recipe = None;
        }
        if self.selected_recipe.as_ref().is_some_and(|id| {
            self.selected_library(libraries)
                .and_then(|l| l.recipe(id))
                .is_none()
        }) {
            self.selected_recipe = None;
        }
        if self
            .manager_library
            .as_ref()
            .is_none_or(|id| libraries.library(id).is_none())
        {
            self.manager_library = self.selected_library.clone().or_else(|| {
                libraries
                    .libraries()
                    .first()
                    .map(|library| library.id.clone())
            });
            self.manager_recipe = None;
        }
        if self.manager_recipe.as_ref().is_some_and(|id| {
            self.manager_selected_library(libraries)
                .and_then(|library| library.recipe(id))
                .is_none()
        }) {
            self.manager_recipe = None;
        }
        self.destination_index = self.destination_index.min(destinations.saturating_sub(1));
    }

    fn library_selector(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let current = self.selected_library(input.libraries).map_or_else(
            || text(ui.ctx(), "materials_no_library"),
            |library| library.name.clone(),
        );
        let writable = !input.machine_busy
            && !input.storage_busy
            && input.storage_blocked_reason.is_none()
            && input.pending_import.is_none();
        material_field(ui, "materials_library", |ui, caption| {
            let width = ui.available_width();
            ui.add_enabled_ui(writable, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 24.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_max_width(width);
                        let combo = egui::ComboBox::from_id_salt("materials-active-library")
                            .width(width)
                            .truncate()
                            .selected_text(&current)
                            .show_ui(ui, |ui| {
                                ui.set_max_width(width);
                                for library in
                                    input.libraries.libraries().iter().filter(|l| l.loaded)
                                {
                                    let option = ui
                                        .add(
                                            egui::Button::new(super::form_controls::selected_text(
                                                ui,
                                                library.name.as_str(),
                                                self.selected_library.as_ref() == Some(&library.id),
                                            ))
                                            .selected(
                                                self.selected_library.as_ref() == Some(&library.id),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&library.name);
                                    #[cfg(test)]
                                    ui.ctx().data_mut(|data| {
                                        data.insert_temp(
                                            egui::Id::new((
                                                "materials-library-option",
                                                library.id.as_str(),
                                            )),
                                            option.rect,
                                        )
                                    });
                                    if option.clicked() {
                                        actions.push(MaterialsAction::SelectLibrary {
                                            library_id: library.id.clone(),
                                        });
                                        ui.memory_mut(|memory| memory.close_popup());
                                    }
                                }
                            });
                        let response =
                            super::form_controls::describe_combo(combo.response, caption, &current)
                                .on_hover_text(&current);
                        #[cfg(test)]
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(
                                egui::Id::new("materials-library-selector"),
                                response.rect,
                            )
                        });
                        let _ = response;
                    },
                );
            })
            .response
            .on_disabled_hover_text(text(
                ui.ctx(),
                if input.machine_busy {
                    "materials_machine_busy"
                } else if input.storage_busy {
                    "materials_operation_busy"
                } else if input.pending_import.is_some() {
                    "materials_finish_import"
                } else {
                    "materials_storage_protected"
                },
            ));
        });
    }

    fn recipe_tree(
        &mut self,
        ui: &mut egui::Ui,
        libraries: &MaterialLibraries,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let Some(library) = self.selected_library(libraries) else {
            ui.label(text(ui.ctx(), "materials_no_library_available"));
            if ui
                .button(text(ui.ctx(), "materials_import_library"))
                .clicked()
            {
                actions.push(MaterialsAction::ImportLibrary);
            }
            return;
        };
        let query = self.search.trim().to_lowercase();
        let mut last_group: Option<(String, Option<u64>)> = None;
        let mut found = false;
        for recipe in library.recipes() {
            let haystack = format!(
                "{} {} {}",
                recipe.material,
                recipe.name,
                recipe.thickness_mm.map_or(String::new(), |v| v.to_string())
            )
            .to_lowercase();
            if !query.is_empty() && !query.split_whitespace().all(|term| haystack.contains(term)) {
                continue;
            }
            found = true;
            let group = (
                if recipe.material.trim().is_empty() {
                    text(ui.ctx(), "materials_unspecified")
                } else {
                    recipe.material.clone()
                },
                recipe.thickness_mm.map(f64::to_bits),
            );
            if last_group.as_ref() != Some(&group) {
                let thickness = recipe.thickness_mm.map_or_else(
                    || text(ui.ctx(), "materials_any_thickness"),
                    |v| format!("{} mm", super::ui::format_measurement(ui.ctx(), v)),
                );
                let heading = ui.add(
                    egui::Label::new(super::typography::emphasis(
                        ui,
                        text_with(
                            ui.ctx(),
                            "materials_group",
                            &[("material", group.0.clone()), ("thickness", thickness)],
                        ),
                    ))
                    .wrap(),
                );
                // Display formatting never becomes a catalog key or source value.
                if let Some(value) = recipe.thickness_mm {
                    heading.on_hover_text(format!("{value} mm"));
                }
                last_group = Some(group);
            }
            ui.indent("recipe-row", |ui| {
                let response = super::form_controls::catalog_row(
                    ui,
                    self.selected_recipe.as_ref() == Some(&recipe.id),
                    &recipe.name,
                    ui.available_width(),
                )
                .on_hover_text(format!("{}\n{}", recipe.name, recipe.description));
                if response.clicked() {
                    self.selected_recipe = Some(recipe.id.clone());
                }
            });
        }
        if !found {
            ui.label(text(
                ui.ctx(),
                if query.is_empty() {
                    "materials_no_recipes"
                } else {
                    "materials_no_search_results"
                },
            ));
        }
    }

    fn destination_selector(
        &mut self,
        ui: &mut egui::Ui,
        destinations: &[MaterialDestination<'_>],
    ) {
        if destinations.is_empty() {
            ui.label(text(ui.ctx(), "materials_select_destination"));
            return;
        }
        material_field(ui, "materials_destination", |ui, caption| {
            let width = ui.available_width();
            let current = destination_label(ui.ctx(), destinations[self.destination_index]);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_max_width(width);
                    let combo = egui::ComboBox::from_id_salt("materials-destination")
                        .width(width)
                        .truncate()
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            ui.set_max_width(width);
                            for (index, destination) in destinations.iter().enumerate() {
                                let label = destination_label(ui.ctx(), *destination);
                                if ui
                                    .add(
                                        egui::Button::new(super::form_controls::selected_text(
                                            ui,
                                            label.as_str(),
                                            self.destination_index == index,
                                        ))
                                        .selected(self.destination_index == index)
                                        .truncate(),
                                    )
                                    .on_hover_text(&label)
                                    .clicked()
                                {
                                    self.destination_index = index;
                                    ui.memory_mut(|memory| memory.close_popup());
                                }
                            }
                        });
                    super::form_controls::describe_combo(combo.response, caption, &current)
                        .on_hover_text(&current);
                },
            );
        });
        let destination = destinations[self.destination_index];
        ui.horizontal(|ui| {
            let color = egui::Color32::from_rgb(
                destination.color[0],
                destination.color[1],
                destination.color[2],
            );
            ui.colored_label(color, "●");
            let family_stages = destination
                .program
                .stages()
                .iter()
                .filter(|stage| destination.family.contains(stage.recipe.mode))
                .count();
            ui.small(text_with(
                ui.ctx(),
                "materials_stage_summary",
                &[
                    ("family_stages", family_stages.to_string()),
                    ("passes", destination.program.global_passes().to_string()),
                ],
            ));
        });
    }

    fn recipe_summary(&self, ui: &mut egui::Ui, libraries: &MaterialLibraries) {
        let Some(recipe) = self.selected_recipe(libraries) else {
            return;
        };
        ui.group(|ui| {
            ui.add(egui::Label::new(super::typography::emphasis(ui, &recipe.name)).truncate())
                .on_hover_text(format!("{}\n{}", recipe.name, recipe.description));
            let vector = recipe
                .program
                .stages()
                .iter()
                .filter(|s| ProcessingFamily::Vector.contains(s.recipe.mode))
                .count();
            let image = recipe
                .program
                .stages()
                .iter()
                .filter(|s| ProcessingFamily::Image.contains(s.recipe.mode))
                .count();
            ui.label(text_with(
                ui.ctx(),
                "materials_program_summary",
                &[
                    ("vector", vector.to_string()),
                    ("image", image.to_string()),
                    ("passes", recipe.program.global_passes().to_string()),
                ],
            ));
            for stage in recipe
                .program
                .stages()
                .iter()
                .filter(|s| s.recipe.mode == crate::document::LayerMode::Image)
            {
                let setting = stage.recipe.image_tone.map_or_else(
                    || text(ui.ctx(), "layer_editor.image_tone_inherit"),
                    |tone| {
                        text(
                            ui.ctx(),
                            super::image_tone_controls::dither_key(tone.dither),
                        )
                    },
                );
                ui.add(egui::Label::new(format!("{}: {}", stage.name, setting)).wrap());
            }
        });
    }

    fn primary_actions(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let compatibility = self.compatibility(input);
        let ready = compatibility.is_ok();
        // Applying a reviewed in-memory recipe is a document operation. A local
        // catalog storage warning blocks catalog writes, not this explicit copy.
        let mutable = !input.machine_busy;
        let status = input
            .destinations
            .get(self.destination_index)
            .and_then(|destination| destination.link_status);
        let linked = status.is_some();
        let refreshable = matches!(
            status,
            Some(
                MaterialLinkStatus::Current
                    | MaterialLinkStatus::UpdateAvailable
                    | MaterialLinkStatus::Modified
            )
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    ready && mutable,
                    egui::Button::new(text(ui.ctx(), "materials_apply")),
                )
                .on_disabled_hover_text(text(
                    ui.ctx(),
                    if input.machine_busy {
                        "materials_machine_busy"
                    } else {
                        compatibility
                            .err()
                            .map(RecipeAdmission::key)
                            .unwrap_or("materials_select_recipe_destination")
                    },
                ))
                .clicked()
            {
                self.push_apply(input, false, actions);
            }
            if ui
                .add_enabled(
                    ready && mutable,
                    egui::Button::new(text(ui.ctx(), "materials_apply_link")),
                )
                .on_disabled_hover_text(text(
                    ui.ctx(),
                    if input.machine_busy {
                        "materials_machine_busy"
                    } else {
                        compatibility
                            .err()
                            .map(RecipeAdmission::key)
                            .unwrap_or("materials_select_recipe_destination")
                    },
                ))
                .clicked()
            {
                self.push_apply(input, true, actions);
            }
            if ui
                .add_enabled(
                    refreshable && mutable,
                    egui::Button::new(text(ui.ctx(), "materials_refresh")),
                )
                .on_disabled_hover_text(text(
                    ui.ctx(),
                    if input.machine_busy {
                        "materials_machine_busy"
                    } else {
                        "materials_refresh_unavailable"
                    },
                ))
                .clicked()
            {
                let d = input.destinations[self.destination_index];
                actions.push(MaterialsAction::Refresh {
                    layer_id: d.layer_id,
                    family: d.family,
                    source_revision: input.source_revision,
                });
            }
            if ui
                .add_enabled(
                    linked && mutable,
                    egui::Button::new(text(ui.ctx(), "materials_unlink")),
                )
                .on_disabled_hover_text(text(
                    ui.ctx(),
                    if input.machine_busy {
                        "materials_machine_busy"
                    } else {
                        "materials_unlink_unavailable"
                    },
                ))
                .clicked()
            {
                let d = input.destinations[self.destination_index];
                actions.push(MaterialsAction::Unlink {
                    layer_id: d.layer_id,
                    family: d.family,
                    source_revision: input.source_revision,
                });
            }
        });
        if let Some(destination) = input.destinations.get(self.destination_index) {
            ui.small(text(ui.ctx(), link_status_key(destination.link_status)));
        }
        if let Err(reason) = compatibility {
            ui.colored_label(ui.visuals().warn_fg_color, text(ui.ctx(), reason.key()));
        }
    }

    fn push_apply(
        &self,
        input: MaterialsPanelInput<'_>,
        link: bool,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let Some((library_id, recipe_id)) = self.selected_ids() else {
            return;
        };
        let Some(destination) = input.destinations.get(self.destination_index) else {
            return;
        };
        let common = (
            destination.layer_id,
            destination.family,
            library_id,
            recipe_id,
            input.source_revision,
        );
        actions.push(if link {
            MaterialsAction::Link {
                layer_id: common.0,
                family: common.1,
                library_id: common.2,
                recipe_id: common.3,
                source_revision: common.4,
            }
        } else {
            MaterialsAction::Apply {
                layer_id: common.0,
                family: common.1,
                library_id: common.2,
                recipe_id: common.3,
                source_revision: common.4,
            }
        });
    }

    fn manager(
        &mut self,
        ctx: &egui::Context,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        if !self.manager_open {
            return;
        }
        let mut open = true;
        let title = text(ctx, "materials_manage_title");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("materials-manager"),
            &title,
            |ui| {
                ui.set_width((ctx.screen_rect().width() - 80.).clamp(280., 760.));
                ui.spacing_mut().item_spacing = egui::vec2(10., 8.);
                ui.heading(&title);
                if input.machine_busy {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        text(ctx, "materials_machine_busy"),
                    );
                } else if input.storage_busy {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        text(ctx, "materials_operation_busy"),
                    );
                } else if let Some(reason) = input.storage_blocked_reason {
                    ui.push_id("materials-manager-storage", |ui| {
                        super::form_controls::error_details(
                            ui,
                            "materials_storage_protected",
                            reason,
                        );
                    });
                } else if let Some(notice) = input.storage_notice {
                    ui.push_id("materials-manager-storage", |ui| {
                        super::form_controls::error_details(ui, "materials_storage_notice", notice);
                    });
                }
                ui.separator();
                let body_height = (ctx.screen_rect().height() - 190.0).clamp(280.0, 500.0);
                egui::ScrollArea::vertical()
                    .id_salt("materials-manager-body")
                    .max_height(body_height)
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .inner_margin(super::form_controls::FOCUS_CLEARANCE)
                            .show(ui, |ui| {
                                ui.columns(2, |columns| {
                                    self.manager_libraries(&mut columns[0], input, actions);
                                    self.manager_recipes(&mut columns[1], input, actions);
                                });
                                self.inline_form(ui, input, actions);
                                self.import_review(ui, input, actions);
                            });
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - 104.) * 0.5).max(0.));
                    if ui
                        .add_sized([104., 32.], egui::Button::new(text(ctx, "close")))
                        .clicked()
                    {
                        open = false;
                    }
                });
            },
        );
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("materials-manager-rect"),
                response.response.rect,
            )
        });
        if response.should_close() {
            open = false;
        }
        self.manager_open = open;
        if !open {
            self.form = None;
        }
    }

    fn import_review(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let Some(review) = input.pending_import else {
            return;
        };
        let writable =
            !input.machine_busy && !input.storage_busy && input.storage_blocked_reason.is_none();
        ui.separator();
        ui.label(super::typography::emphasis(
            ui,
            text(ui.ctx(), "materials_review_import"),
        ));
        ui.label(text_with(
            ui.ctx(),
            "materials_import_summary",
            &[
                ("name", review.incoming_name.to_owned()),
                ("count", review.recipe_count.to_string()),
            ],
        ));
        if review.library_identity_conflict || review.library_name_conflict {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                text(ui.ctx(), "materials_import_conflict"),
            );
        }
        ui.radio_value(
            &mut self.import_merge,
            false,
            text(ui.ctx(), "materials_import_new"),
        );
        let can_merge = self.manager_selected_library(input.libraries).is_some();
        ui.add_enabled_ui(can_merge, |ui| {
            ui.radio_value(
                &mut self.import_merge,
                true,
                text(ui.ctx(), "materials_import_merge"),
            );
            if self.import_merge {
                egui::ComboBox::from_label(text(ui.ctx(), "materials_recipe_conflicts"))
                    .selected_text(match self.import_policy {
                        RecipeConflictPolicy::KeepExisting => {
                            text(ui.ctx(), "materials_keep_existing")
                        }
                        RecipeConflictPolicy::Replace => text(ui.ctx(), "materials_replace"),
                        RecipeConflictPolicy::KeepBoth => text(ui.ctx(), "materials_keep_both"),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.import_policy,
                            RecipeConflictPolicy::KeepExisting,
                            text(ui.ctx(), "materials_keep_existing"),
                        );
                        ui.selectable_value(
                            &mut self.import_policy,
                            RecipeConflictPolicy::Replace,
                            text(ui.ctx(), "materials_replace"),
                        );
                        ui.selectable_value(
                            &mut self.import_policy,
                            RecipeConflictPolicy::KeepBoth,
                            text(ui.ctx(), "materials_keep_both"),
                        );
                    });
            }
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    writable,
                    egui::Button::new(text(ui.ctx(), "materials_import")),
                )
                .clicked()
            {
                if self.import_merge {
                    if let Some(library_id) = self.manager_library.clone() {
                        actions.push(MaterialsAction::ConfirmImportMerge {
                            token: review.token,
                            destination_library_id: library_id,
                            conflict_policy: self.import_policy,
                        });
                    }
                } else {
                    actions.push(MaterialsAction::ConfirmImportAsNew {
                        token: review.token,
                    });
                }
            }
            if ui
                .button(text(ui.ctx(), "materials_cancel_import"))
                .clicked()
            {
                actions.push(MaterialsAction::CancelImport {
                    token: review.token,
                });
            }
        });
    }

    fn manager_libraries(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        ui.label(super::typography::emphasis(
            ui,
            text(ui.ctx(), "materials_libraries"),
        ));
        let writable =
            !input.machine_busy && !input.storage_busy && input.storage_blocked_reason.is_none();
        egui::ScrollArea::vertical()
            .id_salt("material-library-manager")
            .max_height(180.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for library in input.libraries.libraries() {
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 30.0).max(1.0);
                        let response = super::form_controls::catalog_row(
                            ui,
                            self.manager_library.as_ref() == Some(&library.id),
                            &library.name,
                            width,
                        )
                        .on_hover_text(&library.name);
                        #[cfg(test)]
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(
                                egui::Id::new(("materials-manager-library", library.id.as_str())),
                                response.rect,
                            )
                        });
                        if response.clicked() {
                            self.manager_library = Some(library.id.clone());
                            self.manager_recipe = None;
                        }
                        let mut loaded = library.loaded;
                        if ui
                            .add_enabled(writable, egui::Checkbox::without_text(&mut loaded))
                            .on_hover_text(text(ui.ctx(), "materials_show_library"))
                            .changed()
                        {
                            actions.push(MaterialsAction::SetLibraryLoaded {
                                library_id: library.id.clone(),
                                loaded,
                            });
                        }
                    });
                }
            });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(writable, egui::Button::new(text(ui.ctx(), "new")))
                .clicked()
            {
                self.form = Some(InlineForm::CreateLibrary {
                    name: String::new(),
                });
            }
            if ui
                .add_enabled(writable, egui::Button::new(text(ui.ctx(), "import")))
                .clicked()
            {
                actions.push(MaterialsAction::ImportLibrary);
            }
            if let Some(library) = self.manager_selected_library(input.libraries) {
                if ui.button(text(ui.ctx(), "export")).clicked() {
                    actions.push(MaterialsAction::ExportLibrary {
                        library_id: library.id.clone(),
                    });
                }
                if ui
                    .add_enabled(writable, egui::Button::new(text(ui.ctx(), "rename")))
                    .clicked()
                {
                    self.form = Some(InlineForm::RenameLibrary {
                        id: library.id.clone(),
                        name: library.name.clone(),
                    });
                }
                if ui
                    .add_enabled(writable, egui::Button::new(text(ui.ctx(), "delete")))
                    .clicked()
                {
                    self.form = Some(InlineForm::ConfirmDeleteLibrary {
                        id: library.id.clone(),
                        name: library.name.clone(),
                    });
                }
            }
        });
        if let Some(library) = self.manager_selected_library(input.libraries) {
            ui.horizontal(|ui| {
                ui.label(library.reference_machine.as_ref().map_or_else(
                    || text(ui.ctx(), "materials_reference_none"),
                    |m| m.name.clone(),
                ));
                if ui
                    .add_enabled(writable, egui::Button::new(text(ui.ctx(), "change")))
                    .clicked()
                {
                    self.form = Some(InlineForm::ReferenceMachine {
                        library: library.id.clone(),
                        selected: library
                            .reference_machine
                            .as_ref()
                            .map(|machine| machine.id.clone()),
                    });
                }
            });
        }
    }

    fn manager_recipes(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        ui.label(super::typography::emphasis(
            ui,
            text(ui.ctx(), "materials_recipes"),
        ));
        let writable =
            !input.machine_busy && !input.storage_busy && input.storage_blocked_reason.is_none();
        let library = self.manager_selected_library(input.libraries);
        egui::ScrollArea::vertical()
            .id_salt("material-recipe-manager")
            .max_height(180.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(library) = library {
                    for recipe in library.recipes() {
                        if super::form_controls::catalog_row(
                            ui,
                            self.manager_recipe.as_ref() == Some(&recipe.id),
                            &recipe.name,
                            ui.available_width(),
                        )
                        .on_hover_text(&recipe.name)
                        .clicked()
                        {
                            self.manager_recipe = Some(recipe.id.clone());
                        }
                    }
                } else {
                    ui.label(text(ui.ctx(), "materials_select_library"));
                }
            });
        let selected = self.manager_selected_recipe(input.libraries).map(|r| {
            (
                r.id.clone(),
                r.name.clone(),
                RecipeMetadataDraft::from_recipe(r),
            )
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    writable && library.is_some() && !input.destinations.is_empty(),
                    egui::Button::new(text(ui.ctx(), "materials_save_from_layer")),
                )
                .clicked()
            {
                self.form = Some(InlineForm::CaptureRecipe {
                    metadata: RecipeMetadataDraft {
                        name: String::new(),
                        material: String::new(),
                        thickness_mm: None,
                        description: String::new(),
                    },
                });
            }
            if let (Some(library), Some((recipe_id, recipe_name, metadata))) =
                (library, selected.as_ref())
            {
                if ui
                    .add_enabled(
                        writable,
                        egui::Button::new(text(ui.ctx(), "materials_edit_details")),
                    )
                    .clicked()
                {
                    self.form = Some(InlineForm::EditRecipe {
                        library: library.id.clone(),
                        recipe: recipe_id.clone(),
                        metadata: metadata.clone(),
                    });
                }
                if ui
                    .add_enabled(
                        writable,
                        egui::Button::new(text(ui.ctx(), "materials_edit_settings")),
                    )
                    .clicked()
                {
                    actions.push(MaterialsAction::EditRecipeProgram {
                        library_id: library.id.clone(),
                        recipe_id: recipe_id.clone(),
                    });
                }
                if ui
                    .add_enabled(writable, egui::Button::new(text(ui.ctx(), "duplicate")))
                    .clicked()
                {
                    self.form = Some(InlineForm::DuplicateRecipe {
                        library: library.id.clone(),
                        recipe: recipe_id.clone(),
                        name: text_with(
                            ui.ctx(),
                            "materials_recipe_copy",
                            &[("name", recipe_name.clone())],
                        ),
                    });
                }
                if ui
                    .add_enabled(writable, egui::Button::new(text(ui.ctx(), "delete")))
                    .clicked()
                {
                    self.form = Some(InlineForm::ConfirmDeleteRecipe {
                        library: library.id.clone(),
                        recipe: recipe_id.clone(),
                        name: recipe_name.clone(),
                    });
                }
                if ui
                    .add_enabled(
                        writable && !input.destinations.is_empty(),
                        egui::Button::new(text(ui.ctx(), "materials_update_from_layer")),
                    )
                    .clicked()
                {
                    let d = input.destinations[self.destination_index];
                    actions.push(MaterialsAction::UpdateRecipeFromDestination {
                        library_id: library.id.clone(),
                        recipe_id: recipe_id.clone(),
                        destination_layer_id: d.layer_id,
                        family: d.family,
                        source_revision: input.source_revision,
                    });
                }
            }
        });
    }

    fn inline_form(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let Some(mut form) = self.form.take() else {
            return;
        };
        ui.separator();
        let mut keep = true;
        let accepted;
        match &mut form {
            InlineForm::CreateLibrary { name } => {
                super::form_controls::labelled_text_input(ui, "materials_new_library_name", name);
                accepted = form_buttons(ui, plain_name_valid(name), &mut keep);
                if accepted {
                    actions.push(MaterialsAction::CreateLibrary {
                        name: name.trim().into(),
                    });
                }
            }
            InlineForm::RenameLibrary { id, name } => {
                super::form_controls::labelled_text_input(ui, "materials_library_name", name);
                accepted = form_buttons(ui, plain_name_valid(name), &mut keep);
                if accepted {
                    actions.push(MaterialsAction::RenameLibrary {
                        library_id: id.clone(),
                        name: name.trim().into(),
                    });
                }
            }
            InlineForm::CaptureRecipe { metadata } => {
                metadata_fields(ui, metadata);
                accepted = form_buttons(
                    ui,
                    metadata.valid()
                        && !input.destinations.is_empty()
                        && self.manager_library.is_some(),
                    &mut keep,
                );
                if accepted {
                    let d = input.destinations[self.destination_index];
                    if let Some(library_id) = self.manager_library.clone() {
                        actions.push(MaterialsAction::CaptureRecipe {
                            library_id,
                            destination_layer_id: d.layer_id,
                            family: d.family,
                            metadata: metadata.clone(),
                            source_revision: input.source_revision,
                        });
                    }
                }
            }
            InlineForm::EditRecipe {
                library,
                recipe,
                metadata,
            } => {
                metadata_fields(ui, metadata);
                accepted = form_buttons(ui, metadata.valid(), &mut keep);
                if accepted {
                    actions.push(MaterialsAction::UpdateRecipeMetadata {
                        library_id: library.clone(),
                        recipe_id: recipe.clone(),
                        metadata: metadata.clone(),
                    });
                }
            }
            InlineForm::DuplicateRecipe {
                library,
                recipe,
                name,
            } => {
                super::form_controls::labelled_text_input(
                    ui,
                    "materials_duplicate_recipe_name",
                    name,
                );
                accepted = form_buttons(ui, plain_name_valid(name), &mut keep);
                if accepted {
                    actions.push(MaterialsAction::DuplicateRecipe {
                        library_id: library.clone(),
                        recipe_id: recipe.clone(),
                        name: name.trim().into(),
                    });
                }
            }
            InlineForm::ConfirmDeleteLibrary { id, name } => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    text_with(
                        ui.ctx(),
                        "materials_delete_library_confirm",
                        &[("name", name.clone())],
                    ),
                );
                accepted = form_buttons(ui, true, &mut keep);
                if accepted {
                    actions.push(MaterialsAction::DeleteLibrary {
                        library_id: id.clone(),
                    });
                }
            }
            InlineForm::ConfirmDeleteRecipe {
                library,
                recipe,
                name,
            } => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    text_with(
                        ui.ctx(),
                        "materials_delete_recipe_confirm",
                        &[("name", name.clone())],
                    ),
                );
                accepted = form_buttons(ui, true, &mut keep);
                if accepted {
                    actions.push(MaterialsAction::DeleteRecipe {
                        library_id: library.clone(),
                        recipe_id: recipe.clone(),
                    });
                }
            }
            InlineForm::ReferenceMachine { library, selected } => {
                let current_reference = input
                    .libraries
                    .library(library)
                    .and_then(|entry| entry.reference_machine.as_ref());
                egui::ComboBox::from_label(text(ui.ctx(), "materials_reference_machine"))
                    .selected_text(
                        selected
                            .as_ref()
                            .and_then(|id| {
                                input
                                    .reference_machines
                                    .iter()
                                    .find(|machine| &machine.id == id)
                            })
                            .or_else(|| {
                                current_reference.filter(|machine| {
                                    selected.as_ref().is_some_and(|id| id == &machine.id)
                                })
                            })
                            .map_or_else(|| text(ui.ctx(), "none"), |machine| machine.name.clone()),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(selected, None, text(ui.ctx(), "none"));
                        for machine in input.reference_machines {
                            ui.selectable_value(selected, Some(machine.id.clone()), &machine.name);
                        }
                    });
                accepted = form_buttons(ui, true, &mut keep);
                if accepted {
                    let reference = selected.as_ref().and_then(|id| {
                        input
                            .reference_machines
                            .iter()
                            .find(|machine| &machine.id == id)
                            .cloned()
                            .or_else(|| {
                                current_reference
                                    .filter(|machine| &machine.id == id)
                                    .cloned()
                            })
                    });
                    actions.push(MaterialsAction::SetReferenceMachine {
                        library_id: library.clone(),
                        reference,
                    });
                }
            }
        }
        if accepted {
            keep = false;
        }
        if keep {
            self.form = Some(form);
        }
    }

    fn selected_library<'a>(
        &self,
        libraries: &'a MaterialLibraries,
    ) -> Option<&'a MaterialLibrary> {
        self.selected_library
            .as_ref()
            .and_then(|id| libraries.library(id))
    }
    fn selected_recipe<'a>(&self, libraries: &'a MaterialLibraries) -> Option<&'a MaterialRecipe> {
        self.selected_library(libraries)?
            .recipe(self.selected_recipe.as_ref()?)
    }
    fn selected_ids(&self) -> Option<(LibraryId, RecipeId)> {
        Some((
            self.selected_library.clone()?,
            self.selected_recipe.clone()?,
        ))
    }
    fn compatibility(&self, input: MaterialsPanelInput<'_>) -> Result<(), RecipeAdmission> {
        let recipe = self
            .selected_recipe(input.libraries)
            .ok_or(RecipeAdmission::SelectRecipe)?;
        let destination = input
            .destinations
            .get(self.destination_index)
            .ok_or(RecipeAdmission::SelectDestination)?;
        let destination_has_family = destination
            .program
            .stages()
            .iter()
            .any(|stage| destination.family.contains(stage.recipe.mode));
        if !destination_has_family {
            return Err(RecipeAdmission::DestinationFamilyMissing);
        }
        let recipe_has_family = recipe
            .program
            .stages()
            .iter()
            .any(|stage| destination.family.contains(stage.recipe.mode));
        if !recipe_has_family {
            return Err(RecipeAdmission::RecipeFamilyMissing);
        }
        let destination_has_other = destination
            .program
            .stages()
            .iter()
            .any(|stage| !destination.family.contains(stage.recipe.mode));
        if destination_has_other
            && destination.program.global_passes() != recipe.program.global_passes()
        {
            return Err(RecipeAdmission::GlobalPassesDiffer);
        }
        Ok(())
    }
    fn manager_selected_library<'a>(
        &self,
        libraries: &'a MaterialLibraries,
    ) -> Option<&'a MaterialLibrary> {
        self.manager_library
            .as_ref()
            .and_then(|id| libraries.library(id))
    }
    fn manager_selected_recipe<'a>(
        &self,
        libraries: &'a MaterialLibraries,
    ) -> Option<&'a MaterialRecipe> {
        self.manager_selected_library(libraries)?
            .recipe(self.manager_recipe.as_ref()?)
    }
}

/// Keep related compact selectors on one aligned row without letting a long
/// selected name expand the dock. The child owns its remaining bounded width.
fn material_field(ui: &mut egui::Ui, key: &str, contents: impl FnOnce(&mut egui::Ui, egui::Id)) {
    ui.horizontal(|ui| {
        let caption = ui.add_sized([80.0, 24.0], egui::Label::new(text(ui.ctx(), key)).wrap());
        let width = ui.available_width().max(1.0);
        ui.allocate_ui_with_layout(
            egui::vec2(width, 24.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(width);
                contents(ui, caption.id);
            },
        );
    });
}

pub(super) fn metadata_fields(ui: &mut egui::Ui, draft: &mut RecipeMetadataDraft) {
    metadata_fields_with_feedback(ui, draft, true);
}

pub(super) fn metadata_fields_with_feedback(
    ui: &mut egui::Ui,
    draft: &mut RecipeMetadataDraft,
    show_feedback: bool,
) {
    use super::form_controls::{label_cell, numeric_field, text_field};
    let label_width = (ui.available_width() * 0.28).min(112.);
    for (key, value) in [("name", &mut draft.name), ("material", &mut draft.material)] {
        ui.horizontal_top(|ui| {
            let label = label_cell(ui, text(ui.ctx(), key), label_width);
            let field = text_field(ui, egui::TextEdit::singleline(value)).labelled_by(label.id);
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("material-field-paint", key)),
                    (field.rect, ui.clip_rect()),
                );
            });
            let _ = field;
        });
    }
    ui.horizontal_top(|ui| {
        let label = label_cell(ui, text(ui.ctx(), "thickness"), label_width);
        let mut has = draft.thickness_mm.is_some();
        if ui.checkbox(&mut has, text(ui.ctx(), "specified")).changed() {
            draft.thickness_mm = has.then_some(1.0);
        }
        if let Some(value) = &mut draft.thickness_mm {
            numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(value)
                    .range(0.001..=10_000.0)
                    .suffix(" mm")
                    .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                    .clamp_existing_to_range(false),
                ui.available_width(),
            )
            .labelled_by(label.id);
        }
    });
    ui.horizontal_top(|ui| {
        let label = label_cell(ui, text(ui.ctx(), "description"), label_width);
        super::form_controls::bounded_multiline(
            ui,
            "material-description-scroll",
            64.,
            egui::TextEdit::multiline(&mut draft.description).desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
    });
    if show_feedback {
        if let Some(key) = draft.validation_key() {
            ui.colored_label(ui.visuals().warn_fg_color, text(ui.ctx(), key));
        }
    }
}

fn form_buttons(ui: &mut egui::Ui, valid: bool, keep: &mut bool) -> bool {
    let mut accepted = false;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(valid, egui::Button::new(text(ui.ctx(), "confirm")))
            .clicked()
        {
            accepted = true;
        }
        if ui.button(text(ui.ctx(), "cancel")).clicked() {
            *keep = false;
        }
    });
    accepted
}

fn plain_name_valid(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 200 && !value.chars().any(char::is_control)
}

fn destination_label(ctx: &egui::Context, destination: MaterialDestination<'_>) -> String {
    format!(
        "{} · {}",
        destination.layer_name,
        match destination.family {
            ProcessingFamily::Vector => text(ctx, "family_vector"),
            ProcessingFamily::Image => text(ctx, "family_image"),
        }
    )
}

fn link_status_key(status: Option<MaterialLinkStatus>) -> &'static str {
    use crate::material_operations::MissingMaterialLink;
    match status {
        None => "materials_not_linked",
        Some(MaterialLinkStatus::Current) => "materials_link_current",
        Some(MaterialLinkStatus::UpdateAvailable) => "materials_link_update",
        Some(MaterialLinkStatus::Modified) => "materials_link_modified",
        Some(MaterialLinkStatus::Missing(MissingMaterialLink::Library)) => {
            "materials_link_library_missing"
        }
        Some(MaterialLinkStatus::Missing(MissingMaterialLink::Recipe)) => {
            "materials_link_recipe_missing"
        }
        Some(MaterialLinkStatus::Missing(MissingMaterialLink::Family)) => {
            "materials_link_family_missing"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_thickness_paint_preserves_f64_and_invalid_existing_values_at_every_precision() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        for precision in [0_usize, 2, 6] {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("sparkline-decimal-places"), precision));
            for value in [Some(3.123456789), Some(-0.125), None] {
                let mut draft = RecipeMetadataDraft {
                    name: "Wood".into(),
                    material: "Oak".into(),
                    thickness_mm: value,
                    description: String::new(),
                };
                let before = draft.clone();
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(560.);
                        metadata_fields(ui, &mut draft);
                    });
                });
                assert_eq!(draft, before);
            }
        }
    }

    #[test]
    fn metadata_feedback_matches_canonical_validation_for_unicode_limits_and_measurements() {
        let base = RecipeMetadataDraft {
            name: "Fine maple".into(),
            material: String::new(),
            thickness_mm: None,
            description: String::new(),
        };
        let program = program(&[crate::document::LayerMode::Line], 1);
        let mut draft = base;
        for (name, material, description, thickness) in [
            (
                "è".repeat(200),
                "Oak".into(),
                "note\n\tsecond".into(),
                Some(3.123456789),
            ),
            ("è".repeat(201), "".into(), "".into(), None),
            ("Valid".into(), "bad\0".into(), "".into(), None),
            ("Valid".into(), "".into(), "x".repeat(2001), None),
            ("Valid".into(), "".into(), "".into(), Some(f64::NAN)),
        ] {
            draft.name = name;
            draft.material = material;
            draft.description = description;
            draft.thickness_mm = thickness;
            let recipe = MaterialRecipe {
                id: RecipeId::new("test").unwrap(),
                name: draft.name.clone(),
                material: draft.material.clone(),
                thickness_mm: draft.thickness_mm,
                description: draft.description.clone(),
                program: program.clone(),
            };
            assert_eq!(draft.valid(), recipe.validate().is_ok());
            assert_eq!(draft.validation_key().is_none(), draft.valid());
        }
    }

    #[test]
    fn metadata_validation_does_not_accept_invalid_or_empty_values() {
        let mut draft = RecipeMetadataDraft {
            name: String::new(),
            material: String::new(),
            thickness_mm: None,
            description: String::new(),
        };
        assert!(!draft.valid());
        draft.name = "Birch cut".into();
        assert!(draft.valid());
        draft.thickness_mm = Some(f64::NAN);
        assert!(!draft.valid());
        draft.thickness_mm = Some(3.0);
        assert!(draft.valid());
    }

    #[test]
    fn link_status_copy_is_not_presented_as_current() {
        assert_eq!(link_status_key(None), "materials_not_linked");
        assert_eq!(
            link_status_key(Some(MaterialLinkStatus::Modified)),
            "materials_link_modified"
        );
    }
    fn program(modes: &[crate::document::LayerMode], passes: u32) -> ProcessingProgram {
        ProcessingProgram::new(
            modes
                .iter()
                .enumerate()
                .map(|(index, mode)| {
                    let mut recipe = crate::document::StageRecipe::line(1200.0, 25.0);
                    recipe.mode = *mode;
                    crate::document::ProcessingStage {
                        id: index as u64 + 1,
                        name: format!("Stage {index}"),
                        enabled: true,
                        recipe,
                    }
                })
                .collect(),
            passes,
        )
        .unwrap()
    }

    fn catalog(name: &str, modes: &[crate::document::LayerMode], passes: u32) -> MaterialLibraries {
        let recipe = MaterialRecipe {
            id: RecipeId::new("recipe-a").unwrap(),
            name: name.into(),
            material: name.into(),
            thickness_mm: Some(4.0),
            description: name.into(),
            program: program(modes, passes),
        };
        MaterialLibraries::default()
            .with_library(
                MaterialLibrary::new(LibraryId::new("library-a").unwrap(), name)
                    .unwrap()
                    .with_recipe(recipe)
                    .unwrap(),
            )
            .unwrap()
            .with_library(
                MaterialLibrary::new(LibraryId::new("library-b").unwrap(), "Second library")
                    .unwrap(),
            )
            .unwrap()
    }

    fn input<'a>(
        libraries: &'a MaterialLibraries,
        destinations: &'a [MaterialDestination<'a>],
    ) -> MaterialsPanelInput<'a> {
        MaterialsPanelInput {
            source_revision: 7,
            libraries,
            destinations,
            machine_busy: false,
            storage_busy: false,
            storage_notice: None,
            storage_blocked_reason: None,
            reference_machines: &[],
            pending_import: None,
        }
    }

    #[test]
    fn catalog_controls_expose_localized_names_and_published_values() {
        use super::super::localization::{set_locale, UiLocale};
        use egui::accesskit::Role;
        use std::collections::HashMap;

        let libraries = catalog("Synthetic library", &[crate::document::LayerMode::Line], 1);
        let target = program(&[crate::document::LayerMode::Line], 1);
        let destination = MaterialDestination {
            layer_id: 1,
            layer_name: "Synthetic destination",
            color: [0, 0, 0],
            family: ProcessingFamily::Vector,
            program: &target,
            link_status: None,
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut panel = MaterialsPanel::new();
        let mut library_identity = None;
        for (locale, busy) in [(UiLocale::English, false), (UiLocale::Italian, true)] {
            set_locale(&ctx, locale);
            let mut state = input(&libraries, std::slice::from_ref(&destination));
            state.storage_busy = busy;
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(panel.show(ctx, ui, state).is_empty());
                });
            });
            let nodes: HashMap<_, _> = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .collect();
            let destination_value = destination_label(&ctx, destination);
            for (key, role, expected, disabled) in [
                (
                    "materials_library",
                    Role::ComboBox,
                    Some("Synthetic library"),
                    busy,
                ),
                (
                    "materials_destination",
                    Role::ComboBox,
                    Some(destination_value.as_str()),
                    false,
                ),
                ("materials_search", Role::TextInput, None, false),
            ] {
                let label = text(&ctx, key);
                let (&id, field) = nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == role
                            && node
                                .labelled_by()
                                .iter()
                                .any(|id| nodes[id].value() == Some(&label))
                    })
                    .unwrap_or_else(|| panic!("Missing {role:?} with caption {label}"));
                assert!(field.label().is_none());
                assert_eq!(field.is_disabled(), disabled);
                if let Some(value) = expected {
                    assert_eq!(field.value(), Some(value));
                }
                if key == "materials_library" {
                    assert_eq!(*library_identity.get_or_insert(id), id);
                }
            }
        }
    }

    #[test]
    fn manager_groups_named_metadata_under_its_localized_dialog() {
        use super::super::localization::{set_locale, UiLocale};
        use egui::accesskit::Role;
        use std::collections::HashMap;

        let libraries = catalog("Synthetic library", &[crate::document::LayerMode::Line], 1);
        for locale in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            set_locale(&ctx, locale);
            let mut panel = MaterialsPanel::new();
            panel.manager_open = true;
            panel.form = Some(InlineForm::CaptureRecipe {
                metadata: RecipeMetadataDraft {
                    name: "Synthetic recipe".into(),
                    material: "Synthetic material".into(),
                    thickness_mm: Some(3.125),
                    description: "First line\nSecond line".into(),
                },
            });
            let mut frame = || {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280., 820.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            assert!(panel.show(ctx, ui, input(&libraries, &[])).is_empty());
                        });
                    },
                )
            };
            frame();
            let nodes: HashMap<_, _> = frame()
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .collect();
            let dialog = nodes
                .values()
                .find(|node| node.role() == Role::Dialog)
                .unwrap();
            assert_eq!(
                dialog.label(),
                Some(text(&ctx, "materials_manage_title").as_str())
            );
            assert!(dialog.is_modal() && !dialog.is_hidden());
            for (key, role) in [
                ("name", Role::TextInput),
                ("material", Role::TextInput),
                ("thickness", Role::SpinButton),
                ("description", Role::MultilineTextInput),
            ] {
                let label = text(&ctx, key);
                let field = dialog
                    .children()
                    .iter()
                    .map(|id| &nodes[id])
                    .find(|node| {
                        node.role() == role
                            && node
                                .labelled_by()
                                .iter()
                                .any(|id| nodes[id].value() == Some(&label))
                    })
                    .unwrap_or_else(|| {
                        panic!("Missing {role:?} with caption {label} inside dialog")
                    });
                assert!(field.label().is_none());
                if role == Role::SpinButton {
                    assert_eq!(field.numeric_value(), Some(3.125));
                }
            }
        }
    }

    #[test]
    fn admission_reasons_cover_each_family_gate_and_resolve_in_both_catalogs() {
        use crate::document::LayerMode::{Image, Line};
        for reason in [
            RecipeAdmission::SelectRecipe,
            RecipeAdmission::SelectDestination,
            RecipeAdmission::DestinationFamilyMissing,
            RecipeAdmission::RecipeFamilyMissing,
            RecipeAdmission::GlobalPassesDiffer,
        ] {
            for locale in [
                super::super::localization::UiLocale::English,
                super::super::localization::UiLocale::Italian,
            ] {
                assert!(!super::super::localization::text_for(locale, reason.key())
                    .contains("[missing:"));
            }
        }
        let mut panel = MaterialsPanel::new();
        let libraries = catalog("Vector recipe", &[Line], 1);
        panel.repair_selection(&libraries, 0);
        assert_eq!(
            panel.compatibility(input(&libraries, &[])),
            Err(RecipeAdmission::SelectRecipe)
        );
        panel.selected_recipe = Some(RecipeId::new("recipe-a").unwrap());
        assert_eq!(
            panel.compatibility(input(&libraries, &[])),
            Err(RecipeAdmission::SelectDestination)
        );
        let image_program = program(&[Image], 1);
        let mut destination = MaterialDestination {
            layer_id: 1,
            layer_name: "Destination",
            color: [0, 0, 0],
            family: ProcessingFamily::Vector,
            program: &image_program,
            link_status: None,
        };
        assert_eq!(
            panel.compatibility(input(&libraries, &[destination])),
            Err(RecipeAdmission::DestinationFamilyMissing)
        );
        destination.family = ProcessingFamily::Image;
        assert_eq!(
            panel.compatibility(input(&libraries, &[destination])),
            Err(RecipeAdmission::RecipeFamilyMissing)
        );
        let mixed_program = program(&[Line, Image], 2);
        destination.program = &mixed_program;
        destination.family = ProcessingFamily::Vector;
        assert_eq!(
            panel.compatibility(input(&libraries, &[destination])),
            Err(RecipeAdmission::GlobalPassesDiffer)
        );
        let same_program = program(&[Line, Image], 1);
        destination.program = &same_program;
        assert_eq!(
            panel.compatibility(input(&libraries, &[destination])),
            Ok(())
        );
    }

    fn panel_frame(
        ctx: &egui::Context,
        panel: &mut MaterialsPanel,
        input: MaterialsPanelInput<'_>,
        events: Vec<egui::Event>,
    ) -> Vec<MaterialsAction> {
        let mut actions = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1710.0, 1017.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::right("material-test-panel")
                    .exact_width(320.0)
                    .show(ctx, |ui| {
                        actions = panel.show(ctx, ui, input);
                        assert!(
                            ui.min_rect().right() <= ui.max_rect().right() + 1.0,
                            "Materials grew beyond chosen width: {:?} vs {:?}",
                            ui.min_rect(),
                            ui.max_rect()
                        );
                    });
            },
        );
        actions
    }

    fn click(
        ctx: &egui::Context,
        panel: &mut MaterialsPanel,
        input: MaterialsPanelInput<'_>,
        pos: egui::Pos2,
    ) -> Vec<MaterialsAction> {
        panel_frame(
            ctx,
            panel,
            input,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        panel_frame(
            ctx,
            panel,
            input,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    }

    #[test]
    fn library_pointer_selection_waits_for_publication_and_keeps_manager_browsing_separate() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let libraries = catalog("First", &[crate::document::LayerMode::Line], 1);
        let a = LibraryId::new("library-a").unwrap();
        let b = LibraryId::new("library-b").unwrap();
        let mut panel = MaterialsPanel::new();
        panel_frame(&ctx, &mut panel, input(&libraries, &[]), vec![]);
        panel.selected_recipe = Some(RecipeId::new("recipe-a").unwrap());
        let selector = ctx
            .data_mut(|d| d.get_temp::<egui::Rect>(egui::Id::new("materials-library-selector")))
            .unwrap();
        click(&ctx, &mut panel, input(&libraries, &[]), selector.center());
        panel_frame(&ctx, &mut panel, input(&libraries, &[]), vec![]);
        let option = ctx
            .data_mut(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("materials-library-option", "library-b")))
            })
            .unwrap();
        let actions = click(&ctx, &mut panel, input(&libraries, &[]), option.center());
        assert_eq!(
            actions,
            vec![MaterialsAction::SelectLibrary {
                library_id: b.clone()
            }]
        );
        // Rejected/pending save retains the reviewed tree and selection.
        assert_eq!(panel.selected_library, Some(a.clone()));
        assert!(panel.selected_recipe.is_some());
        assert_eq!(panel.manager_library, Some(a.clone()));
        panel_frame(&ctx, &mut panel, input(&libraries, &[]), vec![]);
        assert_eq!(panel.selected_library, Some(a.clone()));
        let published = libraries.select_library(&b).unwrap();
        panel_frame(&ctx, &mut panel, input(&published, &[]), vec![]);
        assert_eq!(panel.selected_library, Some(b));
        assert_eq!(panel.selected_recipe, None);
        assert_eq!(panel.manager_library, Some(a));
    }

    #[test]
    fn long_material_identity_and_translated_guidance_keep_sidebar_bounded() {
        let name = "A deliberately long material and processing recipe name ".repeat(3);
        let libraries = catalog(&name, &[crate::document::LayerMode::Line], 1);
        let target_program = program(&[crate::document::LayerMode::Line], 1);
        let destinations = [MaterialDestination {
            layer_id: 1,
            layer_name: &name,
            color: [0, 0, 0],
            family: ProcessingFamily::Vector,
            program: &target_program,
            link_status: None,
        }];
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            super::super::localization::set_locale(&ctx, locale);
            let mut panel = MaterialsPanel::new();
            for _ in 0..3 {
                panel_frame(&ctx, &mut panel, input(&libraries, &destinations), vec![]);
            }
            panel.selected_recipe = Some(RecipeId::new("recipe-a").unwrap());
            for _ in 0..3 {
                panel_frame(&ctx, &mut panel, input(&libraries, &destinations), vec![]);
            }
        }
    }
    #[test]
    fn manager_browsing_changes_only_its_own_library_and_clears_its_recipe() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let libraries = catalog("First", &[crate::document::LayerMode::Line], 1);
        let mut panel = MaterialsPanel::new();
        panel.manager_open = true;
        for _ in 0..3 {
            panel_frame(&ctx, &mut panel, input(&libraries, &[]), vec![]);
        }
        panel.manager_recipe = Some(RecipeId::new("recipe-a").unwrap());
        let target = ctx
            .data_mut(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("materials-manager-library", "library-b")))
            })
            .unwrap();
        assert!(click(&ctx, &mut panel, input(&libraries, &[]), target.center()).is_empty());
        assert_eq!(
            panel.manager_library,
            Some(LibraryId::new("library-b").unwrap())
        );
        assert_eq!(panel.manager_recipe, None);
        assert_eq!(panel.selected_library, libraries.active_library);
        assert_eq!(
            libraries.active_library,
            Some(LibraryId::new("library-a").unwrap())
        );
    }

    #[test]
    fn manager_long_names_and_inline_forms_remain_bounded_without_empty_footer_fill() {
        let name = "A long catalog identity that must not stretch the manager ".repeat(3);
        let libraries = catalog(&name, &[crate::document::LayerMode::Line], 1);
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            super::super::localization::set_locale(&ctx, locale);
            let mut panel = MaterialsPanel::new();
            panel.manager_open = true;
            for editing in [false, true] {
                if editing {
                    panel.form = Some(InlineForm::RenameLibrary {
                        id: LibraryId::new("library-a").unwrap(),
                        name: name.clone(),
                    });
                }
                for _ in 0..3 {
                    panel_frame(&ctx, &mut panel, input(&libraries, &[]), vec![]);
                }
                let rect = ctx
                    .data_mut(|d| d.get_temp::<egui::Rect>(egui::Id::new("materials-manager-rect")))
                    .unwrap();
                assert!(rect.width() <= 790., "{rect:?}");
                assert!(
                    rect.height() <= if editing { 590. } else { 500. },
                    "{rect:?}"
                );
                assert!(rect.min.x >= 0. && rect.min.y >= 0. && rect.bottom() <= 1017.);
            }
        }
    }

    #[test]
    fn manager_metadata_focus_has_horizontal_clearance_inside_real_scroll_clip() {
        let libraries = catalog("Synthetic", &[crate::document::LayerMode::Line], 1);
        for dark in [false, true] {
            for locale in [
                super::super::localization::UiLocale::English,
                super::super::localization::UiLocale::Italian,
            ] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                super::super::localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut panel = MaterialsPanel::new();
                panel.manager_open = true;
                panel.form = Some(InlineForm::CaptureRecipe {
                    metadata: RecipeMetadataDraft {
                        name: "Synthetic recipe".into(),
                        material: "Birch".into(),
                        thickness_mm: Some(4.),
                        description: "Complete description\n".repeat(80),
                    },
                });
                for _ in 0..3 {
                    let actions = panel_frame(&ctx, &mut panel, input(&libraries, &[]), vec![]);
                    assert!(actions.is_empty());
                }
                for key in ["name", "material"] {
                    let (field, clip) = ctx
                        .data_mut(|data| {
                            data.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new((
                                "material-field-paint",
                                key,
                            )))
                        })
                        .unwrap();
                    let paint = field.expand(super::super::form_controls::FOCUS_CLEARANCE);
                    assert!(
                        paint.left() >= clip.left() && paint.right() <= clip.right(),
                        "{locale:?} dark={dark} {key}: {field:?} {clip:?}"
                    );
                }
                let Some(InlineForm::CaptureRecipe { metadata }) = panel.form else {
                    panic!("draft lost")
                };
                assert_eq!(metadata.description, "Complete description\n".repeat(80));
            }
        }
    }

    #[test]
    fn manager_storage_failures_render_bilingual_summary_and_exact_detail_without_actions() {
        let libraries = catalog("Birch", &[crate::document::LayerMode::Line], 1);
        for (summary_key, blocked) in [
            ("materials_storage_notice", false),
            ("materials_storage_protected", true),
        ] {
            for locale in [
                super::super::localization::UiLocale::English,
                super::super::localization::UiLocale::Italian,
            ] {
                let context = egui::Context::default();
                context.enable_accesskit();
                context.memory_mut(|memory| memory.set_everything_is_visible(true));
                super::super::localization::set_locale(&context, locale);
                let exact_detail = "catalog /tmp/materials.json retained after checksum mismatch";
                let mut panel = MaterialsPanel::new();
                panel.manager_open = true;
                let mut labels = Vec::new();
                let mut actions = Vec::new();
                for _ in 0..3 {
                    let mut state = input(&libraries, &[]);
                    if blocked {
                        state.storage_blocked_reason = Some(exact_detail);
                    } else {
                        state.storage_notice = Some(exact_detail);
                    }
                    let output = context.run(egui::RawInput::default(), |context| {
                        egui::CentralPanel::default().show(context, |ui| {
                            actions = panel.show(context, ui, state);
                        });
                    });
                    labels = output
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                            _ => None,
                        })
                        .collect();
                }
                let expected = super::super::localization::text(&context, summary_key);
                assert!(labels.iter().any(|label| label == &expected), "{labels:?}");
                assert!(
                    labels.iter().any(|label| label == exact_detail),
                    "{labels:?}"
                );
                assert!(actions.is_empty());
                assert!(panel.manager_open);
            }
        }
    }
}
