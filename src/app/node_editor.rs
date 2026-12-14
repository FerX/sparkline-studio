use super::*;
mod arrangement;
mod bulk;
mod cursor;
mod deleting;
mod extending;
#[cfg(test)]
mod gestures;
mod history;
mod joining;
mod marquee;
#[cfg(test)]
mod molding;
mod observation;
mod overlay;
#[cfg(test)]
mod overlay_tests;
mod picking;
mod precision;
mod reducing;
mod rounding;
mod selection;
mod selection_popup;
mod session;
mod snapping;
#[cfg(test)]
mod topology_tests;
mod trimming;
mod visibility;
mod workbench;
use crate::{
    document::Geometry,
    nodes::{HandleSide, NodeError, NodeId, NodeKind, NodeModel},
};
use std::collections::BTreeSet;
use workbench::{NodeAction, NodeHit};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodePointerPhase {
    Down,
    Move,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DragTarget {
    Anchor(NodeId),
    Handle(NodeId, HandleSide),
    Segment(NodeId, f64),
}

#[derive(Clone)]
struct NodeDrag {
    target: DragTarget,
    start: Point,
    before: NodeModel,
    peers_before: Vec<(u64, NodeModel)>,
    probe: Point,
    shift: bool,
    snap_override: bool,
    selection_before: Option<std::collections::BTreeMap<u64, BTreeSet<NodeId>>>,
    moved: bool,
}

pub(super) struct NodeEditor {
    object_id: u64,
    history_owners: BTreeSet<u64>,
    peers: Vec<session::Peer>,
    model: NodeModel,
    committed: NodeModel,
    selected: BTreeSet<NodeId>,
    drag: Option<NodeDrag>,
    marquee: Option<marquee::NodeMarquee>,
    source_revision: u64,
    error: Option<String>,
    action: NodeAction,
    show_all_handles: bool,
    hover: Option<NodeHit>,
    picking: Option<picking::State>,
    picking_notice: Option<String>,
    repair_notice: Option<String>,
    rounding: Option<rounding::State>,
    reducing: Option<reducing::State>,
    /// Notice of a previewed result, shown when its commit completes.
    publication_notice: Option<String>,
    /// Crossings without a node found by the last defect search, display only.
    crossing_marks: Vec<Point>,
    rounding_radius: f64,
    precision: Option<precision::State>,
    trimming: Option<trimming::State>,
    extend_target: Option<crate::commands::node_editing::extending::Target>,
    extend_waiting_for_boundary: bool,
    arrangement_reference: Option<arrangement::Reference>,
    arrangement_job: Option<arrangement::Job>,
}

impl NodeEditor {
    pub(super) fn background_pending(&self) -> bool {
        self.arrangement_job.is_some()
    }

    fn committed_model(&self, owner: u64) -> Option<&NodeModel> {
        if owner == self.object_id {
            Some(&self.committed)
        } else {
            self.peers
                .iter()
                .find(|p| p.object_id == owner)
                .map(|p| &p.committed)
        }
    }
    fn models_committed(&self) -> bool {
        self.model == self.committed && self.peers.iter().all(|p| p.model == p.committed)
    }
    fn working(&self) -> bool {
        self.rounding.is_some()
            || self.reducing.is_some()
            || self.arrangement_job.is_some()
            || self.precision.is_some()
            || self.picking.as_ref().is_some_and(picking::State::pending)
    }
}

impl Studio {
    pub(super) fn reject_pending_node_job(&mut self) -> bool {
        if let Some(job) = self
            .node_editor
            .as_ref()
            .and_then(|e| e.arrangement_job.as_ref())
        {
            self.notice = self.notice_text(job.working_key());
            true
        } else {
            false
        }
    }
    #[cfg(test)]
    pub(super) fn finish_node_jobs(&mut self) {
        // Test harness advances the same asynchronous production poll, never an inline substitute.
        arrangement::tests::wait(self);
    }

    pub(super) fn open_node_editor(&mut self) {
        if !self.require_editable_selection() {
            return;
        }
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::Nodes);
        let ids: BTreeSet<_> = self
            .selected
            .into_iter()
            .chain(self.selection.iter().copied())
            .collect();
        let mut states = match session::admit(&self.doc, self.editing_location(), &ids) {
            Ok(states) => states,
            Err(session::AdmissionError::Notice(key)) => {
                self.notice = self.notice_text(key);
                return;
            }
            Err(session::AdmissionError::Geometry(error)) => {
                self.fail_notice("node.notice.failed", node_error_text(error));
                return;
            }
            Err(session::AdmissionError::Source(error)) => {
                self.fail_notice("node.notice.failed", error);
                return;
            }
        };
        let first = states.remove(0);
        self.node_editor = Some(NodeEditor {
            object_id: first.object_id,
            history_owners: ids,
            model: first.model,
            committed: first.committed,
            selected: first.selected,
            peers: states,
            drag: None,
            marquee: None,
            source_revision: self.revision,
            error: None,
            action: NodeAction::Select,
            show_all_handles: true,
            hover: None,
            picking: None,
            picking_notice: None,
            repair_notice: None,
            rounding: None,
            reducing: None,
            publication_notice: None,
            crossing_marks: Vec::new(),
            rounding_radius: 2.,
            precision: None,
            trimming: None,
            extend_target: None,
            extend_waiting_for_boundary: false,
            arrangement_reference: None,
            arrangement_job: None,
        });
        self.notice = self.notice_text("node.notice.instructions");
    }

    pub(super) fn node_pointer(
        &mut self,
        world: Point,
        phase: NodePointerPhase,
        shift: bool,
        ctrl: bool,
        tolerance_mm: f64,
    ) -> bool {
        let raw_probe = world;
        let dragging = phase != NodePointerPhase::Down
            && self.node_editor.as_ref().is_some_and(|e| e.drag.is_some());
        let offset = self
            .node_editor
            .as_ref()
            .and_then(|e| e.drag_offset())
            .unwrap_or_default();
        let candidate = if dragging {
            let probe = world + offset;
            self.snap_result_with_control([probe.x, probe.y], ctrl)
        } else {
            None
        };
        let world = if let Some(result) = candidate {
            result.point - offset
        } else {
            world
        };
        let Some(editor) = self.node_editor.as_mut() else {
            return false;
        };
        if editor.source_revision != self.revision {
            self.node_editor = None;
            self.notice = self.notice_text("node.notice.closed_stale");
            return true;
        }
        if editor.working() {
            return true;
        }
        if dragging {
            if let Some(drag) = editor.drag.as_mut() {
                drag.moved |= raw_probe != drag.start;
                drag.probe = raw_probe;
                drag.shift = shift;
                drag.snap_override = ctrl;
            }
        }
        let dragged = editor.drag.as_ref().map(|d| d.target);
        match phase {
            NodePointerPhase::Down => {
                let picked = editor.pick(world, tolerance_mm);
                editor.picking = None;
                if let Some((owner, _)) = picked {
                    editor.activate(owner);
                }
                if editor.action == NodeAction::Angle {
                    let request = picked.and_then(|(owner, hit)| match hit {
                        NodeHit::Segment(segment, _) => Some(trimming::Request::Angle(
                            crate::commands::node_editing::angle::Pick { owner, segment },
                        )),
                        _ => None,
                    });
                    self.node_repair_click(request);
                    return true;
                }
                if editor.action == NodeAction::Extend {
                    self.node_extend_click(picked, world, tolerance_mm);
                    return true;
                }
                if editor.action == NodeAction::Trim {
                    let pick = picked.and_then(|(owner, hit)| match hit {
                        NodeHit::Segment(segment, t) => {
                            Some(crate::commands::node_editing::trimming::Pick {
                                owner,
                                segment,
                                t,
                            })
                        }
                        _ => None,
                    });
                    self.node_trim_click(pick);
                    return true;
                }
                if editor.action != NodeAction::Select {
                    let hit = picked.map(|(_, hit)| hit);
                    workbench::execute(editor, editor.action, hit);
                    self.node_workbench_sync();
                    return true;
                }
                let Some(target) = picked.map(|(_, hit)| match hit {
                    NodeHit::Control(target) => target,
                    NodeHit::Segment(id, t) => DragTarget::Segment(id, t),
                }) else {
                    marquee::begin(editor, world, ctrl || shift, tolerance_mm);
                    return true;
                };
                let id = target_node(target);
                let segment_drag = matches!(target, DragTarget::Segment(..));
                let selection_before =
                    (!segment_drag && (ctrl || shift)).then(|| editor.selections());
                if !segment_drag && !editor.selected.contains(&id) {
                    if selection_before.is_none() {
                        editor.clear_selections();
                    }
                    editor.selected.insert(id);
                }
                editor.drag = Some(NodeDrag {
                    target,
                    start: world,
                    before: editor.model.clone(),
                    probe: raw_probe,
                    shift,
                    snap_override: ctrl,
                    selection_before,
                    moved: false,
                    peers_before: editor
                        .peers
                        .iter()
                        .filter(|p| !p.selected.is_empty())
                        .map(|p| (p.object_id, p.model.clone()))
                        .collect(),
                });
                editor.error = None;
            }
            NodePointerPhase::Move => {
                marquee::update(editor, world);
                update_node_drag(editor, world, shift);
            }
            NodePointerPhase::Up => {
                marquee::update(editor, world);
                editor.marquee = None;
                update_node_drag(editor, world, shift);
                if let Some(drag) = editor.drag.take() {
                    if !drag.moved {
                        if let Some(before) = &drag.selection_before {
                            editor.restore_selections(before);
                            let id = target_node(drag.target);
                            if !editor.selected.remove(&id) {
                                editor.selected.insert(id);
                            }
                        }
                    }
                    workbench::remember(editor, drag.before);
                }
            }
        }
        if dragging {
            let actual = dragged.and_then(|target| target.point(&editor.model));
            self.snap_feedback =
                candidate.filter(|result| actual.is_some_and(|p| p.distance(result.point) <= 1e-9));
            if self.snap_feedback.is_none() {
                self.layout_snap_guides.set([None, None]);
                self.snap_alignment_references.set([None, None]);
            }
        } else {
            self.snap_feedback = None;
        }
        self.node_workbench_sync();
        true
    }

    /// Cancel only the in-progress node gesture. The editor draft remains open and
    /// completed operations remain in document history.
    pub(super) fn cancel_node_drag(&mut self) -> bool {
        let Some(editor) = self.node_editor.as_mut() else {
            return false;
        };
        self.snap_feedback = None;
        self.layout_snap_guides.set([None, None]);
        self.snap_alignment_references.set([None, None]);
        if editor.picking.take().is_some() {
            self.notice = self.notice_text("node.picking.cancelled");
            return true;
        }
        let extending = editor.extend_target.take().is_some();
        editor.extend_waiting_for_boundary = false;
        if editor.trimming.take().is_some() || extending {
            editor.action = NodeAction::Select;
            editor.hover = None;
            self.clear_node_repair_notice();
            return true;
        }
        if let Some(job) = editor.arrangement_job.take() {
            let commit = job.source_commit();
            drop(job);
            if commit {
                editor.rollback();
            }
            self.notice = self.notice_text("node.arrange.cancelled");
            return true;
        }
        if editor.precision.take().is_some() {
            return true;
        }
        if editor.rounding.take().is_some() || editor.reducing.take().is_some() {
            return true;
        }
        if let Some(window) = editor.marquee.take() {
            editor.restore_selections(&window.before);
            return true;
        }
        let Some(drag) = editor.drag.take() else {
            return false;
        };
        editor.model = drag.before;
        for (id, model) in drag.peers_before {
            if let Some(peer) = editor.peers.iter_mut().find(|p| p.object_id == id) {
                peer.model = model;
            }
        }
        if let Some(before) = drag.selection_before {
            editor.restore_selections(&before);
        }
        true
    }

    /// Commit completed gestures only; pointer previews never enter the document.
    pub(super) fn node_workbench_sync(&mut self) {
        let Some(editor) = self.node_editor.as_ref() else {
            return;
        };
        if editor.source_revision != self.revision {
            self.node_editor = None;
            self.notice = self.notice_text("node.notice.closed_stale");
            return;
        }
        if editor.working()
            || editor.drag.is_some()
            || (editor.model == editor.committed
                && editor.peers.iter().all(|p| p.model == p.committed))
        {
            return;
        }
        if let Err(key) = arrangement::job::start_commit(self) {
            if let Some(editor) = self.node_editor.as_mut() {
                editor.rollback();
            }
            self.notice = self.notice_text(key);
        }
    }

    pub(super) fn node_snap_settings_changed(&mut self, previous_revision: u64) {
        if let Some(editor) = self.node_editor.as_mut() {
            if editor.source_revision == previous_revision {
                editor.source_revision = self.revision;
            }
        }
    }

    pub(super) fn node_workbench_history(&mut self, redo: bool) {
        self.cancel_node_drag();
        let Some(mut editor) = self.node_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            return;
        }
        if redo {
            self.redo_action();
        } else {
            self.undo_action();
        }
        let ids = editor
            .history_owners
            .iter()
            .copied()
            .filter(|id| self.doc.objects.iter().any(|o| o.id == *id))
            .collect();
        if let Ok(states) = session::admit(&self.doc, self.editing_location(), &ids) {
            editor.replace_states(states);
            self.selection = editor.objects().map(|(id, _, _)| id).collect();
            self.selected = Some(editor.object_id);
            editor.source_revision = self.revision;
            editor.arrangement_reference = None;
            editor.hover = None;
            editor.error = None;
            self.node_editor = Some(editor);
        }
    }

    pub(super) fn node_workbench_blocks_preparation(&mut self, ctx: &egui::Context) -> bool {
        if self.node_editor.is_some() {
            self.notice = super::localization::text(ctx, "node.workbench.finish_first");
            true
        } else {
            false
        }
    }

    pub(super) fn node_workbench_hides_artwork(&self, id: u64) -> bool {
        self.node_editor
            .as_ref()
            .is_some_and(|editor| editor.objects().any(|(owner, _, _)| owner == id))
    }

    pub(super) fn paint_node_overlay(&self, painter: &egui::Painter, rect: Rect) {
        let Some(editor) = &self.node_editor else {
            return;
        };
        marquee::paint(self, editor, painter, rect);
        for (owner, model, selected) in editor.objects() {
            if let Some(reduced) = reducing::preview(editor, owner) {
                // The source stays visible under the result it is measured against.
                if let Ok(path) = model.to_path() {
                    self.paint_overlay_path_styled(painter, rect, &path, Color32::GRAY, true);
                }
                if let Ok(path) = reduced.to_path() {
                    self.paint_overlay_path(painter, rect, &path);
                }
                let kept = reducing::preview_selection(editor, owner).unwrap_or(selected);
                overlay::paint_markers(self, editor, painter, rect, owner, reduced, kept);
                continue;
            }
            let preview = rounding::preview(editor, owner);
            let model = preview.unwrap_or(model);
            if let Ok(path) = model.to_path() {
                self.paint_overlay_path(painter, rect, &path);
            }
            if preview.is_some() {
                continue;
            }
            overlay::paint_markers(self, editor, painter, rect, owner, model, selected);
        }
        overlay::paint_crossings(self, editor, painter, rect);
    }
}

#[cfg(test)]
fn nearest_target(model: &NodeModel, point: Point, tolerance: f64) -> Option<DragTarget> {
    nearest_target_matching(model, point, tolerance, |_| true)
}
fn nearest_target_matching(
    model: &NodeModel,
    point: Point,
    tolerance: f64,
    handles: impl Fn(NodeId) -> bool,
) -> Option<DragTarget> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return None;
    }
    let mut best: Option<(DragTarget, f64)> = None;
    for (subpath, path) in model.subpaths().iter().enumerate() {
        for (index, node) in path.nodes.iter().enumerate() {
            let id = NodeId { subpath, index };
            for (target, position) in [
                (DragTarget::Anchor(id), Some(node.anchor)),
                (DragTarget::Handle(id, HandleSide::Incoming), node.incoming),
                (DragTarget::Handle(id, HandleSide::Outgoing), node.outgoing),
            ] {
                if matches!(target, DragTarget::Handle(..)) && !handles(id) {
                    continue;
                }
                let Some(position) = position else { continue };
                let distance = position.distance(point);
                if distance <= tolerance && best.is_none_or(|(_, current)| distance < current) {
                    best = Some((target, distance));
                }
            }
        }
    }
    best.map(|(target, _)| target)
}

impl DragTarget {
    fn point(self, model: &NodeModel) -> Option<Point> {
        use kurbo::ParamCurve;
        match self {
            Self::Anchor(id) => Some(model.node(id).ok()?.anchor),
            Self::Handle(id, HandleSide::Incoming) => model.node(id).ok()?.incoming,
            Self::Handle(id, HandleSide::Outgoing) => model.node(id).ok()?.outgoing,
            Self::Segment(id, t) => Some(model.segment(id).ok()?.eval(t)),
        }
    }
}

fn target_node(target: DragTarget) -> NodeId {
    match target {
        DragTarget::Anchor(id) | DragTarget::Handle(id, _) | DragTarget::Segment(id, _) => id,
    }
}

fn constrained_delta(delta: kurbo::Vec2, enabled: bool) -> kurbo::Vec2 {
    if !enabled {
        return delta;
    }
    if delta.x.abs() >= delta.y.abs() {
        kurbo::Vec2::new(delta.x, 0.0)
    } else {
        kurbo::Vec2::new(0.0, delta.y)
    }
}

fn constrain_angle(anchor: Point, point: Point) -> Point {
    let vector = point - anchor;
    let length = vector.hypot();
    if length <= f64::EPSILON {
        return point;
    }
    let step = std::f64::consts::PI / 12.0;
    let angle = (vector.y.atan2(vector.x) / step).round() * step;
    anchor + kurbo::Vec2::new(angle.cos(), angle.sin()) * length
}

fn update_node_drag(editor: &mut NodeEditor, world: Point, shift: bool) {
    if editor
        .drag
        .as_ref()
        .is_some_and(|drag| drag.selection_before.is_some() && !drag.moved)
    {
        return;
    }
    let Some(drag) = editor.drag.clone() else {
        return;
    };
    editor.model = drag.before.clone();
    let result = match drag.target {
        DragTarget::Segment(id, t) => {
            use kurbo::ParamCurve;
            drag.before.segment(id).and_then(|segment| {
                let point = segment.eval(t) + constrained_delta(world - drag.start, shift);
                editor.model.mold_segment(id, t, point)
            })
        }
        DragTarget::Anchor(id) => {
            let original = drag.before.node(id).map(|node| node.anchor);
            original.and_then(|anchor| {
                let delta = constrained_delta(world - drag.start, shift);
                let selected: Vec<_> = if editor.selected.contains(&id) {
                    editor.selected.iter().copied().collect()
                } else {
                    vec![id]
                };
                for selected in selected {
                    let original = drag.before.node(selected)?.anchor;
                    editor.model.move_anchor(selected, original + delta)?;
                }
                for (owner, before) in &drag.peers_before {
                    let peer = editor
                        .peers
                        .iter_mut()
                        .find(|p| p.object_id == *owner)
                        .ok_or(NodeError::InvalidNode)?;
                    peer.model = before.clone();
                    for selected in &peer.selected {
                        let p = before.node(*selected)?.anchor;
                        peer.model.move_anchor(*selected, p + delta)?;
                    }
                }
                let _ = anchor;
                Ok(())
            })
        }
        DragTarget::Handle(id, side) => {
            let anchor = drag.before.node(id).map(|node| node.anchor);
            anchor.and_then(|anchor| {
                let position = if shift {
                    constrain_angle(anchor, world)
                } else {
                    world
                };
                editor.model.move_handle(id, side, position)
            })
        }
    };
    if let Err(error) = result {
        editor.model = drag.before;
        for (owner, before) in drag.peers_before {
            if let Some(p) = editor.peers.iter_mut().find(|p| p.object_id == owner) {
                p.model = before;
            }
        }
        editor.error = Some(node_error_text(error).into());
    }
}

fn node_error_text(error: NodeError) -> &'static str {
    match error {
        NodeError::EmptyPath => "The path has no editable contours.",
        NodeError::TooComplex => "The path has too many nodes for interactive editing.",
        NodeError::NonFinite => "The path contains invalid coordinates.",
        NodeError::InvalidNode => "The selected node no longer exists.",
        NodeError::InvalidSegment => "The selected node has no outgoing segment.",
        NodeError::InvalidParameter => "The requested node position is invalid.",
        NodeError::InsufficientNodes => "This operation would leave too few nodes.",
        NodeError::EndpointRequired => "Select valid open-path endpoints for this operation.",
        NodeError::SameEndpoint => "Select two different endpoints.",
        NodeError::Cancelled => "Node editing cancelled.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_midpoints_select_the_new_nodes_after_all_index_shifts() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let owner = app
            .doc
            .add("Midpoints", Geometry::Rectangle, [10., 20.], [20., 20.]);
        app.select_single(Some(owner));
        app.open_node_editor();
        let editor = app.node_editor.as_mut().unwrap();
        editor.selected = BTreeSet::from([
            NodeId {
                subpath: 0,
                index: 0,
            },
            NodeId {
                subpath: 0,
                index: 2,
            },
        ]);
        arrangement::job::start_bulk(
            &mut app,
            crate::commands::node_editing::bulk::Operation::InsertMidpoints,
        )
        .unwrap();
        app.finish_node_jobs();
        let editor = app.node_editor.as_ref().unwrap();
        let selected: Vec<_> = editor
            .selected
            .iter()
            .map(|id| editor.model.node(*id).unwrap().anchor)
            .collect();
        assert_eq!(selected, vec![Point::new(20., 20.), Point::new(20., 40.)]);
    }

    #[test]
    fn constrained_anchor_drag_commits_once_at_release() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [30.0, 15.0]);
        app.selected = Some(id);
        let original = app.doc.clone();
        app.open_node_editor();
        assert!(app.node_pointer(
            Point::new(10.0, 20.0),
            NodePointerPhase::Down,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(app.node_pointer(
            Point::new(18.0, 23.0),
            NodePointerPhase::Move,
            true,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(app.node_pointer(
            Point::new(18.0, 23.0),
            NodePointerPhase::Up,
            true,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert_ne!(app.doc, original);
        assert_eq!(app.history.undo.len(), 1);
        let moved = app
            .node_editor
            .as_ref()
            .unwrap()
            .model
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap()
            .anchor;
        assert_eq!(moved, Point::new(18.0, 20.0));
    }

    #[test]
    fn cancel_keeps_source_object_untouched() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Path", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        app.selected = Some(id);
        let original = app.doc.clone();
        app.open_node_editor();
        app.node_editor = None;
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn cancelling_node_drag_restores_draft_without_document_or_history_mutation() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [30.0, 15.0]);
        app.selected = Some(id);
        app.open_node_editor();
        let source = app.doc.clone();
        let revision = app.revision;
        let before = app.node_editor.as_ref().unwrap().model.clone();

        assert!(app.node_pointer(
            Point::new(10.0, 20.0),
            NodePointerPhase::Down,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(app.node_pointer(
            Point::new(18.0, 23.0),
            NodePointerPhase::Move,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert_ne!(app.node_editor.as_ref().unwrap().model, before);

        assert!(app.cancel_node_drag());
        let editor = app.node_editor.as_ref().unwrap();
        assert_eq!(editor.model, before);
        assert!(editor.drag.is_none());
        assert_eq!(app.doc, source);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert!(!app.cancel_node_drag());
    }

    #[test]
    fn node_release_applies_its_exact_position_without_a_move_event() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [30.0, 15.0]);
        app.selected = Some(id);
        app.open_node_editor();
        let source = app.doc.clone();
        let revision = app.revision;

        assert!(app.node_pointer(
            Point::new(10.0, 20.0),
            NodePointerPhase::Down,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(app.node_pointer(
            Point::new(18.0, 23.0),
            NodePointerPhase::Up,
            true,
            false,
            1.0,
        ));
        app.finish_node_jobs();

        let editor = app.node_editor.as_ref().unwrap();
        assert_eq!(
            editor
                .model
                .node(NodeId {
                    subpath: 0,
                    index: 0,
                })
                .unwrap()
                .anchor,
            Point::new(18.0, 20.0),
        );
        assert!(editor.drag.is_none());
        assert_ne!(app.doc, source);
        assert_eq!(app.revision, revision + 1);
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn bulk_admission_requires_selection_and_a_completed_gesture() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [30.0, 15.0]);
        app.selected = Some(id);
        app.open_node_editor();
        assert!(!bulk::admitted(app.node_editor.as_ref().unwrap()));

        assert!(app.node_pointer(
            Point::new(10.0, 20.0),
            NodePointerPhase::Down,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(!bulk::admitted(app.node_editor.as_ref().unwrap()));
        assert!(app.node_pointer(
            Point::new(10.0, 20.0),
            NodePointerPhase::Up,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(bulk::admitted(app.node_editor.as_ref().unwrap()));

        assert!(app.node_pointer(
            Point::new(1_000.0, 1_000.0),
            NodePointerPhase::Down,
            false,
            false,
            1.0,
        ));
        app.finish_node_jobs();
        assert!(!bulk::admitted(app.node_editor.as_ref().unwrap()));
    }

    #[test]
    fn completed_edit_converts_generated_source_and_is_one_undo_step() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Generated", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        app.doc.objects[0].content_source = Some(crate::document::ContentSource::Effects(
            Box::new(crate::document::EffectSource {
                enabled: true,
                source_geometry: Geometry::Rectangle,
                source_origin: [0.0, 0.0],
                source_size: [10.0, 10.0],
                source_text: None,
                source_content: None,
                stages: vec![],
                tolerance_mm: 0.01,
            }),
        ));
        app.saved = app.doc.clone();
        app.selected = Some(id);
        app.open_node_editor();
        app.node_editor
            .as_mut()
            .unwrap()
            .model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(-2.0, 0.0),
            )
            .unwrap();

        app.node_workbench_sync();
        app.finish_node_jobs();

        assert!(app.doc.objects[0].content_source.is_none());
        assert_eq!(app.history.undo.len(), 1);
        app.history.undo(&mut app.doc);
        assert!(matches!(
            app.doc.objects[0].content_source,
            Some(crate::document::ContentSource::Effects(_))
        ));
    }
}
