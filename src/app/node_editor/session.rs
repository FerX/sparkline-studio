//! Per-object source ownership under one native node session/transaction.
use super::*;
use kurbo::ParamCurve;

#[derive(Clone)]
pub(super) struct Peer {
    pub object_id: u64,
    pub model: NodeModel,
    pub committed: NodeModel,
    pub selected: BTreeSet<NodeId>,
}

pub(super) enum AdmissionError {
    Notice(&'static str),
    Geometry(NodeError),
    Source(String),
}

pub(super) fn admit(
    doc: &crate::document::Document,
    location: crate::document::ArtworkLocation,
    ids: &BTreeSet<u64>,
) -> Result<Vec<Peer>, AdmissionError> {
    if ids.is_empty() {
        return Err(AdmissionError::Notice("node.notice.select_one"));
    }
    let objects: std::collections::BTreeMap<_, _> = doc
        .objects
        .iter()
        .filter(|o| ids.contains(&o.id))
        .map(|o| (o.id, o))
        .collect();
    if objects.len() != ids.len() {
        return Err(AdmissionError::Notice("node.notice.missing"));
    }
    let mut states = Vec::new();
    let mut count = 0usize;
    for id in ids {
        let object = objects[id];
        if object.location != location || !doc.artwork_visible(object) {
            return Err(AdmissionError::Notice("node.notice.editable_vectors"));
        }
        if matches!(object.geometry, Geometry::Image { .. }) {
            return Err(AdmissionError::Notice("node.notice.raster"));
        }
        let model = object
            .node_model(&AtomicBool::new(false))
            .map_err(AdmissionError::Source)?;
        count += model
            .subpaths()
            .iter()
            .map(|p| p.nodes.len())
            .sum::<usize>();
        if count > 100_000 {
            return Err(AdmissionError::Geometry(NodeError::TooComplex));
        }
        states.push(Peer {
            object_id: *id,
            committed: model.clone(),
            model,
            selected: BTreeSet::new(),
        });
    }
    Ok(states)
}

impl NodeEditor {
    pub(super) fn replace_states(&mut self, mut states: Vec<Peer>) {
        let index = states
            .iter()
            .position(|p| p.object_id == self.object_id)
            .unwrap_or(0);
        let first = states.remove(index);
        self.object_id = first.object_id;
        self.model = first.model;
        self.committed = first.committed;
        self.selected = first.selected;
        self.peers = states;
    }

    pub(super) fn objects(&self) -> impl Iterator<Item = (u64, &NodeModel, &BTreeSet<NodeId>)> {
        std::iter::once((self.object_id, &self.model, &self.selected)).chain(
            self.peers
                .iter()
                .map(|p| (p.object_id, &p.model, &p.selected)),
        )
    }
    fn swap(&mut self, peer: &mut Peer) {
        std::mem::swap(&mut self.object_id, &mut peer.object_id);
        std::mem::swap(&mut self.model, &mut peer.model);
        std::mem::swap(&mut self.committed, &mut peer.committed);
        std::mem::swap(&mut self.selected, &mut peer.selected);
    }
    pub(super) fn activate(&mut self, object_id: u64) {
        if let Some(i) = self.peers.iter().position(|p| p.object_id == object_id) {
            let peer = &mut self.peers[i];
            std::mem::swap(&mut self.object_id, &mut peer.object_id);
            std::mem::swap(&mut self.model, &mut peer.model);
            std::mem::swap(&mut self.committed, &mut peer.committed);
            std::mem::swap(&mut self.selected, &mut peer.selected);
            self.hover = None;
        }
    }
    pub(super) fn each_object(&mut self, mut operation: impl FnMut(&mut Self)) {
        let mut peers = std::mem::take(&mut self.peers);
        operation(self);
        for peer in &mut peers {
            self.swap(peer);
            operation(self);
            self.swap(peer);
        }
        self.peers = peers;
    }
    pub(super) fn selection_count(&self) -> usize {
        self.objects().map(|(_, _, s)| s.len()).sum()
    }
    pub(super) fn selections(&self) -> std::collections::BTreeMap<u64, BTreeSet<NodeId>> {
        self.objects().map(|(id, _, s)| (id, s.clone())).collect()
    }
    pub(super) fn restore_selections(
        &mut self,
        before: &std::collections::BTreeMap<u64, BTreeSet<NodeId>>,
    ) {
        self.picking = None;
        self.each_object(|e| e.selected = before.get(&e.object_id).cloned().unwrap_or_default());
    }
    pub(super) fn clear_selections(&mut self) {
        self.picking = None;
        self.each_object(|e| e.selected.clear());
    }
    pub(super) fn rollback(&mut self) {
        self.each_object(|e| {
            e.model = e.committed.clone();
            e.selected.clear();
        });
        self.hover = None;
    }
    #[cfg(test)]
    pub(super) fn edit_selected_objects(&mut self, mut operation: impl FnMut(&mut Self)) {
        if self.working() {
            return;
        }
        let before: std::collections::BTreeMap<_, _> = self
            .objects()
            .map(|(id, m, s)| (id, (m.clone(), s.clone())))
            .collect();
        let mut error = None;
        self.error = None;
        self.each_object(|e| {
            if error.is_none() && !e.selected.is_empty() {
                operation(e);
                error = e.error.clone();
            }
        });
        if error.is_some() {
            self.each_object(|e| {
                let (model, selected) = &before[&e.object_id];
                e.model = model.clone();
                e.selected = selected.clone();
            });
        }
        self.error = error;
    }
    pub(super) fn pick(&self, world: Point, radius: f64) -> Option<(u64, NodeHit)> {
        if let Some(state) = &self.picking {
            if state.matches(self, world, radius) {
                return state.resolve(self, world);
            }
        }
        self.objects()
            .filter_map(|(owner, model, selected)| {
                let hit =
                    workbench::pick_visible(model, world, radius, selected, self.show_all_handles)?;
                let (rank, point) = match hit {
                    NodeHit::Control(target) => {
                        let p = target.point(model)?;
                        (0, p)
                    }
                    NodeHit::Segment(id, t) => (1, model.segment(id).ok()?.eval(t)),
                };
                let preferred = match hit {
                    NodeHit::Control(target) => selected.contains(&target_node(target)),
                    NodeHit::Segment(..) => false,
                };
                Some((rank, point.distance(world), !preferred, owner, hit))
            })
            .min_by(|a, b| {
                a.0.cmp(&b.0)
                    .then(a.1.total_cmp(&b.1))
                    .then(a.2.cmp(&b.2))
                    .then(a.3.cmp(&b.3))
            })
            .map(|(_, _, _, owner, hit)| (owner, hit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyboard_selected_coincident_owner_remains_the_pointed_target() {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let first = app.doc.add(
            "First coincident",
            Geometry::Rectangle,
            [0., 0.],
            [20., 20.],
        );
        let second = app.doc.add(
            "Second coincident",
            Geometry::Rectangle,
            [0., 0.],
            [20., 20.],
        );
        app.selected = Some(first);
        app.selection = BTreeSet::from([first, second]);
        app.open_node_editor();
        let before = app.doc.clone();
        let editor = app.node_editor.as_mut().unwrap();
        for _ in 0..5 {
            selection::apply(editor, selection::Selection::Next(false));
        }
        assert_eq!(editor.object_id, second);
        assert_eq!(
            editor.selected,
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0
            }])
        );
        let (owner, _) = editor
            .pick(Point::ORIGIN, 1.)
            .expect("coincident visible anchor");
        assert_eq!(
            owner, second,
            "hover must not silently replace the explicitly selected coincident owner"
        );
        editor.clear_selections();
        assert_eq!(
            editor.pick(Point::ORIGIN, 1.).unwrap().0,
            first,
            "unselected exact ties keep deterministic owner ordering"
        );
        editor.selected.insert(NodeId {
            subpath: 0,
            index: 0,
        });
        editor
            .model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                Point::new(0.5, 0.),
            )
            .unwrap();
        assert_eq!(
            editor.pick(Point::ORIGIN, 1.).unwrap().0,
            first,
            "a selected farther target cannot override the genuinely nearest control"
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    fn app() -> Studio {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let a = app
            .doc
            .add("First", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let b = app
            .doc
            .add("Second", Geometry::Rectangle, [40., 0.], [20., 20.]);
        app.doc
            .add("Reference", Geometry::Rectangle, [80., 0.], [20., 20.]);
        let layer = app
            .doc
            .add_layer(
                "Second layer",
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
        app.selection = BTreeSet::from([a, b]);
        app.selected = Some(a);
        app.open_node_editor();
        app
    }

    #[test]
    fn native_multi_owner_kind_only_history_reloads_the_persisted_intent() {
        let mut app = app();
        app.node_editor.as_mut().unwrap().each_object(|e| {
            e.model
                .set_kind(
                    NodeId {
                        subpath: 0,
                        index: 0,
                    },
                    NodeKind::Symmetric,
                )
                .unwrap();
        });
        app.node_workbench_sync();
        app.finish_node_jobs();
        let linked = app.doc.clone();
        let linked_undo = app.history.undo.len();
        app.node_editor.as_mut().unwrap().each_object(|e| {
            e.model
                .set_kind(
                    NodeId {
                        subpath: 0,
                        index: 0,
                    },
                    NodeKind::Corner,
                )
                .unwrap();
        });
        app.node_workbench_sync();
        app.finish_node_jobs();
        let independent = app.doc.clone();
        assert_eq!(app.history.undo.len(), linked_undo + 1);
        for (a, b) in linked.objects.iter().zip(&independent.objects) {
            assert_eq!(a.geometry, b.geometry);
            assert_eq!(a.path(), b.path());
        }
        app.node_workbench_history(false);
        assert_eq!(app.doc, linked);
        assert!(app.node_editor.as_ref().unwrap().models_committed());
        assert!(app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .all(|(_, m, _)| m
                .node(NodeId {
                    subpath: 0,
                    index: 0
                })
                .unwrap()
                .kind
                == NodeKind::Symmetric));
        app.node_workbench_history(true);
        assert_eq!(app.doc, independent);
        assert!(app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .all(|(_, m, _)| m
                .node(NodeId {
                    subpath: 0,
                    index: 0
                })
                .unwrap()
                .kind
                == NodeKind::Corner));
        app.node_editor = None;
        app.open_node_editor();
        assert!(app
            .node_editor
            .as_ref()
            .unwrap()
            .objects()
            .all(|(_, m, _)| m
                .node(NodeId {
                    subpath: 0,
                    index: 0
                })
                .unwrap()
                .kind
                == NodeKind::Corner));
        assert_eq!(app.doc, independent);
    }
    fn pointer(app: &mut Studio, p: (f64, f64), phase: NodePointerPhase, add: bool) {
        app.node_pointer(Point::new(p.0, p.1), phase, false, add, 0.5);
        app.finish_node_jobs();
    }
    fn window(app: &mut Studio) {
        pointer(app, (-2., -2.), NodePointerPhase::Down, false);
        pointer(app, (62., 2.), NodePointerPhase::Up, false);
    }
    #[test]
    fn multi_node_window_drag_preserves_identity_layers_groups_and_shared_undo() {
        let mut app = app();
        let before = app.doc.clone();
        assert_eq!(app.node_editor.as_ref().unwrap().objects().count(), 2);
        window(&mut app);
        assert_eq!(app.node_editor.as_ref().unwrap().selection_count(), 4);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (5., 5.), NodePointerPhase::Move, false);
        assert_eq!(app.doc, before);
        pointer(&mut app, (5., 5.), NodePointerPhase::Up, false);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.groups, before.groups);
        assert_eq!(app.doc.objects[2], before.objects[2]);
        for (old, new) in before.objects[..2].iter().zip(&app.doc.objects[..2]) {
            assert_eq!(
                (old.id, old.layer_id, old.location),
                (new.id, new.layer_id, new.location)
            );
            let m = NodeModel::from_path(&new.path()).unwrap();
            assert_eq!(
                m.subpaths()[0].nodes[0].anchor,
                Point::new(old.origin[0] + 5., 5.)
            );
            assert_eq!(
                m.subpaths()[0].nodes[2].anchor,
                Point::new(old.origin[0] + 20., 20.)
            );
        }
        let after = app.doc.clone();
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        assert_eq!(app.node_editor.as_ref().unwrap().objects().count(), 2);
        app.node_workbench_history(true);
        assert_eq!(app.doc, after);
    }
    #[test]
    fn cancellation_restores_all_owners_and_marquee_selection() {
        let mut app = app();
        let before = app.doc.clone();
        window(&mut app);
        let selected = app.node_editor.as_ref().unwrap().selections();
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (4., 5.), NodePointerPhase::Move, false);
        app.node_workbench_escape();
        let e = app.node_editor.as_ref().unwrap();
        assert!(e
            .objects()
            .all(|(_, m, _)| m.subpaths()[0].nodes[0].anchor.y == 0.));
        pointer(&mut app, (70., 30.), NodePointerPhase::Down, false);
        pointer(&mut app, (39., 19.), NodePointerPhase::Move, false);
        app.node_workbench_escape();
        assert_eq!(app.node_editor.as_ref().unwrap().selections(), selected);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn switching_active_source_keeps_global_selection_and_unchanged_primitives() {
        let mut app = app();
        let before = app.doc.clone();
        pointer(&mut app, (0., 0.), NodePointerPhase::Down, true);
        pointer(&mut app, (40., 0.), NodePointerPhase::Down, true);
        let e = app.node_editor.as_ref().unwrap();
        assert_eq!(e.object_id, before.objects[1].id);
        assert_eq!(e.selection_count(), 2);
        pointer(&mut app, (40., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (41., 1.), NodePointerPhase::Up, false);
        assert_ne!(app.doc.objects[0], before.objects[0]);
        assert_ne!(app.doc.objects[1], before.objects[1]);
        app.node_workbench_history(false);
        pointer(&mut app, (40., 0.), NodePointerPhase::Down, false);
        pointer(&mut app, (41., 1.), NodePointerPhase::Up, false);
        assert_eq!(app.doc.objects[0], before.objects[0]);
        assert!(matches!(app.doc.objects[0].geometry, Geometry::Rectangle));
    }
    #[test]
    fn global_selection_navigation_is_object_scoped_and_non_mutating() {
        let mut app = app();
        let before = app.doc.clone();
        let e = app.node_editor.as_mut().unwrap();
        selection::apply(e, selection::Selection::All);
        assert_eq!(e.selection_count(), 8);
        selection::apply(e, selection::Selection::Invert);
        assert_eq!(e.selection_count(), 0);
        for _ in 0..5 {
            selection::apply(e, selection::Selection::Next(false));
        }
        assert_eq!(e.object_id, before.objects[1].id);
        assert_eq!(
            e.selected,
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0
            }])
        );
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn topology_edit_keeps_other_owner_and_bulk_failure_rolls_back_every_model() {
        let mut app = app();
        let before = app.doc.clone();
        let e = app.node_editor.as_mut().unwrap();
        workbench::execute(
            e,
            NodeAction::Delete,
            Some(NodeHit::Segment(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                0.5,
            )),
        );
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.doc.objects[1], before.objects[1]);
        assert_eq!(app.doc.objects[0].id, before.objects[0].id);
        app.node_workbench_history(false);
        let e = app.node_editor.as_mut().unwrap();
        e.peers[0]
            .model
            .delete_node(NodeId {
                subpath: 0,
                index: 2,
            })
            .unwrap();
        e.peers[0].committed = e.peers[0].model.clone();
        e.selected = BTreeSet::from([NodeId {
            subpath: 0,
            index: 0,
        }]);
        e.peers[0].selected = e.selected.clone();
        let models: Vec<_> = e.objects().map(|(_, m, _)| m.clone()).collect();
        arrangement::job::start_bulk(
            &mut app,
            crate::commands::node_editing::bulk::Operation::Delete,
        )
        .unwrap();
        app.finish_node_jobs();
        let e = app.node_editor.as_ref().unwrap();
        assert!(e.error.is_some());
        assert_eq!(
            e.objects().map(|(_, m, _)| m.clone()).collect::<Vec<_>>(),
            models
        );
        assert_eq!(app.doc, before);
    }
    #[test]
    fn admission_rejects_hidden_and_mixed_frame_without_partial_session() {
        let mut app = app();
        app.node_editor = None;
        app.doc.groups.clear();
        app.doc.objects[1].visible = false;
        app.open_node_editor();
        assert!(app.node_editor.is_none());
        app.doc.objects[1].visible = true;
        app.doc.objects[1].location = crate::document::ArtworkLocation::Unplaced {
            unplaced_job: app.doc.active_job,
        };
        app.open_node_editor();
        assert!(app.node_editor.is_none());
        assert!(app.history.undo.is_empty());
    }
}
