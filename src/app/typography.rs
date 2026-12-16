//! Deterministic application-chrome typography.
//!
//! Artwork fonts remain independent. This installs the already licensed,
//! bundled Roboto faces for UI text while keeping every built-in fallback and
//! the built-in family order intact, with an explicit Unicode fallback last.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::{collections::BTreeMap, sync::Arc};

pub(super) const BODY_SIZE: f32 = 13.;
pub(super) const PANEL_TITLE_SIZE: f32 = 15.;

const UI_FONT_NAME: &str = "SparkLine UI Roboto Regular";
const UI_FONT_BYTES: &[u8] = include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf");
const UI_BOLD_NAME: &str = "SparkLine UI Roboto Bold";
const UI_BOLD_BYTES: &[u8] = include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf");

const UI_FALLBACK_NAME: &str = "SparkLine UI Noto CJK";
const UI_FALLBACK_BYTES: &[u8] = include_bytes!("../../assets/fonts/ui/NotoSansCJKsc-Regular.otf");
pub(super) const UI_FALLBACK_COPYRIGHT: &str = include_str!("../../assets/fonts/ui/COPYRIGHT.txt");
pub(super) const UI_FALLBACK_LICENSE: &str = include_str!("../../assets/fonts/ui/OFL.txt");

fn bold_family() -> FontFamily {
    FontFamily::Name(UI_BOLD_NAME.into())
}

/// egui's `strong` changes ink, not font weight. Reuse the configured heading
/// family for emphasis, retaining the caller's body/button size and color.
pub(super) fn emphasis(ui: &egui::Ui, text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text)
        .family(TextStyle::Heading.resolve(ui.style()).family)
        .strong()
}

pub(super) fn configure(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
    let text_styles = text_styles();
    ctx.all_styles_mut(move |style| style.text_styles = text_styles.clone());
}

fn font_definitions() -> FontDefinitions {
    let mut definitions = FontDefinitions::default();
    definitions.font_data.insert(
        UI_FONT_NAME.to_owned(),
        Arc::new(FontData::from_static(UI_FONT_BYTES)),
    );
    let proportional = definitions
        .families
        .entry(FontFamily::Proportional)
        .or_default();
    proportional.retain(|name| name != UI_FONT_NAME);
    proportional.insert(0, UI_FONT_NAME.to_owned());
    let mut bold = proportional.clone();
    bold.insert(0, UI_BOLD_NAME.to_owned());
    definitions.font_data.insert(
        UI_BOLD_NAME.to_owned(),
        Arc::new(FontData::from_static(UI_BOLD_BYTES)),
    );
    definitions.families.insert(bold_family(), bold);
    definitions.font_data.insert(
        UI_FALLBACK_NAME.to_owned(),
        Arc::new(FontData::from_static(UI_FALLBACK_BYTES)),
    );
    for family in definitions.families.values_mut() {
        family.push(UI_FALLBACK_NAME.to_owned());
    }
    definitions
}

fn text_styles() -> BTreeMap<TextStyle, FontId> {
    use FontFamily::{Monospace, Proportional};

    [
        (TextStyle::Small, FontId::new(11.0, Proportional)),
        (TextStyle::Body, FontId::new(BODY_SIZE, Proportional)),
        (TextStyle::Button, FontId::new(BODY_SIZE, Proportional)),
        (TextStyle::Heading, FontId::new(18.0, bold_family())),
        (TextStyle::Monospace, FontId::new(12.0, Monospace)),
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrifa::{FontRef, MetadataProvider};

    #[test]
    fn bundled_roboto_and_builtin_order_precede_last_resort_unicode_fallback() {
        let original = FontDefinitions::default();
        let configured = font_definitions();

        let proportional = configured
            .families
            .get(&FontFamily::Proportional)
            .expect("egui defines a proportional family");
        assert_eq!(proportional.first().map(String::as_str), Some(UI_FONT_NAME));
        assert_eq!(
            &proportional[1..proportional.len() - 1],
            original.families[&FontFamily::Proportional].as_slice()
        );
        assert_eq!(
            configured.families[&FontFamily::Monospace]
                [..original.families[&FontFamily::Monospace].len()],
            original.families[&FontFamily::Monospace]
        );
        assert!(configured.font_data.contains_key(UI_FONT_NAME));
        let bold = &configured.families[&bold_family()];
        assert_eq!(bold[0], UI_BOLD_NAME);
        assert_eq!(&bold[1..], proportional.as_slice());
        for family in configured.families.values() {
            assert_eq!(family.last().map(String::as_str), Some(UI_FALLBACK_NAME));
        }
    }

    #[test]
    fn primary_face_covers_reviewed_italian_interface_text() {
        for bytes in [UI_FONT_BYTES, UI_BOLD_BYTES] {
            let font = FontRef::new(bytes).expect("the pinned UI face remains valid");
            let charmap = font.charmap();
            let sample = "Velocità, modalità, più, perché";
            let missing = sample
                .chars()
                .filter(|character| !character.is_whitespace())
                .filter(|character| charmap.map(*character).is_none())
                .collect::<Vec<_>>();
            assert!(missing.is_empty(), "missing Italian glyphs: {missing:?}");
        }
    }

    #[test]
    fn emphasis_uses_a_real_bold_face_without_replacing_the_artwork_face() {
        use skrifa::raw::TableProvider;
        let regular = FontRef::new(UI_FONT_BYTES).unwrap();
        let bold = FontRef::new(UI_BOLD_BYTES).unwrap();
        assert_eq!(regular.os2().unwrap().us_weight_class(), 400);
        assert_eq!(bold.os2().unwrap().us_weight_class(), 700);
        assert_ne!(UI_FONT_BYTES, UI_BOLD_BYTES);
    }

    #[test]
    fn logical_style_sizes_match_the_approved_contract() {
        let styles = text_styles();
        assert_eq!(styles[&TextStyle::Body], FontId::proportional(13.0));
        assert_eq!(styles[&TextStyle::Button], FontId::proportional(13.0));
        assert_eq!(styles[&TextStyle::Small], FontId::proportional(11.0));
        assert_eq!(
            styles[&TextStyle::Heading],
            FontId::new(18.0, bold_family())
        );
        assert_eq!(styles[&TextStyle::Monospace], FontId::monospace(12.0));
    }
    #[test]
    fn unicode_names_resolve_real_glyphs_in_all_chrome_families() {
        let face = FontRef::new(UI_FALLBACK_BYTES).unwrap();
        let names = [
            "東京",
            "中国",
            "臺灣",
            "香港",
            "한국어",
            "カタカナ",
            "ひらがな",
            "名前１２３",
            "上海 北京",
            "Caffè — 東京",
        ];
        for name in names {
            for ch in name.chars().filter(|ch| !ch.is_whitespace()) {
                assert!(face.charmap().map(ch).is_some(), "missing {ch}");
            }
        }
        for dark in [false, true] {
            for scale in [1.0, 2.0] {
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(scale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                configure(&ctx);
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    for family in [
                        FontFamily::Proportional,
                        bold_family(),
                        FontFamily::Monospace,
                    ] {
                        let id = FontId::new(13.0, family);
                        ctx.fonts(|fonts| {
                            for name in names {
                                assert!(
                                    fonts.has_glyphs(&id, name),
                                    "{name} dark={dark} scale={scale}"
                                );
                                let galley = fonts.layout_no_wrap(
                                    name.to_owned(),
                                    id.clone(),
                                    egui::Color32::WHITE,
                                );
                                assert!(galley.size().x.is_finite() && galley.size().x > 0.0);
                            }
                        });
                    }
                });
            }
        }
    }
}
