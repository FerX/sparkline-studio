//! Local device settings and the operator side of the execution gate.
use super::{ExecutionSnapshot, Studio};
mod manual;
mod shutdown;
use crate::app::{
    editor_footer::EditorFooter, form_controls, localization::text as tr,
    numeric_stepper::DragValue,
};
use crate::machine::automation::{Action, Air, Event, Hook, Mode, Monitor, Run, Settings};
use eframe::egui;
use std::time::Duration;

#[derive(Default)]
pub(super) struct Panel {
    draft: Option<Draft>,
    run: Option<Monitor>,
    manual: Option<manual::Request>,
    guard: Option<shutdown::Guard>,
    shutdown: Option<shutdown::Pending>,
}
impl Panel {
    pub(super) fn pending_actions(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.status().done)
    }

    pub(super) fn configuration_blocked(&self) -> bool {
        self.guard.is_some() || self.shutdown.is_some() || self.pending_actions()
    }

    pub(super) fn open(&self) -> bool {
        self.shutdown.is_some()
            || self.draft.is_some()
            || self
                .run
                .as_ref()
                .is_some_and(|r| r.status().failed.is_some())
    }
}
struct Draft {
    id: String,
    name: String,
    config: Settings,
    selected: Event,
    test: Option<Monitor>,
    manual_note: Option<&'static str>,
    message: Option<&'static str>,
    error: Option<String>,
}
impl Studio {
    fn device_actions(&self) -> Option<&Settings> {
        self.machine_ui
            .preferences
            .automations
            .get(&self.machine_ui.active()?.id)
    }
    pub(in crate::app) fn air_mode(&self) -> Air {
        self.device_actions().map(|s| s.air).unwrap_or_default()
    }
    pub(in crate::app) fn air_plan(&self) -> crate::machine::automation::AirPlan {
        self.device_actions()
            .map(Settings::air_plan)
            .unwrap_or_default()
    }

    pub(super) fn prepare_automation(
        &mut self,
        snapshot: &mut ExecutionSnapshot,
        first_air: Option<bool>,
    ) -> Result<(), String> {
        let Some(mut settings) = self.device_actions().cloned() else {
            return Ok(());
        };
        if first_air.is_none() {
            // Imported comments are never instructions for local accessories.
            settings.hooks.retain(|hook| !hook.event.air());
            settings.air = Air::Disabled;
        }
        if self
            .machine_ui
            .active()
            .is_some_and(|p| p.serial_port.starts_with("virtual://"))
        {
            if settings.air == Air::External {
                return Err("External Air Assist is unavailable in simulation".into());
            }
            return Ok(());
        }
        if settings.hooks.is_empty() && settings.air == Air::Disabled {
            return Ok(());
        }
        if self
            .machine_ui
            .automation
            .run
            .as_ref()
            .is_some_and(|r| !r.status().done)
        {
            return Err("The previous device actions are still running".into());
        }
        let prior_air = settings.air == Air::External && self.owns_air_output();
        let mut run = Run::with_prior_air(settings, prior_air)?;
        run.initial_air_off = prior_air && first_air == Some(false);
        self.machine_ui.automation.run = Some(run.monitor());
        snapshot.automation = Some(run);
        Ok(())
    }

    pub(in crate::app) fn can_edit_actions(&self) -> bool {
        self.machine_ui.active().is_some()
            && !self.machine_ui.busy()
            && self.machine_ui.start_job.is_none()
            && self.machine_ui.preferences_error.is_none()
    }
    pub(in crate::app) fn edit_actions(&mut self) {
        let Some(profile) = self.machine_ui.active() else {
            return;
        };
        let imported =
            crate::preferences::transfer::operations::draft(&self.machine_ui.preferences, profile);
        self.machine_ui.automation.draft = Some(Draft {
            id: profile.id.clone(),
            name: profile.name.clone(),
            message: imported.as_ref().map(|_| "profile.inactive"),
            config: imported
                .or_else(|| self.device_actions().cloned())
                .unwrap_or_default(),
            selected: Event::Start,
            test: None,
            manual_note: None,
            error: None,
        });
    }
    pub(super) fn automation_button(&mut self, ui: &mut egui::Ui) {
        if ui
            .add_enabled(
                self.can_edit_actions(),
                egui::Button::new(tr(ui.ctx(), "auto.title")),
            )
            .on_hover_text(tr(ui.ctx(), "auto.hint"))
            .clicked()
        {
            self.edit_actions();
        }
    }

    pub(super) fn automation_modal(&mut self, ctx: &egui::Context) -> bool {
        if self.air_exit_pending() {
            return true;
        }
        if let Some(run) = &self.machine_ui.automation.run {
            let status = run.status();
            if let Some(event) = status.failed {
                let title = tr(ctx, "auto.failed");
                let response =
                    form_controls::named_dialog(ctx, "automation-failed".into(), &title, |ui| {
                        ui.set_width(410.);
                        ui.heading(&title);
                        ui.strong(tr(ctx, event.key()));
                        ui.label(tr(ctx, "auto.blocked"));
                        EditorFooter::below(ui, |footer, ui| {
                            footer.actions_with_text(
                                ui,
                                true,
                                &tr(ctx, "auto.abort"),
                                &tr(ctx, "auto.retry"),
                            )
                        })
                    });
                if response.inner.apply {
                    run.retry();
                } else if response.inner.cancel {
                    self.live_runtime_command("machine.stop");
                }
                return true;
            }
            if status.waiting.is_some() || status.warning.is_some() || status.unknown_air {
                let mut dismiss = false;
                egui::Area::new("automation-feedback".into())
                    .anchor(egui::Align2::CENTER_TOP, [0., 55.])
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        form_controls::dialog_frame(ctx).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if status.unknown_air {
                                    ui.colored_label(
                                        ui.visuals().warn_fg_color,
                                        tr(ctx, "auto.unknown"),
                                    );
                                } else if let Some(event) = status.waiting {
                                    ui.spinner();
                                    ui.label(format!(
                                        "{} · {}",
                                        tr(ctx, event.key()),
                                        tr(ctx, "auto.waiting")
                                    ));
                                } else if let Some(event) = status.warning {
                                    ui.label(format!(
                                        "{} · {}",
                                        tr(ctx, event.key()),
                                        tr(ctx, "auto.failed")
                                    ));
                                }
                                if status.done {
                                    dismiss = ui.button(tr(ctx, "auto.close")).clicked();
                                }
                            });
                        });
                    });
                if dismiss {
                    self.machine_ui.automation.run = None;
                }
            }
        }
        let Some(mut draft) = self.machine_ui.automation.draft.take() else {
            return false;
        };
        let title = format!("{} · {}", tr(ctx, "auto.title"), draft.name);
        let busy = self.machine_ui.busy() || self.machine_ui.start_job.is_some();
        let same_profile = self.machine_ui.active().is_some_and(|p| p.id == draft.id);
        let manual = same_profile
            && draft.config.air.is_native()
            && draft.config.air == self.air_mode()
            && self.manual_air_ready()
            && draft.test.is_none();
        let mut switch = None;
        let response = form_controls::named_dialog(ctx, "device-automation".into(), &title, |ui| {
            ui.set_width((ctx.screen_rect().width() - 60.).clamp(340., 680.));
            ui.heading(&title);
            ui.add_space(6.);
            egui::ScrollArea::vertical()
                .max_height((ctx.screen_rect().height() - 190.).max(230.))
                .show(ui, |ui| {
                    form_controls::outline_editable_controls(ui);
                    ui.horizontal_wrapped(|ui| {
                        let mut available = draft.config.air != Air::Disabled;
                        if ui
                            .checkbox(&mut available, tr(ctx, "auto.available"))
                            .changed()
                        {
                            draft.config.air = if available { Air::M8 } else { Air::Disabled };
                        }
                        if available {
                            ui.separator();
                            for (air, label) in [
                                (Air::M8, "M8".into()),
                                (Air::M7, "M7".into()),
                                (Air::External, tr(ctx, "auto.external")),
                            ] {
                                ui.selectable_value(&mut draft.config.air, air, label);
                            }
                        }
                        if draft.config.air.is_native() {
                            ui.separator();
                            for on in [true, false] {
                                if ui
                                    .add_enabled(
                                        manual,
                                        egui::Button::new(tr(
                                            ctx,
                                            if on {
                                                "auto.manual_on"
                                            } else {
                                                "auto.manual_off"
                                            },
                                        )),
                                    )
                                    .on_disabled_hover_text(tr(ctx, "auto.manual_hint"))
                                    .clicked()
                                {
                                    switch = Some(on);
                                }
                            }
                        }
                    });
                    if draft.config.air != Air::Disabled {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr(ctx, "auto.duration"));
                            ui.selectable_value(
                                &mut draft.config.whole_job,
                                false,
                                tr(ctx, "auto.per_layer"),
                            );
                            ui.selectable_value(
                                &mut draft.config.whole_job,
                                true,
                                tr(ctx, "auto.whole_job"),
                            );
                        });
                        ui.label(tr(
                            ctx,
                            if draft.config.whole_job {
                                "auto.whole_hint"
                            } else {
                                "auto.layer_hint"
                            },
                        ));
                    }
                    ui.small(tr(
                        ctx,
                        match draft.config.air {
                            Air::Disabled => "auto.hint",
                            Air::External => "auto.external_hint",
                            _ => "auto.dedicated",
                        },
                    ));
                    if let Some(key) = draft.manual_note {
                        ui.label(tr(ctx, key));
                    }
                    ui.add_space(6.);
                    ui.separator();
                    if draft.config.air == Air::External {
                        for hook in &mut draft.config.hooks {
                            if hook.event.air() {
                                hook.mode = Mode::Required;
                            }
                        }
                    }
                    ui.horizontal_top(|ui| {
                        let width = ui.available_width();
                        ui.vertical(|ui| {
                            ui.set_width((width * 0.30).min(188.));
                            if draft.test.is_some() {
                                ui.disable();
                            }
                            ui.strong(tr(ctx, "auto.event"));
                            for event in Event::ALL {
                                let name = tr(ctx, event.key());
                                let label = if draft.config.hook(event).is_some() {
                                    format!("●  {name}")
                                } else {
                                    name
                                };
                                if ui
                                    .add_sized(
                                        [ui.available_width(), 26.],
                                        egui::SelectableLabel::new(draft.selected == event, label),
                                    )
                                    .clicked()
                                {
                                    draft.selected = event;
                                    draft.message = None;
                                }
                            }
                        });
                        ui.add_space(6.);
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            draft.action_ui(ui);
                        });
                    });
                });
            ui.separator();
            let missing_pair = draft.config.air == Air::External
                && [Event::AirOn, Event::AirOff]
                    .iter()
                    .any(|&event| draft.config.hook(event).is_none());
            if missing_pair {
                ui.colored_label(ui.visuals().warn_fg_color, tr(ctx, "auto.missing_pair"));
            } else if let Some(error) = &draft.error {
                ui.colored_label(ui.visuals().error_fg_color, tr(ctx, "auto.invalid"));
                ui.collapsing(tr(ctx, "modifier.details"), |ui| {
                    ui.label(error);
                });
            }
            if busy && ui.button(tr(ctx, "machine.stop")).clicked() {
                self.live_runtime_command("machine.stop");
            }
            EditorFooter::below(ui, |footer, ui| {
                footer.actions_with_text(
                    ui,
                    !busy && same_profile && draft.test.is_none() && !missing_pair,
                    &tr(ctx, "cancel"),
                    &tr(ctx, "save"),
                )
            })
        });
        if let Some(on) = switch {
            if let Err(error) = self.request_air(ctx, on) {
                draft.error = Some(error);
            } else {
                draft.manual_note = Some(if on {
                    "auto.request_on"
                } else {
                    "auto.request_off"
                });
            }
        }
        if response.inner.cancel || response.should_close() {
            if let Some(test) = draft.test {
                test.cancel_test();
            }
            return true;
        }
        if response.inner.apply && same_profile && !busy {
            if self.owns_air_output()
                && self.device_actions().is_some_and(|old| {
                    old.air != draft.config.air
                        || [Event::AirOn, Event::AirOff]
                            .iter()
                            .any(|&e| old.hook(e) != draft.config.hook(e))
                })
            {
                draft.error = Some(tr(ctx, "auto.turn_off_first"));
                self.machine_ui.automation.draft = Some(draft);
                return true;
            }
            let mut next = self.machine_ui.preferences.clone();
            if draft.config == Settings::default() {
                next.automations.remove(&draft.id);
            } else {
                next.automations
                    .insert(draft.id.clone(), draft.config.clone());
            }
            if let Some(profile) = self.machine_ui.active() {
                crate::preferences::transfer::operations::consume_draft(&mut next, profile);
            }
            match self.machine_ui.preferences_store.save(&next) {
                Ok(()) => {
                    if self.device_actions() != next.automations.get(&draft.id) {
                        self.machine_ui.automation.manual = None;
                    }
                    self.machine_ui.preferences = next;
                    self.invalidate_daily_preview();
                    return true;
                }
                Err(error) => draft.error = Some(error),
            }
        }
        self.machine_ui.automation.draft = Some(draft);
        true
    }
}

impl Draft {
    fn action_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if let Some(run) = &self.test {
            let status = run.status();
            if status.done {
                self.message = Some(if status.warning.is_some() {
                    "auto.failed"
                } else {
                    "auto.success"
                });
                self.test = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        if self.test.is_some() {
            ui.disable();
        }
        let event = self.selected;
        let external = self.config.air == Air::External && event.air();
        ui.strong(tr(&ctx, event.key()));
        if event.air() && self.config.air == Air::Disabled {
            ui.label(tr(&ctx, "auto.inactive_air"));
        }
        let mut enabled = self.config.hook(event).is_some();
        if ui
            .checkbox(&mut enabled, tr(&ctx, "auto.enabled"))
            .changed()
        {
            self.config.hooks.retain(|h| h.event != event);
            if enabled {
                self.config.hooks.push(Hook::new(event));
            }
            self.message = None;
        }
        if !enabled {
            ui.label(tr(
                &ctx,
                if external {
                    "auto.external_hint"
                } else {
                    "auto.explain"
                },
            ));
            return;
        }
        let hook = self
            .config
            .hooks
            .iter_mut()
            .find(|h| h.event == event)
            .unwrap();
        let old = hook.clone();
        ui.horizontal(|ui| {
            for (action, key) in [
                (Action::Get, "GET"),
                (Action::Post, "POST"),
                (Action::Script, "Script"),
            ] {
                if ui.selectable_value(&mut hook.action, action, key).changed() {
                    hook.target.clear();
                    hook.field.clear();
                    hook.expected.clear();
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(if hook.action == Action::Script {
                tr(&ctx, "auto.path")
            } else {
                "URL".to_owned()
            });
            let width = (ui.available_width()
                - if hook.action == Action::Script {
                    44.
                } else {
                    0.
                })
            .max(100.);
            ui.add(
                egui::TextEdit::singleline(&mut hook.target)
                    .desired_width(width)
                    .char_limit(2048),
            );
            if hook.action == Action::Script
                && ui
                    .button("…")
                    .on_hover_text(tr(&ctx, "auto.browse"))
                    .clicked()
            {
                if let Some(file) = rfd::FileDialog::new().pick_file() {
                    if let Some(path) = file.to_str() {
                        hook.target = path.to_owned();
                    }
                }
            }
        });
        if hook.action != Action::Script {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr(&ctx, "auto.field"));
                ui.add(egui::TextEdit::singleline(&mut hook.field).desired_width(90.));
                ui.label("=");
                ui.add(egui::TextEdit::singleline(&mut hook.expected).desired_width(90.));
            });
        }
        if external {
            hook.mode = Mode::Required;
        }
        if external {
            ui.strong(tr(&ctx, "auto.required"));
        }
        if event.can_wait() && !external {
            ui.horizontal_wrapped(|ui| {
                for (mode, key) in [
                    (Mode::Async, "auto.async"),
                    (Mode::Wait, "auto.wait"),
                    (Mode::Required, "auto.required"),
                ] {
                    ui.selectable_value(&mut hook.mode, mode, tr(&ctx, key));
                }
            });
        }
        ui.small(tr(
            &ctx,
            match hook.mode {
                Mode::Async => "auto.notify",
                Mode::Wait => "auto.advisory",
                Mode::Required => "auto.blocked",
            },
        ));
        ui.horizontal_wrapped(|ui| {
            ui.label(tr(&ctx, "auto.timeout"));
            ui.add(DragValue::new(&mut hook.timeout_s).range(1..=60));
            if hook.mode != Mode::Async {
                ui.label(tr(&ctx, "auto.delay"));
                ui.add(DragValue::new(&mut hook.delay_ms).range(0..=30000));
            } else {
                hook.delay_ms = 0;
            }
        });
        if old != *hook {
            self.message = None;
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.test.is_none() && hook.validate().is_ok(),
                    egui::Button::new(tr(&ctx, "auto.test")),
                )
                .clicked()
            {
                self.message = None;
                match Run::test(hook.clone()) {
                    Ok(test) => self.test = Some(test),
                    Err(e) => self.error = Some(e),
                }
            }
            if self.test.is_some() {
                ui.spinner();
            }
            if let Some(key) = self.message {
                ui.label(tr(&ctx, key));
            }
        });
        ui.small(tr(
            &ctx,
            if hook.action == Action::Script {
                "auto.script_hint"
            } else {
                "auto.http_hint"
            },
        ));
    }
}
