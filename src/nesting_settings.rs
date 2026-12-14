//! Application-local persistence for the last validated nesting settings.
//!
//! Settings never belong to an artwork document. A failed write restores the
//! exact in-memory preferences and never replaces a damaged preferences file.

use crate::nesting_host::NestingSettings;
use crate::preferences::{PreferenceError, Preferences};
use std::path::Path;

const NAMESPACE: &str = "nesting_session";
const NAME: &str = "Last used";

pub(crate) fn load(preferences: &Preferences) -> (NestingSettings, Option<String>) {
    match preferences.load_preset::<NestingSettings>(NAMESPACE, NAME) {
        Ok(settings) => match settings.validate_persistent() {
            Ok(()) => (settings, None),
            Err(error) => (NestingSettings::default(), Some(error)),
        },
        Err(PreferenceError::PresetNotFound(_)) => (NestingSettings::default(), None),
        Err(error) => (NestingSettings::default(), Some(error.to_string())),
    }
}

pub(crate) fn persist(
    path: &Path,
    preferences: &mut Preferences,
    settings: &NestingSettings,
) -> Result<(), PreferenceError> {
    settings
        .validate_persistent()
        .map_err(PreferenceError::Invalid)?;
    let before = preferences.clone();
    let exists = preferences
        .preset_names(NAMESPACE)?
        .into_iter()
        .any(|name| name == NAME);
    let mutation = if exists {
        preferences.update_preset(NAMESPACE, NAME, settings)
    } else {
        preferences.save_preset(NAMESPACE, NAME, settings)
    };
    if let Err(error) = mutation {
        *preferences = before;
        return Err(error);
    }
    if let Err(error) = crate::preferences::save_preferences_atomic(path, preferences) {
        *preferences = before;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nesting_host::{NestingDestination, RotationChoice};
    use std::time::SystemTime;

    fn temporary_path() -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "sparkline-nesting-settings-{}-{stamp}",
                std::process::id()
            ))
            .join("preferences.json")
    }

    #[test]
    fn settings_round_trip_without_display_rounding() {
        let path = temporary_path();
        let mut preferences = Preferences::default();
        let settings = NestingSettings {
            spacing_mm: 0.123_456_789,
            edge_margin_mm: 4.987_654_321,
            rotation: RotationChoice::Deg15,
            destination: NestingDestination::ExistingJobPages,
            max_pages: 37,
            ..NestingSettings::default()
        };
        persist(&path, &mut preferences, &settings).unwrap();
        let loaded_preferences = crate::preferences::load_preferences(&path);
        let (loaded, warning) = load(&loaded_preferences.preferences);
        assert!(warning.is_none());
        assert_eq!(loaded, settings);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn invalid_saved_settings_fall_back_without_mutating_preferences() {
        let mut preferences = Preferences::default();
        let invalid = NestingSettings {
            memory_mib: 1,
            ..NestingSettings::default()
        };
        preferences.save_preset(NAMESPACE, NAME, &invalid).unwrap();
        let before = preferences.clone();
        let (loaded, warning) = load(&preferences);
        assert_eq!(loaded, NestingSettings::default());
        assert!(warning.is_some());
        assert_eq!(preferences, before);
    }

    #[test]
    fn failed_disk_write_restores_exact_in_memory_preferences() {
        let path = temporary_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{ damaged preferences").unwrap();
        let mut preferences = Preferences::default();
        let before = preferences.clone();
        assert!(persist(&path, &mut preferences, &NestingSettings::default()).is_err());
        assert_eq!(preferences, before);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ damaged preferences");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
