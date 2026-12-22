//! A single initial attempt, independent of the detailed opt-in diagnostic log.
use super::*;
use crate::{
    diagnostics::{connection::Draft, report::ExportJob},
    machine::{
        CommunicationIssue, ConnectionCapture, ObservationKind, ReadinessBlocker, RuntimeStatus,
        ToocaaFault,
    },
};
use std::collections::VecDeque;

const ISSUES: &str = "https://github.com/FerX/sparkline-studio/issues/new?template=bug_report.yml";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prompt {
    Once,
    Repeated,
    Manual,
}

struct Problem {
    code: &'static str,
    phase: Option<ObservationKind>,
    prompt: Prompt,
    label: String,
}

impl Problem {
    fn communication(ctx: &egui::Context, issue: CommunicationIssue) -> Self {
        use CommunicationIssue::*;
        let (code, phase, prompt) = match issue {
            ObservationTimeout(query) => ("timeout", Some(query), Prompt::Repeated),
            ResponseTimeout | AcknowledgementTimeout => ("timeout", None, Prompt::Repeated),
            UnrecognizedResponse => ("unrecognized", None, Prompt::Once),
            ControllerRestarted => ("restart", None, Prompt::Once),
            WorkerEnded => ("worker_ended", None, Prompt::Once),
            DriverStalled => ("driver_stalled", None, Prompt::Manual),
            LinkLost => ("link_lost", None, Prompt::Manual),
            PortOwned => ("port_owned", None, Prompt::Manual),
            Port(error) => {
                use crate::machine::PortError::*;
                let code = match error {
                    Missing => "port_missing",
                    Denied => "port_denied",
                    Open => "port_open",
                    Read => "port_read",
                    Write => "port_write",
                };
                (code, None, Prompt::Manual)
            }
        };
        Self {
            code,
            phase,
            prompt,
            label: localization::text(ctx, super::super::machine_status::issue_keys(issue).0),
        }
    }

    fn from_status(ctx: &egui::Context, status: &RuntimeStatus) -> Option<Self> {
        use ReadinessBlocker::*;
        if !matches!(
            status.state,
            RuntimeState::Error
                | RuntimeState::Disconnected
                | RuntimeState::NotReady
                | RuntimeState::Diagnostics
        ) || status.interruption.is_some()
            || status.controller_code.is_some()
            || status.plan_id.is_some()
        {
            return None;
        }
        let Some(reason) = status.readiness_blockers.first() else {
            return status
                .communication_issue
                .map(|issue| Self::communication(ctx, issue));
        };
        let (code, phase, prompt) = match reason {
            Toocaa { fault, query } => match fault {
                ToocaaFault::Invalid => ("ff_unknown", *query, Prompt::Once),
                ToocaaFault::Identity => ("ff_identity", *query, Prompt::Once),
                ToocaaFault::Status => ("ff_status", *query, Prompt::Once),
                ToocaaFault::Exception(_) => ("ff_exception", *query, Prompt::Manual),
                ToocaaFault::CoverOpen => ("cover_open", *query, Prompt::Manual),
                ToocaaFault::ChildLock => ("child_lock", *query, Prompt::Manual),
                ToocaaFault::Alarm(code) => (*code, *query, Prompt::Manual),
            },
            MalformedResponse { query, detail } => {
                let safety = detail.contains("ALARM:") || detail.contains("critical [MSG:]");
                (
                    if detail.starts_with("unexpected build record ") {
                        "unexpected_build_record"
                    } else if detail.starts_with("unexpected settings record ") {
                        "unexpected_settings_record"
                    } else if detail.contains("before the query") {
                        "early_response"
                    } else if detail.starts_with("duplicate ") {
                        "duplicate_record"
                    } else {
                        "malformed"
                    },
                    Some(*query),
                    if safety { Prompt::Manual } else { Prompt::Once },
                )
            }
            UnsupportedBuild { .. } => (
                "unsupported",
                Some(ObservationKind::Build),
                if status.observation.is_some() {
                    Prompt::Manual
                } else {
                    Prompt::Once
                },
            ),
            Incomplete(query) => ("incomplete", Some(*query), Prompt::Once),
            TimedOut { query } => ("timeout", Some(*query), Prompt::Repeated),
            CommunicationFailure { query, issue, .. } => {
                let mut problem = Self::communication(ctx, *issue);
                problem.phase = Some(*query);
                return Some(problem);
            }
            NonFiniteOffset { .. } | UnverifiedWorkOffset { .. } => {
                ("offset", Some(ObservationKind::Offsets), Prompt::Manual)
            }
            StaleConnection => ("link_lost", None, Prompt::Manual),
            _ => return None,
        };
        Some(Self {
            code,
            phase,
            prompt,
            label: controller_presentation::reason(ctx, reason),
        })
    }
}

struct Failure {
    profile: MachineProfile,
    label: String,
    draft: Draft,
    result: Option<Result<Option<PathBuf>, String>>,
}

#[derive(Default)]
pub(super) struct Reports {
    capture: Option<ConnectionCapture>,
    guided: bool,
    last: Option<Failure>,
    seen: VecDeque<(String, &'static str, Option<ObservationKind>)>,
    timeout: Option<(String, Option<ObservationKind>)>,
    suggest: bool,
    muted: bool,
    pub(super) open: bool,
    job: Option<ExportJob>,
}

impl Reports {
    pub(super) fn begin(&mut self, guided: bool) -> ConnectionCapture {
        self.last = None;
        self.suggest = false;
        self.open = false;
        self.job = None;
        let capture = ConnectionCapture::new();
        self.guided = guided;
        self.capture = Some(capture.clone());
        capture
    }
    pub(super) fn available(&self, profile: Option<&MachineProfile>) -> bool {
        self.last
            .as_ref()
            .is_some_and(|last| Some(&last.profile) == profile)
    }
    fn finish(
        &mut self,
        profile: &MachineProfile,
        problem: Option<Problem>,
        detected: Option<ControllerDialect>,
    ) {
        let Some(capture) = self.capture.take() else {
            return;
        };
        let Some(problem) = problem else {
            self.timeout = None;
            return;
        };
        let key = (profile.id.clone(), problem.code, problem.phase);
        let timeout = (profile.id.clone(), problem.phase);
        let repeat = self.timeout.as_ref() == Some(&timeout);
        self.timeout = (problem.prompt == Prompt::Repeated).then_some(timeout);
        self.suggest = !self.guided
            && !self.muted
            && !self.seen.contains(&key)
            && (problem.prompt == Prompt::Once || (problem.prompt == Prompt::Repeated && repeat));
        if self.suggest {
            if self.seen.len() == 32 {
                self.seen.pop_front();
            }
            self.seen.push_back(key);
        }
        let command = problem.phase.map(|kind| kind.command().trim_end());
        let label = match command {
            Some(cmd) if !problem.label.contains(cmd) => format!("{cmd} · {}", problem.label),
            _ => problem.label,
        };
        let mut draft = Draft::new(profile, capture.snapshot(), problem.code, command, detected);
        if command.is_some() {
            draft.attach(capture.technical());
        }
        self.last = Some(Failure {
            profile: profile.clone(),
            label,
            draft,
            result: None,
        });
    }
    pub(super) fn failed_open(
        &mut self,
        ctx: &egui::Context,
        profile: &MachineProfile,
        issue: Option<CommunicationIssue>,
    ) {
        self.finish(profile, issue.map(|i| Problem::communication(ctx, i)), None);
    }
}

impl MachineUi {
    pub(super) fn reveal_connection_failure(&mut self) {
        if self.sidebar_tab == MachineTab::Processing
            && !self.reports.guided
            && self.reports.available(self.active())
        {
            self.sidebar_tab = MachineTab::Connection;
        }
    }
}

impl Studio {
    pub(super) fn poll_connection_report(&mut self, ctx: &egui::Context) {
        let machine = &mut self.machine_ui;
        if machine.reports.capture.is_some() {
            if let Some(runtime) = &machine.runtime {
                let status = runtime.status();
                if runtime.disconnect_requested() || runtime.disconnected_by_request() {
                    machine.reports.capture = None;
                    machine.reports.timeout = None;
                } else if !matches!(
                    status.state,
                    RuntimeState::Connecting | RuntimeState::Observing
                ) {
                    machine.reports.finish(
                        runtime.profile(),
                        Problem::from_status(ctx, status),
                        status
                            .observation
                            .as_ref()
                            .and_then(|obs| obs.detected_firmware()),
                    );
                    machine.reveal_connection_failure();
                }
            } else {
                machine.reports.capture = None;
                machine.reports.timeout = None;
            }
        }
        if self.machine_ui.reports.suggest && !self.menu_modal_open() && !self.machine_busy() {
            self.machine_ui.reports.suggest = false;
            if self.machine_ui.reports.available(self.machine_ui.active()) {
                self.open_connection_report();
                ctx.request_repaint();
            }
        }
    }

    pub(super) fn open_connection_report(&mut self) {
        if self.machine_ui.reports.available(self.machine_ui.active()) && !self.machine_busy() {
            self.finish_numeric_edit();
            self.machine_ui.reports.open = true;
            self.machine_ui.reports.suggest = false;
        }
    }
}

impl Studio {
    pub(in crate::app) fn connection_report_modal(&mut self, ctx: &egui::Context) {
        self.draw_connection_report(ctx, ExportJob::connection);
    }
    fn draw_connection_report(
        &mut self,
        ctx: &egui::Context,
        save: impl FnOnce(String, egui::Context) -> Result<ExportJob, String>,
    ) {
        use super::super::{editor_footer::EditorFooter, form_controls};
        if !self.machine_ui.reports.open {
            return;
        }
        let can_retry = !self.machine_ui.connected()
            && !self.machine_busy()
            && self.machine_ui.start_job.is_none()
            && self.machine_ui.load_error.is_none()
            && self.machine_ui.reports.available(self.machine_ui.active());
        let reports = &mut self.machine_ui.reports;
        let Some(last) = reports.last.as_mut() else {
            reports.open = false;
            return;
        };
        if let Some(result) = reports.job.as_ref().and_then(ExportJob::poll) {
            reports.job = None;
            last.result = Some(result);
        }
        let busy = reports.job.is_some();
        let text = |key| localization::text(ctx, key);
        let title = text("connection_report.title");
        let mut retry = false;
        let modal =
            form_controls::named_dialog(ctx, egui::Id::new("connection-report"), &title, |ui| {
                ui.set_width((ctx.screen_rect().width() - 56.).clamp(270., 560.));
                ui.heading(&title);
                ui.add_space(6.);
                egui::ScrollArea::vertical()
                    .id_salt("connection-report-body")
                    .max_height((ctx.screen_rect().height() - 162.).clamp(110., 550.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&last.label);
                            retry = ui
                                .add_enabled(
                                    can_retry && !busy,
                                    egui::Button::new(text("connection_report.retry")),
                                )
                                .clicked();
                        });
                        ui.separator();
                        ui.label(text("connection_report.help"));
                        ui.add_space(4.);
                        ui.add_enabled_ui(!busy, |ui| {
                            let draft = &mut last.draft;
                            let mut changed = false;
                            ui.columns(2, |cols| {
                                for (col, (key, value)) in cols.iter_mut().zip([
                                    ("connection_report.brand", &mut draft.brand),
                                    ("connection_report.model", &mut draft.model),
                                ]) {
                                    let caption = col.label(text(key));
                                    changed |= col
                                        .add(
                                            egui::TextEdit::singleline(value)
                                                .char_limit(64)
                                                .desired_width(f32::INFINITY),
                                        )
                                        .labelled_by(caption.id)
                                        .changed();
                                }
                            });
                            let caption = ui.label(text("connection_report.notes"));
                            changed |= ui
                                .add(
                                    egui::TextEdit::multiline(&mut draft.notes)
                                        .char_limit(600)
                                        .desired_rows(2)
                                        .desired_width(f32::INFINITY),
                                )
                                .labelled_by(caption.id)
                                .changed();
                            if changed {
                                last.result = None;
                            }
                        });
                        ui.add_space(4.);
                        ui.label(text("connection_report.summary"));
                        ui.collapsing(text("connection_report.details"), |ui| {
                            egui::ScrollArea::both()
                                .id_salt("connection-data")
                                .max_height(160.)
                                .show(ui, |ui| {
                                    ui.monospace(last.draft.json());
                                });
                        });
                        ui.separator();
                        ui.label(text("connection_report.privacy"));
                        if let Some(result) = &last.result {
                            match result {
                                Ok(Some(path)) => {
                                    ui.strong(text("connection_report.saved"));
                                    ui.add(egui::Label::new(path.to_string_lossy()).wrap());
                                }
                                Ok(None) => {
                                    ui.label(text("feedback.cancelled"));
                                }
                                Err(error) => {
                                    form_controls::error_details(ui, "feedback.failed", error)
                                }
                            }
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.hyperlink_to(text("connection_report.github"), ISSUES);
                            ui.separator();
                            ui.checkbox(&mut reports.muted, text("connection_report.mute"));
                        });
                    });
                ui.separator();
                if busy {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text("feedback.working"));
                    });
                }
                EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text(
                        ui,
                        !busy,
                        &text("close"),
                        &text("connection_report.save"),
                    )
                })
            });
        if modal.should_close() || modal.inner.cancel || retry {
            reports.open = false;
            if let Some(job) = reports.job.take() {
                job.cancel();
            }
            if retry && can_retry {
                self.toggle_machine_connection(ctx);
            }
        } else if modal.inner.apply && !busy {
            last.result = None;
            match save(last.draft.json(), ctx.clone()) {
                Ok(job) => reports.job = Some(job),
                Err(e) => last.result = Some(Err(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests;
