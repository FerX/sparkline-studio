//! Session editing owner, separate from the active Page used for processing.
use super::*;
use crate::document::{ArtworkLocation, JobId, Object};

impl Studio {
    pub(super) fn editing_location(&self) -> ArtworkLocation {
        self.editing_pool
            .filter(|job| *job == self.doc.active_job && self.doc.jobs.iter().any(|j| j.id == *job))
            .map_or(
                ArtworkLocation::Page(self.doc.active_page),
                |unplaced_job| ArtworkLocation::Unplaced { unplaced_job },
            )
    }

    pub(super) fn editable_objects(&self) -> impl DoubleEndedIterator<Item = &Object> + Clone {
        self.doc.objects_at(self.editing_location())
    }

    /// Cancel all owner-bound drafts before changing the frame, retaining camera.
    pub(super) fn settle_editing_context(&mut self) {
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::Measure);
        self.measure_editor = None;
        self.workspace_dialog = None;
        self.rotation_pivot = Default::default();
        self.new_editor_epoch();
        self.select_single(None);
    }

    /// Navigation invalidates drafts, but a pending dependency refresh must finish
    /// against the new immutable document snapshot rather than be stranded stale.
    pub(super) fn editing_context_changed(&mut self) {
        let pending_links = self.link_resolution_job.is_some();
        self.changed();
        if pending_links {
            self.queue_link_resolution();
        }
    }

    pub(super) fn return_to_page_editing(&mut self) {
        if self.editing_pool.take().is_some() {
            self.settle_editing_context();
            self.editing_context_changed();
        }
    }

    pub(super) fn activate_unplaced(&mut self, job: JobId) -> Result<(), String> {
        if self.editing_location() == (ArtworkLocation::Unplaced { unplaced_job: job }) {
            return Ok(());
        }
        let page = self
            .doc
            .pages
            .iter()
            .find(|page| page.job_id == job && page.id == self.doc.active_page)
            .or_else(|| self.doc.pages.iter().find(|page| page.job_id == job))
            .map(|page| page.id)
            .ok_or("Job does not exist or has no Page")?;
        self.settle_editing_context();
        self.doc.set_active_page(page)?;
        let _ = self.saved.set_active_page(page);
        self.editing_pool = Some(job);
        self.editing_context_changed();
        self.fit = false;
        self.notice = super::localization::text_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            "unplaced.context_help",
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ArtworkCommand;

    fn pool_fixture() -> (Studio, egui::Context, u64) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.pages[0].origin = [-37.25, 215.125];
        let id = app.doc.add(
            "Pool rectangle",
            Geometry::Rectangle,
            [35., 45.],
            [60., 30.],
        );
        app.doc.move_objects_to_unplaced(&[id]).unwrap();
        app.saved = app.doc.clone();
        (app, ctx, id)
    }

    #[test]
    fn editing_context_changes_frame_not_artwork_camera_or_processing_target() {
        let (mut app, _, id) = pool_fixture();
        let exact = app.doc.clone();
        let camera = (app.zoom, app.offset);
        let page = app.doc.active_page;
        app.activate_unplaced(app.doc.active_job).unwrap();
        assert_eq!(app.doc, exact);
        assert_eq!(app.doc.active_page, page);
        assert_eq!((app.zoom, app.offset), camera);
        assert_eq!(app.editable_objects().next().unwrap().id, id);
        assert_eq!(app.doc.active_objects().count(), 0);
        assert!(!app.dirty());
        let rect = Rect::from_min_size(Pos2::new(20., 40.), Vec2::new(900., 600.));
        let point = [-2.25, 260.125];
        let screen = app.screen(point, rect);
        let back = app.world(screen, rect);
        assert!((back[0] - point[0]).abs() < 1e-5);
        assert!((back[1] - point[1]).abs() < 1e-5);
        assert_eq!(app.hit([25., 275.]), Some(id));
        assert_eq!(
            app.position_display_offset(app.editing_location()),
            [0., 0.]
        );
        assert!(app.history.undo.is_empty());
        app.return_to_page_editing();
        assert_eq!(app.doc, exact);
        assert_eq!(app.editable_objects().count(), 0);
    }

    #[test]
    fn pool_transforms_duplicate_history_and_pivot_use_owner_coordinates() {
        let (mut app, _, id) = pool_fixture();
        app.activate_unplaced(app.doc.active_job).unwrap();
        app.select_single(Some(id));
        let original = app.doc.clone();
        assert_eq!(app.selected_ids(), vec![id]);
        let pivot = app.rotation_context().unwrap().pivot;
        assert_eq!(pivot, [27.75, 275.125]);
        app.apply_artwork(ArtworkCommand::Duplicate { offset: [5., 5.] });
        assert_eq!(app.editable_objects().count(), 2);
        assert_eq!(app.doc.active_objects().count(), 0);
        assert!(app
            .doc
            .objects
            .iter()
            .all(|o| o.location == app.editing_location()));
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, original);
        app.redo_action();
        assert_eq!(app.editable_objects().count(), 2);
        app.doc.validate().unwrap();
    }

    #[test]
    fn context_switch_cancels_editor_and_new_drawing_returns_to_page() {
        let (mut app, _, id) = pool_fixture();
        app.select_single(Some(id));
        app.open_measure();
        let epoch = app.editor_epoch;
        app.activate_unplaced(app.doc.active_job).unwrap();
        assert!(app.measure_editor.is_none());
        assert!(app.editor_epoch > epoch);
        app.select_single(Some(id));
        app.activate_tool(Tool::Rectangle);
        assert!(app.editing_pool.is_none());
        assert_eq!(
            app.editing_location(),
            ArtworkLocation::Page(app.doc.active_page)
        );
        assert!(app.selected_ids().is_empty());
        assert!(app.activate_unplaced(u64::MAX).is_err());
        assert!(app.editing_pool.is_none());
    }
    #[test]
    fn native_fixture_roundtrips_both_owners() {
        let (mut app, _, _) = pool_fixture();
        app.doc
            .add("Page ellipse", Geometry::Ellipse, [125., 75.], [45., 35.]);
        app.doc
            .add_page(
                app.doc.active_job,
                "Second Page",
                [300., 220.],
                [282.75, 215.125],
            )
            .unwrap();
        let temporary = std::env::temp_dir().join(format!(
            "sparkline-owner-fixture-{}.spark",
            std::process::id()
        ));
        let path = std::env::var_os("SPARKLINE_UNPLACED_FIXTURE")
            .map(PathBuf::from)
            .unwrap_or(temporary.clone());
        crate::project_storage::save(&app.doc, &path, None, &AtomicBool::new(false)).unwrap();
        let loaded = crate::project_storage::load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.document, app.doc);
        assert_eq!(
            loaded.document.unplaced_objects(app.doc.active_job).count(),
            1
        );
        assert_eq!(loaded.document.active_objects().count(), 1);
        if path == temporary {
            std::fs::remove_file(path).unwrap();
        }
    }
    #[test]
    fn undo_page_deletion_restores_clean_state_after_pool_navigation() {
        let (mut app, _, _) = pool_fixture();
        app.doc
            .add_page(app.doc.active_job, "Second", [300., 220.], [320., 0.])
            .unwrap();
        app.saved = app.doc.clone();
        let original = app.doc.clone();
        let before = app.doc.clone();
        app.doc.delete_page(app.doc.active_page).unwrap();
        assert!(app.commit_change(before));
        app.activate_unplaced(app.doc.active_job).unwrap();
        assert!(app.dirty());
        app.undo_action();
        assert_eq!(app.doc, original);
        assert!(!app.dirty());
        app.redo_action();
        assert_eq!(app.doc.pages.len(), 1);
        assert!(app.dirty());
        app.undo_action();
        assert!(!app.dirty());
    }
    #[test]
    fn undo_owner_transfer_clears_selection_outside_the_editing_frame() {
        let (mut app, _, id) = pool_fixture();
        app.activate_unplaced(app.doc.active_job).unwrap();
        let before = app.doc.clone();
        app.doc
            .move_objects_to_page(
                &[id],
                app.doc.active_page,
                crate::document::MoveCoordinates::PreserveWorkspace,
                crate::job_layers::LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        app.commit_change(before);
        app.activate_page_from_canvas(app.doc.active_page).unwrap();
        app.select_single(Some(id));
        app.undo_action();
        assert!(app.selected.is_none());
        assert!(app.selection.is_empty());
        assert!(app.selected_ids().is_empty());
        app.open_image_editor(false);
        assert!(app.image_editor.is_none());
        app.doc.validate().unwrap();
    }
}
