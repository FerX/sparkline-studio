//! Picked-contour trim proposals retaining the original node owner and peer models.
use super::SelectedSource;
use crate::{
    document::{Document, Geometry},
    nodes::{NodeId, NodeModel},
    path_editing::{self, PathSource},
};
use kurbo::{BezPath, ParamCurve};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub owner: u64,
    pub segment: NodeId,
    pub t: f64,
}
#[derive(Debug)]
pub struct Prepared {
    pub owner: u64,
    pub model: NodeModel,
    pub removed: Vec<BezPath>,
}
pub fn prepare(
    doc: &Document,
    sources: &[SelectedSource],
    pick: Pick,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err("Node trim cancelled".to_owned())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let models: BTreeMap<_, _> = sources.iter().map(|(o, m, _)| (*o, m)).collect();
    if models.len() != sources.len() || !pick.t.is_finite() || !(0.0..=1.0).contains(&pick.t) {
        return Err("Invalid node trim source or target".into());
    }
    let target_object = doc
        .objects
        .iter()
        .find(|o| o.id == pick.owner)
        .ok_or("Node trim owner no longer exists")?;
    if !target_object.visible || matches!(target_object.geometry, Geometry::Image { .. }) {
        return Err("Select a visible vector contour to trim".into());
    }
    for owner in models.keys() {
        checkpoint()?;
        if !doc
            .objects
            .iter()
            .any(|o| o.id == *owner && o.location == target_object.location)
        {
            return Err("Node trim sources must share one physical frame".into());
        }
    }
    let model = *models
        .get(&pick.owner)
        .ok_or("Node trim source is not in the current session")?;
    let picked = model
        .segment(pick.segment)
        .map_err(|e| format!("Invalid node trim segment: {e:?}"))?
        .eval(pick.t);
    let target = PathSource {
        object_id: pick.owner,
        path: model
            .contour_path(pick.segment.subpath)
            .map_err(|e| format!("Invalid node trim contour: {e:?}"))?,
    };
    let mut cutters = Vec::new();
    for object in &doc.objects {
        checkpoint()?;
        if object.id != pick.owner
            && object.visible
            && object.location == target_object.location
            && !matches!(object.geometry, Geometry::Image { .. })
        {
            let path = if let Some(model) = models.get(&object.id) {
                model
                    .to_path()
                    .map_err(|e| format!("Invalid node cutter: {e:?}"))?
            } else {
                object.path()
            };
            cutters.push(PathSource {
                object_id: object.id,
                path,
            });
            if cutters.len() > 100 {
                return Err("Node trim supports at most 100 cutter objects".into());
            }
        }
    }
    let mut own_cutters = BezPath::new();
    for i in 0..model.subpaths().len() {
        checkpoint()?;
        if i != pick.segment.subpath {
            own_cutters.extend(
                model
                    .contour_path(i)
                    .map_err(|e| format!("Invalid node cutter contour: {e:?}"))?
                    .elements()
                    .iter()
                    .copied(),
            );
        }
    }
    if !own_cutters.is_empty() {
        cutters.push(PathSource {
            object_id: pick.owner,
            path: own_cutters,
        });
    }
    let partition = path_editing::prepare_trim(&target, &cutters, 0.001, cancel)?;
    let proposal = partition.proposal_at(picked, cancel)?;
    let mut surviving = BezPath::new();
    for path in proposal.replacements {
        surviving.extend(path.elements().iter().copied());
    }
    let model = model
        .replacing_contour(pick.segment.subpath, &surviving, cancel)
        .map_err(|e| format!("Invalid trimmed nodes: {e:?}"))?;
    checkpoint()?;
    Ok(Prepared {
        owner: pick.owner,
        model,
        removed: proposal.removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::path_editing::adopt_paths, document::Geometry, nodes::NodeKind,
        path_editing::PathEditProposal,
    };
    use std::collections::BTreeSet;
    fn path(points: &[(f64, f64)]) -> BezPath {
        let mut p = BezPath::new();
        p.move_to(points[0]);
        for q in &points[1..] {
            p.line_to(*q);
        }
        p
    }
    fn add(doc: &mut Document, name: &str, path: BezPath) -> u64 {
        let id = doc.add(name, Geometry::Rectangle, [0., 0.], [1., 1.]);
        adopt_paths(
            doc,
            &PathEditProposal {
                source_ids: vec![id],
                replacements: vec![path],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        id
    }
    fn fixture() -> (Document, Vec<SelectedSource>, Pick) {
        let mut d = Document::default();
        let owner = add(&mut d, "Target", path(&[(0., 0.), (30., 0.)]));
        add(&mut d, "Left boundary", path(&[(10., -5.), (10., 5.)]));
        add(&mut d, "Right boundary", path(&[(20., -5.), (20., 5.)]));
        let sources = d
            .objects
            .iter()
            .map(|o| {
                (
                    o.id,
                    NodeModel::from_path(&o.path()).unwrap(),
                    BTreeSet::new(),
                )
            })
            .collect();
        (
            d,
            sources,
            Pick {
                owner,
                segment: NodeId {
                    subpath: 0,
                    index: 0,
                },
                t: 0.5,
            },
        )
    }
    #[test]
    fn middle_interval_splits_into_two_subpaths_under_one_unchanged_owner() {
        let (doc, sources, pick) = fixture();
        let before = doc.clone();
        let result = prepare(&doc, &sources, pick, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.owner, pick.owner);
        assert_eq!(result.model.subpaths().len(), 2);
        let spans: Vec<_> = result.model.to_path().unwrap().segments().collect();
        assert_eq!(
            (spans[0].start(), spans[0].end()),
            (kurbo::Point::new(0., 0.), kurbo::Point::new(10., 0.))
        );
        assert_eq!(
            (spans[1].start(), spans[1].end()),
            (kurbo::Point::new(20., 0.), kurbo::Point::new(30., 0.))
        );
        assert_eq!(
            result.removed[0].elements(),
            path(&[(10., 0.), (20., 0.)]).elements()
        );
        let proposal = super::super::adopt_models(
            &doc,
            &[(result.owner, result.model)],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.document.objects.len(), 3);
        assert_eq!(proposal.document.objects[0].id, pick.owner);
        assert_eq!(proposal.document.objects[1..], doc.objects[1..]);
        assert_eq!(doc, before);
    }
    #[test]
    fn untouched_compound_contour_retains_explicit_node_coupling() {
        let (mut doc, _, pick) = fixture();
        let mut compound = path(&[(0., 0.), (30., 0.)]);
        compound.extend(
            path(&[(0., 40.), (10., 40.), (20., 40.)])
                .elements()
                .iter()
                .copied(),
        );
        let mut model = NodeModel::from_path(&compound).unwrap();
        model
            .set_kind(
                NodeId {
                    subpath: 1,
                    index: 1,
                },
                NodeKind::Symmetric,
            )
            .unwrap();
        let original = model.subpaths()[1].clone();
        let sources = vec![(pick.owner, model, BTreeSet::new())];
        let result = prepare(&doc, &sources, pick, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.model.subpaths().len(), 3);
        assert_eq!(result.model.subpaths()[2], original);
        doc.objects[1].visible = false;
        doc.objects[2].visible = false;
        assert!(prepare(&doc, &sources, pick, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn edited_peer_model_is_used_as_the_cutter_without_reassigning_it() {
        let (doc, mut sources, pick) = fixture();
        let peer_before = sources[1].1.clone();
        let node = NodeId {
            subpath: 0,
            index: 0,
        };
        sources[1]
            .1
            .move_anchor(node, kurbo::Point::new(12., -5.))
            .unwrap();
        sources[1]
            .1
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 1,
                },
                kurbo::Point::new(12., 5.),
            )
            .unwrap();
        let result = prepare(&doc, &sources, pick, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            result.model.subpaths()[0].nodes.last().unwrap().anchor,
            kurbo::Point::new(12., 0.)
        );
        assert_eq!(
            NodeModel::from_path(&doc.objects[1].path()).unwrap(),
            peer_before
        );
    }
    #[test]
    fn invalid_duplicate_cancelled_and_ambiguous_trim_never_produce_a_proposal() {
        let (doc, mut sources, pick) = fixture();
        let cancel = AtomicBool::new(true);
        assert!(prepare(&doc, &sources, pick, &cancel).is_err());
        assert!(prepare(
            &doc,
            &sources,
            Pick {
                t: f64::NAN,
                ..pick
            },
            &AtomicBool::new(false)
        )
        .is_err());
        sources.push(sources[0].clone());
        assert!(prepare(&doc, &sources, pick, &AtomicBool::new(false)).is_err());
        sources.pop();
        let mut overlap = doc.clone();
        let id = overlap.objects[1].id;
        adopt_paths(
            &mut overlap,
            &PathEditProposal {
                source_ids: vec![id],
                replacements: vec![path(&[(5., 0.), (25., 0.)])],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        let only_target = vec![sources[0].clone()];
        assert!(
            prepare(&overlap, &only_target, pick, &AtomicBool::new(false))
                .unwrap_err()
                .contains("overlapping")
        );
    }
}

#[cfg(test)]
mod contour_tests {
    use super::*;
    use kurbo::{Point, Rect, Shape};
    use std::collections::BTreeSet;
    fn add(doc: &mut Document, path: BezPath) -> u64 {
        let id = doc.add("Source", Geometry::Rectangle, [0., 0.], [1., 1.]);
        crate::commands::path_editing::adopt_paths(
            doc,
            &crate::path_editing::PathEditProposal {
                source_ids: vec![id],
                replacements: vec![path],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        id
    }
    fn line(x: f64) -> BezPath {
        let mut p = BezPath::new();
        p.move_to((x, -5.));
        p.line_to((x, 25.));
        p
    }
    #[test]
    fn closed_trim_opens_only_the_picked_interval_without_a_new_bridge() {
        let mut doc = Document::default();
        let owner = add(&mut doc, Rect::new(0., 0., 30., 20.).to_path(1e-6));
        add(&mut doc, line(10.));
        add(&mut doc, line(20.));
        let model = NodeModel::from_path(&doc.objects[0].path()).unwrap();
        let result = prepare(
            &doc,
            &[(owner, model, BTreeSet::new())],
            Pick {
                owner,
                segment: NodeId {
                    subpath: 0,
                    index: 0,
                },
                t: 0.5,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.model.subpaths().len(), 1);
        assert!(!result.model.subpaths()[0].closed);
        let path = result.model.to_path().unwrap();
        let edges: Vec<_> = path.segments().collect();
        assert_eq!(edges.first().unwrap().start(), Point::new(20., 0.));
        assert_eq!(edges.last().unwrap().end(), Point::new(10., 0.));
        // Both cutters also split the opposite side; retaining those source pieces
        // does not authorize a simplification/merge of their collinear vertices.
        assert_eq!(edges.len(), 7);
        assert!(edges
            .iter()
            .all(|edge| matches!(edge, kurbo::PathSeg::Line(_))));
        let kept_length: f64 = edges
            .iter()
            .map(|edge| edge.start().distance(edge.end()))
            .sum();
        assert!((kept_length - 90.).abs() < 1e-10);
    }
    #[test]
    fn other_contours_of_the_same_owner_can_cut_without_being_rebuilt() {
        let mut doc = Document::default();
        let mut compound = BezPath::new();
        compound.move_to((0., 0.));
        compound.line_to((30., 0.));
        compound.extend(line(10.).elements().iter().copied());
        compound.extend(line(20.).elements().iter().copied());
        let owner = add(&mut doc, compound);
        let model = NodeModel::from_path(&doc.objects[0].path()).unwrap();
        let original = model.subpaths()[1..].to_vec();
        let result = prepare(
            &doc,
            &[(owner, model, BTreeSet::new())],
            Pick {
                owner,
                segment: NodeId {
                    subpath: 0,
                    index: 0,
                },
                t: 0.5,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.model.subpaths().len(), 4);
        assert_eq!(&result.model.subpaths()[2..], original.as_slice());
        assert_eq!(doc.objects.len(), 1);
    }
}
