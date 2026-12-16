//! A position and palette draft. Only the confirmed proposal owns new artwork.
use super::editor_footer::EditorFooter;
use super::form_controls;
use super::localization::text;
use super::move_editor::MovePreview;
use super::numeric_stepper::DragValue;
use super::selection_transform::SelectionIdentity;
use super::*;
use crate::document::ArtworkLocation;
use crate::palette::{DuplicateLayer, PaletteKey};
use crate::preferences::{DuplicateChoice, DuplicatePosition as Position, DuplicatePreferences};
use std::collections::HashSet;

pub(super) struct DuplicateEditor {
    source: SelectionIdentity,
    selected: Arc<HashSet<u64>>,
    reference: usize,
    layer_selector: Option<egui::Id>,
    displayed: [f64; 2],
    choice: DuplicateChoice,
    scope: [u8; 32],
    recent: Vec<DuplicateChoice>,
    error: Option<String>,
}

impl Studio {
    // Relative coordinates use the same axes as the position fields, without
    // introducing the workspace translation or rounding a small displacement.
    fn duplicate_vector(&self, delta: [f64; 2]) -> [f64; 2] {
        if let ArtworkLocation::Page(_) = self.editing_location() {
            if let Some(profile) = self.active_machine_profile() {
                let [x, y] = profile.origin.map_vector(delta);
                return [x, -y];
            }
        }
        delta
    }

    pub(super) fn quick_duplicate_offset(&self) -> [f64; 2] {
        let options = &self.preferences.duplication;
        if options.in_place {
            [0.; 2]
        } else {
            self.duplicate_vector(options.offset_mm)
        }
    }

    // A numeric custom badge is meaningful only in its original Job. Do not
    // persist a file path, nor carry unsaved projects into another session.
    fn duplicate_scope(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        static SESSION: std::sync::LazyLock<std::time::SystemTime> =
            std::sync::LazyLock::new(std::time::SystemTime::now);
        let mut hash = Sha256::new();
        hash.update(self.doc.active_job.to_le_bytes());
        if let Some(path) = self.path.as_ref() {
            hash.update(b"file");
            hash.update(path.as_os_str().as_encoded_bytes());
        } else {
            hash.update(format!("session-{:?}-{}", *SESSION, self.project_epoch));
        }
        hash.finalize().into()
    }

    pub(super) fn open_advanced_duplicate(&mut self, ctx: &egui::Context) -> bool {
        self.finish_edit();
        self.cancel_drag();
        let Some(selection) = self.numeric_selection() else {
            self.notice = text(ctx, "move.select");
            return false;
        };
        let reference = self.selection_reference;
        let point = super::numeric_transforms::reference_point(selection.bounds, reference);
        let displayed = self.page_device_point(selection.location, point, false);
        let offset = self.position_display_offset(selection.location);
        self.begin_editor(EditorKind::Copy);
        self.set_tool(Tool::Select);
        self.snap_feedback = None;
        let scope = self.duplicate_scope();
        let recent: Vec<_> = self
            .preferences
            .duplication
            .recent
            .iter()
            .copied()
            .filter(|choice| match choice.layer {
                Some(DuplicateLayer::Custom { id, scope: saved }) => {
                    saved == scope && self.existing_palette_layers().any(|layer| layer.id == id)
                }
                _ => true,
            })
            .collect();
        self.advanced_duplicate = Some(DuplicateEditor {
            source: SelectionIdentity::capture(self),
            selected: Arc::new(selection.ids.iter().copied().collect()),
            reference,
            layer_selector: None,
            displayed: [displayed[0] + offset[0], displayed[1] + offset[1]],
            choice: recent.first().copied().unwrap_or_default(),
            scope,
            recent,
            error: None,
        });
        true
    }

    fn duplicate_delta(&self, editor: &DuplicateEditor) -> [f64; 2] {
        let [x, y] = editor.choice.point_mm;
        match editor.choice.position {
            Position::Same => [0.; 2],
            Position::Relative => self.duplicate_vector([x, y]),
            Position::Absolute => {
                self.duplicate_vector([x - editor.displayed[0], y - editor.displayed[1]])
            }
        }
    }

    pub(super) fn advanced_duplicate_preview(&self) -> Option<MovePreview> {
        let editor = self.advanced_duplicate.as_ref()?;
        editor.source.current(self).then(|| MovePreview {
            selected: editor.selected.clone(),
            delta: self.duplicate_delta(editor),
            copy: true,
        })
    }

    fn apply_advanced_duplicate(&mut self, ctx: &egui::Context, mut editor: DuplicateEditor) {
        if !editor.source.current(self)
            || editor.scope != self.duplicate_scope()
            || !self.document_operations_idle()
            || self.menu_modal_open()
        {
            self.notice = text(ctx, "move.stale");
            return;
        }
        let proposal = crate::commands::propose_duplicate(
            &self.doc,
            &editor.source.ids,
            self.duplicate_delta(&editor),
            editor.choice.layer,
            &self.preferences.layer_defaults,
        );
        let revision = self.revision;
        match proposal {
            Ok(proposal) => self.adopt_artwork_proposal(proposal),
            Err(error) => {
                editor.error = Some(error);
                self.advanced_duplicate = Some(editor);
                return;
            }
        }
        if revision == self.revision
            || self.preferences.duplication.recent.first() == Some(&editor.choice)
        {
            return;
        }
        let mut draft = self.preferences.clone();
        draft.duplication.remember(editor.choice);
        let cancel = AtomicBool::new(false);
        let saved = crate::preferences::staged::StagedSave::prepare(
            &self.preferences_path,
            Some(&self.preferences),
            &draft,
            &cancel,
        )
        .and_then(|save| save.publish(&cancel));
        match saved {
            Ok(()) => self.preferences = draft,
            Err(error) => {
                self.quick_view_error = Some(error);
                self.notice = text(ctx, "duplicate.unsaved");
            }
        }
    }

    pub(super) fn advanced_duplicate_modal(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.advanced_duplicate.take() else {
            return;
        };
        if !editor.source.current(self) {
            self.notice = text(ctx, "move.stale");
            return;
        }
        let title = text(ctx, "duplicate.title");
        // Choosing another layer returns focus to the combo. Take the default
        // action before egui can treat the same Enter as a second combo click.
        // An open popup, a numeric field or a tab-focused button owns its key.
        let enter = ctx.memory(|m| {
            !m.any_popup_open() && (m.focused().is_none() || m.focused() == editor.layer_selector)
        }) && ctx
            .input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
        form_controls::close_popup_on_escape(ctx);
        let response =
            form_controls::named_dialog(ctx, egui::Id::new("advanced-duplicate"), &title, |ui| {
                let viewport = ctx.screen_rect().size();
                ui.set_width((viewport.x - 64.).clamp(280., 440.));
                ui.heading(&title);
                egui::ScrollArea::vertical()
                    .id_salt("duplicate-options")
                    .max_height((viewport.y - 164.).max(120.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        form_controls::compact_fields(ui);
                        let before = editor.choice;
                        self.duplicate_options(ui, ctx, &mut editor);
                        if before != editor.choice {
                            editor.error = None;
                            ctx.request_repaint();
                        }
                        if let Some(error) = &editor.error {
                            form_controls::error_details(ui, "duplicate.failed", error);
                        }
                    });
                EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_label(
                        ui,
                        self.document_operations_idle(),
                        "duplicate_action",
                    )
                })
            });
        if response.inner.cancel || response.should_close() {
            return;
        }
        if response.inner.apply || enter {
            self.apply_advanced_duplicate(ctx, editor);
        } else {
            self.advanced_duplicate = Some(editor);
        }
    }

    fn duplicate_options(
        &self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        editor: &mut DuplicateEditor,
    ) {
        let choice = &mut editor.choice;
        let decimals = self.preferences.display.decimal_places;
        use super::choice_tiles::{self, ChoiceDrawing};
        form_controls::section_title(ui, text(ctx, "duplicate.position"));
        let modes = [
            (Position::Same, ChoiceDrawing::DuplicateInPlace),
            (Position::Relative, ChoiceDrawing::DuplicateRelative),
            (Position::Absolute, ChoiceDrawing::DuplicateAbsolute),
        ]
        .map(|(mode, drawing)| (mode, text(ctx, position_key(mode)), drawing));
        if choice_tiles::show(ui, &mut choice.position, &modes) {
            choice.point_mm = match choice.position {
                Position::Same => [0.; 2],
                Position::Relative => self.preferences.duplication.offset_mm,
                Position::Absolute => editor.displayed,
            };
        }
        if choice.position != Position::Same {
            let labels = if choice.position == Position::Absolute {
                let reference = text(ctx, &format!("frame.anchor.{}", editor.reference));
                form_controls::note(
                    ui,
                    format!("{} · {reference}", text(ctx, "duplicate.reference")),
                );
                ["X".into(), "Y".into()]
            } else {
                [text(ctx, "duplicate.dx"), text(ctx, "duplicate.dy")]
            };
            let [x, y] = &mut choice.point_mm;
            form_controls::numeric_pair(
                ui,
                [
                    (&labels[0], position_field(x, decimals)),
                    (&labels[1], position_field(y, decimals)),
                ],
            );
        }
        ui.separator();
        editor.layer_selector =
            Some(self.duplicate_palette(ui, ctx, editor.scope, &mut choice.layer));
        if !editor.recent.is_empty() {
            ui.separator();
            form_controls::section_title(ui, text(ctx, "duplicate.recent"));
            ui.columns(DuplicatePreferences::HISTORY_LIMIT, |columns| {
                for (column, recent) in columns.iter_mut().zip(&editor.recent) {
                    let mut label = text(ctx, position_key(recent.position));
                    if recent.position != Position::Same {
                        let [x, y] = recent.point_mm;
                        let precision = decimals as usize;
                        label.push_str(&format!("\n{x:.precision$}, {y:.precision$} mm"));
                    }
                    let layer = recent.layer.map_or_else(
                        || text(ctx, "duplicate.original_layers"),
                        |target| format!("{} {}", text(ctx, "layer"), self.duplicate_code(target)),
                    );
                    label.push_str(&format!("\n{layer}"));
                    let active = recent == choice;
                    let height = 3. * column.text_style_height(&egui::TextStyle::Body)
                        + 2. * column.spacing().item_spacing.y;
                    let button =
                        egui::Button::new(form_controls::selected_text(column, &label, active))
                            .selected(active)
                            .wrap();
                    let response = column.add_sized([column.available_width(), height], button);
                    #[cfg(test)]
                    record_control(&response, &label);
                    if response.on_hover_text(&label).clicked() {
                        *choice = *recent;
                    }
                }
            });
        }
    }

    fn duplicate_code(&self, target: DuplicateLayer) -> String {
        match target {
            DuplicateLayer::Palette(key) => palette_code(key),
            DuplicateLayer::Custom { id, .. } => self
                .doc
                .layer(id)
                .map(|layer| layer.palette_label())
                .unwrap_or_default(),
        }
    }

    fn duplicate_palette(
        &self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        scope: [u8; 32],
        destination: &mut Option<DuplicateLayer>,
    ) -> egui::Id {
        let target_for = |layer: &crate::document::Layer| {
            layer.palette_key.map_or(
                DuplicateLayer::Custom {
                    id: layer.id,
                    scope,
                },
                DuplicateLayer::Palette,
            )
        };
        let existing = |key| {
            self.doc
                .active_job_layers()
                .find(|layer| layer.palette_key == Some(key))
        };
        ui.horizontal(|ui| {
            form_controls::section_title(ui, text(ctx, "duplicate.layer"));
            if let Some(target) = *destination {
                let layer = match target {
                    DuplicateLayer::Palette(key) => existing(key),
                    DuplicateLayer::Custom { id, .. } => self.doc.layer(id),
                };
                let name = match layer {
                    None => text(ctx, "duplicate.new"),
                    Some(layer) if !layer.is_processing_output() => {
                        format!("{} · {}", text(ctx, "duplicate.disabled"), layer.name)
                    }
                    Some(layer) => layer.name.clone(),
                };
                let description = format!("{} · {name}", self.duplicate_code(target));
                ui.add(egui::Label::new(&description).truncate())
                    .on_hover_text(description);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(4.);
            ui.selectable_value(destination, None, text(ctx, "duplicate.keep"));
            let mut badge = |ui: &mut egui::Ui,
                             target: DuplicateLayer,
                             layer: Option<&crate::document::Layer>| {
                let code = self.duplicate_code(target);
                let color = match (target, layer) {
                    (DuplicateLayer::Palette(key), _) => key.display_rgb(),
                    (DuplicateLayer::Custom { .. }, Some(layer)) => layer.color,
                    _ => return false,
                };
                let description = layer
                    .map(|layer| super::layers::identity_description(ctx, layer))
                    .unwrap_or_else(|| format!("{code} · {}", text(ctx, "duplicate.new")));
                let response = super::layers::palette_badge(
                    ui,
                    &code,
                    color,
                    Vec2::new(44., form_controls::FIELD_HEIGHT),
                    *destination == Some(target),
                );
                #[cfg(test)]
                record_control(&response, &code);
                if response.on_hover_text(description).clicked() {
                    *destination = Some(target);
                    return true;
                }
                false
            };
            for layer in self
                .doc
                .active_job_layers()
                .filter(|layer| layer.is_processing_output())
            {
                badge(ui, target_for(layer), Some(layer));
            }
            let other = text(ctx, "duplicate.other");
            let combo = egui::ComboBox::from_id_salt("duplicate-other-layers")
                .selected_text(&other)
                .show_ui(ui, |ui| {
                    ui.set_width(284.);
                    ui.spacing_mut().item_spacing = Vec2::splat(4.);
                    let mut chosen = false;
                    let mut disabled = self
                        .doc
                        .active_job_layers()
                        .filter(|layer| {
                            !layer.is_processing_output()
                                && !layer.palette_key.is_some_and(PaletteKey::is_tool)
                        })
                        .peekable();
                    if disabled.peek().is_some() {
                        form_controls::section_title(ui, text(ctx, "duplicate.disabled_layers"));
                        ui.horizontal_wrapped(|ui| {
                            for layer in disabled {
                                chosen |= badge(ui, target_for(layer), Some(layer));
                            }
                        });
                    }
                    for (title, keys) in [
                        ("duplicate.new_layers", &PaletteKey::PROCESSING[..]),
                        (
                            "duplicate.references",
                            &[PaletteKey::Tool1, PaletteKey::Tool2][..],
                        ),
                    ] {
                        let mut candidates = keys
                            .iter()
                            .copied()
                            .filter(|key| key.is_tool() || existing(*key).is_none())
                            .peekable();
                        if candidates.peek().is_none() {
                            continue;
                        }
                        form_controls::section_title(ui, text(ctx, title));
                        ui.horizontal_wrapped(|ui| {
                            for key in candidates {
                                chosen |= badge(ui, DuplicateLayer::Palette(key), existing(key));
                            }
                        });
                    }
                    chosen
                });
            let response = form_controls::finish_named_combo_choice(combo, &other, &other);
            #[cfg(test)]
            record_control(&response, &other);
            response.id
        })
        .inner
    }
}

#[cfg(test)]
fn record_control(response: &egui::Response, label: &str) {
    response.ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new(("duplicate-control", label)), response.rect)
    });
}

fn position_key(position: Position) -> &'static str {
    match position {
        Position::Same => "duplicate.same",
        Position::Relative => "duplicate.relative",
        Position::Absolute => "duplicate.absolute",
    }
}

fn palette_code(key: PaletteKey) -> String {
    key.processing_index().map_or_else(
        || key.stable_name().to_owned(),
        |index| format!("{index:02}"),
    )
}

pub(super) fn position_field(value: &mut f64, decimals: u8) -> DragValue<'_> {
    DragValue::new(value)
        .speed(0.25)
        .range(-DuplicatePreferences::LIMIT_MM..=DuplicatePreferences::LIMIT_MM)
        .clamp_existing_to_range(false)
        .fixed_decimals(decimals as usize)
        .suffix(" mm")
}

#[cfg(test)]
mod tests;
