//! Display-only analytical hidden-line intervals for orthographic projections.
use eframe::egui::Pos2;

pub(super) struct Triangle {
    pub points: [Pos2; 3],
    pub depths: [f64; 3],
}

pub(super) struct Occluders {
    triangles: Vec<Triangle>,
    bins: Vec<Vec<usize>>,
    min_x: f32,
    span: f32,
}

impl Occluders {
    pub fn new(triangles: Vec<Triangle>) -> Self {
        let min_x = triangles
            .iter()
            .flat_map(|t| t.points)
            .map(|p| p.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = triangles
            .iter()
            .flat_map(|t| t.points)
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let mut index = Self {
            triangles,
            bins: vec![Vec::new(); 128],
            min_x,
            span: (max_x - min_x).max(1.),
        };
        for (id, t) in index.triangles.iter().enumerate() {
            let lo = t.points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
            let hi = t
                .points
                .iter()
                .map(|p| p.x)
                .fold(f32::NEG_INFINITY, f32::max);
            for bin in index.bin(lo)..=index.bin(hi) {
                index.bins[bin].push(id);
            }
        }
        index
    }

    fn bin(&self, x: f32) -> usize {
        (((x - self.min_x) / self.span * 127.).clamp(0., 127.)) as usize
    }

    pub fn visible(&self, points: [Pos2; 2], depths: [f64; 2], epsilon: f64) -> Vec<[f64; 2]> {
        let lo = self.bin(points[0].x.min(points[1].x));
        let hi = self.bin(points[0].x.max(points[1].x));
        let mut candidates = self.bins[lo..=hi]
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        candidates.dedup();
        let mut hidden = Vec::new();
        for id in candidates {
            let t = &self.triangles[id];
            let min_y = t.points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
            let max_y = t
                .points
                .iter()
                .map(|p| p.y)
                .fold(f32::NEG_INFINITY, f32::max);
            if points[0].y.max(points[1].y) < min_y || points[0].y.min(points[1].y) > max_y {
                continue;
            }
            if let Some(interval) = hidden_interval(t, points, depths, epsilon) {
                hidden.push(interval);
            }
        }
        hidden.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut result = Vec::new();
        let mut cursor = 0.;
        for [lo, hi] in hidden {
            if lo > cursor + 1e-10 {
                result.push([cursor, lo]);
            }
            cursor = cursor.max(hi);
        }
        if cursor < 1. - 1e-10 {
            result.push([cursor, 1.]);
        }
        result
    }
}

fn hidden_interval(
    t: &Triangle,
    points: [Pos2; 2],
    depths: [f64; 2],
    epsilon: f64,
) -> Option<[f64; 2]> {
    let bary = |p: Pos2| {
        let [a, b, c] = t.points;
        let cross = |a: Pos2, b: Pos2, c: Pos2| {
            (f64::from(b.x) - f64::from(a.x)) * (f64::from(c.y) - f64::from(a.y))
                - (f64::from(b.y) - f64::from(a.y)) * (f64::from(c.x) - f64::from(a.x))
        };
        let area = cross(a, b, c);
        if area.abs() < 1e-12 {
            return None;
        }
        let u = cross(p, b, c) / area;
        let v = cross(a, p, c) / area;
        Some([u, v, 1. - u - v])
    };
    let a = bary(points[0])?;
    let b = bary(points[1])?;
    let mut interval = [0., 1.];
    let mut clip = |start: f64, end: f64| {
        if start < 0. && end < 0. {
            return false;
        }
        if start < 0. {
            interval[0] = f64::max(interval[0], start / (start - end));
        }
        if end < 0. {
            interval[1] = f64::min(interval[1], start / (start - end));
        }
        interval[0] < interval[1]
    };
    for axis in 0..3 {
        if !clip(a[axis], b[axis]) {
            return None;
        }
    }
    let depth = |weights: [f64; 3]| {
        weights
            .iter()
            .zip(t.depths)
            .map(|(w, d)| w * d)
            .sum::<f64>()
    };
    if !clip(
        depth(a) - depths[0] - epsilon,
        depth(b) - depths[1] - epsilon,
    ) {
        return None;
    }
    Some(interval)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(depths: [f64; 3]) -> Triangle {
        Triangle {
            points: [Pos2::new(0., 0.), Pos2::new(10., 0.), Pos2::new(0., 10.)],
            depths,
        }
    }

    #[test]
    fn partial_coverage_clips_only_the_hidden_middle() {
        let index = Occluders::new(vec![triangle([2.; 3])]);
        let visible = index.visible([Pos2::new(-5., 2.), Pos2::new(15., 2.)], [0.; 2], 1e-7);
        assert_eq!(visible.len(), 2);
        assert!((visible[0][1] - 0.25).abs() < 1e-9);
        assert!((visible[1][0] - 0.65).abs() < 1e-9);
    }

    #[test]
    fn front_and_coplanar_boundaries_are_not_hidden() {
        let index = Occluders::new(vec![triangle([2.; 3])]);
        let points = [Pos2::new(1., 1.), Pos2::new(5., 1.)];
        for depth in [2., 3.] {
            assert_eq!(index.visible(points, [depth; 2], 1e-7), vec![[0., 1.]]);
        }
        assert!(index.visible(points, [1.; 2], 1e-7).is_empty());
    }

    #[test]
    fn varying_depth_is_interpolated_instead_of_using_face_average() {
        let index = Occluders::new(vec![triangle([0., 10., 0.])]);
        let visible = index.visible([Pos2::new(1., 1.), Pos2::new(7., 1.)], [4.; 2], 1e-7);
        assert_eq!(visible.len(), 1);
        assert!((visible[0][1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn disjoint_surfaces_preserve_the_opening_and_empty_scene_is_visible() {
        let mut other = triangle([2.; 3]);
        for point in &mut other.points {
            point.x += 20.;
        }
        let index = Occluders::new(vec![triangle([2.; 3]), other]);
        let visible = index.visible([Pos2::new(-5., 2.), Pos2::new(35., 2.)], [0.; 2], 1e-7);
        assert_eq!(visible.len(), 3);
        assert!((visible[1][0] - 0.325).abs() < 1e-9);
        assert!((visible[1][1] - 0.625).abs() < 1e-9);
        assert_eq!(
            Occluders::new(vec![]).visible([Pos2::ZERO, Pos2::new(1., 1.)], [0.; 2], 1e-7),
            vec![[0., 1.]]
        );
    }
}
