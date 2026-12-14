//! Where the caret stands in laid-out text, in the layout's own coordinates.

use super::{
    bent_path, block_offset, capital_reference_height, check_cancel, glyph_run_cancellable,
    line_offset, validate_options, Arc, Cluster, OutlineFace, ShapedLine, SingleLineFont,
    SingleLineOptions, TextError, TextOptions, MAX_CONTENT_CHARS, MAX_LINES,
};
use harfrust::{Font, ShaperFont};
use kurbo::{Affine, BezPath, Point, Shape, Vec2};
use skrifa::ScalerFont;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy)]
pub enum CaretFont<'a> {
    Outline { bytes: &'a [u8], face_index: u32 },
    SingleLine(&'a SingleLineFont),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    /// Point on the baseline.
    pub baseline: Point,
    /// Tangent of the baseline in radians; zero for straight text.
    pub angle: f64,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaretMap {
    /// One position before each character of the content, and one at the end.
    pub carets: Vec<Caret>,
    /// Baseline of the first line, or of the middle of a bent run. It moves
    /// with the vertical alignment exactly as the drawing does.
    pub first_baseline: f64,
}

/// Distance of a byte boundary from the line start.
fn position(clusters: &[Cluster], line: &str, byte: usize) -> f64 {
    let right_to_left = clusters
        .first()
        .zip(clusters.last())
        .is_some_and(|(first, last)| first.byte > last.byte);
    let Some(cluster) = clusters
        .iter()
        .filter(|cluster| cluster.byte <= byte)
        .max_by_key(|cluster| cluster.byte)
    else {
        return 0.0;
    };
    let next = clusters
        .iter()
        .map(|other| other.byte)
        .filter(|other| *other > cluster.byte)
        .min()
        .unwrap_or(line.len());
    // Characters sharing a cluster, such as a ligature, divide it evenly.
    let count = |end: usize| {
        line.get(cluster.byte..end)
            .map_or(0, |text| text.chars().count())
    };
    let fraction = count(byte) as f64 / count(next).max(1) as f64;
    let width = (cluster.end - cluster.start) * fraction.min(1.0);
    if right_to_left {
        cluster.end - width
    } else {
        cluster.start + width
    }
}

/// Byte offsets, in the drawn line, of every character boundary of the typed one.
fn boundaries(typed: &str, uppercase: bool) -> Vec<usize> {
    let mut offsets = vec![0];
    let mut at = 0;
    for character in typed.chars() {
        at += if uppercase {
            character.to_uppercase().map(char::len_utf8).sum()
        } else {
            character.len_utf8()
        };
        offsets.push(at);
    }
    offsets
}

/// Caret positions matching the layout of the same font, content and options.
/// Empty lines, empty content and missing glyphs still have positions.
pub fn caret_map(
    font: CaretFont<'_>,
    content: &str,
    options: TextOptions,
    cancel: &AtomicBool,
) -> Result<CaretMap, TextError> {
    check_cancel(cancel)?;
    validate_options(options)?;
    let actual = content.chars().count();
    if actual > MAX_CONTENT_CHARS {
        return Err(TextError::ContentTooLong {
            actual,
            maximum: MAX_CONTENT_CHARS,
        });
    }
    let typed: Vec<&str> = content.split('\n').collect();
    if typed.len() > MAX_LINES {
        return Err(TextError::TooManyLines {
            actual: typed.len(),
            maximum: MAX_LINES,
        });
    }
    let drawn: Vec<String> = typed
        .iter()
        .map(|line| {
            if options.uppercase {
                line.to_uppercase()
            } else {
                (*line).to_owned()
            }
        })
        .collect();
    let shaped: Vec<ShapedLine> = match font {
        CaretFont::Outline { bytes, face_index } => {
            let font = Font::new(bytes.to_vec(), face_index).ok_or(TextError::InvalidFont)?;
            let scaler = ScalerFont::force_unhinted(font.clone(), None);
            let scale = options.height_mm / capital_reference_height(&font, &scaler)?;
            if options.bend_angle_degrees != 0.0 && drawn.len() == 1 && !drawn[0].is_empty() {
                let run = glyph_run_cancellable(
                    bytes,
                    face_index,
                    &drawn[0],
                    TextOptions {
                        uppercase: false,
                        ..options
                    },
                    false,
                    cancel,
                );
                if let Ok(run) = run {
                    return bent(run, typed[0], &drawn[0], options, cancel);
                }
            }
            let shaper = ShaperFont::new(&font);
            let face = OutlineFace {
                scaler: &scaler,
                shaper: &shaper,
                scale,
            };
            drawn
                .iter()
                .map(|line| face.line(line, options.letter_spacing_mm, false, cancel))
                .collect::<Result<_, _>>()?
        }
        CaretFont::SingleLine(font) => {
            let scale = options.height_mm / font.reference_height();
            let single = SingleLineOptions {
                text: options,
                connect_touching_glyphs: true,
            };
            drawn
                .iter()
                .map(|line| font.line(line, scale, single, cancel))
                .collect::<Result<_, _>>()?
        }
    };
    let across: Vec<f64> = shaped
        .iter()
        .map(|line| line_offset(&line.path, line.advance, options.horizontal_align))
        .collect();
    let mut ink = BezPath::new();
    for (index, line) in shaped.iter().enumerate() {
        let mut path = line.path.clone();
        path.apply_affine(Affine::translate((
            across[index],
            index as f64 * options.line_height_mm,
        )));
        ink.extend(path.elements().iter().copied());
    }
    let down = block_offset(&ink, options.vertical_align);
    let mut carets = Vec::with_capacity(actual + 1);
    for (index, line) in shaped.iter().enumerate() {
        check_cancel(cancel)?;
        for byte in boundaries(typed[index], options.uppercase) {
            carets.push(Caret {
                baseline: Point::new(
                    across[index] + position(&line.clusters, &drawn[index], byte),
                    index as f64 * options.line_height_mm + down,
                ),
                angle: 0.0,
                line: index,
            });
        }
    }
    Ok(CaretMap {
        carets,
        first_baseline: down,
    })
}

fn bent(
    run: super::GlyphRun,
    typed: &str,
    drawn: &str,
    options: TextOptions,
    cancel: &AtomicBool,
) -> Result<CaretMap, TextError> {
    let arc = Arc::new(run.width_mm, options.bend_angle_degrees)?;
    let width = run.width_mm;
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut at = 0.0;
    for glyph in &run.glyphs {
        let end = at + glyph.advance_mm;
        match clusters.last_mut() {
            Some(last) if last.byte == glyph.cluster => last.end = end,
            _ => clusters.push(Cluster {
                byte: glyph.cluster,
                start: at,
                end,
            }),
        }
        at = end;
    }
    let path = bent_path(run, &arc, cancel)?;
    let ink = path.bounding_box();
    let shift = Vec2::new(
        if path.is_empty() {
            0.0
        } else {
            line_offset(&path, ink.width(), options.horizontal_align)
        },
        block_offset(&path, options.vertical_align),
    );
    let carets = boundaries(typed, options.uppercase)
        .into_iter()
        .map(|byte| {
            let (point, angle) = arc.at(position(&clusters, drawn, byte) - width * 0.5);
            Caret {
                baseline: point + shift,
                angle,
                line: 0,
            }
        })
        .collect();
    Ok(CaretMap {
        carets,
        first_baseline: shift.y,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        layout_outline, layout_single_line, BundledSingleLineFont, HorizontalAlign, VerticalAlign,
    };
    use super::*;

    const ROBOTO: &[u8] = include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf");
    const OUTLINE: CaretFont<'static> = CaretFont::Outline {
        bytes: ROBOTO,
        face_index: 0,
    };

    fn map(font: CaretFont<'_>, content: &str, options: TextOptions) -> CaretMap {
        caret_map(font, content, options, &AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn carets_enclose_the_drawn_letters_for_every_alignment() {
        let single = BundledSingleLineFont::Sans.parse().unwrap();
        for horizontal_align in [
            HorizontalAlign::Left,
            HorizontalAlign::Center,
            HorizontalAlign::Right,
        ] {
            for vertical_align in [
                VerticalAlign::Top,
                VerticalAlign::Middle,
                VerticalAlign::Bottom,
            ] {
                let options = TextOptions {
                    horizontal_align,
                    vertical_align,
                    letter_spacing_mm: 1.5,
                    ..TextOptions::default()
                };
                for (font, layout) in [
                    (
                        OUTLINE,
                        layout_outline(ROBOTO, 0, "Hill\nHH", options).unwrap(),
                    ),
                    (
                        CaretFont::SingleLine(&single),
                        layout_single_line(
                            &single,
                            "Hill\nHH",
                            SingleLineOptions {
                                text: options,
                                ..Default::default()
                            },
                        )
                        .unwrap(),
                    ),
                ] {
                    let map = map(font, "Hill\nHH", options);
                    assert_eq!(map.carets.len(), 8);
                    let lines = [&map.carets[..5], &map.carets[5..]];
                    for (index, line) in lines.iter().enumerate() {
                        assert!(line.iter().all(|caret| caret.line == index));
                        assert!(line.windows(2).all(|c| c[0].baseline.x < c[1].baseline.x));
                    }
                    assert_eq!(map.carets[0].baseline.y, map.first_baseline);
                    assert!((map.carets[5].baseline.y - map.first_baseline - 12.).abs() < 1e-9);
                    // Side bearings keep the ink a little inside the carets.
                    let ink = layout.bounds_mm;
                    let left = lines.iter().map(|l| l[0].baseline.x);
                    let right = lines.iter().map(|l| l[l.len() - 1].baseline.x);
                    let left = left.fold(f64::MAX, f64::min);
                    let right = right.fold(f64::MIN, f64::max);
                    assert!(
                        left <= ink.x0 + 0.01 && ink.x0 - left < 3.,
                        "{left} {ink:?}"
                    );
                    assert!(
                        right >= ink.x1 - 0.01 && right - ink.x1 < 4.,
                        "{right} {ink:?}"
                    );
                    // Capitals reach the requested height above their baseline.
                    assert!((ink.y0 - (map.first_baseline - 10.)).abs() < 1.5, "{ink:?}");
                }
            }
        }
    }

    #[test]
    fn empty_text_spaces_and_missing_characters_still_place_the_caret() {
        let options = TextOptions::default();
        let empty = map(OUTLINE, "", options);
        assert_eq!(empty.carets.len(), 1);
        assert_eq!(empty.carets[0].baseline, Point::new(0., 0.));
        let spaces = map(OUTLINE, "  \n", options);
        assert_eq!(spaces.carets.len(), 4);
        assert!(spaces.carets[2].baseline.x > spaces.carets[0].baseline.x);
        assert_eq!(spaces.carets[3].line, 1);
        // A character the font lacks does not stop the caret.
        let missing = map(OUTLINE, "A\u{e000}B", options);
        assert_eq!(missing.carets.len(), 4);
        assert!(missing.carets[3].baseline.x > missing.carets[1].baseline.x);
        let single = BundledSingleLineFont::Sans.parse().unwrap();
        let missing = map(CaretFont::SingleLine(&single), "A\u{e000}B", options);
        assert!(missing.carets[3].baseline.x > missing.carets[1].baseline.x);
    }

    #[test]
    fn uppercase_expansion_keeps_one_caret_per_typed_character() {
        let options = TextOptions {
            uppercase: true,
            ..TextOptions::default()
        };
        let carets = map(OUTLINE, "aßb", options).carets;
        assert_eq!(carets.len(), 4);
        let sharp = carets[2].baseline.x - carets[1].baseline.x;
        let single = carets[1].baseline.x - carets[0].baseline.x;
        assert!(sharp > single * 1.5, "{carets:?}");
    }

    #[test]
    fn bent_carets_follow_the_arc_of_the_drawing() {
        let options = TextOptions {
            bend_angle_degrees: 90.,
            horizontal_align: HorizontalAlign::Center,
            ..TextOptions::default()
        };
        let carets = map(OUTLINE, "HHHH", options).carets;
        assert_eq!(carets.len(), 5);
        assert!((carets[0].angle + carets[4].angle).abs() < 1e-9);
        assert!(carets[4].angle > 0.6 && carets[4].angle < 0.9);
        let ink = layout_outline(ROBOTO, 0, "HHHH", options)
            .unwrap()
            .bounds_mm;
        for caret in &carets {
            assert!(
                ink.inflate(3., 3.).contains(caret.baseline),
                "{caret:?} {ink:?}"
            );
        }
    }
}
