//! Compact read-only input barriers for the explicitly enabled diagnostic bridge.
use super::*;
impl Studio {
    pub(in crate::app) fn node_input_observation(&self, ctx: &egui::Context) -> serde_json::Value {
        let Some(editor) = self.node_editor.as_ref() else {
            return serde_json::Value::Null;
        };
        let (modifiers, primary_down, focused) =
            ctx.input(|i| (i.modifiers, i.pointer.primary_down(), i.focused));
        let point = |p: Point| [p.x, p.y];
        serde_json::json!({
            "source_revision":editor.source_revision,
            "action":format!("{:?}",editor.action),
            "working":editor.working(),
            "input":{"primary_down":primary_down,"focused":focused,
                "ctrl":modifiers.ctrl,"command":modifiers.command,"mac_cmd":modifiers.mac_cmd,
                "shift":modifiers.shift,"alt":modifiers.alt,
                "snap_override_held":super::super::snap_modifier::held(modifiers)},
            "drag":editor.drag.as_ref().map(|d|serde_json::json!({
                "owner":editor.object_id,"node":target_node(d.target),
                "kind":match d.target {DragTarget::Anchor(_)=>"anchor",DragTarget::Handle(..)=>"handle",DragTarget::Segment(..)=>"segment"},
                "start_mm":point(d.start),"probe_mm":point(d.probe),
                "before_mm":d.target.point(&d.before).map(point),
                "current_mm":d.target.point(&editor.model).map(point),
                "snap_override":d.snap_override,"shift":d.shift})),
            "snap_enabled":self.snap,
            "snap":self.snap_feedback.map(|s|serde_json::json!({"kind":format!("{:?}",s.kind),"point_mm":point(s.point)})),
            "axis_guides":self.layout_snap_guides.get()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observation_reads_current_input_and_retained_draft_without_mutating_any_source() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let owner = app
            .doc
            .add("Input fixture", Geometry::Rectangle, [10., 10.], [20., 20.]);
        app.select_single(Some(owner));
        app.open_node_editor();
        let original = app.doc.clone();
        let _ = ctx.run(
            egui::RawInput {
                modifiers: egui::Modifiers::CTRL,
                events: vec![egui::Event::PointerButton {
                    pos: Pos2::new(100., 100.),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::CTRL,
                }],
                ..Default::default()
            },
            |ctx| {
                app.node_pointer(
                    Point::new(10., 10.),
                    NodePointerPhase::Down,
                    false,
                    false,
                    1.,
                );
                app.node_pointer(
                    Point::new(12., 14.),
                    NodePointerPhase::Move,
                    false,
                    true,
                    1.,
                );
                let model = app.node_editor.as_ref().unwrap().model.clone();
                let selection = app.node_editor.as_ref().unwrap().selected.clone();
                let observed = app.node_input_observation(ctx);
                assert_eq!(observed["input"]["primary_down"], true);
                assert_eq!(observed["input"]["ctrl"], true);
                assert_eq!(observed["drag"]["snap_override"], true);
                assert_eq!(observed["drag"]["before_mm"], serde_json::json!([10., 10.]));
                assert_eq!(
                    observed["drag"]["current_mm"],
                    serde_json::json!([12., 14.])
                );
                assert_eq!(app.node_editor.as_ref().unwrap().model, model);
                assert_eq!(app.node_editor.as_ref().unwrap().selected, selection);
                assert_eq!(app.doc, original);
                assert!(app.history.undo.is_empty());
            },
        );
    }
    #[test]
    fn observation_without_a_node_session_is_null_and_does_not_create_one() {
        let ctx = egui::Context::default();
        let app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        assert!(app.node_input_observation(&ctx).is_null());
        assert!(app.node_editor.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
