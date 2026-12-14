//! Pure, transactional node editing over source `BezPath` curves.
#[cfg(test)]
mod anchor_translation_tests;
pub mod contours;
pub mod coupling;
pub mod dividing;
pub mod extending;
pub mod handles;
#[cfg(test)]
mod insertion_tests;
pub mod joining;
pub mod molding;
pub mod refining;
pub mod rotation;
pub mod spans;
#[cfg(test)]
mod topology_integrity_tests;

use kurbo::{BezPath, PathEl, Point};
#[cfg(test)]
use kurbo::{ParamCurve, Vec2};

const MAX_NODES: usize = 100_000;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct NodeId {
    pub subpath: usize,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandleSide {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Corner,
    Smooth,
    Symmetric,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub anchor: Point,
    pub incoming: Option<Point>,
    pub outgoing: Option<Point>,
    pub kind: NodeKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subpath {
    pub nodes: Vec<Node>,
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeModel {
    subpaths: Vec<Subpath>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeError {
    EmptyPath,
    TooComplex,
    NonFinite,
    InvalidNode,
    InvalidSegment,
    InvalidParameter,
    InsufficientNodes,
    EndpointRequired,
    SameEndpoint,
    Cancelled,
}

impl NodeModel {
    pub fn from_path(path: &BezPath) -> Result<Self, NodeError> {
        Self::from_path_cancel(path, &std::sync::atomic::AtomicBool::new(false))
    }

    pub fn from_path_cancel(
        path: &BezPath,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, NodeError> {
        let mut subpaths = Vec::<Subpath>::new();
        let mut count = 0usize;
        for element in path.elements() {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Err(NodeError::Cancelled);
            }
            let previous = subpaths.last().map_or(0, |subpath| subpath.nodes.len());
            match *element {
                PathEl::MoveTo(point) => {
                    finite(point)?;
                    subpaths.push(Subpath {
                        nodes: vec![corner(point)],
                        closed: false,
                    });
                }
                PathEl::LineTo(point) => {
                    finite(point)?;
                    current_mut(&mut subpaths)?.nodes.push(corner(point));
                }
                PathEl::QuadTo(control, point) => {
                    finite(control)?;
                    finite(point)?;
                    let subpath = current_mut(&mut subpaths)?;
                    let start = subpath.nodes.last_mut().ok_or(NodeError::EmptyPath)?;
                    start.outgoing = Some(start.anchor + (control - start.anchor) * (2.0 / 3.0));
                    let mut end = corner(point);
                    end.incoming = Some(point + (control - point) * (2.0 / 3.0));
                    subpath.nodes.push(end);
                }
                PathEl::CurveTo(first, second, point) => {
                    finite(first)?;
                    finite(second)?;
                    finite(point)?;
                    let subpath = current_mut(&mut subpaths)?;
                    subpath
                        .nodes
                        .last_mut()
                        .ok_or(NodeError::EmptyPath)?
                        .outgoing = Some(first);
                    let mut end = corner(point);
                    end.incoming = Some(second);
                    subpath.nodes.push(end);
                }
                PathEl::ClosePath => close_imported(current_mut(&mut subpaths)?)?,
            }
            count = if matches!(element, PathEl::MoveTo(_)) {
                count + 1
            } else {
                count - previous + subpaths.last().map_or(0, |subpath| subpath.nodes.len())
            };
            if count > MAX_NODES {
                return Err(NodeError::TooComplex);
            }
        }
        subpaths.retain(|subpath| !subpath.nodes.is_empty());
        if subpaths.is_empty() {
            return Err(NodeError::EmptyPath);
        }
        let model = Self { subpaths };
        model.validate()?;
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        Ok(model)
    }

    pub fn subpaths(&self) -> &[Subpath] {
        &self.subpaths
    }

    pub fn node(&self, id: NodeId) -> Result<&Node, NodeError> {
        self.subpaths
            .get(id.subpath)
            .and_then(|subpath| subpath.nodes.get(id.index))
            .ok_or(NodeError::InvalidNode)
    }

    /// Restore source editing intent without fitting or moving any curve control.
    pub fn set_coupling(&mut self, id: NodeId, kind: NodeKind) -> Result<(), NodeError> {
        self.node_mut(id)?.kind = kind;
        Ok(())
    }

    pub fn to_path(&self) -> Result<BezPath, NodeError> {
        self.validate()?;
        let mut path = BezPath::new();
        for subpath in &self.subpaths {
            let first = &subpath.nodes[0];
            path.move_to(first.anchor);
            for pair in subpath.nodes.windows(2) {
                emit_segment(&mut path, &pair[0], &pair[1]);
            }
            if subpath.closed {
                let last = subpath.nodes.last().expect("validated nonempty");
                if last.outgoing.is_some() || first.incoming.is_some() {
                    emit_segment(&mut path, last, first);
                }
                path.close_path();
            }
        }
        Ok(path)
    }

    /// Reverse one source contour; a closed contour retains its original seam.
    pub fn reverse_contour(&mut self, contour: usize) -> Result<(), NodeError> {
        let path = self
            .subpaths
            .get_mut(contour)
            .ok_or(NodeError::InvalidNode)?;
        reverse_subpath(path);
        if path.closed {
            path.nodes.rotate_right(1);
        }
        Ok(())
    }

    /// Reorder a closed source ring without adding or fitting any segment.
    pub fn set_contour_start(&mut self, id: NodeId) -> Result<(), NodeError> {
        self.node(id)?;
        let path = &mut self.subpaths[id.subpath];
        if !path.closed {
            return Err(NodeError::InvalidParameter);
        }
        path.nodes.rotate_left(id.index);
        Ok(())
    }

    pub fn move_anchor(&mut self, id: NodeId, position: Point) -> Result<(), NodeError> {
        finite(position)?;
        let candidate = joining::translated(self.node(id)?, position)?;
        *self.node_mut(id)? = candidate;
        Ok(())
    }

    /// Inserts an anchor on the segment beginning at `start`, preserving the exact curve.
    pub fn insert_on_segment(&mut self, start: NodeId, t: f64) -> Result<NodeId, NodeError> {
        if !(t.is_finite() && 0.0 < t && t < 1.0) {
            return Err(NodeError::InvalidParameter);
        }
        self.admit_growth(1)?;
        let subpath = self
            .subpaths
            .get_mut(start.subpath)
            .ok_or(NodeError::InvalidSegment)?;
        if start.index >= subpath.nodes.len()
            || (!subpath.closed && start.index + 1 >= subpath.nodes.len())
        {
            return Err(NodeError::InvalidSegment);
        }
        let end_index = (start.index + 1) % subpath.nodes.len();
        let first = subpath.nodes[start.index].clone();
        let second = subpath.nodes[end_index].clone();
        let insert_index = start.index + 1;
        if first.outgoing.is_none() && second.incoming.is_none() {
            let anchor = first.anchor.lerp(second.anchor, t);
            finite(anchor)?;
            if anchor == first.anchor || anchor == second.anchor {
                return Err(NodeError::InvalidParameter);
            }
            subpath.nodes.insert(insert_index, corner(anchor));
        } else {
            let p0 = first.anchor;
            let p1 = first.outgoing.unwrap_or(p0);
            let p2 = second.incoming.unwrap_or(second.anchor);
            let p3 = second.anchor;
            let p01 = p0.lerp(p1, t);
            let p12 = p1.lerp(p2, t);
            let p23 = p2.lerp(p3, t);
            let p012 = p01.lerp(p12, t);
            let p123 = p12.lerp(p23, t);
            let anchor = p012.lerp(p123, t);
            for point in [p01, p23, p012, p123, anchor] {
                finite(point)?;
            }
            if (p01 == p0 && p012 == p0 && anchor == p0)
                || (p23 == p3 && p123 == p3 && anchor == p3)
            {
                return Err(NodeError::InvalidParameter);
            }
            // Subdivision preserves tangent direction, not equal handle length.
            if first.kind == NodeKind::Symmetric && p01 != p1 {
                subpath.nodes[start.index].kind = NodeKind::Smooth;
            }
            if second.kind == NodeKind::Symmetric && p23 != p2 {
                subpath.nodes[end_index].kind = NodeKind::Smooth;
            }
            subpath.nodes[start.index].outgoing = Some(p01);
            subpath.nodes[end_index].incoming = Some(p23);
            subpath.nodes.insert(
                insert_index,
                Node {
                    anchor,
                    incoming: Some(p012),
                    outgoing: Some(p123),
                    kind: infer_kind(anchor, Some(p012), Some(p123)),
                },
            );
        }
        Ok(NodeId {
            subpath: start.subpath,
            index: insert_index,
        })
    }

    /// Source segment, addressed by its first anchor, including a closed seam.
    pub fn segment(&self, start: NodeId) -> Result<kurbo::PathSeg, NodeError> {
        let path = self
            .subpaths
            .get(start.subpath)
            .ok_or(NodeError::InvalidSegment)?;
        if start.index >= path.nodes.len() || (!path.closed && start.index + 1 >= path.nodes.len())
        {
            return Err(NodeError::InvalidSegment);
        }
        let a = &path.nodes[start.index];
        let b = &path.nodes[(start.index + 1) % path.nodes.len()];
        Ok(if a.outgoing.is_none() && b.incoming.is_none() {
            kurbo::PathSeg::Line(kurbo::Line::new(a.anchor, b.anchor))
        } else {
            kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
                a.anchor,
                a.outgoing.unwrap_or(a.anchor),
                b.incoming.unwrap_or(b.anchor),
                b.anchor,
            ))
        })
    }

    /// Picking uses source geometry; the radius is converted from screen units by the caller.
    pub fn nearest_segment(
        &self,
        point: Point,
        radius: f64,
    ) -> Result<Option<(NodeId, f64)>, NodeError> {
        self.nearest_segment_cancel(point, radius, &std::sync::atomic::AtomicBool::new(false))
    }

    pub fn nearest_segment_cancel(
        &self,
        point: Point,
        radius: f64,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<(NodeId, f64)>, NodeError> {
        use kurbo::ParamCurveNearest;
        finite(point)?;
        if !radius.is_finite() || radius <= 0.0 {
            return Err(NodeError::InvalidParameter);
        }
        let mut best = None;
        let mut distance = radius * radius;
        for (subpath, path) in self.subpaths.iter().enumerate() {
            let count = path.nodes.len() - usize::from(!path.closed);
            for index in 0..count {
                if cancel.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(NodeError::Cancelled);
                }
                let id = NodeId { subpath, index };
                let first = &path.nodes[index];
                let second = &path.nodes[(index + 1) % path.nodes.len()];
                let points = [
                    first.anchor,
                    first.outgoing.unwrap_or(first.anchor),
                    second.incoming.unwrap_or(second.anchor),
                    second.anchor,
                ];
                let hull = points
                    .iter()
                    .fold(kurbo::Rect::from_points(points[0], points[0]), |r, p| {
                        r.union_pt(*p)
                    });
                let bounds = hull.inflate(radius, radius);
                if point.x < bounds.x0
                    || point.x > bounds.x1
                    || point.y < bounds.y0
                    || point.y > bounds.y1
                {
                    continue;
                }
                let hit = self.segment(id)?.nearest(point, 1e-9);
                if hit.distance_sq <= distance && (best.is_none() || hit.distance_sq < distance) {
                    distance = hit.distance_sq;
                    best = Some((id, hit.t));
                }
            }
        }
        Ok(best)
    }

    /// Convert one edge without altering either neighboring edge's controls.
    pub fn set_segment_curve(&mut self, start: NodeId, curved: bool) -> Result<(), NodeError> {
        let segment = self.segment(start)?;
        if curved == matches!(segment, kurbo::PathSeg::Cubic(_)) {
            return Ok(());
        }
        let path = &mut self.subpaths[start.subpath];
        let end = (start.index + 1) % path.nodes.len();
        let a = path.nodes[start.index].anchor;
        let b = path.nodes[end].anchor;
        let outgoing = curved.then(|| a.lerp(b, 1.0 / 3.0));
        let incoming = curved.then(|| a.lerp(b, 2.0 / 3.0));
        for point in [outgoing, incoming].into_iter().flatten() {
            finite(point)?;
        }
        path.nodes[start.index].outgoing = outgoing;
        path.nodes[end].incoming = incoming;
        for index in [start.index, end] {
            // A segment conversion does not opt into editing its neighboring curves.
            path.nodes[index].kind = NodeKind::Corner;
        }
        Ok(())
    }

    /// Remove an edge, preserving all remaining curves and rejecting an empty result atomically.
    pub fn delete_segment(&mut self, start: NodeId) -> Result<(), NodeError> {
        self.segment(start)?;
        let path = &self.subpaths[start.subpath];
        let mut replacement = Vec::new();
        if path.closed {
            let mut nodes = path.nodes.clone();
            let next = (start.index + 1) % nodes.len();
            nodes.rotate_left(next);
            replacement.push(Subpath {
                nodes,
                closed: false,
            });
        } else {
            for nodes in [&path.nodes[..=start.index], &path.nodes[start.index + 1..]] {
                if nodes.len() >= 2 {
                    replacement.push(Subpath {
                        nodes: nodes.to_vec(),
                        closed: false,
                    });
                }
            }
        }
        if replacement.is_empty() && self.subpaths.len() == 1 {
            return Err(NodeError::EmptyPath);
        }
        for path in &mut replacement {
            path.nodes.first_mut().expect("drawable fragment").incoming = None;
            path.nodes.last_mut().expect("drawable fragment").outgoing = None;
            path.nodes.first_mut().expect("drawable fragment").kind = NodeKind::Corner;
            path.nodes.last_mut().expect("drawable fragment").kind = NodeKind::Corner;
        }
        self.subpaths
            .splice(start.subpath..=start.subpath, replacement);
        Ok(())
    }

    pub fn delete_node(&mut self, id: NodeId) -> Result<(), NodeError> {
        let subpath = self
            .subpaths
            .get_mut(id.subpath)
            .ok_or(NodeError::InvalidNode)?;
        let minimum = if subpath.closed { 3 } else { 2 };
        if subpath.nodes.len() <= minimum || id.index >= subpath.nodes.len() {
            return Err(if id.index >= subpath.nodes.len() {
                NodeError::InvalidNode
            } else {
                NodeError::InsufficientNodes
            });
        }
        let was_last = id.index + 1 == subpath.nodes.len();
        subpath.nodes.remove(id.index);
        if !subpath.closed {
            if id.index == 0 {
                let first = subpath
                    .nodes
                    .first_mut()
                    .expect("minimum node count retained");
                first.incoming = None;
                first.kind = NodeKind::Corner;
            } else if was_last {
                let last = subpath
                    .nodes
                    .last_mut()
                    .expect("minimum node count retained");
                last.outgoing = None;
                last.kind = NodeKind::Corner;
            }
        }
        Ok(())
    }

    pub fn close_subpath(&mut self, subpath: usize) -> Result<(), NodeError> {
        self.close_with(subpath, joining::Method::Bridge)
    }

    /// Splits an open subpath at an interior node, or opens a closed path at any node.
    pub fn split_at(&mut self, id: NodeId) -> Result<(), NodeError> {
        self.admit_growth(1)?;
        let subpath = self
            .subpaths
            .get(id.subpath)
            .cloned()
            .ok_or(NodeError::InvalidNode)?;
        if id.index >= subpath.nodes.len() {
            return Err(NodeError::InvalidNode);
        }
        if subpath.closed {
            let mut nodes = subpath.nodes[id.index..].to_vec();
            nodes.extend_from_slice(&subpath.nodes[..id.index]);
            let mut end = nodes[0].clone();
            nodes[0].incoming = None;
            nodes[0].kind = NodeKind::Corner;
            end.outgoing = None;
            end.kind = NodeKind::Corner;
            nodes.push(end);
            self.subpaths[id.subpath] = Subpath {
                nodes,
                closed: false,
            };
            return Ok(());
        }
        if id.index == 0 || id.index + 1 == subpath.nodes.len() {
            return Err(NodeError::EndpointRequired);
        }
        let mut first = subpath.nodes[..=id.index].to_vec();
        let mut second = subpath.nodes[id.index..].to_vec();
        first.last_mut().expect("nonempty").outgoing = None;
        first.last_mut().expect("nonempty").kind = NodeKind::Corner;
        second.first_mut().expect("nonempty").incoming = None;
        second.first_mut().expect("nonempty").kind = NodeKind::Corner;
        self.subpaths[id.subpath] = Subpath {
            nodes: first,
            closed: false,
        };
        self.subpaths.insert(
            id.subpath + 1,
            Subpath {
                nodes: second,
                closed: false,
            },
        );
        Ok(())
    }

    /// Join with an explicit straight span; only exact coincidence canonicalizes a junction.
    pub fn join_endpoints(&mut self, first: NodeId, second: NodeId) -> Result<(), NodeError> {
        self.join_with(first, second, joining::Method::Bridge)
    }

    fn oriented_for_end(&self, id: NodeId) -> Result<Subpath, NodeError> {
        let mut subpath = self.subpath_endpoint(id)?;
        if id.index == 0 {
            reverse_subpath(&mut subpath);
        }
        Ok(subpath)
    }

    fn oriented_for_start(&self, id: NodeId) -> Result<Subpath, NodeError> {
        let mut subpath = self.subpath_endpoint(id)?;
        if id.index + 1 == subpath.nodes.len() {
            reverse_subpath(&mut subpath);
        }
        Ok(subpath)
    }

    fn subpath_endpoint(&self, id: NodeId) -> Result<Subpath, NodeError> {
        let subpath = self
            .subpaths
            .get(id.subpath)
            .ok_or(NodeError::InvalidNode)?;
        if subpath.closed || !is_endpoint(subpath, id.index) {
            return Err(NodeError::EndpointRequired);
        }
        Ok(subpath.clone())
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut Node, NodeError> {
        self.subpaths
            .get_mut(id.subpath)
            .and_then(|subpath| subpath.nodes.get_mut(id.index))
            .ok_or(NodeError::InvalidNode)
    }

    fn admit_growth(&self, added: usize) -> Result<(), NodeError> {
        let count: usize = self.subpaths.iter().map(|p| p.nodes.len()).sum();
        if count.saturating_add(added) > MAX_NODES {
            Err(NodeError::TooComplex)
        } else {
            Ok(())
        }
    }

    fn validate(&self) -> Result<(), NodeError> {
        let count = self
            .subpaths
            .iter()
            .map(|subpath| subpath.nodes.len())
            .sum::<usize>();
        if count == 0 {
            return Err(NodeError::EmptyPath);
        }
        if count > MAX_NODES {
            return Err(NodeError::TooComplex);
        }
        for subpath in &self.subpaths {
            if subpath.nodes.len() < 2 || (subpath.closed && subpath.nodes.len() < 3) {
                return Err(NodeError::InsufficientNodes);
            }
            for node in &subpath.nodes {
                finite(node.anchor)?;
                if let Some(point) = node.incoming {
                    finite(point)?;
                }
                if let Some(point) = node.outgoing {
                    finite(point)?;
                }
            }
        }
        Ok(())
    }
}

fn current_mut(subpaths: &mut [Subpath]) -> Result<&mut Subpath, NodeError> {
    subpaths.last_mut().ok_or(NodeError::EmptyPath)
}

fn corner(anchor: Point) -> Node {
    Node {
        anchor,
        incoming: None,
        outgoing: None,
        kind: NodeKind::Corner,
    }
}

fn finite(point: Point) -> Result<(), NodeError> {
    if point.x.is_finite() && point.y.is_finite() {
        Ok(())
    } else {
        Err(NodeError::NonFinite)
    }
}

fn close_imported(subpath: &mut Subpath) -> Result<(), NodeError> {
    if subpath.nodes.len() < 2 {
        return Err(NodeError::InsufficientNodes);
    }
    if subpath.nodes.last().expect("nonempty").anchor == subpath.nodes[0].anchor {
        let duplicate = subpath.nodes.pop().expect("checked nonempty");
        subpath.nodes[0].incoming = duplicate.incoming;
    }
    if subpath.nodes.len() < 3 {
        return Err(NodeError::InsufficientNodes);
    }
    subpath.closed = true;
    Ok(())
}

fn emit_segment(path: &mut BezPath, first: &Node, second: &Node) {
    match (first.outgoing, second.incoming) {
        (None, None) => path.line_to(second.anchor),
        (outgoing, incoming) => path.curve_to(
            outgoing.unwrap_or(first.anchor),
            incoming.unwrap_or(second.anchor),
            second.anchor,
        ),
    }
}

fn infer_kind(anchor: Point, incoming: Option<Point>, outgoing: Option<Point>) -> NodeKind {
    let (Some(incoming), Some(outgoing)) = (incoming, outgoing) else {
        return NodeKind::Corner;
    };
    let first = anchor - incoming;
    let second = outgoing - anchor;
    let cross = first.cross(second).abs();
    if cross > 1e-8 * first.hypot().max(1.0) * second.hypot().max(1.0) {
        NodeKind::Corner
    } else if (first.hypot() - second.hypot()).abs() <= 1e-8 {
        NodeKind::Symmetric
    } else {
        NodeKind::Smooth
    }
}

fn reverse_subpath(subpath: &mut Subpath) {
    subpath.nodes.reverse();
    for node in &mut subpath.nodes {
        std::mem::swap(&mut node.incoming, &mut node.outgoing);
    }
}

fn is_endpoint(subpath: &Subpath, index: usize) -> bool {
    !subpath.closed && (index == 0 || index + 1 == subpath.nodes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_near_endpoints_and_closed_seams_are_never_implicitly_welded() {
        let gap = 1e-10;
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        p.move_to((10. + gap, 0.));
        p.line_to((20., 0.));
        let mut model = NodeModel::from_path(&p).unwrap();
        model
            .join_endpoints(
                NodeId {
                    subpath: 0,
                    index: 1,
                },
                NodeId {
                    subpath: 1,
                    index: 0,
                },
            )
            .unwrap();
        assert_eq!(model.subpaths()[0].nodes.len(), 4);
        assert_eq!(
            model.subpaths()[0].nodes[2].anchor,
            Point::new(10. + gap, 0.)
        );
        let mut closed = BezPath::new();
        closed.move_to((0., 0.));
        closed.line_to((10., 0.));
        closed.line_to((gap, 0.));
        closed.close_path();
        let roundtrip = NodeModel::from_path(&closed).unwrap().to_path().unwrap();
        assert_eq!(roundtrip.elements(), closed.elements());
    }

    #[test]
    fn endpoint_coupling_never_invents_off_path_controls_and_handle_overflow_is_atomic() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((30., 0.));
        let mut model = NodeModel::from_path(&p).unwrap();
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        model.set_kind(id, NodeKind::Symmetric).unwrap();
        assert!(model.node(id).unwrap().incoming.is_none());
        assert_eq!(model.node(id).unwrap().outgoing, Some(Point::new(10., 0.)));
        let before = model.clone();
        assert!(model
            .move_handle(id, HandleSide::Incoming, Point::new(-2., 0.))
            .is_err());
        assert_eq!(model, before);
        let node = model.node_mut(id).unwrap();
        node.anchor = Point::new(1e308, 0.);
        node.outgoing = Some(Point::new(1e308, 1.));
        let before = model.clone();
        assert!(model
            .move_handle(id, HandleSide::Outgoing, Point::new(-1e308, 0.))
            .is_err());
        assert_eq!(model, before);
    }

    fn cubic_path() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.curve_to((20.0, 30.0), (40.0, -10.0), (60.0, 10.0));
        path
    }

    #[test]
    fn inserting_node_is_exact_de_casteljau_split() {
        let original = cubic_path();
        let original_segment = original.segments().next().unwrap();
        let mut model = NodeModel::from_path(&original).unwrap();
        model
            .insert_on_segment(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                0.37,
            )
            .unwrap();
        let result = model.to_path().unwrap();
        let segments: Vec<_> = result.segments().collect();
        assert_eq!(segments.len(), 2);
        for index in 0..=100 {
            let t = index as f64 / 100.0;
            let (segment, local) = if t <= 0.37 {
                (segments[0], t / 0.37)
            } else {
                (segments[1], (t - 0.37) / 0.63)
            };
            assert!(segment.eval(local).distance(original_segment.eval(t)) < 1e-9);
        }
    }

    #[test]
    fn quadratic_conversion_preserves_curve_geometry() {
        let mut path = BezPath::new();
        path.move_to((1.0, 2.0));
        path.quad_to((20.0, 35.0), (50.0, 5.0));
        let original = path.segments().next().unwrap();
        let roundtrip = NodeModel::from_path(&path).unwrap().to_path().unwrap();
        let converted = roundtrip.segments().next().unwrap();
        for index in 0..=100 {
            let t = index as f64 / 100.0;
            assert!(original.eval(t).distance(converted.eval(t)) < 1e-9);
        }
    }

    #[test]
    fn closed_and_open_subpaths_survive_roundtrip() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        path.line_to((10.0, 10.0));
        path.close_path();
        path.move_to((30.0, 0.0));
        path.line_to((40.0, 5.0));
        let model = NodeModel::from_path(&path).unwrap();
        assert_eq!(model.subpaths.len(), 2);
        assert!(model.subpaths[0].closed);
        assert!(!model.subpaths[1].closed);
        assert!(model
            .to_path()
            .unwrap()
            .elements()
            .contains(&PathEl::ClosePath));
    }

    #[test]
    fn straight_and_handled_seams_preserve_independent_segments_without_redundant_lines() {
        for controls in [
            None,
            Some(((2., 8.), (-3., 4.))),
            Some(((10., 10.), (0., 0.))),
        ] {
            let mut path = BezPath::new();
            path.move_to((0., 0.));
            path.line_to((10., 0.));
            path.line_to((10., 10.));
            if let Some((outgoing, incoming)) = controls {
                path.curve_to(outgoing, incoming, (0., 0.));
            }
            path.close_path();
            let model = NodeModel::from_path(&path).unwrap();
            let emitted = model.to_path().unwrap();
            assert_eq!(emitted.elements(), path.elements());
            let original: Vec<_> = path.segments().collect();
            let actual: Vec<_> = emitted.segments().collect();
            assert_eq!(actual.len(), original.len());
            for (expected, actual) in original.iter().zip(&actual) {
                for step in 0..=32 {
                    let t = f64::from(step) / 32.;
                    assert!(expected.eval(t).distance(actual.eval(t)) < 1e-12);
                }
            }
            assert_eq!(NodeModel::from_path(&emitted).unwrap(), model);
        }
    }

    #[test]
    fn failed_delete_is_atomic() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        let mut model = NodeModel::from_path(&path).unwrap();
        let before = model.clone();
        assert_eq!(
            model.delete_node(NodeId {
                subpath: 0,
                index: 0
            }),
            Err(NodeError::InsufficientNodes)
        );
        assert_eq!(model, before);
    }

    #[test]
    fn split_then_join_preserves_subpath_topology() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        path.line_to((20.0, 0.0));
        let mut model = NodeModel::from_path(&path).unwrap();
        model
            .split_at(NodeId {
                subpath: 0,
                index: 1,
            })
            .unwrap();
        assert_eq!(model.subpaths.len(), 2);
        model
            .join_endpoints(
                NodeId {
                    subpath: 0,
                    index: 1,
                },
                NodeId {
                    subpath: 1,
                    index: 0,
                },
            )
            .unwrap();
        assert_eq!(model.subpaths.len(), 1);
        assert_eq!(model.subpaths[0].nodes.len(), 3);
    }
    #[test]
    fn cancellable_admission_preserves_close_normalization_and_node_budget() {
        use std::sync::atomic::AtomicBool;
        let mut path = BezPath::new();
        for index in 0..(MAX_NODES / 3) {
            let x = index as f64;
            path.move_to((x, 0.));
            path.line_to((x + 1., 0.));
            path.line_to((x + 1., 1.));
            path.line_to((x, 0.));
            path.close_path();
        }
        let cancel = AtomicBool::new(false);
        let model = NodeModel::from_path_cancel(&path, &cancel).unwrap();
        assert_eq!(model.subpaths().len(), MAX_NODES / 3);
        assert!(model
            .subpaths()
            .iter()
            .all(|subpath| subpath.closed && subpath.nodes.len() == 3));
        assert_eq!(
            NodeModel::from_path_cancel(&path, &AtomicBool::new(true)).unwrap_err(),
            NodeError::Cancelled
        );
        path.move_to((0., 0.));
        path.line_to((1., 1.));
        assert_eq!(
            NodeModel::from_path_cancel(&path, &cancel).unwrap_err(),
            NodeError::TooComplex
        );
    }
    #[test]
    fn many_open_subpaths_are_admitted_in_linear_counting_with_exact_native_limit() {
        let mut path = BezPath::new();
        for index in 0..MAX_NODES / 2 {
            let x = index as f64;
            path.move_to((x, 0.));
            path.line_to((x, 1.));
        }
        let started = std::time::Instant::now();
        let model = NodeModel::from_path(&path).unwrap();
        assert_eq!(model.subpaths().len(), MAX_NODES / 2);
        println!(
            "node_source_import nodes={} subpaths={} elapsed_ms={:.3}",
            MAX_NODES,
            MAX_NODES / 2,
            started.elapsed().as_secs_f64() * 1000.
        );
    }
}

#[cfg(test)]
mod workbench_segment_tests {
    use super::*;
    use kurbo::ParamCurve;

    fn id(index: usize) -> NodeId {
        NodeId { subpath: 0, index }
    }
    fn chain(closed: bool) -> NodeModel {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        p.line_to((10., 10.));
        p.line_to((0., 10.));
        if closed {
            p.close_path();
        }
        NodeModel::from_path(&p).unwrap()
    }
    #[test]
    fn deleting_side_opens_rectangle_without_reconnecting_gap() {
        for edge in 0..4 {
            let mut m = chain(true);
            let expected: Vec<_> = (1..4)
                .map(|n| m.segment(id((edge + n) % 4)).unwrap())
                .collect();
            m.delete_segment(id(edge)).unwrap();
            assert!(!m.subpaths()[0].closed);
            assert_eq!(m.subpaths()[0].nodes.len(), 4);
            for (i, segment) in expected.iter().enumerate() {
                assert_eq!(&m.segment(id(i)).unwrap(), segment);
            }
            m.to_path().unwrap();
        }
    }
    #[test]
    fn deleting_open_interior_splits_and_terminal_edge_discards_isolated_anchor() {
        let mut m = chain(false);
        m.delete_segment(id(1)).unwrap();
        assert_eq!(m.subpaths().len(), 2);
        assert_eq!(m.subpaths()[0].nodes.len(), 2);
        assert_eq!(m.subpaths()[1].nodes.len(), 2);
        let mut m = chain(false);
        m.delete_segment(id(0)).unwrap();
        assert_eq!(m.subpaths()[0].nodes[0].anchor, Point::new(10., 0.));
        let before = m.clone();
        assert!(m.delete_segment(id(10)).is_err());
        assert_eq!(m, before);
        m.delete_segment(id(0)).unwrap();
        let before = m.clone();
        assert_eq!(m.delete_segment(id(0)), Err(NodeError::EmptyPath));
        assert_eq!(m, before);
    }
    #[test]
    fn removing_seam_preserves_cubic_controls_and_conversion_is_idempotent() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.curve_to((2., 5.), (8., 5.), (10., 0.));
        p.line_to((10., 10.));
        p.close_path();
        let mut m = NodeModel::from_path(&p).unwrap();
        let original = m.segment(id(0)).unwrap();
        let before = m.clone();
        m.set_segment_curve(id(0), true).unwrap();
        assert_eq!(m, before);
        m.delete_segment(id(2)).unwrap();
        assert_eq!(m.segment(id(0)).unwrap(), original);
        assert!(!m.subpaths()[0].closed);
        m.to_path().unwrap();
    }
    #[test]
    fn conversion_and_source_picking_preserve_locus_and_neighbor_controls() {
        let mut m = chain(false);
        let neighbor = m.segment(id(1)).unwrap();
        m.set_segment_curve(id(0), true).unwrap();
        for i in 0..=10 {
            let t = i as f64 / 10.;
            assert!(
                m.segment(id(0))
                    .unwrap()
                    .eval(t)
                    .distance(Point::new(10. * t, 0.))
                    < 1e-12
            );
        }
        assert_eq!(m.segment(id(1)).unwrap(), neighbor);
        let hit = m.nearest_segment(Point::new(3., 0.2), 1.).unwrap().unwrap();
        assert_eq!(hit.0, id(0));
        assert!((hit.1 - 0.3).abs() < 1e-7);
        m.set_segment_curve(id(0), false).unwrap();
        assert!(matches!(m.segment(id(0)).unwrap(), kurbo::PathSeg::Line(_)));
        assert_eq!(m.segment(id(1)).unwrap(), neighbor);
        assert!(m.nearest_segment(Point::new(f64::NAN, 0.), 1.).is_err());
        assert!(m.nearest_segment(Point::ZERO, 0.).is_err());
    }
}

#[cfg(test)]
mod workbench_budget_tests {
    use super::*;
    #[test]
    fn draft_growth_at_limit_is_rejected_before_mutation() {
        let mut model = NodeModel {
            subpaths: vec![Subpath {
                nodes: (0..MAX_NODES)
                    .map(|i| corner(Point::new(i as f64, 0.)))
                    .collect(),
                closed: false,
            }],
        };
        let original = model.clone();
        let id = NodeId {
            subpath: 0,
            index: 1,
        };
        assert_eq!(model.insert_on_segment(id, 0.5), Err(NodeError::TooComplex));
        assert_eq!(model, original);
        assert_eq!(model.split_at(id), Err(NodeError::TooComplex));
        assert_eq!(model, original);
    }
    #[test]
    fn picking_control_hull_never_hides_a_curve_bulge() {
        use kurbo::{ParamCurve, ParamCurveNearest};
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.curve_to((0., 50.), (50., 50.), (50., 0.));
        let m = NodeModel::from_path(&p).unwrap();
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        let segment = m.segment(id).unwrap();
        for i in 1..100 {
            let point = segment.eval(i as f64 / 100.) + Vec2::new(0.01, 0.01);
            let expected = segment.nearest(point, 1e-9);
            let actual = m.nearest_segment(point, 0.1).unwrap().unwrap();
            assert_eq!(actual.0, id);
            assert!((actual.1 - expected.t).abs() < 1e-12);
        }
    }
    #[test]
    fn source_picking_includes_every_exact_radius_boundary_without_expanding_tolerance() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((20., 0.));
        let model = NodeModel::from_path(&p).unwrap();
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        for (point, t) in [
            (Point::new(5., 0.25), 0.25),
            (Point::new(5., -0.25), 0.25),
            (Point::new(20.25, 0.), 1.),
            (Point::new(-0.25, 0.), 0.),
        ] {
            assert_eq!(
                model.nearest_segment(point, 0.25).unwrap(),
                Some((id, t)),
                "the geometric radius includes its boundary: {point:?}"
            );
        }
        assert_eq!(
            model.nearest_segment(Point::new(5., 0.2501), 0.25).unwrap(),
            None
        );
    }
    #[test]
    fn large_path_picking_workload_remains_source_based() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        for i in 1..100_000 {
            let x = i as f64;
            p.curve_to((x - 0.7, 1.), (x - 0.3, 1.), (x, 0.));
        }
        let m = NodeModel::from_path(&p).unwrap();
        let start = std::time::Instant::now();
        let hit = m
            .nearest_segment(Point::new(50_000.5, 0.75), 0.1)
            .unwrap()
            .unwrap();
        assert_eq!(hit.0.index, 50_000);
        eprintln!(
            "100k source nodes, bounded hull-filtered picking: {:?}",
            start.elapsed()
        );
    }
}
