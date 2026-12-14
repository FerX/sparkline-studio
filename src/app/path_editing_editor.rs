//! Shared draft lifecycle and controls for source-curve contour editing.

use super::*;
use crate::path_editing::{
    self, BridgeEdit, Endpoint, PathEditProposal, PathEditRequest, PathSource, SegmentLocation,
};
use eframe::egui;
use kurbo::{ParamCurve, Point, Rect, Shape, Vec2};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathEditorAction {
    None,
    Apply,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathEditorKind {
    Join,
    Split,
    Stretch,
    Trim,
    TrimExtend,
    ManualBridges,
}

enum Operation {
    Join {
        sources: Vec<PathSource>,
    },
    Split {
        source: PathSource,
        location: SegmentLocation,
    },
    Stretch {
        source: PathSource,
        selection: Rect,
        delta: Vec2,
    },
    Trim {
        target: PathSource,
        cutters: Vec<PathSource>,
        picked: Point,
    },
    TrimExtend {
        target: PathSource,
        boundary: PathSource,
        endpoint: Endpoint,
    },
    ManualBridges {
        source: PathSource,
        anchors: Vec<Point>,
    },
}

type PreparedPathProposal = (PathEditProposal, Option<Arc<path_editing::TrimPartition>>);
struct ProposalJob {
    rx: mpsc::Receiver<(u64, Result<PreparedPathProposal, String>)>,
    cancel: Arc<AtomicBool>,
}

pub(super) struct PathEditingEditor {
    pub(super) source_revision: u64,
    pub(super) kind: PathEditorKind,
    operation: Operation,
    tolerance_mm: f64,
    proposal: Option<PathEditProposal>,
    error: Option<String>,
    generation: u64,
    job: Option<ProposalJob>,
    pending_request: Option<(u64, PathEditRequest)>,
    trim_partition: Option<Arc<path_editing::TrimPartition>>,
    trim_hover_span: Option<usize>,
    trim_pinned: bool,
}

impl PathEditingEditor {
    pub(super) fn join(source_revision: u64, sources: Vec<PathSource>) -> Self {
        Self::new(
            source_revision,
            PathEditorKind::Join,
            Operation::Join { sources },
        )
    }

    pub(super) fn split(
        source_revision: u64,
        source: PathSource,
        location: SegmentLocation,
    ) -> Self {
        Self::new(
            source_revision,
            PathEditorKind::Split,
            Operation::Split { source, location },
        )
    }

    pub(super) fn stretch(
        source_revision: u64,
        source: PathSource,
        selection: Rect,
        delta: Vec2,
    ) -> Self {
        Self::new(
            source_revision,
            PathEditorKind::Stretch,
            Operation::Stretch {
                source,
                selection,
                delta,
            },
        )
    }

    pub(super) fn trim(
        source_revision: u64,
        target: PathSource,
        cutters: Vec<PathSource>,
        picked: Point,
    ) -> Self {
        Self::new(
            source_revision,
            PathEditorKind::Trim,
            Operation::Trim {
                target,
                cutters,
                picked,
            },
        )
    }

    pub(super) fn trim_extend(
        source_revision: u64,
        target: PathSource,
        boundary: PathSource,
        endpoint: Endpoint,
    ) -> Self {
        Self::new(
            source_revision,
            PathEditorKind::TrimExtend,
            Operation::TrimExtend {
                target,
                boundary,
                endpoint,
            },
        )
    }

    pub(super) fn manual_bridges(
        source_revision: u64,
        source: PathSource,
        anchors: Vec<Point>,
    ) -> Self {
        Self::new(
            source_revision,
            PathEditorKind::ManualBridges,
            Operation::ManualBridges { source, anchors },
        )
    }

    fn new(source_revision: u64, kind: PathEditorKind, operation: Operation) -> Self {
        let mut editor = Self {
            source_revision,
            kind,
            operation,
            tolerance_mm: 0.001,
            proposal: None,
            error: None,
            generation: 0,
            job: None,
            pending_request: None,
            trim_partition: None,
            trim_hover_span: None,
            trim_pinned: false,
        };
        editor.recompute();
        editor
    }

    pub(super) fn proposal(&self) -> Option<&PathEditProposal> {
        self.proposal.as_ref()
    }

    pub(super) fn set_trim_pick(&mut self, point: Point) {
        self.trim_hover_span = self
            .trim_partition
            .as_ref()
            .and_then(|partition| partition.nearest_span(point).ok().map(|row| row.0));
        if let Operation::Trim { picked, .. } = &mut self.operation {
            *picked = point;
            self.recompute();
        }
    }

    fn hover_trim(&mut self, point: Option<Point>, hit_tolerance: f64) -> bool {
        if self.kind != PathEditorKind::Trim {
            return false;
        }
        if self.trim_pinned && point.is_some() {
            return true;
        }
        if point.is_none() {
            self.trim_pinned = false;
        }
        let Some(partition) = self.trim_partition.as_ref() else {
            return true;
        };
        let candidate = point.and_then(|point| {
            partition
                .nearest_span(point)
                .ok()
                .filter(|(_, distance)| *distance <= hit_tolerance)
                .map(|(index, _)| (index, point))
        });
        if let Some((index, point)) = candidate {
            if self.trim_hover_span != Some(index)
                || (self.proposal.is_none() && self.job.is_none())
            {
                self.trim_hover_span = Some(index);
                self.set_trim_pick(point);
            }
        } else if self.trim_hover_span.take().is_some() || self.proposal.is_some() {
            self.generation = self.generation.wrapping_add(1);
            self.proposal = None;
            self.pending_request = None;
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        true
    }

    pub(super) fn set_split_location(&mut self, location: SegmentLocation) {
        if let Operation::Split {
            location: value, ..
        } = &mut self.operation
        {
            *value = location;
            self.recompute();
        }
    }

    pub(super) fn set_endpoint(&mut self, endpoint: Endpoint) {
        if let Operation::TrimExtend {
            endpoint: value, ..
        } = &mut self.operation
        {
            *value = endpoint;
            self.recompute();
        }
    }

    pub(super) fn pointer(&mut self, point: Point) -> bool {
        match &self.operation {
            Operation::Trim { .. } => self.set_trim_pick(point),
            Operation::Split { source, .. } => {
                match path_editing::nearest_location(&source.path, point, self.tolerance_mm) {
                    Ok(location) => self.set_split_location(location),
                    Err(error) => self.error = Some(error),
                }
            }
            Operation::TrimExtend { target, .. } => {
                let mut segments = target.path.segments();
                let Some(first) = segments.next() else {
                    return true;
                };
                let last = segments.last().unwrap_or(first);
                self.set_endpoint(
                    if point.distance(first.start()) <= point.distance(last.end()) {
                        Endpoint::Start
                    } else {
                        Endpoint::End
                    },
                );
            }
            Operation::ManualBridges { anchors, .. } => {
                let edit = if anchors.iter().any(|anchor| anchor.distance(point) <= 1.0) {
                    BridgeEdit::RemoveNearest {
                        point,
                        max_distance_mm: 1.0,
                    }
                } else {
                    BridgeEdit::Add(point)
                };
                self.edit_bridge(edit);
            }
            Operation::Join { .. } | Operation::Stretch { .. } => return false,
        }
        true
    }

    pub(super) fn edit_bridge(&mut self, edit: BridgeEdit) {
        let Operation::ManualBridges { source, anchors } = &self.operation else {
            return;
        };
        self.queue(PathEditRequest::ManualBridges {
            source: source.clone(),
            existing: anchors.clone(),
            edit,
            tolerance_mm: self.tolerance_mm,
        });
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui) -> PathEditorAction {
        self.poll_job();
        if self.job.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        }
        let ctx = ui.ctx().clone();
        let tr = |key| super::localization::text(&ctx, key);
        let decimals = super::ui::decimal_places(&ctx);
        let mut needs_recompute = false;
        let mut clear_bridges = false;
        let footer = super::editor_footer::EditorFooter::reserve(ui);
        let mut body = footer.body(ui);
        let ui = &mut body;
        let body_height = ui.available_height().max(0.);
        egui::ScrollArea::vertical()
            .max_height(body_height)
            .show(ui, |ui| {
                if self.kind == PathEditorKind::Trim {
                    ui.label(super::localization::text(ui.ctx(), "path.trim_hover_hint"));
                }
                match &mut self.operation {
                    Operation::Split { location, .. } => {
                        needs_recompute |= super::form_controls::numeric_row(
                            ui,
                            tr("path.segment_position"),
                            crate::app::numeric_stepper::DragValue::new(&mut location.t)
                                .speed(0.01)
                                .range(0.001..=0.999)
                                .clamp_existing_to_range(false)
                                .fixed_decimals(decimals),
                        )
                        .changed();
                    }
                    Operation::Stretch { delta, .. } => {
                        for (label, value) in
                            [("path.move_x", &mut delta.x), ("path.move_y", &mut delta.y)]
                        {
                            needs_recompute |= super::form_controls::numeric_row(
                                ui,
                                tr(label),
                                crate::app::numeric_stepper::DragValue::new(value)
                                    .speed(0.1)
                                    .fixed_decimals(decimals)
                                    .suffix(" mm"),
                            )
                            .changed();
                        }
                    }
                    Operation::TrimExtend { endpoint, .. } => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("path.endpoint"));
                            let mut changed = false;
                            changed |= ui
                                .radio_value(endpoint, Endpoint::Start, tr("path.start"))
                                .changed();
                            changed |= ui
                                .radio_value(endpoint, Endpoint::End, tr("path.end"))
                                .changed();
                            if changed {
                                needs_recompute = true;
                            }
                        });
                    }
                    Operation::ManualBridges { anchors, .. } => {
                        ui.label(super::localization::counted(
                            &ctx,
                            "path.anchor_count",
                            anchors.len(),
                        ));
                        if ui.button(tr("path.clear_anchors")).clicked() {
                            clear_bridges = true;
                        }
                        ui.small(tr("path.anchor_hint"));
                    }
                    Operation::Join { .. } | Operation::Trim { .. } => {}
                }
                if self.job.is_some() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(tr("path.calculating"));
                    });
                } else if let Some(error) = &self.error {
                    super::form_controls::error_details(ui, "path.failed", error);
                }
            });
        if clear_bridges {
            self.edit_bridge(BridgeEdit::Clear);
        } else if needs_recompute {
            self.recompute();
        }
        let mut action = PathEditorAction::None;
        let reason = tr(if self.job.is_some() {
            "path.calculating"
        } else {
            "path.wait_valid"
        });
        let buttons =
            footer.actions_with_reason(ui, self.proposal.is_some() && self.job.is_none(), &reason);
        if buttons.cancel {
            action = PathEditorAction::Cancel;
        }
        if buttons.apply {
            action = PathEditorAction::Apply;
        }
        action
    }

    fn recompute(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        let request = self.request();
        self.queue_generation(self.generation, request);
    }

    fn queue(&mut self, request: PathEditRequest) {
        self.generation = self.generation.wrapping_add(1);
        self.queue_generation(self.generation, request);
    }

    fn queue_generation(&mut self, generation: u64, request: PathEditRequest) {
        self.proposal = None;
        self.error = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
            self.pending_request = Some((generation, request));
        } else {
            self.spawn(generation, request);
        }
    }

    fn request(&self) -> PathEditRequest {
        match &self.operation {
            Operation::Join { sources } => PathEditRequest::Join {
                sources: sources.clone(),
                tolerance_mm: self.tolerance_mm,
            },
            Operation::Split { source, location } => PathEditRequest::Split {
                source: source.clone(),
                location: *location,
                tolerance_mm: self.tolerance_mm,
            },
            Operation::Stretch {
                source,
                selection,
                delta,
            } => PathEditRequest::Stretch {
                source: source.clone(),
                selection: *selection,
                delta: *delta,
                tolerance_mm: self.tolerance_mm,
            },
            Operation::Trim {
                target,
                cutters,
                picked,
            } => PathEditRequest::Trim {
                target: target.clone(),
                cutters: cutters.clone(),
                picked: *picked,
                tolerance_mm: self.tolerance_mm,
            },
            Operation::TrimExtend {
                target,
                boundary,
                endpoint,
            } => PathEditRequest::TrimExtend {
                target: target.clone(),
                endpoint: *endpoint,
                boundary: boundary.clone(),
                tolerance_mm: self.tolerance_mm,
            },
            Operation::ManualBridges { source, anchors } => PathEditRequest::ManualBridges {
                source: source.clone(),
                existing: anchors.clone(),
                edit: BridgeEdit::Keep,
                tolerance_mm: self.tolerance_mm,
            },
        }
    }

    fn spawn(&mut self, generation: u64, request: PathEditRequest) {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let cached = self.trim_partition.clone();
        std::thread::spawn(move || {
            let result = (|| {
                if let PathEditRequest::Trim {
                    target,
                    cutters,
                    picked,
                    tolerance_mm,
                } = &request
                {
                    let partition = match cached {
                        Some(partition) => partition,
                        None => Arc::new(path_editing::prepare_trim(
                            target,
                            cutters,
                            *tolerance_mm,
                            &worker_cancel,
                        )?),
                    };
                    let proposal = partition.proposal_at(*picked, &worker_cancel)?;
                    Ok((proposal, Some(partition)))
                } else {
                    path_editing::evaluate(&request, &worker_cancel)
                        .map(|proposal| (proposal, None))
                }
            })();
            let result = if worker_cancel.load(Ordering::Relaxed) {
                Err("Path edit cancelled".into())
            } else {
                result
            };
            let _ = tx.send((generation, result));
        });
        self.job = Some(ProposalJob { rx, cancel });
    }

    fn poll_job(&mut self) {
        let completed = match self.job.as_ref().map(|job| job.rx.try_recv()) {
            Some(Ok(result)) => Some(result),
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.job = None;
                self.proposal = None;
                if let Some((generation, request)) = self.pending_request.take() {
                    self.spawn(generation, request);
                } else {
                    self.error = Some("Path calculation worker disconnected".into());
                }
                return;
            }
            _ => None,
        };
        if let Some((generation, result)) = completed {
            self.job = None;
            if generation == self.generation {
                match result {
                    Ok((proposal, partition)) => {
                        if let Some(partition) = partition {
                            self.trim_partition = Some(partition);
                        }
                        if let Operation::ManualBridges { anchors, .. } = &mut self.operation {
                            *anchors = proposal.bridge_anchors.clone();
                        }
                        if self.kind != PathEditorKind::Trim || self.trim_hover_span.is_some() {
                            self.proposal = Some(proposal);
                        }
                    }
                    Err(error) if error != "Path edit cancelled" => self.error = Some(error),
                    Err(_) => {}
                }
            }
            if let Some((generation, request)) = self.pending_request.take() {
                self.spawn(generation, request);
            }
        }
    }
}

impl Drop for PathEditingEditor {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Studio {
    pub(super) fn open_path_editing(&mut self, kind: PathEditorKind) {
        if !self.require_editable_selection() {
            return;
        }
        let ids = self.selected_ids();
        if ids.iter().any(|id| {
            self.doc.objects.iter().any(|object| {
                object.id == *id
                    && matches!(object.geometry, crate::document::Geometry::Image { .. })
            })
        }) {
            self.notice = super::preset_controls::tr(
                self.preferences.display.language,
                "path.select_vectors",
            );
            return;
        }
        let sources = ids
            .iter()
            .filter_map(|id| self.doc.objects.iter().find(|object| object.id == *id))
            .map(|object| PathSource {
                object_id: object.id,
                path: object.path(),
            })
            .collect::<Vec<_>>();
        if let Some(key) = path_admission_reason(kind, sources.len()) {
            self.notice = super::preset_controls::tr(self.preferences.display.language, key);
            return;
        }
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::PathEditing);
        let result = match kind {
            PathEditorKind::Join if sources.len() >= 2 => {
                Some(PathEditingEditor::join(self.revision, sources))
            }
            PathEditorKind::Split if sources.len() == 1 => Some(PathEditingEditor::split(
                self.revision,
                sources[0].clone(),
                SegmentLocation {
                    subpath: 0,
                    segment: 0,
                    t: 0.5,
                },
            )),
            PathEditorKind::Stretch if sources.len() == 1 => Some(PathEditingEditor::stretch(
                self.revision,
                sources[0].clone(),
                sources[0].path.bounding_box(),
                Vec2::ZERO,
            )),
            PathEditorKind::Trim if sources.len() >= 2 => Some(PathEditingEditor::trim(
                self.revision,
                sources[0].clone(),
                sources[1..].to_vec(),
                sources[0].path.bounding_box().center(),
            )),
            PathEditorKind::TrimExtend if sources.len() == 2 => {
                Some(PathEditingEditor::trim_extend(
                    self.revision,
                    sources[0].clone(),
                    sources[1].clone(),
                    Endpoint::End,
                ))
            }
            PathEditorKind::ManualBridges if sources.len() == 1 => {
                let object = self
                    .doc
                    .objects
                    .iter()
                    .find(|object| object.id == sources[0].object_id)
                    .unwrap();
                let anchors = object
                    .manual_bridge_anchors
                    .iter()
                    .map(|point| object.placement.map_point(Point::new(point[0], point[1])))
                    .collect();
                Some(PathEditingEditor::manual_bridges(
                    self.revision,
                    sources[0].clone(),
                    anchors,
                ))
            }
            PathEditorKind::Join => {
                self.notice = super::preset_controls::tr(
                    self.preferences.display.language,
                    "path.select_join",
                );
                None
            }
            PathEditorKind::Trim => {
                self.notice = super::preset_controls::tr(
                    self.preferences.display.language,
                    "path.select_trim",
                );
                None
            }
            PathEditorKind::TrimExtend => {
                self.notice = super::preset_controls::tr(
                    self.preferences.display.language,
                    "path.select_extend",
                );
                None
            }
            _ => {
                self.notice = super::preset_controls::tr(
                    self.preferences.display.language,
                    "path.select_one",
                );
                None
            }
        };
        self.path_editing_editor = result;
    }

    pub(super) fn path_editor_sidebar(&mut self, ctx: &egui::Context) {
        if self
            .path_editing_editor
            .as_ref()
            .is_some_and(|editor| editor.source_revision != self.revision)
        {
            self.path_editing_editor = None;
            self.notice = super::preset_controls::tr(
                self.preferences.display.language,
                "path.closed_changed",
            );
            return;
        }
        let mut action = PathEditorAction::None;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            if let Some(editor) = self.path_editing_editor.as_mut() {
                super::ui::header(ui, &super::localization::text(ctx, title(editor.kind)));
                action = editor.controls(ui);
            }
        });
        match action {
            PathEditorAction::Apply => self.apply_path_editor(),
            PathEditorAction::Cancel => self.path_editing_editor = None,
            PathEditorAction::None => {}
        }
    }

    pub(super) fn path_editor_preview_paths(&self) -> Option<&[kurbo::BezPath]> {
        let editor = self.path_editing_editor.as_ref()?;
        if editor.kind == PathEditorKind::Trim {
            return None;
        }
        editor
            .proposal()
            .map(|proposal| proposal.replacements.as_slice())
    }

    pub(super) fn path_editor_removed_paths(&self) -> Option<&[kurbo::BezPath]> {
        let editor = self.path_editing_editor.as_ref()?;
        if editor.kind != PathEditorKind::Trim {
            return None;
        }
        editor
            .proposal()
            .map(|proposal| proposal.removed.as_slice())
    }

    pub(super) fn path_editor_hover(&mut self, point: Option<Point>) -> bool {
        let tolerance = 8. / self.zoom as f64;
        self.path_editing_editor
            .as_mut()
            .is_some_and(|editor| editor.hover_trim(point, tolerance))
    }

    pub(super) fn path_editor_bridge_anchors(&self) -> Option<&[Point]> {
        match &self.path_editing_editor.as_ref()?.operation {
            Operation::ManualBridges { anchors, .. } => Some(anchors),
            _ => None,
        }
    }

    pub(super) fn path_editor_pointer(&mut self, point: Point) -> bool {
        if self
            .path_editing_editor
            .as_ref()
            .is_some_and(|editor| editor.kind == PathEditorKind::Trim)
        {
            let tolerance = 8. / self.zoom as f64;
            if let Some(editor) = self.path_editing_editor.as_mut() {
                editor.trim_pinned = false;
                editor.hover_trim(Some(point), tolerance);
                editor.trim_pinned = editor.trim_hover_span.is_some();
            }
            return true;
        }
        self.path_editing_editor
            .as_mut()
            .is_some_and(|editor| editor.pointer(point))
    }

    fn apply_path_editor(&mut self) {
        let Some(editor) = self.path_editing_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            self.notice =
                super::preset_controls::tr(self.preferences.display.language, "path.changed");
            return;
        }
        let Some(proposal) = editor.proposal().cloned() else {
            self.notice =
                super::preset_controls::tr(self.preferences.display.language, "path.wait_valid");
            self.path_editing_editor = Some(editor);
            return;
        };
        let before = self.doc.clone();
        let adoption = if editor.kind == PathEditorKind::ManualBridges {
            crate::commands::path_editing::adopt_bridge_anchors(&mut self.doc, &proposal)
        } else {
            adopt_paths(&mut self.doc, &proposal)
        };
        if let Err(error) = adoption {
            self.doc = before;
            self.geometry_reads.borrow_mut().clear();
            self.fail_notice("path.notice.apply_failed", error);
            return;
        }
        if self.commit_change(before) {
            self.notice =
                super::preset_controls::tr(self.preferences.display.language, "path.applied");
        }
    }
}

use crate::commands::path_editing::adopt_paths;

fn path_admission_reason(kind: PathEditorKind, count: usize) -> Option<&'static str> {
    match kind {
        PathEditorKind::Join if count < 2 => Some("path.select_join"),
        PathEditorKind::Trim if count < 2 => Some("path.select_trim"),
        PathEditorKind::TrimExtend if count != 2 => Some("path.select_extend"),
        PathEditorKind::Split | PathEditorKind::Stretch | PathEditorKind::ManualBridges
            if count != 1 =>
        {
            Some("path.select_one")
        }
        _ => None,
    }
}

fn title(kind: PathEditorKind) -> &'static str {
    match kind {
        PathEditorKind::Join => "path.join",
        PathEditorKind::Split => "path.split",
        PathEditorKind::Stretch => "path.stretch",
        PathEditorKind::Trim => "path.trim",
        PathEditorKind::TrimExtend => "path.extend",
        PathEditorKind::ManualBridges => "path.bridges",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Geometry};
    use kurbo::BezPath;

    fn rectangle(x: f64) -> BezPath {
        let mut path = BezPath::new();
        path.move_to((x, 0.0));
        path.line_to((x + 4.0, 0.0));
        path.line_to((x + 4.0, 3.0));
        path.line_to((x, 3.0));
        path.close_path();
        path
    }

    #[test]
    fn adopting_multiple_paths_preserves_style_page_layer_and_group() {
        let mut document = Document::default();
        let id = document.add("Source", Geometry::Rectangle, [2.0, 3.0], [8.0, 6.0]);
        let peer = document.add("Peer", Geometry::Rectangle, [20.0, 3.0], [8.0, 6.0]);
        let template = document.objects[0].clone();
        document
            .create_group(document.active_page, "Pair", &[id, peer])
            .unwrap();
        let proposal = PathEditProposal {
            source_ids: vec![id],
            replacements: vec![rectangle(0.0), rectangle(8.0)],
            removed: vec![],
            bridge_anchors: vec![],
            tolerance_mm: 0.001,
            diagnostics: vec![],
        };

        adopt_paths(&mut document, &proposal).unwrap();

        assert_eq!(document.objects.len(), 3);
        assert_eq!(document.groups[0].member_ids.len(), 3);
        for object in document.objects.iter().filter(|object| object.id != peer) {
            assert_eq!(object.location, template.location);
            assert_eq!(object.layer_id, template.layer_id);
            assert_eq!(object.color, template.color);
            assert_eq!(object.stroke_width_mm, template.stroke_width_mm);
            assert!(object.content_source.is_none());
        }
    }

    #[test]
    fn failed_adoption_never_removes_peers_or_publishes_partial_replacements() {
        let mut document = Document::default();
        document.add("A", Geometry::Rectangle, [0., 0.], [4., 3.]);
        document.add("B", Geometry::Rectangle, [10., 0.], [4., 3.]);
        let before = document.clone();
        let mut proposal = PathEditProposal {
            source_ids: vec![1, 2],
            replacements: vec![],
            removed: vec![],
            bridge_anchors: vec![],
            tolerance_mm: 0.001,
            diagnostics: vec![],
        };
        assert!(adopt_paths(&mut document, &proposal).is_err());
        assert_eq!(document, before);
        proposal.replacements = vec![rectangle(0.), rectangle(8.)];
        document.next_id = u64::MAX;
        let exhausted = document.clone();
        assert!(adopt_paths(&mut document, &proposal).is_err());
        assert_eq!(document, exhausted);
    }

    #[test]
    fn mixed_image_selection_is_refused_without_opening_or_changing_artwork() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let vector = studio
            .doc
            .add("Vector", Geometry::Rectangle, [0., 0.], [4., 3.]);
        let image = studio.doc.add(
            "Raster",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::new(vec![1, 2, 3, 255]),
            },
            [10., 0.],
            [4., 3.],
        );
        studio.select_single(Some(vector));
        studio.selection.insert(image);
        let before = studio.doc.clone();
        for kind in [
            PathEditorKind::Join,
            PathEditorKind::Trim,
            PathEditorKind::Stretch,
            PathEditorKind::ManualBridges,
        ] {
            studio.open_path_editing(kind);
            assert!(studio.path_editing_editor.is_none());
            assert_eq!(
                studio.notice,
                super::super::preset_controls::tr(
                    studio.preferences.display.language,
                    "path.select_vectors"
                )
            );
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn trim_pointer_proposals_retain_one_partition_and_latest_generation() {
        let line = |id, x0, y0, x1, y1| {
            let mut path = kurbo::BezPath::new();
            path.move_to((x0, y0));
            path.line_to((x1, y1));
            PathSource {
                object_id: id,
                path,
            }
        };
        let mut editor = PathEditingEditor::trim(
            5,
            line(1, 0., 0., 10., 0.),
            vec![line(2, 2., -2., 2., 2.), line(3, 8., -2., 8., 2.)],
            Point::new(5., 0.),
        );
        let wait = |editor: &mut PathEditingEditor| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while editor.job.is_some() && std::time::Instant::now() < end {
                editor.poll_job();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(editor.job.is_none());
            assert!(editor.error.is_none(), "{:?}", editor.error);
        };
        wait(&mut editor);
        let retained = editor.trim_partition.clone().unwrap();
        editor.set_trim_pick(Point::new(1., 0.));
        editor.set_trim_pick(Point::new(9., 0.));
        wait(&mut editor);
        assert!(Arc::ptr_eq(
            &retained,
            editor.trim_partition.as_ref().unwrap()
        ));
        assert!(editor.proposal().unwrap().removed[0].bounding_box().x0 > 7.99);
        assert_eq!(editor.source_revision, 5);
    }

    #[test]
    fn trim_hover_only_queues_new_spans_and_clears_distant_pending_preview() {
        let line = |id, x0, y0, x1, y1| {
            let mut path = kurbo::BezPath::new();
            path.move_to((x0, y0));
            path.line_to((x1, y1));
            PathSource {
                object_id: id,
                path,
            }
        };
        let mut editor = PathEditingEditor::trim(
            5,
            line(1, 0., 0., 10., 0.),
            vec![line(2, 2., -2., 2., 2.), line(3, 8., -2., 8., 2.)],
            Point::new(5., 0.),
        );
        let wait = |editor: &mut PathEditingEditor| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while editor.job.is_some() && std::time::Instant::now() < end {
                editor.poll_job();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(editor.job.is_none());
            assert!(editor.error.is_none(), "{:?}", editor.error);
        };
        wait(&mut editor);
        assert!(editor.proposal.is_none());
        editor.hover_trim(Some(Point::new(5., 0.)), 0.1);
        wait(&mut editor);
        let generation = editor.generation;
        assert!(editor.proposal.is_some());
        for x in [4., 5., 6., 7.] {
            editor.hover_trim(Some(Point::new(x, 0.)), 0.1);
        }
        assert_eq!(editor.generation, generation);
        assert!(editor.job.is_none());
        editor.hover_trim(Some(Point::new(9., 0.)), 0.1);
        editor.hover_trim(Some(Point::new(9., 2.)), 0.1);
        wait(&mut editor);
        assert!(editor.proposal.is_none());
        assert!(editor.trim_hover_span.is_none());
        editor.hover_trim(Some(Point::new(1., 0.)), 0.1);
        wait(&mut editor);
        assert!(editor.proposal.is_some());
        editor.hover_trim(None, 0.1);
        assert!(editor.proposal.is_none());
    }

    #[test]
    fn pinned_trim_choice_survives_travel_to_apply_but_focus_loss_clears_it() {
        let line = |id, x0, y0, x1, y1| {
            let mut path = kurbo::BezPath::new();
            path.move_to((x0, y0));
            path.line_to((x1, y1));
            PathSource {
                object_id: id,
                path,
            }
        };
        let mut editor = PathEditingEditor::trim(
            5,
            line(1, 0., 0., 10., 0.),
            vec![line(2, 2., -2., 2., 2.), line(3, 8., -2., 8., 2.)],
            Point::new(5., 0.),
        );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.job.is_some() && std::time::Instant::now() < end {
            editor.poll_job();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        editor.hover_trim(Some(Point::new(5., 0.)), 0.1);
        editor.trim_pinned = true;
        let generation = editor.generation;
        let chosen = editor.trim_hover_span;
        assert!(chosen.is_some());
        editor.hover_trim(Some(Point::new(5., 100.)), 0.1);
        assert_eq!(editor.generation, generation);
        assert_eq!(editor.trim_hover_span, chosen);
        editor.hover_trim(None, 0.1);
        assert!(!editor.trim_pinned);
        assert!(editor.trim_hover_span.is_none());
        assert!(editor.proposal.is_none());
    }

    #[test]
    fn joined_outputs_intersect_every_source_policy_in_both_orders() {
        use crate::document::ArtworkProcessingPolicy as P;
        for (left, right, expected) in [
            (P::Any, P::LineOnly, Some(P::LineOnly)),
            (P::Any, P::FillOnly, Some(P::FillOnly)),
            (P::LineOnly, P::LineOnly, Some(P::LineOnly)),
            (P::FillOnly, P::FillOnly, Some(P::FillOnly)),
            (P::LineOnly, P::FillOnly, None),
            (P::Any, P::ReferenceOnly, None),
        ] {
            for reverse in [false, true] {
                let mut document = Document::default();
                let a = document.add("A", Geometry::Rectangle, [0., 0.], [4., 3.]);
                let b = document.add("B", Geometry::Rectangle, [6., 0.], [4., 3.]);
                for object in &mut document.objects {
                    object.processing_assigned = false;
                }
                document.set_processing_policy(&[a], left).unwrap();
                document.set_processing_policy(&[b], right).unwrap();
                let before = document.clone();
                let proposal = PathEditProposal {
                    source_ids: if reverse { vec![b, a] } else { vec![a, b] },
                    replacements: vec![rectangle(0.), rectangle(5.)],
                    removed: vec![],
                    bridge_anchors: vec![],
                    tolerance_mm: 0.001,
                    diagnostics: vec![],
                };
                let result = adopt_paths(&mut document, &proposal);
                if let Some(policy) = expected {
                    result.unwrap();
                    assert!(document
                        .objects
                        .iter()
                        .all(|object| object.processing_policy == policy));
                } else {
                    assert!(result.is_err());
                    assert_eq!(document, before);
                }
            }
        }
    }

    #[test]
    fn stale_source_is_rejected_before_document_mutation() {
        let mut document = Document::default();
        document.add("Source", Geometry::Rectangle, [0.0, 0.0], [4.0, 3.0]);
        let before = document.clone();
        let proposal = PathEditProposal {
            source_ids: vec![u64::MAX],
            replacements: vec![rectangle(0.0)],
            removed: vec![],
            bridge_anchors: vec![],
            tolerance_mm: 0.001,
            diagnostics: vec![],
        };

        assert!(adopt_paths(&mut document, &proposal).is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn failed_path_publication_has_bilingual_recovery_and_no_partial_mutation() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "Path changes could not be applied",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile applicare le modifiche al tracciato",
            ),
        ] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            let id = studio
                .doc
                .add("Caffè path", Geometry::Rectangle, [0., 0.], [4., 3.]);
            studio.select_single(Some(id));
            studio.open_path_editing(PathEditorKind::Split);
            let editor = studio.path_editing_editor.as_mut().unwrap();
            if let Some(job) = editor.job.take() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            editor.proposal = Some(PathEditProposal {
                source_ids: vec![u64::MAX],
                replacements: vec![rectangle(0.)],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            });
            let before = studio.doc.clone();

            studio.apply_path_editor();

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
        }
    }
    #[test]
    fn bridge_overlay_markers_follow_placement_without_document_mutation() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio.doc.add(
            "Bridge fixture",
            Geometry::Rectangle,
            [20., 30.],
            [40., 50.],
        );
        studio.doc.objects[0].manual_bridge_anchors = vec![[20., 30.]];
        studio.doc.objects[0].placement = studio.doc.objects[0]
            .placement
            .translate_world([5., 7.])
            .unwrap();
        studio.select_single(Some(id));
        let before = studio.doc.clone();
        studio.open_path_editing(PathEditorKind::ManualBridges);
        assert_eq!(
            studio.path_editor_bridge_anchors().unwrap(),
            &[Point::new(25., 37.)]
        );
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        studio.path_editing_editor = None;
        assert!(studio.path_editor_bridge_anchors().is_none());
    }
}

#[cfg(test)]
mod batch117_tests {
    use super::*;
    fn source() -> PathSource {
        let mut path = kurbo::BezPath::new();
        path.move_to((0., 0.));
        path.line_to((12., 8.));
        PathSource { object_id: 1, path }
    }
    fn disconnected_editor() -> PathEditingEditor {
        let mut editor = PathEditingEditor::split(
            0,
            source(),
            SegmentLocation {
                subpath: 0,
                segment: 0,
                t: 0.5,
            },
        );
        if let Some(job) = editor.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let (tx, rx) = mpsc::channel();
        drop(tx);
        editor.job = Some(ProposalJob {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        editor
    }
    #[test]
    fn batch117_disconnected_worker_ends_busy_without_stale_proposal() {
        let mut editor = disconnected_editor();
        editor.poll_job();
        assert!(editor.job.is_none());
        assert!(editor.proposal.is_none());
        assert!(editor.error.is_some());
    }
    #[test]
    fn batch117_disconnected_worker_starts_newest_pending_generation() {
        let mut editor = disconnected_editor();
        editor.recompute();
        editor.recompute();
        let generation = editor.generation;
        editor.poll_job();
        assert!(editor.job.is_some());
        assert!(editor.pending_request.is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            editor.poll_job();
            std::thread::yield_now();
        }
        assert_eq!(editor.generation, generation);
        assert!(editor.error.is_none());
        assert!(editor.proposal.is_some());
    }
    #[test]
    fn batch117_invalid_path_entry_keeps_existing_draft() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Line", Geometry::Rectangle, [0., 0.], [20., 10.]);
        app.selection.insert(id);
        app.selected = Some(id);
        app.open_path_editing(PathEditorKind::Split);
        let revision = app.revision;
        let before = app.doc.clone();
        app.open_path_editing(PathEditorKind::Join);
        assert_eq!(
            app.path_editing_editor.as_ref().unwrap().kind,
            PathEditorKind::Split
        );
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn batch117_all_path_titles_have_distinct_italian_catalog_entries() {
        for kind in [
            PathEditorKind::Join,
            PathEditorKind::Split,
            PathEditorKind::Stretch,
            PathEditorKind::Trim,
            PathEditorKind::TrimExtend,
            PathEditorKind::ManualBridges,
        ] {
            let key = title(kind);
            let en = super::super::localization::text_for(
                super::super::localization::UiLocale::English,
                key,
            );
            let it = super::super::localization::text_for(
                super::super::localization::UiLocale::Italian,
                key,
            );
            assert_ne!(en, key);
            assert_ne!(it, key);
            assert_ne!(en, it);
        }
    }
    #[test]
    fn batch117_passive_stretch_controls_preserve_exact_values() {
        let ctx = egui::Context::default();
        let expected = Vec2::new(-1.234567891, 9.876543219);
        let mut editor =
            PathEditingEditor::stretch(0, source(), kurbo::Rect::new(0., 0., 12., 8.), expected);
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1500., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.controls(ui);
                    });
                },
            );
            if let Operation::Stretch { delta, .. } = editor.operation {
                assert_eq!(delta, expected);
            } else {
                panic!("wrong operation");
            }
        }
    }
}
