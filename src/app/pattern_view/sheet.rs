//! Committed layer fills, grouped independently for each page (even inactive ones).
use super::*;
use crate::{
    app::{localization::text as tr, preview_workers::Latest, Studio},
    document::{Document, LayerId, PageId},
    workspace_canvas::WorkspaceLayout,
};
use egui::{Color32, Stroke};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(in crate::app) struct SheetCache {
    worker: Latest<(u64, u64), Arc<Sheet>>,
}

struct Group {
    page: PageId,
    layer: LayerId,
    objects: Vec<Vector>,
    fills: Arc<Vec<FillSettings>>,
}

#[derive(Default)]
struct Sheet {
    drawings: Vec<(PageId, LayerId, Result<Vec<Lines>>)>,
    overflow: bool,
}

fn snapshot(doc: &Document) -> Result<Vec<Group>> {
    let mut sources = HashMap::new();
    for layer in doc
        .layers
        .iter()
        .filter(|l| l.view_enabled && l.is_processing_output())
    {
        let fills: Vec<_> = layer
            .program
            .stages()
            .iter()
            .filter(|s| s.enabled && s.recipe.power_percent > 0. && patterned(&s.recipe))
            .map(|s| s.recipe.fill.clone())
            .collect();
        if !fills.is_empty() {
            sources.insert(layer.id, Arc::new(fills));
        }
    }
    let mut budget = MAX_ELEMENTS;
    let mut groups = Vec::new();
    let mut indices = HashMap::new();
    for object in &doc.objects {
        let (Some(page), Some(fills)) = (object.location.page_id(), sources.get(&object.layer_id))
        else {
            continue;
        };
        let Some(vector) = Vector::capture(object, &mut budget).map_err(|_| LIMIT)? else {
            continue;
        };
        let index = *indices.entry((page, object.layer_id)).or_insert_with(|| {
            groups.push(Group {
                page,
                layer: object.layer_id,
                objects: Vec::new(),
                fills: Arc::clone(fills),
            });
            groups.len() - 1
        });
        groups[index].objects.push(vector);
    }
    Ok(groups)
}

fn render(groups: Result<Vec<Group>>, cancel: &AtomicBool) -> Option<Arc<Sheet>> {
    let mut sheet = Sheet::default();
    let mut budget = MAX_ELEMENTS;
    if let Ok(groups) = groups {
        for group in groups {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let drawing = paths(group.objects, cancel).and_then(|paths| {
                group
                    .fills
                    .iter()
                    .map(|fill| {
                        if budget == 0 {
                            return Err(LIMIT);
                        }
                        Lines::generate(&paths, fill, &mut budget, cancel)
                    })
                    .collect()
            });
            sheet.drawings.push((group.page, group.layer, drawing));
        }
    } else {
        sheet.overflow = true;
    }
    Some(Arc::new(sheet))
}

impl Studio {
    pub(in crate::app) fn paint_sheet_patterns(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        workspace: &WorkspaceLayout,
        paper: Color32,
    ) {
        if !self.doc.layers.iter().any(|l| {
            l.view_enabled
                && l.is_processing_output()
                && l.program
                    .stages()
                    .iter()
                    .any(|s| s.enabled && s.recipe.power_percent > 0. && patterned(&s.recipe))
        }) {
            self.sheet_patterns.worker.retire();
            return;
        }
        // Never paint a committed pattern on a transient, displaced contour.
        if self.canvas_drag_active()
            || self.transform_handle_drag_active()
            || self.continuous_edit_active()
            || self.move_editor.is_some()
            || self.node_editor.is_some()
            || self.text_editor.is_some()
            || (self.live_shape_current() && self.live_shapes.displayed_shape().is_some())
        {
            return;
        }
        let doc = &self.doc;
        let result = self
            .sheet_patterns
            .worker
            .ask_lazy((self.project_epoch, self.revision), ctx, || {
                let groups = snapshot(doc);
                move |cancel| render(groups, cancel)
            })
            .cloned();
        let mut message = None;
        if let Some(sheet) = result {
            if sheet.overflow {
                message = Some(LIMIT);
            }
            for (page, id, drawing) in &sheet.drawings {
                let Some(frame) = workspace.frame(*page).filter(|f| f.visible) else {
                    continue;
                };
                let Some(layer) = doc
                    .layer(*id)
                    .filter(|l| l.view_enabled && l.is_processing_output())
                else {
                    continue;
                };
                let Ok(stages) = drawing else {
                    message = Some("motif.sheet_unavailable");
                    continue;
                };
                let color = ink(layer.color, paper);
                let stroke = Stroke::new(
                    1.05,
                    if frame.active {
                        color
                    } else {
                        color.gamma_multiply(0.6)
                    },
                );
                let origin = kurbo::Vec2::new(frame.origin[0], frame.origin[1]);
                for stage in stages {
                    stage.paint(painter, |p| self.workspace_screen(p + origin, rect), stroke);
                }
            }
        } else {
            message = Some("motif.view_busy");
        }
        if let Some(key) = message {
            let galley = painter.layout(
                tr(ctx, key),
                egui::FontId::proportional(13.),
                ctx.style().visuals.text_color(),
                (rect.width() - 24.).max(40.),
            );
            let pos = rect.left_top() + egui::vec2(12., 12.);
            painter.rect_filled(
                egui::Rect::from_min_size(pos, galley.size()).expand(5.),
                3.,
                ctx.style().visuals.window_fill(),
            );
            painter.galley(pos, galley, Color32::WHITE);
        }
    }
}

#[test]
fn motif816_page_groups_visibility_assignment_and_cancellation() {
    use crate::document::{ArtworkProcessingPolicy, Geometry};
    let mut doc = super::tests::panel();
    let first = doc.active_page;
    let other = doc
        .add_page(doc.active_job, "Second", [125., 125.], [130., 0.])
        .unwrap();
    doc.set_active_page(other).unwrap();
    doc.add(
        "Same coordinates",
        Geometry::Rectangle,
        [10., 10.],
        [88., 60.],
    );
    let original = doc.clone();
    let groups = snapshot(&doc).unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!((groups[0].page, groups[1].page), (first, other));
    assert_eq!((groups[0].objects.len(), groups[1].objects.len()), (2, 1));
    let scene = render(Ok(groups), &AtomicBool::new(false)).unwrap();
    assert_eq!(scene.drawings.len(), 2);
    assert!(scene
        .drawings
        .iter()
        .all(|(_, _, r)| r.as_ref().is_ok_and(|v| v.len() == 1)));
    assert!(render(snapshot(&doc), &AtomicBool::new(true)).is_none());
    assert_eq!(doc, original);
    doc.layers[0].view_enabled = false;
    assert!(snapshot(&doc).unwrap().is_empty());
    doc.layers[0].view_enabled = true;
    doc.layers[0].enabled = false;
    assert!(snapshot(&doc).unwrap().is_empty());
    doc.layers[0].enabled = true;
    doc.objects[0].visible = false;
    doc.objects[1].processing_policy = ArtworkProcessingPolicy::ReferenceOnly;
    doc.objects[2].processing_assigned = false;
    assert!(snapshot(&doc).unwrap().is_empty());
}
