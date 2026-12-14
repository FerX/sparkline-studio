//! One cancellable discovery worker; completed targets never publish document data.
use super::*;
#[cfg(test)]
mod tests;
use std::{
    sync::{mpsc, Arc},
    time::Duration,
};

static RUNNING: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}
struct Snapshot {
    revision: u64,
    handles: bool,
    sources: Vec<SelectedSource>,
}
impl Snapshot {
    fn current(&self, editor: &NodeEditor) -> bool {
        self.revision == editor.source_revision
            && self.handles == editor.show_all_handles
            && self.sources.len() == editor.objects().count()
            && editor
                .objects()
                .zip(&self.sources)
                .all(|((owner, model, selected), source)| {
                    owner == source.0 && *model == source.1 && *selected == source.2
                })
            && editor.models_committed()
    }
}
struct Job {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Vec<Candidate>, NodeError>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
struct Choices {
    targets: Vec<Candidate>,
    index: usize,
}
pub(in crate::app::node_editor) struct State {
    snapshot: Arc<Snapshot>,
    point: Point,
    radius: f64,
    origin: Option<Candidate>,
    steps: i64,
    job: Option<Job>,
    ready: Option<Result<Choices, NodeError>>,
}
impl State {
    pub(in crate::app::node_editor) fn pending(&self) -> bool {
        self.ready.is_none()
    }
    pub(in crate::app::node_editor) fn matches(
        &self,
        e: &NodeEditor,
        point: Point,
        radius: f64,
    ) -> bool {
        e.source_revision == self.snapshot.revision
            && e.show_all_handles == self.snapshot.handles
            && radius.to_bits() == self.radius.to_bits()
            && point.distance(self.point) <= radius * 0.25
    }
    pub(in crate::app::node_editor) fn resolve(
        &self,
        e: &NodeEditor,
        point: Point,
    ) -> Option<(u64, NodeHit)> {
        let choice = self.ready.as_ref()?.as_ref().ok()?;
        let target = *choice.targets.get(choice.index)?;
        let (_, model, selected) = e.objects().find(|(owner, _, _)| *owner == target.owner)?;
        let hit = match target.target {
            DragTarget::Segment(id, _) => {
                let nearest = model.segment(id).ok()?.nearest(point, 1e-9);
                if !nearest.t.is_finite()
                    || !nearest.distance_sq.is_finite()
                    || nearest.distance_sq > self.radius * self.radius
                {
                    return None;
                }
                NodeHit::Segment(id, nearest.t)
            }
            control => {
                if matches!(control, DragTarget::Handle(..))
                    && !e.show_all_handles
                    && !selected.contains(&target_node(control))
                {
                    return None;
                }
                if control.point(model)?.distance_squared(point) > self.radius * self.radius {
                    return None;
                }
                NodeHit::Control(control)
            }
        };
        Some((target.owner, hit))
    }
    fn new(e: &NodeEditor, point: Point, radius: f64, step: i64) -> Self {
        let origin = e.hover.map(|hit| Candidate {
            owner: e.object_id,
            target: match hit {
                NodeHit::Control(t) => t,
                NodeHit::Segment(id, t) => DragTarget::Segment(id, t),
            },
        });
        Self {
            snapshot: Arc::new(Snapshot {
                revision: e.source_revision,
                handles: e.show_all_handles,
                sources: e
                    .objects()
                    .map(|(o, m, s)| (o, m.clone(), s.clone()))
                    .collect(),
            }),
            point,
            radius,
            origin,
            steps: step,
            job: None,
            ready: None,
        }
    }
    fn advance(&mut self, step: i64) {
        if let Some(Ok(choices)) = self.ready.as_mut() {
            if !choices.targets.is_empty() {
                choices.index = shifted(choices.index, step, choices.targets.len());
            }
        } else {
            self.steps = self.steps.saturating_add(step);
        }
    }
    fn poll(&mut self, e: &NodeEditor, ctx: &egui::Context) -> bool {
        if let Some(job) = self.job.take() {
            match job.rx.try_recv() {
                Ok(result) => {
                    if !self.snapshot.current(e) {
                        return false;
                    }
                    self.ready = Some(result.map(|targets| {
                        let current = self
                            .origin
                            .and_then(|o| targets.iter().position(|t| t.same_identity(o)));
                        let index = if targets.is_empty() {
                            0
                        } else if let Some(current) = current {
                            shifted(current, self.steps, targets.len())
                        } else {
                            shifted(
                                0,
                                if self.steps > 0 {
                                    self.steps - 1
                                } else {
                                    self.steps
                                },
                                targets.len(),
                            )
                        };
                        Choices { targets, index }
                    }));
                }
                Err(mpsc::TryRecvError::Empty) => self.job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.ready = Some(Err(NodeError::InvalidParameter))
                }
            }
        }
        if self.ready.is_none()
            && self.job.is_none()
            && RUNNING
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let permit = Permit;
            let snapshot = self.snapshot.clone();
            let point = self.point;
            let radius = self.radius;
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = cancel.clone();
            let context = ctx.clone();
            let (tx, rx) = mpsc::channel();
            match std::thread::Builder::new()
                .name("node-target-discovery".into())
                .spawn(move || {
                    let _permit = permit;
                    let result = candidates(
                        &snapshot.sources,
                        point,
                        radius,
                        snapshot.handles,
                        &worker_cancel,
                    );
                    if !worker_cancel.load(Ordering::Acquire) {
                        let _ = tx.send(result);
                    }
                    context.request_repaint();
                }) {
                Ok(_) => self.job = Some(Job { cancel, rx }),
                Err(_) => self.ready = Some(Err(NodeError::InvalidParameter)),
            }
        }
        if self.pending() {
            ctx.request_repaint_after(Duration::from_millis(20));
        }
        true
    }
}
fn shifted(index: usize, steps: i64, count: usize) -> usize {
    ((index as i64 + steps.rem_euclid(count as i64)) % count as i64) as usize
}

impl Studio {
    pub(in crate::app) fn node_pick_frame(
        &mut self,
        ctx: &egui::Context,
        point: Option<Point>,
        radius: f64,
        eligible: bool,
    ) -> bool {
        let Some(mut editor) = self.node_editor.take() else {
            return false;
        };
        if editor.picking.is_none() {
            if let Some(previous) = editor.picking_notice.take() {
                if self.notice == previous {
                    self.notice = self.notice_text("node.notice.instructions");
                }
            }
        }
        let busy = editor.arrangement_job.is_some()
            || editor.precision.is_some()
            || editor.rounding.is_some()
            || editor.drag.is_some()
            || editor.marquee.is_some();
        if !eligible || busy || point.is_none() || editor.source_revision != self.revision {
            if editor.picking.take().is_some() {
                self.notice = self.notice_text("node.notice.instructions");
                editor.picking_notice = None;
            }
            self.node_editor = Some(editor);
            return false;
        }
        let point = point.unwrap();
        if editor
            .picking
            .as_ref()
            .is_some_and(|s| !s.matches(&editor, point, radius))
        {
            editor.picking = None;
            editor.picking_notice = None;
            self.notice = self.notice_text("node.notice.instructions");
        }
        let (requested, steps) = ctx.input_mut(|i| {
            let mut steps = 0i64;
            let mut requested = false;
            i.events.retain(|event| {
                if let egui::Event::Key {
                    key: Key::Q,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                {
                    if !modifiers.command && !modifiers.ctrl && !modifiers.alt {
                        requested = true;
                        steps = steps.saturating_add(if modifiers.shift { -1 } else { 1 });
                        return false;
                    }
                }
                true
            });
            (requested, steps)
        });
        if requested {
            if editor.release_repair_notice(&self.notice) {
                self.notice = self.notice_text("node.notice.instructions");
            }
            editor.trimming = None;
            if editor
                .picking
                .as_ref()
                .is_some_and(|s| matches!(s.ready, Some(Err(_))))
            {
                editor.picking = None;
            }
            if let Some(state) = editor.picking.as_mut() {
                state.advance(steps);
            } else if editor.models_committed() {
                editor.picking = Some(State::new(&editor, point, radius, steps));
                editor.hover = None;
            }
        }
        let mut pending = false;
        if let Some(mut state) = editor.picking.take() {
            if state.poll(&editor, ctx) {
                pending = state.pending();
                self.notice = if pending {
                    self.notice_text("node.picking.working")
                } else if let Some(Err(error)) = &state.ready {
                    self.notice_text(match error {
                        NodeError::TooComplex => "node.picking.limit",
                        NodeError::Cancelled => "node.picking.cancelled",
                        NodeError::NonFinite => "node.picking.coordinates",
                        _ => "node.picking.failed",
                    })
                } else if let Some(Ok(choices)) = &state.ready {
                    if let Some((owner, hit)) = state.resolve(&editor, point) {
                        let candidate = choices.targets[choices.index];
                        let id = target_node(candidate.target);
                        let name = self
                            .doc
                            .objects
                            .iter()
                            .find(|o| o.id == owner)
                            .map(|o| o.name.as_str())
                            .unwrap_or("");
                        let kind = self.notice_text(match candidate.target {
                            DragTarget::Anchor(_) => "node.picking.anchor",
                            DragTarget::Handle(_, HandleSide::Incoming) => "node.picking.incoming",
                            DragTarget::Handle(_, HandleSide::Outgoing) => "node.picking.outgoing",
                            DragTarget::Segment(..) => "node.picking.segment",
                        });
                        editor.activate(owner);
                        editor.hover = Some(hit);
                        self.notice_text("node.picking.target")
                            .replace("{current}", &(choices.index + 1).to_string())
                            .replace("{total}", &choices.targets.len().to_string())
                            .replace("{owner}", &owner.to_string())
                            .replace("{name}", name)
                            .replace("{kind}", &kind)
                            .replace("{contour}", &(id.subpath + 1).to_string())
                            .replace("{node}", &(id.index + 1).to_string())
                    } else {
                        self.notice_text("node.picking.empty")
                    }
                } else {
                    self.notice_text("node.picking.empty")
                };
                editor.picking_notice = Some(self.notice.clone());
                editor.picking = Some(state);
            } else {
                editor.picking_notice = None;
                self.notice = self.notice_text("node.notice.instructions");
            }
        }
        self.node_editor = Some(editor);
        pending
    }
}
