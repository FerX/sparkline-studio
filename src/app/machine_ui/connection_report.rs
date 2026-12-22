//! A single initial attempt, independent of the detailed opt-in diagnostic log.
mod guide;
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
    fn partial(ctx: &egui::Context) -> Self {
        Self {
            code: "partial",
            phase: Some(ObservationKind::Build),
            prompt: Prompt::Once,
            label: localization::text(ctx, "connection_report.recognized"),
        }
    }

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
                    if detail == "Missing GRBL buffer capacities" {
                        "missing_capacity"
                    } else if detail.starts_with("unexpected build record ") {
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

fn mute_path(path: &std::path::Path, profile: &str, firmware: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(format!("{profile:?}:{firmware:?}").as_bytes());
    path.with_extension(format!("compat-{hash:x}.muted"))
}
struct Failure {
    probe_available: Option<ConnectionCapture>,
    guide: guide::Guide,
    partial: bool,
    profile: MachineProfile,
    label: String,
    draft: Draft,
    result: Option<Result<Option<PathBuf>, String>>,
}

#[derive(Default)]
pub(super) struct Reports {
    capture: Option<ConnectionCapture>,
    firmware: String,
    dismissed: bool,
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
        self.dismissed = false;
        self.last = None;
        self.suggest = false;
        self.open = false;
        self.job = None;
        let capture = ConnectionCapture::new();
        self.guided = guided;
        self.capture = Some(capture.clone());
        capture
    }
    pub(super) fn begin_probe(&mut self) -> Option<ConnectionCapture> {
        let capture = self.last.as_mut()?.probe_available.take()?;
        self.capture = Some(capture.clone());
        self.open = false;
        self.suggest = false;
        Some(capture)
    }
    pub(super) fn partial(&self) -> bool {
        self.last.as_ref().is_some_and(|last| last.partial)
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
        let probe = capture.is_probe();
        let problem = problem.or_else(|| {
            probe.then(|| Problem {
                code: "interrupted",
                phase: Some(ObservationKind::Build),
                prompt: Prompt::Manual,
                label: String::new(),
            })
        });
        let Some(problem) = problem else {
            self.timeout = None;
            return;
        };
        let partial = problem.code == "partial";
        let key = (
            if partial {
                format!("{}:{:?}", profile.id, self.firmware)
            } else {
                profile.id.clone()
            },
            problem.code,
            problem.phase,
        );
        let timeout = (profile.id.clone(), problem.phase);
        let repeat = self.timeout.as_ref() == Some(&timeout);
        self.timeout = (problem.prompt == Prompt::Repeated).then_some(timeout);
        let suppressed =
            self.guided || self.muted || (partial && self.dismissed) || self.seen.contains(&key);
        self.suggest = !suppressed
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
        let mut guide = guide::Guide::default();
        if probe {
            self.suggest = true;
            let complete = capture
                .snapshot()
                .is_some_and(|s| s.outcome == "read_only_complete");
            guide.read = Some(complete);
            draft.annotate(
                "result",
                if complete {
                    "read_only_complete"
                } else {
                    "interrupted"
                },
            );
            if let Some(old) = self.last.take().filter(|l| &l.profile == profile) {
                draft.brand = old.draft.brand;
                draft.model = old.draft.model;
                draft.notes = old.draft.notes;
            }
        }
        self.last = Some(Failure {
            probe_available: if !probe && problem.code == "missing_capacity" {
                capture.read_only_probe()
            } else {
                None
            },
            guide,
            partial,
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
                    let mut problem = Problem::from_status(ctx, status);
                    if status.state == RuntimeState::Ready
                        && status.readiness_blockers.is_empty()
                        && status.interruption.is_none()
                        && status.communication_issue.is_none()
                        && status.controller_code.is_none()
                    {
                        if let Some(build) = status
                            .observation
                            .as_ref()
                            .map(|o| &o.build)
                            .filter(|b| b.vendor_notice.is_some())
                        {
                            machine.reports.firmware =
                                format!("{}:{:?}", build.version, build.vendor_notice);
                            machine.reports.dismissed = mute_path(
                                &self.preferences_path,
                                &runtime.profile().id,
                                &machine.reports.firmware,
                            )
                            .is_file();
                            problem = Some(Problem::partial(ctx));
                        }
                    }
                    machine.reports.finish(
                        runtime.profile(),
                        problem,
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
        let partial = self.machine_ui.reports.partial();
        let can_retry = !partial
            && !self.machine_ui.connected()
            && !self.machine_busy()
            && self.machine_ui.start_job.is_none()
            && self.machine_ui.load_error.is_none()
            && self.machine_ui.reports.available(self.machine_ui.active());
        let jog = if partial
            && self.machine_execution_ready()
            && self.machine_ui.reports.available(self.machine_ui.active())
        {
            self.position_guard().ok().and_then(|g| {
                crate::machine::build_incremental_jog(
                    &g.profile,
                    g.current,
                    g.profile.origin.map_vector([1., 0.]),
                    self.machine_ui.jog_feed_mm_min.min(300.),
                )
                .ok()
            })
        } else {
            None
        };
        let runtime = self
            .machine_ui
            .runtime
            .as_mut()
            .filter(|r| !r.disconnect_requested());
        let reports = &mut self.machine_ui.reports;
        let Some(last) = reports.last.as_mut() else {
            reports.open = false;
            return;
        };
        if let Some(result) = reports.job.as_ref().and_then(ExportJob::poll) {
            reports.job = None;
            last.result = Some(result);
        }
        let busy = reports.job.is_some() || last.guide.busy();
        let mut probe = false;
        let text = |key| localization::text(ctx, key);
        let title = text(
            if last.guide.read.is_some() || last.probe_available.is_some() {
                "guide.title"
            } else if partial {
                "connection_report.partial"
            } else {
                "connection_report.title"
            },
        );
        let mut retry = false;
        let modal =
            form_controls::named_dialog(ctx, egui::Id::new("connection-report"), &title, |ui| {
                ui.set_width((ctx.screen_rect().width() - 56.).clamp(270., 560.));
                ui.heading(&title);
                ui.add_space(6.);
                let top = ui.cursor().min.y;
                if last.probe_available.is_some() {
                    ui.label(text("guide.intro"));
                    probe = ui
                        .add_enabled(can_retry && !busy, egui::Button::new(text("guide.probe")))
                        .clicked();
                }
                if reports.job.is_none() {
                    last.guide
                        .header(ui, &mut last.draft, runtime, jog, partial);
                }
                let busy = busy || last.guide.busy();
                egui::ScrollArea::vertical()
                    .id_salt("connection-report-body")
                    .max_height(
                        (ctx.screen_rect().height() - 162. - (ui.cursor().min.y - top))
                            .clamp(110., 550.),
                    )
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            if partial {
                                ui.colored_label(ui.visuals().warn_fg_color, &last.label);
                            } else {
                                ui.strong(&last.label);
                                retry = ui
                                    .add_enabled(
                                        can_retry && !busy,
                                        egui::Button::new(text("connection_report.retry")),
                                    )
                                    .clicked();
                            }
                        });
                        ui.separator();
                        ui.label(text(
                            if last.guide.read.is_some()
                                || last.probe_available.is_some()
                                || partial
                            {
                                "guide.help"
                            } else {
                                "connection_report.help"
                            },
                        ));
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
                                last.guide.reset_preview();
                            }
                        });
                        ui.add_space(4.);
                        if reports.job.is_none() {
                            last.guide.send_panel(ui, &last.draft);
                        }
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
                            if partial {
                                let mut value = reports.dismissed;
                                if ui
                                    .checkbox(&mut value, text("connection_report.mute_partial"))
                                    .changed()
                                {
                                    let path = mute_path(
                                        &self.preferences_path,
                                        &last.profile.id,
                                        &reports.firmware,
                                    );
                                    let result = if value {
                                        std::fs::File::create_new(path).map(drop)
                                    } else {
                                        std::fs::remove_file(path)
                                    };
                                    match result {
                                        Ok(()) => reports.dismissed = value,
                                        Err(e) => last.result = Some(Err(e.to_string())),
                                    }
                                }
                            } else {
                                ui.checkbox(&mut reports.muted, text("connection_report.mute"));
                            }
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
                        &text(if partial && !last.guide.unconfirmed() {
                            "connection_report.continue"
                        } else {
                            "close"
                        }),
                        &text("connection_report.save"),
                    )
                })
            });
        if last.guide.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        if probe && can_retry {
            self.machine_ui.retire_ended_connection();
            if self.machine_ui.runtime.is_none()
                && self.machine_ui.reports.available(self.machine_ui.active())
            {
                self.connect_selected(ctx, true);
            }
            return;
        }
        if modal.should_close() || modal.inner.cancel || retry {
            last.guide.reset_preview();
            last.guide.disarm();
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
