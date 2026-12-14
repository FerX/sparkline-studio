//! Large modal editor for offline material-test proposals.

#[cfg(test)]
mod compact_tests;
pub(super) mod integrity_job;
use crate::commands::calibration::{ownership, publication::publish_proposal_with_cancel};
#[cfg(test)]
mod ownership_tests;
mod raster_preview;
mod recipe;
mod results;
mod sweep_inputs;
use sweep_inputs::SweepInputs;

use super::localization::{text as tr, text_with};
use super::preset_controls::{PresetControlsState, PresetEvent};
use super::{EditorKind, Studio};
use crate::calibration::{
    self, AxisParameter, CalibrationArtwork, CalibrationConfig, CalibrationKind,
    GeneratedCalibration, ProcessMode, Sweep,
};
#[cfg(test)]
use crate::document::{ContentSource, GeneratorSource, Geometry};
use crate::document::{Document, GroupId, LayerMode};
#[cfg(test)]
use crate::palette::PaletteKey;
use crate::preferences::Preferences;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use kurbo::{PathEl, Shape};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

pub(super) enum CalibrationAction {
    None,
    Cancel,
    Apply(Box<GeneratedCalibration>),
    SaveResult(calibration::ManualResult),
    NewRecipe(String),
}

pub(super) struct CalibrationEditor {
    settings_page: u8,
    source_revision: u64,
    saved_source: Option<calibration::StoredCalibration>,
    results_editor: Option<results::ResultsEditor>,
    recipe_draft: Option<recipe::RecipeDraft>,
    config: CalibrationConfig,
    sweep_inputs: SweepInputs,
    page_size_mm: [f64; 2],
    margin_mm: f64,
    generation: u64,
    job: Option<CalibrationJob>,
    preview: Option<GeneratedCalibration>,
    rasters: raster_preview::RasterPreviewSet,
    textures: raster_preview::RasterTextureCache,
    selected_page: usize,
    error: Option<calibration::CalibrationError>,
    worker_failed: bool,
    publication_error: Option<String>,
    progress: (usize, usize),
    preset_state: PresetControlsState,
    preset_before: Option<Preferences>,
    replace_group: Option<GroupId>,
    results: Vec<calibration::ManualResult>,
}

struct CalibrationJob {
    generation: u64,
    cancel: Arc<AtomicBool>,
    raster_cancel: crate::image_tools::CancellationToken,
    rx: mpsc::Receiver<JobMessage>,
}

impl CalibrationJob {
    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.raster_cancel.cancel();
    }
}

enum JobMessage {
    Progress(usize, usize),
    Finished(
        Box<
            Result<
                (GeneratedCalibration, raster_preview::RasterPreviewSet),
                calibration::CalibrationError,
            >,
        >,
    ),
}

impl CalibrationEditor {
    #[cfg(test)]
    pub(super) fn new(page_size_mm: [f64; 2]) -> Self {
        Self::new_in_language(page_size_mm, calibration::OutputLanguage::English)
    }

    fn new_in_language(
        page_size_mm: [f64; 2],
        output_language: calibration::OutputLanguage,
    ) -> Self {
        let mut editor = Self::unstarted(page_size_mm);
        editor.config.output_language = output_language;
        editor.start_generation();
        editor
    }

    fn unstarted(page_size_mm: [f64; 2]) -> Self {
        Self {
            settings_page: 0,
            source_revision: 0,
            saved_source: None,
            results_editor: None,
            recipe_draft: None,
            config: CalibrationConfig::default(),
            sweep_inputs: SweepInputs::from_config(&CalibrationConfig::default()),
            page_size_mm,
            margin_mm: calibration::DEFAULT_MARGIN_MM,
            generation: 0,
            job: None,
            preview: None,
            rasters: raster_preview::RasterPreviewSet::default(),
            textures: raster_preview::RasterTextureCache::default(),
            selected_page: 0,
            error: None,
            worker_failed: false,
            publication_error: None,
            progress: (0, 0),
            preset_state: PresetControlsState::menu(),
            preset_before: None,
            replace_group: None,
            results: vec![],
        }
    }

    fn from_stored(
        page_size_mm: [f64; 2],
        group_id: GroupId,
        stored: &calibration::StoredCalibration,
    ) -> Self {
        let mut editor = Self::unstarted(page_size_mm);
        editor.config = stored.config.clone();
        if let Some(publication) = &stored.publication {
            editor.page_size_mm = publication.page_size_mm;
            editor.margin_mm = publication.margin_mm;
        }
        editor.saved_source = Some(stored.clone());
        editor.sweep_inputs = SweepInputs::from_config(&editor.config);
        editor.results = stored.results.clone();
        editor.replace_group = Some(group_id);
        editor.generation = editor.generation.wrapping_add(1);
        if let Some(job) = &editor.job {
            job.cancel();
        }
        editor.start_generation();
        editor
    }

    fn recorded_definition_changed(&self) -> bool {
        self.saved_source
            .as_ref()
            .is_some_and(|saved| !saved.results.is_empty() && saved.config != self.config)
    }

    fn take_preset_before(&mut self) -> Option<Preferences> {
        self.preset_before.take()
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.take() else {
            return;
        };
        let mut keep = true;
        loop {
            let message = match job.rx.try_recv() {
                Ok(message) => message,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if keep && job.generation == self.generation {
                        self.preview = None;
                        self.error = None;
                        self.worker_failed = true;
                    }
                    keep = false;
                    break;
                }
            };
            match message {
                JobMessage::Progress(done, total) if job.generation == self.generation => {
                    self.progress = (done, total);
                }
                JobMessage::Finished(result) => {
                    keep = false;
                    if job.generation == self.generation {
                        match *result {
                            Ok((preview, rasters)) => {
                                self.rasters = rasters;
                                self.textures.clear();
                                self.selected_page = self
                                    .selected_page
                                    .min(preview.pages.len().saturating_sub(1));
                                self.preview = Some(preview);
                                self.error = None;
                            }
                            Err(error) => {
                                self.preview = None;
                                self.error = Some(error);
                            }
                        }
                    }
                }
                JobMessage::Progress(_, _) => {}
            }
        }
        if keep {
            self.job = Some(job);
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        preferences: &mut Preferences,
    ) -> CalibrationAction {
        if let Some(results) = &mut self.results_editor {
            return match results.show(ctx) {
                results::ResultsAction::None => CalibrationAction::None,
                results::ResultsAction::Save(result) => CalibrationAction::SaveResult(result),
                results::ResultsAction::NewRecipe(cell) => CalibrationAction::NewRecipe(cell),
                results::ResultsAction::Back => {
                    self.results_editor = None;
                    CalibrationAction::None
                }
            };
        }
        self.poll(ctx);
        let mut action = CalibrationAction::None;
        let mut changed = false;
        let viewport = ctx.screen_rect().size();
        // `screen_rect` is expressed in logical points. Keep the dialog useful
        // in compact windows without forcing a platform-dependent pixel size.
        let width = (viewport.x - 64.0).clamp(480.0, 1000.0);
        let height = (viewport.y - 64.0).clamp(320.0, 620.0);
        let title = tr(ctx, "lab.title");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("calibration-editor"),
            &title,
            |ui| {
                ui.set_width(width);
                ui.set_height(height);
                self.header(ui, width, preferences);
                let before_kind = self.config.kind;
                let mut family = self.config.kind.family();
                super::panel_tabs::strip(
                    ui,
                    "calibration-families",
                    &mut family,
                    &[
                        (0, tr(ui.ctx(), "lab.family.material")),
                        (1, tr(ui.ctx(), "lab.family.fit")),
                        (2, tr(ui.ctx(), "lab.family.diagnostics")),
                    ],
                );
                if family != before_kind.family() {
                    self.config
                        .select_kind(CalibrationKind::FAMILIES[family][0]);
                    self.sweep_inputs = SweepInputs::from_config(&self.config);
                    changed = true;
                }
                let footer = super::editor_footer::EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                let parent_ui = ui;
                let ui = &mut body;
                // Both columns share one bounded body. Preview feedback belongs directly
                // beneath its canvas, rather than in a detached full-width region.
                let body_height = ui.available_height().max(160.0);
                ui.horizontal_top(|ui| {
                    let left_width = (width * 0.35).clamp(280.0, 350.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_width, body_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(left_width);
                            ui.spacing_mut().item_spacing.y = 0.;
                            super::panel_tabs::strip(
                                ui,
                                "calibration-settings-pages",
                                &mut self.settings_page,
                                &[
                                    (0, tr(ui.ctx(), "lab.tab.test")),
                                    (1, tr(ui.ctx(), "lab.tab.processing")),
                                    (2, tr(ui.ctx(), "lab.tab.sample")),
                                ],
                            );
                            super::panel_tabs::attached_content(
                                ui,
                                super::panel_tabs::Placement::Top,
                                10,
                                |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 8.;
                                    super::form_controls::compact_fields(ui);
                                    egui::ScrollArea::vertical()
                                        .id_salt(("calibration-settings", self.settings_page))
                                        .max_height(
                                            (body_height - super::panel_tabs::HEIGHT - 22.)
                                                .max(100.),
                                        )
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| match self.settings_page {
                                            0 => {
                                                if kind_control(ui, &mut self.config) {
                                                    self.sweep_inputs =
                                                        SweepInputs::from_config(&self.config);
                                                    changed = true;
                                                }
                                                changed |= axis_controls(
                                                    ui,
                                                    &mut self.config,
                                                    &mut self.sweep_inputs,
                                                );
                                            }
                                            1 => {
                                                changed |=
                                                    fixed_recipe_controls(ui, &mut self.config);
                                            }
                                            _ => {
                                                changed |= layout_controls(
                                                    ui,
                                                    &mut self.config,
                                                    &mut self.margin_mm,
                                                    &mut self.page_size_mm,
                                                );
                                            }
                                        });
                                },
                            );
                        },
                    );
                    // `ui.separator()` inside a horizontal layout consumes the
                    // layout's available height. A modal has no vertical maximum at
                    // this point, so the separator could make the window thousands
                    // of pixels high. Paint an explicitly bounded divider instead.
                    let divider =
                        ui.allocate_response(Vec2::new(1.0, body_height), egui::Sense::hover());
                    ui.painter().line_segment(
                        [divider.rect.center_top(), divider.rect.center_bottom()],
                        Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                    );
                    let right_width = ui.available_width().max(180.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(right_width, body_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(right_width);
                            preview_header(ui, self);
                            let (response, painter) = ui.allocate_painter(
                                Vec2::new(right_width, (body_height - 106.0).max(100.0)),
                                Sense::hover(),
                            );
                            #[cfg(test)]
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("calibration-preview-rect"),
                                    response.rect,
                                );
                            });
                            paint_preview(
                                &painter,
                                response.rect,
                                self.preview.as_ref(),
                                self.selected_page,
                                &self.rasters,
                                &mut self.textures,
                                self.generation,
                            );
                            let feedback = egui::ScrollArea::vertical()
                                .id_salt("calibration-feedback")
                                .max_height(64.)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    if self.recorded_definition_changed() {
                                        ui.label(tr(ui.ctx(), "lab.results.definition_changed"));
                                    } else if let Some(error) = self.publication_error.as_ref() {
                                        super::form_controls::error_details(
                                            ui,
                                            "lab.publication_invalid",
                                            error,
                                        );
                                    } else if self.worker_failed {
                                        super::form_controls::error_details(
                                            ui,
                                            "generator.error_other",
                                            &tr(ui.ctx(), "generator.worker_stopped"),
                                        );
                                    } else if let Some(error) = self.error.as_ref() {
                                        let key = match error {
                                            calibration::CalibrationError::Invalid(detail) => {
                                                invalid_error_key(detail)
                                            }
                                            calibration::CalibrationError::BudgetExceeded(_) => {
                                                "generator.error_limit"
                                            }
                                            calibration::CalibrationError::Cancelled => {
                                                "generator.error_cancelled"
                                            }
                                            calibration::CalibrationError::Text(_) => {
                                                "generator.error_text"
                                            }
                                        };
                                        super::form_controls::error_details(
                                            ui,
                                            key,
                                            &error.to_string(),
                                        );
                                    } else if let Some((done, total)) =
                                        (self.job.is_some()).then_some(self.progress)
                                    {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label(text_with(
                                                ui.ctx(),
                                                "lab.generating",
                                                &[
                                                    ("done", done.to_string()),
                                                    ("total", total.to_string()),
                                                ],
                                            ));
                                        });
                                    } else if let Some(preview) = &self.preview {
                                        ui.label(calibration_preview_summary(ui.ctx(), preview));
                                    }
                                });
                            #[cfg(test)]
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("calibration-feedback-rect"),
                                    feedback.inner_rect,
                                );
                            });
                            #[cfg(not(test))]
                            let _ = feedback;
                        },
                    );
                });
                let buttons = footer.actions(
                    parent_ui,
                    self.preview.is_some()
                        && self.job.is_none()
                        && !changed
                        && !self.sweep_inputs.invalid(&self.config)
                        && !self.recorded_definition_changed(),
                );
                if buttons.apply {
                    let mut proposal = self.preview.take().expect("enabled preview exists");
                    let ids: std::collections::BTreeSet<_> =
                        proposal.cells.iter().map(|cell| cell.id.as_str()).collect();
                    proposal.stored.results = self
                        .results
                        .iter()
                        .filter(|result| ids.contains(result.cell_id.as_str()))
                        .cloned()
                        .collect();
                    action = CalibrationAction::Apply(Box::new(proposal));
                }
                if buttons.cancel {
                    action = CalibrationAction::Cancel;
                }
            },
        );
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("calibration-rendered-bounds"),
                response.response.rect,
            )
        });
        // An open list takes Escape first; the dialog closes on the next one.
        if response.should_close()
            || (!response.any_popup_open && ctx.input(|input| input.key_pressed(egui::Key::Escape)))
        {
            action = CalibrationAction::Cancel;
        }
        if changed {
            self.changed();
            if matches!(action, CalibrationAction::Apply(_)) {
                action = CalibrationAction::None;
            }
        }
        if matches!(
            action,
            CalibrationAction::Cancel | CalibrationAction::Apply(_)
        ) {
            if let Some(job) = &self.job {
                job.cancel();
            }
        }
        action
    }

    /// One header line: the title with its command on the left and the single
    /// preset control at the right, all as tall as a button.
    fn header(&mut self, ui: &mut egui::Ui, width: f32, preferences: &mut Preferences) {
        let row_height = (ui.text_style_height(&egui::TextStyle::Button)
            + 2. * ui.spacing().button_padding.y)
            .max(ui.spacing().interact_size.y)
            .max(ui.text_style_height(&egui::TextStyle::Heading));
        let preset_width = super::preset_controls::PRESET_MENU_WIDTH;
        let heading_width = width - preset_width - ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().interact_size.y = row_height;
            ui.allocate_ui_with_layout(
                Vec2::new(heading_width, row_height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(heading_width);
                    ui.heading(tr(ui.ctx(), "lab.title"));
                    if let Some(saved) = &self.saved_source {
                        if ui
                            .add_enabled(
                                saved.config == self.config,
                                egui::Button::new(tr(ui.ctx(), "lab.results.open")),
                            )
                            .clicked()
                        {
                            self.results_editor = Some(results::ResultsEditor::new(saved.clone()));
                        }
                    }
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(preset_width, 0.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    // A draft with a rejected range can be neither saved nor
                    // replaced until the range is repaired.
                    let valid = !self.sweep_inputs.invalid(&self.config);
                    let reason = tr(ui.ctx(), "lab.presets_invalid_test");
                    ui.add_enabled_ui(valid, |ui| self.preset_controls(ui, preferences))
                        .response
                        .on_disabled_hover_text(reason);
                },
            );
        });
    }

    fn preset_controls(&mut self, ui: &mut egui::Ui, preferences: &mut Preferences) {
        let before = preferences.clone();
        let language = preferences.display.language;
        match super::preset_controls::show_preset_controls_with_loader(
            ui,
            language,
            preferences,
            calibration::PRESET_NAMESPACE,
            &mut self.config,
            &mut self.preset_state,
            load_calibration_preset,
        ) {
            PresetEvent::None => {}
            PresetEvent::Loaded => {
                self.sweep_inputs = SweepInputs::from_config(&self.config);
                self.changed();
            }
            PresetEvent::PreferencesChanged => {
                self.preset_before = Some(before);
            }
        }
    }

    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.preview = None;
        self.rasters = raster_preview::RasterPreviewSet::default();
        self.textures.clear();
        self.error = None;
        self.publication_error = None;
        if let Some(job) = &self.job {
            job.cancel();
        }
        self.start_generation();
    }

    fn start_generation(&mut self) {
        if self.sweep_inputs.invalid(&self.config) {
            self.job = None;
            return;
        }
        self.worker_failed = false;
        let config = self.config.clone();
        let page_size = self.page_size_mm;
        let margin = self.margin_mm;
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let raster_cancel = crate::image_tools::CancellationToken::default();
        let worker_raster_cancel = raster_cancel.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let result =
                calibration::generate(&config, page_size, margin, &worker_cancel, |done, total| {
                    let _ = progress_tx.send(JobMessage::Progress(done, total));
                })
                .and_then(|proposal| {
                    raster_preview::build(&proposal, &worker_raster_cancel)
                        .map(|rasters| (proposal, rasters))
                });
            let _ = tx.send(JobMessage::Finished(Box::new(result)));
        });
        self.progress = (0, 0);
        self.job = Some(CalibrationJob {
            generation,
            cancel,
            raster_cancel,
            rx,
        });
    }
}

impl Studio {
    pub(super) fn cancel_calibration_integrity(&mut self) {
        if let Some(job) = self.calibration_integrity_job.take() {
            job.cancel();
        }
    }

    pub(super) fn poll_calibration_integrity(&mut self, ctx: &egui::Context) {
        let Some(job) = self.calibration_integrity_job.take() else {
            return;
        };
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            job.cancel();
            self.restore_calibration_integrity_context(job.context, tr(ctx, "lab.cancelled"));
            return;
        }
        if self.revision != job.revision || self.machine_busy() {
            job.cancel();
            self.restore_calibration_integrity_context(
                job.context,
                super::localization::text_for(
                    super::localization::locale_for_preference(self.preferences.display.language),
                    "lab.stale",
                ),
            );
            return;
        }
        let Some(result) = job.try_recv() else {
            let mut cancel_requested = false;
            egui::Modal::new(egui::Id::new("calibration-integrity-progress"))
                .frame(crate::app::form_controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_min_width(280.);
                    ui.heading(tr(ui.ctx(), "lab.title"));
                    ui.label(tr(ui.ctx(), "lab.integrity_checking"));
                    cancel_requested = ui.button(tr(ui.ctx(), "common.cancel")).clicked();
                });
            if cancel_requested {
                job.cancel();
                self.restore_calibration_integrity_context(job.context, tr(ctx, "lab.cancelled"));
                return;
            }
            self.calibration_integrity_job = Some(job);
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
            return;
        };
        match (job.context, result) {
            (
                integrity_job::Context::Open { group_id, .. },
                Ok(integrity_job::Output::Publication(publication)),
            ) => {
                self.begin_editor(EditorKind::Calibration);
                let mut editor = CalibrationEditor::from_stored(
                    publication.page_size_mm,
                    group_id,
                    &publication.stored,
                );
                editor.source_revision = self.revision;
                self.calibration_editor = Some(editor);
            }
            (
                integrity_job::Context::Apply {
                    editor: _,
                    proposal,
                },
                Ok(integrity_job::Output::Applied {
                    document,
                    first_object,
                }),
            ) => {
                let before = self.doc.clone();
                self.doc = document;
                self.geometry_reads.borrow_mut().clear();
                if self.commit_change(before) {
                    self.fit = true;
                    self.selected = Some(first_object);
                    self.selection.clear();
                    self.selection.insert(first_object);
                    self.notice = calibration_created_notice(
                        super::localization::locale_for_preference(
                            self.preferences.display.language,
                        ),
                        proposal.cells.len(),
                        proposal.pages.len(),
                    );
                }
            }
            (
                integrity_job::Context::SaveResult { mut editor },
                Ok(integrity_job::Output::ResultSaved { document, saved }),
            ) => {
                let saved = *saved;
                let before = self.doc.clone();
                self.doc = document;
                self.geometry_reads.borrow_mut().clear();
                if self.commit_change(before) {
                    editor.source_revision = self.revision;
                    editor.results = saved.results.clone();
                    editor.saved_source = Some(saved.clone());
                    if let Some(results) = &mut editor.results_editor {
                        results.saved(saved);
                    }
                }
                self.calibration_editor = Some(*editor);
            }
            (
                integrity_job::Context::NewRecipe { mut editor, cell },
                Ok(integrity_job::Output::Publication(publication)),
            ) => {
                match recipe::RecipeDraft::new(
                    &publication.stored,
                    &cell,
                    &self.materials_store.catalog,
                    self.revision,
                )
                .and_then(|mut draft| {
                    draft.initialize_name(ctx, &cell)?;
                    Ok(draft)
                }) {
                    Ok(draft) => editor.recipe_draft = Some(draft),
                    Err(error) => {
                        if let Some(results) = &mut editor.results_editor {
                            results.failed(error);
                        }
                    }
                }
                self.calibration_editor = Some(*editor);
            }
            (
                integrity_job::Context::SaveRecipe {
                    mut editor,
                    mut draft,
                    next,
                },
                Ok(integrity_job::Output::Publication(_)),
            ) => {
                if self.materials_store.catalog != draft.expected_catalog {
                    draft.failed("The material catalog changed. Reopen the recipe draft".into());
                    editor.recipe_draft = Some(*draft);
                } else if let Err(error) = self.publish_catalog(*next) {
                    draft.failed(error);
                    editor.recipe_draft = Some(*draft);
                } else if let Some(results) = &mut editor.results_editor {
                    results.recipe_saved();
                }
                self.calibration_editor = Some(*editor);
            }
            (context, Err(error)) => self.restore_calibration_integrity_context(context, error),
            (context, Ok(_)) => self.restore_calibration_integrity_context(
                context,
                "Calibration integrity worker returned an unexpected result".into(),
            ),
        }
    }

    fn restore_calibration_integrity_context(
        &mut self,
        context: integrity_job::Context,
        error: String,
    ) {
        match context {
            integrity_job::Context::Open { .. } => {
                self.fail_notice("calibration.integrity_open_failed", error)
            }
            integrity_job::Context::Apply {
                mut editor,
                proposal: _,
            } => {
                editor.publication_error = Some(error);
                self.calibration_editor = Some(*editor);
            }
            integrity_job::Context::SaveResult { mut editor }
            | integrity_job::Context::NewRecipe {
                mut editor,
                cell: _,
            } => {
                if let Some(results) = &mut editor.results_editor {
                    results.failed(error);
                } else {
                    editor.publication_error = Some(error);
                }
                self.calibration_editor = Some(*editor);
            }
            integrity_job::Context::SaveRecipe {
                mut editor,
                mut draft,
                next: _,
            } => {
                draft.failed(error);
                editor.recipe_draft = Some(*draft);
                self.calibration_editor = Some(*editor);
            }
        }
    }

    /// Open the preset list of the test editor, for the diagnostic bridge.
    pub(super) fn reveal_calibration_presets(&mut self) -> bool {
        let Some(editor) = self.calibration_editor.as_mut() else {
            return false;
        };
        editor.preset_state.reveal();
        true
    }

    /// Choose a settings page, for the diagnostic bridge.
    pub(super) fn show_calibration_page(&mut self, page: &str) -> bool {
        let Some(editor) = self.calibration_editor.as_mut() else {
            return false;
        };
        editor.settings_page = match page {
            "processing" => 1,
            "sample" => 2,
            _ => 0,
        };
        true
    }

    /// Reject the column range as typing an unusable sample count would, so the
    /// diagnostic bridge can show the draft that blocks the presets.
    pub(super) fn show_calibration_invalid_range(&mut self) -> bool {
        let Some(editor) = self.calibration_editor.as_mut() else {
            return false;
        };
        editor.sweep_inputs.horizontal_range.count = 1;
        editor
            .sweep_inputs
            .horizontal_range
            .adopt(&mut editor.config.horizontal);
        editor.changed();
        editor.sweep_inputs.invalid(&editor.config)
    }

    pub(super) fn open_calibration_editor(&mut self) {
        if self.machine_busy() {
            self.notice = super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "lab.open_busy",
            );
            return;
        }
        self.return_to_page_editing();
        self.finish_edit();
        self.cancel_drag();
        let page_size = self.doc.page_size();
        let selected_group = self.selected.and_then(|selected| {
            self.doc
                .groups
                .iter()
                .find(|group| group.member_ids.contains(&selected) && group.source.is_some())
                .map(|g| g.id)
        });
        let output_language =
            match super::localization::locale_for_preference(self.preferences.display.language) {
                super::localization::UiLocale::English => calibration::OutputLanguage::English,
                super::localization::UiLocale::Italian => calibration::OutputLanguage::Italian,
            };
        if let Some(group_id) = selected_group {
            self.cancel_calibration_integrity();
            self.calibration_integrity_job = Some(integrity_job::IntegrityJob::open(
                self.doc.clone(),
                self.revision,
                group_id,
            ));
            self.notice = super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "lab.integrity_checking",
            );
            return;
        }
        self.begin_editor(EditorKind::Calibration);
        let mut editor = CalibrationEditor::new_in_language(page_size, output_language);
        editor.source_revision = self.revision;
        self.calibration_editor = Some(editor);
    }

    pub(super) fn calibration_window(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.calibration_editor.take() else {
            return;
        };
        if let Some(mut draft) = editor.recipe_draft.take() {
            match draft.show(ctx, &self.preferences, &self.materials_store) {
                recipe::RecipeAction::None => editor.recipe_draft = Some(draft),
                recipe::RecipeAction::Cancel => {}
                recipe::RecipeAction::Done => {
                    if let Some(results) = &mut editor.results_editor {
                        results.recipe_saved();
                    }
                }
                recipe::RecipeAction::Save(next) => {
                    if self.machine_busy()
                        || self.revision != draft.source_revision
                        || self.materials_store.catalog != draft.expected_catalog
                    {
                        draft.failed("The document, machine or material catalog changed. Reopen the recipe draft".into());
                        editor.recipe_draft = Some(draft);
                        self.calibration_editor = Some(editor);
                        return;
                    }
                    if editor.replace_group.is_none() || editor.saved_source.is_none() {
                        draft.failed("No saved test selected".into());
                        editor.recipe_draft = Some(draft);
                        self.calibration_editor = Some(editor);
                        return;
                    }
                    self.calibration_integrity_job =
                        Some(integrity_job::IntegrityJob::verify_save_recipe(
                            self.doc.clone(),
                            self.revision,
                            editor,
                            draft,
                            *next,
                        ));
                    return;
                }
            }
            self.calibration_editor = Some(editor);
            return;
        }
        let action = editor.show(ctx, &mut self.preferences);
        if let Some(before) = editor.take_preset_before() {
            super::preset_controls::persist_preset_controls(
                &self.preferences_path,
                before,
                &mut self.preferences,
                super::preset_controls::PresetEvent::PreferencesChanged,
                &mut editor.preset_state,
            );
        }
        match action {
            CalibrationAction::None => self.calibration_editor = Some(editor),
            CalibrationAction::NewRecipe(cell) => {
                if self.machine_busy()
                    || self.revision != editor.source_revision
                    || editor.replace_group.is_none()
                    || editor.saved_source.is_none()
                {
                    if let Some(results) = &mut editor.results_editor {
                        results.failed(
                            "The document changed or machine is busy. Reopen the saved test".into(),
                        );
                    }
                    self.calibration_editor = Some(editor);
                    return;
                }
                self.calibration_integrity_job =
                    Some(integrity_job::IntegrityJob::verify_new_recipe(
                        self.doc.clone(),
                        self.revision,
                        editor,
                        cell,
                    ));
            }
            CalibrationAction::SaveResult(result) => {
                if self.revision != editor.source_revision
                    || self.machine_busy()
                    || editor.replace_group.is_none()
                    || editor.saved_source.is_none()
                {
                    if let Some(results) = &mut editor.results_editor {
                        results.failed(
                            "The document changed or machine is busy. Reopen results".into(),
                        );
                    }
                    self.calibration_editor = Some(editor);
                    return;
                }
                self.calibration_integrity_job = Some(integrity_job::IntegrityJob::save_result(
                    self.doc.clone(),
                    self.revision,
                    editor,
                    result,
                ));
            }
            CalibrationAction::Cancel => {
                self.notice = tr(ctx, "lab.cancelled");
            }
            CalibrationAction::Apply(proposal) => {
                if self.machine_busy() || self.revision != editor.source_revision {
                    editor.publication_error = Some(super::localization::text_for(
                        super::localization::locale_for_preference(
                            self.preferences.display.language,
                        ),
                        "lab.stale",
                    ));
                    self.calibration_editor = Some(editor);
                } else {
                    self.calibration_integrity_job = Some(integrity_job::IntegrityJob::apply(
                        self.doc.clone(),
                        self.revision,
                        editor,
                        *proposal,
                    ));
                }
            }
        }
    }

    #[cfg(test)]
    fn apply_calibration_proposal(
        &mut self,
        proposal: GeneratedCalibration,
        replace_group: Option<GroupId>,
    ) {
        let before = self.doc.clone();
        let mut draft = self.doc.clone();
        match publish_proposal(&mut draft, &proposal, replace_group) {
            Ok(first_object) => {
                if let Err(error) = draft.validate() {
                    self.notice = format!("Test proposal is invalid: {error}");
                    self.calibration_editor =
                        Some(editor_from_failed_proposal(proposal, replace_group, error));
                    return;
                }
                self.doc = draft;
                self.geometry_reads.borrow_mut().clear();
                if self.commit_change(before) {
                    self.fit = true;
                    self.selected = Some(first_object);
                    self.selection.clear();
                    self.selection.insert(first_object);
                    self.notice = calibration_created_notice(
                        super::localization::locale_for_preference(
                            self.preferences.display.language,
                        ),
                        proposal.cells.len(),
                        proposal.pages.len(),
                    );
                }
            }
            Err(error) => {
                self.notice = error;
                self.calibration_editor = Some(editor_from_failed_proposal(
                    proposal,
                    replace_group,
                    self.notice.clone(),
                ));
            }
        }
    }

    // Compatibility shims for the pre-existing synchronous unit corpus. They
    // reuse the same cancellable domain operations as the worker; production
    // code never calls these UI-thread helpers.
    #[cfg(test)]
    fn apply_reviewed_calibration(
        &mut self,
        mut editor: CalibrationEditor,
        proposal: GeneratedCalibration,
    ) {
        if self.machine_busy() || self.revision != editor.source_revision {
            editor.publication_error = Some("The document or machine state changed".into());
            self.calibration_editor = Some(editor);
            return;
        }
        self.apply_calibration_proposal(proposal, editor.replace_group);
    }

    #[cfg(test)]
    fn save_calibration_result(
        &mut self,
        editor: &CalibrationEditor,
        result: calibration::ManualResult,
    ) -> Result<calibration::StoredCalibration, String> {
        if self.machine_busy() || self.revision != editor.source_revision {
            return Err("The document or machine state changed".into());
        }
        let group = editor.replace_group.ok_or("No saved test selected")?;
        let expected = editor
            .saved_source
            .as_ref()
            .ok_or("No saved test selected")?;
        let before = self.doc.clone();
        let mut next = self.doc.clone();
        let saved = results::record_result_with_cancel(
            &mut next,
            group,
            expected,
            result,
            &AtomicBool::new(false),
        )?;
        self.doc = next;
        self.geometry_reads.borrow_mut().clear();
        self.commit_change(before);
        Ok(saved)
    }

    #[cfg(test)]
    fn save_calibration_recipe(
        &mut self,
        editor: &CalibrationEditor,
        draft: &recipe::RecipeDraft,
        next: crate::materials::MaterialLibraries,
    ) -> Result<(), String> {
        if self.machine_busy()
            || self.revision != draft.source_revision
            || self.materials_store.catalog != draft.expected_catalog
        {
            return Err("The document, machine or material catalog changed".into());
        }
        let group = editor.replace_group.ok_or("No saved test selected")?;
        ownership::expected_with_cancel(
            &self.doc,
            group,
            &draft.expected_source,
            &AtomicBool::new(false),
        )?;
        self.publish_catalog(next)
    }

    #[cfg(test)]
    fn wait_calibration_integrity_for_test(&mut self, context: &egui::Context) {
        for _ in 0..10_000 {
            let _ = context.run(egui::RawInput::default(), |context| {
                self.poll_calibration_integrity(context);
            });
            if self.calibration_integrity_job.is_none() {
                return;
            }
            std::thread::yield_now();
        }
        panic!("calibration integrity worker did not finish")
    }
}

fn load_calibration_preset(
    preferences: &Preferences,
    namespace: &str,
    name: &str,
) -> Result<CalibrationConfig, crate::preferences::PreferenceError> {
    let config: CalibrationConfig = preferences.load_preset(namespace, name)?;
    config
        .validate()
        .map_err(|error| crate::preferences::PreferenceError::Invalid(error.to_string()))?;
    Ok(config)
}

#[cfg(test)]
fn editor_from_failed_proposal(
    proposal: GeneratedCalibration,
    replace_group: Option<GroupId>,
    error: String,
) -> CalibrationEditor {
    let mut editor = CalibrationEditor::unstarted(
        proposal
            .pages
            .first()
            .map_or([300.0, 220.0], |page| page.size_mm),
    );
    if let Some(job) = editor.job.take() {
        job.cancel();
    }
    editor.publication_error = Some(error);
    editor.config = proposal.stored.config.clone();
    editor.sweep_inputs = SweepInputs::from_config(&editor.config);
    editor.results = proposal.stored.results.clone();
    editor.margin_mm = proposal.margin_mm;
    editor.replace_group = replace_group;
    editor.preview = Some(proposal);
    editor
}

#[cfg(test)]
fn publish_proposal(
    document: &mut Document,
    proposal: &GeneratedCalibration,
    replace_group: Option<GroupId>,
) -> Result<u64, String> {
    publish_proposal_with_cancel(document, proposal, replace_group, &AtomicBool::new(false))
}

impl Drop for CalibrationEditor {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel();
        }
    }
}

fn calibration_preview_summary(ctx: &egui::Context, preview: &GeneratedCalibration) -> String {
    text_with(
        ctx,
        "lab.summary",
        &[
            ("count", preview.cells.len().to_string()),
            ("pages", preview.pages.len().to_string()),
            (
                "width",
                super::ui::format_measurement(ctx, preview.footprint_mm[0]),
            ),
            (
                "height",
                super::ui::format_measurement(ctx, preview.footprint_mm[1]),
            ),
        ],
    )
}

fn calibration_created_notice(
    locale: super::localization::UiLocale,
    sample_count: usize,
    page_count: usize,
) -> String {
    super::localization::text_with_for(
        locale,
        calibration_created_notice_key(sample_count, page_count),
        &[
            ("count", sample_count.to_string()),
            ("pages", page_count.to_string()),
        ],
    )
}

fn calibration_created_notice_key(sample_count: usize, page_count: usize) -> &'static str {
    match (sample_count == 1, page_count == 1) {
        (true, true) => "lab.created_one_one",
        (true, false) => "lab.created_one_many",
        (false, true) => "lab.created_many_one",
        (false, false) => "lab.created_many_many",
    }
}

/// Every caption of the three settings pages, so one label column serves them
/// all and switching pages never moves the fields.
const SETTING_CAPTIONS: [&str; 24] = [
    "lab.kind",
    "lab.columns",
    "lab.rows",
    "lab.from",
    "lab.to",
    "lab.count",
    "lab.axis.speed",
    "lab.axis.power",
    "lab.axis.interval",
    "lab.axis.angle",
    "lab.axis.overscan",
    "lab.axis.passes",
    "image.editor.dither_label",
    "variable.page_width",
    "variable.page_height",
    "lab.sample_size",
    "lab.gap",
    "lab.label_height",
    "lab.thickness",
    "lab.measured_kerf",
    "lab.margin",
    "lab.output.language",
    "lab.label_speed",
    "lab.label_power",
];

fn caption_column(ui: &egui::Ui) -> f32 {
    let captions = SETTING_CAPTIONS.map(|key| tr(ui.ctx(), key));
    let captions: Vec<&str> = captions.iter().map(String::as_str).collect();
    super::form_controls::label_column_width(ui, &captions)
}

/// A numeric setting in the shared caption column.
fn setting_row(
    ui: &mut egui::Ui,
    label: impl Into<egui::WidgetText>,
    field: crate::app::numeric_stepper::DragValue<'_>,
) -> egui::Response {
    let column = caption_column(ui);
    super::form_controls::numeric_row_in_column(ui, column, label, field)
}

fn kind_control(ui: &mut egui::Ui, config: &mut CalibrationConfig) -> bool {
    let before = config.kind;
    ui.horizontal(|ui| {
        let column = caption_column(ui);
        super::form_controls::label_cell(ui, tr(ui.ctx(), "lab.kind"), column);
        egui::ComboBox::from_id_salt("calibration-kind")
            .width(ui.available_width().max(80.))
            .selected_text(tr(ui.ctx(), kind_name(config.kind)))
            .show_ui(ui, |ui| {
                for &kind in CalibrationKind::FAMILIES[config.kind.family()] {
                    ui.selectable_value(&mut config.kind, kind, tr(ui.ctx(), kind_name(kind)));
                }
            });
    });
    if before != config.kind {
        config.select_kind(config.kind);
    }
    before != config.kind
}

fn axis_controls(
    ui: &mut egui::Ui,
    config: &mut CalibrationConfig,
    inputs: &mut SweepInputs,
) -> bool {
    let mut changed = false;
    let horizontal_choices = allowed_axes(config, false);
    let vertical_choices = allowed_axes(config, true);
    ui.add_space(6.);
    if config.kind != CalibrationKind::Dither || config.vertical.is_some() {
        changed |= inputs.mode_control(ui, config);
    }
    changed |= if config.kind == CalibrationKind::Dither {
        inputs.algorithm_controls(ui, config)
    } else if inputs.explicit {
        inputs.horizontal.show(
            ui,
            "lab.columns",
            &mut config.horizontal,
            &horizontal_choices,
        )
    } else {
        edit_axis(
            ui,
            "lab.columns",
            &mut config.horizontal,
            &mut inputs.horizontal_range,
            &horizontal_choices,
        )
    };
    let mut enabled = config.vertical.is_some();
    if ui
        .add_enabled(
            !inputs.vertical_invalid(config)
                && (!vertical_choices.is_empty() || config.vertical.is_some()),
            egui::Checkbox::new(&mut enabled, tr(ui.ctx(), "lab.use_rows")),
        )
        .on_disabled_hover_text(tr(
            ui.ctx(),
            if inputs.vertical_invalid(config) {
                "lab.repair_rows_first"
            } else {
                "lab.rows_unavailable"
            },
        ))
        .changed()
    {
        config.vertical = enabled.then(|| {
            if config.horizontal.parameter == AxisParameter::Speed {
                Sweep::linear(AxisParameter::Power, 10., 100., 10).unwrap()
            } else {
                Sweep::linear(AxisParameter::Speed, 250.0, 2_000.0, 8).unwrap()
            }
        });
        inputs.vertical_range = sweep_inputs::RangeInput::from_axis(
            config.vertical.as_ref().unwrap_or(&config.horizontal),
        );
        inputs.vertical = config
            .vertical
            .as_ref()
            .map(sweep_inputs::ListInput::from_axis)
            .unwrap_or_default();
        changed = true;
    }
    if let Some(axis) = &mut config.vertical {
        changed |= if inputs.explicit {
            inputs
                .vertical
                .show(ui, "lab.rows", axis, &vertical_choices)
        } else {
            edit_axis(
                ui,
                "lab.rows",
                axis,
                &mut inputs.vertical_range,
                &vertical_choices,
            )
        };
    }
    changed
}

fn edit_axis(
    ui: &mut egui::Ui,
    label: &str,
    axis: &mut Sweep,
    input: &mut sweep_inputs::RangeInput,
    choices: &[AxisParameter],
) -> bool {
    let mut changed = false;

    #[cfg(test)]
    let mut fields = Vec::new();
    ui.push_id(label, |ui| {
        ui.add_space(8.);
        ui.horizontal(|ui| {
            let column = caption_column(ui);
            super::form_controls::label_cell(
                ui,
                super::typography::emphasis(ui, tr(ui.ctx(), label)),
                column,
            );
            egui::ComboBox::from_id_salt("axis-parameter")
                .width(ui.available_width().max(80.))
                .selected_text(tr(ui.ctx(), axis_name(input.parameter)))
                .show_ui(ui, |ui| {
                    for &parameter in choices {
                        changed |= ui
                            .selectable_value(
                                &mut input.parameter,
                                parameter,
                                tr(ui.ctx(), axis_name(parameter)),
                            )
                            .changed();
                    }
                });
        });
        for (key, value) in [
            ("lab.from", &mut input.minimum),
            ("lab.to", &mut input.maximum),
        ] {
            let response = setting_row(
                ui,
                tr(ui.ctx(), key),
                crate::app::numeric_stepper::DragValue::new(value)
                    .suffix(axis_suffix(input.parameter))
                    .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                    .clamp_existing_to_range(false),
            );
            changed |= response.changed();
            #[cfg(test)]
            fields.push(response.rect);
        }
        let response = setting_row(
            ui,
            tr(ui.ctx(), "lab.count"),
            crate::app::numeric_stepper::DragValue::new(&mut input.count)
                .range(1..=calibration::MAX_AXIS_VALUES),
        );
        changed |= response.changed();
        #[cfg(test)]
        fields.push(response.rect);
    });
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new(("calibration-axis-fields", label)), fields);
    });
    if changed {
        input.adopt(axis);
    }
    if let Some(error) = &input.error {
        super::form_controls::error_details(ui, "lab.range_error", &error.to_string());
    }
    changed
}

fn fixed_recipe_controls(ui: &mut egui::Ui, config: &mut CalibrationConfig) -> bool {
    let swept = axis_parameters().map(|parameter| config.parameter_swept(parameter));
    let mode = config.fixed_recipe.mode;
    let recipe = &mut config.fixed_recipe;
    let mut changed = false;
    super::form_controls::section(ui, "lab.fixed");
    for (index, label, value, suffix, used) in [
        (
            0,
            "lab.axis.speed",
            &mut recipe.speed_mm_min,
            " mm/min",
            true,
        ),
        (1, "lab.axis.power", &mut recipe.power_percent, " %", true),
        (
            3,
            "lab.axis.interval",
            &mut recipe.interval_mm,
            " mm",
            mode != ProcessMode::Line,
        ),
        (
            4,
            "lab.axis.angle",
            &mut recipe.angle_degrees,
            "°",
            mode == ProcessMode::Fill,
        ),
        (
            5,
            "lab.axis.overscan",
            &mut recipe.overscan_mm,
            " mm",
            mode != ProcessMode::Line,
        ),
    ] {
        changed |= ui
            .add_enabled_ui(used && !swept[index], |ui| {
                setting_row(
                    ui,
                    tr(ui.ctx(), label),
                    crate::app::numeric_stepper::DragValue::new(value)
                        .suffix(suffix)
                        .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                        .clamp_existing_to_range(false),
                )
            })
            .inner
            .on_disabled_hover_text(tr(
                ui.ctx(),
                if swept[index] {
                    "lab.fixed_swept"
                } else {
                    "lab.fixed_unused"
                },
            ))
            .changed();
    }
    changed |= ui
        .add_enabled_ui(!swept[2], |ui| {
            setting_row(
                ui,
                tr(ui.ctx(), "lab.axis.passes"),
                crate::app::numeric_stepper::DragValue::new(&mut recipe.passes).range(1..=1_000),
            )
        })
        .inner
        .on_disabled_hover_text(tr(ui.ctx(), "lab.fixed_swept"))
        .changed();
    if recipe.mode == ProcessMode::Image && config.kind != CalibrationKind::Dither {
        let algorithms = [
            calibration::DitherAlgorithm::None,
            calibration::DitherAlgorithm::Threshold,
            calibration::DitherAlgorithm::Ordered,
            calibration::DitherAlgorithm::FloydSteinberg,
            calibration::DitherAlgorithm::Atkinson,
            calibration::DitherAlgorithm::Stucki,
        ];
        ui.horizontal(|ui| {
            let column = caption_column(ui);
            super::form_controls::label_cell(ui, tr(ui.ctx(), "image.editor.dither_label"), column);
            let selected = algorithms
                .iter()
                .position(|value| *value == recipe.dither)
                .unwrap();
            egui::ComboBox::from_id_salt("calibration-fixed-dither")
                .width(ui.available_width().max(80.))
                .selected_text(tr(ui.ctx(), sweep_inputs::algorithm_key(selected)))
                .show_ui(ui, |ui| {
                    for (index, algorithm) in algorithms.iter().enumerate() {
                        changed |= ui
                            .selectable_value(
                                &mut recipe.dither,
                                *algorithm,
                                tr(ui.ctx(), sweep_inputs::algorithm_key(index)),
                            )
                            .changed();
                    }
                });
        });
    }
    if recipe.mode == ProcessMode::Fill {
        changed |= ui
            .checkbox(&mut recipe.bidirectional, tr(ui.ctx(), "lab.bidirectional"))
            .changed();
        changed |= ui
            .checkbox(&mut recipe.cross_hatch, tr(ui.ctx(), "lab.cross_hatch"))
            .changed();
    }
    changed
}

fn layout_controls(
    ui: &mut egui::Ui,
    config: &mut CalibrationConfig,
    margin: &mut f64,
    page_size: &mut [f64; 2],
) -> bool {
    let mut changed = false;
    super::form_controls::section(ui, "lab.layout");
    let [page_width, page_height] = page_size;
    for (label, value) in [
        ("variable.page_width", page_width),
        ("variable.page_height", page_height),
    ] {
        changed |= setting_row(
            ui,
            tr(ui.ctx(), label),
            crate::app::numeric_stepper::DragValue::new(value)
                .suffix(" mm")
                .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                .clamp_existing_to_range(false),
        )
        .changed();
    }
    for (label, value) in [
        ("lab.sample_size", &mut config.sample_size_mm),
        ("lab.gap", &mut config.gap_mm),
        ("lab.label_height", &mut config.label_height_mm),
        ("lab.thickness", &mut config.material_thickness_mm),
        ("lab.measured_kerf", &mut config.measured_kerf_mm),
        ("lab.margin", margin),
    ] {
        changed |= setting_row(
            ui,
            tr(ui.ctx(), label),
            crate::app::numeric_stepper::DragValue::new(value)
                .suffix(" mm")
                .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                .clamp_existing_to_range(false),
        )
        .changed();
    }
    changed |= ui
        .checkbox(&mut config.headers, tr(ui.ctx(), "lab.headers"))
        .changed();
    let grid_allowed = config.grid_allowed();
    changed |= ui
        .add_enabled_ui(grid_allowed || config.grid_lines, |ui| {
            ui.checkbox(&mut config.grid_lines, tr(ui.ctx(), "lab.grid_lines"))
        })
        .inner
        .on_disabled_hover_text(tr(ui.ctx(), "lab.grid_unavailable"))
        .changed();
    ui.horizontal(|ui| {
        let column = caption_column(ui);
        super::form_controls::label_cell(ui, tr(ui.ctx(), "lab.output.language"), column);
        egui::ComboBox::from_id_salt("calibration-output-language")
            .width(ui.available_width().max(80.))
            .selected_text(tr(
                ui.ctx(),
                if config.output_language.is_english() {
                    "lab.output.english"
                } else {
                    "lab.output.italian"
                },
            ))
            .show_ui(ui, |ui| {
                for (value, key) in [
                    (calibration::OutputLanguage::English, "lab.output.english"),
                    (calibration::OutputLanguage::Italian, "lab.output.italian"),
                ] {
                    changed |= ui
                        .selectable_value(&mut config.output_language, value, tr(ui.ctx(), key))
                        .changed();
                }
            });
    });
    super::form_controls::section(ui, "lab.annotation_recipe");
    let mut recipe = config.annotation_recipe();
    let before = recipe;
    for (key, value, suffix) in [
        ("lab.label_speed", &mut recipe.speed_mm_min, " mm/min"),
        ("lab.label_power", &mut recipe.power_percent, " %"),
    ] {
        setting_row(
            ui,
            tr(ui.ctx(), key),
            crate::app::numeric_stepper::DragValue::new(value)
                .suffix(suffix)
                .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                .clamp_existing_to_range(false),
        );
    }
    if recipe != before {
        config.annotation_recipe = Some(recipe);
        changed = true;
    }
    changed
}

fn preview_header(ui: &mut egui::Ui, editor: &mut CalibrationEditor) {
    ui.horizontal(|ui| {
        ui.heading(tr(ui.ctx(), "lab.preview"));
        if let Some(preview) = &editor.preview {
            if preview.pages.len() > 1 {
                // UI page numbers are one-based; stored indices stay zero-based.
                let mut page = editor.selected_page + 1;
                if super::form_controls::numeric_field(
                    ui,
                    crate::app::numeric_stepper::DragValue::new(&mut page)
                        .range(1..=preview.pages.len())
                        .prefix(tr(ui.ctx(), "lab.page")),
                    120.,
                )
                .changed()
                {
                    editor.selected_page = page - 1;
                }
            }
        }
    });
}

/// Display-only bounds include labels and grid; generated coordinates stay intact.
fn preview_artwork_bounds(
    preview: &GeneratedCalibration,
    selected_page: usize,
) -> Option<kurbo::Rect> {
    let page = preview.pages.get(selected_page)?;
    let mut bounds: Option<kurbo::Rect> = None;
    for cell in preview
        .cells
        .iter()
        .filter(|cell| cell.page == selected_page)
    {
        let rect = kurbo::Rect::new(
            cell.origin_mm[0],
            cell.origin_mm[1],
            cell.origin_mm[0] + cell.size_mm[0],
            cell.origin_mm[1] + cell.size_mm[1],
        );
        bounds = Some(bounds.map_or(rect, |current| current.union(rect)));
    }
    for path in page
        .header_paths
        .iter()
        .chain(&page.grid_paths)
        .filter(|path| !path.elements().is_empty())
    {
        let rect = path.bounding_box();
        bounds = Some(bounds.map_or(rect, |current| current.union(rect)));
    }
    bounds
}

fn paint_preview(
    painter: &egui::Painter,
    rect: Rect,
    preview: Option<&GeneratedCalibration>,
    selected_page: usize,
    rasters: &raster_preview::RasterPreviewSet,
    textures: &mut raster_preview::RasterTextureCache,
    generation: u64,
) {
    painter.rect_filled(rect, 3.0, Color32::from_gray(245));
    let Some(preview) = preview else {
        return;
    };
    let Some(page) = preview.pages.get(selected_page) else {
        return;
    };
    let bounds = preview_artwork_bounds(preview, selected_page)
        .unwrap_or_else(|| kurbo::Rect::new(0., 0., page.size_mm[0], page.size_mm[1]));
    let scale = ((rect.width() - 40.) / bounds.width().max(0.001) as f32)
        .min((rect.height() - 40.) / bounds.height().max(0.001) as f32)
        .max(0.001);
    let display_size = Vec2::new(
        bounds.width() as f32 * scale,
        bounds.height() as f32 * scale,
    );
    let display_rect = Rect::from_center_size(rect.center(), display_size);
    painter.rect_filled(rect.shrink(1.), 0., Color32::WHITE);
    let painter = &painter.with_clip_rect(rect);
    let map = |x: f64, y: f64| {
        Pos2::new(
            display_rect.left() + (x - bounds.x0) as f32 * scale,
            display_rect.top() + (y - bounds.y0) as f32 * scale,
        )
    };
    for cell in preview
        .cells
        .iter()
        .filter(|cell| cell.page == selected_page)
    {
        match &cell.artwork {
            CalibrationArtwork::Vector(paths) => {
                for path in paths {
                    paint_path(
                        painter,
                        path,
                        cell.origin_mm,
                        &map,
                        Color32::from_rgb(cell.color[0], cell.color[1], cell.color[2]),
                    );
                }
            }
            CalibrationArtwork::Raster { .. } => {}
        }
    }
    for raster in rasters.for_page(selected_page) {
        let texture = textures.texture(painter.ctx(), generation, raster);
        let cell_rect = Rect::from_min_size(
            map(raster.origin_mm[0], raster.origin_mm[1]),
            Vec2::new(
                raster.size_mm[0] as f32 * scale,
                raster.size_mm[1] as f32 * scale,
            ),
        );
        painter.image(
            texture.id(),
            cell_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
            Color32::WHITE,
        );
    }
    for path in page.header_paths.iter().chain(&page.grid_paths) {
        paint_path(painter, path, [0.0, 0.0], &map, Color32::DARK_GRAY);
    }
}

fn paint_path(
    painter: &egui::Painter,
    path: &kurbo::BezPath,
    offset: [f64; 2],
    map: &impl Fn(f64, f64) -> Pos2,
    color: Color32,
) {
    let mut start = None;
    let mut current = None;
    kurbo::flatten(
        path.elements().iter().copied(),
        0.15,
        |element| match element {
            PathEl::MoveTo(point) => {
                current = Some(point);
                start = Some(point);
            }
            PathEl::LineTo(point) => {
                if let Some(previous) = current {
                    painter.line_segment(
                        [
                            map(previous.x + offset[0], previous.y + offset[1]),
                            map(point.x + offset[0], point.y + offset[1]),
                        ],
                        Stroke::new(1.0, color),
                    );
                }
                current = Some(point);
            }
            PathEl::ClosePath => {
                if let (Some(previous), Some(first)) = (current, start) {
                    painter.line_segment(
                        [
                            map(previous.x + offset[0], previous.y + offset[1]),
                            map(first.x + offset[0], first.y + offset[1]),
                        ],
                        Stroke::new(1.0, color),
                    );
                }
            }
            _ => unreachable!("kurbo flatten emits only move, line and close elements"),
        },
    );
}

fn kind_name(kind: CalibrationKind) -> &'static str {
    match kind {
        CalibrationKind::Engrave => "lab.kind.engrave",
        CalibrationKind::Cut => "lab.kind.cut",
        CalibrationKind::Score => "lab.kind.score",
        CalibrationKind::Interval => "lab.kind.interval",
        CalibrationKind::Kerf => "lab.kind.kerf",
        CalibrationKind::Fit => "lab.kind.fit",
        CalibrationKind::Detail => "lab.kind.detail",
        CalibrationKind::Dimensions => "lab.kind.dimensions",
        CalibrationKind::Repeatability => "lab.kind.repeatability",
        CalibrationKind::Uniformity => "lab.kind.uniformity",
        CalibrationKind::ManualFocus => "lab.kind.manual_focus",
        CalibrationKind::ScanAlignment => "lab.kind.scan_alignment",
        CalibrationKind::Overscan => "lab.kind.overscan",
        CalibrationKind::Passes => "lab.kind.passes",
        CalibrationKind::CutTaper => "lab.kind.cut_taper",
        CalibrationKind::FillAngle => "lab.kind.fill_angle",
        CalibrationKind::Grayscale => "lab.kind.grayscale",
        CalibrationKind::Dither => "lab.kind.dither",
        CalibrationKind::ImageInterval => "lab.kind.image_interval",
    }
}

fn invalid_error_key(detail: &str) -> &'static str {
    if detail.contains("fit the page") || detail.contains("page size") || detail.contains("margin")
    {
        "lab.error.layout"
    } else if detail.contains("axis")
        || detail.contains("axes")
        || detail.contains("sweep")
        || detail.contains("algorithm")
    {
        "lab.error.axes"
    } else {
        "lab.error.settings"
    }
}

fn allowed_axes(config: &CalibrationConfig, vertical: bool) -> Vec<AxisParameter> {
    let other = if vertical {
        Some(config.horizontal.parameter)
    } else {
        config.vertical.as_ref().map(|axis| axis.parameter)
    };
    axis_parameters()
        .into_iter()
        .filter(|parameter| config.axis_allowed(*parameter, vertical) && Some(*parameter) != other)
        .collect()
}

fn axis_parameters() -> [AxisParameter; 10] {
    [
        AxisParameter::Speed,
        AxisParameter::Power,
        AxisParameter::Passes,
        AxisParameter::Interval,
        AxisParameter::Angle,
        AxisParameter::Overscan,
        AxisParameter::Clearance,
        AxisParameter::FocusHeight,
        AxisParameter::Algorithm,
        AxisParameter::Position,
    ]
}
/// Display-only units; source values and sweep interpolation remain unchanged.
fn axis_suffix(value: AxisParameter) -> &'static str {
    match value {
        AxisParameter::Speed => " mm/min",
        AxisParameter::Power => " %",
        AxisParameter::Angle => "°",
        AxisParameter::Interval
        | AxisParameter::Overscan
        | AxisParameter::Clearance
        | AxisParameter::FocusHeight => " mm",
        AxisParameter::Passes | AxisParameter::Algorithm | AxisParameter::Position => "",
    }
}

fn axis_name(value: AxisParameter) -> &'static str {
    match value {
        AxisParameter::Speed => "lab.axis.speed",
        AxisParameter::Power => "lab.axis.power",
        AxisParameter::Passes => "lab.axis.passes",
        AxisParameter::Interval => "lab.axis.interval",
        AxisParameter::Angle => "lab.axis.angle",
        AxisParameter::Overscan => "lab.axis.overscan",
        AxisParameter::Clearance => "lab.axis.clearance",
        AxisParameter::FocusHeight => "lab.axis.focus_height",
        AxisParameter::Algorithm => "lab.axis.algorithm",
        AxisParameter::Position => "lab.axis.position",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::LanguagePreference;

    #[test]
    fn integrity_open_failure_is_bilingual_and_non_mutating() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            let before = studio.doc.clone();
            let revision = studio.revision;

            studio.restore_calibration_integrity_context(
                integrity_job::Context::Open { group_id: u64::MAX },
                "calibration manifest digest mismatch at cell 7".into(),
            );

            assert_eq!(
                studio.notice,
                studio.notice_text("calibration.integrity_open_failed")
            );
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert_eq!(studio.revision, revision);
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn replacement_localizes_generated_workspace_names_but_preserves_custom_names() {
        for custom in [false, true] {
            let mut doc = Document::default();
            let mut config = CalibrationConfig {
                vertical: None,
                ..CalibrationConfig::default()
            };
            let original = calibration::generate(
                &config,
                [400., 400.],
                8.,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            publish_proposal(&mut doc, &original, None).unwrap();
            let group = doc.groups[0].id;
            let job = doc.active_job;
            let page = doc.active_page;
            if custom {
                doc.jobs
                    .iter_mut()
                    .find(|record| record.id == job)
                    .unwrap()
                    .name = "Operator job".into();
                doc.pages
                    .iter_mut()
                    .find(|record| record.id == page)
                    .unwrap()
                    .name = "Operator page".into();
            }
            config.output_language = calibration::OutputLanguage::Italian;
            let next = calibration::generate(
                &config,
                [400., 400.],
                8.,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            publish_proposal(&mut doc, &next, Some(group)).unwrap();
            assert_eq!(
                doc.jobs
                    .iter()
                    .find(|record| record.id == job)
                    .unwrap()
                    .name,
                if custom {
                    "Operator job"
                } else {
                    "Provino materiale"
                }
            );
            assert_eq!(
                doc.pages
                    .iter()
                    .find(|record| record.id == page)
                    .unwrap()
                    .name,
                if custom {
                    "Operator page"
                } else {
                    "Provino materiale 1"
                }
            );
        }
    }

    #[test]
    fn family_axis_choices_exclude_only_existing_validator_restrictions_and_duplicates() {
        for kind in CalibrationKind::ALL {
            let mut config = CalibrationConfig::default();
            config.select_kind(kind);
            let horizontal = allowed_axes(&config, false);
            assert!(
                horizontal.contains(&config.horizontal.parameter),
                "{kind:?}"
            );
            for parameter in horizontal {
                assert!(config.axis_allowed(parameter, false));
                assert_ne!(
                    config.vertical.as_ref().map(|axis| axis.parameter),
                    Some(parameter)
                );
            }
            let vertical = allowed_axes(&config, true);
            assert!(!vertical.contains(&config.horizontal.parameter));
            if matches!(
                kind,
                CalibrationKind::ManualFocus | CalibrationKind::Interval
            ) {
                assert!(vertical.is_empty());
            }
            if kind.required_mode() == ProcessMode::Line {
                assert!(!allowed_axes(&config, false).contains(&AxisParameter::Interval));
            }
        }
    }

    #[test]
    fn processing_controls_and_layout_render_without_mutating_exact_disabled_values() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            set_locale(&ctx, locale);
            for kind in CalibrationKind::ALL {
                let mut config = CalibrationConfig::default();
                config.select_kind(kind);
                config.fixed_recipe.angle_degrees = 13.123456789;
                config.fixed_recipe.interval_mm = 0.123456789;
                let before = config.clone();
                let mut margin = 8.123456789;
                let mut page = [400.123456789, 400.987654321];
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(350.);
                        assert!(!fixed_recipe_controls(ui, &mut config));
                        assert!(!layout_controls(ui, &mut config, &mut margin, &mut page));
                    });
                });
                assert_eq!(config, before);
                assert_eq!(margin, 8.123456789);
                assert_eq!(page, [400.123456789, 400.987654321]);
            }
        }
    }

    #[test]
    fn annotations_process_first_and_replacement_names_remain_stable_with_exact_undo() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let before = studio.doc.clone();
        let config = CalibrationConfig {
            output_language: calibration::OutputLanguage::Italian,
            horizontal: Sweep::explicit(AxisParameter::Power, vec![10.123456789, 20.987654321])
                .unwrap(),
            vertical: None,
            ..CalibrationConfig::default()
        };
        let generated = calibration::generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        studio.apply_calibration_proposal(generated.clone(), None);
        assert!(studio.calibration_editor.is_none(), "{}", studio.notice);
        let publication = studio.doc.groups.last().unwrap().id;
        let job = studio.doc.active_job;
        let names = |doc: &Document| {
            doc.layers
                .iter()
                .filter(|layer| layer.job_id == job)
                .map(|layer| layer.name.clone())
                .collect::<Vec<_>>()
        };
        let initial_names = names(&studio.doc);
        assert_eq!(initial_names, vec!["Etichette provino", "Provini"]);
        let committed = studio.doc.clone();
        studio.apply_calibration_proposal(generated, Some(publication));
        assert_eq!(names(&studio.doc), initial_names);
        assert!(studio
            .doc
            .objects
            .iter()
            .any(|object| object.name == "Campione R1C2"));
        studio.doc.validate().unwrap();
        studio.undo_action();
        assert_eq!(studio.doc, committed);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn localized_output_requires_explicit_version_upgrade_and_survives_reopen() {
        let mut doc = Document::default();
        let config = CalibrationConfig {
            output_language: calibration::OutputLanguage::Italian,
            ..CalibrationConfig::default()
        };
        let generated = calibration::generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut doc, &generated, None).unwrap();
        let mut old = doc.clone();
        old.version = 19;
        assert!(old.validate().unwrap_err().contains("version 20"));
        let encoded = serde_json::to_vec(&doc).unwrap();
        let reopened: Document = serde_json::from_slice(&encoded).unwrap();
        reopened.validate().unwrap();
        assert_eq!(doc, reopened);
        let GeneratorSource::Calibration(stored) = doc.groups[0].source.as_ref().unwrap();
        let editor = CalibrationEditor::from_stored([400., 400.], doc.groups[0].id, stored);
        assert_eq!(
            editor.config.output_language,
            calibration::OutputLanguage::Italian
        );
        assert_eq!(editor.generation, 1);
    }

    #[test]
    fn generation_errors_have_actionable_localized_summary_and_retain_detail() {
        assert_eq!(
            invalid_error_key("a sample including headers and overscan does not fit the page"),
            "lab.error.layout"
        );
        assert_eq!(
            invalid_error_key("horizontal and vertical axes must use different parameters"),
            "lab.error.axes"
        );
        assert_eq!(
            invalid_error_key("invalid sample size"),
            "lab.error.settings"
        );
    }

    #[test]
    fn creation_feedback_selects_complete_sample_and_page_grammar() {
        use super::super::localization::UiLocale;

        assert_eq!(calibration_created_notice_key(1, 1), "lab.created_one_one");
        assert_eq!(calibration_created_notice_key(1, 2), "lab.created_one_many");
        assert_eq!(calibration_created_notice_key(2, 1), "lab.created_many_one");
        assert_eq!(
            calibration_created_notice_key(2, 2),
            "lab.created_many_many"
        );
        assert_eq!(
            calibration_created_notice(UiLocale::English, 1, 1),
            "Created 1 sample on 1 page"
        );
        assert_eq!(
            calibration_created_notice(UiLocale::Italian, 3, 2),
            "Creati 3 campioni su 2 pagine"
        );
    }

    #[test]
    fn preview_summary_uses_configured_display_decimals_without_rounding_output() {
        let ctx = egui::Context::default();
        let mut preview = calibration::generate(
            &CalibrationConfig::default(),
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        preview.footprint_mm = [123.456_789, 45.678_912];
        let before = preview.clone();

        ctx.data_mut(|data| data.insert_temp(egui::Id::new("sparkline-decimal-places"), 3_usize));
        let three_decimals = calibration_preview_summary(&ctx, &preview);
        assert!(three_decimals.contains("123.457 × 45.679 mm"));

        ctx.data_mut(|data| data.insert_temp(egui::Id::new("sparkline-decimal-places"), 0_usize));
        let zero_decimals = calibration_preview_summary(&ctx, &preview);
        assert!(zero_decimals.contains("123 × 46 mm"));
        assert_eq!(preview, before);
    }

    #[test]
    fn feedback_is_attached_to_preview_and_bounded_in_every_tab_and_error_state() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut editor = CalibrationEditor::new([400., 400.]);
                if let Some(job) = editor.job.take() {
                    job.cancel();
                }
                let config = editor.config.clone();
                let generation = editor.generation;
                for page in 0..3 {
                    editor.settings_page = page;
                    for failed in [false, true] {
                        editor.worker_failed = failed;
                        for _ in 0..3 {
                            let _ = ctx.run(
                                egui::RawInput {
                                    screen_rect: Some(Rect::from_min_size(
                                        Pos2::ZERO,
                                        Vec2::new(1710., 1017.),
                                    )),
                                    ..Default::default()
                                },
                                |ctx| {
                                    editor.show(ctx, &mut Preferences::default());
                                },
                            );
                        }
                        let get = |key| {
                            ctx.data_mut(|d| d.get_temp::<Rect>(egui::Id::new(key)))
                                .unwrap()
                        };
                        let canvas = get("calibration-preview-rect");
                        let feedback = get("calibration-feedback-rect");
                        let modal = get("calibration-rendered-bounds");
                        assert!((feedback.left() - canvas.left()).abs() < 1.);
                        assert!(feedback.top() >= canvas.bottom());
                        assert!(feedback.top() - canvas.bottom() <= 12.);
                        assert!(feedback.bottom() < modal.bottom() - 44.);
                        assert!(canvas.right() <= modal.right() - 12.);
                        assert_eq!(editor.config, config);
                        assert_eq!(editor.generation, generation);
                    }
                }
            }
        }
    }

    #[test]
    fn completed_generation_is_not_reported_as_disconnected_failure() {
        let mut editor = CalibrationEditor::new([400., 400.]);
        if let Some(job) = editor.job.take() {
            job.cancel();
        }
        let preview = calibration::generate(
            &editor.config,
            [400., 400.],
            editor.margin_mm,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(JobMessage::Finished(Box::new(Ok((
            preview.clone(),
            raster_preview::RasterPreviewSet::default(),
        )))))
        .unwrap();
        drop(tx);
        editor.job = Some(CalibrationJob {
            generation: editor.generation,
            cancel: Arc::new(AtomicBool::new(false)),
            raster_cancel: crate::image_tools::CancellationToken::default(),
            rx,
        });
        editor.poll(&egui::Context::default());
        assert_eq!(editor.preview, Some(preview));
        assert!(!editor.worker_failed);
        assert!(editor.job.is_none());
    }

    #[test]
    fn disconnected_generation_reaches_terminal_state_without_retry() {
        let mut editor = CalibrationEditor::new([400., 400.]);
        if let Some(job) = editor.job.take() {
            job.cancel();
        }
        let (tx, rx) = mpsc::channel();
        drop(tx);
        editor.job = Some(CalibrationJob {
            generation: editor.generation,
            cancel: Arc::new(AtomicBool::new(false)),
            raster_cancel: crate::image_tools::CancellationToken::default(),
            rx,
        });
        let ctx = egui::Context::default();
        editor.poll(&ctx);
        assert!(editor.job.is_none());
        assert!(editor.worker_failed);
        assert!(editor.preview.is_none());
        editor.poll(&ctx);
        assert!(editor.job.is_none());
    }

    #[test]
    fn settings_tabs_preserve_configuration_and_generation_in_both_languages() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut editor = CalibrationEditor::new([400., 400.]);
                if let Some(job) = editor.job.take() {
                    job.cancel();
                }
                editor.preview = Some(
                    calibration::generate(
                        &editor.config,
                        [400., 400.],
                        editor.margin_mm,
                        &AtomicBool::new(false),
                        |_, _| {},
                    )
                    .unwrap(),
                );
                let before = editor.config.clone();
                let generation = editor.generation;
                let mut preferences = Preferences::default();
                for page in [0, 1, 2, 0] {
                    editor.settings_page = page;
                    for _ in 0..3 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(
                                    Pos2::ZERO,
                                    Vec2::new(1710., 1017.),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                editor.show(ctx, &mut preferences);
                            },
                        );
                    }
                    assert_eq!(editor.config, before);
                    assert_eq!(editor.generation, generation);
                    assert!(editor.job.is_none());
                }
            }
        }
    }

    #[test]
    fn sweep_forms_align_and_preserve_nonuniform_precise_values_when_rendered() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut axis = Sweep {
                    parameter: AxisParameter::Power,
                    values: vec![10.123456789, 42.987654321, 99.123456789],
                };
                let before = axis.clone();
                let mut range = sweep_inputs::RangeInput::from_axis(&axis);
                for _ in 0..3 {
                    let _ = ctx.run(egui::RawInput::default(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(340.);
                            assert!(!edit_axis(
                                ui,
                                "lab.columns",
                                &mut axis,
                                &mut range,
                                &axis_parameters()
                            ));
                        });
                    });
                }
                assert_eq!(axis, before);
                let fields: Vec<Rect> = ctx
                    .data_mut(|data| {
                        data.get_temp(egui::Id::new(("calibration-axis-fields", "lab.columns")))
                    })
                    .unwrap();
                assert_eq!(fields.len(), 3);
                for pair in fields.windows(2) {
                    assert!((pair[0].left() - pair[1].left()).abs() < 0.1);
                    assert!((pair[0].right() - pair[1].right()).abs() < 0.1);
                    assert!(pair[0].bottom() <= pair[1].top());
                }
            }
        }
    }

    #[test]
    fn preview_fit_contains_every_sample_header_and_grid_without_empty_page() {
        let config = CalibrationConfig::default();
        let preview = calibration::generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let before = preview.clone();
        let bounds = preview_artwork_bounds(&preview, 0).unwrap();
        assert!(bounds.width() < 250. && bounds.height() < 200.);
        for cell in &preview.cells {
            assert!(bounds.contains((cell.origin_mm[0], cell.origin_mm[1])));
            assert!(bounds.x1 >= cell.origin_mm[0] + cell.size_mm[0]);
            assert!(bounds.y1 >= cell.origin_mm[1] + cell.size_mm[1]);
        }
        for path in preview.pages[0]
            .header_paths
            .iter()
            .chain(&preview.pages[0].grid_paths)
        {
            let b = path.bounding_box();
            assert_eq!(bounds.union(b), bounds);
        }
        assert_eq!(preview, before);
        assert!(preview_artwork_bounds(&preview, usize::MAX).is_none());
    }

    #[test]
    fn editor_starts_with_legacy_ready_defaults() {
        let editor = CalibrationEditor::new([400.0, 400.0]);
        assert_eq!(
            editor.config.horizontal.values,
            (1..=10).map(|v| v as f64 * 10.0).collect::<Vec<_>>()
        );
        assert_eq!(
            editor.config.vertical.as_ref().unwrap().values.first(),
            Some(&250.0)
        );
        assert_eq!(
            editor.config.vertical.as_ref().unwrap().values.last(),
            Some(&2_000.0)
        );
    }

    #[test]
    fn replacing_generation_cancels_previous_worker() {
        let mut editor = CalibrationEditor::new([400.0, 400.0]);
        let old = Arc::clone(&editor.job.as_ref().unwrap().cancel);
        let old_raster = editor.job.as_ref().unwrap().raster_cancel.clone();
        editor.changed();
        assert!(old.load(Ordering::Relaxed));
        assert!(old_raster.is_cancelled());
        assert_eq!(editor.generation, 1);
    }

    #[test]
    fn publication_is_one_history_step_with_one_shared_sample_layer() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let before = studio.doc.clone();
        let proposal = calibration::generate(
            &CalibrationConfig::default(),
            studio.doc.page_size(),
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        studio.apply_calibration_proposal(proposal, None);
        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(studio.doc.groups.len(), 1);
        let GeneratorSource::Calibration(source) = studio.doc.groups[0].source.as_ref().unwrap();
        assert_eq!(source.config.horizontal.values.len(), 10);
        assert_eq!(source.config.vertical.as_ref().unwrap().values.len(), 8);
        assert_eq!(studio.doc.layers.len(), 3); // original + shared samples + labels
        let first_layer = studio
            .doc
            .layers
            .iter()
            .find(|layer| layer.name == "Samples")
            .unwrap();
        assert_eq!(first_layer.speed_mm_min, 250.0);
        assert_eq!(first_layer.power_percent, 10.0);
        let sample_ids = studio
            .doc
            .objects
            .iter()
            .filter(|object| object.name.starts_with("Sample "))
            .map(|object| object.layer_id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(sample_ids.len(), 1);
        assert_eq!(
            sample_ids,
            std::collections::HashSet::from([first_layer.id])
        );
        let exact = source
            .recipe_for_cell("R1C1")
            .unwrap()
            .processing_program()
            .unwrap();
        assert_eq!(first_layer.program.primary(), exact.primary());
        assert_eq!(first_layer.program.global_passes(), exact.global_passes());
        studio.history.undo(&mut studio.doc);
        assert_eq!(studio.doc, before);
        studio.history.redo(&mut studio.doc);
        assert_eq!(studio.doc.groups.len(), 1);
    }

    #[test]
    fn compact_publication_shares_the_sample_layer_across_pages() {
        let mut document = Document::default();
        let proposal = calibration::generate(
            &CalibrationConfig::default(),
            [80.0, 80.0],
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert!(proposal.pages.len() > 1);
        let page_count = proposal.pages.len();
        publish_proposal(&mut document, &proposal, None).unwrap();
        let samples = document
            .layers
            .iter()
            .find(|layer| layer.name == "Samples")
            .unwrap();
        let sample_objects = document
            .objects
            .iter()
            .filter(|object| object.name.starts_with("Sample "))
            .collect::<Vec<_>>();
        assert_eq!(sample_objects.len(), proposal.cells.len());
        assert!(sample_objects
            .iter()
            .all(|object| object.layer_id == samples.id));
        let sample_pages = sample_objects
            .iter()
            .map(|object| object.location.page_id().unwrap())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(sample_pages.len(), page_count);
    }

    #[test]
    fn compact_publication_uses_canonical_palette_and_artwork_colors_in_both_languages() {
        for language in [
            calibration::OutputLanguage::English,
            calibration::OutputLanguage::Italian,
        ] {
            let mut document = Document::default();
            let proposal = calibration::generate(
                &CalibrationConfig {
                    output_language: language,
                    ..CalibrationConfig::default()
                },
                document.page_size(),
                8.0,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            publish_proposal(&mut document, &proposal, None).unwrap();
            let samples = document
                .active_job_layers()
                .find(|layer| layer.palette_key == Some(PaletteKey::Blue))
                .unwrap();
            let labels = document
                .active_job_layers()
                .find(|layer| layer.palette_key == Some(PaletteKey::Gray))
                .unwrap();
            assert_eq!(samples.color, PaletteKey::Blue.display_rgb());
            assert_eq!(labels.color, PaletteKey::Gray.display_rgb());
            assert_eq!(samples.name, language.text("lab.output.samples"));
            assert_eq!(labels.name, language.text("lab.output.annotations"));
            for group in document.groups.iter().filter(|group| {
                group.location.page_id().is_some_and(|page| {
                    document.pages.iter().any(|candidate| {
                        candidate.id == page && candidate.job_id == document.active_job
                    })
                })
            }) {
                let GeneratorSource::Calibration(stored) = group.source.as_ref().unwrap();
                let roles = &stored
                    .publication
                    .as_ref()
                    .unwrap()
                    .integrity
                    .as_ref()
                    .unwrap()
                    .members;
                for (&id, role) in group.member_ids.iter().zip(roles) {
                    let object = document
                        .objects
                        .iter()
                        .find(|object| object.id == id)
                        .unwrap();
                    if role.role.starts_with("sample:") {
                        assert_eq!(object.layer_id, samples.id);
                        assert_eq!(object.color, PaletteKey::Blue.display_rgb());
                        if object.fill.is_some() {
                            assert_eq!(object.fill, Some(PaletteKey::Blue.display_rgb()));
                        }
                    } else {
                        assert_eq!(role.role, "annotations");
                        assert_eq!(object.layer_id, labels.id);
                        assert_eq!(object.color, PaletteKey::Gray.display_rgb());
                    }
                }
            }
        }
    }

    #[test]
    fn compact_publication_without_annotations_does_not_leave_an_empty_gray_layer() {
        let mut document = Document::default();
        let proposal = calibration::generate(
            &CalibrationConfig {
                headers: false,
                grid_lines: false,
                ..CalibrationConfig::default()
            },
            document.page_size(),
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert!(proposal
            .pages
            .iter()
            .all(|page| page.header_paths.is_empty() && page.grid_paths.is_empty()));
        publish_proposal(&mut document, &proposal, None).unwrap();
        assert!(document
            .active_job_layers()
            .any(|layer| layer.palette_key == Some(PaletteKey::Blue)));
        assert!(!document
            .active_job_layers()
            .any(|layer| layer.palette_key == Some(PaletteKey::Gray)));
    }

    #[test]
    fn replacement_refuses_foreign_labels_artwork_without_mutating_document() {
        let mut document = Document::default();
        let proposal = calibration::generate(
            &CalibrationConfig::default(),
            document.page_size(),
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut document, &proposal, None).unwrap();
        let group = document.groups[0].id;
        let gray = document
            .active_job_layers()
            .find(|layer| layer.palette_key == Some(PaletteKey::Gray))
            .unwrap()
            .id;
        let foreign = document.add(
            "Operator artwork",
            Geometry::Rectangle,
            [1.0, 1.0],
            [2.0, 2.0],
        );
        document
            .objects
            .iter_mut()
            .find(|object| object.id == foreign)
            .unwrap()
            .layer_id = gray;
        document.validate().unwrap();
        let before = document.clone();
        let error = publish_proposal(&mut document, &proposal, Some(group)).unwrap_err();
        assert!(error.contains("used outside this test"));
        assert_eq!(document, before);
    }

    #[test]
    fn calibration_fit_changes_only_after_successful_current_adoption() {
        let context = egui::Context::default();
        let proposal = calibration::generate(
            &CalibrationConfig::default(),
            [400.0, 400.0],
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();

        let mut success = Studio::initialize(&context, false, None);
        success.fit = false;
        success.apply_calibration_proposal(proposal.clone(), None);
        assert!(success.fit);

        let mut failed = Studio::initialize(&context, false, None);
        failed.fit = false;
        let mut invalid = proposal.clone();
        invalid.stored.schema_version = u32::MAX;
        failed.apply_calibration_proposal(invalid, None);
        assert!(!failed.fit);

        let mut stale = Studio::initialize(&context, false, None);
        stale.fit = false;
        let mut editor = CalibrationEditor::new(stale.doc.page_size());
        editor.source_revision = stale.revision + 1;
        stale.apply_reviewed_calibration(editor, proposal);
        assert!(!stale.fit);
    }

    #[test]
    fn default_publication_prepares_a_complete_plan() {
        for page_size in [[300.0, 220.0], [400.0, 400.0]] {
            let mut document = Document::default();
            document.set_page_size(page_size).unwrap();
            let proposal = calibration::generate(
                &CalibrationConfig::default(),
                document.page_size(),
                8.0,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            publish_proposal(&mut document, &proposal, None).unwrap();
            if let Err(error) =
                crate::processing::prepare(&document, &AtomicBool::new(false), |_, _| {})
            {
                for object in document.objects.clone() {
                    let mut isolated = document.clone();
                    isolated
                        .objects
                        .retain(|candidate| candidate.id == object.id);
                    isolated.groups.clear();
                    for layer in &mut isolated.layers {
                        layer.enabled = layer.id == object.layer_id;
                    }
                    if let Err(object_error) =
                        crate::processing::prepare(&isolated, &AtomicBool::new(false), |_, _| {})
                    {
                        panic!(
                            "{error}; page {page_size:?}; failing object '{}' ({object_error})",
                            object.name
                        );
                    }
                }
                panic!("{error}; page {page_size:?}; failure requires multiple objects");
            }
        }
    }

    #[test]
    fn exact_lists_and_annotation_recipe_publish_reopen_and_save_without_sample_changes() {
        use crate::calibration::AnnotationRecipe;
        let mut doc = Document::default();
        let recipe = AnnotationRecipe {
            speed_mm_min: 2345.678912,
            power_percent: 7.123456789,
        };
        let config = CalibrationConfig {
            horizontal: Sweep::explicit(
                AxisParameter::Power,
                vec![10.123456789, 42.987654321, 99.123456789],
            )
            .unwrap(),
            vertical: Some(
                Sweep::explicit(AxisParameter::Speed, vec![251.123456789, 1000.987654321]).unwrap(),
            ),
            annotation_recipe: Some(recipe),
            ..CalibrationConfig::default()
        };
        let proposal = calibration::generate(
            &config,
            doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut doc, &proposal, None).unwrap();
        let layer = doc.layers.iter().find(|l| l.name == "Test labels").unwrap();
        assert_eq!(layer.speed_mm_min, recipe.speed_mm_min);
        assert_eq!(layer.power_percent, recipe.power_percent);
        let first = doc.layers.iter().find(|l| l.name == "Samples").unwrap();
        assert_eq!(first.speed_mm_min, 251.123456789);
        assert_eq!(first.power_percent, 10.123456789);
        let GeneratorSource::Calibration(stored) = doc.groups[0].source.as_ref().unwrap();
        let editor = CalibrationEditor::from_stored(doc.page_size(), doc.groups[0].id, stored);
        assert_eq!(editor.config, config);
        assert!(editor.sweep_inputs.explicit);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("calibration17.spark");
        crate::project_storage::save(&doc, &path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            crate::project_storage::load(&path, &AtomicBool::new(false))
                .unwrap()
                .document,
            doc
        );
        let mut old = doc.clone();
        old.version = 16;
        assert!(old.validate().unwrap_err().contains("version 17"));
    }

    #[test]
    fn failed_publication_keeps_exact_proposal_and_has_no_default_worker_to_overwrite_it() {
        let config = CalibrationConfig {
            horizontal: Sweep::explicit(AxisParameter::Power, vec![10., 42., 100.]).unwrap(),
            ..CalibrationConfig::default()
        };
        let proposal = calibration::generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let mut editor =
            editor_from_failed_proposal(proposal.clone(), Some(9), "publication refused".into());
        editor.poll(&egui::Context::default());
        assert_eq!(editor.preview, Some(proposal));
        assert_eq!(editor.config, config);
        assert!(editor.job.is_none());
        assert_eq!(
            editor.publication_error.as_deref(),
            Some("publication refused")
        );
        assert_eq!(editor.replace_group, Some(9));
    }

    #[test]
    fn malformed_present_preset_is_rejected_before_adopting_or_building_list_inputs() {
        let mut preferences = Preferences::default();
        let config = CalibrationConfig {
            horizontal: Sweep {
                parameter: AxisParameter::Power,
                values: vec![],
            },
            ..CalibrationConfig::default()
        };
        preferences
            .save_preset(calibration::PRESET_NAMESPACE, "Invalid", &config)
            .unwrap();
        let before = preferences.clone();
        assert!(
            load_calibration_preset(&preferences, calibration::PRESET_NAMESPACE, "Invalid")
                .is_err()
        );
        assert_eq!(preferences, before);
    }

    #[test]
    fn invalid_proposal_does_not_partially_mutate_document() {
        let mut document = Document::default();
        let before = document.clone();
        let mut proposal = calibration::generate(
            &CalibrationConfig::default(),
            document.page_size(),
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        proposal.stored.schema_version = 99;
        assert!(publish_proposal(&mut document, &proposal, None).is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn persisted_group_reopens_the_same_configuration_and_results() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let mut proposal = calibration::generate(
            &CalibrationConfig::default(),
            studio.doc.page_size(),
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        proposal.stored.results.push(calibration::ManualResult {
            cell_id: "R1C1".into(),
            status: calibration::ResultStatus::Accepted,
            notes: "Clean".into(),
            kerf: None,
        });
        studio.apply_calibration_proposal(proposal, None);
        studio.open_calibration_editor();
        studio.wait_calibration_integrity_for_test(&context);
        let editor = studio.calibration_editor.as_ref().unwrap();
        assert_eq!(editor.config.horizontal.values.len(), 10);
        assert_eq!(
            editor.results[0].status,
            calibration::ResultStatus::Accepted
        );
        assert_eq!(editor.replace_group, Some(studio.doc.groups[0].id));
    }

    #[test]
    fn dither_recipe_reaches_persisted_image_processing_metadata_once() {
        let config = CalibrationConfig {
            kind: CalibrationKind::Dither,
            horizontal: Sweep::explicit(AxisParameter::Algorithm, vec![3.0]).unwrap(),
            vertical: None,
            fixed_recipe: calibration::Recipe {
                mode: ProcessMode::Image,
                ..calibration::Recipe::default()
            },
            ..CalibrationConfig::default()
        };
        let proposal = calibration::generate(
            &config,
            [200.0, 100.0],
            5.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let mut document = Document::default();
        publish_proposal(&mut document, &proposal, None).unwrap();
        let source = document.objects[0].content_source.as_ref().unwrap();
        let ContentSource::Image(source) = source else {
            panic!("dither coupon must retain image settings")
        };
        assert_eq!(
            source.tone.dither,
            crate::image_tools::Dither::FloydSteinberg
        );
        let Geometry::Image { rgba, .. } = &document.objects[0].geometry else {
            panic!("dither coupon must retain original pixels")
        };
        assert!(Arc::ptr_eq(rgba, &source.original.rgba));
    }
    #[test]
    fn calibration_modal_stays_bounded_at_supported_window_sizes() {
        for size in [Vec2::new(1000.0, 700.0), Vec2::new(1280.0, 820.0)] {
            let context = egui::Context::default();
            let mut editor = CalibrationEditor::new([400.0, 400.0]);
            let mut prefs = Preferences::default();
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            for _ in 0..4 {
                let _ = context.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        editor.show(ctx, &mut prefs);
                    },
                );
            }
            let rendered: Rect = context
                .data_mut(|data| data.get_temp(egui::Id::new("calibration-rendered-bounds")))
                .unwrap();
            assert!(
                rendered.width() <= size.x && rendered.height() <= size.y,
                "modal {rendered:?} exceeds viewport {screen:?}"
            );
        }
    }
    #[test]
    fn page_layout_fields_preserve_exact_saved_values_and_drive_page_generation() {
        let ctx = egui::Context::default();
        let mut config = CalibrationConfig {
            sample_size_mm: 12.123456789,
            ..CalibrationConfig::default()
        };
        let before = config.clone();
        let mut margin = 7.123456789;
        let mut page = [123.123456789, 81.987654321];
        let original_page = page;
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(340.);
                    assert!(!layout_controls(ui, &mut config, &mut margin, &mut page));
                    assert!(!fixed_recipe_controls(ui, &mut config));
                });
            });
        }
        assert_eq!(config, before);
        assert_eq!(page, original_page);
        assert_eq!(margin, 7.123456789);
        let proposal =
            calibration::generate(&config, page, margin, &AtomicBool::new(false), |_, _| {})
                .unwrap();
        assert!(proposal.pages.iter().all(|p| p.size_mm == page));
        assert_eq!(proposal.margin_mm, margin);
        page[0] = f64::NAN;
        assert!(
            calibration::generate(&config, page, margin, &AtomicBool::new(false), |_, _| {})
                .is_err()
        );
    }

    #[test]
    fn invalid_range_survives_render_and_blocks_generation_until_repaired() {
        let ctx = egui::Context::default();
        let mut editor = CalibrationEditor::new([400., 400.]);
        editor.sweep_inputs.horizontal_range.minimum = -10.;
        editor
            .sweep_inputs
            .horizontal_range
            .adopt(&mut editor.config.horizontal);
        let valid = editor.config.clone();
        editor.changed();
        assert!(editor.job.is_none());
        assert!(editor.preview.is_none());
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!axis_controls(
                        ui,
                        &mut editor.config,
                        &mut editor.sweep_inputs
                    ));
                });
            });
        }
        assert_eq!(editor.config, valid);
        assert_eq!(editor.sweep_inputs.horizontal_range.minimum, -10.);
        assert!(editor.sweep_inputs.invalid(&editor.config));
        editor.sweep_inputs.horizontal_range.minimum = 10.123456789;
        editor
            .sweep_inputs
            .horizontal_range
            .adopt(&mut editor.config.horizontal);
        editor.changed();
        assert!(editor.job.is_some());
        assert_eq!(editor.config.horizontal.values[0], 10.123456789);
    }

    fn integrity_fixture() -> Document {
        let mut document = Document::default();
        let mut config = CalibrationConfig::default();
        config.horizontal.values.truncate(2);
        if let Some(vertical) = &mut config.vertical {
            vertical.values.truncate(2);
        }
        let proposal = calibration::generate(
            &config,
            document.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        publish_proposal(&mut document, &proposal, None).unwrap();
        document
    }

    #[test]
    fn stale_async_publication_is_cancelled_without_adoption() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let before = studio.doc.clone();
        let mut config = CalibrationConfig::default();
        config.horizontal.values.truncate(2);
        config.vertical = None;
        let proposal = calibration::generate(
            &config,
            studio.doc.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let mut editor = CalibrationEditor::new(studio.doc.page_size());
        editor.source_revision = studio.revision;
        studio.calibration_integrity_job = Some(integrity_job::IntegrityJob::apply(
            studio.doc.clone(),
            studio.revision,
            editor,
            proposal,
        ));
        studio.revision += 1;
        studio.poll_calibration_integrity(&context);
        assert!(studio.calibration_integrity_job.is_none());
        assert_eq!(studio.doc, before);
        assert!(studio
            .calibration_editor
            .as_ref()
            .unwrap()
            .publication_error
            .is_some());
    }

    #[test]
    fn calibration_integrity_admits_exact_and_copied_jobs_but_rejects_tampering() {
        let document = integrity_fixture();
        crate::processing::prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();

        let mut copied = document.clone();
        let source_job = copied.active_job;
        copied.copy_job(source_job, "Coupon copy").unwrap();
        crate::processing::prepare(&copied, &AtomicBool::new(false), |_, _| {}).unwrap();

        let mut moved = document.clone();
        moved.objects[0].origin[0] += 0.01;
        assert!(crate::processing::prepare(&moved, &AtomicBool::new(false), |_, _| {}).is_err());

        let mut recipe = document.clone();
        let layer = recipe.objects[0].layer_id;
        recipe
            .layers
            .iter_mut()
            .find(|candidate| candidate.id == layer)
            .unwrap()
            .update_primary_stage(|stage| stage.power_percent += 0.5)
            .unwrap();
        assert!(crate::processing::prepare(&recipe, &AtomicBool::new(false), |_, _| {}).is_err());

        let mut missing = document.clone();
        missing.groups[0].member_ids.pop();
        assert!(crate::processing::prepare(&missing, &AtomicBool::new(false), |_, _| {}).is_err());
    }

    #[test]
    fn legacy_publication_opens_as_data_but_is_refused_for_editing_and_processing() {
        let mut document = integrity_fixture();
        for group in &mut document.groups {
            let Some(GeneratorSource::Calibration(stored)) = &mut group.source else {
                continue;
            };
            stored.schema_version = 2;
            stored.publication.as_mut().unwrap().integrity = None;
        }
        document.validate().unwrap();
        assert!(ownership::resolve(&document, document.groups[0].id).is_err());
        assert!(crate::processing::prepare(&document, &AtomicBool::new(false), |_, _| {}).is_err());
    }

    #[test]
    fn result_metadata_update_preserves_integrity_and_processing_admission() {
        let mut document = integrity_fixture();
        let group = document.groups[0].id;
        let GeneratorSource::Calibration(stored) = document.groups[0].source.as_ref().unwrap();
        let expected = (**stored).clone();
        let result = calibration::ManualResult {
            cell_id: "R1C1".into(),
            status: calibration::ResultStatus::Accepted,
            notes: "Reviewed".into(),
            kerf: None,
        };
        results::record_result(&mut document, group, &expected, result).unwrap();
        crate::processing::prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap();
    }

    #[test]
    fn header_preset_control_loads_a_saved_test_and_keeps_escape_to_its_list() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        // Keep this test's preference writes out of the shared settings file.
        let directory = tempfile::tempdir().unwrap();
        studio.preferences_path = directory.path().join("preferences.json");
        let mut saved = CalibrationConfig {
            horizontal: Sweep::explicit(AxisParameter::Power, vec![15.123456789, 45.5, 90.])
                .unwrap(),
            sample_size_mm: 21.123456789,
            ..CalibrationConfig::default()
        };
        saved.fixed_recipe.interval_mm = 0.123456789;
        studio
            .preferences
            .save_preset(calibration::PRESET_NAMESPACE, "Saved", &saved)
            .unwrap();
        crate::app::preset_controls::assert_file_round_trip(
            &studio.preferences,
            calibration::PRESET_NAMESPACE,
            load_calibration_preset,
        );
        let archive = studio.preferences.clone();
        studio.open_calibration_editor();
        let document = studio.doc.clone();
        let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 900.))),
                    ..Default::default()
                },
                |ctx| studio.calibration_window(ctx),
            )
        };
        let settle = |studio: &mut Studio| {
            for _ in 0..3 {
                frame(studio, vec![]);
            }
            frame(studio, vec![])
        };
        let click = |studio: &mut Studio, at: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(studio, vec![egui::Event::PointerMoved(at), button(true)]);
            frame(studio, vec![button(false)]);
        };
        let texts = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|entry| match &entry.shape {
                    egui::Shape::Text(shape) => Some((
                        shape.galley.text().to_owned(),
                        shape.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let text_at = |output: &egui::FullOutput, wanted: &str| {
            texts(output)
                .into_iter()
                .rev()
                .find(|(text, _)| text == wanted)
                .unwrap_or_else(|| panic!("{wanted:?} is not shown"))
                .1
        };
        let escape = || {
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let language = studio.preferences.display.language;
        let label = |key| super::super::preset_controls::tr(language, key);
        let geometry = || {
            let selector: (egui::Id, Rect) = ctx
                .data(|data| {
                    data.get_temp(egui::Id::new((
                        "preset-menu-test",
                        calibration::PRESET_NAMESPACE,
                    )))
                })
                .expect("the header shows the single preset control");
            let dialog: Rect = ctx
                .data(|data| data.get_temp(egui::Id::new("calibration-rendered-bounds")))
                .unwrap();
            (selector.1, dialog)
        };

        settle(&mut studio);
        let (opener, dialog) = geometry();
        // In the header, flush with the right edge of the content, on every page.
        assert!(opener.top() < dialog.top() + 24., "{opener:?} {dialog:?}");
        assert!(
            (dialog.right() - opener.right() - 14.).abs() <= 2.,
            "{opener:?} {dialog:?}"
        );
        for page in [1, 2, 0] {
            studio.calibration_editor.as_mut().unwrap().settings_page = page;
            settle(&mut studio);
            assert_eq!(geometry().0, opener, "page {page}");
        }

        let generation = studio.calibration_editor.as_ref().unwrap().generation;
        click(&mut studio, opener.center());
        let output = settle(&mut studio);
        let list: Rect = ctx
            .data(|data| {
                data.get_temp(egui::Id::new((
                    "preset-menu-list-test",
                    calibration::PRESET_NAMESPACE,
                )))
            })
            .expect("the preset list opened");
        assert!(
            dialog.left() <= list.left() && list.right() <= dialog.right(),
            "{list:?} {dialog:?}"
        );
        click(&mut studio, text_at(&output, "Saved"));
        let output = settle(&mut studio);
        let editor = studio.calibration_editor.as_ref().unwrap();
        assert_eq!(editor.config, saved);
        assert!(editor.sweep_inputs.explicit);
        assert!(!editor.sweep_inputs.invalid(&editor.config));
        assert_eq!(editor.generation, generation.wrapping_add(1));
        assert!(texts(&output).iter().any(|(text, _)| text == "Saved"));
        // Showing the other pages changes no value, so no change mark appears.
        for page in [1, 2, 0] {
            studio.calibration_editor.as_mut().unwrap().settings_page = page;
            let output = settle(&mut studio);
            assert!(
                texts(&output).iter().any(|(text, _)| text == "Saved"),
                "page {page}"
            );
            assert_eq!(studio.calibration_editor.as_ref().unwrap().config, saved);
        }
        // Loading never rewrites the archive or the document.
        assert_eq!(studio.preferences, archive);
        assert_eq!(studio.doc, document);
        assert!(!studio.preferences_path.exists());

        // The name form lives in the list: Escape leaves it, not the dialog.
        click(&mut studio, opener.center());
        let output = settle(&mut studio);
        click(&mut studio, text_at(&output, &label("preset_save_as")));
        settle(&mut studio);
        frame(&mut studio, vec![egui::Event::Text("Never".into())]);
        frame(&mut studio, escape());
        let output = settle(&mut studio);
        assert!(studio.calibration_editor.is_some());
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert!(!texts(&output)
            .iter()
            .any(|(text, _)| *text == label("preset_confirm")));
        assert_eq!(studio.preferences, archive);

        // A rejected range keeps the list closed, as the previous section did.
        let editor = studio.calibration_editor.as_mut().unwrap();
        editor.config.select_kind(CalibrationKind::Dither);
        editor.sweep_inputs = SweepInputs::from_config(&editor.config);
        editor.sweep_inputs.algorithms = [false; 6];
        assert!(editor.sweep_inputs.invalid(&editor.config));
        settle(&mut studio);
        click(&mut studio, opener.center());
        settle(&mut studio);
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        // The disabled control says why under the pointer.
        ctx.style_mut(|style| {
            style.interaction.tooltip_delay = 0.;
            style.interaction.show_tooltips_only_when_still = false;
        });
        // A tooltip waits for a movement made well after the last click.
        settle(&mut studio);
        settle(&mut studio);
        frame(
            &mut studio,
            vec![egui::Event::PointerMoved(opener.center() + Vec2::X)],
        );
        let output = settle(&mut studio);
        text_at(&output, &tr(&ctx, "lab.presets_invalid_test"));

        frame(&mut studio, escape());
        assert!(studio.calibration_editor.is_none());
        assert_eq!(studio.doc, document);
    }

    #[test]
    fn saved_test_header_keeps_results_and_preset_apart_in_a_compact_window() {
        use super::super::localization::{set_locale, UiLocale};
        let stored = calibration::generate(
            &CalibrationConfig::default(),
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap()
        .stored;
        for locale in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            set_locale(&ctx, locale);
            let mut editor = CalibrationEditor::from_stored([400., 400.], 1, &stored);
            let mut preferences = Preferences::default();
            let mut frame = || {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(560., 420.))),
                        ..Default::default()
                    },
                    |ctx| {
                        editor.show(ctx, &mut preferences);
                    },
                )
            };
            frame();
            frame();
            let output = frame();
            let results = output
                .shapes
                .iter()
                .find_map(|entry| match &entry.shape {
                    egui::Shape::Text(shape)
                        if shape.galley.text() == tr(&ctx, "lab.results.open") =>
                    {
                        Some(shape.visual_bounding_rect())
                    }
                    _ => None,
                })
                .expect("a saved test offers its results");
            let (_, preset): (egui::Id, Rect) = ctx
                .data(|data| {
                    data.get_temp(egui::Id::new((
                        "preset-menu-test",
                        calibration::PRESET_NAMESPACE,
                    )))
                })
                .unwrap();
            let dialog: Rect = ctx
                .data(|data| data.get_temp(egui::Id::new("calibration-rendered-bounds")))
                .unwrap();
            assert!(results.right() < preset.left(), "{results:?} {preset:?}");
            assert!(preset.right() <= dialog.right(), "{preset:?} {dialog:?}");
            assert!(
                (preset.center().y - results.center().y).abs() <= 2.,
                "{preset:?} {results:?} {dialog:?}"
            );
        }
    }
}
