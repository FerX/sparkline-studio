//! Folding-carton side of the Box Designer.
//!
//! Shares the Box Designer window and its type selector, and nothing else: a
//! folding carton is one flat blank with cut and fold lines, not a set of
//! finger-jointed panels. Generation runs on a worker and only the result of
//! the current draft is shown; publication is one proposal through the
//! ordinary undoable transaction.

use super::{choice_row, count_row, mm_row, review_window, tr, BoxType};
use crate::app::preset_controls::{PresetControlsState, PresetEvent};
use crate::app::Studio;
use crate::carton_host::{
    self, CartonPublication, CartonPublicationOptions, FoldProcessing, FOLD_PALETTE_KEY,
};
use crate::carton_presets::CartonPreset;
use crate::preferences::Preferences;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use sparkline_box_design::carton::{
    flatten_path, fold_length, fold_model, generate_carton, resolve_construction, Board,
    CartonDefinition, CartonModel, CartonProposal, FoldModel, PanelKind, CARTON_SIDE_RANGE_MM,
    CARTON_THICKNESS_RANGE_MM,
};
use sparkline_box_design::{BoxError, CancellationToken};
use std::sync::mpsc;

/// Chord error of the preview polyline, in millimetres of the blank.
const PREVIEW_FLATTEN_MM: f64 = 0.05;
/// Gap between the blanks of one carton in the flat preview.
const PREVIEW_PIECE_GAP_MM: f64 = 10.0;
pub(super) const PREVIEW_MARGIN: f32 = 18.0;
pub(super) const CUT_STROKE: Color32 = Color32::from_rgb(0, 170, 210);
/// Seconds a played erection takes from flat to closed.
pub(super) const FOLD_PLAY_SECONDS: f32 = 5.0;
const FOLD_CONTROLS_HEIGHT: f32 = 34.0;
/// The two faces of the board in the folded view.
pub(super) const BOARD_OUTSIDE: [f32; 3] = [196.0, 154.0, 108.0];
const BOARD_INSIDE: [f32; 3] = [226.0, 204.0, 170.0];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CartonView {
    Flat,
    Folded,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FoldChoice {
    Score,
    Perforation,
}

struct GenerationJob {
    generation: u64,
    cancel: CancellationToken,
    rx: mpsc::Receiver<Result<CartonProposal, BoxError>>,
}

struct PublicationJob {
    rx: mpsc::Receiver<Result<CartonPublication, String>>,
}

/// A generated blank with the polylines the preview paints.
struct Review {
    proposal: CartonProposal,
    /// The outline of every blank, side by side in preview coordinates.
    outlines: Vec<Vec<[f64; 2]>>,
    /// Where each blank starts along X in the preview.
    offsets: Vec<f64>,
    /// Size of the first blank.
    size: [f64; 2],
    /// Size of all the blanks laid side by side.
    extent: [f64; 2],
    fold_length: f64,
    /// How the blank folds, or why that could not be worked out.
    folded: Result<FoldModel, String>,
}

impl Review {
    fn new(proposal: CartonProposal) -> Option<Self> {
        let piece = proposal.pieces.first()?;
        let size = [piece.bounds.max_x, piece.bounds.max_y];
        let (mut outlines, mut offsets) = (Vec::new(), Vec::new());
        let (mut next, mut tallest, mut folds) = (0.0, 0.0_f64, 0.0);
        for piece in &proposal.pieces {
            outlines.push(
                flatten_path(&piece.outline, PREVIEW_FLATTEN_MM)
                    .into_iter()
                    .map(|point| [point.x + next, point.y])
                    .collect(),
            );
            offsets.push(next);
            next += piece.bounds.max_x + PREVIEW_PIECE_GAP_MM;
            tallest = tallest.max(piece.bounds.max_y);
            folds += fold_length(piece);
        }
        let folded = fold_model(&proposal).map_err(|error| error.to_string());
        Some(Self {
            folded,
            proposal,
            outlines,
            offsets,
            size,
            extent: [next - PREVIEW_PIECE_GAP_MM, tallest],
            fold_length: folds,
        })
    }

    /// Whether every blank fits the Page, and whether any has to be turned.
    fn page_fit(&self, page: [f64; 2]) -> Option<bool> {
        let mut turned = false;
        for piece in &self.proposal.pieces {
            turned |= carton_host::blank_fit([piece.bounds.max_x, piece.bounds.max_y], page)?;
        }
        Some(turned)
    }
}

pub(in crate::app) enum CartonAction {
    None,
    Cancel,
    SwitchToBox,
    SwitchToPolyhedra,
    Apply(Box<CartonPublication>),
}

pub(in crate::app) struct CartonEditor {
    pub(in crate::app) open_model_choices: bool,
    pub(in crate::app) source_revision: u64,
    definition: CartonDefinition,
    fold: FoldChoice,
    /// The operator picked the fold processing: it no longer follows the board.
    fold_chosen: bool,
    perforation: [f64; 2],
    select_results: bool,
    generation: u64,
    needs_update: bool,
    job: Option<GenerationJob>,
    review: Option<Review>,
    refusal: Option<BoxError>,
    publication_job: Option<PublicationJob>,
    publication_error: Option<String>,
    page_size: Option<[f64; 2]>,
    preset_state: PresetControlsState,
    /// Preferences as they were before a preset was saved, renamed or deleted.
    preset_before: Option<Preferences>,
    preset_persistence_error: Option<String>,
    view: CartonView,
    /// Erection shown in the folded view, from 0 (flat) to 1 (closed).
    fold_progress: f32,
    /// Direction of a played erection: +1 closes, -1 opens.
    fold_playing: Option<f32>,
    /// Orbit of the folded view, in radians.
    fold_camera: [f32; 2],
}

fn default_definition() -> CartonDefinition {
    CartonDefinition {
        model: CartonModel::StraightTuck,
        board: Board::Paperboard,
        length: 100.0,
        width: 60.0,
        height: 150.0,
        thickness: 0.5,
        glue_flap: None,
        tuck: None,
        corner_radius: None,
        slot_width: None,
        external: false,
        lock_notches: false,
        thumb_notch: None,
        hang_hole: None,
        window: None,
        cells: None,
    }
}

fn model_key(model: CartonModel) -> &'static str {
    match model {
        CartonModel::StraightTuck => "carton.model.straight_tuck",
        CartonModel::ReverseTuck => "carton.model.reverse_tuck",
        CartonModel::Sleeve => "carton.model.sleeve",
        CartonModel::Slotted0201 => "carton.model.slotted_0201",
        CartonModel::HalfSlotted0200 => "carton.model.half_slotted_0200",
        CartonModel::FullOverlap0203 => "carton.model.full_overlap_0203",
        CartonModel::GluedTray => "carton.model.glued_tray",
        CartonModel::TrayWithLid => "carton.model.tray_with_lid",
        CartonModel::CreaseTest => "carton.model.crease_test",
        CartonModel::CrossDividers => "carton.model.cross_dividers",
        CartonModel::LockTray => "carton.model.lock_tray",
        CartonModel::Mailer0427 => "carton.model.mailer_0427",
        CartonModel::SnapLock0215 => "carton.model.snap_lock_0215",
        CartonModel::Pillow => "carton.model.pillow",
    }
}

fn carton_page_names(ctx: &egui::Context, proposal: &CartonProposal) -> Vec<String> {
    let model = proposal.definition.model;
    proposal
        .pieces
        .iter()
        .map(|piece| {
            let key = match (model, piece.id.as_str()) {
                (CartonModel::TrayWithLid, "base") => "carton.page.base",
                (CartonModel::TrayWithLid, "lid") => "carton.panel.lid",
                (CartonModel::CrossDividers, "long-divider") => "carton.page.length",
                (CartonModel::CrossDividers, "short-divider") => "carton.page.width",
                _ => model_key(model),
            };
            let name = tr(ctx, key);
            if proposal.definition.lock_notches {
                format!("{name} · {}", tr(ctx, "carton.lock_notches"))
            } else {
                name
            }
        })
        .collect()
}

fn divider_copies(definition: &CartonDefinition) -> [u8; 2] {
    let [columns, rows] = definition
        .cells
        .unwrap_or(sparkline_box_design::carton::DEFAULT_DIVIDER_CELLS);
    [rows.saturating_sub(1), columns.saturating_sub(1)]
}

fn model_note_key(model: CartonModel) -> &'static str {
    match model {
        CartonModel::StraightTuck => "carton.model.straight_tuck.note",
        CartonModel::ReverseTuck => "carton.model.reverse_tuck.note",
        CartonModel::Sleeve => "carton.model.sleeve.note",
        CartonModel::Slotted0201 => "carton.model.slotted_0201.note",
        CartonModel::HalfSlotted0200 => "carton.model.half_slotted_0200.note",
        CartonModel::FullOverlap0203 => "carton.model.full_overlap_0203.note",
        CartonModel::GluedTray => "carton.model.glued_tray.note",
        CartonModel::TrayWithLid => "carton.model.tray_with_lid.note",
        CartonModel::CreaseTest => "carton.model.crease_test.note",
        CartonModel::CrossDividers => "carton.model.cross_dividers.note",
        CartonModel::LockTray => "carton.model.lock_tray.note",
        CartonModel::Mailer0427 => "carton.model.mailer_0427.note",
        CartonModel::SnapLock0215 => "carton.model.snap_lock_0215.note",
        CartonModel::Pillow => "carton.model.pillow.note",
    }
}

fn board_key(board: Board) -> &'static str {
    match board {
        Board::Paperboard => "carton.board.paperboard",
        Board::Corrugated => "carton.board.corrugated",
    }
}

fn fold_key(fold: FoldChoice) -> &'static str {
    match fold {
        FoldChoice::Score => "carton.fold.score",
        FoldChoice::Perforation => "carton.fold.perforation",
    }
}

fn panel_key(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Front => "carton.panel.front",
        PanelKind::Back => "carton.panel.back",
        PanelKind::Side => "carton.panel.side",
        PanelKind::GlueFlap => "carton.panel.glue",
        PanelKind::Lid => "carton.panel.lid",
        PanelKind::Tuck => "carton.panel.tuck",
        PanelKind::DustFlap => "carton.panel.dust",
        PanelKind::Flap => "carton.panel.flap",
        PanelKind::Base => "carton.panel.base",
        PanelKind::CornerTab => "carton.panel.glue",
        PanelKind::LockTab => "carton.panel.lock_tab",
        PanelKind::InnerSide => "carton.panel.inner_side",
        PanelKind::LockSocket => "carton.panel.lock_socket",
        PanelKind::LockWing => "carton.panel.lock_wing",
        PanelKind::LockTongue => "carton.panel.lock_tongue",
        PanelKind::Header => "carton.panel.header",
    }
}

/// The message for a refused draft, naming the field to change.
fn refusal_key(error: &BoxError) -> &'static str {
    match error {
        BoxError::InvalidInput { field, .. } => match field.as_str() {
            "length" => "carton.invalid.length",
            "width" => "carton.invalid.width",
            "height" => "carton.invalid.height",
            "thickness" => "carton.invalid.thickness",
            "glue_flap" => "carton.invalid.glue_flap",
            "tuck" => "carton.invalid.tuck",
            "corner_radius" => "carton.invalid.corner_radius",
            "lock_notches" => "carton.invalid.lock_notches",
            "slot_width" => "carton.invalid.slot_width",
            "thumb_notch" => "carton.invalid.thumb_notch",
            "hang_hole" => "carton.invalid.hang_hole",
            "window" => "carton.invalid.window",
            "cells" => "carton.invalid.cells",
            _ => "carton.invalid.other",
        },
        _ => "carton.invalid.other",
    }
}

impl CartonEditor {
    pub(in crate::app) fn new(source_revision: u64) -> Self {
        let definition = default_definition();
        Self {
            open_model_choices: false,
            source_revision,
            fold: FoldChoice::Score,
            fold_chosen: false,
            perforation: [5.0, 3.0],
            select_results: true,
            generation: 0,
            needs_update: true,
            job: None,
            review: None,
            refusal: None,
            publication_job: None,
            publication_error: None,
            page_size: None,
            preset_state: PresetControlsState::menu(),
            preset_before: None,
            preset_persistence_error: None,
            view: CartonView::Flat,
            fold_progress: 1.0,
            fold_playing: None,
            fold_camera: DEFAULT_FOLD_CAMERA,
            definition,
        }
    }

    pub(in crate::app) fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.cancel();
        }
        self.publication_job = None;
    }

    /// Replace the draft, for the diagnostic bridge. The document is untouched.
    pub(in crate::app) fn set_definition(&mut self, definition: CartonDefinition) {
        self.definition = definition;
        self.follow_board();
        self.changed();
    }

    /// The draft as a preset stores it.
    fn preset(&self) -> CartonPreset {
        CartonPreset {
            definition: self.definition.clone(),
            fold: self.fold_processing(),
        }
    }

    /// Replace the draft with a loaded preset. The document is untouched.
    fn apply_preset(&mut self, preset: CartonPreset) {
        self.definition = preset.definition;
        // A recalled fold processing is a choice: it no longer follows the board.
        self.fold_chosen = true;
        self.fold = match preset.fold {
            FoldProcessing::Score => FoldChoice::Score,
            FoldProcessing::Perforation { cut_mm, skip_mm } => {
                self.perforation = [cut_mm, skip_mm];
                FoldChoice::Perforation
            }
        };
        self.changed();
    }

    fn preset_controls(&mut self, ui: &mut egui::Ui, preferences: &mut Preferences) {
        let before = preferences.clone();
        let mut draft = self.preset();
        match crate::app::preset_controls::show_preset_controls_with_loader(
            ui,
            preferences.display.language,
            preferences,
            crate::carton_presets::PRESET_NAMESPACE,
            &mut draft,
            &mut self.preset_state,
            crate::carton_presets::load_preset,
        ) {
            PresetEvent::None => {}
            PresetEvent::Loaded => {
                self.apply_preset(draft);
                self.preset_persistence_error = None;
            }
            PresetEvent::PreferencesChanged => {
                self.preset_before = Some(before);
                self.preset_persistence_error = None;
            }
        }
        if let Some(error) = &self.preset_persistence_error {
            crate::app::form_controls::error_details(ui, "preset.notice.failed", error);
        }
    }

    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.needs_update = true;
        self.publication_error = None;
    }

    fn follow_board(&mut self) {
        if !self.fold_chosen {
            self.fold = match FoldProcessing::recommended(self.definition.board) {
                FoldProcessing::Score => FoldChoice::Score,
                FoldProcessing::Perforation { cut_mm, skip_mm } => {
                    self.perforation = [cut_mm, skip_mm];
                    FoldChoice::Perforation
                }
            };
        }
    }

    fn fold_processing(&self) -> FoldProcessing {
        match self.fold {
            FoldChoice::Score => FoldProcessing::Score,
            FoldChoice::Perforation => FoldProcessing::Perforation {
                cut_mm: self.perforation[0],
                skip_mm: self.perforation[1],
            },
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.job.take() {
            match job.rx.try_recv() {
                Ok(result) => {
                    // Only the answer to the current draft is shown.
                    if job.generation == self.generation {
                        match result {
                            Ok(proposal) => {
                                self.review = Review::new(proposal);
                                self.refusal = None;
                            }
                            Err(BoxError::Cancelled) => {}
                            Err(error) => {
                                self.review = None;
                                self.refusal = Some(error);
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    if job.generation == self.generation {
                        self.review = None;
                        self.refusal = Some(BoxError::InvalidRequest {
                            message: "the carton worker stopped".into(),
                        });
                    }
                }
            }
        }
        if self.job.is_none() && self.needs_update {
            self.needs_update = false;
            let definition = self.definition.clone();
            let cancel = CancellationToken::new();
            let worker_cancel = cancel.clone();
            let (tx, rx) = mpsc::channel();
            let repaint = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(generate_carton(&definition, &worker_cancel));
                repaint.request_repaint();
            });
            self.job = Some(GenerationJob {
                generation: self.generation,
                cancel,
                rx,
            });
        }
        if self.job.is_some() || self.publication_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    /// Why the reviewed blank cannot be placed on the active Page, if it cannot.
    fn page_fit_warning(&self, ctx: &egui::Context) -> Option<String> {
        let review = self.review.as_ref()?;
        let page = self.page_size?;
        if review.page_fit(page).is_some() {
            return None;
        }
        let area = crate::box_host::usable_page_area(page);
        let measure = |value: f64| crate::app::ui::format_measurement(ctx, value);
        Some(crate::app::localization::text_with(
            ctx,
            "carton.page_fit",
            &[
                ("width", measure(review.size[0])),
                ("height", measure(review.size[1])),
                ("area_width", measure(area[0].max(0.0))),
                ("area_height", measure(area[1].max(0.0))),
            ],
        ))
    }

    pub(in crate::app) fn show(
        &mut self,
        ctx: &egui::Context,
        source: &crate::document::Document,
        preferences: &mut Preferences,
        project_input_blocked: bool,
    ) -> CartonAction {
        self.poll(ctx);
        self.page_size = source.active_page_record().ok().map(|page| page.size);
        let mut action = CartonAction::None;
        let viewport = ctx.screen_rect().size();
        let fullscreen = review_window::fullscreen(ctx);
        // The same window as the rectangular box: the type selector switches
        // the content, not the frame.
        let (width, height) = if fullscreen {
            (
                (viewport.x - 48.0).max(760.0),
                (viewport.y - 48.0).max(520.0),
            )
        } else {
            (
                (viewport.x - 48.0).clamp(760.0, 1120.0),
                (viewport.y - 48.0).clamp(520.0, 740.0),
            )
        };
        let title = tr(ctx, "box.title");
        let response = crate::app::form_controls::named_dialog(
            ctx,
            egui::Id::new("box-designer"),
            &title,
            |ui| {
                if project_input_blocked {
                    ui.disable();
                }
                ui.set_width(width);
                ui.set_height(height);
                let busy = self.publication_job.is_some();
                let row_height = (ui.text_style_height(&egui::TextStyle::Button)
                    + 2. * ui.spacing().button_padding.y)
                    .max(ui.spacing().interact_size.y);
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().interact_size.y = row_height;
                        let gap = ui.spacing().item_spacing.x;
                        let preset_width = crate::app::preset_controls::PRESET_MENU_WIDTH;
                        let heading_width = width - preset_width - row_height - 2. * gap;
                        ui.allocate_ui_with_layout(
                            Vec2::new(heading_width, 0.),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(heading_width);
                                ui.heading(&title);
                                ui.add_space(super::HEADER_GROUP_GAP);
                                match super::box_type_selector(ui, BoxType::FoldingCarton) {
                                    Some(BoxType::Rectangular) => {
                                        action = CartonAction::SwitchToBox
                                    }
                                    Some(BoxType::Polyhedra) => {
                                        action = CartonAction::SwitchToPolyhedra
                                    }
                                    _ => {}
                                }
                            },
                        );
                        ui.allocate_ui_with_layout(
                            Vec2::new(preset_width, 0.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| self.preset_controls(ui, preferences),
                        );
                        review_window::fullscreen_button(ui);
                    });
                });
                ui.add_space(super::HEADER_BOTTOM_GAP);
                ui.separator();
                let footer = crate::app::editor_footer::EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                let body_height = body.available_height().max(260.0);
                body.add_enabled_ui(!busy, |ui| {
                    ui.horizontal_top(|ui| {
                        let left_width = (width * 0.34).clamp(320.0, 390.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(left_width, body_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| self.settings_column(ui, body_height),
                        );
                        let divider = ui.allocate_response(
                            Vec2::new(1.0, body_height.max(1.0)),
                            Sense::hover(),
                        );
                        ui.painter().line_segment(
                            [divider.rect.center_top(), divider.rect.center_bottom()],
                            ui.visuals().widgets.noninteractive.bg_stroke,
                        );
                        let right_width = ui.available_width().max(280.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(right_width, body_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| self.review_column(ui, body_height),
                        );
                    });
                });
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(ctx, "carton.publishing"));
                    });
                }
                let page_fit = self.page_fit_warning(ctx);
                let reviewed = self.review.is_some() && !self.needs_update && self.job.is_none();
                let reason = match (&page_fit, reviewed) {
                    (Some(reason), _) => reason.clone(),
                    (None, false) if self.refusal.is_some() => tr(ctx, "carton.generate.fix_first"),
                    (None, false) => tr(ctx, "carton.generate.wait"),
                    (None, true) => String::new(),
                };
                let footer_action = footer.actions_with_text_and_reason(
                    ui,
                    reviewed && !busy && page_fit.is_none(),
                    &tr(ctx, "settings_cancel"),
                    &tr(ctx, "box.generate"),
                    &reason,
                );
                if footer_action.cancel {
                    action = CartonAction::Cancel;
                } else if footer_action.apply {
                    self.start_publication(ctx, source);
                }
            },
        );
        if project_input_blocked {
            return CartonAction::None;
        }
        if matches!(action, CartonAction::None) {
            if fullscreen && !response.any_popup_open && review_window::consume_escape(ctx) {
                // The first Escape only leaves full screen.
                review_window::set_fullscreen(ctx, false);
            } else if response.should_close()
                || (!response.any_popup_open && review_window::consume_escape(ctx))
            {
                action = CartonAction::Cancel;
            }
        }
        if !matches!(action, CartonAction::None) {
            self.cancel();
            return action;
        }
        self.finish_publication(ctx)
    }

    fn start_publication(&mut self, ctx: &egui::Context, source: &crate::document::Document) {
        let Some(review) = &self.review else {
            return;
        };
        let source = source.clone();
        let proposal = review.proposal.clone();
        let options = CartonPublicationOptions {
            fold: self.fold_processing(),
            select_results: self.select_results,
            page_names: carton_page_names(ctx, &proposal),
            cut_label: tr(ctx, "lab.kind.cut"),
            fold_label: tr(ctx, "carton.section.fold"),
        };
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(carton_host::propose_publication(
                &source, &proposal, &options,
            ));
            repaint.request_repaint();
        });
        self.publication_error = None;
        self.publication_job = Some(PublicationJob { rx });
    }

    fn finish_publication(&mut self, ctx: &egui::Context) -> CartonAction {
        let Some(job) = &self.publication_job else {
            return CartonAction::None;
        };
        match job.rx.try_recv() {
            Ok(Ok(publication)) => {
                self.publication_job = None;
                CartonAction::Apply(Box::new(publication))
            }
            Ok(Err(error)) => {
                self.publication_job = None;
                self.publication_error = Some(error);
                ctx.request_repaint();
                CartonAction::None
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.publication_job = None;
                self.publication_error = Some(tr(ctx, "box.family.worker_failed"));
                ctx.request_repaint();
                CartonAction::None
            }
            Err(mpsc::TryRecvError::Empty) => CartonAction::None,
        }
    }

    fn settings_column(&mut self, ui: &mut egui::Ui, body_height: f32) {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 8.0;
        let mut changed = false;
        egui::ScrollArea::vertical()
            .id_salt("carton-settings-scroll")
            .max_height(body_height.max(120.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Keep the fields clear of the scroll bar and the divider.
                ui.set_width((ui.available_width() - 12.0).max(1.0));
                changed |= self.model_settings(ui);
                changed |= self.dimension_settings(ui);
                changed |= self.construction_settings(ui);
                changed |= self.opening_settings(ui);
                if self.definition.model != CartonModel::CrossDividers {
                    self.fold_settings(ui);
                }
                crate::app::form_controls::section(ui, "box.section.output");
                ui.checkbox(&mut self.select_results, tr(ui.ctx(), "box.select_results"));
            });
        if changed {
            self.changed();
        }
    }

    fn model_settings(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::app::choice_tiles::{self, ChoiceDrawing};
        ui.add_space(4.);
        crate::app::form_controls::section_title(
            ui,
            format!(
                "{} ({})",
                tr(ui.ctx(), "carton.section.model"),
                CartonModel::ALL.len()
            ),
        );
        let before = self.definition.model;
        let choices = CartonModel::ALL.map(|model| {
            (
                model,
                tr(ui.ctx(), model_key(model)),
                ChoiceDrawing::Carton(model),
                true,
            )
        });
        let combo = choice_tiles::dropdown(
            ui,
            "carton-model",
            ui.available_width(),
            &mut self.definition.model,
            &choices,
            "",
        );
        if std::mem::take(&mut self.open_model_choices) {
            ui.memory_mut(|memory| memory.open_popup(combo.response.id.with("popup")));
            ui.ctx().request_repaint();
        }
        let shown = tr(ui.ctx(), model_key(self.definition.model));
        crate::app::form_controls::finish_named_combo_choice(
            combo,
            &tr(ui.ctx(), "carton.model"),
            &shown,
        )
        .on_hover_text(shown);
        crate::app::form_controls::note(ui, tr(ui.ctx(), model_note_key(self.definition.model)));
        if before == self.definition.model {
            return false;
        }
        // Another model has its own recommended construction and openings.
        if self.definition.external
            && (!self.definition.model.has_glue() || self.definition.model == CartonModel::Pillow)
        {
            let model = self.definition.model;
            self.definition.model = before;
            self.definition = sparkline_box_design::carton::internal_definition(&self.definition);
            self.definition.model = model;
        }
        self.definition.lock_notches = false;
        self.definition.thumb_notch = None;
        self.definition.hang_hole = None;
        self.definition.window = None;
        self.definition.cells = None;
        self.definition.glue_flap = None;
        self.definition.tuck = None;
        self.definition.corner_radius = None;
        self.definition.slot_width = None;
        true
    }

    fn dimension_settings(&mut self, ui: &mut egui::Ui) -> bool {
        crate::app::form_controls::section(ui, "carton.section.dimensions");
        let mut changed = false;
        let pillow = self.definition.model == CartonModel::Pillow;
        if self.definition.model.has_glue() && !pillow {
            // The same carton, read from the other side of the board.
            let mut external = self.definition.external;
            if ui
                .checkbox(&mut external, tr(ui.ctx(), "carton.external"))
                .changed()
            {
                let [length, width, height] = if external {
                    sparkline_box_design::carton::external_size(&self.definition)
                } else {
                    let inside =
                        sparkline_box_design::carton::internal_definition(&self.definition);
                    [inside.length, inside.width, inside.height]
                };
                self.definition.length = length;
                self.definition.width = width;
                self.definition.height = height;
                self.definition.external = external;
                changed = true;
            }
        }
        changed |= mm_row(
            ui,
            if pillow {
                "carton.pillow.length"
            } else {
                "carton.length"
            },
            &mut self.definition.length,
            CARTON_SIDE_RANGE_MM,
        );
        changed |= mm_row(
            ui,
            if pillow {
                "carton.pillow.width"
            } else {
                "carton.width"
            },
            &mut self.definition.width,
            CARTON_SIDE_RANGE_MM,
        );
        changed |= mm_row(
            ui,
            if pillow {
                "carton.pillow.height"
            } else {
                "carton.height"
            },
            &mut self.definition.height,
            CARTON_SIDE_RANGE_MM,
        );
        crate::app::form_controls::section(ui, "box.section.material");
        let before = self.definition.board;
        choice_row(ui, "carton.board", |ui, width| {
            let shown = tr(ui.ctx(), board_key(before));
            let combo = egui::ComboBox::from_id_salt("carton-board")
                .width(width)
                .truncate()
                .selected_text(&shown)
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for board in [Board::Paperboard, Board::Corrugated] {
                        let label = tr(ui.ctx(), board_key(board));
                        chosen |= ui
                            .selectable_value(&mut self.definition.board, board, label)
                            .clicked();
                    }
                    chosen
                });
            crate::app::form_controls::finish_named_combo_choice(
                combo,
                &tr(ui.ctx(), "carton.board"),
                &shown,
            )
        });
        if before != self.definition.board {
            self.follow_board();
            changed = true;
        }
        changed |= mm_row(
            ui,
            "box.thickness",
            &mut self.definition.thickness,
            CARTON_THICKNESS_RANGE_MM,
        );
        changed
    }

    /// Cells of cross dividers; thumb notch and window of the cartons that
    /// have a front wall.
    fn opening_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let model = self.definition.model;
        let mut changed = false;
        if model == CartonModel::CrossDividers {
            crate::app::form_controls::section(ui, "carton.section.cells");
            let chosen = self
                .definition
                .cells
                .unwrap_or(sparkline_box_design::carton::DEFAULT_DIVIDER_CELLS);
            let mut counts = chosen.map(u32::from);
            changed |= count_row(ui, "carton.cells.length", &mut counts[0]);
            changed |= count_row(ui, "carton.cells.width", &mut counts[1]);
            if changed {
                self.definition.cells =
                    Some(counts.map(|count| count.min(u32::from(u8::MAX)) as u8));
            }
            return changed;
        }
        if !model.has_window() {
            return false;
        }
        crate::app::form_controls::section(ui, "carton.section.openings");
        if model.has_tuck() {
            let mut notch = self.definition.thumb_notch.is_some();
            if ui
                .checkbox(&mut notch, tr(ui.ctx(), "carton.thumb_notch"))
                .changed()
            {
                self.definition.thumb_notch = notch.then_some(18.0);
                if notch {
                    // The header takes the edge the notch is cut in.
                    self.definition.hang_hole = None;
                }
                changed = true;
            }
            if let Some(diameter) = &mut self.definition.thumb_notch {
                changed |= mm_row(ui, "carton.thumb_notch.diameter", diameter, 0.0..=500.0);
            }
            let mut hang = self.definition.hang_hole.is_some();
            if ui
                .checkbox(&mut hang, tr(ui.ctx(), "carton.hang_hole"))
                .changed()
            {
                self.definition.hang_hole = hang.then_some(8.0);
                if hang {
                    self.definition.thumb_notch = None;
                }
                changed = true;
            }
            if let Some(diameter) = &mut self.definition.hang_hole {
                changed |= mm_row(ui, "carton.hang_hole.diameter", diameter, 0.0..=500.0);
                crate::app::form_controls::note(ui, tr(ui.ctx(), "carton.hang_hole.note"));
            }
        }
        let mut window = self.definition.window.is_some();
        if ui
            .checkbox(&mut window, tr(ui.ctx(), "carton.window"))
            .changed()
        {
            // Start from half the wall, a size every buildable carton admits.
            let inside = sparkline_box_design::carton::internal_definition(&self.definition);
            self.definition.window = window.then_some([
                (inside.length / 2.0).max(5.0),
                (inside.height / 3.0).max(5.0),
            ]);
            changed = true;
        }
        if let Some([width, height]) = &mut self.definition.window {
            changed |= mm_row(ui, "carton.window.width", width, 0.0..=2000.0);
            changed |= mm_row(ui, "carton.window.height", height, 0.0..=2000.0);
        }
        changed
    }

    fn construction_settings(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.definition.model.has_glue() && !self.definition.model.has_lock_slots() {
            return false;
        }
        crate::app::form_controls::section(ui, "carton.section.construction");
        let resolved = resolve_construction(&self.definition);
        let mut changed = false;
        let mut row = |ui: &mut egui::Ui, key: &str, shown: f64, slot: &mut Option<f64>| {
            let mut value = shown;
            if mm_row(ui, key, &mut value, 0.0..=500.0) {
                *slot = Some(value);
                changed = true;
            }
        };
        if self.definition.model.has_glue() {
            row(
                ui,
                if self.definition.model.is_tray() {
                    "carton.corner_tab"
                } else {
                    "carton.glue_flap"
                },
                resolved.glue_flap,
                &mut self.definition.glue_flap,
            );
        }
        if self.definition.model.has_tuck() {
            row(ui, "carton.tuck", resolved.tuck, &mut self.definition.tuck);
            row(
                ui,
                "carton.corner_radius",
                resolved.corner_radius,
                &mut self.definition.corner_radius,
            );
        }
        if self.definition.model.has_slots() || self.definition.model.has_lock_slots() {
            row(
                ui,
                "carton.slot_width",
                resolved.slot_width,
                &mut self.definition.slot_width,
            );
        }
        if self.definition.model.has_tuck() {
            changed |= ui
                .checkbox(
                    &mut self.definition.lock_notches,
                    tr(ui.ctx(), "carton.lock_notches"),
                )
                .changed();
        }
        let custom = self.definition.glue_flap.is_some()
            || self.definition.tuck.is_some()
            || self.definition.corner_radius.is_some()
            || self.definition.slot_width.is_some();
        if ui
            .add_enabled(
                custom,
                egui::Button::new(tr(ui.ctx(), "carton.recommended")),
            )
            .on_disabled_hover_text(tr(ui.ctx(), "carton.recommended.already"))
            .clicked()
        {
            self.definition.glue_flap = None;
            self.definition.tuck = None;
            self.definition.corner_radius = None;
            self.definition.slot_width = None;
            changed = true;
        }
        changed
    }

    /// Fold processing does not change the blank, only the new fold layer.
    fn fold_settings(&mut self, ui: &mut egui::Ui) {
        crate::app::form_controls::section(ui, "carton.section.fold");
        let before = self.fold;
        choice_row(ui, "carton.fold", |ui, width| {
            let shown = tr(ui.ctx(), fold_key(before));
            let combo = egui::ComboBox::from_id_salt("carton-fold")
                .width(width)
                .truncate()
                .selected_text(&shown)
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for fold in [FoldChoice::Score, FoldChoice::Perforation] {
                        let label = tr(ui.ctx(), fold_key(fold));
                        chosen |= ui.selectable_value(&mut self.fold, fold, label).clicked();
                    }
                    chosen
                });
            crate::app::form_controls::finish_named_combo_choice(
                combo,
                &tr(ui.ctx(), "carton.fold"),
                &shown,
            )
        });
        if before != self.fold {
            self.fold_chosen = true;
        }
        if self.fold == FoldChoice::Perforation {
            mm_row(ui, "carton.fold.cut", &mut self.perforation[0], 0.5..=50.0);
            mm_row(ui, "carton.fold.skip", &mut self.perforation[1], 0.5..=50.0);
        }
        crate::app::form_controls::note(ui, tr(ui.ctx(), "carton.fold.note"));
    }

    /// Show the folded view at one point of the erection, for the diagnostic
    /// bridge.
    pub(in crate::app) fn show_folded(&mut self, progress: f32) {
        self.view = CartonView::Folded;
        self.fold_playing = None;
        self.fold_progress = progress.clamp(0.0, 1.0);
    }

    /// Start or stop a played erection: it runs towards the farther end.
    fn toggle_fold_play(&mut self) {
        self.fold_playing = match self.fold_playing {
            Some(_) => None,
            None if self.fold_progress < 0.5 => Some(1.0),
            None => Some(-1.0),
        };
    }

    /// Advance a played erection by `seconds`; it stops by itself at the end.
    fn advance_fold(&mut self, seconds: f32) -> bool {
        let Some(direction) = self.fold_playing else {
            return false;
        };
        self.fold_progress =
            (self.fold_progress + direction * seconds / FOLD_PLAY_SECONDS).clamp(0.0, 1.0);
        if self.fold_progress <= 0.0 || self.fold_progress >= 1.0 {
            self.fold_playing = None;
        }
        true
    }

    /// Play button and erection slider of the folded view, on one line.
    fn fold_controls(&mut self, ui: &mut egui::Ui) {
        let seconds = ui.input(|input| input.stable_dt).min(0.1);
        if self.advance_fold(seconds) {
            ui.ctx().request_repaint();
        }
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), FOLD_CONTROLS_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let (icon, label) = if self.fold_playing.is_some() {
                    ("pause", "carton.fold_pause")
                } else {
                    ("play", "carton.fold_play")
                };
                let label = tr(ui.ctx(), label);
                if crate::app::icons::compact_button(ui, icon, &label, true).clicked() {
                    self.toggle_fold_play();
                }
                let caption = ui.label(tr(ui.ctx(), "carton.fold_progress"));
                let mut percent = self.fold_progress * 100.0;
                ui.spacing_mut().slider_width = (ui.available_width() - 240.0).clamp(120.0, 420.0);
                let slider = ui
                    .add(
                        egui::Slider::new(&mut percent, 0.0..=100.0)
                            .fixed_decimals(0)
                            .suffix(" %"),
                    )
                    .labelled_by(caption.id);
                if slider.changed() {
                    self.fold_playing = None;
                    self.fold_progress = percent / 100.0;
                }
                ui.weak(tr(ui.ctx(), "carton.fold_drag_hint"));
            },
        );
    }

    fn review_column(&mut self, ui: &mut egui::Ui, body_height: f32) {
        ui.set_width(ui.available_width());
        let prototype = self.definition.model.is_prototype() || self.definition.lock_notches;
        let dividers = self.definition.model == CartonModel::CrossDividers;
        let header_height = if dividers {
            self.view = CartonView::Flat;
            ui.label(tr(ui.ctx(), "carton.dividers.flat")).rect.height()
        } else if prototype {
            self.view = CartonView::Flat;
            ui.colored_label(ui.visuals().warn_fg_color, tr(ui.ctx(), "carton.prototype"))
                .rect
                .height()
        } else {
            crate::app::panel_tabs::strip(
                ui,
                "carton-review-tabs",
                &mut self.view,
                &[
                    (CartonView::Flat, tr(ui.ctx(), "carton.view.flat")),
                    (CartonView::Folded, tr(ui.ctx(), "carton.view.folded")),
                ],
            );
            crate::app::panel_tabs::HEIGHT
        };
        // Room for a two-line page warning under the drawing.
        let summary_height = 62.0;
        let folded = self.view == CartonView::Folded;
        let controls = if folded { FOLD_CONTROLS_HEIGHT } else { 0.0 };
        let canvas_height = (body_height - summary_height - header_height - controls).max(160.0);
        if folded {
            self.fold_controls(ui);
        } else {
            self.fold_playing = None;
        }
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), canvas_height),
            if folded {
                Sense::drag()
            } else {
                Sense::hover()
            },
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
        if folded {
            if response.dragged() {
                let delta = response.drag_delta();
                self.fold_camera[0] += delta.x * 0.01;
                self.fold_camera[1] = (self.fold_camera[1] + delta.y * 0.01).clamp(-1.5, 1.5);
            }
            if response.double_clicked() {
                self.fold_camera = DEFAULT_FOLD_CAMERA;
            }
            match self.review.as_ref().map(|review| &review.folded) {
                Some(Ok(model)) => paint_folded(
                    &painter,
                    rect,
                    model,
                    self.fold_progress,
                    self.fold_camera,
                    ui.visuals().dark_mode,
                ),
                Some(Err(_)) => {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(ui.ctx(), "carton.fold_unavailable"),
                        egui::FontId::proportional(13.0),
                        ui.visuals().weak_text_color(),
                    );
                }
                None => {}
            }
        } else if let Some(review) = &self.review {
            paint_blank(&painter, rect, review, ui.visuals().text_color());
        }
        ui.add_space(6.0);
        if let Some(error) = &self.publication_error {
            crate::app::form_controls::error_details(ui, "carton.publish_failed", error);
        } else if let Some(refusal) = &self.refusal {
            crate::app::form_controls::error_details(
                ui,
                match (self.definition.model, refusal) {
                    (CartonModel::Pillow, BoxError::InvalidInput { field, .. })
                        if field == "height" || field == "length" =>
                    {
                        "carton.invalid.pillow"
                    }
                    (CartonModel::SnapLock0215, BoxError::InvalidInput { field, .. })
                        if field == "length" || field == "width" =>
                    {
                        "carton.invalid.bottom"
                    }
                    _ => refusal_key(refusal),
                },
                &refusal.to_string(),
            );
        } else if let Some(warning) = self.page_fit_warning(ui.ctx()) {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        } else if let Some(review) = &self.review {
            let ctx = ui.ctx().clone();
            let measure = |value: f64| crate::app::ui::format_measurement(&ctx, value);
            let mut summary = if dividers {
                let [length, width] = divider_copies(&review.proposal.definition);
                crate::app::localization::text_with(
                    &ctx,
                    "carton.dividers.copies",
                    &[("length", length.to_string()), ("width", width.to_string())],
                )
            } else {
                crate::app::localization::text_with(
                    &ctx,
                    "carton.summary",
                    &[
                        ("width", measure(review.size[0])),
                        ("height", measure(review.size[1])),
                        ("folds", measure(review.fold_length)),
                    ],
                )
            };
            let turned = self
                .page_size
                .and_then(|page| review.page_fit(page))
                .unwrap_or(false);
            if turned {
                summary = format!("{summary} {}", tr(&ctx, "carton.summary.turned"));
            }
            crate::app::form_controls::note(ui, summary);
        }
    }
}

/// Orbit that shows the front, one side and the top of a closed carton.
const DEFAULT_FOLD_CAMERA: [f32; 2] = [0.6, -0.45];

/// One panel of the folded carton as the viewer sees it.
struct SeenPanel {
    points: Vec<Pos2>,
    fill: Color32,
}

/// How far a panel that ends up under another one is drawn inside it, in
/// millimetres: enough to tell which of two touching panels covers the other.
const TUCKED_UNDER_MM: f64 = 0.15;
const ORDER_TOLERANCE_MM: f64 = 1e-4;

fn newell_normal(points: &[[f64; 3]]) -> [f64; 3] {
    let mut normal = [0.0; 3];
    for index in 0..points.len() {
        let (a, b) = (points[index], points[(index + 1) % points.len()]);
        normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
        normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
        normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if length > 0.0 {
        normal.map(|value| value / length)
    } else {
        normal
    }
}

/// Whether panel `a` lies wholly behind panel `b` where they overlap on
/// screen. Depth grows towards the viewer.
fn lies_behind(a: &[[f64; 3]], b: &[[f64; 3]]) -> bool {
    let span = |points: &[[f64; 3]], axis: usize| {
        points
            .iter()
            .fold((f64::MAX, f64::MIN), |(low, high), point| {
                (low.min(point[axis]), high.max(point[axis]))
            })
    };
    for axis in 0..2 {
        let ((a_low, a_high), (b_low, b_high)) = (span(a, axis), span(b, axis));
        if a_high <= b_low + ORDER_TOLERANCE_MM || b_high <= a_low + ORDER_TOLERANCE_MM {
            return false;
        }
    }
    // The plane of one panel, with its normal towards the viewer, and the
    // signed distances of the other panel's corners from it.
    let sides = |plane: &[[f64; 3]], other: &[[f64; 3]]| -> Option<(f64, f64)> {
        let mut normal = newell_normal(plane);
        if normal[2].abs() < 1e-6 {
            return None;
        }
        if normal[2] < 0.0 {
            normal = normal.map(|value| -value);
        }
        Some(
            other
                .iter()
                .fold((f64::MAX, f64::MIN), |(low, high), point| {
                    let distance: f64 = (0..3).map(|k| (point[k] - plane[0][k]) * normal[k]).sum();
                    (low.min(distance), high.max(distance))
                }),
        )
    };
    sides(b, a).is_some_and(|(_, high)| high <= ORDER_TOLERANCE_MM)
        || sides(a, b).is_some_and(|(low, _)| low >= -ORDER_TOLERANCE_MM)
}

/// The order in which to paint the panels so that nearer ones cover farther
/// ones: exact where one panel is wholly behind another, by distance elsewhere.
fn draw_order(panels: &[Vec<[f64; 3]>]) -> Vec<usize> {
    let count = panels.len();
    let depth: Vec<f64> = panels
        .iter()
        .map(|points| points.iter().map(|p| p[2]).sum::<f64>() / points.len().max(1) as f64)
        .collect();
    let mut before = vec![false; count * count];
    for a in 0..count {
        for b in a + 1..count {
            let (ab, ba) = (
                lies_behind(&panels[a], &panels[b]),
                lies_behind(&panels[b], &panels[a]),
            );
            before[a * count + b] = ab && !ba;
            before[b * count + a] = ba && !ab;
        }
    }
    let mut remaining: Vec<usize> = (0..count).collect();
    let mut order = Vec::with_capacity(count);
    while !remaining.is_empty() {
        let farthest = |candidates: &mut dyn Iterator<Item = usize>| {
            candidates.min_by(|&a, &b| depth[a].total_cmp(&depth[b]))
        };
        let free = farthest(&mut remaining.iter().copied().filter(|&panel| {
            !remaining
                .iter()
                .any(|&other| other != panel && before[other * count + panel])
        }));
        // Panels that cover each other in a ring have no exact order.
        let Some(next) = free.or_else(|| farthest(&mut remaining.iter().copied())) else {
            break;
        };
        remaining.retain(|&panel| panel != next);
        order.push(next);
    }
    order
}

/// Turn the posed panels to the viewer: screen x and y in millimetres, depth
/// growing towards the viewer, and whether each panel shows its inner face.
fn seen_panels(
    model: &FoldModel,
    progress: f32,
    [yaw, pitch]: [f32; 2],
) -> Vec<(Vec<[f64; 3]>, bool, f64)> {
    let (sin_yaw, cos_yaw) = f64::from(yaw).sin_cos();
    let (sin_pitch, cos_pitch) = f64::from(pitch).sin_cos();
    let turn = |[x, y, z]: [f64; 3]| {
        // About the tube axis first, then tilted towards the viewer.
        let (x, z) = (x * cos_yaw + z * sin_yaw, -x * sin_yaw + z * cos_yaw);
        let (y, z) = (y * cos_pitch - z * sin_pitch, y * sin_pitch + z * cos_pitch);
        [x, y, z]
    };
    model
        .panels
        .iter()
        .zip(model.pose(f64::from(progress)))
        .map(|(panel, mut pose)| {
            let flat_area: f64 = (0..panel.outline.len())
                .map(|i| {
                    let (a, b) = (
                        panel.outline[i],
                        panel.outline[(i + 1) % panel.outline.len()],
                    );
                    a.x * b.y - b.x * a.y
                })
                .sum();
            // Panels that close under another one sit just inside it.
            let tucked_under = matches!(
                panel.kind,
                PanelKind::DustFlap | PanelKind::GlueFlap | PanelKind::Tuck
            ) || (panel.kind == PanelKind::Flap && panel.stage < 3);
            if tucked_under {
                let inward = newell_normal(&pose).map(|value| value * flat_area.signum());
                for point in &mut pose {
                    for axis in 0..3 {
                        point[axis] += inward[axis] * TUCKED_UNDER_MM;
                    }
                }
            }
            let seen: Vec<[f64; 3]> = pose.into_iter().map(turn).collect();
            // Signed areas before and after: the same sign means the viewer
            // looks at the face that points up on the flat blank, the inside.
            let area = |points: &mut dyn Iterator<Item = [f64; 2]>| {
                let points: Vec<[f64; 2]> = points.collect();
                (0..points.len())
                    .map(|i| {
                        let (a, b) = (points[i], points[(i + 1) % points.len()]);
                        a[0] * b[1] - b[0] * a[1]
                    })
                    .sum::<f64>()
            };
            let flat = area(&mut panel.outline.iter().map(|p| [p.x, p.y]));
            let shown = area(&mut seen.iter().map(|p| [p[0], p[1]]));
            let facing = if flat.abs() > 0.0 {
                (shown / flat).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            (seen, facing > 0.0, facing.abs())
        })
        .collect()
}

/// Paint the carton as a thin sheet at one point of its erection.
fn paint_folded(
    painter: &egui::Painter,
    rect: Rect,
    model: &FoldModel,
    progress: f32,
    camera: [f32; 2],
    dark: bool,
) {
    let seen = seen_panels(model, progress, camera);
    let all = || seen.iter().flat_map(|(points, _, _)| points.iter());
    let count = all().count().max(1) as f64;
    let mut center = [0.0; 3];
    for point in all() {
        for axis in 0..3 {
            center[axis] += point[axis] / count;
        }
    }
    // The enclosing sphere does not change with the orbit, so turning the
    // view never rescales it.
    let radius = all()
        .map(|p| {
            ((p[0] - center[0]).powi(2) + (p[1] - center[1]).powi(2) + (p[2] - center[2]).powi(2))
                .sqrt()
        })
        .fold(1e-6, f64::max);
    let room = (rect.width().min(rect.height()) / 2.0 - PREVIEW_MARGIN).max(10.0);
    let scale = f64::from(room) / radius;
    let order = draw_order(
        &seen
            .iter()
            .map(|(points, _, _)| points.clone())
            .collect::<Vec<_>>(),
    );
    let mut panels: Vec<Option<SeenPanel>> = seen
        .iter()
        .map(|(points, inside, facing)| {
            let base = if *inside { BOARD_INSIDE } else { BOARD_OUTSIDE };
            // Faces turned away from the viewer are darker.
            let light = 0.62 + 0.38 * *facing as f32;
            let channel = |value: f32| (value * light).round().clamp(0.0, 255.0) as u8;
            Some(SeenPanel {
                points: points
                    .iter()
                    .map(|p| {
                        Pos2::new(
                            rect.center().x + ((p[0] - center[0]) * scale) as f32,
                            rect.center().y + ((p[1] - center[1]) * scale) as f32,
                        )
                    })
                    .collect(),
                fill: Color32::from_rgb(channel(base[0]), channel(base[1]), channel(base[2])),
            })
        })
        .collect();
    let edge = if dark {
        Color32::from_rgb(60, 44, 28)
    } else {
        Color32::from_rgb(110, 84, 56)
    };
    // Farthest first: nearer panels cover the ones behind them.
    for panel in order.into_iter().filter_map(|index| panels[index].take()) {
        painter.add(egui::Shape::convex_polygon(
            panel.points,
            panel.fill,
            Stroke::new(1.0, edge),
        ));
    }
}

/// Prefer the centre, then try the gaps around interior cutouts. A small
/// panel without enough free space is clearer without a label.
fn panel_label_position(bounds: Rect, size: Vec2, cuts: &[Rect]) -> Option<Pos2> {
    let room = bounds.shrink2(Vec2::new(3., 2.) + size * 0.5);
    if room.is_negative() {
        return None;
    }
    [
        room.center(),
        room.center_bottom(),
        room.center_top(),
        room.left_center(),
        room.right_center(),
    ]
    .into_iter()
    .find(|center| {
        let label = Rect::from_center_size(*center, size).expand(2.);
        !cuts.iter().any(|cut| label.intersects(*cut))
    })
    .map(|center| center - size * 0.5)
}

/// Paint the blank fitted to the canvas: cuts as a closed line, folds dashed
/// in the fold layer's colour, each large enough panel with its name.
fn paint_blank(painter: &egui::Painter, rect: Rect, review: &Review, text: Color32) {
    let [width, height] = review.extent;
    if !(width > 0.0 && height > 0.0) {
        return;
    }
    let available = rect.size() - Vec2::splat(2.0 * PREVIEW_MARGIN);
    let scale = (available.x / width as f32)
        .min(available.y / height as f32)
        .max(0.01);
    let origin = rect.center() - Vec2::new(width as f32, height as f32) * scale / 2.0;
    let place =
        |x: f64, y: f64| Pos2::new(origin.x + x as f32 * scale, origin.y + y as f32 * scale);
    let [r, g, b] = FOLD_PALETTE_KEY.display_rgb();
    let fold_stroke = Stroke::new(1.2, Color32::from_rgb(r, g, b));
    let font = egui::FontId::proportional(11.0);
    let sheets = review
        .proposal
        .pieces
        .iter()
        .zip(&review.outlines)
        .zip(&review.offsets);
    for ((piece, outline), offset) in sheets {
        let points: Vec<Pos2> = outline
            .iter()
            .map(|point| place(point[0], point[1]))
            .collect();
        painter.add(egui::Shape::closed_line(
            points,
            Stroke::new(1.4, CUT_STROKE),
        ));
        let mut cut_bounds = Vec::with_capacity(piece.cuts.len());
        for cut in &piece.cuts {
            let points: Vec<Pos2> = flatten_path(cut, PREVIEW_FLATTEN_MM)
                .into_iter()
                .map(|point| place(point.x + offset, point.y))
                .collect();
            cut_bounds.push(Rect::from_points(&points));
            painter.add(egui::Shape::closed_line(
                points,
                Stroke::new(1.4, CUT_STROKE),
            ));
        }
        for curve in &piece.curved_folds {
            let points: Vec<_> = flatten_path(curve, PREVIEW_FLATTEN_MM)
                .into_iter()
                .map(|point| place(point.x + offset, point.y))
                .collect();
            painter.extend(egui::Shape::dashed_line(&points, fold_stroke, 6., 4.));
        }
        for fold in &piece.folds {
            painter.extend(egui::Shape::dashed_line(
                &[
                    place(fold.start.x + offset, fold.start.y),
                    place(fold.end.x + offset, fold.end.y),
                ],
                fold_stroke,
                6.0,
                4.0,
            ));
        }
        for panel in &piece.panels {
            let min = place(panel.bounds.min_x + offset, panel.bounds.min_y);
            let max = place(panel.bounds.max_x + offset, panel.bounds.max_y);
            // The slots occupy the top half of each flat divider.
            let min = if review.proposal.definition.model == CartonModel::CrossDividers {
                Pos2::new(min.x, (min.y + max.y) * 0.5)
            } else {
                min
            };
            // The centre of a deep bottom flap is close to the notch.
            // Label its unbroken band next to the hinge instead.
            let max = if matches!(panel.kind, PanelKind::LockSocket | PanelKind::LockTongue) {
                Pos2::new(max.x, min.y + (max.y - min.y) * 0.55)
            } else {
                max
            };
            // Strips without folds are not the bottom of anything.
            let key = match review.proposal.definition.model {
                CartonModel::CrossDividers if piece.id == "long-divider" => {
                    "carton.dividers.length"
                }
                CartonModel::CrossDividers => "carton.dividers.width",
                CartonModel::CreaseTest => "carton.panel.strip",
                _ => panel_key(panel.kind),
            };
            let label = tr(painter.ctx(), key);
            let galley = painter.layout_no_wrap(label, font.clone(), text);
            if let Some(position) =
                panel_label_position(Rect::from_min_max(min, max), galley.size(), &cut_bounds)
            {
                painter.galley(position, galley, text);
            }
        }
    }
}

impl Studio {
    /// Show the folding-carton side of the Box Designer, keeping the window.
    pub(in crate::app) fn open_carton_editor(&mut self, ctx: &egui::Context) {
        self.carton_editor = Some(CartonEditor::new(self.revision));
        self.notice = tr(ctx, "carton.ready");
    }

    pub(in crate::app) fn carton_editor_open(&self) -> bool {
        self.carton_editor.is_some()
    }

    /// Replace the open carton draft, for the diagnostic bridge.
    pub(in crate::app) fn set_carton_draft(&mut self, definition: CartonDefinition) -> bool {
        let Some(editor) = self.carton_editor.as_mut() else {
            return false;
        };
        editor.set_definition(definition);
        true
    }

    /// Show the folded view of the open carton, for the diagnostic bridge.
    pub(in crate::app) fn set_carton_fold(&mut self, progress: f32) -> bool {
        let Some(editor) = self.carton_editor.as_mut() else {
            return false;
        };
        editor.show_folded(progress);
        true
    }

    pub(in crate::app) fn carton_window(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.carton_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            editor.cancel();
            self.notice = tr(ctx, "box.document_changed");
            return;
        }
        let project_input_blocked = self.pending.is_some() || self.close_origin.is_some();
        let mut action = editor.show(ctx, &self.doc, &mut self.preferences, project_input_blocked);
        if let Some(before) = editor.preset_before.take() {
            if let Err(error) = crate::box_presets::persist_changes(
                &self.preferences_path,
                before,
                &mut self.preferences,
            ) {
                editor.preset_state = PresetControlsState::menu();
                editor.preset_persistence_error = Some(error.to_string());
                action = CartonAction::None;
            }
        }
        match action {
            CartonAction::None => self.carton_editor = Some(editor),
            CartonAction::Cancel => editor.cancel(),
            CartonAction::SwitchToPolyhedra => {
                editor.cancel();
                self.open_poly_editor(ctx, None);
            }
            CartonAction::SwitchToBox => {
                editor.cancel();
                self.begin_box_editor(ctx);
            }
            CartonAction::Apply(publication) => {
                editor.cancel();
                self.apply_carton_publication(ctx, *publication);
            }
        }
    }

    /// Adopt a finished carton through the shared document transaction.
    fn apply_carton_publication(&mut self, ctx: &egui::Context, publication: CartonPublication) {
        let revision_before = self.revision;
        let (rotated, fold_layer_created) = (publication.rotated, publication.fold_layer_created);
        self.adopt_artwork_proposal(publication.proposal);
        if self.revision == revision_before {
            return;
        }
        self.fit = true;
        let key = if !publication.has_folds {
            "carton.published.dividers"
        } else if publication.page_count > 1 {
            "carton.published.pair"
        } else {
            "carton.published"
        };
        let mut notice = tr(ctx, key);
        if rotated {
            notice = format!("{notice} {}", tr(ctx, "carton.published.turned"));
        }
        if !publication.has_folds {
            self.notice = notice;
            return;
        }
        let layer = if fold_layer_created {
            "carton.published.fold_layer_new"
        } else {
            "carton.published.fold_layer_kept"
        };
        self.notice = format!("{notice} {}", tr(ctx, layer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn illustrated_carton_picker_selects_the_model_and_discards_only_model_options() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(0);
        editor.definition.glue_flap = Some(12.);
        editor.definition.lock_notches = true;
        let length = editor.definition.length;
        editor.open_model_choices = true;
        let frame = |editor: &mut CartonEditor, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400., 850.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.model_settings(ui);
                    });
                },
            );
        };
        for _ in 0..4 {
            frame(&mut editor, vec![]);
        }
        let label = tr(&ctx, model_key(CartonModel::Slotted0201));
        assert!(label.starts_with("FEFCO 0201"));
        let pos = ctx
            .data(|data| data.get_temp::<Rect>(egui::Id::new(("choice-tile", label.as_str()))))
            .unwrap()
            .center();
        for pressed in [true, false] {
            frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(editor.definition.model, CartonModel::Slotted0201);
        assert!(!editor.definition.lock_notches);
        assert_eq!(editor.definition.length, length);
        assert!(editor.definition.glue_flap.is_none());
    }

    #[test]
    fn carton_label_avoids_the_hanging_hole_and_skips_tight_panels() {
        let panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(170., 44.));
        let size = Vec2::new(50., 14.);
        let hole = Rect::from_center_size(panel.center(), Vec2::splat(18.));
        assert_eq!(
            panel_label_position(panel, size, &[]),
            Some(panel.center() - size * 0.5)
        );
        let start = panel_label_position(panel, size, &[hole]).unwrap();
        let label = Rect::from_min_size(start, size);
        assert!(panel.contains_rect(label));
        assert!(!label.expand(2.).intersects(hole));
        assert_eq!(panel_label_position(panel, size, &[panel]), None);
        assert_eq!(panel_label_position(hole, size, &[]), None);
    }

    fn settle(editor: &mut CartonEditor, ctx: &egui::Context) {
        for _ in 0..500 {
            editor.poll(ctx);
            if editor.job.is_none() && !editor.needs_update {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the carton worker did not answer");
    }

    #[test]
    fn the_default_draft_is_reviewed_and_a_refused_one_names_its_field() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(7);
        settle(&mut editor, &ctx);
        let review = editor
            .review
            .as_ref()
            .expect("the default carton is buildable");
        assert!(review.size[0] > 300.0 && review.size[1] > 250.0);
        assert!(editor.refusal.is_none());

        editor.definition.tuck = Some(400.0);
        editor.changed();
        settle(&mut editor, &ctx);
        assert!(editor.review.is_none());
        assert_eq!(
            refusal_key(editor.refusal.as_ref().unwrap()),
            "carton.invalid.tuck"
        );
    }

    #[test]
    fn an_answer_to_an_older_draft_is_ignored() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(1);
        editor.poll(&ctx);
        // The draft changes while the first answer is on its way.
        editor.definition.model = CartonModel::Sleeve;
        editor.changed();
        settle(&mut editor, &ctx);
        let review = editor.review.as_ref().unwrap();
        assert_eq!(review.proposal.definition.model, CartonModel::Sleeve);
    }

    #[test]
    fn fold_processing_follows_the_board_until_the_operator_chooses() {
        let mut editor = CartonEditor::new(1);
        assert_eq!(editor.fold, FoldChoice::Score);
        editor.definition.board = Board::Corrugated;
        editor.follow_board();
        assert_eq!(editor.fold, FoldChoice::Perforation);
        assert_eq!(
            editor.fold_processing(),
            FoldProcessing::Perforation {
                cut_mm: 5.0,
                skip_mm: 3.0
            }
        );
        editor.fold = FoldChoice::Score;
        editor.fold_chosen = true;
        editor.definition.board = Board::Paperboard;
        editor.follow_board();
        editor.definition.board = Board::Corrugated;
        editor.follow_board();
        assert_eq!(editor.fold, FoldChoice::Score);
    }

    #[test]
    fn a_blank_larger_than_the_page_is_announced_with_both_sizes() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(1);
        settle(&mut editor, &ctx);
        editor.page_size = Some([2000.0, 2000.0]);
        assert!(editor.page_fit_warning(&ctx).is_none());
        editor.page_size = Some([200.0, 200.0]);
        let warning = editor
            .page_fit_warning(&ctx)
            .expect("the blank does not fit");
        assert!(warning.contains("190"), "{warning}");
    }

    #[test]
    fn every_model_board_fold_and_panel_has_its_text_in_both_languages() {
        let mut keys: Vec<&str> = Vec::new();
        for model in CartonModel::ALL {
            keys.push(model_key(model));
            keys.push(model_note_key(model));
        }
        keys.extend([Board::Paperboard, Board::Corrugated].map(board_key));
        keys.extend([FoldChoice::Score, FoldChoice::Perforation].map(fold_key));
        keys.extend(
            [
                PanelKind::Front,
                PanelKind::Back,
                PanelKind::Side,
                PanelKind::GlueFlap,
                PanelKind::Lid,
                PanelKind::Tuck,
                PanelKind::DustFlap,
                PanelKind::Flap,
                PanelKind::LockTab,
                PanelKind::InnerSide,
                PanelKind::LockSocket,
                PanelKind::LockWing,
                PanelKind::LockTongue,
                PanelKind::Header,
            ]
            .map(panel_key),
        );
        for locale in [
            crate::app::localization::UiLocale::English,
            crate::app::localization::UiLocale::Italian,
        ] {
            for key in &keys {
                let text = crate::app::localization::text_for(locale, key);
                assert_ne!(&text, key, "missing {key}");
            }
        }
    }

    fn application(ctx: &egui::Context) -> Studio {
        let mut app = Studio::initialize(ctx, false, None);
        app.doc.pages[0].size = [600.0, 600.0];
        app.saved = app.doc.clone();
        app
    }

    #[test]
    fn the_type_selector_swaps_the_two_editors_without_touching_the_document() {
        let ctx = egui::Context::default();
        let mut app = application(&ctx);
        let before = app.doc.clone();
        app.begin_box_editor(&ctx);
        let editor = app.box_editor.take().expect("the Box Designer opened");
        app.finish_box_action(&ctx, editor, super::super::BoxAction::SwitchToCarton);
        assert!(app.box_editor.is_none());
        assert!(app.carton_editor_open());
        app.cancel_box_editor();
        assert!(!app.carton_editor_open());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn generating_adds_one_page_with_cut_and_folds_and_one_undo_removes_it() {
        assert_single_carton_transaction(default_definition());
    }

    #[test]
    fn each_prototype_is_generated_and_undone_in_one_step() {
        for model in CartonModel::ALL
            .into_iter()
            .filter(|model| model.is_prototype() || *model == CartonModel::ReverseTuck)
        {
            let mut definition = default_definition();
            definition.model = model;
            definition.lock_notches = model == CartonModel::ReverseTuck;
            definition.height = 48.;
            assert_single_carton_transaction(definition);
        }
    }

    #[test]
    fn divider_counts_follow_the_opposite_axis_and_paired_pages_remain_atomic() {
        let mut definition = default_definition();
        definition.model = CartonModel::CrossDividers;
        definition.cells = Some([4, 3]);
        assert_eq!(divider_copies(&definition), [2, 3]);
        // The labels follow the axes, even when width exceeds length.
        definition.length = 70.;
        definition.width = 100.;
        definition.height = 35.;
        assert_single_carton_transaction(definition);
        let mut tray = default_definition();
        tray.model = CartonModel::TrayWithLid;
        tray.height = 30.;
        assert_single_carton_transaction(tray);
    }

    fn assert_single_carton_transaction(definition: CartonDefinition) {
        let ctx = egui::Context::default();
        let mut app = application(&ctx);
        let before = app.doc.clone();
        app.open_carton_editor(&ctx);
        let mut editor = app.carton_editor.take().unwrap();
        let model = definition.model;
        let dividers = model == CartonModel::CrossDividers;
        let pair = dividers || model == CartonModel::TrayWithLid;
        editor.select_results = !pair;
        editor.set_definition(definition);
        settle(&mut editor, &ctx);
        editor.start_publication(&ctx, &app.doc);
        let mut publication = None;
        for _ in 0..500 {
            if let CartonAction::Apply(done) = editor.finish_publication(&ctx) {
                publication = Some(*done);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let publication = publication.expect("the publication worker answered");
        assert_eq!(publication.fold_layer_created, !dividers);
        let count = if pair { 2 } else { 1 };
        app.fit = false;
        app.apply_carton_publication(&ctx, publication);
        assert!(app.fit);
        assert_eq!(app.doc.pages.len(), before.pages.len() + count);
        assert_eq!(
            app.doc.objects.len(),
            before.objects.len() + if dividers { 2 } else { 2 * count }
        );
        let name_key = if dividers {
            "carton.page.length"
        } else if pair {
            "carton.page.base"
        } else {
            model_key(model)
        };
        let page = app.doc.active_page_record().unwrap();
        assert!(page.name.starts_with(&tr(&ctx, name_key)));
        if dividers {
            assert_eq!(app.notice, tr(&ctx, "carton.published.dividers"));
            assert_eq!(
                app.doc.pages.last().unwrap().name,
                tr(&ctx, "carton.page.width")
            );
        } else if pair {
            assert!(app.notice.starts_with(&tr(&ctx, "carton.published.pair")));
        }
        let published = app.doc.clone();
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        assert_eq!(
            app.notice,
            app.notice_with(
                "workspace.notice.undo_page",
                &[("page", before.active_page_record().unwrap().name.clone())]
            )
        );
        app.redo_action();
        assert_eq!(app.doc, published);
        assert_eq!(
            app.notice,
            app.notice_with(
                "workspace.notice.redo_page",
                &[("page", published.active_page_record().unwrap().name.clone())]
            )
        );
        app.fail_notice("node.notice.failed", "retained failure");
        let failure = app.notice.clone();
        app.undo_action();
        assert_eq!(app.notice, failure);
    }

    #[test]
    fn a_played_erection_runs_to_the_farther_end_and_stops_by_itself() {
        let mut editor = CartonEditor::new(1);
        assert_eq!(editor.fold_progress, 1.0);
        assert!(!editor.advance_fold(1.0));
        editor.toggle_fold_play();
        // Closed: playing opens it.
        assert!(editor.advance_fold(FOLD_PLAY_SECONDS / 2.0));
        assert!((editor.fold_progress - 0.5).abs() < 1e-6);
        assert!(editor.fold_playing.is_some());
        editor.advance_fold(FOLD_PLAY_SECONDS);
        assert_eq!(editor.fold_progress, 0.0);
        assert!(editor.fold_playing.is_none());
        // Flat: playing closes it; a second press stops where it is.
        editor.toggle_fold_play();
        editor.advance_fold(FOLD_PLAY_SECONDS / 4.0);
        editor.toggle_fold_play();
        assert!(editor.fold_playing.is_none());
        assert!((editor.fold_progress - 0.25).abs() < 1e-6);
    }

    #[test]
    fn the_folded_view_shows_the_front_from_outside_and_keeps_its_scale_when_turned() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(1);
        settle(&mut editor, &ctx);
        let model = editor.review.as_ref().unwrap().folded.as_ref().unwrap();
        // Straight on, a closed carton shows the outer face of its front
        // panel and the inner face of the back one.
        let seen = seen_panels(model, 1.0, [0.0, 0.0]);
        for (panel, (_, inside, facing)) in model.panels.iter().zip(&seen) {
            match panel.kind {
                PanelKind::Front => assert!(!inside && *facing > 0.99),
                PanelKind::Back => assert!(*inside && *facing > 0.99),
                PanelKind::Side => assert!(*facing < 1e-6),
                _ => {}
            }
        }
        // Flat, every panel shows the same face.
        assert!(seen_panels(model, 0.0, [0.0, 0.0])
            .iter()
            .all(|(_, inside, _)| *inside));
        let radius = |camera: [f32; 2]| {
            let seen = seen_panels(model, 0.6, camera);
            let points: Vec<[f64; 3]> =
                seen.into_iter().flat_map(|(points, _, _)| points).collect();
            let count = points.len() as f64;
            let center: Vec<f64> = (0..3)
                .map(|axis| points.iter().map(|p| p[axis]).sum::<f64>() / count)
                .collect();
            points
                .iter()
                .map(|p| {
                    (0..3)
                        .map(|k| (p[k] - center[k]).powi(2))
                        .sum::<f64>()
                        .sqrt()
                })
                .fold(0.0, f64::max)
        };
        assert!((radius([0.0, 0.0]) - radius([1.1, -0.7])).abs() < 1e-6);
    }

    #[test]
    fn a_closed_carton_is_painted_with_its_inner_flaps_under_lid_and_walls() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(1);
        settle(&mut editor, &ctx);
        let model = editor.review.as_ref().unwrap().folded.as_ref().unwrap();
        for camera in [DEFAULT_FOLD_CAMERA, [0.2, -0.9], [1.2, -0.3]] {
            let seen: Vec<Vec<[f64; 3]>> = seen_panels(model, 1.0, camera)
                .into_iter()
                .map(|(points, _, _)| points)
                .collect();
            let order = draw_order(&seen);
            assert_eq!(order.len(), model.panels.len());
            let painted = |index: usize| order.iter().position(|&panel| panel == index).unwrap();
            // From above and in front the top lid and the front wall are seen.
            let top_lid = (0..seen.len())
                .filter(|&i| model.panels[i].kind == PanelKind::Lid)
                .min_by(|&a, &b| seen[a][0][1].total_cmp(&seen[b][0][1]))
                .unwrap();
            let front = model
                .panels
                .iter()
                .position(|panel| panel.kind == PanelKind::Front)
                .unwrap();
            for (index, panel) in model.panels.iter().enumerate() {
                match panel.kind {
                    PanelKind::DustFlap if lies_behind(&seen[index], &seen[top_lid]) => {
                        assert!(painted(index) < painted(top_lid), "{camera:?}");
                    }
                    PanelKind::Tuck => assert!(painted(index) < painted(front), "{camera:?}"),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn loading_a_preset_replaces_only_the_draft_and_keeps_its_fold_processing() {
        let ctx = egui::Context::default();
        let mut editor = CartonEditor::new(1);
        editor.definition.model = CartonModel::Slotted0201;
        editor.definition.board = Board::Corrugated;
        editor.definition.thickness = 3.0;
        editor.follow_board();
        editor.perforation = [7.0, 2.0];
        let saved = editor.preset();
        assert_eq!(
            saved.fold,
            FoldProcessing::Perforation {
                cut_mm: 7.0,
                skip_mm: 2.0
            }
        );

        let mut other = CartonEditor::new(1);
        settle(&mut other, &ctx);
        assert_eq!(other.fold, FoldChoice::Score);
        other.apply_preset(saved.clone());
        assert_eq!(other.preset(), saved);
        // The recalled processing stays when the board changes afterwards.
        other.definition.board = Board::Paperboard;
        other.follow_board();
        assert_eq!(other.fold, FoldChoice::Perforation);
        settle(&mut other, &ctx);
        let review = other.review.as_ref().expect("the preset is buildable");
        assert_eq!(review.proposal.definition.model, CartonModel::Slotted0201);
    }
}
