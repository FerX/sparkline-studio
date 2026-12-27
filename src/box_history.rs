//! Application-local history of the Box Designer definitions that were
//! actually generated into a document.
//!
//! The history lives in its own file beside the session's preferences, never
//! in an artwork document and never in the preset store. Recalling an entry
//! changes only the editor draft. Entries the running version cannot read stay
//! in the file and are reported, not dropped. A damaged file is never
//! overwritten: recording stops until the operator explicitly clears it.

use serde::{Deserialize, Serialize};
use sparkline_box_design::{validate_definition, BoxDefinition};
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) const FILE_NAME: &str = "box-history.json";
pub(crate) const MAX_ENTRIES: usize = 30;
const MAX_STORAGE_BYTES: u64 = 1024 * 1024;
const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct StoredEntry {
    generated_unix_ms: u64,
    /// Kept as written so an entry this version cannot decode survives a save.
    definition: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredHistory {
    version: u32,
    entries: Vec<StoredEntry>,
}

/// One generation, newest first in [`BoxHistory::entries`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub generated_unix_ms: u64,
    /// The validated definition, or why this version cannot use it.
    pub definition: Result<BoxDefinition, String>,
}

#[derive(Debug)]
pub(crate) struct BoxHistory {
    path: PathBuf,
    entries: Vec<StoredEntry>,
    damaged: Option<String>,
}

impl BoxHistory {
    /// The history file that belongs to a preferences file.
    pub(crate) fn path_beside(preferences_path: &Path) -> PathBuf {
        preferences_path.with_file_name(FILE_NAME)
    }

    /// Read the history. A missing file is an empty history; an unreadable or
    /// invalid one is kept untouched and reported through [`Self::damaged`].
    pub(crate) fn open(path: PathBuf) -> Self {
        let (entries, damaged) = match read(&path) {
            Ok(entries) => (entries, None),
            Err(detail) => (Vec::new(), Some(detail)),
        };
        Self {
            path,
            entries,
            damaged,
        }
    }

    pub(crate) fn damaged(&self) -> Option<&str> {
        self.damaged.as_deref()
    }

    pub(crate) fn entries(&self) -> Vec<Entry> {
        self.entries
            .iter()
            .map(|stored| Entry {
                generated_unix_ms: stored.generated_unix_ms,
                definition: serde_json::from_value::<BoxDefinition>(stored.definition.clone())
                    .map_err(|error| error.to_string())
                    .and_then(|definition| {
                        validate_definition(&definition).map_err(|error| error.to_string())?;
                        Ok(definition)
                    }),
            })
            .collect()
    }

    /// Record a generated definition as the newest entry. Generating the same
    /// definition again only moves its time. On failure nothing changes.
    pub(crate) fn record(
        &mut self,
        definition: &BoxDefinition,
        generated_unix_ms: u64,
    ) -> Result<(), String> {
        if let Some(detail) = &self.damaged {
            return Err(format!(
                "The box history file is damaged and was left untouched: {detail}"
            ));
        }
        let definition = serde_json::to_value(definition).map_err(|error| error.to_string())?;
        let before = self.entries.clone();
        match self.entries.first_mut() {
            Some(latest) if latest.definition == definition => {
                latest.generated_unix_ms = generated_unix_ms;
            }
            _ => self.entries.insert(
                0,
                StoredEntry {
                    generated_unix_ms,
                    definition,
                },
            ),
        }
        self.entries.truncate(MAX_ENTRIES);
        if let Err(error) = write(&self.path, &self.entries) {
            self.entries = before;
            return Err(error);
        }
        Ok(())
    }

    /// The operator's explicit reset. A damaged file is first moved to a
    /// sibling backup, whose path is returned. On failure nothing changes.
    pub(crate) fn clear(&mut self) -> Result<Option<PathBuf>, String> {
        let mut backup = None;
        if self.damaged.is_some() && self.path.exists() {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let target = self
                .path
                .with_file_name(format!("box-history-damaged-{stamp}.json"));
            std::fs::rename(&self.path, &target).map_err(|error| error.to_string())?;
            backup = Some(target);
        }
        if let Err(error) = write(&self.path, &[]) {
            // Put a damaged original back rather than leave neither file.
            if let Some(target) = &backup {
                let _ = std::fs::rename(target, &self.path);
            }
            return Err(error);
        }
        self.entries.clear();
        self.damaged = None;
        Ok(backup)
    }
}

fn read(path: &Path) -> Result<Vec<StoredEntry>, String> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.len() > MAX_STORAGE_BYTES {
        return Err(format!(
            "Box history is {} bytes; the limit is {MAX_STORAGE_BYTES}",
            metadata.len()
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let stored: StoredHistory =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if stored.version != VERSION {
        return Err(format!(
            "Unsupported box history version {}",
            stored.version
        ));
    }
    if stored.entries.len() > MAX_ENTRIES {
        return Err(format!(
            "Box history holds {} entries; the limit is {MAX_ENTRIES}",
            stored.entries.len()
        ));
    }
    Ok(stored.entries)
}

fn write(path: &Path, entries: &[StoredEntry]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("The box history path has no parent directory")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(&StoredHistory {
        version: VERSION,
        entries: entries.to_vec(),
    })
    .map_err(|error| error.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    file.write_all(&bytes).map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

/// Calendar fields `[year, month, day, hour, minute]` of an instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CalendarMinute {
    pub fields: [u32; 5],
    /// False when the computer's local time was unavailable and the fields
    /// are UTC; the caller must say so.
    pub local: bool,
}

/// Local calendar fields for each instant, through the `localtime` modifier of
/// the SQLite build the application already links: one implementation on every
/// platform. Falls back to UTC, marked as such, when SQLite cannot answer.
pub(crate) fn calendar_minutes(unix_ms: &[u64]) -> Vec<CalendarMinute> {
    let connection = rusqlite::Connection::open_in_memory().ok();
    unix_ms
        .iter()
        .map(|instant| {
            let seconds = i64::try_from(instant / 1000).unwrap_or(i64::MAX);
            connection
                .as_ref()
                .and_then(|connection| {
                    connection
                        .query_row(
                            "SELECT strftime('%Y %m %d %H %M', ?1, 'unixepoch', 'localtime')",
                            [seconds],
                            |row| row.get::<_, Option<String>>(0),
                        )
                        .ok()
                        .flatten()
                })
                .and_then(|text| parse_fields(&text))
                .map(|fields| CalendarMinute {
                    fields,
                    local: true,
                })
                .unwrap_or_else(|| CalendarMinute {
                    fields: utc_fields(seconds),
                    local: false,
                })
        })
        .collect()
}

fn parse_fields(text: &str) -> Option<[u32; 5]> {
    let mut fields = [0; 5];
    let mut parts = text.split(' ');
    for field in &mut fields {
        *field = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(fields)
}

/// Proleptic Gregorian fields of a Unix time in UTC (days-to-civil).
pub(crate) fn utc_fields(seconds: i64) -> [u32; 5] {
    let days = seconds.div_euclid(86_400);
    let second_of_day = seconds.rem_euclid(86_400);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    [
        u32::try_from(year).unwrap_or(0),
        month as u32,
        day as u32,
        (second_of_day / 3_600) as u32,
        (second_of_day % 3_600 / 60) as u32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(width: f64) -> BoxDefinition {
        let mut definition: BoxDefinition = serde_json::from_value(serde_json::json!({
            "width": 180.0, "depth": 120.0, "height": 60.0, "thickness": 3.0,
            "divider_height": 45.0
        }))
        .unwrap();
        definition.width = width;
        validate_definition(&definition).unwrap();
        definition
    }

    fn store() -> (tempfile::TempDir, BoxHistory) {
        let directory = tempfile::tempdir().unwrap();
        let path = BoxHistory::path_beside(&directory.path().join("preferences.json"));
        (directory, BoxHistory::open(path))
    }

    #[test]
    fn records_newest_first_and_reloads_exactly() {
        let (directory, mut history) = store();
        assert!(history.entries().is_empty() && history.damaged().is_none());
        history.record(&definition(100.125), 1_000).unwrap();
        history.record(&definition(200.0), 2_000).unwrap();
        let reopened = BoxHistory::open(directory.path().join(FILE_NAME));
        let entries = reopened.entries();
        assert_eq!(
            entries
                .iter()
                .map(|entry| (
                    entry.generated_unix_ms,
                    entry.definition.clone().unwrap().width
                ))
                .collect::<Vec<_>>(),
            vec![(2_000, 200.0), (1_000, 100.125)]
        );
        assert_eq!(entries[1].definition, Ok(definition(100.125)));
    }

    #[test]
    fn repeating_the_latest_definition_only_moves_its_time() {
        let (_directory, mut history) = store();
        history.record(&definition(100.0), 1_000).unwrap();
        history.record(&definition(200.0), 2_000).unwrap();
        history.record(&definition(200.0), 3_000).unwrap();
        // An older identical entry is a different generation and is kept.
        history.record(&definition(100.0), 4_000).unwrap();
        assert_eq!(
            history
                .entries()
                .iter()
                .map(|entry| entry.generated_unix_ms)
                .collect::<Vec<_>>(),
            vec![4_000, 3_000, 1_000]
        );
    }

    #[test]
    fn keeps_only_the_thirty_most_recent() {
        let (_directory, mut history) = store();
        for index in 0..35u64 {
            history
                .record(&definition(100.0 + index as f64), index)
                .unwrap();
        }
        let entries = history.entries();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0].generated_unix_ms, 34);
        assert_eq!(entries[MAX_ENTRIES - 1].generated_unix_ms, 5);
    }

    #[test]
    fn an_entry_this_version_cannot_use_is_kept_and_reported() {
        let (directory, _) = store();
        let path = directory.path().join(FILE_NAME);
        let valid = serde_json::to_value(definition(100.0)).unwrap();
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "entries": [
                    {"generated_unix_ms": 2, "definition": {"future_field": true}},
                    {"generated_unix_ms": 1, "definition": valid},
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut history = BoxHistory::open(path.clone());
        assert!(history.damaged().is_none());
        let entries = history.entries();
        assert!(entries[0].definition.is_err());
        assert!(entries[1].definition.is_ok());
        // A later save keeps the unreadable entry byte-for-value.
        history.record(&definition(300.0), 3).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved["entries"][1]["definition"],
            serde_json::json!({"future_field": true})
        );
        assert_eq!(history.entries().len(), 3);
    }

    #[test]
    fn a_damaged_file_is_never_overwritten_until_the_operator_clears_it() {
        let (directory, _) = store();
        let path = directory.path().join(FILE_NAME);
        std::fs::write(&path, b"{ not json").unwrap();
        let mut history = BoxHistory::open(path.clone());
        assert!(history.damaged().is_some());
        assert!(history.entries().is_empty());
        assert!(history.record(&definition(100.0), 1).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{ not json");
        let backup = history
            .clear()
            .unwrap()
            .expect("no backup of the damaged file");
        assert_eq!(std::fs::read(&backup).unwrap(), b"{ not json");
        assert!(history.damaged().is_none());
        history.record(&definition(100.0), 2).unwrap();
        assert_eq!(BoxHistory::open(path).entries().len(), 1);
    }

    #[test]
    fn clearing_a_healthy_history_leaves_no_backup() {
        let (directory, mut history) = store();
        history.record(&definition(100.0), 1).unwrap();
        assert_eq!(history.clear().unwrap(), None);
        assert!(history.entries().is_empty());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn unsupported_versions_and_oversized_lists_are_damage_not_data() {
        let (directory, _) = store();
        let path = directory.path().join(FILE_NAME);
        std::fs::write(&path, br#"{"version":2,"entries":[]}"#).unwrap();
        assert!(BoxHistory::open(path.clone())
            .damaged()
            .unwrap()
            .contains("version 2"));
        let entry = serde_json::json!({"generated_unix_ms": 1, "definition": {}});
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": 1, "entries": vec![entry; MAX_ENTRIES + 1]
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(BoxHistory::open(path).damaged().unwrap().contains("limit"));
    }

    #[test]
    fn calendar_fields_are_plausible_and_utc_fallback_is_exact() {
        // 2026-11-27 14:42:10 UTC.
        assert_eq!(utc_fields(1_795_790_530), [2026, 11, 27, 14, 42]);
        assert_eq!(utc_fields(0), [1970, 1, 1, 0, 0]);
        assert_eq!(utc_fields(951_782_400), [2000, 2, 29, 0, 0]);
        let minute = calendar_minutes(&[1_795_790_530_000])[0];
        assert!(minute.local, "SQLite localtime was unavailable");
        let [year, month, day, hour, minute] = minute.fields;
        // Any time zone keeps the instant within a day of its UTC date.
        assert_eq!((year, month), (2026, 11));
        assert!((26..=28).contains(&day) && hour < 24 && minute < 60);
        assert_eq!(
            parse_fields("2026 11 27 15 42"),
            Some([2026, 11, 27, 15, 42])
        );
        assert_eq!(parse_fields("2026 11 27"), None);
    }
}
