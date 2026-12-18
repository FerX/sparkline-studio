//! One transient right-hand editor host, with bounded background proposals.
use super::choice_tiles::ChoiceDrawing;
use super::*;
use crate::pattern_path::{PatternError, PatternMode, PatternSettings};
use crate::shape_blend::BlendError;
mod pair;
use crate::commands::modifier::native::{
    compute_offsets_cancellable_indexed, ModifierComputeError, OffsetSettings,
};
use crate::corner_rounding::{
    self, CornerCandidate, CornerError, CornerId, CornerStyle, CornerSupport,
};
#[cfg(test)]
use crate::geometry_services as geometry;
use crate::geometry_services::{
    offsets::OffsetTopology, BooleanOperation, GeometryDiagnostic, GeometryError, GeometryProposal,
    LineJoin, PlanarOptions,
};
use crate::preferences::{PreferenceError, Preferences};
use kurbo::{BezPath, Shape};
use pair::PairDraft;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
pub(super) enum ModifierKind {
    Boolean(BooleanOperation),
    Offset,
    Corners,
    /// Intermediate shapes between two objects.
    Blend,
    /// One object repeated along another.
    Pattern,
}
impl ModifierKind {
    /// These combine exactly two objects with different roles.
    fn is_pair(self) -> bool {
        matches!(self, Self::Blend | Self::Pattern)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Boolean(_) => "Boolean",
            Self::Offset => "Offset",
            Self::Corners => "Corners",
            Self::Blend => "Interpolation",
            Self::Pattern => "Pattern along path",
        }
    }

    fn error_summary_key(self) -> &'static str {
        match self {
            Self::Boolean(_) => "modifier.error_boolean",
            Self::Offset => "modifier.error_offset",
            Self::Corners => "modifier.error_corners",
            Self::Blend => "modifier.error_blend",
            Self::Pattern => "modifier.error_pattern",
        }
    }
}

#[derive(Debug)]
enum ModifierFailure {
    Other(String),
    Offset(ModifierComputeError),
    Corner(CornerError),
    Blend(BlendError),
    Pattern(PatternError),
}

impl ModifierFailure {
    fn summary_key(&self, kind: ModifierKind) -> &'static str {
        match self {
            Self::Offset(ModifierComputeError::Geometry(GeometryError::ParallelCusp {
                ..
            })) => "modifier.error_parallel_cusp",
            Self::Offset(ModifierComputeError::Geometry(GeometryError::UnsafeParallel {
                ..
            })) => "modifier.error_parallel_contacts",
            Self::Corner(error) => corner_error_key(error),
            Self::Blend(BlendError::ContourCount(..)) => "modifier.error_blend_contours",
            Self::Blend(BlendError::OpenAndClosed) => "modifier.error_blend_open",
            Self::Pattern(PatternError::Guide) => "modifier.error_pattern_guide",
            Self::Pattern(PatternError::NoRoom) => "modifier.error_pattern_room",
            _ => kind.error_summary_key(),
        }
    }
}

impl std::fmt::Display for ModifierFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Other(message) => formatter.write_str(message),
            Self::Offset(error) => error.fmt(formatter),
            Self::Corner(error) => error.fmt(formatter),
            Self::Blend(error) => error.fmt(formatter),
            Self::Pattern(error) => error.fmt(formatter),
        }
    }
}

impl From<String> for ModifierFailure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

/// Portable offset settings; never source paths, object IDs or worker state.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct OffsetPreset {
    version: u32,
    distance: f64,
    count: usize,
    step: f64,
    side: u8,
    close_contour: bool,
    cap: u8,
    join: u8,
    keep_original: bool,
}
impl OffsetPreset {
    fn validate(&self) -> Result<(), PreferenceError> {
        if self.version != 1
            || !self.distance.is_finite()
            || !(1..=1000).contains(&self.count)
            || !self.step.is_finite()
            || !(0.001..=1000.).contains(&self.step)
            || self.side > 2
            || self.cap > 1
            || self.join > 2
        {
            return Err(PreferenceError::Invalid(
                "Invalid offset preset settings or version".into(),
            ));
        }
        Ok(())
    }
    pub(super) fn load(
        preferences: &Preferences,
        namespace: &str,
        name: &str,
    ) -> Result<Self, PreferenceError> {
        if namespace != "modifier-offset" {
            return Err(PreferenceError::Invalid(
                "Invalid offset preset namespace".into(),
            ));
        }
        let value: Self = preferences.load_preset(namespace, name)?;
        value.validate()?;
        Ok(value)
    }
    fn capture(editor: &ModifierEditor) -> Self {
        Self {
            version: 1,
            distance: editor.distance,
            count: editor.count,
            step: editor.step,
            side: editor.side,
            close_contour: editor.close_contour,
            cap: editor.cap,
            join: editor.join,
            keep_original: editor.keep_original,
        }
    }
    fn apply_to(&self, editor: &mut ModifierEditor) -> Result<(), PreferenceError> {
        self.validate()?;
        editor.distance = self.distance;
        editor.count = self.count;
        editor.step = self.step;
        editor.side = self.side;
        editor.close_contour = self.close_contour;
        editor.cap = self.cap;
        editor.join = self.join;
        editor.keep_original = self.keep_original;
        Ok(())
    }
}
pub(super) struct ModifierEditor {
    kind: ModifierKind,
    preset_state: super::preset_controls::PresetControlsState,
    ids: Vec<u64>,
    paths: Vec<BezPath>,
    offset_topology: OffsetTopology,
    difference_base_id: Option<u64>,
    revision: u64,
    generation: u64,
    session_id: u64,
    distance: f64,
    count: usize,
    step: f64,
    side: u8,
    close_contour: bool,
    cap: u8,
    radius: f64,
    corner_style: CornerStyle,
    pair: PairDraft,
    keep_original: bool,
    select_result: bool,
    join: u8,
    corner_candidates: Vec<CornerCandidate>,
    selected_corners: BTreeSet<CornerId>,
    corner_selection_initialized: bool,
    needs_update: bool,
    output_sources: Vec<usize>,
    pub(super) result: Option<GeometryProposal>,
    error: Option<ModifierFailure>,
}
impl ModifierEditor {
    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.needs_update = true;
        self.result = None;
        self.output_sources.clear();
        self.error = None;
    }

    fn set_difference_base(&mut self, id: u64) -> Result<bool, String> {
        if !matches!(
            self.kind,
            ModifierKind::Boolean(BooleanOperation::Difference)
        ) {
            return Err("Only Difference has a base object".into());
        }
        let index = self
            .ids
            .iter()
            .position(|candidate| *candidate == id)
            .ok_or("The selected Difference base is no longer available")?;
        if self.difference_base_id == Some(id) {
            return Ok(false);
        }
        self.ids.swap(0, index);
        self.paths.swap(0, index);
        self.difference_base_id = Some(id);
        Ok(true)
    }

    fn set_boolean_operation(&mut self, operation: BooleanOperation) -> Result<bool, String> {
        let ModifierKind::Boolean(current) = self.kind else {
            return Err("Only a Boolean modifier can change Boolean operation".into());
        };
        if current == operation {
            return Ok(false);
        }
        self.kind = ModifierKind::Boolean(operation);
        if operation == BooleanOperation::Difference {
            let base_id = self
                .difference_base_id
                .filter(|id| self.ids.contains(id))
                .or_else(|| self.ids.first().copied())
                .ok_or("The selected Difference base is no longer available")?;
            let index = self
                .ids
                .iter()
                .position(|id| *id == base_id)
                .ok_or("The selected Difference base is no longer available")?;
            self.ids.swap(0, index);
            self.paths.swap(0, index);
            self.difference_base_id = Some(base_id);
        }
        Ok(true)
    }
}
pub(super) struct ModifierJob {
    rx: mpsc::Receiver<ModifierJobOutput>,
    cancel: Arc<AtomicBool>,
    revision: u64,
    generation: u64,
    session_id: u64,
}
struct ModifierJobOutput {
    proposal: Result<GeometryProposal, ModifierFailure>,
    corner_state: Option<(Vec<CornerCandidate>, BTreeSet<CornerId>)>,
    output_sources: Vec<usize>,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct CornerMarker {
    pub id: CornerId,
    pub point: kurbo::Point,
    pub support: CornerSupport,
    pub selected: bool,
}
impl Drop for ModifierJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
pub(super) fn corner_error_key(error: &CornerError) -> &'static str {
    match error {
        CornerError::EmptySelection => "corners.error.empty",
        CornerError::Cancelled => "corners.error.cancelled",
        CornerError::InvalidRadius => "corners.error.radius",
        CornerError::InvalidTolerance => "corners.error.tolerance",
        CornerError::WorkLimit(_) | CornerError::TooManySelected => "corners.error.limit",
        CornerError::UnknownCorner(_) => "corners.error.stale",
        CornerError::UnsupportedCorner(..) | CornerError::InvalidPath { .. } => {
            "corners.error.unsupported"
        }
        CornerError::SourceTopology(_) => "corners.error.source_topology",
        CornerError::Topology(_) => "corners.error.topology",
        CornerError::NoTangentSolution(_) | CornerError::AmbiguousSolution(_) => {
            "corners.error.solution"
        }
        CornerError::InteractingFillets(..) => "corners.error.overlap",
    }
}
impl Studio {
    pub(super) fn corner_rounding_markers(&self) -> Vec<CornerMarker> {
        let Some(editor) = self
            .modifier
            .as_ref()
            .filter(|editor| matches!(editor.kind, ModifierKind::Corners))
        else {
            return Vec::new();
        };
        editor
            .corner_candidates
            .iter()
            .map(|candidate| CornerMarker {
                id: candidate.id,
                point: candidate.point,
                support: candidate.support,
                selected: editor.selected_corners.contains(&candidate.id),
            })
            .collect()
    }

    pub(super) fn toggle_corner_rounding_marker(&mut self, id: CornerId) -> bool {
        let supported = self.modifier.as_ref().is_some_and(|editor| {
            matches!(editor.kind, ModifierKind::Corners)
                && editor.revision == self.revision
                && editor.corner_candidates.iter().any(|candidate| {
                    candidate.id == id && candidate.support == CornerSupport::Supported
                })
        });
        if !supported {
            return false;
        }
        if let Some(job) = &self.modifier_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let editor = self.modifier.as_mut().unwrap();
        if !editor.selected_corners.remove(&id) {
            editor.selected_corners.insert(id);
        }
        editor.corner_selection_initialized = true;
        editor.changed();
        true
    }

    /// The Offset panel holds a preset list that takes Escape before the panel.
    pub(super) fn offset_editor_open(&self) -> bool {
        self.modifier
            .as_ref()
            .is_some_and(|editor| matches!(editor.kind, ModifierKind::Offset))
    }

    /// Open the preset list of the Offset panel, for the diagnostic bridge.
    pub(super) fn show_offset_first_side(&mut self) -> bool {
        let Some(editor) = self
            .modifier
            .as_mut()
            .filter(|editor| matches!(editor.kind, ModifierKind::Offset))
        else {
            return false;
        };
        // Wide enough to tell the two sides apart in a capture.
        editor.side = 0;
        editor.distance = 2.5;
        editor.generation = editor.generation.wrapping_add(1);
        editor.needs_update = true;
        true
    }

    pub(super) fn reveal_offset_presets(&mut self) -> bool {
        if !self.offset_editor_open() {
            return false;
        }
        if let Some(editor) = self.modifier.as_mut() {
            editor.preset_state.reveal();
        }
        true
    }

    pub(super) fn open_modifier(&mut self, kind: ModifierKind) {
        let ids = self.selected_ids();
        if kind.is_pair() && ids.len() != 2 {
            self.notice = self.notice_text("modifier.select_two");
            return;
        }
        if ids.is_empty() || matches!(kind, ModifierKind::Boolean(_)) && ids.len() < 2 {
            self.notice = super::preset_controls::tr(
                self.preferences.display.language,
                "modifier.select_artwork",
            );
            return;
        }
        let objects = self
            .doc
            .objects
            .iter()
            .filter(|o| ids.contains(&o.id))
            .collect::<Vec<_>>();
        if objects.len() != ids.len()
            || objects.iter().any(|o| {
                matches!(o.geometry, Geometry::Image { .. })
                    || crate::reference_points::reference_point(o).is_some()
            })
        {
            self.notice = super::preset_controls::tr(
                self.preferences.display.language,
                "modifier.select_vectors",
            );
            return;
        }
        if matches!(kind, ModifierKind::Boolean(_))
            && objects
                .iter()
                .any(|object| object.location != objects[0].location)
        {
            self.notice = self.notice_text("modifier.invalid_ownership");
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::Modifier);
        // Preserve selection order for subtraction; the first object is the subject.
        let paths = ids
            .iter()
            .map(|id| {
                self.doc
                    .objects
                    .iter()
                    .find(|o| o.id == *id)
                    .unwrap()
                    .path()
            })
            .collect::<Vec<_>>();
        let pair_paths = if kind.is_pair() {
            paths.clone()
        } else {
            Vec::new()
        };
        let offset_topology = if matches!(kind, ModifierKind::Offset) {
            OffsetTopology::detect(&paths)
        } else {
            OffsetTopology::default()
        };
        if let Some(job) = &self.modifier_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let session_id = self.new_editor_epoch();
        let difference_base_id =
            matches!(kind, ModifierKind::Boolean(BooleanOperation::Difference)).then(|| ids[0]);
        let defaults = crate::commands::modifier::OffsetSpec::default();
        let native_defaults = defaults.native_settings();
        self.modifier = Some(ModifierEditor {
            kind,
            preset_state: super::preset_controls::PresetControlsState::menu(),
            ids,
            paths,
            offset_topology,
            difference_base_id,
            revision: self.revision,
            generation: 0,
            session_id,
            distance: native_defaults.distance,
            count: native_defaults.count,
            step: native_defaults.step,
            side: native_defaults.side,
            close_contour: native_defaults.close,
            cap: native_defaults.cap,
            radius: 2.,
            corner_style: CornerStyle::Round,
            pair: PairDraft::for_paths(&pair_paths),
            keep_original: defaults.keep_original,
            select_result: defaults.select_result,
            join: match native_defaults.join {
                LineJoin::Round => 0,
                LineJoin::Bevel => 1,
                LineJoin::Miter => 2,
            },
            corner_candidates: Vec::new(),
            selected_corners: BTreeSet::new(),
            corner_selection_initialized: false,
            needs_update: true,
            output_sources: Vec::new(),
            result: None,
            error: None,
        });
    }
    /// Choose a corner style in the open panel, as its own control does.
    pub(super) fn reveal_corner_style(&mut self, style: &str) -> bool {
        let Ok(style) = serde_json::from_value::<CornerStyle>(style.into()) else {
            return false;
        };
        let Some(editor) = self.modifier.as_mut() else {
            return false;
        };
        editor.corner_style = style;
        editor.changed();
        true
    }
    pub(super) fn poll_modifier(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.modifier_job {
            let current = self.modifier.as_ref().is_some_and(|editor| {
                editor.revision == self.revision
                    && editor.revision == job.revision
                    && editor.generation == job.generation
                    && editor.session_id == job.session_id
            });
            if !current {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self
            .modifier
            .as_ref()
            .is_some_and(|e| e.revision != self.revision)
        {
            if let Some(job) = &self.modifier_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            self.modifier = None;
        }
        if let Some(job) = self.modifier_job.take() {
            match job.rx.try_recv() {
                Ok(output) => {
                    if let Some(editor) = &mut self.modifier {
                        if editor.revision == job.revision
                            && editor.generation == job.generation
                            && editor.session_id == job.session_id
                        {
                            if let Some((candidates, selected)) = output.corner_state {
                                editor.corner_candidates = candidates;
                                editor.selected_corners = selected;
                                editor.corner_selection_initialized = true;
                            }
                            match output.proposal {
                                Ok(p) => {
                                    editor.output_sources = output.output_sources;
                                    editor.result = Some(p);
                                    editor.error = None;
                                }
                                Err(error) => {
                                    editor.result = None;
                                    editor.error = Some(error);
                                }
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.modifier_job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(editor) = self.modifier.as_mut().filter(|editor| {
                        editor.revision == job.revision
                            && editor.generation == job.generation
                            && editor.session_id == job.session_id
                            && !job.cancel.load(Ordering::Relaxed)
                    }) {
                        editor.error = Some(ModifierFailure::Other(
                            "Geometry worker stopped unexpectedly".into(),
                        ));
                    }
                }
            }
        }
        if self.modifier_job.is_none() {
            if let Some(editor) = &mut self.modifier {
                if editor.needs_update {
                    editor.needs_update = false;
                    let paths = editor.paths.clone();
                    let kind = editor.kind;
                    let distance = editor.distance;
                    let radius = editor.radius;
                    let corner_style = editor.corner_style;
                    let pair = editor.pair;
                    let count = editor.count;
                    let step = editor.step;
                    let side = editor.side;
                    let close = editor.close_contour;
                    let cap = editor.cap;
                    let join = match editor.join {
                        1 => LineJoin::Bevel,
                        2 => LineJoin::Miter,
                        _ => LineJoin::Round,
                    };
                    let selected_corners = editor.selected_corners.clone();
                    let corner_selection_initialized = editor.corner_selection_initialized;
                    let (tx, rx) = mpsc::channel();
                    let cancel = Arc::new(AtomicBool::new(false));
                    let worker_cancel = Arc::clone(&cancel);
                    self.modifier_job = Some(ModifierJob {
                        rx,
                        cancel,
                        revision: editor.revision,
                        generation: editor.generation,
                        session_id: editor.session_id,
                    });
                    std::thread::spawn(move || {
                        let options = PlanarOptions::default();
                        let mut corner_state = None;
                        let mut output_sources = Vec::new();
                        let proposal = if worker_cancel.load(Ordering::Relaxed) {
                            Err("Modifier calculation cancelled".to_owned().into())
                        } else {
                            match kind {
                                ModifierKind::Boolean(operation) => {
                                    crate::commands::modifier::prepare_boolean(
                                        &paths,
                                        operation,
                                        &worker_cancel,
                                    )
                                    .map_err(ModifierFailure::Other)
                                }
                                ModifierKind::Offset => compute_offsets_cancellable_indexed(
                                    &paths,
                                    OffsetSettings {
                                        distance,
                                        count,
                                        step,
                                        side,
                                        close,
                                        cap,
                                        join,
                                        options,
                                    },
                                    &worker_cancel,
                                    |source_index, count| {
                                        output_sources
                                            .extend(std::iter::repeat_n(source_index, count))
                                    },
                                )
                                .map_err(ModifierFailure::Offset),
                                ModifierKind::Blend => {
                                    pair.blend(&paths, &mut output_sources, &worker_cancel)
                                }
                                ModifierKind::Pattern => {
                                    pair.pattern(&paths, &mut output_sources, &worker_cancel)
                                }
                                ModifierKind::Corners => {
                                    let candidates = corner_rounding::candidates(
                                        &paths,
                                        options.flatten_tolerance_mm,
                                        &worker_cancel,
                                    )
                                    .map_err(ModifierFailure::Corner);
                                    match candidates {
                                        Ok(candidates) => {
                                            let selected = if corner_selection_initialized {
                                                selected_corners
                                            } else {
                                                candidates
                                                    .iter()
                                                    .filter(|candidate| {
                                                        candidate.support
                                                            == CornerSupport::Supported
                                                    })
                                                    .map(|candidate| candidate.id)
                                                    .collect()
                                            };
                                            corner_state =
                                                Some((candidates.clone(), selected.clone()));
                                            corner_rounding::propose_styled(
                                                &paths,
                                                &selected,
                                                radius,
                                                corner_style,
                                                options.flatten_tolerance_mm,
                                                &worker_cancel,
                                            )
                                            .map(|proposal| {
                                                output_sources =
                                                    (0..proposal.paths.len()).collect();
                                                corner_proposal_to_geometry(proposal)
                                            })
                                            .map_err(ModifierFailure::Corner)
                                        }
                                        Err(error) => Err(error),
                                    }
                                }
                            }
                            .and_then(|proposal| {
                                if worker_cancel.load(Ordering::Relaxed) {
                                    Err("Modifier calculation cancelled".to_owned().into())
                                } else {
                                    Ok(proposal)
                                }
                            })
                        };
                        let _ = tx.send(ModifierJobOutput {
                            proposal,
                            corner_state,
                            output_sources,
                        });
                    });
                }
            }
        }
        if self.modifier_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }
    pub(super) fn modifier_sidebar(&mut self, ctx: &egui::Context) {
        let Some(editor) = &mut self.modifier else {
            return;
        };
        let mut apply = false;
        let mut cancel = false;
        let tr = |key| super::localization::text(ctx, key);
        let decimals = super::ui::decimal_places(ctx);
        let preferences_before = self.preferences.clone();
        let language = self.preferences.display.language;
        let panels = self.preferences.panels.clone();
        let mut preset_event = super::preset_controls::PresetEvent::None;
        super::ui::side_panel(ctx, &panels, "preparation").show(ctx, |ui| {
            super::ui::header(
                ui,
                &tr(match editor.kind {
                    ModifierKind::Offset => "modifier.offset",
                    ModifierKind::Corners => "modifier.corners",
                    ModifierKind::Blend => "modifier.blend",
                    ModifierKind::Pattern => "modifier.pattern",
                    ModifierKind::Boolean(_) => "modifier.boolean",
                }),
            );
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .show(ui, |ui| {
                    ui.add_space(6.);
                    let mut changed = false;
                    if matches!(editor.kind, ModifierKind::Offset) {
                        // The single preset control leads the panel, as in the other editors.
                        let mut preset = OffsetPreset::capture(editor);
                        editor
                            .preset_state
                            .set_selector_width(Some(ui.available_width()));
                        preset_event = super::preset_controls::show_preset_controls_with_loader(
                            ui,
                            language,
                            &mut self.preferences,
                            "modifier-offset",
                            &mut preset,
                            &mut editor.preset_state,
                            OffsetPreset::load,
                        );
                        if preset_event == super::preset_controls::PresetEvent::Loaded {
                            let differs = preset != OffsetPreset::capture(editor);
                            match preset.apply_to(editor) {
                                Ok(()) => changed |= differs,
                                Err(error) => editor.error = Some(error.to_string().into()),
                            }
                        }
                        ui.add_space(8.);
                    }
                    if let ModifierKind::Boolean(current) = editor.kind {
                        let mut selected = current;
                        super::choice_tiles::show(
                            ui,
                            &mut selected,
                            &[
                                (
                                    BooleanOperation::Union,
                                    tr("modifier.union"),
                                    ChoiceDrawing::Union,
                                ),
                                (
                                    BooleanOperation::Difference,
                                    tr("modifier.difference"),
                                    ChoiceDrawing::Difference,
                                ),
                                (
                                    BooleanOperation::Intersection,
                                    tr("modifier.intersection"),
                                    ChoiceDrawing::Intersection,
                                ),
                                (
                                    BooleanOperation::Xor,
                                    tr("modifier.xor"),
                                    ChoiceDrawing::Exclusion,
                                ),
                            ],
                        );
                        if selected != current {
                            if let Some(job) = &self.modifier_job {
                                job.cancel.store(true, Ordering::Relaxed);
                            }
                            match editor.set_boolean_operation(selected) {
                                Ok(was_changed) => changed |= was_changed,
                                Err(error) => editor.error = Some(error.into()),
                            }
                        }
                        ui.separator();
                    }
                    match editor.kind {
                        ModifierKind::Offset => {
                            changed |= super::form_controls::numeric_row(
                                ui,
                                tr("modifier.distance"),
                                crate::app::numeric_stepper::DragValue::new(&mut editor.distance)
                                    .speed(0.1)
                                    .fixed_decimals(decimals)
                                    .suffix(" mm"),
                            )
                            .changed();
                            ui.horizontal_top(|ui| {
                                let gap = ui.spacing().item_spacing.x;
                                let width = ((ui.available_width() - gap) * 0.5).max(1.);
                                ui.allocate_ui(egui::vec2(width, 24.), |ui| {
                                    changed |= super::form_controls::numeric_row(
                                        ui,
                                        tr("modifier.number"),
                                        crate::app::numeric_stepper::DragValue::new(
                                            &mut editor.count,
                                        )
                                        .range(1..=1000)
                                        .clamp_existing_to_range(false),
                                    )
                                    .changed();
                                });
                                ui.allocate_ui(egui::vec2(width, 24.), |ui| {
                                    ui.add_enabled_ui(editor.count > 1, |ui| {
                                        changed |= super::form_controls::numeric_row(
                                            ui,
                                            tr("modifier.step"),
                                            crate::app::numeric_stepper::DragValue::new(
                                                &mut editor.step,
                                            )
                                            .speed(0.1)
                                            .range(0.001..=1000.)
                                            .clamp_existing_to_range(false)
                                            .fixed_decimals(decimals)
                                            .suffix(" mm"),
                                        )
                                        .changed();
                                    });
                                });
                            });
                            let (positive, negative) = match (
                                editor.offset_topology.has_open,
                                editor.offset_topology.has_closed,
                            ) {
                                // Document Y grows downwards on screen: the first side
                                // of an open path is on the right of its drawing
                                // direction as the operator sees it.
                                (true, true) => {
                                    ("modifier.outward_or_right", "modifier.inward_or_left")
                                }
                                (true, false) => ("modifier.right", "modifier.left"),
                                _ => ("modifier.outward", "modifier.inward"),
                            };
                            super::form_controls::section(ui, "modifier.direction");
                            ui.add_enabled_ui(
                                editor.offset_topology.has_closed || !editor.close_contour,
                                |ui| {
                                    let drawings = if editor.offset_topology.has_closed {
                                        [
                                            ChoiceDrawing::Outward,
                                            ChoiceDrawing::Inward,
                                            ChoiceDrawing::BothSides,
                                        ]
                                    } else {
                                        [
                                            ChoiceDrawing::RightOfPath,
                                            ChoiceDrawing::LeftOfPath,
                                            ChoiceDrawing::BothOfPath,
                                        ]
                                    };
                                    changed |= super::choice_tiles::show(
                                        ui,
                                        &mut editor.side,
                                        &[
                                            (0, tr(positive), drawings[0]),
                                            (1, tr(negative), drawings[1]),
                                            (2, tr("modifier.both"), drawings[2]),
                                        ],
                                    );
                                },
                            );
                            super::form_controls::section(ui, "modifier.corner_style");
                            changed |= super::choice_tiles::show(
                                ui,
                                &mut editor.join,
                                &[
                                    (0, tr("modifier.round"), ChoiceDrawing::JoinRound),
                                    (1, tr("modifier.bevel"), ChoiceDrawing::JoinBevel),
                                    (2, tr("modifier.miter"), ChoiceDrawing::JoinMiter),
                                ],
                            );
                        }
                        ModifierKind::Blend => {
                            changed |= editor.pair.blend_controls(ui);
                        }
                        ModifierKind::Pattern => {
                            let names = editor.ids.iter().map(|id| {
                                self.doc
                                    .objects
                                    .iter()
                                    .find(|o| o.id == *id)
                                    .map_or_else(|| "?".to_owned(), |o| o.name.clone())
                            });
                            let names = names.collect::<Vec<_>>();
                            changed |= editor.pair.pattern_controls(ui, &names, decimals);
                        }
                        ModifierKind::Corners => {
                            super::form_controls::section(ui, "corners.style");
                            changed |= super::choice_tiles::show(
                                ui,
                                &mut editor.corner_style,
                                &[
                                    (
                                        CornerStyle::Round,
                                        tr("corners.style.round"),
                                        ChoiceDrawing::CornerRound,
                                    ),
                                    (
                                        CornerStyle::Chamfer,
                                        tr("corners.style.chamfer"),
                                        ChoiceDrawing::CornerChamfer,
                                    ),
                                    (
                                        CornerStyle::InverseRound,
                                        tr("corners.style.inverse"),
                                        ChoiceDrawing::CornerInverse,
                                    ),
                                    (
                                        CornerStyle::Dogbone,
                                        tr("corners.style.dogbone"),
                                        ChoiceDrawing::CornerDogbone,
                                    ),
                                ],
                            );
                            let help = match editor.corner_style {
                                CornerStyle::Round => None,
                                CornerStyle::Chamfer | CornerStyle::InverseRound => {
                                    Some("corners.style.setback_help")
                                }
                                CornerStyle::Dogbone => Some("corners.style.dogbone_help"),
                            };
                            if let Some(key) = help {
                                super::form_controls::note(ui, tr(key));
                            }
                            changed |= super::form_controls::numeric_row(
                                ui,
                                tr("modifier.radius"),
                                crate::app::numeric_stepper::DragValue::new(&mut editor.radius)
                                    .speed(0.1)
                                    .range(0.001..=1000.)
                                    .clamp_existing_to_range(false)
                                    .suffix(" mm")
                                    .fixed_decimals(decimals),
                            )
                            .changed();
                            ui.horizontal_wrapped(|ui| {
                                let supported = editor
                                    .corner_candidates
                                    .iter()
                                    .filter(|candidate| {
                                        candidate.support == CornerSupport::Supported
                                    })
                                    .map(|candidate| candidate.id)
                                    .collect::<BTreeSet<_>>();
                                if ui.button(tr("corners.all")).clicked()
                                    && editor.selected_corners != supported
                                {
                                    editor.selected_corners = supported;
                                    editor.corner_selection_initialized = true;
                                    changed = true;
                                }
                                if ui.button(tr("corners.clear")).clicked()
                                    && !editor.selected_corners.is_empty()
                                {
                                    editor.selected_corners.clear();
                                    editor.corner_selection_initialized = true;
                                    changed = true;
                                }
                                ui.label(
                                    tr("corners.selected")
                                        .replace(
                                            "{selected}",
                                            &editor.selected_corners.len().to_string(),
                                        )
                                        .replace(
                                            "{total}",
                                            &editor.corner_candidates.len().to_string(),
                                        ),
                                );
                            });
                            egui::ScrollArea::vertical()
                                .id_salt("corner-candidates")
                                .max_height(210.)
                                .show_rows(ui, 26., editor.corner_candidates.len(), |ui, rows| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                    for index in rows {
                                        let candidate = &editor.corner_candidates[index];
                                        let supported =
                                            candidate.support == CornerSupport::Supported;
                                        let source = editor
                                            .ids
                                            .get(candidate.id.source_index)
                                            .and_then(|id| {
                                                self.doc.objects.iter().find(|o| o.id == *id)
                                            })
                                            .map(|object| object.name.as_str())
                                            .unwrap_or("?");
                                        let label =
                                            corner_candidate_label(ctx, source, index, candidate);
                                        let mut selected =
                                            editor.selected_corners.contains(&candidate.id);
                                        let response = ui
                                            .add_enabled(
                                                supported,
                                                egui::Checkbox::new(
                                                    &mut selected,
                                                    egui::RichText::new(&label),
                                                ),
                                            )
                                            .on_hover_text(&label)
                                            .on_disabled_hover_text(tr(corner_support_label(
                                                candidate.support,
                                            )));
                                        if response.changed() {
                                            if selected {
                                                editor.selected_corners.insert(candidate.id);
                                            } else {
                                                editor.selected_corners.remove(&candidate.id);
                                            }
                                            editor.corner_selection_initialized = true;
                                            changed = true;
                                        }
                                    }
                                });
                        }
                        ModifierKind::Boolean(BooleanOperation::Difference) => {
                            let choices = editor
                                .ids
                                .iter()
                                .filter_map(|id| {
                                    self.doc
                                        .objects
                                        .iter()
                                        .find(|object| object.id == *id)
                                        .map(|object| (*id, object.name.clone()))
                                })
                                .collect::<Vec<_>>();
                            let mut selected = editor.difference_base_id;
                            ui.label(tr("modifier.base"));
                            egui::ComboBox::from_id_salt("difference-base")
                                .width(ui.available_width())
                                .truncate()
                                .selected_text(
                                    choices
                                        .iter()
                                        .find(|(id, _)| Some(*id) == selected)
                                        .map_or_else(
                                            || tr("modifier.base_missing"),
                                            |(_, name)| name.clone(),
                                        ),
                                )
                                .show_ui(ui, |ui| {
                                    for (id, name) in &choices {
                                        ui.selectable_value(&mut selected, Some(*id), name)
                                            .on_hover_text(name);
                                    }
                                });
                            if selected != editor.difference_base_id {
                                if let Some(job) = &self.modifier_job {
                                    job.cancel.store(true, Ordering::Relaxed);
                                }
                                match selected {
                                    Some(id) => match editor.set_difference_base(id) {
                                        Ok(was_changed) => changed |= was_changed,
                                        Err(error) => editor.error = Some(error.into()),
                                    },
                                    None => editor.error = Some(tr("modifier.base_missing").into()),
                                }
                            }
                        }
                        ModifierKind::Boolean(_) => {}
                    }
                    super::form_controls::section(ui, "modifier.options");
                    if editor.offset_topology.has_open {
                        changed |= ui
                            .checkbox(&mut editor.close_contour, tr("modifier.close"))
                            .changed();
                        ui.add_enabled_ui(editor.close_contour, |ui| {
                            changed |= super::choice_tiles::show_explained(
                                ui,
                                &mut editor.cap,
                                &[
                                    (0, tr("modifier.straight_ends"), ChoiceDrawing::CapStraight),
                                    (1, tr("modifier.round_ends"), ChoiceDrawing::CapRound),
                                ],
                                &tr("modifier.ends_need_close"),
                            );
                        });
                    }
                    ui.checkbox(&mut editor.select_result, tr("modifier.select_result"));
                    ui.checkbox(&mut editor.keep_original, tr("modifier.keep"));
                    if changed {
                        if let Some(job) = &self.modifier_job {
                            job.cancel.store(true, Ordering::Relaxed);
                        }
                        editor.changed();
                    }
                    if self.modifier_job.is_some() {
                        ui.spinner();
                        ui.label(tr("modifier.calculating"));
                    }
                    if let Some(error) = &editor.error {
                        let summary = tr(error.summary_key(editor.kind));
                        ui.colored_label(ui.visuals().error_fg_color, summary);
                        egui::CollapsingHeader::new(tr("modifier.details"))
                            .id_salt("modifier_failure_details")
                            .show(ui, |ui| {
                                super::form_controls::exact_detail_body(
                                    ui,
                                    "modifier-failure-body",
                                    &error.to_string(),
                                );
                            });
                    } else if editor.result.is_none()
                        && self.modifier_job.is_none()
                        && !editor.needs_update
                    {
                        ui.weak(tr("modifier.apply_unavailable"));
                    }
                    if let Some(result) = &editor.result {
                        egui::CollapsingHeader::new(tr("modifier.details")).show(ui, |ui| {
                            ui.label(super::localization::text_with(
                                ctx,
                                "modifier.error_bound",
                                &[(
                                    "value",
                                    super::ui::format_measurement(ctx, result.max_error_mm),
                                )],
                            ))
                            .on_hover_text(format!("{:.17} mm", result.max_error_mm));
                            let diagnostics = result
                                .diagnostics
                                .iter()
                                .map(|diagnostic| diagnostic.message.as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                            if !diagnostics.is_empty() {
                                super::form_controls::exact_detail_body(
                                    ui,
                                    "modifier-result-body",
                                    &diagnostics,
                                );
                            }
                        });
                    }
                });
            let buttons = footer.actions(
                ui,
                editor.result.is_some() && self.modifier_job.is_none() && !editor.needs_update,
            );
            cancel |= buttons.cancel;
            apply = buttons.apply;
        });
        super::preset_controls::persist_preset_controls(
            &self.preferences_path,
            preferences_before,
            &mut self.preferences,
            preset_event,
            &mut editor.preset_state,
        );
        if cancel {
            if let Some(job) = &self.modifier_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            self.modifier = None;
            self.notice = self.notice_text("modifier.cancelled");
        }
        if apply {
            self.apply_modifier();
        }
    }
    fn apply_modifier(&mut self) {
        // A disabled/pending calculation is not a request to discard the draft.
        // Keep its parameters and local error available for correction. A stale
        // source still follows the existing invalidation path below.
        if self
            .modifier
            .as_ref()
            .is_some_and(|editor| editor.revision == self.revision && editor.result.is_none())
        {
            return;
        }
        let Some(editor) = self.modifier.take() else {
            return;
        };
        if editor.revision != self.revision {
            self.notice = self.notice_text("modifier.source_changed");
            return;
        }
        if !self.publish_modifier(&editor) {
            let mut editor = editor;
            editor.error = Some(self.notice.clone().into());
            self.modifier = Some(editor);
        }
    }

    // Borrow the draft until publication succeeds. Failures keep both parameters
    // and the complete proposal available; document rollback remains atomic.
    fn publish_modifier(&mut self, editor: &ModifierEditor) -> bool {
        let Some(result) = editor.result.as_ref() else {
            return false;
        };
        if self
            .doc
            .objects
            .len()
            .checked_add(result.paths.len())
            .is_none_or(|count| count > crate::document::MAX_DOCUMENT_OBJECTS)
            || u64::try_from(result.paths.len())
                .ok()
                .and_then(|count| self.doc.next_id.checked_add(count))
                .is_none()
        {
            self.notice = self.notice_text("modifier.capacity");
            return false;
        }
        let difference_base = if matches!(
            editor.kind,
            ModifierKind::Boolean(BooleanOperation::Difference)
        ) {
            let Some(id) = editor.difference_base_id else {
                self.notice = self.notice_text("modifier.difference_base_missing");
                return false;
            };
            if !editor.ids.contains(&id) || !self.doc.objects.iter().any(|o| o.id == id) {
                self.notice = self.notice_text("modifier.difference_base_missing");
                return false;
            }
            Some(id)
        } else {
            None
        };
        let output_sources = (!matches!(editor.kind, ModifierKind::Boolean(_)))
            .then_some(editor.output_sources.as_slice());
        if editor
            .ids
            .iter()
            .any(|id| !self.doc.objects.iter().any(|o| o.id == *id))
            || output_sources.is_some_and(|mapping| {
                mapping.len() != result.paths.len()
                    || mapping.iter().any(|index| *index >= editor.ids.len())
            })
        {
            self.notice = self.notice_text("modifier.invalid_ownership");
            return false;
        }
        let proposal = match crate::commands::modifier::adopt(
            self.doc.clone(),
            &editor.ids,
            result,
            crate::commands::modifier::Publication {
                name: editor.kind.title(),
                keep_original: editor.keep_original,
                select_result: editor.select_result,
                output_sources,
                base_id: difference_base,
            },
            &AtomicBool::new(false),
        ) {
            Ok(proposal) => proposal,
            Err(error) => {
                self.fail_notice("modifier.not_applied", error);
                return false;
            }
        };
        let selected_ids = proposal.selection;
        let before = std::mem::replace(&mut self.doc, proposal.document);
        if self.commit_change(before) {
            self.selection = selected_ids.iter().copied().collect();
            self.selected = selected_ids.first().copied();
            self.notice = self.notice_text("modifier.applied");
            return true;
        }
        false
    }
}

fn corner_candidate_label(
    ctx: &egui::Context,
    source: &str,
    index: usize,
    candidate: &CornerCandidate,
) -> String {
    super::localization::text_with(
        ctx,
        "corners.source_item",
        &[
            ("source", source.to_owned()),
            ("index", (index + 1).to_string()),
            ("x", super::ui::format_measurement(ctx, candidate.point.x)),
            ("y", super::ui::format_measurement(ctx, candidate.point.y)),
        ],
    )
}

fn corner_proposal_to_geometry(proposal: corner_rounding::CornerProposal) -> GeometryProposal {
    let mut bounds = proposal.paths[0].bounding_box();
    for path in &proposal.paths[1..] {
        bounds = bounds.union(path.bounding_box());
    }
    GeometryProposal {
        paths: proposal.paths,
        bounds,
        max_error_mm: proposal.max_residual_mm,
        diagnostics: proposal
            .diagnostics
            .into_iter()
            .map(|diagnostic| GeometryDiagnostic {
                code: "corner_tangent",
                message: format!(
                    "Corner {:?}: tangent residual {:.6} mm",
                    diagnostic.id, diagnostic.residual_mm
                ),
            })
            .collect(),
    }
}

fn corner_support_label(support: CornerSupport) -> &'static str {
    match support {
        CornerSupport::Supported => "corners.supported",
        CornerSupport::OpenEndpoint => "corners.open_endpoint",
        CornerSupport::SmoothJoin => "corners.smooth",
        CornerSupport::DegenerateTangent => "corners.degenerate",
        CornerSupport::UnsupportedTopology => "corners.topology",
        CornerSupport::WorkLimit => "corners.limit",
    }
}

#[cfg(test)]
fn compute_offsets_cancellable(
    paths: &[BezPath],
    s: OffsetSettings,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, ModifierComputeError> {
    compute_offsets_cancellable_with_hook(paths, s, cancel, || {})
}

#[cfg(test)]
fn compute_offsets_cancellable_with_hook(
    paths: &[BezPath],
    s: OffsetSettings,
    cancel: &AtomicBool,
    mut completed_piece: impl FnMut(),
) -> Result<GeometryProposal, ModifierComputeError> {
    compute_offsets_cancellable_indexed(paths, s, cancel, |_, _| completed_piece())
}

#[cfg(test)]
mod pool_tests {
    use super::*;
    use crate::document::ArtworkLocation;
    use std::time::{Duration, Instant};

    #[test]
    fn unresolved_parallel_guidance_is_localized_without_losing_details() {
        let cause = geometry::GeometryError::UnsafeParallel {
            reason: "crossing at interior parameters".into(),
        };
        let error = ModifierFailure::Offset(cause.into());
        let key = error.summary_key(ModifierKind::Offset);
        assert_eq!(key, "modifier.error_parallel_contacts");
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            let text = super::super::localization::text_for(locale, key);
            assert_ne!(text, key);
        }
        assert!(error.to_string().contains("interior parameters"));
        assert_eq!(
            ModifierFailure::Other(error.to_string()).summary_key(ModifierKind::Offset),
            "modifier.error_offset"
        );
    }

    #[test]
    fn parallel_cusp_guidance_stays_typed_until_the_side_is_corrected() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("S curve", Geometry::Rectangle, [32., 35.], [10., 7.]);
        let mut curve = BezPath::new();
        curve.move_to((32., 35.));
        curve.curve_to((29., 35.), (24., 42.), (22., 42.));
        crate::commands::replace_local_path(&mut app.doc.objects[0], curve).unwrap();
        app.select_single(Some(id));
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Offset);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.modifier.as_ref().unwrap().error.is_none() {
            assert!(
                Instant::now() < deadline,
                "offset did not diagnose the cusp"
            );
            app.poll_modifier(&ctx);
            std::thread::yield_now();
        }
        let editor = app.modifier.as_ref().unwrap();
        let error = editor.error.as_ref().unwrap();
        assert!(matches!(
            error,
            ModifierFailure::Offset(ModifierComputeError::Geometry(
                GeometryError::ParallelCusp { source_segment: 0 }
            ))
        ));
        let key = error.summary_key(ModifierKind::Offset);
        assert_eq!(key, "modifier.error_parallel_cusp");
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            assert_ne!(super::super::localization::text_for(locale, key), key);
        }
        assert!(editor.result.is_none());
        app.apply_modifier();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        let editor = app.modifier.as_mut().unwrap();
        editor.side = 1;
        editor.changed();
        wait(&mut app, &ctx);
        app.apply_modifier();
        assert_eq!(app.doc.objects.len(), 2);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn boolean_collinear_input_refuses_apply_without_partial_publication() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let valid = app
            .doc
            .add("Valid", Geometry::Rectangle, [10., 20.], [14., 12.]);
        let invalid = app.doc.add(
            "Collinear closed input",
            Geometry::Path {
                ops: vec![
                    crate::geometry::Op::M([0., 0.5]),
                    crate::geometry::Op::L([0.5, 0.5]),
                    crate::geometry::Op::L([1., 0.5]),
                    crate::geometry::Op::Z,
                ],
            },
            [60., 62.],
            [24., 16.],
        );
        app.selected = Some(valid);
        app.selection.extend([valid, invalid]);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.modifier.as_ref().unwrap().error.is_none() {
            assert!(
                Instant::now() < deadline,
                "degenerate input was not refused"
            );
            app.poll_modifier(&ctx);
            std::thread::yield_now();
        }
        let editor = app.modifier.as_ref().unwrap();
        assert!(editor.result.is_none());
        assert!(editor
            .error
            .as_ref()
            .unwrap()
            .to_string()
            .contains("closed region"));
        app.apply_modifier();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.modifier.is_some());
    }

    #[test]
    fn publication_refusal_keeps_draft_and_can_recover_without_partial_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app.doc.add("A", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let second = app.doc.add("B", Geometry::Rectangle, [10., 0.], [20., 20.]);
        app.selected = Some(first);
        app.selection.extend([first, second]);
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Difference));
        wait(&mut app, &ctx);
        let before = app.doc.clone();
        let proposal = app.modifier.as_ref().unwrap().result.clone().unwrap();
        for fault in 0..4 {
            let editor = app.modifier.as_mut().unwrap();
            editor.difference_base_id = Some(first);
            editor.result = Some(proposal.clone());
            match fault {
                0 => editor.difference_base_id = None,
                1 => editor.result.as_mut().unwrap().paths.push(BezPath::new()),
                2 => editor.result.as_mut().unwrap().max_error_mm = f64::NAN,
                _ => editor.result.as_mut().unwrap().paths[0].line_to((f64::INFINITY, 1.)),
            }
            app.apply_modifier();
            assert_eq!(app.doc, before, "fault {fault}");
            assert!(app.history.undo.is_empty());
            let editor = app.modifier.as_ref().expect("refusal must retain editor");
            assert!(editor.error.is_some());
            assert!(editor.result.is_some());
        }
        let editor = app.modifier.as_mut().unwrap();
        editor.difference_base_id = Some(first);
        editor.result = Some(proposal);
        app.apply_modifier();
        assert!(app.modifier.is_none());
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    fn wait(app: &mut Studio, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app
            .modifier
            .as_ref()
            .is_some_and(|e| e.result.is_none() && e.error.is_none())
        {
            assert!(Instant::now() < deadline, "modifier worker timed out");
            app.poll_modifier(ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            app.modifier.as_ref().unwrap().error.is_none(),
            "{:?}",
            app.modifier.as_ref().unwrap().error
        );
    }

    #[test]
    fn batch117_invalid_modifier_entry_preserves_existing_offset() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 10.], [20., 15.]);
        app.selection.insert(id);
        app.selected = Some(id);
        app.open_modifier(ModifierKind::Offset);
        app.modifier.as_mut().unwrap().distance = 3.123456789;
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        assert!(matches!(
            app.modifier.as_ref().unwrap().kind,
            ModifierKind::Offset
        ));
        assert_eq!(app.modifier.as_ref().unwrap().distance, 3.123456789);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn batch117_result_selection_option_preserves_only_visible_sources() {
        for keep in [true, false] {
            for select in [true, false] {
                let ctx = egui::Context::default();
                let mut app = Studio::initialize(&ctx, false, None);
                let id = app
                    .doc
                    .add("Source", Geometry::Rectangle, [10., 10.], [20., 15.]);
                app.selection.insert(id);
                app.selected = Some(id);
                app.open_modifier(ModifierKind::Offset);
                let editor = app.modifier.as_mut().unwrap();
                editor.keep_original = keep;
                editor.select_result = select;
                wait(&mut app, &ctx);
                app.apply_modifier();
                assert_eq!(app.history.undo.len(), 1);
                if select {
                    assert!(!app.selection.contains(&id));
                    assert!(!app.selection.is_empty());
                } else if keep {
                    assert_eq!(app.selected, Some(id));
                    assert_eq!(app.selection.len(), 1);
                } else {
                    assert!(app.selection.is_empty());
                    assert!(app.selected.is_none());
                }
                app.undo_action();
                assert_eq!(app.doc.objects.len(), 1);
                assert!(app.doc.objects[0].visible);
            }
        }
    }
    #[test]
    fn batch117_corner_identity_disambiguates_coincident_sources() {
        let ctx = egui::Context::default();
        let candidate = CornerCandidate {
            id: CornerId {
                source_index: 0,
                subpath_index: 0,
                incoming_element: 1,
                outgoing_element: 2,
            },
            point: kurbo::Point::new(12.25, 18.5),
            support: CornerSupport::Supported,
        };
        let a = corner_candidate_label(&ctx, "Front", 0, &candidate);
        let b = corner_candidate_label(&ctx, "Back", 0, &candidate);
        assert_ne!(a, b);
        assert!(a.contains("Front"));
        assert!(a.contains("12.25"));
    }
    #[test]
    fn batch117_passive_offset_controls_preserve_disabled_step() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 10.], [20., 15.]);
        app.selection.insert(id);
        app.selected = Some(id);
        app.open_modifier(ModifierKind::Offset);
        app.modifier.as_mut().unwrap().step = 0.000123456789;
        let before = app.doc.clone();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1500., 900.),
                )),
                ..Default::default()
            },
            |ctx| app.modifier_sidebar(ctx),
        );
        assert_eq!(app.modifier.as_ref().unwrap().step, 0.000123456789);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    fn open_line() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((20.0, 0.0));
        path
    }

    fn offset_settings(count: usize) -> OffsetSettings {
        OffsetSettings {
            distance: 1.0,
            count,
            step: 1.0,
            side: 0,
            close: false,
            cap: 0,
            join: LineJoin::Round,
            options: PlanarOptions::default(),
        }
    }

    #[test]
    fn empty_corner_selection_retains_typed_error_for_localized_recovery_without_mutation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [40., 25.]);
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Corners);
        wait(&mut app, &ctx);
        let before = app.doc.clone();
        let editor = app.modifier.as_mut().unwrap();
        editor.selected_corners.clear();
        editor.changed();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.modifier.as_ref().unwrap().error.is_none() {
            assert!(std::time::Instant::now() < deadline);
            app.poll_modifier(&ctx);
            std::thread::yield_now();
        }
        let editor = app.modifier.as_ref().unwrap();
        let error = editor.error.as_ref().unwrap();
        assert!(matches!(
            error,
            ModifierFailure::Corner(CornerError::EmptySelection)
        ));
        assert!(editor.result.is_none());
        assert_eq!(
            error.summary_key(ModifierKind::Corners),
            "corners.error.empty"
        );
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            super::super::localization::set_locale(&ctx, locale);
            assert_ne!(
                super::super::localization::text(&ctx, "corners.error.empty"),
                "corners.error.empty"
            );
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn boolean_rejects_incompatible_line_and_fill_policies_before_mutation() {
        use crate::document::ArtworkProcessingPolicy as Policy;
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("Line source", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let second = app
            .doc
            .add("Fill source", Geometry::Rectangle, [20., 10.], [20., 20.]);
        for object in &mut app.doc.objects {
            object.processing_assigned = false;
        }
        app.doc
            .set_processing_policy(&[first], Policy::LineOnly)
            .unwrap();
        app.doc
            .set_processing_policy(&[second], Policy::FillOnly)
            .unwrap();
        app.selection = [first, second].into_iter().collect();
        app.selected = Some(first);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        wait(&mut app, &ctx);
        app.apply_modifier();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.notice, app.notice_text("modifier.not_applied"));
    }

    fn proposal_area(editor: &ModifierEditor) -> f64 {
        editor
            .result
            .as_ref()
            .unwrap()
            .paths
            .iter()
            .map(Shape::area)
            .sum::<f64>()
            .abs()
    }

    fn assert_paths_near(actual: &[BezPath], expected: &[BezPath]) {
        assert_eq!(actual.len(), expected.len());
        let points = |element: &kurbo::PathEl| match element {
            kurbo::PathEl::MoveTo(point) | kurbo::PathEl::LineTo(point) => vec![*point],
            kurbo::PathEl::QuadTo(control, point) => vec![*control, *point],
            kurbo::PathEl::CurveTo(first, second, point) => vec![*first, *second, *point],
            kurbo::PathEl::ClosePath => Vec::new(),
        };
        for (actual, expected) in actual.iter().zip(expected) {
            assert_eq!(actual.elements().len(), expected.elements().len());
            for (actual, expected) in actual.elements().iter().zip(expected.elements()) {
                assert_eq!(
                    std::mem::discriminant(actual),
                    std::mem::discriminant(expected)
                );
                let actual_points = points(actual);
                let expected_points = points(expected);
                for (actual, expected) in actual_points.iter().zip(expected_points) {
                    let scale = 1. + expected.x.abs().max(expected.y.abs());
                    assert!(
                        actual.distance(expected) <= 128. * f64::EPSILON * scale,
                        "{actual:?} differs from {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn open_lqc_offset_apply_matches_preview_and_one_undo_restores_source() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let source = app
            .doc
            .add("Open LQC", Geometry::Rectangle, [0., 0.], [1., 1.]);
        let mut path = BezPath::new();
        path.move_to((15., 70.));
        path.line_to((25., 70.));
        path.quad_to((35., 62.), (45., 72.));
        path.curve_to((52., 78.), (58., 76.), (65., 82.));
        crate::commands::replace_path(&mut app.doc.objects[0], path).unwrap();
        app.select_single(Some(source));
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Offset);
        wait(&mut app, &ctx);
        let preview = app
            .modifier
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .paths
            .clone();
        assert_eq!(
            preview.len(),
            2,
            "default Both must publish both open parallels"
        );

        app.apply_modifier();
        let applied = app.doc.objects[1..]
            .iter()
            .map(crate::document::Object::path)
            .collect::<Vec<_>>();
        assert_paths_near(&applied, &preview);
        assert_eq!(app.doc.objects[0], before.objects[0]);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn boolean_preview_apply_matches_analytic_union_and_intersection() {
        for (operation, expected_area) in [
            (BooleanOperation::Union, 600.),
            (BooleanOperation::Intersection, 200.),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let first = app
                .doc
                .add("Overlap A", Geometry::Rectangle, [10., 110.], [20., 20.]);
            let second = app
                .doc
                .add("Overlap B", Geometry::Rectangle, [20., 110.], [20., 20.]);
            app.selected = Some(first);
            app.selection.extend([first, second]);
            let before = app.doc.clone();
            app.open_modifier(ModifierKind::Boolean(operation));
            wait(&mut app, &ctx);
            let preview = app
                .modifier
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap()
                .paths
                .clone();
            let area = preview.iter().map(Shape::area).sum::<f64>().abs();
            assert!((area - expected_area).abs() <= 0.02);

            app.apply_modifier();
            let applied = app.doc.objects[2..]
                .iter()
                .map(crate::document::Object::path)
                .collect::<Vec<_>>();
            assert_paths_near(&applied, &preview);
            assert_eq!(&app.doc.objects[..2], &before.objects);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    fn compound_hole_and_island_intersection_retains_three_level_topology() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let subject = app
            .doc
            .add("Outer hole island", Geometry::Rectangle, [0., 0.], [1., 1.]);
        let mut compound = BezPath::new();
        for rect in [
            kurbo::Rect::new(0., 0., 40., 40.),
            kurbo::Rect::new(8., 8., 32., 32.),
            kurbo::Rect::new(17., 17., 23., 23.),
        ] {
            compound.extend(rect.to_path(0.001));
        }
        crate::commands::replace_path(&mut app.doc.objects[0], compound).unwrap();
        let clip = app.doc.add(
            "Crossing strip",
            Geometry::Rectangle,
            [10., -5.],
            [20., 50.],
        );
        app.selected = Some(subject);
        app.selection.extend([subject, clip]);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Intersection));
        wait(&mut app, &ctx);
        let preview = app
            .modifier
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .paths
            .clone();
        let area = preview.iter().map(Shape::area).sum::<f64>().abs();
        assert!(
            (area - 356.).abs() <= 0.02,
            "unexpected compound area {area}"
        );
        assert_eq!(
            preview
                .iter()
                .flat_map(|path| path.elements())
                .filter(|element| matches!(element, kurbo::PathEl::ClosePath))
                .count(),
            3
        );

        app.apply_modifier();
        let applied = app.doc.objects[2..]
            .iter()
            .map(crate::document::Object::path)
            .collect::<Vec<_>>();
        assert_paths_near(&applied, &preview);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn boolean_reference_only_contributor_refuses_atomically() {
        use crate::document::ArtworkProcessingPolicy as Policy;
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let ordinary = app
            .doc
            .add("Ordinary", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let reference = app
            .doc
            .add("Reference", Geometry::Rectangle, [10., 0.], [20., 20.]);
        app.doc
            .set_processing_policy(&[reference], Policy::ReferenceOnly)
            .unwrap();
        app.selected = Some(ordinary);
        app.selection.extend([ordinary, reference]);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        wait(&mut app, &ctx);
        app.apply_modifier();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.notice, app.notice_text("modifier.not_applied"));
    }

    fn imported_source(index: usize) -> crate::document::ImportedSource {
        crate::document::ImportedSource {
            format: crate::document::ImportedFormat::Svg,
            source_sha256: format!("{index:064x}"),
            element_id: Some(format!("element-{index}")),
            group_ids: vec![format!("group-{index}")],
        }
    }

    #[test]
    fn mapped_offset_outputs_retain_only_their_actual_import_source() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("Imported A", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let second = app
            .doc
            .add("Imported B", Geometry::Rectangle, [50., 0.], [20., 20.]);
        let a = imported_source(1);
        let b = imported_source(2);
        app.doc.objects[0]
            .set_imported_contributors([a.clone()])
            .unwrap();
        app.doc.objects[1]
            .set_imported_contributors([b.clone()])
            .unwrap();
        app.selected = Some(first);
        app.selection.extend([first, second]);
        app.open_modifier(ModifierKind::Offset);
        wait(&mut app, &ctx);
        app.apply_modifier();

        assert_eq!(app.doc.objects.len(), 6);
        for output in &app.doc.objects[2..] {
            let expected = if output.bounds().center().x < 35. {
                &a
            } else {
                &b
            };
            assert_eq!(
                output.effective_imported_sources(),
                std::slice::from_ref(expected)
            );
        }
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn boolean_provenance_keeps_real_imports_without_inventing_authored_sources() {
        for include_second_import in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let first = app
                .doc
                .add("Imported", Geometry::Rectangle, [0., 0.], [20., 20.]);
            let second = app.doc.add(
                "Authored or imported",
                Geometry::Rectangle,
                [10., 0.],
                [20., 20.],
            );
            let a = imported_source(10);
            let b = imported_source(11);
            app.doc.objects[0]
                .set_imported_contributors([a.clone()])
                .unwrap();
            if include_second_import {
                app.doc.objects[1]
                    .set_imported_contributors([b.clone()])
                    .unwrap();
            }
            app.selected = Some(first);
            app.selection.extend([first, second]);
            app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
            wait(&mut app, &ctx);
            app.apply_modifier();

            let expected = if include_second_import {
                vec![a.clone(), b]
            } else {
                vec![a]
            };
            assert!(app.doc.objects[2..]
                .iter()
                .all(|output| output.effective_imported_sources() == expected));
            assert_eq!(app.history.undo.len(), 1);
        }
    }

    #[test]
    fn oversized_boolean_provenance_refuses_before_allocation_or_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("Imported A", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let second = app
            .doc
            .add("Imported B", Geometry::Rectangle, [10., 0.], [20., 20.]);
        app.doc.objects[0]
            .set_imported_contributors((0..600).map(imported_source))
            .unwrap();
        app.doc.objects[1]
            .set_imported_contributors((600..1200).map(imported_source))
            .unwrap();
        app.selected = Some(first);
        app.selection.extend([first, second]);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        wait(&mut app, &ctx);
        app.apply_modifier();

        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.notice, app.notice_text("modifier.not_applied"));
    }

    #[test]
    fn difference_base_is_stable_by_id_and_changes_the_actual_subject() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let large = app
            .doc
            .add("Large base", Geometry::Rectangle, [0., 0.], [30., 30.]);
        let small = app
            .doc
            .add("Small base", Geometry::Rectangle, [20., 0.], [20., 20.]);
        let large_layer = app.doc.objects[0].layer_id;
        let small_layer = app
            .doc
            .add_layer(
                "Small layer",
                [200, 40, 80],
                crate::document::LayerMode::Line,
                500.,
                20.,
            )
            .unwrap();
        app.doc.assign_layer(&[small], small_layer).unwrap();
        app.selected = Some(large);
        app.selection.extend([large, small]);
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Difference));
        wait(&mut app, &ctx);
        assert_eq!(
            app.modifier.as_ref().unwrap().difference_base_id,
            Some(large)
        );
        assert!((proposal_area(app.modifier.as_ref().unwrap()) - 700.).abs() <= 0.02);

        let editor = app.modifier.as_mut().unwrap();
        assert!(editor.set_difference_base(small).unwrap());
        editor.changed();
        assert_eq!(editor.ids[0], small);
        assert_eq!(editor.difference_base_id, Some(small));
        assert!(editor.result.is_none());
        wait(&mut app, &ctx);
        assert!((proposal_area(app.modifier.as_ref().unwrap()) - 200.).abs() <= 0.02);

        let before = app.doc.clone();
        app.apply_modifier();
        let result = app.doc.objects.last().unwrap();
        assert_eq!(result.layer_id, small_layer);
        assert_ne!(result.layer_id, large_layer);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn changing_difference_base_supersedes_worker_and_missing_base_is_atomic() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("First", Geometry::Rectangle, [0., 0.], [30., 30.]);
        let second = app
            .doc
            .add("Second", Geometry::Rectangle, [20., 0.], [20., 20.]);
        app.selected = Some(first);
        app.selection.extend([first, second]);
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Difference));
        app.poll_modifier(&ctx);
        let old_generation = app.modifier.as_ref().unwrap().generation;
        if let Some(job) = &app.modifier_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let editor = app.modifier.as_mut().unwrap();
        assert!(editor.set_difference_base(second).unwrap());
        editor.changed();
        assert_ne!(editor.generation, old_generation);
        wait(&mut app, &ctx);
        assert_eq!(
            app.modifier.as_ref().unwrap().difference_base_id,
            Some(second)
        );
        assert!((proposal_area(app.modifier.as_ref().unwrap()) - 200.).abs() <= 0.02);

        let before = app.doc.clone();
        app.modifier.as_mut().unwrap().difference_base_id = Some(u64::MAX);
        app.apply_modifier();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.notice,
            app.notice_text("modifier.difference_base_missing")
        );
    }

    #[test]
    fn changing_boolean_operation_supersedes_worker_without_mutation_or_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("First", Geometry::Rectangle, [0., 0.], [30., 30.]);
        let second = app
            .doc
            .add("Second", Geometry::Rectangle, [20., 0.], [20., 20.]);
        app.selected = Some(first);
        app.selection.extend([first, second]);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        app.poll_modifier(&ctx);
        let old_generation = app.modifier.as_ref().unwrap().generation;
        if let Some(job) = &app.modifier_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let editor = app.modifier.as_mut().unwrap();
        assert!(editor
            .set_boolean_operation(BooleanOperation::Difference)
            .unwrap());
        editor.changed();
        assert_ne!(editor.generation, old_generation);
        assert_eq!(editor.difference_base_id, Some(first));
        assert!(editor.result.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        wait(&mut app, &ctx);
        assert!((proposal_area(app.modifier.as_ref().unwrap()) - 700.).abs() <= 0.02);

        let editor = app.modifier.as_mut().unwrap();
        assert!(editor
            .set_boolean_operation(BooleanOperation::Intersection)
            .unwrap());
        editor.changed();
        assert_eq!(editor.difference_base_id, Some(first));
        wait(&mut app, &ctx);
        assert!((proposal_area(app.modifier.as_ref().unwrap()) - 200.).abs() <= 0.02);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn difference_and_linked_offset_labels_exist_in_both_catalogs() {
        let keys = [
            "modifier.base",
            "modifier.base_missing",
            "modifier.union",
            "modifier.difference",
            "modifier.intersection",
            "modifier.xor",
            "copy_editor.offset_distance",
            "copy_editor.offset_copies",
            "copy_editor.offset_step",
            "copy_editor.offset_positive",
            "copy_editor.offset_negative",
            "copy_editor.offset_both",
            "copy_editor.offset_corners",
            "copy_editor.offset_round",
            "copy_editor.offset_bevel",
            "copy_editor.offset_miter",
            "copy_editor.offset_close_open",
            "copy_editor.offset_ends",
            "copy_editor.offset_straight",
        ];
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            for key in keys {
                let value = super::super::localization::text_for(locale, key);
                assert!(
                    !value.starts_with("[missing:"),
                    "missing {key} in {locale:?}"
                );
            }
        }
    }

    #[test]
    fn typed_modifier_summaries_and_changed_clear_stale_diagnostic() {
        assert_eq!(
            ModifierKind::Boolean(BooleanOperation::Union).error_summary_key(),
            "modifier.error_boolean"
        );
        assert_eq!(
            ModifierKind::Offset.error_summary_key(),
            "modifier.error_offset"
        );
        assert_eq!(
            ModifierKind::Corners.error_summary_key(),
            "modifier.error_corners"
        );
        assert_ne!(
            corner_error_key(&CornerError::EmptySelection),
            ModifierKind::Corners.error_summary_key()
        );

        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("First", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let second = app
            .doc
            .add("Second", Geometry::Rectangle, [10., 0.], [20., 20.]);
        app.selected = Some(first);
        app.selection.extend([first, second]);
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        wait(&mut app, &ctx);
        let editor = app.modifier.as_mut().unwrap();
        editor.error = Some("stale low-level diagnostic".to_owned().into());
        editor.changed();
        assert!(editor.error.is_none());
        assert!(editor.result.is_none());
        assert!(editor.needs_update);
    }

    #[test]
    fn offset_cancellation_stops_before_work_and_between_iterations() {
        let path = open_line();
        let cancel = AtomicBool::new(true);
        let before =
            compute_offsets_cancellable(std::slice::from_ref(&path), offset_settings(3), &cancel);
        assert!(matches!(before, Err(ModifierComputeError::Cancelled)));

        cancel.store(false, Ordering::Relaxed);
        let completed = std::cell::Cell::new(0usize);
        let between =
            compute_offsets_cancellable_with_hook(&[path], offset_settings(3), &cancel, || {
                completed.set(completed.get() + 1);
                cancel.store(true, Ordering::Relaxed);
            });
        assert!(matches!(between, Err(ModifierComputeError::Cancelled)));
        assert_eq!(completed.get(), 1);
    }

    #[test]
    fn polling_cancels_a_retained_worker_after_any_external_editor_close() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        app.modifier_job = Some(ModifierJob {
            rx: receiver,
            cancel: Arc::clone(&cancel),
            revision: app.revision,
            generation: 0,
            session_id: 99,
        });
        app.modifier = None;
        app.poll_modifier(&ctx);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(app.modifier_job.is_some(), "retain the worker until reaped");
        drop(sender);
        app.poll_modifier(&ctx);
        assert!(app.modifier_job.is_none());
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn disconnected_superseded_job_does_not_touch_the_next_editor() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 20.], [40., 25.]);
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Offset);
        let old = app.modifier.as_ref().unwrap();
        let (revision, generation, session_id) = (old.revision, old.generation, old.session_id);
        let (sender, receiver) = mpsc::channel::<ModifierJobOutput>();
        drop(sender);
        app.modifier_job = Some(ModifierJob {
            rx: receiver,
            cancel: Arc::new(AtomicBool::new(false)),
            revision,
            generation,
            session_id,
        });
        let next = app.modifier.as_mut().unwrap();
        next.session_id = next.session_id.wrapping_add(1);
        next.needs_update = false;
        let before = app.doc.clone();

        app.poll_modifier(&ctx);

        assert!(app.modifier.as_ref().unwrap().error.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn offset_preset_keeps_source_and_supersedes_pending_result_without_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 20.], [40., 25.]);
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Offset);
        app.poll_modifier(&ctx);
        let before = app.doc.clone();
        let editor = app.modifier.as_mut().unwrap();
        let ids = editor.ids.clone();
        let paths = editor.paths.clone();
        let revision = editor.revision;
        let mut preset = OffsetPreset::capture(editor);
        preset.distance = 3.125;
        preset.count = 2;
        preset.step = 1.75;
        preset.keep_original = false;
        let mut prefs = Preferences::default();
        prefs
            .save_preset("modifier-offset", "Precise", &preset)
            .unwrap();
        let restored = OffsetPreset::load(&prefs, "modifier-offset", "Precise").unwrap();
        assert_eq!(restored, preset);
        restored.apply_to(editor).unwrap();
        editor.changed();
        assert_eq!(editor.generation, 1);
        assert_eq!(editor.ids, ids);
        assert_eq!(editor.paths, paths);
        assert_eq!(editor.revision, revision);
        assert!(editor.result.is_none());
        wait(&mut app, &ctx);
        assert_eq!(app.modifier.as_ref().unwrap().generation, 1);
        assert_eq!(
            OffsetPreset::capture(app.modifier.as_ref().unwrap()),
            preset
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.modifier = None;
        assert_eq!(app.doc, before);
    }

    #[test]
    fn first_offset_side_of_an_open_path_is_named_for_what_the_screen_shows() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        // A line drawn left to right.
        let id = app.doc.add(
            "Line",
            Geometry::Path {
                ops: vec![
                    crate::geometry::Op::M([0., 0.5]),
                    crate::geometry::Op::L([1., 0.5]),
                ],
            },
            [40., 60.],
            [50., 10.],
        );
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Offset);
        app.modifier.as_mut().unwrap().side = 0;
        wait(&mut app, &ctx);
        let editor = app.modifier.as_ref().unwrap();
        let source = editor.paths[0].bounding_box();
        let result = editor.result.as_ref().unwrap().paths[0].bounding_box();
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        let screen = |y: f64| app.screen([40., y], canvas).y;
        // Below a rightward line on screen: the operator's right.
        assert!(screen(result.center().y) > screen(source.center().y));
    }

    #[test]
    fn escape_on_the_difference_base_list_keeps_the_boolean_panel() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("A", Geometry::Rectangle, [10., 20.], [40., 25.]);
        let second = app
            .doc
            .add("B", Geometry::Rectangle, [30., 30.], [40., 25.]);
        app.selection = [first, second].into_iter().collect();
        app.selected = Some(first);
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Difference));
        let popup = egui::Id::new("an open list of the panel");
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.memory_mut(|memory| memory.open_popup(popup));
        });
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                events: vec![escape],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert!(app.modifier.is_some());
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
    }

    #[test]
    fn drawing_tiles_change_offset_and_boolean_choices_without_touching_the_document() {
        for kind in [
            ModifierKind::Offset,
            ModifierKind::Boolean(BooleanOperation::Union),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let first = app
                .doc
                .add("A", Geometry::Rectangle, [10., 20.], [40., 25.]);
            let second = app
                .doc
                .add("B", Geometry::Rectangle, [30., 30.], [40., 25.]);
            app.selection = [first, second].into_iter().collect();
            app.selected = Some(first);
            app.open_modifier(kind);
            let document = app.doc.clone();
            let frame = |app: &mut Studio, events: Vec<egui::Event>| {
                let _ = ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1400., 900.),
                        )),
                        ..Default::default()
                    },
                    |ctx| app.modifier_sidebar(ctx),
                );
            };
            let click = |app: &mut Studio, key: &str| {
                for _ in 0..3 {
                    frame(app, vec![]);
                }
                let label = super::super::localization::text(&ctx, key);
                let at = ctx
                    .data(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new(("choice-tile", label.as_str())))
                    })
                    .expect("the tile is shown")
                    .center();
                let button = |pressed| egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(app, vec![egui::Event::PointerMoved(at), button(true)]);
                frame(app, vec![button(false)]);
            };
            if matches!(kind, ModifierKind::Offset) {
                for (key, side) in [("modifier.inward", 1), ("modifier.both", 2)] {
                    click(&mut app, key);
                    assert_eq!(app.modifier.as_ref().unwrap().side, side);
                }
                for (key, join) in [("modifier.bevel", 1), ("modifier.miter", 2)] {
                    click(&mut app, key);
                    assert_eq!(app.modifier.as_ref().unwrap().join, join);
                }
            } else {
                for (key, operation) in [
                    ("modifier.difference", BooleanOperation::Difference),
                    ("modifier.intersection", BooleanOperation::Intersection),
                    ("modifier.xor", BooleanOperation::Xor),
                    ("modifier.union", BooleanOperation::Union),
                ] {
                    click(&mut app, key);
                    assert!(matches!(
                        app.modifier.as_ref().unwrap().kind,
                        ModifierKind::Boolean(current) if current == operation
                    ));
                }
            }
            assert_eq!(app.doc, document);
        }
    }

    #[test]
    fn leading_preset_control_loads_saved_offset_settings_and_keeps_escape_to_its_list() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        // Keep this test's preference writes out of the shared settings file.
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("preferences.json");
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 20.], [40., 25.]);
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Offset);
        let saved = OffsetPreset {
            distance: 3.123456789,
            count: 2,
            step: 1.75,
            side: 0,
            join: 2,
            keep_original: false,
            ..OffsetPreset::capture(app.modifier.as_ref().unwrap())
        };
        app.preferences
            .save_preset("modifier-offset", "Saved", &saved)
            .unwrap();
        crate::app::preset_controls::assert_file_round_trip(
            &app.preferences,
            "modifier-offset",
            OffsetPreset::load,
        );
        let archive = app.preferences.clone();
        let document = app.doc.clone();
        let frame = |app: &mut Studio, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    ..Default::default()
                },
                // The window's keyboard handling runs before the panel, as in the app.
                |ctx| {
                    app.shortcuts(ctx);
                    if app.modifier.is_some() {
                        app.modifier_sidebar(ctx);
                    }
                },
            )
        };
        let settle = |app: &mut Studio| {
            for _ in 0..3 {
                frame(app, vec![]);
            }
            frame(app, vec![])
        };
        let click = |app: &mut Studio, at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(at), button(true)]);
            frame(app, vec![button(false)]);
        };
        let text_at = |output: &egui::FullOutput, wanted: &str| {
            output
                .shapes
                .iter()
                .filter_map(|entry| match &entry.shape {
                    egui::Shape::Text(shape) if shape.galley.text() == wanted => {
                        Some(shape.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .next_back()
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
        let language = app.preferences.display.language;
        let label = |key| super::super::preset_controls::tr(language, key);

        let output = settle(&mut app);
        let (_, opener): (egui::Id, egui::Rect) = ctx
            .data(|data| data.get_temp(egui::Id::new(("preset-menu-test", "modifier-offset"))))
            .expect("the panel shows the single preset control");
        // The control leads the panel: above the first field, not in a closed section.
        let distance = text_at(
            &output,
            &super::super::localization::text(&ctx, "modifier.distance"),
        )
        .expect("the distance field is labelled");
        assert!(opener.bottom() < distance.y, "{opener:?} {distance:?}");
        assert!(opener.width() > 150., "{opener:?}");

        let generation = app.modifier.as_ref().unwrap().generation;
        click(&mut app, opener.center());
        let output = settle(&mut app);
        let list: egui::Rect = ctx
            .data(|data| data.get_temp(egui::Id::new(("preset-menu-list-test", "modifier-offset"))))
            .expect("the preset list opened");
        // The open list shares the selector's edges: nothing spills onto the canvas.
        assert!(list.left() >= opener.left() - 1., "{list:?} {opener:?}");
        assert!(list.right() <= opener.right() + 1., "{list:?} {opener:?}");
        click(
            &mut app,
            text_at(&output, "Saved").expect("the list names the saved settings"),
        );
        let output = settle(&mut app);
        let editor = app.modifier.as_ref().unwrap();
        assert_eq!(OffsetPreset::capture(editor), saved);
        assert_eq!(editor.generation, generation.wrapping_add(1));
        assert!(editor.error.is_none());
        assert!(text_at(&output, "Saved").is_some());
        // Loading never rewrites the archive or the document.
        assert_eq!(app.preferences, archive);
        assert_eq!(app.doc, document);
        assert!(app.history.undo.is_empty());
        assert!(!app.preferences_path.exists());

        // The name form lives in the list: Escape leaves it, not the panel.
        click(&mut app, opener.center());
        let output = settle(&mut app);
        click(
            &mut app,
            text_at(&output, &label("preset_save_as")).expect("the list offers Save as"),
        );
        settle(&mut app);
        frame(&mut app, vec![egui::Event::Text("Never".into())]);
        frame(&mut app, escape());
        let output = settle(&mut app);
        assert!(app.modifier.is_some());
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert!(text_at(&output, &label("preset_confirm")).is_none());
        assert_eq!(app.preferences, archive);

        // With the list closed, Escape discards the panel as before.
        frame(&mut app, escape());
        assert!(app.modifier.is_none());
        assert_eq!(app.doc, document);
    }

    #[test]
    fn offset_presets_reject_future_unknown_and_invalid_without_repair() {
        let mut prefs = Preferences::default();
        let preset = OffsetPreset {
            version: 1,
            distance: -1.125,
            count: 3,
            step: 2.25,
            side: 2,
            close_contour: true,
            cap: 1,
            join: 0,
            keep_original: true,
        };
        for invalid in [
            serde_json::json!({"version":2}),
            {
                let mut v = serde_json::to_value(&preset).unwrap();
                v["count"] = 0.into();
                v
            },
            {
                let mut v = serde_json::to_value(&preset).unwrap();
                v["source_id"] = 12.into();
                v
            },
        ] {
            prefs
                .save_preset("modifier-offset", "Bad", &invalid)
                .unwrap();
            let before = prefs.clone();
            assert!(OffsetPreset::load(&prefs, "modifier-offset", "Bad").is_err());
            assert_eq!(prefs, before);
            prefs.delete_preset("modifier-offset", "Bad").unwrap();
        }
        assert!(preset.validate().is_ok());
    }

    #[test]
    fn pool_offset_worker_apply_and_undo_keep_owner_source_and_assignment() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.pages[0].origin = [-37.25, 215.125];
        let id = app.doc.add(
            "Unassigned source",
            Geometry::Rectangle,
            [10., 20.],
            [40., 25.],
        );
        app.doc.objects[0].processing_assigned = false;
        app.doc.move_objects_to_unplaced(&[id]).unwrap();
        app.activate_unplaced(app.doc.active_job).unwrap();
        app.select_single(Some(id));
        let before = app.doc.clone();
        let source = before.objects[0].clone();
        app.open_modifier(ModifierKind::Offset);
        wait(&mut app, &ctx);
        let paths = app
            .modifier
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .paths
            .clone();
        app.apply_modifier();
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects[0], source);
        let produced = app
            .doc
            .objects
            .iter()
            .filter(|o| o.id != id)
            .collect::<Vec<_>>();
        assert_eq!(produced.len(), paths.len());
        for (object, path) in produced.iter().zip(paths) {
            assert_eq!(
                object.location,
                ArtworkLocation::Unplaced {
                    unplaced_job: app.doc.active_job
                }
            );
            assert!(!object.processing_assigned);
            assert_eq!(object.processing_policy, source.processing_policy);
            assert_eq!(object.layer_id, source.layer_id);
            let actual = object.path();
            assert_eq!(actual.elements().len(), path.elements().len());
            for (a, b) in actual.elements().iter().zip(path.elements()) {
                assert_eq!(std::mem::discriminant(a), std::mem::discriminant(b));
                let point = |e: &kurbo::PathEl| match e {
                    kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => Some(*p),
                    kurbo::PathEl::ClosePath => None,
                    _ => panic!("offset fixture must contain only linear elements"),
                };
                if let (Some(a), Some(b)) = (point(a), point(b)) {
                    let bound = 64. * f64::EPSILON * (1. + b.x.abs().max(b.y.abs()));
                    assert!(
                        a.distance(b) <= bound,
                        "{a:?} differs from {b:?} by more than {bound}"
                    );
                }
            }
        }
        assert_eq!(app.doc.active_objects().count(), 0);
        assert!(!crate::svg_io::export(&app.doc).unwrap().contains("<path"));
        app.doc.validate().unwrap();
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn selectable_corners_default_supported_toggle_and_supersede_preview() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [40., 25.]);
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Corners);
        wait(&mut app, &ctx);

        let markers = app.corner_rounding_markers();
        assert!(!markers.is_empty());
        assert!(markers
            .iter()
            .filter(|marker| marker.support == CornerSupport::Supported)
            .all(|marker| marker.selected));
        let chosen = markers
            .iter()
            .find(|marker| marker.support == CornerSupport::Supported)
            .unwrap()
            .id;
        let generation = app.modifier.as_ref().unwrap().generation;
        assert!(app.toggle_corner_rounding_marker(chosen));
        let editor = app.modifier.as_ref().unwrap();
        assert_eq!(editor.generation, generation + 1);
        assert!(editor.needs_update);
        assert!(editor.result.is_none());
        assert!(
            !app.corner_rounding_markers()
                .iter()
                .find(|marker| marker.id == chosen)
                .unwrap()
                .selected
        );
    }

    #[test]
    fn selectable_corners_reject_unsupported_marker_without_invalidating() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add("Open", Geometry::Rectangle, [0., 0.], [1., 1.]);
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((20., 0.));
        path.line_to((20., 20.));
        crate::commands::replace_path(&mut app.doc.objects[0], path).unwrap();
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Corners);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.corner_rounding_markers().is_empty() {
            assert!(Instant::now() < deadline);
            app.poll_modifier(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        let marker = app
            .corner_rounding_markers()
            .into_iter()
            .find(|marker| marker.support != CornerSupport::Supported)
            .unwrap();
        let generation = app.modifier.as_ref().unwrap().generation;
        assert!(!app.toggle_corner_rounding_marker(marker.id));
        assert_eq!(app.modifier.as_ref().unwrap().generation, generation);
    }

    #[test]
    fn multi_source_offset_preserves_each_layer_policy_and_assignment() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("A", Geometry::Rectangle, [10., 20.], [20., 20.]);
        let first_layer = app.doc.objects[0].layer_id;
        let second_layer = app
            .doc
            .add_layer(
                "Second",
                [190, 20, 90],
                crate::document::LayerMode::Line,
                600.,
                15.,
            )
            .unwrap();
        let b = app
            .doc
            .add("B", Geometry::Rectangle, [70., 30.], [20., 20.]);
        app.doc.assign_layer(&[b], second_layer).unwrap();
        app.doc
            .set_processing_policy(&[b], crate::document::ArtworkProcessingPolicy::LineOnly)
            .unwrap();
        app.doc.unassign_processing(&[b]).unwrap();
        app.selection.extend([a, b]);
        app.selected = Some(a);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Offset);
        wait(&mut app, &ctx);
        app.apply_modifier();
        assert_eq!(app.doc.objects.len(), 6);
        for object in &app.doc.objects[2..] {
            if object.bounds().x0 < 50. {
                assert_eq!(object.layer_id, first_layer);
                assert_eq!(
                    object.processing_policy,
                    crate::document::ArtworkProcessingPolicy::Any
                );
                assert!(object.processing_assigned);
            } else {
                assert_eq!(object.layer_id, second_layer);
                assert_eq!(
                    object.processing_policy,
                    crate::document::ArtworkProcessingPolicy::LineOnly
                );
                assert!(!object.processing_assigned);
            }
        }
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn combined_modifier_retains_the_strictest_contributor_policy() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("Ordinary", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let b = app
            .doc
            .add("Line only", Geometry::Rectangle, [10., 0.], [20., 20.]);
        app.doc.objects[1].processing_policy = crate::document::ArtworkProcessingPolicy::LineOnly;
        app.selection.extend([a, b]);
        app.selected = Some(a);
        app.open_modifier(ModifierKind::Boolean(BooleanOperation::Union));
        wait(&mut app, &ctx);
        app.apply_modifier();
        assert!(app.doc.objects.len() > 2);
        assert!(app.doc.objects[2..]
            .iter()
            .all(|object| object.processing_policy
                == crate::document::ArtworkProcessingPolicy::LineOnly));
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn corner_apply_is_one_undo_and_preserves_each_source_processing_policy() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("A", Geometry::Rectangle, [10., 20.], [40., 25.]);
        let b = app
            .doc
            .add("B", Geometry::Rectangle, [70., 30.], [30., 20.]);
        app.doc.objects[0].processing_policy = crate::document::ArtworkProcessingPolicy::LineOnly;
        app.doc.objects[1].processing_assigned = false;
        app.selection.insert(a);
        app.selection.insert(b);
        app.selected = Some(a);
        let before = app.doc.clone();
        app.open_modifier(ModifierKind::Corners);
        wait(&mut app, &ctx);
        app.apply_modifier();

        assert_eq!(app.history.undo.len(), 1);
        let produced = &app.doc.objects[2..];
        assert_eq!(produced.len(), 2);
        assert_eq!(
            produced[0].processing_policy,
            before.objects[0].processing_policy
        );
        assert_eq!(
            produced[1].processing_policy,
            before.objects[1].processing_policy
        );
        assert_eq!(
            produced[0].processing_assigned,
            before.objects[0].processing_assigned
        );
        assert_eq!(
            produced[1].processing_assigned,
            before.objects[1].processing_assigned
        );
        app.doc.validate().unwrap();
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn recurring_modifier_forms_keep_precise_drafts_and_panel_width() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for kind in [
                ModifierKind::Offset,
                ModifierKind::Corners,
                ModifierKind::Boolean(BooleanOperation::Difference),
            ] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut app = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, locale);
                let a = app.doc.add(
                    "A long source name that must not enlarge the inspector",
                    Geometry::Rectangle,
                    [10., 20.],
                    [40., 25.],
                );
                let b = app
                    .doc
                    .add("Second", Geometry::Rectangle, [20., 25.], [40., 25.]);
                app.select_single(Some(a));
                if matches!(kind, ModifierKind::Boolean(_)) {
                    app.selection.insert(b);
                }
                let before = app.doc.clone();
                app.open_modifier(kind);
                let editor = app.modifier.as_mut().unwrap();
                editor.distance = 13.123456789;
                editor.step = 5.001234567;
                editor.count = 3;
                editor.radius = 2.345678912;
                let generation = editor.generation;
                for _ in 0..8 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            app.modifier_sidebar(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                let panel =
                    egui::containers::panel::PanelState::load(&ctx, egui::Id::new("preparation"))
                        .unwrap()
                        .rect;
                assert!(
                    panel.width() <= app.preferences.panels.right_panel_width + 2.,
                    "{locale:?} {kind:?}: {panel:?}"
                );
                let editor = app.modifier.as_ref().unwrap();
                assert_eq!(
                    (
                        editor.distance,
                        editor.step,
                        editor.count,
                        editor.radius,
                        editor.generation
                    ),
                    (13.123456789, 5.001234567, 3, 2.345678912, generation)
                );
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }

    #[test]
    fn switching_owner_discards_the_old_modifier_result() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 20.], [40., 25.]);
        app.select_single(Some(id));
        app.open_modifier(ModifierKind::Offset);
        app.poll_modifier(&ctx);
        assert!(app.modifier_job.is_some());
        let exact = app.doc.clone();
        app.activate_unplaced(app.doc.active_job).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.modifier_job.is_some() {
            assert!(Instant::now() < deadline);
            app.poll_modifier(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.modifier.is_none());
        assert_eq!(app.doc, exact);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn pair_modifiers_add_results_keep_sources_and_undo_713() {
        for (kind, created) in [(ModifierKind::Blend, 5), (ModifierKind::Pattern, 1)] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let small = app
                .doc
                .add("Small", Geometry::Rectangle, [0., 0.], [4., 2.]);
            let large = app
                .doc
                .add("Large", Geometry::Rectangle, [20., 20.], [40., 20.]);
            app.saved = app.doc.clone();
            app.select_single(Some(small));
            app.open_modifier(kind);
            assert!(app.modifier.is_none(), "{kind:?} needs two objects");
            app.selection = [small, large].into_iter().collect();
            app.selected = Some(small);
            let before = app.doc.clone();
            app.open_modifier(kind);
            wait(&mut app, &ctx);
            app.apply_modifier();
            assert_eq!(app.history.undo.len(), 1, "{kind:?} {}", app.notice);
            assert_eq!(app.doc.objects.len(), 2 + created);
            assert!(app.doc.objects.iter().all(|o| o.visible));
            app.doc.validate().unwrap();
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }
}
