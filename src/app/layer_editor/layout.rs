//! Responsive modal layout for layer programs and recipe-only forms.
use super::validation::{reveal_field, FocusRequest};
use super::{parameters, tr, LayerDraft, LayerEditor, ProgramPreset, StageAction, ValidationIssue};
use crate::app::{
    editor_footer::{Actions, EditorFooter},
    form_controls,
    numeric_stepper::DragValue,
};
use crate::document::{ProcessingStage, MAX_PROCESSING_STAGES};
use eframe::egui::{self, Align, Layout, Ui, Vec2};

/// Every field of the form, names and preset selector included, shares one width.
/// Widest a field grows when the dialog has room.
pub(super) const FIELD_WIDTH: f32 = 200.;
/// Field width when room is short; two columns are judged at this width.
pub(super) const FIELD_MIN_WIDTH: f32 = 144.;
pub(super) const FIELD_GAP: f32 = 12.;
pub(super) const FORM_INSET: i8 = 8;
/// Content width of the Layers dialog: the layer list plus two label/field pairs.
const LAYERS_CONTENT_WIDTH: f32 = 880.;
/// Narrowest useful preset control on the layer setup row.
const PRESET_ROW_MIN_WIDTH: f32 = 110.;
const LAYER_LIST_WIDTH: f32 = 132.;
/// Badge-only list for a dialog too narrow to give the names a column.
const COMPACT_LAYER_LIST_WIDTH: f32 = 76.;
const LAYER_BADGE_SIZE: Vec2 = Vec2::new(40., 24.);
const COMPACT_LAYER_BADGE_SIZE: Vec2 = Vec2::new(52., 28.);
const SETUP_ROW_HEIGHT: f32 = 30.;
const SETUP_LABEL_WIDTH: f32 = 96.;
const GLOBAL_PASS_WIDTH: f32 = 72.;
const NAME_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

fn text_width(ui: &Ui, style: egui::TextStyle, text: String) -> f32 {
    ui.painter()
        .layout_no_wrap(text, style.resolve(ui.style()), ui.visuals().text_color())
        .size()
        .x
}

#[derive(Clone, Copy)]
pub(super) struct FieldAxis(f32, f32);

impl FieldAxis {
    pub(super) fn measure(ui: &Ui) -> Self {
        let preferred = [
            "layer_editor.name",
            "layer_editor.stage_name",
            "layer_editor.global_passes",
            "layer_editor.kerf",
            "layer_editor.interval",
            "layer_editor.spacing",
            "layer_editor.overscan",
        ]
        .into_iter()
        .map(|key| text_width(ui, egui::TextStyle::Body, tr(ui.ctx(), key)).ceil())
        .fold(SETUP_LABEL_WIDTH, f32::max);
        let width = (ui.available_width() - 2. * f32::from(FORM_INSET)).max(1.);
        Self(preferred.min(width * 0.42).floor().max(1.), FIELD_MIN_WIDTH)
    }

    /// Width of the fields beside this caption column.
    pub(super) fn field(self) -> f32 {
        self.1
    }

    /// Grow the fields so two caption-and-field columns fill `available`.
    /// When two columns do not fit even at the minimum width, the fields
    /// keep that minimum and the caller stacks the columns.
    pub(super) fn fitted(self, available: f32) -> Self {
        let field = ((available - FIELD_GAP) / 2. - self.0 - FIELD_GAP)
            .floor()
            .clamp(FIELD_MIN_WIDTH, FIELD_WIDTH);
        Self(self.0, field)
    }

    /// Width of one caption with its field.
    pub(super) fn pair_width(self) -> f32 {
        self.0 + FIELD_GAP + self.1
    }

    pub(super) fn caption(self, ui: &mut Ui, caption: String) -> egui::Response {
        ui.allocate_ui_with_layout(
            Vec2::new(self.0, ui.spacing().interact_size.y),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(self.0);
                ui.add(egui::Label::new(caption).wrap())
            },
        )
        .inner
    }

    pub(super) fn grid(self, ui: &Ui, id: impl std::hash::Hash, pairs: usize) -> egui::Grid {
        // The grid caches cell sizes. Re-measure when its layout inputs change.
        let locale = super::super::localization::locale(ui.ctx()) as u8;
        let font = egui::TextStyle::Body.resolve(ui.style()).size.to_bits();
        egui::Grid::new((id, pairs, self.0.to_bits(), locale, font))
            .num_columns(2 * pairs)
            .spacing([FIELD_GAP, 6.])
    }
}

/// How many label/field pairs fit one row, and whether every pair can use the
/// form's caption column. Shared columns line separate grids up; a dialog too
/// narrow for two such pairs falls back to each column's own caption width.
pub(super) fn field_pairs(
    ui: &Ui,
    labels: &[&str],
    maximum: usize,
    axis: FieldAxis,
) -> (usize, bool) {
    let available = ui.available_width();
    let pair = axis.0 + axis.1 + 2. * FIELD_GAP;
    if let Some(pairs) = (2..=maximum)
        .rev()
        .find(|&pairs| pairs as f32 * pair <= available)
    {
        return (pairs, true);
    }
    let widths: Vec<_> = labels
        .iter()
        .map(|key| text_width(ui, egui::TextStyle::Body, tr(ui.ctx(), key)))
        .collect();
    let pairs = (2..=maximum)
        .rev()
        .find(|&pairs| {
            let width = (0..pairs)
                .map(|column| {
                    let label = if column == 0 {
                        axis.0
                    } else {
                        widths
                            .iter()
                            .skip(column)
                            .step_by(pairs)
                            .copied()
                            .fold(ui.spacing().interact_size.x, f32::max)
                    };
                    label + axis.1 + 2. * FIELD_GAP
                })
                .sum::<f32>();
            width <= available
        })
        .unwrap_or(1);
    (pairs, pairs == 1)
}

pub(super) fn dialog(id: egui::Id, viewport: Vec2, recipe_only: bool) -> (egui::Modal, Vec2) {
    let modal = egui::Modal::new(id);
    if recipe_only {
        let size = (viewport - Vec2::new(72., 68.))
            .min(Vec2::new(700., 460.))
            .max(Vec2::ZERO);
        return (modal, size);
    }
    let target = Vec2::new(1152., 724.);
    let compact = (viewport - Vec2::new(30., 26.)).min(target);
    let preferred = viewport * Vec2::new(0.9, 0.88);
    let frame = 2. * (f32::from(form_controls::DIALOG_GUTTER) + 1.);
    // The width follows the content, not the window: a wider dialog only adds
    // an empty band beside the form.
    let size = Vec2::new(
        (viewport.x - 30. - frame).min(LAYERS_CONTENT_WIDTH),
        (preferred.y.max(compact.y) - frame).min(860.),
    )
    .max(Vec2::ZERO);
    // The default modal area keeps the dialog centred in the window.
    (modal, size)
}

impl LayerEditor {
    pub(super) fn paint_dialog(
        &mut self,
        ui: &mut Ui,
        title: &str,
        size: Vec2,
    ) -> (Actions, Option<ProgramPreset>) {
        ui.set_max_size(size);
        ui.set_min_width(size.x);
        if self.recipe_only {
            ui.set_min_height(size.y);
        }
        ui.heading(title);
        ui.add_space(4.);
        let issue = self.validation_error();
        let show_error = self.error_banner(ui, issue.as_ref());
        let mut focus = self.repair_focus.take();
        if show_error {
            let issue = issue.as_ref().expect("jump requires a validation issue");
            self.selected = issue.layer;
            if let Some(stage) = issue.stage {
                self.drafts[self.selected].selected_stage = stage;
            }
            focus = issue.focus_request(ui.ctx(), &self.drafts[self.selected]);
        }

        let footer = EditorFooter::reserve(ui);
        let mut body = footer.body(ui);
        let mut preset = None;
        let mut divider = None;
        body.horizontal_top(|ui| {
            if !self.recipe_only {
                self.layer_list(ui, show_error, size.x >= LAYERS_CONTENT_WIDTH);
                // Allocate the divider's width without making it the tallest child.
                let (slot, _) = ui.allocate_exact_size(Vec2::new(6., 0.), egui::Sense::hover());
                divider = Some(slot.center().x);
            }
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui.available_height()),
                Layout::top_down(Align::Min),
                |ui| {
                    let layer = self.drafts[self.selected].layer.id;
                    let reset = self.body_layer.replace(layer) != Some(layer) || show_error;
                    let mut scroll = egui::ScrollArea::vertical()
                        .id_salt("layer-program-body")
                        .max_height(ui.available_height())
                        .auto_shrink([false, !self.recipe_only])
                        .min_scrolled_height(0.);
                    if reset {
                        scroll = scroll.vertical_scroll_offset(0.);
                    }
                    let _body = scroll.show(ui, |ui| {
                        let jump = issue
                            .as_ref()
                            .filter(|issue| show_error && issue.layer == self.selected);
                        let focus = focus
                            .as_ref()
                            .filter(|focus| focus.matches(ui.ctx(), self, issue.as_ref()));
                        let field = focus.filter(|focus| focus.stage.is_none());
                        ui.spacing_mut().item_spacing.y = 4.;
                        let axis = FieldAxis::measure(ui);
                        let reference = self.drafts[self.selected]
                            .layer
                            .palette_key
                            .is_some_and(crate::palette::PaletteKey::is_tool);
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(FORM_INSET, 0))
                            .show(ui, |ui| {
                                if reference {
                                    if !self.recipe_only {
                                        preset = self.recipe_presets(ui, axis);
                                        ui.separator();
                                    }
                                    reference_layer(ui, &mut self.drafts[self.selected], axis);
                                } else if self.recipe_only {
                                    global_passes(
                                        ui,
                                        &mut self.drafts[self.selected],
                                        field,
                                        Some(axis),
                                    );
                                } else {
                                    preset = self.layer_setup_row(ui, field, axis);
                                }
                            });
                        if reference {
                            return;
                        }
                        ui.separator();
                        self.stage_editor(
                            ui,
                            jump.is_some_and(|issue| issue.stage.is_some()),
                            focus,
                            axis,
                        );
                    });
                    #[cfg(test)]
                    ui.ctx().data_mut(|data| {
                        // egui reports the viewport before auto-shrink in the scroll output.
                        let mut visible = _body.inner_rect;
                        visible.max.y = ui.min_rect().bottom();
                        data.insert_temp(
                            egui::Id::new("layer-body-test"),
                            (visible, _body.content_size, _body.state.offset),
                        )
                    });
                },
            );
        });
        let footer = if let Some(x) = divider {
            let used = body.min_rect();
            let stroke = body.visuals().widgets.noninteractive.bg_stroke;
            body.painter().vline(x, used.y_range(), stroke);
            footer.after_body(ui, used.bottom())
        } else {
            footer
        };
        self.repair_focus = focus.filter(|focus| focus.matches(ui.ctx(), self, issue.as_ref()));
        if self.repair_focus.is_some() {
            ui.ctx().request_repaint();
        }
        let issue = self.validation_error();
        let reason = issue
            .as_ref()
            .map(|issue| issue.message(ui.ctx()))
            .unwrap_or_default();
        (
            footer.actions_with_reason(ui, issue.is_none(), &reason),
            preset,
        )
    }

    fn error_banner(&self, ui: &mut Ui, issue: Option<&ValidationIssue>) -> bool {
        let (message, detail) = match (self.error.as_deref(), issue) {
            (_, Some(issue)) => (issue.message(ui.ctx()), issue.detail.as_str()),
            (Some(error), None) => (tr(ui.ctx(), "layer_editor.apply_failed"), error),
            _ => return false,
        };
        let mut jump = false;
        let row = ui.horizontal_wrapped(|ui| {
            ui.colored_label(ui.visuals().error_fg_color, &message);
            if issue.is_some() {
                let action = ui
                    .button(tr(ui.ctx(), "layer_editor.go_to_error"))
                    .on_hover_text(detail);
                ui.ctx().accesskit_node_builder(action.id, |node| {
                    node.set_description(message.as_str());
                });
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new("layer-error-jump-test"), action.rect)
                });
                jump = action.clicked();
            }
            let details = ui.menu_button(tr(ui.ctx(), "generator.details"), |ui| {
                ui.set_width(360.);
                form_controls::exact_detail_body(ui, "layer-validation-details", detail);
            });
            ui.ctx()
                .accesskit_node_builder(details.response.id, |node| {
                    node.set_description(message.as_str());
                });
        });
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new("layer-error-test"), row.response.rect)
        });
        let _ = row;
        jump
    }

    /// Name, output, global passes and the preset control on one row. The
    /// preset control has no caption here: it names itself when free.
    fn layer_setup_row(
        &mut self,
        ui: &mut Ui,
        reveal: Option<&FocusRequest>,
        axis: FieldAxis,
    ) -> Option<ProgramPreset> {
        self.preset_state.set_caption_width(None);
        ui.scope(|ui| {
            form_controls::outline_editable_controls(ui);
            ui.spacing_mut().interact_size.y = SETUP_ROW_HEIGHT;
            // The checkbox starts where the second parameter column starts.
            ui.spacing_mut().item_spacing.x = FIELD_GAP;
            ui.horizontal_wrapped(|ui| {
                layer_metadata(
                    ui,
                    &mut self.drafts[self.selected],
                    reveal,
                    axis,
                    PRESET_ROW_MIN_WIDTH + FIELD_GAP,
                    self.air_available,
                );
                // What the row leaves, up to the widest field. A row with
                // less than a usable control moves it to a line of its own.
                let mut room = ui.available_size_before_wrap().x;
                if room < PRESET_ROW_MIN_WIDTH {
                    ui.end_row();
                    room = ui.available_size_before_wrap().x;
                }
                let width = room.min(FIELD_WIDTH);
                self.preset_state.set_selector_width(Some(width));
                self.preset_controls(ui)
            })
            .inner
        })
        .inner
    }

    fn recipe_presets(&mut self, ui: &mut Ui, axis: FieldAxis) -> Option<ProgramPreset> {
        // The shared preset row draws its caption in this form's label column
        // and its selector at this form's field width.
        self.preset_state.set_caption_width(Some(axis.0));
        self.preset_state.set_selector_width(Some(FIELD_MIN_WIDTH));
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = SETUP_ROW_HEIGHT;
            ui.spacing_mut().item_spacing.x = FIELD_GAP;
            ui.with_layout(
                Layout::left_to_right(Align::Min).with_main_wrap(true),
                |ui| {
                    let width = ui.available_size_before_wrap().x;
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, SETUP_ROW_HEIGHT),
                        Layout::top_down(Align::Min),
                        |ui| self.preset_controls(ui),
                    )
                    .inner
                },
            )
            .inner
        })
        .inner
    }

    fn layer_list(&mut self, ui: &mut egui::Ui, reveal: bool, named: bool) {
        let width = if named {
            LAYER_LIST_WIDTH
        } else {
            COMPACT_LAYER_LIST_WIDTH
        };
        ui.allocate_ui_with_layout(
            Vec2::new(width, ui.available_height()),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.spacing_mut().scroll.floating = false;
                form_controls::section_title(ui, tr(ui.ctx(), "layer_editor.order"));
                egui::ScrollArea::vertical()
                    .id_salt("layer-editor-order")
                    .max_height(ui.available_height())
                    .min_scrolled_height(0.)
                    .show(ui, |ui| {
                        for (index, draft) in self.drafts.iter().enumerate() {
                            let layer = &draft.layer;
                            let selected = self.selected == index;
                            // Colour and palette label identify the layer; its name
                            // sits beside them instead of in a tooltip only.
                            let (badge, name) = ui
                                .horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.;
                                    let badge = crate::app::layers::palette_badge(
                                        ui,
                                        &layer.palette_label(),
                                        layer.color,
                                        if named {
                                            LAYER_BADGE_SIZE
                                        } else {
                                            COMPACT_LAYER_BADGE_SIZE
                                        },
                                        selected,
                                    )
                                    .on_hover_text(&layer.name);
                                    let name = named.then(|| {
                                        form_controls::catalog_row(
                                            ui,
                                            selected,
                                            &layer.name,
                                            ui.available_width(),
                                        )
                                        .on_hover_text(&layer.name)
                                    });
                                    (badge, name)
                                })
                                .inner;
                            if reveal && selected {
                                badge.scroll_to_me(Some(Align::Center));
                            }
                            if badge.clicked() || name.is_some_and(|name| name.clicked()) {
                                self.selected = index;
                                self.error = None;
                            }
                        }
                    });
            },
        );
    }
}

fn reference_layer(ui: &mut Ui, draft: &mut LayerDraft, axis: FieldAxis) {
    let width = ui.available_width();
    ui.horizontal(|ui| {
        name_field(
            ui,
            "reference_layer_name",
            &mut draft.layer.name,
            width,
            axis,
        );
    });
    ui.label(tr(ui.ctx(), "reference_layer_help"));
}

fn stage_action_ui(ui: &mut Ui, rect: egui::Rect, id: impl std::hash::Hash) -> Ui {
    let mut button = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .id_salt(id)
            .layout(Layout::left_to_right(Align::Center)),
    );
    button.spacing_mut().interact_size = rect.size();
    button.spacing_mut().button_padding = Vec2::ZERO;
    button
}

pub(super) fn add_stage_button(ui: &mut Ui, rect: egui::Rect) -> bool {
    let label = tr(ui.ctx(), "layer_editor.add_stage");
    let mut ui = stage_action_ui(ui, rect, "add-stage");
    let response = ui.add(egui::Button::new("+").frame(false).min_size(rect.size()));
    if response.has_focus() && response.enabled() {
        super::super::panel_tabs::paint_focus_outline(&ui, response.rect);
    }
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("stage-add-test"), response.rect);
    });
    form_controls::describe_button(response, label).clicked()
}

fn stage_menu_focus(ui: &Ui, actions: &[egui::Response]) {
    if actions.is_empty()
        || ui.is_sizing_pass()
        || !ui.input(|input| input.focused)
        || !ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
    {
        return;
    }
    let forward = ui.input_mut(|input| {
        if input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab) {
            Some(false)
        } else {
            input
                .consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                .then_some(true)
        }
    });
    if let Some(forward) = forward {
        let previous = ui.memory(|memory| {
            actions
                .iter()
                .position(|action| memory.had_focus_last_frame(action.id))
        });
        let count = actions.len();
        let next = if forward {
            previous.map_or(0, |index| (index + 1) % count)
        } else {
            previous.map_or(count - 1, |index| (index + count - 1) % count)
        };
        actions[next].request_focus();
        ui.ctx().request_repaint();
    }
    if let Some(focused) = actions.iter().find(|action| action.has_focus()) {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                focused.id,
                egui::EventFilter {
                    tab: true,
                    ..Default::default()
                },
            );
        });
        super::super::panel_tabs::paint_focus_outline(ui, focused.rect);
    }
}

pub(super) fn stage_menu(
    ui: &mut Ui,
    rect: egui::Rect,
    popup: egui::Id,
    index: usize,
    count: usize,
) -> Option<StageAction> {
    let label = tr(ui.ctx(), "layer_editor.stage_actions");
    let mut ui = stage_action_ui(ui, rect, "stage-menu");
    let button = ui.add(egui::Button::new("").frame(false).min_size(rect.size()));
    let escape_from_menu = ui.memory(|memory| memory.is_popup_open(popup))
        && ui.input(|input| input.key_pressed(egui::Key::Escape));
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup));
        if !button.has_focus() {
            button.request_focus();
        }
    }
    // The modal recognizes registered popups and lets them handle Escape first.
    let action = egui::popup::popup_below_widget(
        &ui,
        popup,
        &button,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
            let color = ui.visuals().text_color();
            let mut action = None;
            let mut enabled_actions = Vec::with_capacity(4);
            for (icon, key, enabled, request) in [
                (
                    "duplicate",
                    "layer_editor.duplicate",
                    count < MAX_PROCESSING_STAGES,
                    StageAction::Duplicate,
                ),
                (
                    "delete",
                    "layer_editor.remove",
                    count > 1,
                    StageAction::Remove,
                ),
                (
                    "stage-left",
                    "layer_editor.stage_left",
                    index > 0,
                    StageAction::Move(-1),
                ),
                (
                    "stage-right",
                    "layer_editor.stage_right",
                    index + 1 < count,
                    StageAction::Move(1),
                ),
            ] {
                let caption = tr(ui.ctx(), key);
                let response =
                    super::super::icons::labeled_action(ui, icon, &caption, enabled, color, 170.);
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new(("stage-action-test", key)), response.rect);
                });
                if response.clicked() && !escape_from_menu {
                    action = Some(request);
                    ui.memory_mut(|memory| memory.close_popup());
                }
                if response.enabled() {
                    enabled_actions.push(response);
                }
            }
            if action.is_none() && !escape_from_menu {
                stage_menu_focus(ui, &enabled_actions);
            }
            action
        },
    );
    if escape_from_menu
        && button.enabled()
        && ui.memory(|memory| {
            memory.allows_interaction(ui.layer_id()) && !memory.is_popup_open(popup)
        })
    {
        button.request_focus();
        ui.ctx().request_repaint();
    }
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("stage-menu-test"), button.rect);
    });
    if button.hovered() || button.has_focus() {
        ui.painter().rect_filled(
            button.rect.shrink(2.),
            4.,
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    super::super::icons::paint(
        &ui,
        "settings",
        egui::Rect::from_center_size(button.rect.center(), Vec2::splat(16.)),
        ui.visuals().text_color(),
    );
    if button.has_focus() && button.enabled() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                button.id,
                egui::EventFilter {
                    tab: memory.is_popup_open(popup),
                    ..Default::default()
                },
            );
        });
        super::super::panel_tabs::paint_focus_outline(&ui, button.rect);
    }
    form_controls::describe_button(button, label);
    action.flatten()
}

fn name_field(
    ui: &mut Ui,
    key: &str,
    value: &mut String,
    field_width: f32,
    axis: FieldAxis,
) -> egui::Response {
    let height = ui.spacing().interact_size.y;
    let group_width = (axis.0 + field_width + FIELD_GAP).min(ui.available_width());
    ui.allocate_ui_with_layout(
        Vec2::new(group_width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = FIELD_GAP;
            let label = axis.caption(ui, tr(ui.ctx(), key));
            let width = (group_width - axis.0 - FIELD_GAP).max(1.);
            form_controls::apply_text_edit_style(ui);
            ui.add(
                egui::TextEdit::singleline(value)
                    .margin(NAME_MARGIN)
                    .clip_text(true)
                    .desired_width((width - NAME_MARGIN.sum().x).max(1.))
                    .min_size(Vec2::new(width, form_controls::FIELD_HEIGHT)),
            )
            .labelled_by(label.id)
        },
    )
    .inner
}

/// The name, output and global-pass controls, added to the caller's row.
/// `trailing` is the width the caller still needs on the same row.
fn layer_metadata(
    ui: &mut Ui,
    draft: &mut LayerDraft,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
    trailing: f32,
    air_available: bool,
) {
    let available = ui.available_width();
    let spacing = ui.spacing();
    let output_text = tr(ui.ctx(), "layer_editor.output");
    let output_width = text_width(ui, egui::TextStyle::Button, output_text.clone())
        + spacing.icon_width
        + spacing.icon_spacing;
    // The name keeps the shared field width; only a narrow row shortens it
    // so every control stays on one line.
    let show_air = (air_available || draft.layer.air_assist)
        && !draft
            .layer
            .palette_key
            .is_some_and(crate::palette::PaletteKey::is_tool);
    let extra = if show_air {
        text_width(ui, egui::TextStyle::Body, tr(ui.ctx(), "auto.short"))
            + spacing.icon_width
            + spacing.icon_spacing
            + spacing.item_spacing.x
    } else {
        0.
    };
    let name_width = (available
        - extra
        - axis.0
        - FIELD_GAP
        - output_width
        - global_pass_group_width(ui, None)
        - trailing
        - 2. * spacing.item_spacing.x)
        .clamp(112., FIELD_WIDTH);
    let _name = name_field(
        ui,
        "layer_editor.name",
        &mut draft.layer.name,
        name_width,
        axis,
    );
    let _output = ui.checkbox(&mut draft.layer.enabled, output_text);
    if show_air {
        ui.checkbox(&mut draft.layer.air_assist, tr(ui.ctx(), "auto.short"))
            .on_hover_text(tr(
                ui.ctx(),
                if air_available {
                    "daily.air_assist"
                } else {
                    "daily.air_unavailable"
                },
            ));
    }
    global_passes(ui, draft, reveal, None);
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new("layer-metadata-test"),
            (_name.rect + NAME_MARGIN, _output.rect),
        );
    });
}

fn global_pass_group_width(ui: &Ui, axis: Option<FieldAxis>) -> f32 {
    let label_width = axis.map_or_else(
        || {
            text_width(
                ui,
                egui::TextStyle::Body,
                tr(ui.ctx(), "layer_editor.global_passes"),
            )
            .ceil()
        },
        |axis| axis.0,
    );
    label_width + FIELD_GAP + GLOBAL_PASS_WIDTH
}

fn global_passes(
    ui: &mut Ui,
    draft: &mut LayerDraft,
    reveal: Option<&FocusRequest>,
    axis: Option<FieldAxis>,
) {
    ui.allocate_ui_with_layout(
        Vec2::new(
            global_pass_group_width(ui, axis),
            ui.spacing()
                .interact_size
                .y
                .max(form_controls::FIELD_HEIGHT),
        ),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = FIELD_GAP;
            let caption = tr(ui.ctx(), "layer_editor.global_passes");
            let label = match axis {
                Some(axis) => axis.caption(ui, caption),
                None => ui.label(caption),
            };
            let field = form_controls::numeric_field(
                ui,
                DragValue::new(&mut draft.global_passes)
                    .range(1..=1_000)
                    .clamp_existing_to_range(false)
                    .preserve_unedited_value(),
                GLOBAL_PASS_WIDTH,
            )
            .labelled_by(label.id);
            reveal_field(reveal, "layer_editor.global_passes", &field);
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("layer-passes-test"),
                    label.rect.union(field.rect),
                )
            });
        },
    );
}

pub(super) fn stage_header(
    ui: &mut Ui,
    stage: &mut ProcessingStage,
    reveal: Option<&FocusRequest>,
    axis: FieldAxis,
) {
    ui.scope(|ui| {
        form_controls::outline_editable_controls(ui);
        ui.spacing_mut().interact_size.y = SETUP_ROW_HEIGHT;
        // The checkbox starts where the second parameter column starts.
        ui.spacing_mut().item_spacing.x = FIELD_GAP;
        ui.horizontal_wrapped(|ui| {
            let name = name_field(
                ui,
                "layer_editor.stage_name",
                &mut stage.name,
                axis.field(),
                axis,
            );
            reveal_field(reveal, "layer_editor.stage_name", &name);
            let output = ui.checkbox(
                &mut stage.enabled,
                tr(ui.ctx(), "layer_editor.stage_output"),
            );
            reveal_field(reveal, "layer_editor.stage_output", &output);
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("stage-metadata-test"),
                    (name.rect + NAME_MARGIN, output.rect),
                );
            });
        });
    });
}

pub(super) fn stage_parameters(
    ui: &mut Ui,
    stage: &mut ProcessingStage,
    jump: bool,
    field: Option<&FocusRequest>,
    header_top: f32,
    axis: FieldAxis,
) {
    let height = ui.available_height();
    let minimum = 3. * ui.spacing().interact_size.y.max(28.) + 2. * ui.spacing().item_spacing.y;
    if height < minimum {
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.remove::<(egui::Rect, Vec2, Vec2)>(egui::Id::new("stage-parameters-test"))
        });
        if jump && field.is_none() {
            let header = egui::Rect::from_min_max(
                egui::pos2(ui.min_rect().left(), header_top),
                ui.next_widget_position(),
            );
            ui.scroll_to_rect(header, Some(Align::TOP));
        }
        parameters::show(ui, &mut stage.recipe, field, axis);
        return;
    }

    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(("stage-parameters", stage.id))
        .max_height(height)
        .auto_shrink([false, true]);
    if jump {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    let _parameters = scroll.show(ui, |ui| {
        parameters::show(ui, &mut stage.recipe, field, axis)
    });
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new("stage-parameters-test"),
            (
                _parameters.inner_rect,
                _parameters.content_size,
                _parameters.state.offset,
            ),
        )
    });
}
