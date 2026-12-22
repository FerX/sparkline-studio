//! On-demand controller console, saved macros and controller diagnostics.
use super::*;
use crate::machine::MacroClass;

/// The saved list keeps at least this height; a window too short for it scrolls
/// as a whole instead.
const MACRO_LIST_MIN_HEIGHT: f32 = 120.;

impl Studio {
    pub(in crate::app) fn machine_tools_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let width = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.).max(1.);
        #[cfg(test)]
        let mut buttons = Vec::new();
        for row in [
            (MachineToolsTab::Console, "connection.console", "console"),
            (MachineToolsTab::Macros, "machine.macros", "macros"),
            (MachineToolsTab::Parameters, "grbl.title", "settings"),
            (
                MachineToolsTab::Diagnostics,
                "connection.diagnostics",
                "diagnostics",
            ),
        ]
        .chunks_exact(2)
        {
            ui.horizontal(|ui| {
                for &(tab, key, icon) in row {
                    let label = localization::text(ctx, key);
                    let response = icons::sized_labeled_action(
                        ui,
                        icon,
                        &label,
                        !self.machine_busy(),
                        BLUE,
                        Vec2::new(width, 32.),
                        false,
                    )
                    .on_hover_text(label);
                    #[cfg(test)]
                    buttons.push((tab, response.rect));
                    if response.clicked() {
                        self.open_machine_tool(tab);
                    }
                }
            });
        }
        #[cfg(test)]
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("machine-tools-buttons-462"), buttons));
    }

    pub(super) fn open_machine_tool(&mut self, tab: MachineToolsTab) {
        self.machine_ui.macro_remove_pending = None;
        if tab == MachineToolsTab::Parameters {
            self.machine_ui.parameters = Some(super::parameters::Editor::open(self));
        }
        self.machine_ui.tools_tab = tab;
        self.machine_ui.tools_open = true;
    }

    /// Open the Macros window as its button does; the button is disabled while
    /// the machine is busy. Opening never loads, saves or runs a macro.
    pub(in crate::app) fn open_macro_manager(&mut self) -> bool {
        let available = !self.machine_busy();
        if available {
            self.open_machine_tool(MachineToolsTab::Macros);
        }
        available
    }

    /// Show the removal question of the first saved macro, as its bin does.
    /// Nothing is removed.
    pub(in crate::app) fn ask_first_macro_removal(&mut self) -> bool {
        let first = self.machine_ui.preferences.macros.first();
        self.machine_ui.macro_remove_pending = first.map(|entry| entry.id.clone());
        self.machine_ui.macro_remove_pending.is_some()
    }

    /// Show the run question of the first saved program macro, as its Run button
    /// does. A query macro runs at once, so it is never chosen. Nothing is sent.
    pub(in crate::app) fn ask_first_program_macro_run(&mut self, ctx: &egui::Context) -> bool {
        let program = self.machine_ui.preferences.macros.iter().find(|entry| {
            matches!(
                entry.validate(),
                Ok(MacroClass::LaserOff | MacroClass::ReviewedXyProgram)
            )
        });
        if let Some(entry) = program.cloned() {
            self.open_macro_review(ctx, &entry);
        }
        self.machine_ui.operation_review.is_some()
    }

    /// Show the refusal of commands a macro may not contain, as Save reports it.
    /// Only the unsaved draft and the status line change.
    pub(in crate::app) fn show_macro_save_refusal(&mut self) -> bool {
        self.machine_ui.macro_name = "Diagnostic draft".into();
        self.machine_ui.macro_source = "M3 S100".into();
        let refusal = crate::machine::classify_macro(&self.machine_ui.macro_source).err();
        let refused = refusal.is_some();
        if let Some(error) = refusal {
            self.machine_ui.status = error;
        }
        refused
    }

    /// Open the confirmation of a program macro; the machine receives nothing
    /// until it is confirmed there. Without an active device nothing happens.
    fn open_macro_review(&mut self, ctx: &egui::Context, entry: &CommandMacro) {
        let mut bytes = entry.source.as_bytes().to_vec();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        match ExecutionSnapshot::from_bytes(Arc::new(bytes)) {
            Ok(snapshot) => {
                if let Some(profile) = self.machine_ui.active().cloned() {
                    self.machine_ui.operation_review_error = None;
                    self.machine_ui.operation_review = Some(OperationReview {
                        title: localization::text_with(
                            ctx,
                            "machine.run_macro_review",
                            &[("name", entry.name.clone())],
                        ),
                        detail: localization::text_with(
                            ctx,
                            "machine.run_macro_detail",
                            &[("commands", entry.source.clone())],
                        ),
                        operation: if snapshot.program.contains_coordinate_write() {
                            ReviewedOperation::OriginMacro(snapshot)
                        } else {
                            ReviewedOperation::Program(snapshot)
                        },
                        revision: self.revision,
                        profile_id: profile.id,
                        position_guard: None,
                        frame_guard: None,
                    });
                    self.machine_ui.tools_open = false;
                }
            }
            Err(error) => self.machine_ui.status = error,
        }
    }

    pub(in crate::app) fn machine_tools_modal(&mut self, ctx: &egui::Context) {
        if !self.machine_ui.tools_open {
            return;
        }
        if self.machine_ui.tools_tab == MachineToolsTab::Parameters {
            self.parameter_dialog(ctx);
            return;
        }
        let title = localization::text(
            ctx,
            match self.machine_ui.tools_tab {
                MachineToolsTab::Parameters => "grbl.title",
                MachineToolsTab::Console => "connection.console",
                MachineToolsTab::Macros => "machine.macros",
                MachineToolsTab::Diagnostics => "connection.diagnostics",
            },
        );
        // Escape leaves a pending removal first, then closes the window.
        if self.machine_ui.macro_remove_pending.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.machine_ui.macro_remove_pending = None;
        }
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("machine-tool-modal-462")).frame(
            super::super::form_controls::dialog_frame(ctx).fill(super::super::ui::panel_fill(ctx)),
        );
        let response = super::super::form_controls::named_modal(ctx, modal, &title, |ui| {
            ui.set_width((ctx.screen_rect().width() - 64.).clamp(260., 620.));
            ui.heading(&title);
            ui.add_space(8.);
            let height = (ctx.screen_rect().height() - 200.).clamp(160., 540.);
            let macros = self.machine_ui.tools_tab == MachineToolsTab::Macros;
            if macros {
                // A bar that is visible at rest says the saved list continues.
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            }
            egui::ScrollArea::vertical()
                .id_salt(("machine-tool-body-462", self.machine_ui.tools_tab as u8))
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_enabled_ui(!self.machine_busy(), |ui| {
                        self.machine_tools_contents(ui, ctx, height)
                    });
                });
            ui.separator();
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 32.),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let button = icons::sized_labeled_action(
                        ui,
                        "close",
                        &localization::text(ctx, "close"),
                        true,
                        BLUE,
                        Vec2::new(100., 32.),
                        false,
                    );
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("machine-tool-close-462"), button.rect)
                    });
                    close = button.clicked();
                    if macros {
                        // The outcome of Save and Run stays in view beside Close,
                        // outside everything that scrolls.
                        let beside = egui::Layout::left_to_right(egui::Align::Center);
                        ui.with_layout(beside, |ui| {
                            ui.add_enabled_ui(!self.machine_busy(), |ui| {
                                self.machine_ui.machine_status_wrapped(ui, ctx)
                            });
                        });
                    }
                },
            );
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("machine-tool-bounds-462"),
                response.response.rect,
            )
        });
        if close || response.should_close() {
            self.machine_ui.console.pending = None;
            self.machine_ui.macro_remove_pending = None;
            self.machine_ui.tools_open = false;
        }
    }

    pub(super) fn submit_console_query(&mut self, ctx: &egui::Context, query: &str) {
        let query = query.trim();
        if !matches!(
            crate::machine::classify_macro(query),
            Ok(MacroClass::Status | MacroClass::Observation)
        ) {
            self.machine_ui
                .set_semantic_status(ctx, "machine.query_refused", &[]);
            return;
        }
        let result = self
            .machine_ui
            .runtime
            .as_mut()
            .ok_or_else(|| "Read-only queries require an idle connected controller".to_owned())
            .and_then(|runtime| runtime.query(query));
        match result {
            Ok(()) => {
                self.machine_ui.console.remember(query);
                self.machine_ui.last_query_request = Some(query.to_owned());
                self.machine_ui.set_semantic_status(
                    ctx,
                    "machine.query_queued",
                    &[("query", query.to_owned())],
                );
            }
            Err(error) => self.machine_ui.status = error,
        }
    }

    pub(in crate::app) fn machine_tools_contents(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        viewport_height: f32,
    ) {
        let content_top = ui.next_widget_position().y;
        if let Some(error) = &self.machine_ui.preferences_error {
            super::super::form_controls::error_details(ui, "machine.preferences_failed", error);
        }
        if self.machine_ui.tools_tab == MachineToolsTab::Console {
            self.console_controls(ui, ctx);
            let console_available =
                self.console_session().is_some() && self.machine_ui.console.pending.is_none();
            ui.horizontal_wrapped(|ui| {
                for (query, key) in [
                    ("?", "machine.query.status"),
                    ("$I", "machine.query.build"),
                    ("$$", "machine.query.settings"),
                    ("$G", "machine.query.modes"),
                    ("$#", "machine.query.offsets"),
                    ("$N", "machine.query.startup"),
                ] {
                    if ui
                        .add_enabled(
                            console_available,
                            egui::Button::new(localization::text(ctx, key)),
                        )
                        .on_hover_text(query)
                        .clicked()
                    {
                        self.submit_console_query(ctx, query);
                    }
                }
            });
            if let Some(query) = &self.machine_ui.last_query_request {
                ui.colored_label(
                    ui.visuals().hyperlink_color,
                    localization::text_with(
                        ctx,
                        "machine.query_requested",
                        &[("query", query.clone())],
                    ),
                );
            }
            ui.add_space(8.0);
            ui.separator();
            let records = self
                .machine_ui
                .runtime
                .as_ref()
                .map(|runtime| runtime.status().console_records.clone())
                .unwrap_or_default();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.machine_ui.runtime.is_some(),
                        egui::Button::new(localization::text(ctx, "machine.clear_console")),
                    )
                    .on_disabled_hover_text(localization::text(ctx, "machine.console_unavailable"))
                    .clicked()
                {
                    if let Some(runtime) = self.machine_ui.runtime.as_mut() {
                        if let Err(error) = runtime.clear_console() {
                            self.machine_ui.status = error;
                        }
                    }
                }
                if ui
                    .add_enabled(
                        !records.is_empty(),
                        egui::Button::new(localization::text(ctx, "machine.copy_console")),
                    )
                    .on_hover_text(localization::text(ctx, "machine.copy_console_hint"))
                    .on_disabled_hover_text(localization::text(ctx, "machine.console_empty"))
                    .clicked()
                {
                    ui.ctx().copy_text(records.join("\n"));
                }
                ui.checkbox(
                    &mut self.machine_ui.console.show_all,
                    localization::text(ctx, "console.all"),
                );
            });
            ui.separator();
            self.machine_status_line(ui, ctx);
            let used = ui.next_widget_position().y - content_top;
            let log_height =
                (viewport_height - used - ui.spacing().item_spacing.y).clamp(70., 220.);
            egui::ScrollArea::vertical()
                .id_salt("machine-console-rx")
                .min_scrolled_height(log_height)
                .max_height(log_height)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if records.is_empty() {
                        ui.weak(localization::text(ctx, "machine.console_empty"));
                    } else {
                        for record in &records {
                            if !self.machine_ui.console.show_all
                                && self.machine_ui.last_query_request.as_deref() != Some("?")
                                && super::console::routine(record)
                            {
                                continue;
                            }
                            let color = super::console::record_color(ui, record);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(record).monospace().color(color),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        }
                    }
                });
        }
        if self.machine_ui.tools_tab == MachineToolsTab::Macros {
            ui.label(super::super::typography::emphasis(
                ui,
                localization::text(ctx, "ui_review.macro_editor"),
            ));
            ui.label(localization::text(ctx, "machine.macros_help"));
            let name = ui.label(localization::text(ctx, "machine.macro_name"));
            ui.add(
                egui::TextEdit::singleline(&mut self.machine_ui.macro_name)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(name.id);
            let commands = ui.label(localization::text(ctx, "machine.reviewed_commands"));
            super::super::form_controls::bounded_multiline(
                ui,
                "machine-macro-source-scroll",
                130.,
                egui::TextEdit::multiline(&mut self.machine_ui.macro_source)
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(commands.id);
            if ui
                .button(localization::text(ctx, "machine.save_macro"))
                .clicked()
            {
                let entry = CommandMacro {
                    id: format!(
                        "macro-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                    ),
                    name: self.machine_ui.macro_name.trim().to_owned(),
                    source: self.machine_ui.macro_source.clone(),
                };
                match entry.validate() {
                    Ok(_) => {
                        let mut next = self.machine_ui.preferences.clone();
                        next.macros.push(entry);
                        match self.machine_ui.preferences_store.save(&next) {
                            Ok(()) => {
                                self.machine_ui.preferences = next;
                                self.machine_ui.macro_name.clear();
                                self.machine_ui.set_semantic_status(
                                    ctx,
                                    "machine.macro_saved",
                                    &[],
                                );
                            }
                            Err(error) => self.machine_ui.status = error,
                        }
                    }
                    Err(error) => self.machine_ui.status = error,
                }
            }
            ui.add_space(8.0);
            ui.separator();
            ui.label(super::super::typography::emphasis(
                ui,
                localization::text(ctx, "ui_review.saved_macros"),
            ));
            let entries = self.machine_ui.preferences.macros.clone();
            if entries.is_empty() {
                ui.weak(localization::text(ctx, "machine.macros_empty"));
            }
            let mut remove = None;
            let remove_label = localization::text(ctx, "machine.remove_saved_macro");
            // The saved list is the one scrolling part: it takes the height the
            // editor above leaves, so the editor stays in view while browsing.
            let used = ui.next_widget_position().y - content_top;
            let list_height =
                (viewport_height - used - ui.spacing().item_spacing.y).max(MACRO_LIST_MIN_HEIGHT);
            egui::ScrollArea::vertical()
                .id_salt("saved-macro-catalog")
                .max_height(list_height)
                .min_scrolled_height(list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.;
                    for entry in entries {
                        let id = ui.make_persistent_id(("macro-details", &entry.id));
                        let mut details =
                            egui::collapsing_header::CollapsingState::load_with_default_open(
                                ui.ctx(),
                                id,
                                false,
                            );
                        let confirming =
                            self.machine_ui.macro_remove_pending.as_deref() == Some(&entry.id);
                        let stacked = ui.available_width() < 400.;
                        if stacked {
                            ui.add(egui::Label::new(&entry.name).truncate())
                                .on_hover_text(&entry.name);
                        }
                        let row = Vec2::new(ui.available_width(), 32.);
                        let centred = egui::Layout::left_to_right(egui::Align::Center);
                        ui.allocate_ui_with_layout(row, centred, |ui| {
                            // Removal is immediate and permanent, so the bin
                            // asks first, in the same row.
                            if confirming {
                                let warning =
                                    localization::text(ctx, "machine.confirm_remove_macro");
                                let room = (ui.available_width() - 172.).max(40.);
                                ui.allocate_ui_with_layout(Vec2::new(room, 32.), centred, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&warning)
                                                .color(ui.visuals().warn_fg_color),
                                        )
                                        .wrap(),
                                    );
                                    if !stacked {
                                        ui.add(egui::Label::new(&entry.name).truncate())
                                            .on_hover_text(&entry.name);
                                    }
                                });
                                let trailing = egui::Layout::right_to_left(egui::Align::Center);
                                ui.with_layout(trailing, |ui| {
                                    // Cancel sits where the bin was: a second
                                    // click in place never deletes.
                                    if ui
                                        .button(localization::text(ctx, "settings_cancel"))
                                        .clicked()
                                    {
                                        self.machine_ui.macro_remove_pending = None;
                                    }
                                    if ui
                                        .button(localization::text(
                                            ctx,
                                            "machine.remove_macro_confirmed",
                                        ))
                                        .clicked()
                                    {
                                        self.machine_ui.macro_remove_pending = None;
                                        remove = Some(entry.id.clone());
                                    }
                                });
                                return;
                            }
                            let hint = localization::text(ctx, "machine.macro_details");
                            let toggle = details.show_toggle_button(
                                ui,
                                egui::collapsing_header::paint_default_icon,
                            );
                            if !details.is_open() {
                                toggle.clone().on_hover_text(&hint);
                            }
                            toggle.ctx.accesskit_node_builder(toggle.id, |node| {
                                node.set_role(egui::accesskit::Role::Button);
                                node.set_label(format!("{hint} · {}", entry.name));
                                node.set_expanded(details.is_open());
                            });
                            if !stacked {
                                let width = (ui.available_width() - 286.).max(60.);
                                ui.allocate_ui_with_layout(Vec2::new(width, 32.), centred, |ui| {
                                    ui.set_min_width(width);
                                    if ui
                                        .add(
                                            egui::Label::new(&entry.name)
                                                .truncate()
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_text(&entry.name)
                                        .clicked()
                                    {
                                        details.toggle(ui);
                                    }
                                });
                            }
                            if ui
                                .button(localization::text(ctx, "machine.load_macro"))
                                .clicked()
                            {
                                self.machine_ui.macro_name = entry.name.clone();
                                self.machine_ui.macro_source = entry.source.clone();
                            }
                            if ui
                                .button(localization::text(ctx, "machine.run_macro"))
                                .clicked()
                            {
                                match entry.validate() {
                                    Ok(MacroClass::Status | MacroClass::Observation) => {
                                        match self.machine_ui.runtime.as_mut() {
                                            Some(runtime) => match runtime.query(&entry.source) {
                                                Ok(()) => self.machine_ui.set_semantic_status(
                                                    ctx,
                                                    "machine.query_queued",
                                                    &[("query", entry.source.trim().to_owned())],
                                                ),
                                                Err(error) => self.machine_ui.status = error,
                                            },
                                            None => self.machine_ui.set_semantic_status(
                                                ctx,
                                                "machine.console_unavailable",
                                                &[],
                                            ),
                                        }
                                    }
                                    Ok(MacroClass::LaserOff | MacroClass::ReviewedXyProgram) => {
                                        if let Some(action) =
                                            crate::machine::macro_origin(entry.source.trim())
                                        {
                                            let outcome =
                                                self.origin_position_guard().and_then(|guard| {
                                                    let runtime =
                                                        self.machine_ui.runtime.as_mut().unwrap();
                                                    let admission =
                                                        runtime.origin_admission(&guard.profile)?;
                                                    runtime.change_origin(action, admission)
                                                });
                                            match outcome {
                                                Ok(()) => self.invalidate_daily_preview(),
                                                Err(error) => self.machine_ui.status = error,
                                            }
                                        } else {
                                            self.open_macro_review(ctx, &entry);
                                        }
                                    }
                                    Err(error) => self.machine_ui.status = error,
                                }
                            }
                            // The same bin that removes a saved position, at the
                            // far end of the row, away from Load and Run.
                            let trailing = egui::Layout::right_to_left(egui::Align::Center);
                            ui.with_layout(trailing, |ui| {
                                if icons::compact_button(ui, "delete", &remove_label, true)
                                    .clicked()
                                {
                                    self.machine_ui.macro_remove_pending = Some(entry.id.clone());
                                }
                            });
                        });
                        details.show_body_unindented(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt(("saved-macro-source", &entry.id))
                                .max_height(100.)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&entry.source).monospace(),
                                        )
                                        .selectable(true)
                                        .wrap(),
                                    );
                                });
                        });
                    }
                });
            if let Some(id) = remove {
                let mut next = self.machine_ui.preferences.clone();
                next.macros.retain(|entry| entry.id != id);
                match self.machine_ui.preferences_store.save(&next) {
                    Ok(()) => self.machine_ui.preferences = next,
                    Err(error) => self.machine_ui.status = error,
                }
            }
        }
        if self.machine_ui.tools_tab == MachineToolsTab::Diagnostics {
            self.machine_ui.compatibility_tools(ui, ctx);
            self.machine_ui.incident_ui(ui, ctx);
            ui.checkbox(
                &mut self.machine_ui.capture_next_connection,
                localization::text(ctx, "connection.capture_next"),
            );
            ui.small(localization::text(ctx, "connection.capture_warning"));
            if let Some(snapshot) = self
                .machine_ui
                .connection_capture
                .as_ref()
                .and_then(|c| c.snapshot())
            {
                ui.label(localization::text_with(
                    ctx,
                    "connection.capture_count",
                    &[
                        ("bytes", snapshot.captured_bytes.to_string()),
                        ("lost", snapshot.dropped_bytes.to_string()),
                    ],
                ));
                if ui
                    .button(localization::text(ctx, "connection.capture_clear"))
                    .clicked()
                {
                    self.machine_ui.connection_capture = None;
                }
            }
            ui.separator();
            self.machine_diagnostics(ui, ctx);
        }
        if self.machine_ui.tools_tab == MachineToolsTab::Diagnostics {
            ui.separator();
            self.machine_status_line(ui, ctx);
        }
    }
}
