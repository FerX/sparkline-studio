//! The update dialog owns user choices. Workers receive only release data and cancellation.
use super::{
    localization::{text, text_with},
    Studio,
};
use crate::updates::{AfterClose, Error, Offer, Progress, Ready, Store};
use eframe::egui;
use std::sync::{atomic::Ordering, mpsc, Arc};
use std::time::{Duration, Instant};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

enum Task {
    Initialize,
    Check,
    Save(bool),
    Download(Offer, std::path::PathBuf),
    Rollback,
}
enum Outcome {
    Initialized(bool, bool),
    Found(crate::updates::Discovery),
    Saved(bool),
    Staged(Ready),
    Reverted,
}

struct Job {
    progress: Arc<Progress>,
    rx: mpsc::Receiver<Result<Outcome, Error>>,
    cancelable: bool,
    status: &'static str,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct Updates {
    pub(super) open: bool,
    store: Option<Store>,
    job: Option<Job>,
    auto: bool,
    scheduled: bool,
    pub(super) microsoft_store: bool,
    due: Option<Instant>,
    initialized: bool,
    in_cache: bool,
    reverted: bool,
    current: bool,
    offer: Option<Offer>,
    notes: Option<crate::updates::ReleaseNotes>,
    ready: Option<Ready>,
    pub(super) notice: bool,
    error: Option<Error>,
    pub(super) restart_requested: bool,
    after: AfterClose,
}

impl Updates {
    fn launch(&mut self, task: Task, ctx: &egui::Context) {
        if self.job.is_some() {
            return;
        }
        let Some(store) = self.store.clone() else {
            return;
        };
        let cancelable = matches!(task, Task::Check | Task::Download(..));
        let status = match &task {
            Task::Initialize | Task::Save(_) | Task::Rollback => "updates.saving",
            Task::Check => "updates.checking",
            Task::Download(..) => "updates.downloading",
        };
        if !matches!(task, Task::Initialize) {
            self.error = None;
        }
        if matches!(task, Task::Check) {
            self.offer = None;
            self.notes = None;
            self.notice = false;
            self.current = false;
            self.due = Some(Instant::now() + DAY);
        }
        let progress = Arc::new(Progress::default());
        let p = progress.clone();
        let wake = ctx.clone();
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("sparkline-update".into())
            .spawn(move || {
                let result = match task {
                    Task::Initialize => store
                        .initialize()
                        .map(|(auto, active)| Outcome::Initialized(auto, active)),
                    Task::Check => store.policy.check(&p).map(Outcome::Found),
                    Task::Save(value) => store.set_automatic(value).map(|_| Outcome::Saved(value)),
                    Task::Download(offer, path) => {
                        use crate::preferences::transfer::history;
                        history::run(
                            &path,
                            super::settings_editor::backup::admit,
                            history::Kind::Update,
                            &p.cancel,
                        )
                        .map_err(|_| Error::Storage)
                        .and_then(|()| store.prepare(&offer, &p).map(Outcome::Staged))
                    }
                    Task::Rollback => store.use_base().map(|_| Outcome::Reverted),
                };
                let _ = tx.send(result);
                wake.request_repaint();
            })
            .is_err()
        {
            self.error = Some(Error::Storage);
            return;
        }
        self.job = Some(Job {
            progress,
            rx,
            cancelable,
            status,
        });
        ctx.request_repaint();
    }

    fn poll(&mut self, ctx: &egui::Context, connected: bool) {
        if let Some(job) = self.job.as_ref() {
            if connected && job.cancelable {
                job.progress.cancel.store(true, Ordering::Release);
            }
            let result = match job.rx.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Disconnected) => Err(Error::Storage),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                    return;
                }
            };
            let cancelled = job.progress.cancel.load(Ordering::Acquire);
            self.job = None;
            if cancelled {
                self.error = Some(Error::Cancelled);
                return;
            }
            match result {
                Ok(Outcome::Initialized(auto, active)) => {
                    self.initialized = true;
                    self.auto = auto;
                    self.in_cache = active;
                    self.due = Some(Instant::now() + Duration::from_secs(5));
                }
                Ok(Outcome::Saved(auto)) => self.auto = auto,
                Ok(Outcome::Found(crate::updates::Discovery {
                    offer: value,
                    notes,
                })) => {
                    self.notes = notes;
                    self.current = value.is_none();
                    self.notice = value.is_some();
                    self.offer = value;
                }
                Ok(Outcome::Staged(ready)) => {
                    self.ready = Some(ready);
                    self.notice = true;
                }
                Ok(Outcome::Reverted) => {
                    self.reverted = true;
                    self.in_cache = false;
                    self.ready = None;
                    self.offer = None;
                    self.notice = false;
                }
                Err(e) => self.error = Some(e),
            }
        }
        if self.can_schedule(connected) {
            if let Some(due) = self.due {
                if Instant::now() >= due {
                    self.launch(Task::Check, ctx)
                } else {
                    ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
                }
            }
        }
    }

    fn can_schedule(&self, connected: bool) -> bool {
        self.initialized
            && self.scheduled
            && self.auto
            && self.ready.is_none()
            && !self.reverted
            && !connected
    }

    fn status(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            let p = &job.progress;
            let total = p.total.load(Ordering::Relaxed);
            if p.verifying.load(Ordering::Relaxed) {
                ui.label(text(ctx, "updates.verifying"));
            } else if total > 0 {
                let got = p.received.load(Ordering::Relaxed);
                ui.add(
                    egui::ProgressBar::new(got as f32 / total as f32)
                        .show_percentage()
                        .text(text_with(
                            ctx,
                            "updates.bytes",
                            &[("got", got.to_string()), ("total", total.to_string())],
                        )),
                );
            } else {
                ui.label(text(ctx, job.status));
            }
            if job.cancelable && ui.button(text(ctx, "cancel")).clicked() {
                p.cancel.store(true, Ordering::Release);
            }
        }
        if let Some(error) = self.error {
            let key = match error {
                Error::Network => "updates.network",
                Error::Invalid => "updates.invalid",
                Error::Storage => "updates.storage",
                Error::Cancelled => "updates.cancelled",
                Error::Untrusted => "updates.untrusted",
                Error::Expired => "updates.expired",
                Error::Incompatible => "updates.incompatible",
                Error::Startup => "updates.startup",
                Error::AccessDenied => "updates.denied",
                Error::FileBusy => "updates.busy",
                Error::Protection => "updates.protection",
            };
            ui.label(text(ctx, key));
        }
    }
}

impl Studio {
    pub(crate) fn initialize_updates(&mut self, after: AfterClose) {
        if crate::updates::microsoft_store() {
            self.updates.microsoft_store = true;
            return;
        }
        self.updates.after = after;
        let failed = std::env::args().find_map(|arg| Error::from_failure_flag(&arg));
        self.updates.scheduled = failed.is_none()
            && !cfg!(debug_assertions)
            && self.automation.is_none()
            && !std::env::args().any(|a| matches!(a.as_str(), "--preferences-file" | "--demo"));
        if let Some(error) = failed {
            self.updates.error = Some(error);
            self.updates.notice = true;
        }
        match Store::new(&self.preferences_path) {
            Ok(store) => self.updates.store = Some(store),
            Err(error) => self.updates.error = Some(error),
        }
    }

    pub(super) fn poll_updates(&mut self, ctx: &egui::Context) {
        if self.updates.store.is_none() {
            return;
        }
        if self.frames < 3 {
            ctx.request_repaint();
            return;
        }
        if self.frames == 3 {
            self.updates.launch(Task::Initialize, ctx);
        }
        let connected = self.daily_machine_connected() || self.machine_busy();
        self.updates.poll(ctx, connected);
    }

    fn update_restart_safe(&self) -> bool {
        !self.dirty()
            && !self.daily_machine_connected()
            && self.document_operations_idle()
            && self.selection_commands_idle(true)
            && !self.continuous_edit_active()
            && !self.transform_handle_drag_active()
            && self.numeric_draft().is_none()
            && !self.preview_playing
            && self.job.is_none()
            && self.export_job.is_none()
            && self.source_export_job.is_none()
            && self.chat.job.is_none()
            && self.chat.file_pending.is_none()
            && self.chat.pending_deletion.is_none()
            && self.chat.attachment_flow.is_none()
            && self.chat.voice.is_none()
            && self.chat.recovery_job.is_none()
            && !self.chat.media.busy()
            && !self.chat.automations.busy()
            && self.material_file_job.is_none()
            && !self.materials_store.busy()
            && self.image_job.is_none()
            && self.smooth_curve_job.is_none()
            && self.code_job.is_none()
            && self.effect_job.is_none()
            && self.modifier_job.is_none()
            && self.link_resolution_job.is_none()
            && self.calibration_integrity_job.is_none()
            && !self.artwork_clipboard.busy()
            && self.recovery_close_error.is_none()
    }

    pub(super) fn approve_update_restart(&mut self) {
        if std::mem::take(&mut self.updates.restart_requested) && self.update_restart_safe() {
            if let (Some(store), Some(ready)) =
                (self.updates.store.clone(), self.updates.ready.take())
            {
                self.updates.after.arm(store, ready);
            }
        }
    }

    pub(super) fn update_notification(&mut self, ctx: &egui::Context) {
        if !self.updates.notice
            || self.menu_modal_open()
            || self.daily_machine_connected()
            || self.machine_busy()
        {
            return;
        }
        egui::Area::new(egui::Id::new("sparkline-version-notice"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-16., -48.])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let key = if self.updates.ready.is_some() {
                            "updates.ready"
                        } else if let Some(error) = self.updates.error {
                            match error {
                                Error::AccessDenied => "updates.denied_notice",
                                Error::FileBusy => "updates.busy_notice",
                                Error::Protection => "updates.protection_notice",
                                _ => "updates.startup",
                            }
                        } else {
                            "updates.available"
                        };
                        if ui.button(text(ctx, key)).clicked() {
                            self.open_updates();
                        }
                        if ui.button(text(ctx, "updates.later")).clicked() {
                            self.updates.notice = false;
                        }
                    });
                });
            });
    }

    pub(super) fn open_updates(&mut self) {
        self.about_open = false;
        self.updates.open = true;
        self.updates.notice = false;
    }

    pub(super) fn updates_modal(&mut self, ctx: &egui::Context) {
        if !self.updates.open {
            return;
        }
        let title = text(ctx, "updates.title");
        let modal = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("sparkline-updates"),
            &title,
            |ui| {
                ui.set_width(super::support::ABOUT_WIDTH);
                ui.heading(&title);
                ui.label(format!(
                    "SparkLine Studio {} · {} {}",
                    env!("CARGO_PKG_VERSION"),
                    text(ctx, "menu.build_revision"),
                    crate::BUILD_REVISION.trim()
                ));
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() * 0.55).min(390.))
                    .show(ui, |ui| {
                        self.update_controls(ui);
                    });
                super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.dismiss(ui, &text(ctx, "close"))
                })
            },
        );
        if modal.inner || modal.should_close() {
            self.updates.open = false;
        }
    }

    fn update_controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let connected = self.daily_machine_connected() || self.machine_busy();
        let safe = self.update_restart_safe() && self.close_origin.is_none();
        let state = &mut self.updates;
        state.notice = false;
        if state.microsoft_store {
            ui.label(text(&ctx, "updates.microsoft_store"));
            return;
        }
        let mut automatic = state.auto;
        let idle = state.job.is_none() && state.initialized;
        if ui
            .add_enabled(
                idle,
                egui::Checkbox::new(&mut automatic, text(&ctx, "updates.auto")),
            )
            .changed()
        {
            state.launch(Task::Save(automatic), &ctx);
        }
        if !state.scheduled {
            ui.weak(text(&ctx, "updates.development"));
        }
        if connected {
            ui.label(text(&ctx, "updates.disconnect"));
        }
        if state.reverted {
            ui.label(text(&ctx, "updates.reverted"));
            return;
        }
        if state.ready.is_none()
            && ui
                .add_enabled(
                    idle && !connected,
                    egui::Button::new(text(&ctx, "updates.check")),
                )
                .clicked()
        {
            state.launch(Task::Check, &ctx);
        }
        state.status(ui, &ctx);
        if state.job.is_some() {
            return;
        }
        if !state.initialized && state.store.is_some() {
            if ui.button(text(&ctx, "updates.retry")).clicked() {
                state.error = None;
                state.launch(Task::Initialize, &ctx);
            }
            return;
        }
        if state.current {
            ui.label(text(&ctx, "updates.current"));
        }
        if let Some(offer) = state.offer.clone() {
            ui.label(text_with(
                &ctx,
                "updates.offer",
                &[
                    ("version", offer.tag.clone()),
                    ("revision", offer.revision.to_string()),
                ],
            ));
            if state.ready.is_some() {
                if !safe {
                    ui.label(text(&ctx, "updates.finish"));
                }
                if ui
                    .add_enabled(safe, egui::Button::new(text(&ctx, "updates.restart")))
                    .clicked()
                {
                    state.restart_requested = true;
                    self.handle_close_request(&ctx, crate::native_quit::QuitOrigin::Viewport);
                    if self.close_origin.is_none() {
                        self.updates.restart_requested = false;
                    }
                    return;
                }
            } else if offer.automatic {
                if ui
                    .add_enabled(
                        !connected,
                        egui::Button::new(text(&ctx, "updates.download")),
                    )
                    .clicked()
                {
                    state.launch(Task::Download(offer, self.preferences_path.clone()), &ctx);
                }
            } else {
                ui.label(text(&ctx, "updates.manual"));
                ui.hyperlink_to(text(&ctx, "updates.release"), offer.page());
            }
        }
        if state.in_cache
            && ui
                .add_enabled(safe, egui::Button::new(text(&ctx, "updates.rollback")))
                .clicked()
        {
            state.launch(Task::Rollback, &ctx);
        }
        if let Some(notes) = &state.notes {
            let italian =
                super::localization::locale(&ctx) == super::localization::UiLocale::Italian;
            let summary = notes.summary(italian);
            ui.separator();
            super::form_controls::section_title(
                ui,
                format!(
                    "{} · {} · {} {}",
                    text(&ctx, "updates.highlights"),
                    notes.tag,
                    text(&ctx, "menu.build_revision"),
                    notes.revision
                ),
            );
            for line in &summary.released {
                ui.label(format!("• {line}"));
            }
            if !summary.upcoming.is_empty() {
                super::form_controls::section_title(ui, text(&ctx, "updates.upcoming"));
                for line in &summary.upcoming {
                    ui.label(format!("• {line}"));
                }
            }
            ui.hyperlink_to(text(&ctx, "updates.notes"), notes.page());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;

    #[test]
    fn background_schedule_respects_session_user_choice_and_connection() {
        let mut state = Updates {
            initialized: true,
            scheduled: true,
            auto: true,
            ..Default::default()
        };
        assert!(state.can_schedule(false));
        assert!(!state.can_schedule(true));
        state.auto = false;
        assert!(!state.can_schedule(false));
        state.auto = true;
        state.scheduled = false;
        assert!(!state.can_schedule(false));
        state.scheduled = true;
        state.reverted = true;
        assert!(!state.can_schedule(false));
    }

    #[test]
    fn cancel_or_connect_discards_a_late_success() {
        for connected in [true, false] {
            let progress = Arc::new(Progress::default());
            progress.cancel.store(!connected, Ordering::Release);
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(Outcome::Found(Default::default()))).unwrap();
            let mut state = Updates {
                job: Some(Job {
                    progress,
                    rx,
                    cancelable: true,
                    status: "updates.checking",
                }),
                ..Default::default()
            };
            state.poll(&egui::Context::default(), connected);
            assert!(!state.current && !state.notice && state.job.is_none());
            assert_eq!(state.error, Some(Error::Cancelled));
        }
    }

    #[test]
    fn restart_is_invalidated_by_close_cancellation_unsaved_changes_or_virtual_connection() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        assert!(app.update_restart_safe());
        app.updates.restart_requested = true;
        app.cancel_close_request();
        assert!(!app.updates.restart_requested);
        app.preview_playing = true;
        assert!(!app.update_restart_safe());
        app.preview_playing = false;
        app.doc
            .add("Pending", Geometry::Rectangle, [1., 1.], [2., 2.]);
        assert!(!app.update_restart_safe());
        app.updates.restart_requested = true;
        app.approve_update_restart();
        assert!(!app.updates.restart_requested && app.dirty());
        app.doc = app.saved.clone();
        app.connect_simulator(&ctx).unwrap();
        assert!(!app.update_restart_safe());
    }
}
