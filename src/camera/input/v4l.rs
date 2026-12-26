//! V4L2 without a runtime video utility. The initial scan reads only sysfs.
use super::*;
use std::{
    ffi::{c_char, c_void, CString},
    fs,
    os::unix::fs::MetadataExt,
    ptr,
    time::{Duration, Instant},
};

extern "C" {
    fn spark_v4l_open(path: *const c_char, session: *mut *mut c_void, layout: *mut u32) -> i32;
    fn spark_v4l_next(session: *mut c_void, data: *mut *const u8, len: *mut usize) -> i32;
    fn spark_v4l_close(session: *mut c_void);
}
struct Stream(*mut c_void);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { spark_v4l_close(self.0) }
    }
}

fn scan(stop: &Stop) -> Result<Vec<(Device, std::path::PathBuf)>> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for dir in [
        "/dev/v4l/by-id",
        "/dev/v4l/by-path",
        "/sys/class/video4linux",
    ] {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten().take(256) {
            stop.check()?;
            let by_node = dir.starts_with("/sys");
            let path = if by_node {
                Path::new("/dev").join(entry.file_name())
            } else {
                let Ok(p) = entry.path().canonicalize() else {
                    continue;
                };
                p
            };
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if path.parent() != Some(Path::new("/dev"))
                || name
                    .strip_prefix("video")
                    .is_none_or(|n| n.parse::<u32>().is_err())
            {
                continue;
            }
            let info = Path::new("/sys/class/video4linux").join(name);
            if fs::read_to_string(info.join("index")).is_ok_and(|s| s.trim() != "0") {
                continue;
            }
            let Ok(stat) = fs::metadata(&path) else {
                continue;
            };
            if !seen.insert(stat.rdev()) {
                continue;
            }
            let label = fs::read_to_string(info.join("name")).unwrap_or_else(|_| name.to_owned());
            let id = if dir.ends_with("by-id") {
                entry.path().to_string_lossy().into_owned()
            } else {
                format!("volatile:{name}:{}:{}", stat.ino(), stat.ctime_nsec())
            };
            out.push((
                Device {
                    label: format!("{} ({name})", label.trim()),
                    id,
                },
                path,
            ));
        }
    }
    Ok(out)
}
pub fn list(stop: &Stop) -> Result<Vec<Device>> {
    Ok(scan(stop)?.into_iter().map(|(d, _)| d).collect())
}
pub fn capture(device: &Device, stop: &Stop) -> Result<Frame> {
    let mut photo = None;
    frames(device, stop, &mut |f| {
        photo = Some(f);
        false
    })?;
    photo.ok_or(Fault::Unavailable)
}
pub fn frames(device: &Device, stop: &Stop, send: &mut dyn FnMut(Frame) -> bool) -> Result<()> {
    let (_, path) = scan(stop)?
        .into_iter()
        .find(|(d, _)| d == device)
        .ok_or(Fault::Stale)?;
    let c = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| Fault::Unavailable)?;
    let mut handle = ptr::null_mut();
    let mut layout = [0u32; 4];
    stop.check()?;
    match unsafe { spark_v4l_open(c.as_ptr(), &mut handle, layout.as_mut_ptr()) } {
        0 if !handle.is_null() => (),
        2 => return Err(Fault::Permission),
        3 => return Err(Fault::Busy),
        4 => return Err(Fault::Format),
        _ => return Err(Fault::Unavailable),
    }
    let stream = Stream(handle);
    if !scan(stop)?.iter().any(|(d, p)| d == device && p == &path) {
        return Err(Fault::Stale);
    }
    let [w, h, pitch, jpeg] = layout;
    pixels([w, h])?;
    let mut last = Instant::now();
    loop {
        stop.check()?;
        if last.elapsed() > Duration::from_secs(5) {
            return Err(Fault::Timeout);
        }
        let mut data = ptr::null();
        let mut len = 0;
        match unsafe { spark_v4l_next(stream.0, &mut data, &mut len) } {
            0 => continue,
            1 if !data.is_null() && len <= MAX_INPUT as usize => (),
            _ => return Err(Fault::Unavailable),
        }
        // The dequeued buffer remains ours until the next iteration or Drop.
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        let frame = if jpeg == 1 {
            decode(bytes, stop)?
        } else {
            packed::yuyv(bytes, [w, h], pitch as usize)?
        };
        if frame.size() != [w, h] {
            return Err(Fault::Stale);
        }
        stop.check()?;
        if !send(frame) {
            return Ok(());
        }
        last = Instant::now();
    }
}
