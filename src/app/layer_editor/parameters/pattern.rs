//! The button and the planner share the normalized vector tile.
use super::{egui, form_controls, tr, FieldAxis, TileAction};
use crate::fill::pattern::{Stroke, SvgTile, Tile};
use std::sync::{atomic::AtomicBool, Arc};

#[derive(Clone)]
struct Thumbnail {
    source: SvgTile,
    lines: Vec<Stroke>,
}

fn draw(ui: &egui::Ui, rect: egui::Rect, lines: &[Stroke]) {
    let ink = ui.visuals().text_color();
    for line in lines {
        let points = line
            .iter()
            .map(|&[x, y]| rect.min + egui::vec2(x as f32 * rect.width(), y as f32 * rect.height()))
            .collect();
        ui.painter()
            .add(egui::Shape::line(points, egui::Stroke::new(1.35, ink)));
    }
}

fn thumbnail(ui: &egui::Ui, rect: egui::Rect, tile: &Tile) {
    let Some(svg) = &tile.svg else {
        draw(ui, rect, &tile.motif.strokes());
        return;
    };
    // Only the active thumbnail is kept. Flatten at display precision once,
    // never at a scale-dependent toolpath tolerance while editing a field.
    let id = egui::Id::new("active-tile-thumbnail");
    let cached = ui.data(|d| d.get_temp::<Arc<Thumbnail>>(id));
    let thumb = cached.filter(|t| t.source == *svg).unwrap_or_else(|| {
        let lines = svg.strokes(1., &AtomicBool::new(false)).unwrap_or_default();
        let value = Arc::new(Thumbnail {
            source: svg.clone(),
            lines,
        });
        ui.data_mut(|d| d.insert_temp(id, value.clone()));
        value
    });
    if thumb.lines.is_empty() {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "!",
            egui::TextStyle::Button.resolve(ui.style()),
            ui.visuals().error_fg_color,
        );
    } else {
        draw(ui, rect, &thumb.lines);
    }
}

pub(super) fn picker(
    ui: &mut egui::Ui,
    tile: &Tile,
    axis: FieldAxis,
    expanded: bool,
) -> TileAction {
    ui.separator();
    let mut action = TileAction::None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = form_controls::ACTION_HEIGHT;
        axis.caption(ui, tr(ui.ctx(), "motif.drawing"));
        let name = if let Some(source) = &tile.symbol {
            source.title.clone()
        } else if tile.svg.is_some() {
            tr(ui.ctx(), "motif.custom")
        } else {
            tr(ui.ctx(), tile.motif.label())
        };
        let response = ui.add_sized(
            [axis.field(), form_controls::ACTION_HEIGHT],
            egui::Button::new(""),
        );
        let rect = response.rect;
        let ink = ui.style().interact(&response).text_color();
        thumbnail(
            ui,
            egui::Rect::from_center_size(
                rect.left_center() + egui::vec2(19., 0.),
                egui::Vec2::splat(22.),
            ),
            tile,
        );
        ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(rect.shrink2(egui::vec2(26., 0.))))
            .text(
                rect.left_center() + egui::vec2(38., 0.),
                egui::Align2::LEFT_CENTER,
                &name,
                egui::TextStyle::Button.resolve(ui.style()),
                ink,
            );
        for x in 0..3 {
            for y in 0..3 {
                let p = rect.right_center() + egui::vec2(-21. + 5. * x as f32, -5. + 5. * y as f32);
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(p, egui::Vec2::splat(3.2)),
                    0.5,
                    ink,
                );
            }
        }
        let mut hint = format!("{} · {}", name, tr(ui.ctx(), "motif.library"));
        if let Some(svg) = &tile.svg {
            hint.push_str(&format!(
                "\n{} {}",
                tr(ui.ctx(), "motif.embedded"),
                svg.len_ops()
            ));
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &name)
        });
        if response.on_hover_text(hint).clicked() {
            action = TileAction::Library;
        }
        if ui
            .button(tr(ui.ctx(), "motif.import"))
            .on_hover_text(tr(ui.ctx(), "motif.requirements"))
            .clicked()
        {
            action = TileAction::File;
        }
        if !expanded && ui.button(tr(ui.ctx(), "motif.enlarge")).clicked() {
            action = TileAction::Preview;
        }
        ui.small(tr(ui.ctx(), "motif.scale_hint"))
            .on_hover_text(tr(ui.ctx(), "motif.help"));
    });
    action
}

#[cfg(test)]
mod tests;
