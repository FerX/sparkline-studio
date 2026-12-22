//! Single-line controller input. The transport and GRBL editor own all writes.
use super::*;
use crate::machine::{classify_macro, MacroClass};
use localization::text as tr;

#[derive(Default)]
pub(super) struct Console {
    history: std::collections::VecDeque<String>,
    cursor: Option<usize>,
    draft: String,
    pub(super) pending: Option<(u64, String)>,
    pub(super) show_all: bool,
}

impl Console {
    pub(super) fn remember(&mut self, line: &str) {
        self.cursor = None;
        self.draft.clear();
        if self.history.back().is_none_or(|last| last != line) {
            if self.history.len() >= 50 {
                self.history.pop_front();
            }
            self.history.push_back(line.to_owned());
        }
    }

    fn recall(&mut self, up: bool, input: &mut String) {
        let n = self.history.len();
        if n == 0 || (!up && self.cursor.is_none()) {
            return;
        }
        if self.cursor.is_none() {
            self.draft.clone_from(input);
        }
        let i = self.cursor.unwrap_or(n);
        let next = if up { i.saturating_sub(1) } else { i + 1 };
        self.cursor = (next < n).then_some(next);
        input.clone_from(self.history.get(next).unwrap_or(&self.draft));
    }
}

// Ignore routine telemetry in the compact view. Never filter fault evidence.
pub(super) fn routine(line: &str) -> bool {
    line.starts_with("<Idle|")
        || line.starts_with("<Run|")
        || (line.starts_with('[') && line.contains(" ms TX ") && line.ends_with("] ?"))
}

pub(super) fn record_color(ui: &egui::Ui, line: &str) -> egui::Color32 {
    if line.contains("error:") || line.contains("ALARM:") || line.contains(" ms FAULT ") {
        ui.visuals().error_fg_color
    } else if line.contains(" ms TX ") {
        ui.visuals().hyperlink_color
    } else if line == "ok" || line.ends_with("] ok") {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    }
}

#[derive(Debug, PartialEq)]
enum Entry {
    Query,
    Setting(u32, String),
    Origin(OriginAction),
    Block,
}

fn parse(line: &str) -> Option<Entry> {
    if line.is_empty() || line.len() > 126 || !line.bytes().all(|b| (32..=126).contains(&b)) {
        return None;
    }
    if matches!(
        classify_macro(line),
        Ok(MacroClass::Status | MacroClass::Observation)
    ) {
        return Some(Entry::Query);
    }
    if let Some(setting) = line.strip_prefix('$') {
        let (key, value) = setting.split_once('=')?;
        if !key.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let id = key.parse().ok()?;
        return crate::machine::parameters::valid(id, value)
            .then(|| Entry::Setting(id, value.to_owned()));
    }
    if let Some(action) = crate::machine::macro_origin(line) {
        return Some(Entry::Origin(action));
    }
    // Parse compact words too. No comments, realtime bytes, coordinate writes,
    // power changes or arbitrary vendor M codes in the manual command lane.
    let mut rest = line;
    while !rest.is_empty() {
        let code = rest.as_bytes()[0].to_ascii_uppercase();
        let body = &rest[1..];
        let n = body
            .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '+' | '-'))
            .unwrap_or(body.len());
        let value = body[..n].parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        match code {
            b'M' if matches!(value, 5. | 7. | 8. | 9.) => (),
            b'S' if value == 0. => (),
            b'G' if matches!(
                value,
                0. | 1.
                    | 2.
                    | 3.
                    | 4.
                    | 17.
                    | 20.
                    | 21.
                    | 40.
                    | 49.
                    | 53.
                    | 54.
                    | 55.
                    | 56.
                    | 57.
                    | 58.
                    | 59.
                    | 61.
                    | 80.
                    | 90.
                    | 91.
                    | 91.1
                    | 92.1
                    | 93.
                    | 94.
            ) => {}
            b'X' | b'Y' | b'I' | b'J' | b'R' | b'F' | b'P' | b'L' | b'N' => (),
            _ => return None,
        }
        rest = body[n..].trim_start();
    }
    Some(Entry::Block)
}

impl Studio {
    pub(super) fn console_session(&self) -> Option<u64> {
        let m = &self.machine_ui;
        let r = m.runtime.as_ref()?;
        if m.active() != Some(r.profile())
            || m.start_job.is_some()
            || m.automation.configuration_blocked()
            || m.operation_review.is_some()
            || m.frame_editor.is_some()
        {
            return None;
        }
        r.console_session()
    }

    fn console_unlocked(&self) -> bool {
        self.console_session().is_some()
            && self
                .machine_ui
                .runtime
                .as_ref()
                .is_some_and(RuntimeHandle::console_enabled)
    }

    pub(super) fn send_console_line(&mut self, ctx: &egui::Context) {
        let Some(epoch) = self.console_session() else {
            return;
        };
        let line = self.machine_ui.console_input.trim_matches(' ').to_owned();
        let entry = parse(&line);
        if entry == Some(Entry::Query) {
            self.submit_console_query(ctx, &line);
            return;
        }
        if !self.console_unlocked() {
            self.machine_ui
                .set_semantic_status(ctx, "machine.query_refused", &[]);
            return;
        }
        match entry {
            Some(Entry::Setting(id, value)) => {
                self.machine_ui.console.remember(&line);
                self.machine_ui.parameters =
                    Some(parameters::Editor::from_console(self, id, value));
                self.machine_ui.tools_tab = MachineToolsTab::Parameters;
            }
            Some(Entry::Origin(action)) => {
                self.machine_ui.console.pending = None;
                let runtime = self.machine_ui.runtime.as_mut().unwrap();
                let result = runtime
                    .origin_admission(runtime.profile())
                    .and_then(|admission| runtime.change_origin(action, admission));
                match result {
                    Ok(()) => {
                        self.machine_ui.console.remember(&line);
                        self.machine_ui.console_input.clear();
                        self.machine_ui.last_query_request = None;
                        self.invalidate_daily_preview();
                    }
                    Err(error) => self.machine_ui.status = error,
                }
            }
            Some(Entry::Block) => self.machine_ui.console.pending = Some((epoch, line)),
            _ => self
                .machine_ui
                .set_semantic_status(ctx, "console.invalid", &[]),
        }
    }

    pub(super) fn confirm_console_line(&mut self) {
        let Some((epoch, line)) = self.machine_ui.console.pending.take() else {
            return;
        };
        if self.console_session() != Some(epoch)
            || !self.console_unlocked()
            || self.machine_ui.console_input.trim_matches(' ') != line
            || parse(&line) != Some(Entry::Block)
        {
            return;
        }
        let result = ExecutionSnapshot::from_bytes(Arc::new(format!("{line}\n").into_bytes()))
            .and_then(|snapshot| {
                self.machine_ui
                    .runtime
                    .as_mut()
                    .unwrap()
                    .start_console_block(epoch, snapshot)
            });
        match result {
            Ok(()) => {
                self.machine_ui.console.remember(&line);
                self.machine_ui.console_input.clear();
                self.machine_ui.last_query_request = None;
                self.invalidate_daily_preview();
            }
            Err(error) => self.machine_ui.status = error,
        }
    }

    pub(super) fn console_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let available = self.console_session().is_some();
        let enabled = self.console_unlocked();
        // Keep the action row stationary when the session toggle disappears.
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 32.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_height(32.);
                for (tab, key) in [
                    (MachineToolsTab::Console, "connection.console"),
                    (MachineToolsTab::Macros, "machine.macros"),
                ] {
                    if ui
                        .add_sized(
                            [100., 30.],
                            egui::Button::new(egui::RichText::new(tr(ctx, key)).strong())
                                .selected(self.machine_ui.tools_tab == tab),
                        )
                        .clicked()
                        && self.machine_ui.tools_tab != tab
                    {
                        self.machine_ui.console.pending = None;
                        self.open_machine_tool(tab);
                    }
                }
                if self.machine_ui.tools_tab == MachineToolsTab::Macros {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(profile) = self.machine_ui.active() {
                            let name = if profile.serial_port == "virtual://grbl" {
                                tr(ctx, "devices.virtual_grbl")
                            } else {
                                profile.name.clone()
                            };
                            ui.add(egui::Label::new(egui::RichText::new(name).weak()).truncate());
                        }
                    });
                    return;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let key = if enabled {
                        "console.lock"
                    } else {
                        "console.enable"
                    };
                    if !self.machine_busy()
                        && ui
                            .add_enabled(
                                available,
                                egui::Button::new(tr(ctx, key)).min_size(Vec2::new(72., 28.)),
                            )
                            .clicked()
                    {
                        self.machine_ui.console.pending = None;
                        if let Some(r) = &mut self.machine_ui.runtime {
                            r.enable_console(!enabled);
                        }
                    }
                    let description = if self.machine_busy() {
                        "console.busy"
                    } else if enabled {
                        "console.enabled"
                    } else {
                        "console.locked"
                    };
                    let text = tr(ctx, description);
                    ui.add(egui::Label::new(egui::RichText::new(&text).weak()).truncate())
                        .on_hover_text(text);
                });
            },
        );
        if ui.available_width() < 440. {
            ui.horizontal(|ui| self.motion_status(ui, false));
            ui.horizontal(|ui| self.motion_actions(ui, false));
        } else {
            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let width = ui.available_width() - 228. - gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 32.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| self.motion_status(ui, false),
                );
                self.motion_actions(ui, false);
            });
        }
        ui.separator();
    }

    pub(super) fn console_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let available = self.console_session().is_some();
        let enabled = self.console_unlocked();
        if !available && !self.machine_busy() {
            ui.weak(tr(ctx, "machine.console_unavailable"));
        }
        if !self.console_unlocked() {
            self.machine_ui.console.pending = None;
        }
        if let Some((_, line)) = self.machine_ui.console.pending.clone() {
            ui.colored_label(ui.visuals().warn_fg_color, tr(ctx, "console.warning"));
            ui.monospace(line);
            ui.horizontal(|ui| {
                if ui.button(tr(ctx, "cancel")).clicked() {
                    self.machine_ui.console.pending = None;
                }
                if ui.button(tr(ctx, "console.confirm")).clicked() {
                    self.confirm_console_line();
                }
            });
            return;
        }
        let command = enabled || self.machine_busy();
        ui.strong(tr(
            ctx,
            if command {
                "console.entry"
            } else {
                "machine.console_query"
            },
        ));
        ui.horizontal(|ui| self.console_input_row(ui, ctx, available, command));
        ui.horizontal_wrapped(|ui| {
            let hint = tr(ctx, "console.hint");
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width() - 132., 28.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(egui::Label::new(egui::RichText::new(&hint).weak()).truncate())
                        .on_hover_text(hint);
                },
            );
            self.console_macro_button(ui, ctx, available);
        });
    }

    pub(super) fn macro_draft_available(&self, line: &str) -> bool {
        let m = &self.machine_ui;
        if m.library.editing {
            return false;
        }
        m.macro_source == line
            || (m.macro_name.is_empty()
                && (m.macro_source.is_empty()
                    || m.macro_source == MACRO_EXAMPLE
                    || m.preferences
                        .macros
                        .iter()
                        .any(|entry| entry.source == m.macro_source)))
    }

    fn console_input_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        available: bool,
        enabled: bool,
    ) {
        let id = ui.make_persistent_id("controller-line");
        let focused = ctx.memory(|m| m.has_focus(id));
        if focused {
            let up = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
            let down =
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
            let m = &mut self.machine_ui;
            if up || down {
                m.console.recall(up, &mut m.console_input);
            }
            // A single-line widget would silently replace pasted line breaks.
            let rejected = ctx.input_mut(|i| {
                let len = i.events.len();
                i.events.retain(|e| match e {
                    egui::Event::Paste(s) => s.len() <= 126 && !s.chars().any(char::is_control),
                    _ => true,
                });
                len != i.events.len()
            });
            if rejected {
                m.console_input.clear();
                m.set_semantic_status(ctx, "console.invalid", &[]);
            }
        }
        let send_width = if enabled { 88. } else { 106. };
        let width = (ui.available_width() - send_width - ui.spacing().item_spacing.x).max(40.);
        let input = ui.add_enabled(
            available,
            egui::TextEdit::singleline(&mut self.machine_ui.console_input)
                .id(id)
                .font(egui::FontId::monospace(15.))
                .vertical_align(egui::Align::Center)
                .margin(egui::Margin::symmetric(10, 4))
                .min_size(Vec2::new(width, 36.))
                .desired_width(width - 20.),
        );
        #[cfg(test)]
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("console832-input"), input.interact_rect));
        if input.changed() {
            self.machine_ui.console.cursor = None;
        }
        let label = tr(
            ctx,
            if enabled {
                "console.command"
            } else {
                "machine.console_query"
            },
        );
        ctx.accesskit_node_builder(input.id, |node| node.set_label(label));
        let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let send = tr(
            ctx,
            if enabled {
                "console.send"
            } else {
                "machine.send_query"
            },
        );
        let mut button = egui::Button::new(egui::RichText::new(send).color(if available {
            Color32::WHITE
        } else {
            ui.visuals().text_color()
        }))
        .min_size(Vec2::new(send_width, 36.));
        if available {
            button = button.fill(BLUE);
        }
        if ui.add_enabled(available, button).clicked() || (available && enter) {
            self.send_console_line(ctx);
            if enter {
                input.request_focus();
            }
        }
    }

    fn console_macro_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, available: bool) {
        let line = self.machine_ui.console_input.trim();
        let valid = classify_macro(line).is_ok() && parse(line).is_some();
        let draft = self.macro_draft_available(line);
        if ui
            .add_enabled(
                available && valid && draft,
                egui::Button::new(tr(ctx, "console.macro")).min_size(Vec2::new(124., 28.)),
            )
            .on_disabled_hover_text(tr(
                ctx,
                if draft {
                    "machine.macro_source_refused"
                } else {
                    "console.draft"
                },
            ))
            .clicked()
        {
            self.machine_ui.library.editing = true;
            self.machine_ui.macro_source = line.to_owned();
            self.open_machine_tool(MachineToolsTab::Macros);
        }
    }
}

impl Studio {
    pub(super) fn console_queries(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let available =
            self.console_session().is_some() && self.machine_ui.console.pending.is_none();
        ui.horizontal_wrapped(|ui| {
            ui.strong(tr(ctx, "console.quick"));
            ui.weak(tr(ctx, "console.read_only"));
        });
        let queries = [
            ("?", "machine.query.status"),
            ("$I", "machine.query.build"),
            ("$$", "machine.query.settings"),
            ("$G", "machine.query.modes"),
            ("$#", "machine.query.offsets"),
            ("$N", "machine.query.startup"),
        ];
        let columns = if ui.available_width() >= 590. {
            6
        } else if ui.available_width() >= 310. {
            3
        } else {
            2
        };
        for row in queries.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                let width = (ui.available_width() + 5.) / columns as f32 - 5.;
                for &(query, key) in row {
                    let label = tr(ctx, key);
                    let response = ui
                        .add_enabled_ui(available, |ui| {
                            let response = ui.add_sized([width, 46.], egui::Button::new(""));
                            let center = response.rect.center();
                            let painter = ui.painter_at(response.rect);
                            for (dy, text, font, color) in [
                                (
                                    -9.,
                                    label.as_str(),
                                    egui::FontId::proportional(13.),
                                    ui.visuals().text_color(),
                                ),
                                (
                                    9.,
                                    query,
                                    egui::FontId::monospace(13.),
                                    ui.visuals().hyperlink_color,
                                ),
                            ] {
                                painter.text(
                                    center + Vec2::new(0., dy),
                                    egui::Align2::CENTER_CENTER,
                                    text,
                                    font,
                                    color,
                                );
                            }
                            ctx.accesskit_node_builder(response.id, |node| {
                                node.set_label(format!("{label} {query}"))
                            });
                            response
                        })
                        .inner
                        .on_hover_text(format!("{label} · {query}"));
                    if response.clicked() {
                        self.submit_console_query(ctx, query);
                    }
                }
            });
        }
    }

    pub(super) fn console_log(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        viewport_height: f32,
        top: f32,
    ) -> bool {
        let mut collapse = false;
        let records = self
            .machine_ui
            .runtime
            .as_ref()
            .map(|r| r.status().console_records.clone())
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            if self.machine_ui.tools_tab == MachineToolsTab::Macros {
                collapse = ui
                    .button(format!("−  {}", tr(ctx, "console.log")))
                    .clicked();
            } else {
                ui.strong(tr(ctx, "console.log"));
            }
            if let Some(query) = self.machine_ui.last_query_request.as_ref() {
                ui.label(
                    egui::RichText::new(query)
                        .monospace()
                        .color(ui.visuals().hyperlink_color),
                )
                .on_hover_text(localization::text_with(
                    ctx,
                    "machine.query_requested",
                    &[("query", query.clone())],
                ));
            }
            ui.add_space((ui.available_width() - 365.).max(0.));
            ui.checkbox(
                &mut self.machine_ui.console.show_all,
                tr(ctx, "console.all"),
            );
            if ui
                .add_enabled(
                    !records.is_empty(),
                    egui::Button::new(tr(ctx, "machine.copy_console")),
                )
                .on_hover_text(tr(ctx, "machine.copy_console_hint"))
                .on_disabled_hover_text(tr(ctx, "machine.console_empty"))
                .clicked()
            {
                ui.ctx().copy_text(records.join("\n"));
            }
            if ui
                .add_enabled(
                    self.console_session().is_some(),
                    egui::Button::new(tr(ctx, "machine.clear_console")),
                )
                .on_disabled_hover_text(tr(ctx, "machine.console_unavailable"))
                .clicked()
            {
                if let Some(runtime) = self.machine_ui.runtime.as_mut() {
                    if let Err(error) = runtime.clear_console() {
                        self.machine_ui.status = error;
                    }
                }
            }
        });
        let height = (viewport_height - (ui.next_widget_position().y - top) - 22.).max(70.);
        let log = egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(4.)
            .inner_margin(9.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height(height);
                ui.spacing_mut().item_spacing.y = 4.;
                egui::ScrollArea::vertical()
                    .id_salt("machine-console-rx")
                    .min_scrolled_height(height)
                    .max_height(height)
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let mut visible = false;
                        for record in &records {
                            if !self.machine_ui.console.show_all
                                && self.machine_ui.last_query_request.as_deref() != Some("?")
                                && routine(record)
                            {
                                continue;
                            }
                            visible = true;
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(record)
                                        .monospace()
                                        .color(record_color(ui, record)),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        }
                        if !visible {
                            ui.weak(tr(
                                ctx,
                                if records.is_empty() {
                                    "machine.console_empty"
                                } else {
                                    "console.filtered"
                                },
                            ));
                        }
                    });
            });
        #[cfg(test)]
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("console832-log"), log.response.rect));
        #[cfg(not(test))]
        let _ = log;
        collapse
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn console_g10_only_exact_origin_requests_are_macro_steps() {
        for (line, action) in [
            ("G10 L20 P1 X0 Y0", OriginAction::Set),
            ("g10l20p1x0y0", OriginAction::Set),
            ("G10 L2  P1 X0 Y0", OriginAction::Clear),
            ("G10l2P1x0Y0", OriginAction::Clear),
        ] {
            assert_eq!(parse(line), Some(Entry::Origin(action)));
            assert_eq!(classify_macro(line), Ok(MacroClass::ReviewedXyProgram));
        }
        for line in [
            "G10 L2 P1 X0",
            "G10 L20 P2 X0 Y0",
            "G10 L20 P1 X0 Y0 Z0",
            "G10 L20 P1 X0 Y0M3",
            "G10 L20 P1 X0 Y0 G0",
            "G10 L20 P1 X0 Y0;ok",
            "G10 L20 P1 X0 Y0\nM5",
            "G10 L20 P1 X0 X0 Y0",
            "G10 L20 P1 X1 Y0",
            "G10 L20 P1 X0 Y0.00000000001",
            "G10 L20 P1 X0 Y0\r",
            "G10 L2 P1 X0 Y0?",
            "G1 0 L20 P1 X0 Y0",
            "G10 L2 0 P1 X0 Y0",
            "G10 L20 P1 X0 Y0 $H",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn console803_routes_individual_lines_without_realtime_or_laser_bytes() {
        for line in ["?", "$G", "$$", "$I", "$#", "$N"] {
            assert_eq!(parse(line), Some(Entry::Query));
        }
        for line in ["G21", "g90g0x1y2", "M5 S0", "G4 P0.1"] {
            assert_eq!(parse(line), Some(Entry::Block));
        }
        for line in [
            "",
            "$G\nM5",
            "$H",
            "$J=G91X1",
            "$X",
            "$30=0",
            "$32=2",
            "$1=1\r",
            "!",
            "~",
            "G1X1?",
            "M3",
            "m04",
            "S20",
            "G1X1M03S1",
            "G10L20P1X1",
            "G92X0",
            "M 3",
            "G0Z1",
            "G0 (M3)",
            "G0Xè",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
        assert_eq!(parse("$110=6000"), Some(Entry::Setting(110, "6000".into())));
        assert_eq!(parse(&"G".repeat(127)), None);
    }

    #[test]
    fn console803_recall_preserves_draft_and_bounds() {
        let mut c = Console::default();
        for n in 0..70 {
            c.remember(&format!("F{n}"));
        }
        c.remember("F69");
        assert_eq!(c.history.len(), 50);
        let mut s = "draft".to_string();
        c.recall(true, &mut s);
        assert_eq!(s, "F69");
        c.recall(true, &mut s);
        assert_eq!(s, "F68");
        c.recall(false, &mut s);
        c.recall(false, &mut s);
        assert_eq!(s, "draft");
    }
}
