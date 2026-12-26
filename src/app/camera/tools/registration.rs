use super::*;
use crate::camera::registration::{cross, register, Fit, NOMINAL};
pub(super) struct Marks {
    index: usize,
    model: [Point; 4],
    clicked: [Option<Point>; 4],
}
impl Marks {
    pub fn new(size: Point) -> Self {
        Self {
            index: 0,
            model: NOMINAL.map(|p| [p[0] * size[0], p[1] * size[1]]),
            clicked: [None; 4],
        }
    }
    fn points(&self) -> Option<[Point; 4]> {
        let [a, b, c, d] = self.clicked;
        Some([a?, b?, c?, d?])
    }
    fn stats(ui: &mut Ui, fit: Fit) {
        ui.strong(format!(
            "{:.2}°    ·   Δ X {:.2}    Δ Y {:.2} mm",
            fit.degrees, fit.delta[0], fit.delta[1]
        ));
        ui.label(format!(
            "{}    {:.3} mm",
            text(ui.ctx(), "cam.fit_max"),
            fit.residual
        ));
        ui.label(format!(
            "{}    {:.3} mm",
            text(ui.ctx(), "cam.fourth"),
            fit.check
        ));
    }
}
impl Desk {
    pub(super) fn mark_photo(&mut self, ui: &Ui, rect: Rect, pick: Option<[u32; 2]>) {
        let marks = &mut self.marks;
        if let Some(px) = pick {
            let i = marks.index;
            match cross(&self.image.frame, self.grid, px) {
                Ok(point) => {
                    marks.clicked[i] = Some(point);
                    self.error = None;
                    marks.index = marks.clicked.iter().position(Option::is_none).unwrap_or(i);
                }
                Err(_) => {
                    marks.clicked[i] = None;
                    self.error = Some("cam.cross_failed");
                }
            }
        }
        let painter = ui.painter_at(rect);
        for (i, &click) in marks.clicked.iter().enumerate() {
            let p = click.unwrap_or(marks.model[i]);
            let f = [0, 1].map(|i| {
                ((p[i] - self.grid.origin[i]) / self.grid.step[i] / self.grid.dims[i] as f64) as f32
            });
            let pos = rect.min + egui::vec2(f[0], f[1]) * rect.size();
            let color = if click.is_some() {
                Color32::from_rgb(0, 125, 94)
            } else if marks.index == i {
                Color32::from_rgb(0, 115, 180)
            } else {
                Color32::DARK_GRAY
            };
            // Never obscure a mark under the pointer. The guides for unmeasured
            // crosses sit outward from the page, away from the work.
            if click.is_none()
                && ui
                    .ctx()
                    .pointer_hover_pos()
                    .is_some_and(|p| p.distance(pos) < 48.)
            {
                continue;
            }
            let direction = if click.is_some() {
                egui::vec2(17., -16.)
            } else {
                egui::vec2(
                    if pos.x < rect.center().x { -23. } else { 23. },
                    if pos.y < rect.center().y { -23. } else { 23. },
                )
            };
            let label = rect.shrink(11.).clamp(pos + direction);
            if click.is_some() {
                painter.circle_stroke(pos, 11., (1.7, color));
            }
            painter.circle_filled(label, 10., color);
            painter.text(
                label,
                egui::Align2::CENTER_CENTER,
                i + 1,
                egui::FontId::proportional(12.),
                Color32::WHITE,
            );
        }
    }
    pub(super) fn print_fields(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        if self.ids.is_empty() {
            ui.label(t("cam.need_selection"));
            return false;
        }
        ui.label(t("cam.mark_help"));
        let m = &mut self.marks;
        ui.horizontal(|ui| {
            for i in 0..4 {
                ui.selectable_value(
                    &mut m.index,
                    i,
                    format!(
                        " {} {} ",
                        i + 1,
                        if m.clicked[i].is_some() { "✓" } else { " " }
                    ),
                );
            }
        });
        ui.strong(t("cam.nominal"));
        let i = m.index;
        for (j, key) in ["X", "Y"].into_iter().enumerate() {
            if dialog::measure(
                ui,
                key,
                &mut m.model[i][j],
                0.,
                self.doc.page_size()[j],
                " mm",
            ) {
                m.clicked[i] = None;
                self.error = None;
            }
        }
        for (i, v) in m.clicked.iter().enumerate() {
            let point = v.map_or_else(|| "—".into(), |[x, y]| format!("{x:.2}, {y:.2} mm"));
            ui.label(format!(
                "{}     {:.1}, {:.1}   →    {point}",
                i + 1,
                m.model[i][0],
                m.model[i][1]
            ));
        }
        if dialog::button(ui, &t("cam.reset_crosses")) {
            m.clicked = [None; 4];
            m.index = 0;
            self.error = None
        }
        let Some(points) = m.points() else {
            return false;
        };
        match register(m.model, points) {
            Ok(fit) => {
                Marks::stats(ui, fit);
                true
            }
            Err(_) => {
                ui.colored_label(ui.visuals().warn_fg_color, t("cam.mark_bad"));
                false
            }
        }
    }
    pub(super) fn print_stats(&self, ui: &mut Ui) {
        if let Some(fit) = self
            .marks
            .points()
            .and_then(|p| register(self.marks.model, p).ok())
        {
            Marks::stats(ui, fit)
        }
    }
    pub(super) fn start_print(&mut self) {
        let Some(points) = self.marks.points() else {
            return;
        };
        let (doc, ids, grid, model) = (
            self.doc.clone(),
            self.ids.clone(),
            self.grid,
            self.marks.model,
        );
        self.error = self
            .planner
            .start(move |stop| photo::layout::register_print(&doc, &ids, grid, model, points, stop))
            .err()
            .map(dialog::reason);
    }
}
