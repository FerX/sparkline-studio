//! Node-mode adapter for the shared artwork arrangement entrypoints.
use super::*;
pub(super) mod job;
use crate::commands::{
    node_editing::arrangement::{self, Anchor, Operation},
    ArtworkCommand,
};
pub(super) use job::Job;
use std::{collections::BTreeMap, sync::atomic::AtomicBool};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Reference {
    pub owner: u64,
    pub id: NodeId,
    pub point: Point,
}

impl NodeEditor {
    fn anchors(&self) -> Result<Vec<Anchor>, &'static str> {
        self.objects()
            .flat_map(|(owner, model, selected)| {
                selected.iter().map(move |id| {
                    model
                        .node(*id)
                        .map(|n| Anchor {
                            owner,
                            id: *id,
                            point: n.anchor,
                        })
                        .map_err(|_| "node.arrange.invalid")
                })
            })
            .collect()
    }
    pub(super) fn reference_anchor(&self) -> Option<Reference> {
        let r = self.arrangement_reference?;
        self.objects()
            .find(|(owner, _, _)| *owner == r.owner)
            .and_then(|(_, m, _)| m.node(r.id).ok())
            .filter(|n| n.anchor == r.point)
            .map(|_| r)
    }
    fn capture_reference(&mut self) -> Result<(), &'static str> {
        let anchors = self.anchors()?;
        if anchors.len() != 1 {
            return Err("node.arrange.select_reference");
        }
        let a = anchors[0];
        self.action = NodeAction::Select;
        self.arrangement_reference = Some(Reference {
            owner: a.owner,
            id: a.id,
            point: a.point,
        });
        Ok(())
    }
}
fn operation(command: &ArtworkCommand) -> Option<Operation> {
    Some(match command {
        ArtworkCommand::Align { axis, alignment } => Operation::Align(*axis, *alignment),
        ArtworkCommand::AlignCenters => Operation::Centers,
        ArtworkCommand::Distribute { axis } => Operation::Distribute(*axis),
        _ => return None,
    })
}
impl Studio {
    pub(in crate::app) fn node_drag_active(&self) -> bool {
        self.node_editor.as_ref().is_some_and(|e| e.drag.is_some())
    }
    pub(in crate::app) fn node_arrangement_reason(&self, minimum: usize) -> Option<&'static str> {
        let Some(e) = self.node_editor.as_ref() else {
            return Some("node.arrange.need_two");
        };
        if self.chat_owns_project_input()
            || self.project_io.is_busy()
            || self.machine_busy()
            || self.menu_modal_open()
            || e.source_revision != self.revision
            || e.working()
            || !e.models_committed()
            || e.drag.is_some()
            || e.marquee.is_some()
        {
            return Some("node.arrange.finish_gesture");
        }
        if e.selection_count() < minimum {
            return Some(if minimum >= 3 {
                "node.arrange.need_three"
            } else {
                "node.arrange.need_two"
            });
        }
        None
    }
    /// Returns true when this node-mode command owns the request, including refusal.
    pub(in crate::app) fn node_arrangement_command(&mut self, command: &ArtworkCommand) -> bool {
        let Some(operation) = operation(command).filter(|_| self.node_editor.is_some()) else {
            return false;
        };
        let minimum = if matches!(operation, Operation::Distribute(_)) {
            3
        } else {
            2
        };
        if let Some(reason) = self.node_arrangement_reason(minimum) {
            self.notice = self.notice_text(reason);
            return true;
        }
        match job::start(self, operation) {
            Ok(()) => self.notice = self.notice_text("node.arrange.working"),
            Err(key) => {
                let text = self.notice_text(key);
                self.node_editor.as_mut().unwrap().error = Some(text.clone());
                self.notice = text;
            }
        }
        true
    }
    pub(in crate::app) fn node_arrangement_reference_ui(&mut self, ui: &mut egui::Ui) {
        let capture_enabled = self.node_arrangement_reason(1).is_none()
            && self
                .node_editor
                .as_ref()
                .is_some_and(|e| e.selection_count() == 1);
        let Some(editor) = self.node_editor.as_mut() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let tr = |key| super::super::localization::text(&ctx, key);
        let key = if editor.arrangement_reference.is_none() {
            "node.arrange.selection_reference"
        } else if editor.reference_anchor().is_some() {
            "node.arrange.node_reference"
        } else {
            "node.arrange.stale_reference"
        };
        ui.small(tr(key));
        if let Some(reference) = editor.reference_anchor() {
            ui.small(format!(
                "X {:.6} mm · Y {:.6} mm",
                reference.point.x, reference.point.y
            ));
        }
        if ui
            .add_enabled(
                capture_enabled,
                egui::Button::new(tr("node.arrange.use_reference")),
            )
            .on_disabled_hover_text(tr("node.arrange.select_reference"))
            .clicked()
        {
            let _ = editor.capture_reference();
        }
        if editor.arrangement_reference.is_some()
            && ui.button(tr("node.arrange.clear_reference")).clicked()
        {
            editor.arrangement_reference = None;
        }
        ui.separator();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::commands::{Alignment, Axis};
    use std::time::{Duration, Instant};
    pub(in crate::app::node_editor) fn fixture() -> Studio {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let a = app
            .doc
            .add("A", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let b = app
            .doc
            .add("B", Geometry::Rectangle, [60., 20.], [20., 20.]);
        app.doc
            .add("Unchanged", Geometry::Ellipse, [100., 100.], [5., 5.]);
        let layer = app
            .doc
            .add_layer(
                "Other",
                [255, 0, 0],
                crate::document::LayerMode::Line,
                1000.,
                20.,
            )
            .unwrap();
        app.doc.assign_layer(&[b], layer).unwrap();
        app.doc
            .create_group(app.doc.objects[0].location, "Pair", &[a, b])
            .unwrap();
        app.selected = Some(a);
        app.selection = BTreeSet::from([a, b]);
        app.open_node_editor();
        app
    }
    pub(in crate::app::node_editor) fn selected(app: &mut Studio, nodes: &[(usize, usize)]) {
        let owners: Vec<_> = app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .map(|(id, _, _)| id)
            .collect();
        let e = app.node_editor.as_mut().unwrap();
        e.clear_selections();
        e.each_object(|e| {
            e.selected = nodes
                .iter()
                .filter(|(o, _)| owners[*o] == e.object_id)
                .map(|(_, index)| NodeId {
                    subpath: 0,
                    index: *index,
                })
                .collect()
        });
    }
    pub(in crate::app::node_editor) fn wait(app: &mut Studio) {
        let deadline = Instant::now() + Duration::from_secs(8);
        let ctx = egui::Context::default();
        while app
            .node_editor
            .as_ref()
            .is_some_and(|e| e.arrangement_job.is_some())
        {
            app.node_arrangement_update(&ctx);
            assert!(
                Instant::now() < deadline,
                "arrangement job must finish or refuse within its bound"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn command(app: &mut Studio, command: ArtworkCommand) {
        app.apply_artwork(command);
        wait(app);
    }
    fn point(app: &Studio, owner: usize, index: usize) -> Point {
        app.node_editor
            .as_ref()
            .unwrap()
            .objects()
            .nth(owner)
            .unwrap()
            .1
            .node(NodeId { subpath: 0, index })
            .unwrap()
            .anchor
    }
    #[test]
    fn multi_owner_alignment_preserves_unselected_nodes_layers_groups_and_one_undo() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (0, 1), (1, 0), (1, 1)]);
        let before = app.doc.clone();
        let align = ArtworkCommand::Align {
            axis: Axis::Vertical,
            alignment: Alignment::Start,
        };
        app.apply_artwork(align.clone());
        assert_eq!(app.doc, before, "pending proposal does not mutate source");
        assert!(app.node_editor.as_ref().unwrap().arrangement_job.is_some());
        wait(&mut app);
        assert_eq!(point(&app, 1, 0), Point::new(60., 10.));
        assert_eq!(point(&app, 1, 1), Point::new(80., 10.));
        assert_eq!(point(&app, 1, 2), Point::new(80., 40.));
        assert_eq!(
            app.doc.objects[0], before.objects[0],
            "unchanged primitive stays a rectangle"
        );
        assert_eq!(app.doc.objects[2], before.objects[2]);
        assert_eq!(app.doc.groups, before.groups);
        for (old, new) in before.objects.iter().zip(&app.doc.objects) {
            assert_eq!(
                (old.id, old.layer_id, old.location),
                (new.id, new.layer_id, new.location)
            );
        }
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        command(&mut app, align);
        assert_eq!(
            app.history.undo.len(),
            1,
            "repeating an already aligned selection is a no-op"
        );
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }
    #[test]
    fn node_distribution_keeps_extreme_anchors_and_moves_only_selected_controls() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (0, 1), (1, 0), (1, 1)]);
        let before = app.doc.clone();
        command(
            &mut app,
            ArtworkCommand::Distribute {
                axis: Axis::Horizontal,
            },
        );
        assert_eq!(point(&app, 0, 0), Point::new(10., 10.));
        assert_eq!(point(&app, 1, 1), Point::new(80., 20.));
        assert!((point(&app, 0, 1).x - (10. + 70. / 3.)).abs() < 1e-12);
        assert!((point(&app, 1, 0).x - (10. + 140. / 3.)).abs() < 1e-12);
        assert_eq!(point(&app, 0, 2), Point::new(30., 30.));
        assert_eq!(point(&app, 1, 3), Point::new(60., 40.));
        assert_eq!(app.history.undo.len(), 1);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
    #[test]
    fn explicit_reference_is_fixed_and_stale_reference_never_retargets_another_node() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0)]);
        app.node_editor
            .as_mut()
            .unwrap()
            .capture_reference()
            .unwrap();
        let before = app.doc.clone();
        assert!(app.history.undo.is_empty());
        selected(&mut app, &[(0, 0), (1, 0)]);
        command(
            &mut app,
            ArtworkCommand::Align {
                axis: Axis::Horizontal,
                alignment: Alignment::End,
            },
        );
        assert_eq!(point(&app, 0, 0), Point::new(10., 10.));
        assert_eq!(point(&app, 1, 0), Point::new(10., 20.));
        assert_eq!(app.doc.objects[0], before.objects[0]);
        // A later direct node move invalidates the captured coordinate instead of guessing a replacement.
        app.node_pointer((10., 10.).into(), NodePointerPhase::Down, false, false, 0.1);
        app.node_pointer((12., 11.).into(), NodePointerPhase::Up, false, false, 0.1);
        app.finish_node_jobs();
        let current = app.doc.clone();
        let count = app.history.undo.len();
        selected(&mut app, &[(0, 0), (1, 0)]);
        command(
            &mut app,
            ArtworkCommand::Align {
                axis: Axis::Vertical,
                alignment: Alignment::Start,
            },
        );
        assert_eq!(app.doc, current);
        assert_eq!(app.history.undo.len(), count);
        assert!(app.node_editor.as_ref().unwrap().error.is_some());
    }
    #[test]
    fn anchor_alignment_translates_attached_bezier_handles_exactly() {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let a = app.doc.add(
            "Curve",
            Geometry::Curve {
                points: [[0., 0.], [0.25, 0.], [0.75, 1.], [1., 1.]],
            },
            [0., 0.],
            [20., 20.],
        );
        let b = app
            .doc
            .add("Reference", Geometry::Rectangle, [40., 0.], [20., 20.]);
        app.selected = Some(a);
        app.selection = BTreeSet::from([a, b]);
        app.open_node_editor();
        selected(&mut app, &[(0, 0), (1, 0)]);
        let original = app.node_editor.as_ref().unwrap().model.clone();
        command(
            &mut app,
            ArtworkCommand::Align {
                axis: Axis::Horizontal,
                alignment: Alignment::End,
            },
        );
        let e = app.node_editor.as_ref().unwrap();
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        assert_eq!(e.model.node(id).unwrap().anchor, Point::new(40., 0.));
        assert_eq!(
            e.model.node(id).unwrap().outgoing,
            original
                .node(id)
                .unwrap()
                .outgoing
                .map(|p| p + kurbo::Vec2::new(40., 0.))
        );
        assert_eq!(
            e.model
                .node(NodeId {
                    subpath: 0,
                    index: 1
                })
                .unwrap(),
            original
                .node(NodeId {
                    subpath: 0,
                    index: 1
                })
                .unwrap()
        );
    }
    #[test]
    fn escape_cancels_pending_work_and_blocked_actions_do_not_touch_source() {
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (0, 1), (1, 0)]);
        let before = app.doc.clone();
        app.apply_artwork(ArtworkCommand::Distribute {
            axis: Axis::Horizontal,
        });
        assert!(app.node_editor.as_ref().unwrap().working());
        let selection = app.node_editor.as_ref().unwrap().selections();
        selection::apply(
            app.node_editor.as_mut().unwrap(),
            selection::Selection::Clear,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().selections(), selection);
        assert!(!rounding::can_begin(app.node_editor.as_ref().unwrap()));
        app.node_workbench_escape();
        assert!(!app.node_editor.as_ref().unwrap().working());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.node_pointer((10., 10.).into(), NodePointerPhase::Down, false, false, 0.1);
        app.apply_artwork(ArtworkCommand::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::End,
        });
        assert!(app.node_editor.as_ref().unwrap().arrangement_job.is_none());
        assert_eq!(app.doc, before);
        app.cancel_node_drag();
        app.changed();
        let changed = app.doc.clone();
        app.apply_artwork(ArtworkCommand::AlignCenters);
        assert_eq!(app.doc, changed);
        assert!(app.node_editor.as_ref().unwrap().arrangement_job.is_none());
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::native_menu::{Action, Item, Snapshot};
    fn enabled(snapshot: &Snapshot, action: Action) -> bool {
        fn find(items: &[Item], action: Action) -> Option<bool> {
            items.iter().find_map(|item| {
                if item.action == Some(action) {
                    Some(item.enabled)
                } else {
                    item.submenu.as_ref().and_then(|s| find(&s.items, action))
                }
            })
        }
        snapshot
            .sections
            .iter()
            .find_map(|s| find(&s.items, action))
            .unwrap()
    }
    #[test]
    fn native_menu_admission_tracks_node_selection_and_dispatches_same_command() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |_| {},
        );
        let mut app = super::tests::fixture();
        assert!(!enabled(&app.menu_snapshot(&ctx), Action::AlignLeft));
        super::tests::selected(&mut app, &[(0, 0), (1, 0)]);
        assert!(enabled(&app.menu_snapshot(&ctx), Action::AlignLeft));
        assert!(!enabled(&app.menu_snapshot(&ctx), Action::DistributeH));
        assert!(!enabled(&app.menu_snapshot(&ctx), Action::Delete));
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::AlignTop));
        super::tests::wait(&mut app);
        assert_eq!(app.history.undo.len(), 1);
        assert_ne!(app.doc, before);
        super::tests::selected(&mut app, &[(0, 0), (0, 1), (1, 0)]);
        assert!(enabled(&app.menu_snapshot(&ctx), Action::DistributeH));
        app.apply_artwork(ArtworkCommand::Distribute {
            axis: crate::commands::Axis::Horizontal,
        });
        assert!(!enabled(&app.menu_snapshot(&ctx), Action::AlignLeft));
        assert!(!enabled(&app.menu_snapshot(&ctx), Action::DistributeH));
        app.node_workbench_escape();
    }
    #[test]
    fn compact_and_wide_node_toolbars_keep_both_arrangement_buttons_inside_window() {
        for width in [1000., 1280., 1700.] {
            let ctx = egui::Context::default();
            let mut app = super::tests::fixture();
            super::tests::selected(&mut app, &[(0, 0), (0, 1), (1, 0)]);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::Vec2::new(width, 900.),
                    )),
                    focused: true,
                    ..Default::default()
                },
                |ctx| {
                    app.top(ctx);
                    egui::CentralPanel::default().show(ctx, |_| {});
                },
            );
            for key in ["alignment-toolbar-test", "distribution-toolbar-test"] {
                let rect = ctx
                    .data_mut(|d| d.get_temp::<egui::Rect>(egui::Id::new(key)))
                    .expect("node arrangement button must exist");
                assert!(
                    rect.left() >= 0. && rect.right() <= width,
                    "{key} must fit at {width}: {rect:?}"
                );
            }
            assert!(
                !app.arrangement_panel_open,
                "node tools preserve standard sidebar"
            );
        }
    }
}
