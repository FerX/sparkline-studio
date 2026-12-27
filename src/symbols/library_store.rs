//! Worker-owned durable source records for installed external symbol libraries.
//! A transaction publishes a complete prefix, never a partially imported pack.
mod import;
mod resolve;

use super::validate_component;
use super::PackAdmission;
#[cfg(test)]
use rusqlite::params;
use rusqlite::{Connection, OptionalExtension};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub(super) struct LibraryStore(Connection);

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SourceRecord {
    pub name: String,
    pub alias: bool,
    pub json: String,
}

fn active(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Symbol library operation cancelled".into())
    } else {
        Ok(())
    }
}
fn failure(error: rusqlite::Error) -> String {
    format!("Symbol library storage: {error}")
}
fn external_prefix(prefix: &str) -> Result<(), String> {
    validate_component(prefix)?;
    if matches!(prefix, "local" | "sparkline") {
        return Err("Reserved symbol namespace".into());
    }
    Ok(())
}
impl LibraryStore {
    /// Source resolution must never create or migrate a missing index.
    pub fn open_readonly(path: &Path) -> Result<Self, String> {
        let connection =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(failure)?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(failure)?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(failure)?;
        if version != 1 && version != 2 {
            return Err("Unsupported symbol library schema".into());
        }
        Ok(Self(connection))
    }

    /// Open only on a background worker. An unknown schema is never overwritten.
    pub fn open(path: &Path) -> Result<Self, String> {
        crate::preferences::transfer::journal::require_session_ready()?;
        let mut connection = Connection::open(path).map_err(failure)?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(failure)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(failure)?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(failure)?;
        if !(0..=2).contains(&version) {
            return Err("Unsupported symbol library schema".into());
        }
        if version == 0 {
            let count: i64 = connection.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'", [], |r| r.get(0)).map_err(failure)?;
            if count != 0 {
                return Err("Unrecognized symbol library database".into());
            }
            let transaction = connection.transaction().map_err(failure)?;
            transaction.execute_batch("CREATE TABLE libraries(prefix TEXT PRIMARY KEY, metadata TEXT NOT NULL, defaults TEXT NOT NULL);
                CREATE TABLE records(prefix TEXT NOT NULL REFERENCES libraries(prefix) ON DELETE CASCADE,
                name TEXT NOT NULL, alias INTEGER NOT NULL CHECK(alias IN (0,1)), source TEXT NOT NULL,
                PRIMARY KEY(prefix,name)) WITHOUT ROWID;
                PRAGMA user_version=1;").map_err(failure)?;
            transaction.commit().map_err(failure)?;
        }
        if version < 2 {
            let transaction = connection.transaction().map_err(failure)?;
            transaction.execute_batch("CREATE TABLE removed_libraries(prefix TEXT PRIMARY KEY); PRAGMA user_version=2;").map_err(failure)?;
            transaction.commit().map_err(failure)?;
        }
        Ok(Self(connection))
    }

    /// The caller verifies the pinned complete payload before supplying records.
    /// Record iteration may stream from a staging file and fail at any position.
    #[cfg(test)]
    pub fn replace(
        &mut self,
        admission: &PackAdmission,
        defaults: &str,
        records: impl IntoIterator<Item = Result<SourceRecord, String>>,
        cancel: &AtomicBool,
    ) -> Result<usize, String> {
        admission.validate()?;
        external_prefix(&admission.prefix)?;
        active(cancel)?;
        if defaults.len() > 32_768 {
            return Err("Symbol library defaults exceed supported size".into());
        }
        let _: serde_json::Value = serde_json::from_str(defaults).map_err(|e| e.to_string())?;
        let metadata = serde_json::json!({"collection":admission.collection,"version":admission.collection_version,
            "sha256":admission.expected_sha256,"source_url":admission.source_url,"license":admission.license}).to_string();
        let transaction = self.0.transaction().map_err(failure)?;
        transaction
            .execute("DELETE FROM libraries WHERE prefix=?1", [&admission.prefix])
            .map_err(failure)?;
        transaction
            .execute(
                "INSERT INTO libraries VALUES(?1,?2,?3)",
                params![admission.prefix, metadata, defaults],
            )
            .map_err(failure)?;
        let mut count = 0;
        {
            let mut insert = transaction
                .prepare("INSERT INTO records VALUES(?1,?2,?3,?4)")
                .map_err(failure)?;
            for record in records {
                active(cancel)?;
                let record = record?;
                validate_component(&record.name)?;
                if count >= 100_000 || record.json.len() > super::MAX_BODY_BYTES + 32_768 {
                    return Err("Symbol library record exceeds supported resource bounds".into());
                }
                let value: serde_json::Value =
                    serde_json::from_str(&record.json).map_err(|e| e.to_string())?;
                if !value.is_object() {
                    return Err("Symbol source record must be an object".into());
                }
                insert
                    .execute(params![
                        admission.prefix,
                        record.name,
                        record.alias,
                        record.json
                    ])
                    .map_err(failure)?;
                count += 1;
            }
        }
        active(cancel)?;
        transaction.commit().map_err(failure)?;
        Ok(count)
    }

    pub fn remove(&mut self, prefix: &str, cancel: &AtomicBool) -> Result<(), String> {
        external_prefix(prefix)?;
        active(cancel)?;
        let transaction = self.0.transaction().map_err(failure)?;
        transaction
            .execute("DELETE FROM libraries WHERE prefix=?1", [prefix])
            .map_err(failure)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO removed_libraries VALUES(?1)",
                [prefix],
            )
            .map_err(failure)?;
        active(cancel)?;
        transaction.commit().map_err(failure)
    }

    pub fn was_removed(&self, prefix: &str) -> Result<bool, String> {
        self.0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM removed_libraries WHERE prefix=?1)",
                [prefix],
                |r| r.get(0),
            )
            .map_err(failure)
    }

    pub fn installed_admissions(&self, cancel: &AtomicBool) -> Result<Vec<PackAdmission>, String> {
        let mut query = self
            .0
            .prepare("SELECT prefix,metadata FROM libraries ORDER BY prefix")
            .map_err(failure)?;
        let rows = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(failure)?;
        let mut result = Vec::new();
        for row in rows {
            active(cancel)?;
            let (prefix, metadata) = row.map_err(failure)?;
            let m: serde_json::Value =
                serde_json::from_str(&metadata).map_err(|e| e.to_string())?;
            let admission:PackAdmission=serde_json::from_value(serde_json::json!({"prefix":prefix,"collection":m["collection"],"collection_version":m["version"],"expected_sha256":m["sha256"],"source_url":m["source_url"],"license":m["license"]})).map_err(|e|e.to_string())?;
            admission.validate()?;
            external_prefix(&admission.prefix)?;
            result.push(admission);
        }
        Ok(result)
    }

    /// Returns identities only; SVG payloads are fetched separately for visible rows.
    pub fn names(&self, prefix: &str, cancel: &AtomicBool) -> Result<Vec<String>, String> {
        active(cancel)?;
        let mut query = self
            .0
            .prepare("SELECT name FROM records WHERE prefix=?1 ORDER BY name")
            .map_err(failure)?;
        let rows = query
            .query_map([prefix], |row| row.get(0))
            .map_err(failure)?;
        let mut result = Vec::new();
        for row in rows {
            active(cancel)?;
            result.push(row.map_err(failure)?);
        }
        Ok(result)
    }

    #[cfg(test)]
    pub fn record(&self, prefix: &str, name: &str) -> Result<Option<SourceRecord>, String> {
        self.0
            .query_row(
                "SELECT name,alias,source FROM records WHERE prefix=?1 AND name=?2",
                params![prefix, name],
                |row| {
                    Ok(SourceRecord {
                        name: row.get(0)?,
                        alias: row.get(1)?,
                        json: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(failure)
    }

    pub fn require_generation(&self, prefix: &str, expected: &str) -> Result<(), String> {
        let (metadata, _) = self
            .metadata(prefix)?
            .ok_or("Symbol collection removed; refresh the catalog")?;
        let value: serde_json::Value =
            serde_json::from_str(&metadata).map_err(|e| e.to_string())?;
        if value.get("sha256").and_then(|v| v.as_str()) != Some(expected) {
            return Err("Symbol collection changed; refresh the catalog".into());
        }
        Ok(())
    }

    pub fn metadata(&self, prefix: &str) -> Result<Option<(String, String)>, String> {
        self.0
            .query_row(
                "SELECT metadata,defaults FROM libraries WHERE prefix=?1",
                [prefix],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(failure)
    }
}

impl LibraryStore {
    pub(super) fn visit_profile(
        &self,
        prefix: &str,
        mut visit: impl FnMut(&str, bool, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut query = self
            .0
            .prepare("SELECT name,alias,source FROM records WHERE prefix=?1 ORDER BY name")
            .map_err(failure)?;
        let mut rows = query.query([prefix]).map_err(failure)?;
        while let Some(row) = rows.next().map_err(failure)? {
            visit(
                &row.get::<_, String>(0).map_err(failure)?,
                row.get(1).map_err(failure)?,
                &row.get::<_, String>(2).map_err(failure)?,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn admission(prefix: &str) -> PackAdmission {
        let mut admission = super::super::pinned_packs().remove(0).admission;
        admission.prefix = prefix.into();
        admission
    }
    fn record(name: &str) -> Result<SourceRecord, String> {
        Ok(SourceRecord {
            name: name.into(),
            alias: false,
            json: r#"{"body":"<path d='M0 0L1 1'/>"}"#.into(),
        })
    }
    #[test]
    fn replacement_removal_and_reopen_preserve_other_prefix_and_source() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("symbols.sqlite");
        let cancel = AtomicBool::new(false);
        let mut store = LibraryStore::open(&path).unwrap();
        store
            .replace(
                &admission("one"),
                r#"{"width":24}"#,
                [record("old")],
                &cancel,
            )
            .unwrap();
        store
            .replace(&admission("two"), "{}", [record("other")], &cancel)
            .unwrap();
        store
            .replace(&admission("one"), "{}", [record("new")], &cancel)
            .unwrap();
        assert_eq!(store.names("one", &cancel).unwrap(), vec!["new"]);
        assert_eq!(
            store.record("one", "new").unwrap(),
            Some(record("new").unwrap())
        );
        let metadata = store.metadata("one").unwrap().unwrap();
        assert!(metadata.0.contains(&admission("one").expected_sha256));
        store.remove("one", &cancel).unwrap();
        drop(store);
        let store = LibraryStore::open(&path).unwrap();
        assert!(store.names("one", &cancel).unwrap().is_empty());
        assert_eq!(store.names("two", &cancel).unwrap(), vec!["other"]);
    }
    #[test]
    fn mid_stream_failure_and_cancellation_roll_back_deleted_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let mut store = LibraryStore::open(&temp.path().join("symbols.sqlite")).unwrap();
        store
            .replace(&admission("one"), "{}", [record("old")], &cancel)
            .unwrap();
        assert!(store
            .replace(
                &admission("one"),
                "{}",
                [record("new"), Err("Invalid source".into())],
                &cancel
            )
            .is_err());
        assert_eq!(store.names("one", &cancel).unwrap(), vec!["old"]);
        let records = (0..2).map(|i| {
            if i == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
            record(&format!("new-{i}"))
        });
        assert!(store
            .replace(&admission("one"), "{}", records, &cancel)
            .is_err());
        cancel.store(false, Ordering::Relaxed);
        assert_eq!(store.names("one", &cancel).unwrap(), vec!["old"]);
    }
    #[test]
    fn rejects_duplicates_reserved_namespaces_and_unknown_database() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("symbols.sqlite");
        let cancel = AtomicBool::new(false);
        let mut store = LibraryStore::open(&path).unwrap();
        assert!(store
            .replace(
                &admission("one"),
                "{}",
                [record("same"), record("same")],
                &cancel
            )
            .is_err());
        assert!(store.metadata("one").unwrap().is_none());
        assert!(store
            .replace(&admission("local"), "{}", [record("x")], &cancel)
            .is_err());
        assert!(store.remove("sparkline", &cancel).is_err());
        store.0.pragma_update(None, "user_version", 77).unwrap();
        drop(store);
        assert!(LibraryStore::open(&path).is_err());
        assert_eq!(
            Connection::open(&path)
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            77
        );
    }
    #[test]
    fn schema_one_migration_preserves_existing_rows() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("symbols.sqlite");
        let cancel = AtomicBool::new(false);
        let mut store = LibraryStore::open(&path).unwrap();
        store
            .replace(&admission("fixture"), "{}", [record("existing")], &cancel)
            .unwrap();
        store
            .0
            .execute_batch("DROP TABLE removed_libraries; PRAGMA user_version=1;")
            .unwrap();
        drop(store);
        let store = LibraryStore::open(&path).unwrap();
        assert_eq!(store.names("fixture", &cancel).unwrap(), vec!["existing"]);
        assert!(!store.was_removed("fixture").unwrap());
        assert_eq!(
            store.installed_admissions(&cancel).unwrap()[0].prefix,
            "fixture"
        );
    }
}
