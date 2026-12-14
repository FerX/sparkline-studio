//! Draft and controls of the two modifiers that combine a pair of objects.

use super::*;
use crate::app::localization::{text as tr, text_with};
use crate::app::{form_controls, numeric_stepper::DragValue};
use crate::pattern_path::pattern_along;
use crate::shape_blend::{blend, MAX_STEPS};

#[derive(Clone, Copy, Debug)]
pub(super) struct PairDraft {
    steps: u32,
    settings: PatternSettings,
    /// Index of the selected object used as the guide.
    guide: usize,
}

impl PairDraft {
    /// The guide is the open single contour when only one object is one, or else
    /// the longer outline.
    pub(super) fn for_paths(paths: &[BezPath]) -> Self {
        let open = |path: &BezPath| {
            let parts = crate::effects::operators::contours(path);
            parts.len() == 1 && !parts[0].closed
        };
        let guide = match paths {
            [first, second] if open(first) != open(second) => usize::from(open(second)),
            [first, second] => usize::from(second.perimeter(0.01) >= first.perimeter(0.01)),
            _ => 1,
        };
        Self {
            steps: 5,
            settings: PatternSettings {
                mode: PatternMode::Fill,
                spacing_mm: 0.0,
                offset_mm: 0.0,
                flip: false,
                tolerance_mm: 0.02,
            },
            guide,
        }
    }

    pub(super) fn blend(
        &self,
        paths: &[BezPath],
        output_sources: &mut Vec<usize>,
        cancel: &AtomicBool,
    ) -> Result<GeometryProposal, ModifierFailure> {
        let [first, second] = paths else {
            return Err("Interpolation requires two shapes".to_owned().into());
        };
        let result = blend(first, second, self.steps, cancel).map_err(ModifierFailure::Blend)?;
        // Each step takes layer and appearance from the nearer source.
        output_sources
            .extend((0..result.len()).map(|index| usize::from((index + 1) * 2 > result.len() + 1)));
        Ok(proposal(result, 0.0))
    }

    pub(super) fn pattern(
        &self,
        paths: &[BezPath],
        output_sources: &mut Vec<usize>,
        cancel: &AtomicBool,
    ) -> Result<GeometryProposal, ModifierFailure> {
        if paths.len() != 2 {
            return Err("A pattern requires a pattern and a path".to_owned().into());
        }
        let motif = 1 - self.guide;
        let result = pattern_along(&paths[motif], &paths[self.guide], &self.settings, cancel)
            .map_err(ModifierFailure::Pattern)?;
        output_sources.push(motif);
        Ok(proposal(vec![result], self.settings.tolerance_mm))
    }

    pub(super) fn blend_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let changed = form_controls::numeric_row(
            ui,
            tr(ui.ctx(), "modifier.blend_steps"),
            DragValue::new(&mut self.steps)
                .speed(0.1)
                .range(1..=MAX_STEPS),
        )
        .changed();
        form_controls::note(ui, tr(ui.ctx(), "modifier.blend_help"));
        changed
    }

    pub(super) fn pattern_controls(
        &mut self,
        ui: &mut egui::Ui,
        names: &[String],
        decimals: usize,
    ) -> bool {
        let mut changed = false;
        if let [first, second] = names {
            let (motif, guide) = if self.guide == 1 {
                (first, second)
            } else {
                (second, first)
            };
            ui.label(text_with(
                ui.ctx(),
                "modifier.pattern_roles",
                &[("pattern", motif.clone()), ("guide", guide.clone())],
            ));
        }
        if ui.button(tr(ui.ctx(), "modifier.pattern_swap")).clicked() {
            self.guide = 1 - self.guide;
            changed = true;
        }
        form_controls::section(ui, "modifier.pattern_mode");
        // One per line: the three names never fit one row of the side panel.
        ui.vertical(|ui| {
            for (mode, key) in [
                (PatternMode::Fill, "modifier.pattern_fill"),
                (PatternMode::Keep, "modifier.pattern_keep"),
                (PatternMode::Single, "modifier.pattern_single"),
            ] {
                let label = tr(ui.ctx(), key);
                changed |= ui
                    .radio_value(&mut self.settings.mode, mode, label)
                    .changed();
            }
        });
        for (key, value) in [
            ("modifier.pattern_spacing", &mut self.settings.spacing_mm),
            ("modifier.pattern_offset", &mut self.settings.offset_mm),
        ] {
            changed |= form_controls::numeric_row(
                ui,
                tr(ui.ctx(), key),
                DragValue::new(value)
                    .speed(0.1)
                    .suffix(" mm")
                    .fixed_decimals(decimals),
            )
            .changed();
        }
        let flip = tr(ui.ctx(), "modifier.pattern_flip");
        changed |= ui.checkbox(&mut self.settings.flip, flip).changed();
        form_controls::note(ui, tr(ui.ctx(), "modifier.pattern_help"));
        changed
    }
}

fn proposal(paths: Vec<BezPath>, max_error_mm: f64) -> GeometryProposal {
    let bounds = paths
        .iter()
        .map(Shape::bounding_box)
        .reduce(|a, b| a.union(b))
        .unwrap_or_default();
    GeometryProposal {
        paths,
        bounds,
        max_error_mm,
        diagnostics: Vec::new(),
    }
}
