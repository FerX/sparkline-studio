use super::{model::*, path::attribute};
use base64::{engine::general_purpose::STANDARD, Engine};
use roxmltree::Node;
use std::{io::Cursor, sync::Arc};

pub(super) fn key<'a>(node: Node<'a, '_>) -> Option<(&'a str, &'a str)> {
    let file = node.attribute("File")?;
    let hash = node.attribute("SourceHash")?;
    (!file.trim().is_empty() && !hash.trim().is_empty()).then_some((file, hash))
}

pub(super) fn decode(
    node: Node<'_, '_>,
    shared: Option<&str>,
    budget: &mut Budget<'_>,
) -> Result<(ArtworkGeometry, bool)> {
    let width_mm = attribute(node, "W")?;
    let height_mm = attribute(node, "H")?;
    if width_mm <= 0. || height_mm <= 0. {
        return Err(ReadError::invalid(
            "Bitmap physical dimensions must be positive; DPI is never guessed",
        ));
    }
    let mut payloads = node.children().filter(|n| n.has_tag_name("Data"));
    let child = payloads.next();
    if payloads.next().is_some() || (child.is_some() && node.attribute("Data").is_some()) {
        return Err(ReadError::invalid(
            "Ambiguous duplicate LBRN bitmap payload",
        ));
    }
    let data = node
        .attribute("Data")
        .or(child.map(super::parse::plain_text).transpose()?)
        .or(shared)
        .ok_or_else(|| ReadError::invalid("Missing embedded LBRN bitmap"))?;
    let mut count = 0;
    for chunk in data.as_bytes().chunks(64 * 1024) {
        checkpoint(budget.cancel)?;
        count += chunk.iter().filter(|b| !b.is_ascii_whitespace()).count();
    }
    if count == 0 || count % 4 != 0 {
        return Err(ReadError::invalid("Invalid LBRN base64 length"));
    }
    let size = count / 4 * 3;
    budget.reserve(
        count
            .checked_add(size)
            .ok_or_else(|| ReadError::invalid("Bitmap size overflow"))?,
    )?;
    let mut encoded = Vec::with_capacity(size);
    // Decode bounded blocks at quartet boundaries and check cancellation between them.
    let mut block = Vec::with_capacity(4096);
    let mut consumed = 0;
    for (i, byte) in data.bytes().enumerate() {
        if i % 4096 == 0 {
            checkpoint(budget.cancel)?;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        block.push(byte);
        consumed += 1;
        if block.len() == 4096 || consumed == count {
            if consumed < count && block.contains(&b'=') {
                return Err(ReadError::invalid("Base64 padding before bitmap end"));
            }
            STANDARD
                .decode_vec(&block, &mut encoded)
                .map_err(|_| ReadError::invalid("Invalid embedded bitmap base64"))?;
            block.clear();
        }
    }
    checkpoint(budget.cancel)?;
    let format = image::guess_format(&encoded)
        .map_err(|_| ReadError::invalid("Unrecognized bitmap encoding"))?;
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
        return Err(ReadError::new(
            ErrorKind::UnsupportedContent,
            "Only embedded PNG/JPEG LBRN bitmaps are admitted",
        ));
    }
    // Reject quantizing PNG bit depths; inspect metadata framing without inflating it.
    // JPEG color/EXIF interpretation is conservatively reference-only until reviewed.
    let mut appearance_review = format == image::ImageFormat::Jpeg;
    if format == image::ImageFormat::Png {
        if encoded.len() < 33 || &encoded[12..16] != b"IHDR" || encoded[24] != 8 {
            return Err(ReadError::new(
                ErrorKind::UnsupportedContent,
                "PNG bit depth is unsupported without conversion",
            ));
        }
        let mut offset = 8usize;
        while offset < encoded.len() {
            checkpoint(budget.cancel)?;
            let header = encoded
                .get(offset..offset.saturating_add(8))
                .ok_or_else(|| ReadError::invalid("Truncated PNG chunk"))?;
            let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
            let end = offset
                .checked_add(12)
                .and_then(|n| n.checked_add(len))
                .filter(|n| *n <= encoded.len())
                .ok_or_else(|| ReadError::invalid("Invalid PNG chunk length"))?;
            if matches!(&header[4..8], b"iCCP" | b"gAMA" | b"cHRM" | b"eXIf") {
                appearance_review = true;
            }
            offset = end;
        }
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(&encoded), format);
    let mut header_limits = image::Limits::default();
    header_limits.max_alloc = Some(budget.limits.working_bytes.saturating_sub(budget.bytes) as u64);
    reader.limits(header_limits);
    let (width_px, height_px) = reader
        .into_dimensions()
        .map_err(|_| ReadError::invalid("Invalid bitmap header"))?;
    let pixels = u64::from(width_px) * u64::from(height_px);
    if pixels == 0 || pixels > budget.limits.image_pixels {
        return Err(ReadError::new(
            ErrorKind::Limit,
            "LBRN bitmap pixel limit exceeded",
        ));
    }
    let rgba_bytes = usize::try_from(pixels)
        .ok()
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| ReadError::invalid("Bitmap allocation overflow"))?;
    // Reserve decode and RGBA conversion buffers, both alive during conversion.
    budget.reserve(
        rgba_bytes
            .checked_mul(2)
            .ok_or_else(|| ReadError::invalid("Bitmap allocation overflow"))?,
    )?;
    let mut reader = image::ImageReader::with_format(Cursor::new(&encoded), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(rgba_bytes as u64);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .map_err(|_| ReadError::invalid("LBRN bitmap decode failed within allocation limit"))?
        .into_rgba8()
        .into_raw();
    checkpoint(budget.cancel)?;
    Ok((
        ArtworkGeometry::Bitmap {
            width_px,
            height_px,
            size_mm: [width_mm, height_mm],
            rgba: Arc::new(rgba),
            encoded: Arc::new(encoded),
        },
        appearance_review,
    ))
}
