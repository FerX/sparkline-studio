//! One menu projection and dispatch path for native and in-window hosts.
mod advanced;
#[cfg(test)]
mod daily_tests;
pub(super) mod document_actions;
pub(super) mod editor_actions;
mod organization;
pub(super) mod selection_actions;
mod workspace;

use super::selection_transform::{transform_action, TransformActions};
use super::*;
use crate::native_menu::{Action, Intent, Item, Section, Snapshot};
use document_actions::{Admission, DocumentActions};
use editor_actions::{EditorAction, EditorInput};
use selection_actions::{SelectionAction, SelectionActions};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MenuKey {
    locale: localization::UiLocale,
    focused: bool,
    editing: DocumentActions,
    tool_switch: bool,
    clipboard: bool,
    copy_settings: bool,
    select_tool: bool,
    pan_tool: bool,
    rotation_handles: bool,
    selection_controls: bool,
    transform_actions: TransformActions,
    selection_actions: SelectionActions,
    view: bool,
    camera: bool,
    grid: bool,
    file_fills: bool,
    engraving_areas: bool,
    snap: bool,
    revision: u64,
    ids: Vec<u64>,
    dark: bool,
    preparing: bool,
    node_arrange: (bool, bool),
    owner: (u64, u64, Option<u64>),
    recent: u64,
}

#[derive(PartialEq, Eq)]
pub(super) struct NativeMenuKey {
    menu: MenuKey,
    overflow_open: bool,
}

impl Studio {
    pub(super) fn page_navigation_allowed(&self, ctx: &egui::Context) -> bool {
        self.document_actions_admitted(self.command_input(ctx))
    }
    pub(super) fn menu_modal_open(&self) -> bool {
        self.welcome_open()
            || self.pdf_export.active()
            || self.chat_owns_project_input()
            || self.chat.media.modal()
            || self.interruption.open
            || self.feedback.open
            || self.about_open
            || self.updates.open
            || self.help_open
            || self.smooth_curve_review.is_some()
            || self.pending.is_some()
            || self.close_origin.is_some()
            || self.recovery_close_error.is_some()
            || self.import_review.is_some()
            || self.export_review.is_some()
            || self.verification.open
            || self.gcode_editor.is_some()
            || self.layer_editor.is_some()
            || self.materials_program_editor.is_some()
            || self.materials_panel.has_modal()
            || self.symbol_browser.is_some()
            || self.advanced_duplicate.is_some()
            || self.layer_removal.is_some()
            || self.bed_camera.open()
            || self.settings_editor.is_some()
            || self.optimization_editor.is_some()
            || self.workspace_dialog.is_some()
            || self.calibration_editor.is_some()
            || self.box_editor.is_some()
            || self.carton_editor.is_some()
            || self.poly_editor.is_some()
            || self.reference_sheet_viewer.is_some()
            || self.nesting_editor.is_some()
            || self.variable_text_editor.is_some()
            || self.variable_text_help.is_some()
            || self.machine_ui.modal_open()
            || self.scissors_confirmation_open()
            || self
                .text_editor
                .as_ref()
                .is_some_and(text_editor::TextEditor::has_modal)
            || self
                .text_path_editor
                .as_ref()
                .is_some_and(text_path_editor::TextPathEditor::has_modal)
    }

    fn menu_key(&self, ctx: &egui::Context) -> MenuKey {
        let input = self.command_input(ctx);
        let ids = self.selected_ids();
        let document = self.document_actions_admitted(input);
        MenuKey {
            locale: localization::locale(ctx),
            focused: input.focused,
            editing: self.document_actions_for(ctx, input, document, &ids),
            tool_switch: self.tool_switch_admitted(input),
            clipboard: !self.chat_owns_project_input() && self.can_paste_layer_settings(),
            copy_settings: !self.chat_owns_project_input() && self.can_copy_layer_settings(),
            select_tool: self.tool == Tool::Select,
            pan_tool: self.tool == Tool::Pan,
            rotation_handles: self.rotation_handles.enabled,
            selection_controls: self.selection_controls_available(),
            transform_actions: self.transform_actions(document),
            selection_actions: self.selection_actions(document),
            view: input.focused && !input.modal,
            camera: input.focused && (!input.modal || self.chat_owns_project_input()),
            grid: self.grid,
            file_fills: self.preferences.display.file_fills,
            engraving_areas: self.preferences.display.engraving_areas,
            snap: self.snap,
            revision: self.revision,
            ids,
            dark: ctx.style().visuals.dark_mode,
            preparing: self.job.is_some(),
            node_arrange: (
                self.node_editor.is_some() && self.node_arrangement_reason(2).is_none(),
                self.node_editor.is_some() && self.node_arrangement_reason(3).is_none(),
            ),
            owner: (self.doc.active_job, self.doc.active_page, self.editing_pool),
            recent: self.recent.generation(),
        }
    }

    pub(super) fn artwork_clipboard_input_available(&self, ctx: &egui::Context) -> bool {
        self.document_actions_admitted(self.command_input(ctx))
    }

    pub(super) fn menu_snapshot(&self, ctx: &egui::Context) -> Snapshot {
        self.menu_snapshot_for(ctx, &self.menu_key(ctx))
    }

    fn menu_snapshot_for(&self, ctx: &egui::Context, state: &MenuKey) -> Snapshot {
        organization::organize(ctx, self.menu_source_snapshot(ctx, state))
    }

    fn native_menu_snapshot(&self, ctx: &egui::Context, state: &NativeMenuKey) -> Snapshot {
        fn disable(item: &mut Item) {
            item.enabled = false;
            if let Some(section) = &mut item.submenu {
                section.items.iter_mut().for_each(disable);
            }
        }

        let mut snapshot = self.menu_snapshot_for(ctx, &state.menu);
        if state.overflow_open {
            disable(&mut snapshot.application_settings);
            for section in &mut snapshot.sections {
                section.items.iter_mut().for_each(disable);
            }
        }
        snapshot
    }

    fn menu_source_snapshot(&self, ctx: &egui::Context, state: &MenuKey) -> Snapshot {
        let item = |action, key, enabled, shortcut, shift, separator_before, checked| Item {
            action: Some(action),
            target: None,
            revision: None,
            submenu: None,
            icon_png: Some({
                let (key, creation) = advanced::action_icon(action);
                icons::menu_png(ctx, key, creation)
            }),
            title: localization::text(ctx, key),
            enabled,
            checked,
            key: shortcut,
            shift,
            separator_before,
        };
        let entry = |action, key, enabled, shortcut, shift, separator| {
            item(action, key, enabled, shortcut, shift, separator, None)
        };
        let command = |definition: &document_actions::Definition| {
            entry(
                definition.action,
                definition.title,
                state.editing.admission(definition).allowed(),
                definition.key,
                definition.shift,
                definition.separator_before,
            )
        };
        let mut snapshot = Snapshot {
            application_settings: entry(
                Action::Settings,
                "settings",
                state.view && state.editing.document,
                ",",
                false,
                false,
            ),
            sections: vec![
                Section {
                    key: "file",
                    title: localization::text(ctx, "file"),
                    items: document_actions::FILE.iter().map(command).collect(),
                },
                Section {
                    key: "edit",
                    title: localization::text(ctx, "edit"),
                    items: document_actions::EDIT.iter().map(command).collect(),
                },
                Section {
                    key: "view",
                    title: localization::text(ctx, "view"),
                    items: vec![
                        entry(
                            Action::FitPage,
                            "fit_active_page",
                            state.camera,
                            "",
                            false,
                            false,
                        ),
                        entry(Action::ZoomIn, "zoom_in", state.camera, "", false, false),
                        entry(Action::ZoomOut, "zoom_out", state.camera, "", false, false),
                        entry(
                            Action::ReferenceSheets,
                            "box.sheet.open",
                            state.view && !self.doc.reference_sheets.is_empty(),
                            "",
                            false,
                            true,
                        ),
                        item(
                            Action::ToggleGrid,
                            "grid",
                            state.view,
                            "",
                            false,
                            true,
                            Some(state.grid),
                        ),
                        item(
                            Action::ToggleFileFills,
                            "file_fills",
                            state.view,
                            "",
                            false,
                            false,
                            Some(state.file_fills),
                        ),
                        item(
                            Action::ToggleEngravingAreas,
                            "engraving_areas",
                            state.view,
                            "",
                            false,
                            false,
                            Some(state.engraving_areas),
                        ),
                        item(
                            Action::ToggleSnap,
                            "snap",
                            state.view,
                            "",
                            false,
                            false,
                            Some(state.snap),
                        ),
                    ],
                },
                Section {
                    key: "help",
                    title: localization::text(ctx, "menu.help"),
                    items: vec![
                        entry(
                            Action::Help,
                            "menu.help_contents",
                            state.view && state.editing.document,
                            "",
                            false,
                            false,
                        ),
                        entry(
                            Action::Feedback,
                            "feedback.menu",
                            (state.view || self.chat_owns_project_input())
                                && !self.feedback.open
                                && !self.about_open
                                && !self.updates.open
                                && self.settings_editor.is_none()
                                && self.advanced_duplicate.is_none(),
                            "",
                            false,
                            false,
                        ),
                        entry(
                            Action::SoftwareUpdates,
                            "updates.title",
                            state.view && state.editing.document,
                            "",
                            false,
                            true,
                        ),
                        entry(
                            Action::About,
                            "menu.about",
                            state.view && state.editing.document,
                            "",
                            false,
                            false,
                        ),
                    ],
                },
            ],
        };
        snapshot.sections[1]
            .items
            .extend(self.advanced_menu_items(ctx, state));
        let extra = |action, key| {
            let (icon, creation) = advanced::action_icon(action);
            Item {
                action: Some(action),
                target: None,
                revision: None,
                title: localization::text(ctx, key),
                enabled: match action {
                    Action::Measurement => state.editing.editor_input.admits(EditorAction::Open),
                    Action::Preview => state.editing.document && !state.preparing,
                    _ => state.editing.document,
                },
                checked: None,
                key: "",
                shift: false,
                separator_before: false,
                submenu: None,
                icon_png: Some(icons::menu_png(ctx, icon, creation)),
            }
        };
        snapshot.sections[0]
            .items
            .push(extra(Action::Devices, "devices"));
        snapshot.sections[0]
            .items
            .push(extra(Action::Optimization, "optimization"));
        snapshot.sections[0]
            .items
            .push(self.recent_menu_item(ctx, state.editing.document));
        snapshot.sections[2]
            .items
            .push(extra(Action::Measurement, "measure"));
        snapshot.sections[2]
            .items
            .push(extra(Action::Preview, "preview"));
        snapshot
            .sections
            .insert(2, self.workspace_menu_section(ctx, state));
        snapshot
    }

    pub(super) fn dispatch_menu(&mut self, ctx: &egui::Context, action: Action) -> bool {
        self.dispatch_menu_intent(
            ctx,
            Intent {
                action,
                target: None,
                revision: None,
            },
        )
    }

    pub(super) fn dispatch_menu_intent(&mut self, ctx: &egui::Context, intent: Intent) -> bool {
        self.dispatch_intent(ctx, intent, true, 1.)
    }

    pub(super) fn dispatch_document_toolbar(
        &mut self,
        ctx: &egui::Context,
        action: Action,
    ) -> bool {
        self.dispatch_intent(
            ctx,
            Intent {
                action,
                target: None,
                revision: None,
            },
            false,
            1.,
        )
    }

    pub(super) fn nudge_selection_shortcuts(&mut self, ctx: &egui::Context) {
        if !super::canvas::canvas_accepts_arrow_keys(ctx)
            || self
                .selection_actions(self.document_commands_available(ctx))
                .disabled_hint(SelectionAction::Nudge)
                .is_some()
        {
            return;
        }
        let mut steps = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                if modifiers.alt || modifiers.mac_cmd || (modifiers.command && !modifiers.ctrl) {
                    return true;
                }
                let action = match key {
                    Key::ArrowLeft => Action::NudgeLeft,
                    Key::ArrowRight => Action::NudgeRight,
                    Key::ArrowUp => Action::NudgeUp,
                    Key::ArrowDown => Action::NudgeDown,
                    _ => return true,
                };
                steps.push((
                    action,
                    super::numeric_stepper::modified_step(1., false, *modifiers),
                ));
                false
            });
        });
        for (action, step) in steps {
            self.dispatch_intent(
                ctx,
                Intent {
                    action,
                    target: None,
                    revision: None,
                },
                false,
                step,
            );
        }
    }

    fn dispatch_intent(
        &mut self,
        ctx: &egui::Context,
        intent: Intent,
        allow_text: bool,
        nudge_step: f64,
    ) -> bool {
        if self.chat_owns_project_input()
            && !matches!(
                intent.action,
                Action::ZoomIn | Action::ZoomOut | Action::FitPage | Action::Feedback
            )
        {
            return false;
        }
        if intent
            .revision
            .is_some_and(|revision| revision != self.revision)
        {
            return false;
        }
        let action = intent.action;
        // Revalidate against current state. Only contextual actions need the full menu.
        let text = if let Some(definition) = document_actions::definition(action) {
            if intent.target.is_some() || intent.revision.is_some() {
                return false;
            }
            match self.document_actions(ctx).admission(definition) {
                Admission::Text if allow_text => true,
                Admission::Document => false,
                Admission::Text | Admission::Blocked(_) => return false,
            }
        } else if let Some(entry) = transform_action(action) {
            let document = self.document_actions_admitted(self.command_input(ctx));
            if intent.target.is_some()
                || intent.revision.is_some()
                || self
                    .transform_actions(document)
                    .disabled_hint(entry)
                    .is_some()
            {
                return false;
            }
            false
        } else if let Some(entry) = SelectionAction::for_action(action) {
            if intent.target.is_some()
                || intent.revision.is_some()
                || self
                    .selection_actions(self.document_commands_available(ctx))
                    .disabled_hint(entry)
                    .is_some()
            {
                return false;
            }
            false
        } else if let Some(entry) = EditorAction::for_action(action) {
            let input = self.editor_input(ctx);
            if intent.target.is_some()
                || intent.revision.is_some()
                || !self.editor_input_admits(input, entry)
                || (entry.needs_source()
                    && self.editor_actions(input).disabled_hint(entry).is_some())
            {
                return false;
            }
            false
        } else {
            let snapshot = self.menu_snapshot(ctx);
            if !snapshot.actions().iter().any(|item| {
                item.action == Some(action)
                    && item.target == intent.target
                    && item.revision == intent.revision
                    && item.enabled
            }) {
                return false;
            }
            false
        };
        if text && matches!(action, Action::Undo | Action::Redo | Action::SelectAll) {
            let key = if action == Action::SelectAll {
                Key::A
            } else {
                Key::Z
            };
            let modifiers = egui::Modifiers::COMMAND
                | if action == Action::Redo {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                };
            ctx.input_mut(|input| {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                })
            });
            return true;
        }
        self.diagnostics
            .record(crate::diagnostics::EventKind::Menu { action });
        if self.node_editor.is_some() && matches!(action, Action::Undo | Action::Redo) {
            return self.node_history_request(ctx, action == Action::Redo);
        }
        match action {
            Action::Feedback => self.open_feedback(),
            Action::New => self.request("new"),
            Action::CloseWindow => {
                self.handle_close_request(ctx, crate::native_quit::QuitOrigin::Viewport)
            }
            Action::Open => self.request("open"),
            Action::OpenRecent => return intent.target.is_some_and(|id| self.open_recent(id)),
            Action::ClearRecentProjects => self.recent.clear(),
            Action::Save => {
                self.save(false);
            }
            Action::SaveAs => {
                self.save(true);
            }
            Action::ImportSvg => self.import(true),
            Action::ImportImage => self.import(false),
            Action::ExportSvg => self.export(),
            Action::ExportPdf => self.open_pdf_export(),
            Action::ReviewGcode => self.open_gcode_editor(),
            Action::Undo => self.undo_action(),
            Action::Redo => self.redo_action(),
            Action::Duplicate => {
                let offset = self.quick_duplicate_offset();
                self.apply_artwork(crate::commands::ArtworkCommand::Duplicate { offset });
            }
            Action::AdvancedDuplicate => return self.open_advanced_duplicate(ctx),
            Action::Delete => self.delete(),
            Action::SelectAll => {
                self.selection = self
                    .editable_objects()
                    .filter(|object| self.doc.artwork_visible(object))
                    .map(|object| object.id)
                    .collect();
                self.selected = self.selection.iter().next().copied();
            }
            Action::Cut if !text => {
                return self.start_artwork_clipboard(ctx, artwork_clipboard::Operation::Cut);
            }
            Action::Copy if !text => {
                return self.start_artwork_clipboard(ctx, artwork_clipboard::Operation::Copy);
            }
            Action::Cut => ctx.send_viewport_cmd(egui::ViewportCommand::RequestCut),
            Action::Copy => ctx.send_viewport_cmd(egui::ViewportCommand::RequestCopy),
            Action::Paste => {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                // A clipboard holding only a picture or files yields no text
                // event, so it is read here when no text field owns the Paste.
                if self.artwork_clipboard_input_available(ctx) {
                    self.request_system_paste(ctx);
                }
            }
            Action::FitPage => {
                if !self.chat_owns_project_input() {
                    self.return_to_page_editing();
                }
                self.fit = true;
            }
            Action::ReferenceSheets => self.open_reference_sheets(0),
            Action::ZoomIn => self.zoom_view(1.2),
            Action::ZoomOut => self.zoom_view(1. / 1.2),
            Action::ToggleGrid => {
                self.change_view_preference(
                    ctx,
                    view_preferences::ViewPreference::Grid(!self.grid),
                );
            }
            Action::ToggleFileFills => {
                self.change_view_preference(
                    ctx,
                    view_preferences::ViewPreference::FileFills(
                        !self.preferences.display.file_fills,
                    ),
                );
            }
            Action::ToggleEngravingAreas => {
                self.change_view_preference(
                    ctx,
                    view_preferences::ViewPreference::EngravingAreas(
                        !self.preferences.display.engraving_areas,
                    ),
                );
            }
            Action::ToggleSnap => {
                self.change_view_preference(
                    ctx,
                    view_preferences::ViewPreference::Snap(!self.snap),
                );
            }
            Action::Settings => self.open_settings_editor(),
            Action::Help => self.open_help_panel(),
            Action::SoftwareUpdates => self.open_updates(),
            Action::About => self.about_open = true,
            _ => {
                return self.dispatch_workspace_menu(action, intent.target)
                    || self.dispatch_advanced_menu(ctx, action, nudge_step)
            }
        }
        true
    }

    pub(super) fn dispatch_system_menu_intent(
        &mut self,
        ctx: &egui::Context,
        intent: Intent,
    ) -> bool {
        !Self::toolbar_overflow_owns_keyboard(ctx) && self.dispatch_menu_intent(ctx, intent)
    }

    pub(super) fn poll_system_menu(&mut self, ctx: &egui::Context) {
        for intent in crate::native_menu::take_actions() {
            self.dispatch_system_menu_intent(ctx, intent);
        }
    }

    pub(super) fn synchronize_system_menu(&mut self, ctx: &egui::Context) {
        if self.native_menu_active {
            let key = NativeMenuKey {
                menu: self.menu_key(ctx),
                overflow_open: Self::toolbar_overflow_is_open(ctx),
            };
            if self.last_menu_key.as_ref() != Some(&key) {
                if let Err(error) =
                    crate::native_menu::synchronize(&self.native_menu_snapshot(ctx, &key))
                {
                    crate::native_menu::unregister();
                    self.native_menu_active = false;
                    self.native_menu_error = Some(error);
                }
                self.last_menu_key = Some(key);
            }
        }
    }

    pub(super) fn window_system_menus(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let snapshot = self.menu_snapshot(ctx);
        for section in &snapshot.sections {
            ui.menu_button(&section.title, |ui| {
                self.window_menu_items(ui, ctx, &section.items);
                if section.key == "view" {
                    self.view_preference_feedback(ui, ctx);
                }
                if section.key == "file" {
                    ui.separator();
                    self.window_menu_items(
                        ui,
                        ctx,
                        std::slice::from_ref(&snapshot.application_settings),
                    );
                }
            });
        }
    }

    pub(super) fn window_menu_items(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        items: &[Item],
    ) {
        self.window_menu_items_with_disclosure(ui, ctx, items, false);
    }

    pub(super) fn window_menu_items_with_disclosure(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        items: &[Item],
        inline_groups: bool,
    ) {
        icons::menu_row_style(ui);
        let width = super::menu_style::content_width(
            ui,
            items.iter().map(|item| item.title.as_str()),
            true,
            items.iter().any(|item| item.submenu.is_some()),
        );
        ui.set_width(width);
        for item in items {
            if item.separator_before {
                ui.separator();
            }
            if let Some(section) = &item.submenu {
                ui.add_enabled_ui(item.enabled, |ui| {
                    if inline_groups {
                        super::menu_style::disclosure(ui, &item.title, section.key, |ui| {
                            self.window_menu_items_with_disclosure(ui, ctx, &section.items, true);
                        });
                        return;
                    }
                    let title = icons::submenu_label(ui, &item.title);
                    let response =
                        ui.menu_button(title, |ui| self.window_menu_items(ui, ctx, &section.items));
                    icons::submenu_glyph(ui, item.icon_png.as_ref(), response.response.rect);
                    #[cfg(test)]
                    super::menu_style::record_row(ui, &item.title, response.response.rect);
                });
            } else if let Some(action) = item.action {
                let response = icons::snapshot_menu_action(
                    ui,
                    item.icon_png.as_ref(),
                    &item.title,
                    item.enabled,
                    item.checked.unwrap_or(false),
                );
                #[cfg(test)]
                super::menu_style::record_row(ui, &item.title, response.rect);
                if inline_groups && response.gained_focus() {
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    ui.close_menu();
                    self.dispatch_menu_intent(
                        ctx,
                        Intent {
                            action,
                            target: item.target,
                            revision: item.revision,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn about_modal(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let mut close = false;
        let id = egui::Id::new("sparkline-about");
        let modal = super::form_controls::named_dialog(ctx, id, "SparkLine Studio", |ui| {
            ui.set_width(super::support::ABOUT_WIDTH);
            ui.heading("SparkLine Studio");
            ui.label(format!(
                "{} {} · {} {}",
                localization::text(ctx, "menu.version"),
                env!("CARGO_PKG_VERSION"),
                localization::text(ctx, "menu.build_revision"),
                crate::BUILD_REVISION.trim()
            ));
            ui.label(localization::text(ctx, "menu.about_description"));
            ui.label(env!("CARGO_PKG_LICENSE"));
            if ui
                .button(localization::text(ctx, "updates.title"))
                .clicked()
            {
                self.open_updates();
            }
            if self.updates.microsoft_store {
                ui.label(localization::text(ctx, "updates.microsoft_store"));
            }
            self.support_controls(ui);
            ui.collapsing(localization::text(ctx, "menu.font_credits"), |ui| {
                ui.label("Noto Sans CJK SC Regular");
                ui.label(super::typography::UI_FALLBACK_COPYRIGHT);
                egui::ScrollArea::vertical()
                    .max_height(140.0)
                    .show(ui, |ui| {
                        ui.label(super::typography::UI_FALLBACK_LICENSE);
                    });
            });
            ui.add_space(4.);
            let label = localization::text(ctx, "close");
            close = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                footer.dismiss(ui, &label)
            });
        });
        if close || modal.should_close() {
            self.about_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_overflow_disables_only_the_native_projection() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let shared = app.menu_snapshot(&ctx);
        assert!(item(&shared, Action::Duplicate).enabled);
        let blocked = app.native_menu_snapshot(
            &ctx,
            &NativeMenuKey {
                menu: app.menu_key(&ctx),
                overflow_open: true,
            },
        );
        assert!(blocked.actions().iter().all(|leaf| !leaf.enabled));
        assert!(item(&app.menu_snapshot(&ctx), Action::Duplicate).enabled);
        let restored = app.native_menu_snapshot(
            &ctx,
            &NativeMenuKey {
                menu: app.menu_key(&ctx),
                overflow_open: false,
            },
        );
        assert_eq!(restored, shared);
    }
    use crate::app::localization::{set_locale, UiLocale};

    #[test]
    fn disabled_everyday_reasons_follow_context_without_changing_menu_admission_270() {
        for locale in [UiLocale::English, UiLocale::Italian] {
            let (ctx, mut app) = fixture();
            set_locale(&ctx, locale);
            let before = app.doc.clone();
            for (action, reason) in [
                (Action::Undo, "toolbar.undo_empty"),
                (Action::Redo, "toolbar.redo_empty"),
                (Action::Paste, "toolbar.clipboard_empty"),
                (Action::Cut, "toolbar.need_selection"),
                (Action::Copy, "toolbar.need_selection"),
            ] {
                assert!(!item(&app.menu_snapshot(&ctx), action).enabled);
                assert_eq!(
                    app.document_actions(&ctx)
                        .admission(document_actions::definition(action).unwrap())
                        .disabled_hint(),
                    Some(reason)
                );
            }
            app.about_open = true;
            for action in [Action::New, Action::Save, Action::Undo, Action::Paste] {
                assert!(!item(&app.menu_snapshot(&ctx), action).enabled);
                assert_eq!(
                    app.document_actions(&ctx)
                        .admission(document_actions::definition(action).unwrap())
                        .disabled_hint(),
                    Some("toolbar.finish_operation")
                );
            }
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    pub(super) fn fixture() -> (egui::Context, Studio) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc
            .add("A", Geometry::Rectangle, [10., 10.], [20., 10.]);
        app.doc
            .add("B", Geometry::Rectangle, [40., 10.], [20., 10.]);
        app.saved = app.doc.clone();
        // Mirror the first native frame: a new Context has no focused input yet.
        let _ = ctx.run(Default::default(), |_| {});
        (ctx, app)
    }

    pub(super) fn item(snapshot: &Snapshot, action: Action) -> &Item {
        snapshot
            .actions()
            .into_iter()
            .find(|item| item.action == Some(action))
            .unwrap()
    }

    #[test]
    fn menu_projection_is_localized_unique_and_read_only() {
        let (ctx, app) = fixture();
        let before = app.doc.clone();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            let snapshot = app.menu_snapshot(&ctx);
            assert_eq!(
                snapshot.sections.iter().map(|s| s.key).collect::<Vec<_>>(),
                [
                    "file",
                    "edit",
                    "draw",
                    "object",
                    "workspace",
                    "machine",
                    "view",
                    "help"
                ]
            );
            let all = snapshot.actions();
            let identities = all
                .iter()
                .map(|i| i.action.unwrap() as isize)
                .collect::<BTreeSet<_>>();
            assert_eq!(all.len(), identities.len());
            assert!(all.iter().all(|i| !i.title.contains("[missing:")));
            let shortcuts = all
                .iter()
                .filter(|i| !i.key.is_empty())
                .map(|i| (i.key, i.shift))
                .collect::<Vec<_>>();
            assert_eq!(
                shortcuts.len(),
                shortcuts.iter().copied().collect::<BTreeSet<_>>().len()
            );
            assert_eq!(item(&snapshot, Action::ToggleGrid).checked, Some(app.grid));
            assert_eq!(item(&snapshot, Action::ToggleSnap).checked, Some(app.snap));
            assert!(!item(&snapshot, Action::Duplicate).enabled);
        }
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, 0);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn menu_duplicate_matches_canonical_transaction_and_undo_redo() {
        let (ctx, mut menu) = fixture();
        let (_, mut canonical) = fixture();
        menu.select_single(Some(1));
        canonical.select_single(Some(1));
        let before = menu.doc.clone();
        assert!(menu.dispatch_menu(&ctx, Action::Duplicate));
        canonical.apply_artwork(crate::commands::ArtworkCommand::Duplicate { offset: [5., 5.] });
        assert_eq!(menu.doc, canonical.doc);
        assert_eq!(menu.history.undo.len(), 1);
        assert!(menu.dispatch_menu(&ctx, Action::Undo));
        assert_eq!(menu.doc, before);
        assert!(menu.dispatch_menu(&ctx, Action::Redo));
        assert_eq!(menu.doc, canonical.doc);
        assert_eq!(menu.history.undo.len(), 1);
    }

    #[test]
    fn duplicate_shortcut_respects_the_open_pdf_review() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        let revision = app.revision;
        app.open_pdf_export();
        assert!(app.pdf_export.active());
        assert!(!item(&app.menu_snapshot(&ctx), Action::Duplicate).enabled);
        let modifiers = egui::Modifiers::COMMAND;
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: Key::D,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert_eq!(app.doc.objects.len(), before.objects.len());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn pdf_review_owns_escape_and_drawing_shortcuts() {
        let (ctx, mut app) = fixture();
        app.activate_tool(Tool::Rectangle);
        app.open_pdf_export();
        for key in [Key::Escape, Key::B, Key::M] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| app.shortcuts(ctx),
            );
            assert_eq!(app.tool, Tool::Rectangle, "{key:?}");
            assert!(app.drawing_session.is_none() && app.move_editor.is_none());
            assert!(app.pdf_export.active());
        }
    }

    #[test]
    fn reference_copy_availability_matches_canonical_clipboard_capture() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        app.doc
            .set_processing_policy(
                &[1],
                crate::document::ArtworkProcessingPolicy::ReferenceOnly,
            )
            .unwrap();
        let before = app.doc.clone();
        let canonical = crate::artwork_clipboard::capture(
            &app.doc,
            &app.selected_ids(),
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert_eq!(
            item(&app.menu_snapshot(&ctx), Action::Copy).enabled,
            canonical.is_ok()
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        app.doc
            .set_processing_policy(&[1], crate::document::ArtworkProcessingPolicy::Any)
            .unwrap();
        let tool = crate::palette::PaletteKey::Tool1;
        app.doc.layers[0].palette_key = Some(tool);
        app.doc.layers[0].color = tool.display_rgb();
        app.doc.layers[0].enabled = false;
        app.doc.validate().unwrap();
        let before = app.doc.clone();
        let canonical = crate::artwork_clipboard::capture(
            &app.doc,
            &app.selected_ids(),
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert_eq!(
            item(&app.menu_snapshot(&ctx), Action::Copy).enabled,
            canonical.is_ok()
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn generated_calibration_group_copy_is_disabled_before_canonical_refusal() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let group = app
            .doc
            .create_group(app.editing_location(), "Generated", &[1])
            .unwrap();
        app.doc
            .groups
            .iter_mut()
            .find(|candidate| candidate.id == group)
            .unwrap()
            .source = Some(crate::document::GeneratorSource::Calibration(Box::new(
            crate::calibration::StoredCalibration {
                schema_version: 1,
                config: crate::calibration::CalibrationConfig::default(),
                publication: None,
                results: vec![],
            },
        )));
        let before = app.doc.clone();
        let canonical = crate::artwork_clipboard::capture(
            &app.doc,
            &app.selected_ids(),
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert!(canonical.is_err());
        assert!(!item(&app.menu_snapshot(&ctx), Action::Copy).enabled);
        assert!(!app.dispatch_menu(&ctx, Action::Copy));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn stale_native_admission_cannot_bypass_modal_or_background_viewport() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        assert!(item(&app.menu_snapshot(&ctx), Action::Duplicate).enabled);
        let before = app.doc.clone();
        app.about_open = true;
        assert!(!app.dispatch_menu(&ctx, Action::Duplicate));
        assert!(!app.dispatch_menu(&ctx, Action::New));
        assert!(!app.dispatch_menu(&ctx, Action::ZoomIn));
        app.about_open = false;
        let _ = ctx.run(
            egui::RawInput {
                focused: false,
                ..Default::default()
            },
            |_| {},
        );
        assert!(!app.dispatch_menu(&ctx, Action::Delete));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn text_menu_commands_never_change_artwork_or_its_history() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        app.apply_artwork(crate::commands::ArtworkCommand::Duplicate { offset: [5., 5.] });
        let before = app.doc.clone();
        let revision = app.revision;
        let text_id = egui::Id::new("menu-text-fixture");
        egui::text_edit::TextEditState::default().store(&ctx, text_id);
        ctx.memory_mut(|m| m.request_focus(text_id));
        for action in [
            Action::Undo,
            Action::Redo,
            Action::SelectAll,
            Action::Cut,
            Action::Copy,
            Action::Paste,
        ] {
            assert!(app.dispatch_menu(&ctx, action), "{action:?}");
        }
        assert!(!app.dispatch_menu(&ctx, Action::Delete));
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(
            ctx.input(|i| i
                .events
                .iter()
                .filter(|e| matches!(e, egui::Event::Key { .. }))
                .count()),
            3
        );
    }

    #[test]
    fn close_window_action_uses_dirty_review_without_replacing_artwork() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        assert!(app.dispatch_menu(&ctx, Action::Duplicate));
        let before = app.doc.clone();
        let history = app.history.undo.len();
        assert!(app.dispatch_menu(&ctx, Action::CloseWindow));
        assert_eq!(app.pending.as_deref(), Some("quit"));
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), history);
        app.cancel_close_request();
        app.pending = None;
        assert_eq!(app.doc, before);
        assert!(app.close_origin.is_none());
    }

    #[test]
    fn menu_new_reuses_dirty_review_and_quit_cancels_about_ownership() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        app.dispatch_menu(&ctx, Action::Duplicate);
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::New));
        assert_eq!(app.pending.as_deref(), Some("new"));
        assert_eq!(app.doc, before);
        app.pending = None;
        app.about_open = true;
        app.handle_close_request(&ctx, crate::native_quit::QuitOrigin::Viewport);
        assert!(!app.about_open);
        assert_eq!(app.pending.as_deref(), Some("quit"));
        assert_eq!(app.doc, before);
    }

    #[test]
    fn incremental_zoom_preserves_far_page_view_center_and_document() {
        let (ctx, mut app) = fixture();
        let rect = egui::Rect::from_min_size(egui::pos2(84., 136.), egui::vec2(1200., 800.));
        app.view_zoom_rect = Some(rect);
        app.zoom = 1.77;
        app.offset = egui::vec2(-4300., -900.);
        let before = app.doc.clone();
        let center = rect.size() / 2.;
        let world = (center - app.offset) / app.zoom;
        for _ in 0..3 {
            app.dispatch_menu(&ctx, Action::ZoomOut);
        }
        assert!(((center - app.offset) / app.zoom - world).length() < 0.001);
        for _ in 0..3 {
            app.dispatch_menu(&ctx, Action::ZoomIn);
        }
        assert!((app.zoom - 1.77).abs() < 0.00001);
        assert!((app.offset - egui::vec2(-4300., -900.)).length() < 0.002);
        app.zoom_view(100.);
        assert_eq!(app.zoom, 16.);
        assert!(((center - app.offset) / app.zoom - world).length() < 0.001);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn menu_view_preferences_are_atomic_and_camera_only_actions_do_not_edit() {
        let (ctx, mut app) = fixture();
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("prefs.json");
        let before = app.doc.clone();
        let grid = app.grid;
        assert!(app.dispatch_menu(&ctx, Action::ToggleGrid));
        assert_eq!(app.grid, !grid);
        assert_eq!(
            crate::preferences::load_preferences(&app.preferences_path)
                .preferences
                .display
                .grid_visible,
            !grid
        );
        let fills = app.preferences.display.file_fills;
        assert!(app.dispatch_menu(&ctx, Action::ToggleFileFills));
        assert_eq!(app.preferences.display.file_fills, !fills);
        assert_eq!(
            crate::preferences::load_preferences(&app.preferences_path)
                .preferences
                .display
                .file_fills,
            !fills
        );
        assert_eq!(
            item(&app.menu_snapshot(&ctx), Action::ToggleFileFills).checked,
            Some(!fills)
        );
        assert!(!app.preferences.display.engraving_areas);
        assert!(app.dispatch_menu(&ctx, Action::ToggleEngravingAreas));
        assert_eq!(
            item(&app.menu_snapshot(&ctx), Action::ToggleEngravingAreas).checked,
            Some(true)
        );
        let display = crate::preferences::load_preferences(&app.preferences_path)
            .preferences
            .display;
        assert!(display.engraving_areas);
        assert_eq!(display.file_fills, !fills);
        let zoom = app.zoom;
        app.dispatch_menu(&ctx, Action::ZoomIn);
        app.dispatch_menu(&ctx, Action::ZoomOut);
        assert!((app.zoom - zoom).abs() < 1e-6);
        app.dispatch_menu(&ctx, Action::FitPage);
        assert!(app.fit);
        std::fs::write(&app.preferences_path, "invalid").unwrap();
        app.dispatch_menu(&ctx, Action::ToggleGrid);
        assert_eq!(app.grid, !grid);
        assert!(app.quick_view_error.is_some());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn selection_and_help_use_existing_scopes_without_machine_activation() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        app.dispatch_menu(&ctx, Action::SelectAll);
        assert_eq!(app.selected_ids(), vec![1, 2]);
        app.dispatch_menu(&ctx, Action::Help);
        assert!(app.help_open);
        assert!(!app.machine_busy());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn updates_own_their_dialog_in_help_and_escape_leaves_artwork_unchanged() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        let snapshot = app.menu_snapshot(&ctx);
        let help = snapshot.sections.iter().find(|s| s.key == "help").unwrap();
        assert!(help
            .items
            .iter()
            .any(|i| i.action == Some(Action::SoftwareUpdates) && i.enabled));
        assert!(app.dispatch_menu(&ctx, Action::SoftwareUpdates));
        assert!(app.updates.open && app.menu_modal_open() && !app.about_open);
        assert!(!app.dispatch_menu(&ctx, Action::About));
        assert!(!app.dispatch_menu(&ctx, Action::New));
        let _ = ctx.run(Default::default(), |ctx| app.updates_modal(ctx));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.updates_modal(ctx),
        );
        assert!(!app.updates.open);
        assert_eq!(before, app.doc);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn fallback_menu_renders_and_about_esc_closes_without_history() {
        let (ctx, mut app) = fixture();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.window_system_menus(ui, ctx));
            });
        }
        app.dispatch_menu(&ctx, Action::About);
        assert!(app.about_open);
        let _ = ctx.run(Default::default(), |ctx| app.about_modal(ctx));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.about_modal(ctx),
        );
        assert!(!app.about_open);
        assert!(app.history.undo.is_empty());
    }
}
