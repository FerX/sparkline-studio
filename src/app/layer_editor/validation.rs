//! Map the first validation error to an editable control in the current draft.

use super::{tr, LayerDraft};
use crate::app::localization;
use crate::cut_settings::{BridgeMode, CutField};
use crate::document::{
    LayerMode, ProcessingField, ProcessingValidationError, StageId, StageRecipe,
};
use crate::fill::{FillField, FillMethod};
use eframe::egui::{self, Response};
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
pub(super) struct RepairTarget {
    pub key: Option<&'static str>,
}

impl RepairTarget {
    fn control(key: &'static str) -> Self {
        Self { key: Some(key) }
    }
}

pub(super) struct ValidationIssue {
    pub layer: usize,
    pub stage: Option<usize>,
    pub target: RepairTarget,
    pub detail: String,
    field: ProcessingField,
}

impl ValidationIssue {
    pub(super) fn new(layer: usize, draft: &LayerDraft, error: ProcessingValidationError) -> Self {
        let stage = if error.field == ProcessingField::StageEnabled {
            Some(draft.selected_stage)
        } else {
            error.stage
        };
        let target = if draft.layer.palette_key.is_some_and(|key| key.is_tool()) {
            RepairTarget::default()
        } else {
            repair_target(
                error.field,
                stage
                    .and_then(|index| draft.stages.get(index))
                    .map(|stage| &stage.recipe),
            )
        };
        Self {
            layer,
            stage,
            target,
            detail: format!("{}: {}", draft.layer.name, error.detail),
            field: error.field,
        }
    }

    pub(super) fn message(&self, ctx: &egui::Context) -> String {
        let Some(key) = self.target.key else {
            return tr(ctx, "layer_editor.invalid");
        };
        let hint = match self.field {
            ProcessingField::StageName => "layer_editor.error_stage_name",
            ProcessingField::DuplicateStageName => "layer_editor.error_duplicate_stage_name",
            ProcessingField::StageEnabled => "layer_editor.error_stage_enabled",
            ProcessingField::Cut(CutField::PerforationConflict) => {
                "layer_editor.error_perforation_conflict"
            }
            _ => {
                return localization::text_with(
                    ctx,
                    "layer_editor.check_field",
                    &[("field", tr(ctx, key))],
                )
            }
        };
        tr(ctx, hint)
    }

    pub(super) fn focus_request(
        &self,
        ctx: &egui::Context,
        draft: &LayerDraft,
    ) -> Option<FocusRequest> {
        Some(FocusRequest {
            layer: self.layer,
            stage: self.stage.map(|index| draft.stages[index].id),
            key: self.target.key?,
            // The first pass of a newly opened grid only measures its widgets.
            expires: ctx.cumulative_pass_nr().saturating_add(4),
            delivered: Cell::new(false),
        })
    }
}

pub(super) struct FocusRequest {
    layer: usize,
    pub stage: Option<StageId>,
    key: &'static str,
    expires: u64,
    delivered: Cell<bool>,
}

impl FocusRequest {
    pub(super) fn matches(
        &self,
        ctx: &egui::Context,
        editor: &super::LayerEditor,
        issue: Option<&ValidationIssue>,
    ) -> bool {
        let draft = &editor.drafts[editor.selected];
        self.is_pending()
            && self.layer == editor.selected
            && ctx.cumulative_pass_nr() <= self.expires
            && self
                .stage
                .is_none_or(|id| draft.stages[draft.selected_stage].id == id)
            && issue.is_some_and(|issue| {
                issue.layer == self.layer
                    && issue.target.key == Some(self.key)
                    && issue.stage.map(|index| draft.stages[index].id) == self.stage
            })
    }

    pub(super) fn is_pending(&self) -> bool {
        !self.delivered.get()
    }
}

fn repair_target(field: ProcessingField, recipe: Option<&StageRecipe>) -> RepairTarget {
    use ProcessingField as Field;
    match field {
        Field::Program | Field::StageIdentity => RepairTarget::default(),
        Field::GlobalPasses => RepairTarget::control("layer_editor.global_passes"),
        Field::StageName | Field::DuplicateStageName => {
            RepairTarget::control("layer_editor.stage_name")
        }
        Field::StageEnabled => RepairTarget::control("layer_editor.stage_output"),
        Field::Mode => RepairTarget::control("layer_editor.mode"),
        Field::Speed => RepairTarget::control("layer_editor.speed"),
        Field::Power => RepairTarget::control("layer_editor.power"),
        Field::Passes => RepairTarget::control("layer_editor.passes"),
        Field::ImageInterval if recipe.is_some_and(|recipe| recipe.mode == LayerMode::Image) => {
            RepairTarget::control("layer_editor.interval")
        }
        Field::ImageInterval => RepairTarget::default(),
        Field::ImageTone => RepairTarget::control("layer_editor.image_tone_override"),
        Field::Fill(field) => {
            recipe.map_or_else(RepairTarget::default, |recipe| fill_target(recipe, field))
        }
        Field::Cut(field) => {
            recipe.map_or_else(RepairTarget::default, |recipe| cut_target(recipe, field))
        }
    }
}

fn fill_target(recipe: &StageRecipe, field: FillField) -> RepairTarget {
    if recipe.mode == LayerMode::Image && field == FillField::Overscan {
        return RepairTarget::control("layer_editor.overscan");
    }
    if !matches!(recipe.mode, LayerMode::Fill | LayerMode::FillLine) {
        return RepairTarget::default();
    }
    match field {
        FillField::TileSize => RepairTarget::control("motif.size"),
        FillField::TileGap => RepairTarget::control("motif.gap"),
        FillField::TileSource => RepairTarget::control("layer_editor.pattern"),
        FillField::Spacing => RepairTarget::control("layer_editor.spacing"),
        FillField::Angle if recipe.fill.method != FillMethod::Offset => {
            RepairTarget::control("layer_editor.angle")
        }
        FillField::Overscan if recipe.fill.method == FillMethod::Scan => {
            RepairTarget::control("layer_editor.overscan")
        }
        _ => RepairTarget::control("layer_editor.pattern"),
    }
}

fn cut_target(recipe: &StageRecipe, field: CutField) -> RepairTarget {
    if recipe.mode != LayerMode::Line {
        return RepairTarget::default();
    }
    match field {
        CutField::Kerf => RepairTarget::control("layer_editor.kerf"),
        CutField::Overcut => RepairTarget::control("layer_editor.overcut"),
        CutField::LeadIn => RepairTarget::control("layer_editor.lead_in"),
        CutField::LeadOut => RepairTarget::control("layer_editor.lead_out"),
        CutField::BridgeCount => RepairTarget::control("layer_editor.count"),
        CutField::BridgeWidth | CutField::BridgePower
            if recipe.cut.bridges.mode == BridgeMode::Disabled =>
        {
            RepairTarget::control("layer_editor.bridges")
        }
        CutField::BridgeWidth => RepairTarget::control("layer_editor.width"),
        CutField::BridgePower => RepairTarget::control("layer_editor.bridge_power"),
        CutField::PerforationCut if recipe.cut.perforation.enabled => {
            RepairTarget::control("layer_editor.cut")
        }
        CutField::PerforationSkip if recipe.cut.perforation.enabled => {
            RepairTarget::control("layer_editor.skip")
        }
        CutField::PerforationCut | CutField::PerforationSkip | CutField::PerforationConflict => {
            RepairTarget::control("layer_editor.perforation")
        }
    }
}

pub(super) fn reveal_field(target: Option<&FocusRequest>, key: &str, field: &Response) {
    if let Some(target) =
        target.filter(|target| target.key == key && target.is_pending() && field.enabled())
    {
        target.delivered.set(true);
        field.scroll_to_me(None);
        field.request_focus();
        #[cfg(test)]
        field.ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("layer-error-focused-field"), field.id)
        });
    }
}
