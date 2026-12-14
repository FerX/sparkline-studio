//! Guided navigation, input presentation and complete-review admission.
use super::*;
use crate::app::{form_controls, localization};

pub(super) fn source_controls(ui: &mut egui::Ui, editor: &mut VariableTextEditor) -> bool {
    let context = ui.ctx().clone();
    let tr = |key| localization::text(&context, key);
    let mut mode = editor.input.mode;
    ui.horizontal(|ui| {
        for (value, key) in [
            (input::Mode::List, "variable.flow.list"),
            (input::Mode::Sequence, "variable.flow.sequence"),
            (input::Mode::Table, "variable.flow.table"),
        ] {
            ui.selectable_value(&mut mode, value, localization::text(ui.ctx(), key));
        }
    });
    if mode != editor.input.mode {
        editor.invalidate_input();
        editor.input.due = None;
        editor.input.pending = false;
        editor.input.mode = mode;
        editor.mark_changed();
    }
    if mode != input::Mode::List {
        return false;
    }
    ui.label(tr("variable.flow.list_hint"));
    let mut changed = false;
    if let Some(data) = &editor.dataset {
        let choice = editor.input.field.clone();
        let label = choice
            .as_ref()
            .and_then(|id| data.fields.iter().find(|f| &f.id == id))
            .or_else(|| data.fields.first())
            .map(|f| f.label.clone())
            .unwrap_or_default();
        egui::ComboBox::from_id_salt("variable-list-field")
            .selected_text(label)
            .show_ui(ui, |ui| {
                for field in &data.fields {
                    changed |= ui
                        .selectable_value(
                            &mut editor.input.field,
                            Some(field.id.clone()),
                            &field.label,
                        )
                        .changed();
                }
            });
    }
    changed |= form_controls::bounded_multiline(
        ui,
        "variable-list-scroll",
        180.,
        egui::TextEdit::multiline(&mut editor.input.list)
            .desired_width(f32::INFINITY)
            .desired_rows(7),
    )
    .changed();
    if changed {
        editor.mark_changed();
        editor.input.pending = true;
        editor.input.due = Some(std::time::Instant::now() + std::time::Duration::from_millis(350));
    }
    ui.small(tr("variable.flow.column_policy"));
    let apply = ui.button(tr("variable.flow.use_list")).clicked();
    if ui
        .add_enabled(
            editor.data_history.available(),
            egui::Button::new(tr("variable.undo_draft")),
        )
        .clicked()
    {
        editor.invalidate_input();
        editor.input.due = None;
        editor.input.pending = false;
        if let Some(data) = &mut editor.dataset {
            editor.data_history.undo(data);
            editor.multiline_cells = dataset_has_multiline(data);
        }
        editor.input.mode = input::Mode::Table;
        editor.mark_changed();
    }
    apply
}

pub(super) fn review_controls(ui: &mut egui::Ui, editor: &mut VariableTextEditor) -> (bool, bool) {
    ui.heading(localization::text(ui.ctx(), "variable.flow.review"));
    ui.label(localization::text(ui.ctx(), "variable.flow.review_hint"));
    if let Some(batch) = &editor.result {
        ui.strong(localization::text_with(
            ui.ctx(),
            "variable.flow.complete_summary",
            &[
                ("records", batch.included_records.to_string()),
                ("copies", batch.items.len().to_string()),
                ("pages", batch.pages.len().to_string()),
            ],
        ));
        if editor.layout.mode == DestinationMode::Matrix {
            let width = editor.layout.columns as f64 * batch.cell_size_mm[0]
                + editor.layout.columns.saturating_sub(1) as f64 * editor.layout.gap_mm[0]
                + 2. * editor.layout.margin_mm;
            let height = editor.layout.rows as f64 * batch.cell_size_mm[1]
                + editor.layout.rows.saturating_sub(1) as f64 * editor.layout.gap_mm[1]
                + 2. * editor.layout.margin_mm;
            ui.label(localization::text_with(
                ui.ctx(),
                "variable.flow.footprint",
                &[
                    ("width", format!("{width:.2}")),
                    ("height", format!("{height:.2}")),
                ],
            ));
            let slots = editor.layout.columns * editor.layout.rows;
            let last = batch.pages.last().map_or(0, Vec::len);
            ui.label(localization::text_with(
                ui.ctx(),
                "variable.flow.occupancy",
                &[("slots", slots.to_string()), ("last", last.to_string())],
            ));
        }
        ui.label(localization::text(
            ui.ctx(),
            "variable.flow.original_preserved",
        ));
    } else {
        ui.label(localization::text(
            ui.ctx(),
            if editor.job.is_some() {
                "variable.flow.checking"
            } else {
                "variable.flow.not_checked"
            },
        ));
    }
    if editor.saved_output != SavedOutput::None {
        ui.separator();
        ui.radio_value(
            &mut editor.publication_mode,
            PublicationMode::Append,
            localization::text(ui.ctx(), "variable.append"),
        );
        ui.add_enabled_ui(editor.saved_output == SavedOutput::Tracked, |ui| {
            ui.radio_value(
                &mut editor.publication_mode,
                PublicationMode::ReviewReplace,
                localization::text(ui.ctx(), "variable.replace"),
            );
        });
        ui.checkbox(
            &mut editor.relayout,
            localization::text(ui.ctx(), "variable.update.relayout"),
        );
    }
    ui.separator();
    let idle = !editor.expired
        && editor.job.is_none()
        && editor.save_job.is_none()
        && editor.source_refresh_job.is_none()
        && !editor.input.pending
        && editor.input.job.is_none();
    let check = ui
        .add_enabled(
            idle,
            egui::Button::new(localization::text(ui.ctx(), "variable.flow.check_all")),
        )
        .clicked();
    ui.add_space(8.);
    let save = ui
        .add_enabled(
            idle && editor.parsed_literal.is_some(),
            egui::Button::new(localization::text(ui.ctx(), "variable.flow.save_only")),
        )
        .on_hover_text(localization::text(ui.ctx(), "variable.flow.save_only_hint"))
        .clicked();
    ui.small(localization::text(ui.ctx(), "variable.flow.save_only_hint"));
    (check, save)
}

impl VariableTextEditor {
    pub(super) fn start_review(&mut self) {
        if self.expired {
            return;
        }
        if self.result.is_some() && !self.input.pending && self.input.job.is_none() {
            self.reviewed_generation = Some(self.generation);
            self.review_pending = false;
            return;
        }
        self.review_pending = true;
        self.sample.stop();
        self.poll_review_request();
    }
    pub(super) fn poll_review_request(&mut self) {
        if self.review_pending
            && self.job.is_none()
            && self.save_job.is_none()
            && self.source_refresh_job.is_none()
            && !self.input.pending
            && self.input.job.is_none()
        {
            self.review_pending = false;
            self.reviewed_generation = Some(self.generation);
            self.start_job();
        }
    }
    pub(super) fn can_publish_guided(&self) -> bool {
        !self.expired
            && self.settings_page == 3
            && self.reviewed_generation == Some(self.generation)
            && self.result.as_ref().is_some_and(|batch| {
                self.publication_mode == PublicationMode::ReviewReplace
                    || std::sync::Arc::strong_count(batch) == 1
            })
            && self.job.is_none()
            && self.save_job.is_none()
            && self.source_refresh_job.is_none()
            && !self.input.pending
            && self.input.job.is_none()
    }
}
