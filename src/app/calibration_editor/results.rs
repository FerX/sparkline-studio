//! Saved observations are metadata drafts, independent of coupon regeneration.
use super::*;
use crate::document::GeneratorSource;
use calibration::{KerfMeasurement, ManualResult, ResultStatus, StoredCalibration};

pub(super) struct ResultsEditor {
    pub(super) expected: StoredCalibration,
    selected: usize,
    draft: ManualResult,
    measurements: [f64; 4],
    error: Option<String>,
    saved: bool,
    recipe_saved: bool,
}

pub(super) enum ResultsAction {
    None,
    Back,
    Save(ManualResult),
    NewRecipe(String),
}

impl ResultsEditor {
    pub(super) fn new(stored: StoredCalibration) -> Self {
        let mut editor = Self {
            expected: stored,
            selected: 0,
            draft: ManualResult::default(),
            measurements: [0.; 4],
            error: None,
            saved: false,
            recipe_saved: false,
        };
        editor.read_selected();
        editor
    }

    fn cell_id(&self, index: usize) -> String {
        let columns = self.expected.config.horizontal.values.len();
        format!("R{}C{}", index / columns + 1, index % columns + 1)
    }

    fn original(&self) -> ManualResult {
        let id = self.cell_id(self.selected);
        self.expected
            .results
            .iter()
            .find(|r| r.cell_id == id)
            .cloned()
            .unwrap_or_else(|| ManualResult {
                cell_id: id,
                ..Default::default()
            })
    }

    fn read_selected(&mut self) {
        self.draft = self.original();
        self.measurements = self.draft.kerf.as_ref().map_or([0.; 4], |m| {
            [m.plug_x_mm, m.opening_x_mm, m.plug_y_mm, m.opening_y_mm]
        });
        self.error = None;
        self.saved = false;
        self.recipe_saved = false;
    }

    fn result(&self) -> Result<ManualResult, String> {
        let mut result = self.draft.clone();
        result.kerf = if self.measurements.iter().all(|v| *v == 0.) {
            None
        } else {
            if self.expected.config.kind != CalibrationKind::Kerf {
                return Err("Dimensional measurements require a Kerf test".into());
            }
            Some(KerfMeasurement {
                nominal_mm: self.expected.config.sample_size_mm,
                plug_x_mm: self.measurements[0],
                opening_x_mm: self.measurements[1],
                plug_y_mm: self.measurements[2],
                opening_y_mm: self.measurements[3],
            })
        };
        result.validate().map_err(|e| e.to_string())?;
        Ok(result)
    }

    fn dirty(&self) -> bool {
        self.result()
            .map_or(true, |result| result != self.original())
    }

    pub(super) fn saved(&mut self, stored: StoredCalibration) {
        self.expected = stored;
        self.read_selected();
        self.saved = true;
    }

    pub(super) fn recipe_saved(&mut self) {
        self.recipe_saved = true;
    }

    pub(super) fn failed(&mut self, error: String) {
        self.error = Some(error);
    }

    fn feedback_key(&self) -> Option<&'static str> {
        if self.error.is_some() {
            Some("lab.results.error")
        } else if self.result().is_err() {
            Some("lab.results.invalid")
        } else if self.dirty() {
            Some("lab.results.unsaved")
        } else if self.recipe_saved {
            Some("lab.recipe.saved")
        } else if self.saved {
            Some("lab.results.saved")
        } else {
            None
        }
    }

    fn parameter_summary(&self, ctx: &egui::Context, col: usize, row: usize) -> (String, String) {
        let mut visible = Vec::new();
        let mut exact = Vec::new();
        for (axis, index) in std::iter::once((&self.expected.config.horizontal, col))
            .chain(self.expected.config.vertical.as_ref().map(|a| (a, row)))
        {
            let name = tr(ctx, axis_name(axis.parameter));
            let value = axis.values[index];
            let unit = axis_suffix(axis.parameter);
            let formatted = match axis.parameter {
                AxisParameter::Algorithm => self
                    .expected
                    .recipe_for_cell(&self.cell_id(self.selected))
                    .ok()
                    .and_then(|r| r.image_tone())
                    .map_or_else(
                        || value.to_string(),
                        |tone| {
                            tr(
                                ctx,
                                super::super::image_tone_controls::dither_key(tone.dither),
                            )
                        },
                    ),
                AxisParameter::Passes | AxisParameter::Position => format!("{value:.0}"),
                _ => super::super::ui::format_measurement(ctx, value),
            };
            visible.push(format!("{name}: {formatted}{unit}"));
            exact.push(format!("{name}: {value}{unit}"));
        }
        (visible.join(" · "), exact.join(" · "))
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) -> ResultsAction {
        let mut action = ResultsAction::None;
        let dirty = self.dirty();
        let response = egui::Modal::new(egui::Id::new("calibration-results"))
            .frame(egui::Frame::popup(&ctx.style()).inner_margin(egui::Margin::same(14)))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(480., 680.));
                let height = if self.expected.config.kind == CalibrationKind::Kerf {
                    540.
                } else {
                    340.
                };
                ui.set_height((ctx.screen_rect().height() - 64.).clamp(280., height));
                ui.heading(tr(ctx, "lab.results.title"));
                ui.add_space(8.);
                let feedback = self.feedback_key();
                let tone = match feedback {
                    Some("lab.recipe.saved" | "lab.results.saved") => {
                        super::super::form_controls::FeedbackTone::Success
                    }
                    Some("lab.results.error" | "lab.results.invalid") => {
                        super::super::form_controls::FeedbackTone::Error
                    }
                    _ => super::super::form_controls::FeedbackTone::Information,
                };
                super::super::form_controls::feedback(ui, feedback, tone);
                let footer = super::super::editor_footer::EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(&mut body, |ui| {
                        let columns = self.expected.config.horizontal.values.len();
                        let rows = self
                            .expected
                            .config
                            .vertical
                            .as_ref()
                            .map_or(1, |a| a.values.len());
                        let mut selected = self.selected;
                        ui.columns(2, |columns_ui| {
                            let ui = &mut columns_ui[0];
                            ui.label(tr(ctx, "lab.results.sample"));
                            let selection_response = ui
                                .add_enabled_ui(!dirty, |ui| {
                                    egui::ComboBox::from_id_salt("calibration-result-cell")
                                        .width(ui.available_width())
                                        .selected_text(self.cell_id(selected))
                                        .show_ui(ui, |ui| {
                                            let row_height = 28.;
                                            egui::ScrollArea::vertical().max_height(224.).show_rows(
                                            ui,
                                            row_height,
                                            columns * rows,
                                            |ui, range| {
                                                for index in range {
                                                    if super::super::form_controls::catalog_row(
                                                        ui,
                                                        selected == index,
                                                        &self.cell_id(index),
                                                        ui.available_width(),
                                                    )
                                                    .clicked()
                                                    {
                                                        selected = index;
                                                    }
                                                }
                                            },
                                        );
                                        });
                                })
                                .response;
                            if dirty {
                                selection_response
                                    .on_hover_text(tr(ctx, "lab.results.select_pending"));
                            }
                            if selected != self.selected {
                                self.selected = selected;
                                self.read_selected();
                            }
                            let ui = &mut columns_ui[1];
                            ui.label(tr(ctx, "lab.results.status"));
                            egui::ComboBox::from_id_salt("calibration-result-status")
                                .selected_text(tr(ctx, status_key(self.draft.status)))
                                .show_ui(ui, |ui| {
                                    for value in [
                                        ResultStatus::NotTried,
                                        ResultStatus::Accepted,
                                        ResultStatus::Rejected,
                                    ] {
                                        ui.selectable_value(
                                            &mut self.draft.status,
                                            value,
                                            tr(ctx, status_key(value)),
                                        );
                                    }
                                });
                        });
                        let row = self.selected / columns;
                        let col = self.selected % columns;
                        let (summary, exact) = self.parameter_summary(ctx, col, row);
                        ui.label(summary).on_hover_text(exact);
                        ui.label(tr(ctx, "lab.results.notes"));
                        crate::app::form_controls::bounded_multiline(
                            ui,
                            "calibration-result-notes-scroll",
                            80.,
                            egui::TextEdit::multiline(&mut self.draft.notes)
                                .desired_width(f32::INFINITY)
                                .char_limit(16_384)
                                .hint_text(tr(ctx, "lab.results.notes_hint")),
                        );
                        if self.expected.config.kind == CalibrationKind::Kerf {
                            ui.label(tr(ctx, "lab.results.optional_kerf"));
                            ui.columns(2, |columns_ui| {
                                for (index, (key, value)) in [
                                    "lab.results.plug_x",
                                    "lab.results.opening_x",
                                    "lab.results.plug_y",
                                    "lab.results.opening_y",
                                ]
                                .into_iter()
                                .zip(self.measurements.iter_mut())
                                .enumerate()
                                {
                                    super::super::form_controls::numeric_row(
                                        &mut columns_ui[index / 2],
                                        tr(ctx, key),
                                        crate::app::numeric_stepper::DragValue::new(value)
                                            .range(0. ..=10_000.)
                                            .clamp_existing_to_range(false)
                                            .speed(0.01)
                                            .fixed_decimals(super::super::ui::decimal_places(ctx))
                                            .suffix(" mm"),
                                    );
                                }
                            });
                            if let Ok(result) = self.result() {
                                if let Some(m) = result.kerf {
                                    for (axis, full, offset, inconsistent) in kerf_summary(&m) {
                                        let precision = super::super::ui::decimal_places(ctx);
                                        ui.label(text_with(
                                            ctx,
                                            "lab.results.kerf_summary",
                                            &[
                                                ("axis", axis.into()),
                                                ("kerf", format!("{full:.precision$}")),
                                                ("offset", format!("{offset:.precision$}")),
                                            ],
                                        ));
                                        if inconsistent {
                                            ui.label(text_with(
                                                ctx,
                                                "lab.results.consistency",
                                                &[("axis", axis.into())],
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(error) = &self.error {
                            super::super::form_controls::error_details(
                                ui,
                                "lab.results.error",
                                error,
                            );
                        } else if let Err(error) = self.result() {
                            super::super::form_controls::error_details(
                                ui,
                                "lab.results.invalid",
                                &error,
                            );
                        }
                    });
                let disabled_reason = "lab.results.select_pending";
                if footer.secondary_action_with_reason(
                    ui,
                    &tr(ctx, "lab.recipe.open"),
                    !dirty,
                    Some(&tr(ctx, disabled_reason)),
                ) {
                    action = ResultsAction::NewRecipe(self.cell_id(self.selected));
                }
                let controls = footer.actions_with_label(
                    ui,
                    dirty && self.result().is_ok(),
                    "lab.results.save",
                );
                if controls.cancel {
                    action = ResultsAction::Back;
                }
                if controls.apply {
                    action = ResultsAction::Save(self.result().expect("validated draft"));
                }
            });
        if response.should_close() {
            action = ResultsAction::Back;
        }
        action
    }
}

fn status_key(status: ResultStatus) -> &'static str {
    match status {
        ResultStatus::NotTried => "lab.results.not_tried",
        ResultStatus::Accepted => "lab.results.accepted",
        ResultStatus::Rejected => "lab.results.rejected",
    }
}

fn kerf_summary(m: &KerfMeasurement) -> [(&'static str, f64, f64, bool); 2] {
    [
        ("X", m.plug_x_mm, m.opening_x_mm),
        ("Y", m.plug_y_mm, m.opening_y_mm),
    ]
    .map(|(axis, plug, opening)| {
        let kerf = (opening - plug) / 2.;
        (
            axis,
            kerf,
            kerf / 2.,
            ((m.nominal_mm - plug) - (opening - m.nominal_mm)).abs() > 0.02,
        )
    })
}

#[cfg(test)]
pub(super) fn record_result(
    doc: &mut Document,
    group_id: GroupId,
    expected: &StoredCalibration,
    result: ManualResult,
) -> Result<StoredCalibration, String> {
    record_result_with_cancel(doc, group_id, expected, result, &AtomicBool::new(false))
}

pub(super) fn record_result_with_cancel(
    doc: &mut Document,
    group_id: GroupId,
    expected: &StoredCalibration,
    result: ManualResult,
    cancel: &AtomicBool,
) -> Result<StoredCalibration, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Calibration result save cancelled".into());
    }
    expected.validate().map_err(|e| e.to_string())?;
    result.validate().map_err(|e| e.to_string())?;
    if let Some(m) = &result.kerf {
        if expected.config.kind != CalibrationKind::Kerf
            || m.nominal_mm != expected.config.sample_size_mm
        {
            return Err("Measurements do not match the saved Kerf test".into());
        }
    }
    let publication = super::ownership::expected_with_cancel(doc, group_id, expected, cancel)?;
    let mut next = expected.clone();
    if let Some(saved) = next
        .results
        .iter_mut()
        .find(|r| r.cell_id == result.cell_id)
    {
        *saved = result;
    } else {
        next.results.push(result);
    }
    next.validate().map_err(|e| e.to_string())?;
    for group in &mut doc.groups {
        if cancel.load(Ordering::Relaxed) {
            return Err("Calibration result save cancelled".into());
        }
        if publication.groups.contains(&group.id) {
            let Some(GeneratorSource::Calibration(source)) = &mut group.source else {
                unreachable!()
            };
            source.results = next.results.clone();
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Calibration result save cancelled".into());
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(kind: CalibrationKind) -> (Document, GroupId, StoredCalibration) {
        let mut doc = Document::default();
        let mut config = CalibrationConfig::default();
        config.select_kind(kind);
        config.horizontal.values.truncate(2);
        config.vertical = None;
        let generated = calibration::generate(
            &config,
            doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut doc, &generated, None).unwrap();
        let group = doc.groups[0].id;
        let Some(GeneratorSource::Calibration(stored)) = &doc.groups[0].source else {
            panic!()
        };
        let stored = (**stored).clone();
        (doc, group, stored)
    }

    #[test]
    fn sticky_feedback_reports_failure_dirty_and_saved_states_without_mutation() {
        let (_, _, stored) = fixture(CalibrationKind::Engrave);
        let mut view = ResultsEditor::new(stored.clone());
        assert_eq!(view.feedback_key(), None);
        view.recipe_saved();
        assert_eq!(view.feedback_key(), Some("lab.recipe.saved"));
        view.draft.notes = "Not saved".into();
        assert_eq!(view.feedback_key(), Some("lab.results.unsaved"));
        view.failed("synthetic failure".into());
        assert_eq!(view.feedback_key(), Some("lab.results.error"));
        assert_eq!(view.expected, stored);
        view.read_selected();
        assert_eq!(view.feedback_key(), None);
        assert!(view.draft.notes.is_empty());
    }

    #[test]
    fn displayed_parameters_keep_exact_values_and_units_without_mutation() {
        let (_, _, mut stored) = fixture(CalibrationKind::Engrave);
        stored.config.horizontal.values = vec![42.987654321];
        stored.config.vertical =
            Some(Sweep::explicit(AxisParameter::Speed, vec![1000.125]).unwrap());
        let editor = ResultsEditor::new(stored.clone());
        let ctx = egui::Context::default();
        let (visible, exact) = editor.parameter_summary(&ctx, 0, 0);
        assert!(visible.contains("42.99 %"));
        assert!(visible.contains("1000.12 mm/min"));
        assert!(exact.contains("42.987654321 %"));
        assert!(exact.contains("1000.125 mm/min"));
        assert_eq!(editor.expected, stored);
    }

    #[test]
    fn result_publication_only_changes_metadata_and_is_undoable() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let (doc, group, stored) = fixture(CalibrationKind::Kerf);
        studio.doc = doc.clone();
        let mut editor = CalibrationEditor::from_stored(studio.doc.page_size(), group, &stored);
        editor.source_revision = studio.revision;
        let mut view = ResultsEditor::new(stored.clone());
        view.draft.status = ResultStatus::Accepted;
        view.draft.notes = "Edge clean · Ø 12".into();
        view.measurements = [11.8, 12.2, 11.7, 12.3];
        let result = view.result().unwrap();
        let saved = studio
            .save_calibration_result(&editor, result.clone())
            .unwrap();
        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(saved.results, [result]);
        let mut expected = doc.clone();
        let Some(GeneratorSource::Calibration(source)) = &mut expected.groups[0].source else {
            panic!()
        };
        **source = saved.clone();
        assert_eq!(studio.doc, expected);
        let encoded = serde_json::to_vec(&studio.doc).unwrap();
        let reopened: Document = serde_json::from_slice(&encoded).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened, studio.doc);
        view.saved(saved.clone());
        assert!(!view.dirty());
        editor.saved_source = Some(saved);
        editor.source_revision = studio.revision;
        studio
            .save_calibration_result(&editor, view.result().unwrap())
            .unwrap();
        assert_eq!(studio.history.undo.len(), 1, "no-op must not add history");
        studio.undo_action();
        assert_eq!(studio.doc, doc);
    }

    #[test]
    fn stale_invalid_and_wrong_nominal_results_never_mutate_document() {
        let (mut doc, group, stored) = fixture(CalibrationKind::Kerf);
        let before = doc.clone();
        let mut view = ResultsEditor::new(stored.clone());
        view.measurements[0] = 11.8;
        assert!(view.result().is_err());
        assert!(view.dirty());
        view.measurements = [12.2, 11.8, 11.8, 12.2];
        assert!(view.result().is_err());
        view.measurements = [11.8, 12.2, 11.8, 12.2];
        let mut result = view.result().unwrap();
        result.kerf.as_mut().unwrap().nominal_mm = 99.;
        assert!(record_result(&mut doc, group, &stored, result).is_err());
        let mut expected = stored.clone();
        expected.config.gap_mm += 1.;
        assert!(record_result(&mut doc, group, &expected, view.result().unwrap()).is_err());
        let mut out_of_range = view.result().unwrap();
        out_of_range.cell_id = "R999C1".into();
        assert!(record_result(&mut doc, group, &stored, out_of_range).is_err());
        assert!(record_result(&mut doc, group + 999, &stored, view.result().unwrap()).is_err());
        assert_eq!(doc, before);
        view.measurements = [0.; 4];
        view.draft.notes = "x".repeat(16_385);
        assert!(view.result().is_err());
        view.read_selected();
        assert!(!view.dirty(), "discard restores saved observation");
    }

    #[test]
    fn manual_status_without_measurements_and_exact_kerf_formula() {
        let (mut doc, group, stored) = fixture(CalibrationKind::Kerf);
        let mut view = ResultsEditor::new(stored.clone());
        view.draft.status = ResultStatus::Rejected;
        let result = view.result().unwrap();
        assert!(result.kerf.is_none());
        let saved = record_result(&mut doc, group, &stored, result).unwrap();
        view.saved(saved);
        view.selected = 1;
        view.read_selected();
        assert_eq!(view.draft.cell_id, "R1C2");
        assert_eq!(view.draft.status, ResultStatus::NotTried);
        view.measurements = [11.8, 12.2, 11.7, 12.4];
        let m = view.result().unwrap().kerf.unwrap();
        let s = kerf_summary(&m);
        assert!((s[0].1 - 0.2).abs() < 1e-12);
        assert!((s[0].2 - 0.1).abs() < 1e-12);
        assert!(!s[0].3);
        assert!(s[1].3);
    }

    #[test]
    fn regeneration_cannot_reassign_or_drop_recorded_observations() {
        let (mut doc, group, stored) = fixture(CalibrationKind::Kerf);
        let mut view = ResultsEditor::new(stored.clone());
        view.draft.status = ResultStatus::Accepted;
        let saved = record_result(&mut doc, group, &stored, view.result().unwrap()).unwrap();
        let before = doc.clone();
        let mut editor = CalibrationEditor::from_stored(doc.page_size(), group, &saved);
        assert!(!editor.recorded_definition_changed());
        editor.config.sample_size_mm += 1.;
        assert!(editor.recorded_definition_changed());
        let mut changed = calibration::generate(
            &editor.config,
            doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        changed.stored.results = saved.results.clone();
        assert!(publish_proposal(&mut doc, &changed, Some(group)).is_err());
        assert_eq!(doc, before);
        let unchanged = calibration::generate(
            &saved.config,
            doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert!(
            publish_proposal(&mut doc, &unchanged, Some(group)).is_err(),
            "missing recorded observations rejected"
        );
        assert_eq!(doc, before);
    }

    #[test]
    fn stale_revision_rejects_even_identical_saved_source() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let (doc, group, stored) = fixture(CalibrationKind::Engrave);
        studio.doc = doc.clone();
        let mut editor = CalibrationEditor::from_stored(studio.doc.page_size(), group, &stored);
        editor.source_revision = studio.revision + 1;
        let mut view = ResultsEditor::new(stored);
        view.draft.status = ResultStatus::Accepted;
        assert!(studio
            .save_calibration_result(&editor, view.result().unwrap())
            .is_err());
        assert_eq!(studio.doc, doc);
        assert!(studio.history.undo.is_empty());
    }
}
