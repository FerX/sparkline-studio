//! Pure, immutable raster adjustments, pixel transforms and bounded binary tracing.

use kurbo::{BezPath, Point};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[path = "image_tools/centerline.rs"]
mod centerline;
#[path = "image_tools/color_regions.rs"]
pub mod color_regions;
#[cfg(test)]
#[path = "image_tools/qualification_238.rs"]
mod qualification_238;
#[path = "image_tools/vectorize.rs"]
mod vectorize;

pub use color_regions::{
    suggest_color_palette, trace_color_regions, ColorOutput, ColorRegionLimits, ColorRegionPath,
    ColorRegionResult, ColorRegionSettings, ReviewedPalette,
};

pub use centerline::{
    trace_centerline, CenterlineMetrics, CenterlinePath, CenterlineResult, CenterlineSettings,
};

pub use vectorize::{
    smooth_vectorize, SmoothTraceFit, SmoothTracePreset, SmoothTraceSettings, VectorShape,
    VectorizeResult,
};

pub(crate) fn validate_smooth_trace_settings(
    settings: &SmoothTraceSettings,
) -> Result<(), ImageError> {
    vectorize::validate_settings(settings)
}

/// Maximum pixel count retained for one immutable source image.
///
/// This is a persistence/editor budget. Processing keeps its separate, lower
/// working-raster budget below.
pub const MAX_SOURCE_PIXELS: u64 = 64_000_000;
/// Maximum total bytes retained by distinct embedded source assets in a document.
pub const MAX_EMBEDDED_ASSET_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PROCESS_PIXELS: u64 = 4_000_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ImageSource {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    pub physical_mm: [f64; 2],
}

impl ImageSource {
    pub fn new(
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
        physical_mm: [f64; 2],
    ) -> Result<Self, ImageError> {
        validate_image(width, height, rgba.len(), physical_mm)?;
        Ok(Self {
            width,
            height,
            rgba,
            physical_mm,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    pub physical_mm: [f64; 2],
}

impl ProcessedImage {
    pub fn as_source(&self) -> ImageSource {
        ImageSource {
            width: self.width,
            height: self.height,
            rgba: self.rgba.clone(),
            physical_mm: self.physical_mm,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Dither {
    None,
    Threshold,
    Ordered4x4,
    FloydSteinberg,
    Atkinson,
    Stucki,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToneSettings {
    pub invert: bool,
    /// Normalized addition in `[-1, 1]`.
    pub brightness: f64,
    /// Normalized contrast in `[-0.99, 0.99]`.
    pub contrast: f64,
    /// Positive gamma in `[0.1, 10]`, matching the canonical raster engine.
    pub gamma: f64,
    /// Luminance threshold in `[0, 1]`; darker pixels become black.
    pub threshold: f64,
    pub dither: Dither,
}

impl Default for ToneSettings {
    fn default() -> Self {
        Self {
            invert: false,
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            threshold: 0.5,
            dither: Dither::None,
        }
    }
}

/// Cancellation observed by native owned jobs and borrowed application preparation.
pub trait ImageCancellation: Sync {
    fn is_cancelled(&self) -> bool;
    fn checkpoint(&self) -> Result<(), ImageError> {
        if self.is_cancelled() {
            Err(ImageError::Cancelled)
        } else {
            Ok(())
        }
    }
}
impl ImageCancellation for AtomicBool {
    fn is_cancelled(&self) -> bool {
        self.load(Ordering::Acquire)
    }
}
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl ImageCancellation for CancellationToken {
    fn is_cancelled(&self) -> bool {
        CancellationToken::is_cancelled(self)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum QuarterTurn {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

/// Persisted nondestructive image state. `original` is never rewritten by edits.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StoredImageEdits {
    pub original: ImageSource,
    pub crop: Option<CropRect>,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub quarter_turn: QuarterTurn,
    pub tone: ToneSettings,
}

impl StoredImageEdits {
    pub fn new(original: ImageSource) -> Self {
        Self {
            original,
            crop: None,
            flip_horizontal: false,
            flip_vertical: false,
            quarter_turn: QuarterTurn::None,
            tone: ToneSettings::default(),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        validate_image(
            self.original.width,
            self.original.height,
            self.original.rgba.len(),
            self.original.physical_mm,
        )
        .map_err(|error| format!("Invalid embedded image: {error:?}"))?;
        validate_tone(self.tone)
            .map_err(|error| format!("Invalid image adjustments: {error:?}"))?;
        if let Some(crop) = self.crop {
            let end_x = crop.x.checked_add(crop.width);
            let end_y = crop.y.checked_add(crop.height);
            if crop.width == 0
                || crop.height == 0
                || end_x.is_none_or(|end| end > self.original.width)
                || end_y.is_none_or(|end| end > self.original.height)
            {
                return Err("Image crop is empty or outside the embedded source".into());
            }
        }
        Ok(())
    }

    /// Derive immutable-source axis calibration from the object's current size.
    pub fn source_axis_scale_for_placement(
        &self,
        current_physical_mm: [f64; 2],
    ) -> Result<[f64; 2], ImageError> {
        if !current_physical_mm.into_iter().all(f64::is_finite)
            || current_physical_mm.into_iter().any(|value| value <= 0.0)
        {
            return Err(ImageError::InvalidPhysicalSize);
        }
        let old = self.transformed_physical_mm([1.0, 1.0])?;
        let result_axes = [
            current_physical_mm[0] / old[0],
            current_physical_mm[1] / old[1],
        ];
        Ok(match self.quarter_turn {
            QuarterTurn::Clockwise90 | QuarterTurn::Clockwise270 => {
                [result_axes[1], result_axes[0]]
            }
            QuarterTurn::None | QuarterTurn::Clockwise180 => result_axes,
        })
    }

    /// Physical extent only; never allocate or transform pixel buffers for calibration.
    pub fn transformed_physical_mm(
        &self,
        source_axis_scale: [f64; 2],
    ) -> Result<[f64; 2], ImageError> {
        self.validate().map_err(ImageError::InvalidStoredEdits)?;
        if source_axis_scale.iter().any(|v| !v.is_finite() || *v <= 0.) {
            return Err(ImageError::InvalidPhysicalSize);
        }
        let mut size = [
            self.original.physical_mm[0] * source_axis_scale[0],
            self.original.physical_mm[1] * source_axis_scale[1],
        ];
        if let Some(crop) = self.crop {
            size = [
                size[0] * f64::from(crop.width) / f64::from(self.original.width),
                size[1] * f64::from(crop.height) / f64::from(self.original.height),
            ];
        }
        if matches!(
            self.quarter_turn,
            QuarterTurn::Clockwise90 | QuarterTurn::Clockwise270
        ) {
            size.swap(0, 1);
        }
        if size.iter().any(|v| !v.is_finite() || *v <= 0.) {
            return Err(ImageError::InvalidPhysicalSize);
        }
        Ok(size)
    }

    /// Apply source transforms after calibrating the immutable source axes.
    ///
    /// The scale is derived once when an editor opens. Applying it before crop
    /// and rotation preserves artwork scale without stretching a new crop or
    /// rotating pixels into the old aspect ratio.
    pub fn transformed_source(
        &self,
        source_axis_scale: [f64; 2],
        cancel: &impl ImageCancellation,
    ) -> Result<ImageSource, ImageError> {
        cancel.checkpoint()?;
        self.validate().map_err(ImageError::InvalidStoredEdits)?;
        if !source_axis_scale.into_iter().all(f64::is_finite)
            || source_axis_scale.into_iter().any(|value| value <= 0.0)
        {
            return Err(ImageError::InvalidPhysicalSize);
        }
        let mut transformed = self.original.clone();
        transformed.physical_mm = [
            transformed.physical_mm[0] * source_axis_scale[0],
            transformed.physical_mm[1] * source_axis_scale[1],
        ];
        if let Some(rect) = self.crop {
            transformed = crop(&transformed, rect, cancel)?.as_source();
        }
        if self.flip_horizontal {
            transformed = flip_horizontal(&transformed, cancel)?.as_source();
        }
        if self.flip_vertical {
            transformed = flip_vertical(&transformed, cancel)?.as_source();
        }
        if self.quarter_turn != QuarterTurn::None {
            transformed = rotate_quarter(&transformed, self.quarter_turn, cancel)?.as_source();
        }
        Ok(transformed)
    }

    pub fn processed_preview(
        &self,
        source_axis_scale: [f64; 2],
        cancel: &impl ImageCancellation,
    ) -> Result<ProcessedImage, ImageError> {
        process(
            &self.transformed_source(source_axis_scale, cancel)?,
            &self.tone,
            cancel,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceSettings {
    pub threshold: u8,
    pub max_pixels: u64,
    pub max_edges: usize,
    pub max_contours: usize,
}

impl Default for TraceSettings {
    fn default() -> Self {
        Self {
            threshold: 128,
            max_pixels: 4_000_000,
            max_edges: 16_000_000,
            max_contours: 100_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TraceContour {
    pub path: BezPath,
    pub signed_area_mm2: f64,
    pub hole: bool,
}

#[derive(Clone, Debug)]
pub struct TraceResult {
    pub contours: Vec<TraceContour>,
    pub source: ProcessedImage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    InvalidDimensions,
    InvalidByteLength { expected: usize, actual: usize },
    InvalidPhysicalSize,
    InvalidSettings(&'static str),
    InvalidStoredEdits(String),
    InvalidCrop,
    PixelBudgetExceeded,
    EdgeBudgetExceeded,
    ContourBudgetExceeded,
    ShapeBudgetExceeded,
    CommandBudgetExceeded,
    OpenBoundary,
    Vectorizer(String),
    Cancelled,
}

pub fn process(
    source: &ImageSource,
    settings: &ToneSettings,
    cancel: &impl ImageCancellation,
) -> Result<ProcessedImage, ImageError> {
    validate_image(
        source.width,
        source.height,
        source.rgba.len(),
        source.physical_mm,
    )?;
    validate_tone(*settings)?;
    cancel.checkpoint()?;
    let count = pixel_count(source.width, source.height)? as usize;
    if count as u64 > MAX_PROCESS_PIXELS {
        return Err(ImageError::PixelBudgetExceeded);
    }
    let mut luminance = Vec::with_capacity(count);
    for (index, pixel) in source.rgba.chunks_exact(4).enumerate() {
        if index & 0x3fff == 0 {
            cancel.checkpoint()?;
        }
        luminance.push(adjusted_luminance(pixel, *settings));
    }
    apply_dither(
        &mut luminance,
        source.width as usize,
        source.height as usize,
        *settings,
        cancel,
    )?;
    let mut rgba = Vec::with_capacity(count * 4);
    for (index, value) in luminance.into_iter().enumerate() {
        if index & 0x3fff == 0 {
            cancel.checkpoint()?;
        }
        let byte = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        rgba.extend_from_slice(&[byte, byte, byte, 255]);
    }
    Ok(ProcessedImage {
        width: source.width,
        height: source.height,
        rgba: Arc::new(rgba),
        physical_mm: source.physical_mm,
    })
}

/// White-composite and adjust each RGB channel once while retaining source alpha.
///
/// Retained alpha is the reviewed visibility boundary for color-region tracing. A
/// caller displaying these already-composited RGB bytes must use an opaque preview
/// texture so the UI does not composite the source alpha a second time.
pub fn process_color(
    source: &ImageSource,
    settings: &ToneSettings,
    cancel: &impl ImageCancellation,
) -> Result<ImageSource, ImageError> {
    validate_image(
        source.width,
        source.height,
        source.rgba.len(),
        source.physical_mm,
    )?;
    validate_tone(*settings)?;
    if settings.dither != Dither::None {
        return Err(ImageError::InvalidSettings(
            "color-region processing does not support dithering",
        ));
    }
    cancel.checkpoint()?;
    let count = pixel_count(source.width, source.height)? as usize;
    if count as u64 > MAX_PROCESS_PIXELS {
        return Err(ImageError::PixelBudgetExceeded);
    }
    let mut rgba = Vec::with_capacity(source.rgba.len());
    for (index, pixel) in source.rgba.chunks_exact(4).enumerate() {
        if index & 0x3fff == 0 {
            cancel.checkpoint()?;
        }
        let alpha = f64::from(pixel[3]) / 255.0;
        for &channel in &pixel[..3] {
            let composite = (f64::from(channel) / 255.0) * alpha + (1.0 - alpha);
            let byte = (adjusted_value(composite, *settings) * 255.0).round() as u8;
            rgba.push(byte);
        }
        rgba.push(pixel[3]);
    }
    Ok(ImageSource {
        width: source.width,
        height: source.height,
        rgba: Arc::new(rgba),
        physical_mm: source.physical_mm,
    })
}

pub fn crop(
    source: &ImageSource,
    rect: CropRect,
    cancel: &impl ImageCancellation,
) -> Result<ProcessedImage, ImageError> {
    validate_image(
        source.width,
        source.height,
        source.rgba.len(),
        source.physical_mm,
    )?;
    let end_x = rect
        .x
        .checked_add(rect.width)
        .ok_or(ImageError::InvalidCrop)?;
    let end_y = rect
        .y
        .checked_add(rect.height)
        .ok_or(ImageError::InvalidCrop)?;
    if rect.width == 0 || rect.height == 0 || end_x > source.width || end_y > source.height {
        return Err(ImageError::InvalidCrop);
    }
    let row_bytes = rect.width as usize * 4;
    let source_stride = source.width as usize * 4;
    let mut rgba = Vec::with_capacity(row_bytes * rect.height as usize);
    for y in rect.y..end_y {
        cancel.checkpoint()?;
        let start = y as usize * source_stride + rect.x as usize * 4;
        rgba.extend_from_slice(&source.rgba[start..start + row_bytes]);
    }
    Ok(ProcessedImage {
        width: rect.width,
        height: rect.height,
        rgba: Arc::new(rgba),
        physical_mm: [
            source.physical_mm[0] * rect.width as f64 / source.width as f64,
            source.physical_mm[1] * rect.height as f64 / source.height as f64,
        ],
    })
}

pub fn flip_horizontal(
    source: &ImageSource,
    cancel: &impl ImageCancellation,
) -> Result<ProcessedImage, ImageError> {
    transform_pixels(
        source,
        source.width,
        source.height,
        source.physical_mm,
        cancel,
        |x, y| (source.width - 1 - x, y),
    )
}

pub fn flip_vertical(
    source: &ImageSource,
    cancel: &impl ImageCancellation,
) -> Result<ProcessedImage, ImageError> {
    transform_pixels(
        source,
        source.width,
        source.height,
        source.physical_mm,
        cancel,
        |x, y| (x, source.height - 1 - y),
    )
}

pub fn rotate_quarter(
    source: &ImageSource,
    turn: QuarterTurn,
    cancel: &impl ImageCancellation,
) -> Result<ProcessedImage, ImageError> {
    match turn {
        QuarterTurn::None => Ok(ProcessedImage {
            width: source.width,
            height: source.height,
            rgba: source.rgba.clone(),
            physical_mm: source.physical_mm,
        }),
        QuarterTurn::Clockwise90 => transform_pixels(
            source,
            source.height,
            source.width,
            [source.physical_mm[1], source.physical_mm[0]],
            cancel,
            |x, y| (y, source.height - 1 - x),
        ),
        QuarterTurn::Clockwise180 => transform_pixels(
            source,
            source.width,
            source.height,
            source.physical_mm,
            cancel,
            |x, y| (source.width - 1 - x, source.height - 1 - y),
        ),
        QuarterTurn::Clockwise270 => transform_pixels(
            source,
            source.height,
            source.width,
            [source.physical_mm[1], source.physical_mm[0]],
            cancel,
            |x, y| (source.width - 1 - y, x),
        ),
    }
}

pub fn trace_binary(
    source: &ProcessedImage,
    settings: &TraceSettings,
    cancel: &impl ImageCancellation,
) -> Result<TraceResult, ImageError> {
    validate_image(
        source.width,
        source.height,
        source.rgba.len(),
        source.physical_mm,
    )?;
    let pixels = pixel_count(source.width, source.height)?;
    if settings.max_pixels == 0 || pixels > settings.max_pixels {
        return Err(ImageError::PixelBudgetExceeded);
    }
    if settings.max_edges == 0 || settings.max_contours == 0 {
        return Err(ImageError::InvalidSettings(
            "trace budgets must be positive",
        ));
    }
    cancel.checkpoint()?;
    let width = source.width as usize;
    let height = source.height as usize;
    let mut mask = Vec::with_capacity(pixels as usize);
    for (index, pixel) in source.rgba.chunks_exact(4).enumerate() {
        if index & 0x3fff == 0 {
            cancel.checkpoint()?;
        }
        let luminosity = composite_luminance(pixel);
        mask.push(luminosity < settings.threshold as f64 / 255.0);
    }
    let mut edges = BTreeSet::new();
    for y in 0..height {
        cancel.checkpoint()?;
        for x in 0..width {
            if !mask[y * width + x] {
                continue;
            }
            let x = x as i64;
            let y = y as i64;
            let filled = |px: i64, py: i64| {
                px >= 0
                    && py >= 0
                    && (px as usize) < width
                    && (py as usize) < height
                    && mask[py as usize * width + px as usize]
            };
            if !filled(x, y - 1) {
                edges.insert(((x, y), (x + 1, y)));
            }
            if !filled(x + 1, y) {
                edges.insert(((x + 1, y), (x + 1, y + 1)));
            }
            if !filled(x, y + 1) {
                edges.insert(((x + 1, y + 1), (x, y + 1)));
            }
            if !filled(x - 1, y) {
                edges.insert(((x, y + 1), (x, y)));
            }
            if edges.len() > settings.max_edges {
                return Err(ImageError::EdgeBudgetExceeded);
            }
        }
    }
    let loops = follow_loops(edges, settings.max_contours, cancel)?;
    let sx = source.physical_mm[0] / source.width as f64;
    let sy = source.physical_mm[1] / source.height as f64;
    let mut contours = Vec::with_capacity(loops.len());
    for points in loops {
        cancel.checkpoint()?;
        let points: Vec<Point> = points
            .into_iter()
            .map(|(x, y)| Point::new(x as f64 * sx, y as f64 * sy))
            .collect();
        let area = signed_area(&points);
        let mut path = BezPath::new();
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        path.close_path();
        contours.push(TraceContour {
            path,
            signed_area_mm2: area,
            hole: area < 0.0,
        });
    }
    contours.sort_by(|a, b| {
        a.hole
            .cmp(&b.hole)
            .then_with(|| b.signed_area_mm2.abs().total_cmp(&a.signed_area_mm2.abs()))
    });
    Ok(TraceResult {
        contours,
        source: source.clone(),
    })
}

fn validate_image(
    width: u32,
    height: u32,
    byte_len: usize,
    physical_mm: [f64; 2],
) -> Result<(), ImageError> {
    let pixels = pixel_count(width, height)?;
    if pixels > MAX_SOURCE_PIXELS {
        return Err(ImageError::PixelBudgetExceeded);
    }
    let expected = usize::try_from(pixels)
        .ok()
        .and_then(|value| value.checked_mul(4))
        .ok_or(ImageError::InvalidDimensions)?;
    if byte_len != expected {
        return Err(ImageError::InvalidByteLength {
            expected,
            actual: byte_len,
        });
    }
    if !physical_mm.into_iter().all(f64::is_finite)
        || physical_mm[0] <= 0.0
        || physical_mm[1] <= 0.0
    {
        return Err(ImageError::InvalidPhysicalSize);
    }
    Ok(())
}

fn pixel_count(width: u32, height: u32) -> Result<u64, ImageError> {
    if width == 0 || height == 0 {
        return Err(ImageError::InvalidDimensions);
    }
    u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or(ImageError::InvalidDimensions)
}

pub(crate) fn validate_tone(settings: ToneSettings) -> Result<(), ImageError> {
    if !settings.brightness.is_finite()
        || !(-1.0..=1.0).contains(&settings.brightness)
        || !settings.contrast.is_finite()
        || !(-0.99..=0.99).contains(&settings.contrast)
        || !settings.gamma.is_finite()
        || !(0.1..=10.0).contains(&settings.gamma)
        || !settings.threshold.is_finite()
        || !(0.0..=1.0).contains(&settings.threshold)
    {
        return Err(ImageError::InvalidSettings("invalid tonal settings"));
    }
    Ok(())
}

fn composite_luminance(pixel: &[u8]) -> f64 {
    let alpha = pixel[3] as f64 / 255.0;
    let encoded =
        (0.2126 * pixel[0] as f64 + 0.7152 * pixel[1] as f64 + 0.0722 * pixel[2] as f64) / 255.0;
    encoded * alpha + (1.0 - alpha)
}

fn adjusted_luminance(pixel: &[u8], settings: ToneSettings) -> f64 {
    adjusted_value(composite_luminance(pixel), settings)
}

fn adjusted_value(mut value: f64, settings: ToneSettings) -> f64 {
    value = (value + settings.brightness).clamp(0.0, 1.0);
    let contrast = (1.0 + settings.contrast) / (1.0 - settings.contrast);
    value = ((value - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
    value = value.powf(1.0 / settings.gamma).clamp(0.0, 1.0);
    if settings.invert {
        value = 1.0 - value;
    }
    value
}

fn apply_dither(
    values: &mut [f64],
    width: usize,
    height: usize,
    settings: ToneSettings,
    cancel: &impl ImageCancellation,
) -> Result<(), ImageError> {
    match settings.dither {
        Dither::None => return Ok(()),
        Dither::Threshold => {
            for (index, value) in values.iter_mut().enumerate() {
                if index & 0x3fff == 0 {
                    cancel.checkpoint()?;
                }
                *value = if *value < settings.threshold {
                    0.0
                } else {
                    1.0
                };
            }
            return Ok(());
        }
        Dither::Ordered4x4 => {
            const BAYER: [[u8; 4]; 4] =
                [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
            for y in 0..height {
                cancel.checkpoint()?;
                for x in 0..width {
                    let threshold = (BAYER[y % 4][x % 4] as f64 + 0.5) / 16.0;
                    let index = y * width + x;
                    values[index] = if values[index] < threshold { 0.0 } else { 1.0 };
                }
            }
            return Ok(());
        }
        _ => {}
    }
    let (weights, divisor): (&[(isize, usize, f64)], f64) = match settings.dither {
        Dither::FloydSteinberg => (&[(1, 0, 7.0), (-1, 1, 3.0), (0, 1, 5.0), (1, 1, 1.0)], 16.0),
        Dither::Atkinson => (
            &[
                (1, 0, 1.0),
                (2, 0, 1.0),
                (-1, 1, 1.0),
                (0, 1, 1.0),
                (1, 1, 1.0),
                (0, 2, 1.0),
            ],
            8.0,
        ),
        Dither::Stucki => (
            &[
                (1, 0, 8.0),
                (2, 0, 4.0),
                (-2, 1, 2.0),
                (-1, 1, 4.0),
                (0, 1, 8.0),
                (1, 1, 4.0),
                (2, 1, 2.0),
                (-2, 2, 1.0),
                (-1, 2, 2.0),
                (0, 2, 4.0),
                (1, 2, 2.0),
                (2, 2, 1.0),
            ],
            42.0,
        ),
        _ => unreachable!(),
    };
    for y in 0..height {
        cancel.checkpoint()?;
        for x in 0..width {
            let index = y * width + x;
            let old = values[index].clamp(0.0, 1.0);
            let new = if old < 0.5 { 0.0 } else { 1.0 };
            values[index] = new;
            let error = old - new;
            for &(dx, dy, weight) in weights {
                let nx = x as isize + dx;
                let ny = y + dy;
                if nx >= 0 && (nx as usize) < width && ny < height {
                    values[ny * width + nx as usize] += error * weight / divisor;
                }
            }
        }
    }
    Ok(())
}

fn transform_pixels(
    source: &ImageSource,
    width: u32,
    height: u32,
    physical_mm: [f64; 2],
    cancel: &impl ImageCancellation,
    source_coordinate: impl Fn(u32, u32) -> (u32, u32),
) -> Result<ProcessedImage, ImageError> {
    validate_image(
        source.width,
        source.height,
        source.rgba.len(),
        source.physical_mm,
    )?;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        cancel.checkpoint()?;
        for x in 0..width {
            if x & 0x3fff == 0 {
                cancel.checkpoint()?;
            }
            let (sx, sy) = source_coordinate(x, y);
            let index = (sy as usize * source.width as usize + sx as usize) * 4;
            rgba.extend_from_slice(&source.rgba[index..index + 4]);
        }
    }
    Ok(ProcessedImage {
        width,
        height,
        rgba: Arc::new(rgba),
        physical_mm,
    })
}

type GridPoint = (i64, i64);
type Edge = (GridPoint, GridPoint);

fn follow_loops(
    mut edges: BTreeSet<Edge>,
    max_contours: usize,
    cancel: &impl ImageCancellation,
) -> Result<Vec<Vec<GridPoint>>, ImageError> {
    let mut outgoing: BTreeMap<GridPoint, BTreeSet<GridPoint>> = BTreeMap::new();
    for &(from, to) in &edges {
        outgoing.entry(from).or_default().insert(to);
    }
    let mut loops = Vec::new();
    while let Some(&(start, first)) = edges.iter().next() {
        cancel.checkpoint()?;
        let mut points = vec![start];
        let mut previous = start;
        let mut current = first;
        remove_edge(&mut edges, &mut outgoing, (start, first));
        while current != start {
            cancel.checkpoint()?;
            points.push(current);
            let incoming = (current.0 - previous.0, current.1 - previous.1);
            let candidates = outgoing.get(&current).ok_or(ImageError::OpenBoundary)?;
            let next = candidates
                .iter()
                .filter(|&&candidate| edges.contains(&(current, candidate)))
                .min_by_key(|&&candidate| {
                    turn_rank(incoming, (candidate.0 - current.0, candidate.1 - current.1))
                })
                .copied()
                .ok_or(ImageError::OpenBoundary)?;
            remove_edge(&mut edges, &mut outgoing, (current, next));
            previous = current;
            current = next;
        }
        loops.push(points);
        if loops.len() > max_contours {
            return Err(ImageError::ContourBudgetExceeded);
        }
    }
    Ok(loops)
}

fn remove_edge(
    edges: &mut BTreeSet<Edge>,
    outgoing: &mut BTreeMap<GridPoint, BTreeSet<GridPoint>>,
    edge: Edge,
) {
    edges.remove(&edge);
    if let Some(destinations) = outgoing.get_mut(&edge.0) {
        destinations.remove(&edge.1);
    }
}

fn turn_rank(incoming: GridPoint, outgoing: GridPoint) -> usize {
    const ORDER: [GridPoint; 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let before = ORDER.iter().position(|&value| value == incoming).unwrap();
    let after = ORDER.iter().position(|&value| value == outgoing).unwrap();
    match (after + 4 - before) % 4 {
        1 => 0, // right turn in Y-down coordinates
        0 => 1,
        3 => 2,
        _ => 3,
    }
}

fn signed_area(points: &[Point]) -> f64 {
    let mut area = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        area += a.x * b.y - b.x * a.y;
    }
    area * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(width: u32, height: u32, pixels: &[[u8; 4]]) -> ImageSource {
        ImageSource::new(
            width,
            height,
            Arc::new(pixels.iter().flatten().copied().collect()),
            [width as f64 * 2.0, height as f64 * 3.0],
        )
        .unwrap()
    }

    fn pixel(image: &ProcessedImage, x: u32, y: u32) -> [u8; 4] {
        let index = (y as usize * image.width as usize + x as usize) * 4;
        image.rgba[index..index + 4].try_into().unwrap()
    }

    #[test]
    fn processing_preserves_source_and_composites_alpha_on_white() {
        let original = source(2, 1, &[[255, 0, 0, 255], [0, 0, 0, 0]]);
        let bytes = original.rgba.clone();
        let result = process(
            &original,
            &ToneSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(Arc::ptr_eq(&bytes, &original.rgba));
        assert_eq!(&*original.rgba, &[255, 0, 0, 255, 0, 0, 0, 0]);
        assert_eq!(pixel(&result, 0, 0), [54, 54, 54, 255]);
        assert_eq!(pixel(&result, 1, 0), [255, 255, 255, 255]);
    }

    #[test]
    fn color_processing_composites_channels_once_and_retains_review_alpha() {
        let original = source(2, 1, &[[255, 0, 0, 128], [0, 64, 128, 255]]);
        let original_bytes = original.rgba.clone();
        let result = process_color(
            &original,
            &ToneSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(Arc::ptr_eq(&original_bytes, &original.rgba));
        assert_eq!(&*original.rgba, &[255, 0, 0, 128, 0, 64, 128, 255]);
        assert_eq!(&*result.rgba, &[255, 127, 127, 128, 0, 64, 128, 255]);

        let adjusted = process_color(
            &source(1, 1, &[[0, 64, 128, 255]]),
            &ToneSettings {
                brightness: 0.1,
                ..ToneSettings::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        // Preserve the shared scalar tone function's binary-float rounding exactly.
        assert_eq!(&*adjusted.rgba, &[25, 90, 154, 255]);
    }

    #[test]
    fn color_processing_rejects_dither_instead_of_resetting_it() {
        let original = source(1, 1, &[[0, 64, 128, 255]]);
        assert_eq!(
            process_color(
                &original,
                &ToneSettings {
                    dither: Dither::Threshold,
                    ..ToneSettings::default()
                },
                &CancellationToken::default()
            ),
            Err(ImageError::InvalidSettings(
                "color-region processing does not support dithering"
            ))
        );
    }

    #[test]
    fn threshold_and_dithers_are_deterministic() {
        let original = source(4, 2, &[[96, 96, 96, 255]; 8]);
        for dither in [
            Dither::Threshold,
            Dither::Ordered4x4,
            Dither::FloydSteinberg,
            Dither::Atkinson,
            Dither::Stucki,
        ] {
            let settings = ToneSettings {
                dither,
                ..ToneSettings::default()
            };
            let first = process(&original, &settings, &CancellationToken::default()).unwrap();
            let second = process(&original, &settings, &CancellationToken::default()).unwrap();
            assert_eq!(first.rgba, second.rgba);
            assert!(first.rgba.chunks_exact(4).all(|pixel| {
                pixel[0] == pixel[1]
                    && pixel[1] == pixel[2]
                    && matches!(pixel[0], 0 | 255)
                    && pixel[3] == 255
            }));
        }
        let ordered = process(
            &original,
            &ToneSettings {
                dither: Dither::Ordered4x4,
                ..ToneSettings::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        let known = ordered
            .rgba
            .chunks_exact(4)
            .map(|pixel| pixel[0])
            .collect::<Vec<_>>();
        assert_eq!(known, vec![255, 0, 255, 0, 0, 255, 0, 0]);
    }

    #[test]
    fn crop_flip_and_rotation_have_explicit_pixel_and_physical_semantics() {
        let original = source(
            2,
            3,
            &[
                [1, 0, 0, 255],
                [2, 0, 0, 255],
                [3, 0, 0, 255],
                [4, 0, 0, 255],
                [5, 0, 0, 255],
                [6, 0, 0, 255],
            ],
        );
        let cropped = crop(
            &original,
            CropRect {
                x: 1,
                y: 1,
                width: 1,
                height: 2,
            },
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!((cropped.width, cropped.height), (1, 2));
        assert_eq!(cropped.physical_mm, [2.0, 6.0]);
        assert_eq!(pixel(&cropped, 0, 0)[0], 4);
        assert_eq!(pixel(&cropped, 0, 1)[0], 6);
        let horizontal = flip_horizontal(&original, &CancellationToken::default()).unwrap();
        assert_eq!(pixel(&horizontal, 0, 0)[0], 2);
        assert_eq!(pixel(&horizontal, 1, 2)[0], 5);
        let vertical = flip_vertical(&original, &CancellationToken::default()).unwrap();
        assert_eq!(pixel(&vertical, 0, 0)[0], 5);
        let rotated = rotate_quarter(
            &original,
            QuarterTurn::Clockwise90,
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!((rotated.width, rotated.height), (3, 2));
        assert_eq!(rotated.physical_mm, [9.0, 4.0]);
        assert_eq!(pixel(&rotated, 0, 0)[0], 5);
        assert_eq!(pixel(&rotated, 2, 0)[0], 1);
        assert_eq!(pixel(&rotated, 0, 1)[0], 6);
    }

    #[test]
    fn cancellation_and_budgets_return_no_proposal() {
        let original = source(1, 1, &[[0, 0, 0, 255]]);
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(
            process(&original, &ToneSettings::default(), &cancel),
            Err(ImageError::Cancelled)
        );
        let processed = ProcessedImage {
            width: 1,
            height: 1,
            rgba: original.rgba.clone(),
            physical_mm: original.physical_mm,
        };
        assert!(matches!(
            trace_binary(
                &processed,
                &TraceSettings {
                    max_pixels: 0,
                    ..TraceSettings::default()
                },
                &CancellationToken::default(),
            ),
            Err(ImageError::PixelBudgetExceeded)
        ));
        assert!(matches!(
            trace_binary(&processed, &TraceSettings::default(), &cancel),
            Err(ImageError::Cancelled)
        ));
        assert!(matches!(
            crop(
                &original,
                CropRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                &cancel,
            ),
            Err(ImageError::Cancelled)
        ));
    }

    #[test]
    fn binary_trace_preserves_a_hole_and_physical_area() {
        let mut pixels = vec![[0, 0, 0, 255]; 9];
        pixels[4] = [255, 255, 255, 255];
        let original = source(3, 3, &pixels);
        let processed = ProcessedImage {
            width: original.width,
            height: original.height,
            rgba: original.rgba.clone(),
            physical_mm: [6.0, 6.0],
        };
        let result = trace_binary(
            &processed,
            &TraceSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.contours.len(), 2);
        assert!(!result.contours[0].hole);
        assert!(result.contours[1].hole);
        assert!((result.contours[0].signed_area_mm2 - 36.0).abs() < 1e-12);
        assert!((result.contours[1].signed_area_mm2 + 4.0).abs() < 1e-12);
        assert!(Arc::ptr_eq(&result.source.rgba, &processed.rgba));
    }

    #[test]
    fn binary_trace_keeps_diagonal_pixels_as_separate_islands() {
        let original = source(
            2,
            2,
            &[
                [0, 0, 0, 255],
                [255, 255, 255, 255],
                [255, 255, 255, 255],
                [0, 0, 0, 255],
            ],
        );
        let processed = ProcessedImage {
            width: original.width,
            height: original.height,
            rgba: original.rgba.clone(),
            physical_mm: [2.0, 2.0],
        };
        let result = trace_binary(
            &processed,
            &TraceSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.contours.len(), 2);
        assert!(result.contours.iter().all(|contour| !contour.hole));
        assert!(result
            .contours
            .iter()
            .all(|contour| (contour.signed_area_mm2 - 1.0).abs() < 1e-12));
    }

    #[test]
    fn stored_edits_preserve_original_and_calibrate_before_new_transforms() {
        let original = source(4, 2, &[[10, 20, 30, 255]; 8]);
        let mut edits = StoredImageEdits::new(original.clone());
        let scale = edits
            .source_axis_scale_for_placement([100.0, 50.0])
            .unwrap();
        assert_eq!(scale, [12.5, 50.0 / 6.0]);

        edits.quarter_turn = QuarterTurn::Clockwise90;
        let rotated = edits
            .transformed_source(scale, &CancellationToken::default())
            .unwrap();
        assert_eq!(rotated.physical_mm, [50.0, 100.0]);

        edits.quarter_turn = QuarterTurn::None;
        edits.crop = Some(CropRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        });
        let cropped = edits
            .transformed_source(scale, &CancellationToken::default())
            .unwrap();
        assert_eq!(cropped.physical_mm, [50.0, 50.0]);
        assert!(Arc::ptr_eq(&edits.original.rgba, &original.rgba));
        assert_eq!(edits.original.physical_mm, original.physical_mm);
    }

    #[test]
    fn stored_edits_round_trip_without_copying_shared_pixels_on_clone() {
        let edits = StoredImageEdits::new(source(2, 2, &[[1, 2, 3, 255]; 4]));
        let clone = edits.clone();
        assert!(Arc::ptr_eq(&edits.original.rgba, &clone.original.rgba));
        let json = serde_json::to_string(&edits).unwrap();
        let decoded: StoredImageEdits = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, edits);
    }

    #[test]
    fn source_pixel_budget_accepts_the_shared_persistence_boundary() {
        assert!(validate_image(8_000, 8_000, 256_000_000, [400.0, 400.0]).is_ok());
        assert!(matches!(
            validate_image(8_001, 8_000, 256_032_000, [400.0, 400.0]),
            Err(ImageError::PixelBudgetExceeded)
        ));
        assert_eq!(MAX_PROCESS_PIXELS, 4_000_000);
    }
}
