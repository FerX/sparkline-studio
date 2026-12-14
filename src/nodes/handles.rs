//! Connected-side handle operations with atomic finite candidates.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    tag = "action",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Operation {
    Add(HandleSide),
    Retract(HandleSide),
    Coupling(NodeKind),
}

impl NodeModel {
    fn neighbor(&self, id: NodeId, side: HandleSide) -> Result<Point, NodeError> {
        self.node(id)?;
        let path = &self.subpaths[id.subpath];
        let n = path.nodes.len();
        let index = match side {
            HandleSide::Incoming if id.index > 0 => id.index - 1,
            HandleSide::Incoming if path.closed => n - 1,
            HandleSide::Outgoing if id.index + 1 < n => id.index + 1,
            HandleSide::Outgoing if path.closed => 0,
            _ => return Err(NodeError::InvalidParameter),
        };
        Ok(path.nodes[index].anchor)
    }

    pub fn has_connected_side(&self, id: NodeId, side: HandleSide) -> bool {
        self.neighbor(id, side).is_ok()
    }

    pub fn edit_handle(&mut self, id: NodeId, operation: Operation) -> Result<(), NodeError> {
        if let Operation::Coupling(kind) = operation {
            return self.set_kind(id, kind);
        }
        let side = match operation {
            Operation::Add(side) | Operation::Retract(side) => side,
            Operation::Coupling(_) => unreachable!(),
        };
        let neighbor = self.neighbor(id, side)?;
        let mut candidate = self.node(id)?.clone();
        let control = match side {
            HandleSide::Incoming => &mut candidate.incoming,
            HandleSide::Outgoing => &mut candidate.outgoing,
        };
        match operation {
            Operation::Add(_) if control.is_none() => {
                let delta = neighbor - candidate.anchor;
                if !delta.is_finite() || !delta.hypot().is_finite() {
                    return Err(NodeError::NonFinite);
                }
                if delta.hypot() <= f64::EPSILON {
                    return Err(NodeError::InvalidParameter);
                }
                *control = Some(candidate.anchor + delta / 3.);
                candidate.kind = NodeKind::Corner;
            }
            Operation::Retract(_) if control.is_some() => {
                *control = None;
                candidate.kind = NodeKind::Corner;
            }
            _ => return Ok(()),
        }
        validate_candidate(&candidate)?;
        *self.node_mut(id)? = candidate;
        Ok(())
    }

    pub fn set_kind(&mut self, id: NodeId, kind: NodeKind) -> Result<(), NodeError> {
        let mut candidate = self.node(id)?.clone();
        candidate.kind = kind;
        if kind == NodeKind::Corner {
            *self.node_mut(id)? = candidate;
            return Ok(());
        }
        let previous = self.neighbor(id, HandleSide::Incoming).ok();
        let next = self.neighbor(id, HandleSide::Outgoing).ok();
        let direction = candidate
            .outgoing
            .map(|p| p - candidate.anchor)
            .filter(|v| v.hypot() > f64::EPSILON)
            .or_else(|| {
                candidate
                    .incoming
                    .map(|p| candidate.anchor - p)
                    .filter(|v| v.hypot() > f64::EPSILON)
            })
            .or_else(|| {
                next.map(|p| p - candidate.anchor)
                    .filter(|v| v.hypot() > f64::EPSILON)
            })
            .or_else(|| {
                previous
                    .map(|p| candidate.anchor - p)
                    .filter(|v| v.hypot() > f64::EPSILON)
            })
            .ok_or(NodeError::InvalidParameter)?;
        let norm = direction.hypot();
        if !direction.is_finite() || !norm.is_finite() {
            return Err(NodeError::NonFinite);
        }
        let mut incoming = previous.map(|p| {
            candidate.incoming.map_or_else(
                || p.distance(candidate.anchor) / 3.,
                |p| p.distance(candidate.anchor),
            )
        });
        let mut outgoing = next.map(|p| {
            candidate.outgoing.map_or_else(
                || p.distance(candidate.anchor) / 3.,
                |p| p.distance(candidate.anchor),
            )
        });
        if kind == NodeKind::Symmetric {
            if let (Some(a), Some(b)) = (incoming, outgoing) {
                let length = a / 2. + b / 2.;
                incoming = Some(length);
                outgoing = Some(length);
            }
        }
        let unit = direction / norm;
        candidate.incoming = incoming.map(|length| candidate.anchor - unit * length);
        candidate.outgoing = outgoing.map(|length| candidate.anchor + unit * length);
        validate_candidate(&candidate)?;
        *self.node_mut(id)? = candidate;
        Ok(())
    }

    pub fn move_handle(
        &mut self,
        id: NodeId,
        side: HandleSide,
        position: Point,
    ) -> Result<(), NodeError> {
        self.neighbor(id, side)?;
        finite(position)?;
        let mut candidate = self.node(id)?.clone();
        let vector = position - candidate.anchor;
        let length = vector.hypot();
        if !vector.is_finite() || !length.is_finite() {
            return Err(NodeError::NonFinite);
        }
        if length <= f64::EPSILON {
            return Err(NodeError::InvalidParameter);
        }
        let opposite_side = match side {
            HandleSide::Incoming => HandleSide::Outgoing,
            HandleSide::Outgoing => HandleSide::Incoming,
        };
        let opposite = match side {
            HandleSide::Incoming => {
                candidate.incoming = Some(position);
                &mut candidate.outgoing
            }
            HandleSide::Outgoing => {
                candidate.outgoing = Some(position);
                &mut candidate.incoming
            }
        };
        if candidate.kind != NodeKind::Corner && self.has_connected_side(id, opposite_side) {
            let opposite_length = if candidate.kind == NodeKind::Symmetric {
                length
            } else {
                opposite.map_or(length, |p| p.distance(candidate.anchor))
            };
            *opposite = Some(candidate.anchor - (vector / length) * opposite_length);
        }
        validate_candidate(&candidate)?;
        *self.node_mut(id)? = candidate;
        Ok(())
    }
}

fn validate_candidate(node: &Node) -> Result<(), NodeError> {
    finite(node.anchor)?;
    for point in [node.incoming, node.outgoing].into_iter().flatten() {
        finite(point)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(index: usize) -> NodeId {
        NodeId { subpath: 0, index }
    }
    fn triangle() -> NodeModel {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((30., 0.));
        path.line_to((30., 30.));
        path.close_path();
        NodeModel::from_path(&path).unwrap()
    }
    #[test]
    fn adding_one_side_keeps_line_locus_and_retraction_preserves_peer_controls() {
        let mut model = triangle();
        let original = model.clone();
        model
            .edit_handle(id(0), Operation::Add(HandleSide::Outgoing))
            .unwrap();
        let node = model.node(id(0)).unwrap();
        assert_eq!(node.outgoing, Some(Point::new(10., 0.)));
        assert!(node.incoming.is_none());
        assert_eq!(
            &model.subpaths()[0].nodes[1..],
            &original.subpaths()[0].nodes[1..]
        );
        let segment = model.segment(id(0)).unwrap();
        for step in 0..=40 {
            let p = segment.eval(f64::from(step) / 40.);
            assert!(p.y.abs() < 1e-12 && p.x >= 0. && p.x <= 30.);
        }
        let after_add = model.clone();
        model
            .edit_handle(id(0), Operation::Add(HandleSide::Outgoing))
            .unwrap();
        assert_eq!(model, after_add);
        model
            .edit_handle(id(0), Operation::Add(HandleSide::Incoming))
            .unwrap();
        assert_eq!(
            model.node(id(0)).unwrap().incoming,
            Some(Point::new(10., 10.))
        );
        model
            .edit_handle(id(0), Operation::Retract(HandleSide::Incoming))
            .unwrap();
        assert_eq!(model, after_add);
        model
            .edit_handle(id(0), Operation::Retract(HandleSide::Outgoing))
            .unwrap();
        assert_eq!(model, original);
    }
    #[test]
    fn independent_policy_preserves_curves_and_linked_drag_obeys_real_opposite_lengths() {
        let mut model = triangle();
        model
            .move_handle(id(0), HandleSide::Incoming, Point::new(-6., 0.))
            .unwrap();
        model
            .move_handle(id(0), HandleSide::Outgoing, Point::new(3., 0.))
            .unwrap();
        model.set_kind(id(0), NodeKind::Smooth).unwrap();
        let path = model.to_path().unwrap();
        model
            .edit_handle(id(0), Operation::Coupling(NodeKind::Corner))
            .unwrap();
        assert_eq!(model.to_path().unwrap(), path);
        model
            .edit_handle(id(0), Operation::Coupling(NodeKind::Smooth))
            .unwrap();
        model
            .move_handle(id(0), HandleSide::Outgoing, Point::new(0., 9.))
            .unwrap();
        assert_eq!(
            model.node(id(0)).unwrap().incoming,
            Some(Point::new(0., -6.))
        );
        model
            .edit_handle(id(0), Operation::Coupling(NodeKind::Symmetric))
            .unwrap();
        assert_eq!(
            model.node(id(0)).unwrap().incoming,
            Some(Point::new(0., -7.5))
        );
        model
            .move_handle(id(0), HandleSide::Incoming, Point::new(-4., 0.))
            .unwrap();
        assert_eq!(
            model.node(id(0)).unwrap().outgoing,
            Some(Point::new(4., 0.))
        );
        model
            .edit_handle(id(0), Operation::Retract(HandleSide::Incoming))
            .unwrap();
        assert_eq!(model.node(id(0)).unwrap().kind, NodeKind::Corner);
        assert_eq!(
            model.node(id(0)).unwrap().outgoing,
            Some(Point::new(4., 0.))
        );
    }
    #[test]
    fn invalid_side_coincident_direction_and_arithmetic_refuse_without_partial_mutation() {
        let mut path = BezPath::new();
        path.move_to((1., 1.));
        path.line_to((1., 1.));
        let mut model = NodeModel::from_path(&path).unwrap();
        let before = model.clone();
        for operation in [
            Operation::Add(HandleSide::Incoming),
            Operation::Retract(HandleSide::Incoming),
            Operation::Add(HandleSide::Outgoing),
            Operation::Coupling(NodeKind::Smooth),
        ] {
            assert!(model.edit_handle(id(0), operation).is_err());
            assert_eq!(model, before);
        }
        assert!(model
            .edit_handle(id(5), Operation::Add(HandleSide::Outgoing))
            .is_err());
        assert_eq!(model, before);
        let mut huge = triangle();
        huge.node_mut(id(0)).unwrap().anchor = Point::new(-1e308, 0.);
        huge.node_mut(id(1)).unwrap().anchor = Point::new(1e308, 0.);
        let before = huge.clone();
        assert!(huge
            .edit_handle(id(0), Operation::Add(HandleSide::Outgoing))
            .is_err());
        assert_eq!(huge, before);
        assert!(huge.set_kind(id(0), NodeKind::Smooth).is_err());
        assert_eq!(huge, before);
    }
    #[test]
    fn zero_control_is_explicit_and_only_retraction_removes_it() {
        let mut model = triangle();
        model.node_mut(id(0)).unwrap().outgoing = Some(Point::ZERO);
        let before = model.clone();
        model
            .edit_handle(id(0), Operation::Add(HandleSide::Outgoing))
            .unwrap();
        assert_eq!(model, before);
        assert!(matches!(
            model.to_path().unwrap().elements()[1],
            PathEl::CurveTo(..)
        ));
        model
            .edit_handle(id(0), Operation::Retract(HandleSide::Outgoing))
            .unwrap();
        assert!(matches!(
            model.to_path().unwrap().elements()[1],
            PathEl::LineTo(..)
        ));
        let before = model.clone();
        model
            .edit_handle(id(0), Operation::Retract(HandleSide::Outgoing))
            .unwrap();
        assert_eq!(model, before);
    }
}
