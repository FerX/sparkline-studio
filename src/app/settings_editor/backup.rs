//! Profile files pass through the same admission functions as individual editors.
use super::*;
use crate::machine::MachineProfile;
use crate::preferences::transfer::{self, Review, Selection};
use serde_json::Value;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

fn admit(ns: &str, v: &Value) -> Result<Value, String> {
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
enum Done {
    Export,
    Preview(Box<Review>),
    Saved(Box<Preferences>),
}
type Outcome = Result<Done, &'static str>;
#[derive(Default)]
pub(super) struct Panel {
    selection: Selection,
    review: Option<Box<Review>>,
    message: Option<&'static str>,
    worker: Option<mpsc::Receiver<Outcome>>,
    cancel: Arc<AtomicBool>,
    publishing: bool,
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Panel {
    pub(super) fn busy(&self) -> bool {
        self.worker.is_some()
    }
    fn start(&mut self, job: impl FnOnce(&AtomicBool) -> Outcome + Send + 'static) {
        self.message = None;
        self.review = None;
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        if std::thread::Builder::new()
            .name("profile-transfer".into())
            .spawn(move || {
                let _ = tx.send(job(&cancel));
            })
            .is_err()
        {
            self.message = Some("backup.io");
            self.worker = None;
        }
    }
    pub(super) fn poll(&mut self) -> Option<Preferences> {
        let result = match self.worker.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => Err("backup.io"),
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        self.worker = None;
        self.publishing = false;
        if self.cancel.load(Ordering::Acquire) {
            self.message = Some("backup.cancelled");
            return None;
        }
        match result {
            Ok(Done::Saved(p)) => return Some(*p),
            Ok(Done::Preview(review)) => self.review = Some(review),
            Ok(Done::Export) => self.message = Some("backup.exported"),
            Err(key) => self.message = Some(key),
        }
        None
    }
    pub(super) fn cancel_button(&self, ui: &mut egui::Ui, lang: LanguagePreference) {
        if self.busy() && !self.publishing && ui.button(tr(lang, "settings_cancel")).clicked() {
            self.cancel.store(true, Ordering::Release);
        }
    }
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        p: &Preferences,
        path: &Path,
        devices: Option<&[MachineProfile]>,
        blocked: Option<&str>,
    ) {
        let t = |key: &str| tr(p.display.language, key);
        if self.busy() {
            ui.spinner();
            ui.label(t("backup.working"));
            return;
        }
        if let Some(reason) = blocked {
            ui.label(t(reason));
            self.review = None;
            return;
        }
        if let Some(r) = &self.review {
            if r.before != *p {
                self.message = Some("backup.changed");
                self.review = None;
                return;
            }
            ui.strong(t(if r.undo {
                "backup.undo_review"
            } else {
                "backup.review"
            }));
            if r.before == r.next {
                ui.label(t("backup.identical"));
            } else {
                if r.undo {
                    ui.label(t("backup.undo_warning"));
                }
                if !r.differences.is_empty() {
                    ui.label(format!(
                        "{} · {}",
                        t("backup.changed_fields"),
                        r.differences
                            .iter()
                            .map(|k| t(k))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if r.selection.presets {
                    ui.label(format!(
                        "{}  {}",
                        t(if r.undo {
                            "backup.restored"
                        } else {
                            "backup.added"
                        }),
                        r.added
                    ));
                }
                for (from, to) in &r.renamed {
                    ui.label(format!("{from}  →  {to}"));
                }
                if r.selection.devices {
                    ui.label(format!("{}  {}", t("backup.templates"), r.templates.len()));
                    for name in &r.templates {
                        ui.label(name);
                    }
                }
                if r.skipped > 0 {
                    ui.label(format!("{}  {}", t("backup.skipped"), r.skipped));
                }
                if !r.undo {
                    ui.label(t("backup.point"));
                }
            }
            let changed = r.before != r.next;
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("settings_cancel")).clicked() {
                    self.review = None;
                } else if ui
                    .add_enabled(changed, egui::Button::new(t("backup.confirm")))
                    .clicked()
                {
                    let review = self.review.take().unwrap();
                    self.publishing = true;
                    self.start(move |cancel| {
                        review.publish(cancel).map(|p| Done::Saved(Box::new(p)))
                    });
                }
            });
            return;
        }
        ui.strong(t("backup.title"));
        ui.label(t("backup.help"));
        let sel = &mut self.selection;
        ui.checkbox(&mut sel.settings, t("backup.settings"));
        ui.checkbox(&mut sel.presets, t("backup.presets"));
        ui.checkbox(&mut sel.devices, t("backup.devices"));
        ui.small(t("backup.excluded"));
        let sel = *sel;
        let catalog_ok = devices.is_some() || !sel.devices;
        if !catalog_ok {
            ui.label(t("devices.load_error"));
        }
        let allowed = catalog_ok && (sel.settings || sel.devices || sel.presets);
        let mut export = false;
        let mut import = false;
        ui.horizontal_wrapped(|ui| {
            export = ui
                .add_enabled(allowed, egui::Button::new(t("backup.export")))
                .clicked();
            import = ui
                .add_enabled(allowed, egui::Button::new(t("backup.import")))
                .clicked();
        });
        let undo = p.profile_undo.is_some() && ui.button(t("backup.undo")).clicked();
        if let Some(msg) = self.message {
            if msg == "backup.exported" {
                ui.label(t(msg));
            } else {
                ui.colored_label(ui.visuals().error_fg_color, t(msg));
            }
        }
        if !export && !import && !undo {
            return;
        }
        let source = if undo {
            None
        } else {
            let picker = rfd::FileDialog::new().add_filter("SparkLine", &["sparkprofile"]);
            let choice = if export {
                picker.set_file_name("SparkLine.sparkprofile").save_file()
            } else {
                picker.pick_file()
            };
            let Some(chosen) = choice else { return };
            Some(chosen)
        };
        let local = path.to_owned();
        let old = p.clone();
        let profiles = devices.unwrap_or_default().to_owned();
        self.publishing = export;
        self.start(move |cancel| {
            if export {
                transfer::export(
                    source.as_deref().unwrap(),
                    &old,
                    &profiles,
                    sel,
                    admit,
                    cancel,
                )?;
                Ok(Done::Export)
            } else {
                let review = Review::prepare(
                    &local,
                    source.as_deref(),
                    old,
                    &profiles,
                    sel,
                    admit,
                    cancel,
                )?;
                Ok(Done::Preview(Box::new(review)))
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use preferences::{load_preferences, save_preferences_atomic};
    use serde_json::json;
    use std::fs;
    fn profile() -> MachineProfile {
        serde_json::from_value(json!({"id":"local-id","name":"Demo","serial_port":"private-port","baud":115200,"workspace_mm":[400.,320.],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"})).unwrap()
    }
    fn prefs(distance: f64) -> Preferences {
        let mut p = Preferences::default();
        p.save_preset("modifier-offset","Oak",&json!({"version":1,"distance":distance,"count":1,"step":1.0,"side":0,"close_contour":false,"cap":0,"join":0,"keep_original":true})).unwrap();
        p
    }
    #[test]
    fn backup801_safe_merge_idempotence_and_verified_undo() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("export.sparkprofile");
        let path = dir.path().join("prefs.json");
        let stop = AtomicBool::new(false);
        let mut other = prefs(2.);
        other.display.interface_zoom_percent = 93;
        other.debug_mode = true;
        other
            .save_preset("nesting_session", "Last", &"private-session")
            .unwrap();
        let all = Selection::default();
        transfer::export(&file, &other, &[profile()], all, admit, &stop).unwrap();
        let txt = fs::read_to_string(&file).unwrap();
        for token in [
            "private-port",
            "local-id",
            "private-session",
            "debug_mode",
            "assistant",
            "control_lines",
            "profile_undo",
        ] {
            assert!(!txt.contains(token));
        }
        assert!(transfer::export(&file, &other, &[], all, admit, &stop).is_err());
        let local = prefs(1.);
        save_preferences_atomic(&path, &local).unwrap();
        let review =
            Review::prepare(&path, Some(&file), local.clone(), &[], all, admit, &stop).unwrap();
        assert_eq!(review.renamed.len(), 1);
        assert_eq!(load_preferences(&path).preferences, local);
        let next = review.publish(&stop).unwrap();
        assert_eq!(next.display.interface_zoom_percent, 93);
        assert!(!next.debug_mode);
        assert_eq!(next.preset_names("modifier-offset").unwrap().len(), 2);
        let draft = next.device_templates[0].draft("draft".into());
        assert!(draft.serial_port.is_empty() && draft.validate().is_err());
        assert_eq!(load_preferences(&path).preferences, next);
        let repeated =
            Review::prepare(&path, Some(&file), next.clone(), &[], all, admit, &stop).unwrap();
        assert_eq!(repeated.next, next);
        assert_eq!(repeated.skipped, 2);
        let undo = Review::prepare(&path, None, next, &[], all, admit, &stop).unwrap();
        assert_eq!(undo.publish(&stop).unwrap(), local);
        assert_eq!(load_preferences(&path).preferences, local);
    }
    #[test]
    fn backup801_selective_restore_rejects_changes_corruption_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("export.sparkprofile");
        let path = dir.path().join("prefs.json");
        let stop = AtomicBool::new(false);
        let mut other = prefs(2.);
        other.display.interface_zoom_percent = 95;
        let all = Selection::default();
        transfer::export(&file, &other, &[profile()], all, admit, &stop).unwrap();
        let local = prefs(1.);
        save_preferences_atomic(&path, &local).unwrap();
        let review = || {
            Review::prepare(
                &path,
                Some(&file),
                local.clone(),
                &[],
                Selection {
                    devices: false,
                    presets: false,
                    settings: true,
                },
                admit,
                &stop,
            )
        };
        let staged = review().unwrap();
        assert!(staged.next.device_templates.is_empty());
        assert_eq!(
            staged.next.preset_names("modifier-offset").unwrap().len(),
            1
        );
        assert!(staged.publish(&AtomicBool::new(true)).is_err());
        assert_eq!(load_preferences(&path).preferences, local);
        let staged = review().unwrap();
        save_preferences_atomic(&path, &other).unwrap();
        assert!(staged.publish(&stop).is_err());
        save_preferences_atomic(&path, &local).unwrap();
        let data = fs::read_to_string(&file).unwrap();
        fs::write(&file, data.replace("Demo", "Fake")).unwrap();
        assert!(review().is_err());
        assert_eq!(load_preferences(&path).preferences, local);
        assert!(admit("modifier-offset", &json!({"version":2})).is_err());
    }
}
