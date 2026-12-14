//! The only PDF points/UserUnit/rotation to millimetres conversion.
use hayro_interpret::{
    hayro_syntax::{
        object::{Array, Dict},
        page::Page,
    },
    kurbo::{Affine, Rect},
};
fn inherited<'a>(page: &Page<'a>, key: &[u8]) -> Result<Option<Dict<'a>>, String> {
    let mut dict = page.raw().clone();
    for _ in 0..64 {
        if dict.contains_key(key) {
            return Ok(Some(dict));
        }
        if !dict.contains_key(b"Parent") {
            return Ok(None);
        }
        dict = dict
            .get::<Dict<'_>>(b"Parent")
            .ok_or("PDF Page parent is invalid")?;
    }
    Err("PDF Page inheritance limit exceeded".into())
}
fn bounds(page: &Page<'_>, key: &[u8]) -> Result<Option<Rect>, String> {
    let Some(dict) = inherited(page, key)? else {
        return Ok(None);
    };
    let array = dict
        .get::<Array<'_>>(key)
        .ok_or("PDF page box is invalid")?;
    let values = array.iter::<f64>().collect::<Vec<_>>();
    if array.raw_iter().count() != 4
        || values.len() != 4
        || values.iter().any(|v| !v.is_finite() || v.abs() > 1e9)
    {
        return Err("PDF page box coordinates are invalid".into());
    }
    Ok(Some(Rect::new(
        values[0].min(values[2]),
        values[1].min(values[3]),
        values[0].max(values[2]),
        values[1].max(values[3]),
    )))
}
pub fn page_frame(page: &Page<'_>) -> Result<(Affine, [f64; 2]), String> {
    let media = bounds(page, b"MediaBox")?.ok_or("PDF page has no MediaBox")?;
    let crop = bounds(page, b"CropBox")?.unwrap_or(media).intersect(media);
    let unit = if page.raw().contains_key(b"UserUnit") {
        page.raw()
            .get::<f64>(b"UserUnit")
            .ok_or("PDF UserUnit is invalid")?
    } else {
        1.
    };
    if !unit.is_finite() || unit <= 0. || unit > 75_000. {
        return Err("PDF UserUnit is outside supported limits".into());
    }
    let rotation = inherited(page, b"Rotate")?
        .map(|d| {
            d.get::<i32>(b"Rotate")
                .ok_or("PDF page rotation is invalid")
        })
        .transpose()?
        .unwrap_or(0)
        .rem_euclid(360);
    let u = unit * 25.4 / 72.;
    let w = crop.width() * u;
    let h = crop.height() * u;
    if [w, h]
        .iter()
        .any(|v| !v.is_finite() || *v <= 0. || *v > 100_000.)
    {
        return Err("PDF page size is outside supported limits".into());
    }
    let transform = match rotation {
        0 => Affine::new([u, 0., 0., -u, -crop.x0 * u, crop.y1 * u]),
        90 => Affine::new([0., u, u, 0., -crop.y0 * u, -crop.x0 * u]),
        180 => Affine::new([-u, 0., 0., u, crop.x1 * u, -crop.y0 * u]),
        270 => Affine::new([0., -u, -u, 0., crop.y1 * u, crop.x1 * u]),
        _ => return Err("PDF rotation must be a multiple of 90 degrees".into()),
    };
    Ok((transform, if rotation % 180 == 0 { [w, h] } else { [h, w] }))
}
