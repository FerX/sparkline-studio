mod content;
#[cfg(test)]
mod definition_tests;
mod definitions;
mod export;
#[cfg(test)]
mod export_tests;
mod generated;
pub use content::{FontLookup, SvgFont};
pub(crate) use generated::tile_ops;
mod groups;
mod own_page;
pub use own_page::{adopt_on_active_page, adopt_on_own_page};
#[cfg(test)]
mod migration_tests;
pub(crate) mod path;
mod source;
use crate::document::{
    Document, Geometry, ImportedFormat, ImportedSource, JobId, Object, Op, PageId,
};
pub use export::export;
pub(crate) use export::{export_checked, MAX_SVG_EXPORT_BYTES};
use kurbo::{PathEl, Shape};
use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};
use std::path::Path;

const SVG_DPI: f64 = 96.;
const MM_PER_INCH: f64 = 25.4;
pub(crate) const MAX_SVG_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMPORTED_PATHS: usize = 1_000;

fn color(value: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", value[0], value[1], value[2])
}

fn escaped(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn source_export_includes(object: &Object) -> bool {
    object.visible
        && object.processing_policy != crate::document::ArtworkProcessingPolicy::ReferenceOnly
        && !object.is_no_go()
}

pub fn object_svg(object: &Object) -> String {
    object_svg_for(object, false)
}

pub(crate) fn observation_object_svg(object: &Object) -> String {
    object_svg_for(object, true)
}

fn object_svg_for(object: &Object, include_reference: bool) -> String {
    let included = if include_reference {
        object.visible
    } else {
        source_export_includes(object)
    };
    if !included {
        return String::new();
    }
    if let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    {
        use std::io::Cursor;
        let mut bytes = Cursor::new(Vec::new());
        let image = image::RgbaImage::from_raw(*width, *height, rgba.as_ref().clone())
            .expect("validated image byte length");
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("PNG encoding to memory");
        let transform = if object.placement.is_identity() {
            String::new()
        } else {
            let [a, b, c, d, e, f] = object.placement.matrix;
            format!(" transform=\"matrix({a} {b} {c} {d} {e} {f})\"")
        };
        return format!(
            "<image data-name=\"{}\" data-layer-id=\"{}\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{} preserveAspectRatio=\"none\" href=\"data:image/png;base64,{}\"/>",
            escaped(&object.name),
            object.layer_id,
            object.origin[0],
            object.origin[1],
            object.size[0],
            object.size[1],
            transform,
            base64(&bytes.into_inner())
        );
    }
    let mut data = String::new();
    for element in object.path().elements() {
        use std::fmt::Write;
        match element {
            PathEl::MoveTo(a) => write!(data, "M{} {}", a.x, a.y),
            PathEl::LineTo(a) => write!(data, "L{} {}", a.x, a.y),
            PathEl::QuadTo(a, b) => write!(data, "Q{} {} {} {}", a.x, a.y, b.x, b.y),
            PathEl::CurveTo(a, b, c) => {
                write!(data, "C{} {} {} {} {} {}", a.x, a.y, b.x, b.y, c.x, c.y)
            }
            PathEl::ClosePath => write!(data, "Z"),
        }
        .expect("writing to String cannot fail");
    }
    let (stroke, width) = if object.stroke_width_mm > 0. {
        (color(object.color), object.stroke_width_mm.to_string())
    } else {
        ("none".into(), "0".into())
    };
    format!(
        "<path data-name=\"{}\" data-layer-id=\"{}\" d=\"{}\" fill=\"{}\" fill-rule=\"{}\" stroke=\"{}\" stroke-width=\"{}\" stroke-linejoin=\"miter\" stroke-linecap=\"butt\"/>",
        escaped(&object.name),
        object.layer_id,
        data,
        object.fill.map(color).unwrap_or("none".into()),
        if object.uses_even_odd_fill() {
            "evenodd"
        } else {
            "nonzero"
        },
        stroke,
        width
    )
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::new();
    for bytes in bytes.chunks(3) {
        let value = ((bytes[0] as u32) << 16)
            | ((bytes.get(1).copied().unwrap_or(0) as u32) << 8)
            | bytes.get(2).copied().unwrap_or(0) as u32;
        output.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        output.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        output.push(if bytes.len() > 1 {
            ALPHABET[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        output.push(if bytes.len() > 2 {
            ALPHABET[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

pub fn render(svg: &str, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let tree = usvg::Tree::from_data(svg.as_bytes(), &usvg::Options::default())
        .map_err(|error| error.to_string())?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("Invalid preview dimensions")?;
    let scale = (width as f32 / tree.size().width()).min(height as f32 / tree.size().height());
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap.data().to_vec())
}

#[derive(Clone, Debug)]
struct ImportedPath {
    name: String,
    ops: Vec<Op>,
    fill: Option<[u8; 3]>,
    source_fill_rule: Option<crate::fill::FillRule>,
    stroke: Option<[u8; 3]>,
    stroke_width_mm: f64,
    visible: bool,
    group_ids: Vec<String>,
    group: Option<usize>,
    centers: Vec<[f64; 2]>,
    extra: Extra,
}

#[derive(Clone, Debug, Default)]
enum Extra {
    #[default]
    None,
    /// Its outline is the picture's four corners, in drawing order.
    Picture(content::Picture),
    /// Its outline is the laid out text in the file's millimetres.
    Text(Box<content::PlacedText>),
}

/// What the walk through the file needs beyond plain paths.
struct Content<'a> {
    runs: Vec<Vec<content::Run>>,
    fonts: FontLookup<'a>,
    cancel: &'a std::sync::atomic::AtomicBool,
    substituted: std::collections::BTreeMap<String, Vec<String>>,
    pixels: u64,
    pictures_expected: usize,
    changes: SvgChanges,
}

fn millimetres(transform: tiny_skia::Transform) -> kurbo::Affine {
    kurbo::Affine::scale(MM_PER_INCH / SVG_DPI)
        * kurbo::Affine::new(
            [
                transform.sx,
                transform.ky,
                transform.kx,
                transform.sy,
                transform.tx,
                transform.ty,
            ]
            .map(f64::from),
        )
}

impl Content<'_> {
    #[cfg(test)]
    fn strict() -> Self {
        static IDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        Self {
            runs: Vec::new(),
            fonts: &|_, _, _| None,
            cancel: &IDLE,
            substituted: Default::default(),
            pixels: 0,
            pictures_expected: 0,
            changes: SvgChanges::default(),
        }
    }

    fn text(
        &mut self,
        index: usize,
        transform: tiny_skia::Transform,
        source: &source::Source<'_, '_>,
        groups: &mut groups::GroupTree,
        output: &mut Vec<ImportedPath>,
    ) -> Result<(), String> {
        let document = millimetres(transform);
        for run in self.runs.get(index).cloned().unwrap_or_default() {
            if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("Import cancelled".into());
            }
            let Some(placed) = content::place(
                &run,
                document,
                self.fonts,
                &mut self.substituted,
                self.cancel,
            ) else {
                self.changes.omitted_texts += 1;
                continue;
            };
            let ops = placed
                .path()
                .elements()
                .iter()
                .map(|element| {
                    let p = |p: kurbo::Point| [p.x, p.y];
                    match *element {
                        PathEl::MoveTo(a) => Op::M(p(a)),
                        PathEl::LineTo(a) => Op::L(p(a)),
                        PathEl::QuadTo(a, b) => Op::Q(p(a), p(b)),
                        PathEl::CurveTo(a, b, c) => Op::C(p(a), p(b), p(c)),
                        PathEl::ClosePath => Op::Z,
                    }
                })
                .collect();
            let (group, group_ids) = groups.register_ancestors(source.node)?;
            output.push(ImportedPath {
                name: crate::commands::text::artwork_name(&run.content),
                centers: Vec::new(),
                ops,
                fill: run.fill,
                source_fill_rule: None,
                stroke: Some(run.color),
                stroke_width_mm: 0.35,
                visible: run.visible,
                group_ids,
                group,
                extra: Extra::Text(Box::new(placed)),
            });
        }
        Ok(())
    }

    fn picture(
        &mut self,
        image: &usvg::Image,
        groups: &mut groups::GroupTree,
        output: &mut Vec<ImportedPath>,
    ) -> Result<(), String> {
        let bytes = match image.kind() {
            usvg::ImageKind::PNG(bytes) | usvg::ImageKind::JPEG(bytes) => bytes,
            _ => return Ok(()),
        };
        let picture = content::decode(bytes, &mut self.pixels)?;
        let transform = millimetres(image.abs_transform());
        let [width, height] = [image.size().width(), image.size().height()].map(f64::from);
        let corner = |x: f64, y: f64| {
            let point = transform * kurbo::Point::new(x, y);
            [point.x, point.y]
        };
        output.push(ImportedPath {
            name: image.id().to_owned(),
            centers: Vec::new(),
            ops: vec![
                Op::M(corner(0., 0.)),
                Op::L(corner(width, 0.)),
                Op::L(corner(width, height)),
                Op::L(corner(0., height)),
                Op::Z,
            ],
            fill: None,
            source_fill_rule: None,
            stroke: None,
            stroke_width_mm: 0.,
            visible: image.is_visible(),
            group_ids: Vec::new(),
            group: groups.container(),
            extra: Extra::Picture(picture),
        });
        self.changes.imported_images += 1;
        Ok(())
    }
}

/// Resolution of a gradient fill brought in as a picture, and its longest side.
const SHADING_PIXELS_PER_MM: f64 = 10.;
const MAX_SHADING_SIDE: f64 = 2_048.;

impl Content<'_> {
    /// A gradient cannot be engraved as one colour: the shaded shape comes in
    /// as a picture, drawn by the same renderer as the import preview, on
    /// white. Returns whether a picture was added.
    fn shading(
        &mut self,
        node: &usvg::Node,
        name: &str,
        visible: bool,
        group: Option<usize>,
        output: &mut Vec<ImportedPath>,
    ) -> Result<bool, String> {
        if self.cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let Some(bounds) = node.abs_layer_bounding_box() else {
            return Ok(false);
        };
        let mm = MM_PER_INCH / SVG_DPI;
        let size_mm = [bounds.width(), bounds.height()].map(|side| f64::from(side) * mm);
        if !size_mm.iter().all(|side| side.is_finite() && *side > 0.) {
            return Ok(false);
        }
        let per_mm = SHADING_PIXELS_PER_MM.min(MAX_SHADING_SIDE / size_mm[0].max(size_mm[1]));
        // Rounded: the renderer's single-precision bounds must not add a pixel.
        let [width, height] = size_mm.map(|side| (side * per_mm).round().max(1.) as u32);
        let pixels = u64::from(width) * u64::from(height);
        if pixels > content::MAX_PIXELS.saturating_sub(self.pixels) {
            return Err("SVG pictures exceed the 64 million pixel budget".into());
        }
        self.pixels += pixels;
        let mut pixmap =
            tiny_skia::Pixmap::new(width, height).ok_or("SVG gradient picture is too large")?;
        let scale = (per_mm * mm) as f32;
        // The renderer moves the bounds to the corner but draws the node in
        // its own coordinates: put the transforms of its ancestors in between.
        let transform = tiny_skia::Transform::from_scale(scale, scale)
            .pre_translate(-bounds.x(), -bounds.y())
            .pre_concat(node.abs_transform())
            .pre_translate(bounds.x(), bounds.y());
        if resvg::render_node(node, transform, &mut pixmap.as_mut()).is_none() {
            return Ok(false);
        }
        // Premultiplied over transparent becomes opaque over white: where the
        // shape is absent nothing is engraved.
        let rgba = pixmap
            .data()
            .chunks_exact(4)
            .flat_map(|pixel| {
                let rest = 255 - u16::from(pixel[3]);
                [
                    (u16::from(pixel[0]) + rest).min(255) as u8,
                    (u16::from(pixel[1]) + rest).min(255) as u8,
                    (u16::from(pixel[2]) + rest).min(255) as u8,
                    255,
                ]
            })
            .collect::<Vec<u8>>();
        let left = f64::from(bounds.x()) * mm;
        let top = f64::from(bounds.y()) * mm;
        let right = left + f64::from(width) / per_mm;
        let bottom = top + f64::from(height) / per_mm;
        output.push(ImportedPath {
            name: name.to_owned(),
            centers: Vec::new(),
            ops: vec![
                Op::M([left, top]),
                Op::L([right, top]),
                Op::L([right, bottom]),
                Op::L([left, bottom]),
                Op::Z,
            ],
            fill: None,
            source_fill_rule: None,
            stroke: None,
            stroke_width_mm: 0.,
            visible,
            group_ids: Vec::new(),
            group,
            extra: Extra::Picture(content::Picture {
                width,
                height,
                rgba: std::sync::Arc::new(rgba),
            }),
        });
        self.changes.imported_images += 1;
        self.changes.gradient_images += 1;
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterPolicy {
    /// Anything beyond plain vector paths refuses the file.
    Reject,
    /// Vector paths only; pictures and text are left out and counted.
    VectorsOnly,
    /// The reviewed file import: embedded pictures and positioned text come in,
    /// and every difference from the file is counted.
    Complete,
}

/// A family a file asks for that this computer does not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingFont {
    pub family: String,
    /// The texts set in it, in file order.
    pub texts: Vec<String>,
}

/// Imported text set in the bundled face because its own is missing, with what
/// is needed to set it again in another.
#[derive(Clone, Debug)]
pub struct Substitution {
    pub object: u64,
    pub family: String,
    run: content::Run,
    document: kurbo::Affine,
    shift: [f64; 2],
}

impl Substitution {
    pub fn text(&self) -> &str {
        &self.run.content
    }

    /// The weight and slant the file asks for.
    pub fn style(&self) -> (u16, bool) {
        (self.run.weight, self.run.italic)
    }
}

/// Set one imported text in `font`, where the file puts it. Returns false,
/// leaving the document unchanged, when the face cannot draw it.
pub fn substitute_font(
    document: &mut Document,
    entry: &Substitution,
    font: &SvgFont,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<bool, String> {
    let Some(placed) = content::place(
        &entry.run,
        entry.document,
        &|_, _, _| Some(font.clone()),
        &mut Default::default(),
        cancel,
    ) else {
        return Ok(false);
    };
    let object = document
        .objects
        .iter_mut()
        .find(|object| object.id == entry.object)
        .ok_or("Imported text artwork is missing")?;
    set_text(object, placed, entry.shift)?;
    Ok(true)
}

/// Give an object a laid out text, moved from the file's millimetres by `shift`.
fn set_text(
    object: &mut crate::document::Object,
    text: content::PlacedText,
    shift: [f64; 2],
) -> Result<(), String> {
    match text.placement {
        None => {
            let mut local = text.local;
            local.apply_affine(kurbo::Affine::translate((shift[0], shift[1])));
            crate::commands::replace_path(object, local)?;
        }
        Some(mut matrix) => {
            matrix[4] += shift[0];
            matrix[5] += shift[1];
            crate::commands::replace_local_path(object, text.local)?;
            object.placement = crate::placement::AffinePlacement::new(matrix)?;
        }
    }
    object.content_source = Some(crate::document::ContentSource::Text(text.source));
    Ok(())
}

/// What a reviewed import brings in differently or leaves out. Pictures left
/// out are counted separately, in `raster_image_count`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SvgChanges {
    /// Text left out because it uses positioning that is not reproduced.
    pub omitted_texts: usize,
    /// Stroked paths whose caps or joins are drawn squared.
    pub simplified_strokes: usize,
    /// Stroked paths stretched or skewed by the file, drawn with one even width.
    pub evened_strokes: usize,
    /// Transparency, dashes, clips, masks, filters, gradients, patterns and
    /// animation the file asks for: the artwork is kept without them.
    pub unhandled_effects: usize,
    /// Elements left out because their kind is not brought in.
    pub omitted_elements: usize,
    /// Embedded pictures brought in as image artwork.
    pub imported_images: usize,
    /// Gradient fills brought in as pictures of the shaded shape; they are
    /// counted among `imported_images` too.
    pub gradient_images: usize,
    /// Pictures brought in without the transparency the file gives them.
    pub opaque_images: usize,
    /// Requested families that were not found and were replaced.
    pub missing_fonts: Vec<MissingFont>,
}

impl SvgChanges {
    /// Whether the result differs from the file in a way to be accepted first.
    pub fn needs_review(&self) -> bool {
        self.omitted_texts
            + self.simplified_strokes
            + self.evened_strokes
            + self.unhandled_effects
            + self.omitted_elements
            + self.opaque_images
            + self.gradient_images
            > 0
            || !self.missing_fonts.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgInspection {
    pub source_sha256: String,
    pub document_size_mm: [f64; 2],
    pub vector_path_count: usize,
    pub raster_image_count: usize,
    pub changes: SvgChanges,
}

#[derive(Clone, Debug)]
pub struct SvgProposal {
    source_sha256: String,
    document_size_mm: [f64; 2],
    raster_image_count: usize,
    changes: SvgChanges,
    target_job: JobId,
    target_page: PageId,
    target_page_size: [f64; 2],
    origin: [f64; 2],
    size: [f64; 2],
    paths: Vec<ImportedPath>,
    groups: Vec<groups::SourceGroup>,
    /// Whether the first group stands for the whole file.
    file_group: bool,
    /// Top-left of the artwork in the file's own millimetres.
    source_origin: [f64; 2],
}

impl SvgProposal {
    pub fn inspection(&self) -> SvgInspection {
        SvgInspection {
            source_sha256: self.source_sha256.clone(),
            document_size_mm: self.document_size_mm,
            vector_path_count: self.paths.len(),
            raster_image_count: self.raster_image_count,
            changes: self.changes.clone(),
        }
    }
}

pub fn propose(
    bytes: &[u8],
    document: &Document,
    raster_policy: RasterPolicy,
    file: Option<&Path>,
) -> Result<SvgProposal, String> {
    propose_with_fonts(
        bytes,
        document,
        raster_policy,
        file,
        &|_, _, _| None,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

/// `propose` with the fonts imported text may use.
pub fn propose_with_fonts(
    bytes: &[u8],
    document: &Document,
    raster_policy: RasterPolicy,
    file: Option<&Path>,
    fonts: FontLookup<'_>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<SvgProposal, String> {
    propose_with_pixel_budget(
        bytes,
        document,
        raster_policy,
        file,
        fonts,
        cancel,
        content::MAX_PIXELS,
    )
    .map(|(proposal, _)| proposal)
}

/// Charge embedded images and gradient rasters before allocating them.
/// Return only this file's charge so the next file shares the same batch limit.
pub(crate) fn propose_with_pixel_budget(
    bytes: &[u8],
    document: &Document,
    raster_policy: RasterPolicy,
    file: Option<&Path>,
    fonts: FontLookup<'_>,
    cancel: &std::sync::atomic::AtomicBool,
    remaining_pixels: u64,
) -> Result<(SvgProposal, u64), String> {
    document.validate()?;
    let previous = content::MAX_PIXELS.saturating_sub(remaining_pixels);
    let mut charged = previous;
    let mut parsed = parse_import(bytes, raster_policy, file, fonts, cancel, &mut charged)?;
    if parsed.paths.is_empty() {
        return Err("SVG contains no supported vector paths".into());
    }
    let bounds = collective_bounds(&parsed.paths)?;
    let width = bounds.width().max(1e-9);
    let height = bounds.height().max(1e-9);
    for path in &mut parsed.paths {
        normalize_ops(&mut path.ops, [bounds.x0, bounds.y0], [width, height]);
        for center in &mut path.centers {
            center[0] = (center[0] - bounds.x0) / width;
            center[1] = (center[1] - bounds.y0) / height;
        }
    }
    let page_size = document.page_size();
    let proposal = SvgProposal {
        source_sha256: parsed.source_sha256,
        document_size_mm: parsed.document_size_mm,
        raster_image_count: parsed.raster_image_count,
        changes: parsed.changes,
        target_job: document.active_job,
        target_page: document.active_page,
        target_page_size: page_size,
        origin: [(page_size[0] - width) / 2., (page_size[1] - height) / 2.],
        size: [width, height],
        paths: parsed.paths,
        groups: parsed.groups,
        file_group: parsed.file_group,
        source_origin: [bounds.x0, bounds.y0],
    };
    Ok((proposal, charged - previous))
}

/// Prepare generated vector source using f64 units/geometry, never display conversion.
pub fn propose_generated(
    bytes: &[u8],
    document: &Document,
    origin_mm: [f64; 2],
    tolerance_mm: f64,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<SvgProposal, String> {
    document.validate()?;
    if origin_mm
        .iter()
        .any(|n| !n.is_finite() || n.abs() > 100_000.)
    {
        return Err("Invalid SVG insertion origin".into());
    }
    let mut parsed = generated::parse(bytes, tolerance_mm, cancel)?;
    for path in &mut parsed.paths {
        normalize_ops(&mut path.ops, [0., 0.], parsed.document_size_mm);
        for center in &mut path.centers {
            center[0] /= parsed.document_size_mm[0];
            center[1] /= parsed.document_size_mm[1];
        }
    }
    Ok(SvgProposal {
        source_sha256: parsed.source_sha256,
        document_size_mm: parsed.document_size_mm,
        raster_image_count: 0,
        changes: SvgChanges::default(),
        target_job: document.active_job,
        target_page: document.active_page,
        target_page_size: document.page_size(),
        origin: origin_mm,
        size: parsed.document_size_mm,
        paths: parsed.paths,
        groups: parsed.groups,
        file_group: parsed.file_group,
        source_origin: [0., 0.],
    })
}

pub fn adopt(proposal: SvgProposal, document: &mut Document) -> Result<usize, String> {
    adopt_reviewed(proposal, document).map(|(count, _)| count)
}

/// `adopt`, also returning the texts whose font was replaced.
pub fn adopt_reviewed(
    proposal: SvgProposal,
    document: &mut Document,
) -> Result<(usize, Vec<Substitution>), String> {
    document.validate()?;
    if document.active_job != proposal.target_job
        || document.active_page != proposal.target_page
        || document.page_size() != proposal.target_page_size
    {
        return Err(
            "The active Job or Page changed while the SVG import was being reviewed".into(),
        );
    }
    let mut draft = document.clone();
    let placeholder_layer = draft.active_layer_id();
    let count = proposal.paths.len();
    let group_start = groups::append(&mut draft, &proposal.groups)?;
    let mut substitutions = Vec::new();
    // From the file's millimetres to the place chosen on the page.
    let shift = [
        proposal.origin[0] - proposal.source_origin[0],
        proposal.origin[1] - proposal.source_origin[1],
    ];
    for (index, path) in proposal.paths.into_iter().enumerate() {
        let name = if path.name.is_empty() {
            format!("SVG path {}", index + 1)
        } else {
            path.name.clone()
        };
        let id = draft.add(
            &name,
            Geometry::Path { ops: path.ops },
            proposal.origin,
            proposal.size,
        );
        let object = draft.objects.last_mut().expect("object was just added");
        if !path.centers.is_empty() {
            object.snap_centers = Some(crate::snap_centers::ImportedCenters {
                geometry_sha256: crate::snap_centers::ImportedCenters::fingerprint(
                    &object.geometry,
                ),
                points: path.centers,
            });
        }
        object.fill = path.fill;
        object.source_fill_rule = path.source_fill_rule;
        object.color = path.stroke.or(path.fill).unwrap_or([22, 121, 160]);
        object.stroke_width_mm = path.stroke_width_mm;
        object.visible = path.visible;
        object.layer_id = placeholder_layer;
        match path.extra {
            Extra::None => {}
            Extra::Picture(picture) => {
                let corner = |index: usize| match object.geometry {
                    Geometry::Path { ref ops } => match ops[index] {
                        Op::M(p) | Op::L(p) => Ok(kurbo::Point::new(
                            proposal.origin[0] + p[0] * proposal.size[0],
                            proposal.origin[1] + p[1] * proposal.size[1],
                        )),
                        _ => Err("Invalid imported picture outline".to_owned()),
                    },
                    _ => Err("Invalid imported picture outline".to_owned()),
                };
                let (zero, right, down) = (corner(0)?, corner(1)?, corner(3)?);
                let (across, along) = (right - zero, down - zero);
                let [width, height] = [across.hypot(), along.hypot()];
                if !(width > 0. && height > 0.) {
                    return Err("SVG contains a picture without size".into());
                }
                if across.y.abs() < 1e-9 && along.x.abs() < 1e-9 && across.x > 0. && along.y > 0. {
                    object.origin = [zero.x, zero.y];
                    object.placement = crate::placement::AffinePlacement::identity();
                } else {
                    object.origin = [0., 0.];
                    object.placement = crate::placement::AffinePlacement::new([
                        across.x / width,
                        across.y / width,
                        along.x / height,
                        along.y / height,
                        zero.x,
                        zero.y,
                    ])?;
                }
                object.size = [width, height];
                object.geometry = Geometry::Image {
                    width: picture.width,
                    height: picture.height,
                    rgba: picture.rgba,
                };
            }
            Extra::Text(mut text) => {
                if let Some((run, document)) = text.missing.take() {
                    substitutions.push(Substitution {
                        object: id,
                        family: run.family.clone(),
                        run,
                        document,
                        shift,
                    });
                }
                set_text(object, *text, shift)?;
            }
        }
        object.processing_assigned = false;
        object.imported_source = Some(ImportedSource {
            format: ImportedFormat::Svg,
            source_sha256: proposal.source_sha256.clone(),
            element_id: (!path.name.is_empty()).then_some(path.name),
            group_ids: path.group_ids,
        });
        groups::include_object(
            &mut draft.groups[group_start..],
            &proposal.groups,
            path.group,
            id,
        );
    }
    draft.validate()?;
    *document = draft;
    Ok((count, substitutions))
}

/// Compatibility entry point. New UI code should inspect, explicitly choose a
/// raster policy, propose and then adopt.
#[cfg(test)]
pub fn import(bytes: &[u8], document: &mut Document) -> Result<usize, String> {
    let proposal = propose(bytes, document, RasterPolicy::Reject, None)?;
    debug_assert_eq!(proposal.inspection().raster_image_count, 0);
    adopt(proposal, document)
}

struct ParsedImport {
    source_sha256: String,
    document_size_mm: [f64; 2],
    raster_image_count: usize,
    changes: SvgChanges,
    paths: Vec<ImportedPath>,
    groups: Vec<groups::SourceGroup>,
    file_group: bool,
}

fn parse_import(
    bytes: &[u8],
    raster_policy: RasterPolicy,
    file: Option<&Path>,
    fonts: FontLookup<'_>,
    cancel: &std::sync::atomic::AtomicBool,
    charged: &mut u64,
) -> Result<ParsedImport, String> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err("SVG exceeds the 4 MB import limit".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "SVG must be UTF-8")?;
    let ignored = reject_unsupported_source(text, raster_policy)?;
    let rewritten = rewrite(text, raster_policy)?;
    let unhandled_effects = ignored + rewritten.plain_texts;
    let parse_bytes = rewritten.source.as_deref().map_or(bytes, str::as_bytes);
    let mut content = Content {
        runs: rewritten.texts,
        fonts,
        cancel,
        substituted: Default::default(),
        pixels: *charged,
        pictures_expected: rewritten.pictures,
        changes: SvgChanges {
            omitted_texts: rewritten.omitted_texts,
            opaque_images: rewritten.opaque_images,
            unhandled_effects,
            omitted_elements: rewritten.omitted_elements,
            ..Default::default()
        },
    };
    let source_text = std::str::from_utf8(parse_bytes).map_err(|_| "SVG must be UTF-8")?;
    let xml = roxmltree::Document::parse(source_text)
        .map_err(|error| format!("SVG XML parse failed: {error}"))?;
    let (tagged, sources) = source::tagged(source_text, &xml)?;
    // Nothing a file merely links to is ever opened.
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(tagged.as_bytes(), &options)
        .map_err(|error| format!("SVG parse failed: {error}"))?;
    let width_px = tree.size().width() as f64;
    let height_px = tree.size().height() as f64;
    if !width_px.is_finite() || !height_px.is_finite() || width_px <= 0. || height_px <= 0. {
        return Err("SVG has invalid document dimensions".into());
    }
    let document_size_mm = [
        width_px * MM_PER_INCH / SVG_DPI,
        height_px * MM_PER_INCH / SVG_DPI,
    ];
    let mut paths = vec![];
    let name = file
        .and_then(Path::file_stem)
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or("SVG import");
    let mut groups = groups::GroupTree::for_file(name, xml.root_element())?;
    walk(
        tree.root(),
        raster_policy,
        &sources,
        &mut groups,
        &mut paths,
        &mut content,
    )?;
    *charged = content.pixels;
    let (groups, file_group) = groups.finish_file(&mut paths);
    let mut changes = content.changes;
    changes.missing_fonts = content
        .substituted
        .into_iter()
        .map(|(family, texts)| MissingFont { family, texts })
        .collect();
    // A generated gradient is a new image, never a recovered source picture.
    let embedded = changes
        .imported_images
        .saturating_sub(changes.gradient_images);
    let raster_image_count =
        rewritten.omitted_images + content.pictures_expected.saturating_sub(embedded);
    Ok(ParsedImport {
        source_sha256: format!("{:x}", Sha256::digest(bytes)),
        document_size_mm,
        raster_image_count,
        changes,
        paths,
        groups,
        file_group,
    })
}

fn walk(
    group: &usvg::Group,
    raster_policy: RasterPolicy,
    sources: &source::Sources<'_, '_>,
    groups: &mut groups::GroupTree,
    output: &mut Vec<ImportedPath>,
    content: &mut Content<'_>,
) -> Result<(), String> {
    // The reviewed import keeps artwork whose effects it cannot keep, and counts it.
    let lenient = raster_policy != RasterPolicy::Reject;
    for node in group.children() {
        if content.cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("Import cancelled".into());
        }
        match node {
            usvg::Node::Group(group) => {
                if lenient && group_effect(group) {
                    content.changes.unhandled_effects += 1;
                }
                walk(group, raster_policy, sources, groups, output, content)?
            }
            usvg::Node::Path(path) => {
                if output.len() >= MAX_IMPORTED_PATHS {
                    return Err("SVG contains more than 1,000 paths".into());
                }
                if let Some(source) = sources.get(path.id()) {
                    if let Some(index) = source
                        .node
                        .attribute(content::MARKER)
                        .and_then(|index| index.parse::<usize>().ok())
                    {
                        content.text(index, path.abs_transform(), source, groups, output)?;
                        continue;
                    }
                }
                let transform = path.abs_transform();
                let point = |point: tiny_skia::Point| {
                    [
                        (transform.sx as f64 * point.x as f64
                            + transform.kx as f64 * point.y as f64
                            + transform.tx as f64)
                            * MM_PER_INCH
                            / SVG_DPI,
                        (transform.ky as f64 * point.x as f64
                            + transform.sy as f64 * point.y as f64
                            + transform.ty as f64)
                            * MM_PER_INCH
                            / SVG_DPI,
                    ]
                };
                let mut ops = vec![];
                for segment in path.data().segments() {
                    use tiny_skia::PathSegment::*;
                    ops.push(match segment {
                        MoveTo(point_value) => Op::M(point(point_value)),
                        LineTo(point_value) => Op::L(point(point_value)),
                        QuadTo(a, b) => Op::Q(point(a), point(b)),
                        CubicTo(a, b, c) => Op::C(point(a), point(b), point(c)),
                        Close => Op::Z,
                    });
                }
                let mut effect = false;
                // The complete import brings a gradient fill in as a picture.
                let shaded = raster_policy == RasterPolicy::Complete
                    && path.fill().is_some_and(|fill| {
                        matches!(
                            fill.paint(),
                            usvg::Paint::LinearGradient(_) | usvg::Paint::RadialGradient(_)
                        )
                    });
                let fill = if shaded {
                    None
                } else if let Some(fill) = path.fill() {
                    effect |= fill.opacity().get() < 1.;
                    Some(paint_color(fill.paint(), "fill", lenient, &mut effect)?)
                } else {
                    None
                };
                let (stroke, stroke_width_mm) = if let Some(stroke) = path.stroke() {
                    if stroke.dasharray().is_some() {
                        if !lenient {
                            return Err("SVG dashed strokes are not supported yet".into());
                        }
                        // The whole centerline is kept, drawn unbroken.
                        effect = true;
                    }
                    effect |= stroke.opacity().get() < 1.;
                    if stroke.linecap() != usvg::LineCap::Butt
                        || stroke.linejoin() != usvg::LineJoin::Miter
                    {
                        if raster_policy == RasterPolicy::Reject {
                            return Err(
                                "SVG stroke caps and joins other than butt/miter are not supported yet"
                                    .into(),
                            );
                        }
                        // The centerline is kept; only its drawn width is squared.
                        content.changes.simplified_strokes += 1;
                    }
                    let scale = match uniform_stroke_scale(transform) {
                        Ok(scale) => scale,
                        Err(error) if raster_policy == RasterPolicy::Reject => return Err(error),
                        // The path itself takes the whole transform exactly; only its
                        // drawn width, which the file varies by direction, becomes one
                        // value that keeps the stroked area.
                        Err(error) => {
                            let scale = area_stroke_scale(transform).ok_or(error)?;
                            content.changes.evened_strokes += 1;
                            scale
                        }
                    };
                    (
                        Some(paint_color(stroke.paint(), "stroke", lenient, &mut effect)?),
                        stroke.width().get() as f64 * scale * MM_PER_INCH / SVG_DPI,
                    )
                } else {
                    (None, 0.)
                };
                content.changes.unhandled_effects += usize::from(lenient && effect);
                let source = sources.get(path.id());
                let mut centers = Vec::new();
                if let Some(source) = source {
                    let local = if source.ellipse {
                        let bounds = path.data().bounds();
                        vec![kurbo::Point::new(
                            bounds.x() as f64 + bounds.width() as f64 / 2.,
                            bounds.y() as f64 + bounds.height() as f64 / 2.,
                        )]
                    } else {
                        source.centers.clone()
                    };
                    for center in local {
                        centers.push([
                            (transform.sx as f64 * center.x
                                + transform.kx as f64 * center.y
                                + transform.tx as f64)
                                * MM_PER_INCH
                                / SVG_DPI,
                            (transform.ky as f64 * center.x
                                + transform.sy as f64 * center.y
                                + transform.ty as f64)
                                * MM_PER_INCH
                                / SVG_DPI,
                        ]);
                    }
                }
                let (group, group_ids) = match source {
                    Some(source) => groups.register_ancestors(source.node)?,
                    None => (groups.container(), Vec::new()),
                };
                if shaded {
                    let name = source
                        .and_then(|s| s.node.attribute("id"))
                        .unwrap_or(path.id());
                    let drawn = content.shading(node, name, path.is_visible(), group, output)?;
                    if !drawn {
                        // Nothing to draw: say the shading was not kept.
                        content.changes.unhandled_effects += 1;
                    }
                    // The picture already holds an outline drawn by the file;
                    // without one there is no vector left to bring in.
                    if stroke.is_none() {
                        continue;
                    }
                    if output.len() >= MAX_IMPORTED_PATHS {
                        return Err("SVG contains more than 1,000 paths".into());
                    }
                }
                output.push(ImportedPath {
                    name: source
                        .map(|s| s.node.attribute("id").unwrap_or("").to_owned())
                        .unwrap_or_else(|| path.id().to_owned()),
                    centers,
                    ops,
                    fill,
                    source_fill_rule: path
                        .fill()
                        .filter(|fill| fill.rule() == usvg::FillRule::EvenOdd)
                        .map(|_| crate::fill::FillRule::EvenOdd),
                    stroke,
                    stroke_width_mm,
                    visible: path.is_visible(),
                    group_ids,
                    group,
                    extra: Extra::None,
                });
            }
            usvg::Node::Image(image) if raster_policy == RasterPolicy::Complete => {
                if output.len() >= MAX_IMPORTED_PATHS {
                    return Err("SVG contains more than 1,000 paths".into());
                }
                content.picture(image, groups, output)?;
            }
            usvg::Node::Image(_) if raster_policy == RasterPolicy::VectorsOnly => {}
            _ if lenient => content.changes.omitted_elements += 1,
            _ => return Err("SVG contains unsupported non-path artwork".into()),
        }
    }
    Ok(())
}

fn collective_bounds(paths: &[ImportedPath]) -> Result<kurbo::Rect, String> {
    let mut bounds: Option<kurbo::Rect> = None;
    for path in paths {
        let next = Geometry::Path {
            ops: path.ops.clone(),
        }
        .path([0., 0.], [1., 1.])
        .bounding_box();
        if !next.x0.is_finite()
            || !next.y0.is_finite()
            || !next.x1.is_finite()
            || !next.y1.is_finite()
        {
            return Err("SVG path bounds are not finite".into());
        }
        bounds = Some(bounds.map_or(next, |current| current.union(next)));
    }
    bounds.ok_or_else(|| "SVG contains no supported vector paths".into())
}

fn normalize_ops(ops: &mut [Op], origin: [f64; 2], size: [f64; 2]) {
    let normalize = |point: &mut [f64; 2]| {
        point[0] = (point[0] - origin[0]) / size[0];
        point[1] = (point[1] - origin[1]) / size[1];
    };
    for op in ops {
        match op {
            Op::M(a) | Op::L(a) => normalize(a),
            Op::Q(a, b) => {
                normalize(a);
                normalize(b);
            }
            Op::C(a, b, c) => {
                normalize(a);
                normalize(b);
                normalize(c);
            }
            Op::Z => {}
        }
    }
}

/// The colour of a paint. A gradient or pattern is refused by the strict entry;
/// the reviewed import flags it and stands in a gradient's first colour, or
/// black for a pattern.
fn paint_color(
    paint: &usvg::Paint,
    role: &str,
    lenient: bool,
    effect: &mut bool,
) -> Result<[u8; 3], String> {
    let first = |stops: &[usvg::Stop]| {
        stops.first().map_or([0, 0, 0], |stop| {
            let color = stop.color();
            [color.red, color.green, color.blue]
        })
    };
    let stand_in = match paint {
        usvg::Paint::Color(color) => return Ok([color.red, color.green, color.blue]),
        _ if !lenient => return Err(format!("SVG {role} paint must be a solid color")),
        usvg::Paint::LinearGradient(gradient) => first(gradient.stops()),
        usvg::Paint::RadialGradient(gradient) => first(gradient.stops()),
        usvg::Paint::Pattern(_) => [0, 0, 0],
    };
    *effect = true;
    Ok(stand_in)
}

/// Whether a group carries an effect that is not kept. A faded picture is
/// already reported with the pictures.
fn group_effect(group: &usvg::Group) -> bool {
    let lone_picture = matches!(group.children(), [usvg::Node::Image(_)]);
    group.clip_path().is_some()
        || group.mask().is_some()
        || !group.filters().is_empty()
        || (group.opacity().get() < 1. && !lone_picture)
}

fn uniform_stroke_scale(transform: tiny_skia::Transform) -> Result<f64, String> {
    let x = (transform.sx as f64).hypot(transform.ky as f64);
    let y = (transform.kx as f64).hypot(transform.sy as f64);
    let dot = transform.sx as f64 * transform.kx as f64 + transform.ky as f64 * transform.sy as f64;
    let scale = x.max(y).max(1.);
    if x <= 0. || y <= 0. || (x - y).abs() > scale * 1e-5 || dot.abs() > scale * scale * 1e-5 {
        return Err(
            "A stroked SVG path uses non-uniform scale or skew; preserving its width requires outlining the stroke first"
                .into(),
        );
    }
    Ok((x + y) / 2.)
}

/// The single scale that keeps a stretched or skewed stroke's area. `None` for
/// a transform that flattens the path.
fn area_stroke_scale(transform: tiny_skia::Transform) -> Option<f64> {
    let determinant =
        transform.sx as f64 * transform.sy as f64 - transform.kx as f64 * transform.ky as f64;
    let scale = determinant.abs().sqrt();
    (scale.is_finite() && scale > 0.).then_some(scale)
}

/// The strict entry refuses what the import cannot keep. The reviewed import
/// refuses nothing here: it returns how many scripts and animations it ignores,
/// and counts every other effect on the artwork as it is read.
fn reject_unsupported_source(text: &str, raster_policy: RasterPolicy) -> Result<usize, String> {
    let document = usvg::roxmltree::Document::parse(text)
        .map_err(|error| format!("SVG XML parse failed: {error}"))?;
    let strict = raster_policy == RasterPolicy::Reject;
    let unused_definitions = !definitions::used(&document);
    let mut ignored = 0;
    for node in document.descendants().filter(|node| node.is_element()) {
        let tag = node.tag_name().name().to_ascii_lowercase();
        if !strict {
            ignored += usize::from(matches!(
                tag.as_str(),
                "script" | "animate" | "animatetransform" | "animatemotion" | "set"
            ));
            continue;
        }
        // An unused definition draws nothing. A stylesheet or script inside one
        // would still act on the whole file.
        if unused_definitions
            && definitions::within(node)
            && !matches!(
                tag.as_str(),
                "style" | "script" | "animate" | "animatetransform" | "set"
            )
        {
            continue;
        }
        // Pictures and text, with everything inside them, are handled apart.
        if !strict && node.ancestors().skip(1).any(replaceable) {
            continue;
        }
        let reason = match tag.as_str() {
            "text" | "tspan" => {
                (strict || tag != "text").then_some("text; convert text to paths first")
            }
            "image" => strict.then_some("embedded or linked images"),
            "use" | "symbol" => Some("reused symbol instances"),
            "filter" | "feblend" | "fegaussianblur" | "fecolormatrix" => Some("filters"),
            "mask" => Some("masks"),
            "clippath" => Some("clip paths"),
            "lineargradient" | "radialgradient" | "pattern" => Some("gradients or patterns"),
            "style" => Some("stylesheet blocks"),
            "script" | "animate" | "animatetransform" | "set" => Some("scripts or animation"),
            _ => None,
        };
        if let Some(reason) = reason {
            return Err(format!("SVG import does not support {reason}"));
        }
        if replaceable(node) {
            continue;
        }
        if let Some((name, styled)) = unkept_effect(node) {
            return Err(if styled {
                "SVG inline style contains an unsupported effect".into()
            } else {
                match name.as_str() {
                    "filter" | "mask" | "clip-path" => {
                        format!("SVG import does not support the {name} effect")
                    }
                    "stroke-dasharray" => "SVG dashed strokes are not supported yet".into(),
                    _ => "SVG transparency is not supported yet".into(),
                }
            });
        }
    }
    Ok(ignored)
}

/// The first property of an element that asks for an effect the import cannot
/// keep, and whether the inline style declares it.
fn unkept_effect(node: usvg::roxmltree::Node<'_, '_>) -> Option<(String, bool)> {
    // Presentation attributes first, then the declarations that override
    // them, so each property is judged by the value that applies.
    let mut properties = std::collections::BTreeMap::new();
    for attribute in node.attributes().filter(|a| a.name() != "style") {
        properties.insert(
            attribute.name().to_ascii_lowercase(),
            (attribute.value().trim().to_ascii_lowercase(), false),
        );
    }
    let style = node.attribute("style").unwrap_or("").to_ascii_lowercase();
    for declaration in style.split(';') {
        if let Some((name, value)) = declaration.split_once(':') {
            let value = value.trim().trim_end_matches("!important").trim();
            properties.insert(name.trim().to_owned(), (value.to_owned(), true));
        }
    }
    // A paint declared absent makes its own opacity and dashes moot.
    let moot = |paint: &str| properties.get(paint).is_some_and(|(v, _)| v == "none");
    properties
        .iter()
        .find(|(name, (value, _))| {
            let irrelevant = match name.as_str() {
                "fill-opacity" => moot("fill"),
                "stroke-opacity" | "stroke-dasharray" => moot("stroke"),
                _ => false,
            };
            !irrelevant && unsupported_effect(name, value)
        })
        .map(|(name, (_, styled))| (name.clone(), *styled))
}

/// Pictures and text: elements an import may leave out or bring in its own way.
fn replaceable(node: usvg::roxmltree::Node<'_, '_>) -> bool {
    let name = node.tag_name().name();
    node.is_element() && (name.eq_ignore_ascii_case("image") || name.eq_ignore_ascii_case("text"))
}

/// Whether a presentation property, as written, changes how artwork looks in a
/// way the import cannot keep.
fn unsupported_effect(name: &str, value: &str) -> bool {
    match name {
        "filter" | "mask" | "clip-path" | "stroke-dasharray" => value != "none",
        "opacity" | "fill-opacity" | "stroke-opacity" => {
            let (number, whole) = match value.strip_suffix('%') {
                Some(number) => (number, 100.0),
                None => (value, 1.0),
            };
            !number
                .trim()
                .parse::<f64>()
                .is_ok_and(|number| number >= whole)
        }
        _ => false,
    }
}

/// The source with pictures and text prepared for the reader.
struct Rewritten {
    /// `None` when the file needs no change.
    source: Option<String>,
    texts: Vec<Vec<content::Run>>,
    omitted_texts: usize,
    omitted_images: usize,
    omitted_elements: usize,
    /// Text brought in without an effect the file gives it.
    plain_texts: usize,
    opaque_images: usize,
    pictures: usize,
}

fn rewrite(text: &str, raster_policy: RasterPolicy) -> Result<Rewritten, String> {
    let document = usvg::roxmltree::Document::parse(text)
        .map_err(|error| format!("SVG XML parse failed: {error}"))?;
    let mut result = Rewritten {
        source: None,
        texts: Vec::new(),
        omitted_texts: 0,
        omitted_images: 0,
        omitted_elements: 0,
        plain_texts: 0,
        opaque_images: 0,
        pictures: 0,
    };
    if raster_policy == RasterPolicy::Reject {
        return Ok(result);
    }
    let complete = raster_policy == RasterPolicy::Complete;
    let mut edits = Vec::new();
    // Definitions that reach this point are unused: nothing in them is drawn.
    let reused = |node: &usvg::roxmltree::Node<'_, '_>| {
        node.is_element() && node.tag_name().name().eq_ignore_ascii_case("use")
    };
    for node in document.descendants().filter(|node| {
        (replaceable(*node) || reused(node))
            && !node
                .ancestors()
                .skip(1)
                .any(|above| replaceable(above) || reused(&above))
            && !definitions::within(*node)
    }) {
        if reused(&node) {
            // A reused instance is left out, and counted, rather than refused.
            result.omitted_elements += 1;
            edits.push((node.range(), String::new()));
        } else if node.tag_name().name().eq_ignore_ascii_case("image") {
            if complete && content::embedded_picture(node) {
                result.pictures += 1;
                let faded = node
                    .attribute("style")
                    .into_iter()
                    .flat_map(|style| style.split(';'))
                    .filter_map(|declaration| declaration.split_once(':'))
                    .chain(node.attribute("opacity").map(|value| ("opacity", value)))
                    .any(|(name, value)| {
                        name.trim() == "opacity" && unsupported_effect("opacity", value.trim())
                    });
                result.opaque_images += usize::from(faded);
            } else {
                result.omitted_images += 1;
                edits.push((node.range(), String::new()));
            }
        } else if content::blank(node) {
            edits.push((node.range(), String::new()));
        } else if let Some(runs) = complete.then(|| content::runs(node)).flatten() {
            // An invisible path in its place learns the text's full transform.
            let source = &text[node.range()];
            let prefix = source[1..]
                .split_once("text")
                .map_or("", |(prefix, _)| prefix);
            let transform = node
                .attribute("transform")
                .map(|value| format!(" transform=\"{}\"", value.replace('"', "")))
                .unwrap_or_default();
            edits.push((
                node.range(),
                format!(
                    "<{prefix}path {}=\"{}\" d=\"M0 0L1 0L0 1\" fill=\"none\" stroke=\"#000000\"{transform}/>",
                    content::MARKER,
                    result.texts.len()
                ),
            ));
            result.texts.push(runs);
            let effect = node
                .descendants()
                .filter(|part| part.is_element())
                .any(|part| unkept_effect(part).is_some());
            result.plain_texts += usize::from(effect);
        } else {
            result.omitted_texts += 1;
            edits.push((node.range(), String::new()));
        }
    }
    if !edits.is_empty() {
        let mut source = text.to_owned();
        for (range, replacement) in edits.into_iter().rev() {
            source.replace_range(range, &replacement);
        }
        result.source = Some(source);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality884_cancel_after_svg_parse_stops_before_decoding_or_collecting_paths() {
        let png = picture_data();
        for (body, pixels) in [
            (r#"<path d="M1 1L4 2L8 7Z"/>"#.to_string(), 0),
            (
                format!(r#"<image width="2" height="1" xlink:href="{png}"/>"#),
                2,
            ),
        ] {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">{body}</svg>"#
            );
            let tree = usvg::Tree::from_data(svg.as_bytes(), &usvg::Options::default()).unwrap();
            for stopped in [false, true] {
                let cancel = std::sync::atomic::AtomicBool::new(stopped);
                let mut content = Content {
                    cancel: &cancel,
                    pixels: 11,
                    ..Content::strict()
                };
                let mut paths = Vec::new();
                let result = walk(
                    tree.root(),
                    RasterPolicy::Complete,
                    &Default::default(),
                    &mut groups::GroupTree::default(),
                    &mut paths,
                    &mut content,
                );
                if stopped {
                    assert_eq!(result, Err("Import cancelled".into()));
                    assert!(paths.is_empty());
                    assert_eq!(content.pixels, 11);
                } else {
                    result.unwrap();
                    assert_eq!(paths.len(), 1);
                    assert_eq!(content.pixels, 11 + pixels);
                }
            }
        }
    }

    #[test]
    fn neutral_editor_styles_import_and_real_effects_stay_refused() {
        let svg = |body: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm" viewBox="0 0 20 20">{body}</svg>"#
            )
        };
        let path = |style: &str| svg(&format!(r#"<path style="{style}" d="M1 1H19V19"/>"#));
        let accepts = |source: String| {
            propose(
                source.as_bytes(),
                &Document::default(),
                RasterPolicy::Reject,
                None,
            )
            .is_ok()
        };
        // Neutral values, and opacity or dashes of a paint that is absent.
        for style in [
            "fill:none;stroke:#000000;stroke-opacity:1;stroke-dasharray:none;opacity:1",
            "fill:none;fill-opacity:0.895551;stroke:#000000;stroke-width:0.5",
            "fill:#000000;stroke:none;stroke-opacity:0.2;stroke-dasharray:2 1",
        ] {
            assert!(accepts(path(style)), "{style}");
        }
        for style in [
            "fill:none;stroke:#000000;stroke-opacity:0.5",
            "fill:#000000;fill-opacity:0.5",
            "stroke:#000000;opacity:0.2",
            "fill:none;stroke:#000000;stroke-dasharray:2 1",
            "fill:#000000;filter:url(#a)",
        ] {
            assert!(!accepts(path(style)), "{style}");
        }
    }

    #[test]
    fn reviewed_import_counts_omitted_text_and_squared_strokes_without_moving_paths() {
        let source = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm" viewBox="0 0 20 20">
            <path fill="none" stroke="#000000" stroke-linejoin="bevel" d="M1 1H19V19"/>
            <path fill="none" stroke="#000000" d="M1 19H10"/>
            <text style="fill-opacity:0.5" x="2" y="10"><tspan x="2" y="10">Atom</tspan></text>
        </svg>"##;
        let document = Document::default();
        assert!(propose(source, &document, RasterPolicy::Reject, None).is_err());
        let proposal = propose(source, &document, RasterPolicy::VectorsOnly, None).unwrap();
        let inspection = proposal.inspection();
        assert_eq!(inspection.vector_path_count, 2);
        assert_eq!(
            inspection.changes,
            SvgChanges {
                omitted_texts: 1,
                simplified_strokes: 1,
                ..Default::default()
            }
        );
        let mut adopted = Document::default();
        assert_eq!(adopt(proposal, &mut adopted).unwrap(), 2);
        let bounds = adopted
            .objects
            .iter()
            .map(|object| object.path().bounding_box())
            .reduce(|a, b| a.union(b))
            .unwrap();
        assert!((bounds.width() - 18.).abs() < 1e-5 && (bounds.height() - 18.).abs() < 1e-5);
    }

    #[test]
    fn quality870_ordinary_svg_keeps_image_extent() {
        let mut d = Document::default();
        d.add(
            "Picture",
            Geometry::Image {
                width: 2,
                height: 1,
                rgba: vec![0, 20, 50, 255, 90, 120, 222, 255].into(),
            },
            [10., 15.],
            [40., 30.],
        );
        let svg = export(&d).unwrap();
        let (copy, _) = complete(&svg);
        let b = copy.objects[0].path().bounding_box();
        assert!(
            (b.width() - 40.).abs() < 1e-4 && (b.height() - 30.).abs() < 1e-4,
            "{b:?}"
        );

        // Import recenters the drawing, so compare the four ordered offsets.
        let corners = |image: &Object| {
            let at = |u: f64, v: f64| {
                image.placement.map_point(kurbo::Point::new(
                    image.origin[0] + u * image.size[0],
                    image.origin[1] + v * image.size[1],
                ))
            };
            [at(0., 0.), at(1., 0.), at(1., 1.), at(0., 1.)].map(|p| p - at(0.5, 0.5))
        };
        let center = d.objects[0].bounds().center();
        d.objects[0].placement = d.objects[0]
            .placement
            .rotate_about_world(0.37, center)
            .unwrap();
        for mirror in [false, true] {
            if mirror {
                d.objects[0].placement = d.objects[0]
                    .placement
                    .mirror_about_world(crate::placement::MirrorAxis::Vertical, center)
                    .unwrap();
            }
            let (copy, _) = complete(&export(&d).unwrap());
            for (a, b) in corners(&d.objects[0])
                .into_iter()
                .zip(corners(&copy.objects[0]))
            {
                assert!((a - b).hypot() < 1e-4, "{a:?} {b:?}");
            }
        }
    }

    fn complete(source: &str) -> (Document, SvgInspection) {
        let mut document = Document::default();
        let proposal = propose(source.as_bytes(), &document, RasterPolicy::Complete, None).unwrap();
        let inspection = proposal.inspection();
        document.objects.clear();
        adopt(proposal, &mut document).unwrap();
        document.validate().unwrap();
        (document, inspection)
    }

    fn picture_data() -> String {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(2, 1, vec![0, 0, 0, 255, 255, 255, 255, 255]).unwrap(),
        )
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
        format!("data:image/png;base64,{}", base64(&bytes.into_inner()))
    }

    #[test]
    fn quality884_gradient_never_masks_an_omitted_embedded_picture() {
        let data = picture_data();
        // Just the PNG signature. The reader cannot recover the dimensions.
        let broken =
            r#"<image width="1" height="1" xlink:href="data:image/png;base64,iVBORw0KGgo="/>"#;
        let picture = format!(r#"<image width="2" height="1" xlink:href="{data}"/>"#);
        let gradient = r##"<rect x="3" y="3" width="1" height="1" fill="url(#g)"/>"##;
        for (body, imported, shaded, omitted) in [
            (broken.to_owned(), 0, 0, 1),
            (format!("{picture}{gradient}"), 2, 1, 0),
            (format!("{broken}{gradient}"), 1, 1, 1),
            (format!("{gradient}{broken}{picture}"), 2, 1, 1),
            (format!("{broken}{broken}{gradient}"), 1, 1, 2),
        ] {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10mm" height="10mm" viewBox="0 0 10 10">
                <defs><linearGradient id="g"><stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/></linearGradient></defs>
                <path d="M0 0H2V3Z"/>{body}</svg>"##
            );
            let proposal = propose(
                svg.as_bytes(),
                &Document::default(),
                RasterPolicy::Complete,
                None,
            )
            .unwrap();
            let review = proposal.inspection();
            assert_eq!(review.changes.imported_images, imported);
            assert_eq!(review.changes.gradient_images, shaded);
            assert_eq!(review.raster_image_count, omitted, "{body}");
        }
    }

    #[test]
    fn reviewed_import_keeps_pictures_in_place_and_never_opens_links() {
        let data = picture_data();
        let source = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100mm" height="80mm" viewBox="0 0 100 80">
              <path fill="none" stroke="#000000" d="M0 0H10V10"/>
              <g transform="translate(5,3)"><image x="20" y="10" width="40" height="30" preserveAspectRatio="none" style="opacity:0.2" xlink:href="{data}"/></g>
              <image x="1" y="1" width="5" height="5" xlink:href="/etc/hosts"/>
              <image x="0" y="0" width="20" height="10" transform="rotate(90 50 40)" preserveAspectRatio="none" xlink:href="{data}"/>
            </svg>"##
        );
        let (document, inspection) = complete(&source);
        assert_eq!(inspection.raster_image_count, 1);
        assert_eq!(inspection.changes.imported_images, 2);
        assert_eq!(inspection.changes.opaque_images, 1);
        assert!(inspection.changes.needs_review());
        assert_eq!(document.objects.len(), 3);
        let path = &document.objects[0];
        let upright = &document.objects[1];
        let turned = &document.objects[2];
        let Geometry::Image { width, height, .. } = &upright.geometry else {
            panic!("picture expected")
        };
        assert_eq!((*width, *height), (2, 1));
        assert!(!upright.processing_assigned);
        assert!(upright.placement.is_identity());
        // Relative to the vector path, the picture keeps its place and size.
        let anchor = path.path().bounding_box();
        let bounds = upright.path().bounding_box();
        for (actual, expected) in [
            (bounds.x0 - anchor.x0, 25.),
            (bounds.y0 - anchor.y0, 13.),
            (bounds.width(), 40.),
            (bounds.height(), 30.),
        ] {
            assert!((actual - expected).abs() < 1e-3, "{actual} {expected}");
        }
        // A quarter turn about (50,40) takes the 20x10 box to x 80..90, y -10..10.
        let bounds = turned.path().bounding_box();
        for (actual, expected) in [
            (bounds.x0 - anchor.x0, 80.),
            (bounds.y0 - anchor.y0, -10.),
            (bounds.width(), 10.),
            (bounds.height(), 20.),
        ] {
            assert!((actual - expected).abs() < 1e-3, "{actual} {expected}");
        }
        assert!(!turned.placement.is_identity());
    }

    #[test]
    fn reviewed_import_turns_positioned_text_into_editable_text() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="80mm" viewBox="0 0 100 80">
          <path fill="none" stroke="#000000" d="M0 0H10"/>
          <g transform="translate(10,20)"><text style="font-size:10px;font-family:'No Such Face';text-anchor:middle" x="40" y="30" xml:space="preserve"><tspan x="40" y="30">Nucleo</tspan></text></g>
          <text font-size="8" x="5" y="60" transform="rotate(30 5 60)">Tilted</text>
          <text font-size="8" x="5" y="70"><textPath>Curved</textPath></text>
        </svg>"##;
        let (document, inspection) = complete(source);
        assert_eq!(inspection.changes.omitted_texts, 1);
        assert_eq!(
            inspection.changes.missing_fonts,
            vec![MissingFont {
                family: "No Such Face".to_owned(),
                texts: vec!["Nucleo".to_owned()]
            }]
        );
        assert_eq!(document.objects.len(), 3);
        let anchor = document.objects[0].path().bounding_box();
        let text = &document.objects[1];
        let Some(crate::document::ContentSource::Text(content)) = &text.content_source else {
            panic!("editable text expected")
        };
        assert_eq!(content.content, "Nucleo");
        assert_eq!(content.font_family, "Roboto");
        assert_eq!(content.horizontal_align, 1);
        // Roboto capitals are about 0.71 of the 10 mm em.
        assert!(
            (content.height_mm - 7.1).abs() < 0.1,
            "{}",
            content.height_mm
        );
        assert!(text.placement.is_identity());
        let bounds = text.path().bounding_box();
        // Centered on x 50, standing on the baseline at y 50.
        assert!(
            (bounds.center().x - anchor.x0 - 50.).abs() < 0.5,
            "{bounds:?}"
        );
        assert!((bounds.y1 - anchor.y0 - 50.).abs() < 0.3, "{bounds:?}");
        // Editing it again redraws it where it is.
        let redrawn = crate::commands::text::layout(content, &Default::default()).unwrap();
        assert!((redrawn.width_mm - bounds.width()).abs() < 1e-6);
        let tilted = &document.objects[2];
        assert!(!tilted.placement.is_identity());
        let bounds = tilted.path().bounding_box();
        assert!(bounds.height() > 10. && (bounds.x0 - anchor.x0 - 5.).abs() < 3.);
    }

    #[test]
    fn evenodd_import_preserves_holes_geometry_and_persistence() {
        let source = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm" viewBox="0 0 20 20"><path fill="black" fill-rule="evenodd" d="M0 0H20V20H0Z M5 5H15V15H5Z"/></svg>"#;
        let mut document = Document::default();
        import(source, &mut document).unwrap();
        let original_geometry = document.objects[0].geometry.clone();
        let object = &mut document.objects[0];
        object.origin = [0., 0.];
        object.size = [20., 20.];
        assert!(object.uses_even_odd_fill());
        let exported = export(&document).unwrap();
        assert!(exported.contains("fill-rule=\"evenodd\""));
        let pixels = render(&exported, 300, 220).unwrap();
        assert_eq!(pixels[(10 * 300 + 10) * 4 + 3], 0);
        assert_eq!(pixels[(2 * 300 + 2) * 4 + 3], 255);
        let loaded: Document =
            serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(loaded, document);
        assert_eq!(loaded.objects[0].geometry, original_geometry);
        document.objects[0].source_fill_rule = None;
        let solid = render(&export(&document).unwrap(), 300, 220).unwrap();
        assert_eq!(solid[(10 * 300 + 10) * 4 + 3], 255);
    }

    #[test]
    fn audit_malformed_svg_preserves_existing_document() {
        let mut document = Document::default();
        document.add("Existing", Geometry::Rectangle, [3., 4.], [5., 6.]);
        let before = document.clone();
        let invalid: &[&[u8]] = &[b"\xff\xfe", b"<svg", b"<svg><path></svg>", b"<svg><g>"];
        for bytes in invalid {
            assert!(import(bytes, &mut document).is_err());
            assert_eq!(document, before);
        }
    }

    #[test]
    fn production_svg_never_serializes_reference_markers_or_paths() {
        let mut document = Document::default();
        let id = document.add(
            "Reference marker",
            Geometry::Path {
                ops: vec![Op::M([0., 0.])],
            },
            [12., 14.],
            [1e-9; 2],
        );
        document
            .set_processing_policy(
                &[id],
                crate::document::ArtworkProcessingPolicy::ReferenceOnly,
            )
            .unwrap();
        assert!(object_svg(&document.objects[0]).is_empty());
        let svg = export(&document).unwrap();
        assert!(!svg.contains("<path"));
        assert!(!svg.contains("<circle"));
        assert!(document.objects[0].visible);
    }

    #[test]
    fn svg_import_retains_mm_cubic_stroke_without_assigning_processing() {
        let mut document = Document::default();
        import(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="40mm" viewBox="0 0 80 40"><path id="curve" d="M0 0 C10 0 70 40 80 40" fill="none" stroke="#ff0000" stroke-width="1"/></svg>"##,
            &mut document,
        )
        .unwrap();
        assert!((document.objects[0].size[0] - 80.).abs() < 0.001);
        assert!((document.objects[0].stroke_width_mm - 1.).abs() < 0.001);
        assert_eq!(document.objects[0].name, "curve");
        assert_eq!(document.objects[0].color, [255, 0, 0]);
        assert!(!document.objects[0].processing_assigned);
        assert_eq!(document.layers.len(), 1);
        let provenance = document.objects[0].imported_source.as_ref().unwrap();
        assert_eq!(provenance.element_id.as_deref(), Some("curve"));
        assert_eq!(provenance.format, ImportedFormat::Svg);
        assert_eq!(provenance.source_sha256.len(), 64);
        assert!(document.objects[0]
            .path()
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::CurveTo(..))));
        let exported = export(&document).unwrap();
        assert!(exported.contains("stroke-width=\"1"));
        assert!(exported.contains('C'));
    }

    #[test]
    fn proposal_centers_collective_artwork_not_the_svg_canvas_and_keeps_groups() {
        let mut document = Document::default();
        let bytes = br##"<svg xmlns="http://www.w3.org/2000/svg" width="200mm" height="100mm" viewBox="0 0 200 100"><g id="outer"><g id="inner"><path id="small" d="M10 20 L30 20 L30 40 Z" fill="#123456"/></g></g></svg>"##;
        let proposal = propose(bytes, &document, RasterPolicy::VectorsOnly, None).unwrap();
        let inspection = proposal.inspection();
        assert!((inspection.document_size_mm[0] - 200.).abs() < 0.001);
        assert!((inspection.document_size_mm[1] - 100.).abs() < 0.001);
        assert_eq!(inspection.vector_path_count, 1);
        assert_eq!(inspection.raster_image_count, 0);
        adopt(proposal, &mut document).unwrap();
        let object = &document.objects[0];
        assert!((object.size[0] - 20.).abs() < 0.001);
        assert!((object.size[1] - 20.).abs() < 0.001);
        assert!((object.origin[0] - 140.).abs() < 0.001);
        assert!((object.origin[1] - 100.).abs() < 0.001);
        assert_eq!(object.fill, Some([0x12, 0x34, 0x56]));
        assert_eq!(
            object.imported_source.as_ref().unwrap().group_ids,
            ["outer", "inner"]
        );
        let [file, outer, inner] = document.groups.as_slice() else {
            panic!("expected both single-member groups");
        };
        assert_eq!(outer.name, "outer");
        assert_eq!(inner.name, "inner");
        assert_eq!(outer.parent_id, Some(file.id));
        assert_eq!(inner.parent_id, Some(outer.id));
        assert_eq!(outer.member_ids, [object.id]);
        assert_eq!(inner.member_ids, [object.id]);
    }

    #[test]
    fn svg_groups_keep_source_identity_without_requiring_names_or_ids() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:i="http://www.inkscape.org/namespaces/inkscape" width="40mm" height="20mm" viewBox="0 0 40 20">
            <g id="tile" transform="translate(2 3)">
                <g i:label="Detail"><rect id="first" x="1" y="1" width="4" height="4"/></g>
                <g i:label="Detail"><rect id="second" x="10" y="1" width="4" height="4"/></g>
                <g><rect id="third" x="16" y="1" width="4" height="4"/></g>
                <g id="empty"/>
                <g id="hidden" display="none"><rect width="10" height="10"/></g>
            </g>
            <path d="M28 1h4v4h-4Z" transform="translate(1 1)"/>
        </svg>"##;
        let mut doc = Document::default();
        assert_eq!(import(svg, &mut doc).unwrap(), 4);
        let [file, root, first, second, third] = doc.groups.as_slice() else {
            panic!("expected a parent and three separate children");
        };
        let objects: Vec<_> = doc.objects.iter().map(|object| object.id).collect();
        assert_eq!(file.member_ids, objects);
        assert_eq!(root.parent_id, Some(file.id));
        assert_eq!(root.member_ids, objects[..3]);
        assert_eq!(first.name, "Detail");
        assert_eq!(second.name, "Detail");
        assert_eq!(third.name, "SVG group 4");
        for (index, group) in [first, second, third].into_iter().enumerate() {
            assert_eq!(group.parent_id, Some(root.id));
            assert_eq!(group.member_ids, [objects[index]]);
        }
        assert!(doc.group_unit_in(objects[3], Some(file.id)).is_none());
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("grouped.spark");
        doc.save(&file).unwrap();
        let reopened = Document::load(&file).unwrap();
        assert_eq!(reopened.groups, doc.groups);
        assert_eq!(reopened.objects, doc.objects);
    }

    #[test]
    fn svg_group_depth_limit_rejects_without_publishing_objects() {
        let svg = |depth: usize| {
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20mm\" height=\"20mm\" viewBox=\"0 0 20 20\">{}<rect width=\"10\" height=\"10\"/>{}</svg>",
                "<g>".repeat(depth),
                "</g>".repeat(depth),
            )
        };
        let mut doc = Document::default();
        let limit = crate::document::MAX_GROUP_DEPTH;
        import(svg(limit - 1).as_bytes(), &mut doc).unwrap();
        assert_eq!(doc.groups.len(), limit);
        let before = doc.clone();
        assert!(import(svg(limit).as_bytes(), &mut doc)
            .unwrap_err()
            .contains("group hierarchy"));
        assert_eq!(doc, before);
    }

    #[test]
    fn raster_requires_an_explicit_vectors_only_decision() {
        let bytes = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><path d="M0 0L10 10"/><image href="data:image/png;base64,iVBORw0KGgo=" width="1" height="1"/></svg>"##;
        let pending =
            propose(bytes, &Document::default(), RasterPolicy::VectorsOnly, None).unwrap();
        let inspection = pending.inspection();
        assert_eq!(inspection.raster_image_count, 1);
        assert!(
            propose(bytes, &Document::default(), RasterPolicy::Reject, None)
                .unwrap_err()
                .contains("images")
        );
        let mut document = Document::default();
        assert_eq!(adopt(pending, &mut document).unwrap(), 1);
        assert!(!document.objects[0].processing_assigned);
    }

    #[test]
    fn stale_proposal_is_rejected_without_mutation() {
        let bytes = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><path d="M0 0L10 10"/></svg>"##;
        let mut document = Document::default();
        let proposal = propose(bytes, &document, RasterPolicy::Reject, None).unwrap();
        document.set_page_size([300., 300.]).unwrap();
        let before = document.clone();
        assert!(adopt(proposal, &mut document).is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn unsupported_import_is_specific_and_atomic() {
        let fixtures: &[(&[u8], &str)] = &[
            (br#"<svg><text>Bad</text></svg>"#, "text"),
            (
                br#"<svg><path d="M0 0L1 1" stroke="red" stroke-dasharray="1 1"/></svg>"#,
                "dashed",
            ),
            (
                br#"<svg><path d="M0 0L1 1" stroke="red" transform="scale(2 1)"/></svg>"#,
                "non-uniform",
            ),
        ];
        for (fixture, expected) in fixtures {
            let mut document = Document::demo();
            let before = document.clone();
            let error = import(fixture, &mut document).unwrap_err();
            assert!(error.to_lowercase().contains(expected), "{error}");
            assert_eq!(before, document);
        }
    }

    #[test]
    fn stretched_stroke_keeps_its_exact_path_and_is_reported_730() {
        let source = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100"><path d="M0 0L10 0L10 10" style="stroke:#ff0000;stroke-width:0.4;fill:none" transform="matrix(4,0,0,-1,5,50)"/></svg>"##;
        let document = Document::default();
        // The strict entry still refuses rather than change a drawn width unseen.
        assert!(propose(source, &document, RasterPolicy::Reject, None)
            .unwrap_err()
            .contains("non-uniform"));
        for policy in [RasterPolicy::Complete, RasterPolicy::VectorsOnly] {
            let proposal = propose(source, &document, policy, None).unwrap();
            let inspection = proposal.inspection();
            assert_eq!(inspection.changes.evened_strokes, 1);
            assert!(inspection.changes.needs_review());
            // 10 units stretched four times across, unchanged in height.
            assert!((proposal.size[0] - 40.).abs() < 1e-4, "{:?}", proposal.size);
            assert!((proposal.size[1] - 10.).abs() < 1e-4, "{:?}", proposal.size);
            assert!((proposal.source_origin[0] - 5.).abs() < 1e-4);
            assert!((proposal.source_origin[1] - 40.).abs() < 1e-4);
            // sqrt(4 * 1) keeps the stroked area.
            assert!((proposal.paths[0].stroke_width_mm - 0.8).abs() < 1e-5);
        }
        let flat = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100"><path d="M0 0L10 10" stroke="red" transform="matrix(1,1,1,1,0,0)"/></svg>"##;
        assert!(propose(flat, &document, RasterPolicy::Complete, None).is_err());
    }

    #[test]
    fn a_gradient_fill_comes_in_as_a_picture_of_the_shaded_shape_748() {
        let svg = |attributes: &str| {
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100"><defs><linearGradient id="g"><stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/></linearGradient></defs><rect {attributes} x="10" y="20" width="30" height="40"/></svg>"##
            )
        };
        let document = Document::default();
        let plain = svg(r##"fill="url(#g)""##);
        let proposal = propose(plain.as_bytes(), &document, RasterPolicy::Complete, None).unwrap();
        let changes = &proposal.inspection().changes;
        assert_eq!(
            (
                changes.gradient_images,
                changes.imported_images,
                changes.unhandled_effects
            ),
            (1, 1, 0)
        );
        assert!(changes.needs_review());
        // Only the picture: a shape without an outline leaves no vector.
        assert_eq!(proposal.paths.len(), 1);
        let Extra::Picture(picture) = &proposal.paths[0].extra else {
            panic!("the gradient is not a picture");
        };
        // 30 x 40 mm at ten pixels per millimetre, as large as the shape.
        assert_eq!((picture.width, picture.height), (300, 400));
        let Op::M(corner) = proposal.paths[0].ops[0] else {
            panic!()
        };
        assert!(
            corner[0].abs() < 1e-4 && corner[1].abs() < 1e-4,
            "{corner:?}"
        );
        let Op::L(right) = proposal.paths[0].ops[1] else {
            panic!()
        };
        // The outline is the whole proposal, which is as large as the shape.
        assert!((right[0] - 1.).abs() < 1e-6, "{right:?}");
        assert!((proposal.size[0] - 30.).abs() < 1e-4, "{:?}", proposal.size);
        assert!((proposal.size[1] - 40.).abs() < 1e-4, "{:?}", proposal.size);
        // Opaque, dark where the gradient starts and light where it ends.
        let pixel = |x: usize, y: usize| {
            let at = (y * picture.width as usize + x) * 4;
            &picture.rgba[at..at + 4]
        };
        assert!(picture.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
        assert!(pixel(5, 200)[0] < 30, "{:?}", pixel(5, 200));
        assert!(pixel(294, 200)[0] > 225, "{:?}", pixel(294, 200));
        assert!(pixel(150, 200)[0] > 60 && pixel(150, 200)[0] < 230);

        // An outline drawn by the file stays a vector beside the picture.
        let outlined = svg(r##"fill="url(#g)" stroke="#ff0000" stroke-width="1""##);
        let proposal =
            propose(outlined.as_bytes(), &document, RasterPolicy::Complete, None).unwrap();
        assert_eq!(proposal.paths.len(), 2);
        assert!(matches!(proposal.paths[0].extra, Extra::Picture(_)));
        assert!(matches!(proposal.paths[1].extra, Extra::None));
        assert_eq!(proposal.paths[1].fill, None);
        assert_eq!(proposal.paths[1].stroke, Some([255, 0, 0]));
        assert_eq!(proposal.inspection().changes.unhandled_effects, 0);

        // Transforms of the ancestors reach the picture: twice as large, and
        // still dark on the left.
        let grouped = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100"><defs><radialGradient id="g"><stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/></radialGradient></defs><g transform="translate(20 5) scale(2)"><rect fill="url(#g)" x="1" y="2" width="10" height="20"/></g></svg>"##;
        let proposal =
            propose(grouped.as_bytes(), &document, RasterPolicy::Complete, None).unwrap();
        let Extra::Picture(picture) = &proposal.paths[0].extra else {
            panic!("the radial gradient is not a picture");
        };
        assert_eq!((picture.width, picture.height), (200, 400));
        assert!((proposal.size[0] - 20.).abs() < 1e-4, "{:?}", proposal.size);
        let centre = (200 * picture.width as usize + 100) * 4;
        assert!(picture.rgba[centre] < 40, "{}", picture.rgba[centre]);
        assert!(picture.rgba[(200 * picture.width as usize + 2) * 4] > 200);

        // Vectors only: no picture; the first colour stands in and it is said.
        let proposal =
            propose(plain.as_bytes(), &document, RasterPolicy::VectorsOnly, None).unwrap();
        assert_eq!(proposal.paths.len(), 1);
        assert!(matches!(proposal.paths[0].extra, Extra::None));
        assert_eq!(proposal.paths[0].fill, Some([0, 0, 0]));
        let changes = &proposal.inspection().changes;
        assert_eq!((changes.gradient_images, changes.unhandled_effects), (0, 1));
        // The strict entry still refuses the file.
        assert!(propose(plain.as_bytes(), &document, RasterPolicy::Reject, None).is_err());
    }

    #[test]
    fn reviewed_import_ignores_and_counts_what_it_cannot_keep_735() {
        let svg = |body: &str| {
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100mm" height="100mm" viewBox="0 0 100 100">{body}<path d="M0 0L5 5" stroke="#00ff00" fill="none"/></svg>"##
            )
        };
        let document = Document::default();
        let rect = |attributes: &str| {
            format!(r##"<rect {attributes} x="10" y="20" width="30" height="40"/>"##)
        };
        let clip = r##"<defs><clipPath id="c"><rect width="5" height="5"/></clipPath><linearGradient id="g"><stop offset="0" stop-color="#112233"/><stop offset="1" stop-color="#ffffff"/></linearGradient><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs>"##;
        // One effect each: the rectangle still comes in, whole and in place.
        for body in [
            rect(r##"style="opacity:0.258579;fill:none;stroke:#000000""##),
            rect(r##"fill="none" stroke="#000000" stroke-opacity="25%""##),
            rect(r##"fill="#000000" fill-opacity="0.5""##),
            rect(r##"fill="none" stroke="#000000" stroke-dasharray="2 1""##),
            format!("{clip}{}", rect(r##"fill="#000000" clip-path="url(#c)""##)),
            format!("{clip}{}", rect(r##"fill="#000000" filter="url(#f)""##)),
            format!("<style>rect{{opacity:0.5}}</style>{}", rect("")),
        ] {
            let source = svg(&body);
            assert!(
                propose(source.as_bytes(), &document, RasterPolicy::Reject, None).is_err(),
                "{body}"
            );
            for policy in [RasterPolicy::Complete, RasterPolicy::VectorsOnly] {
                let proposal = propose(source.as_bytes(), &document, policy, None).unwrap();
                let inspection = proposal.inspection();
                assert_eq!(inspection.vector_path_count, 2, "{body}");
                assert_eq!(inspection.changes.unhandled_effects, 1, "{body}");
                assert_eq!(inspection.changes.omitted_elements, 0, "{body}");
                assert!(inspection.changes.needs_review());
                // Both paths sit where the file puts them: 0..40 by 0..60.
                assert!((proposal.size[0] - 40.).abs() < 1e-4, "{body}");
                assert!((proposal.size[1] - 60.).abs() < 1e-4, "{body}");
            }
        }
        // Without pictures a gradient stands in its first colour.
        let source = svg(&format!("{clip}{}", rect(r##"fill="url(#g)""##)));
        let proposal = propose(
            source.as_bytes(),
            &document,
            RasterPolicy::VectorsOnly,
            None,
        )
        .unwrap();
        assert_eq!(proposal.inspection().changes.unhandled_effects, 1);
        assert_eq!(proposal.paths[0].fill, Some([0x11, 0x22, 0x33]));
        // A reused instance is left out and counted; the rest comes in.
        let source = svg(
            r##"<defs><path id="p" d="M50 50H90V90"/></defs><use xlink:href="#p"/><use href="#p" x="5"/>"##,
        );
        assert!(propose(source.as_bytes(), &document, RasterPolicy::Reject, None).is_err());
        let inspection = propose(source.as_bytes(), &document, RasterPolicy::Complete, None)
            .unwrap()
            .inspection();
        assert_eq!(inspection.vector_path_count, 1);
        assert_eq!(inspection.changes.omitted_elements, 2);
        assert_eq!(inspection.changes.unhandled_effects, 0);
        // Scripts and animation are ignored and counted.
        let source = svg(
            r##"<script>run()</script><rect width="5" height="5"><animate attributeName="x" to="9"/></rect>"##,
        );
        let inspection = propose(source.as_bytes(), &document, RasterPolicy::Complete, None)
            .unwrap()
            .inspection();
        assert_eq!(inspection.vector_path_count, 2);
        assert_eq!(inspection.changes.unhandled_effects, 2);
        // Plain artwork needs no review.
        let inspection = propose(svg("").as_bytes(), &document, RasterPolicy::Complete, None)
            .unwrap()
            .inspection();
        assert!(!inspection.changes.needs_review());
    }

    #[test]
    fn hidden_objects_are_not_exported() {
        let mut document = Document::default();
        document.add("Visible", Geometry::Rectangle, [0., 0.], [10., 10.]);
        document.add("Hidden", Geometry::Rectangle, [20., 0.], [10., 10.]);
        document.objects[1].visible = false;
        let svg = export(&document).unwrap();
        assert!(svg.contains("Visible"));
        assert!(!svg.contains("Hidden"));
    }

    #[test]
    fn export_flattens_vector_pose_but_keeps_stroke_width_and_images_keep_matrix() {
        let mut document = Document::demo();
        let vector = document
            .objects
            .iter_mut()
            .find(|object| !matches!(object.geometry, Geometry::Image { .. }))
            .unwrap();
        vector.stroke_width_mm = 0.73;
        vector.placement = vector
            .placement
            .rotate_about_world(0.25, vector.bounds().center())
            .unwrap();
        let image = document
            .objects
            .iter_mut()
            .find(|object| matches!(object.geometry, Geometry::Image { .. }))
            .unwrap();
        image.placement = image
            .placement
            .mirror_about_world(
                crate::placement::MirrorAxis::Vertical,
                image.bounds().center(),
            )
            .unwrap();
        let svg = export(&document).unwrap();
        assert!(svg.contains("stroke-width=\"0.73\""));
        assert!(svg.contains("<image"));
        assert!(svg.contains("transform=\"matrix("));
        assert!(!svg.contains("vector-effect"));
    }

    #[test]
    fn renderer_and_embedded_image_roundtrip() {
        let document = Document::demo();
        let svg = export(&document).unwrap();
        assert!(svg.contains("data:image/png;base64,"));
        assert_eq!(render(&svg, 300, 220).unwrap().len(), 300 * 220 * 4);
    }
}

#[cfg(test)]
mod center_provenance_tests {
    use super::*;
    #[test]
    fn svg_center_analytic_corpus_and_unchanged_geometry() {
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/svg_centers/oracle.json")).unwrap();
        for case in corpus.as_array().unwrap() {
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(case["fixture"].as_str().unwrap());
            let bytes = std::fs::read(fixture).unwrap();
            if let Some(reason) = case["expected_existing_refusal"].as_str() {
                assert!(parse_import(
                    &bytes,
                    RasterPolicy::Reject,
                    None,
                    &|_, _, _| None,
                    &Default::default(),
                    &mut 0,
                )
                .err()
                .unwrap()
                .contains(reason));
                continue;
            }
            let parsed = parse_import(
                &bytes,
                RasterPolicy::Reject,
                None,
                &|_, _, _| None,
                &Default::default(),
                &mut 0,
            )
            .unwrap();
            let actual: Vec<_> = parsed
                .paths
                .iter()
                .flat_map(|p| p.centers.clone())
                .collect();
            let expected: Vec<[f64; 2]> =
                serde_json::from_value(case["source_centers_mm"].clone()).unwrap();
            assert_eq!(actual.len(), expected.len(), "{}", case["fixture"]);
            for (a, b) in actual.iter().zip(expected) {
                assert!(
                    (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4,
                    "{a:?} != {b:?}"
                );
            }
            // Parse untouched original through the same geometry converter: tags may not alter ink.
            let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).unwrap();
            let mut original = Vec::new();
            walk(
                tree.root(),
                RasterPolicy::Reject,
                &Default::default(),
                &mut groups::GroupTree::default(),
                &mut original,
                &mut Content::strict(),
            )
            .unwrap();
            assert_eq!(parsed.paths.len(), original.len());
            for (a, b) in parsed.paths.iter().zip(original) {
                assert_eq!(a.ops, b.ops);
                assert_eq!(a.fill, b.fill);
                assert_eq!(a.stroke, b.stroke);
            }
        }
    }
    #[test]
    fn svg_center_persistence_affine_and_stale_geometry() {
        let mut doc = Document::default();
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100"><path d="M58.66025403784439 55 A10 10 0 0 1 55 58.66025403784439"/></svg>"#;
        import(bytes, &mut doc).unwrap();
        let object = &doc.objects[0];
        let metadata = object.snap_centers.as_ref().unwrap();
        let p = metadata.points[0];
        let center = kurbo::Point::new(
            object.origin[0] + p[0] * object.size[0],
            object.origin[1] + p[1] * object.size[1],
        );
        assert!(!object.bounds().contains(center));
        assert_eq!(
            crate::snap_centers::near_center(object, center, 1e-5),
            Some(center)
        );
        let encoded = serde_json::to_vec(&doc).unwrap();
        let mut restored: Document = serde_json::from_slice(&encoded).unwrap();
        restored.validate().unwrap();
        assert_eq!(doc, restored);
        restored.version = 26;
        assert!(restored.validate().unwrap_err().contains("schema 27"));
        restored.version = crate::document::CURRENT_VERSION;
        let object = &mut restored.objects[0];
        object.placement.matrix = [1., 0.3, 0.2, 1., 10., 20.];
        let mapped = object.placement.map_point(center);
        assert_eq!(
            crate::snap_centers::near_center(object, mapped, 1e-5),
            Some(mapped)
        );
        object.geometry = Geometry::Rectangle;
        assert_eq!(crate::snap_centers::near_center(object, mapped, 1e-5), None);
    }
}
