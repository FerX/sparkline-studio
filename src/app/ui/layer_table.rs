//! Presentation and native control metadata for Preparation layer rows.

use crate::app::{
    form_controls, layers,
    localization::{locale, text, text_for, text_with},
    BLUE,
};
use crate::document::{Layer, LayerId, LayerMode, StageRecipe};
use eframe::egui::{self, Align, Color32, Context, Layout, Response, Sense, Ui, Vec2};

pub(super) struct Row {
    pub id: LayerId,
    pub findings: Option<usize>,
    identity: String,
    color: [u8; 3],
    badge: String,
    mode: String,
    editable_mode: Option<LayerMode>,
    speed: String,
    power: String,
    enabled: bool,
    shown: bool,
    air: bool,
    processing_layer: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Columns {
    pub badge: f32,
    pub mode: f32,
    pub speed: f32,
    pub power: f32,
    pub checkbox: f32,
    pub air: bool,
    pub available: bool,
    pub whole_job_air: bool,
}

pub(super) struct RowControls {
    pub interaction: Response,
    pub edit: bool,
    pub inspect: bool,
    pub mode: Option<LayerMode>,
    pub output: Option<bool>,
    pub air: Option<bool>,
    pub visibility: Option<bool>,
}

impl Row {
    pub(super) fn new(ctx: &Context, layer: &Layer, recipe: &StageRecipe) -> Self {
        let processing_layer = !layer
            .palette_key
            .is_some_and(crate::palette::PaletteKey::is_tool);
        let count = layer.program.stages().len();
        let editable_mode = (processing_layer && count == 1).then_some(layer.mode);
        let mode = if !processing_layer {
            text(ctx, "layer_reference")
        } else if let Some(mode) = editable_mode {
            processing_mode_label(ctx, mode)
        } else {
            text_with(ctx, "layer_stage_count", &[("count", count.to_string())])
        };
        let (speed, power) = if processing_layer {
            (
                format!("{:.0}", recipe.speed_mm_min),
                format!("{}%", super::format_power(recipe.power_percent, 0..=2)),
            )
        } else {
            ("—".to_owned(), "—".to_owned())
        };
        let badge = layer.palette_label();
        let identity = if layer.palette_key.is_none() {
            format!("{} {badge} · {}", text(ctx, "layer"), layer.name)
        } else {
            layers::identity_description(ctx, layer)
        };
        Self {
            id: layer.id,
            findings: None,
            identity,
            color: layer.color,
            badge,
            mode,
            editable_mode,
            speed,
            power,
            enabled: layer.enabled,
            shown: layer.view_enabled,
            air: layer.air_assist,
            processing_layer,
        }
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        columns: Columns,
        active: bool,
    ) -> egui::InnerResponse<RowControls> {
        ui.push_id(("preparation-layer", self.id), |ui| {
            egui::Frame::new()
                .fill(if active { BLUE } else { Color32::TRANSPARENT })
                .show(ui, |ui| {
                    if active {
                        ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                    }
                    ui.horizontal(|ui| self.controls(ui, columns, active)).inner
                })
        })
        .inner
    }

    fn controls(&self, ui: &mut Ui, columns: Columns, active: bool) -> RowControls {
        ui.spacing_mut().button_padding = Vec2::new(4., 3.);
        let inspect = if let Some(count) = self.findings {
            let size = Vec2::new(23., 22.);
            if count == 0 {
                ui.allocate_exact_size(size, Sense::hover());
                false
            } else {
                let title = format!("{} · {count}", text(ui.ctx(), "verify.details"));
                let label = if count > 99 {
                    "99+".to_string()
                } else {
                    count.to_string()
                };
                let response = ui
                    .add_sized(
                        size,
                        egui::Button::new(
                            egui::RichText::new(label).strong().color(Color32::BLACK),
                        )
                        .fill(Color32::from_rgb(255, 191, 80)),
                    )
                    .on_hover_text(&title);
                response
                    .ctx
                    .accesskit_node_builder(response.id, |node| node.set_label(title));
                response.clicked()
            }
        } else {
            false
        };
        let badge = layers::palette_badge(
            ui,
            &self.badge,
            self.color,
            Vec2::new(columns.badge, 22.),
            false,
        )
        .on_hover_text(&self.identity);
        // AccessKit writes hold the context lock. Resolve the locale first.
        let language = locale(ui.ctx());
        badge.ctx.accesskit_node_builder(badge.id, |node| {
            let name = if active {
                format!(
                    "{} · {}",
                    self.identity,
                    text_for(language, "layer_active_accessibility")
                )
            } else {
                self.identity.clone()
            };
            node.set_label(name);
        });
        let (mode, edited_mode, edit) = self.mode_control(ui, columns.mode);
        let speed = self.readout(ui, columns.speed, "speed", &self.speed, " mm/min");
        let power = self.readout(ui, columns.power, "power", &self.power, "");
        let mut enabled = self.enabled;
        let output = self.checkbox(
            ui,
            columns.checkbox,
            &mut enabled,
            self.processing_layer,
            "layer_output",
        );
        let mut air = self.air || (columns.whole_job_air && self.processing_layer);
        let change_air = if columns.air {
            self.checkbox(
                ui,
                columns.checkbox,
                &mut air,
                self.processing_layer && !columns.whole_job_air && (columns.available || self.air),
                if columns.whole_job_air {
                    "auto.whole_hint"
                } else {
                    "daily.air_assist"
                },
            )
            .changed()
            .then_some(air)
        } else {
            None
        };
        let mut shown = self.shown;
        let visibility = self.checkbox(ui, columns.checkbox, &mut shown, true, "layer_show");
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::new(("layer-visibility-test-rect", self.id)),
                (visibility.rect, ui.clip_rect()),
            )
        });
        RowControls {
            inspect,
            interaction: badge.union(mode).union(speed).union(power),
            edit,
            air: change_air,
            mode: edited_mode,
            output: output.changed().then_some(enabled),
            visibility: visibility.changed().then_some(shown),
        }
    }

    fn mode_control(&self, ui: &mut Ui, width: f32) -> (Response, Option<LayerMode>, bool) {
        if let Some(original) = self.editable_mode {
            let mut selected = original;
            let response = ui
                .allocate_ui_with_layout(
                    Vec2::new(width, 22.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_max_width(width);
                        ui.visuals_mut().override_text_color = None;
                        let combo = egui::ComboBox::from_id_salt(("layer-row-mode", self.id))
                            .width(width)
                            .truncate()
                            .selected_text(&self.mode)
                            .show_ui(ui, |ui| {
                                let mut chosen = false;
                                for (value, key) in [
                                    (LayerMode::Line, "mode_line"),
                                    (LayerMode::Fill, "mode_fill"),
                                    (LayerMode::Image, "mode_image"),
                                ] {
                                    if ui
                                        .selectable_value(&mut selected, value, text(ui.ctx(), key))
                                        .clicked()
                                    {
                                        chosen = true;
                                    }
                                }
                                chosen
                            });
                        let name = format!("{} · {}", text(ui.ctx(), "mode"), self.identity);
                        form_controls::finish_named_combo_choice(combo, &name, &self.mode)
                    },
                )
                .inner;
            return (response, (selected != original).then_some(selected), false);
        }
        let response = ui.add_sized(
            [width, 22.],
            egui::Label::new(&self.mode)
                .truncate()
                .sense(Sense::click()),
        );
        if self.processing_layer {
            let language = locale(ui.ctx());
            response.ctx.accesskit_node_builder(response.id, |node| {
                node.set_role(egui::accesskit::Role::Button);
                node.clear_value();
                node.set_label(format!(
                    "{} · {} · {}",
                    text_for(language, "edit_layers"),
                    self.identity,
                    self.mode
                ));
            });
        }
        let edit = self.processing_layer && response.clicked();
        (response, None, edit)
    }

    fn readout(&self, ui: &mut Ui, width: f32, key: &str, value: &str, unit: &str) -> Response {
        let response = ui.add_sized(
            [width, 22.],
            egui::Label::new(value).truncate().sense(Sense::click()),
        );
        let language = locale(ui.ctx());
        response.ctx.accesskit_node_builder(response.id, |node| {
            let unit = if self.processing_layer { unit } else { "" };
            node.set_value(format!(
                "{} · {value}{unit} · {}",
                text_for(language, key),
                self.identity
            ));
        });
        response
    }

    fn checkbox(
        &self,
        ui: &mut Ui,
        width: f32,
        checked: &mut bool,
        available: bool,
        key: &str,
    ) -> Response {
        let label = text(ui.ctx(), key);
        let response = ui
            .allocate_ui_with_layout(
                Vec2::new(width, 22.),
                Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| ui.add_enabled(available, egui::Checkbox::without_text(checked)),
            )
            .inner
            .on_hover_text(&label)
            .on_disabled_hover_text(&label);
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.set_label(format!("{label} · {}", self.identity));
        });
        response
    }
}

pub(in crate::app) fn processing_mode_label(ctx: &Context, mode: LayerMode) -> String {
    text(
        ctx,
        match mode {
            LayerMode::Line => "mode_line",
            LayerMode::Fill => "mode_fill",
            LayerMode::Image => "mode_image",
            LayerMode::FillLine => "layer_editor.fill_line_legacy",
        },
    )
}
