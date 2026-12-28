//! Bounded antialiased projection of an immutable machining plan.
use super::{display_ink, display_rgb, layer_ink, DISPLAY_BACKGROUND, DISPLAY_TRAVEL};
use crate::processing::Plan;
use resvg::tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, StrokeDash, Transform};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub const MAX_PIXELS: u64 = 4_194_304;
const BATCH: usize = 256;
const MAX_BAND_THUMBNAIL_AXIS: usize = 1024;

/// Display-only coloring and visibility by processing layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layers {
    /// Motion ranges in plan order with the layer that produced them.
    pub spans: Arc<Vec<(usize, usize, u64)>>,
    /// Colors by layer; empty draws every cut by power.
    pub colors: Vec<(u64, [u8; 3])>,
    pub hidden: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub layers: Layers,
    /// Cartesian millimetres: left, bottom, right, top.
    pub world: [f64; 4],
    pub size: [u32; 2],
    pub stroke: f32,
    pub shade: bool,
    pub travel: bool,
    pub invert: bool,
}
impl View {
    pub fn bounded(
        world: [f64; 4],
        size: [u32; 2],
        stroke: f32,
        shade: bool,
        travel: bool,
        invert: bool,
    ) -> Option<Self> {
        if world.iter().any(|v| !v.is_finite())
            || world[2] <= world[0]
            || world[3] <= world[1]
            || !(world[2] - world[0]).is_finite()
            || !(world[3] - world[1]).is_finite()
            || size.contains(&0)
            || !stroke.is_finite()
            || stroke <= 0.
            || stroke > 32.
        {
            return None;
        }
        let pixels = u64::from(size[0]) * u64::from(size[1]);
        let scale = (MAX_PIXELS as f64 / pixels as f64)
            .sqrt()
            .min(1.)
            .min(4096. / f64::from(size[0].max(size[1])));
        Some(Self {
            layers: Layers::default(),
            world,
            size: size.map(|n| (f64::from(n) * scale).floor().max(1.) as u32),
            stroke: (f64::from(stroke) * scale).max(0.5) as f32,
            shade,
            travel,
            invert,
        })
    }
    /// The color of a powered motion, or nothing while its layer is hidden.
    pub(crate) fn powered_color(&self, index: usize, power: u32) -> Option<[u8; 4]> {
        let layer = super::inspect::layer_at(&self.layers.spans, index);
        if layer.is_some_and(|layer| self.layers.hidden.contains(&layer)) {
            return None;
        }
        let ink = ((power.min(1000) * 255).div_ceil(1000)).max(1) as u8;
        let color = layer.and_then(|layer| {
            self.layers
                .colors
                .iter()
                .find(|(id, _)| *id == layer)
                .map(|(_, color)| *color)
        });
        Some(match color {
            Some(color) => layer_ink(color, ink),
            None => display_ink(ink, self.shade),
        })
    }
    /// A motion clipped to the drawing, in its pixels.
    pub(crate) fn segment(&self, from: [i32; 2], to: [i32; 2]) -> Option<[[f32; 2]; 2]> {
        clipped(
            self.point(from),
            self.point(to),
            self.size,
            f64::from(self.stroke) + 1.,
        )
    }
    fn point(&self, p: [i32; 2]) -> [f64; 2] {
        [
            (f64::from(p[0]) / 1000. - self.world[0]) / (self.world[2] - self.world[0])
                * f64::from(self.size[0]),
            (self.world[3] - f64::from(p[1]) / 1000.) / (self.world[3] - self.world[1])
                * f64::from(self.size[1]),
        ]
    }
}

/// Liang-Barsky clipping before the screen-only f32 conversion.
fn clipped(a: [f64; 2], b: [f64; 2], size: [u32; 2], padding: f64) -> Option<[[f32; 2]; 2]> {
    let delta = [b[0] - a[0], b[1] - a[1]];
    let mut lo: f64 = 0.;
    let mut hi: f64 = 1.;
    for (p, q) in [
        (-delta[0], a[0] + padding),
        (delta[0], f64::from(size[0]) + padding - a[0]),
        (-delta[1], a[1] + padding),
        (delta[1], f64::from(size[1]) + padding - a[1]),
    ] {
        if p == 0. {
            if q < 0. {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0. {
                lo = lo.max(t);
            } else {
                hi = hi.min(t);
            }
            if lo > hi {
                return None;
            }
        }
    }
    Some([
        [(a[0] + lo * delta[0]) as f32, (a[1] + lo * delta[1]) as f32],
        [(a[0] + hi * delta[0]) as f32, (a[1] + hi * delta[1]) as f32],
    ])
}

/// Laser-off moves are dashed so they cannot be read as cuts.
pub(super) fn travel_dash(width: f32) -> Option<StrokeDash> {
    StrokeDash::new(vec![width * 4., width * 4.], 0.)
}

fn flush(pixmap: &mut Pixmap, builder: PathBuilder, color: [u8; 4], width: f32) {
    flush_band(pixmap, builder, color, width, None);
}

fn flush_band(
    pixmap: &mut Pixmap,
    builder: PathBuilder,
    color: [u8; 4],
    width: f32,
    band: Option<[u32; 2]>,
) {
    if let Some(path) = builder.finish() {
        if let Some([top, bottom]) = band {
            let bounds = path.bounds();
            let padding = width + 2.;
            if bounds.bottom() + padding < top as f32 || bounds.top() - padding > bottom as f32 {
                return;
            }
        }
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], 255);
        let dash = (color == DISPLAY_TRAVEL)
            .then(|| travel_dash(width))
            .flatten();
        pixmap.stroke_path(
            &path,
            &paint,
            &Stroke {
                width,
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }
}

// Retain only a bounded screen projection, never another complete machining plan.
// If the visible projection exceeds this budget, use the exact two-pass renderer.
const MAX_DEFERRED_SEGMENTS: usize = 262_144;
const MAX_DEFERRED_BATCHES: usize = 4096;

fn render_single_scan(
    plan: &Plan,
    view: &View,
    cancel: &AtomicBool,
    pixmap: &mut Pixmap,
) -> Result<bool, String> {
    // With travel hidden, the layered renderer already performs one pass.
    // No earlier strokes need to be held back for travel to be painted first.
    if !view.travel {
        render_layered(plan, view, cancel, pixmap)?;
        return Ok(true);
    }
    let mut previous = plan.initial_position;
    let mut travel = PathBuilder::new();
    let mut travel_count = 0;
    let mut powered = PathBuilder::new();
    let mut powered_count = 0;
    let mut color = DISPLAY_TRAVEL;
    let mut deferred = Vec::new();
    let mut retained = 0;
    for index in 0..plan.count {
        if index % BATCH == 0 && cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let motion = plan.motion(index)?;
        let start = previous;
        previous = motion.end;
        if motion.power > 0 {
            let Some(next) = view.powered_color(index, motion.power) else {
                continue;
            };
            if next != color || powered_count >= BATCH {
                if powered_count > 0 {
                    deferred.push((std::mem::replace(&mut powered, PathBuilder::new()), color));
                }
                powered_count = 0;
                color = next;
            }
            if let Some([a, b]) = clipped(
                view.point(start),
                view.point(motion.end),
                view.size,
                f64::from(view.stroke) + 1.,
            ) {
                powered.move_to(a[0], a[1]);
                powered.line_to(b[0], b[1]);
                powered_count += 1;
                retained += 1;
            }
            if retained > MAX_DEFERRED_SEGMENTS || deferred.len() > MAX_DEFERRED_BATCHES {
                return Ok(false);
            }
        } else if view.travel {
            if travel_count >= BATCH {
                flush(
                    pixmap,
                    std::mem::replace(&mut travel, PathBuilder::new()),
                    DISPLAY_TRAVEL,
                    view.stroke,
                );
                travel_count = 0;
            }
            if let Some([a, b]) = clipped(
                view.point(start),
                view.point(motion.end),
                view.size,
                f64::from(view.stroke) + 1.,
            ) {
                travel.move_to(a[0], a[1]);
                travel.line_to(b[0], b[1]);
                travel_count += 1;
            }
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    flush(pixmap, travel, DISPLAY_TRAVEL, view.stroke);
    deferred.push((powered, color));
    for (builder, color) in deferred {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        flush(pixmap, builder, color, view.stroke);
    }
    Ok(true)
}

fn render_layered(
    plan: &Plan,
    view: &View,
    cancel: &AtomicBool,
    pixmap: &mut Pixmap,
) -> Result<(), String> {
    render_layered_band(plan, view, cancel, pixmap, None)
}

fn render_layered_band(
    plan: &Plan,
    view: &View,
    cancel: &AtomicBool,
    pixmap: &mut Pixmap,
    band: Option<[u32; 2]>,
) -> Result<(), String> {
    for powered in [false, true] {
        if !powered && !view.travel {
            continue;
        }
        let mut previous = plan.initial_position;
        let mut builder = PathBuilder::new();
        let mut color = DISPLAY_TRAVEL;
        let mut batch = 0;
        for index in 0..plan.count {
            if index % BATCH == 0 && cancel.load(Ordering::Acquire) {
                return Err("Cancelled".into());
            }
            let motion = plan.motion(index)?;
            let start = previous;
            previous = motion.end;
            if (motion.power > 0) != powered {
                continue;
            }
            let next = if powered {
                let Some(color) = view.powered_color(index, motion.power) else {
                    continue;
                };
                color
            } else {
                DISPLAY_TRAVEL
            };
            if next != color || batch >= BATCH {
                flush_band(pixmap, builder, color, view.stroke, band);
                builder = PathBuilder::new();
                batch = 0;
                color = next;
            }
            if let Some([a, b]) = clipped(
                view.point(start),
                view.point(motion.end),
                view.size,
                f64::from(view.stroke) + 1.,
            ) {
                builder.move_to(a[0], a[1]);
                builder.line_to(b[0], b[1]);
                batch += 1;
            }
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        flush_band(pixmap, builder, color, view.stroke, band);
    }
    Ok(())
}

fn blank_pixmap(view: &View) -> Result<Pixmap, String> {
    let size = resvg::tiny_skia::IntSize::from_wh(view.size[0], view.size[1])
        .ok_or("Invalid Preview display size")?;
    let bytes = crate::processing::resources::bytes(view.size[0] as usize, view.size[1] as usize)
        .and_then(|pixels| crate::processing::resources::bytes(pixels, 4))?;
    let mut data = Vec::new();
    data.try_reserve_exact(bytes)
        .map_err(|_| "Cannot allocate Preview display")?;
    data.resize(bytes, 0);
    let mut pixmap = Pixmap::from_vec(data, size).ok_or("Invalid Preview display buffer")?;
    pixmap.fill(Color::from_rgba8(
        DISPLAY_BACKGROUND[0],
        DISPLAY_BACKGROUND[1],
        DISPLAY_BACKGROUND[2],
        255,
    ));
    Ok(pixmap)
}

fn projection_work_bytes(plan: &Plan, view: &View, retained_bytes: usize) -> Result<(), String> {
    use crate::processing::resources::{admit, bytes};
    let pixels = bytes(view.size[0] as usize, view.size[1] as usize)?;
    admit(&[
        plan.materialized_bytes()?,
        retained_bytes,
        bytes(plan.thumbnail.len(), 4)?,
        plan.thumbnail.len() / 4,
        bytes(MAX_PIXELS as usize, 4)?, // Previous detailed frame may still be retained.
        bytes(pixels, 8)?,              // Two full-size buffers; first becomes the merged output.
        2 * BATCH * 4096,               // Conservative bounded stroke-path scratch allowance.
        bytes(MAX_BAND_THUMBNAIL_AXIS, size_of::<u32>())?, // Thumbnail row counts.
        bytes(MAX_DEFERRED_SEGMENTS + 2 * BATCH, 128)?, // Serial retained path growth.
        bytes(MAX_DEFERRED_BATCHES + 1, 128)?, // Deferred builder storage and cap crossing.
    ])
}

fn run_band(
    plan: &Plan,
    view: &View,
    cancel: &AtomicBool,
    mut pixels: Pixmap,
    band: [u32; 2],
) -> Result<Pixmap, String> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render_layered_band(plan, view, cancel, &mut pixels, Some(band))
    }))
    .unwrap_or_else(|_| Err("Preview display worker failed".into()));
    result.map(|()| pixels)
}

fn thumbnail_band_split(plan: &Plan, view: &View, cancel: &AtomicBool) -> Result<u32, String> {
    const MIN_SAMPLES: usize = 8;
    let [width, height] = plan.thumbnail_size;
    let middle = view.size[1] / 2;
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    if width > MAX_BAND_THUMBNAIL_AXIS
        || height > MAX_BAND_THUMBNAIL_AXIS
        || plan.thumbnail.len() != width * height * 4
        || view.size[1] < 2
    {
        return Ok(middle);
    }
    let [left, bottom] = plan.display_normalized([view.world[0], view.world[1]]);
    let [right, top] = plan.display_normalized([view.world[2], view.world[3]]);
    if ![left, bottom, right, top].into_iter().all(f64::is_finite) || left >= right || bottom >= top
    {
        return Ok(middle);
    }
    let first_col = (left.clamp(0., 1.) * width as f64).ceil() as usize;
    let last_col = (right.clamp(0., 1.) * width as f64).floor() as usize;
    let first_row = ((1. - top).clamp(0., 1.) * height as f64).ceil() as usize;
    let last_row = ((1. - bottom).clamp(0., 1.) * height as f64).floor() as usize;
    let middle_fraction = f64::from(middle) / f64::from(view.size[1]);
    let middle_y = (1. - top) + middle_fraction * (top - bottom);
    let middle_row = (middle_y * height as f64 - 0.5).ceil() as usize;
    if last_col.saturating_sub(first_col) < MIN_SAMPLES
        || middle_row.saturating_sub(first_row) < MIN_SAMPLES
        || last_row.saturating_sub(middle_row) < MIN_SAMPLES
    {
        return Ok(middle);
    }

    let mut coverage = [0_u32; MAX_BAND_THUMBNAIL_AXIS];
    let mut covered_by_half = [0_u32; 2];
    for (index, covered) in coverage
        .iter_mut()
        .enumerate()
        .take(last_row)
        .skip(first_row)
    {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let start = (index * width + first_col) * 4;
        let end = (index * width + last_col) * 4;
        *covered = plan.thumbnail[start..end]
            .chunks_exact(4)
            .filter(|pixel| pixel[0] != 255)
            .count() as u32;
        covered_by_half[usize::from(index >= middle_row)] += *covered;
    }
    let [upper, lower] = covered_by_half;
    let total = upper + lower;
    if upper.min(lower) * 5 >= total * 2 {
        return Ok(middle);
    }

    let mut remaining = total.div_ceil(2);
    for (index, &covered) in coverage.iter().enumerate().take(last_row).skip(first_row) {
        if remaining <= covered {
            let normalized_y = 1. - (index as f64 + 0.5) / height as f64;
            let position = (top - normalized_y) / (top - bottom);
            return Ok(
                ((position * f64::from(view.size[1])).round() as u32).clamp(1, view.size[1] - 1)
            );
        }
        remaining -= covered;
    }
    Ok(middle)
}

fn render_parallel(plan: &Plan, view: &View, cancel: &AtomicBool) -> Result<Pixmap, String> {
    render_parallel_at(
        plan,
        view,
        cancel,
        thumbnail_band_split(plan, view, cancel)?,
    )
}

fn render_parallel_at(
    plan: &Plan,
    view: &View,
    cancel: &AtomicBool,
    middle: u32,
) -> Result<Pixmap, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    let first = blank_pixmap(view)?;
    let second = blank_pixmap(view)?;
    let (mut first, second) = std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("preview-band".into())
            .spawn_scoped(scope, move || {
                run_band(plan, view, cancel, first, [0, middle])
            })
            .map_err(|_| "Cannot start Preview display worker".to_owned())?;
        let second = run_band(plan, view, cancel, second, [middle, view.size[1]]);
        let first = worker
            .join()
            .unwrap_or_else(|_| Err("Preview display worker failed".into()));
        Ok::<_, String>((first?, second?))
    })?;
    let stride = view.size[0] as usize * 4;
    for row in middle..view.size[1] {
        if row % 16 == 0 && cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let range = row as usize * stride..(row as usize + 1) * stride;
        first.data_mut()[range.clone()].copy_from_slice(&second.data()[range]);
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    Ok(first)
}

pub fn render(plan: &Plan, view: &View, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    render_with_retained(plan, view, cancel, 0)
}

pub fn render_with_retained(
    plan: &Plan,
    view: &View,
    cancel: &AtomicBool,
    retained_bytes: usize,
) -> Result<Vec<u8>, String> {
    let admitted = View::bounded(
        view.world,
        view.size,
        view.stroke,
        view.shade,
        view.travel,
        view.invert,
    )
    .map(|mut bounded| {
        // Layer colors do not change what a request costs.
        bounded.layers = view.layers.clone();
        bounded
    });
    if admitted.as_ref() != Some(view) {
        return Err("Invalid or oversized Preview display request".into());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    projection_work_bytes(plan, view, retained_bytes)?;
    // Above twice the retained path budget a full view often restarts in two passes.
    let parallel = plan.count >= 2 * MAX_DEFERRED_SEGMENTS
        && u64::from(view.size[0]) * u64::from(view.size[1]) >= 262_144
        && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2);
    let pixmap = if parallel {
        render_parallel(plan, view, cancel)?
    } else {
        let mut pixmap = blank_pixmap(view)?;
        if !render_single_scan(plan, view, cancel, &mut pixmap)? {
            pixmap.fill(Color::from_rgba8(
                DISPLAY_BACKGROUND[0],
                DISPLAY_BACKGROUND[1],
                DISPLAY_BACKGROUND[2],
                255,
            ));
            render_layered(plan, view, cancel, &mut pixmap)?;
        }
        pixmap
    };
    // Opaque background means the premultiplied and ordinary RGB values coincide.
    let mut pixels = pixmap.take();
    if view.invert {
        for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            if index % 32768 == 0 && cancel.load(Ordering::Acquire) {
                return Err("Cancelled".into());
            }
            let rgb = display_rgb([pixel[0], pixel[1], pixel[2], 255], true);
            pixel[..3].copy_from_slice(&rgb);
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Geometry};

    #[test]
    fn parallel_split_requires_coverage_imbalance_and_visible_samples() {
        let cancel = AtomicBool::new(false);
        let mut plan = crate::processing::prepare(&Document::demo(), &cancel, |_, _| {}).unwrap();
        let [width, height] = [24, 40];
        plan.thumbnail_size = [width, height];
        plan.thumbnail = vec![255; width * height * 4];
        let [page_width, page_height] = plan.page;
        let view = |world| View::bounded(world, [200, 200], 2.2, true, true, false).unwrap();
        let page = view([0., 0., page_width, page_height]);
        let split = |plan: &Plan, view: &View| thumbnail_band_split(plan, view, &cancel).unwrap();
        assert_eq!(split(&plan, &page), 100);
        for row in (5..17).chain(23..31) {
            plan.thumbnail[row * width * 4..(row + 1) * width * 4].fill(100);
        }
        assert_eq!(split(&plan, &page), 100, "60/40 retains the midpoint");
        plan.thumbnail[23 * width * 4] = 255;
        assert!(split(&plan, &page) < 100, "more than 60% above");
        for crop in [
            [0., page_height * 0.69, page_width, page_height * 0.75],
            [0., 0., page_width * 0.2, page_height],
            [0., page_height, page_width, page_height * 1.5],
        ] {
            assert_eq!(split(&plan, &view(crop)), 100, "crop {crop:?}");
        }
        plan.thumbnail = plan
            .thumbnail
            .rchunks_exact(width * 4)
            .flatten()
            .copied()
            .collect();
        assert!(split(&plan, &page) > 100, "more than 60% below");
        let shifted = view([-page_width * 0.1, 0., page_width, page_height]);
        assert_eq!(split(&plan, &shifted), split(&plan, &page));
    }

    #[test]
    #[ignore = "Local exact-pixel comparison of Preview projection routes"]
    fn profile_parallel_projection_routes() {
        use sha2::{Digest, Sha256};
        use std::{path::PathBuf, sync::Arc, time::Instant};
        let cancel = Arc::new(AtomicBool::new(false));
        let fixture = std::env::var_os("SPARKLINE_PREVIEW_BANDS_PROJECT")
            .map(PathBuf::from)
            .expect("Set SPARKLINE_PREVIEW_BANDS_PROJECT to a local fixture");
        let doc = crate::project_storage::load(&fixture, &cancel)
            .unwrap()
            .document;
        let result = crate::preview::calculate(doc, Arc::clone(&cancel)).unwrap();
        let plan = result.plan;
        let view = View::bounded(
            [0., 0., plan.page[0], plan.page[1]],
            [1920, 1080],
            2.2,
            true,
            true,
            false,
        )
        .unwrap();
        let zoom = View::bounded(
            [
                plan.page[0] * 0.25,
                plan.page[1] * 0.25,
                plan.page[0] * 0.75,
                plan.page[1] * 0.75,
            ],
            view.size,
            view.stroke,
            view.shade,
            view.travel,
            view.invert,
        )
        .unwrap();
        let before = Sha256::digest(&plan.data);
        println!("plan={} motions={}", plan.id, plan.count);
        for (label, case) in [("whole_page", &view), ("zoom_2x", &zoom)] {
            projection_work_bytes(&plan, case, 0).unwrap();
            let serial = || {
                let start = Instant::now();
                let mut pixels = blank_pixmap(case).unwrap();
                render_layered(&plan, case, &cancel, &mut pixels).unwrap();
                (pixels.take(), start.elapsed().as_secs_f64() * 1000., 0)
            };
            let parallel = || {
                let start = Instant::now();
                let pixels = render_parallel_at(&plan, case, &cancel, case.size[1] / 2)
                    .unwrap()
                    .take();
                (
                    pixels,
                    start.elapsed().as_secs_f64() * 1000.,
                    case.size[1] / 2,
                )
            };
            let weighted = || {
                let start = Instant::now();
                let split = thumbnail_band_split(&plan, case, &cancel).unwrap();
                let pixels = render_parallel_at(&plan, case, &cancel, split)
                    .unwrap()
                    .take();
                (pixels, start.elapsed().as_secs_f64() * 1000., split)
            };
            let normal = render(&plan, case, &cancel).unwrap();
            let routes: [&dyn Fn() -> _; 3] = [&serial, &parallel, &weighted];
            for route in routes {
                drop(route());
            }
            let orders = [
                [0, 1, 2],
                [1, 2, 0],
                [2, 0, 1],
                [2, 1, 0],
                [0, 2, 1],
                [1, 0, 2],
            ];
            for (ordinal, order) in orders.into_iter().enumerate() {
                let mut results = [None, None, None];
                for index in order {
                    results[index] = Some(routes[index]());
                }
                let [(expected, serial_ms, _), (actual, parallel_ms, _), (estimated, estimated_ms, split)] =
                    results.map(Option::unwrap);
                assert!(
                    actual == expected,
                    "{label}: parallel must preserve every pixel"
                );
                assert!(
                    normal == expected,
                    "{label}: normal route must preserve every pixel"
                );
                assert!(
                    estimated == expected,
                    "{label}: estimated split changed pixels"
                );
                println!("bands302 view={label} ordinal={ordinal} serial_ms={serial_ms:.3} parallel_ms={parallel_ms:.3} estimated_ms={estimated_ms:.3} split={split}");
            }
        }
        assert_eq!(Sha256::digest(&plan.data), before);
        let token = Arc::new(AtomicBool::new(false));
        let worker_token = Arc::clone(&token);
        let worker_plan = Arc::clone(&plan);
        let worker =
            std::thread::spawn(move || render_parallel(&worker_plan, &view, &worker_token));
        std::thread::sleep(std::time::Duration::from_millis(2));
        let started = Instant::now();
        token.store(true, Ordering::Release);
        let cancelled = match worker.join().unwrap() {
            Ok(_) => false,
            Err(error) => {
                assert_eq!(error, "Cancelled");
                true
            }
        };
        println!(
            "bands302 cancelled={cancelled} cancel_to_join_ms={:.3}",
            started.elapsed().as_secs_f64() * 1000.
        );
    }

    #[test]
    #[ignore = "Local Nottingham display-route profiling; requires the retained private fixture"]
    fn profile_nottingham_display_routes_300() {
        use std::{path::Path, sync::Arc, time::Instant};
        let cancel = Arc::new(AtomicBool::new(false));
        let doc = crate::project_storage::load(
            Path::new("evidence/batch-248/native/Nottingham248.spark"),
            &cancel,
        )
        .unwrap()
        .document;
        let result = crate::preview::calculate(doc, Arc::clone(&cancel)).unwrap();
        let plan = result.plan;
        let view = View::bounded(
            [0., 0., plan.page[0], plan.page[1]],
            [1920, 1080],
            2.2,
            true,
            true,
            false,
        )
        .unwrap();
        let blank = || {
            let mut pixels = Pixmap::new(view.size[0], view.size[1]).unwrap();
            pixels.fill(Color::from_rgba8(
                DISPLAY_BACKGROUND[0],
                DISPLAY_BACKGROUND[1],
                DISPLAY_BACKGROUND[2],
                255,
            ));
            pixels
        };
        for ordinal in 0..3 {
            let mut attempted = blank();
            let started = Instant::now();
            let admitted = render_single_scan(&plan, &view, &cancel, &mut attempted).unwrap();
            let attempted_ms = started.elapsed().as_secs_f64() * 1000.;
            let mut layered = blank();
            let started = Instant::now();
            render_layered(&plan, &view, &cancel, &mut layered).unwrap();
            let layered_ms = started.elapsed().as_secs_f64() * 1000.;
            let started = Instant::now();
            let normal = render(&plan, &view, &cancel).unwrap();
            let normal_ms = started.elapsed().as_secs_f64() * 1000.;
            assert_eq!(normal, layered.data());
            println!("route300 ordinal={ordinal} single_admitted={admitted} attempted_ms={attempted_ms:.3} layered_ms={layered_ms:.3} normal_ms={normal_ms:.3}");
        }
    }
    #[test]
    fn retained_program_budget_refuses_before_projection_and_preserves_pixels_307() {
        let plan =
            crate::processing::prepare(&Document::demo(), &AtomicBool::new(false), |_, _| {})
                .unwrap();
        let view = View::bounded(
            [0., 0., plan.page[0], plan.page[1]],
            [257, 259],
            2.2,
            true,
            true,
            false,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let expected = render(&plan, &view, &cancel).unwrap();
        assert_eq!(
            render_with_retained(&plan, &view, &cancel, 150_000_000).unwrap(),
            expected
        );
        for retained in [crate::processing::resources::LIMIT, usize::MAX] {
            assert_eq!(
                render_with_retained(&plan, &view, &cancel, retained).unwrap_err(),
                crate::processing::resources::EXCEEDED
            );
        }
        assert!(!cancel.load(Ordering::Acquire));
    }

    #[test]
    fn parallel_bands_preserve_seams_colors_clipping_and_inversion_302() {
        let doc = Document::demo();
        let plan = crate::processing::prepare(&doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        let before = plan.data.clone();
        for world in [
            [0., 0., plan.page[0], plan.page[1]],
            [15., 21., 145., 101.],
            [-50., -40., 60., 90.],
        ] {
            for shade in [false, true] {
                for travel in [false, true] {
                    for invert in [false, true] {
                        let view =
                            View::bounded(world, [257, 259], 2.2, shade, travel, invert).unwrap();
                        let expected = render(&plan, &view, &AtomicBool::new(false)).unwrap();
                        let mut actual = render_parallel(&plan, &view, &AtomicBool::new(false))
                            .unwrap()
                            .take();
                        if invert {
                            for p in actual.chunks_exact_mut(4) {
                                let rgb = display_rgb([p[0], p[1], p[2], p[3]], true);
                                p[..3].copy_from_slice(&rgb);
                            }
                        }
                        assert_eq!(
                            actual, expected,
                            "world={world:?} shade={shade} travel={travel} invert={invert}"
                        );
                    }
                }
            }
        }
        assert_eq!(plan.data, before);
    }

    #[test]
    fn parallel_bands_reject_cancel_and_decode_failure_without_partial_frame_302() {
        let mut plan =
            crate::processing::prepare(&Document::demo(), &AtomicBool::new(false), |_, _| {})
                .unwrap();
        let view = View::bounded(
            [0., 0., plan.page[0], plan.page[1]],
            [127, 129],
            2.2,
            true,
            true,
            false,
        )
        .unwrap();
        assert_eq!(
            render_parallel(&plan, &view, &AtomicBool::new(true)).unwrap_err(),
            "Cancelled"
        );
        plan.count += 1;
        let token = AtomicBool::new(false);
        assert!(render_parallel(&plan, &view, &token).is_err());
        assert!(
            !token.load(Ordering::Acquire),
            "internal failure must not masquerade as operator cancellation"
        );
    }

    #[test]
    fn quality881_hidden_travel_draws_all_color_batches_in_one_pass() {
        let cancel = AtomicBool::new(false);
        let mut doc = Document::default();
        doc.add("Rectangle", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let mut plan = crate::processing::prepare(&doc, &cancel, |_, _| {}).unwrap();
        let mut view = View::bounded(
            [0., plan.page[1] - 40., 40., plan.page[1]],
            [64, 64],
            1.5,
            true,
            false,
            false,
        )
        .unwrap();
        // Display-only fixture. Repeat the same packed movements on alternating
        // visible layers until deferring the color batches would exceed the cap.
        let copies = MAX_DEFERRED_BATCHES + 2;
        let stride = plan.count;
        plan.data = plan.data.repeat(copies);
        plan.count *= copies;
        view.layers.colors = vec![(1, [255, 0, 0]), (2, [0, 255, 0])];
        view.layers.spans = Arc::new(
            (0..copies)
                .map(|n| (n * stride, (n + 1) * stride, 1 + (n % 2) as u64))
                .collect(),
        );
        let before = plan.data.clone();
        let mut actual = blank_pixmap(&view).unwrap();
        assert!(render_single_scan(&plan, &view, &cancel, &mut actual).unwrap());
        let mut expected = blank_pixmap(&view).unwrap();
        render_layered(&plan, &view, &cancel, &mut expected).unwrap();
        assert_eq!(actual.data(), expected.data());
        assert_ne!(actual.data(), blank_pixmap(&view).unwrap().data());
        assert_eq!(plan.data, before);
    }

    #[test]
    fn host164_single_scan_matches_layered_pixels_exactly() {
        let mut doc = Document::default();
        doc.add("Rectangle", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let plan = crate::processing::prepare(&doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        for shade in [false, true] {
            for travel in [false, true] {
                let view = View::bounded(
                    [0., plan.page[1] - 40., 40., plan.page[1]],
                    [301, 307],
                    1.5,
                    shade,
                    travel,
                    false,
                )
                .unwrap();
                let mut expected = Pixmap::new(view.size[0], view.size[1]).unwrap();
                expected.fill(Color::from_rgba8(
                    DISPLAY_BACKGROUND[0],
                    DISPLAY_BACKGROUND[1],
                    DISPLAY_BACKGROUND[2],
                    255,
                ));
                render_layered(&plan, &view, &AtomicBool::new(false), &mut expected).unwrap();
                let actual = render(&plan, &view, &AtomicBool::new(false)).unwrap();
                assert_eq!(actual, expected.take(), "shade={shade} travel={travel}");
            }
        }
    }

    #[test]
    fn bounded_view_and_f64_clip_preserve_cartesian_orientation() {
        let v = View::bounded([10., 20., 30., 40.], [400, 200], 2., true, true, false).unwrap();
        assert_eq!(v.point([10000, 40000]), [0., 0.]);
        assert_eq!(v.point([30000, 20000]), [400., 200.]);
        let clipped = clipped([-100000., 100.], [100000., 100.], [400, 200], 2.).unwrap();
        assert!((clipped[0][0] + 2.).abs() < 0.001 && (clipped[1][0] - 402.).abs() < 0.001);
        assert!(View::bounded([0., 0., 0., 1.], [10, 10], 1., true, true, false).is_none());
        let huge =
            View::bounded([0., 0., 1., 1.], [100000, 100000], 2., true, true, false).unwrap();
        assert!(u64::from(huge.size[0]) * u64::from(huge.size[1]) <= MAX_PIXELS);
    }
    #[test]
    fn feed_moves_with_laser_off_remain_travel_not_powered_marks() {
        let mut doc = Document::default();
        doc.add("Rectangle", Geometry::Rectangle, [10., 10.], [20., 20.]);
        doc.layers[0]
            .update_primary_stage(|stage| {
                stage.mode = crate::document::LayerMode::Fill;
                stage.fill.overscan_mm = 5.;
                stage.fill.spacing_mm = 2.;
            })
            .unwrap();
        let plan = crate::processing::prepare(&doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        let mut previous = plan.initial_position;
        let mut off = None;
        for index in 0..plan.count {
            let motion = plan.motion(index).unwrap();
            if motion.kind == 2 {
                off = Some((previous, motion.end));
            }
            previous = motion.end;
        }
        let (a, b) = off.expect("fixture must include feed motion with laser off");
        let midpoint = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
        let mut view = View::bounded(
            [0., plan.page[1] - 40., 40., plan.page[1]],
            [400, 400],
            2.,
            false,
            false,
            false,
        )
        .unwrap();
        let without = render(&plan, &view, &AtomicBool::new(false)).unwrap();
        view.travel = true;
        let with = render(&plan, &view, &AtomicBool::new(false)).unwrap();
        let p = view.point(midpoint);
        let index = (p[1] as usize * 400 + p[0] as usize) * 4;
        assert_eq!(&without[index..index + 4], &DISPLAY_BACKGROUND);
        assert_ne!(&with[index..index + 4], &DISPLAY_BACKGROUND);
    }
    #[test]
    fn diagonal_has_fractional_coverage_without_altering_the_complete_plan() {
        let mut doc = Document::default();
        doc.add("Rectangle", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let plan = crate::processing::prepare(&doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        let identity = plan.id.clone();
        let data = plan.data.clone();
        let view = View::bounded(
            [0., plan.page[1] - 40., 40., plan.page[1]],
            [301, 301],
            1.5,
            true,
            true,
            false,
        )
        .unwrap();
        let pixels = render(&plan, &view, &AtomicBool::new(false)).unwrap();
        assert_eq!(pixels.len(), 301 * 301 * 4);
        assert!(pixels
            .chunks_exact(4)
            .any(|p| p[0] > DISPLAY_BACKGROUND[0] && p[0] < DISPLAY_TRAVEL[0]));
        let mut inverted = view.clone();
        inverted.invert = true;
        let inverse = render(&plan, &inverted, &AtomicBool::new(false)).unwrap();
        for (a, b) in pixels.chunks_exact(4).zip(inverse.chunks_exact(4)) {
            assert_eq!(b[..3], display_rgb([a[0], a[1], a[2], a[3]], true));
        }
        assert_eq!(plan.data, data);
        assert_eq!(plan.id, identity);
        assert!(render(&plan, &view, &AtomicBool::new(true)).is_err());
    }
}
