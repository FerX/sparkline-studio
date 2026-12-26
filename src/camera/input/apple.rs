use super::*;
use std::ffi::{c_char, c_int, CString};

extern "C" {
    fn spark_video_devices(buf: *mut u8, len: usize) -> c_int;
    fn spark_video_frame(
        id: *const c_char,
        output: *mut std::ffi::c_void,
        send: extern "C" fn(*mut std::ffi::c_void, *const u8, u32, u32) -> c_int,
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
    let mut photo = None;
    frames(device, stop, &mut |f| {
        photo = Some(f);
        false
    })?;
    photo.ok_or(Fault::Unavailable)
}
struct Output<'a> {
    sink: &'a mut dyn FnMut(Frame) -> bool,
    error: Option<Fault>,
}
extern "C" fn deliver(opaque: *mut std::ffi::c_void, data: *const u8, w: u32, h: u32) -> c_int {
    // Called on the camera worker, never on AVFoundation's callback queue.
    let output = unsafe { &mut *opaque.cast::<Output<'_>>() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if data.is_null() {
            return Err(Fault::Format);
        }
        let len = pixels([w, h])? * 3;
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        Ok((output.sink)(Frame::from_rgb([w, h], bytes.to_vec())?))
    }))
    .unwrap_or(Err(Fault::Unavailable));
    match result {
        Ok(more) => more as c_int,
        Err(e) => {
            output.error = Some(e);
            0
        }
    }
}
pub fn frames(device: &Device, stop: &Stop, sink: &mut dyn FnMut(Frame) -> bool) -> Result<()> {
    let id = CString::new(device.id.as_str()).map_err(|_| Fault::Format)?;
    let mut output = Output { sink, error: None };
    let code = unsafe {
        spark_video_frame(
            id.as_ptr(),
            std::ptr::from_mut(&mut output).cast(),
            deliver,
            std::ptr::from_ref(stop).cast(),
            cancelled,
        )
    };
    if let Some(e) = output.error {
        return Err(e);
    }
    match code {
        0 => Ok(()),
        2 => Err(Fault::Permission),
        3 => Err(Fault::Timeout),
        4 => Err(Fault::Dimensions),
        5 => Err(Fault::Cancelled),
        _ => Err(Fault::Unavailable),
    }
}
