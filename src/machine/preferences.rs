//! Local-only saved positions and reviewed command macros.

use super::OriginAction;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, path::PathBuf};

const MAX_STORAGE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SavedPosition {
    pub id: String,
    pub profile_id: String,
    pub name: String,
    pub xy_mm: [f64; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandMacro {
    pub id: String,
    pub name: String,
    pub source: String,
}

/// Distance kept from the work area edges by the parking presets.
pub const PARKING_MARGIN_MM: f64 = 10.;

/// Where the head of one device rests: after a job, after a requested homing,
/// or on command. Work coordinates, like the saved positions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Parking {
    pub profile_id: String,
    pub xy_mm: [f64; 2],
    #[serde(default)]
    pub after_job: bool,
    #[serde(default)]
    pub after_homing: bool,
}

impl Parking {
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.profile_id, "Device")?;
        if self
            .xy_mm
            .iter()
            .any(|value| !value.is_finite() || value.abs() > 10_000.0)
        {
            return Err("Parking XY coordinates must be finite and within ±10000 mm".into());
        }
        Ok(())
    }

    /// Work zero with margin, centre, and the opposite corner with margin.
    pub fn presets(workspace_mm: [f64; 2]) -> [[f64; 2]; 3] {
        let near = |extent: f64| PARKING_MARGIN_MM.min(extent / 2.);
        [
            [near(workspace_mm[0]), near(workspace_mm[1])],
            [workspace_mm[0] / 2., workspace_mm[1] / 2.],
            [
                workspace_mm[0] - near(workspace_mm[0]),
                workspace_mm[1] - near(workspace_mm[1]),
            ],
        ]
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MachinePreferences {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending_imports: Vec<crate::preferences::transfer::archive::Item>,
    pub positions: Vec<SavedPosition>,
    pub macros: Vec<CommandMacro>,
    /// At most one entry per device; omitted from the file while empty, so
    /// earlier builds still read it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parking: Vec<Parking>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub automations: std::collections::BTreeMap<String, super::automation::Settings>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PositionDraft {
    profile_id: String,
    source_positions: Vec<SavedPosition>,
    pub entries: Vec<SavedPosition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacroClass {
    Status,
    Observation,
    LaserOff,
    ReviewedXyProgram,
}

impl SavedPosition {
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.id, "Position")?;
        validate_id(&self.profile_id, "Device")?;
        validate_name(&self.name, "Position")?;
        if self
            .xy_mm
            .iter()
            .any(|value| !value.is_finite() || value.abs() > 10_000.0)
        {
            return Err("Saved XY coordinates must be finite and within ±10000 mm".into());
        }
        Ok(())
    }
}

impl CommandMacro {
    pub fn validate(&self) -> Result<MacroClass, String> {
        validate_id(&self.id, "Macro")?;
        validate_name(&self.name, "Macro")?;
        classify_macro(&self.source)
    }
}

impl MachinePreferences {
    pub fn validate(&self) -> Result<(), String> {
        if self.positions.len() > 200 || self.macros.len() > 50 {
            return Err("Use at most 200 saved positions and 50 macros".into());
        }
        let mut position_ids = HashSet::new();
        let mut position_keys = HashSet::new();
        for position in &self.positions {
            position.validate()?;
            if !position_ids.insert(position.id.as_str()) {
                return Err("Position IDs must be unique".into());
            }
            if !position_keys.insert((position.profile_id.as_str(), position.name.to_lowercase())) {
                return Err("Position names must be unique per device".into());
            }
        }
        if self.automations.len() > 200 {
            return Err("Too many automation profiles".into());
        }
        for settings in self.automations.values() {
            settings.validate()?;
        }
        if self.parking.len() > 200 {
            return Err("Use at most 200 parking points".into());
        }
        let mut parked = HashSet::new();
        for parking in &self.parking {
            parking.validate()?;
            if !parked.insert(parking.profile_id.as_str()) {
                return Err("A device has one parking point".into());
            }
        }
        let mut macro_ids = HashSet::new();
        let mut macro_names = HashSet::new();
        for entry in &self.macros {
            entry.validate()?;
            if !macro_ids.insert(entry.id.as_str())
                || !macro_names.insert(entry.name.to_lowercase())
            {
                return Err("Macro IDs and names must be unique".into());
            }
        }
        Ok(())
    }
}

impl MachinePreferences {
    pub fn parking_for(&self, profile_id: &str) -> Option<&Parking> {
        self.parking
            .iter()
            .find(|parking| parking.profile_id == profile_id)
    }

    /// These preferences with the device's parking replaced by `parking`.
    pub fn with_parking(&self, parking: Parking) -> Result<Self, String> {
        let mut next = self.clone();
        next.parking
            .retain(|entry| entry.profile_id != parking.profile_id);
        next.parking.push(parking);
        next.validate()?;
        Ok(next)
    }
}

impl PositionDraft {
    pub fn capture(preferences: &MachinePreferences, profile_id: &str) -> Self {
        Self {
            profile_id: profile_id.to_owned(),
            source_positions: preferences.positions.clone(),
            entries: preferences
                .positions
                .iter()
                .filter(|position| position.profile_id == profile_id)
                .cloned()
                .collect(),
        }
    }

    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    pub fn propose(
        &self,
        current: &MachinePreferences,
        active_profile: &str,
    ) -> Result<MachinePreferences, String> {
        validate_id(&self.profile_id, "Device")?;
        if active_profile != self.profile_id {
            return Err("The active device changed while saved positions were being edited".into());
        }
        if current.positions != self.source_positions {
            return Err(
                "Saved positions changed while this editor was open; reopen it to continue".into(),
            );
        }
        if self
            .entries
            .iter()
            .any(|position| position.profile_id != self.profile_id)
        {
            return Err("Draft positions must belong to the captured device".into());
        }

        let mut positions = Vec::with_capacity(
            current
                .positions
                .len()
                .saturating_sub(
                    current
                        .positions
                        .iter()
                        .filter(|position| position.profile_id == self.profile_id)
                        .count(),
                )
                .saturating_add(self.entries.len()),
        );
        let mut inserted = false;
        for position in &current.positions {
            if position.profile_id == self.profile_id {
                if !inserted {
                    positions.extend(self.entries.iter().cloned());
                    inserted = true;
                }
            } else {
                positions.push(position.clone());
            }
        }
        if !inserted {
            positions.extend(self.entries.iter().cloned());
        }
        let proposal = MachinePreferences {
            positions,
            macros: current.macros.clone(),
            parking: current.parking.clone(),
            automations: current.automations.clone(),
            pending_imports: current.pending_imports.clone(),
        };
        proposal.validate()?;
        Ok(proposal)
    }
}

// Exact words, not floating-point comparisons or whitespace removal:
// neither a tiny non-zero axis nor "G1 0" may turn into a different request.
pub(crate) fn macro_origin(line: &str) -> Option<OriginAction> {
    let line = line.trim_matches(' ').to_ascii_uppercase();
    let mut rest = line.as_str();
    let mut word = |token: &str| {
        if let Some(tail) = rest.strip_prefix(token) {
            rest = tail.trim_start_matches(' ');
            true
        } else {
            false
        }
    };
    if !word("G10") {
        return None;
    }
    let action = if word("L20") {
        OriginAction::Set
    } else if word("L2") {
        OriginAction::Clear
    } else {
        return None;
    };
    (word("P1") && word("X0") && word("Y0") && rest.is_empty()).then_some(action)
}

pub fn classify_macro(source: &str) -> Result<MacroClass, String> {
    if source.trim().is_empty() || source.len() > 16 * 1024 || !source.is_ascii() {
        return Err("Enter an ASCII command program of at most 16 KiB".into());
    }
    let upper = source.trim().to_ascii_uppercase();
    if upper == "?" {
        return Ok(MacroClass::Status);
    }
    if matches!(upper.as_str(), "$$" | "$G" | "$#" | "$I" | "$N") {
        return Ok(MacroClass::Observation);
    }
    let lines = upper
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    if lines
        .iter()
        .all(|line| matches!(*line, "M5" | "S0" | "M5 S0"))
    {
        return Ok(MacroClass::LaserOff);
    }
    for line in &lines {
        if macro_origin(line).is_some() {
            continue;
        }
        if line.starts_with('$')
            || line.contains("M3")
            || line.contains("M4")
            || line.split_whitespace().any(|word| {
                word.starts_with('Z')
                    || word.starts_with('A')
                    || word.starts_with('B')
                    || word.starts_with('C')
            })
        {
            return Err(
                "Macros cannot write settings, enable the laser or address non-XY axes".into(),
            );
        }
        for word in line.split_whitespace() {
            let allowed = matches!(
                word,
                "G0" | "G00"
                    | "G1"
                    | "G01"
                    | "G17"
                    | "G21"
                    | "G40"
                    | "G49"
                    | "G54"
                    | "G90"
                    | "G91"
                    | "G94"
                    | "G92.1"
                    | "M5"
                    | "S0"
            ) || [b'X', b'Y', b'F'].contains(&word.as_bytes()[0]);
            if !allowed
                || word[1..].parse::<f64>().is_err()
                    && [b'X', b'Y', b'F'].contains(&word.as_bytes()[0])
            {
                return Err(format!("Unsupported macro word: {word}"));
            }
        }
    }
    Ok(MacroClass::ReviewedXyProgram)
}

fn validate_id(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 100 || value.contains('\0') {
        return Err(format!("{label} identity is invalid"));
    }
    Ok(())
}

fn validate_name(value: &str, label: &str) -> Result<(), String> {
    if value.trim().is_empty() || value.chars().count() > 120 || value.contains('\0') {
        return Err(format!("{label} name must contain at most 120 characters"));
    }
    Ok(())
}

pub struct MachinePreferencesStore {
    path: PathBuf,
}

impl MachinePreferencesStore {
    pub(super) fn bed_path(&self, profile: &super::MachineProfile) -> PathBuf {
        self.path.with_file_name(format!("bed-{}.json", profile.id))
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
    pub fn load(&self) -> Result<MachinePreferences, String> {
        if !self.path.exists() {
            return Ok(MachinePreferences::default());
        }
        let bytes = fs::read(&self.path)
            .map_err(|error| format!("Cannot read machine preferences: {error}"))?;
        if bytes.len() > MAX_STORAGE_BYTES {
            return Err("Machine preferences exceed 1 MiB; existing data was preserved".into());
        }
        let preferences: MachinePreferences = serde_json::from_slice(&bytes).map_err(|error| {
            format!("Machine preferences are corrupt; existing data was preserved: {error}")
        })?;
        preferences.validate()?;
        Ok(preferences)
    }
    pub fn save(&self, preferences: &MachinePreferences) -> Result<(), String> {
        crate::preferences::transfer::journal::require_session_ready()?;
        preferences.validate()?;
        let bytes = serde_json::to_vec_pretty(preferences).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_STORAGE_BYTES {
            return Err("Machine preferences exceed 1 MiB".into());
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let temporary = self
            .path
            .with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
        if let Err(error) = fs::rename(&temporary, &self.path) {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "Cannot replace machine preferences atomically: {error}"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn position(id: &str, profile_id: &str, name: &str, xy_mm: [f64; 2]) -> SavedPosition {
        SavedPosition {
            id: id.into(),
            profile_id: profile_id.into(),
            name: name.into(),
            xy_mm,
        }
    }

    fn macro_entry() -> CommandMacro {
        CommandMacro {
            id: "macro-1".into(),
            name: "Laser off".into(),
            source: "M5\nS0".into(),
        }
    }
    #[test]
    fn macro_classifier_rejects_power_settings_and_non_xy_motion() {
        assert_eq!(classify_macro("?").unwrap(), MacroClass::Status);
        assert_eq!(classify_macro("M5\nS0").unwrap(), MacroClass::LaserOff);
        assert_eq!(
            classify_macro("G21 G90\nG1 X10 Y20 F500").unwrap(),
            MacroClass::ReviewedXyProgram
        );
        assert!(classify_macro("M4 S100").is_err());
        assert!(classify_macro("$30=1000").is_err());
        assert!(classify_macro("G1 Z5 F100").is_err());
    }

    #[test]
    fn saved_preferences_roundtrip_and_corrupt_data_is_preserved() {
        let path = std::env::temp_dir().join(format!(
            "sparkline-machine-preferences-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MachinePreferencesStore::new(path.clone());
        let preferences = MachinePreferences {
            positions: vec![SavedPosition {
                id: "position-1".into(),
                profile_id: "virtual".into(),
                name: "Material corner".into(),
                xy_mm: [12.5, -3.0],
            }],
            macros: vec![CommandMacro {
                id: "macro-1".into(),
                name: "Laser off".into(),
                source: "M5\nS0".into(),
            }],
            parking: vec![],
            automations: Default::default(),
            pending_imports: vec![],
        };
        store.save(&preferences).unwrap();
        assert_eq!(store.load().unwrap(), preferences);
        fs::write(&path, b"{broken").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(store.load().is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn position_draft_preserves_precision_other_profiles_and_current_macros() {
        let precise = 12.345_678_901_234_f64;
        let source = MachinePreferences {
            positions: vec![
                position("a-1", "a", "First", [precise, -0.000_000_123]),
                position("b-1", "b", "Other", [90.0, 80.0]),
                position("a-2", "a", "Second", [3.0, 4.0]),
            ],
            macros: vec![macro_entry()],
            parking: vec![],
            automations: Default::default(),
            pending_imports: vec![],
        };
        let mut draft = PositionDraft::capture(&source, "a");
        assert_eq!(draft.profile_id(), "a");
        assert_eq!(draft.entries[0].xy_mm, [precise, -0.000_000_123]);
        draft.entries[1].name = "Renamed".into();

        let mut current = source.clone();
        current.macros.push(CommandMacro {
            id: "macro-2".into(),
            name: "Status".into(),
            source: "?".into(),
        });
        let proposal = draft.propose(&current, "a").unwrap();
        assert_eq!(proposal.macros, current.macros);
        assert_eq!(proposal.positions[0].id, "a-1");
        assert_eq!(proposal.positions[0].xy_mm, [precise, -0.000_000_123]);
        assert_eq!(proposal.positions[1].id, "a-2");
        assert_eq!(proposal.positions[1].name, "Renamed");
        assert_eq!(proposal.positions[2], source.positions[1]);
    }

    #[test]
    fn position_draft_rejects_stale_collection_and_profile_switch() {
        let source = MachinePreferences {
            positions: vec![position("a-1", "a", "First", [1.0, 2.0])],
            macros: vec![],
            parking: vec![],
            automations: Default::default(),
            pending_imports: vec![],
        };
        let draft = PositionDraft::capture(&source, "a");
        assert!(draft.propose(&source, "b").is_err());

        let mut stale = source.clone();
        stale.positions[0].xy_mm = [2.0, 3.0];
        assert!(draft.propose(&stale, "a").is_err());
    }

    #[test]
    fn position_draft_supports_empty_result_and_rejects_invalid_entries() {
        let source = MachinePreferences {
            positions: vec![
                position("a-1", "a", "First", [1.0, 2.0]),
                position("b-1", "b", "Other", [3.0, 4.0]),
            ],
            macros: vec![],
            parking: vec![],
            automations: Default::default(),
            pending_imports: vec![],
        };
        let mut empty = PositionDraft::capture(&source, "a");
        empty.entries.clear();
        assert_eq!(
            empty.propose(&source, "a").unwrap().positions,
            vec![source.positions[1].clone()]
        );

        let mut wrong_profile = PositionDraft::capture(&source, "a");
        wrong_profile.entries[0].profile_id = "b".into();
        assert!(wrong_profile.propose(&source, "a").is_err());

        let mut invalid_number = PositionDraft::capture(&source, "a");
        invalid_number.entries[0].xy_mm[0] = f64::NAN;
        assert!(invalid_number.propose(&source, "a").is_err());
    }

    #[test]
    fn preferences_reject_duplicate_position_ids_and_per_device_names() {
        let duplicate_ids = MachinePreferences {
            positions: vec![
                position("same", "a", "First", [1.0, 2.0]),
                position("same", "b", "Other", [3.0, 4.0]),
            ],
            macros: vec![],
            parking: vec![],
            automations: Default::default(),
            pending_imports: vec![],
        };
        assert!(duplicate_ids.validate().is_err());

        let duplicate_names = MachinePreferences {
            positions: vec![
                position("a-1", "a", "Corner", [1.0, 2.0]),
                position("a-2", "a", "corner", [3.0, 4.0]),
            ],
            macros: vec![],
            parking: vec![],
            automations: Default::default(),
            pending_imports: vec![],
        };
        assert!(duplicate_names.validate().is_err());
    }
}
