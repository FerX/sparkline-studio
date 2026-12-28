use super::localization::{text as tr, text_with};
use super::preview_canvas::{self, DisplayState as PreviewDisplayState};
use super::*;
const PREVIEW_ID: &str = "sparkline-native-preview";
const SPEEDS: [f64; 9] = [0.25, 0.5, 1., 2., 5., 10., 25., 50., 100.];

#[derive(Clone, Debug, Default)]
pub(super) struct PreviewLifecycle {
    pub(super) declared_frames: u64,
    pub(super) child_frames: u64,
    pub(super) native_close_requests: u64,
    pub(super) escape_close_requests: u64,
    pub(super) close_button_requests: u64,
    pub(super) embedded_close_requests: u64,
    pub(super) last_viewport_class: Option<&'static str>,
    pub(super) currently_declared: bool,
    pub(super) last_open_transition: Option<u64>,
    pub(super) last_closed_transition: Option<u64>,
    transition_sequence: u64,
}

impl PreviewLifecycle {
    fn declared(&mut self) {
        self.declared_frames = self.declared_frames.saturating_add(1);
        if !self.currently_declared {
            self.transition_sequence = self.transition_sequence.saturating_add(1);
            self.last_open_transition = Some(self.transition_sequence);
        }
        self.currently_declared = true;
    }

    fn child_frame(&mut self, class: &egui::ViewportClass) {
        self.child_frames = self.child_frames.saturating_add(1);
        self.last_viewport_class = Some(match class {
            egui::ViewportClass::Root => "Root",
            egui::ViewportClass::Deferred => "Deferred",
            egui::ViewportClass::Immediate => "Immediate",
            egui::ViewportClass::Embedded => "Embedded",
        });
    }

    fn closed(&mut self) {
        if self.currently_declared {
            self.transition_sequence = self.transition_sequence.saturating_add(1);
            self.last_closed_transition = Some(self.transition_sequence);
        }
        self.currently_declared = false;
    }

    pub(super) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "declared_frames": self.declared_frames,
            "child_frames": self.child_frames,
            "native_close_requests": self.native_close_requests,
            "escape_close_requests": self.escape_close_requests,
            "close_button_requests": self.close_button_requests,
            "embedded_close_requests": self.embedded_close_requests,
            "last_viewport_class": self.last_viewport_class,
            "currently_declared": self.currently_declared,
            "last_open_transition": self.last_open_transition,
            "last_closed_transition": self.last_closed_transition,
        })
    }
}

fn preview_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of(PREVIEW_ID)
}

pub(super) enum ExportOutcome {
    SavedPreview { plan_id: String },
    Staged(crate::plan_export::StagedPlanExport),
    Verified(crate::plan_export::VerifiedPlanExport),
}

pub(super) struct ExportJob {
    pub(super) rx: mpsc::Receiver<Result<ExportOutcome, String>>,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) struct ExportReviewDialog {
    checked: bool,
    pub(super) token: crate::plan_export::ExportReviewToken,
    pub(super) chat_owner: Option<(u64, u64)>,
}
#[derive(Clone)]
struct LayerSpans(String, Arc<Vec<(usize, usize, u64)>>);
#[derive(Clone)]
struct PreviewTextureCache {
    key: String,
    texture: egui::TextureHandle,
}
#[derive(Clone)]
struct RefinedTexture {
    key: super::preview_refinement::Key,
    texture: egui::TextureHandle,
    seconds: f64,
}
impl Studio {
    pub(super) fn close_preview(&mut self, ctx: &egui::Context) {
        self.preview_open = false;
        self.preview_playing = false;
        self.preview_clock = None;
        self.preview_refinement.cancel();
        self.preview_workers.clear();
        ctx.data_mut(|data| {
            data.remove::<RefinedTexture>(egui::Id::new("preview-refined-texture"));
        });
        self.preview_lifecycle.closed();
        ctx.send_viewport_cmd_to(preview_viewport_id(), egui::ViewportCommand::Close);
    }

    pub(super) fn preview_window(&mut self, ctx: &egui::Context) {
        if !self.preview_open {
            self.preview_lifecycle.closed();
            self.preview_refinement.cancel();
            ctx.data_mut(|data| {
                data.remove::<RefinedTexture>(egui::Id::new("preview-refined-texture"));
            });
            self.preview_playing = false;
            return;
        }
        let Some(result) = &self.preview else { return };
        self.preview_lifecycle.declared();
        let plan = Arc::clone(&result.plan);
        if self.preview_playing {
            let now = ctx.input(|i| i.time);
            let delta = self
                .preview_clock
                .map_or(0., |previous| (now - previous).max(0.));
            self.preview_clock = Some(now);
            self.preview_time = (self.preview_time + delta * self.preview_speed).min(plan.seconds);
            if self.preview_time >= plan.seconds {
                self.preview_playing = false;
            }
            ctx.request_repaint();
        } else {
            self.preview_clock = None;
        }
        let focus_requested = self.preview_focus_requested;
        self.preview_focus_requested = false;
        let export = ctx.show_viewport_immediate(
            preview_viewport_id(),
            egui::ViewportBuilder::default()
                .with_title(format!("SparkLine {}", tr(ctx, "preview")))
                .with_inner_size([1000., 750.])
                .with_min_inner_size([440., 420.])
                .with_resizable(true),
            |child, class| {
                self.preview_lifecycle.child_frame(&class);
                self.preview_milestone("child_callback_entry");
                self.capture_frames(child);
                self.observe_preview_automation(child);
                let close = child.input(|i| i.viewport().close_requested());
                let escape = child.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
                if close || escape {
                    if close {
                        self.preview_lifecycle.native_close_requests = self
                            .preview_lifecycle
                            .native_close_requests
                            .saturating_add(1);
                    }
                    if escape {
                        self.preview_lifecycle.escape_close_requests = self
                            .preview_lifecycle
                            .escape_close_requests
                            .saturating_add(1);
                    }
                    self.close_preview(child);
                    return false;
                }
                if focus_requested && class != egui::ViewportClass::Embedded {
                    child.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    child.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                if class == egui::ViewportClass::Embedded {
                    let (mut open, mut export) = (true, false);
                    egui::Window::new(tr(child, "preview"))
                        .fade_in(false)
                        .fade_out(false)
                        .open(&mut open)
                        .default_width(1000.)
                        .default_height(750.)
                        .frame(super::form_controls::dialog_frame(child))
                        .show(child, |ui| export = self.preview_contents(child, ui));
                    if !open {
                        self.preview_lifecycle.embedded_close_requests = self
                            .preview_lifecycle
                            .embedded_close_requests
                            .saturating_add(1);
                        self.close_preview(child);
                    }
                    export
                } else {
                    let mut export = false;
                    egui::CentralPanel::default()
                        .frame(super::form_controls::window_content_frame(child))
                        .show(child, |ui| export = self.preview_contents(child, ui));
                    export
                }
            },
        );
        if export {
            self.open_export_review();
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
        }
    }
    fn preview_contents(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) -> bool {
        let Some(result) = &self.preview else {
            ui.centered_and_justified(|ui| ui.label(tr(ctx, "preview_ui.empty")));
            return false;
        };
        let plan = Arc::clone(&result.plan);
        let state_id = egui::Id::new("preview-display-state");
        let mut state = ctx
            .data_mut(|d| d.get_temp::<PreviewDisplayState>(state_id))
            .unwrap_or_default();
        let offline = if let Some(profile) = self.active_machine_profile() {
            text_with(
                ctx,
                "preview_ui.offline_device",
                &[
                    ("name", profile.name),
                    ("maximum", profile.s_max.to_string()),
                ],
            )
        } else {
            tr(ctx, "preview_ui.offline_generic")
        };
        if let Some(error) = &self.preview_refinement.error {
            super::form_controls::error_details(ui, "preview_ui.refinement_unavailable", error);
        }
        state.follow(&plan.id);
        let spans_id = egui::Id::new("preview-layer-spans");
        let spans = ctx
            .data(|d| d.get_temp::<LayerSpans>(spans_id))
            .filter(|cached| cached.0 == plan.id)
            .unwrap_or_else(|| {
                let spans = LayerSpans(
                    plan.id.clone(),
                    Arc::new(preview::inspect::layer_spans(&plan)),
                );
                ctx.data_mut(|d| d.insert_temp(spans_id, spans.clone()));
                spans
            })
            .1;
        let summary = {
            let (plan, spans) = (Arc::clone(&plan), Arc::clone(&spans));
            self.preview_workers
                .summary
                .ask(plan.id.clone(), ctx, move |cancel| {
                    preview::inspect::summarize(&plan, &spans, cancel)
                })
                .cloned()
        };
        let layers = preview_canvas::layers(ctx, &result.legend);
        let playback_before = (self.preview_time, self.preview_playing, self.preview_speed);
        let wide = ui.available_width() >= preview_canvas::PANEL_FROM;
        let controls = preview_controls(
            ui,
            result,
            &mut state,
            PlaybackControls {
                time: &mut self.preview_time,
                playing: &mut self.preview_playing,
                speed: &mut self.preview_speed,
            },
            self.export_job.is_some(),
            (!wide).then_some(summary.as_ref()),
            &layers,
        );
        if ctx.will_discard() {
            (self.preview_time, self.preview_playing, self.preview_speed) = playback_before;
            return false;
        }
        if wide {
            // The panel stands above the footer, beside the drawing only.
            let above = Rect::from_min_max(
                ui.available_rect_before_wrap().min,
                egui::pos2(
                    ui.available_rect_before_wrap().right(),
                    controls.rect.top() - 8.,
                ),
            );
            let side = Rect::from_min_max(
                egui::pos2(above.right() - preview_canvas::PANEL_WIDTH, above.top()),
                above.max,
            );
            let mut panel = ui.new_child(egui::UiBuilder::new().max_rect(side));
            panel.set_clip_rect(side.intersect(ui.clip_rect()));
            preview_canvas::panel(
                &mut panel,
                preview_canvas::PanelInput {
                    plan: &plan,
                    layers: &layers,
                    summary: summary.as_ref(),
                    elapsed_ms: result.elapsed * 1000.,
                    offline: &offline,
                },
                &mut state,
            );
        }
        if controls.cancel {
            if let Some(job) = &self.export_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.preview_show_power = state.shade_power;
        let layer_color = match layers.as_slice() {
            [layer] if state.by_layer => Some(layer.color),
            _ if state.by_layer => Some([190; 3]),
            _ => None,
        };
        // The aggregate bitmap has no layer IDs. Never show a hidden layer
        // or imply that a power color belongs to one of several layers.
        let provisional = !state.hidden.is_empty() || (state.by_layer && layers.len() != 1);
        let selected = result
            .display
            .selected(state.shade_power, state.show_travel);
        let mode = format!(
            "{}-{}-{}-{}-{:?}",
            plan.id, state.shade_power, state.show_travel, state.invert, layer_color
        );
        let cache_id = egui::Id::new("preview-cpu-texture");
        let cached = ctx.data_mut(|d| d.get_temp::<PreviewTextureCache>(cache_id));
        let texture = if let Some(cache) = cached.filter(|cache| cache.key == mode) {
            cache.texture
        } else {
            let pixels = thumbnail_pixels(&selected, &plan.thumbnail, layer_color, state.invert);
            let texture = ctx.load_texture(
                mode.clone(),
                egui::ColorImage::from_rgba_unmultiplied([result.width, result.height], &pixels),
                egui::TextureOptions::LINEAR,
            );
            self.preview_milestone("base_texture_submitted");
            ctx.data_mut(|d| {
                d.insert_temp(
                    cache_id,
                    PreviewTextureCache {
                        key: mode,
                        texture: texture.clone(),
                    },
                )
            });
            texture
        };
        let bounds = result.display.bounds(state.show_travel);
        let crop = Vec2::new(
            (bounds[2] - bounds[0]).max(1) as f32,
            (bounds[3] - bounds[1]).max(1) as f32,
        );
        let available_rect = ui.available_rect_before_wrap();
        let panel_width = if wide {
            preview_canvas::PANEL_WIDTH + 8.
        } else {
            0.
        };
        let viewport = Rect::from_min_max(
            available_rect.min,
            egui::pos2(
                (available_rect.right() - panel_width).max(available_rect.left()),
                (controls.rect.top() - 8.).max(available_rect.top()),
            ),
        );
        let content = preview_content(result, bounds);
        // Fit shows the artwork together with its Page when coordinates agree.
        let framed = if plan.is_placed() {
            content
        } else {
            [
                content[0].min(0.),
                content[1].min(0.),
                content[2].max(plan.page[0]),
                content[3].max(plan.page[1]),
            ]
        };
        let framed_size = Vec2::new(
            (framed[2] - framed[0]).max(1e-3) as f32,
            (framed[3] - framed[1]).max(1e-3) as f32,
        );
        // Room above for the view buttons, or the review note, and below for the
        // scale bar.
        let reserved = if plan.contour_contact { 168. } else { 84. };
        let base_scale = preview_fit_scale(viewport.size() - Vec2::new(16., reserved), framed_size);
        let response = ui.interact(
            viewport,
            ui.id().with("preview-canvas"),
            Sense::click_and_drag(),
        );
        ui.expand_to_include_rect(available_rect);
        if response.hovered() {
            if let Some(pointer) = ctx
                .pointer_hover_pos()
                .filter(|p| ctx.layer_id_at(*p) == Some(ui.layer_id()))
            {
                // Preview pan is relative to the viewport center, unlike workspace offset.
                let mut camera = (
                    state.zoom,
                    state.pan + viewport.center().to_vec2() - viewport.min.to_vec2(),
                );
                let events = ctx.input(|i| i.events.clone());
                if super::navigation::navigate(
                    &events,
                    self.preferences.display.scroll_navigation,
                    pointer,
                    viewport,
                    &mut camera,
                    [0.1, 20.],
                ) {
                    state.fit = false;
                    state.zoom = camera.0;
                    state.pan = camera.1 - viewport.center().to_vec2() + viewport.min.to_vec2();
                }
            }
        }
        if response.dragged() {
            state.fit = false;
            state.pan += response.drag_delta();
        }
        let map = preview_canvas::Map {
            center_mm: [(framed[0] + framed[2]) / 2., (framed[1] + framed[3]) / 2.],
            origin: viewport.center() + state.pan,
            scale: f64::from(base_scale * state.zoom).max(1e-6),
        };
        let rect = Rect::from_min_max(
            map.screen([content[0], content[3]]),
            map.screen([content[2], content[1]]),
        );
        let uv = Rect::from_min_max(
            Pos2::new(
                bounds[0] as f32 / result.width as f32,
                bounds[1] as f32 / result.height as f32,
            ),
            Pos2::new(
                bounds[2] as f32 / result.width as f32,
                bounds[3] as f32 / result.height as f32,
            ),
        );
        debug_assert!(crop.x > 0. && crop.y > 0.);
        let background = preview::display_rgb(preview::DISPLAY_BACKGROUND, state.invert);
        ui.painter().with_clip_rect(viewport).rect_filled(
            viewport,
            0.,
            Color32::from_rgb(background[0], background[1], background[2]),
        );
        // While playback is inside the plan, what is still to do is dimmed.
        let running = self.preview_time > 0. && self.preview_time < plan.seconds;
        let tint = if running {
            Color32::from_white_alpha(52)
        } else {
            Color32::WHITE
        };
        let pixel_size = viewport.size() * ctx.pixels_per_point();
        let corner = map.millimetres(viewport.left_top());
        let opposite = map.millimetres(viewport.right_bottom());
        let mut refined_view = None;
        if let Some(mut view) = preview::detail::View::bounded(
            [corner[0], opposite[1], opposite[0], corner[1]],
            [pixel_size.x.ceil() as u32, pixel_size.y.ceil() as u32],
            1.1 * ctx.pixels_per_point(),
            state.shade_power,
            state.show_travel,
            state.invert,
        ) {
            view.layers = preview::detail::Layers {
                spans: Arc::clone(&spans),
                colors: if state.by_layer {
                    layers.iter().map(|layer| (layer.id, layer.color)).collect()
                } else {
                    Vec::new()
                },
                hidden: state.hidden.clone(),
            };
            let key = super::preview_refinement::Key {
                plan: plan.id.clone(),
                view: view.clone(),
            };
            let refined_id = egui::Id::new("preview-refined-texture");
            let retained_bytes = result
                .bound
                .as_ref()
                .and_then(|value| value.as_ref().ok())
                .map_or(0, |program| program.bytes.capacity());
            if let Some(frame) = self.preview_refinement.update_with_retained(
                Arc::clone(&plan),
                view.clone(),
                ctx,
                retained_bytes,
            ) {
                let texture = ctx.load_texture(
                    "reviewed-viewport",
                    egui::ColorImage::from_rgba_unmultiplied(
                        [
                            frame.key.view.size[0] as usize,
                            frame.key.view.size[1] as usize,
                        ],
                        &frame.pixels,
                    ),
                    egui::TextureOptions::LINEAR,
                );
                self.preview_milestone("refined_texture_submitted");
                ctx.data_mut(|data| {
                    data.insert_temp(
                        refined_id,
                        RefinedTexture {
                            key: frame.key,
                            texture,
                            seconds: frame.seconds,
                        },
                    )
                });
            }
            if let Some(refined) = ctx
                .data(|data| data.get_temp::<RefinedTexture>(refined_id))
                .filter(|r| r.key == key)
            {
                ui.painter().with_clip_rect(viewport).image(
                    refined.texture.id(),
                    viewport,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                    tint,
                );
                refined_view = Some(view);
                #[cfg(test)]
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("preview-refined-seconds"), refined.seconds)
                });
                #[cfg(not(test))]
                let _ = refined.seconds;
            }
        }
        let pending_layers = refined_view.is_none() && provisional;
        if refined_view.is_none() && state.hidden.is_empty() {
            ui.painter()
                .with_clip_rect(viewport)
                .image(texture.id(), rect, uv, tint);
        }
        // The still is never baked into the raster, plan, export or timeline.
        self.paint_preview_photo(ui, viewport, map);
        let current = plan.motion_index_at(self.preview_time);
        let motion = plan.motion_at(self.preview_time);
        let point = plan.position_at(self.preview_time);
        if running {
            if let Some(view) = refined_view {
                let key = super::preview_workers::ProgressKey {
                    plan: plan.id.clone(),
                    view: view.clone(),
                };
                if let Some(done) = self
                    .preview_workers
                    .progress
                    .update(&plan, key, current, ctx)
                {
                    ui.painter().with_clip_rect(viewport).image(
                        done.id(),
                        viewport,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                        Color32::WHITE,
                    );
                }
                // The part of the motion in progress, up to the laser.
                if let Some(motion) = motion.filter(|motion| motion.power > 0) {
                    if let Some(color) = view.powered_color(current, motion.power) {
                        let from = match current {
                            0 => Some(plan.initial_position),
                            done => plan.motion(done - 1).ok().map(|motion| motion.end),
                        };
                        if let Some(from) = from {
                            let color = preview::display_rgb(color, state.invert);
                            ui.painter().with_clip_rect(viewport).line_segment(
                                [
                                    map.screen(from.map(|v| f64::from(v) / 1000.)),
                                    map.screen(point),
                                ],
                                Stroke::new(1.4, Color32::from_rgb(color[0], color[1], color[2])),
                            );
                        }
                    }
                }
            }
        }
        preview_canvas::sheet_and_scale(ui, viewport, map, &plan, &state);
        if state.numbers {
            if let Some(summary) = &summary {
                preview_canvas::cut_numbers(ui, viewport, map, summary, &spans, &state);
            }
        }
        let pos = map.screen(point);
        let powered = motion.is_some_and(|motion| motion.kind == 1 && motion.power > 0);
        if powered {
            ui.painter()
                .with_clip_rect(viewport)
                .circle_filled(pos, 5., ORANGE);
        } else {
            ui.painter().with_clip_rect(viewport).circle_stroke(
                pos,
                5.,
                Stroke::new(2., Color32::from_rgb(40, 170, 220)),
            );
        }
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("preview-map"),
                (map.screen([0., 0.]), map.screen([1., 1.])),
            )
        });
        // Pointer information, found in the background.
        // The diagnostic bridge has no pointer: it may name a place instead.
        let placed_pointer = ctx
            .data(|d| d.get_temp::<[f32; 2]>(egui::Id::new("preview-diagnostic-pointer")))
            .map(|[x, y]| viewport.min + viewport.size() * Vec2::new(x, y));
        if let Some(pointer) = response
            .hover_pos()
            .filter(|_| !response.dragged())
            .or(placed_pointer)
        {
            let at = map.millimetres(pointer);
            let radius = 8. / map.scale;
            let key = super::preview_workers::HoverKey {
                plan: plan.id.clone(),
                point_um: at.map(|v| (v * 1000.).round() as i64),
                radius_um: (radius * 1000.).round() as i64,
                hidden: state.hidden.clone(),
                travel: state.show_travel,
            };
            let hit = {
                let (plan, spans) = (Arc::clone(&plan), Arc::clone(&spans));
                let (hidden, travel) = (state.hidden.clone(), state.show_travel);
                self.preview_workers
                    .hover
                    .ask(key, ctx, move |cancel| {
                        preview::inspect::nearest(
                            &plan, &spans, &hidden, travel, at, radius, cancel,
                        )
                    })
                    .copied()
                    .flatten()
            };
            if let Some(hit) = hit {
                let name = hit.layer.and_then(|id| {
                    layers
                        .iter()
                        .find(|layer| layer.id == id)
                        .map(|layer| layer.name.as_str())
                });
                preview_canvas::pointer_card(ui, viewport, map, pointer, &hit, name);
                if response.clicked() {
                    self.preview_time = hit.seconds;
                    self.preview_playing = false;
                    ctx.request_repaint();
                }
            }
        }
        // Drawn last, so the pointer reaches them before the drawing.
        if plan.contour_contact {
            preview_canvas::drawing_note(ui, viewport, tr(ctx, "preview_ui.contour_contact"));
        } else if pending_layers {
            preview_canvas::drawing_note(ui, viewport, tr(ctx, "preview_ui.layer_detail"));
        }
        self.preview_photo_control(ui, viewport);
        let (fit, save) = preview_canvas::view_buttons(ui, viewport, self.export_job.is_none());
        if fit {
            state.fit = true;
            state.zoom = 1.;
            state.pan = Vec2::ZERO;
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(state_id, state.clone()));
        if save {
            if let Some(view) = saved_view(framed, &state, &layers, &spans) {
                self.save_preview_image(ctx, Arc::clone(&plan), view)
            }
        }
        if controls.close {
            self.preview_lifecycle.close_button_requests = self
                .preview_lifecycle
                .close_button_requests
                .saturating_add(1);
            self.close_preview(ctx);
        }
        controls.export
    }
    /// Diagnostic view of an open Preview: playback place and display choices
    /// only. The plan and the document are never touched.
    pub(super) fn set_preview_view(
        &mut self,
        ctx: &egui::Context,
        request: &serde_json::Value,
    ) -> Result<(), &'static str> {
        let Some(result) = &self.preview else {
            return Err("No Preview is open");
        };
        if let Some(value) = request.get("time_fraction") {
            let fraction = value
                .as_f64()
                .filter(|v| (0. ..=1.).contains(v))
                .ok_or("Invalid diagnostic time fraction")?;
            self.preview_time = fraction * result.plan.seconds;
            self.preview_playing = false;
        }
        let state_id = egui::Id::new("preview-display-state");
        let mut state = ctx
            .data_mut(|d| d.get_temp::<PreviewDisplayState>(state_id))
            .unwrap_or_default();
        state.follow(&result.plan.id);
        if request.get("layer_menu").and_then(|v| v.as_bool()) == Some(true) {
            state.reveal_layers = true;
        }
        if let Some(value) = request.get("numbers") {
            state.numbers = value.as_bool().ok_or("Invalid diagnostic numbers flag")?;
        }
        match request.get("colors").map(|v| v.as_str()) {
            None => {}
            Some(Some("layer")) => state.by_layer = true,
            Some(Some("power")) => state.by_layer = false,
            Some(_) => return Err("Unknown diagnostic color view"),
        }
        let pointer = egui::Id::new("preview-diagnostic-pointer");
        match request.get("pointer") {
            None => ctx.data_mut(|d| d.remove::<[f32; 2]>(pointer)),
            Some(value) => {
                let at: [f32; 2] = serde_json::from_value(value.clone())
                    .map_err(|_| "Invalid diagnostic pointer")?;
                if !at.iter().all(|v| (0. ..=1.).contains(v)) {
                    return Err("Invalid diagnostic pointer");
                }
                ctx.data_mut(|d| d.insert_temp(pointer, at));
            }
        }
        ctx.data_mut(|d| d.insert_temp(state_id, state));
        ctx.request_repaint_of(preview_viewport_id());
        Ok(())
    }
    fn save_preview_image(
        &mut self,
        ctx: &egui::Context,
        plan: Arc<crate::processing::Plan>,
        view: preview::detail::View,
    ) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(tr(ctx, "file_filter.png"), &["png"])
            .set_file_name("SparkLine-preview.png")
            .save_file()
        else {
            return;
        };
        let destination = match crate::plan_export::DestinationReview::capture(path, true) {
            Ok(target) => target,
            Err(error) => {
                self.set_export_failure(ctx, error);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let id = plan.id[..12].to_string();
        self.notice = text_with(ctx, "preview_ui.saving", &[("id", id.clone())]);
        std::thread::spawn(move || {
            let outcome = (|| -> Result<ExportOutcome, String> {
                let pixels = preview::detail::render(&plan, &view, &worker_cancel)?;
                if worker_cancel.load(Ordering::Relaxed) {
                    return Err("Save cancelled".into());
                }
                let [width, height] = view.size.map(|v| v as usize);
                write_preview_png(&destination, &pixels, width, height, &worker_cancel)?;
                Ok(ExportOutcome::SavedPreview { plan_id: id })
            })();
            let _ = tx.send(outcome);
        });
        self.export_job = Some(ExportJob { rx, cancel });
    }

    fn export_profile_review(
        &self,
        plan: &crate::processing::Plan,
    ) -> Result<crate::plan_export::ExportProfileReview, String> {
        match self.active_machine_profile() {
            Some(profile) => crate::plan_export::ExportProfileReview::selected(
                profile.id,
                profile.name,
                crate::processing::MachineExportProfile {
                    air: self.air_plan(),
                    origin: profile.origin,
policy: match &profile.coordinate_mode { crate::machine::CoordinateMode::DeclaredBounds => crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds, crate::machine::CoordinateMode::ManualPositioning => crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning },
                    s_max: profile.s_max,
                    workspace_mm: profile.workspace_mm,
                },
            ),
            None => crate::plan_export::ExportProfileReview::generic_for_plan(plan),
        }
    }

    pub(super) fn current_export_token(
        &self,
        reviewed: &crate::plan_export::ExportReviewToken,
    ) -> Result<crate::plan_export::ExportReviewToken, String> {
        if !self.daily_preview_current() {
            return Err("Processing inputs changed; review Preview again".into());
        }
        let plan = self
            .preview
            .as_ref()
            .map(|preview| preview.plan.as_ref())
            .ok_or("Reviewed Preview is no longer available")?;
        let profile = self.export_profile_review(plan)?;
        if profile.profile_id != reviewed.profile.profile_id {
            return Err("Selected export profile changed before publication".into());
        }
        crate::plan_export::ExportReviewToken::new(self.revision, plan, profile)
    }

    pub(super) fn export_plan(&mut self) {
        self.open_export_review();
    }

    pub(super) fn capture_plan_export_review(
        &self,
    ) -> Result<crate::plan_export::ExportReviewToken, String> {
        if self.export_job.is_some() {
            return Err("A native export job is already running".into());
        }
        if !self.daily_preview_current() {
            return Err("Prepare and review current Preview before export".into());
        }
        let plan = self
            .preview
            .as_ref()
            .map(|preview| preview.plan.as_ref())
            .ok_or("Create and review Preview before export")?;
        crate::plan_export::ExportReviewToken::new(
            self.revision,
            plan,
            self.export_profile_review(plan)?,
        )
    }
    fn open_export_review(&mut self) {
        if self.live_shape_blocks_output() {
            return;
        }
        if self.export_job.is_some() {
            self.notice = self.notice_text("preview_ui.export_busy");
            return;
        }
        match self.capture_plan_export_review() {
            Ok(token) => {
                self.export_review = Some(ExportReviewDialog {
                    checked: false,
                    token,
                    chat_owner: None,
                })
            }
            Err(error) => self.fail_notice("preview_ui.export_admission_failed", error),
        }
    }

    pub(super) fn export_review_modal(&mut self, ctx: &egui::Context) {
        let Some(review) = self.export_review.as_ref() else {
            return;
        };
        let mut save = false;
        let mut cancel = false;
        let mut checked = review.checked;
        let warning = self
            .current_report()
            .is_some_and(|r| r.needs_confirmation());
        let current = self.daily_preview_current()
            && self
                .preview
                .as_ref()
                .is_some_and(|p| p.plan.id == review.token.plan_id);
        let title = tr(ctx, "preview_ui.review_title");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("machine-file-export-review"),
            &title,
            |ui| {
                ui.set_width(500.0);
                ui.heading(&title);
                ui.add_space(8.0);
                ui.label(super::typography::emphasis(
                    ui,
                    tr(ctx, "ui_review.export_profile"),
                ));
                ui.label(text_with(
                    ctx,
                    "preview_ui.profile",
                    &[(
                        "name",
                        if review.token.profile.profile_id.is_none() {
                            tr(ctx, "preview_ui.generic_profile_name")
                        } else {
                            review.token.profile.profile_name.clone()
                        },
                    )],
                ));
                ui.label(text_with(
                    ctx,
                    "preview_ui.workspace",
                    &[
                        (
                            "width",
                            format!("{:.2}", review.token.profile.profile.workspace_mm[0]),
                        ),
                        (
                            "height",
                            format!("{:.2}", review.token.profile.profile.workspace_mm[1]),
                        ),
                        ("maximum", review.token.profile.profile.s_max.to_string()),
                    ],
                ));
                if review.token.profile.profile_id.is_none() {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        tr(ctx, "preview_ui.generic_warning"),
                    );
                }
                ui.add_space(8.0);
                ui.separator();
                ui.label(super::typography::emphasis(
                    ui,
                    tr(ctx, "ui_review.export_coordinates"),
                ));
                ui.label(tr(ctx, "preview_ui.review_help"));
                if warning {
                    ui.colored_label(ui.visuals().warn_fg_color, tr(ctx, "verify.export"));
                    ui.checkbox(&mut checked, tr(ctx, "verify.accept"));
                }
                ui.add_space(8.0);
                ui.collapsing(tr(ctx, "ui_review.export_details"), |ui| {
                    ui.label(text_with(
                        ctx,
                        "preview_ui.identities",
                        &[
                            ("plan", review.token.plan_id[..12].to_owned()),
                            ("profile", review.token.profile.fingerprint[..12].to_owned()),
                        ],
                    ));
                });
                ui.separator();
                ui.allocate_ui(egui::vec2(ui.available_width(), 44.0), |ui| {
                    let footer = super::editor_footer::EditorFooter::reserve(ui);
                    let actions = footer.actions_with_label(
                        ui,
                        current && (!warning || checked),
                        "preview_ui.choose_export",
                    );
                    cancel = actions.cancel;
                    save = actions.apply;
                });
            },
        );
        if let Some(review) = &mut self.export_review {
            review.checked = checked && current;
        }
        cancel |= response.should_close() || !current;
        if cancel {
            self.export_review = None;
        } else if save {
            let review = self.export_review.take().unwrap().token;
            self.begin_plan_export(ctx, review);
        }
    }

    fn begin_plan_export(
        &mut self,
        ctx: &egui::Context,
        review: crate::plan_export::ExportReviewToken,
    ) {
        let bound = match self.retained_daily_program() {
            Ok(bound) => bound,
            Err(error) => {
                self.fail_notice("preview_ui.export_admission_failed", error);
                return;
            }
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter(tr(ctx, "file_filter.gcode"), &["gcode", "nc"])
            .set_file_name("Artwork.gcode")
            .save_file()
        else {
            return;
        };
        let destination = match crate::plan_export::DestinationReview::capture(path, true) {
            Ok(target) => target,
            Err(error) => {
                self.set_export_failure(ctx, error);
                return;
            }
        };
        let Some(plan) = self
            .preview
            .as_ref()
            .map(|preview| Arc::clone(&preview.plan))
        else {
            self.notice = tr(ctx, "preview_ui.no_longer_available");
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        self.notice = text_with(
            ctx,
            "preview_ui.exporting",
            &[("id", plan.id[..12].to_owned())],
        );
        std::thread::spawn(move || {
            let outcome = crate::plan_export::stage_reviewed_export(
                plan,
                bound,
                destination,
                review,
                &worker_cancel,
            )
            .map(ExportOutcome::Staged);
            let _ = tx.send(outcome);
        });
        self.export_job = Some(ExportJob { rx, cancel })
    }
    pub(super) fn poll_export(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.export_job {
            match job.rx.try_recv() {
                Ok(result) => {
                    let job = self.export_job.take().unwrap();
                    match result {
                        Ok(ExportOutcome::SavedPreview { plan_id }) => {
                            self.notice = text_with(ctx, "preview_ui.saved", &[("id", plan_id)])
                        }
                        Ok(ExportOutcome::Staged(staged)) => {
                            match self.current_export_token(&staged.review) {
                                Ok(_) if !job.cancel.load(Ordering::Relaxed) => {
                                    let cancel = Arc::new(AtomicBool::new(false));
                                    let worker_cancel = Arc::clone(&cancel);
                                    let (tx, rx) = mpsc::channel();
                                    self.notice = text_with(
                                        ctx,
                                        "preview_ui.verifying",
                                        &[("id", staged.review.plan_id[..12].to_owned())],
                                    );
                                    std::thread::spawn(move || {
                                        let outcome = staged
                                            .verify_for_publication(&worker_cancel)
                                            .map(ExportOutcome::Verified);
                                        let _ = tx.send(outcome);
                                    });
                                    self.export_job = Some(ExportJob { rx, cancel });
                                }
                                Ok(_) => self.notice = tr(ctx, "preview_ui.export_cancelled"),
                                Err(error) => self.set_export_failure(ctx, error),
                            }
                        }
                        Ok(ExportOutcome::Verified(verified)) => {
                            match self.current_export_token(&verified.review) {
                                Ok(current) => {
                                    let plan = verified.review.plan_id[..12].to_string();
                                    let profile = verified.review.profile.profile_name.clone();
                                    let digest = verified.program_sha256[..12].to_string();
                                    match verified.publish(&current, &job.cancel) {
                                        Ok(path) => {
                                            self.notice = text_with(
                                                ctx,
                                                "preview_ui.exported",
                                                &[
                                                    ("plan", plan),
                                                    ("profile", profile),
                                                    ("digest", digest),
                                                    ("path", path.display().to_string()),
                                                ],
                                            )
                                        }
                                        Err(error) => self.set_export_failure(ctx, error),
                                    }
                                }
                                Err(error) => self.set_export_failure(ctx, error),
                            }
                        }
                        Err(error) => self.set_export_failure(ctx, error),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = tr(ctx, "preview_ui.export_worker_stopped");
                    self.export_job = None
                }
                Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(30)),
            }
        }
    }

    fn set_export_failure(&mut self, ctx: &egui::Context, error: String) {
        if let Some(key) = localization::preparation_resource_key(&error) {
            self.fail_notice(key, error);
        } else if let Some(key) = export_error_key(&error) {
            self.notice = tr(ctx, key);
        } else {
            self.fail_notice("preview_ui.export_failed", error);
        }
    }
}

fn export_error_key(error: &str) -> Option<&'static str> {
    match error {
        "Save cancelled" => Some("preview_ui.save_cancelled"),
        "Preview image is too large" => Some("preview_ui.image_too_large"),
        "Reviewed Preview is no longer available" => Some("preview_ui.no_longer_available"),
        "Selected export profile changed before publication" => Some("preview_ui.profile_changed"),
        "Create and review Preview before export" => Some("preview_ui.export_needs_preview"),
        _ => None,
    }
}
fn preview_content(result: &preview::ResultData, bounds: [usize; 4]) -> [f64; 4] {
    let plan = &result.plan;
    // The thumbnail crop in millimetres: left, bottom, right, top.
    let [left_mm, bottom_mm, right_mm, top_mm] = plan.display_bounds;
    let across = |pixel: usize| left_mm + pixel as f64 / result.width as f64 * (right_mm - left_mm);
    let down = |pixel: usize| top_mm - pixel as f64 / result.height as f64 * (top_mm - bottom_mm);
    [
        across(bounds[0]),
        down(bounds[3]),
        across(bounds[2]),
        down(bounds[1]),
    ]
}

/// Longest side of a saved Preview image, in pixels.
const SAVED_SIDE: f64 = 2048.;

/// The whole job as the window colors it: shown layers and travel, the same
/// color view, framed with a small margin. Playback progress is not included.
fn saved_view(
    framed: [f64; 4],
    state: &PreviewDisplayState,
    layers: &[preview_canvas::PanelLayer],
    spans: &Arc<Vec<(usize, usize, u64)>>,
) -> Option<preview::detail::View> {
    let margin = ((framed[2] - framed[0]).max(framed[3] - framed[1]) * 0.02).max(0.5);
    let world = [
        framed[0] - margin,
        framed[1] - margin,
        framed[2] + margin,
        framed[3] + margin,
    ];
    let (width, height) = (world[2] - world[0], world[3] - world[1]);
    let scale = SAVED_SIDE / width.max(height);
    let size = [width, height].map(|side| (side * scale).round().max(1.) as u32);
    let mut view = preview::detail::View::bounded(
        world,
        size,
        2.,
        state.shade_power,
        state.show_travel,
        state.invert,
    )?;
    view.layers = preview::detail::Layers {
        spans: Arc::clone(spans),
        colors: if state.by_layer {
            layers.iter().map(|layer| (layer.id, layer.color)).collect()
        } else {
            Vec::new()
        },
        hidden: state.hidden.clone(),
    };
    Some(view)
}

struct PlaybackControls<'a> {
    time: &'a mut f64,
    playing: &'a mut bool,
    speed: &'a mut f64,
}
struct PreviewActions {
    export: bool,
    cancel: bool,
    close: bool,
    rect: Rect,
}

/// Reserve the footer through the native egui panel before drawing the canvas.
/// A changed height is resolved in a discarded sizing pass, never a visible jump.
fn preview_controls(
    ui: &mut egui::Ui,
    result: &preview::ResultData,
    state: &mut PreviewDisplayState,
    playback: PlaybackControls<'_>,
    exporting: bool,
    narrow: Option<Option<&preview::inspect::Summary>>,
    layers: &[preview_canvas::PanelLayer],
) -> PreviewActions {
    let ctx = ui.ctx().clone();
    let plan = &result.plan;
    let mut actions = PreviewActions {
        export: false,
        cancel: false,
        close: false,
        rect: Rect::NOTHING,
    };
    let bottom = ui.available_rect_before_wrap().bottom();
    let response = egui::TopBottomPanel::bottom("preview-controls")
        .resizable(false)
        .default_height(180.)
        .min_height(0.)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(4, 8)))
        .show_separator_line(false)
        .show_inside(ui, |footer| {
            let compact = footer.available_width() < 650.;
            footer.spacing_mut().item_spacing = Vec2::new(10., if compact { 4. } else { 6. });
            footer.spacing_mut().interact_size.y = 32.;
            footer.horizontal_wrapped(|ui| {
                let motion = plan.motion_at(*playback.time);
                let powered = motion.is_some_and(|motion| motion.kind == 1 && motion.power > 0);
                ui.strong(tr(
                    &ctx,
                    if powered {
                        "preview_ui.laser_on"
                    } else {
                        "preview_ui.laser_off"
                    },
                ));
                if let Some(motion) = motion {
                    ui.label(text_with(
                        &ctx,
                        "preview_ui.active_pass",
                        &[("pass", motion.pass.to_string())],
                    ));
                }
                // Without room for the panel the estimate stays in view here.
                if narrow.is_some() {
                    ui.label(format_duration(&ctx, plan.seconds));
                }
            });
            footer.horizontal(|ui| {
                let caption = ui.label(tr(&ctx, "preview_ui.path_position"));
                let label = format!(
                    "{} / {}",
                    clock_time(*playback.time),
                    clock_time(plan.seconds)
                );
                let font = egui::TextStyle::Body.resolve(ui.style());
                let clock_width = ui
                    .painter()
                    .layout_no_wrap(label.clone(), font, ui.visuals().text_color())
                    .size()
                    .x;
                ui.spacing_mut().slider_width =
                    (ui.available_width() - clock_width - ui.spacing().item_spacing.x).max(20.);
                let mut time = *playback.time;
                let seek = ui
                    .add(egui::Slider::new(&mut time, 0. ..=plan.seconds).show_value(false))
                    .labelled_by(caption.id);
                ctx.accesskit_node_builder(seek.id, |node| {
                    node.clear_label();
                    node.set_value(label.as_str());
                });
                if seek.changed() {
                    *playback.time = time;
                    *playback.playing = false;
                }
                #[cfg(test)]
                ui.ctx()
                    .data_mut(|d| d.insert_temp(egui::Id::new("preview-timeline-rect"), seek.rect));
                ui.label(label);
            });
            footer.horizontal_wrapped(|ui| {
                if icons::button(
                    ui,
                    "first",
                    &tr(&ctx, "preview_ui.first"),
                    true,
                    false,
                    BLUE,
                    Vec2::splat(32.),
                )
                .clicked()
                {
                    *playback.time = 0.;
                    *playback.playing = false;
                }
                if icons::button(
                    ui,
                    "previous-motion",
                    &tr(&ctx, "preview_ui.previous_motion"),
                    *playback.time > 0.,
                    false,
                    BLUE,
                    Vec2::splat(32.),
                )
                .clicked()
                {
                    *playback.time = plan.step_time(*playback.time, false);
                    *playback.playing = false;
                }
                let key = if *playback.playing { "pause" } else { "play" };
                if icons::labeled_action(
                    ui,
                    key,
                    &tr(&ctx, &format!("preview_ui.{key}")),
                    true,
                    ORANGE,
                    100.,
                )
                .clicked()
                {
                    if *playback.time >= plan.seconds {
                        *playback.time = 0.;
                    }
                    *playback.playing = !*playback.playing;
                }
                if icons::button(
                    ui,
                    "next-motion",
                    &tr(&ctx, "preview_ui.next_motion"),
                    *playback.time < plan.seconds,
                    false,
                    BLUE,
                    Vec2::splat(32.),
                )
                .clicked()
                {
                    *playback.time = plan.step_time(*playback.time, true);
                    *playback.playing = false;
                }
                if icons::button(
                    ui,
                    "last",
                    &tr(&ctx, "preview_ui.last"),
                    true,
                    false,
                    BLUE,
                    Vec2::splat(32.),
                )
                .clicked()
                {
                    *playback.time = plan.seconds;
                    *playback.playing = false;
                }
                if !compact {
                    ui.add_space(12.);
                    preview_speed(ui, playback.speed);
                }
            });
            if compact {
                footer.horizontal(|ui| preview_speed(ui, playback.speed));
            }
            if let Some(summary) = narrow {
                footer.horizontal_wrapped(|ui| {
                    preview_canvas::layer_menu(ui, layers, state);
                    ui.checkbox(&mut state.show_travel, tr(&ctx, "preview_ui.travel"));
                    preview_canvas::view_options(ui, state, summary);
                });
            }
            // Export waits at the left; Close, the window's main action, ends
            // the row at the right.
            footer.horizontal(|ui| {
                let export = icons::labeled_action(
                    ui,
                    "export",
                    &tr(&ctx, "preview_ui.export"),
                    !exporting,
                    BLUE,
                    0.,
                )
                .on_hover_text(tr(&ctx, "preview_ui.export_help"));
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new("preview-export-rect"), export.rect)
                });
                actions.export = export.clicked();
                if exporting {
                    actions.cancel = ui.button(tr(&ctx, "cancel")).clicked();
                }
                let room = ui.available_width() - super::form_controls::FOCUS_CLEARANCE;
                ui.allocate_ui_with_layout(
                    Vec2::new(room.max(0.), 32.),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let close = ui.add(
                            egui::Button::new(
                                egui::RichText::new(tr(&ctx, "measure.close"))
                                    .color(Color32::WHITE),
                            )
                            .fill(BLUE)
                            .min_size(Vec2::new(110., 32.)),
                        );
                        #[cfg(test)]
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(egui::Id::new("preview-close-rect"), close.rect)
                        });
                        actions.close = close.clicked();
                    },
                );
            });
        });
    actions.rect = response.response.rect;
    if (actions.rect.bottom() - bottom).abs() > 0.5 {
        // Use egui's sizing pass: never paint a guessed-height footer on screen.
        ui.ctx()
            .request_discard("Resolve Preview footer height before painting");
    }
    ui.painter().hline(
        actions.rect.x_range(),
        actions.rect.top() - 4.,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("preview-footer-rect"), actions.rect));
    actions
}
fn preview_speed(ui: &mut egui::Ui, speed: &mut f64) {
    let ctx = ui.ctx().clone();
    ui.horizontal(|ui| {
        let label = tr(&ctx, "preview_ui.speed");
        let caption = ui.label(&label);
        let mut index = SPEEDS
            .iter()
            .position(|s| (*s - *speed).abs() < f64::EPSILON)
            .unwrap_or(2);
        ui.spacing_mut().slider_width = 140.;
        let slider = ui
            .add(egui::Slider::new(&mut index, 0..=SPEEDS.len() - 1).show_value(false))
            .labelled_by(caption.id)
            .on_hover_text(label);
        if slider.changed() {
            *speed = SPEEDS[index];
        }
        let value = format!("{}×", SPEEDS[index]);
        ctx.accesskit_node_builder(slider.id, |node| {
            node.clear_label();
            node.set_value(value.as_str());
        });
        ui.label(value);
    });
}
fn preview_fit_scale(viewport: Vec2, crop: Vec2) -> f32 {
    let inner = (viewport - Vec2::splat(24.)).max(Vec2::splat(1.));
    (inner.x / crop.x.max(1.)).min(inner.y / crop.y.max(1.))
}
fn clock_time(seconds: f64) -> String {
    let total = seconds.max(0.).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}
fn format_duration(ctx: &egui::Context, seconds: f64) -> String {
    let total = seconds.max(0.).round() as u64;
    text_with(
        ctx,
        "preview_ui.estimated",
        &[("time", format!("{}:{:02}", total / 60, total % 60))],
    )
}
fn thumbnail_pixels<'a>(
    selected: &'a [u8],
    thumbnail: &[u8],
    layer_color: Option<[u8; 3]>,
    invert: bool,
) -> std::borrow::Cow<'a, [u8]> {
    let mut pixels = std::borrow::Cow::Borrowed(selected);
    if let Some(color) = layer_color {
        let palette: [_; 256] = std::array::from_fn(|i| preview::layer_ink(color, i as u8));
        for (pixel, raw) in pixels
            .to_mut()
            .chunks_exact_mut(4)
            .zip(thumbnail.chunks_exact(4))
        {
            if raw[0] != 255 {
                pixel.copy_from_slice(&palette[usize::from(255 - raw[0])]);
            }
        }
    }
    if invert {
        invert_rgba(pixels.to_mut());
    }
    pixels
}

fn invert_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel[0] = 255 - pixel[0];
        pixel[1] = 255 - pixel[1];
        pixel[2] = 255 - pixel[2];
    }
}
#[cfg(test)]
fn save_rgba_png(
    path: &std::path::Path,
    pixels: &[u8],
    width: usize,
    height: usize,
) -> Result<(), String> {
    let destination = crate::plan_export::DestinationReview::capture(path.to_owned(), true)?;
    write_preview_png(&destination, pixels, width, height, &AtomicBool::new(false))
}

fn write_preview_png(
    destination: &crate::plan_export::DestinationReview,
    pixels: &[u8],
    width: usize,
    height: usize,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or("Preview image is too large")?;
    if pixels.len() != expected || width == 0 || height == 0 {
        return Err("Preview image dimensions do not match its pixels".into());
    }
    use image::ImageEncoder;
    stage_png(destination, cancel, |file| {
        image::codecs::png::PngEncoder::new(file)
            .write_image(
                pixels,
                width.try_into().map_err(|_| "PNG width overflow")?,
                height.try_into().map_err(|_| "PNG height overflow")?,
                image::ColorType::Rgba8.into(),
            )
            .map_err(|e| e.to_string())
    })
}

fn stage_png(
    destination: &crate::plan_export::DestinationReview,
    cancel: &AtomicBool,
    encode: impl FnOnce(&mut std::fs::File) -> Result<(), String>,
) -> Result<(), String> {
    let parent = destination
        .target()
        .parent()
        .ok_or("Missing PNG directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    encode(temp.as_file_mut())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    let temp = temp.into_temp_path();
    destination.publish_staged(&temp, cancel)
}
impl Drop for Studio {
    fn drop(&mut self) {
        self.cancel_preview_preparation();
        if let Some(job) = &self.export_job {
            job.cancel.store(true, Ordering::Relaxed)
        }
        if let Some(job) = &self.smooth_curve_job {
            job.cancel.store(true, Ordering::Relaxed)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_resource_failure_retains_raw_detail_and_live_localized_summary_248() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let before = app.doc.clone();
        let error = crate::processing::resources::EXCEEDED.to_owned();
        app.set_export_failure(&ctx, error.clone());
        assert_eq!(app.notice_detail(), Some(error.as_str()));
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            assert_eq!(
                app.rendered_notice(&ctx),
                localization::text(&ctx, "preview_ui.resource_limit")
            );
            assert_eq!(app.notice_detail(), Some(error.as_str()));
        }
        assert_eq!(app.doc, before);
    }

    #[test]
    fn dropping_studio_cancels_smooth_curve_worker() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let cancel = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::sync_channel(1);
        app.smooth_curve_job = Some(SmoothCurveJob {
            rx,
            cancel: Arc::clone(&cancel),
            revision: app.revision,
        });
        drop(app);
        assert!(cancel.load(Ordering::Relaxed));
    }

    fn ready(ctx: &egui::Context) -> Studio {
        let mut app = Studio::initialize(ctx, false, None);
        app.doc
            .add("Line", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let result = preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
        app.preview = Some(result);
        app.preview_open = true;
        app
    }
    fn render_preview(
        app: &mut Studio,
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(super::super::form_controls::window_content_frame(ctx))
                    .show(ctx, |ui| {
                        app.preview_contents(ctx, ui);
                    });
            },
        )
    }

    #[test]
    fn quality868_preview_scrolls_to_focused_plan_details() {
        use egui::accesskit::{Action, ActionRequest};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = ready(&ctx);
        let id = app.preview.as_ref().unwrap().plan.id.clone();
        let mut frame = |events| {
            render_preview(&mut app, &ctx, Vec2::new(960., 475.), events)
                .platform_output
                .accesskit_update
                .unwrap()
        };
        frame(vec![]);
        let initial = frame(vec![]);
        let name = tr(&ctx, "preview_ui.details");
        let target = initial
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(&name))
            .unwrap()
            .0;
        frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target,
            data: None,
        })]);
        frame(vec![]);
        let shown = frame(vec![]);
        assert_eq!(shown.focus, target);
        let bounds = shown
            .nodes
            .iter()
            .find(|(i, _)| *i == target)
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(bounds.y0 >= 0. && bounds.y1 < 355., "{bounds:?}");
        frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })]);
        for _ in 0..20 {
            frame(vec![]);
        }
        let (bottom, limit) = ctx
            .data(|d| d.get_temp::<(f32, f32)>(egui::Id::new("preview-details-limits")))
            .unwrap();
        assert!(
            bottom <= limit + 1.,
            "Details end at {bottom}, panel ends at {limit}"
        );
        assert_eq!(app.preview.as_ref().unwrap().plan.id, id);
    }

    #[test]
    fn preview_sliders_name_the_visible_values_and_preserve_control_actions() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};

        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = ready(&ctx);
            localization::set_locale(&ctx, locale);
            let plan = Arc::clone(&app.preview.as_ref().unwrap().plan);
            let doc = app.doc.clone();
            app.preview_speed = 5.;
            app.preview_time = 1.25;
            let size = Vec2::new(1000., 750.);
            let output = render_preview(&mut app, &ctx, size, vec![]);
            let nodes: std::collections::HashMap<_, _> = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .collect();
            let find_slider = |key, expected: &str| {
                let caption = tr(&ctx, key);
                let (&id, node) = nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == Role::Slider
                            && node
                                .labelled_by()
                                .iter()
                                .any(|id| nodes[id].value() == Some(caption.as_str()))
                    })
                    .unwrap();
                assert!(node.label().is_none());
                assert_eq!(node.value(), Some(expected));
                id
            };
            let position = find_slider(
                "preview_ui.path_position",
                &format!("0:01 / {}", clock_time(plan.seconds)),
            );
            let speed = find_slider("preview_ui.speed", "5×");
            app.preview_playing = true;
            render_preview(
                &mut app,
                &ctx,
                size,
                vec![
                    egui::Event::AccessKitActionRequest(ActionRequest {
                        action: Action::SetValue,
                        target: position,
                        data: Some(ActionData::NumericValue(2.125)),
                    }),
                    egui::Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Increment,
                        target: speed,
                        data: None,
                    }),
                ],
            );
            assert_eq!(app.preview_time, 2.125);
            assert_eq!(app.preview_speed, 10.);
            assert!(!app.preview_playing);
            assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
            assert_eq!(app.doc, doc);
        }
    }

    #[test]
    fn footer_and_timeline_are_bounded_from_the_first_frame_in_both_locales() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut app = ready(&ctx);
                localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for size in [
                    Vec2::new(1000., 750.),
                    Vec2::new(1710., 1017.),
                    Vec2::new(440., 420.),
                ] {
                    render_preview(&mut app, &ctx, size, vec![]);
                    let footer: Rect = ctx
                        .data(|d| d.get_temp(egui::Id::new("preview-footer-rect")))
                        .unwrap();
                    let timeline: Rect = ctx
                        .data(|d| d.get_temp(egui::Id::new("preview-timeline-rect")))
                        .unwrap();
                    assert!(
                        footer.top() >= 0. && footer.bottom() <= size.y,
                        "{locale:?}/{dark}/{size:?}: {footer:?}"
                    );
                    assert!(
                        footer.right() <= size.x,
                        "{locale:?}/{size:?}: footer {footer:?}"
                    );
                    assert!(
                        timeline.width() > size.x * 0.55,
                        "timeline too short {timeline:?}"
                    );
                    assert!(timeline.right() <= size.x && timeline.top() >= 0.);
                    render_preview(&mut app, &ctx, size, vec![]);
                    assert_eq!(
                        footer,
                        ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("preview-footer-rect")))
                            .unwrap(),
                        "footer reflows after first frame"
                    );
                }
            }
        }
    }

    #[test]
    fn close_ends_the_footer_and_the_view_buttons_sit_on_the_drawing() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for size in [Vec2::new(1000., 780.), Vec2::new(440., 520.)] {
                let ctx = egui::Context::default();
                let mut app = ready(&ctx);
                localization::set_locale(&ctx, locale);
                for _ in 0..3 {
                    render_preview(&mut app, &ctx, size, vec![]);
                }
                let rect = |key: &str| -> Rect {
                    ctx.data(|data| data.get_temp(egui::Id::new(key))).unwrap()
                };
                let footer = rect("preview-footer-rect");
                let export = rect("preview-export-rect");
                let close = rect("preview-close-rect");
                // Export waits at the left, Close ends the row at the right.
                assert!(export.left() <= footer.left() + 8., "{export:?} {footer:?}");
                assert!(
                    close.right() >= footer.right() - 16.,
                    "{close:?} {footer:?}"
                );
                assert!(export.right() < close.left(), "{locale:?} {size:?}");
                for action in [export, close] {
                    assert!(
                        footer.contains_rect(action.expand(2.)),
                        "{locale:?}/{size:?}: {action:?} in {footer:?}"
                    );
                }
                let button = |icon: &str| -> Rect {
                    ctx.data(|data| data.get_temp(egui::Id::new(("preview-view-button", icon))))
                        .unwrap()
                };
                let (fit, save) = (button("fit-all"), button("save"));
                assert!(fit.right() < save.left() && fit.top() == save.top());
                assert!(save.right() <= close.right() && save.bottom() < footer.top());
            }
        }
    }

    #[test]
    fn touching_contours_are_noted_on_the_drawing_clear_of_the_view_buttons() {
        use kurbo::Shape;
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for size in [Vec2::new(1000., 780.), Vec2::new(440., 520.)] {
                let ctx = egui::Context::default();
                let mut app = ready(&ctx);
                localization::set_locale(&ctx, locale);
                let note = egui::Id::new("preview-drawing-note");
                render_preview(&mut app, &ctx, size, vec![]);
                assert!(ctx.data(|data| data.get_temp::<Rect>(note)).is_none());
                // A hole and a contour crossing the outline of the same object.
                let object = app.doc.objects.last_mut().unwrap();
                let mut compound = object.path();
                for (rect, reverse) in [
                    (kurbo::Rect::new(16., 16., 24., 24.), true),
                    (kurbo::Rect::new(26., 12., 36., 18.), false),
                ] {
                    let mut path = rect.to_path(0.001);
                    if reverse {
                        path = path.reverse_subpaths();
                    }
                    compound.extend(path.elements().iter().copied());
                }
                crate::commands::replace_path(object, compound).unwrap();
                app.preview = Some(
                    preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap(),
                );
                for _ in 0..3 {
                    render_preview(&mut app, &ctx, size, vec![]);
                }
                let card: Rect = ctx.data(|data| data.get_temp(note)).unwrap();
                let fit: Rect = ctx
                    .data(|data| data.get_temp(egui::Id::new(("preview-view-button", "fit-all"))))
                    .unwrap();
                assert!(card.right() < fit.left(), "{locale:?} {size:?} {card:?}");
                assert!(card.left() >= 0. && card.bottom() < size.y);
            }
        }
    }

    #[test]
    fn the_fit_button_on_the_drawing_restores_the_whole_view() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let doc = app.doc.clone();
        let size = Vec2::new(1000., 750.);
        for _ in 0..3 {
            render_preview(&mut app, &ctx, size, vec![]);
        }
        let state_id = egui::Id::new("preview-display-state");
        ctx.data_mut(|data| {
            let mut state = data.get_temp::<PreviewDisplayState>(state_id).unwrap();
            state.fit = false;
            state.zoom = 3.;
            state.pan = Vec2::new(120., -40.);
            data.insert_temp(state_id, state);
        });
        render_preview(&mut app, &ctx, size, vec![]);
        let fit: Rect = ctx
            .data(|data| data.get_temp(egui::Id::new(("preview-view-button", "fit-all"))))
            .unwrap();
        app.preview_time = 1.;
        for pressed in [true, false] {
            render_preview(
                &mut app,
                &ctx,
                size,
                vec![
                    egui::Event::PointerMoved(fit.center()),
                    egui::Event::PointerButton {
                        pos: fit.center(),
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let state = ctx
            .data_mut(|data| data.get_temp::<PreviewDisplayState>(state_id))
            .unwrap();
        assert!(state.fit && state.zoom == 1. && state.pan == Vec2::ZERO);
        // The button does not reach the drawing underneath.
        assert_eq!(app.preview_time, 1.);
        assert_eq!(app.doc, doc);
    }

    #[test]
    fn settled_refinement_is_reused_during_playback_and_does_not_replace_plan() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let plan = Arc::clone(&app.preview.as_ref().unwrap().plan);
        let source = app.doc.clone();
        let size = Vec2::new(1000., 750.);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            render_preview(&mut app, &ctx, size, vec![]);
            if ctx
                .data(|data| {
                    data.get_temp::<RefinedTexture>(egui::Id::new("preview-refined-texture"))
                })
                .is_some()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "refinement did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let first = ctx
            .data(|data| data.get_temp::<RefinedTexture>(egui::Id::new("preview-refined-texture")))
            .unwrap();
        app.preview_time = 1.;
        app.preview_playing = true;
        render_preview(&mut app, &ctx, size, vec![]);
        let next = ctx
            .data(|data| data.get_temp::<RefinedTexture>(egui::Id::new("preview-refined-texture")))
            .unwrap();
        assert_eq!(first.key, next.key);
        assert_eq!(first.texture.id(), next.texture.id());
        assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
        assert_eq!(app.doc, source);
        app.changed();
        assert!(app.preview.is_none());
    }

    #[test]
    fn first_last_and_seek_pause_without_changing_the_reviewed_plan_or_document() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = ready(&ctx);
        let plan = Arc::clone(&app.preview.as_ref().unwrap().plan);
        let doc = app.doc.clone();
        let size = Vec2::new(1000., 750.);
        render_preview(&mut app, &ctx, size, vec![]);
        for (key, expected) in [
            ("last", plan.seconds),
            ("first", 0.),
            ("next-motion", plan.step_time(0., true)),
            ("previous-motion", 0.),
        ] {
            render_preview(&mut app, &ctx, size, vec![]);
            let (rect, _): (Rect, Rect) = ctx
                .data(|d| d.get_temp(egui::Id::new(("toolbar-icon-rect", key))))
                .unwrap();
            app.preview_playing = true;
            let pos = rect.center();
            for pressed in [true, false] {
                render_preview(
                    &mut app,
                    &ctx,
                    size,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(app.preview_time, expected, "{key}");
            assert!(!app.preview_playing);
        }
        let timeline: Rect = ctx
            .data(|d| d.get_temp(egui::Id::new("preview-timeline-rect")))
            .unwrap();
        let pos = timeline.center();
        app.preview_playing = true;
        for pressed in [true, false] {
            render_preview(
                &mut app,
                &ctx,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(!app.preview_playing);
        assert!(app.preview_time > plan.seconds * 0.4 && app.preview_time < plan.seconds * 0.6);
        assert!(Arc::ptr_eq(&plan, &app.preview.as_ref().unwrap().plan));
        assert_eq!(app.doc, doc);
    }

    #[test]
    fn pointing_at_a_cut_describes_it_and_a_click_moves_playback_there() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let plan = Arc::clone(&app.preview.as_ref().unwrap().plan);
        let doc = app.doc.clone();
        let size = Vec2::new(1000., 750.);
        for _ in 0..3 {
            render_preview(&mut app, &ctx, size, vec![]);
        }
        // The middle of the longest cut, on screen.
        let mut previous = plan.initial_position;
        let mut longest = (0., [0.; 2]);
        for index in 0..plan.count {
            let motion = plan.motion(index).unwrap();
            let delta = [motion.end[0] - previous[0], motion.end[1] - previous[1]];
            let length = f64::from(delta[0]).hypot(f64::from(delta[1]));
            if motion.power > 0 && length > longest.0 {
                longest = (
                    length,
                    [
                        f64::from(previous[0] + motion.end[0]) / 2000.,
                        f64::from(previous[1] + motion.end[1]) / 2000.,
                    ],
                );
            }
            previous = motion.end;
        }
        let (zero, one): (Pos2, Pos2) = ctx
            .data(|d| d.get_temp(egui::Id::new("preview-map")))
            .unwrap();
        let at = Pos2::new(
            zero.x + (one.x - zero.x) * longest.1[0] as f32,
            zero.y + (one.y - zero.y) * longest.1[1] as f32,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while ctx
            .data(|d| d.get_temp::<Vec<String>>(egui::Id::new("preview-pointer-card")))
            .is_none()
        {
            render_preview(&mut app, &ctx, size, vec![egui::Event::PointerMoved(at)]);
            assert!(std::time::Instant::now() < deadline, "no pointer card");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(app.preview_time, 0.);
        app.preview_playing = true;
        for pressed in [true, false] {
            render_preview(
                &mut app,
                &ctx,
                size,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(!app.preview_playing);
        assert!(app.preview_time > 0. && app.preview_time <= plan.seconds);
        let laser = plan.position_at(app.preview_time);
        assert!(
            (laser[0] - longest.1[0]).hypot(laser[1] - longest.1[1]) < 8.,
            "{laser:?} {:?}",
            longest.1
        );
        assert_eq!(app.doc, doc);
        assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
    }

    #[test]
    fn quality867_thumbnail_matches_layer_and_keeps_travel_and_power() {
        let color = [0, 130, 200];
        let raw = [0, 0, 0, 255, 255, 255, 255, 255];
        let selected = [preview::display_ink(255, true), preview::DISPLAY_TRAVEL].concat();
        let expected = [preview::layer_ink(color, 255), preview::DISPLAY_TRAVEL].concat();
        assert_eq!(
            &*thumbnail_pixels(&selected, &raw, Some(color), false),
            expected
        );
        assert_eq!(&*thumbnail_pixels(&selected, &raw, None, false), selected);
        let mut inverted = expected;
        invert_rgba(&mut inverted);
        assert_eq!(
            &*thumbnail_pixels(&selected, &raw, Some(color), true),
            inverted
        );
    }

    #[test]
    fn quality870_placed_crop_and_png_include_cuts_and_optional_parking() {
        use crate::processing::{placement::Placement, DailyRequest};
        let mut doc = crate::document::Document::default();
        doc.set_page_size([100.; 2]).unwrap();
        doc.add(
            "Outline",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [80., 80.],
        );
        let c = Arc::new(AtomicBool::new(false));
        let request = DailyRequest {
            scope: Default::default(),
            placement: Some(Placement {
                policy: Default::default(),
                initial_um: [0, 0],
                translation_um: [0, 0],
                anchor_target: None,
                finish_um: Some([350_000, 300_000]),
                workspace_mm: [400.; 2],
                signature: "crop".into(),
            }),
        };
        let result = preview::calculate_daily_with_progress(
            doc,
            Arc::clone(&c),
            &request,
            None,
            &mut |_| {},
        )
        .unwrap();
        let plan = &result.plan;
        let layers = preview_canvas::layers(&egui::Context::default(), &result.legend);
        let spans = Arc::new(preview::inspect::layer_spans(plan));
        for show_travel in [false, true] {
            let state = PreviewDisplayState {
                show_travel,
                ..Default::default()
            };
            let frame = preview_content(&result, result.display.bounds(show_travel));
            let view = saved_view(frame, &state, &layers, &spans).unwrap();
            let [l, b, r, t] = view.world;
            assert_eq!(r > 300., show_travel);
            let mut last = plan.initial_position;
            for i in 0..plan.count {
                let m = plan.motion(i).unwrap();
                if show_travel || m.power > 0 {
                    for pt in [last, m.end] {
                        let [x, y] = pt.map(|v| f64::from(v) / 1000.);
                        assert!(x >= l && x <= r && y >= b && y <= t);
                    }
                }
                last = m.end;
            }
            let pixels = preview::detail::render(plan, &view, &c).unwrap();
            let temp = tempfile::tempdir().unwrap();
            let file = temp.path().join("capture.png");
            let [w, h] = view.size.map(|v| v as usize);
            save_rgba_png(&file, &pixels, w, h).unwrap();
            let image = image::open(&file).unwrap().to_rgba8();
            for x in [10., 90.] {
                for y in [10., 90.] {
                    let sx = ((x - l) / (r - l) * w as f64) as u32;
                    let sy = ((t - y) / (t - b) * h as f64) as u32;
                    assert!((sx - 3..=sx + 3)
                        .any(|px| (sy - 3..=sy + 3)
                            .any(|py| image.get_pixel(px, py).0[..3]
                                != preview::DISPLAY_BACKGROUND[..3])));
                }
            }
        }
    }

    #[test]
    fn the_saved_image_keeps_the_view_colors_and_hidden_layers() {
        let ctx = egui::Context::default();
        let app = ready(&ctx);
        let result = app.preview.as_ref().unwrap();
        let plan = Arc::clone(&result.plan);
        let layers = preview_canvas::layers(&ctx, &result.legend);
        let spans = Arc::new(preview::inspect::layer_spans(&plan));
        let framed = [0., 0., plan.page[0], plan.page[1]];
        let mut state = PreviewDisplayState {
            show_travel: false,
            ..Default::default()
        };
        let view = saved_view(framed, &state, &layers, &spans).unwrap();
        assert!(view.size[0].max(view.size[1]) <= SAVED_SIDE as u32);
        assert!(view.size[0].max(view.size[1]) >= 1900);
        let marked = |view: &preview::detail::View| {
            preview::detail::render(&plan, view, &AtomicBool::new(false))
                .unwrap()
                .chunks_exact(4)
                .filter(|p| p[..3] != preview::DISPLAY_BACKGROUND[..3])
                .map(|p| [p[0], p[1], p[2]])
                .collect::<Vec<_>>()
        };
        let by_layer = marked(&view);
        assert!(!by_layer.is_empty());
        state.by_layer = false;
        let by_power = marked(&saved_view(framed, &state, &layers, &spans).unwrap());
        assert_ne!(by_layer, by_power);
        state.hidden = layers.iter().map(|layer| layer.id).collect();
        assert!(marked(&saved_view(framed, &state, &layers, &spans).unwrap()).is_empty());
    }

    #[test]
    fn the_narrow_window_hides_a_layer_from_its_menu() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let layer = app.preview.as_ref().unwrap().legend[0].layer;
        let doc = app.doc.clone();
        let size = Vec2::new(600., 640.);
        for _ in 0..3 {
            render_preview(&mut app, &ctx, size, vec![]);
        }
        let click = |app: &mut Studio, at: Pos2| {
            for pressed in [true, false] {
                render_preview(
                    app,
                    &ctx,
                    size,
                    vec![
                        egui::Event::PointerMoved(at),
                        egui::Event::PointerButton {
                            pos: at,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        let rect = |id: egui::Id| ctx.data(|d| d.get_temp::<Rect>(id)).unwrap();
        click(&mut app, rect(egui::Id::new("preview-layer-menu")).center());
        for _ in 0..3 {
            render_preview(&mut app, &ctx, size, vec![]);
        }
        let toggle = rect(egui::Id::new(("preview-layer-menu-toggle", layer)));
        click(&mut app, toggle.left_center() + Vec2::new(8., 0.));
        let state = ctx
            .data_mut(|d| d.get_temp::<PreviewDisplayState>(egui::Id::new("preview-display-state")))
            .unwrap();
        assert_eq!(state.hidden, vec![layer]);
        assert_eq!(app.doc, doc);
    }

    #[test]
    fn hiding_a_layer_changes_only_the_drawing() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let plan = Arc::clone(&app.preview.as_ref().unwrap().plan);
        let layer = app.preview.as_ref().unwrap().legend[0].layer;
        let doc = app.doc.clone();
        let size = Vec2::new(1000., 750.);
        for _ in 0..3 {
            render_preview(&mut app, &ctx, size, vec![]);
        }
        let toggle: Rect = ctx
            .data(|d| d.get_temp(egui::Id::new(("preview-layer-toggle", layer))))
            .unwrap();
        let at = toggle.left_center() + Vec2::new(8., 0.);
        for pressed in [true, false] {
            render_preview(
                &mut app,
                &ctx,
                size,
                vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let state = ctx
            .data_mut(|d| d.get_temp::<PreviewDisplayState>(egui::Id::new("preview-display-state")))
            .unwrap();
        assert_eq!(state.hidden, vec![layer]);
        assert_eq!(app.doc, doc);
        assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
    }

    #[test]
    fn fit_uses_available_space_with_a_margin_without_an_arbitrary_pixel_cap() {
        for crop in [
            Vec2::new(20., 10.),
            Vec2::new(1000., 700.),
            Vec2::new(1., 200.),
        ] {
            let view = Vec2::new(900., 500.);
            let size = crop * preview_fit_scale(view, crop);
            assert!(size.x <= view.x - 23.9 && size.y <= view.y - 23.9);
            assert!(
                (size.x - (view.x - 24.)).abs() < 0.01 || (size.y - (view.y - 24.)).abs() < 0.01
            );
        }
        assert!(preview_fit_scale(Vec2::new(900., 500.), Vec2::new(20., 10.)) > 2.);
    }

    #[test]
    fn locale_switch_preserves_reviewed_plan_buffers_and_playback_state() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let plan = Arc::clone(&app.preview.as_ref().unwrap().plan);
        let pixels = Arc::clone(&app.preview.as_ref().unwrap().display.power);
        app.preview_time = 1.25;
        app.preview_speed = 5.;
        let before = app.doc.clone();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 900.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.preview_contents(ctx, ui);
                    });
                },
            );
            assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
            assert!(Arc::ptr_eq(
                &app.preview.as_ref().unwrap().display.power,
                &pixels
            ));
            assert_eq!(app.preview_time, 1.25);
            assert_eq!(app.preview_speed, 5.);
            assert_eq!(app.doc, before);
        }
        assert_eq!(format_duration(&ctx, 125.), "Tempo stimato: 2:05");
        let fill = preview::LegendEntry {
            air_assist: false,
            layer: 1,
            layer_name: "Layer".into(),
            name: "Layer".into(),
            color: [0, 0, 0],
            mode: "Fill",
        };
        assert_eq!(
            preview_canvas::layers(&ctx, &[fill])[0].modes,
            ["Riempimento"]
        );
    }

    #[test]
    fn export_without_current_preview_has_bilingual_recovery_and_no_side_effects() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "The current Preview cannot be exported yet",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "L’anteprima corrente non può ancora essere esportata",
            ),
        ] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            let before = studio.doc.clone();

            studio.open_export_review();

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.export_review.is_none());
            assert!(studio.export_job.is_none());
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn many_layer_preview_keeps_footer_inside_small_and_normal_viewports() {
        for size in [Vec2::new(440., 420.), Vec2::new(760., 680.)] {
            let ctx = egui::Context::default();
            let mut app = ready(&ctx);
            app.preview.as_mut().unwrap().legend = (0..81)
                .map(|index| preview::LegendEntry {
                    air_assist: false,
                    layer: index,
                    layer_name: format!("Layer {index}"),
                    name: format!("Calibration row {index} column 10"),
                    color: [225, 42, 45],
                    mode: "Fill",
                })
                .collect();
            let plan_id = app.preview.as_ref().unwrap().plan.id.clone();
            let mut content_bottom = 0.;
            for _ in 0..5 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            app.preview_contents(ctx, ui);
                            content_bottom = ui.cursor().top();
                        });
                    },
                );
            }
            assert!(
                content_bottom <= size.y,
                "{size:?}: footer bottom {content_bottom}"
            );
            assert_eq!(app.preview.as_ref().unwrap().plan.id, plan_id);
        }
    }

    #[test]
    fn playback_advances_with_fractional_seek_in_embedded_fallback() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        let mut app = ready(&ctx);
        app.preview_playing = true;
        for i in 0..40 {
            let input = egui::RawInput {
                time: Some(i as f64 / 60.),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.preview_window(ctx));
        }
        assert!(
            app.preview_time > 0.4,
            "fractional time: {}",
            app.preview_time
        )
    }
    #[test]
    fn escape_closes_preview_without_changing_document() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        let mut app = ready(&ctx);
        app.preview_playing = true;
        let before = app.doc.clone();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.preview_window(ctx));
        assert!(!app.preview_open);
        assert!(!app.preview_playing);
        assert_eq!(app.doc, before);
        assert_eq!(app.preview_lifecycle.escape_close_requests, 1);
        assert!(!app.preview_lifecycle.currently_declared);
        assert_eq!(app.preview_lifecycle.last_open_transition, Some(1));
        assert_eq!(app.preview_lifecycle.last_closed_transition, Some(2));
    }

    #[test]
    fn canonical_close_preserves_document_and_records_one_transition() {
        let ctx = egui::Context::default();
        let mut app = ready(&ctx);
        let before = app.doc.clone();
        app.preview_lifecycle.declared();
        app.preview_playing = true;
        app.close_preview(&ctx);
        app.close_preview(&ctx);
        assert_eq!(app.doc, before);
        assert!(!app.preview_open);
        assert!(!app.preview_playing);
        assert!(!app.preview_lifecycle.currently_declared);
        assert_eq!(app.preview_lifecycle.last_open_transition, Some(1));
        assert_eq!(app.preview_lifecycle.last_closed_transition, Some(2));
    }

    #[test]
    fn lifecycle_counters_saturate_and_snapshot_is_bounded_data() {
        let mut lifecycle = PreviewLifecycle {
            declared_frames: u64::MAX,
            child_frames: u64::MAX,
            native_close_requests: u64::MAX,
            ..Default::default()
        };
        lifecycle.declared();
        lifecycle.child_frame(&egui::ViewportClass::Immediate);
        lifecycle.native_close_requests = lifecycle.native_close_requests.saturating_add(1);
        assert_eq!(lifecycle.declared_frames, u64::MAX);
        assert_eq!(lifecycle.child_frames, u64::MAX);
        assert_eq!(lifecycle.native_close_requests, u64::MAX);
        let snapshot = lifecycle.snapshot();
        assert_eq!(snapshot["last_viewport_class"], "Immediate");
        assert_eq!(snapshot["currently_declared"], true);
    }
    #[test]
    fn repeated_viewport_frame_time_does_not_double_advance_playback() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        let mut app = ready(&ctx);
        app.preview_playing = true;
        for time in [0., 0.1, 0.1, 0.2, 0.2] {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.preview_window(ctx));
        }
        assert!(
            (app.preview_time - 0.2).abs() < 1e-8,
            "A repeated viewport pass must not double-count elapsed time: {}",
            app.preview_time
        );
    }
    #[test]
    fn quality869_png_writes_do_not_truncate_original_hard_links() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.png");
        std::fs::write(&path, b"previous").unwrap();
        let other = dir.path().join("other.png");
        std::fs::hard_link(&path, &other).unwrap();
        save_rgba_png(&path, &[1, 2, 3, 255], 1, 1).unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"previous");
    }
    #[test]
    fn retained_preview_png_has_exact_dimensions() {
        let path = std::env::temp_dir().join(format!(
            "sparkline-preview-{}-{}.png",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let pixels = [9, 15, 17, 255, 225, 42, 45, 255];
        save_rgba_png(&path, &pixels, 2, 1).unwrap();
        let image = image::open(&path).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn quality869_png_partial_writes_cancellation_and_late_files_preserve_disk() {
        use crate::plan_export::DestinationReview;
        use std::{fs, io::Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.png");
        let empty = DestinationReview::capture(path.clone(), true).unwrap();
        let pixels = [1, 2, 3, 255];
        save_rgba_png(&path, &pixels, 1, 1).unwrap();
        let known = DestinationReview::capture(path.clone(), true).unwrap();
        let bytes = fs::read(&path).unwrap();
        let run = AtomicBool::new(false);
        for n in [0, 8, 36, bytes.len() - 1] {
            assert!(stage_png(&known, &run, |file| {
                file.write_all(&bytes[..n]).unwrap();
                Err("Injected PNG encoder failure".into())
            })
            .is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        assert!(write_preview_png(&known, &pixels, 1, 1, &AtomicBool::new(true)).is_err());
        assert!(write_preview_png(&empty, &pixels, 1, 1, &run).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(image::open(&path).unwrap().to_rgba8().as_raw(), &pixels);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
