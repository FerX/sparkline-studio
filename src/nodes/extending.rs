//! Atomic endpoint placement after a verified outward intersection.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
impl NodeModel {
    /// Straight source ends move their anchor. Curved ends retain all controls and
    /// gain a tangent-line endpoint; the caller owns the verified outward hit.
    pub fn extend_open_endpoint(
        &mut self,
        id: NodeId,
        point: Point,
        cancel: &AtomicBool,
    ) -> Result<NodeId, NodeError> {
        finite(point)?;
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        let path = self
            .subpaths
            .get(id.subpath)
            .ok_or(NodeError::InvalidNode)?;
        self.node(id)?;
        let start = id.index == 0;
        if path.closed || (!start && id.index + 1 != path.nodes.len()) {
            return Err(NodeError::EndpointRequired);
        }
        if self.node(id)?.anchor == point {
            return Ok(id);
        }
        let segment = NodeId {
            subpath: id.subpath,
            index: if start { 0 } else { id.index - 1 },
        };
        let linear = matches!(self.segment(segment)?, kurbo::PathSeg::Line(_));
        if !linear {
            self.admit_growth(1)?;
        }
        let mut candidate = self.clone();
        let result = if linear {
            candidate.move_anchor(id, point)?;
            id
        } else {
            let path = &mut candidate.subpaths[id.subpath];
            path.nodes[id.index].kind = NodeKind::Corner;
            if start {
                // The old open-side handle did not contribute to source geometry.
                // Do not activate it on the newly inserted straight segment.
                path.nodes[id.index].incoming = None;
                path.nodes.insert(0, corner(point));
                NodeId {
                    subpath: id.subpath,
                    index: 0,
                }
            } else {
                path.nodes[id.index].outgoing = None;
                path.nodes.push(corner(point));
                NodeId {
                    subpath: id.subpath,
                    index: path.nodes.len() - 1,
                }
            }
        };
        candidate.validate()?;
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        *self = candidate;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(index: usize) -> NodeId {
        NodeId { subpath: 0, index }
    }
    #[test]
    fn straight_end_moves_the_existing_anchor_without_an_extra_node() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((5., 0.));
        for (endpoint, target, other) in [
            (id(0), Point::new(-3., 0.), id(1)),
            (id(1), Point::new(8., 0.), id(0)),
        ] {
            let mut model = NodeModel::from_path(&path).unwrap();
            let unchanged = model.node(other).unwrap().clone();
            assert_eq!(
                model
                    .extend_open_endpoint(endpoint, target, &AtomicBool::new(false))
                    .unwrap(),
                endpoint
            );
            assert_eq!(model.subpaths()[0].nodes.len(), 2);
            assert_eq!(model.node(endpoint).unwrap().anchor, target);
            assert_eq!(model.node(other).unwrap(), &unchanged);
        }
    }
    #[test]
    fn curved_end_adds_only_a_line_and_keeps_original_curve_and_other_contours() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((1., 0.), (4., 0.), (5., 0.));
        path.move_to((20., 20.));
        path.line_to((25., 20.));
        let before = NodeModel::from_path(&path).unwrap();
        for (end, hit) in [(id(0), Point::new(-3., 0.)), (id(1), Point::new(8., 0.))] {
            let mut model = before.clone();
            let endpoint = model
                .extend_open_endpoint(end, hit, &AtomicBool::new(false))
                .unwrap();
            assert_eq!(model.node(endpoint).unwrap().anchor, hit);
            assert_eq!(model.subpaths()[0].nodes.len(), 3);
            assert_eq!(model.subpaths()[1], before.subpaths()[1]);
            let result = model.contour_path(0).unwrap();
            assert!(
                result.elements().contains(&path.elements()[1]),
                "Original cubic controls must survive verbatim"
            );
            let mut noop = before.clone();
            assert_eq!(
                noop.extend_open_endpoint(
                    end,
                    before.node(end).unwrap().anchor,
                    &AtomicBool::new(false)
                )
                .unwrap(),
                end
            );
            assert_eq!(noop, before);
        }
    }
    #[test]
    fn previously_unused_endpoint_handle_never_bends_the_new_tangent_line() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((1., 0.), (4., 0.), (5., 0.));
        for (end, target) in [(id(0), Point::new(-3., 0.)), (id(1), Point::new(8., 0.))] {
            let mut model = NodeModel::from_path(&path).unwrap();
            let node = model.node_mut(end).unwrap();
            if end.index == 0 {
                node.incoming = Some(Point::new(-1., 2.));
            } else {
                node.outgoing = Some(Point::new(6., 2.));
            }
            assert_eq!(model.to_path().unwrap(), path);
            model
                .extend_open_endpoint(end, target, &AtomicBool::new(false))
                .unwrap();
            let result = model.to_path().unwrap();
            let edges: Vec<_> = result.segments().collect();
            let added = if end.index == 0 { edges[0] } else { edges[1] };
            assert!(
                matches!(added, kurbo::PathSeg::Line(_)),
                "Extension must be a line: {added:?}"
            );
            assert!(result.elements().contains(&path.elements()[1]));
        }
    }
    #[test]
    fn invalid_middle_closed_nonfinite_and_cancelled_changes_are_atomic() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((5., 0.));
        path.line_to((10., 0.));
        let before = NodeModel::from_path(&path).unwrap();
        for (endpoint, target, cancelled) in [
            (id(1), Point::new(8., 0.), false),
            (id(9), Point::ZERO, false),
            (id(2), Point::new(f64::NAN, 0.), false),
            (id(2), Point::new(12., 0.), true),
        ] {
            let mut model = before.clone();
            assert!(model
                .extend_open_endpoint(endpoint, target, &AtomicBool::new(cancelled))
                .is_err());
            assert_eq!(model, before);
        }
        let mut closed = before;
        closed.close_subpath(0).unwrap();
        let original = closed.clone();
        assert!(closed
            .extend_open_endpoint(id(0), Point::new(-3., 0.), &AtomicBool::new(false))
            .is_err());
        assert_eq!(closed, original);
    }
}
