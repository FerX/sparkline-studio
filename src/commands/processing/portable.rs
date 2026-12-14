//! Complete native layer-program clipboard semantics shared by UI and automation.
use crate::document::{Document, LayerId, ProcessingProgram, ProcessingStage};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn same_program(left: &ProcessingProgram, right: &ProcessingProgram) -> bool {
    left.global_passes() == right.global_passes()
        && left.stages().len() == right.stages().len()
        && left
            .stages()
            .iter()
            .zip(right.stages())
            .all(|(left, right)| {
                left.name == right.name
                    && left.enabled == right.enabled
                    && left.recipe == right.recipe
            })
}

pub(crate) fn paste_program(
    document: &Document,
    target_id: LayerId,
    source: &ProcessingProgram,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Program copy cancelled".to_owned())
        } else {
            Ok(())
        }
    };
    check()?;
    let target = document
        .layer(target_id)
        .ok_or("Target processing layer does not exist")?;
    if target
        .palette_key
        .is_some_and(crate::palette::PaletteKey::is_tool)
    {
        return Err("Tool layers do not accept portable processing programs".into());
    }
    if same_program(&target.program, source) {
        return Ok(document.clone());
    }
    let (ids, next_stage_id) = document.allocate_stage_ids(source.stages().len())?;
    let mut stages = Vec::with_capacity(source.stages().len());
    for (stage, id) in source.stages().iter().zip(ids) {
        check()?;
        stages.push(ProcessingStage {
            id,
            name: stage.name.clone(),
            enabled: stage.enabled,
            recipe: stage.recipe.clone(),
        });
    }
    let program = ProcessingProgram::new(stages, source.global_passes())?;
    let mut draft = document.clone();
    draft.next_stage_id = next_stage_id;
    draft.replace_layer_program(target_id, program)?;
    check()?;
    draft.validate()?;
    check()?;
    Ok(draft)
}
