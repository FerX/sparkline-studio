//! Admission boundary for ordered processing-layer drafts.
use super::layer_editor::{LayerEditor, LayerEditorAction};
use super::menu_commands::selection_actions::SelectionAction;
use super::*;
pub(super) fn identity_description(ctx: &egui::Context, layer: &crate::document::Layer) -> String {
    let key = match layer.palette_key {
        None => "layer_identity.custom",
        Some(key) if key.is_tool() => "layer_identity.reference",
        Some(_) => "layer_identity.palette",
    };
    super::localization::text_with(
        ctx,
        key,
        &[
            ("code", layer.palette_label()),
            ("name", layer.name.clone()),
        ],
    )
}

/// Shared palette identity: keep the code inside its source-color swatch.
pub(super) fn palette_badge(
    ui: &mut egui::Ui,
    label: &str,
    color: [u8; 3],
    size: Vec2,
    selected: bool,
) -> egui::Response {
    let swatch = Color32::from_rgb(color[0], color[1], color[2]);
    let ink = if u32::from(color[0]) * 299 + u32::from(color[1]) * 587 + u32::from(color[2]) * 114
        > 150000
    {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let mut button = egui::Button::new(egui::RichText::new(label).color(ink))
        .truncate()
        .fill(swatch);
    if selected {
        button = button.stroke(egui::Stroke::new(2.0, super::ui::TOOL_BLUE));
    }
    ui.add_sized(size, button)
}

impl Studio {
    pub(super) fn existing_palette_layers(&self) -> impl Iterator<Item = &crate::document::Layer> {
        self.doc
            .active_job_layers()
            .filter(|layer| layer.palette_key.is_none())
    }

    pub(super) fn preparation_section(&self) -> u8 {
        self.preparation_tab
    }

    pub(super) fn set_preparation_section(&mut self, section: u8) {
        self.finish_edit();
        self.preparation_tab = if section <= 2 { section } else { 0 };
    }

    pub(super) fn layer_context_menu(
        &mut self,
        ui: &mut egui::Ui,
        layer: crate::document::LayerId,
    ) {
        use super::localization::{text, text_with};
        if ui.button(text(ui.ctx(), "edit_layers")).clicked() {
            self.open_layer_editor(layer);
            ui.close_menu();
        }
        if ui
            .button(text(ui.ctx(), "menu.copy_layer_settings"))
            .clicked()
        {
            self.copy_layer_settings_for(layer);
            ui.close_menu();
        }
        if ui
            .add_enabled(
                self.can_paste_layer_settings_for(layer),
                egui::Button::new(text(ui.ctx(), "menu.paste_layer_settings")),
            )
            .clicked()
        {
            self.paste_layer_settings_for(layer);
            ui.close_menu();
        }
        ui.separator();
        let assignment_hint = self.processing_assignment_disabled(ui.ctx());
        if ui
            .add_enabled(
                assignment_hint.is_none(),
                egui::Button::new(text(ui.ctx(), "assign_selected")),
            )
            .on_disabled_hover_text(text(ui.ctx(), assignment_hint.unwrap_or("select_artwork")))
            .clicked()
            && self.processing_assignment_disabled(ui.ctx()).is_none()
        {
            self.assign_selection_processing(Some(layer));
            ui.close_menu();
        }
        if ui
            .button(text(ui.ctx(), "select_active_layer_artwork"))
            .clicked()
        {
            self.selection = self
                .editable_objects()
                .filter(|object| object.processing_assigned && object.layer_id == layer)
                .map(|object| object.id)
                .collect();
            self.selected = self.selection.first().copied();
            ui.close_menu();
        }
        let unassigned = self
            .editable_objects()
            .filter(|object| !object.processing_assigned)
            .count();
        if ui
            .add_enabled(
                unassigned > 0,
                egui::Button::new(text_with(
                    ui.ctx(),
                    "select_unassigned_count",
                    &[("count", unassigned.to_string())],
                )),
            )
            .clicked()
        {
            self.selection = self
                .editable_objects()
                .filter(|object| !object.processing_assigned)
                .map(|object| object.id)
                .collect();
            self.selected = self.selection.first().copied();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                assignment_hint.is_none(),
                egui::Button::new(text(ui.ctx(), "remove_processing")),
            )
            .on_disabled_hover_text(text(
                ui.ctx(),
                assignment_hint.unwrap_or("unassign_processing_help"),
            ))
            .clicked()
            && self.processing_assignment_disabled(ui.ctx()).is_none()
        {
            self.assign_selection_processing(None);
            ui.close_menu();
        }
    }

    fn processing_assignment_disabled(&self, ctx: &egui::Context) -> Option<&'static str> {
        self.selection_actions(self.document_commands_available(ctx))
            .disabled_hint(SelectionAction::ProcessingLayer)
    }

    pub(super) fn assign_selection_processing(&mut self, layer: Option<crate::document::LayerId>) {
        self.finish_edit();
        let before = self.doc.clone();
        let selection = self.selected_ids();
        let result = match layer {
            Some(layer) => self.doc.assign_layer(&selection, layer),
            None => self.doc.unassign_processing(&selection),
        };
        self.finish_document_action(before, result);
    }

    pub(super) fn edit_layer_visibility(&mut self, id: crate::document::LayerId, shown: bool) {
        if self.doc.version < 14 {
            self.notice = super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "layer_show_upgrade",
            );
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        let before = self.doc.clone();
        let result = self.doc.set_layer_visibility(id, shown);
        self.finish_document_action(before, result);
        self.prune_hidden_selection();
    }

    pub(super) fn prune_hidden_selection(&mut self) {
        self.selected = self.selected.filter(|id| {
            self.doc
                .objects
                .iter()
                .any(|object| object.id == *id && self.doc.artwork_visible(object))
        });
        self.selection.retain(|id| {
            self.doc
                .objects
                .iter()
                .any(|object| object.id == *id && self.doc.artwork_visible(object))
        });
    }

    #[cfg(test)]
    pub(super) fn add_custom_layer(&mut self, mode: crate::document::LayerMode, color: [u8; 3]) {
        self.finish_edit();
        let before = self.doc.clone();
        let name = format!("C{:02}", self.doc.next_layer_id);
        let result = self
            .doc
            .add_layer(&name, color, mode, 1000., 20.)
            .and_then(|id| {
                let (program, next) = crate::layer_defaults::instantiate(
                    self.preferences.layer_defaults.generic(mode)?,
                    self.doc.next_stage_id,
                )?;
                // Reserve the new identities before validating the replacement program.
                self.doc.next_stage_id = next;
                self.doc.replace_layer_program(id, program)?;
                self.doc.set_active_layer(id)
            });
        self.finish_document_action(before, result);
    }

    pub(super) fn select_active_layer_artwork(&mut self) {
        let layer = self.doc.active_layer_id();
        self.selection = self
            .editable_objects()
            .filter(|object| object.processing_assigned && object.layer_id == layer)
            .map(|object| object.id)
            .collect();
        self.selected = self.selection.iter().next().copied();
    }

    pub(super) fn activate_palette_entry(
        &mut self,
        key: Option<crate::palette::PaletteKey>,
        existing: Option<crate::document::LayerId>,
    ) {
        if self.reject_pending_node_job() {
            return;
        }
        if self.scissors_editor.is_some() {
            self.scissors_select_destination(key, existing);
            return;
        }
        self.finish_edit();
        let before = self.doc.clone();
        let selected = self.selected_ids();
        let result = key
            .map_or_else(
                || existing.ok_or_else(|| "Palette layer is unavailable".to_owned()),
                |key| {
                    self.doc
                        .resolve_palette_layer_with_defaults(key, &self.preferences.layer_defaults)
                },
            )
            .and_then(|id| {
                self.doc.set_active_layer(id)?;
                if selected.is_empty() {
                    Ok(())
                } else {
                    self.doc.assign_layer(&selected, id)
                }
            });
        let succeeded = result.is_ok();
        self.finish_document_action(before, result);
        if succeeded {
            self.clear_resolved_assignment_error();
        }
        if succeeded && selected.is_empty() {
            self.select_active_layer_artwork();
        }
    }

    pub(super) fn request_palette_entry(
        &mut self,
        ctx: &egui::Context,
        key: Option<crate::palette::PaletteKey>,
        existing: Option<crate::document::LayerId>,
    ) {
        if self.palette_disabled_hint(ctx).is_none() {
            self.activate_palette_entry(key, existing);
        }
    }

    pub(super) fn palette_disabled_hint(&self, ctx: &egui::Context) -> Option<&'static str> {
        if self.scissors_editor.is_some() {
            return None;
        }
        let document = self.document_commands_available(ctx);
        if !self.selection_commands_idle(document) || super::ui::text_owned_primary_press(ctx) {
            return Some("toolbar.finish_operation");
        }
        if self.selected.is_none() && self.selection.is_empty() {
            return None;
        }
        (!(self.editing_owner_visible() && self.numeric_selection().is_some()))
            .then_some("toolbar.need_visible_selection")
    }

    pub(super) fn open_layer_editor(&mut self, selected: crate::document::LayerId) {
        if self.machine_busy() {
            self.notice = self.notice_text("layer.notice.stop_machine_before_settings");
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        let layers: Vec<_> = self.doc.active_job_layers().cloned().collect();
        match LayerEditor::new(
            self.revision,
            &layers,
            Some(selected),
            &self.preferences,
            self.doc.next_stage_id,
        ) {
            Ok(editor) => self.layer_editor = Some(editor.with_symbols(&self.preferences_path)),
            Err(error) => self.fail_notice("layer.notice.open_failed", error),
        }
    }
    pub(super) fn layer_editor_modal(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.layer_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            self.notice = self.notice_text("layer.notice.document_changed");
            return;
        }
        editor.air_available = self.air_mode() != Default::default();
        editor.whole_job_air = self.air_plan().whole_job;
        match editor.show_with_page(ctx, Some(&self.doc)) {
            LayerEditorAction::None => self.layer_editor = Some(editor),
            LayerEditorAction::Cancel => self.notice = self.notice_text("layer.notice.cancelled"),
            LayerEditorAction::Apply {
                layers,
                preferences,
                next_stage_id,
            } => {
                let mut draft = self.doc.clone();
                draft.next_stage_id = next_stage_id;
                draft
                    .layers
                    .retain(|layer| layer.job_id != draft.active_job);
                draft.layers.extend(layers);
                let admission = draft.validate().and_then(|()| {
                    save_reviewed_preferences(
                        &self.preferences_path,
                        &self.preferences,
                        &editor.original_preferences,
                        &preferences,
                    )
                });
                if let Err(error) = admission {
                    editor.report_admission_error(error.clone());
                    self.fail_notice("layer.notice.apply_failed", error);
                    self.layer_editor = Some(editor);
                    return;
                }
                let before = std::mem::replace(&mut self.doc, draft);
                self.preferences = *preferences;
                self.commit_change(before);
                self.notice = self.notice_text("layer.notice.applied");
            }
        }
    }
}

fn save_reviewed_preferences(
    path: &std::path::Path,
    current: &crate::preferences::Preferences,
    expected: &crate::preferences::Preferences,
    proposed: &crate::preferences::Preferences,
) -> Result<(), String> {
    let disk = crate::preferences::load_preferences(path);
    if current != expected || disk.warning.is_some() || disk.preferences != *expected {
        return Err("Preferences changed while layer settings were open. Reopen the editor before applying.".into());
    }
    crate::preferences::save_preferences_atomic(path, proposed).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::{save_preferences_atomic, Preferences};
    #[test]
    fn preparation_tabs_keep_machine_and_do_not_mutate_or_connect() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        for section in [1, 2, 0, 1, 0] {
            app.set_preparation_section(section);
            assert_eq!(app.preparation_section(), section);
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| app.inspector(ctx),
                );
            }
            let tabs = ctx
                .data_mut(|data| {
                    data.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                        "tab-strip-test",
                        "preparation-sections",
                    )))
                })
                .unwrap();
            assert_eq!(tabs.len(), 3);
            let (machine, clip) = ctx
                .data_mut(|data| {
                    data.get_temp::<(Rect, Rect)>(egui::Id::new("machine-essential-test-rect"))
                })
                .unwrap();
            assert!(clip.intersects(machine));
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    fn layer_eye_hides_canvas_hits_and_snap_without_changing_artwork() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc = Document::default();
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [20., 20.], [30., 20.]);
        app.saved = app.doc.clone();
        app.snap = true;
        app.select_single(Some(id));
        let before = app.doc.clone();
        let layer = app.doc.active_layer_id();
        assert_eq!(app.hit([20., 20.]), Some(id));
        assert!(app.snap_result([20., 20.]).is_some());
        app.edit_layer_visibility(layer, false);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects, before.objects);
        assert!(app.doc.layer(layer).unwrap().enabled);
        assert!(app.selected_ids().is_empty());
        assert_eq!(app.hit([20., 20.]), None);
        assert!(app.snap_result([20., 20.]).is_none());
        // Explicit layer selection remains distinct from hit/Select All.
        app.select_active_layer_artwork();
        assert_eq!(app.selected_ids(), vec![id]);
        assert!(!app.doc.layer(layer).unwrap().view_enabled);
        app.edit_layer_visibility(layer, false);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert!(!app.doc.layer(layer).unwrap().view_enabled);
        assert!(app.selected_ids().is_empty());
        app.undo_action();
        assert!(!app.dirty());
    }

    #[test]
    fn identity_presentation_uses_saved_kind_not_name_or_color() {
        use super::super::localization::{set_locale, UiLocale};
        use crate::palette::PaletteKey;
        let context = egui::Context::default();
        let mut custom = crate::document::Layer::default_line();
        custom.name = "00".into();
        custom.color = PaletteKey::Gray.display_rgb();
        let mut canonical = custom.clone();
        canonical.palette_key = Some(PaletteKey::Gray);
        let mut reference = custom.clone();
        reference.palette_key = Some(PaletteKey::Tool1);
        let originals = [custom.clone(), canonical.clone(), reference.clone()];
        for (locale, expected) in [
            (
                UiLocale::English,
                ["Layer · 00", "Palette 00 · 00", "Reference T1 · 00"],
            ),
            (
                UiLocale::Italian,
                ["Livello · 00", "Palette 00 · 00", "Riferimento T1 · 00"],
            ),
        ] {
            set_locale(&context, locale);
            for (layer, expected) in originals.iter().zip(expected) {
                assert_eq!(identity_description(&context, layer), expected);
            }
        }
        assert_eq!(originals, [custom, canonical, reference]);
    }

    #[test]
    fn palette_without_selection_selects_only_the_active_page_layer_without_history() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.doc.objects.clear();
        let red = app
            .doc
            .resolve_palette_layer(crate::palette::PaletteKey::Red)
            .unwrap();
        let one = app
            .doc
            .add("Other color", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let two = app
            .doc
            .add("Red source", Geometry::Rectangle, [50., 10.], [20., 20.]);
        app.doc.assign_layer(&[two], red).unwrap();
        let first_page = app.doc.active_page;
        let other_page = app
            .doc
            .add_page(app.doc.active_job, "Other Page", [300., 220.], [320., 0.])
            .unwrap();
        app.doc.set_active_page(other_page).unwrap();
        let other = app.doc.add(
            "Other Page source",
            Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        app.doc.assign_layer(&[other], red).unwrap();
        app.doc.set_active_page(first_page).unwrap();
        app.doc.set_active_layer(red).unwrap();
        app.select_single(None);
        let before = app.doc.clone();
        app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
        assert_eq!(app.selected_ids(), vec![two]);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.activate_palette_entry(Some(crate::palette::PaletteKey::Blue), None);
        let blue = app.doc.active_layer_id();
        assert_eq!(
            app.doc
                .objects
                .iter()
                .find(|object| object.id == two)
                .unwrap()
                .layer_id,
            blue
        );
        assert_eq!(
            app.doc
                .objects
                .iter()
                .find(|object| object.id == one)
                .unwrap(),
            before
                .objects
                .iter()
                .find(|object| object.id == one)
                .unwrap()
        );
        assert_eq!(
            app.doc
                .objects
                .iter()
                .find(|object| object.id == other)
                .unwrap(),
            before
                .objects
                .iter()
                .find(|object| object.id == other)
                .unwrap()
        );
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn reviewed_layer_preferences_reject_external_edits_and_corrupt_files() {
        let path = std::env::temp_dir().join(format!(
            "sparkline-reviewed-defaults-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let initial = Preferences::default();
        save_preferences_atomic(&path, &initial).unwrap();
        let mut proposed = initial.clone();
        proposed.layer_defaults.starter_mode = crate::document::LayerMode::Image;
        let mut external = initial.clone();
        external.display.decimal_places = 4;
        save_preferences_atomic(&path, &external).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(save_reviewed_preferences(&path, &initial, &initial, &proposed).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::write(&path, b"corrupt preferences").unwrap();
        assert!(save_reviewed_preferences(&path, &initial, &initial, &proposed).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt preferences");
        std::fs::remove_file(&path).unwrap();
        save_reviewed_preferences(&path, &initial, &initial, &proposed).unwrap();
        assert_eq!(
            crate::preferences::load_preferences(&path).preferences,
            proposed
        );
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn custom_layer_creation_reserves_stage_ids_and_is_one_atomic_undo() {
        for mode in [
            crate::document::LayerMode::Line,
            crate::document::LayerMode::Image,
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let before = app.doc.clone();
            app.add_custom_layer(mode, [15, 60, 90]);
            assert_eq!(app.doc.layers.len(), before.layers.len() + 1);
            assert_eq!(app.history.undo.len(), 1);
            let layer = app
                .doc
                .layers
                .iter()
                .find(|l| l.id == app.doc.active_layer_id())
                .unwrap();
            assert_eq!(layer.mode, mode);
            assert!(layer
                .program
                .stages()
                .iter()
                .all(|s| s.id < app.doc.next_stage_id));
            app.doc.validate().unwrap();
            app.history.undo(&mut app.doc);
            assert_eq!(app.doc, before);
        }
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.next_stage_id = u64::MAX;
        let before = app.doc.clone();
        app.add_custom_layer(crate::document::LayerMode::Image, [15, 60, 90]);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn stale_layer_editor_notice_is_localized_and_does_not_apply_the_draft() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "The document changed. Reopen layer settings.",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Il documento è cambiato. Riapri le impostazioni livello.",
            ),
        ] {
            let context = egui::Context::default();
            let mut app = Studio::initialize(&context, false, None);
            app.preferences.display.language = language;
            let layer = app.doc.active_layer_id();
            app.open_layer_editor(layer);
            assert!(app.layer_editor.is_some());
            app.revision = app.revision.wrapping_add(1);
            let before = app.doc.clone();

            app.layer_editor_modal(&context);

            assert_eq!(app.notice, expected);
            assert_eq!(app.doc, before);
            assert!(app.layer_editor.is_none());
            assert!(app.history.undo.is_empty());
        }
    }
}

#[cfg(test)]
mod renamed_palette_tests {
    use super::*;
    #[test]
    fn renamed_existing_layers_stay_accessible_without_color_or_recipe_inference() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let custom = app.doc.active_layer_id();
        app.doc.layers[0].name = "Renamed engraving".into();
        app.doc.layers[0].palette_key = None;
        app.doc.layers[0].color = crate::palette::PaletteKey::Blue.display_rgb();
        let canonical = app
            .doc
            .resolve_palette_layer(crate::palette::PaletteKey::Blue)
            .unwrap();
        let original = app.doc.clone();
        let entries = app.existing_palette_layers().collect::<Vec<_>>();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, custom);
        assert_eq!(entries[0].name, "Renamed engraving");
        app.select_single(None);
        app.activate_palette_entry(None, Some(custom));
        assert_eq!(app.doc.active_layer_id(), custom);
        assert_eq!(app.doc.layers, original.layers);
        assert_eq!(app.doc.next_layer_id, original.next_layer_id);
        app.activate_palette_entry(Some(crate::palette::PaletteKey::Blue), Some(canonical));
        assert_eq!(app.doc.active_layer_id(), canonical);
        assert_eq!(app.doc.layers, original.layers);
        assert_ne!(custom, canonical);
    }
}
