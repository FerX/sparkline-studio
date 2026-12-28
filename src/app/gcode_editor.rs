//! Read-only review modal for one frozen external GRBL program.

use super::localization::{text as tr, text_with};
use crate::gcode_import::{self, ImportProfile, ReviewPrimitive, ReviewedGcode};
use crate::machine::CoordinateMode;
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
};

pub(super) enum GcodeEditorAction {
    None,
    Cancel,
    Run(Arc<ReviewedGcode>),
}

struct ReviewJob {
    receiver: mpsc::Receiver<Result<Arc<ReviewedGcode>, String>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
}

#[derive(Default)]
struct PreviewCache {
    rect_bits: [u32; 4],
    strokes: Vec<(Stroke, Vec<Pos2>)>,
}

pub(super) struct GcodeEditor {
    capture: Option<super::daily_processing::Capture>,
    pub(super) path: PathBuf,
    pub(super) profile: ImportProfile,
    job: Option<ReviewJob>,
    review: Option<Arc<ReviewedGcode>>,
    error: Option<String>,
    preview: PreviewCache,
}

impl GcodeEditor {
    pub(super) fn open(
        path: PathBuf,
        profile: ImportProfile,
        capture: Option<super::daily_processing::Capture>,
    ) -> Result<Self, String> {
        profile.validate()?;
        let metadata = std::fs::metadata(&path)
            .map_err(|error| format!("Could not inspect G-code file: {error}"))?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > gcode_import::MAX_SOURCE_BYTES as u64
        {
            return Err("Choose a nonempty regular G-code file no larger than 16 MiB".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let (sender, receiver) = mpsc::channel();
        let start = capture.as_ref().map(|c| c.admission.position_mm());
        let thread_path = path.clone();
        let thread_profile = profile.clone();
        let thread_cancel = Arc::clone(&cancel);
        let thread_progress = Arc::clone(&progress);
        std::thread::spawn(move || {
            let result = read_and_review(
                &thread_path,
                &thread_profile,
                start,
                &thread_cancel,
                &thread_progress,
            )
            .map(Arc::new);
            let _ = sender.send(result);
        });
        Ok(Self {
            path,
            profile,
            capture,
            job: Some(ReviewJob {
                receiver,
                cancel,
                progress,
            }),
            review: None,
            error: None,
            preview: PreviewCache::default(),
        })
    }

    pub(super) fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        match job.receiver.try_recv() {
            Ok(Ok(review)) => {
                self.review = Some(review);
                self.job = None;
            }
            Ok(Err(error)) => {
                self.error = Some(error);
                self.job = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("G-code review worker stopped unexpectedly".into());
                self.job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Keep the reviewed program visible when a later machine-admission gate fails.
    /// The caller can report the gate failure here without discarding or regenerating
    /// the immutable bytes that the operator just reviewed.
    pub(super) fn set_error(&mut self, error: impl Into<String>) {
        self.error = Some(error.into());
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, can_run: bool) -> GcodeEditorAction {
        self.poll();
        let mut action = GcodeEditorAction::None;
        let title = tr(ctx, "gcode_review.title");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("sparkline-gcode-review"),
            &title,
            |ui| {
                let (width, body_height) =
                    review_layout(ctx.screen_rect().size(), self.review.is_some());
                ui.set_width(width);
                ui.heading(&title);
                let file_name = self
                    .path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| tr(ctx, "gcode_review.file_fallback"));
                ui.label(file_name);
                if let Some(job) = &self.job {
                    let total = std::fs::metadata(&self.path)
                        .map(|m| m.len())
                        .unwrap_or(1)
                        .max(1);
                    let fraction = (job.progress.load(Ordering::Relaxed) as f32 / total as f32)
                        .clamp(0.0, 1.0);
                    ui.add(egui::ProgressBar::new(fraction).text(tr(ctx, "gcode_review.reading")));
                }
                if let Some(error) = &self.error {
                    show_review_error(ui, error);
                }
                if let Some(review) = self.review.clone() {
                    ui.horizontal_top(|ui| {
                        let preview_width = width * 0.63;
                        ui.allocate_ui_with_layout(
                            Vec2::new(preview_width, body_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(preview_width);
                                self.review_canvas(
                                    ui,
                                    &review,
                                    Vec2::new(preview_width, body_height),
                                );
                            },
                        );
                        let summary_width = (width - preview_width - 16.0).max(160.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(summary_width, body_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(summary_width);
                                egui::ScrollArea::vertical()
                                    .max_height(body_height)
                                    .show(ui, |ui| review_summary(ui, &review, &self.profile));
                            },
                        );
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .button(super::localization::text(ui.ctx(), "settings_cancel"))
                            .clicked()
                        {
                            action = GcodeEditorAction::Cancel;
                        }
                        let run =
                            ui.add_enabled(can_run, egui::Button::new(tr(ctx, "gcode_review.run")));
                        if run.clicked() {
                            action = GcodeEditorAction::Run(review);
                        }
                        if !can_run {
                            run.on_disabled_hover_text(tr(ctx, "gcode_review.run_unavailable"));
                        }
                    });
                } else if ui
                    .button(super::localization::text(ui.ctx(), "settings_cancel"))
                    .clicked()
                {
                    action = GcodeEditorAction::Cancel;
                }
            },
        );
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("gcode-review-bounds"), response.response.rect)
        });
        if response.should_close() || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            GcodeEditorAction::Cancel
        } else {
            action
        }
    }

    fn review_canvas(&mut self, ui: &mut egui::Ui, review: &ReviewedGcode, size: Vec2) {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 2.0, Color32::from_rgb(25, 29, 32));
        let rect_bits = [
            rect.min.x.to_bits(),
            rect.min.y.to_bits(),
            rect.max.x.to_bits(),
            rect.max.y.to_bits(),
        ];
        if self.preview.rect_bits != rect_bits {
            self.preview = build_preview(review, rect);
        }
        for (stroke, points) in &self.preview.strokes {
            ui.painter().add(egui::Shape::line(points.clone(), *stroke));
        }
    }
}

impl Drop for GcodeEditor {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl super::Studio {
    pub(super) fn open_gcode_editor(&mut self) {
        let label = self.notice_text("file_filter.gcode");
        self.pick_gcode_for_review(|| {
            rfd::FileDialog::new()
                .add_filter(label, &["gcode", "gc", "nc", "cnc", "tap"])
                .pick_file()
        });
    }

    fn pick_gcode_for_review(&mut self, pick: impl FnOnce() -> Option<PathBuf>) {
        if self.machine_busy() {
            self.notice = self.notice_text("gcode_review.stop_before_open");
            return;
        }
        let machine = self.active_machine_profile();
        // A native picker suspends UI polling. Capture before it opens and
        // require a fresh matching observation again before enabling Run.
        let capture = self.capture_daily_position().ok();
        let Some(path) = pick() else {
            return;
        };
        let export_profile = crate::processing::MachineExportProfile {
            air: self.air_plan(),
            origin: machine
                .as_ref()
                .map_or(crate::machine::OriginCorner::LowerLeft, |p| p.origin),
            policy: if machine
                .as_ref()
                .is_some_and(|p| matches!(p.coordinate_mode, CoordinateMode::ManualPositioning))
            {
                crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
            } else {
                crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds
            },
            s_max: machine.as_ref().map_or(1000, |profile| profile.s_max),
            workspace_mm: machine
                .as_ref()
                .map_or(self.doc.page_size(), |profile| profile.workspace_mm),
        };
        let profile =
            export_profile.external_import_profile(machine.as_ref().is_none_or(|profile| {
                matches!(profile.coordinate_mode, CoordinateMode::DeclaredBounds)
            }));
        self.adopt_gcode_editor_result(GcodeEditor::open(path, profile, capture));
    }

    fn adopt_gcode_editor_result(&mut self, result: Result<GcodeEditor, String>) -> bool {
        match result {
            Ok(editor) => {
                self.finish_edit();
                self.cancel_drag();
                self.gcode_editor = Some(editor);
                true
            }
            Err(error) => {
                self.fail_notice("gcode_review.open_failed", error);
                false
            }
        }
    }

    pub(super) fn gcode_editor_modal(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.gcode_editor.take() else {
            return;
        };
        let can_run = self.machine_execution_ready()
            && editor
                .capture
                .as_ref()
                .is_some_and(|c| self.external_capture_current(c));
        match editor.show(ctx, can_run) {
            GcodeEditorAction::None => self.gcode_editor = Some(editor),
            GcodeEditorAction::Cancel => {}
            GcodeEditorAction::Run(review) => {
                let result = (|| {
                    let machine = self
                        .active_machine_profile()
                        .ok_or("Choose a device before running the reviewed program")?;
                    let export_profile = crate::processing::MachineExportProfile {
                        air: self.air_plan(),
                        origin: machine.origin,
                        policy: match machine.coordinate_mode { CoordinateMode::ManualPositioning => crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning, CoordinateMode::DeclaredBounds => crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds },
                        s_max: machine.s_max,
                        workspace_mm: machine.workspace_mm,
                    };
                    let declared_bounds =
                        matches!(machine.coordinate_mode, CoordinateMode::DeclaredBounds);
                    let bound = crate::processing::admit_external_program(
                        &review,
                        &export_profile,
                        declared_bounds,
                        &AtomicBool::new(false),
                    )?;
                    let capture = editor.capture.clone().ok_or("Missing G54 start position")?;
                    self.run_bound_program(bound, capture)
                })();
                if let Err(error) = result {
                    editor.set_error(error);
                    self.gcode_editor = Some(editor);
                }
            }
        }
    }
}

fn read_and_review(
    path: &Path,
    profile: &ImportProfile,
    start: Option<[f64; 2]>,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<ReviewedGcode, String> {
    let mut file =
        File::open(path).map_err(|error| format!("Could not open G-code file: {error}"))?;
    let size = file
        .metadata()
        .map_err(|error| format!("Could not inspect G-code file: {error}"))?
        .len();
    if size == 0 || size > gcode_import::MAX_SOURCE_BYTES as u64 {
        return Err("Choose a nonempty G-code file no larger than 16 MiB".into());
    }
    let capacity = usize::try_from(size).map_err(|_| "G-code file is too large")?;
    let mut data = Vec::new();
    data.try_reserve_exact(capacity)
        .map_err(|_| "Not enough memory to review G-code file")?;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let count = file
            .read(&mut chunk)
            .map_err(|error| format!("Could not read G-code file: {error}"))?;
        if count == 0 {
            break;
        }
        if data.len().saturating_add(count) > gcode_import::MAX_SOURCE_BYTES {
            return Err("G-code file changed or exceeds 16 MiB".into());
        }
        data.extend_from_slice(&chunk[..count]);
        progress.store(data.len() as u64 / 2, Ordering::Relaxed);
    }
    gcode_import::review_bytes_from(&data, profile, start, cancel, |done, total| {
        let parse = done
            .saturating_mul(capacity)
            .checked_div(total)
            .unwrap_or(0);
        progress.store((capacity / 2 + parse / 2) as u64, Ordering::Relaxed);
    })
}

fn review_summary(ui: &mut egui::Ui, review: &ReviewedGcode, profile: &ImportProfile) {
    let ctx = ui.ctx().clone();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.strong(tr(&ctx, "gcode_review.generated"));
        ui.label(review.insertions_summary);
        if let Some([x, y]) = review.start_mm() {
            summary_row(
                ui,
                &tr(&ctx, "gcode_review.start"),
                format!("X{x:.3} Y{y:.3} mm"),
            );
        } else {
            ui.label(tr(&ctx, "gcode_review.offline_origin"));
        }
        ui.separator();
        summary_row(
            ui,
            &tr(&ctx, "gcode_review.motions"),
            review.moves.to_string(),
        );
        summary_row(
            ui,
            &tr(&ctx, "gcode_review.motion_bounds"),
            format_bounds(review.motion_bounds),
        );
        summary_row(
            ui,
            &tr(&ctx, "gcode_review.processing_bounds"),
            format_bounds(review.geometry_bounds),
        );
        summary_row(
            ui,
            &tr(&ctx, "gcode_review.feed"),
            format!(
                "{:.2}–{:.2} mm/min",
                review.feed_range_mm_min[0], review.feed_range_mm_min[1]
            ),
        );
        summary_row(
            ui,
            &tr(&ctx, "gcode_review.power"),
            format!("0–{:.0} of S{}", review.max_power, profile.s_max),
        );
        summary_row(
            ui,
            &tr(&ctx, "gcode_review.dwell"),
            text_with(
                &ctx,
                "gcode_review.dwell_value",
                &[
                    ("total", format!("{:.3}", review.dwell_seconds)),
                    ("powered", format!("{:.3}", review.powered_dwell_seconds)),
                ],
            ),
        );
        summary_row(
            ui,
            &tr(&ctx, "workspace.coordinates"),
            tr(
                &ctx,
                if profile.declared_bounds {
                    "gcode_review.coordinates_declared"
                } else {
                    "gcode_review.coordinates_manual"
                },
            ),
        );
        if review.powered_dwell_seconds > 0.0 {
            ui.colored_label(
                Color32::from_rgb(220, 150, 45),
                tr(&ctx, "gcode_review.powered_dwell_warning"),
            );
        }
        ui.separator();
        ui.collapsing(tr(&ctx, "gcode_review.accepted_source"), |ui| {
            ui.monospace(review.accepted_source.as_str());
        });
        ui.collapsing(tr(&ctx, "gcode_review.advanced_identity"), |ui| {
            ui.monospace(format!("Source SHA-256\n{}", review.source_sha256));
            ui.monospace(format!(
                "Reviewed program SHA-256\n{}",
                review.program_sha256
            ));
        });
    });
}

fn show_review_error(ui: &mut egui::Ui, error: &str) {
    let key = review_error_key(error).unwrap_or("gcode_review.review_failed");
    let reason = tr(ui.ctx(), key);
    let summary = match numbered_review_error(error) {
        Some((line, _)) => text_with(
            ui.ctx(),
            "gcode_review.at_line",
            &[("line", line.into()), ("reason", reason)],
        ),
        None => reason,
    };
    ui.colored_label(ui.visuals().error_fg_color, summary);
    egui::CollapsingHeader::new(tr(ui.ctx(), "generator.details"))
        .id_salt("gcode-review-error-details")
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("gcode-review-error-detail-scroll")
                .max_height(120.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(error).wrap().selectable(true));
                });
        });
}

fn review_layout(viewport: Vec2, has_review: bool) -> (f32, f32) {
    let (minimum_width, maximum_width) = if has_review {
        (480.0, 1_050.0)
    } else {
        (320.0, 460.0)
    };
    (
        (viewport.x - 48.0).clamp(minimum_width, maximum_width),
        (viewport.y - 200.0).clamp(180.0, 560.0),
    )
}

fn numbered_review_error(error: &str) -> Option<(&str, &str)> {
    let (line, reason) = error.strip_prefix("Line ")?.split_once(": ")?;
    (!line.is_empty() && line.bytes().all(|n| n.is_ascii_digit())).then_some((line, reason))
}

fn review_error_key(error: &str) -> Option<&'static str> {
    match numbered_review_error(error).map_or(error, |(_, reason)| reason) {
        gcode_import::AMBIGUOUS_ARC => Some("gcode_review.ambiguous_arc"),
        gcode_import::UNKNOWN_START => Some("gcode_review.unknown_start"),
        gcode_import::MOTION_BOUNDS => Some("gcode_review.outside_workspace"),
        gcode_import::NOMINAL_BOUNDS => Some("gcode_review.nominal_bounds"),
        "G-code review worker stopped unexpectedly" => Some("gcode_review.worker_stopped"),
        "Choose a nonempty regular G-code file no larger than 16 MiB" => {
            Some("gcode_review.choose_file")
        }
        "G-code file is too large" => Some("gcode_review.too_large"),
        "Not enough memory to review G-code file" => Some("gcode_review.memory_error"),
        "G-code file changed or exceeds 16 MiB" => Some("gcode_review.changed"),
        "Cancelled" => Some("gcode_review.cancelled"),
        _ => None,
    }
}

fn summary_row(ui: &mut egui::Ui, name: &str, value: String) {
    ui.horizontal_wrapped(|ui| {
        ui.strong(name);
        ui.label(value);
    });
}

fn format_bounds(bounds: [f64; 4]) -> String {
    format!(
        "X {:.3}…{:.3}; Y {:.3}…{:.3} mm",
        bounds[0], bounds[2], bounds[1], bounds[3]
    )
}

fn build_preview(review: &ReviewedGcode, rect: Rect) -> PreviewCache {
    let bounds = review.motion_bounds;
    let width = (bounds[2] - bounds[0]).max(1e-9);
    let height = (bounds[3] - bounds[1]).max(1e-9);
    let scale = ((f64::from(rect.width()) - 20.0) / width)
        .min((f64::from(rect.height()) - 20.0) / height)
        .max(1e-9);
    let center = rect.center();
    let source_center = [(bounds[0] + bounds[2]) / 2.0, (bounds[1] + bounds[3]) / 2.0];
    let map = |point: [f64; 2]| {
        Pos2::new(
            center.x + ((point[0] - source_center[0]) * scale) as f32,
            center.y - ((point[1] - source_center[1]) * scale) as f32,
        )
    };
    let mut strokes = Vec::with_capacity(review.primitives.len());
    for primitive in &review.primitives {
        match *primitive {
            ReviewPrimitive::Line {
                from,
                to,
                rapid,
                power,
                ..
            } => {
                let color = if rapid {
                    Color32::from_rgb(125, 55, 60)
                } else {
                    power_color(power, review.max_power)
                };
                strokes.push((
                    Stroke::new(if rapid { 1.0 } else { 1.5 }, color),
                    vec![map(from), map(to)],
                ));
            }
            ReviewPrimitive::Arc {
                from,
                to,
                center: arc_center,
                sweep,
                clockwise,
                power,
                ..
            } => {
                let radius = (from[0] - arc_center[0]).hypot(from[1] - arc_center[1]);
                let first = (from[1] - arc_center[1]).atan2(from[0] - arc_center[0]);
                let steps = ((radius * scale * sweep / 2.0).ceil() as usize).clamp(2, 4096);
                let points = (0..=steps)
                    .map(|index| {
                        if index == 0 {
                            return map(from);
                        }
                        if index == steps {
                            return map(to);
                        }
                        let fraction = index as f64 / steps as f64;
                        let angle = if clockwise {
                            first - sweep * fraction
                        } else {
                            first + sweep * fraction
                        };
                        map([
                            arc_center[0] + radius * angle.cos(),
                            arc_center[1] + radius * angle.sin(),
                        ])
                    })
                    .collect();
                strokes.push((
                    Stroke::new(1.5, power_color(power, review.max_power)),
                    points,
                ));
            }
            ReviewPrimitive::Dwell { .. } => {}
        }
    }
    PreviewCache {
        rect_bits: [
            rect.min.x.to_bits(),
            rect.min.y.to_bits(),
            rect.max.x.to_bits(),
            rect.max.y.to_bits(),
        ],
        strokes,
    }
}

fn power_color(power: f64, maximum: f64) -> Color32 {
    let fraction = if maximum > 0.0 {
        (power / maximum).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Color32::from_rgb(
        210,
        (190.0 - 120.0 * fraction) as u8,
        (175.0 - 145.0 * fraction) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_file_filter_labels_are_localized_for_gcode_and_variable_data() {
        let ctx = egui::Context::default();
        let mut app = super::super::Studio::initialize(&ctx, false, None);
        for (language, expected_gcode, expected_data) in [
            (
                crate::preferences::LanguagePreference::English,
                "GRBL G-code",
                "CSV or TSV data",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "G-code GRBL",
                "Dati CSV o TSV",
            ),
        ] {
            app.preferences.display.language = language;
            assert_eq!(app.notice_text("file_filter.gcode"), expected_gcode);
            assert_eq!(app.notice_text("file_filter.variable_data"), expected_data);
        }
    }

    fn profile() -> ImportProfile {
        ImportProfile {
            air: Default::default(),
            workspace_mm: [100.0, 100.0],
            s_max: 1000,
            declared_bounds: true,
            assumes_g54_page_origin: true,
            origin: Default::default(),
        }
    }

    #[test]
    fn reviewed_program_modal_remains_bounded_across_layout_passes() {
        let review = Arc::new(
            gcode_import::review_bytes(
                b"G0X10Y10\nM4S100\nG1X20Y20F600\n",
                &profile(),
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap(),
        );
        for size in [Vec2::new(1000., 700.), Vec2::new(1280., 820.)] {
            let ctx = egui::Context::default();
            let mut editor = GcodeEditor {
                path: PathBuf::from("fixture.gcode"),
                profile: profile(),
                capture: None,
                job: None,
                review: Some(review.clone()),
                error: None,
                preview: PreviewCache::default(),
            };
            for _ in 0..8 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| {
                        editor.show(ctx, false);
                    },
                );
                let rect = ctx
                    .data(|data| data.get_temp::<Rect>(egui::Id::new("gcode-review-bounds")))
                    .unwrap();
                assert!(
                    rect.is_finite() && rect.width() <= size.x && rect.height() <= size.y,
                    "{rect:?} exceeds {size:?}"
                );
                assert!(editor
                    .preview
                    .rect_bits
                    .iter()
                    .all(|bits| f32::from_bits(*bits).is_finite()));
            }
        }
    }

    #[test]
    fn quality870_circle_survives_unit_switch_and_axis_reflection() {
        use crate::machine::OriginCorner::*;
        for origin in [LowerLeft, UpperLeft, LowerRight, UpperRight] {
            let device = ImportProfile {
                workspace_mm: [120., 100.],
                origin,
                ..profile()
            };
            let check = |s: &str| {
                gcode_import::review_bytes(
                    s.as_bytes(),
                    &device,
                    &AtomicBool::new(false),
                    |_, _| {},
                )
            };
            for direction in ["G2", "G3"] {
                for (units, x, i) in [("G20", "3", "-1"), ("G21", "76.2", "-25.4")] {
                    let code = |y| format!("G21G90G0X76.2Y{y}\n{units}{direction}X{x}I{i}F60\n");
                    assert!(check(&code(10)).unwrap_err().contains("workspace"));
                    let inside = check(&code(50)).unwrap();
                    let [l, b, r, t] = inside.geometry_bounds;
                    assert!((r - l - 50.8).abs() < 1e-10 && (t - b - 50.8).abs() < 1e-10);
                    let preview = build_preview(
                        &inside,
                        Rect::from_min_size(Pos2::ZERO, Vec2::new(500., 500.)),
                    );
                    let pts = &preview.strokes[1].1;
                    assert!(pts.len() > 100 && pts.first() == pts.last());
                }
            }
        }
    }

    #[test]
    fn quality870_arc_joins_the_next_line_at_the_reviewed_endpoint() {
        let review = gcode_import::review_bytes(
            b"G0X20Y10\nG3X10Y19.991I-10F300\nG1X15\n",
            &profile(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let p = build_preview(
            &review,
            Rect::from_min_size(Pos2::ZERO, Vec2::new(500., 500.)),
        );
        for pair in p.strokes.windows(2) {
            assert_eq!(pair[0].1.last(), pair[1].1.first());
        }
    }

    #[test]
    fn preview_retains_lines_arcs_and_does_not_change_review_bytes() {
        let review = gcode_import::review_bytes(
            b"G0X20Y10\nM4S200\nG3I-10J0F300\n",
            &profile(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let bytes = Arc::clone(&review.bytes);
        let preview = build_preview(
            &review,
            Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0)),
        );
        assert_eq!(preview.strokes.len(), 2);
        assert!(preview.strokes[1].1.len() > 4);
        assert!(Arc::ptr_eq(&bytes, &review.bytes));
    }

    #[test]
    fn bounded_reader_reports_completion_and_honors_preexisting_cancellation() {
        let unique = format!(
            "sparkline-gcode-{}-{}.gcode",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        let source = b"G0X10Y10\nM4S200\nG1X20F300\n";
        std::fs::write(&path, source).unwrap();
        let progress = AtomicU64::new(0);
        let reviewed =
            read_and_review(&path, &profile(), None, &AtomicBool::new(false), &progress).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), source.len() as u64);
        assert_eq!(reviewed.source_sha256.len(), 64);
        assert_eq!(
            read_and_review(&path, &profile(), None, &AtomicBool::new(true), &progress)
                .unwrap_err(),
            "Cancelled"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn quality873_slow_picker_retains_review_but_run_needs_a_fresh_matching_observation() {
        use std::time::{Duration, Instant};
        let ctx = egui::Context::default();
        let mut app = super::super::Studio::initialize(&ctx, false, None);
        app.connect_simulator(&ctx).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while app.capture_daily_position().is_err() {
            assert!(Instant::now() < deadline);
            app.poll_machine(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let path = std::env::temp_dir().join(format!(
            "sparkline-picker-{}-{}.nc",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, b"G0X10Y10\nG1X11F240\n").unwrap();
        app.pick_gcode_for_review(|| {
            std::thread::sleep(Duration::from_millis(2100));
            Some(path.clone())
        });
        let mut editor = app.gcode_editor.take().unwrap();
        let capture = editor.capture.clone().expect("verified before picker");
        assert!(!app.external_capture_current(&capture));
        let deadline = Instant::now() + Duration::from_secs(6);
        while editor.job.is_some() || !app.external_capture_current(&capture) {
            assert!(Instant::now() < deadline);
            editor.poll();
            app.poll_machine(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        std::fs::remove_file(path).unwrap();
        assert_eq!(
            editor.review.as_ref().unwrap().start_mm(),
            Some(capture.admission.position_mm())
        );
    }

    #[test]
    fn opening_failure_has_bilingual_recovery_without_editor_or_document_mutation() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "The G-code program could not be opened",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile aprire il programma G-code",
            ),
        ] {
            let context = egui::Context::default();
            let mut studio = super::super::Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            let before = studio.doc.clone();

            assert!(!studio.adopt_gcode_editor_result(Err(
                "Could not inspect G-code file: private-user-file.gcode".into()
            )));

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.gcode_editor.is_none());
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn review_localizes_machine_limits_without_guessing_other_errors() {
        assert_eq!(
            review_error_key("Processing geometry exceeds nominal device dimensions"),
            Some("gcode_review.nominal_bounds")
        );
        assert_eq!(
            review_error_key("Line 42: Motion exceeds the device workspace"),
            Some("gcode_review.outside_workspace")
        );
        assert_eq!(
            review_error_key("Other: Motion exceeds the device workspace"),
            None
        );
    }

    #[test]
    fn unknown_inline_failure_renders_bilingual_summary_and_exact_details() {
        let detail = "Parser line 42: unsupported private-user-token";
        assert!(review_error_key(detail).is_none());
        assert_eq!(
            review_error_key("G-code review worker stopped unexpectedly"),
            Some("gcode_review.worker_stopped")
        );
        use super::super::localization::UiLocale::{English, Italian};
        for (locale, detail, expected) in [
            (English, detail, "The G-code program could not be reviewed"),
            (
                Italian,
                detail,
                "Impossibile verificare il programma G-code",
            ),
            (
                English,
                "Line 42: Motion exceeds the device workspace",
                "Line 42 — A movement goes outside the machine work area.",
            ),
            (
                Italian,
                "Line 42: Motion exceeds the device workspace",
                "Riga 42 — Un movimento esce dall’area di lavoro della macchina.",
            ),
            (
                English,
                "Processing geometry exceeds nominal device dimensions",
                "The job exceeds the nominal machine dimensions.",
            ),
            (
                Italian,
                "Processing geometry exceeds nominal device dimensions",
                "La lavorazione supera le dimensioni nominali della macchina.",
            ),
        ] {
            let context = egui::Context::default();
            context.enable_accesskit();
            context.memory_mut(|memory| memory.set_everything_is_visible(true));
            super::super::localization::set_locale(&context, locale);
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = context.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| show_review_error(ui, detail));
                    },
                );
                labels = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape {
                            Some(text.galley.text().to_owned())
                        } else {
                            None
                        }
                    })
                    .collect();
            }
            assert!(labels.iter().any(|label| label == expected), "{labels:?}");
            assert!(labels.iter().any(|label| label == detail), "{labels:?}");
        }
    }
    #[test]
    fn failure_only_review_is_compact_and_keeps_the_full_diagnostic() {
        use egui::accesskit::Role;

        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            super::super::localization::set_locale(&ctx, locale);
            let detail = "exact file diagnostic: invalid command at line 321";
            let mut editor = GcodeEditor {
                path: PathBuf::from("synthetic.gcode"),
                profile: profile(),
                capture: None,
                job: None,
                review: None,
                error: Some(detail.into()),
                preview: PreviewCache::default(),
            };
            for frame in 0..4 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        editor.show(ctx, false);
                    },
                );
                if frame == 3 {
                    let nodes: std::collections::HashMap<_, _> = output
                        .platform_output
                        .accesskit_update
                        .unwrap()
                        .nodes
                        .into_iter()
                        .collect();
                    let dialog = nodes
                        .values()
                        .find(|node| node.role() == Role::Dialog)
                        .unwrap();
                    assert_eq!(
                        dialog.label(),
                        Some(tr(&ctx, "gcode_review.title").as_str())
                    );
                    let cancel = tr(&ctx, "settings_cancel");
                    assert!(dialog
                        .children()
                        .iter()
                        .any(|id| nodes[id].label() == Some(cancel.as_str())));
                }
            }
            let rect = ctx
                .data(|d| d.get_temp::<Rect>(egui::Id::new("gcode-review-bounds")))
                .unwrap();
            assert!(rect.width() < 500., "{rect:?}");
            assert_eq!(editor.error.as_deref(), Some(detail));
            assert!(editor.review.is_none() && editor.job.is_none());
        }
    }

    #[test]
    fn review_layout_only_uses_the_wide_shell_for_a_successful_review() {
        let viewport = Vec2::new(1_710.0, 1_017.0);
        let (failure_width, failure_height) = review_layout(viewport, false);
        let (review_width, review_height) = review_layout(viewport, true);
        assert_eq!(failure_width, 460.0);
        assert_eq!(review_width, 1_050.0);
        assert_eq!(failure_height, review_height);
    }
}
