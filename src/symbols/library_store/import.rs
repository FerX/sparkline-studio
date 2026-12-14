//! Stream a pinned collection into one unpublished transaction.
use super::{active, external_prefix, failure, LibraryStore};
use crate::symbols::{validate_component, PackAdmission};
use rusqlite::params;
use serde::de::{DeserializeSeed, Error, MapAccess, Visitor};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt,
    io::{BufReader, Read},
    sync::atomic::AtomicBool,
};

const MAX_COLLECTION_BYTES: usize = 128 * 1024 * 1024;
struct CheckedReader<'a, R> {
    reader: R,
    cancel: &'a AtomicBool,
    hash: Sha256,
    bytes: usize,
}
impl<R: Read> Read for CheckedReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        active(self.cancel).map_err(std::io::Error::other)?;
        let count = self.reader.read(buffer)?;
        self.bytes = self
            .bytes
            .checked_add(count)
            .ok_or_else(|| std::io::Error::other("Symbol collection size overflow"))?;
        if self.bytes > MAX_COLLECTION_BYTES {
            return Err(std::io::Error::other("Symbol collection exceeds 128 MiB"));
        }
        self.hash.update(&buffer[..count]);
        Ok(count)
    }
}
struct Import<'a> {
    transaction: &'a rusqlite::Transaction<'a>,
    prefix: &'a str,
    cancel: &'a AtomicBool,
    count: usize,
}
struct Records<'a, 'b> {
    import: &'a mut Import<'b>,
    alias: bool,
}
impl<'de> DeserializeSeed<'de> for Records<'_, '_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for Records<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an icon or alias record map")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        while let Some(name) = map.next_key::<String>()? {
            active(self.import.cancel).map_err(M::Error::custom)?;
            validate_component(&name).map_err(M::Error::custom)?;
            if self.import.count >= 100_000 {
                return Err(M::Error::custom("Symbol collection exceeds 100000 records"));
            }
            let value: serde_json::Value = map.next_value()?;
            let object = value
                .as_object()
                .ok_or_else(|| M::Error::custom("Symbol record must be an object"))?;
            if self.alias {
                let parent = object
                    .get("parent")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| M::Error::custom("Alias parent missing"))?;
                validate_component(parent).map_err(M::Error::custom)?;
            } else {
                let body = object
                    .get("body")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| M::Error::custom("Icon body missing"))?;
                // Catalog bodies are inert; each renderer/converter validates before use.
                if body.len() > crate::symbols::MAX_STORED_BODY_BYTES {
                    return Err(M::Error::custom("Symbol body exceeds supported size"));
                }
            }
            let source = value.to_string();
            if source.len() > crate::symbols::MAX_STORED_BODY_BYTES + 32_768 {
                return Err(M::Error::custom("Symbol record exceeds supported size"));
            }
            self.import
                .transaction
                .execute(
                    "INSERT INTO records VALUES(?1,?2,?3,?4)",
                    params![self.import.prefix, name, self.alias, source],
                )
                .map_err(M::Error::custom)?;
            self.import.count += 1;
        }
        Ok(())
    }
}
impl<'de> DeserializeSeed<'de> for &mut Import<'_> {
    type Value = serde_json::Map<String, serde_json::Value>;
    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for &mut Import<'_> {
    type Value = serde_json::Map<String, serde_json::Value>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a complete Iconify collection")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut seen = BTreeSet::new();
        let mut metadata = serde_json::Map::new();
        let mut metadata_bytes = 0;
        while let Some(key) = map.next_key::<String>()? {
            active(self.cancel).map_err(M::Error::custom)?;
            if !seen.insert(key.clone()) {
                return Err(M::Error::custom("Duplicate collection field"));
            }
            if key == "icons" || key == "aliases" {
                map.next_value_seed(Records {
                    import: self,
                    alias: key == "aliases",
                })?;
            } else {
                let value: serde_json::Value = map.next_value()?;
                metadata_bytes += key.len() + value.to_string().len();
                if metadata_bytes > 4 * 1024 * 1024 {
                    return Err(M::Error::custom("Collection metadata exceeds 4 MiB"));
                }
                metadata.insert(key, value);
            }
        }
        if !seen.contains("icons")
            || metadata.get("prefix").and_then(|v| v.as_str()) != Some(self.prefix)
        {
            return Err(M::Error::custom(
                "Collection prefix or complete icons map missing",
            ));
        }
        Ok(metadata)
    }
}
fn validate_aliases(
    transaction: &rusqlite::Transaction<'_>,
    prefix: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut aliases = transaction
        .prepare("SELECT name FROM records WHERE prefix=?1 AND alias=1 ORDER BY name")
        .map_err(failure)?;
    let names = aliases
        .query_map([prefix], |r| r.get::<_, String>(0))
        .map_err(failure)?;
    let mut lookup = transaction
        .prepare("SELECT alias,source FROM records WHERE prefix=?1 AND name=?2")
        .map_err(failure)?;
    for name in names {
        let mut current = name.map_err(failure)?;
        let mut visited = BTreeSet::new();
        loop {
            active(cancel)?;
            if visited.len() >= crate::symbols::MAX_ALIAS_DEPTH || !visited.insert(current.clone())
            {
                return Err("Symbol alias cycle or depth limit exceeded".into());
            }
            let (alias, source): (bool, String) = lookup
                .query_row(params![prefix, current], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(failure)?;
            if !alias {
                break;
            }
            let value: serde_json::Value =
                serde_json::from_str(&source).map_err(|e| e.to_string())?;
            current = value
                .get("parent")
                .and_then(|v| v.as_str())
                .ok_or("Symbol alias parent missing")?
                .to_owned();
        }
    }
    Ok(())
}
impl LibraryStore {
    /// Hash exactly the consumed stream; trailing data, cancellation or any parse
    /// failure rolls back. No complete map of SVG bodies is retained in memory.
    pub fn import_pinned(
        &mut self,
        reader: impl Read,
        admission: &PackAdmission,
        cancel: &AtomicBool,
    ) -> Result<usize, String> {
        self.import_prepared(reader, admission, cancel)
            .map(|(count, _)| count)
    }

    pub fn import_prepared(
        &mut self,
        reader: impl Read,
        admission: &PackAdmission,
        cancel: &AtomicBool,
    ) -> Result<(usize, Vec<crate::symbols::SymbolEntry>), String> {
        let database =
            std::path::PathBuf::from(self.0.path().ok_or("Symbol index requires a file path")?)
                .canonicalize()
                .map_err(|e| e.to_string())?;
        let mut entries = Vec::new();
        admission.validate()?;
        external_prefix(&admission.prefix)?;
        active(cancel)?;
        let transaction = self.0.transaction().map_err(failure)?;
        transaction
            .execute("DELETE FROM libraries WHERE prefix=?1", [&admission.prefix])
            .map_err(failure)?;
        let metadata=serde_json::json!({"collection":admission.collection,"version":admission.collection_version,
            "sha256":admission.expected_sha256,"source_url":admission.source_url,"license":admission.license}).to_string();
        transaction
            .execute(
                "INSERT INTO libraries VALUES(?1,?2,'{}')",
                params![admission.prefix, metadata],
            )
            .map_err(failure)?;
        let mut input = CheckedReader {
            reader,
            cancel,
            hash: Sha256::new(),
            bytes: 0,
        };
        let mut deserializer = serde_json::Deserializer::from_reader(BufReader::new(&mut input));
        let mut import = Import {
            transaction: &transaction,
            prefix: &admission.prefix,
            cancel,
            count: 0,
        };
        let defaults = (&mut import)
            .deserialize(&mut deserializer)
            .map_err(|e| e.to_string())?;
        let count = import.count;
        deserializer.end().map_err(|e| e.to_string())?;
        drop(deserializer);
        if format!("{:x}", input.hash.finalize()) != admission.expected_sha256 {
            return Err("Symbol collection failed SHA-256 verification".into());
        }
        validate_aliases(&transaction, &admission.prefix, cancel)?;
        transaction
            .execute(
                "UPDATE libraries SET defaults=?2 WHERE prefix=?1",
                params![
                    admission.prefix,
                    serde_json::Value::Object(defaults).to_string()
                ],
            )
            .map_err(failure)?;
        // Validate metadata and alias resolution before publishing the replacement.
        // Source bodies remain inert and bounded to one entry/alias chain.
        {
            let mut query = transaction
                .prepare("SELECT name FROM records WHERE prefix=?1 ORDER BY name")
                .map_err(failure)?;
            let names = query
                .query_map([&admission.prefix], |row| row.get::<_, String>(0))
                .map_err(failure)?;
            for name in names {
                active(cancel)?;
                let name = name.map_err(failure)?;
                if let Some(mut entry) = super::resolve::entry_from_transaction(
                    &transaction,
                    &admission.prefix,
                    &name,
                    Some(&admission.expected_sha256),
                    cancel,
                )? {
                    entry.source = crate::symbols::SymbolSource::Indexed {
                        database: database.clone(),
                        prefix: admission.prefix.clone(),
                        name,
                        generation: admission.expected_sha256.clone(),
                    };
                    entries.push(entry);
                }
            }
        }
        transaction
            .execute(
                "DELETE FROM removed_libraries WHERE prefix=?1",
                [&admission.prefix],
            )
            .map_err(failure)?;
        active(cancel)?;
        transaction.commit().map_err(failure)?;
        Ok((count, entries))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn admission(bytes: &[u8]) -> PackAdmission {
        let mut a = crate::symbols::pinned_packs().remove(0).admission;
        a.prefix = "fixture".into();
        a.expected_sha256 = format!("{:x}", Sha256::digest(bytes));
        a
    }
    #[test]
    fn streams_aliases_defaults_and_more_than_one_thousand_records() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(&temp.path().join("catalog.sqlite")).unwrap();
        let cancel = AtomicBool::new(false);
        let icons: serde_json::Map<String, serde_json::Value> = (0..1200)
            .map(|i| {
                (
                    format!("icon-{i}"),
                    serde_json::json!({"body":"<path d='M0 0L1 1'/>"}),
                )
            })
            .collect();
        let bytes=serde_json::json!({"prefix":"fixture","width":24,"height":32,"icons":icons,"aliases":{"turned":{"parent":"icon-0","rotate":1}}}).to_string().into_bytes();
        assert_eq!(
            store
                .import_pinned(&bytes[..], &admission(&bytes), &cancel)
                .unwrap(),
            1201
        );
        assert_eq!(store.names("fixture", &cancel).unwrap().len(), 1201);
        assert!(store.record("fixture", "turned").unwrap().unwrap().alias);
        let defaults = store.metadata("fixture").unwrap().unwrap().1;
        assert!(defaults.contains("32"));
    }
    #[test]
    fn hash_trailing_data_and_duplicate_fields_do_not_publish() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(&temp.path().join("catalog.sqlite")).unwrap();
        let cancel = AtomicBool::new(false);
        let good = br#"{"prefix":"fixture","icons":{"old":{"body":"<path d='M0 0L1 1'/>"}}}"#;
        store
            .import_pinned(&good[..], &admission(good), &cancel)
            .unwrap();
        for invalid in [
            br#"{"prefix":"fixture","icons":{},"icons":{}}"#.as_slice(),
            br#"{"prefix":"fixture","icons":{}} trailing"#.as_slice(),
        ] {
            assert!(store
                .import_pinned(invalid, &admission(invalid), &cancel)
                .is_err());
            assert_eq!(store.names("fixture", &cancel).unwrap(), vec!["old"]);
        }
        let empty = br#"{"prefix":"fixture","icons":{}}"#;
        assert!(store
            .import_pinned(&empty[..], &admission(good), &cancel)
            .is_err());
        assert_eq!(store.names("fixture", &cancel).unwrap(), vec!["old"]);
    }
    #[test]
    fn dangling_and_cyclic_aliases_roll_back() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(&temp.path().join("catalog.sqlite")).unwrap();
        let cancel = AtomicBool::new(false);
        for aliases in [
            serde_json::json!({"a":{"parent":"missing"}}),
            serde_json::json!({"a":{"parent":"b"},"b":{"parent":"a"}}),
        ] {
            let bytes = serde_json::json!({"prefix":"fixture","icons":{},"aliases":aliases})
                .to_string()
                .into_bytes();
            assert!(store
                .import_pinned(&bytes[..], &admission(&bytes), &cancel)
                .is_err());
            assert!(store.metadata("fixture").unwrap().is_none());
        }
    }
    #[test]
    fn invalid_dimensions_cannot_replace_installed_collection() {
        let good = br#"{"prefix":"fixture","icons":{"old":{"body":"<path d='M0 0L1 1'/>"}}}"#;
        let temp = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(&temp.path().join("symbols.sqlite")).unwrap();
        let cancel = AtomicBool::new(false);
        store
            .import_pinned(&good[..], &admission(good), &cancel)
            .unwrap();
        for invalid in [
            br#"{"prefix":"fixture","icons":{"bad":{"body":"<path d='M0 0L1 1'/>","width":0}}}"#
                .as_slice(),
            br#"{"prefix":"fixture","icons":{"ok":{"body":"<path d='M0 0L1 1'/>"}},"aliases":{"bad":{"parent":"ok","width":0}}}"#.as_slice(),
        ] {
            assert!(store
                .import_pinned(invalid, &admission(invalid), &cancel)
                .is_err());
            assert_eq!(store.names("fixture", &cancel).unwrap(), vec!["old"]);
            store
                .require_generation("fixture", &admission(good).expected_sha256)
                .unwrap();
        }
    }
    #[test]
    fn inert_mixed_collection_survives_restart_without_bypassing_consumers() {
        use crate::symbols::{SymbolCatalog, SymbolSource};
        let bodies = [
            ("supported", "<path d='M0 0L10 0L10 5Z'/>"),
            (
                "effect",
                "<g filter='url(#blur)'><path d='M0 0L10 0L10 5Z'/></g>",
            ),
            ("script", "<script>alert(1)</script>"),
            (
                "external",
                "<use href='https://example.invalid/source.svg#shape'/>",
            ),
            ("empty", "<path d='M0 0'/>"),
        ];
        let icons: serde_json::Map<String, serde_json::Value> = bodies
            .iter()
            .map(|(name, body)| (name.to_string(), serde_json::json!({"body":body})))
            .collect();
        let bytes = serde_json::json!({"prefix":"fixture","width":20,"height":20,"icons":icons})
            .to_string()
            .into_bytes();
        let admission = admission(&bytes);
        let cancel = AtomicBool::new(false);
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("catalog.sqlite");
        {
            let mut store = LibraryStore::open(&database).unwrap();
            assert_eq!(
                store
                    .import_pinned(&bytes[..], &admission, &cancel)
                    .unwrap(),
                bodies.len()
            );
        }
        let mut store = LibraryStore::open(&database).unwrap();
        let catalog = SymbolCatalog::builtins()
            .with_indexed_collection(&database, &admission, &cancel)
            .unwrap();
        for (name, body) in bodies {
            let entry = store.entry("fixture", name, &cancel).unwrap().unwrap();
            let SymbolSource::Iconify { body: actual, .. } = &entry.source else {
                panic!("expected original source")
            };
            assert_eq!(actual, body);
            assert_eq!(
                entry.stored.content_sha256,
                crate::symbols::digest(body.as_bytes())
            );
            let id = format!("fixture:{name}");
            assert!(catalog.get(&id).is_some());
            if name == "supported" {
                assert!(entry.thumbnail_rgba(&cancel).is_ok());
                let placed = catalog.place(&id, 20., &cancel).unwrap();
                assert_eq!(placed.footprint_mm, [20., 10.]);
            } else {
                assert!(
                    catalog.place(&id, 20., &cancel).is_err(),
                    "{name} must not place"
                );
                if name != "empty" {
                    assert!(
                        entry.thumbnail_rgba(&cancel).is_err(),
                        "{name} must not render"
                    );
                }
            }
        }
    }

    #[test]
    fn inert_body_limit_is_independent_and_oversized_replacement_rolls_back() {
        use crate::symbols::{SymbolCatalog, SymbolSource, MAX_STORED_BODY_BYTES};
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("catalog.sqlite");
        let cancel = AtomicBool::new(false);
        let mut store = LibraryStore::open(&database).unwrap();
        let body = " ".repeat(MAX_STORED_BODY_BYTES);
        let payload = |body: &str| {
            serde_json::json!({"prefix":"fixture","icons":{"large":{"body":body}}})
                .to_string()
                .into_bytes()
        };
        let bytes = payload(&body);
        let accepted = admission(&bytes);
        store.import_pinned(&bytes[..], &accepted, &cancel).unwrap();
        let entry = store.entry("fixture", "large", &cancel).unwrap().unwrap();
        let SymbolSource::Iconify { body: original, .. } = &entry.source else {
            panic!("expected source")
        };
        assert_eq!(original, &body);
        assert!(entry
            .thumbnail_rgba(&cancel)
            .unwrap_err()
            .contains("safety limits"));
        let catalog = SymbolCatalog::builtins()
            .with_indexed_collection(&database, &accepted, &cancel)
            .unwrap();
        assert!(catalog
            .place("fixture:large", 20., &cancel)
            .unwrap_err()
            .contains("safety limits"));
        let too_large = payload(&(body + " "));
        assert!(store
            .import_pinned(&too_large[..], &admission(&too_large), &cancel)
            .is_err());
        store
            .require_generation("fixture", &accepted.expected_sha256)
            .unwrap();
        assert_eq!(store.names("fixture", &cancel).unwrap(), vec!["large"]);
    }
}
