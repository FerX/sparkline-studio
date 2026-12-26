//! Edits use a frozen photo and document. Only successful proposals may be adopted.
use super::*;
use crate::{
    app::editor_footer::EditorFooter,
    camera::region::{Grid, Window},
    commands::{photo, Proposal},
    document::Document,
};
use egui::{Pos2, Stroke};
use std::sync::Arc;
mod batch;
mod registration;
mod stock;
mod trace;
use photo::layout::Review;
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Crop,
    Trace,
    Batch,
    Stock,
    Print,
}
impl Tool {
    fn key(self) -> &'static str {
        match self {
            Self::Crop => "cam.crop",
            Self::Trace => "cam.trace",
            Self::Batch => "cam.copies",
            Self::Stock => "cam.stock",
            Self::Print => "cam.print_cut",
        }
    }
}
pub(super) struct Desk {
    marks: registration::Marks,
    batch: batch::Batch,
    planner: Slot<Review>,
    review: Option<Review>,
    gap: f64,
    spacing: f64,
    accuracy: f64,
    trace: trace::Trace,
    tool: Tool,
    doc: Arc<Document>,
    revision: u64,
    ids: Vec<u64>,
    layer: u64,
    image: Picture,
    grid: Grid,
    crop: Window,
    pending: Slot<Proposal>,
    error: Option<&'static str>,
    pub(super) ready: Option<Proposal>,
}

const ACCENT: Color32 = Color32::from_rgb(0, 227, 255);
impl Desk {
    pub(super) fn new(app: &Studio, photo: Photo) -> Self {
        let grid = Grid::new(&photo.image.frame, photo.setup.area, app.doc.page_size()[1]);
        Self {
            marks: registration::Marks::new(app.doc.page_size()),
            batch: Default::default(),
            planner: Slot::default(),
            review: None,
            gap: 1.,
            spacing: 1.,
            accuracy: photo.alignment.max_mm + grid.step[0].hypot(grid.step[1]),
            trace: Default::default(),
            tool: Tool::Crop,
            doc: Arc::new(app.doc.clone()),
            revision: app.revision,
            ids: app.selected_ids(),
            layer: app.doc.active_layer_id(),
            image: photo.image,
            grid,
            crop: [grid.dims.map(|x| x / 4), grid.dims.map(|x| 3 * x / 4)],
            pending: Slot::default(),
            error: None,
            ready: None,
        }
    }
    pub(super) fn current(&self, app: &Studio) -> bool {
        self.revision == app.revision
            && self.ids == app.selected_ids()
            && app.editing_location().is_page(app.doc.active_page)
            && self.doc.active_page == app.doc.active_page
            && self.doc.active_job == app.doc.active_job
    }
    fn photo(&mut self, ui: &mut Ui, area: Rect, busy: bool) {
        let s = self.image.texture.size_vec2();
        let dst = Rect::from_center_size(
            area.center(),
            s * ((area.width() - 12.) / s.x).min((area.height() - 12.) / s.y),
        );
        let input = ui.allocate_rect(dst, egui::Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 4., ui.visuals().extreme_bg_color);
        painter.image(
            self.image.texture.id(),
            dst,
            Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::WHITE,
        );
        if let Some(review) = &self.review {
            let overlay = ui.painter_at(dst);
            for line in &review.lines {
                let points = line
                    .iter()
                    .map(|p| {
                        let f = [0, 1].map(|i| {
                            ((p[i] - self.grid.origin[i])
                                / self.grid.step[i]
                                / self.grid.dims[i] as f64) as f32
                        });
                        dst.min + egui::vec2(f[0], f[1]) * dst.size()
                    })
                    .collect();
                overlay.add(egui::Shape::line(points, Stroke::new(2., ACCENT)));
            }
            return;
        }
        let pixel = |pos: Pos2| {
            let p = (pos - dst.min) / dst.size() * s;
            [
                p.x.round().clamp(0., s.x) as u32,
                p.y.round().clamp(0., s.y) as u32,
            ]
        };
        let screen = |[x, y]: [u32; 2]| dst.min + egui::vec2(x as f32, y as f32) * dst.size() / s;
        if self.tool == Tool::Print {
            let pick = if !busy && input.clicked() {
                input.interact_pointer_pos().map(pixel)
            } else {
                None
            };
            self.mark_photo(ui, dst, pick);
            return;
        }
        if self.tool != Tool::Crop {
            self.trace
                .paint(ui, &self.image.frame, self.grid, &input, screen, busy);
            return;
        }
        if input.dragged() && !busy {
            if let Some((a, b)) = ui
                .input(|i| i.pointer.press_origin())
                .zip(input.interact_pointer_pos())
            {
                let r = Rect::from_two_pos(a, b);
                let area = [pixel(r.min), pixel(r.max)];
                if self.grid.bounds(area).is_ok() {
                    self.crop = area;
                    self.error = None;
                }
            }
        }
        let selection = Rect::from_two_pos(screen(self.crop[0]), screen(self.crop[1]));
        for r in [
            Rect::from_min_max(dst.min, egui::pos2(dst.right(), selection.top())),
            Rect::from_min_max(egui::pos2(dst.left(), selection.bottom()), dst.max),
            Rect::from_min_max(
                egui::pos2(dst.left(), selection.top()),
                selection.left_bottom(),
            ),
            Rect::from_min_max(
                selection.right_top(),
                egui::pos2(dst.right(), selection.bottom()),
            ),
        ] {
            painter.rect_filled(r, 0., Color32::from_black_alpha(140));
        }
        painter.rect_stroke(
            selection,
            0.,
            Stroke::new(2., ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    fn destination(&mut self, ui: &mut Ui) -> bool {
        let label = ui.label(text(ui.ctx(), "cam.destination"));
        let combo = egui::ComboBox::from_id_salt("photo-layer")
            .width(ui.available_width())
            .selected_text(self.doc.layer(self.layer).map_or("", |l| l.name.as_str()))
            .show_ui(ui, |ui| {
                let mut chosen = false;
                for layer in self.doc.active_job_layers().filter(|l| l.view_enabled) {
                    chosen |= ui
                        .selectable_value(&mut self.layer, layer.id, &layer.name)
                        .clicked();
                }
                chosen
            });
        form_controls::finish_combo_choice(
            combo,
            label.id,
            self.doc.layer(self.layer).map_or("", |l| l.name.as_str()),
        );
        self.doc.layer(self.layer).is_some_and(|l| l.view_enabled)
    }
    fn fields(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        if let Some(review) = &self.review {
            form_controls::section_title(ui, t(self.tool.key()));
            ui.strong(format!(
                "{}   {}",
                t("cam.placed"),
                review.proposal.selection.len()
            ));
            if self.tool == Tool::Print {
                self.print_stats(ui)
            }
            ui.label(t("cam.review_layout"));
            if dialog::button(ui, &t("cam.adjust")) {
                self.review = None;
                return false;
            }
            return true;
        }
        let before = self.tool;
        let combo = egui::ComboBox::from_id_salt("photo-tool")
            .width(ui.available_width())
            .selected_text(t(self.tool.key()))
            .show_ui(ui, |ui| {
                let mut chosen = false;
                for tool in [
                    Tool::Crop,
                    Tool::Trace,
                    Tool::Batch,
                    Tool::Stock,
                    Tool::Print,
                ] {
                    chosen |= ui
                        .selectable_value(&mut self.tool, tool, t(tool.key()))
                        .clicked();
                }
                chosen
            });
        form_controls::finish_named_combo_choice(combo, &t("cam.tool_name"), &t(self.tool.key()));
        if before != self.tool {
            self.error = None;
            self.trace.chosen.fill(false);
            if !matches!(self.tool, Tool::Print | Tool::Crop) && self.trace.map.is_none() {
                self.trace.scan(self.image.frame.clone(), self.grid);
            }
        }
        if self.tool == Tool::Print {
            return self.print_fields(ui);
        }
        if self.tool == Tool::Stock {
            return self.stock_fields(ui);
        }
        if self.tool == Tool::Batch {
            return self.batch_fields(ui);
        }
        if self.tool == Tool::Trace {
            let layer = self.destination(ui);
            let visible = self.trace.controls(ui, &self.image, self.grid);
            if visible {
                ui.label(t("cam.vector_only"));
                return self.trace.list(ui) && layer;
            }
            return false;
        }
        ui.label(t("cam.drag"));
        for (i, key) in ["cam.left", "cam.top_px", "cam.right", "cam.bottom"]
            .into_iter()
            .enumerate()
        {
            let (side, axis) = (i / 2, i % 2);
            let mut n = self.crop[side][axis] as f64;
            let (lo, hi) = if side == 0 {
                (0, self.crop[1][axis] - 1)
            } else {
                (self.crop[0][axis] + 1, self.grid.dims[axis])
            };
            if dialog::measure(ui, &t(key), &mut n, lo as f64, hi as f64, " px") {
                self.crop[side][axis] = n.round() as u32;
                self.error = None;
            }
        }
        let Ok([a, b]) = self.grid.bounds(self.crop) else {
            return false;
        };
        ui.strong(format!("{:.2} × {:.2} mm", b[0] - a[0], b[1] - a[1]));
        ui.label(format!(
            "{}  X {:.2}   Y {:.2} mm",
            t("cam.corner"),
            a[0],
            a[1]
        ));
        let valid = self.destination(ui) && photo::inside([a, b], self.doc.page_size());
        if !valid {
            ui.colored_label(ui.visuals().warn_fg_color, t("cam.outside"));
        }
        ui.label(t("cam.keep"));
        valid
    }
    fn start(&mut self) {
        if self.tool == Tool::Print {
            return self.start_print();
        }
        if self.tool == Tool::Stock {
            return self.start_nest();
        }
        if self.tool == Tool::Batch {
            return self.start_batch();
        }
        if self.tool == Tool::Trace {
            let Some(map) = self.trace.map.clone() else {
                return;
            };
            let (doc, layer, chosen) = (self.doc.clone(), self.layer, self.trace.chosen.clone());
            self.error = self
                .pending
                .start(move |stop| photo::vectors(&doc, layer, &map, &chosen, stop))
                .err()
                .map(dialog::reason);
            return;
        }
        let (doc, layer, grid, frame, area) = (
            self.doc.clone(),
            self.layer,
            self.grid,
            self.image.frame.clone(),
            self.crop,
        );
        self.error = self
            .pending
            .start(move |stop| photo::crop(&doc, layer, grid, &frame, area, stop))
            .err()
            .map(dialog::reason);
    }
    pub(super) fn render(
        &mut self,
        ui: &mut Ui,
        body: &mut Ui,
        left: Rect,
        right: Rect,
        foot: EditorFooter,
    ) -> Action {
        if let Some(out) = self.pending.poll() {
            match out {
                Ok(p) => {
                    self.ready = Some(p);
                    return Action::Adopt;
                }
                Err(_) => self.error = Some("cam.failed_edit"),
            }
        }
        self.trace.poll();
        if let Some(result) = self.planner.poll() {
            match result {
                Ok(review) => {
                    self.review = Some(review);
                    self.error = None
                }
                Err(_) => {
                    self.error = Some(if self.tool == Tool::Stock {
                        "cam.no_fit"
                    } else if self.tool == Tool::Print {
                        "cam.cross_outside"
                    } else {
                        "cam.fit_error"
                    })
                }
            }
        }
        let busy = self.planner.busy() || self.pending.busy() || self.trace.busy();
        self.photo(body, left, busy);
        let mut fields = body.new_child(egui::UiBuilder::new().max_rect(right));
        fields.set_clip_rect(right.intersect(body.clip_rect()));
        let mut valid = false;
        egui::ScrollArea::vertical()
            .id_salt("photo-tools")
            .auto_shrink([false, false])
            .show(&mut fields, |ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                if busy {
                    ui.spinner();
                    ui.label(text(ui.ctx(), "cam.busy"));
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(32));
                }
                if let Some(reason) = self.error {
                    ui.colored_label(ui.visuals().error_fg_color, text(ui.ctx(), reason));
                }
                ui.add_enabled_ui(!busy, |ui| valid = self.fields(ui));
            });
        if self.trace.busy() {
            ui.ctx().request_repaint();
        }
        let (cancel, back, ok) = foot.guided(
            ui,
            true,
            &text(
                ui.ctx(),
                if self.review.is_some() {
                    "cam.commit"
                } else if matches!(self.tool, Tool::Batch | Tool::Stock | Tool::Print) {
                    "cam.calculate"
                } else {
                    "cam.insert"
                },
            ),
            valid && !busy,
            &text(ui.ctx(), "cam.complete"),
        );
        if cancel {
            return Action::Cancel;
        }
        if back {
            return Action::Return;
        }
        if ok {
            if let Some(review) = self.review.take() {
                self.ready = Some(review.proposal);
                return Action::Adopt;
            }
            self.start();
            ui.ctx().request_repaint();
        }
        Action::None
    }
}
