//! Canvas-only pointer feedback. The OS cursor keeps the actual editing hotspot.
use super::*;

fn presentation(editor: &NodeEditor) -> (egui::CursorIcon, Option<(&'static str, bool)>) {
    use egui::CursorIcon;
    if editor.working() {
        return (CursorIcon::Progress, None);
    }
    if editor.marquee.is_some() {
        return (CursorIcon::Crosshair, None);
    }
    if editor.drag.is_some() {
        return (CursorIcon::Grabbing, None);
    }
    if editor.action == NodeAction::Select {
        return (
            if editor.hover.is_some() {
                CursorIcon::Grab
            } else {
                CursorIcon::Default
            },
            None,
        );
    }
    let compatible = if editor.action == NodeAction::Angle {
        matches!(editor.hover,Some(NodeHit::Segment(id,_))
            if matches!(editor.model.segment(id),Ok(kurbo::PathSeg::Line(_))))
    } else if editor.action == NodeAction::Extend {
        editor.extend_target.is_some()
            || matches!(editor.hover,Some(NodeHit::Control(DragTarget::Anchor(id)))
            if editor.model.subpaths().get(id.subpath).is_some_and(|p| !p.closed &&
                (id.index==0 || id.index==p.nodes.len()-1)))
    } else {
        matches!(
            (editor.action, editor.hover),
            (
                NodeAction::Insert
                    | NodeAction::Midpoint
                    | NodeAction::Line
                    | NodeAction::Curve
                    | NodeAction::Trim,
                Some(NodeHit::Segment(..))
            ) | (
                NodeAction::Delete | NodeAction::Break | NodeAction::Corner | NodeAction::Symmetric,
                Some(NodeHit::Control(DragTarget::Anchor(_)))
            ) | (
                NodeAction::Delete | NodeAction::Smooth,
                Some(NodeHit::Segment(..))
            ) | (
                NodeAction::Smooth,
                Some(NodeHit::Control(DragTarget::Anchor(_)))
            )
        )
    };
    let failed = editor.trimming.as_ref().and_then(|s| s.outcome()) == Some(false);
    let compatible = compatible && !failed;
    let icon = workbench::ACTIONS
        .iter()
        .find(|(action, _, _)| *action == editor.action)
        .expect("owned node action")
        .1;
    (
        if failed || (editor.hover.is_some() && !compatible) {
            CursorIcon::NotAllowed
        } else {
            CursorIcon::Crosshair
        },
        Some((icon, compatible)),
    )
}

fn badge_rect(pointer: Pos2, canvas: Rect) -> Rect {
    let size = Vec2::splat(24.);
    let mut origin = pointer + Vec2::new(14., 18.);
    if origin.x + size.x > canvas.right() {
        origin.x = pointer.x - 14. - size.x;
    }
    if origin.y + size.y > canvas.bottom() {
        origin.y = pointer.y - 18. - size.y;
    }
    Rect::from_min_size(origin.max(canvas.min), size)
}

impl Studio {
    pub(in crate::app) fn node_cursor(
        &self,
        ui: &egui::Ui,
        rect: Rect,
        response: &egui::Response,
        pan: bool,
        page_control: bool,
    ) -> Option<egui::CursorIcon> {
        let editor = self.node_editor.as_ref()?;
        if pan
            || page_control
            || !response.hovered()
            || !ui.ctx().input(|i| i.focused)
            || self.menu_modal_open()
            || ui.ctx().memory(|m| m.any_popup_open())
        {
            return None;
        }
        let (cursor, badge) = presentation(editor);
        if let (Some(pointer), Some((icon, valid))) = (ui.ctx().pointer_hover_pos(), badge) {
            let bounds = badge_rect(pointer, rect);
            let color = if valid {
                super::super::ui::TOOL_BLUE
            } else {
                ui.visuals().weak_text_color()
            };
            super::super::icons::paint(ui, icon, bounds.shrink(4.), color);
        }
        Some(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_armed_action_identifies_itself_without_changing_geometry() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Path", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        let before = app.doc.clone();
        let editor = app.node_editor.as_mut().unwrap();
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        for (action, glyph, _) in workbench::ACTIONS {
            editor.action = action;
            for hit in [
                None,
                Some(NodeHit::Control(DragTarget::Anchor(id))),
                Some(NodeHit::Segment(id, 0.5)),
                Some(NodeHit::Control(DragTarget::Handle(
                    id,
                    HandleSide::Outgoing,
                ))),
            ] {
                editor.hover = hit;
                let (cursor, badge) = presentation(editor);
                if action == NodeAction::Select {
                    assert!(badge.is_none());
                    if hit.is_some() {
                        assert_eq!(cursor, egui::CursorIcon::Grab);
                    }
                } else {
                    assert_eq!(badge.unwrap().0, glyph);
                    if matches!(hit, Some(NodeHit::Control(DragTarget::Handle(..)))) {
                        assert_eq!(cursor, egui::CursorIcon::NotAllowed);
                    }
                }
            }
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::splat(300.));
        let badge = badge_rect(Pos2::new(298., 298.), bounds);
        assert!(bounds.contains_rect(badge));
        assert!(!badge.contains(Pos2::new(298., 298.)));
    }
    #[test]
    fn invalid_ready_repair_uses_not_allowed_even_without_a_session_hover_hit() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let owner = app
            .doc
            .add("Source", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(owner));
        app.open_node_editor();
        app.node_editor.as_mut().unwrap().action = NodeAction::Angle;
        let request =
            super::super::trimming::Request::Angle(crate::commands::node_editing::angle::Pick {
                owner,
                segment: NodeId {
                    subpath: 999,
                    index: 0,
                },
            });
        app.node_repair_hover(Some(request));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            app.node_trim_update(&ctx);
            if app
                .node_editor
                .as_ref()
                .unwrap()
                .trimming
                .as_ref()
                .and_then(|s| s.outcome())
                .is_some()
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let (cursor, badge) = presentation(app.node_editor.as_ref().unwrap());
        assert_eq!(cursor, egui::CursorIcon::NotAllowed);
        assert_eq!(badge, Some(("node-angle", false)));
        let segment = NodeId {
            subpath: 0,
            index: 0,
        };
        app.node_editor.as_mut().unwrap().hover = Some(NodeHit::Segment(segment, 0.5));
        app.node_repair_hover(Some(super::super::trimming::Request::Angle(
            crate::commands::node_editing::angle::Pick { owner, segment },
        )));
        assert_eq!(
            presentation(app.node_editor.as_ref().unwrap()).0,
            egui::CursorIcon::Crosshair
        );
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn cursor_is_canvas_owned_and_yields_to_pan_modal_and_exit() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Path", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        app.node_editor.as_mut().unwrap().action = NodeAction::Delete;
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 800.))),
            events: vec![egui::Event::PointerMoved(Pos2::new(600., 400.))],
            ..Default::default()
        };
        let _ = ctx.run(input(), |ctx| app.canvas(ctx));
        let output = ctx.run(input(), |ctx| app.canvas(ctx));
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Crosshair
        );
        app.tool = Tool::Pan;
        let output = ctx.run(input(), |ctx| app.canvas(ctx));
        assert_eq!(output.platform_output.cursor_icon, egui::CursorIcon::Grab);
        app.tool = Tool::Select;
        app.feedback.open = true;
        let output = ctx.run(input(), |ctx| app.canvas(ctx));
        assert_ne!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Crosshair
        );
        app.feedback.open = false;
        app.node_editor = None;
        let output = ctx.run(input(), |ctx| app.canvas(ctx));
        assert_eq!(
            output.platform_output.cursor_icon,
            egui::CursorIcon::Default
        );
    }
}
