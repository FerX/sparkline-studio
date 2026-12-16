use super::{tr, BoxType};
use eframe::egui::{self, Align2, Color32, Pos2, Sense, Stroke, TextStyle, Ui, Vec2};

use crate::app::form_controls::{header_height, WIDE_THRESHOLD};

const TYPES: [BoxType; 3] = [
    BoxType::Rectangular,
    BoxType::FoldingCarton,
    BoxType::Polyhedra,
];

impl BoxType {
    fn captions(self) -> (&'static str, &'static str) {
        match self {
            Self::Rectangular => ("box.type.rect_short", "box.type.rect_hint"),
            Self::FoldingCarton => ("box.type.carton_short", "box.type.carton_hint"),
            Self::Polyhedra => ("box.type.poly_short", "box.type.poly_hint"),
        }
    }
}

pub(super) fn box_type_selector(ui: &mut Ui, current: BoxType) -> Option<BoxType> {
    let labels = TYPES.map(|kind| tr(ui.ctx(), kind.captions().0));
    let widths = labels.each_ref().map(|label| {
        ui.painter()
            .layout_no_wrap(
                label.clone(),
                TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x
            .ceil()
            + 56.
    });
    let mut picked = None;
    // Keep the same presentation across editors, even when one has fewer tools.
    if ui.ctx().screen_rect().width() >= WIDE_THRESHOLD
        && ui.available_width() >= widths.iter().sum::<f32>() + 2. * ui.spacing().item_spacing.x
    {
        for ((kind, label), width) in TYPES.into_iter().zip(labels).zip(widths) {
            if choice(ui, kind, current, &label, width, false).clicked() {
                picked = Some(kind);
            }
        }
    } else {
        let title = tr(ui.ctx(), current.key());
        let width = ui.available_width().clamp(210., 265.);
        let combo = egui::ComboBox::from_id_salt("box-type")
            .width(width)
            .selected_text("")
            .height(200.)
            .show_ui(ui, |ui| {
                for kind in TYPES {
                    let name = tr(ui.ctx(), kind.key());
                    if choice(ui, kind, current, &name, 282., true).clicked() {
                        picked = Some(kind);
                    }
                }
                picked.is_some()
            });
        let rect = combo.response.rect;
        let ink = ui.style().interact(&combo.response).text_color();
        draw(
            ui,
            current,
            rect.left_center() + Vec2::new(21., 0.),
            28.,
            ui.visuals().hyperlink_color,
        );
        ui.painter()
            .with_clip_rect(rect.shrink2(Vec2::new(23., 0.)))
            .text(
                rect.left_center() + Vec2::new(42., 0.),
                Align2::LEFT_CENTER,
                &title,
                TextStyle::Button.resolve(ui.style()),
                ink,
            );
        crate::app::form_controls::finish_named_combo_choice(
            combo,
            &tr(ui.ctx(), "box.type"),
            &title,
        )
        .on_hover_text(title);
    }
    picked.filter(|kind| *kind != current)
}

fn choice(
    ui: &mut Ui,
    kind: BoxType,
    current: BoxType,
    label: &str,
    width: f32,
    detail: bool,
) -> egui::Response {
    let selected = kind == current;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(width, if detail { 54. } else { header_height(ui) }),
        Sense::click(),
    );
    let name = tr(ui.ctx(), kind.key());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            &name,
        )
    });
    let style = ui.style().interact_selectable(&response, selected);
    let border = if selected || response.has_focus() {
        ui.visuals().selection.stroke
    } else {
        style.bg_stroke
    };
    ui.painter().rect(
        rect,
        style.corner_radius,
        style.weak_bg_fill,
        border,
        egui::StrokeKind::Inside,
    );
    let ink = style.text_color();
    draw(
        ui,
        kind,
        rect.left_center() + Vec2::new(if detail { 26. } else { 23. }, 0.),
        if detail { 40. } else { 34. },
        if selected {
            ui.visuals().selection.stroke.color
        } else {
            ink
        },
    );
    let left = rect.left_center() + Vec2::new(if detail { 54. } else { 46. }, 0.);
    ui.painter().text(
        left - Vec2::new(0., if detail { 9. } else { 0. }),
        Align2::LEFT_CENTER,
        label,
        TextStyle::Button.resolve(ui.style()),
        ink,
    );
    if detail {
        ui.painter().text(
            left + Vec2::new(0., 10.),
            Align2::LEFT_CENTER,
            tr(ui.ctx(), kind.captions().1),
            TextStyle::Small.resolve(ui.style()),
            ink,
        );
    }
    response.on_hover_text(name)
}

fn draw(ui: &Ui, kind: BoxType, center: Pos2, size: f32, color: Color32) {
    let point =
        |(x, y): (i8, i8)| center + Vec2::new(x as f32 - 24., y as f32 - 24.) * (size / 48.);
    let stroke = Stroke::new(1.4, color);
    let path = |points: &[(i8, i8)]| {
        ui.painter().add(egui::Shape::line(
            points.iter().copied().map(point).collect(),
            stroke,
        ));
    };
    match kind {
        BoxType::Rectangular => {
            path(&[
                (3, 14),
                (22, 5),
                (45, 14),
                (25, 23),
                (3, 14),
                (3, 32),
                (25, 43),
                (45, 33),
                (45, 14),
            ]);
            path(&[(22, 5), (22, 15), (12, 19)]);
            path(&[(22, 15), (34, 19)]);
            path(&[(25, 23), (25, 43)]);
            for y in [28, 36] {
                path(&[
                    (20, y - 2),
                    (25, y),
                    (30, y - 2),
                    (30, y + 2),
                    (25, y + 4),
                    (20, y + 2),
                    (20, y - 2),
                ]);
            }
        }
        BoxType::FoldingCarton => {
            path(&[
                (3, 14),
                (6, 8),
                (12, 8),
                (14, 14),
                (14, 6),
                (17, 3),
                (28, 3),
                (31, 6),
                (31, 14),
                (33, 8),
                (40, 8),
                (42, 14),
                (46, 18),
                (46, 29),
                (42, 33),
                (40, 39),
                (33, 39),
                (31, 33),
                (31, 43),
                (14, 43),
                (14, 33),
                (12, 39),
                (6, 39),
                (3, 33),
                (3, 14),
            ]);
            for x in [14, 31, 42] {
                for y in [14, 20, 26, 32] {
                    path(&[(x, y), (x, (y + 3).min(33))]);
                }
            }
            for y in [14, 33] {
                for x in [3, 9, 15, 21, 27, 33, 39] {
                    path(&[(x, y), (x + 3, y)]);
                }
            }
        }
        BoxType::Polyhedra => {
            path(&[
                (24, 3),
                (44, 15),
                (40, 35),
                (24, 45),
                (7, 35),
                (4, 15),
                (24, 3),
                (13, 19),
                (24, 33),
                (35, 19),
                (24, 3),
            ]);
            path(&[(4, 15), (13, 19), (35, 19), (44, 15)]);
            path(&[(13, 19), (7, 35), (24, 33), (40, 35), (35, 19)]);
            path(&[(24, 33), (24, 45)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::localization::{set_locale, UiLocale};

    #[test]
    fn both_picker_layouts_select_a_different_family_in_each_language() {
        for language in [UiLocale::Italian, UiLocale::English] {
            for width in [911., 1366.] {
                let ctx = egui::Context::default();
                set_locale(&ctx, language);
                let frame = |events| {
                    let mut picked = None;
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(width, 459.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                ui.horizontal(|ui| {
                                    picked = box_type_selector(ui, BoxType::Rectangular);
                                });
                            });
                        },
                    );
                    (picked, output)
                };
                let click = |pos| {
                    let button = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    };
                    frame(vec![egui::Event::PointerMoved(pos), button(true)]);
                    frame(vec![button(false)]).0
                };
                let find = |key| {
                    let label = tr(&ctx, key);
                    let (_, output) = frame(vec![]);
                    output
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == label => {
                                let rect = t.visual_bounding_rect();
                                assert!(s.clip_rect.expand(1.).contains_rect(rect), "{label}");
                                Some(rect.center())
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("Missing {label} at {width}"))
                };
                frame(vec![]);
                let key = if width < 1000. {
                    assert_eq!(click(find(BoxType::Rectangular.key())), None);
                    frame(vec![]);
                    frame(vec![]);
                    find(BoxType::Polyhedra.captions().1);
                    BoxType::FoldingCarton.key()
                } else {
                    find(BoxType::Polyhedra.captions().0);
                    BoxType::FoldingCarton.captions().0
                };
                assert_eq!(click(find(key)), Some(BoxType::FoldingCarton));
            }
        }
    }
}
