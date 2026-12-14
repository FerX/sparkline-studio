//! Host lifecycle for staged, verified source-SVG publication.

use super::*;
use crate::source_export::{
    self as export_core, SvgExportReceipt, SvgExportReview, VerifiedSvgExport,
};
use std::sync::atomic::{AtomicBool, Ordering};

enum ExportEvent {
    Prepared(Result<VerifiedSvgExport, String>),
    Published(Result<SvgExportReceipt, String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportPhase {
    Preparing,
    Publishing,
    Cancelling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CancelReason {
    User,
    SourceChanged,
}

pub(super) struct SourceExportJob {
    rx: mpsc::Receiver<ExportEvent>,
    cancel: Arc<AtomicBool>,
    review: SvgExportReview,
    phase: ExportPhase,
    cancel_reason: Option<CancelReason>,
    cancel_on_drop: bool,
}

impl SourceExportJob {
    fn cancel(&mut self, reason: CancelReason) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel_reason.get_or_insert(reason);
        self.phase = ExportPhase::Cancelling;
    }
}

impl Drop for SourceExportJob {
    fn drop(&mut self) {
        if self.cancel_on_drop {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Status line for a committed publication.
fn published_notice(locale: localization::UiLocale, receipt: &SvgExportReceipt) -> String {
    let count = receipt.summary.omitted_reference_count;
    let references = localization::text_with_for(
        locale,
        if count == 1 {
            "source_export.published_references.one"
        } else {
            "source_export.published_references.many"
        },
        &[("count", count.to_string())],
    );
    localization::text_with_for(
        locale,
        "source_export.published",
        &[
            ("path", receipt.path.display().to_string()),
            ("bytes", receipt.summary.byte_len.to_string()),
            ("references", references),
        ],
    )
}

impl Studio {
    /// Diagnostic views of the export windows and result notices. No target is
    /// chosen and nothing is staged or written: only the window state changes.
    /// A pending export is never replaced.
    pub(super) fn show_source_svg_export_state(&mut self, section: &str) -> bool {
        if self.source_export_job.is_some() {
            return false;
        }
        let phase = match section {
            "progress" => ExportPhase::Preparing,
            "publishing" => ExportPhase::Publishing,
            "cancelling" => ExportPhase::Cancelling,
            "error" => {
                self.source_export_error =
                    Some("Diagnostic example: the destination could not be written".into());
                return true;
            }
            "done" | "done_many" => {
                let receipt = SvgExportReceipt {
                    path: "Diagnostic/Artwork.svg".into(),
                    summary: export_core::SvgExportSummary {
                        svg_sha256: String::new(),
                        byte_len: 2048,
                        omitted_reference_count: if section == "done" { 1 } else { 3 },
                    },
                };
                self.notice = published_notice(
                    localization::locale_for_preference(self.preferences.display.language),
                    &receipt,
                );
                return true;
            }
            _ => return false,
        };
        let Ok(review) = SvgExportReview::new(self.revision, "Artwork.svg".into()) else {
            return false;
        };
        let (worker, rx) = mpsc::channel();
        // No worker exists; a live sender keeps the job pending.
        std::mem::forget(worker);
        self.source_export_error = None;
        self.source_export_job = Some(SourceExportJob {
            rx,
            cancel: Arc::new(AtomicBool::new(phase == ExportPhase::Cancelling)),
            review,
            phase,
            cancel_reason: (phase == ExportPhase::Cancelling).then_some(CancelReason::User),
            cancel_on_drop: true,
        });
        true
    }

    pub(super) fn open_source_svg_export(&mut self) {
        if self.live_shape_blocks_output() {
            return;
        }
        if self.source_export_job.is_some() {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "export.already_running",
            );
            return;
        }
        let Some(target) = rfd::FileDialog::new()
            .add_filter(
                localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "source_export.filter",
                ),
                &["svg"],
            )
            .set_file_name("Artwork.svg")
            .save_file()
        else {
            return;
        };
        let review = match SvgExportReview::new(self.revision, target) {
            Ok(review) => review,
            Err(error) => {
                self.source_export_error = Some(error);
                return;
            }
        };
        let document = Arc::new(self.doc.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker_review = review.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                export_core::stage_svg_export(document, worker_review, &worker_cancel)
                    .and_then(|staged| staged.verify_for_publication(&worker_cancel))
            }))
            .unwrap_or_else(|_| Err("SVG preparation worker stopped unexpectedly".into()));
            let _ = tx.send(ExportEvent::Prepared(result));
        });
        self.source_export_error = None;
        self.source_export_job = Some(SourceExportJob {
            rx,
            cancel,
            review,
            phase: ExportPhase::Preparing,
            cancel_reason: None,
            cancel_on_drop: true,
        });
    }

    pub(super) fn poll_source_svg_export(&mut self, ctx: &egui::Context) {
        if let Some(job) = &mut self.source_export_job {
            if job.review.revision != self.revision && job.cancel_reason.is_none() {
                job.cancel(CancelReason::SourceChanged);
            }
        }
        let event = self
            .source_export_job
            .as_ref()
            .and_then(|job| match job.rx.try_recv() {
                Ok(event) => Some(Some(event)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            });
        let Some(event) = event else {
            if self.source_export_job.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            return;
        };
        let mut job = self
            .source_export_job
            .take()
            .expect("completed SVG export job exists");
        let language = self.preferences.display.language;
        match event {
            Some(ExportEvent::Prepared(Ok(verified)))
                if job.cancel_reason.is_none()
                    && !job.cancel.load(Ordering::Relaxed)
                    && job.review.revision == self.revision =>
            {
                let review = job.review.clone();
                let cancel = Arc::clone(&job.cancel);
                let worker_cancel = Arc::clone(&cancel);
                let worker_review = review.clone();
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        verified.publish(&worker_review, &worker_cancel)
                    }))
                    .unwrap_or_else(|_| {
                        Err(
                            "SVG publication worker stopped unexpectedly; verify the destination"
                                .into(),
                        )
                    });
                    let _ = tx.send(ExportEvent::Published(result));
                });
                self.source_export_job = Some(SourceExportJob {
                    rx,
                    cancel,
                    review,
                    phase: ExportPhase::Publishing,
                    cancel_reason: None,
                    cancel_on_drop: true,
                });
                job.cancel_on_drop = false;
            }
            Some(ExportEvent::Prepared(Ok(_))) => {
                self.finish_source_export_cancellation(language, job.cancel_reason);
            }
            Some(ExportEvent::Prepared(Err(error))) => {
                if job.cancel_reason.is_some() || job.cancel.load(Ordering::Relaxed) {
                    self.finish_source_export_cancellation(language, job.cancel_reason);
                } else {
                    self.source_export_error = Some(error);
                }
            }
            Some(ExportEvent::Published(Ok(receipt))) => {
                // A cancellation or edit after the atomic replace cannot undo the
                // published file. Always report the truthful committed receipt.
                self.notice =
                    published_notice(localization::locale_for_preference(language), &receipt);
                self.source_export_error = None;
            }
            Some(ExportEvent::Published(Err(error))) => {
                if job.cancel_reason.is_some() || job.cancel.load(Ordering::Relaxed) {
                    self.finish_source_export_cancellation(language, job.cancel_reason);
                } else {
                    self.source_export_error = Some(error);
                }
            }
            None => {
                if job.cancel_reason.is_some() {
                    self.finish_source_export_cancellation(language, job.cancel_reason);
                } else {
                    self.source_export_error = Some(
                        "SVG export worker stopped without a result; verify the destination before retrying"
                            .into(),
                    );
                }
            }
        }
    }

    fn finish_source_export_cancellation(
        &mut self,
        language: crate::preferences::LanguagePreference,
        reason: Option<CancelReason>,
    ) {
        let key = if reason == Some(CancelReason::SourceChanged) {
            "source_export.source_changed"
        } else {
            "source_export.cancelled"
        };
        self.notice = localization::text_for(localization::locale_for_preference(language), key);
    }

    pub(super) fn source_svg_export_ui(&mut self, ctx: &egui::Context) {
        let mut cancel = false;
        if let Some(job) = &self.source_export_job {
            let title = localization::text(ctx, "source_export.title");
            let step = match job.phase {
                ExportPhase::Preparing => "source_export.preparing",
                ExportPhase::Publishing => "source_export.publishing",
                ExportPhase::Cancelling => "source_export.cancelling",
            };
            // Looks like the other export waits, but is deliberately not modal:
            // the drawing stays editable and a source change cancels the job.
            egui::Window::new(title.as_str())
                .id(egui::Id::new("source-svg-export-progress"))
                .frame(form_controls::review_window_frame(ctx))
                .title_bar(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    let can_cancel = job.cancel_reason.is_none();
                    cancel = form_controls::export_waiting(ui, &title, step, can_cancel, |_| {});
                });
        }
        if cancel {
            if let Some(job) = &mut self.source_export_job {
                job.cancel(CancelReason::User);
            }
        }

        if let Some(error) = &self.source_export_error {
            if form_controls::export_failure_window(
                ctx,
                "source-svg-export-error",
                "source_export.failed",
                "source_export.failed_help",
                error,
            ) {
                self.source_export_error = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending_job(revision: u64) -> (SourceExportJob, mpsc::Sender<ExportEvent>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        (
            SourceExportJob {
                rx,
                cancel: Arc::clone(&cancel),
                review: SvgExportReview::new(revision, "test.svg".into()).unwrap(),
                phase: ExportPhase::Preparing,
                cancel_reason: None,
                cancel_on_drop: true,
            },
            tx,
            cancel,
        )
    }

    #[test]
    fn stale_host_cancels_and_waits_for_worker_terminal_event() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let (job, tx, cancel) = pending_job(app.revision);
        app.source_export_job = Some(job);
        app.revision += 1;
        app.poll_source_svg_export(&ctx);
        let job = app.source_export_job.as_ref().unwrap();
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!(job.phase, ExportPhase::Cancelling);
        assert_eq!(job.cancel_reason, Some(CancelReason::SourceChanged));

        tx.send(ExportEvent::Prepared(Err("cancelled".into())))
            .unwrap();
        app.poll_source_svg_export(&ctx);
        assert!(app.source_export_job.is_none());
        assert!(app.source_export_error.is_none());
    }

    #[test]
    fn user_cancel_and_disconnect_are_terminal_without_automatic_retry() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let (mut job, tx, cancel) = pending_job(app.revision);
        job.cancel(CancelReason::User);
        app.source_export_job = Some(job);
        drop(tx);
        app.poll_source_svg_export(&ctx);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(app.source_export_job.is_none());
        assert!(app.source_export_error.is_none());
        app.poll_source_svg_export(&ctx);
        assert!(app.source_export_job.is_none());
    }

    #[test]
    fn unexpected_disconnect_is_a_persistent_failure_and_drop_cancels() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let (job, tx, cancel) = pending_job(app.revision);
        app.source_export_job = Some(job);
        drop(tx);
        app.poll_source_svg_export(&ctx);
        assert!(app.source_export_job.is_none());
        assert!(app.source_export_error.is_some());
        assert!(cancel.load(Ordering::Relaxed));

        let (job, _tx, cancel) = pending_job(app.revision);
        drop(job);
        assert!(cancel.load(Ordering::Relaxed));
    }

    type Nodes = Vec<(egui::accesskit::NodeId, egui::accesskit::Node)>;

    const SCREEN: Vec2 = Vec2::new(1710., 985.);

    fn frame(ctx: &egui::Context, app: &mut Studio, events: Vec<egui::Event>) -> Nodes {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
                events,
                ..Default::default()
            },
            |ctx| app.source_svg_export_ui(ctx),
        )
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
    }

    fn settle(ctx: &egui::Context, app: &mut Studio) -> Nodes {
        for _ in 0..4 {
            frame(ctx, app, vec![]);
        }
        frame(ctx, app, vec![])
    }

    fn find<'a>(nodes: &'a Nodes, text: &str) -> Option<&'a egui::accesskit::Node> {
        nodes
            .iter()
            .find(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
            .map(|(_, node)| node)
    }

    fn named<'a>(nodes: &'a Nodes, text: &str) -> &'a egui::accesskit::Node {
        find(nodes, text).unwrap_or_else(|| panic!("no node named {text}"))
    }

    fn middle(node: &egui::accesskit::Node) -> Pos2 {
        let bounds = node.bounds().unwrap();
        Pos2::new(
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        )
    }

    /// A real pointer press and release on the middle of a named control.
    fn click(ctx: &egui::Context, app: &mut Studio, text: &str) {
        let at = middle(named(&settle(ctx, app), text));
        frame(ctx, app, vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    }

    fn studio(locale: localization::UiLocale) -> (egui::Context, Studio) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let app = Studio::initialize(&ctx, false, None);
        localization::set_locale(&ctx, locale);
        (ctx, app)
    }

    fn escape() -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    #[test]
    fn waiting_footer_cancel_click_stops_either_phase_and_keeps_the_window_unmodal() {
        for locale in [
            localization::UiLocale::Italian,
            localization::UiLocale::English,
        ] {
            for (section, step) in [
                ("progress", "source_export.preparing"),
                ("publishing", "source_export.publishing"),
            ] {
                let (ctx, mut app) = studio(locale);
                let before = app.doc.clone();
                assert!(app.show_source_svg_export_state(section));
                let nodes = settle(&ctx, &mut app);
                named(&nodes, &localization::text(&ctx, step));
                // Centred like the other export waits, and never modal.
                let cancel = localization::text(&ctx, "cancel");
                let x = middle(named(&nodes, &cancel)).x;
                assert!((x - SCREEN.x / 2.).abs() < 1., "{x}");
                assert!(!app.menu_modal_open());
                frame(&ctx, &mut app, escape());
                let job = app.source_export_job.as_ref().unwrap();
                assert!(!job.cancel.load(Ordering::Relaxed));

                click(&ctx, &mut app, &cancel);
                let job = app.source_export_job.as_ref().unwrap();
                assert!(job.cancel.load(Ordering::Relaxed));
                assert_eq!(job.phase, ExportPhase::Cancelling);
                assert_eq!(job.cancel_reason, Some(CancelReason::User));
                let nodes = settle(&ctx, &mut app);
                named(
                    &nodes,
                    &localization::text(&ctx, "source_export.cancelling"),
                );
                assert!(named(&nodes, &cancel).is_disabled());
                assert_eq!(app.doc, before);
                assert!(app.source_export_error.is_none());
            }
        }
    }

    #[test]
    fn failure_window_is_centred_shows_the_exact_detail_and_its_footer_closes_it() {
        let (ctx, mut app) = studio(localization::UiLocale::Italian);
        assert!(app.show_source_svg_export_state("error"));
        let detail = app.source_export_error.clone().unwrap();
        let nodes = settle(&ctx, &mut app);
        assert!(find(&nodes, &detail).is_none());
        let close = localization::text(&ctx, "close");
        let at = middle(named(&nodes, &close));
        assert!((at.x - SCREEN.x / 2.).abs() < 2., "{at:?}");
        assert!((at.y - SCREEN.y / 2.).abs() < 120., "{at:?}");
        let header = localization::text(&ctx, "generator.details");
        click(&ctx, &mut app, &header);
        // The collapsing body animates open.
        for _ in 0..30 {
            frame(&ctx, &mut app, vec![]);
        }
        named(&settle(&ctx, &mut app), &detail);
        click(&ctx, &mut app, &close);
        assert!(app.source_export_error.is_none());
        assert!(app.source_export_job.is_none());
    }

    #[test]
    fn diagnostic_states_never_replace_a_pending_export() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let (job, _tx, cancel) = pending_job(app.revision);
        app.source_export_job = Some(job);
        for section in ["progress", "cancelling", "error", "done"] {
            assert!(!app.show_source_svg_export_state(section));
        }
        assert!(!cancel.load(Ordering::Relaxed));
        assert!(app.source_export_error.is_none());
        assert_eq!(
            app.source_export_job.as_ref().unwrap().review.target(),
            std::path::Path::new("test.svg")
        );
    }

    #[test]
    fn published_notice_counts_omitted_references_in_both_languages() {
        use crate::preferences::LanguagePreference;

        for (language, count, expected) in [
            (
                LanguagePreference::Italian,
                0,
                "0 riferimenti non lavorabili omessi",
            ),
            (
                LanguagePreference::Italian,
                1,
                "1 riferimento non lavorabile omesso",
            ),
            (
                LanguagePreference::Italian,
                2,
                "2 riferimenti non lavorabili omessi",
            ),
            (
                LanguagePreference::English,
                0,
                "0 non-machining references omitted",
            ),
            (
                LanguagePreference::English,
                1,
                "1 non-machining reference omitted",
            ),
            (
                LanguagePreference::English,
                2,
                "2 non-machining references omitted",
            ),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences.display.language = language;
            let (job, tx, _cancel) = pending_job(app.revision);
            app.source_export_job = Some(job);
            // A path that looks like a placeholder is still shown verbatim.
            tx.send(ExportEvent::Published(Ok(SvgExportReceipt {
                path: "{bytes}.svg".into(),
                summary: export_core::SvgExportSummary {
                    svg_sha256: String::new(),
                    byte_len: 512,
                    omitted_reference_count: count,
                },
            })))
            .unwrap();
            app.poll_source_svg_export(&ctx);
            assert!(
                app.notice.contains("{bytes}.svg · 512 byte"),
                "{}",
                app.notice
            );
            assert!(app.notice.ends_with(expected), "{}", app.notice);
        }
    }

    #[test]
    fn phase_transfer_keeps_the_shared_authorization_live() {
        let (mut preparing, _tx, cancel) = pending_job(0);
        preparing.cancel_on_drop = false;
        drop(preparing);
        assert!(!cancel.load(Ordering::Relaxed));
    }
}
