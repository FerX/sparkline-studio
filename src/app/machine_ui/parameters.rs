//! Device-local configuration. No program entrypoint can submit these edits.
use super::{MachineProfile, Studio};
use crate::app::{form_controls, localization::text as tr};
use crate::machine::parameters::{self as params, Pending, Prepared, Snapshot, Values};
use eframe::egui::{self, RichText, Vec2};
use std::{path::PathBuf, sync::mpsc, time::Duration};
mod view;

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Page {
    #[default]
    Edit,
    Confirm,
    Profile,
    Discard,
}
enum FileResult {
    Saved,
    Imported(Values),
    BackedUp(Box<Prepared>),
}
#[derive(Default)]
pub(super) struct Editor {
    snapshot: Option<Snapshot>,
    draft: Values,
    pending: Option<Pending>,
    file: Option<mpsc::Receiver<Result<FileResult, String>>>,
    backup: Option<PathBuf>,
    error: Option<String>,
    notice: Option<&'static str>,
    page: Page,
    group: usize,
    filter: String,
    sent: usize,
    writing: bool,
    verified: bool,
    copy_power: bool,
    copy_area: bool,
    syncing: Option<MachineProfile>,
}
impl Editor {
    pub(super) fn open(app: &Studio) -> Self {
        let mut editor = Self::default();
        editor.request(app, None);
        editor
    }
    fn busy(&self) -> bool {
        self.file.is_some() || self.pending.is_some() || self.syncing.is_some()
    }
    fn current(&self, app: &Studio) -> bool {
        self.snapshot.as_ref().is_some_and(|s| {
            app.machine_ui.active() == Some(&s.profile)
                && app.machine_action_epoch() == Some(s.epoch)
                && app.machine_ui.runtime.as_ref().is_some_and(|r| {
                    r.connection_alive() && !r.disconnect_requested() && r.profile() == &s.profile
                })
        })
    }
    fn request(&mut self, app: &Studio, change: Option<Prepared>) {
        self.notice = None;
        self.sent = 0;
        self.writing = change.is_some();
        let result = (|| {
            if app.machine_busy()
                || app.machine_ui.start_job.is_some()
                || app.machine_ui.automation.configuration_blocked()
            {
                return Err("grbl.busy".to_string());
            }
            if self.writing && !self.current(app) {
                return Err("grbl.stale".into());
            }
            let r = app.machine_ui.runtime.as_ref().ok_or("grbl.offline")?;
            if app.machine_ui.active() != Some(r.profile()) {
                return Err("grbl.stale".into());
            }
            r.parameters(change)
        })();
        match result {
            Ok(p) => {
                self.pending = Some(p);
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
    #[cfg(test)]
    pub(super) fn with_snapshot(snapshot: Snapshot) -> Self {
        let mut editor = Self::default();
        editor.install(snapshot);
        editor
    }
    fn install(&mut self, s: Snapshot) {
        self.draft = s.values.clone();
        self.copy_area = false;
        self.copy_power = false;
        self.snapshot = Some(s);
        self.page = Page::Edit;
        self.error = None;
    }
    fn io(&mut self, work: impl FnOnce() -> Result<FileResult, String> + Send + 'static) {
        self.notice = None;
        self.error = None;
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("grbl-file".into())
            .spawn(move || {
                let _ = tx.send(work());
            })
            .is_ok()
        {
            self.file = Some(rx)
        } else {
            self.error = Some("grbl.file_error".into())
        }
    }
    fn folder(app: &Studio) -> PathBuf {
        app.machine_ui
            .store
            .path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }
    fn write(&mut self, app: &Studio) {
        if !self.current(app) {
            self.error = Some("grbl.stale".into());
            return;
        }
        let original = self.snapshot.clone().unwrap();
        let draft = self.draft.clone();
        let folder = Self::folder(app);
        self.backup = None;
        self.io(move || {
            original
                .backup(draft, &folder)
                .map(|p| FileResult::BackedUp(Box::new(p)))
        });
    }
    fn poll(&mut self, app: &mut Studio) {
        if let Some(rx) = &self.file {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err("grbl.file_error".into()),
            };
            self.file = None;
            match result {
                Err(e) => self.error = Some(e),
                Ok(FileResult::Saved) => self.notice = Some("grbl.saved"),
                Ok(FileResult::Imported(values)) => {
                    if !self.current(app) {
                        self.error = Some("grbl.stale".into());
                        return;
                    }
                    let s = self.snapshot.as_ref().unwrap();
                    match s.changes(&values) {
                        Ok(ids) if ids.is_empty() => self.notice = Some("grbl.empty"),
                        Ok(_) => {
                            self.draft = values;
                            self.page = Page::Confirm;
                            self.notice = Some("grbl.loaded");
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Ok(FileResult::BackedUp(change)) => {
                    self.backup = Some(change.path.clone());
                    self.request(app, Some(*change));
                }
            }
        }
        if let Some(pending) = &self.pending {
            self.sent = pending.acknowledged();
            let result = match pending.rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err("grbl.interrupted".into()),
            };
            self.pending = None;
            match result {
                Ok(s) => {
                    self.install(s);
                    self.verified = self.writing;
                    if self.verified {
                        self.notice = Some("grbl.verified");
                    }
                }
                Err(e) => {
                    self.error = Some(e);
                    self.page = Page::Edit;
                }
            }
        }
        if self.syncing.is_some() && !app.machine_ui.connected() {
            let profile = self.syncing.take().unwrap();
            let original = &self.snapshot.as_ref().unwrap().profile;
            if app.machine_ui.active() != Some(original) || app.machine_ui.load_error.is_some() {
                self.error = Some("grbl.stale".into());
                return;
            }
            let mut catalog = app.machine_ui.catalog.clone();
            if let Some(found) = catalog.profiles.iter_mut().find(|p| p.id == profile.id) {
                *found = profile.clone();
                if app.machine_ui.store.save(&catalog).is_ok() {
                    app.machine_ui.catalog = catalog;
                    self.snapshot.as_mut().unwrap().profile = profile;
                    self.notice = Some("grbl.synced");
                    self.page = Page::Edit;
                    self.copy_area = false;
                    self.copy_power = false;
                } else {
                    self.error = Some("grbl.file_error".into())
                }
            }
        }
    }
    fn sync(&mut self, app: &Studio) {
        let Some(s) = self.snapshot.as_ref() else {
            return;
        };
        if app.machine_ui.active() != Some(&s.profile)
            || (!self.current(app) && !self.verified)
            || app.machine_busy()
            || app.machine_ui.automation.configuration_blocked()
        {
            self.error = Some("grbl.stale".into());
            return;
        }
        let mut next = s.profile.clone();
        if self.copy_power {
            let Some(v) = power(s) else { return };
            next.s_max = v;
        }
        if self.copy_area {
            let Some(v) = area(s) else { return };
            next.workspace_mm = v;
        }
        if next.validate().is_err() {
            self.error = Some("grbl.profile_error".into());
            return;
        }
        if app.machine_ui.connected() && app.machine_ui.request_disconnect().is_err() {
            self.error = Some("grbl.busy".into());
            return;
        }
        self.syncing = Some(next);
    }
    fn dirty(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.values != self.draft)
    }
    fn dismiss(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        if self.page != Page::Edit {
            self.page = Page::Edit;
            return false;
        }
        if self.dirty() {
            self.page = Page::Discard;
            return false;
        }
        true
    }
}
fn power(s: &Snapshot) -> Option<u32> {
    let n = s.values.get(&30)?.parse::<f64>().ok()?;
    (n.fract() == 0. && (1.0..=1_000_000.).contains(&n)).then_some(n as u32)
}
fn area(s: &Snapshot) -> Option<[f64; 2]> {
    let v = [
        s.values.get(&130)?.parse::<f64>().ok()?,
        s.values.get(&131)?.parse::<f64>().ok()?,
    ];
    v.iter().all(|v| v.is_finite() && *v > 0.).then_some(v)
}
impl Studio {
    pub(super) fn parameter_dialog(&mut self, ctx: &egui::Context) {
        let mut editor = self
            .machine_ui
            .parameters
            .take()
            .unwrap_or_else(|| Editor::open(self));
        editor.poll(self);
        if editor.busy() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        let title = tr(ctx, "grbl.title");
        let response =
            form_controls::named_dialog(ctx, "controller-parameters".into(), &title, |ui| {
                editor.show(ui, self, ctx, &title)
            });
        if response.inner || (response.should_close() && editor.dismiss()) {
            self.machine_ui.tools_open = false;
        } else {
            self.machine_ui.parameters = Some(editor);
        }
    }
}
