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

// Exact words, not floating-point comparisons or whitespace removal:
// neither a tiny non-zero axis nor "G1 0" may turn into a different request.
fn reviewed_origin(line: &str) -> Option<OriginAction> {
    let line = line.to_ascii_uppercase();
    let mut rest = line.as_str();
    let mut word = |token: &str| {
        if let Some(tail) = rest.strip_prefix(token) {
            rest = tail.trim_start_matches(' ');
            true
        } else {
            false
        }
    };
    if !word("G10") {
        return None;
    }
    let action = if word("L20") {
        OriginAction::Set
    } else if word("L2") {
        OriginAction::Clear
    } else {
        return None;
    };
    (word("P1") && word("X0") && word("Y0") && rest.is_empty()).then_some(action)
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
    if let Some(action) = reviewed_origin(line) {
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
            ) =>
            {
                ()
            }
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
                self.open_origin_review(ctx, action);
                if let Some(review) = &mut self.machine_ui.operation_review {
                    if let ReviewedOperation::Origin(_, _, source) = &mut review.operation {
                        review.detail = format!("Console  ·  {line}\n\n{}", review.detail);
                        *source = Some(line);
                        self.machine_ui.tools_open = false;
                    }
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
                self.machine_ui.tools_open = false;
                self.invalidate_daily_preview();
            }
            Err(error) => self.machine_ui.status = error,
        }
    }

    pub(super) fn console_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let available = self.console_session().is_some();
        let enabled = self.console_unlocked();
        ui.horizontal_wrapped(|ui| {
            ui.strong(tr(
                ctx,
                if enabled {
                    "console.enabled"
                } else {
                    "console.locked"
                },
            ));
            if ui
                .add_enabled(
                    available,
                    egui::Button::new(tr(
                        ctx,
                        if enabled {
                            "console.lock"
                        } else {
                            "console.enable"
                        },
                    )),
                )
                .clicked()
            {
                self.machine_ui.console.pending = None;
                if let Some(r) = &mut self.machine_ui.runtime {
                    r.enable_console(!enabled);
                }
            }
        });
        if !available {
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
        ui.horizontal_wrapped(|ui| self.console_input_row(ui, ctx, available, enabled));
        if available {
            ui.weak(tr(ctx, "console.hint"));
        }
    }

    pub(super) fn macro_draft_available(&self, line: &str) -> bool {
        let m = &self.machine_ui;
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
        let input = ui.add_enabled(
            available,
            egui::TextEdit::singleline(&mut self.machine_ui.console_input)
                .id(id)
                .font(egui::TextStyle::Monospace)
                .desired_width((ui.available_width() - 215.).max(40.)),
        );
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
        if ui
            .add_enabled(
                available,
                egui::Button::new(tr(
                    ctx,
                    if enabled {
                        "console.send"
                    } else {
                        "machine.send_query"
                    },
                )),
            )
            .clicked()
            || (available && enter)
        {
            self.send_console_line(ctx);
            if enter {
                input.request_focus();
            }
        }
        let line = self.machine_ui.console_input.trim();
        let valid = classify_macro(line).is_ok() && parse(line).is_some();
        let draft = self.macro_draft_available(line);
        if ui
            .add_enabled(valid && draft, egui::Button::new(tr(ctx, "console.macro")))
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
            self.machine_ui.macro_source = line.to_owned();
            self.open_machine_tool(MachineToolsTab::Macros);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn console_g10_only_exact_origin_requests_can_be_reviewed_and_never_used_as_macros() {
        for (line, action) in [
            ("G10 L20 P1 X0 Y0", OriginAction::Set),
            ("g10l20p1x0y0", OriginAction::Set),
            ("G10 L2  P1 X0 Y0", OriginAction::Clear),
            ("G10l2P1x0Y0", OriginAction::Clear),
        ] {
            assert_eq!(parse(line), Some(Entry::Origin(action)));
            assert!(classify_macro(line).is_err());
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
