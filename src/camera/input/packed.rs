use super::*;

// MF RGB32 uses BGRX byte order. A negative stride means bottom-up storage.
#[cfg(any(windows, test))]
pub(super) fn bgrx(data: &[u8], size: [u32; 2], stride: i32) -> Result<Frame> {
    let count = pixels(size)?;
    let row = size[0] as usize * 4;
    let pitch = stride.unsigned_abs() as usize;
    let height = size[1] as usize;
    if pitch < row || pitch.checked_mul(height) != Some(data.len()) {
        return Err(Fault::Format);
    }
    let mut out = Vec::with_capacity(count * 3);
    for y in 0..height {
        let start = (if stride < 0 { height - y - 1 } else { y }) * pitch;
        for px in data[start..start + row].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    Frame::from_rgb(size, out)
}

#[test]
fn padded_flipped_and_incomplete_camera_buffers() {
    let mut bytes = vec![0; 260 * 64];
    bytes[0..4].copy_from_slice(&[3, 2, 1, 128]);
    for (pitch, at) in [(260, 0), (-260, 63 * 64 * 3)] {
        let f = bgrx(&bytes, [64, 64], pitch).unwrap();
        assert_eq!(&f.rgb()[at..at + 3], &[1, 2, 3]);
        assert_eq!(
            bgrx(&bytes[1..], [64, 64], pitch).unwrap_err(),
            Fault::Format
        );
    }
    assert!(bgrx(&bytes, [64, 64], i32::MIN).is_err());
}

#[cfg(any(test, target_os = "linux"))]
pub(super) fn yuyv(data: &[u8], size: [u32; 2], pitch: usize) -> Result<Frame> {
    let n = pixels(size)?;
    let row = size[0] as usize * 2;
    if !size[0].is_multiple_of(2)
        || pitch < row
        || pitch
            .checked_mul(size[1] as usize)
            .is_none_or(|v| v > data.len())
    {
        return Err(Fault::Format);
    }
    let mut dst = Vec::with_capacity(n * 3);
    for line in data.chunks_exact(pitch).take(size[1] as usize) {
        for px in line[..row].chunks_exact(4) {
            let u = px[1] as i32 - 128;
            let v = px[3] as i32 - 128;
            for y in [px[0], px[2]] {
                let base = 298 * (y as i32 - 16) + 128;
                dst.extend(
                    [base + 409 * v, base - 100 * u - 208 * v, base + 516 * u]
                        .map(|c| (c >> 8).clamp(0, 255) as u8),
                );
            }
        }
    }
    Frame::from_rgb(size, dst)
}
#[test]
fn yuyv_ignores_padding_and_rejects_truncation() {
    let bytes = [16, 128, 235, 128].repeat(33 * 64);
    let frame = yuyv(&bytes, [64, 64], 132).unwrap();
    assert_eq!(&frame.rgb()[..6], &[0, 0, 0, 255, 255, 255]);
    assert!(yuyv(&bytes[1..], [64, 64], 132).is_err());
    assert!(yuyv(&bytes, [65, 64], 132).is_err());
}
