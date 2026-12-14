//! Pure editable source geometry and f64 document-space helpers.

use crate::placement::AffinePlacement;
use kurbo::{BezPath, Point, Rect, Shape};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Op {
    M([f64; 2]),
    L([f64; 2]),
    Q([f64; 2], [f64; 2]),
    C([f64; 2], [f64; 2], [f64; 2]),
    Z,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Geometry {
    Rectangle,
    Ellipse,
    Curve {
        points: [[f64; 2]; 4],
    },
    Path {
        ops: Vec<Op>,
    },
    Image {
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrimitiveKind {
    Rectangle,
    Ellipse,
}

impl PrimitiveKind {
    pub(crate) fn geometry(self) -> Geometry {
        match self {
            Self::Rectangle => Geometry::Rectangle,
            Self::Ellipse => Geometry::Ellipse,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PrimitiveFrame {
    pub kind: PrimitiveKind,
    pub origin: [f64; 2],
    pub size: [f64; 2],
    pub placement: AffinePlacement,
}

impl PrimitiveFrame {
    pub(crate) fn axis_aligned(kind: PrimitiveKind, origin: [f64; 2], size: [f64; 2]) -> Self {
        Self {
            kind,
            origin,
            size,
            placement: AffinePlacement::identity(),
        }
    }

    pub(crate) fn path(self) -> BezPath {
        self.placement
            .map_path(self.kind.geometry().path(self.origin, self.size))
    }
}

impl Geometry {
    /// Builds the existing document-space path without mutating normalized source data.
    pub fn path(&self, origin: [f64; 2], size: [f64; 2]) -> BezPath {
        let [x, y] = origin;
        let [width, height] = size;
        let point = |value: [f64; 2]| Point::new(x + value[0] * width, y + value[1] * height);
        match self {
            Self::Rectangle | Self::Image { .. } => {
                Rect::new(x, y, x + width, y + height).to_path(0.01)
            }
            Self::Ellipse => {
                // Split at cardinal points so the cubic approximation cannot enlarge
                // the declared ellipse bounds when the adaptive full sweep is odd.
                let center = Point::new(x + width / 2., y + height / 2.);
                let mut path = BezPath::new();
                for quadrant in 0..4 {
                    let arc = kurbo::Arc::new(
                        center,
                        (width / 2., height / 2.),
                        quadrant as f64 * std::f64::consts::FRAC_PI_2,
                        std::f64::consts::FRAC_PI_2,
                        0.,
                    );
                    for el in arc.path_elements(0.001) {
                        if quadrant > 0 && matches!(el, kurbo::PathEl::MoveTo(_)) {
                            continue;
                        }
                        path.push(el);
                    }
                }
                // The sweep returns to the angle it left from: the last anchor is
                // the first one, not a rounded neighbour that would stay as a
                // second node on the same spot.
                let start = match path.elements().first() {
                    Some(&kurbo::PathEl::MoveTo(start)) => Some(start),
                    _ => None,
                };
                if let (Some(start), Some(last)) = (start, path.elements_mut().last_mut()) {
                    match last {
                        kurbo::PathEl::LineTo(end)
                        | kurbo::PathEl::QuadTo(_, end)
                        | kurbo::PathEl::CurveTo(_, _, end) => *end = start,
                        kurbo::PathEl::MoveTo(_) | kurbo::PathEl::ClosePath => {}
                    }
                }
                path.close_path();
                path
            }
            Self::Curve { points } => {
                let mut path = BezPath::new();
                path.move_to(point(points[0]));
                path.curve_to(point(points[1]), point(points[2]), point(points[3]));
                path
            }
            Self::Path { ops } => {
                let mut path = BezPath::new();
                for op in ops {
                    match *op {
                        Op::M(a) => path.move_to(point(a)),
                        Op::L(a) => path.line_to(point(a)),
                        Op::Q(a, b) => path.quad_to(point(a), point(b)),
                        Op::C(a, b, c) => path.curve_to(point(a), point(b), point(c)),
                        Op::Z => path.close_path(),
                    }
                }
                path
            }
        }
    }

    pub fn bounds(&self, origin: [f64; 2], size: [f64; 2]) -> Rect {
        self.path(origin, size).bounding_box()
    }
}

/// Local clockwise contour shared by live shapes and detached source conversion.
/// Callers validate dimensions and radii and supply a local error tolerance in mm.
pub(crate) fn rounded_rectangle_path(
    origin: [f64; 2],
    size: [f64; 2],
    radius: f64,
    corners: [bool; 4],
    tolerance: f64,
    check: impl Fn() -> Result<(), String>,
) -> Result<BezPath, String> {
    let [x0, y0] = origin;
    let (x1, y1) = (x0 + size[0], y0 + size[1]);
    let [top_left, top_right, bottom_right, bottom_left] =
        corners.map(|on| if on { radius } else { 0. });
    // Clockwise on screen (Y grows downward): vertex, arc centre, start angle.
    let quarter = std::f64::consts::FRAC_PI_2;
    let turns = [
        (
            (x1, y0),
            (x1 - top_right, y0 + top_right),
            -quarter,
            top_right,
        ),
        (
            (x1, y1),
            (x1 - bottom_right, y1 - bottom_right),
            0.,
            bottom_right,
        ),
        (
            (x0, y1),
            (x0 + bottom_left, y1 - bottom_left),
            quarter,
            bottom_left,
        ),
        (
            (x0, y0),
            (x0 + top_left, y0 + top_left),
            2. * quarter,
            top_left,
        ),
    ];
    let mut path = kurbo::BezPath::new();
    let mut current = kurbo::Point::new(x0 + top_left, y0);
    path.move_to(current);
    for (vertex, center, start, radius) in turns {
        check()?;
        if radius == 0. {
            let vertex = kurbo::Point::from(vertex);
            if vertex != current {
                path.line_to(vertex);
                current = vertex;
            }
            continue;
        }
        let center = kurbo::Point::from(center);
        let entry = center + radius * kurbo::Vec2::from_angle(start);
        let exit = center + radius * kurbo::Vec2::from_angle(start + quarter);
        // Axis-aligned tangent points are exact; do not keep trigonometric noise.
        let snap = |p: kurbo::Point| {
            kurbo::Point::new(
                if (p.x - vertex.0).abs() < radius * 0.5 {
                    vertex.0
                } else {
                    center.x
                },
                if (p.y - vertex.1).abs() < radius * 0.5 {
                    vertex.1
                } else {
                    center.y
                },
            )
        };
        let (entry, exit) = (snap(entry), snap(exit));
        if entry != current {
            path.line_to(entry);
        }
        let mut arc = kurbo::Arc::new(center, (radius, radius), start, quarter, 0.)
            .append_iter(tolerance / 4.)
            .collect::<Vec<_>>();
        if let Some(kurbo::PathEl::CurveTo(_, _, end)) = arc.last_mut() {
            *end = exit;
        } else {
            return Err("Corner arc produced no curve".into());
        }
        path.extend(arc);
        current = exit;
    }
    path.close_path();
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::PathEl;

    fn assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() <= 1e-12, "{actual} != {expected}");
    }

    #[test]
    fn rectangle_and_image_bounds_apply_translation_and_scale_once() {
        for geometry in [
            Geometry::Rectangle,
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::new(vec![0, 0, 0, 255]),
            },
        ] {
            let bounds = geometry.bounds([12.5, -4.], [30., 8.]);
            assert_eq!(bounds, Rect::new(12.5, -4., 42.5, 4.));
        }
    }

    #[test]
    fn ellipse_keeps_analytic_document_bounds() {
        let bounds = Geometry::Ellipse.bounds([10., 20.], [80., 40.]);
        assert_close(bounds.x0, 10.);
        assert_close(bounds.y0, 20.);
        assert_close(bounds.x1, 90.);
        assert_close(bounds.y1, 60.);
    }

    #[test]
    fn ellipse_cardinal_bounds_do_not_overshoot_at_adaptive_segment_counts() {
        for size in [[20., 20.], [13.7, 81.3], [0.0123, 0.0789], [1000., 640.]] {
            let b = Geometry::Ellipse.bounds([70., 50.], size);
            for (a, e) in
                [b.x0, b.y0, b.x1, b.y1]
                    .into_iter()
                    .zip([70., 50., 70. + size[0], 50. + size[1]])
            {
                assert!((a - e).abs() < 1e-10, "{b:?}");
            }
        }
    }
    #[test]
    fn cubic_controls_remain_normalized_source_values() {
        let points = [[0., 0.5], [0.25, -0.5], [0.75, 1.5], [1., 0.5]];
        let geometry = Geometry::Curve { points };
        let path = geometry.path([5., 10.], [40., 20.]);
        assert_eq!(
            path.elements(),
            &[
                PathEl::MoveTo(Point::new(5., 20.)),
                PathEl::CurveTo(
                    Point::new(15., 0.),
                    Point::new(35., 40.),
                    Point::new(45., 20.)
                )
            ]
        );
        assert_eq!(geometry, Geometry::Curve { points });
    }

    #[test]
    fn path_ops_preserve_quadratic_cubic_and_close_order() {
        let geometry = Geometry::Path {
            ops: vec![
                Op::M([0., 0.]),
                Op::Q([0.25, 0.5], [0.5, 1.]),
                Op::C([0.6, 1.], [0.9, 0.], [1., 0.]),
                Op::Z,
            ],
        };
        let elements = geometry.path([10., 20.], [100., 50.]);
        assert!(matches!(elements.elements()[1], PathEl::QuadTo(..)));
        assert!(matches!(elements.elements()[2], PathEl::CurveTo(..)));
        assert_eq!(elements.elements().last(), Some(&PathEl::ClosePath));
    }

    #[test]
    fn image_clone_shares_immutable_pixels() {
        let pixels = Arc::new(vec![1, 2, 3, 4]);
        let geometry = Geometry::Image {
            width: 1,
            height: 1,
            rgba: pixels.clone(),
        };
        let clone = geometry.clone();
        let Geometry::Image { rgba, .. } = clone else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(&pixels, &rgba));
    }

    #[test]
    fn ellipse_closes_on_its_first_anchor_without_a_duplicate_node() {
        for (origin, size) in [
            ([0., 0.], [20., 20.]),
            ([13.7, 4.1], [37.3, 21.9]),
            ([-250.33, 71.07], [0.9, 311.3]),
        ] {
            let path = Geometry::Ellipse.path(origin, size);
            let elements = path.elements();
            let Some(&PathEl::MoveTo(start)) = elements.first() else {
                unreachable!()
            };
            let Some(&PathEl::CurveTo(_, _, end)) = elements.get(elements.len() - 2) else {
                unreachable!()
            };
            assert_eq!(start, end);
            let model = crate::nodes::NodeModel::from_path(&path).unwrap();
            // One node per curve: no extra node left on the closing point.
            assert_eq!(model.subpaths()[0].nodes.len(), elements.len() - 2);
            let defects = model
                .defects(&std::sync::atomic::AtomicBool::new(false))
                .unwrap();
            assert!(defects.duplicates.is_empty());
            assert!(defects.open_ends.is_empty());
        }
    }
}
