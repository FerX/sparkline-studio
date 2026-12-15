//! Complete application-local program templates, independent of document identities.
use crate::{
    document::{LayerMode, ProcessingProgram, ProcessingStage, StageId, StageRecipe},
    palette::PaletteKey,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FamilyProgramDefaults {
    pub line: ProcessingProgram,
    pub fill: ProcessingProgram,
    pub image: ProcessingProgram,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct LayerProgramDefaults {
    pub version: u32,
    pub starter_mode: LayerMode,
    pub starters: FamilyProgramDefaults,
    pub colors: BTreeMap<PaletteKey, ProcessingProgram>,
}
impl Default for FamilyProgramDefaults {
    fn default() -> Self {
        let starter = |mode, name: &str| {
            let mut recipe = StageRecipe::line(1000.0, 20.0);
            recipe.mode = mode;
            ProcessingProgram::single(ProcessingStage {
                id: 1,
                name: name.into(),
                enabled: true,
                recipe,
            })
            .expect("valid built-in default")
        };
        Self {
            line: starter(LayerMode::Line, "Line"),
            fill: starter(LayerMode::Fill, "Fill"),
            image: starter(LayerMode::Image, "Image"),
        }
    }
}
impl Default for LayerProgramDefaults {
    fn default() -> Self {
        Self {
            version: 1,
            starter_mode: LayerMode::Line,
            starters: FamilyProgramDefaults::default(),
            colors: BTreeMap::new(),
        }
    }
}
impl LayerProgramDefaults {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.starter_mode == LayerMode::FillLine {
            return Err("Unsupported layer defaults version or starter mode".into());
        }
        for (mode, program) in [
            (LayerMode::Line, &self.starters.line),
            (LayerMode::Fill, &self.starters.fill),
            (LayerMode::Image, &self.starters.image),
        ] {
            program.validate()?;
            if program
                .stages()
                .iter()
                .any(|stage| stage.recipe.mode != mode)
            {
                return Err("Generic starter stages must match their family".into());
            }
            require_normalized(program)?;
        }
        for (key, program) in &self.colors {
            if key.is_tool() {
                return Err("Reference layers cannot have processing defaults".into());
            }
            program.validate()?;
            require_normalized(program)?;
        }
        Ok(())
    }
    pub fn generic(&self, mode: LayerMode) -> Result<&ProcessingProgram, String> {
        match mode {
            LayerMode::Line => Ok(&self.starters.line),
            LayerMode::Fill => Ok(&self.starters.fill),
            LayerMode::Image => Ok(&self.starters.image),
            LayerMode::FillLine => Err("Select a canonical starter mode".into()),
        }
    }
    pub fn template(
        &self,
        key: PaletteKey,
        family: Option<LayerMode>,
    ) -> Result<&ProcessingProgram, String> {
        if key.is_tool() {
            return Err("Reference layers do not use processing defaults".into());
        }
        self.validate()?;
        match self.colors.get(&key) {
            Some(program) => Ok(program),
            None => self.generic(family.unwrap_or(self.starter_mode)),
        }
    }
    pub fn capture(&mut self, key: PaletteKey, program: &ProcessingProgram) -> Result<(), String> {
        if key.is_tool() {
            return Err("Reference layers cannot have processing defaults".into());
        }
        let normalized = normalize(program)?;
        self.colors.insert(key, normalized);
        Ok(())
    }
    pub fn capture_all(&mut self, program: &ProcessingProgram) -> Result<(), String> {
        let normalized = normalize(program)?;
        for key in PaletteKey::PROCESSING {
            self.colors.insert(key, normalized.clone());
        }
        Ok(())
    }
    pub fn instantiate(
        &self,
        key: PaletteKey,
        family: Option<LayerMode>,
        next_id: StageId,
    ) -> Result<(ProcessingProgram, StageId), String> {
        instantiate(self.template(key, family)?, next_id)
    }
}
fn require_normalized(program: &ProcessingProgram) -> Result<(), String> {
    if program
        .stages()
        .iter()
        .enumerate()
        .any(|(index, stage)| stage.id != index as u64 + 1)
    {
        return Err("Default stage identities must be template-local and normalized".into());
    }
    Ok(())
}
pub fn normalize(program: &ProcessingProgram) -> Result<ProcessingProgram, String> {
    instantiate(program, 1).map(|(program, _)| program)
}
pub fn instantiate(
    program: &ProcessingProgram,
    next_id: StageId,
) -> Result<(ProcessingProgram, StageId), String> {
    program.validate()?;
    if next_id == 0 {
        return Err("Stage identifiers must be non-zero".into());
    }
    let after = next_id
        .checked_add(program.stages().len() as u64)
        .ok_or("Stage identifier overflow")?;
    let stages = program
        .stages()
        .iter()
        .enumerate()
        .map(|(index, stage)| {
            let mut stage = stage.clone();
            stage.id = next_id + index as u64;
            stage
        })
        .collect();
    Ok((
        ProcessingProgram::new(stages, program.global_passes())?,
        after,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_order_defaults_to_automatic_and_preserves_manual_choices() {
        use crate::fill::FillOrder;
        let mut recipe = FamilyProgramDefaults::default().fill.stages()[0]
            .recipe
            .clone();
        let mut stored = serde_json::to_value(&recipe).unwrap();
        assert_eq!(recipe.fill.order, FillOrder::Automatic);
        assert!(stored["fill"].get("order").is_none());
        assert_eq!(
            serde_json::from_value::<StageRecipe>(stored.clone()).unwrap(),
            recipe
        );
        stored.as_object_mut().unwrap().remove("fill");
        assert_eq!(
            serde_json::from_value::<StageRecipe>(stored).unwrap(),
            recipe
        );

        for order in [FillOrder::Together, FillOrder::Individual] {
            recipe.fill.order = order;
            recipe.set_mode(LayerMode::Line).unwrap();
            recipe.set_mode(LayerMode::Fill).unwrap();
            let stored = serde_json::to_value(&recipe).unwrap();
            assert_eq!(
                serde_json::from_value::<StageRecipe>(stored)
                    .unwrap()
                    .fill
                    .order,
                order
            );
        }
    }

    #[test]
    fn complete_program_roundtrip_preserves_settings_and_allocates_fresh_ids() {
        let mut stage = FamilyProgramDefaults::default().line.stages()[0].clone();
        stage.id = 73;
        stage.recipe.passes = 4;
        stage.name = "Fine engraving".into();
        let mut second = stage.clone();
        second.id = 90;
        second.name = "Disabled finishing".into();
        second.enabled = false;
        second.recipe.power_percent = 13.5;
        let original = ProcessingProgram::new(vec![stage, second], 3).unwrap();
        let mut defaults = LayerProgramDefaults::default();
        defaults.capture(PaletteKey::Red, &original).unwrap();
        let decoded: LayerProgramDefaults =
            serde_json::from_slice(&serde_json::to_vec(&defaults).unwrap()).unwrap();
        decoded.validate().unwrap();
        let (actual, after) = decoded.instantiate(PaletteKey::Red, None, 1000).unwrap();
        assert_eq!(after, 1002);
        assert_eq!(actual.global_passes(), 3);
        for (index, (new, old)) in actual.stages().iter().zip(original.stages()).enumerate() {
            assert_eq!(new.id, 1000 + index as u64);
            assert_eq!(new.name, old.name);
            assert_eq!(new.enabled, old.enabled);
            assert_eq!(new.recipe, old.recipe);
        }
        assert!(decoded
            .instantiate(PaletteKey::Red, None, u64::MAX)
            .is_err());
    }
    #[test]
    fn all_colors_are_independent_templates_and_tool_defaults_are_rejected() {
        let mut defaults = LayerProgramDefaults::default();
        let program = defaults.starters.fill.clone();
        defaults.capture_all(&program).unwrap();
        assert_eq!(defaults.colors.len(), 30);
        defaults.validate().unwrap();
        assert!(defaults.capture(PaletteKey::Tool1, &program).is_err());
        defaults.colors.insert(PaletteKey::Tool2, program);
        assert!(defaults.validate().is_err());
    }
    #[test]
    fn generic_fallback_is_explicit_and_invalid_records_are_not_repaired() {
        let defaults = LayerProgramDefaults::default();
        assert_eq!(
            defaults
                .template(PaletteKey::Blue, Some(LayerMode::Image))
                .unwrap()
                .primary()
                .mode,
            LayerMode::Image
        );
        let mut invalid = defaults.clone();
        invalid.version = 9;
        assert!(invalid.validate().is_err());
        assert_eq!(invalid.version, 9);
    }
}
