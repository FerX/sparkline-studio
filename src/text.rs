//! Pure text shaping and outline extraction.
//!
//! This module deliberately does not discover fonts or mutate a document. The caller supplies
//! immutable physical font bytes and receives geometry in millimetres. Font catalogs, persistence,
//! editing and UI integration belong to higher layers.

use harfrust::{shape, Buffer, Font, ShapeOptions, ShaperFont};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape};
use skrifa::{DrawMemory, GlyphId, PathSink, ScalerFont};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

mod caret;
pub mod single_line;

pub use caret::{caret_map, Caret, CaretFont, CaretMap};
pub use single_line::{
    layout_single_line, layout_single_line_cancellable, parse_single_line_font,
    BundledSingleLineFont, SingleLineFont, SingleLineOptions,
};

const MAX_CONTENT_CHARS: usize = 4096;
const MAX_LINES: usize = 128;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerticalAlign {
    #[default]
    Bottom,
    Middle,
    Top,
}

/// Geometry options for a single physical font face.
///
/// `height_mm` is the geometric ink height of capital `M`, matching the legacy SparkLine editor.
/// `line_height_mm` is the baseline-to-baseline distance. Letter spacing is added between shaped
/// clusters, never between the components of one combining-mark cluster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextOptions {
    pub height_mm: f64,
    pub line_height_mm: f64,
    pub letter_spacing_mm: f64,
    pub horizontal_align: HorizontalAlign,
    pub vertical_align: VerticalAlign,
    pub uppercase: bool,
    /// Union overlapping outline regions through SparkLine's bounded planar service.
    pub welded: bool,
    /// Signed circular baseline sweep. Zero keeps straight text; one line only.
    pub bend_angle_degrees: f64,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            height_mm: 10.0,
            line_height_mm: 12.0,
            letter_spacing_mm: 0.0,
            horizontal_align: HorizontalAlign::Left,
            vertical_align: VerticalAlign::Bottom,
            uppercase: false,
            welded: false,
            bend_angle_degrees: 0.0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingGlyph {
    pub character: char,
    pub codepoint: u32,
    pub line: usize,
    pub byte_index: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LayoutDiagnostics {
    pub missing_glyphs: Vec<MissingGlyph>,
}

#[derive(Clone, Debug)]
pub struct TextLayout {
    /// Combined, closed outline contours in a local Y-down coordinate system.
    pub path: BezPath,
    /// Geometric ink bounds after alignment. The requested alignment anchor is at `(0, 0)`.
    pub bounds_mm: Rect,
    pub width_mm: f64,
    pub height_mm: f64,
    pub line_count: usize,
    pub diagnostics: LayoutDiagnostics,
}

/// One shaped glyph in baseline-local coordinates.
///
/// This crate-private representation lets higher-level typography tools place
/// physical glyphs without reshaping or flattening their outlines.
#[derive(Clone, Debug)]
pub(crate) struct GlyphOutline {
    pub path: BezPath,
    pub advance_mm: f64,
    /// Byte offset of the text cluster this glyph draws.
    pub cluster: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct GlyphRun {
    pub glyphs: Vec<GlyphOutline>,
    pub width_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextError {
    Cancelled,
    InvalidOptions(&'static str),
    ContentTooLong { actual: usize, maximum: usize },
    TooManyLines { actual: usize, maximum: usize },
    InvalidFont,
    MissingCapitalReference,
    MissingGlyphs(LayoutDiagnostics),
    Shape(String),
    Outline { glyph_id: u32, reason: String },
    NoVisibleGlyphs,
    InvalidSingleLineFont(String),
    InvalidGlyphPath { character: char, reason: String },
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("text layout cancelled"),
            Self::InvalidOptions(message) => write!(f, "invalid text options: {message}"),
            Self::ContentTooLong { actual, maximum } => {
                write!(f, "text has {actual} characters; maximum is {maximum}")
            }
            Self::TooManyLines { actual, maximum } => {
                write!(f, "text has {actual} lines; maximum is {maximum}")
            }
            Self::InvalidFont => write!(f, "font data or face index is invalid"),
            Self::MissingCapitalReference => {
                write!(
                    f,
                    "font does not provide a visible capital M reference glyph"
                )
            }
            Self::MissingGlyphs(diagnostics) => write!(
                f,
                "font is missing {} required character(s)",
                diagnostics.missing_glyphs.len()
            ),
            Self::Shape(reason) => write!(f, "text shaping failed: {reason}"),
            Self::Outline { glyph_id, reason } => {
                write!(f, "could not draw glyph {glyph_id}: {reason}")
            }
            Self::NoVisibleGlyphs => write!(f, "text contains no visible glyph outlines"),
            Self::InvalidSingleLineFont(reason) => {
                write!(f, "invalid single-line font: {reason}")
            }
            Self::InvalidGlyphPath { character, reason } => write!(
                f,
                "invalid path for {character:?} (U+{:04X}): {reason}",
                *character as u32
            ),
        }
    }
}

impl std::error::Error for TextError {}

/// Shapes `content` and converts all glyphs to one editable Bézier path.
///
/// The operation is atomic: a missing character returns [`TextError::MissingGlyphs`] and no
/// partial path. The caller must persist the supplied physical font identity separately.
pub fn layout_outline(
    font_bytes: &[u8],
    face_index: u32,
    content: &str,
    options: TextOptions,
) -> Result<TextLayout, TextError> {
    layout_outline_cancellable(
        font_bytes,
        face_index,
        content,
        options,
        &AtomicBool::new(false),
    )
}

pub fn layout_outline_cancellable(
    font_bytes: &[u8],
    face_index: u32,
    content: &str,
    options: TextOptions,
    cancel: &AtomicBool,
) -> Result<TextLayout, TextError> {
    check_cancel(cancel)?;
    validate_options(options)?;
    let content = if options.uppercase {
        content.to_uppercase()
    } else {
        content.to_owned()
    };
    let character_count = content.chars().count();
    if character_count > MAX_CONTENT_CHARS {
        return Err(TextError::ContentTooLong {
            actual: character_count,
            maximum: MAX_CONTENT_CHARS,
        });
    }
    if content.contains('\t') {
        return Err(TextError::InvalidOptions("tabs are not supported"));
    }
    let lines: Vec<&str> = content.split('\n').collect();
    if lines.len() > MAX_LINES {
        return Err(TextError::TooManyLines {
            actual: lines.len(),
            maximum: MAX_LINES,
        });
    }
    if options.bend_angle_degrees != 0.0 {
        if lines.len() != 1 {
            return Err(TextError::InvalidOptions(
                "circular bend supports one line only",
            ));
        }
        return layout_bent_outline(font_bytes, face_index, &content, options, cancel);
    }

    let font = Font::new(font_bytes.to_vec(), face_index).ok_or(TextError::InvalidFont)?;
    let diagnostics = missing_glyphs(&font, &lines);
    if !diagnostics.missing_glyphs.is_empty() {
        return Err(TextError::MissingGlyphs(diagnostics));
    }

    let scaler = ScalerFont::force_unhinted(font.clone(), None);
    let capital_height = capital_reference_height(&font, &scaler)?;
    let scale = options.height_mm / capital_height;
    let shaper = ShaperFont::new(&font);
    let mut combined = BezPath::new();

    let face = OutlineFace {
        scaler: &scaler,
        shaper: &shaper,
        scale,
    };
    for (line_index, line) in lines.iter().enumerate() {
        check_cancel(cancel)?;
        if line.is_empty() {
            continue;
        }
        let mut line_path = face
            .line(line, options.letter_spacing_mm, true, cancel)?
            .path;
        if !line_path.is_empty() {
            let align_x = line_offset(&line_path, 0.0, options.horizontal_align);
            let baseline_y = line_index as f64 * options.line_height_mm;
            line_path.apply_affine(Affine::translate((align_x, baseline_y)));
            combined.extend(line_path.elements().iter().copied());
        }
    }

    if combined.is_empty() {
        return Err(TextError::NoVisibleGlyphs);
    }
    let align_y = block_offset(&combined, options.vertical_align);
    combined.apply_affine(Affine::translate((0.0, align_y)));
    if options.welded {
        combined = weld_outline(combined, cancel)?;
    }
    let bounds = combined.bounding_box();

    Ok(TextLayout {
        path: combined,
        bounds_mm: bounds,
        width_mm: bounds.width(),
        height_mm: bounds.height(),
        line_count: lines.len(),
        diagnostics: LayoutDiagnostics::default(),
    })
}

fn layout_bent_outline(
    font_bytes: &[u8],
    face_index: u32,
    content: &str,
    options: TextOptions,
    cancel: &AtomicBool,
) -> Result<TextLayout, TextError> {
    let run = glyph_run_cancellable(
        font_bytes,
        face_index,
        content,
        TextOptions {
            uppercase: false,
            ..options
        },
        false,
        cancel,
    )?;
    let arc = Arc::new(run.width_mm, options.bend_angle_degrees)?;
    let mut combined = bent_path(run, &arc, cancel)?;
    if combined.is_empty() {
        return Err(TextError::NoVisibleGlyphs);
    }
    let align_x = line_offset(&combined, 0.0, options.horizontal_align);
    let align_y = block_offset(&combined, options.vertical_align);
    combined.apply_affine(Affine::translate((align_x, align_y)));
    if options.welded {
        combined = weld_outline(combined, cancel)?;
    }
    let bounds = combined.bounding_box();
    Ok(TextLayout {
        path: combined,
        bounds_mm: bounds,
        width_mm: bounds.width(),
        height_mm: bounds.height(),
        line_count: 1,
        diagnostics: LayoutDiagnostics::default(),
    })
}

/// The circular baseline of bent text: `along` runs from the middle of the run.
struct Arc {
    radius: f64,
    direction: f64,
}

impl Arc {
    fn new(width_mm: f64, bend_angle_degrees: f64) -> Result<Self, TextError> {
        let sweep = bend_angle_degrees.to_radians();
        let radius = width_mm / sweep.abs();
        if !radius.is_finite() || radius <= 0.0 {
            return Err(TextError::InvalidOptions("bend radius is invalid"));
        }
        Ok(Self {
            radius,
            direction: sweep.signum(),
        })
    }

    /// Baseline point and tangent angle at a distance along the run.
    fn at(&self, along: f64) -> (Point, f64) {
        let angle = self.direction * along / self.radius;
        let point = Point::new(
            self.direction * self.radius * angle.sin(),
            self.direction * self.radius * (1.0 - angle.cos()),
        );
        (point, angle)
    }
}

fn bent_path(run: GlyphRun, arc: &Arc, cancel: &AtomicBool) -> Result<BezPath, TextError> {
    let mut cursor = -run.width_mm * 0.5;
    let mut combined = BezPath::new();
    for glyph in run.glyphs {
        check_cancel(cancel)?;
        let (point, angle) = arc.at(cursor + glyph.advance_mm * 0.5);
        let transform = Affine::translate((-glyph.advance_mm * 0.5, 0.0))
            .then_rotate(angle)
            .then_translate(point.to_vec2());
        let mut placed = glyph.path;
        placed.apply_affine(transform);
        combined.extend(placed.elements().iter().copied());
        cursor += glyph.advance_mm;
    }
    Ok(combined)
}

/// One text cluster along its baseline, in millimetres from the line start.
#[derive(Clone, Copy, Debug)]
struct Cluster {
    byte: usize,
    start: f64,
    end: f64,
}

/// A line before alignment: baseline at zero, starting at the origin.
struct ShapedLine {
    path: BezPath,
    /// In the order the glyphs are drawn, left to right.
    clusters: Vec<Cluster>,
    advance: f64,
}

struct OutlineFace<'a, 'font, 'tables> {
    scaler: &'a ScalerFont,
    shaper: &'a ShaperFont<'font, 'tables>,
    scale: f64,
}

impl OutlineFace<'_, '_, '_> {
    /// Shape one line. A strict line refuses a missing glyph; otherwise it
    /// still advances, so a caret can pass over it.
    fn line(
        &self,
        line: &str,
        letter_spacing_mm: f64,
        strict: bool,
        cancel: &AtomicBool,
    ) -> Result<ShapedLine, TextError> {
        let mut buffer = Buffer::new();
        buffer.push_str(line);
        buffer.guess_segment_properties();
        shape(self.shaper, &mut buffer, ShapeOptions::new())
            .map_err(|error| TextError::Shape(error.to_string()))?;

        let scale = self.scale;
        let mut path = BezPath::new();
        let mut clusters: Vec<Cluster> = Vec::new();
        let mut pen_x_mm = 0.0;
        let mut pen_y_mm = 0.0;
        let infos = buffer.glyph_infos();
        let positions = buffer.glyph_positions();
        for (glyph_index, (info, position)) in infos.iter().zip(positions).enumerate() {
            check_cancel(cancel)?;
            if info.glyph_id == 0 && strict {
                // The preflight above normally catches this. Keep the atomic invariant if a
                // shaper substitution nevertheless resolves to .notdef.
                return Err(TextError::Shape(format!(
                    "shaping produced .notdef at byte cluster {}",
                    info.cluster
                )));
            }
            if let Some(outline) = (info.glyph_id != 0)
                .then(|| self.scaler.outline(GlyphId::new(info.glyph_id)))
                .flatten()
            {
                let mut sink = KurboSink::new(
                    &mut path,
                    pen_x_mm + f64::from(position.x_offset) * scale,
                    pen_y_mm - f64::from(position.y_offset) * scale,
                    scale,
                );
                outline
                    .draw(DrawMemory::Scratch, &mut sink)
                    .map_err(|error| TextError::Outline {
                        glyph_id: info.glyph_id,
                        reason: error.to_string(),
                    })?;
            }
            let byte = info.cluster as usize;
            let start = pen_x_mm;
            pen_x_mm += f64::from(position.x_advance) * scale;
            pen_y_mm -= f64::from(position.y_advance) * scale;
            if infos
                .get(glyph_index + 1)
                .is_some_and(|next| next.cluster != info.cluster)
            {
                pen_x_mm += letter_spacing_mm;
            }
            match clusters.last_mut() {
                Some(last) if last.byte == byte => last.end = pen_x_mm,
                _ => clusters.push(Cluster {
                    byte,
                    start,
                    end: pen_x_mm,
                }),
            }
        }
        Ok(ShapedLine {
            path,
            clusters,
            advance: pen_x_mm,
        })
    }
}

/// Horizontal shift that puts a line's ink, or its advance when it has none, on
/// the alignment anchor.
fn line_offset(path: &BezPath, advance: f64, align: HorizontalAlign) -> f64 {
    let (x0, x1) = if path.is_empty() {
        (0.0, advance)
    } else {
        let bounds = path.bounding_box();
        (bounds.x0, bounds.x1)
    };
    match align {
        HorizontalAlign::Left => -x0,
        HorizontalAlign::Center => -((x0 + x1) * 0.5),
        HorizontalAlign::Right => -x1,
    }
}

/// Vertical shift that puts the block's ink on the alignment anchor.
fn block_offset(path: &BezPath, align: VerticalAlign) -> f64 {
    if path.is_empty() {
        return 0.0;
    }
    let bounds = path.bounding_box();
    match align {
        VerticalAlign::Top => -bounds.y0,
        VerticalAlign::Middle => -((bounds.y0 + bounds.y1) * 0.5),
        VerticalAlign::Bottom => -bounds.y1,
    }
}

pub(super) fn check_cancel(cancel: &AtomicBool) -> Result<(), TextError> {
    if cancel.load(Ordering::Acquire) {
        Err(TextError::Cancelled)
    } else {
        Ok(())
    }
}

fn weld_outline(path: BezPath, cancel: &AtomicBool) -> Result<BezPath, TextError> {
    check_cancel(cancel)?;
    use crate::geometry_services::{boolean_closed, BooleanOperation, PlanarOptions};
    let contours = closed_contours(&path)?;
    let reference_sign = contours
        .iter()
        .max_by(|left, right| left.area().abs().total_cmp(&right.area().abs()))
        .map(|contour| contour.area().signum())
        .ok_or(TextError::NoVisibleGlyphs)?;
    let (mut outers, holes): (Vec<_>, Vec<_>) = contours
        .into_iter()
        .partition(|contour| contour.area().signum() == reference_sign);
    let Some(mut accumulated) = outers.pop() else {
        return Err(TextError::NoVisibleGlyphs);
    };
    for outer in outers {
        check_cancel(cancel)?;
        let proposal = boolean_closed(
            std::slice::from_ref(&accumulated),
            std::slice::from_ref(&outer),
            BooleanOperation::Union,
            PlanarOptions::default(),
        )
        .map_err(|error| TextError::Shape(format!("could not weld text contours: {error}")))?;
        accumulated = combine_paths(proposal.paths);
    }
    for hole in holes {
        check_cancel(cancel)?;
        let proposal = boolean_closed(
            std::slice::from_ref(&accumulated),
            std::slice::from_ref(&hole),
            BooleanOperation::Difference,
            PlanarOptions::default(),
        )
        .map_err(|error| TextError::Shape(format!("could not preserve text counter: {error}")))?;
        accumulated = combine_paths(proposal.paths);
    }
    if accumulated.is_empty() {
        return Err(TextError::NoVisibleGlyphs);
    }
    Ok(accumulated)
}

fn combine_paths(paths: Vec<BezPath>) -> BezPath {
    let mut combined = BezPath::new();
    for path in paths {
        combined.extend(path.elements().iter().copied());
    }
    combined
}

fn closed_contours(path: &BezPath) -> Result<Vec<BezPath>, TextError> {
    let mut contours = Vec::new();
    let mut current = BezPath::new();
    for element in path.elements() {
        if matches!(element, PathEl::MoveTo(_)) && !current.is_empty() {
            return Err(TextError::Shape(
                "font outline contains an open contour".into(),
            ));
        }
        current.push(*element);
        if matches!(element, PathEl::ClosePath) {
            contours.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        return Err(TextError::Shape(
            "font outline contains an open contour".into(),
        ));
    }
    Ok(contours)
}

pub(crate) fn glyph_run_cancellable(
    font_bytes: &[u8],
    face_index: u32,
    content: &str,
    options: TextOptions,
    use_kerning: bool,
    cancel: &AtomicBool,
) -> Result<GlyphRun, TextError> {
    check_cancel(cancel)?;
    let (height_mm, letter_spacing_mm, uppercase) = (
        options.height_mm,
        options.letter_spacing_mm,
        options.uppercase,
    );
    let options = TextOptions {
        height_mm,
        letter_spacing_mm,
        ..TextOptions::default()
    };
    validate_options(options)?;
    if content.contains('\n') || content.contains('\r') || content.contains('\t') {
        return Err(TextError::InvalidOptions(
            "glyph runs support one line without tabs",
        ));
    }
    let content = if uppercase {
        content.to_uppercase()
    } else {
        content.to_owned()
    };
    let character_count = content.chars().count();
    if character_count > MAX_CONTENT_CHARS {
        return Err(TextError::ContentTooLong {
            actual: character_count,
            maximum: MAX_CONTENT_CHARS,
        });
    }
    if content.is_empty() {
        return Err(TextError::NoVisibleGlyphs);
    }

    let font = Font::new(font_bytes.to_vec(), face_index).ok_or(TextError::InvalidFont)?;
    let diagnostics = missing_glyphs(&font, &[content.as_str()]);
    if !diagnostics.missing_glyphs.is_empty() {
        return Err(TextError::MissingGlyphs(diagnostics));
    }
    let scaler = ScalerFont::force_unhinted(font.clone(), None);
    let scale = height_mm / capital_reference_height(&font, &scaler)?;
    let shaper = ShaperFont::new(&font);
    let mut buffer = Buffer::new();
    buffer.push_str(&content);
    buffer.guess_segment_properties();
    let disabled_kerning = [harfrust::Feature::new(harfrust::Tag::new(b"kern"), 0, ..)];
    let shaping = if use_kerning {
        ShapeOptions::new()
    } else {
        ShapeOptions::new().features(&disabled_kerning)
    };
    shape(&shaper, &mut buffer, shaping).map_err(|error| TextError::Shape(error.to_string()))?;

    let infos = buffer.glyph_infos();
    let positions = buffer.glyph_positions();
    let mut glyphs = Vec::with_capacity(infos.len());
    let mut width_mm = 0.0;
    for (index, (info, position)) in infos.iter().zip(positions).enumerate() {
        check_cancel(cancel)?;
        if info.glyph_id == 0 {
            return Err(TextError::Shape(format!(
                "shaping produced .notdef at byte cluster {}",
                info.cluster
            )));
        }
        let mut path = BezPath::new();
        if let Some(outline) = scaler.outline(GlyphId::new(info.glyph_id)) {
            let mut sink = KurboSink::new(
                &mut path,
                f64::from(position.x_offset) * scale,
                -f64::from(position.y_offset) * scale,
                scale,
            );
            outline
                .draw(DrawMemory::Scratch, &mut sink)
                .map_err(|error| TextError::Outline {
                    glyph_id: info.glyph_id,
                    reason: error.to_string(),
                })?;
        }
        let cluster_spacing = if infos
            .get(index + 1)
            .is_some_and(|next| next.cluster != info.cluster)
        {
            letter_spacing_mm
        } else {
            0.0
        };
        let advance_mm = f64::from(position.x_advance) * scale + cluster_spacing;
        if !advance_mm.is_finite() || advance_mm < 0.0 {
            return Err(TextError::Shape(
                "font produced a non-finite or negative advance".to_owned(),
            ));
        }
        width_mm += advance_mm;
        glyphs.push(GlyphOutline {
            path,
            advance_mm,
            cluster: info.cluster as usize,
        });
    }
    if glyphs.is_empty() || !width_mm.is_finite() || width_mm <= 0.0 {
        return Err(TextError::NoVisibleGlyphs);
    }
    Ok(GlyphRun { glyphs, width_mm })
}

/// Height of the capital reference as a fraction of the font's em, which turns
/// an em-based size into this module's capital height.
pub(crate) fn capital_per_em(bytes: &[u8], face_index: u32) -> Option<f64> {
    use skrifa::{
        instance::{LocationRef, Size},
        FontRef, MetadataProvider,
    };
    let em = FontRef::from_index(bytes, face_index)
        .ok()?
        .metrics(Size::unscaled(), LocationRef::default())
        .units_per_em;
    let font = Font::new(bytes.to_vec(), face_index)?;
    let scaler = ScalerFont::force_unhinted(font.clone(), None);
    let capital = capital_reference_height(&font, &scaler).ok()?;
    (em > 0).then(|| capital / f64::from(em))
}

fn validate_options(options: TextOptions) -> Result<(), TextError> {
    if !options.height_mm.is_finite() || options.height_mm <= 0.0 {
        return Err(TextError::InvalidOptions(
            "height must be finite and positive",
        ));
    }
    if !options.line_height_mm.is_finite() || options.line_height_mm <= 0.0 {
        return Err(TextError::InvalidOptions(
            "line height must be finite and positive",
        ));
    }
    if !options.letter_spacing_mm.is_finite() {
        return Err(TextError::InvalidOptions("letter spacing must be finite"));
    }
    if !options.bend_angle_degrees.is_finite()
        || !(-300.0..=300.0).contains(&options.bend_angle_degrees)
    {
        return Err(TextError::InvalidOptions(
            "bend angle must be finite and between -300 and 300 degrees",
        ));
    }
    Ok(())
}

fn missing_glyphs(font: &Font, lines: &[&str]) -> LayoutDiagnostics {
    let charmap = font.charmap();
    let mut missing = Vec::new();
    let mut absolute_byte_index = 0;
    for (line_index, line) in lines.iter().enumerate() {
        for (byte_index, character) in line.char_indices() {
            if !character.is_control()
                && !is_default_ignorable(character)
                && charmap.map_unicode(character).is_none()
            {
                missing.push(MissingGlyph {
                    character,
                    codepoint: character as u32,
                    line: line_index,
                    byte_index: absolute_byte_index + byte_index,
                });
            }
        }
        absolute_byte_index += line.len() + 1;
    }
    LayoutDiagnostics {
        missing_glyphs: missing,
    }
}

fn is_default_ignorable(character: char) -> bool {
    matches!(
        character as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

fn capital_reference_height(font: &Font, scaler: &ScalerFont) -> Result<f64, TextError> {
    let glyph = font
        .charmap()
        .map_unicode('M')
        .ok_or(TextError::MissingCapitalReference)?;
    let outline = scaler
        .outline(glyph)
        .ok_or(TextError::MissingCapitalReference)?;
    let mut path = BezPath::new();
    let mut sink = KurboSink::new(&mut path, 0.0, 0.0, 1.0);
    outline
        .draw(DrawMemory::Scratch, &mut sink)
        .map_err(|error| TextError::Outline {
            glyph_id: glyph.to_u32(),
            reason: error.to_string(),
        })?;
    if path.is_empty() {
        return Err(TextError::MissingCapitalReference);
    }
    let height = path.bounding_box().height();
    if !height.is_finite() || height <= 0.0 {
        return Err(TextError::MissingCapitalReference);
    }
    Ok(height)
}

struct KurboSink<'a> {
    path: &'a mut BezPath,
    origin_x: f64,
    baseline_y: f64,
    scale: f64,
}

impl<'a> KurboSink<'a> {
    fn new(path: &'a mut BezPath, origin_x: f64, baseline_y: f64, scale: f64) -> Self {
        Self {
            path,
            origin_x,
            baseline_y,
            scale,
        }
    }

    fn point(&self, x: f32, y: f32) -> Point {
        Point::new(
            self.origin_x + f64::from(x) * self.scale,
            self.baseline_y - f64::from(y) * self.scale,
        )
    }
}

impl PathSink for KurboSink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.point(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.point(x, y));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let control = self.point(cx0, cy0);
        let end = self.point(x, y);
        self.path.quad_to(control, end);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let control_1 = self.point(cx0, cy0);
        let control_2 = self.point(cx1, cy1);
        let end = self.point(x, y);
        self.path.curve_to(control_1, control_2, end);
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::PathEl;

    const ROBOTO: &[u8] = include_bytes!("../assets/fonts/text/Roboto-Regular.ttf");

    #[test]
    fn accented_unicode_and_curves_produce_precise_mm_geometry() {
        let layout = layout_outline(ROBOTO, 0, "Caffè già", TextOptions::default()).unwrap();
        let capital_reference = layout_outline(ROBOTO, 0, "M", TextOptions::default()).unwrap();

        // Requested height scales the capital-M reference, not arbitrary text ink bounds:
        // accents and descenders are intentionally allowed to extend beyond it.
        assert!((capital_reference.height_mm - 10.0).abs() < 1e-8);
        assert!(layout.height_mm > 10.0);
        assert!(layout.width_mm > 25.0);
        assert!(layout
            .path
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::QuadTo(..) | PathEl::CurveTo(..))));
        assert!(layout.diagnostics.missing_glyphs.is_empty());
    }

    #[test]
    fn multiline_layout_uses_explicit_baseline_distance() {
        let options = TextOptions {
            height_mm: 8.0,
            line_height_mm: 15.0,
            vertical_align: VerticalAlign::Top,
            ..TextOptions::default()
        };
        let single = layout_outline(ROBOTO, 0, "Alpha", options).unwrap();
        let multiple = layout_outline(ROBOTO, 0, "Alpha\nBeta", options).unwrap();

        assert_eq!(multiple.line_count, 2);
        assert!(multiple.height_mm > single.height_mm + 10.0);
        assert!(multiple.bounds_mm.y0.abs() < 1e-8);
    }

    #[test]
    fn missing_glyphs_are_reported_atomically() {
        let error = layout_outline(ROBOTO, 0, "Laser \u{1F6F8}", TextOptions::default())
            .expect_err("Roboto fixture intentionally has no flying-saucer emoji");

        let TextError::MissingGlyphs(diagnostics) = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(diagnostics.missing_glyphs.len(), 1);
        assert_eq!(diagnostics.missing_glyphs[0].character, '\u{1F6F8}');
        assert_eq!(diagnostics.missing_glyphs[0].codepoint, 0x1F6F8);
    }

    #[test]
    fn horizontal_alignment_uses_each_lines_ink_bounds() {
        let options = TextOptions {
            horizontal_align: HorizontalAlign::Center,
            vertical_align: VerticalAlign::Top,
            ..TextOptions::default()
        };
        let layout = layout_outline(ROBOTO, 0, "Wide\nI", options).unwrap();
        let bounds = layout.bounds_mm;

        assert!((bounds.x0 + bounds.x1).abs() < 1e-8);
    }

    #[test]
    fn invalid_font_and_options_are_rejected_without_geometry() {
        assert_eq!(
            layout_outline(&[0, 1, 2], 0, "Text", TextOptions::default()).unwrap_err(),
            TextError::InvalidFont
        );
        let bad = TextOptions {
            height_mm: f64::NAN,
            ..TextOptions::default()
        };
        assert!(matches!(
            layout_outline(ROBOTO, 0, "Text", bad),
            Err(TextError::InvalidOptions(_))
        ));
        let bad_bend = TextOptions {
            bend_angle_degrees: 301.0,
            ..TextOptions::default()
        };
        assert!(matches!(
            layout_outline(ROBOTO, 0, "Text", bad_bend),
            Err(TextError::InvalidOptions(_))
        ));
    }

    #[test]
    fn circular_bend_keeps_curves_and_signed_direction() {
        let bend = |angle| {
            layout_outline(
                ROBOTO,
                0,
                "Spark",
                TextOptions {
                    bend_angle_degrees: angle,
                    vertical_align: VerticalAlign::Top,
                    ..TextOptions::default()
                },
            )
            .unwrap()
        };
        let positive = bend(90.0);
        let negative = bend(-90.0);
        assert!(positive
            .path
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::CurveTo(..) | PathEl::QuadTo(..))));
        assert!((positive.path.area().abs() - negative.path.area().abs()).abs() < 1e-7);
        assert!(positive.width_mm > 0.0 && negative.width_mm > 0.0);
        assert!(positive.height_mm > 0.0 && negative.height_mm > 0.0);
        assert_ne!(positive.path.elements(), negative.path.elements());
    }

    #[test]
    fn circular_bend_rejects_multiline_atomically() {
        let error = layout_outline(
            ROBOTO,
            0,
            "One\nTwo",
            TextOptions {
                bend_angle_degrees: 45.0,
                ..TextOptions::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            TextError::InvalidOptions("circular bend supports one line only")
        );
    }

    #[test]
    fn welded_outline_merges_overlap_but_preserves_closed_result() {
        let options = TextOptions {
            letter_spacing_mm: -5.0,
            ..TextOptions::default()
        };
        let separate = layout_outline(ROBOTO, 0, "HH", options).unwrap();
        let welded = layout_outline(
            ROBOTO,
            0,
            "HH",
            TextOptions {
                welded: true,
                ..options
            },
        )
        .unwrap();
        let close_count = |layout: &TextLayout| {
            layout
                .path
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::ClosePath))
                .count()
        };
        assert!(close_count(&welded) < close_count(&separate));
        assert!(welded.path.area().abs() > 0.0);
    }
}
