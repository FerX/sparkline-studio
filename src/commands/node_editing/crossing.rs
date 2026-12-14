//! Crossings among the spans of the edited objects: search, nodes and division.
use super::SelectedSource;
use crate::{
    nodes::{NodeError, NodeId, NodeModel},
    path_editing,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

/// The node trim tolerance: contacts closer than this are one point.
pub const TOLERANCE_MM: f64 = 0.001;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// Source index, span start and ascending parameters of the cuts on it.
    pub cuts: BTreeMap<(usize, NodeId), Vec<f64>>,
    pub points: usize,
    pub overlaps: usize,
    pub unclear: usize,
}

#[derive(Debug, Default)]
pub struct Applied {
    pub models: Vec<(u64, NodeModel)>,
    pub selections: BTreeMap<u64, BTreeSet<NodeId>>,
    pub inserted: usize,
    pub overlaps: usize,
    pub unclear: usize,
}

/// Searches every pair of spans; with `selected_only` at least one span of a
/// pair must have both its end nodes selected.
pub fn find(
    sources: &[SelectedSource],
    selected_only: bool,
    cancel: &AtomicBool,
) -> Result<Found, NodeError> {
    let mut spans = Vec::new();
    let mut places = Vec::new();
    let mut active = Vec::new();
    for (source, (_, model, ids)) in sources.iter().enumerate() {
        for (subpath, path) in model.subpaths().iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Err(NodeError::Cancelled);
            }
            let count = if path.closed {
                path.nodes.len()
            } else {
                path.nodes.len().saturating_sub(1)
            };
            for index in 0..count {
                let start = NodeId { subpath, index };
                let end = NodeId {
                    subpath,
                    index: (index + 1) % path.nodes.len(),
                };
                spans.push(model.segment(start)?);
                places.push((source, start, count, path.closed));
                active.push(!selected_only || (ids.contains(&start) && ids.contains(&end)));
            }
        }
    }
    let adjacent = |a: usize, b: usize| {
        let ((first, i, count, closed), (second, j, ..)) = (places[a], places[b]);
        first == second
            && i.subpath == j.subpath
            && (i.index.abs_diff(j.index) == 1
                || (closed && i.index.min(j.index) == 0 && i.index.max(j.index) + 1 == count))
    };
    let found = path_editing::span_crossings(&spans, &active, &adjacent, TOLERANCE_MM, cancel)
        .map_err(|_| {
            if cancel.load(Ordering::Acquire) {
                NodeError::Cancelled
            } else {
                NodeError::TooComplex
            }
        })?;
    let mut cuts: BTreeMap<_, Vec<f64>> = BTreeMap::new();
    for (span, t) in found.cuts {
        let (source, start, ..) = places[span];
        cuts.entry((source, start)).or_default().push(t);
    }
    Ok(Found {
        cuts,
        points: found.points,
        overlaps: found.overlaps,
        unclear: found.unclear,
    })
}

/// Inserts a node at every crossing of the selected spans, on both spans, and
/// with `divide` opens the contours there. The new nodes become the selection.
pub fn apply(
    sources: &[SelectedSource],
    divide: bool,
    cancel: &AtomicBool,
) -> Result<Applied, NodeError> {
    let found = find(sources, true, cancel)?;
    let mut output = Applied {
        overlaps: found.overlaps,
        unclear: found.unclear,
        ..Default::default()
    };
    let mut changed = BTreeMap::new();
    for (source, (owner, before, _)) in sources.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        let mut model = before.clone();
        let mut added = BTreeSet::new();
        let (mut contour, mut offset) = (usize::MAX, 0);
        // Ascending spans: earlier insertions only shift later indices.
        let first = NodeId {
            subpath: 0,
            index: 0,
        };
        for ((_, start), cuts) in found.cuts.range((source, first)..(source + 1, first)) {
            if contour != start.subpath {
                (contour, offset) = (start.subpath, 0);
            }
            let span = NodeId {
                subpath: start.subpath,
                index: start.index + offset,
            };
            // Descending parameters keep the remaining cuts on the first piece.
            let (mut upper, mut count) = (1., 0);
            for t in cuts.iter().rev() {
                match model.insert_on_segment(span, t / upper) {
                    Ok(_) => {
                        upper = *t;
                        count += 1;
                    }
                    // A cut that falls on a node within rounding adds nothing.
                    Err(NodeError::InvalidParameter) => {}
                    Err(error) => return Err(error),
                }
            }
            added.extend((1..=count).map(|step| NodeId {
                subpath: span.subpath,
                index: span.index + step,
            }));
            offset += count;
        }
        if added.is_empty() {
            continue;
        }
        output.inserted += added.len();
        if divide {
            added = model.divide_at(&added)?;
        }
        model.to_path()?;
        changed.insert(*owner, added);
        output.models.push((*owner, model));
    }
    if output.inserted > 0 {
        for (owner, _, ids) in sources {
            let selection = changed.remove(owner).unwrap_or_default();
            if selection != *ids {
                output.selections.insert(*owner, selection);
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{BezPath, Shape};

    fn all(model: &NodeModel) -> BTreeSet<NodeId> {
        model
            .subpaths()
            .iter()
            .enumerate()
            .flat_map(|(subpath, path)| {
                (0..path.nodes.len()).map(move |index| NodeId { subpath, index })
            })
            .collect()
    }
    fn source(owner: u64, path: &BezPath) -> SelectedSource {
        let model = NodeModel::from_path(path).unwrap();
        let ids = all(&model);
        (owner, model, ids)
    }
    fn line(a: (f64, f64), b: (f64, f64)) -> BezPath {
        let mut path = BezPath::new();
        path.move_to(a);
        path.line_to(b);
        path
    }
    fn quiet() -> AtomicBool {
        AtomicBool::new(false)
    }
    fn length(model: &NodeModel) -> f64 {
        model.to_path().unwrap().perimeter(1e-9)
    }

    #[test]
    fn a_line_through_a_circle_gets_exact_nodes_on_both_owners() {
        let circle = source(1, &kurbo::Circle::new((0., 0.), 10.).to_path(0.001));
        let chord = source(2, &line((-15., 2.), (15., 2.)));
        let sources = [circle, chord];
        let found = find(&sources, false, &quiet()).unwrap();
        assert_eq!((found.points, found.overlaps, found.unclear), (2, 0, 0));

        let result = apply(&sources, false, &quiet()).unwrap();
        assert_eq!(result.inserted, 4);
        assert_eq!(result.models.len(), 2);
        for (owner, model) in &result.models {
            let before = &sources.iter().find(|s| s.0 == *owner).unwrap().1;
            assert!((length(model) - length(before)).abs() < 1e-7);
            let chosen = &result.selections[owner];
            assert_eq!(chosen.len(), 2);
            for id in chosen {
                let anchor = model.node(*id).unwrap().anchor;
                assert!((anchor.y - 2.).abs() < 1e-6, "{anchor:?}");
                assert!((anchor.to_vec2().hypot() - 10.).abs() < 1e-3, "{anchor:?}");
            }
        }
        // The crossings now have nodes: nothing is left to find.
        let again: Vec<_> = result
            .models
            .iter()
            .map(|(owner, model)| (*owner, model.clone(), all(model)))
            .collect();
        assert_eq!(find(&again, false, &quiet()).unwrap().points, 0);
        assert_eq!(apply(&again, false, &quiet()).unwrap().inserted, 0);
    }

    #[test]
    fn division_opens_the_contours_at_the_crossings_and_keeps_the_shape() {
        let circle = source(1, &kurbo::Circle::new((0., 0.), 10.).to_path(0.001));
        let chord = source(2, &line((-15., 2.), (15., 2.)));
        let sources = [circle, chord];
        let result = apply(&sources, true, &quiet()).unwrap();
        let models: BTreeMap<_, _> = result.models.iter().cloned().collect();
        assert_eq!(models[&1].subpaths().len(), 2);
        assert_eq!(models[&2].subpaths().len(), 3);
        assert!(models
            .values()
            .all(|m| m.subpaths().iter().all(|p| !p.closed)));
        assert!((length(&models[&1]) - length(&sources[0].1)).abs() < 1e-7);
        assert!((length(&models[&2]) - 30.).abs() < 1e-9);
        assert_eq!(result.selections[&1].len(), 4);
        assert_eq!(result.selections[&2].len(), 4);
    }

    #[test]
    fn several_cuts_on_one_span_and_the_selection_scope() {
        let mut comb = line((0., 0.), (30., 0.));
        for x in [5., 12., 25.] {
            comb.move_to((x, -3.));
            comb.line_to((x, 3.));
        }
        let (owner, model, ids) = source(7, &comb);
        let result = apply(&[(owner, model.clone(), ids)], false, &quiet()).unwrap();
        assert_eq!(result.inserted, 6);
        let after = &result.models[0].1;
        let xs: Vec<f64> = after.subpaths()[0]
            .nodes
            .iter()
            .map(|n| n.anchor.x)
            .collect();
        assert_eq!(xs.len(), 5);
        for (found, expected) in xs.iter().zip([0., 5., 12., 25., 30.]) {
            assert!((found - expected).abs() < 1e-9, "{xs:?}");
        }
        assert_eq!(result.selections[&7].len(), 6);
        // Nodes of two spans meeting at a crossing are not coincident-node defects.
        assert!(after.defects(&quiet()).unwrap().duplicates.is_empty());

        // Only the second tooth is selected: one crossing, a node on both spans.
        let chosen: BTreeSet<_> = [0, 1]
            .into_iter()
            .map(|index| NodeId { subpath: 2, index })
            .collect();
        let result = apply(&[(owner, model.clone(), chosen)], false, &quiet()).unwrap();
        assert_eq!(result.inserted, 2);
        // One selected node selects no span.
        let single = [NodeId {
            subpath: 2,
            index: 0,
        }]
        .into();
        let result = apply(&[(owner, model, single)], false, &quiet()).unwrap();
        assert_eq!(result.inserted, 0);
        assert!(result.models.is_empty() && result.selections.is_empty());
    }

    #[test]
    fn overlaps_are_counted_not_cut_and_cancellation_refuses() {
        let sources = [
            source(1, &line((0., 0.), (10., 0.))),
            source(2, &line((4., 0.), (14., 0.))),
        ];
        let result = apply(&sources, true, &quiet()).unwrap();
        assert_eq!((result.inserted, result.overlaps), (0, 1));
        assert!(result.models.is_empty() && result.selections.is_empty());
        assert_eq!(
            apply(&sources, false, &AtomicBool::new(true)).unwrap_err(),
            NodeError::Cancelled
        );
        // A closed rectangle: its corners are shared nodes, not crossings.
        let rect = source(3, &kurbo::Rect::new(0., 0., 10., 5.).to_path(0.1));
        let found = find(&[rect], false, &quiet()).unwrap();
        assert_eq!(found, Found::default());
    }
}
