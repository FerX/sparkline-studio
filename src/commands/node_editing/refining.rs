//! Explicit refinements of selected nodes, prepared from immutable sources.
use super::SelectedSource;
use crate::nodes::{
    refining::{Defects, ReduceError},
    NodeError, NodeId, NodeModel,
};
use kurbo::{Affine, Point};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

pub const TOLERANCE_RANGE_MM: std::ops::RangeInclusive<f64> = 0.001..=10.;
pub const DEFAULT_TOLERANCE_MM: f64 = 0.05;
pub const SCALE_RANGE: std::ops::RangeInclusive<f64> = 0.01..=100.;
pub const SOFT_RADIUS_RANGE_MM: std::ops::RangeInclusive<f64> = 0.1..=10_000.;
pub const SOFT_OFFSET_LIMIT_MM: f64 = 10_000.;
/// Distance pairs one soft move may measure.
const SOFT_PAIR_BUDGET: usize = 20_000_000;

/// Share of the move a node at `distance` from the nearest selected node
/// takes: one on it, zero from `radius` on, a smooth step between.
pub fn soft_weight(distance: f64, radius: f64) -> f64 {
    let t = (distance / radius).clamp(0., 1.);
    1. - t * t * (3. - 2. * t)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    AutoSmooth,
    /// Removes every selected node or nothing.
    RemoveKeepingShape {
        tolerance: f64,
    },
    /// Removes the selected nodes that fit; corners and open ends stay.
    Simplify {
        tolerance: f64,
    },
    MirrorHorizontal,
    MirrorVertical,
    Scale {
        factor: f64,
    },
    /// Selects open ends and coincident nodes in every edited object and
    /// counts crossings without a node and overlapping spans.
    FindDefects,
    /// Inserts a node at every crossing of the selected spans; with `divide`
    /// the contours are opened there.
    Crossings {
        divide: bool,
    },
    /// Copies every run of selected spans as a new contour of the same object.
    DuplicateSpans,
    /// Detaches every run of selected spans from its contour, shape unchanged.
    ExtractSpans,
    /// Moves the selected nodes by `offset` and drags the unselected nodes of
    /// the edited objects that lie within `radius` of one of them, each by
    /// its `soft_weight` share.
    SoftMove {
        offset: [f64; 2],
        radius: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Report {
    Reduced {
        removed: usize,
        deviation: f64,
    },
    Defects {
        open_ends: usize,
        duplicates: usize,
        /// Crossing points without a node and overlapping span pairs; `None`
        /// when the drawing exceeds the search budget.
        spans: Option<(usize, usize)>,
    },
    Crossings {
        inserted: usize,
        overlaps: usize,
        unclear: usize,
    },
    Spans {
        count: usize,
        extracted: bool,
    },
    /// Unselected nodes a soft move dragged along.
    SoftMoved {
        followers: usize,
    },
}

#[derive(Debug)]
pub struct Prepared {
    pub models: Vec<(u64, NodeModel)>,
    pub selections: BTreeMap<u64, BTreeSet<NodeId>>,
    pub report: Option<Report>,
    /// Box of the defects found, in the sources' coordinates.
    pub focus: Option<kurbo::Rect>,
    /// Crossing points that have no node, in the sources' coordinates.
    pub crossings: Vec<Point>,
}

pub fn prepare(
    sources: &[SelectedSource],
    operation: Operation,
    cancel: &AtomicBool,
) -> Result<Prepared, ReduceError> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err(NodeError::Cancelled)
        } else {
            Ok(())
        }
    };
    let mut owners = BTreeSet::new();
    let (mut count, mut selected) = (0usize, 0usize);
    let (mut low, mut high) = (
        Point::new(f64::INFINITY, f64::INFINITY),
        Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY),
    );
    for (owner, model, ids) in sources {
        checkpoint()?;
        if !owners.insert(*owner) {
            return Err(NodeError::InvalidNode.into());
        }
        count += model
            .subpaths()
            .iter()
            .map(|p| p.nodes.len())
            .sum::<usize>();
        if count > 100_000 {
            return Err(NodeError::TooComplex.into());
        }
        for id in ids {
            let anchor = model.node(*id)?.anchor;
            low = Point::new(low.x.min(anchor.x), low.y.min(anchor.y));
            high = Point::new(high.x.max(anchor.x), high.y.max(anchor.y));
        }
        selected += ids.len();
    }
    let minimum = match operation {
        Operation::FindDefects => 0,
        Operation::MirrorHorizontal
        | Operation::MirrorVertical
        | Operation::Scale { .. }
        | Operation::Crossings { .. }
        | Operation::DuplicateSpans
        | Operation::ExtractSpans => 2,
        _ => 1,
    };
    if selected < minimum {
        return Err(NodeError::InsufficientNodes.into());
    }
    match operation {
        Operation::RemoveKeepingShape { tolerance } | Operation::Simplify { tolerance }
            if !TOLERANCE_RANGE_MM.contains(&tolerance) =>
        {
            return Err(NodeError::InvalidParameter.into());
        }
        Operation::Scale { factor } if !SCALE_RANGE.contains(&factor) => {
            return Err(NodeError::InvalidParameter.into());
        }
        Operation::SoftMove { offset, radius }
            if !SOFT_RADIUS_RANGE_MM.contains(&radius)
                || offset
                    .iter()
                    .any(|v| !v.is_finite() || v.abs() > SOFT_OFFSET_LIMIT_MM)
                || offset == [0., 0.] =>
        {
            return Err(NodeError::InvalidParameter.into());
        }
        _ => {}
    }
    if let Operation::Crossings { divide } = operation {
        let result = super::crossing::apply(sources, divide, cancel)?;
        return Ok(Prepared {
            models: result.models,
            selections: result.selections,
            report: Some(Report::Crossings {
                inserted: result.inserted,
                overlaps: result.overlaps,
                unclear: result.unclear,
            }),
            focus: None,
            crossings: Vec::new(),
        });
    }
    if let Operation::SoftMove { offset, radius } = operation {
        let chosen: Vec<Point> = sources
            .iter()
            .flat_map(|(_, model, ids)| ids.iter().map(|id| model.node(*id).map(|n| n.anchor)))
            .collect::<Result<_, _>>()?;
        if chosen.len().saturating_mul(count - selected) > SOFT_PAIR_BUDGET {
            return Err(NodeError::TooComplex.into());
        }
        let offset = kurbo::Vec2::new(offset[0], offset[1]);
        let mut output = Prepared {
            models: Vec::new(),
            selections: BTreeMap::new(),
            report: None,
            focus: None,
            crossings: Vec::new(),
        };
        let mut followers = 0usize;
        for (owner, before, ids) in sources {
            let mut model = before.clone();
            for (subpath, path) in before.subpaths().iter().enumerate() {
                for (index, node) in path.nodes.iter().enumerate() {
                    if index % 256 == 0 {
                        checkpoint()?;
                    }
                    let id = NodeId { subpath, index };
                    let weight = if ids.contains(&id) {
                        1.
                    } else {
                        let nearest = chosen
                            .iter()
                            .map(|point| point.distance(node.anchor))
                            .fold(f64::INFINITY, f64::min);
                        soft_weight(nearest, radius)
                    };
                    if weight <= 0. {
                        continue;
                    }
                    if !ids.contains(&id) {
                        followers += 1;
                    }
                    model.transform_nodes(
                        &BTreeSet::from([id]),
                        Affine::translate(offset * weight),
                    )?;
                }
            }
            checkpoint()?;
            model.to_path()?;
            if model != *before {
                output.models.push((*owner, model));
            }
        }
        output.report = Some(Report::SoftMoved { followers });
        return Ok(output);
    }
    // Mirror and scale share one pivot: the centre of the selected anchors' box.
    let pivot = low.midpoint(high);
    let about = |linear: Affine| {
        Affine::translate(pivot.to_vec2()) * linear * Affine::translate(-pivot.to_vec2())
    };
    let mut output = Prepared {
        models: Vec::new(),
        selections: BTreeMap::new(),
        report: None,
        focus: None,
        crossings: Vec::new(),
    };
    let (mut removed, mut deviation) = (0usize, 0f64);
    let mut spans = 0usize;
    let mut found = (0usize, 0usize);
    let mut marks: Vec<Point> = Vec::new();
    let mut crossings: Vec<Point> = Vec::new();
    for (owner, before, ids) in sources {
        checkpoint()?;
        if operation == Operation::FindDefects {
            let Defects {
                open_ends,
                duplicates,
            } = before.defects(cancel)?;
            found.0 += open_ends.len();
            found.1 += duplicates.len();
            let all: BTreeSet<_> = open_ends.union(&duplicates).copied().collect();
            for id in &all {
                marks.push(before.node(*id)?.anchor);
            }
            if all != *ids {
                output.selections.insert(*owner, all);
            }
            continue;
        }
        if ids.is_empty() {
            continue;
        }
        let mut model = before.clone();
        let mut selection = ids.clone();
        match operation {
            Operation::AutoSmooth => {
                for id in ids {
                    checkpoint()?;
                    model.auto_smooth(*id)?;
                }
            }
            Operation::RemoveKeepingShape { tolerance } | Operation::Simplify { tolerance } => {
                let strict = matches!(operation, Operation::RemoveKeepingShape { .. });
                let result = model.reduce(ids, tolerance, strict, cancel)?;
                removed += result.removed;
                deviation = deviation.max(result.deviation);
                selection = result.kept;
            }
            Operation::MirrorHorizontal => {
                model.transform_nodes(ids, about(Affine::new([-1., 0., 0., 1., 0., 0.])))?
            }
            Operation::MirrorVertical => {
                model.transform_nodes(ids, about(Affine::new([1., 0., 0., -1., 0., 0.])))?
            }
            Operation::Scale { factor } => {
                model.transform_nodes(ids, about(Affine::scale(factor)))?
            }
            Operation::DuplicateSpans => {
                let (count, added) = model.duplicate_spans(ids)?;
                spans += count;
                if count > 0 {
                    selection = added;
                }
            }
            Operation::ExtractSpans => {
                let (count, detached) = model.extract_spans(ids)?;
                spans += count;
                if count > 0 {
                    selection = detached;
                }
            }
            Operation::FindDefects | Operation::Crossings { .. } | Operation::SoftMove { .. } => {
                unreachable!()
            }
        }
        checkpoint()?;
        model.to_path()?;
        if model != *before {
            output.models.push((*owner, model));
        }
        if selection != *ids {
            output.selections.insert(*owner, selection);
        }
    }
    output.report = match operation {
        Operation::RemoveKeepingShape { .. } | Operation::Simplify { .. } => {
            Some(Report::Reduced { removed, deviation })
        }
        Operation::DuplicateSpans | Operation::ExtractSpans => Some(Report::Spans {
            count: spans,
            extracted: operation == Operation::ExtractSpans,
        }),
        Operation::FindDefects => Some(Report::Defects {
            open_ends: found.0,
            duplicates: found.1,
            spans: match super::crossing::find(sources, false, cancel) {
                Ok(spans) => {
                    for ((source, start), cuts) in &spans.cuts {
                        let span = sources[*source].1.segment(*start)?;
                        crossings.extend(cuts.iter().map(|t| kurbo::ParamCurve::eval(&span, *t)));
                    }
                    Some((spans.points, spans.overlaps))
                }
                Err(NodeError::Cancelled) => return Err(NodeError::Cancelled.into()),
                Err(_) => None,
            },
        }),
        _ => None,
    };
    if operation == Operation::FindDefects && found == (0, 0) {
        // Nothing found: the operator's selection is left as it is.
        output.selections.clear();
    }
    output.focus = marks
        .iter()
        .chain(&crossings)
        .map(|point| kurbo::Rect::from_points(*point, *point))
        .reduce(|all, next| all.union(next));
    // Both spans of a crossing report the same point: keep one mark for it.
    crossings.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    crossings
        .dedup_by(|later, earlier| later.distance(*earlier) <= super::crossing::TOLERANCE_MM * 2.);
    output.crossings = crossings;
    checkpoint()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(subpath: usize, index: usize) -> NodeId {
        NodeId { subpath, index }
    }
    fn rectangle(owner: u64, x: f64, chosen: &[usize]) -> SelectedSource {
        let mut p = kurbo::BezPath::new();
        p.move_to((x, 0.));
        p.line_to((x + 20., 0.));
        p.line_to((x + 20., 10.));
        p.line_to((x, 10.));
        p.close_path();
        (
            owner,
            NodeModel::from_path(&p).unwrap(),
            chosen.iter().map(|i| id(0, *i)).collect(),
        )
    }
    fn quiet() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn soft_move_drags_near_nodes_by_a_smooth_share_and_leaves_far_ones() {
        // A polyline along X with a node every 10 mm; the node at x = 50 is chosen.
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        for step in 1..=10 {
            p.line_to((f64::from(step) * 10., 0.));
        }
        let line = (
            1,
            NodeModel::from_path(&p).unwrap(),
            BTreeSet::from([id(0, 5)]),
        );
        // A second object 15 mm below the chosen node, nothing selected in it.
        let mut q = kurbo::BezPath::new();
        q.move_to((50., 15.));
        q.curve_to((55., 15.), (60., 20.), (60., 25.));
        q.line_to((50., 100.));
        let other = (2, NodeModel::from_path(&q).unwrap(), BTreeSet::new());
        let sources = vec![line, other];
        let before = sources.clone();
        let operation = Operation::SoftMove {
            offset: [0., -8.],
            radius: 30.,
        };
        let out = prepare(&sources, operation, &quiet()).unwrap();
        assert_eq!(sources, before);
        assert!(out.selections.is_empty());
        let models: BTreeMap<_, _> = out.models.into_iter().collect();
        let y = |index| models[&1].node(id(0, index)).unwrap().anchor.y;
        assert_eq!(y(5), -8.);
        for (index, distance) in [(4, 10.), (6, 10.), (3, 20.), (7, 20.)] {
            let share: f64 = soft_weight(distance, 30.);
            assert!((y(index) + 8. * share).abs() < 1e-12, "{index}");
        }
        // 10 mm away takes about three quarters, 20 mm about a quarter.
        assert!((soft_weight(10., 30.) - 20. / 27.).abs() < 1e-12);
        assert!((soft_weight(20., 30.) - 7. / 27.).abs() < 1e-12);
        assert!(y(4) < y(3) && y(3) < 0.);
        // From the radius on nothing moves; X never changes.
        for index in [0, 1, 2, 8, 9, 10] {
            assert_eq!(
                models[&1].node(id(0, index)).unwrap().anchor,
                Point::new(index as f64 * 10., 0.)
            );
        }
        // The neighbour object follows, handle moving with its anchor.
        let first = models[&2].node(id(0, 0)).unwrap();
        let share = soft_weight(15., 30.);
        assert!((first.anchor.y - (15. - 8. * share)).abs() < 1e-12);
        assert!((first.outgoing.unwrap().y - (15. - 8. * share)).abs() < 1e-12);
        assert_eq!(
            models[&2].node(id(0, 2)).unwrap().anchor,
            Point::new(50., 100.)
        );
        // Followers: four on the line, two of the neighbour (15 and about 26.9 mm away).
        assert_eq!(out.report, Some(Report::SoftMoved { followers: 6 }));
        for (offset, radius) in [
            ([0., 0.], 30.),
            ([f64::NAN, 1.], 30.),
            ([1., 20_000.], 30.),
            ([1., 1.], 0.),
            ([1., 1.], 20_000.),
        ] {
            assert!(matches!(
                prepare(&sources, Operation::SoftMove { offset, radius }, &quiet()),
                Err(ReduceError::Node(NodeError::InvalidParameter))
            ));
        }
        assert!(prepare(&sources, operation, &AtomicBool::new(true)).is_err());
        let unselected = vec![(1, sources[0].1.clone(), BTreeSet::new())];
        assert!(prepare(&unselected, operation, &quiet()).is_err());
    }

    #[test]
    fn mirror_and_scale_share_the_selection_box_centre_across_owners() {
        // Selected anchors: (20,0) (20,10) of the first and (100,0) (100,10) of the second.
        let sources = vec![rectangle(1, 0., &[1, 2]), rectangle(2, 100., &[0, 3])];
        let out = prepare(&sources, Operation::MirrorHorizontal, &quiet()).unwrap();
        assert!(out.selections.is_empty() && out.report.is_none());
        let models: BTreeMap<_, _> = out.models.into_iter().collect();
        assert_eq!(
            models[&1].node(id(0, 1)).unwrap().anchor,
            Point::new(100., 0.)
        );
        assert_eq!(
            models[&2].node(id(0, 3)).unwrap().anchor,
            Point::new(20., 10.)
        );
        assert_eq!(
            models[&1].node(id(0, 0)).unwrap().anchor,
            Point::new(0., 0.)
        );
        let out = prepare(&sources, Operation::Scale { factor: 0.5 }, &quiet()).unwrap();
        let models: BTreeMap<_, _> = out.models.into_iter().collect();
        assert_eq!(
            models[&1].node(id(0, 2)).unwrap().anchor,
            Point::new(40., 7.5)
        );
        assert_eq!(
            models[&2].node(id(0, 0)).unwrap().anchor,
            Point::new(80., 2.5)
        );
        let out = prepare(&sources, Operation::MirrorVertical, &quiet()).unwrap();
        let models: BTreeMap<_, _> = out.models.into_iter().collect();
        assert_eq!(
            models[&1].node(id(0, 1)).unwrap().anchor,
            Point::new(20., 10.)
        );
    }

    #[test]
    fn refusals_leave_sources_untouched_and_report_the_reason() {
        let sources = vec![rectangle(1, 0., &[1])];
        let before = sources.clone();
        for operation in [Operation::MirrorHorizontal, Operation::Scale { factor: 2. }] {
            assert!(matches!(
                prepare(&sources, operation, &quiet()),
                Err(ReduceError::Node(NodeError::InsufficientNodes))
            ));
        }
        let two = vec![rectangle(1, 0., &[1, 2])];
        for operation in [
            Operation::Scale { factor: 0. },
            Operation::Scale { factor: f64::NAN },
            Operation::Simplify { tolerance: 0. },
            Operation::RemoveKeepingShape { tolerance: 11. },
        ] {
            assert!(matches!(
                prepare(&two, operation, &quiet()),
                Err(ReduceError::Node(NodeError::InvalidParameter))
            ));
        }
        assert!(matches!(
            prepare(
                &sources,
                Operation::RemoveKeepingShape { tolerance: 0.05 },
                &quiet()
            ),
            Err(ReduceError::OverTolerance(bound)) if bound > 0.05
        ));
        assert!(matches!(
            prepare(&sources, Operation::AutoSmooth, &AtomicBool::new(true)),
            Err(ReduceError::Node(NodeError::Cancelled))
        ));
        assert!(prepare(&[], Operation::AutoSmooth, &quiet()).is_err());
        assert_eq!(sources, before);
    }

    #[test]
    fn simplify_reports_removed_nodes_and_remaps_the_kept_selection() {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        p.line_to((20., 0.));
        p.line_to((20., 10.));
        p.line_to((0., 10.));
        p.close_path();
        let all: BTreeSet<_> = (0..5).map(|i| id(0, i)).collect();
        let sources = vec![(7, NodeModel::from_path(&p).unwrap(), all)];
        let out = prepare(&sources, Operation::Simplify { tolerance: 0.01 }, &quiet()).unwrap();
        assert_eq!(
            out.report,
            Some(Report::Reduced {
                removed: 1,
                deviation: 0.
            })
        );
        assert_eq!(out.models[0].1.subpaths()[0].nodes.len(), 4);
        assert_eq!(out.selections[&7], (0..4).map(|i| id(0, i)).collect());
    }

    #[test]
    fn defect_search_needs_no_selection_and_keeps_it_when_nothing_is_found() {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        p.line_to((10., 0.));
        p.line_to((10., 10.));
        let open = (3, NodeModel::from_path(&p).unwrap(), BTreeSet::new());
        let sources = vec![rectangle(1, 0., &[1]), open];
        let out = prepare(&sources, Operation::FindDefects, &quiet()).unwrap();
        assert!(out.models.is_empty());
        assert_eq!(
            out.report,
            Some(Report::Defects {
                open_ends: 2,
                duplicates: 1,
                // Two T junctions on the rectangle and one shared stretch of edge.
                spans: Some((2, 1)),
            })
        );
        // Open ends, the coincident node and the two T junctions.
        assert_eq!(out.focus, Some(kurbo::Rect::new(0., 0., 10., 10.)));
        assert_eq!(out.crossings, [Point::new(10., 0.), Point::new(10., 10.)]);
        assert_eq!(out.selections[&1], BTreeSet::new());
        assert_eq!(
            out.selections[&3],
            BTreeSet::from([id(0, 0), id(0, 2), id(0, 3)])
        );
        let clean = vec![rectangle(1, 0., &[1])];
        let out = prepare(&clean, Operation::FindDefects, &quiet()).unwrap();
        assert!(out.selections.is_empty());
        assert_eq!(out.focus, None);
        assert!(out.crossings.is_empty());
        assert_eq!(
            out.report,
            Some(Report::Defects {
                open_ends: 0,
                duplicates: 0,
                spans: Some((0, 0)),
            })
        );
    }
}
