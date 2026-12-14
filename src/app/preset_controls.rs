//! Shared named-preset controls for editor drafts.
//!
//! The widget mutates only the supplied draft and Preferences value. The owning
//! editor decides when an updated Preferences value is written atomically.

use crate::preferences::{LanguagePreference, PreferenceError, Preferences};
use eframe::egui;
#[cfg(test)]
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::Path;

mod file_exchange;

#[cfg(test)]
pub(super) use file_exchange::assert_file_round_trip;
pub(super) use file_exchange::review_file_outcome;
use file_exchange::FileOutcome;

pub(super) const PRESET_SELECTOR_WIDTH: f32 = 180.;
/// Width of the single-control presentation when the host sets none.
pub(super) const PRESET_MENU_WIDTH: f32 = 190.;
/// The list is at least this wide so commands and the name form fit.
const PRESET_MENU_LIST_WIDTH: f32 = 240.;
/// Only the preset names scroll; the commands stay in view.
const PRESET_MENU_NAMES_HEIGHT: f32 = 230.;
/// In a short window the names give up height down to this, about two rows.
const PRESET_MENU_NAMES_MIN_HEIGHT: f32 = 72.;
/// Frame and window edges around the list.
const PRESET_MENU_SCREEN_MARGIN: f32 = 24.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NameAction {
    Save,
    Rename,
    Duplicate,
}

#[derive(Default)]
pub(super) struct PresetControlsState {
    selected: String,
    name_action: Option<NameAction>,
    name_draft: String,
    name_focus_pending: bool,
    inline_name: bool,
    caption_width: Option<f32>,
    selector_width: Option<f32>,
    error: Option<String>,
    /// One selector whose list also holds the commands.
    menu: bool,
    /// The draft as the host presented it right after the selected preset
    /// was loaded, saved or updated; a different draft is "modified".
    baseline: Option<Vec<u8>>,
    baseline_pending: bool,
    /// Open the list on the next frame, for the diagnostic bridge.
    reveal: bool,
    /// What the last file command did; the open list shows it until dismissed.
    file_outcome: Option<FileOutcome>,
    /// Measured height of everything in the list except the preset names.
    list_rest_height: Option<f32>,
    /// Stands in for the system file window, which tests never open.
    #[cfg(test)]
    chosen_file: Option<std::path::PathBuf>,
}

impl PresetControlsState {
    /// Place the caption in the host form's label column, left-aligned.
    pub(super) fn set_caption_width(&mut self, width: Option<f32>) {
        self.caption_width = width;
    }

    /// Give the selector the host form's field width instead of the default.
    pub(super) fn set_selector_width(&mut self, width: Option<f32>) {
        self.selector_width = width;
    }

    /// The single-control presentation: one selector, commands in its list.
    pub(super) fn menu() -> Self {
        Self {
            menu: true,
            ..Default::default()
        }
    }

    /// Open the list of the single-control presentation without a pointer.
    pub(super) fn reveal(&mut self) {
        self.reveal = true;
    }

    /// Take the next presented draft as what the selected preset holds.
    fn rebase(&mut self) {
        self.baseline = None;
        self.baseline_pending = !self.selected.is_empty();
    }

    /// The previous header presentation; no editor uses it since 695 and it
    /// goes away with the remaining hosts' migration.
    #[cfg(test)]
    pub(super) fn for_header() -> Self {
        Self {
            inline_name: true,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum PresetEvent {
    #[default]
    None,
    Loaded,
    PreferencesChanged,
}

/// Persist a preset mutation transactionally. If disk admission fails, restore
/// the exact in-memory Preferences value the editor had before the UI action.
pub(super) fn persist_preset_event(
    path: &Path,
    before: Preferences,
    preferences: &mut Preferences,
    event: PresetEvent,
) -> Result<(), PreferenceError> {
    if event != PresetEvent::PreferencesChanged {
        return Ok(());
    }
    if let Err(error) = crate::preferences::save_preferences_atomic(path, preferences) {
        *preferences = before;
        return Err(error);
    }
    Ok(())
}

/// Keep preset persistence feedback local; it must not overwrite geometry errors.
pub(super) fn persist_preset_controls(
    path: &Path,
    before: Preferences,
    preferences: &mut Preferences,
    event: PresetEvent,
    state: &mut PresetControlsState,
) {
    if event != PresetEvent::PreferencesChanged {
        return;
    }
    state.error = persist_preset_event(path, before, preferences, event)
        .err()
        .map(|e| e.to_string());
    if state.error.is_some() {
        // The store was restored: an import report would no longer be true.
        state.file_outcome = None;
    }
}

#[cfg(test)]
fn show_preset_controls<T>(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    preferences: &mut Preferences,
    namespace: &str,
    draft: &mut T,
    state: &mut PresetControlsState,
) -> PresetEvent
where
    T: Clone + Serialize + DeserializeOwned,
{
    show_preset_controls_with_loader(
        ui,
        language,
        preferences,
        namespace,
        draft,
        state,
        |preferences, namespace, name| preferences.load_preset(namespace, name),
    )
}

pub(super) fn show_preset_controls_with_loader<T, F>(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    preferences: &mut Preferences,
    namespace: &str,
    draft: &mut T,
    state: &mut PresetControlsState,
    load: F,
) -> PresetEvent
where
    T: Clone + Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    show_preset_controls_with_row_tail(
        ui,
        language,
        preferences,
        namespace,
        draft,
        state,
        (load, None::<fn(&mut egui::Ui)>),
    )
    .0
}

pub(super) fn show_preset_controls_with_row_tail<T, F, R>(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    preferences: &mut Preferences,
    namespace: &str,
    draft: &mut T,
    state: &mut PresetControlsState,
    (load, row_tail): (F, Option<impl FnOnce(&mut egui::Ui) -> R>),
) -> (PresetEvent, Option<R>)
where
    T: Clone + Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    if state.menu {
        return show_preset_menu(
            ui,
            language,
            preferences,
            namespace,
            draft,
            state,
            load,
            row_tail,
        );
    }
    ui.push_id(("editor-preset-controls", namespace), |ui| {
        ui.vertical(|ui| {
            let mut event = PresetEvent::None;
            let names = match preferences.preset_names(namespace) {
                Ok(names) => names.into_iter().map(str::to_owned).collect::<Vec<_>>(),
                Err(error) => {
                    state.error = Some(error.to_string());
                    Vec::new()
                }
            };
            if !state.selected.is_empty()
                && !names
                    .iter()
                    .any(|name| state.selected.eq_ignore_ascii_case(name))
            {
                state.selected.clear();
            }
            let compact = state.inline_name && ui.available_width() < 365.;
            let mut confirm = false;
            let mut cancel = false;
            let inline_name = state.inline_name;
            let controls = |ui: &mut egui::Ui| {
                let original_wrap = ui.style().wrap_mode;
                if row_tail.is_some() {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                }
                let caption = match state.caption_width {
                    Some(width) => {
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, ui.spacing().interact_size.y),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_width(width);
                                ui.label(tr(language, "preset"))
                            },
                        )
                        .inner
                    }
                    None => ui.label(tr(language, "preset")),
                }
                .on_hover_text(tr(language, "preset_storage_note"));
                let selector_width = if state.inline_name {
                    let actions_width = if compact { 72. } else { 174. };
                    (ui.available_size_before_wrap().x
                        - actions_width
                        - 2. * ui.spacing().item_spacing.x)
                        .clamp(56., PRESET_SELECTOR_WIDTH)
                } else {
                    ui.available_width()
                        .clamp(80., state.selector_width.unwrap_or(PRESET_SELECTOR_WIDTH))
                };
                if let Some(action) = state.name_action.filter(|_| state.inline_name) {
                    let field =
                        preset_name_field(ui, language, state, action, selector_width, caption.id);
                    if field.changed() {
                        state.error = None;
                    }
                    if let Some(error) = &state.error {
                        ui.ctx().accesskit_node_builder(field.id, |node| {
                            node.set_description(error.as_str())
                        });
                    }
                    let save_label = tr(language, "preset_confirm");
                    let cancel_label = tr(language, "preset_cancel");
                    let (save, discard) = if compact {
                        (
                            super::icons::compact_button(ui, "action-save", &save_label, true),
                            super::icons::compact_button(ui, "close", &cancel_label, true),
                        )
                    } else {
                        (ui.button(save_label), ui.button(cancel_label))
                    };
                    cancel = discard.clicked()
                        || (ui.is_enabled()
                            && ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            }));
                    confirm = save.clicked()
                        || (ui.is_enabled()
                            && field.lost_focus()
                            && ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                            }));
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(egui::Id::new(("preset-name-test", namespace)), field.rect);
                    });
                    return row_tail.map(|show| show(ui));
                }
                let visible_value = if state.selected.is_empty() {
                    tr(language, "preset_custom")
                } else {
                    state.selected.clone()
                };
                let selector = egui::ComboBox::from_id_salt(("preset-select", namespace))
                    .width(selector_width)
                    .truncate()
                    .selected_text(visible_value.as_str());
                let selector = ui
                    .scope(|ui| {
                        if inline_name {
                            // ComboBox::width is a minimum. Bound the child as well
                            // so a long selected name leaves room for both actions.
                            ui.set_width(selector_width);
                        }
                        super::form_controls::outline_editable_controls(ui);
                        selector
                            .show_ui(ui, |ui| {
                                ui.set_max_width(ui.available_width());
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                if ui
                                    .selectable_label(
                                        state.selected.is_empty(),
                                        tr(language, "preset_custom"),
                                    )
                                    .clicked()
                                {
                                    state.selected.clear();
                                    ui.memory_mut(|memory| memory.close_popup());
                                    ui.ctx().request_repaint();
                                }
                                for name in &names {
                                    if ui
                                        .selectable_label(
                                            state.selected.eq_ignore_ascii_case(name),
                                            name,
                                        )
                                        .clicked()
                                    {
                                        event = load_selected(
                                            preferences,
                                            namespace,
                                            name,
                                            draft,
                                            state,
                                            &load,
                                        );
                                        ui.memory_mut(|memory| memory.close_popup());
                                        ui.ctx().request_repaint();
                                    }
                                }
                            })
                            .response
                    })
                    .inner;
                let selector =
                    super::form_controls::describe_combo(selector, caption.id, &visible_value);
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(
                        egui::Id::new(("preset-row-test", namespace)),
                        (caption.rect, selector.rect),
                    );
                });
                selector.on_hover_text(visible_value);
                let save_label = tr(language, "preset_save_as");
                let save = if compact {
                    super::icons::compact_button(ui, "action-save", &save_label, true)
                } else {
                    ui.button(save_label)
                };
                if save.clicked() {
                    state.name_action = Some(NameAction::Save);
                    state.name_focus_pending = true;
                    state.name_draft.clear();
                }
                let mut show_manage_actions = |ui: &mut egui::Ui| {
                    let mut chosen = None;
                    let selected = !state.selected.is_empty();
                    if ui
                        .add_enabled(selected, egui::Button::new(tr(language, "preset_update")))
                        .clicked()
                    {
                        event = preference_result(
                            save_validated(
                                preferences,
                                namespace,
                                &state.selected,
                                draft,
                                &load,
                                true,
                            ),
                            state,
                        );
                        chosen = Some(());
                    }
                    if ui
                        .add_enabled(selected, egui::Button::new(tr(language, "preset_rename")))
                        .clicked()
                    {
                        state.name_action = Some(NameAction::Rename);
                        state.name_focus_pending = true;
                        state.name_draft = state.selected.clone();
                        chosen = Some(());
                    }
                    if ui
                        .add_enabled(
                            selected,
                            egui::Button::new(tr(language, "preset_duplicate")),
                        )
                        .clicked()
                    {
                        state.name_action = Some(NameAction::Duplicate);
                        state.name_focus_pending = true;
                        state.name_draft.clear();
                        chosen = Some(());
                    }
                    ui.separator();
                    if ui
                        .add_enabled(selected, egui::Button::new(tr(language, "preset_delete")))
                        .clicked()
                    {
                        event = preference_result(
                            preferences.delete_preset(namespace, &state.selected),
                            state,
                        );
                        if event == PresetEvent::PreferencesChanged {
                            state.selected.clear();
                        }
                        chosen = Some(());
                    }
                    chosen
                };
                let label = tr(language, "preset_manage");
                let manage = if row_tail.is_some() {
                    super::form_controls::editor_action_menu(ui, label, true, show_manage_actions).0
                } else {
                    let menu_label = if compact { "⋯" } else { &label };
                    let response = ui
                        .menu_button(menu_label, |ui| {
                            ui.style_mut().wrap_mode = original_wrap;
                            if show_manage_actions(ui).is_some() {
                                ui.close_menu();
                            }
                        })
                        .response;
                    if compact {
                        response.ctx.accesskit_node_builder(response.id, |node| {
                            node.set_label(label.as_str())
                        });
                        response.on_hover_text(label)
                    } else {
                        response
                    }
                };
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new(("preset-manage-test", namespace)), manage.id);
                    data.insert_temp(
                        egui::Id::new(("preset-actions-test", namespace)),
                        (save.rect, manage.rect),
                    );
                });
                let _ = manage;
                row_tail.map(|show| show(ui))
            };
            let row = if inline_name {
                ui.horizontal(controls)
            } else {
                ui.horizontal_wrapped(controls)
            };

            if let Some(action) = state.name_action {
                if !state.inline_name {
                    ui.vertical(|ui| {
                        let label = ui.label(tr(language, preset_name_key(action)));
                        let response = preset_name_field(
                            ui,
                            language,
                            state,
                            action,
                            ui.available_width(),
                            label.id,
                        );
                        let (save, discard) = ui
                            .horizontal(|ui| {
                                (
                                    ui.button(tr(language, "preset_confirm")).clicked(),
                                    ui.button(tr(language, "preset_cancel")).clicked(),
                                )
                            })
                            .inner;
                        cancel = discard;
                        confirm = save
                            || (response.lost_focus()
                                && ui.input(|input| input.key_pressed(egui::Key::Enter)));
                    });
                }
                if confirm {
                    let name = state.name_draft.trim().to_owned();
                    let result = match action {
                        NameAction::Save => {
                            save_validated(preferences, namespace, &name, draft, &load, false)
                        }
                        NameAction::Rename => {
                            preferences.rename_preset(namespace, &state.selected, &name)
                        }
                        NameAction::Duplicate => duplicate_selected(
                            preferences,
                            namespace,
                            &state.selected,
                            &name,
                            &load,
                        ),
                    };
                    event = preference_result(result, state);
                    if event == PresetEvent::PreferencesChanged {
                        state.selected = name;
                        state.name_action = None;
                        state.name_draft.clear();
                    } else if inline_name {
                        state.name_focus_pending = true;
                    }
                }
                if cancel {
                    state.name_action = None;
                    state.name_draft.clear();
                    if inline_name {
                        state.error = None;
                    }
                }
            }
            if let Some(error) = &state.error {
                if inline_name && state.name_action.is_some() {
                    if ui.is_enabled() {
                        egui::show_tooltip_for(
                            ui.ctx(),
                            row.response.layer_id,
                            row.response.id.with("name-error"),
                            &row.response.rect,
                            |ui| {
                                ui.set_max_width(330.);
                                ui.colored_label(
                                    ui.visuals().error_fg_color,
                                    tr(language, "preset.notice.failed"),
                                );
                                ui.label(error);
                            },
                        );
                    }
                } else {
                    show_preset_error(ui, error);
                }
            }
            (event, row.inner)
        })
        .inner
    })
    .inner
}

/// The single-control presentation. The selector shows the preset in use,
/// with a dot when the draft no longer matches it; its list holds the presets,
/// the preset commands and, after a separator, the host's own entries.
#[allow(clippy::too_many_arguments)]
fn show_preset_menu<T, F, R>(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    preferences: &mut Preferences,
    namespace: &str,
    draft: &mut T,
    state: &mut PresetControlsState,
    load: F,
    host_entries: Option<impl FnOnce(&mut egui::Ui) -> R>,
) -> (PresetEvent, Option<R>)
where
    T: Clone + Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    ui.push_id(("editor-preset-menu", namespace), |ui| {
        ui.vertical(|ui| {
            let mut event = PresetEvent::None;
            let mut host_result = None;
            let names = match preferences.preset_names(namespace) {
                Ok(names) => names.into_iter().map(str::to_owned).collect::<Vec<_>>(),
                Err(error) => {
                    state.error = Some(error.to_string());
                    Vec::new()
                }
            };
            if !state.selected.is_empty()
                && !names
                    .iter()
                    .any(|name| state.selected.eq_ignore_ascii_case(name))
            {
                state.selected.clear();
            }
            if state.selected.is_empty() {
                state.baseline = None;
                state.baseline_pending = false;
            }
            // One serialization of the draft per frame; the stored preset is
            // never re-read for this comparison.
            let current = (!state.selected.is_empty())
                .then(|| serde_json::to_vec(draft).ok())
                .flatten();
            if state.baseline_pending {
                state.baseline = current.clone();
                state.baseline_pending = false;
            }
            let modified = matches!((&state.baseline, &current), (Some(a), Some(b)) if a != b);
            let visible = if state.selected.is_empty() {
                // Without a caption beside it the control names itself.
                tr(
                    language,
                    if state.caption_width.is_some() {
                        "preset_custom"
                    } else {
                        "preset"
                    },
                )
            } else if modified {
                format!("• {}", state.selected)
            } else {
                state.selected.clone()
            };
            let mut close = false;
            let row = ui.horizontal(|ui| {
                let caption = state.caption_width.map(|width| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, ui.spacing().interact_size.y),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(width);
                            ui.label(tr(language, "preset"))
                        },
                    )
                    .inner
                });
                let width = state
                    .selector_width
                    .unwrap_or(PRESET_MENU_WIDTH)
                    .min(ui.available_width())
                    .max(80.);
                let popup = ui.make_persistent_id(("preset-menu-list", namespace));
                let open = ui.memory(|memory| memory.is_popup_open(popup));
                let selector = ui
                    .scope(|ui| {
                        super::form_controls::outline_editable_controls(ui);
                        menu_button(ui, width, &visible, open)
                    })
                    .inner;
                if selector.clicked() {
                    ui.memory_mut(|memory| memory.toggle_popup(popup));
                }
                if std::mem::take(&mut state.reveal) {
                    ui.memory_mut(|memory| memory.open_popup(popup));
                    state.file_outcome = file_exchange::take_review(ui.ctx());
                }
                // A plain list below the control. Its area follows the rows it
                // holds, so it resizes when it turns into the name form and back;
                // only the preset names scroll.
                // A control in the right half of the window hangs its list from
                // its right edge, so the list does not run past its dialog.
                // A list under a wide selector shares its edges, frame included.
                let frame = egui::Frame::popup(ui.style()).total_margin().sum().x;
                let inner = PRESET_MENU_LIST_WIDTH.max(width - frame);
                let mut anchor = selector.clone();
                let list_width = inner + frame;
                if selector.rect.center().x > ui.ctx().screen_rect().center().x {
                    anchor.rect.min.x = (anchor.rect.max.x - list_width)
                        .max(ui.ctx().screen_rect().left())
                        .min(anchor.rect.min.x);
                }
                egui::popup::popup_below_widget(
                    ui,
                    popup,
                    &anchor,
                    egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        ui.set_min_width(PRESET_MENU_LIST_WIDTH);
                        ui.set_max_width(inner);
                        #[cfg(test)]
                        {
                            let content = ui.max_rect();
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new(("preset-menu-list-test", namespace)),
                                    content,
                                )
                            });
                        }
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        if let Some(action) = state.name_action {
                            let label = ui.label(tr(language, preset_name_key(action)));
                            let field = preset_name_field(
                                ui,
                                language,
                                state,
                                action,
                                ui.available_width(),
                                label.id,
                            );
                            if field.changed() {
                                state.error = None;
                            }
                            let (save, discard) = ui
                                .horizontal(|ui| {
                                    (
                                        ui.button(tr(language, "preset_confirm")).clicked(),
                                        ui.button(tr(language, "preset_cancel")).clicked(),
                                    )
                                })
                                .inner;
                            let entered = field.lost_focus()
                                && ui.input(|input| input.key_pressed(egui::Key::Enter));
                            if save || entered {
                                event = confirm_name(
                                    preferences,
                                    namespace,
                                    state,
                                    action,
                                    draft,
                                    &load,
                                );
                                if event == PresetEvent::PreferencesChanged {
                                    close = true;
                                } else {
                                    state.name_focus_pending = true;
                                }
                            } else if discard {
                                state.name_action = None;
                                state.name_draft.clear();
                                state.error = None;
                            }
                            if let Some(error) = &state.error {
                                show_preset_error(ui, error);
                            }
                            return;
                        }
                        if let Some(outcome) = &state.file_outcome {
                            file_exchange::show_outcome(ui, language, outcome);
                            if ui.button(tr(language, "preset_file.back")).clicked() {
                                state.file_outcome = None;
                                ui.ctx().request_repaint();
                            }
                            return;
                        }
                        if ui
                            .selectable_label(
                                state.selected.is_empty(),
                                tr(language, "preset_custom"),
                            )
                            .clicked()
                        {
                            state.selected.clear();
                            state.error = None;
                            close = true;
                        }
                        let names_height =
                            state
                                .list_rest_height
                                .map_or(PRESET_MENU_NAMES_HEIGHT, |rest| {
                                    (ui.ctx().screen_rect().height()
                                        - rest
                                        - PRESET_MENU_SCREEN_MARGIN)
                                        .clamp(
                                            PRESET_MENU_NAMES_MIN_HEIGHT,
                                            PRESET_MENU_NAMES_HEIGHT,
                                        )
                                });
                        let shown_names = egui::ScrollArea::vertical()
                            .id_salt("preset-menu-names")
                            .max_height(names_height)
                            .show(ui, |ui| {
                                for name in &names {
                                    if ui
                                        .selectable_label(
                                            state.selected.eq_ignore_ascii_case(name),
                                            name,
                                        )
                                        .clicked()
                                    {
                                        event = load_selected(
                                            preferences,
                                            namespace,
                                            name,
                                            draft,
                                            state,
                                            &load,
                                        );
                                        close = true;
                                    }
                                }
                            })
                            .inner_rect
                            .height();
                        ui.separator();
                        let selected = !state.selected.is_empty();
                        let command = |ui: &mut egui::Ui, key: &str, enabled: bool| {
                            ui.add_enabled(
                                enabled,
                                egui::SelectableLabel::new(false, tr(language, key)),
                            )
                            .clicked()
                        };
                        if command(ui, "preset_save_as", true) {
                            state.file_outcome = None;
                            state.name_action = Some(NameAction::Save);
                            state.name_focus_pending = true;
                            state.name_draft.clear();
                            state.error = None;
                        }
                        if command(ui, "preset_update", selected) {
                            event = preference_result(
                                save_validated(
                                    preferences,
                                    namespace,
                                    &state.selected,
                                    draft,
                                    &load,
                                    true,
                                ),
                                state,
                            );
                            close = event == PresetEvent::PreferencesChanged;
                            if close {
                                state.rebase();
                            }
                        }
                        if command(ui, "preset_rename", selected) {
                            state.name_action = Some(NameAction::Rename);
                            state.name_focus_pending = true;
                            state.name_draft = state.selected.clone();
                            state.error = None;
                        }
                        if command(ui, "preset_duplicate", selected) {
                            state.name_action = Some(NameAction::Duplicate);
                            state.name_focus_pending = true;
                            state.name_draft.clear();
                            state.error = None;
                        }
                        if command(ui, "preset_delete", selected) {
                            event = preference_result(
                                preferences.delete_preset(namespace, &state.selected),
                                state,
                            );
                            if event == PresetEvent::PreferencesChanged {
                                state.selected.clear();
                                close = true;
                            }
                        }
                        ui.separator();
                        if file_exchange::commands(
                            ui,
                            language,
                            preferences,
                            namespace,
                            state,
                            &load,
                            !names.is_empty(),
                        ) {
                            event = PresetEvent::PreferencesChanged;
                        }
                        if let Some(entries) = host_entries {
                            ui.separator();
                            host_result = Some(entries(ui));
                        }
                        if let Some(error) = &state.error {
                            show_preset_error(ui, error);
                        }
                        let rest = ui.min_rect().height() - shown_names;
                        if state
                            .list_rest_height
                            .is_none_or(|known| (known - rest).abs() > 0.5)
                        {
                            state.list_rest_height = Some(rest);
                            ui.ctx().request_repaint();
                        }
                    },
                );
                let selector = selector
                    .on_hover_text(if modified {
                        tr(language, "preset_modified")
                    } else {
                        tr(language, "preset_storage_note")
                    })
                    .tap(|selector| {
                        let name = tr(language, "preset");
                        match caption {
                            Some(caption) => {
                                super::form_controls::describe_combo(
                                    selector.clone(),
                                    caption.id,
                                    &visible,
                                );
                            }
                            None => {
                                selector.ctx.accesskit_node_builder(selector.id, |node| {
                                    node.set_label(name.as_str());
                                    node.set_value(visible.as_str());
                                });
                            }
                        }
                    });
                (selector, popup)
            });
            let (selector, popup) = row.inner;
            #[cfg(not(test))]
            let _ = selector;
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("preset-menu-test", namespace)),
                    (selector.id, selector.rect),
                );
            });
            if event == PresetEvent::Loaded {
                state.rebase();
            }
            if close {
                ui.memory_mut(|memory| memory.close_popup());
                ui.ctx().request_repaint();
            }
            let open = !close && ui.memory(|memory| memory.is_popup_open(popup));
            if !open {
                state.file_outcome = None;
                // The name form lives in the list: closing the list abandons it.
                if state.name_action.take().is_some() {
                    state.name_draft.clear();
                    state.error = None;
                }
                if let Some(error) = &state.error {
                    show_preset_error(ui, error);
                }
            }
            (event, host_result)
        })
        .inner
    })
    .inner
}

/// The closed control: a selector-shaped button with the value on the left
/// and the list arrow on the right.
fn menu_button(ui: &mut egui::Ui, width: f32, text: &str, open: bool) -> egui::Response {
    // Never shorter than the fields it sits above.
    let height = ui
        .spacing()
        .interact_size
        .y
        .max(super::form_controls::FIELD_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = if open {
            ui.visuals().widgets.open
        } else {
            *ui.style().interact(&response)
        };
        ui.painter().rect(
            rect.expand(visuals.expansion),
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let padding = ui.spacing().button_padding.x;
        let arrow = egui::Rect::from_center_size(
            egui::pos2(rect.right() - padding - 5., rect.center().y),
            egui::vec2(10., 6.),
        );
        ui.painter().add(egui::Shape::convex_polygon(
            vec![arrow.left_top(), arrow.right_top(), arrow.center_bottom()],
            visuals.fg_stroke.color,
            egui::Stroke::NONE,
        ));
        let galley = egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (arrow.left() - padding - rect.left() - padding).max(1.),
            egui::TextStyle::Button,
        );
        ui.painter().galley(
            egui::pos2(
                rect.left() + padding,
                rect.center().y - galley.size().y / 2.,
            ),
            galley,
            visuals.text_color(),
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, ui.is_enabled(), text)
    });
    response
}

/// Carry out a confirmed Save as, Rename or Duplicate.
fn confirm_name<T, F>(
    preferences: &mut Preferences,
    namespace: &str,
    state: &mut PresetControlsState,
    action: NameAction,
    draft: &T,
    load: &F,
) -> PresetEvent
where
    T: Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    let name = state.name_draft.trim().to_owned();
    let result = match action {
        NameAction::Save => save_validated(preferences, namespace, &name, draft, load, false),
        NameAction::Rename => preferences.rename_preset(namespace, &state.selected, &name),
        NameAction::Duplicate => {
            duplicate_selected(preferences, namespace, &state.selected, &name, load)
        }
    };
    let event = preference_result(result, state);
    if event == PresetEvent::PreferencesChanged {
        state.selected = name;
        state.name_action = None;
        state.name_draft.clear();
        // Saving stores the draft itself; a rename or a copy keeps whatever
        // difference the draft already had from the stored values.
        if action == NameAction::Save {
            state.rebase();
        }
    }
    event
}

/// `value.tap(f)`: run a side effect on a value inside an expression chain.
trait Tap: Sized {
    fn tap(self, effect: impl FnOnce(&Self)) -> Self {
        effect(&self);
        self
    }
}
impl Tap for egui::Response {}

fn preset_name_key(action: NameAction) -> &'static str {
    match action {
        NameAction::Save => "preset_new_name",
        NameAction::Rename => "preset_rename_to",
        NameAction::Duplicate => "preset_copy_name",
    }
}

fn preset_name_field(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    state: &mut PresetControlsState,
    action: NameAction,
    width: f32,
    label: egui::Id,
) -> egui::Response {
    let response = super::form_controls::with_text_edit_style(ui, |ui| {
        let edit = egui::TextEdit::singleline(&mut state.name_draft)
            .desired_width(width)
            .clip_text(true);
        if state.inline_name {
            ui.add(edit.hint_text(tr(language, preset_name_key(action))))
        } else {
            ui.add(edit)
        }
    })
    .labelled_by(label);
    if state.name_focus_pending && ui.is_enabled() {
        response.request_focus();
        state.name_focus_pending = false;
    }
    response
}

fn show_preset_error(ui: &mut egui::Ui, error: &str) {
    super::form_controls::error_details(ui, "preset.notice.failed", error);
}

/// Admit the current DTO through the same owner validator used for loading.
/// The temporary store is isolated; rejection never changes the persisted store.
fn save_validated<T, F>(
    preferences: &mut Preferences,
    namespace: &str,
    name: &str,
    draft: &T,
    load: &F,
    update: bool,
) -> Result<(), PreferenceError>
where
    T: Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    let mut candidate = Preferences::default();
    candidate.save_preset(namespace, "Draft", draft)?;
    let admitted = load(&candidate, namespace, "Draft")?;
    if update {
        preferences.update_preset(namespace, name, &admitted)
    } else {
        preferences.save_preset(namespace, name, &admitted)
    }
}

fn load_selected<T, F>(
    preferences: &Preferences,
    namespace: &str,
    name: &str,
    draft: &mut T,
    state: &mut PresetControlsState,
    load: &F,
) -> PresetEvent
where
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    match load(preferences, namespace, name) {
        Ok(value) => {
            *draft = value;
            state.selected = name.to_owned();
            state.error = None;
            PresetEvent::Loaded
        }
        Err(error) => {
            state.error = Some(error.to_string());
            PresetEvent::None
        }
    }
}

fn duplicate_selected<T, F>(
    preferences: &mut Preferences,
    namespace: &str,
    selected: &str,
    name: &str,
    load: &F,
) -> Result<(), PreferenceError>
where
    T: Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    let value = load(preferences, namespace, selected)?;
    preferences.save_preset(namespace, name, &value)
}

fn preference_result(
    result: Result<(), PreferenceError>,
    state: &mut PresetControlsState,
) -> PresetEvent {
    match result {
        Ok(()) => {
            state.error = None;
            PresetEvent::PreferencesChanged
        }
        Err(error) => {
            state.error = Some(error.to_string());
            PresetEvent::None
        }
    }
}

pub(super) fn tr(language: LanguagePreference, key: &str) -> String {
    super::localization::text_for(super::localization::locale_for_preference(language), key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};
    use std::collections::{BTreeSet, HashMap};
    use std::fs;

    #[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
    struct Draft {
        value: f64,
    }

    #[test]
    fn preset_failure_presentation_is_bilingual_with_exact_details() {
        let detail = "Preset Caffè has invalid value -5";
        for (locale, expected) in [
            (
                super::super::localization::UiLocale::English,
                "The preset change could not be applied",
            ),
            (
                super::super::localization::UiLocale::Italian,
                "Impossibile applicare la modifica alla preimpostazione",
            ),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
            super::super::localization::set_locale(&ctx, locale);
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| show_preset_error(ui, detail));
                    },
                );
                labels = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(labels.iter().any(|label| label == expected), "{labels:?}");
            assert!(labels.iter().any(|label| label == detail), "{labels:?}");
        }
    }

    #[test]
    fn semantic_rejection_preserves_draft_selection_and_store_for_load_and_duplicate() {
        let mut preferences = Preferences::default();
        preferences
            .save_preset("editor", "Invalid", &Draft { value: -5. })
            .unwrap();
        let before = preferences.clone();
        let mut draft = Draft { value: 1.25 };
        let mut state = PresetControlsState {
            selected: "Previous".into(),
            ..Default::default()
        };
        let load = |p: &Preferences, ns: &str, name: &str| {
            let value: Draft = p.load_preset(ns, name)?;
            if value.value < 0. {
                return Err(PreferenceError::Invalid("Invalid value".into()));
            }
            Ok(value)
        };
        assert_eq!(
            load_selected(
                &preferences,
                "editor",
                "Invalid",
                &mut draft,
                &mut state,
                &load
            ),
            PresetEvent::None
        );
        assert_eq!(draft, Draft { value: 1.25 });
        assert_eq!(state.selected, "Previous");
        assert!(state.error.is_some());
        assert!(duplicate_selected(&mut preferences, "editor", "Invalid", "Copy", &load).is_err());
        assert_eq!(preferences, before);
        preferences
            .save_preset("editor", "Valid", &Draft { value: 7.125 })
            .unwrap();
        assert_eq!(
            load_selected(
                &preferences,
                "editor",
                "Valid",
                &mut draft,
                &mut state,
                &load
            ),
            PresetEvent::Loaded
        );
        assert_eq!(draft.value, 7.125);
        assert_eq!(state.selected, "Valid");
        assert!(state.error.is_none());
        duplicate_selected(&mut preferences, "editor", "Valid", "Copy", &load).unwrap();
        assert_eq!(
            preferences.load_preset::<Draft>("editor", "Copy").unwrap(),
            draft
        );
    }

    #[test]
    fn invalid_current_settings_cannot_be_saved_or_updated() {
        let mut prefs = Preferences::default();
        prefs
            .save_preset("editor", "Existing", &Draft { value: 2. })
            .unwrap();
        let before = prefs.clone();
        let load = |p: &Preferences, ns: &str, name: &str| {
            let v: Draft = p.load_preset(ns, name)?;
            if v.value < 0. {
                Err(PreferenceError::Invalid("Invalid value".into()))
            } else {
                Ok(v)
            }
        };
        assert!(save_validated(
            &mut prefs,
            "editor",
            "New",
            &Draft { value: -1. },
            &load,
            false
        )
        .is_err());
        assert!(save_validated(
            &mut prefs,
            "editor",
            "Existing",
            &Draft { value: -1. },
            &load,
            true
        )
        .is_err());
        assert_eq!(prefs, before);
        save_validated(
            &mut prefs,
            "editor",
            "Existing",
            &Draft { value: 3.125 },
            &load,
            true,
        )
        .unwrap();
        assert_eq!(
            prefs
                .load_preset::<Draft>("editor", "Existing")
                .unwrap()
                .value,
            3.125
        );
    }

    #[test]
    fn preset_mutations_do_not_touch_document_or_hidden_state() {
        let mut preferences = Preferences::default();
        let draft = Draft { value: 1.25 };
        preferences.save_preset("editor", "First", &draft).unwrap();
        let loaded: Draft = preferences.load_preset("editor", "First").unwrap();
        assert_eq!(loaded, draft);
        preferences
            .rename_preset("editor", "First", "Renamed")
            .unwrap();
        assert_eq!(preferences.preset_names("editor").unwrap(), ["Renamed"]);
    }

    #[test]
    fn english_and_italian_catalogs_have_identical_keys() {
        let english: HashMap<String, String> =
            serde_json::from_str(include_str!("../../assets/i18n/en.json")).unwrap();
        let italian: HashMap<String, String> =
            serde_json::from_str(include_str!("../../assets/i18n/it.json")).unwrap();
        assert_eq!(
            english.keys().collect::<BTreeSet<_>>(),
            italian.keys().collect::<BTreeSet<_>>()
        );
        assert!(english.values().all(|value| !value.trim().is_empty()));
        assert!(italian.values().all(|value| !value.trim().is_empty()));
    }

    #[test]
    fn failed_atomic_write_restores_in_memory_presets() {
        let directory = std::env::temp_dir().join(format!(
            "sparkline-preset-rollback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("preferences.json");
        fs::write(&path, b"{broken json").unwrap();
        let before = Preferences::default();
        let mut changed = before.clone();
        changed
            .save_preset("editor", "Would be lost", &Draft { value: 4. })
            .unwrap();
        assert!(persist_preset_event(
            &path,
            before.clone(),
            &mut changed,
            PresetEvent::PreferencesChanged
        )
        .is_err());
        assert_eq!(changed, before);
        let _ = fs::remove_dir_all(directory);
    }
    fn preset_test_frame(
        ctx: &egui::Context,
        preferences: &mut Preferences,
        draft: &mut Draft,
        state: &mut PresetControlsState,
        events: Vec<egui::Event>,
    ) {
        let _ = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800., 600.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show_preset_controls(
                        ui,
                        LanguagePreference::English,
                        preferences,
                        "editor",
                        draft,
                        state,
                    );
                });
            },
        );
    }

    /// Drives the single-control presentation with real pointer input.
    struct Menu {
        ctx: egui::Context,
        preferences: Preferences,
        draft: Draft,
        state: PresetControlsState,
        texts: Vec<(String, egui::Pos2)>,
    }

    impl Menu {
        fn new() -> Self {
            let mut menu = Self {
                ctx: egui::Context::default(),
                preferences: Preferences::default(),
                draft: Draft { value: 1. },
                state: PresetControlsState::menu(),
                texts: Vec::new(),
            };
            menu.frame(vec![]);
            menu
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> PresetEvent {
            let mut event = PresetEvent::None;
            let output = self.ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800., 700.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        event = show_preset_controls(
                            ui,
                            LanguagePreference::English,
                            &mut self.preferences,
                            "editor",
                            &mut self.draft,
                            &mut self.state,
                        );
                    });
                },
            );
            self.texts = output
                .shapes
                .iter()
                .filter_map(|entry| match &entry.shape {
                    egui::Shape::Text(shape) => Some((
                        shape.galley.text().to_owned(),
                        shape.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect();
            event
        }

        fn settle(&mut self) {
            self.frame(vec![]);
            self.frame(vec![]);
        }

        fn open(&mut self) {
            self.state.reveal();
            // One frame to open, then frames for the list to size itself to
            // its current rows and paint them.
            self.frame(vec![]);
            self.settle();
            self.settle();
        }

        fn shows(&self, text: &str) -> bool {
            self.texts.iter().any(|(shown, _)| shown == text)
        }

        /// Click a visible text and return what the control reported.
        fn click(&mut self, text: &str) -> PresetEvent {
            let position = self
                .texts
                .iter()
                .rev()
                .find(|(shown, _)| shown == text)
                .unwrap_or_else(|| panic!("{text:?} is not shown in {:?}", self.texts))
                .1;
            let button = |pressed| egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let pressed = self.frame(vec![egui::Event::PointerMoved(position), button(true)]);
            let released = self.frame(vec![button(false)]);
            self.settle();
            if released == PresetEvent::None {
                pressed
            } else {
                released
            }
        }

        fn names(&self) -> Vec<String> {
            self.preferences
                .preset_names("editor")
                .unwrap()
                .into_iter()
                .map(str::to_owned)
                .collect()
        }
    }

    fn en(key: &str) -> String {
        tr(LanguagePreference::English, key)
    }

    #[test]
    fn menu_saves_loads_updates_and_marks_a_modified_draft_695() {
        let mut menu = Menu::new();
        // Free values: the control names itself and offers no preset commands.
        assert!(menu.shows(&en("preset")));
        menu.open();
        assert!(menu.shows(&en("preset_custom")));
        assert!(menu.shows(&en("preset_update")));

        // Save as: the list becomes the name form.
        assert_eq!(menu.click(&en("preset_save_as")), PresetEvent::None);
        assert!(menu.shows(&en("preset_confirm")) && !menu.shows(&en("preset_custom")));
        menu.frame(vec![egui::Event::Text("Oak".into())]);
        assert_eq!(menu.state.name_draft, "Oak");
        assert_eq!(
            menu.click(&en("preset_confirm")),
            PresetEvent::PreferencesChanged
        );
        assert_eq!(menu.names(), ["Oak"]);
        assert_eq!(menu.state.selected, "Oak");
        assert!(menu.shows("Oak") && !menu.shows(&en("preset_confirm")));

        // A changed draft is marked; updating the preset clears the mark.
        menu.draft.value = 2.;
        menu.settle();
        assert!(menu.shows("• Oak") && !menu.shows("Oak"));
        menu.open();
        assert_eq!(
            menu.click(&en("preset_update")),
            PresetEvent::PreferencesChanged
        );
        assert_eq!(
            menu.preferences
                .load_preset::<Draft>("editor", "Oak")
                .unwrap(),
            Draft { value: 2. }
        );
        assert!(menu.shows("Oak") && !menu.shows("• Oak"));

        // Loading another preset replaces only the draft.
        menu.preferences
            .save_preset("editor", "Pine", &Draft { value: 9. })
            .unwrap();
        menu.open();
        assert_eq!(menu.click("Pine"), PresetEvent::Loaded);
        assert_eq!(menu.draft, Draft { value: 9. });
        assert!(menu.shows("Pine") && !menu.shows("• Pine"));
        menu.draft.value = 9.5;
        menu.settle();
        assert!(menu.shows("• Pine"));

        // Custom drops the comparison and keeps the draft.
        menu.open();
        assert_eq!(menu.click(&en("preset_custom")), PresetEvent::None);
        assert!(menu.state.selected.is_empty());
        assert_eq!(menu.draft, Draft { value: 9.5 });
        assert!(menu.shows(&en("preset")));
        assert_eq!(menu.names(), ["Oak", "Pine"]);
    }

    #[test]
    fn menu_renames_duplicates_deletes_and_abandons_a_name_on_escape_695() {
        let mut menu = Menu::new();
        menu.preferences
            .save_preset("editor", "Pine", &Draft { value: 9. })
            .unwrap();
        menu.open();
        assert_eq!(menu.click("Pine"), PresetEvent::Loaded);

        menu.open();
        menu.click(&en("preset_rename"));
        assert_eq!(menu.state.name_draft, "Pine");
        menu.state.name_draft = "Spruce".into();
        assert_eq!(
            menu.click(&en("preset_confirm")),
            PresetEvent::PreferencesChanged
        );
        assert_eq!(menu.names(), ["Spruce"]);
        assert!(menu.shows("Spruce"));

        // A copy keeps the stored values, so a changed draft stays marked.
        menu.draft.value = 3.;
        menu.open();
        menu.click(&en("preset_duplicate"));
        menu.state.name_draft = "Copy".into();
        assert_eq!(
            menu.click(&en("preset_confirm")),
            PresetEvent::PreferencesChanged
        );
        assert_eq!(menu.names(), ["Spruce", "Copy"]);
        assert_eq!(
            menu.preferences
                .load_preset::<Draft>("editor", "Copy")
                .unwrap(),
            Draft { value: 9. }
        );
        assert!(menu.shows("• Copy"));

        // An empty name is refused inside the form, which stays open.
        menu.open();
        menu.click(&en("preset_save_as"));
        assert_eq!(menu.click(&en("preset_confirm")), PresetEvent::None);
        assert!(menu.state.error.is_some() && menu.state.name_action.is_some());
        assert!(menu.shows(&en("preset_confirm")));
        // Escape closes the list and abandons the name.
        menu.state.name_draft = "Never".into();
        menu.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        menu.settle();
        assert!(menu.state.name_action.is_none() && menu.state.error.is_none());
        assert!(!menu.shows(&en("preset_confirm")));
        assert_eq!(menu.names(), ["Spruce", "Copy"]);

        menu.open();
        assert_eq!(
            menu.click(&en("preset_delete")),
            PresetEvent::PreferencesChanged
        );
        assert_eq!(menu.names(), ["Spruce"]);
        assert!(menu.state.selected.is_empty());
        assert_eq!(menu.draft, Draft { value: 3. });
    }

    #[test]
    fn menu_keeps_host_entries_after_the_preset_commands_695() {
        let ctx = egui::Context::default();
        let mut preferences = Preferences::default();
        let mut draft = Draft { value: 1. };
        let mut state = PresetControlsState::menu();
        state.set_caption_width(Some(90.));
        state.reveal();
        let mut texts = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800., 700.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let (_, host) = show_preset_controls_with_row_tail(
                            ui,
                            LanguagePreference::English,
                            &mut preferences,
                            "editor",
                            &mut draft,
                            &mut state,
                            (
                                |preferences: &Preferences, namespace: &str, name: &str| {
                                    preferences.load_preset::<Draft>(namespace, name)
                                },
                                Some(|ui: &mut egui::Ui| ui.label("Host entry").rect.top()),
                            ),
                        );
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(egui::Id::new("host-entry-top"), host)
                        });
                    });
                },
            );
            texts = output
                .shapes
                .iter()
                .filter_map(|entry| match &entry.shape {
                    egui::Shape::Text(shape) => Some((
                        shape.galley.text().to_owned(),
                        shape.visual_bounding_rect().top(),
                    )),
                    _ => None,
                })
                .collect();
        }
        let top = |text: &str| {
            texts
                .iter()
                .rev()
                .find(|(shown, _)| shown == text)
                .unwrap_or_else(|| panic!("{text:?} is not shown in {texts:?}"))
                .1
        };
        // Beside a caption the free state reads Custom, not the caption again.
        assert!(top(&en("preset")) <= top(&en("preset_custom")));
        assert!(top("Host entry") > top(&en("preset_delete")));
        assert!(top(&en("preset_delete")) > top(&en("preset_save_as")));
    }

    #[test]
    fn preset_write_failure_and_retry_clear_only_shared_feedback() {
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("blocked");
        fs::write(&blocked, b"controlled fixture").unwrap();
        let mut preferences = Preferences::default();
        preferences
            .save_preset("editor", "Existing", &Draft { value: 2. })
            .unwrap();
        let before = preferences.clone();
        preferences
            .save_preset("editor", "Failed", &Draft { value: 3. })
            .unwrap();
        let mut state = PresetControlsState {
            selected: "Failed".into(),
            ..Default::default()
        };
        persist_preset_controls(
            &blocked.join("settings.json"),
            before.clone(),
            &mut preferences,
            PresetEvent::PreferencesChanged,
            &mut state,
        );
        assert_eq!(preferences, before);
        assert!(state.error.is_some());
        let mut draft = Draft { value: 3. };
        preset_test_frame(
            &egui::Context::default(),
            &mut preferences,
            &mut draft,
            &mut state,
            vec![],
        );
        assert!(
            state.selected.is_empty(),
            "failed names must not remain selected"
        );
        assert!(state.error.is_some());
        assert_eq!(draft, Draft { value: 3. });
        let before = preferences.clone();
        preferences
            .save_preset("editor", "Recovered", &draft)
            .unwrap();
        state.selected = "Recovered".into();
        let path = directory.path().join("settings.json");
        persist_preset_controls(
            &path,
            before,
            &mut preferences,
            PresetEvent::PreferencesChanged,
            &mut state,
        );
        assert!(state.error.is_none());
        assert_eq!(state.selected, "Recovered");
        assert!(preferences
            .load_preset::<Draft>("editor", "Failed")
            .is_err());
        assert_eq!(
            crate::preferences::load_preferences(&path).preferences,
            preferences
        );
    }

    #[test]
    fn preset_name_subform_receives_keyboard_focus_once() {
        let ctx = egui::Context::default();
        let mut preferences = Preferences::default();
        let mut draft = Draft { value: 1. };
        let mut state = PresetControlsState {
            name_action: Some(NameAction::Save),
            name_focus_pending: true,
            ..Default::default()
        };
        preset_test_frame(&ctx, &mut preferences, &mut draft, &mut state, vec![]);
        assert!(ctx.wants_keyboard_input());
        assert!(!state.name_focus_pending);
        preset_test_frame(
            &ctx,
            &mut preferences,
            &mut draft,
            &mut state,
            vec![egui::Event::Text("Caffè".into())],
        );
        assert_eq!(state.name_draft, "Caffè");
        assert_eq!(draft, Draft { value: 1. });
        assert!(preferences.preset_names("editor").unwrap().is_empty());
    }
    #[test]
    fn header_preset_save_edits_the_selector_row_at_both_widths() {
        for width in [230., 425.] {
            let ctx = egui::Context::default();
            let mut prefs = Preferences::default();
            let mut draft = Draft { value: 32.5 };
            let mut state = PresetControlsState::for_header();
            let left_space = 152.;
            let mut frame = |events| {
                let mut height = 0.;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width + left_space + 16., 400.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.horizontal_top(|ui| {
                                ui.add_space(left_space - ui.spacing().item_spacing.x);
                                let response = ui.allocate_ui_with_layout(
                                    egui::vec2(width, 0.),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(width);
                                        show_preset_controls(
                                            ui,
                                            LanguagePreference::Italian,
                                            &mut prefs,
                                            "editor",
                                            &mut draft,
                                            &mut state,
                                        );
                                    },
                                );
                                let rect = response.response.rect;
                                assert!(
                                    rect.left() >= left_space
                                        && rect.right() <= left_space + width + 9.,
                                    "{width}: {rect:?}"
                                );
                                height = rect.height();
                            });
                        });
                    },
                );
                (height, state.error.is_some())
            };
            frame(vec![]);
            let (before_height, _) = frame(vec![]);
            let selector = ctx.data(|d| {
                d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new(("preset-row-test", "editor")))
                    .unwrap()
                    .1
            });
            let (save_rect, manage_rect) = ctx.data(|d| {
                d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new((
                    "preset-actions-test",
                    "editor",
                )))
                .unwrap()
            });
            assert!(
                selector.right() <= save_rect.left() && save_rect.right() <= manage_rect.left()
            );
            assert!(selector.y_range().contains(save_rect.center().y));
            assert!(selector.y_range().contains(manage_rect.center().y));
            let pos = save_rect.center();
            for pressed in [true, false] {
                frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            let (edit_height, _) = frame(vec![]);
            let field = ctx.data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("preset-name-test", "editor")))
                    .unwrap()
            });
            assert!(
                selector.intersects(field),
                "The name must replace the selector: {selector:?} {field:?}"
            );
            assert!(
                (before_height - edit_height).abs() < 10.,
                "{width}: {before_height} -> {edit_height}"
            );
            let enter = egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![enter.clone()]);
            let (error_height, rejected) = frame(vec![]);
            assert!(rejected, "Empty names must show validation feedback");
            assert!(
                (error_height - edit_height).abs() < 1.,
                "A naming error must not shift the body"
            );
            frame(vec![egui::Event::Text("Nuova scatola".into())]);
            frame(vec![enter]);
            assert_eq!(
                prefs
                    .load_preset::<Draft>("editor", "Nuova scatola")
                    .unwrap(),
                draft
            );
            assert!(state.name_action.is_none());
            assert!(state.error.is_none());
        }
    }

    #[test]
    fn shared_delete_is_draft_only_namespace_isolated_and_persisted_in_both_locales() {
        let namespaces = [
            "layer-recipes",
            "modifier-offset",
            "image-processing",
            "text-outline-layout",
            "text-single-line-layout",
            "code-qr",
            "code-128",
            "effects-stack",
            "material-tests",
        ];
        let click = |target| {
            egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            })
        };
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("preferences.json");
                let mut preferences = Preferences::default();
                for namespace in namespaces {
                    preferences
                        .save_preset(namespace, "Delete fixture", &Draft { value: 4.25 })
                        .unwrap();
                    preferences
                        .save_preset(namespace, "Retained", &Draft { value: 9. })
                        .unwrap();
                }
                for namespace in namespaces {
                    let before = preferences.clone();
                    let mut expected = before.clone();
                    expected.delete_preset(namespace, "Delete fixture").unwrap();
                    let mut draft = Draft { value: 17.5 };
                    let mut state = PresetControlsState {
                        selected: "Delete fixture".into(),
                        ..Default::default()
                    };
                    let mut event = PresetEvent::None;
                    let mut frame = |events| {
                        ctx.run(
                            egui::RawInput {
                                events,
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(1710., 1017.),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                egui::CentralPanel::default().show(ctx, |ui| {
                                    event = show_preset_controls(
                                        ui,
                                        language,
                                        &mut preferences,
                                        namespace,
                                        &mut draft,
                                        &mut state,
                                    );
                                });
                            },
                        )
                    };
                    let first = frame(vec![]);
                    let manage = first
                        .platform_output
                        .accesskit_update
                        .unwrap()
                        .nodes
                        .into_iter()
                        .find(|(_, node)| {
                            node.label() == Some(tr(language, "preset_manage").as_str())
                        })
                        .expect("Manage must be accessible")
                        .0;
                    frame(vec![click(manage)]);
                    let open = frame(vec![]);
                    let delete = open
                        .platform_output
                        .accesskit_update
                        .unwrap()
                        .nodes
                        .into_iter()
                        .find(|(_, node)| {
                            node.label() == Some(tr(language, "preset_delete").as_str())
                        })
                        .expect("Delete must be accessible")
                        .0;
                    frame(vec![click(delete)]);
                    assert_eq!(event, PresetEvent::PreferencesChanged, "{namespace}");
                    assert!(state.selected.is_empty());
                    assert!(state.error.is_none());
                    assert_eq!(draft, Draft { value: 17.5 });
                    assert_eq!(
                        preferences, expected,
                        "all other namespaces/records must be exact"
                    );
                    assert!(!ctx.memory(|memory| memory.any_popup_open()));
                    persist_preset_controls(&path, before, &mut preferences, event, &mut state);
                    assert!(state.error.is_none());
                    assert_eq!(
                        crate::preferences::load_preferences(&path).preferences,
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn preset_accessibility_load_closes_selector_without_pointer_input() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut preferences = Preferences::default();
        preferences
            .save_preset("editor", "Saved", &Draft { value: 4.25 })
            .unwrap();
        let mut draft = Draft { value: 1. };
        let mut state = PresetControlsState::default();
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800., 600.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_preset_controls(
                            ui,
                            LanguagePreference::English,
                            &mut preferences,
                            "editor",
                            &mut draft,
                            &mut state,
                        );
                    });
                },
            )
        };
        let first = frame(vec![]);
        let nodes = first.platform_output.accesskit_update.unwrap().nodes;
        let (combo, selector) = nodes
            .iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::ComboBox)
            .expect("preset combo is accessible");
        assert_eq!(selector.value(), Some("Custom"));
        assert!(selector.label().is_none());
        assert!(nodes.iter().any(|(id, node)| {
            selector.labelled_by().contains(id) && node.value() == Some("Preset")
        }));
        let click = |target| {
            egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            })
        };
        frame(vec![click(*combo)]);
        let open = frame(vec![]);
        assert!(ctx.memory(|m| m.any_popup_open()));
        let nodes = open.platform_output.accesskit_update.unwrap().nodes;
        let saved = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Saved"))
            .expect("saved preset has accessible label")
            .0;
        frame(vec![click(saved)]);
        let reselected = frame(vec![]).platform_output.accesskit_update.unwrap();
        assert!(reselected
            .nodes
            .iter()
            .any(|(id, node)| id == combo && node.value() == Some("Saved")));
        assert!(
            !ctx.memory(|m| m.any_popup_open()),
            "activation without a pointer must close the selector"
        );
        assert_eq!(draft.value, 4.25);
        assert_eq!(state.selected, "Saved");
    }
    #[test]
    fn long_preset_composition_stays_bounded_in_sidebar_and_modal_hosts() {
        let name = "Caffè 東京 — precise rotation "
            .repeat(4)
            .chars()
            .take(80)
            .collect::<String>();
        for width in [280., 360., 640.] {
            for language in [LanguagePreference::English, LanguagePreference::Italian] {
                for naming in [false, true] {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    let mut preferences = Preferences::default();
                    preferences
                        .save_preset("editor", &name, &Draft { value: 4.25 })
                        .unwrap();
                    let original = preferences.clone();
                    let mut draft = Draft { value: 1. };
                    let mut state = PresetControlsState {
                        selected: name.clone(),
                        name_action: naming.then_some(NameAction::Save),
                        name_draft: name.clone(),
                        ..Default::default()
                    };
                    for _ in 0..2 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(width + 16., 900.),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                egui::CentralPanel::default().show(ctx, |ui| {
                                    let left = ui.cursor().left();
                                    ui.horizontal_top(|ui| {
                                        show_preset_controls(
                                            ui,
                                            language,
                                            &mut preferences,
                                            "editor",
                                            &mut draft,
                                            &mut state,
                                        );
                                    });
                                    assert!(
                                        ui.min_rect().right() <= left + width + 0.5,
                                        "preset content exceeded {width} points: {:?}",
                                        ui.min_rect()
                                    );
                                });
                            },
                        );
                    }
                    assert_eq!(state.selected, name);
                    assert_eq!(state.name_draft, name);
                    assert_eq!(preferences, original);
                    assert_eq!(draft.value, 1.);
                }
            }
        }
    }
}
