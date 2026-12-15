//! Dedicated rectangular-box editor, retaining the legacy Box Designer layout.
//!
//! The left column owns the four settings tabs.  The right column owns the
//! Design / 3D view / 2D pieces / Joints review tabs.  Generation is immutable,
//! cancellable and revision guarded; only a reviewed proposal can be published.

mod carton_editor;
mod poly_editor;
pub(super) use poly_editor::PolyEditor;
mod compartment_dimensions;
mod draft;
mod review_window;

pub(super) use carton_editor::CartonEditor;

use super::box_assembly::{AssemblyReviewState, SourcePart};
use super::box_split_editor::{SeamEdit, SeamRequest};
use super::preset_controls::{PresetControlsState, PresetEvent};
use super::Studio;
use crate::box_host::{
    self, BoxDocumentProposal, BoxPublicationNotice, BoxPublicationOptions, PreparedBoxGeometry,
};
use crate::preferences::Preferences;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use sparkline_box_design::{
    partition::{self, CellId, EvaluatedPartition, WallId},
    Axis, BoxDefinition, BoxHostAdapter, CancellationToken, CouponRequest, GenerateRequest,
    HandleAxis, InsetOpening, JointCouponDefinition, LidHandle, LidStyle, SeamMethod,
    SlotPlacement, SplitPolicy, WallLayout, WallLinks,
};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const PREVIEW_EDIT_DELAY: Duration = Duration::from_millis(300);
const AUTO_PREVIEW_LIMIT: Duration = Duration::from_secs(3);

fn tr(ctx: &egui::Context, key: &str) -> String {
    super::localization::text(ctx, key)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum SettingsTab {
    Box,
    Compartments,
    FingerJoints,
    Lid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReviewTab {
    Design,
    Assembly,
    Pieces,
    Joints,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DimensionBasis {
    Internal,
    ExternalBody,
    Compartments,
}

#[derive(Debug)]
enum BoxWorkerFailure {
    Cancelled,
    Failed(String),
}

impl From<&str> for BoxWorkerFailure {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

fn worker_result<T>(
    result: Result<T, String>,
    cancel: &CancellationToken,
) -> Result<T, BoxWorkerFailure> {
    if cancel.is_cancelled() {
        Err(BoxWorkerFailure::Cancelled)
    } else {
        result.map_err(BoxWorkerFailure::Failed)
    }
}

struct BoxGenerationResult {
    split_policy: Option<SplitPolicy>,
    split_paths: std::collections::BTreeMap<String, Vec<kurbo::BezPath>>,
    split_review: Result<sparkline_box_design::SplitReview, String>,
    geometry: Result<PreparedBoxGeometry, BoxWorkerFailure>,
}

struct GenerationJob {
    generation: u64,
    cancel: CancellationToken,
    rx: mpsc::Receiver<(u64, Duration, BoxGenerationResult)>,
}

struct PiecesReviewState {
    zoom: f32,
    pan: Vec2,
    fit_selected: bool,
}

impl Default for PiecesReviewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit_selected: false,
        }
    }
}

impl PiecesReviewState {
    fn fit_all(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.fit_selected = false;
    }

    fn fit_selected(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.fit_selected = true;
    }
}

struct JointCouponEditor {
    definition: JointCouponDefinition,
    generation: u64,
    proposal: Option<PreparedBoxGeometry>,
    error: Option<String>,
    pending_since: Option<Instant>,
    job: Option<CouponJob>,
}

struct CouponJob {
    generation: u64,
    cancel: CancellationToken,
    rx: mpsc::Receiver<(u64, Result<PreparedBoxGeometry, BoxWorkerFailure>)>,
}

impl JointCouponEditor {
    fn new(thickness: f64) -> Self {
        Self {
            definition: JointCouponDefinition {
                method: SeamMethod::Dovetail,
                thickness,
                pitch: 4.0 * thickness,
                depth: thickness / 2.0,
                clearance_from: 0.0,
                clearance_to: 0.2_f64.min(thickness / 4.0),
                clearance_step: 0.05,
            },
            generation: 1,
            proposal: None,
            error: None,
            pending_since: Some(Instant::now() - Duration::from_millis(120)),
            job: None,
        }
    }

    fn schedule(&mut self) {
        self.cancel_job();
        self.generation = self.generation.wrapping_add(1);
        self.pending_since = Some(Instant::now());
        self.error = None;
    }

    fn cancel_job(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.cancel();
        }
    }

    fn start_if_ready(&mut self, document_id: &str, document_revision: u64) -> bool {
        let Some(changed_at) = self.pending_since else {
            return false;
        };
        if changed_at.elapsed() < Duration::from_millis(120) {
            return false;
        }
        self.pending_since = None;
        let request = CouponRequest {
            operation_id: format!("box-coupon-{}", self.generation),
            document_id: document_id.to_owned(),
            document_revision,
            generation: self.generation,
            definition: self.definition.clone(),
        };
        let generation = request.generation;
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = BoxHostAdapter::default()
                .prepare_coupon(&request, &worker_cancel)
                .map_err(|error| error.to_string())
                .and_then(|publication| {
                    box_host::prepare_box_geometry(publication, &worker_cancel)
                });
            let _ = tx.send((generation, worker_result(result, &worker_cancel)));
        });
        self.job = Some(CouponJob {
            generation,
            cancel,
            rx,
        });
        true
    }

    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let received = self
            .job
            .as_ref()
            .map(|job| (job.generation, job.cancel.is_cancelled(), job.rx.try_recv()));
        let complete = match received {
            Some((expected, cancelled, Ok((generation, result)))) => Some((
                expected,
                (
                    generation,
                    if cancelled {
                        Err(BoxWorkerFailure::Cancelled)
                    } else {
                        result
                    },
                ),
            )),
            Some((expected, cancelled, Err(mpsc::TryRecvError::Disconnected))) => {
                self.job = None;
                if expected == self.generation {
                    self.proposal = None;
                    if !cancelled {
                        self.error = Some(tr(ctx, "box.worker_stopped"));
                    }
                }
                return true;
            }
            _ => None,
        };
        let Some((expected_generation, (generation, result))) = complete else {
            return false;
        };
        self.job = None;
        if generation == expected_generation && generation == self.generation {
            match result {
                Ok(proposal) => {
                    self.proposal = Some(proposal);
                    self.error = None;
                }
                Err(BoxWorkerFailure::Failed(error)) => {
                    self.proposal = None;
                    self.error = Some(error);
                }
                Err(BoxWorkerFailure::Cancelled) => {
                    self.proposal = None;
                }
            }
        }
        true
    }
}

#[derive(Clone)]
struct PartitionSnapshot {
    grid_size: Option<compartment_dimensions::GridSize>,
    layout: WallLayout,
    links: WallLinks,
    selected_cell: Option<CellId>,
    selected_wall: Option<WallId>,
    clear_dimension: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum DragTarget {
    Wall(WallId),
    /// The right (`Axis::X`) or bottom (`Axis::Y`) outer wall, which resizes
    /// the box when its dimensions come from the compartments.
    Edge(Axis),
}

struct DividerDrag {
    before: PartitionSnapshot,
    target: DragTarget,
    original_clear: f64,
    preview: Option<PartitionSnapshot>,
    /// Plan placement when the gesture started; an edge drag keeps it so the
    /// dragged wall follows the pointer instead of the plan refitting.
    anchor: PlanTransform,
    /// Clearances that put a dragged wall on the line of a parallel divider.
    align: Vec<f64>,
}

struct PartitionEditState {
    layout: WallLayout,
    links: WallLinks,
    selected_cell: Option<CellId>,
    selected_wall: Option<WallId>,
    history: Vec<PartitionSnapshot>,
    future: Vec<PartitionSnapshot>,
    grid_visible: bool,
    snap_enabled: bool,
    grid_step: f64,
    clear_dimension: f64,
    drag: Option<DividerDrag>,
    error: Option<String>,
    preview_error: Option<String>,
}

impl PartitionEditState {
    fn from_definition(definition: &BoxDefinition) -> Result<Self, String> {
        let layout = partition::canonical_layout(definition).map_err(|error| error.to_string())?;
        let links = match &definition.wall_links {
            Some(links) => partition::remap_links(links, &layout),
            None => partition::default_links(&layout),
        }
        .map_err(|error| error.to_string())?;
        let evaluated = partition::evaluate(
            &layout,
            definition.width,
            definition.depth,
            definition.thickness,
        )
        .map_err(|error| error.to_string())?;
        Ok(Self {
            selected_cell: evaluated.cells.first().map(|cell| cell.id),
            selected_wall: None,
            layout,
            links,
            history: Vec::new(),
            future: Vec::new(),
            grid_visible: true,
            snap_enabled: true,
            grid_step: 5.0,
            clear_dimension: 0.0,
            drag: None,
            error: None,
            preview_error: None,
        })
    }

    fn snapshot(&self) -> PartitionSnapshot {
        PartitionSnapshot {
            grid_size: None,
            layout: self.layout.clone(),
            links: self.links.clone(),
            selected_cell: self.selected_cell,
            selected_wall: self.selected_wall,
            clear_dimension: self.clear_dimension,
        }
    }

    fn restore(&mut self, snapshot: PartitionSnapshot) {
        self.layout = snapshot.layout;
        self.links = snapshot.links;
        self.selected_cell = snapshot.selected_cell;
        self.selected_wall = snapshot.selected_wall;
        self.clear_dimension = snapshot.clear_dimension;
        self.drag = None;
        self.error = None;
    }
}

impl GenerationJob {
    fn cancel(&self) {
        self.cancel.cancel();
    }
}

struct BoxPublicationJob {
    cancel: CancellationToken,
    rx: mpsc::Receiver<Result<BoxDocumentProposal, String>>,
}

pub(super) struct BoxEditor {
    family_id: Option<String>,
    refresh_copies: bool,
    copy_count: usize,
    publication_job: Option<BoxPublicationJob>,
    /// Size of the Page that will receive the pieces, read on every frame.
    page_size: Option<[f64; 2]>,
    source_revision: u64,
    document_id: String,
    settings_tab: SettingsTab,
    /// Opens the lid style list on the next frame (diagnostic bridge).
    open_lid_choices: bool,
    review_tab: ReviewTab,
    dimension_basis: DimensionBasis,
    compartment_headroom: f64,
    definition: BoxDefinition,
    generation: u64,
    dirty: bool,
    job: Option<GenerationJob>,
    proposal: Option<PreparedBoxGeometry>,
    error: Option<String>,
    last_calculation: Option<Duration>,
    preview_due: Option<Instant>,
    select_results: bool,
    group_panels: bool,
    show_part_ids: bool,
    create_assembly_page: bool,
    open_nesting_after: bool,
    /// The operator picked the other box type in the header.
    switch_type: Option<BoxType>,
    preset_state: PresetControlsState,
    preset_before: Option<Preferences>,
    preset_persistence_error: Option<String>,
    /// Recent generations, loaded by the owning Studio when the editor opens.
    history: Option<HistoryView>,
    history_clear_requested: bool,
    history_reveal: bool,
    partition: PartitionEditState,
    split_review: Option<sparkline_box_design::SplitReview>,
    seam_request: Option<SeamRequest>,
    seam_position: f64,
    seam_drag: Option<(String, f64)>,
    seam_anchor: Option<(Pos2, f64)>,
    seam_candidate: Option<(String, f64)>,
    split_paths: std::collections::BTreeMap<String, Vec<kurbo::BezPath>>,
    selected_split_parent: Option<String>,
    selected_split_seam: Option<String>,
    coupon_editor: Option<JointCouponEditor>,
    assembly_review: AssemblyReviewState,
    pieces_review: PiecesReviewState,
}

impl BoxEditor {
    pub(super) fn new(document_id: String, source_revision: u64) -> Self {
        let definition = crate::commands::boxes::default_definition();
        let partition = PartitionEditState::from_definition(&definition)
            .expect("default box partition must be valid");
        Self {
            family_id: None,
            refresh_copies: false,
            copy_count: 0,
            publication_job: None,
            page_size: None,
            source_revision,
            document_id,
            settings_tab: SettingsTab::Box,
            open_lid_choices: false,
            review_tab: ReviewTab::Design,
            dimension_basis: DimensionBasis::Internal,
            compartment_headroom: 0.,
            definition,
            generation: 0,
            dirty: true,
            job: None,
            proposal: None,
            error: None,
            last_calculation: None,
            preview_due: None,
            select_results: true,
            group_panels: true,
            show_part_ids: true,
            create_assembly_page: false,
            open_nesting_after: false,
            switch_type: None,
            preset_state: PresetControlsState::menu(),
            preset_before: None,
            preset_persistence_error: None,
            history: None,
            history_clear_requested: false,
            history_reveal: false,
            partition,
            split_review: None,
            seam_request: None,
            seam_position: 0.0,
            seam_drag: None,
            seam_anchor: None,
            seam_candidate: None,
            split_paths: Default::default(),
            selected_split_parent: None,
            selected_split_seam: None,
            coupon_editor: None,
            assembly_review: AssemblyReviewState::default(),
            pieces_review: PiecesReviewState::default(),
        }
    }

    fn cancel(&mut self) {
        self.cancel_review_gestures();
        self.preview_due = None;
        if let Some(job) = self.publication_job.take() {
            job.cancel.cancel();
        }
        if let Some(job) = self.job.take() {
            job.cancel();
        }
        if let Some(coupon) = &mut self.coupon_editor {
            coupon.cancel_job();
        }
        self.generation = self.generation.wrapping_add(1);
    }

    fn automatic_preview(&self) -> bool {
        self.last_calculation
            .is_none_or(|elapsed| elapsed <= AUTO_PREVIEW_LIMIT)
    }

    fn run_scheduled_preview(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(due) = self.preview_due else { return };
        if self.job.is_some() || self.publication_job.is_some() {
            return;
        }
        if now < due {
            ctx.request_repaint_after(due - now);
        } else {
            self.start_generation(ctx);
        }
    }

    fn start_generation(&mut self, ctx: &egui::Context) {
        debug_assert!(self.job.is_none());
        self.preview_due = None;
        self.generation = self.generation.wrapping_add(1);
        self.proposal = None;
        self.error = None;
        self.dirty = false;
        let mut request = self.request();
        let seam_request = self.seam_request.take();
        let generation = request.generation;
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let create_sheet = self.create_assembly_page;
        let sheet_text = reference_sheet_text(ctx);
        std::thread::spawn(move || {
            let started = Instant::now();
            let edit_result =
                seam_request.map_or(Ok(()), |edit| edit.apply(&mut request, &worker_cancel));
            // Keep the pre-split review even if manufacturing fails, so the
            // operator can correct a rejected seam without publishing it.
            let split_review = sparkline_box_design::review_splits(&request, &worker_cancel)
                .map_err(|error| error.to_string());
            let review_validation = if request.definition.split.is_some() {
                match &split_review {
                    Ok(review) if review.panels.iter().all(|panel| panel.valid) => Ok(()),
                    Ok(review) => Err(review
                        .panels
                        .iter()
                        .flat_map(|panel| &panel.diagnostics)
                        .map(|diagnostic| diagnostic.message.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")),
                    Err(error) => Err(error.clone()),
                }
            } else {
                Ok(())
            };
            let result = edit_result.and(review_validation).and_then(|()| {
                BoxHostAdapter::default()
                    .prepare(&request, &worker_cancel)
                    .map_err(|error| error.to_string())
                    .and_then(|publication| {
                        let mut prepared =
                            box_host::prepare_box_geometry(publication, &worker_cancel)?;
                        if create_sheet {
                            prepared.reference_sheets = crate::box_reference_sheet::prepare(
                                &prepared,
                                &request.definition,
                                &sheet_text,
                                &worker_cancel,
                            )?;
                        }
                        Ok(prepared)
                    })
            });
            let split_paths = split_review
                .as_ref()
                .ok()
                .map(|review| {
                    review
                        .panels
                        .iter()
                        .map(|panel| {
                            let paths = std::iter::once(&panel.source_panel.outer)
                                .chain(panel.source_panel.holes.iter())
                                .map(box_host::contour_bez_path)
                                .collect::<Result<Vec<_>, _>>()?;
                            Ok((panel.panel_id.clone(), paths))
                        })
                        .collect::<Result<std::collections::BTreeMap<_, _>, String>>()
                })
                .transpose();
            let (split_paths, result) = match split_paths {
                Ok(paths) => (paths.unwrap_or_default(), result),
                Err(error) => (Default::default(), Err(error)),
            };
            let result = BoxGenerationResult {
                split_paths,
                split_policy: request.definition.split,
                split_review,
                geometry: worker_result(result, &worker_cancel),
            };
            let _ = tx.send((generation, started.elapsed(), result));
        });
        self.job = Some(GenerationJob {
            generation,
            cancel,
            rx,
        });
        ctx.request_repaint();
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let received = self
            .job
            .as_ref()
            .map(|job| (job.generation, job.cancel.is_cancelled(), job.rx.try_recv()));
        let complete = match received {
            Some((expected, cancelled, Ok((generation, elapsed, mut result)))) => {
                if cancelled {
                    result.geometry = Err(BoxWorkerFailure::Cancelled);
                }
                Some((expected, (generation, elapsed, result)))
            }
            Some((expected, cancelled, Err(mpsc::TryRecvError::Disconnected))) => {
                self.job = None;
                if expected == self.generation {
                    self.proposal = None;
                    self.dirty = true;
                    if !cancelled {
                        self.error = Some(tr(ctx, "box.worker_stopped"));
                    }
                }
                ctx.request_repaint();
                return;
            }
            _ => None,
        };
        if let Some((expected_generation, (generation, elapsed, result))) = complete {
            self.job = None;
            if generation == expected_generation && generation == self.generation {
                if matches!(&result.geometry, Err(BoxWorkerFailure::Cancelled)) {
                    self.dirty = true;
                    ctx.request_repaint();
                    return;
                }
                self.last_calculation = Some(elapsed);
                self.split_paths = result.split_paths;
                self.definition.split = result.split_policy;
                self.split_review = result.split_review.ok();
                match result.geometry {
                    Ok(proposal) => {
                        self.seam_candidate = None;
                        self.sync_selected_seam_position();
                        let parts =
                            match review_parts(&proposal, self.canonical_definition().thickness) {
                                Ok(parts) => parts,
                                Err(error) => {
                                    self.error = Some(error);
                                    self.assembly_review.clear();
                                    self.proposal = None;
                                    return;
                                }
                            };
                        self.assembly_review.adopt(generation, parts);
                        self.pieces_review.fit_all();
                        self.proposal = Some(proposal);
                        self.error = None;
                    }
                    Err(BoxWorkerFailure::Failed(error)) => {
                        self.error = Some(error);
                    }
                    Err(BoxWorkerFailure::Cancelled) => {}
                }
            }
            ctx.request_repaint();
        } else if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    fn show(
        &mut self,
        ctx: &egui::Context,
        source: &crate::document::Document,
        preferences: &mut Preferences,
        project_input_blocked: bool,
    ) -> BoxAction {
        self.poll(ctx);
        self.page_size = source.active_page_record().ok().map(|page| page.size);
        let owner_blocked = project_input_blocked || self.coupon_editor.is_some();
        if owner_blocked {
            self.cancel_review_gestures();
        } else {
            self.cancel_review_gesture_on_escape(ctx);
            if self.publication_job.is_some() && review_window::consume_escape(ctx) {
                self.cancel();
                return BoxAction::Cancel;
            }
        }
        let mut action = BoxAction::None;
        let viewport = ctx.screen_rect().size();
        // Full screen fills the program window up to the shared margin; the
        // normal size keeps its limits.
        let fullscreen = review_window::fullscreen(ctx);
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
        let response =
            super::form_controls::named_dialog(ctx, egui::Id::new("box-designer"), &title, |ui| {
                if owner_blocked {
                    ui.disable();
                }
                ui.set_width(width);
                ui.set_height(height);
                let footer = ui
                    .add_enabled_ui(self.publication_job.is_none(), |ui| {
                        // One header line. Every control is as tall as a button, so
                        // title, captions, selectors and actions share one centre
                        // line instead of each sitting at its own height.
                        let row_height = (ui.text_style_height(&egui::TextStyle::Button)
                            + 2. * ui.spacing().button_padding.y)
                            .max(ui.spacing().interact_size.y);
                        let gap = ui.spacing().item_spacing.x;
                        let preset_width = super::preset_controls::PRESET_MENU_WIDTH;
                        let heading_width = width - preset_width - 2. * row_height - 3. * gap;
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().interact_size.y = row_height;
                            ui.allocate_ui_with_layout(
                                Vec2::new(heading_width, 0.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_min_width(heading_width);
                                    if heading_width < 365. {
                                        ui.heading(&title);
                                        ui.horizontal(|ui| {
                                            self.switch_type =
                                                box_type_selector(ui, BoxType::Rectangular);
                                        });
                                    } else {
                                        ui.horizontal(|ui| {
                                            ui.heading(&title);
                                            ui.add_space(HEADER_GROUP_GAP);
                                            self.switch_type =
                                                box_type_selector(ui, BoxType::Rectangular);
                                        });
                                    }
                                },
                            );
                            ui.allocate_ui_with_layout(
                                Vec2::new(preset_width, 0.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| self.preset_controls(ui, preferences),
                            );
                            // Last in the group that recalls settings.
                            self.history_button(ui);
                            review_window::fullscreen_button(ui);
                        });
                        ui.add_space(HEADER_BOTTOM_GAP);
                        ui.separator();
                        let footer = super::editor_footer::EditorFooter::reserve(ui);
                        let mut body = footer.body(ui);
                        let body_height = body.available_height().max(260.0);
                        body.horizontal_top(|ui| {
                            let left_width = (width * 0.34).clamp(320.0, 390.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(left_width, body_height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| self.settings_column(ui, body_height),
                            );
                            self.review_divider(ui, body_height);
                            let right_width = ui.available_width().max(280.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(right_width, body_height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| self.review_column(ui, body_height),
                            );
                        });
                        footer
                    })
                    .inner;
                if self.publication_job.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(ctx, "box.family.preparing"));
                    });
                }
                let can_generate = self.job.is_none()
                    && self.publication_job.is_none()
                    && self.coupon_editor.is_none();
                let can_apply = self.proposal.is_some() && !self.dirty && self.job.is_none();
                if can_generate
                    && !can_apply
                    && self.preview_due.is_none()
                    && footer.secondary_action_with_reason(
                        ui,
                        &tr(ctx, "box.calculate"),
                        true,
                        None,
                    )
                {
                    self.start_generation(ctx);
                }
                let label = if self.family_id.is_some() {
                    "box.family.update"
                } else {
                    "box.generate"
                };
                let page_fit = self.page_fit_warning(ctx);
                let footer_action = footer.actions_with_text_and_reason(
                    ui,
                    can_generate && can_apply && page_fit.is_none(),
                    &tr(ctx, "settings_cancel"),
                    &tr(ctx, label),
                    page_fit.as_deref().unwrap_or_default(),
                );
                if footer_action.cancel && self.coupon_editor.is_none() {
                    action = BoxAction::Cancel;
                } else if footer_action.apply {
                    let source = source.clone();
                    let prepared = self
                        .proposal
                        .as_ref()
                        .expect("reviewed proposal exists")
                        .clone();
                    let definition = self.canonical_definition();
                    let options = BoxPublicationOptions {
                        select_results: self.select_results,
                        group_panels: self.group_panels,
                    };
                    let family_id = self.family_id.clone();
                    let refresh_copies = self.refresh_copies;
                    let create_reference_sheet = self.create_assembly_page;
                    let cancel = CancellationToken::new();
                    let worker_cancel = cancel.clone();
                    let (tx, rx) = mpsc::channel();
                    let repaint = ctx.clone();
                    std::thread::spawn(move || {
                        let result = crate::box_copy_host::propose(
                            &source,
                            &prepared,
                            &options,
                            &definition,
                            create_reference_sheet,
                            family_id.as_deref(),
                            refresh_copies,
                            &worker_cancel,
                        );
                        let _ = tx.send(result);
                        repaint.request_repaint();
                    });
                    self.publication_job = Some(BoxPublicationJob { cancel, rx });
                }
            });
        if project_input_blocked {
            return BoxAction::None;
        }
        if self.coupon_editor.is_some() {
            return self.coupon_window(ctx, source);
        }
        if let Some(kind) = self
            .switch_type
            .take()
            .filter(|_| self.publication_job.is_none())
        {
            self.cancel();
            return if kind == BoxType::Polyhedra {
                BoxAction::SwitchToPolyhedra
            } else {
                BoxAction::SwitchToCarton
            };
        }
        if fullscreen && !response.any_popup_open && review_window::consume_escape(ctx) {
            // The first Escape only leaves full screen.
            review_window::set_fullscreen(ctx, false);
        } else if response.should_close()
            || (!response.any_popup_open && review_window::consume_escape(ctx))
        {
            action = BoxAction::Cancel;
        } else if matches!(action, BoxAction::None) {
            self.run_scheduled_preview(ctx, Instant::now());
        }
        self.finish_publication(ctx, action)
    }

    fn finish_publication(&mut self, ctx: &egui::Context, action: BoxAction) -> BoxAction {
        if matches!(action, BoxAction::Cancel) {
            self.cancel();
            return BoxAction::Cancel;
        }
        if !matches!(action, BoxAction::None) {
            return action;
        }
        if let Some(job) = &self.publication_job {
            match job.rx.try_recv() {
                Ok(result) => {
                    self.publication_job = None;
                    ctx.request_repaint();
                    match result {
                        Ok(publication) => {
                            return BoxAction::Apply {
                                publication: Box::new(publication),
                                open_nesting: self.open_nesting_after,
                            }
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.publication_job = None;
                    self.error = Some(tr(ctx, "box.family.worker_failed"));
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        BoxAction::None
    }

    fn coupon_window(
        &mut self,
        ctx: &egui::Context,
        source: &crate::document::Document,
    ) -> BoxAction {
        let Some(mut coupon) = self.coupon_editor.take() else {
            return BoxAction::None;
        };
        if coupon.poll(ctx) {
            ctx.request_repaint();
        }
        if coupon.start_if_ready(&self.document_id, self.source_revision) {
            ctx.request_repaint();
        }
        if coupon.pending_since.is_some() || coupon.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        let mut close = false;
        let mut action = BoxAction::None;
        let title = tr(ctx, "box.coupon.title");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("box-joint-coupon"),
            &title,
            |ui| {
                ui.set_width(760.0_f32.min((ctx.screen_rect().width() - 48.0).max(560.0)));
                ui.heading(&title);
                let mut changed = false;
                ui.label(tr(ui.ctx(), "box.split.method"));
                egui::ComboBox::from_id_salt("box-coupon-method")
                    .selected_text(seam_method_label(ui.ctx(), coupon.definition.method))
                    .show_ui(ui, |ui| {
                        for method in [SeamMethod::Dovetail, SeamMethod::Finger] {
                            changed |= ui
                                .selectable_value(
                                    &mut coupon.definition.method,
                                    method,
                                    seam_method_label(ui.ctx(), method),
                                )
                                .changed();
                        }
                    });
                changed |= mm_row(
                    ui,
                    "box.split.pitch",
                    &mut coupon.definition.pitch,
                    3.0 * coupon.definition.thickness..=12.0 * coupon.definition.thickness,
                );
                changed |= mm_row(
                    ui,
                    "box.split.depth",
                    &mut coupon.definition.depth,
                    0.25 * coupon.definition.thickness..=coupon.definition.thickness,
                );
                changed |= mm_row(
                    ui,
                    "box.coupon.clearance_from",
                    &mut coupon.definition.clearance_from,
                    0.0..=0.5_f64.min(coupon.definition.thickness / 4.0),
                );
                changed |= mm_row(
                    ui,
                    "box.coupon.clearance_to",
                    &mut coupon.definition.clearance_to,
                    0.0..=0.5_f64.min(coupon.definition.thickness / 4.0),
                );
                changed |= mm_row(
                    ui,
                    "box.coupon.clearance_step",
                    &mut coupon.definition.clearance_step,
                    0.005..=0.5_f64.min(coupon.definition.thickness / 4.0),
                );
                if changed {
                    coupon.schedule();
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
                ui.small(tr(ui.ctx(), "box.coupon.help"));
                if coupon.pending_since.is_some() || coupon.job.is_some() {
                    ui.spinner();
                }
                let available = Vec2::new(ui.available_width(), 270.0);
                let (preview, painter) = ui.allocate_painter(available, Sense::hover());
                if let Some(proposal) = &coupon.proposal {
                    let _ = paint_pieces(
                        &painter,
                        preview.rect,
                        proposal,
                        true,
                        None,
                        1.0,
                        Vec2::ZERO,
                        false,
                        None,
                    );
                } else {
                    painter.rect_filled(
                        preview.rect,
                        0.0,
                        painter.ctx().style().visuals.extreme_bg_color,
                    );
                }
                if let Some(error) = &coupon.error {
                    super::form_controls::error_details(ui, "box.coupon.failed", error);
                }
                ui.horizontal(|ui| {
                    if ui.button(tr(ui.ctx(), "settings_cancel")).clicked() {
                        close = true;
                    }
                    let insert = ui.add_enabled(
                        coupon.proposal.is_some()
                            && coupon.pending_since.is_none()
                            && coupon.job.is_none(),
                        egui::Button::new(tr(ui.ctx(), "box.coupon.insert")),
                    );
                    if insert.clicked() {
                        match box_host::propose_prepared_publication(
                            source,
                            coupon.proposal.as_ref().expect("reviewed coupon exists"),
                            &BoxPublicationOptions {
                                select_results: true,
                                group_panels: true,
                            },
                        ) {
                            Ok(publication) => {
                                action = BoxAction::ApplyCoupon(Box::new(publication));
                                close = true;
                            }
                            Err(error) => coupon.error = Some(error),
                        }
                    }
                });
            },
        );
        if response.should_close()
            || (!response.any_popup_open && review_window::consume_escape(ctx))
        {
            close = true;
        }
        if close {
            coupon.cancel_job();
            ctx.request_repaint();
        } else {
            self.coupon_editor = Some(coupon);
        }
        action
    }

    fn preset_controls(&mut self, ui: &mut egui::Ui, preferences: &mut Preferences) {
        let before = preferences.clone();
        let mut canonical = self.canonical_definition();
        match super::preset_controls::show_preset_controls_with_loader(
            ui,
            preferences.display.language,
            preferences,
            crate::box_presets::PRESET_NAMESPACE,
            &mut canonical,
            &mut self.preset_state,
            crate::box_presets::load_definition,
        ) {
            PresetEvent::None => {}
            PresetEvent::Loaded => {
                self.apply_preset_definition(canonical);
                self.preset_persistence_error = None;
            }
            PresetEvent::PreferencesChanged => {
                self.preset_before = Some(before);
                self.preset_persistence_error = None;
            }
        }
        if let Some(error) = &self.preset_persistence_error {
            super::form_controls::error_details(ui, "preset.notice.failed", error);
        }
    }

    /// The clock button and the list of recent generations. Choosing an entry
    /// replaces only this draft, exactly like loading a preset.
    fn history_button(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // A square button with the frame of its neighbours, so the icon reads
        // as a command of the header and not as a stray glyph.
        let label = tr(&ctx, "box.history.button");
        let (rect, response) =
            ui.allocate_exact_size(Vec2::splat(ui.spacing().interact_size.y), Sense::click());
        let popup = ui.make_persistent_id("box-history-popup");
        let open = ui.memory(|memory| memory.is_popup_open(popup));
        let visuals = if open {
            ui.visuals().widgets.open
        } else {
            *ui.style().interact(&response)
        };
        ui.painter().rect(
            rect.expand(visuals.expansion),
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        super::icons::paint(
            ui,
            "chat-history",
            Rect::from_center_size(rect.center(), Vec2::splat(HISTORY_GLYPH)),
            visuals.text_color(),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
        let response = response.on_hover_text(&label);
        if response.clicked() {
            ui.memory_mut(|memory| memory.toggle_popup(popup));
        }
        if std::mem::take(&mut self.history_reveal) {
            ui.memory_mut(|memory| memory.open_popup(popup));
        }
        let mut chosen = None;
        let mut clear = false;
        // The button is the last control of the header: hang the list from its
        // right edge so it stays inside the dialog instead of running past it.
        let mut anchor = response.clone();
        anchor.rect.min.x = (anchor.rect.max.x
            - HISTORY_POPUP_WIDTH
            - egui::Frame::popup(ui.style()).total_margin().sum().x)
            .max(ui.ctx().screen_rect().left());
        egui::popup::popup_below_widget(
            ui,
            popup,
            &anchor,
            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_min_width(HISTORY_POPUP_WIDTH);
                ui.set_max_width(HISTORY_POPUP_WIDTH);
                ui.strong(tr(&ctx, "box.history.button"));
                let Some(history) = &self.history else {
                    return;
                };
                if let Some(error) = &history.error {
                    super::form_controls::error_details(ui, "box.history.unavailable", error);
                } else if history.rows.is_empty() {
                    ui.add(egui::Label::new(tr(&ctx, "box.history.empty")).wrap());
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(tr(&ctx, "box.history.hint")).weak())
                            .wrap(),
                    );
                    egui::ScrollArea::vertical()
                        .id_salt("box-history-rows")
                        .max_height(HISTORY_POPUP_ROWS_HEIGHT)
                        .show(ui, |ui| {
                            for (index, row) in history.rows.iter().enumerate() {
                                let label = format!("{}   {}", row.when, row.summary);
                                let entry = ui.add_enabled(
                                    row.definition.is_ok(),
                                    egui::SelectableLabel::new(false, label),
                                );
                                match &row.definition {
                                    Ok(_) if entry.clicked() => chosen = Some(index),
                                    Ok(_) => {}
                                    Err(reason) => {
                                        entry.on_disabled_hover_text(format!(
                                            "{}\n{reason}",
                                            tr(&ctx, "box.history.invalid")
                                        ));
                                    }
                                }
                            }
                        });
                }
                if history.error.is_some() || !history.rows.is_empty() {
                    ui.separator();
                    // The list is justified; keep the command at its own width.
                    ui.horizontal(|ui| {
                        clear = ui.button(tr(&ctx, "box.history.clear")).clicked();
                    });
                }
            },
        );
        if let Some(definition) = chosen
            .and_then(|index| self.history.as_ref()?.rows.get(index))
            .and_then(|row| row.definition.clone().ok())
        {
            self.preset_state = PresetControlsState::menu();
            self.apply_preset_definition(definition);
        }
        if clear {
            self.history_clear_requested = true;
        }
        if chosen.is_some() || clear {
            ui.memory_mut(|memory| memory.close_popup());
        }
    }

    fn take_preset_before(&mut self) -> Option<Preferences> {
        self.preset_before.take()
    }

    fn preset_persistence_failed(&mut self, error: String) {
        self.preset_state = PresetControlsState::menu();
        self.preset_persistence_error = Some(error);
    }

    fn settings_column(&mut self, ui: &mut egui::Ui, body_height: f32) {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        super::panel_tabs::content_strip(
            ui,
            "box-settings-tabs",
            &mut self.settings_tab,
            &[
                (SettingsTab::Box, tr(ui.ctx(), "box.tab.box")),
                (
                    SettingsTab::Compartments,
                    tr(ui.ctx(), "box.tab.compartments"),
                ),
                (
                    SettingsTab::FingerJoints,
                    tr(ui.ctx(), "box.tab.finger_joints"),
                ),
                (SettingsTab::Lid, tr(ui.ctx(), "box.tab.lid")),
            ],
        );
        let mut changed = false;
        super::panel_tabs::attached_content(ui, super::panel_tabs::Placement::Top, 10, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            egui::ScrollArea::vertical()
                .id_salt(("box-settings-scroll", self.settings_tab))
                .max_height((body_height - super::panel_tabs::HEIGHT - 20.0).max(120.0))
                .auto_shrink([false, false])
                .show(ui, |ui| match self.settings_tab {
                    SettingsTab::Box => changed |= self.box_settings(ui),
                    SettingsTab::Compartments => changed |= self.compartment_settings(ui),
                    SettingsTab::FingerJoints => changed |= self.joint_settings(ui),
                    SettingsTab::Lid => changed |= self.lid_settings(ui),
                });
        });
        if changed {
            self.mark_changed();
        }
    }

    fn box_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = self.box_dimension_controls(ui);
        super::form_controls::section(ui, "box.section.material");
        let mut thickness = self.definition.thickness;
        if mm_row(ui, "box.thickness", &mut thickness, 0.5..=20.0) {
            if self.dimension_basis == DimensionBasis::Compartments {
                if let Err(error) = self.resize_material(thickness) {
                    self.partition.error = Some(error);
                } else {
                    changed = true;
                }
            } else {
                self.definition.thickness = thickness;
                changed = true;
            }
        }
        changed |= self.split_settings(ui);
        super::form_controls::section(ui, "box.section.output");
        ui.checkbox(&mut self.show_part_ids, tr(ui.ctx(), "box.show_part_ids"));
        ui.checkbox(&mut self.select_results, tr(ui.ctx(), "box.select_results"));
        if self.family_id.is_some() && self.copy_count > 0 {
            ui.checkbox(
                &mut self.refresh_copies,
                format!(
                    "{} ({})",
                    tr(ui.ctx(), "box.family.refresh_copies"),
                    self.copy_count
                ),
            )
            .on_hover_text(tr(ui.ctx(), "box.family.refresh_copies.help"));
        }
        let references = self.definition.assembly_references;
        let mut effective_grouping = self.group_panels || references;
        if ui
            .add_enabled(
                !references,
                egui::Checkbox::new(&mut effective_grouping, tr(ui.ctx(), "box.group_panels")),
            )
            .on_disabled_hover_text(tr(ui.ctx(), "box.group_panels.references"))
            .changed()
        {
            self.group_panels = effective_grouping;
        }
        changed |= ui
            .checkbox(
                &mut self.definition.assembly_references,
                tr(ui.ctx(), "box.assembly_references"),
            )
            .on_hover_text(tr(ui.ctx(), "box.assembly_references.help"))
            .changed();
        ui.add_enabled_ui(self.definition.assembly_references, |ui| {
            changed |= mm_row(
                ui,
                "box.reference_height",
                &mut self.definition.reference_height,
                0.1..=1000.0,
            );
            changed |= mm_row(
                ui,
                "box.reference_margin",
                &mut self.definition.reference_margin,
                0.1..=1000.0,
            );
        });
        changed |= ui
            .checkbox(
                &mut self.create_assembly_page,
                tr(ui.ctx(), "box.create_assembly_page"),
            )
            .changed();
        ui.checkbox(
            &mut self.open_nesting_after,
            tr(ui.ctx(), "box.open_nesting"),
        );
        changed
    }

    /// Usable area suggested when splitting is switched on: what the Page can
    /// actually receive, within the limits of the two fields.
    fn proposed_split_area(&self) -> [f64; 2] {
        self.page_size.map_or([400.0; 2], |page| {
            box_host::usable_page_area(page).map(|side| side.clamp(10.0, 2000.0))
        })
    }

    fn split_settings(&mut self, ui: &mut egui::Ui) -> bool {
        super::form_controls::section(ui, "box.section.panel_split");
        let thickness = self.definition.thickness;
        let mut enabled = self.definition.split.is_some();
        // Splitting is not qualified on the trapezoids of a sloping rim, nor
        // on panels crossed by a tilted floor.
        let tilted = self.definition.floor_rise.is_some();
        let mut changed = ui
            .add_enabled(
                enabled || (self.definition.front_height.is_none() && !tilted),
                egui::Checkbox::new(&mut enabled, tr(ui.ctx(), "box.split.enable")),
            )
            .on_hover_text(tr(ui.ctx(), "box.split.enable.help"))
            .on_disabled_hover_text(tr(
                ui.ctx(),
                if tilted {
                    "box.tilt.no_split"
                } else {
                    "box.slope.no_split"
                },
            ))
            .changed();
        if enabled && self.definition.split.is_none() {
            let [usable_width, usable_height] = self.proposed_split_area();
            self.definition.split = Some(SplitPolicy {
                usable_width,
                usable_height,
                rotate: true,
                method: SeamMethod::Dovetail,
                pitch: 4.0 * thickness,
                depth: thickness / 2.0,
                backing_width: Some(6.0 * thickness),
                panel_overrides: Default::default(),
                panel_methods: Default::default(),
            });
        } else if !enabled {
            self.definition.split = None;
        }
        let Some(split) = &mut self.definition.split else {
            return changed;
        };
        changed |= mm_row(
            ui,
            "box.split.usable_width",
            &mut split.usable_width,
            10.0..=2000.0,
        );
        changed |= mm_row(
            ui,
            "box.split.usable_height",
            &mut split.usable_height,
            10.0..=2000.0,
        );
        changed |= ui
            .checkbox(&mut split.rotate, tr(ui.ctx(), "box.split.rotate"))
            .on_hover_text(tr(ui.ctx(), "box.split.rotate.help"))
            .changed();
        let before_method = split.method;
        ui.label(tr(ui.ctx(), "box.split.method"));
        egui::ComboBox::from_id_salt("box-split-method")
            .selected_text(seam_method_label(ui.ctx(), split.method))
            .show_ui(ui, |ui| {
                for method in [
                    SeamMethod::Dovetail,
                    SeamMethod::Finger,
                    SeamMethod::Backing,
                ] {
                    ui.selectable_value(
                        &mut split.method,
                        method,
                        seam_method_label(ui.ctx(), method),
                    );
                }
            });
        changed |= split.method != before_method;
        if split.method == SeamMethod::Backing {
            let backing = split.backing_width.get_or_insert(6.0 * thickness);
            changed |= mm_row(
                ui,
                "box.split.backing_width",
                backing,
                4.0 * thickness..=20.0 * thickness,
            );
        } else {
            changed |= mm_row(
                ui,
                "box.split.pitch",
                &mut split.pitch,
                3.0 * thickness..=12.0 * thickness,
            );
            changed |= mm_row(
                ui,
                "box.split.depth",
                &mut split.depth,
                0.25 * thickness..=thickness,
            );
        }
        changed
    }

    fn compartment_settings(&mut self, ui: &mut egui::Ui) -> bool {
        super::form_controls::section(ui, "box.section.compartments");
        let mut changed = ui
            .checkbox(
                &mut self.definition.compartments,
                tr(ui.ctx(), "box.compartments.enable"),
            )
            .changed();
        if changed
            && !self.definition.compartments
            && self.dimension_basis == DimensionBasis::Compartments
        {
            let _ = self.change_dimension_basis(DimensionBasis::Internal);
        }
        let before_grid = (self.definition.columns, self.definition.rows);
        let mut add_vertical = false;
        let mut add_horizontal = false;
        let mut apply_dimension = false;
        let mut remove = false;
        let mut toggle_link = false;
        let mut undo = false;
        let mut redo = false;
        let mut reset = false;
        ui.add_enabled_ui(self.definition.compartments, |ui| {
            changed |= count_row(ui, "box.columns", &mut self.definition.columns);
            changed |= count_row(ui, "box.rows", &mut self.definition.rows);
            changed |= self.compartment_dimension_fields(ui);
            changed |= mm_row(
                ui,
                "box.divider_height",
                &mut self.definition.divider_height,
                0.5..=1000.0,
            );
            self.sync_compartment_height();
            let cell_selected = self.partition.selected_cell.is_some();
            let wall_selected = self.partition.selected_wall.is_some();
            let link = self.partition.selected_wall.and_then(|wall| {
                partition::divider_link_state(&self.partition.layout, &self.partition.links, wall)
                    .ok()
            });
            let linked = link.as_ref().is_some_and(|state| state.members.len() > 1);
            let half = ((ui.available_width() - ui.spacing().item_spacing.x) * 0.5).max(1.);
            let action = |ui: &mut egui::Ui, key: &str, enabled: bool| {
                ui.add_enabled(
                    enabled,
                    egui::Button::new(tr(ui.ctx(), key)).min_size(Vec2::new(half, 28.)),
                )
            };
            super::form_controls::section(ui, "box.partition.insert");
            ui.horizontal(|ui| {
                add_vertical = action(ui, "box.add_vertical", cell_selected).clicked();
                add_horizontal = action(ui, "box.add_horizontal", cell_selected).clicked();
            });
            super::form_controls::section(ui, "box.partition.selection");
            let caption = ui.label(tr(ui.ctx(), "box.clear_dimension"));
            ui.horizontal(|ui| {
                let decimals = super::ui::decimal_places(ui.ctx());
                ui.add_enabled_ui(wall_selected, |ui| {
                    super::form_controls::numeric_field(
                        ui,
                        crate::app::numeric_stepper::DragValue::new(
                            &mut self.partition.clear_dimension,
                        )
                        .range(0.0..=1000.0)
                        .fixed_decimals(decimals)
                        .suffix(" mm"),
                        half,
                    )
                    .labelled_by(caption.id);
                });
                apply_dimension = action(ui, "box.apply_dimension", wall_selected).clicked();
            });
            ui.horizontal(|ui| {
                toggle_link = action(
                    ui,
                    if linked {
                        "box.partition.unlink"
                    } else {
                        "box.partition.link"
                    },
                    link.is_some_and(|state| state.can_toggle),
                )
                .clicked();
                remove = action(ui, "box.remove_segment", wall_selected).clicked();
            });
            super::form_controls::section(ui, "box.partition.history");
            ui.horizontal(|ui| {
                undo = action(ui, "box.partition.undo", !self.partition.history.is_empty())
                    .on_hover_text(tr(ui.ctx(), "box.undo_divider_edit"))
                    .clicked();
                redo = action(ui, "box.partition.redo", !self.partition.future.is_empty())
                    .on_hover_text(tr(ui.ctx(), "box.redo_divider_edit"))
                    .clicked();
            });
            reset = ui
                .add(
                    egui::Button::new(tr(ui.ctx(), "box.reset_grid"))
                        .min_size(Vec2::new(ui.available_width(), 28.)),
                )
                .clicked();
            if let Some(error) = &self.partition.error {
                super::form_controls::error_details(ui, "box.partition_failed", error);
            }
        });
        if before_grid != (self.definition.columns, self.definition.rows) || reset {
            if let Err(error) = self.reset_partition_grid_after_counts(before_grid) {
                self.partition.error = Some(error);
            } else {
                self.partition.error = None;
            }
            changed = false;
        } else if add_vertical || add_horizontal {
            let axis = if add_vertical { Axis::X } else { Axis::Y };
            self.partition.error = self.add_partition_divider(axis).err();
            changed = false;
        } else if apply_dimension {
            match self.move_partition_divider(self.partition.clear_dimension) {
                Ok(snapshot) => {
                    self.commit_partition(snapshot);
                    self.partition.error = None;
                }
                Err(error) => self.partition.error = Some(error),
            }
            changed = false;
        } else if remove {
            self.partition.error = self.remove_partition_divider().err();
            changed = false;
        } else if toggle_link {
            self.partition.error = self.toggle_partition_link().err();
            changed = false;
        } else if undo {
            self.undo_partition();
            changed = false;
        } else if redo {
            self.redo_partition();
            changed = false;
        }
        changed
    }

    fn joint_settings(&mut self, ui: &mut egui::Ui) -> bool {
        super::form_controls::section(ui, "box.section.finger_joints");
        let finger = self
            .definition
            .finger_width
            .get_or_insert(2.0 * self.definition.thickness);
        let mut changed = mm_row(ui, "box.finger_width", finger, 0.5..=50.0);
        let space = self
            .definition
            .finger_space
            .get_or_insert(2.0 * self.definition.thickness);
        changed |= mm_row(ui, "box.finger_space", space, 0.5..=50.0);
        changed |= mm_row(
            ui,
            "box.joint_clearance",
            &mut self.definition.joint_clearance,
            0.0..=0.5,
        );
        ui.small(tr(ui.ctx(), "box.joint_clearance.help"));
        ui.separator();
        if ui.button(tr(ui.ctx(), "box.joint_sample")).clicked() {
            self.coupon_editor = Some(JointCouponEditor::new(self.definition.thickness));
        }
        changed
    }

    fn lid_settings(&mut self, ui: &mut egui::Ui) -> bool {
        super::form_controls::section(ui, "box.section.lid");
        let before = self.definition.lid_style;
        // No lid style fits a sloping rim or a tilted floor yet.
        let tilted = self.definition.floor_rise.is_some();
        let level = self.definition.front_height.is_none() && !tilted;
        let choices = [
            (LidStyle::None, super::choice_tiles::ChoiceDrawing::LidNone),
            (LidStyle::Flat, super::choice_tiles::ChoiceDrawing::LidFlat),
            (
                LidStyle::OverTheTop,
                super::choice_tiles::ChoiceDrawing::LidCap,
            ),
            (
                LidStyle::OnTop,
                super::choice_tiles::ChoiceDrawing::LidRaised,
            ),
            (
                LidStyle::FlatBrim,
                super::choice_tiles::ChoiceDrawing::LidBrim,
            ),
            (
                LidStyle::FlatFang,
                super::choice_tiles::ChoiceDrawing::LidTabs,
            ),
            (
                LidStyle::Inset,
                super::choice_tiles::ChoiceDrawing::LidInset,
            ),
        ]
        .map(|(style, drawing)| {
            (
                style,
                lid_style_label(ui.ctx(), style),
                drawing,
                level || style == LidStyle::None,
            )
        });
        let reason = tr(
            ui.ctx(),
            if tilted {
                "box.tilt.no_lid"
            } else {
                "box.slope.no_lid"
            },
        );
        let open_list = std::mem::take(&mut self.open_lid_choices);
        choice_row(ui, "box.lid.type", |ui, width| {
            let combo = super::choice_tiles::dropdown(
                ui,
                "box-lid-style",
                width,
                &mut self.definition.lid_style,
                &choices,
                &reason,
            );
            if open_list {
                // The popup identity `ComboBox` derives from its button.
                let popup = combo.response.id.with("popup");
                ui.memory_mut(|memory| memory.open_popup(popup));
                ui.ctx().request_repaint();
            }
            super::form_controls::finish_named_combo_choice(
                combo,
                &tr(ui.ctx(), "box.lid.type"),
                &lid_style_label(ui.ctx(), self.definition.lid_style),
            )
        });
        let mut changed = before != self.definition.lid_style;
        changed |= mm_row(
            ui,
            "box.lid_clearance",
            &mut self.definition.lid_clearance,
            0.0..=2.0,
        );
        match self.definition.lid_style {
            LidStyle::OverTheTop | LidStyle::OnTop => {
                changed |= mm_row(ui, "box.lid_play", &mut self.definition.lid_play, 0.0..=2.0);
                changed |= mm_row(
                    ui,
                    "box.lid_height",
                    &mut self.definition.lid_height,
                    0.0..=200.0,
                );
            }
            LidStyle::FlatBrim => {
                changed |= mm_row(
                    ui,
                    "box.brim_height",
                    &mut self.definition.brim_height,
                    0.0..=200.0,
                );
            }
            LidStyle::FlatFang => {
                changed |= mm_row(
                    ui,
                    "box.fang_size",
                    &mut self.definition.fang_size,
                    0.0..=200.0,
                );
            }
            LidStyle::Inset => changed |= self.inset_controls(ui),
            LidStyle::None | LidStyle::Flat => {}
        }
        if self.definition.lid_style != LidStyle::None
            && self.definition.lid_style != LidStyle::Inset
        {
            super::form_controls::section(ui, "box.section.handle");
            let handle_before = self.definition.lid_handle;
            choice_row(ui, "box.style", |ui, width| {
                egui::ComboBox::from_id_salt("box-lid-handle")
                    .width(width)
                    .truncate()
                    .selected_text(lid_handle_label(ui.ctx(), self.definition.lid_handle))
                    .show_ui(ui, |ui| {
                        for value in [
                            LidHandle::None,
                            LidHandle::LongRounded,
                            LidHandle::LongTrapezoid,
                            LidHandle::LongDoubleRounded,
                            LidHandle::Knob,
                        ] {
                            ui.selectable_value(
                                &mut self.definition.lid_handle,
                                value,
                                lid_handle_label(ui.ctx(), value),
                            );
                        }
                    })
                    .response
            });
            changed |= handle_before != self.definition.lid_handle;
            if self.definition.lid_handle != LidHandle::None {
                changed |= mm_row(
                    ui,
                    "box.handle_height",
                    &mut self.definition.handle_height,
                    0.0..=200.0,
                );
                changed |= ui
                    .checkbox(
                        &mut self.definition.fitted_handles,
                        tr(ui.ctx(), "box.fitted_handles"),
                    )
                    .changed();
                changed |= mm_row(
                    ui,
                    "box.handle_width",
                    &mut self.definition.handle_width,
                    0.0..=1000.0,
                );
                changed |= mm_row(
                    ui,
                    "box.handle_clearance",
                    &mut self.definition.handle_clearance,
                    0.0..=0.5,
                );
                let before_axis = self.definition.handle_axis;
                egui::ComboBox::from_id_salt("box-handle-axis")
                    .selected_text(tr(
                        ui.ctx(),
                        match self.definition.handle_axis {
                            HandleAxis::Horizontal => "box.handle_axis.width",
                            HandleAxis::Vertical => "box.handle_axis.depth",
                        },
                    ))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.definition.handle_axis,
                            HandleAxis::Horizontal,
                            tr(ui.ctx(), "box.handle_axis.width"),
                        );
                        ui.selectable_value(
                            &mut self.definition.handle_axis,
                            HandleAxis::Vertical,
                            tr(ui.ctx(), "box.handle_axis.depth"),
                        );
                    });
                changed |= before_axis != self.definition.handle_axis;
            }
        }
        changed
    }

    fn inset_controls(&mut self, ui: &mut egui::Ui) -> bool {
        super::form_controls::section(ui, "box.section.openings");
        let before = self.definition.inset_slot_placement;
        choice_row(ui, "box.inset.placement", |ui, width| {
            let shown = slot_placement_label(ui.ctx(), before);
            let combo = egui::ComboBox::from_id_salt("box-slot-placement")
                .width(width)
                .selected_text(&shown)
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for value in [SlotPlacement::Inside, SlotPlacement::Edge] {
                        let label = slot_placement_label(ui.ctx(), value);
                        chosen |= ui
                            .selectable_value(
                                &mut self.definition.inset_slot_placement,
                                value,
                                label,
                            )
                            .clicked();
                    }
                    chosen
                });
            super::form_controls::finish_named_combo_choice(
                combo,
                &tr(ui.ctx(), "box.inset.placement"),
                &shown,
            )
        });
        ui.add_space(4.);
        let edge = self.definition.inset_slot_placement == SlotPlacement::Edge;
        let mut changed = before != self.definition.inset_slot_placement;
        changed |= super::lid_openings::show(
            ui,
            &mut self.definition.inset_openings,
            self.definition.inset_slot_placement,
        );
        ui.add_space(4.);
        let center = self
            .definition
            .inset_openings
            .contains(&InsetOpening::Center);
        let slots = self
            .definition
            .inset_openings
            .iter()
            .any(|opening| *opening != InsetOpening::Center);
        // The generator checks length against width even without slots, so an
        // invalid pair stays editable.
        let invalid = self.definition.inset_slot_length < self.definition.inset_slot_width;
        changed |= mm_row_when(
            ui,
            "box.inset_hole_diameter",
            &mut self.definition.inset_hole_diameter,
            0.0..=1000.0,
            center,
            "box.inset.no_center",
        );
        for (key, value, enabled) in [
            (
                "box.inset_slot_length",
                &mut self.definition.inset_slot_length,
                slots || invalid,
            ),
            (
                if edge {
                    "box.inset_notch_depth"
                } else {
                    "box.inset_slot_width"
                },
                &mut self.definition.inset_slot_width,
                slots || invalid,
            ),
        ] {
            changed |= mm_row_when(ui, key, value, 0.0..=1000.0, enabled, "box.inset.no_slot");
        }
        changed |= mm_row_when(
            ui,
            "box.inset_slot_inset",
            &mut self.definition.inset_slot_inset,
            0.0..=1000.0,
            slots && !edge,
            if edge {
                "box.inset.edge_distance"
            } else {
                "box.inset.no_slot"
            },
        );
        changed
    }

    fn review_column(&mut self, ui: &mut egui::Ui, body_height: f32) {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        super::panel_tabs::strip(
            ui,
            "box-review-tabs",
            &mut self.review_tab,
            &[
                (ReviewTab::Design, tr(ui.ctx(), "box.review.design")),
                (ReviewTab::Assembly, tr(ui.ctx(), "box.review.assembly")),
                (ReviewTab::Pieces, tr(ui.ctx(), "box.review.pieces")),
                (ReviewTab::Joints, tr(ui.ctx(), "box.review.joints")),
            ],
        );
        super::panel_tabs::attached_content(ui, super::panel_tabs::Placement::Top, 8, |ui| {
            ui.set_min_height((body_height - super::panel_tabs::HEIGHT - 62.0).max(120.0));
            // Status is the first line of the attached review, not a row that
            // separates the tabs from their content.
            ui.add_space(4.);
            // Progress and errors come first; the technical summary is extra
            // information and sits under the view.
            if ui.scope(|ui| self.review_alerts(ui)).inner {
                ui.add_space(super::form_controls::TOOLBAR_ROW_GAP);
            }
            let summary = self.review_summary(ui.ctx());
            let footer = if summary.is_some() {
                ui.text_style_height(&egui::TextStyle::Body) + 6.
            } else {
                0.
            };
            let room = ui.available_size();
            ui.allocate_ui_with_layout(
                Vec2::new(room.x, (room.y - footer).max(100.)),
                egui::Layout::top_down(egui::Align::Min),
                |ui| match self.review_tab {
                    ReviewTab::Design => self.design_review(ui),
                    ReviewTab::Assembly => self.assembly_review(ui),
                    ReviewTab::Pieces => self.pieces_review(ui),
                    ReviewTab::Joints => self.joints_review(ui),
                },
            );
            if let Some(summary) = summary {
                ui.add_space(6.);
                ui.add(egui::Label::new(summary).truncate());
            }
        });
    }

    /// Progress, pending-preview notes and errors. Returns whether anything
    /// was shown.
    fn review_alerts(&self, ui: &mut egui::Ui) -> bool {
        ui.spacing_mut().item_spacing.y = 6.0;
        let top = ui.cursor().top();
        if self.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr(ui.ctx(), "box.calculating"));
            });
        } else if self.preview_due.is_some() {
            ui.small(tr(ui.ctx(), "box.review.preview_pending"));
        } else if self.dirty && !self.automatic_preview() {
            ui.small(tr(ui.ctx(), "box.review.manual_slow"));
        }
        if let Some(error) = &self.error {
            super::form_controls::error_details(ui, "box.generation_failed", error);
        }
        if let Some(warning) = self.page_fit_warning(ui.ctx()) {
            let color = ui.visuals().warn_fg_color;
            ui.add(egui::Label::new(egui::RichText::new(warning).color(color)).wrap());
        }
        if self.definition.compartments {
            if let Some(error) = &self.partition.preview_error {
                super::form_controls::error_details(ui, "box.partition_failed", error);
            }
        }
        ui.cursor().top() > top
    }

    /// Why the current pieces cannot be placed on the Page, if they cannot.
    fn page_fit_warning(&self, ctx: &egui::Context) -> Option<String> {
        if self.dirty || self.job.is_some() {
            return None;
        }
        let area = box_host::usable_page_area(self.page_size?);
        let size = |panel: &sparkline_box_design::Panel| {
            [
                panel.bounds.max_x - panel.bounds.min_x,
                panel.bounds.max_y - panel.bounds.min_y,
            ]
        };
        let oversized: Vec<_> = self
            .proposal
            .as_ref()?
            .publication
            .proposal
            .panels
            .iter()
            .filter(|panel| !box_host::fits_usable_area(size(panel), area))
            .collect();
        let largest = oversized.iter().max_by(|a, b| {
            let [a, b] = [size(a), size(b)];
            (a[0] * a[1]).total_cmp(&(b[0] * b[1]))
        })?;
        let measure = |value: f64| super::ui::format_measurement(ctx, value);
        let [width, height] = size(largest).map(measure);
        let [area_width, area_height] = area.map(measure);
        let values = [
            ("count", oversized.len().to_string()),
            (
                "part",
                tr(ctx, super::box_assembly::role_key(&largest.role)),
            ),
            ("width", width),
            ("height", height),
            ("area_width", area_width),
            ("area_height", area_height),
        ];
        let problem = if oversized.len() == 1 {
            "box.page_fit.one"
        } else {
            "box.page_fit.many"
        };
        // A sloping rim cannot split panels, so splitting is not offered there.
        let remedy =
            if self.definition.front_height.is_some() || self.definition.floor_rise.is_some() {
                "box.page_fit.enlarge"
            } else if self.definition.split.is_some() {
                "box.page_fit.narrow_split"
            } else {
                "box.page_fit.split"
            };
        Some(format!(
            "{} {}",
            super::localization::text_with(ctx, problem, &values),
            super::localization::text_with(ctx, remedy, &values)
        ))
    }

    /// Counts and calculation time of the current result.
    fn review_summary(&self, ctx: &egui::Context) -> Option<String> {
        use super::localization::counted;
        let mut summary = Vec::new();
        if let Some(proposal) = &self.proposal {
            let result = &proposal.publication.proposal;
            summary.push(counted(ctx, "box.panels", result.statistics.panel_count));
            summary.push(counted(ctx, "box.contours", result.statistics.cut_contours));
            summary.push(counted(ctx, "box.joints", result.joints.len()));
        }
        if let Some(elapsed) = self.last_calculation.filter(|_| self.proposal.is_some()) {
            summary.push(format!(
                "{} {:.1} ms",
                tr(ctx, "box.generated_in"),
                elapsed.as_secs_f64() * 1_000.0
            ));
        }
        (!summary.is_empty()).then(|| summary.join(" · "))
    }

    fn design_review(&mut self, ui: &mut egui::Ui) {
        super::form_controls::toolbar_row(ui, |ui| {
            ui.checkbox(&mut self.partition.grid_visible, tr(ui.ctx(), "box.grid"));
            ui.checkbox(&mut self.partition.snap_enabled, tr(ui.ctx(), "box.snap"));
            ui.label(tr(ui.ctx(), "box.grid_step"));
            ui.add(
                crate::app::numeric_stepper::DragValue::new(&mut self.partition.grid_step)
                    .range(FINEST_SNAP_STEP_MM..=50.0)
                    .fixed_decimals(super::ui::decimal_places(ui.ctx()).max(2))
                    .suffix(" mm"),
            );
        });
        let available = ui.available_size().max(Vec2::new(100.0, 100.0));
        let (response, painter) = ui.allocate_painter(available, Sense::click_and_drag());
        let mut canonical = self.canonical_definition();
        let active = self
            .partition
            .drag
            .as_ref()
            .and_then(|drag| drag.preview.as_ref())
            .cloned()
            .unwrap_or_else(|| self.partition.snapshot());
        // An edge drag previews a box size that is not committed yet.
        if let Some(size) = active.grid_size {
            size.apply(&mut canonical);
        }
        let edges_resize =
            canonical.compartments && self.dimension_basis == DimensionBasis::Compartments;
        let anchor = self
            .partition
            .drag
            .as_ref()
            .filter(|drag| matches!(drag.target, DragTarget::Edge(_)))
            .map(|drag| drag.anchor);
        let preview_layout = if canonical.compartments {
            active.layout.clone()
        } else {
            match partition::canonical_layout(&canonical) {
                Ok(layout) => layout,
                Err(error) => {
                    self.partition.preview_error = Some(error.to_string());
                    return;
                }
            }
        };
        let evaluated = match partition::evaluate(
            &preview_layout,
            canonical.width,
            canonical.depth,
            canonical.thickness,
        ) {
            Ok(evaluated) => evaluated,
            Err(error) => {
                self.partition.preview_error = Some(error.to_string());
                return;
            }
        };
        self.partition.preview_error = None;
        let link = active.selected_wall.and_then(|wall| {
            partition::divider_link_state(&preview_layout, &active.links, wall).ok()
        });
        let transform = paint_partition_plan(
            &painter,
            response.rect,
            &canonical,
            &evaluated,
            active.selected_cell,
            active.selected_wall,
            link.as_ref(),
            self.partition.grid_visible,
            self.partition.grid_step,
            anchor,
            edges_resize,
        );
        if !canonical.compartments {
            return;
        }
        let pointer = response.interact_pointer_pos();
        let hit_grip = |point| edges_resize.then(|| hit_grip(transform, point)).flatten();
        let hovered_grip = pointer.and_then(hit_grip);
        let hovered_wall = pointer
            .filter(|_| hovered_grip.is_none())
            .and_then(|point| hit_wall(&evaluated, transform, point));
        let hit_edge = |point| edges_resize.then(|| hit_edge(transform, point)).flatten();
        let hovered_edge = hovered_grip.or_else(|| {
            pointer
                .filter(|_| hovered_wall.is_none())
                .and_then(hit_edge)
        });
        if let Some(link) = &link {
            let status = tr(
                ui.ctx(),
                if link.members.len() > 1 {
                    "box.partition.linked"
                } else {
                    "box.partition.unlinked"
                },
            );
            response
                .ctx
                .accesskit_node_builder(response.id, |node| node.set_description(status.as_str()));
            if hovered_wall.is_some() && hovered_wall == active.selected_wall {
                response.clone().on_hover_text(status);
            }
        }
        let hit_cell = pointer.and_then(|point| hit_cell(&evaluated, transform, point));
        let dragged_edge = match self.partition.drag.as_ref().map(|drag| drag.target) {
            Some(DragTarget::Edge(axis)) => Some(axis),
            _ => None,
        };
        if let Some(axis) = hovered_wall
            .map(|wall| wall.axis)
            .or(dragged_edge)
            .or(hovered_edge)
        {
            ui.ctx().set_cursor_icon(match axis {
                Axis::X => egui::CursorIcon::ResizeHorizontal,
                Axis::Y => egui::CursorIcon::ResizeVertical,
            });
        } else if hit_cell.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            response.request_focus();
            if let Some(wall) = hovered_wall {
                self.select_partition_wall(&evaluated, wall);
            } else if let Some(cell) = hit_cell {
                self.partition.selected_cell = Some(cell);
                self.partition.selected_wall = None;
                self.partition.clear_dimension = 0.0;
                self.partition.error = None;
            }
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            let origin = ui.input(|input| input.pointer.press_origin());
            let pressed_wall = origin
                .filter(|origin| hit_grip(*origin).is_none())
                .and_then(|origin| hit_wall(&evaluated, transform, origin));
            if let Some(wall) = pressed_wall {
                response.request_focus();
                self.select_partition_wall(&evaluated, wall);
                let before = self.partition.snapshot();
                self.partition.drag = Some(DividerDrag {
                    before,
                    target: DragTarget::Wall(wall),
                    original_clear: self.partition.clear_dimension,
                    preview: None,
                    anchor: transform,
                    align: alignment_clearances(&evaluated, wall, canonical.thickness),
                });
            } else if let Some(axis) = origin.and_then(hit_edge) {
                response.request_focus();
                let [low, high] = self.edge_band(&self.partition.layout, axis);
                self.partition.error = None;
                self.partition.drag = Some(DividerDrag {
                    before: self.partition.snapshot(),
                    target: DragTarget::Edge(axis),
                    original_clear: high - low,
                    preview: None,
                    anchor: transform,
                    align: Vec::new(),
                });
            }
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            let drag_delta = ui
                .input(|input| input.pointer.press_origin())
                .zip(response.interact_pointer_pos())
                .map(|(origin, current)| current - origin)
                .unwrap_or(Vec2::ZERO);
            let snap_enabled = self.partition.snap_enabled
                ^ ui.input(|input| super::snap_modifier::held(input.modifiers));
            let grid_step = self.partition.grid_step;
            let gesture = self
                .partition
                .drag
                .as_ref()
                .map(|drag| (drag.target, drag.original_clear, drag.anchor.scale));
            // The bottom wall grows the box downwards on screen.
            let edge_preview = match gesture {
                Some((DragTarget::Edge(axis), original, scale)) => {
                    let delta = match axis {
                        Axis::X => drag_delta.x,
                        Axis::Y => drag_delta.y,
                    };
                    let clear = snap_clear_dimension(
                        original + f64::from(delta / scale),
                        snap_enabled,
                        grid_step,
                    );
                    self.partition
                        .drag
                        .as_ref()
                        .map(|drag| self.resize_from_edge(&drag.before, axis, clear))
                }
                _ => None,
            };
            if let Some(drag) = &mut self.partition.drag {
                if let Some(result) = edge_preview {
                    match result {
                        Ok(preview) => {
                            drag.preview = Some(preview);
                            self.partition.error = None;
                        }
                        Err(error) => {
                            drag.preview = None;
                            self.partition.error = Some(error);
                        }
                    }
                } else if let DragTarget::Wall(dragged) = drag.target {
                    let delta = match dragged.axis {
                        Axis::X => f64::from(drag_delta.x / transform.scale),
                        Axis::Y => f64::from(-drag_delta.y / transform.scale),
                    };
                    let raw = drag.original_clear + delta;
                    let reach = f64::from(ALIGN_REACH / transform.scale);
                    let clear = nearest_alignment(raw, &drag.align, reach)
                        .filter(|_| snap_enabled)
                        .unwrap_or_else(|| snap_clear_dimension(raw, snap_enabled, grid_step));
                    let result = partition::move_divider(
                        &drag.before.layout,
                        &drag.before.links,
                        dragged,
                        clear,
                        canonical.width,
                        canonical.depth,
                        canonical.thickness,
                    );
                    match result {
                        Ok((layout, links, wall)) => {
                            drag.preview = Some(PartitionSnapshot {
                                grid_size: None,
                                layout,
                                links,
                                selected_cell: None,
                                selected_wall: Some(wall),
                                clear_dimension: clear,
                            });
                            self.partition.clear_dimension = clear;
                            self.partition.error = None;
                        }
                        Err(error) => {
                            drag.preview = None;
                            self.partition.error = Some(error.to_string());
                        }
                    }
                }
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            if let Some(drag) = self.partition.drag.take() {
                if let Some(preview) = drag.preview {
                    self.commit_partition(preview);
                    // A resized bottom band changes the clearance of its walls.
                    self.refresh_selected_wall_clear();
                } else {
                    let error = self.partition.error.take();
                    self.partition.restore(drag.before);
                    self.partition.error = error;
                }
            }
        }
        if self.partition.drag.is_some()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.cancel_partition_drag();
        }
        if response.has_focus()
            && ui.input(|input| {
                input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
            })
        {
            self.partition.error = self.remove_partition_divider().err();
        }
    }

    fn empty_review(&self, ui: &mut egui::Ui) {
        if self.preview_due.is_none() && self.job.is_none() && self.automatic_preview() {
            ui.centered_and_justified(|ui| {
                ui.weak(tr(ui.ctx(), "box.review.calculate_first"));
            });
        }
    }

    fn assembly_review(&mut self, ui: &mut egui::Ui) {
        if self.proposal.is_none() {
            self.assembly_review.clear();
            self.empty_review(ui);
            return;
        }
        self.assembly_review.controls(ui);
        if let Some(error) = self.assembly_review.error() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let available = ui.available_size().max(Vec2::new(100.0, 100.0));
        let _ = self.assembly_review.paint(ui, available);
    }

    fn pieces_review(&mut self, ui: &mut egui::Ui) {
        let Some(proposal) = &self.proposal else {
            self.empty_review(ui);
            return;
        };
        // One line: which part, then the zoom of the sheet of pieces.
        super::form_controls::toolbar_row(ui, |ui| {
            let lookup = self.assembly_review.part_lookup(ui);
            if lookup.fit_selected {
                self.pieces_review.fit_selected();
            } else if lookup.show_all {
                self.pieces_review.fit_all();
            }
            ui.separator();
            ui.label(tr(ui.ctx(), "box.review.zoom"));
            let out = tr(ui.ctx(), "box.review.zoom_out");
            if super::icons::compact_button(ui, "zoom-out", &out, true).clicked() {
                self.pieces_review.zoom = (self.pieces_review.zoom / 1.2).max(0.1);
            }
            let zoom_in = tr(ui.ctx(), "box.review.zoom_in");
            if super::icons::compact_button(ui, "zoom-in", &zoom_in, true).clicked() {
                self.pieces_review.zoom = (self.pieces_review.zoom * 1.2).min(20.0);
            }
            if ui.button(tr(ui.ctx(), "box.assembly.fit")).clicked() {
                self.pieces_review.fit_all();
            }
        });
        let available = ui.available_size().max(Vec2::new(100.0, 100.0));
        let (response, painter) = ui.allocate_painter(available, Sense::click_and_drag());
        if response.dragged() {
            self.pieces_review.pan += ui.input(|input| input.pointer.delta());
        }
        let mut camera = (self.pieces_review.zoom, self.pieces_review.pan);
        if super::navigation::navigate_centered(ui, &response, &mut camera, [0.1, 20.]) {
            (self.pieces_review.zoom, self.pieces_review.pan) = camera;
        }
        let clicked = paint_pieces(
            &painter,
            response.rect,
            proposal,
            self.show_part_ids,
            self.assembly_review.selected_id(),
            self.pieces_review.zoom,
            self.pieces_review.pan,
            self.pieces_review.fit_selected,
            response
                .clicked()
                .then(|| response.interact_pointer_pos())
                .flatten(),
        );
        if let Some(id) = clicked {
            self.assembly_review.select(Some(id));
            self.pieces_review.fit_selected = false;
        }
    }

    fn joints_review(&mut self, ui: &mut egui::Ui) {
        if self.job.is_some() {
            ui.disable();
        }
        let Some(review) = self.split_review.as_ref() else {
            self.empty_review(ui);
            return;
        };
        if self
            .selected_split_parent
            .as_ref()
            .is_none_or(|id| !review.panels.iter().any(|p| &p.panel_id == id))
        {
            self.selected_split_parent = review.panels.first().map(|p| p.panel_id.clone());
        }
        super::form_controls::toolbar_row(ui, |ui| {
            let caption = ui.label(tr(ui.ctx(), "box.review.part"));
            egui::ComboBox::from_id_salt("box-split-panel")
                .selected_text(
                    review
                        .panels
                        .iter()
                        .find(|p| Some(&p.panel_id) == self.selected_split_parent.as_ref())
                        .map(|p| split_panel_label(ui.ctx(), p))
                        .unwrap_or_else(|| "—".into()),
                )
                .show_ui(ui, |ui| {
                    for panel in &review.panels {
                        let label = split_panel_label(ui.ctx(), panel);
                        if ui
                            .selectable_value(
                                &mut self.selected_split_parent,
                                Some(panel.panel_id.clone()),
                                label,
                            )
                            .changed()
                        {
                            self.selected_split_seam = None;
                            self.seam_drag = None;
                            self.seam_candidate = None;
                        }
                    }
                })
                .response
                .labelled_by(caption.id);
        });
        let Some(panel) = review
            .panels
            .iter()
            .find(|p| Some(&p.panel_id) == self.selected_split_parent.as_ref())
            .cloned()
        else {
            return;
        };
        if self
            .selected_split_seam
            .as_ref()
            .is_none_or(|id| !panel.seams.iter().any(|s| &s.id == id))
        {
            self.selected_split_seam = panel.seams.first().map(|s| s.id.clone());
            self.seam_position = panel.seams.first().map_or(0.0, |s| s.position);
        }
        let available = Vec2::new(
            ui.available_width(),
            (ui.available_height() - 124.0).max(140.0),
        );
        let (response, painter) = ui.allocate_painter(available, Sense::click_and_drag());
        let bounds = &panel.source_bounds;
        let scale = ((response.rect.width() - 32.0)
            / (bounds.max_x - bounds.min_x).max(1.0) as f32)
            .min((response.rect.height() - 32.0) / (bounds.max_y - bounds.min_y).max(1.0) as f32)
            .max(0.001);
        let center = [
            (bounds.min_x + bounds.max_x) / 2.0,
            (bounds.min_y + bounds.max_y) / 2.0,
        ];
        let map = |x: f64, y: f64| {
            Pos2::new(
                response.rect.center().x + (x - center[0]) as f32 * scale,
                response.rect.center().y + (y - center[1]) as f32 * scale,
            )
        };
        for zone in &panel.protected_zones {
            let b = &zone.bounds;
            painter.rect_filled(
                Rect::from_two_pos(map(b.min_x, b.min_y), map(b.max_x, b.max_y)),
                0.0,
                Color32::from_rgba_unmultiplied(220, 60, 60, 35),
            );
        }
        if let Some(paths) = self.split_paths.get(&panel.panel_id) {
            for path in paths {
                paint_reference_path(&painter, path, &panel.source_panel, response.rect, scale);
            }
        }
        let nearest_at = |point: Pos2| {
            panel
                .seams
                .iter()
                .filter_map(|seam| {
                    let (a, b) = match seam.axis {
                        Axis::X => (map(seam.position, seam.low), map(seam.position, seam.high)),
                        Axis::Y => (map(seam.low, seam.position), map(seam.high, seam.position)),
                    };
                    let delta = b - a;
                    let t = ((point - a).dot(delta) / delta.length_sq().max(0.001)).clamp(0., 1.);
                    let distance = point.distance(a + delta * t);
                    (distance < 12.).then_some((seam, distance))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(seam, _)| seam)
        };
        if let Some(seam) = response.hover_pos().and_then(nearest_at) {
            ui.ctx().set_cursor_icon(match seam.axis {
                Axis::X => egui::CursorIcon::ResizeHorizontal,
                Axis::Y => egui::CursorIcon::ResizeVertical,
            });
        }
        let mut action = None;
        let events = if ui.is_enabled() {
            ui.input(|input| input.events.clone())
        } else {
            Vec::new()
        };
        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                } if response.rect.contains(pos)
                    && ui.ctx().layer_id_at(pos) == Some(ui.layer_id()) =>
                {
                    if let Some(seam) = nearest_at(pos) {
                        response.request_focus();
                        self.selected_split_seam = Some(seam.id.clone());
                        self.seam_position = seam.position;
                        self.seam_drag = Some((seam.id.clone(), seam.position));
                        self.seam_anchor = Some((pos, seam.position));
                    }
                }
                egui::Event::PointerMoved(pos)
                | egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    if let (Some((id, value)), Some((origin, accepted))) =
                        (&mut self.seam_drag, self.seam_anchor)
                    {
                        if let Some(seam) = panel.seams.iter().find(|seam| &seam.id == id) {
                            let delta = match seam.axis {
                                Axis::X => pos.x - origin.x,
                                Axis::Y => pos.y - origin.y,
                            };
                            *value = accepted + f64::from(delta) / f64::from(scale);
                            self.seam_position = *value;
                        }
                    }
                    if matches!(event, egui::Event::PointerButton { pressed: false, .. }) {
                        if let Some((seam, position)) = self.seam_drag.take() {
                            if self
                                .seam_anchor
                                .is_some_and(|(_, accepted)| position != accepted)
                            {
                                action = Some(SeamEdit::Move { seam, position });
                            }
                        }
                        self.seam_anchor = None;
                    }
                }
                egui::Event::PointerGone => {
                    self.cancel_seam_drag();
                    action = None;
                }
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                } => {
                    self.cancel_seam_drag();
                    action = None;
                }
                _ => {}
            }
        }
        for seam in &panel.seams {
            let position = self
                .seam_drag
                .as_ref()
                .or(self.seam_candidate.as_ref())
                .filter(|(id, _)| id == &seam.id)
                .map_or(seam.position, |(_, p)| *p);
            let (a, b) = match seam.axis {
                Axis::X => (map(position, seam.low), map(position, seam.high)),
                Axis::Y => (map(seam.low, position), map(seam.high, position)),
            };
            painter.line_segment(
                [a, b],
                Stroke::new(
                    if self.selected_split_seam.as_ref() == Some(&seam.id) {
                        2.5
                    } else {
                        1.2
                    },
                    ui.visuals().selection.stroke.color,
                ),
            );
        }
        ui.add_space(super::form_controls::TOOLBAR_ROW_GAP);
        super::form_controls::toolbar_row(ui, |ui| {
            egui::ComboBox::from_id_salt("box-split-seam")
                .selected_text(
                    panel
                        .seams
                        .iter()
                        .position(|s| Some(&s.id) == self.selected_split_seam.as_ref())
                        .map(|i| split_seam_label(ui.ctx(), &panel.seams[i], i))
                        .unwrap_or_else(|| "—".into()),
                )
                .show_ui(ui, |ui| {
                    for (index, seam) in panel.seams.iter().enumerate() {
                        if ui
                            .selectable_value(
                                &mut self.selected_split_seam,
                                Some(seam.id.clone()),
                                split_seam_label(ui.ctx(), seam, index),
                            )
                            .changed()
                        {
                            self.seam_position = seam.position;
                        }
                    }
                });
            let axis = panel
                .seams
                .iter()
                .find(|seam| Some(&seam.id) == self.selected_split_seam.as_ref())
                .map_or("—", |seam| match seam.axis {
                    Axis::X => "X",
                    Axis::Y => "Y",
                });
            ui.label(axis);
            super::form_controls::numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(&mut self.seam_position)
                    .speed(0.1)
                    .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                    .suffix(" mm"),
                106.0,
            );

            let selected = self.selected_split_seam.clone();
            for (key, kind) in [
                ("box.split.move", 0),
                ("box.split.center", 1),
                ("box.split.distribute", 2),
            ] {
                if ui
                    .add_enabled(
                        selected.is_some() && self.job.is_none(),
                        egui::Button::new(tr(ui.ctx(), key)),
                    )
                    .clicked()
                {
                    let seam = selected.clone().unwrap_or_default();
                    action = Some(match kind {
                        0 => SeamEdit::Move {
                            seam,
                            position: self.seam_position,
                        },
                        1 => SeamEdit::Center(seam),
                        _ => SeamEdit::Distribute(seam),
                    });
                }
            }
        });
        super::form_controls::toolbar_row(ui, |ui| {
            let current_method = self
                .definition
                .split
                .as_ref()
                .and_then(|s| s.panel_methods.get(&panel.panel_id))
                .map(|m| m.method);
            let mut method = current_method;
            egui::ComboBox::from_id_salt("box-panel-method")
                .selected_text(tr(ui.ctx(), seam_method_key(method)))
                .show_ui(ui, |ui| {
                    for choice in [
                        None,
                        Some(SeamMethod::Finger),
                        Some(SeamMethod::Dovetail),
                        Some(SeamMethod::Backing),
                    ] {
                        ui.selectable_value(
                            &mut method,
                            choice,
                            tr(ui.ctx(), seam_method_key(choice)),
                        );
                    }
                });
            if method != current_method {
                action = Some(SeamEdit::Method(method));
            }
            if ui.button(tr(ui.ctx(), "box.split.suggest")).clicked() {
                action = Some(SeamEdit::Suggest);
            }
            if ui.button(tr(ui.ctx(), "box.split.recalculate")).clicked() {
                action = Some(SeamEdit::Recalculate);
            }
        });
        for (index, diagnostic) in panel.diagnostics.iter().enumerate() {
            ui.push_id((&panel.panel_id, index), |ui| {
                super::form_controls::error_details(
                    ui,
                    split_diagnostic_key(&diagnostic.code),
                    &diagnostic.message,
                );
            });
        }
        if let Some(edit) = action {
            self.seam_candidate = match &edit {
                SeamEdit::Move { seam, position } => Some((seam.clone(), *position)),
                _ => None,
            };
            self.seam_request = Some(SeamRequest {
                panel: panel.source_panel,
                edit,
            });
            self.start_generation(ui.ctx());
        }
    }
}

fn split_diagnostic_key(code: &str) -> &'static str {
    match code {
        "split_suggestion_unresolved" => "box.split.diagnostic.unresolved",
        "split_stale_source" => "box.split.diagnostic.stale_source",
        "split_invalid_plan" => "box.split.diagnostic.invalid_plan",
        "split_stale_method" => "box.split.diagnostic.stale_method",
        _ => "box.split.diagnostic.other",
    }
}

// Wide enough for a date, the measures and the compartments on one line.
const HISTORY_POPUP_WIDTH: f32 = 480.;
const HISTORY_POPUP_ROWS_HEIGHT: f32 = 330.;
const HISTORY_GLYPH: f32 = 18.;
/// Between the title and the first control group of the header.
const HEADER_GROUP_GAP: f32 = 16.;
const HEADER_BOTTOM_GAP: f32 = 4.;

/// What the editor shows of the application-local generation history.
struct HistoryView {
    rows: Vec<HistoryRow>,
    /// Why the history file could not be read or changed.
    error: Option<String>,
}

struct HistoryRow {
    when: String,
    summary: String,
    definition: Result<BoxDefinition, String>,
}

/// A measure without trailing zeros, at most two decimals.
fn history_measure(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn history_view(ctx: &egui::Context, history: &crate::box_history::BoxHistory) -> HistoryView {
    let entries = history.entries();
    let instants: Vec<u64> = entries
        .iter()
        .map(|entry| entry.generated_unix_ms)
        .collect();
    let rows = entries
        .into_iter()
        .zip(crate::box_history::calendar_minutes(&instants))
        .map(|(entry, minute)| {
            let [year, month, day, hour, minute_of_hour] = minute.fields;
            let when = super::localization::text_with(
                ctx,
                if minute.local {
                    "box.history.when"
                } else {
                    "box.history.when_utc"
                },
                &[
                    ("year", format!("{year:04}")),
                    ("month", format!("{month:02}")),
                    ("day", format!("{day:02}")),
                    ("hour", format!("{hour:02}")),
                    ("minute", format!("{minute_of_hour:02}")),
                ],
            );
            let summary = match &entry.definition {
                Ok(definition) => {
                    let summary = super::localization::text_with(
                        ctx,
                        "box.history.summary",
                        &[
                            ("width", history_measure(definition.width)),
                            ("depth", history_measure(definition.depth)),
                            ("height", {
                                let height = match definition.front_height {
                                    Some(front) if definition.sloped() => format!(
                                        "{}/{}",
                                        history_measure(definition.height),
                                        history_measure(front)
                                    ),
                                    _ => history_measure(definition.height),
                                };
                                // A tilted floor shows its rise after the height.
                                match definition.floor_rise {
                                    Some(rise) if definition.tilted() => {
                                        format!("{height} ↗{}", history_measure(rise))
                                    }
                                    _ => height,
                                }
                            }),
                            ("thickness", history_measure(definition.thickness)),
                        ],
                    );
                    if definition.compartments && (definition.columns > 1 || definition.rows > 1) {
                        super::localization::text_with(
                            ctx,
                            "box.history.summary_compartments",
                            &[
                                ("summary", summary),
                                ("columns", definition.columns.to_string()),
                                ("rows", definition.rows.to_string()),
                            ],
                        )
                    } else {
                        summary
                    }
                }
                Err(_) => tr(ctx, "box.history.invalid"),
            };
            HistoryRow {
                when,
                summary,
                definition: entry.definition,
            }
        })
        .collect();
    HistoryView {
        rows,
        error: history.damaged().map(str::to_owned),
    }
}

fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

enum BoxAction {
    None,
    Cancel,
    Apply {
        publication: Box<BoxDocumentProposal>,
        open_nesting: bool,
    },
    ApplyCoupon(Box<BoxDocumentProposal>),
    /// Leave the rectangular box for the folding carton, in the same window.
    SwitchToCarton,
    SwitchToPolyhedra,
}

impl Studio {
    pub(super) fn begin_box_editor(&mut self, ctx: &egui::Context) {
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
        self.begin_editor(super::EditorKind::Box);
        let family = match crate::box_family_host::selected_family(&self.doc, &self.selected_ids())
        {
            Ok(family) => family.cloned(),
            Err(error) => {
                self.notice = tr(ctx, "box.family.cannot_edit");
                self.attach_notice_details(error);
                return;
            }
        };
        let document_id = format!("studio-session:{:p}", &self.doc);
        let mut editor = BoxEditor::new(document_id, self.revision);
        if let Some(family) = family {
            editor.apply_preset_definition(family.definition);
            editor.create_assembly_page = family.create_reference_sheet;
            editor.group_panels = family.group_panels;
            editor.copy_count = self
                .doc
                .box_copies
                .iter()
                .filter(|c| c.family_id == family.id)
                .count();
            editor.family_id = Some(family.id);
        }
        editor.start_generation(ctx);
        self.box_editor = Some(editor);
        self.notice = tr(ctx, "box.ready");
    }

    /// Give the open Box Designer draft a sloping rim, for the diagnostic
    /// bridge: no lid, no split, dividers under the lower wall. The document
    /// is untouched until Generate.
    pub(super) fn set_box_draft_slope(&mut self, front_height: f64) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        let definition = &mut editor.definition;
        definition.lid_style = LidStyle::None;
        definition.split = None;
        definition.front_height = Some(front_height);
        definition.divider_height = definition
            .divider_height
            .min(front_height)
            .min(definition.height);
        editor.mark_changed();
        true
    }

    /// Give the open Box Designer draft a tilted floor, for the diagnostic
    /// bridge: no lid, no split. The document is untouched until Generate.
    pub(super) fn set_box_draft_tilt(&mut self, floor_rise: f64) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        let definition = &mut editor.definition;
        definition.lid_style = LidStyle::None;
        definition.split = None;
        definition.floor_rise = Some(floor_rise);
        editor.mark_changed();
        true
    }

    /// Give the open Box Designer draft explicit divider positions, for the
    /// diagnostic bridge, through the same path as loading a preset. The
    /// document is untouched until Generate.
    pub(super) fn set_box_draft_layout(
        &mut self,
        layout: sparkline_box_design::WallLayout,
    ) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        let mut definition = editor.definition.clone();
        definition.wall_layout = Some(layout);
        editor.apply_preset_definition(definition);
        true
    }

    /// Show the inset lid in the open Box Designer draft with these openings,
    /// for the diagnostic bridge.
    pub(super) fn set_box_draft_openings(
        &mut self,
        openings: Vec<InsetOpening>,
        placement: SlotPlacement,
    ) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        let mut definition = editor.definition.clone();
        definition.lid_style = LidStyle::Inset;
        definition.divider_height = definition.height - definition.thickness;
        definition.inset_openings = openings;
        definition.inset_slot_placement = placement;
        editor.apply_preset_definition(definition);
        editor.settings_tab = SettingsTab::Lid;
        true
    }

    /// Turn on panel splitting in the open Box Designer draft with a small
    /// usable area, for the diagnostic bridge.
    pub(super) fn set_box_draft_size(&mut self, [width, depth]: [f64; 2]) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        (editor.definition.width, editor.definition.depth) = (width, depth);
        editor.mark_changed();
        true
    }

    /// Chooses "dimensions from compartments" as the selector would.
    pub(super) fn set_box_draft_from_compartments(&mut self) -> bool {
        self.box_editor.as_mut().is_some_and(|editor| {
            let changed = editor
                .change_dimension_basis(DimensionBasis::Compartments)
                .is_ok();
            if changed {
                editor.mark_changed();
            }
            changed
        })
    }

    pub(super) fn set_box_draft_split(&mut self, usable: f64) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        let thickness = editor.definition.thickness;
        editor.definition.split = Some(SplitPolicy {
            usable_width: usable,
            usable_height: usable,
            rotate: true,
            method: SeamMethod::Dovetail,
            pitch: 4.0 * thickness,
            depth: thickness / 2.0,
            backing_width: Some(6.0 * thickness),
            panel_overrides: Default::default(),
            panel_methods: Default::default(),
        });
        editor.mark_changed();
        true
    }

    /// Switch the Box Designer to or from full screen, for the diagnostic bridge.
    pub(super) fn set_box_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        review_window::set_fullscreen(ctx, on);
    }

    /// Show one review tab of the open Box Designer, for the diagnostic bridge.
    pub(super) fn show_box_review(&mut self, name: &str) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        editor.review_tab = match name {
            "design" => ReviewTab::Design,
            "assembly" => ReviewTab::Assembly,
            "pieces" => ReviewTab::Pieces,
            "joints" => ReviewTab::Joints,
            _ => return false,
        };
        true
    }

    /// Show the lid settings of an open Box Designer, for the diagnostic bridge.
    pub(super) fn show_box_lid_settings(&mut self) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        editor.settings_tab = SettingsTab::Lid;
        true
    }

    /// Show the lid settings with the list of lid styles open, for the
    /// diagnostic bridge. Nothing is chosen.
    pub(super) fn reveal_box_lid_choices(&mut self) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        editor.settings_tab = SettingsTab::Lid;
        editor.open_lid_choices = true;
        true
    }

    /// Open the preset list of an open Box Designer, for the diagnostic
    /// bridge. Nothing is loaded or saved.
    pub(super) fn reveal_box_presets(&mut self) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        editor.preset_state.reveal();
        true
    }

    /// Open the recent-generations list of an open Box Designer, for the
    /// diagnostic bridge. No entry is loaded.
    pub(super) fn reveal_box_history(&mut self) -> bool {
        let Some(editor) = self.box_editor.as_mut() else {
            return false;
        };
        editor.history_reveal = true;
        true
    }

    pub(super) fn cancel_box_editor(&mut self) {
        if let Some(editor) = &mut self.box_editor {
            editor.cancel();
        }
        self.box_editor = None;
        if let Some(editor) = &mut self.carton_editor {
            editor.cancel();
        }
        self.carton_editor = None;
        self.poly_editor = None;
    }

    pub(super) fn box_window(&mut self, ctx: &egui::Context) {
        if self.poly_editor.is_some() {
            self.poly_window(ctx);
            return;
        }
        if self.carton_editor_open() {
            self.carton_window(ctx);
            return;
        }
        let Some(mut editor) = self.box_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            editor.cancel();
            self.notice = tr(ctx, "box.document_changed");
            return;
        }
        let history_path = crate::box_history::BoxHistory::path_beside(&self.preferences_path);
        if editor.history.is_none() {
            editor.history = Some(history_view(
                ctx,
                &crate::box_history::BoxHistory::open(history_path.clone()),
            ));
        }
        let project_input_blocked = self.pending.is_some() || self.close_origin.is_some();
        let mut action = editor.show(ctx, &self.doc, &mut self.preferences, project_input_blocked);
        if std::mem::take(&mut editor.history_clear_requested) {
            let mut history = crate::box_history::BoxHistory::open(history_path.clone());
            let cleared = history.clear();
            let mut view = history_view(ctx, &history);
            if let Err(error) = cleared {
                view.error = Some(error);
            }
            editor.history = Some(view);
        }
        if let Some(before) = editor.take_preset_before() {
            if let Err(error) = crate::box_presets::persist_changes(
                &self.preferences_path,
                before,
                &mut self.preferences,
            ) {
                editor.preset_persistence_failed(error.to_string());
                action = BoxAction::None;
            }
        }
        self.finish_box_action(ctx, editor, action);
    }

    fn finish_box_action(&mut self, ctx: &egui::Context, mut editor: BoxEditor, action: BoxAction) {
        let history_path = crate::box_history::BoxHistory::path_beside(&self.preferences_path);
        match action {
            BoxAction::None => self.box_editor = Some(editor),
            BoxAction::Cancel => editor.cancel(),
            BoxAction::SwitchToPolyhedra => {
                editor.cancel();
                self.open_poly_editor(ctx, None);
            }
            BoxAction::SwitchToCarton => {
                editor.cancel();
                self.open_carton_editor(ctx);
            }
            BoxAction::Apply {
                publication,
                open_nesting,
            } => {
                editor.cancel();
                let generated = editor.definition.clone();
                let revision_before = self.revision;
                let publication = *publication;
                // The handoff spans generated Pages, independently of the
                // current-page selection filter and the Select results option.
                let generated_ids = publication
                    .proposal
                    .document
                    .box_families
                    .last()
                    .map(|family| {
                        family
                            .members
                            .iter()
                            .map(|member| member.object_id)
                            .collect()
                    })
                    .unwrap_or_default();
                let first_reference = self.doc.reference_sheets.len();
                let added_references =
                    publication.proposal.document.reference_sheets.len() > first_reference;
                self.adopt_artwork_proposal(publication.proposal);
                if added_references && !open_nesting {
                    self.open_reference_sheets(first_reference);
                }
                if publication.notices.is_empty() {
                    self.notice = tr(ctx, "box.published");
                } else {
                    self.notice = box_publication_notice_text(ctx, &publication.notices);
                }
                self.attach_notice_details(box_publication_details(&publication.notices));
                // Remember what was actually generated. A history failure never
                // undoes the generation; it is reported with its detail.
                if self.revision != revision_before {
                    if let Err(error) = crate::box_history::BoxHistory::open(history_path)
                        .record(&generated, unix_ms_now())
                    {
                        self.notice =
                            format!("{} {}", self.notice, tr(ctx, "box.history.record_failed"));
                        self.attach_notice_details(error);
                    }
                }
                if open_nesting {
                    self.begin_nesting_for_ids(ctx, generated_ids);
                }
            }
            BoxAction::ApplyCoupon(publication) => {
                editor.cancel_review_gestures();
                editor.mark_changed();
                let publication = *publication;
                self.adopt_artwork_proposal(publication.proposal);
                self.notice = if publication.notices.is_empty() {
                    tr(ctx, "box.coupon.published")
                } else {
                    box_publication_notice_text(ctx, &publication.notices)
                };
                self.attach_notice_details(box_publication_details(&publication.notices));
                editor.source_revision = self.revision;
                editor.preview_due = Some(Instant::now());
                ctx.request_repaint();
                self.box_editor = Some(editor);
            }
        }
    }
}

fn reference_sheet_text(ctx: &egui::Context) -> crate::box_reference_sheet::SheetText {
    crate::box_reference_sheet::SheetText {
        title: tr(ctx, "box.sheet.title"),
        subtitle: tr(ctx, "box.sheet.subtitle"),
        notes: [
            tr(ctx, "box.sheet.step1"),
            tr(ctx, "box.sheet.step2"),
            tr(ctx, "box.sheet.step3"),
        ],
        components: tr(ctx, "box.sheet.components"),
        component_hint: tr(ctx, "box.sheet.component_hint"),
        overview_hint: tr(ctx, "box.sheet.overview_hint"),
    }
}

fn box_publication_details(notices: &[BoxPublicationNotice]) -> String {
    notices
        .iter()
        .map(|notice| match notice {
            BoxPublicationNotice::Engine(diagnostic) => format!(
                "{} [{}]: {}",
                diagnostic.code,
                diagnostic.panel_id.as_deref().unwrap_or("document"),
                diagnostic.message
            ),
            BoxPublicationNotice::AssemblyReferencesRelocated { count } => {
                format!("Assembly references relocated: {count}")
            }
            BoxPublicationNotice::CutTopologyNormalized { max_error_mm } => {
                format!("Maximum cut normalization error: {max_error_mm:.12} mm")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn box_publication_notice_text(ctx: &egui::Context, notices: &[BoxPublicationNotice]) -> String {
    notices
        .iter()
        .map(|notice| match notice {
            BoxPublicationNotice::AssemblyReferencesRelocated { count } => {
                super::localization::counted(ctx, "box.notice.references_relocated", *count)
            }
            BoxPublicationNotice::CutTopologyNormalized { .. } => tr(ctx, "box.notice.normalized"),
            BoxPublicationNotice::Engine(diagnostic)
                if diagnostic.code == "coupon_requires_material_test" =>
            {
                tr(ctx, "box.notice.coupon_material_test")
            }
            BoxPublicationNotice::Engine(diagnostic) => diagnostic.message.clone(),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Independent families of the Box Designer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BoxType {
    Rectangular,
    FoldingCarton,
    Polyhedra,
}

impl BoxType {
    fn key(self) -> &'static str {
        match self {
            Self::Rectangular => "box.type.rectangular",
            Self::FoldingCarton => "box.type.folding_carton",
            Self::Polyhedra => "poly.title",
        }
    }
}

/// The type selector shared by both sides of the Box Designer. Returns the
/// other type when the operator picks it.
fn box_type_selector(ui: &mut egui::Ui, current: BoxType) -> Option<BoxType> {
    let caption = ui.label(tr(ui.ctx(), "box.type"));
    let shown = tr(ui.ctx(), current.key());
    let mut picked = current;
    let selector = egui::ComboBox::from_id_salt("box-type")
        .selected_text(&shown)
        .show_ui(ui, |ui| {
            let mut chosen = false;
            for box_type in [
                BoxType::Rectangular,
                BoxType::FoldingCarton,
                BoxType::Polyhedra,
            ] {
                let label = tr(ui.ctx(), box_type.key());
                chosen |= ui.selectable_value(&mut picked, box_type, label).clicked();
            }
            chosen
        });
    super::form_controls::finish_combo_choice(selector, caption.id, &shown);
    (picked != current).then_some(picked)
}

/// A captioned selector on the same label and field columns as `numeric_row`.
fn choice_row(
    ui: &mut egui::Ui,
    key: &str,
    add_selector: impl FnOnce(&mut egui::Ui, f32) -> egui::Response,
) -> egui::Response {
    let available = ui.available_width();
    let label_width = (available * 0.44).min(112.);
    let field_width = (available - label_width - ui.spacing().item_spacing.x).max(1.);
    ui.horizontal(|ui| {
        let caption = super::form_controls::label_cell(ui, tr(ui.ctx(), key), label_width);
        super::form_controls::compact_fields(ui);
        add_selector(ui, field_width).labelled_by(caption.id)
    })
    .inner
}

fn mm_row(
    ui: &mut egui::Ui,
    key: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
) -> bool {
    mm_row_when(ui, key, value, range, true, "")
}

/// `mm_row` that can be unavailable, naming the reason on hover.
fn mm_row_when(
    ui: &mut egui::Ui,
    key: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    enabled: bool,
    reason_key: &str,
) -> bool {
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            let response = super::form_controls::numeric_row(
                ui,
                tr(ui.ctx(), key),
                crate::app::numeric_stepper::DragValue::new(value)
                    .speed(0.1)
                    .range(range)
                    .fixed_decimals(super::ui::decimal_places(ui.ctx()))
                    .suffix(" mm"),
            );
            if enabled {
                response
            } else {
                response.on_disabled_hover_text(tr(ui.ctx(), reason_key))
            }
        })
        .inner;
    numeric_change(response)
}

fn count_row(ui: &mut egui::Ui, key: &str, value: &mut u32) -> bool {
    let response = super::form_controls::numeric_row(
        ui,
        tr(ui.ctx(), key),
        crate::app::numeric_stepper::DragValue::new(value)
            .speed(1)
            .range(1..=1000),
    );
    numeric_change(response)
}

fn numeric_change(response: egui::Response) -> bool {
    let ctx = &response.ctx;
    // DragValue reads Escape when focus is lost but leaves it for the dialog.
    if response.enabled()
        && ctx.memory(|memory| memory.had_focus_last_frame(response.id))
        && ctx.data(|data| data.get_temp::<String>(response.id).is_some())
        && review_window::consume_escape(ctx)
    {
        super::numeric_stepper::cancel_value_edit(ctx, response.id);
    }
    response.changed()
}

fn lid_style_label(ctx: &egui::Context, value: LidStyle) -> String {
    tr(
        ctx,
        match value {
            LidStyle::None => "box.lid.none",
            LidStyle::Flat => "box.lid.flat",
            LidStyle::OverTheTop => "box.lid.over_the_top",
            LidStyle::OnTop => "box.lid.on_top",
            LidStyle::FlatBrim => "box.lid.flat_brim",
            LidStyle::FlatFang => "box.lid.flat_fang",
            LidStyle::Inset => "box.lid.inset",
        },
    )
}

fn slot_placement_label(ctx: &egui::Context, value: SlotPlacement) -> String {
    tr(
        ctx,
        match value {
            SlotPlacement::Inside => "box.inset.placement.inside",
            SlotPlacement::Edge => "box.inset.placement.edge",
        },
    )
}

fn lid_handle_label(ctx: &egui::Context, value: LidHandle) -> String {
    tr(
        ctx,
        match value {
            LidHandle::None => "box.handle.none",
            LidHandle::LongRounded => "box.handle.rounded",
            LidHandle::LongTrapezoid => "box.handle.trapezoid",
            LidHandle::LongDoubleRounded => "box.handle.double_rounded",
            LidHandle::Knob => "box.handle.knob",
        },
    )
}

fn seam_method_label(ctx: &egui::Context, value: SeamMethod) -> String {
    tr(
        ctx,
        match value {
            SeamMethod::Dovetail => "box.split.method.dovetail",
            SeamMethod::Finger => "box.split.method.finger",
            SeamMethod::Backing => "box.split.method.backing",
        },
    )
}

#[derive(Clone, Copy)]
struct PlanTransform {
    body: Rect,
    scale: f32,
    width: f64,
    depth: f64,
}

impl PlanTransform {
    fn model_to_screen(self, x: f64, y: f64) -> Pos2 {
        Pos2::new(
            self.body.left() + x as f32 * self.scale,
            self.body.bottom() - y as f32 * self.scale,
        )
    }

    fn screen_to_model(self, point: Pos2) -> [f64; 2] {
        [
            f64::from((point.x - self.body.left()) / self.scale),
            f64::from((self.body.bottom() - point.y) / self.scale),
        ]
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_partition_plan(
    painter: &egui::Painter,
    rect: Rect,
    definition: &BoxDefinition,
    evaluated: &EvaluatedPartition,
    selected_cell: Option<CellId>,
    selected_wall: Option<WallId>,
    link: Option<&partition::DividerLinkState>,
    grid_visible: bool,
    grid_step: f64,
    anchor: Option<PlanTransform>,
    edge_handles: bool,
) -> PlanTransform {
    painter.rect_filled(rect, 0.0, painter.ctx().style().visuals.extreme_bg_color);
    // The margin holds the external dimensions of the body.
    let inset = rect.shrink(PLAN_MARGIN);
    let fit = (inset.width() / definition.width as f32)
        .min(inset.height() / definition.depth as f32)
        .max(0.001);
    let scale = anchor.map_or(fit, |anchor| anchor.scale.min(fit));
    let size = Vec2::new(
        definition.width as f32 * scale,
        definition.depth as f32 * scale,
    );
    let body = match anchor {
        // Keep the top-left corner where the gesture found it, inside the margin.
        Some(anchor) => {
            let body = Rect::from_min_size(anchor.body.min, size);
            body.translate(Vec2::new(
                (inset.right() - body.right()).min(0.0),
                (inset.bottom() - body.bottom()).min(0.0),
            ))
        }
        None => Rect::from_center_size(rect.center(), size),
    };
    let transform = PlanTransform {
        body,
        scale,
        width: definition.width,
        depth: definition.depth,
    };
    if grid_visible {
        let display_step =
            bounded_grid_step(grid_step, definition.width.max(definition.depth), 150);
        let visuals = painter.ctx().style().visuals.clone();
        let minor = if visuals.dark_mode {
            visuals.widgets.noninteractive.bg_stroke
        } else {
            // The construction lattice must recede behind walls and artwork.
            Stroke::new(0.5, Color32::from_gray(235))
        };
        for index in 1..=(definition.width / display_step).floor() as usize {
            let x = index as f64 * display_step;
            let screen = transform.model_to_screen(x, 0.0).x;
            painter.vline(screen, body.y_range(), minor);
        }
        for index in 1..=(definition.depth / display_step).floor() as usize {
            let y = index as f64 * display_step;
            let screen = transform.model_to_screen(0.0, y).y;
            painter.hline(body.x_range(), screen, minor);
        }
    }
    for cell in &evaluated.cells {
        if selected_cell == Some(cell.id) {
            for tile in &cell.tiles {
                let min = transform.model_to_screen(tile[0], tile[3]);
                let max = transform.model_to_screen(tile[2], tile[1]);
                painter.rect_filled(
                    Rect::from_min_max(min, max),
                    0.0,
                    Color32::from_rgba_unmultiplied(227, 120, 65, 50),
                );
            }
        }
        let center = transform.model_to_screen(
            (cell.bounds[0] + cell.bounds[2]) / 2.0,
            (cell.bounds[1] + cell.bounds[3]) / 2.0,
        );
        let label = if cell.rectangular {
            format!(
                "{} × {}",
                super::ui::format_measurement(painter.ctx(), cell.bounds[2] - cell.bounds[0]),
                super::ui::format_measurement(painter.ctx(), cell.bounds[3] - cell.bounds[1])
            )
        } else {
            format!(
                "{} mm²",
                super::ui::format_measurement(painter.ctx(), cell.area)
            )
        };
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.0),
            painter.ctx().style().visuals.text_color(),
        );
    }
    let accent = Color32::from_rgb(227, 120, 65);
    let mut lock = None;
    for wall in &evaluated.walls {
        let selected = selected_wall == Some(wall.id);
        let linked = link.is_some_and(|link| link.members.contains(&wall.id));
        let stroke = if selected {
            Stroke::new(2.2, accent)
        } else if linked {
            Stroke::new(2., accent.gamma_multiply(0.64))
        } else {
            Stroke::new(1.3, Color32::from_rgb(142, 166, 180))
        };
        let (start, end) = match wall.axis {
            Axis::X => (
                transform.model_to_screen(wall.position, wall.bounds[1]),
                transform.model_to_screen(wall.position, wall.bounds[3]),
            ),
            Axis::Y => (
                transform.model_to_screen(wall.bounds[0], wall.position),
                transform.model_to_screen(wall.bounds[2], wall.position),
            ),
        };
        painter.line_segment([start, end], stroke);
        if selected {
            lock = link.map(|link| (start.lerp(end, 0.5), link.members.len() > 1));
        }
    }
    if let Some((center, linked)) = lock {
        paint_segment_lock(painter, center, linked, accent);
    }
    painter.rect_stroke(
        body,
        0.0,
        Stroke::new(2.0, Color32::from_rgb(0, 170, 210)),
        egui::StrokeKind::Inside,
    );
    if edge_handles {
        let grip = Color32::from_rgb(0, 170, 210);
        for (_, rect) in edge_grips(body) {
            painter.rect_filled(rect, 3.0, grip);
        }
    }
    paint_external_dimensions(painter, body, definition);
    transform
}

/// Outer size of the box body, without lid or handles.
fn external_body_size(definition: &BoxDefinition) -> [f64; 2] {
    let walls = 2.0 * definition.thickness;
    [definition.width + walls, definition.depth + walls]
}

fn paint_external_dimensions(painter: &egui::Painter, body: Rect, definition: &BoxDefinition) {
    let ctx = painter.ctx();
    let visuals = ctx.style().visuals.clone();
    let color = visuals.text_color();
    let stroke = Stroke::new(1.0, visuals.weak_text_color());
    let font = egui::FontId::proportional(12.0);
    let measure = |value: f64| super::ui::format_measurement(ctx, value);
    let [width, depth] = external_body_size(definition).map(measure);
    // A dimension line with end ticks, interrupted by its own value.
    let line = |from: Pos2, to: Pos2, text: String, angle: f32| {
        let tick = (to - from).normalized().rot90() * 4.0;
        painter.line_segment([from, to], stroke);
        painter.line_segment([from - tick, from + tick], stroke);
        painter.line_segment([to - tick, to + tick], stroke);
        let galley = painter.layout_no_wrap(format!("{text} mm"), font.clone(), color);
        let size = galley.size();
        let center = from.lerp(to, 0.5);
        let gap = size + Vec2::new(8.0, 0.0);
        let turned = if angle == 0.0 {
            gap
        } else {
            Vec2::new(gap.y, gap.x)
        };
        painter.rect_filled(
            Rect::from_center_size(center, turned),
            0.0,
            visuals.extreme_bg_color,
        );
        let rotation = egui::emath::Rot2::from_angle(angle);
        let origin = center - rotation * (size / 2.0);
        painter.add(egui::epaint::TextShape::new(origin, galley, color).with_angle(angle));
    };
    let above = body.top() - 14.0;
    line(
        Pos2::new(body.left(), above),
        Pos2::new(body.right(), above),
        width,
        0.0,
    );
    let beside = body.left() - 14.0;
    line(
        Pos2::new(beside, body.bottom()),
        Pos2::new(beside, body.top()),
        depth,
        -std::f32::consts::FRAC_PI_2,
    );
    let outer_height = |internal: f64| measure(internal + definition.thickness);
    let caption = match definition.front_height {
        // Around a tilted floor the walls measure from the table to the rim.
        _ if definition.tilted() => super::localization::text_with(
            ctx,
            "box.plan.external_sloped",
            &[
                (
                    "back",
                    outer_height(definition.height + definition.floor_lift_at(definition.depth)),
                ),
                (
                    "front",
                    outer_height(definition.front_wall_height() + definition.floor_lift_at(0.0)),
                ),
            ],
        ),
        Some(front) => super::localization::text_with(
            ctx,
            "box.plan.external_sloped",
            &[
                ("back", outer_height(definition.height)),
                ("front", outer_height(front)),
            ],
        ),
        None => super::localization::text_with(
            ctx,
            "box.plan.external",
            &[("height", outer_height(definition.height))],
        ),
    };
    painter.text(
        Pos2::new(body.center().x, body.bottom() + 8.0),
        egui::Align2::CENTER_TOP,
        caption,
        font.clone(),
        color,
    );
}

fn paint_segment_lock(painter: &egui::Painter, center: Pos2, linked: bool, color: Color32) {
    let point = |x, y| center + Vec2::new(x, y);
    let background = painter.ctx().style().visuals.extreme_bg_color;
    painter.rect_filled(
        Rect::from_center_size(center, Vec2::splat(19.)),
        4.,
        background,
    );
    let shackle = if linked {
        [
            point(-3.5, 0.),
            point(-3.5, -8.5),
            point(3.5, -8.5),
            point(3.5, 0.),
        ]
    } else {
        [
            point(-6.5, -3.5),
            point(-6.5, -10.),
            point(2., -10.),
            point(2., 0.),
        ]
    };
    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
        shackle,
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.8, color),
    ));
    painter.rect_filled(
        Rect::from_min_max(point(-5.5, -0.5), point(5.5, 7.)),
        2.,
        color,
    );
    painter.circle_filled(point(0., 2.7), 1., background);
}

fn hit_wall(
    evaluated: &EvaluatedPartition,
    transform: PlanTransform,
    point: Pos2,
) -> Option<WallId> {
    let model = transform.screen_to_model(point);
    let tolerance = f64::from(8.0 / transform.scale);
    evaluated
        .walls
        .iter()
        .filter_map(|wall| {
            let (distance, within) = match wall.axis {
                Axis::X => (
                    (model[0] - wall.position).abs(),
                    model[1] >= wall.bounds[1] - tolerance
                        && model[1] <= wall.bounds[3] + tolerance,
                ),
                Axis::Y => (
                    (model[1] - wall.position).abs(),
                    model[0] >= wall.bounds[0] - tolerance
                        && model[0] <= wall.bounds[2] + tolerance,
                ),
            };
            (within && distance <= tolerance).then_some((wall.id, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|value| value.0)
}

/// The painted grips of the right (`Axis::X`) and bottom (`Axis::Y`) outer walls.
fn edge_grips(body: Rect) -> [(Axis, Rect); 2] {
    [
        (
            Axis::X,
            Rect::from_center_size(body.right_center(), Vec2::new(6.0, 26.0)),
        ),
        (
            Axis::Y,
            Rect::from_center_size(body.center_bottom(), Vec2::new(26.0, 6.0)),
        ),
    ]
}

/// The grip under the pointer. A grip is what the operator sees and presses, so
/// it wins over a divider that ends beneath it.
fn hit_grip(transform: PlanTransform, point: Pos2) -> Option<Axis> {
    edge_grips(transform.body)
        .into_iter()
        .find_map(|(axis, rect)| rect.expand(4.0).contains(point).then_some(axis))
}

/// The right (`Axis::X`) or bottom (`Axis::Y`) outer wall under the pointer.
fn hit_edge(transform: PlanTransform, point: Pos2) -> Option<Axis> {
    let [x, y] = transform.screen_to_model(point);
    let tolerance = f64::from(8.0 / transform.scale);
    let along = |value: f64, extent: f64| value >= -tolerance && value <= extent + tolerance;
    let right = (x - transform.width).abs();
    let bottom = y.abs();
    let on_right = right <= tolerance && along(y, transform.depth);
    let on_bottom = bottom <= tolerance && along(x, transform.width);
    match (on_right, on_bottom) {
        (true, true) => Some(if right <= bottom { Axis::X } else { Axis::Y }),
        (true, false) => Some(Axis::X),
        (false, true) => Some(Axis::Y),
        (false, false) => None,
    }
}

fn hit_cell(
    evaluated: &EvaluatedPartition,
    transform: PlanTransform,
    point: Pos2,
) -> Option<CellId> {
    let [x, y] = transform.screen_to_model(point);
    if x < 0.0 || y < 0.0 || x > transform.width || y > transform.depth {
        return None;
    }
    evaluated.cells.iter().find_map(|cell| {
        cell.tiles
            .iter()
            .any(|tile| x >= tile[0] && x <= tile[2] && y >= tile[1] && y <= tile[3])
            .then_some(cell.id)
    })
}

/// Smallest divider snap step the compartments editor accepts.
const FINEST_SNAP_STEP_MM: f64 = 0.01;
/// Smallest spacing of the painted construction grid.
const FINEST_GRID_LINE_MM: f64 = 0.5;
/// Screen space around the plan, in points.
const PLAN_MARGIN: f32 = 34.0;

fn bounded_grid_step(requested: f64, extent: f64, line_budget: usize) -> f64 {
    // Fine snap steps would paint a solid lattice: draw a multiple of them.
    let requested = requested.max(FINEST_SNAP_STEP_MM);
    let mut step = requested * (FINEST_GRID_LINE_MM / requested).ceil().max(1.0);
    while extent / step > line_budget.max(1) as f64 {
        step *= 2.0;
    }
    step
}

/// Screen distance, in points, within which a dragged wall takes the line of
/// a parallel divider.
const ALIGN_REACH: f32 = 8.0;

/// Clearances of `wall` that would put it on the line of another divider of
/// the same axis, so separated segments can be rejoined.
fn alignment_clearances(evaluated: &EvaluatedPartition, wall: WallId, thickness: f64) -> Vec<f64> {
    let Some(source) = evaluated.walls.iter().find(|w| w.id == wall) else {
        return Vec::new();
    };
    let shift = source.position - source.clear_before(thickness);
    evaluated
        .walls
        .iter()
        .filter(|w| w.axis == source.axis && (w.position - source.position).abs() > 1e-6)
        .map(|w| w.position - shift)
        .collect()
}

fn nearest_alignment(value: f64, candidates: &[f64], reach: f64) -> Option<f64> {
    candidates
        .iter()
        .copied()
        .filter(|candidate| (candidate - value).abs() <= reach)
        .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
}

fn snap_clear_dimension(value: f64, enabled: bool, step: f64) -> f64 {
    if enabled && step.is_finite() && step > 0.0 {
        (value / step).round() * step
    } else {
        value
    }
}

fn review_parts(
    publication: &PreparedBoxGeometry,
    thickness: f64,
) -> Result<Vec<SourcePart>, String> {
    publication
        .publication
        .proposal
        .panels
        .iter()
        .map(|panel| {
            Ok(SourcePart {
                material_mesh: publication
                    .material_mesh(&panel.id)
                    .ok_or_else(|| format!("Missing prepared material mesh for {}", panel.id))?
                    .clone(),
                id: panel.id.clone(),
                source_id: panel.source_id.clone(),
                role: panel.role.clone(),
                split_child: panel.split.is_some(),
                frame: panel.assembly_frame.clone(),
                thickness,
                loops: publication
                    .display_subpaths(&panel.id)
                    .ok_or_else(|| format!("Missing reviewed boundaries for {}", panel.id))?
                    .to_vec(),
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn paint_pieces(
    painter: &egui::Painter,
    rect: Rect,
    publication: &PreparedBoxGeometry,
    show_ids: bool,
    selected_id: Option<&str>,
    zoom: f32,
    pan: Vec2,
    fit_selected: bool,
    click: Option<Pos2>,
) -> Option<String> {
    painter.rect_filled(rect, 0.0, painter.ctx().style().visuals.extreme_bg_color);
    if publication.publication.proposal.panels.is_empty() {
        return None;
    }
    let panels: Vec<_> = publication
        .publication
        .proposal
        .panels
        .iter()
        .filter(|panel| !fit_selected || selected_id == Some(panel.id.as_str()))
        .collect();
    if panels.is_empty() {
        return None;
    }
    let max_width = panels
        .iter()
        .map(|panel| panel.bounds.max_x - panel.bounds.min_x)
        .fold(0.0, f64::max);
    let max_height = panels
        .iter()
        .map(|panel| panel.bounds.max_y - panel.bounds.min_y)
        .fold(0.0, f64::max);
    let columns = (panels.len() as f32).sqrt().ceil() as usize;
    let rows = panels.len().div_ceil(columns);
    let base_cell = Vec2::new(rect.width() / columns as f32, rect.height() / rows as f32);
    let cell = base_cell * zoom;
    let content_size = Vec2::new(cell.x * columns as f32, cell.y * rows as f32);
    let origin = rect.center() - content_size / 2.0 + pan;
    let caption_height = if show_ids { 24.0 } else { 0.0 };
    let scale = (((base_cell.x - 16.0) / max_width.max(1.0) as f32)
        .min((base_cell.y - caption_height - 16.0) / max_height.max(1.0) as f32)
        .max(0.01))
        * zoom;
    let mut clicked = None;
    for (index, panel) in panels.iter().enumerate() {
        let column = index % columns;
        let row = index / columns;
        let cell_rect = Rect::from_min_size(
            origin + Vec2::new(column as f32 * cell.x, row as f32 * cell.y),
            cell,
        );
        if click.is_some_and(|position| cell_rect.contains(position)) {
            clicked = Some(panel.id.clone());
        }
        let subpaths = publication
            .display_subpaths(&panel.id)
            .expect("prepared box geometry contains every panel display path");
        let stroke = if selected_id == Some(panel.id.as_str()) {
            Stroke::new(2.2, Color32::from_rgb(227, 120, 65))
        } else {
            Stroke::new(1.2, Color32::from_rgb(0, 170, 210))
        };
        let material_rect = Rect::from_min_max(
            cell_rect.min,
            Pos2::new(cell_rect.max.x, cell_rect.max.y - caption_height * zoom),
        );
        paint_cut_subpaths(painter, subpaths, panel, material_rect, scale, stroke);
        {
            for marking in publication.panel_references(&panel.id) {
                let path = marking.geometry.path(marking.origin, marking.size);
                paint_reference_path(painter, &path, panel, material_rect, scale);
            }
        }
        if show_ids {
            let role = tr(painter.ctx(), super::box_assembly::role_key(&panel.role));
            painter.with_clip_rect(cell_rect.intersect(rect)).text(
                Pos2::new(cell_rect.center().x, cell_rect.bottom() - 6.0),
                egui::Align2::CENTER_BOTTOM,
                format!("{:02} · {role}", index + 1),
                egui::FontId::proportional(11.0),
                painter.ctx().style().visuals.text_color(),
            );
        }
    }
    clicked
}

fn paint_reference_path(
    painter: &egui::Painter,
    path: &kurbo::BezPath,
    panel: &sparkline_box_design::Panel,
    cell: Rect,
    scale: f32,
) {
    let center = [
        (panel.bounds.min_x + panel.bounds.max_x) / 2.0,
        (panel.bounds.min_y + panel.bounds.max_y) / 2.0,
    ];
    let map = |p: kurbo::Point| {
        Pos2::new(
            cell.center().x + (p.x - center[0]) as f32 * scale,
            cell.center().y + (p.y - center[1]) as f32 * scale,
        )
    };
    let stroke = Stroke::new(1.2, painter.ctx().style().visuals.text_color());
    let mut current = None;
    let mut start = None;
    for element in path.elements() {
        match *element {
            kurbo::PathEl::MoveTo(p) => {
                current = Some(p);
                start = Some(p);
            }
            kurbo::PathEl::LineTo(p) => {
                if let Some(from) = current {
                    painter.line_segment([map(from), map(p)], stroke);
                }
                current = Some(p);
            }
            kurbo::PathEl::QuadTo(control, p) => {
                if let Some(from) = current {
                    painter.add(egui::Shape::QuadraticBezier(
                        egui::epaint::QuadraticBezierShape::from_points_stroke(
                            [map(from), map(control), map(p)],
                            false,
                            Color32::TRANSPARENT,
                            stroke,
                        ),
                    ));
                }
                current = Some(p);
            }
            kurbo::PathEl::CurveTo(a, b, p) => {
                if let Some(from) = current {
                    painter.add(egui::Shape::CubicBezier(
                        egui::epaint::CubicBezierShape::from_points_stroke(
                            [map(from), map(a), map(b), map(p)],
                            false,
                            Color32::TRANSPARENT,
                            stroke,
                        ),
                    ));
                }
                current = Some(p);
            }
            kurbo::PathEl::ClosePath => {
                if let (Some(from), Some(to)) = (current, start) {
                    painter.line_segment([map(from), map(to)], stroke);
                }
                current = start;
            }
        }
    }
}

fn paint_cut_subpaths(
    painter: &egui::Painter,
    subpaths: &[Vec<[f64; 2]>],
    panel: &sparkline_box_design::Panel,
    cell_rect: Rect,
    scale: f32,
    stroke: Stroke,
) {
    let center = [
        (panel.bounds.min_x + panel.bounds.max_x) / 2.0,
        (panel.bounds.min_y + panel.bounds.max_y) / 2.0,
    ];
    let map = |point: [f64; 2]| {
        Pos2::new(
            cell_rect.center().x + (point[0] - center[0]) as f32 * scale,
            cell_rect.center().y + (point[1] - center[1]) as f32 * scale,
        )
    };
    for subpath in subpaths {
        if subpath.len() > 1 {
            painter.add(egui::Shape::line(
                subpath.iter().copied().map(map).collect(),
                stroke,
            ));
        }
    }
}

fn split_panel_label(
    ctx: &egui::Context,
    panel: &sparkline_box_design::SplitPanelReview,
) -> String {
    let bounds = &panel.source_bounds;
    format!(
        "{} · {} × {} mm · {}",
        tr(ctx, super::box_assembly::role_key(&panel.source_panel.role)),
        super::ui::format_measurement(ctx, bounds.max_x - bounds.min_x),
        super::ui::format_measurement(ctx, bounds.max_y - bounds.min_y),
        tr(
            ctx,
            if panel.valid {
                "box.split.resolved"
            } else {
                "box.split.unresolved"
            }
        )
    )
}

fn split_seam_label(
    ctx: &egui::Context,
    seam: &sparkline_box_design::PlannedSeam,
    index: usize,
) -> String {
    format!(
        "{} {} · {} · {} mm",
        tr(ctx, "box.split.seam"),
        index + 1,
        match seam.axis {
            Axis::X => "X",
            Axis::Y => "Y",
        },
        super::ui::format_measurement(ctx, seam.position)
    )
}

fn seam_method_key(method: Option<SeamMethod>) -> &'static str {
    match method {
        None => "box.split.use_default",
        Some(SeamMethod::Finger) => "box.split.finger",
        Some(SeamMethod::Dovetail) => "box.split.dovetail",
        Some(SeamMethod::Backing) => "box.split.backing",
    }
}

#[cfg(test)]
mod display_tests;
