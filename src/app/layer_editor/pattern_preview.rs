//! Inspect one draft stage independently of the committed sheet and machine plan.
use super::{parameters, tr, LayerDraft, LayerEditor, ProcessingStage};
use crate::{
    app::{
        fill_source::{Vector, MAX_ELEMENTS},
        form_controls,
        pattern_view::{self, Lines, Result, LIMIT},
        preview_workers::Latest,
    },
    document::{Document, LayerId, PageId, StageId},
    fill::FillSettings,
};
use eframe::egui::{self, Stroke, Vec2};
use kurbo::{Point, Rect, Shape};
use std::sync::{atomic::AtomicBool, Arc};

#[cfg(test)]
mod tests;

struct Drawing {
    bounds: Rect,
    outlines: Lines,
    strokes: Lines,
    sample: bool,
}

fn render(
    objects: Result<Vec<Vector>>,
    fill: &FillSettings,
    cancel: &AtomicBool,
) -> Result<Drawing> {
    let objects = objects?;
    let sample = objects.is_empty();
    let paths = if sample {
        vec![Rect::new(0., 0., 60., 40.).to_path(0.01)]
    } else {
        pattern_view::paths(objects, cancel)?
    };
    let mut budget = MAX_ELEMENTS;
    let strokes = Lines::generate(&paths, fill, &mut budget, cancel)?;
    let (bounds, outlines) = Lines::outlines(&paths, cancel)?;
    Ok(Drawing {
        bounds,
        outlines,
        strokes,
        sample,
    })
}

fn snapshot(doc: Option<&Document>, layer: LayerId) -> Result<Vec<Vector>> {
    let mut objects = Vec::new();
    let mut budget = MAX_ELEMENTS;
    if let Some(doc) = doc {
        for object in doc.active_objects().filter(|o| o.layer_id == layer) {
            if let Some(v) = Vector::capture(object, &mut budget).map_err(|_| LIMIT)? {
                objects.push(v);
            }
        }
    }
    Ok(objects)
}

#[derive(Default)]
pub(super) struct Preview {
    // LayerEditor is already scoped to a single immutable document revision.
    owner: Option<(Option<PageId>, LayerId, StageId)>,
    color: [u8; 3],
    spec: Option<FillSettings>,
    generation: u64,
    worker: Latest<u64, Arc<Result<Drawing>>>,
    current: Option<Arc<Result<Drawing>>>,
    pub(super) expanded: bool,
    zoom: f32,
    pan: Vec2,
}

impl Preview {
    fn fit(&mut self) {
        self.zoom = 1.;
        self.pan = Vec2::ZERO;
    }

    pub(super) fn prepare(
        &mut self,
        ctx: &egui::Context,
        doc: Option<&Document>,
        draft: &LayerDraft,
    ) {
        let Some(stage) = draft
            .stages
            .get(draft.selected_stage)
            .filter(|s| pattern_view::patterned(&s.recipe))
        else {
            self.worker.retire();
            self.current = None;
            self.spec = None;
            self.owner = None;
            self.expanded = false;
            return;
        };
        self.color = draft.layer.color;
        let owner = Some((doc.map(|d| d.active_page), draft.layer.id, stage.id));
        if self.owner != owner || self.spec.as_ref() != Some(&stage.recipe.fill) {
            if self.owner != owner {
                self.fit();
            }
            self.owner = owner;
            self.spec = Some(stage.recipe.fill.clone());
            self.generation = self.generation.wrapping_add(1);
        }
        self.current = self
            .worker
            .ask_lazy(self.generation, ctx, || {
                let objects = snapshot(doc, draft.layer.id);
                let fill = stage.recipe.fill.clone();
                move |cancel| Some(Arc::new(render(objects, &fill, cancel)))
            })
            .cloned();
    }

    fn matches(&self, stage: &ProcessingStage) -> bool {
        self.owner.is_some_and(|(_, _, id)| id == stage.id)
            && self.spec.as_ref() == Some(&stage.recipe.fill)
    }

    pub(super) fn inline(
        &mut self,
        ui: &mut egui::Ui,
        stage: &ProcessingStage,
        available: f32,
    ) -> bool {
        let height = (available - 2.).clamp(74., 238.);
        self.panel(ui, stage, Vec2::new(ui.available_width(), height), false)
    }

    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        stage: &ProcessingStage,
        size: Vec2,
        interactive: bool,
    ) -> bool {
        let sense = if interactive {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let (rect, response) = ui.allocate_exact_size(size, sense);
        #[cfg(test)]
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new("motif-view-rect"), rect));
        let painter = ui.painter_at(rect);
        let bg = ui.visuals().extreme_bg_color;
        painter.rect_filled(rect, 4., bg);
        painter.rect_stroke(
            rect,
            4.,
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let ink = ui.visuals().text_color();
        let body = egui::TextStyle::Body.resolve(ui.style());
        let current = if self.matches(stage) {
            self.current.as_deref()
        } else {
            // A field or a tab changed during this frame.
            ui.ctx().request_repaint();
            None
        };
        let Some(Ok(drawing)) = current else {
            let (key, color) = match current {
                Some(Err(key)) => (*key, ui.visuals().warn_fg_color),
                _ => ("motif.view_busy", ink),
            };
            let galley = painter.layout(
                tr(ui.ctx(), key),
                body,
                color,
                (rect.width() - 24.).max(40.),
            );
            painter.galley(rect.center() - galley.size() * 0.5, galley, color);
            return false;
        };
        let label = if drawing.sample {
            "motif.view_sample"
        } else {
            "motif.view_page"
        };
        let label = tr(ui.ctx(), label);
        let text = egui::TextStyle::Small.resolve(ui.style());
        let bounds = drawing.bounds;
        let width = bounds.width() as f32;
        let height = bounds.height() as f32;
        let mut frame = rect.shrink(10.);
        let caption = painter.layout_no_wrap(label, text.clone(), ui.visuals().weak_text_color());
        if (frame.width() - frame.height() * width / height) * 0.5 < caption.size().x + 8.
            || interactive
        {
            frame.min.y += caption.size().y + 6.;
        }
        if !frame.is_positive() {
            return false;
        }
        if interactive {
            if response.double_clicked() {
                self.zoom = 1.;
                self.pan = Vec2::ZERO;
            }
            if response.hovered() {
                let (scroll, pointer) = ui.input(|i| (i.raw_scroll_delta.y, i.pointer.hover_pos()));
                let next = (self.zoom * (scroll * 0.006).exp()).clamp(1., 64.);
                let anchor = pointer.unwrap_or(frame.center()) - frame.center();
                self.pan = anchor - (anchor - self.pan) * (next / self.zoom);
                self.zoom = next;
            }
            self.pan += response.drag_delta();
        }
        let zoom = if interactive { self.zoom } else { 1. };
        let scale = (frame.width() / width).min(frame.height() / height) * zoom;
        let mut center = frame.center();
        if interactive {
            let limit = ((Vec2::new(width, height) * scale - frame.size()) * 0.5).max(Vec2::ZERO);
            self.pan = self.pan.clamp(-limit, limit);
            center += self.pan;
        }
        let project = |p: Point| {
            let delta = p - bounds.center();
            center + egui::vec2(delta.x as f32, delta.y as f32) * scale
        };
        let clipped = painter.with_clip_rect(painter.clip_rect().intersect(frame.expand(2.)));
        drawing.strokes.paint(
            &clipped,
            project,
            Stroke::new(1.05, pattern_view::ink(self.color, bg)),
        );
        drawing
            .outlines
            .paint(&clipped, project, Stroke::new(1.25, ink));
        painter.galley(rect.min + egui::vec2(10., 7.), caption, ink);
        if interactive {
            painter.text(
                rect.right_top() + egui::vec2(-10., 7.),
                egui::Align2::RIGHT_TOP,
                format!("{zoom:.1}×"),
                text,
                ink,
            );
            response.on_hover_cursor(if zoom > 1. {
                egui::CursorIcon::Grab
            } else {
                egui::CursorIcon::Default
            });
            false
        } else {
            response
                .on_hover_text(tr(ui.ctx(), "motif.enlarge"))
                .on_hover_cursor(egui::CursorIcon::ZoomIn)
                .clicked()
        }
    }
}

impl LayerEditor {
    pub(in crate::app) fn open_pattern_preview(&mut self) -> bool {
        if self.tile_owner().is_none() {
            return false;
        }
        self.pattern_preview.expanded = true;
        self.pattern_preview.fit();
        true
    }

    pub(super) fn show_pattern_preview(&mut self, ctx: &egui::Context) {
        let title = tr(ctx, "motif.view_title");
        let draft = &mut self.drafts[self.selected];
        let stage = &mut draft.stages[draft.selected_stage];
        let preview = &mut self.pattern_preview;
        let mut action = parameters::TileAction::None;
        let mut close = false;
        let size = (ctx.screen_rect().size() - egui::vec2(72., 76.))
            .min(egui::vec2(1180., 740.))
            .max(egui::vec2(100., 180.));
        let dialog =
            form_controls::named_dialog(ctx, egui::Id::new("expanded-pattern"), &title, |ui| {
                ui.set_width(size.x);
                ui.horizontal(|ui| {
                    ui.heading(&title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = ui
                            .add_sized(
                                [144., form_controls::ACTION_HEIGHT],
                                egui::Button::new(tr(ctx, "motif.view_back")),
                            )
                            .clicked();
                    });
                });
                ui.separator();
                let height = (size.y - 64.).max(100.);
                let mut controls =
                    |ui: &mut egui::Ui, preview: &mut Preview, stage: &mut ProcessingStage| {
                        ui.strong(&draft.layer.name);
                        action = parameters::expanded_pattern_controls(ui, &mut stage.recipe);
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button(tr(ctx, "motif.view_fit")).clicked() {
                                preview.fit();
                            }
                            ui.small(tr(ctx, "motif.view_hint"));
                        });
                    };
                if size.x >= 620. {
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(322., height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(322.);
                                egui::ScrollArea::vertical()
                                    .max_height(height)
                                    .show(ui, |ui| controls(ui, preview, stage));
                            },
                        );
                        preview.panel(ui, stage, egui::vec2(ui.available_width(), height), true);
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .max_height((height * 0.5 - 8.).max(40.))
                        .show(ui, |ui| controls(ui, preview, stage));
                    preview.panel(
                        ui,
                        stage,
                        egui::vec2(ui.available_width(), (height * 0.5).max(100.)),
                        true,
                    );
                }
            });
        if close || dialog.should_close() {
            preview.expanded = false;
            ctx.request_repaint();
        } else {
            self.tile_action(ctx, action);
        }
    }
}
