//! Lightweight installed catalog entries with digest-pinned lazy source access.
use super::*;
impl SymbolEntry {
    pub(super) fn resolved_source(&self, cancel: &AtomicBool) -> Result<SymbolSource, String> {
        let SymbolSource::Indexed {
            database,
            prefix,
            name,
            generation,
        } = &self.source
        else {
            return Ok(self.source.clone());
        };
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol loading cancelled".into());
        }
        let mut store = library_store::LibraryStore::open_readonly(database)?;
        let entry = store
            .entry_at_generation(prefix, name, Some(generation), cancel)?
            .ok_or("Symbol collection removed; refresh the catalog")?;
        if entry.stored != self.stored {
            return Err("Indexed symbol provenance changed; refresh the catalog".into());
        }
        Ok(entry.source)
    }
}
impl SymbolCatalog {
    pub(super) fn with_indexed_collection(
        &self,
        database: &Path,
        admission: &PackAdmission,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        admission.validate()?;
        if matches!(admission.prefix.as_str(), "local" | "sparkline") {
            return Err("Reserved symbol namespace".into());
        }
        let mut store = library_store::LibraryStore::open_readonly(database)?;
        store.require_generation(&admission.prefix, &admission.expected_sha256)?;
        let names = store.names(&admission.prefix, cancel)?;
        let mut draft = self.clone();
        let namespace = format!("{}:", admission.prefix);
        draft.entries.retain(|id, _| !id.starts_with(&namespace));
        for name in names {
            if cancel.load(Ordering::Relaxed) {
                return Err("Symbol catalog loading cancelled".into());
            }
            if let Some(mut entry) = store.entry_at_generation(
                &admission.prefix,
                &name,
                Some(&admission.expected_sha256),
                cancel,
            )? {
                entry.source = SymbolSource::Indexed {
                    database: database.into(),
                    prefix: admission.prefix.clone(),
                    name,
                    generation: admission.expected_sha256.clone(),
                };
                draft.entries.insert(entry.stored.id.clone(), entry);
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol catalog loading cancelled".into());
        }
        store.require_generation(&admission.prefix, &admission.expected_sha256)?;
        draft
            .installed_collections
            .insert(admission.prefix.clone(), admission.collection.clone());
        Ok(draft)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lazy_sources_match_eager_and_reject_replaced_generation() {
        let bytes = br#"{"prefix":"fixture","icons":{"one":{"body":"<path d='M0 0L2 0L2 1Z'/>"}}}"#;
        let mut admission = pinned_packs().remove(0).admission;
        admission.prefix = "fixture".into();
        admission.expected_sha256 = digest(bytes);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("symbols.sqlite");
        let cancel = AtomicBool::new(false);
        let mut store = library_store::LibraryStore::open(&path).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        let eager = SymbolCatalog::builtins()
            .with_iconify_json(bytes, &admission, &cancel)
            .unwrap();
        let lazy = SymbolCatalog::builtins()
            .with_indexed_collection(&path, &admission, &cancel)
            .unwrap();
        assert!(matches!(
            lazy.get("fixture:one").unwrap().source,
            SymbolSource::Indexed { .. }
        ));
        assert_eq!(
            eager.place("fixture:one", 20., &cancel).unwrap().paths,
            lazy.place("fixture:one", 20., &cancel).unwrap().paths
        );
        assert_eq!(
            eager
                .get("fixture:one")
                .unwrap()
                .thumbnail_rgba(&cancel)
                .unwrap(),
            lazy.get("fixture:one")
                .unwrap()
                .thumbnail_rgba(&cancel)
                .unwrap()
        );
        let newer = br#"{"prefix":"fixture","icons":{"one":{"body":"<path d='M0 0L3 0L3 1Z'/>"}}}"#;
        admission.expected_sha256 = digest(newer);
        store
            .import_pinned(&newer[..], &admission, &cancel)
            .unwrap();
        assert!(lazy
            .place("fixture:one", 20., &cancel)
            .unwrap_err()
            .contains("changed"));
        assert!(lazy
            .get("fixture:one")
            .unwrap()
            .thumbnail_rgba(&cancel)
            .unwrap_err()
            .contains("changed"));
    }
    #[test]
    #[ignore = "Requires the explicit pinned Tabler fixture path; never downloads"]
    fn pinned_tabler_index_matches_complete_existing_catalog() {
        let path =
            std::env::var("SPARKLINE_SYMBOL_PACK_FIXTURE").expect("Set pinned Tabler fixture path");
        let bytes = std::fs::read(path).unwrap();
        let admission = pinned_packs().remove(0).admission;
        let cancel = AtomicBool::new(false);
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("symbols.sqlite");
        let mut store = library_store::LibraryStore::open(&db).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        let eager = SymbolCatalog::builtins()
            .with_iconify_json(&bytes, &admission, &cancel)
            .unwrap();
        let indexed = SymbolCatalog::builtins()
            .with_indexed_collection(&db, &admission, &cancel)
            .unwrap();
        assert_eq!(eager.len(), indexed.len());
        for (i, entry) in eager.entries().enumerate() {
            let actual = indexed.get(&entry.stored.id).unwrap();
            assert_eq!(entry.stored, actual.stored);
            assert_eq!(entry.category, actual.category);
            if i % 257 == 0 {
                assert_eq!(
                    entry.thumbnail_rgba(&cancel),
                    actual.thumbnail_rgba(&cancel)
                );
                let before = eager.place(&entry.stored.id, 20., &cancel);
                let after = indexed.place(&entry.stored.id, 20., &cancel);
                match (before, after) {
                    (Ok(a), Ok(b)) => {
                        assert_eq!(a.paths, b.paths);
                        assert_eq!(a.footprint_mm, b.footprint_mm);
                    }
                    (Err(a), Err(b)) => assert_eq!(a, b),
                    _ => panic!("Placement admission differs"),
                }
            }
        }
    }
    #[test]
    fn empty_collection_requires_exact_generation_and_missing_index_is_not_created() {
        let bytes = br#"{"prefix":"fixture","icons":{}}"#;
        let mut admission = pinned_packs().remove(0).admission;
        admission.prefix = "fixture".into();
        admission.expected_sha256 = digest(bytes);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("symbols.sqlite");
        let cancel = AtomicBool::new(false);
        assert!(library_store::LibraryStore::open_readonly(&path).is_err());
        assert!(!path.exists());
        let mut store = library_store::LibraryStore::open(&path).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        let empty = SymbolCatalog::builtins()
            .with_indexed_collection(&path, &admission, &cancel)
            .unwrap();
        assert!(empty
            .installed_collection_names()
            .any(|(prefix, _)| prefix == "fixture"));
        admission.expected_sha256 = "0".repeat(64);
        assert!(SymbolCatalog::builtins()
            .with_indexed_collection(&path, &admission, &cancel)
            .unwrap_err()
            .contains("changed"));
    }
    #[test]
    fn restart_loads_nonlegacy_collections_and_removal_survives_old_json_cache() {
        let bytes = br#"{"prefix":"fixture","icons":{"one":{"body":"<path d='M0 0L1 1'/>"}}}"#;
        let mut admission = pinned_packs().remove(0).admission;
        admission.prefix = "fixture".into();
        admission.expected_sha256 = digest(bytes);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("libraries.sqlite");
        let cancel = AtomicBool::new(false);
        let mut store = library_store::LibraryStore::open(&path).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        std::fs::write(
            temp.path().join("tabler.json"),
            b"Removed legacy cache must not be reimported",
        )
        .unwrap();
        store.remove("tabler", &cancel).unwrap();
        drop(store);
        let loaded = load_pinned_cache(&SymbolCatalog::builtins(), temp.path(), &cancel).unwrap();
        assert!(loaded.get("fixture:one").is_some());
        let mut store = library_store::LibraryStore::open(&path).unwrap();
        store.remove("fixture", &cancel).unwrap();
        drop(store);
        assert!(
            load_pinned_cache(&SymbolCatalog::builtins(), temp.path(), &cancel)
                .unwrap()
                .get("fixture:one")
                .is_none()
        );
        assert!(load_pinned_cache(&loaded, temp.path(), &cancel)
            .unwrap()
            .get("fixture:one")
            .is_none());
        let mut store = library_store::LibraryStore::open(&path).unwrap();
        store
            .import_pinned(&bytes[..], &admission, &cancel)
            .unwrap();
        assert!(!store.was_removed("fixture").unwrap());
        assert!(
            load_pinned_cache(&SymbolCatalog::builtins(), temp.path(), &cancel)
                .unwrap()
                .get("fixture:one")
                .is_some()
        );
    }
}
