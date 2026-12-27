//! PDF export scope review and two-phase background publication.
use super::*;
use crate::pdf_export::{self as core, Progress, Receipt, Scope, Staged};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
enum Event {
    Prepared(Result<Box<Staged>, String>),
    Published(Result<Receipt, String>),
}
struct Job {
    revision: u64,
    rx: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Progress>,
    publishing: bool,
}
#[derive(Default)]
pub(super) struct State {
    review: Option<u64>,
    scope: Scope,
    job: Option<Job>,
    error: Option<String>,
}
impl State {
    pub fn active(&self) -> bool {
        self.review.is_some() || self.job.is_some()
    }
}
impl Drop for State {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}
/// Status line for a committed publication.
fn done_notice(locale: localization::UiLocale, receipt: &Receipt) -> String {
    let counted = |one: &str, many: &str, count: usize| {
        localization::text_with_for(
            locale,
            if count == 1 { one } else { many },
            &[("count", count.to_string())],
        )
    };
    let pages = counted(
        "pdf_export.done_pages.one",
        "pdf_export.done_pages.many",
        receipt.pages,
    );
    let omitted = counted(
        "pdf_export.done_omitted.one",
        "pdf_export.done_omitted.many",
        receipt.omitted,
    );
    localization::text_with_for(
        locale,
        "pdf_export.done",
        &[
            ("path", receipt.path.display().to_string()),
            ("pages", pages),
            ("omitted", omitted),
        ],
    )
}
impl Studio {
    /// Diagnostic views of the export windows. Nothing is planned, staged or
    /// written: only the window state changes.
    pub(super) fn show_pdf_export_state(&mut self, section: &str) -> bool {
        if self.pdf_export.review.is_none() {
            return false;
        }
        match section {
            "selection" => self.pdf_export.scope = Scope::Selection,
            "progress" | "publishing" | "cancelling" => {
                let (worker, rx) = mpsc::channel();
                // No worker exists; a live sender keeps the job pending.
                std::mem::forget(worker);
                let progress = Arc::new(Progress::default());
                progress.total.store(1, Ordering::Relaxed);
                self.pdf_export.review = None;
                self.pdf_export.job = Some(Job {
                    revision: self.revision,
                    rx,
                    cancel: Arc::new(AtomicBool::new(section == "cancelling")),
                    progress,
                    publishing: section == "publishing",
                });
            }
            "error" => {
                self.pdf_export.review = None;
                self.pdf_export.error =
                    Some("Diagnostic example: the destination could not be written".into());
            }
            "done" | "done_many" => {
                let (pages, omitted) = if section == "done" { (1, 1) } else { (3, 2) };
                self.pdf_export.review = None;
                self.notice = done_notice(
                    localization::locale_for_preference(self.preferences.display.language),
                    &Receipt {
                        path: "Diagnostic/Project.pdf".into(),
                        pages,
                        omitted,
                    },
                );
            }
            _ => return false,
        }
        true
    }
    pub(super) fn open_pdf_export(&mut self) {
        if self.live_shape_blocks_output() {
            return;
        }
        if self.pdf_export.active() || self.source_export_job.is_some() {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "export.already_running",
            );
            return;
        }
        self.pdf_export.error = None;
        self.pdf_export.review = Some(self.revision);
    }
    fn start_pdf_export(&mut self, scope: Scope, target: PathBuf) {
        let destination = match crate::plan_export::DestinationReview::capture(target, true) {
            Ok(target) => target,
            Err(error) => {
                self.pdf_export.error = Some(error);
                return;
            }
        };
        let revision = self.revision;
        let document = Arc::new(self.doc.clone());
        let selected = self.selected_ids();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let worker_cancel = cancel.clone();
        let worker_progress = progress.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                core::stage_reviewed(
                    document,
                    scope,
                    selected,
                    revision,
                    destination,
                    &worker_cancel,
                    &worker_progress,
                )
            }))
            .unwrap_or_else(|_| Err("PDF export preparation stopped unexpectedly".into()))
            .map(Box::new);
            let _ = tx.send(Event::Prepared(result));
        });
        self.pdf_export.job = Some(Job {
            revision,
            rx,
            cancel,
            progress,
            publishing: false,
        });
    }
    pub(super) fn poll_pdf_export(&mut self, ctx: &egui::Context) {
        if self.pdf_export.review.is_some_and(|r| r != self.revision) {
            self.pdf_export.review = None;
            self.notice = localization::text(ctx, "pdf_export.changed");
        }
        let Some(job) = &self.pdf_export.job else {
            return;
        };
        if job.revision != self.revision {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let event = match job.rx.try_recv() {
            Ok(e) => e,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                return;
            }
            Err(_) => Event::Published(Err("PDF export worker disconnected".into())),
        };
        let job = self.pdf_export.job.take().unwrap();
        match event {
            Event::Published(Ok(receipt)) => {
                self.notice = done_notice(localization::locale(ctx), &receipt)
            }
            Event::Prepared(Ok(staged))
                if job.revision == self.revision && !job.cancel.load(Ordering::Relaxed) =>
            {
                let (tx, rx) = mpsc::channel();
                let cancel = job.cancel.clone();
                let revision = job.revision;
                std::thread::spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        (*staged).publish(revision, &cancel)
                    }))
                    .unwrap_or_else(|_| {
                        Err("PDF publication stopped unexpectedly; verify destination".into())
                    });
                    let _ = tx.send(Event::Published(result));
                });
                self.pdf_export.job = Some(Job {
                    rx,
                    publishing: true,
                    ..job
                });
            }
            _ if job.revision != self.revision => {
                self.notice = localization::text(ctx, "pdf_export.changed")
            }
            _ if job.cancel.load(Ordering::Relaxed) => {
                self.notice = localization::text(ctx, "pdf_export.cancelled")
            }
            Event::Prepared(Err(error)) | Event::Published(Err(error)) => {
                self.notice = localization::text(ctx, "pdf_export.failed");
                self.pdf_export.error = Some(error);
            }
            Event::Prepared(Ok(_)) => self.notice = localization::text(ctx, "pdf_export.cancelled"),
        }
    }
    pub(super) fn pdf_export_ui(&mut self, ctx: &egui::Context) {
        if self.pdf_export.review.is_some() {
            let mut decision = None;
            let title = localization::text(ctx, "pdf_export.title");
            let response =
                form_controls::named_dialog(ctx, egui::Id::new("pdf-export-scope"), &title, |ui| {
                    ui.set_width(460.);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    ui.heading(&title);
                    ui.label(localization::text(ctx, "pdf_export.help"));
                    // More air between groups than between the choices.
                    ui.add_space(4.);
                    let has_selection = !self.selected_ids().is_empty();
                    let selection_required =
                        localization::text(ctx, "pdf_export.selection_required");
                    for (scope, key) in [
                        (Scope::Selection, "pdf_export.selection"),
                        (Scope::Page, "pdf_export.page"),
                        (Scope::Job, "pdf_export.job"),
                        (Scope::Project, "pdf_export.project"),
                    ] {
                        ui.add_enabled_ui(scope != Scope::Selection || has_selection, |ui| {
                            ui.radio_value(
                                &mut self.pdf_export.scope,
                                scope,
                                localization::text(ctx, key),
                            )
                        })
                        .inner
                        .on_disabled_hover_text(&selection_required);
                    }
                    ui.separator();
                    ui.label(localization::text(
                        ctx,
                        if self.pdf_export.scope == Scope::Selection {
                            "pdf_export.selection_help"
                        } else {
                            "pdf_export.pages_help"
                        },
                    ));
                    ui.label(localization::text(ctx, "pdf_export.exclusions"));
                    let unplaced = self
                        .doc
                        .objects
                        .iter()
                        .filter(|o| {
                            matches!(
                                o.location,
                                crate::document::ArtworkLocation::Unplaced { .. }
                            ) && (self.pdf_export.scope == Scope::Project
                                || self.doc.location_job(o.location) == Some(self.doc.active_job))
                        })
                        .count();
                    if unplaced > 0 && self.pdf_export.scope != Scope::Selection {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            localization::text_with(
                                ctx,
                                if unplaced == 1 {
                                    "pdf_export.unplaced.one"
                                } else {
                                    "pdf_export.unplaced.many"
                                },
                                &[("count", unplaced.to_string())],
                            ),
                        );
                    }
                    let can_save = self.pdf_export.scope != Scope::Selection || has_selection;
                    let actions = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                        footer.actions_with_text_and_reason(
                            ui,
                            can_save,
                            &localization::text(ctx, "cancel"),
                            &localization::text(ctx, "pdf_export.save"),
                            &selection_required,
                        )
                    });
                    if actions.cancel {
                        decision = Some(false);
                    }
                    if actions.apply {
                        decision = Some(true);
                    }
                });
            if response.should_close() {
                decision = Some(false);
            }
            if let Some(save) = decision {
                self.pdf_export.review = None;
                if save {
                    if let Some(target) = rfd::FileDialog::new()
                        .add_filter("PDF", &["pdf"])
                        .set_file_name("Project.pdf")
                        .save_file()
                    {
                        self.start_pdf_export(self.pdf_export.scope, target);
                        ctx.request_repaint();
                    }
                }
            }
        } else if let Some(job) = &self.pdf_export.job {
            let title = localization::text(ctx, "pdf_export.title");
            let response = form_controls::named_dialog(
                ctx,
                egui::Id::new("pdf-export-progress"),
                &title,
                |ui| {
                    let cancelled = job.cancel.load(Ordering::Relaxed);
                    let step = if cancelled {
                        "pdf_export.cancelling"
                    } else if job.publishing {
                        "pdf_export.publishing"
                    } else {
                        "pdf_export.preparing"
                    };
                    let stop = form_controls::export_waiting(ui, &title, step, !cancelled, |ui| {
                        let (done, total) = job.progress.counts();
                        if total > 0 {
                            // Beside the bar the count never sits on its fill.
                            ui.label(localization::text_with(
                                ctx,
                                if total == 1 {
                                    "pdf_export.progress.one"
                                } else {
                                    "pdf_export.progress.many"
                                },
                                &[("done", done.to_string()), ("total", total.to_string())],
                            ));
                            // An untouched bar stays empty: a rounded minimum fill
                            // would look like a slider handle.
                            let mut bar = egui::ProgressBar::new(done as f32 / total as f32)
                                .corner_radius(3.);
                            if done == 0 {
                                bar = bar.fill(Color32::TRANSPARENT);
                            }
                            ui.add(bar);
                        }
                    });
                    if stop {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                },
            );
            if response.should_close() {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        if let Some(error) = &self.pdf_export.error {
            if form_controls::export_failure_window(
                ctx,
                "pdf-export-error",
                "pdf_export.failed",
                "pdf_export.failed_help",
                error,
            ) {
                self.pdf_export.error = None;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pdf_export_scope_dialog_is_localized_and_escape_preserves_document() {
        use egui::accesskit::Role;

        for locale in [
            localization::UiLocale::Italian,
            localization::UiLocale::English,
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            localization::set_locale(&ctx, locale);
            let before = app.doc.clone();
            app.open_pdf_export();
            assert_eq!(app.pdf_export.scope, Scope::Project);
            assert!(app.menu_modal_open());
            for frame in 0..4 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 900.))),
                        events: if frame == 3 {
                            vec![egui::Event::Key {
                                key: Key::Escape,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: Default::default(),
                            }]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    },
                    |ctx| app.pdf_export_ui(ctx),
                );
                if frame == 2 {
                    let nodes: std::collections::HashMap<_, _> = output
                        .platform_output
                        .accesskit_update
                        .unwrap()
                        .nodes
                        .into_iter()
                        .collect();
                    let dialog = nodes
                        .values()
                        .find(|node| node.role() == Role::Dialog)
                        .unwrap();
                    let title = localization::text(&ctx, "pdf_export.title");
                    assert_eq!(dialog.label(), Some(title.as_str()));
                    let project = localization::text(&ctx, "pdf_export.project");
                    assert!(dialog
                        .children()
                        .iter()
                        .any(|id| nodes[id].label() == Some(project.as_str())));
                }
            }
            assert!(app.pdf_export.review.is_none());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            for key in [
                "pdf_export.selection",
                "pdf_export.page",
                "pdf_export.job",
                "pdf_export.project",
            ] {
                assert!(!localization::text(&ctx, key).starts_with("[missing:"));
            }
        }
    }
    #[test]
    fn pdf_progress_replaces_scope_in_the_accessibility_tree() {
        use egui::accesskit::Role;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        app.open_pdf_export();
        let (_worker, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        app.pdf_export.job = Some(Job {
            revision: app.revision,
            rx,
            cancel: cancel.clone(),
            progress: Arc::new(Progress::default()),
            publishing: false,
        });
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.pdf_export_ui(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let dialogs = |tree: egui::accesskit::TreeUpdate| {
            tree.nodes
                .into_iter()
                .filter(|(_, node)| node.role() == Role::Dialog)
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        let scopes = dialogs(frame(&mut app, vec![]));
        assert_eq!(scopes.len(), 1);
        let escape = || {
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        assert_eq!(dialogs(frame(&mut app, escape())), scopes);
        assert!(app.pdf_export.review.is_none());
        assert!(!cancel.load(Ordering::Relaxed));
        let update = frame(&mut app, vec![]);
        assert!(update.nodes.iter().any(|(id, _)| *id == update.focus));
        let progress = dialogs(update);
        assert_eq!(progress.len(), 1);
        assert_ne!(progress, scopes);
        frame(&mut app, escape());
        assert!(cancel.load(Ordering::Relaxed));
    }

    type Nodes = Vec<(egui::accesskit::NodeId, egui::accesskit::Node)>;

    fn frame(ctx: &egui::Context, app: &mut Studio, events: Vec<egui::Event>) -> Nodes {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 985.))),
                events,
                ..Default::default()
            },
            |ctx| app.pdf_export_ui(ctx),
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

    fn named<'a>(nodes: &'a Nodes, text: &str) -> &'a egui::accesskit::Node {
        &nodes
            .iter()
            .find(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
            .unwrap_or_else(|| panic!("no node named {text}"))
            .1
    }

    /// A real pointer press and release on the middle of a named control.
    fn click(ctx: &egui::Context, app: &mut Studio, text: &str) {
        let nodes = settle(ctx, app);
        let bounds = named(&nodes, text).bounds().unwrap();
        let at = Pos2::new(
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        );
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

    #[test]
    fn progress_footer_cancel_click_stops_the_job_and_counts_one_page() {
        let (ctx, mut app) = studio(localization::UiLocale::English);
        let before = app.doc.clone();
        app.open_pdf_export();
        assert!(app.show_pdf_export_state("progress"));
        let nodes = settle(&ctx, &mut app);
        named(&nodes, "0 / 1 page prepared");
        let cancel = localization::text(&ctx, "cancel");
        assert!(!named(&nodes, &cancel).is_disabled());
        click(&ctx, &mut app, &cancel);
        let job = app.pdf_export.job.as_ref().unwrap();
        assert!(job.cancel.load(Ordering::Relaxed));
        job.progress.total.store(3, Ordering::Relaxed);
        let nodes = settle(&ctx, &mut app);
        named(&nodes, "0 / 3 pages prepared");
        assert!(named(&nodes, &cancel).is_disabled());
        assert_eq!(app.doc, before);
    }

    #[test]
    fn error_window_shows_the_exact_detail_and_its_footer_closes_it() {
        let (ctx, mut app) = studio(localization::UiLocale::Italian);
        app.open_pdf_export();
        assert!(app.show_pdf_export_state("error"));
        let detail = app.pdf_export.error.clone().unwrap();
        let nodes = settle(&ctx, &mut app);
        assert!(!nodes
            .iter()
            .any(|(_, node)| node.value() == Some(detail.as_str())));
        let header = localization::text(&ctx, "generator.details");
        click(&ctx, &mut app, &header);
        // The collapsing body animates open.
        for _ in 0..30 {
            frame(&ctx, &mut app, vec![]);
        }
        named(&settle(&ctx, &mut app), &detail);
        let close = localization::text(&ctx, "close");
        click(&ctx, &mut app, &close);
        assert!(app.pdf_export.error.is_none());
        assert!(!app.pdf_export.active());
    }

    #[test]
    fn disabled_selection_export_states_its_reason() {
        for locale in [
            localization::UiLocale::Italian,
            localization::UiLocale::English,
        ] {
            let (ctx, mut app) = studio(locale);
            app.select_single(None);
            app.open_pdf_export();
            assert!(app.show_pdf_export_state("selection"));
            let nodes = settle(&ctx, &mut app);
            let save = named(&nodes, &localization::text(&ctx, "pdf_export.save"));
            assert!(save.is_disabled());
            assert_eq!(
                save.description(),
                Some(localization::text(&ctx, "pdf_export.selection_required").as_str())
            );
            assert!(named(&nodes, &localization::text(&ctx, "pdf_export.selection")).is_disabled());
        }
    }

    #[test]
    fn unplaced_warning_uses_singular_and_plural() {
        let (ctx, mut app) = studio(localization::UiLocale::Italian);
        for (count, expected) in [
            (1, "1 oggetto senza pagina: usa Selezione per esportarlo."),
            (2, "2 oggetti senza pagina: usa Selezione per esportarli."),
        ] {
            let id = app
                .doc
                .add("Loose", Geometry::Rectangle, [1., 1.], [2., 2.]);
            app.doc.move_objects_to_unplaced(&[id]).unwrap();
            app.open_pdf_export();
            named(&settle(&ctx, &mut app), expected);
            assert_eq!(
                count,
                app.doc
                    .objects
                    .iter()
                    .filter(|o| matches!(
                        o.location,
                        crate::document::ArtworkLocation::Unplaced { .. }
                    ))
                    .count()
            );
            app.pdf_export.review = None;
        }
    }

    #[test]
    fn done_notice_counts_pages_and_omissions_in_both_languages() {
        use crate::preferences::LanguagePreference;

        for (language, pages, omitted, expected) in [
            (
                LanguagePreference::Italian,
                1,
                1,
                "PDF esportato: 1 pagina · 1 oggetto escluso · out.pdf",
            ),
            (
                LanguagePreference::Italian,
                2,
                0,
                "PDF esportato: 2 pagine · 0 oggetti esclusi · out.pdf",
            ),
            (
                LanguagePreference::English,
                1,
                1,
                "PDF exported: 1 page · 1 excluded object · out.pdf",
            ),
            (
                LanguagePreference::English,
                3,
                2,
                "PDF exported: 3 pages · 2 excluded objects · out.pdf",
            ),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            localization::set_locale(&ctx, localization::locale_for_preference(language));
            let (worker, rx) = mpsc::channel();
            app.pdf_export.job = Some(Job {
                revision: app.revision,
                rx,
                cancel: Arc::new(AtomicBool::new(false)),
                progress: Arc::new(Progress::default()),
                publishing: true,
            });
            worker
                .send(Event::Published(Ok(Receipt {
                    path: "out.pdf".into(),
                    pages,
                    omitted,
                })))
                .unwrap();
            app.poll_pdf_export(&ctx);
            assert_eq!(app.notice, expected);
            assert!(!app.pdf_export.active());
        }
    }

    #[test]
    fn waiting_steps_name_the_pdf_export() {
        for (section, key) in [
            ("progress", "pdf_export.preparing"),
            ("publishing", "pdf_export.publishing"),
            ("cancelling", "pdf_export.cancelling"),
        ] {
            let (ctx, mut app) = studio(localization::UiLocale::Italian);
            app.open_pdf_export();
            assert!(app.show_pdf_export_state(section));
            let nodes = settle(&ctx, &mut app);
            let step = localization::text(&ctx, key);
            assert!(step.contains("PDF"), "{step}");
            named(&nodes, &step);
        }
    }

    #[test]
    fn pdf_export_stale_review_is_cancelled_without_publication() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.open_pdf_export();
        app.revision += 1;
        app.poll_pdf_export(&ctx);
        assert!(!app.pdf_export.active());
    }
}
