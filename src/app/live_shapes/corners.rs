//! The rounded corners of a rectangle, chosen on a small plan of it.
use eframe::egui::{self, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

/// Local corner order shared with the proposal: top-left, top-right,
/// bottom-right, bottom-left.
const CORNERS: [&str; 4] = [
    "drawing.live.corner.top_left",
    "drawing.live.corner.top_right",
    "drawing.live.corner.bottom_right",
    "drawing.live.corner.bottom_left",
];
const PLAN: Vec2 = Vec2::new(132., 60.);
const TARGET: f32 = 28.;

/// Draw the rectangle and toggle the corner pressed. Returns true on a change.
pub(super) fn plan(ui: &mut Ui, corners: &mut [bool; 4]) -> bool {
    let (row, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), PLAN.y + TARGET),
        Sense::hover(),
    );
    let plan = Rect::from_center_size(
        row.center(),
        Vec2::new(PLAN.x.min(row.width() - TARGET).max(TARGET), PLAN.y),
    );
    let visuals = ui.visuals().clone();
    let accent = crate::app::icons::semantic_color(visuals.dark_mode, crate::app::ui::TOOL_BLUE);
    let quiet = visuals.weak_text_color();
    let radius = |on: bool| if on { (PLAN.y * 0.4) as u8 } else { 0 };
    ui.painter().rect(
        plan,
        CornerRadius {
            nw: radius(corners[0]),
            ne: radius(corners[1]),
            se: radius(corners[2]),
            sw: radius(corners[3]),
        },
        crate::app::form_controls::field_fill(ui),
        Stroke::new(1.5, visuals.text_color()),
        StrokeKind::Inside,
    );
    let places = [
        plan.left_top(),
        plan.right_top(),
        plan.right_bottom(),
        plan.left_bottom(),
    ];
    let mut changed = false;
    for (index, (key, place)) in CORNERS.into_iter().zip(places).enumerate() {
        let target = Rect::from_center_size(place, Vec2::splat(TARGET));
        let name = crate::app::localization::text(ui.ctx(), key);
        let response = ui.interact(target, ui.id().with(("corner", key)), Sense::click());
        if response.clicked() {
            corners[index] = !corners[index];
            changed = true;
        }
        let active = corners[index];
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), active, &name)
        });
        let lit = response.hovered() || response.has_focus();
        let fill = crate::app::form_controls::field_fill(ui);
        if active {
            ui.painter().circle_filled(place, 7., accent);
            if lit {
                ui.painter()
                    .circle_stroke(place, 7., Stroke::new(2., visuals.strong_text_color()));
            }
        } else {
            ui.painter().circle_filled(place, 7., fill);
            ui.painter().circle_stroke(
                place,
                7.,
                Stroke::new(1.5, if lit { accent } else { quiet }),
            );
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                target,
                CornerRadius::same(4),
                crate::app::form_controls::focus_stroke(ui),
                StrokeKind::Outside,
            );
        }
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new(("live-shape-corner", index)), target);
        });
        response.on_hover_text(name);
    }
    changed
}
