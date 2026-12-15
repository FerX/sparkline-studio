//! Layer removal is a draft until the operator explicitly confirms its scope.
use super::choice_tiles::{self, ChoiceDrawing};
use super::editor_footer::EditorFooter;
use super::localization::{counted, text, text_with};
use super::*;
use crate::commands::layer_removal::{Action, Review};
use crate::document::{Layer, LayerId};

pub(super) struct Editor {
    epoch: u64,
    revision: u64,
    review: Review,
    delete: bool,
    destination: Option<LayerId>,
    error: Option<String>,
}

impl Studio {
    pub(super) fn request_layer_removal(&mut self, ctx: &egui::Context) {
        if self.menu_modal_open()
            || !self.document_operations_idle()
            || self.doc.active_job_layers().count() < 2
        {
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        let review = Review::capture(&self.doc);
        if review.count() == 0 {
            if let Err(error) = self.commit_layer_removal(&review, Action::Empty) {
                self.fail_notice("command.notice.failed", error);
            }
            return;
        }
        self.layer_removal = Some(Editor {
            epoch: self.project_epoch,
            revision: self.revision,
            review,
            delete: false,
            destination: None,
            error: None,
        });
        ctx.request_repaint();
    }

    fn commit_layer_removal(&mut self, review: &Review, action: Action) -> Result<(), String> {
        let draft = review.propose(&self.doc, action)?;
        let before = std::mem::replace(&mut self.doc, draft);
        if self.commit_change(before) {
            self.prune_hidden_selection();
            self.textures.clear();
            self.notice = self.notice_text("project.artwork_updated");
        }
        Ok(())
    }

    pub(super) fn layer_removal_modal(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.layer_removal.take() else {
            return;
        };
        if !editor.current(self) {
            self.notice = text(ctx, "move.stale");
            return;
        }
        let source = self.doc.layer(editor.review.source).unwrap();
        let title = format!(
            "{} {}",
            text(ctx, "remove_layer.title"),
            source.palette_label()
        );
        form_controls::close_popup_on_escape(ctx);
        let response =
            form_controls::named_dialog(ctx, egui::Id::new("remove-layer"), &title, |ui| {
                let viewport = ctx.screen_rect().size();
                ui.set_width((viewport.x - 64.).clamp(280., 460.));
                ui.horizontal(|ui| {
                    let [r, g, b] = source.color;
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, 4., Color32::from_rgb(r, g, b));
                    ui.heading(&title);
                    ui.add(egui::Label::new(&source.name).truncate())
                        .on_hover_text(&source.name);
                });
                egui::ScrollArea::vertical()
                    .id_salt("remove-layer-options")
                    .max_height((viewport.y - 164.).max(120.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        form_controls::compact_fields(ui);
                        ui.set_min_height(222.);
                        let before = (editor.delete, editor.destination);
                        editor.options(ui, ctx, &self.doc, source);
                        if before != (editor.delete, editor.destination) {
                            editor.error = None;
                            ctx.request_repaint();
                        }
                        if let Some(error) = &editor.error {
                            form_controls::error_details(ui, "command.notice.failed", error);
                        }
                    });
                let enabled = editor.action().is_some() && self.document_operations_idle();
                EditorFooter::below(ui, |footer, ui| {
                    if editor.delete {
                        let label = counted(ctx, "remove_layer.confirm", editor.review.count());
                        footer.destructive(ui, &label, enabled)
                    } else {
                        let label = match editor.destination.and_then(|id| self.doc.layer(id)) {
                            Some(target) => text_with(
                                ctx,
                                "remove_layer.transfer",
                                &[
                                    ("target", target.palette_label()),
                                    ("source", source.palette_label()),
                                ],
                            ),
                            None => text(ctx, "remove_layer.transfer_pending"),
                        };
                        footer.actions_with_text(ui, enabled, &text(ctx, "settings_cancel"), &label)
                    }
                })
            });
        if response.inner.cancel || response.should_close() {
            return;
        }
        if response.inner.apply {
            let Some(action) = editor.action() else {
                return;
            };
            if !editor.current(self) || !self.document_operations_idle() || self.menu_modal_open() {
                self.notice = text(ctx, "move.stale");
                return;
            }
            match self.commit_layer_removal(&editor.review, action) {
                Ok(()) => return,
                Err(error) => editor.error = Some(error),
            }
        }
        self.layer_removal = Some(editor);
    }
}

impl Editor {
    fn current(&self, studio: &Studio) -> bool {
        self.epoch == studio.project_epoch
            && self.revision == studio.revision
            && self.review.source == studio.doc.active_layer_id()
    }

    fn action(&self) -> Option<Action> {
        if self.delete {
            (!self.review.linked_outside).then_some(Action::Delete)
        } else {
            self.destination
                .filter(|id| self.review.targets.contains(id))
                .map(Action::Move)
        }
    }

    fn options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, doc: &Document, source: &Layer) {
        let review = &self.review;
        let mut summary = vec![counted(ctx, "status.objects", review.count())];
        if review.pages > 0 {
            summary.push(counted(ctx, "remove_layer.pages", review.pages));
        }
        if review.unplaced > 0 {
            summary.push(text_with(
                ctx,
                "remove_layer.unplaced",
                &[("count", review.unplaced.to_string())],
            ));
        }
        if review.hidden > 0 {
            summary.push(counted(ctx, "remove_layer.hidden", review.hidden));
        }
        ui.label(summary.join("  ·  "));
        ui.add_space(4.);
        choice_tiles::show(
            ui,
            &mut self.delete,
            &[
                (
                    true,
                    text(ctx, "remove_layer.delete"),
                    ChoiceDrawing::DeleteLayerObjects,
                ),
                (
                    false,
                    text(ctx, "remove_layer.move"),
                    ChoiceDrawing::MoveLayerObjects,
                ),
            ],
        );
        ui.add_space(4.);
        if self.delete {
            if review.linked_outside {
                ui.colored_label(ui.visuals().warn_fg_color, text(ctx, "remove_layer.linked"));
            } else {
                form_controls::note(ui, text(ctx, "remove_layer.scope"));
            }
            return;
        }
        if review.targets.is_empty() {
            let key = if review.guides {
                "remove_layer.guides"
            } else {
                "remove_layer.none"
            };
            ui.colored_label(ui.visuals().warn_fg_color, text(ctx, key));
            return;
        }
        form_controls::section_title(ui, text(ctx, "duplicate.layer"));
        let targets = review.targets.iter().filter_map(|&id| doc.layer(id));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(4.);
            for target in targets.clone().filter(|l| l.is_processing_output()) {
                badge(ui, target, &mut self.destination);
            }
            let mut other = targets.filter(|l| !l.is_processing_output()).peekable();
            if other.peek().is_some() {
                let label = text(ctx, "duplicate.other");
                let combo = egui::ComboBox::from_id_salt("remove-layer-other")
                    .selected_text(&label)
                    .show_ui(ui, |ui| {
                        ui.set_width(284.);
                        let mut chosen = false;
                        ui.horizontal_wrapped(|ui| {
                            for target in other {
                                chosen |= badge(ui, target, &mut self.destination);
                            }
                        });
                        chosen
                    });
                form_controls::finish_named_combo_choice(combo, &label, &label);
            }
        });
        let Some(target) = self.destination.and_then(|id| doc.layer(id)) else {
            form_controls::note(ui, text(ctx, "remove_layer.choose"));
            return;
        };
        let mode = if !target.is_processing_output() {
            text(ctx, "duplicate.disabled")
        } else if target.program.stages().len() > 1 {
            text_with(
                ctx,
                "layer_stage_count",
                &[("count", target.program.stages().len().to_string())],
            )
        } else {
            super::ui::processing_mode_label(ctx, target.mode)
        };
        let detail = format!("{} · {} · {mode}", target.palette_label(), target.name);
        ui.add(egui::Label::new(&detail).truncate())
            .on_hover_text(&detail);
        if source.is_processing_output() != target.is_processing_output() {
            let key = if target.is_processing_output() {
                "remove_layer.on"
            } else {
                "remove_layer.off"
            };
            ui.colored_label(ui.visuals().warn_fg_color, text(ctx, key));
        } else {
            form_controls::note(ui, text(ctx, "remove_layer.settings"));
        }
    }
}

fn badge(ui: &mut egui::Ui, layer: &Layer, destination: &mut Option<LayerId>) -> bool {
    let response = layers::palette_badge(
        ui,
        &layer.palette_label(),
        layer.color,
        Vec2::new(44., 28.),
        *destination == Some(layer.id),
    );
    if response
        .on_hover_text(layers::identity_description(ui.ctx(), layer))
        .clicked()
    {
        *destination = Some(layer.id);
        return true;
    }
    false
}

#[cfg(test)]
mod tests;
