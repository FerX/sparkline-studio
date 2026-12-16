//! Scoped popup geometry. Toolbar size and native display scaling stay independent.
use eframe::egui::{self, FontId, TextStyle, Vec2};

pub(super) const ROW_HEIGHT: f32 = 26.;
pub(super) const GLYPH: f32 = 16.;
pub(super) const ICON_GAP: f32 = 6.;
pub(super) const PADDING_X: f32 = 6.;

pub(super) fn apply(ui: &mut egui::Ui) {
    let font = FontId::proportional(super::typography::BODY_SIZE);
    let style = ui.style_mut();
    style.override_font_id = Some(font.clone());
    style.text_styles.insert(TextStyle::Button, font.clone());
    style.text_styles.insert(TextStyle::Body, font);
    style.spacing.interact_size.y = ROW_HEIGHT;
    style.spacing.button_padding = Vec2::new(PADDING_X, 3.);
    style.spacing.item_spacing = Vec2::new(ICON_GAP, 2.);
    style.spacing.icon_spacing = ICON_GAP;
}

pub(super) fn content_width<'a>(
    ui: &egui::Ui,
    labels: impl Iterator<Item = &'a str>,
    icon_column: bool,
    submenu_column: bool,
) -> f32 {
    let font = TextStyle::Button.resolve(ui.style());
    let text = labels
        .map(|label| {
            ui.painter()
                .layout_no_wrap(label.to_owned(), font.clone(), ui.visuals().text_color())
                .size()
                .x
        })
        .fold(0_f32, f32::max);
    (text
        + 2. * PADDING_X
        + if icon_column { GLYPH + ICON_GAP } else { 0. }
        + if submenu_column { 20. } else { 0. })
    .ceil()
    .max(140.)
}

pub(super) fn disclosure(
    ui: &mut egui::Ui,
    title: &str,
    id: impl std::hash::Hash,
    body: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let response = egui::CollapsingHeader::new(title)
        .id_salt(id)
        .show(ui, body);
    let header = response.header_response;
    if header.clicked() {
        header.request_focus();
    }
    if header.gained_focus() {
        header.scroll_to_me(None);
    }
    let expanded = egui::collapsing_header::CollapsingState::load(ui.ctx(), header.id)
        .is_some_and(|state| state.is_open());
    ui.ctx()
        .accesskit_node_builder(header.id, |node| node.set_expanded(expanded));
    header
}

#[cfg(test)]
pub(super) fn record_row(ui: &egui::Ui, label: &str, rect: egui::Rect) {
    ui.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<Vec<(String, egui::Rect)>>(egui::Id::new("menu-rows482"))
            .push((label.to_owned(), rect));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        localization::{self, UiLocale},
        ui_metrics, Studio,
    };
    use crate::preferences::ToolbarIconSize;

    #[test]
    fn disclosure_exposes_keyboard_changes_to_accesskit() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |events| {
            let mut id = egui::Id::NULL;
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        id = disclosure(ui, "Workspace", "test-disclosure", |ui| {
                            ui.label("Pages");
                        })
                        .id;
                    });
                },
            );
            let expanded = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some("Workspace"))
                .and_then(|(_, node)| node.is_expanded());
            (id, expanded)
        };
        let (id, expanded) = frame(vec![]);
        assert_eq!(expanded, Some(false));
        ctx.memory_mut(|memory| memory.request_focus(id));
        let (_, expanded) = frame(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(expanded, Some(true));
    }

    #[test]
    fn windows482_actual_mixed_menu_rows_share_geometry_and_font() {
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                for scale in [1., 1.25] {
                    for size in [
                        ToolbarIconSize::Small,
                        ToolbarIconSize::Medium,
                        ToolbarIconSize::Large,
                    ] {
                        let ctx = egui::Context::default();
                        let mut app = Studio::initialize(&ctx, false, None);
                        ctx.set_pixels_per_point(scale);
                        ctx.set_visuals(if dark {
                            egui::Visuals::dark()
                        } else {
                            egui::Visuals::light()
                        });
                        localization::set_locale(&ctx, locale);
                        ui_metrics::install(&ctx, size);
                        let original = app.doc.clone();
                        for section in app.menu_snapshot(&ctx).sections {
                            let mut trigger = egui::Rect::NOTHING;
                            let mut output = None;
                            for frame in 0..6 {
                                ctx.data_mut(|data| {
                                    data.insert_temp(
                                        egui::Id::new("menu-rows482"),
                                        Vec::<(String, egui::Rect)>::new(),
                                    )
                                });
                                let events = if frame == 1 {
                                    vec![
                                        egui::Event::PointerMoved(trigger.center()),
                                        egui::Event::PointerButton {
                                            pos: trigger.center(),
                                            button: egui::PointerButton::Primary,
                                            pressed: true,
                                            modifiers: egui::Modifiers::NONE,
                                        },
                                        egui::Event::PointerButton {
                                            pos: trigger.center(),
                                            button: egui::PointerButton::Primary,
                                            pressed: false,
                                            modifiers: egui::Modifiers::NONE,
                                        },
                                    ]
                                } else {
                                    Vec::new()
                                };
                                output = Some(ctx.run(
                                    egui::RawInput {
                                        screen_rect: Some(egui::Rect::from_min_size(
                                            egui::Pos2::ZERO,
                                            Vec2::new(1536., 792.),
                                        )),
                                        events,
                                        ..Default::default()
                                    },
                                    |ctx| {
                                        egui::CentralPanel::default().show(ctx, |ui| {
                                            egui::menu::bar(ui, |ui| {
                                                trigger = ui
                                                    .menu_button(&section.title, |ui| {
                                                        app.window_menu_items(
                                                            ui,
                                                            ctx,
                                                            &section.items,
                                                        )
                                                    })
                                                    .response
                                                    .rect;
                                            });
                                        });
                                    },
                                ));
                            }
                            let rows = ctx
                                .data_mut(|data| {
                                    data.get_temp::<Vec<(String, egui::Rect)>>(egui::Id::new(
                                        "menu-rows482",
                                    ))
                                })
                                .unwrap();
                            assert_eq!(
                                rows.len(),
                                section.items.len(),
                                "{} {rows:?}",
                                section.title
                            );
                            let output = output.unwrap();
                            let common_width = rows.first().unwrap().1.width();
                            let mut text_offsets = Vec::new();
                            for (label, rect) in rows {
                                assert!(
                                    (rect.width() - common_width).abs() < 0.1,
                                    "mixed row widths: {label}"
                                );
                                assert!(
                                    (rect.height() - ROW_HEIGHT).abs() < 0.1,
                                    "{locale:?} {size:?} {scale} {label}: {rect:?}"
                                );
                                let (text, clip) = output
                                    .shapes
                                    .iter()
                                    .find_map(|shape| match &shape.shape {
                                        egui::Shape::Text(text) if text.galley.text() == label => {
                                            Some((text, shape.clip_rect))
                                        }
                                        _ => None,
                                    })
                                    .unwrap_or_else(|| panic!("missing label {label}"));
                                assert!(!text.galley.elided, "{label}");
                                let first = &text.galley.rows[0].glyphs[0];
                                text_offsets.push(text.pos.x + first.pos.x - rect.left());
                                assert!(
                                    text.galley
                                        .job
                                        .sections
                                        .iter()
                                        .all(|s| s.format.font_id == FontId::proportional(13.)),
                                    "{label}"
                                );
                                assert!(
                                    clip.contains_rect(
                                        text.galley.rect.translate(text.pos.to_vec2())
                                    ),
                                    "clipped {label}: {rect:?} {clip:?}"
                                );
                            }
                            assert!(
                                text_offsets
                                    .iter()
                                    .all(|offset| (*offset - text_offsets[0]).abs() < 0.6),
                                "misaligned icon/text column: {text_offsets:?}"
                            );
                            // Close the root before exercising the next section.
                            let _ = ctx.run(
                                egui::RawInput {
                                    events: vec![egui::Event::Key {
                                        key: egui::Key::Escape,
                                        physical_key: None,
                                        pressed: true,
                                        repeat: false,
                                        modifiers: egui::Modifiers::NONE,
                                    }],
                                    ..Default::default()
                                },
                                |ctx| {
                                    egui::CentralPanel::default().show(ctx, |ui| {
                                        egui::menu::bar(ui, |ui| {
                                            ui.menu_button(&section.title, |_| {});
                                        });
                                    });
                                },
                            );
                        }
                        assert_eq!(app.doc, original);
                        assert!(app.history.undo.is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn windows482_popup_width_grows_from_compact_minimum_for_long_labels() {
        let ctx = egui::Context::default();
        crate::app::typography::configure(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                apply(ui);
                assert_eq!(content_width(ui, ["Circle"].into_iter(), true, false), 140.);
                let long =
                    "A longer translated action requiring enough space for its complete label";
                assert!(content_width(ui, [long].into_iter(), true, false) > 300.);
                assert_eq!(
                    content_width(ui, [long].into_iter(), true, true)
                        - content_width(ui, [long].into_iter(), true, false),
                    20.
                );
            });
        });
    }
}
