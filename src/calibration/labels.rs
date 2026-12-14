//! Persisted output language; no UI, machine or document mutation.
use super::AxisParameter;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::OnceLock};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputLanguage {
    #[default]
    English,
    Italian,
}

impl OutputLanguage {
    pub fn is_english(&self) -> bool {
        *self == Self::English
    }

    pub fn text(self, key: &str) -> String {
        static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
        static IT: OnceLock<HashMap<String, String>> = OnceLock::new();
        let (cache, bytes) = match self {
            Self::English => (&EN, include_str!("../../assets/i18n/en.json")),
            Self::Italian => (&IT, include_str!("../../assets/i18n/it.json")),
        };
        cache
            .get_or_init(|| serde_json::from_str(bytes).expect("validated output catalog"))
            .get(key)
            .expect("validated output label")
            .clone()
    }

    pub fn numbered(self, key: &str, number: impl std::fmt::Display) -> String {
        self.text(key).replace("{number}", &number.to_string())
    }

    pub fn axis(self, parameter: AxisParameter) -> String {
        let key = match parameter {
            AxisParameter::Speed => "lab.output.axis.speed",
            AxisParameter::Power => "lab.output.axis.power",
            AxisParameter::Passes => "lab.axis.passes",
            AxisParameter::Interval => "lab.output.axis.interval",
            AxisParameter::Angle => "lab.output.axis.angle",
            AxisParameter::Overscan => "lab.output.axis.overscan",
            AxisParameter::Clearance => "lab.output.axis.clearance",
            AxisParameter::FocusHeight => "lab.output.axis.height",
            AxisParameter::Algorithm => "lab.axis.algorithm",
            AxisParameter::Position => "lab.axis.position",
        };
        self.text(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn localized_output_is_persisted_while_legacy_default_is_unchanged() {
        let legacy = super::super::CalibrationConfig::default();
        let value = serde_json::to_value(&legacy).unwrap();
        assert!(value.get("output_language").is_none());
        let restored: super::super::CalibrationConfig = serde_json::from_value(value).unwrap();
        assert_eq!(restored, legacy);
        let mut italian = legacy.clone();
        italian.output_language = OutputLanguage::Italian;
        let encoded = serde_json::to_string(&italian).unwrap();
        assert!(encoded.contains("italian"));
        assert_eq!(
            serde_json::from_str::<super::super::CalibrationConfig>(&encoded).unwrap(),
            italian
        );
        assert_eq!(
            OutputLanguage::English.axis(AxisParameter::Speed),
            "Speed (mm/min)"
        );
        assert_eq!(
            OutputLanguage::Italian.axis(AxisParameter::Speed),
            "Velocità (mm/min)"
        );
        assert_eq!(
            OutputLanguage::Italian.numbered("lab.output.sample", "R1C3"),
            "Campione R1C3"
        );
    }

    #[test]
    fn changing_output_language_changes_only_annotation_paths_not_samples_or_recipes() {
        use super::super::*;
        let mut config = CalibrationConfig::default();
        let english = generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        config.output_language = OutputLanguage::Italian;
        let italian = generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(english.cells, italian.cells);
        assert_eq!(english.footprint_mm, italian.footprint_mm);
        assert_ne!(english.pages[0].header_paths, italian.pages[0].header_paths);
        assert_eq!(english.pages[0].grid_paths, italian.pages[0].grid_paths);
    }
}
