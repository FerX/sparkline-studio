//! Background-only library operations. Successful return means durable publication.
use super::*;
use std::io::{Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU64, AtomicU8};

pub struct LibraryProgress {
    pub received: AtomicU64,
    pub total: u64,
    /// 0 download, 1 source validation; completed is represented by the result.
    pub phase: AtomicU8,
}
impl LibraryProgress {
    pub fn new(total: u64) -> Self {
        Self {
            received: AtomicU64::new(0),
            total,
            phase: AtomicU8::new(0),
        }
    }
}
fn active(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Symbol library operation cancelled".into())
    } else {
        Ok(())
    }
}
pub fn install_collection(
    current: &SymbolCatalog,
    directory: &Path,
    collection: &registry::Collection,
    cancel: &AtomicBool,
    progress: &LibraryProgress,
) -> Result<SymbolCatalog, String> {
    let known = registry::registry()
        .collections
        .iter()
        .find(|row| {
            row.prefix == collection.prefix
                && row.sha256 == collection.sha256
                && row.bytes == collection.bytes
        })
        .ok_or("Unknown symbol collection manifest")?;
    let admission = known.admission()?;
    active(cancel)?;
    if known.bytes > 128 * 1024 * 1024 {
        return Err("Symbol collection exceeds 128 MiB".into());
    }
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    let url = format!(
        "https://raw.githubusercontent.com/iconify/icon-sets/{}/json/{}.json",
        registry::registry().revision,
        known.prefix
    );
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into();
    let response = agent
        .get(&url)
        .call()
        .map_err(|e| format!("Could not download symbol collection: {e}"))?;
    let (_, body) = response.into_parts();
    let mut reader = body.into_with_config().limit(known.bytes + 1).reader();
    let mut bytes = 0_u64;
    let mut buffer = [0_u8; 65536];
    loop {
        active(cancel)?;
        let count = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > known.bytes {
            return Err("Downloaded symbol collection exceeds pinned size".into());
        }
        staged
            .write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
        progress.received.store(bytes, Ordering::Relaxed);
    }
    if bytes != known.bytes {
        return Err("Downloaded symbol collection does not match pinned size".into());
    }
    staged.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    progress.phase.store(1, Ordering::Relaxed);
    install_from_reader(current, directory, staged.as_file_mut(), &admission, cancel)
}
fn install_from_reader(
    current: &SymbolCatalog,
    directory: &Path,
    reader: impl Read,
    admission: &PackAdmission,
    cancel: &AtomicBool,
) -> Result<SymbolCatalog, String> {
    active(cancel)?;
    let mut draft = current.clone();
    let namespace = format!("{}:", admission.prefix);
    draft.entries.retain(|id, _| !id.starts_with(&namespace));
    let mut store = library_store::LibraryStore::open(&directory.join("libraries.sqlite"))?;
    let (_, entries) = store.import_prepared(reader, admission, cancel)?;
    // No cancellation/fallible reload after the durable transaction succeeds.
    for entry in entries {
        draft.entries.insert(entry.stored.id.clone(), entry);
    }
    draft
        .installed_collections
        .insert(admission.prefix.clone(), admission.collection.clone());
    Ok(draft)
}
pub fn remove_collection(
    current: &SymbolCatalog,
    directory: &Path,
    prefix: &str,
    cancel: &AtomicBool,
) -> Result<SymbolCatalog, String> {
    active(cancel)?;
    let mut draft = current.clone();
    let namespace = format!("{prefix}:");
    draft.entries.retain(|id, _| !id.starts_with(&namespace));
    draft.installed_collections.remove(prefix);
    let mut store = library_store::LibraryStore::open(&directory.join("libraries.sqlite"))?;
    store.remove(prefix, cancel)?;
    Ok(draft)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn committed_install_returns_prepared_catalog_and_removal_survives_reload() {
        let bytes = br#"{"prefix":"fixture","icons":{"one":{"body":"<path d='M0 0L1 1'/>"}}}"#;
        let mut admission = pinned_packs().remove(0).admission;
        admission.prefix = "fixture".into();
        admission.expected_sha256 = digest(bytes);
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let catalog = install_from_reader(
            &SymbolCatalog::builtins(),
            temp.path(),
            &bytes[..],
            &admission,
            &cancel,
        )
        .unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert!(catalog.get("fixture:one").is_some());
        cancel.store(false, Ordering::Relaxed);
        assert!(catalog.place("fixture:one", 20., &cancel).is_ok());
        let removed = remove_collection(&catalog, temp.path(), "fixture", &cancel).unwrap();
        assert!(removed.get("fixture:one").is_none());
        assert!(load_pinned_cache(&catalog, temp.path(), &cancel)
            .unwrap()
            .get("fixture:one")
            .is_none());
    }
}
