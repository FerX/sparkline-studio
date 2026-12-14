//! Explicit local resource/quality corpus; never runs in the ordinary suite.
use super::*;
use kurbo::{ParamCurve, PathEl};
use std::time::{Duration, Instant};

fn ring_source(color: bool) -> ImageSource {
    let mut bytes = Vec::with_capacity(16_000_000);
    for y in 0..2000 {
        for x in 0..2000 {
            let outer = (100..1900).contains(&x) && (100..1900).contains(&y);
            let inner = (500..1500).contains(&x) && (500..1500).contains(&y);
            let pixel = if color {
                if inner {
                    [0, 0, 255, 255]
                } else if outer {
                    [255, 0, 0, 255]
                } else {
                    [255, 255, 255, 255]
                }
            } else if outer && !inner {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            };
            bytes.extend_from_slice(&pixel);
        }
    }
    ImageSource::new(2000, 2000, Arc::new(bytes), [200., 200.]).unwrap()
}
fn boundary_distance(p: Point) -> f64 {
    [10., 50.]
        .into_iter()
        .zip([190., 150.])
        .map(|(lo, hi)| {
            let dx = if (lo..=hi).contains(&p.x) {
                0.
            } else {
                (p.x - lo).abs().min((p.x - hi).abs())
            };
            let dy = if (lo..=hi).contains(&p.y) {
                0.
            } else {
                (p.y - lo).abs().min((p.y - hi).abs())
            };
            let horizontal = dx.hypot((p.y - lo).abs().min((p.y - hi).abs()));
            let vertical = dy.hypot((p.x - lo).abs().min((p.x - hi).abs()));
            horizontal.min(vertical)
        })
        .fold(f64::INFINITY, f64::min)
}
#[test]
#[ignore = "explicit full-resolution local quality and resource qualification"]
fn full_resolution_tracing_qualification_238() {
    let source = ring_source(false);
    let baseline = source.rgba.clone();
    let processed = ProcessedImage {
        width: source.width,
        height: source.height,
        rgba: source.rgba.clone(),
        physical_mm: source.physical_mm,
    };
    let start = Instant::now();
    let exact = trace_binary(
        &processed,
        &TraceSettings::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    let exact_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!(exact.contours.len(), 2);
    assert_eq!(exact.contours.iter().filter(|c| c.hole).count(), 1);
    assert!(
        (exact
            .contours
            .iter()
            .map(|c| c.signed_area_mm2)
            .sum::<f64>()
            - 22400.)
            .abs()
            < 1e-8
    );
    let start = Instant::now();
    let smooth = smooth_vectorize(
        &source,
        &SmoothTraceSettings::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    let smooth_ms = start.elapsed().as_secs_f64() * 1000.;
    assert!(Arc::ptr_eq(&smooth.source.rgba, &baseline));
    assert!(smooth.shapes.iter().any(|s| s.paths.len() >= 2));
    let mut max_error: f64 = 0.;
    for path in smooth.shapes.iter().flat_map(|s| &s.paths) {
        assert!(matches!(path.elements().last(), Some(PathEl::ClosePath)));
        for segment in path.segments() {
            for i in 0..=100 {
                max_error = max_error.max(boundary_distance(segment.eval(f64::from(i) / 100.)));
            }
        }
    }
    assert!(max_error <= 0.5, "ring boundary error {max_error}mm");
    let colored = ring_source(true);
    let palette = ReviewedPalette {
        colors: vec![[255, 0, 0], [0, 0, 255], [255, 255, 255]],
        included: vec![true, true, false],
        alpha_cutoff: 1,
    };
    let start = Instant::now();
    let regions = trace_color_regions(
        &colored,
        &ColorRegionSettings {
            palette: palette.clone(),
            output: ColorOutput::FillRegions,
        },
        &ColorRegionLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    let color_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!(regions.reviewed_palette, palette);
    assert!(Arc::ptr_eq(&regions.source.rgba, &colored.rgba));
    assert!((regions.shared_boundary_mm - 400.).abs() < 1e-8);
    assert!(regions
        .paths
        .iter()
        .any(|p| p.depth == 1 && p.palette_index == Some(0)));
    let photo_path =
        std::env::var("SPARKLINE_TRACE_PHOTO").expect("explicit local photo input required");
    let photo = image::open(photo_path).unwrap().into_rgba8();
    let photo = ImageSource::new(
        photo.width(),
        photo.height(),
        Arc::new(photo.into_raw()),
        [250., 312.5],
    )
    .unwrap();
    let pixels = photo.rgba.clone();
    let start = Instant::now();
    let traced = smooth_vectorize(
        &photo,
        &SmoothTraceSettings::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    let photo_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!((traced.source.width, traced.source.height), (1080, 1350));
    assert_eq!(traced.source.physical_mm, [250., 312.5]);
    assert!(Arc::ptr_eq(&traced.source.rgba, &pixels));
    assert!(!traced.shapes.is_empty());
    let cancel = CancellationToken::default();
    let token = cancel.clone();
    let input = photo.clone();
    let worker = std::thread::spawn(move || {
        smooth_vectorize(
            &input,
            &SmoothTraceSettings {
                preset: SmoothTracePreset::Photo,
                ..Default::default()
            },
            &token,
        )
    });
    std::thread::sleep(Duration::from_millis(10));
    let start = Instant::now();
    cancel.cancel();
    let terminal = worker.join().unwrap();
    let cancel_ms = start.elapsed().as_secs_f64() * 1000.;
    assert!(matches!(terminal, Err(ImageError::Cancelled)));
    println!(
        "TRACE238 {}",
        serde_json::json!({"ring_exact_ms":exact_ms,"ring_smooth_ms":smooth_ms,"ring_boundary_max_mm":max_error,"color_regions_ms":color_ms,"photo_trace_ms":photo_ms,"photo_commands":traced.command_count,"cancel_to_terminal_ms":cancel_ms,"profile":if cfg!(debug_assertions){"debug"}else{"release"}})
    );
}

#[test]
#[ignore = "explicit local Poster and Photo render-back quality corpus"]
fn photo_presets_render_back_quality_238() {
    let input =
        std::env::var("SPARKLINE_TRACE_PHOTO").expect("explicit local photo input required");
    let image = image::open(input).unwrap().into_rgba8();
    let source = ImageSource::new(
        image.width(),
        image.height(),
        Arc::new(image.into_raw()),
        [250., 312.5],
    )
    .unwrap();
    for preset in [SmoothTracePreset::Poster, SmoothTracePreset::Photo] {
        let start = Instant::now();
        let result = smooth_vectorize(
            &source,
            &SmoothTraceSettings {
                preset,
                ..Default::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        let trace_ms = start.elapsed().as_secs_f64() * 1000.;
        assert!(Arc::ptr_eq(&result.source.rgba, &source.rgba));
        assert!(!result.shapes.is_empty());
        let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 250 312.5\"><rect width=\"250\" height=\"312.5\" fill=\"white\"/>", source.width, source.height);
        for shape in &result.shapes {
            let mut combined = BezPath::new();
            for path in &shape.paths {
                assert!(matches!(path.elements().last(), Some(PathEl::ClosePath)));
                for segment in path.segments() {
                    for t in [0., 0.25, 0.5, 0.75, 1.] {
                        let p = segment.eval(t);
                        assert!(p.x.is_finite() && p.y.is_finite());
                        assert!((-0.01..=250.01).contains(&p.x) && (-0.01..=312.51).contains(&p.y));
                    }
                }
                combined.extend(path.elements().iter().copied());
            }
            svg.push_str(&format!(
                "<path fill=\"#{:02x}{:02x}{:02x}\" d=\"{}\"/>",
                shape.color[0],
                shape.color[1],
                shape.color[2],
                combined.to_svg()
            ));
        }
        svg.push_str("</svg>");
        let rendered = crate::svg_io::render(&svg, source.width, source.height).unwrap();
        let mut bins = [0u64; 256];
        for (a, b) in rendered.chunks_exact(4).zip(source.rgba.chunks_exact(4)) {
            assert_eq!(a[3], 255);
            for channel in 0..3 {
                bins[a[channel].abs_diff(b[channel]) as usize] += 1;
            }
        }
        let total = bins.iter().sum::<u64>();
        let mae = bins
            .iter()
            .enumerate()
            .map(|(i, n)| i as f64 * *n as f64)
            .sum::<f64>()
            / (total as f64 * 255.);
        let mut cumulative = 0;
        let p95 = bins
            .iter()
            .enumerate()
            .find_map(|(i, n)| {
                cumulative += n;
                (cumulative * 100 >= total * 95).then_some(i as f64 / 255.)
            })
            .unwrap();
        println!(
            "PHOTO238 {}",
            serde_json::json!({"preset":format!("{preset:?}"),"trace_ms":trace_ms,"commands":result.command_count,"shapes":result.shapes.len(),"mean_absolute_rgb_error":mae,"p95_channel_error":p95})
        );
        assert!(mae <= 0.10, "{preset:?} mean RGB error {mae}");
        assert!(p95 <= 0.30, "{preset:?} p95 channel error {p95}");
    }
}
