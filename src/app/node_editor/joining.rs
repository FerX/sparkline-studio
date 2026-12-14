//! Compact explicit topology choices; A/B and a cross-object receiver are visible.
use super::*;
use crate::{
    commands::node_editing::joining::{self, Operation},
    nodes::joining::Method,
};

pub(super) fn pair(editor: &NodeEditor) -> Option<[(u64, NodeId); 2]> {
    let mut ids: Vec<_> = editor
        .objects()
        .flat_map(|(o, _, s)| s.iter().map(move |id| (o, *id)))
        .collect();
    if ids.len() != 2 {
        return None;
    }
    ids.sort_unstable();
    for (owner, id) in &ids {
        let (_, model, _) = editor.objects().find(|(o, _, _)| o == owner)?;
        let path = model.subpaths().get(id.subpath)?;
        if path.closed || (id.index != 0 && id.index + 1 != path.nodes.len()) {
            return None;
        }
    }
    if ids[0].0 == ids[1].0 && ids[0].1.subpath == ids[1].1.subpath {
        let (_, model, _) = editor.objects().find(|(o, _, _)| *o == ids[0].0)?;
        if model.subpaths()[ids[0].1.subpath].nodes.len() < 3 {
            return None;
        }
    }
    Some([ids[0], ids[1]])
}
fn merge_allowed(editor: &NodeEditor, closing: bool) -> bool {
    if !closing {
        let Some([a, b]) = pair(editor) else {
            return false;
        };
        return a.0 != b.0
            || a.1.subpath != b.1.subpath
            || editor
                .objects()
                .find(|(o, _, _)| *o == a.0)
                .unwrap()
                .1
                .subpaths()[a.1.subpath]
                .nodes
                .len()
                >= 4;
    }
    editor.objects().all(|(_, m, ids)| {
        ids.iter().all(|id| {
            let p = &m.subpaths()[id.subpath];
            p.closed || p.nodes.len() >= 4
        })
    })
}
pub(super) fn popup_id(closing: bool) -> egui::Id {
    egui::Id::new(if closing {
        "node-close-popup"
    } else {
        "node-join-popup"
    })
}

pub(super) fn button(
    editor: &NodeEditor,
    doc: &crate::document::Document,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    closing: bool,
) -> Option<Operation> {
    let tr = |key| super::super::localization::text(ctx, key);
    let popup = popup_id(closing);
    let enabled = if closing {
        selection::can_close(editor)
    } else {
        selection::can_join(editor)
    };
    let response = super::super::icons::button(
        ui,
        if closing { "polygon" } else { "path-join" },
        &tr(if closing { "node.close" } else { "node.join" }),
        enabled,
        ui.memory(|m| m.is_popup_open(popup)),
        super::super::ui::TOOL_BLUE,
        Vec2::splat(super::super::ui_metrics::get(ctx).button),
    );
    let choice = popup.with("receiver");
    if response.clicked() {
        let receiver = pair(editor)
            .map(|p| {
                if p.iter().any(|(o, _)| *o == editor.object_id) {
                    editor.object_id
                } else {
                    p[0].0
                }
            })
            .unwrap_or(editor.object_id);
        ctx.data_mut(|d| d.insert_temp(choice, receiver));
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    let mut request = None;
    egui::popup::popup_below_widget(
        ui,
        popup,
        &response,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(270.);
            ui.set_max_width(340.);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.label(tr(if closing {
                "node.joining.close_title"
            } else {
                "node.joining.join_title"
            }));
            let endpoints = pair(editor);
            let mut receiver = ctx
                .data_mut(|d| d.get_temp::<u64>(choice))
                .unwrap_or(editor.object_id);
            let mut refusal = None;
            if !closing {
                let Some(points) = endpoints else {
                    return;
                };
                for (label, (owner, id)) in ["A", "B"].into_iter().zip(points) {
                    let Some(object) = doc.objects.iter().find(|o| o.id == owner) else {
                        return;
                    };
                    let (_, model, _) = editor.objects().find(|(o, _, _)| *o == owner).unwrap();
                    let point = model.node(id).unwrap().anchor;
                    ui.label(format!("{label} · {}", object.name));
                    ui.small(format!("X {:.6} · Y {:.6} mm", point.x, point.y));
                }
                if points[0].0 != points[1].0 {
                    if !points.iter().any(|(o, _)| *o == receiver) {
                        receiver = points[0].0;
                    }
                    ui.separator();
                    ui.label(tr("node.joining.receiver"));
                    for (owner, _) in points {
                        let object = doc.objects.iter().find(|o| o.id == owner).unwrap();
                        ui.radio_value(&mut receiver, owner, &object.name);
                    }
                    ctx.data_mut(|d| d.insert_temp(choice, receiver));
                    ui.small(tr("node.joining.combine_hint"));
                    refusal = joining::compatibility(
                        doc,
                        receiver,
                        if receiver == points[0].0 {
                            points[1].0
                        } else {
                            points[0].0
                        },
                    )
                    .err();
                }
            } else {
                ui.small(tr("node.joining.close_hint"));
            }
            if let Some(key) = refusal {
                ui.colored_label(ui.visuals().error_fg_color, tr(key));
            }
            ui.separator();
            for (method, key) in [
                (Method::Bridge, "node.joining.bridge"),
                (Method::First, "node.joining.first"),
                (Method::Midpoint, "node.joining.midpoint"),
                (Method::Second, "node.joining.second"),
            ] {
                let enabled = refusal.is_none()
                    && (method == Method::Bridge || merge_allowed(editor, closing));
                if ui
                    .add_enabled(enabled, egui::Button::new(tr(key)))
                    .on_disabled_hover_text(tr("node.joining.cardinality"))
                    .clicked()
                {
                    request = Some(if closing {
                        Operation::Close { method }
                    } else {
                        Operation::Join { method, receiver }
                    });
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        },
    );
    request
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escape_from_join_and_close_preserves_editor_source_and_selection() {
        for closing in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let owner = app
                .doc
                .add("Source", Geometry::Rectangle, [0., 0.], [20., 20.]);
            app.select_single(Some(owner));
            app.open_node_editor();
            selection::apply(app.node_editor.as_mut().unwrap(), selection::Selection::All);
            let before = app.doc.clone();
            let selected = app.node_editor.as_ref().unwrap().selections();
            let mut owned = None;
            for escape in [false, true] {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 900.))),
                        events: if escape {
                            vec![egui::Event::Key {
                                key: Key::Escape,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            }]
                        } else {
                            Vec::new()
                        },
                        ..Default::default()
                    },
                    |ctx| {
                        app.shortcuts(ctx);
                        egui::CentralPanel::default().show(ctx, |ui| {
                            if !escape {
                                let id = popup_id(closing);
                                ctx.memory_mut(|m| m.open_popup(id));
                                owned = Some(id);
                            }
                            if let Some(editor) = &app.node_editor {
                                assert!(button(editor, &app.doc, ui, ctx, closing).is_none());
                            }
                        });
                    },
                );
            }
            let editor = app
                .node_editor
                .as_ref()
                .expect("first Escape must close the popup and retain node editing");
            assert_eq!(editor.selections(), selected);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(!ctx.memory(|m| m.is_popup_open(owned.unwrap())));
            let _ = ctx.run(
                egui::RawInput {
                    events: [false, true]
                        .into_iter()
                        .map(|pressed| egui::Event::Key {
                            key: Key::Escape,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        })
                        .collect(),
                    ..Default::default()
                },
                |ctx| app.shortcuts(ctx),
            );
            assert!(
                app.node_editor.is_none(),
                "second Escape follows normal node exit"
            );
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn receiver_radio_keeps_parent_popup_and_chosen_owner_reaches_the_action() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("Receiver A", Geometry::Rectangle, [0., 0.], [10., 10.]);
        let b = app
            .doc
            .add("Receiver B", Geometry::Rectangle, [20., 0.], [10., 10.]);
        for (i, x) in [(0, 0.), (1, 20.)] {
            let mut p = kurbo::BezPath::new();
            p.move_to((x, 0.));
            p.line_to((x + 10., 0.));
            crate::commands::replace_path(&mut app.doc.objects[i], p).unwrap();
        }
        app.selected = Some(a);
        app.selection = BTreeSet::from([a, b]);
        app.open_node_editor();
        app.node_editor.as_mut().unwrap().each_object(|e| {
            e.selected.insert(NodeId {
                subpath: 0,
                index: usize::from(e.object_id == a),
            });
        });
        let original = app.doc.clone();
        let mut request = None;
        let mut popup = None;
        let mut draw = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 900.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let id = popup_id(false);
                        if popup.is_none() {
                            ui.memory_mut(|m| m.open_popup(id));
                            popup = Some(id);
                        }
                        request =
                            button(app.node_editor.as_ref().unwrap(), &app.doc, ui, ctx, false);
                    });
                },
            )
        };
        draw(Vec::new());
        let output = draw(Vec::new());
        let locate = |output: &egui::FullOutput, label: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        (t.galley.text() == label).then_some(t.pos + t.galley.size() / 2.)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| panic!("Expected rendered command {label}"))
        };
        let radio = locate(&output, "Receiver B");
        draw(vec![
            egui::Event::PointerMoved(radio),
            egui::Event::PointerButton {
                pos: radio,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let output = draw(vec![egui::Event::PointerButton {
            pos: radio,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let action = locate(
            &output,
            &super::super::super::localization::text(&ctx, "node.joining.bridge"),
        );
        draw(vec![
            egui::Event::PointerMoved(action),
            egui::Event::PointerButton {
                pos: action,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        draw(vec![egui::Event::PointerButton {
            pos: action,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(
            request,
            Some(Operation::Join {
                method: Method::Bridge,
                receiver: b
            })
        );
        assert!(!ctx.memory(|m| m.is_popup_open(popup.unwrap())));
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
    }
}
