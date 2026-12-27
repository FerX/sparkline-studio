use super::*;
use crate::{app::ui::processing_mode_label, document::ProcessingStage};

fn family_stages(program: &ProcessingProgram, family: ProcessingFamily) -> Vec<&ProcessingStage> {
    program
        .stages()
        .iter()
        .filter(|s| family.contains(s.recipe.mode))
        .collect()
}

fn values(ctx: &egui::Context, s: &ProcessingStage) -> [String; 4] {
    let r = &s.recipe;
    let mode = processing_mode_label(ctx, r.mode);
    [
        if s.enabled {
            mode
        } else {
            format!("{mode} ({})", text(ctx, "materials.off"))
        },
        format!("{} mm/min", r.speed_mm_min),
        format!("{}%", r.power_percent),
        format!("{}×", r.passes),
    ]
}

fn other_changes(a: &ProcessingStage, b: &ProcessingStage) -> bool {
    let (a, b) = (&a.recipe, &b.recipe);
    a.fill != b.fill
        || a.cut != b.cut
        || a.sample_interval_mm != b.sample_interval_mm
        || a.image_tone != b.image_tone
}

impl MaterialsPanel {
    pub(super) fn compare(&self, ui: &mut egui::Ui, input: MaterialsPanelInput<'_>) {
        let Some(recipe) = self.selected_recipe(input.libraries) else {
            return;
        };
        let Some(target) = input.destinations.get(self.destination_index) else {
            return;
        };
        let current = family_stages(target.program, target.family);
        let incoming = family_stages(&recipe.program, target.family);
        if incoming.is_empty() {
            return;
        }
        let ctx = ui.ctx().clone();
        let count = current.len().max(incoming.len());
        let before = target.program.global_passes();
        let after = recipe.program.global_passes();
        if before != 1 || after != 1 {
            ui.label(text_with(
                &ctx,
                "materials.repeat",
                &[("old", before.to_string()), ("new", after.to_string())],
            ));
        }
        let other_family = recipe.program.stages().len() > incoming.len();
        if other_family {
            ui.small(text(&ctx, "materials.partial"));
        }
        for i in 0..count {
            let from = current.get(i).copied();
            let to = incoming.get(i).copied();
            if count > 1 {
                let name = to.or(from).expect("one stage").name.as_str();
                let caption = format!("{}. {name}", i + 1);
                ui.add(egui::Label::new(&caption).truncate())
                    .on_hover_text(caption);
            }
            let old = from.map(|s| values(&ctx, s));
            let new = to.map(|s| values(&ctx, s));
            for (key, row, highlight) in [
                ("materials.current", &old, false),
                ("materials.new", &new, true),
            ] {
                let available = ui.available_width();
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = 17.;
                    ui.spacing_mut().item_spacing.x = 5.;
                    ui.horizontal_wrapped(|ui| {
                        ui.add_sized([51., 17.], egui::Label::new(text(&ctx, key)));
                        if let Some(fields) = row {
                            for (k, v) in fields.iter().enumerate() {
                                let changed = highlight && old.as_ref().is_none_or(|o| o[k] != *v);
                                let label = if changed {
                                    crate::app::typography::emphasis(ui, v)
                                        .color(ui.visuals().hyperlink_color)
                                } else {
                                    egui::RichText::new(v)
                                };
                                let width =
                                    [available - 51. - 99. - 54. - 32. - 20., 99., 54., 32.][k];
                                if width >= 36.
                                    && ui
                                        .painter()
                                        .layout_no_wrap(
                                            v.clone(),
                                            egui::TextStyle::Body.resolve(ui.style()),
                                            ui.visuals().text_color(),
                                        )
                                        .size()
                                        .x
                                        + 5.
                                        <= width
                                {
                                    ui.add_sized([width, 17.], egui::Label::new(label));
                                } else {
                                    ui.label(label);
                                }
                            }
                        } else {
                            ui.label(text(
                                &ctx,
                                if highlight {
                                    "materials.removed"
                                } else {
                                    "materials.added"
                                },
                            ));
                        }
                    });
                });
            }
            if from.zip(to).is_some_and(|(a, b)| other_changes(a, b)) {
                ui.small(text(&ctx, "materials.other_changes"));
            }
            if let Some(s) = to.filter(|s| s.recipe.mode == crate::document::LayerMode::Image) {
                let key = s
                    .recipe
                    .image_tone
                    .map_or("layer_editor.image_tone_inherit", |t| {
                        crate::app::image_tone_controls::dither_key(t.dither)
                    });
                ui.small(text(&ctx, key));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::LayerMode;
    #[test]
    fn materials872_compare_only_the_target_family_in_original_order() {
        let p =
            super::super::tests::program(&[LayerMode::Line, LayerMode::Image, LayerMode::Fill], 2);
        let rows = family_stages(&p, ProcessingFamily::Vector);
        assert_eq!(rows, vec![&p.stages()[0], &p.stages()[2]]);
        let mut changed = rows[0].clone();
        changed.recipe.fill.spacing_mm += 0.1;
        assert!(other_changes(rows[0], &changed));
    }
}
