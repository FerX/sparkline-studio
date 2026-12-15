//! Numeric rotation drafts and the observed one-click clock, sharing artwork commands.
use super::*;
use crate::commands::ArtworkCommand;
use crate::document::ArtworkLocation;
use crate::rotation;
use kurbo::Rect as WorldRect;
use std::sync::Arc;

#[derive(Clone)]
struct RotationDraft {
    ids: Arc<[u64]>,
    location: ArtworkLocation,
    project_epoch: u64,
    revision: u64,
    degrees_ccw: f64,
    widget: Option<egui::Id>,
}
pub(super) struct RotationContext {
    pub ids: Arc<[u64]>,
    pub location: ArtworkLocation,
    pub linked_output: bool,
    pub common_ccw: Option<f64>,
    pub pivot: [f64; 2],
    pub bounds: WorldRect,
}

impl Studio {
    pub(super) fn rotation_context(&mut self) -> Option<RotationContext> {
        if !self.selection_controls_available() {
            return None;
        }
        let Some(selection) = self.numeric_selection() else {
            self.rotation_pivot = Default::default();
            return None;
        };
        if selection
            .objects(&self.doc)
            .any(|o| self.doc.construction_guide(o).is_some())
        {
            return None;
        }
        let bounds = selection.bounds;
        let common_ccw = selection.common_orientation(&self.doc)?;
        if self
            .rotation_pivot
            .needs_sync(selection.location, self.revision, &selection.ids)
        {
            let mut sources = selection
                .objects(&self.doc)
                .map(|o| rotation::PivotSource {
                    id: o.id,
                    form: rotation::source_fingerprint(&o.geometry, o.origin, o.size),
                    placement: o.placement,
                })
                .collect::<Vec<_>>();
            sources.sort_by_key(|s| s.id);
            self.rotation_pivot
                .synchronize(selection.location, self.revision, sources);
        }
        let reference =
            super::numeric_transforms::reference_point(bounds, self.selection_reference);
        Some(RotationContext {
            ids: selection.ids.clone(),
            location: selection.location,
            linked_output: selection.linked_output,
            common_ccw,
            bounds,
            pivot: self.rotation_pivot.point(reference),
        })
    }

    fn rotation_draft_current(&self, draft: &RotationDraft, context: &RotationContext) -> bool {
        draft.ids == context.ids
            && draft.location == context.location
            && draft.project_epoch == self.project_epoch
            && draft.revision == self.revision
    }

    fn rotation_draft(&self, ctx: &egui::Context, context: &RotationContext) -> RotationDraft {
        ctx.data_mut(|data| data.get_temp::<RotationDraft>(egui::Id::new("rotation-numeric-draft")))
            .filter(|draft| self.rotation_draft_current(draft, context))
            .unwrap_or(RotationDraft {
                ids: context.ids.clone(),
                location: context.location,
                project_epoch: self.project_epoch,
                revision: self.revision,
                widget: None,
                degrees_ccw: if ctx
                    .data_mut(|data| {
                        data.get_temp::<bool>(egui::Id::new("rotation-explicit-relative"))
                    })
                    .unwrap_or(true)
                {
                    0.0
                } else {
                    context.common_ccw.unwrap_or(0.0)
                },
            })
    }

    pub(super) fn apply_rotation_clockwise(&mut self, degrees: f64) -> bool {
        let Some(context) = self.rotation_context() else {
            self.notice = self.notice_text("transform.notice.finish_editor");
            return false;
        };
        self.apply_artwork(ArtworkCommand::RotateAbout {
            degrees,
            pivot: context.pivot,
        });
        true
    }

    fn rotation_pivot_controls(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        context: &RotationContext,
    ) {
        ui.checkbox(
            &mut self.rotation_handles.enabled,
            super::localization::text(ctx, "rotation.interactive"),
        );
        let display_offset = self.position_display_offset(self.editing_location());
        let mut point = self.page_device_point(self.editing_location(), context.pivot, false);
        point[0] += display_offset[0];
        point[1] += display_offset[1];
        let mut changed = false;
        for (axis, value) in ["X", "Y"].into_iter().zip(&mut point) {
            ui.horizontal(|ui| {
                ui.label(axis);
                changed |= ui
                    .add(
                        crate::app::numeric_stepper::DragValue::new(value)
                            .range(-1e9..=1e9)
                            .speed(0.1)
                            .fixed_decimals(self.preferences.display.decimal_places as usize)
                            .suffix(" mm"),
                    )
                    .changed();
            });
        }
        if changed {
            let local = self.page_device_point(
                self.editing_location(),
                [point[0] - display_offset[0], point[1] - display_offset[1]],
                true,
            );
            if let Err(error) = self.rotation_pivot.set(local) {
                self.fail_notice("transform.notice.failed", error);
            }
        }
        if ui
            .button(super::localization::text(ctx, "rotation.reset_centre"))
            .clicked()
        {
            self.rotation_pivot.reset();
        }
    }

    pub(super) fn rotation_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let focused = ctx.input(|input| input.focused && input.viewport().focused.unwrap_or(true));
        let context = focused.then(|| self.rotation_context()).flatten();
        let available = context.is_some();
        let popup = egui::Id::new("rotation-clock-popup");
        let draft_id = egui::Id::new("rotation-numeric-draft");
        let popup_open = ctx.memory(|memory| memory.is_popup_open(popup));
        let obsolete = ctx
            .data(|data| data.get_temp::<RotationDraft>(draft_id))
            .is_some_and(|draft| {
                context
                    .as_ref()
                    .is_none_or(|target| !self.rotation_draft_current(&draft, target))
            });
        if !popup_open || !available || obsolete {
            discard_rotation_draft(ctx, draft_id);
            if popup_open {
                ctx.memory_mut(|memory| {
                    memory.close_popup();
                });
            }
        }
        let mut chosen = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.spacing_mut().button_padding = Vec2::new(2.0, 0.0);
            ui.add_enabled_ui(available, |ui| {
                let (slot, _) = ui.allocate_exact_size(Vec2::new(34., 26.), Sense::hover());
                let mut button_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("toolbar-rotation-button")
                        .max_rect(Rect::from_min_size(slot.min, Vec2::new(34., 54.))),
                );
                let rotate = super::icons::button(
                    &mut button_ui,
                    "action-rotate",
                    &super::ui::toolbar_action_tooltip(
                        ctx,
                        "rotate",
                        available,
                        if focused && self.selection_controls_available() {
                            "toolbar.need_selection"
                        } else {
                            "toolbar.finish_operation"
                        },
                    ),
                    available,
                    ui.memory(|memory| memory.is_popup_open(popup)),
                    super::ui::TOOL_BLUE,
                    Vec2::new(34., 54.),
                );
                #[cfg(test)]
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("rotation-button-test-rect"), rotate.rect)
                });
                rotate
                    .clone()
                    .on_hover_text(super::localization::text(ctx, "rotation.centre_hint"));
                rotate.context_menu(|ui| {
                    if let Some(context) = &context {
                        ui.label(super::localization::text(ctx, "rotation.centre"));
                        self.rotation_pivot_controls(ui, ctx, context);
                    }
                });
                if rotate.clicked() {
                    ui.memory_mut(|memory| memory.toggle_popup(popup));
                }
                egui::popup::popup_below_widget(
                    ui,
                    popup,
                    &rotate,
                    egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        if let Some(context) = &context {
                            ui.set_width(336.0);
                            ui.add_space(4.0);
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                            let mode_id = egui::Id::new("rotation-explicit-relative");
                            let mut relative = ctx
                                .data_mut(|data| data.get_temp::<bool>(mode_id))
                                .unwrap_or(true);
                            if context.common_ccw.is_none() {
                                relative = true;
                            }
                            let previous_relative = relative;
                            rotation_mode_tabs(ui, &mut relative, context.common_ccw.is_some());
                            ctx.data_mut(|data| data.insert_temp(mode_id, relative));
                            let mut draft = self.rotation_draft(ctx, context);
                            if relative != previous_relative {
                                draft.degrees_ccw = if relative {
                                    0.0
                                } else {
                                    context.common_ccw.unwrap_or(0.0)
                                };
                            }
                            if context.common_ccw.is_none() {
                                ui.small(super::localization::text(ctx, "rotation.mixed"));
                            }
                            let mut clockwise = if draft.degrees_ccw == 0.0 {
                                0.0
                            } else {
                                -draft.degrees_ccw
                            };
                            ui.label(super::localization::text(ctx, "rotation.angle_clockwise"));
                            ui.horizontal(|ui| {
                                let input = super::form_controls::numeric_field(
                                    ui,
                                    crate::app::numeric_stepper::DragValue::new(&mut clockwise)
                                        .speed(1.0)
                                        .fixed_decimals(
                                            self.preferences.display.decimal_places as usize,
                                        )
                                        .suffix(" °"),
                                    (ui.available_width() - 128.0).max(104.0),
                                );
                                draft.widget = Some(input.id);
                                let enter =
                                    input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                                let apply = ui.add_sized(
                                    Vec2::new(82.0, 30.0),
                                    egui::Button::new(
                                        egui::RichText::new(super::localization::text(
                                            ctx,
                                            "rotation.apply",
                                        ))
                                        .color(Color32::WHITE),
                                    )
                                    .fill(ui.visuals().selection.bg_fill),
                                );
                                if apply.clicked() || enter {
                                    match rotation::explicit_clockwise_delta(
                                        context.common_ccw,
                                        -clockwise,
                                        relative,
                                    ) {
                                        Ok(delta) => chosen = Some(delta),
                                        Err(error) => {
                                            self.fail_notice("transform.notice.failed", error)
                                        }
                                    }
                                }
                                ui.separator();
                                if super::icons::button(
                                    ui,
                                    "action-rotation-reset",
                                    &super::localization::text(ctx, "rotation.reset_angle"),
                                    context.common_ccw.is_some(),
                                    false,
                                    super::ui::TOOL_BLUE,
                                    Vec2::splat(30.0),
                                )
                                .on_disabled_hover_text(super::localization::text(
                                    ctx,
                                    "rotation.mixed",
                                ))
                                .clicked()
                                {
                                    chosen = rotation::explicit_clockwise_delta(
                                        context.common_ccw,
                                        0.0,
                                        false,
                                    )
                                    .ok();
                                }
                            });
                            draft.degrees_ccw = -clockwise;
                            ctx.data_mut(|data| data.insert_temp(draft_id, draft));
                            let current_clockwise = context.common_ccw.map(|angle| -angle);
                            ui.vertical_centered(|ui| {
                                if let Some(angle) = rotation_clock_value(
                                    ui,
                                    clockwise,
                                    current_clockwise,
                                    relative,
                                    self.preferences.display.decimal_places as usize,
                                ) {
                                    chosen = rotation::explicit_clockwise_delta(
                                        context.common_ccw,
                                        -f64::from(angle),
                                        relative,
                                    )
                                    .ok();
                                }
                            });
                            ui.separator();
                            egui::CollapsingHeader::new(super::localization::text(
                                ctx,
                                "rotation.centre",
                            ))
                            .id_salt("rotation-popup-pivot")
                            .show(ui, |ui| self.rotation_pivot_controls(ui, ctx, context));
                            if chosen.is_some() {
                                ui.memory_mut(|memory| memory.close_popup());
                            }
                        }
                    },
                );
            });
        });
        if !ctx.memory(|memory| memory.is_popup_open(popup)) {
            discard_rotation_draft(ctx, draft_id);
        }
        if let Some(angle) = chosen {
            self.apply_rotation_clockwise(angle);
        }
    }
}

fn discard_rotation_draft(ctx: &egui::Context, id: egui::Id) {
    let draft = ctx.data_mut(|data| {
        let draft = data.get_temp::<RotationDraft>(id);
        data.remove::<RotationDraft>(id);
        draft
    });
    if let Some(widget) = draft.and_then(|draft| draft.widget) {
        super::numeric_stepper::cancel_value_edit(ctx, widget);
    }
}

const CLOCK_SIZE: f32 = 320.0;

fn rotation_mode_tabs(ui: &mut egui::Ui, relative: &mut bool, absolute_available: bool) {
    let (bar, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), super::panel_tabs::HEIGHT),
        Sense::hover(),
    );
    for (index, mode, key) in [
        (0, true, "rotation.relative"),
        (1, false, "rotation.absolute"),
    ] {
        let cell = Rect::from_min_size(
            bar.min + Vec2::new(index as f32 * bar.width() / 2.0, 0.0),
            Vec2::new(bar.width() / 2.0, bar.height()),
        );
        let label = super::localization::text(ui.ctx(), key);
        ui.add_enabled_ui(mode || absolute_available, |ui| {
            let response =
                ui.interact(cell, ui.id().with(("rotation-mode", index)), Sense::click());
            super::panel_tabs::paint_tab(
                ui,
                &response,
                cell,
                &label,
                *relative == mode,
                super::panel_tabs::Placement::Top,
                ui.visuals().window_fill,
                response.has_focus(),
            );
            if response.clicked()
                || (response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
            {
                *relative = mode;
            }
            response.on_disabled_hover_text(super::localization::text(ui.ctx(), "rotation.mixed"));
        });
    }
    let active = Rect::from_min_size(
        bar.min + Vec2::new(if *relative { 0.0 } else { bar.width() / 2.0 }, 0.0),
        Vec2::new(bar.width() / 2.0, bar.height()),
    );
    super::panel_tabs::paint_attachment(ui, bar, super::panel_tabs::Placement::Top, Some(active));
}

fn clock_value_label(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    format!("{}°", if text == "-0" { "0" } else { text })
}

fn clock_label_rect(rect: Rect, index: usize) -> Rect {
    let angle = rotation::clock_angle(index).expect("bounded clock index") as f32;
    let radians = angle.to_radians();
    let center = rect.center() + Vec2::new(radians.sin(), -radians.cos()) * (rect.width() * 0.41);
    Rect::from_center_size(center, Vec2::new(26.0, 24.0))
}

#[cfg(test)]
fn rotation_clock(ui: &mut egui::Ui) -> Option<i32> {
    rotation_clock_value(ui, 0.0, Some(0.0), true, 2)
}

fn rotation_clock_value(
    ui: &mut egui::Ui,
    draft: f64,
    current: Option<f64>,
    relative: bool,
    decimals: usize,
) -> Option<i32> {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(CLOCK_SIZE), Sense::hover());
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new("rotation-clock-test-rect"), rect));
    let center = rect.center();
    let radius = rect.width() * 0.325;
    let accent = super::icons::semantic_color(ui.visuals().dark_mode, super::ui::TOOL_BLUE);
    let muted = ui.visuals().weak_text_color();
    ui.painter().circle_stroke(
        center,
        radius,
        Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
    for index in 0..24 {
        let radians = (index as f32 * 15.0).to_radians();
        let vector = Vec2::new(radians.sin(), -radians.cos());
        ui.painter().line_segment(
            [
                center + vector * (radius - if index % 6 == 0 { 7.0 } else { 3.0 }),
                center + vector * (radius + 4.0),
            ],
            Stroke::new(if index % 6 == 0 { 1.5 } else { 1.0 }, muted),
        );
    }
    // Quiet cardinal guides make the clock orientation readable without a grid.
    for direction in [Vec2::X, Vec2::Y] {
        for sign in [-1.0, 1.0] {
            ui.painter().line_segment(
                [
                    center + direction * sign * 52.0,
                    center + direction * sign * (radius - 12.0),
                ],
                Stroke::new(1.0, muted.gamma_multiply(0.18)),
            );
        }
    }
    let mut hovered = None;
    let mut chosen = None;
    for index in 0..24 {
        let angle = rotation::clock_angle(index).unwrap();
        let cell = clock_label_rect(rect, index);
        let response = ui.interact(
            cell,
            ui.id().with(("rotation-angle", index)),
            Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                ui.is_enabled(),
                format!("{angle}°"),
            )
        });
        let hot = response.hovered() || response.has_focus();
        let selected = draft.is_finite()
            && ((draft - f64::from(angle) + 180.0).rem_euclid(360.0) - 180.0).abs() < 0.001;
        if hot {
            hovered = Some(angle);
        }
        if hot || selected {
            ui.painter().rect_filled(
                cell.expand(2.0),
                4.0,
                ui.visuals()
                    .selection
                    .bg_fill
                    .linear_multiply(if hot { 0.32 } else { 0.14 }),
            );
        }
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            format!("{angle}°"),
            FontId::proportional(if index % 6 == 0 { 15.0 } else { 12.5 }),
            if hot || selected {
                accent
            } else {
                ui.visuals().text_color()
            },
        );
        if response.clicked() || (response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
            chosen = Some(angle);
        }
    }
    let proposed = hovered.map_or(draft, f64::from);
    let proposed = if proposed.is_finite() { proposed } else { 0.0 };
    let radians = (proposed % 360.0).to_radians() as f32;
    let vector = Vec2::new(radians.sin(), -radians.cos());
    // The small muted dot reports actual orientation; the blue needle is draft only.
    if let Some(current) = current {
        let theta = (current.rem_euclid(360.0)).to_radians() as f32;
        ui.painter().circle_filled(
            center + Vec2::new(theta.sin(), -theta.cos()) * radius,
            3.0,
            muted,
        );
    }
    let arc = (0..=48)
        .map(|i| {
            let t = radians * i as f32 / 48.0;
            center + Vec2::new(t.sin(), -t.cos()) * radius
        })
        .collect::<Vec<_>>();
    ui.painter().add(egui::Shape::line(
        arc,
        Stroke::new(2.0, accent.gamma_multiply(0.65)),
    ));
    ui.painter().line_segment(
        [center + vector * 54.0, center + vector * (radius - 10.0)],
        Stroke::new(2.0, accent),
    );
    ui.painter()
        .circle_filled(center + vector * (radius - 10.0), 3.0, accent);
    let value = if proposed == 0.0 { 0.0 } else { proposed };
    ui.painter().text(
        center - Vec2::new(0.0, 6.0),
        Align2::CENTER_CENTER,
        clock_value_label(value, decimals),
        FontId::proportional(30.0),
        ui.visuals().text_color(),
    );
    ui.painter().text(
        center + Vec2::new(0.0, 20.0),
        Align2::CENTER_CENTER,
        super::localization::text(
            ui.ctx(),
            if relative {
                "rotation.relative"
            } else {
                "rotation.absolute"
            },
        ),
        FontId::proportional(12.0),
        muted,
    );
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rotation_frame(studio: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| studio.rotation_buttons(ui, ctx));
                });
            },
        );
    }
    fn pointer_click(position: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn rotation_cannot_replace_an_arrangement_waiting_for_adoption() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
        studio.select_single(Some(id));
        studio.saved = studio.doc.clone();
        let before = studio.doc.clone();
        let revision = studio.revision;
        studio.place_selection_reference(4, None);
        assert!(studio.arrangement_job.is_some());

        let _ = ctx.run(Default::default(), |_| {});
        assert!(!studio.dispatch_menu(&ctx, crate::native_menu::Action::RotateClockwise));
        assert!(!studio.apply_rotation_clockwise(90.));
        assert!(!studio.stage_test_translation(5.));

        assert_eq!(studio.doc, before);
        assert_eq!(studio.revision, revision);
        assert!(studio.history.undo.is_empty());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while studio.arrangement_job.is_some() {
            studio.poll_arrangement(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let selection = studio.rotation_context().unwrap();
        assert_eq!(selection.common_ccw, Some(0.));
        assert_eq!(selection.pivot, [150., 110.]);
        assert_eq!(studio.history.undo.len(), 1);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn rotation_menu_and_clock_use_the_same_custom_pivot() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
        studio.select_single(Some(id));
        let before = studio.doc.clone();
        studio.choose_transform_reference(0);
        assert_eq!(studio.rotation_context().unwrap().pivot, [10., 20.]);
        let pivot = [12.345, 24.567];
        studio.rotation_pivot.set(pivot).unwrap();
        let expected = crate::commands::propose(
            &before,
            &[id],
            ArtworkCommand::RotateAbout {
                degrees: 90.,
                pivot,
            },
        )
        .unwrap()
        .document;
        assert!(studio.dispatch_menu(&ctx, crate::native_menu::Action::RotateClockwise));
        assert_eq!(studio.doc, expected);
        assert_eq!(studio.history.undo.len(), 1);
        studio.undo_action();
        assert_eq!(studio.doc, before);

        studio.rotation_context().unwrap();
        studio.rotation_pivot.set(pivot).unwrap();
        assert!(studio.apply_rotation_clockwise(90.));
        assert_eq!(studio.doc, expected);
        assert_eq!(studio.history.undo.len(), 1);
    }

    #[test]
    fn rotation_field_cannot_apply_to_a_replacement_selection() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let first = studio
            .doc
            .add("First", Geometry::Rectangle, [10., 20.], [30., 10.]);
        let second = studio
            .doc
            .add("Second", Geometry::Rectangle, [50., 20.], [30., 10.]);
        let before = studio.doc.clone();
        studio.select_single(Some(first));
        rotation_frame(&mut studio, &ctx, vec![]);
        let button = ctx
            .data(|data| data.get_temp::<Rect>(egui::Id::new("rotation-button-test-rect")))
            .unwrap();
        rotation_frame(&mut studio, &ctx, pointer_click(button.center()));
        rotation_frame(&mut studio, &ctx, vec![]);
        let key = egui::Id::new("rotation-numeric-draft");
        let field = ctx
            .data(|data| data.get_temp::<RotationDraft>(key))
            .unwrap()
            .widget
            .unwrap();
        ctx.memory_mut(|mem| mem.request_focus(field));
        ctx.data_mut(|data| data.insert_temp(field, "75".to_owned()));
        studio.select_single(Some(second));
        rotation_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        assert!(!ctx.memory(|mem| mem.is_popup_open(egui::Id::new("rotation-clock-popup"))));
        assert!(ctx.data(|data| data.get_temp::<String>(field)).is_none());
    }

    #[test]
    fn dismissed_clock_starts_fresh_on_the_same_selection() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
        studio.select_single(Some(id));
        let before = studio.doc.clone();
        rotation_frame(&mut studio, &ctx, vec![]);
        let button = ctx
            .data(|data| data.get_temp::<Rect>(egui::Id::new("rotation-button-test-rect")))
            .unwrap();
        rotation_frame(&mut studio, &ctx, pointer_click(button.center()));
        rotation_frame(&mut studio, &ctx, vec![]);
        let key = egui::Id::new("rotation-numeric-draft");
        ctx.data_mut(|data| {
            let mut draft = data.get_temp::<RotationDraft>(key).unwrap();
            draft.degrees_ccw = -75.;
            data.insert_temp(key, draft);
        });
        rotation_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(ctx
            .data(|data| data.get_temp::<RotationDraft>(key))
            .is_none());
        rotation_frame(&mut studio, &ctx, pointer_click(button.center()));
        rotation_frame(&mut studio, &ctx, vec![]);
        let draft = ctx
            .data(|data| data.get_temp::<RotationDraft>(key))
            .unwrap();
        assert_eq!(draft.degrees_ccw, 0.);
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn clockwise_presets_honor_absolute_relative_modes_and_exact_undo() {
        for relative in [true, false] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let id = studio
                .doc
                .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
            studio.select_single(Some(id));
            studio.apply_rotation_clockwise(30.);
            let before = studio.doc.clone();
            let history = studio.history.undo.len();
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("rotation-explicit-relative"), relative)
            });
            rotation_frame(&mut studio, &ctx, vec![]);
            let button = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("rotation-button-test-rect")))
                .unwrap();
            rotation_frame(&mut studio, &ctx, pointer_click(button.center()));
            rotation_frame(&mut studio, &ctx, vec![]);
            let clock = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("rotation-clock-test-rect")))
                .unwrap();
            assert_eq!(studio.doc, before);
            rotation_frame(
                &mut studio,
                &ctx,
                pointer_click(clock_label_rect(clock, 6).center()),
            );
            assert_eq!(studio.history.undo.len(), history + 1);
            let orientation = studio.rotation_context().unwrap().common_ccw.unwrap();
            assert!((orientation - if relative { -120. } else { -90. }).abs() < 1e-9);
            studio.undo_action();
            assert_eq!(studio.doc, before);
        }
    }
    #[test]
    fn absolute_draft_uses_current_pose_and_new_revision_drops_old_target() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
        studio.select_single(Some(id));
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("rotation-explicit-relative"), false));
        let original = studio.rotation_context().unwrap();
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("rotation-numeric-draft"),
                RotationDraft {
                    ids: original.ids,
                    location: original.location,
                    project_epoch: studio.project_epoch,
                    revision: studio.revision,
                    degrees_ccw: 75.,
                    widget: None,
                },
            )
        });
        studio.apply_rotation_clockwise(30.);
        let context = studio.rotation_context().unwrap();
        let draft = studio.rotation_draft(&ctx, &context);
        assert!((draft.degrees_ccw + 30.).abs() < 1e-9);
        let before = studio.doc.clone();
        assert_eq!(
            rotation::explicit_clockwise_delta(context.common_ccw, draft.degrees_ccw, false)
                .unwrap(),
            0.
        );
        assert_eq!(studio.doc, before);
    }
    #[test]
    fn compact_clock_hits_are_distinct_and_inside_the_dial_at_both_pixel_scales() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(CLOCK_SIZE));
        for index in 0..24 {
            let cell = clock_label_rect(rect, index);
            assert!(rect.contains_rect(cell));
            for other in index + 1..24 {
                assert!(
                    !cell.intersects(clock_label_rect(rect, other)),
                    "overlapping preset hits {index}/{other}"
                );
            }
        }
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut result = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 1000.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        result = rotation_clock_value(ui, f64::NAN, Some(30.), false, 2);
                    });
                },
            );
            assert_eq!(result, None);
        }
    }
    #[test]
    fn dial_value_keeps_fractional_input_and_whole_degree_zeroes() {
        assert_eq!(clock_value_label(22.5, 2), "22.5°");
        assert_eq!(clock_value_label(180.0, 0), "180°");
        assert_eq!(clock_value_label(-0.0, 2), "0°");
    }
    #[test]
    fn custom_centre_is_transient_and_rotation_undo_carries_it() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [10., 4.]);
        studio.select_single(Some(id));
        studio.rotation_context().unwrap();
        let before = studio.doc.clone();
        studio.rotation_pivot.set([0., 0.]).unwrap();
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        studio.apply_rotation_clockwise(90.);
        assert_eq!(studio.history.undo.len(), 1);
        let p = studio.rotation_context().unwrap().pivot;
        assert!(p[0].abs() < 1e-10 && p[1].abs() < 1e-10);
        studio.undo_action();
        assert_eq!(studio.doc, before);
        assert_eq!(studio.rotation_context().unwrap().pivot, [0., 0.]);
        studio.redo_action();
        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(studio.rotation_context().unwrap().pivot, [0., 0.]);
        studio.select_single(None);
        assert!(studio.rotation_context().is_none());
        studio.select_single(Some(id));
        assert_ne!(studio.rotation_context().unwrap().pivot, [0., 0.]);
    }
    #[test]
    fn each_clock_label_is_clickable_and_cardinal_rectangles_are_correct() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(CLOCK_SIZE));
        assert!((clock_label_rect(rect, 0).center() - Pos2::new(160.0, 28.8)).length() < 0.001);
        assert!((clock_label_rect(rect, 6).center() - Pos2::new(291.2, 160.0)).length() < 0.001);
        assert!((clock_label_rect(rect, 18).center() - Pos2::new(28.8, 160.0)).length() < 0.001);
        for index in 0..24 {
            let ctx = egui::Context::default();
            let mut actual = None;
            let mut allocated = Rect::NOTHING;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    allocated = Rect::from_min_size(ui.cursor().min, Vec2::splat(CLOCK_SIZE));
                    actual = rotation_clock(ui);
                });
            });
            let position = clock_label_rect(allocated, index).center();
            let events = vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        actual = rotation_clock(ui);
                    });
                },
            );
            assert_eq!(actual, rotation::clock_angle(index), "clock index {index}");
        }
    }
    #[test]
    fn numeric_draft_does_not_change_artwork_and_apply_is_one_undo_step() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [10.0, 4.0]);
        studio.selected = Some(id);
        studio.selection.insert(id);
        let before = studio.doc.clone();
        let context = studio.rotation_context().unwrap();
        let mut draft = studio.rotation_draft(&ctx, &context);
        draft.degrees_ccw = -90.0;
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("rotation-numeric-draft"), draft.clone())
        });
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
        studio.apply_rotation_clockwise(
            rotation::numeric_clockwise_delta(context.common_ccw, draft.degrees_ccw).unwrap(),
        );
        assert_eq!(studio.history.undo.len(), 1);
        assert!((studio.doc.objects[0].bounds().width() - 4.0).abs() < 1e-9);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }
    #[test]
    fn clock_popup_closes_after_exactly_one_applied_step() {
        fn render(studio: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| studio.rotation_buttons(ui, ctx));
                    });
                },
            );
        }
        fn click(position: Pos2) -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        }
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [10.0, 4.0]);
        studio.selected = Some(id);
        studio.selection.insert(id);
        render(&mut studio, &ctx, vec![]);
        let arrow = ctx
            .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("rotation-button-test-rect")))
            .unwrap();
        render(&mut studio, &ctx, click(arrow.center()));
        assert!(ctx.memory(|memory| memory.is_popup_open(egui::Id::new("rotation-clock-popup"))));
        // Let the new popup settle its constrained Area position before clicking.
        render(&mut studio, &ctx, vec![]);
        let clock = ctx
            .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("rotation-clock-test-rect")))
            .unwrap();
        render(
            &mut studio,
            &ctx,
            click(clock_label_rect(clock, 6).center()),
        );
        assert_eq!(studio.history.undo.len(), 1);
        assert!(!ctx.memory(|memory| memory.is_popup_open(egui::Id::new("rotation-clock-popup"))));
    }
    #[test]
    fn accessible_rotation_button_builds_without_reentering_the_context_lock() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut studio = Studio::initialize(&ctx, false, None);
            let id = studio
                .doc
                .add("Rectangle", Geometry::Rectangle, [10.0, 20.0], [10.0, 4.0]);
            studio.selected = Some(id);
            studio.selection.insert(id);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| studio.rotation_buttons(ui, ctx));
                });
            });
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(3))
            .expect("AccessKit rotation frame must finish without a context-lock deadlock");
    }
}
