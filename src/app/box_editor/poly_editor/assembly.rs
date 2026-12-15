//! Read the assembly sequence from the simulation and link it to the actual print layout.
use super::{form_controls, host, icons, tr, Model, PolyEditor};
use eframe::egui;
use sparkline_box_design::polyhedron::Panels;

pub(super) struct Connection {
    pub edge: usize,
    pub mate: usize,
    pub connector: Option<usize>,
    pub closing: bool,
}

pub(super) fn connections(m: &Model, panels: &Panels, step: usize) -> Vec<Connection> {
    let face = panels.order[step];
    m.mesh.by_face[face]
        .iter()
        .filter(|e| panels.joints.contains(e))
        .map(|&edge| {
            let neighbor = m.mesh.edges[edge].other(face).face;
            let mate = panels
                .parts
                .iter()
                .position(|p| p.face == Some(neighbor))
                .expect("A simulated joint has two panels");
            Connection {
                edge,
                mate,
                connector: panels.parts.iter().position(|p| p.brace == Some(edge)),
                closing: panels.parts[mate].step < step,
            }
        })
        .collect()
}

// The slider also stops between two assembled faces. At an exact boundary
// keep the face that just arrived, including for non-binary fractions.
pub(super) fn current_step(progress: f64, count: usize) -> usize {
    ((progress * count as f64 - 1e-10).ceil() as usize)
        .saturating_sub(1)
        .min(count - 1)
}

impl PolyEditor {
    pub(super) fn assembly_controls(
        &mut self,
        ui: &mut egui::Ui,
        m: &Model,
        panels: &Panels,
        layout: &host::Layout,
    ) {
        let ctx = ui.ctx().clone();
        let t = |key| tr(&ctx, key);
        let count = panels.order.len();
        let mut step = current_step(self.progress, count);
        let previous = step;
        let part_label = |part: usize| {
            format!(
                "{} · {} {}",
                host::piece_name(m, part),
                t("poly.page"),
                layout.placed[part].page + 1
            )
        };
        // Panels are stored in insertion order, followed by any connectors.
        let caption = |i| {
            format!(
                "{} {} / {} · {}",
                t("poly.step"),
                i + 1,
                count,
                part_label(i)
            )
        };
        ui.horizontal_wrapped(|ui| {
            if icons::compact_button(ui, "previous-motion", &t("poly.previous"), step > 0).clicked()
            {
                step -= 1;
            }
            let combo = egui::ComboBox::from_id_salt("assembly-step")
                .selected_text(caption(step))
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for i in 0..count {
                        chosen |= ui.selectable_value(&mut step, i, caption(i)).clicked();
                    }
                    chosen
                });
            form_controls::finish_named_combo_choice(combo, &t("poly.step"), &caption(step));
            if icons::compact_button(ui, "next-motion", &t("poly.next"), step + 1 < count).clicked()
            {
                step += 1;
            }
        });
        let joints = connections(m, panels, step);
        if step != previous {
            self.playing = false;
            self.progress = (step + 1) as f64 / count as f64;
            self.selected = panels.order[step];
            self.edge = None;
            self.print_page = layout.placed[step].page;
        }
        for joint in joints {
            let what = t(if joint.closing {
                "poly.join_now"
            } else {
                "poly.prepare"
            });
            let mut label = format!("{what} · E{} · {}", joint.edge + 1, part_label(joint.mate));
            if let Some(part) = joint.connector {
                label.push_str(&format!(" · {}", part_label(part)));
            }
            if ui
                .selectable_label(self.edge == Some(joint.edge), label)
                .clicked()
            {
                self.playing = false;
                self.selected = panels.order[step];
                self.edge = Some(joint.edge);
            }
        }
    }
}
