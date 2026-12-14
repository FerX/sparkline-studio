//! Nonmutating prerequisite guidance and explicit saved-series access.
use super::*;
use crate::app::{form_controls, localization};

#[derive(Default)]
pub(in crate::app) struct EntryHelp {
    saved_choice: Option<String>,
}

impl Studio {
    pub(super) fn variable_text_entry_help(&mut self, ctx: &egui::Context) {
        let Some(help) = &mut self.variable_text_help else {
            return;
        };
        let mut close = false;
        let mut open = None;
        let tr = |key| localization::text(ctx, key);
        let modal = egui::Modal::new(egui::Id::new("variable-entry-help"))
            .frame(form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(280., 560.));
                ui.heading(tr("variable.entry.title"));
                ui.add_space(10.);
                ui.label(tr("variable.entry.required"));
                ui.add_space(8.);
                for key in [
                    "variable.entry.step1",
                    "variable.entry.step2",
                    "variable.entry.step3",
                    "variable.entry.step4",
                ] {
                    ui.label(tr(key));
                    ui.add_space(6.);
                }
                ui.separator();
                ui.label(tr("variable.entry.example"));
                ui.label(tr("variable.entry.existing"));
                let saved: Vec<_> = self
                    .doc
                    .variable_templates
                    .iter()
                    .filter(|record| template_belongs_to_active_job(&self.doc, record))
                    .collect();
                if !saved.is_empty() {
                    ui.collapsing(tr("variable.entry.saved"), |ui| {
                        egui::ComboBox::from_id_salt("variable-entry-saved")
                            .selected_text(
                                help.saved_choice
                                    .as_ref()
                                    .and_then(|id| saved.iter().position(|r| &r.id == id))
                                    .map(|i| series_label(ctx, saved[i], i))
                                    .unwrap_or_else(|| tr("variable.entry.choose")),
                            )
                            .show_ui(ui, |ui| {
                                for (i, record) in saved.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut help.saved_choice,
                                        Some(record.id.clone()),
                                        localization::text_with(
                                            ctx,
                                            "variable.flow.saved_name",
                                            &[
                                                ("name", series_label(ctx, record, i)),
                                                ("rows", record.dataset.rows.len().to_string()),
                                            ],
                                        ),
                                    );
                                }
                            });
                        if ui
                            .add_enabled(
                                help.saved_choice.is_some(),
                                egui::Button::new(tr("variable.open")),
                            )
                            .clicked()
                        {
                            open = help.saved_choice.clone();
                        }
                    });
                }
                ui.add_space(10.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button(tr("variable.entry.close")).clicked();
                });
            });
        if close || modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.variable_text_help = None;
        } else if let Some(id) = open {
            self.begin_editor(EditorKind::VariableText);
            self.load_variable_template(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_selected_text_guides_without_mutation_or_implicit_saved_reopen() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let before = studio.doc.clone();
        let selection = studio.selection.clone();
        studio.open_variable_text_editor();
        assert!(studio.variable_text_help.is_some());
        assert!(studio.variable_text_editor.is_none());
        assert_eq!(studio.doc, before);
        assert_eq!(studio.selection, selection);
        assert!(studio.history.undo.is_empty());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.variable_text_entry_help(ctx)
        });
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
    }
}
