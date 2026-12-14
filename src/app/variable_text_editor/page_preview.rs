//! Virtualized footprint viewport; summary/status belongs to the parent.
use super::*;
use crate::app::localization;

/// Asset-free presentation snapshot, bounded by the generation object budget.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Overview {
    page_size_mm: [f64; 2],
    grid: Option<(SeriesLayout, [f64; 2])>,
    pages: Vec<Vec<Footprint>>,
}
#[derive(Clone, Debug, PartialEq)]
struct Footprint {
    bounds: [f64; 4],
    translation_mm: [f64; 2],
    row_index: usize,
}
impl Overview {
    pub(super) fn prepare(
        items: &[PreparedItem],
        destinations: &[crate::variable_text::Destination],
        pages: &[Vec<usize>],
        layout: SeriesLayout,
    ) -> Self {
        let cell_size = items.iter().fold([0.0_f64; 2], |s, item| {
            [
                s[0].max(item.bounds[2] - item.bounds[0]),
                s[1].max(item.bounds[3] - item.bounds[1]),
            ]
        });
        Self {
            page_size_mm: layout.page_size_mm,
            grid: (layout.mode == DestinationMode::Matrix).then_some((layout, cell_size)),
            pages: pages
                .iter()
                .map(|page| {
                    page.iter()
                        .map(|&index| Footprint {
                            bounds: items[index].bounds,
                            translation_mm: destinations[index].translation_mm,
                            row_index: items[index].row_index,
                        })
                        .collect()
                })
                .collect(),
        }
    }
}

pub(super) fn show(ui: &mut egui::Ui, editor: &VariableTextEditor, height: f32) {
    let overview = editor
        .result
        .as_ref()
        .map(|batch| batch.overview.as_ref())
        .or(editor.last_page_preview.as_deref());
    let Some(batch) = overview else {
        ui.allocate_space(Vec2::new(ui.available_width(), height));
        return;
    };
    let tile_height =
        ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y + 205.;
    egui::ScrollArea::vertical()
        .id_salt("variable-page-preview")
        .max_height(height)
        .auto_shrink([false, false])
        .show_rows(ui, tile_height, batch.pages.len(), |ui, range| {
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::new("variable-visible-pages"), range.len())
            });
            for page in range {
                ui.push_id(page, |ui| {
                    ui.label(localization::text_with(
                        ui.ctx(),
                        "variable.page_number",
                        &[("number", (page + 1).to_string())],
                    ));
                    let (response, painter) = ui.allocate_painter(
                        Vec2::new(ui.available_width(), 205.),
                        egui::Sense::hover(),
                    );
                    let painter = painter.with_clip_rect(response.rect);
                    let size = batch.page_size_mm;
                    let scale = ((response.rect.width() - 16.) as f64 / size[0])
                        .min((response.rect.height() - 16.) as f64 / size[1]);
                    let paper = egui::Rect::from_center_size(
                        response.rect.center(),
                        Vec2::new((size[0] * scale) as f32, (size[1] * scale) as f32),
                    );
                    painter.rect_filled(paper, 0., Color32::WHITE);
                    painter.rect_stroke(
                        paper,
                        0.,
                        egui::Stroke::new(1., Color32::GRAY),
                        egui::StrokeKind::Inside,
                    );
                    if let Some((layout, cell)) = batch.grid {
                        let margin = layout.margin_mm;
                        let width = layout.columns as f64 * cell[0]
                            + layout.columns.saturating_sub(1) as f64 * layout.gap_mm[0];
                        let height = layout.rows as f64 * cell[1]
                            + layout.rows.saturating_sub(1) as f64 * layout.gap_mm[1];
                        let point = |x: f64, y: f64| {
                            paper.min + egui::vec2((x * scale) as f32, (y * scale) as f32)
                        };
                        for column in 0..layout.columns {
                            let x = margin + column as f64 * (cell[0] + layout.gap_mm[0]);
                            for x in [x, x + cell[0]] {
                                painter.line_segment(
                                    [point(x, margin), point(x, margin + height)],
                                    egui::Stroke::new(0.5, Color32::GRAY),
                                );
                            }
                        }
                        for row in 0..layout.rows {
                            let y = margin + row as f64 * (cell[1] + layout.gap_mm[1]);
                            for y in [y, y + cell[1]] {
                                painter.line_segment(
                                    [point(margin, y), point(margin + width, y)],
                                    egui::Stroke::new(0.5, Color32::GRAY),
                                );
                            }
                        }
                    }
                    for (index, item) in batch.pages[page].iter().enumerate() {
                        let rect =
                            footprint_rect(item.bounds, item.translation_mm, paper.min, scale);
                        painter.rect_stroke(
                            rect,
                            0.,
                            egui::Stroke::new(1., BLUE),
                            egui::StrokeKind::Inside,
                        );
                        ui.interact(
                            rect.intersect(response.rect),
                            ui.id().with(("variable-footprint", index)),
                            egui::Sense::hover(),
                        )
                        .on_hover_ui(|ui| {
                            ui.label(localization::text_with(
                                ui.ctx(),
                                "variable.row_number",
                                &[("number", item.row_index.to_string())],
                            ));
                            if let Some(row) = editor
                                .result
                                .as_ref()
                                .and(editor.dataset.as_ref())
                                .and_then(|data| data.rows.get(item.row_index.saturating_sub(1)))
                            {
                                for value in &row.values {
                                    ui.label(value.chars().take(256).collect::<String>());
                                }
                            }
                        });
                    }
                });
            }
        });
}

fn footprint_rect(
    bounds: [f64; 4],
    offset: [f64; 2],
    origin: egui::Pos2,
    scale: f64,
) -> egui::Rect {
    egui::Rect::from_min_max(
        origin
            + egui::vec2(
                ((bounds[0] + offset[0]) * scale) as f32,
                ((bounds[1] + offset[1]) * scale) as f32,
            ),
        origin
            + egui::vec2(
                ((bounds[2] + offset[0]) * scale) as f32,
                ((bounds[3] + offset[1]) * scale) as f32,
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn footprints_use_exact_prepared_translation_and_canvas_axis() {
        let rect = footprint_rect([10., 20., 40., 50.], [7., -5.], egui::pos2(100., 80.), 2.);
        assert_eq!(rect.min, egui::pos2(134., 110.));
        assert_eq!(rect.max, egui::pos2(194., 170.));
    }
}
