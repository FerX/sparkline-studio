//! Typed quick changes route Snap to document transactions and appearance to the preference store.
use super::*;
use crate::preferences::{LanguagePreference, PreferenceError, ThemePreference};

#[derive(Clone)]
pub(super) enum ViewPreference {
    Grid(bool),
    InterfaceZoom(u8),
    FileFills(bool),
    EngravingAreas(bool),
    Snap(bool),
    SnapSettings(crate::snap_settings::SnapPreferences),
    Theme(ThemePreference),
    Language(LanguagePreference),
    PreparationHeight(Option<f32>),
}

impl Studio {
    pub(super) fn change_view_preference(
        &mut self,
        ctx: &egui::Context,
        change: ViewPreference,
    ) -> bool {
        let snapping = match &change {
            ViewPreference::Snap(enabled) => {
                let mut snapping = self.doc.snapping.clone();
                snapping.enabled = *enabled;
                Some(snapping)
            }
            ViewPreference::SnapSettings(snapping) => Some(snapping.clone()),
            _ => None,
        };
        if let Some(snapping) = snapping {
            if snapping == self.doc.snapping {
                return true;
            }
            if self.reject_pending_node_job() {
                return false;
            }
            if self.tool == Tool::Cad && self.cad.snap_locked() {
                self.notice = localization::text(ctx, "cad.snap_locked");
                return false;
            }
            if let Err(error) = snapping.validate() {
                self.fail_notice("command.notice.failed", error);
                return false;
            }
            self.finish_edit();
            self.cancel_node_drag();
            let previous_revision = self.revision;
            let before = self.doc.clone();
            let proposal = crate::commands::snapping::fingerprint(&self.doc.snapping)
                .and_then(|key| crate::commands::snapping::replace(&self.doc, &key, snapping));
            match proposal {
                Ok(document) => self.doc = document,
                Err(error) => {
                    self.fail_notice("command.notice.failed", error);
                    return false;
                }
            }
            // Snap replacement leaves geometry and active page intact. Keep only the
            // picked construction inputs, never a computed preview or an async result.
            let picks = (self.tool == Tool::Cad).then(|| std::mem::take(&mut self.cad.picks));
            let committed = self.commit_change(before);
            if let Some(picks) = picks {
                self.cad.picks = picks;
                self.snap_feedback = None;
                self.clear_point_snap_metadata();
                ctx.request_repaint();
            }
            if committed {
                self.node_snap_settings_changed(previous_revision);
                self.notice = localization::text(ctx, "snap.file_saved");
            }
            return committed;
        }
        let mut draft = self.preferences.clone();
        match change {
            ViewPreference::Grid(value) => draft.display.grid_visible = value,
            ViewPreference::InterfaceZoom(value) => draft.display.interface_zoom_percent = value,
            ViewPreference::EngravingAreas(value) => draft.display.engraving_areas = value,
            ViewPreference::FileFills(value) => draft.display.file_fills = value,
            ViewPreference::Snap(_) | ViewPreference::SnapSettings(_) => unreachable!(),
            ViewPreference::Theme(value) => draft.display.theme = value,
            ViewPreference::Language(value) => draft.display.language = value,
            ViewPreference::PreparationHeight(value) => draft.panels.preparation_height = value,
        }
        if draft == self.preferences {
            return true;
        }
        if let Err(error) =
            crate::preferences::save_preferences_atomic(&self.preferences_path, &draft)
        {
            self.quick_view_error = Some(error);
            self.notice = super::localization::text(ctx, "view.preferences_failed");
            return false;
        }
        self.preferences = draft;
        self.grid = self.preferences.display.grid_visible;
        self.snap = self.doc.snapping.enabled;
        if matches!(
            change,
            ViewPreference::Theme(_) | ViewPreference::Language(_)
        ) {
            super::ui::apply_visual_preferences(ctx, &self.preferences);
        }
        self.quick_view_error = None;
        self.notice = super::localization::text(ctx, "settings_saved");
        true
    }

    pub(super) fn view_preference_feedback(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if let Some(error) = &self.quick_view_error {
            ui.separator();
            let key = if matches!(error, PreferenceError::ExistingFileInvalid(_)) {
                "view.preferences_damaged"
            } else {
                "view.preferences_failed"
            };
            ui.set_max_width(380.);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(super::localization::text(ctx, key))
                        .color(ui.visuals().error_fg_color),
                )
                .wrap(),
            );
            ui.collapsing(
                super::localization::text(ctx, "view.preferences_details"),
                |ui| {
                    ui.add(egui::Label::new(error.to_string()).wrap());
                },
            );
            if ui
                .button(super::localization::text(ctx, "settings"))
                .clicked()
            {
                self.open_settings_editor();
                ui.close_menu();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::localization::{locale, UiLocale};

    #[test]
    fn document_snap_roundtrip_undo_and_defaults_are_independent() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("defaults.json");
        let defaults = app.preferences.clone();
        let original = app.doc.clone();
        let snapping = crate::snap_settings::SnapPreferences {
            enabled: !original.snapping.enabled,
            grid: true,
            grid_step_mm: 2.5,
            rotation_angles: true,
            rotation_alignment: true,
            rotation_step_degrees: 30,
            ..original.snapping.clone()
        };
        assert!(app.change_view_preference(&ctx, ViewPreference::SnapSettings(snapping.clone())));
        assert!(app.dirty());
        assert_eq!(app.preferences, defaults);
        assert!(!app.preferences_path.exists());
        assert_eq!(app.doc.objects, original.objects);
        app.undo_action();
        assert_eq!(app.doc, original);
        assert_eq!(app.snap, original.snapping.enabled);
        assert!(!app.dirty());
        app.redo_action();
        assert_eq!(app.doc.snapping, snapping);
        assert_eq!(app.snap, snapping.enabled);
        let path = directory.path().join("file.spark");
        let cancel = AtomicBool::new(false);
        crate::project_storage::save(&app.doc, &path, None, &cancel).unwrap();
        let loaded = crate::project_storage::load(&path, &cancel).unwrap();
        assert_eq!(loaded.document.snapping, snapping);
        app.preferences.snapping.grid_step_mm = 9.;
        let new_file = super::super::project_integration::new_project_document(&app.preferences);
        assert_eq!(new_file.snapping.grid_step_mm, 9.);
        app.adopt_project(new_file, None);
        assert_eq!(app.doc.snapping.grid_step_mm, 9.);
        app.adopt_project(loaded.document, Some(loaded.source));
        assert_eq!(app.doc.snapping, snapping);
        assert!(!app.dirty());
        let recovered: Document =
            serde_json::from_slice(&serde_json::to_vec(&app.doc).unwrap()).unwrap();
        assert_eq!(recovered.snapping, snapping);
        let before = app.doc.clone();
        let invalid = crate::snap_settings::SnapPreferences {
            grid_step_mm: f64::NAN,
            ..snapping
        };
        assert!(!app.change_view_preference(&ctx, ViewPreference::SnapSettings(invalid)));
        assert_eq!(app.doc, before);
    }

    #[test]
    fn legacy_snap_defaults_are_captured_once_at_adoption() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.preferences.snapping.grid_step_mm = 3.;
        let mut legacy = Document::default();
        legacy.version = 27;
        let mut json = serde_json::to_value(&legacy).unwrap();
        json.as_object_mut().unwrap().remove("snapping");
        let legacy: Document = serde_json::from_value(json).unwrap();
        app.adopt_project(legacy, None);
        assert_eq!(app.doc.snapping.grid_step_mm, 3.);
        assert!(!app.dirty());
        assert!(app.doc.requires_save_as());
        let mut current = serde_json::to_value(Document::default()).unwrap();
        current.as_object_mut().unwrap().remove("snapping");
        let invalid: Document = serde_json::from_value(current).unwrap();
        assert!(
            invalid.validate().is_err(),
            "Current schema must not silently lose file settings"
        );
        app.preferences.snapping.grid_step_mm = 7.;
        assert_eq!(app.doc.snapping.grid_step_mm, 3.);
        let recovered: Document =
            serde_json::from_slice(&serde_json::to_vec(&app.doc).unwrap()).unwrap();
        app.adopt_project(recovered, None);
        assert_eq!(
            app.doc.snapping.grid_step_mm, 3.,
            "Recovery retains captured legacy choices after defaults change"
        );
        let canonical = app.doc.canonical_container_copy().unwrap();
        app.adopt_project(canonical, None);
        assert_eq!(app.doc.snapping.grid_step_mm, 3.);
    }

    #[test]
    fn quick_changes_persist_and_preserve_document_camera_and_panel_state() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("settings.json");
        let document = app.doc.clone();
        let revision = app.revision;
        app.zoom = 3.125;
        app.offset = Vec2::new(-42., 17.);
        let prepared =
            crate::preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
        let retained_plan = Arc::clone(&prepared.plan);
        app.preview = Some(prepared);
        app.preview_revision = Some(app.revision);
        app.preview_time = 123.5;
        let panel = Rect::from_min_size(Pos2::new(1200., 140.), Vec2::new(380., 700.));
        ctx.data_mut(|data| {
            data.insert_persisted(
                egui::Id::new("sparkline-sidebar"),
                egui::containers::panel::PanelState { rect: panel },
            )
        });
        for change in [
            ViewPreference::Theme(ThemePreference::Dark),
            ViewPreference::Language(LanguagePreference::Italian),
            ViewPreference::Grid(false),
        ] {
            assert!(app.change_view_preference(&ctx, change));
            let loaded = crate::preferences::load_preferences(&app.preferences_path);
            assert!(loaded.warning.is_none());
            assert_eq!(loaded.preferences, app.preferences);
        }
        assert!(Arc::ptr_eq(
            &app.preview.as_ref().unwrap().plan,
            &retained_plan
        ));
        assert_eq!(app.preview_revision, Some(revision));
        assert_eq!(locale(&ctx), UiLocale::Italian);
        assert!(ctx.style().visuals.dark_mode);
        assert!(!app.grid);
        assert_eq!(app.snap, app.doc.snapping.enabled);
        assert_eq!(app.doc, document);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            (app.zoom, app.offset, app.preview_time),
            (3.125, Vec2::new(-42., 17.), 123.5)
        );
        assert_eq!(
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-sidebar"))
                .unwrap()
                .rect,
            panel
        );
        assert!(app.change_view_preference(&ctx, ViewPreference::Theme(ThemePreference::System)));
        assert_eq!(
            ctx.options(|options| options.theme_preference),
            egui::ThemePreference::System
        );
        assert!(
            app.change_view_preference(&ctx, ViewPreference::Language(LanguagePreference::System))
        );
        assert_eq!(locale(&ctx), super::super::localization::system_locale());
    }

    #[test]
    fn corrupt_file_and_io_rejection_do_not_change_live_or_saved_values() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("settings.json");
        let old = app.preferences.clone();
        let old_locale = locale(&ctx);
        let old_dark = ctx.style().visuals.dark_mode;
        std::fs::write(&app.preferences_path, b"damaged settings").unwrap();
        assert!(!app.change_view_preference(&ctx, ViewPreference::Theme(ThemePreference::Dark)));
        assert!(matches!(
            app.quick_view_error,
            Some(PreferenceError::ExistingFileInvalid(_))
        ));
        assert_eq!(
            std::fs::read(&app.preferences_path).unwrap(),
            b"damaged settings"
        );
        assert_eq!(app.preferences, old);
        assert_eq!(locale(&ctx), old_locale);
        assert_eq!(ctx.style().visuals.dark_mode, old_dark);
        let parent = directory.path().join("file-not-folder");
        std::fs::write(&parent, b"preserve").unwrap();
        app.preferences_path = parent.join("settings.json");
        assert!(!app.change_view_preference(&ctx, ViewPreference::Grid(!old.display.grid_visible)));
        assert_eq!(app.preferences, old);
        assert_eq!(app.grid, old.display.grid_visible);
        assert_eq!(std::fs::read(parent).unwrap(), b"preserve");
        app.preferences_path = directory.path().join("valid.json");
        assert!(
            app.change_view_preference(&ctx, ViewPreference::Language(LanguagePreference::Italian))
        );
        assert!(app.quick_view_error.is_none());
    }

    #[test]
    fn unchanged_quick_preference_does_not_create_a_file() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("absent.json");
        assert!(app.change_view_preference(&ctx, ViewPreference::Grid(app.grid)));
        assert!(!app.preferences_path.exists());
    }
}
