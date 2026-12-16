//! Reserve footer space before controls; draw current action eligibility afterward.
use super::{form_controls::ACTION_HEIGHT, localization, BLUE};
use eframe::egui::{self, Align, Color32, Layout, Rect, Ui, UiBuilder, Vec2};

pub(super) struct EditorFooter {
    rect: Rect,
    clip: Rect,
    body: Rect,
}
#[derive(Default)]
pub(super) struct Actions {
    pub cancel: bool,
    pub apply: bool,
}
impl EditorFooter {
    pub fn reserve(ui: &mut Ui) -> Self {
        let available = ui.available_rect_before_wrap();
        let height =
            (ui.spacing().interact_size.y.max(ACTION_HEIGHT) + 12.).min(ui.clip_rect().height());
        let rect = Rect::from_min_max(
            available.left_bottom() - Vec2::new(0., height),
            available.right_bottom(),
        );
        let body = Rect::from_min_max(
            available.min,
            egui::pos2(available.right(), (rect.top() - 6.).max(available.top())),
        );
        Self {
            rect,
            clip: ui.clip_rect().intersect(rect),
            body,
        }
    }
    /// Reserve the footer directly beneath a dialog body that already has its height.
    pub fn below<R>(ui: &mut Ui, add_actions: impl FnOnce(Self, &mut Ui) -> R) -> R {
        let size = Vec2::new(
            ui.available_width(),
            ui.spacing().interact_size.y.max(ACTION_HEIGHT) + 12.,
        );
        ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(size);
            let footer = Self::reserve(ui);
            add_actions(footer, ui)
        })
        .inner
    }
    pub fn body(&self, ui: &mut Ui) -> Ui {
        let mut body = ui.new_child(
            UiBuilder::new()
                .id_salt("editor-body")
                .max_rect(self.body)
                .layout(Layout::top_down(Align::Min)),
        );
        body.set_clip_rect(ui.clip_rect().intersect(self.body));
        // Parameter fields must not sit beneath an expanding floating scrollbar.
        body.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        body
    }
    /// Place the reserved actions after the measured body at or above the cap.
    pub fn after_body(mut self, ui: &Ui, bottom: f32) -> Self {
        let bottom = bottom.clamp(self.body.top(), self.body.bottom());
        self.rect = self
            .rect
            .translate(Vec2::new(0., bottom - self.body.bottom()));
        self.clip = ui.clip_rect().intersect(self.rect);
        self
    }

    /// Stable navigation for a staged editor, using the shared footer reservation.
    pub fn guided(
        self,
        ui: &mut Ui,
        previous: bool,
        next: &str,
        enabled: bool,
        reason: &str,
    ) -> (bool, bool, bool) {
        let mut row = ui.new_child(
            UiBuilder::new()
                .id_salt("guided-editor-footer")
                .max_rect(
                    self.rect
                        .shrink2(Vec2::new(super::form_controls::FOCUS_CLEARANCE, 6.)),
                )
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.set_clip_rect(self.clip);
        let cancel = row
            .add_sized(
                [100., ACTION_HEIGHT],
                egui::Button::new(localization::text(row.ctx(), "settings_cancel")),
            )
            .clicked();
        let mut back = false;
        let mut forward = false;
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            forward = ui
                .add_enabled_ui(enabled, |ui| {
                    ui.add_sized(
                        [180., ACTION_HEIGHT],
                        egui::Button::new(egui::RichText::new(next).color(Color32::WHITE))
                            .fill(BLUE),
                    )
                })
                .inner
                .on_disabled_hover_text(reason)
                .clicked();
            back = ui
                .add_enabled_ui(previous, |ui| {
                    ui.add_sized(
                        [100., ACTION_HEIGHT],
                        egui::Button::new(localization::text(ui.ctx(), "variable.flow.back")),
                    )
                })
                .inner
                .clicked();
        });
        ui.expand_to_include_rect(self.rect);
        (cancel, back, forward)
    }
    /// Optional explicit secondary command; primary actions remain centered.
    pub fn secondary_action_with_reason(
        &self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        reason: Option<&str>,
    ) -> bool {
        let width = ((self.rect.width() - 240.) * 0.5 - 16.).clamp(0., 150.);
        let rect = Rect::from_min_size(
            self.rect.min + Vec2::new(2., 6.),
            Vec2::new(width, ACTION_HEIGHT),
        );
        self.secondary_at(ui, label, enabled, reason, rect)
    }
    /// Align a secondary command with its parameter column, preserving the footer.
    pub fn secondary_action_in_column(
        &self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        center_x: f32,
    ) -> bool {
        let width = ((self.rect.width() - 240.) * 0.5 - 16.).clamp(0., 150.);
        let rect = Rect::from_min_size(
            egui::pos2(center_x - width * 0.5, self.rect.top() + 6.),
            Vec2::new(width, ACTION_HEIGHT),
        );
        self.secondary_at(ui, label, enabled, None, rect)
    }
    fn secondary_at(
        &self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        reason: Option<&str>,
        rect: Rect,
    ) -> bool {
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt("editor-footer-secondary")
                .max_rect(rect),
        );
        child.set_clip_rect(self.clip);
        child
            .add_enabled_ui(enabled, |ui| {
                ui.add_sized([rect.width(), ACTION_HEIGHT], egui::Button::new(label))
            })
            .inner
            .on_disabled_hover_text(reason.unwrap_or_default())
            .clicked()
    }
    pub fn actions(self, ui: &mut Ui, can_apply: bool) -> Actions {
        self.actions_with_label(ui, can_apply, "layer_editor.apply")
    }
    pub fn actions_with_reason(self, ui: &mut Ui, can_apply: bool, reason: &str) -> Actions {
        let cancel = localization::text(ui.ctx(), "settings_cancel");
        let apply = localization::text(ui.ctx(), "layer_editor.apply");
        let (cancelled, applied, _rects) =
            self.show_with_reason(ui, &cancel, Some((&apply, can_apply)), reason);
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(egui::Id::new("editor-footer-action-rects"), _rects));
        Actions {
            cancel: cancelled,
            apply: applied,
        }
    }
    pub fn actions_with_label(self, ui: &mut Ui, can_apply: bool, key: &str) -> Actions {
        let cancel = localization::text(ui.ctx(), "settings_cancel");
        let apply = localization::text(ui.ctx(), key);
        let (cancelled, applied, _) = self.show(ui, &cancel, Some((&apply, can_apply)));
        Actions {
            cancel: cancelled,
            apply: applied,
        }
    }
    /// Captions resolved by the caller, for a dialog that previews another locale.
    pub fn actions_with_text(
        self,
        ui: &mut Ui,
        can_apply: bool,
        cancel: &str,
        apply: &str,
    ) -> Actions {
        self.actions_with_text_and_reason(ui, can_apply, cancel, apply, "")
    }
    /// Caller-resolved captions plus the reason shown while the action is off.
    pub fn actions_with_text_and_reason(
        self,
        ui: &mut Ui,
        can_apply: bool,
        cancel: &str,
        apply: &str,
        reason: &str,
    ) -> Actions {
        let (cancelled, applied, _) =
            self.show_with_reason(ui, cancel, Some((apply, can_apply)), reason);
        Actions {
            cancel: cancelled,
            apply: applied,
        }
    }
    /// A single dismissing command with the caller's label.
    pub fn dismiss(self, ui: &mut Ui, label: &str) -> bool {
        self.show(ui, label, None).0
    }
    pub fn close(self, ui: &mut Ui) -> bool {
        let close = localization::text(ui.ctx(), "measure.close");
        self.show(ui, &close, None).0
    }
    fn show(
        self,
        ui: &mut Ui,
        cancel: &str,
        apply: Option<(&str, bool)>,
    ) -> (bool, bool, Vec<Rect>) {
        self.show_with_reason(ui, cancel, apply, "")
    }
    fn show_with_reason(
        self,
        ui: &mut Ui,
        cancel: &str,
        apply: Option<(&str, bool)>,
        reason: &str,
    ) -> (bool, bool, Vec<Rect>) {
        self.show_colored(ui, cancel, apply, reason, BLUE)
    }

    pub fn destructive(self, ui: &mut Ui, label: &str, enabled: bool) -> Actions {
        let cancel = localization::text(ui.ctx(), "settings_cancel");
        let (cancel, apply, _) = self.show_colored(
            ui,
            &cancel,
            Some((label, enabled)),
            "",
            super::ui::DELETE_RED,
        );
        Actions { cancel, apply }
    }

    fn show_colored(
        self,
        ui: &mut Ui,
        cancel: &str,
        apply: Option<(&str, bool)>,
        reason: &str,
        color: Color32,
    ) -> (bool, bool, Vec<Rect>) {
        let mut row = ui.new_child(
            UiBuilder::new()
                .id_salt("editor-footer")
                .max_rect(
                    self.rect
                        .shrink2(Vec2::new(super::form_controls::FOCUS_CLEARANCE, 6.)),
                )
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.set_clip_rect(self.clip);
        let font = egui::TextStyle::Button.resolve(row.style());
        let width = |label: &str| {
            row.painter()
                .layout_no_wrap(label.into(), font.clone(), row.visuals().text_color())
                .size()
                .x
                + 24.
        };
        let available = row.available_width();
        let gap = if apply.is_some() {
            row.spacing().item_spacing.x
        } else {
            0.
        };
        let mut cancel_label = cancel.to_owned();
        let mut cancel_width = width(&cancel_label).max(104.);
        let mut apply_width = apply.map_or(0., |(label, _)| width(label).max(104.));
        if cancel_width + apply_width + gap > available {
            cancel_width = width(&cancel_label);
            apply_width = apply.map_or(0., |(label, _)| width(label));
        }
        if apply.is_some() && cancel_width + apply_width + gap > available {
            cancel_label = localization::text(row.ctx(), "footer.cancel_short");
            cancel_width = width(&cancel_label);
        }
        let total = cancel_width + apply_width + gap;
        row.add_space(((available - total) * 0.5).max(0.));
        let cancel_response = row
            .add_sized(
                [cancel_width, ACTION_HEIGHT],
                egui::Button::new(&cancel_label),
            )
            .on_hover_text(cancel);
        let mut rects = vec![cancel_response.rect];
        let applied = apply.is_some_and(|(label, enabled)| {
            let response = row
                .add_enabled_ui(enabled, |ui| {
                    ui.add_sized(
                        [apply_width, ACTION_HEIGHT],
                        egui::Button::new(egui::RichText::new(label).color(Color32::WHITE))
                            .fill(color),
                    )
                })
                .inner;
            rects.push(response.rect);
            if !enabled && !reason.is_empty() {
                row.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_description(reason);
                });
            }
            response.on_disabled_hover_text(reason).clicked()
        });
        ui.expand_to_include_rect(self.rect);
        (cancel_response.clicked(), applied, rects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn footer_buttons_are_inside_clip_centered_and_body_cannot_cover_them() {
        for size in [
            Vec2::new(1000., 700.),
            Vec2::new(1280., 820.),
            Vec2::new(1000., 160.),
        ] {
            for panel_width in [220., 260., 310.] {
                for locale in [
                    localization::UiLocale::English,
                    localization::UiLocale::Italian,
                ] {
                    let ctx = egui::Context::default();
                    localization::set_locale(&ctx, locale);
                    let mut checked = false;
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::SidePanel::right("test-editor")
                                .exact_width(panel_width)
                                .show(ctx, |ui| {
                                    ui.heading("Editor");
                                    let footer = EditorFooter::reserve(ui);
                                    let mut body = footer.body(ui);
                                    let ui = &mut body;
                                    let footer_rect = footer.rect;
                                    let clip = footer.clip;
                                    assert!(ui.max_rect().bottom() < footer_rect.top());
                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        for _ in 0..100 {
                                            ui.label("A long parameter form");
                                        }
                                    });
                                    let (_, applied, rects) = footer.show(
                                        ui,
                                        &localization::text(ctx, "settings_cancel"),
                                        Some((
                                            &localization::text(ctx, "layer_editor.apply"),
                                            false,
                                        )),
                                    );
                                    assert!(!applied);
                                    assert_eq!(rects.len(), 2);
                                    assert!(rects.iter().all(|r| clip.contains_rect(*r)));
                                    assert!(
                                        (rects[0].left() + rects[1].right()
                                            - 2. * footer_rect.center().x)
                                            .abs()
                                            < 1.
                                    );
                                    checked = true;
                                });
                        },
                    );
                    assert!(checked);
                }
            }
        }
    }
}
