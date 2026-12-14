//! Resolve one immutable source snapshot using the established geometry rules.
use super::{active, failure, LibraryStore};
use crate::symbols::{
    digest, icon_is_hidden, resolve_icon, title_from_name, validate_component, IconifySet,
    StoredSymbol, SymbolEntry, SymbolLicense, SymbolSource, MAX_ALIAS_DEPTH,
};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use std::{collections::BTreeSet, sync::atomic::AtomicBool};

#[derive(Deserialize)]
struct Metadata {
    sha256: String,
    collection: String,
    version: String,
    source_url: String,
    license: SymbolLicense,
}
impl LibraryStore {
    /// Reads metadata and the complete alias ancestry from the same SQLite snapshot.
    /// Returned source bytes are owned and survive subsequent update/removal.
    #[cfg(test)]
    pub fn entry(
        &mut self,
        prefix: &str,
        name: &str,
        cancel: &AtomicBool,
    ) -> Result<Option<SymbolEntry>, String> {
        self.entry_at_generation(prefix, name, None, cancel)
    }
    pub fn entry_at_generation(
        &mut self,
        prefix: &str,
        name: &str,
        expected: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Option<SymbolEntry>, String> {
        validate_component(prefix)?;
        validate_component(name)?;
        active(cancel)?;
        let transaction = self.0.transaction().map_err(failure)?;
        entry_from_transaction(&transaction, prefix, name, expected, cancel)
    }
}

pub(super) fn entry_from_transaction(
    transaction: &rusqlite::Transaction<'_>,
    prefix: &str,
    name: &str,
    expected: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Option<SymbolEntry>, String> {
    let metadata: Option<(String, String)> = transaction
        .query_row(
            "SELECT metadata,defaults FROM libraries WHERE prefix=?1",
            [prefix],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(failure)?;
    let Some((metadata, defaults)) = metadata else {
        if expected.is_some() {
            return Err("Symbol collection removed; refresh the catalog".into());
        }
        return Ok(None);
    };
    let metadata: Metadata = serde_json::from_str(&metadata).map_err(|e| e.to_string())?;
    if expected.is_some_and(|expected| expected != metadata.sha256) {
        return Err("Symbol collection changed; refresh the catalog".into());
    }
    let mut root: serde_json::Value = serde_json::from_str(&defaults).map_err(|e| e.to_string())?;
    let object = root.as_object_mut().ok_or("Invalid collection defaults")?;
    object.insert("prefix".into(), prefix.into());
    let mut icons = serde_json::Map::new();
    let mut aliases = serde_json::Map::new();
    let mut visited = BTreeSet::new();
    let mut current = name.to_owned();
    loop {
        active(cancel)?;
        if visited.len() >= MAX_ALIAS_DEPTH || !visited.insert(current.clone()) {
            return Err("Symbol alias cycle or depth limit exceeded".into());
        }
        let record: Option<(bool, String)> = transaction
            .query_row(
                "SELECT alias,source FROM records WHERE prefix=?1 AND name=?2",
                params![prefix, current],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(failure)?;
        let Some((alias, source)) = record else {
            if current == name {
                return Ok(None);
            }
            return Err("Symbol alias parent missing".into());
        };
        let record: serde_json::Value = serde_json::from_str(&source).map_err(|e| e.to_string())?;
        if !alias {
            icons.insert(current, record);
            break;
        }
        let parent = record
            .get("parent")
            .and_then(|v| v.as_str())
            .ok_or("Invalid alias parent")?
            .to_owned();
        aliases.insert(current, record);
        current = parent;
    }
    object.insert("icons".into(), icons.into());
    object.insert("aliases".into(), aliases.into());
    let set: IconifySet = serde_json::from_value(root).map_err(|e| e.to_string())?;
    if name.starts_with("brand-") || icon_is_hidden(&set, name, &mut vec![])? {
        return Ok(None);
    }
    let source = resolve_icon(&set, name, &mut vec![])?;
    // Revalidate final visible alias dimensions without executing SVG.
    let resolved = crate::symbols::resolved(
        source.body,
        source.left,
        source.top,
        source.width,
        source.height,
        source.transform,
    )?;
    let stored = StoredSymbol {
        id: format!("{prefix}:{name}"),
        title: title_from_name(name),
        collection: metadata.collection,
        collection_version: metadata.version,
        source_url: format!("{}#{name}", metadata.source_url),
        content_sha256: digest(resolved.body.as_bytes()),
        license: metadata.license,
    };
    stored.validate()?;
    active(cancel)?;
    Ok(Some(SymbolEntry {
        stored,
        category: set
            .categories
            .iter()
            .find_map(|(category, members)| {
                members
                    .iter()
                    .any(|member| member == name)
                    .then(|| category.clone())
            })
            .unwrap_or_else(|| "Icons".into()),
        source: SymbolSource::Iconify {
            body: resolved.body,
            view_box: [resolved.left, resolved.top, resolved.width, resolved.height],
            transform: resolved.transform,
        },
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbols::{pinned_packs, SymbolCatalog};
    #[test]
    fn stored_alias_matches_existing_provenance_thumbnail_and_geometry_after_removal() {
        let bytes=br#"{"prefix":"fixture","width":20,"height":30,"icons":{"shape":{"body":"<path d='M1 2L7 2L7 11Z' fill='red'/>"}},"aliases":{"turned":{"parent":"shape","rotate":1,"hFlip":true}},"categories":{"Shapes":["turned"]}}"#;
        let mut admission = pinned_packs().remove(0).admission;
        admission.prefix = "fixture".into();
        admission.expected_sha256 = digest(bytes);
        let cancel = AtomicBool::new(false);
        let expected = SymbolCatalog::builtins()
            .with_iconify_json(bytes, &admission, &cancel)
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(&temp.path().join("symbols.sqlite")).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        let entry = store.entry("fixture", "turned", &cancel).unwrap().unwrap();
        let original = expected.get("fixture:turned").unwrap();
        assert_eq!(entry.stored, original.stored);
        assert_eq!(entry.category, original.category);
        assert_eq!(
            entry.thumbnail_rgba(&cancel).unwrap(),
            original.thumbnail_rgba(&cancel).unwrap()
        );
        store.remove("fixture", &cancel).unwrap();
        assert!(store.entry("fixture", "turned", &cancel).unwrap().is_none());
        let mut captured = SymbolCatalog::builtins();
        captured.entries.insert(entry.stored.id.clone(), entry);
        let before = expected.place("fixture:turned", 20., &cancel).unwrap();
        let after = captured.place("fixture:turned", 20., &cancel).unwrap();
        assert_eq!(before.stored, after.stored);
        assert_eq!(before.footprint_mm, after.footprint_mm);
        assert_eq!(before.paths, after.paths);
    }
    #[test]
    fn hidden_and_brand_entries_remain_excluded() {
        let bytes=br#"{"prefix":"fixture","icons":{"hidden":{"body":"<path d='M0 0L1 1'/>","hidden":true},"brand-example":{"body":"<path d='M0 0L1 1'/>"}},"aliases":{"alias":{"parent":"hidden"}}}"#;
        let mut admission = pinned_packs().remove(0).admission;
        admission.prefix = "fixture".into();
        admission.expected_sha256 = digest(bytes);
        let cancel = AtomicBool::new(false);
        let temp = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(&temp.path().join("symbols.sqlite")).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        for name in ["hidden", "alias", "brand-example", "absent"] {
            assert!(store.entry("fixture", name, &cancel).unwrap().is_none());
        }
    }
}
