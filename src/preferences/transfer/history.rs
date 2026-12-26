//! Local-only policy and receipts. Uploaded archives never control scheduling or deletion.
use super::{
    archive::{Bundle, COUNT, DEFAULT},
    journal,
    snapshot::Snapshot,
    *,
};
use std::sync::atomic::Ordering;
const DAY: u64 = 86_400_000;
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub enabled: bool,
    pub update: bool,
    pub days: u64,
    pub keep: usize,
    pub directory: Option<PathBuf>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            update: false,
            days: 1,
            keep: 10,
            directory: None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Periodic,
    Update,
    Restore,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyInfo {
    pub time: u64,
    pub kind: Kind,
    pub size: usize,
    pub path: PathBuf,
    digest: String,
    #[serde(skip)]
    pub date: String,
}
impl CopyInfo {
    pub fn verify(&self) -> Outcome<()> {
        if self.path.file_name()
            != Some(std::ffi::OsStr::new(&filename(
                self.time,
                self.kind,
                &self.digest,
            )))
        {
            return Err(INVALID);
        }
        let data = journal::read(&self.path, journal::MAX)?.ok_or(IO)?;
        if data.len() != self.size || hash(&data) != self.digest {
            return Err(INVALID);
        }
        Ok(())
    }
}
fn filename(time: u64, kind: Kind, digest: &str) -> String {
    format!("SparkLine-{kind:?}-{time}-{digest}.sparkprofile")
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub policy: Policy,
    pub copies: Vec<CopyInfo>,
    checked: u64,
}
impl History {
    fn location(p: &Path) -> PathBuf {
        p.with_extension("backup-history.json")
    }
    pub fn load(p: &Path) -> Outcome<Self> {
        let Some(bytes) = journal::read(&Self::location(p), 4 * 1024 * 1024)? else {
            return Ok(Self::default());
        };
        let mut h: Self = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if !matches!(h.policy.days, 1 | 7 | 30)
            || !(1..=100).contains(&h.policy.keep)
            || h.copies.len() > 4096
        {
            return Err(INVALID);
        }
        let times: Vec<_> = h.copies.iter().map(|c| c.time).collect();
        for (c, minute) in h
            .copies
            .iter_mut()
            .zip(crate::box_history::calendar_minutes(&times))
        {
            let [year, month, day, hour, min] = minute.fields;
            let sec = c.time / 1000 % 60;
            let zone = if minute.local { "" } else { " UTC" };
            c.date = format!("{day:02}/{month:02}/{year} · {hour:02}:{min:02}:{sec:02}{zone}");
        }
        Ok(h)
    }
    fn save(&self, p: &Path) -> Outcome<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| INVALID)?;
        if bytes.len() > 4 * 1024 * 1024 || self.copies.len() > 4096 {
            return Err(IO);
        }
        journal::atomic(&Self::location(p), &bytes, false)
    }
    pub fn configure(path: &Path, policy: Policy) -> Outcome<Self> {
        let _lock = lock(path)?;
        let mut h = Self::load(path)?;
        if h.policy != policy {
            h.policy = policy;
            h.checked = 0;
            h.save(path)?;
        }
        Ok(h)
    }
    fn directory(&self, path: &Path, kind: Kind) -> PathBuf {
        if kind != Kind::Restore {
            if let Some(dir) = &self.policy.directory {
                return dir.join("SparkLine Backups");
            }
        }
        path.with_extension("backups")
    }
    fn write(
        &mut self,
        path: &Path,
        b: &Bundle,
        kind: Kind,
        time: u64,
        cancel: &AtomicBool,
    ) -> Outcome<()> {
        let bytes = b.encode(if kind == Kind::Restore {
            [true; COUNT]
        } else {
            DEFAULT
        })?;
        let digest = hash(&bytes);
        let dir = self.directory(path, kind);
        if cancel.load(Ordering::Acquire) {
            return Err("backup.cancelled");
        }
        if kind == Kind::Periodic {
            self.checked = time;
            if self
                .copies
                .iter()
                .find(|r| r.kind == kind && r.path.parent() == Some(&dir))
                .is_some_and(|r| r.digest == digest && r.verify().is_ok())
            {
                return self.save(path);
            }
        }
        if kind != Kind::Restore && self.policy.directory.as_ref().is_some_and(|p| !p.is_dir()) {
            return Err(IO);
        }
        journal::safe_directory(&dir)?;
        let dest = dir.join(filename(time, kind, &digest));
        journal::atomic(&dest, &bytes, true)?;
        let receipt = CopyInfo {
            time,
            kind,
            path: dest,
            size: bytes.len(),
            digest,
            date: String::new(),
        };
        receipt.verify()?;
        self.copies.insert(0, receipt);
        self.save(path)?;
        if kind == Kind::Periodic {
            let mut n = 0;
            self.copies.retain(|c| {
                if c.kind != Kind::Periodic || c.path.parent() != Some(&dir) {
                    return true;
                }
                n += 1;
                n <= self.policy.keep || c.verify().is_err() || fs::remove_file(&c.path).is_err()
            });
            self.save(path)?;
        }
        Ok(())
    }
}
pub(super) fn lock(path: &Path) -> Outcome<fs::File> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|_| IO)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(path.with_extension("backup-lock"))
        .map_err(|_| IO)?;
    file.try_lock().map_err(|_| "backup.changed")?;
    Ok(file)
}
pub fn protect(path: &Path, b: &Bundle, cancel: &AtomicBool) -> Outcome<()> {
    let _lock = lock(path)?;
    History::load(path)?.write(path, b, Kind::Restore, now(), cancel)
}
pub fn run(path: &Path, admit: Admit, kind: Kind, cancel: &AtomicBool) -> Outcome<()> {
    let enabled = |h: &History| {
        if kind == Kind::Update {
            h.policy.update
        } else {
            h.policy.enabled && now().saturating_sub(h.checked) >= h.policy.days * DAY
        }
    };
    if !enabled(&History::load(path)?) {
        return Ok(());
    }
    let _lock = lock(path)?;
    let mut h = History::load(path)?;
    if !enabled(&h) {
        return Ok(());
    }
    let snapshot = Snapshot::load(path, admit, cancel)?;
    snapshot.current(cancel)?;
    h.write(path, &snapshot.bundle, kind, now(), cancel)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_copies_are_skipped_and_only_owned_periodic_files_rotate() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        let mut h = History::default();
        h.policy.keep = 1;
        let mut prefs = Preferences::default();
        let cancel = AtomicBool::new(false);
        let bundle = |p: &Preferences| Bundle::capture(p, &[], |_, v| Ok(v.clone())).unwrap();
        h.write(&p, &bundle(&prefs), Kind::Restore, 1, &cancel)
            .unwrap();
        h.write(&p, &bundle(&prefs), Kind::Periodic, 2, &cancel)
            .unwrap();
        let first = h.copies[0].path.clone();
        h.write(&p, &bundle(&prefs), Kind::Periodic, 3, &cancel)
            .unwrap();
        assert_eq!(h.copies.len(), 2);
        prefs.display.interface_zoom_percent = 95;
        h.write(&p, &bundle(&prefs), Kind::Periodic, 4, &cancel)
            .unwrap();
        assert!(!first.exists());
        assert_eq!(h.copies.len(), 2);
        assert!(h.copies[1].verify().is_ok());
        fs::write(&h.copies[0].path, b"foreign").unwrap();
        h.write(&p, &bundle(&prefs), Kind::Periodic, 5, &cancel)
            .unwrap();
        assert_eq!(h.copies.len(), 3);
        assert!(h.copies[1].verify().is_err());
    }
}
