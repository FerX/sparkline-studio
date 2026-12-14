//! Pure rigid-glyph text-on-path layout.
//!
//! The guide is measured as its original line/quadratic/cubic segments. It is
//! never flattened or mutated. Each glyph remains rigid and is placed at its
//! advance centre using bounded arc-length inversion and the exact segment
//! tangent.

use crate::curve_sampling::{GuideError, MeasuredGuide};
use crate::text::single_line::single_line_glyph_run;
use crate::text::{glyph_run_cancellable, GlyphRun, SingleLineFont, TextError, TextOptions};
use kurbo::{Affine, BezPath, Point, Vec2};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_GLYPHS: usize = 4_096;

#[derive(Clone, Copy)]
pub enum PathTextFont<'a> {
    Outline { bytes: &'a [u8], face_index: u32 },
    SingleLine(&'a SingleLineFont),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PathAlignment {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextPathOptions {
    pub height_mm: f64,
    pub letter_spacing_mm: f64,
    pub alignment: PathAlignment,
    pub start_offset_mm: f64,
    pub baseline_offset_mm: f64,
    pub reverse_path: bool,
    pub use_kerning: bool,
    pub tolerance_mm: f64,
    pub uppercase: bool,
}

impl Default for TextPathOptions {
    fn default() -> Self {
        Self {
            height_mm: 10.0,
            letter_spacing_mm: 0.0,
            alignment: PathAlignment::Start,
            start_offset_mm: 0.0,
            baseline_offset_mm: 0.0,
            reverse_path: false,
            use_kerning: true,
            tolerance_mm: 0.001,
            uppercase: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphPlacement {
    pub path_distance_mm: f64,
    pub point: Point,
    pub angle_radians: f64,
    pub advance_mm: f64,
}

#[derive(Clone, Debug)]
pub struct TextPathLayout {
    pub path: BezPath,
    pub glyphs: Vec<GlyphPlacement>,
    pub text_width_mm: f64,
    pub path_length_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextPathError {
    Text(TextError),
    EmptyGuide,
    MultipleSubpaths,
    GuideTooComplex { actual: usize, maximum: usize },
    InvalidGuide,
    InvalidOption(&'static str),
    MultilineUnsupported,
    TextDoesNotFit { required_mm: f64, available_mm: f64 },
}

impl fmt::Display for TextPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(error) => write!(f, "{error}"),
            Self::EmptyGuide => write!(f, "the guide contains no measurable segment"),
            Self::MultipleSubpaths => write!(f, "text on path requires exactly one guide subpath"),
            Self::GuideTooComplex { actual, maximum } => {
                write!(f, "guide has {actual} elements; maximum is {maximum}")
            }
            Self::InvalidGuide => write!(f, "the guide contains invalid or degenerate geometry"),
            Self::InvalidOption(message) => write!(f, "invalid text-on-path option: {message}"),
            Self::MultilineUnsupported => write!(f, "text on path supports one line only"),
            Self::TextDoesNotFit {
                required_mm,
                available_mm,
            } => {
                if required_mm > available_mm {
                    write!(
                        f,
                        "text is too wide for this guide; reduce text size or spacing"
                    )
                } else {
                    write!(
                        f,
                        "text extends outside the guide; adjust start offset or alignment"
                    )
                }
            }
        }
    }
}

impl std::error::Error for TextPathError {}

impl From<TextError> for TextPathError {
    fn from(value: TextError) -> Self {
        Self::Text(value)
    }
}

/// Lay one shaped text line on one immutable guide snapshot.
pub fn layout_text_on_path(
    font: PathTextFont<'_>,
    content: &str,
    guide: &BezPath,
    options: TextPathOptions,
) -> Result<TextPathLayout, TextPathError> {
    layout_text_on_path_cancellable(font, content, guide, options, &AtomicBool::new(false))
}

pub fn layout_text_on_path_cancellable(
    font: PathTextFont<'_>,
    content: &str,
    guide: &BezPath,
    options: TextPathOptions,
    cancel: &AtomicBool,
) -> Result<TextPathLayout, TextPathError> {
    checkpoint(cancel)?;
    validate_options(options)?;
    if content.contains('\n') || content.contains('\r') {
        return Err(TextPathError::MultilineUnsupported);
    }
    let run = match font {
        PathTextFont::Outline { bytes, face_index } => glyph_run_cancellable(
            bytes,
            face_index,
            content,
            TextOptions {
                height_mm: options.height_mm,
                letter_spacing_mm: options.letter_spacing_mm,
                uppercase: options.uppercase,
                ..TextOptions::default()
            },
            options.use_kerning,
            cancel,
        )?,
        PathTextFont::SingleLine(font) => single_line_glyph_run(
            font,
            content,
            options.height_mm,
            options.letter_spacing_mm,
            options.uppercase,
            cancel,
        )?,
    };
    if run.glyphs.len() > MAX_GLYPHS {
        return Err(TextPathError::Text(TextError::ContentTooLong {
            actual: run.glyphs.len(),
            maximum: MAX_GLYPHS,
        }));
    }
    let guide =
        MeasuredGuide::new_cancellable(guide, options.reverse_path, options.tolerance_mm, cancel)?;
    place_run(run, guide, options, cancel)
}

impl From<GuideError> for TextPathError {
    fn from(error: GuideError) -> Self {
        match error {
            GuideError::EmptyGuide => Self::EmptyGuide,
            GuideError::MultipleSubpaths => Self::MultipleSubpaths,
            GuideError::GuideTooComplex { actual, maximum } => {
                Self::GuideTooComplex { actual, maximum }
            }
            GuideError::Cancelled => Self::Text(TextError::Cancelled),
            GuideError::InvalidGuide | GuideError::InvalidDistance => Self::InvalidGuide,
        }
    }
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), TextPathError> {
    if cancel.load(Ordering::Acquire) {
        Err(TextPathError::Text(TextError::Cancelled))
    } else {
        Ok(())
    }
}

fn validate_options(options: TextPathOptions) -> Result<(), TextPathError> {
    if !options.height_mm.is_finite() || options.height_mm <= 0.0 {
        return Err(TextPathError::InvalidOption(
            "height must be finite and positive",
        ));
    }
    if !options.letter_spacing_mm.is_finite() {
        return Err(TextPathError::InvalidOption("spacing must be finite"));
    }
    if !options.start_offset_mm.is_finite() {
        return Err(TextPathError::InvalidOption("start offset must be finite"));
    }
    if !options.baseline_offset_mm.is_finite() {
        return Err(TextPathError::InvalidOption(
            "baseline offset must be finite",
        ));
    }
    if !options.tolerance_mm.is_finite() || !(0.000_001..=10.0).contains(&options.tolerance_mm) {
        return Err(TextPathError::InvalidOption(
            "tolerance must be between 0.000001 and 10 mm",
        ));
    }
    Ok(())
}

fn place_run(
    run: GlyphRun,
    guide: MeasuredGuide,
    options: TextPathOptions,
    cancel: &AtomicBool,
) -> Result<TextPathLayout, TextPathError> {
    checkpoint(cancel)?;
    let path_length_mm = guide.length_mm();
    let remaining = path_length_mm - options.start_offset_mm;
    let origin = match options.alignment {
        PathAlignment::Start => options.start_offset_mm,
        PathAlignment::Center => options.start_offset_mm + (remaining - run.width_mm) * 0.5,
        PathAlignment::End => path_length_mm - options.start_offset_mm - run.width_mm,
    };
    if origin < -options.tolerance_mm
        || origin + run.width_mm > path_length_mm + options.tolerance_mm
    {
        return Err(TextPathError::TextDoesNotFit {
            required_mm: run.width_mm + options.start_offset_mm,
            available_mm: path_length_mm,
        });
    }

    let mut output = BezPath::new();
    let mut placements = Vec::with_capacity(run.glyphs.len());
    let mut cursor = origin.max(0.0);
    for glyph in run.glyphs {
        checkpoint(cancel)?;
        let center_distance = cursor + glyph.advance_mm * 0.5;
        let (point, tangent) = guide.sample(center_distance.min(path_length_mm))?;
        let angle = tangent.y.atan2(tangent.x);
        // Standalone page coordinates are Y-down. This is the visual left normal.
        let normal = Vec2::new(tangent.y, -tangent.x);
        let anchor = point + normal * options.baseline_offset_mm;
        let transform = Affine::translate((-glyph.advance_mm * 0.5, 0.0))
            .then_rotate(angle)
            .then_translate(anchor.to_vec2());
        let mut placed = glyph.path;
        placed.apply_affine(transform);
        output.extend(placed.elements().iter().copied());
        placements.push(GlyphPlacement {
            path_distance_mm: center_distance,
            point: anchor,
            angle_radians: angle,
            advance_mm: glyph.advance_mm,
        });
        cursor += glyph.advance_mm;
    }
    Ok(TextPathLayout {
        path: output,
        glyphs: placements,
        text_width_mm: run.width_mm,
        path_length_mm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::BundledSingleLineFont;
    use kurbo::{Circle, CubicBez, PathEl, Shape};

    const ROBOTO: &[u8] = include_bytes!("../assets/fonts/text/Roboto-Regular.ttf");

    fn line(length: f64) -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((length, 0.0));
        path
    }

    #[test]
    fn path_kerning_changes_pair_advances_without_changing_default_shaping() {
        let font = PathTextFont::Outline {
            bytes: ROBOTO,
            face_index: 0,
        };
        let default =
            layout_text_on_path(font, "AV", &line(100.), TextPathOptions::default()).unwrap();
        let enabled = layout_text_on_path(
            font,
            "AV",
            &line(100.),
            TextPathOptions {
                use_kerning: true,
                ..TextPathOptions::default()
            },
        )
        .unwrap();
        let disabled = layout_text_on_path(
            font,
            "AV",
            &line(100.),
            TextPathOptions {
                use_kerning: false,
                ..TextPathOptions::default()
            },
        )
        .unwrap();
        assert_eq!(default.path, enabled.path);
        assert_eq!(default.glyphs, enabled.glyphs);
        assert!((enabled.text_width_mm - disabled.text_width_mm).abs() > 1e-4);
        assert_eq!(enabled.glyphs.len(), disabled.glyphs.len());
        let stroke = BundledSingleLineFont::Sans.parse().unwrap();
        let on = layout_text_on_path(
            PathTextFont::SingleLine(&stroke),
            "AV",
            &line(100.),
            TextPathOptions::default(),
        )
        .unwrap();
        let off = layout_text_on_path(
            PathTextFont::SingleLine(&stroke),
            "AV",
            &line(100.),
            TextPathOptions {
                use_kerning: false,
                ..TextPathOptions::default()
            },
        )
        .unwrap();
        assert_eq!(on.path, off.path);
    }

    #[test]
    fn signed_start_offset_keeps_legacy_alignment_math_and_refuses_outside_runs() {
        let stroke = BundledSingleLineFont::Sans.parse().unwrap();
        let font = PathTextFont::SingleLine(&stroke);
        let options = TextPathOptions {
            alignment: PathAlignment::Center,
            ..TextPathOptions::default()
        };
        let base = layout_text_on_path(font, "AB", &line(100.), options).unwrap();
        let shifted = layout_text_on_path(
            font,
            "AB",
            &line(100.),
            TextPathOptions {
                start_offset_mm: -10.,
                ..options
            },
        )
        .unwrap();
        for (a, b) in base.glyphs.iter().zip(&shifted.glyphs) {
            assert!((a.path_distance_mm - b.path_distance_mm - 5.).abs() < 1e-8);
        }
        for alignment in [PathAlignment::Start, PathAlignment::End] {
            assert!(matches!(
                layout_text_on_path(
                    font,
                    "AB",
                    &line(100.),
                    TextPathOptions {
                        alignment,
                        start_offset_mm: -10.,
                        ..options
                    }
                ),
                Err(TextPathError::TextDoesNotFit { .. })
            ));
        }
        let invalid = layout_text_on_path(
            font,
            "AB",
            &line(100.),
            TextPathOptions {
                alignment: PathAlignment::Start,
                start_offset_mm: -10.,
                ..options
            },
        )
        .unwrap_err()
        .to_string();
        assert!(invalid.contains("adjust start offset or alignment"));
        assert!(!invalid.contains("requires"));
        assert!(layout_text_on_path(
            font,
            "AB",
            &line(100.),
            TextPathOptions {
                start_offset_mm: -1000.,
                ..options
            }
        )
        .is_err());
    }

    #[test]
    fn line_alignment_reverse_and_left_baseline_are_exact() {
        let font = BundledSingleLineFont::Sans.parse().unwrap();
        let options = TextPathOptions {
            height_mm: 5.0,
            alignment: PathAlignment::Center,
            baseline_offset_mm: 3.0,
            ..TextPathOptions::default()
        };
        let forward =
            layout_text_on_path(PathTextFont::SingleLine(&font), "AB", &line(100.0), options)
                .unwrap();
        assert!((forward.path_length_mm - 100.0).abs() < 1e-10);
        assert!((forward.glyphs[0].point.y + 3.0).abs() < 1e-10);
        let first = forward.glyphs.first().unwrap().path_distance_mm;
        let last = forward.glyphs.last().unwrap().path_distance_mm;
        assert!(((first + last) * 0.5 - 50.0).abs() < 1e-8);

        let reversed = layout_text_on_path(
            PathTextFont::SingleLine(&font),
            "AB",
            &line(100.0),
            TextPathOptions {
                reverse_path: true,
                ..options
            },
        )
        .unwrap();
        assert!(reversed.glyphs[0].point.x > reversed.glyphs[1].point.x);
        assert!(reversed.glyphs[0].angle_radians.abs() > 3.0);
    }

    #[test]
    fn circle_and_cubic_use_bounded_curve_tangents_without_flattening_glyphs() {
        let circle = Circle::new((50.0, 50.0), 40.0).to_path(0.001);
        let circular = layout_text_on_path(
            PathTextFont::Outline {
                bytes: ROBOTO,
                face_index: 0,
            },
            "Caffè",
            &circle,
            TextPathOptions::default(),
        )
        .unwrap();
        assert!(circular.path_length_mm > 250.0);
        assert!(circular
            .path
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::CurveTo(..) | PathEl::QuadTo(..))));

        let cubic = CubicBez::new((0.0, 0.0), (40.0, -60.0), (80.0, 60.0), (140.0, 0.0));
        let mut guide = BezPath::new();
        guide.move_to(cubic.p0);
        guide.curve_to(cubic.p1, cubic.p2, cubic.p3);
        let curved = layout_text_on_path(
            PathTextFont::Outline {
                bytes: ROBOTO,
                face_index: 0,
            },
            "Curve",
            &guide,
            TextPathOptions::default(),
        )
        .unwrap();
        assert!(curved
            .glyphs
            .iter()
            .any(|glyph| glyph.angle_radians.abs() > 0.05));
    }

    #[test]
    fn snapshot_result_is_independent_from_later_guide_changes() {
        let font = BundledSingleLineFont::Technical.parse().unwrap();
        let mut guide = line(100.0);
        let first = layout_text_on_path(
            PathTextFont::SingleLine(&font),
            "AB12",
            &guide,
            TextPathOptions {
                alignment: PathAlignment::Center,
                ..TextPathOptions::default()
            },
        )
        .unwrap();
        let saved = first.path.elements().to_vec();
        guide = line(200.0);
        let second = layout_text_on_path(
            PathTextFont::SingleLine(&font),
            "AB12",
            &guide,
            TextPathOptions {
                alignment: PathAlignment::Center,
                ..TextPathOptions::default()
            },
        )
        .unwrap();
        assert_eq!(first.path.elements(), saved.as_slice());
        assert_ne!(first.glyphs[0].point, second.glyphs[0].point);
    }

    #[test]
    fn invalid_guides_and_text_are_rejected_atomically() {
        let font = BundledSingleLineFont::Sans.parse().unwrap();
        let mut multi = line(50.0);
        multi.move_to((60.0, 0.0));
        multi.line_to((100.0, 0.0));
        assert_eq!(
            layout_text_on_path(
                PathTextFont::SingleLine(&font),
                "AB",
                &multi,
                TextPathOptions::default(),
            )
            .unwrap_err(),
            TextPathError::MultipleSubpaths
        );
        assert_eq!(
            layout_text_on_path(
                PathTextFont::SingleLine(&font),
                "A\nB",
                &line(100.0),
                TextPathOptions::default(),
            )
            .unwrap_err(),
            TextPathError::MultilineUnsupported
        );
        assert!(matches!(
            layout_text_on_path(
                PathTextFont::SingleLine(&font),
                "This does not fit",
                &line(1.0),
                TextPathOptions::default(),
            ),
            Err(TextPathError::TextDoesNotFit { .. })
        ));
    }
}
