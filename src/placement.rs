//! Serializable affine placement kept separate from editable source content.

use kurbo::{Affine, BezPath, Point, Rect};
use serde::{Deserialize, Serialize};

const MAX_COEFFICIENT: f64 = 1.0e9;
const MIN_ABS_DETERMINANT: f64 = 1.0e-12;

/// SVG affine order: `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AffinePlacement {
    pub matrix: [f64; 6],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorAxis {
    Horizontal,
    Vertical,
}

impl Default for AffinePlacement {
    fn default() -> Self {
        Self::identity()
    }
}

impl AffinePlacement {
    pub const fn identity() -> Self {
        Self {
            matrix: [1., 0., 0., 1., 0., 0.],
        }
    }
    pub fn is_identity(&self) -> bool {
        self.matrix == Self::identity().matrix
    }
    /// True when source pixel X/Y order is unchanged. Translation and positive
    /// axis-aligned scale can be represented by the output rectangle directly.
    pub fn preserves_raster_axis_order(&self) -> bool {
        let [a, b, c, d, _, _] = self.matrix;
        b == 0. && c == 0. && a > 0. && d > 0.
    }
    pub fn to_affine(self) -> Affine {
        Affine::new(self.matrix)
    }
    pub fn map_path(self, path: BezPath) -> BezPath {
        self.to_affine() * path
    }
    pub fn new(matrix: [f64; 6]) -> Result<Self, String> {
        let value = Self { matrix };
        value.validate()?;
        Ok(value)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self
            .matrix
            .iter()
            .any(|v| !v.is_finite() || v.abs() > MAX_COEFFICIENT)
        {
            return Err(
                "Placement coefficients must be finite and within supported document range".into(),
            );
        }
        if self.determinant().abs() < MIN_ABS_DETERMINANT {
            return Err("Placement must not collapse editable artwork".into());
        }
        Ok(())
    }
    pub fn determinant(&self) -> f64 {
        self.matrix[0] * self.matrix[3] - self.matrix[1] * self.matrix[2]
    }
    pub fn map_point(&self, point: Point) -> Point {
        let [a, b, c, d, e, f] = self.matrix;
        Point::new(a * point.x + c * point.y + e, b * point.x + d * point.y + f)
    }
    pub fn map_bounds(&self, rect: Rect) -> Rect {
        let points = [
            self.map_point(Point::new(rect.x0, rect.y0)),
            self.map_point(Point::new(rect.x1, rect.y0)),
            self.map_point(Point::new(rect.x1, rect.y1)),
            self.map_point(Point::new(rect.x0, rect.y1)),
        ];
        let min_x = points.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let min_y = points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let max_x = points.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        let max_y = points.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
        Rect::new(min_x, min_y, max_x, max_y)
    }
    /// Compose in reading order: `self.then(next)` maps with self, then next.
    pub fn then(self, next: Self) -> Result<Self, String> {
        let [a, b, c, d, e, f] = self.matrix;
        let [g, h, i, j, k, l] = next.matrix;
        Self::new([
            g * a + i * b,
            h * a + j * b,
            g * c + i * d,
            h * c + j * d,
            g * e + i * f + k,
            h * e + j * f + l,
        ])
    }
    pub fn inverse(self) -> Result<Self, String> {
        self.validate()?;
        let [a, b, c, d, e, f] = self.matrix;
        let det = self.determinant();
        Self::new([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ])
    }
    pub fn translate_world(self, delta: [f64; 2]) -> Result<Self, String> {
        self.then(Self::new([1., 0., 0., 1., delta[0], delta[1]])?)
    }
    pub fn rotate_about_world(self, radians: f64, pivot: Point) -> Result<Self, String> {
        if !radians.is_finite() {
            return Err("Rotation must be finite".into());
        }
        let (s, c) = radians.sin_cos();
        let world = Self::new([
            c,
            s,
            -s,
            c,
            pivot.x - c * pivot.x + s * pivot.y,
            pivot.y - s * pivot.x - c * pivot.y,
        ])?;
        self.then(world)
    }
    pub fn mirror_about_world(self, axis: MirrorAxis, pivot: Point) -> Result<Self, String> {
        let world = match axis {
            MirrorAxis::Horizontal => [1., 0., 0., -1., 0., 2. * pivot.y],
            MirrorAxis::Vertical => [-1., 0., 0., 1., 2. * pivot.x, 0.],
        };
        self.then(Self::new(world)?)
    }
    /// Resize the current world AABB along world axes. For rotated artwork a
    /// non-uniform resize intentionally changes its world-space affine axes.
    pub fn resize_world_bounds(self, old: Rect, new: Rect) -> Result<Self, String> {
        if old.width() <= 0. || old.height() <= 0. || new.width() <= 0. || new.height() <= 0. {
            return Err("Resize bounds must be positive".into());
        }
        let sx = new.width() / old.width();
        let sy = new.height() / old.height();
        let world = Self::new([sx, 0., 0., sy, new.x0 - sx * old.x0, new.y0 - sy * old.y0])?;
        self.then(world)
    }
    pub fn page_to_workspace(self, page_origin: [f64; 2]) -> Result<Self, String> {
        self.translate_world(page_origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}")
    }
    #[test]
    fn inverse_and_composition_roundtrip() {
        let p = AffinePlacement::identity()
            .translate_world([30., -4.])
            .unwrap()
            .rotate_about_world(0.7, Point::new(5., 8.))
            .unwrap();
        let q = p.inverse().unwrap();
        let point = Point::new(11., 19.);
        let back = q.map_point(p.map_point(point));
        close(back.x, point.x);
        close(back.y, point.y);
    }
    #[test]
    fn rotated_qr_preserves_quiet_footprint() {
        let source = Rect::new(0., 0., 40., 40.);
        let pose = AffinePlacement::identity()
            .rotate_about_world(std::f64::consts::FRAC_PI_4, Point::new(20., 20.))
            .unwrap();
        let bounds = pose.map_bounds(source);
        close(bounds.width(), 40. * 2f64.sqrt());
        close(bounds.height(), 40. * 2f64.sqrt());
        assert_eq!(source, Rect::new(0., 0., 40., 40.));
    }
    #[test]
    fn editable_source_replacement_does_not_reset_pose() {
        let pose = AffinePlacement::new([0., 1., -1., 0., 80., 20.]).unwrap();
        let old_local = Rect::new(0., 0., 100., 20.);
        let new_local = Rect::new(0., 0., 150., 20.);
        close(pose.map_bounds(old_local).x0, 60.);
        close(pose.map_bounds(new_local).x0, 60.);
        assert_eq!(pose.matrix, [0., 1., -1., 0., 80., 20.]);
    }
    #[test]
    fn page_local_and_workspace_origins_are_explicit() {
        let local = AffinePlacement::identity()
            .translate_world([10., 15.])
            .unwrap();
        let workspace = local.page_to_workspace([300., 20.]).unwrap();
        assert_eq!(local.map_point(Point::ZERO), Point::new(10., 15.));
        assert_eq!(workspace.map_point(Point::ZERO), Point::new(310., 35.));
    }
    #[test]
    fn anisotropic_world_resize_after_rotation_has_declared_semantics() {
        let pose = AffinePlacement::identity()
            .rotate_about_world(std::f64::consts::FRAC_PI_2, Point::ZERO)
            .unwrap();
        let old = pose.map_bounds(Rect::new(0., 0., 20., 10.));
        let resized = pose
            .resize_world_bounds(old, Rect::new(5., 7., 25., 17.))
            .unwrap();
        let bounds = resized.map_bounds(Rect::new(0., 0., 20., 10.));
        close(bounds.x0, 5.);
        close(bounds.y0, 7.);
        close(bounds.width(), 20.);
        close(bounds.height(), 10.);
    }
    #[test]
    fn mirror_and_transform_leave_source_values_immutable() {
        let source = vec![Point::new(0., 0.), Point::new(10., 5.)];
        let before = source.clone();
        let pose = AffinePlacement::identity()
            .mirror_about_world(MirrorAxis::Vertical, Point::new(5., 0.))
            .unwrap();
        assert_eq!(pose.map_point(source[0]), Point::new(10., 0.));
        assert_eq!(source, before);
    }
    #[test]
    fn rejects_nonfinite_and_collapsed_matrices() {
        assert!(AffinePlacement::new([1., 0., 0., 0., 0., 0.]).is_err());
        assert!(AffinePlacement::new([f64::NAN, 0., 0., 1., 0., 0.]).is_err());
    }
}
