//! Shared UI for image tone values and keyboard navigation within Dithering.

use super::localization::text;
use crate::image_tools::{self, Dither};
use eframe::egui::{self, Key};

pub(super) fn dither_key(dither: Dither) -> &'static str {
    match dither {
        Dither::None => "image.editor.dither.none",
        Dither::Threshold => "image.editor.dither.threshold",
        Dither::Ordered4x4 => "image.editor.dither.ordered",
        Dither::FloydSteinberg => "image.editor.dither.floyd_steinberg",
        Dither::Atkinson => "image.editor.dither.atkinson",
        Dither::Stucki => "image.editor.dither.stucki",
    }
}

fn open_dither_selector(ctx: &egui::Context) -> Option<egui::Id> {
    let popup = ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("dither-open-selector")));
    popup.filter(|id| egui::ComboBox::is_open(ctx, *id))
}

pub(super) fn close_open_dither_on_escape(ctx: &egui::Context) -> bool {
    open_dither_selector(ctx).is_some_and(|id| close_dither_on_escape(ctx, id))
}

fn close_dither_on_escape(ctx: &egui::Context, id: egui::Id) -> bool {
    if !ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        return false;
    }
    ctx.memory_mut(|memory| {
        memory.close_popup();
        memory.request_focus(id);
    });
    ctx.request_repaint();
    true
}

pub(super) fn route_dither_navigation(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if raw.viewport_id != egui::ViewportId::ROOT {
        return;
    }
    let Some(id) = open_dither_selector(ctx) else {
        return;
    };
    // Keep the popup's navigation out of egui's spatial focus search, which
    // also sees the form fields underneath the floating list.
    let mut steps: Vec<isize> = Vec::new();
    raw.events.retain(|event| {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        let step = match (*key, *modifiers) {
            (Key::ArrowUp, egui::Modifiers::NONE) | (Key::Tab, egui::Modifiers::SHIFT) => -1,
            (Key::ArrowDown | Key::Tab, egui::Modifiers::NONE) => 1,
            _ => return true,
        };
        steps.push(step);
        false
    });
    if !steps.is_empty() {
        ctx.data_mut(|data| data.insert_temp(id.with("dither-navigation"), steps));
    }
}

pub(super) fn tone_ui(ui: &mut egui::Ui, tone: &mut image_tools::ToneSettings) -> bool {
    let mut changed = ui
        .checkbox(&mut tone.invert, text(ui.ctx(), "image.editor.invert"))
        .changed();
    let label_width = [
        "image.editor.brightness",
        "image.editor.contrast",
        "image.editor.gamma",
        "image.editor.threshold",
    ]
    .into_iter()
    .map(|key| {
        ui.painter()
            .layout_no_wrap(
                text(ui.ctx(), key),
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x
    })
    .fold(0., f32::max);
    let precision = super::ui::decimal_places(ui.ctx());
    let sample = format!("-10.{:0<width$}", "", width = precision);
    let numeric_width = (ui
        .painter()
        .layout_no_wrap(
            sample,
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x
        + 20.)
        .max(52.);
    let slider_width = (ui.available_width() - label_width - numeric_width - 12.).max(24.);
    let threshold_active = tone.dither == Dither::Threshold;
    egui::Grid::new("image-tone-controls")
        .num_columns(3)
        .spacing([6., 6.])
        .show(ui, |ui| {
            ui.spacing_mut().slider_width = slider_width;
            for (key, value, range) in [
                ("image.editor.brightness", &mut tone.brightness, -1.0..=1.0),
                ("image.editor.contrast", &mut tone.contrast, -0.99..=0.99),
                ("image.editor.gamma", &mut tone.gamma, 0.1..=10.0),
                ("image.editor.threshold", &mut tone.threshold, 0.0..=1.0),
            ] {
                let enabled = key != "image.editor.threshold" || threshold_active;
                ui.add_enabled(enabled, egui::Label::new(text(ui.ctx(), key)))
                    .on_disabled_hover_text(text(ui.ctx(), "image.editor.threshold_inactive"));
                changed |= ui
                    .add_enabled(
                        enabled,
                        egui::Slider::new(value, range.clone())
                            .show_value(false)
                            .clamping(egui::SliderClamping::Edits),
                    )
                    .changed();
                changed |= ui
                    .add_enabled_ui(enabled, |ui| {
                        super::form_controls::numeric_field(
                            ui,
                            crate::app::numeric_stepper::DragValue::new(value)
                                .range(range)
                                .clamp_existing_to_range(false)
                                .speed(0.01)
                                .fixed_decimals(precision),
                            numeric_width,
                        )
                    })
                    .inner
                    .changed();
                ui.end_row();
            }
        });
    let original = tone.dither;
    let caption = ui.label(text(ui.ctx(), "image.editor.dither_label"));
    let salt = egui::Id::new("image-dither");
    let id = ui.make_persistent_id(salt);
    let was_open = egui::ComboBox::is_open(ui.ctx(), id);
    if was_open {
        close_dither_on_escape(ui.ctx(), id);
    }
    let combo = egui::ComboBox::from_id_salt("image-dither")
        .width(ui.available_width())
        .truncate()
        .selected_text(text(ui.ctx(), dither_key(original)))
        .show_ui(ui, |ui| dither_options(ui, &mut tone.dither, id, !was_open));
    let value = text(ui.ctx(), dither_key(tone.dither));
    let _dither = super::form_controls::finish_combo_choice(combo, caption.id, &value);
    if egui::ComboBox::is_open(ui.ctx(), id) {
        ui.data_mut(|data| data.insert_temp(egui::Id::new("dither-open-selector"), id));
    }
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("image-tone-dither-test-rect"), _dither.rect)
    });
    changed || tone.dither != original
}

fn dither_options(
    ui: &mut egui::Ui,
    dither: &mut Dither,
    selector: egui::Id,
    opened: bool,
) -> bool {
    let options = [
        Dither::None,
        Dither::Threshold,
        Dither::Ordered4x4,
        Dither::FloydSteinberg,
        Dither::Atkinson,
        Dither::Stucki,
    ];
    let rows = options
        .map(|value| ui.selectable_label(*dither == value, text(ui.ctx(), dither_key(value))));
    let steps =
        ui.data_mut(|data| data.remove_temp::<Vec<isize>>(selector.with("dither-navigation")));
    if let Some(index) = rows.iter().position(|row| row.clicked()) {
        *dither = options[index];
        return true;
    }
    let mut target = if opened {
        options.iter().position(|value| *value == *dither)
    } else {
        rows.iter().position(|row| row.has_focus())
    };
    if let Some(steps) = steps {
        let start = target.or_else(|| options.iter().position(|value| *value == *dither));
        target = start.map(|mut index| {
            for step in steps {
                index = index.saturating_add_signed(step).min(rows.len() - 1);
            }
            index
        });
    }
    if let Some(index) = target {
        let row = &rows[index];
        let focus_key = ui.id().with("dither-visible-option");
        let changed_focus = ui.data_mut(|data| {
            let previous = data.get_temp::<egui::Id>(focus_key);
            data.insert_temp(focus_key, row.id);
            previous != Some(row.id)
        });
        if !row.has_focus() {
            row.request_focus();
            ui.ctx().request_repaint();
        }
        if opened || changed_focus {
            row.scroll_to_me(None);
        }
        super::panel_tabs::paint_focus_outline(ui, row.rect);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Rect, Vec2};

    #[test]
    fn dither_selector_keeps_a_named_value_and_supports_keyboard_choice_and_escape() {
        use egui::accesskit::{Action, ActionRequest, Role};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::English);
        let mut tone = image_tools::ToneSettings {
            dither: Dither::Threshold,
            ..Default::default()
        };
        let frame = |tone: &mut image_tools::ToneSettings, event: Option<egui::Event>| {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 540.),
                )),
                events: event.into_iter().collect(),
                ..Default::default()
            };
            route_dither_navigation(&ctx, &mut raw);
            ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tone_ui(ui, tone);
                });
            })
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let key = |key| {
            Some(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
        };
        frame(&mut tone, None);
        let initial = frame(&mut tone, None);
        let (selector_id, selector_node) = initial
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::ComboBox)
            .unwrap();
        let selector_id = *selector_id;
        assert_eq!(selector_node.value(), Some("Threshold"));
        assert!(selector_node.labelled_by().iter().any(|caption| {
            initial
                .nodes
                .iter()
                .any(|(id, node)| id == caption && node.value() == Some("Dithering"))
        }));
        frame(
            &mut tone,
            Some(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target: selector_id,
                data: None,
            })),
        );
        frame(&mut tone, key(Key::Enter));
        assert!(ctx.memory(|memory| memory.any_popup_open()));
        let before_navigation = tone;
        for expected in ["Ordered 4 × 4", "Floyd–Steinberg", "Atkinson", "Stucki"] {
            frame(&mut tone, key(Key::ArrowDown));
            assert_eq!(tone, before_navigation);
            let next = frame(&mut tone, None);
            assert!(
                next.nodes
                    .iter()
                    .any(|(id, node)| { *id == next.focus && node.label() == Some(expected) }),
                "expected focus at {expected}"
            );
        }
        frame(&mut tone, key(Key::ArrowUp));
        let previous = frame(&mut tone, None);
        assert!(previous
            .nodes
            .iter()
            .any(|(id, node)| *id == previous.focus && node.label() == Some("Atkinson")));
        frame(&mut tone, key(Key::Escape));
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert_eq!(tone.dither, Dither::Threshold);
        assert_eq!(frame(&mut tone, None).focus, selector_id);

        frame(&mut tone, key(Key::Enter));
        assert!(ctx.memory(|memory| memory.any_popup_open()));
        frame(&mut tone, key(Key::ArrowDown));
        frame(&mut tone, key(Key::Enter));
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert_eq!(tone.dither, Dither::Ordered4x4);
        let selected = frame(&mut tone, None);
        assert_eq!(selected.focus, selector_id);
        assert!(selected
            .nodes
            .iter()
            .any(|(id, node)| { *id == selector_id && node.value() == Some("Ordered 4 × 4") }));
    }

    #[test]
    fn shared_tone_paint_keeps_exact_and_out_of_range_values() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        for tone in [
            image_tools::ToneSettings {
                brightness: 0.123456789,
                gamma: 1.23456789,
                threshold: 0.4123456789,
                dither: Dither::Threshold,
                ..Default::default()
            },
            image_tools::ToneSettings {
                brightness: 2.,
                gamma: 11.,
                ..Default::default()
            },
        ] {
            let mut actual = tone;
            for _ in 0..3 {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(340.);
                        assert!(!tone_ui(ui, &mut actual));
                    });
                });
            }
            assert_eq!(actual, tone);
        }
    }

    #[test]
    fn aligned_tone_form_fits_bilingual_sidebar_without_rounding_source_values() {
        for width in [220., 320.] {
            for locale in [
                super::super::localization::UiLocale::English,
                super::super::localization::UiLocale::Italian,
            ] {
                for dark in [false, true] {
                    let ctx = egui::Context::default();
                    super::super::localization::set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let expected = image_tools::ToneSettings {
                        brightness: 0.123456789,
                        contrast: -0.234567891,
                        gamma: 1.23456789,
                        threshold: 0.543210987,
                        ..Default::default()
                    };
                    let mut tone = expected;
                    for _ in 0..3 {
                        let _ = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))), ..Default::default() }, |ctx| {
                            egui::SidePanel::right("tone-form-test").exact_width(width).show(ctx, |ui| {
                                let available = ui.available_rect_before_wrap();
                                let form = ui.scope(|ui| { assert!(!tone_ui(ui, &mut tone)); }).response.rect;
                                assert!(form.right() <= available.right() + 1., "{locale:?}/{width}/{dark}: {form:?} beyond {available:?}");
                            });
                        });
                        assert_eq!(tone, expected, "presentation must not quantize the draft");
                    }
                }
            }
        }
    }
}
