//! Live window: the running job on its finalized plan. Read-only except for
//! the Pause/Resume/Stop buttons, which use the ordinary runtime commands.
use super::live_job::{LiveJob, Phase};
use super::{
    form_controls, localization, preview_canvas, preview_refinement, preview_workers, Studio, BLUE,
    ORANGE,
};
use crate::machine::RuntimeState;
use crate::preview;
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PANEL_WIDTH: f32 = 268.;
const SIDE_FROM: f32 = 640.;
const DONE: Color32 = Color32::from_rgb(70, 160, 95);
const HEAD: Color32 = Color32::from_rgb(226, 75, 74);

/// Per-layer facts read once from the plan.
struct LayerFacts {
    plan: String,
    spans: Arc<Vec<(usize, usize, u64)>>,
    /// Layer, last motion end, highest local pass.
    layers: Vec<(u64, usize, u32)>,
}

#[derive(Default)]
pub(super) struct LiveView {
    refiner: preview_refinement::Refiner,
    progress: preview_workers::ProgressLayer,
    summary: preview_workers::Latest<String, preview::inspect::Summary>,
    facts: Option<LayerFacts>,
    refined: Option<(preview_refinement::Key, egui::TextureHandle)>,
    camera: Option<(f32, Vec2)>,
    follow: bool,
    /// Estimated end as a unix minute with its local clock text.
    finish: Option<(u64, String)>,
}

impl LiveView {
    fn reset(&mut self) {
        self.refiner.cancel();
        *self = Self::default();
    }
}

#[derive(Default)]
struct Outcome {
    close: bool,
    hold: bool,
    resume: bool,
    stop: bool,
}

struct Input {
    now: Instant,
    state: Option<RuntimeState>,
    /// Head in plan millimetres, after applying the controller origin once.
    head_plan: Option<[f64; 2]>,
    /// Work position as the controller reports it.
    head_work: Option<[f64; 2]>,
    scroll: crate::preferences::ScrollNavigation,
    decimals: usize,
}

pub(super) fn duration_text(seconds: f64) -> String {
    let total = seconds.max(0.).round() as u64;
    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

/// Percentage and estimate appended to the one-line job status.
pub(super) fn status_suffix(ctx: &egui::Context, live: &LiveJob, now: Instant) -> Option<String> {
    let percent = (live.fraction()? * 100.).floor().clamp(0., 100.) as u32;
    Some(match live.remaining(now) {
        Some(left) => localization::text_with(
            ctx,
            "live.status_time",
            &[
                ("percent", percent.to_string()),
                ("remaining", duration_text(left)),
            ],
        ),
        None => format!("{percent}%"),
    })
}

fn phase_key(live: &LiveJob) -> &'static str {
    match live.phase {
        Phase::Checking => "machine.lifecycle.observing",
        Phase::Running if live.lines[1] > 0 && live.lines[0] == live.lines[1] => {
            "machine.job_waiting_final"
        }
        Phase::Running => "machine.lifecycle.running",
        Phase::Paused => "live.phase.paused",
        Phase::Finished => "machine.job_completed",
        Phase::Interrupted => "live.phase.interrupted",
    }
}

impl Studio {
    pub(super) fn job_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Some(live) = self.machine_ui.live_job.as_ref() else {
            return;
        };
        let paused = live.phase == Phase::Paused;
        let progress = status_suffix(&ctx, live, Instant::now()).unwrap_or_default();
        let title = localization::text(&ctx, phase_key(live));
        ui.horizontal_wrapped(|ui| {
            if ui.button(localization::text(&ctx, "live.button")).clicked() {
                self.open_live();
            }
            let key = if paused {
                "machine.resume"
            } else {
                "machine.hold"
            };
            if ui.button(localization::text(&ctx, key)).clicked() {
                self.live_runtime_command(key);
            }
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(localization::text(&ctx, "machine.stop"))
                            .color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(175, 50, 40)),
                )
                .clicked()
            {
                self.live_runtime_command("machine.stop");
            }
            ui.strong(title);
            if !progress.is_empty() {
                ui.label(progress);
            }
            if ui.available_width() > 270. {
                ui.small(localization::text(&ctx, "live.edit_hint"));
            }
        });
    }

    pub(super) fn live_button_shown(&self) -> bool {
        self.machine_ui.live_open
            || self
                .machine_ui
                .live_job
                .as_ref()
                .is_some_and(LiveJob::is_active)
    }

    pub(super) fn open_live(&mut self) {
        if self.machine_ui.live_job.is_some() {
            self.machine_ui.live_open = true;
        }
    }

    /// Diagnostic sample: the Live window on the current document's plan, as
    /// if `fraction` of its program lines were acknowledged. No machine is
    /// involved and nothing is sent; the sample ignores later observations.
    pub(super) fn show_live_sample(&mut self, fraction: f64) -> Result<(), &'static str> {
        use crate::machine::{LineMap, OriginCorner, ProgramSource, Progress};
        use crate::processing::{coordinate_policy::CoordinatePolicy, MachineExportProfile};
        if self
            .machine_ui
            .live_job
            .as_ref()
            .is_some_and(|live| live.is_active() && !live.frozen)
        {
            return Err("A real job is running");
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let result = preview::calculate(self.doc.clone(), Arc::new(Default::default()))
            .map_err(|_| "The document has no plan to show")?;
        let profile = MachineExportProfile {
            air: Default::default(),
            origin: OriginCorner::LowerLeft,
            policy: CoordinatePolicy::DeclaredBounds,
            s_max: 1000,
            workspace_mm: [result.plan.page[0].max(400.), result.plan.page[1].max(400.)],
        };
        let bound = result
            .plan
            .export_for_machine(&profile, &cancel)
            .map_err(|_| "The sample program could not be made")?;
        let program = ProgramSource::admit(bound.bytes.clone(), &cancel)
            .map_err(|_| "The sample program was refused")?;
        let total = program.metadata().line_count as usize;
        let map = LineMap::build(&program, result.plan.count, &cancel)
            .ok()
            .flatten();
        let plan_id = result.plan.id.clone();
        let now = Instant::now();
        let started = now.checked_sub(Duration::from_secs(95)).unwrap_or(now);
        let mut live = LiveJob::new(result, map, started);
        live.observe(
            now,
            RuntimeState::Running,
            Some(&plan_id),
            &Progress {
                total_lines: total,
                fully_written_lines: total,
                acknowledged_lines: (total as f64 * fraction.clamp(0., 1.)) as usize,
                reserved_rx_bytes: 0,
            },
        );
        live.frozen = true;
        self.machine_ui.live_job = Some(live);
        self.machine_ui.live_view = Default::default();
        self.machine_ui.live_open = true;
        Ok(())
    }

    fn close_live(&mut self) {
        self.machine_ui.live_open = false;
        self.machine_ui.live_view.reset();
    }

    pub(super) fn live_window(&mut self, ctx: &egui::Context) {
        if !self.machine_ui.live_open {
            return;
        }
        if self.machine_ui.live_job.is_none() {
            self.close_live();
            return;
        }
        let (state, reported) = self.live_runtime_view();
        let head_work = reported.filter(|_| self.running_design_job());
        let input = Input {
            now: Instant::now(),
            state,
            head_plan: head_work.and_then(|_| self.daily_observed_position()),
            head_work,
            scroll: self.preferences.display.scroll_navigation,
            decimals: super::ui::decimal_places(ctx),
        };
        let screen = ctx.screen_rect();
        let size = Vec2::new(
            (screen.width() - 64.).clamp(420., 1000.),
            (screen.height() - 64.).clamp(340., 680.),
        );
        let title = localization::text(ctx, "live.title");
        let mut view = std::mem::take(&mut self.machine_ui.live_view);
        let live = self.machine_ui.live_job.as_ref().expect("checked above");
        let response = form_controls::named_modal(
            ctx,
            egui::Modal::new(egui::Id::new("live-view")),
            &title,
            |ui| {
                ui.set_min_size(size);
                ui.set_max_size(size);
                contents(ui, &title, live, &mut view, &input)
            },
        );
        let active = live.is_active();
        self.machine_ui.live_view = view;
        let dismissed = response.should_close();
        let outcome = response.inner;
        if outcome.hold {
            self.live_runtime_command("machine.hold");
        } else if outcome.resume {
            self.live_runtime_command("machine.resume");
        } else if outcome.stop {
            self.live_runtime_command("machine.stop");
        }
        if outcome.close || dismissed {
            self.close_live();
        } else if active {
            // Time and the head keep moving between runtime events.
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

fn contents(
    ui: &mut egui::Ui,
    title: &str,
    live: &LiveJob,
    view: &mut LiveView,
    input: &Input,
) -> Outcome {
    let ctx = ui.ctx().clone();
    let mut outcome = Outcome::default();
    let full = ui.max_rect();
    ui.horizontal(|ui| {
        ui.heading(title);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut text = localization::text(&ctx, phase_key(live));
            if let Some(fraction) = live.fraction() {
                text.push_str(&format!(" · {}%", (fraction * 100.).floor() as u32));
            }
            ui.label(text);
        });
    });
    ui.add_space(4.);
    ui.add(
        egui::ProgressBar::new(live.fraction().unwrap_or(0.) as f32)
            .desired_width(ui.available_width())
            .desired_height(4.),
    );
    ui.add_space(6.);
    let footer_height = 44.;
    let body = Rect::from_min_max(
        egui::pos2(full.left(), ui.cursor().top()),
        egui::pos2(full.right(), full.bottom() - footer_height),
    );
    let side = body.width() >= SIDE_FROM;
    let (drawing, panel) = if side {
        (
            Rect::from_min_max(
                body.min,
                egui::pos2(body.right() - PANEL_WIDTH - 12., body.bottom()),
            ),
            Rect::from_min_max(egui::pos2(body.right() - PANEL_WIDTH, body.top()), body.max),
        )
    } else {
        let split = body.top() + body.height() * 0.5;
        (
            Rect::from_min_max(body.min, egui::pos2(body.right(), split - 6.)),
            Rect::from_min_max(egui::pos2(body.left(), split), body.max),
        )
    };
    let caption = 22.;
    let canvas = Rect::from_min_max(
        drawing.min,
        egui::pos2(drawing.right(), drawing.bottom() - caption),
    );
    draw(ui, canvas, live, view, input);
    let mut under = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("live-caption")
            .max_rect(Rect::from_min_max(
                egui::pos2(drawing.left(), canvas.bottom() + 2.),
                drawing.max,
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let head = input.head_work.map_or_else(
        || localization::text(&ctx, "live.head_unknown"),
        |[x, y]| {
            localization::text_with(
                &ctx,
                "live.head",
                &[
                    ("x", format!("{x:.*}", input.decimals)),
                    ("y", format!("{y:.*}", input.decimals)),
                ],
            )
        },
    );
    under.label(egui::RichText::new(head).small());
    under.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add_enabled(
            input.head_plan.is_some(),
            egui::Checkbox::new(&mut view.follow, localization::text(&ctx, "live.follow")),
        );
    });
    let mut panel_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("live-panel")
            .max_rect(panel)
            .layout(Layout::top_down(Align::Min)),
    );
    panel_ui.set_clip_rect(panel.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical()
        .id_salt("live-panel-scroll")
        .auto_shrink([false, false])
        .show(&mut panel_ui, |ui| statistics(ui, live, view, input));
    let footer = Rect::from_min_max(
        egui::pos2(full.left(), full.bottom() - footer_height + 8.),
        full.max,
    );
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("live-footer")
            .max_rect(footer)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let running = input.state == Some(RuntimeState::Running) && live.is_active();
    let holding = input.state == Some(RuntimeState::Holding) && live.is_active();
    let pause = row.add_enabled(
        running || holding,
        egui::Button::new(localization::text(
            &ctx,
            if holding {
                "machine.resume"
            } else {
                "machine.hold"
            },
        ))
        .min_size(Vec2::new(100., 32.)),
    );
    if pause.clicked() {
        outcome.hold = running;
        outcome.resume = holding;
    }
    let stop = row.add_enabled(
        live.is_active()
            && matches!(
                input.state,
                Some(
                    RuntimeState::Starting
                        | RuntimeState::Observing
                        | RuntimeState::Running
                        | RuntimeState::Holding
                )
            ),
        egui::Button::new(
            egui::RichText::new(localization::text(&ctx, "machine.stop")).color(Color32::WHITE),
        )
        .fill(Color32::from_rgb(175, 50, 40))
        .min_size(Vec2::new(100., 32.)),
    );
    outcome.stop = stop.clicked();
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        outcome.close = ui
            .add(
                egui::Button::new(
                    egui::RichText::new(localization::text(
                        &ctx,
                        if live.is_active() {
                            "live.back"
                        } else {
                            "close"
                        },
                    ))
                    .color(Color32::WHITE),
                )
                .fill(BLUE)
                .min_size(Vec2::new(100., 32.)),
            )
            .clicked();
    });
    ui.allocate_rect(full, Sense::hover());
    outcome
}

fn facts<'a>(view: &'a mut LiveView, live: &LiveJob) -> &'a LayerFacts {
    let plan = &live.result.plan;
    if view
        .facts
        .as_ref()
        .is_none_or(|facts| facts.plan != plan.id)
    {
        let mut layers: Vec<(u64, usize, u32)> = Vec::new();
        for span in &plan.provenance {
            match layers.iter_mut().find(|layer| layer.0 == span.layer_id) {
                Some(layer) => {
                    layer.1 = layer.1.max(span.end_motion);
                    layer.2 = layer.2.max(span.local_pass);
                }
                None => layers.push((span.layer_id, span.end_motion, span.local_pass)),
            }
        }
        view.facts = Some(LayerFacts {
            plan: plan.id.clone(),
            spans: Arc::new(preview::inspect::layer_spans(plan)),
            layers,
        });
    }
    view.facts.as_ref().expect("just filled")
}

fn draw(ui: &mut egui::Ui, viewport: Rect, live: &LiveJob, view: &mut LiveView, input: &Input) {
    let ctx = ui.ctx().clone();
    let plan = Arc::clone(&live.result.plan);
    let spans = Arc::clone(&facts(view, live).spans);
    let response = ui.interact(
        viewport,
        ui.id().with("live-canvas"),
        Sense::click_and_drag(),
    );
    let [left, bottom, right, top] = plan.display_bounds;
    let framed = if plan.is_placed() {
        [left, bottom, right, top]
    } else {
        [
            left.min(0.),
            bottom.min(0.),
            right.max(plan.page[0]),
            top.max(plan.page[1]),
        ]
    };
    let framed_size = Vec2::new(
        (framed[2] - framed[0]).max(1e-3) as f32,
        (framed[3] - framed[1]).max(1e-3) as f32,
    );
    let room = (viewport.size() - Vec2::new(24., 56.)).max(Vec2::splat(1.));
    let base_scale = (room.x / framed_size.x).min(room.y / framed_size.y);
    let mut camera = view.camera.unwrap_or((1., Vec2::ZERO));
    if response.hovered() {
        if let Some(pointer) = ctx
            .pointer_hover_pos()
            .filter(|p| ctx.layer_id_at(*p) == Some(ui.layer_id()))
        {
            let mut shifted = (
                camera.0,
                camera.1 + viewport.center().to_vec2() - viewport.min.to_vec2(),
            );
            let events = ctx.input(|i| i.events.clone());
            if super::navigation::navigate(
                &events,
                input.scroll,
                pointer,
                viewport,
                &mut shifted,
                [1., 20.],
            ) {
                camera = (
                    shifted.0,
                    shifted.1 - viewport.center().to_vec2() + viewport.min.to_vec2(),
                );
                view.follow = false;
            }
        }
    }
    if response.dragged() {
        camera.1 += response.drag_delta();
        view.follow = false;
    }
    if response.double_clicked() {
        camera = (1., Vec2::ZERO);
    }
    let center_mm = [(framed[0] + framed[2]) / 2., (framed[1] + framed[3]) / 2.];
    let scale = f64::from(base_scale * camera.0).max(1e-6);
    let head = input.head_plan;
    if let (true, Some(head)) = (view.follow, head) {
        camera.1 = Vec2::new(
            -((head[0] - center_mm[0]) * scale) as f32,
            ((head[1] - center_mm[1]) * scale) as f32,
        );
    } else if camera.0 <= 1. {
        camera.1 = Vec2::ZERO;
    }
    view.camera = Some(camera);
    let map = preview_canvas::Map {
        center_mm,
        origin: viewport.center() + camera.1,
        scale,
    };
    let painter = ui.painter().with_clip_rect(viewport);
    let background = preview::display_rgb(preview::DISPLAY_BACKGROUND, false);
    painter.rect_filled(
        viewport,
        0.,
        Color32::from_rgb(background[0], background[1], background[2]),
    );
    let layers = preview_canvas::layers(&ctx, &live.result.legend);
    let pixel_size = viewport.size() * ctx.pixels_per_point();
    // At fit scale the whole plan already fits the texture. Translate both
    // display layers together instead of restarting workers on every report.
    let mut raster_map = map;
    let mut raster_rect = viewport;
    if camera.0 <= 1. {
        raster_map.origin = viewport.center();
        raster_rect = viewport.translate(camera.1);
    }
    let corner = raster_map.millimetres(viewport.left_top());
    let opposite = raster_map.millimetres(viewport.right_bottom());
    let known = live.map.is_some();
    // What is still to do is dimmed only when real progress is known.
    let tint = if known && live.phase != Phase::Finished {
        Color32::from_white_alpha(52)
    } else {
        Color32::WHITE
    };
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.));
    if let Some(mut detail) = preview::detail::View::bounded(
        [corner[0], opposite[1], opposite[0], corner[1]],
        [pixel_size.x.ceil() as u32, pixel_size.y.ceil() as u32],
        1.1 * ctx.pixels_per_point(),
        false,
        false,
        false,
    ) {
        detail.layers = preview::detail::Layers {
            spans,
            colors: layers.iter().map(|layer| (layer.id, layer.color)).collect(),
            hidden: Vec::new(),
        };
        let key = preview_refinement::Key {
            plan: plan.id.clone(),
            view: detail.clone(),
        };
        if let Some(frame) =
            view.refiner
                .update_with_retained(Arc::clone(&plan), detail.clone(), &ctx, 0)
        {
            let texture = ctx.load_texture(
                "live-viewport",
                egui::ColorImage::from_rgba_unmultiplied(
                    [
                        frame.key.view.size[0] as usize,
                        frame.key.view.size[1] as usize,
                    ],
                    &frame.pixels,
                ),
                egui::TextureOptions::LINEAR,
            );
            view.refined = Some((frame.key, texture));
        }
        match view.refined.as_ref().filter(|(held, _)| *held == key) {
            Some((_, texture)) => {
                painter.image(texture.id(), raster_rect, uv, tint);
                if known && live.done > 0 && live.phase != Phase::Finished {
                    let progress = preview_workers::ProgressKey {
                        plan: plan.id.clone(),
                        view: detail,
                    };
                    if let Some(done) = view.progress.update(&plan, progress, live.done, &ctx) {
                        painter.image(done.id(), raster_rect, uv, Color32::WHITE);
                    }
                }
            }
            None => {
                painter.text(
                    viewport.center(),
                    egui::Align2::CENTER_CENTER,
                    localization::text(&ctx, "live.drawing_pending"),
                    egui::TextStyle::Small.resolve(ui.style()),
                    Color32::from_gray(150),
                );
            }
        }
    }
    let state = preview_canvas::DisplayState {
        show_travel: false,
        shade_power: false,
        ..Default::default()
    };
    preview_canvas::sheet_and_scale(ui, viewport, map, &plan, &state);
    if let Some(head) = head {
        let at = map.screen(head);
        let stroke = Stroke::new(1.6, HEAD);
        painter.circle_stroke(at, 7., stroke);
        painter.line_segment([at - Vec2::new(13., 0.), at + Vec2::new(13., 0.)], stroke);
        painter.line_segment([at - Vec2::new(0., 13.), at + Vec2::new(0., 13.)], stroke);
    }
    #[cfg(test)]
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("live-canvas-rect"), viewport));
}

fn tile(ui: &mut egui::Ui, label: String, value: String) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.;
        ui.label(egui::RichText::new(label).small().weak());
        ui.label(super::typography::emphasis(ui, value));
    });
}

/// Local clock text of an estimated end; recomputed when its minute changes.
fn finish_text(view: &mut LiveView, seconds_left: f64) -> Option<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let end_ms = now.as_millis() as u64 + (seconds_left.max(0.) * 1000.) as u64;
    let minute = end_ms / 60_000;
    if view.finish.as_ref().is_none_or(|(held, _)| *held != minute) {
        let calendar = crate::box_history::calendar_minutes(&[end_ms]);
        let fields = calendar.first()?;
        let mut text = format!("{:02}:{:02}", fields.fields[3], fields.fields[4]);
        if !fields.local {
            text.push_str(" UTC");
        }
        view.finish = Some((minute, text));
    }
    view.finish.as_ref().map(|(_, text)| text.clone())
}

fn metres(done_mm: f64, total_mm: f64) -> String {
    format!("{:.2} / {:.2} m", done_mm / 1000., total_mm / 1000.)
}

fn statistics(ui: &mut egui::Ui, live: &LiveJob, view: &mut LiveView, input: &Input) {
    let ctx = ui.ctx().clone();
    let tr = |key: &str| localization::text(&ctx, key);
    let plan = Arc::clone(&live.result.plan);
    let dash = || "—".to_owned();
    let remaining = live.remaining(input.now);
    let finish = remaining.and_then(|left| finish_text(view, left));
    let current = (live.is_active() && live.map.is_some())
        .then(|| {
            plan.motion(live.done.min(plan.count.saturating_sub(1)))
                .ok()
        })
        .flatten();
    let speed = current.map_or_else(dash, |motion| {
        if motion.kind == 0 {
            tr("live.rapid")
        } else {
            format!("{:.0} mm/min", f64::from(motion.feed) / 1000.)
        }
    });
    let power = current.map_or_else(dash, |motion| {
        format!("{:.1}%", f64::from(motion.power) / 10.)
    });
    let tiles = [
        (
            tr("live.elapsed"),
            duration_text(live.elapsed(input.now).as_secs_f64()),
        ),
        (
            tr("live.remaining"),
            remaining.map_or_else(dash, duration_text),
        ),
        (tr("live.finish_at"), finish.unwrap_or_else(dash)),
        (
            tr("live.paused"),
            duration_text(live.paused(input.now).as_secs_f64()),
        ),
        (tr("live.speed"), speed),
        (tr("live.power"), power),
        (
            tr("live.engraved"),
            if live.map.is_some() {
                metres(live.tally.powered_mm, plan.powered_length_mm)
            } else {
                dash()
            },
        ),
        (
            tr("live.travel"),
            if live.map.is_some() {
                metres(live.tally.travel_mm, plan.travel_length_mm)
            } else {
                dash()
            },
        ),
    ];
    egui::Grid::new("live-tiles")
        .num_columns(2)
        .min_col_width((ui.available_width() - 12.) / 2.)
        .spacing([12., 8.])
        .show(ui, |ui| {
            for (index, (label, value)) in tiles.into_iter().enumerate() {
                tile(ui, label, value);
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    ui.add_space(10.);
    form_controls::section(ui, "live.layers");
    let summary = {
        let (plan, spans) = (Arc::clone(&plan), Arc::clone(&facts(view, live).spans));
        view.summary
            .ask(plan.id.clone(), &ctx, move |cancel| {
                preview::inspect::summarize(&plan, &spans, cancel)
            })
            .cloned()
    };
    let known = live.map.is_some();
    let facts = facts(view, live);
    let now_layer = (known && live.is_active())
        .then(|| preview::inspect::layer_at(&facts.spans, live.done))
        .flatten();
    let now_pass = now_layer.and_then(|_| {
        let at = plan
            .provenance
            .partition_point(|span| span.end_motion <= live.done);
        plan.provenance.get(at).map(|span| span.local_pass)
    });
    for layer in preview_canvas::layers(&ctx, &live.result.legend) {
        let Some(&(_, last, passes)) = facts.layers.iter().find(|entry| entry.0 == layer.id) else {
            continue;
        };
        let finished = known && (live.phase == Phase::Finished || live.done >= last);
        let active = now_layer == Some(layer.id) && !finished;
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.), Sense::hover());
            let color = Color32::from_rgb(layer.color[0], layer.color[1], layer.color[2]);
            ui.painter().rect_filled(dot.shrink(1.), 2., color);
            let mut name = layer.name.clone();
            if let (true, Some(pass)) = (active && passes > 1, now_pass) {
                name.push_str(" · ");
                name.push_str(&localization::text_with(
                    &ctx,
                    "live.pass",
                    &[("pass", pass.to_string()), ("total", passes.to_string())],
                ));
            }
            let text = if active {
                super::typography::emphasis(ui, name)
            } else {
                egui::RichText::new(name)
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (mark, _) = ui.allocate_exact_size(Vec2::splat(12.), Sense::hover());
                if finished {
                    ui.painter().circle_filled(mark.center(), 4.5, DONE);
                } else if active {
                    ui.painter().circle_filled(mark.center(), 4.5, ORANGE);
                } else {
                    ui.painter().circle_stroke(
                        mark.center(),
                        4.,
                        Stroke::new(1., ui.visuals().weak_text_color()),
                    );
                }
                let seconds = summary.as_ref().and_then(|summary| {
                    summary
                        .layers
                        .iter()
                        .find(|total| total.layer == layer.id)
                        .map(|total| total.seconds)
                });
                ui.label(
                    egui::RichText::new(seconds.map_or_else(dash, duration_text))
                        .small()
                        .weak(),
                );
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(text).truncate());
                });
            });
        });
    }
    ui.add_space(8.);
    ui.label(
        egui::RichText::new(localization::text_with(
            &ctx,
            "machine.progress_acknowledged",
            &[
                ("acknowledged", live.lines[0].to_string()),
                ("total", live.lines[1].to_string()),
            ],
        ))
        .small(),
    );
    form_controls::note(
        ui,
        tr(if known {
            "live.trail_note"
        } else {
            "live.no_table"
        }),
    );
    if live.tally_pending() {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;
    use crate::machine::{LineMap, OriginCorner, ProgramSource, Progress};
    use crate::processing::{coordinate_policy::CoordinatePolicy, MachineExportProfile};
    use std::sync::atomic::AtomicBool;

    /// A studio with a job half acknowledged and its Live window open.
    fn running(ctx: &egui::Context) -> Studio {
        let cancel = AtomicBool::new(false);
        let mut app = Studio::initialize(ctx, false, None);
        app.doc
            .add("Square", Geometry::Rectangle, [10., 10.], [20., 20.]);
        app.doc
            .add("Round", Geometry::Ellipse, [50., 40.], [16., 12.]);
        let result = preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
        let profile = MachineExportProfile {
            air: Default::default(),
            origin: OriginCorner::LowerLeft,
            policy: CoordinatePolicy::DeclaredBounds,
            s_max: 1000,
            workspace_mm: [400., 400.],
        };
        let bound = result.plan.export_for_machine(&profile, &cancel).unwrap();
        let program = ProgramSource::admit(bound.bytes.clone(), &cancel).unwrap();
        let total = program.metadata().line_count as usize;
        let map = LineMap::build(&program, result.plan.count, &cancel).unwrap();
        assert!(map.is_some());
        let plan_id = result.plan.id.clone();
        let start = Instant::now();
        let mut live = LiveJob::new(result, map, start);
        live.observe(
            start + Duration::from_secs(30),
            RuntimeState::Running,
            Some(&plan_id),
            &Progress {
                total_lines: total,
                fully_written_lines: total / 2,
                acknowledged_lines: total / 2,
                reserved_rx_bytes: 0,
            },
        );
        assert!(live.done > 0 && live.done < live.result.plan.count);
        app.machine_ui.live_job = Some(live);
        app.open_live();
        app
    }

    fn frame(app: &mut Studio, ctx: &egui::Context, size: Vec2, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| app.live_window(ctx),
        );
    }

    #[test]
    fn follow_centers_reported_head_even_at_fit_scale() {
        let ctx = egui::Context::default();
        let app = running(&ctx);
        let mut view = LiveView {
            follow: true,
            ..Default::default()
        };
        let live = app.machine_ui.live_job.as_ref().unwrap();
        let input = Input {
            now: Instant::now(),
            state: Some(RuntimeState::Running),
            head_work: Some([10., 10.]),
            head_plan: Some([10., 10.]),
            scroll: app.preferences.display.scroll_navigation,
            decimals: 2,
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw(
                    ui,
                    Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.)),
                    live,
                    &mut view,
                    &input,
                );
            });
        });
        let (zoom, translation) = view.camera.unwrap();
        assert_eq!(zoom, 1.);
        assert_ne!(translation, Vec2::ZERO);
    }

    #[test]
    fn live_window_draws_inside_the_screen_at_wide_and_narrow_sizes() {
        for size in [Vec2::new(1280., 800.), Vec2::new(560., 480.)] {
            let ctx = egui::Context::default();
            let mut app = running(&ctx);
            for _ in 0..4 {
                frame(&mut app, &ctx, size, Vec::new());
            }
            assert!(app.machine_ui.live_open);
            let canvas = ctx
                .data(|data| data.get_temp::<Rect>(egui::Id::new("live-canvas-rect")))
                .expect("canvas drawn");
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            assert!(screen.contains_rect(canvas), "{size:?}: {canvas:?}");
            assert!(canvas.width() > 150. && canvas.height() > 80., "{canvas:?}");
        }
    }

    #[test]
    fn the_status_line_reports_percent_and_keeps_the_job_when_live_closes() {
        let ctx = egui::Context::default();
        let mut app = running(&ctx);
        let live = app.machine_ui.live_job.as_ref().unwrap();
        let suffix = status_suffix(&ctx, live, Instant::now()).unwrap();
        assert!(suffix.contains('%'), "{suffix}");
        assert!(app.live_button_shown());
        let size = Vec2::new(1000., 700.);
        frame(&mut app, &ctx, size, Vec::new());
        frame(
            &mut app,
            &ctx,
            size,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!app.machine_ui.live_open);
        // Closing the window never touches the job record.
        assert!(app.machine_ui.live_job.as_ref().unwrap().is_active());
        assert!(app.live_button_shown());
    }

    #[test]
    fn durations_switch_to_hours_only_when_needed() {
        assert_eq!(duration_text(0.), "0:00");
        assert_eq!(duration_text(59.6), "1:00");
        assert_eq!(duration_text(3599.), "59:59");
        assert_eq!(duration_text(3600.), "1:00:00");
        assert_eq!(duration_text(7325.), "2:02:05");
        assert_eq!(duration_text(-4.), "0:00");
    }
}
