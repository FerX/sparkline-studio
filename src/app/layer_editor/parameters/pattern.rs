//! Compact tile gallery, shared with the geometry used by Fill.
use super::{egui, form_controls, tr};
use crate::fill::pattern::{Motif, Tile};

fn swatch(ui: &mut egui::Ui, motif: Motif, selected: bool, width: f32) -> egui::Response {
    let label = tr(ui.ctx(), motif.label());
    let response = ui.add_sized([width, 46.], egui::Button::new("").selected(selected));
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            &label,
        )
    });
    let rect = egui::Rect::from_center_size(response.rect.center(), egui::Vec2::splat(30.));
    let ink = if selected {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().text_color()
    };
    for line in motif.strokes() {
        let points = line
            .into_iter()
            .map(|[x, y]| rect.min + egui::vec2(x as f32 * rect.width(), y as f32 * rect.height()))
            .collect();
        ui.painter()
            .add(egui::Shape::line(points, egui::Stroke::new(1.45, ink)));
    }
    form_controls::describe_button(response, label)
}

pub(super) fn palette(ui: &mut egui::Ui, tile: &mut Tile) -> bool {
    ui.separator();
    let pick = ui
        .horizontal_wrapped(|ui| {
            ui.strong(tr(ui.ctx(), "motif.method"));
            if let Some(svg) = &tile.svg {
                ui.label(format!(
                    "{} · {}",
                    tr(ui.ctx(), "motif.embedded"),
                    svg.len_ops()
                ));
            } else {
                ui.label(tr(ui.ctx(), tile.motif.label()));
            }
            ui.button(tr(ui.ctx(), "motif.import"))
                .on_hover_text(tr(ui.ctx(), "motif.requirements"))
                .clicked()
        })
        .inner;
    let count = if ui.available_width() >= 12. * 54. {
        12
    } else if ui.available_width() >= 6. * 48. {
        6
    } else {
        4
    };
    let gap = 5.;
    let width = ((ui.available_width() + gap) / count as f32 - gap).floor();
    for row in Motif::ALL.chunks(count) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &motif in row {
                if swatch(ui, motif, tile.svg.is_none() && motif == tile.motif, width).clicked() {
                    tile.motif = motif;
                    tile.svg = None;
                }
            }
        });
    }
    pick
}
