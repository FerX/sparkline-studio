//! Evidence only. No transport access or control admission.
use super::*;
use crate::machine::parameters::{parse_values, valid, Values};
use localization::text;

pub(in crate::app) struct Report {
    title: String,
    identity: String,
    issues: Vec<String>,
    rows: Vec<(&'static str, String, String, bool)>,
}
fn compare(profile: &MachineProfile, values: &Values) -> Vec<(&'static str, String, String, bool)> {
    let mut rows = vec![];
    for (id, key, expected) in [
        (32, "check.laser", Some(1.)),
        (30, "check.max", Some(profile.s_max as f64)),
        (31, "check.min", Some(0.)),
        (13, "check.units", Some(0.)),
        (
            22,
            "check.home",
            (profile.homing == HomingAssumption::ControllerConfigured).then_some(1.),
        ),
        (130, "check.x", Some(profile.workspace_mm[0])),
        (131, "check.y", Some(profile.workspace_mm[1])),
    ] {
        if id >= 130 && !values.contains_key(&id) {
            continue;
        }
        let observed = values.get(&id);
        let different = observed
            .is_some_and(|s| !valid(id, s) || expected.is_some_and(|v| s.parse::<f64>() != Ok(v)));
        rows.push((
            key,
            expected.map_or_else(|| "—".into(), |v| v.to_string()),
            observed.cloned().unwrap_or_else(|| "—".into()),
            different,
        ));
    }
    rows
}
impl MachineUi {
    pub(super) fn compatibility_report(&self, ctx: &egui::Context, state: &str) -> Report {
        let presentation = self.controller_presentation(ctx);
        let mut report = Report {
            title: text(ctx, state),
            identity: presentation
                .identity
                .unwrap_or_else(|| text(ctx, "controller.unverified")),
            issues: presentation.reasons,
            rows: vec![],
        };
        if let Some(profile) = self.active() {
            let source = if profile.serial_port.starts_with("virtual://") {
                "check.sim"
            } else {
                "check.test"
            };
            report.title = format!(
                "{} · {} · {}",
                text(ctx, source),
                profile.name,
                report.title
            );
            report.identity = format!(
                "{}  →  {}",
                firmware_label(ctx, &profile.version_prefix),
                report.identity
            );
            if let Some(obs) = self
                .runtime
                .as_ref()
                .filter(|r| r.profile() == profile)
                .and_then(|r| r.status().observation.as_ref())
            {
                let s = &obs.settings;
                report.rows = compare(
                    profile,
                    &Values::from([
                        (32, u8::from(s.laser_mode).to_string()),
                        (13, u8::from(s.report_inches).to_string()),
                        (22, u8::from(s.homing_enabled).to_string()),
                        (30, s.spindle_max.to_string()),
                        (31, s.spindle_min.to_string()),
                    ]),
                );
                let b = &obs.coordinate_basis;
                report.rows.push((
                    "check.offset",
                    "0 / 0".into(),
                    format!("{} / {}", b.g92_mm[0], b.g92_mm[1]),
                    b.g92_mm[..2] != [0., 0.],
                ));
                report.rows.push((
                    "check.g54",
                    "—".into(),
                    format!("{} / {}", b.g54_mm[0], b.g54_mm[1]),
                    false,
                ));
            }
        }
        report
    }
    pub(super) fn compatibility_tools(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(last) = &self.last_check {
            ui.collapsing(text(ctx, "check.last"), |ui| last.show(ui, ctx));
        }
        ui.collapsing(text(ctx, "check.offline"), |ui| {
            ui.label(text(ctx, "check.help"));
            let edit = egui::TextEdit::multiline(&mut self.pasted_settings)
                .desired_rows(3)
                .char_limit(65537)
                .desired_width(f32::INFINITY);
            egui::ScrollArea::vertical()
                .id_salt("comparison-input")
                .max_height(90.)
                .show(ui, |ui| {
                    ui.add(edit);
                });
            if self.pasted_settings.is_empty() {
                return;
            }
            if ui.button(text(ctx, "check.clear")).clicked() {
                self.pasted_settings.clear();
                return;
            }
            let Some(p) = self.active() else {
                ui.label(text(ctx, "devices.select_first"));
                return;
            };
            match parse_values(self.pasted_settings.trim()) {
                Ok(values) => {
                    ui.strong(&p.name);
                    table(ui, ctx, &compare(p, &values));
                    ui.label(text(ctx, "check.physical"));
                }
                Err(_) => {
                    ui.colored_label(ui.visuals().error_fg_color, text(ctx, "grbl.invalid_file"));
                }
            }
        });
    }
}
fn table(ui: &mut egui::Ui, ctx: &egui::Context, rows: &[(&str, String, String, bool)]) {
    egui::Grid::new("comparison")
        .striped(true)
        .min_col_width(32.)
        .show(ui, |ui| {
            for k in ["check.field", "check.expected", "check.actual"] {
                ui.strong(text(ctx, k));
            }
            ui.end_row();
            for (k, expected, actual, diff) in rows {
                ui.label(text(ctx, k));
                ui.monospace(expected);
                if *diff {
                    ui.colored_label(ui.visuals().warn_fg_color, format!("{actual}  ≠"));
                } else {
                    ui.monospace(actual);
                }
                ui.end_row();
            }
        });
    ui.small(text(ctx, "check.legend"));
}
impl Report {
    fn show(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.strong(&self.title);
        ui.label(&self.identity);
        for issue in &self.issues {
            ui.colored_label(ui.visuals().warn_fg_color, issue);
        }
        ui.add_space(6.);
        if self.rows.is_empty() {
            ui.label(text(ctx, "check.empty"));
        } else {
            table(ui, ctx, &self.rows);
        }
        ui.add_space(6.);
        ui.label(text(ctx, "check.physical"));
    }
    pub(in crate::app) fn modal(&self, ctx: &egui::Context) -> (bool, bool) {
        let title = text(ctx, "check.title");
        let mut close = false;
        let mut report = false;
        let response =
            form_controls::named_dialog(ctx, egui::Id::new("connection-check"), &title, |ui| {
                ui.set_width((ctx.screen_rect().width() - 60.).clamp(260., 510.));
                ui.heading(&title);
                ui.separator();
                egui::ScrollArea::both()
                    .auto_shrink([false, true])
                    .max_height((ctx.screen_rect().height() - 162.).max(80.))
                    .show(ui, |ui| self.show(ui, ctx));
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    close = ui.button(text(ctx, "close")).clicked();
                    report = ui.button(text(ctx, "feedback.title")).clicked();
                });
            });
        (close || response.should_close(), report)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison801_partial_mismatch_and_untrusted_input() {
        let p = MachineProfile {
            id: "x".into(),
            name: "test".into(),
            baud: 115200,
            serial_port: "virtual://grbl".into(),
            workspace_mm: [380., 380.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: Default::default(),
            control_lines: Default::default(),
            homing: HomingAssumption::ControllerConfigured,
        };
        let r = compare(
            &p,
            &parse_values("$30=255\n$32=1\n$22=0\n$130=400").unwrap(),
        );
        assert_eq!(r.iter().filter(|row| row.3).count(), 3);
        assert_eq!(r[2].2, "—");
        for bad in ["$30=1000\n$30=0", "$32=1\nM3", "$30=NaN", "$X"] {
            assert!(parse_values(bad).is_err());
        }
    }
}
