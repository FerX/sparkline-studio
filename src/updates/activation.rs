//! Keep the original application intact. Only a verified child that reaches
//! its first frames can replace the small per-user selection file.
use super::{package, Error, Policy, Progress, Ready, Result};
use package::Phase;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const ACTIVATE: &str = "SPARKLINE_CONFIRM_UPDATE";

#[derive(Clone, Debug)]
pub(crate) struct Store {
    pub(super) root: PathBuf,
    pub policy: Policy,
}

impl Store {
    pub fn new(preferences: &Path) -> Result<Self> {
        let policy = Policy::current()?;
        let root = preferences.with_file_name("updates-v1").join(policy.target);
        Ok(Self { policy, root })
    }

    pub(super) fn ensure(&self) -> Result<()> {
        fs::create_dir_all(&self.root)?;
        if !self.root.symlink_metadata()?.is_dir() {
            return Err(Error::Storage);
        }
        Ok(())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.ensure()?;
        let mut file = tempfile::NamedTempFile::new_in(&self.root)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(self.root.join(name))
            .map_err(|_| Error::Storage)?;
        Ok(())
    }

    pub fn automatic(&self) -> Result<bool> {
        let path = self.root.join("automatic");
        if !path.try_exists()? {
            return Ok(true);
        }
        match package::read_limited(&path, 3)?.as_slice() {
            b"on" => Ok(true),
            b"off" => Ok(false),
            _ => Err(Error::Storage),
        }
    }

    pub fn set_automatic(&self, enabled: bool) -> Result<()> {
        self.write("automatic", if enabled { b"on" } else { b"off" })
    }

    pub(super) fn selected(&self) -> Result<Option<String>> {
        let pointer = self.root.join("active");
        if !pointer.try_exists()? {
            return Ok(None);
        }
        let text = String::from_utf8(package::read_limited(&pointer, package::MAX_COPY_ID)?)
            .map_err(|_| Error::Invalid)?;
        if package::archive_digest(&text).is_none() {
            return Err(Error::Invalid);
        }
        Ok(Some(text))
    }

    fn here(&self, id: &str) -> bool {
        if package::archive_digest(id).is_none() {
            return false;
        }
        let entry = self
            .root
            .join(id)
            .join("payload")
            .join(package::executable(self.policy.target));
        matches!((entry.canonicalize(),std::env::current_exe().and_then(fs::canonicalize)),(Ok(a),Ok(b)) if a==b)
    }

    pub(super) fn rollback(&self, id: &str) -> Result<()> {
        if self.selected()?.as_deref() != Some(id) {
            return Err(Error::Incompatible);
        }
        fs::remove_file(self.root.join("active"))?;
        Ok(())
    }

    pub fn use_base(&self) -> Result<()> {
        let id = self.selected()?.ok_or(Error::Incompatible)?;
        if !self.here(&id) {
            return Err(Error::Incompatible);
        }
        self.rollback(&id)
    }

    pub(super) fn confirm(&self, id: &str, running: &Path) -> Result<()> {
        let ready = self.verified(id, Phase::Confirm, &Progress::default())?;
        if ready.exe.canonicalize()? != running.canonicalize()? {
            return Err(Error::Incompatible);
        }
        self.write("active", id.as_bytes())
    }

    pub fn initialize(&self) -> Result<(bool, bool)> {
        if let Ok(id) = std::env::var(ACTIVATE) {
            self.confirm(&id, &std::env::current_exe()?)?;
        }
        let current = self.selected()?.is_some_and(|id| self.here(&id));
        Ok((self.automatic()?, current))
    }

    pub(super) fn restart(&self, ready: &Ready) -> Result<()> {
        let verified = self.verified(&ready.id, Phase::Restart, &Progress::default())?;
        if ready.revision != verified.revision || ready.exe != verified.exe {
            return Err(Error::Incompatible);
        }
        relaunch(verified.exe)
            .env(ACTIVATE, &ready.id)
            .spawn()
            .map_err(|error| {
                Error::launch_failure(if cfg!(windows) {
                    error.raw_os_error()
                } else {
                    None
                })
            })?;
        Ok(())
    }
}

// Never switch an explicitly selected profile to the operator's default on restart.
fn relaunch(exe: PathBuf) -> Command {
    let mut command = Command::new(exe);
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--preferences-file" {
            if let Some(path) = args.next() {
                command.arg(arg).arg(path);
            }
        } else if arg == "--window-menus" {
            command.arg(arg);
        }
    }
    command
}

pub(crate) fn redirect(args: &[String]) -> bool {
    // CLI diagnostics and isolated development copies always address the requested executable.
    if cfg!(debug_assertions)
        || super::microsoft_store()
        || std::env::var_os(ACTIVATE).is_some()
        || args
            .iter()
            .skip(1)
            .any(|s| s.starts_with("--") && s != "--project" && s != "--window-menus")
    {
        return false;
    }
    let Ok(policy) = Policy::current() else {
        return false;
    };
    if policy.key.is_none() {
        return false;
    }
    let Ok(path) = crate::preferences::default_preferences_path() else {
        return false;
    };
    let Ok(store) = Store::new(&path) else {
        return false;
    };
    let Ok(Some(id)) = store.selected() else {
        return false;
    };
    if store.here(&id) {
        return false;
    }
    let Ok(ready) = store.verified(&id, Phase::Active, &Progress::default()) else {
        return false;
    };
    Command::new(ready.exe)
        .args(args.iter().skip(1))
        .env_remove(ACTIVATE)
        .spawn()
        .is_ok()
}

#[derive(Clone, Default)]
pub(crate) struct AfterClose(Arc<Mutex<Option<(Store, Ready)>>>);
impl AfterClose {
    pub fn arm(&self, store: Store, ready: Ready) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some((store, ready));
        }
    }
    pub fn run(&self) {
        let Some((store, ready)) = self.0.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        if let Err(error) = store.restart(&ready) {
            // The application closed cleanly, but the verified replacement became unavailable.
            if let Ok(exe) = std::env::current_exe() {
                let _ = relaunch(exe)
                    .env_remove(ACTIVATE)
                    .arg(error.failure_flag())
                    .spawn();
            }
        }
    }
}
