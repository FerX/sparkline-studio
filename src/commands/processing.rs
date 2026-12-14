//! Native processing edits prepared privately; the application alone commits history.
pub(crate) mod portable;
use crate::document::{Document, Layer, LayerId, ProcessingProgram, StageId, StageRecipe};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    CopyFromLayer {
        source_layer_id: LayerId,
        source_layer_sha256: String,
    },
    ReplaceProgram {
        program_json: String,
    },
    UpdateStage {
        stage_id: StageId,
        name: Option<String>,
        enabled: Option<bool>,
        speed_mm_min: Option<f64>,
        power_percent: Option<f64>,
        passes: Option<u32>,
        sample_interval_mm: Option<f64>,
    },
    GlobalPasses {
        passes: u32,
    },
    InsertStage {
        index: usize,
        name: String,
        recipe_json: String,
    },
    DuplicateStage {
        stage_id: StageId,
    },
    RemoveStage {
        stage_id: StageId,
    },
    MoveStage {
        stage_id: StageId,
        index: usize,
    },
}

pub struct Prepared {
    pub proposal: super::Proposal,
    pub created_stage_id: Option<StageId>,
}

/// Same digest for lazy discovery and current-draft mutation admission.
pub fn layer_version(layer: &Layer) -> Result<String, String> {
    let encoded =
        serde_json::to_vec(layer).map_err(|_| "Could not fingerprint processing layer")?;
    Ok(format!("{:x}", Sha256::digest(encoded)))
}

// Follow the qualified native box boundary: serialized required shape, not values.
fn complete(expected: &Value, provided: &Value) -> bool {
    match (expected, provided) {
        (Value::Object(expected), Value::Object(provided)) => {
            expected.iter().all(|(key, value)| {
                provided
                    .get(key)
                    .is_some_and(|actual| complete(value, actual))
            })
        }
        (Value::Array(expected), Value::Array(provided)) => {
            expected.len() == provided.len()
                && expected
                    .iter()
                    .zip(provided)
                    .all(|(expected, provided)| complete(expected, provided))
        }
        _ => true,
    }
}

fn parse_complete<T: serde::de::DeserializeOwned + Serialize>(input: &str) -> Result<T, String> {
    let provided: Value =
        serde_json::from_str(input).map_err(|e| format!("Invalid native processing data: {e}"))?;
    let native: T = serde_json::from_value(provided.clone())
        .map_err(|e| format!("Invalid native processing data: {e}"))?;
    let canonical =
        serde_json::to_value(&native).map_err(|_| "Could not encode native processing data")?;
    if !complete(&canonical, &provided) {
        return Err("Processing data must contain every native field, including nested settings; read the complete program first".into());
    }
    Ok(native)
}

pub fn prepare(
    source: &Document,
    layer_id: LayerId,
    expected_version: &str,
    edit: &Edit,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Processing edit cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    let layer = source
        .layer(layer_id)
        .ok_or("Processing layer does not exist")?;
    if layer_version(layer)? != expected_version {
        return Err("Processing layer changed; read its complete current program again".into());
    }
    check()?;
    let mut draft = source.clone();
    let mut created_stage_id = None;
    match edit {
        Edit::CopyFromLayer {
            source_layer_id,
            source_layer_sha256,
        } => {
            let from = source
                .layer(*source_layer_id)
                .ok_or("Source processing layer does not exist")?;
            if from
                .palette_key
                .is_some_and(crate::palette::PaletteKey::is_tool)
            {
                return Err("Tool layers do not have portable processing programs".into());
            }
            if layer_version(from)? != source_layer_sha256.as_str() {
                return Err(
                    "Source processing layer changed; read its complete current program again"
                        .into(),
                );
            }
            draft = portable::paste_program(source, layer_id, &from.program, cancel)?;
        }
        Edit::ReplaceProgram { program_json } => {
            let program: ProcessingProgram = parse_complete(program_json)?;
            let ids: HashSet<_> = layer
                .program
                .stages()
                .iter()
                .map(|stage| stage.id)
                .collect();
            let next: HashSet<_> = program.stages().iter().map(|stage| stage.id).collect();
            if ids != next || program.stages().len() != ids.len() {
                return Err("Program replacement must retain every existing stage identity; use explicit stage lifecycle operations".into());
            }
            // A skipped optional field can deserialize to None and disappear from
            // the desired serialization. Require fields present in each current
            // stage too; explicit null remains a valid intentional removal.
            let provided: Value =
                serde_json::from_str(program_json).map_err(|error| error.to_string())?;
            for stage in layer.program.stages() {
                check()?;
                let supplied = provided["stages"]
                    .as_array()
                    .and_then(|stages| {
                        stages
                            .iter()
                            .find(|value| value["id"].as_u64() == Some(stage.id))
                    })
                    .ok_or("Processing stage data is missing")?;
                let current = serde_json::to_value(stage)
                    .map_err(|_| "Could not encode current processing stage")?;
                if !complete(&current, supplied) {
                    return Err("Program replacement omitted a current stage field; retain its value or explicitly clear the optional field".into());
                }
            }
            draft.replace_layer_program(layer_id, program)?;
        }
        Edit::UpdateStage {
            stage_id,
            name,
            enabled,
            speed_mm_min,
            power_percent,
            passes,
            sample_interval_mm,
        } => {
            if name.is_none()
                && enabled.is_none()
                && speed_mm_min.is_none()
                && power_percent.is_none()
                && passes.is_none()
                && sample_interval_mm.is_none()
            {
                return Err("Stage update requires at least one explicit field".into());
            }
            let mut stage = layer
                .program
                .stage(*stage_id)
                .cloned()
                .ok_or("Processing stage does not exist in this layer")?;
            if let Some(value) = name {
                stage.name = value.clone();
            }
            if let Some(value) = enabled {
                stage.enabled = *value;
            }
            if let Some(value) = speed_mm_min {
                stage.recipe.speed_mm_min = *value;
            }
            if let Some(value) = power_percent {
                stage.recipe.power_percent = *value;
            }
            if let Some(value) = passes {
                stage.recipe.passes = *value;
            }
            if let Some(value) = sample_interval_mm {
                stage.recipe.sample_interval_mm = *value;
            }
            draft.replace_processing_stage(layer_id, stage)?;
        }
        Edit::GlobalPasses { passes } => {
            draft.replace_layer_program(layer_id, layer.program.with_global_passes(*passes)?)?;
        }
        Edit::InsertStage {
            index,
            name,
            recipe_json,
        } => {
            let recipe: StageRecipe = parse_complete(recipe_json)?;
            created_stage_id = Some(draft.add_processing_stage(layer_id, *index, name, recipe)?);
        }
        Edit::DuplicateStage { stage_id } => {
            created_stage_id = Some(draft.duplicate_processing_stage(layer_id, *stage_id)?);
        }
        Edit::RemoveStage { stage_id } => draft.remove_processing_stage(layer_id, *stage_id)?,
        Edit::MoveStage { stage_id, index } => {
            draft.move_processing_stage(layer_id, *stage_id, *index)?
        }
    }
    check()?;
    draft.validate()?;
    check()?;
    Ok(Prepared {
        proposal: super::Proposal {
            document: draft,
            selection: vec![],
        },
        created_stage_id,
    })
}
