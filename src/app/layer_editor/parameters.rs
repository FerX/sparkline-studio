//! Every field of an individual processing stage, on one page.

mod pattern;
use super::{
    layout::{self, FieldAxis},
    tr,
    validation::{reveal_field, FocusRequest},
};
use crate::app::{form_controls, image_tone_controls, numeric_stepper::DragValue, ui};
use crate::cut_settings::{BridgeMode, CutSettings, MAX_BRIDGES};
use crate::document::{LayerMode, StageRecipe};
use crate::fill::{FillMethod, FillOrder, FillRule};
use eframe::egui::{self, Align, Layout, Vec2};
use std::ops::RangeInclusive;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TileAction {
    None,
    File,
    Library,
    Preview,
}

pub(super) fn show(
    ui: &mut egui::Ui,
    recipe: &mut StageRecipe,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) -> TileAction {
    form_controls::outline_editable_controls(ui);
    ui.spacing_mut().item_spacing.x = layout::FIELD_GAP;
    // Fields every mode has on the left, the mode's own fields on the right.
    // The right column starts where the second control of the rows above starts.
    let column = axis.pair_width();
    if ui.available_width() >= 2. * column + layout::FIELD_GAP {
        ui.horizontal_top(|ui| {
            let side = Layout::top_down(Align::Min);
            ui.allocate_ui_with_layout(Vec2::new(column, 0.), side, |ui| {
                ui.set_width(column);
                common_controls(ui, recipe, reveal, axis);
            });
            ui.allocate_ui_with_layout(Vec2::new(column, 0.), side, |ui| {
                ui.set_width(column);
                mode_controls(ui, recipe, reveal, axis);
            });
        });
    } else {
        common_controls(ui, recipe, reveal, axis);
        ui.add_space(6.);
        mode_controls(ui, recipe, reveal, axis);
    }
    if recipe.mode == LayerMode::Image {
        image_tone(ui, recipe);
    } else if matches!(recipe.mode, LayerMode::Fill | LayerMode::FillLine)
        && recipe.fill.method == FillMethod::Pattern
    {
        return pattern::picker(ui, &recipe.fill.pattern, axis, false);
    }
    TileAction::None
}

fn mode_controls(
    ui: &mut egui::Ui,
    recipe: &mut StageRecipe,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    // Selectors here sit beside the common fields, so they share their height.
    ui.spacing_mut().interact_size.y = form_controls::FIELD_HEIGHT;
    ui.spacing_mut().button_padding.y = 3.;
    match recipe.mode {
        LayerMode::Line => line_controls(ui, &mut recipe.cut, reveal, axis),
        LayerMode::Fill | LayerMode::FillLine => fill_controls(ui, recipe, reveal, axis),
        LayerMode::Image => image_controls(ui, recipe, reveal, axis),
    }
}

fn common_controls(
    ui: &mut egui::Ui,
    recipe: &mut StageRecipe,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    let mode_field = match recipe.mode {
        LayerMode::Line => "layer_editor.kerf",
        LayerMode::Image => "layer_editor.interval",
        LayerMode::Fill | LayerMode::FillLine if recipe.fill.method == FillMethod::Pattern => {
            "motif.size"
        }
        LayerMode::Fill | LayerMode::FillLine => "layer_editor.spacing",
    };
    let labels = [
        "layer_editor.mode",
        "layer_editor.speed",
        "layer_editor.power",
        "layer_editor.passes",
        mode_field,
    ];
    let (pairs, shared) = layout::field_pairs(ui, &labels, 3, axis);
    let mut requested_mode = recipe.mode;
    // With shared columns this grid, Perforation beneath it and the rows above
    // line up. A narrow dialog keeps only the first caption column fixed.
    let first_column = |index: usize| (shared || index.is_multiple_of(pairs)).then_some(axis);
    axis.grid(ui, ("stage-common-fields", mode_field), pairs)
        .show(ui, |ui| {
            let mut pair_index = 0;
            let mut next_pair = |ui: &mut egui::Ui| {
                pair_index += 1;
                if pair_index % pairs == 0 {
                    ui.end_row();
                }
            };

            let label = axis.caption(ui, tr(ui.ctx(), labels[0]));
            let selected_mode = mode_label(ui, &requested_mode);
            let mode = ui
                .scope(|ui| {
                    ui.spacing_mut().interact_size.y = form_controls::FIELD_HEIGHT;
                    ui.spacing_mut().button_padding.y = 3.;
                    egui::ComboBox::from_id_salt("stage-mode")
                        .width(axis.field())
                        .truncate()
                        .selected_text(selected_mode.as_str())
                        .show_ui(ui, |ui| {
                            for (mode, key) in [
                                (LayerMode::Line, "layer_editor.line"),
                                (LayerMode::Fill, "layer_editor.fill"),
                                (LayerMode::Image, "layer_editor.image"),
                            ] {
                                ui.selectable_value(&mut requested_mode, mode, tr(ui.ctx(), key));
                            }
                        })
                        .response
                })
                .inner;
            let mode = form_controls::describe_combo(mode, label.id, &selected_mode);
            reveal_field(reveal, labels[0], &mode);
            #[cfg(test)]
            remember_field(labels[0], &mode);
            next_pair(ui);
            let speed = numeric(
                ui,
                labels[1],
                &mut recipe.speed_mm_min,
                0.001..=StageRecipe::MAX_SPEED_MM_MIN,
                " mm/min",
                first_column(1),
            );
            reveal_field(reveal, labels[1], &speed);
            next_pair(ui);
            let power = numeric(
                ui,
                labels[2],
                &mut recipe.power_percent,
                0.0..=100.0,
                " %",
                first_column(2),
            );
            reveal_field(reveal, labels[2], &power);
            next_pair(ui);
            let label = field_label(ui, labels[3], first_column(3));
            let passes = form_controls::numeric_field(
                ui,
                DragValue::new(&mut recipe.passes)
                    .range(StageRecipe::PASS_RANGE)
                    .clamp_existing_to_range(false)
                    .preserve_unedited_value(),
                axis.field(),
            )
            .labelled_by(label.id);
            reveal_field(reveal, labels[3], &passes);
            #[cfg(test)]
            remember_field(labels[3], &passes);
            next_pair(ui);
            let field = match recipe.mode {
                LayerMode::Line => numeric(
                    ui,
                    mode_field,
                    &mut recipe.cut.kerf_offset_mm,
                    -10_000.0..=10_000.0,
                    " mm",
                    first_column(4),
                ),
                LayerMode::Image => numeric(
                    ui,
                    mode_field,
                    &mut recipe.sample_interval_mm,
                    StageRecipe::IMAGE_INTERVAL_RANGE_MM,
                    " mm",
                    first_column(4),
                ),
                LayerMode::Fill | LayerMode::FillLine
                    if recipe.fill.method == FillMethod::Pattern =>
                {
                    numeric(
                        ui,
                        mode_field,
                        &mut recipe.fill.pattern.size_mm,
                        0.1..=10_000.0,
                        " mm",
                        first_column(4),
                    )
                }
                LayerMode::Fill | LayerMode::FillLine => numeric(
                    ui,
                    mode_field,
                    &mut recipe.fill.spacing_mm,
                    0.001..=10_000.0,
                    " mm",
                    first_column(4),
                ),
            };
            reveal_field(reveal, mode_field, &field);
            ui.end_row();
        });
    if requested_mode != recipe.mode && recipe.set_mode(requested_mode).is_ok() {
        ui.ctx().request_repaint();
    }
}

fn mode_label(ui: &egui::Ui, mode: &LayerMode) -> String {
    match mode {
        LayerMode::Line => tr(ui.ctx(), "layer_editor.line"),
        LayerMode::Image => tr(ui.ctx(), "layer_editor.image"),
        LayerMode::Fill => tr(ui.ctx(), "layer_editor.fill"),
        LayerMode::FillLine => tr(ui.ctx(), "layer_editor.fill_line_legacy"),
    }
}

fn line_controls(
    ui: &mut egui::Ui,
    cut: &mut CutSettings,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    numeric_grid(
        ui,
        "line-extensions",
        [
            (
                "layer_editor.lead_in",
                &mut cut.lead_in_mm,
                0.0..=10_000.,
                " mm",
            ),
            (
                "layer_editor.lead_out",
                &mut cut.lead_out_mm,
                0.0..=10_000.,
                " mm",
            ),
            (
                "layer_editor.overcut",
                &mut cut.overcut_mm,
                0.0..=10_000.,
                " mm",
            ),
        ],
        reveal,
        axis,
    );
    let field = ui.checkbox(
        &mut cut.perforation.enabled,
        tr(ui.ctx(), "layer_editor.perforation"),
    );
    reveal_field(reveal, "layer_editor.perforation", &field);
    ui.add_enabled_ui(cut.perforation.enabled, |ui| {
        numeric_grid(
            ui,
            "perforation-fields",
            [
                (
                    "layer_editor.cut",
                    &mut cut.perforation.cut_mm,
                    0.001..=1_000_000.,
                    " mm",
                ),
                (
                    "layer_editor.skip",
                    &mut cut.perforation.skip_mm,
                    0.001..=1_000_000.,
                    " mm",
                ),
            ],
            reveal,
            axis,
        );
    });
    // Bridges come last: their extra fields then grow the column downward
    // without moving anything else.
    ui.horizontal(|ui| {
        let label = axis.caption(ui, tr(ui.ctx(), "layer_editor.bridges"));
        let field = egui::ComboBox::from_id_salt("bridge-mode")
            .width(axis.field())
            .truncate()
            .selected_text(match cut.bridges.mode {
                BridgeMode::Disabled => tr(ui.ctx(), "layer_editor.disabled"),
                BridgeMode::Automatic { .. } => tr(ui.ctx(), "layer_editor.automatic"),
                BridgeMode::Manual => tr(ui.ctx(), "layer_editor.manual"),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut cut.bridges.mode,
                    BridgeMode::Disabled,
                    tr(ui.ctx(), "layer_editor.disabled"),
                );
                let automatic = matches!(cut.bridges.mode, BridgeMode::Automatic { .. });
                if ui
                    .selectable_label(automatic, tr(ui.ctx(), "layer_editor.automatic"))
                    .clicked()
                    && !automatic
                {
                    cut.bridges.mode = BridgeMode::Automatic {
                        count: 2,
                        skip_inner: false,
                    };
                }
                ui.selectable_value(
                    &mut cut.bridges.mode,
                    BridgeMode::Manual,
                    tr(ui.ctx(), "layer_editor.manual"),
                );
            })
            .response
            .labelled_by(label.id);
        reveal_field(reveal, "layer_editor.bridges", &field);
    });
    if let BridgeMode::Automatic { count, skip_inner } = &mut cut.bridges.mode {
        ui.horizontal_wrapped(|ui| {
            ui.horizontal(|ui| {
                let label = axis.caption(ui, tr(ui.ctx(), "layer_editor.count"));
                let field = form_controls::numeric_field(
                    ui,
                    DragValue::new(count)
                        .range(0..=MAX_BRIDGES)
                        .clamp_existing_to_range(false)
                        .preserve_unedited_value(),
                    axis.field(),
                )
                .labelled_by(label.id);
                reveal_field(reveal, "layer_editor.count", &field);
            });
            ui.checkbox(skip_inner, tr(ui.ctx(), "layer_editor.skip_inner"));
        });
    }
    if !matches!(cut.bridges.mode, BridgeMode::Disabled) {
        numeric_grid(
            ui,
            "line-bridge-fields",
            [
                (
                    "layer_editor.width",
                    &mut cut.bridges.width_mm,
                    0.001..=10_000.,
                    " mm",
                ),
                (
                    "layer_editor.bridge_power",
                    &mut cut.bridges.power_percent,
                    0.0..=100.,
                    " %",
                ),
            ],
            reveal,
            axis,
        );
        if matches!(cut.bridges.mode, BridgeMode::Manual) {
            ui.small(tr(ui.ctx(), "layer_editor.manual_bridge_help"));
        }
    }
}

fn image_controls(
    ui: &mut egui::Ui,
    recipe: &mut StageRecipe,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    let mut explicit = recipe.image_tone.is_some();
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = form_controls::FIELD_HEIGHT;
        ui.horizontal_wrapped(|ui| {
            ui.horizontal(|ui| {
                let field = numeric(
                    ui,
                    "layer_editor.overscan",
                    &mut recipe.fill.overscan_mm,
                    0.0..=10_000.,
                    " mm",
                    Some(axis),
                );
                reveal_field(reveal, "layer_editor.overscan", &field);
            });
            let _bidirectional = ui.checkbox(
                &mut recipe.fill.bidirectional,
                tr(ui.ctx(), "layer_editor.bidirectional_rows"),
            );
            #[cfg(test)]
            remember_field("layer_editor.bidirectional_rows", &_bidirectional);
            let field = ui.checkbox(
                &mut explicit,
                tr(ui.ctx(), "layer_editor.image_tone_override"),
            );
            reveal_field(reveal, "layer_editor.image_tone_override", &field);
            #[cfg(test)]
            remember_field("layer_editor.image_tone_override", &field);
            if field.changed() {
                recipe.image_tone = explicit.then_some(crate::image_tools::ToneSettings::default());
            }
        });
    });
}

/// Tone controls need the full form width, so they follow both columns.
fn image_tone(ui: &mut egui::Ui, recipe: &mut StageRecipe) {
    ui.separator();
    if let Some(tone) = &mut recipe.image_tone {
        let width = ui.available_width().min(720.);
        ui.allocate_ui_with_layout(Vec2::new(width, 0.), Layout::top_down(Align::Min), |ui| {
            ui.small(tr(ui.ctx(), "layer_editor.image_tone_help"));
            image_tone_controls::tone_ui(ui, tone);
        });
    } else {
        ui.small(tr(ui.ctx(), "layer_editor.image_tone_inherit"));
    }
}

pub(super) fn expanded_pattern_controls(ui: &mut egui::Ui, recipe: &mut StageRecipe) -> TileAction {
    form_controls::outline_editable_controls(ui);
    form_controls::compact_fields(ui);
    ui.spacing_mut().item_spacing.x = layout::FIELD_GAP;
    let axis = FieldAxis::measure(ui);
    let pick = pattern::picker(ui, &recipe.fill.pattern, axis, true);
    ui.add_space(6.);
    axis.grid(ui, "expanded-pattern-side", 1).show(ui, |ui| {
        numeric(
            ui,
            "motif.size",
            &mut recipe.fill.pattern.size_mm,
            0.1..=10_000.,
            " mm",
            Some(axis),
        );
        ui.end_row();
    });
    pattern_attributes(ui, recipe, None, axis);
    pick
}

fn pattern_attributes(
    ui: &mut egui::Ui,
    recipe: &mut StageRecipe,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    let tile = &mut recipe.fill.pattern;
    axis.grid(ui, "pattern-attributes", 1).show(ui, |ui| {
        let angle = numeric(
            ui,
            "layer_editor.angle",
            &mut recipe.fill.angle_degrees,
            -360.0..=360.0,
            "°",
            Some(axis),
        );
        reveal_field(reveal, "layer_editor.angle", &angle);
        ui.end_row();
        let mut scale = tile.scale_percent();
        if numeric(
            ui,
            "motif.scale",
            &mut scale,
            1. ..=100_000.,
            " %",
            Some(axis),
        )
        .changed()
        {
            tile.set_scale_percent(scale);
        }
        ui.end_row();
        let gap = numeric(
            ui,
            "motif.gap",
            &mut tile.gap_mm,
            0. ..=10_000.,
            " mm",
            Some(axis),
        );
        reveal_field(reveal, "motif.gap", &gap);
        gap.on_hover_text(tr(ui.ctx(), "motif.gap_hint"));
        ui.end_row();
        let label = axis.caption(ui, tr(ui.ctx(), "motif.pitch"));
        ui.label(format!(
            "{:.*} mm",
            ui::decimal_places(ui.ctx()).max(1),
            tile.pitch_mm()
        ))
        .labelled_by(label.id)
        .on_hover_text(tr(ui.ctx(), "motif.gap_hint"));
        ui.end_row();
    });
}

fn fill_controls(
    ui: &mut egui::Ui,
    recipe: &mut StageRecipe,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    let previous_method = recipe.fill.method;
    let selectors = ["layer_editor.pattern", "layer_editor.fill_order"];
    let (pairs, _) = layout::field_pairs(ui, &selectors, 2, axis);
    axis.grid(ui, "fill-selectors", pairs).show(ui, |ui| {
        let label = axis.caption(ui, tr(ui.ctx(), selectors[0]));
        let field = egui::ComboBox::from_id_salt("fill-method")
            .width(axis.field())
            .truncate()
            .selected_text(match recipe.fill.method {
                FillMethod::Scan => tr(ui.ctx(), "layer_editor.scan"),
                FillMethod::Offset => tr(ui.ctx(), "layer_editor.offset"),
                FillMethod::Pattern => tr(ui.ctx(), "motif.method"),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut recipe.fill.method,
                    FillMethod::Scan,
                    tr(ui.ctx(), "layer_editor.scan"),
                );
                ui.selectable_value(
                    &mut recipe.fill.method,
                    FillMethod::Offset,
                    tr(ui.ctx(), "layer_editor.offset"),
                );
                ui.selectable_value(
                    &mut recipe.fill.method,
                    FillMethod::Pattern,
                    tr(ui.ctx(), "motif.method"),
                );
            })
            .response
            .labelled_by(label.id);
        reveal_field(reveal, selectors[0], &field);
        #[cfg(test)]
        remember_field(selectors[0], &field);
        if pairs == 1 {
            ui.end_row();
        }
        if recipe.fill.method == FillMethod::Scan {
            let label = field_label(ui, selectors[1], (pairs == 1).then_some(axis));
            let selected = tr(
                ui.ctx(),
                match recipe.fill.order {
                    FillOrder::Automatic => "layer_editor.scan_automatic",
                    FillOrder::Together => "layer_editor.together",
                    FillOrder::Individual => "layer_editor.individual",
                },
            );
            let order = egui::ComboBox::from_id_salt("fill-order")
                .width(axis.field())
                .truncate()
                .selected_text(&selected)
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for (order, key) in [
                        (FillOrder::Automatic, "layer_editor.scan_automatic"),
                        (FillOrder::Together, "layer_editor.together"),
                        (FillOrder::Individual, "layer_editor.individual"),
                    ] {
                        chosen |= ui
                            .selectable_value(&mut recipe.fill.order, order, tr(ui.ctx(), key))
                            .clicked();
                    }
                    chosen
                });
            let order = form_controls::finish_combo_choice(order, label.id, &selected)
                .on_hover_text(tr(ui.ctx(), "layer_editor.automatic_help"));
            #[cfg(test)]
            remember_field(selectors[1], &order);
            reveal_field(reveal, selectors[1], &order);
        } else if recipe.fill.method == FillMethod::Offset {
            ui.weak(tr(ui.ctx(), "layer_editor.by_region"));
        }
        ui.end_row();
    });
    if recipe.fill.method != previous_method && recipe.fill.method != FillMethod::Scan {
        recipe.fill.cross_hatch = false;
    }
    if recipe.fill.method == FillMethod::Pattern {
        pattern_attributes(ui, recipe, reveal, axis);
        return;
    }
    let scan = recipe.fill.method == FillMethod::Scan;
    ui.add_enabled_ui(scan, |ui| {
        numeric_grid(
            ui,
            "fill-fields",
            [
                (
                    "layer_editor.angle",
                    &mut recipe.fill.angle_degrees,
                    -360.0..=360.0,
                    "°",
                ),
                (
                    "layer_editor.overscan",
                    &mut recipe.fill.overscan_mm,
                    0.0..=10_000.0,
                    " mm",
                ),
            ],
            reveal,
            axis,
        );
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut recipe.fill.bidirectional,
                tr(ui.ctx(), "layer_editor.bidirectional"),
            );
            ui.checkbox(
                &mut recipe.fill.cross_hatch,
                tr(ui.ctx(), "layer_editor.cross_hatch"),
            );
            egui::ComboBox::from_id_salt("fill-rule")
                .selected_text(match recipe.fill.rule {
                    FillRule::EvenOdd => tr(ui.ctx(), "layer_editor.even_odd"),
                    FillRule::NonZero => tr(ui.ctx(), "layer_editor.non_zero"),
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut recipe.fill.rule,
                        FillRule::EvenOdd,
                        tr(ui.ctx(), "layer_editor.even_odd"),
                    );
                    ui.selectable_value(
                        &mut recipe.fill.rule,
                        FillRule::NonZero,
                        tr(ui.ctx(), "layer_editor.non_zero"),
                    );
                });
        });
    });
}

type NumericField<'a> = (&'static str, &'a mut f64, RangeInclusive<f64>, &'static str);

fn numeric_grid<const N: usize>(
    ui: &mut egui::Ui,
    id: &'static str,
    fields: [NumericField<'_>; N],
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    let labels = fields.each_ref().map(|field| field.0);
    let (pairs, shared) = layout::field_pairs(ui, &labels, N, axis);
    axis.grid(ui, id, pairs).show(ui, |ui| {
        for (index, (label, value, range, suffix)) in fields.into_iter().enumerate() {
            let caption = (shared || index.is_multiple_of(pairs)).then_some(axis);
            let field = numeric(ui, label, value, range, suffix, caption);
            reveal_field(reveal, label, &field);
            if (index + 1) % pairs == 0 || index + 1 == N {
                ui.end_row();
            }
        }
    });
}

fn field_label(ui: &mut egui::Ui, key: &str, axis: Option<FieldAxis>) -> egui::Response {
    let caption = tr(ui.ctx(), key);
    match axis {
        Some(axis) => axis.caption(ui, caption),
        None => ui.label(caption),
    }
}

pub(super) fn numeric(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f64,
    range: RangeInclusive<f64>,
    suffix: &str,
    axis: Option<FieldAxis>,
) -> egui::Response {
    let caption = field_label(ui, label, axis);
    let input = DragValue::new(value)
        .range(range)
        .suffix(suffix)
        .fixed_decimals(ui::decimal_places(ui.ctx()))
        .clamp_existing_to_range(false)
        .preserve_unedited_value();
    let input = if matches!(label, "layer_editor.power" | "layer_editor.bridge_power") {
        input.custom_formatter(ui::format_power)
    } else {
        input
    };
    let field = form_controls::numeric_field(
        ui,
        input,
        axis.map_or(layout::FIELD_MIN_WIDTH, FieldAxis::field),
    )
    .labelled_by(caption.id);
    #[cfg(test)]
    remember_field(label, &field);
    field
}

#[cfg(test)]
fn remember_field(key: &str, response: &egui::Response) {
    response.ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new(("recipe-field-test", key)), response.rect)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation805_editor_never_paints_positive_power_as_zero() {
        let ctx = egui::Context::default();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("sparkline-decimal-places"), 0_usize));
        let mut recipe = StageRecipe::line(1000., 0.4);
        let before = recipe.clone();
        let frame = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let axis = FieldAxis::measure(ui);
                show(ui, &mut recipe, None, axis);
            });
        });
        assert!(frame.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "0.4 %")
        ));
        assert_eq!(recipe, before);
    }

    #[test]
    fn scan_order_is_selectable_and_hidden_for_concentric_fill() {
        use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut recipe = StageRecipe::line(1000., 20.);
        recipe.set_mode(LayerMode::Fill).unwrap();
        let frame = |recipe: &mut StageRecipe, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(900., 720.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let axis = FieldAxis::measure(ui);
                        show(ui, recipe, None, axis);
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let find = |tree: &TreeUpdate, key: &str| {
            let text = tr(&ctx, key);
            tree.nodes
                .iter()
                .find(|(_, node)| {
                    (matches!(node.role(), Role::ComboBox | Role::Label)
                        && node.value() == Some(text.as_ref()))
                        || node.label() == Some(text.as_ref())
                })
                .map(|(id, _)| *id)
        };
        let click = |tree: &TreeUpdate, key: &str| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: find(tree, key).unwrap_or_else(|| panic!("missing {key}")),
                data: None,
            })]
        };
        frame(&mut recipe, vec![]);
        let start = frame(&mut recipe, vec![]);
        frame(&mut recipe, click(&start, "layer_editor.scan_automatic"));
        let popup = frame(&mut recipe, vec![]);
        assert!(find(&popup, "layer_editor.together").is_some());
        frame(&mut recipe, click(&popup, "layer_editor.individual"));
        let closed = frame(&mut recipe, vec![]);
        assert!(find(&closed, "layer_editor.together").is_none());
        assert_eq!(recipe.fill.order, FillOrder::Individual);
        recipe.fill.method = FillMethod::Offset;
        let offset = frame(&mut recipe, vec![]);
        assert!(find(&offset, "layer_editor.individual").is_none());
        assert!(find(&offset, "layer_editor.fill_order").is_none());
        assert!(find(&offset, "layer_editor.by_region").is_some());
        recipe.fill.method = FillMethod::Scan;
        let restored = frame(&mut recipe, vec![]);
        assert!(find(&restored, "layer_editor.individual").is_some());
        assert_eq!(recipe.fill.order, FillOrder::Individual);
    }

    #[test]
    fn drawing_fill_fields_does_not_repair_an_invalid_draft() {
        let mut recipe = StageRecipe::line(1_000., 20.);
        recipe.mode = LayerMode::Fill;
        recipe.fill.method = FillMethod::Offset;
        recipe.fill.cross_hatch = true;
        let before = recipe.clone();
        let context = egui::Context::default();
        let _ = context.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let axis = FieldAxis::measure(ui);
                show(ui, &mut recipe, None, axis);
            });
        });
        assert_eq!(recipe, before);
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn drawing_an_invalid_bridge_count_never_clamps_the_draft() {
        let mut recipe = StageRecipe::line(1_000., 20.);
        recipe.cut.bridges.mode = BridgeMode::Automatic {
            count: MAX_BRIDGES + 1,
            skip_inner: true,
        };
        let before = recipe.clone();
        let context = egui::Context::default();
        let _ = context.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let axis = FieldAxis::measure(ui);
                show(ui, &mut recipe, None, axis);
            });
        });
        assert_eq!(recipe, before);
        assert!(recipe.validate().is_err());
    }
}
