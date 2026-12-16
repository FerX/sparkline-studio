//! Native nesting editor backed by the isolated, independently verified service.

use super::{localization::counted, EditorKind, Studio};
use crate::nesting_host::{
    self, CaptureError, CapturedNestingDraft, CarryingUnit, NestingDestination, NestingObjective,
    NestingSettings, OutlineLessArtwork, RotationChoice, SearchDuration,
};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use sparkline_nesting::service::NestError;
use sparkline_nesting::{
    NestOutcome, NestPortfolioOutcome, NestService, NestingControl, Point, ProgressEvent,
    ProgressSink,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) struct CaptureJob {
    cancel: Arc<std::sync::atomic::AtomicBool>,
    rx: mpsc::Receiver<Result<CapturedNestingDraft, CaptureError>>,
}

/// Requested artwork the capture refused because it has no closed material
/// outline. The operator either cancels or continues without it.
struct OutlineLess {
    artwork: Vec<OutlineLessArtwork>,
    nestable_units: usize,
    remaining_ids: Vec<u64>,
    carrying_units: Vec<CarryingUnit>,
}

const OUTLINE_LESS_NAMES: usize = 5;
const OUTLINE_LESS_MARKS: usize = 200;

impl Drop for CaptureJob {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

fn tr(ctx: &egui::Context, key: &str) -> String {
    super::localization::text(ctx, key)
}

struct SearchJob {
    control: NestingControl,
    rx: mpsc::Receiver<SearchEvent>,
    progress: Arc<Mutex<Option<ProgressEvent>>>,
}

enum SearchEvent {
    Proposal(Box<NestOutcome>),
    Finished(Duration, Result<NestPortfolioOutcome, NestError>),
}

struct EditorProgress {
    latest: Arc<Mutex<Option<ProgressEvent>>>,
    tx: mpsc::SyncSender<SearchEvent>,
}

impl ProgressSink for EditorProgress {
    fn event(&self, event: ProgressEvent) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(event);
        }
    }

    fn verified_proposal(&self, proposal: &NestOutcome) {
        // At most four strategies can emit here. The bounded queue prevents an
        // unresponsive UI from accumulating unbounded geometry snapshots.
        let _ = self
            .tx
            .send(SearchEvent::Proposal(Box::new(proposal.clone())));
    }
}

impl SearchJob {
    fn stop(&self) {
        self.control.request_stop();
    }

    fn cancel(&self) {
        self.control.request_cancel();
    }
}

pub(super) struct NestingEditor {
    source_revision: u64,
    requested_ids: Vec<u64>,
    capture_keep_internal: bool,
    capture: Option<Arc<CapturedNestingDraft>>,
    capture_job: Option<CaptureJob>,
    settings: NestingSettings,
    calculated_settings: Option<NestingSettings>,
    job: Option<SearchJob>,
    proposals: Vec<NestOutcome>,
    selected_proposal: usize,
    selected_page: Option<String>,
    preview_zoom: f32,
    preview_pan: Vec2,
    show_unplaced: bool,
    status: Option<String>,
    error: Option<String>,
    outline_less: Option<OutlineLess>,
    excluded_outline_less: usize,
    elapsed: Option<Duration>,
}

enum NestingAction {
    None,
    Cancel,
    Recapture,
    Apply { outcome: Box<NestOutcome> },
}

impl NestingEditor {
    pub(super) fn new(capture: Option<CapturedNestingDraft>, settings: NestingSettings) -> Self {
        Self {
            source_revision: capture.as_ref().map_or(0, |c| c.source_revision),
            requested_ids: Vec::new(),
            capture_keep_internal: settings.keep_internal_objects,
            capture: capture.map(Arc::new),
            capture_job: None,
            settings,
            calculated_settings: None,
            job: None,
            proposals: Vec::new(),
            selected_proposal: 0,
            selected_page: None,
            preview_zoom: 1.0,
            preview_pan: Vec2::ZERO,
            show_unplaced: false,
            status: None,
            error: None,
            outline_less: None,
            excluded_outline_less: 0,
            elapsed: None,
        }
    }

    #[cfg(test)]
    fn outline_less_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.outline_less
            .iter()
            .flat_map(|refused| refused.artwork.iter().map(|artwork| artwork.id))
    }

    /// The operator's explicit choice: request the capture again without the
    /// refused artwork. Returns false when no valid piece would remain.
    pub(super) fn continue_without_outline_less(&mut self) -> bool {
        let Some(refused) = self
            .outline_less
            .take_if(|refused| refused.nestable_units > 0)
        else {
            return false;
        };
        self.excluded_outline_less += refused.artwork.len();
        self.requested_ids = refused.remaining_ids;
        true
    }

    fn outline_less_report(&self, ui: &mut egui::Ui, refused: &OutlineLess) {
        let ctx = ui.ctx().clone();
        ui.colored_label(
            ui.visuals().error_fg_color,
            counted(&ctx, "nesting.outline_less", refused.artwork.len()),
        );
        for artwork in refused.artwork.iter().take(OUTLINE_LESS_NAMES) {
            ui.label(format!("• {}", artwork.name));
        }
        if let Some(more) = refused
            .artwork
            .len()
            .checked_sub(OUTLINE_LESS_NAMES)
            .filter(|more| *more > 0)
        {
            ui.label(counted(&ctx, "nesting.outline_less.more", more));
        }
        let reason = if refused.nestable_units > 0 {
            "nesting.outline_less.hint"
        } else {
            "nesting.outline_less.none_left"
        };
        ui.add(
            egui::Label::new(format!(
                "{} {}",
                counted(&ctx, "nesting.outline_less.marked", refused.artwork.len()),
                tr(&ctx, reason)
            ))
            .wrap(),
        );
        let carried: usize = refused.carrying_units.iter().map(|unit| unit.carried).sum();
        if carried > 0 {
            ui.add(egui::Label::new(counted(&ctx, "nesting.outline_less.carried", carried)).wrap());
        }
        if let Some(detail) = &self.error {
            super::form_controls::exact_details(ui, "nesting.outline_less", detail);
        }
    }

    pub(super) fn publication_error(&mut self, message: String) {
        self.error = Some(message);
    }

    fn cancel(&mut self) {
        self.capture_job = None;
        if let Some(job) = &self.job {
            job.cancel();
        }
        self.job = None;
    }

    fn mark_changed(&mut self) {
        self.proposals.clear();
        self.calculated_settings = None;
        self.selected_proposal = 0;
        self.selected_page = None;
        self.status = None;
        self.error = None;
        self.outline_less = None;
        self.elapsed = None;
    }

    fn start(&mut self) {
        self.error = None;
        self.status = None;
        self.elapsed = None;
        self.proposals.clear();
        self.selected_proposal = 0;
        self.selected_page = None;
        let Some(capture) = self.capture.clone() else {
            return;
        };
        let settings = self.settings.clone();
        self.calculated_settings = Some(self.settings.clone());
        let control = NestingControl::default();
        let worker_control = control.clone();
        let progress = Arc::new(Mutex::new(None));
        let worker_progress = Arc::clone(&progress);
        let (tx, rx) = mpsc::sync_channel(4);
        let spawned = std::thread::Builder::new()
            .name("nesting-search".into())
            .spawn(move || {
                let started = Instant::now();
                let sink = EditorProgress {
                    latest: worker_progress,
                    tx: tx.clone(),
                };
                let result = capture
                    .request(&settings)
                    .map_err(NestError::InvalidInput)
                    .and_then(|request| {
                        if settings.fill_sheet {
                            NestService.solve_equal_sets(&request, &worker_control, Some(&sink))
                        } else {
                            NestService.solve_portfolio(&request, &worker_control, Some(&sink))
                        }
                    });
                let _ = tx.send(SearchEvent::Finished(started.elapsed(), result));
            });
        match spawned {
            Ok(_) => {
                self.job = Some(SearchJob {
                    control,
                    rx,
                    progress,
                })
            }
            Err(error) => {
                self.job = None;
                self.calculated_settings = None;
                self.error = Some(format!("Could not start nesting worker: {error}"));
            }
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let mut finished = None;
        let mut disconnected = false;
        if let Some(job) = &self.job {
            loop {
                let event = match job.rx.try_recv() {
                    Ok(event) => event,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                };
                match event {
                    SearchEvent::Proposal(proposal) => {
                        merge_verified_proposal(
                            &mut self.proposals,
                            *proposal,
                            self.settings.objective == NestingObjective::SharedCuts,
                        );
                        self.selected_proposal = self
                            .selected_proposal
                            .min(self.proposals.len().saturating_sub(1));
                        self.preview_zoom = 1.0;
                        self.preview_pan = Vec2::ZERO;
                    }
                    SearchEvent::Finished(elapsed, result) => {
                        finished = Some((elapsed, result));
                        break;
                    }
                }
            }
        }
        let cancelled = self
            .job
            .as_ref()
            .is_some_and(|job| job.control.cancel.is_cancelled());
        if cancelled || disconnected {
            self.job = None;
            self.mark_changed();
            if !cancelled {
                self.error = Some(tr(ctx, "nesting.error.worker_lost"));
            }
            ctx.request_repaint();
            return;
        }
        if let Some((elapsed, result)) = finished {
            self.job = None;
            self.elapsed = Some(elapsed);
            match result {
                Ok(portfolio) => {
                    self.proposals = portfolio.proposals;
                    self.selected_proposal = 0;
                    self.preview_zoom = 1.0;
                    self.preview_pan = Vec2::ZERO;
                    self.status = Some(if portfolio.stopped {
                        tr(ctx, "nesting.status.stopped")
                    } else if portfolio.timed_out {
                        tr(ctx, "nesting.status.time_budget")
                    } else if self.settings.fill_sheet
                        && self
                            .proposals
                            .first()
                            .is_some_and(|p| p.objective.placed_count == p.objective.total_count)
                    {
                        tr(ctx, "nesting.fill.limit")
                    } else if self.settings.fill_sheet {
                        tr(ctx, "nesting.fill.best")
                    } else {
                        tr(ctx, "nesting.status.ready")
                    });
                    if self.proposals.is_empty() {
                        self.error = Some(tr(ctx, "nesting.error.no_proposal"));
                    }
                }
                Err(NestError::Cancelled) => self.mark_changed(),
                Err(error) => {
                    self.mark_changed();
                    self.error = Some(error.to_string());
                }
            }
            ctx.request_repaint();
        } else if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    fn show(&mut self, ctx: &egui::Context, current_revision: u64) -> NestingAction {
        if let Some(job) = &self.capture_job {
            if current_revision != self.source_revision {
                self.cancel();
                return NestingAction::Cancel;
            }
            match job.rx.try_recv() {
                Ok(Ok(capture)) => {
                    self.capture = Some(Arc::new(capture));
                    self.capture_job = None;
                }
                Ok(Err(error)) => {
                    self.error = Some(error.to_string());
                    if let CaptureError::NoMaterialOutline {
                        artwork,
                        nestable_units,
                        remaining_ids,
                        carrying_units,
                        ..
                    } = error
                    {
                        self.outline_less = Some(OutlineLess {
                            artwork,
                            nestable_units,
                            remaining_ids,
                            carrying_units,
                        });
                    }
                    self.capture_job = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some(tr(ctx, "nesting.error.worker_lost"));
                    self.capture_job = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.capture.is_none() {
            let mut close = false;
            let mut proceed = false;
            let can_continue = self
                .outline_less
                .as_ref()
                .is_some_and(|refused| refused.nestable_units > 0);
            let response = egui::Modal::new(egui::Id::new("nesting-editor"))
                .frame(super::form_controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_width(if self.outline_less.is_some() {
                        460.
                    } else {
                        400.
                    });
                    ui.heading(tr(ctx, "nesting.title"));
                    if let Some(refused) = &self.outline_less {
                        self.outline_less_report(ui, refused);
                        ui.checkbox(
                            &mut self.settings.keep_internal_objects,
                            tr(ctx, "nesting.keep_internal"),
                        );
                    } else if let Some(error) = &self.error {
                        super::form_controls::error_details(ui, "nesting.error.search", error);
                        ui.checkbox(
                            &mut self.settings.keep_internal_objects,
                            tr(ctx, "nesting.keep_internal"),
                        );
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr(ctx, "nesting.capture.preparing"));
                        });
                    }
                    super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                        if can_continue {
                            let actions = footer.actions_with_text(
                                ui,
                                true,
                                &tr(ctx, "cancel"),
                                &tr(ctx, "nesting.outline_less.continue"),
                            );
                            (close, proceed) = (actions.cancel, actions.apply);
                        } else {
                            close = footer.dismiss(ui, &tr(ctx, "cancel"));
                        }
                    });
                });
            ctx.request_repaint_after(Duration::from_millis(33));
            return if close
                || response.should_close()
                || ctx.input(|i| i.key_pressed(egui::Key::Escape))
            {
                NestingAction::Cancel
            } else if (proceed && self.continue_without_outline_less())
                || (self.capture_job.is_none()
                    && self.capture_keep_internal != self.settings.keep_internal_objects)
            {
                NestingAction::Recapture
            } else {
                NestingAction::None
            };
        }
        self.poll(ctx);
        let mut action = NestingAction::None;
        let viewport = ctx.screen_rect().size();
        let width = (viewport.x - 48.0).clamp(860.0, 1160.0);
        let height = (viewport.y - 48.0).clamp(0.0, 780.0);
        let response = egui::Modal::new(egui::Id::new("nesting-editor"))
            .frame(super::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.set_height(height);
                ui.heading(tr(ui.ctx(), "nesting.title"));
                ui.separator();
                let footer = super::editor_footer::EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                let body_height = body.available_height().max(280.0);
                let mut settings_center_x = body.min_rect().left();
                body.horizontal_top(|ui| {
                    let settings_response = ui.allocate_ui_with_layout(
                        Vec2::new((width * 0.40).clamp(320.0, 464.0), body_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.settings_column(ui, body_height),
                    );
                    settings_center_x = settings_response.response.rect.center().x;
                    let divider = ui.allocate_response(Vec2::new(1.0, body_height), Sense::hover());
                    ui.painter().line_segment(
                        [divider.rect.center_top(), divider.rect.center_bottom()],
                        ui.visuals().widgets.noninteractive.bg_stroke,
                    );
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width().max(360.0), body_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("nesting-review")
                                .max_height(body_height)
                                .show(ui, |ui| self.review_column(ui, body_height));
                        },
                    );
                });

                let stale = current_revision != self.source_revision;
                let selected = self.proposals.get(self.selected_proposal).cloned();
                let can_apply = selected.as_ref().is_some_and(|proposal| {
                    !stale
                        && proposal.verification.verified
                        && (proposal.complete
                            || self.settings.allow_incomplete
                            || self.settings.fill_sheet)
                        && (!self.settings.fill_sheet || !proposal.placements.is_empty())
                        && self.calculated_settings.as_ref() == Some(&self.settings)
                });
                let calculate_label = if self.job.is_some() {
                    tr(ui.ctx(), "nesting.stop")
                } else {
                    tr(ui.ctx(), "nesting.calculate")
                };
                if footer.secondary_action_in_column(
                    ui,
                    &calculate_label,
                    !stale && self.capture_keep_internal == self.settings.keep_internal_objects,
                    settings_center_x,
                ) {
                    if let Some(job) = &self.job {
                        job.stop();
                    } else {
                        self.start();
                    }
                }
                let footer_actions = footer.actions_with_reason(
                    ui,
                    can_apply,
                    &tr(ui.ctx(), "nesting.apply_unavailable"),
                );
                if footer_actions.cancel {
                    action = NestingAction::Cancel;
                } else if footer_actions.apply {
                    if let Some(outcome) = selected {
                        action = NestingAction::Apply {
                            outcome: Box::new(outcome),
                        };
                    }
                }
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new("nesting-modal-test-rect"), ui.min_rect())
                });
            });
        if response.should_close() || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            NestingAction::Cancel
        } else if matches!(action, NestingAction::None)
            && self.capture_keep_internal != self.settings.keep_internal_objects
        {
            NestingAction::Recapture
        } else {
            action
        }
    }

    fn settings_column(&mut self, ui: &mut egui::Ui, height: f32) {
        let before = self.settings.clone();
        egui::ScrollArea::vertical()
            .id_salt("nesting-settings")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_enabled_ui(self.job.is_none(), |ui| {
                    super::form_controls::section(ui, "nesting.section.layout");
                    let row = SettingsGrid::measure(ui);
                    combo_row(
                        ui,
                        row,
                        "nesting.objective",
                        &mut self.settings.objective,
                        [NestingObjective::Material, NestingObjective::SharedCuts],
                        |objective| {
                            if objective == NestingObjective::Material {
                                "nesting.objective.material"
                            } else {
                                "nesting.objective.shared"
                            }
                        },
                    );
                    if self.settings.objective == NestingObjective::Material {
                        mm_row(
                            ui,
                            row,
                            "nesting.spacing",
                            &mut self.settings.spacing_mm,
                            0.0..=1000.0,
                        );
                    } else {
                        let mut zero_gap = 0.0;
                        ui.add_enabled_ui(false, |ui| {
                            mm_row(ui, row, "nesting.spacing", &mut zero_gap, 0.0..=1000.0);
                        });
                        ui.label(tr(ui.ctx(), "nesting.shared.estimate_help"));
                        if !matches!(self.capture.as_ref().unwrap().common_recipe, Ok(Some(_))) {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                tr(ui.ctx(), "nesting.shared.layout_only"),
                            );
                        }
                    }
                    mm_row(
                        ui,
                        row,
                        "nesting.margin",
                        &mut self.settings.edge_margin_mm,
                        0.0..=1000.0,
                    );
                    combo_row(
                        ui,
                        row,
                        "nesting.rotation",
                        &mut self.settings.rotation,
                        RotationChoice::ALL,
                        |choice| choice.label_key(),
                    );
                    ui.checkbox(
                        &mut self.settings.keep_internal_objects,
                        tr(ui.ctx(), "nesting.keep_internal"),
                    )
                    .on_hover_text(tr(ui.ctx(), "nesting.keep_internal.help"));
                    ui.checkbox(
                        &mut self.settings.fill_sheet,
                        tr(ui.ctx(), "nesting.fill.enable"),
                    );
                    if self.settings.fill_sheet {
                        self.settings.destination = NestingDestination::ActivePage;
                        ui.small(tr(ui.ctx(), "nesting.fill.help"));
                    }
                    ui.add_enabled_ui(!self.settings.fill_sheet, |ui| {
                        combo_row(
                            ui,
                            row,
                            "nesting.destination",
                            &mut self.settings.destination,
                            NestingDestination::ALL,
                            |choice| choice.label_key(),
                        )
                    });
                    let copies = self.settings.destination == NestingDestination::NewPages;
                    if !copies {
                        self.settings.quantity = 1;
                    }
                    ui.add_enabled_ui(copies && !self.settings.fill_sheet, |ui| {
                        count_row(
                            ui,
                            row,
                            "nesting.quantity",
                            &mut self.settings.quantity,
                            1..=10_000,
                        );
                    })
                    .response
                    .on_disabled_hover_text(tr(
                        ui.ctx(),
                        if self.settings.fill_sheet {
                            "nesting.quantity.automatic"
                        } else {
                            "nesting.quantity.new_pages_only"
                        },
                    ));
                    if copies && !self.settings.fill_sheet {
                        count_row(
                            ui,
                            row,
                            "nesting.max_pages",
                            &mut self.settings.max_pages,
                            1..=10_000,
                        );
                    }

                    super::form_controls::section(ui, "nesting.section.search");
                    mm_row(
                        ui,
                        row,
                        "nesting.tolerance",
                        &mut self.settings.tolerance_mm,
                        0.001..=1.0,
                    );
                    combo_row(
                        ui,
                        row,
                        "nesting.search_time",
                        &mut self.settings.duration,
                        SearchDuration::ALL,
                        |choice| choice.label_key(),
                    );
                    if self.settings.duration == SearchDuration::Custom {
                        numeric_setting(
                            ui,
                            row,
                            "nesting.custom_seconds",
                            crate::app::numeric_stepper::DragValue::new(
                                &mut self.settings.custom_seconds,
                            )
                            .range(0.01..=86_400.0)
                            .speed(1.0)
                            .suffix(" s"),
                        );
                    }
                    numeric_setting(
                        ui,
                        row,
                        "nesting.memory",
                        crate::app::numeric_stepper::DragValue::new(&mut self.settings.memory_mib)
                            .range(16..=512)
                            .speed(16)
                            .suffix(" MiB"),
                    );
                    ui.checkbox(
                        &mut self.settings.allow_parts_in_holes,
                        tr(ui.ctx(), "nesting.parts_in_holes"),
                    );
                    ui.add_enabled_ui(!self.settings.fill_sheet, |ui| {
                        ui.checkbox(
                            &mut self.settings.allow_incomplete,
                            tr(ui.ctx(), "nesting.allow_incomplete"),
                        )
                    });
                    if self.settings.destination != NestingDestination::ActivePage {
                        ui.small(tr(
                            ui.ctx(),
                            match self.settings.destination {
                                NestingDestination::NewPages => "nesting.originals_preserved",
                                NestingDestination::ExistingJobPages => {
                                    "nesting.originals_existing_pages"
                                }
                                NestingDestination::ActivePage => unreachable!(),
                            },
                        ));
                    }
                });
            });
        if before != self.settings && self.job.is_none() {
            self.mark_changed();
        }
    }

    fn review_column(&mut self, ui: &mut egui::Ui, height: f32) {
        let capture = self.capture.as_ref().unwrap();
        let joined = capture
            .source_units
            .values()
            .filter(|unit| unit.member_ids.len() > 1)
            .count();
        egui::CollapsingHeader::new(super::localization::text_with(
            ui.ctx(),
            "nesting.pieces_summary",
            &[
                ("pieces", capture.pieces.len().to_string()),
                ("elements", capture.member_review.len().to_string()),
            ],
        ))
        .id_salt("nesting-included-artwork")
        .show(ui, |ui| {
            for group in &self.capture.as_ref().unwrap().group_review {
                ui.small(format!("{}: {group}", tr(ui.ctx(), "nesting.member.group")));
            }
            for member in &self.capture.as_ref().unwrap().member_review {
                let roles = member
                    .roles
                    .iter()
                    .map(|role| tr(ui.ctx(), role.label_key()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let automatic = if member.auto_included {
                    format!(" · {}", tr(ui.ctx(), "nesting.auto_included"))
                } else {
                    String::new()
                };
                ui.small(format!(
                    "{} #{} · {roles}{automatic}",
                    member.name, member.id
                ));
            }
        });
        // Visible without opening the list: why joined artwork keeps its
        // distances, and what the operator left out.
        if joined > 0 {
            ui.small(counted(ui.ctx(), "nesting.joined_pieces", joined));
        }
        let protruding = capture.protruding_followers;
        if protruding > 0 {
            ui.small(counted(ui.ctx(), "nesting.protruding", protruding));
        }
        if self.excluded_outline_less > 0 {
            ui.small(counted(
                ui.ctx(),
                "nesting.outline_less.excluded",
                self.excluded_outline_less,
            ));
        }
        ui.horizontal_top(|ui| {
            let fit = tr(ui.ctx(), "nesting.fit_preview");
            let all_pages = tr(ui.ctx(), "nesting.all_pages");
            let button_width = |text: &str| {
                let font = egui::TextStyle::Button.resolve(ui.style());
                let text = ui
                    .painter()
                    .layout_no_wrap(text.into(), font, Color32::PLACEHOLDER);
                (text.size().x + 2. * ui.spacing().button_padding.x).ceil() + 1.
            };
            let spacing = ui.spacing();
            let room = ui.available_width() - button_width(&fit) - 2. * spacing.item_spacing.x;
            let page_width = (button_width(&all_pages) + spacing.icon_width + spacing.icon_spacing)
                .min(room * 0.4);
            let proposal_width = room - page_width;
            let selected = self
                .proposals
                .get(self.selected_proposal)
                .map(|proposal| proposal_label(ui.ctx(), proposal, self.settings.fill_sheet))
                .unwrap_or_else(|| tr(ui.ctx(), "nesting.no_proposals"));
            // ComboBox::width is a minimum. Give each selector its own truncation boundary.
            ui.scope(|ui| {
                ui.set_width(proposal_width);
                egui::ComboBox::from_id_salt("nesting-proposal")
                    .width(proposal_width)
                    .selected_text(&selected)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, proposal) in self.proposals.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.selected_proposal,
                                index,
                                proposal_label(ui.ctx(), proposal, self.settings.fill_sheet),
                            );
                        }
                    })
                    .response
                    .on_hover_text(selected);
            });
            ui.scope(|ui| {
                ui.set_width(page_width);
                page_filter(
                    ui,
                    capture,
                    self.proposals.get(self.selected_proposal),
                    &mut self.selected_page,
                    all_pages,
                );
            });
            if ui.button(fit).clicked() {
                self.preview_zoom = 1.0;
                self.preview_pan = Vec2::ZERO;
            }
        });

        if let Some(proposal) = self.proposals.get(self.selected_proposal) {
            proposal_summary(
                ui,
                proposal,
                self.settings.fill_sheet.then_some(capture.pieces.len()),
            );
        } else {
            ui.label(tr(ui.ctx(), "nesting.calculate_hint"));
        }

        if self.settings.objective == NestingObjective::SharedCuts {
            if let Some(proposal) = self.proposals.get(self.selected_proposal) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "{}: {:.2} mm",
                        tr(ui.ctx(), "nesting.shared.length"),
                        proposal.objective.shared_cut_mm
                    ));
                    if let Ok(Some(recipe)) = self.capture.as_ref().unwrap().common_recipe {
                        if let Ok(seconds) =
                            recipe.powered_seconds(proposal.objective.shared_cut_mm)
                        {
                            ui.label(format!(
                                "{}: {:.2} s",
                                tr(ui.ctx(), "nesting.shared.saved_time"),
                                seconds
                            ));
                        }
                    }
                });
            }
        }

        let used = ui.cursor().top() - ui.min_rect().top();
        let preview_height = (height * 0.66).min(height - used).max(120.0);
        let (response, painter) = ui.allocate_painter(
            Vec2::new(ui.available_width(), preview_height),
            Sense::click_and_drag(),
        );
        if response.dragged() {
            self.preview_pan += ui.ctx().input(|input| input.pointer.delta());
        }
        if response.hovered() {
            // Zooming the drawing must not also move the surrounding review.
            let scroll = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
            if scroll.abs() > f32::EPSILON {
                self.preview_zoom = (self.preview_zoom * (scroll * 0.002).exp()).clamp(0.25, 8.0);
            }
        }
        paint_preview(
            &painter,
            response.rect,
            self.capture.as_ref().unwrap(),
            self.proposals.get(self.selected_proposal),
            self.selected_page.as_deref(),
            self.preview_zoom,
            self.preview_pan,
        );

        if let Some(job) = &self.job {
            ui.horizontal(|ui| {
                ui.spinner();
                let progress = progress_label(ui.ctx(), latest_progress(job));
                if (self.settings.fill_sheet && !self.proposals.is_empty())
                    || self.proposals.iter().any(|proposal| proposal.complete)
                {
                    ui.label(tr(ui.ctx(), "nesting.progress.refining"))
                        .on_hover_text(progress);
                } else {
                    ui.label(progress);
                }
            });
        }
        if let Some(status) = &self.status {
            ui.label(status);
        }
        if let Some(elapsed) = self.elapsed {
            ui.small(format!(
                "{}: {:.2} s",
                tr(ui.ctx(), "nesting.elapsed"),
                elapsed.as_secs_f64()
            ));
        }
        if let Some(proposal) = self.proposals.get(self.selected_proposal) {
            if !self.settings.fill_sheet && !proposal.unplaced.is_empty() {
                egui::CollapsingHeader::new(format!(
                    "{} ({})",
                    tr(ui.ctx(), "nesting.unplaced"),
                    proposal.unplaced.len()
                ))
                .open(Some(self.show_unplaced))
                .show(ui, |ui| {
                    for item in &proposal.unplaced {
                        ui.label(format!("{} — {}", item.piece_id, item.explanation));
                    }
                });
            }
        }
        if let Some(error) = &self.error {
            super::form_controls::error_details(ui, "nesting.error.search", error);
        }
    }
}

fn merge_verified_proposal(
    proposals: &mut Vec<NestOutcome>,
    proposal: NestOutcome,
    shared_cuts: bool,
) {
    let same_layout = |left: &NestOutcome, right: &NestOutcome| {
        left.placements == right.placements && left.unplaced == right.unplaced
    };
    if proposals
        .iter()
        .any(|existing| same_layout(existing, &proposal))
    {
        return;
    }
    proposals.push(proposal);
    sparkline_nesting::service::rank_verified_proposals(proposals, shared_cuts);
}

impl Studio {
    pub(super) fn begin_nesting_editor(&mut self, ctx: &egui::Context) {
        self.begin_nesting_for_ids(ctx, self.selected_ids());
    }

    pub(super) fn begin_nesting_for_ids(&mut self, ctx: &egui::Context, ids: Vec<u64>) {
        if self.project_io.is_busy() {
            self.notice = self.notice_text("project.notice.operation_busy");
            return;
        }
        if self.machine_busy() {
            self.notice = self.notice_text("project.notice.stop_machine_before_save");
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::Nesting);
        self.tool = super::Tool::Select;
        self.cancel_nesting_editor();
        let (settings, warning) = crate::nesting_settings::load(&self.preferences);
        let mut editor = NestingEditor::new(None, settings);
        editor.requested_ids = ids;
        self.start_nesting_capture(ctx, editor);
        self.notice = warning.map_or_else(
            || tr(ctx, "nesting.ready"),
            |warning| format!("{} {warning}", tr(ctx, "nesting.ready")),
        );
    }

    fn start_nesting_capture(&mut self, ctx: &egui::Context, mut editor: NestingEditor) {
        editor.cancel();
        editor.mark_changed();
        editor.capture = None;
        editor.source_revision = self.revision;
        editor.capture_keep_internal = editor.settings.keep_internal_objects;
        let document = self.doc.clone();
        let revision = self.revision;
        let ids = editor.requested_ids.clone();
        let keep_internal = editor.settings.keep_internal_objects;
        let tolerance = editor.settings.tolerance_mm;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::sync_channel(1);
        match std::thread::Builder::new()
            .name("nesting-capture".into())
            .spawn(move || {
                let _ = tx.send(nesting_host::capture_document_cancellable(
                    &document,
                    revision,
                    &ids,
                    tolerance,
                    keep_internal,
                    &worker_cancel,
                ));
            }) {
            Ok(_) => editor.capture_job = Some(CaptureJob { cancel, rx }),
            Err(error) => editor.error = Some(error.to_string()),
        }
        self.nesting_editor = Some(editor);
        ctx.request_repaint();
    }

    /// Sets draft fields of the open editor, for the diagnostic bridge. Nothing
    /// is calculated or applied; a changed containment choice recaptures as it
    /// does when the operator ticks the box.
    pub(super) fn set_nesting_draft(
        &mut self,
        quantity: Option<u32>,
        keep_internal: Option<bool>,
        rotation: Option<RotationChoice>,
        fill_sheet: Option<bool>,
    ) -> bool {
        let Some(editor) = self.nesting_editor.as_mut() else {
            return false;
        };
        if let Some(fill_sheet) = fill_sheet {
            editor.settings.fill_sheet = fill_sheet;
        }
        if let Some(quantity) = quantity {
            editor.settings.quantity = quantity;
        }
        if let Some(keep_internal) = keep_internal {
            editor.settings.keep_internal_objects = keep_internal;
        }
        if let Some(rotation) = rotation {
            editor.settings.rotation = rotation;
        }
        editor.mark_changed();
        true
    }

    /// The Calculate button's method, for the diagnostic bridge.
    pub(super) fn start_nesting_search(&mut self) -> bool {
        let Some(editor) = self
            .nesting_editor
            .as_mut()
            .filter(|editor| editor.capture.is_some() && editor.job.is_none())
        else {
            return false;
        };
        editor.start();
        true
    }

    /// The report's continue command, shared with the diagnostic bridge.
    pub(super) fn continue_nesting_without_outline_less(&mut self, ctx: &egui::Context) -> bool {
        let Some(mut editor) = self.nesting_editor.take() else {
            return false;
        };
        let proceed = editor.continue_without_outline_less();
        let action = if proceed {
            NestingAction::Recapture
        } else {
            NestingAction::None
        };
        self.finish_nesting_action(ctx, editor, action);
        proceed
    }

    /// Frame on the sheet, while the report is open, the refused artwork in
    /// the error colour and the units that carry outline-less artwork in
    /// blue. Bounds only, for a bounded number of frames: no geometry is
    /// flattened here.
    fn mark_outline_less(&self, ctx: &egui::Context, editor: &NestingEditor) {
        let (Some(canvas), Some(refused)) = (self.view_zoom_rect, &editor.outline_less) else {
            return;
        };
        let layout = crate::workspace_canvas::WorkspaceLayout::from_document(&self.doc);
        let bounds: HashMap<u64, kurbo::Rect> = self
            .doc
            .objects
            .iter()
            .filter_map(|object| Some((object.id, layout.object_workspace_bounds(object)?)))
            .collect();
        let painter = ctx
            .layer_painter(egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new("nesting-outline-less"),
            ))
            .with_clip_rect(canvas);
        let frame = |bounds: kurbo::Rect, color: Color32, fill: f32| {
            let corner = |x: f64, y: f64| {
                canvas.min + self.offset + Vec2::new(x as f32, y as f32) * self.zoom
            };
            let frame =
                Rect::from_two_pos(corner(bounds.x0, bounds.y0), corner(bounds.x1, bounds.y1))
                    .expand(6.);
            painter.rect_filled(frame, 4., color.gamma_multiply(fill));
            painter.rect_stroke(
                frame,
                4.,
                Stroke::new(2.5, color),
                egui::StrokeKind::Outside,
            );
        };
        for unit in refused.carrying_units.iter().take(OUTLINE_LESS_MARKS) {
            if let Some(joined) = unit
                .member_ids
                .iter()
                .filter_map(|id| bounds.get(id).copied())
                .reduce(|left, right| left.union(right))
            {
                frame(joined, super::BLUE, 0.10);
            }
        }
        let refused_color = ctx.style().visuals.error_fg_color;
        for artwork in refused.artwork.iter().take(OUTLINE_LESS_MARKS) {
            if let Some(bounds) = bounds.get(&artwork.id) {
                frame(*bounds, refused_color, 0.18);
            }
        }
    }

    pub(super) fn cancel_nesting_editor(&mut self) {
        if let Some(editor) = &mut self.nesting_editor {
            editor.cancel();
        }
        self.nesting_editor = None;
    }

    pub(super) fn nesting_window(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.nesting_editor.take() else {
            return;
        };
        self.mark_outline_less(ctx, &editor);
        let action = editor.show(ctx, self.revision);
        self.finish_nesting_action(ctx, editor, action);
    }

    fn finish_nesting_action(
        &mut self,
        ctx: &egui::Context,
        mut editor: NestingEditor,
        action: NestingAction,
    ) {
        let settings_to_persist = editor.settings.clone();
        match action {
            NestingAction::None => self.nesting_editor = Some(editor),
            NestingAction::Recapture => self.start_nesting_capture(ctx, editor),
            NestingAction::Cancel => {
                editor.cancel();
                if let Err(error) = crate::nesting_settings::persist(
                    &self.preferences_path,
                    &mut self.preferences,
                    &settings_to_persist,
                ) {
                    self.notice = error.to_string();
                }
            }
            NestingAction::Apply { outcome } => {
                editor.cancel();
                if editor.settings.fill_sheet {
                    if let Err(error) = crate::nesting_settings::persist(
                        &self.preferences_path,
                        &mut self.preferences,
                        &settings_to_persist,
                    ) {
                        self.notice = error.to_string();
                    }
                    if self.start_nesting_fill_publication(
                        editor.capture.as_ref().unwrap().clone(),
                        *outcome,
                        editor.settings.clone(),
                    ) {
                        self.arrangement_job.as_mut().unwrap().nesting_recovery =
                            Some(Box::new(editor));
                    } else {
                        editor.publication_error(self.notice.clone());
                        self.nesting_editor = Some(editor);
                    }
                    return;
                }
                let destination = editor.settings.destination;
                let before = self.doc.clone();
                match nesting_host::publish_layout(
                    &self.doc,
                    self.revision,
                    editor.capture.as_ref().unwrap(),
                    &outcome,
                    &editor.settings,
                ) {
                    Ok(published) => {
                        self.doc = published.document;
                        self.selection = published.selected_ids.iter().copied().collect();
                        self.selected = published.selected_ids.first().copied();
                        self.geometry_reads.borrow_mut().clear();
                        if self.commit_change(before) {
                            self.fit = true;
                            self.notice = tr(
                                ctx,
                                match destination {
                                    NestingDestination::NewPages => "nesting.published",
                                    NestingDestination::ActivePage => "nesting.rearranged",
                                    NestingDestination::ExistingJobPages => {
                                        "nesting.rearranged_existing"
                                    }
                                },
                            );
                            if let Err(error) = crate::nesting_settings::persist(
                                &self.preferences_path,
                                &mut self.preferences,
                                &settings_to_persist,
                            ) {
                                self.notice = error.to_string();
                            }
                        }
                    }
                    Err(error) => {
                        self.notice = error;
                        self.nesting_editor = Some(editor);
                    }
                }
            }
        }
    }
}

fn latest_progress(job: &SearchJob) -> Option<ProgressEvent> {
    job.progress.lock().ok().and_then(|latest| latest.clone())
}

fn progress_label(ctx: &egui::Context, event: Option<ProgressEvent>) -> String {
    match event {
        Some(ProgressEvent::Prepare {
            expanded_pieces,
            sheet_instances,
        }) => format!(
            "{}: {expanded_pieces} / {sheet_instances}",
            tr(ctx, "nesting.progress.prepare")
        ),
        Some(ProgressEvent::Search {
            placed,
            total,
            candidates_tested,
        }) => format!(
            "{}: {placed}/{total} · {candidates_tested}",
            tr(ctx, "nesting.progress.search")
        ),
        Some(ProgressEvent::Verify { placements }) => {
            format!("{}: {placements}", tr(ctx, "nesting.progress.verify"))
        }
        Some(ProgressEvent::Proposal {
            index,
            complete,
            pages_used,
        }) => format!(
            "{} {index} · {} · {}",
            tr(ctx, "nesting.proposal"),
            counted(ctx, "nesting.pages", pages_used as usize),
            tr(
                ctx,
                if complete {
                    "nesting.status.complete"
                } else {
                    "nesting.status.partial"
                }
            )
        ),
        None => tr(ctx, "nesting.progress.starting"),
    }
}

fn proposal_summary(ui: &mut egui::Ui, proposal: &NestOutcome, fill_types: Option<usize>) {
    let result = &proposal.objective;
    let ctx = ui.ctx();
    let pieces = match fill_types {
        Some(types) => format!(
            "{}: {} · {}: {}",
            tr(ctx, "nesting.fill.found"),
            result.placed_count / types.max(1),
            tr(ctx, "nesting.fill.types"),
            types
        ),
        None => format!(
            "{}: {} / {}",
            tr(ctx, "nesting.placed"),
            result.placed_count,
            result.total_count
        ),
    };
    let counts = format!(
        "{pieces} · {}",
        counted(ctx, "nesting.pages", result.pages_used as usize)
    );
    let verification = tr(
        ctx,
        if proposal.verification.verified {
            "nesting.verification.passed"
        } else {
            "nesting.verification.pending"
        },
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(super::typography::emphasis(ui, counts));
        ui.label(verification);
    });
    ui.horizontal_wrapped(|ui| {
        for (key, area) in [
            (
                "nesting.required_stock_area",
                result.required_stock_area_mm2,
            ),
            ("nesting.allocated_area", result.allocated_sheet_area_mm2),
        ] {
            ui.add(egui::Label::new(format!("{}: {area:.0} mm²", tr(ui.ctx(), key))).extend());
        }
    });
}

fn proposal_label(ctx: &egui::Context, proposal: &NestOutcome, fill: bool) -> String {
    if fill {
        let copies = proposal.objective.placed_count
            / proposal
                .placements
                .iter()
                .map(|p| p.piece_id.as_str())
                .collect::<BTreeSet<_>>()
                .len()
                .max(1);
        return format!(
            "{} · {}",
            tr(ctx, proposal_strategy_key(&proposal.solver_id)),
            counted(ctx, "nesting.fill.copies", copies)
        );
    }
    format!(
        "{} · {}/{} · {} · {:.0} mm²",
        tr(ctx, proposal_strategy_key(&proposal.solver_id)),
        proposal.objective.placed_count,
        proposal.objective.total_count,
        counted(ctx, "nesting.pages", proposal.objective.pages_used as usize),
        proposal.objective.required_stock_area_mm2
    )
}

fn proposal_strategy_key(solver_id: &str) -> &'static str {
    if solver_id.ends_with("/PageSpread") {
        "nesting.strategy.safe"
    } else if solver_id.ends_with("/Area") {
        "nesting.strategy.area"
    } else if solver_id.ends_with("/MaxSide") {
        "nesting.strategy.max_side"
    } else if solver_id.ends_with("/Perimeter") {
        "nesting.strategy.perimeter"
    } else if solver_id.ends_with("/Raster") {
        "nesting.strategy.interlock"
    } else {
        "nesting.strategy.other"
    }
}

fn sheet_label(
    ctx: &egui::Context,
    capture: &CapturedNestingDraft,
    id: &str,
    ordinal: usize,
) -> String {
    let numbered = |key: &str, number: usize| {
        super::localization::text_with(ctx, key, &[("number", number.to_string())])
    };
    if let Some(page_id) = nesting_host::existing_page_id(id) {
        if let Some((index, page)) = capture
            .job_pages
            .iter()
            .enumerate()
            .find(|(_, p)| p.page_id == page_id)
        {
            let label = numbered("nesting.sheet_number", index + 1);
            let name = page.name.trim();
            return if name.is_empty() || name == label {
                label
            } else {
                format!("{label} · {name}")
            };
        }
    }
    if let Some(number) = id
        .strip_prefix("page-template:")
        .and_then(|template| template.split_once('#'))
        .and_then(|(_, n)| n.parse::<usize>().ok())
        .filter(|&n| n > 0)
    {
        return numbered("nesting.new_sheet", number);
    }
    numbered("nesting.sheet_number", ordinal)
}

fn page_filter(
    ui: &mut egui::Ui,
    capture: &CapturedNestingDraft,
    proposal: Option<&NestOutcome>,
    selected: &mut Option<String>,
    all_pages: String,
) {
    let pages: BTreeSet<String> = proposal
        .into_iter()
        .flat_map(|proposal| proposal.placements.iter())
        .map(|placement| placement.sheet_instance_id.clone())
        .collect();
    if selected.as_ref().is_some_and(|page| !pages.contains(page)) {
        *selected = None;
    }
    let labels: Vec<_> = pages
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let label = sheet_label(ui.ctx(), capture, &id, index + 1);
            (id, label)
        })
        .collect();
    let label = labels
        .iter()
        .find(|(id, _)| Some(id) == selected.as_ref())
        .map_or_else(|| all_pages.clone(), |(_, label)| label.clone());
    egui::ComboBox::from_id_salt("nesting-page")
        .width(ui.available_width())
        .selected_text(&label)
        .truncate()
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, all_pages);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for (id, name) in labels {
                ui.selectable_value(selected, Some(id), &name)
                    .on_hover_text(name);
            }
        })
        .response
        .on_hover_text(label);
}

fn paint_preview(
    painter: &egui::Painter,
    rect: Rect,
    capture: &CapturedNestingDraft,
    outcome: Option<&NestOutcome>,
    page_filter: Option<&str>,
    zoom: f32,
    pan: Vec2,
) {
    painter.rect_filled(rect, 0.0, painter.ctx().style().visuals.extreme_bg_color);
    let Some(outcome) = outcome else {
        return;
    };
    let mut pages: Vec<_> = outcome
        .placements
        .iter()
        .map(|placement| placement.sheet_instance_id.as_str())
        .filter(|page| page_filter.is_none_or(|filter| filter == *page))
        .collect();
    pages.sort_unstable();
    pages.dedup();
    if pages.is_empty() {
        return;
    }
    let columns = (pages.len() as f32).sqrt().ceil() as usize;
    let rows = pages.len().div_ceil(columns);
    let gap = 12.0;
    let cell = Vec2::new(
        (rect.width() - gap * (columns as f32 + 1.0)) / columns as f32,
        (rect.height() - gap * (rows as f32 + 1.0)) / rows as f32,
    );
    let pieces: HashMap<_, _> = capture
        .pieces
        .iter()
        .map(|piece| (piece.piece_id.as_str(), piece))
        .collect();
    for (index, page) in pages.iter().enumerate() {
        let row = index / columns;
        let column = index % columns;
        let cell_rect = Rect::from_min_size(
            rect.min
                + Vec2::new(
                    gap + column as f32 * (cell.x + gap),
                    gap + row as f32 * (cell.y + gap),
                ),
            cell,
        );
        let page_size = capture.sheet_size(page);
        let scale = (cell_rect.width() / page_size[0] as f32)
            .min(cell_rect.height() / page_size[1] as f32)
            .max(0.001)
            * zoom;
        let sheet_size = Vec2::new(page_size[0] as f32 * scale, page_size[1] as f32 * scale);
        let sheet = Rect::from_center_size(cell_rect.center() + pan, sheet_size);
        painter.rect_filled(sheet, 0.0, painter.ctx().style().visuals.window_fill);
        painter.rect_stroke(
            sheet,
            0.0,
            Stroke::new(
                1.0,
                painter
                    .ctx()
                    .style()
                    .visuals
                    .widgets
                    .noninteractive
                    .fg_stroke
                    .color,
            ),
            egui::StrokeKind::Inside,
        );
        if let Some(stock) = capture
            .job_pages
            .iter()
            .find(|p| format!("existing-page:{}#1", p.page_id) == **page)
        {
            for (index, region) in stock.obstacles.iter().enumerate() {
                let points: Vec<_> = region
                    .outer
                    .iter()
                    .map(|p| sheet_point(sheet, scale, *p))
                    .collect();
                let no_go = stock
                    .no_go_ranges
                    .iter()
                    .any(|range| range.contains(&index));
                let color = if no_go {
                    super::ORANGE
                } else {
                    painter.ctx().style().visuals.weak_text_color()
                };
                if no_go {
                    super::no_go_overlay::paint(painter, &points, color);
                }
                draw_loop(
                    painter,
                    &region.outer,
                    &|p| sheet_point(sheet, scale, p),
                    Stroke::new(1., color),
                );
                for hole in &region.holes {
                    draw_loop(
                        painter,
                        hole,
                        &|p| sheet_point(sheet, scale, p),
                        Stroke::new(1., color),
                    );
                }
            }
        }
        for placement in outcome
            .placements
            .iter()
            .filter(|placement| placement.sheet_instance_id == **page)
        {
            if let Some(piece) = pieces.get(placement.piece_id.as_str()) {
                if let Some(unit) = capture.source_units.get(&piece.piece_id) {
                    paint_source_lines(
                        painter,
                        sheet,
                        scale,
                        piece.pivot_mm,
                        &unit.preview_lines,
                        placement,
                    );
                }
            }
        }
    }
}

/// Maps a sheet point to the preview. Sheets use the document's top-left,
/// Y-down millimetres, so the preview reads like the Page it will become.
fn sheet_point(sheet: Rect, scale: f32, point: Point) -> Pos2 {
    Pos2::new(
        sheet.left() + point.x as f32 * scale,
        sheet.top() + point.y as f32 * scale,
    )
}

fn paint_source_lines(
    painter: &egui::Painter,
    sheet: Rect,
    scale: f32,
    pivot: Option<Point>,
    lines: &[Vec<Point>],
    placement: &sparkline_nesting::Placement,
) {
    let pivot = pivot.unwrap_or(Point { x: 0.0, y: 0.0 });
    let rotation = placement.transform.rotation_deg.to_radians();
    let (sin, cos) = rotation.sin_cos();
    let map = |point: Point| {
        let x = point.x - pivot.x;
        let y = point.y - pivot.y;
        let world = Point {
            x: pivot.x + x * cos - y * sin + placement.transform.translation_mm.x,
            y: pivot.y + x * sin + y * cos + placement.transform.translation_mm.y,
        };
        sheet_point(sheet, scale, world)
    };
    let stroke = Stroke::new(1.2, Color32::from_rgb(0, 170, 210));
    for line in lines {
        if line.len() > 1 {
            painter.add(egui::Shape::line(
                line.iter().copied().map(map).collect(),
                stroke,
            ));
        }
    }
}

fn draw_loop(
    painter: &egui::Painter,
    points: &[Point],
    map: &impl Fn(Point) -> Pos2,
    stroke: Stroke,
) {
    if points.len() < 2 {
        return;
    }
    let mut screen: Vec<_> = points.iter().copied().map(map).collect();
    screen.push(screen[0]);
    painter.add(egui::Shape::line(screen, stroke));
}

/// One caption column and one field width for every setting row.
#[derive(Clone, Copy)]
struct SettingsGrid {
    label: f32,
    field: f32,
}

impl SettingsGrid {
    const KEYS: [&'static str; 11] = [
        "nesting.objective",
        "nesting.spacing",
        "nesting.margin",
        "nesting.rotation",
        "nesting.destination",
        "nesting.quantity",
        "nesting.max_pages",
        "nesting.tolerance",
        "nesting.search_time",
        "nesting.custom_seconds",
        "nesting.memory",
    ];

    fn measure(ui: &egui::Ui) -> Self {
        let captions = Self::KEYS.map(|key| tr(ui.ctx(), key));
        // The widest caption on one line, as far as the column allows.
        let label =
            super::form_controls::label_column_width(ui, &captions.each_ref().map(String::as_str));
        let field = (ui.available_width() - label - ui.spacing().item_spacing.x).max(96.);
        Self { label, field }
    }
}

fn numeric_setting(
    ui: &mut egui::Ui,
    row: SettingsGrid,
    key: &str,
    field: crate::app::numeric_stepper::DragValue<'_>,
) {
    let caption = tr(ui.ctx(), key);
    super::form_controls::field_row(ui, row.label, &caption, |ui, caption| {
        super::form_controls::numeric_field(ui, field, row.field).labelled_by(caption);
    });
}

fn mm_row(
    ui: &mut egui::Ui,
    row: SettingsGrid,
    key: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
) {
    let decimals = super::ui::decimal_places(ui.ctx());
    numeric_setting(
        ui,
        row,
        key,
        crate::app::numeric_stepper::DragValue::new(value)
            .range(range)
            .speed(0.1)
            .fixed_decimals(decimals)
            .suffix(" mm"),
    );
}

fn count_row(
    ui: &mut egui::Ui,
    row: SettingsGrid,
    key: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
) {
    numeric_setting(
        ui,
        row,
        key,
        crate::app::numeric_stepper::DragValue::new(value)
            .range(range)
            .speed(1),
    );
}

/// A selector as wide as the numeric fields, on the same axis.
fn combo_row<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    row: SettingsGrid,
    key: &'static str,
    value: &mut T,
    choices: impl IntoIterator<Item = T>,
    label_key: impl Fn(T) -> &'static str,
) {
    let caption = tr(ui.ctx(), key);
    super::form_controls::field_row(ui, row.label, &caption, |ui, caption| {
        let selected = tr(ui.ctx(), label_key(*value));
        ui.spacing_mut().interact_size.y = super::form_controls::FIELD_HEIGHT;
        ui.spacing_mut().button_padding.y = 3.;
        let combo = egui::ComboBox::from_id_salt(key)
            .width(row.field)
            .truncate()
            .selected_text(selected.as_str())
            .show_ui(ui, |ui| {
                for choice in choices {
                    ui.selectable_value(value, choice, tr(ui.ctx(), label_key(choice)));
                }
            })
            .response;
        super::form_controls::describe_combo(combo, caption, &selected);
    });
}

#[cfg(test)]
mod handoff_tests {
    use super::*;
    use crate::document::Geometry;

    #[test]
    fn the_sheet_preview_keeps_the_page_way_up_738() {
        let sheet = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(200.0, 100.0));
        let top = sheet_point(sheet, 2.0, Point { x: 10.0, y: 5.0 });
        let lower = sheet_point(sheet, 2.0, Point { x: 10.0, y: 40.0 });
        assert_eq!(top, Pos2::new(120.0, 60.0));
        // Y grows downward as on the Page, so unrotated artwork is not mirrored.
        assert!(lower.y > top.y);
        assert_eq!(sheet_point(sheet, 2.0, Point { x: 0.0, y: 0.0 }), sheet.min);
    }

    #[track_caller]
    fn await_capture(app: &mut Studio, ctx: &egui::Context) {
        let started = Instant::now();
        loop {
            let _ = ctx.run(Default::default(), |ctx| app.nesting_window(ctx));
            let editor = app
                .nesting_editor
                .as_ref()
                .expect("Nesting editor closed while waiting for capture");
            if editor.capture.is_some() {
                eprintln!(
                    "Nesting capture wait completed after {:?}",
                    started.elapsed()
                );
                return;
            }
            let elapsed = started.elapsed();
            assert!(
                editor.capture_job.is_some(),
                "Nesting capture failed: {} (after {elapsed:?})",
                editor
                    .error
                    .as_deref()
                    .unwrap_or("worker stopped without a result")
            );
            assert!(
                elapsed < Duration::from_secs(15),
                "Nesting capture worker still pending after {elapsed:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[should_panic(expected = "Nesting capture failed: synthetic capture failure")]
    fn capture_wait_reports_the_error_received_from_the_worker() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let mut editor = NestingEditor::new(None, NestingSettings::default());
        editor.source_revision = app.revision;
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Err("synthetic capture failure".into())).unwrap();
        editor.capture_job = Some(CaptureJob {
            cancel: Arc::default(),
            rx,
        });
        app.nesting_editor = Some(editor);
        await_capture(&mut app, &ctx);
    }

    fn frame(ctx: &egui::Context, app: &mut Studio, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 800.))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| app.nesting_window(ctx))
    }

    fn text_center(output: &egui::FullOutput, text: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|entry| match &entry.shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                Some(shape.visual_bounding_rect().center())
            }
            _ => None,
        })
    }

    fn await_refusal(ctx: &egui::Context, app: &mut Studio) -> egui::FullOutput {
        let started = Instant::now();
        loop {
            let output = frame(ctx, app, Vec::new());
            let editor = app.nesting_editor.as_ref().unwrap();
            if editor.capture_job.is_none() {
                assert!(editor.capture.is_none());
                // One more pass so the report is laid out at its final size.
                drop(output);
                return frame(ctx, app, Vec::new());
            }
            assert!(started.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn open_line(app: &mut Studio, name: &str, y: f64) -> u64 {
        app.doc.add(
            name,
            Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0.0, 0.0]),
                    crate::document::Op::L([1.0, 1.0]),
                ],
            },
            [80., y],
            [40., 10.],
        )
    }

    #[test]
    fn outline_less_artwork_is_named_and_left_out_only_by_the_operator_689() {
        let (ctx, mut app, mut editor, _) = reviewed_history_fixture();
        let part = app.doc.objects[0].id;
        let open = open_line(&mut app, "Open seam", 20.);
        // An open line grouped with a piece travels with it and is not refused.
        let joined = open_line(&mut app, "Joined seam", 60.);
        app.doc.groups.push(crate::document::Group {
            parent_id: None,
            id: app.doc.next_group_id,
            location: crate::document::ArtworkLocation::Page(app.doc.active_page),
            name: "Part with seam".into(),
            member_ids: vec![part, joined],
            source: None,
        });
        app.doc.next_group_id += 1;
        let before = app.doc.clone();
        editor.requested_ids = vec![part, joined, open];
        app.finish_nesting_action(&ctx, editor, NestingAction::Recapture);
        let output = await_refusal(&ctx, &mut app);
        let editor = app.nesting_editor.as_ref().unwrap();
        assert_eq!(editor.outline_less_ids().collect::<Vec<_>>(), vec![open]);
        assert!(editor.error.as_ref().unwrap().contains("object:"));
        assert!(text_center(&output, "• Open seam").is_some());
        assert!(text_center(&output, "• Joined seam").is_none());
        let shown = |output: &egui::FullOutput, text: String| {
            assert!(text_center(output, &text).is_some(), "missing: {text}");
        };
        shown(
            &output,
            format!(
                "{} {}",
                tr(&ctx, "nesting.outline_less.marked.one"),
                tr(&ctx, "nesting.outline_less.hint")
            ),
        );
        shown(&output, counted(&ctx, "nesting.outline_less.carried", 1));
        let label = tr(&ctx, "nesting.outline_less.continue");
        let button = text_center(&output, &label).expect("no continue command");
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(button),
                egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        );
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: button,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        await_capture(&mut app, &ctx);
        let editor = app.nesting_editor.as_ref().unwrap();
        assert_eq!(editor.requested_ids, vec![part, joined]);
        assert_eq!(editor.excluded_outline_less, 1);
        assert!(editor.outline_less.is_none() && editor.error.is_none());
        assert_eq!(editor.capture.as_ref().unwrap().pieces.len(), 1);
        let output = frame(&ctx, &mut app, Vec::new());
        shown(
            &output,
            super::super::localization::text_with(
                &ctx,
                "nesting.pieces_summary",
                &[("pieces", "1".into()), ("elements", "2".into())],
            ),
        );
        shown(&output, counted(&ctx, "nesting.joined_pieces", 1));
        shown(&output, counted(&ctx, "nesting.outline_less.excluded", 1));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn nothing_can_continue_when_no_closed_shape_is_left_689() {
        let (ctx, mut app, mut editor, _) = reviewed_history_fixture();
        let first = open_line(&mut app, "First", 20.);
        let second = open_line(&mut app, "Second", 50.);
        editor.requested_ids = vec![first, second];
        app.finish_nesting_action(&ctx, editor, NestingAction::Recapture);
        let output = await_refusal(&ctx, &mut app);
        assert!(text_center(&output, &tr(&ctx, "nesting.outline_less.continue")).is_none());
        assert!(text_center(&output, &tr(&ctx, "cancel")).is_some());
        let editor = app.nesting_editor.as_mut().unwrap();
        assert_eq!(
            editor.outline_less_ids().collect::<Vec<_>>(),
            vec![first, second]
        );
        assert!(!editor.continue_without_outline_less());
        assert_eq!(editor.requested_ids, vec![first, second]);
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    fn reviewed_history_fixture() -> (egui::Context, Studio, NestingEditor, NestOutcome) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let path = std::env::temp_dir().join(format!(
            "sparkline-nesting-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        app.preferences_path = path.join("settings.json");
        app.doc = crate::document::Document::default();
        let id = app
            .doc
            .add("Part", Geometry::Rectangle, [20., 20.], [30., 20.]);
        let capture = nesting_host::capture_document(&app.doc, app.revision, &[id], 0.05).unwrap();
        let settings = NestingSettings::default();
        let mut request = capture.request(&settings).unwrap();
        request.work_budget.max_strategies = 1;
        let outcome = NestService
            .solve(
                &request,
                &sparkline_nesting::CancellationToken::default(),
                None,
            )
            .unwrap();
        assert!(outcome.complete);
        (
            ctx,
            app,
            NestingEditor::new(Some(capture), settings),
            outcome,
        )
    }

    #[test]
    fn sheet_labels_distinguish_repeated_names_and_hide_internal_keys() {
        use crate::app::localization::{set_locale, UiLocale};
        let (ctx, _, mut editor, _) = reviewed_history_fixture();
        let capture = Arc::make_mut(editor.capture.as_mut().unwrap());
        capture.job_pages.truncate(1);
        capture.job_pages[0].name = "A".to_owned();
        let mut second = capture.job_pages[0].clone();
        second.page_id += 1;
        capture.job_pages.push(second);
        let first = format!("existing-page:{}#1", capture.job_pages[0].page_id);
        let second = format!("existing-page:{}#1", capture.job_pages[1].page_id);
        set_locale(&ctx, UiLocale::Italian);
        assert_eq!(sheet_label(&ctx, capture, &first, 2), "Pagina 1 · A");
        assert_eq!(sheet_label(&ctx, capture, &second, 1), "Pagina 2 · A");
        assert_eq!(
            sheet_label(&ctx, capture, "page-template:0#2", 1),
            "Nuova pagina 2"
        );
        set_locale(&ctx, UiLocale::English);
        assert_eq!(sheet_label(&ctx, capture, &second, 1), "Page 2 · A");
        assert_eq!(
            sheet_label(&ctx, capture, "page-template:0#12", 1),
            "New page 12"
        );
        assert_eq!(sheet_label(&ctx, capture, "unknown", 3), "Page 3");
    }

    #[test]
    fn long_nesting_labels_leave_room_for_fit_and_preview_771() {
        use crate::app::localization::{set_locale, UiLocale};
        let (ctx, _, mut editor, mut outcome) = reviewed_history_fixture();
        let capture = Arc::make_mut(editor.capture.as_mut().unwrap());
        capture.job_pages[0].name = "Long sheet name ".repeat(6);
        let page = format!("existing-page:{}#1", capture.job_pages[0].page_id);
        outcome.placements[0].sheet_instance_id = page.clone();
        editor.proposals.push(outcome);
        for locale in [UiLocale::Italian, UiLocale::English] {
            set_locale(&ctx, locale);
            for width in [485., 610., 676.] {
                for filter in [None, Some(page.clone())] {
                    editor.selected_page = filter.clone();
                    let output = ctx.run(Default::default(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let column = ui.allocate_ui_with_layout(
                                Vec2::new(width, 570.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| editor.review_column(ui, 570.),
                            );
                            let actual = column.response.rect.width();
                            assert!(actual <= width + 1., "column {actual} exceeds {width}");
                        });
                    });
                    assert_eq!(filter, editor.selected_page);
                    assert!(text_center(&output, &tr(&ctx, "nesting.fit_preview")).is_some());
                }
            }
        }
    }

    #[test]
    fn proposal_counts_and_verification_are_readable_in_both_languages_771() {
        use crate::app::localization::{set_locale, UiLocale};
        let (ctx, _, _, mut outcome) = reviewed_history_fixture();
        for (locale, page, pages, copy, verified, pending) in [
            (
                UiLocale::Italian,
                "1 pagina",
                "2 pagine",
                "1 copia per tipo",
                "Verificata indipendentemente",
                "Verifica in attesa",
            ),
            (
                UiLocale::English,
                "1 page",
                "2 pages",
                "1 copy per type",
                "Independently verified",
                "Verification pending",
            ),
        ] {
            set_locale(&ctx, locale);
            outcome.objective.pages_used = 1;
            assert!(proposal_label(&ctx, &outcome, false).contains(page));
            assert!(proposal_label(&ctx, &outcome, true).ends_with(copy));
            outcome.objective.pages_used = 2;
            assert!(proposal_label(&ctx, &outcome, false).contains(pages));
            for (value, label) in [(true, verified), (false, pending)] {
                outcome.verification.verified = value;
                let out = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        proposal_summary(ui, &outcome, None);
                    });
                });
                assert!(text_center(&out, label).is_some());
                assert_eq!(
                    out.shapes
                        .iter()
                        .filter(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text().ends_with("mm²")))
                        .count(),
                    2
                );
            }
        }
    }

    #[test]
    fn worker_disconnect_and_cancellation_invalidate_queued_nesting_proposals() {
        let (ctx, app, mut editor, outcome) = reviewed_history_fixture();
        for cancelled in [false, true] {
            let (tx, rx) = mpsc::sync_channel(4);
            tx.send(SearchEvent::Proposal(Box::new(outcome.clone())))
                .unwrap();
            drop(tx);
            let control = NestingControl::default();
            if cancelled {
                control.request_cancel();
            }
            editor.calculated_settings = Some(editor.settings.clone());
            editor.elapsed = Some(Duration::from_secs(1));
            editor.job = Some(SearchJob {
                control,
                rx,
                progress: Arc::new(Mutex::new(None)),
            });
            editor.poll(&ctx);
            assert!(editor.job.is_none());
            assert!(editor.proposals.is_empty());
            assert!(editor.calculated_settings.is_none());
            assert!(editor.elapsed.is_none());
            assert_eq!(editor.error.is_some(), !cancelled);
        }
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn cancelled_finished_portfolio_cannot_restore_proposals_and_timing() {
        let (ctx, app, mut editor, outcome) = reviewed_history_fixture();
        let (tx, rx) = mpsc::sync_channel(4);
        tx.send(SearchEvent::Finished(
            Duration::from_secs(1),
            Ok(NestPortfolioOutcome {
                schema_version: outcome.schema_version,
                operation_id: outcome.operation_id.clone(),
                proposals: vec![outcome],
                stopped: false,
                timed_out: false,
                total_candidates_tested: 1,
            }),
        ))
        .unwrap();
        let control = NestingControl::default();
        control.request_cancel();
        editor.job = Some(SearchJob {
            control,
            rx,
            progress: Arc::new(Mutex::new(None)),
        });
        editor.poll(&ctx);
        assert!(editor.proposals.is_empty());
        assert!(editor.elapsed.is_none());
        assert!(editor.job.is_none());
        assert!(editor.error.is_none());
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn containment_toggle_recaptures_selected_outer_and_discards_review_without_mutation() {
        let (ctx, mut app, mut editor, outcome) = reviewed_history_fixture();
        let outer = app
            .doc
            .add("Outer", Geometry::Ellipse, [20., 20.], [40., 40.]);
        let inner = app
            .doc
            .add("Inner", Geometry::Ellipse, [25., 25.], [30., 30.]);
        let before = app.doc.clone();
        editor.requested_ids = vec![outer];
        editor.proposals.push(outcome);
        editor.settings.keep_internal_objects = true;
        app.finish_nesting_action(&ctx, editor, NestingAction::Recapture);
        await_capture(&mut app, &ctx);
        let mut editor = app.nesting_editor.take().unwrap();
        assert!(editor.proposals.is_empty());
        assert!(editor.calculated_settings.is_none());
        assert_eq!(
            editor.capture.as_ref().unwrap().pieces[0].member_ids,
            vec![outer.to_string(), inner.to_string()]
        );
        editor.settings.keep_internal_objects = false;
        app.finish_nesting_action(&ctx, editor, NestingAction::Recapture);
        await_capture(&mut app, &ctx);
        assert_eq!(
            app.nesting_editor
                .as_ref()
                .unwrap()
                .capture
                .as_ref()
                .unwrap()
                .pieces[0]
                .member_ids,
            vec![outer.to_string()]
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn settings_invalidation_clears_all_result_state_without_changing_document() {
        let (_ctx, app, mut editor, outcome) = reviewed_history_fixture();
        let before = app.doc.clone();
        editor.proposals.push(outcome);
        editor.elapsed = Some(Duration::from_secs(1));
        editor.calculated_settings = Some(editor.settings.clone());
        editor.mark_changed();
        assert!(editor.proposals.is_empty());
        assert!(editor.elapsed.is_none());
        assert!(editor.calculated_settings.is_none());
        assert_eq!(app.doc, before);
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn verified_apply_is_one_history_step_and_undo_redo_restore_complete_documents() {
        let (ctx, mut app, editor, outcome) = reviewed_history_fixture();
        let before = app.doc.clone();
        app.finish_nesting_action(
            &ctx,
            editor,
            NestingAction::Apply {
                outcome: Box::new(outcome),
            },
        );
        assert!(
            app.nesting_editor.is_none(),
            "publication failed: {}",
            app.notice
        );
        assert_eq!(app.history.undo.len(), 1);
        let published = app.doc.clone();
        assert_ne!(published, before);
        assert!(!app.selection.is_empty());
        for id in &app.selection {
            assert!(app.doc.objects.iter().any(|object| object.id == *id));
        }
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, published);
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn stale_apply_and_cancel_never_create_document_history() {
        let (ctx, mut app, editor, outcome) = reviewed_history_fixture();
        app.revision += 1;
        let before = app.doc.clone();
        app.finish_nesting_action(
            &ctx,
            editor,
            NestingAction::Apply {
                outcome: Box::new(outcome),
            },
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let editor = app
            .nesting_editor
            .take()
            .expect("stale draft remains reviewable");
        app.finish_nesting_action(&ctx, editor, NestingAction::Cancel);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.nesting_editor.is_none());
        let _ = std::fs::remove_dir_all(app.preferences_path.parent().unwrap());
    }

    #[test]
    fn proposal_strategy_names_never_expose_raw_solver_ids() {
        assert_eq!(
            proposal_strategy_key("sparkline-native-lbf/0.2.0/PageSpread"),
            "nesting.strategy.safe"
        );
        assert_eq!(
            proposal_strategy_key("sparkline-native-lbf/0.2.0/Area"),
            "nesting.strategy.area"
        );
        assert_eq!(
            proposal_strategy_key("sparkline-native-lbf/0.2.0/Raster"),
            "nesting.strategy.interlock"
        );
        assert_eq!(proposal_strategy_key("unknown"), "nesting.strategy.other");
    }

    #[test]
    fn explicit_generated_handoff_keeps_pieces_on_other_pages() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first_page = app.doc.active_page;
        let first = app
            .doc
            .add("First panel", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let second_page = app
            .doc
            .add_page(app.doc.active_job, "Second", [400., 400.], [0., 0.])
            .unwrap();
        app.doc.set_active_page(second_page).unwrap();
        let second = app
            .doc
            .add("Second panel", Geometry::Rectangle, [10., 10.], [25., 20.]);
        app.doc.set_active_page(first_page).unwrap();
        app.selection = [first, second].into_iter().collect();
        app.selected = Some(first);
        let before = app.doc.clone();
        app.begin_nesting_editor(&ctx);
        await_capture(&mut app, &ctx);
        assert_eq!(
            app.nesting_editor
                .as_ref()
                .unwrap()
                .capture
                .as_ref()
                .unwrap()
                .pieces
                .len(),
            1
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 450.));
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| app.nesting_window(ctx),
            );
        }
        let dialog = ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("nesting-modal-test-rect")))
            .unwrap();
        assert!(screen.contains_rect(dialog), "{dialog:?}");
        app.begin_nesting_for_ids(&ctx, vec![first, second]);
        await_capture(&mut app, &ctx);
        let capture = app
            .nesting_editor
            .as_ref()
            .unwrap()
            .capture
            .as_ref()
            .unwrap();
        assert_eq!(capture.pieces.len(), 2);
        let members: BTreeSet<_> = capture
            .source_units
            .values()
            .flat_map(|unit| unit.member_ids.iter().copied())
            .collect();
        assert_eq!(members, [first, second].into_iter().collect());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
