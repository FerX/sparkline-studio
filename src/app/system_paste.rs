//! Paste from the system clipboard onto the active Page: copied files, a
//! picture, or SVG text. Everything goes through the ordinary reviewed import;
//! this module only reads the clipboard off the UI thread and hands the import
//! files to read. Artwork copied inside SparkLine keeps its own path and wins.
use super::Studio;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAX_FILES: usize = 32;
const MAX_SVG_BYTES: usize = 64 * 1024 * 1024;
const MAX_PIXELS: usize = 64_000_000;
const FILE_KINDS: [&str; 5] = ["svg", "png", "jpg", "jpeg", "pdf"];
/// One Paste reaches the app both as a menu action and as a text event.
const REPEAT_WINDOW: Duration = Duration::from_millis(700);

static SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// What the clipboard holds, before anything is written or imported.
#[derive(Debug, PartialEq)]
pub(super) enum Content {
    /// SparkLine's own artwork marker: the internal paste owns it.
    Internal,
    Files(Vec<PathBuf>),
    /// Files were copied but none is artwork SparkLine reads.
    UnsupportedFiles,
    Image {
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    Svg(String),
    Nothing,
}

#[derive(Debug)]
pub(super) enum Ready {
    Internal,
    /// Files to import, each with whether it is an SVG.
    Import(Vec<(PathBuf, bool)>),
    UnsupportedFiles,
    Nothing,
}

pub(super) struct SystemPaste {
    rx: mpsc::Receiver<Result<Ready, String>>,
    /// Where the pasted artwork is centred, in Page millimetres.
    center: Option<[f64; 2]>,
    revision: u64,
}

pub(super) fn looks_like_svg(text: &str) -> bool {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.len() > MAX_SVG_BYTES || !text.ends_with("</svg>") {
        return false;
    }
    text.starts_with("<svg")
        || ((text.starts_with("<?xml")
            || text.starts_with("<!DOCTYPE")
            || text.starts_with("<!--"))
            && text.contains("<svg"))
}

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            FILE_KINDS
                .iter()
                .any(|kind| extension.eq_ignore_ascii_case(kind))
        })
}

/// Order of precedence: SparkLine artwork, copied files, a picture, SVG text.
/// A copied file also carries its icon as a picture, so files come first.
pub(super) fn classify(
    marker: Option<&str>,
    text: Option<String>,
    files: Vec<PathBuf>,
    image: Option<(usize, usize, Vec<u8>)>,
) -> Content {
    if marker.is_some() && marker == text.as_deref() {
        return Content::Internal;
    }
    if !files.is_empty() {
        return if files.len() > MAX_FILES || !files.iter().all(|path| supported(path)) {
            Content::UnsupportedFiles
        } else {
            Content::Files(files)
        };
    }
    if let Some((width, height, rgba)) = image {
        let pixels = width.saturating_mul(height);
        if pixels > 0 && pixels <= MAX_PIXELS && rgba.len() == pixels * 4 {
            return Content::Image {
                width,
                height,
                rgba,
            };
        }
    }
    match text {
        Some(text) if looks_like_svg(&text) => Content::Svg(text),
        _ => Content::Nothing,
    }
}

/// Automated tests never read the operator's real clipboard.
#[cfg(test)]
fn read_clipboard(marker: Option<&str>) -> Result<Content, String> {
    Ok(classify(marker, None, Vec::new(), None))
}

#[cfg(not(test))]
fn read_clipboard(marker: Option<&str>) -> Result<Content, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    let text = clipboard.get().text().ok();
    let files = clipboard.get().file_list().unwrap_or_default();
    let image = clipboard
        .get()
        .image()
        .ok()
        .map(|image| (image.width, image.height, image.bytes.into_owned()));
    Ok(classify(marker, text, files, image))
}

fn paste_root() -> PathBuf {
    std::env::temp_dir().join(format!("sparkline-paste-{}", std::process::id()))
}

/// Writes pasted data where the import can read it. The file name becomes the
/// artwork name; the import keeps the data, not the path.
pub(super) fn stage(content: Content, root: &Path) -> Result<Ready, String> {
    let folder = || -> Result<PathBuf, String> {
        // Earlier pastes are already imported or abandoned.
        let _ = std::fs::remove_dir_all(root);
        let folder = root.join(SEQUENCE.fetch_add(1, Ordering::Relaxed).to_string());
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        Ok(folder)
    };
    Ok(match content {
        Content::Internal => Ready::Internal,
        Content::Nothing => Ready::Nothing,
        Content::UnsupportedFiles => Ready::UnsupportedFiles,
        Content::Files(files) => Ready::Import(
            files
                .into_iter()
                .map(|path| {
                    let svg = path
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
                    (path, svg)
                })
                .collect(),
        ),
        Content::Image {
            width,
            height,
            rgba,
        } => {
            let path = folder()?.join("Pasted image.png");
            let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
                .ok_or("Clipboard picture has an inconsistent size")?;
            image
                .save_with_format(&path, image::ImageFormat::Png)
                .map_err(|error| error.to_string())?;
            Ready::Import(vec![(path, false)])
        }
        Content::Svg(text) => {
            let path = folder()?.join("Pasted drawing.svg");
            std::fs::write(&path, text).map_err(|error| error.to_string())?;
            Ready::Import(vec![(path, true)])
        }
    })
}

impl Studio {
    /// Start reading the system clipboard for something to import. Called for
    /// a Paste that the text fields and the internal artwork did not take.
    pub(super) fn request_system_paste(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.system_paste.is_some()
            || self
                .system_paste_at
                .is_some_and(|at| now.duration_since(at) < REPEAT_WINDOW)
        {
            return;
        }
        self.system_paste_at = Some(now);
        let marker = self.artwork_clipboard_marker();
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let ready =
                read_clipboard(marker.as_deref()).and_then(|content| stage(content, &paste_root()));
            let _ = tx.send(ready);
            repaint.request_repaint();
        });
        self.system_paste = Some(SystemPaste {
            rx,
            center: self.paste_center,
            revision: self.revision,
        });
    }

    pub(super) fn poll_system_paste(&mut self, ctx: &egui::Context) {
        let Some(paste) = &self.system_paste else {
            return;
        };
        let ready = match paste.rx.try_recv() {
            Ok(ready) => ready,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("The clipboard reader stopped".into()),
        };
        let paste = self.system_paste.take().expect("checked above");
        match ready {
            // The internal paste runs on its own path.
            Ok(Ready::Internal) => {}
            Ok(Ready::Nothing) => self.notice = super::localization::text(ctx, "clipboard.foreign"),
            Ok(Ready::UnsupportedFiles) => {
                self.notice = super::localization::text(ctx, "clipboard.files_unsupported")
            }
            Ok(Ready::Import(files)) => self.import_pasted(ctx, files, paste),
            Err(error) => self.fail_notice("clipboard.read_failed", error),
        }
    }

    fn import_pasted(
        &mut self,
        ctx: &egui::Context,
        files: Vec<(PathBuf, bool)>,
        paste: SystemPaste,
    ) {
        if paste.revision != self.revision || self.paste_blocked() {
            self.notice = super::localization::text(ctx, "clipboard.paste_busy");
            return;
        }
        self.start_file_import_landing(
            files,
            None,
            super::file_io::Landing::ActivePage(paste.center),
        );
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg() -> String {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20"><path d="M2 2H38V18H2Z" fill="none" stroke="#ff0000"/></svg>"##.into()
    }

    #[test]
    fn svg_text_is_recognised_and_ordinary_text_is_not() {
        assert!(looks_like_svg(&svg()));
        assert!(looks_like_svg(&format!(
            "\u{feff}<?xml version=\"1.0\"?>\n<!-- made by hand -->\n{}\n",
            svg()
        )));
        assert!(!looks_like_svg("hello"));
        assert!(!looks_like_svg("<svg> unfinished"));
        assert!(!looks_like_svg("text about <svg></svg>"));
        assert!(!looks_like_svg("<html><svg></svg></html>"));
    }

    #[test]
    fn precedence_is_internal_then_files_then_picture_then_svg() {
        let picture = Some((2, 1, vec![0; 8]));
        let file = PathBuf::from("/tmp/a.SVG");
        assert_eq!(
            classify(
                Some("mark"),
                Some("mark".into()),
                vec![file.clone()],
                picture.clone()
            ),
            Content::Internal
        );
        assert_eq!(
            classify(
                Some("mark"),
                Some(svg()),
                vec![file.clone()],
                picture.clone()
            ),
            Content::Files(vec![file])
        );
        // A copied file that is not artwork never falls back to its icon.
        assert_eq!(
            classify(None, None, vec!["/tmp/notes.txt".into()], picture.clone()),
            Content::UnsupportedFiles
        );
        assert!(matches!(
            classify(None, Some(svg()), Vec::new(), picture),
            Content::Image {
                width: 2,
                height: 1,
                ..
            }
        ));
        assert_eq!(
            classify(None, Some(svg()), Vec::new(), None),
            Content::Svg(svg())
        );
        // A picture whose bytes do not match its size is not trusted.
        assert_eq!(
            classify(
                None,
                Some("plain".into()),
                Vec::new(),
                Some((2, 2, vec![0; 8]))
            ),
            Content::Nothing
        );
        assert_eq!(classify(None, None, Vec::new(), None), Content::Nothing);
    }

    #[test]
    fn pasted_data_is_written_as_readable_import_files() {
        let root =
            std::env::temp_dir().join(format!("sparkline-paste-test-{}", std::process::id()));
        let Ready::Import(files) = stage(
            Content::Image {
                width: 2,
                height: 1,
                rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
            },
            &root,
        )
        .unwrap() else {
            panic!("picture not staged");
        };
        assert_eq!(files.len(), 1);
        assert!(!files[0].1);
        let decoded = image::open(&files[0].0).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.into_raw(), [255, 0, 0, 255, 0, 0, 255, 255]);
        let Ready::Import(files) = stage(Content::Svg(svg()), &root).unwrap() else {
            panic!("drawing not staged");
        };
        assert!(files[0].1);
        assert_eq!(std::fs::read_to_string(&files[0].0).unwrap(), svg());
        assert_eq!(
            files[0].0.file_stem().unwrap().to_str(),
            Some("Pasted drawing")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn quality869_file_paste_never_silently_truncates() {
        for files in [
            vec![PathBuf::from("a.png"); MAX_FILES + 1],
            vec!["a.svg".into(), "note.txt".into()],
        ] {
            assert_eq!(classify(None, None, files, None), Content::UnsupportedFiles);
        }
        let files = vec![PathBuf::from("a.png"); MAX_FILES];
        assert_eq!(
            classify(None, None, files.clone(), None),
            Content::Files(files)
        );
    }
}
