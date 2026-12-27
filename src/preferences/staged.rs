//! Shared preference-store staging. Only explicit publication replaces the destination.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}

fn stamp(path: &Path) -> Result<Option<Stamp>, PreferenceError> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !m.is_file() {
        return Err(PreferenceError::Invalid(
            "Preferences destination must be a regular file".into(),
        ));
    }
    Ok(Some(Stamp {
        len: m.len(),
        modified: m.modified().ok(),
        created: m.created().ok(),
        #[cfg(unix)]
        identity: (m.dev(), m.ino()),
    }))
}
fn check(cancel: &AtomicBool) -> Result<(), PreferenceError> {
    if cancel.load(Ordering::Acquire) {
        Err(PreferenceError::Invalid(
            "Preferences update cancelled".into(),
        ))
    } else {
        Ok(())
    }
}
pub struct StagedSave {
    target: PathBuf,
    temporary: PathBuf,
    original: Option<Stamp>,
}
impl Drop for StagedSave {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
    }
}
impl StagedSave {
    pub fn prepare(
        path: &Path,
        expected: Option<&Preferences>,
        draft: &Preferences,
        cancel: &AtomicBool,
    ) -> Result<Self, PreferenceError> {
        check(cancel)?;
        super::transfer::journal::require_ready(path).map_err(|_| {
            PreferenceError::Invalid(
                "Restart to recover the profile before saving preferences".into(),
            )
        })?;
        draft.validate()?;
        let original = stamp(path)?;
        if original.is_some() {
            let existing = fs::read(path)?;
            let decoded = decode_preferences(&existing)
                .map_err(|e| PreferenceError::ExistingFileInvalid(e.to_string()))?;
            if expected.is_some_and(|p| p != &decoded) || stamp(path)? != original {
                return Err(PreferenceError::Invalid(
                    "Preferences changed on disk; reload settings before updating".into(),
                ));
            }
        }
        check(cancel)?;
        let parent = path.parent().ok_or_else(|| {
            PreferenceError::Invalid("preferences path has no parent directory".into())
        })?;
        fs::create_dir_all(parent)?;
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary = parent.join(format!(".preferences-{}-{time}.tmp", std::process::id()));
        let staged = Self {
            target: path.into(),
            temporary,
            original,
        };
        let bytes = serde_json::to_vec_pretty(draft)?;
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&staged.temporary)?;
        for chunk in bytes.chunks(65536) {
            check(cancel)?;
            file.write_all(chunk)?;
        }
        file.write_all(b"\n")?;
        file.sync_all()?;
        check(cancel)?;
        Ok(staged)
    }
    pub fn publish(self, cancel: &AtomicBool) -> Result<(), PreferenceError> {
        check(cancel)?;
        if stamp(&self.target)? != self.original {
            return Err(PreferenceError::Invalid(
                "Preferences destination changed before publication".into(),
            ));
        }
        check(cancel)?;
        super::transfer::journal::require_ready(&self.target).map_err(|_| {
            PreferenceError::Invalid(
                "Restart to recover the profile before saving preferences".into(),
            )
        })?;
        replace_file(&self.temporary, &self.target)?;
        sync_parent(self.target.parent().unwrap())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (PathBuf, Preferences, AtomicBool) {
        let path = super::super::tests::temporary_path("settings.json");
        let before = Preferences::default();
        save_preferences_atomic(&path, &before).unwrap();
        (path, before, AtomicBool::new(false))
    }
    #[test]
    fn prepared_update_is_inert_and_drop_or_cancel_preserves_disk() {
        let (path, before, cancel) = fixture();
        let bytes = fs::read(&path).unwrap();
        let mut after = before.clone();
        after.display.decimal_places = 4;
        let staged = StagedSave::prepare(&path, Some(&before), &after, &cancel).unwrap();
        let temp = staged.temporary.clone();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        drop(staged);
        assert!(!temp.exists());
        let staged = StagedSave::prepare(&path, Some(&before), &after, &cancel).unwrap();
        let temp = staged.temporary.clone();
        cancel.store(true, Ordering::Release);
        assert!(staged.publish(&cancel).is_err());
        assert!(!temp.exists());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn native_and_ai_writers_reject_stale_publication_and_preserve_external_edits() {
        let (path, before, cancel) = fixture();
        let mut after = before.clone();
        after.display.decimal_places = 3;
        let staged = StagedSave::prepare(&path, Some(&before), &after, &cancel).unwrap();
        let mut external = before.clone();
        external.display.grid_visible = false;
        save_preferences_atomic(&path, &external).unwrap();
        assert!(staged.publish(&cancel).is_err());
        assert_eq!(load_preferences(&path).preferences, external);
        assert!(StagedSave::prepare(&path, Some(&before), &after, &cancel).is_err());
        let staged = StagedSave::prepare(&path, Some(&external), &after, &cancel).unwrap();
        staged.publish(&cancel).unwrap();
        assert_eq!(load_preferences(&path).preferences, after);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn new_destination_race_and_invalid_existing_file_do_not_overwrite() {
        let path = super::super::tests::temporary_path("settings.json");
        let p = Preferences::default();
        let cancel = AtomicBool::new(false);
        let staged = StagedSave::prepare(&path, Some(&p), &p, &cancel).unwrap();
        fs::write(&path, b"external writer").unwrap();
        assert!(staged.publish(&cancel).is_err());
        assert!(StagedSave::prepare(&path, Some(&p), &p, &cancel).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external writer");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
