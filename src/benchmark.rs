//! Reproducible headless benchmark for the retained image-plan pipeline.
mod artwork;
mod effects;
pub(crate) use effects::run as run_effects;

use crate::{
    document::{Document, Geometry, LayerMode},
    processing,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PAGE_MM: [f64; 2] = [400., 400.];
const MAX_IMAGE_MM: [f64; 2] = [250., 312.5];
const REPEATS: usize = 3;

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    generated_unix_seconds: u64,
    workload: Workload,
    environment: Environment,
    decode: DecodeMetrics,
    runs: Vec<RunMetrics>,
    cancellation: CancellationMetrics,
    notes: Vec<&'static str>,
}

#[derive(Serialize)]
struct Workload {
    source_sha256: String,
    encoded_bytes: usize,
    source_pixels: [u32; 2],
    source_rgba_bytes: usize,
    page_mm: [f64; 2],
    image_mm: [f64; 2],
    image_origin_mm: [f64; 2],
    speed_mm_min: f64,
    power_percent: f64,
    passes: u32,
    sample_interval_mm: f64,
    repeats: usize,
}

#[derive(Serialize)]
struct Environment {
    os: &'static str,
    arch: &'static str,
    logical_cpus: usize,
    cpu: Option<String>,
    rustc: Option<String>,
    profile: &'static str,
    git_revision: Option<String>,
}

#[derive(Serialize)]
struct DecodeMetrics {
    read_ms: f64,
    decode_to_rgba_ms: f64,
}

#[derive(Serialize)]
struct RunMetrics {
    ordinal: usize,
    classification: &'static str,
    plan_and_thumbnail_ms: f64,
    retained_thumbnail_check_ms: f64,
    total_ms: f64,
    rss_before_bytes: Option<u64>,
    rss_after_bytes: Option<u64>,
    rss_delta_bytes: Option<i64>,
    moves: usize,
    packed_motion_bytes: usize,
    thumbnail_bytes: usize,
    plan_checksum: String,
    thumbnail_sha256: String,
}

#[derive(Serialize)]
struct CancellationMetrics {
    request_delay_ms: f64,
    response_ms: f64,
    cancelled: bool,
    completed_before_request: bool,
    result: String,
}

pub fn run(args: &[String]) -> Result<(), String> {
    let options = Options::parse(args)?;
    let read_start = Instant::now();
    let encoded =
        fs::read(&options.image).map_err(|error| format!("Image read failed: {error}"))?;
    let read_ms = elapsed_ms(read_start);
    let source_sha256 = digest(&encoded);

    let decode_start = Instant::now();
    let image = image::load_from_memory(&encoded)
        .map_err(|error| format!("Image decode failed: {error}"))?
        .to_rgba8();
    let decode_to_rgba_ms = elapsed_ms(decode_start);
    let source_pixels = [image.width(), image.height()];
    let rgba = Arc::new(image.into_raw());
    let (document, image_mm, image_origin_mm) = benchmark_document(source_pixels, rgba.clone())?;
    if args.iter().any(|argument| argument == "--storage-only") {
        return storage_benchmark(&document, &options.output, &source_sha256, source_pixels);
    }
    if let Some(index) = args.iter().position(|a| a == "--project-output") {
        let path = args
            .get(index + 1)
            .filter(|s| !s.starts_with("--"))
            .ok_or("Missing --project-output path")?;
        if let Some(parent) = Path::new(path).parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        document.save(Path::new(path))?;
        if args.iter().any(|a| a == "--fixture-only") {
            println!("Private benchmark project written: {path}");
            return Ok(());
        }
    } else if args.iter().any(|a| a == "--fixture-only") {
        return Err("--fixture-only requires --project-output".into());
    }

    let mut runs = Vec::with_capacity(REPEATS);
    for ordinal in 0..REPEATS {
        let rss_before = rss_bytes();
        let total_start = Instant::now();
        let plan_start = Instant::now();
        let plan = processing::prepare(&document, &AtomicBool::new(false), |_, _| {})?;
        let plan_and_thumbnail_ms = elapsed_ms(plan_start);
        let thumbnail_start = Instant::now();
        let thumbnail_sha256 = digest(&plan.thumbnail);
        let retained_thumbnail_check_ms = elapsed_ms(thumbnail_start);
        let total_ms = elapsed_ms(total_start);
        let rss_after = rss_bytes();
        runs.push(RunMetrics {
            ordinal: ordinal + 1,
            classification: if ordinal == 0 { "cold" } else { "warm" },
            plan_and_thumbnail_ms,
            retained_thumbnail_check_ms,
            total_ms,
            rss_before_bytes: rss_before,
            rss_after_bytes: rss_after,
            rss_delta_bytes: rss_delta(rss_before, rss_after),
            moves: plan.count,
            packed_motion_bytes: plan.data.len(),
            thumbnail_bytes: plan.thumbnail.len(),
            plan_checksum: plan.id,
            thumbnail_sha256,
        });
    }

    let cancellation = measure_cancellation(document.clone());
    let report = Report {
        schema_version: 1,
        generated_unix_seconds: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_secs(),
        workload: Workload {
            source_sha256,
            encoded_bytes: encoded.len(),
            source_pixels,
            source_rgba_bytes: rgba.len(),
            page_mm: PAGE_MM,
            image_mm,
            image_origin_mm,
            speed_mm_min: 1_500.,
            power_percent: 20.,
            passes: 1,
            sample_interval_mm: 0.1,
            repeats: REPEATS,
        },
        environment: environment(),
        decode: DecodeMetrics {
            read_ms,
            decode_to_rgba_ms,
        },
        runs,
        cancellation,
        notes: vec![
            "Source pixels are retained without pre-resizing; processing samples from the immutable RGBA asset.",
            "plan_and_thumbnail_ms includes complete processing::prepare, including retained thumbnail generation and plan validation.",
            "retained_thumbnail_check_ms measures hashing the already retained thumbnail; it is not presented as thumbnail construction time.",
            "RSS is an optional process snapshot before and after each run, not a peak-memory measurement.",
            "Cold means the first preparation in this process; the OS file cache is not forcibly cleared.",
        ],
    };
    write_report(&options.output, &report)?;
    print_summary(&report, &options.output);
    Ok(())
}

fn benchmark_document(
    source_pixels: [u32; 2],
    rgba: Arc<Vec<u8>>,
) -> Result<(Document, [f64; 2], [f64; 2]), String> {
    if source_pixels[0] == 0 || source_pixels[1] == 0 {
        return Err("Image dimensions must be positive".into());
    }
    let scale =
        (MAX_IMAGE_MM[0] / source_pixels[0] as f64).min(MAX_IMAGE_MM[1] / source_pixels[1] as f64);
    let size = [
        source_pixels[0] as f64 * scale,
        source_pixels[1] as f64 * scale,
    ];
    let origin = [(PAGE_MM[0] - size[0]) / 2., (PAGE_MM[1] - size[1]) / 2.];
    let mut document = Document::default();
    document.name = "Headless image-plan benchmark".into();
    document.set_page_size(PAGE_MM)?;
    let layer = document.add_layer(
        "Benchmark image",
        [180, 30, 30],
        LayerMode::Image,
        1_500.,
        20.,
    )?;
    document
        .layers
        .iter_mut()
        .find(|item| item.id == layer)
        .unwrap()
        .update_primary_stage(|stage| stage.sample_interval_mm = 0.1)?;
    let object = document.add(
        "Benchmark source",
        Geometry::Image {
            width: source_pixels[0],
            height: source_pixels[1],
            rgba,
        },
        origin,
        size,
    );
    document.assign_layer(&[object], layer)?;
    document.validate()?;
    Ok((document, size, origin))
}

fn measure_cancellation(document: Document) -> CancellationMetrics {
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let worker = std::thread::spawn(move || {
        processing::prepare(&document, &worker_cancel, |_, _| {})
            .map(|_| "completed".to_string())
            .unwrap_or_else(|error| error)
    });
    let request_delay = Duration::from_millis(10);
    std::thread::sleep(request_delay);
    let completed_before_request = worker.is_finished();
    let request = Instant::now();
    cancel.store(true, Ordering::Relaxed);
    let result = worker
        .join()
        .unwrap_or_else(|_| "benchmark worker panicked".into());
    CancellationMetrics {
        request_delay_ms: request_delay.as_secs_f64() * 1000.,
        response_ms: elapsed_ms(request),
        cancelled: result == "Cancelled",
        completed_before_request,
        result,
    }
}

fn write_report(path: &Path, report: &Report) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(report).map_err(|error| error.to_string())?;
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        error.to_string()
    })
}

fn print_summary(report: &Report, output: &Path) {
    let times = report
        .runs
        .iter()
        .map(|run| format!("{:.1}", run.total_ms))
        .collect::<Vec<_>>()
        .join("/");
    println!(
        "benchmark {}x{} px -> {:.2}x{:.2} mm | runs {} ms | moves {} | cancel {:.1} ms ({}) | {}",
        report.workload.source_pixels[0],
        report.workload.source_pixels[1],
        report.workload.image_mm[0],
        report.workload.image_mm[1],
        times,
        report.runs.first().map_or(0, |run| run.moves),
        report.cancellation.response_ms,
        report.cancellation.result,
        output.display()
    );
}

struct Options {
    image: PathBuf,
    output: PathBuf,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let image_index = args
            .iter()
            .position(|argument| argument == "--benchmark")
            .ok_or("Missing --benchmark <image>")?;
        let image = args
            .get(image_index + 1)
            .filter(|value| !value.starts_with("--"))
            .map(PathBuf::from)
            .ok_or("Missing image path after --benchmark")?;
        let output = if let Some(index) = args.iter().position(|argument| argument == "--output") {
            args.get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .map(PathBuf::from)
                .ok_or("Missing path after --output")?
        } else {
            PathBuf::from("evidence/benchmark-plan.json")
        };
        Ok(Self { image, output })
    }
}

fn environment() -> Environment {
    Environment {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        logical_cpus: std::thread::available_parallelism().map_or(1, usize::from),
        cpu: cpu_name(),
        rustc: command_line("rustc", &["--version"]),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        git_revision: command_line("git", &["rev-parse", "HEAD"]),
    }
}

fn cpu_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        return command_line("sysctl", &["-n", "machdep.cpu.brand_string"])
            .or_else(|| command_line("sysctl", &["-n", "hw.model"]));
    }
    #[cfg(target_os = "linux")]
    {
        return fs::read_to_string("/proc/cpuinfo").ok().and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("model name\t: "))
                .map(str::to_string)
        });
    }
    #[cfg(target_os = "windows")]
    {
        return std::env::var("PROCESSOR_IDENTIFIER").ok();
    }
    #[allow(unreachable_code)]
    None
}

fn rss_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        return command_line("ps", &["-o", "rss=", "-p", &pid])?
            .parse::<u64>()
            .ok()
            .and_then(|kilobytes| kilobytes.checked_mul(1024));
    }
    #[cfg(target_os = "linux")]
    {
        let pages = fs::read_to_string("/proc/self/statm")
            .ok()?
            .split_whitespace()
            .nth(1)?
            .parse::<u64>()
            .ok()?;
        return pages.checked_mul(4096);
    }
    #[allow(unreachable_code)]
    None
}

fn rss_delta(before: Option<u64>, after: Option<u64>) -> Option<i64> {
    Some(i64::try_from(after?).ok()? - i64::try_from(before?).ok()?)
}

fn command_line(program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program).args(arguments).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Explicit private local diagnostic; source pixels and paths never enter the report.
fn storage_benchmark(
    document: &Document,
    output: &Path,
    source_hash: &str,
    pixels: [u32; 2],
) -> Result<(), String> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let legacy = output.with_extension("legacy.spark");
    let container = output.with_extension("container.spark");
    let start = Instant::now();
    document.save(&legacy)?;
    let legacy_save_ms = elapsed_ms(start);
    let start = Instant::now();
    let old = Document::load(&legacy)?;
    let legacy_open_ms = elapsed_ms(start);
    if old != *document {
        return Err("Legacy benchmark roundtrip differs".into());
    }
    drop(old);
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let receipt = crate::project_storage::save(document, &container, None, &cancel)?;
    let container_save_verified_ms = elapsed_ms(start);
    let start = Instant::now();
    let loaded = crate::project_storage::load(&container, &cancel)?;
    let container_open_verified_ms = elapsed_ms(start);
    if loaded.document != *document {
        return Err("Container benchmark roundtrip differs".into());
    }
    let legacy_bytes = fs::metadata(&legacy)
        .map_err(|error| error.to_string())?
        .len();
    let container_bytes = fs::metadata(&container)
        .map_err(|error| error.to_string())?
        .len();
    let report = serde_json::json!({
        "schema_version": 1, "source_sha256": source_hash, "source_pixels": pixels,
        "legacy": {"save_ms": legacy_save_ms, "open_ms": legacy_open_ms, "bytes": legacy_bytes},
        "container": {"save_with_readback_verification_ms": container_save_verified_ms,
            "open_with_verification_ms": container_open_verified_ms, "bytes": container_bytes,
            "unique_assets": receipt.unique_assets, "expanded_asset_bytes": receipt.expanded_asset_bytes},
        "byte_exact_roundtrip": true, "native_ui_responsiveness": "separate qualification required",
        "notes": ["One local run, not a statistical distribution", "Container save includes full lossless readback; legacy save does not", "Fixtures are private ignored local evidence; never redistribute"]
    });
    fs::write(
        output,
        serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    Ok(())
}

/// Developer-only measurement of viewport rendering; never sends machine data.
pub fn run_preview_detail(args: &[String]) -> Result<(), String> {
    fn option(args: &[String], flag: &str) -> Result<PathBuf, String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .ok_or_else(|| format!("Missing {flag}"))
    }
    let source = option(args, "--project")?;
    let output = option(args, "--output")?;
    let cancel = Arc::new(AtomicBool::new(false));
    let doc = crate::project_storage::load(&source, &cancel)?.document;
    let started = Instant::now();
    let result = crate::preview::calculate(doc, Arc::clone(&cancel))?;
    let preparation_ms = started.elapsed().as_secs_f64() * 1000.;
    let plan = Arc::clone(&result.plan);
    let binding = if args.iter().any(|arg| arg == "--measure-binding") {
        let profile = crate::processing::MachineExportProfile {
            air: Default::default(),
            origin: crate::machine::OriginCorner::LowerLeft,
            policy: plan.coordinate_policy,
            s_max: 1000,
            workspace_mm: plan.page,
        };
        let mut runs = Vec::new();
        let mut identity = None;
        for ordinal in 0..3 {
            let started = Instant::now();
            let program = plan.export_for_machine(&profile, &cancel)?;
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
            if program.source_plan_id != plan.id {
                return Err("Binding changed source plan identity".into());
            }
            let current = (program.bytes.len(), program.program_sha256.clone());
            if identity
                .as_ref()
                .is_some_and(|previous| previous != &current)
            {
                return Err("Repeated binding changed machine bytes".into());
            }
            identity = Some(current);
            runs.push(
                serde_json::json!({"ordinal":ordinal,"elapsed_ms":elapsed_ms,
                "bytes":program.bytes.len(),"program_sha256":program.program_sha256,
                "profile_fingerprint":program.profile_fingerprint}),
            );
        }
        Some(runs)
    } else {
        None
    };
    let bytes = Sha256::digest(&plan.data);
    let mut runs = Vec::new();
    for (label, world) in [
        ("whole_page", [0., 0., plan.page[0], plan.page[1]]),
        (
            "zoom_2x",
            [
                plan.page[0] * 0.25,
                plan.page[1] * 0.25,
                plan.page[0] * 0.75,
                plan.page[1] * 0.75,
            ],
        ),
    ] {
        let view =
            crate::preview::detail::View::bounded(world, [1920, 1080], 2.2, true, true, false)
                .ok_or("Invalid benchmark view")?;
        for ordinal in 0..3 {
            let start = Instant::now();
            let pixels = crate::preview::detail::render(&plan, &view, &cancel)?;
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            runs.push(serde_json::json!({"view":label,"ordinal":ordinal,"render_ms":elapsed,"pixels":view.size,"rgba_bytes":pixels.len()}));
            if ordinal == 0 {
                let path = output.with_file_name(format!(
                    "{}-{label}.png",
                    output.file_stem().unwrap_or_default().to_string_lossy()
                ));
                image::save_buffer(
                    path,
                    &pixels,
                    view.size[0],
                    view.size[1],
                    image::ColorType::Rgba8,
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    if Sha256::digest(&plan.data) != bytes {
        return Err("Display rendering altered the plan".into());
    }
    let view = crate::preview::detail::View::bounded(
        [0., 0., plan.page[0], plan.page[1]],
        [1920, 1080],
        2.2,
        true,
        true,
        false,
    )
    .unwrap();
    let token = Arc::new(AtomicBool::new(false));
    let worker_token = Arc::clone(&token);
    let worker_plan = Arc::clone(&plan);
    let worker = std::thread::spawn(move || {
        crate::preview::detail::render(&worker_plan, &view, &worker_token)
    });
    std::thread::sleep(Duration::from_millis(2));
    let start = Instant::now();
    token.store(true, Ordering::Release);
    let outcome = worker
        .join()
        .map_err(|_| "Cancellation benchmark worker panicked")?;
    let cancel_to_join_ms = start.elapsed().as_secs_f64() * 1000.;
    let cancelled = match outcome {
        Ok(_) => false,
        Err(error) if error == "Cancelled" => true,
        Err(error) => return Err(format!("Preview cancellation probe failed: {error}")),
    };
    let report = serde_json::json!({"environment":environment(),"plan_id":plan.id,"motions":plan.count,
        "preparation_ms":preparation_ms,"binding_runs":binding,"runs":runs,"cancel_to_join_ms":cancel_to_join_ms,
        "cancelled":cancelled,"plan_bytes_unchanged":true,
        "note":"Display projection timings only; no UI upload latency or before/after engine speedup inferred."});
    fs::write(
        &output,
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// Explicit local artwork qualification; never opens or mutates live UI state.
pub fn run_artwork(args: &[String]) -> Result<(), String> {
    let option = |flag: &str| {
        args.iter()
            .position(|value| value == flag)
            .and_then(|index| args.get(index + 1))
            .map(PathBuf::from)
            .ok_or_else(|| format!("Missing {flag}"))
    };
    artwork::run(&option("--project")?, &option("--output")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_fit_and_layer_assignment_preserve_source_asset() {
        let rgba = Arc::new(vec![255; 800 * 1_000 * 4]);
        let (document, size, origin) = benchmark_document([800, 1_000], rgba.clone()).unwrap();
        assert_eq!(size, [250., 312.5]);
        assert_eq!(origin, [75., 43.75]);
        assert!(Arc::ptr_eq(
            match &document.objects[0].geometry {
                Geometry::Image { rgba, .. } => rgba,
                _ => panic!("benchmark must retain an image"),
            },
            &rgba
        ));
        let layer = document
            .layers
            .iter()
            .find(|layer| layer.id == document.objects[0].layer_id)
            .unwrap();
        assert_eq!(layer.mode, LayerMode::Image);
        assert_eq!(layer.sample_interval_mm, 0.1);
    }

    #[test]
    fn options_do_not_embed_input_path_in_defaults() {
        let args = vec![
            "sparkline".into(),
            "--benchmark".into(),
            "/private/design.jpg".into(),
        ];
        let options = Options::parse(&args).unwrap();
        assert_eq!(
            options.output,
            PathBuf::from("evidence/benchmark-plan.json")
        );
    }
}
