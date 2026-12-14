//! Shared precise arrows around egui's native drag/text numeric editor.
use eframe::egui::{self, emath::Numeric, Response, Ui, Widget};
use std::{cell::RefCell, ops::RangeInclusive, rc::Rc};

type Value<'a> = Rc<RefCell<dyn FnMut(Option<f64>) -> f64 + 'a>>;
pub(super) struct DragValue<'a> {
    inner: egui::DragValue<'a>,
    value: Value<'a>,
    range: RangeInclusive<f64>,
    step: f64,
    integral: bool,
    preserve_unedited_value: bool,
    caption: Option<(egui::Id, String)>,
}
impl<'a> DragValue<'a> {
    pub fn new<N: Numeric>(value: &'a mut N) -> Self {
        let mut result = Self::from_get_set(move |next| {
            if let Some(next) = next {
                *value = N::from_f64(next);
            }
            value.to_f64()
        });
        if N::INTEGRAL {
            result = result.max_decimals(0).range(N::MIN..=N::MAX).speed(0.25);
            result.integral = true;
        }
        result
    }
    pub fn from_get_set(get_set: impl FnMut(Option<f64>) -> f64 + 'a) -> Self {
        let value: Value<'a> = Rc::new(RefCell::new(get_set));
        let shared = value.clone();
        Self {
            inner: egui::DragValue::from_get_set(move |next| (shared.borrow_mut())(next)),
            value,
            range: f64::NEG_INFINITY..=f64::INFINITY,
            step: 1.,
            integral: false,
            preserve_unedited_value: false,
            caption: None,
        }
    }
    pub fn speed(mut self, value: impl Into<f64>) -> Self {
        let value = value.into();
        self.inner = self.inner.speed(value);
        self.step = if value > 0. && value < 0.1 { value } else { 1. };
        self
    }
    pub fn range<N: Numeric>(mut self, range: RangeInclusive<N>) -> Self {
        self.range = range.start().to_f64()..=range.end().to_f64();
        self.inner = self.inner.range(range);
        self
    }
    pub fn clamp_existing_to_range(mut self, value: bool) -> Self {
        self.inner = self.inner.clamp_existing_to_range(value);
        self
    }
    pub fn preserve_unedited_value(mut self) -> Self {
        self.preserve_unedited_value = true;
        self
    }
    pub fn fixed_decimals(mut self, value: usize) -> Self {
        self.inner = self.inner.fixed_decimals(value);
        self
    }
    pub fn max_decimals(mut self, value: usize) -> Self {
        self.inner = self.inner.max_decimals(value);
        self
    }
    pub fn update_while_editing(mut self, value: bool) -> Self {
        self.inner = self.inner.update_while_editing(value);
        self
    }
    pub fn prefix(mut self, value: impl ToString) -> Self {
        self.inner = self.inner.prefix(value);
        self
    }
    pub fn custom_formatter(
        mut self,
        formatter: impl 'a + Fn(f64, RangeInclusive<usize>) -> String,
    ) -> Self {
        self.inner = self.inner.custom_formatter(formatter);
        self
    }
    pub fn suffix(mut self, value: impl ToString) -> Self {
        self.inner = self.inner.suffix(value);
        self
    }

    pub fn labelled_by(mut self, caption: egui::Id, name: String) -> Self {
        self.caption = Some((caption, name));
        self
    }
}
fn stepped(value: f64, direction: f64, step: f64, range: &RangeInclusive<f64>) -> f64 {
    if !value.is_finite() {
        return value;
    }
    (value + direction * step).clamp(*range.start(), *range.end())
}
pub(super) fn modified_step(base: f64, integral: bool, modifiers: egui::Modifiers) -> f64 {
    let step =
        base * if modifiers.shift { 10. } else { 1. } * if modifiers.ctrl { 0.1 } else { 1. };
    if integral {
        step.max(1.)
    } else {
        step
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Interaction {
    Drag,
    Steps { integral: bool },
}

#[derive(Clone, Copy)]
struct InteractionOwner {
    id: egui::Id,
    pass: u64,
    interaction: Interaction,
}

fn record_interaction(response: &Response, integral: bool) {
    let ctx = &response.ctx;
    let pass = ctx.cumulative_pass_nr();
    let interaction = if !response.enabled() {
        None
    } else if response.dragged() {
        Some(Interaction::Drag)
    } else if response.has_focus() {
        Some(Interaction::Steps { integral })
    } else {
        None
    };
    let changed = ctx.data_mut(|data| {
        let key = egui::Id::new("numeric-guide-owner");
        let previous = data.get_temp::<InteractionOwner>(key);
        match interaction {
            Some(interaction) => {
                data.insert_temp(
                    key,
                    InteractionOwner {
                        id: response.id,
                        pass,
                        interaction,
                    },
                );
                previous
                    .is_none_or(|owner| owner.id != response.id || owner.interaction != interaction)
            }
            None if previous.is_some_and(|owner| owner.id == response.id) => {
                data.remove::<InteractionOwner>(key);
                true
            }
            None => false,
        }
    });
    if changed {
        ctx.request_repaint();
    }
}

pub(super) fn cancel_value_edit(ctx: &egui::Context, id: egui::Id) {
    if ctx.dragged_id() == Some(id) {
        ctx.stop_dragging();
    }
    ctx.data_mut(|data| data.remove::<String>(id));
    ctx.memory_mut(|memory| memory.surrender_focus(id));
}

#[derive(Default)]
pub(super) struct FieldEdits {
    pub changed: bool,
    pub active: Option<egui::Id>,
    pub changed_active: Option<egui::Id>,
    pub typing: bool,
}

impl FieldEdits {
    pub fn include(&mut self, response: &Response) {
        let active = (response.dragged() || response.has_focus()).then_some(response.id);
        if let Some(id) = active {
            self.active = active;
            self.typing = response
                .ctx
                .data(|data| data.get_temp::<String>(id).is_some());
        }
        if response.changed() {
            self.changed = true;
            self.changed_active = self.changed_active.or(active);
        }
        if response.lost_focus() {
            response
                .ctx
                .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        }
    }
}

pub(super) fn interaction_hint_key(ctx: &egui::Context) -> Option<&'static str> {
    let owner =
        ctx.data(|data| data.get_temp::<InteractionOwner>(egui::Id::new("numeric-guide-owner")))?;
    // Some editors render after the status bar. Confirm ownership with egui
    // even when the registration is from the immediately preceding pass.
    let (focused, modifiers) = ctx.input(|input| (input.focused, input.modifiers));
    if !focused || ctx.cumulative_pass_nr().saturating_sub(owner.pass) > 1 {
        return None;
    }
    match owner.interaction {
        Interaction::Drag if ctx.dragged_id() == Some(owner.id) => {
            Some(if modifiers.shift_only() {
                "numeric.drag_fine"
            } else {
                "numeric.drag_hint"
            })
        }
        Interaction::Steps { integral } if ctx.memory(|memory| memory.has_focus(owner.id)) => {
            let key = if !modifiers.alt && !modifiers.mac_cmd && (modifiers.ctrl || modifiers.shift)
            {
                let multiplier = modified_step(1., integral, modifiers);
                if multiplier > 1. {
                    "numeric.steps_fast"
                } else if multiplier < 1. {
                    "numeric.steps_fine"
                } else {
                    "numeric.steps_normal"
                }
            } else if integral {
                "numeric.integer_steps_hint"
            } else {
                "numeric.steps_hint"
            };
            Some(key)
        }
        _ => None,
    }
}

impl Widget for DragValue<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let Self {
            inner,
            value,
            range,
            step,
            integral,
            preserve_unedited_value,
            caption,
        } = self;
        let base_step = if integral { 1. } else { step };
        let pointer_step = ui.input(|i| modified_step(base_step, integral, i.modifiers));
        let height = ui
            .available_height()
            .min(
                ui.spacing()
                    .interact_size
                    .y
                    .max(super::form_controls::FIELD_HEIGHT),
            )
            .max(20.);
        let width = if ui.layout().horizontal_justify() {
            ui.available_width()
        } else {
            92.
        };
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(width.max(40.), height), egui::Sense::hover());
        // One reserved background below all value/arrow ink, one complete border.
        let background = ui.painter().add(egui::Shape::Noop);
        let content = rect.shrink(2.);
        let arrows = egui::Rect::from_min_max(
            egui::pos2(content.right() - 16., content.top()),
            content.max,
        );
        let value_rect = egui::Rect::from_min_max(
            egui::pos2(content.left(), rect.top() + 1.),
            egui::pos2(arrows.left() - 2., rect.bottom() - 1.),
        );
        let mut changed = false;
        // The outer rectangle already owns allocation, including the arrows.
        let mut child = ui.new_child(
            egui::UiBuilder::new().max_rect(value_rect).layout(
                egui::Layout::centered_and_justified(egui::Direction::TopDown)
                    .with_cross_align(egui::Align::Min),
            ),
        );
        let response = {
            child.set_clip_rect(child.clip_rect().intersect(value_rect));
            // The native button/text editor must fit this field's height,
            // rather than inheriting toolbar button padding/minimums.
            child.spacing_mut().button_padding = egui::vec2(4., 0.);
            child.spacing_mut().interact_size = egui::vec2(0., value_rect.height());
            let id = child.next_auto_id();
            if !child.is_enabled()
                && (child.memory(|memory| memory.has_focus(id) || memory.had_focus_last_frame(id))
                    || child.ctx().dragged_id() == Some(id))
            {
                cancel_value_edit(child.ctx(), id);
            }
            // Acquire the actual activating click before native DragValue chooses its edit branch.
            let activating = child.is_enabled() && !child.memory(|m| m.has_focus(id))
                && child.ctx().read_response(id).is_some_and(|r| r.clicked())
                && child.input(|input| {
                    let release=input.events.iter().rposition(|event|matches!(event,
                        egui::Event::PointerButton{pos,button:egui::PointerButton::Primary,pressed:false,..} if value_rect.contains(*pos)));
                    release.is_some_and(|at| input.events[at+1..].iter().any(|event|matches!(event,egui::Event::Text(_) | egui::Event::Paste(_))))
                });
            if activating {
                child.memory_mut(|m| m.request_focus(id));
            }
            // Consume only this editor's step keys, before native text parsing.
            if child.is_enabled() && child.memory(|m| m.has_focus(id)) {
                let delta = child.input_mut(|input| {
                    let mut delta = 0.;
                    input.events.retain(|event| {
                        if let egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } = event
                        {
                            if !modifiers.alt && !modifiers.mac_cmd {
                                let direction = match key {
                                    egui::Key::ArrowUp => 1.,
                                    egui::Key::ArrowDown => -1.,
                                    _ => return true,
                                };
                                delta += direction * modified_step(base_step, integral, *modifiers);
                                return false;
                            }
                        }
                        true
                    });
                    delta
                });
                if delta != 0. {
                    let current = (value.borrow_mut())(None);
                    let next = stepped(current, delta, 1., &range);
                    if next != current {
                        (value.borrow_mut())(Some(next));
                        changed = true;
                        child.data_mut(|d| d.remove::<String>(id));
                    }
                }
            }
            // Keep native drag/text/focus, suppress only the nested frame.
            super::form_controls::apply_text_edit_style(&mut child);
            let visuals = child.visuals_mut();
            visuals.extreme_bg_color = egui::Color32::TRANSPARENT;
            // TextEdit uses selection.stroke for its focused frame; retain
            // selection ink but let the outer field own the outline.
            visuals.selection.stroke.width = 0.;
            for widget in [
                &mut visuals.widgets.noninteractive,
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
                &mut visuals.widgets.open,
            ] {
                widget.bg_fill = egui::Color32::TRANSPARENT;
                widget.weak_bg_fill = egui::Color32::TRANSPARENT;
                widget.bg_stroke = egui::Stroke::NONE;
                widget.expansion = 0.;
            }
            // TextEdit resolves pointer selection before keyboard events. Apply the normal
            // initial Select All immediately before literal input, then remove our local command.
            let select_all = egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            };
            let inserted = if activating {
                child.input_mut(|input| {
                let release=input.events.iter().rposition(|event|matches!(event,
                    egui::Event::PointerButton{pos,button:egui::PointerButton::Primary,pressed:false,..} if value_rect.contains(*pos)))?;
                let at=release+1+input.events[release+1..].iter().position(|event|matches!(event,egui::Event::Text(_)|egui::Event::Paste(_)))?;
                input.events.insert(at,select_all.clone());Some(at)
            })
            } else {
                None
            };
            let continuing_text_edit = preserve_unedited_value
                && child.memory(|memory| memory.had_focus_last_frame(id))
                && child.data(|data| data.get_temp::<String>(id).is_some());
            // A deferred native edit would parse its formatted display text
            // even when Enter is the only input since acquiring focus.
            if preserve_unedited_value
                && !continuing_text_edit
                && child.memory(|memory| memory.has_focus(id))
                && child.input(|input| {
                    input.key_pressed(egui::Key::Enter)
                        && !input.events.iter().any(|event| match event {
                            egui::Event::Text(_)
                            | egui::Event::Paste(_)
                            | egui::Event::Cut
                            | egui::Event::Ime(_) => true,
                            egui::Event::Key {
                                key, pressed: true, ..
                            } => *key != egui::Key::Enter,
                            _ => false,
                        })
                })
            {
                child.memory_mut(|memory| memory.surrender_focus(id));
                child.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
            let response = child.add(inner);
            // Discard untouched formatted text so native DragValue cannot parse
            // it as a new value when it processes focus changes on the next pass.
            if preserve_unedited_value
                && (!response.has_focus() || (!continuing_text_edit && !response.changed()))
            {
                child.data_mut(|data| data.remove::<String>(id));
            }
            if let Some(at) = inserted {
                child.input_mut(|input| {
                    if input.events.get(at) == Some(&select_all) {
                        input.events.remove(at);
                    }
                });
            }
            response
        };
        let mut response = match &caption {
            Some((caption, _)) => response.labelled_by(*caption),
            None => response,
        };
        let language = super::localization::locale(ui.ctx());
        let mut arrow_hovered = false;
        for (index, direction) in [(0, 1.), (1, -1.)] {
            let target = egui::Rect::from_min_size(
                arrows.min + egui::vec2(0., index as f32 * arrows.height() / 2.),
                egui::vec2(arrows.width(), arrows.height() / 2.),
            );
            let current = (value.borrow_mut())(None);
            let next = stepped(current, direction, pointer_step, &range);
            let mut arrow_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt((response.id, index))
                    .max_rect(target),
            );
            if !ui.is_enabled() || next == current {
                arrow_ui.disable();
            }
            let arrow = arrow_ui.interact(
                target,
                response.id.with(("step", index)),
                // The value is the compound control's Tab stop. Up/Down step it.
                egui::Sense::click() - egui::Sense::focusable_noninteractive(),
            );
            let label = super::localization::text_for(
                language,
                if index == 0 {
                    "numeric.increment"
                } else {
                    "numeric.decrement"
                },
            );
            arrow.widget_info(|| {
                let name = if let Some((_, field)) = &caption {
                    super::localization::text_with_for(
                        language,
                        if index == 0 {
                            "numeric.increment_field"
                        } else {
                            "numeric.decrement_field"
                        },
                        &[("field", field.clone())],
                    )
                } else {
                    label.clone()
                };
                egui::WidgetInfo::labeled(egui::WidgetType::Button, arrow.enabled(), name)
            });
            let control_secondary = cfg!(target_os = "macos")
                && arrow.secondary_clicked()
                && ui.input(|input| {
                    input.events.iter().any(|event| {
                        matches!(event,
                    egui::Event::PointerButton { button: egui::PointerButton::Secondary,
                        pressed: false, modifiers, .. } if modifiers.ctrl)
                    })
                });
            if arrow.clicked() || control_secondary {
                // A modifier can be released later in the same native frame.
                // Use the click event's modifiers rather than that final state.
                let modifiers = ui.input(|input| {
                    input
                        .events
                        .iter()
                        .rev()
                        .find_map(|event| match event {
                            egui::Event::PointerButton {
                                pos,
                                button,
                                pressed: false,
                                modifiers,
                            } if target.contains(*pos)
                                && (*button == egui::PointerButton::Primary
                                    || control_secondary) =>
                            {
                                Some(*modifiers)
                            }
                            _ => None,
                        })
                        .unwrap_or(input.modifiers)
                });
                let next = stepped(
                    current,
                    direction,
                    modified_step(base_step, integral, modifiers),
                    &range,
                );
                (value.borrow_mut())(Some(next));
                changed = true;
            }
            let painter = ui
                .painter()
                .with_clip_rect(ui.clip_rect().intersect(content));
            if arrow.hovered() && arrow.enabled() {
                arrow_hovered = true;
                painter.rect_filled(target, 2., ui.visuals().widgets.hovered.bg_fill);
            }
            let ink = if arrow.enabled() {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            let c = target.center();
            let sign = if index == 0 { -1. } else { 1. };
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + egui::vec2(-3., -sign * 1.5),
                    c + egui::vec2(3., -sign * 1.5),
                    c + egui::vec2(0., sign * 2.),
                ],
                ink,
                egui::Stroke::NONE,
            ));
            arrow.on_hover_text(format!(
                "{label} {pointer_step}\n{}",
                super::localization::text(
                    ui.ctx(),
                    if integral {
                        "numeric.integer_shift_step"
                    } else {
                        "numeric.shift_step"
                    }
                )
            ));
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("numeric-stepper-geometry", response.id, index)),
                    target,
                )
            });
        }
        let visuals = if response.has_focus() {
            &ui.visuals().widgets.active
        } else if response.hovered() || arrow_hovered {
            &ui.visuals().widgets.hovered
        } else {
            &ui.visuals().widgets.inactive
        };
        let radius = visuals.corner_radius;
        let stroke = if response.has_focus() {
            if ui.visuals().dark_mode {
                ui.visuals().selection.stroke
            } else {
                egui::Stroke::new(1., super::BLUE)
            }
        } else {
            visuals.bg_stroke
        };
        ui.painter().set(
            background,
            egui::Shape::rect_filled(rect, radius, super::form_controls::field_fill(ui)),
        );
        ui.painter()
            .rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
        ui.painter().line_segment(
            [
                egui::pos2(arrows.left() - 1., content.top() + 1.),
                egui::pos2(arrows.left() - 1., content.bottom() - 1.),
            ],
            ui.visuals().widgets.inactive.bg_stroke,
        );
        response.rect = rect;
        if changed {
            response.mark_changed();
        }
        record_interaction(&response, integral);
        response
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_visits_adjacent_values_in_both_directions_and_steps_the_focused_value() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut values = [125., 70.];
        let mut frame = |events: Vec<egui::Event>| {
            let mut ids = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            for value in &mut values {
                                ids.push(ui.add(DragValue::new(value).suffix(" mm")).id);
                            }
                        });
                    });
                },
            );
            ids
        };
        let key = |key, modifiers| egui::Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        let ids = frame(vec![]);
        ctx.memory_mut(|m| m.request_focus(ids[0]));
        frame(vec![]);
        frame(vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
        frame(vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
        frame(vec![key(egui::Key::ArrowUp, egui::Modifiers::NONE)]);
        frame(vec![key(egui::Key::Tab, egui::Modifiers::SHIFT)]);
        frame(vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
        assert_eq!(values, [125., 71.]);
    }

    #[test]
    fn focused_number_paints_outline_and_selection_in_both_themes() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let mut visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            visuals.selection.stroke = egui::Stroke::new(1., egui::Color32::WHITE);
            visuals.selection.bg_fill = super::super::BLUE;
            ctx.set_visuals(visuals);
            let original = 20.000_002_f64;
            let mut value = original;
            let mut id = None;
            let mut frame = |focus, events| {
                let mut field = egui::Rect::NOTHING;
                let output = ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        if let Some(id) = focus {
                            ctx.memory_mut(|memory| memory.request_focus(id));
                        }
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let response = ui.add(
                                DragValue::new(&mut value)
                                    .fixed_decimals(2)
                                    .preserve_unedited_value(),
                            );
                            id = Some(response.id);
                            field = response.rect;
                        });
                    },
                );
                (id, field, output.shapes)
            };
            let (id, _, _) = frame(None, Vec::new());
            frame(id, Vec::new());
            let (_, field, shapes) = frame(
                None,
                vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
            );
            let expected = if dark {
                egui::Color32::WHITE
            } else {
                super::super::BLUE
            };
            assert!(shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Rect(shape) if shape.rect == field && shape.stroke.color == expected && shape.stroke.width == 1.)));
            let highlight = if dark {
                super::super::ui::DARK_ACTIVE_FILL
            } else {
                super::super::form_controls::LIGHT_TEXT_SELECTION_FILL
            };
            assert!(
                super::super::form_controls::selection_is_painted(&shapes, highlight),
                "{dark}: selected number did not paint its editing highlight"
            );
            assert_eq!(value.to_bits(), original.to_bits());
        }
    }

    #[test]
    fn focused_step_guidance_matches_fractional_and_integer_multipliers() {
        let ctx = egui::Context::default();
        let mut value = 30.;
        let id = frame(&ctx, &mut value, vec![], true).id;
        ctx.memory_mut(|memory| memory.request_focus(id));
        for (modifiers, hint) in [
            (egui::Modifiers::SHIFT, "numeric.steps_fast"),
            (egui::Modifiers::CTRL, "numeric.steps_fine"),
            (
                egui::Modifiers::SHIFT | egui::Modifiers::CTRL,
                "numeric.steps_normal",
            ),
        ] {
            frame(
                &ctx,
                &mut value,
                vec![key(egui::Key::ArrowUp, modifiers)],
                true,
            );
            assert_eq!(interaction_hint_key(&ctx), Some(hint));
        }
        assert!((value - 41.1).abs() < 1e-12);
        ctx.memory_mut(|memory| memory.surrender_focus(id));
        assert_eq!(interaction_hint_key(&ctx), None);

        let ctx = egui::Context::default();
        let mut integer = 30_u8;
        let id = frame_speed(&ctx, &mut integer, vec![], true, 0.25).id;
        ctx.memory_mut(|memory| memory.request_focus(id));
        frame_speed(&ctx, &mut integer, vec![], true, 0.25);
        assert_eq!(
            interaction_hint_key(&ctx),
            Some("numeric.integer_steps_hint")
        );
        frame_speed(
            &ctx,
            &mut integer,
            vec![key(egui::Key::ArrowUp, egui::Modifiers::CTRL)],
            true,
            0.25,
        );
        assert_eq!(interaction_hint_key(&ctx), Some("numeric.steps_normal"));
        assert_eq!(integer, 31);
    }

    #[test]
    fn stationary_double_click_after_distant_pointer_does_not_publish_a_resize() {
        for coalesced in [false, true] {
            for enabled in [false, true] {
                for previous in [egui::pos2(380., 180.), egui::pos2(1., 1.)] {
                    let ctx = egui::Context::default();
                    let mut value = 60.;
                    let initial = frame(&ctx, &mut value, vec![], enabled);
                    frame(
                        &ctx,
                        &mut value,
                        vec![egui::Event::PointerMoved(previous)],
                        enabled,
                    );
                    let pos = initial.rect.left_center() + egui::vec2(25., 0.);
                    for click_index in 0..2 {
                        let events = vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: true,
                                modifiers: egui::Modifiers::NONE,
                            },
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: false,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ];
                        if coalesced {
                            let response = frame(&ctx, &mut value, events, enabled);
                            assert!(!response.changed());
                        } else {
                            for event in events {
                                let response = frame(&ctx, &mut value, vec![event], enabled);
                                assert!(!response.changed());
                                assert_eq!(value, 60.);
                            }
                        }
                        assert_eq!(value, 60., "coalesced={coalesced} enabled={enabled} click={click_index} previous={previous:?}");
                    }
                }
            }
        }
    }
    #[test]
    fn activation_release_and_first_text_same_frame_preserves_complete_number() {
        for select_all in [false, true] {
            for first_chunk in ["88", "88.125"] {
                let ctx = egui::Context::default();
                let mut value = 12.375;
                let r = frame(&ctx, &mut value, vec![], true);
                let pos = r.rect.left_center() + egui::vec2(30., 0.);
                frame(
                    &ctx,
                    &mut value,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    true,
                );
                let mut events = vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }];
                if select_all {
                    events.push(key(egui::Key::A, egui::Modifiers::COMMAND));
                }
                events.push(egui::Event::Text(first_chunk.into()));
                frame(&ctx, &mut value, events, true);
                let tail = if first_chunk == "88" { ".125" } else { "" };
                frame(&ctx, &mut value, vec![egui::Event::Text(tail.into())], true);
                frame(
                    &ctx,
                    &mut value,
                    vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
                    true,
                );
                assert_eq!(
                    value, 88.125,
                    "select_all={select_all} first_chunk={first_chunk}"
                );
            }
        }
    }
    #[test]
    fn activation_literal_partitions_paste_and_immediate_enter_keep_complete_input() {
        for coalesced_down in [false, true] {
            for select_all in [false, true] {
                let ctx = egui::Context::default();
                let mut value = 12.375;
                let r = frame(&ctx, &mut value, vec![], true);
                let pos = r.rect.left_center() + egui::vec2(30., 0.);
                let down = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                let mut events = if coalesced_down {
                    down.clone()
                } else {
                    frame(&ctx, &mut value, down, true);
                    Vec::new()
                };
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                });
                if select_all {
                    events.push(key(egui::Key::A, egui::Modifiers::COMMAND));
                }
                events.push(egui::Event::Paste("88.125".into()));
                events.push(key(egui::Key::Enter, egui::Modifiers::NONE));
                frame(&ctx, &mut value, events, true);
                if !select_all {
                    assert!(!ctx.input(|i|i.events.iter().any(|event|matches!(event,egui::Event::Key{key:egui::Key::A,modifiers,..} if modifiers.command))),"initial selection command must stay inside the value cell");
                }
                frame(&ctx, &mut value, vec![], true);
                assert_eq!(
                    value, 88.125,
                    "coalesced_down={coalesced_down} select_all={select_all}"
                );
            }
        }
    }
    #[test]
    fn following_label_stays_outside_complete_numeric_field_342() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let mut value = 12.375f64;
            let bits = value.to_bits();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(500., 300.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            let first = ui.add(DragValue::new(&mut value).suffix(" mm"));
                            let next = ui.label("Y");
                            assert!(
                                next.rect.left()
                                    >= first.rect.right() + ui.spacing().item_spacing.x - 0.01,
                                "next label {:?} overlaps numeric field {:?}",
                                next.rect,
                                first.rect
                            );
                        });
                    });
                },
            );
            assert_eq!(value.to_bits(), bits);
        }
    }

    #[test]
    fn steps_preserve_fraction_and_respect_bounds_without_rounding_source() {
        assert_eq!(stepped(12.375, 1., 1., &(-100. ..=100.)), 13.375);
        assert_eq!(stepped(99.5, 1., 1., &(0. ..=100.)), 100.);
        assert_eq!(stepped(0., -1., 0.01, &(0. ..=1.)), 0.);
        assert!((stepped(0.123, 1., 0.01, &(0. ..=1.)) - 0.133).abs() < 1e-15);
    }
    fn frame(
        ctx: &egui::Context,
        value: &mut f64,
        events: Vec<egui::Event>,
        enabled: bool,
    ) -> Response {
        frame_speed(ctx, value, events, enabled, 0.25)
    }
    fn frame_speed<N: Numeric>(
        ctx: &egui::Context,
        value: &mut N,
        events: Vec<egui::Event>,
        enabled: bool,
        speed: f64,
    ) -> Response {
        let mut response = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400., 200.),
                )),
                modifiers: events
                    .iter()
                    .rev()
                    .find_map(|event| match event {
                        egui::Event::PointerButton { modifiers, .. }
                        | egui::Event::Key { modifiers, .. } => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or_default(),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    response = Some(
                        ui.add_enabled_ui(enabled, |ui| {
                            ui.add_sized(
                                [120., 28.],
                                DragValue::new(value)
                                    .range(0. ..=100.)
                                    .clamp_existing_to_range(false)
                                    .fixed_decimals(3)
                                    .speed(speed),
                            )
                        })
                        .inner,
                    );
                });
            },
        );
        response.unwrap()
    }
    fn click(ctx: &egui::Context, value: &mut f64, pos: egui::Pos2, enabled: bool) -> Response {
        frame(
            ctx,
            value,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            enabled,
        );
        frame(
            ctx,
            value,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            enabled,
        )
    }
    #[test]
    fn pointer_arrows_fit_the_field_step_exactly_and_disabled_does_not_write() {
        let ctx = egui::Context::default();
        let mut value = 12.375;
        let r = frame(&ctx, &mut value, vec![], true);
        assert!((r.rect.width() - 120.).abs() < 0.1, "{:?}", r.rect);
        let up = egui::pos2(r.rect.right() - 8., r.rect.top() + 6.);
        let down = egui::pos2(r.rect.right() - 8., r.rect.bottom() - 6.);
        assert!(click(&ctx, &mut value, up, true).changed());
        assert_eq!(value, 13.375);
        assert!(click(&ctx, &mut value, down, true).changed());
        assert_eq!(value, 12.375);
        assert!(!click(&ctx, &mut value, up, false).changed());
        assert_eq!(value, 12.375);
        value = 100.;
        assert!(!click(&ctx, &mut value, up, true).changed());
        assert_eq!(value, 100.);
    }
    #[test]
    fn shift_click_survives_modifier_release_in_same_native_frame() {
        let ctx = egui::Context::default();
        let mut value = 12.375;
        let r = frame(&ctx, &mut value, vec![], true);
        let pos = egui::pos2(r.rect.right() - 8., r.rect.top() + 6.);
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut value,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::SHIFT,
                    },
                    egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: false,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                true,
            );
        }
        assert_eq!(value, 22.375);
    }
    #[test]
    fn drag_still_changes_the_value_without_touching_arrows() {
        let ctx = egui::Context::default();
        let mut value = 12.;
        let r = frame(&ctx, &mut value, vec![], true);
        let from = r.rect.left_center() + egui::vec2(20., 0.);
        frame(
            &ctx,
            &mut value,
            vec![
                egui::Event::PointerMoved(from),
                egui::Event::PointerButton {
                    pos: from,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            true,
        );
        frame(
            &ctx,
            &mut value,
            vec![egui::Event::PointerMoved(from + egui::vec2(24., 0.))],
            true,
        );
        assert!(value > 12.);
    }
    #[test]
    fn shift_pointer_multiplies_step_and_targets_stay_inside_one_field_328() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut value = 12.375;
        let r = frame(&ctx, &mut value, vec![], true);
        let up = ctx
            .data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("numeric-stepper-geometry", r.id, 0)))
            })
            .unwrap();
        let down = ctx
            .data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("numeric-stepper-geometry", r.id, 1)))
            })
            .unwrap();
        assert!(r.rect.shrink(1.).contains_rect(up) && r.rect.shrink(1.).contains_rect(down));
        assert_eq!(up.center().x, down.center().x);
        assert_eq!(up.bottom(), down.top());
        for (target, expected) in [(up, 22.375), (down, 12.375)] {
            for pressed in [true, false] {
                frame(
                    &ctx,
                    &mut value,
                    vec![
                        egui::Event::PointerMoved(target.center()),
                        egui::Event::PointerButton {
                            pos: target.center(),
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::SHIFT,
                        },
                    ],
                    true,
                );
            }
            assert_eq!(value, expected);
        }
        value = 99.5;
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut value,
                vec![egui::Event::PointerButton {
                    pos: up.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::SHIFT,
                }],
                true,
            );
        }
        assert_eq!(value, 100.);
    }
    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }
    #[test]
    fn focused_keyboard_steps_preserve_fraction_and_shift_is_ten_times_328() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut value = 12.375;
        let r = frame(&ctx, &mut value, vec![], true);
        ctx.memory_mut(|m| m.request_focus(r.id));
        frame(&ctx, &mut value, vec![], true);
        for (direction, modifier, expected) in [
            (egui::Key::ArrowUp, egui::Modifiers::NONE, 13.375),
            (egui::Key::ArrowUp, egui::Modifiers::SHIFT, 23.375),
            (egui::Key::ArrowDown, egui::Modifiers::SHIFT, 13.375),
        ] {
            assert!(frame(&ctx, &mut value, vec![key(direction, modifier)], true).changed());
            assert_eq!(value, expected);
        }
        let before = value;
        ctx.data_mut(|data| data.insert_temp(r.id, "98.75".to_owned()));
        frame(
            &ctx,
            &mut value,
            vec![key(egui::Key::ArrowUp, egui::Modifiers::SHIFT)],
            false,
        );
        assert_eq!(value, before);
        assert!(ctx.data(|data| data.get_temp::<String>(r.id).is_none()));
    }
    #[test]
    fn control_steps_are_fine_and_combined_modifiers_cancel() {
        let ctrl_shift = egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        for (modifier, expected) in [(egui::Modifiers::CTRL, 12.475), (ctrl_shift, 13.375)] {
            let ctx = egui::Context::default();
            let mut value = 12.375;
            let r = frame(&ctx, &mut value, vec![], true);
            let pos = egui::pos2(r.rect.right() - 8., r.rect.top() + 6.);
            for pressed in [true, false] {
                frame(
                    &ctx,
                    &mut value,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: modifier,
                        },
                        key(egui::Key::A, egui::Modifiers::NONE),
                    ],
                    true,
                );
            }
            assert!((value - expected).abs() < 1e-12);
            ctx.memory_mut(|m| m.request_focus(r.id));
            frame(&ctx, &mut value, vec![], true);
            frame(
                &ctx,
                &mut value,
                vec![key(egui::Key::ArrowDown, modifier)],
                true,
            );
            assert!((value - 12.375).abs() < 1e-12);
            let before = value;
            frame(
                &ctx,
                &mut value,
                vec![key(egui::Key::ArrowUp, modifier)],
                false,
            );
            assert_eq!(value, before);
        }
        assert!((modified_step(0.01, false, egui::Modifiers::CTRL) - 0.001).abs() < 1e-15);
        let ctx = egui::Context::default();
        let mut integer = 3_i32;
        let r = frame_speed(&ctx, &mut integer, vec![], true, 0.25);
        ctx.memory_mut(|m| m.request_focus(r.id));
        frame_speed(
            &ctx,
            &mut integer,
            vec![key(egui::Key::ArrowUp, egui::Modifiers::CTRL)],
            true,
            0.25,
        );
        assert_eq!(integer, 4);
        assert_eq!(modified_step(1., true, ctrl_shift), 1.);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_control_secondary_click_steps_but_plain_secondary_does_not() {
        let ctx = egui::Context::default();
        let mut value = 12.375;
        let r = frame(&ctx, &mut value, vec![], true);
        let pos = egui::pos2(r.rect.right() - 8., r.rect.top() + 6.);
        for (modifiers, expected) in [
            (egui::Modifiers::NONE, 12.375),
            (egui::Modifiers::CTRL, 12.475),
        ] {
            for pressed in [true, false] {
                frame(
                    &ctx,
                    &mut value,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Secondary,
                            pressed,
                            modifiers,
                        },
                        key(egui::Key::A, egui::Modifiers::NONE),
                    ],
                    true,
                );
            }
            assert!((value - expected).abs() < 1e-12);
        }
    }
    #[test]
    fn typed_text_retains_native_commit_and_does_not_overlap_spinner_328() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut value = 12.375;
        let r = frame(&ctx, &mut value, vec![], true);
        ctx.memory_mut(|m| m.request_focus(r.id));
        frame(&ctx, &mut value, vec![], true);
        frame(
            &ctx,
            &mut value,
            vec![
                key(egui::Key::A, egui::Modifiers::COMMAND),
                egui::Event::Text("45.625".into()),
            ],
            true,
        );
        frame(
            &ctx,
            &mut value,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
            true,
        );
        assert_eq!(value, 45.625);
    }
    #[test]
    fn shift_respects_fine_and_integer_discrete_steps_328() {
        let ctx = egui::Context::default();
        let mut fine = 0.123_f64;
        let r = frame_speed(&ctx, &mut fine, vec![], true, 0.01);
        let pos = egui::pos2(r.rect.right() - 10., r.rect.top() + 6.);
        for pressed in [true, false] {
            frame_speed(
                &ctx,
                &mut fine,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::SHIFT,
                    },
                ],
                true,
                0.01,
            );
        }
        assert!((fine - 0.223).abs() < 1e-15);
        let ctx = egui::Context::default();
        let mut integer = 3_i32;
        let r = frame_speed(&ctx, &mut integer, vec![], true, 0.01);
        let pos = egui::pos2(r.rect.right() - 10., r.rect.top() + 6.);
        for pressed in [true, false] {
            frame_speed(
                &ctx,
                &mut integer,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::SHIFT,
                    },
                ],
                true,
                0.01,
            );
        }
        assert_eq!(integer, 13);
    }
    #[test]
    fn value_text_fits_inside_complete_field_with_toolbar_padding_328() {
        for dark in [false, true] {
            for height in [24., 28., 32.] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut value = 36.24_f64;
                let mut response = None;
                for focused in [false, true] {
                    if focused {
                        let id = response.as_ref().map(|r: &Response| r.id).unwrap();
                        ctx.memory_mut(|m| m.request_focus(id));
                    }
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(400., 200.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                ui.spacing_mut().button_padding = egui::vec2(12., 7.);
                                ui.spacing_mut().interact_size.y = 32.;
                                response = Some(ui.add_sized(
                                    [120., height],
                                    DragValue::new(&mut value).fixed_decimals(2).suffix(" mm"),
                                ));
                            });
                        },
                    );
                    let field = response.as_ref().unwrap().rect;
                    let mut found = false;
                    for clipped in output.shapes {
                        if let egui::Shape::Text(text) = clipped.shape {
                            if text.galley.text().contains("36.24") {
                                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                                assert!(
                                    clipped.clip_rect.contains_rect(bounds),
                                    "{height}px focused={focused}: text {bounds:?} clip {:?}",
                                    clipped.clip_rect
                                );
                                assert!(
                                    (bounds.center().y - field.center().y).abs() < 1.,
                                    "value must be vertically centered"
                                );
                                found = true;
                            }
                        }
                    }
                    assert!(found, "missing actual numeric text shape");
                    assert_eq!(value, 36.24);
                }
            }
        }
    }
    #[test]
    fn narrow_field_keeps_leading_numeric_digits_inside_clip_328() {
        let ctx = egui::Context::default();
        let mut value = 1000.;
        let mut found = false;
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().button_padding = egui::vec2(12., 7.);
                ui.add_sized(
                    [92., 24.],
                    DragValue::new(&mut value)
                        .fixed_decimals(0)
                        .suffix(" mm/min"),
                );
            });
        });
        for clipped in out.shapes {
            if let egui::Shape::Text(text) = clipped.shape {
                if text.galley.text().contains("1000") {
                    assert!(
                        text.pos.x >= clipped.clip_rect.left(),
                        "leading digits clipped"
                    );
                    found = true;
                }
            }
        }
        assert!(found);
        assert_eq!(value, 1000.);
    }
}
