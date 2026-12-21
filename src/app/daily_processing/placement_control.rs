//! Page, live head and session anchor share a single placement control.
use super::*;
use localization::text as tr;

fn labels(mode: StartFrom) -> (&'static str, &'static str) {
    match mode {
        StartFrom::WorkZero => ("daily.work_zero", "daily.work_zero_help"),
        StartFrom::CurrentPosition => ("daily.current_position", "daily.current_help"),
        StartFrom::FixedPoint => ("daily.fixed_point", "daily.fixed_help"),
    }
}

fn glyph(ui: &egui::Ui, mode: StartFrom, center: Pos2, r: f32) {
    let painter = ui.painter();
    let line = Stroke::new(
        1.35,
        if ui.visuals().dark_mode {
            Color32::from_rgb(103, 201, 246)
        } else {
            Color32::from_rgb(0, 89, 137)
        },
    );
    let at = |x, y| center + Vec2::new(x, y) * r;
    match mode {
        StartFrom::WorkZero => {
            painter.rect_stroke(
                Rect::from_center_size(center, Vec2::splat(1.8 * r)),
                1.,
                line,
                StrokeKind::Inside,
            );
            painter.line_segment([at(-0.25, -0.9), at(-0.25, 0.9)], line);
            painter.line_segment([at(-0.9, -0.25), at(0.9, -0.25)], line);
        }
        StartFrom::CurrentPosition => {
            painter.circle_stroke(center, r * 0.77, line);
            for axis in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
                painter.line_segment([center + axis * r * 0.52, center + axis * r * 1.08], line);
            }
        }
        StartFrom::FixedPoint => {
            let mut path = vec![at(0., 1.05)];
            for i in 0..=20 {
                let t = std::f32::consts::PI * (0.78 + 1.44 * i as f32 / 20.);
                path.push(at(t.cos() * 0.72, t.sin() * 0.72 - 0.26));
            }
            painter.add(egui::Shape::closed_line(path, line));
            painter.circle_stroke(at(0., -0.26), r * 0.23, line);
        }
    }
}

fn coordinates(xy: [f64; 2]) -> String {
    let [x, y] = xy.map(|v| {
        format!("{v:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    });
    format!("X{x}  Y{y}")
}

impl Studio {
    pub(super) fn placement_control(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        width: f32,
    ) -> egui::Response {
        let mode = self.daily.options.start;
        let fixed = self.fixed_capture().map(|pos| pos.coordinates.work_mm);
        let point = fixed.filter(|_| mode == StartFrom::FixedPoint);
        let secondary = if mode == StartFrom::WorkZero {
            0.
        } else if point.is_some() {
            108.
        } else {
            82.
        };
        let combo_width = if secondary > 0. {
            width - secondary - 6.
        } else {
            width
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            let (name, hint) = labels(mode);
            let mut selected = egui::text::LayoutJob::default();
            selected.append(
                &tr(ctx, name),
                19.,
                egui::TextFormat::simple(FontId::proportional(12.), ui.visuals().text_color()),
            );
            let combo = egui::ComboBox::from_id_salt("daily-start-from")
                .width(combo_width)
                .truncate()
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    ui.set_width((width + 80.).clamp(308., 344.));
                    let mut chosen = false;
                    ui.spacing_mut().item_spacing.y = 2.;
                    for choice in [
                        StartFrom::WorkZero,
                        StartFrom::CurrentPosition,
                        StartFrom::FixedPoint,
                    ] {
                        let (label, help) = labels(choice);
                        let mut text = egui::text::LayoutJob::default();
                        let color = ui.visuals().text_color();
                        text.append(
                            &tr(ctx, label),
                            32.,
                            egui::TextFormat::simple(FontId::proportional(13.), color),
                        );
                        text.append("\n", 0., egui::TextFormat::default());
                        text.append(
                            &tr(ctx, help),
                            32.,
                            egui::TextFormat::simple(FontId::proportional(12.), color),
                        );
                        let row = ui
                            .allocate_ui_with_layout(
                                Vec2::new(ui.available_width(), 48.),
                                egui::Layout::left_to_right(egui::Align::Center)
                                    .with_main_align(egui::Align::Min),
                                |ui| {
                                    ui.add(
                                        egui::Button::new(text)
                                            .min_size(Vec2::new(ui.available_width(), 48.))
                                            .frame(false)
                                            .selected(mode == choice),
                                    )
                                },
                            )
                            .inner;
                        glyph(ui, choice, row.rect.left_center() + Vec2::new(17., 0.), 9.);
                        if row.clicked() {
                            self.daily.options.start = choice;
                            chosen = true;
                        }
                    }
                    chosen
                });
            let start = super::super::form_controls::finish_named_combo_choice(
                combo,
                &tr(ctx, "daily.start_from"),
                &tr(ctx, labels(self.daily.options.start).0),
            )
            .on_hover_text(tr(ctx, hint));
            glyph(ui, mode, start.rect.left_center() + Vec2::new(12., 0.), 6.);
            if mode != StartFrom::WorkZero {
                let current = self
                    .daily_coordinate_context()
                    .ok()
                    .map(|(_, c, _)| c.work_mm);
                let label = point.map_or_else(
                    || tr(ctx, "daily.pin_here"),
                    |p| format!("{} …", coordinates(p)),
                );
                let button = ui
                    .add_enabled(
                        current.is_some(),
                        egui::Button::new(egui::RichText::new(label).size(12.))
                            .min_size(Vec2::new(secondary, start.rect.height()))
                            .selected(point.is_some())
                            .truncate(),
                    )
                    .on_disabled_hover_text(tr(ctx, "daily.pin_wait"))
                    .on_hover_text(point.map_or_else(
                        || tr(ctx, "daily.pin_help"),
                        |p| format!("{} mm\n{}", coordinates(p), tr(ctx, "daily.pin_help")),
                    ));
                let popup = button.id.with("replace-placement");
                if button.clicked() && point.is_some() {
                    ui.memory_mut(|m| m.toggle_popup(popup));
                }
                let replace = egui::popup::popup_below_widget(
                    ui,
                    popup,
                    &button,
                    egui::popup::PopupCloseBehavior::CloseOnClick,
                    |ui| {
                        ui.set_width(245.);
                        ui.strong(tr(ctx, "daily.fixed_point"));
                        if let (Some(a), Some(b)) = (point, current) {
                            ui.label(format!("{}  →  {} mm", coordinates(a), coordinates(b)));
                            ui.label(tr(ctx, "daily.pin_help"));
                            return ui
                                .add_enabled(a != b, egui::Button::new(tr(ctx, "daily.pin_move")))
                                .clicked();
                        }
                        false
                    },
                )
                .unwrap_or(false);
                if (button.clicked() && point.is_none()) || replace {
                    if let Err(error) = self.pin_daily_position() {
                        self.daily.error = Some(error);
                    }
                }
            }
            start
        })
        .inner
    }
}
