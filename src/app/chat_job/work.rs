//! Latest native work phase, separate from provider usage and document state.
use crate::assistant::application::NestingProgress;
use crate::assistant::chat::RejectedReply;
use crate::assistant::chat_failure::{CliFailure, TurnFailureCategory};
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};
#[derive(Default)]
pub(in crate::app) struct ChatWork {
    pub document_only: AtomicBool,
    pub task: std::sync::Arc<Mutex<crate::assistant::task_plan::State>>,
    requests: AtomicUsize,
    awaiting_host: AtomicBool,
    python: AtomicBool,
    progress: Mutex<Option<NestingProgress>>,
    preparation: Mutex<Option<crate::preview::ProgressSnapshot>>,
    pub stop: AtomicBool,
    failure: Mutex<Option<(TurnFailureCategory, Option<CliFailure>)>>,
    /// Latest reply the reader refused, kept in memory for the operator only.
    rejected: Mutex<Option<RejectedReply>>,
    rejections: AtomicUsize,
    correction_due: AtomicBool,
    correcting: AtomicBool,
}
impl ChatWork {
    pub fn with_task(task: crate::assistant::task_plan::State) -> Self {
        Self {
            task: std::sync::Arc::new(Mutex::new(task)),
            ..Default::default()
        }
    }
    pub fn request_started(&self, requests: usize) {
        self.clear();
        self.requests.store(requests, Ordering::Release);
        self.awaiting_host.store(false, Ordering::Release);
        // What an earlier request left belongs to that request only.
        self.correcting.store(
            self.correction_due.swap(false, Ordering::AcqRel),
            Ordering::Release,
        );
        if let Ok(mut failure) = self.failure.lock() {
            *failure = None;
        }
        if let Ok(mut rejected) = self.rejected.lock() {
            *rejected = None;
        }
    }
    /// The reader refused the reply to the request in flight.
    pub fn reply_rejected(&self, reply: RejectedReply) {
        self.rejections.fetch_add(1, Ordering::AcqRel);
        self.correction_due.store(true, Ordering::Release);
        if let Ok(mut rejected) = self.rejected.lock() {
            *rejected = Some(reply);
        }
    }
    /// The refused reply that ended this attempt, if that is how it ended.
    pub fn rejected(&self) -> Option<RejectedReply> {
        self.rejected.lock().ok().and_then(|reply| reply.clone())
    }
    /// Replies refused during this attempt, corrected ones included.
    pub fn rejections(&self) -> usize {
        self.rejections.load(Ordering::Acquire)
    }
    /// Origin of the failure that ends this attempt, when the transport knows it.
    pub fn failed(&self, category: TurnFailureCategory, cli: Option<CliFailure>) {
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some((category, cli));
        }
    }
    pub fn failure(&self) -> Option<(TurnFailureCategory, Option<CliFailure>)> {
        self.failure.lock().ok().and_then(|failure| *failure)
    }
    pub fn preparing_python(&self, active: bool) {
        self.python.store(active, Ordering::Release);
    }
    pub fn waiting_for_host(&self) {
        self.python.store(false, Ordering::Release);
        self.awaiting_host.store(true, Ordering::Release);
    }
    pub fn clear(&self) {
        self.python.store(false, Ordering::Release);
        if let Ok(mut phase) = self.preparation.lock() {
            *phase = None;
        }
        if let Ok(mut phase) = self.progress.lock() {
            *phase = None;
        }
    }
    pub fn report(&self, event: NestingProgress) {
        if let Ok(mut phase) = self.preparation.lock() {
            *phase = None;
        }
        if matches!(event, NestingProgress::Capture) {
            self.stop.store(false, Ordering::Release);
        }
        if let Ok(mut phase) = self.progress.lock() {
            *phase = Some(event);
        }
    }
    pub fn report_preparation(&self, event: crate::preview::ProgressSnapshot) {
        self.clear();
        if let Ok(mut phase) = self.preparation.lock() {
            *phase = Some(event);
        }
    }
    pub fn can_stop(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
            && self
                .progress
                .lock()
                .is_ok_and(|phase| matches!(*phase, Some(NestingProgress::Native(_))))
    }
    pub fn request_stop(&self) {
        if self.can_stop() {
            self.stop.store(true, Ordering::Release);
        }
    }
    pub fn label(&self, ctx: &egui::Context) -> String {
        use crate::app::localization::{text, text_with};
        use sparkline_nesting::ProgressEvent;
        if self.python.load(Ordering::Acquire) {
            return text(ctx, "chat.python.preparing");
        }
        if let Ok(task) = self.task.try_lock() {
            if let Some((completed, total)) = task.verification {
                return text_with(
                    ctx,
                    "chat.plan.checking",
                    &[
                        ("completed", completed.to_string()),
                        ("total", total.to_string()),
                    ],
                );
            }
        }
        if let Ok(phase) = self.preparation.lock() {
            if let Some(phase) = *phase {
                let label = text(ctx, crate::app::preview_progress_key(phase.phase));
                return match phase.total {
                    Some(total) => format!("{label} · {}/{total}", phase.completed),
                    None => label,
                };
            }
        }

        let phase = match self.progress.lock() {
            Ok(phase) => phase.clone(),
            Err(_) => return text(ctx, "chat.nesting.progress_unavailable"),
        };
        match phase {
            None => {
                let count = self.requests.load(Ordering::Acquire);
                if self.awaiting_host.load(Ordering::Acquire) {
                    text(ctx, "chat.task.awaiting_host")
                } else if self.correcting.load(Ordering::Acquire) {
                    text_with(ctx, "chat.task.correcting", &[("count", count.to_string())])
                } else if count > 0 {
                    text_with(ctx, "chat.task.request", &[("count", count.to_string())])
                } else {
                    text(ctx, "chat.waiting")
                }
            }
            Some(NestingProgress::Capture) => text(ctx, "chat.nesting.capture"),
            Some(NestingProgress::Publish) => text(ctx, "chat.nesting.publish"),
            Some(NestingProgress::Native(event)) => match event {
                ProgressEvent::Prepare {
                    expanded_pieces, ..
                } => text_with(
                    ctx,
                    "chat.nesting.prepare",
                    &[("count", expanded_pieces.to_string())],
                ),
                ProgressEvent::Search {
                    placed,
                    total,
                    candidates_tested,
                } => text_with(
                    ctx,
                    "chat.nesting.search",
                    &[
                        ("placed", placed.to_string()),
                        ("total", total.to_string()),
                        ("candidates", candidates_tested.to_string()),
                    ],
                ),
                ProgressEvent::Verify { placements } => text_with(
                    ctx,
                    "chat.nesting.verify",
                    &[("count", placements.to_string())],
                ),
                ProgressEvent::Proposal { pages_used, .. } => text_with(
                    ctx,
                    "chat.nesting.proposal",
                    &[("count", pages_used.to_string())],
                ),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_counts_and_host_review_are_real_and_bilingual() {
        use crate::app::localization::{set_locale, UiLocale};
        let work = ChatWork::default();
        let ctx = egui::Context::default();
        let mut labels = Vec::new();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            work.request_started(13);
            assert!(work.label(&ctx).contains("13"));
            work.waiting_for_host();
            labels.push(work.label(&ctx));
            assert!(!work.label(&ctx).contains('{'));
            work.request_started(14);
            assert!(work.label(&ctx).contains("14"));
            assert!(!work.can_stop());
        }
        assert_ne!(labels[0], labels[1]);
    }

    #[test]
    fn a_refused_reply_marks_only_the_request_that_corrects_it() {
        use crate::app::localization::{set_locale, text_with, UiLocale};
        use crate::assistant::chat::{ChatReply, RejectedReply};
        let ctx = egui::Context::default();
        let work = ChatWork::default();
        let refused = || RejectedReply::new(ChatReply::read(b"prose").unwrap_err(), b"prose");
        work.request_started(1);
        work.failed(TurnFailureCategory::InvalidReply, None);
        work.reply_rejected(refused());
        // The attempt may end here: the cause and the text are still available.
        assert_eq!(
            work.failure(),
            Some((TurnFailureCategory::InvalidReply, None))
        );
        assert_eq!(work.rejected().unwrap().text, "prose");
        let mut labels = Vec::new();
        work.request_started(2);
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            let label = work.label(&ctx);
            assert_eq!(
                label,
                text_with(&ctx, "chat.task.correcting", &[("count", "2".into())])
            );
            assert!(label.contains('2') && !label.contains('{'));
            labels.push(label);
        }
        assert_ne!(labels[0], labels[1]);
        // A later failure of another kind must not inherit the refused reply.
        assert_eq!(work.failure(), None);
        assert!(work.rejected().is_none());
        assert_eq!(work.rejections(), 1);
        work.request_started(3);
        assert!(work.label(&ctx).contains('3'));
        assert_ne!(work.label(&ctx), labels[1]);
    }

    #[test]
    fn real_phase_counts_are_bilingual_and_stop_resets_between_operations() {
        use crate::app::localization::{set_locale, UiLocale};
        let work = ChatWork::default();
        let ctx = egui::Context::default();
        let mut capture_labels = Vec::new();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            work.report(NestingProgress::Capture);
            assert!(!work.can_stop());
            capture_labels.push(work.label(&ctx));
            work.report(NestingProgress::Native(
                sparkline_nesting::ProgressEvent::Search {
                    placed: 2,
                    total: 5,
                    candidates_tested: 17,
                },
            ));
            let label = work.label(&ctx);
            assert!(label.contains("2/5") && label.contains("17"));
            assert!(!label.contains('%') && !label.contains('{'));
            assert!(work.can_stop());
            work.request_stop();
            assert!(work.stop.load(Ordering::Acquire));
            assert!(!work.can_stop());
            work.report(NestingProgress::Publish);
            assert!(!work.can_stop());
            work.clear();
            assert!(!work.can_stop());
            work.report(NestingProgress::Capture);
            assert!(!work.stop.load(Ordering::Acquire));
        }
        assert_ne!(capture_labels[0], capture_labels[1]);
    }
    #[test]
    fn native_task_check_progress_is_bilingual_and_never_provider_wait() {
        use crate::app::localization::{set_locale, UiLocale};
        let ctx = egui::Context::default();
        let work = ChatWork::default();
        let mut labels = Vec::new();
        work.request_started(6);
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            work.task.lock().unwrap().verification = Some((2, 5));
            let label = work.label(&ctx);
            assert!(label.contains("2/5"));
            assert!(!label.contains('{'));
            labels.push(label);
        }
        assert_ne!(labels[0], labels[1]);
        work.task.lock().unwrap().interrupt(true);
        assert!(!work.label(&ctx).contains("2/5"));
    }
}
