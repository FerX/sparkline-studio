//! Session-only clipboard for complete processing programs.
//!
//! The clipboard deliberately excludes layer identity, artwork membership and
//! material-library links. Paste allocates fresh stage identities and admits a
//! complete draft document before publishing one Undo entry.

use super::*;
use crate::commands::processing::portable::{paste_program, same_program as portable_program_eq};
use crate::document::LayerId;

impl Studio {
    fn layer_clipboard_notice(&self, key: &str) -> String {
        localization::text_for(
            localization::locale_for_preference(self.preferences.display.language),
            key,
        )
    }
    pub(super) fn can_copy_layer_settings(&self) -> bool {
        self.portable_processing_layer(self.doc.active_layer_id())
            .is_some()
    }

    pub(super) fn copy_layer_settings(&mut self) -> bool {
        self.copy_layer_settings_for(self.doc.active_layer_id())
    }

    pub(super) fn paste_layer_settings(&mut self) -> bool {
        self.paste_layer_settings_for(self.doc.active_layer_id())
    }

    pub(super) fn can_paste_layer_settings(&self) -> bool {
        self.can_paste_layer_settings_for(self.doc.active_layer_id())
    }

    pub(super) fn copy_layer_settings_for(&mut self, layer_id: LayerId) -> bool {
        let Some(layer) = self.portable_processing_layer(layer_id) else {
            self.notice = self.layer_clipboard_notice("layer_clipboard.select");
            return false;
        };
        self.layer_settings_clipboard = Some(layer.program.clone());
        self.notice = self.layer_clipboard_notice("layer_clipboard.copied");
        true
    }

    pub(super) fn paste_layer_settings_for(&mut self, layer_id: LayerId) -> bool {
        if self.machine_busy() {
            self.notice = self.layer_clipboard_notice("layer_clipboard.busy");
            return false;
        }
        let Some(source) = self.layer_settings_clipboard.clone() else {
            self.notice = self.layer_clipboard_notice("layer_clipboard.empty");
            return false;
        };
        let Some(target) = self.portable_processing_layer(layer_id) else {
            self.notice = self.layer_clipboard_notice("layer_clipboard.select");
            return false;
        };
        if portable_program_eq(&target.program, &source) {
            self.notice = self.layer_clipboard_notice("layer_clipboard.same");
            return false;
        }

        let draft = match paste_program(
            &self.doc,
            layer_id,
            &source,
            &std::sync::atomic::AtomicBool::new(false),
        ) {
            Ok(draft) => draft,
            Err(error) => {
                self.fail_notice("layer_clipboard.notice.paste_failed", error);
                return false;
            }
        };
        let before = std::mem::replace(&mut self.doc, draft);
        if self.commit_change(before) {
            self.notice = self.layer_clipboard_notice("layer_clipboard.pasted");
            true
        } else {
            false
        }
    }

    pub(super) fn can_paste_layer_settings_for(&self, layer_id: LayerId) -> bool {
        !self.machine_busy()
            && self.layer_settings_clipboard.is_some()
            && self.portable_processing_layer(layer_id).is_some()
    }

    fn portable_processing_layer(&self, layer_id: LayerId) -> Option<&crate::document::Layer> {
        self.doc.layer(layer_id).filter(|layer| {
            layer.job_id == self.doc.active_job
                && !layer
                    .palette_key
                    .is_some_and(crate::palette::PaletteKey::is_tool)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{LayerMode, StageRecipe},
        material_contract::{LibraryId, MaterialFamilyLink, RecipeId},
    };

    fn studio() -> Studio {
        Studio::initialize(&egui::Context::default(), false, None)
    }

    fn add_second_stage(app: &mut Studio, layer_id: LayerId) {
        app.doc
            .add_processing_stage(
                layer_id,
                1,
                "Image",
                StageRecipe {
                    mode: LayerMode::Image,
                    image_tone: Some(crate::image_tools::ToneSettings {
                        invert: true,
                        brightness: 0.123456789,
                        dither: crate::image_tools::Dither::Stucki,
                        ..Default::default()
                    }),
                    speed_mm_min: 543.25,
                    power_percent: 31.5,
                    passes: 4,
                    sample_interval_mm: 0.17,
                    fill: crate::fill::FillSettings::default(),
                    cut: crate::cut_settings::CutSettings::default(),
                },
            )
            .unwrap();
        let program = app
            .doc
            .layer(layer_id)
            .unwrap()
            .program
            .with_global_passes(3)
            .unwrap();
        app.doc.replace_layer_program(layer_id, program).unwrap();
    }

    #[test]
    fn paste_copies_exact_program_with_fresh_ids_and_one_undo_only() {
        let mut app = studio();
        let source = app.doc.active_layer_id();
        add_second_stage(&mut app, source);
        let copied = app.doc.layer(source).unwrap().program.clone();
        assert!(app.copy_layer_settings_for(source));

        app.add_custom_layer(LayerMode::Line, [9, 81, 143]);
        let target = app.doc.active_layer_id();
        app.doc
            .layers
            .iter_mut()
            .find(|layer| layer.id == target)
            .unwrap()
            .name = "Keep target".into();
        app.doc
            .layers
            .iter_mut()
            .find(|layer| layer.id == target)
            .unwrap()
            .view_enabled = false;
        app.history = Default::default();
        let objects_before = app.doc.objects.clone();
        let layers_before: Vec<_> = app.doc.layers.iter().map(|layer| layer.id).collect();
        let target_before = app.doc.layer(target).unwrap().clone();
        let next_before = app.doc.next_stage_id;

        assert!(app.paste_layer_settings_for(target));
        let pasted = app.doc.layer(target).unwrap();
        assert!(portable_program_eq(&pasted.program, &copied));
        assert!(pasted
            .program
            .stages()
            .iter()
            .zip(copied.stages())
            .all(|(pasted, copied)| pasted.id != copied.id));
        assert!(pasted
            .program
            .stages()
            .iter()
            .all(|stage| stage.id >= next_before));
        assert_eq!(pasted.id, target_before.id);
        assert_eq!(pasted.job_id, target_before.job_id);
        assert_eq!(pasted.name, target_before.name);
        assert_eq!(pasted.color, target_before.color);
        assert_eq!(pasted.palette_key, target_before.palette_key);
        assert_eq!(pasted.enabled, target_before.enabled);
        assert_eq!(pasted.view_enabled, target_before.view_enabled);
        assert_eq!(pasted.material_links, target_before.material_links);
        assert_eq!(app.doc.objects, objects_before);
        assert_eq!(
            app.doc
                .layers
                .iter()
                .map(|layer| layer.id)
                .collect::<Vec<_>>(),
            layers_before
        );
        assert_eq!(app.history.undo.len(), 1);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc.layer(target).unwrap(), &target_before);
    }

    #[test]
    fn identical_portable_settings_are_noop_even_when_stage_ids_differ() {
        let mut app = studio();
        let source = app.doc.active_layer_id();
        add_second_stage(&mut app, source);
        assert!(app.copy_layer_settings_for(source));
        let before = app.doc.clone();
        let next_before = app.doc.next_stage_id;
        assert!(!app.paste_layer_settings_for(source));
        assert_eq!(app.doc, before);
        assert_eq!(app.doc.next_stage_id, next_before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn incompatible_material_link_and_exhausted_ids_fail_atomically() {
        let mut app = studio();
        let source = app.doc.active_layer_id();
        assert!(app.copy_layer_settings_for(source));
        app.add_custom_layer(LayerMode::Image, [21, 42, 63]);
        let target = app.doc.active_layer_id();
        app.doc
            .layers
            .iter_mut()
            .find(|layer| layer.id == target)
            .unwrap()
            .material_links
            .image = Some(MaterialFamilyLink {
            library_id: LibraryId::new("library").unwrap(),
            recipe_id: RecipeId::new("image-recipe").unwrap(),
            applied_fingerprint: [7; 32],
        });
        app.doc.validate().unwrap();
        app.history = Default::default();
        let before = app.doc.clone();
        assert!(!app.paste_layer_settings_for(target));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.layer_settings_clipboard.is_some());

        app.doc
            .layers
            .iter_mut()
            .find(|layer| layer.id == target)
            .unwrap()
            .material_links = Default::default();
        app.doc.next_stage_id = u64::MAX;
        let before = app.doc.clone();
        assert!(!app.paste_layer_settings_for(target));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn exhausted_paste_has_bilingual_recovery_and_preserves_clipboard_and_document() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "Layer settings could not be pasted",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile incollare le impostazioni livello",
            ),
        ] {
            let mut app = studio();
            app.preferences.display.language = language;
            let source = app.doc.active_layer_id();
            add_second_stage(&mut app, source);
            assert!(app.copy_layer_settings_for(source));
            app.add_custom_layer(LayerMode::Image, [21, 42, 63]);
            let target = app.doc.active_layer_id();
            app.history = Default::default();
            app.doc.next_stage_id = u64::MAX;
            let before = app.doc.clone();
            let clipboard = app.layer_settings_clipboard.clone();

            assert!(!app.paste_layer_settings_for(target));

            assert_eq!(app.notice, expected);
            assert!(app.has_notice_details());
            assert_eq!(app.doc, before);
            assert_eq!(app.layer_settings_clipboard, clipboard);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn reference_layers_cannot_replace_a_valid_clipboard() {
        let mut app = studio();
        assert!(app.copy_layer_settings());
        let clipboard = app.layer_settings_clipboard.clone();
        let tool = app
            .doc
            .layers
            .iter()
            .find(|layer| {
                layer
                    .palette_key
                    .is_some_and(crate::palette::PaletteKey::is_tool)
            })
            .map(|layer| layer.id);
        if let Some(tool) = tool {
            assert!(!app.copy_layer_settings_for(tool));
            assert_eq!(app.layer_settings_clipboard, clipboard);
            assert!(!app.paste_layer_settings_for(tool));
        }
    }
}
