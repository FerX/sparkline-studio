//! Host materialization policy, not a process RSS or allocator guarantee.
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const LIMIT: usize = 2 * 1024 * 1024 * 1024;
pub(crate) const EXCEEDED: &str = "Preparation materialization exceeds the 2 GiB work limit";

pub(crate) fn sum(parts: &[usize]) -> Result<usize, String> {
    parts.iter().try_fold(0usize, |total, value| {
        total.checked_add(*value).ok_or_else(|| EXCEEDED.to_owned())
    })
}
pub(crate) fn bytes(count: usize, stride: usize) -> Result<usize, String> {
    count.checked_mul(stride).ok_or_else(|| EXCEEDED.to_owned())
}
pub(crate) fn admit(parts: &[usize]) -> Result<(), String> {
    if sum(parts)? > LIMIT {
        Err(EXCEEDED.into())
    } else {
        Ok(())
    }
}

/// Remaining accounted materialization allowance; not free physical RAM.
pub(crate) fn available(parts: &[usize]) -> Result<usize, String> {
    LIMIT
        .checked_sub(sum(parts)?)
        .ok_or_else(|| EXCEEDED.to_owned())
}

/// Conservative exact-coverage workspace for the pinned 64-bit Rust toolchain.
/// This is a work estimate, excluding allocator metadata and process RSS.
pub(crate) fn shared_coverage_scratch(segments: usize, owners: usize) -> Result<usize, String> {
    sum(&[bytes(segments, 2048)?, bytes(owners, 128)?, 64 * 1024])
}

/// Checked incremental host growth; never perform an infallible large reserve.
pub(crate) fn reserve(data: &mut Vec<u8>, additional: usize) -> Result<(), String> {
    let needed = sum(&[data.len(), additional])?;
    admit(&[needed])?;
    if needed > data.capacity() {
        let target = data
            .capacity()
            .saturating_mul(2)
            .max(4096)
            .max(needed)
            .min(LIMIT);
        data.try_reserve_exact(target - data.len())
            .map_err(|_| "Not enough memory for preparation materialization".to_owned())?;
        admit(&[data.capacity()])?;
    }
    Ok(())
}

pub(crate) fn raster_scratch(
    source_pixels: usize,
    pixels: usize,
    width: usize,
    transformed: bool,
) -> Result<usize, String> {
    // Adjusted source f64, output f64 and optional full diffusion f64 workspace.
    // Reserve diffusion even for grayscale so admission does not depend on a mode guess.
    sum(&[
        bytes(source_pixels, 8)?,
        bytes(pixels, 16)?,
        bytes(width, 24)?,
        if transformed { bytes(pixels, 4)? } else { 0 },
    ])
}

/// Conservative bound: one rapid per row may be omitted by the kernel.
/// Count once across passes. Preserve comparison against span's first sample.
#[cfg(test)]
pub(crate) fn image_motion_bound(
    samples: &[u8],
    width: usize,
    height: usize,
    request: &sparkline_engine::image_plan::ImagePlanRequest,
    cancel: &AtomicBool,
) -> Result<usize, String> {
    image_motion_bound_reported(samples, width, height, request, cancel, |_, _| {})
}

pub(crate) fn image_motion_bound_reported(
    samples: &[u8],
    width: usize,
    height: usize,
    request: &sparkline_engine::image_plan::ImagePlanRequest,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<usize, String> {
    let (minimum, maximum, passes, overscan) = (
        request.minimum,
        request.maximum,
        request.passes,
        request.overscan,
    );
    if width == 0
        || height == 0
        || bytes(bytes(width, height)?, 8)? != samples.len()
        || !minimum.is_finite()
        || !maximum.is_finite()
        || !(0.0..=1.0).contains(&minimum)
        || !(minimum..=1.0).contains(&maximum)
        || !(1..=1000).contains(&passes)
        || !overscan.is_finite()
        || overscan < 0.0
    {
        return Err("Invalid Image admission parameters".into());
    }
    progress(0, height);
    let mut spans = 0usize;
    let mapped = |index: usize| -> Result<f64, String> {
        let dark = f64::from_le_bytes(samples[index * 8..index * 8 + 8].try_into().unwrap());
        if !dark.is_finite() || !(0.0..=1.0).contains(&dark) {
            return Err("Invalid raster sample during resource admission".into());
        }
        Ok(if dark <= 0.0 {
            0.0
        } else {
            minimum + dark * (maximum - minimum)
        })
    };
    for y in 0..height {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let mut x = 0;
        while x < width {
            let value = mapped(y * width + x)?;
            let mut end = x + 1;
            while end < width {
                if end % 1024 == 0 && cancel.load(Ordering::Acquire) {
                    return Err("Cancelled".into());
                }
                if (mapped(y * width + end)? - value).abs() > 1e-12 {
                    break;
                }
                end += 1;
            }
            spans = sum(&[spans, 1])?;
            x = end;
        }
        if (y + 1).is_multiple_of(32) || y + 1 == height {
            progress(y + 1, height);
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    bytes(
        sum(&[spans, bytes(height, if overscan > 0.0 { 3 } else { 1 })?])?,
        passes as usize,
    )
}

pub(crate) fn image_scratch(
    motions: usize,
    pixels: usize,
    width: usize,
    passes: u32,
    samples_capacity: usize,
) -> Result<usize, String> {
    let raw = sum(&[bytes(motions, 36)?, bytes(pixels, 4)?])?;
    // Returned raw vector growth/old-new overlap, separate preview, row span growth,
    // and boundary pairs. These are conservative demand estimates, not RSS.
    sum(&[
        bytes(raw, 3)?,
        bytes(pixels, 4)?,
        bytes(width, 72)?,
        bytes(passes as usize, 48)?,
        samples_capacity,
    ])
}

pub(crate) fn serialized_scratch(motions: usize, boundaries: usize) -> Result<usize, String> {
    // All admitted generated coordinate/feed/power values fit below the existing
    // 127-byte controller line limit. Include every boundary and fixed header/footer.
    bytes(sum(&[bytes(motions, 128)?, bytes(boundaries, 3)?, 512])?, 3)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_coverage_work_is_checked_before_large_materialization_286() {
        let demand = shared_coverage_scratch(10000, 1000).unwrap();
        assert!(demand >= 10000 * 2048);
        assert!(admit(&[demand]).is_ok());
        assert!(admit(&[LIMIT, demand]).is_err());
        assert!(shared_coverage_scratch(usize::MAX, 1).is_err());
        assert!(shared_coverage_scratch(1, usize::MAX).is_err());
    }

    #[test]
    fn remaining_allowance_is_checked_at_zero_boundary_and_overflow_285() {
        assert_eq!(available(&[]).unwrap(), LIMIT);
        assert_eq!(available(&[LIMIT]).unwrap(), 0);
        assert_eq!(available(&[LIMIT - 1, 1]).unwrap(), 0);
        assert!(available(&[LIMIT, 1]).is_err());
        assert!(available(&[usize::MAX, 1]).is_err());
    }

    #[test]
    fn reported_scan_is_monotonic_and_cancellation_stops_before_complete_248() {
        let samples: Vec<u8> = (0..64 * 64).flat_map(|_| 0.5f64.to_le_bytes()).collect();
        let cancel = AtomicBool::new(false);
        let req = sparkline_engine::image_plan::ImagePlanRequest {
            origin: [1., 1.],
            size: [64., 64.],
            rotation: 0.,
            workspace: [400., 400.],
            minimum: 0.,
            maximum: 1.,
            overscan: 0.,
            bidirectional: true,
            feed: 1000,
            power: 1000,
            passes: 1,
        };
        let mut seen = Vec::new();
        let result = image_motion_bound_reported(&samples, 64, 64, &req, &cancel, |done, total| {
            seen.push((done, total));
            if done == 32 {
                cancel.store(true, Ordering::Release);
            }
        });
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert_eq!(seen, [(0, 64), (32, 64)]);
        cancel.store(false, Ordering::Release);
        seen.clear();
        assert_eq!(
            image_motion_bound_reported(&samples, 64, 64, &req, &cancel, |d, t| seen.push((d, t)))
                .unwrap(),
            128
        );
        assert_eq!(seen, [(0, 64), (32, 64), (64, 64)]);
    }

    #[test]
    fn policy_arithmetic_rejects_overflow_and_over_budget_without_allocation() {
        assert!(sum(&[usize::MAX, 1]).is_err());
        assert!(bytes(usize::MAX, 36).is_err());
        assert!(admit(&[LIMIT, 1]).is_err());
        assert!(admit(&[LIMIT]).is_ok());
        let mut data = vec![1, 2, 3];
        assert!(reserve(&mut data, LIMIT).is_err());
        assert_eq!(data, [1, 2, 3]);
    }
    #[test]
    fn span_bound_covers_pinned_kernel_and_capacity_demand() {
        for pattern in 0..4 {
            let values: Vec<f64> = (0..153)
                .map(|i| match pattern {
                    0 => 0.5,
                    1 => (i % 2) as f64,
                    2 => (i / 7 % 4) as f64 / 3.,
                    _ => 0.5 + (i % 3) as f64 * 0.4e-12,
                })
                .collect();
            let samples: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            for passes in [1, 3] {
                for overscan in [0., 0.5] {
                    for bidirectional in [false, true] {
                        let req = sparkline_engine::image_plan::ImagePlanRequest {
                            origin: [10., 10.],
                            size: [1.7, 0.9],
                            rotation: 0.,
                            workspace: [400., 400.],
                            minimum: 0.2,
                            maximum: 0.8,
                            overscan,
                            bidirectional,
                            feed: 1_000_000,
                            power: 1000,
                            passes,
                        };
                        let cancel = AtomicBool::new(false);
                        let bound = image_motion_bound(&samples, 17, 9, &req, &cancel).unwrap();
                        let (raw, stats) = sparkline_engine::image_plan::image_plan(
                            &req,
                            &samples,
                            17,
                            9,
                            &cancel,
                            |_, _| {},
                        )
                        .unwrap();
                        assert!(bound >= stats.count);
                        assert!(
                            image_scratch(bound, 153, 17, passes, samples.capacity()).unwrap()
                                >= raw.capacity() + 153 * 4 + samples.capacity()
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn span_admission_rejects_invalid_and_cancelled_inputs() {
        let sample = 0.5f64.to_le_bytes();
        let c = AtomicBool::new(true);
        let mut req = sparkline_engine::image_plan::ImagePlanRequest {
            origin: [10., 10.],
            size: [1., 1.],
            rotation: 0.,
            workspace: [400., 400.],
            minimum: 0.,
            maximum: 1.,
            overscan: 0.,
            bidirectional: true,
            feed: 1000,
            power: 1000,
            passes: 1,
        };
        assert_eq!(
            image_motion_bound(&sample, 1, 1, &req, &c).unwrap_err(),
            "Cancelled"
        );
        c.store(false, Ordering::Release);
        assert!(image_motion_bound(&sample, 0, 1, &req, &c).is_err());
        assert!(image_motion_bound(&f64::NAN.to_le_bytes(), 1, 1, &req, &c).is_err());
        req.passes = 0;
        assert!(image_motion_bound(&sample, 1, 1, &req, &c).is_err());
    }
}
