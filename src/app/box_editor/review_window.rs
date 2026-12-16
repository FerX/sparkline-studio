//! Review gestures and the full-screen presentation of the Box editor.

use super::{tr, BoxEditor};
use crate::app::icons;
use eframe::egui::{self, Sense, Vec2};

pub(super) fn dimensions(viewport: Vec2, fullscreen: bool) -> (f32, f32) {
    let width = (viewport.x - 48.0).max(760.0);
    let height = (viewport.y - 48.0).max(0.0);
    if fullscreen {
        (width, height)
    } else {
        (width.min(1120.0), height.min(740.0))
    }
}

impl BoxEditor {
    /// The line between the settings and the review columns.
    pub(super) fn review_divider(&mut self, ui: &mut egui::Ui, body_height: f32) {
        let divider = ui.allocate_response(Vec2::new(1.0, body_height.max(1.0)), Sense::hover());
        ui.painter().line_segment(
            [divider.rect.center_top(), divider.rect.center_bottom()],
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
    }

    pub(super) fn cancel_review_gestures(&mut self) {
        self.assembly_review.cancel_gesture();
        if self.partition.drag.is_some() {
            self.cancel_partition_drag();
        }
        if self.seam_drag.is_some() {
            self.cancel_seam_drag();
        }
    }

    pub(super) fn cancel_review_gesture_on_escape(&mut self, ctx: &egui::Context) {
        self.assembly_review.cancel_gesture_on_escape(ctx);
        if self.partition.drag.is_some() && consume_escape(ctx) {
            self.cancel_partition_drag();
        }
        if self.seam_drag.is_some() && consume_escape(ctx) {
            self.cancel_seam_drag();
        }
    }
}

const FULLSCREEN: &str = "box-designer-fullscreen";

/// Whether the Box Designer fills the program window. A choice of the running
/// session: never saved, and no part of the draft or the document.
pub(super) fn fullscreen(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(egui::Id::new(FULLSCREEN)))
        .unwrap_or(false)
}

pub(super) fn set_fullscreen(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(FULLSCREEN), on));
    ctx.request_repaint();
}

/// The header button that switches between the normal size and full screen.
pub(super) fn fullscreen_button(ui: &mut egui::Ui) {
    let on = fullscreen(ui.ctx());
    let (icon, label) = if on {
        ("fullscreen-exit", "box.fullscreen.exit")
    } else {
        ("fullscreen", "box.fullscreen")
    };
    let label = tr(ui.ctx(), label);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(ui.spacing().interact_size.y), Sense::click());
    let visuals = if on {
        ui.visuals().widgets.open
    } else {
        *ui.style().interact(&response)
    };
    ui.painter().rect(
        rect.expand(visuals.expansion),
        visuals.corner_radius,
        visuals.weak_bg_fill,
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    icons::paint(
        ui,
        icon,
        egui::Rect::from_center_size(rect.center(), Vec2::splat(18.)),
        visuals.text_color(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if response.on_hover_text(&label).clicked() {
        set_fullscreen(ui.ctx(), !on);
    }
}

pub(super) fn consume_escape(ctx: &egui::Context) -> bool {
    ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
}
