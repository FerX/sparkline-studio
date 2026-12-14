//! Editor-owned font choices. Comparison windows receive snapshots, not ownership.
use super::{SelectedFont, TextKind};
use crate::{
    font_catalog::{
        stroke_library::{self, StrokeEntry},
        FontCatalog, FontId, FontStyle, ScanReport,
    },
    text::BundledSingleLineFont,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

struct Worker<T> {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<T, String>>,
}
impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl<T: Send + 'static> Worker<T> {
    fn start(work: impl FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = work(&worker_cancel);
            if !worker_cancel.load(Ordering::Acquire) {
                let _ = sender.send(result);
            }
        });
        Self { cancel, receiver }
    }
    fn poll(&self) -> Option<Result<T, String>> {
        match self.receiver.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Font worker stopped unexpectedly".into()))
            }
        }
    }
}

struct Selection {
    font: SelectedFont,
    outline: Option<FontCatalog>,
    stroke: Option<StrokeEntry>,
}

pub(in crate::app) struct FontSession {
    pub catalog: Arc<FontCatalog>,
    pub strokes: Vec<StrokeEntry>,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub stroke_warning: Option<String>,
    pub current_id: Option<FontId>,
    admission: Option<Worker<Selection>>,
    root: Option<PathBuf>,
    scan: Option<Worker<ScanReport>>,
    stroke_scan: Option<Worker<stroke_library::StrokeReport>>,
    scanned: bool,
    selection: Option<Worker<Selection>>,
}

impl Default for FontSession {
    fn default() -> Self {
        Self {
            catalog: Arc::new(FontCatalog::bundled().expect("bundled outline font is valid")),
            strokes: BundledSingleLineFont::ALL
                .into_iter()
                .map(|font| StrokeEntry {
                    family: font.family().into(),
                    bytes: Arc::new(font.bytes().to_vec()),
                    parsed: Arc::new(font.parse().expect("bundled stroke font is valid")),
                })
                .collect(),
            error: None,
            warning: None,
            stroke_warning: None,
            current_id: None,
            admission: None,
            root: None,
            scan: None,
            stroke_scan: None,
            scanned: false,
            selection: None,
        }
    }
}

fn outline_selection(
    catalog: &FontCatalog,
    id: FontId,
    cancel: &AtomicBool,
) -> Result<SelectedFont, String> {
    let entry = catalog
        .entries()
        .iter()
        .find(|entry| entry.id == id)
        .ok_or("Font face is unavailable")?;
    let loaded = catalog
        .load_cancellable(id, cancel)
        .map_err(|e| e.to_string())?;
    Ok(SelectedFont::Outline {
        family: entry.family.clone(),
        style_name: entry.style_name.clone(),
        weight: entry.weight,
        italic: matches!(entry.style, FontStyle::Italic | FontStyle::Oblique),
        bytes: loaded.bytes,
        face_index: loaded.face_index,
    })
}

impl FontSession {
    pub fn initialize(&mut self, root: PathBuf, current: SelectedFont) {
        if self.root.is_some() {
            return;
        }
        self.root = Some(root.clone());
        self.admit(current);
        self.stroke_scan = Some(Worker::start(move |cancel| {
            stroke_library::discover_report(&root, cancel)
        }));
    }

    pub fn admit(&mut self, font: SelectedFont) {
        self.current_id = None;
        self.admission = Some(Worker::start(move |cancel| {
            let (outline, stroke) = match &font {
                SelectedFont::Outline {
                    bytes, face_index, ..
                } => (
                    Some(
                        FontCatalog::from_embedded(Arc::clone(bytes), *face_index, cancel)
                            .map_err(|e| e.to_string())?,
                    ),
                    None,
                ),
                SelectedFont::SingleLine { family, bytes } => {
                    if bytes.len() > stroke_library::MAX_BYTES {
                        return Err("Single-line font exceeds the 4 MiB limit".into());
                    }
                    let parsed =
                        crate::text::parse_single_line_font(bytes).map_err(|e| e.to_string())?;
                    (
                        None,
                        Some(StrokeEntry {
                            family: family.clone(),
                            bytes: Arc::clone(bytes),
                            parsed: Arc::new(parsed),
                        }),
                    )
                }
            };
            Ok(Selection {
                font,
                outline,
                stroke,
            })
        }));
    }

    pub fn poll(&mut self, kind: TextKind) -> Option<SelectedFont> {
        if let Some(result) = self.admission.as_ref().and_then(Worker::poll) {
            self.admission = None;
            match result {
                Ok(selection) => {
                    if let Some(catalog) = selection.outline {
                        self.current_id = catalog.entries().first().map(|entry| entry.id);
                        if let Err(error) = self.merge_catalog(catalog) {
                            self.error = Some(error);
                        }
                    }
                    if let Some(entry) = selection.stroke {
                        self.insert_stroke(entry);
                    }
                }
                Err(error) => self.error = Some(error),
            }
        }
        if kind == TextKind::Normal && !self.scanned && self.scan.is_none() {
            self.scan = Some(Worker::start(|cancel| {
                FontCatalog::installed_report(cancel).map_err(|e| e.to_string())
            }));
        } else if kind == TextKind::SingleLine {
            self.scan = None;
        }
        if let Some(result) = self.scan.as_ref().and_then(Worker::poll) {
            self.scan = None;
            self.scanned = true;
            match result {
                Ok(report) => {
                    self.warning = (report.skipped_count > 0).then(|| {
                        format!(
                            "{} font files could not be admitted. {}",
                            report.skipped_count,
                            report
                                .skipped
                                .iter()
                                .map(|skip| format!("{}: {}", skip.path.display(), skip.reason))
                                .collect::<Vec<_>>()
                                .join("\n")
                        )
                    });
                    if let Err(error) = self.merge_catalog(report.catalog) {
                        self.error = Some(error);
                    }
                }
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(result) = self.stroke_scan.as_ref().and_then(Worker::poll) {
            self.stroke_scan = None;
            match result {
                Ok(report) => {
                    self.stroke_warning =
                        (!report.failures.is_empty()).then(|| report.failures.join("\n"));
                    for entry in report.entries {
                        self.insert_stroke(entry);
                    }
                }
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(result) = self.selection.as_ref().and_then(Worker::poll) {
            self.selection = None;
            match result {
                Ok(selection) => {
                    if let Some(catalog) = selection.outline {
                        if let Err(error) = self.merge_catalog(catalog) {
                            self.error = Some(error);
                            return None;
                        }
                    }
                    if let Some(entry) = selection.stroke {
                        self.insert_stroke(entry);
                    }
                    self.error = None;
                    return Some(selection.font);
                }
                Err(error) => self.error = Some(error),
            }
        }
        None
    }

    fn merge_catalog(&mut self, other: FontCatalog) -> Result<(), String> {
        let merged = self.catalog.merged(other);
        let embedded_bytes: usize = merged
            .entries()
            .iter()
            .map(|entry| match &entry.source {
                crate::font_catalog::FontSource::Embedded(bytes) => bytes.len(),
                _ => 0,
            })
            .sum();
        if merged.entries().len() > 20_000 || embedded_bytes > 64 * 1024 * 1024 {
            return Err("Editor font library exceeds 20,000 faces or 64 MiB of embedded fonts; reopen the editor to release unused font choices".into());
        }
        self.catalog = Arc::new(merged);
        Ok(())
    }

    fn insert_stroke(&mut self, entry: StrokeEntry) {
        if !self
            .strokes
            .iter()
            .any(|existing| existing.bytes == entry.bytes)
        {
            self.strokes.push(entry);
            self.strokes.sort_by(|a, b| a.family.cmp(&b.family));
        }
    }

    pub fn busy(&self) -> bool {
        self.selection.is_some()
    }
    /// Local font files left out of the library in use, for the font browser.
    pub fn skipped_warning(&self, single_line: bool) -> Option<(&'static str, String)> {
        if single_line {
            self.stroke_warning
                .clone()
                .map(|detail| ("font_browser.stroke_scan_skipped", detail))
        } else {
            self.warning
                .clone()
                .map(|detail| ("font_browser.scan_skipped", detail))
        }
    }

    pub fn working(&self) -> bool {
        self.busy() || self.scan.is_some() || self.stroke_scan.is_some() || self.admission.is_some()
    }
    pub fn cancel_selection(&mut self) {
        self.selection = None;
        self.error = None;
    }

    pub fn select_outline(&mut self, id: FontId) {
        self.cancel_selection();
        let catalog = Arc::clone(&self.catalog);
        self.selection = Some(Worker::start(move |cancel| {
            Ok(Selection {
                font: outline_selection(&catalog, id, cancel)?,
                outline: None,
                stroke: None,
            })
        }));
    }

    pub fn load(&mut self, path: PathBuf, kind: TextKind) {
        self.cancel_selection();
        let Some(root) = self.root.clone() else {
            self.error = Some("Font library profile is unavailable".into());
            return;
        };
        self.selection = Some(Worker::start(move |cancel| match kind {
            TextKind::Normal => {
                let catalog = FontCatalog::from_files(&[path]).map_err(|e| e.to_string())?;
                let id = catalog
                    .entries()
                    .iter()
                    .min_by_key(|entry| entry.face_index)
                    .ok_or("No usable physical face in this file")?
                    .id;
                let font = outline_selection(&catalog, id, cancel)?;
                Ok(Selection {
                    font,
                    outline: Some(catalog),
                    stroke: None,
                })
            }
            TextKind::SingleLine => {
                let entry = stroke_library::import(&path, &root, cancel)?;
                Ok(Selection {
                    font: SelectedFont::SingleLine {
                        family: entry.family.clone(),
                        bytes: Arc::clone(&entry.bytes),
                    },
                    outline: None,
                    stroke: Some(entry),
                })
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(root: PathBuf) -> FontSession {
        FontSession {
            root: Some(root),
            scanned: true,
            ..Default::default()
        }
    }

    fn finish_selection(session: &mut FontSession, kind: TextKind) -> Option<SelectedFont> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let result = session.poll(kind);
            if !session.busy() {
                return result;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "font selection did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn profile_scan_retains_valid_strokes_and_warning_after_outline_completion() {
        let temp = tempfile::tempdir().unwrap();
        let valid = String::from_utf8(BundledSingleLineFont::Sans.bytes().to_vec())
            .unwrap()
            .replace(
                "font-family=\"SparkLine Sans\"",
                "font-family=\"Retained Profile Stroke\"",
            );
        std::fs::write(temp.path().join("valid.svg"), valid.as_bytes()).unwrap();
        std::fs::write(temp.path().join("damaged.svg"), b"invalid font").unwrap();
        let mut session = FontSession {
            scanned: true,
            ..Default::default()
        };
        session.initialize(
            temp.path().into(),
            SelectedFont::SingleLine {
                family: "SparkLine Sans".into(),
                bytes: Arc::new(BundledSingleLineFont::Sans.bytes().to_vec()),
            },
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while session.working() {
            assert!(session.poll(TextKind::SingleLine).is_none());
            assert!(
                std::time::Instant::now() < deadline,
                "profile scan did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(session.error.is_none());
        assert!(session.strokes.iter().any(|entry| {
            entry.family == "Retained Profile Stroke" && entry.bytes.as_slice() == valid.as_bytes()
        }));
        let warning = session
            .stroke_warning
            .clone()
            .expect("damaged font diagnostic");
        assert!(warning.contains("damaged.svg"));
        // Deliver a later outline scan through the actual session result path.
        let (sender, receiver) = mpsc::channel();
        sender
            .send(Ok(crate::font_catalog::ScanReport {
                catalog: FontCatalog::bundled().unwrap(),
                skipped_count: 0,
                skipped: Vec::new(),
            }))
            .unwrap();
        session.scan = Some(Worker {
            cancel: Arc::new(AtomicBool::new(false)),
            receiver,
        });
        assert!(session.poll(TextKind::Normal).is_none());
        assert_eq!(session.stroke_warning.as_deref(), Some(warning.as_str()));
        assert!(session.warning.is_none());
        assert_eq!(
            std::fs::read(temp.path().join("damaged.svg")).unwrap(),
            b"invalid font"
        );
    }

    #[test]
    fn loading_outline_selects_exact_physical_face_and_retains_catalog() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = session(temp.path().into());
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/text/Roboto-Bold.ttf");
        let expected = std::fs::read(&path).unwrap();
        session.load(path, TextKind::Normal);
        let Some(SelectedFont::Outline {
            bytes,
            weight,
            face_index,
            ..
        }) = finish_selection(&mut session, TextKind::Normal)
        else {
            panic!("expected an outline selection")
        };
        assert_eq!(*bytes, expected);
        assert_eq!(weight, 700);
        assert_eq!(face_index, 0);
        assert!(session
            .catalog
            .entries()
            .iter()
            .any(|entry| entry.weight == 700));
        assert!(session
            .catalog
            .entries()
            .iter()
            .any(|entry| entry.weight == 400));
    }

    #[test]
    fn loading_stroke_selects_and_persists_before_returning() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.svg");
        std::fs::write(&source, BundledSingleLineFont::Sans.bytes()).unwrap();
        let root = temp.path().join("profile/stroke-fonts");
        let mut session = session(root.clone());
        session.load(source.clone(), TextKind::SingleLine);
        let Some(SelectedFont::SingleLine { bytes, .. }) =
            finish_selection(&mut session, TextKind::SingleLine)
        else {
            panic!("expected a stroke selection")
        };
        std::fs::remove_file(source).unwrap();
        assert_eq!(
            stroke_library::discover_report(&root, &AtomicBool::new(false))
                .unwrap()
                .entries[0]
                .bytes,
            bytes
        );
    }

    #[test]
    fn failed_load_does_not_replace_available_fonts() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = session(temp.path().into());
        let before = session.catalog.entries().to_vec();
        session.load(temp.path().join("missing.ttf"), TextKind::Normal);
        assert!(finish_selection(&mut session, TextKind::Normal).is_none());
        assert!(session.error.is_some());
        assert_eq!(session.catalog.entries(), before);
    }

    #[test]
    fn cancelling_selection_discards_already_queued_result() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = session(temp.path().into());
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        sender
            .send(Ok(Selection {
                font: SelectedFont::SingleLine {
                    family: "obsolete".into(),
                    bytes: Arc::new(Vec::new()),
                },
                outline: None,
                stroke: None,
            }))
            .unwrap();
        session.selection = Some(Worker {
            cancel: Arc::clone(&cancel),
            receiver,
        });
        session.cancel_selection();
        assert!(cancel.load(Ordering::Acquire));
        assert!(session.poll(TextKind::SingleLine).is_none());
        assert!(!session.busy());
    }
}
