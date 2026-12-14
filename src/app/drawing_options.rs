use super::*;
use crate::drawing::{ArcDirection, DrawingEvent, DrawingKind};

pub(super) fn dual_star_rows(
    ui: &mut egui::Ui,
    pairs: &mut u16,
    inner: &mut f64,
    secondary: &mut f64,
) -> super::numeric_stepper::FieldEdits {
    let ctx = ui.ctx().clone();
    let mut edits = super::numeric_stepper::FieldEdits::default();
    let mut count = u32::from(*pairs);
    ui.label(super::localization::text(&ctx, "drawing.dual.pairs"));
    let response = super::form_controls::numeric_field(
        ui,
        super::numeric_stepper::DragValue::new(&mut count)
            .range(3..=512)
            .update_while_editing(false)
            .preserve_unedited_value(),
        150.,
    );
    edits.include(&response);
    *pairs = count as u16;
    ui.end_row();
    for (label, value) in [
        ("journey.drawing.star_inner", inner),
        ("drawing.dual.short_radius", secondary),
    ] {
        ui.label(super::localization::text(&ctx, label));
        let mut percentage = *value * 100.;
        let response = super::form_controls::numeric_field(
            ui,
            super::numeric_stepper::DragValue::new(&mut percentage)
                .update_while_editing(false)
                .range(0.0001..=99.9999)
                .clamp_existing_to_range(false)
                .preserve_unedited_value()
                .suffix(" %"),
            150.,
        );
        if response.changed() {
            *value = percentage / 100.;
        }
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new(("dual-star-field", label)),
                (response.id, response.rect),
            )
        });
        edits.include(&response);
        ui.end_row();
    }
    ui.label(super::localization::text(&ctx, "drawing.dual.total"));
    ui.label((2 * u32::from(*pairs)).to_string());
    ui.end_row();
    edits
}

impl Studio {
    /// Draft option changes stay inside the active preview session.
    pub(super) fn drawing_options_sidebar(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.drawing_session.as_ref().map(|session| session.kind()) else {
            return;
        };
        let (can_finish, can_close) = self
            .drawing_session
            .as_ref()
            .map(|session| (session.can_finish(), session.can_close()))
            .unwrap_or_default();
        let edit_pose = self.drawing_edit_pose;
        let (mut next_kind, mut finish, mut close, mut cancel) = (None, false, false, false);
        let mut point_edits = Vec::new();
        let mut polygon_edit = None;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(
                ui,
                &super::drawing_tools::drawing_kind_text(super::localization::locale(ctx), kind),
            );
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let parent = ui;
            let ui = &mut body;
            match kind {
                DrawingKind::DualStar {
                    mut pairs,
                    mut inner_ratio,
                    mut secondary_ratio,
                } => {
                    let changed = egui::Grid::new("dual-star-parameters")
                        .num_columns(2)
                        .spacing([12., 10.])
                        .show(ui, |ui| {
                            dual_star_rows(ui, &mut pairs, &mut inner_ratio, &mut secondary_ratio)
                        })
                        .inner
                        .changed;
                    if changed {
                        next_kind = Some(DrawingKind::DualStar {
                            pairs,
                            inner_ratio,
                            secondary_ratio,
                        });
                    }
                }
                DrawingKind::RegularPolygon { sides } => {
                    let mut count = sides;
                    let mut edge = self
                        .drawing_session
                        .as_ref()
                        .and_then(|s| super::polygon_dimensions::length(s, edit_pose));
                    let changed = egui::Grid::new("polygon-dimensions")
                        .num_columns(2)
                        .spacing([12., 10.])
                        .show(ui, |ui| {
                            super::polygon_dimensions::rows(
                                ui,
                                &mut count,
                                edge.as_mut(),
                                if self
                                    .drawing_session
                                    .as_ref()
                                    .is_some_and(|s| s.source_point_count() < 2)
                                {
                                    "drawing.polygon.draw_first"
                                } else {
                                    "drawing.polygon.unequal_sides"
                                },
                            )
                        })
                        .inner
                        .changed;
                    if changed {
                        if let Some(edge) = edge {
                            polygon_edit = Some((count, edge));
                        } else {
                            next_kind = Some(DrawingKind::RegularPolygon { sides: count });
                        }
                    }
                }
                DrawingKind::Star { tips, inner_ratio } => {
                    let mut count = u32::from(tips);
                    let mut percentage = inner_ratio * 100.;
                    let (mut changed, mut ratio_changed) = (false, false);
                    egui::Grid::new("star-parameters")
                        .num_columns(2)
                        .show(ui, |ui| {
                            ui.label(super::localization::text(ctx, "journey.drawing.star_tips"));
                            changed = super::form_controls::numeric_field(
                                ui,
                                crate::app::numeric_stepper::DragValue::new(&mut count)
                                    .range(3..=1024),
                                110.,
                            )
                            .changed();
                            ui.end_row();
                            ui.label(super::localization::text(ctx, "journey.drawing.star_inner"));
                            ratio_changed = super::form_controls::numeric_field(
                                ui,
                                crate::app::numeric_stepper::DragValue::new(&mut percentage)
                                    .range(0.0..=100.0)
                                    .suffix(" %"),
                                110.,
                            )
                            .changed();
                            ui.end_row();
                        });
                    if changed || ratio_changed {
                        next_kind = Some(DrawingKind::Star {
                            tips: count as u16,
                            inner_ratio: percentage / 100.,
                        });
                    }
                }
                DrawingKind::ArcCenterStartEnd { direction } => {
                    ui.label(super::localization::text(ctx, "journey.drawing.direction"));
                    ui.horizontal_wrapped(|ui| {
                        let mut value = direction;
                        let a = ui
                            .selectable_value(
                                &mut value,
                                ArcDirection::Clockwise,
                                super::localization::text(ctx, "journey.drawing.clockwise"),
                            )
                            .changed();
                        let b = ui
                            .selectable_value(
                                &mut value,
                                ArcDirection::CounterClockwise,
                                super::localization::text(ctx, "journey.drawing.counterclockwise"),
                            )
                            .changed();
                        if a || b {
                            next_kind = Some(DrawingKind::ArcCenterStartEnd { direction: value });
                        }
                    });
                }
                DrawingKind::BSpline { periodic } => {
                    let mut value = periodic;
                    if ui
                        .checkbox(
                            &mut value,
                            super::localization::text(ctx, "journey.drawing.periodic"),
                        )
                        .changed()
                    {
                        next_kind = Some(DrawingKind::BSpline { periodic: value });
                    }
                    ui.small(super::localization::text(
                        ctx,
                        "journey.drawing.interpolation_help",
                    ));
                }
                _ => {}
            }
            if let Some(session) = self
                .drawing_session
                .as_ref()
                .filter(|session| session.replace_object_id().is_some())
            {
                ui.separator();
                ui.strong(super::localization::text(
                    ctx,
                    if matches!(
                        kind,
                        DrawingKind::RegularPolygon { .. }
                            | DrawingKind::Star { .. }
                            | DrawingKind::DualStar { .. }
                            | DrawingKind::ArcThreePoint
                            | DrawingKind::ArcCenterStartEnd { .. }
                    ) {
                        "journey.drawing.shape_controls"
                    } else {
                        "journey.drawing.points"
                    },
                ));
                let count = session.source_point_count();
                let row_height = if ui.available_width() >= 300. {
                    80.
                } else {
                    126.
                };
                let height = (ui.available_height() - 54.).max(row_height);
                egui::ScrollArea::vertical()
                    .id_salt("drawing-source-points")
                    .max_height(height)
                    .show_rows(ui, row_height, count, |ui, rows| {
                        for index in rows {
                            let Some(mut value) = session.source_point(index) else {
                                continue;
                            };
                            if let Some(pose) = edit_pose {
                                let mapped = pose.map_point(kurbo::Point::new(value[0], value[1]));
                                value = [mapped.x, mapped.y];
                            }
                            ui.push_id(index, |ui| {
                                if matches!(
                                    kind,
                                    DrawingKind::Star { .. } | DrawingKind::DualStar { .. }
                                ) {
                                    ui.label(super::localization::text(
                                        ctx,
                                        [
                                            "journey.drawing.star_center",
                                            "journey.drawing.star_axis_x",
                                            "journey.drawing.star_axis_y",
                                        ][index],
                                    ));
                                } else {
                                    ui.label(format!("{}", index + 1));
                                }
                                let [x, y] = &mut value;
                                let responses = super::form_controls::numeric_pair(
                                    ui,
                                    [
                                        (
                                            "X",
                                            crate::app::numeric_stepper::DragValue::new(x)
                                                .speed(0.1),
                                        ),
                                        (
                                            "Y",
                                            crate::app::numeric_stepper::DragValue::new(y)
                                                .speed(0.1),
                                        ),
                                    ],
                                );
                                if responses.iter().any(egui::Response::changed) {
                                    point_edits.push((index, value));
                                }
                            });
                        }
                    });
            }
            if matches!(
                kind,
                DrawingKind::Polyline
                    | DrawingKind::BezierPath
                    | DrawingKind::BSpline { periodic: false }
            ) {
                close = ui
                    .with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                        ui.add_enabled(
                            can_close,
                            egui::Button::new(super::localization::text(
                                ctx,
                                "journey.drawing.close_path",
                            )),
                        )
                        .on_disabled_hover_text(super::localization::text(
                            ctx,
                            "journey.drawing.more_points_required",
                        ))
                        .clicked()
                    })
                    .inner;
            }
            let actions = footer.actions_with_label(parent, can_finish, "settings_apply");
            cancel = actions.cancel;
            finish = actions.apply;
        });
        let mut option_error = None;
        if let (Some((sides, edge)), Some(session)) = (polygon_edit, self.drawing_session.as_mut())
        {
            match super::polygon_dimensions::update(session, sides, edge, edit_pose) {
                Ok(()) => self.tool = Tool::Drawing(session.kind()),
                Err(error) => option_error = Some(error),
            }
        }
        if let Some(kind) = next_kind {
            if let Some(session) = self.drawing_session.as_mut() {
                if let Err(error) = session.set_kind_preserving_source(kind) {
                    option_error = Some(error.to_string());
                } else {
                    self.tool = Tool::Drawing(kind);
                }
            }
        }
        if let Some(session) = self.drawing_session.as_mut() {
            for (index, mut point) in point_edits {
                if let Some(pose) = edit_pose {
                    match pose.inverse() {
                        Ok(inverse) => {
                            let p = inverse.map_point(kurbo::Point::new(point[0], point[1]));
                            point = [p.x, p.y];
                        }
                        Err(error) => {
                            option_error = Some(error);
                            break;
                        }
                    }
                }
                if let Err(error) = session.set_source_point(index, point) {
                    option_error = Some(error.to_string());
                    break;
                }
            }
        }
        if let Some(error) = option_error {
            self.fail_notice("drawing.notice.options_failed", error);
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            return;
        }
        if cancel {
            self.drawing_event(DrawingEvent::Escape);
        } else if close {
            self.drawing_event(DrawingEvent::Close);
        } else if finish {
            self.drawing_event(DrawingEvent::Finish);
        }
    }
}
