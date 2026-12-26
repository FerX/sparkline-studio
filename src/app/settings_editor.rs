//! Application-local Settings modal. The modal edits a draft and never touches a document.

mod ai;
pub(super) mod backup;
mod display;
mod navigation;
#[cfg(test)]
mod regression;
mod search;
mod sidebar;
mod work;

use super::preset_controls::tr;
use super::*;
use crate::document::LayerMode;
use crate::preferences::{
    self, LanguagePreference, PanelPlacement, Preferences, ThemePreference, ToolbarIconSize,
};

/// Logical size shared by every section, reduced only by a smaller window.
const MODAL_WIDTH: f32 = 724.;
const CONTENT_HEIGHT: f32 = 686.;
/// Numeric cells and selectors share one width per kind across the sections.
const FIELD_WIDTH: f32 = 130.;
const CHOICE_WIDTH: f32 = 180.;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
enum SettingsTab {
    #[default]
    General,
    Display,
    Drawing,
    Navigation,
    Snap,
    LayerDefaults,
    Backup,
    Ai,
}

pub(super) struct SettingsEditor {
    draft: Preferences,
    usage: bool,
    initial_usage: bool,
    launches: bool,
    initial_launches: bool,
    tab: SettingsTab,
    search: search::Search,
    error: Option<String>,
    error_key: &'static str,
    damaged_file_warning: Option<String>,
    backup: backup::Panel,
    ai: ai::AiDraft,
    save: Option<ai::SettingsSave>,
}

impl SettingsEditor {
    pub(super) fn new(preferences: &Preferences, warning: Option<String>) -> Self {
        Self {
            draft: preferences.clone(),
            usage: false,
            initial_usage: false,
            launches: false,
            initial_launches: false,
            tab: SettingsTab::General,
            search: Default::default(),
            error: None,
            error_key: "settings.notice.save_failed",
            damaged_file_warning: warning,
            backup: backup::Panel::default(),
            ai: ai::AiDraft::default(),
            save: None,
        }
    }
}

impl Studio {
    pub(super) fn open_settings_editor(&mut self) {
        if self
            .settings_editor
            .as_ref()
            .is_some_and(|e| e.save.is_some() || e.backup.busy())
        {
            return;
        }
        if self.machine_busy() {
            self.notice = self.notice_text("settings.notice.machine_busy");
            return;
        }
        let loaded = preferences::load_preferences(&self.preferences_path);
        let warning = loaded.warning;
        let mut editor = SettingsEditor::new(&self.preferences, warning);
        editor.usage = self.usage_enabled();
        editor.initial_usage = editor.usage;
        editor.launches = self.launch_enabled();
        editor.initial_launches = editor.launches;
        self.settings_editor = Some(editor);
    }

    pub(super) fn open_ai_settings(&mut self) {
        self.open_settings_editor();
        if let Some(editor) = &mut self.settings_editor {
            editor.tab = SettingsTab::Ai;
        }
    }

    /// Show a named section of the open Settings dialog; the draft is untouched.
    pub(super) fn select_settings_section(&mut self, name: &str) -> bool {
        let tab = match name {
            "backup" => SettingsTab::Backup,
            "general" => SettingsTab::General,
            "display" | "appearance" => SettingsTab::Display,
            "drawing" => SettingsTab::Drawing,
            "navigation" => SettingsTab::Navigation,
            "snap" => SettingsTab::Snap,
            "ai" => SettingsTab::Ai,
            "layer_defaults" | "processing" => SettingsTab::LayerDefaults,
            _ => return false,
        };
        let Some(editor) = &mut self.settings_editor else {
            return false;
        };
        editor.tab = tab;
        editor.search = Default::default();
        true
    }

    pub(super) fn filter_settings_draft(&mut self, query: &str) {
        if let Some(editor) = &mut self.settings_editor {
            editor.search.query = query.chars().take(96).collect();
        }
    }

    pub(super) fn settings_editor_modal(&mut self, ctx: &egui::Context) {
        let saved = self
            .settings_editor
            .as_ref()
            .and_then(|e| e.save.as_ref())
            .and_then(|job| job.poll())
            .or_else(|| self.settings_editor.as_mut()?.backup.poll().map(Ok));
        if let Some(result) = saved {
            match result {
                Ok(draft) => {
                    self.machine_ui.apply_changed_jog_default(
                        self.preferences.motion.jog_feed_mm_min,
                        draft.motion.jog_feed_mm_min,
                    );
                    let launches = self
                        .settings_editor
                        .as_ref()
                        .filter(|e| e.save.is_some() && e.launches != e.initial_launches)
                        .map(|e| e.launches);
                    let choice = self
                        .settings_editor
                        .as_ref()
                        .filter(|e| e.save.is_some() && e.usage != e.initial_usage)
                        .map(|e| e.usage);
                    let restored = self
                        .settings_editor
                        .as_mut()
                        .and_then(|e| e.backup.refreshed.take());
                    let is_profile = restored.is_some();
                    if let Some((machine, libraries)) = restored {
                        self.machine_ui.apply_restored_preferences(machine);
                        self.materials_store.catalog = libraries;
                        self.materials_store.warning = None;
                        self.materials_panel = materials_panel::MaterialsPanel::new();
                    }
                    self.preferences = draft;
                    self.quick_view_error = None;
                    self.settings_editor = None;
                    apply_runtime_preferences(self, ctx);
                    self.notice = super::localization::text(ctx, "settings_saved");
                    if is_profile {
                        self.open_settings_editor();
                        self.select_settings_section("backup");
                        if let Some(editor) = self.settings_editor.as_mut() {
                            editor.backup.completed();
                        }
                        ctx.request_repaint();
                    }
                    if launches.is_some() {
                        self.launch_choice(launches);
                    }
                    if choice.is_some() {
                        self.usage_choice(choice);
                    }
                    return;
                }
                Err(error) => {
                    if let Some(editor) = &mut self.settings_editor {
                        editor.save = None;
                        editor.error = Some(error);
                        editor.error_key = "settings.notice.save_failed";
                    }
                }
            }
        }
        let Some(editor) = &mut self.settings_editor else {
            return;
        };
        let saving = editor.save.is_some() || editor.backup.busy();
        if saving {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
        let blocked = self.machine_ui.connected()
            || self.materials_store.busy()
            || self.material_file_job.is_some()
            || self.machine_ui.backup_devices().is_none();
        if editor.backup.dialog(
            ctx,
            &self.preferences,
            &self.preferences_path,
            blocked || editor.draft != self.preferences,
        ) {
            return;
        }
        let mut apply = false;
        let mut cancel = false;
        let mut recover = false;
        let language = editor.draft.display.language;
        let title = tr(language, "settings");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("sparkline-settings-modal"),
            &title,
            |ui| {
                // One size for every section: the title, tabs and actions stay
                // where they are while the section content scrolls inside.
                let viewport = ui.ctx().screen_rect().size();
                ui.set_width((viewport.x - 64.).clamp(480., MODAL_WIDTH));
                let has_feedback = editor.damaged_file_warning.is_some() || editor.error.is_some();
                let reserved = if has_feedback { 252. } else { 172. };
                let content_height = (viewport.y - reserved).clamp(106., CONTENT_HEIGHT);
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = super::form_controls::ACTION_HEIGHT;
                    ui.heading(&title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if saving {
                            editor.backup.cancel_button(ui, language);
                        } else {
                            editor.search.field(ui, language)
                        }
                    });
                });
                if saving {
                    ui.disable();
                }
                if let Some(warning) = &editor.damaged_file_warning {
                    show_settings_error(ui, "settings.notice.damaged_file", warning);
                    if ui
                        .button(tr(language, "settings_restore_damaged"))
                        .clicked()
                    {
                        recover = true;
                    }
                }
                if let Some(error) = &editor.error {
                    show_settings_error(ui, editor.error_key, error);
                }

                let mut body = sidebar::layout(ui, editor, content_height);
                let height = body.available_height();
                let narrow = body.available_width() < 492.;
                let section = editor.tab;
                egui::ScrollArea::new([narrow, true])
                    .id_salt(("settings-body", section, editor.search.active()))
                    .max_height(height)
                    .min_scrolled_height(height)
                    .auto_shrink([false, false])
                    .show(&mut body, |ui| {
                        if narrow {
                            ui.set_width(492.);
                        }
                        ui.spacing_mut().item_spacing.y = if height < 460. { 4. } else { 5. };
                        super::form_controls::compact_fields(ui);
                        if editor.search.active() {
                            return editor.search.results(ui, language, &mut editor.tab);
                        }
                        let target = editor.search.target.take();
                        search::anchor(ui, target, "top");

                        ui.label(
                            super::typography::emphasis(ui, tr(language, section.title()))
                                .size(super::typography::PANEL_TITLE_SIZE),
                        );
                        ui.add_space(2.);
                        match editor.tab {
                            SettingsTab::Backup => {
                                let blocked = if blocked {
                                    Some("backup.disconnect")
                                } else if editor.launches != editor.initial_launches
                                    || editor.usage != editor.initial_usage
                                    || editor.draft != self.preferences
                                    || editor.damaged_file_warning.is_some()
                                    || editor.ai.has_pending_changes()
                                {
                                    Some("backup.unsaved")
                                } else {
                                    None
                                };
                                editor.backup.show(
                                    ui,
                                    &self.preferences,
                                    &self.preferences_path,
                                    self.machine_ui.backup_devices(),
                                    blocked,
                                )
                            }
                            SettingsTab::Ai => ai::contents(ui, editor, target),
                            SettingsTab::General => general_settings(
                                ui,
                                &mut editor.draft,
                                target,
                                &mut editor.usage,
                                &mut editor.launches,
                            ),
                            SettingsTab::Display => display_settings(ui, &mut editor.draft, target),
                            SettingsTab::Drawing => drawing_settings(ui, &mut editor.draft, target),
                            SettingsTab::Navigation => {
                                navigation::show(ui, &mut editor.draft, target)
                            }
                            SettingsTab::Snap => snap_settings(ui, &mut editor.draft, target),
                            SettingsTab::LayerDefaults => work::show(ui, &mut editor.draft, target),
                        }
                    });
                if editor.tab == SettingsTab::Backup {
                    cancel = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                        footer.dismiss(ui, &tr(language, "close"))
                    });
                    return;
                }
                let actions = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text(
                        ui,
                        true,
                        &tr(language, "settings_cancel"),
                        &tr(language, "settings_apply"),
                    )
                });
                apply = actions.apply;
                cancel = actions.cancel;
            },
        );
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("settings-modal-test-rect"),
                response.response.rect,
            )
        });
        cancel |= response.should_close();
        if saving || editor.backup.busy() {
            return;
        }

        if cancel {
            self.settings_editor = None;
            self.notice = super::localization::text(ctx, "settings_unchanged");
            return;
        }
        if recover {
            let defaults = Preferences::default();
            match preferences::recover_preferences_with_backup(&self.preferences_path, &defaults) {
                Ok(backup) => {
                    self.machine_ui.apply_changed_jog_default(
                        self.preferences.motion.jog_feed_mm_min,
                        defaults.motion.jog_feed_mm_min,
                    );
                    self.preferences = defaults.clone();
                    self.quick_view_error = None;
                    self.settings_editor = Some(SettingsEditor::new(&defaults, None));
                    apply_runtime_preferences(self, ctx);
                    self.notice = super::localization::text_with(
                        ctx,
                        "settings_defaults_restored",
                        &[(
                            "file",
                            backup
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        )],
                    );
                }
                Err(error) => {
                    if let Some(editor) = &mut self.settings_editor {
                        editor.error = Some(error.to_string());
                        editor.error_key = "settings.notice.recovery_failed";
                    }
                }
            }
            return;
        }
        if apply {
            let editor = self.settings_editor.as_mut().unwrap();
            match ai::SettingsSave::start(editor, self.preferences_path.clone()) {
                Ok(job) => editor.save = Some(job),
                Err(error) => {
                    editor.error = Some(error);
                    editor.error_key = "settings.notice.save_failed";
                }
            }
            ctx.request_repaint();
        }
    }
}

fn show_settings_error(ui: &mut egui::Ui, key: &str, error: &str) {
    super::form_controls::error_details(ui, key, error);
}

fn general_settings(
    ui: &mut egui::Ui,
    preferences: &mut Preferences,
    target: Option<&str>,
    usage: &mut bool,
    launches: &mut bool,
) {
    use super::form_controls::{field_row, note, numeric_field, section_title};
    let language = preferences.display.language;
    super::form_controls::compact_fields(ui);
    let captions = [
        "settings_language",
        "settings_new_project_page",
        "settings_new_job_page",
        "settings_lbrn_page",
        "settings_lbrn_size",
        "move.delta",
    ]
    .map(|key| tr(language, key));
    let label_width =
        super::form_controls::label_column_width(ui, &captions.each_ref().map(String::as_str));
    section_title(ui, tr(language, "ui_review.application"));
    field_row(ui, label_width, &captions[0], |ui, caption| {
        let value = language_label(language, language);
        let selector = egui::ComboBox::from_id_salt("settings-language")
            .width(CHOICE_WIDTH)
            .selected_text(&value)
            .show_ui(ui, |ui| {
                let mut chosen = false;
                for value in [
                    LanguagePreference::System,
                    LanguagePreference::English,
                    LanguagePreference::Italian,
                ] {
                    chosen |= ui
                        .selectable_value(
                            &mut preferences.display.language,
                            value,
                            language_label(language, value),
                        )
                        .clicked();
                }
                chosen
            });
        super::form_controls::finish_combo_choice(selector, caption, &value);
    });
    ui.separator();
    search::anchor(ui, target, "settings_creation_defaults");
    section_title(ui, tr(language, "settings_creation_defaults"));
    note(ui, tr(language, "settings_creation_defaults_help"));
    field_row(ui, label_width, "", |ui, _| {
        ui.horizontal(|ui| {
            for key in ["settings_width", "settings_height"] {
                ui.allocate_ui_with_layout(
                    egui::vec2(FIELD_WIDTH, super::form_controls::FIELD_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Max),
                    |ui| {
                        ui.set_min_width(FIELD_WIDTH);
                        ui.weak(tr(language, key));
                    },
                );
            }
        });
    });
    for (caption, size) in [
        (
            &captions[1],
            &mut preferences.creation.new_project_page_size_mm,
        ),
        (&captions[2], &mut preferences.creation.new_job_page_size_mm),
    ] {
        field_row(ui, label_width, caption, |ui, _| {
            ui.horizontal(|ui| {
                for value in size.iter_mut() {
                    numeric_field(
                        ui,
                        crate::app::numeric_stepper::DragValue::new(value)
                            .range(0.001..=crate::document::MAX_PAGE_DIMENSION_MM)
                            .clamp_existing_to_range(false)
                            .suffix(" mm"),
                        FIELD_WIDTH,
                    );
                }
            });
        });
    }
    ui.separator();

    search::anchor(ui, target, "settings_lbrn_page");
    section_title(ui, tr(language, "prefs.import"));
    use crate::preferences::LbrnPage;
    let choices = [
        (LbrnPage::Drawing, "settings_lbrn_drawing"),
        (LbrnPage::Machine, "settings_lbrn_machine"),
        (LbrnPage::Custom, "settings_lbrn_custom"),
    ];
    let current = &mut preferences.creation.lbrn_page;
    field_row(ui, label_width, &captions[3], |ui, caption| {
        let value = tr(
            language,
            choices
                .iter()
                .find(|(choice, _)| choice == current)
                .unwrap()
                .1,
        );
        let selector = egui::ComboBox::from_id_salt("settings-lbrn-page")
            .width(2. * FIELD_WIDTH + ui.spacing().item_spacing.x)
            .selected_text(&value)
            .show_ui(ui, |ui| {
                let mut chosen = false;
                for (choice, key) in choices {
                    chosen |= ui
                        .selectable_value(current, choice, tr(language, key))
                        .clicked();
                }
                chosen
            });
        super::form_controls::finish_combo_choice(selector, caption, &value);
    });
    if *current == LbrnPage::Custom {
        field_row(ui, label_width, &captions[4], |ui, caption| {
            ui.horizontal(|ui| {
                for value in &mut preferences.creation.lbrn_page_size_mm {
                    numeric_field(
                        ui,
                        crate::app::numeric_stepper::DragValue::new(value)
                            .range(0.001..=crate::document::MAX_PAGE_DIMENSION_MM)
                            .clamp_existing_to_range(false)
                            .suffix(" mm"),
                        FIELD_WIDTH,
                    )
                    .labelled_by(caption);
                }
            });
        });
    }
    note(ui, tr(language, "settings_lbrn_help"));
    ui.separator();
    search::anchor(ui, target, "duplicate.settings");
    section_title(ui, tr(language, "duplicate.settings"));
    let duplicate = &mut preferences.duplication;
    ui.checkbox(&mut duplicate.in_place, tr(language, "duplicate.in_place"));
    ui.add_enabled_ui(!duplicate.in_place, |ui| {
        field_row(ui, label_width, &captions[5], |ui, _| {
            ui.horizontal(|ui| {
                for (axis, value) in ["X", "Y"].into_iter().zip(&mut duplicate.offset_mm) {
                    let caption = ui.label(axis);
                    numeric_field(
                        ui,
                        super::advanced_duplicate::position_field(
                            value,
                            preferences.display.decimal_places,
                        ),
                        FIELD_WIDTH,
                    )
                    .labelled_by(caption.id);
                }
            });
        });
    });

    ui.separator();
    search::anchor(ui, target, "feedback.debug");
    section_title(ui, tr(language, "prefs.diagnostics"));
    ui.checkbox(&mut preferences.debug_mode, tr(language, "feedback.debug"));
    note(ui, tr(language, "feedback.debug_help"));
    if super::launch_count::available() {
        ui.checkbox(launches, tr(language, "launch.title"));
        note(ui, tr(language, "launch.help"));
        ui.checkbox(usage, tr(language, "launch.unique"));
    } else {
        ui.checkbox(usage, tr(language, "usage.title"));
    }
    note(ui, tr(language, "usage.help"));
}

fn snap_settings(ui: &mut egui::Ui, preferences: &mut Preferences, target: Option<&str>) {
    ui.spacing_mut().item_spacing.y = 2.;
    ui.spacing_mut().interact_size.y = 20.;
    let language = preferences.display.language;
    super::form_controls::note(ui, tr(language, "snap.defaults_help"));
    ui.checkbox(
        &mut preferences.snapping.enabled,
        tr(language, "settings_enable_snapping"),
    );
    super::snap_controls::configuration_groups(
        ui,
        &mut preferences.snapping,
        language,
        |ui, key| search::anchor(ui, target, key),
    );
}

fn display_settings(ui: &mut egui::Ui, preferences: &mut Preferences, target: Option<&str>) {
    use super::form_controls::{field_row, note, numeric_field, section_title};
    let language = preferences.display.language;
    super::form_controls::compact_fields(ui);
    let captions = [
        "prefs.theme",
        "settings_decimals",
        "settings_toolbar_icon_size",
        "settings_operation_width",
        "settings_operation_side",
        "settings_interface_zoom",
    ]
    .map(|key| tr(language, key));
    let label_width =
        super::form_controls::label_column_width(ui, &captions.each_ref().map(String::as_str));
    section_title(ui, tr(language, "settings_interface"));
    field_row(ui, label_width, &captions[0], |ui, caption| {
        let value = theme_label(language, preferences.display.theme);
        let selector = egui::ComboBox::from_id_salt("settings-theme")
            .width(CHOICE_WIDTH)
            .selected_text(&value)
            .show_ui(ui, |ui| {
                let mut chosen = false;
                for value in [
                    ThemePreference::System,
                    ThemePreference::Light,
                    ThemePreference::Dark,
                ] {
                    chosen |= ui
                        .selectable_value(
                            &mut preferences.display.theme,
                            value,
                            theme_label(language, value),
                        )
                        .clicked();
                }
                chosen
            });
        super::form_controls::finish_combo_choice(selector, caption, &value);
    });
    ui.checkbox(
        &mut preferences.display.high_contrast,
        tr(language, "settings.high_contrast"),
    );

    display::zoom_controls(ui, &mut preferences.display, label_width);
    ui.separator();
    search::anchor(ui, target, "settings_panels");
    section_title(ui, tr(language, "settings_panels"));
    field_row(ui, label_width, &captions[2], |ui, _| {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("settings-toolbar-icon-size")
                .width(CHOICE_WIDTH)
                .selected_text(toolbar_icon_size_label(
                    language,
                    preferences.display.toolbar_icon_size,
                ))
                .show_ui(ui, |ui| {
                    for value in [
                        ToolbarIconSize::Small,
                        ToolbarIconSize::Medium,
                        ToolbarIconSize::Large,
                    ] {
                        ui.selectable_value(
                            &mut preferences.display.toolbar_icon_size,
                            value,
                            toolbar_icon_size_label(language, value),
                        );
                    }
                });
            let metrics =
                super::ui_metrics::UiMetrics::for_size(preferences.display.toolbar_icon_size);
            ui.allocate_ui_with_layout(
                egui::Vec2::new(metrics.button, metrics.row_height),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    super::icons::image(
                        ui,
                        "select",
                        &tr(language, "settings_icon_preview"),
                        egui::Vec2::splat(metrics.glyph),
                    );
                },
            );
        });
    });
    note(ui, tr(language, "settings_toolbar_icon_size_help"));
    field_row(ui, label_width, &captions[3], |ui, caption| {
        numeric_field(
            ui,
            crate::app::numeric_stepper::DragValue::new(&mut preferences.panels.right_panel_width)
                .range(220.0..=1_200.0)
                .suffix(" px")
                .fixed_decimals(0),
            FIELD_WIDTH,
        )
        .labelled_by(caption);
    });
    field_row(ui, label_width, &captions[4], |ui, _| {
        ui.horizontal(|ui| {
            ui.radio_value(
                &mut preferences.panels.right_panel_placement,
                PanelPlacement::Left,
                tr(language, "settings_left"),
            );
            ui.radio_value(
                &mut preferences.panels.right_panel_placement,
                PanelPlacement::Right,
                tr(language, "settings_right"),
            );
        });
    });
    ui.separator();
    search::anchor(ui, target, "ui_review.numbers");
    section_title(ui, tr(language, "ui_review.numbers"));
    field_row(ui, label_width, &captions[1], |ui, caption| {
        numeric_field(
            ui,
            crate::app::numeric_stepper::DragValue::new(&mut preferences.display.decimal_places)
                .range(0..=6)
                .speed(1),
            FIELD_WIDTH,
        )
        .labelled_by(caption);
    });
    note(ui, tr(language, "settings_precision_note"));
}

fn drawing_settings(ui: &mut egui::Ui, preferences: &mut Preferences, target: Option<&str>) {
    use super::form_controls::{field_row, note, numeric_field, section_title};
    let language = preferences.display.language;
    super::form_controls::compact_fields(ui);
    let captions = [
        "settings_minimum_path_stroke",
        "settings.background",
        "settings_grid_contrast",
        "settings_major_grid",
    ]
    .map(|key| tr(language, key));
    let label_width =
        super::form_controls::label_column_width(ui, &captions.each_ref().map(String::as_str));
    section_title(ui, tr(language, "prefs.page"));
    use crate::preferences::WorkspaceBackground;
    let backgrounds = [
        (WorkspaceBackground::Theme, "settings.background.theme"),
        (WorkspaceBackground::Light, "settings.background.light"),
        (
            WorkspaceBackground::Graphite,
            "settings.background.graphite",
        ),
    ];
    field_row(
        ui,
        label_width,
        &tr(language, "settings.background"),
        |ui, caption| {
            let current = backgrounds
                .iter()
                .find(|(k, _)| *k == preferences.display.background)
                .unwrap();
            let value = tr(language, current.1);
            let selector = egui::ComboBox::from_id_salt("drawing-background")
                .width(CHOICE_WIDTH)
                .selected_text(&value)
                .show_ui(ui, |ui| {
                    let mut changed = false;
                    for (background, label) in backgrounds {
                        changed |= ui
                            .selectable_value(
                                &mut preferences.display.background,
                                background,
                                tr(language, label),
                            )
                            .clicked();
                    }
                    changed
                });
            super::form_controls::finish_combo_choice(selector, caption, &value);
        },
    );
    ui.checkbox(
        &mut preferences.display.white_page,
        tr(language, "settings_white_page"),
    );
    note(ui, tr(language, "settings_white_page_help"));

    ui.separator();
    search::anchor(ui, target, "prefs.grid");
    section_title(ui, tr(language, "prefs.grid"));
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(
            &mut preferences.display.rulers_visible,
            tr(language, "settings_show_rulers"),
        );
        ui.checkbox(
            &mut preferences.display.grid_visible,
            tr(language, "settings_show_grid"),
        );
    });
    display::grid_controls(ui, &mut preferences.display, label_width);
    note(ui, tr(language, "settings_show_grid_help"));
    ui.separator();
    search::anchor(ui, target, "prefs.objects");
    section_title(ui, tr(language, "prefs.objects"));
    ui.checkbox(
        &mut preferences.display.image_colors,
        tr(language, "settings_image_colors"),
    );
    ui.checkbox(
        &mut preferences.display.file_fills,
        tr(language, "settings_file_fills"),
    )
    .on_hover_text(tr(language, "settings_file_fills_help"));
    ui.checkbox(
        &mut preferences.display.engraving_areas,
        tr(language, "engraving_areas"),
    )
    .on_hover_text(tr(language, "engraving_areas_help"));
    field_row(ui, label_width, &captions[0], |ui, caption| {
        ui.horizontal(|ui| {
            let width = &mut preferences.display.minimum_path_stroke_px;
            let field = numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(width)
                    .range(0.5..=6.0)
                    .speed(0.1)
                    .suffix(" px")
                    .fixed_decimals(1),
                FIELD_WIDTH,
            )
            .labelled_by(caption);
            // Preview the draft at screen scale without applying it to the canvas.
            let length = ui.available_width().min(FIELD_WIDTH);
            if length >= field.rect.height() {
                let (sample, _) = ui.allocate_exact_size(
                    egui::vec2(length, field.rect.height()),
                    egui::Sense::hover(),
                );
                ui.painter().line_segment(
                    [sample.left_center(), sample.right_center()],
                    egui::Stroke::new(*width, ui.visuals().text_color()),
                );
            }
        });
    });
    note(ui, tr(language, "settings_minimum_path_stroke_help"));
}

fn apply_runtime_preferences(studio: &mut Studio, ctx: &egui::Context) {
    studio
        .diagnostics
        .set_enabled(studio.preferences.debug_mode);
    studio.grid = studio.preferences.display.grid_visible;
    studio.snap = studio.doc.snapping.enabled;
    let theme = match studio.preferences.display.theme {
        ThemePreference::System => egui::ThemePreference::System,
        ThemePreference::Light => egui::ThemePreference::Light,
        ThemePreference::Dark => egui::ThemePreference::Dark,
    };
    ctx.options_mut(|options| options.theme_preference = theme);
    super::ui::apply_ui_preferences(ctx, &studio.preferences);
}

fn language_label(language: LanguagePreference, value: LanguagePreference) -> String {
    match value {
        LanguagePreference::System => tr(language, "language_system"),
        LanguagePreference::English => tr(language, "language_english"),
        LanguagePreference::Italian => tr(language, "language_italian"),
    }
}

fn theme_label(language: LanguagePreference, value: ThemePreference) -> String {
    match value {
        ThemePreference::System => tr(language, "theme_system"),
        ThemePreference::Light => tr(language, "theme_light"),
        ThemePreference::Dark => tr(language, "theme_dark"),
    }
}

fn toolbar_icon_size_label(language: LanguagePreference, value: ToolbarIconSize) -> String {
    tr(
        language,
        match value {
            ToolbarIconSize::Small => "settings_icon_small",
            ToolbarIconSize::Medium => "settings_icon_medium",
            ToolbarIconSize::Large => "settings_icon_large",
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applying_defaults_preserves_current_file_snap_and_cancel_draft_is_isolated() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.snapping.enabled = true;
        app.doc.snapping.grid_step_mm = 2.;
        app.snap = true;
        let before = app.doc.clone();
        let mut editor = SettingsEditor::new(&app.preferences, None);
        editor.draft.snapping.grid_step_mm = 5.;
        assert_eq!(app.doc, before);
        app.preferences = editor.draft;
        apply_runtime_preferences(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.snap);
        let next = super::super::project_integration::new_project_document(&app.preferences);
        assert_eq!(next.snapping.grid_step_mm, 5.);
    }

    #[test]
    fn stroke_sample_tracks_the_draft_only_771() {
        let ctx = egui::Context::default();
        let preferences = Preferences::default();
        let mut editor = SettingsEditor::new(&preferences, None);
        for width in [0.5, 1.2, 6.] {
            editor.draft.display.minimum_path_stroke_px = width;
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawing_settings(ui, &mut editor.draft, None);
                });
            });
            assert!(out.shapes.iter().any(|entry| matches!(&entry.shape,
                egui::Shape::LineSegment {points, stroke} if stroke.width == width
                && points[1].x - points[0].x == FIELD_WIDTH && points[1].y == points[0].y)));
            assert_eq!(preferences.display.minimum_path_stroke_px, 0.5);
        }
    }

    #[test]
    fn editor_is_a_draft_until_apply() {
        let preferences = Preferences::default();
        let mut editor = SettingsEditor::new(&preferences, None);
        editor.draft.display.decimal_places = 5;
        editor.draft.display.toolbar_icon_size = ToolbarIconSize::Large;
        editor.draft.display.minimum_path_stroke_px = 2.5;
        editor.draft.display.white_page = false;
        editor.draft.creation.new_project_page_size_mm = [640.25, 480.125];
        editor.draft.creation.new_job_page_size_mm = [210.0, 297.0];
        editor.draft.motion.jog_feed_mm_min = 2_400.0;
        editor.draft.snapping.grid_step_mm = 0.25;
        assert_eq!(preferences.display.decimal_places, 2);
        assert_eq!(
            preferences.display.toolbar_icon_size,
            ToolbarIconSize::Medium
        );
        assert_eq!(preferences.display.minimum_path_stroke_px, 0.5);
        assert!(preferences.display.white_page);
        assert_eq!(
            preferences.creation.new_project_page_size_mm,
            [300.0, 220.0]
        );
        assert_eq!(preferences.creation.new_job_page_size_mm, [120.0, 80.0]);
        assert_eq!(preferences.motion.jog_feed_mm_min, 1_000.0);
        assert_eq!(preferences.snapping.base_grid_step_mm(), 1.0);
        assert_eq!(editor.draft.display.decimal_places, 5);
        assert_eq!(
            editor.draft.display.toolbar_icon_size,
            ToolbarIconSize::Large
        );
        assert_eq!(editor.draft.display.minimum_path_stroke_px, 2.5);
        assert!(!editor.draft.display.white_page);
        assert_eq!(
            editor.draft.creation.new_project_page_size_mm,
            [640.25, 480.125]
        );
        assert_eq!(editor.draft.creation.new_job_page_size_mm, [210.0, 297.0]);
        assert_eq!(editor.draft.motion.jog_feed_mm_min, 2_400.0);
        assert_eq!(editor.draft.snapping.base_grid_step_mm(), 0.25);
    }

    #[test]
    fn settings_failure_presentation_is_bilingual_and_preserves_exact_evidence() {
        let detail = "settings.json: invalid field private-Caffè";
        for (locale, expected) in [
            (
                super::super::localization::UiLocale::English,
                "Settings could not be saved",
            ),
            (
                super::super::localization::UiLocale::Italian,
                "Impossibile salvare le Impostazioni",
            ),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
            super::super::localization::set_locale(&ctx, locale);
            let before = Preferences::default();
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show_settings_error(ui, "settings.notice.save_failed", detail)
                        });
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
            assert_eq!(before, Preferences::default());
        }
    }
}

#[cfg(test)]
mod compact_settings_tests {
    use super::*;

    #[test]
    fn settings_tabs_and_confirmation_fit_compact_view_in_both_languages() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            for tab in SettingsTab::ALL {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                let mut app = Studio::initialize(&ctx, false, None);
                app.preferences.display.language = language;
                app.settings_editor = Some(SettingsEditor::new(&app.preferences, None));
                app.settings_editor.as_mut().unwrap().tab = tab;
                let before = app.preferences.clone();
                for _ in 0..4 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::Vec2::new(1000., 700.),
                            )),
                            ..Default::default()
                        },
                        |ctx| app.settings_editor_modal(ctx),
                    );
                }
                let rect = ctx
                    .data_mut(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new("settings-modal-test-rect"))
                    })
                    .unwrap();
                assert!(
                    rect.min.x >= 0.
                        && rect.min.y >= 0.
                        && rect.max.x <= 1000.
                        && rect.max.y <= 700.,
                    "{language:?} {tab:?}: {rect:?}"
                );
                assert_eq!(app.preferences, before);
            }
        }
    }
}

#[cfg(test)]
mod quick_preference_draft_tests {
    use super::*;
    use crate::app::view_preferences::ViewPreference;

    #[test]
    fn settings_modal_keeps_one_size_and_position_across_sections() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            for size in [
                egui::Vec2::new(900., 450.),
                egui::Vec2::new(1000., 700.),
                egui::Vec2::new(1710., 985.),
            ] {
                let mut rects = Vec::new();
                for tab in SettingsTab::ALL {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    let mut app = Studio::initialize(&ctx, false, None);
                    app.preferences.display.language = language;
                    app.settings_editor = Some(SettingsEditor::new(&app.preferences, None));
                    app.settings_editor.as_mut().unwrap().tab = tab;
                    for _ in 0..4 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    size,
                                )),
                                ..Default::default()
                            },
                            |ctx| app.settings_editor_modal(ctx),
                        );
                    }
                    rects.push(
                        ctx.data_mut(|data| {
                            data.get_temp::<egui::Rect>(egui::Id::new("settings-modal-test-rect"))
                        })
                        .unwrap(),
                    );
                }
                let first = rects[0];
                assert!(
                    rects.iter().all(|rect| {
                        (rect.min - first.min).length() < 0.5
                            && (rect.max - first.max).length() < 0.5
                    }),
                    "{language:?} {size:?}: {rects:?}"
                );
                assert!(first.width() <= MODAL_WIDTH + 2. * 14. + 2.);
            }
        }
    }

    #[test]
    fn settings_accessibility_keeps_named_choices_in_the_dialog_until_cancel() {
        use egui::accesskit::{Action, ActionRequest, NodeId, Role, TreeUpdate};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::typography::configure(&ctx);
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("settings.json");
        app.preferences.display.language = LanguagePreference::English;
        app.preferences.display.theme = ThemePreference::Light;
        preferences::save_preferences_atomic(&app.preferences_path, &app.preferences).unwrap();
        let before = app.preferences.clone();
        let bytes = std::fs::read(&app.preferences_path).unwrap();
        app.open_settings_editor();

        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.settings_editor_modal(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let click = |target| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })]
        };
        let escape = || {
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let inspect_dialog = |tree: &TreeUpdate, title: &str, fields: [(&str, &str); 2]| {
            let nodes: std::collections::HashMap<_, _> =
                tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
            let (&dialog_id, dialog) = nodes
                .iter()
                .find(|(_, n)| n.role() == Role::Dialog)
                .unwrap();
            assert!(!dialog.is_hidden() && dialog.is_modal());
            assert_eq!(dialog.label(), Some(title));
            assert!(dialog.bounds().is_some_and(|bounds| bounds.width() > 0.));
            let combo_ids: [NodeId; 2] = fields.map(|(caption, value)| {
                *dialog
                    .children()
                    .iter()
                    .find(|id| {
                        let node = nodes[*id];
                        node.role() == Role::ComboBox
                            && node.label().is_none()
                            && node.value() == Some(value)
                            && node
                                .labelled_by()
                                .iter()
                                .any(|id| nodes[id].value() == Some(caption))
                    })
                    .unwrap_or_else(|| panic!("missing {caption} with value {value}"))
            });
            (dialog_id, combo_ids)
        };

        frame(&mut app, vec![]);
        let open = frame(&mut app, vec![]);
        let english = [
            ("Language", "English"),
            ("LightBurn page", "Fit to artwork"),
        ];
        let (dialog, ids) = inspect_dialog(&open, "Settings", english);
        let option = |tree: &TreeUpdate| {
            let group = tree.nodes.iter().find(|(id, _)| *id == dialog).unwrap();
            tree.nodes
                .iter()
                .find(|(id, node)| {
                    group.1.children().contains(id) && node.label() == Some("Italiano")
                })
                .map(|(id, _)| *id)
        };
        frame(&mut app, click(ids[0]));
        assert!(option(&frame(&mut app, vec![])).is_some());
        frame(&mut app, escape());
        let popup_closed = frame(&mut app, vec![]);
        assert!(option(&popup_closed).is_none());
        assert_eq!(
            inspect_dialog(&popup_closed, "Settings", english),
            (dialog, ids)
        );

        frame(&mut app, click(ids[0]));
        let italian = option(&frame(&mut app, vec![])).unwrap();
        frame(&mut app, click(italian));
        let translated = frame(&mut app, vec![]);
        assert!(option(&translated).is_none());
        assert_eq!(translated.focus, ids[0]);
        assert_eq!(
            inspect_dialog(
                &translated,
                "Impostazioni",
                [
                    ("Lingua", "Italiano"),
                    ("Pagina LightBurn", "Adatta al disegno")
                ]
            ),
            (dialog, ids)
        );
        frame(&mut app, escape());
        let closed = frame(&mut app, vec![]);
        assert!(closed.nodes.iter().all(|(id, _)| *id != dialog));
        assert!(closed.nodes.iter().any(|(id, _)| *id == closed.focus));
        assert!(app.settings_editor.is_none());
        assert_eq!(app.preferences, before);
        assert_eq!(std::fs::read(&app.preferences_path).unwrap(), bytes);
        app.open_settings_editor();
        let reopened = frame(&mut app, vec![]);
        assert_eq!(
            inspect_dialog(&reopened, "Settings", english),
            (dialog, ids)
        );
    }

    #[test]
    fn lightburn_page_and_engraving_controls_edit_only_the_settings_draft() {
        use crate::preferences::LbrnPage;
        use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::typography::configure(&ctx);
        let mut app = Studio::initialize(&ctx, false, None);
        app.preferences.display.language = LanguagePreference::English;
        let before = app.preferences.clone();
        app.open_settings_editor();
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 900.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.settings_editor_modal(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let click = |tree: &TreeUpdate, text: &str| {
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    (node.role() == Role::ComboBox && node.value() == Some(text))
                        || node.label() == Some(text)
                })
                .unwrap_or_else(|| panic!("missing control {text}"))
                .0;
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })]
        };
        frame(&mut app, vec![]);
        let open = frame(&mut app, vec![]);
        frame(&mut app, click(&open, "Fit to artwork"));
        let popup = frame(&mut app, vec![]);
        frame(&mut app, click(&popup, "Custom size"));
        frame(&mut app, vec![]);
        assert_eq!(
            app.settings_editor
                .as_ref()
                .unwrap()
                .draft
                .creation
                .lbrn_page,
            LbrnPage::Custom
        );
        assert!(app.select_settings_section("drawing"));
        frame(&mut app, vec![]);
        let display = frame(&mut app, vec![]);
        frame(&mut app, click(&display, "Show engraving areas"));
        assert!(
            app.settings_editor
                .as_ref()
                .unwrap()
                .draft
                .display
                .engraving_areas
        );
        assert_eq!(before, app.preferences);
    }

    #[test]
    fn settings_escape_preserves_previously_saved_quick_choices() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("settings.json");
        assert!(
            app.change_view_preference(&ctx, ViewPreference::Language(LanguagePreference::Italian))
        );
        assert!(app.change_view_preference(&ctx, ViewPreference::Theme(ThemePreference::Dark)));
        let before = app.preferences.clone();
        let bytes = std::fs::read(&app.preferences_path).unwrap();
        app.open_settings_editor();
        let editor = app.settings_editor.as_mut().unwrap();
        assert_eq!(editor.draft, before);
        editor.draft.display.language = LanguagePreference::English;
        editor.draft.display.theme = ThemePreference::Light;
        editor.draft.display.toolbar_icon_size = ToolbarIconSize::Large;
        // Mount the modal before delivering Escape, as in a real open window.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1000.))),
                ..Default::default()
            },
            |ctx| app.settings_editor_modal(ctx),
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1000.))),
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.settings_editor_modal(ctx),
        );
        assert!(app.settings_editor.is_none());
        assert_eq!(app.preferences, before);
        assert_eq!(std::fs::read(&app.preferences_path).unwrap(), bytes);
        assert_eq!(
            super::super::localization::locale(&ctx),
            super::super::localization::UiLocale::Italian
        );
        assert!(ctx.style().visuals.dark_mode);
        app.open_settings_editor();
        assert_eq!(app.settings_editor.as_ref().unwrap().draft, before);
    }
}

#[cfg(test)]
mod search809 {
    use super::*;
    #[test]
    fn multilingual_captions_cover_all_sections_without_reading_values() {
        for (text, tab) in [
            ("LINGUA", SettingsTab::General),
            ("zoom interfaccia", SettingsTab::Display),
            ("grid contrast", SettingsTab::Drawing),
            ("vista vincolata", SettingsTab::Navigation),
            ("save page views", SettingsTab::Navigation),
            ("debug", SettingsTab::General),
            ("velocità jog", SettingsTab::LayerDefaults),
            ("line speed", SettingsTab::LayerDefaults),
            ("passo di rotazione", SettingsTab::Snap),
            ("endpoint", SettingsTab::Ai),
            ("cronologia", SettingsTab::Ai),
            ("tema", SettingsTab::Display),
            ("lbrn2", SettingsTab::General),
            ("Snap grid", SettingsTab::Snap),
            ("API key", SettingsTab::Ai),
            ("Backup", SettingsTab::Backup),
            ("Layer defaults", SettingsTab::LayerDefaults),
        ] {
            let hits = search::find(text);
            assert_eq!(hits.first().map(|h| h.tab), Some(tab), "{text}");
        }
        assert!(search::find("  ").is_empty());
        assert!(search::find("never-index-projects.spark").is_empty());
    }
    #[test]
    fn keyboard_jump_then_escape_preserves_draft_then_cancels() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("settings.json");
        let before = app.preferences.clone();
        app.open_settings_editor();
        let e = app.settings_editor.as_mut().unwrap();
        e.draft.display.grid_visible = !before.display.grid_visible;
        let draft = e.draft.clone();
        let frame = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(990., 560.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.settings_editor_modal(ctx),
            );
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![]);
        let mut find = key(egui::Key::F);
        if let egui::Event::Key { modifiers, .. } = &mut find {
            *modifiers = egui::Modifiers::COMMAND;
        }
        frame(&mut app, vec![find]);
        frame(&mut app, vec![egui::Event::Text("grid contrast".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        let e = app.settings_editor.as_mut().unwrap();
        assert_eq!(e.tab, SettingsTab::Drawing);
        assert_eq!(e.draft, draft);
        e.search.query = "zoom".into();
        frame(&mut app, vec![key(egui::Key::Escape)]);
        assert!(app
            .settings_editor
            .as_ref()
            .unwrap()
            .search
            .query
            .is_empty());
        frame(&mut app, vec![key(egui::Key::Escape)]);
        assert!(app.settings_editor.is_none());
        assert_eq!(app.preferences, before);
    }
}
