//! Read-only view of controller state and the evidence published by the runtime.

use crate::app::{controller_errors, localization, machine_status, Studio};
use crate::machine::{RuntimeState, RuntimeStatus};
use eframe::egui;

impl Studio {
    pub(super) fn machine_diagnostics(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(profile) = self.machine_ui.active() {
            ui.label(localization::text_with(
                ctx,
                "machine.diagnostics_target",
                &[
                    ("name", profile.name.clone()),
                    ("port", profile.serial_port.clone()),
                ],
            ));
        }
        let Some(runtime) = &self.machine_ui.runtime else {
            ui.label(localization::text(ctx, "connection.diagnostics_offline"));
            return;
        };
        let controller = self.machine_ui.controller_presentation(ctx);
        if controller.profile_changed {
            ui.label(localization::text(ctx, "controller.profile_changed"));
            ui.label(localization::text_with(
                ctx,
                "controller.runtime_target",
                &[
                    ("name", runtime.profile().name.clone()),
                    ("port", runtime.profile().serial_port.clone()),
                ],
            ));
        }
        if let Some(identity) = &controller.identity {
            ui.label(identity);
        }
        if !controller.reasons.is_empty() {
            ui.collapsing(localization::text(ctx, "controller.checks"), |ui| {
                for reason in &controller.reasons {
                    ui.label(reason);
                }
            });
        }
        let status = runtime.status();
        let presentation =
            if let Some(presentation) = self.machine_ui.controller_status_override(ctx) {
                presentation
            } else {
                machine_status::runtime_presentation(ctx, runtime)
            };
        let presentation = controller_errors::annotate(
            presentation,
            self.machine_ui
                .controller_error_explanation(ctx, &status.message),
        );
        let presentation =
            self.machine_ui
                .annotate_interruption(ctx, presentation, Some(&status.message));
        ui.strong(&presentation.summary);
        if let Some(guidance) = &presentation.guidance {
            ui.label(guidance);
        }
        if let Some(detail) = &presentation.detail {
            ui.collapsing(localization::text(ctx, "machine.incident_cause"), |ui| {
                ui.add(egui::Label::new(detail).selectable(true).wrap());
            });
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("machine-diagnostics")
            .max_height(360.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if !controller.profile_changed {
                    let fresh = runtime
                        .fresh_work_position(std::time::Duration::from_secs(2))
                        .is_some();
                    observed_controller(ui, ctx, status, fresh);
                }
                if status.progress.total_lines > 0 {
                    ui.label(localization::text_with(
                        ctx,
                        "machine.progress_acknowledged",
                        &[
                            (
                                "acknowledged",
                                status.progress.acknowledged_lines.to_string(),
                            ),
                            ("total", status.progress.total_lines.to_string()),
                        ],
                    ));
                }
                if !status.readiness_blockers.is_empty() {
                    ui.label(localization::text(ctx, "machine.diagnostics_blocked"));
                }
                if !controller.profile_changed {
                    ui.collapsing(localization::text(ctx, "modifier.details"), |ui| {
                        // Exact typed evidence, bounded by the observation parser and runtime.
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "{:#?}\n{:#?}",
                                    status.observation, status.readiness_blockers
                                ))
                                .monospace(),
                            )
                            .selectable(true)
                            .wrap(),
                        );
                    });
                }
            });
    }
}

fn observed_controller(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    status: &RuntimeStatus,
    fresh: bool,
) {
    if status.state != RuntimeState::Diagnostics {
        ui.label(localization::text(
            ctx,
            if fresh {
                "machine.position_fresh"
            } else {
                "machine.position_stale"
            },
        ));
    }
    if let Some(c) = status.coordinates {
        for (key, point) in [
            ("machine.diagnostics_work", c.work_mm),
            ("machine.diagnostics_machine", c.machine_mm),
            ("machine.diagnostics_wco", c.wco_mm),
        ] {
            ui.label(localization::text_with(
                ctx,
                key,
                &[
                    ("x", format!("{:.3}", point[0])),
                    ("y", format!("{:.3}", point[1])),
                ],
            ));
        }
    }
    if let Some(observation) = &status.observation {
        ui.separator();
        ui.weak(localization::text(ctx, "machine.diagnostics_observation"));
        ui.label(localization::text_with(
            ctx,
            "machine.diagnostics_build",
            &[("build", observation.build.version.clone())],
        ));
        ui.label(localization::text_with(
            ctx,
            "machine.diagnostics_power",
            &[
                ("min", observation.settings.spindle_min.to_string()),
                ("max", observation.settings.spindle_max.to_string()),
            ],
        ));
        let flag = |value| {
            localization::text(
                ctx,
                if value {
                    "machine.diagnostics_on"
                } else {
                    "machine.diagnostics_off"
                },
            )
        };
        ui.label(localization::text_with(
            ctx,
            "machine.diagnostics_modes",
            &[
                ("laser", flag(observation.settings.laser_mode)),
                ("homing", flag(observation.settings.homing_enabled)),
                (
                    "units",
                    if observation.settings.report_inches {
                        "in"
                    } else {
                        "mm"
                    }
                    .to_owned(),
                ),
            ],
        ));
        ui.add(
            egui::Label::new(observation.parser.modes.join(" "))
                .selectable(true)
                .wrap(),
        );
    } else {
        ui.label(localization::text(
            ctx,
            if matches!(
                status.state,
                RuntimeState::Connecting | RuntimeState::Observing
            ) {
                "machine.diagnostics_pending"
            } else {
                "machine.diagnostics_unavailable"
            },
        ));
    }
}
