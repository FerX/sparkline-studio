//! Offline photos and explicitly selected, short lived local capture sessions.
use super::{pixels, Fault, Frame, Result, Stop};
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::io::{Cursor, Read};
use std::path::Path;

#[cfg(target_os = "macos")]
mod apple;
#[cfg(windows)]
mod mf;
#[cfg(not(any(windows, target_os = "macos")))]
mod v4l;
#[cfg(windows)]
use mf as platform;
#[cfg(any(test, windows, target_os = "linux"))]
mod packed;
#[cfg(target_os = "macos")]
use apple as platform;
#[cfg(not(any(windows, target_os = "macos")))]
use v4l as platform;

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Device {
    pub label: String,
    id: String,
}
impl Device {
    pub fn identity(&self) -> &str {
        &self.id
    }
}

// Cancellation is asynchronous. A closing session still owns the hardware.
static CAMERA: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub fn devices(stop: &Stop) -> Result<Vec<Device>> {
    let _guard = CAMERA.try_lock().map_err(|_| Fault::Busy)?;
    list(stop)
}
fn list(stop: &Stop) -> Result<Vec<Device>> {
    stop.check()?;
    let list = platform::list(stop)?;
    stop.check()?;
    if list.is_empty()
        || list.len() > 128
        || list.iter().enumerate().any(|(i, d)| {
            d.id.is_empty() || d.label.is_empty() || list[..i].iter().any(|e| e.id == d.id)
        })
    {
        return Err(Fault::Unavailable);
    }
    Ok(list)
}

pub fn snapshot(device: &Device, stop: &Stop) -> Result<Frame> {
    let _guard = CAMERA.try_lock().map_err(|_| Fault::Busy)?;
    if !list(stop)?.contains(device) {
        return Err(Fault::Stale);
    }
    let img = platform::capture(device, stop)?;
    stop.check()?;
    Ok(img)
}
pub fn stream(device: &Device, stop: &Stop, sink: &mut dyn FnMut(Frame) -> bool) -> Result<()> {
    let _guard = CAMERA.try_lock().map_err(|_| Fault::Busy)?;
    if !list(stop)?.contains(device) {
        return Err(Fault::Stale);
    }
    platform::frames(device, stop, sink)
}
const MAX_INPUT: u64 = 24 * 1024 * 1024;
pub fn open(path: &Path, stop: &Stop) -> Result<Frame> {
    stop.check()?;
    let meta = std::fs::metadata(path).map_err(|_| Fault::Storage)?;
    if !meta.is_file() || meta.len() > MAX_INPUT {
        return Err(Fault::Dimensions);
    }
    let mut buffer = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_INPUT + 1).read_to_end(&mut buffer))
        .map_err(|_| Fault::Storage)?;
    decode(&buffer, stop)
}
fn decode(bytes: &[u8], stop: &Stop) -> Result<Frame> {
    stop.check()?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(Fault::Dimensions);
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Fault::Format)?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err(Fault::Format);
    }
    let mut limit = image::Limits::default();
    limit.max_image_width = Some(8192);
    limit.max_image_height = Some(8192);
    limit.max_alloc = Some(112 * 1024 * 1024);
    reader.limits(limit);
    let mut decoder = reader.into_decoder().map_err(|_| Fault::Format)?;
    fitted(decoder.dimensions().into())?;
    if decoder.color_type().bytes_per_pixel() > 4 {
        return Err(Fault::Format);
    }
    let orientation = decoder.orientation().map_err(|_| Fault::Format)?;
    let mut photo = image::DynamicImage::from_decoder(decoder).map_err(|_| Fault::Format)?;
    stop.check()?;
    if photo.color().has_alpha()
        && photo
            .as_rgba8()
            .ok_or(Fault::Format)?
            .pixels()
            .any(|p| p[3] != 255)
    {
        return Err(Fault::Format);
    }
    photo.apply_orientation(orientation);
    let original = [photo.width(), photo.height()];
    let [w, h] = fitted(original)?;
    stop.check()?;
    let rgb = if [w, h] == original {
        photo.into_rgb8()
    } else {
        photo.thumbnail_exact(w, h).into_rgb8()
    };
    stop.check()?;
    let mut frame = Frame::from_rgb(rgb.dimensions().into(), rgb.into_raw())?;
    frame.original = original;
    Ok(frame)
}

// Retain the sensor dimensions after EXIF orientation. Never stretch/crop a
// phone image or silently pair distinct source sizes that fit the same grid.
fn fitted(size: [u32; 2]) -> Result<[u32; 2]> {
    let [w, h] = size;
    if size.iter().any(|d| !(64..=8192).contains(d)) || w * h > 25_000_000 {
        return Err(Fault::Dimensions);
    }
    if pixels(size).is_ok() {
        return Ok(size);
    }
    let scale =
        (4096. / f64::from(w.max(h))).min((super::MAX_PIXELS as f64 / f64::from(w * h)).sqrt());
    let dims = size.map(|d| (d as f64 * scale).floor() as u32);
    pixels(dims)?;
    Ok(dims)
}

#[test]
fn phone_landscape_portrait_and_limits() {
    for size in [[4032, 3024], [3024, 4032], [6000, 4000], [4000, 6000]] {
        let [w, h] = fitted(size).unwrap();
        assert!(pixels([w, h]).is_ok());
        assert!((w as f64 / h as f64 - size[0] as f64 / size[1] as f64).abs() < 0.001);
    }
    assert!(fitted([8000, 6000]).is_err());
    assert!(fitted([u32::MAX, 5000]).is_err());
    assert_eq!(fitted([3840, 2160]).unwrap(), [3840, 2160]);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_device_session_survives_async_close() {
        let stop = Stop::default();
        stop.cancel();
        assert!(matches!(devices(&stop), Err(Fault::Cancelled)));
        let _still_closing = CAMERA.lock().unwrap();
        assert!(matches!(devices(&stop), Err(Fault::Busy)));
        let device = Device {
            id: "test".into(),
            label: "test".into(),
        };
        assert!(matches!(snapshot(&device, &stop), Err(Fault::Busy)));
    }
    #[test]
    fn file_path_admits_only_complete_opaque_photos() {
        for fmt in [ImageFormat::Png, ImageFormat::Jpeg] {
            let mut out = Cursor::new(Vec::new());
            image::RgbImage::from_pixel(120, 80, image::Rgb([217, 168, 83]))
                .write_to(&mut out, fmt)
                .unwrap();
            let bytes = out.into_inner();
            let stop = Stop::default();
            assert_eq!(decode(&bytes, &stop).unwrap().size(), [120, 80]);
            assert!(decode(&bytes[..24], &stop).is_err());
            stop.cancel();
            assert_eq!(decode(&bytes, &stop).unwrap_err(), Fault::Cancelled);
        }
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::new(100, 100)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        assert_eq!(
            decode(out.get_ref(), &Stop::default()).unwrap_err(),
            Fault::Format
        );
    }
}
