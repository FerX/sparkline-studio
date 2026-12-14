//! Embedded pictures and text of a reviewed SVG import.
//!
//! Pictures come only from PNG or JPEG data inside the file: nothing linked is
//! opened. Text becomes editable Text artwork laid out by SparkLine's own
//! typography, in the font the file names when this computer has it.

use crate::{
    document::TextSource,
    text::{self, CaretFont, HorizontalAlign, TextOptions, VerticalAlign},
};
use kurbo::{Affine, BezPath, Point};
use resvg::usvg::roxmltree::Node;
use std::{
    collections::BTreeMap,
    sync::{atomic::AtomicBool, Arc},
};

/// Marks the invisible path standing where a text was, to learn its transform.
pub(super) const MARKER: &str = "data-sparkline-text";
const MAX_RUNS: usize = 256;
pub(super) const MAX_PIXELS: u64 = 64_000_000;

/// A physical face chosen for imported text.
#[derive(Clone)]
pub struct SvgFont {
    pub family: String,
    pub style_name: String,
    pub weight: u16,
    pub italic: bool,
    pub bytes: Arc<Vec<u8>>,
    pub face_index: u32,
}

/// Finds an installed face by the family name, weight and slant a file asks for.
pub type FontLookup<'a> = &'a dyn Fn(&str, u16, bool) -> Option<SvgFont>;

/// One positioned piece of text: it becomes one Text object.
#[derive(Clone, Debug)]
pub(super) struct Run {
    pub content: String,
    x: f64,
    y: f64,
    pub family: String,
    size: f64,
    pub weight: u16,
    pub italic: bool,
    anchor: HorizontalAlign,
    letter_spacing: f64,
    pub color: [u8; 3],
    pub fill: Option<[u8; 3]>,
    pub visible: bool,
}

/// A laid out run. `placement` maps `local` into the document when the file
/// rotates, mirrors or stretches the text; otherwise `local` is already there.
#[derive(Clone, Debug)]
pub(super) struct PlacedText {
    pub source: TextSource,
    pub local: BezPath,
    pub placement: Option<[f64; 6]>,
    /// The request, when its font was replaced, to set it again in another.
    pub missing: Option<(Run, Affine)>,
}

impl PlacedText {
    pub fn path(&self) -> BezPath {
        let mut path = self.local.clone();
        if let Some(matrix) = self.placement {
            path.apply_affine(Affine::new(matrix));
        }
        path
    }
}

#[derive(Clone, Debug)]
pub(super) struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// Whether the file carries this picture itself, in a format that is imported.
pub(super) fn embedded_picture(node: Node<'_, '_>) -> bool {
    node.attributes()
        .find(|attribute| attribute.name() == "href")
        .is_some_and(|attribute| {
            let value = attribute.value().trim_start();
            ["data:image/png;", "data:image/jpeg;", "data:image/jpg;"]
                .iter()
                .any(|prefix| value.starts_with(prefix))
        })
}

pub(super) fn decode(bytes: &[u8], budget: &mut u64) -> Result<Picture, String> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("SVG embedded image is invalid: {error}"))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|error| format!("SVG embedded image is invalid: {error}"))?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > MAX_PIXELS.saturating_sub(*budget) {
        return Err("SVG embedded images exceed the 64 million pixel budget".into());
    }
    *budget += pixels;
    let image = image::DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("SVG embedded image could not be read: {error}"))?
        .into_rgba8();
    Ok(Picture {
        width,
        height,
        rgba: Arc::new(image.into_raw()),
    })
}

/// The cascaded value of a presentation property: the element's style, then its
/// attribute, then the same on each ancestor.
fn property<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.ancestors().find_map(|node| {
        node.attribute("style")
            .and_then(|style| {
                style.split(';').find_map(|declaration| {
                    let (key, value) = declaration.split_once(':')?;
                    (key.trim() == name).then(|| value.trim().trim_end_matches("!important").trim())
                })
            })
            .or_else(|| node.attribute(name).map(str::trim))
    })
}

/// A length in user units. Relative units are not interpreted.
fn length(value: &str) -> Option<f64> {
    let value = value.trim();
    let split = value
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let scale = match unit.trim() {
        "" | "px" => 1.0,
        "pt" => 96.0 / 72.0,
        "mm" => 96.0 / 25.4,
        "cm" => 960.0 / 25.4,
        "in" => 96.0,
        // An exponent leaves an `e` that belongs to the number.
        _ => return value.parse::<f64>().ok().filter(|v| v.is_finite()),
    };
    number
        .trim()
        .parse::<f64>()
        .ok()
        .map(|number| number * scale)
        .filter(|number| number.is_finite())
}

fn color(value: &str) -> Option<Option<[u8; 3]>> {
    if value == "none" {
        return Some(None);
    }
    value
        .parse::<svgtypes::Color>()
        .ok()
        .map(|color| Some([color.red, color.green, color.blue]))
}

/// Whether a `<text>` element has no visible character: it draws nothing, so
/// leaving it out loses nothing. Referenced text (`tref`) is not blank.
pub(super) fn blank(text: Node<'_, '_>) -> bool {
    let tag = |node: Node<'_, '_>, names: &[&str]| names.contains(&node.tag_name().name());
    text.descendants().all(|node| {
        if node.is_element() {
            return tag(node, &["text", "tspan", "textPath", "title", "desc", "a"]);
        }
        !node.is_text()
            || node.text().is_none_or(|value| value.trim().is_empty())
            || node
                .ancestors()
                .any(|ancestor| tag(ancestor, &["title", "desc"]))
    })
}

/// The runs of a `<text>` element, or `None` when it uses positioning this
/// import does not reproduce.
pub(super) fn runs(text: Node<'_, '_>) -> Option<Vec<Run>> {
    let unsupported = text.descendants().filter(Node::is_element).any(|node| {
        let tag = node.tag_name().name();
        !matches!(tag, "text" | "tspan" | "title" | "desc")
            || ["dx", "dy", "rotate", "textLength"]
                .iter()
                .any(|name| node.attribute(*name).is_some())
    });
    if unsupported || property(text, "writing-mode").is_some_and(|mode| mode.starts_with("tb")) {
        return None;
    }
    let spans: Vec<_> = text
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "tspan")
        .collect();
    let direct: String = text
        .children()
        .filter(Node::is_text)
        .filter_map(|node| node.text())
        .collect();
    let holders = if spans.is_empty() {
        vec![text]
    } else if direct.trim().is_empty()
        && spans
            .iter()
            .all(|span| span.children().all(|child| !child.is_element()))
    {
        spans
    } else {
        return None;
    };
    let single = holders.len() == 1;
    let mut runs = Vec::new();
    for holder in holders {
        let raw: String = holder
            .children()
            .filter(Node::is_text)
            .filter_map(|node| node.text())
            .collect();
        let preserve = holder.ancestors().any(|node| {
            node.attributes()
                .any(|a| a.name() == "space" && a.value() == "preserve")
        });
        let content = if preserve {
            raw.replace(['\n', '\r', '\t'], " ")
        } else {
            raw.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        if content.trim().is_empty() || property(holder, "display") == Some("none") {
            continue;
        }
        // A run without its own position follows the previous one: not handled.
        let coordinate = |name: &str| match holder.attribute(name) {
            Some(value) => length(value),
            None if single => match text.attribute(name) {
                Some(value) => length(value),
                None => Some(0.0),
            },
            None => None,
        };
        let fill = color(property(holder, "fill").unwrap_or("#000000"))?;
        let stroke = color(property(holder, "stroke").unwrap_or("none"))?;
        let family = property(holder, "font-family")
            .unwrap_or("")
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches(['\'', '"'])
            .to_owned();
        let weight = match property(holder, "font-weight").unwrap_or("normal") {
            "normal" => 400,
            "bold" | "bolder" => 700,
            "lighter" => 300,
            value => value.parse().ok().filter(|w| (1..=1000).contains(w))?,
        };
        let letter_spacing = match property(holder, "letter-spacing") {
            None | Some("normal") => 0.0,
            Some(value) => length(value)?,
        };
        runs.push(Run {
            content,
            x: coordinate("x")?,
            y: coordinate("y")?,
            family,
            size: length(property(holder, "font-size").unwrap_or("16"))
                .filter(|size| *size > 0.0)?,
            weight,
            italic: matches!(property(holder, "font-style"), Some("italic" | "oblique")),
            anchor: match property(holder, "text-anchor") {
                Some("middle") => HorizontalAlign::Center,
                Some("end") => HorizontalAlign::Right,
                _ => HorizontalAlign::Left,
            },
            letter_spacing,
            color: stroke.or(fill).unwrap_or([0, 0, 0]),
            fill,
            visible: property(holder, "visibility") != Some("hidden"),
        });
    }
    (!runs.is_empty() && runs.len() <= MAX_RUNS).then_some(runs)
}

fn bundled() -> SvgFont {
    SvgFont {
        family: "Roboto".into(),
        style_name: "Regular".into(),
        weight: 400,
        italic: false,
        bytes: Arc::new(include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf").to_vec()),
        face_index: 0,
    }
}

/// Lays one run out under the document transform of its coordinates, given in
/// millimetres. A missing font is replaced and recorded in `substituted`.
pub(super) fn place(
    run: &Run,
    document: Affine,
    fonts: FontLookup<'_>,
    substituted: &mut BTreeMap<String, Vec<String>>,
    cancel: &AtomicBool,
) -> Option<PlacedText> {
    let found = fonts(&run.family, run.weight, run.italic);
    let replaced = found.is_none();
    let font = found.unwrap_or_else(bundled);
    // Millimetres per user unit, for a transform of any orientation.
    let [a, b, c, d, ..] = document.as_coeffs();
    let scale = (a * d - b * c).abs().sqrt();
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let height_mm = run.size * scale * text::capital_per_em(&font.bytes, font.face_index)?;
    let options = TextOptions {
        height_mm,
        line_height_mm: height_mm * 1.2,
        letter_spacing_mm: run.letter_spacing * scale,
        horizontal_align: run.anchor,
        vertical_align: VerticalAlign::Bottom,
        ..TextOptions::default()
    };
    let layout = text::layout_outline_cancellable(
        &font.bytes,
        font.face_index,
        &run.content,
        options,
        cancel,
    )
    .ok()?;
    let carets = text::caret_map(
        CaretFont::Outline {
            bytes: &font.bytes,
            face_index: font.face_index,
        },
        &run.content,
        options,
        cancel,
    )
    .ok()?;
    let first = carets.carets.first()?.baseline;
    let last = carets.carets.last()?.baseline;
    // The file positions the baseline at the start, middle or end of the advance.
    let anchor = Point::new(
        match run.anchor {
            HorizontalAlign::Left => first.x,
            HorizontalAlign::Center => (first.x + last.x) * 0.5,
            HorizontalAlign::Right => last.x,
        },
        carets.first_baseline,
    );
    let matrix = document
        * Affine::translate((run.x, run.y))
        * Affine::scale(1.0 / scale)
        * Affine::translate(-anchor.to_vec2());
    let [a, b, c, d, e, f] = matrix.as_coeffs();
    let upright =
        (a - 1.0).abs() < 1e-6 && (d - 1.0).abs() < 1e-6 && b.abs() < 1e-6 && c.abs() < 1e-6;
    let mut local = layout.path;
    let placement = if upright {
        local.apply_affine(Affine::translate((e, f)));
        None
    } else {
        Some([a, b, c, d, e, f])
    };
    // A file that names no family, or only any sans-serif, asks for nothing
    // that could be missing.
    let missing =
        replaced && !run.family.is_empty() && !run.family.eq_ignore_ascii_case("sans-serif");
    if missing {
        substituted
            .entry(run.family.clone())
            .or_default()
            .push(run.content.clone());
    }
    Some(PlacedText {
        source: TextSource {
            content: run.content.clone(),
            font_family: font.family,
            font_style: font.style_name,
            font_weight: font.weight,
            italic: font.italic,
            welded: false,
            bend_angle_degrees: 0.0,
            font_data: font.bytes,
            face_index: font.face_index,
            monoline: false,
            height_mm,
            line_height_mm: options.line_height_mm,
            letter_spacing_mm: options.letter_spacing_mm,
            horizontal_align: match run.anchor {
                HorizontalAlign::Left => 0,
                HorizontalAlign::Center => 1,
                HorizontalAlign::Right => 2,
            },
            vertical_align: 0,
            uppercase: false,
        },
        local,
        placement,
        missing: missing.then(|| (run.clone(), document)),
    })
}
