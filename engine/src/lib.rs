//! Plain-data raster kernels. No FreeCAD, Qt, filesystem or machine ownership.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

pub const PROTOCOL: u32 = 1;
pub mod image_plan;
pub mod serialize;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RasterRequest {
    pub source_width: usize,
    pub source_height: usize,
    pub width: usize,
    pub height: usize,
    pub brightness: f64,
    pub contrast: f64,
    pub gamma: f64,
    pub negative: bool,
    pub alpha_mode: String,
    pub alpha_cutoff: f64,
    #[serde(default = "grayscale")]
    pub mode: String,
    #[serde(default = "threshold")]
    pub threshold: f64,
}

fn grayscale() -> String {
    "grayscale".into()
}
fn threshold() -> f64 {
    0.5
}

fn clamp(v: f64) -> f64 {
    let v = v.clamp(0.0, 1.0);
    if v < 1e-15 {
        0.0
    } else if v > 1.0 - 1e-15 {
        1.0
    } else {
        v
    }
}

impl RasterRequest {
    pub fn validate(&self, len: usize) -> Result<(), String> {
        let expected = self
            .source_width
            .checked_mul(self.source_height)
            .and_then(|n| n.checked_mul(4))
            .ok_or("Source size overflow")?;
        let output = self
            .width
            .checked_mul(self.height)
            .and_then(|n| n.checked_mul(8))
            .ok_or("Output size overflow")?;
        if expected != len || expected == 0 || output == 0 || output > isize::MAX as usize {
            return Err("Raster dimensions do not match source bytes".into());
        }
        if !self.brightness.is_finite()
            || !(-1.0..=1.0).contains(&self.brightness)
            || !self.contrast.is_finite()
            || !(-0.99..=0.99).contains(&self.contrast)
            || !self.gamma.is_finite()
            || !(0.1..=10.0).contains(&self.gamma)
            || !self.alpha_cutoff.is_finite()
            || !(0.0..=1.0).contains(&self.alpha_cutoff)
            || !["composite_white", "mask", "ignore"].contains(&self.alpha_mode.as_str())
        {
            return Err("Invalid raster adjustments".into());
        }
        if ![
            "grayscale",
            "threshold",
            "ordered",
            "floyd_steinberg",
            "atkinson",
            "stucki",
        ]
        .contains(&self.mode.as_str())
            || !self.threshold.is_finite()
            || !(0.0..=1.0).contains(&self.threshold)
        {
            return Err("Invalid raster processing mode".into());
        }
        Ok(())
    }

    fn darkness(&self, p: &[u8]) -> f64 {
        let alpha = p[3] as f64 / 255.0;
        if self.alpha_mode == "mask" && alpha < self.alpha_cutoff {
            return 0.0;
        }
        let mut l = (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.0;
        if self.alpha_mode == "composite_white" {
            l = l * alpha + (1.0 - alpha);
        }
        l = clamp(l + self.brightness);
        l = clamp((l - 0.5) * ((1.0 + self.contrast) / (1.0 - self.contrast)) + 0.5);
        l = clamp(l.powf(1.0 / self.gamma));
        let dark = 1.0 - l;
        if self.negative {
            1.0 - dark
        } else {
            dark
        }
    }
}

/// Produces complete immutable-by-transfer top-down binary64 darkness samples.
/// Cancellation is checked within each row and never returns a partial buffer.
pub fn raster(
    req: &RasterRequest,
    rgba: &[u8],
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<u8>, String> {
    req.validate(rgba.len())?;
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            Err("Cancelled".to_string())
        } else {
            Ok(())
        }
    };
    let mut adjusted = Vec::new();
    adjusted
        .try_reserve_exact(req.source_width * req.source_height)
        .map_err(|_| "Source allocation failed")?;
    for (i, p) in rgba.chunks_exact(4).enumerate() {
        if i % 4096 == 0 {
            check()?;
        }
        adjusted.push(req.darkness(p));
    }
    let mut out = Vec::new();
    out.try_reserve_exact(req.width * req.height * 8)
        .map_err(|_| "Result allocation failed")?;
    let mut columns = Vec::with_capacity(req.width);
    for x in 0..req.width {
        let sx = (x as f64 + 0.5) * req.source_width as f64 / req.width as f64 - 0.5;
        let x0 = sx.floor().clamp(0.0, (req.source_width - 1) as f64) as usize;
        columns.push((
            x0,
            (x0 + 1).min(req.source_width - 1),
            (sx - x0 as f64).clamp(0.0, 1.0),
        ));
    }
    let total = req.height * if req.mode == "grayscale" { 1 } else { 2 };
    for y in 0..req.height {
        check()?;
        if y % 32 == 0 {
            progress(y, total);
        }
        let sy = (y as f64 + 0.5) * req.source_height as f64 / req.height as f64 - 0.5;
        let y0 = sy.floor().clamp(0.0, (req.source_height - 1) as f64) as usize;
        let y1 = (y0 + 1).min(req.source_height - 1);
        let fy = (sy - y0 as f64).clamp(0.0, 1.0);
        for (x, &(x0, x1, fx)) in columns.iter().enumerate() {
            if x % 1024 == 0 {
                check()?;
            }
            let value = if req.width == req.source_width && req.height == req.source_height {
                adjusted[y * req.source_width + x]
            } else {
                let top = adjusted[y0 * req.source_width + x0] * (1.0 - fx)
                    + adjusted[y0 * req.source_width + x1] * fx;
                let bottom = adjusted[y1 * req.source_width + x0] * (1.0 - fx)
                    + adjusted[y1 * req.source_width + x1] * fx;
                top * (1.0 - fy) + bottom * fy
            };
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err("Invalid processed pixel".into());
            }
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    if req.mode == "threshold" || req.mode == "ordered" {
        let matrix = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        for y in 0..req.height {
            check()?;
            if y % 32 == 0 {
                progress(req.height + y, total);
            }
            for x in 0..req.width {
                let i = (y * req.width + x) * 8;
                let value = f64::from_le_bytes(out[i..i + 8].try_into().unwrap());
                let on = if req.mode == "threshold" {
                    value >= 1.0 - req.threshold
                } else {
                    value > (matrix[y % 4][x % 4] as f64 + 0.5) / 16.0
                };
                out[i..i + 8].copy_from_slice(&(if on { 1.0_f64 } else { 0.0_f64 }).to_le_bytes());
            }
        }
    } else if req.mode != "grayscale" {
        let (weights, divisor): (&[(isize, usize, f64)], f64) = match req.mode.as_str() {
            "floyd_steinberg" => (&[(1, 0, 7.0), (-1, 1, 3.0), (0, 1, 5.0), (1, 1, 1.0)], 16.0),
            "atkinson" => (
                &[
                    (1, 0, 1.0),
                    (2, 0, 1.0),
                    (-1, 1, 1.0),
                    (0, 1, 1.0),
                    (1, 1, 1.0),
                    (0, 2, 1.0),
                ],
                8.0,
            ),
            "stucki" => (
                &[
                    (1, 0, 8.0),
                    (2, 0, 4.0),
                    (-2, 1, 2.0),
                    (-1, 1, 4.0),
                    (0, 1, 8.0),
                    (1, 1, 4.0),
                    (2, 1, 2.0),
                    (-2, 2, 1.0),
                    (-1, 2, 2.0),
                    (0, 2, 4.0),
                    (1, 2, 2.0),
                    (2, 2, 1.0),
                ],
                42.0,
            ),
            _ => return Err("Unsupported diffusion mode".into()),
        };
        let mut work: Vec<f64> = out
            .chunks_exact(8)
            .map(|v| f64::from_le_bytes(v.try_into().unwrap()))
            .collect();
        for y in 0..req.height {
            check()?;
            if y % 32 == 0 {
                progress(req.height + y, total);
            }
            for x in 0..req.width {
                if x % 1024 == 0 {
                    check()?;
                }
                let i = y * req.width + x;
                let old = clamp(work[i]);
                let new = if old >= 0.5 { 1.0_f64 } else { 0.0_f64 };
                let error = old - new;
                out[i * 8..i * 8 + 8].copy_from_slice(&new.to_le_bytes());
                for &(dx, dy, weight) in weights {
                    let nx = x as isize + dx;
                    let ny = y + dy;
                    if nx >= 0 && (nx as usize) < req.width && ny < req.height {
                        work[ny * req.width + nx as usize] += error * weight / divisor;
                    }
                }
            }
        }
    }
    check()?;
    progress(total, total);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> RasterRequest {
        RasterRequest {
            source_width: 2,
            source_height: 1,
            width: 2,
            height: 1,
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            negative: false,
            alpha_mode: "composite_white".into(),
            alpha_cutoff: 0.01,
            mode: grayscale(),
            threshold: threshold(),
        }
    }
    #[test]
    fn exact_black_white() {
        let output = raster(
            &request(),
            &[0, 0, 0, 255, 255, 255, 255, 255],
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(
            output,
            [1.0_f64.to_le_bytes(), 0.0_f64.to_le_bytes()].concat()
        );
    }
    #[test]
    fn cancellation_has_no_partial_result() {
        assert_eq!(
            raster(&request(), &[0; 8], &AtomicBool::new(true), |_, _| {}).unwrap_err(),
            "Cancelled"
        );
    }
    #[test]
    fn invalid_input_rejected() {
        assert!(request().validate(7).is_err());
        let mut r = request();
        r.gamma = f64::NAN;
        assert!(r.validate(8).is_err());
    }
}
