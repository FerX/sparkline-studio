use super::LayerMode;
use crate::{cut_settings::CutField, fill::FillField};
use serde::{Deserialize, Serialize};

pub type StageId = u64;
pub const MAX_PROCESSING_STAGES: usize = 11;
pub const MAX_GLOBAL_PASSES: u32 = 1_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProcessingField {
    Program,
    GlobalPasses,
    StageIdentity,
    StageName,
    DuplicateStageName,
    StageEnabled,
    Mode,
    Speed,
    Power,
    Passes,
    ImageInterval,
    ImageTone,
    Fill(FillField),
    Cut(CutField),
}

#[derive(Debug)]
pub(crate) struct ProcessingValidationError {
    pub field: ProcessingField,
    pub stage: Option<usize>,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StageRecipe {
    pub mode: LayerMode,
    /// None inherits source tone; Some(default) explicitly selects grayscale defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_tone: Option<crate::image_tools::ToneSettings>,
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub passes: u32,
    pub sample_interval_mm: f64,
    #[serde(default)]
    pub fill: crate::fill::FillSettings,
    #[serde(default)]
    pub cut: crate::cut_settings::CutSettings,
}

impl StageRecipe {
    pub(crate) const MAX_SPEED_MM_MIN: f64 = 1_000_000.;
    pub(crate) const PASS_RANGE: std::ops::RangeInclusive<u32> = 1..=1_000;
    pub(crate) const IMAGE_INTERVAL_RANGE_MM: std::ops::RangeInclusive<f64> = 0.001..=100.;

    pub fn line(speed_mm_min: f64, power_percent: f64) -> Self {
        Self {
            mode: LayerMode::Line,
            image_tone: None,
            speed_mm_min,
            power_percent,
            passes: 1,
            sample_interval_mm: super::DEFAULT_SAMPLE_INTERVAL_MM,
            fill: crate::fill::FillSettings::default(),
            cut: crate::cut_settings::CutSettings::default(),
        }
    }

    /// Atomically retain applicable settings while changing processing family.
    pub fn set_mode(&mut self, mode: LayerMode) -> Result<(), String> {
        let mut next = self.clone();
        next.mode = mode;
        if mode != LayerMode::Image {
            next.image_tone = None;
        }
        if mode != LayerMode::Line {
            next.cut = crate::cut_settings::CutSettings::default();
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_fields().map_err(|(_, detail)| detail)
    }

    fn validate_fields(&self) -> Result<(), (ProcessingField, String)> {
        use ProcessingField as Field;

        if self.mode == LayerMode::FillLine {
            return Err((
                Field::Mode,
                "Fill + Line must be represented by two processing stages".into(),
            ));
        }
        if !self.speed_mm_min.is_finite()
            || self.speed_mm_min <= 0.0
            || self.speed_mm_min > Self::MAX_SPEED_MM_MIN
        {
            return Err((
                Field::Speed,
                "Stage speed must be between 0 and 1,000,000 mm/min".into(),
            ));
        }
        if !self.power_percent.is_finite() || !(0.0..=100.0).contains(&self.power_percent) {
            return Err((
                Field::Power,
                "Stage power must be between 0 and 100 percent".into(),
            ));
        }
        if !Self::PASS_RANGE.contains(&self.passes) {
            return Err((
                Field::Passes,
                "Stage passes must be between 1 and 1,000".into(),
            ));
        }
        if !self.sample_interval_mm.is_finite()
            || !Self::IMAGE_INTERVAL_RANGE_MM.contains(&self.sample_interval_mm)
        {
            return Err((
                Field::ImageInterval,
                "Image sample interval must be between 0.001 and 100 mm".into(),
            ));
        }
        if let Some(tone) = self.image_tone {
            if self.mode != LayerMode::Image {
                return Err((
                    Field::Mode,
                    "Image tone override requires an Image stage".into(),
                ));
            }
            crate::image_tools::validate_tone(tone)
                .map_err(|e| (Field::ImageTone, format!("{e:?}")))?;
        }
        self.fill
            .validate_fields()
            .map_err(|(field, detail)| (Field::Fill(field), detail.into()))?;
        self.cut
            .validate_fields()
            .map_err(|(field, detail)| (Field::Cut(field), detail))?;
        if !self.cut.is_default() && self.mode != LayerMode::Line {
            return Err((Field::Mode, "Cut augmentation requires a Line stage".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProcessingStage {
    pub id: StageId,
    pub name: String,
    pub enabled: bool,
    pub recipe: StageRecipe,
}

impl ProcessingStage {
    pub fn validate(&self) -> Result<(), String> {
        self.validate_fields().map_err(|(_, detail)| detail)
    }

    fn validate_fields(&self) -> Result<(), (ProcessingField, String)> {
        if self.id == 0 {
            return Err((
                ProcessingField::StageIdentity,
                "Stage identifiers must be non-zero".into(),
            ));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 128 {
            return Err((
                ProcessingField::StageName,
                "Stage names must contain 1 to 128 characters".into(),
            ));
        }
        self.recipe.validate_fields()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProcessingProgram {
    stages: Vec<ProcessingStage>,
    global_passes: u32,
}

impl ProcessingProgram {
    pub fn new(stages: Vec<ProcessingStage>, global_passes: u32) -> Result<Self, String> {
        Self::new_with_details(stages, global_passes).map_err(|error| error.detail)
    }

    pub(crate) fn new_with_details(
        stages: Vec<ProcessingStage>,
        global_passes: u32,
    ) -> Result<Self, ProcessingValidationError> {
        let program = Self {
            stages,
            global_passes,
        };
        program.validate_details()?;
        Ok(program)
    }

    pub fn single(stage: ProcessingStage) -> Result<Self, String> {
        Self::new(vec![stage], 1)
    }

    pub fn stages(&self) -> &[ProcessingStage] {
        &self.stages
    }

    pub fn global_passes(&self) -> u32 {
        self.global_passes
    }

    pub fn primary(&self) -> &StageRecipe {
        &self.stages[0].recipe
    }

    pub fn stage(&self, id: StageId) -> Option<&ProcessingStage> {
        self.stages.iter().find(|stage| stage.id == id)
    }

    pub fn replace_stage(&self, id: StageId, replacement: ProcessingStage) -> Result<Self, String> {
        if replacement.id != id {
            return Err("A stage replacement must preserve its identity".into());
        }
        let mut next = self.clone();
        let stage = next
            .stages
            .iter_mut()
            .find(|stage| stage.id == id)
            .ok_or("Stage does not exist")?;
        *stage = replacement;
        next.validate()?;
        Ok(next)
    }

    pub fn with_global_passes(&self, global_passes: u32) -> Result<Self, String> {
        let mut next = self.clone();
        next.global_passes = global_passes;
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn insert_stage(
        &self,
        index: usize,
        stage: ProcessingStage,
    ) -> Result<Self, String> {
        if index > self.stages.len() {
            return Err("Stage insertion position is out of range".into());
        }
        let mut next = self.clone();
        next.stages.insert(index, stage);
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn remove_stage(&self, id: StageId) -> Result<Self, String> {
        let mut next = self.clone();
        let index = next
            .stages
            .iter()
            .position(|stage| stage.id == id)
            .ok_or("Stage does not exist")?;
        next.stages.remove(index);
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn move_stage(&self, id: StageId, index: usize) -> Result<Self, String> {
        if index >= self.stages.len() {
            return Err("Stage destination is out of range".into());
        }
        let mut next = self.clone();
        let source = next
            .stages
            .iter()
            .position(|stage| stage.id == id)
            .ok_or("Stage does not exist")?;
        let stage = next.stages.remove(source);
        next.stages.insert(index, stage);
        next.validate()?;
        Ok(next)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_details().map_err(|error| error.detail)
    }

    fn validate_details(&self) -> Result<(), ProcessingValidationError> {
        use ProcessingField as Field;

        let outcome = |field, stage, detail: &str| ProcessingValidationError {
            field,
            stage,
            detail: detail.into(),
        };
        if self.stages.is_empty() || self.stages.len() > MAX_PROCESSING_STAGES {
            return Err(outcome(
                Field::Program,
                None,
                "A processing program requires 1 to 11 stages",
            ));
        }
        if !(1..=MAX_GLOBAL_PASSES).contains(&self.global_passes) {
            return Err(outcome(
                Field::GlobalPasses,
                None,
                "Global passes must be between 1 and 1,000",
            ));
        }
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        let mut enabled = false;
        for (index, stage) in self.stages.iter().enumerate() {
            stage
                .validate_fields()
                .map_err(|(field, detail)| ProcessingValidationError {
                    field,
                    stage: Some(index),
                    detail,
                })?;
            if !ids.insert(stage.id) {
                return Err(outcome(
                    Field::StageIdentity,
                    Some(index),
                    "Stage identifiers must be unique",
                ));
            }
            if !names.insert(stage.name.trim()) {
                return Err(outcome(
                    Field::DuplicateStageName,
                    Some(index),
                    "Stage names must be unique within a layer",
                ));
            }
            enabled |= stage.enabled;
        }
        if !enabled {
            return Err(outcome(
                Field::StageEnabled,
                None,
                "A processing program requires at least one enabled stage",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(id: StageId, name: &str) -> ProcessingStage {
        ProcessingStage {
            id,
            name: name.into(),
            enabled: true,
            recipe: StageRecipe::line(1_000.0, 20.0),
        }
    }

    #[test]
    fn mode_transition_is_atomic_and_clears_only_inapplicable_augmentation() {
        let mut recipe = StageRecipe::line(1234.56789, 42.123456789);
        recipe.cut.kerf_offset_mm = 0.123456789;
        recipe.set_mode(LayerMode::Image).unwrap();
        assert!(recipe.cut.is_default());
        recipe.image_tone = Some(crate::image_tools::ToneSettings {
            brightness: 0.123456789,
            ..Default::default()
        });
        let before = recipe.clone();
        assert!(recipe.set_mode(LayerMode::FillLine).is_err());
        assert_eq!(recipe, before);
        recipe.set_mode(LayerMode::Fill).unwrap();
        assert_eq!(recipe.image_tone, None);
        assert_eq!(recipe.speed_mm_min, before.speed_mm_min);
        assert_eq!(recipe.power_percent, before.power_percent);
    }

    #[test]
    fn image_tone_defaults_are_compatible_and_invalid_overrides_rejected() {
        let original = StageRecipe::line(1234.56789, 23.456789);
        let bytes = serde_json::to_vec(&original).unwrap();
        assert!(!String::from_utf8(bytes.clone())
            .unwrap()
            .contains("image_tone"));
        let mut recipe: StageRecipe = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(recipe, original);
        recipe.image_tone = Some(crate::image_tools::ToneSettings::default());
        assert!(recipe.validate().is_err());
        recipe.mode = LayerMode::Image;
        recipe.validate().unwrap();
        let roundtrip: StageRecipe =
            serde_json::from_slice(&serde_json::to_vec(&recipe).unwrap()).unwrap();
        assert_eq!(roundtrip, recipe);
        recipe.image_tone.as_mut().unwrap().gamma = f64::NAN;
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn program_rejects_duplicate_ids_and_all_disabled_atomically() {
        assert!(ProcessingProgram::new(vec![stage(1, "A"), stage(1, "B")], 1).is_err());
        let mut disabled = stage(1, "A");
        disabled.enabled = false;
        assert!(ProcessingProgram::single(disabled).is_err());
    }

    #[test]
    fn stage_replacement_preserves_original_on_error() {
        let program = ProcessingProgram::single(stage(1, "A")).unwrap();
        let mut invalid = stage(1, "A");
        invalid.recipe.speed_mm_min = 0.0;
        assert!(program.replace_stage(1, invalid).is_err());
        assert_eq!(program.primary().speed_mm_min, 1_000.0);
    }
}
