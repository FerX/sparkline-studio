//! Exact picked-point cubic molding without changing anchors or neighboring edges.
use super::*;
use kurbo::{CubicBez, ParamCurve, PathSeg};

impl NodeModel {
    /// Mold the segment through `target` at its original picked parameter.
    /// Candidate controls are validated together before either endpoint changes.
    pub fn mold_segment(&mut self, start: NodeId, t: f64, target: Point) -> Result<(), NodeError> {
        finite(target)?;
        if !t.is_finite() || !(1e-6..=1.0 - 1e-6).contains(&t) {
            return Err(NodeError::InvalidParameter);
        }
        let segment = self.segment(start)?;
        let delta = target - segment.eval(t);
        if !delta.is_finite() {
            return Err(NodeError::NonFinite);
        }
        if delta == kurbo::Vec2::ZERO {
            return Ok(());
        }
        let cubic = match segment {
            PathSeg::Line(line) => CubicBez::new(
                line.p0,
                line.p0.lerp(line.p1, 1. / 3.),
                line.p0.lerp(line.p1, 2. / 3.),
                line.p1,
            ),
            PathSeg::Cubic(cubic) => cubic,
            PathSeg::Quad(_) => unreachable!("NodeModel promotes quadratic source to cubic"),
        };
        let a = 3. * t * (1. - t).powi(2);
        let b = 3. * t * t * (1. - t);
        let denominator = a * a + b * b;
        let control_a = cubic.p1 + delta * (a / denominator);
        let control_b = cubic.p2 + delta * (b / denominator);
        finite(control_a)?;
        finite(control_b)?;
        if !(control_a - cubic.p0).is_finite() || !(control_b - cubic.p3).is_finite() {
            return Err(NodeError::NonFinite);
        }
        let path = &mut self.subpaths[start.subpath];
        let end = (start.index + 1) % path.nodes.len();
        path.nodes[start.index].outgoing = Some(control_a);
        path.nodes[end].incoming = Some(control_b);
        for index in [start.index, end] {
            let n = &mut path.nodes[index];
            n.kind = infer_kind(n.anchor, n.incoming, n.outgoing);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Affine, Vec2};

    fn id(index: usize) -> NodeId {
        NodeId { subpath: 0, index }
    }
    fn curve() -> NodeModel {
        let mut p = BezPath::new();
        p.move_to((0., 0.));
        p.curve_to((10., 20.), (20., -10.), (30., 0.));
        p.curve_to((40., 10.), (50., 20.), (60., 0.));
        NodeModel::from_path(&p).unwrap()
    }
    // Independent Bernstein evaluation avoids using the production solve/evaluator.
    fn bernstein(model: &NodeModel, start: NodeId, t: f64) -> Point {
        let path = &model.subpaths()[start.subpath];
        let a = &path.nodes[start.index];
        let b = &path.nodes[(start.index + 1) % path.nodes.len()];
        let controls = [
            a.anchor,
            a.outgoing.unwrap_or(a.anchor),
            b.incoming.unwrap_or(b.anchor),
            b.anchor,
        ];
        let u = 1. - t;
        let weights = [u.powi(3), 3. * t * u * u, 3. * t * t * u, t.powi(3)];
        Point::new(
            controls.iter().zip(weights).map(|(p, w)| p.x * w).sum(),
            controls.iter().zip(weights).map(|(p, w)| p.y * w).sum(),
        )
    }

    #[test]
    fn picked_point_is_exact_across_parameters_and_neighbors_are_unchanged() {
        let original = curve();
        for t in [1e-6, 0.01, 0.17, 0.5, 0.83, 0.99, 1. - 1e-6] {
            let mut model = original.clone();
            let target = bernstein(&original, id(0), t) + Vec2::new(7., -13.);
            model.mold_segment(id(0), t, target).unwrap();
            assert!(bernstein(&model, id(0), t).distance(target) < 1e-8);
            for i in 0..3 {
                assert_eq!(
                    model.node(id(i)).unwrap().anchor,
                    original.node(id(i)).unwrap().anchor
                );
            }
            assert_eq!(model.segment(id(1)), original.segment(id(1)));
            assert_eq!(
                model.node(id(0)).unwrap().incoming,
                original.node(id(0)).unwrap().incoming
            );
        }
    }

    #[test]
    fn control_solution_has_minimum_squared_displacement() {
        let original = curve();
        let mut model = original.clone();
        let t = 0.27;
        let d = Vec2::new(11., -4.);
        model
            .mold_segment(id(0), t, bernstein(&original, id(0), t) + d)
            .unwrap();
        let da = model.node(id(0)).unwrap().outgoing.unwrap()
            - original.node(id(0)).unwrap().outgoing.unwrap();
        let db = model.node(id(1)).unwrap().incoming.unwrap()
            - original.node(id(1)).unwrap().incoming.unwrap();
        let a = 3. * t * (1. - t).powi(2);
        let b = 3. * t * t * (1. - t);
        let energy = da.hypot2() + db.hypot2();
        for perturbation in [Vec2::new(1., 0.), Vec2::new(-2., 7.), Vec2::new(0., -5.)] {
            let alternative_a = da + perturbation * b;
            let alternative_b = db - perturbation * a;
            assert!((alternative_a * a + alternative_b * b - d).hypot() < 1e-12);
            assert!(alternative_a.hypot2() + alternative_b.hypot2() > energy);
        }
    }

    #[test]
    fn line_noop_retains_source_and_real_drag_promotes_exactly() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((30., 0.));
        let original = NodeModel::from_path(&path).unwrap();
        let mut model = original.clone();
        model
            .mold_segment(id(0), 0.25, Point::new(7.5, 0.))
            .unwrap();
        assert_eq!(model, original);
        model
            .mold_segment(id(0), 0.25, Point::new(7.5, 8.))
            .unwrap();
        assert!(bernstein(&model, id(0), 0.25).distance(Point::new(7.5, 8.)) < 1e-12);
        assert_eq!(model.subpaths()[0].nodes.len(), 2);
    }

    #[test]
    fn closed_seam_and_missing_cubic_control_keep_unrelated_data() {
        let mut original = curve();
        original.close_subpath(0).unwrap();
        let mut model = original.clone();
        let target = model.segment(id(2)).unwrap().eval(0.6) + Vec2::new(3., 9.);
        model.mold_segment(id(2), 0.6, target).unwrap();
        assert!(bernstein(&model, id(2), 0.6).distance(target) < 1e-12);
        assert!(model.subpaths()[0].closed);
        assert_eq!(model.segment(id(0)), original.segment(id(0)));
        assert_eq!(model.segment(id(1)), original.segment(id(1)));
        model.subpaths[0].nodes[0].outgoing = None;
        let target = bernstein(&model, id(0), 0.4) + Vec2::new(-5., 2.);
        model.mold_segment(id(0), 0.4, target).unwrap();
        assert!(bernstein(&model, id(0), 0.4).distance(target) < 1e-12);
    }

    #[test]
    fn molding_commutes_with_reflected_sheared_affine_transform() {
        let original = curve();
        let transform = Affine::new([2., 0.3, 0.6, -1.5, 80., 70.]);
        let mut transformed =
            NodeModel::from_path(&(transform * original.to_path().unwrap())).unwrap();
        let target = Point::new(11., 29.);
        let mut local = original;
        local.mold_segment(id(0), 0.37, target).unwrap();
        transformed
            .mold_segment(id(0), 0.37, transform * target)
            .unwrap();
        for t in [0., 0.13, 0.37, 0.8, 1.] {
            assert!(
                (transform * bernstein(&local, id(0), t)).distance(bernstein(
                    &transformed,
                    id(0),
                    t
                )) < 1e-10
            );
        }
    }

    #[test]
    fn invalid_parameters_targets_segments_and_overflow_are_atomic() {
        let original = curve();
        for (start, t, target) in [
            (id(0), 0., Point::ZERO),
            (id(0), 1., Point::ZERO),
            (id(0), 1e-8, Point::ZERO),
            (id(0), f64::NAN, Point::ZERO),
            (id(9), 0.5, Point::ZERO),
            (id(2), 0.5, Point::ZERO),
            (id(0), 0.5, Point::new(f64::NAN, 1.)),
            (id(0), 1e-6, Point::new(f64::MAX, f64::MAX)),
        ] {
            let mut model = original.clone();
            assert!(model.mold_segment(start, t, target).is_err());
            assert_eq!(model, original);
        }
    }
}
