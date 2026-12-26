//! Inverse ray sampling. The solver receives just RGB, never this test geometry.
use super::super::Point;
use super::{Fault, Frame, Result, Stop};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lens {
    Normal,
    Wide,
    Fish,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Target,
    Wood,
    Acrylic,
    Card,
    Batch,
    Scrap,
    Print,
    Missing,
    Glare,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scene {
    pub size: [u32; 2],
    pub bed: Point,
    pub height: f64,
    pub z: f64,
    pub tilt: f64,
    pub lens: Lens,
    pub subject: Subject,
    pub shadows: bool,
}
impl Default for Scene {
    fn default() -> Self {
        Self {
            size: [1280, 960],
            bed: [400., 415.],
            height: 300.,
            z: 3.,
            tilt: 6.,
            lens: Lens::Wide,
            subject: Subject::Wood,
            shadows: true,
        }
    }
}
struct Rays {
    center: Point,
    scale: f64,
    half_diagonal: f64,
    sin: f64,
    cos: f64,
}
impl Scene {
    fn rays(self) -> Result<Rays> {
        super::super::pixels(self.size)?;
        if self.bed.iter().any(|d| !(20.0..=3000.).contains(d))
            || !(100.0..=2000.).contains(&self.height)
            || !(0.0..=50.).contains(&self.z)
            || !(-25.0..=25.).contains(&self.tilt)
        {
            return Err(Fault::Dimensions);
        }
        let [w, h] = self.size.map(f64::from);
        let (sin, cos) = self.tilt.to_radians().sin_cos();
        Ok(Rays {
            center: [(w - 1.) / 2., (h - 1.) / 2.],
            scale: 0.87 * (w / self.bed[0]).min(h / self.bed[1]),
            half_diagonal: w.hypot(h) * 0.5,
            sin,
            cos,
        })
    }
    fn ray(self, r: &Rays, [x, y]: Point) -> Point {
        let dx = x - r.center[0];
        let dy = y - r.center[1];
        let rho = (dx * dx + dy * dy).sqrt() / r.half_diagonal;
        let gain = match self.lens {
            Lens::Normal => 1.,
            Lens::Wide => 1. / (1. - 0.24 * rho * rho),
            Lens::Fish if rho > 0. => (1.12 * rho).tan() / (1.12 * rho),
            Lens::Fish => 1.,
        } / r.scale;
        let depth = (self.height - self.z) / (self.height - dy * gain * r.sin / r.cos);
        [
            dx * gain * depth + self.bed[0] / 2.,
            dy * gain * depth / r.cos + self.bed[1] / 2.,
        ]
    }
    /// Ground truth in canonical bed millimetres, for test assertions only.
    pub fn ground_truth(self, pixel: Point) -> Result<Point> {
        let [x, y] = self.ray(&self.rays()?, pixel);
        Ok([x, self.bed[1] - y])
    }
    pub fn render(self, stop: &Stop) -> Result<Frame> {
        let r = self.rays()?;
        Frame::generate(self.size, stop, |p| {
            let [x, y] = self.ray(&r, p);
            let [w, h] = self.bed;
            if !(0.0..w).contains(&x) || !(0.0..h).contains(&y) {
                return [24, 29, 34];
            }
            let edge = x.min(y).min(w - x).min(h - y);
            let shade = if self.shadows {
                0.84 + 0.14 * (x / w) + 0.04 * (y / h)
            } else {
                1.
            };
            let rgb = match self.subject {
                Subject::Target | Subject::Missing | Subject::Glare => {
                    let u = ((x / w - 0.05) / 0.225).round().clamp(0., 4.);
                    let v = ((y / h - 0.05) / 0.225).round().clamp(0., 4.);
                    let dx = x - w * (0.05 + u * 0.225);
                    let dy = y - h * (0.05 + v * 0.225);
                    if dx * dx + dy * dy > (w.min(h) * 0.016).powi(2)
                        || (self.subject == Subject::Missing && u == 2. && v == 2.)
                        || (self.subject == Subject::Glare && (x / w - y / h).abs() < 0.05)
                    {
                        [246, 246, 244]
                    } else if u == 0. && v == 0. {
                        [210, 36, 49]
                    } else if u == 4. && v == 0. {
                        [12, 152, 69]
                    } else {
                        [20, 78, 206]
                    }
                }
                _ if edge < 3. => [114, 122, 127],
                _ => self.pieces(x, y),
            };
            rgb.map(|b| (f64::from(b) * shade) as u8)
        })
    }
    fn pieces(self, x: f64, y: f64) -> [u8; 3] {
        let [w, h] = self.bed;
        if self.subject == Subject::Print {
            let (s, c) = 3_f64.to_radians().sin_cos();
            let x0 = x - w * 0.5 - 5.;
            let y0 = y - h * 0.5 + 2.;
            let px = x0 * c + y0 * s + w * 0.5;
            let py = y0 * c - x0 * s + h * 0.5;
            if !(0.1..0.9).contains(&(px / w)) || !(0.1..0.9).contains(&(py / h)) {
                return [46, 53, 60];
            }
            for [a, b] in crate::camera::registration::NOMINAL {
                let (dx, dy) = ((px - w * a).abs(), (py - h * b).abs());
                if dx.max(dy) <= 5. && dx.min(dy) < 0.85 {
                    return [23, 25, 30];
                }
            }
            if ((px - 0.4625 * w) / 15.).hypot((py - 0.41 * h) / 10.) < 1. {
                return [15, 148, 165];
            }
            return [242, 242, 242];
        }
        if self.subject == Subject::Scrap {
            let (a, b) = (x / w, y / h);
            let void = (a > 0.61 && b < 0.44)
                || (a - 0.32).hypot(b - 0.39) < 0.108
                || (a > 0.68 && a < 0.72 && b > 0.71);
            return if !void && (0.12..0.88).contains(&a) && (0.13..0.83).contains(&b) {
                [207, 171, 111]
            } else {
                [45, 51, 58]
            };
        }
        if self.subject == Subject::Batch {
            let (a, b) = (x / w * 4. - 0.5, y / h * 4. - 0.5);
            let (j, i) = (a.round(), b.round());
            let (mut dx, mut dy) = ((a - j).abs(), (b - i).abs());
            if (i == 1. && j == 2.) || (i == 3. && j == 3.) {
                std::mem::swap(&mut dx, &mut dy)
            }
            let shape = if i == 0. && j == 0. {
                dx.hypot(dy) < 0.24
            } else {
                dx < 0.29 && dy < 0.21
            };
            return if shape { [214, 170, 114] } else { [43, 52, 61] };
        }
        let grain = |a: f64, b: f64| {
            let wave = b + 1.6 * (a * 0.035).sin() + 0.52 * (a * 0.057 + b * 0.16).sin();
            let texture =
                (wave * 2.7).sin() * 7. + (wave * 0.36).sin() * 10. + (wave * 0.83).cos() * 6.;
            [222., 169., 106.].map(|c| (c + texture) as u8)
        };
        let s = w.min(h);
        let dx = x - 0.5 * w;
        let dy = y - 0.5 * h;
        let a = (0.96 * dx - 0.28 * dy) / s;
        let b = (0.28 * dx + 0.96 * dy) / s;
        let corner = ((a.abs() - 0.31).max(0.).powi(2) + (b.abs() - 0.115).max(0.).powi(2)).sqrt();
        let hole = ((a + 0.28).powi(2) + b * b).sqrt();
        if corner < 0.043 && hole > 0.019 {
            if corner > 0.038 || hole < 0.023 {
                return [105, 68, 41];
            }
            return match self.subject {
                Subject::Acrylic => [72, 167, 174],
                Subject::Card => [227, 214, 177],
                _ => grain(a * s, b * s),
            };
        }
        let t = (x - w * 0.72).hypot(y - h * 0.81) / s;
        if t < 0.115 && t > 0.018 {
            return if t > 0.109 { [90, 52, 30] } else { grain(x, y) };
        }
        let line = ((x / 8.).fract() - 0.5)
            .abs()
            .max(((y / 8.).fract() - 0.5).abs());
        if line > 0.44 {
            [73, 81, 88]
        } else {
            [45, 51, 58]
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_depth_changes_position_off_center() {
        let mut scene = Scene {
            tilt: 0.,
            z: 0.,
            lens: Lens::Normal,
            ..Default::default()
        };
        let scale = 0.87 * 960. / 415.;
        for z in [0., 3., 10.] {
            scene.z = z;
            let mm = scene
                .ground_truth([639.5 + 100. * scale, 479.5 + 40. * scale])
                .unwrap();
            assert!((mm[0] - (200. + 100. * (1. - z / 300.))).abs() < 1e-8);
            assert!((mm[1] - (207.5 - 40. * (1. - z / 300.))).abs() < 1e-8);
        }
        scene.tilt = f64::NAN;
        assert!(scene.render(&Stop::default()).is_err())
    }
    #[test]
    fn different_lenses_and_occlusion_are_observable_in_pixels() {
        let mut scene = Scene {
            size: [480, 360],
            subject: Subject::Target,
            ..Default::default()
        };
        let capture = |s: Scene| s.render(&Stop::default()).unwrap();
        let base = capture(scene);
        assert_eq!(base.rgb(), capture(scene).rgb());
        for l in [Lens::Normal, Lens::Fish] {
            scene.lens = l;
            assert_ne!(base.rgb(), capture(scene).rgb());
        }
        scene.lens = Lens::Wide;
        for s in [
            Subject::Glare,
            Subject::Missing,
            Subject::Wood,
            Subject::Acrylic,
            Subject::Card,
        ] {
            scene.subject = s;
            assert_ne!(base.rgb(), capture(scene).rgb());
        }
    }
    #[test]
    fn stop_during_scan_aborts_without_partial_frame() {
        let stop = Stop::default();
        let img = Frame::generate([1024, 1024], &stop, |[_, y]| {
            if y > 42. {
                stop.cancel()
            }
            [0; 3]
        });
        assert_eq!(img.unwrap_err(), Fault::Cancelled);
    }
}
