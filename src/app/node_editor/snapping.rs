//! Live stationary anchors supplement stale-source exclusion during node drags.
use super::*;
use crate::measurement::{SnapKind, SnapResult};
use kurbo::Vec2;

impl Studio {
    pub(in crate::app::node_editor) fn refresh_node_drag_modifiers(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.focused && i.viewport().focused.unwrap_or(true))
            || ctx.memory(|m| m.any_popup_open())
            || self.menu_modal_open()
            || self.pending.is_some()
            || self.chat_owns_project_input()
            || ctx
                .memory(|m| m.focused())
                .is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some())
        {
            return;
        }
        let Some(editor) = self
            .node_editor
            .as_ref()
            .filter(|e| e.source_revision == self.revision && !e.working())
        else {
            return;
        };
        let Some(drag) = editor.drag.as_ref() else {
            return;
        };
        let modifiers = ctx.input(|i| i.modifiers);
        let control = crate::app::snap_modifier::held(modifiers);
        if drag.shift != modifiers.shift || drag.snap_override != control {
            self.node_pointer(
                drag.probe,
                NodePointerPhase::Move,
                modifiers.shift,
                control,
                8. / self.zoom as f64,
            );
        }
    }
    pub(in crate::app) fn stationary_node_snap(
        &self,
        cursor: Point,
        tolerance: f64,
    ) -> Option<SnapResult> {
        self.node_editor
            .as_ref()
            .filter(|e| e.source_revision == self.revision && self.doc.snapping.endpoint)
            .and_then(|e| e.stationary_node_snap(cursor, tolerance))
    }
    pub(in crate::app) fn node_alignment_snap(
        &self,
        cursor: Point,
        tolerance: f64,
    ) -> Option<crate::layout_snapping::Candidate> {
        let editor = self.node_editor.as_ref()?;
        if editor.source_revision != self.revision
            || !self.doc.snapping.alignment
            || editor.working()
        {
            return None;
        }
        crate::layout_snapping::snap_points(
            cursor,
            editor.stationary_nodes().map(|(_, _, point)| point),
            tolerance,
        )
    }
}

impl NodeEditor {
    pub(super) fn drag_offset(&self) -> Option<Vec2> {
        let drag = self.drag.as_ref()?;
        let point = drag.target.point(&drag.before)?;
        Some(point - drag.start)
    }

    fn stationary_nodes(&self) -> impl Iterator<Item = (u64, NodeId, Point)> + '_ {
        self.objects().flat_map(move |(owner, model, selected)| {
            model
                .subpaths()
                .iter()
                .enumerate()
                .flat_map(move |(subpath, path)| {
                    path.nodes
                        .iter()
                        .enumerate()
                        .filter_map(move |(index, node)| {
                            let id = NodeId { subpath, index };
                            let drag = self.drag.as_ref()?;
                            let moving = matches!(drag.target, DragTarget::Anchor(_))
                                && (selected.contains(&id)
                                    || (owner == self.object_id && id == target_node(drag.target)));
                            (!moving).then_some((owner, id, node.anchor))
                        })
                })
        })
    }
    fn stationary_node_snap(&self, cursor: Point, tolerance: f64) -> Option<SnapResult> {
        if !tolerance.is_finite() || tolerance <= 0. || self.working() {
            return None;
        }
        self.stationary_nodes()
            .filter_map(|(owner, id, point)| {
                let distance = cursor.distance(point);
                (distance.is_finite() && distance <= tolerance).then_some((
                    owner,
                    id,
                    SnapResult {
                        point,
                        kind: SnapKind::Endpoint,
                        distance_mm: distance,
                    },
                ))
            })
            .min_by(|a, b| {
                a.2.distance_mm
                    .total_cmp(&b.2.distance_mm)
                    .then_with(|| a.0.cmp(&b.0))
                    .then_with(|| a.1.cmp(&b.1))
            })
            .map(|(_, _, result)| result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> Studio {
        setup_at(0.)
    }
    fn setup_at(peer_y: f64) -> Studio {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app.doc.add("A", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let b = app
            .doc
            .add("B", Geometry::Rectangle, [40., peer_y], [20., 20.]);
        app.selected = Some(a);
        app.selection = BTreeSet::from([a, b]);
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.endpoint = true;
        app.doc.snapping.grid = false;
        app.doc.snapping.alignment = false;
        app.open_node_editor();
        app
    }
    fn pointer(app: &mut Studio, p: (f64, f64), phase: NodePointerPhase, ctrl: bool) {
        app.node_pointer(p.into(), phase, false, ctrl, 0.5);
        app.finish_node_jobs();
    }
    fn anchor(app: &Studio) -> Point {
        app.node_editor
            .as_ref()
            .unwrap()
            .model
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap()
            .anchor
    }
    #[test]
    fn own_stationary_anchor_accepts_offset_grab_then_one_undo_restores_primitive() {
        let mut app = setup();
        let before = app.doc.clone();
        pointer(&mut app, (0.2, 0.1), NodePointerPhase::Down, false);
        pointer(&mut app, (19.2, 0.4), NodePointerPhase::Move, false);
        assert_eq!(anchor(&app), Point::new(20., 0.));
        assert_eq!(app.snap_feedback.unwrap().point, Point::new(20., 0.));
        assert_eq!(app.doc, before);
        pointer(&mut app, (19.2, 0.4), NodePointerPhase::Up, false);
        assert_eq!(app.history.undo.len(), 1);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
    #[test]
    fn peer_targets_and_ctrl_override_share_live_resolver() {
        let mut app = setup();
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (39., 0.2), NodePointerPhase::Move, false);
        assert_eq!(anchor(&app), Point::new(40., 0.));
        pointer(&mut app, (39., 0.2), NodePointerPhase::Move, true);
        assert_eq!(anchor(&app), Point::new(39., 0.2));
        assert!(app.snap_feedback.is_none());
        app.cancel_node_drag();
        assert_eq!(anchor(&app), Point::ZERO);
        assert!(app.history.undo.is_empty());
    }

    fn modifier_only_frame(master: bool) {
        for modifiers in [
            egui::Modifiers::CTRL,
            crate::app::snap_modifier::primary_test_modifiers(),
        ] {
            let mut app = setup();
            app.fit = false;
            app.snap = master;
            app.doc.snapping.enabled = master;
            let before = app.doc.clone();
            pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
            pointer(&mut app, (39., 0.2), NodePointerPhase::Move, false);
            let ctx = egui::Context::default();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(1200., 900.),
                    )),
                    focused: true,
                    modifiers,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            );
            assert_eq!(
                anchor(&app),
                if master {
                    Point::new(39., 0.2)
                } else {
                    Point::new(40., 0.)
                },
                "A modifier-only frame must refresh the pending snap"
            );
            assert_eq!(app.snap_feedback.is_some(), !master);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(1200., 900.),
                    )),
                    focused: true,
                    modifiers: egui::Modifiers::NONE,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            );
            assert_eq!(
                anchor(&app),
                if master {
                    Point::new(40., 0.)
                } else {
                    Point::new(39., 0.2)
                }
            );
            assert_eq!(app.snap_feedback.is_some(), master);
            assert_eq!(app.doc, before);
            assert_eq!(app.snap, master);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn modifier_only_frame_disables_node_snap_without_pointer_movement() {
        modifier_only_frame(true);
    }
    #[test]
    fn modifier_only_frame_enables_node_snap_without_pointer_movement() {
        modifier_only_frame(false);
    }

    #[test]
    fn modifier_refresh_yields_to_lost_focus_modal_and_popup_without_consuming_the_change() {
        for condition in 0..3 {
            let mut app = setup();
            app.fit = false;
            pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
            pointer(&mut app, (39., 0.2), NodePointerPhase::Move, false);
            let ctx = egui::Context::default();
            if condition == 1 {
                app.feedback.open = true;
            }
            if condition == 2 {
                ctx.memory_mut(|m| m.open_popup(egui::Id::new("node-modifier-owner")));
            }
            let frame = |app: &mut Studio, focused| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200., 900.))),
                        focused,
                        modifiers: egui::Modifiers::CTRL,
                        ..Default::default()
                    },
                    |ctx| app.canvas(ctx),
                );
            };
            frame(&mut app, condition != 0);
            assert_eq!(anchor(&app), Point::new(40., 0.));
            app.feedback.open = false;
            ctx.memory_mut(|m| m.close_popup());
            frame(&mut app, true);
            assert_eq!(anchor(&app), Point::new(39., 0.2));
            assert!(app.snap_feedback.is_none());
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn selected_moving_anchors_and_prior_positions_are_not_targets() {
        let mut app = setup();
        selection::apply(app.node_editor.as_mut().unwrap(), selection::Selection::All);
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        assert!(app.snap_result([0.1, 0.1]).is_none());
        pointer(&mut app, (2., 3.), NodePointerPhase::Move, false);
        assert!(app.snap_result([2., 3.]).is_none());
        app.cancel_node_drag();
        selection::apply(
            app.node_editor.as_mut().unwrap(),
            selection::Selection::Clear,
        );
        // A committed node edit must replace its old target location.
        let editor = app.node_editor.as_mut().unwrap();
        editor
            .model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 1,
                },
                Point::new(23., 7.),
            )
            .unwrap();
        app.node_workbench_sync();
        app.finish_node_jobs();
        app.zoom = 10.;
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        assert!(app.snap_result([20., 0.]).is_none());
        assert_eq!(
            app.snap_result([23.2, 7.1]).unwrap().point,
            Point::new(23., 7.)
        );
        assert!(app.snap_result([24., 7.]).is_none());
        app.doc.snapping.endpoint = false;
        assert!(app.snap_result([23., 7.]).is_none());
    }
    #[test]
    fn dotted_alignment_references_follow_stationary_nodes_and_clear_on_escape() {
        let mut app = setup_at(30.);
        app.doc.snapping.alignment = true;
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (19.8, 8.), NodePointerPhase::Move, false);
        assert_eq!(anchor(&app), Point::new(20., 8.));
        assert_eq!(app.snap_feedback.unwrap().kind, SnapKind::Alignment);
        assert_eq!(app.layout_snap_guides.get(), [Some(20.), None]);
        assert_eq!(app.snap_alignment_references.get()[0].unwrap().x, 20.);
        // Both independent axes can refer to different stationary owners/nodes.
        pointer(&mut app, (39.8, 19.7), NodePointerPhase::Move, false);
        assert_eq!(anchor(&app), Point::new(40., 20.));
        assert_eq!(app.layout_snap_guides.get(), [Some(40.), Some(20.)]);
        assert!(app
            .snap_alignment_references
            .get()
            .iter()
            .all(Option::is_some));
        pointer(&mut app, (39.8, 19.7), NodePointerPhase::Move, true);
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.snap_alignment_references.get(), [None, None]);
        pointer(&mut app, (19.8, 8.), NodePointerPhase::Move, false);
        app.cancel_node_drag();
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.snap_alignment_references.get(), [None, None]);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn exact_endpoint_precedes_alignment_and_shift_does_not_show_false_guide() {
        let mut app = setup();
        app.doc.snapping.alignment = true;
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (20., 0.), NodePointerPhase::Move, false);
        assert_eq!(app.snap_feedback.unwrap().kind, SnapKind::Endpoint);
        app.node_pointer(
            Point::new(19.8, 8.),
            NodePointerPhase::Move,
            true,
            false,
            0.5,
        );
        app.finish_node_jobs();
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.snap_alignment_references.get(), [None, None]);
    }
    #[test]
    fn node_guide_survives_idle_canvas_frames_until_escape() {
        let mut app = setup_at(30.);
        let ctx = egui::Context::default();
        app.fit = false;
        app.doc.snapping.alignment = true;
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (19.8, 8.), NodePointerPhase::Move, false);
        let feedback = app.snap_feedback;
        assert!(feedback.is_some());
        let references = app.snap_alignment_references.get();
        for _ in 0..3 {
            let rendered = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(1200., 900.),
                    )),
                    focused: true,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            );
            assert_eq!(
                app.snap_feedback, feedback,
                "idle frame must not erase a node drag's guide"
            );
            assert_eq!(app.snap_alignment_references.get(), references);
            fn guide(shape: &egui::Shape) -> bool {
                match shape {
                    egui::Shape::LineSegment { stroke, .. } => {
                        stroke.color == Color32::from_rgba_unmultiplied(0, 170, 210, 120)
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().any(guide),
                    _ => false,
                }
            }
            assert!(
                rendered.shapes.iter().any(|s| guide(&s.shape)),
                "idle frame must paint dashed guide segments"
            );
        }
        app.node_workbench_escape();
        assert!(app.snap_feedback.is_none());
        assert!(app.history.undo.is_empty());
    }
}
