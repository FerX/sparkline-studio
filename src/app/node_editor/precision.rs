//! Compact source-value drafts; publication uses the shared bounded node job.
use super::*;
use crate::commands::node_editing::precision::{self, Operation, Source};

#[derive(Clone, Copy)]
pub(super) enum Request {
    Precision(Operation),
    Handles(crate::nodes::handles::Operation),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Position,
    Offset,
    Incoming,
    Outgoing,
}
pub(super) struct State {
    revision: u64,
    sources: Vec<Source>,
    source_indices: std::collections::BTreeMap<u64, usize>,
    owners: BTreeSet<u64>,
    mode: Mode,
    values: [f64; 2],
    initial: [f64; 2],
    invalid: bool,
}
impl State {
    fn new(editor: &NodeEditor) -> Result<Self, NodeError> {
        let sources: Vec<_> = editor
            .objects()
            .filter(|(_, _, s)| !s.is_empty())
            .map(|(o, m, s)| (o, m.clone(), s.clone()))
            .collect();
        let center = precision::reference(&sources)?;
        Ok(Self {
            revision: editor.source_revision,
            source_indices: sources
                .iter()
                .enumerate()
                .map(|(index, (owner, _, _))| (*owner, index))
                .collect(),
            sources,
            owners: editor.objects().map(|(o, _, _)| o).collect(),
            mode: Mode::Position,
            values: [center.x, center.y],
            initial: [center.x, center.y],
            invalid: false,
        })
    }
    fn current(&self, editor: &NodeEditor) -> bool {
        self.revision == editor.source_revision
            && editor.models_committed()
            && self.owners.len() == editor.objects().count()
            && editor.objects().all(|(o, m, s)| {
                self.owners.contains(&o)
                    && match self
                        .source_indices
                        .get(&o)
                        .map(|index| &self.sources[*index])
                    {
                        Some((_, before, selected)) => before == m && selected == s,
                        None => s.is_empty(),
                    }
            })
    }
    fn polar(&self, side: HandleSide) -> Option<(f64, f64)> {
        if self
            .sources
            .iter()
            .map(|(_, _, ids)| ids.len())
            .sum::<usize>()
            != 1
        {
            return None;
        }
        let (_, m, ids) = self.sources.iter().find(|(_, _, ids)| !ids.is_empty())?;
        precision::handle_polar(m, *ids.first()?, side).ok()
    }
    fn set_mode(&mut self, mode: Mode) {
        let values = match mode {
            Mode::Position => precision::reference(&self.sources).ok().map(|p| [p.x, p.y]),
            Mode::Offset => Some([0., 0.]),
            Mode::Incoming => self.polar(HandleSide::Incoming).map(|(l, a)| [l, a]),
            Mode::Outgoing => self.polar(HandleSide::Outgoing).map(|(l, a)| [l, a]),
        };
        if let Some(values) = values {
            self.mode = mode;
            self.values = values;
            self.initial = values;
            self.invalid = false;
        }
    }
    fn operation(&self) -> Result<Option<Operation>, ()> {
        if self.values == self.initial {
            return Ok(None);
        }
        if self.values.iter().any(|x| !x.is_finite()) {
            return Err(());
        }
        Ok(Some(match self.mode {
            Mode::Position => Operation::Position {
                x: (self.values[0] != self.initial[0]).then_some(self.values[0]),
                y: (self.values[1] != self.initial[1]).then_some(self.values[1]),
            },
            Mode::Offset => Operation::Offset {
                dx: self.values[0],
                dy: self.values[1],
            },
            Mode::Incoming | Mode::Outgoing => {
                if self.values[0] <= f64::EPSILON {
                    return Err(());
                }
                Operation::Handle {
                    side: if self.mode == Mode::Incoming {
                        HandleSide::Incoming
                    } else {
                        HandleSide::Outgoing
                    },
                    length: self.values[0],
                    angle: self.values[1],
                }
            }
        }))
    }
}

pub(super) fn popup_id() -> egui::Id {
    egui::Id::new("node-precision-popup")
}

pub(super) fn button(
    editor: &mut NodeEditor,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
) -> Option<Request> {
    let tr = |key| super::super::localization::text(ctx, key);
    if editor.precision.is_some()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
    {
        editor.precision = None;
        ui.memory_mut(|m| m.close_popup());
        return None;
    }
    let popup = popup_id();
    if editor.precision.is_none() && ui.memory(|m| m.is_popup_open(popup)) {
        ui.memory_mut(|m| m.close_popup());
    }
    let can_begin = editor.precision.is_some()
        || (!editor.working()
            && editor.drag.is_none()
            && editor.marquee.is_none()
            && editor.models_committed()
            && editor.selection_count() > 0);
    let response = super::super::icons::button(
        ui,
        "measure",
        &tr("node.precision.title"),
        can_begin,
        editor.precision.is_some(),
        super::super::ui::TOOL_BLUE,
        Vec2::splat(super::super::ui_metrics::get(ctx).button),
    )
    .on_disabled_hover_text(tr("node.precision.select"));
    if response.clicked() {
        if editor.precision.is_some() {
            ui.memory_mut(|m| m.close_popup());
        } else {
            match State::new(editor) {
                Ok(state) => {
                    editor.precision = Some(state);
                    editor.action = NodeAction::Select;
                    editor.hover = None;
                    editor.error = None;
                    ui.memory_mut(|m| m.open_popup(popup));
                }
                Err(error) => editor.error = Some(node_error_text(error).into()),
            }
        }
    }
    let single = editor.selection_count() == 1;
    let mut submit = false;
    let mut handle_request = None;
    egui::popup::popup_below_widget(
        ui,
        popup,
        &response,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let Some(state) = editor.precision.as_mut() else {
                return;
            };
            ui.set_min_width(260.);
            ui.set_max_width(300.);
            ui.label(tr("node.precision.title"));
            let before = state.mode;
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut state.mode,
                    Mode::Position,
                    tr("node.precision.position"),
                );
                ui.selectable_value(&mut state.mode, Mode::Offset, tr("node.precision.offset"));
            });
            ui.horizontal(|ui| {
                for (mode, side, key) in [
                    (
                        Mode::Incoming,
                        HandleSide::Incoming,
                        "node.precision.incoming",
                    ),
                    (
                        Mode::Outgoing,
                        HandleSide::Outgoing,
                        "node.precision.outgoing",
                    ),
                ] {
                    if ui
                        .add_enabled(
                            state.polar(side).is_some(),
                            egui::Button::new(crate::app::form_controls::selected_text(
                                ui,
                                tr(key),
                                state.mode == mode,
                            ))
                            .selected(state.mode == mode),
                        )
                        .on_disabled_hover_text(tr("node.precision.handle_select"))
                        .clicked()
                    {
                        state.mode = mode;
                    }
                }
            });
            if before != state.mode {
                state.set_mode(state.mode);
            }
            let handle = matches!(state.mode, Mode::Incoming | Mode::Outgoing);
            if !handle {
                ui.small(tr(if state.mode == Mode::Offset {
                    "node.precision.offset_hint"
                } else if single {
                    "node.precision.anchor_hint"
                } else {
                    "node.precision.center_hint"
                }));
            }
            submit = ui.input(|i| i.key_pressed(Key::Enter));
            for index in 0..2 {
                let key = match (state.mode, index) {
                    (Mode::Offset, 0) => "node.precision.dx",
                    (Mode::Offset, _) => "node.precision.dy",
                    (Mode::Incoming | Mode::Outgoing, 0) => "node.precision.length",
                    (Mode::Incoming | Mode::Outgoing, _) => "node.precision.angle",
                    (_, 0) => "X",
                    _ => "Y",
                };
                super::super::form_controls::numeric_row(
                    ui,
                    if key == "X" || key == "Y" {
                        key.into()
                    } else {
                        tr(key)
                    },
                    super::super::numeric_stepper::DragValue::new(&mut state.values[index])
                        .speed(0.1)
                        .suffix(if handle && index == 1 { " °" } else { " mm" })
                        .max_decimals(6),
                );
            }
            ui.small(tr(if handle {
                "node.precision.angle_hint"
            } else {
                "node.precision.keys"
            }));
            if state.invalid {
                ui.colored_label(ui.visuals().error_fg_color, tr("node.precision.invalid"));
            }
            ui.separator();
            ui.collapsing(tr("node.handles.controls"), |ui| {
                let pristine = state.values == state.initial && !state.invalid;
                ui.add_enabled_ui(pristine, |ui| {
                    egui::Grid::new("node-handle-side-controls").show(ui, |ui| {
                        for (side, key) in [
                            (HandleSide::Incoming, "node.precision.incoming"),
                            (HandleSide::Outgoing, "node.precision.outgoing"),
                        ] {
                            let connected = state.sources.iter().all(|(_, model, ids)| {
                                ids.iter().all(|id| model.has_connected_side(*id, side))
                            });
                            ui.label(tr(key));
                            ui.horizontal(|ui| {
                                ui.add_enabled_ui(connected, |ui| {
                                    for (key, operation) in [
                                        (
                                            "node.handles.add",
                                            crate::nodes::handles::Operation::Add(side),
                                        ),
                                        (
                                            "node.handles.retract",
                                            crate::nodes::handles::Operation::Retract(side),
                                        ),
                                    ] {
                                        if ui.button(tr(key)).clicked() {
                                            handle_request = Some(operation);
                                        }
                                    }
                                })
                                .response
                                .on_disabled_hover_text(tr("node.handles.endpoint"));
                            });
                            ui.end_row();
                        }
                    });
                    ui.horizontal(|ui| {
                        for (key, kind) in [
                            ("node.handles.independent", NodeKind::Corner),
                            ("node.handles.smooth", NodeKind::Smooth),
                            ("node.handles.symmetric", NodeKind::Symmetric),
                        ] {
                            if ui.button(tr(key)).clicked() {
                                handle_request =
                                    Some(crate::nodes::handles::Operation::Coupling(kind));
                            }
                        }
                    });
                })
                .response
                .on_disabled_hover_text(tr("node.handles.finish_values"));
            });
        },
    );
    if let Some(operation) = handle_request {
        let state = editor.precision.take()?;
        if !state.current(editor) || state.values != state.initial || state.invalid {
            editor.error = Some(tr("node.arrange.stale"));
            return None;
        }
        ui.memory_mut(|m| m.close_popup());
        return Some(Request::Handles(operation));
    }
    let close = editor.precision.is_some() && !ui.memory(|m| m.is_popup_open(popup));
    if submit || close {
        let state = editor.precision.take()?;
        if !state.current(editor) {
            editor.error = Some(tr("node.arrange.stale"));
            return None;
        }
        match state.operation() {
            Ok(operation) => {
                ui.memory_mut(|m| m.close_popup());
                return operation.map(Request::Precision);
            }
            Err(()) => {
                editor.precision = Some(State {
                    invalid: true,
                    ..state
                });
                ui.memory_mut(|m| m.open_popup(popup));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::arrangement::tests::{fixture, selected, wait};
    use super::*;
    #[test]
    fn global_escape_discards_numeric_draft_before_outside_close_can_submit() {
        for modifiers in [
            egui::Modifiers::NONE,
            egui::Modifiers::CTRL,
            egui::Modifiers::MAC_CMD,
        ] {
            let mut app = fixture();
            selected(&mut app, &[(0, 0)]);
            let before = app.doc.clone();
            let editor = app.node_editor.as_mut().unwrap();
            let selected = editor.selections();
            let mut state = State::new(editor).unwrap();
            state.values[0] += 7.;
            editor.precision = Some(state);
            let ctx = egui::Context::default();
            ctx.memory_mut(|m| m.open_popup(popup_id()));
            for escape in [true, false] {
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
                        egui::CentralPanel::default().show(ctx, |ui| {
                            assert!(button(app.node_editor.as_mut().unwrap(), ui, ctx).is_none());
                        });
                    },
                );
                let editor = app
                    .node_editor
                    .as_ref()
                    .expect("draft cancellation retains node editing");
                assert!(editor.precision.is_none());
                assert_eq!(editor.selections(), selected);
                assert!(!ctx.memory(|m| m.is_popup_open(popup_id())));
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }
    #[test]
    fn escape_inside_numeric_popup_never_dispatches_an_edited_draft() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0)]);
        let e = app.node_editor.as_mut().unwrap();
        let mut state = State::new(e).unwrap();
        state.values[0] += 7.;
        e.precision = Some(state);
        let ctx = egui::Context::default();
        let mut dispatched = None;
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 700.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.memory_mut(|m| m.open_popup(popup_id()));
                        dispatched = button(app.node_editor.as_mut().unwrap(), ui, ctx);
                    });
                },
            );
        };
        frame(Vec::new());
        frame(vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(
            dispatched.is_none(),
            "Escape must never submit the edited draft"
        );
        assert!(
            app.node_editor.as_ref().unwrap().precision.is_none(),
            "Escape discards the numeric draft even with a popup focused"
        );
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn draft_mode_reset_unchanged_axes_stale_and_escape_leave_no_geometry() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (1, 0)]);
        let e = app.node_editor.as_mut().unwrap();
        let mut state = State::new(e).unwrap();
        state.values[0] += 2.;
        assert!(matches!(
            state.operation(),
            Ok(Some(Operation::Position {
                x: Some(_),
                y: None
            }))
        ));
        state.set_mode(Mode::Offset);
        assert_eq!(state.values, [0., 0.]);
        assert!(state.operation().unwrap().is_none());
        state.values = [2., 3.];
        assert!(state.current(e));
        e.selected.clear();
        assert!(!state.current(e));
        selected(&mut app, &[(0, 0)]);
        let before = app.doc.clone();
        let e = app.node_editor.as_mut().unwrap();
        e.precision = Some(State::new(e).unwrap());
        app.node_workbench_escape();
        assert!(app.node_editor.as_ref().unwrap().precision.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn pending_draft_blocks_other_jobs_and_invalid_handle_value_stays_repairable() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0)]);
        let e = app.node_editor.as_mut().unwrap();
        e.precision = Some(State::new(e).unwrap());
        assert!(!super::super::rounding::can_begin(e));
        assert!(super::super::arrangement::job::start_precision(
            &mut app,
            Operation::Offset { dx: 1., dy: 1. }
        )
        .is_err());
        let e = app.node_editor.as_mut().unwrap();
        let id = *e.selected.first().unwrap();
        e.model.set_segment_curve(id, true).unwrap();
        e.committed = e.model.clone();
        let mut state = State::new(e).unwrap();
        state.set_mode(Mode::Outgoing);
        state.values[0] = 0.;
        assert!(state.operation().is_err());
        state.values[0] = 2.;
        assert!(matches!(
            state.operation(),
            Ok(Some(Operation::Handle { length: 2., .. }))
        ));
        state.set_mode(Mode::Position);
        assert!(state.operation().unwrap().is_none());
    }
    #[test]
    fn shared_worker_positions_two_owners_atomically_and_undo_restores_sources() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (1, 0)]);
        let before = app.doc.clone();
        super::super::arrangement::job::start_precision(
            &mut app,
            Operation::Position {
                x: Some(100.),
                y: None,
            },
        )
        .unwrap();
        wait(&mut app);
        assert_ne!(app.doc, before);
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }
    #[test]
    fn precision_job_rejects_stale_source_and_invalid_value_and_no_op_keeps_primitives() {
        for mode in 0..3 {
            let mut app = fixture();
            selected(&mut app, &[(0, 0)]);
            let before = app.doc.clone();
            let op = Operation::Offset {
                dx: if mode == 1 {
                    f64::INFINITY
                } else if mode == 2 {
                    0.
                } else {
                    3.
                },
                dy: 0.,
            };
            super::super::arrangement::job::start_precision(&mut app, op).unwrap();
            if mode == 0 {
                app.changed();
            }
            wait(&mut app);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    fn polar_fixture() -> Studio {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let owner = app.doc.add(
            "Curve",
            Geometry::Path {
                ops: vec![
                    crate::geometry::Op::M([0., 0.]),
                    crate::geometry::Op::C([0., -0.5], [0.8, 0.], [1., 0.]),
                ],
            },
            [0., 0.],
            [10., 10.],
        );
        app.doc
            .add("Peer", Geometry::Rectangle, [30., 30.], [10., 10.]);
        app.select_single(Some(owner));
        app.open_node_editor();
        selected(&mut app, &[(0, 0)]);
        app
    }

    #[test]
    fn shared_polar_worker_keeps_cardinal_axis_peer_and_exact_history() {
        let mut app = polar_fixture();
        let before = app.doc.clone();
        super::super::arrangement::job::start_precision(
            &mut app,
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 8.,
                angle: 180.,
            },
        )
        .unwrap();
        wait(&mut app);
        let node = app
            .node_editor
            .as_ref()
            .unwrap()
            .model
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap();
        assert_eq!(node.outgoing.unwrap().y, node.anchor.y);
        assert!((node.outgoing.unwrap().x - node.anchor.x + 8.).abs() < 1e-12);
        assert_eq!(app.doc.objects[1], before.objects[1]);
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }

    #[test]
    fn full_turn_polar_noop_preserves_existing_redo_and_entire_document() {
        let mut app = polar_fixture();
        let before = app.doc.clone();
        super::super::arrangement::job::start_precision(
            &mut app,
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 7.,
                angle: 90.,
            },
        )
        .unwrap();
        wait(&mut app);
        let changed = app.doc.clone();
        assert_ne!(changed, before);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        selected(&mut app, &[(0, 0)]);
        let undo_count = app.history.undo.len();
        let redo_count = app.history.redo.len();
        assert_eq!(redo_count, 1);
        super::super::arrangement::job::start_precision(
            &mut app,
            Operation::Handle {
                side: HandleSide::Outgoing,
                length: 5.,
                angle: 450.,
            },
        )
        .unwrap();
        wait(&mut app);
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo_count);
        assert_eq!(app.history.redo.len(), redo_count);
        app.node_workbench_history(true);
        assert_eq!(app.doc, changed);
    }
}
