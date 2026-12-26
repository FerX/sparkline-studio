use super::*;
use crate::diagnostics::{connection::submission, interruption::Session};
use std::sync::mpsc::{Receiver, TryRecvError};

pub(super) fn error_key(error: submission::SubmitError, fallback: &'static str) -> &'static str {
    match error {
        submission::SubmitError::Rejected => "guide.rejected",
        submission::SubmitError::RateLimited => "guide.limit",
        submission::SubmitError::Unconfirmed => fallback,
    }
}

pub(super) fn contact_panel(
    ui: &mut egui::Ui,
    url: &str,
    summary: &str,
    contact: &mut submission::Contact,
    consent: &mut bool,
) -> Option<String> {
    let ctx = ui.ctx().clone();
    let text = |key| localization::text(&ctx, key);
    ui.label(text("guide.privacy"));
    let mut edited = false;
    ui.columns(2, |cols| {
        let label = cols[0].label(text("guide.email"));
        edited |= cols[0]
            .add(
                egui::TextEdit::singleline(&mut contact.email)
                    .char_limit(254)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id)
            .changed();
        cols[1].columns(2, |names| {
            for (col, (key, name)) in names.iter_mut().zip([
                ("guide.first", &mut contact.first),
                ("guide.last", &mut contact.last),
            ]) {
                let label = col.label(text(key));
                edited |= col
                    .add(
                        egui::TextEdit::singleline(name)
                            .char_limit(64)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id)
                    .changed();
            }
        });
    });
    if edited {
        *consent = false;
    }
    if !contact.email.is_empty() && !contact.valid_email() {
        ui.colored_label(ui.visuals().warn_fg_color, text("guide.invalid"));
    }
    ui.monospace(url);
    ui.collapsing(text("guide.technical"), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("report-consent")
            .max_height(122.)
            .show(ui, |ui| {
                ui.monospace(summary);
            });
    });
    let body = contact.body(summary);
    ui.add_enabled_ui(body.is_some(), |ui| {
        ui.checkbox(consent, text("guide.consent"));
    });
    body
}

#[derive(Default)]
pub(super) struct Review {
    pub session: Session,
    pub open: bool,
    preview: bool,
    closed: Option<std::time::Instant>,
    contact: submission::Contact,
    consent: bool,
    sending: Option<Receiver<submission::Receipt>>,
    receipt: Option<submission::Receipt>,
}
impl Review {
    pub fn track(&mut self, open: bool, ctx: &egui::Context) {
        use crate::diagnostics::interruption::Phase;
        if open {
            self.closed = None;
            self.session.phase(Phase::Preview);
        } else if self.preview {
            self.session.phase(Phase::PreviewClose);
            self.closed = Some(std::time::Instant::now());
            ctx.request_repaint_after(std::time::Duration::from_secs(3));
        } else if self
            .closed
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2))
        {
            self.closed = None;
            self.session.phase(Phase::Editor);
        }
        self.preview = open;
    }
}

impl Studio {
    pub(crate) fn attach_session(&mut self, session: Session) {
        self.interruption.session = session;
    }
    pub(super) fn interruption_modal(&mut self, ctx: &egui::Context) {
        use editor_footer::EditorFooter;
        if self.interruption.session.previous.is_none() {
            return;
        }
        let Some(url) = submission::endpoint() else {
            return;
        };
        if !self.interruption.open
            && (self.menu_modal_open()
                || self.recovery.is_busy()
                || self.preview_open
                || self.machine_busy()
                || self.project_io.is_busy()
                || (0..self.recovery.candidates().len()).any(|i| self.recovery.awaits_review(i)))
        {
            return;
        }
        let state = &mut self.interruption;
        state.open = true;
        let summary = state.session.previous.as_deref().unwrap();
        let text = |key| localization::text(ctx, key);
        let title = text("interruption.title");
        if let Some(rx) = &state.sending {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100))
                }
                result => {
                    state.receipt =
                        Some(result.unwrap_or(Err(submission::SubmitError::Unconfirmed)));
                    state.sending = None;
                    state.consent = false;
                }
            }
        }
        let mut close = false;
        let modal = form_controls::named_dialog(ctx, egui::Id::new("interruption"), &title, |ui| {
            ui.set_width((ctx.screen_rect().width() - 56.).clamp(270., 560.));
            ui.heading(&title);
            if let Some(Ok(code)) = &state.receipt {
                ui.strong(format!("{} {code}", text("guide.sent")));
                close = EditorFooter::below(ui, |f, ui| f.close(ui));
                return;
            }
            if state.sending.is_some() {
                ui.spinner();
                ui.label(text("feedback.working"));
                return;
            }
            let mut body = None;
            egui::ScrollArea::vertical()
                .max_height((ctx.screen_rect().height() - 162.).max(128.))
                .show(ui, |ui| {
                    ui.label(text("interruption.intro"));
                    if let Some(Err(error)) = &state.receipt {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            text(error_key(*error, "interruption.failed")),
                        );
                    }
                    body = contact_panel(ui, url, summary, &mut state.contact, &mut state.consent);
                });
            let actions = EditorFooter::below(ui, |f, ui| {
                f.actions_with_text_and_reason(
                    ui,
                    state.consent && body.is_some(),
                    &text("interruption.skip"),
                    &text("guide.send"),
                    &text("interruption.reason"),
                )
            });
            close = actions.cancel;
            if actions.apply && state.consent {
                let Some(body) = body else { return };
                let (tx, rx) = std::sync::mpsc::channel();
                state.sending = Some(rx);
                let ctx = ctx.clone();
                let _ = std::thread::Builder::new()
                    .name("interruption-receipt".into())
                    .spawn(move || {
                        let _ = tx.send(submission::post(url, body));
                        ctx.request_repaint();
                    });
            }
        });
        if state.sending.is_none() && (close || modal.should_close()) {
            state.session.previous = None;
            state.open = false;
            state.contact = Default::default();
            state.receipt = None;
            state.consent = false;
        }
    }
}
