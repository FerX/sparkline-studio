//! Candidate orientation is an estimate. No fit is accepted without explicit selection.
use super::{Map, Piece, Pixel};
use crate::camera::{region::Bounds, Point, Result, Stop};

#[derive(Clone, Copy, Debug, Default)]
pub struct Pose {
    pub center: Point,
    pub angle: f64,
    pub ambiguous: bool,
    pub span: Point,
}
impl Map {
    pub fn contains(&self, id: usize, [a, b]: Bounds, gap: f64) -> bool {
        if !gap.is_finite() || gap < 0. || id >= self.pieces.len() {
            return false;
        }
        let mut range = [[0; 2]; 2];
        for i in 0..2 {
            let lo = ((a[i] - gap - self.grid.origin[i]) / self.grid.step[i]).floor();
            let hi = ((b[i] + gap - self.grid.origin[i]) / self.grid.step[i]).ceil();
            if !(lo >= 0. && hi > lo && hi <= self.grid.dims[i] as f64) {
                return false;
            }
            range[0][i] = lo as u32;
            range[1][i] = hi as u32;
        }
        let [[x, y], [r, b]] = range;
        (y..b).all(|j| {
            let k = j * self.grid.dims[0];
            self.labels[(k + x) as usize..(k + r) as usize]
                .iter()
                .all(|v| *v as usize == id + 1)
        })
    }
    pub fn similar(&self, i: usize, j: usize) -> bool {
        let (Some(a), Some(b)) = (self.pieces.get(i), self.pieces.get(j)) else {
            return false;
        };
        let same = |a: f64, b: f64| (a - b).abs() <= 0.06 * a.min(b);
        i != j
            && a.rings.len() == b.rings.len()
            && same(a.cells as f64, b.cells as f64)
            && (0..2).all(|k| same(a.pose.span[k], b.pose.span[k]))
            && [false, true].iter().any(|&reverse| {
                a.signature
                    .iter()
                    .enumerate()
                    .map(|(i, &weight)| {
                        (weight - b.signature[if reverse { 143 - i } else { i }]).abs()
                    })
                    .sum::<f64>()
                    <= 0.12
            })
    }
}
impl Piece {
    pub(super) fn measure(&mut self, grid: super::Grid, cells: &[u32], stop: &Stop) -> Result<()> {
        let w = grid.dims[0];
        let count = cells.len() as f64;
        let mut m = [0.; 5];
        for (i, &id) in cells.iter().enumerate() {
            if i % 4096 == 0 {
                stop.check()?
            }
            let [x, y] = grid.point([id % w, id / w]);
            for (s, v) in m.iter_mut().zip([x, y, x * x, y * y, x * y]) {
                *s += v
            }
        }
        let [x, y, xx, yy, xy] = m.map(|v| v / count);
        let (a, b, c) = (xx - x * x, yy - y * y, xy - x * y);
        let mut angle = 0.5 * (2. * c).atan2(a - b);
        let center = [x + grid.step[0] * 0.5, y + grid.step[1] * 0.5];
        let project = |p: Pixel| {
            let [x, y] = grid.point(p);
            let (s, c) = angle.sin_cos();
            let (x, y) = (x - center[0], y - center[1]);
            [x * c + y * s, y * c - x * s]
        };
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];

        for ring in &self.rings {
            for &p in ring {
                let q = project(p);
                for i in 0..2 {
                    lo[i] = lo[i].min(q[i]);
                    hi[i] = hi[i].max(q[i])
                }
            }
        }
        let span = [0, 1].map(|i| hi[i] - lo[i]);
        // A raster staircase inflates perimeter differently across the lens.
        // Compare occupied area in principal-axis cells instead, in either direction.
        let (s, c) = angle.sin_cos();
        let delta = [
            (grid.step[0] * c + grid.step[1] * s) * 0.5,
            (grid.step[1] * c - grid.step[0] * s) * 0.5,
        ];
        for (i, &id) in cells.iter().enumerate() {
            if i % 4096 == 0 {
                stop.check()?
            }
            let p = project([id % w, id / w]);
            let [u, v] =
                [0, 1].map(|i| (((p[i] + delta[i] - lo[i]) * 12. / span[i]) as usize).min(11));
            self.signature[12 * v + u] += 1. / count;
        }
        let bias = lo[0] + hi[0];
        let ambiguous = (a - b).hypot(2. * c) < 0.12 * (a + b)
            || bias.abs() < grid.step[0].max(grid.step[1]) * 1.5;
        if !ambiguous && bias < 0. {
            angle += std::f64::consts::PI
        }
        self.pose = Pose {
            center,
            angle: angle.to_degrees(),
            ambiguous,
            span,
        };
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{contour::trace, region::Grid, Frame};
    #[test]
    fn ten_samples_including_covered_different_and_rotated() {
        let stop = Stop::default();
        let f = Frame::generate([500, 200], &stop, |[x, y]| {
            let i = (x / 100.) as usize + 5 * (y / 100.) as usize;
            let (mut a, mut b) = (x % 100. - 50., y % 100. - 50.);
            if i == 4 {
                std::mem::swap(&mut a, &mut b)
            }
            let hit = match i {
                8 => a.hypot(b) < 22.,
                9 => a.abs() < 11. && b.abs() < 18.,
                _ => a.abs() < 32. && b.abs() < 18.,
            };
            [if hit { 255 } else { 0 }; 3]
        })
        .unwrap();
        let map = trace(
            &f,
            Grid {
                origin: [0., 0.],
                dims: f.size(),
                step: [1., 1.],
            },
            110,
            true,
            &[],
            &stop,
        )
        .unwrap();
        let reference = map.hit([50, 50]).unwrap();
        let turned = map.hit([450, 50]).unwrap();
        let piece = &map.pieces[turned];
        assert_eq!(map.pieces.len(), 10);
        assert!(piece.pose.ambiguous);
        assert_eq!(piece.pose.center, [450.5, 50.5]);
        assert!((piece.pose.angle.abs() - 90.).abs() < 1e-8);
        assert!(!map.similar(reference, reference));
        assert_eq!((0..10).filter(|i| map.similar(reference, *i)).count(), 7);
        assert!(map.contains(turned, [[445., 42.], [455., 58.]], 1.));
        assert!(!map.contains(turned, [[430., 42.], [455., 58.]], 1.));
    }
}
