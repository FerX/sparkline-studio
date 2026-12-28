pub mod detail;
pub mod inspect;
pub mod progress;
// Host preparation adapter; the complete plan survives into review and export.
use crate::{
    document::{Document, LayerMode},
    processing::{self, Plan},
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
pub(crate) const DISPLAY_BACKGROUND: [u8; 4] = [9, 15, 17, 255];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProgressPhase {
    Preflight,
    PreparingArtwork,
    RasterizingImage,
    PlanningImage,
    CheckingImageResources,
    OptimizingPaths,
    FinalizingPlan,
    BuildingDisplayPixels,
    BuildingDisplayTravel,
    WritingExport,
    VerifyingExport,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProgressSnapshot {
    pub phase: ProgressPhase,
    pub completed: u64,
    pub total: Option<u64>,
}

impl ProgressSnapshot {
    pub(crate) fn determinate(
        phase: ProgressPhase,
        completed: usize,
        total: usize,
    ) -> Result<Self, String> {
        if total == 0 {
            return Err("Preview progress total must be positive".into());
        }
        if completed > total {
            return Err("Preview progress completed work exceeds its total".into());
        }
        Ok(Self {
            phase,
            completed: u64::try_from(completed)
                .map_err(|_| "Preview progress completed work is too large")?,
            total: Some(u64::try_from(total).map_err(|_| "Preview progress total is too large")?),
        })
    }

    pub(crate) const fn indeterminate(phase: ProgressPhase) -> Self {
        Self {
            phase,
            completed: 0,
            total: None,
        }
    }
}

pub(crate) type ProgressReporter<'a> = &'a mut dyn FnMut(ProgressSnapshot);

pub(crate) const DISPLAY_TRAVEL: [u8; 4] = [112, 128, 142, 255];
/// A layer color made readable on the Preview background. Power attenuates a
/// powered mark without ever hiding it. Display only.
pub(crate) fn layer_ink(color: [u8; 3], ink: u8) -> [u8; 4] {
    if ink == 0 {
        return DISPLAY_BACKGROUND;
    }
    let luminance = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let mut lifted = color.map(f32::from);
    // Dark layer colors are mixed toward white until they stand out.
    let own = luminance(lifted);
    const READABLE: f32 = 175.;
    if own < READABLE {
        let toward_white = (READABLE - own) / (255. - own);
        lifted = lifted.map(|c| c + (255. - c) * toward_white);
    }
    let strength = 0.82 + 0.18 * f32::from(ink) / 255.;
    let mixed = std::array::from_fn::<u8, 3, _>(|i| {
        let background = f32::from(DISPLAY_BACKGROUND[i]);
        (background + (lifted[i] - background) * strength).round() as u8
    });
    [mixed[0], mixed[1], mixed[2], 255]
}
pub(crate) fn display_rgb(color: [u8; 4], inverted: bool) -> [u8; 3] {
    [color[0], color[1], color[2]].map(|channel| if inverted { 255 - channel } else { channel })
}
/// Fixed display-only tonal mapping; zero power never becomes a visible cut.
pub(crate) fn display_ink(ink: u8, shade: bool) -> [u8; 4] {
    if ink == 0 {
        return DISPLAY_BACKGROUND;
    }
    if !shade {
        return [225, 110, 114, 255];
    }
    [
        176 + (u16::from(ink) * 79 / 255) as u8,
        108 + (u16::from(ink) * 100 / 255) as u8,
        112 + (u16::from(ink) * 100 / 255) as u8,
        255,
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegendEntry {
    pub air_assist: bool,
    pub layer: u64,
    pub layer_name: String,
    pub name: String,
    pub color: [u8; 3],
    pub mode: &'static str,
}
#[derive(Clone)]
pub struct DisplayImages {
    pub flat: Arc<Vec<u8>>,
    pub power: Arc<Vec<u8>>,
    pub flat_with_travel: Arc<Vec<u8>>,
    pub power_with_travel: Arc<Vec<u8>>,
    pub content_bounds: [usize; 4],
    pub all_bounds: [usize; 4],
}
impl DisplayImages {
    pub fn selected(&self, power: bool, travel: bool) -> Arc<Vec<u8>> {
        match (power, travel) {
            (false, false) => Arc::clone(&self.flat),
            (true, false) => Arc::clone(&self.power),
            (false, true) => Arc::clone(&self.flat_with_travel),
            (true, true) => Arc::clone(&self.power_with_travel),
        }
    }
    pub fn bounds(&self, travel: bool) -> [usize; 4] {
        if travel {
            self.all_bounds
        } else {
            self.content_bounds
        }
    }
}
#[derive(Clone)]
pub struct ResultData {
    pub width: usize,
    pub height: usize,
    pub moves: usize,
    pub elapsed: f64,
    pub plan: Arc<Plan>,
    pub bound: Option<Result<Arc<processing::BoundProgram>, String>>,
    pub legend: Vec<LegendEntry>,
    pub display: DisplayImages,
}
pub fn calculate(doc: Document, cancel: Arc<AtomicBool>) -> Result<ResultData, String> {
    calculate_with_progress(doc, cancel, &mut |_| {})
}
pub(crate) fn calculate_with_progress(
    doc: Document,
    cancel: Arc<AtomicBool>,
    progress: ProgressReporter<'_>,
) -> Result<ResultData, String> {
    calculate_requested(
        doc,
        cancel,
        &processing::DailyRequest::default(),
        None,
        false,
        progress,
    )
}

pub(crate) fn calculate_daily_with_progress(
    doc: Document,
    cancel: Arc<AtomicBool>,
    request: &processing::DailyRequest,
    profile: Option<processing::MachineExportProfile>,
    progress: ProgressReporter<'_>,
) -> Result<ResultData, String> {
    calculate_requested(doc, cancel, request, profile, true, progress)
}

fn calculate_requested(
    doc: Document,
    cancel: Arc<AtomicBool>,
    request: &processing::DailyRequest,
    profile: Option<processing::MachineExportProfile>,
    bind: bool,
    progress: ProgressReporter<'_>,
) -> Result<ResultData, String> {
    let start = Instant::now();
    progress(ProgressSnapshot::indeterminate(ProgressPhase::Preflight));
    let mut progress_error = None;
    let (plan, working) =
        processing::prepare_daily_with_sources(&doc, request, &cancel, |event| {
            let snapshot = match event {
                processing::PreparationProgress::Artwork { completed, total } => {
                    ProgressSnapshot::determinate(ProgressPhase::PreparingArtwork, completed, total)
                }
                processing::PreparationProgress::RasterRows { completed, total } => {
                    ProgressSnapshot::determinate(ProgressPhase::RasterizingImage, completed, total)
                }
                processing::PreparationProgress::ImagePlanRows { completed, total } => {
                    ProgressSnapshot::determinate(ProgressPhase::PlanningImage, completed, total)
                }
                processing::PreparationProgress::ImageResourceRows { completed, total } => {
                    ProgressSnapshot::determinate(
                        ProgressPhase::CheckingImageResources,
                        completed,
                        total,
                    )
                }
                processing::PreparationProgress::Optimizing => Ok(ProgressSnapshot::indeterminate(
                    ProgressPhase::OptimizingPaths,
                )),
                processing::PreparationProgress::Finalizing => Ok(ProgressSnapshot::indeterminate(
                    ProgressPhase::FinalizingPlan,
                )),
            };
            match snapshot {
                Ok(snapshot) => progress(snapshot),
                Err(error) if progress_error.is_none() => progress_error = Some(error),
                Err(_) => {}
            }
        })?;
    if let Some(error) = progress_error {
        return Err(error);
    }
    let whole_job_air = profile.as_ref().is_some_and(|p| p.air.whole_job);
    let bound = if bind {
        let profile = profile.unwrap_or(processing::MachineExportProfile {
            air: Default::default(),
            origin: crate::machine::OriginCorner::LowerLeft,
            policy: plan.coordinate_policy,
            s_max: 1000,
            workspace_mm: plan.page,
        });
        let bound = plan.export_for_machine(&profile, &cancel).map(Arc::new);
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        Some(bound)
    } else {
        None
    };
    let used_stages: std::collections::HashSet<_> = plan
        .provenance
        .iter()
        .map(|span| (span.layer_id, span.stage_id))
        .collect();
    let legend = working
        .active_job_layers()
        .flat_map(|layer| {
            layer
                .program
                .stages()
                .iter()
                .filter(|stage| used_stages.contains(&(layer.id, stage.id)))
                .map(|stage| LegendEntry {
                    air_assist: whole_job_air || layer.air_assist,
                    layer: layer.id,
                    layer_name: layer.name.clone(),
                    name: if layer.program.stages().len() == 1 {
                        layer.name.clone()
                    } else {
                        format!("{} · {}", layer.name, stage.name)
                    },
                    color: layer.color,
                    mode: match stage.recipe.mode {
                        LayerMode::Line => "Line",
                        LayerMode::Image => "Image",
                        LayerMode::Fill => "Fill",
                        LayerMode::FillLine => "Fill + line",
                    },
                })
        })
        .collect();
    drop(working);
    let display_bytes = processing::resources::bytes(plan.thumbnail.len(), 4)?;
    let mask_bytes = plan.thumbnail.len() / 4;
    let bound_bytes = bound
        .as_ref()
        .and_then(|value| value.as_ref().ok())
        .map_or(0, |program| program.bytes.capacity());
    processing::resources::admit(&[
        plan.materialized_bytes()?,
        bound_bytes,
        display_bytes,
        mask_bytes,
    ])?;
    let display = build_display_images_reported(&plan, &cancel, progress)?;
    Ok(ResultData {
        width: plan.thumbnail_size[0],
        height: plan.thumbnail_size[1],
        moves: plan.count,
        elapsed: start.elapsed().as_secs_f64(),
        plan: Arc::new(plan),
        bound,
        legend,
        display,
    })
}
#[cfg(test)]
fn build_display_images(plan: &Plan, cancel: &AtomicBool) -> Result<DisplayImages, String> {
    build_display_images_reported(plan, cancel, &mut |_| {})
}
fn build_display_images_reported(
    plan: &Plan,
    cancel: &AtomicBool,
    progress: ProgressReporter<'_>,
) -> Result<DisplayImages, String> {
    let [w, h] = plan.thumbnail_size;
    let len = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or("Preview image is too large")?;
    if w == 0 || h == 0 || plan.thumbnail.len() != len {
        return Err("Prepared preview thumbnail is invalid".into());
    }
    processing::resources::admit(&[
        plan.materialized_bytes()?,
        processing::resources::bytes(len, 4)?,
        len / 4,
    ])?;
    let travel = DISPLAY_TRAVEL;
    let mut flat = vec![0; len];
    let mut power = vec![0; len];
    let mut mask = vec![false; w * h];
    let mut content = Bounds::new(w, h);
    let mut all = Bounds::new(w, h);
    let pixel_total = w
        .checked_mul(h)
        .ok_or("Preview display pixel count is too large")?;
    progress(ProgressSnapshot::determinate(
        ProgressPhase::BuildingDisplayPixels,
        0,
        pixel_total,
    )?);
    for (i, src) in plan.thumbnail.chunks_exact(4).enumerate() {
        if i % 32768 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let ink = 255u8.saturating_sub(src[0]);
        let x = i % w;
        let y = i / w;
        if ink != 0 {
            content.add(x, y);
            all.add(x, y);
        }
        let a = display_ink(ink, false);
        let b = display_ink(ink, true);
        flat[i * 4..i * 4 + 4].copy_from_slice(&a);
        power[i * 4..i * 4 + 4].copy_from_slice(&b);
        if (i + 1) % 32768 == 0 || i + 1 == pixel_total {
            progress(ProgressSnapshot::determinate(
                ProgressPhase::BuildingDisplayPixels,
                i + 1,
                pixel_total,
            )?);
        }
    }
    let mut previous = plan.initial_position;
    if plan.count > 0 {
        progress(ProgressSnapshot::determinate(
            ProgressPhase::BuildingDisplayTravel,
            0,
            plan.count,
        )?);
    } else {
        progress(ProgressSnapshot::indeterminate(
            ProgressPhase::BuildingDisplayTravel,
        ));
    }
    for i in 0..plan.count {
        if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let m = plan.motion(i)?;
        // The thumbnail can lose entire contours when projected onto a larger bed.
        for point in [previous, m.end] {
            let [x, y] = plan.display_normalized(point.map(|v| f64::from(v) / 1000.));
            let x = ((x * w as f64) as usize).min(w - 1);
            let y = (((1. - y) * h as f64) as usize).min(h - 1);
            all.add(x, y);
            if m.power != 0 {
                content.add(x, y);
            }
        }
        if m.power == 0 {
            let a = map(previous, plan, w, h);
            let b = map(m.end, plan, w, h);
            line(a, b, w, h, |x, y| {
                mask[y * w + x] = true;
                all.add(x, y)
            });
        }
        previous = m.end;
        if (i + 1) % 4096 == 0 || i + 1 == plan.count {
            progress(ProgressSnapshot::determinate(
                ProgressPhase::BuildingDisplayTravel,
                i + 1,
                plan.count,
            )?);
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    let mut flat_travel = flat.clone();
    let mut power_travel = power.clone();
    for (i, on) in mask.into_iter().enumerate() {
        if i % 32768 == 0 && cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        if on && plan.thumbnail[i * 4] == 255 {
            flat_travel[i * 4..i * 4 + 4].copy_from_slice(&travel);
            power_travel[i * 4..i * 4 + 4].copy_from_slice(&travel)
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    Ok(DisplayImages {
        flat: Arc::new(flat),
        power: Arc::new(power),
        flat_with_travel: Arc::new(flat_travel),
        power_with_travel: Arc::new(power_travel),
        content_bounds: content.finish(),
        all_bounds: all.finish(),
    })
}
fn map(p: [i32; 2], plan: &Plan, w: usize, h: usize) -> [i32; 2] {
    let point = plan.display_normalized(p.map(|value| f64::from(value) / 1000.));
    [
        (point[0] * (w - 1) as f64).round() as i32,
        ((1. - point[1]) * (h - 1) as f64).round() as i32,
    ]
}

fn line(a: [i32; 2], b: [i32; 2], w: usize, h: usize, mut f: impl FnMut(usize, usize)) {
    let (mut x, mut y) = (a[0], a[1]);
    let dx = (b[0] - x).abs();
    let sx = if x < b[0] { 1 } else { -1 };
    let dy = -(b[1] - y).abs();
    let sy = if y < b[1] { 1 } else { -1 };
    let mut e = dx + dy;
    loop {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            f(x as usize, y as usize)
        }
        if x == b[0] && y == b[1] {
            break;
        }
        let e2 = 2 * e;
        if e2 >= dy {
            e += dy;
            x += sx
        }
        if e2 <= dx {
            e += dx;
            y += sy
        }
    }
}
struct Bounds {
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    empty: bool,
    w: usize,
    h: usize,
}
impl Bounds {
    fn new(w: usize, h: usize) -> Self {
        Self {
            a: w,
            b: h,
            c: 0,
            d: 0,
            empty: true,
            w,
            h,
        }
    }
    fn add(&mut self, x: usize, y: usize) {
        self.empty = false;
        self.a = self.a.min(x);
        self.b = self.b.min(y);
        self.c = self.c.max(x);
        self.d = self.d.max(y)
    }
    fn finish(self) -> [usize; 4] {
        if self.empty {
            [0, 0, self.w, self.h]
        } else {
            [self.a, self.b, self.c + 1, self.d + 1]
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn quality881_cancel_after_last_travel_update_stops_before_overlay() {
        let cancel = AtomicBool::new(false);
        let mut doc = Document::default();
        doc.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        let plan = processing::prepare(&doc, &cancel, |_, _| {}).unwrap();
        let before = plan.data.clone();
        let result = build_display_images_reported(&plan, &cancel, &mut |snapshot| {
            if snapshot.phase == ProgressPhase::BuildingDisplayTravel
                && snapshot.total == Some(snapshot.completed)
            {
                cancel.store(true, Ordering::Release);
            }
        });
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(result.err().as_deref(), Some("Cancelled"));
        assert_eq!(plan.data, before);
    }

    #[test]
    fn quality870_crop_includes_unpainted_extrema() {
        let mut d = Document::default();
        d.set_page_size([100.; 2]).unwrap();
        d.add(
            "Corners",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [80., 80.],
        );
        let c = AtomicBool::new(false);
        let mut plan = processing::prepare_daily_reported(
            &d,
            &processing::DailyRequest::default(),
            &c,
            |_| {},
        )
        .unwrap();
        plan.thumbnail.fill(255);
        plan.thumbnail[0] = 0;
        let display = build_display_images(&plan, &c).unwrap();
        let [w, h] = plan.thumbnail_size;
        for show in [false, true] {
            let [x, y, r, b] = display.bounds(show);
            assert!(
                x <= w / 10 && y <= h / 10 && r >= w * 9 / 10 && b >= h * 9 / 10,
                "{x} {y} {r} {b}"
            );
        }
    }

    #[test]
    #[ignore = "explicit local 50000-contour qualification; requires SPARKLINE_VECTOR_FIXTURE"]
    fn large_vector_preparation_reports_exact_work_limit_without_partial_plan_284() {
        let path = std::env::var_os("SPARKLINE_VECTOR_FIXTURE")
            .expect("Provide the explicit synthetic vector fixture path");
        let doc =
            crate::project_storage::load(std::path::Path::new(&path), &AtomicBool::new(false))
                .expect("Synthetic project must pass the ordinary bounded loader")
                .document;
        let original = doc.clone();
        let start = Instant::now();
        let result = calculate_daily_with_progress(
            doc.clone(),
            Arc::new(AtomicBool::new(false)),
            &processing::DailyRequest::default(),
            None,
            &mut |_| {},
        );
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("Expected the unchanged finite work limit"),
        };
        eprintln!(
            "Large vector preparation: {:.3}s; exact error: {error}",
            start.elapsed().as_secs_f64()
        );
        assert_eq!(doc, original);
        assert_eq!(error, "Path optimization comparison limit exceeded");
    }

    #[test]
    fn progress_snapshots_reject_false_determinate_counts() {
        assert!(ProgressSnapshot::determinate(ProgressPhase::PreparingArtwork, 0, 0).is_err());
        assert!(ProgressSnapshot::determinate(ProgressPhase::PlanningImage, 3, 2).is_err());
        assert_eq!(
            ProgressSnapshot::determinate(ProgressPhase::BuildingDisplayPixels, 2, 5).unwrap(),
            ProgressSnapshot {
                phase: ProgressPhase::BuildingDisplayPixels,
                completed: 2,
                total: Some(5),
            }
        );
        assert_eq!(
            ProgressSnapshot::indeterminate(ProgressPhase::OptimizingPaths),
            ProgressSnapshot {
                phase: ProgressPhase::OptimizingPaths,
                completed: 0,
                total: None,
            }
        );
    }

    #[test]
    fn adapter_retains_the_complete_mixed_plan() {
        let mut progress = Vec::new();
        let r = calculate_with_progress(
            Document::demo(),
            Arc::new(AtomicBool::new(false)),
            &mut |snapshot| progress.push(snapshot),
        )
        .unwrap();
        assert!(r.moves > 100);
        assert_eq!(r.plan.data.len(), r.moves * 36);
        assert_eq!(r.plan.thumbnail.len(), r.width * r.height * 4);
        assert_eq!(r.display.flat.len(), r.plan.thumbnail.len());
        assert_ne!(r.display.flat.as_ref(), r.display.flat_with_travel.as_ref());
        assert_eq!(progress.first().unwrap().phase, ProgressPhase::Preflight);
        assert!(progress
            .iter()
            .any(|snapshot| snapshot.phase == ProgressPhase::PreparingArtwork));
        assert!(progress.iter().any(|snapshot| {
            snapshot.phase == ProgressPhase::BuildingDisplayPixels
                && snapshot.completed == snapshot.total.unwrap()
        }));
        assert!(progress.iter().any(|snapshot| {
            snapshot.phase == ProgressPhase::BuildingDisplayTravel
                && snapshot.completed == snapshot.total.unwrap()
        }));
    }
    #[test]
    fn power_shading_preserves_tonal_range_and_travel_cannot_overpaint_cuts() {
        let mut plan =
            processing::prepare(&Document::demo(), &AtomicBool::new(false), |_, _| {}).unwrap();
        plan.thumbnail_size = [3, 1];
        plan.thumbnail = vec![255, 255, 255, 255, 200, 200, 200, 255, 45, 45, 45, 255];
        let display = build_display_images(&plan, &AtomicBool::new(false)).unwrap();
        let low = &display.power[4..8];
        let high = &display.power[8..12];
        assert!(high[0] > low[0]);
        assert!(high[1] > low[1]);
        assert_eq!(&display.power_with_travel[4..8], low);
        assert_eq!(&display.power_with_travel[8..12], high);
    }

    #[test]
    fn visible_palette_has_monotonic_tones_and_contrast_in_both_polarities() {
        fn luminance(color: [u8; 4]) -> f64 {
            color[..3]
                .iter()
                .zip([0.2126, 0.7152, 0.0722])
                .map(|(&c, weight)| {
                    let s = f64::from(c) / 255.;
                    weight
                        * if s <= 0.04045 {
                            s / 12.92
                        } else {
                            ((s + 0.055) / 1.055).powf(2.4)
                        }
                })
                .sum()
        }
        fn invert(mut color: [u8; 4]) -> [u8; 4] {
            for channel in &mut color[..3] {
                *channel = 255 - *channel;
            }
            color
        }
        let mut previous = 0.;
        assert_eq!(display_ink(0, true), DISPLAY_BACKGROUND);
        for ink in 1..=255 {
            let color = display_ink(ink, true);
            let light = luminance(color);
            assert!(light >= previous);
            previous = light;
            for candidate in [color, display_ink(ink, false), DISPLAY_TRAVEL] {
                for inverted in [false, true] {
                    let (fg, bg) = if inverted {
                        (invert(candidate), invert(DISPLAY_BACKGROUND))
                    } else {
                        (candidate, DISPLAY_BACKGROUND)
                    };
                    let (a, b) = (luminance(fg), luminance(bg));
                    assert!(
                        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 3.,
                        "ink={ink}, inverted={inverted}"
                    );
                }
            }
        }
    }

    #[test]
    fn cancellation_never_adopts_a_preview() {
        let c = Arc::new(AtomicBool::new(false));
        c.store(true, Ordering::Relaxed);
        assert!(calculate(Document::demo(), c).is_err());
    }
}
