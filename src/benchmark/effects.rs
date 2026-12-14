//! Local service measurements; deliberately separate from native frame latency.
use crate::{document::Document, effects::*};
use kurbo::{Affine, BezPath, Shape};
use serde_json::json;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let option = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .map(PathBuf::from)
            .ok_or_else(|| format!("Missing {flag}"))
    };
    let svg_input = args.iter().any(|arg| arg == "--svg");
    let project_input = args.iter().any(|arg| arg == "--project");
    if svg_input == project_input {
        return Err("Choose exactly one --svg or --project input".into());
    }
    let vectors_only = args.iter().any(|arg| arg == "--vectors-only");
    if project_input && vectors_only {
        return Err("--vectors-only is an explicit SVG import policy".into());
    }
    let input = option(if svg_input { "--svg" } else { "--project" })?;
    let output = option("--output")?;
    if fs::metadata(&input).map_err(|e| e.to_string())?.len() > 64 * 1024 * 1024 {
        return Err("Effect qualification input exceeds64MiB".into());
    }
    // A new evidence directory prevents replacing previous measurement receipts.
    fs::create_dir(&output).map_err(|e| format!("New evidence directory required: {e}"))?;
    let bytes = read_bounded(&input)?;
    let started = Instant::now();
    let (document, imported, omitted_rasters) = if svg_input {
        let mut document = Document::default();
        let policy = if vectors_only {
            crate::svg_io::RasterPolicy::VectorsOnly
        } else {
            crate::svg_io::RasterPolicy::Reject
        };
        let proposal = crate::svg_io::propose(&bytes, &document, policy, Some(&input))?;
        let omitted = proposal.inspection().raster_image_count;
        let imported = crate::svg_io::adopt(proposal, &mut document)?;
        (document, imported, omitted)
    } else {
        let loaded = crate::project_storage::load(&input, &AtomicBool::new(false))?;
        let count = loaded.document.active_objects().count();
        (loaded.document, count, 0)
    };
    if read_bounded(&input)? != bytes {
        return Err("Input changed during qualification capture".into());
    }
    let import_ms = started.elapsed().as_secs_f64() * 1000.;
    let original = document.clone();
    let mut source = BezPath::new();
    for object in document.active_objects() {
        if matches!(object.geometry, crate::geometry::Geometry::Image { .. }) {
            return Err("Vector-only effect qualification refuses embedded raster objects".into());
        }
        source.extend(object.path().elements().iter().copied());
    }
    let bounds = source.bounding_box();
    let frame = Frame::new(bounds.x0, bounds.y0, bounds.width(), bounds.height())
        .map_err(|e| format!("Invalid workload bounds: {e:?}"))?;
    let definitions = [
        Effect::Affine(Affine::new([1., 0., 0.08, 1., 0., 0.])),
        envelope_preset(frame, EnvelopePreset::Fan, 0.08).map_err(|e| format!("{e:?}"))?,
        envelope_preset(frame, EnvelopePreset::Wave, 0.05).map_err(|e| format!("{e:?}"))?,
    ];
    let chain = EffectChain {
        stages: definitions
            .into_iter()
            .enumerate()
            .map(|(index, effect)| EffectStage {
                id: format!("qualification-{}", index + 1),
                enabled: true,
                source_frame: frame,
                frame_policy: FramePolicy::FitInput,
                effect,
            })
            .collect(),
        tolerance_mm: 0.01,
    };
    let mut runs = Vec::new();
    let mut reference: Option<Vec<BezPath>> = None;
    for ordinal in 1..=3 {
        let rss_before = super::rss_bytes();
        let start = Instant::now();
        let result = evaluate(
            std::slice::from_ref(&source),
            &chain,
            &AtomicBool::new(false),
        )
        .map_err(|e| format!("Effect workload failed: {e:?}"))?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.;
        if result.max_error_mm > chain.tolerance_mm || !result.max_error_mm.is_finite() {
            return Err("Effect result exceeds declared precision".into());
        }
        if let Some(previous) = &reference {
            if previous != &result.paths {
                return Err("Recomputation changed exact output".into());
            }
        }
        let elements: usize = result.paths.iter().map(|path| path.elements().len()).sum();
        runs.push(json!({"ordinal": ordinal, "elapsed_ms": elapsed_ms,
            "rss_before_bytes": rss_before, "rss_after_bytes": super::rss_bytes(),
            "output_elements":elements,"reported_error_bound_mm":result.max_error_mm,
            "diagnostic_codes":result.diagnostics.iter().map(|d|d.code).collect::<Vec<_>>() }));
        reference = Some(result.paths);
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancelled.clone();
    let worker_source = source.clone();
    let worker = std::thread::spawn(move || evaluate(&[worker_source], &chain, &worker_cancel));
    std::thread::sleep(Duration::from_millis(2));
    let requested = Instant::now();
    cancelled.store(true, Ordering::Release);
    let result = worker
        .join()
        .map_err(|_| "Effect qualification worker panicked")?;
    let cancellation_ms = requested.elapsed().as_secs_f64() * 1000.;
    let cancellation = match result {
        Err(EffectError::Cancelled) => "cancelled",
        Ok(_) => "completed_before_request_was_observed",
        Err(error) => return Err(format!("Unexpected cancellation result: {error:?}")),
    };
    if document != original {
        return Err("Effects changed source document".into());
    }
    let native_fixture = if args.iter().any(|arg| arg == "--native-fixture") {
        Some(write_native_fixture(
            &source,
            document.page_size(),
            &output,
        )?)
    } else {
        None
    };
    let report = json!({"environment":super::environment(),"native_fixture":native_fixture,"source_sha256":super::digest(&bytes),
        "source_bytes":bytes.len(),"imported_objects":imported,"source_elements":source.elements().len(),
        "input_kind":if svg_input { "svg" } else { "project" },
        "svg_vectors_only_explicit":vectors_only,"omitted_raster_elements":omitted_rasters,
        "active_page":document.active_page,"excluded_other_location_objects":document.objects.len()-imported,
        "import_ms":import_ms,"stages":["affine_shear_0.08","perspective_fan_0.08","curved_wave_0.05"],
        "tolerance_mm":0.01,"runs":runs,"source_document_exact":true,"recomputed_output_exact":true,
        "cancellation":{"request_delay_ms":2,"response_ms":cancellation_ms,"result":cancellation},
        "scope":"Canonical input and active-Page effect services only. RSS snapshots are not peak memory. No native UI, publication, speedup or operator acceptance claim."});
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn write_native_fixture(
    source: &BezPath,
    page_size: [f64; 2],
    output: &Path,
) -> Result<serde_json::Value, String> {
    // Document keeps loader provenance private; initialize through its public default.
    let mut fixture = Document::default();
    fixture.name = "Complex geometry-only effect qualification".into();
    fixture.pages[0].size = page_size;
    fixture.add(
        "Geometry-only real curve collection",
        crate::geometry::Geometry::Rectangle,
        [0., 0.],
        [1., 1.],
    );
    let object = fixture.objects.last_mut().ok_or("Missing fixture object")?;
    crate::commands::replace_path(object, source.clone())?;
    object.processing_assigned = false;
    let actual = object.path();
    let error = path_control_error(source, &actual)?;
    if error > 1e-10 {
        return Err(
            "Fixture canonical normalization changed source coordinates beyond1e-10mm".into(),
        );
    }
    fixture.validate()?;
    let path = output.join("native-input.spark");
    if path.exists() {
        return Err("Native fixture destination already exists".into());
    }
    crate::project_storage::save(&fixture, &path, None, &AtomicBool::new(false))?;
    let loaded = crate::project_storage::load(&path, &AtomicBool::new(false))?;
    if loaded.document != fixture {
        return Err("Native fixture save/reopen changed its document".into());
    }
    Ok(
        json!({"file":"native-input.spark","objects":1,"source_elements":source.elements().len(),
        "canonical_control_roundoff_mm":error,"save_reopen_exact":true,"processing_assigned":false,
        "scope":"Geometry-only compound test input. Presentation neutralized and raster explicitly omitted; no original SVG import fidelity claim."}),
    )
}

fn path_control_error(expected: &BezPath, actual: &BezPath) -> Result<f64, String> {
    use kurbo::PathEl;
    if expected.elements().len() != actual.elements().len() {
        return Err("Fixture changed path element count".into());
    }
    let mut max_error = 0_f64;
    let mut compare = |a: kurbo::Point, b: kurbo::Point| {
        max_error = max_error.max(a.distance(b));
    };
    for (a, b) in expected.elements().iter().zip(actual.elements()) {
        match (*a, *b) {
            (PathEl::MoveTo(a), PathEl::MoveTo(b)) | (PathEl::LineTo(a), PathEl::LineTo(b)) => {
                compare(a, b)
            }
            (PathEl::QuadTo(a, b), PathEl::QuadTo(c, d)) => {
                compare(a, c);
                compare(b, d);
            }
            (PathEl::CurveTo(a, b, c), PathEl::CurveTo(d, e, f)) => {
                compare(a, d);
                compare(b, e);
                compare(c, f);
            }
            (PathEl::ClosePath, PathEl::ClosePath) => {}
            _ => return Err("Fixture changed curve element types".into()),
        }
    }
    Ok(max_error)
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("Qualification input exceeds64MiB".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod native_fixture_tests {
    use super::*;
    #[test]
    fn native_fixture_keeps_curves_compound_subpaths_and_explicit_nonprocessing() {
        let mut source = BezPath::new();
        source.move_to((-13.7, 4.3));
        source.curve_to((2.4, -8.1), (19.2, 27.8), (41.3, 2.1));
        source.close_path();
        source.move_to((120., 17.));
        source.quad_to((140., 51.), (160., 18.));
        let directory = tempfile::tempdir().unwrap();
        let receipt = write_native_fixture(&source, [400., 400.], directory.path()).unwrap();
        assert!(receipt["canonical_control_roundoff_mm"].as_f64().unwrap() <= 1e-10);
        let loaded = crate::project_storage::load(
            &directory.path().join("native-input.spark"),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(!loaded.document.objects[0].processing_assigned);
        assert!(path_control_error(&source, &loaded.document.objects[0].path()).unwrap() <= 1e-10);
        assert!(write_native_fixture(&source, [400., 400.], directory.path()).is_err());
    }
}
