//! Alternating-radius stars in an explicit affine source frame.
use super::*;

#[cfg(test)]
mod dual_tests;

pub(super) fn validate_settings(tips: u16, inner_ratio: f64) -> Result<(), DrawingError> {
    if !(3..=1024).contains(&tips)
        || !inner_ratio.is_finite()
        || inner_ratio <= 0.
        || inner_ratio >= 1.
    {
        return Err(DrawingError::InvalidSettings(
            "star requires 3–1024 tips and an inner radius ratio in (0, 1)",
        ));
    }
    Ok(())
}

pub(super) fn validate_dual_settings(
    pairs: u16,
    inner_ratio: f64,
    secondary_ratio: f64,
) -> Result<(), DrawingError> {
    if !(3..=512).contains(&pairs)
        || !inner_ratio.is_finite()
        || !secondary_ratio.is_finite()
        || inner_ratio <= 0.
        || inner_ratio >= secondary_ratio
        || secondary_ratio >= 1.
    {
        return Err(DrawingError::InvalidSettings(
            "dual star requires 3–512 pairs and 0 < inner radius < short-tip radius < 1",
        ));
    }
    Ok(())
}

pub(super) fn dual_proposal(
    points: &[Point],
    pairs: u16,
    inner_ratio: f64,
    secondary_ratio: f64,
) -> Result<DrawingProposal, DrawingError> {
    validate_dual_settings(pairs, inner_ratio, secondary_ratio)?;
    let basis = frame(points)?;
    let [center, outer, other] = basis;
    let (u, v) = (outer - center, other - center);
    let mut path = BezPath::new();
    let mut previous = outer;
    for index in 0..usize::from(pairs) * 4 {
        let angle = PI * index as f64 / (2. * f64::from(pairs));
        let radius = match index % 4 {
            0 => 1.,
            2 => secondary_ratio,
            _ => inner_ratio,
        };
        let point = validate_point(if index == 0 {
            outer
        } else {
            center + radius * (u * angle.cos() + v * angle.sin())
        })?;
        if index == 0 {
            path.move_to(point);
        } else {
            ensure_distinct(previous, point)?;
            path.line_to(point);
        }
        previous = point;
    }
    ensure_distinct(previous, outer)?;
    path.close_path();
    Ok(DrawingProposal {
        path,
        closed: true,
        max_curve_error_mm: 0.,
        source_points: point_data(&basis),
        source_handles: vec![],
    })
}

fn frame(points: &[Point]) -> Result<[Point; 3], DrawingError> {
    require_points(points, 2)?;
    if points.len() > 3 {
        return Err(DrawingError::InvalidSettings(
            "star source has extra frame points",
        ));
    }
    let center = validate_point(points[0])?;
    let outer = validate_point(points[1])?;
    let u = outer - center;
    let other = validate_point(
        points
            .get(2)
            .copied()
            .unwrap_or(center + Vec2::new(-u.y, u.x)),
    )?;
    let v = other - center;
    let a = u.hypot();
    let b = v.hypot();
    if !a.is_finite() || !b.is_finite() {
        return Err(DrawingError::NonFinitePoint);
    }
    if a <= MIN_DISTANCE_MM || b <= MIN_DISTANCE_MM {
        return Err(DrawingError::CoincidentPoint);
    }
    let determinant = (u / a).cross(v / b);
    if !determinant.is_finite() || determinant == 0. {
        return Err(DrawingError::InvalidSettings(
            "star source axes must be noncollinear",
        ));
    }
    Ok([center, outer, other])
}

pub(super) fn validate_source(points: &[[f64; 2]]) -> Result<(), DrawingError> {
    if points.len() != 3 {
        return Err(DrawingError::InvalidSettings(
            "saved star source requires three frame points",
        ));
    }
    frame(
        &points
            .iter()
            .map(|p| Point::new(p[0], p[1]))
            .collect::<Vec<_>>(),
    )
    .map(|_| ())
}

pub(super) fn proposal(
    points: &[Point],
    tips: u16,
    inner_ratio: f64,
) -> Result<DrawingProposal, DrawingError> {
    validate_settings(tips, inner_ratio)?;
    let basis = frame(points)?;
    let [center, outer, other] = basis;
    let (u, v) = (outer - center, other - center);
    let mut path = BezPath::new();
    let mut previous = outer;
    for index in 0..usize::from(tips) * 2 {
        let angle = PI * index as f64 / f64::from(tips);
        let radius = if index % 2 == 0 { 1. } else { inner_ratio };
        let point = validate_point(if index == 0 {
            outer
        } else {
            center + radius * (u * angle.cos() + v * angle.sin())
        })?;
        if index == 0 {
            path.move_to(point);
        } else {
            ensure_distinct(previous, point)?;
            path.line_to(point);
        }
        previous = point;
    }
    ensure_distinct(previous, outer)?;
    path.close_path();
    Ok(DrawingProposal {
        path,
        closed: true,
        max_curve_error_mm: 0.,
        source_points: point_data(&basis),
        source_handles: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::PathEl;
    #[test]
    fn independent_tip_radii_and_shoelace_area_match_closed_straight_contour() {
        for tips in [3, 5, 12, 1024] {
            for ratio in [0.05, 0.5, 0.95] {
                let result =
                    proposal(&[Point::new(7., 9.), Point::new(17., 9.)], tips, ratio).unwrap();
                let vertices = result
                    .path
                    .elements()
                    .iter()
                    .filter_map(|e| match e {
                        PathEl::MoveTo(p) | PathEl::LineTo(p) => Some(*p),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(vertices.len(), usize::from(tips) * 2);
                assert_eq!(result.path.elements().last(), Some(&PathEl::ClosePath));
                assert_eq!(result.source_points, vec![[7., 9.], [17., 9.], [7., 19.]]);
                let mut twice_area = 0.;
                for (i, p) in vertices.iter().enumerate() {
                    let q = vertices[(i + 1) % vertices.len()];
                    twice_area += (p.x - 7.) * (q.y - 9.) - (q.x - 7.) * (p.y - 9.);
                    let expected = if i % 2 == 0 { 10. } else { 10. * ratio };
                    assert!((p.distance(Point::new(7., 9.)) - expected).abs() < 1e-12);
                }
                let expected = f64::from(tips) * 100. * ratio * (PI / f64::from(tips)).sin();
                assert!((twice_area / 2. - expected).abs() < 1e-10);
                assert_eq!(result.max_curve_error_mm, 0.);
            }
        }
    }
    #[test]
    fn retained_frame_regeneration_commutes_with_shear_reflection_and_translation() {
        let original = proposal(&[Point::new(7., 9.), Point::new(17., 9.)], 7, 0.37).unwrap();
        for matrix in [
            [2., 0.5, 0.7, 3., 50., -70.],
            [-2., 0.5, 0.7, 3., 50., -70.],
        ] {
            let map = |p: Point| {
                Point::new(
                    matrix[0] * p.x + matrix[2] * p.y + matrix[4],
                    matrix[1] * p.x + matrix[3] * p.y + matrix[5],
                )
            };
            let points = original
                .source_points
                .iter()
                .map(|p| map(Point::new(p[0], p[1])))
                .collect::<Vec<_>>();
            let mapped = proposal(&points, 7, 0.37).unwrap();
            for (a, b) in original.path.elements().iter().zip(mapped.path.elements()) {
                match (a, b) {
                    (
                        PathEl::MoveTo(p) | PathEl::LineTo(p),
                        PathEl::MoveTo(q) | PathEl::LineTo(q),
                    ) => assert!(map(*p).distance(*q) < 1e-11),
                    _ => assert_eq!(*a, PathEl::ClosePath),
                }
            }
        }
    }
    #[test]
    fn invalid_degenerate_and_overflow_sources_fail_without_a_partial_proposal() {
        let valid = [Point::ZERO, Point::new(10., 0.)];
        for (tips, ratio) in [
            (0, 0.5),
            (2, 0.5),
            (1025, 0.5),
            (5, 0.),
            (5, 1.),
            (5, f64::NAN),
            (5, f64::INFINITY),
        ] {
            assert!(proposal(&valid, tips, ratio).is_err());
        }
        for points in [
            vec![Point::ZERO, Point::ZERO],
            vec![Point::ZERO, Point::new(10., 0.), Point::new(20., 0.)],
            vec![Point::new(f64::MAX, 0.), Point::new(-f64::MAX, 0.)],
            vec![Point::ZERO, Point::new(f64::NAN, 1.)],
            vec![
                Point::ZERO,
                Point::new(10., 0.),
                Point::new(0., 10.),
                Point::new(2., 3.),
            ],
        ] {
            assert!(proposal(&points, 5, 0.5).is_err());
        }
        assert!(validate_source(&[[0., 0.], [10., 0.]]).is_err());
    }
    #[test]
    fn saved_star_session_ignores_hover_and_parameter_rejection_preserves_frame() {
        let kind = DrawingKind::Star {
            tips: 5,
            inner_ratio: 0.5,
        };
        let source = DrawingSource {
            kind,
            points: vec![[20., 20.], [30., 20.], [20., 30.]],
            handles: vec![],
            closed: true,
        };
        let mut session = DrawingSession::from_source(&source, 123).unwrap();
        let before = session.preview().unwrap().unwrap();
        session
            .handle(DrawingEvent::PointerMove {
                world: Point::new(70., 90.),
                modifiers: DrawingModifiers::default(),
            })
            .unwrap();
        assert_eq!(session.preview().unwrap().unwrap().path, before.path);
        assert!(session
            .set_kind_preserving_source(DrawingKind::Star {
                tips: 5,
                inner_ratio: 0.
            })
            .is_err());
        assert_eq!(session.kind(), kind);
        assert_eq!(session.source_points(), source.points);
        session
            .set_kind_preserving_source(DrawingKind::Star {
                tips: 12,
                inner_ratio: 0.25,
            })
            .unwrap();
        assert_eq!(session.source_points(), source.points);
        assert_eq!(session.replace_object_id(), Some(123));
        assert!(session
            .handle(DrawingEvent::Click {
                world: Point::new(70., 90.),
                modifiers: DrawingModifiers::default()
            })
            .is_err());
        assert_eq!(session.source_points(), source.points);
        assert!(evaluate_source(&source, &std::sync::atomic::AtomicBool::new(true)).is_err());
    }
    #[test]
    fn persistent_star_rejects_open_flag_before_document_admission() {
        let source = DrawingSource {
            kind: DrawingKind::Star {
                tips: 5,
                inner_ratio: 0.5,
            },
            points: vec![[20., 20.], [30., 20.], [20., 30.]],
            handles: vec![],
            closed: false,
        };
        assert!(
            source.validate().is_err(),
            "a parametric star is always a closed contour"
        );
    }
}
