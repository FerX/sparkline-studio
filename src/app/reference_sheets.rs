//! Read-only document reference sheets; deliberately outside the machining canvas.
use super::{localization, Studio};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

pub(super) struct ReferenceSheetViewer {
    revision: u64,
    index: usize,
    zoom: f32,
    pan: Vec2,
}

impl Studio {
    pub(super) fn open_reference_sheets(&mut self, index: usize) {
        if self.doc.reference_sheets.get(index).is_none() {
            return;
        }
        self.finish_edit();
        self.begin_editor(super::EditorKind::ReferenceSheet);
        self.reference_sheet_viewer = Some(ReferenceSheetViewer {
            revision: self.revision,
            index,
            zoom: 1.0,
            pan: Vec2::ZERO,
        });
    }

    pub(super) fn reference_sheets_window(&mut self, ctx: &egui::Context) {
        let Some(mut viewer) = self.reference_sheet_viewer.take() else {
            return;
        };
        if viewer.revision != self.revision || self.doc.reference_sheets.get(viewer.index).is_none()
        {
            return;
        }
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("reference-sheets"))
            .frame(super::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let available = ctx.screen_rect().size() - Vec2::splat(64.);
                ui.set_width(available.x.clamp(640., 1100.));
                ui.heading(localization::text(ctx, "box.sheet.title"));
                ui.horizontal(|ui| {
                    let old = viewer.index;
                    egui::ComboBox::from_id_salt("reference-sheet-index")
                        .selected_text(&self.doc.reference_sheets[viewer.index].name)
                        .show_ui(ui, |ui| {
                            for (index, sheet) in self.doc.reference_sheets.iter().enumerate() {
                                ui.selectable_value(&mut viewer.index, index, &sheet.name);
                            }
                        });
                    if old != viewer.index
                        || ui
                            .button(localization::text(ctx, "box.assembly.fit"))
                            .clicked()
                    {
                        viewer.zoom = 1.;
                        viewer.pan = Vec2::ZERO;
                    }
                    ui.label(localization::text(ctx, "box.sheet.reference_only"));
                });
                let height = (available.y - 160.).clamp(300., 720.);
                let (response, painter) = ui.allocate_painter(
                    Vec2::new(ui.available_width(), height),
                    Sense::click_and_drag(),
                );
                if response.dragged() {
                    viewer.pan += ui.input(|input| input.pointer.delta());
                }
                if response.hovered() {
                    let factor = ui.input(|input| {
                        let pinch = input.zoom_delta();
                        if (pinch - 1.).abs() > f32::EPSILON {
                            pinch
                        } else {
                            (-input.smooth_scroll_delta.y * 0.0025).exp()
                        }
                    });
                    viewer.zoom = (viewer.zoom * factor).clamp(0.1, 20.);
                }
                let sheet = &self.doc.reference_sheets[viewer.index];
                let scale = ((response.rect.width() - 24.) / sheet.size_mm[0] as f32)
                    .min((height - 24.) / sheet.size_mm[1] as f32)
                    * viewer.zoom;
                let size = Vec2::new(sheet.size_mm[0] as f32, sheet.size_mm[1] as f32) * scale;
                let origin = response.rect.center() - size / 2. + viewer.pan;
                let painter = painter.with_clip_rect(response.rect);
                painter.rect_filled(response.rect, 0., ui.visuals().extreme_bg_color);
                painter.rect_filled(Rect::from_min_size(origin, size), 0., Color32::WHITE);
                let map = |p: [f64; 2]| {
                    Pos2::new(
                        origin.x + p[0] as f32 * scale,
                        origin.y + p[1] as f32 * scale,
                    )
                };
                for path in &sheet.polylines {
                    painter.add(egui::Shape::line(
                        path.points.iter().map(|p| map(*p)).collect(),
                        Stroke::new(
                            (path.width_mm as f32 * scale).max(0.5),
                            Color32::from_rgb(path.color[0], path.color[1], path.color[2]),
                        ),
                    ));
                }
                for label in &sheet.labels {
                    painter.text(
                        map(label.position),
                        egui::Align2::LEFT_BOTTOM,
                        &label.text,
                        egui::FontId::proportional(label.height_mm as f32 * scale),
                        Color32::from_rgb(label.color[0], label.color[1], label.color[2]),
                    );
                }
                ui.add_space(12.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close |= ui.button(localization::text(ctx, "close")).clicked();
                });
            });
        if !close && !response.should_close() {
            self.reference_sheet_viewer = Some(viewer);
        }
    }
}
