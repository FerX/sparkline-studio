use super::*;

// MF RGB32 uses BGRX byte order. A negative stride means bottom-up storage.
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
