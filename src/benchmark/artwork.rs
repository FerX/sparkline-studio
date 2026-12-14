//! Explicit local qualification using canonical services, never live UI state.
use crate::{
    curve_sampling::MeasuredGuide, geometry::Geometry, image_tools::*,
    text::single_line::BundledSingleLineFont, text_on_path::*, variable_text,
};
use kurbo::{BezPath, PathEl};
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

fn err(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}
fn write(output: &Path, cases: &[Value]) -> Result<(), String> {
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&json!({
            "cases": cases, "environment": super::environment(),
            "scope":"Canonical services only; not native UI latency or operator acceptance"
        }))
        .map_err(err)?,
    )
    .map_err(err)
}
fn record(
    output: &Path,
    cases: &mut Vec<Value>,
    id: &str,
    start: Instant,
    detail: Value,
) -> Result<(), String> {
    cases.push(json!({"id":id,"elapsed_ms":start.elapsed().as_secs_f64()*1000.,"detail":detail}));
    write(output, cases)
}

pub(super) fn run(project: &Path, output: &Path) -> Result<(), String> {
    fs::create_dir(output)
        .map_err(|e| format!("Qualification requires a new output directory: {e}"))?;
    let mut cases = Vec::new();
    let mut raw = String::from("Code\tFormula\tNotes\n");
    for row in 0..50_000 {
        raw.push_str(&format!("{row:08}\t=1+1\t\"Line one\nLine two\tquoted\"\n"));
    }
    let raw = Arc::new(raw);
    let start = Instant::now();
    let dataset = variable_text::parse_delimited(&raw, '\t').map_err(err)?;
    if dataset.rows.len() != 50_000 {
        return Err("Large import row count changed".into());
    }
    record(
        output,
        &mut cases,
        "literal_import_50000",
        start,
        json!({"bytes":raw.len(),"rows":dataset.rows.len(),"rss_bytes":super::rss_bytes()}),
    )?;
    let start = Instant::now();
    if dataset.rows[0].values != ["00000000", "=1+1", "Line one\nLine two\tquoted"]
        || dataset.rows[49999].values[0] != "00049999"
    {
        return Err("Literal import changed cells".into());
    }
    record(
        output,
        &mut cases,
        "literal_control_characters",
        start,
        json!({"leading_zero_formula_newline_tab_exact":true}),
    )?;
    let start = Instant::now();
    if variable_text::parse_delimited("A,B,C\n1,2\n", ',').is_ok() {
        return Err("Malformed columns were accepted".into());
    }
    record(
        output,
        &mut cases,
        "invalid_import_atomic_refusal",
        start,
        json!({"rejected":true,"original_rows":dataset.rows.len()}),
    )?;
    let token = Arc::new(AtomicBool::new(false));
    let worker_token = token.clone();
    let worker_raw = raw.clone();
    let worker = std::thread::spawn(move || {
        variable_text::parse_delimited_cancellable(&worker_raw, '\t', &worker_token)
    });
    std::thread::sleep(Duration::from_millis(2));
    let start = Instant::now();
    token.store(true, std::sync::atomic::Ordering::Release);
    let cancelled = worker.join().map_err(|_| "Parse worker panicked")?;
    if !matches!(&cancelled,Err(error) if error.to_string().to_ascii_lowercase().contains("cancel"))
    {
        return Err("Large parse did not cancel".into());
    }
    record(
        output,
        &mut cases,
        "large_import_cancel",
        start,
        json!({"cancelled":true,"no_document_mutation_path":true}),
    )?;
    let start = Instant::now();
    let serials = variable_text::serial_values(1, 1, 100_000, 8, "SL-", "").map_err(err)?;
    if serials[0] != "SL-00000001" || serials[99999] != "SL-00100000" {
        return Err("Serial sequence changed".into());
    }
    record(
        output,
        &mut cases,
        "serial_100000",
        start,
        json!({"count":serials.len(),"rss_bytes":super::rss_bytes()}),
    )?;
    drop(serials);
    drop(dataset);
    drop(raw);

    let start = Instant::now();
    let mut guide = BezPath::new();
    guide.move_to((0., 20.));
    guide.curve_to((80., -20.), (160., 60.), (240., 20.));
    let original = guide.clone();
    let measured = MeasuredGuide::new(&guide, false, 0.001).map_err(|e| format!("{e:?}"))?;
    let mut fonts = Vec::new();
    for family in BundledSingleLineFont::ALL {
        let font = family.parse().map_err(err)?;
        let layout = layout_text_on_path(
            PathTextFont::SingleLine(&font),
            "Caffè 2026",
            &guide,
            TextPathOptions::default(),
        )
        .map_err(err)?;
        let mut max_error: f64 = 0.;
        for glyph in &layout.glyphs {
            let expected = measured
                .sample(glyph.path_distance_mm)
                .map_err(|e| format!("{e:?}"))?
                .0;
            max_error = max_error.max(expected.distance(glyph.point));
        }
        if max_error > 0.001 || guide != original {
            return Err("Monoline baseline or source guide changed".into());
        }
        fonts.push(json!({"family":family.family(),"glyphs":layout.glyphs.len(),"max_baseline_error_mm":max_error}));
    }
    record(
        output,
        &mut cases,
        "monoline_cubic_baselines",
        start,
        json!({"fonts":fonts,"guide_exact":true}),
    )?;
    let loaded = crate::project_storage::load(project, &AtomicBool::new(false))?;
    let object = loaded
        .document
        .objects
        .iter()
        .find(|object| matches!(object.geometry, Geometry::Image { .. }))
        .ok_or("Fixture has no raster")?;
    let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    else {
        unreachable!()
    };
    let source = ImageSource::new(*width, *height, rgba.clone(), object.size).map_err(err)?;
    let before = super::digest(&source.rgba);
    let start = Instant::now();
    let pixel = smooth_vectorize(
        &source,
        &SmoothTraceSettings {
            fit: SmoothTraceFit::Pixel,
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .map_err(err)?;
    let pixel_mask = raster(&pixel, &source)?;
    record(
        output,
        &mut cases,
        "photo_full_pixel",
        start,
        json!({"pixels":[width,height],"physical_mm":source.physical_mm,"commands":pixel.command_count,"shapes":pixel.shapes.len(),"rss_bytes":super::rss_bytes()}),
    )?;
    drop(pixel);
    let start = Instant::now();
    let spline = smooth_vectorize(
        &source,
        &SmoothTraceSettings::default(),
        &CancellationToken::default(),
    )
    .map_err(err)?;
    let spline_mask = raster(&spline, &source)?;
    record(
        output,
        &mut cases,
        "photo_full_spline",
        start,
        json!({"pixels":[width,height],"commands":spline.command_count,"shapes":spline.shapes.len(),"pixel_reference_coverage_difference":difference(&pixel_mask,&spline_mask),"rss_bytes":super::rss_bytes()}),
    )?;
    drop(spline);
    drop(pixel_mask);
    let start = Instant::now();
    let scale = 512. / f64::from((*width).max(*height));
    let image = image::RgbaImage::from_raw(*width, *height, source.rgba.as_ref().clone())
        .ok_or("Invalid source raster")?;
    let small = image::imageops::resize(
        &image,
        (f64::from(*width) * scale).round() as u32,
        (f64::from(*height) * scale).round() as u32,
        image::imageops::FilterType::Triangle,
    );
    drop(image);
    let preview = ImageSource::new(
        small.width(),
        small.height(),
        Arc::new(small.into_raw()),
        source.physical_mm,
    )
    .map_err(err)?;
    let traced = smooth_vectorize(
        &preview,
        &SmoothTraceSettings::default(),
        &CancellationToken::default(),
    )
    .map_err(err)?;
    let preview_mask = raster(&traced, &source)?;
    record(
        output,
        &mut cases,
        "photo_preview512_vs_final",
        start,
        json!({"preview_pixels":[preview.width,preview.height],"final_pixels":[width,height],"physical_mm":preview.physical_mm,"coverage_difference":difference(&spline_mask,&preview_mask),"metric":"Fraction of classified raster pixels differing; not geometric Hausdorff error"}),
    )?;
    let token = CancellationToken::default();
    let worker_token = token.clone();
    let worker_source = source.clone();
    let worker = std::thread::spawn(move || {
        smooth_vectorize(
            &worker_source,
            &SmoothTraceSettings::default(),
            &worker_token,
        )
    });
    std::thread::sleep(Duration::from_millis(2));
    let start = Instant::now();
    token.cancel();
    let cancelled = worker.join().map_err(|_| "Trace worker panicked")?;
    if !matches!(cancelled, Err(ImageError::Cancelled)) {
        return Err("Photo trace did not cancel".into());
    }
    if before != super::digest(&source.rgba) {
        return Err("Tracing mutated original pixels".into());
    }
    record(
        output,
        &mut cases,
        "photo_full_cancel",
        start,
        json!({"cancelled":true,"source_sha256":before,"source_unchanged":true}),
    )?;
    println!(
        "Artwork qualification: {} cases, report {}",
        cases.len(),
        output.join("report.json").display()
    );
    Ok(())
}

fn difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).filter(|(a, b)| a != b).count() as f64 / a.len() as f64
}
fn raster(result: &VectorizeResult, source: &ImageSource) -> Result<Vec<u8>, String> {
    use resvg::tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};
    let mut pixels =
        Pixmap::new(source.width, source.height).ok_or("Cannot allocate trace metric raster")?;
    pixels.fill(resvg::tiny_skia::Color::WHITE);
    for shape in &result.shapes {
        let mut path = PathBuilder::new();
        for contour in &shape.paths {
            for element in contour.elements() {
                match *element {
                    PathEl::MoveTo(p) => path.move_to(p.x as f32, p.y as f32),
                    PathEl::LineTo(p) => path.line_to(p.x as f32, p.y as f32),
                    PathEl::QuadTo(a, b) => {
                        path.quad_to(a.x as f32, a.y as f32, b.x as f32, b.y as f32)
                    }
                    PathEl::CurveTo(a, b, c) => path.cubic_to(
                        a.x as f32, a.y as f32, b.x as f32, b.y as f32, c.x as f32, c.y as f32,
                    ),
                    PathEl::ClosePath => path.close(),
                }
            }
        }
        if let Some(path) = path.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(
                shape.color[0],
                shape.color[1],
                shape.color[2],
                shape.color[3],
            );
            pixels.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::from_scale(
                    source.width as f32 / source.physical_mm[0] as f32,
                    source.height as f32 / source.physical_mm[1] as f32,
                ),
                None,
            );
        }
    }
    Ok(pixels
        .data()
        .chunks_exact(4)
        .map(|pixel| u8::from(pixel[0] < 128))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_metric_is_explicit_and_not_geometric_error() {
        assert_eq!(difference(&[0, 1, 1, 0], &[0, 1, 0, 0]), 0.25);
        assert_eq!(difference(&[1, 0], &[1, 0]), 0.);
    }
}
