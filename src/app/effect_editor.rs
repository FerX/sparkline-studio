//! Ordered nondestructive effect editor hosted in the shared right sidebar.

use super::localization::text as tr;
use super::*;
use crate::commands::effects::{check_path_capacity, evaluate_for_object, AdoptionError};
use crate::document::{ContentSource, EffectSource};
use crate::effect_handles::{self, EffectDragModifiers, EffectHandleId, EffectHandleOverlay};
use crate::effect_stack::{self, StoredBendFit, StoredEffect, StoredStage};
use crate::effects::{self, EffectProposal, EnvelopePreset};
use crate::placement::AffinePlacement;
use crate::preferences::Preferences;
use kurbo::{BezPath, Shape};
use serde::{Deserialize, Serialize};

mod cards;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EffectFamily {
    Affine,
    Perspective,
    Envelope,
    Curved,
    Bend,
    GuideBend,
    Simplify,
    Lattice,
    Roughen,
    Knot,
    Mirror,
    Rotate,
    Hinge,
}

impl EffectFamily {
    const ALL: [Self; 13] = [
        Self::Affine,
        Self::Perspective,
        Self::Envelope,
        Self::Curved,
        Self::Bend,
        Self::GuideBend,
        Self::Simplify,
        Self::Lattice,
        Self::Roughen,
        Self::Knot,
        Self::Mirror,
        Self::Rotate,
        Self::Hinge,
    ];
    fn title(self, ctx: &egui::Context) -> String {
        match self {
            Self::Affine => tr(ctx, "effect_editor.affine"),
            Self::Perspective => tr(ctx, "effect_editor.perspective"),
            Self::Envelope => tr(ctx, "effect_editor.envelope"),
            Self::Curved => tr(ctx, "effect_editor.curved"),
            Self::Bend => tr(ctx, "effect_editor.bend"),
            Self::GuideBend => tr(ctx, "effect_editor.guide_bend"),
            Self::Simplify => tr(ctx, "effect_editor.simplify"),
            Self::Lattice => tr(ctx, "effect_editor.lattice"),
            Self::Roughen => tr(ctx, "effect_editor.roughen"),
            Self::Knot => tr(ctx, "effect_editor.knot"),
            Self::Mirror => tr(ctx, "effect_editor.mirror"),
            Self::Rotate => tr(ctx, "effect_editor.rotate"),
            Self::Hinge => tr(ctx, "effect_editor.hinge"),
        }
    }
}

fn effect_family(effect: &StoredEffect) -> EffectFamily {
    match effect {
        StoredEffect::Affine { .. } => EffectFamily::Affine,
        StoredEffect::Perspective { .. } => EffectFamily::Perspective,
        StoredEffect::Envelope { .. } => EffectFamily::Envelope,
        StoredEffect::CurvedEnvelope { .. } => EffectFamily::Curved,
        StoredEffect::CircularBend { .. } => EffectFamily::Bend,
        StoredEffect::GuideBend { .. } => EffectFamily::GuideBend,
        StoredEffect::Simplify { .. } => EffectFamily::Simplify,
        StoredEffect::Lattice { .. } => EffectFamily::Lattice,
        StoredEffect::Roughen { .. } => EffectFamily::Roughen,
        StoredEffect::Knot { .. } => EffectFamily::Knot,
        StoredEffect::Mirror { .. } => EffectFamily::Mirror,
        StoredEffect::Rotate { .. } => EffectFamily::Rotate,
        StoredEffect::Hinge { .. } => EffectFamily::Hinge,
    }
}

#[derive(Clone, Debug)]
enum EffectFailure {
    Calculation(effects::EffectError),
    Input(String),
    Publication(AdoptionError),
    WorkerStopped,
}

impl From<String> for EffectFailure {
    fn from(message: String) -> Self {
        Self::Input(message)
    }
}

impl EffectFailure {
    fn summary(&self, ctx: &egui::Context) -> String {
        use effects::EffectError as E;
        let (key, stage) = match self {
            Self::Calculation(E::OutsideFrame { stage }) => ("outside_frame", Some(*stage)),
            Self::Calculation(E::FoldedMap { stage } | E::UncertifiableMap { stage }) => {
                ("fold", Some(*stage))
            }
            Self::Calculation(E::UnsupportedGuide { stage }) => ("guide", Some(*stage)),
            Self::Calculation(E::ApproximationLimit { stage }) => ("approximation", Some(*stage)),
            Self::Calculation(E::OutputCapacity { maximum }) => {
                return super::localization::text_with(
                    ctx,
                    "effect_failure.output_capacity",
                    &[("maximum", maximum.to_string())],
                );
            }
            Self::Calculation(E::ErrorBudgetExceeded { .. }) => ("budget", None),
            Self::Calculation(E::Cancelled) => ("cancelled", None),
            Self::Calculation(E::EmptyInput | E::InvalidPath { .. }) => ("source", None),
            Self::Calculation(E::InvalidFrame | E::InvalidTolerance | E::InvalidStage { .. })
            | Self::Input(_) => ("input", None),
            Self::Publication(AdoptionError::PathCapacity {
                operations,
                maximum,
            }) => {
                return super::localization::text_with(
                    ctx,
                    "effect_failure.path_capacity",
                    &[
                        ("operations", operations.to_string()),
                        ("maximum", maximum.to_string()),
                    ],
                );
            }
            Self::Publication(error) => return tr(ctx, effect_adoption_notice(error)),
            Self::WorkerStopped => ("worker_stopped", None),
        };
        super::localization::text_with(
            ctx,
            &format!("effect_failure.{key}"),
            &[(
                "stage",
                stage
                    .map(|index| (index + 1).to_string())
                    .unwrap_or_default(),
            )],
        )
    }

    fn details(&self) -> String {
        match self {
            Self::Calculation(error) => effect_stack::describe_error(error),
            Self::Input(message) => message.clone(),
            Self::Publication(error) => error.to_string(),
            Self::WorkerStopped => "Effect worker stopped unexpectedly".into(),
        }
    }
}

fn effect_adoption_notice(error: &AdoptionError) -> &'static str {
    match error {
        AdoptionError::Validation(_) => "command.notice.failed",
        AdoptionError::Preparation(_) => "effect_editor.notice.publish_failed",
        AdoptionError::PathCapacity { .. } => "effect_editor.notice.capacity",
    }
}

pub(super) struct EffectEditor {
    object_id: u64,
    source_geometry: Geometry,
    source_origin: [f64; 2],
    source_size: [f64; 2],
    source_text: Option<crate::document::TextSource>,
    source_content: Option<Box<ContentSource>>,
    placement: AffinePlacement,
    stages: Vec<StoredStage>,
    stack_enabled: bool,
    tolerance_mm: f64,
    selected_stage: Option<usize>,
    /// The drawn chooser of a new effect is open.
    gallery_open: bool,
    preset_strength: f64,
    session_id: u64,
    revision: u64,
    generation: u64,
    needs_update: bool,
    pub(super) result: Option<EffectProposal>,
    preview_paths: Vec<BezPath>,
    error: Option<EffectFailure>,
    handle_drag: Option<EffectHandleGesture>,
    show_original: bool,
    preset_state: super::preset_controls::PresetControlsState,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EffectPresetDraft {
    #[serde(default = "effect_preset_version")]
    version: u32,
    enabled: bool,
    stages: Vec<StoredStage>,
    tolerance_mm: f64,
}

fn effect_preset_version() -> u32 {
    1
}

pub(super) fn load_effect_preset(
    preferences: &Preferences,
    namespace: &str,
    name: &str,
) -> Result<EffectPresetDraft, crate::preferences::PreferenceError> {
    let preset: EffectPresetDraft = preferences.load_preset(namespace, name)?;
    if preset.version != effect_preset_version() {
        return Err(crate::preferences::PreferenceError::Invalid(
            "Unsupported effect preset version".into(),
        ));
    }
    effect_stack::to_chain(&preset.stages, preset.tolerance_mm)
        .map_err(crate::preferences::PreferenceError::Invalid)?;
    Ok(preset)
}

#[derive(Clone)]
struct EffectHandleGesture {
    stage_index: usize,
    original: StoredStage,
    handle: EffectHandleId,
    local_origin: kurbo::Point,
}

pub(super) struct EffectJob {
    observation: Option<Arc<super::preview_observation::Observation>>,
    rx: mpsc::Receiver<Result<EffectProposal, effects::EffectError>>,
    cancel: Arc<AtomicBool>,
    session_id: u64,
    revision: u64,
    generation: u64,
}

impl EffectJob {
    fn cancel(&self) {
        if let Some(observation) = &self.observation {
            observation.cancel_requested();
        }
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl EffectEditor {
    fn source_path(&self) -> BezPath {
        self.source_geometry
            .path(self.source_origin, self.source_size)
    }

    fn mark_changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.needs_update = true;
        self.result = None;
        self.preview_paths.clear();
        self.error = None;
    }

    fn adopt_preview(&mut self, result: EffectProposal) -> Result<(), AdoptionError> {
        for path in &result.paths {
            check_path_capacity(path)?;
        }
        self.preview_paths = result
            .paths
            .iter()
            .cloned()
            .map(|path| self.placement.map_path(path))
            .collect();
        self.result = Some(result);
        self.error = None;
        Ok(())
    }

    fn reject_result(&mut self, failure: EffectFailure) {
        self.result = None;
        self.preview_paths.clear();
        self.error = Some(failure);
    }

    fn source_frame(&self) -> Result<[f64; 4], String> {
        let bounds = self.source_path().bounding_box();
        let frame = effects::Frame::covering_bounds(bounds, self.tolerance_mm).map_err(|_| {
            "Effects need source artwork with at least one finite drawable segment".to_string()
        })?;
        Ok([frame.x, frame.y, frame.width, frame.height])
    }

    /// Move one stage so that it sits before the stage now at `insertion`.
    fn move_stage(&mut self, from: usize, insertion: usize) -> bool {
        if from >= self.stages.len() || insertion > self.stages.len() {
            return false;
        }
        let target = insertion - usize::from(insertion > from);
        if target == from {
            return false;
        }
        let open = self.open_stage_id();
        let stage = self.stages.remove(from);
        self.stages.insert(target, stage);
        self.open_stage(open);
        true
    }

    fn remove_stage(&mut self, index: usize) -> bool {
        if index >= self.stages.len() {
            return false;
        }
        let open = self.open_stage_id();
        let removed = self.stages.remove(index);
        if open.as_ref() == Some(&removed.id) {
            // The neighbour takes over the open card and its sheet handles.
            self.selected_stage = self.stages.len().checked_sub(1).map(|last| index.min(last));
        } else {
            self.open_stage(open);
        }
        true
    }

    fn open_stage_id(&self) -> Option<String> {
        Some(self.stages.get(self.selected_stage?)?.id.clone())
    }

    fn open_stage(&mut self, id: Option<String>) {
        self.selected_stage = id.and_then(|id| self.stages.iter().position(|stage| stage.id == id));
    }

    fn add_stage(&mut self, family: EffectFamily) -> Result<(), String> {
        if self.stages.len() >= effect_stack::MAX_EFFECT_STAGES {
            return Err(format!(
                "At most {} effects may be chained",
                effect_stack::MAX_EFFECT_STAGES
            ));
        }
        let frame = self.source_frame()?;
        let effect = match family {
            EffectFamily::Affine => StoredEffect::identity_affine(),
            EffectFamily::Perspective => StoredEffect::identity_perspective(frame)?,
            EffectFamily::Envelope => StoredEffect::identity_envelope(frame)?,
            EffectFamily::Curved => StoredEffect::identity_curved(frame)?,
            EffectFamily::Bend => StoredEffect::default_bend(frame)?,
            EffectFamily::GuideBend => StoredEffect::default_guide_bend(frame)?,
            EffectFamily::Simplify => StoredEffect::default_simplify(),
            EffectFamily::Lattice => StoredEffect::identity_lattice(frame)?,
            EffectFamily::Roughen => StoredEffect::default_roughen(frame),
            EffectFamily::Knot => StoredEffect::default_knot(),
            EffectFamily::Mirror => StoredEffect::default_mirror(frame),
            EffectFamily::Rotate => StoredEffect::default_rotate(frame),
            EffectFamily::Hinge => StoredEffect::default_hinge(),
        };
        let mut serial = self.stages.len() + 1;
        let id = loop {
            let candidate = format!("effect-{serial}");
            if self.stages.iter().all(|stage| stage.id != candidate) {
                break candidate;
            }
            serial += 1;
        };
        self.stages.push(StoredStage {
            id,
            enabled: true,
            frame,
            fit_input: true,
            effect,
        });
        self.selected_stage = Some(self.stages.len() - 1);
        self.mark_changed();
        Ok(())
    }
}

impl Studio {
    fn effect_notice(&self, key: &str) -> String {
        super::localization::text_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            key,
        )
    }

    pub(super) fn cancel_effect_editor(&mut self) {
        if let Some(job) = &self.effect_job {
            job.cancel();
        }
        self.effect_editor = None;
    }

    pub(super) fn open_effect_editor(&mut self) {
        if !self.require_editable_selection() {
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::Effects);
        if let Some(job) = &self.effect_job {
            job.cancel();
        }
        self.set_tool(Tool::Select);
        let ids = self.selected_ids();
        if ids.len() != 1 {
            self.notice = self.effect_notice("effect_editor.notice.select_vector");
            return;
        }
        let object = self
            .doc
            .objects
            .iter()
            .find(|object| object.id == ids[0])
            .cloned()
            .unwrap();
        if matches!(object.geometry, Geometry::Image { .. }) {
            self.notice = self.effect_notice("effect_editor.notice.raster_unsupported");
            return;
        }
        if matches!(object.content_source, Some(ContentSource::Image(_))) {
            self.notice = self.effect_notice("effect_editor.notice.image_source_unsupported");
            return;
        }
        let EffectSource {
            source_geometry,
            source_origin,
            source_size,
            source_text,
            source_content,
            stages,
            tolerance_mm,
            enabled: stack_enabled,
        } = match crate::commands::effects::definition(&object) {
            Ok(definition) => definition,
            Err(error) => {
                self.fail_notice("effect_editor.notice.open_failed", error);
                return;
            }
        };
        let session_id = self.new_editor_epoch();
        let mut editor = EffectEditor {
            object_id: object.id,
            source_geometry,
            source_origin,
            source_size,
            source_text,
            source_content,
            placement: object.placement,
            selected_stage: if stages.is_empty() { None } else { Some(0) },
            stages,
            stack_enabled,
            tolerance_mm,
            gallery_open: false,
            preset_strength: 0.15,
            session_id,
            revision: self.revision,
            generation: 0,
            needs_update: true,
            result: None,
            preview_paths: Vec::new(),
            error: None,
            handle_drag: None,
            show_original: true,
            preset_state: super::preset_controls::PresetControlsState::menu(),
        };
        if editor.stages.is_empty() {
            if let Err(error) = editor.add_stage(EffectFamily::Envelope) {
                self.fail_notice("effect_editor.notice.open_failed", error);
                return;
            }
        }
        self.effect_editor = Some(editor);
    }

    /// Edited object and draft identity.
    #[cfg(test)]
    pub(super) fn effect_draft_identity(&self) -> Option<(u64, u64)> {
        self.effect_editor
            .as_ref()
            .map(|editor| (editor.object_id, editor.session_id))
    }

    pub(super) fn effect_observation_snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "active": self.effect_editor.is_some(),
            "worker_pending": self.effect_job.is_some(),
            "generation": self.effect_editor.as_ref().map(|editor| editor.generation),
            "result_ready": self.effect_editor.as_ref().is_some_and(|editor| editor.result.is_some()),
            "error_bound_mm": self.effect_editor.as_ref().and_then(|editor| editor.result.as_ref()).map(|result| result.max_error_mm),
            "timing": self.effect_observation.as_ref().map(|observation| observation.snapshot("diagnostic_only")),
        })
    }

    pub(super) fn effect_preview_submitted(&self) {
        if self
            .effect_editor
            .as_ref()
            .is_some_and(|editor| editor.result.is_some())
        {
            self.observe_effect_milestone("canvas_submission");
        }
    }

    fn observe_effect_milestone(&self, name: &'static str) {
        if let Some(observation) = &self.effect_observation {
            observation.milestone(name);
        }
    }

    pub(super) fn effect_preview_paths(&self) -> &[BezPath] {
        self.effect_editor
            .as_ref()
            .map_or(&[], |editor| editor.preview_paths.as_slice())
    }

    pub(super) fn effect_original_preview_path(&self) -> Option<BezPath> {
        self.effect_editor.as_ref().and_then(|editor| {
            editor
                .show_original
                .then(|| editor.placement.map_path(editor.source_path()))
        })
    }

    /// Handle geometry in page coordinates. Canvas code owns painting and hit testing.
    pub(super) fn effect_handle_overlay(&self) -> Option<EffectHandleOverlay> {
        let editor = self.effect_editor.as_ref()?;
        let index = editor.selected_stage?;
        let stage = editor.stages.get(index)?;
        let mut overlay = effect_handles::overlay(stage).ok()?;
        for handle in &mut overlay.handles {
            handle.position = editor.placement.map_point(handle.position);
        }
        for guide in &mut overlay.guides {
            guide.from = editor.placement.map_point(guide.from);
            guide.to = editor.placement.map_point(guide.to);
        }
        Some(overlay)
    }

    pub(super) fn begin_effect_handle_drag(
        &mut self,
        handle: EffectHandleId,
    ) -> Result<(), String> {
        let editor = self
            .effect_editor
            .as_mut()
            .ok_or_else(|| "Open Effects before dragging a handle".to_string())?;
        if editor.handle_drag.is_some() {
            return Err("Finish the current effect handle gesture first".into());
        }
        let stage_index = editor
            .selected_stage
            .ok_or_else(|| "Select an effect before dragging its handles".to_string())?;
        let original = editor
            .stages
            .get(stage_index)
            .cloned()
            .ok_or_else(|| "The selected effect no longer exists".to_string())?;
        let local_origin = effect_handles::overlay(&original)?
            .handles
            .into_iter()
            .find(|candidate| candidate.id == handle)
            .map(|candidate| candidate.position)
            .ok_or_else(|| "The selected handle does not belong to this effect".to_string())?;
        editor.handle_drag = Some(EffectHandleGesture {
            stage_index,
            original,
            handle,
            local_origin,
        });
        Ok(())
    }

    /// Update from the gesture's immutable starting stage, avoiding cumulative drift.
    pub(super) fn update_effect_handle_drag(
        &mut self,
        page_pointer: kurbo::Point,
        constrain_axis: bool,
    ) -> Result<(), String> {
        let editor = self
            .effect_editor
            .as_mut()
            .ok_or_else(|| "The effect editor is closed".to_string())?;
        let gesture = editor
            .handle_drag
            .as_ref()
            .cloned()
            .ok_or_else(|| "No effect handle gesture is active".to_string())?;
        let local = editor.placement.inverse()?.map_point(page_pointer);
        let proposal = effect_handles::drag(
            &gesture.original,
            gesture.handle,
            local,
            gesture.local_origin,
            EffectDragModifiers { constrain_axis },
        )?;
        let Some(stage) = editor.stages.get_mut(gesture.stage_index) else {
            return Err("The selected effect no longer exists".into());
        };
        if *stage != proposal {
            *stage = proposal;
            editor.mark_changed();
        }
        Ok(())
    }

    pub(super) fn finish_effect_handle_drag(&mut self) {
        if let Some(editor) = &mut self.effect_editor {
            editor.handle_drag = None;
        }
    }

    pub(super) fn effect_handle_drag_active(&self) -> bool {
        self.effect_editor
            .as_ref()
            .is_some_and(|editor| editor.handle_drag.is_some())
    }

    pub(super) fn cancel_effect_handle_drag(&mut self) {
        let Some(editor) = &mut self.effect_editor else {
            return;
        };
        let Some(gesture) = editor.handle_drag.take() else {
            return;
        };
        if let Some(stage) = editor.stages.get_mut(gesture.stage_index) {
            if *stage != gesture.original {
                *stage = gesture.original;
                editor.mark_changed();
            }
        }
    }

    pub(super) fn poll_effect_editor(&mut self, ctx: &egui::Context) {
        if self
            .effect_editor
            .as_ref()
            .is_some_and(|editor| editor.revision != self.revision)
        {
            if let Some(job) = &self.effect_job {
                job.cancel();
            }
            self.effect_editor = None;
            return;
        }
        if let Some(job) = self.effect_job.take() {
            match job.rx.try_recv() {
                Ok(result) => {
                    if let Some(editor) = &mut self.effect_editor {
                        if editor.session_id == job.session_id
                            && editor.revision == job.revision
                            && editor.generation == job.generation
                            && !job.cancel.load(Ordering::Relaxed)
                        {
                            match result {
                                Ok(result) => match editor.adopt_preview(result) {
                                    Ok(()) => {
                                        if let Some(observation) = &job.observation {
                                            observation.milestone("preview_adopted");
                                        }
                                    }
                                    Err(error) => {
                                        editor.reject_result(EffectFailure::Publication(error));
                                        if let Some(observation) = &job.observation {
                                            observation.milestone("preview_rejected");
                                        }
                                    }
                                },
                                Err(error) => {
                                    editor.reject_result(EffectFailure::Calculation(error))
                                }
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.effect_job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(editor) = &mut self.effect_editor {
                        if editor.session_id == job.session_id
                            && editor.revision == job.revision
                            && editor.generation == job.generation
                            && !job.cancel.load(Ordering::Relaxed)
                        {
                            editor.reject_result(EffectFailure::WorkerStopped);
                        }
                    }
                }
            }
        }
        if self.effect_job.is_none() {
            if let Some(editor) = &mut self.effect_editor {
                if editor.needs_update {
                    editor.needs_update = false;
                    let observation = self
                        .automation
                        .as_ref()
                        .map(|_| Arc::new(super::preview_observation::Observation::default()));
                    self.effect_observation = observation.clone();
                    let source = editor.source_path();
                    if let Some(observation) = &observation {
                        observation.milestone("source_snapshot_ready");
                    }
                    let active_stages = if editor.stack_enabled {
                        editor.stages.as_slice()
                    } else {
                        &[]
                    };
                    let chain = match effect_stack::to_chain(active_stages, editor.tolerance_mm) {
                        Ok(chain) => chain,
                        Err(error) => {
                            editor.error = Some(error.into());
                            return;
                        }
                    };
                    let cancel = Arc::new(AtomicBool::new(false));
                    let worker_cancel = Arc::clone(&cancel);
                    let (tx, rx) = mpsc::channel();
                    self.effect_job = Some(EffectJob {
                        observation: observation.clone(),
                        rx,
                        cancel,
                        session_id: editor.session_id,
                        revision: editor.revision,
                        generation: editor.generation,
                    });
                    std::thread::spawn(move || {
                        if let Some(observation) = &observation {
                            observation.milestone("worker_started");
                        }
                        let result = evaluate_for_object(&source, &chain, &worker_cancel);
                        if let Some(observation) = &observation {
                            observation.worker_terminal(match &result {
                                Ok(_) => "success",
                                Err(effects::EffectError::Cancelled) => "cancelled",
                                Err(_) => "error",
                            });
                        }
                        let _ = tx.send(result);
                    });
                }
            }
        }
        if self.effect_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn reveal_effect_presets(&mut self) -> bool {
        let Some(editor) = self.effect_editor.as_mut() else {
            return false;
        };
        editor.preset_state.reveal();
        true
    }

    /// Open the drawn chooser of a new effect over the current draft.
    pub(super) fn reveal_effect_gallery(&mut self) -> bool {
        let Some(editor) = self.effect_editor.as_mut() else {
            return false;
        };
        editor.gallery_open = true;
        true
    }

    /// Add one effect to the draft as its gallery tile does. "envelope" also
    /// applies the "Bulge" preset so that the change is visible.
    pub(super) fn reveal_effect_example(&mut self, kind: &str) -> bool {
        let family = match kind {
            "envelope" => EffectFamily::Curved,
            "simplify" => EffectFamily::Simplify,
            "lattice" => EffectFamily::Lattice,
            "roughen" => EffectFamily::Roughen,
            "knot" => EffectFamily::Knot,
            "mirror" => EffectFamily::Mirror,
            "rotate" => EffectFamily::Rotate,
            "hinge" => EffectFamily::Hinge,
            _ => return false,
        };
        let Some(editor) = self.effect_editor.as_mut() else {
            return false;
        };
        if kind == "knot" {
            // Three overlapping copies give the weave something to cross.
            if editor.add_stage(EffectFamily::Rotate).is_err() {
                return false;
            }
            if let Some(StoredStage {
                frame,
                effect: StoredEffect::Rotate { center, copies, .. },
                ..
            }) = editor.stages.last_mut()
            {
                *center = [frame[0] + frame[2] * 0.5, frame[1] + frame[3] * 0.5];
                *copies = 4;
            }
        }
        if editor.add_stage(family).is_err() {
            return false;
        }
        if kind == "lattice" {
            // Pull two inner controls so that the grid and its effect show.
            if let Some(StoredStage {
                frame,
                effect: StoredEffect::Lattice { points },
                ..
            }) = editor.stages.last_mut()
            {
                points[1][3][1] += frame[3] * 0.4;
                points[2][0][1] -= frame[3] * 0.4;
            }
        }
        if kind == "envelope" {
            let strength = editor.preset_strength;
            if let Some(stage) = editor.stages.last_mut() {
                apply_envelope_preset(stage, EnvelopePreset::Bulge, strength);
            }
        }
        editor.mark_changed();
        true
    }

    pub(super) fn effect_editor_sidebar(&mut self, ctx: &egui::Context) {
        self.poll_effect_editor(ctx);
        let Some(mut editor) = self.effect_editor.take() else {
            return;
        };
        let mut apply = false;
        let mut cancel = !editor.gallery_open && ctx.input(|input| input.key_pressed(Key::Escape));
        let mut changed = false;
        let mut cancel_worker = false;
        let mut create_independent = false;
        let mut preset_event = super::preset_controls::PresetEvent::None;
        let preferences_before = self.preferences.clone();
        let panel_preferences = self.preferences.panels.clone();
        let language = self.preferences.display.language;
        let job_running = self.effect_job.is_some();
        super::ui::side_panel(ctx, &panel_preferences, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &tr(ctx, "effect_editor.title"));
            let capacity_notice = editor.error.as_ref().and_then(|error| {
                matches!(
                    error,
                    EffectFailure::Calculation(effects::EffectError::OutputCapacity { .. })
                        | EffectFailure::Publication(AdoptionError::PathCapacity { .. })
                )
                .then(|| error.summary(ctx))
            });
            if let Some(message) = &capacity_notice {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .show(ui, |ui| {
                    ui.add_space(6.);
                    // Menus, buttons and fields share one height.
                    super::form_controls::compact_fields(ui);
                    // The single preset control leads the panel, as in the other editors.
                    {
                        let mut preset = EffectPresetDraft {
                            version: effect_preset_version(),
                            enabled: editor.stack_enabled,
                            stages: editor.stages.clone(),
                            tolerance_mm: editor.tolerance_mm,
                        };
                        editor
                            .preset_state
                            .set_selector_width(Some(ui.available_width()));
                        preset_event = super::preset_controls::show_preset_controls_with_loader(
                            ui,
                            language,
                            &mut self.preferences,
                            "effects-stack",
                            &mut preset,
                            &mut editor.preset_state,
                            load_effect_preset,
                        );
                        if preset_event == super::preset_controls::PresetEvent::Loaded
                            && (editor.stack_enabled != preset.enabled
                                || editor.stages != preset.stages
                                || editor.tolerance_mm != preset.tolerance_mm)
                        {
                            editor.stack_enabled = preset.enabled;
                            editor.stages = preset.stages;
                            editor.tolerance_mm = preset.tolerance_mm;
                            editor.selected_stage = (!editor.stages.is_empty()).then_some(0);
                            changed = true;
                        }
                        ui.add_space(8.);
                    }
                    changed |= ui
                        .checkbox(
                            &mut editor.stack_enabled,
                            tr(ui.ctx(), "effect_editor.enabled"),
                        )
                        .on_hover_text(tr(ui.ctx(), "effect_editor.enabled_help"))
                        .changed();
                    super::form_controls::section(ui, "effect_editor.sequence");
                    changed |= cards::sequence(ui, &mut editor);
                    ui.add_space(4.);
                    cards::add_button(ui, &mut editor);
                    ui.separator();
                    ui.collapsing(tr(ui.ctx(), "effect_editor.precision"), |ui| {
                        ui.label(tr(ui.ctx(), "effect_editor.precision_help"));
                        changed |= super::form_controls::numeric_row(
                            ui,
                            tr(ui.ctx(), "effect_editor.tolerance"),
                            crate::app::numeric_stepper::DragValue::new(&mut editor.tolerance_mm)
                                .range(0.000_001..=10.0)
                                .speed(0.001)
                                .suffix(" mm")
                                .max_decimals(6),
                        )
                        .changed();
                    });
                    if job_running {
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            ui.label(tr(ui.ctx(), "effect_editor.updating"));
                        });
                    }
                    if let Some(error) = &editor.error {
                        if capacity_notice.is_none() {
                            ui.colored_label(
                                Color32::from_rgb(210, 65, 55),
                                error.summary(ui.ctx()),
                            );
                        }
                        egui::CollapsingHeader::new(tr(ui.ctx(), "effect_editor.details"))
                            .id_salt("effect-failure-details")
                            .show(ui, |ui| {
                                super::form_controls::exact_detail_body(
                                    ui,
                                    "effect-failure-detail-body",
                                    &error.details(),
                                );
                            });
                    }
                    if let Some(result) = &editor.result {
                        egui::CollapsingHeader::new(tr(ui.ctx(), "effect_editor.details"))
                            .id_salt("effect-result-details")
                            .show(ui, |ui| {
                                ui.label(super::localization::text_with(
                                    ui.ctx(),
                                    "effect_editor.error_bound",
                                    &[("value", format!("{:.6}", result.max_error_mm))],
                                ));
                                if !result.diagnostics.is_empty() {
                                    let diagnostics = result
                                        .diagnostics
                                        .iter()
                                        .map(|diagnostic| diagnostic.message.as_str())
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    super::form_controls::exact_detail_body(
                                        ui,
                                        "effect-result-diagnostic-body",
                                        &diagnostics,
                                    );
                                }
                            });
                    }
                    ui.separator();
                    ui.checkbox(
                        &mut editor.show_original,
                        tr(ui.ctx(), "effect_editor.original"),
                    );
                    create_independent = ui
                        .add_enabled(
                            editor.result.is_some() && !job_running && !editor.needs_update,
                            egui::Button::new(tr(ui.ctx(), "effect_editor.independent")),
                        )
                        .on_hover_text(tr(ui.ctx(), "effect_editor.independent_help"))
                        .clicked();
                });
            let can_apply = editor.result.is_some() && !job_running && !editor.needs_update;
            let reason = if job_running || editor.needs_update {
                tr(ctx, "effect_editor.apply_wait")
            } else if let Some(error) = &editor.error {
                error.summary(ctx)
            } else {
                tr(ctx, "effect_editor.apply_empty")
            };
            let buttons = footer.actions_with_reason(ui, can_apply, &reason);
            cancel |= buttons.cancel;
            apply = buttons.apply;
        });
        cancel_worker |= cards::gallery(ctx, &mut editor);
        super::preset_controls::persist_preset_controls(
            &self.preferences_path,
            preferences_before,
            &mut self.preferences,
            preset_event,
            &mut editor.preset_state,
        );
        if changed {
            if let Some(job) = &self.effect_job {
                job.cancel();
            }
            editor.mark_changed();
        } else if cancel_worker {
            if let Some(job) = &self.effect_job {
                job.cancel();
            }
        }
        if cancel {
            if let Some(job) = &self.effect_job {
                job.cancel();
            }
            self.effect_editor = None;
            self.notice = self.effect_notice("effect_editor.notice.cancelled");
        } else if apply {
            self.effect_editor = Some(editor);
            self.apply_effect_editor();
        } else if create_independent {
            self.effect_editor = Some(editor);
            self.create_independent_effect_contour();
        } else {
            self.effect_editor = Some(editor);
        }
    }

    fn create_independent_effect_contour(&mut self) {
        let Some(editor) = self.effect_editor.as_ref() else {
            return;
        };
        if editor.revision != self.revision || editor.needs_update || self.effect_job.is_some() {
            self.notice = self.effect_notice("effect_editor.notice.wait_result");
            return;
        }
        let Some(path) = editor
            .result
            .as_ref()
            .and_then(|result| result.paths.first())
        else {
            self.notice = self.effect_notice("effect_editor.notice.no_complete_path");
            return;
        };
        if let Err(error) = check_path_capacity(path) {
            self.reject_effect_adoption(error);
            return;
        }
        let path = path.clone();
        let before = self.doc.clone();
        let Some(source) = self
            .doc
            .objects
            .iter()
            .find(|object| object.id == editor.object_id)
            .cloned()
        else {
            self.notice = self.effect_notice("effect_editor.notice.source_missing");
            return;
        };
        if source.processing_policy == crate::document::ArtworkProcessingPolicy::ReferenceOnly {
            self.notice = self.effect_notice("effect_editor.notice.reference_only");
            return;
        }
        if self.doc.objects.len() >= crate::document::MAX_DOCUMENT_OBJECTS
            || self.doc.next_id == u64::MAX
        {
            self.notice = self.effect_notice("effect_editor.notice.capacity");
            return;
        }
        let id = self.doc.add(
            &format!("{} contours", source.name),
            Geometry::Rectangle,
            [0.0, 0.0],
            [1.0, 1.0],
        );
        let object = self
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.location = source.location;
        object.processing_assigned = source.processing_assigned;
        object.processing_policy = source.processing_policy;
        object.layer_id = source.layer_id;
        object.color = source.color;
        object.fill = source.fill;
        object.stroke_width_mm = source.stroke_width_mm;
        if let Err(error) = crate::commands::replace_path(object, path) {
            self.doc = before;
            self.geometry_reads.borrow_mut().clear();
            self.fail_notice("effect_editor.notice.publish_failed", error);
            return;
        }
        object.placement = editor.placement;
        if self.commit_change(before) {
            self.select_single(Some(id));
            self.notice = self.effect_notice("effect_editor.notice.independent_created");
        }
    }

    fn apply_effect_editor(&mut self) {
        let Some(editor) = self.effect_editor.as_ref() else {
            return;
        };
        if editor.revision != self.revision {
            self.effect_editor = None;
            self.notice = self.effect_notice("effect_editor.notice.stale");
            return;
        }
        if editor.needs_update || self.effect_job.is_some() {
            self.notice = self.effect_notice("effect_editor.notice.wait_preview");
            return;
        }
        let Some(result) = editor.result.as_ref() else {
            self.notice = self.effect_notice("effect_editor.notice.wait_preview");
            return;
        };
        let Some(path) = result.paths.first() else {
            self.notice = self.effect_notice("effect_editor.notice.no_complete_path");
            return;
        };
        if !self
            .doc
            .objects
            .iter()
            .any(|object| object.id == editor.object_id)
        {
            self.effect_editor = None;
            self.notice = self.effect_notice("effect_editor.notice.source_missing");
            return;
        }
        self.observe_effect_milestone("apply_started");
        if let Err(error) = check_path_capacity(path) {
            self.reject_effect_adoption(error);
            return;
        }
        let definition = EffectSource {
            source_geometry: editor.source_geometry.clone(),
            source_origin: editor.source_origin,
            source_size: editor.source_size,
            source_text: editor.source_text.clone(),
            source_content: editor.source_content.clone(),
            stages: editor.stages.clone(),
            tolerance_mm: editor.tolerance_mm,
            enabled: editor.stack_enabled,
        };
        let proposal = match crate::commands::effects::adopt(
            &self.doc,
            editor.object_id,
            definition,
            path.clone(),
            &AtomicBool::new(false),
        ) {
            Ok(proposal) => proposal,
            Err(error) => {
                self.reject_effect_adoption(error);
                return;
            }
        };
        self.observe_effect_milestone("apply_validated");
        let before = std::mem::replace(&mut self.doc, proposal.document);
        self.effect_editor = None;
        if self.commit_change(before) {
            self.observe_effect_milestone("apply_committed");
            self.notice = self.effect_notice("effect_editor.notice.applied");
        }
    }

    fn reject_effect_adoption(&mut self, error: AdoptionError) {
        self.fail_notice(effect_adoption_notice(&error), error.to_string());
        if let Some(editor) = &mut self.effect_editor {
            editor.reject_result(EffectFailure::Publication(error));
        }
    }
}

fn stage_ui(ui: &mut egui::Ui, stage: &mut StoredStage, preset_strength: &mut f64) -> bool {
    let mut changed = false;
    let mut preset_to_apply = None;
    let decimals = super::ui::decimal_places(ui.ctx());
    match &mut stage.effect {
        StoredEffect::Affine { coefficients } => {
            ui.push_id("effect-affine", |ui| {
                for (label, value) in [
                    tr(ui.ctx(), "effect_editor.scale_x"),
                    tr(ui.ctx(), "effect_editor.shear_y"),
                    tr(ui.ctx(), "effect_editor.shear_x"),
                    tr(ui.ctx(), "effect_editor.scale_y"),
                    tr(ui.ctx(), "effect_editor.move_x"),
                    tr(ui.ctx(), "effect_editor.move_y"),
                ]
                .into_iter()
                .zip(coefficients.iter_mut())
                {
                    changed |= super::form_controls::numeric_row(
                        ui,
                        label,
                        crate::app::numeric_stepper::DragValue::new(value)
                            .speed(0.01)
                            .max_decimals(6),
                    )
                    .changed();
                }
            });
        }
        StoredEffect::Perspective { corners } | StoredEffect::Envelope { corners } => {
            ui.push_id("effect-corners", |ui| {
                for (key, corner) in [
                    "effect_editor.corner_bottom_left",
                    "effect_editor.corner_bottom_right",
                    "effect_editor.corner_top_right",
                    "effect_editor.corner_top_left",
                ]
                .into_iter()
                .zip(corners.iter_mut())
                {
                    changed |= point_row(ui, tr(ui.ctx(), key), corner, decimals);
                }
            });
        }
        StoredEffect::CurvedEnvelope { boundaries } => {
            egui::CollapsingHeader::new(tr(ui.ctx(), "effect_editor.boundary")).show(ui, |ui| {
                for (index, boundary) in boundaries.iter_mut().enumerate() {
                    ui.label(
                        &[
                            tr(ui.ctx(), "effect_editor.bottom"),
                            tr(ui.ctx(), "effect_editor.right"),
                            tr(ui.ctx(), "effect_editor.top"),
                            tr(ui.ctx(), "effect_editor.left"),
                        ][index],
                    );
                    changed |= points_ui(ui, ("effect-boundary", index), boundary);
                }
            });
        }
        StoredEffect::CircularBend {
            center,
            radius_mm,
            start_radians,
            sweep_radians,
            baseline_mm,
            offset_mm,
            reverse,
            fit,
        } => {
            ui.push_id("effect-bend", |ui| {
                let [center_x, center_y] = center;
                for (label, value) in [
                    ("effect_editor.center_x", center_x),
                    ("effect_editor.center_y", center_y),
                    ("effect_editor.radius", radius_mm),
                ] {
                    changed |= length_row(ui, label, value, decimals);
                }
                for (label, value) in [
                    ("effect_editor.start_angle", start_radians),
                    ("effect_editor.sweep_angle", sweep_radians),
                ] {
                    changed |= angle_row(ui, label, value);
                }
                for (label, value) in [
                    ("effect_editor.baseline", baseline_mm),
                    ("effect_editor.offset", offset_mm),
                ] {
                    changed |= length_row(ui, label, value, decimals);
                }
            });
            changed |= ui
                .checkbox(reverse, tr(ui.ctx(), "effect_editor.reverse"))
                .changed();
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .radio_value(
                        fit,
                        StoredBendFit::PreserveLength,
                        tr(ui.ctx(), "effect_editor.preserve"),
                    )
                    .changed();
                changed |= ui
                    .radio_value(
                        fit,
                        StoredBendFit::StretchToGuide,
                        tr(ui.ctx(), "effect_editor.stretch_arc"),
                    )
                    .changed();
            });
        }
        StoredEffect::GuideBend {
            guide,
            baseline_mm,
            offset_mm,
            reverse,
            fit,
        } => {
            super::form_controls::section(ui, "effect_editor.guide");
            egui::ScrollArea::vertical()
                .id_salt("effect-guide-controls")
                .max_height(180.0)
                .show_rows(
                    ui,
                    super::form_controls::FIELD_HEIGHT,
                    guide.len() * 4,
                    |ui, rows| {
                        for row in rows {
                            let segment = row / 4;
                            let control = row % 4;
                            changed |= point_row(
                                ui,
                                format!("{}:{}", segment + 1, control + 1),
                                &mut guide[segment][control],
                                decimals,
                            );
                        }
                    },
                );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button(tr(ui.ctx(), "effect_editor.add_span"))
                    .clicked()
                {
                    if let Some(last) = guide.last().copied() {
                        let tangent = [last[3][0] - last[2][0], last[3][1] - last[2][1]];
                        guide.push([
                            last[3],
                            [last[3][0] + tangent[0], last[3][1] + tangent[1]],
                            [last[3][0] + tangent[0] * 2.0, last[3][1] + tangent[1] * 2.0],
                            [last[3][0] + tangent[0] * 3.0, last[3][1] + tangent[1] * 3.0],
                        ]);
                        changed = true;
                    }
                }
                if ui
                    .add_enabled(
                        guide.len() > 1,
                        egui::Button::new(tr(ui.ctx(), "effect_editor.remove_span")),
                    )
                    .clicked()
                {
                    guide.pop();
                    changed = true;
                }
            });
            ui.push_id("effect-guide-bend", |ui| {
                for (label, value) in [
                    (tr(ui.ctx(), "effect_editor.baseline"), baseline_mm),
                    (tr(ui.ctx(), "effect_editor.offset"), offset_mm),
                ] {
                    changed |= super::form_controls::numeric_row(
                        ui,
                        label,
                        crate::app::numeric_stepper::DragValue::new(value)
                            .speed(0.1)
                            .suffix(" mm")
                            .fixed_decimals(decimals),
                    )
                    .changed();
                }
            });
            changed |= ui
                .checkbox(reverse, tr(ui.ctx(), "effect_editor.reverse_guide"))
                .changed();
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .radio_value(
                        fit,
                        StoredBendFit::PreserveLength,
                        tr(ui.ctx(), "effect_editor.preserve"),
                    )
                    .changed();
                changed |= ui
                    .radio_value(
                        fit,
                        StoredBendFit::StretchToGuide,
                        tr(ui.ctx(), "effect_editor.stretch_guide"),
                    )
                    .changed();
            });
            ui.small(tr(ui.ctx(), "effect_editor.guide_help"));
        }
        StoredEffect::Simplify {
            tolerance_mm,
            corner_degrees,
        } => {
            changed |= super::form_controls::numeric_row(
                ui,
                tr(ui.ctx(), "effect_editor.simplify_tolerance"),
                crate::app::numeric_stepper::DragValue::new(tolerance_mm)
                    .speed(0.01)
                    .range(0.001..=100.0)
                    .suffix(" mm")
                    .max_decimals(3),
            )
            .changed();
            changed |= super::form_controls::numeric_row(
                ui,
                tr(ui.ctx(), "effect_editor.simplify_corner"),
                crate::app::numeric_stepper::DragValue::new(corner_degrees)
                    .speed(1.0)
                    .range(0.0..=180.0)
                    .suffix("°")
                    .max_decimals(1),
            )
            .changed();
            super::form_controls::note(ui, tr(ui.ctx(), "effect_editor.simplify_help"));
        }
        StoredEffect::Mirror {
            origin,
            angle_degrees,
            keep_original,
        } => {
            super::form_controls::note(ui, tr(ui.ctx(), "effect_editor.mirror_help"));
            ui.push_id("effect-mirror", |ui| {
                changed |= point_row(
                    ui,
                    tr(ui.ctx(), "effect_editor.mirror_origin"),
                    origin,
                    decimals,
                );
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr(ui.ctx(), "effect_editor.mirror_angle"),
                    crate::app::numeric_stepper::DragValue::new(angle_degrees)
                        .speed(0.5)
                        .suffix("°")
                        .max_decimals(4),
                )
                .changed();
            });
            changed |= ui
                .checkbox(keep_original, tr(ui.ctx(), "effect_editor.mirror_keep"))
                .changed();
        }
        StoredEffect::Rotate {
            center,
            copies,
            step_degrees,
            full_circle,
            mirror_alternate,
        } => {
            ui.push_id("effect-rotate", |ui| {
                changed |= point_row(
                    ui,
                    tr(ui.ctx(), "effect_editor.rotate_center"),
                    center,
                    decimals,
                );
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr(ui.ctx(), "effect_editor.rotate_copies"),
                    crate::app::numeric_stepper::DragValue::new(copies)
                        .speed(0.1)
                        .range(2..=crate::effects::operators::symmetry::MAX_COPIES),
                )
                .changed();
                changed |= ui
                    .checkbox(full_circle, tr(ui.ctx(), "effect_editor.rotate_full"))
                    .changed();
                if !*full_circle {
                    changed |= super::form_controls::numeric_row(
                        ui,
                        tr(ui.ctx(), "effect_editor.rotate_step"),
                        crate::app::numeric_stepper::DragValue::new(step_degrees)
                            .speed(0.5)
                            .suffix("°")
                            .max_decimals(4),
                    )
                    .changed();
                }
            });
            changed |= ui
                .checkbox(
                    mirror_alternate,
                    tr(ui.ctx(), "effect_editor.rotate_mirror"),
                )
                .changed();
        }
        StoredEffect::Hinge {
            cut_mm,
            bridge_mm,
            spacing_mm,
            angle_degrees,
            keep_outline,
        } => {
            for (key, value, range) in [
                ("effect_editor.hinge_cut", cut_mm, 0.2..=10_000.0),
                ("effect_editor.hinge_bridge", bridge_mm, 0.2..=1000.0),
                ("effect_editor.hinge_spacing", spacing_mm, 0.2..=1000.0),
            ] {
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr(ui.ctx(), key),
                    crate::app::numeric_stepper::DragValue::new(value)
                        .speed(0.1)
                        .range(range)
                        .suffix(" mm")
                        .max_decimals(3),
                )
                .changed();
            }
            changed |= super::form_controls::numeric_row(
                ui,
                tr(ui.ctx(), "effect_editor.hinge_angle"),
                crate::app::numeric_stepper::DragValue::new(angle_degrees)
                    .speed(0.5)
                    .suffix("°")
                    .max_decimals(4),
            )
            .changed();
            changed |= ui
                .checkbox(keep_outline, tr(ui.ctx(), "effect_editor.hinge_outline"))
                .changed();
            super::form_controls::note(ui, tr(ui.ctx(), "effect_editor.hinge_help"));
        }
        StoredEffect::Knot { gap_mm, swap } => {
            changed |= super::form_controls::numeric_row(
                ui,
                tr(ui.ctx(), "effect_editor.knot_gap"),
                crate::app::numeric_stepper::DragValue::new(gap_mm)
                    .speed(0.05)
                    .range(0.01..=1000.0)
                    .suffix(" mm")
                    .max_decimals(3),
            )
            .changed();
            changed |= ui
                .checkbox(swap, tr(ui.ctx(), "effect_editor.knot_swap"))
                .changed();
            super::form_controls::note(ui, tr(ui.ctx(), "effect_editor.knot_help"));
        }
        StoredEffect::Lattice { points } => {
            super::form_controls::note(ui, tr(ui.ctx(), "effect_editor.lattice_help"));
            egui::CollapsingHeader::new(tr(ui.ctx(), "effect_editor.lattice_points")).show(
                ui,
                |ui| {
                    for (column, controls) in points.iter_mut().enumerate() {
                        for (row, point) in controls.iter_mut().enumerate() {
                            ui.push_id(("effect-lattice", column, row), |ui| {
                                changed |= point_row(
                                    ui,
                                    format!("{}:{}", column + 1, row + 1),
                                    point,
                                    decimals,
                                );
                            });
                        }
                    }
                },
            );
        }
        StoredEffect::Roughen {
            amplitude_mm,
            segment_mm,
            seed,
            smooth,
        } => {
            for (key, value, range) in [
                (
                    "effect_editor.roughen_amplitude",
                    amplitude_mm,
                    0.001..=1000.0,
                ),
                ("effect_editor.roughen_step", segment_mm, 0.01..=10_000.0),
            ] {
                changed |= super::form_controls::numeric_row(
                    ui,
                    tr(ui.ctx(), key),
                    crate::app::numeric_stepper::DragValue::new(value)
                        .speed(0.05)
                        .range(range)
                        .suffix(" mm")
                        .max_decimals(3),
                )
                .changed();
            }
            changed |= super::form_controls::numeric_row(
                ui,
                tr(ui.ctx(), "effect_editor.roughen_seed"),
                crate::app::numeric_stepper::DragValue::new(seed).speed(1.0),
            )
            .changed();
            changed |= ui
                .checkbox(smooth, tr(ui.ctx(), "effect_editor.roughen_smooth"))
                .changed();
        }
    }
    if stage.effect.is_operator() {
        return changed;
    }
    if matches!(
        stage.effect,
        StoredEffect::Perspective { .. }
            | StoredEffect::Envelope { .. }
            | StoredEffect::CurvedEnvelope { .. }
    ) {
        super::form_controls::numeric_row(
            ui,
            tr(ui.ctx(), "effect_editor.shape_amount"),
            crate::app::numeric_stepper::DragValue::new(preset_strength)
                .range(-1.0..=1.0)
                .speed(0.01),
        )
        .on_hover_text(tr(ui.ctx(), "effect_editor.shape_amount_help"));
        ui.menu_button(tr(ui.ctx(), "effect_editor.envelope_shape"), |ui| {
            ui.label(tr(ui.ctx(), "effect_editor.shape_conversion_help"));
            ui.separator();
            for (label, preset) in [
                (tr(ui.ctx(), "effect_editor.arc"), EnvelopePreset::Arc),
                (tr(ui.ctx(), "effect_editor.wave"), EnvelopePreset::Wave),
                (tr(ui.ctx(), "effect_editor.bulge"), EnvelopePreset::Bulge),
                (
                    tr(ui.ctx(), "effect_editor.arch_top"),
                    EnvelopePreset::ArchTop,
                ),
                (tr(ui.ctx(), "effect_editor.pinch"), EnvelopePreset::Pinch),
                (tr(ui.ctx(), "effect_editor.fan"), EnvelopePreset::Fan),
            ] {
                if ui.small_button(label).clicked() {
                    preset_to_apply = Some(preset);
                    ui.close_menu();
                }
            }
        });
    }
    changed |= ui
        .checkbox(
            &mut stage.fit_input,
            tr(ui.ctx(), "effect_editor.fit_input"),
        )
        .on_hover_text(tr(ui.ctx(), "effect_editor.fit_help"))
        .changed();
    egui::CollapsingHeader::new(tr(ui.ctx(), "effect_editor.source_frame"))
        .id_salt("effect-source-frame")
        .show(ui, |ui| {
            ui.push_id("effect-frame", |ui| {
                for (label, value) in [
                    tr(ui.ctx(), "effect_editor.frame_x"),
                    tr(ui.ctx(), "effect_editor.frame_y"),
                    tr(ui.ctx(), "effect_editor.frame_width"),
                    tr(ui.ctx(), "effect_editor.frame_height"),
                ]
                .into_iter()
                .zip(stage.frame.iter_mut())
                {
                    changed |= super::form_controls::numeric_row(
                        ui,
                        label,
                        crate::app::numeric_stepper::DragValue::new(value)
                            .speed(0.1)
                            .suffix(" mm")
                            .fixed_decimals(decimals),
                    )
                    .changed();
                }
            });
        });
    if let Some(preset) = preset_to_apply {
        apply_envelope_preset(stage, preset, *preset_strength);
        changed = true;
    }
    changed
}

fn length_row(ui: &mut egui::Ui, key: &str, millimetres: &mut f64, decimals: usize) -> bool {
    super::form_controls::numeric_row(
        ui,
        tr(ui.ctx(), key),
        crate::app::numeric_stepper::DragValue::new(millimetres)
            .speed(0.1)
            .suffix(" mm")
            .fixed_decimals(decimals),
    )
    .changed()
}

/// Angles read in degrees; radians are written back only after an edit.
fn angle_row(ui: &mut egui::Ui, key: &str, radians: &mut f64) -> bool {
    let mut degrees = radians.to_degrees();
    let changed = super::form_controls::numeric_row(
        ui,
        tr(ui.ctx(), key),
        crate::app::numeric_stepper::DragValue::new(&mut degrees)
            .speed(0.5)
            .suffix("°")
            .max_decimals(4),
    )
    .changed();
    if changed {
        *radians = degrees.to_radians();
    }
    changed
}

fn reset_effect(stage: &StoredStage) -> Result<StoredEffect, String> {
    match stage.effect {
        StoredEffect::Affine { .. } => Ok(StoredEffect::identity_affine()),
        StoredEffect::Perspective { .. } => StoredEffect::identity_perspective(stage.frame),
        StoredEffect::Envelope { .. } => StoredEffect::identity_envelope(stage.frame),
        StoredEffect::CurvedEnvelope { .. } => StoredEffect::identity_curved(stage.frame),
        StoredEffect::CircularBend { .. } => StoredEffect::default_bend(stage.frame),
        StoredEffect::GuideBend { .. } => StoredEffect::default_guide_bend(stage.frame),
        StoredEffect::Simplify { .. } => Ok(StoredEffect::default_simplify()),
        StoredEffect::Lattice { .. } => StoredEffect::identity_lattice(stage.frame),
        StoredEffect::Roughen { .. } => Ok(StoredEffect::default_roughen(stage.frame)),
        StoredEffect::Knot { .. } => Ok(StoredEffect::default_knot()),
        StoredEffect::Mirror { .. } => Ok(StoredEffect::default_mirror(stage.frame)),
        StoredEffect::Rotate { .. } => Ok(StoredEffect::default_rotate(stage.frame)),
        StoredEffect::Hinge { .. } => Ok(StoredEffect::default_hinge()),
    }
}

fn point_row(ui: &mut egui::Ui, label: String, point: &mut [f64; 2], decimals: usize) -> bool {
    let label_width = (ui.available_width() * 0.30).clamp(28., 100.);
    let field_width =
        ((ui.available_width() - label_width - 2. * ui.spacing().item_spacing.x) * 0.5).max(1.);
    ui.horizontal_top(|ui| {
        super::form_controls::label_cell(ui, label, label_width);
        let x = super::form_controls::numeric_field(
            ui,
            crate::app::numeric_stepper::DragValue::new(&mut point[0])
                .speed(0.1)
                .prefix("X ")
                .suffix(" mm")
                .fixed_decimals(decimals),
            field_width,
        )
        .changed();
        let y = super::form_controls::numeric_field(
            ui,
            crate::app::numeric_stepper::DragValue::new(&mut point[1])
                .speed(0.1)
                .prefix("Y ")
                .suffix(" mm")
                .fixed_decimals(decimals),
            field_width,
        )
        .changed();
        x || y
    })
    .inner
}

fn points_ui(ui: &mut egui::Ui, id: impl std::hash::Hash, points: &mut [[f64; 2]]) -> bool {
    let decimals = super::ui::decimal_places(ui.ctx());
    ui.push_id(id, |ui| {
        let mut changed = false;
        for (index, point) in points.iter_mut().enumerate() {
            changed |= point_row(ui, (index + 1).to_string(), point, decimals);
        }
        changed
    })
    .inner
}

fn apply_envelope_preset(stage: &mut StoredStage, preset: EnvelopePreset, strength: f64) {
    let frame = crate::effects::Frame::new(
        stage.frame[0],
        stage.frame[1],
        stage.frame[2],
        stage.frame[3],
    )
    .expect("validated stage has a valid frame");
    let Ok(effect) = effects::envelope_preset(frame, preset, strength) else {
        return;
    };
    stage.effect = match effect {
        crate::effects::Effect::Perspective { corners } => StoredEffect::Perspective {
            corners: corners.map(|point| [point.x, point.y]),
        },
        crate::effects::Effect::CurvedEnvelope { boundaries } => StoredEffect::CurvedEnvelope {
            boundaries: boundaries
                .map(|boundary| boundary.controls.map(|point| [point.x, point.y])),
        },
        _ => unreachable!("envelope presets only return perspective or curved maps"),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ArtworkProcessingPolicy, ImportedFormat, ImportedSource};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn effect_presets_admit_legacy_exactly_and_reject_invalid_records_without_rewriting() {
        let stage = StoredStage {
            id: "stage-1".into(),
            enabled: false,
            frame: [0.0, 0.0, 40.0, 25.0],
            fit_input: false,
            effect: StoredEffect::identity_affine(),
        };
        let valid = EffectPresetDraft {
            version: 1,
            enabled: true,
            stages: vec![stage],
            tolerance_mm: 0.0123456789,
        };
        let mut preferences = Preferences::default();
        let mut legacy = serde_json::to_value(&valid).unwrap();
        legacy.as_object_mut().unwrap().remove("version");
        preferences
            .save_preset("effects-stack", "Legacy", &legacy)
            .unwrap();
        let before = preferences.clone();
        assert_eq!(
            load_effect_preset(&preferences, "effects-stack", "Legacy").unwrap(),
            valid
        );
        assert_eq!(preferences, before);
        let value = serde_json::to_value(&valid).unwrap();
        let mut invalid = Vec::new();
        for version in [0, 2, 999] {
            let mut v = value.clone();
            v["version"] = version.into();
            invalid.push(v);
        }
        let mut unknown = value.clone();
        unknown["unexpected"] = true.into();
        invalid.push(unknown);
        for tolerance in [0.0, -1.0, 0.0000001, 10.1] {
            let mut v = value.clone();
            v["tolerance_mm"] = tolerance.into();
            invalid.push(v);
        }
        let mut disabled_invalid = value.clone();
        disabled_invalid["stages"][0]["frame"] = serde_json::json!([0.0, 0.0, -1.0, 25.0]);
        invalid.push(disabled_invalid);
        let mut duplicate = value.clone();
        duplicate["stages"]
            .as_array_mut()
            .unwrap()
            .push(value["stages"][0].clone());
        invalid.push(duplicate);
        let mut excessive = value.clone();
        excessive["stages"] = serde_json::Value::Array(vec![
            value["stages"][0].clone();
            effect_stack::MAX_EFFECT_STAGES + 1
        ]);
        invalid.push(excessive);
        for (index, record) in invalid.into_iter().enumerate() {
            let name = format!("Invalid-{index}");
            preferences
                .save_preset("effects-stack", &name, &record)
                .unwrap();
            let snapshot = preferences.clone();
            assert!(
                load_effect_preset(&preferences, "effects-stack", &name).is_err(),
                "{name}"
            );
            assert_eq!(preferences, snapshot);
        }
        assert_eq!(serde_json::to_value(&valid).unwrap()["version"], 1);
    }

    fn studio() -> (Studio, u64) {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Source", Geometry::Rectangle, [10.0, 20.0], [40.0, 25.0]);
        studio.saved = studio.doc.clone();
        studio.select_single(Some(id));
        (studio, id)
    }

    #[test]
    fn leading_preset_control_loads_a_saved_stack_without_publishing() {
        let ctx = egui::Context::default();
        let (mut app, _) = studio();
        // Keep this test's preference writes out of the shared settings file.
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("preferences.json");
        app.open_effect_editor();
        let editor = app.effect_editor.as_ref().unwrap();
        let saved = EffectPresetDraft {
            version: effect_preset_version(),
            enabled: !editor.stack_enabled,
            stages: editor.stages.clone(),
            tolerance_mm: editor.tolerance_mm,
        };
        let expected = saved.enabled;
        app.preferences
            .save_preset("effects-stack", "Saved", &saved)
            .unwrap();
        crate::app::preset_controls::assert_file_round_trip(
            &app.preferences,
            "effects-stack",
            load_effect_preset,
        );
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
                |ctx| app.effect_editor_sidebar(ctx),
            )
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
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let (_, opener): (egui::Id, egui::Rect) = ctx
            .data(|data| data.get_temp(egui::Id::new(("preset-menu-test", "effects-stack"))))
            .expect("the panel shows the single preset control");
        assert!(opener.top() < 90. && opener.width() > 150., "{opener:?}");
        click(&mut app, opener.center());
        let mut output = frame(&mut app, vec![]);
        for _ in 0..3 {
            output = frame(&mut app, vec![]);
        }
        let name = output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if text.galley.text() == "Saved" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .next_back()
            .expect("the saved preset is listed");
        click(&mut app, name);
        frame(&mut app, vec![]);
        assert_eq!(app.effect_editor.as_ref().unwrap().stack_enabled, expected);
        assert_eq!(app.doc, document);
    }

    #[test]
    fn effect_diagnostics_follow_real_worker_adoption_without_mutating_document_244() {
        let (mut studio, _) = studio();
        let before = studio.doc.clone();
        studio.automation = Some(std::path::PathBuf::from("unused-observer-path"));
        studio.open_effect_editor();
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while studio.effect_editor.as_ref().unwrap().result.is_none() {
            studio.poll_effect_editor(&ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "worker failed to complete"
            );
            std::thread::yield_now();
        }
        studio.effect_preview_submitted();
        let receipt = studio.effect_observation_snapshot();
        assert_eq!(receipt["result_ready"], true);
        assert_eq!(receipt["timing"]["worker_outcome"], "success");
        let milestones = &receipt["timing"]["milestones_ms"];
        let mut previous = 0.;
        for key in [
            "source_snapshot_ready",
            "worker_started",
            "preview_adopted",
            "canvas_submission",
        ] {
            let time = milestones[key].as_f64().unwrap();
            assert!(time >= previous, "milestones out of order: {receipt}");
            previous = time;
        }
        assert_eq!(studio.doc, before);
        assert!(!studio.dirty());
        assert!(studio.history.undo.is_empty());

        studio.apply_effect_editor();
        assert_eq!(studio.history.undo.len(), 1);
        let receipt = studio.effect_observation_snapshot();
        for key in ["apply_started", "apply_validated", "apply_committed"] {
            let time = receipt["timing"]["milestones_ms"][key].as_f64().unwrap();
            assert!(time >= previous, "milestones out of order: {receipt}");
            previous = time;
        }
    }

    #[test]
    fn all_draft_dismissal_routes_cancel_worker_and_reject_late_output_244() {
        for route in ["escape", "tool", "editor"] {
            let (mut studio, _) = studio();
            let before = studio.doc.clone();
            studio.open_effect_editor();
            let editor = studio.effect_editor.as_ref().unwrap();
            let chain = effect_stack::to_chain(&editor.stages, editor.tolerance_mm).unwrap();
            let late_result =
                effects::evaluate(&[editor.source_path()], &chain, &AtomicBool::new(false))
                    .unwrap();
            let observation = Arc::new(super::super::preview_observation::Observation::default());
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            studio.effect_job = Some(EffectJob {
                observation: Some(observation.clone()),
                rx,
                cancel: cancel.clone(),
                session_id: editor.session_id,
                revision: editor.revision,
                generation: editor.generation,
            });
            match route {
                "escape" => {
                    let ctx = egui::Context::default();
                    let _ = ctx.run(
                        egui::RawInput {
                            events: vec![egui::Event::Key {
                                key: Key::Escape,
                                physical_key: Some(Key::Escape),
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            }],
                            ..Default::default()
                        },
                        |ctx| studio.shortcuts(ctx),
                    );
                }
                "tool" => studio.activate_tool(Tool::Pan),
                _ => studio.begin_editor(EditorKind::Move),
            }
            assert!(
                cancel.load(Ordering::Relaxed),
                "route {route} did not signal cancellation"
            );
            assert!(observation.snapshot("cancelled")["cancel_requested_ms"].is_number());
            assert!(studio.effect_editor.is_none());
            assert!(
                studio.effect_job.is_some(),
                "receiver must remain drainable"
            );
            tx.send(Ok(late_result)).unwrap();
            studio.poll_effect_editor(&egui::Context::default());
            assert!(studio.effect_job.is_none());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
            assert!(!studio.dirty());
        }
    }

    #[test]
    fn effect_diagnostics_do_not_allocate_in_ordinary_sessions_244() {
        let (mut studio, _) = studio();
        assert!(studio.automation.is_none());
        studio.open_effect_editor();
        studio.poll_effect_editor(&egui::Context::default());
        assert!(studio.effect_observation.is_none());
        let job = studio.effect_job.take().unwrap();
        assert!(job.observation.is_none());
        job.cancel();
        assert!(job.cancel.load(Ordering::Relaxed));
        assert!(studio.effect_observation_snapshot()["timing"].is_null());
    }

    #[test]
    fn invalid_effect_selection_uses_the_selected_ui_language() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.preferences.display.language = crate::preferences::LanguagePreference::Italian;

        studio.open_effect_editor();

        assert!(studio.effect_editor.is_none());
        assert_eq!(
            studio.notice,
            "Seleziona un solo oggetto vettoriale per modificarne gli effetti."
        );
    }

    #[test]
    fn invalid_effect_publication_has_bilingual_recovery_and_rolls_back() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "The change could not be applied.",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile applicare la modifica.",
            ),
        ] {
            let (mut studio, _) = studio();
            studio.preferences.display.language = language;
            studio.open_effect_editor();
            let editor = studio.effect_editor.as_mut().unwrap();
            let mut invalid = BezPath::new();
            invalid.move_to((f64::NAN, 0.0));
            editor.result = Some(EffectProposal {
                paths: vec![invalid],
                bounds: kurbo::Rect::ZERO,
                max_error_mm: 0.0,
                diagnostics: vec![],
            });
            editor.needs_update = false;
            let stages = editor.stages.clone();
            let before = studio.doc.clone();

            studio.apply_effect_editor();

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
            let editor = studio.effect_editor.as_ref().unwrap();
            assert_eq!(editor.stages, stages);
            assert!(editor.result.is_none());
            assert!(matches!(editor.error, Some(EffectFailure::Publication(_))));
        }
    }

    #[test]
    fn oversized_evaluated_path_keeps_the_draft_and_a_corrected_result_can_publish() {
        use crate::document::MAX_PATH_OPERATIONS;
        let (mut studio, _) = studio();
        studio.open_effect_editor();
        finish_preview(&mut studio);
        let before = studio.doc.clone();
        let editor = studio.effect_editor.as_ref().unwrap();
        let stages = editor.stages.clone();
        let definition = crate::commands::effects::definition(&before.objects[0]).unwrap();
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        for i in 1..MAX_PATH_OPERATIONS {
            path.line_to((i as f64, 0.0));
        }
        let chain = effect_stack::to_chain(&[], 0.01).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(evaluate_for_object(&path, &chain, &cancel).is_ok());
        assert!(check_path_capacity(&path).is_ok());
        path.line_to((MAX_PATH_OPERATIONS as f64, 1.0));
        assert!(matches!(
            evaluate_for_object(&path, &chain, &cancel),
            Err(effects::EffectError::OutputCapacity { maximum }) if maximum == MAX_PATH_OPERATIONS
        ));
        assert!(matches!(
            crate::commands::effects::adopt(
                &before,
                before.objects[0].id,
                definition,
                path.clone(),
                &AtomicBool::new(false),
            ),
            Err(AdoptionError::PathCapacity { operations, maximum })
                if operations == maximum + 1 && maximum == MAX_PATH_OPERATIONS
        ));

        let (tx, rx) = mpsc::channel();
        studio.effect_job = Some(EffectJob {
            observation: None,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            session_id: editor.session_id,
            revision: editor.revision,
            generation: editor.generation,
        });
        tx.send(Ok(EffectProposal {
            bounds: path.bounding_box(),
            paths: vec![path],
            max_error_mm: 0.005,
            diagnostics: vec![],
        }))
        .unwrap();
        let ctx = egui::Context::default();
        studio.poll_effect_editor(&ctx);
        let editor = studio.effect_editor.as_mut().unwrap();
        assert_eq!(editor.stages, stages);
        assert!(editor.result.is_none() && editor.preview_paths.is_empty());
        assert!(matches!(
            editor.error,
            Some(EffectFailure::Publication(
                AdoptionError::PathCapacity { .. }
            ))
        ));
        let failure = editor.error.as_ref().unwrap();
        for locale in [
            super::super::localization::UiLocale::Italian,
            super::super::localization::UiLocale::English,
        ] {
            super::super::localization::set_locale(&ctx, locale);
            let summary = failure.summary(&ctx);
            assert!(summary.contains(&(MAX_PATH_OPERATIONS + 1).to_string()));
            assert!(summary.contains(&MAX_PATH_OPERATIONS.to_string()));
            assert!(!summary.contains("{maximum}"));
        }
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        editor.mark_changed();
        finish_preview(&mut studio);
        studio.apply_effect_editor();
        assert_eq!(studio.history.undo.len(), 1);
        assert!(studio.effect_editor.is_none());
    }

    #[test]
    fn all_parameter_families_render_without_rounding_or_expanding_the_panel() {
        use super::super::localization::{set_locale, UiLocale};
        let frame = [10.123456789, 20.234567891, 40.345678912, 25.456789123];
        let families = [
            StoredEffect::identity_affine(),
            StoredEffect::identity_perspective(frame).unwrap(),
            StoredEffect::identity_envelope(frame).unwrap(),
            StoredEffect::identity_curved(frame).unwrap(),
            StoredEffect::default_bend(frame).unwrap(),
            StoredEffect::default_guide_bend(frame).unwrap(),
        ];
        for locale in [UiLocale::English, UiLocale::Italian] {
            for (index, effect) in families.iter().enumerate() {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                super::super::typography::configure(&ctx);
                set_locale(&ctx, locale);
                let mut stage = StoredStage {
                    id: "sample".into(),
                    enabled: true,
                    frame,
                    fit_input: false,
                    effect: effect.clone(),
                };
                let exact = stage.clone();
                let mut strength = 0.23456789;
                // Exercise the expanded coordinate editors as well as the ordinary view.
                ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
                for _ in 0..4 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::SidePanel::right("parameters").exact_width(320.).show(
                                ctx,
                                |ui| {
                                    let right = ui.max_rect().right();
                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        assert!(!stage_ui(ui, &mut stage, &mut strength));
                                        assert!(
                                            ui.min_rect().right() <= right + 0.5,
                                            "{locale:?} family {index}: {:?} exceeds {right}",
                                            ui.min_rect()
                                        );
                                    });
                                },
                            );
                        },
                    );
                }
                assert_eq!(stage, exact);
                assert_eq!(strength, 0.23456789);
            }
        }
    }

    #[test]
    fn every_effect_failure_has_localized_recovery_and_exact_details() {
        use super::super::localization::{set_locale, UiLocale};
        use effects::EffectError as E;
        let failures = [
            E::EmptyInput,
            E::InvalidPath {
                path: 1,
                element: 2,
            },
            E::InvalidFrame,
            E::InvalidTolerance,
            E::InvalidStage {
                stage: 2,
                reason: "Exact diagnostic".into(),
            },
            E::OutsideFrame { stage: 2 },
            E::FoldedMap { stage: 2 },
            E::UncertifiableMap { stage: 2 },
            E::UnsupportedGuide { stage: 2 },
            E::ApproximationLimit { stage: 2 },
            E::OutputCapacity { maximum: 100_000 },
            E::ErrorBudgetExceeded {
                estimated_mm: 0.021316,
                requested_mm: 0.01,
            },
            E::Cancelled,
        ];
        let ctx = egui::Context::default();
        for failure in failures {
            let expected = effect_stack::describe_error(&failure);
            let presented = EffectFailure::Calculation(failure);
            set_locale(&ctx, UiLocale::English);
            let english = presented.summary(&ctx);
            set_locale(&ctx, UiLocale::Italian);
            let italian = presented.summary(&ctx);
            assert_ne!(english, italian);
            assert!(!english.contains("effect_failure."));
            assert!(!italian.contains("effect_failure."));
            assert!(!italian.contains("{stage}"));
            assert!(!italian.contains("{maximum}"));
            assert_eq!(presented.details(), expected);
        }
    }

    #[test]
    fn rejected_current_effect_clears_proposal_and_cannot_publish() {
        let (mut studio, _) = studio();
        studio.open_effect_editor();
        finish_preview(&mut studio);
        let before = studio.doc.clone();
        let editor = studio.effect_editor.as_ref().unwrap();
        let (tx, rx) = mpsc::channel();
        studio.effect_job = Some(EffectJob {
            observation: None,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            session_id: editor.session_id,
            revision: editor.revision,
            generation: editor.generation,
        });
        tx.send(Err(effects::EffectError::ErrorBudgetExceeded {
            estimated_mm: 0.021316,
            requested_mm: 0.01,
        }))
        .unwrap();
        studio.poll_effect_editor(&egui::Context::default());
        let editor = studio.effect_editor.as_ref().unwrap();
        assert!(editor.result.is_none());
        assert!(editor.preview_paths.is_empty());
        assert!(matches!(
            editor.error,
            Some(EffectFailure::Calculation(
                effects::EffectError::ErrorBudgetExceeded { .. }
            ))
        ));
        studio.apply_effect_editor();
        assert_eq!(studio.doc, before);
        let editor = studio.effect_editor.as_mut().unwrap();
        editor.mark_changed();
        assert!(editor.error.is_none());
    }

    #[test]
    fn disconnected_workers_only_clear_their_current_uncancelled_editor() {
        for (stale, cancelled) in [(false, false), (true, false), (false, true)] {
            let (mut studio, _) = studio();
            studio.open_effect_editor();
            finish_preview(&mut studio);
            let before = studio.doc.clone();
            let editor = studio.effect_editor.as_ref().unwrap();
            let (tx, rx) = mpsc::channel();
            drop(tx);
            studio.effect_job = Some(EffectJob {
                observation: None,
                rx,
                cancel: Arc::new(AtomicBool::new(cancelled)),
                session_id: editor.session_id + u64::from(stale),
                revision: editor.revision,
                generation: editor.generation,
            });
            studio.poll_effect_editor(&egui::Context::default());
            let editor = studio.effect_editor.as_ref().unwrap();
            if stale || cancelled {
                assert!(editor.result.is_some());
                assert!(editor.error.is_none());
            } else {
                assert!(editor.result.is_none());
                assert!(editor.preview_paths.is_empty());
                assert!(matches!(editor.error, Some(EffectFailure::WorkerStopped)));
            }
            assert_eq!(studio.doc, before);
        }
    }

    #[test]
    fn stage_reorder_and_removal_preserve_data_and_follow_the_open_card() {
        let (mut studio, _) = studio();
        studio.open_effect_editor();
        let editor = studio.effect_editor.as_mut().unwrap();
        editor.add_stage(EffectFamily::Affine).unwrap();
        editor.add_stage(EffectFamily::Bend).unwrap();
        editor.stages[1].enabled = false;
        let original = editor.stages.clone();
        editor.selected_stage = Some(0);
        // Before itself, after itself and outside the list change nothing.
        for (from, insertion) in [(0, 0), (0, 1), (3, 0), (0, 4)] {
            assert!(!editor.move_stage(from, insertion), "{from} {insertion}");
        }
        assert_eq!(editor.stages, original);
        assert!(editor.move_stage(0, 3));
        assert_eq!(editor.selected_stage, Some(2));
        assert_eq!(
            editor.stages,
            [
                original[1].clone(),
                original[2].clone(),
                original[0].clone()
            ]
        );
        assert!(editor.move_stage(2, 0));
        assert_eq!(editor.stages, original);
        assert_eq!(editor.selected_stage, Some(0));
        // Removing a closed card keeps the open one.
        editor.selected_stage = Some(2);
        assert!(editor.remove_stage(0));
        assert_eq!(editor.selected_stage, Some(1));
        assert_eq!(editor.stages, original[1..]);
        // Removing the open card opens its neighbour, and none when empty.
        assert!(editor.remove_stage(1));
        assert_eq!(editor.selected_stage, Some(0));
        assert!(!editor.remove_stage(1));
        assert!(editor.remove_stage(0));
        assert_eq!(editor.selected_stage, None);
    }

    fn finish_preview(studio: &mut Studio) {
        let editor = studio.effect_editor.as_mut().unwrap();
        let active = if editor.stack_enabled {
            editor.stages.as_slice()
        } else {
            &[]
        };
        let chain = effect_stack::to_chain(active, editor.tolerance_mm).unwrap();
        let result =
            effects::evaluate(&[editor.source_path()], &chain, &AtomicBool::new(false)).unwrap();
        editor.preview_paths = result
            .paths
            .iter()
            .cloned()
            .map(|path| editor.placement.map_path(path))
            .collect();
        editor.result = Some(result);
        editor.needs_update = false;
    }

    fn line_studio(horizontal: bool) -> (Studio, u64) {
        let (mut studio, id) = studio();
        let mut path = BezPath::new();
        path.move_to((12.0, 18.0));
        path.line_to(if horizontal {
            (52.0, 18.0)
        } else {
            (12.0, 58.0)
        });
        let object = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        crate::commands::replace_local_path(object, path).unwrap();
        object.processing_policy = ArtworkProcessingPolicy::LineOnly;
        object.imported_source = Some(ImportedSource {
            format: ImportedFormat::Svg,
            source_sha256: "a".repeat(64),
            element_id: Some("centerline".into()),
            group_ids: vec!["trace".into()],
        });
        studio.saved = studio.doc.clone();
        (studio, id)
    }

    #[test]
    fn horizontal_and_vertical_line_only_sources_apply_without_geometry_or_policy_loss() {
        for horizontal in [true, false] {
            let (mut studio, id) = line_studio(horizontal);
            let before = studio.doc.clone();
            let source = before.objects[0].local_path();
            studio.open_effect_editor();
            let editor = studio.effect_editor.as_ref().unwrap();
            let frame = editor.stages[0].frame;
            if horizontal {
                assert_eq!(frame[2], 40.0);
                assert_eq!(frame[3], editor.tolerance_mm);
                assert!((frame[1] + frame[3] * 0.5 - 18.0).abs() <= 1.0e-12);
            } else {
                assert_eq!(frame[2], editor.tolerance_mm);
                assert_eq!(frame[3], 40.0);
                assert!((frame[0] + frame[2] * 0.5 - 12.0).abs() <= 1.0e-12);
            }
            finish_preview(&mut studio);
            studio.apply_effect_editor();
            let applied = studio
                .doc
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap();
            assert_eq!(applied.local_path(), source);
            assert_eq!(applied.processing_policy, ArtworkProcessingPolicy::LineOnly);
            assert_eq!(applied.imported_source, before.objects[0].imported_source);
            assert_eq!(studio.history.undo.len(), 1);
            studio.undo_action();
            assert_eq!(studio.doc, before);
        }
    }

    #[test]
    fn point_only_reference_is_rejected_without_document_or_history_change() {
        let (mut studio, id) = studio();
        let object = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.processing_policy = ArtworkProcessingPolicy::ReferenceOnly;
        let mut point = BezPath::new();
        point.move_to((23.0, 31.0));
        crate::commands::replace_local_path(object, point).unwrap();
        studio.saved = studio.doc.clone();
        let before = studio.doc.clone();
        let history = studio.history.undo.len();
        studio.open_effect_editor();
        assert!(studio.effect_editor.is_none());
        assert!(studio.has_notice_details());
        assert!(studio.notice_detail().unwrap().contains("drawable segment"));
        assert_eq!(studio.doc, before);
        assert_eq!(studio.history.undo.len(), history);
    }

    #[test]
    fn placed_source_is_edited_locally_and_previewed_once_in_page_space() {
        let (mut studio, id) = studio();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 15.0]).unwrap();
        studio.doc.objects[0].placement = placement;
        let original_local = studio.doc.objects[0].local_path();
        studio.saved = studio.doc.clone();

        studio.open_effect_editor();
        assert_eq!(
            studio.effect_editor.as_ref().unwrap().source_path(),
            original_local
        );
        finish_preview(&mut studio);
        let local_result = studio
            .effect_editor
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .paths[0]
            .clone();
        assert_eq!(
            studio.effect_preview_paths()[0],
            placement.map_path(local_result.clone())
        );

        studio.apply_effect_editor();
        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        assert_eq!(object.placement, placement);
        assert_eq!(object.local_path(), local_result);
        assert_eq!(object.path(), placement.map_path(object.local_path()));

        studio.open_effect_editor();
        assert_eq!(studio.effect_editor.as_ref().unwrap().placement, placement);
    }

    #[test]
    fn apply_reopen_save_and_undo_keep_the_immutable_source() {
        let (mut studio, id) = studio();
        let original = studio.doc.objects[0].clone();
        studio.open_effect_editor();
        finish_preview(&mut studio);
        studio.apply_effect_editor();
        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        let ContentSource::Effects(source) = object.content_source.as_ref().unwrap() else {
            panic!("effect source was not persisted")
        };
        assert_eq!(source.source_geometry, original.geometry);
        assert_eq!(source.source_origin, original.origin);
        assert_eq!(source.source_size, original.size);
        assert_eq!(source.stages.len(), 1);

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sparkline-effect-{suffix}.sparkline"));
        studio.doc.save(&path).unwrap();
        let reopened = Document::load(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert!(matches!(
            reopened.objects[0].content_source,
            Some(ContentSource::Effects(_))
        ));

        studio.open_effect_editor();
        let editor = studio.effect_editor.as_ref().unwrap();
        assert_eq!(editor.source_geometry, original.geometry);
        assert_eq!(editor.source_origin, original.origin);
        assert_eq!(editor.source_size, original.size);
        studio.undo_action();
        assert_eq!(studio.doc.objects[0], original);
    }

    #[test]
    fn effects_preserve_and_can_restore_non_text_parametric_source() {
        let (mut studio, id) = studio();
        let code = crate::generators::StoredCode::qr("placement-safe");
        studio.doc.objects[0].content_source = Some(ContentSource::Code(Box::new(code.clone())));
        studio.saved = studio.doc.clone();

        studio.open_effect_editor();
        finish_preview(&mut studio);
        studio.apply_effect_editor();
        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        let ContentSource::Effects(source) = object.content_source.as_ref().unwrap() else {
            panic!("effect source was not persisted")
        };
        assert_eq!(
            source.source_content.as_deref(),
            Some(&ContentSource::Code(Box::new(code.clone())))
        );

        studio.open_effect_editor();
        finish_preview(&mut studio);
        studio.effect_editor.as_mut().unwrap().stages.clear();
        studio.apply_effect_editor();
        assert_eq!(
            studio.doc.objects[0].content_source,
            Some(ContentSource::Code(Box::new(code)))
        );
    }

    #[test]
    fn revision_change_cancels_and_discards_the_transient_editor() {
        let (mut studio, _) = studio();
        studio.open_effect_editor();
        let editor = studio.effect_editor.as_ref().unwrap();
        let (_tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        studio.effect_job = Some(EffectJob {
            observation: None,
            rx,
            cancel: Arc::clone(&cancel),
            session_id: editor.session_id,
            revision: editor.revision,
            generation: editor.generation,
        });
        studio.revision += 1;
        studio.poll_effect_editor(&egui::Context::default());
        assert!(studio.effect_editor.is_none());
        assert!(studio.effect_job.is_some());
        assert!(cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn an_old_session_result_cannot_overwrite_a_new_object_editor() {
        let (mut studio, first_id) = studio();
        let second_id = studio.doc.add(
            "Second source",
            Geometry::Rectangle,
            [80.0, 20.0],
            [15.0, 10.0],
        );
        studio.open_effect_editor();
        let first = studio.effect_editor.as_ref().unwrap();
        assert_eq!(first.object_id, first_id);
        let old_result = {
            let chain = effect_stack::to_chain(&first.stages, first.tolerance_mm).unwrap();
            effects::evaluate(&[first.source_path()], &chain, &AtomicBool::new(false)).unwrap()
        };
        let (tx, rx) = mpsc::channel();
        let old_cancel = Arc::new(AtomicBool::new(false));
        studio.effect_job = Some(EffectJob {
            observation: None,
            rx,
            cancel: Arc::clone(&old_cancel),
            session_id: first.session_id,
            revision: first.revision,
            generation: first.generation,
        });

        studio.select_single(Some(second_id));
        studio.open_effect_editor();
        assert!(old_cancel.load(Ordering::Relaxed));
        tx.send(Ok(old_result)).unwrap();
        studio.poll_effect_editor(&egui::Context::default());

        let second = studio.effect_editor.as_ref().unwrap();
        assert_eq!(second.object_id, second_id);
        assert!(second.result.is_none());
        assert!(
            studio.effect_job.is_some(),
            "the new session should start its own preview"
        );
    }

    #[test]
    fn whole_stack_bypass_persists_without_discarding_stage_definitions() {
        let (mut studio, id) = studio();
        studio.open_effect_editor();
        let editor = studio.effect_editor.as_mut().unwrap();
        editor.stages[0].effect = StoredEffect::Affine {
            coefficients: [1.0, 0.0, 0.0, 1.0, 12.0, 0.0],
        };
        editor.stack_enabled = false;
        finish_preview(&mut studio);
        let source_path = studio.effect_editor.as_ref().unwrap().source_path();
        assert_eq!(
            studio
                .effect_editor
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap()
                .paths[0],
            source_path
        );
        studio.apply_effect_editor();
        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        let ContentSource::Effects(source) = object.content_source.as_ref().unwrap() else {
            panic!("effect source was not persisted")
        };
        assert!(!source.enabled);
        assert_eq!(source.stages.len(), 1);
        assert!(matches!(
            source.stages[0].effect,
            StoredEffect::Affine { .. }
        ));
        let persisted_stages = source.stages.clone();

        studio.open_effect_editor();
        let reopened = studio.effect_editor.as_ref().unwrap();
        assert!(!reopened.stack_enabled);
        assert_eq!(reopened.stages, persisted_stages);
    }
    #[test]
    fn independent_effect_contours_keep_processing_constraints_and_reject_references() {
        use crate::document::ArtworkProcessingPolicy as P;
        for policy in [P::Any, P::LineOnly, P::FillOnly, P::ReferenceOnly] {
            let (mut studio, id) = studio();
            studio.doc.objects[0].processing_assigned = false;
            studio.doc.set_processing_policy(&[id], policy).unwrap();
            studio.select_single(Some(id));
            studio.open_effect_editor();
            finish_preview(&mut studio);
            let before = studio.doc.clone();
            let history = studio.history.undo.len();
            studio.create_independent_effect_contour();
            if policy == P::ReferenceOnly {
                assert_eq!(studio.doc, before);
                assert_eq!(studio.history.undo.len(), history);
            } else {
                assert_eq!(studio.doc.objects.last().unwrap().processing_policy, policy);
                assert_eq!(studio.history.undo.len(), history + 1);
                studio.undo_action();
                assert_eq!(studio.doc, before);
            }
        }
    }

    #[test]
    fn pool_effect_and_independent_contours_preserve_owner_and_source() {
        let (mut studio, id) = studio();
        studio.doc.pages[0].origin = [-37.25, 215.125];
        studio.doc.objects[0].processing_assigned = false;
        studio.doc.move_objects_to_unplaced(&[id]).unwrap();
        studio.activate_unplaced(studio.doc.active_job).unwrap();
        studio.select_single(Some(id));
        let original = studio.doc.objects[0].clone();
        studio.open_effect_editor();
        finish_preview(&mut studio);
        studio.apply_effect_editor();
        assert_eq!(studio.doc.objects[0].location, original.location);
        assert_eq!(studio.doc.objects[0].placement, original.placement);
        assert!(!studio.doc.objects[0].processing_assigned);
        studio.open_effect_editor();
        finish_preview(&mut studio);
        let before_contour = studio.doc.clone();
        studio.create_independent_effect_contour();
        assert_eq!(studio.doc.objects.len(), before_contour.objects.len() + 1);
        let independent = studio.doc.objects.last().unwrap();
        assert_eq!(independent.location, original.location);
        assert_eq!(independent.placement, original.placement);
        assert_eq!(independent.layer_id, original.layer_id);
        assert!(!independent.processing_assigned);
        assert_eq!(studio.doc.objects[0], before_contour.objects[0]);
        assert_eq!(studio.doc.active_objects().count(), 0);
        studio.doc.validate().unwrap();
        studio.undo_action();
        assert_eq!(studio.doc, before_contour);
        studio.undo_action();
        assert_eq!(studio.doc.objects[0], original);
    }
}
