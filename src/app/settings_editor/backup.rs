//! Profile files pass through the same admission functions as individual editors.
use super::*;
#[cfg(test)]
use crate::machine::MachineProfile;
#[cfg(test)]
use crate::preferences::transfer;
use crate::preferences::transfer::{Review, Selection};
use serde_json::Value;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

pub(in crate::app) fn admit(ns: &str, v: &Value) -> Result<Value, String> {
    use crate::app::preset_controls::file_exchange::admitting;
    match ns {
        "code-qr" | "code-128" => admitting(ns, &code_editor::load_code_preset)(v),
        "text-outline-layout" | "text-single-line-layout" => {
            admitting(ns, &text_editor::load_text_preset)(v)
        }
        "layer-recipes" => admitting(ns, &layer_editor::load_program_preset)(v),
        "modifier-offset" => admitting(ns, &modifiers::OffsetPreset::load)(v),
        "material-tests" => admitting(ns, &calibration_editor::load_calibration_preset)(v),
        "effects-stack" => admitting(ns, &effect_editor::load_effect_preset)(v),
        "image-processing" => admitting(ns, &image_editor::load_image_preset)(v),
        "box_design" => admitting(ns, &crate::box_presets::load_definition)(v),
        "folding_carton" => admitting(ns, &crate::carton_presets::load_preset)(v),
        _ => Err("Unknown preset type".into()),
    }
}
mod screens;
#[cfg(test)]
mod tests;
use crate::machine::MachinePreferences;
use crate::materials::MaterialLibraries;
use crate::preferences::transfer::{
    archive::{Bundle, Mask, DEFAULT},
    history::{self, CopyInfo, History, Kind, Policy},
    journal,
    merge::{Choice, Mode, Plan},
    snapshot::Snapshot,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

type Failure = &'static str;
type Outcome<T> = Result<T, Failure>;
struct Preview {
    local: Snapshot,
    plan: Plan,
    file: PathBuf,
    receipt: Option<CopyInfo>,
}
enum Done {
    Listed(History),
    Export(Box<Snapshot>),
    Review(Box<Preview>),
    Saved(Box<(Preferences, MachinePreferences, MaterialLibraries)>),
    Undo(Box<Review>),
    Legacy(Box<Preferences>),
    Written,
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Home,
    Export,
    Review,
    Detail(usize),
    Confirm,
    Complete,
    History,
    Undo,
}
#[derive(Default)]
pub(super) struct Panel {
    page: Page,
    history: Option<History>,
    preview: Option<Box<Preview>>,
    export: Option<Box<Snapshot>>,
    undo: Option<Box<Review>>,
    mask: Mask,
    previous: Vec<Choice>,
    filter: usize,
    message: Option<Failure>,
    worker: Option<mpsc::Receiver<Outcome<Done>>>,
    cancel: Arc<AtomicBool>,
    publishing: bool,
    pub(super) refreshed: Option<(MachinePreferences, MaterialLibraries)>,
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
impl Panel {
    pub(super) fn completed(&mut self) {
        self.page = Page::Complete;
    }
    pub(super) fn busy(&self) -> bool {
        self.worker.is_some()
    }
    fn start(
        &mut self,
        publishing: bool,
        job: impl FnOnce(&AtomicBool) -> Outcome<Done> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.message = None;
        self.cancel = Arc::default();
        self.publishing = publishing;
        let cancel = self.cancel.clone();
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("profile-transfer".into())
            .spawn(move || {
                let _ = tx.send(job(&cancel));
            })
            .is_err()
        {
            self.message = Some("backup.io");
            return;
        }
        self.worker = Some(rx);
    }
    pub(super) fn poll(&mut self) -> Option<Preferences> {
        let result = match self.worker.as_ref()?.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err("backup.io"),
        };
        self.worker = None;
        if !self.publishing && self.cancel.load(Ordering::Acquire) {
            self.message = Some("backup.cancelled");
            return None;
        }
        match result {
            Ok(Done::Listed(h)) => self.history = Some(h),
            Ok(Done::Written) => {
                self.page = Page::Home;
                self.message = Some("backup.exported");
            }
            Ok(Done::Export(s)) => {
                self.mask = DEFAULT;
                self.export = Some(s);
                self.page = Page::Export;
            }
            Ok(Done::Review(r)) => {
                self.preview = Some(r);
                self.page = Page::Review;
            }
            Ok(Done::Undo(u)) => {
                self.undo = Some(u);
                self.page = Page::Undo;
            }
            Ok(Done::Legacy(p)) => return Some(*p),
            Ok(Done::Saved(r)) => {
                let (p, m, l) = *r;
                self.refreshed = Some((m, l));
                return Some(p);
            }
            Err(e) => {
                if self.publishing {
                    self.page = Page::Home;
                }
                self.message = Some(e);
            }
        }
        None
    }
    pub(super) fn cancel_button(&self, ui: &mut egui::Ui, lang: LanguagePreference) {
        if self.busy() && !self.publishing && ui.button(tr(lang, "settings_cancel")).clicked() {
            self.cancel.store(true, Ordering::Release)
        }
    }
    fn inspect(&mut self, path: &Path, p: &Preferences, file: PathBuf, receipt: Option<CopyInfo>) {
        let dir = path.to_owned();
        let p = p.clone();
        self.start(false, move |cancel| {
            if let Some(c) = &receipt {
                c.verify()?
            }
            let incoming = Bundle::read(&file, admit)?;
            let local = Snapshot::load(&dir, admit, cancel)?;
            if p != local.prefs {
                return Err("backup.changed");
            }
            let plan = local.plan(incoming);
            Ok(Done::Review(Box::new(Preview {
                local,
                plan,
                file,
                receipt,
            })))
        });
    }
    fn restore(&mut self, path: &Path) {
        let p = path.to_owned();
        let Preview {
            local,
            plan,
            file,
            receipt,
        } = *self.preview.take().unwrap();
        self.page = Page::Home;
        self.start(true, move |cancel| {
            if let Some(c) = receipt {
                c.verify()?
            }
            if Bundle::read(&file, admit)? != plan.incoming {
                return Err("backup.changed");
            }
            let prefs = local.apply(plan, admit, cancel, |b| history::protect(&p, b, cancel))?;
            let machine = crate::machine::MachinePreferencesStore::new(
                p.with_file_name("machine-preferences.json"),
            )
            .load()
            .map_err(|_| "backup.recovery_required")?;
            let libs = crate::material_storage::load_material_libraries(
                &p.with_file_name("materials.json"),
            );
            if libs.warning.is_some() {
                return Err("backup.recovery_required");
            }
            Ok(Done::Saved(Box::new((prefs, machine, libs.libraries))))
        });
    }
    fn picker() -> rfd::FileDialog {
        rfd::FileDialog::new().add_filter("SparkLine", &["sparkprofile"])
    }
    fn write(&mut self) {
        let Some(mut file) = Self::picker()
            .set_file_name("SparkLine.sparkprofile")
            .save_file()
        else {
            return;
        };
        if file.extension().is_none() {
            file.set_extension("sparkprofile");
        }
        let local = self.export.take().unwrap();
        let mask = self.mask;
        self.page = Page::Home;
        self.start(true, move |cancel| {
            let bytes = local.bundle.encode(mask)?;
            local.current(cancel)?;
            journal::atomic(&file, &bytes, true)?;
            Bundle::read(&file, admit)?;
            Ok(Done::Written)
        });
    }
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        p: &Preferences,
        path: &Path,
        devices: Option<&[crate::machine::MachineProfile]>,
        blocked: Option<&str>,
    ) {
        let t = |key: &str| tr(p.display.language, key);
        if let Some(reason) = blocked {
            ui.label(t(reason));
            return;
        }
        if self.busy() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t("backup.working"));
            });
            return;
        }
        if let Some(key) = self.message {
            if key == "backup.exported" {
                ui.label(t(key));
            } else {
                ui.colored_label(ui.visuals().error_fg_color, t(key));
            }
        }
        if self.history.is_none() && self.message.is_none() {
            let dest = path.to_owned();
            self.start(false, move |_| History::load(&dest).map(Done::Listed));
            ui.ctx().request_repaint();
            return;
        }
        let lang = p.display.language;
        let low = ui.available_height() < 490.;
        ui.spacing_mut().item_spacing.y = if low { 5. } else { 9. };
        ui.label(t("profile.intro"));
        let (export, open) = screens::tiles(ui, lang, low);
        if export {
            let path = path.to_owned();
            let current = p.clone();
            self.start(false, move |cancel| {
                let s = Snapshot::load(&path, admit, cancel)?;
                if s.prefs != current {
                    return Err("backup.changed");
                }
                Ok(Done::Export(Box::new(s)))
            });
        }
        if open {
            if let Some(file) = Self::picker().pick_file() {
                self.inspect(path, p, file, None)
            }
        }
        ui.separator();
        if let Some(h) = &self.history {
            if let Some(next) = screens::settings(ui, lang, &h.policy) {
                let path = path.to_owned();
                self.start(true, move |_| {
                    History::configure(&path, next).map(Done::Listed)
                });
                return;
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong(t("profile.recent"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.link(t("profile.history")).clicked() {
                        self.page = Page::History;
                    }
                });
            });
            if let Some(c) = screens::copies(ui, lang, &h.copies, if low { 1 } else { 3 }) {
                self.inspect(path, p, c.path.clone(), Some(c))
            }
        }
        if p.profile_undo.is_some() && ui.button(t("backup.undo")).clicked() {
            let catalog = devices.unwrap_or_default().to_owned();
            let dir = path.to_owned();
            let p = p.clone();
            self.start(false, move |cancel| {
                Review::prepare(&dir, None, p, &catalog, Selection::default(), admit, cancel)
                    .map(|u| Done::Undo(Box::new(u)))
            });
        }
        if low {
            ui.small(t("profile.protection_short"));
        } else {
            screens::hint(ui, &t("profile.protection"));
        }
    }
}
#[derive(Default)]
pub(in crate::app) struct Timer {
    due: Option<Instant>,
    worker: Option<mpsc::Receiver<Outcome<()>>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Timer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
impl Timer {
    pub(in crate::app) fn poll(&mut self, path: &Path, ctx: &egui::Context) -> Option<Failure> {
        if let Some(rx) = &self.worker {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(_) => Err("backup.io"),
            };
            self.worker = None;
            return result.err();
        }
        let now = Instant::now();
        if now < *self.due.get_or_insert(now) {
            return None;
        }
        let delay = Duration::from_secs(300);
        self.due = Some(now + delay);
        ctx.request_repaint_after(delay);
        let path = path.to_owned();
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("profile-backup".into())
            .spawn(move || {
                let _ = tx.send(history::run(&path, admit, Kind::Periodic, &cancel));
                ctx.request_repaint();
            })
            .is_err()
        {
            return Some("backup.io");
        }
        self.worker = Some(rx);
        None
    }
}
