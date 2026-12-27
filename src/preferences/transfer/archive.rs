//! Portable profile. The directory layout, credentials, device IDs and local
//! restore journal never form part of the interchange format.
use super::journal::{self, MAX};
use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

pub const SETTINGS: usize = 0;
pub const PRESETS: usize = 1;
pub const DEVICES: usize = 2;
pub const MATERIALS: usize = 3;
pub const MACROS: usize = 4;
pub const POSITIONS: usize = 5;
pub const AUTOMATIONS: usize = 6;
pub const SYMBOLS: usize = 7;
pub const FONTS: usize = 8;
pub const COUNT: usize = 9;
pub type Mask = [bool; COUNT];
pub const DEFAULT: Mask = [true, true, true, true, true, true, false, true, true];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub group: usize,
    pub scope: String,
    pub name: String,
    pub value: Value,
}
impl Item {
    pub fn new(group: usize, scope: &str, name: &str, value: impl Serialize) -> Outcome<Self> {
        Ok(Self {
            group,
            scope: scope.into(),
            name: name.into(),
            value: serde_json::to_value(value).map_err(|_| INVALID)?,
        })
    }
    pub fn data<T: DeserializeOwned>(&self) -> Outcome<T> {
        serde_json::from_value(self.value.clone()).map_err(|_| INVALID)
    }
    pub fn key(&self) -> (usize, String, String) {
        // The same display name can describe different work areas. Never
        // collapse positions from those profiles into a single device.
        let scope = match self.group {
            DEVICES => self.value.to_string(),
            POSITIONS | AUTOMATIONS => self.value[0].to_string(),
            _ => self.scope.to_lowercase(),
        };
        (self.group, scope, self.name.to_lowercase())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub included: Mask,
    pub items: Vec<Item>,
}
impl Bundle {
    pub fn capture(p: &Preferences, devices: &[MachineProfile], admit: Admit) -> Outcome<Self> {
        let content = Content::capture(p, devices, Selection::default(), admit)?;
        Self::legacy(content, admit)
    }
    fn legacy(content: Content, admit: Admit) -> Outcome<Self> {
        let mut out = Self {
            included: [false; COUNT],
            items: vec![],
        };
        if let Some(settings) = content.settings {
            out.included[SETTINGS] = true;
            out.items
                .push(Item::new(SETTINGS, "", "SparkLine", settings)?);
        }
        if let Some(groups) = content.presets {
            out.included[PRESETS] = true;
            let mut seen = BTreeSet::new();
            for (ns, json) in groups {
                if !NAMES.contains(&ns.as_str()) || !seen.insert(ns.clone()) {
                    return Err(INVALID);
                }
                for p in exchange::decode(&ns, json.as_bytes()).map_err(|_| INVALID)? {
                    out.items.push(Item::new(PRESETS, &ns, &p.name, p.value)?);
                }
            }
        }
        if let Some(devices) = content.devices {
            out.included[DEVICES] = true;
            for d in devices {
                out.items.push(Item::new(DEVICES, "", &d.name, &d)?)
            }
        }
        out.check(admit)?;
        Ok(out)
    }
    pub fn group(&self, id: usize) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |e| e.group == id)
    }
    pub fn check(&self, admit: Admit) -> Outcome<()> {
        if self.items.len() > 8192
            || !self.included.contains(&true)
            || self.group(SETTINGS).count() != usize::from(self.included[SETTINGS])
        {
            return Err(INVALID);
        }
        let mut names = BTreeSet::new();
        for e in &self.items {
            if e.group >= COUNT
                || !self.included[e.group]
                || e.name.trim().is_empty()
                || e.name.len() > 1024
                || e.scope.len() > 1024
                || e.name.contains(char::is_control)
                || e.scope.contains(char::is_control)
                || !names.insert(e.key())
            {
                return Err(INVALID);
            }
        }
        self.preferences(&Preferences::default(), &[], admit)?;
        self.machine(&[], &Default::default())?;
        self.materials(&Default::default())?;
        Ok(())
    }
    pub fn preferences(
        &self,
        p: &Preferences,
        devices: &[MachineProfile],
        admit: Admit,
    ) -> Outcome<Preferences> {
        let mut out = p.clone();
        if let Some(item) = self
            .group(SETTINGS)
            .next()
            .filter(|_| self.included[SETTINGS])
        {
            if item.name != "SparkLine" || !item.scope.is_empty() {
                return Err(INVALID);
            }
            let s: Personal = item.data()?;
            out.display = s.display;
            out.snapping = s.snapping;
            out.panels = s.panels;
            out.creation = s.creation;
            out.duplication = s.duplication;
            out.layer_defaults = s.layer_defaults;
            out.motion.jog_feed_mm_min = s.jog_feed_mm_min;
        }
        if self.included[PRESETS] {
            out.presets.retain(|ns, _| !NAMES.contains(&ns.as_str()));
            for e in self.group(PRESETS) {
                if !NAMES.contains(&e.scope.as_str()) {
                    return Err(INVALID);
                }
                admit(&e.scope, &e.value).map_err(|_| "backup.preset_error")?;
                out.presets
                    .entry(e.scope.clone())
                    .or_default()
                    .push(NamedPreset {
                        name: e.name.clone(),
                        value: e.value.clone(),
                    });
            }
        }
        if self.included[DEVICES] {
            out.device_templates.clear();
            for e in self.group(DEVICES) {
                let d: Template = e.data()?;
                if !e.scope.is_empty() || d.name != e.name {
                    return Err(INVALID);
                }
                if !devices.iter().any(|machine| Template::from(machine) == d) {
                    out.device_templates.push(d)
                }
            }
        }
        out.validate().map_err(|_| INVALID)?;
        Ok(out)
    }
    pub fn encode(&self, mask: Mask) -> Outcome<Vec<u8>> {
        let included = std::array::from_fn(|i| self.included[i] && mask[i]);
        if !included.contains(&true) {
            return Err("backup.none");
        }
        let payload = serde_json::to_string(&Self {
            included,
            items: self
                .items
                .iter()
                .filter(|e| included[e.group])
                .cloned()
                .collect(),
        })
        .map_err(|_| INVALID)?;
        let bytes = serde_json::to_vec(&Envelope {
            version: 2,
            format: "sparkline-profile".into(),
            sha256: hash(payload.as_bytes()),
            payload,
        })
        .map_err(|_| INVALID)?;
        if bytes.len() > MAX {
            return Err("backup.large");
        }
        Ok(bytes)
    }
    pub fn read(path: &Path, admit: Admit) -> Outcome<Self> {
        let bytes = journal::read(path, MAX)?.ok_or(IO)?;
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if envelope.version == 1 {
            return Self::legacy(Content::read(path, None)?, admit);
        }
        if envelope.version != 2
            || envelope.format != "sparkline-profile"
            || hash(envelope.payload.as_bytes()) != envelope.sha256
        {
            return Err(INVALID);
        }
        let bundle: Self = serde_json::from_str(&envelope.payload).map_err(|_| INVALID)?;
        bundle.check(admit)?;
        Ok(bundle)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn admit(_: &str, v: &Value) -> Result<Value, String> {
        Ok(v.clone())
    }
    #[test]
    fn legacy_roundtrip_ignores_local_identity_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("v1.sparkprofile");
        let p = Preferences {
            debug_mode: true,
            ..Default::default()
        };
        export(
            &file,
            &p,
            &[],
            Selection::default(),
            admit,
            &AtomicBool::new(false),
        )
        .unwrap();
        let portable = Bundle::read(&file, admit).unwrap();
        let mut bytes = portable.encode(DEFAULT).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("debug_mode"));
        fs::write(&file, &bytes).unwrap();
        assert_eq!(Bundle::read(&file, admit).unwrap(), portable);
        assert!(portable.preferences(&p, &[], admit).unwrap().debug_mode);
        bytes[75] ^= 1;
        fs::write(&file, bytes).unwrap();
        assert!(Bundle::read(&file, admit).is_err());
        let mut broken = portable.clone();
        broken.items.push(portable.items[0].clone());
        assert!(broken.check(admit).is_err());
    }
}
