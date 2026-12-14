//! Explicit endpoint/boundary preparation; document publication stays shared.
use super::SelectedSource;
use crate::{
    document::{Document, Geometry},
    nodes::{NodeId, NodeModel},
    path_editing::{endpoint::extension_point, Endpoint, PathSource},
};
use kurbo::{BezPath, ParamCurve, Point};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub owner: u64,
    pub endpoint: NodeId,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boundary {
    pub owner: u64,
    pub segment: NodeId,
}
#[derive(Debug)]
pub struct Prepared {
    pub owner: u64,
    pub model: NodeModel,
    pub endpoint: NodeId,
    pub extension: BezPath,
    pub boundary: BezPath,
}

/// Resolve the explicitly hovered source boundary off the UI thread.
pub fn prepare_at(
    doc: &Document,
    sources: &[SelectedSource],
    target: Target,
    point: Point,
    radius: f64,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    if !point.is_finite() || !radius.is_finite() || radius <= 0. {
        return Err("Invalid extension boundary probe".into());
    }
    let location = doc
        .objects
        .iter()
        .find(|o| o.id == target.owner)
        .ok_or("Missing extension owner")?
        .location;
    let models: BTreeMap<_, _> = sources.iter().map(|(o, m, _)| (*o, m)).collect();
    let mut count = 0usize;
    let mut best: Option<(f64, Boundary)> = None;
    let mut tied = false;
    for object in &doc.objects {
        if cancel.load(Ordering::Acquire) {
            return Err("Node extension cancelled".into());
        }
        if object.location != location
            || !doc.artwork_visible(object)
            || matches!(object.geometry, Geometry::Image { .. })
        {
            continue;
        }
        let external;
        let model = match models.get(&object.id) {
            Some(model) => *model,
            None => {
                external = object.node_model(cancel)?;
                &external
            }
        };
        for contour in model.subpaths() {
            count = count.saturating_add(contour.nodes.len());
            if count > 100_000 {
                return Err("Extension boundary picking exceeds 100,000 nodes".into());
            }
        }
        if let Some((segment, t)) = model
            .nearest_segment_cancel(point, radius, cancel)
            .map_err(|e| format!("Cannot pick extension boundary: {e:?}"))?
        {
            let distance = model
                .segment(segment)
                .map_err(|e| format!("Invalid boundary: {e:?}"))?
                .eval(t)
                .distance_squared(point);
            let boundary = Boundary {
                owner: object.id,
                segment,
            };
            match best {
                Some((old, _)) if distance == old => tied = true,
                Some((old, _)) if distance > old => {}
                _ => {
                    best = Some((distance, boundary));
                    tied = false;
                }
            }
        }
    }
    if tied {
        return Err("The hovered extension boundary is ambiguous".into());
    }
    let boundary = best.ok_or("Point at a visible boundary segment")?.1;
    prepare(doc, sources, target, boundary, cancel)
}

pub fn prepare(
    doc: &Document,
    sources: &[SelectedSource],
    target: Target,
    boundary: Boundary,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Node extension cancelled".into());
    }
    let models: BTreeMap<_, _> = sources.iter().map(|(o, m, _)| (*o, m)).collect();
    if models.len() != sources.len() {
        return Err("Duplicate node extension source".into());
    }
    let mut count = 0usize;
    for (_, model, _) in sources {
        if cancel.load(Ordering::Acquire) {
            return Err("Node extension cancelled".into());
        }
        for contour in model.subpaths() {
            count = count.saturating_add(contour.nodes.len());
            if count > 100_000 {
                return Err("Node extension supports at most 100,000 session nodes".into());
            }
        }
    }
    let object = |owner| {
        doc.objects
            .iter()
            .find(|o| {
                o.id == owner
                    && doc.artwork_visible(o)
                    && !matches!(o.geometry, Geometry::Image { .. })
            })
            .ok_or("Choose a visible vector source for node extension")
    };
    let source = object(target.owner)?;
    let boundary_object = object(boundary.owner)?;
    if source.location != boundary_object.location
        || models
            .keys()
            .any(|owner| object(*owner).map_or(true, |o| o.location != source.location))
    {
        return Err("Node extension sources must share one physical frame".into());
    }
    let model = *models
        .get(&target.owner)
        .ok_or("Endpoint is not in the node session")?;
    let contour = model
        .subpaths()
        .get(target.endpoint.subpath)
        .ok_or("Invalid extension contour")?;
    let start = target.endpoint.index == 0;
    if contour.closed
        || contour.nodes.len() < 2
        || (!start && target.endpoint.index != contour.nodes.len() - 1)
    {
        return Err("Choose an open endpoint to extend".into());
    }
    let incident = NodeId {
        subpath: target.endpoint.subpath,
        index: if start { 0 } else { target.endpoint.index - 1 },
    };
    if target.owner == boundary.owner && incident == boundary.segment {
        return Err("Choose a boundary other than the endpoint's incident segment".into());
    }
    let external;
    let boundary_model = match models.get(&boundary.owner) {
        Some(model) => *model,
        None => {
            external = NodeModel::from_path_cancel(&boundary_object.path(), cancel)
                .map_err(|e| format!("Invalid extension boundary: {e:?}"))?;
            &external
        }
    };
    let segment = boundary_model
        .segment(boundary.segment)
        .map_err(|e| format!("Invalid boundary segment: {e:?}"))?;
    let mut edge = BezPath::new();
    edge.move_to(segment.start());
    edge.push(segment.as_path_el());
    let hit = extension_point(
        &PathSource {
            object_id: target.owner,
            path: model
                .contour_path(target.endpoint.subpath)
                .map_err(|e| format!("Invalid extension source: {e:?}"))?,
        },
        if start {
            Endpoint::Start
        } else {
            Endpoint::End
        },
        &PathSource {
            object_id: boundary.owner,
            path: edge.clone(),
        },
        0.001,
        cancel,
    )?;
    let mut extension = BezPath::new();
    extension.move_to(
        model
            .node(target.endpoint)
            .map_err(|e| format!("Invalid extension endpoint: {e:?}"))?
            .anchor,
    );
    extension.line_to(hit);
    let mut changed = model.clone();
    let endpoint = changed
        .extend_open_endpoint(target.endpoint, hit, cancel)
        .map_err(|e| format!("Invalid extended nodes: {e:?}"))?;
    Ok(Prepared {
        owner: target.owner,
        model: changed,
        endpoint,
        extension,
        boundary: edge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Point;
    use std::collections::BTreeSet;
    fn id(index: usize) -> NodeId {
        NodeId { subpath: 0, index }
    }
    fn add(doc: &mut Document, points: &[(f64, f64)]) -> u64 {
        let owner = doc.add("Extension fixture", Geometry::Rectangle, [0., 0.], [1., 1.]);
        let mut path = BezPath::new();
        path.move_to(points[0]);
        for p in &points[1..] {
            path.line_to(*p);
        }
        crate::commands::path_editing::adopt_paths(
            doc,
            &crate::path_editing::PathEditProposal {
                source_ids: vec![owner],
                replacements: vec![path],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        owner
    }
    fn fixture() -> (Document, Vec<SelectedSource>, Target, Boundary) {
        let mut doc = Document::default();
        let owner = add(&mut doc, &[(0., 0.), (5., 0.)]);
        let other = add(&mut doc, &[(3., -2.), (3., 2.), (8., 2.), (8., -2.)]);
        let sources = doc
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
            doc,
            sources,
            Target {
                owner,
                endpoint: id(1),
            },
            Boundary {
                owner: other,
                segment: id(2),
            },
        )
    }
    #[test]
    fn chosen_segment_ignores_interior_crossing_and_shared_adoption_preserves_peer() {
        let (doc, sources, target, boundary) = fixture();
        let before = doc.clone();
        let result = prepare(&doc, &sources, target, boundary, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.owner, target.owner);
        assert_eq!(result.endpoint, id(1));
        assert_eq!(result.model.node(id(1)).unwrap().anchor, Point::new(8., 0.));
        assert_eq!(result.model.subpaths()[0].nodes.len(), 2);
        assert_eq!(
            result.extension.segments().next().unwrap().start(),
            Point::new(5., 0.)
        );
        let proposal = super::super::adopt_models(
            &doc,
            &[(result.owner, result.model)],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.document.objects[0].id, target.owner);
        assert_eq!(proposal.document.objects[1], before.objects[1]);
        assert_eq!(doc, before);
        assert!(prepare(
            &doc,
            &sources,
            target,
            Boundary {
                segment: id(0),
                ..boundary
            },
            &AtomicBool::new(false)
        )
        .is_err());
    }
    #[test]
    fn current_peer_geometry_overrides_document_and_external_boundary_is_supported() {
        let (doc, mut sources, target, boundary) = fixture();
        for index in [2, 3] {
            let p = sources[1].1.node(id(index)).unwrap().anchor;
            sources[1]
                .1
                .move_anchor(id(index), Point::new(10., p.y))
                .unwrap();
        }
        let result = prepare(&doc, &sources, target, boundary, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            result.model.node(id(1)).unwrap().anchor,
            Point::new(10., 0.)
        );
        let result = prepare(
            &doc,
            &sources[..1],
            target,
            boundary,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.model.node(id(1)).unwrap().anchor, Point::new(8., 0.));
    }
    #[test]
    fn invalid_hidden_duplicate_same_incident_and_cancelled_requests_never_publish() {
        let (doc, mut sources, target, boundary) = fixture();
        for endpoint in [id(5), id(usize::MAX)] {
            assert!(prepare(
                &doc,
                &sources,
                Target { endpoint, ..target },
                boundary,
                &AtomicBool::new(false)
            )
            .is_err());
        }
        assert!(prepare(
            &doc,
            &sources,
            target,
            Boundary {
                owner: target.owner,
                segment: id(0)
            },
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(prepare(&doc, &sources, target, boundary, &AtomicBool::new(true)).is_err());
        sources.push(sources[0].clone());
        assert!(prepare(&doc, &sources, target, boundary, &AtomicBool::new(false)).is_err());
        sources.pop();
        let mut hidden = doc.clone();
        hidden.objects[1].visible = false;
        assert!(prepare(&hidden, &sources, target, boundary, &AtomicBool::new(false)).is_err());
        let mut hidden_layer = doc.clone();
        hidden_layer.layers[0].view_enabled = false;
        assert!(prepare(
            &hidden_layer,
            &sources,
            target,
            boundary,
            &AtomicBool::new(false)
        )
        .is_err());
        let mut other_frame = doc.clone();
        other_frame.objects[1].location =
            crate::document::ArtworkLocation::Unplaced { unplaced_job: 999 };
        assert!(prepare(
            &other_frame,
            &sources,
            target,
            boundary,
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(
            doc.objects[0].path().segments().last().unwrap().end(),
            Point::new(5., 0.)
        );
    }
}

#[cfg(test)]
mod picking_tests {
    use super::*;
    use std::collections::BTreeSet;
    fn fixture() -> (Document, Vec<SelectedSource>, Target) {
        let mut d = Document::default();
        for points in [[(0., 0.), (5., 0.)], [(8., -2.), (8., 2.)]] {
            let owner = d.add("Fixture", Geometry::Rectangle, [0., 0.], [1., 1.]);
            let mut path = BezPath::new();
            path.move_to(points[0]);
            path.line_to(points[1]);
            crate::commands::path_editing::adopt_paths(
                &mut d,
                &crate::path_editing::PathEditProposal {
                    source_ids: vec![owner],
                    replacements: vec![path],
                    removed: vec![],
                    bridge_anchors: vec![],
                    tolerance_mm: 0.001,
                    diagnostics: vec![],
                },
            )
            .unwrap();
        }
        let target = Target {
            owner: d.objects[0].id,
            endpoint: NodeId {
                subpath: 0,
                index: 1,
            },
        };
        let sources = vec![(
            target.owner,
            NodeModel::from_path(&d.objects[0].path()).unwrap(),
            BTreeSet::new(),
        )];
        (d, sources, target)
    }
    #[test]
    fn worker_boundary_probe_uses_unselected_visible_source_and_rejects_ambiguous_tie() {
        let (mut d, s, t) = fixture();
        let ready =
            prepare_at(&d, &s, t, Point::new(8., 0.), 0.5, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            ready.model.node(t.endpoint).unwrap().anchor,
            Point::new(8., 0.)
        );
        assert_eq!(ready.boundary, d.objects[1].path());
        let mut duplicate = d.objects[1].clone();
        duplicate.id = 999;
        d.objects.push(duplicate);
        assert!(
            prepare_at(&d, &s, t, Point::new(8., 0.), 0.5, &AtomicBool::new(false))
                .unwrap_err()
                .contains("ambiguous")
        );
        d.objects[2].visible = false;
        assert!(prepare_at(&d, &s, t, Point::new(8., 0.), 0.5, &AtomicBool::new(false)).is_ok());
        assert!(prepare_at(&d, &s, t, Point::new(8., 0.), 0.5, &AtomicBool::new(true)).is_err());
        assert!(prepare_at(
            &d,
            &s,
            t,
            Point::new(f64::NAN, 0.),
            0.5,
            &AtomicBool::new(false)
        )
        .is_err());
    }
    #[test]
    fn invalid_or_unavailable_pointer_boundary_never_returns_geometry() {
        let (mut d, s, t) = fixture();
        for (point, radius) in [
            (Point::new(20., 0.), 0.5),
            (Point::new(8., 0.), 0.),
            (Point::new(8., 0.), f64::INFINITY),
        ] {
            assert!(prepare_at(&d, &s, t, point, radius, &AtomicBool::new(false)).is_err());
        }
        d.objects[1].location = crate::document::ArtworkLocation::Unplaced { unplaced_job: 999 };
        assert!(prepare_at(&d, &s, t, Point::new(8., 0.), 0.5, &AtomicBool::new(false)).is_err());
    }
}
