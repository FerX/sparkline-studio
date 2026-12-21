//! Atomic editor for ordered processing programs on color layers.

use super::localization::text as tr;
use super::preset_controls::{
    show_preset_controls_with_row_tail, PresetControlsState, PresetEvent,
};
use crate::cut_settings::CutSettings;
use crate::document::{
    Layer, LayerId, LayerMode, ProcessingField, ProcessingProgram, ProcessingStage,
    ProcessingValidationError, StageId, StageRecipe, MAX_PROCESSING_STAGES,
};
use crate::preferences::{PreferenceError, Preferences};
use eframe::egui::{self, Vec2};
use serde::{Deserialize, Serialize};

mod layout;
mod motif_library;
mod parameters;
mod pattern_preview;
mod svg_import;
mod validation;
use validation::{FocusRequest, ValidationIssue};

const PRESET_NAMESPACE: &str = "layer-recipes";
const PROGRAM_PRESET_VERSION: u32 = 1;
const STAGE_ACTION_WIDTH: f32 = 28.;

enum StageAction {
    Add,
    Duplicate,
    Remove,
    Move(isize),
}

enum DefaultsAction {
    CaptureSelected,
    CaptureAll,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StageDragPayload {
    layer_id: LayerId,
    stage_id: StageId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StageDrop {
    payload: StageDragPayload,
    target_id: StageId,
    after: bool,
}

struct StageTabRegion {
    id: StageId,
    label: egui::Rect,
    tab: egui::Rect,
}

#[derive(Clone, Copy)]
struct StagePress {
    payload: StageDragPayload,
    origin: egui::Pos2,
    pass: u64,
}

#[derive(Default)]
struct StageTabResult {
    clicked: Option<usize>,
    dropped: Option<StageDrop>,
    action: Option<StageAction>,
    focus_after_navigation: Option<egui::Id>,
    bounds: Option<egui::Rect>,
    #[cfg(test)]
    tab_rects: Vec<egui::Rect>,
}

pub(super) enum LayerEditorAction {
    None,
    Cancel,
    Apply {
        layers: Vec<Layer>,
        preferences: Box<Preferences>,
        next_stage_id: StageId,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct StageTemplate {
    name: String,
    enabled: bool,
    recipe: StageRecipe,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct ProgramPreset {
    version: u32,
    global_passes: u32,
    stages: Vec<StageTemplate>,
}

impl ProgramPreset {
    fn capture(draft: &LayerDraft) -> Self {
        Self {
            version: PROGRAM_PRESET_VERSION,
            global_passes: draft.global_passes,
            stages: draft
                .stages
                .iter()
                .map(|stage| StageTemplate {
                    name: stage.name.clone(),
                    enabled: stage.enabled,
                    recipe: stage.recipe.clone(),
                })
                .collect(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != PROGRAM_PRESET_VERSION {
            return Err("Unsupported layer recipe version".into());
        }
        if self.stages.is_empty() || self.stages.len() > MAX_PROCESSING_STAGES {
            return Err("A layer recipe requires 1 to 11 stages".into());
        }
        let stages = self
            .stages
            .iter()
            .enumerate()
            .map(|(index, template)| ProcessingStage {
                id: index as StageId + 1,
                name: template.name.clone(),
                enabled: template.enabled,
                recipe: template.recipe.clone(),
            })
            .collect();
        ProcessingProgram::new(stages, self.global_passes).map(|_| ())
    }
}

/// Typed reader for presets saved by the previous single-recipe editor.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LegacyLayerRecipe {
    mode: LayerMode,
    speed_mm_min: f64,
    power_percent: f64,
    passes: u32,
    sample_interval_mm: f64,
    fill: crate::fill::FillSettings,
    cut: CutSettings,
    #[serde(default)]
    outline: Option<crate::document::OutlineRecipe>,
}

impl LegacyLayerRecipe {
    fn into_preset(self) -> ProgramPreset {
        let canonical_mode = match &self.mode {
            LayerMode::FillLine => LayerMode::Fill,
            mode => *mode,
        };
        let base = StageRecipe {
            image_tone: None,
            mode: canonical_mode,
            speed_mm_min: self.speed_mm_min,
            power_percent: self.power_percent,
            passes: self.passes,
            sample_interval_mm: self.sample_interval_mm,
            fill: self.fill,
            cut: if self.mode == LayerMode::Line {
                self.cut.clone()
            } else {
                CutSettings::default()
            },
        };
        let mut stages = vec![StageTemplate {
            name: match self.mode {
                LayerMode::Fill | LayerMode::FillLine => "Fill",
                LayerMode::Image => "Image",
                LayerMode::Line => "Line",
            }
            .into(),
            enabled: true,
            recipe: base,
        }];
        if self.mode == LayerMode::FillLine {
            let outline = self.outline.unwrap_or(crate::document::OutlineRecipe {
                speed_mm_min: self.speed_mm_min,
                power_percent: self.power_percent,
                passes: self.passes,
            });
            let mut recipe = StageRecipe::line(outline.speed_mm_min, outline.power_percent);
            recipe.passes = outline.passes;
            recipe.cut = self.cut;
            stages.push(StageTemplate {
                name: "Line".into(),
                enabled: true,
                recipe,
            });
        }
        ProgramPreset {
            version: PROGRAM_PRESET_VERSION,
            global_passes: 1,
            stages,
        }
    }
}

#[derive(Clone)]
struct LayerDraft {
    layer: Layer,
    stages: Vec<ProcessingStage>,
    global_passes: u32,
    selected_stage: usize,
}

impl LayerDraft {
    fn from_layer(layer: &Layer) -> Self {
        Self {
            layer: layer.clone(),
            stages: layer.program.stages().to_vec(),
            global_passes: layer.program.global_passes(),
            selected_stage: 0,
        }
    }

    fn materialize(&self) -> Result<Layer, String> {
        self.materialize_with_details()
            .map_err(|error| error.detail)
    }

    fn materialize_with_details(&self) -> Result<Layer, ProcessingValidationError> {
        let program = ProcessingProgram::new_with_details(self.stages.clone(), self.global_passes)?;
        let mut layer = self.layer.clone();
        layer
            .replace_program(program)
            .map_err(|detail| ProcessingValidationError {
                field: ProcessingField::Program,
                stage: None,
                detail,
            })?;
        Ok(layer)
    }
}

pub(super) struct LayerEditor {
    pub(super) air_available: bool,
    pub(super) whole_job_air: bool,
    pub(super) source_revision: u64,
    drafts: Vec<LayerDraft>,
    selected: usize,
    next_stage_id: StageId,
    preferences: Preferences,
    pub(super) original_preferences: Preferences,
    preset_state: PresetControlsState,
    recipe_only: bool,
    body_layer: Option<LayerId>,
    pending_stage_focus: Option<egui::Id>,
    repair_focus: Option<FocusRequest>,
    tile_import: Option<svg_import::Import>,
    tile_library: Option<Box<motif_library::Library>>,
    symbol_directory: Option<std::path::PathBuf>,
    tile_problem: Option<String>,
    pattern_preview: pattern_preview::Preview,
    error: Option<String>,
}

impl LayerEditor {
    pub(super) fn new(
        source_revision: u64,
        layers: &[Layer],
        selected: Option<LayerId>,
        preferences: &Preferences,
        next_stage_id: StageId,
    ) -> Result<Self, String> {
        if layers.is_empty() {
            return Err("Create a processing layer before opening Cut Settings".into());
        }
        if next_stage_id == 0 {
            return Err("The document stage identity counter is invalid".into());
        }
        let selected = selected
            .and_then(|id| layers.iter().position(|layer| layer.id == id))
            .unwrap_or(0);
        Ok(Self {
            source_revision,
            air_available: false,
            whole_job_air: false,
            drafts: layers.iter().map(LayerDraft::from_layer).collect(),
            selected,
            next_stage_id,
            preferences: preferences.clone(),
            original_preferences: preferences.clone(),
            preset_state: PresetControlsState::menu(),
            recipe_only: false,
            body_layer: None,
            pending_stage_focus: None,
            repair_focus: None,
            tile_import: None,
            tile_library: None,
            symbol_directory: None,
            tile_problem: None,
            pattern_preview: Default::default(),
            error: None,
        })
    }

    pub(super) fn report_admission_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub(super) fn for_material_recipe(mut self) -> Self {
        self.recipe_only = true;
        self
    }

    /// Change the mode of the visible stage in the draft, as its selector does.
    /// Open the preset list, for the diagnostic bridge.
    pub(super) fn reveal_presets(&mut self) {
        self.preset_state.reveal();
    }

    pub(super) fn set_draft_mode(&mut self, mode: LayerMode, tone: bool) -> bool {
        let draft = &mut self.drafts[self.selected];
        let recipe = &mut draft.stages[draft.selected_stage].recipe;
        if recipe.set_mode(mode).is_err() {
            return false;
        }
        if tone && mode == LayerMode::Image {
            recipe.image_tone = Some(crate::image_tools::ToneSettings::default());
        }
        true
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) -> LayerEditorAction {
        self.show_with_page(ctx, None)
    }

    pub(super) fn show_with_page(
        &mut self,
        ctx: &egui::Context,
        doc: Option<&crate::document::Document>,
    ) -> LayerEditorAction {
        if self.choosing_motif(ctx) || self.importing_tile(ctx) {
            return LayerEditorAction::None;
        }
        self.pattern_preview
            .prepare(ctx, doc, &self.drafts[self.selected]);
        if self.pattern_preview.expanded {
            self.show_pattern_preview(ctx);
            return LayerEditorAction::None;
        }
        let mut action = LayerEditorAction::None;
        let mut apply_preset = None;
        let modal = egui::Id::new(("sparkline-layer-editor", self.recipe_only));
        self.finish_stage_navigation(ctx, modal);
        let title = tr(
            ctx,
            if self.recipe_only {
                "layer_editor.material_title"
            } else {
                "layer_editor.title"
            },
        );
        let (dialog, size) = layout::dialog(modal, ctx.screen_rect().size(), self.recipe_only);
        let response = super::form_controls::named_modal(ctx, dialog, &title, |ui| {
            let (controls, preset) = self.paint_dialog(ui, &title, size);
            apply_preset = preset;
            if controls.cancel {
                action = LayerEditorAction::Cancel;
            }
            if controls.apply && self.tile_import.is_none() && self.tile_library.is_none() {
                match self.materialize() {
                    Ok(layers) => {
                        action = LayerEditorAction::Apply {
                            layers,
                            preferences: Box::new(self.preferences.clone()),
                            next_stage_id: self.next_stage_id,
                        }
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("layer-modal-test-rect"),
                response.response.rect,
            )
        });
        if response.should_close() {
            return LayerEditorAction::Cancel;
        }
        if let Some(preset) = apply_preset {
            if let Err(error) = self.apply_preset(preset) {
                self.error = Some(error);
            }
        }
        action
    }

    fn finish_stage_navigation(&mut self, ctx: &egui::Context, modal: egui::Id) {
        let Some(target) = self.pending_stage_focus.take() else {
            return;
        };
        if !ctx.input(|input| {
            input.focused
                && !input.pointer.any_pressed()
                && !cancels_stage_drop(&input.raw.events)
                && !input
                    .raw
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::AccessKitActionRequest(_)))
        }) {
            return;
        }
        let repaired = ctx.memory_mut(|memory| {
            let layer = egui::LayerId::new(egui::Order::Foreground, modal);
            if memory.any_popup_open()
                || !memory.allows_interaction(layer)
                || memory.has_focus(target)
            {
                return false;
            }
            // egui may apply spatial focus after drawing if the arrow arrived
            // before the tab's focus filter was installed.
            memory.request_focus(target);
            true
        });
        if repaired {
            ctx.request_repaint();
        }
    }

    fn stage_editor(
        &mut self,
        ui: &mut egui::Ui,
        jump: bool,
        focus: Option<&FocusRequest>,
        axis: layout::FieldAxis,
    ) {
        let mut pick = parameters::TileAction::None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            let draft = &self.drafts[self.selected];
            let tabs = stage_tabs(ui, draft.layer.id, &draft.stages, draft.selected_stage);
            self.pending_stage_focus = tabs.focus_after_navigation;
            if let Some(action) = tabs.action {
                self.apply_stage_action(action);
                let draft = &self.drafts[self.selected];
                let stage = &draft.stages[draft.selected_stage];
                ui.memory_mut(|memory| {
                    memory.request_focus(stage_tab_id(draft.layer.id, stage.id))
                });
                ui.ctx().request_repaint();
            } else {
                let draft = &mut self.drafts[self.selected];
                if let Some(index) = tabs.clicked {
                    draft.selected_stage = index;
                }
                if let Some(drop) = tabs.dropped {
                    reorder_stage_drop(draft, drop);
                }
            }
            let draft = &mut self.drafts[self.selected];
            super::panel_tabs::attached_content(
                ui,
                super::panel_tabs::Placement::Top,
                layout::FORM_INSET,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 6.;
                    let stage = &mut draft.stages[draft.selected_stage];
                    let focus = focus.filter(|focus| focus.stage == Some(stage.id));
                    ui.push_id((draft.layer.id, stage.id), |ui| {
                        let header_top = ui.next_widget_position().y;
                        // Stage name and both parameter columns share one
                        // field width, grown to fill this frame.
                        let axis = axis.fitted(ui.available_width());
                        layout::stage_header(ui, stage, focus, axis);
                        pick = layout::stage_parameters(
                            ui,
                            stage,
                            jump,
                            focus,
                            header_top,
                            axis,
                            &mut self.pattern_preview,
                        );
                    });
                },
            );
        });
        self.tile_action(ui.ctx(), pick);
    }

    fn tile_action(&mut self, ctx: &egui::Context, pick: parameters::TileAction) {
        match pick {
            parameters::TileAction::File => self.pick_tile(ctx),
            parameters::TileAction::Preview => {
                self.open_pattern_preview();
                ctx.request_repaint();
            }
            parameters::TileAction::Library => {
                self.open_motifs();
                ctx.request_repaint();
            }
            parameters::TileAction::None => {}
        }
    }

    fn apply_stage_action(&mut self, action: StageAction) {
        let draft = &mut self.drafts[self.selected];
        match action {
            StageAction::Add => self.add_stage(false),
            StageAction::Duplicate => self.add_stage(true),
            StageAction::Remove => {
                if draft.stages.len() > 1 {
                    draft.stages.remove(draft.selected_stage);
                    draft.selected_stage = draft.selected_stage.min(draft.stages.len() - 1);
                }
            }
            StageAction::Move(step) => {
                if let Some(destination) = draft
                    .selected_stage
                    .checked_add_signed(step)
                    .filter(|&index| index < draft.stages.len())
                {
                    draft.stages.swap(draft.selected_stage, destination);
                    draft.selected_stage = destination;
                }
            }
        }
    }

    fn allocate_stage_id(&mut self) -> Result<StageId, String> {
        let id = self.next_stage_id;
        self.next_stage_id = id.checked_add(1).ok_or("Stage identifier overflow")?;
        Ok(id)
    }

    fn add_stage(&mut self, duplicate: bool) {
        let id = match self.allocate_stage_id() {
            Ok(id) => id,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let draft = &mut self.drafts[self.selected];
        let index = draft.selected_stage + 1;
        let mut stage = if duplicate {
            draft.stages[draft.selected_stage].clone()
        } else {
            ProcessingStage {
                id,
                name: unique_stage_name(&draft.stages, "Line"),
                enabled: true,
                recipe: StageRecipe::line(1_000.0, 20.0),
            }
        };
        stage.id = id;
        if duplicate {
            stage.name = unique_stage_name(&draft.stages, &format!("{} copy", stage.name));
        }
        draft.stages.insert(index, stage);
        draft.selected_stage = index;
    }

    fn preset_controls(&mut self, ui: &mut egui::Ui) -> Option<ProgramPreset> {
        let mut preset = ProgramPreset::capture(&self.drafts[self.selected]);
        let has_palette_defaults = self.drafts[self.selected]
            .layer
            .palette_key
            .is_some_and(|key| !key.is_tool());
        let (event, action) = show_preset_controls_with_row_tail(
            ui,
            self.preferences.display.language,
            &mut self.preferences,
            PRESET_NAMESPACE,
            &mut preset,
            &mut self.preset_state,
            (
                load_program_preset,
                // The layer's colour defaults sit at the end of the preset list.
                Some(|ui: &mut egui::Ui| {
                    ui.add_enabled_ui(has_palette_defaults, |ui| {
                        ui.weak(tr(ui.ctx(), "layer_editor.defaults"));
                        let action = Self::default_controls(ui);
                        if action.is_some() {
                            ui.memory_mut(|memory| memory.close_popup());
                        }
                        action
                    })
                    .inner
                }),
            ),
        );
        if let Some(action) = action.flatten() {
            self.error = match action {
                DefaultsAction::CaptureSelected => self.capture_selected_default(false),
                DefaultsAction::CaptureAll => self.capture_selected_default(true),
                DefaultsAction::Reset => self.reset_selected_default(),
            }
            .err();
        }
        (event == PresetEvent::Loaded).then_some(preset)
    }

    fn default_controls(ui: &mut egui::Ui) -> Option<DefaultsAction> {
        let mut action = None;
        for (key, selected) in [
            ("layer_make_default", DefaultsAction::CaptureSelected),
            ("layer_make_default_all", DefaultsAction::CaptureAll),
            ("layer_reset_default", DefaultsAction::Reset),
        ] {
            if ui
                .add(egui::SelectableLabel::new(false, tr(ui.ctx(), key)))
                .clicked()
            {
                action = Some(selected);
            }
        }
        action
    }

    fn capture_selected_default(&mut self, all: bool) -> Result<(), String> {
        let layer = self.drafts[self.selected].materialize()?;
        let key = layer
            .palette_key
            .ok_or("Custom layers do not have color defaults")?;
        if key.is_tool() {
            return Err("Reference layers cannot have processing defaults".into());
        }
        if all {
            self.preferences.layer_defaults.capture_all(&layer.program)
        } else {
            self.preferences.layer_defaults.capture(key, &layer.program)
        }
    }

    fn reset_selected_default(&mut self) -> Result<(), String> {
        let draft = &self.drafts[self.selected];
        let key = draft
            .layer
            .palette_key
            .ok_or("Custom layers do not have color defaults")?;
        let (program, next) = self.preferences.layer_defaults.instantiate(
            key,
            Some(draft.stages[0].recipe.mode),
            self.next_stage_id,
        )?;
        // Validate against existing material links before changing the draft.
        let mut candidate = draft.layer.clone();
        candidate.replace_program(program.clone())?;
        let draft = &mut self.drafts[self.selected];
        draft.stages = program.stages().to_vec();
        draft.global_passes = program.global_passes();
        draft.selected_stage = 0;
        self.next_stage_id = next;
        Ok(())
    }

    fn apply_preset(&mut self, preset: ProgramPreset) -> Result<(), String> {
        preset.validate()?;
        let selected = self.selected;
        let old_ids: Vec<_> = self.drafts[selected]
            .stages
            .iter()
            .map(|stage| stage.id)
            .collect();
        let allocated = preset.stages.len().saturating_sub(old_ids.len()) as StageId;
        let next_stage_id = self
            .next_stage_id
            .checked_add(allocated)
            .ok_or("Stage identifier overflow")?;
        let mut stages = Vec::with_capacity(preset.stages.len());
        for (index, template) in preset.stages.into_iter().enumerate() {
            let id = match old_ids.get(index) {
                Some(id) => *id,
                None => self.next_stage_id + (index - old_ids.len()) as StageId,
            };
            stages.push(ProcessingStage {
                id,
                name: template.name,
                enabled: template.enabled,
                recipe: template.recipe,
            });
        }
        ProcessingProgram::new(stages.clone(), preset.global_passes)?;
        let draft = &mut self.drafts[selected];
        draft.stages = stages;
        draft.global_passes = preset.global_passes;
        draft.selected_stage = draft.selected_stage.min(draft.stages.len() - 1);
        self.next_stage_id = next_stage_id;
        self.error = None;
        Ok(())
    }

    fn validation_error(&self) -> Option<ValidationIssue> {
        self.drafts.iter().enumerate().find_map(|(layer, draft)| {
            let error = draft.materialize_with_details().err()?;
            Some(ValidationIssue::new(layer, draft, error))
        })
    }

    fn materialize(&self) -> Result<Vec<Layer>, String> {
        self.drafts
            .iter()
            .map(|draft| {
                draft
                    .materialize()
                    .map_err(|error| format!("{}: {error}", draft.layer.name))
            })
            .collect()
    }
}

fn stage_tab_id(layer_id: LayerId, stage: StageId) -> egui::Id {
    egui::Id::new(("processing-stage-tab", layer_id, stage))
}

fn stage_tabs(
    ui: &mut egui::Ui,
    layer_id: LayerId,
    stages: &[ProcessingStage],
    selected_stage: usize,
) -> StageTabResult {
    let mut result = StageTabResult::default();
    let mut hit_regions = Vec::with_capacity(stages.len());
    let available = ui.available_width().max(1.);
    let add_width = if stages.len() < MAX_PROCESSING_STAGES {
        STAGE_ACTION_WIDTH.min(available * 0.35)
    } else {
        0.
    };
    let tab_width = available - add_width;
    let min_width = 80_f32.min(tab_width);
    let columns = stages
        .len()
        .div_ceil(2)
        .min((available / min_width).floor() as usize)
        .max(1);
    let max_width = (tab_width / columns as f32).floor().clamp(min_width, 180.);
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let mut widths = stages
        .iter()
        .map(|stage| {
            let label = stage_label(ui, stage);
            let text_width = ui.fonts(|fonts| {
                fonts
                    .layout_no_wrap(label, font_id.clone(), text_color)
                    .size()
                    .x
            });
            (text_width + 16. + STAGE_ACTION_WIDTH).clamp(min_width, max_width)
        })
        .collect::<Vec<_>>();
    if add_width > 0. {
        widths.push(add_width);
    }
    let press_id = ui.make_persistent_id("processing-stage-press");
    let action_popup = ui.make_persistent_id("stage-action-popup");
    let pass = ui.ctx().cumulative_pass_nr();
    let previous_press = ui
        .ctx()
        .data(|data| data.get_temp::<StagePress>(press_id))
        .filter(|press| {
            press.payload.layer_id == layer_id
                && press.pass + 1 == pass
                && stages
                    .iter()
                    .any(|stage| stage.id == press.payload.stage_id)
        });
    let available_for_gesture = ui.is_enabled()
        && !ui.ctx().memory(|memory| memory.any_popup_open())
        && ui.input(|input| input.focused && !cancels_stage_drop(&input.raw.events));
    if egui::DragAndDrop::payload::<StageDragPayload>(ui.ctx()).is_some_and(|payload| {
        !available_for_gesture || previous_press.is_none_or(|press| press.payload != *payload)
    }) {
        egui::DragAndDrop::clear_payload(ui.ctx());
    }
    let keyboard_selection = if available_for_gesture
        && !ui.is_sizing_pass()
        && !egui::DragAndDrop::has_payload_of_type::<StageDragPayload>(ui.ctx())
        && !ui.input(|input| input.pointer.primary_down() || !input.modifiers.is_none())
        && ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
    {
        ui.memory(|memory| memory.focused()).and_then(|id| {
            let index = stages
                .iter()
                .position(|stage| stage_tab_id(layer_id, stage.id) == id)?;
            super::panel_tabs::keyboard_target(ui, id, index, stages.len())
        })
    } else {
        None
    };
    if let Some(index) = keyboard_selection {
        let target = stage_tab_id(layer_id, stages[index].id);
        ui.memory_mut(|memory| memory.request_focus(target));
        ui.ctx()
            .request_discard("Resolve processing stage keyboard focus");
        ui.ctx().request_repaint();
        result.clicked = Some(index);
        result.focus_after_navigation = Some(target);
    }
    let selected_stage = keyboard_selection.unwrap_or(selected_stage);
    let (mut held, origin) = ui.input(|input| {
        if !available_for_gesture || !input.pointer.primary_down() {
            (None, None)
        } else if input.pointer.primary_pressed() {
            (None, input.pointer.press_origin())
        } else {
            (
                previous_press.map(|press| StagePress { pass, ..press }),
                None,
            )
        }
    });
    let origin = origin.filter(|origin| ui.clip_rect().contains(*origin));
    let origin_on_layer =
        origin.is_some_and(|origin| ui.ctx().layer_id_at(origin) == Some(ui.layer_id()));
    let mut drag_started = false;
    let mut selected_rect = None;
    let mut last_row = None;
    let mut row_start = 0;
    while row_start < widths.len() {
        let mut row_end = row_start;
        let mut row_width = 0.0;
        while row_end < widths.len() {
            let next = widths[row_end];
            let trailing_action = if row_end + 1 == stages.len() {
                add_width
            } else {
                0.
            };
            if row_end > row_start && row_width + next + trailing_action > available {
                break;
            }
            row_width += next;
            row_end += 1;
        }
        let row = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            for (index, &tab_width) in widths.iter().enumerate().take(row_end).skip(row_start) {
                let (_, rect) = ui.allocate_space(Vec2::new(tab_width, super::panel_tabs::HEIGHT));
                let Some(stage) = stages.get(index) else {
                    if layout::add_stage_button(ui, rect) {
                        result.action = Some(StageAction::Add);
                    }
                    continue;
                };
                let payload = StageDragPayload {
                    layer_id,
                    stage_id: stage.id,
                };
                let active = selected_stage == index;
                let mut label_rect = rect;
                if active {
                    label_rect.max.x = (rect.right() - STAGE_ACTION_WIDTH).max(rect.left() + 1.);
                }
                let mut tab_response = ui.interact(
                    label_rect,
                    stage_tab_id(layer_id, stage.id),
                    egui::Sense::click_and_drag(),
                );
                let label = stage_label(ui, stage);
                if stages.len() > 1 {
                    let hint = tr(ui.ctx(), "layer_editor.stage_drag_hint");
                    tab_response = tab_response
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text(hint);
                }
                drag_started |= tab_response.drag_started();
                if let Some(origin) = origin.filter(|origin| {
                    label_rect.contains(*origin)
                        && (origin_on_layer || tab_response.is_pointer_button_down_on())
                }) {
                    held = Some(StagePress {
                        payload,
                        origin,
                        pass,
                    });
                }
                if tab_response.clicked() {
                    result.clicked = Some(index);
                    tab_response.request_focus();
                    ui.ctx().request_repaint();
                }
                if keyboard_selection == Some(index) && !ui.clip_rect().contains_rect(label_rect) {
                    tab_response.scroll_to_me(Some(egui::Align::Center));
                }
                super::panel_tabs::paint_tab(
                    ui,
                    &tab_response,
                    rect,
                    &label,
                    active,
                    super::panel_tabs::Placement::Top,
                    super::ui::panel_fill(ui.ctx()),
                    tab_response.has_focus(),
                );
                if index > row_start {
                    super::panel_tabs::paint_divider(
                        ui,
                        rect,
                        selected_stage == index - 1,
                        selected_stage == index,
                    );
                }
                if active {
                    selected_rect = Some(rect);
                    let menu_rect = egui::Rect::from_min_max(label_rect.right_top(), rect.max);
                    if menu_rect.width() > 0. {
                        result.action =
                            layout::stage_menu(ui, menu_rect, action_popup, index, stages.len());
                    }
                }
                hit_regions.push(StageTabRegion {
                    id: stage.id,
                    label: label_rect,
                    tab: rect,
                });
                #[cfg(test)]
                result.tab_rects.push(rect);
                result.bounds = Some(result.bounds.map_or(rect, |bounds| bounds.union(rect)));
                let drop_hover = egui::DragAndDrop::payload::<StageDragPayload>(ui.ctx())
                    .is_some_and(|dragged| {
                        available_for_gesture
                            && dragged.layer_id == layer_id
                            && dragged.stage_id != stage.id
                            && ui.rect_contains_pointer(rect)
                    });
                if drop_hover {
                    let after = ui
                        .ctx()
                        .pointer_interact_pos()
                        .is_some_and(|pointer| pointer.x >= rect.center().x);
                    let x = if after { rect.right() } else { rect.left() };
                    ui.painter().line_segment(
                        [
                            egui::Pos2::new(x, rect.top()),
                            egui::Pos2::new(x, rect.bottom()),
                        ],
                        egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                    );
                }
            }
        });
        last_row = Some(row.response.rect);
        row_start = row_end;
    }
    if let Some(press) = held {
        ui.ctx().data_mut(|data| data.insert_temp(press_id, press));
        // egui can detect the start over a different tab if it received motion with the press.
        if drag_started {
            egui::DragAndDrop::set_payload(ui.ctx(), press.payload);
        }
    }
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new("stage-tab-bounds-test"), result.bounds));
    if let Some(row) = last_row {
        let bar =
            egui::Rect::from_min_max(row.min, egui::pos2(row.left() + available, row.bottom()));
        super::panel_tabs::paint_attachment(
            ui,
            bar,
            super::panel_tabs::Placement::Top,
            selected_rect,
        );
    }
    if available_for_gesture {
        let threshold = ui
            .ctx()
            .options(|options| options.input_options.max_click_dist);
        result.dropped = ui.input(|input| {
            stage_drop_from_events(
                &input.raw.events,
                &hit_regions,
                layer_id,
                ui.clip_rect(),
                threshold,
                previous_press,
            )
        });
        if result.dropped.is_some() {
            egui::DragAndDrop::clear_payload(ui.ctx());
        }
    }
    result
}

/// Escape and an inactive window interrupt a stage drag. `PointerGone` does not:
/// macOS reports it when a held drag crosses the window edge, and the pointer can
/// come back before the release. A release away from the tabs has no drop target.
fn cancels_stage_drop(events: &[egui::Event]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                ..
            } | egui::Event::WindowFocused(false)
        )
    })
}

/// Read the release against the current layout, including motion coalesced with a click.
fn stage_drop_from_events(
    events: &[egui::Event],
    regions: &[StageTabRegion],
    layer_id: LayerId,
    clip: egui::Rect,
    threshold: f32,
    previous_press: Option<StagePress>,
) -> Option<StageDrop> {
    if cancels_stage_drop(events) {
        return None;
    }
    let mut source = previous_press.map(|press| (press.payload.stage_id, press.origin));
    for event in events {
        match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } => {
                source = regions
                    .iter()
                    .find(|region| clip.contains(*pos) && region.label.contains(*pos))
                    .map(|region| (region.id, *pos));
            }
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                ..
            } => {
                if let Some((source_id, origin)) = source.take() {
                    if origin.distance(*pos) > threshold {
                        if let Some(target) = regions.iter().find(|region| {
                            region.id != source_id
                                && clip.contains(*pos)
                                && region.tab.contains(*pos)
                        }) {
                            return Some(StageDrop {
                                payload: StageDragPayload {
                                    layer_id,
                                    stage_id: source_id,
                                },
                                target_id: target.id,
                                after: pos.x >= target.tab.center().x,
                            });
                        }
                    }
                }
            }
            egui::Event::PointerButton { .. } => source = None,
            _ => {}
        }
    }
    None
}

fn reorder_stage_drop(draft: &mut LayerDraft, drop: StageDrop) -> bool {
    if drop.payload.layer_id != draft.layer.id || drop.payload.stage_id == drop.target_id {
        return false;
    }
    let Some(source_index) = draft
        .stages
        .iter()
        .position(|stage| stage.id == drop.payload.stage_id)
    else {
        return false;
    };
    if !draft.stages.iter().any(|stage| stage.id == drop.target_id) {
        return false;
    }
    let stage = draft.stages.remove(source_index);
    let target_index = draft
        .stages
        .iter()
        .position(|candidate| candidate.id == drop.target_id)
        .expect("validated target remains after removing a different stage");
    let insertion = target_index + usize::from(drop.after);
    draft.stages.insert(insertion, stage);
    draft.selected_stage = insertion;
    true
}

fn unique_stage_name(stages: &[ProcessingStage], base: &str) -> String {
    if !stages.iter().any(|stage| stage.name == base) {
        return base.into();
    }
    (2..)
        .map(|suffix| format!("{base} {suffix}"))
        .find(|candidate| stages.iter().all(|stage| stage.name != *candidate))
        .expect("finite stage count always permits a unique name")
}

pub(super) fn load_program_preset(
    preferences: &Preferences,
    namespace: &str,
    name: &str,
) -> Result<ProgramPreset, PreferenceError> {
    let value = preferences.load_preset::<serde_json::Value>(namespace, name)?;
    if let Ok(preset) = serde_json::from_value::<ProgramPreset>(value.clone()) {
        preset.validate().map_err(PreferenceError::Invalid)?;
        return Ok(preset);
    }
    let legacy: LegacyLayerRecipe = serde_json::from_value(value)
        .map_err(|error| PreferenceError::Invalid(format!("Invalid layer recipe: {error}")))?;
    let preset = legacy.into_preset();
    preset.validate().map_err(PreferenceError::Invalid)?;
    Ok(preset)
}

fn stage_label(ui: &egui::Ui, stage: &ProcessingStage) -> String {
    match stage.name.as_str() {
        "Line" => tr(ui.ctx(), "layer_editor.line"),
        "Fill" => tr(ui.ctx(), "layer_editor.fill"),
        "Image" => tr(ui.ctx(), "layer_editor.image"),
        _ => stage.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(layers: &[Layer]) -> LayerEditor {
        LayerEditor::new(7, layers, None, &Preferences::default(), 100).unwrap()
    }

    fn stage_keyboard_frame(
        ctx: &egui::Context,
        editor: &mut LayerEditor,
        key: Option<egui::Key>,
    ) -> egui::FullOutput {
        let events = key
            .into_iter()
            .flat_map(|key| {
                [true, false].map(|pressed| egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
            })
            .collect();
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(930., 620.),
                )),
                events,
                ..Default::default()
            },
            |ctx| assert!(matches!(editor.show(ctx), LayerEditorAction::None)),
        )
    }

    fn has_focus_outline(output: &egui::FullOutput, control: egui::Rect) -> bool {
        output.shapes.iter().any(|clip| {
            matches!(&clip.shape, egui::Shape::Rect(shape)
                if shape.rect == control.shrink(4.)
                    && shape.stroke.width == 1.
                    && clip.clip_rect.contains_rect(shape.rect))
        })
    }

    #[test]
    fn preset_list_opens_from_the_keyboard_with_layer_defaults_and_escape_keeps_the_draft_695() {
        let ctx = egui::Context::default();
        let mut layer = Layer::default_line();
        layer.palette_key = Some(crate::palette::PaletteKey::Blue);
        layer.color = crate::palette::PaletteKey::Blue.display_rgb();
        let mut editor = editor(&[layer]);
        let before = editor.materialize().unwrap();
        let frame = |editor: &mut LayerEditor, key: Option<egui::Key>| {
            let output = stage_keyboard_frame(&ctx, editor, key);
            output
                .shapes
                .iter()
                .filter_map(|entry| match &entry.shape {
                    egui::Shape::Text(shape) => Some(shape.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        frame(&mut editor, None);
        frame(&mut editor, None);
        let (opener, _): (egui::Id, egui::Rect) = ctx
            .data(|data| data.get_temp(egui::Id::new(("preset-menu-test", PRESET_NAMESPACE))))
            .unwrap();
        // The preset commands follow the editor's own language preference.
        let update =
            super::super::preset_controls::tr(editor.preferences.display.language, "preset_update");
        let make_default = tr(&ctx, "layer_make_default");
        assert!(!frame(&mut editor, None).contains(&update));

        ctx.memory_mut(|memory| memory.request_focus(opener));
        frame(&mut editor, None);
        frame(&mut editor, Some(egui::Key::Enter));
        frame(&mut editor, None);
        let shown = frame(&mut editor, None);
        // One list: the preset commands, then the layer's colour defaults.
        let position = |text: &String| shown.iter().position(|shown| shown == text);
        let (update_at, default_at) = (position(&update), position(&make_default));
        assert!(update_at.is_some() && default_at > update_at, "{shown:?}");

        frame(&mut editor, Some(egui::Key::Escape));
        let shown = frame(&mut editor, None);
        assert!(!shown.contains(&update), "{shown:?}");
        assert!(editor.error.is_none());
        assert_eq!(editor.materialize().unwrap(), before);
    }

    #[test]
    fn keyboard_navigation_selects_wrapped_stages_without_reordering_the_draft() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut editor = editor(&[Layer::default_line()]);
        for index in 1..MAX_PROCESSING_STAGES {
            editor.add_stage(false);
            editor.drafts[0].stages[index].name = format!("Long processing stage number {index}");
        }
        editor.drafts[0].selected_stage = 0;
        let layer = editor.drafts[0].layer.id;
        let tab_ids: Vec<_> = editor.drafts[0]
            .stages
            .iter()
            .map(|stage| stage_tab_id(layer, stage.id))
            .collect();
        let before = editor.materialize().unwrap();
        stage_keyboard_frame(&ctx, &mut editor, None);
        ctx.memory_mut(|memory| memory.request_focus(tab_ids[0]));
        for (key, target) in [
            (egui::Key::ArrowLeft, tab_ids.len() - 1),
            (egui::Key::ArrowRight, 0),
            (egui::Key::End, tab_ids.len() - 1),
            (egui::Key::Home, 0),
            (egui::Key::ArrowRight, 1),
        ] {
            let output = stage_keyboard_frame(&ctx, &mut editor, Some(key));
            assert_eq!(editor.drafts[0].selected_stage, target, "{key:?}");
            assert!(ctx.memory(|memory| memory.has_focus(tab_ids[target])));
            let accessibility = output.platform_output.accesskit_update.unwrap();
            assert!(accessibility.nodes.iter().any(|(id, node)| {
                *id == accessibility.focus
                    && node.role() == egui::accesskit::Role::Tab
                    && node.is_selected() == Some(true)
            }));
            assert_eq!(editor.materialize().unwrap(), before);
        }
        stage_keyboard_frame(&ctx, &mut editor, None);
        assert!(ctx.memory(|memory| memory.has_focus(tab_ids[1])));
    }

    #[test]
    fn stage_menu_escape_keeps_the_draft_and_restores_visible_opener_focus() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut editor = editor(&[Layer::default_line()]);
        let draft = &editor.drafts[0];
        let tab = stage_tab_id(draft.layer.id, draft.stages[0].id);
        let before = editor.materialize().unwrap();
        stage_keyboard_frame(&ctx, &mut editor, None);
        ctx.memory_mut(|memory| memory.request_focus(tab));
        stage_keyboard_frame(&ctx, &mut editor, None);
        stage_keyboard_frame(&ctx, &mut editor, Some(egui::Key::Tab));
        let gear = ctx.memory(|memory| memory.focused()).unwrap();
        assert_ne!(gear, tab);

        for _ in 0..2 {
            stage_keyboard_frame(&ctx, &mut editor, Some(egui::Key::Enter));
            stage_keyboard_frame(&ctx, &mut editor, None);
            assert!(ctx.memory(|memory| memory.any_popup_open()));
            assert_eq!(editor.materialize().unwrap(), before);
            let menu = stage_keyboard_frame(&ctx, &mut editor, Some(egui::Key::Tab));
            let duplicate: egui::Rect = ctx
                .data(|data| {
                    data.get_temp(egui::Id::new((
                        "stage-action-test",
                        "layer_editor.duplicate",
                    )))
                })
                .unwrap();
            assert!(has_focus_outline(&menu, duplicate));
            let output = stage_keyboard_frame(&ctx, &mut editor, Some(egui::Key::Escape));
            assert!(!ctx.memory(|memory| memory.any_popup_open()));
            assert!(ctx.memory(|memory| memory.has_focus(gear)));
            let gear_rect: egui::Rect = ctx
                .data(|data| data.get_temp(egui::Id::new("stage-menu-test")))
                .unwrap();
            assert!(has_focus_outline(&output, gear_rect));
            assert_eq!(editor.materialize().unwrap(), before);
        }

        let output = stage_keyboard_frame(&ctx, &mut editor, Some(egui::Key::Tab));
        let add: egui::Rect = ctx
            .data(|data| data.get_temp(egui::Id::new("stage-add-test")))
            .unwrap();
        assert!(has_focus_outline(&output, add));
        stage_keyboard_frame(&ctx, &mut editor, Some(egui::Key::Enter));
        let draft = &editor.drafts[0];
        assert_eq!(draft.stages.len(), 2);
        assert_eq!(draft.selected_stage, 1);
        assert!(ctx.memory(|memory| {
            memory.has_focus(stage_tab_id(draft.layer.id, draft.stages[1].id))
        }));
    }

    #[test]
    fn processing_accessibility_groups_editor_controls_until_cancel() {
        use super::super::localization::{set_locale, UiLocale};
        use egui::accesskit::{Action, ActionRequest, Role};

        for (recipe_only, locale, title) in [
            (false, UiLocale::English, "Cut Settings Editor"),
            (true, UiLocale::Italian, "Ricetta materiale"),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            set_locale(&ctx, locale);
            let mut view = editor(&[Layer::default_line()]);
            if recipe_only {
                view = view.for_material_recipe();
            }
            let before = view.materialize().unwrap();
            let frame = |view: &mut LayerEditor, open, events| {
                let mut action = LayerEditorAction::None;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1280., 820.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let _ = ui.button("Workspace control");
                        });
                        if open {
                            action = view.show(ctx);
                        }
                    },
                );
                (output.platform_output.accesskit_update.unwrap(), action)
            };

            let (measured, _) = frame(&mut view, true, vec![]);
            let (dialog, _) = measured
                .nodes
                .iter()
                .find(|(_, node)| node.role() == Role::Dialog)
                .expect("dialog exists during initial layout");
            let (visible, _) = frame(&mut view, true, vec![]);
            let nodes: std::collections::HashMap<_, _> = visible.nodes.into_iter().collect();
            let root = &nodes[&visible.tree.unwrap().root];
            let container = &nodes[dialog];
            assert!(root.children().contains(dialog));
            assert!(!container.is_hidden());
            assert!(container.is_modal());
            assert_eq!(container.label(), Some(title));
            assert!(container.bounds().is_some_and(|rect| rect.width() > 0.));
            let child_nodes: Vec<_> = container
                .children()
                .iter()
                .map(|id| (id, &nodes[id]))
                .collect();
            let button = |key| {
                let label = tr(&ctx, key);
                child_nodes
                    .iter()
                    .find(|(_, node)| node.role() == Role::Button && node.label() == Some(&label))
                    .map(|(id, _)| **id)
                    .unwrap_or_else(|| panic!("missing button {label}"))
            };
            assert!(!root.children().contains(&button("layer_editor.apply")));
            let mode = tr(&ctx, "layer_editor.mode");
            let line = tr(&ctx, "layer_editor.line");
            assert!(child_nodes.iter().any(|(_, node)| {
                node.role() == Role::ComboBox
                    && node.label().is_none()
                    && node.value() == Some(&line)
                    && node
                        .labelled_by()
                        .iter()
                        .any(|id| nodes[id].value() == Some(&mode))
            }));

            let (_, action) = frame(
                &mut view,
                true,
                vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target: button("cancel"),
                    data: None,
                })],
            );
            assert!(matches!(action, LayerEditorAction::Cancel));
            assert_eq!(view.materialize().unwrap(), before);
            let (closed, _) = frame(&mut view, false, vec![]);
            assert!(closed.nodes.iter().all(|(id, _)| id != dialog));
            let (reopened, _) = frame(&mut view, true, vec![]);
            assert!(reopened
                .nodes
                .iter()
                .any(|(id, node)| id == dialog && !node.is_hidden()));
        }
    }

    #[test]
    fn processing_repair_actions_expose_localized_reason_until_draft_is_valid() {
        use super::super::localization::{set_locale, UiLocale};

        for locale in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            set_locale(&ctx, locale);
            let mut view = editor(&[Layer::default_line()]);
            let stage = view.drafts[0].stages[0].name.clone();
            view.drafts[0].stages[0].name.clear();
            let frame = |view: &mut LayerEditor| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1280., 820.),
                        )),
                        ..Default::default()
                    },
                    |ctx| assert!(matches!(view.show(ctx), LayerEditorAction::None)),
                )
                .platform_output
                .accesskit_update
                .unwrap()
            };
            frame(&mut view);
            let invalid = frame(&mut view);
            let summary = tr(&ctx, "layer_editor.error_stage_name");
            for (key, disabled) in [
                ("layer_editor.apply", true),
                ("layer_editor.go_to_error", false),
                ("generator.details", false),
            ] {
                let label = tr(&ctx, key);
                assert!(
                    invalid.nodes.iter().any(|(_, node)| {
                        node.label() == Some(&label)
                            && node.description() == Some(&summary)
                            && node.is_disabled() == disabled
                    }),
                    "{label}"
                );
            }
            view.drafts[0].stages[0].name = stage;
            let corrected = frame(&mut view);
            let apply = tr(&ctx, "layer_editor.apply");
            assert!(corrected.nodes.iter().any(|(_, node)| {
                node.label() == Some(&apply) && node.description().is_none() && !node.is_disabled()
            }));
            assert!(corrected
                .nodes
                .iter()
                .all(|(_, node)| node.description() != Some(&summary)));
        }
    }

    #[test]
    fn one_centred_page_shows_every_parameter_and_preserves_the_program() {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1710., 1017.));
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                super::super::typography::configure(&ctx);
                super::super::localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for mode in [LayerMode::Line, LayerMode::Fill, LayerMode::Image] {
                    let mut editor = editor(&[Layer::default_line()]);
                    editor.drafts[0].stages[0].recipe.mode = mode;
                    let original = editor.materialize().unwrap();
                    {
                        for _ in 0..3 {
                            let _ = ctx.run(
                                egui::RawInput {
                                    screen_rect: Some(viewport),
                                    ..Default::default()
                                },
                                |ctx| {
                                    editor.show(ctx);
                                },
                            );
                        }
                        assert_eq!(editor.materialize().unwrap(), original);
                        let bounds = ctx
                            .data_mut(|data| {
                                data.get_temp::<egui::Rect>(egui::Id::new("layer-modal-test-rect"))
                            })
                            .unwrap();
                        // The dialog is as wide as its content, not as the window,
                        // and sits in the middle of it.
                        assert!(
                            bounds.width() > 880. && bounds.width() <= 912.,
                            "{mode:?}: {bounds:?}"
                        );
                        assert!(
                            bounds.height() <= 892. && viewport.contains_rect(bounds),
                            "{mode:?}: {bounds:?}"
                        );
                        let offset = bounds.center() - viewport.center();
                        assert!(
                            offset.x.abs() <= 1. && offset.y.abs() <= 1.,
                            "{mode:?}: {bounds:?} is off centre by {offset:?}"
                        );
                        let field = |key: &str| {
                            ctx.data(|data| {
                                let key = format!("layer_editor.{key}");
                                data.get_temp::<egui::Rect>(egui::Id::new((
                                    "recipe-field-test",
                                    key.as_str(),
                                )))
                                .unwrap()
                            })
                        };
                        if mode == LayerMode::Line {
                            // No parameter pages: the mode's own fields are a
                            // second column beside the fields every mode has.
                            let common = ["mode", "speed", "power", "passes", "kerf"].map(field);
                            let [lead_in, lead_out, overcut] =
                                ["lead_in", "lead_out", "overcut"].map(field);
                            for rect in common.iter().chain([&lead_in, &lead_out, &overcut]) {
                                assert!(bounds.contains_rect(*rect), "{rect:?} in {bounds:?}");
                            }
                            for pair in common.windows(2) {
                                assert!((pair[0].left() - pair[1].left()).abs() <= 1.);
                                assert!(pair[1].top() >= pair[0].bottom());
                            }
                            assert!((lead_in.center().y - common[0].center().y).abs() <= 1.);
                            assert!(lead_in.left() > common[0].right());
                            assert!(lead_out.top() >= lead_in.bottom());
                            assert!(overcut.top() >= lead_out.bottom());
                            assert!((lead_out.left() - lead_in.left()).abs() <= 1.);
                            assert!((overcut.left() - lead_in.left()).abs() <= 1.);
                            assert_eq!(
                                [lead_in.width(), lead_out.width(), overcut.width()],
                                [layout::FIELD_WIDTH; 3]
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn coalesced_drag_rejects_cancellation_clipping_clicks_and_secondary_buttons() {
        let first = egui::Rect::from_min_size(egui::pos2(10., 10.), Vec2::new(80., 30.));
        let second = first.translate(Vec2::new(90., 0.));
        let regions = [
            StageTabRegion {
                id: 1,
                label: first,
                tab: first,
            },
            StageTabRegion {
                id: 2,
                label: second,
                tab: second,
            },
        ];
        let clip = first.union(second);
        let press = egui::Event::PointerButton {
            pos: first.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let release = egui::Event::PointerButton {
            pos: second.center(),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(stage_drop_from_events(
            &[press.clone(), release.clone()],
            &regions,
            7,
            clip,
            6.,
            None
        )
        .is_some());
        for cancel in [
            egui::Event::WindowFocused(false),
            egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ] {
            assert!(stage_drop_from_events(
                &[press.clone(), cancel, release.clone()],
                &regions,
                7,
                clip,
                6.,
                None,
            )
            .is_none());
        }
        assert!(stage_drop_from_events(
            &[press.clone(), egui::Event::PointerGone, release.clone()],
            &regions,
            7,
            clip,
            6.,
            None
        )
        .is_some());
        assert!(stage_drop_from_events(
            &[press.clone(), release.clone()],
            &regions,
            7,
            first,
            6.,
            None
        )
        .is_none());
        let secondary = egui::Event::PointerButton {
            pos: first.center(),
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(
            stage_drop_from_events(&[secondary, release], &regions, 7, clip, 6., None).is_none()
        );
        let click = egui::Event::PointerButton {
            pos: first.center() + Vec2::new(1., 0.),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(stage_drop_from_events(&[press, click], &regions, 7, clip, 6., None).is_none());
    }

    #[test]
    fn a_tab_menu_cannot_start_a_drag_and_still_accepts_a_drop_on_its_tab() {
        let tab = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(100., 28.));
        let mut label = tab;
        label.max.x -= STAGE_ACTION_WIDTH;
        let next = tab.translate(Vec2::new(tab.width(), 0.));
        let regions = [
            StageTabRegion { id: 1, label, tab },
            StageTabRegion {
                id: 2,
                label: next,
                tab: next,
            },
        ];
        let mouse = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let menu = egui::pos2(tab.right() - STAGE_ACTION_WIDTH / 2., tab.center().y);
        let clip = tab.union(next);
        assert!(stage_drop_from_events(
            &[mouse(menu, true), mouse(next.center(), false)],
            &regions,
            7,
            clip,
            6.,
            None
        )
        .is_none());
        assert_eq!(
            stage_drop_from_events(
                &[mouse(next.center(), true), mouse(menu, false)],
                &regions,
                7,
                clip,
                6.,
                None
            ),
            Some(StageDrop {
                payload: StageDragPayload {
                    layer_id: 7,
                    stage_id: 2
                },
                target_id: 1,
                after: true,
            }),
        );
    }

    #[test]
    fn actual_pointer_drag_releases_a_stage_drop_on_the_target_half() {
        pointer_stage_case(StageGesture::Drag);
    }

    #[test]
    fn rapid_pointer_drag_with_coalesced_move_and_release_reorders_stages() {
        pointer_stage_case(StageGesture::RapidRelease);
    }

    #[test]
    fn pointer_drag_pressed_moved_and_released_in_one_frame_reorders_stages() {
        pointer_stage_case(StageGesture::Coalesced);
    }

    #[test]
    fn pointer_click_on_a_reorderable_stage_selects_without_dropping() {
        pointer_stage_case(StageGesture::Click);
    }

    #[test]
    fn escape_clears_a_held_stage_press_before_a_coalesced_release() {
        pointer_stage_case(StageGesture::EscapeBeforeDrag);
    }

    #[test]
    fn a_press_coalesced_with_motion_over_another_tab_keeps_its_origin() {
        pointer_stage_case(StageGesture::MotionOnPress);
    }

    #[test]
    fn active_stage_drag_cancels_without_closing_its_modal() {
        pointer_stage_case(StageGesture::EscapeDuringDrag);
        pointer_stage_case(StageGesture::FocusLost);
        pointer_stage_case(StageGesture::EscapeOutsideWindow);
        pointer_stage_case(StageGesture::FocusLostOutsideWindow);
    }

    #[test]
    fn a_stage_drag_survives_leaving_the_window_and_returning() {
        pointer_stage_case(StageGesture::LeaveAndReturn);
        pointer_stage_case(StageGesture::PointerGoneInPlace);
    }

    #[test]
    fn a_stage_drag_released_away_from_the_tabs_moves_nothing() {
        pointer_stage_case(StageGesture::ReleaseOutsideWindow);
        pointer_stage_case(StageGesture::ReleaseAwayFromTabs);
    }

    #[test]
    fn stage_drag_keeps_its_source_when_the_rows_shift_after_press() {
        pointer_stage_case(StageGesture::LayoutShift);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageGesture {
        Drag,
        RapidRelease,
        Coalesced,
        Click,
        EscapeBeforeDrag,
        MotionOnPress,
        EscapeDuringDrag,
        FocusLost,
        EscapeOutsideWindow,
        FocusLostOutsideWindow,
        LeaveAndReturn,
        PointerGoneInPlace,
        ReleaseOutsideWindow,
        ReleaseAwayFromTabs,
        LayoutShift,
    }

    fn pointer_stage_case(gesture: StageGesture) {
        use StageGesture::*;

        let context = egui::Context::default();
        let mut first = Layer::default_line().program.stages()[0].clone();
        first.name = "First phase".into();
        let mut second = first.clone();
        second.id += 1;
        second.name = "Second phase".into();
        let mut third = second.clone();
        third.id += 1;
        third.name = "Third phase".into();
        let stages = vec![first, second, third];
        let in_modal = !matches!(
            gesture,
            Drag | RapidRelease | Coalesced | Click | EscapeBeforeDrag
        );
        let modal_closed = std::cell::Cell::new(false);
        let row_offset = std::cell::Cell::new(if gesture == LayoutShift {
            super::super::panel_tabs::HEIGHT
        } else {
            0.
        });
        let frame = |events: Vec<egui::Event>| {
            let mut result = StageTabResult::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1000., 700.),
                )),
                events,
                ..Default::default()
            };
            let _ = context.run(input, |ctx| {
                if in_modal {
                    let modal =
                        egui::Modal::new(egui::Id::new("test-stage-modal")).show(ctx, |ui| {
                            ui.set_min_size(Vec2::new(190., 180.));
                            ui.set_width(190.);
                            ui.add_space(row_offset.get());
                            result = stage_tabs(ui, 5, &stages, 0);
                        });
                    if modal.should_close() {
                        modal_closed.set(true);
                    }
                } else {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        result = stage_tabs(ui, 5, &stages, 0);
                    });
                }
            });
            result
        };
        frame(vec![]);
        let layout = frame(vec![]);
        let target_index = if gesture == MotionOnPress { 2 } else { 1 };
        let source = layout.tab_rects[usize::from(gesture == Click)].center();
        frame(vec![egui::Event::PointerMoved(source)]);
        let press = egui::Event::PointerButton {
            pos: source,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        if !matches!(gesture, Coalesced | MotionOnPress) {
            frame(vec![press.clone()]);
        }
        let target_rect = if gesture == LayoutShift {
            row_offset.set(0.);
            let moved = frame(vec![]);
            assert!(moved.tab_rects[2].contains(source));
            moved.tab_rects[target_index]
        } else {
            layout.tab_rects[target_index]
        };
        let target = egui::Pos2::new(target_rect.right() - 4.0, target_rect.center().y);
        let release = egui::Event::PointerButton {
            pos: if gesture == Click { source } else { target },
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let cancellation = match gesture {
            EscapeBeforeDrag | EscapeDuringDrag | EscapeOutsideWindow => Some(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }),
            FocusLost | FocusLostOutsideWindow => Some(egui::Event::WindowFocused(false)),
            _ => None,
        };
        // The native order on macOS: the exit and the first position outside
        // arrive together, while the button stays down.
        let outside = egui::pos2(source.x, -52.);
        let leave = vec![egui::Event::PointerGone, egui::Event::PointerMoved(outside)];
        let has_payload = || egui::DragAndDrop::has_payload_of_type::<StageDragPayload>(&context);
        if let Some(cancel) = cancellation {
            if gesture != EscapeBeforeDrag {
                frame(vec![egui::Event::PointerMoved(source + Vec2::new(12., 0.))]);
                assert!(has_payload());
            }
            if matches!(gesture, EscapeOutsideWindow | FocusLostOutsideWindow) {
                frame(leave);
                assert!(has_payload(), "{gesture:?}");
            }
            frame(vec![cancel]);
            assert!(!has_payload());
            frame(vec![]);
            let released = frame(vec![egui::Event::PointerMoved(target), release]);
            assert_eq!(released.clicked, None, "{gesture:?}");
            assert_eq!(released.dropped, None, "{gesture:?}");
            assert!(!modal_closed.get(), "{gesture:?}");
            return;
        }
        if matches!(gesture, ReleaseOutsideWindow | ReleaseAwayFromTabs) {
            frame(vec![egui::Event::PointerMoved(source + Vec2::new(12., 0.))]);
            let away = if gesture == ReleaseOutsideWindow {
                frame(leave);
                outside
            } else {
                let away = egui::pos2(target.x, target.y + 100.);
                frame(vec![egui::Event::PointerMoved(away)]);
                away
            };
            let released = frame(vec![egui::Event::PointerButton {
                pos: away,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            assert_eq!(released.dropped, None, "{gesture:?}");
            assert!(!has_payload(), "{gesture:?}");
            assert_eq!(frame(vec![]).dropped, None, "{gesture:?}");
            assert!(!modal_closed.get(), "{gesture:?}");
            return;
        }
        if gesture == Click {
            let released = frame(vec![release]);
            assert_eq!(released.clicked, Some(1));
            assert_eq!(released.dropped, None);
            return;
        }
        let released = match gesture {
            Coalesced => frame(vec![press, egui::Event::PointerMoved(target), release]),
            RapidRelease => frame(vec![egui::Event::PointerMoved(target), release]),
            MotionOnPress => {
                assert!(target.y > source.y);
                frame(vec![
                    press,
                    egui::Event::PointerMoved(layout.tab_rects[1].center()),
                ]);
                frame(vec![egui::Event::PointerMoved(target)]);
                frame(vec![release])
            }
            _ => {
                frame(vec![egui::Event::PointerMoved(source + Vec2::new(12., 0.))]);
                if matches!(gesture, LeaveAndReturn | PointerGoneInPlace) {
                    frame(if gesture == LeaveAndReturn {
                        leave
                    } else {
                        vec![egui::Event::PointerGone]
                    });
                    assert!(has_payload(), "{gesture:?}");
                    assert_eq!(frame(vec![]).dropped, None, "{gesture:?}");
                    assert!(has_payload(), "{gesture:?}");
                }
                frame(vec![egui::Event::PointerMoved(target)]);
                frame(vec![release])
            }
        };
        assert_eq!(released.clicked, None, "{gesture:?}");
        assert_eq!(
            released.dropped,
            Some(StageDrop {
                payload: StageDragPayload {
                    layer_id: 5,
                    stage_id: stages[0].id
                },
                target_id: stages[target_index].id,
                after: true
            }),
            "{gesture:?}",
        );
    }

    #[test]
    fn modal_contents_stay_bounded_to_the_real_viewport() {
        for size in [Vec2::new(1000.0, 700.0), Vec2::new(1280.0, 852.0)] {
            for mode in [LayerMode::Line, LayerMode::Fill, LayerMode::Image] {
                let context = egui::Context::default();
                let original = vec![Layer::default_line()];
                let mut editor = editor(&original);
                editor.drafts[0].stages[0].recipe.mode = mode;
                for _ in 0..4 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    };
                    let _ = context.run(input, |ctx| {
                        editor.show(ctx);
                    });
                }
                let rect = context
                    .data_mut(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new("layer-modal-test-rect"))
                    })
                    .unwrap();
                assert!(
                    rect.width() <= size.x && rect.height() <= size.y,
                    "{mode:?}: modal {rect:?} exceeds {size:?}"
                );
                assert!(
                    rect.min.x >= 0.0 && rect.min.y >= 0.0,
                    "{mode:?}: modal starts offscreen: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn full_dialog_fits_the_current_page_below_stationary_tabs() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut editor = editor(&[Layer::default_line()]);
        for index in 1..MAX_PROCESSING_STAGES {
            editor.add_stage(false);
            editor.drafts[0].stages[index].name =
                format!("Phase {index} with a long name for a wrapping row");
        }
        let last = editor.drafts[0].stages.last_mut().unwrap();
        last.recipe.set_mode(LayerMode::Image).unwrap();
        last.recipe.image_tone = Some(crate::image_tools::ToneSettings::default());
        let before = editor.materialize().unwrap();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1710., 985.));
        let view = |editor: &mut LayerEditor, index| {
            editor.drafts[0].selected_stage = index;
            for _ in 0..4 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        ..Default::default()
                    },
                    |ctx| assert!(matches!(editor.show(ctx), LayerEditorAction::None)),
                );
            }
            let (modal, tabs, body, buttons) = ctx.data(|data| {
                let modal: egui::Rect = data
                    .get_temp(egui::Id::new("layer-modal-test-rect"))
                    .unwrap();
                let tabs: Option<egui::Rect> = data
                    .get_temp(egui::Id::new("stage-tab-bounds-test"))
                    .unwrap();
                let (body, content, offset): (egui::Rect, Vec2, Vec2) =
                    data.get_temp(egui::Id::new("layer-body-test")).unwrap();
                let buttons: Vec<egui::Rect> = data
                    .get_temp(egui::Id::new("editor-footer-action-rects"))
                    .unwrap();
                assert_eq!(offset, Vec2::ZERO);
                assert!(content.y <= body.height() + 1.);
                (modal, tabs.unwrap(), body, buttons)
            });
            assert!(viewport.contains_rect(modal));
            for button in buttons {
                assert!(modal.contains_rect(button));
                let gap = button.top() - body.bottom();
                assert!((0. ..=24.).contains(&gap), "footer gap {gap}");
            }
            (modal, tabs)
        };
        let (line, line_tabs) = view(&mut editor, 0);
        assert!(line.height() < 650., "{line:?} still reserves unused space");
        let (image, image_tabs) = view(&mut editor, MAX_PROCESSING_STAGES - 1);
        assert!(image.height() > line.height() + 50., "{line:?} / {image:?}");
        // Both heights stay centred in the window.
        for modal in [line, image] {
            assert!(
                (modal.center() - viewport.center()).length() <= 1.,
                "{modal:?}"
            );
        }
        assert_eq!(image.width(), line.width());
        assert_eq!(image_tabs.size(), line_tabs.size());
        assert_eq!(image_tabs.left(), line_tabs.left());
        let dither = ctx.data(|data| {
            data.get_temp::<egui::Rect>(egui::Id::new("image-tone-dither-test-rect"))
                .unwrap()
        });
        assert!(image.contains_rect(dither));
        assert_eq!(view(&mut editor, 0), (line, line_tabs));
        assert_eq!(editor.materialize().unwrap(), before);
    }

    #[test]
    fn general_recipe_fields_fit_on_open_across_modes_and_window_sizes() {
        use crate::app::localization::{set_locale, UiLocale};
        for (size, locale, dark) in [
            (Vec2::new(1000., 700.), UiLocale::English, false),
            (Vec2::new(1280., 820.), UiLocale::Italian, true),
            (Vec2::new(1710., 985.), UiLocale::English, true),
        ] {
            for (mode, mode_field) in [
                (LayerMode::Line, "layer_editor.kerf"),
                (LayerMode::Fill, "layer_editor.spacing"),
                (LayerMode::Image, "layer_editor.interval"),
            ] {
                for (recipe_only, stage_count) in
                    [(false, 1), (false, MAX_PROCESSING_STAGES), (true, 1)]
                {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let mut editor = editor(&[Layer::default_line()]);
                    if recipe_only {
                        editor = editor.for_material_recipe();
                    }
                    for index in 1..stage_count {
                        editor.add_stage(false);
                        editor.drafts[0].stages[index].name =
                            format!("{index}. Long processing stage name for a bounded tab");
                    }
                    editor.drafts[0].selected_stage = 0;
                    editor.drafts[0].stages[0].recipe.set_mode(mode).unwrap();
                    let before = editor.materialize().unwrap();
                    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                    for _ in 0..4 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(viewport),
                                ..Default::default()
                            },
                            |ctx| {
                                assert!(matches!(editor.show(ctx), LayerEditorAction::None));
                            },
                        );
                    }
                    let (clip, content, offset): (egui::Rect, Vec2, Vec2) =
                        ctx.data(|data| data.get_temp(egui::Id::new("layer-body-test")).unwrap());
                    assert_eq!(offset, Vec2::ZERO);
                    for field in [
                        "layer_editor.mode",
                        "layer_editor.speed",
                        "layer_editor.power",
                        "layer_editor.passes",
                        mode_field,
                    ] {
                        let rect = ctx.data(|data| {
                            data.get_temp::<egui::Rect>(egui::Id::new(("recipe-field-test", field)))
                                .unwrap()
                        });
                        assert!(
                            clip.expand(1.).contains_rect(rect),
                            "{field} {rect:?} clipped by {clip:?} at {size:?}"
                        );
                    }
                    assert!(
                        content.y <= clip.height() + 1.,
                        "{mode:?}/{stage_count}/{size:?}: {content:?} in {clip:?}"
                    );
                    let footer = ctx.data(|data| {
                        data.get_temp::<Vec<egui::Rect>>(egui::Id::new(
                            "editor-footer-action-rects",
                        ))
                        .unwrap()
                    });
                    assert!(footer
                        .iter()
                        .all(|rect| viewport.contains_rect(*rect) && rect.top() >= clip.bottom()));
                    assert_eq!(editor.materialize().unwrap(), before);
                }
            }
        }
    }

    #[test]
    fn stage_strip_adds_duplicates_moves_and_removes_through_its_own_controls() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::typography::configure(&ctx);
        let mut editor = editor(&[Layer::default_line()]);
        let origin = editor.drafts[0].stages[0].id;
        let frame = |editor: &mut LayerEditor, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280., 820.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| assert!(matches!(editor.show(ctx), LayerEditorAction::None)),
            );
        };
        let rect = |id| ctx.data(|data| data.get_temp::<egui::Rect>(id).unwrap());
        let click = |editor: &mut LayerEditor, rect: egui::Rect| {
            let pos = rect.center();
            for pressed in [true, false] {
                frame(
                    editor,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            for _ in 0..3 {
                frame(editor, vec![]);
            }
        };
        for _ in 0..4 {
            frame(&mut editor, vec![]);
        }
        let add = rect(egui::Id::new("stage-add-test"));
        let menu = rect(egui::Id::new("stage-menu-test"));
        assert_eq!(add.y_range(), menu.y_range());
        assert!(add.left() >= menu.right());
        click(&mut editor, add);
        assert_eq!(editor.drafts[0].stages.len(), 2);
        let added = editor.drafts[0].stages[1].id;
        click(&mut editor, rect(egui::Id::new("stage-menu-test")));
        assert!(ctx.memory(|memory| memory.any_popup_open()));
        let before_escape = editor.materialize().unwrap();
        frame(
            &mut editor,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert_eq!(editor.materialize().unwrap(), before_escape);
        let action = |editor: &mut LayerEditor, key| {
            click(editor, rect(egui::Id::new("stage-menu-test")));
            click(editor, rect(egui::Id::new(("stage-action-test", key))));
        };
        action(&mut editor, "layer_editor.duplicate");
        assert_eq!(editor.drafts[0].stages.len(), 3);
        let duplicate = editor.drafts[0].stages[2].id;
        action(&mut editor, "layer_editor.stage_left");
        assert_eq!(editor.drafts[0].stages[1].id, duplicate);
        action(&mut editor, "layer_editor.remove");
        assert_eq!(
            editor.drafts[0]
                .stages
                .iter()
                .map(|stage| stage.id)
                .collect::<Vec<_>>(),
            [origin, added]
        );
    }

    #[test]
    fn preset_stays_aligned_with_title_above_layer_fields() {
        use super::super::localization::{set_locale, UiLocale};
        use crate::preferences::LanguagePreference;

        for (locale, language) in [
            (UiLocale::English, LanguagePreference::English),
            (UiLocale::Italian, LanguagePreference::Italian),
        ] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            set_locale(&ctx, locale);
            let mut layer = Layer::default_line();
            layer.palette_key = Some(crate::palette::PaletteKey::Blue);
            let mut editor = editor(&[layer]);
            editor.preferences.display.language = language;
            let before = editor.materialize().unwrap();
            editor.air_available = true;
            ctx.all_styles_mut(|style| {
                style.spacing.item_spacing = Vec2::new(10., 8.);
                style.spacing.interact_size.y = super::super::form_controls::FIELD_HEIGHT;
                style.spacing.button_padding = Vec2::new(12., 7.);
            });
            for (viewport, scale) in [
                (Vec2::new(1280., 820.), 1.),
                (Vec2::new(1050., 600.), 1.),
                (Vec2::new(940., 600.), 1.),
                (Vec2::new(940., 600.), 2.),
                (Vec2::new(939., 600.), 2.),
                (Vec2::new(911., 459.), 1.5),
                (Vec2::new(667., 467.), 1.),
            ] {
                for _ in 0..4 {
                    let mut input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, viewport)),
                        ..Default::default()
                    };
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(scale);
                    let _ = ctx.run(input, |ctx| {
                        assert!(matches!(editor.show(ctx), LayerEditorAction::None))
                    });
                }
                let (name, output, passes, preset, body) = ctx.data(|data| {
                    let (name, output): (egui::Rect, egui::Rect) =
                        data.get_temp(egui::Id::new("layer-metadata-test")).unwrap();
                    let passes: egui::Rect =
                        data.get_temp(egui::Id::new("layer-passes-test")).unwrap();
                    let (_, preset): (egui::Id, egui::Rect) = data
                        .get_temp(egui::Id::new(("preset-menu-test", PRESET_NAMESPACE)))
                        .unwrap();
                    let (body, _, _): (egui::Rect, Vec2, Vec2) =
                        data.get_temp(egui::Id::new("layer-body-test")).unwrap();
                    (name, output, passes, preset, body)
                });
                for rect in [name, output, passes] {
                    assert!(body.expand(1.).contains_rect(rect), "{rect:?} in {body:?}");
                }
                assert!(
                    preset.width() >= 109.,
                    "{locale:?}/{viewport:?}: {preset:?}"
                );
                let heading = ctx
                    .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("layer-heading-test")))
                    .unwrap();
                assert!(
                    (heading.center().y - preset.center().y).abs() <= 1.
                        && heading.right() < preset.left(),
                    "{locale:?}/{viewport:?}: {heading:?}, {preset:?}"
                );
                assert!(preset.bottom() <= body.top());
                let expected = if viewport.x >= 1050. { 40. } else { 32. };
                assert!((preset.height() - expected).abs() <= 1.);
                if viewport.x > 900. {
                    let (stage, _) = ctx
                        .data(|d| {
                            d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new(
                                "stage-metadata-test",
                            ))
                        })
                        .unwrap();
                    assert!(
                        (name.right() - stage.right()).abs() <= 1.,
                        "{locale:?}/{viewport:?}: {name:?}, {stage:?}"
                    );
                    for pair in [name, output, passes].windows(2) {
                        assert!(
                            (pair[0].center().y - pair[1].center().y).abs() <= 1.
                                && pair[1].left() >= pair[0].right(),
                            "{locale:?}/{viewport:?}: {pair:?}"
                        );
                    }
                }
                assert_eq!(editor.materialize().unwrap(), before);
            }
        }
    }

    #[test]
    fn processing_fields_align_across_groups_in_both_languages() {
        use super::super::localization::{set_locale, UiLocale};
        use crate::preferences::LanguagePreference;

        let ctx = egui::Context::default();
        for (locale, language) in [
            (UiLocale::English, LanguagePreference::English),
            (UiLocale::Italian, LanguagePreference::Italian),
        ] {
            super::super::typography::configure(&ctx);
            set_locale(&ctx, locale);
            let mut editor = editor(&[Layer::default_line()]);
            editor.preferences.display.language = language;
            let before = editor.materialize().unwrap();
            for (size, font_scale) in [
                (Vec2::new(1280., 820.), 1.),
                (Vec2::new(715., 500.), 1.),
                (Vec2::new(715., 500.), 1.45),
            ] {
                if font_scale != 1. {
                    ctx.all_styles_mut(|style| {
                        for font in style.text_styles.values_mut() {
                            font.size *= font_scale;
                        }
                    });
                }
                let frame = |editor: &mut LayerEditor| {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| assert!(matches!(editor.show(ctx), LayerEditorAction::None)),
                    );
                };
                for _ in 0..4 {
                    frame(&mut editor);
                }
                let pair =
                    |id| ctx.data(|data| data.get_temp::<(egui::Rect, egui::Rect)>(id).unwrap());
                let (layer_name, output) = pair(egui::Id::new("layer-metadata-test"));
                let (_, preset): (egui::Id, egui::Rect) = ctx
                    .data(|data| {
                        data.get_temp(egui::Id::new(("preset-menu-test", PRESET_NAMESPACE)))
                    })
                    .unwrap();
                let (stage_name, stage_output) = pair(egui::Id::new("stage-metadata-test"));
                let passes = ctx.data(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("layer-passes-test"))
                        .unwrap()
                });
                let (body, _, _): (egui::Rect, Vec2, Vec2) = ctx
                    .data(|data| data.get_temp(egui::Id::new("layer-body-test")))
                    .unwrap();
                for rect in [layer_name, output, passes] {
                    assert!(body.expand(1.).contains_rect(rect), "{rect:?} in {body:?}");
                    assert!(rect.width() > 1.);
                }
                let parameter = |key| {
                    ctx.data(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new(("recipe-field-test", key)))
                    })
                    .unwrap()
                };
                let check_axis = |rect: egui::Rect| {
                    assert!(
                        (layer_name.left() - rect.left()).abs() <= 1.,
                        "{locale:?}/{size:?}/{font_scale}: layer {layer_name:?}, field {rect:?}"
                    );
                };
                for rect in [stage_name, parameter("layer_editor.mode")] {
                    check_axis(rect);
                }
                if font_scale == 1. {
                    assert!((layer_name.center().y - output.center().y).abs() <= 1.);
                    assert!((stage_name.center().y - stage_output.center().y).abs() <= 1.);
                }
                assert!(preset.bottom() <= body.top());
                // The mode's own fields share one axis too: beside the common
                // fields when two columns fit, beneath them otherwise.
                let mode = parameter("layer_editor.mode");
                let lead_in = parameter("layer_editor.lead_in");
                let beside = lead_in.left() > mode.right();
                if !beside {
                    check_axis(lead_in);
                }
                let recipe = &mut editor.drafts[0].stages[0].recipe;
                let line = recipe.clone();
                recipe.set_mode(LayerMode::Image).unwrap();
                frame(&mut editor);
                frame(&mut editor);
                let overscan = parameter("layer_editor.overscan");
                assert!(
                    (overscan.left() - lead_in.left()).abs() <= 1.,
                    "{locale:?}/{size:?}/{font_scale}: {lead_in:?} / {overscan:?}"
                );
                editor.drafts[0].stages[0].recipe = line;
                assert_eq!(editor.materialize().unwrap(), before);
            }
        }
    }

    #[test]
    fn compact_zoom_keeps_navigation_visible_while_parameters_scroll() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::Italian);
        let mut editor = editor(&[Layer::default_line()]);
        for index in 1..MAX_PROCESSING_STAGES {
            editor.add_stage(false);
            editor.drafts[0].stages[index].name =
                format!("{index}. A long stage name in the compact editor");
        }
        let last = editor.drafts[0].stages.last_mut().unwrap();
        last.recipe.set_mode(LayerMode::Image).unwrap();
        last.recipe.image_tone = Some(crate::image_tools::ToneSettings::default());
        let before = editor.materialize().unwrap();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(715., 500.));
        let frame = |editor: &mut LayerEditor, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    events,
                    ..Default::default()
                },
                |ctx| assert!(matches!(editor.show(ctx), LayerEditorAction::None)),
            );
        };
        for _ in 0..4 {
            frame(&mut editor, vec![]);
        }
        let scroll_area = |id| {
            ctx.data(|data| data.get_temp::<(egui::Rect, Vec2, Vec2)>(egui::Id::new(id)))
                .unwrap()
        };
        let rect = |id| ctx.data(|data| data.get_temp::<egui::Rect>(id)).unwrap();
        let stages = || {
            ctx.data(|data| {
                data.get_temp::<Option<egui::Rect>>(egui::Id::new("stage-tab-bounds-test"))
                    .flatten()
            })
            .unwrap()
        };
        let footer = || {
            ctx.data(|data| {
                data.get_temp::<Vec<egui::Rect>>(egui::Id::new("editor-footer-action-rects"))
                    .unwrap()
            })
        };
        let (body, _, _) = scroll_area("layer-body-test");
        let passes = rect(egui::Id::new("layer-passes-test"));
        assert!(
            body.expand(1.).contains_rect(passes),
            "{passes:?} in {body:?}"
        );
        assert!(stages().height() <= 2. * super::super::panel_tabs::HEIGHT + 1.);
        let (parameters, _, _) = scroll_area("stage-parameters-test");
        for key in [
            "layer_editor.mode",
            "layer_editor.speed",
            "layer_editor.power",
            "layer_editor.passes",
            "layer_editor.interval",
        ] {
            let field = rect(egui::Id::new(("recipe-field-test", key)));
            assert!(
                parameters.expand(1.).contains_rect(field),
                "{key}: {field:?} in {parameters:?}, body {body:?}, stages {:?}, passes {passes:?}",
                stages()
            );
        }

        let (parameters, content, offset) = scroll_area("stage-parameters-test");
        assert!(
            content.y > parameters.height(),
            "{content:?} fits in {parameters:?}"
        );
        assert_eq!(offset, Vec2::ZERO);
        for key in ["layer_editor.overscan", "layer_editor.bidirectional_rows"] {
            assert!(parameters
                .expand(1.)
                .contains_rect(rect(egui::Id::new(("recipe-field-test", key)))));
        }
        let last_field = egui::Id::new("image-tone-dither-test-rect");
        assert!(rect(last_field).bottom() > parameters.bottom());
        let navigation = stages();
        let actions = footer();
        for _ in 0..3 {
            frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(parameters.center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0., -1_000.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        for _ in 0..4 {
            frame(&mut editor, vec![]);
        }
        let (parameters, _, offset) = scroll_area("stage-parameters-test");
        assert!(offset.y > 0. && parameters.expand(1.).contains_rect(rect(last_field)));
        let (body, content, outer_offset) = scroll_area("layer-body-test");
        assert_eq!(outer_offset, Vec2::ZERO);
        assert!(content.y <= body.height() + 1., "{content:?} in {body:?}");
        assert_eq!(stages(), navigation);
        assert_eq!(footer(), actions);
        assert_eq!(editor.materialize().unwrap(), before);
    }

    #[test]
    fn compact_enlarged_dialog_keeps_an_invalid_stage_reachable() {
        for size in [Vec2::new(1000., 700.), Vec2::new(550., 360.)] {
            invalid_stage_viewport(size);
        }
    }

    fn invalid_stage_viewport(size: Vec2) {
        let ctx = egui::Context::default();
        crate::app::localization::set_locale(&ctx, crate::app::localization::UiLocale::Italian);
        ctx.all_styles_mut(|style| {
            for font in style.text_styles.values_mut() {
                font.size *= 1.45;
            }
        });
        let first = Layer::default_line();
        let mut second = first.clone();
        second.id += 1;
        second.name = "Hidden error on another layer".into();
        let mut editor = editor(&[first, second]);
        editor.selected = 1;
        editor.add_stage(false);
        editor.drafts[1].stages[1].name.clear();
        editor.selected = 0;
        let issue = editor.validation_error().unwrap();
        assert_eq!((issue.layer, issue.stage), (1, Some(1)));
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    assert!(matches!(editor.show(ctx), LayerEditorAction::None));
                },
            );
        };
        for _ in 0..4 {
            frame(vec![]);
        }
        let clip: (egui::Rect, Vec2, Vec2) =
            ctx.data(|data| data.get_temp(egui::Id::new("layer-body-test")).unwrap());
        let banner = ctx.data(|data| {
            data.get_temp::<egui::Rect>(egui::Id::new("layer-error-test"))
                .unwrap()
        });
        assert!(viewport.contains_rect(banner) && banner.bottom() <= clip.0.top());
        let footer = ctx.data(|data| {
            data.get_temp::<Vec<egui::Rect>>(egui::Id::new("editor-footer-action-rects"))
                .unwrap()
        });
        assert!(footer
            .iter()
            .all(|rect| viewport.contains_rect(*rect) && rect.top() >= clip.0.bottom()));
        let jump = ctx.data(|data| {
            data.get_temp::<egui::Rect>(egui::Id::new("layer-error-jump-test"))
                .unwrap()
        });
        let click = |pressed| egui::Event::PointerButton {
            pos: jump.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(jump.center()), click(true)]);
        frame(vec![click(false)]);
        for _ in 0..30 {
            frame(vec![]);
        }
        assert_eq!(editor.selected, 1);
        assert_eq!(editor.drafts[1].selected_stage, 1);
        assert!(editor.materialize().is_err());
        let focused = ctx
            .data(|data| data.get_temp::<egui::Id>(egui::Id::new("layer-error-focused-field")))
            .expect("the stage name received focus");
        assert!(ctx.memory(|memory| memory.has_focus(focused)));
        if size.y < 400. {
            let (body, _, offset) = ctx.data(|data| {
                data.get_temp::<(egui::Rect, Vec2, Vec2)>(egui::Id::new("layer-body-test"))
                    .unwrap()
            });
            let (name, _) = ctx.data(|data| {
                data.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("stage-metadata-test"))
                    .unwrap()
            });
            // With the setup on one row the stage name may already be in
            // view; what matters is that the focused field is reachable.
            let _ = offset;
            assert!(body.expand(1.).contains_rect(name), "{name:?} in {body:?}");
        }
    }

    #[test]
    fn duplicate_name_targets_the_first_program_error_before_later_invalid_fields() {
        let mut editor = editor(&[Layer::default_line()]);
        editor.add_stage(false);
        editor.add_stage(false);
        editor.drafts[0].stages[1].name = " Line ".into();
        editor.drafts[0].stages[2].recipe.speed_mm_min = 0.0;
        let issue = editor.validation_error().unwrap();
        assert_eq!(issue.stage, Some(1));
        assert_eq!(issue.target.key, Some("layer_editor.stage_name"));
        assert!(issue
            .detail
            .ends_with("Stage names must be unique within a layer"));
        assert_eq!(editor.materialize().unwrap_err(), issue.detail,);
    }

    #[test]
    fn an_error_in_a_mode_field_focuses_the_existing_field() {
        use crate::cut_settings::BridgeMode;

        for size in [Vec2::new(1280., 820.), Vec2::new(550., 360.)] {
            let mut editor = editor(&[Layer::default_line()]);
            let bridges = &mut editor.drafts[0].stages[0].recipe.cut.bridges;
            bridges.mode = BridgeMode::Automatic {
                count: 7,
                skip_inner: true,
            };
            bridges.width_mm = 0.0;
            let recipe = editor.drafts[0].stages[0].recipe.clone();
            let ctx = egui::Context::default();
            let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut frame = |events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        events,
                        ..Default::default()
                    },
                    |ctx| assert!(matches!(editor.show(ctx), LayerEditorAction::None)),
                );
            };
            for _ in 0..5 {
                frame(vec![]);
            }
            let jump = ctx.data(|data| {
                data.get_temp::<egui::Rect>(egui::Id::new("layer-error-jump-test"))
                    .unwrap()
            });
            let click = |pressed| egui::Event::PointerButton {
                pos: jump.center(),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(jump.center()), click(true)]);
            frame(vec![click(false)]);
            for _ in 0..40 {
                frame(vec![]);
            }
            let focused = ctx
                .data(|data| data.get_temp::<egui::Id>(egui::Id::new("layer-error-focused-field")))
                .expect("the bridge width received focus");
            assert!(ctx.memory(|memory| memory.has_focus(focused)));
            let field = ctx.data(|data| {
                data.get_temp::<egui::Rect>(egui::Id::new((
                    "recipe-field-test",
                    "layer_editor.width",
                )))
                .unwrap()
            });
            let body = ctx.data(|data| {
                data.get_temp::<(egui::Rect, Vec2, Vec2)>(egui::Id::new("layer-body-test"))
                    .unwrap()
                    .0
            });
            assert!(
                body.expand(1.).contains_rect(field),
                "{field:?} in {body:?}"
            );
            frame(vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            frame(vec![]);
            assert!(!ctx.memory(|memory| memory.has_focus(focused)));
            assert_eq!(editor.drafts[0].stages[0].recipe, recipe);
        }
    }

    #[test]
    fn color_default_capture_all_reset_remain_draft_only_and_keep_identity() {
        let mut layer = Layer::default_line();
        layer.palette_key = Some(crate::palette::PaletteKey::Red);
        layer.color = crate::palette::PaletteKey::Red.display_rgb();
        let original = vec![layer];
        let mut editor = editor(&original);
        editor.add_stage(false);
        editor.drafts[0].global_passes = 3;
        editor.drafts[0].stages[0].recipe.speed_mm_min = 2345.0;
        editor.capture_selected_default(true).unwrap();
        assert_eq!(editor.preferences.layer_defaults.colors.len(), 30);
        assert_eq!(editor.original_preferences, Preferences::default());
        assert_eq!(original[0].program.stages().len(), 1);
        editor.drafts[0].stages[0].recipe.speed_mm_min = 99.0;
        let next_before = editor.next_stage_id;
        editor.reset_selected_default().unwrap();
        let output = editor.materialize().unwrap();
        assert_eq!(output[0].id, original[0].id);
        assert_eq!(output[0].palette_key, original[0].palette_key);
        assert_eq!(output[0].name, original[0].name);
        assert_eq!(output[0].program.global_passes(), 3);
        assert_eq!(output[0].speed_mm_min, 2345.0);
        assert!(output[0]
            .program
            .stages()
            .iter()
            .all(|stage| stage.id >= next_before));
        // Dropping the draft is Cancel: neither source layers nor source preferences changed.
        drop(editor);
        assert_eq!(original[0].speed_mm_min, 1000.0);
    }

    #[test]
    fn add_duplicate_reorder_and_remove_preserve_stable_stage_ids() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        editor.add_stage(false);
        editor.add_stage(true);
        assert_eq!(
            editor.drafts[0]
                .stages
                .iter()
                .map(|stage| stage.id)
                .collect::<Vec<_>>(),
            vec![1, 100, 101]
        );
        editor.drafts[0].stages.swap(0, 2);
        assert_eq!(
            editor.drafts[0]
                .stages
                .iter()
                .map(|stage| stage.id)
                .collect::<Vec<_>>(),
            vec![101, 100, 1]
        );
        editor.drafts[0].stages.remove(1);
        let result = editor.materialize().unwrap();
        assert_eq!(
            result[0]
                .program
                .stages()
                .iter()
                .map(|stage| stage.id)
                .collect::<Vec<_>>(),
            vec![101, 1]
        );
        assert_eq!(editor.next_stage_id, 102);
        assert_eq!(original[0].program.stages()[0].id, 1);
    }

    #[test]
    fn admission_error_is_retained_by_the_active_editor_draft() {
        let layer = Layer::default_line();
        let mut editor = LayerEditor::new(0, &[layer], None, &Preferences::default(), 100).unwrap();
        let before = editor.materialize().unwrap();
        editor.report_admission_error("Constrained artwork requires Line stages".into());
        assert_eq!(
            editor.error.as_deref(),
            Some("Constrained artwork requires Line stages")
        );
        assert_eq!(editor.materialize().unwrap(), before);
    }

    #[test]
    fn cancel_draft_does_not_modify_source_or_preferences() {
        let original = vec![Layer::default_line()];
        let preferences = Preferences::default();
        let mut editor = LayerEditor::new(7, &original, None, &preferences, 100).unwrap();
        editor.add_stage(false);
        editor.drafts[0].stages[0].recipe.cut.kerf_offset_mm = 0.2;
        assert_eq!(original[0].program.stages().len(), 1);
        assert_eq!(original[0].primary_stage().cut.kerf_offset_mm, 0.0);
        assert!(preferences
            .preset_names(PRESET_NAMESPACE)
            .unwrap()
            .is_empty());
        assert_eq!(editor.source_revision, 7);
    }

    #[test]
    fn numeric_display_preferences_never_clamp_or_round_existing_recipe_values() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        for precision in [0_usize, 2, 6] {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("sparkline-decimal-places"), precision));
            for value in [42.987654321, -0.125, 101.25] {
                let mut source = value;
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        parameters::numeric(
                            ui,
                            "layer_editor.power",
                            &mut source,
                            0. ..=100.,
                            " %",
                            None,
                        );
                    });
                });
                assert_eq!(source, value);
            }
        }
    }

    #[test]
    fn complete_program_validation_includes_unselected_layers_and_stages() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        assert!(editor.validation_error().is_none());
        editor.add_stage(true);
        editor.drafts[0].selected_stage = 0;
        editor.drafts[0].stages[1].recipe.speed_mm_min = f64::NAN;
        assert!(editor.validation_error().is_some());
        assert!(editor.materialize().is_err());
        assert_eq!(original[0].primary_stage().speed_mm_min, 1000.);
    }

    #[test]
    fn recipe_program_render_keeps_exact_draft_and_uses_compact_bounds() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let original = vec![Layer::default_line()];
        let mut view = editor(&original).for_material_recipe();
        view.drafts[0].stages[0].recipe.power_percent = 42.987654321;
        let before = view.materialize().unwrap();
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1710., 1017.),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                view.show(ctx);
            });
        }
        let rect = ctx
            .data_mut(|data| data.get_temp::<egui::Rect>(egui::Id::new("layer-modal-test-rect")))
            .unwrap();
        assert!(rect.width() <= 740. && rect.height() <= 500., "{rect:?}");
        assert_eq!(view.materialize().unwrap(), before);
        assert_eq!(original[0].primary_stage().power_percent, 20.);
    }

    #[test]
    fn material_recipe_mode_reuses_program_editor_without_layer_presets() {
        let original = vec![Layer::default_line()];
        let preferences = Preferences::default();
        let editor = LayerEditor::new(7, &original, None, &preferences, 100)
            .unwrap()
            .for_material_recipe();
        assert!(editor.recipe_only);
        assert_eq!(editor.preferences, preferences);
    }

    #[test]
    fn program_preset_roundtrip_keeps_complete_order_and_allocates_only_extra_ids() {
        let mut original_layer = Layer::default_line();
        original_layer.palette_key = Some(crate::palette::PaletteKey::Blue);
        let original = vec![original_layer];
        let mut source = editor(&original);
        source.add_stage(false);
        source.drafts[0].stages[0].name = "Engrave".into();
        source.drafts[0].stages[1].name = "Cut".into();
        source.drafts[0].global_passes = 3;
        let preset = ProgramPreset::capture(&source.drafts[0]);
        let wire = serde_json::to_value(&preset).unwrap();
        assert!(wire.get("layer_id").is_none());
        assert!(wire.get("selected_stage").is_none());
        assert!(wire["stages"][0].get("id").is_none());

        let mut target = editor(&original);
        target.apply_preset(preset).unwrap();
        assert_eq!(target.drafts[0].stages[0].id, 1);
        assert_eq!(target.drafts[0].stages[1].id, 100);
        assert_eq!(target.drafts[0].global_passes, 3);
        assert_eq!(target.drafts[0].stages[0].name, "Engrave");
        assert_eq!(target.drafts[0].stages[1].name, "Cut");
        assert_eq!(target.drafts[0].layer.id, original[0].id);
        assert_eq!(target.drafts[0].layer.palette_key, original[0].palette_key);
    }

    #[test]
    fn legacy_fill_line_preset_becomes_two_explicit_stages() {
        let legacy = LegacyLayerRecipe {
            mode: LayerMode::FillLine,
            speed_mm_min: 2_000.0,
            power_percent: 30.0,
            passes: 2,
            sample_interval_mm: 0.1,
            fill: crate::fill::FillSettings::default(),
            cut: CutSettings::default(),
            outline: Some(crate::document::OutlineRecipe {
                speed_mm_min: 500.0,
                power_percent: 80.0,
                passes: 1,
            }),
        };
        let preset = legacy.into_preset();
        assert_eq!(preset.stages.len(), 2);
        assert_eq!(preset.stages[0].recipe.mode, LayerMode::Fill);
        assert_eq!(preset.stages[1].recipe.mode, LayerMode::Line);
        assert_eq!(preset.stages[1].recipe.speed_mm_min, 500.0);
    }

    #[test]
    fn legacy_fill_line_storage_loads_through_the_shared_loader_boundary() {
        let legacy = LegacyLayerRecipe {
            mode: LayerMode::FillLine,
            speed_mm_min: 2_000.0,
            power_percent: 30.0,
            passes: 2,
            sample_interval_mm: 0.1,
            fill: crate::fill::FillSettings::default(),
            cut: CutSettings::default(),
            outline: None,
        };
        let mut preferences = Preferences::default();
        preferences
            .save_preset(PRESET_NAMESPACE, "Legacy", &legacy)
            .unwrap();
        let preset = load_program_preset(&preferences, PRESET_NAMESPACE, "Legacy").unwrap();
        assert_eq!(preset.stages.len(), 2);
        assert_eq!(preset.stages[0].recipe.mode, LayerMode::Fill);
        assert_eq!(preset.stages[1].recipe.mode, LayerMode::Line);
        crate::app::preset_controls::assert_file_round_trip(
            &preferences,
            PRESET_NAMESPACE,
            load_program_preset,
        );
    }

    #[test]
    fn invalid_preset_is_rejected_before_draft_or_identity_counter_changes() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        let before_stages = editor.drafts[0].stages.clone();
        let before_next = editor.next_stage_id;
        let mut preset = ProgramPreset::capture(&editor.drafts[0]);
        preset.stages[0].recipe.speed_mm_min = 0.0;
        assert!(editor.apply_preset(preset).is_err());
        assert_eq!(editor.drafts[0].stages, before_stages);
        assert_eq!(editor.next_stage_id, before_next);
    }

    #[test]
    fn invalid_stored_preset_remains_available_for_management_after_rejection() {
        let original = vec![Layer::default_line()];
        let editor = editor(&original);
        let mut preset = ProgramPreset::capture(&editor.drafts[0]);
        preset.global_passes = 0;
        let mut preferences = Preferences::default();
        preferences
            .save_preset(PRESET_NAMESPACE, "Invalid", &preset)
            .unwrap();
        assert!(load_program_preset(&preferences, PRESET_NAMESPACE, "Invalid").is_err());
        assert_eq!(
            preferences.preset_names(PRESET_NAMESPACE).unwrap(),
            ["Invalid"]
        );
    }

    #[test]
    fn stage_id_exhaustion_rejects_the_whole_preset_atomically() {
        let original = vec![Layer::default_line()];
        let mut editor =
            LayerEditor::new(7, &original, None, &Preferences::default(), StageId::MAX).unwrap();
        let before_stages = editor.drafts[0].stages.clone();
        let mut preset = ProgramPreset::capture(&editor.drafts[0]);
        preset.stages.push(StageTemplate {
            name: "Second".into(),
            enabled: true,
            recipe: StageRecipe::line(500.0, 30.0),
        });
        assert_eq!(
            editor.apply_preset(preset).unwrap_err(),
            "Stage identifier overflow"
        );
        assert_eq!(editor.drafts[0].stages, before_stages);
        assert_eq!(editor.next_stage_id, StageId::MAX);
    }

    #[test]
    fn cancelled_preset_mutation_stays_in_the_modal_preferences_draft() {
        let original = vec![Layer::default_line()];
        let source_preferences = Preferences::default();
        let path = std::env::temp_dir().join(format!(
            "sparkline-layer-preset-cancel-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        crate::preferences::save_preferences_atomic(&path, &source_preferences).unwrap();
        let disk_before = std::fs::read(&path).unwrap();
        let mut editor = LayerEditor::new(7, &original, None, &source_preferences, 100).unwrap();
        let preset = ProgramPreset::capture(&editor.drafts[0]);
        editor
            .preferences
            .save_preset(PRESET_NAMESPACE, "Draft only", &preset)
            .unwrap();
        assert_eq!(
            editor.preferences.preset_names(PRESET_NAMESPACE).unwrap(),
            ["Draft only"]
        );
        assert!(source_preferences
            .preset_names(PRESET_NAMESPACE)
            .unwrap()
            .is_empty());
        assert_eq!(editor.original_preferences, source_preferences);
        assert_eq!(original[0], Layer::default_line());
        drop(editor);
        assert_eq!(std::fs::read(&path).unwrap(), disk_before);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_all_disabled_draft_is_rejected_without_partial_materialization() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        editor.drafts[0].stages[0].enabled = false;
        assert!(editor.materialize().is_err());
        assert!(original[0].program.stages()[0].enabled);
    }

    #[test]
    fn stage_drop_moves_first_after_last_and_last_before_first() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        editor.add_stage(false);
        editor.add_stage(false);
        let draft = &mut editor.drafts[0];
        let layer_id = draft.layer.id;
        assert!(reorder_stage_drop(
            draft,
            StageDrop {
                payload: StageDragPayload {
                    layer_id,
                    stage_id: 1,
                },
                target_id: 101,
                after: true,
            },
        ));
        assert_eq!(
            draft
                .stages
                .iter()
                .map(|stage| stage.id)
                .collect::<Vec<_>>(),
            [100, 101, 1]
        );
        assert_eq!(draft.selected_stage, 2);

        assert!(reorder_stage_drop(
            draft,
            StageDrop {
                payload: StageDragPayload {
                    layer_id,
                    stage_id: 1,
                },
                target_id: 100,
                after: false,
            },
        ));
        assert_eq!(
            draft
                .stages
                .iter()
                .map(|stage| stage.id)
                .collect::<Vec<_>>(),
            [1, 100, 101]
        );
        assert_eq!(draft.selected_stage, 0);
    }

    #[test]
    fn stage_drop_rejects_noop_and_cross_layer_payload() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        editor.add_stage(false);
        let draft = &mut editor.drafts[0];
        let before = draft.stages.clone();
        let layer_id = draft.layer.id;
        assert!(!reorder_stage_drop(
            draft,
            StageDrop {
                payload: StageDragPayload {
                    layer_id,
                    stage_id: 1,
                },
                target_id: 1,
                after: true,
            },
        ));
        assert!(!reorder_stage_drop(
            draft,
            StageDrop {
                payload: StageDragPayload {
                    layer_id: layer_id + 1,
                    stage_id: 1,
                },
                target_id: 100,
                after: true,
            },
        ));
        assert_eq!(draft.stages, before);
    }

    #[test]
    fn eleven_stage_tabs_wrap_inside_a_compact_width() {
        let original = vec![Layer::default_line()];
        let mut editor = editor(&original);
        for _ in 1..MAX_PROCESSING_STAGES {
            editor.add_stage(false);
        }
        let stages = editor.drafts[0].stages.clone();
        let layer_id = editor.drafts[0].layer.id;
        let ctx = egui::Context::default();
        let mut bounds = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(320.0, 240.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    bounds = stage_tabs(ui, layer_id, &stages, 0).bounds;
                });
            },
        );
        let bounds = bounds.expect("tabs rendered");
        assert!(
            bounds.right() <= 320.0,
            "stage tabs overflowed compact width: {bounds:?}"
        );
        assert!(
            bounds.height() > 30.0,
            "eleven tabs should wrap: {bounds:?}"
        );
    }
}
