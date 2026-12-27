//! Jobs between project files: import every Job of another project as
//! additional Jobs, or write one Job to its own project file. File reading and
//! writing run on a worker; the document changes only through one transaction.
use super::Studio;
use crate::document::{Document, JobId};
use crate::project_storage;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

enum Done {
    Loaded(Result<Box<Document>, String>),
    Written(Result<(), String>),
}

pub(super) struct JobTransfer {
    rx: mpsc::Receiver<Done>,
    cancel: Arc<AtomicBool>,
    /// Document revision the request was made for.
    revision: u64,
    path: PathBuf,
    job_name: String,
}

impl Drop for JobTransfer {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Studio {
    fn job_transfer_free(&mut self) -> bool {
        if self.job_transfer.is_some()
            || self.project_io.is_busy()
            || self.chat.file_pending.is_some()
            || self.close_origin.is_some()
            || self.pending.is_some()
        {
            self.notice = self.notice_text("job_transfer.notice.busy");
            return false;
        }
        true
    }

    /// Ask for a project and add its Jobs to the open one.
    pub(super) fn choose_job_import(&mut self) {
        self.finish_edit();
        if !self.job_transfer_free() {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter(self.notice_text("file_filter.project"), &["spark"])
            .pick_file()
        else {
            return;
        };
        self.request_job_import(path);
    }

    pub(super) fn request_job_import(&mut self, path: PathBuf) {
        if !self.job_transfer_free() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (worker_cancel, source) = (Arc::clone(&cancel), path.clone());
        std::thread::spawn(move || {
            let loaded = project_storage::load(&source, &worker_cancel)
                .map(|loaded| Box::new(loaded.document));
            let _ = tx.send(Done::Loaded(loaded));
        });
        self.notice =
            self.notice_with("job_transfer.notice.reading", &[("file", file_name(&path))]);
        self.job_transfer = Some(JobTransfer {
            rx,
            cancel,
            revision: self.revision,
            path,
            job_name: String::new(),
        });
    }

    /// Ask where to write `job` as a project of its own.
    pub(super) fn choose_job_export(&mut self, job: JobId) {
        self.finish_edit();
        if !self.job_transfer_free() {
            return;
        }
        if let Err(error) = crate::linked_artwork::require_document_fresh(&self.doc) {
            self.fail_notice("project.notice.linked_artwork_not_ready", error);
            return;
        }
        let Some(name) = self
            .doc
            .jobs
            .iter()
            .find(|candidate| candidate.id == job)
            .map(|job| job.name.clone())
        else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter(self.notice_text("file_filter.project"), &["spark"])
            .set_file_name(name.as_str())
            .save_file()
        else {
            return;
        };
        self.request_job_export(job, path);
    }

    pub(super) fn request_job_export(&mut self, job: JobId, path: PathBuf) {
        if !self.job_transfer_free() {
            return;
        }
        // The open project's own file is never replaced by a part of itself.
        let same = |other: &PathBuf| {
            other == &path
                || matches!(
                    (other.canonicalize(), path.canonicalize()),
                    (Ok(a), Ok(b)) if a == b
                )
        };
        if self.path.as_ref().is_some_and(same) {
            self.fail_notice(
                "job_transfer.notice.same_file",
                "Export target is the open project",
            );
            return;
        }
        let destination = match crate::plan_export::DestinationReview::capture(path.clone(), true) {
            Ok(review) => review,
            Err(error) => {
                self.fail_notice("job_transfer.notice.export_failed", error);
                return;
            }
        };
        let copy = match self.doc.single_job_copy(job) {
            Ok(copy) => copy,
            Err(error) => {
                self.fail_notice("job_transfer.notice.export_failed", error);
                return;
            }
        };
        let job_name = copy.name.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let worker_cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let written =
                project_storage::stage_save_reviewed(&copy, destination, None, &worker_cancel)
                    .and_then(|staged| staged.publish(&worker_cancel))
                    .map(|_| ());
            let _ = tx.send(Done::Written(written));
        });
        self.notice =
            self.notice_with("job_transfer.notice.writing", &[("file", file_name(&path))]);
        self.job_transfer = Some(JobTransfer {
            rx,
            cancel,
            revision: self.revision,
            path,
            job_name,
        });
    }

    /// Add the Jobs of `source` as one undoable change.
    pub(super) fn import_jobs_from(&mut self, source: &Document) -> Result<usize, String> {
        let before = self.doc.clone();
        let mut count = 0;
        let blank = (self.path.is_none() && !self.dirty())
            .then(|| super::project_integration::new_project_document(&self.preferences));
        let result = self
            .doc
            .import_jobs_into(source, blank.as_ref())
            .map(|jobs| count = jobs.len());
        self.finish_workspace_transaction(before, result)?;
        self.select_single(None);
        self.modifier = None;
        self.fit = true;
        Ok(count)
    }

    pub(super) fn poll_job_transfer(&mut self, ctx: &eframe::egui::Context) {
        let Some(transfer) = &self.job_transfer else {
            return;
        };
        let done = match transfer.rx.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Done::Written(Err("The file worker stopped".into()))
            }
        };
        let transfer = self.job_transfer.take().expect("checked above");
        let file = file_name(&transfer.path);
        match done {
            Done::Loaded(Ok(_))
                if transfer.revision != self.revision || self.close_origin.is_some() =>
            {
                // The project changed while the file was read: nothing is added.
                self.fail_notice(
                    "job_transfer.notice.stale",
                    "Document revision changed during the read",
                );
            }
            Done::Loaded(Ok(source)) => match self.import_jobs_from(&source) {
                Ok(count) => {
                    self.notice = self.notice_with(
                        "job_transfer.notice.imported",
                        &[("count", count.to_string()), ("file", file)],
                    );
                }
                Err(error) => self.fail_notice("job_transfer.notice.import_failed", error),
            },
            Done::Loaded(Err(error)) => {
                self.fail_notice("job_transfer.notice.import_failed", error)
            }
            Done::Written(Ok(())) => {
                self.notice = self.notice_with(
                    "job_transfer.notice.exported",
                    &[("job", transfer.job_name.clone()), ("file", file)],
                );
            }
            Done::Written(Err(error)) => {
                self.fail_notice("job_transfer.notice.export_failed", error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;
    use eframe::egui;

    fn wait(app: &mut Studio, ctx: &egui::Context) {
        for _ in 0..400 {
            app.poll_job_transfer(ctx);
            if app.job_transfer.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("file worker did not finish");
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sparkline-job-transfer-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_job_written_to_a_file_comes_back_as_an_additional_job_with_one_undo() {
        let dir = folder("round-trip");
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc
            .add("Square", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let back = app.doc.add_job("Back").unwrap();
        app.doc
            .add("Label", Geometry::Rectangle, [5., 5.], [8., 8.]);
        let before = app.doc.clone();
        let steps = app.history.undo.len();
        let target = dir.join("back.spark");
        app.request_job_export(back, target.clone());
        wait(&mut app, &ctx);
        assert!(target.exists(), "{}", app.notice);
        // Writing a Job never changes the open project.
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), steps);
        assert!(app.path.is_none());

        app.request_job_import(target);
        wait(&mut app, &ctx);
        assert_eq!(app.doc.jobs.len(), 3, "{}", app.notice);
        assert_eq!(app.doc.jobs[2].name, "Back 2");
        assert_eq!(app.doc.objects.len(), 3);
        assert_eq!(app.history.undo.len(), steps + 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unreadable_file_or_a_changed_project_adds_nothing() {
        let dir = folder("rejected");
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let broken = dir.join("broken.spark");
        std::fs::write(&broken, b"not a project").unwrap();
        app.request_job_import(broken);
        wait(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        let good = dir.join("good.spark");
        let job = app.doc.active_job;
        app.request_job_export(job, good.clone());
        wait(&mut app, &ctx);
        app.request_job_import(good);
        app.revision += 1;
        wait(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn quality869_job_with_notes_survives_import_undo_redo_and_reopen() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.jobs[0].notes = "Keep this note".into();
        let before = app.doc.clone();
        let mut incoming = Document::default();
        incoming.jobs[0].name = "Incoming".into();
        app.import_jobs_from(&incoming).unwrap();
        assert_eq!(app.doc.jobs.len(), 2);
        let after = app.doc.clone();
        assert_eq!(after.jobs[0], before.jobs[0]);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.spark");
        let cancel = AtomicBool::new(false);
        project_storage::save(&app.doc, &path, None, &cancel).unwrap();
        assert_eq!(
            project_storage::load(&path, &cancel).unwrap().document.jobs,
            after.jobs
        );
    }
    fn pending(app: &mut Studio) -> mpsc::Sender<Done> {
        let (tx, rx) = mpsc::channel();
        app.job_transfer = Some(JobTransfer {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            revision: app.revision,
            path: "other.spark".into(),
            job_name: String::new(),
        });
        tx
    }
    #[test]
    fn quality869_save_cannot_overtake_a_job_transfer() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.path = Some(dir.path().join("race.spark"));
        let _tx = pending(&mut app);
        app.save(false);
        assert!(!app.project_io.is_busy());
    }
    #[test]
    fn quality869_quit_does_not_overtake_ready_job_results() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let mut source = Document::default();
        source.jobs[0].name = "Imported".into();
        pending(&mut app)
            .send(Done::Loaded(Ok(Box::new(source))))
            .unwrap();
        app.handle_close_request(&ctx, crate::native_quit::QuitOrigin::Viewport);
        assert!(app.close_origin.is_none());
        app.poll_job_transfer(&ctx);
        assert!(app.dirty());
    }

    #[test]
    fn quality869_only_an_untouched_new_job_is_replaced() {
        let ctx = egui::Context::default();
        for case in ["new", "layer", "size", "saved"] {
            let mut app = Studio::initialize(&ctx, false, None);
            match case {
                "layer" => app.doc.layers[0].name = "Keep me".into(),
                "size" => app.doc.pages[0].size = [130., 72.],
                "saved" => app.path = Some("blank.spark".into()),
                _ => {}
            }
            let mut incoming = Document::default();
            incoming.jobs[0].name = "Imported".into();
            let before = app.doc.clone();
            app.import_jobs_from(&incoming).unwrap();
            assert_eq!(
                app.doc.jobs.len(),
                if case == "new" { 1 } else { 2 },
                "{case}"
            );
            if case != "new" {
                assert_eq!(app.doc.pages[0], before.pages[0]);
                assert_eq!(app.doc.layers[0], before.layers[0]);
            }
        }
    }
}
