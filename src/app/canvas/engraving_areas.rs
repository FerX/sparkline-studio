//! Cached material masks for the active page. No toolpaths or document edits.
use super::*;
use crate::{
    app::preview_workers::Latest,
    document::{ArtworkProcessingPolicy, LayerMode},
    fill::{FillRule, FillSettings},
    placement::AffinePlacement,
};
use kurbo::{BezPath, PathEl};
use resvg::tiny_skia::{self, Paint, PathBuilder, Pixmap, Transform};
use std::cell::OnceCell;

const MAX_ELEMENTS: usize = 250_000;
const MAX_EDGE: f64 = 1536.;

#[derive(Default)]
pub(in crate::app) struct EngravingAreas {
    worker: Latest<(u64, u64, u64), Result<Option<Mask>, ()>>,
}

struct Vector {
    id: u64,
    geometry: Geometry,
    origin: [f64; 2],
    size: [f64; 2],
    placement: AffinePlacement,
}
struct Region {
    color: [u8; 3],
    fills: Vec<FillSettings>,
    objects: Vec<Vector>,
}

struct Mask {
    image: Arc<egui::ColorImage>,
    texture: OnceCell<egui::TextureHandle>,
    bounds: kurbo::Rect,
    objects: Arc<BTreeSet<u64>>,
}

fn snapshot(doc: &Document) -> Result<Vec<Region>, ()> {
    let mut budget = MAX_ELEMENTS;
    let mut regions = Vec::new();
    let mut indices = HashMap::new();
    for layer in doc
        .active_job_layers()
        .filter(|l| l.view_enabled && l.is_processing_output())
    {
        let fills: Vec<_> = layer
            .program
            .stages()
            .iter()
            .filter(|s| {
                s.enabled && s.recipe.mode == LayerMode::Fill && s.recipe.power_percent > 0.
            })
            .map(|s| s.recipe.fill.clone())
            .collect();
        if !fills.is_empty() {
            indices.insert(layer.id, regions.len());
            regions.push(Region {
                color: layer.color,
                fills,
                objects: Vec::new(),
            });
        }
    }
    for o in doc.active_objects() {
        let Some(&index) = indices.get(&o.layer_id) else {
            continue;
        };
        if !o.visible
            || !o.processing_assigned
            || o.is_no_go()
            || o.processing_policy == ArtworkProcessingPolicy::ReferenceOnly
            || matches!(o.geometry, Geometry::Image { .. })
        {
            continue;
        }
        budget = budget
            .checked_sub(match &o.geometry {
                Geometry::Path { ops } => ops.len().max(1),
                _ => 16,
            })
            .ok_or(())?;
        regions[index].objects.push(Vector {
            id: o.id,
            geometry: o.geometry.clone(),
            origin: o.origin,
            size: o.size,
            placement: o.placement,
        });
    }
    regions.retain(|region| !region.objects.is_empty());
    Ok(regions)
}

fn render(regions: Vec<Region>, cancel: &AtomicBool) -> Result<Option<Mask>, ()> {
    let mut objects = BTreeSet::new();
    let mut bounds: Option<kurbo::Rect> = None;
    let mut layers = Vec::new();
    let mut budget = MAX_ELEMENTS;
    for region in regions {
        let mut paths = Vec::new();
        for o in region.objects {
            if cancel.load(Ordering::Relaxed) {
                return Err(());
            }
            let path = o.placement.map_path(o.geometry.path(o.origin, o.size));
            budget = budget.checked_sub(path.elements().len()).ok_or(())?;
            let b = path.bounding_box();
            bounds = Some(bounds.map_or(b, |all| all.union(b)));
            objects.insert(o.id);
            paths.push(path);
        }
        let mut rules = Vec::new();
        for fill in &region.fills {
            let rule = crate::fill::display_rule(&paths, fill, cancel).map_err(|_| ())?;
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
        layers.push((region.color, paths, rules));
    }
    let Some(bounds) = bounds else {
        return Ok(None);
    };
    let scale = MAX_EDGE / bounds.width().max(bounds.height());
    if !scale.is_finite() || bounds.width() <= 0. || bounds.height() <= 0. {
        return Err(());
    }
    let [width, height] =
        [bounds.width(), bounds.height()].map(|mm| (mm * scale).ceil().clamp(1., MAX_EDGE) as u32);
    let mut pixmap = Pixmap::new(width, height).ok_or(())?;
    for ([r, g, b], paths, rules) in layers {
        if cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        let path = mask_path(&paths, bounds, width, height, cancel)?;
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, 105);
        for rule in rules {
            let rule = match rule {
                FillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
                FillRule::NonZero => tiny_skia::FillRule::Winding,
            };
            pixmap.fill_path(&path, &paint, rule, Transform::identity(), None);
        }
    }
    Ok(Some(Mask {
        image: Arc::new(egui::ColorImage::from_rgba_premultiplied(
            [width as usize, height as usize],
            pixmap.data(),
        )),
        texture: OnceCell::new(),
        bounds,
        objects: Arc::new(objects),
    }))
}

fn mask_path(
    paths: &[BezPath],
    b: kurbo::Rect,
    w: u32,
    h: u32,
    cancel: &AtomicBool,
) -> Result<tiny_skia::Path, ()> {
    let x = |p: Point| ((p.x - b.x0) / b.width() * f64::from(w)) as f32;
    let y = |p: Point| ((p.y - b.y0) / b.height() * f64::from(h)) as f32;
    let mut builder = PathBuilder::new();
    for p in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        for el in p.elements() {
            match *el {
                PathEl::MoveTo(a) => builder.move_to(x(a), y(a)),
                PathEl::LineTo(a) => builder.line_to(x(a), y(a)),
                PathEl::QuadTo(a, b) => builder.quad_to(x(a), y(a), x(b), y(b)),
                PathEl::CurveTo(a, b, c) => builder.cubic_to(x(a), y(a), x(b), y(b), x(c), y(c)),
                PathEl::ClosePath => builder.close(),
            }
        }
    }
    builder.finish().ok_or(())
}

impl Studio {
    pub(super) fn paint_engraving_areas(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: Rect,
        visible: bool,
    ) -> Option<Arc<BTreeSet<u64>>> {
        if !self.preferences.display.engraving_areas || !visible || self.editing_pool.is_some() {
            self.engraving_areas.worker.retire();
            return None;
        }
        if self.canvas_drag_active()
            || self.transform_handle_drag_active()
            || self.continuous_edit_active()
            || self.move_editor.is_some()
            || self.node_editor.is_some()
            || self.text_editor.is_some()
        {
            return None;
        }
        let key = (self.project_epoch, self.revision, self.doc.active_page);
        let doc = &self.doc;
        let result = self.engraving_areas.worker.ask_lazy(key, ctx, || {
            let regions = snapshot(doc);
            move |cancel| Some(regions.and_then(|regions| render(regions, cancel)))
        });
        let (key, color) = match result {
            Some(Ok(Some(mask))) => {
                let texture = mask.texture.get_or_init(|| {
                    ctx.load_texture(
                        "engraving-areas",
                        Arc::clone(&mask.image),
                        egui::TextureOptions::LINEAR,
                    )
                });
                let b = mask.bounds;
                let id = texture.id();
                let ids = Arc::clone(&mask.objects);
                let area = Rect::from_two_pos(
                    self.screen([b.x0, b.y0], rect),
                    self.screen([b.x1, b.y1], rect),
                );
                painter.image(
                    id,
                    area,
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                    Color32::WHITE,
                );
                return Some(ids);
            }
            Some(Ok(None)) => return None,
            Some(Err(())) => ("engraving_areas_failed", ctx.style().visuals.error_fg_color),
            None => ("engraving_areas_busy", ctx.style().visuals.text_color()),
        };
        let label = painter.layout(
            localization::text(ctx, key),
            FontId::proportional(13.),
            color,
            (rect.width() - 24.).max(40.),
        );
        let pos = rect.left_bottom() + egui::vec2(12., -12. - label.size().y);
        painter.rect_filled(
            Rect::from_min_size(pos, label.size()).expand(5.),
            3.,
            ctx.style().visuals.window_fill(),
        );
        painter.galley(pos, label, color);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fill::FillMethod;

    fn fixture(method: FillMethod, rule: FillRule) -> Document {
        let mut doc = Document::default();
        doc.layers[0]
            .update_primary_stage(|recipe| {
                recipe.mode = LayerMode::Fill;
                recipe.fill.method = method;
                recipe.fill.rule = rule;
            })
            .unwrap();
        doc.add("Outer", Geometry::Rectangle, [10., 10.], [40., 20.]);
        doc.add("Inner", Geometry::Rectangle, [25., 15.], [10., 10.]);
        doc
    }

    #[test]
    fn mask_matches_the_layer_rule_and_keeps_source_objects_unchanged() {
        for (method, rule, hole) in [
            (FillMethod::Scan, FillRule::EvenOdd, true),
            (FillMethod::Scan, FillRule::NonZero, false),
            (FillMethod::Offset, FillRule::EvenOdd, true),
            (FillMethod::Offset, FillRule::NonZero, true),
        ] {
            let doc = fixture(method, rule);
            let before = doc.clone();
            let mask = render(snapshot(&doc).unwrap(), &AtomicBool::new(false))
                .unwrap()
                .unwrap();
            let [w, h] = mask.image.size;
            assert_eq!(mask.objects.len(), 2);
            assert!(mask.image[(w / 8, h / 2)].a() > 0);
            assert_eq!(mask.image[(w / 2, h / 2)].a() == 0, hole);
            assert_eq!(doc, before);
        }
    }

    #[test]
    fn mask_ignores_hidden_and_inactive_layers_and_rejects_bad_topology_or_cancellation() {
        let mut doc = fixture(FillMethod::Offset, FillRule::EvenOdd);
        doc.layers[0].view_enabled = false;
        assert!(snapshot(&doc).unwrap().is_empty());
        doc.layers[0].view_enabled = true;
        doc.layers[0].enabled = false;
        assert!(snapshot(&doc).unwrap().is_empty());
        doc.layers[0].enabled = true;
        assert!(render(snapshot(&doc).unwrap(), &AtomicBool::new(true)).is_err());
        doc.objects[1].origin[0] = 10.;
        assert!(render(snapshot(&doc).unwrap(), &AtomicBool::new(false)).is_err());
        doc.objects[1].processing_assigned = false;
        assert_eq!(snapshot(&doc).unwrap()[0].objects.len(), 1);
        doc.objects[0].visible = false;
        assert!(snapshot(&doc).unwrap().is_empty());
    }
}
