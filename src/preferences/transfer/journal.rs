//! Crash recovery for the files owned by a single local profile.
//! No path in an imported archive is ever used as a restore destination.
use super::{hash, Outcome, INVALID, IO};
use crate::preferences::sync_parent;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
pub(super) const CHANGED: &str = "backup.changed";
pub(super) const MAX: usize = 96 * 1024 * 1024;
const RECOVER: &str = "backup.recovery_required";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Key {
    Preferences,
    Machine,
    Materials,
    Symbols,
    Font(String),
}
impl Key {
    pub(super) fn path(&self, prefs: &Path) -> Outcome<PathBuf> {
        let dir = prefs.parent().ok_or(IO)?;
        let p = match self {
            Self::Preferences => return Ok(prefs.to_owned()),
            Self::Materials => dir.join("materials.json"),
            Self::Machine => dir.join("machine-preferences.json"),
            Self::Symbols => dir.join("symbols/libraries.sqlite"),
            Self::Font(s) => {
                if !s.to_ascii_lowercase().ends_with(".svg")
                    || s.len() > 160
                    || s.starts_with('.')
                    || s.contains(['/', '\\', ':'])
                    || s.contains(char::is_control)
                {
                    return Err(INVALID);
                }
                dir.join("stroke-fonts").join(s)
            }
        };
        if p == prefs {
            return Err(INVALID);
        }
        if p.parent() != Some(dir) {
            safe_directory(p.parent().ok_or(IO)?)?;
        }
        Ok(p)
    }
}
pub(super) fn safe_directory(dir: &Path) -> Outcome<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(IO),
    }
}
pub(super) fn read(path: &Path, limit: usize) -> Outcome<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => return Err(IO),
    };
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| IO)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IO)?;
    if bytes.len() > limit {
        return Err(INVALID);
    }
    Ok(Some(bytes))
}
pub(crate) fn atomic(path: &Path, bytes: &[u8], new: bool) -> Outcome<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|_| IO)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| IO)?;
    file.write_all(bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| IO)?;
    if read(file.path(), bytes.len())?.as_deref() != Some(bytes) {
        return Err(IO);
    }
    if new {
        file.persist_noclobber(path)
    } else {
        file.persist(path)
    }
    .map_err(|_| IO)?;
    sync_parent(parent).map_err(|_| IO)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Original {
    file: Key,
    before: Option<String>,
    after: Option<String>,
}
pub(super) struct Change {
    pub file: Key,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}
// Secondary stores (machine, materials, symbols and fonts) do not know
// the active preference file name, which can be set on the command line.
static ACTIVE_PROFILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
pub(crate) fn start_session(prefs: PathBuf) -> Outcome<()> {
    recover(&prefs)?;
    ACTIVE_PROFILE.set(prefs).map_err(|_| RECOVER)
}

pub(crate) fn require_session_ready() -> Outcome<()> {
    ACTIVE_PROFILE
        .get()
        .map_or(Ok(()), |prefs| require_ready(prefs))
}

pub(crate) fn require_ready(prefs: &Path) -> Outcome<()> {
    match fs::symlink_metadata(marker(prefs)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(RECOVER),
    }
}
fn marker(prefs: &Path) -> PathBuf {
    prefs.with_extension("restore-journal")
}
#[cfg(test)]
thread_local! {
    static FAIL_UNLINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
fn remove(path: &Path) -> Outcome<()> {
    #[cfg(test)]
    if path.extension().is_some_and(|ext| ext == "restore-journal") && FAIL_UNLINK.get() {
        return Err(IO);
    }
    fs::remove_file(path).map_err(|_| IO)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    sync_parent(parent).map_err(|_| IO)
}
fn put(path: &Path, data: Option<&[u8]>) -> Outcome<()> {
    if let Some(b) = data {
        atomic(path, b, false)
    } else {
        remove(path)
    }
}
fn record(prefs: &Path, changes: &[Change]) -> Outcome<()> {
    let mut entries = Vec::new();
    let mut total = 0;
    for c in changes {
        total += c.before.as_ref().map_or(0, Vec::len);
        if total > MAX || c.after.as_ref().is_some_and(|v| v.len() > MAX) {
            return Err(INVALID);
        }
        if read(&c.file.path(prefs)?, MAX)? != c.before {
            return Err(CHANGED);
        }
        entries.push(Original {
            file: c.file.clone(),
            before: c.before.as_ref().map(|b| STANDARD.encode(b)),
            after: c.after.as_ref().map(|b| hash(b)),
        });
    }
    let raw = serde_json::to_string(&entries).map_err(|_| INVALID)?;
    let bytes = serde_json::to_vec(&(hash(raw.as_bytes()), raw)).map_err(|_| INVALID)?;
    if bytes.len() > MAX * 2 {
        return Err(INVALID);
    }
    atomic(&marker(prefs), &bytes, true)
}
pub(crate) fn recover(prefs: &Path) -> Outcome<()> {
    if require_ready(prefs).is_ok() {
        return Ok(());
    }
    let _lock = super::history::lock(prefs)?;
    recover_locked(prefs)
}
fn recover_locked(prefs: &Path) -> Outcome<()> {
    let path = marker(prefs);
    let Some(bytes) = read(&path, MAX * 2)? else {
        return Ok(());
    };
    let (digest, raw): (String, String) = serde_json::from_slice(&bytes).map_err(|_| RECOVER)?;
    if digest != hash(raw.as_bytes()) {
        return Err(RECOVER);
    }
    let entries: Vec<Original> = serde_json::from_str(&raw).map_err(|_| RECOVER)?;
    for item in entries.into_iter().rev() {
        let dest = item.file.path(prefs)?;
        let old = item
            .before
            .map(|v| STANDARD.decode(v))
            .transpose()
            .map_err(|_| RECOVER)?;
        let now = read(&dest, MAX)?;
        if now == old {
            continue;
        }
        if now.as_ref().map(|b| hash(b)) != item.after {
            return Err(RECOVER);
        }
        put(&dest, old.as_deref())?;
    }
    remove(&path)
}
pub(super) fn publish(prefs: &Path, changes: Vec<Change>, cancel: &AtomicBool) -> Outcome<()> {
    if cancel.load(Ordering::Acquire) {
        return Err("backup.cancelled");
    }
    if changes.is_empty() {
        return Ok(());
    }
    let _lock = super::history::lock(prefs)?;
    require_ready(prefs)?;
    if let Err(error) = record(prefs, &changes) {
        require_ready(prefs)?;
        return Err(error);
    }
    let result = (|| {
        for c in &changes {
            let path = c.file.path(prefs)?;
            if read(&path, MAX)? != c.before {
                return Err(CHANGED);
            }
            put(&path, c.after.as_deref())?;
            if read(&path, MAX)? != c.after {
                return Err(IO);
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        recover_locked(prefs).map_err(|_| RECOVER)?;
        return Err(e);
    }
    if remove(&marker(prefs)).is_err() && require_ready(prefs).is_err() {
        // Keep the live session on its old version even if marker cleanup failed.
        recover_locked(prefs).map_err(|_| RECOVER)?;
        return Err(IO);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_multi_store_restore_reverts_and_repeats() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("preferences.json");
        fs::write(&path, b"old").unwrap();
        let plan = vec![
            Change {
                file: Key::Preferences,
                before: Some(b"old".to_vec()),
                after: Some(b"new".to_vec()),
            },
            Change {
                file: Key::Machine,
                before: None,
                after: Some(vec![2]),
            },
        ];
        record(&path, &plan).unwrap();
        for c in &plan {
            put(&c.file.path(&path).unwrap(), c.after.as_deref()).unwrap();
        }
        let journal = fs::read(marker(&path)).unwrap();
        let writer = super::super::history::lock(&path).unwrap();
        assert_eq!(recover(&path), Err(CHANGED));
        assert_eq!(fs::read(&path).unwrap(), b"new");
        drop(writer);
        recover(&path).unwrap();
        fs::write(marker(&path), journal).unwrap();
        recover(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert!(!Key::Machine.path(&path).unwrap().exists());
        assert_eq!(
            publish(&path, plan, &AtomicBool::new(true)),
            Err("backup.cancelled")
        );
        assert_eq!(fs::read(path).unwrap(), b"old");
    }
    #[test]
    fn stale_corrupt_and_unsafe_targets_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("preferences.json");
        assert!(Key::Font("../bad.svg".into()).path(&p).is_err());
        let c = Change {
            file: Key::Preferences,
            before: None,
            after: Some(vec![1]),
        };
        fs::write(&p, b"changed").unwrap();
        assert_eq!(publish(&p, vec![c], &AtomicBool::new(false)), Err(CHANGED));
        fs::write(marker(&p), b"bad").unwrap();
        assert_eq!(recover(&p), Err(RECOVER));
        assert_eq!(fs::read(&p).unwrap(), b"changed");
    }

    #[test]
    fn quality869_failed_marker_unlink_rolls_back_and_blocks_a_third_version() {
        use crate::preferences::{save_preferences_atomic, Preferences};
        let tmp = tempfile::tempdir().unwrap();
        let prefs = tmp.path().join("custom.json");
        let before = Preferences::default();
        save_preferences_atomic(&prefs, &before).unwrap();
        let old = fs::read(&prefs).unwrap();
        let mut after = before.clone();
        after.display.interface_zoom_percent = 110;
        let changes = vec![
            Change {
                file: Key::Preferences,
                before: Some(old.clone()),
                after: Some(serde_json::to_vec_pretty(&after).unwrap()),
            },
            Change {
                file: Key::Machine,
                before: None,
                after: Some(b"{}".to_vec()),
            },
        ];
        FAIL_UNLINK.set(true);
        let result = publish(&prefs, changes, &AtomicBool::new(false));
        FAIL_UNLINK.set(false);
        assert_eq!(result, Err(RECOVER));
        assert!(marker(&prefs).exists());
        assert_eq!(fs::read(&prefs).unwrap(), old);
        assert!(!Key::Machine.path(&prefs).unwrap().exists());
        after.display.interface_zoom_percent = 125;
        assert!(save_preferences_atomic(&prefs, &after).is_err());
        assert_eq!(fs::read(&prefs).unwrap(), old);
        recover(&prefs).unwrap();
        assert!(!marker(&prefs).exists());
        save_preferences_atomic(&prefs, &after).unwrap();
    }
}
