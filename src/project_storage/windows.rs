//! Keep the old contents reachable if Win32 moves the target but cannot install its replacement.
use std::{fs, io, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, ReplaceFileW, MOVEFILE_WRITE_THROUGH};

fn wide(path: &Path) -> Result<Vec<u16>, String> {
    let mut value: Vec<u16> = path.as_os_str().encode_wide().collect();
    if value.contains(&0) {
        return Err("Windows path contains an embedded NUL".into());
    }
    value.push(0);
    Ok(value)
}

fn move_without_replacement(source: &Path, target: &Path) -> Result<(), String> {
    let source = wide(source)?;
    let target = wide(target)?;
    // SAFETY: both buffers are NUL-terminated and live through the call.
    // Never set MOVEFILE_REPLACE_EXISTING, including during recovery.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(format!(
            "Could not atomically publish file: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

// A cleanup problem after a successful replacement must not turn a committed
// save into a failed one. Retain only the latest generated relative name.
static RETAINED_BACKUP: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(crate) fn take_backup_warning() -> Option<String> {
    RETAINED_BACKUP.try_lock().ok()?.take()
}

pub(super) fn publish(temp: &Path, target: &Path) -> Result<(), String> {
    if !target.try_exists().map_err(|e| e.to_string())? {
        return move_without_replacement(temp, target);
    }
    let old = wide(target)?;
    let new = wide(temp)?;
    let retained = replace_existing(target, |backup| {
        let saved: Vec<u16> = backup.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: all paths are NUL-terminated. The backup is generated under
        // the validated parent. Both reserved parameters must be null.
        let result = unsafe {
            ReplaceFileW(
                old.as_ptr(),
                new.as_ptr(),
                saved.as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })?;
    if let Some(name) = retained {
        *RETAINED_BACKUP.lock().unwrap_or_else(|e| e.into_inner()) = Some(name);
    }
    Ok(())
}

fn replace_existing(
    target: &Path,
    replace: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<Option<String>, String> {
    let original =
        fs::File::open(target).map_err(|e| format!("Could not inspect previous file: {e}"))?;
    let owner = crate::plan_export::receipt_from_file(&original)?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Reserve a fresh same-volume name. No recursive cleanup guard may
    // own the only surviving copy after ERROR_UNABLE_TO_MOVE_REPLACEMENT_2.
    let folder = tempfile::Builder::new()
        .prefix(".sparkline-")
        .tempdir_in(parent)
        .map_err(|e| format!("Could not reserve a backup for replacement: {e}"))?
        .keep();
    let backup = folder.join("original");
    let keep_name = || {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        format!(r"{name}\original")
    };
    if !crate::plan_export::still_owned(target, &owner) {
        let _ = fs::remove_dir(&folder);
        return Err("File changed before replacement".into());
    }
    let result = replace(&backup);
    // Keep the original open through replacement so its file ID cannot be
    // reused. Never restore or remove another writer's file by name alone.
    let ours = fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
        && crate::plan_export::still_owned(&backup, &owner);
    drop(original);
    if let Err(error) = result {
        if backup.try_exists().unwrap_or(true)
            && (!ours || move_without_replacement(&backup, target).is_err())
        {
            return Err(format!("Could not atomically publish file: {error}. Check {} beside the destination before recovering any previous copy.",keep_name()));
        }
        let _ = fs::remove_dir(&folder);
        return Err(format!("Could not atomically publish file: {error}"));
    }
    if !ours || fs::remove_file(&backup).is_err() {
        return Ok(Some(keep_name()));
    }
    let _ = fs::remove_dir(&folder);
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quality884_busy_backup_reports_cleanup_without_reverting_the_published_file() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("drawing.spark");
        fs::write(&target, b"previous").unwrap();
        let mut reader = None;
        let status = replace_existing(&target, |backup| {
            fs::rename(&target, backup).unwrap();
            fs::write(&target, b"updated").unwrap();
            reader = Some(
                fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ)
                    .open(backup)
                    .unwrap(),
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"updated");
        let retained = status.expect("the previous copy is still beside the destination");
        assert!(Path::new(&retained).is_relative() && retained.starts_with(".sparkline-"));
        assert_eq!(fs::read(root.path().join(&retained)).unwrap(), b"previous");
        drop(reader);
    }

    #[test]
    fn quality884_foreign_backup_is_neither_restored_nor_deleted() {
        for success in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let target = root.path().join("drawing.spark");
            let previous = root.path().join("moved");
            fs::write(&target, b"previous").unwrap();
            let mut other = None;
            let result = replace_existing(&target, |backup| {
                other = Some(backup.to_owned());
                fs::rename(&target, backup).unwrap();
                fs::rename(backup, &previous).unwrap();
                fs::write(backup, b"unrelated").unwrap();
                if success {
                    fs::write(&target, b"updated").unwrap();
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(1177))
                }
            });
            assert_eq!(result.is_ok(), success);
            assert_eq!(fs::read(previous).unwrap(), b"previous");
            assert_eq!(fs::read(other.unwrap()).unwrap(), b"unrelated");
            if success {
                assert_eq!(fs::read(&target).unwrap(), b"updated");
            } else {
                assert!(!target.exists());
            }
        }
    }

    #[test]
    fn quality884_failed_publication_preserves_the_original_and_never_clobbers_a_late_writer() {
        for late_writer in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let target = root.path().join("drawing.spark");
            fs::write(&target, b"saved").unwrap();
            let mut recovery = None;
            let err = replace_existing(&target, |backup| {
                recovery = Some(backup.to_owned());
                fs::rename(&target, backup).unwrap();
                if late_writer {
                    fs::write(&target, b"other").unwrap();
                }
                Err(io::Error::from_raw_os_error(1177))
            })
            .unwrap_err();
            let backup = recovery.unwrap();
            assert!(err.contains("1177"));
            if late_writer {
                assert_eq!(fs::read(&target).unwrap(), b"other");
                assert_eq!(fs::read(&backup).unwrap(), b"saved");
                assert!(err.contains(
                    backup
                        .parent()
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                ));
            } else {
                assert_eq!(fs::read(&target).unwrap(), b"saved");
                assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn quality884_failed_publication_before_rename_keeps_the_file_and_no_residue() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("drawing.spark");
        fs::write(&target, b"saved").unwrap();
        let error =
            replace_existing(&target, |_| Err(io::Error::from_raw_os_error(1176))).unwrap_err();
        assert!(error.contains("1176"));
        assert_eq!(fs::read(&target).unwrap(), b"saved");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn quality884_win32_replacement_and_no_clobber_use_distinct_paths() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("drawing.spark");
        let new = root.path().join("new.spark");
        fs::write(&new, b"saved").unwrap();
        publish(&new, &target).unwrap();
        fs::write(&new, b"modified").unwrap();
        assert!(move_without_replacement(&new, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"saved");
        publish(&new, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"modified");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
