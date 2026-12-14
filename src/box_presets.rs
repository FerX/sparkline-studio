//! Validated application-local presets for Box Designer drafts.
//!
//! Presets are deliberately stored in the host preferences, never in an
//! artwork document. Loading changes only the editor draft. The owning Studio
//! supplies its preferences path so tests and alternate sessions remain
//! isolated from the operator's settings.

use crate::preferences::{PreferenceError, Preferences};
use sparkline_box_design::{validate_definition, BoxDefinition};
use std::path::Path;

pub(crate) const PRESET_NAMESPACE: &str = "box_design";

/// Decode and validate a complete box definition before it can replace an
/// editor draft. This is also the admission used by Save/Update/Duplicate in
/// the shared preset controls.
pub(crate) fn load_definition(
    preferences: &Preferences,
    namespace: &str,
    name: &str,
) -> Result<BoxDefinition, PreferenceError> {
    let definition: BoxDefinition = preferences.load_preset(namespace, name)?;
    validate_definition(&definition)
        .map_err(|error| PreferenceError::Invalid(error.to_string()))?;
    Ok(definition)
}

/// Persist a completed preset mutation atomically. A damaged existing file is
/// never replaced, and any write failure restores the exact in-memory store.
pub(crate) fn persist_changes(
    preferences_path: &Path,
    before: Preferences,
    preferences: &mut Preferences,
) -> Result<(), PreferenceError> {
    if let Err(error) = crate::preferences::save_preferences_atomic(preferences_path, preferences) {
        *preferences = before;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparkline_box_design::{
        HandleAxis, InsetOpening, LidHandle, LidStyle, SeamMethod, SplitPolicy,
    };
    use std::{fs, time::SystemTime};

    fn supported_definition() -> BoxDefinition {
        BoxDefinition {
            width: 180.123_456_789,
            depth: 120.987_654_321,
            height: 60.125,
            front_height: None,
            floor_rise: None,
            thickness: 3.125,
            compartments: true,
            columns: 3,
            rows: 2,
            divider_height: 45.25,
            removed: Vec::new(),
            wall_layout: None,
            wall_links: None,
            finger_width: Some(6.25),
            finger_space: Some(7.125),
            joint_clearance: 0.05,
            lid_style: LidStyle::Inset,
            lid_handle: LidHandle::LongRounded,
            lid_clearance: 0.125,
            lid_play: 0.375,
            lid_height: 12.25,
            brim_height: 3.25,
            handle_height: 24.5,
            fitted_handles: true,
            handle_width: 40.25,
            handle_axis: HandleAxis::Vertical,
            handle_clearance: 0.05,
            fang_size: 8.25,
            inset_openings: vec![
                InsetOpening::Center,
                InsetOpening::Top,
                InsetOpening::Bottom,
                InsetOpening::Left,
                InsetOpening::Right,
            ],
            inset_slot_placement: Default::default(),
            inset_hole_diameter: 20.25,
            inset_slot_length: 30.25,
            inset_slot_width: 10.25,
            inset_slot_inset: 15.25,
            assembly_references: true,
            reference_height: 3.25,
            reference_margin: 2.25,
            split: Some(SplitPolicy {
                panel_overrides: Default::default(),
                panel_methods: Default::default(),
                usable_width: 90.25,
                usable_height: 75.125,
                rotate: true,
                method: SeamMethod::Backing,
                pitch: 18.75,
                depth: 2.0,
                backing_width: Some(25.25),
            }),
        }
    }

    fn temporary_path(label: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "sparkline-box-presets-{}-{stamp}",
                std::process::id()
            ))
            .join(label)
    }

    #[test]
    fn every_supported_definition_field_round_trips_without_display_rounding() {
        let definition = supported_definition();
        validate_definition(&definition).unwrap();
        let mut preferences = Preferences::default();
        preferences.display.decimal_places = 0;
        preferences
            .save_preset(PRESET_NAMESPACE, "Workshop", &definition)
            .unwrap();

        let loaded = load_definition(&preferences, PRESET_NAMESPACE, "Workshop").unwrap();
        assert_eq!(loaded, definition);
    }

    #[test]
    fn invalid_definition_is_rejected_without_changing_the_store() {
        let mut preferences = Preferences::default();
        let mut invalid = supported_definition();
        invalid.thickness = 0.1;
        preferences
            .save_preset(PRESET_NAMESPACE, "Invalid", &invalid)
            .unwrap();
        let before = preferences.clone();

        assert!(load_definition(&preferences, PRESET_NAMESPACE, "Invalid").is_err());
        assert_eq!(preferences, before);
    }

    #[test]
    fn corrupt_existing_preferences_are_preserved_on_preset_write() {
        let path = temporary_path("preferences.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{ damaged preferences").unwrap();
        let disk_before = fs::read(&path).unwrap();
        let before = Preferences::default();
        let mut changed = before.clone();
        changed
            .save_preset(PRESET_NAMESPACE, "Workshop", &supported_definition())
            .unwrap();

        assert!(persist_changes(&path, before.clone(), &mut changed).is_err());
        assert_eq!(changed, before);
        assert_eq!(fs::read(&path).unwrap(), disk_before);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn atomic_persistence_reloads_the_exact_validated_definition() {
        let path = temporary_path("preferences.json");
        let definition = supported_definition();
        let mut preferences = Preferences::default();
        preferences
            .save_preset(PRESET_NAMESPACE, "Workshop", &definition)
            .unwrap();
        persist_changes(&path, Preferences::default(), &mut preferences).unwrap();

        let loaded = crate::preferences::load_preferences(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(
            load_definition(&loaded.preferences, PRESET_NAMESPACE, "Workshop").unwrap(),
            definition
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
