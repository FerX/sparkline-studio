//! Presentation only: runtime state and exact protocol evidence stay separate.
use super::{localization, *};
use crate::machine::{
    CommunicationIssue, CommunicationNotice, ConnectionPhase, PortError, RuntimeActivity,
    RuntimeHandle, RuntimeState,
};

pub(super) struct SemanticStatus {
    pub(super) rendered: String,
    pub(super) key: &'static str,
    pub(super) values: Vec<(&'static str, String)>,
    pub(super) communication_issue: Option<CommunicationIssue>,
}

pub(super) struct StatusPresentation {
    pub(super) summary: String,
    pub(super) detail: Option<String>,
    pub(super) guidance: Option<String>,
}

pub(super) fn position_blocker_key(
    state: Option<RuntimeState>,
    preparing: bool,
    position_fresh: bool,
) -> Option<&'static str> {
    match state {
        None | Some(RuntimeState::Disconnected) => {
            Some("machine.read_position_requires_connection")
        }
        Some(RuntimeState::Uncertain) => Some("machine.recovery.uncertain"),
        Some(RuntimeState::Alarm) => Some("machine.recovery.alarm"),
        Some(RuntimeState::Error) => Some("machine.recovery.error"),
        Some(RuntimeState::Diagnostics) => Some("machine.lifecycle.diagnostics"),
        Some(RuntimeState::NotReady) => Some("connection.not_ready"),
        Some(RuntimeState::NeedsHome) => Some("machine.home_required"),
        Some(RuntimeState::Ready | RuntimeState::Complete) if !preparing => {
            (!position_fresh).then_some("machine.position_unavailable")
        }
        _ => Some("machine.position_busy"),
    }
}

pub(super) fn connection_phase_key(phase: ConnectionPhase) -> &'static str {
    match phase {
        ConnectionPhase::Opening => "connection.phase.opening",
        ConnectionPhase::Waiting => "connection.phase.waiting",
        ConnectionPhase::Settings => "connection.phase.settings",
        ConnectionPhase::State => "connection.phase.state",
    }
}

pub(super) fn observation_timeout_key(kind: crate::machine::ObservationKind) -> &'static str {
    use crate::machine::ObservationKind::*;
    match kind {
        Build => "connection.timeout.waiting",
        Settings | Spindle | Configuration => "connection.timeout.settings",
        Parser | Offsets | Startup | Status => "connection.timeout.state",
    }
}

pub(super) fn port_error_keys(error: PortError) -> (&'static str, &'static str) {
    match error {
        PortError::Missing => ("machine.port_missing", "machine.port_missing_help"),
        PortError::Denied => ("machine.port_denied", "machine.port_denied_help"),
        PortError::Open => ("machine.port_open_failed", "machine.port_open_help"),
        PortError::Read => ("machine.port_read_failed", "machine.port_io_help"),
        PortError::Write => ("machine.port_write_failed", "machine.port_io_help"),
    }
}

pub(super) fn issue_keys(issue: CommunicationIssue) -> (&'static str, &'static str) {
    match issue {
        CommunicationIssue::Port(error) => port_error_keys(error),
        CommunicationIssue::PortOwned => (
            "machine.communication_disconnecting",
            "machine.communication_disconnecting_help",
        ),
        CommunicationIssue::DriverStalled => (
            "machine.communication_stalled",
            "machine.communication_stalled_released",
        ),
        CommunicationIssue::ObservationTimeout(query) => (
            observation_timeout_key(query),
            "machine.communication_silent_help",
        ),
        CommunicationIssue::LinkLost => (
            "machine.communication_port_failed",
            "machine.communication_port_help",
        ),
        CommunicationIssue::WorkerEnded => {
            ("machine.connection_ended", "machine.recovery.uncertain")
        }
        CommunicationIssue::ResponseTimeout => (
            "machine.controller_status_timeout",
            "machine.communication_silent_help",
        ),
        CommunicationIssue::AcknowledgementTimeout => (
            "machine.controller_ack_timeout",
            "machine.communication_silent_help",
        ),
        CommunicationIssue::ControllerRestarted => (
            "machine.communication_reset",
            "machine.communication_reset_help",
        ),
        CommunicationIssue::UnrecognizedResponse => (
            "machine.protocol_unrecognized",
            "machine.communication_response_help",
        ),
    }
}

pub(super) fn stall_keys(port_released: bool) -> (&'static str, &'static str) {
    (
        "machine.communication_stalled",
        if port_released {
            "machine.communication_stalled_released"
        } else {
            "machine.communication_stalled_wait"
        },
    )
}

fn protocol_summary_key(raw: &str) -> Option<&'static str> {
    if raw.starts_with("Direct Frame did not reach")
        || raw.starts_with("Low-power Frame did not reach")
    {
        Some("machine.frame_entry_mismatch")
    } else if raw.starts_with("Frame did not return") {
        Some("machine.frame_return_mismatch")
    } else if raw.starts_with("Stop recovery")
        || raw.starts_with("Machine position changed during Stop")
    {
        Some("machine.stop_recovery_failed")
    } else if raw == "Execution cancelled; controller ready" {
        Some("machine.execution_cancelled")
    } else if raw == "Rechecking controller after Stop…" {
        Some("machine.stop_rechecking")
    } else if raw.starts_with("Final position ") {
        Some("machine.final_position_uncertain")
    } else if raw == "Manual movement cancelled" {
        Some("machine.jog_cancelled")
    } else if raw == "Manual movement complete" {
        Some("machine.jog_complete")
    } else {
        None
    }
}

/// A preparation failure may supersede historical completion, never a live
/// controller transition, alarm or uncertain recovery state.
pub(super) fn preparation_replaces_status(
    state: Option<RuntimeState>,
    has_error: bool,
    preparing: bool,
    requires_preview: bool,
) -> bool {
    (has_error || preparing || requires_preview)
        && matches!(
            state,
            None | Some(RuntimeState::Ready | RuntimeState::Complete | RuntimeState::Disconnected)
        )
}

pub(super) fn runtime_key(state: RuntimeState) -> &'static str {
    match state {
        RuntimeState::Connecting => "machine.lifecycle.connecting",
        RuntimeState::Observing => "machine.lifecycle.observing",
        RuntimeState::Diagnostics => "machine.lifecycle.diagnostics",
        RuntimeState::NotReady => "machine.lifecycle.not_ready",
        RuntimeState::NeedsHome => "machine.lifecycle.needs_home",
        RuntimeState::Homing => "machine.lifecycle.homing",
        RuntimeState::JogStarting => "machine.lifecycle.jog_starting",
        RuntimeState::Jogging => "machine.lifecycle.jogging",
        RuntimeState::Starting => "machine.lifecycle.starting",
        RuntimeState::Ready => "machine.lifecycle.ready",
        RuntimeState::Running => "machine.lifecycle.running",
        RuntimeState::Holding => "machine.lifecycle.holding",
        RuntimeState::Stopping => "machine.lifecycle.stopping",
        RuntimeState::Complete => "machine.lifecycle.complete",
        RuntimeState::Alarm => "machine.lifecycle.alarm",
        RuntimeState::Uncertain => "machine.lifecycle.uncertain",
        RuntimeState::Error => "machine.lifecycle.error",
        RuntimeState::Disconnected => "machine.lifecycle.disconnected",
    }
}

pub(super) fn runtime_presentation(
    ctx: &egui::Context,
    runtime: &RuntimeHandle,
) -> StatusPresentation {
    let status = runtime.status();
    let raw = status.message.as_str();
    match runtime.communication_notice() {
        Some(CommunicationNotice::WaitingForRelease) => StatusPresentation {
            summary: localization::text(ctx, "machine.communication_disconnecting"),
            guidance: Some(localization::text(
                ctx,
                "machine.communication_disconnecting_help",
            )),
            detail: Some(raw.to_owned()),
        },
        Some(CommunicationNotice::Stalled { port_released }) => {
            watchdog_presentation(ctx, raw, port_released, status.fault_recovery.as_ref())
        }
        None => match (&status.fault_recovery, status.activity) {
            (Some(recovery), _) => {
                fault_presentation(ctx, raw, recovery, status.communication_issue)
            }
            (None, Some(RuntimeActivity::Connection(phase))) => StatusPresentation {
                summary: localization::text(ctx, connection_phase_key(phase)),
                detail: None,
                guidance: None,
            },
            (None, _) => presentation_with_issue(
                ctx,
                raw,
                None,
                Some((status.state, raw)),
                status.communication_issue,
            ),
        },
    }
}

pub(super) fn presentation(
    ctx: &egui::Context,
    raw: &str,
    semantic: Option<&SemanticStatus>,
    runtime: Option<(RuntimeState, &str)>,
) -> StatusPresentation {
    presentation_with_issue(ctx, raw, semantic, runtime, None)
}

pub(super) fn presentation_with_issue(
    ctx: &egui::Context,
    raw: &str,
    semantic: Option<&SemanticStatus>,
    runtime: Option<(RuntimeState, &str)>,
    issue: Option<CommunicationIssue>,
) -> StatusPresentation {
    if let Some(semantic) = semantic.filter(|notice| notice.rendered == raw) {
        return StatusPresentation {
            summary: localization::text_with(ctx, semantic.key, &semantic.values),
            detail: semantic.communication_issue.map(|_| raw.to_owned()),
            guidance: semantic
                .communication_issue
                .map(|issue| localization::text(ctx, issue_keys(issue).1)),
        };
    }
    if let Some((state, message)) = runtime.filter(|(_, message)| *message == raw) {
        if let Some(CommunicationIssue::Port(error)) =
            issue.filter(|_| matches!(state, RuntimeState::Uncertain | RuntimeState::Alarm))
        {
            let (summary, help) = port_error_keys(error);
            return StatusPresentation {
                summary: localization::text(ctx, runtime_key(state)),
                detail: Some(message.to_owned()),
                guidance: Some(format!(
                    "{}\n{}\n{}",
                    localization::text(
                        ctx,
                        if state == RuntimeState::Uncertain {
                            "machine.recovery.uncertain"
                        } else {
                            "machine.recovery.alarm"
                        }
                    ),
                    localization::text(ctx, summary),
                    localization::text(ctx, help)
                )),
            };
        }
        let communication = issue.map(issue_keys);
        return StatusPresentation {
            summary: localization::text(
                ctx,
                communication
                    .map(|keys| keys.0)
                    .or_else(|| protocol_summary_key(raw))
                    .unwrap_or(runtime_key(state)),
            ),
            detail: Some(message.to_owned()),
            guidance: communication
                .map(|(_, guidance)| guidance)
                .or(match state {
                    RuntimeState::Uncertain => Some("machine.recovery.uncertain"),
                    RuntimeState::Alarm => Some("machine.recovery.alarm"),
                    RuntimeState::Error => Some("machine.recovery.error"),
                    RuntimeState::Diagnostics => Some("machine.recovery.diagnostics"),
                    RuntimeState::NotReady => Some("machine.recovery.not_ready"),
                    _ => None,
                })
                .map(|key| localization::text(ctx, key)),
        };
    }
    let key = issue
        .map(issue_keys)
        .map(|keys| keys.0)
        .or_else(|| protocol_summary_key(raw))
        .or(match raw {
            "Offline" | "Controller connection is closed" => Some("machine.offline"),
            "Macro name must contain at most 120 characters" => Some("machine.macro_name_required"),
            "Enter an ASCII command program of at most 16 KiB" => Some("machine.macro_ascii"),
            "Macros cannot write settings, enable the laser or address non-XY axes" => {
                Some("machine.macro_source_refused")
            }
            "The controller is already at the requested position" => {
                Some("machine.already_at_position")
            }
            "Move would leave the declared machine workspace"
            | "Jog would leave the declared machine workspace" => {
                Some("machine.move_outside_workspace")
            }
            "Choose a nonzero jog of at most 100 mm per axis" => Some("machine.move_limit"),
            "Manual Go is limited to 100 mm per axis" => Some("machine.move_limit"),
            "Use reviewed execution for commands that are not read-only queries" => {
                Some("machine.query_refused")
            }
            "Create and review Preview before Frame" => Some("frame.requires_preview"),
            "Create Preview and finish the current operation before opening Frame" => {
                Some("frame.finish_operation_first")
            }
            "Wait for a new current-position observation before reviewing Frame" => {
                Some("frame.wait_position")
            }
            "Open Frame first" => Some("frame.open_first"),
            "Wait for the complete Frame outline" => Some("frame.wait_outline"),
            "Frame source changed; reopen it" | "Frame source changed; close and reopen it" => {
                Some("frame.source_changed")
            }
            "Frame worker stopped; review again" => Some("frame.worker_stopped"),
            "Review Preview again" => Some("frame.review_preview_again"),
            "The plan changed; reopen Frame" => Some("frame.plan_changed"),
            "Preparing immutable execution snapshot…" => Some("machine.preparing_snapshot"),
            "Laser positioning cancelled" => Some("machine.position_cancelled"),
            _ => None,
        });
    StatusPresentation {
        summary: localization::text(ctx, key.unwrap_or("machine.status_message")),
        detail: (issue.is_some() || protocol_summary_key(raw).is_some() || key.is_none())
            .then(|| raw.to_owned()),
        guidance: issue
            .map(issue_keys)
            .map(|(_, guidance)| localization::text(ctx, guidance)),
    }
}

fn extra_details(status: &StatusPresentation) -> (Option<&str>, Option<&str>) {
    let detail = status
        .detail
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.trim() != status.summary.trim());
    let guidance = status.guidance.as_deref().filter(|value| {
        !value.trim().is_empty()
            && value.trim() != status.summary.trim()
            && detail.is_none_or(|detail| value.trim() != detail.trim())
    });
    (detail, guidance)
}

fn details_contents(
    ui: &mut egui::Ui,
    status: &StatusPresentation,
    detail: Option<&str>,
    guidance: Option<&str>,
) {
    let width = 320_f32.min((ui.ctx().screen_rect().width() - 32.).max(1.));
    ui.set_width(width);
    let scroll = egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .max_height(240.)
        .show(ui, |ui| {
            ui.add(egui::Label::new(&status.summary).selectable(true).wrap());
            if let Some(guidance) = guidance {
                ui.add(egui::Label::new(guidance).wrap());
            }
            if let Some(detail) = detail {
                ui.separator();
                ui.strong(localization::text(ui.ctx(), "machine.incident_cause"));
                ui.add(egui::Label::new(detail).selectable(true).wrap());
            }
        });
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new("machine-status-popup-rect"),
            scroll.inner_rect,
        )
    });
    #[cfg(not(test))]
    let _ = scroll;
}

pub(super) fn show(ui: &mut egui::Ui, status: StatusPresentation) {
    ui.add(egui::Label::new(&status.summary).wrap());
    let (detail, guidance) = extra_details(&status);
    if detail.is_some() || guidance.is_some() {
        ui.menu_button(localization::text(ui.ctx(), "generator.details"), |ui| {
            details_contents(ui, &status, detail, guidance);
        });
    }
}

/// Natural summary and Details width for the flexible drawing footer.
pub(super) fn footer_width(ui: &egui::Ui, status: &StatusPresentation) -> f32 {
    let summary = ui
        .painter()
        .layout_no_wrap(
            status.summary.clone(),
            egui::FontId::proportional(12.),
            ui.visuals().text_color(),
        )
        .size()
        .x;
    let (detail, guidance) = extra_details(status);
    let details = if detail.is_some() || guidance.is_some() {
        ui.painter()
            .layout_no_wrap(
                localization::text(ui.ctx(), "generator.details"),
                egui::TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x
            + 24.
            + ui.spacing().item_spacing.x
    } else {
        0.
    };
    (summary + details).ceil() + 2.
}

/// Reserve a vocabulary-wide height so runtime transitions cannot move Position controls.
pub(super) fn position_strip_height(ui: &egui::Ui, width: f32) -> f32 {
    let details = ui
        .painter()
        .layout_no_wrap(
            localization::text(ui.ctx(), "generator.details"),
            egui::TextStyle::Button.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x
        + 24.
        + ui.spacing().item_spacing.x;
    let text_width = (width - 64. - 2. * ui.spacing().item_spacing.x - details).max(1.);
    let states = [
        None,
        Some(RuntimeState::Connecting),
        Some(RuntimeState::Observing),
        Some(RuntimeState::NeedsHome),
        Some(RuntimeState::Homing),
        Some(RuntimeState::JogStarting),
        Some(RuntimeState::Jogging),
        Some(RuntimeState::Starting),
        Some(RuntimeState::Ready),
        Some(RuntimeState::Running),
        Some(RuntimeState::Holding),
        Some(RuntimeState::Stopping),
        Some(RuntimeState::Complete),
        Some(RuntimeState::Alarm),
        Some(RuntimeState::Uncertain),
        Some(RuntimeState::Error),
        Some(RuntimeState::Disconnected),
    ];
    states
        .into_iter()
        .flat_map(|state| {
            [
                position_blocker_key(state, false, false),
                state.map(runtime_key),
            ]
        })
        .flatten()
        .map(|key| {
            ui.painter()
                .layout(
                    localization::text(ui.ctx(), key),
                    egui::FontId::proportional(12.),
                    ui.visuals().text_color(),
                    text_width,
                )
                .size()
                .y
                .ceil()
                + 4.
        })
        .fold(32., f32::max)
}

pub(super) fn footer(ui: &mut egui::Ui, status: &StatusPresentation, failure: bool) {
    compact_contents(ui, status, failure, true);
}

pub(super) fn compact(ui: &mut egui::Ui, status: StatusPresentation, failure: bool) {
    compact_contents(ui, &status, failure, false);
}

fn compact_contents(ui: &mut egui::Ui, status: &StatusPresentation, failure: bool, wrap: bool) {
    let ctx = ui.ctx().clone();
    // The shell's normal 32px buttons must not expand a fixed-height status row.
    ui.spacing_mut().interact_size.y = 20.;
    ui.spacing_mut().button_padding.y = 2.;
    let details_label = localization::text(&ctx, "generator.details");
    let (detail, guidance) = extra_details(status);
    let has_details = detail.is_some() || guidance.is_some();
    #[cfg(test)]
    ctx.data_mut(|data| {
        data.remove::<(Rect, Rect)>(egui::Id::new("machine-status-details-rect"));
    });
    let details_width = if has_details {
        ui.painter()
            .layout_no_wrap(
                details_label.clone(),
                egui::TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x
            + 24.
            + ui.spacing().item_spacing.x
    } else {
        0.
    };
    let width = (ui.available_width() - details_width).max(1.);
    let color = if failure {
        ui.visuals().error_fg_color
    } else {
        ui.visuals().text_color()
    };
    let label = egui::Label::new(egui::RichText::new(&status.summary).color(color).size(12.))
        .halign(egui::Align::Min);
    let height = if wrap {
        ui.painter()
            .layout(
                status.summary.clone(),
                egui::FontId::proportional(12.),
                color,
                width,
            )
            .size()
            .y
            .max(20.)
    } else {
        20.
    };
    let response = if wrap {
        // add_sized uses a justified layout, which stretches multiline prose.
        ui.allocate_ui_with_layout(
            Vec2::new(width, height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| ui.add(label.wrap()),
        )
        .inner
    } else {
        ui.add_sized([width, height], label.truncate())
    };
    response.on_hover_text(&status.summary);
    if !has_details {
        return;
    }
    let details = ui.menu_button(details_label, |ui| {
        details_contents(ui, status, detail, guidance);
    });
    #[cfg(test)]
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new("machine-status-details-rect"),
            (details.response.rect, ui.clip_rect()),
        )
    });
    #[cfg(not(test))]
    let _ = details;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn position486_guidance_wraps_without_moving_controls_across_states() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                for width in [280., 328., 360., 420.] {
                    let ctx = egui::Context::default();
                    localization::set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let mut anchor = None;
                    for state in [
                        None,
                        Some(RuntimeState::Ready),
                        Some(RuntimeState::Jogging),
                        Some(RuntimeState::Alarm),
                        Some(RuntimeState::Uncertain),
                        Some(RuntimeState::Error),
                    ] {
                        let summary = localization::text(
                            &ctx,
                            position_blocker_key(state, false, false).unwrap(),
                        );
                        let status = StatusPresentation {
                            summary: summary.clone(),
                            detail: Some("Protocol evidence".into()),
                            guidance: None,
                        };
                        let mut bounds = Rect::NOTHING;
                        let mut next = 0.;
                        let output = ctx.run(egui::RawInput::default(), |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                ui.set_width(width);
                                let height = position_strip_height(ui, width);
                                bounds = ui
                                    .allocate_ui_with_layout(
                                        Vec2::new(width, height),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_sized([32., 32.], egui::Button::new(""));
                                            ui.add_sized([32., 32.], egui::Button::new(""));
                                            footer(ui, &status, false);
                                        },
                                    )
                                    .response
                                    .rect;
                                next = ui.next_widget_position().y;
                            });
                        });
                        if let Some(before) = anchor {
                            assert_eq!(next, before, "{locale:?}, {width}, {state:?}");
                        }
                        anchor = Some(next);
                        let text = output
                            .shapes
                            .iter()
                            .find_map(|shape| match &shape.shape {
                                egui::Shape::Text(text) if text.galley.text() == summary => {
                                    Some(text)
                                }
                                _ => None,
                            })
                            .expect("full summary is painted");
                        assert!(!text.galley.elided, "{locale:?}, {width}, {summary}");
                        assert!(!text.galley.job.justify, "Keep natural word spacing");
                        assert!(text.pos.y >= bounds.top() - 0.1);
                        assert!(text.pos.y + text.galley.size().y <= bounds.bottom() + 0.1);
                    }
                }
            }
        }
    }

    #[test]
    fn recovery335_busy_position_guidance_never_reports_a_missing_connection() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            localization::set_locale(&ctx, locale);
            for state in [
                RuntimeState::JogStarting,
                RuntimeState::Jogging,
                RuntimeState::Running,
                RuntimeState::Holding,
                RuntimeState::Stopping,
            ] {
                let key = position_blocker_key(Some(state), false, true).unwrap();
                let text = localization::text(&ctx, key);
                assert!(!text.to_lowercase().contains("connect"));
                assert!(!text.to_lowercase().contains("collega"));
                assert_ne!(text, key);
            }
            assert_eq!(
                position_blocker_key(Some(RuntimeState::Ready), false, true),
                None
            );
            assert_eq!(
                position_blocker_key(Some(RuntimeState::Ready), false, false),
                Some("machine.position_unavailable")
            );
            let raw = "Final position differs from the requested target; target_um=[5000, 0]; observed_um=[0, 0]";
            let view = presentation(&ctx, raw, None, Some((RuntimeState::Uncertain, raw)));
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.final_position_uncertain")
            );
            assert_eq!(view.detail.as_deref(), Some(raw));
            let raw = "Direct Frame did not reach the reviewed entry position; target_um=[1912,4891]; observed_um=[1910,4890]; bound_um=[0,0]";
            let view = presentation(&ctx, raw, None, Some((RuntimeState::Uncertain, raw)));
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.frame_entry_mismatch")
            );
            assert_eq!(view.detail.as_deref(), Some(raw));
            assert_eq!(
                view.guidance,
                Some(localization::text(&ctx, "machine.recovery.uncertain"))
            );
            let raw = "Execution cancelled; controller ready";
            let view = presentation(&ctx, raw, None, Some((RuntimeState::Ready, raw)));
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.execution_cancelled")
            );
            assert!(view.guidance.is_none());
        }
    }
    #[test]
    fn runtime_state_is_localized_but_never_hides_a_different_local_rejection() {
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            let raw = "Ready after observation 123.456 / private device";
            let view = presentation(&ctx, raw, None, Some((RuntimeState::Ready, raw)));
            assert_eq!(
                view.summary,
                localization::text(&ctx, runtime_key(RuntimeState::Ready))
            );
            assert_eq!(view.detail.as_deref(), Some(raw));
            let error = "Rejected command: /tmp/Caffè.gcode, line 42";
            let view = presentation(&ctx, error, None, Some((RuntimeState::Ready, raw)));
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.status_message")
            );
            assert_eq!(view.detail.as_deref(), Some(error));
            assert_ne!(
                view.summary,
                localization::text(&ctx, runtime_key(RuntimeState::Ready))
            );
        }
    }
    #[test]
    fn semantic_feedback_relocalizes_without_translating_query_or_reusing_stale_ownership() {
        let ctx = egui::Context::default();
        let values = vec![("query", "$G private à".to_owned())];
        localization::set_locale(&ctx, localization::UiLocale::English);
        let rendered = localization::text_with(&ctx, "machine.query_queued", &values);
        let semantic = SemanticStatus {
            rendered: rendered.clone(),
            key: "machine.query_queued",
            values,
            communication_issue: None,
        };
        localization::set_locale(&ctx, localization::UiLocale::Italian);
        let view = presentation(&ctx, &rendered, Some(&semantic), None);
        assert!(view.summary.contains("$G private à"));
        assert_eq!(
            view.summary,
            localization::text_with(&ctx, semantic.key, &semantic.values)
        );
        assert!(view.detail.is_none());
        assert!(
            presentation(&ctx, "different failure", Some(&semantic), None)
                .detail
                .is_some()
        );
    }
    #[test]
    fn every_runtime_state_has_semantic_bilingual_guidance_and_exact_evidence() {
        let ctx = egui::Context::default();
        let states = [
            RuntimeState::Connecting,
            RuntimeState::Observing,
            RuntimeState::NeedsHome,
            RuntimeState::Homing,
            RuntimeState::JogStarting,
            RuntimeState::Jogging,
            RuntimeState::Starting,
            RuntimeState::Ready,
            RuntimeState::Running,
            RuntimeState::Holding,
            RuntimeState::Stopping,
            RuntimeState::Complete,
            RuntimeState::Alarm,
            RuntimeState::Uncertain,
            RuntimeState::Error,
            RuntimeState::Disconnected,
        ];
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for state in states {
                let view = presentation(
                    &ctx,
                    "exact raw evidence à 0.123456789",
                    None,
                    Some((state, "exact raw evidence à 0.123456789")),
                );
                assert_ne!(view.summary, runtime_key(state));
                assert_eq!(view.summary, localization::text(&ctx, runtime_key(state)));
                assert_eq!(
                    view.detail.as_deref(),
                    Some("exact raw evidence à 0.123456789")
                );
            }
        }
    }
    #[test]
    fn preparation_failure_never_masks_live_control_or_recovery_status() {
        for state in [
            RuntimeState::Connecting,
            RuntimeState::Observing,
            RuntimeState::NeedsHome,
            RuntimeState::Homing,
            RuntimeState::JogStarting,
            RuntimeState::Jogging,
            RuntimeState::Starting,
            RuntimeState::Running,
            RuntimeState::Holding,
            RuntimeState::Stopping,
            RuntimeState::Alarm,
            RuntimeState::Uncertain,
            RuntimeState::Error,
        ] {
            assert!(
                !preparation_replaces_status(Some(state), true, false, true),
                "{state:?}"
            );
        }
        for state in [
            None,
            Some(RuntimeState::Ready),
            Some(RuntimeState::Complete),
            Some(RuntimeState::Disconnected),
        ] {
            assert!(preparation_replaces_status(state, true, false, false));
            assert!(!preparation_replaces_status(state, false, false, false));
            assert!(preparation_replaces_status(state, true, true, false));
            assert!(preparation_replaces_status(state, false, true, false));
            assert!(preparation_replaces_status(state, false, false, true));
        }
    }
}

/// Recovery outcomes come from the transport actor, never inferred from Idle text.
pub(super) fn fault_presentation(
    ctx: &egui::Context,
    cause: &str,
    recovery: &crate::machine::FaultRecovery,
    issue: Option<CommunicationIssue>,
) -> StatusPresentation {
    use crate::machine::{FaultRecovery, FaultRecoveryBlocker};
    let (summary, guidance) = match recovery {
        FaultRecovery::Checking => ("machine.fault_checking", "machine.fault_checking_help"),
        FaultRecovery::Verified => ("machine.fault_verified", "machine.fault_verified_help"),
        FaultRecovery::Unavailable(FaultRecoveryBlocker::PositionUnproven) => (
            "machine.fault_position_unproven",
            "machine.recovery.uncertain",
        ),
        FaultRecovery::Unavailable(FaultRecoveryBlocker::ResetUnconfirmed) => (
            "machine.fault_reset_unconfirmed",
            "machine.recovery.uncertain",
        ),
        FaultRecovery::Unavailable(FaultRecoveryBlocker::VerificationFailed(_)) => (
            "machine.fault_verification_failed",
            "machine.recovery.uncertain",
        ),
    };
    let detail = match recovery {
        FaultRecovery::Unavailable(FaultRecoveryBlocker::VerificationFailed(reason)) => {
            format!("{cause}\n{reason}")
        }
        _ => cause.to_owned(),
    };
    let mut guidance = localization::text(ctx, guidance);
    if matches!(recovery, FaultRecovery::Unavailable(_)) {
        if let Some((_, category_help)) = issue.map(issue_keys) {
            guidance = format!("{}\n{}", localization::text(ctx, category_help), guidance);
        }
    }
    if let Some(CommunicationIssue::Port(error)) = issue {
        let (summary, _) = port_error_keys(error);
        guidance = format!("{}\n{}", guidance, localization::text(ctx, summary));
    }
    StatusPresentation {
        summary: localization::text(ctx, summary),
        detail: Some(detail),
        guidance: Some(guidance),
    }
}

pub(super) fn watchdog_presentation(
    ctx: &egui::Context,
    cause: &str,
    port_released: bool,
    retained_recovery: Option<&crate::machine::FaultRecovery>,
) -> StatusPresentation {
    let (summary, guidance) = stall_keys(port_released);
    StatusPresentation {
        summary: localization::text(ctx, summary),
        detail: Some(match retained_recovery {
            Some(recovery) => {
                format!("{cause}\nRetained recovery evidence (not current): {recovery:?}")
            }
            None => cause.to_owned(),
        }),
        guidance: Some(localization::text(ctx, guidance)),
    }
}

#[cfg(test)]
mod fault_tests {
    use super::*;
    use crate::machine::{FaultRecovery, FaultRecoveryBlocker};
    #[test]
    fn recovery456_outcomes_are_localized_with_exact_cause_and_next_action() {
        let ctx = egui::Context::default();
        let cause = "Unknown GRBL response: [MSG:unexpected456]; Fault reset byte transmitted";
        for locale in [
            localization::UiLocale::Italian,
            localization::UiLocale::English,
        ] {
            localization::set_locale(&ctx, locale);
            for outcome in [
                FaultRecovery::Checking,
                FaultRecovery::Verified,
                FaultRecovery::Unavailable(FaultRecoveryBlocker::PositionUnproven),
                FaultRecovery::Unavailable(FaultRecoveryBlocker::ResetUnconfirmed),
                FaultRecovery::Unavailable(FaultRecoveryBlocker::VerificationFailed(
                    "Changed position".into(),
                )),
            ] {
                let view = fault_presentation(
                    &ctx,
                    cause,
                    &outcome,
                    Some(CommunicationIssue::UnrecognizedResponse),
                );
                assert!(!view.summary.starts_with("machine."));
                assert!(view.detail.as_ref().unwrap().contains(cause));
                assert!(!view.guidance.unwrap().starts_with("machine."));
            }
            let view = presentation_with_issue(
                &ctx,
                cause,
                None,
                Some((RuntimeState::Uncertain, cause)),
                Some(CommunicationIssue::UnrecognizedResponse),
            );
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.protocol_unrecognized")
            );
        }
    }

    #[test]
    fn communication_details_explain_actual_cause_and_next_action_in_both_languages() {
        let ctx = egui::Context::default();
        let cases = [
            ("Connection lost; execution outcome is uncertain", CommunicationIssue::LinkLost, "machine.communication_port_failed", "machine.communication_port_help"),
            ("Controller acknowledgement stalled without observed motion; execution outcome is uncertain", CommunicationIssue::AcknowledgementTimeout, "machine.controller_ack_timeout", "machine.communication_silent_help"),
            ("Controller reset during execution; outcome is uncertain", CommunicationIssue::ControllerRestarted, "machine.communication_reset", "machine.communication_reset_help"),
            ("Unknown GRBL response: [MSG:unrecognized_541]", CommunicationIssue::UnrecognizedResponse, "machine.protocol_unrecognized", "machine.communication_response_help"),
        ];
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for (raw, issue, summary, guidance) in cases {
                let view = presentation_with_issue(
                    &ctx,
                    raw,
                    None,
                    Some((RuntimeState::Uncertain, raw)),
                    Some(issue),
                );
                assert_eq!(view.summary, localization::text(&ctx, summary));
                assert_eq!(view.guidance, Some(localization::text(&ctx, guidance)));
                assert_eq!(view.detail.as_deref(), Some(raw));
                assert_ne!(view.summary, summary);
            }
            let unknown = "Unexpected driver diagnostic: exact à 0.000123";
            let view = presentation(&ctx, unknown, None, Some((RuntimeState::Error, unknown)));
            assert_eq!(view.detail.as_deref(), Some(unknown));
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.lifecycle.error")
            );
        }
    }

    #[test]
    fn communication_requested_reset_is_never_presented_as_observed_controller_restart() {
        let ctx = egui::Context::default();
        for raw in [
            "Fault reset byte transmitted; physical stop remains unverified",
            "Fault reset could not be transmitted: driver failure",
            "Low-power Frame was interrupted after M4; controller reset was required",
            "Stop recovery failed: reset was not observed",
            "Unknown GRBL response: [MSG:reset failed]; Fault reset byte transmitted",
        ] {
            assert_ne!(
                presentation(&ctx, raw, None, Some((RuntimeState::Uncertain, raw))).summary,
                localization::text(&ctx, "machine.communication_reset")
            );
            let recovery = crate::machine::FaultRecovery::Unavailable(
                crate::machine::FaultRecoveryBlocker::ResetUnconfirmed,
            );
            let view = fault_presentation(&ctx, raw, &recovery, None);
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.fault_reset_unconfirmed")
            );
            assert_eq!(view.detail.as_deref(), Some(raw));
        }
        let verified = crate::machine::FaultRecovery::Verified;
        let view = fault_presentation(&ctx, "Unknown GRBL response: old cause", &verified, None);
        assert_eq!(
            view.summary,
            localization::text(&ctx, "machine.fault_verified")
        );
        assert_eq!(
            view.guidance,
            Some(localization::text(&ctx, "machine.fault_verified_help"))
        );
        let cause = "Machine communication call stalled: write exceeded 3000 ms; communication worker exited; explicit reconnect required";
        for retained in [
            crate::machine::FaultRecovery::Unavailable(
                crate::machine::FaultRecoveryBlocker::ResetUnconfirmed,
            ),
            crate::machine::FaultRecovery::Checking,
            crate::machine::FaultRecovery::Verified,
        ] {
            let view = watchdog_presentation(&ctx, cause, true, Some(&retained));
            assert_eq!(
                view.summary,
                localization::text(&ctx, "machine.communication_stalled")
            );
            assert_eq!(
                view.guidance,
                Some(localization::text(
                    &ctx,
                    "machine.communication_stalled_released"
                ))
            );
            let detail = view.detail.unwrap();
            assert!(detail.starts_with(cause) && detail.contains("not current"));
        }
    }
}

#[cfg(test)]
mod compact_details_tests {
    use super::*;

    #[test]
    fn plain_status_never_offers_empty_or_repeated_details_471() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            localization::set_locale(&ctx, locale);
            let summary = localization::text(&ctx, "machine.offline");
            for repeated in [false, true] {
                let output = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            compact(
                                ui,
                                StatusPresentation {
                                    summary: summary.clone(),
                                    detail: repeated.then(|| summary.clone()),
                                    guidance: Some("  ".into()),
                                },
                                false,
                            )
                        });
                    });
                });
                assert!(ctx
                    .data_mut(|data| data
                        .get_temp::<(Rect, Rect)>(egui::Id::new("machine-status-details-rect")))
                    .is_none());
                let details = localization::text(&ctx, "generator.details");
                assert!(!output
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(details.as_str())));
            }
        }
    }

    #[test]
    fn useful_details_open_wrapped_bounded_and_keep_exact_cause_471() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                for width in [1000., 1710.] {
                    let ctx = egui::Context::default();
                    ctx.enable_accesskit();
                    localization::set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let cause = format!("Unknown GRBL response: {}", "exact_471_à".repeat(600));
                    let frame = |events| {
                        ctx.run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(
                                    Pos2::ZERO,
                                    Vec2::new(width, 852.),
                                )),
                                events,
                                ..Default::default()
                            },
                            |ctx| {
                                egui::TopBottomPanel::top("471-status").show(ctx, |ui| {
                                    ui.horizontal(|ui| {
                                        compact(
                                            ui,
                                            StatusPresentation {
                                                summary: localization::text(
                                                    ctx,
                                                    "machine.protocol_unrecognized",
                                                ),
                                                detail: Some(cause.clone()),
                                                guidance: Some(localization::text(
                                                    ctx,
                                                    "machine.recovery.uncertain",
                                                )),
                                            },
                                            true,
                                        )
                                    });
                                });
                                egui::CentralPanel::default().show(ctx, |_| {});
                            },
                        )
                    };
                    for _ in 0..3 {
                        let _ = frame(vec![]);
                    }
                    let (target, clip) = ctx
                        .data_mut(|data| {
                            data.get_temp::<(Rect, Rect)>(egui::Id::new(
                                "machine-status-details-rect",
                            ))
                        })
                        .unwrap();
                    assert!(clip.contains_rect(target));
                    let mut exact_cause_seen = false;
                    for pressed in [true, false] {
                        let output = frame(vec![
                            egui::Event::PointerMoved(target.center()),
                            egui::Event::PointerButton {
                                pos: target.center(),
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]);
                        exact_cause_seen |= output
                            .platform_output
                            .accesskit_update
                            .unwrap()
                            .nodes
                            .iter()
                            .any(|(_, node)| {
                                node.label() == Some(cause.as_str())
                                    || node.value() == Some(cause.as_str())
                            });
                    }
                    for _ in 0..5 {
                        let output = frame(vec![]);
                        exact_cause_seen |= output
                            .platform_output
                            .accesskit_update
                            .unwrap()
                            .nodes
                            .iter()
                            .any(|(_, node)| {
                                node.label() == Some(cause.as_str())
                                    || node.value() == Some(cause.as_str())
                            });
                    }
                    let popup = ctx
                        .data_mut(|data| {
                            data.get_temp::<Rect>(egui::Id::new("machine-status-popup-rect"))
                        })
                        .expect("actual Details pointer click opens the menu");
                    assert!(popup.width() <= 320.1 && popup.width() >= 300., "{popup:?}");
                    assert!(popup.height() <= 240.1, "{popup:?}");
                    assert!(popup.left() >= 0. && popup.right() <= width, "{popup:?}");
                    assert!(
                        exact_cause_seen,
                        "The complete raw evidence must remain copyable"
                    );
                    assert_eq!(
                        ctx.data_mut(|data| data.get_temp::<(Rect, Rect)>(egui::Id::new(
                            "machine-status-details-rect"
                        )))
                        .unwrap(),
                        (target, clip)
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod port_tests;
