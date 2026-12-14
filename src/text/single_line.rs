//! Deterministic SVG single-line font catalog and pure layout.

use super::{
    GlyphOutline, GlyphRun, LayoutDiagnostics, MissingGlyph, TextError, TextLayout, TextOptions,
    MAX_CONTENT_CHARS, MAX_LINES,
};
use kurbo::{Affine, BezPath, PathEl, Point, Shape};
use roxmltree::Document;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BundledSingleLineFont {
    Sans,
    Bird,
    Brush,
    Technical,
    Serif,
    Draft,
}

impl BundledSingleLineFont {
    pub const ALL: [Self; 6] = [
        Self::Sans,
        Self::Bird,
        Self::Brush,
        Self::Technical,
        Self::Serif,
        Self::Draft,
    ];

    pub const fn family(self) -> &'static str {
        match self {
            Self::Sans => "SparkLine Sans",
            Self::Bird => "SparkLine Bird",
            Self::Brush => "SparkLine Brush",
            Self::Technical => "SparkLine Technical",
            Self::Serif => "SparkLine Serif",
            Self::Draft => "SparkLine Draft",
        }
    }

    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Sans => include_bytes!("fonts/SparkLineSans-v2.svg"),
            Self::Bird => include_bytes!("fonts/SparkLineBird-v3.svg"),
            Self::Brush => include_bytes!("fonts/SparkLineBrush-v3.svg"),
            Self::Technical => include_bytes!("fonts/SparkLineTechnical-v2.svg"),
            Self::Serif => include_bytes!("fonts/SparkLineSerif-v2.svg"),
            Self::Draft => include_bytes!("fonts/SparkLineDraft-v2.svg"),
        }
    }

    pub fn parse(self) -> Result<SingleLineFont, TextError> {
        let font = parse_single_line_font(self.bytes())?;
        if font.family != self.family() {
            return Err(TextError::InvalidSingleLineFont(format!(
                "catalog entry {:?} declared family {:?}",
                self, font.family
            )));
        }
        Ok(font)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SingleLineOptions {
    pub text: TextOptions,
    /// Merge touching glyph endpoints into one machining run when the font's own paths meet.
    /// No connector segment is invented when the endpoints differ.
    pub connect_touching_glyphs: bool,
}

impl Default for SingleLineOptions {
    fn default() -> Self {
        Self {
            text: TextOptions::default(),
            connect_touching_glyphs: true,
        }
    }
}

#[derive(Clone, Debug)]
struct SingleLineGlyph {
    advance: f64,
    path: BezPath,
}

#[derive(Clone, Debug)]
pub struct SingleLineFont {
    pub family: String,
    pub metadata: String,
    default_advance: f64,
    reference_height: f64,
    glyphs: BTreeMap<char, SingleLineGlyph>,
}

impl SingleLineFont {
    pub fn character_count(&self) -> usize {
        self.glyphs.len()
    }

    pub fn contains(&self, character: char) -> bool {
        self.glyphs.contains_key(&character)
    }

    pub fn default_advance(&self) -> f64 {
        self.default_advance
    }

    pub fn reference_height(&self) -> f64 {
        self.reference_height
    }

    /// One line before alignment. A character the font lacks advances by the
    /// default width, so a caret can pass over it.
    pub(super) fn line(
        &self,
        line: &str,
        scale: f64,
        options: SingleLineOptions,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<super::ShapedLine, TextError> {
        let mut path = BezPath::new();
        let mut clusters = Vec::new();
        let mut x = 0.0;
        let mut previous_end = None;
        for (byte, character) in line.char_indices() {
            super::check_cancel(cancel)?;
            let start = x;
            let glyph = self.glyphs.get(&character);
            match glyph {
                Some(glyph) if !glyph.path.is_empty() => {
                    let mut placed = glyph.path.clone();
                    // SVG fonts are Y-up; standalone document geometry is Y-down.
                    placed.apply_affine(Affine::new([scale, 0.0, 0.0, -scale, x, 0.0]));
                    append_glyph(
                        &mut path,
                        &placed,
                        &mut previous_end,
                        options.connect_touching_glyphs,
                    );
                }
                _ => previous_end = None,
            }
            let advance = glyph.map_or(self.default_advance, |glyph| glyph.advance);
            x += advance * scale + options.text.letter_spacing_mm;
            clusters.push(super::Cluster {
                byte,
                start,
                end: x,
            });
        }
        Ok(super::ShapedLine {
            path,
            clusters,
            advance: x,
        })
    }
}

/// Parses one bounded SVG `<font>` payload without filesystem or network access.
pub fn parse_single_line_font(payload: &[u8]) -> Result<SingleLineFont, TextError> {
    if payload.len() > 8 * 1024 * 1024 {
        return invalid("font payload exceeds 8 MiB");
    }
    let source = std::str::from_utf8(payload)
        .map_err(|_| TextError::InvalidSingleLineFont("font XML must be valid UTF-8".to_owned()))?;
    let source_upper = source.to_ascii_uppercase();
    if source_upper.contains("<!DOCTYPE") || source_upper.contains("<!ENTITY") {
        return invalid("DOCTYPE and entity declarations are unsupported");
    }
    let document = Document::parse(source)
        .map_err(|error| TextError::InvalidSingleLineFont(error.to_string()))?;
    let fonts: Vec<_> = document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "font")
        .collect();
    if fonts.len() != 1 {
        return invalid("payload must contain exactly one SVG font");
    }
    let node = fonts[0];
    let face = node
        .children()
        .find(|child| child.is_element() && child.tag_name().name() == "font-face")
        .ok_or_else(|| {
            TextError::InvalidSingleLineFont("font-face element is missing".to_owned())
        })?;
    let family = face
        .attribute("font-family")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| TextError::InvalidSingleLineFont("font family is missing".to_owned()))?
        .to_owned();
    let default_advance = positive_number(node.attribute("horiz-adv-x"), "horiz-adv-x")?;
    let explicit_reference = face.attribute("data-sparkline-reference-height");
    let cap_height = face.attribute("cap-height");
    let mut glyphs = BTreeMap::new();
    for glyph_node in node
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "glyph")
    {
        let Some(unicode) = glyph_node.attribute("unicode") else {
            continue;
        };
        let mut characters = unicode.chars();
        let Some(character) = characters.next() else {
            continue;
        };
        if characters.next().is_some() {
            return invalid("ligature glyphs are unsupported");
        }
        if glyphs.contains_key(&character) {
            return invalid("font contains duplicate Unicode glyphs");
        }
        let advance = match glyph_node.attribute("horiz-adv-x") {
            Some(value) => positive_number(Some(value), "glyph horiz-adv-x")?,
            None => default_advance,
        };
        let data = glyph_node.attribute("d").unwrap_or("");
        let path = parse_glyph_path(data)
            .map_err(|reason| TextError::InvalidGlyphPath { character, reason })?;
        glyphs.insert(character, SingleLineGlyph { advance, path });
    }
    if node
        .children()
        .any(|child| child.is_element() && child.tag_name().name() == "hkern")
    {
        return invalid("kerning tables are not supported yet");
    }
    let capital_m = glyphs
        .get(&'M')
        .filter(|glyph| !glyph.path.is_empty())
        .ok_or(TextError::MissingCapitalReference)?;
    let reference_height = if let Some(value) = explicit_reference {
        positive_number(Some(value), "reference height")?
    } else if let Some(value) = cap_height {
        positive_number(Some(value), "cap height")?
    } else {
        capital_m.path.bounding_box().height()
    };
    if !reference_height.is_finite() || reference_height <= 0.0 {
        return Err(TextError::MissingCapitalReference);
    }
    let metadata = document
        .descendants()
        .find(|child| child.is_element() && child.tag_name().name() == "metadata")
        .and_then(|child| child.text())
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(SingleLineFont {
        family,
        metadata,
        default_advance,
        reference_height,
        glyphs,
    })
}

pub fn layout_single_line(
    font: &SingleLineFont,
    content: &str,
    options: SingleLineOptions,
) -> Result<TextLayout, TextError> {
    layout_single_line_cancellable(
        font,
        content,
        options,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub fn layout_single_line_cancellable(
    font: &SingleLineFont,
    content: &str,
    options: SingleLineOptions,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<TextLayout, TextError> {
    super::check_cancel(cancel)?;
    super::validate_options(options.text)?;
    if options.text.welded || options.text.bend_angle_degrees != 0.0 {
        return Err(TextError::InvalidOptions(
            "single-line fonts do not support welded outlines or circular bend",
        ));
    }
    let content = if options.text.uppercase {
        content.to_uppercase()
    } else {
        content.to_owned()
    };
    let count = content.chars().count();
    if count > MAX_CONTENT_CHARS {
        return Err(TextError::ContentTooLong {
            actual: count,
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
    let diagnostics = single_line_missing_glyphs(font, &lines);
    if !diagnostics.missing_glyphs.is_empty() {
        return Err(TextError::MissingGlyphs(diagnostics));
    }

    let scale = options.text.height_mm / font.reference_height;
    let mut combined = BezPath::new();
    for (line_index, line) in lines.iter().enumerate() {
        super::check_cancel(cancel)?;
        let mut line_path = font.line(line, scale, options, cancel)?.path;
        if !line_path.is_empty() {
            let align_x = super::line_offset(&line_path, 0.0, options.text.horizontal_align);
            line_path.apply_affine(Affine::translate((
                align_x,
                line_index as f64 * options.text.line_height_mm,
            )));
            combined.extend(line_path.elements().iter().copied());
        }
    }
    if combined.is_empty() {
        return Err(TextError::NoVisibleGlyphs);
    }
    let align_y = super::block_offset(&combined, options.text.vertical_align);
    combined.apply_affine(Affine::translate((0.0, align_y)));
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

pub(crate) fn single_line_glyph_run(
    font: &SingleLineFont,
    content: &str,
    height_mm: f64,
    letter_spacing_mm: f64,
    uppercase: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<GlyphRun, TextError> {
    super::check_cancel(cancel)?;
    let options = TextOptions {
        height_mm,
        letter_spacing_mm,
        ..TextOptions::default()
    };
    super::validate_options(options)?;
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
    let count = content.chars().count();
    if count > MAX_CONTENT_CHARS {
        return Err(TextError::ContentTooLong {
            actual: count,
            maximum: MAX_CONTENT_CHARS,
        });
    }
    let diagnostics = single_line_missing_glyphs(font, &[content.as_str()]);
    if !diagnostics.missing_glyphs.is_empty() {
        return Err(TextError::MissingGlyphs(diagnostics));
    }
    let scale = height_mm / font.reference_height;
    let characters: Vec<_> = content.chars().collect();
    let mut glyphs = Vec::with_capacity(characters.len());
    let mut width_mm = 0.0;
    for (index, (byte, character)) in content.char_indices().enumerate() {
        super::check_cancel(cancel)?;
        let glyph = &font.glyphs[&character];
        let mut path = glyph.path.clone();
        path.apply_affine(Affine::new([scale, 0.0, 0.0, -scale, 0.0, 0.0]));
        let spacing = if index + 1 < characters.len() {
            letter_spacing_mm
        } else {
            0.0
        };
        let advance_mm = glyph.advance * scale + spacing;
        width_mm += advance_mm;
        glyphs.push(GlyphOutline {
            path,
            advance_mm,
            cluster: byte,
        });
    }
    if glyphs.is_empty() || !width_mm.is_finite() || width_mm <= 0.0 {
        return Err(TextError::NoVisibleGlyphs);
    }
    Ok(GlyphRun { glyphs, width_mm })
}

fn invalid<T>(message: &str) -> Result<T, TextError> {
    Err(TextError::InvalidSingleLineFont(message.to_owned()))
}

fn positive_number(raw: Option<&str>, name: &str) -> Result<f64, TextError> {
    let value = raw
        .ok_or_else(|| TextError::InvalidSingleLineFont(format!("{name} is missing")))?
        .parse::<f64>()
        .map_err(|_| TextError::InvalidSingleLineFont(format!("{name} is not numeric")))?;
    if !value.is_finite() || value <= 0.0 {
        return invalid(&format!("{name} must be finite and positive"));
    }
    Ok(value)
}

fn single_line_missing_glyphs(font: &SingleLineFont, lines: &[&str]) -> LayoutDiagnostics {
    let mut missing = Vec::new();
    let mut absolute_byte_index = 0;
    for (line_index, line) in lines.iter().enumerate() {
        for (byte_index, character) in line.char_indices() {
            let unavailable = font
                .glyphs
                .get(&character)
                .is_none_or(|glyph| !character.is_whitespace() && glyph.path.is_empty());
            if unavailable {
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

fn append_glyph(
    target: &mut BezPath,
    glyph: &BezPath,
    previous_end: &mut Option<Point>,
    connect: bool,
) {
    let mut first = true;
    for element in glyph.elements() {
        match *element {
            PathEl::MoveTo(point)
                if first
                    && connect
                    && previous_end.is_some_and(|end| end.distance(point) <= 1e-8) =>
            {
                // Same endpoint: keep one continuous run without inventing a connector.
            }
            other => target.push(other),
        }
        first = false;
        *previous_end = match *element {
            PathEl::MoveTo(point)
            | PathEl::LineTo(point)
            | PathEl::QuadTo(_, point)
            | PathEl::CurveTo(_, _, point) => Some(point),
            PathEl::ClosePath => None,
        };
    }
}

fn parse_glyph_path(data: &str) -> Result<BezPath, String> {
    crate::svg_io::path::parse(data, 0.01, None)
}

#[cfg(test)]
mod tests {
    use super::super::VerticalAlign;
    use super::*;

    #[test]
    fn bundled_catalog_contains_only_current_reviewed_families() {
        let families: Vec<_> = BundledSingleLineFont::ALL
            .iter()
            .map(|entry| entry.family())
            .collect();
        assert_eq!(
            families,
            [
                "SparkLine Sans",
                "SparkLine Bird",
                "SparkLine Brush",
                "SparkLine Technical",
                "SparkLine Serif",
                "SparkLine Draft"
            ]
        );
        assert!(!families.iter().any(|family| family.contains("Script")));
        for entry in BundledSingleLineFont::ALL {
            let font = entry.parse().unwrap();
            assert_eq!(font.family, entry.family());
            assert!(font.character_count() >= 190);
        }
    }

    #[test]
    fn accents_multiline_and_curves_are_preserved() {
        let font = BundledSingleLineFont::Brush.parse().unwrap();
        let options = SingleLineOptions {
            text: TextOptions {
                height_mm: 10.0,
                line_height_mm: 14.0,
                vertical_align: VerticalAlign::Top,
                ..TextOptions::default()
            },
            ..SingleLineOptions::default()
        };
        let layout = layout_single_line(&font, "Caffè\ngià", options).unwrap();

        assert_eq!(layout.line_count, 2);
        assert!(layout.height_mm > 20.0);
        assert!(layout
            .path
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::QuadTo(..) | PathEl::CurveTo(..))));
    }

    #[test]
    fn every_bundled_face_covers_reviewed_italian_text_and_retains_curves() {
        let sample =
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789 àèéìòù ÀÈÉÌÒÙ";
        for entry in BundledSingleLineFont::ALL {
            let font = entry.parse().unwrap();
            let layout = layout_single_line(&font, sample, SingleLineOptions::default())
                .unwrap_or_else(|error| {
                    panic!("{} failed reviewed coverage: {error}", entry.family())
                });
            assert!(
                layout.path.is_finite(),
                "{} produced non-finite geometry",
                entry.family()
            );
            assert!(
                layout
                    .path
                    .elements()
                    .iter()
                    .any(|element| matches!(element, PathEl::QuadTo(..) | PathEl::CurveTo(..))),
                "{} unexpectedly lost all curve segments",
                entry.family()
            );
            assert!(layout.diagnostics.missing_glyphs.is_empty());
        }
    }

    #[test]
    fn external_font_is_bounded_and_missing_glyphs_are_atomic() {
        let external = br#"<svg><defs><font horiz-adv-x='10'><font-face font-family='Tiny' cap-height='10'/><glyph unicode='M' d='M0 0L0 10'/><glyph unicode='A' d='M0 0Q5 10 10 0'/></font></defs></svg>"#;
        let font = parse_single_line_font(external).unwrap();
        let error = layout_single_line(&font, "AB", SingleLineOptions::default()).unwrap_err();
        let TextError::MissingGlyphs(diagnostics) = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(diagnostics.missing_glyphs[0].character, 'B');
    }

    #[test]
    fn doctype_ligatures_duplicates_and_kerning_are_rejected() {
        for payload in [
            "<!DOCTYPE svg><svg/>",
            "<svg><font horiz-adv-x='10'><font-face font-family='X'/><glyph unicode='fi'/></font></svg>",
            "<svg><font horiz-adv-x='10'><font-face font-family='X'/><glyph unicode='M' d='M0 0L1 1'/><glyph unicode='M' d='M0 0L1 1'/></font></svg>",
            "<svg><font horiz-adv-x='10'><font-face font-family='X'/><glyph unicode='M' d='M0 0L1 1'/><hkern/></font></svg>",
        ] {
            assert!(parse_single_line_font(payload.as_bytes()).is_err());
        }
    }

    #[test]
    fn touching_glyphs_can_form_one_run_without_inventing_a_connector() {
        let external = br#"<svg><defs><font horiz-adv-x='10'><font-face font-family='Join' cap-height='10'/><glyph unicode='M' d='M0 0L0 10'/><glyph unicode='a' d='M0 0L10 0'/></font></defs></svg>"#;
        let font = parse_single_line_font(external).unwrap();
        let joined = layout_single_line(&font, "aa", SingleLineOptions::default()).unwrap();
        let move_count = joined
            .path
            .elements()
            .iter()
            .filter(|element| matches!(element, PathEl::MoveTo(..)))
            .count();
        assert_eq!(move_count, 1);
    }
}
