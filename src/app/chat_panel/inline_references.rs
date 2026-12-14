//! Inline reference presentation preserves native TextEdit character positions.
use crate::assistant::references::Reference;
use eframe::egui::{self, text::CCursor, FontId, Pos2, Rect, Shape};
use std::ops::Range;

pub(super) fn spans(text: &str, references: &[Reference]) -> Vec<(Range<usize>, usize)> {
    let bindings: std::collections::HashMap<_, _> = references
        .iter()
        .enumerate()
        .map(|(index, reference)| (reference.key.as_str(), index))
        .collect();
    let mut spans = Vec::new();
    let mut previous_byte = 0;
    let mut character = 0;
    for (offset, _) in text.match_indices("@ref") {
        character += text[previous_byte..offset].chars().count();
        previous_byte = offset;
        let digits = text[offset + 4..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if digits == 0 {
            continue;
        }
        let end = offset + 4 + digits;
        if text[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        if let Some(index) = bindings.get(&text[offset + 1..end]) {
            spans.push((character..character + 4 + digits, *index));
        }
    }
    spans
}

pub(super) fn layout(
    ui: &egui::Ui,
    text: &str,
    references: &[Reference],
    width: f32,
) -> egui::text::LayoutJob {
    let mut visible: Vec<char> = text.chars().collect();
    let prefix =
        if crate::app::localization::text(ui.ctx(), "chat.reference.inline_prefix") == "Rif." {
            "Rif."
        } else {
            "Ref."
        };
    for (range, _) in spans(text, references) {
        for (index, c) in prefix.chars().enumerate() {
            visible[range.start + index] = c;
        }
    }
    let mut job = egui::text::LayoutJob::simple(
        visible.into_iter().collect(),
        FontId::proportional(14.),
        ui.visuals().text_color(),
        width,
    );
    job.sections[0].format.line_height = Some(22.);
    job
}

pub(super) fn shapes(
    ui: &egui::Ui,
    geometry: (&egui::Galley, Pos2, Rect),
    text: &str,
    references: &[Reference],
    stale: bool,
) -> Vec<Shape> {
    let (galley, origin, clip) = geometry;
    let color = if stale {
        ui.visuals().error_fg_color.gamma_multiply(0.25)
    } else {
        ui.visuals().selection.bg_fill.gamma_multiply(0.35)
    };
    let mut shapes = Vec::new();
    for (range, index) in spans(text, references) {
        // Split at actual native line wraps, including tokens wider than the field.
        let mut rect = Rect::NOTHING;
        let mut fragments = Vec::new();
        for character in range {
            let start = galley.pos_from_ccursor(CCursor::new(character));
            let next = galley.pos_from_ccursor(CCursor::new(character + 1));
            let glyph = Rect::from_min_max(
                start.min,
                egui::pos2(
                    if start.min.y == next.min.y {
                        next.min.x
                    } else {
                        start.min.x + 8.
                    },
                    start.max.y,
                ),
            );
            if rect.is_positive() && (rect.min.y - glyph.min.y).abs() > 1. {
                fragments.push(rect);
                rect = Rect::NOTHING;
            }
            rect = rect.union(glyph);
        }
        if rect.is_positive() {
            fragments.push(rect);
        }
        for rect in fragments {
            let rect = rect
                .translate(origin.to_vec2())
                .expand2(egui::vec2(2., 1.))
                .intersect(clip);
            shapes.push(Shape::rect_filled(rect, 5., color));
            shapes.push(Shape::rect_stroke(
                rect,
                5.,
                egui::Stroke::new(
                    0.6,
                    if stale {
                        ui.visuals().error_fg_color
                    } else {
                        ui.visuals().selection.stroke.color.gamma_multiply(0.5)
                    },
                ),
                egui::StrokeKind::Inside,
            ));
            ui.interact(
                rect,
                ui.id()
                    .with(("inline-reference", index, rect.min.y.to_bits())),
                egui::Sense::hover(),
            )
            .on_hover_text(format!(
                "{}\n{}",
                super::references::label(ui.ctx(), &references[index]),
                super::references::tooltip(&references[index])
            ));
        }
    }
    shapes
}

pub(super) fn deletion(
    ui: &egui::Ui,
    id: egui::Id,
    text: &str,
    references: &[Reference],
) -> Option<(usize, usize)> {
    if !ui.memory(|memory| memory.has_focus(id)) {
        return None;
    }
    let range = egui::TextEdit::load_state(ui.ctx(), id)?
        .cursor
        .char_range()?;
    if range.primary.index != range.secondary.index {
        return None;
    }
    let caret = range.primary.index;
    for (span, index) in spans(text, references) {
        let backwards = caret > span.start
            && caret <= span.end
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace));
        let forwards = caret >= span.start
            && caret < span.end
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete));
        if backwards || forwards {
            return Some((index, span.start));
        }
    }
    None
}

pub(super) fn cursor_after_deletion(ctx: &egui::Context, id: egui::Id, character: usize) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(CCursor::new(character))));
        state.store(ctx, id);
    }
}

/// Expand native replacement/deletion to token boundaries, retaining newly typed text.
pub(super) fn normalize_edit(
    before: &str,
    after: &str,
    references: &[Reference],
) -> Option<(String, usize)> {
    let old: Vec<char> = before.chars().collect();
    let new: Vec<char> = after.chars().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let end = old.len() - suffix;
    let mut expanded = prefix..end;
    for (span, _) in spans(before, references) {
        if prefix < span.end && end > span.start {
            expanded.start = expanded.start.min(span.start);
            expanded.end = expanded.end.max(span.end);
        }
    }
    if expanded == (prefix..end) {
        return None;
    }
    let inserted = &new[prefix..new.len() - suffix];
    let value = old[..expanded.start]
        .iter()
        .chain(inserted)
        .chain(&old[expanded.end..])
        .collect();
    Some((value, expanded.start + inserted.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_labels_keep_unicode_cursor_positions_and_distinct_tokens() {
        let mut doc = crate::document::Document::default();
        let id = doc.add(
            "One",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [1., 1.],
        );
        let refs = vec![
            Reference::capture(&doc, 0, 0, 1, &[id]).unwrap(),
            Reference::capture(&doc, 0, 0, 10, &[id]).unwrap(),
        ];
        let text = "Allìnea @ref1 con @ref10 e continua";
        let ranges = spans(text, &refs);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].0, 8..13);
        assert_eq!(
            normalize_edit("é @ref1 fin", "é @ref fin", &refs),
            Some(("é  fin".into(), 2))
        );
        assert_eq!(
            normalize_edit("é @ref1 fin", "é @rXef1 fin", &refs),
            Some(("é X fin".into(), 3))
        );
        assert!(normalize_edit("é @ref1 fin", "é @ref1 fini", &refs).is_none());
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let job = layout(ui, text, &refs, 200.);
                assert_eq!(job.text.chars().count(), text.chars().count());
                assert!(job.text.contains("Ref.1 con Ref.10"));
                assert!(!job.text.contains("@ref"));
            });
        });
    }
}
