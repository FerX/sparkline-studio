//! One bounded, session-local incident; no transport or persistence authority.
use super::*;
use crate::machine::{
    CommunicationIssue, CommunicationNotice, Progress, RuntimeHandle, RuntimeStatus,
};

fn bounded(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

#[derive(Default)]
pub(super) struct Incidents {
    pub(super) last: Option<Incident>,
    latched: bool,
    previous: Option<RuntimeState>,
    device: String,
    port: String,
    progress: Option<Progress>,
    last_rx: Option<String>,
    ignored_rx: Option<String>,
}
pub(super) struct Incident {
    timestamp: String,
    device: String,
    port: String,
    phase: Option<RuntimeState>,
    cause: String,
    /// Read from the same evidence as `cause`.
    code: Option<crate::machine::ControllerCode>,
    communication_issue: Option<CommunicationIssue>,
    interruption: Option<crate::machine::Interruption>,
    protocol_evidence: Option<String>,
    watchdog_port_released: Option<bool>,
    firmware: Option<crate::machine::ControllerDialect>,
    progress: Progress,
    last_rx: Option<String>,
    requested: bool,
}
impl Incidents {
    pub(super) fn begin(&mut self, profile: Option<&MachineProfile>) {
        self.latched = false;
        self.previous = None;
        self.progress = None;
        self.last_rx = None;
        self.ignored_rx = None;
        self.device = profile.map(|p| bounded(&p.name, 256)).unwrap_or_default();
        self.port = profile
            .map(|p| bounded(&p.serial_port, 256))
            .unwrap_or_default();
    }
    pub(super) fn observe_runtime(&mut self, runtime: &RuntimeHandle) {
        self.observe(
            runtime.status(),
            runtime.disconnect_requested(),
            runtime.disconnected_by_request(),
            runtime.communication_notice(),
        );
    }

    fn observe(
        &mut self,
        status: &RuntimeStatus,
        requested: bool,
        orderly_disconnect: bool,
        notice: Option<CommunicationNotice>,
    ) {
        let watchdog_port_released = match notice {
            Some(CommunicationNotice::Stalled { port_released }) => Some(port_released),
            _ => None,
        };
        let continuing_watchdog = self.last.as_ref().is_some_and(|last| {
            last.watchdog_port_released.is_some()
                && last.communication_issue == Some(CommunicationIssue::DriverStalled)
        }) && watchdog_port_released.is_some()
            && status.interruption.as_ref().is_none_or(|next| {
                next.communication_issue == Some(CommunicationIssue::DriverStalled)
            });
        let new_interruption = status.interruption.as_ref().is_some_and(|next| {
            self.last
                .as_ref()
                .and_then(|last| last.interruption.as_ref())
                .is_none_or(|old| old.id != next.id)
        });
        if (!continuing_watchdog && new_interruption)
            || (watchdog_port_released.is_some()
                && matches!(
                    self.previous,
                    Some(RuntimeState::Ready | RuntimeState::Complete)
                ))
        {
            self.latched = false;
            self.progress = None;
            self.last_rx = None;
        }
        let rx = status
            .console_records
            .iter()
            .rev()
            .find(|line| line.starts_with('[') && line.split_whitespace().nth(2) == Some("RX"))
            .map(|line| bounded(line, 768));
        if matches!(status.state, RuntimeState::Starting | RuntimeState::Running)
            && !matches!(
                self.previous,
                Some(RuntimeState::Starting | RuntimeState::Running | RuntimeState::Holding)
            )
            && status.fault_recovery.is_none()
        {
            self.latched = false;
            self.progress = None;
            self.last_rx = None;
            self.ignored_rx = (status.state == RuntimeState::Starting)
                .then(|| rx.clone())
                .flatten();
        }
        if status.progress.total_lines > 0 {
            self.progress = Some(status.progress.clone());
        }
        if status.state != RuntimeState::Starting && rx != self.ignored_rx {
            if let Some(rx) = rx {
                self.last_rx = Some(rx);
            }
        }
        let fault = matches!(
            status.state,
            RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Alarm
        ) || status.fault_recovery.is_some()
            || (status.state == RuntimeState::Disconnected && !orderly_disconnect);
        if let Some(incident) = self.last.as_mut().filter(|_| self.latched) {
            if continuing_watchdog {
                if incident.interruption.is_none() {
                    incident.interruption = status.interruption.clone();
                }
                incident.protocol_evidence = Some(bounded(&status.message, 2048));
                incident.watchdog_port_released = watchdog_port_released;
            }
            if let (Some(current), Some(next)) = (&mut incident.interruption, &status.interruption)
            {
                if current.id == next.id
                    && (current.stop == crate::machine::StopAttempt::Pending
                        || watchdog_port_released.is_some())
                {
                    current.update_stop(next);
                    incident.protocol_evidence = Some(bounded(&status.message, 2048));
                    incident.watchdog_port_released = watchdog_port_released;
                }
            }
        }
        if fault && !self.latched {
            self.latched = true;
            let job_context = matches!(
                self.previous,
                Some(
                    RuntimeState::Starting
                        | RuntimeState::Running
                        | RuntimeState::Holding
                        | RuntimeState::Stopping
                )
            ) || status.fault_recovery.is_some()
                || status.interruption.is_some();
            self.last = Some(Incident {
                timestamp: {
                    let secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs()
                        % 86_400;
                    format!(
                        "{:02}:{:02}:{:02} UTC",
                        secs / 3600,
                        secs / 60 % 60,
                        secs % 60
                    )
                },
                device: self.device.clone(),
                port: self.port.clone(),
                phase: self.previous,
                cause: bounded(
                    status
                        .interruption
                        .as_ref()
                        .map(|e| e.cause.as_str())
                        .unwrap_or(&status.message),
                    2048,
                ),
                code: match &status.interruption {
                    Some(evidence) => evidence.code,
                    None => status.controller_code,
                },
                communication_issue: match &status.interruption {
                    Some(evidence) => evidence.communication_issue,
                    None => status.communication_issue,
                },
                interruption: status.interruption.clone(),
                protocol_evidence: (status.interruption.is_some()
                    || watchdog_port_released.is_some())
                .then(|| bounded(&status.message, 2048)),
                watchdog_port_released,
                firmware: super::controller_presentation::observed_firmware(status),
                progress: if job_context {
                    self.progress
                        .clone()
                        .unwrap_or_else(|| status.progress.clone())
                } else {
                    Progress {
                        total_lines: 0,
                        fully_written_lines: 0,
                        acknowledged_lines: 0,
                        reserved_rx_bytes: 0,
                    }
                },
                // Never infer RX from TX or a summary.
                last_rx: job_context.then(|| self.last_rx.clone()).flatten(),
                requested,
            });
        }
        if matches!(status.state, RuntimeState::Ready | RuntimeState::Complete)
            && status.fault_recovery.is_none()
        {
            self.progress = None;
            self.last_rx = None;
        }
        self.previous = Some(status.state);
    }
}
impl Incident {
    pub(super) fn report(&self, ctx: &egui::Context) -> String {
        let text = |key| localization::text(ctx, key);
        let unavailable = text("machine.incident.unavailable");
        let phase = self
            .phase
            .map(|p| {
                localization::text(
                    ctx,
                    match p {
                        RuntimeState::Connecting => "machine.incident.connecting",
                        RuntimeState::Observing => "machine.incident.observing",
                        RuntimeState::Running | RuntimeState::Starting => {
                            "machine.incident.running"
                        }
                        RuntimeState::Holding => "machine.incident.holding",
                        RuntimeState::Stopping => "machine.incident.stopping",
                        _ => "machine.incident.idle",
                    },
                )
            })
            .unwrap_or_else(|| unavailable.clone());
        let written = if self.progress.total_lines > 0 {
            format!(
                "{} / {}",
                self.progress.fully_written_lines, self.progress.total_lines
            )
        } else {
            unavailable.clone()
        };
        let acknowledged = if self.progress.total_lines > 0 {
            format!(
                "{} / {}",
                self.progress.acknowledged_lines, self.progress.total_lines
            )
        } else {
            unavailable.clone()
        };
        let requested = text(if self.requested {
            "machine.incident.requested_yes"
        } else {
            "machine.incident.requested_no"
        });
        let watchdog_help = self
            .watchdog_port_released
            .map(|released| text(super::super::machine_status::stall_keys(released).1));
        let primary_watchdog = self.communication_issue == Some(CommunicationIssue::DriverStalled);
        let protocol = self.protocol_evidence.as_deref().unwrap_or_default();
        let primary = if primary_watchdog {
            self.protocol_evidence.as_deref().unwrap_or(&self.cause)
        } else {
            &self.cause
        };
        let mut cause = self
            .interruption
            .as_ref()
            .map(|e| {
                format!(
                    "{}\n{}\n{}",
                    primary,
                    super::super::machine_interruption::description(ctx, e, self.firmware),
                    if primary_watchdog { "" } else { protocol }
                )
            })
            .or_else(|| {
                super::super::controller_errors::explain(ctx, self.firmware, self.code)
                    .map(|e| format!("{}\n{}\n{}", self.cause, e.summary, e.guidance))
                    .or_else(|| {
                        self.communication_issue.map(|issue| {
                            let (summary, help) = super::super::machine_status::issue_keys(issue);
                            if watchdog_help.is_some() {
                                format!("{primary}\n{}", text(summary))
                            } else {
                                format!("{primary}\n{}\n{}", text(summary), text(help))
                            }
                        })
                    })
            })
            .unwrap_or_else(|| self.cause.clone());
        if let Some(help) = watchdog_help {
            cause.push('\n');
            cause.push_str(&help);
        }
        format!(
            "{}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}\n{}: {}",
            text("machine.incident.title"),
            text("machine.incident.time"),
            self.timestamp,
            text("machine.incident.device"),
            self.device,
            text("machine.incident.port"),
            self.port,
            text("machine.incident.phase"),
            phase,
            text("machine.incident.cause"),
            cause,
            text("machine.incident.written"),
            written,
            text("machine.incident.acknowledged"),
            acknowledged,
            text("machine.incident.not_execution"),
            text("machine.incident.rx"),
            self.last_rx.as_deref().unwrap_or(&unavailable)
        ) + "\n"
            + &requested
    }
}
impl MachineUi {
    pub(super) fn begin_incident_session(&mut self) {
        self.runtime_diagnostic_recorded = false;
        let profile = self.active().cloned();
        self.incidents.begin(profile.as_ref());
    }
    pub(super) fn observe_incident(&mut self) {
        if let Some(runtime) = &self.runtime {
            self.incidents.observe_runtime(runtime);
        }
    }
    pub(in crate::app) fn incident_report(&self, ctx: &egui::Context) -> Option<String> {
        self.incidents
            .last
            .as_ref()
            .map(|incident| incident.report(ctx))
    }
    pub(super) fn incident_ui(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(incident) = &self.incidents.last {
            ui.collapsing(localization::text(ctx, "machine.incident.title"), |ui| {
                let report = incident.report(ctx);
                ui.add(egui::Label::new(&report).selectable(true).wrap());
                if ui
                    .button(localization::text(ctx, "machine.incident.copy"))
                    .clicked()
                {
                    ctx.copy_text(report);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interruption557_pending_report_updates_stop_only_and_rearms_without_observing_running() {
        use crate::machine::{Interruption, StopAttempt};
        let mut tracker = Incidents::default();
        tracker.begin(None);
        tracker.observe(&status(RuntimeState::Ready), false, false, None);
        let mut fault = status(RuntimeState::Uncertain);
        fault.message = "Connection lost; reset secondary".into();
        fault.progress.total_lines = 20;
        fault.progress.fully_written_lines = 3;
        fault.progress.acknowledged_lines = 2;
        let primary = "Controller port read failed: original à";
        fault.interruption = Some(Interruption::new(primary));
        tracker.observe(&fault, false, false, None);
        let first = tracker.last.as_ref().unwrap();
        assert_eq!(first.cause, primary);
        assert_eq!(first.progress.fully_written_lines, 3);
        let id = first.interruption.as_ref().unwrap().id;
        fault.interruption.as_mut().unwrap().stop = StopAttempt::Unconfirmed;
        fault.message = "Secondary reset failed".into();
        fault.progress.fully_written_lines = 9;
        tracker.observe(&fault, false, false, None);
        let first = tracker.last.as_ref().unwrap();
        assert_eq!(first.cause, primary);
        assert_eq!(first.progress.fully_written_lines, 3);
        assert_eq!(
            first.interruption.as_ref().unwrap().stop,
            StopAttempt::Unconfirmed
        );
        fault.communication_issue = Some(CommunicationIssue::DriverStalled);
        fault.message = "Secondary reset failed; communication worker exited".into();
        tracker.observe(
            &fault,
            false,
            false,
            Some(CommunicationNotice::Stalled {
                port_released: true,
            }),
        );
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            let report = tracker.last.as_ref().unwrap().report(&ctx);
            assert!(
                report.contains(primary)
                    && report.contains("Secondary reset failed; communication worker exited")
            );
            assert!(!report.contains(&localization::text(&ctx, "machine.interruption.pending")));
            assert!(!report.contains("[missing:"));
        }
        // A second identical job/cause may coalesce all intermediate statuses.
        fault.interruption = Some(Interruption::new(primary));
        tracker.observe(&fault, false, false, None);
        assert_ne!(
            tracker
                .last
                .as_ref()
                .unwrap()
                .interruption
                .as_ref()
                .unwrap()
                .id,
            id
        );
        assert_eq!(
            tracker.last.as_ref().unwrap().progress.fully_written_lines,
            9
        );
        let kept = tracker.last.as_ref().unwrap().cause.clone();
        tracker.begin(None);
        tracker.observe(&status(RuntimeState::Ready), false, false, None);
        assert_eq!(tracker.last.as_ref().unwrap().cause, kept);
    }
    #[test]
    fn primary_watchdog_report_tracks_release_and_keeps_the_original_phase() {
        let ctx = egui::Context::default();
        localization::set_locale(&ctx, localization::UiLocale::English);
        for phase in [RuntimeState::Ready, RuntimeState::Running] {
            let mut tracker = Incidents::default();
            tracker.begin(None);
            tracker.observe(&status(phase), false, false, None);
            let mut fault = status(RuntimeState::Uncertain);
            fault.message = "communication worker still owns the port".into();
            fault.communication_issue = Some(CommunicationIssue::DriverStalled);
            tracker.observe(
                &fault,
                false,
                false,
                Some(CommunicationNotice::Stalled {
                    port_released: false,
                }),
            );
            let report = tracker.last.as_ref().unwrap().report(&ctx);
            assert!(report.contains("communication worker still owns the port"));
            assert!(report.contains(&localization::text(
                &ctx,
                "machine.communication_stalled_wait"
            )));
            if phase == RuntimeState::Running {
                let mut interruption = crate::machine::Interruption::new(&crate::machine::Cause {
                    text: fault.message.clone(),
                    code: None,
                    communication_issue: fault.communication_issue,
                });
                interruption.stop = crate::machine::StopAttempt::Unconfirmed;
                fault.interruption = Some(interruption);
            }
            fault.message =
                "late call outcome: read returned NoData; communication worker exited".into();
            tracker.observe(
                &fault,
                false,
                false,
                Some(CommunicationNotice::Stalled {
                    port_released: true,
                }),
            );
            let incident = tracker.last.as_ref().unwrap();
            assert_eq!(incident.phase, Some(phase));
            let report = incident.report(&ctx);
            assert!(report
                .contains("late call outcome: read returned NoData; communication worker exited"));
            assert!(report.contains(&localization::text(
                &ctx,
                "machine.communication_stalled_released"
            )));
            assert!(!report.contains("communication worker still owns the port"));
        }
    }
    #[test]
    fn ports556_incident_keeps_first_raw_cause_and_localizes_after_reconnection() {
        let mut tracker = Incidents::default();
        tracker.begin(None);
        tracker.observe(&status(RuntimeState::Connecting), false, false, None);
        let raw = "Controller port open failed: [serial-open:permission-denied] Cannot open test: original driver à";
        let mut failed = status(RuntimeState::Error);
        failed.message = raw.into();
        failed.communication_issue =
            Some(CommunicationIssue::Port(crate::machine::PortError::Denied));
        tracker.observe(&failed, false, false, None);
        tracker.observe(&status(RuntimeState::Disconnected), false, false, None);
        tracker.begin(None);
        tracker.observe(&status(RuntimeState::Ready), false, false, None);
        let ctx = egui::Context::default();
        for (locale, expected) in [
            (localization::UiLocale::English, "Port access denied"),
            (localization::UiLocale::Italian, "Accesso alla porta negato"),
        ] {
            localization::set_locale(&ctx, locale);
            let report = tracker.last.as_ref().unwrap().report(&ctx);
            assert!(report.contains(raw) && report.contains(expected));
            assert_eq!(tracker.last.as_ref().unwrap().cause, raw);
            assert!(!report.contains("[missing:"));
        }
    }
    fn status(state: RuntimeState) -> RuntimeStatus {
        RuntimeStatus {
            state,
            message: "Synthetic original cause".into(),
            progress: Progress {
                total_lines: 0,
                fully_written_lines: 0,
                acknowledged_lines: 0,
                reserved_rx_bytes: 0,
            },
            interruption: None,
            fault_recovery: None,
            activity: None,
            controller_code: None,
            communication_issue: None,
            plan_id: None,
            work_position_mm: None,
            coordinates: None,
            origin_request: None,
            jog_request: None,
            position_observed_ms: None,
            console_records: vec![],
            observation: None,
            readiness_blockers: vec![],
            home_admission: None,
        }
    }
    #[test]
    fn incident552_survives_teardown_new_connection_and_localizes_at_copy() {
        let mut tracker = Incidents::default();
        tracker.begin(None);
        let mut running = status(RuntimeState::Running);
        running.progress.total_lines = 400;
        running.progress.fully_written_lines = 32;
        running.progress.acknowledged_lines = 30;
        running.console_records = vec![
            "[12 ms RX Running 30/400 ACK] ok".into(),
            "[13 ms TX Running 30/400 ACK] G1 X99 ( ms RX sentinel_secret)".into(),
        ];
        tracker.observe(&running, false, false, None);
        tracker.observe(&status(RuntimeState::Uncertain), true, false, None);
        let incident = tracker.last.as_ref().unwrap();
        assert_eq!(incident.phase, Some(RuntimeState::Running));
        assert_eq!(incident.progress.acknowledged_lines, 30);
        assert!(incident.requested);
        let timestamp = incident.timestamp.clone();
        tracker.observe(&status(RuntimeState::Disconnected), true, true, None);
        tracker.begin(None);
        tracker.observe(&status(RuntimeState::Ready), false, false, None);
        assert_eq!(tracker.last.as_ref().unwrap().timestamp, timestamp);
        let ctx = egui::Context::default();
        for (locale, expected) in [
            (localization::UiLocale::Italian, "Ultima interruzione"),
            (localization::UiLocale::English, "Last interruption"),
        ] {
            localization::set_locale(&ctx, locale);
            let report = tracker.last.as_ref().unwrap().report(&ctx);
            assert!(report.contains(expected));
            assert!(report.contains("30 / 400"));
            assert!(!report.contains("sentinel_secret"));
            assert!(!report.contains("TX"));
        }
        let mut next = status(RuntimeState::Error);
        next.message = "New cause".into();
        tracker.observe(&next, false, false, None);
        assert_eq!(tracker.last.as_ref().unwrap().cause, "New cause");
    }
    #[test]
    fn incident552_detects_recovered_fault_and_rearms_for_next_job() {
        let mut tracker = Incidents::default();
        tracker.begin(None);
        tracker.observe(&status(RuntimeState::Ready), false, false, None);
        tracker.observe(&status(RuntimeState::Disconnected), true, true, None);
        assert!(tracker.last.is_none());
        let mut recovered = status(RuntimeState::Ready);
        recovered.fault_recovery = Some(crate::machine::FaultRecovery::Verified);
        tracker.observe(&recovered, false, false, None);
        assert!(tracker.last.is_some());
        tracker.observe(&status(RuntimeState::Running), false, false, None);
        let mut next = status(RuntimeState::Alarm);
        next.message = "second failure".into();
        tracker.observe(&next, false, false, None);
        assert_eq!(tracker.last.as_ref().unwrap().cause, "second failure");
        next.message = "teardown".into();
        tracker.observe(&next, false, false, None);
        assert_eq!(tracker.last.as_ref().unwrap().cause, "second failure");
    }
    #[test]
    fn incident552_bounds_fault_text_and_never_substitutes_missing_rx() {
        let mut tracker = Incidents::default();
        let mut fault = status(RuntimeState::Error);
        fault.message = "é\n".repeat(10_000);
        fault.console_records = vec!["[12 ms TX Running 0/1 ACK] G1 X1".into()];
        tracker.observe(&fault, false, false, None);
        let report = tracker.last.as_ref().unwrap();
        assert_eq!(report.cause.chars().count(), 2048);
        assert!(report.last_rx.is_none());
    }
    #[test]
    fn incident552_completed_job_and_starting_records_are_not_current_job_evidence() {
        let mut tracker = Incidents::default();
        tracker.begin(None);
        let mut done = status(RuntimeState::Complete);
        done.progress.total_lines = 320;
        done.progress.acknowledged_lines = 320;
        done.console_records = vec!["[10 ms RX Running 320/320 ACK] old response".into()];
        tracker.observe(&done, false, false, None);
        let mut fault = done.clone();
        fault.state = RuntimeState::Error;
        tracker.observe(&fault, false, false, None);
        assert_eq!(tracker.last.as_ref().unwrap().progress.total_lines, 0);
        assert!(tracker.last.as_ref().unwrap().last_rx.is_none());
        tracker.begin(None);
        let mut starting = done.clone();
        starting.state = RuntimeState::Starting;
        starting.progress.total_lines = 0;
        tracker.observe(&starting, false, false, None);
        fault.progress.total_lines = 0;
        tracker.observe(&fault, false, false, None);
        assert!(tracker.last.as_ref().unwrap().last_rx.is_none());
    }
    #[test]
    fn codes554_incident_keeps_original_firmware_across_reconnection_and_locale_change() {
        let profile: MachineProfile = serde_json::from_str(r#"{"id":"codes554","name":"Virtual","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"ManualPositioning"}"#).unwrap();
        let mut runtime = RuntimeHandle::connect_virtual(profile).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while runtime.poll().state != RuntimeState::Ready {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let mut fault = runtime.status().clone();
        fault.state = RuntimeState::Observing;
        fault.fault_recovery = Some(crate::machine::FaultRecovery::Checking);
        // A real status takes message and code from the same controller record.
        fault.message = "ALARM:10".into();
        fault.controller_code = crate::machine::ControllerCode::from_record("ALARM:10");
        fault.observation.as_mut().unwrap().build.fluidnc_laser = true;
        let mut tracker = Incidents::default();
        tracker.begin(None);
        tracker.observe(&fault, false, false, None);
        let ctx = egui::Context::default();
        tracker.begin(None);
        let mut next = runtime.status().clone();
        next.observation.as_mut().unwrap().build.grblhal_xyz = true;
        tracker.observe(&next, false, false, None);
        for (locale, expected) in [
            (
                localization::UiLocale::English,
                "Spindle or laser output control failed",
            ),
            (
                localization::UiLocale::Italian,
                "Controllo dell’uscita mandrino o laser non riuscito",
            ),
        ] {
            localization::set_locale(&ctx, locale);
            let report = tracker.last.as_ref().unwrap().report(&ctx);
            assert!(report.contains("ALARM:10") && report.contains(expected));
            assert!(!report.contains("Emergency stop") && !report.contains("Arresto di emergenza"));
        }
    }
}
