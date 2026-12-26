use super::*;
use crate::app::{
    editor_footer::EditorFooter, numeric_stepper::DragValue, typography, ui as theme,
};
use crate::camera::optics::Model;
use egui::{Align2, FontId, Pos2, Stroke};

pub(super) fn icon(ui: &Ui, p: Pos2, color: Color32) {
    let frame = Rect::from_center_size(p + egui::vec2(0., 1.), Vec2::new(17., 12.));
    let pen = Stroke::new(1.5, color);
    ui.painter()
        .rect_stroke(frame, 2., pen, egui::StrokeKind::Inside);
    ui.painter().circle_stroke(frame.center(), 3.3, pen);
    ui.painter().hline((p.x - 3.)..=(p.x + 3.), p.y - 6., pen);
}
pub(super) fn button(ui: &mut Ui, label: &str) -> bool {
    ui.add_sized(
        [ui.available_width(), form_controls::ACTION_HEIGHT],
        egui::Button::new(label),
    )
    .clicked()
}
fn row(ui: &mut Ui, name: &str, value: String) {
    ui.horizontal(|ui| {
        ui.label(name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(typography::emphasis(ui, value));
        });
    });
}
pub(super) fn measure(ui: &mut Ui, label: &str, n: &mut f64, lo: f64, hi: f64, unit: &str) -> bool {
    ui.horizontal(|ui| {
        let name = ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_sized(
                [108., form_controls::FIELD_HEIGHT],
                DragValue::new(n)
                    .speed(0.25)
                    .range(lo..=hi.max(lo))
                    .fixed_decimals(1)
                    .suffix(unit)
                    .labelled_by(name.id, label.to_owned()),
            )
            .changed()
        })
        .inner
    })
    .inner
}
#[cfg(debug_assertions)]
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let old = *value;
    ui.horizontal(|ui| {
        let caption = ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let combo = egui::ComboBox::from_id_salt(label)
                .width(138.)
                .selected_text(options.iter().find(|x| x.0 == old).map_or("", |x| x.1))
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for (v, label) in options {
                        chosen |= ui.selectable_value(value, *v, *label).clicked();
                    }
                    chosen
                });
            form_controls::finish_combo_choice(
                combo,
                caption.id,
                options.iter().find(|x| x.0 == *value).map_or("", |x| x.1),
            );
        })
    });
    old != *value
}
fn accent(ui: &Ui) -> Color32 {
    if theme::high_contrast(ui.ctx()) {
        ui.visuals().text_color()
    } else if ui.visuals().dark_mode {
        ui.visuals().hyperlink_color
    } else {
        form_controls::LIGHT_CONTROL_BLUE
    }
}
fn warning(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        theme::CREATE_ORANGE
    } else {
        theme::LIGHT_WARNING
    }
}
pub(super) fn reason(e: Fault) -> &'static str {
    match e {
        Fault::InvalidTarget => "cam.bad_target",
        Fault::Dimensions => "cam.dimensions",
        Fault::Cancelled => "cam.cancelled",
        Fault::Busy => "cam.busy",
        Fault::Unavailable => "cam.no_device",
        Fault::Timeout => "cam.timeout",
        Fault::Format => "cam.format",
        Fault::Permission => "cam.permission",
        Fault::Stale => "cam.stale",
        Fault::Inaccurate => "cam.rejected",
        Fault::Storage => "cam.storage",
    }
}

impl Editor {
    fn banner(&self, ui: &mut Ui, title: &str) {
        let t = |k| text(ui.ctx(), k);
        let source = t(self.setup.source.title());
        let names = ["cam.source", "cam.lens", "cam.plane", "cam.review"].map(t);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(
                Vec2::splat(form_controls::FIELD_HEIGHT),
                egui::Sense::hover(),
            );
            icon(ui, r.center(), accent(ui));
            ui.heading(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let color = if self.setup.source.virtualized() {
                    warning(ui)
                } else {
                    accent(ui)
                };
                ui.label(typography::emphasis(ui, source).color(color));
            });
        });
        ui.add_space(4.);
        let (bar, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), form_controls::ACTION_HEIGHT),
            egui::Sense::hover(),
        );
        let w = bar.width() / 4.;
        for (i, name) in names.iter().enumerate() {
            let active = self.step as usize == i;
            let rect = Rect::from_min_size(
                bar.min + Vec2::new(w * i as f32, 0.),
                Vec2::new(w - 2., bar.height()),
            );
            let tint = if active {
                accent(ui)
            } else {
                ui.visuals().text_color()
            };
            if active {
                ui.painter()
                    .rect_filled(rect, 3., tint.gamma_multiply(0.14));
            }
            ui.painter().hline(
                rect.x_range(),
                rect.bottom(),
                Stroke::new(
                    if active { 2. } else { 1. },
                    if active {
                        tint
                    } else {
                        ui.visuals().widgets.noninteractive.bg_stroke.color
                    },
                ),
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                format!("{}   {name}", i + 1),
                FontId::proportional(typography::BODY_SIZE),
                tint,
            );
        }
        ui.add_space(7.);
    }
    fn image(&self, ui: &mut Ui, area: Rect) {
        let ctx = ui.ctx();
        let fill = ui.visuals().extreme_bg_color;
        let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        painter.rect_filled(area, 5., fill);
        let label = if self.worker.busy() {
            text(ctx, "cam.busy")
        } else if let Some(pic) = &self.picture {
            let [w, h] = pic.texture.size();
            let [a, b] = pic.frame.original;
            if [a as usize, b as usize] == [w, h] {
                format!("{w} × {h} px    ·    {}", pic.time)
            } else {
                format!("{a} × {b} → {w} × {h} px")
            }
        } else {
            text(ctx, "cam.local")
        };
        let slot = Rect::from_min_max(
            area.min,
            area.max - Vec2::new(0., form_controls::FIELD_HEIGHT),
        )
        .shrink(6.);
        let color = ui.visuals().text_color();
        painter.text(
            egui::pos2(area.center().x, area.bottom() - 14.),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.),
            color,
        );
        if self.worker.busy() {
            ui.put(
                Rect::from_center_size(slot.center(), Vec2::splat(28.)),
                egui::Spinner::new(),
            );
            return;
        }
        if let Some(pic) = &self.picture {
            let s = pic.texture.size_vec2();
            let fit = (slot.width() / s.x).min(slot.height() / s.y);
            let dst = Rect::from_center_size(slot.center(), s * fit);
            painter.image(
                pic.texture.id(),
                dst,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                Color32::WHITE,
            );
            if matches!(self.step, Stage::Lens | Stage::Plane) {
                if let Some(lens) = &self.lens {
                    for (i, [x, y]) in lens.optics.marks().iter().enumerate() {
                        let c = dst.min + Vec2::new(*x as f32 + 0.5, *y as f32 + 0.5) * fit;
                        let check = target::check_point(i);
                        if self.step == Stage::Plane && !check {
                            continue;
                        }
                        painter.circle_stroke(
                            c,
                            if check { 9. } else { 7. },
                            Stroke::new(
                                1.5,
                                if check {
                                    theme::CREATE_ORANGE
                                } else {
                                    form_controls::LIGHT_CONTROL_BLUE
                                },
                            ),
                        );
                        painter.circle_filled(c, 1.3, Color32::WHITE);
                    }
                }
            }
        } else if matches!(self.step, Stage::Lens | Stage::Plane) {
            let side = slot.width().min(slot.height()) * 0.78;
            let board = Rect::from_center_size(slot.center(), Vec2::splat(side));
            painter.rect_filled(board, 2., Color32::WHITE);
            for i in 0..25 {
                let [x, y] = target::point(i);
                painter.circle_filled(
                    board.min + Vec2::new(x as f32, y as f32) * side,
                    side * 0.016,
                    match i {
                        0 => theme::DELETE_RED,
                        4 => Color32::DARK_GREEN,
                        _ => form_controls::LIGHT_CONTROL_BLUE,
                    },
                );
            }
        } else {
            icon(ui, slot.center() - Vec2::new(0., 16.), accent(ui));
            painter.text(
                slot.center() + Vec2::new(0., 14.),
                Align2::CENTER_CENTER,
                text(ctx, "cam.empty"),
                FontId::proportional(typography::BODY_SIZE),
                color,
            );
        }
    }

    fn sources(&mut self, ui: &mut Ui) -> Action {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        let mut action = Action::None;
        form_controls::section_title(ui, t("cam.pick"));
        ui.horizontal(|ui| {
            for source in [
                Source::Webcam,
                Source::File,
                #[cfg(debug_assertions)]
                Source::Simulation,
            ] {
                if ui
                    .selectable_value(&mut self.setup.source, source, t(source.title()))
                    .changed()
                {
                    self.devices.clear();
                    self.setup.device = None;
                    action = Action::Change
                }
            }
        });
        match self.setup.source {
            Source::File => {
                ui.label(t("cam.files"));
            }
            Source::Webcam => {
                if button(ui, &t("cam.find")) {
                    action = Action::Scan
                }
                if !self.devices.is_empty() {
                    let current = self
                        .setup
                        .device
                        .as_ref()
                        .map(|d| d.label.clone())
                        .unwrap_or_else(|| t("cam.select"));
                    let combo = egui::ComboBox::from_id_salt("camera-device")
                        .width(ui.available_width())
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            let mut chosen = false;
                            for (i, d) in self.devices.iter().enumerate() {
                                let item = ui.selectable_value(
                                    &mut self.setup.device,
                                    Some(d.clone()),
                                    format!("{} · {}", i + 1, &d.label),
                                );
                                chosen |= item.clicked();
                                if item.changed() {
                                    action = Action::Change
                                }
                            }
                            chosen
                        });
                    form_controls::finish_named_combo_choice(combo, &t("cam.webcam"), &current);
                }
                if self.setup.device.is_some() && button(ui, &t("cam.peek")) {
                    action = Action::Refresh
                }
                ui.label(t("cam.still"));
            }
            #[cfg(debug_assertions)]
            Source::Simulation => {
                use crate::camera::simulator::Lens;
                let s = &mut self.setup.scene;
                let mut changed = choice(
                    ui,
                    &t("cam.subject"),
                    &mut s.subject,
                    &[
                        (Subject::Wood, &t("cam.wood")),
                        (Subject::Acrylic, &t("cam.acrylic")),
                        (Subject::Card, &t("cam.card")),
                        (Subject::Batch, &t("cam.copies")),
                        (Subject::Scrap, &t("cam.stock")),
                        (Subject::Print, &t("cam.print_cut")),
                    ],
                );
                changed |= choice(
                    ui,
                    &t("cam.lens"),
                    &mut s.lens,
                    &[
                        (Lens::Normal, &t("cam.normal")),
                        (Lens::Wide, &t("cam.wide")),
                        (Lens::Fish, "Fisheye"),
                    ],
                );
                changed |= choice(
                    ui,
                    &t("cam.resolution"),
                    &mut s.size,
                    &[
                        ([1280, 960], "1280 × 960"),
                        ([1920, 1080], "1920 × 1080"),
                        ([3840, 2160], "3840 × 2160"),
                    ],
                );
                changed |= measure(ui, &t("cam.height"), &mut s.height, 100., 2000., " mm");
                changed |= measure(ui, &t("cam.angle"), &mut s.tilt, -25., 25., "°");
                changed |= ui.checkbox(&mut s.shadows, t("cam.shadow")).changed();
                if changed {
                    action = Action::Change
                }
            }
        }
        if (self.setup.source.virtualized() || self.setup.device.is_some())
            && button(ui, &t("cam.live_start"))
        {
            action = Action::Monitor;
        }
        ui.separator();
        form_controls::section_title(ui, t("cam.surface"));
        let mut changed = false;
        for (i, key) in ["cam.width", "cam.length"].iter().enumerate() {
            changed |= measure(
                ui,
                &t(key),
                &mut self.setup.area.mm[i],
                20.,
                self.basis.bed[i].min(3000.),
                " mm",
            );
        }
        let max = if self.setup.source.virtualized() {
            50.
        } else {
            500.
        };
        changed |= measure(
            ui,
            &t("cam.top"),
            &mut self.setup.area.top_mm,
            0.,
            max,
            " mm",
        );
        if changed {
            action = Action::Change
        }
        ui.label(t("cam.origin"));
        if self.setup.source == Source::Webcam
            && self.setup.key(&self.basis).is_some()
            && button(ui, &t("cam.reuse"))
        {
            action = Action::Recall
        }
        action
    }

    fn details(&mut self, ui: &mut Ui) -> Action {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        let mut action = Action::None;
        let area = self.setup.area;
        let dim = format!("{} × {} mm", area.mm[0], area.mm[1]);
        match self.step {
            Stage::Source => return self.sources(ui),
            Stage::Lens => {
                form_controls::section_title(ui, t("cam.prepare"));
                row(ui, &t("cam.surface"), dim);
                row(ui, &t("cam.top"), format!("{} mm", area.top_mm));
                ui.label(t(if self.setup.source.virtualized() {
                    "cam.target_virtual"
                } else {
                    "cam.target_help"
                }));
                if !self.setup.source.virtualized() {
                    if button(ui, &t("cam.print")) {
                        action = Action::Print
                    }
                    if button(
                        ui,
                        &t(if self.setup.source == Source::File {
                            "cam.pick_target"
                        } else {
                            "cam.capture_target"
                        }),
                    ) {
                        action = Action::Refresh
                    }
                }
                if let Some(lens) = &self.lens {
                    ui.separator();
                    form_controls::section_title(ui, t("cam.detected"));
                    row(
                        ui,
                        &t("cam.model"),
                        match lens.optics.model() {
                            Model::Division(_) => t("cam.radial"),
                            Model::Equidistant(_) => t("cam.equidistant"),
                        },
                    );
                    row(ui, "RMS", format!("{:.2} px", lens.rms_px));
                    row(ui, &t("cam.max"), format!("{:.2} px", lens.max_px));
                    ui.label(t("cam.independent"));
                }
            }
            Stage::Plane => {
                if let Some(a) = self.plane.as_ref() {
                    form_controls::section_title(ui, t("cam.verify"));
                    row(ui, &t("cam.surface"), dim);
                    row(ui, &t("cam.top"), format!("{} mm", area.top_mm));
                    ui.label(t("cam.deviation"));
                    let width = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
                    for row in a.offsets.chunks_exact(3) {
                        ui.horizontal(|ui| {
                            for [dx, dy] in row {
                                let e = dx.hypot(*dy);
                                let (r, res) = ui.allocate_exact_size(
                                    Vec2::new(width, form_controls::ACTION_HEIGHT),
                                    egui::Sense::hover(),
                                );
                                let failed = e > crate::camera::plane::MAX_RESIDUAL_MM;
                                let c = if failed { warning(ui) } else { accent(ui) };
                                if e > 0. && e == a.max_mm {
                                    ui.painter().rect_stroke(
                                        r,
                                        4.,
                                        Stroke::new(1.5, c),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                ui.painter().rect_filled(r, 4., c.gamma_multiply(0.15));
                                ui.painter().text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    if failed {
                                        format!("! {e:.3}")
                                    } else {
                                        format!("{e:.3}")
                                    },
                                    FontId::monospace(13.),
                                    c,
                                );
                                res.on_hover_text(format!("X {dx:+.3} mm   Y {dy:+.3} mm"));
                            }
                        });
                    }
                    row(ui, "RMS", format!("{:.3} mm", a.rms_mm));
                    row(ui, &t("cam.max"), format!("{:.3} mm", a.max_mm));
                    ui.separator();
                    if !a.accepted() {
                        ui.colored_label(ui.visuals().error_fg_color, t("cam.rejected"));
                    } else if self.setup.source.virtualized() {
                        ui.label(t("cam.synthetic"));
                    } else {
                        ui.checkbox(&mut self.confirmed, t("cam.checked"));
                    }
                    if self.stored.is_some() && button(ui, &t("cam.forget")) {
                        action = Action::Forget
                    }
                }
            }
            Stage::Review => {
                form_controls::section_title(ui, t("cam.result"));
                if let Some(a) = &self.plane {
                    row(ui, &t("cam.surface"), dim);
                    row(ui, &t("cam.top"), format!("{} mm", area.top_mm));
                    row(ui, &t("cam.max"), format!("{:.3} mm", a.max_mm));
                }
                ui.label(t("cam.coverage"));
                if self.basis.target.is_some() {
                    ui.label(t("cam.relative"));
                }
                if !self.setup.source.virtualized() {
                    ui.label(t("cam.swap"));
                }
                if button(
                    ui,
                    &t(if self.setup.source == Source::File {
                        "cam.pick_photo"
                    } else {
                        "cam.refresh"
                    }),
                ) {
                    action = Action::Refresh
                }
                if self.picture.is_some() {
                    ui.separator();
                    ui.checkbox(&mut self.visible, t("cam.visible"));
                    measure(ui, &t("cam.opacity"), &mut self.opacity, 10., 100., " %");
                    if self.setup.source.virtualized() {
                        self.confirmed = true;
                        ui.label(t("cam.synthetic"));
                    } else {
                        ui.checkbox(&mut self.confirmed, t("cam.confirm"));
                        if self.setup.key(&self.basis).is_some() && self.lens.is_some() {
                            ui.checkbox(
                                &mut self.remember,
                                t(if self.stored.is_some() {
                                    "cam.replace"
                                } else {
                                    "cam.remember"
                                }),
                            );
                        }
                    }
                }
                if self.basis.target.is_none()
                    && self.ready_photo().is_some()
                    && button(ui, &t("cam.tools"))
                {
                    action = Action::Tools;
                }
                if self.already_applied
                    && self.setup.source != Source::File
                    && button(ui, &t("cam.live_start"))
                {
                    action = Action::Monitor
                }
                if self.already_applied {
                    if button(ui, &t("cam.restart")) {
                        action = Action::Restart
                    }
                    if button(ui, &t("cam.remove")) {
                        action = Action::Remove
                    }
                }
            }
        }
        action
    }
    pub(super) fn render(&mut self, ui: &mut Ui, title: &str) -> Action {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        let view = ctx.screen_rect().size();
        ui.set_width((view.x - 62.).clamp(430., 974.));
        ui.set_height((view.y - 68.).clamp(314., 588.));
        self.banner(ui, title);
        let foot = EditorFooter::reserve(ui);
        let mut body = foot.body(ui);
        let bounds = body.available_rect_before_wrap();
        let w = (bounds.width() * 0.36).clamp(260., 340.);
        let mut right = bounds;
        right.min.x = right.right() - w;
        let mut left = bounds;
        left.max.x = right.left() - 16.;
        if let Some(desk) = self.desk.as_mut() {
            return desk.render(ui, &mut body, left, right, foot);
        }
        self.image(&mut body, left);
        let mut fields = body.new_child(egui::UiBuilder::new().max_rect(right));
        fields.set_clip_rect(right.intersect(body.clip_rect()));
        let mut action = Action::None;
        egui::ScrollArea::vertical()
            .id_salt(("camera-details", self.step as u8))
            .auto_shrink([false, false])
            .show(&mut fields, |ui| {
                ui.spacing_mut().item_spacing.y = 7.;
                if let Some(e) = self.error {
                    ui.colored_label(ui.visuals().error_fg_color, t(reason(e)));
                } else if let Some(n) = self.note {
                    ui.colored_label(accent(ui), t(n));
                }
                ui.add_enabled_ui(!self.worker.busy(), |ui| action = self.details(ui));
            });
        let (next, enabled) = match self.step {
            Stage::Source => (
                "cam.next",
                self.setup.area.validate().is_ok()
                    && self
                        .setup
                        .area
                        .mm
                        .iter()
                        .zip(self.basis.bed)
                        .all(|(&m, b)| m <= b)
                    && (self.setup.source != Source::Webcam || self.setup.device.is_some()),
            ),
            Stage::Lens => ("cam.check", self.lens.is_some()),
            Stage::Plane => (
                "cam.continue",
                self.plane.as_ref().is_some_and(|p| p.accepted())
                    && (self.confirmed || self.setup.source.virtualized()),
            ),
            Stage::Review => (
                if self.already_applied || !self.visible {
                    "cam.apply"
                } else if self.basis.target.is_some() {
                    "cam.preview_only"
                } else {
                    "cam.publish"
                },
                self.ready_photo().is_some(),
            ),
        };
        let (cancel, back, forward) = foot.guided(
            ui,
            self.step != Stage::Source && !self.worker.busy(),
            &t(next),
            enabled && !self.worker.busy(),
            &t("cam.complete"),
        );
        if cancel {
            return Action::Cancel;
        }
        if back {
            return Action::Back;
        }
        if forward {
            return if self.step == Stage::Review && !self.remember {
                Action::Apply
            } else {
                Action::Next
            };
        }
        action
    }
}
