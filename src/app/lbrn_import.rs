//! Direct LBRN Open admission; shared project integration owns replacement.
use super::*;

impl Studio {
    fn lbrn_format(&self) -> crate::lbrn_import::PageFormat {
        use crate::{lbrn_import::PageFormat, preferences::LbrnPage};
        match self.preferences.creation.lbrn_page {
            LbrnPage::Drawing => PageFormat::Drawing,
            LbrnPage::Machine => {
                PageFormat::Machine(self.active_machine_profile().map(|p| p.workspace_mm))
            }
            LbrnPage::Custom => PageFormat::Custom(self.preferences.creation.lbrn_page_size_mm),
        }
    }

    pub(super) fn request_project_file(&mut self, path: PathBuf, purpose: project_io::OpenPurpose) {
        self.project_io.request_with_format(
            path,
            self.revision,
            self.project_epoch,
            purpose,
            self.lbrn_format(),
        );
    }

    pub(super) fn adopt_lbrn_result(
        &mut self,
        prepared: crate::lbrn_import::proposal::PreparedLbrn,
        revision: u64,
        epoch: u64,
    ) -> bool {
        if revision != self.revision
            || epoch != self.project_epoch
            || self.machine_busy()
            || prepared.format != self.lbrn_format()
        {
            self.notice = self.notice_text("lbrn.stale");
            return false;
        }
        let notice = if prepared.partial {
            "lbrn.opened_partial"
        } else {
            "lbrn.opened"
        };
        self.adopt_imported_project(prepared.document);
        self.notice = self.notice_text(notice);
        if prepared.fallback {
            self.notice = format!("{} {}", self.notice_text("lbrn.page_fallback"), self.notice);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn ready(studio: &mut Studio) -> (crate::lbrn_import::proposal::PreparedLbrn, u64, u64) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/lbrn/compact.lbrn2");
        studio.project_io.request_project(
            path,
            studio.revision,
            studio.project_epoch,
            project_io::OpenPurpose::User,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(event) = studio.project_io.poll(studio.revision).into_iter().next() {
                if let project_io::ProjectIoEvent::LbrnReady {
                    prepared,
                    revision,
                    epoch,
                    ..
                } = event
                {
                    return (*prepared, revision, epoch);
                }
                panic!("unexpected project event: {event:?}");
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn lbrn_ready_result_creates_dirty_native_save_origin_without_a_dialog() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio
            .doc
            .add("Previous", Geometry::Rectangle, [0., 0.], [10., 10.]);
        studio.changed();
        let before = studio.doc.clone();
        let (prepared, revision, epoch) = ready(&mut studio);
        assert_eq!(studio.doc, before);
        assert!(studio.path.is_none());
        studio.adopt_lbrn_result(prepared, revision, epoch);
        assert!(studio.dirty());
        assert!(studio.unsaved_origin);
        assert!(studio.path.is_none());
        assert!(studio.project_source.is_none());
        assert_eq!(studio.doc.name, "compact");
        assert_eq!(studio.doc.objects.len(), 4);
        assert!(studio.history.undo.is_empty());
        assert!(studio.selected_ids().is_empty());
        assert!(studio.doc.objects.iter().all(|o| !o.processing_assigned));
        save_and_reopen(&mut studio, &ctx);
    }

    fn save_and_reopen(studio: &mut Studio, ctx: &egui::Context) {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("converted.spark");
        studio.project_io.request_save(
            studio.doc.clone(),
            studio.revision,
            target.clone(),
            None,
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while studio.project_io.is_busy() {
            studio.poll_project_io(ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!studio.dirty());
        assert!(!studio.unsaved_origin);
        assert_eq!(studio.path, Some(target.clone()));
        assert_eq!(
            crate::project_storage::load(&target, &AtomicBool::new(false))
                .unwrap()
                .document,
            studio.doc
        );
    }

    #[test]
    fn lbrn_all_open_purposes_preserve_groups_and_undo_after_import() {
        use project_io::OpenPurpose;
        let ctx = egui::Context::default();
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/lbrn/composition.lbrn2");
        let mut expected = None;
        for purpose in [OpenPurpose::User, OpenPurpose::Recent, OpenPurpose::Startup] {
            let mut studio = Studio::initialize(&ctx, false, None);
            studio.project_io.request_project(
                path.clone(),
                studio.revision,
                studio.project_epoch,
                purpose,
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while studio.project_io.is_busy() {
                studio.poll_project_io(&ctx);
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(studio.dirty() && studio.path.is_none());
            assert_eq!(studio.doc.objects.len(), 3);
            assert!(studio
                .doc
                .objects
                .iter()
                .all(|obj| !obj.processing_assigned));
            let imported = expected.get_or_insert_with(|| studio.doc.clone());
            assert_eq!(&studio.doc, imported);
            assert!(studio.history.undo.is_empty());
            studio.select_single(Some(studio.doc.objects[0].id));
            studio.delete();
            assert!(studio.doc.objects.len() < 3);
            assert_eq!(studio.history.undo.len(), 1);
            studio.undo_action();
            assert_eq!(&studio.doc, imported);
            save_and_reopen(&mut studio, &ctx);
        }
    }

    #[test]
    fn lbrn_smooth_open_round_trips_and_invalid_suffix_keeps_current_project() {
        use crate::document::Op;
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("smooth.lbrn2");
        let xml = include_str!("../../fixtures/lbrn/smooth.lbrn2");
        let open = |studio: &mut Studio, data: &str| {
            std::fs::write(&path, data).unwrap();
            studio.project_io.request_project(
                path.clone(),
                studio.revision,
                studio.project_epoch,
                project_io::OpenPurpose::Startup,
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while studio.project_io.is_busy() {
                studio.poll_project_io(&ctx);
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
        };
        open(&mut studio, xml);
        assert_eq!(studio.doc.objects.len(), 1);
        let object = &studio.doc.objects[0];
        assert_eq!(object.size, [20., 5.]);
        assert_eq!(object.placement.matrix, [1., 0., 0., -1., 0., 5.]);
        assert!(!object.processing_assigned);
        assert_eq!(
            object.geometry,
            Geometry::Path {
                ops: vec![
                    Op::M([0., 0.]),
                    Op::C([0.2, 0.], [0.3, 1.], [0.5, 1.]),
                    Op::C([0.7, 1.], [0.8, 0.], [1., 0.]),
                ]
            }
        );
        save_and_reopen(&mut studio, &ctx);
        studio.doc.name = "Unsaved drawing".into();
        studio.changed();
        assert!(studio.dirty());
        let snapshot = |s: &Studio| (s.doc.clone(), s.path.clone(), s.revision, s.project_epoch);
        let before = snapshot(&studio);
        open(&mut studio, &xml.replace("5SV", "5SQV"));
        assert!(studio.dirty());
        assert_eq!(before, snapshot(&studio));
    }

    #[test]
    fn lbrn_stale_revision_epoch_and_page_choice_never_replace_artwork() {
        for cause in 0..3 {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let (prepared, revision, epoch) = ready(&mut studio);
            match cause {
                0 => studio.changed(),
                1 => studio.project_epoch += 1,
                2 => studio.preferences.creation.lbrn_page = crate::preferences::LbrnPage::Custom,
                _ => unreachable!(),
            }
            let before = studio.doc.clone();
            studio.adopt_lbrn_result(prepared, revision, epoch);
            assert_eq!(studio.doc, before);
            assert!(!studio.unsaved_origin);
            assert!(studio.path.is_none());
            assert!(!studio.project_io.is_busy());
        }
    }
}
