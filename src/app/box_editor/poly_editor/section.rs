//! A transverse section through the finished joint, separate from the cut outline.
use super::super::carton_editor::BOARD_OUTSIDE;
use super::{tr, Model};
use eframe::egui::{self, Align2, Color32, Sense, Shape, Stroke, Ui, Vec2};
use sparkline_box_design::polyhedron::{Panels, V};

pub(super) fn draw(ui: &mut Ui, m: &Model, p: &Panels, selected: Option<usize>) {
    let Some(id) = selected
        .filter(|e| p.joints.contains(e))
        .or_else(|| p.joints.first().copied())
    else {
        return;
    };
    let sides = m.mesh.edges[id].sides;
    let (sin, cos) = (m.mesh.dihedral() / 2.).sin_cos();
    let t = m.design.thickness;
    let brace = p.parts.iter().find(|q| q.brace == Some(id));
    let reach = p.key.map_or_else(
        || brace.map_or(0., |q| (q.flat[1] - q.flat[0]).len()),
        |k| k.reach,
    );
    let extent = p.inset + reach.max(2.5 * t) + t;
    let font = egui::TextStyle::Small.resolve(ui.style());
    let (r, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), font.size * 9.),
        Sense::hover(),
    );
    let paint = ui.painter_at(r);
    let visual = ui.visuals();
    let text = visual.text_color();
    let line = Stroke::new(1., text);
    let [red, green, blue] = BOARD_OUTSIDE.map(|c| c as u8);
    let colors = [
        visual.selection.bg_fill,
        Color32::from_rgb(red, green, blue),
    ];
    let count = if p.fingers { 2 } else { 1 };
    let width = r.width() / count as f32;
    let scale = (f64::from(width * 0.46) / (extent * sin))
        .min(f64::from(r.height() * 0.84) / (extent * cos + t * sin));
    paint.rect_filled(r, 0., visual.extreme_bg_color);
    for position in 0..count {
        let origin = egui::pos2(
            r.left() + width * (position as f32 + 0.5),
            r.bottom() - font.size * 0.6,
        );
        let point = |v: V| origin + Vec2::new((v.0 * scale) as f32, (-v.1 * scale) as f32);
        let vector = |i: usize| if i == 0 { -1. } else { 1. };
        if brace.is_some() {
            let tip = V(0., t / sin, 0.);
            let end = |s: f64| point(tip + V(s * sin, cos, 0.) * reach);
            let fill = visual.faint_bg_color;
            if let Some(k) = p.key {
                let key = k.outline(
                    V(-sin, cos, 0.),
                    V(sin, cos, 0.),
                    V(-cos, -sin, 0.),
                    V(cos, -sin, 0.),
                );
                let points: Vec<_> = key.iter().map(|&v| point(tip + v)).collect();
                for indices in [&[0, 5, 6][..], &[1, 2, 3, 4], &[7, 8, 9, 10]] {
                    paint.add(Shape::convex_polygon(
                        indices.iter().map(|&i| points[i]).collect(),
                        fill,
                        Stroke::NONE,
                    ));
                }
                paint.add(Shape::closed_line(points, line));
            } else {
                paint.add(Shape::convex_polygon(
                    vec![point(tip), end(-1.), end(1.)],
                    fill,
                    line,
                ));
            }
            paint.text(
                point(tip + V(0., cos * reach * 0.62, 0.)),
                Align2::CENTER_CENTER,
                format!("{}{}", if p.key.is_some() { "K" } else { "J" }, id + 1),
                font.clone(),
                text,
            );
        }
        for (i, s) in sides.iter().enumerate() {
            let dir = V(vector(i) * sin, cos, 0.);
            let inward = V(-vector(i) * cos, sin, 0.) * t;
            let seat = p.key.map_or(0., |k| k.slot_depth);
            let a = dir * (p.inset + seat - if i == position { p.tooth_depth } else { 0. });
            let b = dir * extent;
            paint.line_segment(
                [origin, point(dir * p.inset)],
                Stroke::new(1., visual.weak_text_color()),
            );
            paint.add(Shape::convex_polygon(
                vec![point(a), point(b), point(b + inward), point(a + inward)],
                colors[i],
                line,
            ));
            paint.text(
                point(b * 0.83 + inward * 0.5),
                Align2::CENTER_CENTER,
                format!("F{}", s.face + 1),
                font.clone(),
                if i == 0 {
                    visual.selection.stroke.color
                } else {
                    Color32::BLACK
                },
            );
        }
    }
    ui.label(format!(
        "E{} · {}",
        id + 1,
        tr(
            ui.ctx(),
            if p.key.is_some() {
                "poly.seat_key"
            } else if p.fingers {
                "poly.alternate"
            } else {
                "poly.seat_brace"
            }
        )
    ));
}
