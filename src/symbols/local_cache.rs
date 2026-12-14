//! Durable passive sources shared by the native browser and assistant workers.
use super::*;
use std::io::Write;
use std::sync::atomic::AtomicU64;

const RECORD_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = (MAX_BODY_BYTES * 6 + 2048) as u64;
static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    title: String,
    sha256: String,
    svg: String,
}

fn read_record(path: &Path) -> Result<Record, String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Could not inspect local symbol record: {e}"))?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_RECORD_BYTES {
        return Err("Local symbol record is not a supported regular file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Could not read local symbol record: {e}"))?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err("Local symbol record exceeds supported limits".into());
    }
    let record: Record =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid local symbol record: {e}"))?;
    if record.version != RECORD_VERSION
        || !is_sha256(&record.sha256)
        || digest(record.svg.as_bytes()) != record.sha256
        || path.file_stem().and_then(|s| s.to_str()) != Some(record.sha256.as_str())
    {
        return Err("Local symbol record version or source digest mismatch".into());
    }
    Ok(record)
}

/// Persist an explicitly imported source before returning its admitted catalog.
/// The hard-link publication never replaces an existing record, even across workers.
pub fn install_local_svg(
    current: &SymbolCatalog,
    directory: &Path,
    title: &str,
    payload: &[u8],
    cancel: &AtomicBool,
) -> Result<(SymbolCatalog, String), String> {
    let admitted = current.with_local_svg(title, payload, cancel)?;
    let record = Record {
        version: RECORD_VERSION,
        title: title.trim().into(),
        sha256: digest(payload),
        svg: std::str::from_utf8(payload)
            .map_err(|_| "Invalid SVG encoding")?
            .into(),
    };
    let directory = directory.join("local");
    std::fs::create_dir_all(&directory)
        .map_err(|e| format!("Could not create local symbol library: {e}"))?;
    let destination = directory.join(format!("{}.json", record.sha256));
    let existing = || -> Result<(), String> {
        let previous = read_record(&destination)?;
        if previous.title != record.title || previous.svg != record.svg {
            return Err("This local symbol already exists with different metadata".into());
        }
        Ok(())
    };
    if destination.try_exists().map_err(|e| e.to_string())? {
        existing()?;
        return Ok(admitted);
    }
    let stage = directory.join(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT_STAGE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut staged = false;
    let result = (|| {
        let bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)
            .map_err(|e| format!("Could not stage local symbol: {e}"))?;
        staged = true;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("Could not persist local symbol: {e}"))?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Local symbol import cancelled".into());
        }
        match std::fs::hard_link(&stage, &destination) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => existing(),
            Err(e) => Err(format!("Could not publish local symbol: {e}")),
        }
    })();
    // Only remove a staging file this invocation actually created.
    if staged {
        let _ = std::fs::remove_file(&stage);
    }
    result?;
    Ok(admitted)
}

/// Re-admit installed sources; any invalid record fails the complete draft load.
pub fn load_installed_catalog(
    current: &SymbolCatalog,
    directory: &Path,
    cancel: &AtomicBool,
) -> Result<SymbolCatalog, String> {
    let mut draft = load_pinned_cache(current, directory, cancel)?;
    let local = directory.join("local");
    if !local.try_exists().map_err(|e| e.to_string())? {
        return Ok(draft);
    }
    let mut count = 0;
    for entry in std::fs::read_dir(local).map_err(|e| e.to_string())? {
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol catalog loading cancelled".into());
        }
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        count += 1;
        if count > MAX_ICONS {
            return Err("Local symbol library exceeds supported entry count".into());
        }
        let record = read_record(&path)?;
        draft = draft
            .with_local_svg(&record.title, record.svg.as_bytes(), cancel)?
            .0;
    }
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20"><path d="M0 0 L10 0 L10 20 Z"/></svg>"#;

    #[test]
    fn local_library_round_trip_preserves_source_identity_and_placement() {
        let dir = tempfile::tempdir().unwrap();
        let base = SymbolCatalog::builtins();
        let cancel = AtomicBool::new(false);
        let (catalog, id) =
            install_local_svg(&base, dir.path(), "Local tree", SVG, &cancel).unwrap();
        let reopened = load_installed_catalog(&base, dir.path(), &cancel).unwrap();
        assert_eq!(
            catalog.get(&id).unwrap().stored,
            reopened.get(&id).unwrap().stored
        );
        let before = catalog.place(&id, 20.0, &cancel).unwrap();
        let after = reopened.place(&id, 20.0, &cancel).unwrap();
        assert_eq!(reopened.search("local tree", 10, &cancel)[0].stored.id, id);
        assert_eq!(before.paths, after.paths);
        assert_eq!(before.footprint_mm, after.footprint_mm);
        install_local_svg(&base, dir.path(), "Local tree", SVG, &cancel).unwrap();
        assert!(install_local_svg(&base, dir.path(), "Other name", SVG, &cancel).is_err());
        assert_eq!(
            std::fs::read_dir(dir.path().join("local")).unwrap().count(),
            1
        );
    }

    #[test]
    fn concurrent_imports_publish_one_complete_record() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..6)
                .map(|_| {
                    let directory = dir.path();
                    scope.spawn(move || {
                        install_local_svg(
                            &SymbolCatalog::builtins(),
                            directory,
                            "Shared tree",
                            SVG,
                            &AtomicBool::new(false),
                        )
                        .unwrap()
                        .1
                    })
                })
                .collect();
            let ids: Vec<_> = workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect();
            assert!(ids.iter().all(|id| id == &ids[0]));
        });
        assert_eq!(
            std::fs::read_dir(dir.path().join("local")).unwrap().count(),
            1
        );
        assert_eq!(
            load_installed_catalog(
                &SymbolCatalog::builtins(),
                dir.path(),
                &AtomicBool::new(false)
            )
            .unwrap()
            .search("shared tree", 10, &AtomicBool::new(false))
            .len(),
            1
        );
    }

    #[test]
    fn cancellation_and_active_svg_never_publish_records() {
        let dir = tempfile::tempdir().unwrap();
        let base = SymbolCatalog::builtins();
        assert!(install_local_svg(&base, dir.path(), "Tree", SVG, &AtomicBool::new(true)).is_err());
        assert!(install_local_svg(
            &base,
            dir.path(),
            "Unsafe",
            b"<svg><script>alert(1)</script></svg>",
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(!dir.path().join("local").exists());
    }

    #[test]
    fn corrupt_digest_is_explicit_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let base = SymbolCatalog::builtins();
        install_local_svg(&base, dir.path(), "Tree", SVG, &cancel).unwrap();
        let path = dir
            .path()
            .join("local")
            .join(format!("{}.json", digest(SVG)));
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["svg"] = "changed".into();
        let damaged = serde_json::to_vec(&record).unwrap();
        std::fs::write(&path, &damaged).unwrap();
        assert!(load_installed_catalog(&base, dir.path(), &cancel).is_err());
        assert!(install_local_svg(&base, dir.path(), "Tree", SVG, &cancel).is_err());
        assert_eq!(std::fs::read(path).unwrap(), damaged);
        assert_eq!(base.entries.len(), 10);
    }
}
