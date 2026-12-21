//! Shared numeric-cell presentation; domain configuration stays with the caller.
use super::numeric_stepper::DragValue;
use eframe::egui::{self, Color32, Response, Ui};

/// Dialog content has its own gutter; popup menu spacing remains unchanged.
pub(super) const DIALOG_GUTTER: i8 = 14;
pub(super) const FOCUS_CLEARANCE: f32 = 4.;

pub(super) fn dialog_frame(ctx: &eframe::egui::Context) -> eframe::egui::Frame {
    eframe::egui::Frame::popup(&ctx.style()).inner_margin(eframe::egui::Margin::same(DIALOG_GUTTER))
}

/// Group modal controls under their visible title without changing input routing.
pub(super) fn named_dialog<T>(
    ctx: &egui::Context,
    id: egui::Id,
    title: &str,
    contents: impl FnOnce(&mut Ui) -> T,
) -> egui::ModalResponse<T> {
    named_modal(ctx, egui::Modal::new(id), title, contents)
}

pub(super) fn named_modal<T>(
    ctx: &egui::Context,
    modal: egui::Modal,
    title: &str,
    contents: impl FnOnce(&mut Ui) -> T,
) -> egui::ModalResponse<T> {
    let dialog = modal.area.layer().id.with("accessibility-dialog");
    let modal = if modal.frame.is_some() {
        modal
    } else {
        modal.frame(dialog_frame(ctx))
    };
    let response = modal.show(ctx, |ui| {
        ctx.accesskit_node_builder(dialog, |node| {
            node.set_role(egui::accesskit::Role::Dialog);
            node.set_label(title);
            node.set_modal();
            if ui.is_sizing_pass() {
                node.set_hidden();
            }
        });
        ctx.with_accessibility_parent(dialog, || contents(ui))
    });
    let rect = response.response.rect;
    ctx.accesskit_node_builder(dialog, |node| {
        node.set_bounds(egui::accesskit::Rect {
            x0: rect.min.x.into(),
            y0: rect.min.y.into(),
            x1: rect.max.x.into(),
            y1: rect.max.y.into(),
        });
    });
    response
}

/// An empty egui combo label would override the associated visible caption.
pub(super) fn describe_combo(combo: Response, caption: egui::Id, value: &str) -> Response {
    let combo = combo.labelled_by(caption);
    combo.ctx.accesskit_node_builder(combo.id, |node| {
        node.clear_label();
        node.set_value(value);
    });
    combo
}

/// Close a chosen option even when activation came without a pointer click.
pub(super) fn finish_combo_choice(
    combo: egui::InnerResponse<Option<bool>>,
    caption: egui::Id,
    value: &str,
) -> Response {
    let selector = describe_combo(combo.response, caption, value);
    finish_selection(selector, combo.inner)
}

/// Name a selector that shares a visual row and has no caption of its own.
pub(super) fn finish_named_combo_choice(
    combo: egui::InnerResponse<Option<bool>>,
    name: &str,
    value: &str,
) -> Response {
    let selector = combo.response;
    selector.ctx.accesskit_node_builder(selector.id, |node| {
        node.set_label(name);
        node.set_value(value);
    });
    finish_selection(selector, combo.inner)
}

fn finish_selection(selector: Response, chosen: Option<bool>) -> Response {
    if chosen == Some(true) {
        selector.ctx.memory_mut(|memory| memory.close_popup());
        selector.request_focus();
        selector.ctx.request_repaint();
    }
    selector
}

/// Give the open popup first use of Escape within an editor.
pub(super) fn close_popup_on_escape(ctx: &egui::Context) -> bool {
    if ctx.memory(|memory| memory.any_popup_open())
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        ctx.memory_mut(|memory| memory.close_popup());
        true
    } else {
        false
    }
}

/// An editor action list that opens only when its own button is activated.
pub(super) fn editor_action_menu<T>(
    ui: &mut egui::Ui,
    label: String,
    enabled: bool,
    contents: impl FnOnce(&mut egui::Ui) -> Option<T>,
) -> (Response, Option<T>) {
    let button = ui.add_enabled(enabled, egui::Button::new(label));
    let popup = button.id.with("editor-action-menu");
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup));
    }
    if ui.memory(|memory| memory.is_popup_open(popup)) {
        if !button.enabled() {
            ui.memory_mut(|memory| memory.close_popup());
        } else if close_popup_on_escape(ui.ctx()) {
            button.request_focus();
        }
    }
    let choice = egui::popup::popup_below_widget(
        ui,
        popup,
        &button,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let style = ui.style_mut();
            style.wrap_mode = Some(egui::TextWrapMode::Extend);
            style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
            style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
            contents(ui)
        },
    )
    .flatten();
    if choice.is_some() {
        ui.memory_mut(|memory| memory.close_popup());
        button.request_focus();
    }
    let expanded = ui.memory(|memory| memory.is_popup_open(popup));
    ui.ctx()
        .accesskit_node_builder(button.id, |node| node.set_expanded(expanded));
    (button, choice)
}

pub(super) fn window_content_frame(ctx: &eframe::egui::Context) -> eframe::egui::Frame {
    eframe::egui::Frame::central_panel(&ctx.style())
        .inner_margin(eframe::egui::Margin::same(DIALOG_GUTTER))
}

pub(super) fn review_window_frame(ctx: &eframe::egui::Context) -> eframe::egui::Frame {
    eframe::egui::Frame::window(&ctx.style())
        .inner_margin(eframe::egui::Margin::same(DIALOG_GUTTER))
}

/// Bound multiline allocation without truncating the editable source.
pub(super) fn bounded_multiline(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    height: f32,
    editor: eframe::egui::TextEdit<'_>,
) -> Response {
    eframe::egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            apply_text_edit_style(ui);
            ui.add(editor)
        })
        .inner
}

pub(super) const FIELD_HEIGHT: f32 = 24.;
pub(super) const ACTION_HEIGHT: f32 = 32.;
pub(super) const WIDE_THRESHOLD: f32 = 1050.;
const HEADER_HEIGHT: f32 = 40.;

fn action_height(ui: &Ui) -> f32 {
    (ui.text_style_height(&egui::TextStyle::Button) + 2. * ui.spacing().button_padding.y)
        .max(ui.spacing().interact_size.y)
        .max(ACTION_HEIGHT)
}

pub(super) fn header_height(ui: &Ui) -> f32 {
    let natural = action_height(ui).max(ui.text_style_height(&egui::TextStyle::Heading));
    if ui.ctx().screen_rect().width() >= WIDE_THRESHOLD {
        natural.max(HEADER_HEIGHT)
    } else {
        natural
    }
}

/// Keep the selector anchored outside the scrolling content. Only the
/// header inherits the larger interaction height.
pub(super) fn preset_header<R>(
    ui: &mut Ui,
    width: f32,
    heading: impl FnOnce(&mut Ui),
    preset: impl FnOnce(&mut Ui) -> R,
) -> R {
    let height = header_height(ui);
    let preset_width = super::preset_controls::PRESET_MENU_WIDTH.min(width * 0.45);
    let heading_width = (width - preset_width - ui.spacing().item_spacing.x).max(1.);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().interact_size.y = height;
        ui.allocate_ui_with_layout(
            egui::vec2(heading_width, height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(heading_width);
                heading(ui);
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(preset_width, height),
            egui::Layout::top_down(egui::Align::Min),
            preset,
        )
        .inner
    })
    .inner
}

pub(super) const LIGHT_CONTROL_BLUE: Color32 = Color32::from_rgb(0, 106, 143);
pub(super) const LIGHT_TEXT_SELECTION_FILL: Color32 = Color32::from_rgb(160, 210, 235);

/// Style selection and focus in a child dedicated to text editing.
pub(super) fn apply_text_edit_style(ui: &mut Ui) {
    let stroke = focus_stroke(ui);
    let visuals = ui.visuals_mut();
    visuals.selection.bg_fill = if visuals.dark_mode {
        super::ui::DARK_ACTIVE_FILL
    } else {
        LIGHT_TEXT_SELECTION_FILL
    };
    visuals.selection.stroke = stroke;
}

/// Draw one text field with editing colors while preserving its parent and ID.
pub(super) fn with_text_edit_style(
    ui: &mut Ui,
    add_field: impl FnOnce(&mut Ui) -> Response,
) -> Response {
    let previous = ui.visuals().selection;
    apply_text_edit_style(ui);
    let response = add_field(ui);
    ui.visuals_mut().selection = previous;
    response
}

pub(super) fn focus_stroke(ui: &Ui) -> egui::Stroke {
    let color = if ui.visuals().dark_mode {
        Color32::WHITE
    } else {
        LIGHT_CONTROL_BLUE
    };
    egui::Stroke::new(
        if super::ui::high_contrast(ui.ctx()) {
            2.
        } else {
            1.
        },
        color,
    )
}

/// Apply inside groups of editable values. The parent owns structural borders.
pub(super) fn outline_editable_controls(ui: &mut Ui) {
    if super::ui::high_contrast(ui.ctx()) {
        return;
    }
    let focus = focus_stroke(ui);
    let visuals = ui.visuals_mut();
    let (resting, hovered) = if visuals.dark_mode {
        (Color32::from_rgb(144, 152, 160), super::ui::TOOL_BLUE)
    } else {
        (Color32::from_rgb(110, 118, 126), super::BLUE)
    };
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1., resting);
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1., hovered);
    visuals.widgets.active.bg_stroke = focus;
    if !visuals.dark_mode {
        visuals.widgets.active.weak_bg_fill = visuals.widgets.active.bg_fill;
    }
    visuals.widgets.open.bg_stroke = focus;
}

pub(super) fn field_fill(ui: &Ui) -> Color32 {
    if super::ui::high_contrast(ui.ctx()) {
        return ui.visuals().extreme_bg_color;
    }
    if ui.visuals().dark_mode {
        Color32::from_rgb(29, 32, 36)
    } else {
        Color32::WHITE
    }
}

/// Use the same localized action for assistive technology and pointer hints.
pub(super) fn describe_button(response: Response, label: String) -> Response {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
    });
    response.on_hover_text(&label).on_disabled_hover_text(label)
}

pub(super) fn numeric_surface(ui: &mut Ui) {
    ui.visuals_mut().widgets.inactive.weak_bg_fill = field_fill(ui);
}

/// Two fixed field cells share a row when there is room, otherwise stack.
/// Keep the same child sequence/IDs across resizing; values and policies stay with callers.
pub(super) fn numeric_pair(ui: &mut Ui, fields: [(&str, DragValue<'_>); 2]) -> [Response; 2] {
    use eframe::egui::{vec2, Align, Layout};
    let available = ui.available_width();
    let wide = available >= 300.;
    let width = if wide {
        (available - ui.spacing().item_spacing.x) / 2.
    } else {
        available
    };
    let label_height = fields
        .iter()
        .map(|(label, _)| {
            ui.painter()
                .layout(
                    (*label).to_owned(),
                    eframe::egui::TextStyle::Body.resolve(ui.style()),
                    ui.visuals().text_color(),
                    width,
                )
                .size()
                .y
        })
        .fold(0_f32, f32::max);
    let layout = if wide {
        Layout::left_to_right(Align::Min)
    } else {
        Layout::top_down(Align::Min)
    };
    ui.with_layout(layout, |ui| {
        let mut cell = |label: &str, field| {
            ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(width);
                let caption = ui
                    .allocate_ui_with_layout(
                        vec2(width, label_height),
                        Layout::left_to_right(Align::Min),
                        |ui| {
                            ui.set_min_size(vec2(width, label_height));
                            ui.add(eframe::egui::Label::new(label).wrap())
                        },
                    )
                    .inner;
                numeric_field(ui, field, width).labelled_by(caption.id)
            })
            .inner
        };
        let [(first_label, first), (second_label, second)] = fields;
        [cell(first_label, first), cell(second_label, second)]
    })
    .inner
}

/// Keep source text editable at the panel width; retain each caller's editor policies.
pub(super) fn text_field(ui: &mut Ui, field: eframe::egui::TextEdit<'_>) -> Response {
    with_text_edit_style(ui, |ui| {
        ui.add_sized([ui.available_width().max(1.), FIELD_HEIGHT], field)
    })
}

pub(super) fn labelled_text_input(ui: &mut Ui, key: &str, value: &mut String) -> Response {
    let label = ui.label(super::localization::text(ui.ctx(), key));
    with_text_edit_style(ui, |ui| ui.text_edit_singleline(value)).labelled_by(label.id)
}

pub(super) fn numeric_field(ui: &mut Ui, field: DragValue<'_>, width: f32) -> Response {
    ui.scope(|ui| {
        numeric_surface(ui);
        ui.spacing_mut().button_padding.y = 3.;
        ui.spacing_mut().interact_size.y = FIELD_HEIGHT;
        ui.add_sized([width.max(1.), FIELD_HEIGHT], field)
    })
    .inner
}

pub(super) fn labelled_numeric_field(ui: &mut Ui, key: &str, field: DragValue<'_>) -> Response {
    ui.label(super::localization::text(ui.ctx(), key));
    numeric_field(ui, field, ui.available_width())
}

/// A bounded label/value row; callers retain every numeric editing policy.
pub(super) fn numeric_row(
    ui: &mut Ui,
    label: impl Into<eframe::egui::WidgetText>,
    field: DragValue<'_>,
) -> Response {
    let column = (ui.available_width() * 0.44).min(112.);
    numeric_row_in_column(ui, column, label, field)
}

/// `numeric_row` for a form that measured one label column for all its rows.
pub(super) fn numeric_row_in_column(
    ui: &mut Ui,
    column: f32,
    label: impl Into<eframe::egui::WidgetText>,
    field: DragValue<'_>,
) -> Response {
    use eframe::egui::{Align, Layout};
    let available = ui.available_width();
    let narrow = available < 280.;
    let label_width = if narrow { available } else { column };
    let field_width = if narrow {
        available
    } else {
        (available - label_width - ui.spacing().item_spacing.x).max(1.)
    };
    let layout = if narrow {
        Layout::top_down(Align::Min)
    } else {
        Layout::left_to_right(Align::Min)
    };
    ui.with_layout(layout, |ui| {
        label_cell(ui, label, label_width);
        numeric_field(ui, field, field_width)
    })
    .inner
}

/// Fixed allocation with left-aligned ink and a shared field baseline.
pub(super) fn label_cell(
    ui: &mut Ui,
    label: impl Into<eframe::egui::WidgetText>,
    width: f32,
) -> Response {
    use eframe::egui::{vec2, Align, Layout};
    // Let the child report its actual height: a wrapped label must reserve
    // both lines in the parent rather than overlap the following field row.
    ui.allocate_ui_with_layout(
        vec2(width, FIELD_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.set_min_height(FIELD_HEIGHT);
            ui.add(eframe::egui::Label::new(label).wrap())
        },
    )
    .inner
}

/// Quiet section hierarchy on the existing panel surface, without nested cards.
pub(super) fn section(ui: &mut Ui, key: &str) {
    ui.add_space(4.);
    section_title(ui, super::localization::text(ui.ctx(), key));
}

/// Section heading for callers that already resolved their own locale.
pub(super) fn section_title(ui: &mut Ui, title: impl Into<String>) -> Response {
    ui.label(super::typography::emphasis(ui, title))
}

/// `Button::selected` keeps the ordinary text ink; use the selection ink on its fill.
pub(super) fn selected_text(
    ui: &Ui,
    label: impl Into<String>,
    selected: bool,
) -> eframe::egui::RichText {
    let text = eframe::egui::RichText::new(label);
    if selected {
        text.color(ui.visuals().selection.stroke.color)
    } else {
        text
    }
}

/// Help text belonging to the control above it; wraps at the available width.
pub(super) fn note(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(eframe::egui::Label::new(eframe::egui::RichText::new(text).small()).wrap())
}

/// Give text fields, selectors and their adjacent commands the numeric-cell height.
pub(super) fn compact_fields(ui: &mut Ui) {
    ui.spacing_mut().interact_size.y = FIELD_HEIGHT;
    ui.spacing_mut().button_padding.y = 3.;
}

/// One label column for a whole form, measured from the active locale's captions.
pub(super) fn label_column_width(ui: &Ui, labels: &[&str]) -> f32 {
    let font = eframe::egui::TextStyle::Body.resolve(ui.style());
    let widest = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        })
        .fold(0_f32, f32::max);
    let limit = (ui.available_width() * 0.5).max(64.);
    (widest.ceil() + 2.).clamp(64., limit)
}

/// A caption in the shared label column followed by its control(s).
/// The closure receives the caption ID so callers can associate their field.
pub(super) fn field_row<R>(
    ui: &mut Ui,
    label_width: f32,
    label: &str,
    add_field: impl FnOnce(&mut Ui, egui::Id) -> R,
) -> R {
    ui.horizontal_top(|ui| {
        let caption = label_cell(ui, label, label_width);
        ui.vertical(|ui| add_field(ui, caption.id)).inner
    })
    .inner
}

/// A catalog entry is a selectable row, not a centered command button.
pub(super) fn catalog_row(ui: &mut Ui, selected: bool, label: &str, width: f32) -> Response {
    use eframe::egui::{vec2, Align, Layout, SelectableLabel, TextWrapMode};
    ui.allocate_ui_with_layout(
        vec2(width.max(1.), 28.),
        Layout::top_down(Align::Min).with_cross_justify(true),
        |ui| {
            ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
            ui.spacing_mut().interact_size.y = 28.;
            ui.add(SelectableLabel::new(selected, label))
        },
    )
    .inner
}

/// A real status wraps at its natural height; absent status consumes no space.
#[derive(Clone, Copy)]
pub(super) enum FeedbackTone {
    Information,
    Success,
    Warning,
    Error,
}

pub(super) fn feedback(ui: &mut Ui, key: Option<&str>, tone: FeedbackTone) {
    let Some(key) = key else {
        return;
    };
    let color = match tone {
        FeedbackTone::Information => ui.visuals().text_color(),
        FeedbackTone::Success => ui.visuals().hyperlink_color,
        FeedbackTone::Warning => ui.visuals().warn_fg_color,
        FeedbackTone::Error => ui.visuals().error_fg_color,
    };
    ui.add(
        eframe::egui::Label::new(
            eframe::egui::RichText::new(super::localization::text(ui.ctx(), key)).color(color),
        )
        .wrap(),
    );
}

/// Keep exact diagnostics selectable without letting long evidence displace actions.
pub(super) fn exact_detail_body(ui: &mut Ui, id: impl std::hash::Hash, detail: &str) {
    eframe::egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(160.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add(eframe::egui::Label::new(detail).selectable(true).wrap());
        });
}

/// One toolbar line above a view: every caption, selector, slider and button
/// shares the height of a button and one centre line, with even gaps. Groups
/// are separated by the caller with `ui.separator()`; a narrow view wraps
/// whole controls onto the next line.
pub(super) fn toolbar_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        let row = action_height(ui);
        ui.spacing_mut().interact_size.y = row;
        ui.spacing_mut().item_spacing = egui::vec2(8., 6.);
        ui.spacing_mut().slider_width = 96.;
        let inner = ui.horizontal_wrapped(add).inner;
        // Air below the line, whatever spacing the host column uses.
        ui.add_space(TOOLBAR_ROW_GAP);
        inner
    })
    .inner
}

/// Space under each toolbar line, and between a status line and the first.
pub(super) const TOOLBAR_ROW_GAP: f32 = 8.;

/// A percentage slider for a toolbar line: a slim track with its value
/// beside it, so the handle does not grow with the height of the buttons.
pub(super) fn toolbar_percent(ui: &mut Ui, value: &mut f32, enabled: bool) -> Response {
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = 18.;
            ui.add_enabled(
                enabled,
                egui::Slider::new(value, 0.0..=100.0).show_value(false),
            )
        })
        .inner;
    let text = format!("{:.0}%", *value);
    let width = egui::WidgetText::from("100%")
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x
        .ceil();
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.spacing().interact_size.y),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if enabled {
                ui.label(text)
            } else {
                ui.weak(text)
            }
        },
    );
    response
}

/// Semantic error first; exact backend evidence remains available on demand.
pub(super) fn error_details(ui: &mut Ui, summary_key: &str, detail: &str) {
    ui.colored_label(
        ui.visuals().error_fg_color,
        super::localization::text(ui.ctx(), summary_key),
    );
    exact_details(ui, summary_key, detail);
}

/// The collapsed exact backend evidence under a summary the caller already showed.
pub(super) fn exact_details(ui: &mut Ui, salt: &str, detail: &str) {
    eframe::egui::CollapsingHeader::new(super::localization::text(ui.ctx(), "generator.details"))
        .id_salt(("generator-error-details", salt))
        .show(ui, |ui| {
            exact_detail_body(ui, ("generator-exact-body", salt), detail);
        });
}

/// The common width of the file export windows.
pub(super) const EXPORT_WINDOW_WIDTH: f32 = 400.;

/// What a file export shows while it runs, whatever the format: title, the
/// current step, any real count the caller adds, and Cancel in the shared
/// footer. The caller owns the host window and the job. True on Cancel.
pub(super) fn export_waiting(
    ui: &mut Ui,
    title: &str,
    step_key: &str,
    can_cancel: bool,
    count: impl FnOnce(&mut Ui),
) -> bool {
    ui.set_width(EXPORT_WINDOW_WIDTH);
    ui.heading(title);
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(super::localization::text(ui.ctx(), step_key));
    });
    count(ui);
    ui.add_enabled_ui(can_cancel, |ui| {
        let cancel = super::localization::text(ui.ctx(), "cancel");
        super::editor_footer::EditorFooter::below(ui, |footer, ui| footer.dismiss(ui, &cancel))
    })
    .inner
}

/// The failure window shared by the file exports: centred, the next step
/// first, exact evidence collapsed and Close in the shared footer. True on
/// Close.
pub(super) fn export_failure_window(
    ctx: &egui::Context,
    id: &str,
    title_key: &str,
    help_key: &str,
    detail: &str,
) -> bool {
    let mut close = false;
    egui::Window::new(super::localization::text(ctx, title_key))
        .id(egui::Id::new(id))
        .frame(review_window_frame(ctx))
        // The title sits where the waiting windows put it.
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.screen_rect().center())
        .show(ctx, |ui| {
            ui.set_width(EXPORT_WINDOW_WIDTH);
            ui.heading(super::localization::text(ctx, title_key));
            ui.add_space(4.);
            ui.label(super::localization::text(ctx, help_key));
            exact_details(ui, id, detail);
            let label = super::localization::text(ctx, "close");
            close = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                footer.dismiss(ui, &label)
            });
        });
    close
}

#[cfg(test)]
pub(super) fn selection_is_painted(
    shapes: &[egui::epaint::ClippedShape],
    highlight: Color32,
) -> bool {
    shapes.iter().any(|entry| {
        let egui::Shape::Text(text) = &entry.shape else {
            return false;
        };
        text.galley.rows.iter().any(|row| {
            row.visuals
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color == highlight)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn symbolic_actions_keep_localized_accessible_names_when_disabled() {
        use crate::app::localization::{self, UiLocale};
        let keys = [
            "workspace.add_page",
            "workspace.new_job",
            "chat.clear_symbol",
            "variable.previous_item",
            "variable.next_item",
            "machine.gcode_tools",
        ];
        for locale in [UiLocale::Italian, UiLocale::English] {
            for enabled in [true, false] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                localization::set_locale(&ctx, locale);
                let output = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        for key in keys {
                            let action = ui.add_enabled(enabled, egui::Button::new("+"));
                            describe_button(action, localization::text(ctx, key));
                        }
                    });
                });
                let update = output.platform_output.accesskit_update.unwrap();
                for key in keys {
                    let label = localization::text(&ctx, key);
                    assert_ne!(
                        label,
                        localization::text_for(
                            if locale == UiLocale::Italian {
                                UiLocale::English
                            } else {
                                UiLocale::Italian
                            },
                            key
                        )
                    );
                    assert!(
                        update.nodes.iter().any(|(_, node)| {
                            node.label() == Some(label.as_str()) && node.is_disabled() != enabled
                        }),
                        "{label}"
                    );
                }
            }
        }
    }

    #[test]
    fn field_rows_share_one_label_column_wide_enough_for_every_caption() {
        let ctx = egui::Context::default();
        let mut lefts = Vec::new();
        let mut captions = Vec::new();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let labels = ["Speed", "Displayed decimal places"];
                let width = label_column_width(ui, &labels);
                for label in labels {
                    let (caption, field) = field_row(ui, width, label, |ui, caption| {
                        (caption, ui.label("value").rect)
                    });
                    captions.push(ui.ctx().read_response(caption).unwrap().rect);
                    lefts.push(field.left());
                }
            });
        });
        assert_eq!(lefts.len(), 2);
        assert!((lefts[0] - lefts[1]).abs() < 0.5, "{lefts:?}");
        // A caption that fits its column stays on one line of the field height.
        assert!(captions.iter().all(|rect| rect.height() <= FIELD_HEIGHT));
        assert!(captions.iter().all(|rect| rect.right() <= lefts[0]));
    }

    #[test]
    fn responsive_pairs_keep_fields_aligned_disjoint_and_inside_sidebar_342() {
        for width in [204., 280., 354., 440.] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                super::super::typography::configure(&ctx);
                let mut x: f64 = 12.3456789012345;
                let mut y: f64 = -98.7654321098765;
                let original = [x.to_bits(), y.to_bits()];
                for labels in [
                    ["X", "Y"],
                    ["Horizontal spacing between copies", "Y"],
                    ["Spaziatura orizzontale tra le copie", "Passo verticale"],
                ] {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1024., 768.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::SidePanel::right("pair-fixture")
                                .exact_width(width)
                                .frame(egui::Frame::NONE)
                                .show(ctx, |ui| {
                                    let left = ui.cursor().left();
                                    let [first, second] = numeric_pair(
                                        ui,
                                        [
                                            (labels[0], DragValue::new(&mut x)),
                                            (labels[1], DragValue::new(&mut y)),
                                        ],
                                    );
                                    for rect in [first.rect, second.rect] {
                                        assert!(
                                            rect.left() >= left - 0.5
                                                && rect.right() <= left + width + 0.5,
                                            "{width}: {rect:?}"
                                        );
                                        assert!((rect.height() - FIELD_HEIGHT).abs() < 0.5);
                                    }
                                    assert!(!first.rect.intersects(second.rect));
                                    if width >= 300. {
                                        assert!((first.rect.top() - second.rect.top()).abs() < 0.5);
                                    } else {
                                        assert!(second.rect.top() >= first.rect.bottom());
                                    }
                                    let next =
                                        numeric_row(ui, "Next / Seguente", DragValue::new(&mut x));
                                    assert!(
                                        next.rect.top()
                                            >= first.rect.bottom().max(second.rect.bottom())
                                    );
                                });
                        },
                    );
                    assert_eq!([x.to_bits(), y.to_bits()], original);
                }
            }
        }
    }

    #[test]
    fn styled_text_field_keeps_its_identity_and_paints_focus_and_selection() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let mut visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            visuals.selection.stroke = egui::Stroke::new(1., Color32::GOLD);
            let surface = visuals.extreme_bg_color;
            let resting = visuals.widgets.inactive.bg_stroke;
            ctx.set_visuals(visuals);
            let original = "Caffè 000001";
            let mut value = original.to_owned();
            let mut frame = |styled, events| {
                let mut response = None;
                let output = ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let surrounding = ui.visuals().selection;
                            let editor = egui::TextEdit::singleline(&mut value);
                            response = Some(if styled {
                                text_field(ui, editor)
                            } else {
                                ui.add_sized([ui.available_width().max(1.), FIELD_HEIGHT], editor)
                            });
                            assert_eq!(ui.visuals().selection, surrounding);
                        });
                    },
                );
                (response.unwrap(), output.shapes)
            };
            let (baseline, _) = frame(false, Vec::new());
            ctx.memory_mut(|memory| memory.request_focus(baseline.id));
            let (focused, shapes) = frame(
                true,
                vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
            );
            assert_eq!(focused.id, baseline.id);
            assert_eq!(focused.rect, baseline.rect);
            let (highlight, color) = if dark {
                (super::super::ui::DARK_ACTIVE_FILL, Color32::WHITE)
            } else {
                (LIGHT_TEXT_SELECTION_FILL, LIGHT_CONTROL_BLUE)
            };
            let focus_stroke = egui::Stroke::new(1., color);
            let paints_frame = |shapes: &[egui::epaint::ClippedShape], stroke| {
                shapes.iter().any(|entry| {
                    matches!(&entry.shape, egui::Shape::Rect(shape)
                        if shape.fill == surface
                            && shape.stroke == stroke
                            && shape.rect.contains_rect(baseline.rect))
                })
            };
            assert!(focused.has_focus());
            assert!(paints_frame(&shapes, focus_stroke));
            assert!(selection_is_painted(&shapes, highlight));

            focused.surrender_focus();
            let (idle, shapes) = frame(true, Vec::new());
            assert!(!idle.has_focus());
            assert!(!paints_frame(&shapes, focus_stroke));
            assert!(paints_frame(&shapes, resting));
            assert_eq!(value, original);
        }
    }

    #[test]
    fn large_literal_input_keeps_following_actions_visible_without_truncation() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let original = "Caffè\t00000001\t=literal\n".repeat(50_000);
            let mut value = original.clone();
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(600.);
                            bounded_multiline(
                                ui,
                                "large-literal",
                                150.,
                                egui::TextEdit::multiline(&mut value)
                                    .desired_rows(7)
                                    .desired_width(580.),
                            );
                            let action = ui.button("Read and confirm data");
                            assert!(
                                action.rect.bottom() < 220.,
                                "large input displaced the action: {:?}",
                                action.rect
                            );
                            assert!(ui.clip_rect().contains_rect(action.rect));
                        });
                    },
                );
                assert_eq!(value, original);
            }
        }
    }

    #[test]
    fn dialog_gutter_keeps_action_focus_paint_inside_frame_at_both_scales() {
        for dark in [false, true] {
            for scale in [1., 2.] {
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(scale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            let response = egui::Modal::new(egui::Id::new("gutter-regression"))
                                .frame(dialog_frame(ctx))
                                .show(ctx, |ui| {
                                    ui.set_width(600.);
                                    let top = ui.button("First control").rect;
                                    ui.add_space(200.);
                                    let bottom =
                                        ui.button("Applica impostazioni / Apply settings").rect;
                                    (top, bottom)
                                });
                            for rect in [response.inner.0, response.inner.1] {
                                assert!(response
                                    .response
                                    .rect
                                    .contains_rect(rect.expand(FOCUS_CLEARANCE)));
                                assert!(
                                    rect.left() - response.response.rect.left()
                                        >= f32::from(DIALOG_GUTTER)
                                );
                            }
                        },
                    );
                }
            }
        }
    }

    #[test]
    fn long_exact_diagnostics_are_bounded_in_both_themes() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let detail =
                "Exact diagnostic: coordinates, failure and recovery remain intact.\n".repeat(300);
            let original = detail.clone();
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(300.0);
                        let before = ui.cursor().top();
                        exact_detail_body(ui, "long-diagnostic", &detail);
                        assert!(ui.cursor().top() - before <= 170.0);
                        assert!(ui.button("Apply").rect.bottom() < 250.0);
                    });
                });
            }
            assert_eq!(detail, original);
        }
    }

    #[test]
    fn absent_feedback_allocates_nothing_and_real_feedback_wraps() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(260.);
                let before = ui.cursor().top();
                feedback(ui, None, FeedbackTone::Information);
                assert_eq!(before, ui.cursor().top());
                feedback(
                    ui,
                    Some("lab.results.select_pending"),
                    FeedbackTone::Warning,
                );
                assert!(ui.cursor().top() > before + ui.text_style_height(&egui::TextStyle::Body));
            });
        });
    }

    #[test]
    fn wrapped_labels_reserve_height_before_the_following_row() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut value = 12.345678901;
        let original = value;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(280.);
                let start = ui.cursor().top();
                let line = ui.text_style_height(&egui::TextStyle::Body);
                let first =
                    numeric_row(ui, "Larghezza taglio misurata", DragValue::new(&mut value));
                let next = numeric_row(ui, "Margine pagina", DragValue::new(&mut value));
                assert!((next.rect.left() - first.rect.left()).abs() < 0.1);
                assert!(
                    next.rect.top() >= start + 2. * line,
                    "wrapped label must finish before the next row: {next:?}"
                );
            });
        });
        assert_eq!(value, original);
    }

    #[test]
    fn bounded_rows_preserve_precise_values_and_allow_dragging() {
        for width in [280., 320., 400.] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                super::super::typography::configure(&ctx);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut style = (*ctx.style()).clone();
                style.spacing.button_padding.y = 7.;
                ctx.set_style(style);
                let mut value = 12.34567890123;
                let original = value;
                let mut field_rect = egui::Rect::NOTHING;
                let mut render = |events, time, value: &mut f64| {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1710., 1017.),
                            )),
                            events,
                            time: Some(time),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::SidePanel::right("parameters")
                                .exact_width(width)
                                .show(ctx, |ui| {
                                    let right = ui.max_rect().right();
                                    let response = numeric_row(
                                        ui,
                                        "Spaziatura orizzontale",
                                        DragValue::new(value)
                                            .speed(0.1)
                                            .fixed_decimals(2)
                                            .suffix(" mm"),
                                    );
                                    field_rect = response.rect;
                                    assert!(
                                        field_rect.right() <= right + 0.5,
                                        "{field_rect:?} exceeds {right}"
                                    );
                                    assert!(field_rect.width() >= 90.);
                                    assert!(
                                        field_rect.height() <= FIELD_HEIGHT + 0.1,
                                        "{field_rect:?}"
                                    );
                                    assert!(ui.min_rect().right() <= right + 0.5);
                                });
                        },
                    );
                    field_rect
                };
                let mut rect = render(vec![], 1., &mut value);
                for _ in 0..3 {
                    rect = render(vec![], 1.1, &mut value);
                }
                assert_eq!(
                    value, original,
                    "drawing two decimals must not round the model"
                );
                let p = rect.center();
                let pointer = |pos, pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                render(
                    vec![egui::Event::PointerMoved(p), pointer(p, true)],
                    2.,
                    &mut value,
                );
                render(
                    vec![egui::Event::PointerMoved(p + egui::vec2(32., 0.))],
                    2.1,
                    &mut value,
                );
                render(
                    vec![pointer(p + egui::vec2(32., 0.), false)],
                    2.2,
                    &mut value,
                );
                assert!(
                    value > original && value < original + 10.,
                    "drag must remain usable: {value}"
                );
            }
        }
    }

    #[test]
    fn rendering_keeps_exact_values_and_caller_clamping_policy() {
        for decimals in [0, 2, 6] {
            let ctx = egui::Context::default();
            let mut value = 12.34567890123;
            let before = value;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = labelled_numeric_field(
                        ui,
                        "common.width",
                        DragValue::new(&mut value)
                            .range(0.0..=10.0)
                            .clamp_existing_to_range(false)
                            .fixed_decimals(decimals),
                    );
                    assert!(!response.changed());
                    assert!(response.rect.height() >= FIELD_HEIGHT);
                });
            });
            assert_eq!(value, before);
        }
    }
}
