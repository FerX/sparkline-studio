//! Optional support. Only explicit clicks leave the app. No account or payment state.
mod welcome;
use super::{form_controls, localization::text, recovery_integration::unix_ms_now, Studio};
use eframe::egui;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) const ABOUT_WIDTH: f32 = 420.;
const DAY: u64 = 24 * 60 * 60 * 1000;
const INTERVAL: u64 = 15 * DAY;

#[derive(Clone, Copy)]
enum Action {
    Inspect,
    Load,
    Claim,
    FinishWelcome,
    In15Days,
    In30Days,
}

#[derive(Default, Debug, PartialEq)]
enum Status {
    #[default]
    Quiet,
    Welcome,
    Disabled,
    Due,
    Visible,
    Failed,
}

fn read_schedule(path: &Path) -> io::Result<Option<u64>> {
    Ok(match std::fs::File::open(path) {
        Ok(file) => {
            let mut raw = String::new();
            file.take(25).read_to_string(&mut raw)?;
            let (value, legacy) = raw
                .strip_prefix("due:")
                .or_else(|| raw.strip_prefix("15d:"))
                .map_or((raw.as_str(), true), |v| (v, false));
            let date = value
                .parse::<u64>()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            Some(if legacy && date != 0 {
                date.checked_add(8 * DAY)
                    .ok_or(io::ErrorKind::InvalidData)?
            } else {
                date
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    })
}

// Zero opts out. A positive timestamp is the earliest next display, in UTC milliseconds.
// Re-read under a nonblocking lock so two launches cannot claim the same interval.
fn change(path: &Path, now: u64, action: Action) -> io::Result<Status> {
    // Diagnostics can inspect a saved opt-out without starting the timer.
    if matches!(action, Action::Inspect) {
        return Ok(if read_schedule(path)? == Some(0) {
            Status::Disabled
        } else {
            Status::Quiet
        });
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_added_extension("lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    let next = read_schedule(path)?;
    let following = now
        .checked_add(INTERVAL)
        .ok_or(io::ErrorKind::InvalidData)?;
    let (value, status) = match (action, next) {
        (Action::Load, None) => return Ok(Status::Welcome),
        (Action::In30Days, _) => (
            following
                .checked_add(INTERVAL)
                .ok_or(io::ErrorKind::InvalidData)?,
            Status::Quiet,
        ),
        (Action::In15Days, _) | (_, None) => (following, Status::Quiet),
        (_, Some(0)) => return Ok(Status::Disabled),
        (_, Some(date)) if date > now => return Ok(Status::Quiet),
        (Action::Load | Action::Inspect, _) => return Ok(Status::Due),
        (Action::FinishWelcome, _) => return Ok(Status::Quiet),
        (Action::Claim, _) => (following, Status::Visible),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    write!(tmp, "due:{value}")?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(status)
}

#[derive(Default)]
pub(super) struct Reminder {
    status: Status,
    job: Option<mpsc::Receiver<Status>>,
    startup: Option<Instant>,
    welcome: Option<welcome::Wizard>,
    restore: bool,
}

impl Reminder {
    fn launch(&mut self, ctx: &egui::Context, path: &Path, action: Action) {
        if self.job.is_some() {
            return;
        }
        let path = path.with_added_extension("support");
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        if std::thread::Builder::new()
            .name("sparkline-support".into())
            .spawn(move || {
                let _ = tx.send(change(&path, unix_ms_now(), action).unwrap_or(Status::Failed));
                wake.request_repaint();
            })
            .is_ok()
        {
            self.job = Some(rx);
        } else {
            self.status = Status::Failed;
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.job {
            self.status = match rx.try_recv() {
                Ok(status) => status,
                Err(mpsc::TryRecvError::Disconnected) => Status::Failed,
                Err(mpsc::TryRecvError::Empty) => return,
            };
            self.job = None;
        }
    }
}

fn links(ui: &mut egui::Ui) -> bool {
    ui.horizontal_wrapped(|ui| {
        let euro = ui.hyperlink_to("Ko-fi · EUR", "https://ko-fi.com/sparklinestudio");
        let dollar = ui.hyperlink_to("GitHub Sponsors · USD", "https://github.com/sponsors/FerX");
        euro.clicked() || dollar.clicked()
    })
    .inner
}

fn snooze_buttons(ui: &mut egui::Ui) -> Option<Action> {
    ui.horizontal_wrapped(|ui| {
        ui.label(text(ui.ctx(), "support.interval"));
        let mut choice = None;
        for (label, action) in [
            ("support.later", Action::In15Days),
            ("support.month", Action::In30Days),
        ] {
            if ui
                .add_sized(
                    [108., form_controls::ACTION_HEIGHT],
                    egui::Button::new(text(ui.ctx(), label)),
                )
                .clicked()
            {
                choice = Some(action);
            }
        }
        choice
    })
    .inner
}

impl Studio {
    pub(super) fn initialize_support(&mut self, ctx: &egui::Context, demo: bool) {
        if demo || self.automation.is_some() {
            self.support
                .launch(ctx, &self.preferences_path, Action::Inspect);
        } else {
            self.support.startup = Some(Instant::now());
            self.support
                .launch(ctx, &self.preferences_path, Action::Load);
        }
    }

    pub(super) fn support_controls(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        form_controls::section_title(ui, text(ui.ctx(), "support.title"));
        links(ui);
        welcome::community(ui);
        ui.add_enabled_ui(self.support.job.is_none(), |ui| {
            if let Some(action) = snooze_buttons(ui) {
                self.support
                    .launch(ui.ctx(), &self.preferences_path, action);
            }
        });
        if self.support.status == Status::Failed {
            ui.label(text(ui.ctx(), "support.error"));
        }
    }

    fn support_allowed(&self) -> bool {
        !self.updates.notice
            && !self.daily_machine_connected()
            && !self.machine_busy()
            && !self.menu_modal_open()
            && !self.preview_playing
            && !self.recovery.is_busy()
            && !(0..self.recovery.candidates().len()).any(|i| self.recovery.awaits_review(i))
            && self.selection_commands_idle(self.document_operations_idle())
            && !self.canvas_drag_active()
            && self.numeric_draft().is_none()
            && self.job.is_none()
            && self.chat.job.is_none()
    }

    pub(super) fn preview_support(&mut self) -> Result<(), &'static str> {
        if !self.support_allowed() || self.support.job.is_some() {
            return Err("The dialog is disabled in the current state");
        }
        self.support.status = Status::Visible;
        Ok(())
    }

    pub(super) fn support_notification(&mut self, ctx: &egui::Context, dirty: bool) {
        self.support.poll();
        if self.welcome_frame(ctx) {
            return;
        }
        if self.support.restore && self.support.job.is_none() {
            self.support.restore = false;
            if self.support_allowed() {
                self.open_settings_editor();
                self.select_settings_section("backup");
                ctx.request_repaint();
                return;
            }
        }
        if matches!(self.support.status, Status::Due | Status::Welcome)
            && self.support.job.is_none()
        {
            if self
                .support
                .startup
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
                || self.menu_modal_open()
                || self.daily_machine_connected()
                || self.machine_busy()
                || self.updates.notice
                || dirty
                || self.tool != super::Tool::Select
            {
                self.support.status = Status::Quiet;
            } else if self.frames >= 3
                && self.support_allowed()
                && ctx.input(|i| i.focused)
                && !ctx.wants_keyboard_input()
                && !ctx.memory(|m| m.any_popup_open())
            {
                if self.support.status == Status::Welcome {
                    self.start_welcome(ctx, false);
                } else {
                    self.support
                        .launch(ctx, &self.preferences_path, Action::Claim);
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        if self.support.status != Status::Visible {
            return;
        }
        if dirty
            || !self.support_allowed()
            || ctx.memory(|m| m.any_popup_open())
            || ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.support.status = Status::Quiet;
            return;
        }
        let mut dismiss = false;
        let mut snooze = None;
        let area = egui::Area::new(egui::Id::new("sparkline-support"))
            .order(egui::Order::Foreground)
            .anchor(
                egui::Align2::CENTER_BOTTOM,
                [0., -3. * form_controls::ACTION_HEIGHT],
            )
            .show(ctx, |ui| {
                form_controls::dialog_frame(ctx).show(ui, |ui| {
                    ui.set_width(ABOUT_WIDTH.min(
                        ctx.screen_rect().width() - 4. * f32::from(form_controls::DIALOG_GUTTER),
                    ));
                    form_controls::section_title(ui, text(ctx, "support.title"));
                    ui.label(text(ctx, "support.description"));
                    dismiss = links(ui);
                    welcome::community(ui);
                    ui.separator();
                    snooze = snooze_buttons(ui);
                });
            });
        if snooze.is_some() || dismiss || area.response.clicked_elsewhere() {
            self.support.status = Status::Quiet;
            if let Some(action) = snooze {
                self.support.launch(ctx, &self.preferences_path, action);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_yields_to_other_dialogs_previews_and_machine_connections() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.support.status = Status::Visible;
        app.updates.notice = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.support_notification(ctx, false)
        });
        assert_eq!(app.support.status, Status::Quiet);
        app.updates.notice = false;
        app.about_open = true;
        assert!(app.preview_support().is_err());
        app.about_open = false;
        app.preview_playing = true;
        assert!(app.preview_support().is_err());
        app.preview_playing = false;
        app.connect_simulator(&ctx).unwrap();
        assert!(app.daily_machine_connected());
        assert!(app.preview_support().is_err());
        assert_eq!(app.doc, before);
    }

    #[test]
    fn automatic_reminder_claims_once_without_touching_project_or_preferences() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("preferences.json");
        let path = app.preferences_path.with_added_extension("support");
        std::fs::write(&path, "1").unwrap();
        app.initialize_support(&ctx, false);
        let start = Instant::now();
        while app.support.status != Status::Visible {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{:?}",
                app.support.status
            );
            app.frames += 1;
            let _ = ctx.run(Default::default(), |ctx| {
                app.poll_recovery(ctx);
                app.support_notification(ctx, false);
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            change(&path, unix_ms_now(), Action::Load).unwrap(),
            Status::Quiet
        );
        assert!(!app.menu_modal_open());
        assert!(!app.preferences_path.exists());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn first_interval_silent_and_one_claim_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("preferences.support");
        let run = |t, op| change(&p, t, op).unwrap();
        assert_eq!(run(1, Action::Inspect), Status::Quiet);
        assert!(!p.exists());
        assert_eq!(run(1, Action::Load), Status::Welcome);
        assert!(!p.exists());
        assert_eq!(run(1, Action::FinishWelcome), Status::Quiet);
        assert_eq!(INTERVAL, 1_296_000_000);
        assert_eq!(run(INTERVAL, Action::Load), Status::Quiet);
        assert_eq!(run(INTERVAL + 1, Action::Load), Status::Due);
        assert_eq!(run(INTERVAL + 1, Action::Claim), Status::Visible);
        assert_eq!(run(INTERVAL + 1, Action::Claim), Status::Quiet);
        assert_eq!(run(0, Action::Load), Status::Quiet);
        std::fs::write(&p, "0").unwrap();
        assert_eq!(run(3 * INTERVAL, Action::Inspect), Status::Disabled);
        assert_eq!(run(3 * INTERVAL, Action::FinishWelcome), Status::Disabled);
        assert_eq!(run(3 * INTERVAL, Action::Claim), Status::Disabled);
        assert_eq!(run(3 * INTERVAL, Action::In15Days), Status::Quiet);
        assert_eq!(run(4 * INTERVAL - 1, Action::Load), Status::Quiet);
        assert_eq!(run(4 * INTERVAL, Action::Claim), Status::Visible);
    }

    #[test]
    fn snooze_is_relative_to_click_and_can_be_changed_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.support");
        let run = |t, op| change(&p, t, op).unwrap();
        for (start, action, days) in [
            (1, Action::In30Days, 30),
            (32, Action::In15Days, 15),
            (48, Action::In30Days, 30),
        ] {
            assert_eq!(run(start * DAY, action), Status::Quiet);
            let due = (start + days) * DAY;
            assert_eq!(run(due - 1, Action::Load), Status::Quiet);
            assert_eq!(run(due, Action::Load), Status::Due);
            assert_eq!(run(due, Action::Claim), Status::Visible);
            assert_eq!(read_schedule(&p).unwrap(), Some(due + 15 * DAY));
        }
    }

    #[test]
    fn old_schedule_is_extended_once_and_opt_out_survives() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.support");
        std::fs::write(&p, (7 * DAY).to_string()).unwrap();
        assert_eq!(change(&p, 14 * DAY, Action::Load).unwrap(), Status::Quiet);
        assert_eq!(
            change(&p, 15 * DAY, Action::Claim).unwrap(),
            Status::Visible
        );
        assert_eq!(read_schedule(&p).unwrap(), Some(30 * DAY));
        std::fs::write(&p, "0").unwrap();
        assert_eq!(
            change(&p, 31 * DAY, Action::Load).unwrap(),
            Status::Disabled
        );
    }

    #[test]
    fn broken_or_busy_state_does_not_prompt_or_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("preferences.support");
        std::fs::write(&p, "invalid").unwrap();
        assert!(change(&p, INTERVAL, Action::Load).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "invalid");
        std::fs::write(&p, "1").unwrap();
        let lock = std::fs::File::create(p.with_added_extension("lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(change(&p, INTERVAL, Action::Claim).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "1");
    }
}
