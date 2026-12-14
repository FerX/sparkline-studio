//! Regressions for source-segment gestures through the shared node lifecycle.
#[cfg(test)]
mod tests {
    use super::super::*;
    use kurbo::ParamCurve;

    fn setup() -> Studio {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let a = app
            .doc
            .add("Mold", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let b = app
            .doc
            .add("Peer", Geometry::Rectangle, [40., 0.], [20., 20.]);
        app.selected = Some(a);
        app.selection = BTreeSet::from([a, b]);
        app.snap = false;
        app.doc.snapping.enabled = false;
        app.open_node_editor();
        app.node_editor.as_mut().unwrap().each_object(|e| {
            e.selected.insert(NodeId {
                subpath: 0,
                index: 0,
            });
        });
        app
    }
    fn id() -> NodeId {
        NodeId {
            subpath: 0,
            index: 0,
        }
    }
    fn point(app: &Studio) -> Point {
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .segment(id())
            .unwrap()
            .eval(0.5)
    }
    fn pointer(
        app: &mut Studio,
        p: (f64, f64),
        phase: NodePointerPhase,
        shift: bool,
        control: bool,
    ) {
        app.node_pointer(p.into(), phase, shift, control, 0.3);
        if phase == NodePointerPhase::Up {
            app.finish_node_jobs();
        }
    }

    #[test]
    fn segment_drag_keeps_selected_peers_and_anchors_fixed_then_one_exact_history() {
        let mut app = setup();
        let before = app.doc.clone();
        let selected = app.node_editor.as_ref().unwrap().selections();
        pointer(&mut app, (10., 0.), NodePointerPhase::Down, false, false);
        assert!(matches!(
            app.node_editor
                .as_ref()
                .unwrap()
                .drag
                .as_ref()
                .unwrap()
                .target,
            DragTarget::Segment(_, _)
        ));
        pointer(&mut app, (11., 8.), NodePointerPhase::Move, false, false);
        assert!(point(&app).distance(Point::new(11., 8.)) < 1e-10);
        assert_eq!(app.doc, before);
        let editor = app.node_editor.as_ref().unwrap();
        assert_eq!(editor.selections(), selected);
        for (i, n) in editor.model.subpaths()[0].nodes.iter().enumerate() {
            assert_eq!(n.anchor, editor.committed.subpaths()[0].nodes[i].anchor);
        }
        pointer(&mut app, (11., 8.), NodePointerPhase::Up, false, false);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects[1], before.objects[1]);
        let a = &app.doc.objects[0];
        let original = &before.objects[0];
        assert_eq!(
            (a.id, a.layer_id, a.location),
            (original.id, original.layer_id, original.location)
        );
        let after = app.doc.clone();
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }

    #[test]
    fn segment_cancel_noop_and_invalid_motion_leave_source_and_history_intact() {
        let mut app = setup();
        let before = app.doc.clone();
        pointer(&mut app, (10., 0.), NodePointerPhase::Down, false, false);
        pointer(&mut app, (10., 5.), NodePointerPhase::Move, false, false);
        assert!(app.cancel_node_drag());
        assert!(app.node_editor.as_ref().unwrap().models_committed());
        pointer(&mut app, (10., 0.), NodePointerPhase::Down, false, false);
        pointer(&mut app, (10., 0.), NodePointerPhase::Up, false, false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        pointer(&mut app, (10., 0.), NodePointerPhase::Down, false, false);
        pointer(
            &mut app,
            (f64::MAX, f64::MAX),
            NodePointerPhase::Move,
            false,
            false,
        );
        assert!(app.node_editor.as_ref().unwrap().error.is_some());
        assert!(app.node_editor.as_ref().unwrap().models_committed());
        app.cancel_node_drag();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn snap_uses_grab_offset_and_live_modifier_without_changing_preferences() {
        let mut app = setup();
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.endpoint = true;
        app.doc.snapping.grid = false;
        app.doc.snapping.alignment = false;
        let preferences = app.doc.snapping.clone();
        pointer(&mut app, (10., 0.2), NodePointerPhase::Down, false, false);
        pointer(&mut app, (39., 0.4), NodePointerPhase::Move, false, false);
        assert!(point(&app).distance(Point::new(40., 0.)) < 1e-9);
        assert_eq!(app.snap_feedback.unwrap().point, Point::new(40., 0.));
        pointer(&mut app, (39., 0.4), NodePointerPhase::Move, false, true);
        assert!(point(&app).distance(Point::new(39., 0.2)) < 1e-9);
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.doc.snapping, preferences);
        pointer(&mut app, (39., 0.4), NodePointerPhase::Move, false, false);
        assert!(point(&app).distance(Point::new(40., 0.)) < 1e-9);
        app.cancel_node_drag();
    }

    #[test]
    fn shifted_and_repeated_segment_motion_is_baseline_relative() {
        let mut app = setup();
        pointer(&mut app, (10., 0.), NodePointerPhase::Down, false, true);
        pointer(&mut app, (12., 8.), NodePointerPhase::Move, true, true);
        assert!(point(&app).distance(Point::new(10., 8.)) < 1e-10);
        pointer(&mut app, (13., 2.), NodePointerPhase::Move, false, false);
        let first = app.node_editor.as_ref().unwrap().model.clone();
        for _ in 0..10 {
            pointer(&mut app, (13., 2.), NodePointerPhase::Move, false, false);
        }
        assert_eq!(app.node_editor.as_ref().unwrap().model, first);
        pointer(&mut app, (10., 0.), NodePointerPhase::Up, false, false);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn curved_segment_molding_preserves_adjacent_controls_and_pick_precedence() {
        let mut app = setup();
        let editor = app.node_editor.as_mut().unwrap();
        editor.model.set_segment_curve(id(), true).unwrap();
        editor.committed = editor.model.clone();
        let original = editor.model.clone();
        let handle = original.node(id()).unwrap().outgoing.unwrap();
        assert!(matches!(
            editor.pick(handle, 0.1),
            Some((_, NodeHit::Control(DragTarget::Handle(..))))
        ));
        pointer(&mut app, (10., 0.), NodePointerPhase::Down, false, false);
        pointer(&mut app, (10., 7.), NodePointerPhase::Move, false, false);
        assert!(point(&app).distance(Point::new(10., 7.)) < 1e-10);
        assert_eq!(
            app.node_editor.as_ref().unwrap().model.segment(NodeId {
                subpath: 0,
                index: 1
            }),
            original.segment(NodeId {
                subpath: 0,
                index: 1
            })
        );
        app.cancel_node_drag();
    }
}
