//! Revision-scoped visual evidence. Raster coordinates never replace source geometry.
use super::{chat::SceneRead, image_attachment::ImageAttachment};
use crate::document::{ArtworkLocation, Document, Geometry};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Observation {
    pub image: ImageAttachment,
    pub metadata: Value,
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Document observation cancelled".into())
    } else {
        Ok(())
    }
}

pub fn capture(
    document: &Document,
    revision: u64,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Observation, String> {
    request.validate()?;
    check(cancel)?;
    let target = request.target.clone().unwrap_or_default();
    if target.group_id.is_some()
        || target.layer_id.is_some()
        || target.name_contains.is_some()
        || target.source_kind.is_some()
        || target.visible.is_some()
    {
        return Err("Visual preview accepts object_ids and location only; use artwork reads to resolve other filters".into());
    }
    let mut owner = target.location;
    for id in &target.object_ids {
        let object = document
            .objects
            .iter()
            .find(|o| o.id == *id)
            .ok_or("Visual preview target no longer exists")?;
        if owner.is_some_and(|location| location != object.location) {
            return Err("Visual preview targets must share one Page or Unplaced owner".into());
        }
        owner = Some(object.location);
    }
    let owner = owner.unwrap_or(ArtworkLocation::Page(document.active_page));
    if document.location_job(owner).is_none() {
        return Err("Visual preview owner no longer exists".into());
    }
    let objects: Vec<_> = document
        .objects
        .iter()
        .filter(|o| {
            o.location == owner
                && (target.object_ids.is_empty() || target.object_ids.contains(&o.id))
        })
        .collect();
    let visible: Vec<_> = objects
        .iter()
        .copied()
        .filter(|o| document.artwork_visible(o))
        .collect();
    let mut pixels = 0u64;
    let mut elements = 0usize;
    for object in &visible {
        check(cancel)?;
        if let Geometry::Image { width, height, .. } = &object.geometry {
            pixels = pixels.saturating_add(u64::from(*width) * u64::from(*height));
        } else if let Geometry::Path { ops } = &object.geometry {
            elements = elements.saturating_add(ops.len());
        } else {
            elements = elements.saturating_add(object.path().elements().len());
        }
        if pixels > 16_000_000 || elements > 250_000 {
            return Err(
                "Visual preview exceeds render resources; request a smaller explicit target set"
                    .into(),
            );
        }
    }
    let fitted = !target.object_ids.is_empty() || owner.page_id().is_none();
    let bounds = if fitted {
        let mut bounds = visible
            .first()
            .ok_or("Visual preview has no visible target artwork")?
            .bounds();
        for object in &visible {
            bounds = bounds.union(object.bounds());
        }
        let margin = (bounds.width().max(bounds.height()) * 0.04).max(1.);
        bounds.inflate(margin, margin)
    } else {
        let page = document
            .pages
            .iter()
            .find(|p| Some(p.id) == owner.page_id())
            .ok_or("Visual preview Page is missing")?;
        kurbo::Rect::new(0., 0., page.size[0], page.size[1])
    };
    let [x, y, w, h] = [bounds.x0, bounds.y0, bounds.width(), bounds.height()];
    if ![x, y, w, h].iter().all(|v| v.is_finite()) || w <= 0. || h <= 0. {
        return Err("Visual preview has invalid source bounds".into());
    }
    let scale = 1536. / w.max(h);
    let width = (w * scale).ceil().clamp(1., 1536.) as u32;
    let height = (h * scale).ceil().clamp(1., 1536.) as u32;
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"{x} {y} {w} {h}\" preserveAspectRatio=\"none\">");
    for object in &visible {
        check(cancel)?;
        svg.push_str(&crate::svg_io::observation_object_svg(object));
        if svg.len() > 16 * 1024 * 1024 {
            return Err("Visual preview SVG exceeds 16 MiB; request a smaller target set".into());
        }
    }
    svg.push_str("</svg>");
    check(cancel)?;
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())
        .map_err(|e| format!("Visual preview SVG failed: {e}"))?;
    check(cancel)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or("Visual preview pixel allocation failed")?;
    pixmap.fill(resvg::tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    check(cancel)?;
    let bytes = pixmap
        .encode_png()
        .map_err(|_| "Visual preview PNG encoding failed")?;
    let image = ImageAttachment::admit("document-observation.png", bytes, cancel)?;
    let rows: Vec<_> = objects.iter().skip(request.offset).take(request.limit).map(|object| {
        let b=object.bounds();
        json!({"id":object.id,"name":object.name,"bounds_mm":[b.x0,b.y0,b.x1,b.y1],"visible":document.artwork_visible(object),
            "outside_view": b.x0<bounds.x0 || b.y0<bounds.y0 || b.x1>bounds.x1 || b.y1>bounds.y1})
    }).collect();
    let next = request.offset.saturating_add(rows.len());
    let metadata = json!({"image":image.descriptor(),"revision":revision,"location":owner,
        "viewbox_mm":[x,y,w,h],"size_px":[width,height],"mm_per_pixel":[w/f64::from(width),h/f64::from(height)],
        "coordinate_mapping":"owner x = viewbox.x + pixel.x * mm_per_pixel.x; owner y = viewbox.y + pixel.y * mm_per_pixel.y",
        "rendered_objects":visible.len(),"total":objects.len(),"offset":request.offset,"items":rows,
        "next_offset":if next<objects.len(){Some(next)}else{None},"fitted":fitted,
        "semantics":"Visual source rendering on white, no UI/grid/selection overlays. Visible reference-only artwork included. Outside-view artwork is clipped. Raster pixels are not measurement evidence; use source f64 bounds/measurements and canonical edits. Request a fresh visual_preview after each changed revision."});
    Ok(Observation { image, metadata })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::{application::query::ArtworkQuery, chat::ReadFamily};
    fn request() -> SceneRead {
        SceneRead {
            family: ReadFamily::VisualPreview,
            limit: 1,
            ..Default::default()
        }
    }
    #[test]
    fn chat_observation_preserves_document_and_correlates_pixels() {
        let mut doc = Document::demo();
        doc.objects[0].processing_policy = crate::document::ArtworkProcessingPolicy::ReferenceOnly;
        let before = doc.clone();
        let observation = capture(&doc, 7, &request(), &AtomicBool::new(false)).unwrap();
        assert_eq!(doc, before);
        assert_eq!(observation.metadata["revision"], 7);
        assert_eq!(observation.metadata["items"].as_array().unwrap().len(), 1);
        assert_eq!(observation.metadata["total"], doc.objects.len());
        assert!(observation.metadata["next_offset"].is_number());
        let pixels = image::load_from_memory(observation.image.bytes())
            .unwrap()
            .to_rgba8();
        assert_eq!(pixels.width(), 1536);
        assert!(pixels.pixels().all(|p| p[3] == 255));
        assert!(pixels.pixels().any(|p| p.0 != [255, 255, 255, 255]));
        assert!(crate::svg_io::object_svg(&doc.objects[0]).is_empty());
        assert!(!crate::svg_io::observation_object_svg(&doc.objects[0]).is_empty());
    }
    #[test]
    fn chat_observation_fits_transforms_and_rejects_invalid_targets() {
        let mut doc = Document::demo();
        doc.objects[0].placement.matrix = [1., 0., 0., 1., 4., -3.];
        let mut req = request();
        req.target = Some(ArtworkQuery {
            object_ids: vec![doc.objects[0].id],
            ..Default::default()
        });
        let observation = capture(&doc, 8, &req, &AtomicBool::new(false)).unwrap();
        let b = doc.objects[0].bounds();
        assert_eq!(
            observation.metadata["items"][0]["bounds_mm"],
            json!([b.x0, b.y0, b.x1, b.y1])
        );
        assert_eq!(observation.metadata["fitted"], true);
        doc.objects[0].visible = false;
        assert!(capture(&doc, 8, &req, &AtomicBool::new(false))
            .err()
            .unwrap()
            .contains("visible"));
    }
    #[test]
    fn chat_observation_cancellation_and_unsupported_filter_are_explicit() {
        let doc = Document::demo();
        assert!(capture(&doc, 0, &request(), &AtomicBool::new(true)).is_err());
        let mut req = request();
        req.target = Some(ArtworkQuery {
            name_contains: Some("example".into()),
            ..Default::default()
        });
        assert!(capture(&doc, 0, &req, &AtomicBool::new(false)).is_err());
        req.target = Some(ArtworkQuery {
            object_ids: vec![u64::MAX],
            ..Default::default()
        });
        assert!(capture(&doc, 0, &req, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn chat_observation_raster_pixels_and_resource_refusal() {
        let mut doc = Document::default();
        doc.add(
            "Red raster",
            Geometry::Image {
                width: 2,
                height: 1,
                rgba: std::sync::Arc::new(vec![255, 0, 0, 255, 255, 0, 0, 255]),
            },
            [10., 10.],
            [20., 20.],
        );
        let req = SceneRead {
            target: Some(ArtworkQuery {
                object_ids: vec![doc.objects[0].id],
                ..Default::default()
            }),
            ..request()
        };
        let observation = capture(&doc, 0, &req, &AtomicBool::new(false)).unwrap();
        let pixels = image::load_from_memory(observation.image.bytes())
            .unwrap()
            .to_rgba8();
        // A stretched square must remain red near its top, not aspect-fit into a band.
        assert_eq!(pixels.get_pixel(768, 250).0, [255, 0, 0, 255]);
        assert_eq!(pixels.get_pixel(768, 768).0, [255, 0, 0, 255]);
        doc.objects[0].geometry = Geometry::Path {
            ops: std::iter::once(crate::document::Op::M([0., 0.]))
                .chain(std::iter::repeat_n(
                    crate::document::Op::L([1., 1.]),
                    250_000,
                ))
                .collect(),
        };
        assert!(capture(&doc, 0, &req, &AtomicBool::new(false))
            .err()
            .unwrap()
            .contains("resources"));
    }
    #[test]
    fn chat_observation_rejects_mixed_owner_and_keeps_hidden_metadata() {
        let mut doc = Document::demo();
        doc.objects[1].location = ArtworkLocation::Unplaced {
            unplaced_job: doc.jobs[0].id,
        };
        let req = SceneRead {
            target: Some(ArtworkQuery {
                object_ids: vec![doc.objects[0].id, doc.objects[1].id],
                ..Default::default()
            }),
            ..request()
        };
        assert!(capture(&doc, 0, &req, &AtomicBool::new(false))
            .err()
            .unwrap()
            .contains("share one"));
        doc.objects[0].visible = false;
        let result = capture(&doc, 0, &request(), &AtomicBool::new(false)).unwrap();
        assert_eq!(result.metadata["items"][0]["visible"], false);
        assert_eq!(result.metadata["rendered_objects"], doc.objects.len() - 2);
    }
}
