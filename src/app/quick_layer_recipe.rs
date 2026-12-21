//! Quick editing of the active layer's first processing stage.
use super::localization::{text, text_with};
use super::numeric_stepper::DragValue;
use super::*;
use crate::document::{JobId, Layer, LayerId, LayerMode, StageId, StageRecipe};
use crate::palette::PaletteKey;

fn recipe_field(ui: &mut egui::Ui, key: &str, field: DragValue<'_>, width: f32) -> egui::Response {
    let name = text(ui.ctx(), key);
    let caption = ui.label(&name);
    super::form_controls::numeric_field(ui, field.labelled_by(caption.id, name), width)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    project_epoch: u64,
    revision: u64,
    job: JobId,
    layer: LayerId,
    stage: StageId,
}

pub(super) struct Draft {
    binding: Binding,
    widget: egui::Id,
    recipe: StageRecipe,
}

#[derive(Clone, Copy)]
enum Input {
    Speed(f64),
    Power(f64),
    Passes(u32),
    ImageInterval(f64),
}

impl Input {
    fn apply(self, recipe: &mut StageRecipe) -> Result<(), String> {
        match self {
            Self::Speed(value) => recipe.speed_mm_min = value,
            Self::Power(value) => recipe.power_percent = value,
            Self::Passes(value) => recipe.passes = value,
            Self::ImageInterval(value) if recipe.mode == LayerMode::Image => {
                recipe.sample_interval_mm = value;
            }
            Self::ImageInterval(_) => return Err("Sample interval requires an Image stage".into()),
        }
        recipe.validate()
    }
}

impl Studio {
    fn quick_recipe_binding(&self) -> Option<Binding> {
        let job = self.doc.active_job;
        let layer = self.doc.layer(self.doc.active_layer_id())?;
        if layer.job_id != job || layer.palette_key.is_some_and(PaletteKey::is_tool) {
            return None;
        }
        Some(Binding {
            project_epoch: self.project_epoch,
            revision: self.revision,
            job,
            layer: layer.id,
            stage: layer.program.stages().first()?.id,
        })
    }

    pub(super) fn displayed_layer_recipe<'a>(&'a self, layer: &'a Layer) -> &'a StageRecipe {
        let current = self.quick_recipe_edit.as_ref().filter(|draft| {
            draft.binding.layer == layer.id && Some(draft.binding) == self.quick_recipe_binding()
        });
        current.map_or_else(|| layer.primary_stage(), |draft| &draft.recipe)
    }

    fn stage_quick_recipe(&mut self, widget: egui::Id, input: Input) -> bool {
        let Some(binding) = self.quick_recipe_binding() else {
            return false;
        };
        if self
            .quick_recipe_edit
            .as_ref()
            .is_some_and(|draft| draft.widget == widget && draft.binding != binding)
        {
            return false;
        }
        let layer = self.doc.layer(binding.layer).expect("bound layer exists");
        let mut recipe = layer.primary_stage().clone();
        if let Err(error) = input.apply(&mut recipe) {
            self.fail_notice("command.notice.failed", error);
            return false;
        }
        if self.numeric_edit.is_some()
            || self
                .quick_recipe_edit
                .as_ref()
                .is_some_and(|draft| draft.widget != widget)
        {
            self.finish_edit();
            return self.stage_quick_recipe(widget, input);
        }
        if self.displayed_layer_recipe(layer) == &recipe {
            return false;
        }
        if self.quick_recipe_edit.is_none() {
            self.end_live_shape();
            self.cancel_preview_preparation();
        }
        self.quick_recipe_edit = Some(Draft {
            binding,
            widget,
            recipe,
        });
        true
    }

    pub(super) fn finish_quick_recipe(&mut self) {
        let Some(draft) = self.quick_recipe_edit.take() else {
            return;
        };
        if self.quick_recipe_binding() != Some(draft.binding) {
            return;
        }
        let layer = self
            .doc
            .layer(draft.binding.layer)
            .expect("bound layer exists");
        let mut stage = layer.program.stages()[0].clone();
        if stage.recipe == draft.recipe {
            return;
        }
        stage.recipe = draft.recipe;
        match layer.program.replace_stage(draft.binding.stage, stage) {
            Ok(program) => {
                let before = self.doc.clone();
                let result = self.doc.replace_layer_program(draft.binding.layer, program);
                self.finish_document_action(before, result);
            }
            Err(error) => self.fail_notice("command.notice.failed", error),
        }
    }

    pub(super) fn retain_quick_recipe_after_link_refresh(
        &mut self,
        previous: &Document,
        previous_revision: u64,
    ) {
        if let Some(draft) = self.quick_recipe_edit.as_mut() {
            let id = draft.binding.layer;
            if draft.binding.revision == previous_revision
                && previous.layer(id).is_some()
                && previous.layer(id) == self.doc.layer(id)
            {
                draft.binding.revision = self.revision;
            }
        }
    }

    pub(super) fn discard_unavailable_quick_recipe(&mut self, ctx: &egui::Context) {
        if self.quick_recipe_edit.as_ref().is_some_and(|draft| {
            !ctx.input(|input| input.focused) || Some(draft.binding) != self.quick_recipe_binding()
        }) {
            self.cancel_quick_recipe(ctx);
        }
    }

    pub(super) fn cancel_quick_recipe(&mut self, ctx: &egui::Context) -> bool {
        let Some(draft) = self.quick_recipe_edit.take() else {
            return false;
        };
        super::numeric_stepper::cancel_value_edit(ctx, draft.widget);
        true
    }

    fn handle_quick_recipe_input(&mut self, response: egui::Response, input: Input) {
        if response.changed() && response.enabled() && self.stage_quick_recipe(response.id, input) {
            response.ctx.request_repaint();
        }
        if (response.drag_stopped() || response.lost_focus())
            && self
                .quick_recipe_edit
                .as_ref()
                .is_some_and(|draft| draft.widget == response.id)
        {
            self.finish_quick_recipe();
        }
    }

    pub(super) fn quick_recipe_fields(&mut self, ui: &mut egui::Ui) {
        let Some(layer) = self.doc.layer(self.doc.active_layer_id()) else {
            return;
        };
        let ctx = ui.ctx().clone();
        if layer.palette_key.is_some_and(PaletteKey::is_tool) {
            ui.label(text(&ctx, "reference_layer_help"));
            return;
        }
        let stages = layer.program.stages();
        if stages.len() > 1 {
            ui.small(text_with(
                &ctx,
                "layer_stage_summary",
                &[
                    ("name", stages[0].name.clone()),
                    ("count", stages.len().to_string()),
                ],
            ));
        }
        let mut recipe = self.displayed_layer_recipe(layer).clone();
        let decimals = super::ui::decimal_places(&ctx);
        let controls = egui::Grid::new("layer-settings")
            .num_columns(4)
            .spacing([4., 5.])
            .show(ui, |ui| {
                use super::form_controls::{numeric_field, numeric_surface};
                numeric_surface(ui);
                ui.spacing_mut().button_padding = Vec2::new(4., 4.);
                ui.spacing_mut().interact_size.x = 68.;
                let speed = recipe_field(
                    ui,
                    "speed",
                    DragValue::new(&mut recipe.speed_mm_min)
                        .range(0.001..=StageRecipe::MAX_SPEED_MM_MIN)
                        .clamp_existing_to_range(false)
                        .preserve_unedited_value()
                        .max_decimals(decimals)
                        .suffix(" mm/min"),
                    120.,
                );
                let power = recipe_field(
                    ui,
                    "power",
                    DragValue::new(&mut recipe.power_percent)
                        .range(0. ..=100.)
                        .clamp_existing_to_range(false)
                        .preserve_unedited_value()
                        .max_decimals(decimals)
                        .custom_formatter(super::ui::format_power)
                        .suffix(" %"),
                    92.,
                );
                ui.end_row();
                let passes = recipe_field(
                    ui,
                    "passes",
                    DragValue::new(&mut recipe.passes)
                        .range(StageRecipe::PASS_RANGE)
                        .clamp_existing_to_range(false)
                        .preserve_unedited_value(),
                    92.,
                );
                let interval_name = text(&ctx, "sample_interval");
                let caption = ui.label(&interval_name);
                let interval = ui
                    .add_enabled_ui(recipe.mode == LayerMode::Image, |ui| {
                        numeric_field(
                            ui,
                            DragValue::new(&mut recipe.sample_interval_mm)
                                .range(StageRecipe::IMAGE_INTERVAL_RANGE_MM)
                                .clamp_existing_to_range(false)
                                .preserve_unedited_value()
                                .fixed_decimals(decimals)
                                .suffix(" mm")
                                .labelled_by(caption.id, interval_name),
                            92.,
                        )
                    })
                    .inner
                    .on_disabled_hover_text(text(&ctx, "image_interval_help"));
                ui.end_row();
                [
                    (speed, Input::Speed(recipe.speed_mm_min)),
                    (power, Input::Power(recipe.power_percent)),
                    (passes, Input::Passes(recipe.passes)),
                    (interval, Input::ImageInterval(recipe.sample_interval_mm)),
                ]
            });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("layer-recipe-test-rect"),
                (controls.response.rect, ui.clip_rect()),
            );
            data.insert_temp(
                egui::Id::new("quick-recipe-speed-test-rect"),
                (controls.inner[0].0.rect, controls.inner[0].0.id),
            );
        });
        for (response, input) in controls.inner {
            self.handle_quick_recipe_input(response, input);
        }
    }
}

#[cfg(test)]
mod tests;
