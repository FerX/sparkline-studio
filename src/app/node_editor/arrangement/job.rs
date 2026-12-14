//! One cancellable immutable arrangement proposal at a time; no UI-side solving.
#[cfg(test)]
mod bulk_tests;
#[cfg(test)]
mod commit_tests;
#[cfg(test)]
mod handle_tests;
#[cfg(test)]
mod join_tests;
#[cfg(test)]
mod refine_tests;
use super::*;
use crate::commands::node_editing::{
    bulk as selected, handles, joining, precision, refining, topology,
};
use std::sync::{atomic::Ordering, mpsc, Arc};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum Request {
    Commit,
    Arrange(Operation),
    Precision(precision::Operation),
    Handles(crate::nodes::handles::Operation),
    Joining(joining::Operation),
    Topology(topology::Operation),
    Bulk(selected::Operation),
    Refine(refining::Operation),
}

impl Request {
    fn working_key(self) -> &'static str {
        match self {
            Self::Commit => "node.commit.working",
            Self::Arrange(_) => "node.arrange.working",
            Self::Precision(_) => "node.precision.working",
            Self::Handles(_) => "node.handles.working",
            Self::Joining(_) => "node.joining.working",
            Self::Topology(_) => "node.topology.working",
            Self::Bulk(_) => "node.bulk.working",
            Self::Refine(_) => "node.refine.working",
        }
    }
    fn done_key(self) -> &'static str {
        match self {
            Self::Commit => "node.commit.done",
            Self::Arrange(_) => "node.arrange.done",
            Self::Precision(_) => "node.precision.done",
            Self::Handles(_) => "node.handles.done",
            Self::Joining(_) => "node.joining.done",
            Self::Topology(_) => "node.topology.done",
            Self::Bulk(_) => "node.bulk.done",
            Self::Refine(_) => "node.refine.done",
        }
    }
    fn invalid_key(self) -> &'static str {
        match self {
            Self::Commit => "node.notice.failed",
            Self::Arrange(_) => "node.arrange.invalid",
            Self::Precision(_) => "node.precision.invalid",
            Self::Handles(_) => "node.handles.invalid",
            Self::Joining(_) => "node.joining.invalid",
            Self::Topology(_) => "node.topology.invalid",
            Self::Bulk(_) => "node.bulk.invalid",
            Self::Refine(_) => "node.refine.invalid",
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
#[derive(Clone)]
struct Source {
    owner: u64,
    model: NodeModel,
    selected: BTreeSet<NodeId>,
}
struct Snapshot {
    revision: u64,
    document: crate::document::Document,
    sources: BTreeMap<u64, Source>,
    baselines: BTreeMap<u64, NodeModel>,
    owners: BTreeSet<u64>,
    reference: Option<Reference>,
    reference_point: Option<Point>,
    request: Request,
}
impl Snapshot {
    fn current(&self, e: &NodeEditor, revision: u64) -> bool {
        if (!matches!(self.request, Request::Commit) && !e.models_committed())
            || self.revision != revision
            || e.source_revision != revision
            || self.reference != e.arrangement_reference
            || (self.reference_point.is_some() && e.reference_anchor() != self.reference)
            || self.owners.len() != e.objects().count()
        {
            return false;
        }
        e.objects().all(|(owner, model, selected)| {
            self.owners.contains(&owner)
                && e.committed_model(owner) == self.baselines.get(&owner)
                && match self.sources.get(&owner) {
                    Some(source) => model == &source.model && selected == &source.selected,
                    None => selected.is_empty() && Some(model) == self.baselines.get(&owner),
                }
        })
    }
    fn prepare(&self, cancel: &AtomicBool) -> Result<Output, String> {
        let mut models = Vec::new();
        let mut selections = BTreeMap::new();
        let mut joining_proposal = None;
        let mut removed = BTreeSet::new();
        let mut receiver = None;
        let mut report = None;
        let mut focus = None;
        let mut crossings = Vec::new();
        let targets = match self.request {
            Request::Commit => {
                models = self
                    .sources
                    .values()
                    .filter(|s| self.baselines.get(&s.owner) != Some(&s.model))
                    .map(|s| (s.owner, s.model.clone()))
                    .collect();
                None
            }
            Request::Precision(operation) => {
                let sources: Vec<_> = self
                    .sources
                    .values()
                    .map(|s| (s.owner, s.model.clone(), s.selected.clone()))
                    .collect();
                models = precision::prepare(&sources, operation, cancel)
                    .map_err(|_| "node.precision.invalid".to_string())?;
                None
            }
            Request::Joining(operation) => {
                let sources: Vec<_> = self
                    .sources
                    .values()
                    .map(|s| (s.owner, s.model.clone(), s.selected.clone()))
                    .collect();
                let prepared = joining::prepare(&self.document, &sources, operation, cancel)?;
                models = prepared.models;
                for (owner, _) in &models {
                    selections.insert(*owner, BTreeSet::new());
                }
                removed = prepared.removed;
                receiver = prepared.receiver;
                joining_proposal = prepared.proposal;
                None
            }
            Request::Handles(operation) => {
                let sources: Vec<_> = self
                    .sources
                    .values()
                    .map(|s| (s.owner, s.model.clone(), s.selected.clone()))
                    .collect();
                models = handles::prepare(&sources, operation, cancel)
                    .map_err(|_| "node.handles.invalid".to_string())?;
                None
            }
            Request::Topology(operation) => {
                let sources: Vec<_> = self
                    .sources
                    .values()
                    .map(|s| (s.owner, s.model.clone(), s.selected.clone()))
                    .collect();
                let result = topology::prepare(&sources, operation, cancel)
                    .map_err(|_| "node.topology.invalid".to_string())?;
                models = result.models;
                selections = result.selections;
                None
            }
            Request::Bulk(operation) => {
                let sources: Vec<_> = self
                    .sources
                    .values()
                    .map(|s| (s.owner, s.model.clone(), s.selected.clone()))
                    .collect();
                let result = selected::prepare(&sources, operation, cancel)
                    .map_err(|_| "node.bulk.invalid".to_string())?;
                models = result.models;
                selections = result.selections;
                None
            }
            Request::Refine(operation) => {
                let sources: Vec<_> = self
                    .sources
                    .values()
                    .map(|s| (s.owner, s.model.clone(), s.selected.clone()))
                    .collect();
                let result =
                    refining::prepare(&sources, operation, cancel).map_err(|e| match e {
                        crate::nodes::refining::ReduceError::OverTolerance(bound) => {
                            format!("node.refine.over_tolerance\t{bound:.3}")
                        }
                        crate::nodes::refining::ReduceError::Node(
                            crate::nodes::NodeError::InsufficientNodes,
                        ) => "node.refine.need_more".to_string(),
                        crate::nodes::refining::ReduceError::Node(
                            crate::nodes::NodeError::EndpointRequired,
                        ) => "node.refine.open_end".to_string(),
                        crate::nodes::refining::ReduceError::Node(
                            crate::nodes::NodeError::TooComplex,
                        ) => "node.refine.too_complex".to_string(),
                        _ => "node.refine.invalid".to_string(),
                    })?;
                models = result.models;
                selections = result.selections;
                report = result.report;
                focus = result.focus;
                crossings = result.crossings;
                None
            }
            Request::Arrange(operation) => {
                let anchors = self
                    .sources
                    .values()
                    .flat_map(|s| {
                        s.selected.iter().map(move |id| {
                            s.model
                                .node(*id)
                                .map(|n| Anchor {
                                    owner: s.owner,
                                    id: *id,
                                    point: n.anchor,
                                })
                                .map_err(|_| "node.arrange.invalid".to_string())
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Some(
                    arrangement::targets(anchors, operation, self.reference_point, cancel)
                        .map_err(|_| "node.arrange.invalid".to_string())?
                        .into_iter()
                        .map(|a| ((a.owner, a.id), a.point))
                        .collect::<BTreeMap<_, _>>(),
                )
            }
        };
        if let Some(targets) = targets {
            for source in self.sources.values() {
                if cancel.load(Ordering::Acquire) {
                    return Err("node.arrange.cancelled".into());
                }
                let mut model = source.model.clone();
                for (index, id) in source.selected.iter().enumerate() {
                    if index % 256 == 0 && cancel.load(Ordering::Acquire) {
                        return Err("node.arrange.cancelled".into());
                    }
                    model
                        .move_anchor(
                            *id,
                            *targets
                                .get(&(source.owner, *id))
                                .ok_or("node.arrange.invalid")?,
                        )
                        .map_err(|_| "node.arrange.invalid".to_string())?;
                }
                if model != source.model {
                    models.push((source.owner, model));
                }
            }
        }
        let proposal = if joining_proposal.is_some() {
            joining_proposal
        } else if models.is_empty() {
            None
        } else {
            Some(
                crate::commands::node_editing::adopt_models(&self.document, &models, cancel)
                    .map_err(|_| "node.arrange.invalid".to_string())?,
            )
        };
        if cancel.load(Ordering::Acquire) {
            return Err("node.arrange.cancelled".into());
        }
        Ok(Output {
            models,
            proposal,
            selections,
            removed,
            receiver,
            report,
            focus,
            crossings,
        })
    }
}
struct Output {
    removed: BTreeSet<u64>,
    receiver: Option<u64>,
    selections: BTreeMap<u64, BTreeSet<NodeId>>,
    models: Vec<(u64, NodeModel)>,
    proposal: Option<crate::commands::Proposal>,
    report: Option<refining::Report>,
    focus: Option<kurbo::Rect>,
    crossings: Vec<kurbo::Point>,
}
pub(in crate::app::node_editor) struct Job {
    snapshot: Arc<Snapshot>,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Result<Output, String>>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Job {
    pub(in crate::app::node_editor) fn source_commit(&self) -> bool {
        matches!(self.snapshot.request, Request::Commit)
    }
    pub(in crate::app::node_editor) fn working_key(&self) -> &'static str {
        self.snapshot.request.working_key()
    }
    fn launch(&mut self) -> Result<(), &'static str> {
        if RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let permit = Permit;
        let worker_cancel = Arc::clone(&self.cancel);
        let input = Arc::clone(&self.snapshot);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("node-arrangement".into())
            .spawn(move || {
                let _permit = permit;
                let _ = tx.send(input.prepare(&worker_cancel));
            })
            .map_err(|_| "node.arrange.worker_failed")?;
        self.rx = Some(rx);
        Ok(())
    }
}

pub(super) fn start(app: &mut Studio, operation: Operation) -> Result<(), &'static str> {
    start_request(app, Request::Arrange(operation))
}
pub(in crate::app::node_editor) fn start_commit(app: &mut Studio) -> Result<(), &'static str> {
    start_request(app, Request::Commit)
}
pub(in crate::app::node_editor) fn start_bulk(
    app: &mut Studio,
    operation: selected::Operation,
) -> Result<(), &'static str> {
    start_request(app, Request::Bulk(operation))
}
pub(in crate::app::node_editor) fn start_refine(
    app: &mut Studio,
    operation: refining::Operation,
) -> Result<(), &'static str> {
    start_request(app, Request::Refine(operation))
}
pub(in crate::app::node_editor) fn start_precision(
    app: &mut Studio,
    operation: precision::Operation,
) -> Result<(), &'static str> {
    start_request(app, Request::Precision(operation))
}
pub(in crate::app::node_editor) fn start_topology(
    app: &mut Studio,
    operation: topology::Operation,
) -> Result<(), &'static str> {
    start_request(app, Request::Topology(operation))
}
pub(in crate::app::node_editor) fn start_handles(
    app: &mut Studio,
    operation: crate::nodes::handles::Operation,
) -> Result<(), &'static str> {
    start_request(app, Request::Handles(operation))
}
pub(in crate::app::node_editor) fn start_joining(
    app: &mut Studio,
    operation: joining::Operation,
) -> Result<(), &'static str> {
    start_request(app, Request::Joining(operation))
}
fn start_request(app: &mut Studio, request: Request) -> Result<(), &'static str> {
    let editor = app.node_editor.as_ref().ok_or("node.arrange.need_two")?;
    if editor.source_revision != app.revision
        || editor.working()
        || editor.drag.is_some()
        || editor.marquee.is_some()
        || (if matches!(request, Request::Commit) {
            editor.models_committed()
        } else {
            !editor.models_committed()
        })
    {
        return Err("node.arrange.finish_gesture");
    }
    let reference_point = if matches!(
        request,
        Request::Commit
            | Request::Precision(_)
            | Request::Handles(_)
            | Request::Joining(_)
            | Request::Topology(_)
            | Request::Bulk(_)
            | Request::Refine(_)
            | Request::Arrange(Operation::Distribute(_))
    ) {
        None
    } else if editor.arrangement_reference.is_some() {
        Some(
            editor
                .reference_anchor()
                .ok_or("node.arrange.stale_reference")?
                .point,
        )
    } else {
        None
    };
    let sources = editor
        .objects()
        .filter(|(_, _, s)| {
            matches!(
                request,
                Request::Commit | Request::Bulk(_) | Request::Refine(_)
            ) || !s.is_empty()
        })
        .map(|(owner, m, s)| {
            (
                owner,
                Source {
                    owner,
                    model: m.clone(),
                    selected: s.clone(),
                },
            )
        })
        .collect();
    let snapshot = Arc::new(Snapshot {
        revision: app.revision,
        document: app.doc.clone(),
        sources,
        baselines: editor
            .objects()
            .map(|(owner, _, _)| {
                (
                    owner,
                    editor
                        .committed_model(owner)
                        .expect("retained owner")
                        .clone(),
                )
            })
            .collect(),
        owners: editor.objects().map(|(id, _, _)| id).collect(),
        reference: editor.arrangement_reference,
        reference_point,
        request,
    });
    let cancel = Arc::new(AtomicBool::new(false));
    app.notice = app.notice_text(request.working_key());
    let editor = app.node_editor.as_mut().unwrap();
    editor.arrangement_job = Some(Job {
        snapshot,
        cancel,
        rx: None,
    });
    editor.error = None;
    editor.hover = None;
    if !matches!(request, Request::Commit) {
        editor.action = NodeAction::Select;
    }
    app.tool = Tool::Select;
    Ok(())
}

impl Studio {
    pub(in crate::app) fn node_arrangement_update(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.node_editor.take() else {
            return;
        };
        let Some(mut job) = editor.arrangement_job.take() else {
            self.node_editor = Some(editor);
            return;
        };
        if job.source_commit() && !job.snapshot.current(&editor, self.revision) {
            // The captured owner/model boundary is no longer safe to restore.
            self.notice = self.notice_text("node.arrange.stale");
            return;
        }
        let failure = if !job.snapshot.current(&editor, self.revision) {
            Some("node.arrange.stale")
        } else {
            let launch_failure = if job.rx.is_none() {
                job.launch().err()
            } else {
                None
            };
            if let Some(key) = launch_failure {
                if job.source_commit() {
                    editor.rollback();
                }
                let message = self.notice_text(key);
                editor.error = Some(message.clone());
                self.notice = message;
                self.node_editor = Some(editor);
                return;
            }
            let result = job
                .rx
                .as_ref()
                .map(|rx| rx.try_recv())
                .unwrap_or(Err(mpsc::TryRecvError::Empty));
            match result {
                Err(mpsc::TryRecvError::Empty) => {
                    editor.arrangement_job = Some(job);
                    self.node_editor = Some(editor);
                    ctx.request_repaint_after(Duration::from_millis(20));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => Some("node.arrange.worker_failed"),
                Ok(Err(error)) if job.source_commit() => {
                    editor.rollback();
                    editor.error = Some(error.clone());
                    self.fail_notice("node.notice.failed", error);
                    self.node_editor = Some(editor);
                    return;
                }
                Ok(Err(error)) if matches!(job.snapshot.request, Request::Joining(_)) => {
                    let detail = if error.starts_with("node.") {
                        self.notice_text(&error)
                    } else {
                        error
                    };
                    self.fail_notice("node.joining.invalid", detail);
                    editor.error = Some(self.notice.clone());
                    self.node_editor = Some(editor);
                    return;
                }
                Ok(Err(error)) if matches!(job.snapshot.request, Request::Refine(_)) => {
                    let (key, value) = error.split_once('\t').unwrap_or((&error, ""));
                    let message = self.notice_text(key).replace("{value}", value);
                    editor.error = Some(message.clone());
                    self.notice = message;
                    self.node_editor = Some(editor);
                    return;
                }
                Ok(Err(_)) => Some(job.snapshot.request.invalid_key()),
                Ok(Ok(output)) => {
                    // Freshness precedes the sole document replacement; all source validation ran in the worker.
                    let topology_changed = matches!(
                        job.snapshot.request,
                        Request::Topology(_)
                            | Request::Joining(_)
                            | Request::Bulk(_)
                            | Request::Refine(_)
                    ) && (!output.models.is_empty()
                        || !output.selections.is_empty());
                    if let Some(proposal) = output.proposal {
                        let models: BTreeMap<_, _> = output.models.into_iter().collect();
                        let before = std::mem::replace(&mut self.doc, proposal.document);
                        self.commit_change(before);
                        if let Some(receiver) = output.receiver {
                            editor.activate(receiver);
                            editor
                                .peers
                                .retain(|p| !output.removed.contains(&p.object_id));
                            self.selection.retain(|id| !output.removed.contains(id));
                            self.selected = Some(receiver);
                        }
                        editor.each_object(|e| {
                            if let Some(model) = models.get(&e.object_id) {
                                e.model = model.clone();
                                e.committed = model.clone();
                            }
                        });
                        editor.source_revision = self.revision;
                    }
                    editor.each_object(|e| {
                        if let Some(ids) = output.selections.get(&e.object_id) {
                            e.selected = ids.clone();
                        }
                    });
                    if topology_changed {
                        editor.arrangement_reference = None;
                    }
                    editor.error = None;
                    // Marks describe the geometry of this result only.
                    editor.crossing_marks = output.crossings;
                    if let Some(focus) = output.focus {
                        self.frame_page_area(focus);
                    }
                    let published = editor.publication_notice.take();
                    self.notice = match output.report {
                        Some(refining::Report::Reduced { removed, deviation }) => self
                            .notice_text(if removed == 0 {
                                "node.refine.reduced_none"
                            } else {
                                "node.refine.reduced"
                            })
                            .replace("{count}", &removed.to_string())
                            .replace("{value}", &format!("{deviation:.3}")),
                        Some(refining::Report::Defects {
                            open_ends,
                            duplicates,
                            spans,
                        }) => {
                            let nodes = self
                                .notice_text(if open_ends + duplicates == 0 {
                                    "node.refine.defects_none"
                                } else {
                                    "node.refine.defects"
                                })
                                .replace("{open}", &open_ends.to_string())
                                .replace("{duplicates}", &duplicates.to_string());
                            let spans = match spans {
                                Some((0, 0)) => self.notice_text("node.refine.spans_none"),
                                Some((crossings, overlaps)) => self
                                    .notice_text("node.refine.spans")
                                    .replace("{crossings}", &crossings.to_string())
                                    .replace("{overlaps}", &overlaps.to_string()),
                                None => self.notice_text("node.refine.spans_skipped"),
                            };
                            format!("{nodes} {spans}")
                        }
                        Some(refining::Report::SoftMoved { followers }) => self
                            .notice_text("node.refine.soft_moved")
                            .replace("{count}", &followers.to_string()),
                        Some(refining::Report::Spans { count, extracted }) => self
                            .notice_text(match (count, extracted) {
                                (0, _) => "node.refine.spans_unselected",
                                (_, true) => "node.refine.spans_extracted",
                                (_, false) => "node.refine.spans_duplicated",
                            })
                            .replace("{count}", &count.to_string()),
                        Some(refining::Report::Crossings {
                            inserted,
                            overlaps,
                            unclear,
                        }) => {
                            let mut text = self
                                .notice_text(if inserted == 0 {
                                    "node.refine.crossings_none"
                                } else {
                                    "node.refine.crossings"
                                })
                                .replace("{count}", &inserted.to_string());
                            if overlaps + unclear > 0 {
                                text.push(' ');
                                text.push_str(
                                    &self
                                        .notice_text("node.refine.crossings_left")
                                        .replace("{overlaps}", &overlaps.to_string())
                                        .replace("{unclear}", &unclear.to_string()),
                                );
                            }
                            text
                        }
                        None => published
                            .filter(|_| job.source_commit())
                            .unwrap_or_else(|| self.notice_text(job.snapshot.request.done_key())),
                    };
                    None
                }
            }
        };
        if let Some(key) = failure {
            if job.source_commit() {
                editor.rollback();
            }
            let message = self.notice_text(key);
            editor.error = Some(message.clone());
            self.notice = message;
        }
        self.node_editor = Some(editor);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, selected, wait};
    use super::*;
    use crate::commands::{Alignment, Axis};
    #[test]
    fn reverse_remaps_selected_source_identity_and_publishes_both_owners_once() {
        let mut app = fixture();
        selected(&mut app, &[(0, 1), (1, 1)]);
        let before = app.doc.clone();
        let originals: BTreeMap<_, _> = app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .map(|(o, m, ids)| (o, m.node(*ids.first().unwrap()).unwrap().anchor))
            .collect();
        let owner = *originals.keys().next().unwrap();
        app.node_editor.as_mut().unwrap().arrangement_reference = Some(Reference {
            owner,
            id: NodeId {
                subpath: 0,
                index: 1,
            },
            point: originals[&owner],
        });
        start_topology(&mut app, topology::Operation::Reverse).unwrap();
        wait(&mut app);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app
            .node_editor
            .as_ref()
            .unwrap()
            .arrangement_reference
            .is_none());
        for (o, m, ids) in app.node_editor.as_ref().unwrap().objects() {
            assert_eq!(ids.first().unwrap().index, 3);
            assert_eq!(m.node(*ids.first().unwrap()).unwrap().anchor, originals[&o]);
        }
        for (a, b) in app.doc.objects.iter().zip(&before.objects) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.location, b.location);
            assert_eq!(a.layer_id, b.layer_id);
        }
        assert_eq!(app.doc.groups, before.groups);
        let after = app.doc.clone();
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }
    #[test]
    fn start_no_op_invalid_last_owner_and_cancellation_preserve_source_and_history() {
        for case in 0..3 {
            let mut app = fixture();
            selected(&mut app, &[(0, 0)]);
            let before = app.doc.clone();
            if case == 1 {
                app.node_editor.as_mut().unwrap().peers[0]
                    .selected
                    .insert(NodeId {
                        subpath: 0,
                        index: 9999,
                    });
            }
            start_topology(
                &mut app,
                if case == 0 {
                    topology::Operation::SetStart
                } else {
                    topology::Operation::Reverse
                },
            )
            .unwrap();
            if case == 2 {
                app.node_workbench_escape();
            }
            wait(&mut app);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn ready_result_is_rejected_when_revision_selection_model_reference_or_owners_change() {
        for condition in 0..5 {
            let mut app = fixture();
            selected(&mut app, &[(0, 0), (1, 0)]);
            app.apply_artwork(ArtworkCommand::Align {
                axis: Axis::Vertical,
                alignment: Alignment::Start,
            });
            let e = app.node_editor.as_mut().unwrap();
            let job = e.arrangement_job.as_mut().unwrap();
            let output = job.snapshot.prepare(&AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            job.rx = Some(rx);
            tx.send(output).unwrap();
            match condition {
                0 => app.changed(),
                1 => app.node_editor.as_mut().unwrap().selected.clear(),
                2 => {
                    app.node_editor
                        .as_mut()
                        .unwrap()
                        .model
                        .move_anchor(
                            NodeId {
                                subpath: 0,
                                index: 0,
                            },
                            Point::new(13., 14.),
                        )
                        .unwrap();
                }
                3 => {
                    app.node_editor.as_mut().unwrap().arrangement_reference = Some(Reference {
                        owner: 1,
                        id: NodeId {
                            subpath: 0,
                            index: 0,
                        },
                        point: Point::new(10., 10.),
                    })
                }
                _ => {
                    app.node_editor.as_mut().unwrap().peers.pop();
                }
            }
            let before = app.doc.clone();
            let model = app.node_editor.as_ref().unwrap().model.clone();
            app.node_arrangement_update(&egui::Context::default());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            let e = app.node_editor.as_ref().unwrap();
            assert!(e.error.is_some());
            assert!(e.arrangement_job.is_none());
            assert_eq!(e.model, model);
        }
    }
    #[test]
    fn invalid_last_selected_owner_never_partially_publishes_the_first() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (1, 0)]);
        app.node_editor.as_mut().unwrap().peers[0]
            .selected
            .insert(NodeId {
                subpath: 0,
                index: 9999,
            });
        let before = app.doc.clone();
        app.apply_artwork(ArtworkCommand::AlignCenters);
        wait(&mut app);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.node_editor.as_ref().unwrap().error.is_some());
    }
    #[test]
    fn cancellation_after_launch_and_disconnected_worker_keep_source_and_history() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (1, 0)]);
        let before = app.doc.clone();
        app.apply_artwork(ArtworkCommand::AlignCenters);
        let cancel = Arc::clone(
            &app.node_editor
                .as_ref()
                .unwrap()
                .arrangement_job
                .as_ref()
                .unwrap()
                .cancel,
        );
        app.node_arrangement_update(&egui::Context::default());
        app.node_workbench_escape();
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(!app.node_editor.as_ref().unwrap().working());
        app.apply_artwork(ArtworkCommand::AlignCenters);
        let (tx, rx) = mpsc::channel();
        drop(tx);
        app.node_editor
            .as_mut()
            .unwrap()
            .arrangement_job
            .as_mut()
            .unwrap()
            .rx = Some(rx);
        app.node_arrangement_update(&egui::Context::default());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.node_editor.as_ref().unwrap().error.is_some());
    }
}
