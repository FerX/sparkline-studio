//! Presentation-only accounting, retained by its originating user turn.
use super::Conversation;
use crate::app::{
    icons,
    localization::{text, text_with},
};
use crate::assistant::{chat::ChatRole, chat_context::TurnUsage};
use eframe::egui::{self, RichText};
use std::collections::BTreeMap;

impl Conversation {
    fn latest_user_index(&self) -> Option<usize> {
        self.messages.iter().rposition(|m| m.role == ChatRole::User)
    }
    pub(super) fn archive_current_usage(&mut self) {
        if let Some(index) = self.latest_user_index() {
            if !self.usage.requests.is_empty() {
                self.usage_by_turn.insert(index, self.usage.clone());
            }
        }
    }
    pub(in crate::app) fn stored_usage(&self) -> BTreeMap<usize, TurnUsage> {
        let mut stored = self.usage_by_turn.clone();
        if let Some(index) = self.latest_user_index() {
            if !self.usage.requests.is_empty() {
                stored.insert(index, self.usage.clone());
            }
        }
        stored
    }
    pub(super) fn usage_for_turn(&self, index: usize) -> Option<&TurnUsage> {
        if self.latest_user_index() == Some(index) && !self.usage.requests.is_empty() {
            Some(&self.usage)
        } else {
            self.usage_by_turn.get(&index)
        }
    }
}

pub(super) fn info(ui: &mut egui::Ui, usage: &TurnUsage) {
    if usage.requests.is_empty() {
        return;
    }
    let response = ui.allocate_response(egui::vec2(24., 24.), egui::Sense::click());
    let label = text(ui.ctx(), "chat.usage.info");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(response.rect, 6., ui.visuals().widgets.hovered.weak_bg_fill);
    }
    icons::paint(
        ui,
        "info",
        egui::Rect::from_center_size(response.rect.center(), egui::vec2(14., 14.)),
        ui.visuals().weak_text_color(),
    );
    let popup = response.id.with("usage-details");
    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    egui::popup::popup_below_widget(
        ui,
        popup,
        &response,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| details(ui, usage),
    );
    if !ui.memory(|m| m.is_popup_open(popup)) {
        response.on_hover_ui(|ui| details(ui, usage));
    }
}

fn details(ui: &mut egui::Ui, usage: &TurnUsage) {
    ui.set_max_width(340.);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    let ctx = ui.ctx().clone();
    ui.label(RichText::new(text(&ctx, "chat.usage.info")).strong());
    let (input, output, cached, reported) = usage.totals();
    ui.label(text_with(
        &ctx,
        "chat.usage.total",
        &[
            ("requests", usage.requests.len().to_string()),
            ("reported", reported.to_string()),
        ],
    ));
    if reported > 0 {
        ui.label(
            RichText::new(text_with(
                &ctx,
                "chat.usage.totals",
                &[
                    ("input", input.to_string()),
                    ("output", output.to_string()),
                    ("cached", cached.to_string()),
                ],
            ))
            .small(),
        );
    }
    let rejected = usage.rejected();
    if rejected > 0 {
        ui.label(
            RichText::new(text_with(
                &ctx,
                "chat.usage.rejected",
                &[("count", rejected.to_string())],
            ))
            .small(),
        );
    }
    ui.separator();
    egui::ScrollArea::both()
        .auto_shrink([false, true])
        .id_salt("request-usage")
        .max_height(180.)
        .show(ui, |ui| {
            egui::Grid::new("request-usage-table")
                .spacing(egui::vec2(12., 5.))
                .show(ui, |ui| {
                    for key in [
                        "chat.usage.column_call",
                        "chat.usage.column_input",
                        "chat.usage.column_output",
                        "chat.usage.column_cache",
                        "chat.usage.column_estimate",
                    ] {
                        ui.add(
                            egui::Label::new(RichText::new(text(&ctx, key)).small().weak())
                                .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    }
                    ui.end_row();
                    for (index, request) in usage.requests.iter().enumerate() {
                        ui.add(
                            egui::Label::new(
                                RichText::new((index + 1).to_string()).small().monospace(),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                        for count in [
                            request.reported.as_ref().map(|r| r.input),
                            request.reported.as_ref().map(|r| r.output),
                            request.reported.as_ref().map(|r| r.cached_input),
                        ] {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        count.map_or_else(|| "—".into(), |n| n.to_string()),
                                    )
                                    .small()
                                    .monospace(),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("≈{}", request.estimate.approximate_tokens))
                                    .small()
                                    .monospace(),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                        ui.end_row();
                    }
                });
        });
    ui.label(
        RichText::new(text(&ctx, "chat.usage.legend"))
            .small()
            .weak(),
    );
    ui.collapsing(text(&ctx, "chat.usage.technical"), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("request-usage-technical")
            .max_height(180.)
            .show(ui, |ui| {
                for (index, request) in usage.requests.iter().enumerate() {
                    ui.label(
                        RichText::new(text_with(
                            &ctx,
                            "chat.usage.call",
                            &[("number", (index + 1).to_string())],
                        ))
                        .small()
                        .strong(),
                    );
                    let e = &request.estimate;
                    ui.label(
                        RichText::new(text_with(
                            &ctx,
                            "chat.usage.estimate",
                            &[
                                ("estimate", e.approximate_tokens.to_string()),
                                ("system", e.system_bytes.to_string()),
                                ("context", e.context_bytes.to_string()),
                                ("format", e.format_schema_bytes.to_string()),
                            ],
                        ))
                        .small(),
                    );
                    if !e.families.is_empty() {
                        ui.label(RichText::new(e.families.join(", ")).small());
                    }
                    if e.image_count > 0 {
                        ui.label(
                            RichText::new(text_with(
                                &ctx,
                                "chat.image_usage",
                                &[
                                    ("count", e.image_count.to_string()),
                                    ("bytes", e.image_bytes.to_string()),
                                ],
                            ))
                            .small(),
                        );
                        ui.label(RichText::new(text(&ctx, "chat.image_tokens")).small());
                    }
                    ui.add_space(4.);
                }
                ui.label(RichText::new(text(&ctx, "chat.usage.note")).small().weak());
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::{
        chat::ChatMessage,
        chat_context::{InputEstimate, ReportedTokens},
    };
    #[test]
    fn usage_follows_original_turn_and_retry_without_polluting_messages() {
        let mut c = Conversation::default();
        c.messages.push(ChatMessage {
            role: ChatRole::User,
            text: "First".into(),
        });
        c.usage.start_request(InputEstimate::default());
        c.usage.report(Some(ReportedTokens {
            input: 123,
            output: 40,
            cached_input: 20,
        }));
        c.usage.start_request(InputEstimate::default()); // Unreported retry stays unknown.
        let first = c.usage.clone();
        c.archive_current_usage();
        c.usage = Default::default();
        c.messages.push(ChatMessage {
            role: ChatRole::Assistant,
            text: "Done".into(),
        });
        c.messages.push(ChatMessage {
            role: ChatRole::User,
            text: "Second".into(),
        });
        c.usage.start_request(InputEstimate::default());
        assert_eq!(c.usage_for_turn(0), Some(&first));
        assert_eq!(c.usage_for_turn(2).unwrap().requests.len(), 1);
        let stored = c.stored_usage();
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[&0].totals(), (123, 40, 20, 1));
        assert!(!serde_json::to_string(&c.messages).unwrap().contains("123"));
        c.usage_by_turn = stored;
        c.usage = Default::default();
        assert_eq!(c.usage_for_turn(2).unwrap().requests.len(), 1);
    }
}
