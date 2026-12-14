//! Immutable file snapshot, coalesced parsing and explicit read-only import review.
use crate::app::{
    editor_footer::EditorFooter,
    localization::{text as tr, text_with},
};
use crate::variable_text::Dataset;
use eframe::egui::{self, Key};
use std::sync::{atomic::AtomicBool, mpsc};
use std::{
    io::Read,
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
};
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

#[cfg(test)]
use crate::variable_text::import_data::decode;
use crate::variable_text::import_data::{suggest_delimiter, Encoding};
struct Reply {
    delimiter: char,
    raw: Option<Arc<[u8]>>,
    parsed: Result<(String, Dataset), String>,
}
struct Job {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Reply>,
}
pub(super) struct Candidate {
    pub text: String,
    pub delimiter: char,
    pub dataset: Dataset,
    pub encoding: Encoding,
    pub original_bytes: usize,
    pub display_name: String,
}
pub(super) enum Action {
    None,
    Cancel,
    Accept(Candidate),
}
pub(super) struct Review {
    path: PathBuf,
    raw: Option<Arc<[u8]>>,
    encoding: Encoding,
    delimiter: char,
    job: Option<Job>,
    restart: bool,
    candidate: Option<(String, Dataset)>,
    error: Option<String>,
}
impl Review {
    pub(super) fn new(path: PathBuf) -> Self {
        let delimiter = if path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("tsv"))
        {
            '\t'
        } else {
            ','
        };
        let mut value = Self {
            path,
            raw: None,
            encoding: Encoding::Utf8,
            delimiter,
            job: None,
            restart: false,
            candidate: None,
            error: None,
        };
        value.start();
        value
    }
    pub(super) fn from_text(text: String, delimiter: char) -> Self {
        let mut review = Self {
            path: PathBuf::from("CSV-TSV"),
            raw: Some(text.into_bytes().into()),
            encoding: Encoding::Utf8,
            delimiter,
            job: None,
            restart: false,
            candidate: None,
            error: None,
        };
        review.start();
        review
    }
    fn start(&mut self) {
        self.candidate = None;
        self.error = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
            self.restart = true;
            return;
        }
        self.restart = false;
        let path = self.path.clone();
        let snapshot = self.raw.clone();
        let guess_delimiter = snapshot.is_none();
        let encoding = self.encoding;
        let delimiter = self.delimiter;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = cancel.clone();
        let (tx, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let raw = match snapshot
                .map(Ok)
                .unwrap_or_else(|| read_snapshot(&path, &worker))
            {
                Ok(raw) => raw,
                Err(error) => {
                    let _ = tx.send(Reply {
                        delimiter,
                        raw: None,
                        parsed: Err(error),
                    });
                    return;
                }
            };
            let delimiter = if guess_delimiter {
                match suggest_delimiter(&raw, delimiter, &worker) {
                    Ok(value) => value,
                    Err(error) => {
                        let _ = tx.send(Reply {
                            delimiter,
                            raw: Some(raw),
                            parsed: Err(error),
                        });
                        return;
                    }
                }
            } else {
                delimiter
            };
            let parsed =
                crate::variable_text::import_data::prepare(&raw, encoding, delimiter, &worker);
            let _ = tx.send(Reply {
                delimiter,
                raw: Some(raw),
                parsed,
            });
        });
        self.job = Some(Job { cancel, receiver });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.take() else {
            return;
        };
        match job.receiver.try_recv() {
            Ok(reply) => {
                self.raw = reply.raw.or_else(|| self.raw.take());
                if self.restart {
                    self.start();
                } else {
                    self.delimiter = reply.delimiter;
                    match reply.parsed {
                        Ok(candidate) => self.candidate = Some(candidate),
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => self.job = Some(job),
            Err(mpsc::TryRecvError::Disconnected) => {
                if self.restart {
                    self.start();
                } else {
                    self.error = Some(tr(ctx, "generator.worker_stopped"));
                }
            }
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
    pub(super) fn show(&mut self, ctx: &egui::Context) -> Action {
        self.poll(ctx);
        let mut action = Action::None;
        let modal = egui::Modal::new(egui::Id::new("variable-import-review"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 40.).clamp(600., 950.));
                ui.set_height((ctx.screen_rect().height() - 40.).clamp(400., 640.));
                ui.heading(tr(ctx, "variable.review_import"));
                ui.label(self.path.file_name().unwrap_or_default().to_string_lossy());
                let footer = EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                let parent_ui = ui;
                let ui = &mut body;
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label(tr(ctx, "variable.encoding"));
                    egui::ComboBox::from_id_salt("import-encoding")
                        .selected_text(self.encoding.name())
                        .show_ui(ui, |ui| {
                            for encoding in
                                [Encoding::Utf8, Encoding::Windows1252, Encoding::Latin1]
                            {
                                changed |= ui
                                    .selectable_value(&mut self.encoding, encoding, encoding.name())
                                    .changed();
                            }
                        });
                    ui.label(tr(ctx, "variable.delimiter"));
                    egui::ComboBox::from_id_salt("import-delimiter")
                        .selected_text(match self.delimiter {
                            ';' => tr(ctx, "variable.semicolon"),
                            '\t' => tr(ctx, "variable.tab"),
                            _ => tr(ctx, "variable.comma"),
                        })
                        .show_ui(ui, |ui| {
                            for (delimiter, key) in [
                                (',', "variable.comma"),
                                (';', "variable.semicolon"),
                                ('\t', "variable.tab"),
                            ] {
                                changed |= ui
                                    .selectable_value(&mut self.delimiter, delimiter, tr(ctx, key))
                                    .changed();
                            }
                        });
                });
                if changed {
                    self.start();
                }
                ui.separator();
                if let Some((_, data)) = &self.candidate {
                    ui.label(text_with(
                        ctx,
                        "variable.data_summary",
                        &[
                            ("fields", data.fields.len().to_string()),
                            ("rows", data.rows.len().to_string()),
                        ],
                    ));
                    let height = (ui.available_height() - 65.).max(100.);
                    let columns = data.fields.len().max(1);
                    let gap = ui.spacing().item_spacing.x;
                    let cell_width = ((ui.available_width()
                        - ui.spacing().scroll.bar_width
                        - gap * (columns - 1) as f32)
                        / columns as f32)
                        .max(160.);
                    egui::ScrollArea::horizontal()
                        .id_salt("import-columns")
                        .show(ui, |ui| {
                            ui.set_min_width(columns as f32 * (cell_width + gap) - gap);
                            ui.horizontal(|ui| {
                                for field in &data.fields {
                                    readonly_cell(ui, &field.label, cell_width, 24.);
                                }
                            });
                            egui::ScrollArea::vertical()
                                .id_salt("import-rows")
                                .max_height(height)
                                .show_rows(ui, 44., data.rows.len(), |ui, range| {
                                    for row in &data.rows[range] {
                                        ui.horizontal(|ui| {
                                            for value in &row.values {
                                                readonly_cell(ui, value, cell_width, 44.);
                                            }
                                        });
                                    }
                                });
                        });
                    ui.label(tr(ctx, "variable.review_mapping"));
                } else if self.job.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(ctx, "variable.reading_import"));
                    });
                }
                if let Some(error) = &self.error {
                    crate::app::form_controls::error_details(ui, "variable.import_error", error);
                }
                let buttons =
                    footer.actions(parent_ui, self.candidate.is_some() && self.job.is_none());
                if buttons.apply {
                    let (text, dataset) = self.candidate.take().expect("reviewed candidate exists");
                    action = Action::Accept(Candidate {
                        text,
                        delimiter: self.delimiter,
                        dataset,
                        encoding: self.encoding,
                        original_bytes: self.raw.as_ref().map_or(0, |raw| raw.len()),
                        display_name: self
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    });
                }
                if buttons.cancel {
                    action = Action::Cancel;
                }
            });
        if modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            action = Action::Cancel;
        }
        action
    }
}
impl Drop for Review {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn readonly_cell(ui: &mut egui::Ui, value: &str, width: f32, height: f32) {
    let mut job = egui::text::LayoutJob::simple(
        value.chars().take(256).collect(),
        egui::TextStyle::Body.resolve(ui.style()),
        ui.visuals().text_color(),
        width,
    );
    job.wrap.max_rows = if height > 24. { 2 } else { 1 };
    job.wrap.break_anywhere = true;
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_size(egui::vec2(width, height));
            ui.add(egui::Label::new(job));
        },
    )
    .response
    .on_hover_ui(|ui| {
        const EXCERPT_CHARACTERS: usize = 4096;
        let mut characters = value.chars();
        let excerpt: String = characters.by_ref().take(EXCERPT_CHARACTERS).collect();
        let truncated = characters.next().is_some();
        ui.set_max_width(420.);
        egui::ScrollArea::vertical()
            .id_salt("variable-import-cell-detail")
            .max_height(160.)
            .show(ui, |ui| {
                ui.add(egui::Label::new(excerpt).selectable(true).wrap());
            });
        if truncated {
            ui.label(tr(ui.ctx(), "variable.cell_excerpt"));
        }
    });
}

fn read_snapshot(path: &std::path::Path, cancel: &AtomicBool) -> Result<Arc<[u8]>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled".into());
        }
        let count = file.read(&mut chunk).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_FILE_BYTES {
            return Err("Import exceeds the 64 MiB file limit".into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    Ok(bytes.into())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn wait(review: &mut Review) {
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while review.job.is_some() {
            review.poll(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    #[test]
    fn delimiter_suggestion_ignores_quoted_payload_and_header_separators() {
        let cancel = AtomicBool::new(false);
        for (input, expected) in [
            (
                b"Name,Note\n0007,\"Caff\xc3\xa8\nsecond line\"\nX,\"literal; semicolon\"\n"
                    .as_slice(),
                ',',
            ),
            (b"\"Name; note\",Code\r\nA,0007\r\n".as_slice(), ','),
            (b"\"Name\"\";note\",Code\nA,0007".as_slice(), ','),
            (b"\"Name\n;note\",Code\nA,0007".as_slice(), ','),
            (b"Name;Code\n\"a,b\";0007".as_slice(), ';'),
            (b"\xef\xbb\xbfName\tCode\n\"a;b,c\"\t0007".as_slice(), '\t'),
        ] {
            assert_eq!(suggest_delimiter(input, ',', &cancel).unwrap(), expected);
        }
    }

    #[test]
    fn ambiguous_incomplete_and_bounded_headers_preserve_default_and_cancel() {
        let cancel = AtomicBool::new(false);
        for input in [
            b"Name\nsemi;colon".as_slice(),
            b"Name,Note;Code\n",
            b"\"Name;Code",
        ] {
            assert_eq!(suggest_delimiter(input, '\t', &cancel).unwrap(), '\t');
        }
        let mut long = vec![b'a'; 64 * 1024 + 1];
        long[2] = b';';
        assert_eq!(suggest_delimiter(&long, ',', &cancel).unwrap(), ',');
        cancel.store(true, Ordering::Relaxed);
        assert!(suggest_delimiter(b"Name,Code\nA,0007", ',', &cancel).is_err());
    }

    #[test]
    #[ignore = "Explicit resource qualification; run in a separate measured process"]
    fn large_import_resource_qualification_235() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large.csv");
        let mut input = String::from("Name,Note\n");
        let note = "é".repeat(128);
        for row in 0..100_000 {
            input.push_str(&format!("{row:06},\"{note}; literal\"\n"));
        }
        std::fs::write(&path, &input).unwrap();
        let bytes = input.len();
        drop(input);
        let started = std::time::Instant::now();
        let mut review = Review::new(path.clone());
        let ctx = egui::Context::default();
        let deadline = started + std::time::Duration::from_secs(30);
        while review.job.is_some() {
            review.poll(&ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "import worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let elapsed = started.elapsed();
        assert_eq!(review.delimiter, ',');
        let data = &review.candidate.as_ref().expect("valid large import").1;
        assert_eq!(data.rows.len(), 100_000);
        assert_eq!(data.rows[0].values[0], "000000");
        assert_eq!(data.rows[99_999].values[0], "099999");
        assert_eq!(data.rows[99_999].values[1], format!("{note}; literal"));
        drop(review);
        let mut review = Review::new(path);
        let job = review.job.take().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let cancelled = std::time::Instant::now();
        job.cancel.store(true, Ordering::Release);
        let reply = job
            .receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let cancel_elapsed = cancelled.elapsed();
        assert!(
            reply.parsed.is_err(),
            "cancelled active import must not be acceptable"
        );
        println!(
            "RESOURCE235 bytes={bytes} rows=100000 import_ms={:.3} cancellation_ms={:.3}",
            elapsed.as_secs_f64() * 1000.,
            cancel_elapsed.as_secs_f64() * 1000.
        );
    }

    #[test]
    fn strict_encodings_preserve_accents_bom_newlines_and_undefined_bytes() {
        let cancel = AtomicBool::new(false);
        assert_eq!(
            decode(b"\xef\xbb\xbfName\nCaf\xc3\xa8", Encoding::Utf8, &cancel).unwrap(),
            "\u{feff}Name\nCafè"
        );
        assert_eq!(
            decode(b"\x80\xe8\x93", Encoding::Windows1252, &cancel).unwrap(),
            "€è“"
        );
        assert_eq!(
            decode(b"\x80\xe8", Encoding::Latin1, &cancel).unwrap(),
            "\u{80}è"
        );
        assert!(decode(b"\x81", Encoding::Windows1252, &cancel).is_err());
        assert!(decode(b"\xe8", Encoding::Utf8, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(decode(b"Name\nA", Encoding::Utf8, &cancel).is_err());
    }
    #[test]
    fn snapshot_options_are_coalesced_and_never_reread_a_changed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.csv");
        std::fs::write(&path, b"Name;Code\n\"Gi\xc3\xa0\nCaff\xc3\xa8\";0007\n").unwrap();
        let mut review = Review::new(path.clone());
        wait(&mut review);
        assert_eq!(review.delimiter, ';');
        let data = &review.candidate.as_ref().unwrap().1;
        assert_eq!(data.rows[0].values, ["Già\nCaffè", "0007"]);
        let old_id = data.rows[0].id.clone();
        std::fs::write(path, b"Changed\nNot the reviewed bytes").unwrap();
        review.delimiter = ',';
        review.start();
        let first = review.job.as_ref().unwrap().cancel.clone();
        review.delimiter = '\t';
        review.start();
        review.delimiter = ';';
        review.start();
        assert!(first.load(Ordering::Relaxed));
        assert!(review.candidate.is_none());
        wait(&mut review);
        let data = &review.candidate.as_ref().unwrap().1;
        assert_eq!(data.rows[0].values, ["Già\nCaffè", "0007"]);
        assert_ne!(data.rows[0].id, old_id);
        assert_eq!(data.fields.len(), 2);
        let ids = data
            .fields
            .iter()
            .map(|f| &f.id)
            .chain(data.rows.iter().map(|r| &r.id))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), 3);
    }
    #[test]
    fn malformed_input_and_cancel_never_provide_an_acceptable_candidate() {
        let mut review = Review::from_text("Name,Code\n\"unterminated".into(), ',');
        wait(&mut review);
        assert!(review.candidate.is_none());
        assert!(review.error.is_some());
        let cancel = AtomicBool::new(true);
        assert!(
            crate::variable_text::parse_delimited_cancellable("Name\nA", ',', &cancel).is_err()
        );
        let review = Review::from_text("Name\nA".into(), ',');
        let flag = review.job.as_ref().unwrap().cancel.clone();
        drop(review);
        assert!(flag.load(Ordering::Relaxed));
    }
}
