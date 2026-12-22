//! GRBL 1.1 settings files are data, never controller programs.
use super::{ControllerObservation, MachineProfile, ObservedControllerState, ReadinessBlocker};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
pub(crate) type Values = BTreeMap<u32, String>;
pub(crate) const GROUPS: [&str; 8] = [
    "all", "general", "axes", "home", "laser", "steps", "speed", "travel",
];
pub(crate) fn group(id: u32) -> usize {
    match id {
        0 | 1 | 10..=13 => 1,
        2..=6 => 2,
        20..=27 => 3,
        30..=32 => 4,
        100..=102 => 5,
        110..=112 | 120..=122 => 6,
        130..=132 => 7,
        _ => 0,
    }
}
pub(crate) fn unit(id: u32) -> &'static str {
    match id {
        0 => "µs",
        1 | 26 => "ms",
        11 | 12 | 27 | 130..=132 => "mm",
        24 | 25 | 110..=112 => "mm/min",
        100..=102 => "step/mm",
        120..=122 => "mm/s²",
        _ => "",
    }
}
pub(crate) fn boolean(id: u32) -> bool {
    matches!(id,4..=6|13|20..=22|32)
}
pub(crate) fn mask(id: u32) -> bool {
    matches!(id, 2 | 3 | 23)
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Snapshot {
    pub profile: MachineProfile,
    pub epoch: u64,
    pub build: String,
    pub values: Values,
    pub writable: bool,
}
impl ControllerObservation {
    pub(super) fn supports_parameter_writes(&self, profile: &MachineProfile) -> bool {
        self.build.vendor_notice.is_none()
            && self.detected_firmware().is_some_and(|d| {
                d.spec().parameter_writes && profile.firmware_expectation().accepts(d)
            })
    }
}

impl Snapshot {
    pub(super) fn from_read(
        profile: &MachineProfile,
        obs: &ControllerObservation,
        values: Values,
    ) -> Self {
        let writable = obs.supports_parameter_writes(profile)
            && obs.controller_state == ObservedControllerState::Idle
            && ["M5", "M9", "S0"]
                .iter()
                .all(|word| obs.parser.modes.iter().any(|m| m == word))
            && obs.blockers(profile, obs.connection_epoch).iter().all(|b| {
                matches!(
                    b,
                    ReadinessBlocker::SpindleMaxMismatch { .. }
                        | ReadinessBlocker::LaserModeDisabled
                        | ReadinessBlocker::NonZeroSpindleMinimum { .. }
                        | ReadinessBlocker::HomingDisabled
                        | ReadinessBlocker::ReportUnitsInches
                )
            });
        Self {
            profile: profile.clone(),
            epoch: obs.connection_epoch,
            build: obs.build.version.clone(),
            values,
            writable,
        }
    }
    pub fn changes(&self, draft: &Values) -> Result<Vec<u32>, String> {
        if self.values.keys().ne(draft.keys()) {
            return Err("grbl.keys".into());
        }
        let mut changed = vec![];
        for (&id, value) in draft {
            if self.values[&id] == *value {
                continue;
            }
            if !self.writable || group(id) == 0 || !valid(id, value) {
                return Err(format!("${id}"));
            }
            if !equal(value, &self.values[&id]) {
                changed.push(id)
            }
        }
        let number = |id| draft.get(&id).and_then(|v| v.parse::<f64>().ok());
        if (changed.contains(&20) || changed.contains(&22))
            && number(20) == Some(1.)
            && number(22) != Some(1.)
        {
            return Err("grbl.limits".into());
        }
        if (changed.contains(&30) || changed.contains(&31))
            && !matches!((number(30),number(31)),(Some(max),Some(min)) if max>min)
        {
            return Err("grbl.range".into());
        }
        // Enable homing before soft limits; lower the minimum before reducing the maximum.
        changed.sort_by_key(|&id| match id {
            22 if number(22) == Some(1.) => 19,
            31 if number(31) < self.values[&31].parse().ok() => 29,
            _ => id,
        });
        Ok(changed)
    }
    pub fn backup(self, draft: Values, base: &Path) -> Result<Prepared, String> {
        let ids = self.changes(&draft)?;
        if ids.is_empty() {
            return Err("grbl.empty".into());
        }
        let dir = folder(base, &self.profile.id);
        fs::create_dir_all(&dir).map_err(|_| "grbl.file_error")?;
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| "grbl.file_error")?
            .as_nanos();
        let path = dir.join(format!("grbl-{stamp}.grbl"));
        save(&self.values, &path)?;
        if read(&path)? != self.values {
            return Err("grbl.file_error".into());
        }
        Ok(Prepared {
            original: self,
            draft,
            ids,
            path,
        })
    }
}
pub fn folder(base: &Path, id: &str) -> PathBuf {
    base.join("grbl-backups")
        .join(format!("{:x}", Sha256::digest(id.as_bytes())))
}
/// Constructed only after a successful, verified local backup.
#[derive(Debug)]
pub(crate) struct Prepared {
    original: Snapshot,
    draft: Values,
    ids: Vec<u32>,
    pub path: PathBuf,
}
impl Prepared {
    /// Reject a stale edit before even requesting its verification reads.
    /// The worker must still re-read and compare the entire snapshot.
    pub(super) fn applies_to(&self, profile: &MachineProfile, obs: &ControllerObservation) -> bool {
        self.original.writable
            && &self.original.profile == profile
            && self.original.epoch == obs.connection_epoch
            && self.original.build == obs.build.version
            && obs.supports_parameter_writes(profile)
    }

    pub(super) fn checked(&self, current: &Snapshot) -> Result<(&Values, &[u32]), String> {
        if &self.original != current || !current.writable {
            return Err("grbl.stale".into());
        }
        Ok((&self.draft, &self.ids))
    }
}
pub(super) fn equal(a: &str, b: &str) -> bool {
    a == b || matches!((a.parse::<f64>(),b.parse::<f64>()),(Ok(a),Ok(b)) if a.is_finite()&&a==b)
}
fn decimal(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 24
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && s.parse::<f64>().is_ok_and(f64::is_finite)
}
pub(crate) fn valid(id: u32, s: &str) -> bool {
    if !decimal(s) {
        return false;
    }
    let v = s.parse::<f64>().unwrap();
    let integer = v.fract() == 0.;
    let precision = s
        .split_once('.')
        .map_or(0, |(_, d)| d.trim_end_matches('0').len());
    precision <= 3
        && match id {
            0 => integer && (3.0..=255.).contains(&v),
            1 => integer && v <= 255.,
            10 => integer && v <= 3.,
            26 => integer && v <= 65535.,
            30 | 31 => integer && v <= 16_777_215. && (id == 31 || v > 0.),
            _ if boolean(id) => integer && v <= 1.,
            _ if mask(id) => integer && v <= 7.,
            _ => group(id) != 0 && v > 0. && v <= 1_000_000.,
        }
}
pub fn read(path: &Path) -> Result<Values, String> {
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 65536) {
        return Err("grbl.invalid_file".into());
    }
    let f = fs::File::open(path).map_err(|_| "grbl.file_error")?;
    let mut text = String::new();
    f.take(65537)
        .read_to_string(&mut text)
        .map_err(|_| "grbl.invalid_file")?;
    parse_values(&text)
}
pub(crate) fn parse_values(text: &str) -> Result<Values, String> {
    if text.len() > 65536 {
        return Err("grbl.invalid_file".into());
    }
    let mut values = Values::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let (key, value) = line
            .strip_prefix('$')
            .and_then(|s| s.split_once('='))
            .ok_or("grbl.invalid_file")?;
        let key = key.parse::<u32>().map_err(|_| "grbl.invalid_file")?;
        if !decimal(value) || values.insert(key, value.into()).is_some() || values.len() > 512 {
            return Err("grbl.invalid_file".into());
        }
    }
    if values.is_empty() {
        return Err("grbl.invalid_file".into());
    }
    Ok(values)
}
pub fn save(values: &Values, path: &Path) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| "grbl.file_error")?;
    let result = (|| -> std::io::Result<()> {
        for (k, v) in values {
            writeln!(file, "${k}={v}")?
        }
        file.sync_all()
    })();
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
        return Err("grbl.file_error".into());
    }
    Ok(())
}

use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc,
};
#[derive(Default)]
pub(super) struct Transfer {
    pub acknowledged: AtomicUsize,
    cancel: AtomicBool,
}
impl Transfer {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}
pub(crate) struct Pending {
    pub rx: mpsc::Receiver<Result<Snapshot, String>>,
    pub(super) transfer: Arc<Transfer>,
}
impl Pending {
    pub fn acknowledged(&self) -> usize {
        self.transfer.acknowledged.load(Ordering::Acquire)
    }
    pub fn cancel(&self) {
        self.transfer.cancel.store(true, Ordering::Release);
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel();
    }
}
