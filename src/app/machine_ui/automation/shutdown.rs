//! Only a user-initiated, stationary disconnect or quit may wait for air.
//! Keep the obligation across unrelated status updates, never across sessions.
use super::{form_controls, tr, Air, Event, Studio};
use crate::machine::RuntimeState;
use eframe::egui;
use std::time::{Duration, Instant};

pub(super) struct Guard {
    profile: String,
    epoch: u64,
    job: Option<String>,
    relay: Option<super::Monitor>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Disconnect,
    Quit { discard: bool },
    Lost,
}

pub(super) struct Pending {
    target: Target,
    deadline: Instant,
    sent: bool,
    failed: bool,
}

impl Studio {
    pub(super) fn track_air(&mut self, job: Option<String>) {
        if let (Some(epoch), Some(profile)) =
            (self.machine_action_epoch(), self.machine_ui.active())
        {
            self.machine_ui.automation.guard = Some(Guard {
                profile: profile.id.clone(),
                epoch,
                relay: if self.air_mode() == Air::External {
                    self.machine_ui.automation.run.clone()
                } else {
                    None
                },
                job,
            });
        }
    }

    pub(in crate::app::machine_ui) fn track_job_air(&mut self, plan: &crate::processing::Plan) {
        self.machine_ui.automation.manual = None;
        if self.air_mode() != Air::Disabled
            && (self.owns_air_output() || self.air_plan().whole_job || plan.needs_air())
        {
            self.track_air(Some(plan.id.clone()));
        }
    }

    pub(super) fn owns_air_output(&self) -> bool {
        self.machine_ui
            .automation
            .guard
            .as_ref()
            .is_some_and(|guard| {
                self.machine_ui.connected()
                    && self.machine_action_epoch() == Some(guard.epoch)
                    && self
                        .machine_ui
                        .active()
                        .is_some_and(|p| p.id == guard.profile)
            })
    }

    pub(in crate::app) fn air_exit_pending(&self) -> bool {
        self.machine_ui.automation.shutdown.is_some()
    }

    pub(in crate::app) fn machine_blocks_quit(&self) -> bool {
        self.machine_ui.start_job.is_some() || (self.machine_busy() && !self.manual_air_pending())
    }

    fn manual_air_pending(&self) -> bool {
        self.machine_ui
            .automation
            .manual
            .as_ref()
            .is_some_and(|last| last.confirmed.is_none())
    }

    pub(in crate::app::machine_ui) fn defer_air_disconnect(&mut self, ctx: &egui::Context) -> bool {
        if self.air_exit_pending() {
            return true;
        }
        // Never keep a running or stalled machine connected for an accessory.
        if self.machine_busy() && !self.manual_air_pending() {
            return false;
        }
        self.begin_air_exit(ctx, Target::Disconnect)
    }

    pub(in crate::app) fn begin_air_quit(&mut self, ctx: &egui::Context, discard: bool) -> bool {
        self.begin_air_exit(ctx, Target::Quit { discard })
    }

    fn begin_air_exit(&mut self, ctx: &egui::Context, target: Target) -> bool {
        if self.machine_ui.automation.guard.is_none() {
            return false;
        }
        // Join an existing Off request. Never issue a second one while waiting.
        let sent = self
            .machine_ui
            .automation
            .manual
            .as_ref()
            .is_some_and(|r| !r.on && r.confirmed.is_none());
        self.machine_ui.automation.shutdown = Some(Pending {
            target,
            deadline: self.air_deadline(),
            sent,
            failed: false,
        });
        self.poll_air_guard(ctx);
        true
    }

    // Exercise the real timeout dialog on a manually activated virtual device.
    // No command, settings change or physical connection is admitted here.
    #[cfg(debug_assertions)]
    pub(in crate::app) fn diagnostic_air_timeout(
        &mut self,
        ctx: &egui::Context,
    ) -> Result<(), &'static str> {
        if self.air_exit_pending()
            || !self.owns_air_output()
            || !self.manual_air_ready()
            || self
                .machine_ui
                .runtime
                .as_ref()
                .is_none_or(|r| r.profile().serial_port != "virtual://grbl")
            || !self
                .machine_ui
                .automation
                .manual
                .as_ref()
                .is_some_and(|r| r.on && r.confirmed.is_some())
        {
            return Err("Turn on manual air in the idle built-in simulator first");
        }
        self.machine_ui.automation.shutdown = Some(Pending {
            target: Target::Disconnect,
            deadline: Instant::now(),
            sent: false,
            failed: false,
        });
        self.poll_air_guard(ctx);
        Ok(())
    }

    fn air_deadline(&self) -> Instant {
        // Allow time for GRBL status, line acknowledgement and final Idle.
        let hook = self
            .device_actions()
            .filter(|s| s.air == Air::External)
            .and_then(|s| s.hook(Event::AirOff));
        Instant::now()
            + Duration::from_secs(10)
            + hook.map_or(Duration::ZERO, |h| {
                Duration::from_secs(h.timeout_s.into()) + Duration::from_millis(h.delay_ms.into())
            })
    }

    pub(in crate::app::machine_ui) fn poll_air_guard(&mut self, ctx: &egui::Context) {
        // A later action or another profile must not settle this guard.
        let relay = self
            .machine_ui
            .automation
            .guard
            .as_ref()
            .and_then(|guard| guard.relay.as_ref())
            .map(super::Monitor::status);
        if relay.is_some_and(|status| status.interrupted_off_confirmed) {
            self.machine_ui.automation.guard = None;
        }
        if let Some(guard) = &self.machine_ui.automation.guard {
            if !self.machine_ui.connected() {
                // The serial connection is already gone. Let the independent
                // relay report its bounded result before showing the alert.
                if relay.is_some_and(|s| !s.done && !s.unknown_air)
                    && self.machine_ui.automation.shutdown.is_none()
                {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
                self.machine_ui.automation.guard = None;
                if let Some(pending) = &mut self.machine_ui.automation.shutdown {
                    pending.failed = true;
                } else {
                    self.machine_ui.automation.shutdown = Some(Pending {
                        target: Target::Lost,
                        deadline: Instant::now(),
                        sent: false,
                        failed: true,
                    });
                }
                ctx.request_repaint();
                return;
            }
            if guard.job.is_some()
                && self.owns_air_output()
                && self.machine_ui.runtime.as_ref().is_some_and(|runtime| {
                    let status = runtime.status();
                    status.state == RuntimeState::Complete && status.plan_id == guard.job
                })
            {
                // A completed generated program includes its final Off barrier.
                self.machine_ui.automation.guard = None;
            }
        }
        let Some(mut pending) = self.machine_ui.automation.shutdown.take() else {
            return;
        };
        if pending.target == Target::Lost || pending.failed {
            self.machine_ui.automation.shutdown = Some(pending);
            return;
        }
        if self.machine_ui.automation.guard.is_none() {
            self.finish_air_exit(ctx, pending.target);
            return;
        }
        let failed = self
            .machine_ui
            .automation
            .run
            .as_ref()
            .is_some_and(|r| r.status().failed.is_some());
        if failed || Instant::now() >= pending.deadline || !self.owns_air_output() {
            pending.failed = true;
        } else if !self.manual_air_pending() {
            if pending.sent || self.request_air(ctx, false).is_err() {
                pending.failed = true;
            } else {
                pending.sent = true;
                pending.deadline = self.air_deadline();
            }
        }
        self.machine_ui.automation.shutdown = Some(pending);
        ctx.request_repaint_after(Duration::from_millis(40));
    }

    fn finish_air_exit(&mut self, ctx: &egui::Context, target: Target) {
        match target {
            Target::Disconnect => self.disconnect_now(),
            Target::Quit { discard } => self.continue_quit_after_air(ctx, discard),
            Target::Lost => {}
        }
    }

    fn retry_air_exit(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.machine_ui.automation.shutdown.take() else {
            return;
        };
        if let Some(run) = &self.machine_ui.automation.run {
            if run.status().failed == Some(Event::AirOff) {
                run.retry();
            }
        }
        self.begin_air_exit(ctx, pending.target);
    }

    fn cancel_air_exit(&mut self) {
        let Some(pending) = self.machine_ui.automation.shutdown.take() else {
            return;
        };
        if matches!(pending.target, Target::Quit { .. }) {
            self.cancel_close_request();
        }
        if self
            .machine_ui
            .automation
            .run
            .as_ref()
            .is_some_and(|r| r.status().failed.is_some_and(Event::air))
        {
            self.live_runtime_command("machine.stop");
        }
    }

    pub(in crate::app) fn air_exit_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.machine_ui.automation.shutdown else {
            return;
        };
        let target = pending.target;
        let failed = pending.failed;
        let lost = target == Target::Lost;
        let title = tr(
            ctx,
            if failed {
                "auto.off_failed"
            } else {
                "auto.stopping"
            },
        );
        let can_retry = self.owns_air_output()
            && self
                .machine_ui
                .automation
                .run
                .as_ref()
                .is_none_or(|run| run.status().failed != Some(Event::AirOn));
        let mut retry = false;
        let mut force = false;
        let mut cancel = false;
        let response = form_controls::named_dialog(ctx, "air-shutdown".into(), &title, |ui| {
            ui.set_width(460.);
            ui.heading(&title);
            ui.add_space(6.);
            if failed {
                ui.label(tr(ctx, if lost { "auto.lost" } else { "auto.check_pump" }));
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr(ctx, "auto.waiting"));
                });
            }
            ui.add_space(10.);
            ui.separator();
            ui.horizontal(|ui| {
                if failed && !lost {
                    let key = if target == Target::Disconnect {
                        "auto.disconnect_anyway"
                    } else {
                        "auto.quit_anyway"
                    };
                    force = ui
                        .add_sized([182., 32.], egui::Button::new(tr(ctx, key)))
                        .clicked();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if failed && !lost && can_retry {
                        retry = ui
                            .add_sized(
                                [112., 32.],
                                egui::Button::new(tr(ctx, "auto.retry")).fill(crate::app::BLUE),
                            )
                            .clicked();
                    }
                    cancel = ui
                        .add_sized(
                            [112., 32.],
                            egui::Button::new(tr(ctx, if lost { "auto.close" } else { "cancel" })),
                        )
                        .clicked();
                });
            });
        });
        if retry {
            self.retry_air_exit(ctx);
        } else if force {
            self.machine_ui.automation.shutdown = None;
            self.machine_ui.automation.guard = None;
            self.finish_air_exit(ctx, target);
        } else if cancel || response.should_close() {
            self.cancel_air_exit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::machine_ui::daily_integration_tests::{fixture, wait_idle};
    use crate::machine::automation::Settings;
    use crate::native_quit::QuitOrigin;

    fn ready(air: Air) -> (Studio, egui::Context) {
        let (mut app, ctx, ..) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let id = app.machine_ui.active().unwrap().id.clone();
        app.machine_ui.preferences.automations.insert(
            id,
            Settings {
                air,
                whole_job: false,
                hooks: vec![],
            },
        );
        (app, ctx)
    }

    fn wait(app: &mut Studio, ctx: &egui::Context, done: impl Fn(&Studio) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_machine(ctx);
            if done(app) {
                break;
            }
            assert!(Instant::now() < deadline, "{}", app.machine_ui.status);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn transmitted(app: &Studio) -> String {
        let wire = serde_json::to_value(app.machine_ui.wire_journal.snapshot().unwrap()).unwrap();
        wire["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["event"] == "tx")
            .map(|r| r["bytes_hex"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn air_shutdown_clean_quit_waits_for_one_m9_ack() {
        let (mut app, ctx) = ready(Air::M7);
        app.saved = app.doc.clone();
        app.unsaved_origin = false;
        app.request_air(&ctx, true).unwrap();
        wait(&mut app, &ctx, |a| !a.manual_air_pending());
        app.handle_close_request(&ctx, QuitOrigin::Viewport);
        assert!(app.air_exit_pending());
        assert_eq!(app.close_origin, Some(QuitOrigin::Viewport));
        wait(&mut app, &ctx, |a| !a.air_exit_pending());
        assert_eq!(transmitted(&app).matches("4d390a").count(), 1);
        assert!(app
            .machine_ui
            .automation
            .manual
            .as_ref()
            .is_some_and(|r| !r.on && r.confirmed.is_some()));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn air_shutdown_expired_request_never_retries_without_user_action() {
        let (mut app, ctx) = ready(Air::M8);
        assert!(app.diagnostic_air_timeout(&ctx).is_err());
        app.request_air(&ctx, true).unwrap();
        wait(&mut app, &ctx, |a| !a.manual_air_pending());
        app.diagnostic_air_timeout(&ctx).unwrap();
        for _ in 0..3 {
            app.poll_machine(&ctx);
            assert!(app.machine_ui.automation.shutdown.as_ref().unwrap().failed);
        }
        assert!(!transmitted(&app).contains("4d390a"));
        app.retry_air_exit(&ctx);
        wait(&mut app, &ctx, |a| !a.air_exit_pending());
        assert_eq!(transmitted(&app).matches("4d390a").count(), 1);
    }

    #[test]
    fn air_shutdown_disconnect_joins_inflight_on_then_waits_for_confirmed_off() {
        for air in [Air::M7, Air::M8] {
            let (mut app, ctx) = ready(air);
            let before = app.doc.clone();
            app.request_air(&ctx, true).unwrap();
            app.toggle_machine_connection(&ctx);
            assert!(app.air_exit_pending());
            assert!(!app
                .machine_ui
                .runtime
                .as_ref()
                .unwrap()
                .disconnect_requested());
            wait(&mut app, &ctx, |a| !a.air_exit_pending());
            assert!(app.machine_ui.automation.guard.is_none());
            assert!(app
                .machine_ui
                .runtime
                .as_ref()
                .is_none_or(|r| r.disconnect_requested()));
            assert_eq!(transmitted(&app).matches("4d390a").count(), 1);
            assert_eq!(before, app.doc);
        }
    }

    #[test]
    fn air_shutdown_no_unsolicited_output_or_duplicate_off() {
        let (mut app, ctx) = ready(Air::M8);
        assert!(!app.defer_air_disconnect(&ctx));
        app.request_air(&ctx, false).unwrap();
        wait(&mut app, &ctx, |a| !a.manual_air_pending());
        assert!(!app.begin_air_quit(&ctx, false));
        assert!(!app.defer_air_disconnect(&ctx));
        assert!(!app.manual_air_pending());
    }

    #[test]
    fn air_shutdown_cancel_does_not_discard_dirty_work_and_retry_preserves_intent() {
        let (mut app, ctx) = ready(Air::M7);
        app.request_air(&ctx, true).unwrap();
        wait(&mut app, &ctx, |a| !a.manual_air_pending());
        let before = app.doc.clone();
        app.unsaved_origin = true;
        app.handle_close_request(&ctx, QuitOrigin::Viewport);
        assert_eq!(app.pending.take().as_deref(), Some("quit"));
        app.machine_ui.preferences_error = Some("test".into());
        assert!(app.begin_air_quit(&ctx, true));
        assert!(app.machine_ui.automation.shutdown.as_ref().unwrap().failed);
        app.cancel_air_exit();
        assert!(app.close_origin.is_none());
        assert!(app.dirty());
        assert!(app.owns_air_output());
        assert_eq!(before, app.doc);
        assert!(app.defer_air_disconnect(&ctx));
        app.machine_ui.preferences_error = None;
        app.retry_air_exit(&ctx);
        wait(&mut app, &ctx, |a| !a.air_exit_pending());
        assert!(app.machine_ui.automation.guard.is_none());
        assert!(app.dirty());
    }

    #[test]
    fn air_shutdown_connection_loss_warns_without_contacting_next_session() {
        let (mut app, ctx) = ready(Air::M8);
        app.request_air(&ctx, true).unwrap();
        wait(&mut app, &ctx, |a| !a.manual_air_pending());
        app.machine_ui.request_disconnect().unwrap();
        wait(&mut app, &ctx, |a| a.air_exit_pending());
        assert!(app.machine_ui.automation.shutdown.as_ref().unwrap().target == Target::Lost);
        assert!(app.machine_ui.automation.guard.is_none());
        app.cancel_air_exit();
        assert!(!app.begin_air_quit(&ctx, false));
    }
}
