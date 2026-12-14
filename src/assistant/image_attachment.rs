//! Immutable reference images. Paths are admitted by the host, never by model text.
use std::{
    io::{Cursor, Read},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ImageAttachment {
    id: String,
    sha256: String,
    name: String,
    bytes: Arc<Vec<u8>>,
    mime: &'static str,
    pub dimensions: [u32; 2],
    pub thumbnail: Arc<image::RgbaImage>,
}
impl ImageAttachment {
    pub fn read(path: &Path, cancel: &AtomicBool) -> Result<Self, String> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid image filename")?;
        let mut file = std::fs::File::open(path).map_err(|_| "Could not open reference image")?;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 65536];
        loop {
            check(cancel)?;
            let n = file
                .read(&mut chunk)
                .map_err(|_| "Could not read reference image")?;
            if n == 0 {
                break;
            }
            if bytes.len() + n > MAX_FILE_BYTES {
                return Err("Reference image exceeds 64 MiB".into());
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        Self::admit(name, bytes, cancel)
    }
    pub fn admit(name: &str, bytes: Vec<u8>, cancel: &AtomicBool) -> Result<Self, String> {
        check(cancel)?;
        if name.is_empty() || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
            return Err("Invalid reference image name".into());
        }
        if bytes.len() > MAX_FILE_BYTES {
            return Err("Reference image exceeds 64 MiB".into());
        }
        let format = image::guess_format(&bytes).map_err(|_| "Invalid reference image")?;
        let mime = match format {
            image::ImageFormat::Png => "image/png",
            image::ImageFormat::Jpeg => "image/jpeg",
            _ => return Err("Reference images must be PNG or JPEG".into()),
        };
        let dimensions = image::ImageReader::with_format(Cursor::new(&bytes), format)
            .into_dimensions()
            .map_err(|_| "Invalid image dimensions")?;
        if u64::from(dimensions.0) * u64::from(dimensions.1) > crate::image_tools::MAX_SOURCE_PIXELS
        {
            return Err("Reference image exceeds the supported pixel budget".into());
        }
        check(cancel)?;
        let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(crate::image_tools::MAX_EMBEDDED_ASSET_BYTES);
        if format == image::ImageFormat::Png {
            let decoder =
                image::codecs::png::PngDecoder::with_limits(Cursor::new(&bytes), limits.clone())
                    .map_err(|_| "Invalid PNG reference image")?;
            if decoder
                .is_apng()
                .map_err(|_| "Invalid PNG animation metadata")?
            {
                return Err(
                    "Animated reference images are unsupported; choose a still PNG or JPEG".into(),
                );
            }
        }
        reader.limits(limits);
        let decoded = reader
            .decode()
            .map_err(|_| "Could not decode reference image")?;
        check(cancel)?;
        let thumbnail = Arc::new(
            decoded
                .thumbnail(dimensions.0.min(96), dimensions.1.min(64))
                .to_rgba8(),
        );
        check(cancel)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "Could not allocate image identity")?;
        let id = format!(
            "image-{}",
            random
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        for chunk in bytes.chunks(65536) {
            check(cancel)?;
            digest.update(chunk);
        }
        Ok(Self {
            id,
            sha256: format!("{:x}", digest.finalize()),
            name: name.into(),
            bytes: Arc::new(bytes),
            mime,
            dimensions: [dimensions.0, dimensions.1],
            thumbnail,
        })
    }
    pub fn source(
        &self,
        size_mm: [f64; 2],
        cancel: &AtomicBool,
    ) -> Result<crate::image_tools::ImageSource, String> {
        check(cancel)?;
        if !size_mm.iter().all(|v| v.is_finite() && *v > 0.) {
            return Err("Image physical size must be positive finite millimetres".into());
        }
        let mut reader = image::ImageReader::new(Cursor::new(self.bytes()))
            .with_guessed_format()
            .map_err(|_| "Invalid admitted image")?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(crate::image_tools::MAX_EMBEDDED_ASSET_BYTES);
        reader.limits(limits);
        let decoded = reader
            .decode()
            .map_err(|_| "Could not decode admitted image")?
            .to_rgba8();
        check(cancel)?;
        crate::image_tools::ImageSource::new(
            decoded.width(),
            decoded.height(),
            Arc::new(decoded.into_raw()),
            size_mm,
        )
        .map_err(|e| format!("Image source admission failed: {e:?}"))
    }
    pub fn file_digest(&self) -> String {
        self.sha256.clone()
    }
    pub(super) fn with_recovery_id(&self, id: &str) -> Self {
        let mut rebound = self.clone();
        rebound.id = id.into();
        rebound
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn display_name(&self) -> &str {
        &self.name
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn mime(&self) -> &str {
        self.mime
    }
    pub fn extension(&self) -> &str {
        if self.mime == "image/png" {
            "png"
        } else {
            "jpg"
        }
    }
    pub fn descriptor(&self) -> serde_json::Value {
        serde_json::json!({"id":self.id,"name":self.name,"width_px":self.dimensions[0],"height_px":self.dimensions[1],"bytes":self.bytes.len()})
    }
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Image admission cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn fixture() -> ImageAttachment {
    let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        16,
        12,
        image::Rgba([240, 20, 10, 255]),
    ));
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    ImageAttachment::admit("reference.png", bytes.into_inner(), &AtomicBool::new(false)).unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admission_preserves_original_bytes_and_has_independent_identity() {
        let first = fixture();
        let second =
            ImageAttachment::admit("copy.png", first.bytes().to_vec(), &AtomicBool::new(false))
                .unwrap();
        assert_eq!(first.bytes(), second.bytes());
        assert_ne!(first.id(), second.id());
        assert_eq!(first.dimensions, [16, 12]);
        assert_eq!(first.thumbnail.dimensions(), (16, 12));
        assert_eq!(first.mime(), "image/png");
    }
    #[test]
    fn malformed_paths_and_cancelled_inputs_do_not_admit() {
        assert!(ImageAttachment::admit("bad.png", vec![0; 32], &AtomicBool::new(false)).is_err());
        let source = fixture();
        for name in ["", "../secret.png", "C:\\secret.png", "line\nbreak.png"] {
            assert!(
                ImageAttachment::admit(name, source.bytes().to_vec(), &AtomicBool::new(false))
                    .is_err()
            );
        }
        assert!(
            ImageAttachment::admit("ok.png", source.bytes().to_vec(), &AtomicBool::new(true))
                .is_err()
        );
    }
}
