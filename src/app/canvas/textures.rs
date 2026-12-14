//! Image and filled-path textures and their projected quad.
use crate::app::ArtworkTextures;
use crate::document::{Geometry, Object};
use crate::svg_io;
use eframe::egui::{self, Color32, Pos2};
use kurbo::Point;
use std::sync::Arc;

fn vector_texture_bounds(object: &Object) -> kurbo::Rect {
    let bounds = object.geometry.bounds([0., 0.], object.size);
    // SVG's default miter limit is four half-stroke widths. Keep one texel
    // of transparent padding even when the display texture reaches its cap.
    let filter_margin = 0.2_f64
        .max(bounds.width() / 1398.)
        .max(bounds.height() / 1398.);
    let margin = object.stroke_width_mm * 2. + filter_margin;
    bounds.inflate(margin, margin)
}

fn vector_texture_raster(object: &Object) -> Option<(usize, usize, Vec<u8>)> {
    let bounds = vector_texture_bounds(object);
    let width = (bounds.width() * 5.).ceil().clamp(1., 1400.) as u32;
    let height = (bounds.height() * 5.).ceil().clamp(1., 1400.) as u32;
    let mut local = object.clone();
    local.origin = [0., 0.];
    local.placement = crate::placement::AffinePlacement::identity();
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"{} {} {} {}\" preserveAspectRatio=\"none\">{}</svg>",
        bounds.x0, bounds.y0, bounds.width(), bounds.height(), svg_io::object_svg(&local),
    );
    let rgba = svg_io::render(&svg, width, height).ok()?;
    Some((width as usize, height as usize, rgba))
}

pub(super) fn texture_page_quad(object: &Object) -> [Point; 4] {
    let bounds = if matches!(object.geometry, Geometry::Image { .. }) {
        object.local_bounds()
    } else {
        vector_texture_bounds(object) + kurbo::Vec2::new(object.origin[0], object.origin[1])
    };
    [
        Point::new(bounds.x0, bounds.y0),
        Point::new(bounds.x1, bounds.y0),
        Point::new(bounds.x1, bounds.y1),
        Point::new(bounds.x0, bounds.y1),
    ]
    .map(|point| object.placement.map_point(point))
}

pub(super) fn paint_textured_quad(
    painter: &egui::Painter,
    texture: egui::TextureId,
    quad: [Pos2; 4],
    tint: Color32,
) {
    let mut mesh = egui::Mesh::with_texture(texture);
    for (pos, uv) in quad.into_iter().zip([
        Pos2::new(0., 0.),
        Pos2::new(1., 0.),
        Pos2::new(1., 1.),
        Pos2::new(0., 1.),
    ]) {
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv,
            color: tint,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

fn texture_source_key(object: &Object, image_colors: bool) -> Option<String> {
    if let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    {
        Some(format!(
            "image:{}:{}:{}:{:p}:{image_colors}",
            object.id,
            width,
            height,
            Arc::as_ptr(rgba)
        ))
    } else {
        let mut local = object.clone();
        local.origin = [0., 0.];
        local.placement = crate::placement::AffinePlacement::identity();
        // The texture is drawn from the geometry, which already holds the
        // glyph outlines. A font file in the key would be written out as text
        // for every object on every frame.
        if let Some(font) = local.font_file_mut() {
            *font = Arc::new(Vec::new());
        }
        serde_json::to_string(&local).ok()
    }
}

pub(super) fn object_texture(
    textures: &mut ArtworkTextures,
    ctx: &egui::Context,
    o: &Object,
    image_colors: bool,
) -> Option<egui::TextureId> {
    let key = texture_source_key(o, image_colors)?;
    if textures
        .get(&o.id)
        .map(|(k, _, _)| k != &key)
        .unwrap_or(true)
    {
        let (width, height, data) = if let Geometry::Image {
            width,
            height,
            rgba,
        } = &o.geometry
        {
            let mut pixels = rgba.as_ref().clone();
            if !image_colors {
                for pixel in pixels.chunks_exact_mut(4) {
                    let gray = ((u32::from(pixel[0]) * 2126
                        + u32::from(pixel[1]) * 7152
                        + u32::from(pixel[2]) * 722
                        + 5000)
                        / 10_000) as u8;
                    pixel[0] = gray;
                    pixel[1] = gray;
                    pixel[2] = gray;
                }
            }
            (*width as usize, *height as usize, pixels)
        } else {
            vector_texture_raster(o)?
        };
        let image = if matches!(o.geometry, Geometry::Image { .. }) {
            egui::ColorImage::from_rgba_unmultiplied([width, height], &data)
        } else {
            egui::ColorImage::from_rgba_premultiplied([width, height], &data)
        };
        textures.insert(
            o.id,
            (
                key,
                ctx.load_texture(
                    format!("object-{}", o.id),
                    image,
                    egui::TextureOptions::LINEAR,
                ),
                if let Geometry::Image { rgba, .. } = &o.geometry {
                    Some(Arc::clone(rgba))
                } else {
                    None
                },
            ),
        );
    }
    textures.get(&o.id).map(|(_, t, _)| t.id())
}

#[cfg(test)]
mod tests {
    use super::super::tests::rectangle;
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn texture_cache_ignores_pose() {
        let object = rectangle(1, 10.0);
        let mut posed = object.clone();
        posed.placement =
            crate::placement::AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 15.0]).unwrap();
        assert_eq!(
            texture_source_key(&object, true),
            texture_source_key(&posed, true)
        );
    }

    #[test]
    fn cropped_vector_texture_keeps_evenodd_hole_stroke_margin_pose_and_source() {
        let mut object = rectangle(1, 10.);
        object.size = [210., 297.];
        object.geometry = Geometry::Path {
            ops: vec![
                crate::document::Op::M([0.1, 0.1]),
                crate::document::Op::L([0.12, 0.1]),
                crate::document::Op::L([0.12, 0.12]),
                crate::document::Op::L([0.1, 0.12]),
                crate::document::Op::Z,
                crate::document::Op::M([0.105, 0.105]),
                crate::document::Op::L([0.115, 0.105]),
                crate::document::Op::L([0.115, 0.115]),
                crate::document::Op::L([0.105, 0.115]),
                crate::document::Op::Z,
            ],
        };
        object.fill = Some([0, 0, 0]);
        object.source_fill_rule = Some(crate::fill::FillRule::EvenOdd);
        object.stroke_width_mm = 0.;
        let before = object.clone();
        let (w, h, rgba) = vector_texture_raster(&object).unwrap();
        assert!(w < 30 && h < 40);
        let alpha = |x: usize, y: usize| rgba[(y * w + x) * 4 + 3];
        assert_eq!(alpha(w / 2, h / 2), 0, "evenodd hole stays transparent");
        assert_eq!(alpha(w / 5, h / 2), 255, "the ring keeps its fill");
        assert_eq!(alpha(0, 0), 0, "filter margin stays transparent");
        assert_eq!(object, before);
        object.stroke_width_mm = 1.;
        let bounds = vector_texture_bounds(&object);
        let ink = object.geometry.bounds([0., 0.], object.size);
        assert!(!ink.inflate(2., 2.).contains_rect(bounds));
        assert!(bounds.contains_rect(ink.inflate(2., 2.)));
        object.placement =
            crate::placement::AffinePlacement::new([0., 1., -1., 0., 180., 15.]).unwrap();
        let quad = texture_page_quad(&object);
        let expected = object.placement.map_point(Point::new(
            bounds.x0 + object.origin[0],
            bounds.y0 + object.origin[1],
        ));
        assert_eq!(quad[0], expected);
        let mut moved = object.clone();
        moved.origin = [300., 400.];
        assert_eq!(
            texture_source_key(&object, true),
            texture_source_key(&moved, true)
        );
    }

    #[test]
    #[ignore = "Measured operator PDF04 texture regression; requires pinned worker"]
    fn pdf04_display_texture_cost_is_bounded_by_ink_without_document_changes() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let bytes = std::fs::read("evidence/import-573/operator-fixtures/04-pages.pdf").unwrap();
        let proposal = crate::pdf_io::read(bytes, &cancel, |_, _| {}).unwrap();
        let objects: Vec<_> = proposal
            .pages
            .iter()
            .flat_map(|p| p.objects.iter())
            .collect();
        assert_eq!(objects.len(), 817);
        let before: Vec<_> = objects.iter().map(|o| (*o).clone()).collect();
        let old_pixels: usize = objects
            .iter()
            .filter(|o| o.fill.is_some())
            .map(|o| {
                ((o.size[0] * 5.).clamp(1., 1400.) as usize)
                    * ((o.size[1] * 5.).clamp(1., 1400.) as usize)
            })
            .sum();
        let started = std::time::Instant::now();
        let mut pixels = 0usize;
        let ctx = egui::Context::default();
        let mut textures = HashMap::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            for object in &objects {
                if object.fill.is_some() {
                    assert!(object_texture(&mut textures, ctx, object, true).is_some());
                    let (_, texture, _) = textures.get(&object.id).unwrap();
                    pixels += texture.size()[0] * texture.size()[1];
                }
            }
        });
        assert!(
            pixels < old_pixels / 100,
            "{pixels} new vs {old_pixels} old pixels"
        );
        for (actual, expected) in objects.iter().zip(&before) {
            assert_eq!(*actual, expected);
        }
        eprintln!(
            "PDF04 first texture preparation: {:?}; pixels {pixels} vs {old_pixels}; textures {}",
            started.elapsed(),
            textures.len()
        );
    }

    #[test]
    fn rotated_texture_uses_the_transformed_local_quad() {
        let mut image = rectangle(1, 10.0);
        image.geometry = Geometry::Image {
            width: 1,
            height: 1,
            rgba: Arc::new(vec![255, 255, 255, 255]),
        };
        image.placement =
            crate::placement::AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 15.0]).unwrap();
        let quad = texture_page_quad(&image);
        assert_eq!(quad[0], Point::new(160.0, 25.0));
        assert_eq!(quad[1], Point::new(160.0, 65.0));
        assert_eq!(quad[2], Point::new(130.0, 65.0));
        assert_eq!(quad[3], Point::new(130.0, 25.0));
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use crate::document::{ContentSource, Document};

    #[test]
    fn a_text_texture_key_leaves_out_the_font_file_and_follows_the_text_736() {
        let source = br##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="20mm" viewBox="0 0 50 20"><text x="2" y="12" font-family="Roboto" font-size="8">Ab</text></svg>"##;
        let mut document = Document::default();
        let proposal =
            svg_io::propose(source, &document, svg_io::RasterPolicy::Complete, None).unwrap();
        svg_io::adopt_reviewed(proposal, &mut document).unwrap();
        let mut object = document.objects.last().unwrap().clone();
        let Some(ContentSource::Text(text)) = &object.content_source else {
            panic!("imported text keeps its source");
        };
        let font_bytes = text.font_data.len();
        assert!(font_bytes > 10_000);
        let key = texture_source_key(&object, true).unwrap();
        // Without the font the key is a small fraction of the font file.
        assert!(key.len() < font_bytes / 4, "{} of {font_bytes}", key.len());
        // Moving does not change it; editing the text or the outline does.
        object.origin = [5., 6.];
        assert_eq!(texture_source_key(&object, true).unwrap(), key);
        if let Some(ContentSource::Text(text)) = &mut object.content_source {
            text.content.push('c');
        }
        assert_ne!(texture_source_key(&object, true).unwrap(), key);
    }
}
