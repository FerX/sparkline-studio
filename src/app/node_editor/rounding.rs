//! Bounded node-owned rounding preview. Only completed, current intent enters history.
use super::*;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

static WORKER_RUNNING: AtomicBool = AtomicBool::new(false);
type Output = Result<Vec<(u64, NodeModel)>, Failure>;
#[derive(Clone, Debug)]
struct Failure {
    key: &'static str,
    detail: String,
}

struct Snapshot {
    revision: u64,
    selected_count: usize,
    total_nodes: usize,
    sources: BTreeMap<u64, (NodeModel, BTreeSet<NodeId>)>,
}
impl Snapshot {
    fn current(&self, editor: &NodeEditor, revision: u64, compare_models: bool) -> bool {
        self.revision == revision
            && editor.source_revision == revision
            && editor.selection_count() == self.selected_count
            && editor
                .objects()
                .filter(|(_, _, s)| !s.is_empty())
                .all(|(id, m, s)| {
                    self.sources.get(&id).is_some_and(|(before, selected)| {
                        selected == s && (!compare_models || before == m)
                    })
                })
    }
    fn prepare(&self, radius: f64, cancel: &AtomicBool) -> Output {
        let inputs: Vec<_> = self
            .sources
            .values()
            .map(|(m, s)| (m.clone(), s.clone()))
            .collect();
        let models =
            crate::commands::node_editing::rounding::prepare(&inputs, radius, 0.001, cancel)
                .map_err(|error| Failure {
                    key: super::super::modifiers::corner_error_key(&error),
                    detail: error.to_string(),
                })?;
        let nodes = |m: &NodeModel| m.subpaths().iter().map(|p| p.nodes.len()).sum::<usize>();
        let before_nodes: usize = inputs.iter().map(|(m, _)| nodes(m)).sum();
        let after_nodes: usize = models.iter().map(nodes).sum();
        if self.total_nodes - before_nodes + after_nodes > 100_000 {
            return Err(Failure {
                key: "corners.error.limit",
                detail: node_error_text(NodeError::TooComplex).into(),
            });
        }
        Ok(self.sources.keys().copied().zip(models).collect())
    }
}
struct Job {
    radius: u64,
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
    radius: f64,
    job: Option<Job>,
    preview: Option<(u64, Vec<(u64, NodeModel)>)>,
    error: Option<(u64, Failure)>,
    commit: bool,
    open_requested: bool,
}

pub(super) fn can_begin(editor: &NodeEditor) -> bool {
    (1..=256).contains(&editor.selection_count())
        && editor.arrangement_job.is_none()
        && editor.precision.is_none()
        && editor.drag.is_none()
        && editor.marquee.is_none()
        && editor.model == editor.committed
        && editor.peers.iter().all(|p| p.model == p.committed)
}
pub(super) fn begin(editor: &mut NodeEditor) {
    if editor.rounding.is_some() || !can_begin(editor) {
        return;
    }
    let snapshot = Snapshot {
        revision: editor.source_revision,
        selected_count: editor.selection_count(),
        total_nodes: editor
            .objects()
            .map(|(_, m, _)| m.subpaths().iter().map(|p| p.nodes.len()).sum::<usize>())
            .sum(),
        sources: editor
            .objects()
            .filter(|(_, _, s)| !s.is_empty())
            .map(|(id, m, s)| (id, (m.clone(), s.clone())))
            .collect(),
    };
    editor.hover = None;
    editor.action = NodeAction::Select;
    editor.rounding = Some(State {
        snapshot: Arc::new(snapshot),
        radius: editor.rounding_radius,
        job: None,
        preview: None,
        error: None,
        commit: false,
        open_requested: true,
    });
}

pub(super) fn preview(editor: &NodeEditor, owner: u64) -> Option<&NodeModel> {
    let state = editor.rounding.as_ref()?;
    let (radius, models) = state.preview.as_ref()?;
    if *radius != state.radius.to_bits() {
        return None;
    }
    models.iter().find(|(id, _)| *id == owner).map(|(_, m)| m)
}

pub(super) fn poll(editor: &mut NodeEditor, revision: u64, ctx: &egui::Context) {
    let Some(mut state) = editor.rounding.take() else {
        return;
    };
    if !state.snapshot.current(editor, revision, false) {
        editor.error = Some(super::super::localization::text(ctx, "corners.error.stale"));
        return;
    }
    editor.rounding_radius = state.radius;
    let radius = state.radius.to_bits();
    if state
        .error
        .as_ref()
        .is_some_and(|(value, _)| *value != radius)
    {
        state.error = None;
    }
    if let Some(job) = state.job.as_ref() {
        if job.radius != radius {
            job.cancel.store(true, Ordering::Release);
        }
        let completed = match job.rx.try_recv() {
            Ok(output) => Some(output),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Failure {
                key: "node.rounding.worker_failed",
                detail: String::new(),
            })),
        };
        if let Some(output) = completed {
            let current = job.radius == radius;
            state.job = None;
            if current {
                if !state.snapshot.current(editor, revision, true) {
                    editor.error =
                        Some(super::super::localization::text(ctx, "corners.error.stale"));
                    return;
                }
                match output {
                    Ok(models) => {
                        state.preview = Some((radius, models));
                        state.error = None;
                    }
                    Err(error) => {
                        state.preview = None;
                        state.error = Some((radius, error));
                    }
                }
            }
        }
    }
    if state.commit {
        if let Some((value, _)) = &state.error {
            if *value == radius {
                state.commit = false;
                state.open_requested = true;
                editor.rounding = Some(state);
                ctx.request_repaint();
                return;
            }
        }
        if state
            .preview
            .as_ref()
            .is_some_and(|(value, _)| *value == radius)
        {
            if !state.snapshot.current(editor, revision, true) {
                editor.error = Some(super::super::localization::text(ctx, "corners.error.stale"));
                return;
            }
            let models: BTreeMap<_, _> = state
                .preview
                .take()
                .expect("current preview")
                .1
                .into_iter()
                .collect();
            editor.each_object(|e| {
                if let Some(model) = models.get(&e.object_id) {
                    e.model = model.clone();
                    e.selected.clear();
                }
            });
            editor.error = None;
            editor.hover = None;
            return;
        }
    }
    let needs_result = state
        .preview
        .as_ref()
        .is_none_or(|(value, _)| *value != radius)
        && state
            .error
            .as_ref()
            .is_none_or(|(value, _)| *value != radius);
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
        match std::thread::Builder::new()
            .name("node-corner-rounding".into())
            .spawn(move || {
                let _permit = Permit;
                let result = snapshot.prepare(f64::from_bits(radius), &worker_cancel);
                let _ = tx.send(result);
            }) {
            Ok(_) => state.job = Some(Job { radius, rx, cancel }),
            Err(error) => {
                WORKER_RUNNING.store(false, Ordering::Release);
                state.error = Some((
                    radius,
                    Failure {
                        key: "node.rounding.worker_failed",
                        detail: error.to_string(),
                    },
                ));
            }
        }
    }
    if state.job.is_some() || needs_result {
        ctx.request_repaint_after(Duration::from_millis(20));
    }
    editor.rounding = Some(state);
}

pub(super) fn popup_id() -> egui::Id {
    egui::Id::new("node-rounding-popup")
}

pub(super) fn button(editor: &mut NodeEditor, ui: &mut egui::Ui, ctx: &egui::Context) {
    let popup = popup_id();
    if editor.rounding.is_none() && ui.memory(|m| m.is_popup_open(popup)) {
        ui.memory_mut(|m| m.close_popup());
    }
    let response = super::super::icons::button(
        ui,
        "corners",
        &super::super::localization::text(ctx, "node.rounding.title"),
        editor.rounding.is_some() || can_begin(editor),
        editor.rounding.is_some(),
        super::super::ui::TOOL_BLUE,
        Vec2::splat(super::super::ui_metrics::get(ctx).button),
    )
    .on_disabled_hover_text(super::super::localization::text(
        ctx,
        "node.rounding.select",
    ));
    if response.clicked() {
        if ui.memory(|m| m.is_popup_open(popup)) {
            ui.memory_mut(|m| m.close_popup());
        } else {
            begin(editor);
            if let Some(state) = editor.rounding.as_mut() {
                state.commit = false;
                state.open_requested = true;
            }
        }
    }
    if let Some(state) = editor.rounding.as_mut() {
        if state.open_requested {
            ui.memory_mut(|m| m.open_popup(popup));
            state.open_requested = false;
            ctx.request_repaint();
        }
    }
    egui::popup::popup_below_widget(
        ui,
        popup,
        &response,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let Some(state) = editor.rounding.as_mut() else {
                ui.close_menu();
                return;
            };
            ui.set_min_width(240.);
            ui.set_max_width(320.);
            ui.label(super::super::localization::text(ctx, "node.rounding.title"));
            let field = super::super::form_controls::numeric_row(
                ui,
                super::super::localization::text(ctx, "modifier.radius"),
                super::super::numeric_stepper::DragValue::new(&mut state.radius)
                    .speed(0.1)
                    .range(0.001..=1_000_000.)
                    .clamp_existing_to_range(false)
                    .suffix(" mm")
                    .max_decimals(3),
            );
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
                || field.lost_focus()
            {
                state.commit = true;
                ui.close_menu();
            }
            if let Some((value, error)) = &state.error {
                if *value == state.radius.to_bits() {
                    ui.colored_label(ORANGE, super::super::localization::text(ctx, error.key))
                        .on_hover_text(&error.detail);
                }
            } else if preview_pending(state) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(super::super::localization::text(
                        ctx,
                        "node.rounding.calculating",
                    ));
                });
            }
            ui.small(super::super::localization::text(ctx, "node.rounding.help"));
        },
    );
    if !ui.memory(|m| m.is_popup_open(popup)) {
        if let Some(state) = editor.rounding.as_mut() {
            state.commit = true;
        }
    }
}
fn preview_pending(state: &State) -> bool {
    state
        .preview
        .as_ref()
        .is_none_or(|(radius, _)| *radius != state.radius.to_bits())
}

impl Studio {
    pub(super) fn node_rounding_update(&mut self, ctx: &egui::Context) {
        if let Some(editor) = self.node_editor.as_mut() {
            poll(editor, self.revision, ctx);
        }
        self.node_workbench_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn global_escape_cancels_rounding_without_outside_close_publication() {
        for modifiers in [
            egui::Modifiers::NONE,
            egui::Modifiers::CTRL,
            egui::Modifiers::MAC_CMD,
        ] {
            let mut app = app();
            let before = app.doc.clone();
            let selected = app.node_editor.as_ref().unwrap().selections();
            begin(app.node_editor.as_mut().unwrap());
            let ctx = egui::Context::default();
            let mut started = false;
            for escape in [false, true, false] {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 900.))),
                        modifiers,
                        events: if escape {
                            vec![egui::Event::Key {
                                key: Key::Escape,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers,
                            }]
                        } else {
                            Vec::new()
                        },
                        ..Default::default()
                    },
                    |ctx| {
                        app.shortcuts(ctx);
                        app.node_rounding_update(ctx);
                        egui::CentralPanel::default().show(ctx, |ui| {
                            button(app.node_editor.as_mut().unwrap(), ui, ctx);
                        });
                    },
                );
                if !started {
                    assert!(app.node_editor.as_ref().unwrap().rounding.is_some());
                    assert!(ctx.memory(|m| m.is_popup_open(popup_id())));
                    started = true;
                } else {
                    let editor = app
                        .node_editor
                        .as_ref()
                        .expect("rounding cancellation retains nodes");
                    assert!(editor.rounding.is_none());
                    assert_eq!(editor.selections(), selected);
                    assert!(!ctx.memory(|m| m.is_popup_open(popup_id())));
                }
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }
    fn app() -> Studio {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let a = app
            .doc
            .add("First", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let b = app
            .doc
            .add("Second", Geometry::Rectangle, [40., 0.], [20., 20.]);
        app.doc
            .add("Unchanged", Geometry::Rectangle, [80., 0.], [20., 20.]);
        app.selection = BTreeSet::from([a, b]);
        app.selected = Some(a);
        app.open_node_editor();
        let e = app.node_editor.as_mut().unwrap();
        e.selected = BTreeSet::from([NodeId {
            subpath: 0,
            index: 0,
        }]);
        e.peers[0].selected = e.selected.clone();
        app
    }
    fn inject(editor: &mut NodeEditor, radius: f64, output: Output) -> Arc<AtomicBool> {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        tx.send(output).unwrap();
        editor.rounding.as_mut().unwrap().job = Some(Job {
            radius: radius.to_bits(),
            rx,
            cancel: cancel.clone(),
        });
        cancel
    }
    fn wait(app: &mut Studio, done: impl Fn(&Studio) -> bool) {
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            app.node_rounding_update(&ctx);
            if done(app) {
                app.finish_node_jobs();
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "bounded rounding worker did not terminate"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    fn preview_and_escape_never_convert_document_or_add_history() {
        let mut app = app();
        let before = app.doc.clone();
        begin(app.node_editor.as_mut().unwrap());
        wait(&mut app, |app| {
            app.node_editor
                .as_ref()
                .unwrap()
                .rounding
                .as_ref()
                .is_some_and(|s| s.preview.is_some())
        });
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.node_workbench_escape();
        assert!(app.node_editor.as_ref().unwrap().rounding.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn one_commit_rounds_two_owners_and_one_undo_restores_exact_primitives() {
        let mut app = app();
        let before = app.doc.clone();
        begin(app.node_editor.as_mut().unwrap());
        app.node_editor
            .as_mut()
            .unwrap()
            .rounding
            .as_mut()
            .unwrap()
            .commit = true;
        wait(&mut app, |app| {
            app.node_editor.as_ref().unwrap().rounding.is_none()
        });
        assert!(app.node_editor.as_ref().unwrap().error.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert_ne!(app.doc.objects[0], before.objects[0]);
        assert_ne!(app.doc.objects[1], before.objects[1]);
        assert_eq!(app.doc.objects[2], before.objects[2]);
        let after = app.doc.clone();
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }
    #[test]
    fn older_radius_result_cannot_replace_current_preview_or_publish() {
        let mut app = app();
        let before = app.doc.clone();
        let e = app.node_editor.as_mut().unwrap();
        begin(e);
        let state = e.rounding.as_ref().unwrap();
        let old = state.snapshot.prepare(1., &AtomicBool::new(false));
        let current = state.snapshot.prepare(2., &AtomicBool::new(false)).unwrap();
        e.rounding.as_mut().unwrap().preview = Some((2_f64.to_bits(), current.clone()));
        let cancel = inject(e, 1., old);
        poll(e, app.revision, &egui::Context::default());
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(
            e.rounding.as_ref().unwrap().preview.as_ref().unwrap().1,
            current
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn stale_selection_revision_and_changed_model_reject_result_without_overwrite() {
        for condition in 0..3 {
            let mut app = app();
            let before = app.doc.clone();
            let e = app.node_editor.as_mut().unwrap();
            begin(e);
            let output = e
                .rounding
                .as_ref()
                .unwrap()
                .snapshot
                .prepare(2., &AtomicBool::new(false));
            inject(e, 2., output);
            let mut revision = app.revision;
            if condition == 0 {
                e.selected.clear();
            }
            if condition == 1 {
                revision += 1;
            }
            if condition == 2 {
                e.model
                    .move_anchor(
                        NodeId {
                            subpath: 0,
                            index: 0,
                        },
                        Point::new(1., 1.),
                    )
                    .unwrap();
            }
            let latest = e.model.clone();
            poll(e, revision, &egui::Context::default());
            assert!(e.rounding.is_none());
            assert!(e.error.is_some());
            assert_eq!(e.model, latest);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn failed_latest_radius_preserves_all_sources_and_history() {
        let mut app = app();
        let before = app.doc.clone();
        begin(app.node_editor.as_mut().unwrap());
        let state = app.node_editor.as_mut().unwrap().rounding.as_mut().unwrap();
        state.radius = 100.;
        state.commit = true;
        wait(&mut app, |app| {
            app.node_editor
                .as_ref()
                .unwrap()
                .rounding
                .as_ref()
                .is_some_and(|s| s.error.is_some() && !s.commit && s.open_requested)
        });
        assert!(app.node_editor.as_ref().unwrap().error.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        // A rejected value stays editable; correcting it can still commit once.
        let state = app.node_editor.as_mut().unwrap().rounding.as_mut().unwrap();
        state.radius = 2.;
        state.commit = true;
        wait(&mut app, |app| {
            app.node_editor.as_ref().unwrap().rounding.is_none()
        });
        assert_eq!(app.history.undo.len(), 1);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
}
