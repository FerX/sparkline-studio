//! The Preview's layer panel and the marks drawn over the plan: sheet, scale,
//! cut numbers and the information under the pointer.
use super::localization::{text as tr, text_with};
use crate::preview::{self, inspect};
use crate::processing::Plan;
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

/// Width of the layer panel, and the narrowest window that still shows it.
pub(super) const PANEL_WIDTH: f32 = 240.;
/// Side of the icon buttons drawn over the plan.
const VIEW_BUTTON: f32 = 34.;
pub(super) const PANEL_FROM: f32 = 760.;

#[derive(Clone)]
pub(super) struct DisplayState {
    pub plan: String,
    pub show_travel: bool,
    pub shade_power: bool,
    pub by_layer: bool,
    pub invert: bool,
    pub numbers: bool,
    pub hidden: Vec<u64>,
    /// Set by the diagnostic bridge to open the narrow window's layer menu.
    pub reveal_layers: bool,
    pub fit: bool,
    pub zoom: f32,
    pub pan: Vec2,
}
impl Default for DisplayState {
    fn default() -> Self {
        Self {
            plan: String::new(),
            show_travel: true,
            shade_power: true,
            by_layer: true,
            invert: false,
            numbers: false,
            hidden: Vec::new(),
            reveal_layers: false,
            fit: true,
            zoom: 1.,
            pan: Vec2::ZERO,
        }
    }
}
impl DisplayState {
    /// Hidden layers belong to one plan: a new plan starts with all visible.
    pub fn follow(&mut self, plan: &str) {
        if self.plan != plan {
            self.plan = plan.to_owned();
            self.hidden.clear();
        }
    }
}

/// Millimetres of the plan to screen points, Y upwards.
#[derive(Clone, Copy)]
pub(super) struct Map {
    pub center_mm: [f64; 2],
    pub origin: Pos2,
    /// Screen points per millimetre.
    pub scale: f64,
}
impl Map {
    pub fn screen(&self, mm: [f64; 2]) -> Pos2 {
        Pos2::new(
            self.origin.x + ((mm[0] - self.center_mm[0]) * self.scale) as f32,
            self.origin.y - ((mm[1] - self.center_mm[1]) * self.scale) as f32,
        )
    }
    pub fn millimetres(&self, at: Pos2) -> [f64; 2] {
        [
            self.center_mm[0] + f64::from(at.x - self.origin.x) / self.scale,
            self.center_mm[1] - f64::from(at.y - self.origin.y) / self.scale,
        ]
    }
}

pub(super) fn clock(seconds: f64) -> String {
    let total = seconds.max(0.).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn rgb(color: [u8; 4], invert: bool) -> Color32 {
    let [r, g, b] = preview::display_rgb(color, invert);
    Color32::from_rgb(r, g, b)
}

/// The color a layer is drawn with in the current view.
pub(super) fn layer_color(color: [u8; 3], state: &DisplayState) -> Color32 {
    let ink = if state.by_layer {
        preview::layer_ink(color, 255)
    } else {
        preview::display_ink(255, state.shade_power)
    };
    rgb(ink, state.invert)
}

/// A readable length near a quarter of a hundred points: 1, 2 or 5 times a
/// power of ten.
fn scale_length(points_per_mm: f64) -> f64 {
    let wanted = 100. / points_per_mm;
    let base = 10_f64.powf(wanted.log10().floor());
    [5., 2., 1.]
        .into_iter()
        .map(|step| step * base)
        .find(|&length| length <= wanted)
        .unwrap_or(base)
}

pub(super) fn sheet_and_scale(
    ui: &Ui,
    viewport: Rect,
    map: Map,
    plan: &Plan,
    state: &DisplayState,
) {
    let painter = ui.painter().with_clip_rect(viewport);
    let ink = rgb([150, 163, 175, 255], state.invert);
    let line = Stroke::new(1., ink.gamma_multiply(0.7));
    let font = egui::TextStyle::Small.resolve(ui.style());
    // A placed plan uses machine coordinates: the Page outline would mislead.
    if !plan.is_placed() {
        let sheet = Rect::from_two_pos(map.screen([0., 0.]), map.screen(plan.page));
        painter.rect_stroke(sheet, 0., line, StrokeKind::Middle);
        painter.text(
            sheet.left_top() - Vec2::new(0., 3.),
            Align2::LEFT_BOTTOM,
            text_with(
                ui.ctx(),
                "preview_ui.page_size",
                &[
                    ("width", format!("{:.0}", plan.page[0])),
                    ("height", format!("{:.0}", plan.page[1])),
                ],
            ),
            font.clone(),
            ink,
        );
    }
    let length = scale_length(map.scale);
    if length.is_finite() && length > 0. {
        let width = (length * map.scale) as f32;
        let right = viewport.right_bottom() - Vec2::new(14., 12.);
        let left = right - Vec2::new(width, 0.);
        painter.line_segment([left, right], Stroke::new(1., ink));
        for end in [left, right] {
            painter.line_segment(
                [end - Vec2::new(0., 4.), end + Vec2::new(0., 4.)],
                Stroke::new(1., ink),
            );
        }
        let value = if length >= 1. {
            format!("{length:.0} mm")
        } else {
            format!("{length} mm")
        };
        painter.text(
            left.lerp(right, 0.5) - Vec2::new(0., 6.),
            Align2::CENTER_BOTTOM,
            value,
            font,
            ink,
        );
    }
}

pub(super) fn cut_numbers(
    ui: &Ui,
    viewport: Rect,
    map: Map,
    summary: &inspect::Summary,
    spans: &[(usize, usize, u64)],
    state: &DisplayState,
) {
    let painter = ui.painter().with_clip_rect(viewport);
    let font = egui::TextStyle::Small.resolve(ui.style());
    for (number, (index, start)) in summary.cuts.iter().enumerate() {
        if inspect::layer_at(spans, *index).is_some_and(|layer| state.hidden.contains(&layer)) {
            continue;
        }
        let at = map.screen(start.map(|v| f64::from(v) / 1000.));
        painter.circle(
            at,
            9.,
            Color32::from_rgb(41, 50, 58),
            Stroke::new(1., Color32::from_rgb(150, 163, 175)),
        );
        painter.text(
            at,
            Align2::CENTER_CENTER,
            number + 1,
            font.clone(),
            Color32::WHITE,
        );
    }
}

/// The card beside the pointer describing the motion under it.
pub(super) fn pointer_card(
    ui: &Ui,
    viewport: Rect,
    map: Map,
    pointer: Pos2,
    hit: &inspect::Hit,
    layer_name: Option<&str>,
) {
    let ctx = ui.ctx();
    let mut lines = vec![text_with(
        ctx,
        "preview_ui.hover_position",
        &[
            ("x", format!("{:.2}", hit.point_mm[0])),
            ("y", format!("{:.2}", hit.point_mm[1])),
        ],
    )];
    let feed = format!("{:.0}", hit.feed_mm_min);
    if hit.power_percent > 0. {
        lines.push(text_with(
            ctx,
            "preview_ui.hover_cut",
            &[("feed", feed), ("power", hit.power_percent.to_string())],
        ));
        if let Some(name) = layer_name {
            lines.push(text_with(
                ctx,
                "preview_ui.hover_layer",
                &[("name", name.to_owned()), ("pass", hit.pass.to_string())],
            ));
        }
    } else {
        lines.push(text_with(ctx, "preview_ui.hover_travel", &[("feed", feed)]));
    }
    lines.push(text_with(
        ctx,
        "preview_ui.hover_jump",
        &[("time", clock(hit.seconds))],
    ));
    let painter = ui.painter().with_clip_rect(viewport);
    painter.circle_stroke(
        map.screen(hit.point_mm),
        4.,
        Stroke::new(1.5, Color32::WHITE),
    );
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = painter.layout_no_wrap(lines.join("\n"), font, Color32::WHITE);
    let size = galley.size() + Vec2::splat(16.);
    let mut corner = pointer + Vec2::new(16., 14.);
    if corner.x + size.x > viewport.right() {
        corner.x = pointer.x - 16. - size.x;
    }
    if corner.y + size.y > viewport.bottom() {
        corner.y = pointer.y - 14. - size.y;
    }
    let card = Rect::from_min_size(corner.max(viewport.min), size);
    painter.rect(
        card,
        4.,
        Color32::from_rgb(38, 44, 51),
        Stroke::new(1., Color32::from_rgb(89, 189, 244)),
        StrokeKind::Inside,
    );
    painter.galley(card.min + Vec2::splat(8.), galley, Color32::WHITE);
    #[cfg(test)]
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("preview-pointer-card"), lines));
}

/// One layer of the plan, in the order its first stage appears in the legend.
pub(super) struct PanelLayer {
    pub id: u64,
    pub name: String,
    pub color: [u8; 3],
    pub modes: Vec<String>,
}

pub(super) fn layers(ctx: &egui::Context, legend: &[preview::LegendEntry]) -> Vec<PanelLayer> {
    let mut layers: Vec<PanelLayer> = Vec::new();
    for entry in legend {
        let mode = match entry.mode {
            "Line" => tr(ctx, "mode_line"),
            "Image" => tr(ctx, "mode_image"),
            "Fill" => tr(ctx, "mode_fill"),
            "Fill + line" => tr(ctx, "preview_ui.fill_line"),
            other => other.to_owned(),
        };
        match layers.iter_mut().find(|layer| layer.id == entry.layer) {
            Some(layer) => {
                if !layer.modes.contains(&mode) {
                    layer.modes.push(mode);
                }
            }
            None => layers.push(PanelLayer {
                id: entry.layer,
                name: if entry.air_assist {
                    format!("{} · {}", entry.layer_name, tr(ctx, "auto.short"))
                } else {
                    entry.layer_name.clone()
                },
                color: entry.color,
                modes: vec![mode],
            }),
        }
    }
    layers
}

/// A review note in the upper left corner of the drawing, clear of the view
/// buttons on the right. It informs and never blocks.
pub(super) fn drawing_note(ui: &mut Ui, viewport: Rect, text: String) {
    let amber = Color32::from_rgb(255, 176, 64);
    let width = (viewport.width() - 3. * (VIEW_BUTTON + 6.) - 32.).clamp(160., 520.);
    let painter = ui.painter().with_clip_rect(viewport);
    let galley = painter.layout(
        text.clone(),
        egui::TextStyle::Body.resolve(ui.style()),
        amber,
        width,
    );
    let card = Rect::from_min_size(
        viewport.min + Vec2::splat(8.),
        galley.size() + Vec2::splat(16.),
    );
    // The drawing stays dark in both themes, so the note has its own colors.
    painter.rect(
        card,
        4.,
        Color32::from_rgb(38, 44, 51),
        Stroke::new(1., amber),
        StrokeKind::Inside,
    );
    painter.galley(card.min + Vec2::splat(8.), galley, amber);
    ui.interact(card, ui.id().with("preview-drawing-note"), Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &text));
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new("preview-drawing-note"), card));
}

/// The commands that act on the drawing, as icons in its upper right corner.
/// Returns whether Fit and Save image were chosen.
pub(super) fn view_buttons(ui: &mut Ui, viewport: Rect, can_save: bool) -> (bool, bool) {
    let ctx = ui.ctx().clone();
    let button = |ui: &mut Ui, slot: f32, icon: &str, label: String, enabled: bool| {
        let right = viewport.right() - 8. - slot * (VIEW_BUTTON + 6.);
        let rect = Rect::from_min_size(
            Pos2::new(right - VIEW_BUTTON, viewport.top() + 8.),
            Vec2::splat(VIEW_BUTTON),
        );
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, ui.id().with(("preview-view-button", icon)), sense);
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &label));
        // The drawing stays dark in both themes, so the chip has its own colors.
        let accent = Color32::from_rgb(89, 189, 244);
        let (stroke, ink) = if !enabled {
            (
                Color32::from_rgb(70, 78, 86),
                Color32::from_rgb(110, 118, 126),
            )
        } else if response.hovered() || response.has_focus() {
            (accent, Color32::WHITE)
        } else {
            (
                Color32::from_rgb(108, 114, 121),
                Color32::from_rgb(226, 229, 233),
            )
        };
        ui.painter().rect(
            rect,
            4.,
            Color32::from_rgb(38, 44, 51),
            Stroke::new(1., stroke),
            StrokeKind::Inside,
        );
        super::icons::paint(
            ui,
            icon,
            Rect::from_center_size(rect.center(), Vec2::splat(20.)),
            ink,
        );
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(egui::Id::new(("preview-view-button", icon)), rect));
        response
            .on_hover_text(&label)
            .on_disabled_hover_text(&label)
            .clicked()
    };
    // Slots count from the right edge: Fit stays leftmost.
    let save = button(ui, 0., "save", tr(&ctx, "preview_ui.save_image"), can_save);
    let fit = button(ui, 1., "fit-all", tr(&ctx, "preview_ui.fit"), true);
    (fit, save)
}

fn swatch(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.), Sense::hover());
    ui.painter().rect_filled(rect, 3., color);
}

/// The dashed mark that stands for laser-off moves.
fn travel_swatch(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.), Sense::hover());
    for start in [0., 5.5, 11.] {
        ui.painter().line_segment(
            [
                Pos2::new(rect.left() + start, rect.center().y),
                Pos2::new(
                    (rect.left() + start + 3.).min(rect.right()),
                    rect.center().y,
                ),
            ],
            Stroke::new(2., color),
        );
    }
}

/// A caption at the left and its value against the right edge.
fn value_row(ui: &mut Ui, caption: impl Into<egui::WidgetText>, value: egui::RichText) {
    ui.horizontal(|ui| {
        ui.label(caption);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(value);
        });
    });
}

/// One visible-or-hidden entry: mark, name and time above, detail and length
/// below, aligned under the name.
struct Entry<'a> {
    name: &'a str,
    detail: &'a str,
    hover: String,
    values: Option<(f64, f64)>,
}

fn entry(
    ui: &mut Ui,
    shown: &mut bool,
    mark: impl FnOnce(&mut Ui),
    entry: Entry<'_>,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let mut changed = None;
    let time = entry
        .values
        .map_or_else(|| "…".to_owned(), |(seconds, _)| clock(seconds));
    let length = entry.values.map_or_else(
        || "…".to_owned(),
        |(_, length)| {
            text_with(
                &ctx,
                "preview_ui.length",
                &[("distance", format!("{length:.0}"))],
            )
        },
    );
    let mut indent = 0.;
    ui.horizontal(|ui| {
        let start = ui.cursor().left();
        let toggle = ui.checkbox(shown, "").on_hover_text(&entry.hover);
        follow_focus(&toggle);
        mark(ui);
        indent = ui.cursor().left() - start;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(time);
            let name = ui
                .with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(super::typography::emphasis(ui, entry.name)).truncate())
                })
                .inner;
            changed = Some(toggle.labelled_by(name.id));
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.weak(entry.detail);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(length);
        });
    });
    changed.expect("the row always adds its checkbox")
}

/// Where the panel does not fit, the layers are switched from a menu.
pub(super) fn layer_menu(ui: &mut Ui, layers: &[PanelLayer], state: &mut DisplayState) {
    let ctx = ui.ctx().clone();
    let hidden = layers
        .iter()
        .filter(|layer| state.hidden.contains(&layer.id))
        .count();
    let title = if hidden == 0 {
        tr(&ctx, "preview_ui.layers")
    } else {
        text_with(
            &ctx,
            "preview_ui.layers_shown",
            &[
                ("shown", (layers.len() - hidden).to_string()),
                ("total", layers.len().to_string()),
            ],
        )
    };
    let popup = ui.make_persistent_id("preview-layer-menu");
    let open = ui.button(title);
    if open.clicked() || std::mem::take(&mut state.reveal_layers) {
        ui.memory_mut(|memory| memory.toggle_popup(popup));
    }
    #[cfg(test)]
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("preview-layer-menu"), open.rect));
    egui::popup::popup_above_or_below_widget(
        ui,
        popup,
        &open,
        egui::AboveOrBelow::Above,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(200.);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            egui::ScrollArea::vertical()
                .id_salt("preview-layer-menu-list")
                .max_height(220.)
                .show(ui, |ui| {
                    for layer in layers {
                        let mut shown = !state.hidden.contains(&layer.id);
                        ui.push_id(layer.id, |ui| {
                            ui.horizontal(|ui| {
                                let toggle = ui
                                    .checkbox(&mut shown, "")
                                    .on_hover_text(tr(&ctx, "preview_ui.view_only"));
                                swatch(ui, layer_color(layer.color, state));
                                let name = ui.label(&layer.name);
                                let toggle = toggle.labelled_by(name.id);
                                #[cfg(test)]
                                ctx.data_mut(|data| {
                                    data.insert_temp(
                                        egui::Id::new(("preview-layer-menu-toggle", layer.id)),
                                        toggle.rect,
                                    )
                                });
                                if toggle.changed() {
                                    if shown {
                                        state.hidden.retain(|id| *id != layer.id);
                                    } else {
                                        state.hidden.push(layer.id);
                                    }
                                }
                            });
                        });
                    }
                });
        },
    );
}

fn follow_focus(response: &egui::Response) {
    if response.gained_focus() {
        response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
}

/// Display choices shared by the panel and the narrow window's toolbar.
pub(super) fn view_options(
    ui: &mut Ui,
    state: &mut DisplayState,
    summary: Option<&inspect::Summary>,
) {
    let ctx = ui.ctx().clone();
    super::form_controls::toolbar_row(ui, |ui| {
        ui.label(tr(&ctx, "preview_ui.colors"));
        // Both choices keep a frame, so the unselected one reads as a button.
        for (by_layer, key) in [
            (true, "preview_ui.colors_layer"),
            (false, "preview_ui.colors_power"),
        ] {
            let choice = if state.by_layer == by_layer {
                // White on the accent reads in both themes.
                let text = egui::RichText::new(tr(&ctx, key)).color(Color32::WHITE);
                egui::Button::new(text)
                    .fill(super::BLUE)
                    .stroke(Stroke::new(1., super::BLUE))
                    .selected(true)
            } else {
                egui::Button::new(tr(&ctx, key))
            };
            let option = ui.add(choice);
            follow_focus(&option);
            if option.clicked() {
                state.by_layer = by_layer;
            }
        }
    });
    if !state.by_layer {
        follow_focus(
            &ui.checkbox(&mut state.shade_power, tr(&ctx, "preview_ui.power"))
                .on_hover_text(tr(&ctx, "preview_ui.power_help")),
        );
    }
    let too_many = summary.is_some_and(|summary| summary.too_many_cuts);
    follow_focus(
        &ui.add_enabled(
            !too_many,
            egui::Checkbox::new(&mut state.numbers, tr(&ctx, "preview_ui.numbers")),
        )
        .on_disabled_hover_text(tr(&ctx, "preview_ui.numbers_too_many")),
    );
    follow_focus(
        &ui.checkbox(&mut state.invert, tr(&ctx, "preview_ui.invert"))
            .on_hover_text(tr(&ctx, "preview_ui.invert_help")),
    );
}

pub(super) struct PanelInput<'a> {
    pub plan: &'a Plan,
    pub layers: &'a [PanelLayer],
    pub summary: Option<&'a inspect::Summary>,
    pub elapsed_ms: f64,
    pub offline: &'a str,
}

/// Space between the panel's groups; rows inside a group stay close.
const GROUP_GAP: f32 = 10.;

fn group(ui: &mut Ui, title: &str) {
    ui.add_space(GROUP_GAP);
    ui.separator();
    ui.add_space(GROUP_GAP - 4.);
    super::form_controls::section_title(ui, tr(ui.ctx(), title));
    ui.add_space(2.);
}

pub(super) fn panel(ui: &mut Ui, input: PanelInput<'_>, state: &mut DisplayState) {
    let ctx = ui.ctx().clone();
    egui::ScrollArea::vertical()
        .id_salt("preview-layer-panel")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8., 4.);
            super::form_controls::compact_fields(ui);
            // Values stop short of the floating scroll bar.
            ui.set_max_width(ui.available_width() - 6.);
            super::form_controls::section_title(ui, tr(&ctx, "preview_ui.layers"));
            ui.add_space(2.);
            for layer in input.layers {
                ui.push_id(layer.id, |ui| {
                    let mut shown = !state.hidden.contains(&layer.id);
                    let color = layer_color(layer.color, state);
                    let values = input.summary.map(|summary| {
                        summary
                            .layers
                            .iter()
                            .find(|total| total.layer == layer.id)
                            .map_or((0., 0.), |total| (total.seconds, total.length_mm))
                    });
                    let modes = layer.modes.join(", ");
                    let toggle = entry(
                        ui,
                        &mut shown,
                        |ui| swatch(ui, color),
                        Entry {
                            name: &layer.name,
                            detail: &modes,
                            hover: tr(&ctx, "preview_ui.view_only"),
                            values,
                        },
                    );
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new(("preview-layer-toggle", layer.id)),
                            toggle.rect,
                        )
                    });
                    if toggle.changed() {
                        if shown {
                            state.hidden.retain(|id| *id != layer.id);
                        } else {
                            state.hidden.push(layer.id);
                        }
                    }
                    ui.add_space(6.);
                });
            }
            let [r, g, b] = preview::display_rgb(preview::DISPLAY_TRAVEL, state.invert);
            entry(
                ui,
                &mut state.show_travel,
                |ui| travel_swatch(ui, Color32::from_rgb(r, g, b)),
                Entry {
                    name: &tr(&ctx, "preview_ui.travel_name"),
                    detail: &tr(&ctx, "preview_ui.travel_detail"),
                    hover: tr(&ctx, "preview_ui.travel"),
                    values: input
                        .summary
                        .map(|summary| (summary.travel_seconds, summary.travel_mm)),
                },
            );
            group(ui, "preview_ui.totals");
            value_row(
                ui,
                tr(&ctx, "preview_ui.total_time"),
                super::typography::emphasis(ui, clock(input.plan.seconds)),
            );
            value_row(
                ui,
                tr(&ctx, "preview_ui.total_cut"),
                egui::RichText::new(text_with(
                    &ctx,
                    "preview_ui.length",
                    &[("distance", format!("{:.0}", input.plan.powered_length_mm))],
                )),
            );
            ui.add_space(2.);
            super::form_controls::note(ui, tr(&ctx, "preview_ui.no_acceleration"));
            if !input.plan.is_placed() {
                ui.small(tr(&ctx, "preview_ui.assumed_start"))
                    .on_hover_text(tr(&ctx, "preview_ui.assumed_start_help"));
            }
            group(ui, "preview_ui.view");
            view_options(ui, state, input.summary);
            ui.add_space(GROUP_GAP);
            ui.separator();
            let details = egui::CollapsingHeader::new(tr(&ctx, "preview_ui.details"))
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(text_with(
                        &ctx,
                        "preview_ui.plan_details",
                        &[
                            ("count", input.plan.count.to_string()),
                            ("elapsed", format!("{:.0}", input.elapsed_ms)),
                            ("id", input.plan.id.chars().take(12).collect()),
                        ],
                    ));
                    ui.small(tr(&ctx, "preview_ui.plan_help"));
                    ui.small(input.offline);
                    ui.add_space(4.);
                });
            let header = &details.header_response;
            // The final animation frame can reveal another line. Follow it once,
            // then leave scrolling under the user's control.
            let opened = ui.data_mut(|data| {
                let previous = data.get_temp_mut_or_default::<bool>(header.id.with("fully-open"));
                let was_open = std::mem::replace(previous, details.fully_open());
                !was_open && details.fully_open()
            });
            #[cfg(test)]
            if details.fully_open() {
                let bottom = details.body_response.as_ref().unwrap().rect.bottom();
                let limit = ui.clip_rect().bottom();
                ui.data_mut(|d| {
                    d.insert_temp(egui::Id::new("preview-details-limits"), (bottom, limit))
                });
            }
            if header.gained_focus() || header.clicked() || opened {
                let area = details
                    .body_response
                    .as_ref()
                    .map_or(header.rect, |body| header.rect.union(body.rect));
                ui.scroll_to_rect_animation(
                    area,
                    Some(egui::Align::TOP),
                    egui::style::ScrollAnimation::none(),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation805_pointer_card_reports_actual_fractional_cut_power() {
        let ctx = egui::Context::default();
        let hit = inspect::Hit {
            index: 1,
            seconds: 1.,
            point_mm: [10., 20.],
            feed_mm_min: 1000.,
            power_percent: 0.4,
            pass: 1,
            layer: Some(0),
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let map = Map {
                    center_mm: hit.point_mm,
                    origin: ui.max_rect().center(),
                    scale: 1.,
                };
                pointer_card(ui, ui.max_rect(), map, map.origin, &hit, Some("C00"));
            });
        });
        let lines: Vec<String> = ctx
            .data(|d| d.get_temp(egui::Id::new("preview-pointer-card")))
            .unwrap();
        assert!(lines.iter().any(|line| line.contains("0.4%")), "{lines:?}");
    }

    #[test]
    fn the_map_is_reversible_and_the_scale_bar_uses_readable_lengths() {
        let map = Map {
            center_mm: [120., 90.],
            origin: Pos2::new(400., 300.),
            scale: 2.5,
        };
        let at = map.screen([10., 20.]);
        let back = map.millimetres(at);
        assert!((back[0] - 10.).abs() < 1e-3 && (back[1] - 20.).abs() < 1e-3);
        // Y grows upwards in the plan.
        assert!(map.screen([10., 30.]).y < at.y);
        for (scale, expected) in [(2.5, 20.), (1., 100.), (0.4, 200.), (40., 2.), (400., 0.2)] {
            assert!((scale_length(scale) - expected).abs() < 1e-9, "{scale}");
        }
        let mut state = DisplayState::default();
        state.follow("a");
        state.hidden.push(7);
        state.follow("a");
        assert_eq!(state.hidden, vec![7]);
        state.follow("b");
        assert!(state.hidden.is_empty());
    }
}
