//! Profile-owned, content-addressed SVG font storage. Never writes to system font roots.
use crate::text::{parse_single_line_font, SingleLineFont};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIBRARY_BYTES: usize = 64 * 1024 * 1024;
const MAX_FILES: usize = 128;

#[derive(Clone)]
pub struct StrokeEntry {
    pub family: String,
    pub bytes: Arc<Vec<u8>>,
    pub parsed: Arc<SingleLineFont>,
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Font library operation cancelled".into())
    } else {
        Ok(())
    }
}

pub fn read(path: &Path, cancel: &AtomicBool) -> Result<StrokeEntry, String> {
    check(cancel)?;
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err("Select a regular SVG font file no larger than 4 MiB".into());
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        check(cancel)?;
        let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_BYTES {
            return Err("Single-line font exceeds the 4 MiB limit".into());
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let parsed = parse_single_line_font(&bytes).map_err(|e| e.to_string())?;
    check(cancel)?;
    Ok(StrokeEntry {
        family: parsed.family.clone(),
        bytes: Arc::new(bytes),
        parsed: Arc::new(parsed),
    })
}

#[derive(Default)]
pub struct StrokeReport {
    pub entries: Vec<StrokeEntry>,
    pub failures: Vec<String>,
    stored_files: usize,
    stored_bytes: u64,
}

/// Retain valid neighbours and report failed files without repairing or deleting them.
pub fn discover_report(directory: &Path, cancel: &AtomicBool) -> Result<StrokeReport, String> {
    check(cancel)?;
    let items = match fs::read_dir(directory) {
        Ok(items) => items,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(StrokeReport::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut paths = Vec::new();
    for (walked, item) in items.enumerate() {
        if walked >= 1024 {
            return Err("Stroke font library exceeds 1024 directory entries".into());
        }
        check(cancel)?;
        let path = item.map_err(|e| e.to_string())?.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        {
            if paths.len() == MAX_FILES {
                return Err("Stroke font library exceeds 128 files".into());
            }
            paths.push(path);
        }
    }
    paths.sort();
    let mut report = StrokeReport {
        stored_files: paths.len(),
        ..Default::default()
    };
    for path in paths {
        check(cancel)?;
        // Account for damaged files too; unreadable metadata cannot authorize import.
        let size = fs::metadata(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .len();
        report.stored_bytes = report.stored_bytes.saturating_add(size);
        if report.stored_bytes > MAX_LIBRARY_BYTES as u64 {
            return Err("Stroke font library exceeds 64 MiB".into());
        }
        match read(&path, cancel) {
            Ok(entry) => {
                // A file may grow after metadata; retain the actual-read memory bound too.
                report.stored_bytes = report
                    .stored_bytes
                    .saturating_add((entry.bytes.len() as u64).saturating_sub(size));
                if report.stored_bytes > MAX_LIBRARY_BYTES as u64 {
                    return Err("Stroke font library exceeds 64 MiB".into());
                }
                report.entries.push(entry);
            }
            Err(error) => {
                check(cancel)?;
                report.failures.push(format!("{}: {error}", path.display()));
            }
        }
    }
    check(cancel)?;
    Ok(report)
}

#[cfg(test)]
fn discover(directory: &Path, cancel: &AtomicBool) -> Result<Vec<StrokeEntry>, String> {
    let report = discover_report(directory, cancel)?;
    if report.failures.is_empty() {
        Ok(report.entries)
    } else {
        Err(report.failures.join("\n"))
    }
}

/// Validate first, then publish without replacing any existing library entry.
pub fn import(path: &Path, directory: &Path, cancel: &AtomicBool) -> Result<StrokeEntry, String> {
    crate::preferences::transfer::journal::require_session_ready()?;
    let entry = read(path, cancel)?;
    let digest = format!("{:x}", Sha256::digest(entry.bytes.as_slice()));
    let destination = directory.join(format!("custom-{digest}.svg"));
    let existing = discover_report(directory, cancel)?;
    if existing
        .entries
        .iter()
        .any(|other| other.bytes == entry.bytes)
    {
        return Ok(entry);
    }
    if existing.stored_files >= MAX_FILES
        || existing.stored_bytes + entry.bytes.len() as u64 > MAX_LIBRARY_BYTES as u64
    {
        return Err("Stroke font library is full (128 files or 64 MiB)".into());
    }
    check(cancel)?;
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = directory.join(format!(".font-{}-{nonce}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(&entry.bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        check(cancel)?;
        match fs::hard_link(&temporary, &destination) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let current = read(&destination, cancel)?;
                if current.bytes == entry.bytes {
                    Ok(())
                } else {
                    Err("Stored font digest does not match its content".into())
                }
            }
            Err(e) => Err(format!("Could not publish stroke font: {e}")),
        }
    })();
    let _ = fs::remove_file(&temporary);
    result?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::BundledSingleLineFont;

    #[test]
    fn damaged_neighbour_is_reported_without_hiding_or_blocking_valid_fonts() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        fs::create_dir(&library).unwrap();
        let damaged = library.join("damaged.svg");
        fs::write(&damaged, b"not an SVG font").unwrap();
        let source = temp.path().join("source.svg");
        fs::write(&source, BundledSingleLineFont::Sans.bytes()).unwrap();
        let cancel = AtomicBool::new(false);
        let imported = import(&source, &library, &cancel).unwrap();
        let report = discover_report(&library, &cancel).unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].bytes, imported.bytes);
        assert_eq!(report.failures.len(), 1);
        assert!(report.failures[0].contains("damaged.svg"));
        assert_eq!(fs::read(damaged).unwrap(), b"not an SVG font");
        assert_eq!(report.stored_files, 2);
    }

    #[test]
    fn damaged_files_still_consume_capacity_and_cancellation_is_fatal() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        fs::create_dir(&library).unwrap();
        for index in 0..MAX_FILES {
            fs::write(library.join(format!("bad-{index}.svg")), b"bad").unwrap();
        }
        let source = temp.path().join("source.svg");
        fs::write(&source, BundledSingleLineFont::Sans.bytes()).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            discover_report(&library, &cancel).unwrap().failures.len(),
            MAX_FILES
        );
        assert!(import(&source, &library, &cancel)
            .err()
            .unwrap()
            .contains("full"));
        assert_eq!(fs::read_dir(&library).unwrap().count(), MAX_FILES);
        assert!(discover_report(&library, &AtomicBool::new(true)).is_err());
        File::create(library.join("bad-0.svg"))
            .unwrap()
            .set_len(MAX_LIBRARY_BYTES as u64 + 1)
            .unwrap();
        assert!(discover_report(&library, &cancel).is_err());
    }

    #[test]
    fn damaged_digest_destination_is_never_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.svg");
        let bytes = BundledSingleLineFont::Sans.bytes();
        fs::write(&source, bytes).unwrap();
        let library = temp.path().join("library");
        fs::create_dir(&library).unwrap();
        let destination = library.join(format!("custom-{:x}.svg", Sha256::digest(bytes)));
        fs::write(&destination, b"damaged stored content").unwrap();
        assert!(import(&source, &library, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(destination).unwrap(), b"damaged stored content");
        assert_eq!(fs::read_dir(library).unwrap().count(), 1);
    }

    #[test]
    fn import_survives_source_removal_and_deduplicates() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.svg");
        fs::write(&source, BundledSingleLineFont::Sans.bytes()).unwrap();
        let library = temp.path().join("profile/stroke-fonts");
        let cancel = AtomicBool::new(false);
        let selected = import(&source, &library, &cancel).unwrap();
        import(&source, &library, &cancel).unwrap();
        fs::remove_file(source).unwrap();
        let restored = discover(&library, &cancel).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].bytes, selected.bytes);
        assert_eq!(fs::read_dir(library).unwrap().count(), 1);
    }

    #[test]
    fn invalid_and_cancelled_imports_do_not_create_library() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("invalid.svg");
        fs::write(&source, b"<svg/>").unwrap();
        let library = temp.path().join("stroke-fonts");
        assert!(import(&source, &library, &AtomicBool::new(false)).is_err());
        fs::write(&source, BundledSingleLineFont::Sans.bytes()).unwrap();
        assert!(import(&source, &library, &AtomicBool::new(true)).is_err());
        assert!(!library.exists());
    }

    #[test]
    fn oversized_and_damaged_library_are_explicit() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("large.svg");
        File::create(&source)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        let cancel = AtomicBool::new(false);
        assert!(read(&source, &cancel).is_err());
        assert!(discover(temp.path(), &cancel).is_err());
    }
}
