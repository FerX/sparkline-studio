//! Native application admission and publication for background project I/O.
use super::project_io::{Continuation, OpenPurpose, ProjectIoEvent};
use super::*;

pub(super) fn new_project_document(preferences: &crate::preferences::Preferences) -> Document {
    let mut document = Document::default();
    let key = crate::palette::PaletteKey::Gray;
    document.layers[0].palette_key = Some(key);
    document.layers[0].name = key.stable_name().into();
    document.layers[0].color = key.display_rgb();
    document.pages[0].size = preferences.creation.new_project_page_size_mm;
    document.snapping = preferences.snapping.clone();
    document
}

pub(super) fn save_shortcut(ctx: &egui::Context) -> Option<bool> {
    if ctx.input_mut(|input| {
        input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::S)
    }) {
        Some(true)
    } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::S)) {
        Some(false)
    } else {
        None
    }
}

impl Studio {
    /// Adopt only a verified receipt for the still-current document revision.
    pub(super) fn adopt_current_project_save(
        &mut self,
        ctx: &egui::Context,
        receipt: crate::project_storage::SaveReceipt,
    ) {
        let previous_scope = self.chat_scope();
        if self.doc != receipt.document {
            self.end_live_shape();
        }
        self.doc = receipt.document;
        self.geometry_reads.borrow_mut().clear();
        self.saved = self.doc.clone();
        self.path = Some(receipt.source.path.clone());
        if previous_scope != self.chat_scope() {
            self.bind_saved_chats(&previous_scope);
        }
        self.recent.record(receipt.source.path.clone());
        self.project_source = Some(receipt.source);
        self.unsaved_origin = false;
        self.recovery
            .acknowledge_saved(self.revision, recovery_integration::unix_ms_now());
        self.notice = localization::counted(ctx, "project.saved", receipt.unique_assets);
    }

    pub(super) fn cancel_pending_project_open(&mut self) {
        if matches!(
            self.project_io.status(),
            project_io::ProjectIoStatus::Opening { .. }
        ) {
            self.project_io.cancel();
        }
    }

    pub(super) fn save(&mut self, save_as: bool) -> bool {
        if self.live_shape_blocks_output() {
            return false;
        }
        let continuation = self.pending.as_deref().and_then(|action| match action {
            "quit" => Some(Continuation::Quit),
            "new" => Some(Continuation::New),
            "open" => Some(Continuation::ChooseOpen),
            "open-recent" => Some(Continuation::OpenRecent),
            _ => None,
        });
        if self.job_transfer.is_some()
            || self.project_io.is_busy()
            || self.chat.file_pending.is_some()
        {
            if let Some(next) = continuation {
                self.project_io
                    .continue_after_current_save(self.revision, next);
            }
            self.notice = self.notice_text("project.notice.operation_busy");
            return false;
        }
        if self.machine_busy() && (!self.running_design_job() || continuation.is_some()) {
            self.notice = self.notice_text("project.notice.stop_machine_before_save");
            return false;
        }
        if self.save_blocked_by_editor() {
            self.notice = self.notice_text("project.notice.close_editor_before_save");
            return false;
        }
        self.cancel_drag();
        self.finish_edit();
        if let Err(error) = crate::linked_artwork::require_document_fresh(&self.doc) {
            self.fail_notice("project.notice.linked_artwork_not_ready", error);
            return false;
        }
        // An older-schema project is upgraded in place: the verified atomic
        // replacement is the only protection, by operator decision (726).
        let target = if !save_as && self.path.is_some() {
            self.path.clone()
        } else {
            rfd::FileDialog::new()
                .add_filter(self.notice_text("file_filter.project"), &["spark"])
                .set_file_name(if self.unsaved_origin {
                    self.doc.name.as_str()
                } else {
                    "Untitled"
                })
                .save_file()
        };
        if let Some(target) = target {
            if self.preferences.display.save_page_views {
                if let Some(frame) = self.visible_workspace().active() {
                    self.remember_page_view(frame);
                }
            }
            self.project_io.request_save_with_metadata(
                self.doc.clone(),
                self.revision,
                target,
                self.project_metadata(),
                self.project_source
                    .as_ref()
                    .map(crate::project_storage::ProjectSource::baseline),
                continuation,
            );
            self.notice = self.notice_text("project.notice.saving");
        }
        // Queuing I/O is not successful persistence. Continuations run only
        // after a same-revision SavedCurrent event.
        false
    }

    fn save_blocked_by_editor(&self) -> bool {
        self.copy_editor.is_some()
            || self.path_editing_editor.is_some()
            || self.variable_text_editor.is_some()
            || self.text_path_editor.is_some()
            || self.calibration_editor.is_some()
            || self.box_editor.is_some()
            || self.carton_editor.is_some()
            || self.poly_editor.is_some()
            || self.reference_sheet_viewer.is_some()
            || self.nesting_editor.is_some()
            || self.modifier.is_some()
            || self.text_editor.is_some()
            || self.effect_editor.is_some()
            || self.image_editor.is_some()
            || self.code_editor.is_some()
            || self.node_editor.is_some()
    }

    pub(super) fn cancel_pending_project_action(&mut self, ctx: &egui::Context) {
        self.project_io.cancel();
        if self.pending.as_deref() == Some("quit") {
            self.cancel_close_request();
        }
        self.pending = None;
        self.pending_recent = None;
        ctx.request_repaint();
    }

    pub(super) fn pending_project_modal(&mut self, ctx: &egui::Context) {
        let Some(action) = self.pending.clone() else {
            return;
        };
        let conflict = action == "save-conflict";
        let title = localization::text(
            ctx,
            if conflict {
                "project.notice.external_change"
            } else {
                "project.unsaved_title"
            },
        );
        let blocked = self.save_blocked_by_editor();
        let review = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("pending-project-review"),
            &title,
            |ui| {
                ui.set_max_width(480.);
                ui.heading(&title);
                if conflict {
                    ui.label(localization::text(ctx, "project.notice.external_detail"));
                    ui.horizontal(|ui| {
                        if ui.button(localization::text(ctx, "cancel")).clicked() {
                            self.cancel_pending_project_action(ctx);
                        } else if ui
                            .add_enabled(
                                !blocked && !self.project_io.is_busy(),
                                egui::Button::new(localization::text(ctx, "save_as")),
                            )
                            .clicked()
                        {
                            self.cancel_pending_project_action(ctx);
                            self.save(true);
                        }
                    });
                    return;
                }
                ui.label(localization::text(ctx, "project.unsaved_prompt"));
                if blocked {
                    ui.label(localization::text(
                        ctx,
                        "project.notice.close_editor_before_save",
                    ));
                }
                ui.horizontal(|ui| {
                    let cancel = ui.button(localization::text(ctx, "cancel"));
                    let discard = ui.add_enabled(
                        !self.project_io.is_busy(),
                        egui::Button::new(localization::text(ctx, "project.discard_changes")),
                    );
                    let save = ui
                        .add_enabled(!blocked, egui::Button::new(localization::text(ctx, "save")));
                    if cancel.clicked() {
                        self.cancel_pending_project_action(ctx);
                    } else if discard.clicked() {
                        self.pending = None;
                        ctx.request_repaint();
                        if action == "quit" {
                            if !self.begin_air_quit(ctx, true) {
                                self.continue_quit_after_air(ctx, true);
                            }
                        } else {
                            self.perform(&action);
                        }
                    } else if save.clicked() {
                        self.save(false);
                    }
                });
            },
        );
        ctx.move_to_top(review.response.layer_id);
    }

    pub(super) fn request(&mut self, action: &str) {
        if self.live_shape_blocks_output() {
            return;
        }
        if self.job_transfer.is_some()
            || self.project_io.is_busy()
            || self.chat.file_pending.is_some()
        {
            self.notice = self.notice_text("project.notice.operation_busy");
            return;
        }
        self.finish_edit();
        if self.dirty() {
            self.pending = Some(action.into());
        } else {
            self.perform(action);
        }
    }

    pub(super) fn perform(&mut self, action: &str) {
        if self.job_transfer.is_some()
            || self.project_io.is_busy()
            || self.chat.file_pending.is_some()
            || self.machine_busy()
        {
            self.notice = self.notice_text("project.notice.finish_before_replace");
            return;
        }
        match action {
            "quit" => {}
            "new" => self.adopt_project(new_project_document(&self.preferences), None),
            "demo" => self.adopt_project(Document::demo(), None),
            "open-recent" => {
                if let Some(path) = self.pending_recent.take() {
                    self.request_project_file(path, OpenPurpose::Recent);
                }
            }
            _ => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        self.notice_text("project.file_filter"),
                        &["spark", "lbrn", "lbrn2"],
                    )
                    .pick_file()
                {
                    self.request_project_file(path, OpenPurpose::User);
                }
            }
        }
    }

    pub(super) fn adopt_project(
        &mut self,
        document: Document,
        source: Option<crate::project_storage::ProjectSource>,
    ) {
        if let Some(source) = &source {
            self.recent.record(source.path.clone());
        }
        self.adopt_project_state(document, source);
        self.unsaved_origin = false;
        self.recovery
            .adopt_clean_after_success(self.revision, recovery_integration::unix_ms_now());
    }

    pub(super) fn adopt_imported_project(&mut self, document: Document) {
        self.adopt_project_state(document, None);
        // Replacement is intentional, but the converted document has never been
        // saved natively. Save, Quit and recovery must all see it as dirty.
        self.unsaved_origin = true;
        self.recovery
            .adopt_imported_after_success(self.revision, recovery_integration::unix_ms_now());
    }

    pub(super) fn adopt_recovered_project(
        &mut self,
        ctx: &egui::Context,
        recovered: recovery_integration::RecoveredDocument,
    ) {
        let recovery_integration::RecoveredDocument { document, origin } = recovered;
        self.adopt_project_state(document, None);
        self.unsaved_origin = true;
        self.recovery.adopt_recovered_after_success(
            origin,
            self.revision,
            recovery_integration::unix_ms_now(),
        );
        self.notice = localization::text(ctx, "recovery.recovered");
    }

    fn adopt_project_state(
        &mut self,
        document: Document,
        source: Option<crate::project_storage::ProjectSource>,
    ) {
        self.project_io.cancel();
        self.project_epoch = self
            .project_epoch
            .checked_add(1)
            .expect("Project epoch exhausted");
        self.cancel_file_import();
        self.group_scope = None;
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::Measure);
        self.measure_editor = None;
        self.editing_pool = None;
        self.rotation_pivot = Default::default();
        let mut document = document;
        if document.snapping.inherited_defaults {
            document.snapping = self.preferences.snapping.clone();
        }
        self.snap = document.snapping.enabled;
        self.doc = document;
        self.page_views.clear();
        self.page_focus = Default::default();
        // Page, group and object IDs are local to the project. Drop the
        // previous filter, outline and pending worker before reusing them.
        self.tree = Default::default();
        self.geometry_reads.borrow_mut().clear();
        self.saved = self.doc.clone();
        self.path = source.as_ref().map(|source| source.path.clone());
        self.project_source = source;
        self.restore_page_metadata();
        self.history = History::default();
        self.select_single(None);
        self.textures.clear();
        self.fit = true;
        self.changed();
        self.chat.reset_document();
        self.queue_link_resolution();
        self.tool = Tool::Select;
        self.notice = localization::text_for(
            localization::locale_for_preference(self.preferences.display.language),
            "project.ready",
        );
    }

    pub(super) fn poll_project_io(&mut self, ctx: &egui::Context) {
        for event in self.project_io.poll(self.revision) {
            match event {
                ProjectIoEvent::LbrnReady {
                    path,
                    prepared,
                    revision,
                    epoch,
                } => {
                    if self.adopt_lbrn_result(*prepared, revision, epoch) {
                        self.recent.record(path);
                    }
                }
                ProjectIoEvent::Loaded { loaded, purpose } => {
                    if self.machine_busy() {
                        self.notice = self.notice_text("project.notice.open_discarded_machine");
                    } else {
                        self.adopt_project(loaded.document, Some(loaded.source));
                        if self.doc.layers.iter().any(|layer| {
                            layer.is_processing_output()
                                && layer.program.stages().iter().any(|stage| {
                                    stage.enabled
                                        && stage.recipe.mode == crate::document::LayerMode::Fill
                                        && stage.recipe.fill.method
                                            == crate::fill::FillMethod::Offset
                                })
                        }) {
                            self.notice =
                                localization::text(ctx, "project.review_concentric_holes");
                        } else if purpose == OpenPurpose::Startup {
                            self.notice = localization::text(ctx, "project.reopened");
                        }
                    }
                }
                ProjectIoEvent::SavedCurrent {
                    receipt,
                    continuation,
                } => {
                    self.adopt_current_project_save(ctx, receipt);
                    self.pending = None;
                    match continuation {
                        Some(Continuation::Quit) => {
                            if !self.begin_air_quit(ctx, false) {
                                self.continue_quit_after_air(ctx, false);
                            }
                        }
                        Some(Continuation::New) => self.perform("new"),
                        Some(Continuation::ChooseOpen) => self.perform("open"),
                        Some(Continuation::OpenRecent) => self.perform("open-recent"),
                        None => {}
                    }
                }
                ProjectIoEvent::SavedStale {
                    receipt,
                    snapshot_revision,
                    current_revision,
                } => {
                    self.recent.record(receipt.source.path.clone());
                    self.notice = self.notice_with(
                        "project.notice.saved_stale",
                        &[
                            ("saved_revision", snapshot_revision.to_string()),
                            (
                                "file",
                                receipt
                                    .source
                                    .path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                            ),
                            ("current_revision", current_revision.to_string()),
                        ],
                    );
                    if let Some(source) = self
                        .project_source
                        .as_mut()
                        .filter(|s| s.path == receipt.source.path)
                    {
                        source.disk_sha256 = receipt.source.disk_sha256;
                    }
                    // The captured file is valid, but a stale result cannot switch
                    // the live source or clear a newer draft's migration protection.
                }
                ProjectIoEvent::LoadDiscarded {
                    path,
                    requested_revision,
                    current_revision,
                } => {
                    self.notice = self.notice_with(
                        "project.notice.open_discarded_stale",
                        &[
                            (
                                "file",
                                path.file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                            ),
                            ("requested_revision", requested_revision.to_string()),
                            ("current_revision", current_revision.to_string()),
                        ],
                    );
                }
                ProjectIoEvent::Cancelled { operation } => {
                    self.notice = self.notice_text(match operation {
                        project_io::ProjectIoOperation::Open => "project.notice.open_cancelled",
                        project_io::ProjectIoOperation::Save => "project.notice.save_cancelled",
                    });
                }
                ProjectIoEvent::RecentFailed {
                    path,
                    reason,
                    message,
                } => self.report_recent_failure(&path, reason, message),
                ProjectIoEvent::Failed {
                    operation: project_io::ProjectIoOperation::Save,
                    message,
                } if message == crate::project_storage::EXTERNAL_CHANGE => {
                    self.cancel_pending_project_action(ctx);
                    if !self.machine_busy() {
                        self.pending = Some("save-conflict".into());
                    }
                    self.fail_notice(
                        "project.notice.external_change",
                        self.notice_text("project.notice.external_detail"),
                    );
                }
                ProjectIoEvent::Failed { operation, message } => {
                    self.fail_notice(
                        match operation {
                            project_io::ProjectIoOperation::Open => "project.notice.open_failed",
                            project_io::ProjectIoOperation::Save => "project.notice.save_failed",
                        },
                        message,
                    );
                }
            }
        }
        if self.job_transfer.is_some()
            || self.project_io.is_busy()
            || self.chat.file_pending.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    fn path(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "sparkline-project-integration-{}-{}-{tag}.spark",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }
    fn drain(studio: &mut Studio, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while studio.project_io.is_busy() {
            studio.poll_project_io(ctx);
            assert!(Instant::now() < deadline, "project worker did not return");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn quality868_external_edits_and_deletion_leave_dirty_draft_and_no_continuation() {
        use crate::project_storage::{load, save};
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shared.spark");
        let copy = dir.path().join("copy.spark");
        let cancel = AtomicBool::new(false);
        let mut app = Studio::initialize(&ctx, false, None);
        let mut initial = Document::default();
        initial.name = "alpha".into();
        save(&initial, &file, None, &cancel).unwrap();
        let loaded = load(&file, &cancel).unwrap();
        app.adopt_project(loaded.document, Some(loaded.source));
        let size = std::fs::metadata(&file).unwrap().len();
        let mut other = initial.clone();
        other.name = "bravo".into();
        save(&other, &file, None, &cancel).unwrap();
        let external = std::fs::read(&file).unwrap();
        assert_eq!(size, external.len() as u64);
        app.doc.name = "local".into();
        app.changed();
        let draft = app.doc.clone();
        app.pending = Some("new".into());
        app.save(false);
        drain(&mut app, &ctx);
        assert_eq!(std::fs::read(&file).unwrap(), external);
        assert_eq!(app.doc, draft);
        assert!(app.dirty());
        assert_eq!(
            app.notice,
            app.notice_text("project.notice.external_change")
        );
        assert_eq!(app.pending.as_deref(), Some("save-conflict"));
        app.cancel_pending_project_action(&ctx);
        #[cfg(unix)]
        {
            let alias = dir.path().join("alias");
            std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
            app.project_io.request_save(
                app.doc.clone(),
                app.revision,
                alias.join("shared.spark"),
                app.project_source.clone(),
                None,
            );
            drain(&mut app, &ctx);
            assert_eq!(std::fs::read(&file).unwrap(), external);
            assert!(app.dirty());
            assert_eq!(app.pending.as_deref(), Some("save-conflict"));
            app.cancel_pending_project_action(&ctx);
        }
        std::fs::remove_file(&file).unwrap();
        app.save(false);
        drain(&mut app, &ctx);
        assert!(!file.exists() && app.dirty());
        assert_eq!(app.doc, draft);
        assert_eq!(app.pending.as_deref(), Some("save-conflict"));
        app.cancel_pending_project_action(&ctx);
        app.project_io.request_save(
            app.doc.clone(),
            app.revision,
            copy.clone(),
            app.project_source.clone(),
            None,
        );
        drain(&mut app, &ctx);
        assert_eq!(load(&copy, &cancel).unwrap().document, draft);
        assert!(!app.dirty());
    }

    #[test]
    fn quality868_current_and_stale_saves_refresh_only_the_written_baseline() {
        use crate::project_storage::{load, save};
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("roundtrip.spark");
        let cancel = AtomicBool::new(false);
        let mut app = Studio::initialize(&ctx, false, None);
        save(&Document::default(), &file, None, &cancel).unwrap();
        let loaded = load(&file, &cancel).unwrap();
        app.adopt_project(loaded.document, Some(loaded.source));
        app.doc.name = "first".into();
        app.changed();
        app.save(false);
        drain(&mut app, &ctx);
        assert!(!app.dirty());
        app.doc.name = "second".into();
        app.changed();
        app.save(false);
        app.doc.name = "third".into();
        app.changed();
        drain(&mut app, &ctx);
        assert!(app.dirty());
        assert_eq!(app.doc.name, "third");
        assert_eq!(load(&file, &cancel).unwrap().document.name, "second");
        app.save(false);
        drain(&mut app, &ctx);
        assert_eq!(load(&file, &cancel).unwrap().document.name, "third");
        assert!(!app.dirty());
        app.doc.name = "fourth".into();
        app.changed();
        save(&Document::default(), &file, None, &cancel).unwrap();
        app.save(false);
        drain(&mut app, &ctx);
        assert!(app.dirty());
        assert_eq!(load(&file, &cancel).unwrap().document, Document::default());
    }

    #[test]
    fn save_as_shortcut_is_not_consumed_as_save() {
        let ctx = egui::Context::default();
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let mut action = None;
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| action = save_shortcut(ctx),
        );
        assert_eq!(action, Some(true));
    }

    #[test]
    fn edited_save_as_preserves_live_source_and_dirty_state_without_continuing() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio
            .doc
            .add("Before", Geometry::Rectangle, [1., 1.], [10., 10.]);
        studio.changed();
        let old = studio.doc.clone();
        let baseline = studio.saved.clone();
        let target = path("stale");
        studio.pending = Some("new".into());
        studio.project_io.request_save(
            old.clone(),
            studio.revision,
            target.clone(),
            None,
            Some(Continuation::New),
        );
        studio
            .doc
            .add("After", Geometry::Rectangle, [20., 20.], [10., 10.]);
        studio.changed();
        drain(&mut studio, &ctx);
        assert_eq!(studio.doc.objects.len(), 2);
        assert_eq!(studio.saved, baseline);
        assert!(studio.dirty());
        assert!(studio.path.is_none());
        assert!(studio.project_source.is_none());
        assert_eq!(studio.pending.as_deref(), Some("new"));
        assert_eq!(
            crate::project_storage::load(&target, &AtomicBool::new(false))
                .unwrap()
                .document,
            old
        );
        std::fs::remove_file(target).unwrap();
    }
    #[test]
    fn stale_migration_save_as_keeps_original_source_protected() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let mut legacy = Document::default();
        legacy.version = 3;
        let original = path("protected-original");
        let source = crate::project_storage::ProjectSource {
            metadata: Default::default(),
            path: original.clone(),
            format: crate::project_storage::ProjectFormat::LegacyJson(3),
            disk_sha256: [0; 32],
        };
        studio.adopt_project(legacy, Some(source.clone()));
        let baseline = studio.saved.clone();
        let target = path("protected-copy");
        studio.project_io.request_save(
            studio.doc.clone(),
            studio.revision,
            target.clone(),
            Some(source.clone()),
            None,
        );
        studio
            .doc
            .add("Newer", Geometry::Rectangle, [1., 1.], [10., 10.]);
        studio.changed();
        drain(&mut studio, &ctx);
        assert!(studio.doc.requires_save_as());
        assert!(studio.dirty());
        assert_eq!(studio.path, Some(original));
        assert_eq!(studio.project_source, Some(source));
        assert_eq!(studio.saved, baseline);
        let saved = crate::project_storage::load(&target, &AtomicBool::new(false)).unwrap();
        assert!(!saved.document.requires_save_as());
        assert!(saved.document.objects.is_empty());
        std::fs::remove_file(target).unwrap();
    }

    #[test]
    fn save_upgrades_an_opened_older_schema_project_in_place_without_asking() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let original = path("older-schema-in-place");
        let mut older = Document::default();
        older.version = crate::document::CURRENT_VERSION - 1;
        let receipt =
            crate::project_storage::save(&older, &original, None, &AtomicBool::new(false)).unwrap();
        let source = crate::project_storage::ProjectSource {
            metadata: Default::default(),
            path: original.clone(),
            format: crate::project_storage::ProjectFormat::Container5Legacy(older.version),
            disk_sha256: receipt.source.disk_sha256,
        };
        studio.adopt_project(older, Some(source));
        assert!(studio.doc.requires_save_as());
        studio
            .doc
            .add("Edited", Geometry::Rectangle, [1., 1.], [10., 10.]);
        studio.changed();
        // A regression would open the native Save As panel here and hang.
        studio.save(false);
        assert!(studio.project_io.is_busy());
        drain(&mut studio, &ctx);
        assert_eq!(studio.path.as_deref(), Some(original.as_path()));
        assert!(!studio.dirty());
        assert!(!studio.doc.requires_save_as());
        assert!(!studio.project_source.as_ref().unwrap().requires_save_as());
        let reopened = crate::project_storage::load(&original, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            reopened.source.format,
            crate::project_storage::ProjectFormat::Container5
        );
        assert_eq!(reopened.document.objects.len(), 1);
        std::fs::remove_file(original).unwrap();
    }

    #[test]
    fn first_current_save_binds_session_chat_but_stale_save_does_not() {
        for stale in [false, true] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            studio
                .doc
                .add("Chat save", Geometry::Rectangle, [1., 1.], [10., 10.]);
            studio.changed();
            let scope = studio.chat_scope();
            studio.chat.conversations[0].scope = scope.clone();
            studio.chat.conversations[0].draft = "Retain this draft".into();
            let target = path(if stale {
                "chat-stale-save"
            } else {
                "chat-current-save"
            });
            studio.project_io.request_save(
                studio.doc.clone(),
                studio.revision,
                target.clone(),
                None,
                None,
            );
            if stale {
                studio.doc.objects[0].name = "Newer operator edit".into();
                studio.changed();
            }
            drain(&mut studio, &ctx);
            assert_eq!(studio.chat.conversations[0].draft, "Retain this draft");
            if stale {
                assert!(studio.path.is_none());
                assert_eq!(studio.chat.conversations[0].scope, scope);
            } else {
                assert_eq!(studio.chat.conversations[0].scope, studio.chat_scope());
                assert!(studio.chat.conversations[0].scope.starts_with("saved-"));
            }
            std::fs::remove_file(target).unwrap();
        }
    }

    #[test]
    fn same_revision_save_adopts_verified_baseline_and_only_then_continues() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio
            .doc
            .add("Saved", Geometry::Rectangle, [1., 1.], [10., 10.]);
        studio.changed();
        let target = path("current");
        studio.pending = Some("new".into());
        studio.project_io.request_save(
            studio.doc.clone(),
            studio.revision,
            target.clone(),
            None,
            Some(Continuation::New),
        );
        drain(&mut studio, &ctx);
        assert!(studio.doc.objects.is_empty());
        assert!(!studio.dirty());
        assert!(studio.pending.is_none());
        assert!(studio.path.is_none());
        assert_eq!(
            crate::project_storage::load(&target, &AtomicBool::new(false))
                .unwrap()
                .document
                .objects
                .len(),
            1
        );
        std::fs::remove_file(target).unwrap();
    }
    #[test]
    fn entering_editor_cancels_startup_open_without_discarding_current_draft() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let target = path("open");
        crate::project_storage::save(&Document::demo(), &target, None, &AtomicBool::new(false))
            .unwrap();
        let before = studio.doc.clone();
        studio
            .project_io
            .request_open(target.clone(), studio.revision, OpenPurpose::Startup);
        studio.begin_editor(EditorKind::Measure);
        drain(&mut studio, &ctx);
        assert_eq!(studio.doc, before);
        assert!(studio.path.is_none());
        std::fs::remove_file(target).unwrap();
    }

    #[test]
    fn stale_save_notice_is_localized_without_changing_data_or_filename() {
        for (language, phrase) in [
            (
                crate::preferences::LanguagePreference::English,
                "still has unsaved changes",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "contiene ancora modifiche non salvate",
            ),
        ] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            studio.preferences.display.language = language;
            studio
                .doc
                .add("Caffè source", Geometry::Rectangle, [1., 1.], [10., 10.]);
            studio.changed();
            let saved_document = studio.doc.clone();
            let target = path("nome-caffè-stale");
            let filename = target.file_name().unwrap().to_string_lossy().into_owned();
            studio.project_io.request_save(
                saved_document.clone(),
                studio.revision,
                target.clone(),
                None,
                None,
            );
            studio
                .doc
                .add("Newer", Geometry::Ellipse, [20., 20.], [5., 5.]);
            studio.changed();
            let live_document = studio.doc.clone();

            drain(&mut studio, &ctx);

            assert!(studio.notice.contains(phrase), "{}", studio.notice);
            assert!(studio.notice.contains(&filename), "{}", studio.notice);
            assert_eq!(studio.doc, live_document);
            assert_eq!(
                crate::project_storage::load(&target, &AtomicBool::new(false))
                    .unwrap()
                    .document,
                saved_document
            );
            std::fs::remove_file(target).unwrap();
        }
    }
}

#[cfg(test)]
mod creation_default_tests {
    use super::*;

    #[test]
    fn new_project_uses_exact_creation_defaults_without_rewriting_existing_work() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let existing = app.doc.clone();
        app.preferences.creation.new_project_page_size_mm = [640.1234567, 480.7654321];
        app.preferences.display.decimal_places = 0;
        assert_eq!(app.doc, existing);
        app.perform("new");
        assert_eq!(app.doc.page_size(), [640.1234567, 480.7654321]);
        assert!(app.doc.objects.is_empty());
        assert!(!app.dirty());
        assert_eq!(app.saved, app.doc);
        assert_eq!(existing.objects.len(), 4);
    }
}

#[cfg(test)]
mod palette_starter_tests {
    use super::*;
    #[test]
    fn new_projects_and_jobs_use_standard_zero_without_migrating_stored_layers() {
        let preferences = crate::preferences::Preferences::default();
        let mut document = new_project_document(&preferences);
        let initial = document.layers[0].clone();
        assert_eq!(initial.palette_key, Some(crate::palette::PaletteKey::Gray));
        assert_eq!(initial.palette_label(), "00");
        let id = document
            .add_layer(
                "Existing custom",
                [9, 48, 91],
                crate::document::LayerMode::Line,
                1234.,
                27.,
            )
            .unwrap();
        let old = document
            .layers
            .iter()
            .find(|layer| layer.id == id)
            .unwrap()
            .clone();
        let job = document.add_job("Second").unwrap();
        let starter = document
            .layers
            .iter()
            .find(|layer| layer.job_id == job)
            .unwrap();
        assert_eq!(starter.palette_key, initial.palette_key);
        assert_eq!(starter.color, initial.color);
        assert_eq!(
            document.layers.iter().find(|layer| layer.id == id).unwrap(),
            &old
        );
        document.validate().unwrap();
    }
}
