//! Compact target selection and explicit connection actions.
use super::*;

impl Studio {
    pub(in crate::app) fn machine_connection_controls(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
    ) {
        let connected = self.machine_ui.connected();
        let state = self
            .machine_ui
            .runtime
            .as_ref()
            .map(|runtime| runtime.status().state);
        let editable = !connected
            && self.machine_ui.start_job.is_none()
            && self.machine_ui.load_error.is_none();
        let controller = self.machine_ui.controller_presentation(ctx);
        let phase_key = self
            .machine_ui
            .runtime
            .as_ref()
            .filter(|runtime| {
                self.machine_ui.active() == Some(runtime.profile())
                    && runtime.status().fault_recovery.is_none()
            })
            .and_then(|runtime| match runtime.status().activity {
                Some(crate::machine::RuntimeActivity::Connection(phase)) => {
                    Some(super::super::machine_status::connection_phase_key(phase))
                }
                _ => None,
            });
        let state_key = match state {
            Some(RuntimeState::Connecting | RuntimeState::Observing) => {
                phase_key.unwrap_or("connection.observing")
            }
            Some(RuntimeState::Ready | RuntimeState::Complete) if connected => "connection.ready",
            Some(RuntimeState::Diagnostics) if connected => "machine.lifecycle.diagnostics",
            Some(RuntimeState::NotReady) if connected => "connection.not_ready",
            Some(RuntimeState::NeedsHome) => "connection.home_required",
            Some(RuntimeState::Error | RuntimeState::Alarm | RuntimeState::Uncertain) => {
                "connection.failed"
            }
            Some(
                RuntimeState::Starting
                | RuntimeState::Running
                | RuntimeState::Holding
                | RuntimeState::Stopping
                | RuntimeState::Homing
                | RuntimeState::JogStarting
                | RuntimeState::Jogging,
            ) => "connection.working",
            _ => "connection.state_disconnected",
        };
        let failure = matches!(
            state,
            Some(
                RuntimeState::Error
                    | RuntimeState::Alarm
                    | RuntimeState::Uncertain
                    | RuntimeState::Diagnostics
                    | RuntimeState::NotReady
            )
        );
        let mut status = self.machine_ui.status_presentation(ctx);
        let releasing = connected
            && self
                .machine_ui
                .runtime
                .as_ref()
                .is_some_and(RuntimeHandle::disconnect_requested);
        if phase_key.is_some() && !releasing && !failure {
            status.detail = None;
            status.guidance = None;
        }
        status.summary = self
            .machine_ui
            .controller_status_override(ctx)
            .map(|view| view.summary)
            .unwrap_or_else(|| {
                localization::text(
                    ctx,
                    if releasing && !failure {
                        "machine.communication_disconnecting"
                    } else {
                        state_key
                    },
                )
            });
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 32.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                super::super::machine_status::compact(ui, status, failure);
            },
        );
        ui.add_space(4.);
        let (name, port) = self
            .machine_ui
            .active()
            .map(|profile| {
                (
                    profile.name.clone(),
                    if profile.is_simulator() {
                        localization::text(ctx, "devices.virtual_grbl")
                    } else {
                        profile.serial_port.clone()
                    },
                )
            })
            .unwrap_or_else(|| (localization::text(ctx, "machine.no_device"), "—".into()));
        let response = icons::sized_labeled_action(
            ui,
            "devices",
            &name,
            editable,
            BLUE,
            Vec2::new(ui.available_width(), 36.),
            false,
        )
        .on_hover_text(localization::text(ctx, "connection.choose_target"))
        .on_disabled_hover_text(localization::text(ctx, "connection.settings_unavailable"));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("connection-target-button-462"), response.rect)
        });
        if response.clicked() {
            self.open_connection_picker();
        }
        ui.horizontal(|ui| {
            if self.machine_ui.reports.available(self.machine_ui.active())
                && !self.machine_busy()
                && ui
                    .button(if self.machine_ui.reports.partial() {
                        egui::RichText::new(localization::text(ctx, "connection_report.partial"))
                            .color(ui.visuals().warn_fg_color)
                    } else {
                        egui::RichText::new(localization::text(ctx, "connection_report.reopen"))
                    })
                    .clicked()
            {
                self.open_connection_report();
            }
            ui.weak(localization::text(ctx, "connection.port_label"));
            ui.add(egui::Label::new(egui::RichText::new(&port).monospace()).truncate())
                .on_hover_text(&port);
        });
        if let Some(identity) = &controller.identity {
            ui.add(egui::Label::new(identity).wrap())
                .on_hover_text(localization::text(ctx, "controller.identity_help"));
        }
        if let Some(error) = self.machine_ui.opening_issue() {
            let (summary, help) = super::super::machine_status::port_error_keys(error);
            ui.colored_label(
                ui.visuals().error_fg_color,
                localization::text(ctx, summary),
            );
            ui.add(egui::Label::new(localization::text(ctx, help)).wrap());
        } else if let Some(reason) = controller.reasons.first() {
            ui.add(egui::Label::new(reason).wrap());
        } else if let Some(evidence) = self
            .machine_ui
            .current_interruption(&self.machine_ui.status)
        {
            let firmware = self
                .machine_ui
                .runtime
                .as_ref()
                .and_then(|r| controller_presentation::observed_firmware(r.status()));
            ui.add(
                egui::Label::new(super::super::machine_interruption::cause_summary(
                    ctx,
                    &evidence.cause,
                    evidence.code,
                    evidence.communication_issue,
                    firmware,
                ))
                .wrap(),
            );
        } else if let Some(explanation) = self
            .machine_ui
            .controller_error_explanation(ctx, &self.machine_ui.status)
        {
            ui.add(egui::Label::new(explanation.summary).wrap());
        } else if let Some((summary, _)) = self
            .machine_ui
            .runtime
            .as_ref()
            .filter(|runtime| {
                self.machine_ui.active() == Some(runtime.profile())
                    && runtime.status().message == self.machine_ui.status
            })
            .and_then(|runtime| match runtime.status().communication_issue {
                Some(crate::machine::CommunicationIssue::Port(error)) => {
                    Some(super::super::machine_status::port_error_keys(error))
                }
                _ => None,
            })
        {
            ui.add(egui::Label::new(localization::text(ctx, summary)).wrap());
        }
        if connected && state == Some(RuntimeState::NotReady) {
            // The port stays open; the same read-only observation runs again.
            let recheck = icons::sized_labeled_action(
                ui,
                "rotate-cw",
                &localization::text(ctx, "connection.recheck"),
                true,
                BLUE,
                Vec2::new(ui.available_width(), 36.),
                true,
            )
            .on_hover_text(localization::text(ctx, "connection.recheck_help"));
            if recheck.clicked() {
                if let Some(Err(error)) =
                    self.machine_ui.runtime.as_mut().map(RuntimeHandle::recheck)
                {
                    self.machine_ui.status = error;
                }
            }
        }
        ui.add_space(4.);
        ui.horizontal(|ui| self.machine_connection_actions(ui, ctx));
        if !connected && !failure {
            ui.weak(localization::text(ctx, "connection.choose_hint"));
        }
        if let Some(error) = &self.machine_ui.load_error {
            ui.label(localization::text(ctx, "devices.file_preserved"));
            super::super::form_controls::error_details(ui, "devices.load_error", error);
        }
    }

    // Connection actions stay independent of target selection.
    pub(in crate::app) fn machine_connection_actions(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
    ) {
        let connected = self.machine_ui.connected();
        let active = self.machine_ui.active().is_some();
        let stalled_owner = connected
            && self.machine_ui.runtime.as_ref().is_some_and(|runtime| {
                runtime.communication_stalled() || runtime.disconnect_requested()
            });
        let label = localization::text(
            ctx,
            if connected {
                "machine.disconnect"
            } else if self.machine_ui.opening_issue().is_some() {
                "machine.retry_port"
            } else if self.machine_ui.runtime.is_some() {
                "machine.reconnect"
            } else {
                "machine.connect"
            },
        );
        let mut simulator = false;
        let mut test = false;
        ui.spacing_mut().item_spacing.x = 0.;
        let width = (ui.available_width() - 28.).max(40.);
        let response = icons::sized_labeled_action(
            ui,
            "connection-link",
            &label,
            (connected || active) && !stalled_owner,
            if connected { ORANGE } else { BLUE },
            Vec2::new(width, 36.),
            !connected,
        )
        .on_disabled_hover_text(localization::text(
            ctx,
            if stalled_owner {
                "machine.communication_stalled_wait"
            } else {
                "connection.choose_hint"
            },
        ));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("machine-connect-test-rect"), response.rect)
        });
        if response.clicked() {
            self.toggle_machine_connection(ctx);
        }
        ui.add_enabled_ui(
            !connected
                && self.machine_ui.start_job.is_none()
                && self.machine_ui.load_error.is_none(),
            |ui| {
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size = Vec2::new(28., 36.);
                    let menu = egui::menu::menu_custom_button(
                        ui,
                        egui::Button::new("").min_size(Vec2::new(28., 36.)),
                        |ui| {
                            ui.set_min_width(210.);
                            if icons::labeled_action(
                                ui,
                                "devices",
                                &localization::text(ctx, "machine.connect_simulator"),
                                true,
                                BLUE,
                                210.,
                            )
                            .clicked()
                            {
                                simulator = true;
                                ui.close_menu();
                            }
                            if icons::labeled_action(
                                ui,
                                "diagnostics",
                                &localization::text(ctx, "machine.connection_test"),
                                active,
                                BLUE,
                                210.,
                            )
                            .on_hover_text(localization::text(ctx, "machine.connection_test_help"))
                            .clicked()
                            {
                                test = true;
                                ui.close_menu();
                            }
                        },
                    )
                    .response;
                    let c = menu.rect.center();
                    let ink = if ui.is_enabled() {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.painter().add(egui::Shape::convex_polygon(
                        vec![
                            c + Vec2::new(-4., -2.),
                            c + Vec2::new(4., -2.),
                            c + Vec2::new(0., 3.),
                        ],
                        ink,
                        egui::Stroke::NONE,
                    ));
                    let name = localization::text(ctx, "machine.connection_options");
                    menu.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            ui.is_enabled(),
                            name.clone(),
                        )
                    });
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("machine-connection-menu-test-rect"),
                            menu.rect,
                        )
                    });
                    menu.on_hover_text(name);
                });
            },
        );

        if simulator {
            if let Err(error) = self.connect_simulator(ctx) {
                self.machine_ui.status = error;
            }
        }
        if test {
            self.start_connection_test(ctx);
        }
    }
}
