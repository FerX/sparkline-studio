//! Application-local list of the projects most recently opened or saved.
//!
//! The list lives in its own file beside the session's preferences, never in an
//! artwork document and never in the preference store. Every function here does
//! blocking file work: callers run it on a worker. A file this version cannot
//! read is never overwritten: recording stops until the operator clears it.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(crate) const FILE_NAME: &str = "recent-projects.json";
pub(crate) const MAX_ENTRIES: usize = 15;
const MAX_STORAGE_BYTES: u64 = 256 * 1024;
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    /// Absolute project paths, newest first.
    projects: Vec<PathBuf>,
}

/// The list file that belongs to a preferences file.
pub(crate) fn path_beside(preferences_path: &Path) -> PathBuf {
    preferences_path.with_file_name(FILE_NAME)
}

/// A missing file is an empty list.
pub(crate) fn read(list: &Path) -> Result<Vec<PathBuf>, String> {
    let file = match std::fs::File::open(list) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STORAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_STORAGE_BYTES {
        return Err(format!(
            "The recent project list exceeds {MAX_STORAGE_BYTES} bytes"
        ));
    }
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if stored.version != VERSION {
        return Err(format!(
            "Unsupported recent project list version {}",
            stored.version
        ));
    }
    if stored.projects.len() > MAX_ENTRIES {
        return Err(format!(
            "The recent project list holds {} entries; the limit is {MAX_ENTRIES}",
            stored.projects.len()
        ));
    }
    Ok(stored.projects)
}

/// Move `project` to the top. Other entries keep their order whether or not
/// their files can currently be reached.
pub(crate) fn record(list: &Path, project: &Path) -> Result<(), String> {
    let mut projects = read(list)?;
    // Lexical only: no access to the project or to the other entries.
    let project = std::path::absolute(project).map_err(|error| error.to_string())?;
    // Compare the exact text: component equality would also merge spellings.
    projects.retain(|entry| entry.as_os_str() != project.as_os_str());
    projects.insert(0, project);
    projects.truncate(MAX_ENTRIES);
    write(list, projects)
}

/// The operator's explicit reset. An unreadable list is first moved to a
/// sibling backup, whose path is returned.
pub(crate) fn clear(list: &Path) -> Result<Option<PathBuf>, String> {
    let mut backup = None;
    if read(list).is_err() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let target = list.with_file_name(format!("recent-projects-damaged-{stamp}.json"));
        std::fs::rename(list, &target).map_err(|error| error.to_string())?;
        backup = Some(target);
    }
    if let Err(error) = write(list, Vec::new()) {
        // Put a damaged original back rather than leave neither file.
        if let Some(target) = &backup {
            let _ = std::fs::rename(target, list);
        }
        return Err(error);
    }
    Ok(backup)
}

fn write(list: &Path, projects: Vec<PathBuf>) -> Result<(), String> {
    let parent = list
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(&Stored {
        version: VERSION,
        projects,
    })
    .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_STORAGE_BYTES {
        return Err(format!(
            "The recent project list would exceed {MAX_STORAGE_BYTES} bytes"
        ));
    }
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    file.write_all(&bytes).map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist(list).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let list = path_beside(&directory.path().join("preferences.json"));
        (directory, list)
    }

    #[test]
    fn newest_first_without_duplicates_and_reloads() {
        let (directory, list) = store();
        assert_eq!(read(&list).unwrap(), Vec::<PathBuf>::new());
        let [a, b] = ["a.spark", "b caffè.lbrn2"].map(|name| directory.path().join(name));
        for project in [&a, &b, &a] {
            record(&list, project).unwrap();
        }
        assert_eq!(read(&list).unwrap(), vec![a.clone(), b.clone()]);
        // A relative spelling is stored absolute.
        record(&list, Path::new("relative.spark")).unwrap();
        assert!(read(&list).unwrap()[0].is_absolute());
        assert_eq!(read(&list).unwrap()[1..], [a, b]);
    }

    #[test]
    fn keeps_only_the_fifteen_most_recent_and_never_probes_files() {
        let (directory, list) = store();
        for index in 0..20 {
            // None of these projects exists: entries are never dropped for that.
            record(&list, &directory.path().join(format!("{index}.spark"))).unwrap();
        }
        let projects = read(&list).unwrap();
        assert_eq!(projects.len(), MAX_ENTRIES);
        assert_eq!(projects[0], directory.path().join("19.spark"));
        assert_eq!(projects[14], directory.path().join("5.spark"));
    }

    #[test]
    fn an_unreadable_list_is_kept_until_the_operator_clears_it() {
        for damaged in [
            b"{ not json".to_vec(),
            br#"{"version":2,"projects":[]}"#.to_vec(),
            serde_json::to_vec(&serde_json::json!({
                "version": 1, "projects": vec!["/x.spark"; MAX_ENTRIES + 1]
            }))
            .unwrap(),
            vec![b' '; MAX_STORAGE_BYTES as usize + 1],
        ] {
            let (directory, list) = store();
            std::fs::write(&list, &damaged).unwrap();
            assert!(read(&list).is_err());
            assert!(record(&list, &directory.path().join("a.spark")).is_err());
            assert_eq!(std::fs::read(&list).unwrap(), damaged);
            let backup = clear(&list).unwrap().expect("backup");
            assert_eq!(std::fs::read(backup).unwrap(), damaged);
            assert!(read(&list).unwrap().is_empty());
        }
    }

    #[test]
    fn clearing_a_healthy_list_leaves_no_backup() {
        let (directory, list) = store();
        record(&list, &directory.path().join("a.spark")).unwrap();
        assert_eq!(clear(&list).unwrap(), None);
        assert!(read(&list).unwrap().is_empty());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
