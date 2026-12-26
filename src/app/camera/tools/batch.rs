use super::*;
use crate::commands::photo::layout::{self, CopyTarget};
#[derive(Default)]
pub(super) struct Batch {
    sample: usize,
    targets: Vec<CopyTarget>,
    generation: u64,
}
impl Desk {
    pub(super) fn batch_fields(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        if self.ids.is_empty() {
            ui.label(t("cam.need_selection"));
            return false;
        }
        ui.label(t("cam.template"));
        if !self.trace.controls(ui, &self.image, self.grid) {
            return false;
        }
        let Some(map) = &self.trace.map else {
            return false;
        };
        let batch = &mut self.batch;
        if batch.generation != self.trace.epoch {
            batch.sample = 0;
            batch.targets.clear();
            batch.generation = self.trace.epoch
        }
        let old = batch.sample;
        ui.horizontal(|ui| {
            let label = ui.label(t("cam.reference_piece"));
            let combo = egui::ComboBox::from_id_salt("sample")
                .selected_text(format!("#{}", batch.sample + 1))
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for i in 0..map.pieces.len() {
                        chosen |= ui
                            .selectable_value(&mut batch.sample, i, format!("#{}", i + 1))
                            .clicked();
                    }
                    chosen
                });
            form_controls::finish_combo_choice(combo, label.id, &format!("#{}", batch.sample + 1));
        });
        let sample = batch.sample;
        let base = map.pieces[sample].pose;
        if old != sample || batch.targets.is_empty() {
            self.trace.chosen.fill(false);
            batch.targets = map
                .pieces
                .iter()
                .enumerate()
                .map(|(index, p)| {
                    let angle = if p.pose.ambiguous || base.ambiguous {
                        (p.pose.angle - base.angle + 90.).rem_euclid(180.) - 90.
                    } else {
                        (p.pose.angle - base.angle + 180.).rem_euclid(360.) - 180.
                    };
                    CopyTarget {
                        index,
                        angle,
                        shift: [0., 0.],
                    }
                })
                .collect()
        }
        dialog::measure(ui, &t("cam.reserve"), &mut self.gap, 0., 50., " mm");
        ui.label(t("cam.ambiguity"));
        self.trace.chosen[sample] = false;
        for (i, p) in map.pieces.iter().enumerate().filter(|(i, _)| *i != sample) {
            if !map.similar(sample, i) {
                self.trace.chosen[i] = false;
                ui.weak(format!("#{}   {}", i + 1, t("cam.different")));
                continue;
            }
            let choice = &mut batch.targets[i];
            let [x, y] = p.pose.center;
            let warn = if p.pose.ambiguous || base.ambiguous {
                " ?"
            } else {
                ""
            };
            ui.push_id(i, |ui| {
                ui.checkbox(
                    &mut self.trace.chosen[i],
                    format!(
                        "#{}    {x:.1}, {y:.1} mm    ·   {:.1}°{warn}",
                        i + 1,
                        choice.angle
                    ),
                );
                if self.trace.chosen[i] {
                    dialog::measure(
                        ui,
                        &t("cam.angle_copy"),
                        &mut choice.angle,
                        -180.,
                        180.,
                        "°",
                    );
                    for (n, label) in ["Δ X", "Δ Y"].into_iter().enumerate() {
                        dialog::measure(ui, label, &mut choice.shift[n], -100., 100., " mm");
                    }
                }
            });
        }
        self.trace.chosen.contains(&true)
    }
    pub(super) fn start_batch(&mut self) {
        let Some(map) = self.trace.map.clone() else {
            return;
        };
        let (doc, ids, sample, gap) = (
            self.doc.clone(),
            self.ids.clone(),
            self.batch.sample,
            self.gap,
        );
        let targets = self
            .batch
            .targets
            .iter()
            .filter(|t| self.trace.chosen[t.index])
            .copied()
            .collect::<Vec<_>>();
        self.error = self
            .planner
            .start(move |stop| layout::copies(&doc, &ids, &map, sample, &targets, gap, stop))
            .err()
            .map(dialog::reason);
    }
}
