//! Calibrations are specific to one physical surface height. Reproject
//! from the canonical bed to the original photo exactly once.
use super::{optics::Optics, target, Fault, Frame, Point, Result, Stop};
use serde::{Deserialize, Serialize};

pub const MAX_RESIDUAL_MM: f64 = 1.;
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    pub mm: Point,
    pub top_mm: f64,
}
impl Surface {
    pub fn validate(self) -> Result<()> {
        if self.mm.iter().any(|a| !(20.0..=3000.).contains(a))
            || !(0.0..=500.).contains(&self.top_mm)
        {
            return Err(Fault::Dimensions);
        }
        Ok(())
    }
    pub fn area(self) -> [Point; 2] {
        [
            self.mm.map(|m| m * target::INSET),
            self.mm.map(|m| m * (1. - target::INSET)),
        ]
    }
}

#[derive(Clone, Debug)]
pub struct Alignment {
    optics: Optics,
    surface: Surface,
    pub offsets: [Point; 9],
    pub rms_mm: f64,
    pub max_mm: f64,
}
impl Alignment {
    pub fn measure(optics: Optics, surface: Surface) -> Result<Self> {
        surface.validate()?;
        let [w, h] = surface.mm;
        let mut offsets = [[0.; 2]; 9];
        let mut max_mm: f64 = 0.;
        let mut sum = 0.;
        for (i, p) in optics.marks().iter().enumerate() {
            let [u, v] = optics.fraction(*p);
            let [x, y] = target::point(i);
            let d = [w * (u - x), h * (y - v)];
            let e = d[0].hypot(d[1]);
            if !e.is_finite() {
                return Err(Fault::InvalidTarget);
            }
            if target::check_point(i) {
                offsets[(i / 10) * 3 + (i % 5) / 2] = d;
                sum += e * e;
                max_mm = max_mm.max(e);
            } else if e > MAX_RESIDUAL_MM {
                return Err(Fault::Inaccurate);
            }
        }
        Ok(Self {
            optics,
            surface,
            offsets,
            rms_mm: (sum / 9.).sqrt(),
            max_mm,
        })
    }
    pub fn accepted(&self) -> bool {
        self.max_mm <= MAX_RESIDUAL_MM
    }
    pub fn surface(&self) -> Surface {
        self.surface
    }
    pub fn optics(&self) -> &Optics {
        &self.optics
    }

    pub fn rectify(&self, frame: &Frame, active: Surface, stop: &Stop) -> Result<Frame> {
        if !self.accepted() {
            return Err(Fault::Inaccurate);
        }
        if self.surface != active
            || frame.size() != self.optics.size()
            || frame.original != self.optics.original
        {
            return Err(Fault::Stale);
        }
        let [w, h] = self.surface.mm;
        let [cols, rows] = frame.size();
        let scale = (1536. / w.max(h))
            .min(f64::from(cols) / w)
            .min(f64::from(rows) / h);
        let size = [w, h].map(|n| (n * scale).round() as u32);
        let mut data = Vec::with_capacity(super::pixels(size)? * 3);
        let fraction = |n: u32, total: u32| {
            target::INSET + (1. - 2. * target::INSET) * (n as f64 + 0.5) / f64::from(total)
        };
        let stride = cols as usize * 3;
        let bytes = frame.rgb();
        for row in 0..size[1] {
            stop.check()?;
            for col in 0..size[0] {
                let [x, y] = self
                    .optics
                    .image([fraction(col, size[0]), fraction(row, size[1])]);
                if !(0.0..f64::from(cols - 1)).contains(&x)
                    || !(0.0..f64::from(rows - 1)).contains(&y)
                {
                    return Err(Fault::InvalidTarget);
                }
                let base = y as usize * stride + x as usize * 3;
                for i in base..base + 3 {
                    let lerp = |j: usize| {
                        f64::from(bytes[j]) * (1. - x.fract()) + f64::from(bytes[j + 3]) * x.fract()
                    };
                    data.push(
                        (lerp(i) * (1. - y.fract()) + lerp(i + stride) * y.fract()).round() as u8,
                    )
                }
            }
        }
        Frame::from_rgb(size, data)
    }
}

/// Persist only measurements. Always refit and reject unrecognized/obsolete
/// records rather than trusting a serialized matrix or a claimed quality.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub surface: Surface,
    pub size: [u32; 2],
    marks: [Point; 25],
}
impl Record {
    pub fn new(plane: &Alignment) -> Result<Self> {
        if !plane.accepted() {
            return Err(Fault::Inaccurate);
        }
        Ok(Self {
            surface: plane.surface,
            size: plane.optics.size(),
            marks: *plane.optics.marks(),
        })
    }
    pub fn restore(&self, active: Surface, size: [u32; 2], stop: &Stop) -> Result<Alignment> {
        if self.size != size || self.surface != active {
            return Err(Fault::Stale);
        }
        let out = Alignment::measure(Optics::estimate(size, self.marks, stop)?, active)?;
        if !out.accepted() {
            return Err(Fault::Inaccurate);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::simulator::*;
    use super::*;
    fn measure(s: Scene, stop: &Stop) -> Alignment {
        let optics = Optics::from_frame(
            &Scene {
                subject: Subject::Target,
                ..s
            }
            .render(stop)
            .unwrap(),
            stop,
        )
        .unwrap();
        Alignment::measure(
            optics,
            Surface {
                mm: s.bed,
                top_mm: s.z,
            },
        )
        .unwrap()
    }
    #[test]
    fn photography_tools_use_the_rectified_frame_instead_of_simulator_geometry() {
        use crate::camera::{
            contour::trace,
            region::Grid,
            registration::{cross, register, NOMINAL},
        };
        let stop = Stop::default();
        let base = Scene {
            z: 0.,
            bed: [400., 400.],
            ..Default::default()
        };
        let alignment = measure(base, &stop);
        let create = |subject| {
            let f = Scene { subject, ..base }.render(&stop).unwrap();
            let rectified = alignment.rectify(&f, alignment.surface(), &stop).unwrap();
            let grid = Grid::new(&rectified, alignment.surface(), 400.);
            (rectified, grid)
        };
        let (sheet, grid) = create(Subject::Print);
        let model = NOMINAL.map(|p| p.map(|v| 400. * v));
        let ground = |[x, y]: Point| {
            let (s, c) = 3_f64.to_radians().sin_cos();
            [
                205. + c * (x - 200.) - s * (y - 200.),
                198. + s * (x - 200.) + c * (y - 200.),
            ]
        };
        let clicked = model.map(|p| {
            let q = ground(p);
            let xy = [0, 1].map(|i| ((q[i] - grid.origin[i]) / grid.step[i]) as u32 + 2);
            cross(&sheet, grid, xy).unwrap()
        });
        let fit = register(model, clicked).unwrap();
        let [x, y] = fit.map([185., 164.]);
        let [a, b] = ground([185., 164.]);
        let error = (x - a).hypot(y - b);
        println!(
            "rectified print: {} degrees, check {:.4} mm, center {error:.4} mm",
            fit.degrees, fit.check
        );
        assert!(error < 0.5 && (fit.degrees - 3.).abs() < 0.2 && fit.check < 1.);
        let (batch, grid) = create(Subject::Batch);
        let map = trace(&batch, grid, 110, true, &[], &stop).unwrap();
        let sample = map
            .pieces
            .iter()
            .position(|p| (p.pose.center[0] - 150.).hypot(p.pose.center[1] - 50.) < 1.)
            .unwrap();
        assert_eq!(map.pieces.len(), 16);
        assert_eq!((0..16).filter(|&j| map.similar(sample, j)).count(), 14);
        let (scrap, grid) = create(Subject::Scrap);
        let map = trace(&scrap, grid, 110, true, &[], &stop).unwrap();
        assert_eq!(map.pieces.len(), 1);
        assert_eq!(map.pieces[0].rings.len(), 2);
        assert!(!map.contains(0, [[80., 100.], [190., 210.]], 1.));
        assert!(map.contains(0, [[60., 60.], [110., 100.]], 1.));
    }
    #[test]
    fn height_specific_fit_and_reprojection() {
        let stop = Stop::default();
        for (z, lens) in [(0., Lens::Normal), (3., Lens::Wide), (10., Lens::Fish)] {
            let s = Scene {
                z,
                lens,
                ..Default::default()
            };
            let a = measure(s, &stop);
            println!("{lens:?} z={z} max={:.4} rms={:.4}", a.max_mm, a.rms_mm);
            assert!(a.max_mm < 0.5);
            let [w, h] = s.bed;
            for k in 0..81 {
                let p = [0.1 + 0.1 * (k % 9) as f64, 0.1 + 0.1 * (k / 9) as f64];
                let [x, y] = s.ground_truth(a.optics.image(p)).unwrap();
                assert!((x - p[0] * w).hypot(y - (1. - p[1]) * h) < 0.5);
            }
            let scene = s.render(&stop).unwrap();
            let rect = a.rectify(&scene, a.surface, &stop).unwrap();
            let [cols, rows] = rect.size();
            let center = ((rows / 2) * cols + cols / 2) as usize * 3;
            assert!(rect.rgb()[center] > 150 && rect.rgb()[center + 2] < 135);
            let mut other = a.surface;
            other.top_mm += 1.;
            assert_eq!(a.rectify(&scene, other, &stop).unwrap_err(), Fault::Stale);
            let mut other_size = scene.clone();
            other_size.original[0] += 1;
            assert_eq!(
                a.rectify(&other_size, a.surface, &stop).unwrap_err(),
                Fault::Stale
            );
            let saved = Record::new(&a).unwrap();
            let json = serde_json::to_string(&saved).unwrap();
            let decoded: Record = serde_json::from_str(&json).unwrap();
            assert_eq!(
                decoded.restore(a.surface, s.size, &stop).unwrap().offsets,
                a.offsets
            );
            assert!(decoded.restore(other, s.size, &stop).is_err());
            assert!(decoded.restore(a.surface, [640, 480], &stop).is_err());
        }
    }
    #[test]
    fn displaced_benchmark_does_not_influence_estimate_or_allow_publication() {
        let stop = Stop::default();
        let a = measure(Default::default(), &stop);
        let mut m = *a.optics.marks();
        m[12][0] += 8.;
        let optics = Optics::estimate(a.optics.size(), m, &stop).unwrap();
        assert_eq!(a.optics.model(), optics.model());
        let invalid = Alignment::measure(optics, a.surface).unwrap();
        assert!(invalid.max_mm > 3.);
        assert!(!invalid.accepted());
        assert_eq!(Record::new(&invalid).unwrap_err(), Fault::Inaccurate);
        assert!(invalid
            .rectify(&Scene::default().render(&stop).unwrap(), a.surface, &stop)
            .is_err())
    }
}
