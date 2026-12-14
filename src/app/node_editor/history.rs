//! Pointer-independent node history with explicit UI/input ownership.
use super::*;

impl Studio {
    pub(in crate::app) fn node_history_admitted(&self, ctx: &egui::Context) -> bool {
        let Some(e) = self.node_editor.as_ref() else {
            return false;
        };
        ctx.input(|i| i.focused && i.viewport().focused.unwrap_or(true))
            && !ctx.memory(|m| m.any_popup_open())
            && ctx
                .memory(|m| m.focused())
                .is_none_or(|id| egui::text_edit::TextEditState::load(ctx, id).is_none())
            && !self.menu_modal_open()
            && !self.project_io.is_busy()
            && e.source_revision == self.revision
            && e.models_committed()
            && !e.working()
            && e.drag.is_none()
            && e.marquee.is_none()
    }
    pub(in crate::app) fn node_history_request(&mut self, ctx: &egui::Context, redo: bool) -> bool {
        if !self.node_history_admitted(ctx)
            || if redo {
                self.history.redo.is_empty()
            } else {
                self.history.undo.is_empty()
            }
        {
            return false;
        }
        self.node_workbench_history(redo);
        true
    }
    pub(in crate::app) fn node_history_shortcut(&mut self, ctx: &egui::Context) -> bool {
        if !self.node_history_admitted(ctx) {
            return false;
        }
        let action=ctx.input_mut(|i| {
            let index=i.events.iter().position(|e|matches!(e,egui::Event::Key{key:Key::Z,pressed:true,repeat:false,modifiers,..} if modifiers.command && !modifiers.alt))?;
            let egui::Event::Key{modifiers,..}=i.events.remove(index) else {return None;};Some(modifiers.shift)
        });
        action.is_some_and(|redo| self.node_history_request(ctx, redo))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn edited() -> (Studio, crate::document::Document, crate::document::Document) {
        let mut app = super::super::arrangement::tests::fixture();
        let before = app.doc.clone();
        app.node_editor
            .as_mut()
            .unwrap()
            .model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(12., 14.),
            )
            .unwrap();
        app.node_workbench_sync();
        app.finish_node_jobs();
        let after = app.doc.clone();
        assert_eq!(app.history.undo.len(), 1);
        (app, before, after)
    }
    fn key(redo: bool) -> egui::Event {
        egui::Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND
                | if redo {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                },
        }
    }
    fn root_frame(app: &mut Studio, ctx: &egui::Context, mut events: Vec<egui::Event>) {
        events.push(egui::Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000., 700.),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
    }
    #[test]
    fn off_canvas_node_history_is_root_owned_and_reloads_retained_sources() {
        let (mut app, before, after) = edited();
        let ctx = egui::Context::default();
        root_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(990., 690.)),
                key(false),
            ],
        );
        assert_eq!(
            app.doc, before,
            "Undo from the footer must reach node document history"
        );
        assert!(app.node_editor.is_some());
        assert!(app.node_editor.as_ref().unwrap().models_committed());
        root_frame(&mut app, &ctx, vec![key(true)]);
        assert_eq!(app.doc, after);
        assert_eq!(
            app.node_editor.as_ref().unwrap().source_revision,
            app.revision
        );
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use crate::native_menu::Action;
    fn edited() -> (Studio, crate::document::Document) {
        let mut app = super::super::arrangement::tests::fixture();
        let before = app.doc.clone();
        app.node_editor
            .as_mut()
            .unwrap()
            .model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(12., 14.),
            )
            .unwrap();
        app.node_workbench_sync();
        app.finish_node_jobs();
        (app, before)
    }
    fn event(redo: bool) -> egui::Event {
        egui::Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND
                | if redo {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                },
        }
    }
    #[test]
    fn root_plus_canvas_frame_undoes_once_and_native_dispatch_reloads_the_same_owners() {
        let (mut app, _) = edited();
        let middle = app.doc.clone();
        app.node_editor
            .as_mut()
            .unwrap()
            .model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(16., 18.),
            )
            .unwrap();
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.history.undo.len(), 2);
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(100., 100.)),
                    event(false),
                ],
                ..Default::default()
            },
            |ctx| {
                app.shortcuts(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 400.));
                    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                    app.node_workbench_frame(ctx, rect, &response);
                });
            },
        );
        assert_eq!(app.doc, middle);
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::Undo));
        assert!(app.node_editor.is_some());
        assert!(app.dispatch_menu(&ctx, Action::Redo));
        assert_eq!(app.doc, after);
        assert_eq!(
            app.node_editor.as_ref().unwrap().source_revision,
            app.revision
        );
    }
    #[test]
    fn focused_text_keeps_its_shortcut_and_native_menu_does_not_undo_the_document() {
        let (mut app, _) = edited();
        let after = app.doc.clone();
        let ctx = egui::Context::default();
        let id = egui::Id::new("node-text-undo-owner");
        let mut text = "12.375".to_owned();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut text).id(id));
            });
        });
        ctx.memory_mut(|m| m.request_focus(id));
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                events: vec![event(false)],
                ..Default::default()
            },
            |ctx| {
                app.shortcuts(ctx);
                assert!(
                    ctx.input(|i| i.key_pressed(Key::Z)),
                    "text Undo must remain available to its editor"
                );
                assert!(!app.node_history_admitted(ctx));
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut text).id(id));
                });
            },
        );
        assert_eq!(app.doc, after);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.dispatch_menu(&ctx, Action::Undo));
        assert_eq!(app.doc, after);
    }
    #[test]
    fn popup_modal_lost_focus_stale_drag_and_job_block_document_history() {
        for mode in 0..6 {
            let (mut app, _) = edited();
            let after = app.doc.clone();
            let ctx = egui::Context::default();
            match mode {
                0 => ctx.memory_mut(|m| m.open_popup(egui::Id::new("history-popup-owner"))),
                1 => app.about_open = true,
                2 => {}
                3 => app.changed(),
                4 => {
                    app.node_pointer(
                        Point::new(12., 14.),
                        NodePointerPhase::Down,
                        false,
                        false,
                        0.1,
                    );
                    app.finish_node_jobs();
                }
                _ => {
                    super::super::arrangement::job::start_precision(
                        &mut app,
                        crate::commands::node_editing::precision::Operation::Offset {
                            dx: 1.,
                            dy: 0.,
                        },
                    )
                    .unwrap();
                }
            }
            let _ = ctx.run(
                egui::RawInput {
                    focused: mode != 2,
                    events: vec![event(false)],
                    ..Default::default()
                },
                |ctx| app.shortcuts(ctx),
            );
            assert_eq!(app.doc, after, "blocked owner case {mode}");
            assert_eq!(app.history.undo.len(), 1);
            assert!(
                !app.dispatch_menu(&ctx, Action::Undo),
                "menu must obey the same owner case {mode}"
            );
        }
    }
    #[test]
    fn empty_history_and_repeated_or_alt_shortcuts_preserve_selection() {
        let mut app = super::super::arrangement::tests::fixture();
        super::super::arrangement::tests::selected(&mut app, &[(0, 0)]);
        let selected = app.node_editor.as_ref().unwrap().selections();
        let before = app.doc.clone();
        let ctx = egui::Context::default();
        assert!(!app.node_history_request(&ctx, false));
        assert_eq!(app.node_editor.as_ref().unwrap().selections(), selected);
        for (repeat, alt) in [(true, false), (false, true)] {
            let mut key = event(false);
            if let egui::Event::Key {
                repeat: r,
                modifiers,
                ..
            } = &mut key
            {
                *r = repeat;
                modifiers.alt = alt;
            }
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![key],
                    ..Default::default()
                },
                |ctx| app.shortcuts(ctx),
            );
            assert_eq!(app.doc, before);
            assert_eq!(app.node_editor.as_ref().unwrap().selections(), selected);
        }
    }
}
