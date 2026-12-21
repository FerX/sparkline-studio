//! Stationary Processing feedback and actions around the existing job authorities.
use super::*;

impl Studio {
    pub(in crate::app) fn processing_machine_strip(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
    ) {
        self.poll_machine(ctx);
        let compact = ui.available_height() < comfortable_processing_height(ui);
        if compact {
            ui.spacing_mut().item_spacing.y = 3.;
        }
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("processing-compact-473"), compact));
        let strip_height = if compact { 24. } else { 32. };
        let preparing = self.job.is_some() || self.machine_ui.start_job.is_some();
        let feedback = self.bottom_machine_feedback(ctx);
        let critical = feedback.as_ref().is_some_and(|(_, failure)| *failure);
        let mut fraction = 0.;
        let strip = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), strip_height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_height(strip_height);
                    if preparing && !critical {
                        ui.spinner();
                    }
                    let setup_shown = !preparing
                        && !critical
                        && !self.machine_busy()
                        && self.job_setup_controls(ui, ctx);
                    if !setup_shown {
                        let (mut status, failure) = feedback.unwrap_or_else(|| {
                            (
                                super::super::machine_status::StatusPresentation {
                                    summary: localization::text(ctx, "machine.offline"),
                                    detail: None,
                                    guidance: None,
                                },
                                false,
                            )
                        });
                        if let Some(job) = &self.job {
                            if !critical {
                                status.summary = localization::text(
                                    ctx,
                                    if job.cancel.load(Ordering::Acquire) {
                                        "preview_progress.cancelling"
                                    } else {
                                        "preview_ui.preparing"
                                    },
                                );
                                if !job.cancel.load(Ordering::Acquire) {
                                    if let Some(progress) = self.preview_progress {
                                        status.summary = localization::text(
                                            ctx,
                                            preview_progress_key(progress.phase),
                                        );
                                        if let Some(total) =
                                            progress.total.filter(|total| *total > 0)
                                        {
                                            fraction = (progress.completed as f32 / total as f32)
                                                .clamp(0., 1.);
                                            status.summary.push_str(" · ");
                                            status.summary.push_str(&localization::text_with(
                                                ctx,
                                                "preview_progress.count",
                                                &[
                                                    ("completed", progress.completed.to_string()),
                                                    ("total", total.to_string()),
                                                ],
                                            ));
                                        }
                                    }
                                }
                            }
                        } else if let Some(runtime) = &self.machine_ui.runtime {
                            let progress = &runtime.status().progress;
                            if progress.total_lines > 0 {
                                fraction = progress.acknowledged_lines as f32
                                    / progress.total_lines as f32;
                            }
                            // Plan time is a truer measure than line count.
                            if let Some(timed) = self
                                .machine_ui
                                .live_job
                                .as_ref()
                                .filter(|live| live.is_active())
                                .and_then(|live| live.fraction())
                            {
                                fraction = timed as f32;
                            }
                        }
                        super::super::machine_status::compact(ui, status, failure);
                    }
                },
            );
            ui.add(
                egui::ProgressBar::new(fraction.clamp(0., 1.))
                    .desired_width(ui.available_width())
                    .desired_height(4.),
            );
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("processing-status-467"), strip.response.rect)
        });
        #[cfg(not(test))]
        let _ = strip;
    }

    pub(in crate::app) fn machine_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let controls = ui.scope(|ui| {
            self.preparation_recovery_controls(ui);
            if processing_compact(ctx) {
                ui.spacing_mut().button_padding.y = 2.;
            }
            ui.spacing_mut().item_spacing.y = if processing_compact(ctx) { 4. } else { 8. };
            let gap = ui.spacing().item_spacing.x;
            let width = (ui.available_width() - gap) / 2.;
            let height = processing_height(ctx);
            let placement_blocker = self.daily_placement_blocker();
            ui.horizontal(|ui| {
                // While a job runs the same place opens its Live view.
                let live = self.live_button_shown();
                let preview = icons::sized_labeled_action(
                    ui,
                    "preview",
                    &localization::text(ctx, if live { "live.button" } else { "preview" }),
                    live || (self.job.is_none() && placement_blocker.is_none()),
                    ORANGE,
                    Vec2::new(width, height),
                    false,
                );
                let preview = if let Some(reason) = placement_blocker {
                    preview.on_disabled_hover_text(localization::text(ctx, reason))
                } else {
                    preview
                };
                if preview.clicked() {
                    if live {
                        self.open_live();
                    } else {
                        self.start_preview(ctx);
                    }
                }
                let frame = icons::sized_labeled_action(
                    ui,
                    "frame",
                    &localization::text(ctx, "frame"),
                    self.frame_available(),
                    BLUE,
                    Vec2::new(width - 40. - gap, height),
                    false,
                )
                .on_disabled_hover_text(localization::text(
                    ctx,
                    placement_blocker.unwrap_or("frame.requires_connection"),
                ));
                if frame.clicked() {
                    self.request_daily_action(
                        ctx,
                        super::super::daily_processing::PreparationAction::Frame,
                    );
                }
                #[cfg(test)]
                ctx.data_mut(|data| {
                    data.insert_temp(
                        egui::Id::new(("daily-action-test-rect", "preview")),
                        preview.rect,
                    );
                    data.insert_temp(
                        egui::Id::new(("daily-action-test-rect", "frame")),
                        frame.rect,
                    );
                });
                ui.allocate_ui_with_layout(
                    Vec2::new(40., height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| self.machine_processing_tools(ui, ctx),
                );
            });
            self.processing_run_controls(ui, ctx, placement_blocker);
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("processing-controls-469"),
                controls.response.rect,
            )
        });
        #[cfg(not(test))]
        let _ = controls;
    }

    fn processing_run_controls(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        placement_blocker: Option<&'static str>,
    ) {
        let state = self
            .machine_ui
            .runtime
            .as_ref()
            .map(|runtime| runtime.status().state);
        let preparing = self.job.is_some() || self.machine_ui.start_job.is_some();
        let cancelling = self
            .job
            .as_ref()
            .is_some_and(|job| job.cancel.load(Ordering::Acquire));
        let start_enabled = if preparing {
            !cancelling
        } else {
            placement_blocker.is_none()
                && self.machine_execution_ready()
                && self.job_setup_context_typed().is_ok()
        };
        let holding = state == Some(RuntimeState::Holding);
        let pause_enabled = matches!(state, Some(RuntimeState::Running | RuntimeState::Holding));
        let stop_enabled = matches!(
            state,
            Some(
                RuntimeState::Observing
                    | RuntimeState::Starting
                    | RuntimeState::Running
                    | RuntimeState::Holding
                    | RuntimeState::Homing
                    | RuntimeState::JogStarting
                    | RuntimeState::Jogging
            )
        );
        let start_key = if preparing { "cancel" } else { "machine.start" };
        let pause_key = if holding {
            "machine.resume"
        } else {
            "machine.hold"
        };
        let reason = self
            .machine_ui
            .controller_status_override(ctx)
            .map(|p| p.guidance.unwrap_or(p.summary))
            .unwrap_or_else(|| {
                localization::text(
                    ctx,
                    match state {
                        Some(RuntimeState::Uncertain) => "machine.recovery.uncertain",
                        Some(RuntimeState::Alarm) => "machine.recovery.alarm",
                        Some(RuntimeState::Error) => "machine.recovery.error",
                        Some(RuntimeState::NotReady) => "machine.recovery.not_ready",
                        Some(RuntimeState::Ready | RuntimeState::Complete) => {
                            placement_blocker.unwrap_or("machine.start_unavailable")
                        }
                        None | Some(RuntimeState::Disconnected) => "machine.recovery.connect",
                        _ => "machine.recovery.wait",
                    },
                )
            });
        let mut start_clicked = false;
        let mut pause_clicked = false;
        let mut stop_clicked = false;
        ui.columns(3, |columns| {
            let start = processing_action(
                &mut columns[0],
                if preparing { "close" } else { "play" },
                &localization::text(ctx, start_key),
                start_enabled,
                true,
            )
            .on_disabled_hover_text(&reason);
            start_clicked = start.clicked();
            let pause = processing_action(
                &mut columns[1],
                if holding { "play" } else { "pause" },
                &localization::text(ctx, pause_key),
                pause_enabled,
                false,
            )
            .on_disabled_hover_text(&reason);
            pause_clicked = pause.clicked();
            let stop = processing_action(
                &mut columns[2],
                "chat-stop",
                &localization::text(ctx, "machine.stop"),
                stop_enabled,
                false,
            )
            .on_disabled_hover_text(&reason)
            .on_hover_text(localization::text(
                ctx,
                match state {
                    Some(RuntimeState::Homing) => "machine.stop_home",
                    Some(RuntimeState::JogStarting | RuntimeState::Jogging) => "machine.cancel_jog",
                    _ => "machine.stop",
                },
            ));
            stop_clicked = stop.clicked();
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("machine-start-test-rect"), start.rect);
                data.insert_temp(
                    egui::Id::new("processing-actions-467"),
                    [start.rect, pause.rect, stop.rect],
                );
                data.insert_temp(
                    egui::Id::new("processing-enabled-467"),
                    [start.enabled(), pause.enabled(), stop.enabled()],
                );
            });
        });
        if start_clicked {
            if self.job.is_some() {
                self.cancel_preview_preparation();
                self.notice = localization::text(ctx, "preview_progress.cancelling");
            } else if let Some(job) = self.machine_ui.start_job.take() {
                job.cancel.store(true, Ordering::Release);
                self.machine_ui.status = localization::text(ctx, "machine.preparation_cancelled");
            } else {
                self.request_daily_action(
                    ctx,
                    super::super::daily_processing::PreparationAction::Start,
                );
            }
        }
        if let Some(runtime) = &self.machine_ui.runtime {
            let result = if stop_clicked {
                Some(match state {
                    Some(RuntimeState::Homing) => runtime.stop_home(),
                    Some(RuntimeState::JogStarting | RuntimeState::Jogging) => runtime.cancel_jog(),
                    _ => runtime.stop(),
                })
            } else if pause_clicked {
                Some(if holding {
                    runtime.resume()
                } else {
                    runtime.hold()
                })
            } else {
                None
            };
            if let Some(Err(error)) = result {
                self.machine_ui.status = error;
            }
        }
    }

    pub(in crate::app) fn processing_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let size = Vec2::new(
            (ui.available_width() - ui.spacing().item_spacing.x) / 2.,
            processing_height(ctx),
        );
        ui.horizontal(|ui| {
            let optimization = icons::sized_labeled_action(
                ui,
                "optimization",
                &localization::text(ctx, "processing.optimization"),
                true,
                BLUE,
                size,
                false,
            );
            if optimization.clicked() {
                self.open_optimization();
            }
            let automation = icons::sized_labeled_action(
                ui,
                "settings",
                &localization::text(ctx, "auto.title"),
                self.can_edit_actions(),
                BLUE,
                size,
                false,
            )
            .on_hover_text(localization::text(ctx, "auto.hint"));
            if automation.clicked() {
                self.edit_actions();
            }
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("processing-optimization-470"),
                    (optimization.rect, ui.clip_rect()),
                );
                data.insert_temp(egui::Id::new("processing-automation"), automation.rect);
            });
        });
    }

    fn machine_processing_tools(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let menu = egui::menu::menu_custom_button(
            ui,
            egui::Button::new("").min_size(Vec2::new(40., processing_height(ctx))),
            |ui| {
                if ui
                    .add_enabled(
                        self.preview.is_some()
                            && self.export_job.is_none()
                            && self.export_review.is_none(),
                        egui::Button::new(localization::text(ctx, "export")),
                    )
                    .clicked()
                {
                    self.export_plan();
                    ui.close_menu();
                }
                if ui
                    .button(localization::text(ctx, "review_external_gcode"))
                    .clicked()
                {
                    self.open_gcode_editor();
                    ui.close_menu();
                }
            },
        )
        .response;
        icons::paint(
            ui,
            "gcode",
            Rect::from_center_size(menu.rect.center() - Vec2::new(3., 0.), Vec2::splat(18.)),
            ui.visuals().text_color(),
        );
        let c = egui::pos2(menu.rect.right() - 5., menu.rect.center().y);
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                c + Vec2::new(-2., -1.5),
                c + Vec2::new(2., -1.5),
                c + Vec2::new(0., 1.5),
            ],
            ui.visuals().text_color(),
            egui::Stroke::NONE,
        ));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("machine-processing-tools-test"),
                (menu.rect, ui.clip_rect()),
            )
        });
        super::form_controls::describe_button(menu, localization::text(ctx, "machine.gcode_tools"));
    }
}

fn processing_action(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    enabled: bool,
    emphasized: bool,
) -> egui::Response {
    icons::sized_labeled_action(
        ui,
        icon,
        label,
        enabled,
        ORANGE,
        Vec2::new(ui.available_width(), processing_height(ui.ctx())),
        emphasized,
    )
    .on_hover_text(label)
}

fn processing_height(ctx: &egui::Context) -> f32 {
    if processing_compact(ctx) {
        28.
    } else {
        32.
    }
}

fn processing_compact(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| data.get_temp::<bool>(egui::Id::new("processing-compact-473")))
        .unwrap_or(false)
}

/// Budget the complete stack before choosing larger targets, not only its actions.
fn comfortable_processing_height(ui: &egui::Ui) -> f32 {
    let row = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Body) + 2. * ui.spacing().button_padding.y);
    let label = ui.fonts(|fonts| fonts.row_height(&egui::FontId::proportional(11.)));
    let placement = label + 3. * row + 3. * 6.;
    let origin = label + 6. + 78.;
    let options = placement.max(origin) + 6. + row;
    32. + 4.
        + 72.
        + 8.
        + options
        + 32.
        + super::super::panel_tabs::HEIGHT
        + 6. * ui.spacing().item_spacing.y
        + 8.
}
