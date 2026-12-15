//! Associative annotations. The document stores preferences, never derived geometry.
use super::*;
use crate::{cad::Dimensions, commands::cad, document::Object};

pub(super) struct Edit {
    id: u64,
    saved: Option<Dimensions>,
    draft: Dimensions,
    available: Dimensions,
    outdated: bool,
    needs_save: bool,
}

impl Edit {
    pub(super) fn new(doc: &Document, id: u64) -> Option<Self> {
        let o = cad::dimension_target(doc, id)?;
        let saved = o.drafting.dimensions;
        let draft = cad::compatible_dimensions(o, saved.unwrap_or_default());
        let available = cad::compatible_dimensions(
            o,
            Dimensions {
                width: true,
                height: true,
                length: true,
                radius: true,
                diameter: true,
                angle: true,
                ..Default::default()
            },
        );
        Some(Self {
            id,
            saved,
            draft,
            available,
            outdated: saved.is_some_and(|d| d != draft),
            needs_save: doc.version < crate::document::DRAFTING_VERSION,
        })
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui) -> Option<(u64, Option<Dimensions>)> {
        let ctx = ui.ctx().clone();
        ui.separator();
        ui.label(typography::emphasis(ui, text(&ctx, "cad.dimensions")));
        if self.needs_save {
            ui.label(text(&ctx, "cad.dimensions_legacy"));
            return None;
        }
        if self.outdated {
            ui.label(text(&ctx, "cad.dimensions_outdated"));
        }
        let d = &mut self.draft;
        ui.horizontal_wrapped(|ui| {
            if self.available.width {
                ui.checkbox(&mut d.width, text(&ctx, "common.width"));
            }
            if self.available.height {
                ui.checkbox(&mut d.height, text(&ctx, "common.height"));
            }
        });
        if self.available.radius {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut d.diameter, text(&ctx, "cad.diameter"))
                    .changed()
                    && d.diameter
                {
                    d.radius = false
                }
                if ui
                    .checkbox(&mut d.radius, text(&ctx, "cad.radius"))
                    .changed()
                    && d.radius
                {
                    d.diameter = false
                }
            });
        }
        if self.available.angle {
            ui.horizontal_wrapped(|ui| {
                if self.available.length {
                    ui.checkbox(&mut d.length, text(&ctx, "cad.length"));
                }
                ui.checkbox(&mut d.angle, text(&ctx, "measure.angle"));
            });
        }
        cad_tools::field(ui, "cad.offset", &mut d.offset_mm, " mm");
        ui.checkbox(&mut d.reverse, text(&ctx, "cad.flip_dimensions"));
        let mut update = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    d.valid() && Some(*d) != self.saved,
                    egui::Button::new(text(&ctx, "cad.save_dimensions")),
                )
                .clicked()
            {
                update = Some((self.id, Some(*d)));
            }
            if self.saved.is_some() && ui.button(text(&ctx, "cad.remove_dimensions")).clicked() {
                update = Some((self.id, None));
            }
        });
        ui.weak(text(&ctx, "cad.dimensions_hint"));
        update
    }
}

impl Studio {
    pub(super) fn commit_dimensions(&mut self, id: u64, draft: Option<Dimensions>) {
        let before = self.doc.clone();
        let result = cad::set_dimensions(&mut self.doc, id, draft);
        self.finish_document_action(before, result);
    }

    pub(in crate::app) fn paint_object_dimensions(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        o: &Object,
        bounds: kurbo::Rect,
        origin: [f64; 2],
    ) {
        let preview = self
            .measure_editor
            .as_ref()
            .filter(|e| e.mode == MeasureMode::Object && e.source_revision == self.revision)
            .and_then(|e| e.dimensions.as_ref())
            .filter(|e| e.id == o.id);
        let Some(d) = preview
            .map(|e| e.draft)
            .or(o.drafting.dimensions)
            .filter(|d| d.valid())
        else {
            return;
        };
        let Some(page) = o
            .location
            .page_id()
            .and_then(|id| self.doc.pages.iter().find(|p| p.id == id))
        else {
            return;
        };
        let screen =
            |p: Point| self.workspace_screen(p + kurbo::Vec2::new(origin[0], origin[1]), rect);
        let paper = Rect::from_two_pos(
            screen(Point::ORIGIN),
            screen(Point::new(page.size[0], page.size[1])),
        );
        let pen = painter.with_clip_rect(paper);
        let ink = pen.ctx().style().visuals.hyperlink_color;
        let offset = d.offset_mm as f32 * self.zoom * if d.reverse { -1. } else { 1. };
        let label = |v| format!("{} mm", format_measurement(pen.ctx(), v));
        let tl = screen(bounds.origin());
        let br = screen(Point::new(bounds.x1, bounds.y1));
        let line = (d.length || d.angle).then(|| o.single_line()).flatten();
        let same_width = d.width && line.is_some() && bounds.height() <= crate::cad::EPS;
        let same_height = d.height && line.is_some() && bounds.width() <= crate::cad::EPS;
        if d.width && !same_width && bounds.width() > crate::cad::EPS {
            let y = if d.reverse { br.y } else { tl.y };
            dimension_line(
                &pen,
                paper,
                [egui::pos2(tl.x, y), egui::pos2(br.x, y)],
                Vec2::new(0., -offset),
                label(bounds.width()),
            );
        }
        if d.height && !same_height && bounds.height() > crate::cad::EPS {
            let x = if d.reverse { br.x } else { tl.x };
            dimension_line(
                &pen,
                paper,
                [egui::pos2(x, br.y), egui::pos2(x, tl.y)],
                Vec2::new(-offset, 0.),
                label(bounds.height()),
            );
        }
        if let Some(line) = line {
            let a = screen(line.p0);
            let b = screen(line.p1);
            let v = line.p1 - line.p0;
            let mut values = Vec::new();
            if d.length || same_width || same_height {
                values.push(label(v.hypot()))
            }
            if d.angle {
                let degrees = (-v.angle().to_degrees()).rem_euclid(180.);
                values.push(format!("{}°", format_measurement(pen.ctx(), degrees.abs())));
            }
            let shift = if same_width {
                Vec2::new(0., -offset)
            } else if same_height {
                Vec2::new(-offset, 0.)
            } else {
                -(b - a).normalized().rot90() * offset
            };
            dimension_line(&pen, paper, [a, b], shift, values.join("  ·  "));
        }
        if d.radius || d.diameter || d.angle {
            if let Some(circle) = cad::circular(o).filter(|r| r.valid()) {
                let mut values = Vec::new();
                if d.diameter {
                    values.push(format!("Ø {}", label(2. * circle.radius)))
                }
                if d.radius {
                    values.push(format!("R {}", label(circle.radius)))
                }
                if d.angle && !circle.full() {
                    values.push(format!(
                        "{}°",
                        format_measurement(pen.ctx(), circle.sweep.to_degrees().abs())
                    ));
                }
                if values.is_empty() {
                    return;
                }
                let c = screen(circle.center);
                let label = values.join("  ·  ");
                let font = egui::TextStyle::Small.resolve(&pen.ctx().style());
                let size = pen.layout_no_wrap(label.clone(), font, ink).size() + Vec2::new(10., 6.);
                let (on, end) = radial_leader(
                    paper,
                    size,
                    c,
                    |t| screen(circle.at(t)),
                    circle.full(),
                    d.reverse,
                    offset.abs(),
                );
                let start = if d.diameter { c - (on - c) } else { c };
                pen.line_segment([start, end], Stroke::new(1., ink));
                pen.circle_filled(on, 2.5, ink);
                paint_dimension(&pen, end, 0., label, ink);
            }
        }
    }
}

fn radial_leader(
    paper: Rect,
    label_size: Vec2,
    center: Pos2,
    on_curve: impl Fn(f64) -> Pos2,
    full: bool,
    reverse: bool,
    distance: f32,
) -> (Pos2, Pos2) {
    let fractions = if full {
        [0.875, 0.625, 0.125, 0.375]
    } else {
        [0.25, 0.5, 0.125, 0.75]
    };
    let mut best = None;
    for t in fractions {
        let t = if !reverse {
            t
        } else if full {
            (t + 0.5) % 1.
        } else {
            1. - t
        };
        let on = on_curve(t);
        let end = on + (on - center).normalized() * distance;
        let box_rect = Rect::from_center_size(end, label_size);
        if paper.contains_rect(box_rect) {
            return (on, end);
        }
        let area = paper.intersect(box_rect);
        let score = area.width().max(0.) * area.height().max(0.);
        if best.is_none_or(|(s, _, _)| score > s) {
            best = Some((score, on, end));
        }
    }
    let (_, on, end) = best.expect("four candidate leaders");
    let safe = paper.shrink2(label_size * 0.5);
    (
        on,
        if safe.is_positive() {
            safe.clamp(end)
        } else {
            end
        },
    )
}

fn dimension_line(pen: &egui::Painter, paper: Rect, [a, b]: [Pos2; 2], shift: Vec2, label: String) {
    let ink = pen.ctx().style().visuals.hyperlink_color;
    let along = (b - a).normalized();
    let center = a.lerp(b, 0.5);
    let valid = paper.shrink(12.);
    let shift = if !valid.contains(center + shift) && valid.contains(center - shift) {
        -shift
    } else {
        shift
    };
    let normal = shift.normalized();
    let tick = (along + normal) * 3.;
    for endpoint in [a, b] {
        let end = endpoint + shift;
        pen.line_segment(
            [endpoint + normal * 2., end + normal * 4.],
            Stroke::new(1., ink.gamma_multiply(0.7)),
        );
        pen.line_segment([end - tick, end + tick], Stroke::new(1.5, ink));
    }
    pen.line_segment([a + shift, b + shift], Stroke::new(1., ink));
    let direction = if along.x < 0. || (along.x == 0. && along.y > 0.) {
        -along
    } else {
        along
    };
    paint_dimension(pen, center + shift, direction.angle(), label, ink);
}

#[cfg(test)]
mod tests;
