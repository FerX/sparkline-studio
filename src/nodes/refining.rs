//! Explicit one-shot refinements: smoothing, measured node removal, subset
//! transforms and defect listing. Nothing here runs unless requested.
use super::{Node, NodeError, NodeId, NodeKind, NodeModel};
use kurbo::{
    Affine, CubicBez, ParamCurve, ParamCurveNearest, PathSeg, Point, Vec2, DEFAULT_ACCURACY,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

/// Tangents further apart than this are a corner and are never simplified away.
pub const CORNER_DEGREES: f64 = 1.0;
/// Anchors closer than this are reported as coincident, in millimetres.
pub const COINCIDENT_MM: f64 = 1e-6;
const SAMPLES: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub enum ReduceError {
    Node(NodeError),
    /// The measured bound, in millimetres, that exceeded the tolerance.
    OverTolerance(f64),
}

impl From<NodeError> for ReduceError {
    fn from(error: NodeError) -> Self {
        Self::Node(error)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reduction {
    pub removed: usize,
    /// Upper bound of the distance from the original contour, in millimetres.
    pub deviation: f64,
    /// Selected nodes that stayed, addressed in the reduced model.
    pub kept: BTreeSet<NodeId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Defects {
    pub open_ends: BTreeSet<NodeId>,
    pub duplicates: BTreeSet<NodeId>,
}

struct Refit {
    outgoing: Option<Point>,
    incoming: Option<Point>,
    deviation: f64,
}

fn cubic(segment: PathSeg) -> CubicBez {
    match segment {
        PathSeg::Line(l) => CubicBez::new(
            l.p0,
            l.p0.lerp(l.p1, 1. / 3.),
            l.p0.lerp(l.p1, 2. / 3.),
            l.p1,
        ),
        PathSeg::Quad(q) => q.raise(),
        PathSeg::Cubic(c) => c,
    }
}

fn unit(candidates: [Vec2; 3]) -> Option<Vec2> {
    candidates
        .into_iter()
        .find(|v| v.hypot() > 1e-12)
        .map(|v| v / v.hypot())
}

fn start_tangent(c: CubicBez) -> Option<Vec2> {
    unit([c.p1 - c.p0, c.p2 - c.p0, c.p3 - c.p0])
}

fn end_tangent(c: CubicBez) -> Option<Vec2> {
    unit([c.p3 - c.p2, c.p3 - c.p1, c.p3 - c.p0])
}

fn distance(curve: &CubicBez, point: Point) -> f64 {
    curve
        .nearest(point, DEFAULT_ACCURACY * 1e-3)
        .distance_sq
        .sqrt()
}

fn point_to_line(a: Point, b: Point, p: Point) -> f64 {
    let d = b - a;
    let length = d.hypot2();
    if length <= 0. {
        return (p - a).hypot();
    }
    let t = ((p - a).dot(d) / length).clamp(0., 1.);
    (p - a.lerp(b, t)).hypot()
}

/// Largest value of a distance along a curve parameter: dense samples, then a
/// ternary search around the worst one.
fn peak(f: impl Fn(f64) -> f64) -> f64 {
    let count = 2 * SAMPLES;
    let (mut best, mut at) = (0f64, 0usize);
    for i in 0..=count {
        let value = f(i as f64 / count as f64);
        if value > best {
            (best, at) = (value, i);
        }
    }
    let mut low = at.saturating_sub(1) as f64 / count as f64;
    let mut high = (at + 1).min(count) as f64 / count as f64;
    for _ in 0..24 {
        let (a, b) = (low + (high - low) / 3., high - (high - low) / 3.);
        let (fa, fb) = (f(a), f(b));
        best = best.max(fa).max(fb);
        if fa < fb {
            low = a;
        } else {
            high = b;
        }
    }
    best
}

/// One cubic in place of two consecutive segments: end tangents are kept and
/// the two handle lengths are solved by least squares, then the two-sided
/// distance between the old and new curves is measured.
fn refit(first: PathSeg, second: PathSeg) -> Refit {
    if let (PathSeg::Line(a), PathSeg::Line(b)) = (first, second) {
        return Refit {
            outgoing: None,
            incoming: None,
            deviation: point_to_line(a.p0, b.p1, a.p1),
        };
    }
    let (c1, c2) = (cubic(first), cubic(second));
    let (p0, p3) = (c1.p0, c2.p3);
    let chord = (p3 - p0).hypot();
    let t0 = start_tangent(c1).unwrap_or(Vec2::ZERO);
    let t1 = end_tangent(c2).unwrap_or(Vec2::ZERO);
    let mut points = Vec::with_capacity(2 * SAMPLES - 1);
    for i in 1..SAMPLES {
        points.push(c1.eval(i as f64 / SAMPLES as f64));
    }
    for i in 0..SAMPLES {
        points.push(c2.eval(i as f64 / SAMPLES as f64));
    }
    let build = |alpha: f64, beta: f64| CubicBez::new(p0, p0 + t0 * alpha, p3 - t1 * beta, p3);
    let measure = |fitted: &CubicBez| {
        let towards_new = |c: &CubicBez, t: f64| distance(fitted, c.eval(t));
        let towards_old = |t: f64| {
            let p = fitted.eval(t);
            distance(&c1, p).min(distance(&c2, p))
        };
        peak(|t| towards_new(&c1, t))
            .max(peak(|t| towards_new(&c2, t)))
            .max(peak(towards_old))
    };
    // Two halves of one split cubic keep the split ratio in the handles
    // around the joint, which gives the original handle lengths back.
    let (before, after) = ((c1.p3 - c1.p2).hypot(), (c2.p1 - c2.p0).hypot());
    let ratio = if before + after > 0. {
        (before / (before + after)).clamp(0.02, 0.98)
    } else {
        0.5
    };
    let mut parameters: Vec<f64> = (1..SAMPLES)
        .map(|i| ratio * i as f64 / SAMPLES as f64)
        .chain((0..SAMPLES).map(|i| ratio + (1. - ratio) * i as f64 / SAMPLES as f64))
        .collect();
    let (first, last) = (
        (c1.p1 - p0).hypot() / ratio,
        (p3 - c2.p2).hypot() / (1. - ratio),
    );
    let mut fitted = if first > 0. && last > 0. {
        build(first, last)
    } else {
        build(chord / 3., chord / 3.)
    };
    let mut deviation = measure(&fitted);
    for _ in 0..8 {
        let (mut c11, mut c12, mut c22, mut x1, mut x2) = (0., 0., 0., 0., 0.);
        for (p, u) in points.iter().zip(&parameters) {
            let v = 1. - u;
            let (b0, b1, b2, b3) = (v * v * v, 3. * v * v * u, 3. * v * u * u, u * u * u);
            let a1 = t0 * b1;
            let a2 = t1 * -b2;
            let rest = *p - (p0.to_vec2() * (b0 + b1) + p3.to_vec2() * (b2 + b3)).to_point();
            c11 += a1.dot(a1);
            c12 += a1.dot(a2);
            c22 += a2.dot(a2);
            x1 += a1.dot(rest);
            x2 += a2.dot(rest);
        }
        let det = c11 * c22 - c12 * c12;
        if det.abs() <= 1e-12 * (c11 * c22).abs().max(1e-300) {
            break;
        }
        let alpha = (x1 * c22 - x2 * c12) / det;
        let beta = (c11 * x2 - c12 * x1) / det;
        if !(alpha.is_finite() && beta.is_finite()) || alpha <= 0. || beta <= 0. {
            break;
        }
        let candidate = build(alpha, beta);
        let measured = measure(&candidate);
        if measured < deviation {
            fitted = candidate;
            deviation = measured;
        }
        if measured <= 1e-9 {
            break;
        }
        for (p, u) in points.iter().zip(parameters.iter_mut()) {
            *u = candidate.nearest(*p, DEFAULT_ACCURACY * 1e-3).t;
        }
    }
    Refit {
        outgoing: Some(fitted.p1),
        incoming: Some(fitted.p2),
        deviation,
    }
}

fn demote(node: &mut Node, cleared: bool) {
    if cleared {
        node.kind = NodeKind::Corner;
    } else if node.kind == NodeKind::Symmetric {
        node.kind = NodeKind::Smooth;
    }
}

impl NodeModel {
    fn neighbours(&self, id: NodeId) -> Result<(Option<usize>, Option<usize>), NodeError> {
        self.node(id)?;
        let path = &self.subpaths[id.subpath];
        let n = path.nodes.len();
        let previous = if id.index > 0 {
            Some(id.index - 1)
        } else if path.closed && n > 1 {
            Some(n - 1)
        } else {
            None
        };
        let next = if id.index + 1 < n {
            Some(id.index + 1)
        } else if path.closed && n > 1 {
            Some(0)
        } else {
            None
        };
        Ok((previous, next))
    }

    /// True when the tangents entering and leaving the node differ by more
    /// than [`CORNER_DEGREES`]. Endpoints of open contours count as corners.
    pub fn is_corner(&self, id: NodeId) -> Result<bool, NodeError> {
        let (Some(previous), Some(_)) = self.neighbours(id)? else {
            return Ok(true);
        };
        let incoming = end_tangent(cubic(self.segment(NodeId {
            subpath: id.subpath,
            index: previous,
        })?));
        let outgoing = start_tangent(cubic(self.segment(id)?));
        let (Some(a), Some(b)) = (incoming, outgoing) else {
            return Ok(true);
        };
        Ok(a.cross(b).atan2(a.dot(b)).abs().to_degrees() > CORNER_DEGREES)
    }

    /// Sets both handles once from the neighbours: the tangent is parallel to
    /// the chord between the neighbouring anchors and each handle is one third
    /// of the distance to its neighbour. An endpoint of an open contour gets
    /// its single handle one third of the way to its only neighbour. Later
    /// edits of the neighbours do not move these handles again.
    pub fn auto_smooth(&mut self, id: NodeId) -> Result<(), NodeError> {
        let (previous, next) = self.neighbours(id)?;
        let nodes = &mut self.subpaths[id.subpath].nodes;
        let anchor = nodes[id.index].anchor;
        match (previous, next) {
            (Some(p), Some(n)) => {
                let (before, after) = (nodes[p].anchor, nodes[n].anchor);
                let direction = unit([after - before, Vec2::ZERO, Vec2::ZERO])
                    .ok_or(NodeError::InvalidParameter)?;
                let node = &mut nodes[id.index];
                node.incoming = Some(anchor - direction * ((anchor - before).hypot() / 3.));
                node.outgoing = Some(anchor + direction * ((after - anchor).hypot() / 3.));
                node.kind = NodeKind::Smooth;
            }
            (Some(p), None) => {
                let towards = nodes[p].anchor;
                let node = &mut nodes[id.index];
                node.incoming = Some(anchor.lerp(towards, 1. / 3.));
                node.kind = NodeKind::Corner;
            }
            (None, Some(n)) => {
                let towards = nodes[n].anchor;
                let node = &mut nodes[id.index];
                node.outgoing = Some(anchor.lerp(towards, 1. / 3.));
                node.kind = NodeKind::Corner;
            }
            (None, None) => return Err(NodeError::InvalidParameter),
        }
        Ok(())
    }

    /// Removes selected nodes, replacing each pair of segments with one cubic
    /// whose distance from the original contour stays within `tolerance`.
    ///
    /// The bound adds up across neighbouring removals, so it holds against the
    /// contour as it was on entry. `strict` removes every selected node or
    /// fails without changing anything the caller keeps; otherwise corners,
    /// open ends and nodes over the tolerance are left in place.
    pub fn reduce(
        &mut self,
        ids: &BTreeSet<NodeId>,
        tolerance: f64,
        strict: bool,
        cancel: &AtomicBool,
    ) -> Result<Reduction, ReduceError> {
        if !tolerance.is_finite() || tolerance <= 0. {
            return Err(NodeError::InvalidParameter.into());
        }
        let mut grouped: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for id in ids {
            self.node(*id)?;
            grouped.entry(id.subpath).or_default().push(id.index);
        }
        let mut result = Reduction {
            removed: 0,
            deviation: 0.,
            kept: BTreeSet::new(),
        };
        for (subpath, indices) in grouped {
            let mut errors = vec![0f64; self.subpaths[subpath].nodes.len()];
            let mut gone = Vec::new();
            for index in indices.iter().rev().copied() {
                if cancel.load(Ordering::Acquire) {
                    return Err(NodeError::Cancelled.into());
                }
                let id = NodeId { subpath, index };
                let path = &self.subpaths[subpath];
                let count = path.nodes.len();
                let minimum = if path.closed { 3 } else { 2 };
                let (Some(previous), Some(next)) = self.neighbours(id)? else {
                    if strict {
                        return Err(NodeError::EndpointRequired.into());
                    }
                    continue;
                };
                if count <= minimum {
                    if strict {
                        return Err(NodeError::InsufficientNodes.into());
                    }
                    continue;
                }
                if !strict && self.is_corner(id)? {
                    continue;
                }
                let fit = refit(
                    self.segment(NodeId {
                        subpath,
                        index: previous,
                    })?,
                    self.segment(id)?,
                );
                let bound = fit.deviation + errors[previous].max(errors[index]);
                if !bound.is_finite() || bound > tolerance {
                    if strict {
                        return Err(ReduceError::OverTolerance(bound));
                    }
                    continue;
                }
                let nodes = &mut self.subpaths[subpath].nodes;
                nodes[previous].outgoing = fit.outgoing;
                demote(&mut nodes[previous], fit.outgoing.is_none());
                nodes[next].incoming = fit.incoming;
                demote(&mut nodes[next], fit.incoming.is_none());
                errors[previous] = bound;
                nodes.remove(index);
                errors.remove(index);
                gone.push(index);
                result.removed += 1;
                result.deviation = result.deviation.max(bound);
            }
            for index in indices {
                if !gone.contains(&index) {
                    result.kept.insert(NodeId {
                        subpath,
                        index: index - gone.iter().filter(|g| **g < index).count(),
                    });
                }
            }
        }
        Ok(result)
    }

    /// Applies one affine map to the selected anchors and their handles.
    pub fn transform_nodes(
        &mut self,
        ids: &BTreeSet<NodeId>,
        affine: Affine,
    ) -> Result<(), NodeError> {
        for id in ids {
            self.node(*id)?;
            let node = &mut self.subpaths[id.subpath].nodes[id.index];
            let anchor = affine * node.anchor;
            let incoming = node.incoming.map(|p| affine * p);
            let outgoing = node.outgoing.map(|p| affine * p);
            let finite = |p: Point| p.x.is_finite() && p.y.is_finite();
            if !finite(anchor) || !incoming.is_none_or(finite) || !outgoing.is_none_or(finite) {
                return Err(NodeError::NonFinite);
            }
            node.anchor = anchor;
            node.incoming = incoming;
            node.outgoing = outgoing;
        }
        Ok(())
    }

    /// Lists open ends and nodes that sit on the node before them on the same
    /// contour, a span of no length. Nodes of different spans that meet at one
    /// point, as at a crossing, are not defects. Nothing is repaired here.
    pub fn defects(&self, cancel: &AtomicBool) -> Result<Defects, NodeError> {
        let mut defects = Defects::default();
        for (subpath, path) in self.subpaths.iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Err(NodeError::Cancelled);
            }
            let last = path.nodes.len().saturating_sub(1);
            if !path.closed && !path.nodes.is_empty() {
                for index in [0, last] {
                    defects.open_ends.insert(NodeId { subpath, index });
                }
            }
            for index in 1..path.nodes.len() + usize::from(path.closed && last > 0) {
                let (earlier, later) = (index - 1, index % path.nodes.len());
                let id = NodeId {
                    subpath,
                    index: earlier.max(later),
                };
                if (path.nodes[later].anchor - path.nodes[earlier].anchor).hypot() <= COINCIDENT_MM
                    && !defects.open_ends.contains(&id)
                {
                    defects.duplicates.insert(id);
                }
            }
        }
        Ok(defects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::BezPath;

    fn id(subpath: usize, index: usize) -> NodeId {
        NodeId { subpath, index }
    }
    fn quiet() -> AtomicBool {
        AtomicBool::new(false)
    }
    fn circle(radius: f64) -> NodeModel {
        let k = radius * 0.552_284_749_830_793_4;
        let mut p = BezPath::new();
        p.move_to((radius, 0.));
        p.curve_to((radius, k), (k, radius), (0., radius));
        p.curve_to((-k, radius), (-radius, k), (-radius, 0.));
        p.curve_to((-radius, -k), (-k, -radius), (0., -radius));
        p.curve_to((k, -radius), (radius, -k), (radius, 0.));
        p.close_path();
        let model = NodeModel::from_path(&p).unwrap();
        assert_eq!(model.subpaths()[0].nodes.len(), 4);
        model
    }
    /// Independent two-sided distance between two paths by dense sampling.
    fn separation(a: &BezPath, b: &BezPath) -> f64 {
        let one_way = |from: &BezPath, to: &BezPath| {
            let mut worst: f64 = 0.;
            for segment in from.segments() {
                for i in 0..=40 {
                    let p = segment.eval(i as f64 / 40.);
                    let near = to
                        .segments()
                        .map(|s| s.nearest(p, 1e-9).distance_sq)
                        .fold(f64::INFINITY, f64::min);
                    worst = worst.max(near.sqrt());
                }
            }
            worst
        };
        one_way(a, b).max(one_way(b, a))
    }

    #[test]
    fn auto_smooth_sets_chord_parallel_handles_once() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((30., 30.));
        p.line_to((90., 0.));
        let mut model = NodeModel::from_path(&p).unwrap();
        model.auto_smooth(id(0, 1)).unwrap();
        let node = model.node(id(0, 1)).unwrap().clone();
        let (incoming, outgoing) = (node.incoming.unwrap(), node.outgoing.unwrap());
        assert_eq!(node.kind, NodeKind::Smooth);
        assert!((incoming.y - 30.).abs() < 1e-12 && (outgoing.y - 30.).abs() < 1e-12);
        assert!(((node.anchor - incoming).hypot() - 1800f64.sqrt() / 3.).abs() < 1e-9);
        assert!(((outgoing - node.anchor).hypot() - 4500f64.sqrt() / 3.).abs() < 1e-9);
        model.auto_smooth(id(0, 0)).unwrap();
        assert_eq!(
            model.node(id(0, 0)).unwrap().outgoing,
            Some(Point::new(10., 10.))
        );
        model.move_anchor(id(0, 2), Point::new(90., 60.)).unwrap();
        assert_eq!(model.node(id(0, 1)).unwrap().outgoing, Some(outgoing));
    }

    #[test]
    fn midpoint_inserted_on_a_curve_is_removed_back_within_a_tight_bound() {
        let original = circle(40.);
        let before = original.to_path().unwrap();
        let mut model = original.clone();
        let added = model.insert_on_segment(id(0, 1), 0.37).unwrap();
        let out = model
            .reduce(&BTreeSet::from([added]), 1e-6, true, &quiet())
            .unwrap();
        assert_eq!(out.removed, 1);
        assert!(out.deviation < 1e-6);
        assert_eq!(model.subpaths()[0].nodes.len(), 4);
        assert!(separation(&model.to_path().unwrap(), &before) <= out.deviation + 1e-7);
    }

    #[test]
    fn strict_removal_over_tolerance_reports_the_bound_and_collinear_lines_stay_lines() {
        let mut model = circle(40.);
        let before = model.clone();
        match model
            .clone()
            .reduce(&BTreeSet::from([id(0, 1)]), 0.05, true, &quiet())
        {
            Err(ReduceError::OverTolerance(bound)) => assert!(bound > 0.05),
            other => panic!("{other:?}"),
        }
        // A quarter node of a circle cannot go: a loose tolerance removes it
        // and the reported bound really covers the measured separation.
        let out = model
            .reduce(&BTreeSet::from([id(0, 1)]), 20., true, &quiet())
            .unwrap();
        let measured = separation(&model.to_path().unwrap(), &before.to_path().unwrap());
        assert!(
            measured <= out.deviation + 1e-6,
            "{measured} {}",
            out.deviation
        );
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        p.line_to((25., 0.));
        p.line_to((25., 10.));
        let mut lines = NodeModel::from_path(&p).unwrap();
        let out = lines
            .reduce(&BTreeSet::from([id(0, 1)]), 1e-9, true, &quiet())
            .unwrap();
        assert_eq!(out.deviation, 0.);
        assert!(matches!(lines.segment(id(0, 0)).unwrap(), PathSeg::Line(_)));
        assert!(matches!(
            lines.reduce(&BTreeSet::from([id(0, 0)]), 1., true, &quiet()),
            Err(ReduceError::Node(NodeError::EndpointRequired))
        ));
    }

    #[test]
    fn simplify_keeps_corners_and_ends_and_bounds_the_accumulated_distance() {
        // A rounded shape densified with many redundant nodes plus a square.
        let mut dense = circle(30.);
        for _ in 0..3 {
            let count = dense.subpaths()[0].nodes.len();
            for index in (0..count).rev() {
                dense.insert_on_segment(id(0, index), 0.5).unwrap();
            }
        }
        assert_eq!(dense.subpaths()[0].nodes.len(), 32);
        let before = dense.to_path().unwrap();
        let all: BTreeSet<_> = (0..32).map(|i| id(0, i)).collect();
        let tolerance = 0.02;
        let out = dense.reduce(&all, tolerance, false, &quiet()).unwrap();
        assert!(out.removed >= 20, "{}", out.removed);
        assert!(out.deviation <= tolerance);
        assert_eq!(out.kept.len() + out.removed, 32);
        assert_eq!(dense.subpaths()[0].nodes.len(), 32 - out.removed);
        assert!(out.kept.iter().all(|k| dense.node(*k).is_ok()));
        let measured = separation(&dense.to_path().unwrap(), &before);
        assert!(
            measured <= out.deviation + 1e-6,
            "{measured} {}",
            out.deviation
        );

        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((20., 0.));
        p.line_to((20., 20.));
        p.line_to((0., 20.));
        p.close_path();
        let mut square = NodeModel::from_path(&p).unwrap();
        let corners: BTreeSet<_> = (0..4).map(|i| id(0, i)).collect();
        let out = square.reduce(&corners, 50., false, &quiet()).unwrap();
        assert_eq!((out.removed, out.kept), (0, corners));
        assert!(matches!(
            square.reduce(&BTreeSet::from([id(0, 0)]), 0., false, &quiet()),
            Err(ReduceError::Node(NodeError::InvalidParameter))
        ));
        assert!(matches!(
            circle(5.).reduce(
                &BTreeSet::from([id(0, 0)]),
                1.,
                false,
                &AtomicBool::new(true)
            ),
            Err(ReduceError::Node(NodeError::Cancelled))
        ));
    }

    #[test]
    fn subset_transform_moves_handles_with_anchors_and_leaves_the_rest() {
        let mut model = circle(10.);
        let before = model.clone();
        let chosen = BTreeSet::from([id(0, 0), id(0, 1)]);
        model
            .transform_nodes(&chosen, Affine::new([-1., 0., 0., 1., 0., 0.]))
            .unwrap();
        for index in 0..4 {
            let (a, b) = (
                model.node(id(0, index)).unwrap(),
                before.node(id(0, index)).unwrap(),
            );
            if index < 2 {
                assert_eq!(a.anchor, Point::new(-b.anchor.x, b.anchor.y));
                assert_eq!(a.outgoing.unwrap().x, -b.outgoing.unwrap().x);
                assert_eq!(a.kind, b.kind);
            } else {
                assert_eq!(a, b);
            }
        }
        assert!(matches!(
            model.transform_nodes(&chosen, Affine::scale(f64::INFINITY)),
            Err(NodeError::NonFinite)
        ));
    }

    #[test]
    fn defects_list_open_ends_and_later_coincident_anchors_only() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        p.line_to((10., 0.));
        p.line_to((10., 10.));
        p.move_to((50., 0.));
        p.line_to((60., 0.));
        p.line_to((60., 10.));
        p.close_path();
        p.move_to((60., 10.));
        p.line_to((70., 10.));
        let model = NodeModel::from_path(&p).unwrap();
        let found = model.defects(&quiet()).unwrap();
        assert_eq!(
            found.open_ends,
            BTreeSet::from([id(0, 0), id(0, 3), id(2, 0), id(2, 1)])
        );
        assert_eq!(found.duplicates, BTreeSet::from([id(0, 2)]));
        assert_eq!(circle(5.).defects(&quiet()).unwrap(), Defects::default());
        assert!(model.defects(&AtomicBool::new(true)).is_err());
    }
}
