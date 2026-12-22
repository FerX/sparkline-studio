//! Compact Position workspace with stationary movement/status controls.
use super::*;

#[derive(Clone, Copy)]
struct PositionMetrics {
    button: f32,
    row: f32,
    reference: f32,
    gap: f32,
    spacing: f32,
    breathe: f32,
}
impl PositionMetrics {
    fn for_height(height: f32) -> Self {
        let factor = ((height - 94.) / 216.).clamp(0.6, 1.);
        Self {
            button: (40. * factor).round().max(24.),
            row: (32. * factor).round().max(24.),
            reference: (40. * factor).round().max(24.),
            gap: (4. * factor).round().max(2.),
            spacing: if factor < 1. { 3. } else { 7. },
            breathe: if factor < 1. { 6. } else { 12. },
        }
    }
    fn get(ui: &egui::Ui) -> Self {
        ui.ctx()
            .data_mut(|data| data.get_temp::<Self>(egui::Id::new("position-metrics-473")))
            .unwrap_or_else(|| Self::for_height(310.))
    }
    fn pad(self) -> f32 {
        self.button * 3. + self.gap * 2.
    }
}

impl Studio {
    pub(in crate::app) fn position_machine_strip(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let height = super::super::machine_status::position_strip_height(ui, width).max(62.);
        let gap = ui.spacing().item_spacing.y.min(4.);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = gap;
            ui.allocate_ui_with_layout(
                Vec2::new(width, height - 32. - gap),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| self.motion_status(ui, true),
            );
            ui.horizontal(|ui| self.motion_actions(ui, true));
        });
    }

    pub(super) fn motion_status(&self, ui: &mut egui::Ui, position: bool) {
        let ctx = ui.ctx().clone();
        let state = self.machine_ui.runtime.as_ref().map(|r| r.status().state);
        let mut status = self.machine_ui.status_presentation(&ctx);
        if position && !self.machine_busy() {
            let fresh = self.machine_ui.runtime.as_ref().is_some_and(|r| {
                r.fresh_work_position(std::time::Duration::from_secs(2))
                    .is_some()
            });
            if let Some(key) = super::super::machine_status::position_blocker_key(
                state,
                self.machine_ui.start_job.is_some(),
                fresh,
            ) {
                status.summary = localization::text(&ctx, key);
            }
        }
        let failure = self.machine_ui.status_is_failure() || self.machine_ui.bed_blocked();
        let color = if failure {
            ui.visuals().error_fg_color
        } else {
            match state {
                Some(RuntimeState::Holding) => ui.visuals().warn_fg_color,
                Some(RuntimeState::Ready | RuntimeState::Complete) => {
                    Color32::from_rgb(65, 182, 143)
                }
                Some(RuntimeState::Running) => ui.visuals().hyperlink_color,
                _ => ui.visuals().weak_text_color(),
            }
        };
        let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.), egui::Sense::hover());
        ui.painter().circle_filled(dot.center(), 4., color);
        super::super::machine_status::compact(ui, status, failure);
    }

    // The two surfaces share admission and dispatch. A jog and a Home have
    // different cancellation paths even though they occupy the same stop slot.
    pub(super) fn motion_actions(&mut self, ui: &mut egui::Ui, position: bool) {
        let ctx = ui.ctx().clone();
        let state = self
            .machine_ui
            .runtime
            .as_ref()
            .filter(|r| !r.disconnect_requested())
            .map(|r| r.status().state);
        let jogging = matches!(
            state,
            Some(RuntimeState::JogStarting | RuntimeState::Jogging)
        );
        let stopping = jogging
            || matches!(
                state,
                Some(
                    RuntimeState::Observing
                        | RuntimeState::Starting
                        | RuntimeState::Running
                        | RuntimeState::Holding
                        | RuntimeState::Homing
                )
            );
        let holding = state == Some(RuntimeState::Holding);
        let width = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.).max(1.);
        let size = Vec2::new(width, 32.);
        let pause_label = localization::text(
            &ctx,
            if holding {
                "machine.resume"
            } else {
                "machine.hold"
            },
        );
        let pause = icons::sized_labeled_action(
            ui,
            if holding { "play" } else { "pause" },
            &pause_label,
            matches!(state, Some(RuntimeState::Running | RuntimeState::Holding)),
            BLUE,
            size,
            holding,
        );
        let stop_label = localization::text(&ctx, "machine.stop");
        let stop = ui
            .scope(|ui| {
                if stopping {
                    let v = ui.visuals_mut();
                    v.override_text_color = Some(Color32::WHITE);
                    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(152, 62, 59);
                    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(178, 64, 61);
                    v.widgets.active.weak_bg_fill = Color32::from_rgb(129, 46, 43);
                }
                icons::sized_labeled_action(
                    ui,
                    "chat-stop",
                    &stop_label,
                    stopping,
                    Color32::WHITE,
                    size,
                    false,
                )
            })
            .inner
            .on_hover_text(localization::text(
                &ctx,
                match state {
                    Some(RuntimeState::Homing) => "machine.stop_home",
                    _ if jogging => "machine.cancel_jog",
                    _ => "machine.stop",
                },
            ));
        #[cfg(test)]
        ctx.data_mut(|data| {
            let id = if position {
                "position-cancel-test-rect"
            } else {
                "console832-stop"
            };
            data.insert_temp(egui::Id::new(id), stop.rect)
        });
        #[cfg(not(test))]
        let _ = position;
        let Some(runtime) = &self.machine_ui.runtime else {
            return;
        };
        let result = if stop.clicked() {
            if jogging {
                runtime.cancel_jog()
            } else if state == Some(RuntimeState::Homing) {
                runtime.stop_home()
            } else {
                runtime.stop()
            }
        } else if pause.clicked() {
            if holding {
                runtime.resume()
            } else {
                runtime.hold()
            }
        } else {
            return;
        };
        if let Err(error) = result {
            self.fail_notice("machine.notice.action_failed", error);
        }
    }

    pub(in crate::app) fn machine_position_controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let height = ui.available_height().min(ui.clip_rect().height());
        let metrics = PositionMetrics::for_height(height);
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("position-metrics-473"), metrics));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("windows472-position-clip"), ui.clip_rect())
        });
        let content = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = metrics.spacing;
            ui.spacing_mut().interact_size.y = metrics.row;
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            let position =
                self.machine_ui.runtime.as_ref().and_then(|runtime| {
                    runtime.fresh_work_position(std::time::Duration::from_secs(2))
                });
            let state = self
                .machine_ui
                .runtime
                .as_ref()
                .map(|runtime| runtime.status().state);
            let shifted = self.machine_ui.bed_blocked();
            let ready = !shifted
                && self.machine_ui.start_job.is_none()
                && matches!(state, Some(RuntimeState::Ready | RuntimeState::Complete));
            let blocker = localization::text(
                &ctx,
                super::super::machine_status::position_blocker_key(
                    state,
                    self.machine_ui.start_job.is_some(),
                    position.is_some(),
                )
                .unwrap_or("machine.position_unavailable"),
            );
            let blocker = if shifted {
                localization::text(&ctx, "machine.bed_guidance")
            } else {
                blocker
            };
            if height < 310. {
                // Two gaps flank the separator. The gap below the pad is
                // already included in breathe.
                let primary_height =
                    metrics.pad() + metrics.breathe + metrics.reference + metrics.spacing * 2. + 6.;
                let secondary_height = (height - primary_height).max(0.);
                // Expose whole rows at rest, with a visible way to reach saved positions.
                let two_rows = metrics.row * 2. + metrics.spacing;
                let compact = secondary_height < two_rows + metrics.spacing + metrics.row;
                let mut scroll = egui::ScrollArea::vertical();
                if compact {
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    scroll = scroll.scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                    );
                }
                scroll
                    .id_salt("position-secondary-473")
                    .max_height(if compact {
                        secondary_height.min(two_rows)
                    } else {
                        secondary_height
                    })
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.position_readout(ui, position, ready, &blocker);
                        self.position_target_controls(ui, ready, position, &blocker);
                    });
            } else {
                self.position_readout(ui, position, ready, &blocker);
                self.position_target_controls(ui, ready, position, &blocker);
            }
            ui.add(egui::Separator::default().spacing(6.));
            self.position_manual_controls(ui, ready, position);
            ui.add_space((metrics.breathe - ui.spacing().item_spacing.y).max(0.));
            self.position_origin_controls(ui, ready, &blocker);
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("position-content-463"), content.response.rect)
        });
        #[cfg(not(test))]
        let _ = content;
    }

    fn position_readout(
        &mut self,
        ui: &mut egui::Ui,
        position: Option<[f64; 2]>,
        ready: bool,
        blocker: &str,
    ) {
        let ctx = ui.ctx().clone();
        let row = PositionMetrics::get(ui).row;
        let hint = localization::text(&ctx, "machine.work_coordinates_hint");
        let gap = ui.spacing().item_spacing.x;
        let axis_width = ((ui.available_width() - 46. - 32. - 3. * gap) / 2.).max(1.);
        let row = ui.horizontal(|ui| {
            ui.add_sized(
                [46., row],
                egui::Label::new(localization::text(&ctx, "machine.current_short")).truncate(),
            );
            for (axis, name) in ["X", "Y"].into_iter().enumerate() {
                ui.allocate_ui_with_layout(
                    Vec2::new(axis_width, row),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(axis_width);
                        ui.set_min_height(row);
                        ui.label(name);
                        let value = position
                            .map(|p| super::super::ui::format_measurement(&ctx, p[axis]))
                            .unwrap_or_else(|| "—".into());
                        ui.add(
                            egui::Label::new(egui::RichText::new(&value).monospace().size(18.))
                                .truncate(),
                        )
                        .on_hover_text(format!("{name}: {value} mm\n{hint}"));
                    },
                );
            }
            let label = localization::text(&ctx, "connection.read_position");
            let read =
                position_icon_button(ui, "position-reference", &label, ready, Vec2::splat(row));
            if read
                .on_hover_text(&label)
                .on_disabled_hover_text(blocker)
                .clicked()
            {
                if let Some(runtime) = self.machine_ui.runtime.as_mut() {
                    if let Err(error) = runtime.query("?") {
                        self.machine_ui.status = error;
                    }
                }
            }
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("position-readout-463"), row.response.rect)
        });
        #[cfg(not(test))]
        let _ = row;
    }

    fn position_manual_controls(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        position: Option<[f64; 2]>,
    ) {
        let ctx = ui.ctx().clone();
        let metrics = PositionMetrics::get(ui);
        let pad = metrics.pad();
        let width = ui.available_width();
        let side_by_side = width >= 300.;
        let modifiers = ui.input(|input| {
            if input.focused {
                input.modifiers
            } else {
                egui::Modifiers::NONE
            }
        });
        let step = PositionJogStep::new(self.machine_ui.jog_step_mm, modifiers);
        let settings_width = if side_by_side {
            width - pad - 12.
        } else {
            width
        };
        let layout = if side_by_side {
            egui::Layout::left_to_right(egui::Align::Min)
        } else {
            egui::Layout::top_down(egui::Align::Min)
        };
        let manual = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 12.;
            ui.with_layout(layout, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::splat(pad),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        self.machine_jog_pad(ui, ready, position);
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(settings_width, 0.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(settings_width);
                        ui.spacing_mut().item_spacing.x = 12.;
                        ui.spacing_mut().item_spacing.y =
                            if metrics.button < 40. { 3. } else { 8. };
                        if side_by_side {
                            let center = metrics.button * 1.5 + metrics.gap;
                            ui.add_space(
                                (center - 18. - ui.spacing().item_spacing.y - metrics.row * 0.5)
                                    .max(0.),
                            );
                        }
                        let labels = [
                            localization::text(&ctx, "machine.step"),
                            localization::text(&ctx, "machine.speed"),
                        ];
                        ui.columns(2, |columns| {
                            let mut effective = step.distance_mm;
                            let value = if step.modified {
                                &mut effective
                            } else {
                                &mut self.machine_ui.jog_step_mm
                            };
                            position_setting(
                                &mut columns[0],
                                &labels[0],
                                "mm",
                                super::super::numeric_stepper::DragValue::new(value)
                                    .range(if step.modified {
                                        f64::NEG_INFINITY..=f64::INFINITY
                                    } else {
                                        0.001..=100.0
                                    })
                                    .max_decimals(if step.modified { 4 } else { 3 }),
                                !step.modified,
                                step.factor_label,
                            );
                            position_setting(
                                &mut columns[1],
                                &labels[1],
                                "mm/min",
                                super::super::numeric_stepper::DragValue::new(
                                    &mut self.machine_ui.jog_feed_mm_min,
                                )
                                .range(1.0..=10_000.0),
                                true,
                                "",
                            );
                        });
                        let hint_key = if step.valid {
                            "machine.jog_modifiers"
                        } else {
                            "machine.jog_step_limit"
                        };
                        let hint = localization::text(&ctx, hint_key);
                        ui.add_sized(
                            [settings_width, 18.],
                            egui::Label::new(egui::RichText::new(&hint).size(11.).color(
                                if step.valid {
                                    ui.visuals().weak_text_color()
                                } else {
                                    ORANGE
                                },
                            ))
                            .truncate(),
                        )
                        .on_hover_text(&hint);
                        #[cfg(test)]
                        ctx.data_mut(|data| {
                            data.insert_temp(
                                egui::Id::new("position-step-466"),
                                (
                                    step.distance_mm,
                                    step.modified,
                                    step.valid,
                                    step.factor_label,
                                ),
                            )
                        });
                    },
                );
            });
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("position-manual-463"), manual.response.rect)
        });
        #[cfg(not(test))]
        let _ = manual;
    }

    fn position_target_controls(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        position: Option<[f64; 2]>,
        blocker: &str,
    ) {
        let ctx = ui.ctx().clone();
        let row = PositionMetrics::get(ui).row;
        let profile_id = self.machine_ui.active().map(|profile| profile.id.clone());
        let positions = self
            .machine_ui
            .preferences
            .positions
            .iter()
            .filter(|position| Some(&position.profile_id) == profile_id.as_ref())
            .cloned()
            .collect::<Vec<_>>();
        let go = ui
            .horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let axis_width = ((ui.available_width() - 46. - 42. - 3. * gap) / 2.).max(1.);
                ui.add_sized(
                    [46., row],
                    egui::Label::new(localization::text(&ctx, "machine.target_short")).truncate(),
                );
                for (index, axis) in ["X", "Y"].into_iter().enumerate() {
                    ui.allocate_ui_with_layout(
                        Vec2::new(axis_width, row),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(axis_width);
                            let label = ui.label(axis);
                            super::super::form_controls::numeric_field(
                                ui,
                                super::super::numeric_stepper::DragValue::new(
                                    &mut self.machine_ui.target_xy_mm[index],
                                ),
                                (axis_width - label.rect.width() - gap).max(1.),
                            )
                            .labelled_by(label.id);
                        },
                    );
                }
                ui.add_enabled(
                    ready && position.is_some(),
                    egui::Button::new(localization::text(&ctx, "machine.go"))
                        .min_size(Vec2::new(42., row)),
                )
                .on_hover_text(localization::text(&ctx, "machine.go_to_position"))
                .on_disabled_hover_text(blocker)
            })
            .inner;
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("position-go-823"), (go.rect, ui.clip_rect()))
        });
        if go.clicked() {
            let locale = localization::locale(&ctx);
            let saved = self
                .machine_ui
                .preferences
                .positions
                .iter()
                .find(|entry| {
                    self.machine_ui
                        .active()
                        .is_some_and(|p| p.id == entry.profile_id)
                        && entry.xy_mm == self.machine_ui.target_xy_mm
                })
                .cloned();
            let result = if let Some(entry) = saved {
                self.review_saved_position(locale, &entry)
            } else {
                self.position_guard().and_then(|guard| {
                    self.open_machine_position_review(
                        locale,
                        self.machine_ui.target_xy_mm,
                        localization::text(&ctx, "connection.target_review"),
                        guard,
                    )
                })
            };
            match result {
                Ok(()) => {}
                Err(error) => self.machine_ui.status = error,
            }
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 78. - ui.spacing().item_spacing.x).max(1.);
            egui::ComboBox::from_id_salt("machine-saved-position")
                .width(width)
                .height(160.)
                .truncate()
                .selected_text(localization::text(&ctx, "machine.saved_positions"))
                .show_ui(ui, |ui| {
                    for entry in positions {
                        if ui.selectable_label(false, &entry.name).clicked() {
                            self.machine_ui.target_xy_mm = entry.xy_mm;
                        }
                    }
                });
            if ui
                .add_sized(
                    [78., row],
                    egui::Button::new(localization::text(&ctx, "connection.manage")),
                )
                .clicked()
            {
                self.open_position_manager();
            }
        });
    }

    fn position_origin_controls(&mut self, ui: &mut egui::Ui, ready: bool, blocker: &str) {
        let ctx = ui.ctx().clone();
        let height = PositionMetrics::get(ui).reference;
        let restore = self
            .machine_ui
            .runtime
            .as_ref()
            .zip(self.machine_ui.active())
            .and_then(|(runtime, profile)| runtime.restore_bed_action(profile));
        let origin_ready = self
            .machine_ui
            .runtime
            .as_ref()
            .zip(self.machine_ui.active())
            .is_some_and(|(runtime, profile)| runtime.origin_admission(profile).is_ok());
        let origin_blocker = if ready && !origin_ready {
            localization::text(&ctx, "machine.origin_evidence_required")
        } else {
            blocker.to_owned()
        };
        ui.spacing_mut().item_spacing.x = 12.;
        ui.columns(3, |columns| {
            let ui = &mut columns[0];
            if ui
                .add_enabled(
                    origin_ready,
                    egui::Button::new(
                        egui::RichText::new(localization::text(
                            &ctx,
                            if restore.is_some() {
                                "machine.bed_restore"
                            } else {
                                "machine.set_origin"
                            },
                        ))
                        .size(12.),
                    )
                    .min_size(Vec2::new(ui.available_width(), height))
                    .wrap(),
                )
                .on_hover_text(localization::text(
                    &ctx,
                    if restore.is_some() {
                        "machine.bed_restore_hint"
                    } else {
                        "machine.set_origin_hint"
                    },
                ))
                .on_disabled_hover_text(&origin_blocker)
                .clicked()
            {
                if let Some(action) = restore {
                    self.open_origin_review(&ctx, action);
                } else {
                    self.open_set_origin_review(&ctx);
                }
            }
            let ui = &mut columns[1];
            if ui
                .add_enabled(
                    origin_ready,
                    egui::Button::new(
                        egui::RichText::new(localization::text(&ctx, "machine.clear_origin"))
                            .size(12.),
                    )
                    .min_size(Vec2::new(ui.available_width(), height))
                    .wrap(),
                )
                .on_hover_text(localization::text(&ctx, "machine.clear_origin_hint"))
                .on_disabled_hover_text(&origin_blocker)
                .clicked()
            {
                self.open_origin_review(&ctx, OriginAction::Clear);
            }
            let ui = &mut columns[2];
            // The parking is a saved point: it can be typed without a connection.
            let finish_label = localization::text(&ctx, "machine.parking_hint");
            let finish_enabled = self.machine_ui.active().is_some() && !self.machine_busy();
            let finish = ui.add_enabled(
                finish_enabled,
                egui::Button::new(
                    egui::RichText::new(localization::text(&ctx, "machine.parking_short"))
                        .size(12.),
                )
                .min_size(Vec2::new(ui.available_width(), height))
                .wrap(),
            );
            finish.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, finish_enabled, &finish_label)
            });
            if finish
                .on_hover_text(&finish_label)
                .on_disabled_hover_text(blocker)
                .clicked()
            {
                self.open_parking();
            }
        });
    }

    fn position_home_button(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let ctx = ui.ctx().clone();
        let button = PositionMetrics::get(ui).button;
        let blocker = self.home_blocker();
        let home_enabled = blocker.is_none();
        let home_label = localization::text(&ctx, "machine.home");
        let home = position_icon_button(
            ui,
            "machine-home",
            &home_label,
            home_enabled,
            Vec2::splat(button),
        )
        .on_hover_text(home_label)
        .on_disabled_hover_text(localization::text(
            &ctx,
            blocker.unwrap_or("machine.home_unavailable"),
        ));
        if home.clicked() {
            self.open_home_review(&ctx);
        }
        home
    }

    pub(super) fn machine_jog_pad(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        position: Option<[f64; 2]>,
    ) {
        let metrics = PositionMetrics::get(ui);
        let step = PositionJogStep::new(
            self.machine_ui.jog_step_mm,
            ui.input(|input| {
                if input.focused {
                    input.modifiers
                } else {
                    egui::Modifiers::NONE
                }
            }),
        );
        let available = ready && position.is_some() && step.valid;
        let blocker_key = super::super::machine_status::position_blocker_key(
            self.machine_ui
                .runtime
                .as_ref()
                .map(|runtime| runtime.status().state),
            self.machine_ui.start_job.is_some(),
            position.is_some(),
        )
        .unwrap_or(if self.machine_ui.bed_blocked() {
            "machine.bed_guidance"
        } else if step.valid {
            "machine.position_unavailable"
        } else {
            "machine.jog_step_limit"
        });
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::new("machine-jog-admission"),
                (ui.is_enabled(), available),
            );
        });
        ui.scope(|ui| {
            let distance = step.distance_mm;
            egui::Grid::new("machine-jog-pad")
                .min_col_width(metrics.button)
                .min_row_height(metrics.button)
                .spacing([metrics.gap; 2])
                .show(ui, |ui| {
                    for (index, (label, delta)) in [
                        ("", [0., 0.]),
                        ("↑", [0., 1.]),
                        ("", [0., 0.]),
                        ("←", [-1., 0.]),
                        ("", [0., 0.]),
                        ("→", [1., 0.]),
                        ("", [0., 0.]),
                        ("↓", [0., -1.]),
                        ("", [0., 0.]),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let response = if index == 4 {
                            self.position_home_button(ui)
                        } else if label.is_empty() {
                            ui.allocate_response(Vec2::splat(metrics.button), egui::Sense::hover())
                        } else {
                            let (icon, key) = match index {
                                1 => ("nudge-up", "machine.jog_up"),
                                3 => ("nudge-left", "machine.jog_left"),
                                5 => ("nudge-right", "machine.jog_right"),
                                _ => ("nudge-down", "machine.jog_down"),
                            };
                            let tooltip = localization::text_with(
                                ui.ctx(),
                                key,
                                &[(
                                    "distance",
                                    super::super::ui::format_measurement(ui.ctx(), distance),
                                )],
                            );
                            let tooltip = if available {
                                tooltip
                            } else {
                                format!(
                                    "{}\n{}",
                                    tooltip,
                                    localization::text(ui.ctx(), blocker_key)
                                )
                            };
                            let response = position_icon_button(
                                ui,
                                icon,
                                &tooltip,
                                available,
                                Vec2::splat(metrics.button),
                            );
                            response
                                .on_hover_text(&tooltip)
                                .on_disabled_hover_text(&tooltip)
                        };
                        #[cfg(test)]
                        if !label.is_empty() {
                            ui.ctx().data_mut(|data| {
                                let id = egui::Id::new("position-jog-targets-462");
                                let mut rows = if index == 1 {
                                    Vec::new()
                                } else {
                                    data.get_temp::<Vec<Rect>>(id).unwrap_or_default()
                                };
                                rows.push(response.rect);
                                data.insert_temp(id, rows);
                            });
                        }
                        if let Some(modifiers) = (!label.is_empty())
                            .then(|| position_jog_activation(ui, &response))
                            .flatten()
                        {
                            let effective =
                                PositionJogStep::new(self.machine_ui.jog_step_mm, modifiers);
                            let delta = delta.map(|axis| axis * effective.distance_mm);
                            let profile = self.machine_ui.active().cloned().unwrap();
                            let snapshot = if effective.valid {
                                crate::machine::build_incremental_jog(
                                    &profile,
                                    position.unwrap(),
                                    profile.origin.map_vector(delta),
                                    self.machine_ui.jog_feed_mm_min,
                                )
                            } else {
                                Err(localization::text(ui.ctx(), "machine.jog_step_limit"))
                            };
                            match snapshot {
                                Ok(snapshot) => {
                                    if let Some(runtime) = &mut self.machine_ui.runtime {
                                        if let Err(error) = runtime.start_jog(&profile, snapshot) {
                                            self.machine_ui.status = error;
                                        }
                                    }
                                }
                                Err(error) => self.machine_ui.status = error,
                            }
                        }
                        if index % 3 == 2 {
                            ui.end_row();
                        }
                    }
                });
        });
    }
}

/// The units stay in the label so both compact numeric editors retain their full value width.
fn position_setting(
    ui: &mut egui::Ui,
    label: &str,
    units: &str,
    field: super::super::numeric_stepper::DragValue<'_>,
    editable: bool,
    factor: &str,
) -> egui::Response {
    let width = ui.available_width();
    let height = PositionMetrics::get(ui).row;
    let label_response = ui.add_sized(
        [width, 18.],
        egui::Label::new(egui::RichText::new(format!("{label} ({units}){factor}")).size(11.))
            .truncate(),
    );
    let response = ui
        .scope(|ui| {
            super::super::form_controls::numeric_surface(ui);
            ui.spacing_mut().interact_size.y = height;
            ui.add_enabled_ui(editable, |ui| ui.add_sized([width, height], field))
                .inner
        })
        .inner
        .labelled_by(label_response.id);
    if !editable {
        ui.painter().rect_stroke(
            response.rect,
            4.,
            egui::Stroke::new(1., BLUE),
            egui::StrokeKind::Inside,
        );
    }
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new(("position-setting-464", label)),
            response.rect,
        );
        data.insert_temp(
            egui::Id::new(("position-editable-466", label)),
            response.enabled(),
        );
    });
    response
}

/// Keep native button input/focus/disabled presentation and centre only the owned glyph ink.
fn position_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            ui.spacing_mut().button_padding.y = 0.;
            ui.spacing_mut().interact_size = size;
            let response = ui.add_sized(size, egui::Button::new("").min_size(size));
            let glyph = Rect::from_center_size(response.rect.center(), Vec2::splat(20.));
            let color = ui.style().interact(&response).fg_stroke.color;
            icons::paint(ui, icon, glyph, color);
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("position-icon-464", icon)),
                    (response.rect, glyph),
                )
            });
            response
        })
        .inner;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    response
}

/// Derive the command distance without ever writing the stored base step.
#[derive(Clone, Copy, Debug)]
struct PositionJogStep {
    distance_mm: f64,
    modified: bool,
    factor_label: &'static str,
    valid: bool,
}

impl PositionJogStep {
    fn new(base: f64, modifiers: egui::Modifiers) -> Self {
        let (factor, factor_label) = match (modifiers.shift, modifiers.ctrl) {
            (true, false) => (10., " ×10"),
            (false, true) => (0.1, " ÷10"),
            (true, true) => (1., " ×1"),
            _ => (1., ""),
        };
        let raw = base * factor;
        let valid = raw.is_finite() && (0.001..=100.).contains(&raw);
        Self {
            distance_mm: if valid {
                (raw * 1000.).round() / 1000.
            } else {
                raw
            },
            modified: modifiers.shift || modifiers.ctrl,
            factor_label,
            valid,
        }
    }
}

/// macOS can report Control-click as Secondary. Ordinary right-click stays inert.
fn position_jog_activation(ui: &egui::Ui, response: &egui::Response) -> Option<egui::Modifiers> {
    if !response.enabled() {
        return None;
    }
    let control_secondary = cfg!(target_os = "macos") && response.secondary_clicked()
        && ui.input(|input| input.events.iter().any(|event| matches!(event,
            egui::Event::PointerButton {pos, button: egui::PointerButton::Secondary, pressed: false, modifiers}
                if response.rect.contains(*pos) && modifiers.ctrl)));
    if !response.clicked() && !control_secondary {
        return None;
    }
    Some(ui.input(|input| {
        input
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers,
                } if response.rect.contains(*pos)
                    && (*button == egui::PointerButton::Primary
                        || (control_secondary && *button == egui::PointerButton::Secondary)) =>
                {
                    Some(*modifiers)
                }
                _ => None,
            })
            .unwrap_or(input.modifiers)
    }))
}
