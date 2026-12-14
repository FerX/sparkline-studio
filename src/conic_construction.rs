//! Bounded f64 constructions retaining native analytic ellipse geometry.
use crate::{
    geometry::{PrimitiveFrame, PrimitiveKind},
    placement::AffinePlacement,
};
use kurbo::Point;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    CircleThreePoints,
    EllipseCenterAxes,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NonFinite,
    Coincident,
    Collinear,
    DegenerateAxis,
    UnsupportedRange,
}
pub(crate) fn evaluate(mode: Mode, points: [Point; 3]) -> Result<PrimitiveFrame, Error> {
    if points.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
        return Err(Error::NonFinite);
    }
    let [a, b, c] = points;
    let frame = match mode {
        Mode::CircleThreePoints => {
            let u = b - a;
            let v = c - a;
            let scale = u.hypot().max(v.hypot());
            if a.distance(b) <= 1e-9 || a.distance(c) <= 1e-9 || b.distance(c) <= 1e-9 {
                return Err(Error::Coincident);
            }
            if !scale.is_finite() {
                return Err(Error::UnsupportedRange);
            }
            let u = u / scale;
            let v = v / scale;
            let (local, radius) = crate::drawing::circumcircle(
                Point::ZERO,
                Point::new(u.x, u.y),
                Point::new(v.x, v.y),
            )
            .map_err(|_| Error::Collinear)?;
            let center = a + local.to_vec2() * scale;
            let radius = radius * scale;
            PrimitiveFrame::axis_aligned(
                PrimitiveKind::Ellipse,
                [center.x - radius, center.y - radius],
                [2. * radius; 2],
            )
        }
        Mode::EllipseCenterAxes => {
            let axis = b - a;
            let length = axis.hypot();
            if length <= 1e-9 {
                return Err(Error::Coincident);
            }
            if !length.is_finite() {
                return Err(Error::UnsupportedRange);
            }
            let direction = axis / length;
            let width = (c - a).cross(direction).abs();
            if width <= 1e-9 {
                return Err(Error::DegenerateAxis);
            }
            let placement = AffinePlacement::new([
                direction.x,
                direction.y,
                -direction.y,
                direction.x,
                a.x,
                a.y,
            ])
            .map_err(|_| Error::UnsupportedRange)?;
            PrimitiveFrame {
                kind: PrimitiveKind::Ellipse,
                origin: [-length, -width],
                size: [2. * length, 2. * width],
                placement,
            }
        }
    };
    if frame
        .origin
        .iter()
        .chain(frame.size.iter())
        .any(|v| !v.is_finite())
        || frame.size.iter().any(|v| *v <= 0.)
    {
        return Err(Error::UnsupportedRange);
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translated_small_circles_keep_independently_known_center_and_radius() {
        for translation in [0., 1_000_000., -1_000_000.] {
            let center = Point::new(translation + 10., translation + 20.);
            let points = [
                center + kurbo::Vec2::new(5., 0.),
                center + kurbo::Vec2::new(0., 5.),
                center + kurbo::Vec2::new(-5., 0.),
            ];
            let frame = evaluate(Mode::CircleThreePoints, points).unwrap();
            let actual = Point::new(
                frame.origin[0] + frame.size[0] * 0.5,
                frame.origin[1] + frame.size[1] * 0.5,
            );
            assert!(actual.distance(center) < 1e-8);
            assert!((frame.size[0] * 0.5 - 5.).abs() < 1e-9);
            for p in points {
                assert!((actual.distance(p) - 5.).abs() < 1e-8);
            }
        }
    }
    #[test]
    fn ellipse_axes_use_perpendicular_width_and_keep_analytic_rotation() {
        let center = Point::new(10., 20.);
        let frame = evaluate(
            Mode::EllipseCenterAxes,
            [center, Point::new(16., 28.), Point::new(5., 20.)],
        )
        .unwrap();
        assert!((frame.size[0] - 20.).abs() < 1e-12);
        assert!((frame.size[1] - 8.).abs() < 1e-12);
        let endpoint = frame.placement.map_point(Point::new(10., 0.));
        assert!(endpoint.distance(Point::new(16., 28.)) < 1e-12);
        assert_eq!(frame.placement.map_point(Point::ZERO), center);
    }
    #[test]
    fn degenerate_nonfinite_and_collinear_inputs_are_explicit_failures() {
        assert_eq!(
            evaluate(
                Mode::CircleThreePoints,
                [Point::ZERO, Point::new(1., 0.), Point::new(2., 0.)]
            ),
            Err(Error::Collinear)
        );
        assert_eq!(
            evaluate(
                Mode::CircleThreePoints,
                [Point::ZERO, Point::ZERO, Point::new(2., 0.)]
            ),
            Err(Error::Coincident)
        );
        assert_eq!(
            evaluate(
                Mode::EllipseCenterAxes,
                [Point::ZERO, Point::new(1., 0.), Point::new(2., 0.)]
            ),
            Err(Error::DegenerateAxis)
        );
        assert_eq!(
            evaluate(
                Mode::CircleThreePoints,
                [Point::ZERO, Point::new(f64::NAN, 0.), Point::new(2., 0.)]
            ),
            Err(Error::NonFinite)
        );
    }
}
