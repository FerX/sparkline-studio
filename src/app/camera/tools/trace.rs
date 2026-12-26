use super::*;
use crate::camera::contour::{self, Map, Pixel};

pub(super) struct Trace {
    level: f64,
    light: bool,
    omit: Vec<Window>,
    worker: Slot<Map>,
    pub map: Option<Arc<Map>>,
    pub chosen: Vec<bool>,
    drag: Option<Window>,
    pub epoch: u64,
    failed: bool,
}
impl Default for Trace {
    fn default() -> Self {
        Self {
            level: 110.,
            light: true,
            omit: Vec::new(),
            worker: Slot::default(),
            map: None,
            chosen: Vec::new(),
            drag: None,
            epoch: 0,
            failed: false,
        }
    }
}
impl Trace {
    pub fn busy(&self) -> bool {
        self.worker.busy()
    }
    pub fn poll(&mut self) {
        if let Some(result) = self.worker.poll() {
            self.failed = result.is_err();
            if let Ok(map) = result {
                self.chosen = vec![false; map.pieces.len()];
                self.map = Some(Arc::new(map));
            }
        }
    }
    fn invalidate(&mut self) {
        self.map = None;
        self.chosen.clear();
        self.epoch += 1;
        self.failed = false;
    }
    pub fn scan(&mut self, frame: Frame, grid: Grid) {
        self.invalidate();
        let (level, light, omit) = (self.level.round() as u8, self.light, self.omit.clone());
        self.failed = self
            .worker
            .start(move |stop| contour::trace(&frame, grid, level, light, &omit, stop))
            .is_err()
    }
    pub fn paint(
        &mut self,
        ui: &Ui,
        frame: &Frame,
        grid: Grid,
        input: &egui::Response,
        screen: impl Fn(Pixel) -> Pos2,
        busy: bool,
    ) {
        let painter = ui.painter_at(input.rect.expand(2.));
        let pixel = |p: Pos2| {
            let f = (p - input.rect.min) / input.rect.size();
            [0, 1].map(|i| ([f.x, f.y][i].clamp(0., 1.) * grid.dims[i] as f32).floor() as u32)
        };
        if !busy {
            if input.dragged() && self.omit.len() < 32 {
                if let Some((a, b)) = ui
                    .input(|i| i.pointer.press_origin())
                    .zip(input.interact_pointer_pos())
                {
                    let r = Rect::from_two_pos(a, b);
                    self.drag = Some([pixel(r.min), pixel(r.max)]);
                }
            }
            if input.drag_stopped() {
                if let Some(area) = self.drag.take().filter(|w| grid.bounds(*w).is_ok()) {
                    self.omit.push(area);
                    self.scan(frame.clone(), grid);
                }
            }
            if input.clicked() {
                if let Some(i) = input
                    .interact_pointer_pos()
                    .and_then(|p| self.map.as_ref()?.hit(pixel(p)))
                {
                    self.chosen[i] = !self.chosen[i];
                    self.epoch += 1;
                }
            }
        }
        for &[a, b] in self.omit.iter().chain(&self.drag) {
            let r = Rect::from_two_pos(screen(a), screen(b));
            painter.rect_filled(r, 0., Color32::from_rgba_unmultiplied(240, 60, 45, 95));
            painter.rect_stroke(r, 0., (1., Color32::LIGHT_RED), egui::StrokeKind::Inside);
        }
        if let Some(map) = &self.map {
            for (i, p) in map.pieces.iter().enumerate() {
                let color = if self.chosen[i] {
                    ACCENT
                } else {
                    Color32::YELLOW
                };
                for ring in &p.rings {
                    painter.add(egui::Shape::closed_line(
                        ring.iter().copied().map(&screen).collect(),
                        Stroke::new(if self.chosen[i] { 2. } else { 1. }, color),
                    ));
                }
                let pos = screen(p.bbox[0]) + egui::vec2(11., 11.);
                painter.circle_filled(pos, 10., color);
                painter.text(
                    pos,
                    egui::Align2::CENTER_CENTER,
                    i + 1,
                    egui::FontId::proportional(12.),
                    Color32::BLACK,
                );
            }
        }
    }
    pub fn controls(&mut self, ui: &mut Ui, photo: &Picture, grid: Grid) -> bool {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        let mut change = dialog::measure(ui, &t("cam.threshold"), &mut self.level, 1., 255., "");
        change |= ui.checkbox(&mut self.light, t("cam.light")).changed();
        if change {
            self.invalidate()
        }
        if dialog::button(ui, &t("cam.detect")) {
            self.scan(photo.frame.clone(), grid);
        }
        ui.label(t("cam.omit"));
        if !self.omit.is_empty() && dialog::button(ui, &t("cam.restore_area")) {
            self.omit.pop();
            self.scan(photo.frame.clone(), grid);
        }
        if self.failed {
            ui.colored_label(ui.visuals().error_fg_color, t("cam.noisy"));
        }
        let Some(map) = &self.map else { return false };
        if map.rejected > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("{} · {}", map.rejected, t("cam.rejected")),
            );
        }
        if map.pieces.is_empty() {
            ui.label(t("cam.no_shapes"));
            return false;
        }
        ui.label(t("cam.manual"));
        true
    }
    pub fn list(&mut self, ui: &mut Ui) -> bool {
        let Some(map) = &self.map else { return false };
        let holes = text(ui.ctx(), "cam.holes");
        for (i, p) in map.pieces.iter().enumerate() {
            let [a, b] = map.grid.bounds(p.bbox).unwrap();
            if ui
                .checkbox(
                    &mut self.chosen[i],
                    format!(
                        "#{}    {:.1} × {:.1} mm    ·   {} {}",
                        i + 1,
                        b[0] - a[0],
                        b[1] - a[1],
                        p.rings.len() - 1,
                        holes
                    ),
                )
                .changed()
            {
                self.epoch += 1;
            }
        }
        self.chosen.contains(&true)
    }
}
