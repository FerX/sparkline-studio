//! Schematic examples only. Job measurements come from the proposal worker.
use super::{tr, Section};
use crate::app::{icons, ui::TOOL_BLUE, ORANGE};
use eframe::egui::{self, vec2, Align2, FontId, Rect, Stroke, StrokeKind};

pub(super) fn example(ui: &mut egui::Ui, section: Section) {
    let blue = icons::semantic_color(ui.visuals().dark_mode, TOOL_BLUE);
    let orange = icons::semantic_color(ui.visuals().dark_mode, ORANGE);
    ui.strong(tr(ui.ctx(), "optimization_editor.example"));
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 144.), egui::Sense::hover());
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 6., ui.visuals().extreme_bg_color);
    let at = |x: f32, y: f32| area.center() + vec2(x * (area.width() / 340.).min(1.), y);
    let outline = Stroke::new(2., blue);
    let travel = |a, b| {
        painter.extend(egui::Shape::dashed_line(
            &[a, b],
            Stroke::new(1.8, orange),
            6.,
            5.,
        ))
    };
    let number = |x, y, n| {
        let p = at(x, y);
        painter.circle_filled(p, 11., orange);
        painter.text(
            p,
            Align2::CENTER_CENTER,
            n,
            FontId::proportional(14.),
            egui::Color32::BLACK,
        );
    };
    let caption = match section {
        Section::Order => {
            painter.rect_stroke(
                Rect::from_min_max(at(-106., -49.), at(106., 49.)),
                8.,
                outline,
                StrokeKind::Inside,
            );
            painter.circle_stroke(at(-36., 0.), 28., outline);
            number(-36., 0., "1");
            number(106., 0., "2");
            "optimization_editor.order_example"
        }
        Section::Travel => {
            for (row, order) in [(-32., [0, 2, 1]), (32., [0, 1, 2])] {
                let x = [-108., 0., 108.];
                for pair in order.windows(2) {
                    let a = x[pair[0]];
                    let b = x[pair[1]];
                    travel(at(a, row), at((a + b) * 0.5, row - 23.));
                    travel(at((a + b) * 0.5, row - 23.), at(b, row));
                }
                for (i, index) in order.into_iter().enumerate() {
                    let p = at(x[index], row);
                    painter.circle_filled(p, 16., ui.visuals().extreme_bg_color);
                    painter.circle_stroke(p, 16., outline);
                    number(x[index], row, ["1", "2", "3"][i]);
                }
            }
            "optimization_editor.travel_example"
        }
        Section::Entry => {
            let from = at(-126., 29.);
            let near = at(-38., 29.);
            let far = at(102., -42.);
            painter.rect_stroke(
                Rect::from_two_pos(near, far),
                0.,
                outline,
                StrokeKind::Middle,
            );
            travel(from, near);
            painter.circle_filled(from, 4., orange);
            painter.circle_filled(near, 6., orange);
            painter.arrow(near + vec2(8., 0.), vec2(45., 0.), Stroke::new(2., orange));
            painter.circle_stroke(far, 5., outline);
            "optimization_editor.entry_example"
        }
        Section::Shared => {
            for x in [-96., 0.] {
                painter.rect_stroke(
                    Rect::from_min_max(at(x, -44.), at(x + 96., 44.)),
                    0.,
                    outline,
                    StrokeKind::Middle,
                );
            }
            painter.line_segment([at(0., -44.), at(0., 44.)], Stroke::new(4., orange));
            number(0., 0., "1");
            "optimization_editor.shared_example"
        }
    };
    ui.label(tr(ui.ctx(), caption));
}
