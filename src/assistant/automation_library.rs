//! Inert local scripts. Call file operations on a worker; this module never executes.
use super::python::ScriptSource;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct Snapshot {
    pub entries: BTreeMap<String, ScriptSource>,
    pub revision: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    entries: BTreeMap<String, ScriptSource>,
}
pub enum Change {
    Put {
        previous_id: Option<String>,
        script: ScriptSource,
    },
    Remove {
        id: String,
    },
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Automation operation cancelled".into())
    } else {
        Ok(())
    }
}
pub fn identity(script: &ScriptSource) -> Result<String, String> {
    script.validate()?;
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(script).map_err(|e| e.to_string())?)
    ))
}
pub fn load(path: &Path, cancel: &AtomicBool) -> Result<Snapshot, String> {
    checkpoint(cancel)?;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Snapshot::default()),
        Err(_) => return Err("Could not open automation library".into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read automation library")?;
    checkpoint(cancel)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Automation library exceeds8MiB storage admission".into());
    }
    let content: File = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid automation library; original preserved")?;
    if content.version != 1 || content.entries.len() > 256 {
        return Err("Unsupported automation library version or entry count".into());
    }
    for (id, script) in &content.entries {
        checkpoint(cancel)?;
        if *id != identity(script)? {
            return Err("Automation library content identity mismatch; original preserved".into());
        }
    }
    Ok(Snapshot {
        entries: content.entries,
        revision: format!("{:x}", Sha256::digest(&bytes)),
    })
}
/// Compare-and-replace while holding a per-library lock; stale instances cannot overwrite.
pub fn change(
    path: &Path,
    expected: &str,
    change: Change,
    cancel: &AtomicBool,
) -> Result<Snapshot, String> {
    checkpoint(cancel)?;
    let parent = path.parent().ok_or("Automation library has no parent")?;
    fs::create_dir_all(parent).map_err(|_| "Could not create automation library directory")?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options
        .open(path.with_extension("lock"))
        .map_err(|_| "Could not open automation library lock")?;
    lock.try_lock()
        .map_err(|_| "Automation library is busy in another instance; reload and retry")?;
    let mut snapshot = load(path, cancel)?;
    if snapshot.revision != expected {
        return Err("Automation library changed; reload before saving".into());
    }
    match change {
        Change::Put {
            previous_id,
            script,
        } => {
            let id = identity(&script)?;
            if let Some(previous) = previous_id {
                if snapshot.entries.remove(&previous).is_none() {
                    return Err("Automation no longer exists; reload the library".into());
                }
            }
            snapshot.entries.insert(id, script);
        }
        Change::Remove { id } => {
            if snapshot.entries.remove(&id).is_none() {
                return Err("Automation no longer exists; reload the library".into());
            }
        }
    }
    if snapshot.entries.len() > 256 {
        return Err("Automation library supports at most256 entries".into());
    }
    let bytes = serde_json::to_vec(&File {
        version: 1,
        entries: snapshot.entries.clone(),
    })
    .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Automation library exceeds8MiB storage admission".into());
    }
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| "Could not allocate automation staging file")?;
    let staging = parent.join(format!(
        ".automations-{:016x}.tmp",
        u64::from_le_bytes(random)
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&staging)
            .map_err(|_| "Could not stage automation library")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "Could not write automation library")?;
        checkpoint(cancel)?;
        crate::preferences::replace_file(&staging, path)
            .map_err(|_| "Could not replace automation library")?;
        snapshot.revision = format!("{:x}", Sha256::digest(&bytes));
        Ok(snapshot)
    })();
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script() -> ScriptSource {
        serde_json::from_value(serde_json::json!({"sdk_version":1,"title":"Inert","source":"raise ValueError('must not execute on load')",
            "parameters":{"width":{"label":"Width","value":4.}}})).unwrap()
    }
    #[test]
    fn inert_roundtrip_replacement_removal_and_stale_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automations.json");
        let cancel = AtomicBool::new(false);
        let original = script();
        let id = identity(&original).unwrap();
        let first = change(
            &path,
            "",
            Change::Put {
                previous_id: None,
                script: original.clone(),
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(load(&path, &cancel).unwrap().entries[&id], original);
        let bytes = fs::read(&path).unwrap();
        assert!(change(&path, "", Change::Remove { id: id.clone() }, &cancel).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let mut edited = original;
        edited.title = "Renamed".into();
        let second = change(
            &path,
            &first.revision,
            Change::Put {
                previous_id: Some(id.clone()),
                script: edited.clone(),
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(second.entries.len(), 1);
        assert!(!second.entries.contains_key(&id));
        let last = change(
            &path,
            &second.revision,
            Change::Remove {
                id: identity(&edited).unwrap(),
            },
            &cancel,
        )
        .unwrap();
        assert!(last.entries.is_empty());
    }
    #[test]
    fn corrupt_cancelled_and_locked_writes_preserve_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automations.json");
        let cancel = AtomicBool::new(false);
        fs::write(&path, b"corrupt").unwrap();
        assert!(change(
            &path,
            "",
            Change::Put {
                previous_id: None,
                script: script()
            },
            &cancel
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"corrupt");
        fs::remove_file(&path).unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(change(
            &path,
            "",
            Change::Put {
                previous_id: None,
                script: script()
            },
            &cancel
        )
        .is_err());
        drop(lock);
        assert!(change(
            &path,
            "",
            Change::Put {
                previous_id: None,
                script: script()
            },
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(!path.exists());
        let stored = change(
            &path,
            "",
            Change::Put {
                previous_id: None,
                script: script(),
            },
            &cancel,
        )
        .unwrap();
        let mut content: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let id = stored.entries.keys().next().unwrap();
        content["entries"][id]["source"] = serde_json::json!("pass");
        fs::write(&path, serde_json::to_vec(&content).unwrap()).unwrap();
        assert!(load(&path, &cancel).is_err());
    }
}
