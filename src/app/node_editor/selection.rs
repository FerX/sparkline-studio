//! Transient anchor selection and admission for explicit topology actions.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Selection {
    All,
    Invert,
    Contours,
    Clear,
    Next(bool),
}

pub(super) fn apply(editor: &mut NodeEditor, action: Selection) {
    if editor.working() || editor.drag.is_some() || editor.marquee.is_some() {
        return;
    }
    editor.picking = None;
    if let Selection::Next(backwards) = action {
        let mut all: Vec<_> = editor
            .objects()
            .flat_map(|(owner, m, _)| {
                m.subpaths()
                    .iter()
                    .enumerate()
                    .flat_map(move |(subpath, p)| {
                        (0..p.nodes.len()).map(move |index| (owner, NodeId { subpath, index }))
                    })
            })
            .collect();
        all.sort_unstable();
        let selected: BTreeSet<_> = editor
            .objects()
            .flat_map(|(owner, _, s)| s.iter().map(move |id| (owner, *id)))
            .collect();
        let current = if backwards {
            selected.first()
        } else {
            selected.last()
        };
        let i = current.and_then(|id| all.iter().position(|other| other == id));
        if !all.is_empty() {
            let index = match (i, backwards) {
                (Some(i), true) => (i + all.len() - 1) % all.len(),
                (Some(i), false) => (i + 1) % all.len(),
                (None, true) => all.len() - 1,
                (None, false) => 0,
            };
            editor.clear_selections();
            editor.activate(all[index].0);
            editor.selected.insert(all[index].1);
        }
        return;
    }
    editor.each_object(|e| apply_local(e, action));
}

fn apply_local(editor: &mut NodeEditor, action: Selection) {
    let all: Vec<_> = editor
        .model
        .subpaths()
        .iter()
        .enumerate()
        .flat_map(|(subpath, p)| (0..p.nodes.len()).map(move |index| NodeId { subpath, index }))
        .collect();
    editor.selected = match action {
        Selection::All => all.into_iter().collect(),
        Selection::Clear => BTreeSet::new(),
        Selection::Invert => all
            .into_iter()
            .filter(|id| !editor.selected.contains(id))
            .collect(),
        Selection::Contours => {
            let contours: BTreeSet<_> = editor.selected.iter().map(|id| id.subpath).collect();
            all.into_iter()
                .filter(|id| contours.contains(&id.subpath))
                .collect()
        }
        Selection::Next(backwards) => {
            let current = if backwards {
                editor.selected.first()
            } else {
                editor.selected.last()
            };
            let index = current.and_then(|id| all.iter().position(|other| other == id));
            if all.is_empty() {
                BTreeSet::new()
            } else {
                let next = match (index, backwards) {
                    (Some(i), true) => (i + all.len() - 1) % all.len(),
                    (Some(i), false) => (i + 1) % all.len(),
                    (None, true) => all.len() - 1,
                    (None, false) => 0,
                };
                BTreeSet::from([all[next]])
            }
        }
    };
}

pub(super) fn can_join(editor: &NodeEditor) -> bool {
    joining::pair(editor).is_some()
}

pub(super) fn can_close(editor: &NodeEditor) -> bool {
    if editor.peers.is_empty()
        && editor
            .selected
            .iter()
            .map(|id| id.subpath)
            .collect::<BTreeSet<_>>()
            .len()
            == 1
    {
        return close_target(editor).is_some();
    }
    let mut any = false;
    for (_, model, selected) in editor.objects() {
        for contour in selected
            .iter()
            .map(|id| id.subpath)
            .collect::<BTreeSet<_>>()
        {
            let Some(p) = model.subpaths().get(contour) else {
                return false;
            };
            if !p.closed {
                if p.nodes.len() < 3 {
                    return false;
                }
                any = true;
            }
        }
    }
    any
}

pub(super) fn close_target(editor: &NodeEditor) -> Option<usize> {
    let first = editor.selected.first()?;
    let p = editor.model.subpaths().get(first.subpath)?;
    (!p.closed
        && p.nodes.len() >= 3
        && editor.selected.iter().all(|id| id.subpath == first.subpath))
    .then_some(first.subpath)
}

#[cfg(test)]
pub(super) fn close(editor: &mut NodeEditor) {
    if !can_close(editor) {
        return;
    }
    editor.edit_selected_objects(|e| {
        let before = e.model.clone();
        for contour in e
            .selected
            .iter()
            .map(|id| id.subpath)
            .collect::<BTreeSet<_>>()
        {
            if e.model.subpaths()[contour].closed {
                continue;
            }
            if let Err(error) = e.model.close_subpath(contour) {
                e.model = before;
                e.error = Some(node_error_text(error).into());
                return;
            }
        }
        e.selected.clear();
        e.error = None;
    });
}

pub(super) fn controls(editor: &mut NodeEditor, ui: &mut egui::Ui) {
    ui.set_min_width(220.);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    ui.strong(super::super::localization::text(
        ui.ctx(),
        "node.selection.menu",
    ));
    egui::Grid::new("node-selection-commands")
        .num_columns(2)
        .show(ui, |ui| {
            for (index, (action, key)) in [
                (Selection::All, "node.selection.all"),
                (Selection::Invert, "node.selection.invert"),
                (Selection::Contours, "node.selection.contours"),
                (Selection::Clear, "node.selection.clear"),
                (Selection::Next(false), "node.selection.next"),
                (Selection::Next(true), "node.selection.previous"),
            ]
            .into_iter()
            .enumerate()
            {
                let label = super::super::localization::text(ui.ctx(), &format!("{key}_short"));
                let hint = super::super::localization::text(ui.ctx(), key);
                if ui
                    .add(
                        egui::Button::new(label)
                            .min_size(Vec2::new(110., ui.spacing().interact_size.y)),
                    )
                    .on_hover_text(hint)
                    .clicked()
                {
                    apply(editor, action);
                    ui.memory_mut(|m| m.close_popup());
                }
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
        });
}

pub(super) fn topology_menu(
    editor: &mut NodeEditor,
    ui: &mut egui::Ui,
) -> Option<crate::commands::node_editing::topology::Operation> {
    use crate::commands::node_editing::topology::Operation;
    let mut requested = None;
    ui.separator();
    ui.strong(super::super::localization::text(
        ui.ctx(),
        "node.topology.title",
    ));
    let one_closed = editor.selection_count() == 1
        && editor.objects().any(|(_, m, ids)| {
            ids.first().is_some_and(|id| {
                m.subpaths()
                    .get(id.subpath)
                    .is_some_and(|p| p.closed && id.index < p.nodes.len())
            })
        });
    egui::Grid::new("node-topology-actions")
        .num_columns(2)
        .show(ui, |ui| {
            for (operation, key, enabled) in [
                (
                    Operation::Reverse,
                    "node.topology.reverse",
                    editor.selection_count() > 0,
                ),
                (Operation::SetStart, "node.topology.start", one_closed),
            ] {
                let label = super::super::localization::text(ui.ctx(), &format!("{key}_short"));
                let hint = super::super::localization::text(ui.ctx(), key);
                let response = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(label)
                            .min_size(Vec2::new(110., ui.spacing().interact_size.y)),
                    )
                    .on_hover_text(hint);
                let response = if operation == Operation::SetStart {
                    let help =
                        super::super::localization::text(ui.ctx(), "node.topology.start_hint");
                    response
                        .on_hover_text(help.clone())
                        .on_disabled_hover_text(help)
                } else {
                    response
                };
                if response.clicked() {
                    requested = Some(operation);
                    ui.memory_mut(|m| m.close_popup());
                }
            }
            ui.end_row();
        });
    requested
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_selection_popup_closes_after_selection_and_topology_activation() {
        for topology in [false, true] {
            let mut app = super::super::arrangement::tests::fixture();
            super::super::arrangement::tests::selected(&mut app, &[(0, 0)]);
            let ctx = egui::Context::default();
            let popup = egui::Id::new("selection-close-regression");
            let mut requested = None;
            let mut draw = |events| {
                ctx.run(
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
                            let anchor = ui.button("Open");
                            egui::popup::popup_below_widget(
                                ui,
                                popup,
                                &anchor,
                                egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                                |ui| {
                                    controls(app.node_editor.as_mut().unwrap(), ui);
                                    requested =
                                        topology_menu(app.node_editor.as_mut().unwrap(), ui);
                                },
                            );
                        });
                    },
                )
            };
            ctx.memory_mut(|m| m.open_popup(popup));
            draw(Vec::new());
            let output = draw(Vec::new());
            let label = super::super::super::localization::text(
                &ctx,
                if topology {
                    "node.topology.reverse_short"
                } else {
                    "node.selection.all_short"
                },
            );
            let pos = output
                .shapes
                .iter()
                .find_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        (t.galley.text() == label).then_some(t.pos + t.galley.size() / 2.)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| {
                    panic!(
                        "visible enabled command {label}; rendered {:?}",
                        output
                            .shapes
                            .iter()
                            .filter_map(|s| if let egui::Shape::Text(t) = &s.shape {
                                Some(t.galley.text())
                            } else {
                                None
                            })
                            .collect::<Vec<_>>()
                    )
                });
            draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            draw(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            assert!(
                !ctx.memory(|m| m.is_popup_open(popup)),
                "completed command must release popup input ownership"
            );
            if topology {
                assert_eq!(
                    requested,
                    Some(crate::commands::node_editing::topology::Operation::Reverse)
                );
            } else {
                assert_eq!(app.node_editor.as_ref().unwrap().selection_count(), 8);
            }
            assert!(app.history.undo.is_empty());
        }
    }
    fn fixture() -> Studio {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.line_to((20., 0.));
        p.line_to((20., 20.));
        p.move_to((40., 0.));
        p.line_to((60., 0.));
        p.line_to((60., 20.));
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let id = app
            .doc
            .add("Compound", Geometry::Rectangle, [0., 0.], [1., 1.]);
        crate::commands::replace_path(app.doc.objects.iter_mut().find(|o| o.id == id).unwrap(), p)
            .unwrap();
        app.selected = Some(id);
        app.open_node_editor();
        app
    }
    #[test]
    fn selection_popup_does_not_inherit_narrow_rail_wrapping() {
        let ctx = egui::Context::default();
        let mut app = fixture();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
                ..Default::default()
            },
            |ctx| {
                egui::Area::new(egui::Id::new("selection-popup-test")).show(ctx, |ui| {
                    ui.set_max_width(32.);
                    controls(app.node_editor.as_mut().unwrap(), ui);
                    topology_menu(app.node_editor.as_mut().unwrap(), ui);
                    assert!(
                        ui.min_rect().height() < 220.,
                        "selection commands must remain compact horizontal rows"
                    );
                    assert!(ui.min_rect().width() >= 200.);
                });
            },
        );
    }
    #[test]
    fn selection_commands_preserve_exact_source_and_history() {
        let mut app = fixture();
        let before = app.doc.clone();
        let revision = app.revision;
        let editor = app.node_editor.as_mut().unwrap();
        apply(editor, Selection::All);
        assert_eq!(editor.selected.len(), 6);
        apply(editor, Selection::Invert);
        assert!(editor.selected.is_empty());
        apply(editor, Selection::Next(false));
        assert_eq!(editor.selected.first().unwrap().index, 0);
        apply(editor, Selection::Contours);
        assert_eq!(editor.selected.len(), 3);
        apply(editor, Selection::Invert);
        assert!(editor.selected.iter().all(|id| id.subpath == 1));
        apply(editor, Selection::Clear);
        apply(editor, Selection::Next(true));
        assert_eq!(
            editor.selected,
            BTreeSet::from([NodeId {
                subpath: 1,
                index: 2
            }])
        );
        apply(editor, Selection::Next(false));
        assert_eq!(
            editor.selected,
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0
            }])
        );
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn repair_admission_distinguishes_endpoints_contours_and_closed_paths() {
        let mut app = fixture();
        let e = app.node_editor.as_mut().unwrap();
        e.selected = BTreeSet::from([
            NodeId {
                subpath: 0,
                index: 0,
            },
            NodeId {
                subpath: 1,
                index: 2,
            },
        ]);
        assert!(can_join(e));
        assert_eq!(close_target(e), None);
        e.selected = BTreeSet::from([
            NodeId {
                subpath: 0,
                index: 1,
            },
            NodeId {
                subpath: 1,
                index: 2,
            },
        ]);
        assert!(!can_join(e));
        e.selected = BTreeSet::from([NodeId {
            subpath: 0,
            index: 1,
        }]);
        assert_eq!(close_target(e), Some(0));
        close(e);
        assert!(e.model.subpaths()[0].closed);
        assert!(e.selected.is_empty());
        e.selected = BTreeSet::from([
            NodeId {
                subpath: 0,
                index: 0,
            },
            NodeId {
                subpath: 0,
                index: 2,
            },
        ]);
        assert!(!can_join(e));
        assert_eq!(close_target(e), None);
    }
    #[test]
    fn close_is_one_transaction_and_undo_restores_open_source() {
        let mut app = fixture();
        let before = app.doc.clone();
        let e = app.node_editor.as_mut().unwrap();
        e.selected = BTreeSet::from([NodeId {
            subpath: 0,
            index: 0,
        }]);
        close(e);
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.history.undo.len(), 1);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
}
