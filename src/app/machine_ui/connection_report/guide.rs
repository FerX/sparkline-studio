use super::*;
use crate::diagnostics::connection::submission;

#[derive(Default)]
pub(super) struct Guide {
    pub(super) read: Option<bool>,
    armed: bool,
    pending: Option<u64>,
    answer: bool,
    outcome: Option<&'static str>,
    preview: Option<String>,
    consent: bool,
    contact: submission::Contact,
    upload: Option<std::sync::mpsc::Receiver<submission::Receipt>>,
    receipt: Option<submission::Receipt>,
}

impl Guide {
    pub(super) fn unconfirmed(&self) -> bool {
        self.answer || self.outcome.is_some_and(|v| v != "confirmed")
    }
    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some() || self.upload.is_some()
    }
    pub(super) fn reset_preview(&mut self) {
        self.preview = None;
        self.consent = false;
        self.receipt = None;
    }
    fn record(&mut self, draft: &mut Draft, value: &'static str) {
        self.pending = None;
        self.answer = false;
        self.armed = false;
        self.outcome = Some(value);
        draft.annotate("jog", value);
        self.reset_preview();
    }

    pub(super) fn header(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        runtime: Option<&mut RuntimeHandle>,
        jog: Option<crate::machine::ExecutionSnapshot>,
        partial: bool,
    ) {
        let ctx = ui.ctx().clone();
        let text = |key| localization::text(&ctx, key);
        if let Some(ok) = self.read {
            ui.strong(text(if ok {
                "guide.done"
            } else {
                "guide.interrupted"
            }));
        }
        if !partial || self.upload.is_some() {
            return;
        }
        if let Some(id) = self.pending {
            let status = runtime
                .as_ref()
                .map(|r| r.status())
                .filter(|s| s.jog_request == Some(id));
            if status.is_some_and(|s| {
                matches!(s.state, RuntimeState::JogStarting | RuntimeState::Jogging)
            }) {
                if ui.button(text("guide.stop")).clicked() {
                    if let Some(r) = runtime {
                        let _ = r.cancel_jog();
                    }
                }
                return;
            }
            if runtime.as_ref().is_some_and(|r| r.jog_completed(id)) {
                self.pending = None;
                self.answer = true;
            } else {
                self.record(draft, "interrupted");
            }
        }
        if let Some(v) = self.outcome {
            ui.strong(text(&format!("guide.{v}")));
        } else if self.answer {
            ui.strong(text("guide.ask"));
            ui.horizontal_wrapped(|ui| {
                for (key, value) in [
                    ("guide.yes", "confirmed"),
                    ("guide.no", "different"),
                    ("guide.unknown", "unsure"),
                ] {
                    if ui.button(text(key)).clicked() {
                        self.record(draft, value);
                    }
                }
            });
        } else if let (Some(r), Some(snapshot)) = (runtime, jog) {
            ui.strong(text("guide.move"));
            ui.checkbox(&mut self.armed, text("guide.safe"));
            if ui
                .add_enabled(self.armed, egui::Button::new(text("guide.start")))
                .clicked()
            {
                self.armed = false;
                self.reset_preview();
                let profile = r.profile().clone();
                self.pending = r
                    .start_jog(&profile, snapshot)
                    .ok()
                    .and_then(|_| r.status().jog_request);
                if self.pending.is_none() {
                    self.record(draft, "interrupted");
                }
            }
        } else {
            self.armed = false;
            ui.label(text("guide.unavailable"));
        }
    }

    pub(super) fn send_panel(&mut self, ui: &mut egui::Ui, draft: &Draft) {
        if self.pending.is_some() || self.answer {
            return;
        }
        let Some(url) = submission::endpoint() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let text = |key| localization::text(&ctx, key);
        if let Some(rx) = &self.upload {
            match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    return;
                }
                result => {
                    self.receipt =
                        Some(result.unwrap_or(Err(submission::SubmitError::Unconfirmed)));
                    self.upload = None;
                }
            }
        }
        if let Some(receipt) = &self.receipt {
            match receipt {
                Ok(code) => {
                    self.contact = submission::Contact::default();
                    ui.strong(format!("{} {code}", text("guide.sent")));
                    return;
                }
                Err(error) => {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        text(crate::app::interruption::error_key(*error, "guide.failed")),
                    );
                }
            }
        }
        for (value, key) in [
            (&draft.brand, "guide.invalid_brand"),
            (&draft.model, "guide.invalid_model"),
        ] {
            if !submission::valid_device_label(value) {
                ui.colored_label(ui.visuals().warn_fg_color, text(key));
                return;
            }
        }
        if self.preview.is_none() {
            if ui.button(text("guide.preview")).clicked() {
                self.preview = Some(draft.summary());
            }
            return;
        }
        let summary = self.preview.as_ref().unwrap();
        let body = crate::app::interruption::contact_panel(
            ui,
            url,
            summary,
            &mut self.contact,
            &mut self.consent,
        );
        if ui
            .add_enabled(
                self.consent && body.is_some(),
                egui::Button::new(text("guide.send")),
            )
            .clicked()
            && *summary == draft.summary()
        {
            let Some(body) = body else { return };
            let (tx, rx) = std::sync::mpsc::channel();
            self.reset_preview();
            self.upload = Some(rx);
            let _ = std::thread::Builder::new()
                .name("diagnostic-receipt".into())
                .spawn(move || {
                    let _ = tx.send(submission::post(url, body));
                    ctx.request_repaint();
                });
        }
    }
}

#[test]
fn report841_reset_invalidates_preview_and_consent_but_keeps_contact() {
    let mut guide = Guide {
        preview: Some(Draft::default().summary()),
        consent: true,
        receipt: Some(Err(submission::SubmitError::Rejected)),
        contact: submission::Contact {
            email: "sample@example.org".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    guide.reset_preview();
    assert!(guide.preview.is_none() && !guide.consent && guide.receipt.is_none());
    assert_eq!(guide.contact.email, "sample@example.org");
}
