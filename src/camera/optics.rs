//! Centered radial correction followed by a planar fit. All image coordinates
//! refer to pixel centers. No calibration uses the nine control marks.
use super::{target, Fault, Frame, Point, Result, Stop};
type Matrix = [f64; 9];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Model {
    Division(f64),
    Equidistant(f64),
}
impl Model {
    fn correct(self, [x, y]: Point) -> Point {
        let r2 = x * x + y * y;
        let scale = match self {
            Self::Division(k) => 1. / (1. + k * r2),
            Self::Equidistant(k) if r2 > 1e-16 => {
                let t = k * r2.sqrt();
                t.tan() / t
            }
            _ => 1.,
        };
        [x * scale, y * scale]
    }
    fn distort(self, [x, y]: Point) -> Point {
        let r2 = x * x + y * y;
        let scale = match self {
            Self::Division(k) => 2. / (1. + (1. - 4. * k * r2).sqrt()),
            Self::Equidistant(k) if r2 > 1e-16 => {
                let t = k * r2.sqrt();
                t.atan() / t
            }
            _ => 1.,
        };
        [x * scale, y * scale]
    }
}

fn transform(h: &Matrix, [x, y]: Point) -> Point {
    let w = h[6] * x + h[7] * y + h[8];
    [
        (h[0] * x + h[1] * y + h[2]) / w,
        (h[3] * x + h[4] * y + h[5]) / w,
    ]
}
fn inverse([a, b, c, d, e, f, g, h, i]: Matrix) -> Result<Matrix> {
    let out = [
        e * i - f * h,
        c * h - b * i,
        b * f - c * e,
        f * g - d * i,
        a * i - c * g,
        c * d - a * f,
        d * h - e * g,
        b * g - a * h,
        a * e - b * d,
    ];
    let det = a * out[0] + b * out[3] + c * out[6];
    if !det.is_finite() || det <= 1e-9 {
        return Err(Fault::InvalidTarget);
    }
    Ok(out.map(|p| p / det))
}
fn normalized([w, h]: [u32; 2], [x, y]: Point) -> Point {
    let (w, h) = (w as f64, h as f64);
    let r = w.hypot(h);
    [(2. * x + 1. - w) / r, (2. * y + 1. - h) / r]
}
fn centered(i: usize) -> Point {
    target::point(i).map(|p| p * 2. - 1.)
}

fn fit(points: &[Point; 25], model: Model) -> Result<(Matrix, f64)> {
    // Bounded normalized coordinates. Pivoted elimination on 32 equations
    // with h[8] fixed at 1. Reject poorly constrained configurations.
    let mut system = [[0.; 9]; 8];
    for (i, p) in points.iter().enumerate() {
        if target::check_point(i) {
            continue;
        }
        let [u, v] = model.correct(*p);
        let [x, y] = centered(i);
        for row in [
            [u, v, 1., 0., 0., 0., -x * u, -x * v, x],
            [0., 0., 0., u, v, 1., -y * u, -y * v, y],
        ] {
            for (dst, m) in system.iter_mut().zip(row) {
                for (d, c) in dst.iter_mut().zip(row) {
                    *d += m * c
                }
            }
        }
    }
    for k in 0..8 {
        let pivot = (k..8)
            .max_by(|a, b| system[*a][k].abs().total_cmp(&system[*b][k].abs()))
            .unwrap();
        system.swap(k, pivot);
        let d = system[k][k];
        if d.abs() < 1e-9 {
            return Err(Fault::InvalidTarget);
        }
        let base = system[k].map(|v| v / d);
        system[k] = base;
        for (i, row) in system.iter_mut().enumerate() {
            if i == k {
                continue;
            }
            let scale = row[k];
            for (v, b) in row.iter_mut().zip(base) {
                *v -= scale * b
            }
        }
    }
    let h = std::array::from_fn(|i| if i == 8 { 1. } else { system[i][8] });
    let mut err = 0.;
    for (i, p) in points.iter().enumerate() {
        if target::check_point(i) {
            continue;
        }
        let [u, v] = transform(&h, model.correct(*p));
        let [x, y] = centered(i);
        err += (u - x).powi(2) + (v - y).powi(2)
    }
    if !err.is_finite() {
        return Err(Fault::InvalidTarget);
    }
    Ok((h, err))
}

#[derive(Clone, Debug)]
pub struct Optics {
    pub(super) original: [u32; 2],
    size: [u32; 2],
    marks: [Point; 25],
    model: Model,
    direct: Matrix,
    reverse: Matrix,
}
impl Optics {
    pub fn from_frame(frame: &Frame, stop: &Stop) -> Result<Self> {
        let mut model = Self::estimate(frame.size(), target::locate(frame, stop)?, stop)?;
        model.original = frame.original;
        Ok(model)
    }
    pub fn estimate(size: [u32; 2], marks: [Point; 25], stop: &Stop) -> Result<Self> {
        super::pixels(size)?;
        if marks.iter().any(|pt| {
            pt.iter()
                .zip(size)
                .any(|(v, n)| !(0.0..n as f64).contains(v))
        }) {
            return Err(Fault::InvalidTarget);
        }
        let points = marks.map(|p| normalized(size, p));
        let mut model = Model::Division(0.);
        let (mut direct, mut best) = fit(&points, model)?;
        for (mut left, mut right, fisheye) in [(-0.65, 0.34, false), (0.05, 1.35, true)] {
            for _ in 0..32 {
                stop.check()?;
                let step = (right - left) / 3.;
                let mut errors = [0.; 2];
                for (err, param) in errors.iter_mut().zip([left + step, right - step]) {
                    let m = if fisheye {
                        Model::Equidistant(param)
                    } else {
                        Model::Division(param)
                    };
                    let (h, e) = fit(&points, m)?;
                    *err = e;
                    if e < best {
                        best = e;
                        model = m;
                        direct = h
                    }
                }
                if errors[0] < errors[1] {
                    right -= step
                } else {
                    left += step
                }
            }
        }
        let reverse = inverse(direct)?;
        let out = Self {
            original: size,
            size,
            marks,
            model,
            direct,
            reverse,
        };
        // Both directions must stay finite and single valued throughout the
        // target. No horizon, folding or mirror correction is allowed.
        for i in 0..25 {
            let [x, y] = centered(i);
            let pixel = out.image(target::point(i));
            if reverse[6] * x + reverse[7] * y + reverse[8] < 1e-6
                || pixel
                    .iter()
                    .zip(size)
                    .any(|(v, n)| !(0.0..n as f64).contains(v))
                || out
                    .fraction(pixel)
                    .iter()
                    .zip(target::point(i))
                    .any(|(a, b)| !a.is_finite() || (a - b).abs() > 1e-7)
            {
                return Err(Fault::InvalidTarget);
            }
        }
        Ok(out)
    }
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
    pub fn model(&self) -> Model {
        self.model
    }
    pub fn marks(&self) -> &[Point; 25] {
        &self.marks
    }
    pub fn fraction(&self, pixel: Point) -> Point {
        transform(
            &self.direct,
            self.model.correct(normalized(self.size, pixel)),
        )
        .map(|p| 0.5 * (1. + p))
    }
    pub fn image(&self, fraction: Point) -> Point {
        let [x, y] = self
            .model
            .distort(transform(&self.reverse, fraction.map(|p| 2. * p - 1.)));
        let [w, h] = self.size.map(f64::from);
        let r = w.hypot(h);
        [(x * r + w - 1.) / 2., (y * r + h - 1.) / 2.]
    }
}

/// Wizard handoff from the lens page to the independent plane checks.
#[derive(Clone, Debug)]
pub struct LensReview {
    pub optics: Optics,
    pub rms_px: f64,
    pub max_px: f64,
}
impl LensReview {
    pub fn inspect(frame: &Frame, stop: &Stop) -> Result<Self> {
        let optics = Optics::from_frame(frame, stop)?;
        let mut sum = 0.;
        let mut max_px: f64 = 0.;
        for (i, p) in optics.marks().iter().enumerate() {
            if target::check_point(i) {
                continue;
            }
            let [u, v] = optics.image(target::point(i));
            let e = (u - p[0]).hypot(v - p[1]);
            sum += e * e;
            max_px = max_px.max(e);
        }
        Ok(Self {
            optics,
            max_px,
            rms_px: (sum / 16.).sqrt(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::simulator::*;
    use super::*;
    #[test]
    fn target_is_printable_and_asymmetric() {
        let svg = target::sheet([400., 415.]).unwrap();
        assert_eq!(svg.matches("<circle ").count(), 25);
        assert!(svg.contains("400mm"));
        assert!(target::sheet([f64::NAN, 1.]).is_err());
    }
    #[test]
    fn rejected_targets_are_not_repaired() {
        let stop = Stop::default();
        for subject in [Subject::Missing, Subject::Glare, Subject::Wood] {
            let frame = Scene {
                size: [640, 480],
                subject,
                ..Scene::default()
            }
            .render(&stop)
            .unwrap();
            assert!(Optics::from_frame(&frame, &stop).is_err());
        }
        let frame = Scene {
            subject: Subject::Target,
            ..Scene::default()
        }
        .render(&stop)
        .unwrap();
        let mirror = Frame::generate(frame.size(), &stop, |[x, y]| {
            let i = (y as usize * 1280 + 1279 - x as usize) * 3;
            frame.rgb()[i..i + 3].try_into().unwrap()
        })
        .unwrap();
        assert!(Optics::from_frame(&mirror, &stop).is_err());
        assert!(Optics::estimate([800, 600], [[50., 50.]; 25], &stop).is_err());
    }
    #[test]
    fn unseen_points_and_tilted_views() {
        let stop = Stop::default();
        for lens in [Lens::Normal, Lens::Wide, Lens::Fish] {
            let scene = Scene {
                lens,
                subject: Subject::Target,
                ..Default::default()
            };
            let measured = LensReview::inspect(&scene.render(&stop).unwrap(), &stop)
                .unwrap()
                .optics;
            let mut max: f64 = 0.;
            for i in 0..25 {
                if !target::check_point(i) {
                    continue;
                }
                let pixel = measured.marks[i];
                let [u, v] = measured.fraction(pixel);
                let [x, y] = scene.ground_truth(pixel).unwrap();
                max = max.max((u * 400. - x).hypot((1. - v) * 415. - y));
            }
            println!("{lens:?} {:?} max {max:.4} mm", measured.model);
            assert!(max < 0.5);
        }
    }
}
