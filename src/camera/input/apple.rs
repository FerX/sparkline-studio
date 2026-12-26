use super::*;
use std::ffi::{c_char, c_int, CString};

extern "C" {
    fn spark_video_devices(buf: *mut u8, len: usize) -> c_int;
    fn spark_video_frame(
        id: *const c_char,
        rgb: *mut u8,
        cap: usize,
        size: *mut u32,
        token: *const std::ffi::c_void,
        check: extern "C" fn(*const std::ffi::c_void) -> c_int,
    ) -> c_int;
}
extern "C" fn cancelled(stop: *const std::ffi::c_void) -> c_int {
    // Called synchronously on the capture thread for the lifetime of the borrow.
    unsafe { (*stop.cast::<Stop>()).check().is_err() as c_int }
}
pub fn list(_stop: &Stop) -> Result<Vec<Device>> {
    let mut buf = vec![0; 128 * 1024];
    // The adapter bounds the serialized list and never retains the buffer.
    let bytes = unsafe { spark_video_devices(buf.as_mut_ptr(), buf.len()) };
    if bytes <= 0 {
        return Err(Fault::Unavailable);
    }
    serde_json::from_slice(&buf[..bytes as usize]).map_err(|_| Fault::Format)
}
pub fn capture(device: &Device, stop: &Stop) -> Result<Frame> {
    let id = CString::new(device.id.as_str()).map_err(|_| Fault::Format)?;
    let mut size = [0; 2];
    let mut rgb = vec![0; super::super::MAX_PIXELS * 3];
    // The callback never receives Rust buffers. The adapter copies out only
    // after it has detached the capture delegate and checked the frame size.
    let code = unsafe {
        spark_video_frame(
            id.as_ptr(),
            rgb.as_mut_ptr(),
            rgb.len(),
            size.as_mut_ptr(),
            std::ptr::from_ref(stop).cast(),
            cancelled,
        )
    };
    match code {
        0 => {
            rgb.truncate(pixels(size)? * 3);
            Frame::from_rgb(size, rgb)
        }
        2 => Err(Fault::Permission),
        3 => Err(Fault::Timeout),
        4 => Err(Fault::Dimensions),
        5 => Err(Fault::Cancelled),
        _ => Err(Fault::Unavailable),
    }
}
