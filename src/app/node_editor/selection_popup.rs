//! Selection popup composition and its explicit input owner.
use super::*;

pub(super) fn id() -> egui::Id {
    egui::Id::new("node-workbench-selection-popup")
}

/// Width of one column: two 110-point buttons and their spacing.
const COLUMN: f32 = 248.;

#[derive(Default)]
pub(super) struct Requests {
    pub topology: Option<crate::commands::node_editing::topology::Operation>,
    pub bulk: Option<bulk::Request>,
}

pub(super) fn contents(editor: &mut NodeEditor, ui: &mut egui::Ui) -> Requests {
    // Two columns keep every action visible without scrolling on a laptop.
    ui.horizontal_top(|ui| {
        let (bulk, topology) = ui
            .vertical(|ui| {
                ui.set_max_width(COLUMN);
                selection::controls(editor, ui);
                let bulk = bulk::menu(editor, ui);
                (bulk, selection::topology_menu(editor, ui))
            })
            .inner;
        ui.separator();
        let refine = ui
            .vertical(|ui| {
                ui.set_max_width(COLUMN);
                bulk::refine_menu(editor, ui)
            })
            .inner;
        Requests {
            topology,
            bulk: bulk.or(refine),
        }
    })
    .inner
}

pub(super) fn show(
    editor: &mut NodeEditor,
    ui: &mut egui::Ui,
    response: &egui::Response,
) -> Option<Requests> {
    let screen = ui.ctx().screen_rect().shrink(8.);
    let above = (response.rect.top() - screen.top()).clamp(0., screen.height().max(0.));
    let below = (screen.bottom() - response.rect.bottom()).clamp(0., screen.height().max(0.));
    let side = if above > below {
        egui::AboveOrBelow::Above
    } else {
        egui::AboveOrBelow::Below
    };
    let margin = egui::Frame::popup(ui.style()).total_margin().sum().y;
    let height = (above.max(below) - margin).clamp(1., 420.);
    egui::popup::popup_above_or_below_widget(
        ui,
        id(),
        response,
        side,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            egui::ScrollArea::vertical()
                .min_scrolled_height(1.)
                .max_height(height)
                .show(ui, |ui| contents(editor, ui))
                .inner
        },
    )
}

impl Studio {
    pub(in crate::app) fn close_node_passive_popup(&self, ctx: &egui::Context) -> bool {
        let owned = [id(), joining::popup_id(false), joining::popup_id(true)];
        if !ctx.memory(|m| owned.into_iter().any(|id| m.is_popup_open(id))) {
            return false;
        }
        ctx.memory_mut(|m| m.close_popup());
        true
    }

    pub(in crate::app) fn clear_node_orphaned_popups(&self, ctx: &egui::Context) {
        if self.node_editor.is_some() {
            return;
        }
        let numeric = [precision::popup_id(), rounding::popup_id()];
        if !self.close_node_passive_popup(ctx)
            && ctx.memory(|m| numeric.into_iter().any(|id| m.is_popup_open(id)))
        {
            ctx.memory_mut(|m| m.close_popup());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(ctx: &egui::Context) -> Studio {
        let mut app = Studio::initialize(ctx, false, None);
        let first = app
            .doc
            .add("First", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let second = app
            .doc
            .add("Second", Geometry::Rectangle, [60., 20.], [20., 20.]);
        app.select_single(Some(first));
        app.selection.insert(second);
        app.open_node_editor();
        selection::apply(app.node_editor.as_mut().unwrap(), selection::Selection::All);
        app
    }
    #[test]
    fn whole_popup_keeps_every_command_visible_without_scrolling_at_desktop_sizes() {
        use super::super::super::localization::{self, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                for (size, scale) in [
                    (Vec2::new(1536., 760.), 1.25),
                    (Vec2::new(1710., 1017.), 2.),
                ] {
                    for top in [true, false] {
                        let ctx = egui::Context::default();
                        let mut app = fixture(&ctx);
                        let before = app.doc.clone();
                        localization::set_locale(&ctx, locale);
                        ctx.set_visuals(if dark {
                            egui::Visuals::dark()
                        } else {
                            egui::Visuals::light()
                        });
                        ctx.set_pixels_per_point(scale);
                        let screen = Rect::from_min_size(Pos2::ZERO, size);
                        let y = if top { 70. } else { size.y * 0.65 };
                        ctx.memory_mut(|m| m.open_popup(id()));
                        let mut render = || {
                            ctx.run(
                                egui::RawInput {
                                    screen_rect: Some(screen),
                                    ..Default::default()
                                },
                                |ctx| {
                                    egui::CentralPanel::default().show(ctx, |ui| {
                                        let response = ui.put(
                                            Rect::from_min_size(
                                                Pos2::new(40., y),
                                                Vec2::splat(32.),
                                            ),
                                            egui::Button::new("Selection"),
                                        );
                                        show(app.node_editor.as_mut().unwrap(), ui, &response);
                                    });
                                },
                            )
                        };
                        render();
                        render();
                        let output = render();
                        let label_y = |key| {
                            let label = localization::text(&ctx, key);
                            output
                                .shapes
                                .iter()
                                .find_map(|s| match &s.shape {
                                    egui::Shape::Text(t) if t.galley.text() == label => {
                                        Some(t.pos.y + t.galley.size().y * 0.5)
                                    }
                                    _ => None,
                                })
                                .unwrap()
                        };
                        let diff =
                            label_y("node.refine.tolerance") - label_y("node.refine.scale_value");
                        assert!(diff.abs() <= 1., "refinement labels differ by {diff} pt");
                        for key in [
                            "node.selection.all_short",
                            "node.selection.invert_short",
                            "node.selection.contours_short",
                            "node.selection.clear_short",
                            "node.selection.next_short",
                            "node.selection.previous_short",
                            "node.corner",
                            "node.smooth",
                            "node.symmetric",
                            "node.bulk.midpoints",
                            "node.delete",
                            "node.split",
                            "node.topology.reverse_short",
                            "node.topology.start_short",
                            "node.refine.span_extract",
                            "node.refine.soft_move",
                        ] {
                            let label = localization::text(&ctx, key);
                            let matches: Vec<_> = output
                                .shapes
                                .iter()
                                .filter_map(|s| match &s.shape {
                                    egui::Shape::Text(t) if t.galley.text() == label => Some((
                                        s.clip_rect,
                                        Rect::from_min_size(t.pos, t.galley.size()),
                                    )),
                                    _ => None,
                                })
                                .collect();
                            let expected = 1 + usize::from(
                                label == localization::text(&ctx, "node.topology.title"),
                            );
                            assert!(
                                matches.len() >= expected,
                                "missing {key} in {locale:?}/{dark}/{size:?}/{top}"
                            );
                            for (clip, rect) in matches {
                                assert!(clip.contains_rect(rect)&&screen.contains_rect(rect),"{key} clipped: {rect:?}, clip {clip:?}; {locale:?}/{dark}/{size:?}/{top}");
                            }
                        }
                        assert_eq!(app.doc, before);
                        assert!(app.history.undo.is_empty());
                    }
                }
            }
        }
    }
    #[test]
    fn short_viewport_bounds_the_scroll_region_without_changing_source() {
        let ctx = egui::Context::default();
        let mut app = fixture(&ctx);
        let before = app.doc.clone();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 300.));
        ctx.memory_mut(|m| m.open_popup(id()));
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response = ui.put(
                            Rect::from_min_size(Pos2::new(40., 150.), Vec2::splat(32.)),
                            egui::Button::new("Selection"),
                        );
                        show(app.node_editor.as_mut().unwrap(), ui, &response);
                    });
                },
            );
            assert!(output
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::Text(_)))
                .all(|s| screen.contains_rect(s.clip_rect)));
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn first_escape_closes_owned_popup_and_second_follows_existing_node_cancellation() {
        for action in [NodeAction::Select, NodeAction::Trim] {
            let ctx = egui::Context::default();
            let mut app = fixture(&ctx);
            let before = app.doc.clone();
            let selected = app.node_editor.as_ref().unwrap().selections();
            app.node_editor.as_mut().unwrap().action = action;
            ctx.memory_mut(|m| m.open_popup(id()));
            let escape = |app: &mut Studio| {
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
            };
            escape(&mut app);
            let editor = app
                .node_editor
                .as_ref()
                .expect("popup Escape must not leave node editing");
            assert!(!ctx.memory(|m| m.is_popup_open(id())));
            assert_eq!(editor.selections(), selected);
            assert_eq!(editor.action, action);
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: true,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| app.shortcuts(ctx),
            );
            assert_eq!(
                app.node_editor.as_ref().unwrap().action,
                action,
                "held Escape must not close another ownership layer"
            );
            escape(&mut app);
            if action == NodeAction::Select {
                assert!(app.node_editor.is_none());
            } else {
                assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Select);
            }
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn tool_switch_releases_orphaned_selection_popup_without_closing_another_owner() {
        let ctx = egui::Context::default();
        let mut app = fixture(&ctx);
        let before = app.doc.clone();
        ctx.memory_mut(|m| m.open_popup(id()));
        app.activate_tool(Tool::Rectangle);
        assert!(app.node_editor.is_none());
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.shortcuts(ctx));
        assert!(
            !ctx.memory(|m| m.is_popup_open(id())),
            "orphaned node popup must release keyboard ownership"
        );
        let other = egui::Id::new("another-editor-popup");
        ctx.memory_mut(|m| m.open_popup(other));
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.shortcuts(ctx));
        assert!(ctx.memory(|m| m.is_popup_open(other)));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn every_owned_node_popup_is_released_after_tool_switch_only() {
        for owned in [
            id(),
            joining::popup_id(false),
            joining::popup_id(true),
            precision::popup_id(),
            rounding::popup_id(),
        ] {
            let ctx = egui::Context::default();
            let mut app = fixture(&ctx);
            let before = app.doc.clone();
            ctx.memory_mut(|m| m.open_popup(owned));
            app.clear_node_orphaned_popups(&ctx);
            assert!(
                ctx.memory(|m| m.is_popup_open(owned)),
                "live editor retains popup ownership"
            );
            app.activate_tool(Tool::Rectangle);
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.shortcuts(ctx));
            assert!(!ctx.memory(|m| m.is_popup_open(owned)));
            let unrelated = egui::Id::new("unrelated-editor-owner");
            ctx.memory_mut(|m| m.open_popup(unrelated));
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.shortcuts(ctx));
            assert!(ctx.memory(|m| m.is_popup_open(unrelated)));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
}
