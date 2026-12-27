//! Bounded background artwork read/decode and revision-checked publication.
#[cfg(test)]
mod accessibility_tests;
mod font_choice;
mod own_pages;
mod pdf_review;
mod preparation;
mod progress;
mod svg_colors;
mod svg_fonts;
mod svg_review;
#[cfg(test)]
mod tests;

use super::*;
use crate::diagnostics::{ArtworkDropOutcome, EventKind};
#[cfg(test)]
use preparation::prepare_import_batch;
use preparation::prepare_import_batch_reporting;
use progress::ImportProgress;
use std::sync::atomic::AtomicU8;

#[derive(Debug)]
enum ImportNotice {
    Vectors(usize),
    Image,
    Artwork {
        vectors: usize,
        images: usize,
    },
    Pdf {
        pages: usize,
        vectors: usize,
        images: usize,
        glyphs: usize,
    },
}
#[derive(Debug)]
struct PreparedImport {
    document: Document,
    selection: Vec<u64>,
    notice: ImportNotice,
    raster_count: usize,
    /// SVG text left out and strokes drawn differently, awaiting review.
    changes: crate::svg_io::SvgChanges,
    /// Replacements the review may choose for missing fonts.
    fonts: font_choice::FontChoice,
    pdfs: Vec<PdfFile>,
    svg_colors: Vec<svg_colors::ColorMapping>,
    /// Pages made for the imported SVG files and what lies outside them.
    own_pages: own_pages::OwnPages,
}
pub(super) struct FileImportJob {
    revision: u64,
    cancel: Arc<AtomicBool>,
    stage: Arc<AtomicU8>,
    progress: Arc<ImportProgress>,
    rx: mpsc::Receiver<Result<PreparedImport, String>>,
}
impl Drop for FileImportJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
struct PdfFile {
    landing: Landing,
    name: String,
    proposal: crate::pdf_io::Proposal,
}
impl std::fmt::Debug for PdfFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfFile").field("name", &self.name).finish()
    }
}
pub(super) struct ImportReview {
    revision: u64,
    prepared: PreparedImport,
    pdf_preview: (usize, usize),
    pdf_texture: Option<(usize, usize, egui::TextureHandle)>,
    rejected_drop: Option<usize>,
}

impl ImportReview {
    /// Every difference between the file and what would be imported.
    fn show_changes(&mut self, ui: &mut egui::Ui) {
        let changes = &self.prepared.changes;
        let warning = ui.visuals().warn_fg_color;
        if !changes.missing_fonts.is_empty() {
            ui.colored_label(
                warning,
                localization::text(ui.ctx(), "svg_import.missing_fonts"),
            );
            egui::ScrollArea::vertical()
                .id_salt("svg-import-missing-fonts")
                .max_height(150.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for font in &changes.missing_fonts {
                        let line = missing_font_line(ui.ctx(), font);
                        font_choice::row(ui, &mut self.prepared.fonts, font, line);
                    }
                });
            if let Some((font, text)) = &self.prepared.fonts.refused {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    localization::text_with(
                        ui.ctx(),
                        "svg_import.font_refused",
                        &[
                            ("font", font.clone()),
                            ("text", text.chars().take(40).collect()),
                        ],
                    ),
                );
            }
        }
        for (count, key) in [
            (changes.omitted_texts, "svg_import.omitted_texts"),
            (changes.opaque_images, "svg_import.opaque_images"),
            (changes.gradient_images, "svg_import.gradient_images"),
            (changes.simplified_strokes, "svg_import.simplified_strokes"),
            (changes.evened_strokes, "svg_import.evened_strokes"),
            (changes.unhandled_effects, "svg_import.unhandled_effects"),
            (changes.omitted_elements, "svg_import.omitted_elements"),
        ] {
            if count > 0 {
                ui.colored_label(
                    warning,
                    localization::text_with(ui.ctx(), key, &[("count", count.to_string())]),
                );
            }
        }
        // Artwork the file draws outside its page: say so, and offer a Page
        // that holds all of it.
        let pages = &mut self.prepared.own_pages;
        if pages.outside > 0 {
            ui.colored_label(
                warning,
                localization::text_with(
                    ui.ctx(),
                    "svg_import.outside_page",
                    &[("count", pages.outside.to_string())],
                ),
            );
            for (extend, key) in [
                (false, "svg_import.page_as_file"),
                (true, "svg_import.page_extended"),
            ] {
                let label = localization::text(ui.ctx(), key);
                ui.radio_value(&mut pages.extend, extend, label);
            }
        }
    }

    fn show_rejected_drop(&self, ui: &mut egui::Ui) {
        if let Some(count) = self.rejected_drop {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                localization::text_with(
                    ui.ctx(),
                    "journey.import.drop_review_open",
                    &[("count", count.to_string())],
                ),
            );
        }
    }
}
/// Where imported artwork lands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Landing {
    /// A file import: each SVG on a Page of its own, a picture on the active Page.
    #[default]
    Standard,
    /// Pasted artwork: on the active Page, centred on the point when given.
    ActivePage(Option<[f64; 2]>),
}

impl Landing {
    /// Several pasted files step aside so they do not hide each other.
    fn stepped(self, index: usize) -> Self {
        match self {
            Self::ActivePage(Some([x, y])) => {
                let step = 10. * index as f64;
                Self::ActivePage(Some([x + step, y + step]))
            }
            other => other,
        }
    }
}

impl Studio {
    pub(super) fn import(&mut self, svg: bool) {
        self.import_at(svg, None);
    }

    pub(super) fn import_at(&mut self, svg: bool, anchor: Option<[f64; 2]>) {
        if self.machine_busy() {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.import.machine_busy",
            );
            return;
        }
        if self.import_job.is_some() || self.import_review.is_some() {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.import.pending",
            );
            return;
        }
        if !svg && anchor.is_none() {
            self.begin_content_placement(super::content_placement::ContentPlacementKind::Image);
            return;
        }
        let dialog = if svg {
            rfd::FileDialog::new().add_filter(
                localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.import.svg_filter",
                ),
                &["svg", "pdf"],
            )
        } else {
            rfd::FileDialog::new().add_filter(
                localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.import.image_filter",
                ),
                &["png", "jpg", "jpeg"],
            )
        };
        let Some(path) = dialog.pick_file() else {
            return;
        };
        self.start_file_import(vec![(path, svg)], anchor);
    }

    pub(super) fn dropped_artwork(&mut self, ctx: &egui::Context) {
        let files = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        if files.is_empty() {
            return;
        }
        let count = files.len();
        let locale = localization::locale_for_preference(self.preferences.display.language);
        if self.menu_modal_open()
            || self.project_io.is_busy()
            || self.machine_busy()
            || self.import_job.is_some()
            || self.independence_job.is_some()
            || self.text_editor.is_some()
            || self.image_editor.is_some()
            || self.node_editor.is_some()
            || self.copy_editor.is_some()
            || self.path_editing_editor.is_some()
            || self.scissors_editor.is_some()
            || self.text_path_editor.is_some()
            || self.code_editor.is_some()
            || self.optimization_editor.is_some()
            || self.artwork_clipboard.busy()
            || self.canvas_drag_active()
            || self.continuous_edit_active()
            || self.scale_handles.drag.is_some()
            || self.rotation_handles.drag.is_some()
        {
            let (key, outcome) = if let Some(review) = &mut self.import_review {
                review.rejected_drop = Some(count);
                (
                    "journey.import.drop_review_open",
                    ArtworkDropOutcome::ReviewOpen,
                )
            } else {
                ("journey.import.drop_busy", ArtworkDropOutcome::Busy)
            };
            self.notice = localization::text_with_for(locale, key, &[("count", count.to_string())]);
            self.diagnostics.record(EventKind::ArtworkDrop {
                files: count,
                outcome,
            });
            return;
        }
        // A completed OS drop may arrive without a matching mouse release.
        // Clear only transient input after the internal-gesture guards above;
        // synthesizing a release could click a control or finalize a document edit.
        ctx.input_mut(|input| {
            input.pointer = egui::PointerState::default();
            let keep = |event: &egui::Event| {
                !matches!(
                    event,
                    egui::Event::PointerButton { .. }
                        | egui::Event::PointerMoved(_)
                        | egui::Event::PointerGone
                        | egui::Event::MouseMoved(_)
                )
            };
            input.events.retain(keep);
            input.raw.events.retain(keep);
            input.raw.hovered_files.clear();
        });
        ctx.stop_dragging();
        let paths: Option<Vec<PathBuf>> = files.into_iter().map(|file| file.path).collect();
        let Some(paths) = paths.filter(|paths| {
            !paths.is_empty()
                && paths.len() <= 32
                && paths.iter().all(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| {
                            ["svg", "png", "jpg", "jpeg", "pdf"]
                                .iter()
                                .any(|kind| ext.eq_ignore_ascii_case(kind))
                        })
                })
        }) else {
            self.notice = localization::text_for(locale, "journey.import.drop_invalid");
            self.diagnostics.record(EventKind::ArtworkDrop {
                files: count,
                outcome: ArtworkDropOutcome::Invalid,
            });
            return;
        };
        self.diagnostics.record(EventKind::ArtworkDrop {
            files: count,
            outcome: ArtworkDropOutcome::Admitted,
        });
        self.start_file_import(
            paths
                .into_iter()
                .map(|path| {
                    let svg = path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
                    (path, svg)
                })
                .collect(),
            None,
        );
        ctx.request_repaint();
    }

    fn start_file_import(&mut self, paths: Vec<(PathBuf, bool)>, anchor: Option<[f64; 2]>) {
        self.start_file_import_landing(paths, anchor, Landing::Standard);
    }

    /// What stops a paste from starting an import now: the same as a drop.
    pub(super) fn paste_blocked(&self) -> bool {
        self.menu_modal_open()
            || self.project_io.is_busy()
            || self.machine_busy()
            || self.import_job.is_some()
            || self.import_review.is_some()
            || self.independence_job.is_some()
            || self.artwork_clipboard.busy()
            || self.canvas_drag_active()
            || self.continuous_edit_active()
    }

    pub(super) fn start_file_import_landing(
        &mut self,
        paths: Vec<(PathBuf, bool)>,
        anchor: Option<[f64; 2]>,
        landing: Landing,
    ) {
        let anchor = anchor.filter(|_| paths.len() == 1 && !paths[0].1);
        self.return_to_page_editing();
        self.finish_edit();
        self.cancel_drag();
        let document = self.doc.clone();
        let revision = self.revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let stage = Arc::new(AtomicU8::new(0));
        let progress = Arc::new(ImportProgress::new(&paths));
        let worker_progress = progress.clone();
        let (worker_cancel, worker_stage) = (cancel.clone(), stage.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = prepare_import_batch_reporting(
                document,
                &paths,
                &worker_cancel,
                &worker_stage,
                Some(&worker_progress),
                landing,
            )
            .and_then(|mut prepared| {
                if let Some(anchor) = anchor {
                    for object in &mut prepared.document.objects {
                        if prepared.selection.contains(&object.id) {
                            object.origin = anchor;
                        }
                    }
                    prepared.document.validate()?;
                }
                Ok(prepared)
            });
            let _ = tx.send(result);
        });
        self.import_job = Some(FileImportJob {
            revision,
            cancel,
            stage,
            progress,
            rx,
        });
        self.notice = localization::text_for(
            localization::locale_for_preference(self.preferences.display.language),
            "journey.import.reading",
        );
    }
    pub(super) fn cancel_file_import(&mut self) {
        if let Some(job) = &self.import_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.import_review = None;
    }
    pub(super) fn import_status_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.import_job {
            ui.spinner();
            ui.label(job.phase_label(ui.ctx()));
            if ui
                .small_button(localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.import.cancel",
                ))
                .clicked()
            {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self.import_review.is_some() && self.machine_busy() {
            ui.label(localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.import.ready_busy",
            ));
            if ui
                .small_button(localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.import.cancel",
                ))
                .clicked()
            {
                self.import_review = None;
            }
        }
    }
    /// Diagnostic views of the import review and refusal, from a synthetic
    /// file read through the real worker. Nothing is adopted without review.
    pub(super) fn show_artwork_import_state(&mut self, section: &str, file: Option<&str>) -> bool {
        // The review's own Import button, with the colours as they stand.
        if matches!(section, "confirm" | "confirm_extended") {
            let Some(mut review) = self.import_review.take() else {
                return false;
            };
            review.prepared.own_pages.extend = section == "confirm_extended";
            let defaults = self.preferences.layer_defaults.clone();
            self.confirm_import(review.prepared, move |prepared, cancel| {
                svg_colors::apply_colors(prepared, cancel, &defaults)
            });
            return true;
        }
        if !matches!(section, "review" | "error")
            || self.import_job.is_some()
            || self.import_review.is_some()
        {
            return false;
        }
        // A named file goes through the same import as a chosen one.
        if let Some(file) = file {
            self.start_file_import(vec![(file.into(), true)], None);
            return true;
        }
        let path = std::env::temp_dir().join(format!(
            "sparkline-diagnostic-{}-{section}.svg",
            std::process::id()
        ));
        // The refusal left is a file with nothing to bring in.
        let body = if section == "review" {
            r##"<path fill="none" stroke="#000000" stroke-linejoin="bevel" style="stroke-opacity:0.5" d="M2 2H38V38H2Z"/><path fill="none" stroke="#ff0000" d="M8 20H32"/><text x="8" y="14" font-family="Sample Missing Face">Sample</text><image x="10" y="24" width="10" height="10" opacity="0.5" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAE0lEQVR42mPQ0NA4ceIEAxADWQAnbgWha8excgAAAABJRU5ErkJggg=="/><use href="#none"/>"##
        } else {
            ""
        };
        let source = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="40mm" viewBox="0 0 40 40">{body}</svg>"##
        );
        if std::fs::write(&path, source).is_err() {
            return false;
        }
        self.start_file_import(vec![(path, true)], None);
        true
    }

    /// A refused import stays on screen until dismissed.
    fn import_failure_ui(&mut self, ctx: &egui::Context) {
        let Some(detail) = &self.import_failure else {
            return;
        };
        if super::form_controls::export_failure_window(
            ctx,
            "artwork-import-error",
            "journey.import.failed_title",
            failure_help(detail),
            detail,
        ) {
            self.import_failure = None;
        }
    }

    pub(super) fn poll_file_import(&mut self, ctx: &egui::Context) {
        self.import_failure_ui(ctx);
        if let Some(job) = &self.import_job {
            if self.close_origin.is_some() || ctx.input(|i| i.key_pressed(Key::Escape)) {
                job.cancel.store(true, Ordering::Relaxed);
            }
            match job.rx.try_recv() {
                Ok(result) => {
                    ctx.request_repaint();
                    let job = self.import_job.take().expect("present import job");
                    if job.cancel.load(Ordering::Relaxed) {
                        self.notice = localization::text_for(
                            localization::locale_for_preference(self.preferences.display.language),
                            "journey.import.cancelled",
                        );
                    } else if job.revision != self.revision {
                        self.notice = localization::text_for(
                            localization::locale_for_preference(self.preferences.display.language),
                            "journey.import.stale",
                        );
                    } else {
                        match result {
                            Ok(prepared)
                                if prepared.raster_count > 0
                                    || prepared.changes.needs_review()
                                    || prepared.own_pages.outside > 0
                                    || !prepared.pdfs.is_empty()
                                    || !prepared.svg_colors.is_empty() =>
                            {
                                self.notice = self.notice_text("journey.import.ready_review");
                                self.import_review = Some(ImportReview {
                                    revision: job.revision,
                                    prepared,
                                    pdf_preview: (0, 0),
                                    pdf_texture: None,
                                    rejected_drop: None,
                                })
                            }
                            Ok(prepared) => self.adopt_import(prepared),
                            Err(error) => {
                                self.import_failure = Some(error.clone());
                                self.fail_notice("import.notice.failed", error)
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.import_job = None;
                    self.fail_notice(
                        "import.notice.worker_failed",
                        "Import worker stopped unexpectedly",
                    );
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(30));
                }
            }
        }
        if self.machine_busy() {
            return;
        }
        let Some(mut review) = self.import_review.take() else {
            return;
        };
        if review.revision != self.revision {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.import.review_stale",
            );
            return;
        }
        if !review.prepared.pdfs.is_empty() {
            self.pdf_import_review(ctx, review);
            return;
        }
        if !review.prepared.svg_colors.is_empty() {
            self.svg_import_review(ctx, review);
            return;
        }
        let mut decision = None;
        let title = self.notice_text("journey.import.review_title");
        let response = crate::app::form_controls::named_dialog(
            ctx,
            egui::Id::new("svg-vectors-only-review"),
            &title,
            |ui| {
                ui.set_max_width(440.0);
                ui.heading(&title);
                review.show_rejected_drop(ui);
                let (vectors, images) = match &review.prepared.notice {
                    ImportNotice::Vectors(count) => (*count, 0),
                    ImportNotice::Image => (0, 1),
                    ImportNotice::Artwork { vectors, images }
                    | ImportNotice::Pdf {
                        vectors, images, ..
                    } => (*vectors, *images),
                };
                ui.label(localization::text_with(
                    ctx,
                    if images > 0 {
                        "journey.import.mixed_review_counts"
                    } else {
                        "journey.import.review_counts"
                    },
                    &[
                        ("vectors", vectors.to_string()),
                        ("images", images.to_string()),
                    ],
                ));
                if review.prepared.raster_count > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        localization::text_with(
                            ctx,
                            "svg_import.omitted_images",
                            &[("count", review.prepared.raster_count.to_string())],
                        ),
                    );
                }
                review.show_changes(ui);
                ui.label(localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.import.review_help",
                ));
                ui.horizontal(|ui| {
                    if ui.button(localization::text(ctx, "cancel")).clicked() {
                        decision = Some(false);
                    }
                    if ui
                        .button(localization::text_for(
                            localization::locale_for_preference(self.preferences.display.language),
                            if images > 0 {
                                "journey.import.supported_artwork"
                            } else {
                                "journey.import.vectors_only"
                            },
                        ))
                        .clicked()
                    {
                        decision = Some(true);
                    }
                });
            },
        );
        // An open font list takes Escape first.
        if response.should_close()
            || (!response.any_popup_open && ctx.input(|input| input.key_pressed(Key::Escape)))
        {
            decision = Some(false);
        }
        match decision {
            Some(true) if review.prepared.fonts.chosen.is_empty() => {
                self.adopt_import(review.prepared)
            }
            Some(true) => self.confirm_import(review.prepared, |mut prepared, _| {
                prepared.raster_count = 0;
                prepared.changes = Default::default();
                Ok(prepared)
            }),
            Some(false) => {
                self.notice = localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.import.review_cancelled",
                )
            }
            None => self.import_review = Some(review),
        }
    }
    /// Apply the font choices, then finish the reviewed import off the UI
    /// thread. A refused choice returns the same review.
    fn confirm_import(
        &mut self,
        prepared: PreparedImport,
        finalize: impl FnOnce(PreparedImport, &AtomicBool) -> Result<PreparedImport, String>
            + Send
            + 'static,
    ) {
        self.start_import_finalization(prepared, move |prepared, cancel| {
            let prepared = font_choice::apply_choices(prepared, cancel)?;
            if prepared.fonts.refused.is_some() {
                return Ok(prepared);
            }
            finalize(own_pages::extend(prepared, cancel)?, cancel)
        });
    }

    fn start_import_finalization(
        &mut self,
        prepared: PreparedImport,
        finalize: impl FnOnce(PreparedImport, &AtomicBool) -> Result<PreparedImport, String>
            + Send
            + 'static,
    ) {
        let revision = self.revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let stage = Arc::new(AtomicU8::new(2));
        let (tx, rx) = mpsc::channel();
        let worker_cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let result = finalize(prepared, &worker_cancel);
            let _ = tx.send(result);
        });
        self.import_job = Some(FileImportJob {
            revision,
            cancel,
            stage,
            progress: Arc::new(ImportProgress::new(&[])),
            rx,
        });
        self.notice = self.notice_text("journey.import.validating");
    }
    fn adopt_import(&mut self, prepared: PreparedImport) {
        let image = matches!(prepared.notice, ImportNotice::Image);
        let page = self.doc.active_page;
        let before = std::mem::replace(&mut self.doc, prepared.document);
        if self.commit_change(before) {
            // An import that brought its own Page is shown whole.
            if self.doc.active_page != page {
                self.fit = true;
                self.fit_artwork = true;
            }
            let imported: std::collections::HashSet<_> = prepared.selection.into_iter().collect();
            self.selection = self
                .doc
                .active_objects()
                .filter(|object| imported.contains(&object.id))
                .map(|object| object.id)
                .collect();
            self.selected = self.selection.iter().next().copied();
            if image {
                self.open_image_editor(false);
            }
            let active = localization::locale_for_preference(self.preferences.display.language);
            let summary = match prepared.notice {
                ImportNotice::Vectors(count) => localization::text_with_for(
                    active,
                    "journey.import.vectors_done",
                    &[("count", count.to_string())],
                ),
                ImportNotice::Image => localization::text_for(active, "journey.import.image_done"),
                ImportNotice::Pdf {
                    pages,
                    vectors,
                    images,
                    glyphs,
                } => localization::text_with_for(
                    active,
                    if pages == 1 {
                        "pdf_import.done_one"
                    } else {
                        "pdf_import.done"
                    },
                    &[
                        ("pages", pages.to_string()),
                        ("vectors", vectors.to_string()),
                        ("images", images.to_string()),
                        ("glyphs", glyphs.to_string()),
                    ],
                ),
                ImportNotice::Artwork { vectors, images } => localization::text_with_for(
                    active,
                    "journey.import.artwork_done",
                    &[
                        ("vectors", vectors.to_string()),
                        ("images", images.to_string()),
                    ],
                ),
            };
            let mut assigned = 0;
            let mut unassigned = 0;
            for object in self
                .doc
                .objects
                .iter()
                .filter(|object| imported.contains(&object.id))
            {
                if object.processing_assigned {
                    assigned += 1;
                } else {
                    unassigned += 1;
                }
            }
            let assignment = localization::text_with_for(
                active,
                "journey.import.assignment_counts",
                &[
                    ("assigned", assigned.to_string()),
                    ("unassigned", unassigned.to_string()),
                ],
            );
            self.notice = format!("{summary} · {assignment}");
        }
    }
}
/// One missing family with the first texts that use it.
fn missing_font_line(ctx: &egui::Context, font: &crate::svg_io::MissingFont) -> String {
    const SHOWN: usize = 3;
    let texts = font
        .texts
        .iter()
        .take(SHOWN)
        .map(|text| format!("“{}”", text.chars().take(40).collect::<String>()))
        .collect::<Vec<_>>()
        .join(", ");
    let more = font.texts.len().saturating_sub(SHOWN);
    localization::text_with(
        ctx,
        if more == 0 {
            "svg_import.missing_font"
        } else {
            "svg_import.missing_font_more"
        },
        &[
            ("font", font.family.clone()),
            ("texts", texts),
            ("more", more.to_string()),
        ],
    )
}

/// What the operator can do about a known refusal; the exact reason stays in
/// Details.
fn failure_help(detail: &str) -> &'static str {
    let has = |needle: &str| detail.contains(needle);
    if has("transparency")
        || has("unsupported effect")
        || has("does not support the")
        || has("filters")
        || has("masks")
        || has("clip paths")
    {
        "journey.import.help_effect"
    } else if has("gradients or patterns") || has("paint must be a solid color") {
        "journey.import.help_paint"
    } else if has("dashed") {
        "journey.import.help_dashed"
    } else if has("no supported vector paths") {
        "journey.import.help_empty"
    } else if has("4 MB") || has("1,000 paths") || has("budget") {
        "journey.import.help_size"
    } else if has("reused symbol") || has("stylesheet") {
        "journey.import.help_structure"
    } else {
        "journey.import.failed_help"
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Import cancelled".into())
    } else {
        Ok(())
    }
}
