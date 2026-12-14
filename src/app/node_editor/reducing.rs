//! Node reduction preview: the result is drawn and measured before the one
//! publication. Nothing enters history until Apply.
use super::*;
use crate::commands::node_editing::refining::{
    self, Operation, Prepared, Report, DEFAULT_TOLERANCE_MM, TOLERANCE_RANGE_MM,
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

static WORKER_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Every selected node or nothing.
    Remove,
    /// The selected nodes the tolerance allows.
    Simplify,
}
impl Kind {
    fn operation(self, tolerance: f64) -> Operation {
        match self {
            Self::Remove => Operation::RemoveKeepingShape { tolerance },
            Self::Simplify => Operation::Simplify { tolerance },
        }
    }
    fn title_key(self) -> &'static str {
        match self {
            Self::Remove => "node.reduce.title_remove",
            Self::Simplify => "node.reduce.title_simplify",
        }
    }
}

/// A refusal: the message key and the measured value it reports, if any.
#[derive(Clone, Debug, PartialEq)]
struct Failure {
    key: &'static str,
    value: String,
}
type Output = Result<Prepared, Failure>;

struct Snapshot {
    revision: u64,
    sources: Vec<crate::commands::node_editing::SelectedSource>,
}
impl Snapshot {
    fn current(&self, editor: &NodeEditor, revision: u64) -> bool {
        self.revision == revision
            && editor.source_revision == revision
            && editor.models_committed()
            && editor.objects().count() == self.sources.len()
            && editor
                .objects()
                .zip(&self.sources)
                .all(|((owner, model, selected), source)| {
                    owner == source.0 && model == &source.1 && selected == &source.2
                })
    }
    fn nodes(&self) -> usize {
        self.sources.iter().map(|source| count(&source.1)).sum()
    }
    fn prepare(&self, kind: Kind, tolerance: f64, cancel: &AtomicBool) -> Output {
        refining::prepare(&self.sources, kind.operation(tolerance), cancel).map_err(|error| {
            use crate::nodes::refining::ReduceError;
            match error {
                ReduceError::OverTolerance(bound) => Failure {
                    key: "node.refine.over_tolerance",
                    value: format!("{bound:.3}"),
                },
                ReduceError::Node(NodeError::InsufficientNodes) => Failure {
                    key: "node.refine.need_more",
                    value: String::new(),
                },
                ReduceError::Node(NodeError::EndpointRequired) => Failure {
                    key: "node.refine.open_end",
                    value: String::new(),
                },
                _ => Failure {
                    key: "node.refine.invalid",
                    value: String::new(),
                },
            }
        })
    }
}
fn count(model: &NodeModel) -> usize {
    model.subpaths().iter().map(|path| path.nodes.len()).sum()
}

struct Job {
    tolerance: u64,
    rx: mpsc::Receiver<Output>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        WORKER_RUNNING.store(false, Ordering::Release);
    }
}

pub(super) struct State {
    snapshot: Arc<Snapshot>,
    kind: Kind,
    tolerance: f64,
    job: Option<Job>,
    /// The answer for one exact tolerance; any other tolerance has none yet.
    result: Option<(u64, Output)>,
    commit: bool,
}
impl State {
    fn answer(&self) -> Option<&Output> {
        self.result
            .as_ref()
            .filter(|(tolerance, _)| *tolerance == self.tolerance.to_bits())
            .map(|(_, output)| output)
    }
    fn removed(&self) -> Option<(usize, f64)> {
        match self.answer()?.as_ref().ok()?.report? {
            Report::Reduced { removed, deviation } => Some((removed, deviation)),
            Report::Defects { .. }
            | Report::Crossings { .. }
            | Report::Spans { .. }
            | Report::SoftMoved { .. } => None,
        }
    }
    fn can_apply(&self) -> bool {
        self.removed().is_some_and(|(removed, _)| removed > 0)
    }
}

pub(super) fn can_begin(editor: &NodeEditor) -> bool {
    editor.selection_count() > 0
        && !editor.working()
        && editor.drag.is_none()
        && editor.marquee.is_none()
        && editor.models_committed()
}

pub(super) fn begin(editor: &mut NodeEditor, kind: Kind, tolerance: f64) -> bool {
    if !can_begin(editor) {
        return false;
    }
    let tolerance = if tolerance.is_finite() {
        tolerance.clamp(*TOLERANCE_RANGE_MM.start(), *TOLERANCE_RANGE_MM.end())
    } else {
        DEFAULT_TOLERANCE_MM
    };
    let snapshot = Snapshot {
        revision: editor.source_revision,
        sources: editor
            .objects()
            .map(|(owner, model, selected)| (owner, model.clone(), selected.clone()))
            .collect(),
    };
    editor.hover = None;
    editor.error = None;
    editor.action = NodeAction::Select;
    editor.reducing = Some(State {
        snapshot: Arc::new(snapshot),
        kind,
        tolerance,
        job: None,
        result: None,
        commit: false,
    });
    true
}

/// Presses Apply on an open preview: the panel button's own flag.
pub(super) fn press_apply(editor: &mut NodeEditor) -> bool {
    editor
        .reducing
        .as_mut()
        .map(|state| state.commit = true)
        .is_some()
}

/// The previewed model of one edited object, when the answer for the written
/// tolerance changes it.
pub(super) fn preview(editor: &NodeEditor, owner: u64) -> Option<&NodeModel> {
    let prepared = editor.reducing.as_ref()?.answer()?.as_ref().ok()?;
    prepared
        .models
        .iter()
        .find(|(id, _)| *id == owner)
        .map(|(_, model)| model)
}

/// The nodes the preview keeps selected in one edited object.
pub(super) fn preview_selection(editor: &NodeEditor, owner: u64) -> Option<&BTreeSet<NodeId>> {
    editor
        .reducing
        .as_ref()?
        .answer()?
        .as_ref()
        .ok()?
        .selections
        .get(&owner)
}

/// Polls the worker, starts the next calculation and publishes on Apply.
/// Returns the notice of a completed publication.
fn poll(editor: &mut NodeEditor, revision: u64, ctx: &egui::Context) -> Option<(usize, f64)> {
    let mut state = editor.reducing.take()?;
    if !state.snapshot.current(editor, revision) {
        editor.error = Some(super::super::localization::text(ctx, "node.arrange.stale"));
        return None;
    }
    let tolerance = state.tolerance.to_bits();
    if let Some(job) = state.job.as_ref() {
        if job.tolerance != tolerance {
            job.cancel.store(true, Ordering::Release);
        }
        let completed = match job.rx.try_recv() {
            Ok(output) => Some(output),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Failure {
                key: "node.arrange.worker_failed",
                value: String::new(),
            })),
        };
        if let Some(output) = completed {
            let current = job.tolerance == tolerance;
            state.job = None;
            if current {
                state.result = Some((tolerance, output));
            }
        }
    }
    if state.commit {
        match state.answer() {
            Some(Ok(_)) if state.can_apply() => {
                let report = state.removed();
                let Some((_, Ok(prepared))) = state.result.take() else {
                    unreachable!("the answer was just read")
                };
                let models: BTreeMap<_, _> = prepared.models.into_iter().collect();
                editor.each_object(|e| {
                    if let Some(model) = models.get(&e.object_id) {
                        e.model = model.clone();
                    }
                    if let Some(selected) = prepared.selections.get(&e.object_id) {
                        e.selected = selected.clone();
                    }
                });
                editor.arrangement_reference = None;
                editor.error = None;
                editor.hover = None;
                return report;
            }
            // Nothing to publish for this tolerance: stay open and say why.
            Some(_) => state.commit = false,
            None => {}
        }
    }
    let needs_result = state.answer().is_none();
    if state.job.is_none()
        && needs_result
        && WORKER_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let snapshot = state.snapshot.clone();
        let kind = state.kind;
        match std::thread::Builder::new()
            .name("node-reduction-preview".into())
            .spawn(move || {
                let _permit = Permit;
                let result = snapshot.prepare(kind, f64::from_bits(tolerance), &worker_cancel);
                let _ = tx.send(result);
            }) {
            Ok(_) => {
                state.job = Some(Job {
                    tolerance,
                    rx,
                    cancel,
                })
            }
            Err(_) => {
                WORKER_RUNNING.store(false, Ordering::Release);
                state.result = Some((
                    tolerance,
                    Err(Failure {
                        key: "node.arrange.worker_failed",
                        value: String::new(),
                    }),
                ));
            }
        }
    }
    if state.job.is_some() || needs_result {
        ctx.request_repaint_after(Duration::from_millis(20));
    }
    editor.reducing = Some(state);
    None
}

/// The preview panel: non-modal and movable, so the drawing stays visible.
fn panel(editor: &mut NodeEditor, ctx: &egui::Context) {
    let Some(state) = editor.reducing.as_mut() else {
        return;
    };
    let tr = |key| super::super::localization::text(ctx, key);
    let before = state.snapshot.nodes();
    let mut cancel = false;
    egui::Window::new(tr(state.kind.title_key()))
        .id(egui::Id::new("node-reduction-preview"))
        .frame(super::super::form_controls::review_window_frame(ctx))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        // Starts low and centred; it can be dragged off the part being judged.
        .pivot(egui::Align2::CENTER_BOTTOM)
        .default_pos(ctx.screen_rect().center_bottom() - Vec2::new(0., 96.))
        .show(ctx, |ui| {
            ui.set_width(320.);
            ui.strong(tr(state.kind.title_key()));
            ui.add_space(4.);
            super::super::form_controls::numeric_row(
                ui,
                tr("node.refine.tolerance"),
                super::super::numeric_stepper::DragValue::new(&mut state.tolerance)
                    .speed(0.005)
                    .range(TOLERANCE_RANGE_MM)
                    .suffix(" mm")
                    .max_decimals(3),
            )
            .on_hover_text(tr("node.refine.tolerance_hint"));
            ui.add_space(4.);
            match state.answer() {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr("node.reduce.calculating"));
                    });
                }
                Some(Err(failure)) => {
                    ui.colored_label(ORANGE, tr(failure.key).replace("{value}", &failure.value));
                }
                Some(Ok(_)) => {
                    let (removed, deviation) = state.removed().unwrap_or((0, 0.));
                    if removed == 0 {
                        ui.label(tr("node.reduce.nothing"));
                    } else {
                        ui.label(
                            tr("node.reduce.result")
                                .replace("{before}", &before.to_string())
                                .replace("{after}", &(before - removed).to_string())
                                .replace("{value}", &format!("{deviation:.3}")),
                        );
                    }
                }
            }
            ui.small(tr("node.reduce.help"));
            let actions = super::super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                footer.actions(ui, state.can_apply())
            });
            if actions.apply {
                state.commit = true;
            }
            cancel = actions.cancel;
        });
    ctx.data_mut(|d| d.insert_temp(bulk::tolerance_id(), state.tolerance));
    if cancel {
        editor.reducing = None;
    }
}

impl Studio {
    pub(super) fn node_reducing_update(&mut self, ctx: &egui::Context) {
        let Some(editor) = self.node_editor.as_mut() else {
            return;
        };
        panel(editor, ctx);
        if let Some((removed, deviation)) = poll(editor, self.revision, ctx) {
            self.node_reducing_publish(removed, deviation);
        }
    }
    /// Starts the one publication of a previewed reduction and keeps its counts
    /// as the notice of the commit that follows.
    fn node_reducing_publish(&mut self, removed: usize, deviation: f64) {
        {
            let notice = self
                .notice_text("node.refine.reduced")
                .replace("{count}", &removed.to_string())
                .replace("{value}", &format!("{deviation:.3}"));
            if let Some(editor) = self.node_editor.as_mut() {
                // The commit that follows reports these counts instead of its own text.
                editor.publication_notice = Some(notice.clone());
            }
            self.notice = notice;
            self.node_workbench_sync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::node_editor::arrangement::tests::{fixture, selected, wait};

    fn nodes(app: &Studio) -> Vec<usize> {
        app.node_editor
            .as_ref()
            .unwrap()
            .objects()
            .map(|(_, m, _)| count(m))
            .collect()
    }
    /// Two rectangles with a midpoint on every side, every node selected.
    fn dense() -> Studio {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (0, 2), (1, 0), (1, 2)]);
        arrangement::job::start_bulk(
            &mut app,
            crate::commands::node_editing::bulk::Operation::InsertMidpoints,
        )
        .unwrap();
        wait(&mut app);
        assert_eq!(nodes(&app), [6, 6]);
        app.node_editor.as_mut().unwrap().each_object(|e| {
            e.selected = (0..6).map(|index| NodeId { subpath: 0, index }).collect()
        });
        app
    }
    fn settle(app: &mut Studio, done: impl Fn(&Studio) -> bool) {
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while !done(app) {
            assert!(std::time::Instant::now() < deadline, "preview timed out");
            if let Some(editor) = app.node_editor.as_mut() {
                if let Some((removed, deviation)) = poll(editor, app.revision, &ctx) {
                    app.node_reducing_publish(removed, deviation);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn state(app: &Studio) -> Option<&State> {
        app.node_editor.as_ref().unwrap().reducing.as_ref()
    }

    #[test]
    fn preview_measures_without_touching_document_or_history_and_apply_publishes_once() {
        let mut app = dense();
        let before = app.doc.clone();
        let undo = app.history.undo.len();
        assert!(begin(
            app.node_editor.as_mut().unwrap(),
            Kind::Simplify,
            0.01
        ));
        settle(&mut app, |app| {
            state(app).is_some_and(|s| s.answer().is_some())
        });
        assert_eq!(state(&app).unwrap().removed().unwrap().0, 4);
        assert!(state(&app).unwrap().can_apply());
        let editor = app.node_editor.as_ref().unwrap();
        let owner = editor.object_id;
        assert_eq!(count(preview(editor, owner).unwrap()), 4);
        assert_eq!(preview_selection(editor, owner).unwrap().len(), 4);
        // The preview is display only.
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo);
        assert_eq!(nodes(&app), [6, 6]);

        app.node_editor
            .as_mut()
            .unwrap()
            .reducing
            .as_mut()
            .unwrap()
            .commit = true;
        settle(&mut app, |app| state(app).is_none());
        wait(&mut app);
        assert_eq!(nodes(&app), [4, 4]);
        assert_eq!(app.history.undo.len(), undo + 1);
        // The completed commit keeps the counts of the previewed result.
        let counts = app
            .notice_text("node.refine.reduced")
            .replace("{count}", "4");
        let stem = counts.split("{value}").next().unwrap().to_owned();
        assert!(app.notice.starts_with(&stem), "{}", app.notice);
        assert!(app
            .node_editor
            .as_ref()
            .unwrap()
            .publication_notice
            .is_none());
        assert!(app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .all(|(_, _, ids)| ids.len() == 4));
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }

    #[test]
    fn cancel_and_escape_leave_document_selection_and_history_unchanged() {
        let mut app = dense();
        let before = app.doc.clone();
        let selection = app.node_editor.as_ref().unwrap().selections();
        assert!(begin(
            app.node_editor.as_mut().unwrap(),
            Kind::Simplify,
            0.01
        ));
        settle(&mut app, |app| {
            state(app).is_some_and(|s| s.answer().is_some())
        });
        assert!(app.cancel_node_drag());
        assert!(state(&app).is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.len() == 1);
        assert_eq!(app.node_editor.as_ref().unwrap().selections(), selection);
        assert_eq!(nodes(&app), [6, 6]);
    }

    #[test]
    fn strict_refusal_stays_in_the_panel_with_its_measure_and_cannot_apply() {
        let mut app = fixture();
        selected(&mut app, &[(0, 1)]);
        let before = app.doc.clone();
        assert!(begin(app.node_editor.as_mut().unwrap(), Kind::Remove, 0.05));
        settle(&mut app, |app| {
            state(app).is_some_and(|s| s.answer().is_some())
        });
        let failure = state(&app)
            .unwrap()
            .answer()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .clone();
        assert_eq!(failure.key, "node.refine.over_tolerance");
        assert!(failure.value.parse::<f64>().unwrap() > 0.05);
        assert!(!state(&app).unwrap().can_apply());
        // A pressed Apply is dropped, the panel stays.
        app.node_editor
            .as_mut()
            .unwrap()
            .reducing
            .as_mut()
            .unwrap()
            .commit = true;
        let ctx = egui::Context::default();
        assert!(poll(app.node_editor.as_mut().unwrap(), app.revision, &ctx).is_none());
        assert!(state(&app).is_some_and(|s| !s.commit));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn a_changed_selection_or_tolerance_discards_the_shown_answer() {
        let mut app = dense();
        assert!(begin(
            app.node_editor.as_mut().unwrap(),
            Kind::Simplify,
            0.01
        ));
        settle(&mut app, |app| {
            state(app).is_some_and(|s| s.answer().is_some())
        });
        // Another tolerance has no answer until its own calculation ends.
        app.node_editor
            .as_mut()
            .unwrap()
            .reducing
            .as_mut()
            .unwrap()
            .tolerance = 0.02;
        assert!(state(&app).unwrap().answer().is_none());
        assert!(!state(&app).unwrap().can_apply());
        settle(&mut app, |app| {
            state(app).is_some_and(|s| s.answer().is_some())
        });
        // A changed selection closes the preview with the stale notice.
        app.node_editor.as_mut().unwrap().selected.clear();
        let ctx = egui::Context::default();
        assert!(poll(app.node_editor.as_mut().unwrap(), app.revision, &ctx).is_none());
        assert!(state(&app).is_none());
        assert!(app.node_editor.as_ref().unwrap().error.is_some());
        assert_eq!(nodes(&app), [6, 6]);
    }
}
