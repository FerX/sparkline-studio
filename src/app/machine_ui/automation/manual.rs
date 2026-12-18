//! Manual requests belong to the saved device and the current connection only.
use super::{tr, Air, ExecutionSnapshot, Run, Settings, Studio};
use crate::machine::RuntimeState;
use eframe::egui;
use std::{sync::Arc, time::Instant};

pub(super) struct Request {
    profile: String,
    epoch: u64,
    plan: String,
    pub(super) on: bool,
    pub(super) confirmed: Option<Instant>,
}

fn manual_snapshot(
    mut settings: Settings,
    on: bool,
    simulated: bool,
) -> Result<ExecutionSnapshot, String> {
    let air = settings.air;
    if air == Air::Disabled || (air == Air::External && simulated) {
        return Err("Manual air command unavailable".into());
    }
    let mut snapshot = ExecutionSnapshot::from_bytes(Arc::new(air.command(on).to_vec()))?;
    if air == Air::External {
        // Use the ordinary idle barrier and retry gate, never project lifecycle hooks.
        settings.hooks.retain(|hook| hook.event.air());
        snapshot.automation = Some(Run::new(settings)?);
    }
    Ok(snapshot)
}

impl Studio {
    fn simulated_air(&self) -> bool {
        self.machine_ui
            .active()
            .is_some_and(|p| p.serial_port.starts_with("virtual://"))
    }

    pub(super) fn manual_air_ready(&self) -> bool {
        self.can_edit_actions()
            && self.machine_action_epoch().is_some()
            && self.air_mode() != Air::Disabled
            && !(self.air_mode() == Air::External && self.simulated_air())
            && self
                .machine_ui
                .automation
                .run
                .as_ref()
                .is_none_or(|r| r.status().done)
            && self.machine_ui.runtime.as_ref().is_some_and(|r| {
                r.connection_alive()
                    && self.machine_ui.active().is_some_and(|p| {
                        p.id == r.profile().id && p.serial_port == r.profile().serial_port
                    })
                    && !r.disconnect_requested()
                    && matches!(
                        r.status().state,
                        RuntimeState::Ready | RuntimeState::Complete
                    )
            })
    }

    pub(super) fn request_air(&mut self, ctx: &egui::Context, on: bool) -> Result<(), String> {
        if !self.manual_air_ready() {
            return Err(tr(ctx, "auto.manual_hint"));
        }
        let profile = self.machine_ui.active().unwrap().id.clone();
        let epoch = self.machine_action_epoch().unwrap();
        let snapshot = manual_snapshot(
            self.device_actions().unwrap().clone(),
            on,
            self.simulated_air(),
        )
        .map_err(|_| tr(ctx, "auto.invalid"))?;
        let monitor = snapshot.automation.as_ref().map(Run::monitor);
        let plan = snapshot.plan_id.clone();
        self.machine_ui.runtime.as_mut().unwrap().start(snapshot)?;
        self.machine_ui.automation.run = monitor;
        self.track_air(None);
        self.machine_ui.automation.manual = Some(Request {
            profile,
            epoch,
            plan,
            on,
            confirmed: None,
        });
        Ok(())
    }

    pub(in crate::app::machine_ui) fn poll_manual_air(&mut self) {
        let Some(last) = &self.machine_ui.automation.manual else {
            return;
        };
        let state = self
            .machine_ui
            .runtime
            .as_ref()
            .filter(|runtime| {
                !runtime.disconnect_requested()
                    && runtime.connection_alive()
                    && self.machine_action_epoch() == Some(last.epoch)
                    && self
                        .machine_ui
                        .active()
                        .is_some_and(|p| p.id == last.profile)
                    && runtime.status().plan_id.as_ref() == Some(&last.plan)
                    && (runtime.status().state != RuntimeState::Complete
                        || runtime.status().progress.acknowledged_lines == 1)
            })
            .map(|r| r.status().state);
        match state {
            Some(
                RuntimeState::Starting
                | RuntimeState::Observing
                | RuntimeState::Running
                | RuntimeState::Holding,
            ) => {}
            Some(RuntimeState::Complete) => {
                if let Some(run) = &self.machine_ui.automation.run {
                    let status = run.status();
                    if status.unknown_air || status.warning.is_some() {
                        self.machine_ui.automation.manual = None;
                        return;
                    }
                    if !status.done {
                        return;
                    }
                }
                if !last.on {
                    self.machine_ui.automation.guard = None;
                }
                self.machine_ui
                    .automation
                    .manual
                    .as_mut()
                    .unwrap()
                    .confirmed
                    .get_or_insert_with(Instant::now);
            }
            _ => self.machine_ui.automation.manual = None,
        }
    }

    pub(in crate::app) fn processing_air(&mut self, ui: &mut egui::Ui) {
        let mode = self.air_mode();
        if mode == Air::Disabled {
            return;
        }
        let ctx = ui.ctx().clone();
        let last = self.machine_ui.automation.manual.as_ref();
        let confirmed = last.and_then(|r| r.confirmed.map(|at| (r.on, at)));
        let pending = last.is_some() && confirmed.is_none();
        let automatic = self.machine_busy() || self.machine_ui.start_job.is_some();
        let available = !pending && !automatic && self.manual_air_ready();
        let output = match mode {
            Air::M7 => "M7".into(),
            Air::M8 => "M8".into(),
            _ => tr(&ctx, "auto.external"),
        };
        let hint = if mode == Air::External && self.simulated_air() {
            tr(&ctx, "auto.simulation")
        } else if !available {
            tr(&ctx, "auto.manual_hint")
        } else if let Some((_, at)) = confirmed {
            crate::app::localization::text_with(
                &ctx,
                "auto.confirmed",
                &[("seconds", at.elapsed().as_secs().to_string())],
            )
        } else {
            tr(&ctx, "auto.unknown")
        };
        ui.separator();
        let mut checked = confirmed.is_some_and(|(on, _)| on);
        let unknown = available && confirmed.is_none();
        let row = ui
            .horizontal(|ui| {
                let toggle = ui
                    .add_enabled(
                        available,
                        egui::Checkbox::new(&mut checked, tr(&ctx, "auto.manual_air"))
                            .indeterminate(confirmed.is_none()),
                    )
                    .on_hover_text(&hint)
                    .on_disabled_hover_text(&hint);
                let status = ui
                    .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if pending {
                            ui.spinner();
                            ui.label(tr(&ctx, "auto.pending"))
                        } else if automatic {
                            ui.label(tr(&ctx, "auto.automatic"))
                        } else if unknown {
                            ui.link(tr(&ctx, "auto.state_unknown")).on_hover_text(&hint)
                        } else {
                            ui.weak(output).on_hover_text(tr(&ctx, "auto.output"))
                        }
                    })
                    .inner;
                if unknown {
                    toggle.union(status)
                } else {
                    toggle
                }
            })
            .inner;
        #[cfg(test)]
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("manual-air-row"), row.rect));
        // A click on an indeterminate checkbox toggles its local bool too.
        // Never translate that guessed value into a device request.
        let action = if unknown {
            let popup = row
                .id
                .with(("air-choice", self.machine_action_epoch(), mode as u8));
            if row.clicked() {
                ui.memory_mut(|m| m.toggle_popup(popup));
            }
            egui::popup::popup_above_or_below_widget(
                ui,
                popup,
                &row,
                egui::AboveOrBelow::Above,
                egui::popup::PopupCloseBehavior::CloseOnClick,
                |ui| {
                    let mut action = None;
                    ui.columns(2, |cols| {
                        for (col, on) in cols.iter_mut().zip([true, false]) {
                            let key = if on {
                                "auto.manual_on"
                            } else {
                                "auto.manual_off"
                            };
                            if col
                                .add_sized(
                                    [col.available_width(), 28.],
                                    egui::Button::new(tr(&ctx, key)),
                                )
                                .clicked()
                            {
                                action = Some(on);
                            }
                        }
                    });
                    action
                },
            )
            .flatten()
        } else {
            (available && row.clicked()).then_some(checked)
        };
        if let Some(on) = action {
            if let Err(error) = self.request_air(&ctx, on) {
                self.notice = error;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::machine_ui::daily_integration_tests::{fixture, wait_idle};
    use crate::machine::automation::{Event, Hook, Mode};

    #[test]
    fn manual_air_unknown_click_and_escape_send_nothing() {
        let (mut app, ctx, ..) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let id = app.machine_ui.active().unwrap().id.clone();
        app.machine_ui.preferences.automations.insert(
            id,
            Settings {
                air: Air::M7,
                whole_job: false,
                hooks: vec![],
            },
        );
        let draw = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(354.);
                        ui.add_space(100.);
                        app.processing_air(ui);
                    });
                },
            );
        };
        draw(&mut app, vec![]);
        let row = ctx.data(|d| {
            d.get_temp::<egui::Rect>(egui::Id::new("manual-air-row"))
                .unwrap()
        });
        for pos in [
            row.left_center() + egui::vec2(6., 0.),
            row.right_center() - egui::vec2(10., 0.),
        ] {
            for pressed in [true, false] {
                draw(
                    &mut app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert!(ctx.memory(|m| m.any_popup_open()));
            assert!(app.machine_ui.automation.manual.is_none());
            draw(
                &mut app,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(!ctx.memory(|m| m.any_popup_open()));
            assert!(app.machine_ui.automation.manual.is_none());
        }
    }

    #[test]
    fn manual_air_tracks_only_completed_requests_in_this_connection() {
        let (mut app, ctx, ..) = fixture();
        assert!(!app.manual_air_ready());
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let id = app.machine_ui.active().unwrap().id.clone();
        let before = app.doc.clone();
        for (air, on) in [
            (Air::M7, true),
            (Air::M7, false),
            (Air::M8, true),
            (Air::M8, false),
        ] {
            app.machine_ui.preferences.automations.insert(
                id.clone(),
                Settings {
                    air,
                    whole_job: false,
                    hooks: vec![],
                },
            );
            app.request_air(&ctx, on).unwrap();
            assert!(app.request_air(&ctx, !on).is_err());
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            loop {
                app.poll_machine(&ctx);
                if app
                    .machine_ui
                    .automation
                    .manual
                    .as_ref()
                    .is_some_and(|r| r.confirmed.is_some() && r.on == on)
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{:?}",
                    app.machine_ui.runtime.as_ref().unwrap().status().state
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        app.toggle_machine_connection(&ctx);
        app.poll_machine(&ctx);
        assert!(app.machine_ui.automation.manual.is_none());
        assert_eq!(before, app.doc);
    }

    #[test]
    fn manual_air_filters_job_events_and_blocks_external_simulation() {
        let mut settings = Settings {
            air: Air::External,
            whole_job: false,
            hooks: vec![],
        };
        assert!(manual_snapshot(settings.clone(), true, false).is_err());
        for event in [Event::AirOn, Event::AirOff, Event::Start, Event::Completed] {
            let mut hook = Hook::new(event);
            hook.target = "http://127.0.0.1:1/unused".into();
            if event.air() {
                hook.mode = Mode::Required;
            }
            settings.hooks.push(hook);
        }
        assert!(manual_snapshot(settings.clone(), true, true).is_err());
        for on in [true, false] {
            let snapshot = manual_snapshot(settings.clone(), on, false).unwrap();
            let run = snapshot.automation.unwrap();
            assert!(run.has(Event::AirOn) && run.has(Event::AirOff));
            assert!(!run.has(Event::Start) && !run.has(Event::Completed));
        }
    }

    #[test]
    fn manual_air_external_marker_runs_only_its_matching_loopback_action() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            time::Duration,
        };
        let (mut app, ctx, ..) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        // Exercise the real protocol with a synthetic transport and loopback only.
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let hooks = [Event::AirOn, Event::AirOff].map(|event| {
            let mut hook = Hook::new(event);
            hook.mode = Mode::Required;
            hook.action = crate::machine::automation::Action::Get;
            hook.target = format!("http://{}/{event:?}", server.local_addr().unwrap());
            hook
        });
        let config = Settings {
            air: Air::External,
            whole_job: false,
            hooks: hooks.to_vec(),
        };
        for on in [true, false] {
            let snapshot = manual_snapshot(config.clone(), on, false).unwrap();
            let monitor = snapshot.automation.as_ref().unwrap().monitor();
            let runtime = app.machine_ui.runtime.as_mut().unwrap();
            runtime.start(snapshot).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut received = false;
            loop {
                let state = runtime.poll().state;
                if let Ok((mut stream, _)) = server.accept() {
                    assert!(!received);
                    // An accepted socket can inherit nonblocking mode on macOS.
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let expected: &[u8] = if on { b"GET /AirOn " } else { b"GET /AirOff " };
                    let mut data = vec![0; expected.len()];
                    stream.read_exact(&mut data).unwrap();
                    assert_eq!(data, expected);
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                    received = true;
                }
                if state == RuntimeState::Complete && monitor.status().done {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{state:?} {:?}",
                    monitor.status()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(received);
        }
    }
}
