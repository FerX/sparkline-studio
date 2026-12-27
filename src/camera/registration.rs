//! Three independent correspondences for a rotation + translation, one for validation.
use super::{region::Grid, Fault, Frame, Point, Result};
pub const NOMINAL: [Point; 4] = [[0.18, 0.18], [0.8, 0.2], [0.76, 0.81], [0.22, 0.72]];
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub degrees: f64,
    pub delta: Point,
    pub residual: f64,
    pub check: f64,
}
impl Fit {
    pub fn map(&self, [x, y]: Point) -> Point {
        let (s, c) = self.degrees.to_radians().sin_cos();
        [c * x - s * y + self.delta[0], s * x + c * y + self.delta[1]]
    }
}
fn dist(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
pub fn register(model: [Point; 4], measured: [Point; 4]) -> Result<Fit> {
    if model
        .iter()
        .chain(&measured)
        .flatten()
        .any(|v| !v.is_finite())
    {
        return Err(Fault::Format);
    }
    let triangle =
        |[a, b, c, _]: [Point; 4]| (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
    let area = triangle(model);
    if area.abs() < 100. || area * triangle(measured) <= 0. {
        return Err(Fault::InvalidTarget);
    }
    for i in 0..4 {
        for j in i + 1..4 {
            let d = dist(model[i], model[j]);
            if d < 10. || (d - dist(measured[i], measured[j])).abs() > 1. {
                return Err(Fault::Inaccurate);
            }
        }
        // Every mark must have a distinct distance signature, so a symmetric
        // permutation cannot produce a second convincing solution.
        let signature = |k: usize| {
            let mut v = model.map(|p| dist(model[k], p));
            v.sort_by(f64::total_cmp);
            v
        };
        for j in i + 1..4 {
            if signature(i)
                .into_iter()
                .zip(signature(j))
                .all(|(a, b)| (a - b).abs() <= 2.)
            {
                return Err(Fault::InvalidTarget);
            }
        }
    }
    let mean = |p: [Point; 4]| [0, 1].map(|i| (p[0][i] + p[1][i] + p[2][i]) / 3.);
    let (a, b) = (mean(model), mean(measured));
    let (mut dot, mut cross, mut norm) = (0., 0., 0.);
    for i in 0..3 {
        let [x, y] = [0, 1].map(|j| model[i][j] - a[j]);
        let [u, v] = [0, 1].map(|j| measured[i][j] - b[j]);
        dot += x * u + y * v;
        cross += x * v - y * u;
        norm += x * x + y * y;
    }
    if (dot.hypot(cross) / norm - 1.).abs() > 0.003 {
        return Err(Fault::Inaccurate);
    }
    let mut fit = Fit {
        degrees: cross.atan2(dot).to_degrees(),
        delta: [0.; 2],
        residual: 0.,
        check: 0.,
    };
    let rotated = fit.map(a);
    fit.delta = [0, 1].map(|i| b[i] - rotated[i]);
    let err = |i: usize| dist(fit.map(model[i]), measured[i]);
    let residual = err(0).max(err(1)).max(err(2));
    let check = err(3);
    if !(residual <= 1. && check <= 1.) {
        return Err(Fault::Inaccurate);
    }
    fit.residual = residual;
    fit.check = check;
    Ok(fit)
}

/// Snap one operator pick to a small isolated dark cross. Bounded local
/// sampling only. Do not treat a click on blank paper as a measurement.
pub fn cross(frame: &Frame, grid: Grid, [x, y]: [u32; 2]) -> Result<Point> {
    let [w, h] = grid.dims.map(|v| v as i32);
    let (x, y) = (x as i32, y as i32);
    if frame.size() != grid.dims || x < 0 || y < 0 || x >= w || y >= h {
        return Err(Fault::Dimensions);
    }
    let dark = |a: i32, b: i32| {
        if a < 0 || a >= w || b < 0 || b >= h {
            return false;
        }
        let k = ((b * w + a) * 3) as usize;
        frame.rgb()[k..k + 3].iter().all(|v| *v < 112)
    };
    let nearby = |r: i32| (y - r..=y + r).flat_map(move |b| (x - r..=x + r).map(move |a| (a, b)));
    let seed = nearby(10)
        .filter(|&(a, b)| dark(a, b))
        .min_by_key(|&(a, b)| (x - a).pow(2) + (y - b).pow(2))
        .ok_or(Fault::InvalidTarget)?;
    let mut visit = vec![seed];
    let mut used = std::collections::BTreeSet::new();
    let (mut l, mut r, mut t, mut bottom) = (w, 0, h, 0);
    let mut m = [0.; 2];
    while let Some((a, b)) = visit.pop() {
        if !dark(a, b) || !used.insert((a, b)) {
            continue;
        }
        if a <= 0
            || b <= 0
            || a >= w - 1
            || b >= h - 1
            || (a - x).abs() > 60
            || (b - y).abs() > 60
            || used.len() > 4096
        {
            return Err(Fault::InvalidTarget);
        }
        l = l.min(a);
        r = r.max(a);
        t = t.min(b);
        bottom = bottom.max(b);
        m[0] += a as f64;
        m[1] += b as f64;
        visit.extend([(a - 1, b), (a + 1, b), (a, b - 1), (a, b + 1)]);
    }
    let (dx, dy) = (r - l + 1, bottom - t + 1);
    let count = used.len() as f64;
    let [cx, cy] = m.map(|v| v / count);
    // A diagonal stripe can have the same box and ink coverage as a cross.
    // Require two significant axes regardless of the orientation of the paper.
    let mut moment = [0.; 3];
    // The fourth angular harmonic gives both perpendicular axes modulo 90°.
    let (mut cos4, mut sin4) = (0., 0.);
    let mut radius_sq: f64 = 0.;
    for &(a, b) in &used {
        let (u, v) = (a as f64 - cx, b as f64 - cy);
        radius_sq = radius_sq.max(u * u + v * v);
        let (a2, b2) = (u * u - v * v, 2. * u * v);
        cos4 += a2 * a2 - b2 * b2;
        sin4 += 2. * a2 * b2;
        moment[0] += u * u;
        moment[1] += v * v;
        moment[2] += u * v;
    }
    let [xx, yy, xy] = moment;
    if (xx - yy).hypot(2. * xy) > 0.42 * (xx + yy)
        || dx.min(dy) < 5
        || dx.max(dy) * 2 > dx.min(dy) * 3
        || !(0.08..0.66).contains(&(count / (dx * dy) as f64))
        || (cx - (r + l) as f64 * 0.5).abs() > 1.5
        || (cy - (bottom + t) as f64 * 0.5).abs() > 1.5
        || !dark(cx.round() as i32, cy.round() as i32)
    {
        return Err(Fault::InvalidTarget);
    }
    // A filled diamond has the same centroid and moments as a cross.
    // Sample two distances per arm and require clear gaps well inside its tips.
    let (mut s, mut c) = (sin4.atan2(cos4) / 4.).sin_cos();
    let radius = radius_sq.sqrt();
    let ink_at = |u: f64, v: f64| {
        used.contains(&(
            (cx + radius * u).round() as i32,
            (cy + radius * v).round() as i32,
        ))
    };
    for _ in 0..4 {
        if !ink_at(c * 0.50, s * 0.50)
            || !ink_at(c * 0.75, s * 0.75)
            || ink_at((c - s) * 0.43, (s + c) * 0.43)
        {
            return Err(Fault::InvalidTarget);
        }
        (c, s) = (-s, c);
    }
    Ok([0, 1].map(|i| grid.origin[i] + (m[i] / count + 0.5) * grid.step[i]))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Stop;
    #[test]
    fn fit_uses_only_three_and_refuses_mirror_scale_swaps_and_an_unsafe_fourth() {
        let model = NOMINAL.map(|p| p.map(|v| v * 400.));
        let ground = Fit {
            degrees: 4.,
            delta: [11., -2.],
            check: 0.,
            residual: 0.,
        };
        let pts = model.map(|p| ground.map(p));
        let mut shifted = pts;
        shifted[3][1] += 0.55;
        let fit = register(model, shifted).unwrap();
        assert!((fit.check - 0.55).abs() < 0.001 && fit.residual < 0.001);
        assert!(dist(fit.map([160., 125.]), ground.map([160., 125.])) < 0.001);
        shifted[3][1] += 1.;
        assert!(register(model, shifted).is_err());
        assert!(register(model, pts.map(|p| [400. - p[0], p[1]])).is_err());
        assert!(register(model, pts.map(|p| p.map(|v| v * 1.01))).is_err());
        let mut swapped = pts;
        swapped.swap(1, 2);
        assert!(register(model, swapped).is_err());
        let square = [[1., 1.], [100., 1.], [100., 100.], [1., 100.]];
        assert!(register(square, square).is_err());
    }
    #[test]
    fn a_single_diagonal_stroke_is_not_a_registration_cross() {
        let f = Frame::generate([100, 100], &Stop::default(), |[x, y]| {
            let bar = (x - y).abs() <= 1. && (x + y - 100.).abs() < 20.;
            [if bar { 0 } else { 240 }; 3]
        })
        .unwrap();
        let grid = Grid {
            origin: [0., 0.],
            step: [0.5; 2],
            dims: f.size(),
        };
        assert!(cross(&f, grid, [50, 50]).is_err());
    }
    #[test]
    fn quality867_cross_requires_arms_and_gaps_at_any_rotation() {
        for (radius, half_width) in [(9., 1.), (14., 1.), (14., 2.), (23., 4.)] {
            for angle in [0_f64, 6., 23., 45., 68., 87.] {
                let (s, c) = angle.to_radians().sin_cos();
                for shape in ["cross", "diamond", "disc", "bar"] {
                    let frame = Frame::generate([100, 100], &Stop::default(), |[x, y]| {
                        let (x, y) = (x - 50., y - 50.);
                        let (u, v) = ((c * x + s * y).abs(), (c * y - s * x).abs());
                        let black = match shape {
                            "diamond" => u + v <= radius,
                            "disc" => u.hypot(v) <= radius,
                            "bar" => u <= radius && v <= half_width,
                            _ => u.max(v) <= radius && u.min(v) <= half_width,
                        };
                        [if black { 0 } else { 255 }; 3]
                    })
                    .unwrap();
                    let grid = Grid {
                        origin: [0.; 2],
                        step: [0.1; 2],
                        dims: frame.size(),
                    };
                    assert_eq!(
                        cross(&frame, grid, [52, 48]).is_ok(),
                        shape == "cross",
                        "{shape} {radius} {angle}"
                    );
                }
            }
        }
    }

    #[test]
    fn missing_marker_and_solid_square_cannot_be_substituted_for_a_cross() {
        let f = Frame::generate([100, 100], &Stop::default(), |[x, y]| {
            let (a, b) = ((x - 30.).abs(), (y - 30.).abs());
            [if a.max(b) <= 9. && a.min(b) <= 1. || (x - 72.).abs() < 9. && (y - 72.).abs() < 9. {
                0
            } else {
                240
            }; 3]
        })
        .unwrap();
        let grid = Grid {
            origin: [0., 0.],
            step: [0.5; 2],
            dims: f.size(),
        };
        assert_eq!(cross(&f, grid, [34, 34]).unwrap(), [15.25, 15.25]);
        assert!(cross(&f, grid, [75, 75]).is_err());
        assert!(cross(&f, grid, [30, 60]).is_err());
    }
}
