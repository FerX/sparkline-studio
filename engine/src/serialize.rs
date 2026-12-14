//! Checked serialization of the same immutable packed moves used by Preview.
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub count: usize,
    pub pixel_bytes: usize,
    pub boundaries: Vec<usize>,
    pub s_max: u32,
    pub final_position: [i32; 2],
}

fn fixed(v: u32) -> String {
    format!("{}.{:03}", v / 1000, v % 1000)
}

pub fn serialize(
    request: &Request,
    data: &[u8],
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<u8>, String> {
    let expected = request
        .count
        .checked_mul(36)
        .and_then(|n| n.checked_add(request.pixel_bytes))
        .ok_or("Move size overflow")?;
    if request.count == 0
        || expected != data.len()
        || request.boundaries.is_empty()
        || request.boundaries.last() != Some(&request.count)
        || request.s_max == 0
        || request.s_max > 1_000_000
        || request.boundaries.windows(2).any(|v| v[0] >= v[1])
        || request.boundaries[0] == 0
    {
        return Err("Invalid complete packed plan".into());
    }
    let mut output = Vec::new();
    output.extend_from_slice(b"(SparkLine offline GRBL 1.1h 20190825 M4)\n(Assumed G54 XY start 0 0; no final return)\n(Confirm linear PWM $30 S maximum, $31=0 and $32=1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG0 X0.000 Y0.000 S0\nM4 S0\n");
    let mut current = [0_i32; 2];
    let mut boundary = 0;
    let mut powered = false;
    let mut cumulative = 0.0;
    for (i, r) in data[..request.count * 36].chunks_exact(36).enumerate() {
        if i % 4096 == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            progress(i, request.count);
        }
        let end = [
            i32::from_le_bytes(r[0..4].try_into().unwrap()),
            i32::from_le_bytes(r[4..8].try_into().unwrap()),
        ];
        let kind = u32::from_le_bytes(r[8..12].try_into().unwrap());
        let feed = u32::from_le_bytes(r[12..16].try_into().unwrap());
        let pwm = u32::from_le_bytes(r[16..20].try_into().unwrap());
        let distance = f64::from_le_bytes(r[28..36].try_into().unwrap());
        let length = ((end[0] as f64 - current[0] as f64).powi(2)
            + (end[1] as f64 - current[1] as f64).powi(2))
        .sqrt();
        cumulative += length;
        if end == current
            || end.iter().any(|v| *v < 0 || *v > 10_000_000)
            || !distance.is_finite()
            || (distance - cumulative).abs() > 1e-7_f64.max(cumulative * 1e-12)
        {
            return Err("Invalid or discontinuous packed motion".into());
        }
        let xy = format!("X{} Y{}", fixed(end[0] as u32), fixed(end[1] as u32));
        match kind {
            0 if feed == 0 && pwm == 0 => writeln!(output, "G0 {} S0", xy),
            2 if feed > 0 && feed <= 1_000_000_000 && pwm == 0 => {
                writeln!(output, "G1 {} F{} S0", xy, fixed(feed))
            }
            1 if feed > 0 && feed <= 1_000_000_000 && pwm > 0 && pwm <= request.s_max => {
                powered = true;
                writeln!(output, "G1 {} F{} S{}", xy, fixed(feed), pwm)
            }
            _ => return Err("Invalid prepared motion/feed/power".into()),
        }
        .map_err(|e| e.to_string())?;
        if i + 1 == request.boundaries[boundary] {
            if !powered {
                return Err("Boundary has no powered motion".into());
            }
            output.extend_from_slice(b"S0\n");
            powered = false;
            boundary += 1;
        }
        current = end;
    }
    if current != request.final_position {
        return Err("Conflicting final position".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    output.extend_from_slice(b"M5\nS0\n");
    progress(request.count, request.count);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_partial_plan_before_output() {
        let request = Request {
            count: 1,
            pixel_bytes: 0,
            boundaries: vec![1],
            s_max: 1000,
            final_position: [1, 1],
        };
        assert!(serialize(&request, &[0; 35], &AtomicBool::new(false), |_, _| {}).is_err());
    }
}
