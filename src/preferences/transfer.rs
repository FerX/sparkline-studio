//! A portable allowlist and a local, content-addressed restore point.
use super::*;
use crate::machine::{CoordinateMode, HomingAssumption, MachineProfile, OriginCorner};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::atomic::AtomicBool;

const LIMIT: usize = 32 * 1024 * 1024;
const INVALID: &str = "backup.invalid";
const IO: &str = "backup.io";
const NAMES: &[&str] = &[
    "code-qr",
    "code-128",
    "text-outline-layout",
    "text-single-line-layout",
    "image-processing",
    "effects-stack",
    "layer-recipes",
    "material-tests",
    "modifier-offset",
    "box_design",
    "folding_carton",
];
pub(crate) type Admit = fn(&str, &serde_json::Value) -> Result<serde_json::Value, String>;
type Outcome<T> = Result<T, &'static str>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Template {
    name: String,
    baud: u32,
    workspace_mm: [f64; 2],
    s_max: u32,
    version_prefix: String,
    coordinate_mode: CoordinateMode,
    origin: OriginCorner,
    homing: HomingAssumption,
}
impl From<&MachineProfile> for Template {
    fn from(p: &MachineProfile) -> Self {
        Self {
            name: p.name.clone(),
            baud: p.baud,
            workspace_mm: p.workspace_mm,
            s_max: p.s_max,
            version_prefix: p.version_prefix.clone(),
            coordinate_mode: p.coordinate_mode.clone(),
            origin: p.origin,
            homing: p.homing,
        }
    }
}
impl Template {
    pub(crate) fn label(&self) -> String {
        format!(
            "{} · {} × {} mm · S{}",
            self.name, self.workspace_mm[0], self.workspace_mm[1], self.s_max
        )
    }
    pub(crate) fn draft(&self, id: String) -> MachineProfile {
        MachineProfile {
            id,
            name: self.name.clone(),
            serial_port: String::new(),
            baud: self.baud,
            workspace_mm: self.workspace_mm,
            s_max: self.s_max,
            version_prefix: self.version_prefix.clone(),
            coordinate_mode: self.coordinate_mode.clone(),
            origin: self.origin,
            homing: self.homing,
            control_lines: Default::default(),
        }
    }
    fn valid(&self) -> bool {
        let mut p = self.draft("template".into());
        p.serial_port = "unassigned".into();
        !self.name.contains(char::is_control) && p.validate().is_ok()
    }
}
pub(super) fn validate_local(p: &Preferences) -> Result<(), PreferenceError> {
    if p.device_templates.len() > 256
        || p.device_templates
            .iter()
            .enumerate()
            .any(|(i, d)| !d.valid() || p.device_templates[..i].contains(d))
        || p.profile_undo
            .as_ref()
            .is_some_and(|s| s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(PreferenceError::Invalid(
            "Invalid device template or restore point".into(),
        ));
    }
    Ok(())
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Selection {
    pub settings: bool,
    pub presets: bool,
    pub devices: bool,
}
impl Default for Selection {
    fn default() -> Self {
        Self {
            settings: true,
            presets: true,
            devices: true,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Personal {
    display: DisplayPreferences,
    snapping: SnapPreferences,
    panels: PanelPreferences,
    creation: CreationPreferences,
    duplication: DuplicatePreferences,
    layer_defaults: crate::layer_defaults::LayerProgramDefaults,
    jog_feed_mm_min: f64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    settings: Option<Personal>,
    presets: Option<Vec<(String, String)>>,
    devices: Option<Vec<Template>>,
    // Only present for local undo. Never exported.
    expected: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    version: u32,
    sha256: String,
    payload: String,
}
fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
impl Content {
    fn selection(&self) -> Selection {
        Selection {
            settings: self.settings.is_some(),
            presets: self.presets.is_some(),
            devices: self.devices.is_some(),
        }
    }
    fn capture(
        p: &Preferences,
        profiles: &[MachineProfile],
        sel: Selection,
        admit: Admit,
    ) -> Outcome<Self> {
        p.validate().map_err(|_| INVALID)?;
        let settings = sel.settings.then(|| Personal {
            display: p.display.clone(),
            snapping: p.snapping.clone(),
            panels: p.panels.clone(),
            creation: p.creation.clone(),
            duplication: p.duplication.clone(),
            layer_defaults: p.layer_defaults.clone(),
            jog_feed_mm_min: p.motion.jog_feed_mm_min,
        });
        let mut presets = sel.presets.then(Vec::new);
        if let Some(groups) = &mut presets {
            for &ns in NAMES {
                if p.presets.get(ns).is_some_and(|v| !v.is_empty()) {
                    let bytes = p
                        .export_presets(ns, |v| admit(ns, v))
                        .map_err(|_| "backup.preset_error")?;
                    groups.push((
                        ns.to_owned(),
                        String::from_utf8(bytes).map_err(|_| INVALID)?,
                    ));
                }
            }
        }
        let mut devices = sel.devices.then(|| p.device_templates.clone());
        if let Some(list) = &mut devices {
            for d in profiles.iter().map(Template::from) {
                if !d.valid() {
                    return Err(INVALID);
                }
                if !list.contains(&d) {
                    list.push(d);
                }
            }
            if list.len() > 256 {
                return Err(INVALID);
            }
        }
        Ok(Self {
            settings,
            presets,
            devices,
            expected: None,
        })
    }
    fn encode(&self) -> Outcome<Vec<u8>> {
        let payload = serde_json::to_string(self).map_err(|_| INVALID)?;
        let data = serde_json::to_vec(&Envelope {
            format: "sparkline-profile".into(),
            version: 1,
            sha256: hash(payload.as_bytes()),
            payload,
        })
        .map_err(|_| INVALID)?;
        if data.len() > LIMIT {
            return Err(INVALID);
        }
        Ok(data)
    }
    fn read(path: &Path, receipt: Option<&str>) -> Outcome<Self> {
        let meta = fs::symlink_metadata(path).map_err(|_| IO)?;
        if !meta.is_file() || meta.len() > LIMIT as u64 {
            return Err(INVALID);
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(|_| IO)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| IO)?;
        if bytes.len() > LIMIT || receipt.is_some_and(|r| r != hash(&bytes)) {
            return Err(INVALID);
        }
        let file: Envelope = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if file.version != 1
            || file.format != "sparkline-profile"
            || file.sha256 != hash(file.payload.as_bytes())
        {
            return Err(INVALID);
        }
        let content: Self = serde_json::from_str(&file.payload).map_err(|_| INVALID)?;
        if content.expected.is_some() != receipt.is_some() {
            return Err(INVALID);
        }
        Ok(content)
    }
}
fn write_new(path: &Path, data: &[u8]) -> Outcome<()> {
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| IO)?;
    let result = f.write_all(data).and_then(|_| f.sync_all());
    drop(f);
    let mut bytes = Vec::new();
    if result.is_err()
        || fs::File::open(path)
            .and_then(|f| f.take(LIMIT as u64 + 1).read_to_end(&mut bytes))
            .is_err()
        || bytes != data
    {
        return Err(IO);
    }
    Ok(())
}
pub(crate) fn export(
    path: &Path,
    p: &Preferences,
    profiles: &[MachineProfile],
    sel: Selection,
    admit: Admit,
    cancel: &AtomicBool,
) -> Outcome<()> {
    let content = Content::capture(p, profiles, sel, admit)?;
    let bytes = content.encode()?;
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("backup.cancelled");
    }
    write_new(path, &bytes)?;
    Content::read(path, None)?;
    Ok(())
}

pub(crate) struct Review {
    pub before: Preferences,
    pub next: Preferences,
    pub differences: Vec<&'static str>,
    pub templates: Vec<String>,
    pub added: usize,
    pub skipped: usize,
    pub renamed: Vec<(String, String)>,
    pub undo: bool,
    pub selection: Selection,
    staged: Option<staged::StagedSave>,
    recovery: Option<(PathBuf, Vec<u8>)>,
}
fn point(path: &Path, key: &str) -> PathBuf {
    path.with_extension(format!("profile-{key}.json"))
}
impl Review {
    pub(crate) fn prepare(
        path: &Path,
        source: Option<&Path>,
        p: Preferences,
        profiles: &[MachineProfile],
        mut sel: Selection,
        admit: Admit,
        cancel: &AtomicBool,
    ) -> Outcome<Self> {
        let undo = source.is_none();
        let data = if let Some(source) = source {
            Content::read(source, None)?
        } else {
            let key = p.profile_undo.as_deref().ok_or(INVALID)?;
            Content::read(&point(path, key), Some(key))?
        };
        let available = data.selection();
        if undo {
            sel = available
        } else {
            sel.settings &= available.settings;
            sel.devices &= available.devices;
            sel.presets &= available.presets;
        }
        if !sel.settings && !sel.devices && !sel.presets {
            return Err("backup.none");
        }
        let mut original = Content::capture(&p, &[], sel, admit)?;
        if undo && data.expected != Some(hash(&original.encode()?)) {
            return Err("backup.changed");
        }
        let mut next = p.clone();
        let mut differences = vec![];
        if let Some(s) = data.settings.filter(|_| sel.settings) {
            macro_rules! copy_field {
                ($field:ident,$label:literal) => {
                    if next.$field != s.$field {
                        differences.push($label);
                        next.$field = s.$field;
                    }
                };
            }
            copy_field!(display, "settings_display");
            copy_field!(snapping, "settings_snapping");
            copy_field!(creation, "backup.creation");
            copy_field!(panels, "backup.panels");
            copy_field!(layer_defaults, "settings_layer_defaults");
            copy_field!(duplication, "backup.duplication");
            if next.motion.jog_feed_mm_min != s.jog_feed_mm_min {
                differences.push("backup.jog");
                next.motion.jog_feed_mm_min = s.jog_feed_mm_min;
            }
        }
        let mut templates = vec![];
        let mut added = 0;
        let mut skipped = 0;
        let mut renamed = vec![];
        if let Some(devices) = data.devices.filter(|_| sel.devices) {
            if devices.len() > 256 {
                return Err(INVALID);
            }
            if undo {
                next.device_templates.clear();
            }
            for d in devices {
                if !d.valid() {
                    return Err(INVALID);
                }
                if next.device_templates.contains(&d)
                    || (!undo && profiles.iter().any(|p| Template::from(p) == d))
                {
                    skipped += 1;
                    continue;
                }
                templates.push(d.label());
                next.device_templates.push(d);
            }
        }
        if let Some(groups) = data.presets.filter(|_| sel.presets) {
            if undo {
                next.presets.retain(|n, _| !NAMES.contains(&n.as_str()));
            }
            let mut seen = std::collections::BTreeSet::new();
            for (ns, contents) in groups {
                if !NAMES.contains(&ns.as_str()) || !seen.insert(ns.clone()) {
                    return Err(INVALID);
                }
                if cancel.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("backup.cancelled");
                }
                let result = next
                    .import_presets(&ns, contents.as_bytes(), |v| admit(&ns, v))
                    .map_err(|_| "backup.preset_error")?;
                added += result.added;
                skipped += result.skipped;
                renamed.extend(result.renamed);
            }
        }
        let mut staged = None;
        let mut recovery = None;
        if next != p {
            if undo {
                next.profile_undo = None;
            } else {
                original.expected =
                    Some(hash(&Content::capture(&next, &[], sel, admit)?.encode()?));
                let bytes = original.encode()?;
                let key = hash(&bytes);
                recovery = Some((point(path, &key), bytes));
                next.profile_undo = Some(key);
            }
            staged = Some(
                staged::StagedSave::prepare(path, Some(&p), &next, cancel)
                    .map_err(|_| "backup.changed")?,
            );
        }
        Ok(Self {
            before: p,
            next,
            differences,
            templates,
            added,
            skipped,
            renamed,
            undo,
            selection: sel,
            staged,
            recovery,
        })
    }
    pub(crate) fn publish(self, cancel: &AtomicBool) -> Outcome<Preferences> {
        let staged = self.staged.ok_or(INVALID)?;
        if let Some((path, bytes)) = self.recovery {
            let receipt = hash(&bytes);
            if !path.try_exists().map_err(|_| IO)? {
                write_new(&path, &bytes)?;
            }
            Content::read(&path, Some(&receipt))?;
        }
        staged.publish(cancel).map_err(|_| "backup.changed")?;
        Ok(self.next)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod archive;
pub(crate) mod journal;
pub(crate) mod operations;
pub(crate) mod merge;
pub(crate) mod snapshot;
