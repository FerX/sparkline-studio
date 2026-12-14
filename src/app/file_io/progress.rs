//! Presentation of measured import work; no document mutation or duration estimates.
use super::*;
use std::{sync::atomic::AtomicU64, time::Instant};

pub(super) struct ImportProgress {
    names: Vec<String>,
    counts: AtomicU64,
    started: Instant,
}
impl ImportProgress {
    pub(super) fn new(paths: &[(PathBuf, bool)]) -> Self {
        Self {
            names: paths
                .iter()
                .map(|(path, _)| {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            counts: AtomicU64::new(0),
            started: Instant::now(),
        }
    }
    pub(super) fn publish(&self, file: usize, completed: usize, total: usize) {
        // Admitted batches have at most 32 files and PDFs at most 64 pages.
        self.counts.store(
            ((file as u64) << 32) | ((total as u64) << 16) | completed as u64,
            Ordering::Relaxed,
        );
    }
    fn snapshot(&self) -> (usize, usize, usize) {
        let counts = self.counts.load(Ordering::Relaxed);
        (
            (counts >> 32) as usize,
            (counts & 0xffff) as usize,
            ((counts >> 16) & 0xffff) as usize,
        )
    }
}
impl FileImportJob {
    pub(super) fn phase_label(&self, ctx: &egui::Context) -> String {
        let key = if self.cancel.load(Ordering::Relaxed) {
            "preview_progress.cancelling"
        } else if self.progress.names.is_empty() {
            "journey.import.assembling"
        } else {
            match self.stage.load(Ordering::Relaxed) {
                0 => "journey.import.reading",
                1 => "journey.import.decoding",
                2 => "journey.import.validating",
                _ => "journey.import.pdf_reading",
            }
        };
        localization::text(ctx, key)
    }
}
impl Studio {
    pub(in crate::app) fn import_progress_modal(&self, ctx: &egui::Context) {
        let Some(job) = &self.import_job else { return };
        let title = localization::text(ctx, "journey.import.loading_title");
        let response = crate::app::form_controls::named_dialog(
            ctx,
            egui::Id::new("artwork-import-progress"),
            &title,
            |ui| import_progress_body(ui, ctx, job, &title),
        );
        if response.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}
fn import_progress_body(ui: &mut egui::Ui, ctx: &egui::Context, job: &FileImportJob, title: &str) {
    ui.set_width(440.);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    ui.heading(title);
    let (file, completed, total) = job.progress.snapshot();
    if let Some(name) = job.progress.names.get(file) {
        ui.label(localization::text_with(
            ctx,
            "journey.import.current_file",
            &[
                ("current", (file + 1).to_string()),
                ("total", job.progress.names.len().to_string()),
            ],
        ));
        ui.strong(name);
    }
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(job.phase_label(ctx));
    });
    if !job.cancel.load(Ordering::Relaxed) && job.stage.load(Ordering::Relaxed) >= 3 && total > 0 {
        ui.add(
            egui::ProgressBar::new(completed as f32 / total as f32).text(localization::text_with(
                ctx,
                "journey.import.pdf_pages",
                &[
                    ("completed", completed.to_string()),
                    ("total", total.to_string()),
                ],
            )),
        );
    }
    ui.label(localization::text_with(
        ctx,
        "journey.import.elapsed",
        &[(
            "seconds",
            job.progress.started.elapsed().as_secs().to_string(),
        )],
    ));
    ui.label(localization::text(ctx, "journey.import.loading_help"));
    if ui
        .add_enabled(
            !job.cancel.load(Ordering::Relaxed),
            egui::Button::new(localization::text(ctx, "journey.import.cancel")),
        )
        .clicked()
    {
        job.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn import_loading_tracks_real_pages_resets_files_and_escape_preserves_document() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let before = studio.doc.clone();
        let paths = vec![
            (PathBuf::from("first.pdf"), false),
            (PathBuf::from("second.png"), false),
        ];
        let progress = Arc::new(ImportProgress::new(&paths));
        progress.publish(0, 3, 8);
        assert_eq!(progress.snapshot(), (0, 3, 8));
        let (tx, rx) = mpsc::channel();
        studio.import_job = Some(FileImportJob {
            revision: studio.revision,
            cancel: Arc::new(AtomicBool::new(false)),
            stage: Arc::new(AtomicU8::new(6)),
            progress: progress.clone(),
            rx,
        });
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                studio.import_progress_modal(ctx)
            });
            assert!(!output.shapes.is_empty());
        }
        progress.publish(1, 0, 0);
        assert_eq!(progress.snapshot(), (1, 0, 0));
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| studio.import_progress_modal(ctx));
        assert!(studio
            .import_job
            .as_ref()
            .unwrap()
            .cancel
            .load(Ordering::Relaxed));
        tx.send(Err("Import cancelled".into())).unwrap();
        studio.poll_file_import(&ctx);
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        assert!(studio.import_job.is_none());
    }
}
