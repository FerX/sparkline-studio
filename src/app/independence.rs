//! Cancellable one-click publication of exact independent array members.
use super::*;
use crate::document::ArtworkLocation;
use crate::linked_artwork::LinkedProposal;

pub(super) struct IndependenceJob {
    revision: u64,
    location: ArtworkLocation,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<LinkedProposal, String>>,
}
impl Drop for IndependenceJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Studio {
    pub(super) fn cancel_independence(&mut self) -> bool {
        self.independence_job.take().is_some()
    }
    pub(super) fn start_independence(&mut self, ctx: &egui::Context) {
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::Copy);
        self.copy_editor = None;
        let ids = self.selected_ids();
        if ids.is_empty() {
            self.notice = localization::text(ctx, "copy_editor.choose_output");
            return;
        }
        let document = self.doc.clone();
        let outputs = ids;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::array_independence::propose_selected(
                &document,
                &outputs,
                &worker_cancel,
            ));
        });
        self.independence_job = Some(IndependenceJob {
            revision: self.revision,
            location: self.editing_location(),
            cancel,
            rx,
        });
        self.notice = localization::text(ctx, "copy_editor.separating");
        ctx.request_repaint();
    }
    pub(super) fn poll_independence(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.independence_job else {
            return;
        };
        if job.revision != self.revision
            || job.location != self.editing_location()
            || self.tool != Tool::Select
            || self.advanced_duplicate.is_some()
            || self.layer_removal.is_some()
            || self.settings_editor.is_some()
            || self.workspace_dialog.is_some()
            || self.pending.is_some()
            || self.machine_ui.modal_open()
            || self.layer_editor.is_some()
            || self.import_review.is_some()
            || self.export_review.is_some()
            || self.verification.open
            || ctx.input(|i| i.viewport().close_requested())
        {
            self.cancel_independence();
            self.notice = localization::text(ctx, "copy_editor.independent_stale");
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.cancel_independence();
            self.notice = localization::text(ctx, "copy_editor.independent_cancelled");
            return;
        }
        match job.rx.try_recv() {
            Ok(result) => {
                self.independence_job = None;
                match result {
                    Ok(proposal) => {
                        if let Err(error) = proposal.document.validate() {
                            self.fail_notice("copy_editor.independent_error", error);
                            return;
                        }
                        let before = std::mem::replace(&mut self.doc, proposal.document);
                        if self.commit_change(before) {
                            self.selected = proposal.selection.first().copied();
                            self.selection = proposal.selection.into_iter().collect();
                            self.geometry_reads.borrow_mut().clear();
                            self.notice = localization::text(ctx, "copy_editor.independent_done");
                        }
                    }
                    Err(error) => self.fail_notice("copy_editor.independent_error", error),
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.independence_job = None;
                self.notice = localization::text(ctx, "copy_editor.independent_failed");
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linked_artwork::{self, LinearArraySpec, LinkKind};
    use crate::preferences::LanguagePreference;

    fn fixture() -> (Studio, egui::Context, u64) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let source = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 20.], [8., 4.]);
        let proposal = linked_artwork::create_in_document(
            &app.doc,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 3,
                rows: 1,
                pitch_mm: [20., 0.],
            }),
            [0., 20.],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = proposal.selection[0];
        app.doc = proposal.document;
        app.saved = app.doc.clone();
        app.selected = Some(output);
        app.selection = [output].into_iter().collect();
        (app, ctx, output)
    }
    fn install_ready(app: &mut Studio, output: u64) -> Arc<AtomicBool> {
        let (tx, rx) = mpsc::channel();
        tx.send(crate::array_independence::propose(
            &app.doc,
            output,
            &AtomicBool::new(false),
        ))
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        app.independence_job = Some(IndependenceJob {
            revision: app.revision,
            location: app.editing_location(),
            cancel: Arc::clone(&cancel),
            rx,
        });
        cancel
    }
    #[test]
    fn one_click_independence_publishes_group_and_one_undo() {
        let (mut app, ctx, output) = fixture();
        let before = app.doc.clone();
        if let Ok(path) = std::env::var("SPARKLINE_ARRAY_INDEPENDENCE_FIXTURE") {
            crate::project_storage::save(
                &before,
                std::path::Path::new(&path),
                None,
                &AtomicBool::new(false),
            )
            .unwrap();
        }
        app.start_independence(&ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.independence_job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            app.poll_independence(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!app.doc.objects.iter().any(|o| o.id == output));
        assert_eq!(app.selection.len(), 3);
        assert_eq!(app.doc.groups.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc.groups.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
    }
    #[test]
    fn stale_and_cancelled_ready_results_never_publish() {
        let (mut app, ctx, output) = fixture();
        let before = app.doc.clone();
        let flag = install_ready(&mut app, output);
        app.revision += 1;
        app.poll_independence(&ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(flag.load(Ordering::Relaxed));
        let flag = install_ready(&mut app, output);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.poll_independence(ctx),
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(flag.load(Ordering::Relaxed));
        assert!(app.independence_job.is_none());
        let flag = install_ready(&mut app, output);
        app.begin_editor(EditorKind::Measure);
        assert!(flag.load(Ordering::Relaxed));
        assert!(app.independence_job.is_none());
        install_ready(&mut app, output);
        app.set_tool(Tool::Rectangle);
        assert!(app.independence_job.is_none());
    }

    #[test]
    fn failed_independence_is_localized_and_never_mutates_the_document() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let (mut app, ctx, _) = fixture();
            app.preferences.display.language = language;
            let before = app.doc.clone();
            let (tx, rx) = mpsc::channel();
            tx.send(Err("synthetic exact independence detail".into()))
                .unwrap();
            app.independence_job = Some(IndependenceJob {
                revision: app.revision,
                location: app.editing_location(),
                cancel: Arc::new(AtomicBool::new(false)),
                rx,
            });

            app.poll_independence(&ctx);

            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.independence_job.is_none());
            assert_eq!(app.notice, app.notice_text("copy_editor.independent_error"));
            assert!(app.has_notice_details());
        }
    }
}
