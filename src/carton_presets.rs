//! Validated application-local presets for folding-carton drafts.
//!
//! Like the box presets they live in the host preferences, never in an
//! artwork document, and loading one changes only the editor draft.

use crate::carton_host::FoldProcessing;
use crate::preferences::{PreferenceError, Preferences};
use serde::{Deserialize, Serialize};
use sparkline_box_design::carton::{validate_carton, CartonDefinition};

pub(crate) const PRESET_NAMESPACE: &str = "folding_carton";

/// What a carton preset recalls: the whole draft and how its folds are made.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct CartonPreset {
    pub definition: CartonDefinition,
    pub fold: FoldProcessing,
}

/// Decode and validate a preset before it can replace an editor draft.
pub(crate) fn load_preset(
    preferences: &Preferences,
    namespace: &str,
    name: &str,
) -> Result<CartonPreset, PreferenceError> {
    let preset: CartonPreset = preferences.load_preset(namespace, name)?;
    validate_carton(&preset.definition)
        .map_err(|error| PreferenceError::Invalid(error.to_string()))?;
    if let FoldProcessing::Perforation { cut_mm, skip_mm } = preset.fold {
        let usable = |value: f64| value.is_finite() && (0.5..=50.0).contains(&value);
        if !(usable(cut_mm) && usable(skip_mm)) {
            return Err(PreferenceError::Invalid(
                "the perforation lengths must be between 0.5 and 50 mm".into(),
            ));
        }
    }
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparkline_box_design::carton::{Board, CartonModel};

    fn preset() -> CartonPreset {
        CartonPreset {
            definition: CartonDefinition {
                model: CartonModel::Slotted0201,
                board: Board::Corrugated,
                length: 300.125,
                width: 200.5,
                height: 150.0,
                thickness: 3.0,
                glue_flap: Some(32.5),
                tuck: None,
                corner_radius: None,
                slot_width: None,
                external: false,
                thumb_notch: None,
                hang_hole: None,
                window: None,
                cells: None,
            },
            fold: FoldProcessing::Perforation {
                cut_mm: 6.0,
                skip_mm: 2.5,
            },
        }
    }

    #[test]
    fn a_preset_round_trips_exactly_and_stays_apart_from_box_presets() {
        let mut preferences = Preferences::default();
        preferences
            .save_preset(PRESET_NAMESPACE, "Shipping", &preset())
            .unwrap();
        assert_eq!(
            load_preset(&preferences, PRESET_NAMESPACE, "Shipping").unwrap(),
            preset()
        );
        assert!(preferences
            .preset_names(crate::box_presets::PRESET_NAMESPACE)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn an_unbuildable_or_malformed_preset_is_refused() {
        let mut preferences = Preferences::default();
        let mut wrong = preset();
        wrong.definition.thickness = 80.0;
        preferences
            .save_preset(PRESET_NAMESPACE, "Wrong", &wrong)
            .unwrap();
        assert!(load_preset(&preferences, PRESET_NAMESPACE, "Wrong").is_err());
        let mut dashes = preset();
        dashes.fold = FoldProcessing::Perforation {
            cut_mm: 0.0,
            skip_mm: 3.0,
        };
        preferences
            .save_preset(PRESET_NAMESPACE, "Dashes", &dashes)
            .unwrap();
        assert!(load_preset(&preferences, PRESET_NAMESPACE, "Dashes").is_err());
        assert!(load_preset(&preferences, PRESET_NAMESPACE, "Missing").is_err());
    }
}
