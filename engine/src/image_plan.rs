//! Complete integer-grid Image moves. Transport and CAD identities stay outside.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImagePlanRequest {
    pub origin: [f64; 2],
    pub size: [f64; 2],
    pub rotation: f64,
    pub workspace: [f64; 2],
    pub minimum: f64,
    pub maximum: f64,
    pub overscan: f64,
    pub bidirectional: bool,
    pub feed: u32,
    pub power: u32,
    pub passes: u32,
}

#[derive(Debug, Serialize)]
pub struct ImagePlanStats {
    pub count: usize,
    pub powered_count: usize,
    pub powered_bounds: [i32; 4],
    pub motion_bounds: [i32; 4],
    pub powered_length: f64,
    pub travel_length: f64,
    pub rapid_length: f64,
    pub feed_seconds: f64,
    pub final_position: [i32; 2],
    pub boundaries: Vec<[usize; 2]>,
}

// Equivalent decimal rounding to Decimal(str(value))*scale, ROUND_HALF_UP.
// Fast path is certified away from half-integers; ambiguous ties use shortest
// decimal digits rather than binary arithmetic to decide the rounded integer.
fn quantize(value: f64, scale: i64) -> Result<i32, String> {
    if !value.is_finite() || value.abs() > 10000.0 {
        return Err("Invalid finalized coordinate".into());
    }
    let scaled = value * scale as f64;
    if (scaled.abs().fract() - 0.5).abs() > 1e-7 {
        return Ok(scaled.round() as i32);
    }
    let text = value.abs().to_string();
    let mut digits: i128 = 0;
    let mut decimals = 0_i32;
    let mut fractional = false;
    // Rust's shortest representation for this admitted range is fixed decimal.
    for byte in text.bytes() {
        if byte == b'.' {
            fractional = true;
            continue;
        }
        if !byte.is_ascii_digit() {
            return Err("Unsupported decimal coordinate".into());
        }
        digits = digits
            .checked_mul(10)
            .and_then(|v| v.checked_add((byte - b'0') as i128))
            .ok_or("Decimal overflow")?;
        if fractional {
            decimals += 1;
        }
    }
    let denominator = 10_i128
        .checked_pow(decimals as u32)
        .ok_or("Decimal overflow")?;
    let numerator = digits * scale as i128;
    let result = (numerator + denominator / 2) / denominator;
    i32::try_from(if value < 0.0 { -result } else { result })
        .map_err(|_| "Coordinate overflow".into())
}

fn power(value: f64, maximum: u32) -> Result<u32, String> {
    // Same decimal rounding; controller S can be larger than coordinate range.
    if !value.is_finite() || !(0.0..=1.0).contains(&value) || maximum > 1_000_000 {
        return Err("Invalid raster power".into());
    }
    Ok(quantize(value, maximum as i64)? as u32)
}

pub fn image_plan(
    req: &ImagePlanRequest,
    samples: &[u8],
    width: usize,
    height: usize,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<(Vec<u8>, ImagePlanStats), String> {
    if width == 0
        || height == 0
        || width.checked_mul(height).and_then(|n| n.checked_mul(8)) != Some(samples.len())
        || req
            .origin
            .iter()
            .chain(req.size.iter())
            .chain(req.workspace.iter())
            .any(|v| !v.is_finite())
        || req
            .size
            .iter()
            .chain(req.workspace.iter())
            .any(|v| *v <= 0.0)
        || !req.rotation.is_finite()
        || !req.overscan.is_finite()
        || req.overscan < 0.0
        || !req.minimum.is_finite()
        || !req.maximum.is_finite()
        || !(0.0..=1.0).contains(&req.minimum)
        || !(req.minimum..=1.0).contains(&req.maximum)
        || req.feed == 0
        || req.feed > 1_000_000_000
        || req.passes == 0
        || req.passes > 1000
        || req.power == 0
        || req.power > 1_000_000
    {
        return Err("Invalid Image plan parameters".into());
    }
    let mut data = Vec::new();
    let mut preview = vec![0_u32; width * height];
    let mut stats = ImagePlanStats {
        count: 0,
        powered_count: 0,
        powered_bounds: [0; 4],
        motion_bounds: [0; 4],
        powered_length: 0.0,
        travel_length: 0.0,
        rapid_length: 0.0,
        feed_seconds: 0.0,
        final_position: [0; 2],
        boundaries: Vec::new(),
    };
    let mut current = [0_i32; 2];
    let mut cumulative = 0.0;
    let angle = req.rotation.to_radians();
    let (s, c) = angle.sin_cos();
    let point = |x: f64, y: f64| -> Result<[i32; 2], String> {
        let (x, y) = if req.rotation == 0.0 {
            (x, y)
        } else {
            let (lx, ly) = (x - req.origin[0], y - req.origin[1]);
            (
                req.origin[0] + c * lx - s * ly,
                req.origin[1] + s * lx + c * ly,
            )
        };
        let q = [quantize(x, 1000)?, quantize(y, 1000)?];
        if q[0] < 0
            || q[1] < 0
            || q[0] as f64 > req.workspace[0] * 1000.0
            || q[1] as f64 > req.workspace[1] * 1000.0
        {
            return Err("Raster exceeds the available workspace".into());
        }
        Ok(q)
    };
    let mut append =
        |end: [i32; 2], kind: u32, segment: u32, pass: u32, pwm: u32| -> Result<(), String> {
            if end == current {
                return Err(
                    "Raster pixels do not survive 0.001 mm output precision; reduce density."
                        .into(),
                );
            }
            let distance = ((end[0] as f64 - current[0] as f64).powi(2)
                + (end[1] as f64 - current[1] as f64).powi(2))
            .sqrt();
            cumulative += distance;
            for p in [current, end] {
                stats.motion_bounds[0] = stats.motion_bounds[0].min(p[0]);
                stats.motion_bounds[1] = stats.motion_bounds[1].min(p[1]);
                stats.motion_bounds[2] = stats.motion_bounds[2].max(p[0]);
                stats.motion_bounds[3] = stats.motion_bounds[3].max(p[1]);
                if kind == 1 {
                    if stats.powered_count == 0 {
                        stats.powered_bounds = [p[0], p[1], p[0], p[1]];
                    }
                    stats.powered_bounds[0] = stats.powered_bounds[0].min(p[0]);
                    stats.powered_bounds[1] = stats.powered_bounds[1].min(p[1]);
                    stats.powered_bounds[2] = stats.powered_bounds[2].max(p[0]);
                    stats.powered_bounds[3] = stats.powered_bounds[3].max(p[1]);
                    // Mark initialization before the second endpoint is folded in.
                    if stats.powered_count == 0 {
                        stats.powered_count = 1;
                    }
                }
            }
            if kind == 1 {
                stats.powered_length += distance / 1000.0;
            } else {
                stats.travel_length += distance / 1000.0;
            }
            if kind == 0 {
                stats.rapid_length += distance / 1000.0;
            } else {
                stats.feed_seconds += distance / req.feed as f64 * 60.0;
            }
            data.try_reserve(36).map_err(|_| "Move allocation failed")?;
            data.extend_from_slice(&end[0].to_le_bytes());
            data.extend_from_slice(&end[1].to_le_bytes());
            for value in [
                kind,
                if kind == 0 { 0 } else { req.feed },
                pwm,
                segment,
                pass,
            ] {
                data.extend_from_slice(&value.to_le_bytes());
            }
            data.extend_from_slice(&cumulative.to_le_bytes());
            stats.count += 1;
            current = end;
            Ok(())
        };
    let pixel_width = req.size[0] / width as f64;
    let pixel_height = req.size[1] / height as f64;
    let sample = |x: usize, y: usize| -> f64 {
        let i = (y * width + x) * 8;
        let dark = f64::from_le_bytes(samples[i..i + 8].try_into().unwrap());
        if dark <= 0.0 {
            0.0
        } else {
            req.minimum + dark * (req.maximum - req.minimum)
        }
    };
    let mut count = 0_usize;
    let mut position = [0_i32; 2];
    for pass in 1..=req.passes {
        let mut segment = 0;
        for y in 0..height {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            if y % 32 == 0 {
                progress(
                    (pass as usize - 1) * height + y,
                    req.passes as usize * height,
                );
            }
            let reverse = req.bidirectional && y % 2 == 1;
            let ym = req.origin[1] + req.size[1] - (y as f64 + 0.5) * pixel_height;
            let left = req.origin[0];
            let right = left + req.size[0];
            let start = point(
                if reverse {
                    right + req.overscan
                } else {
                    left - req.overscan
                },
                ym,
            )?;
            if position != start {
                append(start, 0, 0, pass, 0)?;
                count += 1;
            }
            position = start;
            let mut spans = Vec::new();
            let mut x = 0;
            while x < width {
                if x % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let value = sample(x, y);
                let mut end = x + 1;
                while end < width && (sample(end, y) - value).abs() <= 1e-12 {
                    end += 1;
                }
                spans.push((x, end, value));
                x = end;
            }
            if reverse {
                spans.reverse();
            }
            if req.overscan > 0.0 {
                segment += 1;
                position = point(if reverse { right } else { left }, ym)?;
                append(position, 2, segment, pass, 0)?;
                count += 1;
            }
            for (a, b, value) in spans {
                segment += 1;
                let start = point(left + if reverse { b } else { a } as f64 * pixel_width, ym)?;
                if start != position {
                    return Err("Raster row spans must be continuous".into());
                }
                position = point(left + if reverse { a } else { b } as f64 * pixel_width, ym)?;
                let pwm = power(value, req.power)?;
                if pass == 1 {
                    preview[y * width + a..y * width + b].fill(pwm);
                }
                append(position, if pwm > 0 { 1 } else { 2 }, segment, pass, pwm)?;
                count += 1;
            }
            if req.overscan > 0.0 {
                segment += 1;
                position = point(
                    if reverse {
                        left - req.overscan
                    } else {
                        right + req.overscan
                    },
                    ym,
                )?;
                append(position, 2, segment, pass, 0)?;
                count += 1;
            }
        }
    }
    // Boundaries are inexpensive to recover from packed pass indices.
    let mut start = 0;
    let mut previous = 1;
    stats.powered_count = 0;
    for (i, record) in data.chunks_exact(36).enumerate() {
        let pass = u32::from_le_bytes(record[24..28].try_into().unwrap());
        if pass != previous {
            stats.boundaries.push([start, i]);
            start = i;
            previous = pass;
        }
        if u32::from_le_bytes(record[8..12].try_into().unwrap()) == 1 {
            stats.powered_count += 1;
        }
    }
    stats.boundaries.push([start, count]);
    stats.final_position = position;
    if stats.powered_count == 0 {
        return Err("Raster plan has no powered motion".into());
    }
    for value in preview {
        data.extend_from_slice(&value.to_le_bytes());
    }
    Ok((data, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_ties_follow_reference() {
        assert_eq!(quantize(1.2345, 1000).unwrap(), 1235);
        assert_eq!(quantize(-1.2345, 1000).unwrap(), -1235);
        assert_eq!(quantize(0.0005, 1000).unwrap(), 1);
        assert_eq!(quantize(0.00049999999999999, 1000).unwrap(), 0);
    }
}
