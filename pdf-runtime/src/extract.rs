//! Collects separate editable primitives; unsupported appearance blocks the whole page.
use crate::{
    boundary,
    preflight::{self, Budget},
    protocol::*,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hayro_interpret::{
    font::{Glyph, GlyphRun},
    hayro_syntax::{self, object::Name},
    kurbo::{Affine, BezPath, Cap, Join, PathEl, Point, Rect, Shape},
    *,
};
use std::sync::{Arc, Mutex};

fn rect_points(rect: Rect) -> [Point; 4] {
    [
        Point::new(rect.x0, rect.y0),
        Point::new(rect.x1, rect.y0),
        Point::new(rect.x1, rect.y1),
        Point::new(rect.x0, rect.y1),
    ]
}
struct Collector<'b> {
    page: Page,
    budget: &'b mut Budget,
    clips: Vec<Option<[Point; 4]>>,
    groups: usize,
    structure: Vec<usize>,
}
impl Collector<'_> {
    fn begin_structure(&mut self, name: &[u8], kind: &str) {
        if self.structure.len() >= 30 || self.page.groups.len() >= 4096 {
            self.issue("PDF group hierarchy exceeds supported depth or count");
            return;
        }
        let Ok(name) = std::str::from_utf8(name) else {
            self.issue("PDF structural group names require unsupported encoding");
            return;
        };
        if name.len() > 1024 {
            self.issue("PDF structural group name exceeds its limit");
            return;
        }
        let id = self.page.groups.len() + 1;
        self.page.groups.push(SourceGroup {
            id,
            parent: self.structure.last().copied(),
            name: name.to_owned(),
            kind: kind.into(),
            start: self.page.objects.len(),
            end: self.page.objects.len(),
        });
        self.structure.push(id);
    }
    fn end_structure(&mut self, kind: &str) {
        let Some(id) = self.structure.pop() else {
            self.issue("PDF structural groups are unbalanced");
            return;
        };
        let group = &mut self.page.groups[id - 1];
        if group.kind != kind {
            self.issue("PDF structural group boundaries cross");
            return;
        }
        group.end = self.page.objects.len();
    }
    fn issue(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.page.issues.len() < 32 && !self.page.issues.contains(&message) {
            self.page.issues.push(message);
        }
    }
    fn capacity(&mut self, elements: usize) -> bool {
        self.budget.objects += 1;
        self.budget.elements += elements;
        if self.budget.objects > MAX_OBJECTS || self.budget.elements > MAX_ELEMENTS {
            self.issue("PDF object or path-element limit exceeded");
            false
        } else {
            self.page.issues.is_empty()
        }
    }
    fn visible_points(&mut self, points: &[Point]) -> bool {
        if points
            .iter()
            .any(|p| !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > 1e9 || p.y.abs() > 1e9)
        {
            self.issue("PDF geometry is outside supported document coordinates");
            return false;
        }
        for clip in &self.clips {
            let Some(quad) = clip else {
                self.issue("PDF clipping changes artwork and cannot yet be represented");
                return false;
            };
            let sign = (quad[1] - quad[0]).cross(quad[2] - quad[1]).signum();
            if points.iter().any(|point| {
                (0..4).any(|i| (quad[(i + 1) % 4] - quad[i]).cross(*point - quad[i]) * sign < 0.)
            }) {
                self.issue("PDF clipping changes artwork and cannot yet be represented");
                return false;
            }
        }
        true
    }

    fn appearance(&mut self, props: &DrawProps<'_>) -> Option<[u8; 3]> {
        if props.soft_mask.is_some() || props.blend_mode != BlendMode::Normal {
            self.issue("PDF vector soft masks or blend modes are not supported yet");
            return None;
        }
        let Paint::Color(color) = &props.paint else {
            self.issue("PDF gradients and pattern fills are not supported yet");
            return None;
        };
        if !color.color_space().is_import_device_space() {
            self.issue("PDF profiled or CMYK vector colors are not qualified yet");
            return None;
        }
        if color.components().len() != color.color_space().num_components() as usize {
            self.issue("PDF color component count is invalid");
            return None;
        }
        let rgba = color.to_rgba();
        if rgba.components()[3] != 1. {
            self.issue("PDF vector opacity is not supported yet");
            return None;
        }
        let [r, g, b, _] = rgba.to_rgba8();
        Some([r, g, b])
    }
    fn stroke_width(&mut self, s: &StrokeProps, transform: Affine) -> Option<f64> {
        let [a, b, c, d, _, _] = transform.as_coeffs();
        let x = a.hypot(b);
        let y = c.hypot(d);
        if !x.is_finite()
            || x == 0.
            || (x - y).abs() > 1e-12 * x.max(y)
            || (a * c + b * d).abs() > 1e-12 * x * y
        {
            self.issue("PDF nonuniform transformed strokes are not supported yet");
            return None;
        }
        if s.line_cap != Cap::Butt
            || s.line_join != Join::Miter
            || (s.miter_limit != 10. && s.miter_limit != 4.)
            || !s.dash_array.is_empty()
            || s.dash_offset != 0.
        {
            self.issue("PDF stroke caps, joins or dashes require unsupported source styling");
            return None;
        }
        let width = f64::from(s.line_width) * x;
        if !width.is_finite() || width <= 0. {
            self.issue("PDF hairline or invalid stroke width needs an explicit physical width");
            return None;
        }
        Some(width)
    }
    fn path(&mut self, path: &BezPath, props: DrawProps<'_>, mode: &DrawMode, text: bool) {
        if matches!(mode, DrawMode::Invisible) {
            return;
        }
        if !self.capacity(path.elements().len()) {
            return;
        }
        let Some(color) = self.appearance(&props) else {
            return;
        };
        let mapped = props.transform * path.clone();
        let (fill, even_odd, stroke, width) = match mode {
            DrawMode::Fill(rule) => (Some(color), *rule == FillRule::EvenOdd, None, 0.),
            DrawMode::Stroke(s) => {
                let Some(w) = self.stroke_width(s, props.transform) else {
                    return;
                };
                (None, false, Some(color), w)
            }
            DrawMode::FillAndStroke(rule, s) => {
                let Some(w) = self.stroke_width(s, props.transform) else {
                    return;
                };
                (Some(color), *rule == FillRule::EvenOdd, Some(color), w)
            }
            DrawMode::Invisible => return,
        };
        let mut hull = Vec::new();
        for element in mapped.elements() {
            match *element {
                PathEl::MoveTo(a) | PathEl::LineTo(a) => hull.push(a),
                PathEl::QuadTo(a, b) => hull.extend([a, b]),
                PathEl::CurveTo(a, b, c) => hull.extend([a, b, c]),
                PathEl::ClosePath => {}
            }
        }
        if width > 0. {
            let bounds = mapped.bounding_box().inflate(width / 2., width / 2.);
            hull.extend(rect_points(bounds));
        }
        if !self.visible_points(&hull) {
            return;
        }
        let mut ops = Vec::with_capacity(mapped.elements().len());
        for el in mapped.elements() {
            ops.push(match *el {
                PathEl::MoveTo(p) => Op::M([p.x, p.y]),
                PathEl::LineTo(p) => Op::L([p.x, p.y]),
                PathEl::QuadTo(a, b) => Op::Q([a.x, a.y], [b.x, b.y]),
                PathEl::CurveTo(a, b, c) => Op::C([a.x, a.y], [b.x, b.y], [c.x, c.y]),
                PathEl::ClosePath => Op::Z,
            });
        }
        if !ops.is_empty() {
            self.page.objects.push(Artwork::Path {
                ops,
                fill,
                even_odd,
                stroke,
                stroke_width_mm: width,
                text_outline: text,
            });
        }
    }
    fn image_pixels(&mut self, width: u32, height: u32, rgba: Vec<u8>, transform: Affine) {
        if !self.capacity(0) {
            return;
        }
        if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
            self.issue("PDF decoded image dimensions are inconsistent");
            return;
        }
        // ImageDrawProps maps decoded pixel coordinates, including the PDF image Y inversion.
        let points =
            rect_points(Rect::new(0., 0., width as f64, height as f64)).map(|p| transform * p);
        if !self.visible_points(&points) {
            return;
        }
        let matrix = transform.as_coeffs();
        if matrix.iter().any(|v| !v.is_finite() || v.abs() > 1e9)
            || transform.determinant().abs() < 1e-12
        {
            self.issue("PDF image placement collapses or exceeds supported coordinates");
            return;
        }
        self.page.objects.push(Artwork::Image {
            width,
            height,
            rgba_base64: STANDARD.encode(rgba),
            pixel_to_mm: matrix,
        });
    }
}
impl<'a> Device<'a> for Collector<'_> {
    fn begin_form(&mut self, name: &[u8]) {
        self.begin_structure(name, "form");
    }
    fn end_form(&mut self) {
        self.end_structure("form");
    }
    fn begin_marked_content(
        &mut self,
        tag: &[u8],
        _properties: Option<&hayro_syntax::object::Dict<'_>>,
    ) {
        self.begin_structure(tag, "marked_content");
    }
    fn end_marked_content(&mut self) {
        self.end_structure("marked_content");
    }
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        self.path(path, props, mode, false);
    }
    fn push_clip_path(&mut self, clip: &ClipPath) {
        let p = clip.path.elements();
        let rect = if let [
            PathEl::MoveTo(a),
            PathEl::LineTo(b),
            PathEl::LineTo(c),
            PathEl::LineTo(d),
            PathEl::ClosePath,
        ] = p
        {
            let quad = [*a, *b, *c, *d];
            let cross = (quad[1] - quad[0]).cross(quad[2] - quad[1]);
            if cross != 0.
                && (0..4).all(|i| {
                    (quad[(i + 1) % 4] - quad[i]).cross(quad[(i + 2) % 4] - quad[(i + 1) % 4])
                        * cross
                        > 0.
                })
            {
                Some(quad)
            } else {
                None
            }
        } else {
            None
        };
        if self.clips.len() >= 128 {
            self.issue("PDF clip nesting limit exceeded");
        }
        self.clips.push(rect);
    }
    fn pop_clip(&mut self) {
        if self.clips.len() <= 1 {
            self.issue("PDF clip stack is unbalanced");
        } else {
            self.clips.pop();
        }
    }
    fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<SoftMask<'a>>,
        blend: BlendMode,
    ) {
        self.groups += 1;
        if self.groups > 128 || opacity != 1. || mask.is_some() || blend != BlendMode::Normal {
            self.issue("PDF transparency group cannot yet be represented");
        }
    }
    fn pop_transparency_group(&mut self) {
        if self.groups == 0 {
            self.issue("PDF transparency stack is unbalanced");
        } else {
            self.groups -= 1;
        }
    }
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        if matches!(mode, DrawMode::Invisible) {
            self.page.invisible_text_glyphs += run.glyphs().len();
            return;
        }
        self.page.text_glyphs += run.glyphs().len();
        for glyph in run.glyphs() {
            match &**glyph {
                Glyph::Outline(outline) => {
                    // Glyph shaping is applied before the stroke's graphic-state transform.
                    let path = glyph.transform() * outline.outline();
                    self.path(&path, props.clone(), mode, true);
                }
                Glyph::Type3(_) => self.issue("PDF Type3 glyph programs are not supported yet"),
            }
        }
    }
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        if !self.page.issues.is_empty() {
            return;
        }
        if props.soft_mask.is_some() || props.blend_mode != BlendMode::Normal {
            self.issue("PDF image graphics-state masks or blend modes are not supported yet");
            return;
        }
        let pixels = u64::from(image.width()) * u64::from(image.height());
        if pixels == 0 || pixels > MAX_PIXELS.saturating_sub(self.budget.pixels) {
            self.issue("PDF decoded image pixel budget exceeded");
            return;
        }
        self.budget.pixels += pixels;
        match image {
            Image::Raster(image) => {
                let color_space = image.stream().dict().get::<Name<'_>>(b"ColorSpace");
                if !color_space.is_some_and(|name| {
                    matches!(name.as_ref(), b"DeviceRGB" | b"RGB" | b"DeviceGray" | b"G")
                }) {
                    self.issue("PDF indexed, profiled or CMYK images are not qualified yet");
                    return;
                }
                let mut decoded = None;
                image.with_rgba(|data, alpha| decoded = Some((data, alpha)), None);
                let Some((data, alpha)) = decoded else {
                    self.issue("PDF image decode failed");
                    return;
                };
                let (w, h) = (data.width(), data.height());
                if u64::from(w) * u64::from(h) != pixels || data.scale_factors() != (1., 1.) {
                    self.issue("PDF decoder changed image resolution or extent");
                    return;
                }
                if let Some(a) = &alpha
                    && (a.width != w
                        || a.height != h
                        || a.data.len() != pixels as usize
                        || a.scale_factors != (1., 1.))
                {
                    self.issue("PDF image alpha resolution differs from its original pixels");
                    return;
                }
                let mut rgba = Vec::with_capacity(pixels as usize * 4);
                match data {
                    ImageData::Rgb(rgb) => {
                        if rgb.data.len() != pixels as usize * 3 {
                            self.issue("PDF RGB image byte count is invalid");
                            return;
                        }
                        for (i, p) in rgb.data.chunks_exact(3).enumerate() {
                            rgba.extend_from_slice(&[
                                p[0],
                                p[1],
                                p[2],
                                alpha.as_ref().map_or(255, |a| a.data[i]),
                            ]);
                        }
                    }
                    ImageData::Luma(gray) => {
                        if gray.data.len() != pixels as usize {
                            self.issue("PDF gray image byte count is invalid");
                            return;
                        }
                        for (i, p) in gray.data.into_iter().enumerate() {
                            rgba.extend_from_slice(&[
                                p,
                                p,
                                p,
                                alpha.as_ref().map_or(255, |a| a.data[i]),
                            ]);
                        }
                    }
                }
                self.image_pixels(w, h, rgba, props.transform);
            }
            Image::Stencil(image) => {
                let mut decoded = None;
                image.with_stencil(|data, paint| decoded = Some((data, paint.clone())), None);
                let Some((data, paint)) = decoded else {
                    self.issue("PDF stencil decode failed");
                    return;
                };
                if u64::from(data.width) * u64::from(data.height) != pixels
                    || data.data.len() != pixels as usize
                    || data.scale_factors != (1., 1.)
                {
                    self.issue("PDF stencil resolution changed");
                    return;
                }
                let color_props = DrawProps {
                    transform: props.transform,
                    paint,
                    soft_mask: None,
                    blend_mode: BlendMode::Normal,
                };
                let Some(color) = self.appearance(&color_props) else {
                    return;
                };
                let mut rgba = Vec::with_capacity(pixels as usize * 4);
                for alpha in data.data {
                    rgba.extend_from_slice(&[color[0], color[1], color[2], alpha]);
                }
                self.image_pixels(data.width, data.height, rgba, props.transform);
            }
        }
    }
}
pub fn document_with_usage(
    bytes: Vec<u8>,
    mut progress: impl FnMut(usize, usize) -> Result<(), String>,
) -> Result<(Vec<Page>, u64), String> {
    let pdf = hayro_syntax::Pdf::new(bytes)
        .map_err(|e| format!("PDF cannot be opened (invalid or encrypted): {e:?}"))?;
    if pdf.pages().is_empty() || pdf.pages().len() > 64 {
        return Err("PDF must contain between 1 and 64 pages".into());
    }
    let mut pages = Vec::new();
    let mut budget = Budget::default();
    let cache = InterpreterCache::new();
    for (index, page) in pdf.pages().iter().enumerate() {
        progress(index, pdf.pages().len())?;
        let mut result = Page {
            index,
            size_mm: None,
            objects: Vec::new(),
            groups: Vec::new(),
            text_glyphs: 0,
            invisible_text_glyphs: 0,
            issues: Vec::new(),
        };
        let frame = boundary::page_frame(page).and_then(|frame| {
            preflight::page(page, &mut budget)?;
            Ok(frame)
        });
        if let Ok((transform, size)) = frame {
            result.size_mm = Some(size);
            let warnings = Arc::new(Mutex::new(Vec::<String>::new()));
            let sink = Arc::clone(&warnings);
            let settings = InterpreterSettings {
                preserve_source_paths: true,
                warning_sink: Arc::new(move |warning| {
                    let mut values = sink.lock().unwrap();
                    if values.len() < 32 {
                        values.push(format!("PDF interpretation is incomplete: {warning:?}"));
                    }
                }),
                ..Default::default()
            };
            let mut context = Context::new(
                transform,
                Rect::new(0., 0., size[0], size[1]),
                &cache,
                page.xref(),
                settings,
            );
            let mut collector = Collector {
                page: result,
                budget: &mut budget,
                clips: vec![Some(rect_points(Rect::new(0., 0., size[0], size[1])))],
                groups: 0,
                structure: Vec::new(),
            };
            interpret_page(page, &mut context, &mut collector);
            for warning in warnings.lock().unwrap().drain(..) {
                collector.issue(warning);
            }
            if collector.groups != 0
                || collector.clips.len() != 1
                || !collector.structure.is_empty()
            {
                collector.issue("PDF interpretation left unbalanced graphics state");
            }
            result = collector.page;
        } else if let Err(error) = frame {
            result.issues.push(error);
        }
        // Invalid pages retain diagnostics and counts, never partial usable artwork.
        if !result.issues.is_empty() {
            result.objects.clear();
            result.groups.clear();
        }
        pages.push(result);
    }
    progress(pdf.pages().len(), pdf.pages().len())?;
    Ok((pages, budget.pixels))
}

#[cfg(test)]
pub fn document(
    bytes: Vec<u8>,
    progress: impl FnMut(usize, usize) -> Result<(), String>,
) -> Result<Vec<Page>, String> {
    document_with_usage(bytes, progress).map(|(pages, _)| pages)
}
