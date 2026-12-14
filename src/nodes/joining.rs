//! Exact endpoint assembly; explicit merging never guesses a geometric tolerance.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Bridge,
    First,
    Midpoint,
    Second,
}
impl Method {
    fn reversed(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
            other => other,
        }
    }
    fn position(self, a: Point, b: Point) -> Point {
        match self {
            Self::First | Self::Bridge => a,
            Self::Second => b,
            Self::Midpoint => Point::new(midpoint(a.x, b.x), midpoint(a.y, b.y)),
        }
    }
}
fn midpoint(a: f64, b: f64) -> f64 {
    if a.is_sign_negative() == b.is_sign_negative() {
        a + (b - a) / 2.
    } else {
        a / 2. + b / 2.
    }
}
pub(super) fn translated(node: &Node, position: Point) -> Result<Node, NodeError> {
    finite(position)?;
    let mut result = node.clone();
    if position != node.anchor {
        let delta = position - node.anchor;
        if !delta.is_finite() {
            return Err(NodeError::NonFinite);
        }
        result.anchor = position;
        result.incoming = result.incoming.map(|p| p + delta);
        result.outgoing = result.outgoing.map(|p| p + delta);
    }
    for p in [result.incoming, result.outgoing].into_iter().flatten() {
        finite(p)?;
    }
    Ok(result)
}
fn junction(left: &Node, right: &Node, method: Method) -> Result<Node, NodeError> {
    let position = method.position(left.anchor, right.anchor);
    let mut a = translated(left, position)?;
    let b = translated(right, position)?;
    a.outgoing = b.outgoing;
    a.kind = NodeKind::Corner;
    Ok(a)
}
impl NodeModel {
    pub(crate) fn combined(&self, other: &Self) -> Result<Self, NodeError> {
        self.validate()?;
        other.validate()?;
        let added = other.subpaths.iter().map(|p| p.nodes.len()).sum();
        self.admit_growth(added)?;
        let mut model = self.clone();
        model.subpaths.extend(other.subpaths.iter().cloned());
        Ok(model)
    }
    pub fn close_with(&mut self, subpath: usize, method: Method) -> Result<(), NodeError> {
        let n = self
            .subpaths
            .get(subpath)
            .ok_or(NodeError::InvalidNode)?
            .nodes
            .len();
        self.join_with(
            NodeId { subpath, index: 0 },
            NodeId {
                subpath,
                index: n - 1,
            },
            method,
        )
    }
    pub fn join_with(
        &mut self,
        first: NodeId,
        second: NodeId,
        method: Method,
    ) -> Result<(), NodeError> {
        if first == second {
            return Err(NodeError::SameEndpoint);
        }
        let first_path = self.subpath_endpoint(first)?;
        self.subpath_endpoint(second)?;
        let mut candidate = self.clone();
        if first.subpath == second.subpath {
            let mut path = first_path;
            let n = path.nodes.len();
            let method = if first.index == 0 {
                method
            } else {
                method.reversed()
            };
            let merge =
                method != Method::Bridge || path.nodes[0].anchor == path.nodes[n - 1].anchor;
            if n - usize::from(merge) < 3 {
                return Err(NodeError::InsufficientNodes);
            }
            if merge {
                // Natural contour order keeps winding: last contributes incoming, first outgoing.
                let first_node = translated(
                    &path.nodes[0],
                    method.position(path.nodes[0].anchor, path.nodes[n - 1].anchor),
                )?;
                let last_node = translated(&path.nodes[n - 1], first_node.anchor)?;
                let mut seam = first_node;
                seam.incoming = last_node.incoming;
                seam.kind = if method == Method::Bridge {
                    path.nodes[0].kind
                } else {
                    NodeKind::Corner
                };
                path.nodes[0] = seam;
                path.nodes.pop();
            } else {
                path.nodes[0].incoming = None;
                path.nodes[n - 1].outgoing = None;
            }
            path.closed = true;
            candidate.subpaths[first.subpath] = path;
        } else {
            let mut left = self.oriented_for_end(first)?;
            let mut right = self.oriented_for_start(second)?;
            let end = left.nodes.len() - 1;
            if method != Method::Bridge || left.nodes[end].anchor == right.nodes[0].anchor {
                left.nodes[end] = junction(&left.nodes[end], &right.nodes[0], method)?;
                right.nodes.remove(0);
            } else {
                left.nodes[end].outgoing = None;
                right.nodes[0].incoming = None;
            }
            left.nodes.extend(right.nodes);
            candidate.subpaths[first.subpath.min(second.subpath)] = left;
            candidate.subpaths.remove(first.subpath.max(second.subpath));
        }
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(subpath: usize, index: usize) -> NodeId {
        NodeId { subpath, index }
    }
    fn curves() -> NodeModel {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.curve_to((3., -4.), (7., 4.), (10., 0.));
        p.move_to((20., 0.));
        p.curve_to((23., 5.), (27., -3.), (30., 0.));
        NodeModel::from_path(&p).unwrap()
    }
    #[test]
    fn bridge_all_orientation_pairs_preserves_both_exact_cubics_and_only_adds_one_line() {
        for a in 0..2 {
            for b in 0..2 {
                let mut m = curves();
                let before = m.clone();
                let left = match before.segment(id(0, 0)).unwrap() {
                    kurbo::PathSeg::Cubic(c) => c,
                    _ => unreachable!(),
                };
                let right = match before.segment(id(1, 0)).unwrap() {
                    kurbo::PathSeg::Cubic(c) => c,
                    _ => unreachable!(),
                };
                let start = before.node(id(0, a)).unwrap().anchor;
                let end = before.node(id(1, b)).unwrap().anchor;
                m.join_with(id(0, a), id(1, b), Method::Bridge).unwrap();
                let path = m.to_path().unwrap();
                let segments: Vec<_> = path.segments().collect();
                assert_eq!(segments.len(), 3);
                assert_eq!(
                    segments[1],
                    kurbo::PathSeg::Line(kurbo::Line::new(start, end))
                );
                for step in 0..=40 {
                    let t = f64::from(step) / 40.;
                    assert!(
                        segments[0]
                            .eval(t)
                            .distance(left.eval(if a == 1 { t } else { 1. - t }))
                            < 1e-12
                    );
                    assert!(
                        segments[2]
                            .eval(t)
                            .distance(right.eval(if b == 0 { t } else { 1. - t }))
                            < 1e-12
                    );
                }
            }
        }
    }
    #[test]
    fn chosen_merge_positions_translate_only_adjacent_controls_and_keep_other_source_records() {
        for (method, position) in [
            (Method::First, Point::new(10., 0.)),
            (Method::Midpoint, Point::new(15., 0.)),
            (Method::Second, Point::new(20., 0.)),
        ] {
            let mut m = curves();
            let original = m.clone();
            m.join_with(id(0, 1), id(1, 0), method).unwrap();
            let p = &m.subpaths()[0];
            assert_eq!(p.nodes.len(), 3);
            let seam = &p.nodes[1];
            assert_eq!(seam.anchor, position);
            assert_eq!(seam.kind, NodeKind::Corner);
            assert_eq!(
                seam.incoming,
                Some(Point::new(7., 4.) + (position - Point::new(10., 0.)))
            );
            assert_eq!(
                seam.outgoing,
                Some(Point::new(23., 5.) + (position - Point::new(20., 0.)))
            );
            assert_eq!(p.nodes[0], original.subpaths()[0].nodes[0]);
            assert_eq!(p.nodes[2], original.subpaths()[1].nodes[1]);
        }
    }
    #[test]
    fn closure_uses_natural_winding_and_finite_atomic_cardinality() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.curve_to((3., -4.), (7., 4.), (10., 0.));
        p.line_to((10., 10.));
        p.curve_to((7., 12.), (3., 9.), (0., 10.));
        let before = NodeModel::from_path(&p).unwrap();
        let mut m = before.clone();
        m.close_with(0, Method::Midpoint).unwrap();
        let n = &m.subpaths()[0].nodes[0];
        assert_eq!(n.anchor, Point::new(0., 5.));
        assert_eq!(n.incoming, Some(Point::new(3., 4.)));
        assert_eq!(n.outgoing, Some(Point::new(3., 1.)));
        assert!(m.subpaths()[0].closed);
        assert_eq!(m.subpaths()[0].nodes.len(), 3);
        let mut reverse = before.clone();
        reverse
            .join_with(id(0, 3), id(0, 0), Method::First)
            .unwrap();
        assert_eq!(reverse.node(id(0, 0)).unwrap().anchor, Point::new(0., 10.));
        let mut short = curves();
        let snapshot = short.clone();
        assert!(short.close_with(0, Method::Bridge).is_err());
        assert_eq!(short, snapshot);
        assert!(short
            .join_with(id(0, 99), id(1, 0), Method::Midpoint)
            .is_err());
        assert_eq!(short, snapshot);
        let mut huge = curves();
        huge.node_mut(id(0, 1)).unwrap().anchor = Point::new(-1e308, 0.);
        huge.node_mut(id(1, 0)).unwrap().anchor = Point::new(1e308, 0.);
        let snapshot = huge.clone();
        assert!(huge.join_with(id(0, 1), id(1, 0), Method::Second).is_err());
        assert_eq!(huge, snapshot);
    }
}
