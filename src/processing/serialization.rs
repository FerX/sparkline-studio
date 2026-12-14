//! Host adaptation of the pinned project serializer; engine remains the byte/error oracle.
//! Provenance: core origin cd0f8236d13d5d10504dda18907c4b322615f951, serialize.rs.
use sparkline_engine::serialize::Request;
use std::sync::atomic::{AtomicBool, Ordering};

fn unsigned(output: &mut Vec<u8>, mut value: u32) {
    let mut digits = [0u8; 10];
    let mut position = digits.len();
    loop {
        position -= 1;
        digits[position] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    output.extend_from_slice(&digits[position..]);
}
fn fixed(output: &mut Vec<u8>, value: u32) {
    unsigned(output, value / 1000);
    let fraction = value % 1000;
    output.extend_from_slice(&[
        b'.',
        b'0' + (fraction / 100) as u8,
        b'0' + ((fraction / 10) % 10) as u8,
        b'0' + (fraction % 10) as u8,
    ]);
}
fn signed(output: &mut Vec<u8>, value: i32) {
    if value < 0 {
        output.push(b'-');
    }
    fixed(output, value.unsigned_abs());
}
/// Caller validates motion fields and fallibly reserves 128 bytes for this line/boundary.
pub(super) fn motion_line(output: &mut Vec<u8>, end: [i32; 2], kind: u32, feed: u32, power: u32) {
    output.extend_from_slice(if kind == 0 { b"G0 X" } else { b"G1 X" });
    signed(output, end[0]);
    output.extend_from_slice(b" Y");
    signed(output, end[1]);
    if kind != 0 {
        output.extend_from_slice(b" F");
        fixed(output, feed);
    }
    output.extend_from_slice(b" S");
    unsigned(output, power);
    output.push(b'\n');
}

pub(super) fn serialize(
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
    super::resources::reserve(&mut output, 256)?;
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
        match kind {
            0 if feed == 0 && pwm == 0 => {}
            2 if feed > 0 && feed <= 1_000_000_000 && pwm == 0 => {}
            1 if feed > 0 && feed <= 1_000_000_000 && pwm > 0 && pwm <= request.s_max => {
                powered = true;
            }
            _ => return Err("Invalid prepared motion/feed/power".into()),
        }
        super::resources::reserve(&mut output, 128)?;
        motion_line(&mut output, end, kind, feed, pwm);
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
    super::resources::reserve(&mut output, 6)?;
    output.extend_from_slice(b"M5\nS0\n");
    progress(request.count, request.count);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Geometry};

    fn compare(request: &Request, data: &[u8], cancelled: bool) {
        let mut expected_progress = Vec::new();
        let mut actual_progress = Vec::new();
        let expected = sparkline_engine::serialize::serialize(
            request,
            data,
            &AtomicBool::new(cancelled),
            |a, b| expected_progress.push((a, b)),
        );
        let actual = serialize(request, data, &AtomicBool::new(cancelled), |a, b| {
            actual_progress.push((a, b))
        });
        assert_eq!(actual, expected);
        assert_eq!(actual_progress, expected_progress);
    }

    #[test]
    fn checked_adapter_matches_pinned_bytes_errors_and_progress_304() {
        let mut doc = Document::default();
        doc.add("Square", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let plan = crate::processing::prepare(&doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        let request = Request {
            count: plan.count,
            pixel_bytes: 0,
            boundaries: plan.boundaries.clone(),
            s_max: 1000,
            final_position: plan.final_position,
        };
        compare(&request, &plan.data, false);
        compare(&request, &plan.data, true);
        for index in 0..plan.data.len() {
            for mask in [1, 128, 255] {
                let mut altered = plan.data.clone();
                altered[index] ^= mask;
                compare(&request, &altered, false);
            }
        }
        for count in [0, 1, plan.count + 1, usize::MAX] {
            let mut r = request.clone();
            r.count = count;
            compare(&r, &plan.data, false);
        }
        for max in [0, 1, 100, 1000, 1_000_000, 1_000_001, u32::MAX] {
            let mut r = request.clone();
            r.s_max = max;
            compare(&r, &plan.data, false);
        }
        for boundaries in [
            vec![],
            vec![0],
            vec![plan.count - 1],
            vec![plan.count, plan.count],
            vec![1, plan.count],
        ] {
            let mut r = request.clone();
            r.boundaries = boundaries;
            compare(&r, &plan.data, false);
        }
        let mut r = request.clone();
        r.pixel_bytes = 1;
        compare(&r, &plan.data, false);
        let mut r = request.clone();
        r.final_position = [1, 2];
        compare(&r, &plan.data, false);
        let mut trailing = plan.data.clone();
        trailing.extend_from_slice(&[0; 4]);
        let mut r = request.clone();
        r.pixel_bytes = 4;
        compare(&r, &trailing, false);
    }

    #[test]
    fn adapter_retains_mid_stream_cancellation_checkpoint_304() {
        let count = 10000;
        let mut data = Vec::new();
        let mut cumulative = 0.;
        let mut previous = 0i32;
        for index in 0..count {
            let x = if index % 2 == 0 { 1i32 } else { 2i32 };
            cumulative += f64::from((x - previous).abs());
            data.extend_from_slice(&x.to_le_bytes());
            data.extend_from_slice(&0i32.to_le_bytes());
            data.extend_from_slice(&1u32.to_le_bytes());
            data.extend_from_slice(&1000u32.to_le_bytes());
            data.extend_from_slice(&200u32.to_le_bytes());
            data.extend_from_slice(&0f64.to_le_bytes());
            data.extend_from_slice(&cumulative.to_le_bytes());
            previous = x;
        }
        let request = Request {
            count,
            pixel_bytes: 0,
            boundaries: vec![count],
            s_max: 1000,
            final_position: [previous, 0],
        };
        let run = |host: bool| {
            let token = AtomicBool::new(false);
            let mut events = Vec::new();
            let mut progress = |done, total| {
                events.push((done, total));
                if done >= 4096 {
                    token.store(true, Ordering::Release);
                }
            };
            let result = if host {
                serialize(&request, &data, &token, &mut progress)
            } else {
                sparkline_engine::serialize::serialize(&request, &data, &token, &mut progress)
            };
            (result, events)
        };
        let expected = run(false);
        let actual = run(true);
        assert_eq!(actual, expected);
        assert_eq!(actual.0.unwrap_err(), "Cancelled");
        for record in data.chunks_exact_mut(36) {
            record[8..20].fill(0);
        }
        compare(&request, &data, false);
    }

    #[test]
    fn decimal_ascii_matches_original_signed_and_unsigned_formatting_304() {
        let mut seed = 0x6d2b79f5u32;
        for index in 0..10000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let value = match index {
                0 => 0,
                1 => 1,
                2 => 999,
                3 => 1000,
                4 => u32::MAX,
                5 => i32::MIN as u32,
                _ => seed,
            };
            let mut bytes = Vec::new();
            fixed(&mut bytes, value);
            assert_eq!(
                bytes,
                format!("{}.{:03}", value / 1000, value % 1000).as_bytes()
            );
            bytes.clear();
            signed(&mut bytes, value as i32);
            assert_eq!(
                bytes,
                crate::processing::coordinate_policy::signed_mm(value as i32).as_bytes()
            );
            bytes.clear();
            unsigned(&mut bytes, value);
            assert_eq!(bytes, value.to_string().as_bytes());
        }
    }

    #[test]
    fn direct_motion_lines_match_formatted_placed_reference_304() {
        for end in [
            [0, 0],
            [-1, 1],
            [-10_000_000, 10_000_000],
            [i32::MIN, i32::MAX],
        ] {
            for kind in [0, 1, 2] {
                for feed in [1, 999, 1000, 1_000_000_000] {
                    for power in [0, 1, 1000, 1_000_000] {
                        if kind == 0 && power != 0 {
                            continue;
                        }
                        let mut actual = Vec::new();
                        motion_line(&mut actual, end, kind, feed, power);
                        let xy = format!(
                            "X{} Y{}",
                            crate::processing::coordinate_policy::signed_mm(end[0]),
                            crate::processing::coordinate_policy::signed_mm(end[1])
                        );
                        let expected = if kind == 0 {
                            format!("G0 {xy} S0\n")
                        } else {
                            format!("G1 {xy} F{}.{:03} S{power}\n", feed / 1000, feed % 1000)
                        };
                        assert_eq!(actual, expected.as_bytes());
                        assert!(actual.len() + 3 <= 128);
                    }
                }
            }
        }
    }
}
