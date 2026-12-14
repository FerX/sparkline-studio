//! Explicit object-aware Join/Close proposals; no intermediate document publication.
use super::SelectedSource;
use crate::{
    document::Document,
    nodes::{joining::Method, NodeModel},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Join { method: Method, receiver: u64 },
    Close { method: Method },
}
pub struct Prepared {
    pub models: Vec<(u64, NodeModel)>,
    pub removed: BTreeSet<u64>,
    pub receiver: Option<u64>,
    pub proposal: Option<crate::commands::Proposal>,
}

/// UI admission and worker use the same ownership refusal keys.
pub fn compatibility(doc: &Document, receiver: u64, donor: u64) -> Result<(), &'static str> {
    let a = doc
        .objects
        .iter()
        .find(|o| o.id == receiver)
        .ok_or("node.joining.missing")?;
    let b = doc
        .objects
        .iter()
        .find(|o| o.id == donor)
        .ok_or("node.joining.missing")?;
    if a.location != b.location {
        return Err("node.joining.frame");
    }
    if a.layer_id != b.layer_id {
        return Err("node.joining.layer");
    }
    if a.processing_assigned != b.processing_assigned
        || a.processing_policy != b.processing_policy
        || a.nesting_role != b.nesting_role
    {
        return Err("node.joining.processing");
    }
    let groups = |id| {
        doc.groups
            .iter()
            .filter(|g| g.member_ids.contains(&id))
            .map(|g| g.id)
            .collect::<BTreeSet<_>>()
    };
    if groups(receiver) != groups(donor) {
        return Err("node.joining.group");
    }
    let wanted = BTreeSet::from([receiver, donor]);
    if !doc.artwork_visible(a)
        || !doc.artwork_visible(b)
        || !a.manual_bridge_anchors.is_empty()
        || !b.manual_bridge_anchors.is_empty()
        || doc
            .groups
            .iter()
            .any(|g| g.source.is_some() && g.member_ids.iter().any(|id| wanted.contains(id)))
        || doc
            .linked_artwork
            .iter()
            .any(|l| l.endpoint_ids().iter().any(|id| wanted.contains(id)))
        || doc
            .box_families
            .iter()
            .any(|f| f.members.iter().any(|m| wanted.contains(&m.object_id)))
        || doc
            .box_copies
            .iter()
            .any(|c| wanted.contains(&c.member.object_id))
        || doc.variable_templates.iter().any(|t| {
            t.source_object_ids
                .iter()
                .chain(&t.generated_object_ids)
                .any(|id| wanted.contains(id))
        })
    {
        return Err("node.joining.dependency");
    }
    Ok(())
}

pub fn prepare(
    doc: &Document,
    sources: &[SelectedSource],
    operation: Operation,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err("node.arrange.cancelled".to_string())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let mut owners = BTreeMap::new();
    let mut count = 0usize;
    let mut selected = Vec::new();
    for (owner, model, ids) in sources {
        checkpoint()?;
        if owners.insert(*owner, model).is_some() || !doc.objects.iter().any(|o| o.id == *owner) {
            return Err("node.joining.missing".into());
        }
        count = count.saturating_add(
            model
                .subpaths()
                .iter()
                .map(|p| p.nodes.len())
                .sum::<usize>(),
        );
        if count > 100_000 {
            return Err("node.joining.invalid".into());
        }
        for (i, id) in ids.iter().enumerate() {
            if i % 256 == 0 {
                checkpoint()?;
            }
            model.node(*id).map_err(|_| "node.joining.invalid")?;
            selected.push((*owner, *id));
        }
    }
    selected.sort_unstable();
    let mut models = Vec::new();
    let mut removed = BTreeSet::new();
    let mut receiver = None;
    match operation {
        Operation::Join {
            method,
            receiver: target,
        } => {
            if selected.len() != 2 {
                return Err("node.joining.endpoints".into());
            }
            let (a, b) = (selected[0], selected[1]);
            if target != a.0 && target != b.0 {
                return Err("node.joining.missing".into());
            }
            let mut model;
            let mut first = a.1;
            let mut second = b.1;
            if a.0 == b.0 {
                model = (*owners[&a.0]).clone();
            } else {
                let donor = if target == a.0 { b.0 } else { a.0 };
                compatibility(doc, target, donor).map_err(str::to_string)?;
                let offset = owners[&target].subpaths().len();
                model = owners[&target]
                    .combined(owners[&donor])
                    .map_err(|_| "node.joining.invalid")?;
                if a.0 == donor {
                    first.subpath += offset;
                } else {
                    second.subpath += offset;
                }
                removed.insert(donor);
                receiver = Some(target);
            }
            model
                .join_with(first, second, method)
                .map_err(|_| "node.joining.invalid")?;
            models.push((target, model));
        }
        Operation::Close { method } => {
            if selected.is_empty() {
                return Err("node.joining.contours".into());
            }
            for (owner, before, ids) in sources {
                checkpoint()?;
                let mut model = before.clone();
                for contour in ids.iter().map(|id| id.subpath).collect::<BTreeSet<_>>() {
                    checkpoint()?;
                    if !model.subpaths()[contour].closed {
                        model
                            .close_with(contour, method)
                            .map_err(|_| "node.joining.invalid")?;
                    }
                }
                if model != *before {
                    models.push((*owner, model));
                }
            }
        }
    }
    checkpoint()?;
    let mut proposal = if models.is_empty() {
        None
    } else {
        Some(super::adopt_models(doc, &models, cancel)?)
    };
    if let (Some(target), Some(current)) = (receiver, proposal.as_mut()) {
        let donor = *removed.first().ok_or("node.joining.missing")?;
        let provenance = doc
            .objects
            .iter()
            .filter(|o| o.id == target || o.id == donor)
            .flat_map(|o| o.effective_imported_sources());
        current
            .document
            .objects
            .iter_mut()
            .find(|o| o.id == target)
            .ok_or("node.joining.missing")?
            .set_imported_contributors(provenance)?;
        *current = crate::commands::propose_cancellable(
            &current.document,
            &[donor],
            crate::commands::ArtworkCommand::Delete,
            cancel,
        )?;
        current.selection = vec![target];
    }
    checkpoint()?;
    Ok(Prepared {
        models,
        removed,
        receiver,
        proposal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Geometry, nodes::NodeId};
    fn id(subpath: usize, index: usize) -> NodeId {
        NodeId { subpath, index }
    }
    pub(super) fn fixture() -> (Document, Vec<SelectedSource>) {
        let mut doc = Document::default();
        let a = doc.add("Receiver", Geometry::Rectangle, [0., 0.], [10., 10.]);
        let b = doc.add("Donor", Geometry::Rectangle, [20., 0.], [10., 10.]);
        let c = doc.add("Unchanged", Geometry::Rectangle, [70., 70.], [10., 10.]);
        let mut first = kurbo::BezPath::new();
        first.move_to((0., 0.));
        first.curve_to((3., -4.), (7., 4.), (10., 0.));
        let mut second = kurbo::BezPath::new();
        second.move_to((20., 0.));
        second.curve_to((23., 5.), (27., -3.), (30., 0.));
        second.move_to((40., 40.));
        second.line_to((50., 40.));
        second.line_to((50., 50.));
        second.close_path();
        crate::commands::replace_path(&mut doc.objects[0], first).unwrap();
        crate::commands::replace_path(&mut doc.objects[1], second).unwrap();
        doc.create_group(doc.objects[0].location, "Pair", &[a, b, c])
            .unwrap();
        let cancel = AtomicBool::new(false);
        let sources = vec![
            (
                a,
                doc.objects[0].node_model(&cancel).unwrap(),
                BTreeSet::from([id(0, 1)]),
            ),
            (
                b,
                doc.objects[1].node_model(&cancel).unwrap(),
                BTreeSet::from([id(0, 0)]),
            ),
        ];
        (doc, sources)
    }
    #[test]
    fn cross_owner_join_keeps_receiver_identity_and_every_secondary_contour_in_one_proposal() {
        for target in [1, 2] {
            let (doc, sources) = fixture();
            let before = doc.clone();
            let prepared = prepare(
                &doc,
                &sources,
                Operation::Join {
                    method: Method::Bridge,
                    receiver: target,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            let donor = if target == 1 { 2 } else { 1 };
            assert_eq!(prepared.removed, BTreeSet::from([donor]));
            let result = prepared.proposal.unwrap().document;
            assert_eq!(result.objects.len(), 2);
            assert_eq!(doc, before);
            assert_eq!(result.objects.last(), doc.objects.last());
            let receiver = result.objects.iter().find(|o| o.id == target).unwrap();
            let original = doc.objects.iter().find(|o| o.id == target).unwrap();
            assert_eq!(
                (
                    receiver.id,
                    &receiver.name,
                    receiver.layer_id,
                    receiver.location
                ),
                (
                    original.id,
                    &original.name,
                    original.layer_id,
                    original.location
                )
            );
            let model = receiver.node_model(&AtomicBool::new(false)).unwrap();
            assert_eq!(model.subpaths().len(), 2);
            assert_eq!(
                model
                    .subpaths()
                    .iter()
                    .map(|p| p.nodes.len())
                    .sum::<usize>(),
                7
            );
            assert_eq!(result.groups[0].id, doc.groups[0].id);
            assert!(!result.groups[0].member_ids.contains(&donor));
            result.validate().unwrap();
        }
    }
    #[test]
    fn incompatible_layer_group_dependencies_invalid_last_id_and_cancel_never_consume_an_owner() {
        let (base, sources) = fixture();
        let operation = Operation::Join {
            method: Method::Midpoint,
            receiver: 1,
        };
        for case in 0..6 {
            let mut doc = base.clone();
            let mut selected = sources.clone();
            match case {
                0 => {
                    let l = doc
                        .add_layer(
                            "Other",
                            [0, 0, 0],
                            crate::document::LayerMode::Line,
                            1000.,
                            20.,
                        )
                        .unwrap();
                    doc.assign_layer(&[2], l).unwrap();
                }
                1 => {
                    doc.groups[0].member_ids.retain(|id| *id != 2);
                }
                2 => doc.objects[1].manual_bridge_anchors.push([20., 0.]),
                3 => {
                    selected[1].2.insert(id(9, 0));
                }
                4 => {
                    selected.push(selected[0].clone());
                }
                _ => {}
            }
            let before = doc.clone();
            assert!(prepare(&doc, &selected, operation, &AtomicBool::new(case == 5)).is_err());
            assert_eq!(doc, before);
        }
    }
    #[test]
    fn bulk_close_invalid_last_contour_is_atomic_and_closed_no_op_publishes_nothing() {
        let (doc, mut sources) = fixture();
        let before = sources.clone();
        assert!(prepare(
            &doc,
            &sources,
            Operation::Close {
                method: Method::Bridge
            },
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(sources, before);
        sources[1].2 = BTreeSet::from([id(1, 0)]);
        sources.remove(0);
        let result = prepare(
            &doc,
            &sources,
            Operation::Close {
                method: Method::Bridge,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(result.models.is_empty());
        assert!(result.proposal.is_none());
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    #[test]
    fn combination_retains_both_imported_sources_and_canonicalizes_shared_leaves() {
        let (mut doc, sources) = super::tests::fixture();
        for index in 0..2 {
            doc.objects[index].imported_source = Some(crate::document::ImportedSource {
                format: crate::document::ImportedFormat::Svg,
                source_sha256: format!("{:064x}", index + 1),
                element_id: Some(format!("path{index}")),
                group_ids: vec![],
            });
        }
        doc.validate().unwrap();
        let expected = doc
            .objects
            .iter()
            .flat_map(|o| o.effective_imported_sources())
            .collect::<Vec<_>>();
        let prepared = prepare(
            &doc,
            &sources,
            Operation::Join {
                method: Method::Bridge,
                receiver: 2,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let result = prepared.proposal.unwrap().document;
        let receiver = result.objects.iter().find(|o| o.id == 2).unwrap();
        assert_eq!(receiver.effective_imported_sources(), expected);
        assert!(receiver.imported_source.is_none());
        result.validate().unwrap();
    }
}

#[cfg(test)]
mod typed_tests {
    use super::*;
    #[test]
    fn typed_and_native_selected_join_share_exact_source_and_coupling_proposals() {
        let (mut doc, sources) = super::tests::fixture();
        let compound = sources[0].1.combined(&sources[1].1).unwrap();
        crate::commands::replace_path(&mut doc.objects[0], compound.to_path().unwrap()).unwrap();
        let cancel = AtomicBool::new(false);
        let snapshot = super::super::snapshot(&doc, 1, &cancel).unwrap();
        let first = crate::nodes::NodeId {
            subpath: 0,
            index: 1,
        };
        let second = crate::nodes::NodeId {
            subpath: 1,
            index: 0,
        };
        let native = prepare(
            &doc,
            &[(1, snapshot.model, BTreeSet::from([first, second]))],
            Operation::Join {
                method: Method::Midpoint,
                receiver: 1,
            },
            &cancel,
        )
        .unwrap()
        .proposal
        .unwrap();
        let typed = super::super::edit(
            &doc,
            1,
            &snapshot.version,
            false,
            &super::super::Edit::JoinWith {
                first,
                second,
                method: Method::Midpoint,
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(typed.document, native.document);
        assert_eq!(typed.selection, native.selection);
    }
}
