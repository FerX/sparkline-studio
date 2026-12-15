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
        let choices = [
            (
                PatternMode::Fill,
                "modifier.pattern_fill",
                ChoiceDrawing::PatternFill,
            ),
            (
                PatternMode::Keep,
                "modifier.pattern_keep",
                ChoiceDrawing::PatternKeep,
            ),
            (
                PatternMode::Single,
                "modifier.pattern_single",
                ChoiceDrawing::PatternSingle,
            ),
        ]
        .map(|(mode, key, icon)| (mode, tr(ui.ctx(), key), icon));
        if ui.available_width() >= 280. && ui.available_height() >= 240. {
            changed |= crate::app::choice_tiles::show(ui, &mut self.settings.mode, &choices);
        } else {
            let options = choices.map(|(mode, label, icon)| (mode, label, icon, true));
            let before = self.settings.mode;
            let combo = crate::app::choice_tiles::dropdown(
                ui,
                "pattern-mode",
                ui.available_width(),
                &mut self.settings.mode,
                &options,
                "",
            );
            let current = options
                .iter()
                .find(|opt| opt.0 == self.settings.mode)
                .unwrap();
            form_controls::finish_named_combo_choice(
                combo,
                &tr(ui.ctx(), "modifier.pattern_mode"),
                &current.1,
            );
            changed |= self.settings.mode != before;
        }
        let repeats = self.settings.mode != PatternMode::Single;
        for (key, value, enabled) in [
            (
                "modifier.pattern_spacing",
                &mut self.settings.spacing_mm,
                repeats,
            ),
            (
                "modifier.pattern_offset",
                &mut self.settings.offset_mm,
                true,
            ),
        ] {
            changed |= ui
                .add_enabled_ui(enabled, |ui| {
                    form_controls::numeric_row(
                        ui,
                        tr(ui.ctx(), key),
                        DragValue::new(value)
                            .speed(0.1)
                            .suffix(" mm")
                            .fixed_decimals(decimals),
                    )
                    .changed()
                })
                .inner;
        }
        let flip = tr(ui.ctx(), "modifier.pattern_flip");
        changed |= ui.checkbox(&mut self.settings.flip, flip).changed();
        let help = match self.settings.mode {
            PatternMode::Fill => "modifier.pattern_help",
            PatternMode::Keep => "modifier.pattern_keep_help",
            PatternMode::Single => "modifier.pattern_single_help",
        };
        form_controls::note(ui, tr(ui.ctx(), help));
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

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{
        CentralPanel, Context, Event, Id, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
    };

    #[test]
    fn pattern_tile_selects_single_and_keeps_the_spacing_for_the_next_mode() {
        let ctx = Context::default();
        let mut pair = PairDraft::for_paths(&[]);
        pair.settings.spacing_mm = 2.;
        let frame = |pair: &mut PairDraft, events| {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360., 670.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        pair.pattern_controls(ui, &[], 2);
                    });
                },
            );
        };
        frame(&mut pair, vec![]);
        for (key, mode) in [
            ("modifier.pattern_single", PatternMode::Single),
            ("modifier.pattern_keep", PatternMode::Keep),
            ("modifier.pattern_fill", PatternMode::Fill),
        ] {
            let label = tr(&ctx, key);
            let pos = ctx
                .data(|data| data.get_temp::<Rect>(Id::new(("choice-tile", label.as_str()))))
                .unwrap()
                .center();
            for pressed in [true, false] {
                frame(
                    &mut pair,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(pair.settings.mode, mode);
            assert_eq!(pair.settings.spacing_mm, 2.);
        }
    }
}
