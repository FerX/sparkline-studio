//! Bounded VTracer adapter. The source remains immutable and output is a proposal.

#[cfg(test)]
use super::CancellationToken;
use super::{ImageCancellation, ImageError, ImageSource};
use kurbo::{BezPath, CubicBez, Point, Shape};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::Arc;
use std::{thread, time::Duration};
use vtracer::ir::PathCmd;
use vtracer::{Clustering, ColorImage, Config, Error as VError, FitMode, Hierarchical, Preset};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum SmoothTracePreset {
    Binary,
    Poster,
    Photo,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum SmoothTraceFit {
    Pixel,
    Polygon,
    Spline,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SmoothTraceSettings {
    pub preset: SmoothTracePreset,
    pub fit: SmoothTraceFit,
    pub threshold: u8,
    /// Side length of the minimum retained region in pixels.
    pub filter_speckle: usize,
    pub corner_threshold_degrees: i32,
    pub length_threshold_px: f64,
    pub max_iterations: usize,
    pub splice_threshold_degrees: i32,
    pub simplify_px: Option<f64>,
    pub max_pixels: u64,
    pub max_shapes: usize,
    pub max_commands: usize,
}

impl Default for SmoothTraceSettings {
    fn default() -> Self {
        Self {
            preset: SmoothTracePreset::Binary,
            fit: SmoothTraceFit::Spline,
            threshold: 128,
            filter_speckle: 1,
            corner_threshold_degrees: 60,
            length_threshold_px: 4.0,
            max_iterations: 10,
            splice_threshold_degrees: 45,
            simplify_px: None,
            max_pixels: 4_000_000,
            max_shapes: 100_000,
            max_commands: 16_000_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct VectorShape {
    pub color: [u8; 4],
    pub paths: Vec<BezPath>,
}

#[derive(Clone, Debug)]
pub struct VectorizeResult {
    pub shapes: Vec<VectorShape>,
    pub source: ImageSource,
    pub command_count: usize,
}

pub fn smooth_vectorize(
    source: &ImageSource,
    settings: &SmoothTraceSettings,
    cancel: &impl ImageCancellation,
) -> Result<VectorizeResult, ImageError> {
    validate(source, settings)?;
    cancel.checkpoint()?;

    // VTracer owns its input. Composite into one bounded temporary so alpha
    // cannot create unintended dark geometry and the original Arc is retained.
    let mut pixels = Vec::with_capacity(source.rgba.len());
    for (index, pixel) in source.rgba.chunks_exact(4).enumerate() {
        if index & 0x3fff == 0 {
            cancel.checkpoint()?;
        }
        let alpha = u16::from(pixel[3]);
        for &channel in &pixel[..3] {
            let value = (u16::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255;
            pixels.push(value as u8);
        }
        pixels.push(255);
    }
    let image = ColorImage {
        pixels,
        width: source.width as usize,
        height: source.height as usize,
    };
    let pipeline = config(*settings)
        .build()
        .map_err(|error| ImageError::Vectorizer(error.to_string()))?;

    // Relay the project token to VTracer's cooperative token. The actual trace
    // still runs on the caller's worker; this thread only observes cancellation.
    let vcancel = vtracer::CancelToken::new();
    let relay_stop = AtomicBool::new(false);
    let traced = {
        struct StopOnDrop<'a>(&'a AtomicBool);
        impl Drop for StopOnDrop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        // The relay belongs to this call and cannot outlive the borrowed flag.
        thread::scope(|relay_scope| {
            let target_cancel = vcancel.clone();
            let stop = &relay_stop;
            relay_scope.spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    if cancel.is_cancelled() {
                        target_cancel.cancel();
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            });
            let _stop = StopOnDrop(&relay_stop);
            let mut progress = |_| {};
            pipeline.run_with_progress(&image, &vcancel, &mut progress)
        })
    };
    let document = match traced {
        Ok(document) => document,
        Err(VError::Cancelled) => return Err(ImageError::Cancelled),
        Err(error) => return Err(ImageError::Vectorizer(error.to_string())),
    };
    cancel.checkpoint()?;
    if document.shapes.len() > settings.max_shapes {
        return Err(ImageError::ShapeBudgetExceeded);
    }

    let sx = source.physical_mm[0] / source.width as f64;
    let sy = source.physical_mm[1] / source.height as f64;
    let extent = Point::new(f64::from(source.width), f64::from(source.height));
    let mm = |p: Point| {
        let x = if p.x == extent.x {
            source.physical_mm[0]
        } else {
            p.x * sx
        };
        let y = if p.y == extent.y {
            source.physical_mm[1]
        } else {
            p.y * sy
        };
        finite_point(Point::new(x, y))
    };
    let mut command_count = 0usize;
    let mut shapes = Vec::with_capacity(document.shapes.len());
    for shape in document.shapes {
        cancel.checkpoint()?;
        let color = shape.paint.color();
        let mut paths = Vec::with_capacity(shape.path.subpaths.len());
        for subpath in shape.path.subpaths {
            if subpath.commands.is_empty() {
                continue;
            }
            if !matches!(subpath.commands.first(), Some(PathCmd::MoveTo(_)))
                || !matches!(subpath.commands.last(), Some(PathCmd::Close))
            {
                return Err(ImageError::Vectorizer(
                    "vectorizer returned an open or malformed path".into(),
                ));
            }
            command_count = command_count
                .checked_add(subpath.commands.len())
                .ok_or(ImageError::CommandBudgetExceeded)?;
            if command_count > settings.max_commands {
                return Err(ImageError::CommandBudgetExceeded);
            }
            let mut path = BezPath::new();
            let mut current = Point::ZERO;
            for (index, command) in subpath.commands.into_iter().enumerate() {
                if index & 0x3fff == 0 {
                    cancel.checkpoint()?;
                }
                match command {
                    PathCmd::MoveTo(point) => {
                        current = trace_anchor(Point::new(point.x, point.y), extent)?;
                        path.move_to(mm(current)?);
                    }
                    PathCmd::LineTo(point) => {
                        current = trace_anchor(Point::new(point.x, point.y), extent)?;
                        path.line_to(mm(current)?);
                    }
                    PathCmd::CubicTo(first, second, end) => {
                        let end = trace_anchor(Point::new(end.x, end.y), extent)?;
                        let curve = CubicBez::new(
                            current,
                            Point::new(first.x, first.y),
                            Point::new(second.x, second.y),
                            end,
                        );
                        let [a, b] = trace_controls(curve, extent)?;
                        path.curve_to(mm(a)?, mm(b)?, mm(end)?);
                        current = end;
                    }
                    PathCmd::Close => path.close_path(),
                }
            }
            paths.push(path);
        }
        if !paths.is_empty() {
            shapes.push(VectorShape {
                color: [color.r, color.g, color.b, color.a],
                paths,
            });
        }
    }
    Ok(VectorizeResult {
        shapes,
        source: source.clone(),
        command_count,
    })
}

fn finite_point(p: Point) -> Result<Point, ImageError> {
    if p.is_finite() {
        Ok(p)
    } else {
        Err(ImageError::Vectorizer(
            "vectorizer returned a non-finite point".into(),
        ))
    }
}

// Smoothing can push a shared knot beyond the raster. Constrain it once
// in pixel coordinates, before either axis is converted to millimetres.
fn trace_anchor(p: Point, extent: Point) -> Result<Point, ImageError> {
    finite_point(p)?;
    Ok(Point::new(p.x.clamp(0., extent.x), p.y.clamp(0., extent.y)))
}

fn trace_controls(curve: CubicBez, extent: Point) -> Result<[Point; 2], ImageError> {
    let mut a = trace_anchor(curve.p1, extent)?;
    let mut b = trace_anchor(curve.p2, extent)?;
    if a != curve.p1 || b != curve.p2 {
        // A control can be outside while the cubic is entirely inside.
        // Only constrain axes where the actual curve leaves the raster.
        let bounds = curve.bounding_box();
        if bounds.x0 >= 0. && bounds.x1 <= extent.x {
            a.x = curve.p1.x;
            b.x = curve.p2.x;
        }
        if bounds.y0 >= 0. && bounds.y1 <= extent.y {
            a.y = curve.p1.y;
            b.y = curve.p2.y;
        }
    }
    Ok([a, b])
}

fn validate(source: &ImageSource, settings: &SmoothTraceSettings) -> Result<(), ImageError> {
    let pixels = u64::from(source.width)
        .checked_mul(u64::from(source.height))
        .ok_or(ImageError::InvalidDimensions)?;
    let expected_bytes = usize::try_from(pixels)
        .ok()
        .and_then(|value| value.checked_mul(4))
        .ok_or(ImageError::InvalidDimensions)?;
    if source.width == 0
        || source.height == 0
        || source.rgba.len() != expected_bytes
        || !source.physical_mm.into_iter().all(f64::is_finite)
        || source.physical_mm.into_iter().any(|value| value <= 0.0)
    {
        return Err(ImageError::InvalidDimensions);
    }
    validate_settings(settings)?;
    if pixels > settings.max_pixels {
        return Err(ImageError::PixelBudgetExceeded);
    }

    Ok(())
}

/// Validate the source-independent smooth-trace configuration.
///
/// Preset admission calls this same boundary as the vectorizer so a stored
/// preset cannot bypass the production limits. The source-size comparison
/// remains in `validate`, where the actual raster is available.
pub(crate) fn validate_settings(settings: &SmoothTraceSettings) -> Result<(), ImageError> {
    if settings.max_pixels == 0 || settings.max_shapes == 0 || settings.max_commands == 0 {
        return Err(ImageError::InvalidSettings(
            "vectorizer budgets must be positive",
        ));
    }
    if settings.filter_speckle > 4096
        || !(0..=180).contains(&settings.corner_threshold_degrees)
        || !settings.length_threshold_px.is_finite()
        || !(0.01..=10_000.0).contains(&settings.length_threshold_px)
        || settings.max_iterations == 0
        || settings.max_iterations > 1_000
        || !(0..=180).contains(&settings.splice_threshold_degrees)
        || settings
            .simplify_px
            .is_some_and(|value| !value.is_finite() || !(0.0..=10_000.0).contains(&value))
    {
        return Err(ImageError::InvalidSettings("invalid smooth trace settings"));
    }
    Ok(())
}

fn config(settings: SmoothTraceSettings) -> Config {
    let preset = match settings.preset {
        SmoothTracePreset::Binary => Preset::Bw,
        SmoothTracePreset::Poster => Preset::Poster,
        SmoothTracePreset::Photo => Preset::Photo,
    };
    let mut config = Config::from_preset(preset);
    config.mode = match settings.fit {
        SmoothTraceFit::Pixel => FitMode::Pixel,
        SmoothTraceFit::Polygon => FitMode::Polygon,
        SmoothTraceFit::Spline => FitMode::Spline,
    };
    config.clustering = match settings.preset {
        SmoothTracePreset::Binary => Clustering::Binary,
        SmoothTracePreset::Poster | SmoothTracePreset::Photo => Clustering::ColorCluster,
    };
    config.hierarchical = Hierarchical::Stacked;
    config.binary_threshold = settings.threshold;
    config.filter_speckle = settings.filter_speckle;
    config.corner_threshold = settings.corner_threshold_degrees;
    config.length_threshold = settings.length_threshold_px;
    config.max_iterations = settings.max_iterations;
    config.splice_threshold = settings.splice_threshold_degrees;
    config.simplify = settings.simplify_px;
    config.path_precision = None;
    config.optimize = 0;
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::PathEl;
    use std::collections::BTreeSet;

    fn source(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> ImageSource {
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&pixel(x, y));
            }
        }
        ImageSource::new(width, height, Arc::new(rgba), [width as f64, height as f64]).unwrap()
    }

    #[test]
    fn a_control_outside_the_raster_is_not_proof_of_an_overshoot() {
        let limit = Point::new(10., 10.);
        let inside = CubicBez::new((2., 2.), (-0.25, 4.), (8., 6.), (9., 9.));
        assert_eq!(
            trace_controls(inside, limit).unwrap(),
            [inside.p1, inside.p2]
        );
        let edge = CubicBez::new((2., 0.), (-0.25, -0.5), (8., -1.), (9., 1.5));
        assert_eq!(
            trace_controls(edge, limit).unwrap(),
            [Point::new(-0.25, 0.), Point::new(8., 0.)]
        );
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let bad = Point::new(invalid, 5.);
            assert!(trace_anchor(bad, limit).is_err());
            assert!(trace_controls(CubicBez { p2: bad, ..edge }, limit).is_err());
        }
    }

    #[test]
    fn smoothed_edge_regions_fit_the_physical_source_on_all_four_sides() {
        for side in 0..4 {
            let mut original = source(32, 32, |x, y| {
                let (x, y) = match side {
                    0 => (x, y),
                    1 => (31 - x, y),
                    2 => (y, x),
                    _ => (31 - y, x),
                };
                let radius = (x as f64 - 4.).hypot(y as f64 - 16.);
                if radius < 12.5 || (x % 5 == 1 && (20..23).contains(&y)) {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            });
            original.physical_mm = [250., 148.828125];
            for preset in [SmoothTracePreset::Poster, SmoothTracePreset::Photo] {
                let result = smooth_vectorize(
                    &original,
                    &SmoothTraceSettings {
                        preset,
                        ..Default::default()
                    },
                    &CancellationToken::default(),
                )
                .unwrap();
                assert!(Arc::ptr_eq(&original.rgba, &result.source.rgba));
                assert!(!result.shapes.is_empty());
                for path in result.shapes.iter().flat_map(|shape| &shape.paths) {
                    let b = path.bounding_box();
                    assert!(
                        b.x0 >= 0. && b.y0 >= 0. && b.x1 <= 250. && b.y1 <= 148.828125,
                        "side {side}, {preset:?}: {b:?}"
                    );
                    assert!(matches!(path.elements().last(), Some(PathEl::ClosePath)));
                }
            }
        }
    }

    #[test]
    fn binary_spline_returns_closed_cubics_and_retains_source() {
        let original = source(32, 32, |x, y| {
            let (dx, dy) = (x as i32 - 16, y as i32 - 16);
            if dx * dx + dy * dy <= 100 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let result = smooth_vectorize(
            &original,
            &SmoothTraceSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(Arc::ptr_eq(&result.source.rgba, &original.rgba));
        assert!(result
            .shapes
            .iter()
            .flat_map(|shape| &shape.paths)
            .any(|path| {
                path.elements()
                    .iter()
                    .any(|el| matches!(el, PathEl::CurveTo(..)))
                    && matches!(path.elements().last(), Some(PathEl::ClosePath))
            }));
    }

    #[test]
    fn binary_ring_retains_hole_subpaths() {
        let original = source(32, 32, |x, y| {
            let (dx, dy) = (x as i32 - 16, y as i32 - 16);
            let r = dx * dx + dy * dy;
            if (25..=144).contains(&r) {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let result = smooth_vectorize(
            &original,
            &SmoothTraceSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(result.shapes.iter().any(|shape| shape.paths.len() >= 2));
    }

    #[test]
    fn binary_pixel_fit_keeps_diagonal_islands_separate() {
        let original = source(2, 2, |x, y| {
            if x == y {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        let result = smooth_vectorize(
            &original,
            &SmoothTraceSettings {
                fit: SmoothTraceFit::Pixel,
                ..SmoothTraceSettings::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        let paths = result
            .shapes
            .iter()
            .map(|shape| shape.paths.len())
            .sum::<usize>();
        assert_eq!(paths, 2);
    }

    #[test]
    fn transparent_black_is_white_and_precancelled_returns_nothing() {
        let transparent = source(4, 4, |_, _| [0, 0, 0, 0]);
        let result = smooth_vectorize(
            &transparent,
            &SmoothTraceSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(result.shapes.is_empty());
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert!(matches!(
            smooth_vectorize(&transparent, &SmoothTraceSettings::default(), &cancel),
            Err(ImageError::Cancelled)
        ));
    }

    #[test]
    fn smooth_trace_is_deterministic_and_bounded() {
        let checker = source(16, 16, |x, y| {
            if (x / 4 + y / 4) % 2 == 0 {
                [20, 20, 20, 255]
            } else {
                [235, 235, 235, 255]
            }
        });
        let settings = SmoothTraceSettings::default();
        let first = smooth_vectorize(&checker, &settings, &CancellationToken::default()).unwrap();
        let second = smooth_vectorize(&checker, &settings, &CancellationToken::default()).unwrap();
        assert_eq!(first.command_count, second.command_count);
        assert_eq!(
            format!("{:?}", first.shapes),
            format!("{:?}", second.shapes)
        );
        assert!(matches!(
            smooth_vectorize(
                &checker,
                &SmoothTraceSettings {
                    max_commands: 1,
                    ..settings
                },
                &CancellationToken::default()
            ),
            Err(ImageError::CommandBudgetExceeded)
        ));
    }

    #[test]
    fn poster_mode_retains_multiple_colors() {
        let colors = [[220, 20, 20, 255], [20, 200, 20, 255], [20, 20, 220, 255]];
        let original = source(24, 8, |x, _| colors[(x / 8) as usize]);
        let result = smooth_vectorize(
            &original,
            &SmoothTraceSettings {
                preset: SmoothTracePreset::Poster,
                fit: SmoothTraceFit::Polygon,
                ..SmoothTraceSettings::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        let colors = result
            .shapes
            .iter()
            .map(|shape| shape.color)
            .collect::<BTreeSet<_>>();
        assert!(colors.len() >= 3);
    }
}
