//! Transfer logical packs only. Never open SQLite pages supplied by an archive.
use super::{library_store::LibraryStore, PackAdmission};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) fn snapshot(path: &Path, cancel: &AtomicBool) -> Result<Vec<(String, Value)>, String> {
    let store = LibraryStore::open_readonly(path)?;
    let mut result = Vec::new();
    let mut total = 0usize;
    for mut admission in store.installed_admissions(cancel)? {
        let prefix = &admission.prefix;
        let (_, defaults) = store.metadata(prefix)?.ok_or("Missing symbol metadata")?;
        let mut collection: Value = serde_json::from_str(&defaults).map_err(|e| e.to_string())?;
        if !collection.is_object() {
            return Err("Invalid symbol metadata".into());
        }
        collection["icons"] = json!({});
        collection["aliases"] = json!({});
        store.visit_profile(prefix, |name, alias, raw| {
            total += name.len() + raw.len();
            if cancel.load(Ordering::Acquire) || total > 80 * 1024 * 1024 {
                return Err("Cancelled or too large".into());
            }
            collection[if alias { "aliases" } else { "icons" }][name] =
                serde_json::from_str(raw).map_err(|e| e.to_string())?;
            Ok(())
        })?;
        // Imported generations describe the canonical bytes, not a downloaded package.
        let payload = collection.to_string();
        admission.expected_sha256 = format!("{:x}", Sha256::digest(payload.as_bytes()));
        result.push((admission.prefix.clone(), json!([admission, payload])));
    }
    Ok(result)
}
pub(crate) fn stage<'a>(
    local: Option<&[u8]>,
    items: impl Iterator<Item = (&'a str, &'a Value)>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("libraries.sqlite");
    if let Some(local) = local {
        std::fs::write(&path, local).map_err(|e| e.to_string())?;
    }
    let mut store = LibraryStore::open(&path)?;
    let mut old = store.installed_admissions(cancel)?;
    for (name, value) in items {
        let (a, payload): (PackAdmission, String) =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if a.prefix != name || !a.source_url.starts_with("https://") {
            return Err("Invalid symbol provenance".into());
        }
        store.import_pinned(payload.as_bytes(), &a, cancel)?;
        old.retain(|p| p.prefix != name);
    }
    for a in old {
        store.remove(&a.prefix, cancel)?
    }
    drop(store);
    std::fs::read(path).map_err(|e| e.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn logical_packs_roundtrip_and_reject_corruption() {
        let cancel = AtomicBool::new(false);
        let mut a = crate::symbols::pinned_packs()[0].admission.clone();
        let data = json!({"prefix":a.prefix,"icons":{"test":{"body":"<path d=\"M0 0L1 1\"/>"}},"aliases":{}});
        let payload = data.to_string();
        a.expected_sha256 = format!("{:x}", Sha256::digest(payload.as_bytes()));
        let mut item = json!([a, payload]);
        let name = a.prefix.as_str();
        let bytes = stage(None, std::iter::once((name, &item)), &cancel).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("symbols.sqlite");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            snapshot(&path, &cancel).unwrap(),
            vec![(name.to_owned(), item.clone())]
        );
        item[1] = json!("{}");
        assert!(stage(None, std::iter::once((name, &item)), &cancel).is_err());
    }
}
