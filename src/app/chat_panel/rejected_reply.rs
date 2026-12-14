//! The reply a failed turn could not read, shown to the operator on request.
use super::retry::RejectedView;
use crate::app::localization::{text, text_with};
use eframe::egui::{self, RichText};

/// Folded by default: the error text above already says what to do.
pub(super) fn show(ui: &mut egui::Ui, view: &RejectedView) {
    let ctx = ui.ctx().clone();
    let reply = &view.reply;
    let header = egui::CollapsingHeader::new(text(&ctx, "chat.failure.reply.received"))
        .open(view.reveal.take().then_some(true));
    header.show(ui, |ui| {
        ui.label(RichText::new(text(&ctx, &reply.defect.key())).small());
        ui.label(
            RichText::new(text_with(
                &ctx,
                "chat.failure.reply.detail",
                &[("detail", reply.detail.clone())],
            ))
            .small()
            .weak(),
        );
        if reply.text.is_empty() {
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("chat-rejected-reply")
            .max_height(160.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&reply.text).small().monospace())
                        .selectable(true)
                        .wrap(),
                );
            });
        if reply.truncated {
            ui.label(
                RichText::new(text(&ctx, "chat.failure.reply.truncated"))
                    .small()
                    .weak(),
            );
        }
    });
}
