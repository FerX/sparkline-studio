//! Source-based local target discovery, independent of selection or publication.
use super::*;
use crate::commands::node_editing::SelectedSource;
use kurbo::ParamCurveNearest;
use std::sync::atomic::{AtomicBool, Ordering};
mod job;
pub(super) use job::State;

impl Candidate {
    fn same_identity(self, other: Self) -> bool {
        self.owner == other.owner
            && match (self.target, other.target) {
                (DragTarget::Segment(a, _), DragTarget::Segment(b, _)) => a == b,
                (a, b) => a == b,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Candidate {
    pub owner: u64,
    pub target: DragTarget,
}

pub(super) fn candidates(
    sources: &[SelectedSource],
    point: Point,
    radius: f64,
    all_handles: bool,
    cancel: &AtomicBool,
) -> Result<Vec<Candidate>, NodeError> {
    discover(sources, point, radius, all_handles, || {
        if cancel.load(Ordering::Acquire) {
            Err(NodeError::Cancelled)
        } else {
            Ok(())
        }
    })
}

fn discover(
    sources: &[SelectedSource],
    point: Point,
    radius: f64,
    all_handles: bool,
    mut checkpoint: impl FnMut() -> Result<(), NodeError>,
) -> Result<Vec<Candidate>, NodeError> {
    checkpoint()?;
    if !point.is_finite() {
        return Err(NodeError::NonFinite);
    }
    let radius_sq = radius * radius;
    if !radius.is_finite() || radius <= 0. || !radius_sq.is_finite() {
        return Err(NodeError::InvalidParameter);
    }
    let mut count = 0usize;
    for (_, model, selected) in sources {
        checkpoint()?;
        for id in selected {
            checkpoint()?;
            model.node(*id)?;
        }
        for path in model.subpaths() {
            count = count
                .checked_add(path.nodes.len())
                .ok_or(NodeError::TooComplex)?;
            if count > 100_000 {
                return Err(NodeError::TooComplex);
            }
        }
    }
    // Sort only owner references. Candidate order stays stable without sorting
    // up to four candidates per node, or depending on the active owner.
    let mut ordered: Vec<_> = sources.iter().collect();
    ordered.sort_unstable_by_key(|s| s.0);
    if ordered.windows(2).any(|p| p[0].0 == p[1].0) {
        return Err(NodeError::InvalidParameter);
    }
    checkpoint()?;
    let mut result = Vec::new();
    result
        .try_reserve(count.min(256))
        .map_err(|_| NodeError::TooComplex)?;
    for (owner, model, selected) in ordered {
        for (subpath, path) in model.subpaths().iter().enumerate() {
            for (index, node) in path.nodes.iter().enumerate() {
                checkpoint()?;
                let id = NodeId { subpath, index };
                // All candidates remain individually addressable, including
                // collapsed handles and distinct contours at the same position.
                let handles = all_handles || selected.contains(&id);
                for (target, position) in [
                    (
                        DragTarget::Handle(id, HandleSide::Incoming),
                        handles.then_some(node.incoming).flatten(),
                    ),
                    (
                        DragTarget::Handle(id, HandleSide::Outgoing),
                        handles.then_some(node.outgoing).flatten(),
                    ),
                    (DragTarget::Anchor(id), Some(node.anchor)),
                ] {
                    if position.is_some_and(|p| p.distance_squared(point) <= radius_sq) {
                        result.push(Candidate {
                            owner: *owner,
                            target,
                        });
                    }
                }
                if index + 1 == path.nodes.len() && !path.closed {
                    continue;
                }
                let next = &path.nodes[(index + 1) % path.nodes.len()];
                let controls = [
                    node.anchor,
                    node.outgoing.unwrap_or(node.anchor),
                    next.incoming.unwrap_or(next.anchor),
                    next.anchor,
                ];
                let hull = controls.iter().fold(
                    kurbo::Rect::from_points(controls[0], controls[0]),
                    |r, p| r.union_pt(*p),
                );
                let bounds = hull.inflate(radius, radius);
                if point.x < bounds.x0
                    || point.x > bounds.x1
                    || point.y < bounds.y0
                    || point.y > bounds.y1
                {
                    continue;
                }
                let nearest = model.segment(id)?.nearest(point, 1e-9);
                if !nearest.distance_sq.is_finite() || !nearest.t.is_finite() {
                    return Err(NodeError::NonFinite);
                }
                if nearest.distance_sq <= radius_sq {
                    result.push(Candidate {
                        owner: *owner,
                        target: DragTarget::Segment(id, nearest.t),
                    });
                }
            }
        }
    }
    checkpoint()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    fn source(owner: u64, path: kurbo::BezPath) -> SelectedSource {
        (owner, NodeModel::from_path(&path).unwrap(), BTreeSet::new())
    }
    fn rectangle(owner: u64) -> SelectedSource {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.line_to((20., 0.));
        p.line_to((20., 20.));
        p.line_to((0., 20.));
        p.close_path();
        source(owner, p)
    }
    fn cubic(owner: u64, count: usize, dense: bool) -> SelectedSource {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        for index in 1..count {
            if dense {
                let x = (index % 2) as f64 * 0.5;
                p.curve_to((0.1, 0.1), (0.4, 0.4), (x, x));
            } else {
                let x = index as f64;
                p.curve_to((x - 0.7, 1.), (x - 0.3, 1.), (x, 0.));
            }
        }
        source(owner, p)
    }
    #[test]
    fn coincident_owners_and_incident_segments_keep_distinct_stable_identities() {
        let sources = vec![rectangle(9), rectangle(3)];
        let before = sources.clone();
        let cancel = AtomicBool::new(false);
        let hits = candidates(&sources, Point::ORIGIN, 0.1, true, &cancel).unwrap();
        assert_eq!(hits.len(), 6);
        for owner in [3, 9] {
            let owned: Vec<_> = hits
                .iter()
                .filter(|h| h.owner == owner)
                .map(|h| h.target)
                .collect();
            assert_eq!(
                owned,
                vec![
                    DragTarget::Anchor(NodeId {
                        subpath: 0,
                        index: 0
                    }),
                    DragTarget::Segment(
                        NodeId {
                            subpath: 0,
                            index: 0
                        },
                        0.
                    ),
                    DragTarget::Segment(
                        NodeId {
                            subpath: 0,
                            index: 3
                        },
                        1.
                    ),
                ]
            );
        }
        let mut reversed = sources.clone();
        reversed.reverse();
        assert_eq!(
            candidates(&reversed, Point::ORIGIN, 0.1, true, &cancel).unwrap(),
            hits
        );
        assert_eq!(sources, before);
    }
    #[test]
    fn same_owner_contours_collapsed_handles_and_visibility_are_not_merged() {
        let mut p = kurbo::BezPath::new();
        for _ in 0..2 {
            p.move_to((0., 0.));
            p.curve_to((0., 0.), (10., 0.), (10., 0.));
        }
        let mut sources = vec![source(7, p)];
        let cancel = AtomicBool::new(false);
        let hidden = candidates(&sources, Point::ORIGIN, 0.1, false, &cancel).unwrap();
        assert_eq!(hidden.len(), 4);
        assert!(hidden
            .iter()
            .all(|h| !matches!(h.target, DragTarget::Handle(..))));
        let all = candidates(&sources, Point::ORIGIN, 0.1, true, &cancel).unwrap();
        assert_eq!(all.len(), 6);
        sources[0].2.insert(NodeId {
            subpath: 1,
            index: 0,
        });
        let selected = candidates(&sources, Point::ORIGIN, 0.1, false, &cancel).unwrap();
        assert_eq!(selected.len(), 5);
        assert_eq!(
            selected
                .iter()
                .filter_map(|h| match h.target {
                    DragTarget::Handle(id, _) => Some(id.subpath),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![1]
        );
    }
    #[test]
    fn source_parameter_and_boundary_radius_are_independent_of_display_samples() {
        let sources = vec![rectangle(3)];
        let cancel = AtomicBool::new(false);
        let hits = candidates(&sources, Point::new(5., 0.25), 0.25, true, &cancel).unwrap();
        assert_eq!(
            hits,
            vec![Candidate {
                owner: 3,
                target: DragTarget::Segment(
                    NodeId {
                        subpath: 0,
                        index: 0
                    },
                    0.25
                )
            }]
        );
        assert!(
            candidates(&sources, Point::new(5., 0.2501), 0.25, true, &cancel)
                .unwrap()
                .is_empty()
        );
        assert!(
            candidates(&sources, Point::new(200., 200.), 1., true, &cancel)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn invalid_cancelled_duplicate_and_over_budget_queries_never_return_partial_targets() {
        let sources = vec![rectangle(3)];
        let before = sources.clone();
        let cancel = AtomicBool::new(false);
        for radius in [0., -1., f64::NAN, f64::INFINITY, f64::MAX] {
            assert_eq!(
                candidates(&sources, Point::ORIGIN, radius, true, &cancel),
                Err(NodeError::InvalidParameter)
            );
        }
        assert_eq!(
            candidates(&sources, Point::new(f64::NAN, 0.), 1., true, &cancel),
            Err(NodeError::NonFinite)
        );
        assert_eq!(
            candidates(
                &[sources[0].clone(), sources[0].clone()],
                Point::ORIGIN,
                1.,
                true,
                &cancel
            ),
            Err(NodeError::InvalidParameter)
        );
        assert_eq!(
            candidates(&sources, Point::ORIGIN, 1., true, &AtomicBool::new(true)),
            Err(NodeError::Cancelled)
        );
        let mut checkpoints = 0;
        let failed = discover(&sources, Point::ORIGIN, 1., true, || {
            checkpoints += 1;
            if checkpoints == 5 {
                Err(NodeError::Cancelled)
            } else {
                Ok(())
            }
        });
        assert_eq!(failed, Err(NodeError::Cancelled));
        assert_eq!(sources, before);
        let mut invalid_selection = sources.clone();
        invalid_selection[0].2.insert(NodeId {
            subpath: 999,
            index: 0,
        });
        assert_eq!(
            candidates(&invalid_selection, Point::ORIGIN, 1., false, &cancel),
            Err(NodeError::InvalidNode)
        );
        let large = vec![cubic(1, 60_000, false), cubic(2, 60_000, false)];
        assert_eq!(
            candidates(&large, Point::ORIGIN, 1., true, &cancel),
            Err(NodeError::TooComplex)
        );
    }
    #[test]
    fn maximum_source_discovery_records_sparse_dense_snapshot_and_candidate_costs() {
        for dense in [false, true] {
            let sources = vec![cubic(7, 100_000, dense)];
            let snapshot_start = Instant::now();
            let snapshot = sources.clone();
            let snapshot_time = snapshot_start.elapsed();
            let point = if dense {
                Point::new(0.25, 0.25)
            } else {
                Point::new(50_000.5, 0.75)
            };
            let started = Instant::now();
            let hits = candidates(
                &snapshot,
                point,
                if dense { 1. } else { 0.1 },
                true,
                &AtomicBool::new(false),
            )
            .unwrap();
            if dense {
                assert_eq!(hits.len(), 399_997);
            } else {
                assert_eq!(hits.len(), 1);
            }
            eprintln!("100k candidate discovery dense={dense}: snapshot={snapshot_time:?}, discovery={:?}, candidates={}, capacity_bytes={}", started.elapsed(), hits.len(), hits.capacity()*std::mem::size_of::<Candidate>());
            assert_eq!(sources, snapshot);
        }
    }

    #[test]
    fn maximum_owner_and_selection_snapshots_record_capture_costs_before_host_admission() {
        let mut p = kurbo::BezPath::new();
        for _ in 0..5 {
            p.move_to((0., 0.));
            p.curve_to((0.1, 0.1), (0.4, 0.4), (0.5, 0.5));
        }
        let model = source(1, p).1;
        let sources: Vec<_> = (1..=crate::document::MAX_DOCUMENT_OBJECTS)
            .map(|owner| (owner as u64, model.clone(), BTreeSet::new()))
            .collect();
        let started = Instant::now();
        let snapshot = sources.clone();
        let clone_cost = started.elapsed();
        let query = Instant::now();
        let hits = candidates(
            &snapshot,
            Point::new(0.25, 0.25),
            1.,
            true,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(hits.len(), 25 * crate::document::MAX_DOCUMENT_OBJECTS);
        eprintln!("10k owners/100k nodes/50k contours: snapshot={clone_cost:?}, discovery={:?}, candidates={}, capacity_bytes={}", query.elapsed(), hits.len(), hits.capacity()*std::mem::size_of::<Candidate>());
        assert_eq!(sources, snapshot);

        let mut selected = vec![cubic(1, 100_000, true)];
        selected[0].2 = (0..100_000)
            .map(|index| NodeId { subpath: 0, index })
            .collect();
        let started = Instant::now();
        let snapshot = selected.clone();
        let clone_cost = started.elapsed();
        let query = Instant::now();
        let hits = candidates(
            &snapshot,
            Point::new(0.25, 0.25),
            1.,
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(hits.len(), 399_997);
        eprintln!(
            "100k selected anchors: snapshot={clone_cost:?}, discovery={:?}, candidates={}",
            query.elapsed(),
            hits.len()
        );
        assert_eq!(selected, snapshot);
    }
}
