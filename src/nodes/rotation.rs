//! Rigid owner rotation using a straight source segment and its fixed first anchor.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
fn standard_angle(angle: f64) -> f64 {
    let value = (angle / std::f64::consts::FRAC_PI_4).round() * std::f64::consts::FRAC_PI_4;
    if value == 0. {
        0.
    } else {
        value
    }
}
impl NodeModel {
    pub fn aligned_to_standard_angle(
        &self,
        segment: NodeId,
        cancel: &AtomicBool,
    ) -> Result<(Self, Point, f64), NodeError> {
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        self.validate()?;
        let kurbo::PathSeg::Line(line) = self.segment(segment)? else {
            return Err(NodeError::InvalidSegment);
        };
        let vector = line.p1 - line.p0;
        let length = vector.hypot();
        if !vector.is_finite() || !length.is_finite() {
            return Err(NodeError::NonFinite);
        }
        if length == 0. {
            return Err(NodeError::InvalidSegment);
        }
        let angle = (-vector.y).atan2(vector.x);
        let target = standard_angle(angle);
        let delta = target - angle;
        if delta == 0. {
            return Ok((self.clone(), line.p0, target.to_degrees()));
        }
        let (sin, cos) = delta.sin_cos();
        let rotate = |p: Point| -> Result<Point, NodeError> {
            let v = p - line.p0;
            if !v.is_finite() {
                return Err(NodeError::NonFinite);
            }
            let point = Point::new(
                line.p0.x + cos * v.x + sin * v.y,
                line.p0.y - sin * v.x + cos * v.y,
            );
            finite(point)?;
            Ok(point)
        };
        let mut result = self.clone();
        for path in &mut result.subpaths {
            for node in &mut path.nodes {
                if cancel.load(Ordering::Acquire) {
                    return Err(NodeError::Cancelled);
                }
                node.anchor = rotate(node.anchor)?;
                node.incoming = node.incoming.map(rotate).transpose()?;
                node.outgoing = node.outgoing.map(rotate).transpose()?;
            }
        }
        result.validate()?;
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        Ok((result, line.p0, target.to_degrees()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::ParamCurve;
    fn id() -> NodeId {
        NodeId {
            subpath: 0,
            index: 0,
        }
    }
    fn points(model: &NodeModel) -> Vec<Point> {
        model
            .subpaths()
            .iter()
            .flat_map(|p| {
                p.nodes.iter().flat_map(|n| {
                    std::iter::once(n.anchor)
                        .chain(n.incoming)
                        .chain(n.outgoing)
                })
            })
            .collect()
    }
    #[test]
    fn exact_half_step_ties_round_away_from_zero() {
        let half = std::f64::consts::FRAC_PI_4 * 0.5;
        assert_eq!(standard_angle(half), std::f64::consts::FRAC_PI_4);
        assert_eq!(standard_angle(-half), -std::f64::consts::FRAC_PI_4);
        assert!(standard_angle(-half * 0.5).is_sign_positive());
    }
    #[test]
    fn all_standard_sectors_preserve_length_pivot_and_source_direction() {
        for (angle, expected) in [
            (-179., -180.),
            (-150., -135.),
            (-110., -90.),
            (-65., -45.),
            (-10., 0.),
            (12., 0.),
            (32., 45.),
            (70., 90.),
            (110., 90.),
            (150., 135.),
            (179., 180.),
        ] {
            let radians: f64 = angle * std::f64::consts::PI / 180.;
            let mut path = BezPath::new();
            path.move_to((100., 80.));
            path.line_to((100. + 50. * radians.cos(), 80. - 50. * radians.sin()));
            let original = NodeModel::from_path(&path).unwrap();
            let (rotated, pivot, degrees) = original
                .aligned_to_standard_angle(id(), &AtomicBool::new(false))
                .unwrap();
            assert!((degrees - expected).abs() < 1e-12);
            assert_eq!(pivot, Point::new(100., 80.));
            assert_eq!(rotated.node(id()).unwrap().anchor, pivot);
            let edge = rotated.segment(id()).unwrap();
            let delta = edge.end() - edge.start();
            assert!((delta.hypot() - 50.).abs() < 1e-12);
            assert!(
                (((-delta.y).atan2(delta.x).to_degrees() - expected + 180.).rem_euclid(360.)
                    - 180.)
                    .abs()
                    < 1e-12,
                "angle {angle}"
            );
            assert_eq!(original.to_path().unwrap(), path);
        }
    }
    #[test]
    fn rigid_rotation_keeps_compound_curves_node_intent_and_every_pairwise_distance() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((40., 10.));
        p.line_to((35., 30.));
        p.line_to((-5., 20.));
        p.close_path();
        p.move_to((10., 10.));
        p.curve_to((12., 14.), (18., 16.), (20., 10.));
        let mut before = NodeModel::from_path(&p).unwrap();
        before
            .set_coupling(
                NodeId {
                    subpath: 1,
                    index: 0,
                },
                NodeKind::Smooth,
            )
            .unwrap();
        let (after, _, _) = before
            .aligned_to_standard_angle(id(), &AtomicBool::new(false))
            .unwrap();
        let a = points(&before);
        let b = points(&after);
        assert_eq!(a.len(), b.len());
        for i in 0..a.len() {
            for j in 0..a.len() {
                assert!((a[i].distance(a[j]) - b[i].distance(b[j])).abs() < 1e-11);
            }
        }
        for (a, b) in before.subpaths().iter().zip(after.subpaths()) {
            assert_eq!(a.closed, b.closed);
            assert_eq!(a.nodes.len(), b.nodes.len());
            for (a, b) in a.nodes.iter().zip(&b.nodes) {
                assert_eq!(a.kind, b.kind);
                assert_eq!(a.incoming.is_some(), b.incoming.is_some());
                assert_eq!(a.outgoing.is_some(), b.outgoing.is_some());
            }
        }
        let area = |m: &NodeModel| {
            let n = &m.subpaths()[0].nodes;
            (0..n.len())
                .map(|i| {
                    let a = n[i].anchor;
                    let b = n[(i + 1) % n.len()].anchor;
                    a.x * b.y - a.y * b.x
                })
                .sum::<f64>()
                * 0.5
        };
        assert!((area(&before) - area(&after)).abs() < 1e-10);
        assert_eq!(
            after.to_path().unwrap().segments().count(),
            p.segments().count()
        );
    }
    #[test]
    fn aligned_noop_and_invalid_curve_degenerate_cancelled_or_overflow_sources_are_atomic() {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.line_to((10., 0.));
        let model = NodeModel::from_path(&p).unwrap();
        assert_eq!(
            model
                .aligned_to_standard_angle(id(), &AtomicBool::new(false))
                .unwrap()
                .0,
            model
        );
        assert!(model
            .aligned_to_standard_angle(id(), &AtomicBool::new(true))
            .is_err());
        assert!(model
            .aligned_to_standard_angle(
                NodeId {
                    subpath: 0,
                    index: usize::MAX
                },
                &AtomicBool::new(false)
            )
            .is_err());
        let mut curve = model.clone();
        curve.set_segment_curve(id(), true).unwrap();
        assert!(curve
            .aligned_to_standard_angle(id(), &AtomicBool::new(false))
            .is_err());
        let mut degenerate = model.clone();
        degenerate
            .move_anchor(
                NodeId {
                    subpath: 0,
                    index: 1,
                },
                Point::ZERO,
            )
            .unwrap();
        assert!(degenerate
            .aligned_to_standard_angle(id(), &AtomicBool::new(false))
            .is_err());
        let mut extreme = BezPath::new();
        extreme.move_to((0., 0.));
        extreme.line_to((1., 0.3));
        extreme.move_to((1.7e308, 1.7e308));
        extreme.line_to((1.6e308, 1.6e308));
        let huge = NodeModel::from_path(&extreme).unwrap();
        let before = huge.clone();
        assert!(huge
            .aligned_to_standard_angle(id(), &AtomicBool::new(false))
            .is_err());
        assert_eq!(huge, before);
        let mut invalid = model.clone();
        invalid.subpaths[0].nodes[1].anchor.x = f64::INFINITY;
        assert!(invalid
            .aligned_to_standard_angle(id(), &AtomicBool::new(false))
            .is_err());
    }
}
