//! Transient controller display; hidden handles never acquire input ownership.
use super::*;
pub(super) fn toggle(editor: &mut NodeEditor) -> bool {
    if editor.working()
        || editor.drag.is_some()
        || editor.marquee.is_some()
        || !editor.models_committed()
    {
        return false;
    }
    editor.show_all_handles = !editor.show_all_handles;
    editor.picking = None;
    editor.trimming = None;
    editor.hover = None;
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Studio {
        let mut app = super::super::arrangement::tests::fixture();
        app.node_editor.as_mut().unwrap().each_object(|e| {
            e.model
                .set_segment_curve(
                    NodeId {
                        subpath: 0,
                        index: 0,
                    },
                    true,
                )
                .unwrap();
        });
        app.node_workbench_sync();
        app.finish_node_jobs();
        app
    }
    #[test]
    fn hidden_handles_are_unpickable_for_self_and_peers_but_anchors_and_curves_remain() {
        let mut app = fixture();
        let e = app.node_editor.as_mut().unwrap();
        let targets: Vec<_> = e
            .objects()
            .map(|(o, m, _)| {
                let id = NodeId {
                    subpath: 0,
                    index: 0,
                };
                (
                    o,
                    id,
                    m.node(id).unwrap().anchor,
                    m.node(id).unwrap().outgoing.unwrap(),
                )
            })
            .collect();
        for (o, _, _, handle) in &targets {
            assert!(
                matches!(e.pick(*handle,0.01),Some((owner,NodeHit::Control(DragTarget::Handle(..)))) if owner==*o)
            );
        }
        assert!(toggle(e));
        for (o, id, anchor, handle) in &targets {
            assert!(!matches!(
                e.pick(*handle, 0.01),
                Some((_, NodeHit::Control(DragTarget::Handle(..))))
            ));
            assert!(
                matches!(e.pick(*anchor,0.01),Some((owner,NodeHit::Control(DragTarget::Anchor(a)))) if owner==*o && a==*id)
            );
        }
        let peer = targets[1];
        e.each_object(|e| {
            if e.object_id == peer.0 {
                e.selected.insert(peer.1);
            }
        });
        assert!(
            matches!(e.pick(peer.3,0.01),Some((owner,NodeHit::Control(DragTarget::Handle(..)))) if owner==peer.0)
        );
        let hidden = targets[0].3;
        app.node_pointer(hidden, NodePointerPhase::Down, false, false, 0.01);
        app.finish_node_jobs();
        assert!(
            matches!(
                app.node_editor
                    .as_ref()
                    .unwrap()
                    .drag
                    .as_ref()
                    .map(|d| d.target),
                Some(DragTarget::Segment(..))
            ),
            "a visible segment remains moldable without picking its hidden control"
        );
        app.cancel_node_drag();
    }
    #[test]
    fn visibility_toggle_cannot_interrupt_a_drag_or_pending_source_job() {
        let mut app = fixture();
        let before = app.doc.clone();
        let history = app.history.undo.len();
        app.node_pointer(
            Point::new(10., 10.),
            NodePointerPhase::Down,
            false,
            false,
            0.1,
        );
        app.finish_node_jobs();
        assert!(app.node_editor.as_ref().unwrap().drag.is_some());
        assert!(!toggle(app.node_editor.as_mut().unwrap()));
        app.cancel_node_drag();
        super::super::arrangement::job::start_precision(
            &mut app,
            crate::commands::node_editing::precision::Operation::Offset { dx: 1., dy: 0. },
        )
        .unwrap();
        assert!(!toggle(app.node_editor.as_mut().unwrap()));
        assert!(app.node_editor.as_ref().unwrap().show_all_handles);
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), history);
    }
    #[test]
    fn filter_changes_rendered_controls_without_source_history_camera_or_hidden_hover() {
        let mut app = fixture();
        super::super::arrangement::tests::selected(&mut app, &[(1, 0)]);
        let before = app.doc.clone();
        let undo = app.history.undo.len();
        let camera = (app.offset, app.zoom);
        let ctx = egui::Context::default();
        let count = || {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.paint_node_overlay(ui.painter(), ui.max_rect())
                });
            });
            out.shapes
                .iter()
                .filter(|s| matches!(&s.shape,egui::Shape::Circle(c) if c.radius==3.))
                .count()
        };
        assert_eq!(count(), 4);
        let e = app.node_editor.as_mut().unwrap();
        e.hover = Some(NodeHit::Control(DragTarget::Handle(
            NodeId {
                subpath: 0,
                index: 0,
            },
            HandleSide::Outgoing,
        )));
        assert!(toggle(e));
        assert!(e.hover.is_none());
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.paint_node_overlay(ui.painter(), ui.max_rect())
            });
        });
        assert_eq!(
            out.shapes
                .iter()
                .filter(|s| matches!(&s.shape,egui::Shape::Circle(c) if c.radius==3.))
                .count(),
            1
        );
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo);
        assert_eq!((app.offset, app.zoom), camera);
        app.node_workbench_history(false);
        assert!(!app.node_editor.as_ref().unwrap().show_all_handles);
    }
}
