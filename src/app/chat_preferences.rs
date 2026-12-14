//! Host-owned preference workflow. The provider sees only the public projection.
use super::*;
use crate::assistant::preferences::{PublicSettings, Request};
use crate::preferences::Preferences;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub preferences: Arc<Preferences>,
    pub path: Option<std::path::PathBuf>,
}
pub(super) struct Prepared {
    pub request_id: String,
    before: Arc<Preferences>,
    after: Preferences,
    staged: Option<crate::preferences::staged::StagedSave>,
    published: bool,
    wrote_file: bool,
    effect: Option<crate::assistant::recovery::effects::Effect>,
    effect_record: Option<serde_json::Value>,
}

impl Snapshot {
    pub fn file_journal_root(&self) -> Option<std::path::PathBuf> {
        if !self.preferences.assistant.chat.persist_history
            || !self.preferences.assistant.chat.persist_recovery
        {
            return None;
        }
        let mut path = self.path.clone()?;
        let name = path.file_name()?.to_string_lossy().into_owned() + ".ai-file-effects";
        path.set_file_name(name);
        Some(path)
    }

    pub fn read(
        &self,
        read: &crate::assistant::chat::SceneRead,
        cancel: &AtomicBool,
    ) -> Result<serde_json::Value, String> {
        read.validate()?;
        if !read.query.is_empty() || read.offset != 0 {
            return Err("Preferences read uses empty query and offset0".into());
        }
        PublicSettings::capture(&self.preferences).read(cancel)
    }
    pub fn prepare(
        &self,
        request: &Request,
        request_id: String,
        cancel: &AtomicBool,
    ) -> Result<Prepared, String> {
        let after = request.prepare(&self.preferences, cancel)?;
        let staged = if after == *self.preferences {
            None
        } else {
            let path = self
                .path
                .as_ref()
                .ok_or("Preference persistence is unavailable in this host")?;
            Some(
                crate::preferences::staged::StagedSave::prepare(
                    path,
                    Some(&self.preferences),
                    &after,
                    cancel,
                )
                .map_err(|e| e.to_string())?,
            )
        };
        let effect = if self.file_journal_root().is_some() {
            Some(crate::assistant::recovery::effects::Effect::Preferences {
                path: super::chat_file_journal::absolute(
                    self.path
                        .as_deref()
                        .ok_or("Missing native preference path")?,
                )?
                .to_string_lossy()
                .into_owned(),
                request: request.clone(),
                settings_sha256: crate::assistant::recovery::digest(
                    &PublicSettings::capture(&after),
                    cancel,
                )?,
                wrote_file: staged.is_some(),
            })
        } else {
            None
        };
        Ok(Prepared {
            request_id,
            before: self.preferences.clone(),
            after,
            staged,
            published: false,
            wrote_file: false,
            effect,
            effect_record: None,
        })
    }
    pub fn receipt(&self, cancel: &AtomicBool) -> Result<serde_json::Value, String> {
        PublicSettings::capture(&self.preferences).read(cancel)
    }
}
impl Prepared {
    pub fn journal_effect(&self) -> Option<&crate::assistant::recovery::effects::Effect> {
        self.effect.as_ref()
    }
    pub fn external_receipt(&self) -> Option<serde_json::Value> {
        if !self.published {
            return None;
        }
        let mut effect = self.effect.clone()?;
        if let crate::assistant::recovery::effects::Effect::Preferences { wrote_file, .. } =
            &mut effect
        {
            *wrote_file = self.wrote_file;
        }
        Some(effect.receipt())
    }
    pub fn record_effect(&mut self, value: serde_json::Value) {
        self.effect_record = Some(value);
    }
    pub fn recorded_effect(&self) -> Option<&serde_json::Value> {
        self.effect_record.as_ref()
    }
    pub fn needs_publication(&self) -> bool {
        !self.published
    }
    pub fn publish(mut self, cancel: &AtomicBool) -> Result<Self, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("Preferences publication cancelled".into());
        }
        if let Some(staged) = self.staged.take() {
            staged.publish(cancel).map_err(|e| e.to_string())?;
            self.wrote_file = true;
        }
        self.published = true;
        Ok(self)
    }
    pub fn published_receipt(&self) -> Option<serde_json::Value> {
        (self.published && self.wrote_file).then(|| {
            PublicSettings::capture(&self.after)
                .read(&AtomicBool::new(false))
                .expect("Validated public preferences")
        })
    }
}
impl Studio {
    pub(super) fn capture_chat_preferences(&self) -> Snapshot {
        Snapshot {
            preferences: Arc::new(self.preferences.clone()),
            path: Some(self.preferences_path.clone()),
        }
    }
    pub(super) fn chat_preferences_current(&self, prepared: &Prepared) -> bool {
        self.settings_editor.is_none() && self.preferences == *prepared.before
    }
    pub(super) fn adopt_chat_preferences(
        &mut self,
        ctx: &egui::Context,
        prepared: Prepared,
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        if cancel.load(Ordering::Acquire)
            || !self.chat_preferences_current(&prepared)
            || prepared.needs_publication()
        {
            return Err("Preferences changed or an editor is open; no update published".into());
        }
        let panels_changed = self.preferences.panels != prepared.after.panels;
        self.preferences = prepared.after;
        self.grid = self.preferences.display.grid_visible;
        super::ui::apply_scalar_preferences(ctx, &self.preferences);
        // Keep native panel/camera state unless the request explicitly changed panels.
        if panels_changed {
            super::ui::apply_ui_preferences(ctx, &self.preferences);
        } else {
            super::ui::apply_visual_preferences(ctx, &self.preferences);
        }
        self.quick_view_error = None;
        Ok(super::localization::text(ctx, "chat.preferences_applied"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::preferences::Change;
    fn fixture() -> (Studio, egui::Context, tempfile::TempDir) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.preferences = Preferences::default();
        app.preferences_path = dir.path().join("settings.json");
        crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
            .unwrap();
        (app, ctx, dir)
    }
    fn proposal(app: &Studio, cancel: &AtomicBool) -> Prepared {
        let settings = PublicSettings::capture(&app.preferences);
        app.capture_chat_preferences()
            .prepare(
                &Request {
                    settings_sha256: crate::assistant::recovery::digest(&settings, cancel).unwrap(),
                    changes: vec![
                        Change::Theme(crate::preferences::ThemePreference::Light),
                        Change::Language(crate::preferences::LanguagePreference::English),
                        Change::DecimalPlaces(4),
                        Change::ScrollNavigation(crate::preferences::ScrollNavigation::Pan),
                        Change::Grid(false),
                        Change::NewProjectPageSizeMm([500., 500.]),
                        Change::NewJobPageSizeMm([250., 250.]),
                    ],
                },
                "preferences-test".into(),
                cancel,
            )
            .unwrap()
    }
    #[test]
    fn preferences_publish_persists_and_updates_runtime_without_touching_document_or_history() {
        let (mut app, ctx, _dir) = fixture();
        let cancel = AtomicBool::new(false);
        let original = app.doc.clone();
        let mut drawing = original.clone();
        let id = drawing.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        app.publish_assistant_document(drawing, Some(vec![id]))
            .unwrap();
        let baseline = app.doc.clone();
        let revision = app.revision;
        let camera = (app.zoom, app.offset);
        let saved = app.saved.clone();
        let prepared = proposal(&app, &cancel);
        assert_eq!(
            crate::preferences::load_preferences(&app.preferences_path).preferences,
            app.preferences
        );
        assert!(app.chat_preferences_current(&prepared));
        let prepared = std::thread::spawn(move || prepared.publish(&AtomicBool::new(false)))
            .join()
            .unwrap()
            .unwrap();
        app.adopt_chat_preferences(&ctx, prepared, &cancel).unwrap();
        assert_eq!(
            crate::preferences::load_preferences(&app.preferences_path).preferences,
            app.preferences
        );
        assert_eq!(app.doc, baseline);
        assert_eq!(app.revision, revision);
        assert_eq!(app.saved, saved);
        assert_eq!((app.zoom, app.offset), camera);
        assert_eq!(app.selected_ids(), vec![id]);
        assert_eq!(app.history.undo.len(), 1);
        assert!(!app.grid);
        assert_eq!(
            ctx.data(|d| d.get_temp::<usize>(egui::Id::new("sparkline-decimal-places"))),
            Some(4)
        );
        assert_eq!(
            ctx.data(
                |d| d.get_temp::<crate::preferences::ScrollNavigation>(egui::Id::new(
                    "sparkline-scroll-navigation"
                ))
            ),
            Some(crate::preferences::ScrollNavigation::Pan)
        );
        app.undo_action();
        assert_eq!(app.doc, original);
        assert_eq!(
            app.preferences.creation.new_project_page_size_mm,
            [500., 500.]
        );
        app.redo_action();
        assert_eq!(app.doc, baseline);
    }
    #[test]
    fn stale_memory_disk_cancel_or_open_settings_refuse_without_partial_adoption() {
        for case in 0..4 {
            let (mut app, ctx, dir) = fixture();
            let cancel = AtomicBool::new(false);
            let prepared = proposal(&app, &cancel);
            match case {
                0 => app.preferences.motion.jog_feed_mm_min = 456.,
                1 => {
                    let mut external = app.preferences.clone();
                    external.display.rulers_visible = false;
                    crate::preferences::save_preferences_atomic(&app.preferences_path, &external)
                        .unwrap();
                }
                2 => cancel.store(true, Ordering::Release),
                _ => app.open_settings_editor(),
            }
            let memory = app.preferences.clone();
            let disk = std::fs::read(&app.preferences_path).unwrap();
            let doc = app.doc.clone();
            let result =
                if cancel.load(Ordering::Acquire) || !app.chat_preferences_current(&prepared) {
                    drop(prepared);
                    Err("Rejected before publication".into())
                } else {
                    prepared
                        .publish(&cancel)
                        .and_then(|p| app.adopt_chat_preferences(&ctx, p, &cancel))
                };
            assert!(result.is_err());
            assert_eq!(app.preferences, memory);
            assert_eq!(std::fs::read(&app.preferences_path).unwrap(), disk);
            assert_eq!(app.doc, doc);
            assert!(!std::fs::read_dir(dir.path()).unwrap().any(|f| f
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")));
        }
    }
    #[test]
    fn worker_publication_retains_receipt_after_late_cancel_without_overwriting_runtime() {
        let (mut app, ctx, _dir) = fixture();
        let cancel = AtomicBool::new(false);
        let before = app.preferences.clone();
        let doc = app.doc.clone();
        let prepared = proposal(&app, &cancel);
        assert!(app.chat_preferences_current(&prepared));
        let prepared = std::thread::spawn(move || prepared.publish(&AtomicBool::new(false)))
            .join()
            .unwrap()
            .unwrap();
        let receipt = prepared.published_receipt().unwrap();
        assert!(receipt.get("settings").is_some() || receipt.get("scope").is_some());
        cancel.store(true, Ordering::Release);
        assert!(app.adopt_chat_preferences(&ctx, prepared, &cancel).is_err());
        assert_eq!(app.preferences, before);
        assert_ne!(
            crate::preferences::load_preferences(&app.preferences_path).preferences,
            before
        );
        assert_eq!(app.doc, doc);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn unchanged_preferences_do_not_claim_a_file_write() {
        let (mut app, ctx, _dir) = fixture();
        std::fs::remove_file(&app.preferences_path).unwrap();
        let cancel = AtomicBool::new(false);
        let snapshot = app.capture_chat_preferences();
        let request = Request {
            settings_sha256: crate::assistant::recovery::digest(
                &PublicSettings::capture(&app.preferences),
                &cancel,
            )
            .unwrap(),
            changes: vec![Change::Grid(app.preferences.display.grid_visible)],
        };
        let prepared = snapshot
            .prepare(&request, "unchanged".into(), &cancel)
            .unwrap()
            .publish(&cancel)
            .unwrap();
        assert!(prepared.published_receipt().is_none());
        app.adopt_chat_preferences(&ctx, prepared, &cancel).unwrap();
        assert!(!app.preferences_path.exists());
    }
}
