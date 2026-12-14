//! Translate source tones and sample placed images for plan preparation.
use super::resources;
use crate::document::ContentSource;
use crate::image_tools::{Dither, ToneSettings};
use kurbo::Point;
use std::sync::atomic::{AtomicBool, Ordering};

fn raster_adjustments(
    object: &crate::document::Object,
    override_tone: Option<ToneSettings>,
) -> (ToneSettings, &'static str) {
    let tone = match &object.content_source {
        Some(ContentSource::Image(source)) => source.tone,
        _ => ToneSettings::default(),
    };
    let tone = override_tone.unwrap_or(tone);
    let mode = match tone.dither {
        Dither::None => "grayscale",
        Dither::Threshold => "threshold",
        Dither::Ordered4x4 => "ordered",
        Dither::FloydSteinberg => "floyd_steinberg",
        Dither::Atkinson => "atkinson",
        Dither::Stucki => "stucki",
    };
    (tone, mode)
}

pub(super) fn raster_request(
    object: &crate::document::Object,
    override_tone: Option<ToneSettings>,
    source_width: usize,
    source_height: usize,
    width: usize,
    height: usize,
) -> sparkline_engine::RasterRequest {
    let (tone, mode) = raster_adjustments(object, override_tone);
    sparkline_engine::RasterRequest {
        source_width,
        source_height,
        width,
        height,
        brightness: tone.brightness,
        contrast: tone.contrast,
        gamma: tone.gamma,
        negative: tone.invert,
        alpha_mode: "composite_white".into(),
        alpha_cutoff: 0.5,
        mode: mode.into(),
        threshold: tone.threshold,
    }
}

pub(super) fn affine_raster(
    object: &crate::document::Object,
    source_width: usize,
    source_height: usize,
    rgba: &[u8],
    width: usize,
    height: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let inverse = object.placement.inverse()?;
    let bounds = object.bounds();
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let length = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or("Image sampling overflow")?;
    resources::admit(&[length])?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(length)
        .map_err(|_| "Not enough memory for preparation materialization")?;
    output.resize(length, 0);
    for y in 0..height {
        if y % 64 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        for x in 0..width {
            if x.is_multiple_of(1024) && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let world = Point::new(
                bounds.x0 + (x as f64 + 0.5) * bounds.width() / width as f64,
                bounds.y0 + (y as f64 + 0.5) * bounds.height() / height as f64,
            );
            let local = inverse.map_point(world);
            let source_x =
                (local.x - object.origin[0]) / object.size[0] * source_width as f64 - 0.5;
            let source_y =
                (local.y - object.origin[1]) / object.size[1] * source_height as f64 - 0.5;
            let pixel = bilinear_rgba(rgba, source_width, source_height, source_x, source_y);
            let index = (y * width + x) * 4;
            output[index..index + 4].copy_from_slice(&pixel);
        }
    }
    Ok(output)
}

fn bilinear_rgba(bytes: &[u8], width: usize, height: usize, x: f64, y: f64) -> [u8; 4] {
    if x < -0.5 || y < -0.5 || x >= width as f64 - 0.5 || y >= height as f64 - 0.5 {
        return [0, 0, 0, 0];
    }
    let x0 = x.floor() as isize;
    let y0 = y.floor() as isize;
    let tx = x - x0 as f64;
    let ty = y - y0 as f64;
    let mut premultiplied = [0.0; 4];
    for (sample_y, wy) in [(y0, 1. - ty), (y0 + 1, ty)] {
        for (sample_x, wx) in [(x0, 1. - tx), (x0 + 1, tx)] {
            if sample_x < 0
                || sample_y < 0
                || sample_x >= width as isize
                || sample_y >= height as isize
            {
                continue;
            }
            let weight = wx * wy;
            let index = (sample_y as usize * width + sample_x as usize) * 4;
            let alpha = bytes[index + 3] as f64 / 255.;
            premultiplied[0] += bytes[index] as f64 * alpha * weight;
            premultiplied[1] += bytes[index + 1] as f64 * alpha * weight;
            premultiplied[2] += bytes[index + 2] as f64 * alpha * weight;
            premultiplied[3] += alpha * weight;
        }
    }
    if premultiplied[3] <= f64::EPSILON {
        return [0, 0, 0, 0];
    }
    [
        (premultiplied[0] / premultiplied[3])
            .round()
            .clamp(0., 255.) as u8,
        (premultiplied[1] / premultiplied[3])
            .round()
            .clamp(0., 255.) as u8,
        (premultiplied[2] / premultiplied[3])
            .round()
            .clamp(0., 255.) as u8,
        (premultiplied[3] * 255.).round().clamp(0., 255.) as u8,
    ]
}
