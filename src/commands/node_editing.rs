//! Shared independent-contour adoption for native node editing and automation.
pub mod angle;
pub mod arrangement;
pub mod bulk;
#[cfg(test)]
mod coupling_tests;
pub mod crossing;
pub mod extending;
pub mod handles;
pub mod joining;
pub mod precision;
pub mod refining;
pub mod rounding;
pub mod topology;
pub mod trimming;
pub type SelectedSource = (
    u64,
    crate::nodes::NodeModel,
    std::collections::BTreeSet<crate::nodes::NodeId>,
);
use crate::document::{Document, Geometry};
use kurbo::BezPath;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
pub fn adopt(
    source: &Document,
    object_id: u64,
    path: BezPath,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    adopt_many(source, &[(object_id, path)], cancel)
}

/// Validate and publish all changed source paths as one document proposal.
/// Coordinates must already be expressed in the shared owner's physical frame.
#[cfg(test)]
pub fn adopt_many(
    source: &Document,
    paths: &[(u64, BezPath)],
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    adopt_sources(source, paths, None, cancel)
}

/// Publish source curves and explicit node intent through the same proposal authority.
pub fn adopt_models(
    source: &Document,
    models: &[(u64, crate::nodes::NodeModel)],
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let paths = models
        .iter()
        .map(|(id, model)| {
            if cancel.load(Ordering::Acquire) {
                return Err("Node editing cancelled".to_string());
            }
            model
                .to_path()
                .map(|path| (*id, path))
                .map_err(|e| format!("Invalid edited nodes: {e:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    adopt_sources(source, &paths, Some(models), cancel)
}

fn adopt_sources(
    source: &Document,
    paths: &[(u64, BezPath)],
    models: Option<&[(u64, crate::nodes::NodeModel)]>,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err("Node editing cancelled".to_string())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    if paths.is_empty() || paths.len() > source.objects.len() {
        return Err("Select existing vector objects for node editing".into());
    }
    let indices: std::collections::BTreeMap<_, _> = source
        .objects
        .iter()
        .enumerate()
        .map(|(index, object)| (object.id, index))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut owner = None;
    for (id, _) in paths {
        checkpoint()?;
        if !seen.insert(*id) {
            return Err("Duplicate node-edited object".into());
        }
        let index = *indices
            .get(id)
            .ok_or("Node-edited object no longer exists")?;
        let original = &source.objects[index];
        if matches!(original.geometry, Geometry::Image { .. }) {
            return Err("Vectorize the raster before editing nodes".into());
        }
        if owner.is_some_and(|location| location != original.location) {
            return Err("Node-edited objects must share the same physical frame".into());
        }
        owner = Some(original.location);
    }
    let mut changed = std::collections::BTreeSet::new();
    if let Some(models) = models {
        for (id, model) in models {
            checkpoint()?;
            if source.objects[indices[id]].node_model(cancel)? != *model {
                changed.insert(*id);
            }
        }
    }
    let mut draft = if !changed.is_empty() && source.version < crate::document::CURRENT_VERSION {
        source.upgraded_copy()?
    } else {
        source.clone()
    };
    for (index, (id, path)) in paths.iter().enumerate() {
        checkpoint()?;
        if models.is_some() && !changed.contains(id) {
            continue;
        }
        let object = &mut draft.objects[indices[id]];
        super::replace_path(object, path.clone())?;
        object.content_source = None;
        if let Some(models) = models {
            object.node_coupling = Some(crate::nodes::coupling::Coupling::capture(
                &object.geometry,
                &models[index].1,
                cancel,
            )?);
        }
    }
    checkpoint()?;
    draft.validate()?;
    checkpoint()?;
    Ok(super::Proposal {
        document: draft,
        selection: paths.iter().map(|(id, _)| *id).collect(),
    })
}

pub struct Snapshot {
    pub version: String,
    pub model: crate::nodes::NodeModel,
    pub requires_conversion: bool,
    pub requires_unlink: bool,
    pub manual_bridge_count: usize,
}

/// Owner-frame source snapshot. The token detects changed geometry, not permission.
pub fn snapshot(
    source: &Document,
    object_id: u64,
    cancel: &AtomicBool,
) -> Result<Snapshot, String> {
    use kurbo::PathEl;
    use sha2::{Digest, Sha256};
    if cancel.load(Ordering::Acquire) {
        return Err("Node read cancelled".into());
    }
    let object = source
        .objects
        .iter()
        .find(|object| object.id == object_id)
        .ok_or("Node artwork no longer exists")?;
    if matches!(object.geometry, Geometry::Image { .. }) {
        return Err("Vectorize the raster before reading nodes".into());
    }
    let path = object.path();
    let model = object.node_model(cancel)?;
    let mut hash = Sha256::new();
    hash.update(b"sparkline-node-source-v3");
    hash.update(serde_json::to_vec(&object.node_coupling).map_err(|_| "Invalid node coupling")?);
    hash.update(object.id.to_le_bytes());
    hash.update(serde_json::to_vec(&object.location).map_err(|_| "Invalid node owner")?);
    hash.update([u8::from(object.content_source.is_some())]);
    hash.update((object.manual_bridge_anchors.len() as u64).to_le_bytes());
    for anchor in &object.manual_bridge_anchors {
        hash.update(anchor[0].to_bits().to_le_bytes());
        hash.update(anchor[1].to_bits().to_le_bytes());
    }
    let link = source
        .linked_artwork
        .iter()
        .find(|link| link.output_id == object_id);
    hash.update(serde_json::to_vec(&link.map(|link| link.id)).map_err(|_| "Invalid node linkage")?);
    for element in path.elements() {
        if cancel.load(Ordering::Acquire) {
            return Err("Node read cancelled".into());
        }
        let mut point = |point: kurbo::Point| {
            hash.update(point.x.to_bits().to_le_bytes());
            hash.update(point.y.to_bits().to_le_bytes());
        };
        match element {
            PathEl::MoveTo(p) => {
                point(*p);
                hash.update([0]);
            }
            PathEl::LineTo(p) => {
                point(*p);
                hash.update([1]);
            }
            PathEl::QuadTo(a, b) => {
                point(*a);
                point(*b);
                hash.update([2]);
            }
            PathEl::CurveTo(a, b, c) => {
                point(*a);
                point(*b);
                point(*c);
                hash.update([3]);
            }
            PathEl::ClosePath => hash.update([4]),
        }
    }
    Ok(Snapshot {
        version: format!("{:x}", hash.finalize()),
        model,
        requires_conversion: object.content_source.is_some(),
        requires_unlink: link.is_some(),
        manual_bridge_count: object.manual_bridge_anchors.len(),
    })
}

/// Typed native operations; wire schemas are owned by the assistant adapter.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    MoveAnchors {
        nodes: Vec<crate::nodes::NodeId>,
        delta_mm: [f64; 2],
    },
    MoveHandle {
        node: crate::nodes::NodeId,
        side: crate::nodes::HandleSide,
        position_mm: [f64; 2],
        constraint: crate::nodes::NodeKind,
    },
    SetKinds {
        nodes: Vec<crate::nodes::NodeId>,
        constraint: crate::nodes::NodeKind,
    },
    Handles {
        nodes: Vec<crate::nodes::NodeId>,
        operation: crate::nodes::handles::Operation,
    },
    Insert {
        start: crate::nodes::NodeId,
        t: f64,
    },
    Delete {
        nodes: Vec<crate::nodes::NodeId>,
    },
    Close {
        subpath: usize,
    },
    Split {
        node: crate::nodes::NodeId,
    },
    JoinWith {
        first: crate::nodes::NodeId,
        second: crate::nodes::NodeId,
        method: crate::nodes::joining::Method,
    },
    CloseWith {
        subpath: usize,
        method: crate::nodes::joining::Method,
    },
    Join {
        first: crate::nodes::NodeId,
        second: crate::nodes::NodeId,
    },
}

pub fn edit(
    source: &Document,
    object_id: u64,
    expected_version: &str,
    convert_to_contours: bool,
    edit: &Edit,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let snapshot = snapshot(source, object_id, cancel)?;
    if snapshot.version != expected_version {
        return Err("Node source changed; read fresh nodes before editing".into());
    }
    if snapshot.requires_unlink {
        return Err("Unlink generated artwork explicitly before editing nodes".into());
    }
    if snapshot.requires_conversion && !convert_to_contours {
        return Err("Explicit conversion to contours is required".into());
    }
    let mut model = snapshot.model;
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err("Node editing cancelled".to_string())
        } else {
            Ok(())
        }
    };
    let node_result = |result: Result<(), crate::nodes::NodeError>| {
        result.map_err(|error| format!("Invalid node edit: {error:?}"))
    };
    let selected = |nodes: &[crate::nodes::NodeId]| -> Result<Vec<crate::nodes::NodeId>, String> {
        let mut sorted = nodes.to_vec();
        sorted.sort_unstable();
        if sorted.is_empty() || sorted.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("Node selection must be nonempty and unique".into());
        }
        Ok(sorted)
    };
    checkpoint()?;
    match edit {
        Edit::MoveAnchors { nodes, delta_mm } => {
            if !delta_mm.iter().all(|value| value.is_finite()) {
                return Err("Node displacement must be finite".into());
            }
            for id in selected(nodes)? {
                checkpoint()?;
                let anchor = model
                    .node(id)
                    .map_err(|error| format!("Invalid node: {error:?}"))?
                    .anchor;
                node_result(
                    model.move_anchor(id, anchor + kurbo::Vec2::new(delta_mm[0], delta_mm[1])),
                )?;
            }
        }
        Edit::MoveHandle {
            node,
            side,
            position_mm,
            constraint,
        } => {
            node_result(model.set_kind(*node, *constraint))?;
            node_result(model.move_handle(
                *node,
                *side,
                kurbo::Point::new(position_mm[0], position_mm[1]),
            ))?;
        }
        Edit::SetKinds { nodes, constraint } => {
            for id in selected(nodes)? {
                checkpoint()?;
                node_result(model.set_kind(id, *constraint))?;
            }
        }
        Edit::Handles { nodes, operation } => {
            for id in selected(nodes)? {
                checkpoint()?;
                node_result(model.edit_handle(id, *operation))?;
            }
        }
        Edit::Insert { start, t } => {
            model
                .insert_on_segment(*start, *t)
                .map_err(|error| format!("Invalid node insertion: {error:?}"))?;
        }
        Edit::Delete { nodes } => {
            for id in selected(nodes)?.into_iter().rev() {
                checkpoint()?;
                node_result(model.delete_node(id))?;
            }
        }
        Edit::Close { subpath } => node_result(model.close_subpath(*subpath))?,
        Edit::Split { node } => node_result(model.split_at(*node))?,
        Edit::JoinWith {
            first,
            second,
            method,
        } => node_result(model.join_with(*first, *second, *method))?,
        Edit::CloseWith { subpath, method } => node_result(model.close_with(*subpath, *method))?,
        Edit::Join { first, second } => node_result(model.join_endpoints(*first, *second))?,
    }
    checkpoint()?;
    adopt_models(source, &[(object_id, model)], cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{ContentSource, Op},
        nodes::{NodeId, NodeModel},
        placement::AffinePlacement,
    };
    use kurbo::PathEl;

    #[test]
    fn typed_node_edit_checks_freshness_conversion_and_atomic_bulk_failure() {
        let mut source = Document::default();
        let id = source.add("Shape", Geometry::Rectangle, [10., 20.], [30., 40.]);
        let cancel = AtomicBool::new(false);
        let version = snapshot(&source, id, &cancel).unwrap().version;
        let node = NodeId {
            subpath: 0,
            index: 0,
        };
        let action = Edit::MoveAnchors {
            nodes: vec![node],
            delta_mm: [4., 0.],
        };
        let original = source.clone();
        let moved = edit(&source, id, &version, false, &action, &cancel).unwrap();
        assert_eq!(source, original);
        assert_eq!(
            snapshot(&moved.document, id, &cancel)
                .unwrap()
                .model
                .node(node)
                .unwrap()
                .anchor,
            kurbo::Point::new(14., 20.)
        );
        assert!(edit(&moved.document, id, &version, false, &action, &cancel)
            .err()
            .unwrap()
            .contains("changed"));
        for nodes in [
            vec![],
            vec![node, node],
            vec![
                node,
                NodeId {
                    subpath: 0,
                    index: 999,
                },
            ],
        ] {
            assert!(edit(
                &source,
                id,
                &version,
                false,
                &Edit::MoveAnchors {
                    nodes,
                    delta_mm: [4., 0.]
                },
                &cancel
            )
            .is_err());
            assert_eq!(source, original);
        }
        source.objects[0].content_source = Some(ContentSource::Code(Box::new(
            crate::generators::StoredCode::qr("source"),
        )));
        let version = snapshot(&source, id, &cancel).unwrap().version;
        assert!(edit(&source, id, &version, false, &action, &cancel)
            .err()
            .unwrap()
            .contains("conversion"));
        assert!(edit(&source, id, &version, true, &action, &cancel)
            .unwrap()
            .document
            .objects[0]
            .content_source
            .is_none());
        cancel.store(true, Ordering::Release);
        assert!(edit(&source, id, &version, true, &action, &cancel).is_err());
    }

    #[test]
    fn transformed_source_curves_keep_identity_owner_and_unrelated_artwork_with_exact_history() {
        let mut source = Document::default();
        let id = source.add(
            "Native cubic",
            Geometry::Path {
                ops: vec![Op::M([0., 0.]), Op::C([0.2, 0.9], [0.7, 0.1], [1., 1.])],
            },
            [10., 20.],
            [30., 40.],
        );
        source.objects[0].content_source = Some(ContentSource::Code(Box::new(
            crate::generators::StoredCode::qr("source"),
        )));
        source.objects[0].placement = AffinePlacement::new([0., 1., -1., 0., 80., 5.]).unwrap();
        source.objects[0].manual_bridge_anchors = vec![[10., 20.]];
        source.add(
            "Preserved rectangle",
            Geometry::Rectangle,
            [1., 2.],
            [3., 4.],
        );
        let original = &source.objects[0];
        let mut model = NodeModel::from_path(&original.path()).unwrap();
        let anchor = model
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap()
            .anchor;
        model
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                anchor + kurbo::Vec2::new(4., 0.),
            )
            .unwrap();
        let expected = model.to_path().unwrap();
        let result = adopt(&source, id, expected.clone(), &AtomicBool::new(false)).unwrap();
        let object = &result.document.objects[0];
        assert_eq!(object.id, original.id);
        assert_eq!(object.name, original.name);
        assert_eq!(object.location, original.location);
        assert_eq!(object.layer_id, original.layer_id);
        assert!(object.content_source.is_none());
        assert_eq!(object.placement, AffinePlacement::identity());
        assert_eq!(object.manual_bridge_anchors, vec![[60., 15.]]);
        assert_eq!(result.document.objects[1], source.objects[1]);
        assert_eq!(object.path().elements().len(), expected.elements().len());
        for (actual, expected) in object.path().elements().iter().zip(expected.elements()) {
            match (actual, expected) {
                (PathEl::MoveTo(a), PathEl::MoveTo(b)) => assert!(a.distance(*b) < 1e-10),
                (PathEl::CurveTo(a, b, c), PathEl::CurveTo(d, e, f)) => {
                    assert!(a.distance(*d) < 1e-10);
                    assert!(b.distance(*e) < 1e-10);
                    assert!(c.distance(*f) < 1e-10);
                }
                _ => panic!("Source segment type changed"),
            }
        }
        let mut history = crate::document::History::default();
        history.record(source.clone(), &result.document);
        let mut current = result.document.clone();
        history.undo(&mut current);
        assert_eq!(current, source);
        history.redo(&mut current);
        assert_eq!(current, result.document);
        assert_eq!(result.selection, vec![id]);
    }
    #[test]
    fn missing_empty_nonfinite_and_cancelled_adoption_never_mutate_source() {
        let mut source = Document::default();
        let id = source.add("Shape", Geometry::Rectangle, [1., 2.], [3., 4.]);
        let before = source.clone();
        let path = source.objects[0].path();
        assert!(adopt(&source, u64::MAX, path.clone(), &AtomicBool::new(false)).is_err());
        assert!(adopt(&source, id, BezPath::new(), &AtomicBool::new(false)).is_err());
        let mut invalid = BezPath::new();
        invalid.move_to((f64::NAN, 0.));
        invalid.line_to((1., 1.));
        assert!(adopt(&source, id, invalid, &AtomicBool::new(false)).is_err());
        assert!(adopt(&source, id, path, &AtomicBool::new(true)).is_err());
        assert_eq!(source, before);
    }
    #[test]
    fn raster_refusal_is_atomic_even_with_a_valid_vector_candidate() {
        let mut source = Document::default();
        let id = source.add(
            "Raster",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: std::sync::Arc::new(vec![255; 4]),
            },
            [0., 0.],
            [10., 10.],
        );
        let before = source.clone();
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((10., 10.));
        assert!(adopt(&source, id, path, &AtomicBool::new(false)).is_err());
        assert_eq!(source, before);
    }
}

#[cfg(test)]
mod multi_adoption_tests {
    use super::*;
    use kurbo::Affine;
    fn fixture() -> (Document, Vec<(u64, BezPath)>) {
        let mut source = Document::default();
        let a = source.add("First", Geometry::Rectangle, [0., 0.], [20., 20.]);
        let b = source.add("Second", Geometry::Rectangle, [40., 0.], [20., 20.]);
        source.add("Unrelated", Geometry::Rectangle, [80., 0.], [20., 20.]);
        source
            .create_group(source.objects[0].location, "Pair", &[a, b])
            .unwrap();
        let paths = source.objects[..2]
            .iter()
            .map(|o| (o.id, Affine::translate((5., 7.)) * o.path()))
            .collect();
        (source, paths)
    }
    #[test]
    fn multi_adoption_preserves_owners_layers_groups_and_exact_shared_history() {
        let (source, paths) = fixture();
        let before = source.clone();
        let result = adopt_many(&source, &paths, &AtomicBool::new(false)).unwrap();
        assert_eq!(source, before);
        assert_eq!(result.selection, vec![paths[0].0, paths[1].0]);
        assert_eq!(result.document.groups, source.groups);
        assert_eq!(result.document.objects[2], source.objects[2]);
        for (old, new) in source.objects[..2]
            .iter()
            .zip(&result.document.objects[..2])
        {
            assert_eq!(
                (old.id, &old.name, old.layer_id, old.location),
                (new.id, &new.name, new.layer_id, new.location)
            );
            assert_eq!(new.origin, [old.origin[0] + 5., old.origin[1] + 7.]);
        }
        let mut history = crate::document::History::default();
        history.record(source.clone(), &result.document);
        let mut current = result.document.clone();
        history.undo(&mut current);
        assert_eq!(current, source);
        history.redo(&mut current);
        assert_eq!(current, result.document);
    }
    #[test]
    fn invalid_last_path_missing_and_duplicate_target_publish_nothing() {
        let (source, paths) = fixture();
        let before = source.clone();
        let cancel = AtomicBool::new(false);
        let mut invalid = paths.clone();
        invalid[1].1 = BezPath::new();
        assert!(adopt_many(&source, &invalid, &cancel).is_err());
        invalid = paths.clone();
        invalid[1].0 = u64::MAX;
        assert!(adopt_many(&source, &invalid, &cancel).is_err());
        invalid = paths.clone();
        invalid[1].0 = invalid[0].0;
        assert!(adopt_many(&source, &invalid, &cancel).is_err());
        assert!(adopt_many(&source, &[], &cancel).is_err());
        assert_eq!(source, before);
    }
    #[test]
    fn raster_last_target_rejects_valid_vector_changes() {
        let (mut source, paths) = fixture();
        source.objects[1].geometry = Geometry::Image {
            width: 1,
            height: 1,
            rgba: std::sync::Arc::new(vec![255; 4]),
        };
        source.validate().unwrap();
        let before = source.clone();
        assert!(adopt_many(&source, &paths, &AtomicBool::new(false)).is_err());
        assert_eq!(source, before);
    }
    #[test]
    fn mixed_frames_and_cancellation_reject_entire_batch() {
        let (mut source, paths) = fixture();
        assert!(adopt_many(&source, &paths, &AtomicBool::new(true)).is_err());
        source.groups.clear();
        source.objects[1].location = crate::document::ArtworkLocation::Unplaced {
            unplaced_job: source.active_job,
        };
        source.validate().unwrap();
        let before = source.clone();
        assert!(adopt_many(&source, &paths, &AtomicBool::new(false))
            .err()
            .unwrap()
            .contains("physical frame"));
        assert_eq!(source, before);
    }
}
