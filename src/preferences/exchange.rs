//! JSON files holding the named presets of one editor namespace.
//!
//! A file is admitted whole or not at all, and an import never replaces a
//! stored preset.

use super::{same_name, validate_namespace, validate_preset_name, NamedPreset, Preferences};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

pub const PRESET_FILE_FORMAT: &str = "sparkline-studio-presets";
pub const PRESET_FILE_VERSION: u64 = 1;
pub const MAX_PRESET_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PRESETS: usize = 256;
const MAX_NAME_CHARS: usize = 80;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    format: String,
    version: u64,
    namespace: String,
    presets: Vec<NamedPreset>,
}

/// Why a preset file was neither written nor imported.
#[derive(Clone, Debug, PartialEq)]
pub enum PresetFileError {
    Read(String),
    Write(String),
    TooLarge,
    NotPresetFile(String),
    UnsupportedVersion(u64),
    OtherNamespace(String),
    Empty,
    DuplicateName(String),
    /// A value or name the owning editor does not accept.
    InvalidPreset {
        name: String,
        detail: String,
    },
    TooManyPresets,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresetImport {
    /// Presets added to the store, renamed ones included.
    pub added: usize,
    /// Presets already stored with the same values.
    pub skipped: usize,
    /// File name and stored name of each preset whose name was taken.
    pub renamed: Vec<(String, String)>,
}

impl Preferences {
    /// Encode every preset of `namespace`. `admit` is the owning editor's
    /// reader: a preset it rejects stops the export, so a written file can
    /// always be imported again.
    pub fn export_presets(
        &self,
        namespace: &str,
        admit: impl Fn(&Value) -> Result<Value, String>,
    ) -> Result<Vec<u8>, PresetFileError> {
        validate_namespace(namespace).map_err(|error| PresetFileError::Write(error.to_string()))?;
        let presets = self.presets.get(namespace).cloned().unwrap_or_default();
        if presets.is_empty() {
            return Err(PresetFileError::Empty);
        }
        for preset in &presets {
            admit(&preset.value).map_err(|detail| PresetFileError::InvalidPreset {
                name: preset.name.clone(),
                detail,
            })?;
        }
        let file = PresetFile {
            format: PRESET_FILE_FORMAT.into(),
            version: PRESET_FILE_VERSION,
            namespace: namespace.into(),
            presets,
        };
        let mut bytes = serde_json::to_vec_pretty(&file)
            .map_err(|error| PresetFileError::Write(error.to_string()))?;
        bytes.push(b'\n');
        if bytes.len() > MAX_PRESET_FILE_BYTES {
            return Err(PresetFileError::TooLarge);
        }
        Ok(bytes)
    }

    /// Add the presets of a file to `namespace`. Equal presets are skipped and
    /// a taken name gets a number; on any error nothing changes. `admit`
    /// returns a value as the owning editor reads it, used for comparison; the
    /// stored value is the file's own.
    pub fn import_presets(
        &mut self,
        namespace: &str,
        bytes: &[u8],
        admit: impl Fn(&Value) -> Result<Value, String>,
    ) -> Result<PresetImport, PresetFileError> {
        let incoming = decode(namespace, bytes)?;
        let mut names = BTreeSet::new();
        let mut admitted = Vec::with_capacity(incoming.len());
        for preset in incoming {
            let invalid = |detail: String| PresetFileError::InvalidPreset {
                name: preset.name.clone(),
                detail,
            };
            validate_preset_name(&preset.name).map_err(|error| invalid(error.to_string()))?;
            if !names.insert(preset.name.to_lowercase()) {
                return Err(PresetFileError::DuplicateName(preset.name));
            }
            let value = admit(&preset.value).map_err(invalid)?;
            admitted.push((preset, value));
        }

        let mut stored = self.presets.get(namespace).cloned().unwrap_or_default();
        // A stored preset the editor no longer reads is compared as written.
        let read = |value: &Value| admit(value).unwrap_or_else(|_| value.clone());
        // Free names are taken first, so a number never lands on a name that
        // another preset of the same file carries.
        let taken: BTreeSet<String> = stored
            .iter()
            .map(|preset| preset.name.to_lowercase())
            .collect();
        let reserved: BTreeSet<String> = taken.union(&names).cloned().collect();
        let mut assigned = BTreeSet::new();
        let mut report = PresetImport::default();
        let mut additions = Vec::new();
        for (mut preset, value) in admitted {
            let existing = stored
                .iter()
                .find(|other| clashes(&other.name, &preset.name));
            if let Some(existing) = existing {
                if read(&existing.value) == value {
                    report.skipped += 1;
                    continue;
                }
                let mut number = 2usize;
                let free = loop {
                    let candidate = numbered(&preset.name, number);
                    let key = candidate.to_lowercase();
                    match stored.iter().find(|other| clashes(&other.name, &candidate)) {
                        Some(other) if read(&other.value) == value => break None,
                        None if !reserved.contains(&key) && !assigned.contains(&key) => {
                            assigned.insert(key);
                            break Some(candidate);
                        }
                        _ => number += 1,
                    }
                };
                let Some(free) = free else {
                    report.skipped += 1;
                    continue;
                };
                report.renamed.push((preset.name.clone(), free.clone()));
                preset.name = free;
            }
            report.added += 1;
            additions.push(preset);
        }
        if stored.len() + additions.len() > MAX_PRESETS {
            return Err(PresetFileError::TooManyPresets);
        }
        if !additions.is_empty() {
            stored.append(&mut additions);
            self.presets.insert(namespace.to_owned(), stored);
        }
        Ok(report)
    }
}

pub(super) fn decode(namespace: &str, bytes: &[u8]) -> Result<Vec<NamedPreset>, PresetFileError> {
    if bytes.len() > MAX_PRESET_FILE_BYTES {
        return Err(PresetFileError::TooLarge);
    }
    let not_presets = |error: serde_json::Error| PresetFileError::NotPresetFile(error.to_string());
    // Identity and version come first: a later format may carry other fields.
    let header: Value = serde_json::from_slice(bytes).map_err(not_presets)?;
    if header.get("format").and_then(Value::as_str) != Some(PRESET_FILE_FORMAT) {
        return Err(PresetFileError::NotPresetFile(format!(
            "missing \"format\": \"{PRESET_FILE_FORMAT}\""
        )));
    }
    match header.get("version").and_then(Value::as_u64) {
        Some(PRESET_FILE_VERSION) => {}
        Some(other) => return Err(PresetFileError::UnsupportedVersion(other)),
        None => {
            return Err(PresetFileError::NotPresetFile(
                "missing numeric \"version\"".into(),
            ))
        }
    }
    // Decoding the bytes again also rejects repeated fields.
    let file: PresetFile = serde_json::from_slice(bytes).map_err(not_presets)?;
    if file.namespace != namespace {
        return Err(PresetFileError::OtherNamespace(file.namespace));
    }
    if file.presets.is_empty() {
        return Err(PresetFileError::Empty);
    }
    if file.presets.len() > MAX_PRESETS {
        return Err(PresetFileError::TooManyPresets);
    }
    Ok(file.presets)
}

/// Names the store cannot hold side by side.
fn clashes(left: &str, right: &str) -> bool {
    same_name(left, right) || left.to_lowercase() == right.to_lowercase()
}

fn numbered(name: &str, number: usize) -> String {
    let suffix = format!(" ({number})");
    let kept: String = name.chars().take(MAX_NAME_CHARS - suffix.len()).collect();
    format!("{}{suffix}", kept.trim_end())
}

/// Read a regular file no larger than a preset file may be.
pub fn read_preset_file(path: &Path) -> Result<Vec<u8>, PresetFileError> {
    let read = |error: std::io::Error| PresetFileError::Read(error.to_string());
    // Checked before opening: opening a pipe would block the interface.
    if !fs::metadata(path).map_err(read)?.is_file() {
        return Err(PresetFileError::Read("not a regular file".into()));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(read)?
        .take(MAX_PRESET_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(read)?;
    if bytes.len() > MAX_PRESET_FILE_BYTES {
        return Err(PresetFileError::TooLarge);
    }
    Ok(bytes)
}

/// Replace `path` only with a complete file.
pub fn write_preset_file(
    destination: &crate::plan_export::DestinationReview,
    bytes: &[u8],
) -> Result<(), PresetFileError> {
    let path = destination.target();
    let write = |error: std::io::Error| PresetFileError::Write(error.to_string());
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(write)?;
    file.write_all(bytes).map_err(write)?;
    // A temporary file starts private; a shared preset file should not.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(write)?;
    }
    file.as_file().sync_all().map_err(write)?;
    let staged = file.into_temp_path();
    destination
        .publish_staged(&staged, &std::sync::atomic::AtomicBool::new(false))
        .map_err(PresetFileError::Write)?;
    Ok(())
}

#[cfg(test)]
mod tests;
