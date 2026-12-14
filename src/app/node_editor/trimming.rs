//! Shared latest-only trim/extend previews; publication stays in the node source worker.
#[cfg(test)]
mod deletion_tests;
#[cfg(test)]
mod feedback_tests;
#[cfg(test)]
mod tests;
use super::*;
use crate::commands::node_editing::{
    angle, extending,
    trimming::{self, Pick},
    SelectedSource,
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Request {
    Trim(Pick),
    Delete {
        owner: u64,
        target: deleting::Target,
    },
    Angle(angle::Pick),
    Extend {
        target: extending::Target,
        point: Point,
        radius: f64,
    },
}
#[derive(Clone, Debug)]
enum Failure {
    Angle(angle::Error),
    Node(NodeError),
    Detail(String),
}
impl Failure {
    fn message(&self, translate: impl FnOnce(&str) -> String) -> String {
        match self {
            Self::Detail(detail) => detail.clone(),
            Self::Node(error) => translate(match error {
                NodeError::InsufficientNodes | NodeError::EmptyPath => {
                    "node.delete_preview.minimum"
                }
                NodeError::Cancelled => "node.delete_preview.cancelled",
                _ => "node.delete_preview.invalid",
            }),
            Self::Angle(error) => translate(match error {
                angle::Error::Source => "node.angle.reason.source",
                angle::Error::Owners => "node.angle.reason.owners",
                angle::Error::Limit => "node.angle.reason.limit",
                angle::Error::MissingSource => "node.angle.reason.missing",
                angle::Error::Cancelled => "node.angle.reason.cancelled",
                angle::Error::Geometry(error) => match error {
                    NodeError::Cancelled => "node.angle.reason.cancelled",
                    NodeError::TooComplex => "node.angle.reason.limit",
                    NodeError::NonFinite | NodeError::InvalidParameter => {
                        "node.angle.reason.coordinates"
                    }
                    _ => "node.angle.reason.segment",
                },
            }),
        }
    }
}
struct Prepared {
    owner: u64,
    model: NodeModel,
    overlay: Vec<kurbo::BezPath>,
    boundary: Option<kurbo::BezPath>,
    replacement: Option<kurbo::BezPath>,
    endpoint: Option<NodeId>,
    angle: Option<(Point, f64)>,
}
impl Request {
    fn action(self) -> NodeAction {
        match self {
            Self::Trim(_) => NodeAction::Trim,
            Self::Delete { .. } => NodeAction::Delete,
            Self::Angle(_) => NodeAction::Angle,
            Self::Extend { .. } => NodeAction::Extend,
        }
    }
    fn key(self, suffix: &str) -> String {
        format!(
            "node.{}.{}",
            match self {
                Self::Trim(_) => "trim",
                Self::Delete { .. } => "delete_preview",
                Self::Extend { .. } => "extend",
                Self::Angle(_) => "angle",
            },
            suffix
        )
    }
    fn prepare(self, snapshot: &Snapshot, cancel: &AtomicBool) -> Result<Prepared, Failure> {
        match self {
            Self::Delete { owner, target } => {
                let index = snapshot
                    .indices
                    .get(&owner)
                    .ok_or(Failure::Node(NodeError::InvalidNode))?;
                deleting::prepare(&snapshot.sources[*index].1, target, cancel)
                    .map(|p| Prepared {
                        owner,
                        model: p.model,
                        overlay: p.removed.into_iter().map(deleting::outline).collect(),
                        boundary: None,
                        replacement: p.replacement.map(deleting::outline),
                        endpoint: None,
                        angle: None,
                    })
                    .map_err(Failure::Node)
            }
            Self::Angle(pick) => angle::prepare(&snapshot.doc, &snapshot.sources, pick, cancel)
                .map(|p| Prepared {
                    owner: p.owner,
                    model: p.model,
                    overlay: vec![p.outline],
                    boundary: None,
                    replacement: None,
                    endpoint: None,
                    angle: Some((p.pivot, p.degrees)),
                })
                .map_err(Failure::Angle),
            Self::Trim(pick) => trimming::prepare(&snapshot.doc, &snapshot.sources, pick, cancel)
                .map(|p| Prepared {
                    owner: p.owner,
                    model: p.model,
                    overlay: p.removed,
                    boundary: None,
                    replacement: None,
                    endpoint: None,
                    angle: None,
                })
                .map_err(Failure::Detail),
            Self::Extend {
                target,
                point,
                radius,
            } => extending::prepare_at(
                &snapshot.doc,
                &snapshot.sources,
                target,
                point,
                radius,
                cancel,
            )
            .map(|p| Prepared {
                owner: p.owner,
                model: p.model,
                overlay: vec![p.extension],
                boundary: Some(p.boundary),
                replacement: None,
                endpoint: Some(p.endpoint),
                angle: None,
            })
            .map_err(Failure::Detail),
        }
    }
}
static RUNNING: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}
struct Snapshot {
    revision: u64,
    doc: crate::document::Document,
    sources: Vec<SelectedSource>,
    indices: BTreeMap<u64, usize>,
}
impl Snapshot {
    fn current(&self, e: &NodeEditor, revision: u64) -> bool {
        self.revision == revision
            && e.source_revision == revision
            && e.models_committed()
            && self.sources.len() == e.objects().count()
            && e.objects().all(|(o, m, s)| {
                self.indices
                    .get(&o)
                    .is_some_and(|i| self.sources[*i].1 == *m && self.sources[*i].2 == *s)
            })
    }
}
struct Job {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<(Request, Result<Prepared, Failure>)>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
pub(super) struct State {
    snapshot: Arc<Snapshot>,
    current: Option<Request>,
    job: Option<Job>,
    ready: Option<(Request, Result<Prepared, Failure>)>,
}
impl State {
    pub(super) fn covers_segment(&self, editor: &NodeEditor, revision: u64, id: NodeId) -> bool {
        editor.action == NodeAction::Delete
            && self.snapshot.current(editor, revision)
            && self.outcome() == Some(true)
            && matches!(self.current, Some(Request::Delete { owner, target: deleting::Target::Segment(segment) }) if owner == editor.object_id && segment == id)
    }
    pub(super) fn outcome(&self) -> Option<bool> {
        self.ready
            .as_ref()
            .filter(|(p, _)| Some(*p) == self.current)
            .map(|(_, r)| r.is_ok())
    }
}
impl NodeEditor {
    pub(super) fn release_repair_notice(&mut self, notice: &str) -> bool {
        self.repair_notice
            .take()
            .is_some_and(|owned| owned == notice)
    }
}
impl Studio {
    pub(in crate::app::node_editor) fn clear_node_repair_notice(&mut self) {
        if self
            .node_editor
            .as_mut()
            .is_some_and(|e| e.release_repair_notice(&self.notice))
        {
            self.notice = self.notice_text("node.notice.instructions");
        }
    }
    pub(in crate::app::node_editor) fn node_trim_hover(&mut self, pick: Option<Pick>) {
        self.node_repair_hover(pick.map(Request::Trim));
    }
    pub(in crate::app::node_editor) fn node_repair_hover(&mut self, pick: Option<Request>) {
        if self
            .node_editor
            .as_ref()
            .is_some_and(|e| e.trimming.as_ref().is_none_or(|s| s.current != pick))
        {
            self.clear_node_repair_notice();
        }
        let Some(e) = self.node_editor.as_mut() else {
            return;
        };
        if !matches!(
            e.action,
            NodeAction::Trim | NodeAction::Extend | NodeAction::Angle | NodeAction::Delete
        ) || e.working()
            || e.drag.is_some()
            || e.marquee.is_some()
            || e.source_revision != self.revision
            || !e.models_committed()
        {
            e.trimming = None;
            self.clear_node_repair_notice();
            return;
        }
        if e.trimming
            .as_ref()
            .is_some_and(|s| !s.snapshot.current(e, self.revision))
        {
            e.trimming = None;
        }
        if e.trimming.is_none() && pick.is_some() {
            let sources: Vec<_> = e
                .objects()
                .map(|(o, m, s)| (o, m.clone(), s.clone()))
                .collect();
            let indices = sources
                .iter()
                .enumerate()
                .map(|(i, (o, _, _))| (*o, i))
                .collect();
            e.trimming = Some(State {
                snapshot: Arc::new(Snapshot {
                    revision: self.revision,
                    doc: self.doc.clone(),
                    sources,
                    indices,
                }),
                current: None,
                job: None,
                ready: None,
            });
        }
        if let Some(s) = e.trimming.as_mut() {
            if s.current != pick {
                s.current = pick;
                s.job = None;
                s.ready = None;
                e.error = None;
            }
        }
    }
    pub(in crate::app::node_editor) fn node_trim_click(&mut self, pick: Option<Pick>) {
        self.node_repair_click(pick.map(Request::Trim));
    }
    pub(in crate::app::node_editor) fn node_repair_click(&mut self, pick: Option<Request>) {
        // Deletion proposals are passive; the existing immediate action owns mutation.
        if matches!(pick, Some(Request::Delete { .. })) {
            return;
        }
        let Some(e) = self.node_editor.as_mut() else {
            return;
        };
        let current = e
            .trimming
            .as_ref()
            .filter(|s| {
                s.current == pick
                    && s.snapshot.current(e, self.revision)
                    && pick.is_some_and(|p| p.action() == e.action)
            })
            .and_then(|s| s.ready.as_ref())
            .filter(|(p, _)| Some(*p) == pick);
        if let Some((_, Err(error))) = current {
            let error = error.clone().message(|key| self.notice_text(key));
            self.notice = format!(
                "{}: {error}",
                self.notice_text(&pick.expect("current request").key("failed"))
            );
            return;
        }
        let valid = current.is_some_and(|(_, result)| result.is_ok());
        if !valid {
            let key = match e.action {
                NodeAction::Extend => "node.extend.wait",
                NodeAction::Angle => "node.angle.wait",
                _ => "node.trim.wait",
            };
            self.notice = self.notice_text(key);
            return;
        }
        let mut state = e.trimming.take().expect("validated preview");
        let prepared = state
            .ready
            .take()
            .expect("validated result")
            .1
            .expect("validated trim");
        e.each_object(|e| {
            if e.object_id == prepared.owner {
                e.model = prepared.model.clone();
                if prepared.angle.is_none() {
                    e.selected.clear();
                    e.selected.extend(prepared.endpoint);
                }
            }
        });
        e.hover = None;
        e.error = None;
        if prepared.endpoint.is_some() {
            e.extend_target = None;
        }
        self.node_workbench_sync();
    }
    pub(in crate::app::node_editor) fn node_trim_update(&mut self, ctx: &egui::Context) {
        if self
            .node_editor
            .as_ref()
            .is_some_and(|e| e.trimming.is_none())
        {
            self.clear_node_repair_notice();
        }
        let Some(e) = self.node_editor.as_mut() else {
            return;
        };
        let Some(mut state) = e.trimming.take() else {
            return;
        };
        if e.working() || e.drag.is_some() || e.marquee.is_some() {
            e.extend_target = None;
            self.clear_node_repair_notice();
            return;
        }
        if !matches!(
            e.action,
            NodeAction::Trim | NodeAction::Extend | NodeAction::Angle | NodeAction::Delete
        ) || !state.snapshot.current(e, self.revision)
            || state.current.is_some_and(|p| p.action() != e.action)
        {
            self.clear_node_repair_notice();
            return;
        }
        if let Some(job) = &state.job {
            match job.rx.try_recv() {
                Ok((pick, result)) => {
                    if Some(pick) == state.current {
                        match &result {
                            Ok(prepared) => {
                                e.error = None;
                                let ready =
                                    super::super::localization::text(ctx, &pick.key("ready"));
                                self.notice = if let Some((_, degrees)) = prepared.angle {
                                    ready.replace("{angle}", &format!("{degrees:.0}"))
                                } else {
                                    ready
                                };
                            }
                            Err(error) => {
                                let error =
                                    error.message(|key| super::super::localization::text(ctx, key));
                                e.error = Some(error.clone());
                                self.notice = format!(
                                    "{}: {error}",
                                    super::super::localization::text(ctx, &pick.key("failed"))
                                );
                            }
                        }
                        e.repair_notice = Some(self.notice.clone());
                        state.ready = Some((pick, result));
                    }
                    state.job = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    state.job = None;
                    state.current = None;
                    e.error = Some(super::super::localization::text(
                        ctx,
                        match e.action {
                            NodeAction::Extend => "node.extend.worker_failed",
                            NodeAction::Angle => "node.angle.worker_failed",
                            NodeAction::Delete => "node.delete_preview.worker_failed",
                            _ => "node.trim.worker_failed",
                        },
                    ));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(pick) = state
            .current
            .filter(|_| state.job.is_none() && state.ready.is_none())
        {
            if RUNNING
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let (tx, rx) = mpsc::channel();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = cancel.clone();
                let snapshot = state.snapshot.clone();
                match std::thread::Builder::new()
                    .name("node-repair-preview".into())
                    .spawn(move || {
                        let _permit = Permit;
                        let result = pick.prepare(&snapshot, &worker_cancel);
                        let _ = tx.send((pick, result));
                    }) {
                    Ok(_) => {
                        state.job = Some(Job { cancel, rx });
                        self.notice = super::super::localization::text(ctx, &pick.key("working"));
                        e.repair_notice = Some(self.notice.clone());
                    }
                    Err(_) => {
                        RUNNING.store(false, Ordering::Release);
                        state.current = None;
                        e.error = Some(super::super::localization::text(
                            ctx,
                            match e.action {
                                NodeAction::Extend => "node.extend.worker_failed",
                                NodeAction::Angle => "node.angle.worker_failed",
                                NodeAction::Delete => "node.delete_preview.worker_failed",
                                _ => "node.trim.worker_failed",
                            },
                        ));
                    }
                }
            }
        }
        if state.job.is_some() || (state.current.is_some() && state.ready.is_none()) {
            ctx.request_repaint_after(Duration::from_millis(20));
        }
        e.trimming = Some(state);
    }
    pub(in crate::app) fn paint_node_trim(&self, painter: &egui::Painter, rect: Rect) {
        let Some(e) = self.node_editor.as_ref() else {
            return;
        };
        let Some(s) = e.trimming.as_ref() else {
            return;
        };
        if !matches!(
            e.action,
            NodeAction::Trim | NodeAction::Extend | NodeAction::Angle | NodeAction::Delete
        ) || !s.snapshot.current(e, self.revision)
        {
            return;
        }
        if let Some((pick, Ok(prepared))) = &s.ready {
            if Some(*pick) == s.current {
                for path in &prepared.overlay {
                    self.paint_overlay_path_styled(
                        painter,
                        rect,
                        path,
                        if prepared.endpoint.is_some() || prepared.angle.is_some() {
                            super::super::ui::TOOL_BLUE
                        } else {
                            Color32::RED
                        },
                        matches!(pick, Request::Delete { .. }),
                    );
                }
                if let Some(path) = &prepared.replacement {
                    self.paint_overlay_path_color(painter, rect, path, super::super::ui::TOOL_BLUE);
                }
                if let Some((pivot, _)) = prepared.angle {
                    painter.circle_stroke(
                        self.screen([pivot.x, pivot.y], rect),
                        9.,
                        Stroke::new(2., ORANGE),
                    );
                }
                if let Some(boundary) = &prepared.boundary {
                    self.paint_overlay_path_color(painter, rect, boundary, ORANGE);
                }
            }
        }
    }
}
