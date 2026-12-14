//! Transient retry authority. Persisted chat text never restores it.
use super::{text, Studio};
use crate::app::chat_job::{ChatCompletedStep, ChatJob, ChatResume, ChatSnapshot};
use crate::app::localization::text_with;
use crate::assistant::chat::{
    ChatConnection, ChatMessage, ChatRole, ConnectionKind, RejectedReply,
};
use crate::assistant::chat_failure::{CliFailure, HttpFailure, ReplyDefect, TurnFailureCategory};
use eframe::egui;

const KEPT_FAILURES: usize = 16;

pub(super) fn cli_failure_text(ctx: &egui::Context, cause: CliFailure) -> String {
    let key = match cause {
        CliFailure::Missing => "chat.failure.cli.missing",
        CliFailure::Start => "chat.failure.cli.start",
        CliFailure::Observe => "chat.failure.cli.observe",
        CliFailure::ResponseLimit => "chat.failure.cli.response_limit",
        CliFailure::UnsupportedOption => "chat.failure.cli.option",
        CliFailure::CodexAuth => "chat.failure.cli.codex_auth",
        CliFailure::ClaudeAuth => "chat.failure.cli.claude_auth",
        CliFailure::Authentication => "chat.failure.cli.authentication",
        CliFailure::Directory => "chat.failure.cli.directory",
        CliFailure::Model => "chat.failure.cli.model",
        CliFailure::Signal => "chat.failure.cli.signal",
        CliFailure::Exit(code) => {
            return text_with(ctx, "chat.failure.cli.exit", &[("code", code.to_string())])
        }
        CliFailure::ReplyLimit => "chat.failure.cli.reply_limit",
        CliFailure::ClaudeJson => "chat.failure.cli.claude_json",
        CliFailure::ClaudeFailed => "chat.failure.cli.claude_failed",
        CliFailure::ClaudeReply => "chat.failure.cli.claude_reply",
        CliFailure::CodexJson => "chat.failure.cli.codex_json",
        CliFailure::CodexTrailing => "chat.failure.cli.codex_trailing",
        CliFailure::CodexFailed => "chat.failure.cli.codex_failed",
        CliFailure::CodexMessage => "chat.failure.cli.codex_message",
        CliFailure::CodexEvent => "chat.failure.cli.codex_event",
        CliFailure::CodexIncomplete => "chat.failure.cli.codex_incomplete",
        CliFailure::CodexEmpty => "chat.failure.cli.codex_empty",
    };
    text(ctx, key)
}

/// One failed turn as a report may disclose it: closed values and counts only.
#[derive(Clone, Debug, serde::Serialize)]
pub(in crate::app) struct TurnFailureRecord {
    pub turn_index: Option<usize>,
    pub invocation: u64,
    pub category: TurnFailureCategory,
    pub connection: ConnectionKind,
    pub requests: usize,
    pub reported: usize,
    pub applied_steps: u32,
    /// Closed form of the refused reply that ended the turn; never its text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_defect: Option<ReplyDefect>,
    /// Replies refused during the turn, the final one included.
    #[serde(skip_serializing_if = "is_zero")]
    pub rejected_replies: usize,
}
fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// The refused reply behind the error on screen. It lives in memory only and is
/// shown while that same error is.
#[derive(Clone)]
pub(in crate::app) struct RejectedView {
    pub error: String,
    pub reply: RejectedReply,
    /// Unfold the text at the next frame; set by the diagnostic bridge only.
    pub reveal: std::cell::Cell<bool>,
}

/// A repeated attempt sends its request once, not again inside the history.
pub(in crate::app) fn history_without_request(
    messages: &[ChatMessage],
    request: Option<usize>,
) -> Vec<ChatMessage> {
    messages
        .iter()
        .enumerate()
        .filter(|(index, message)| Some(*index) != request || message.role != ChatRole::User)
        .map(|(_, message)| message.clone())
        .collect()
}

#[derive(Clone)]
pub(in crate::app) struct ChatRetry {
    references: Vec<crate::assistant::references::Reference>,
    epoch: u64,
    revision: u64,
    selection: Vec<u64>,
    attachment_ids: Vec<String>,
    conversation: usize,
    profile: ChatConnection,
    connection: ChatConnection,
    request: String,
    completed: Vec<ChatCompletedStep>,
    history: Vec<ChatMessage>,
    turn_message: Option<usize>,
    error: String,
    resume: ChatResume,
}

impl Studio {
    /// A result refused after it arrived ends the turn without a repeat offer.
    pub(super) fn refuse_chat_result(&mut self, job: &ChatJob, error: String) {
        self.record_chat_failure(job, TurnFailureCategory::Refused, None);
        self.chat.error = Some(error);
    }

    fn record_chat_failure(
        &mut self,
        job: &ChatJob,
        category: TurnFailureCategory,
        reply_defect: Option<ReplyDefect>,
    ) {
        let usage = &self.chat.conversations[self.chat.active].usage;
        let record = TurnFailureRecord {
            turn_index: job.turn_message,
            invocation: self.chat.invocation,
            category,
            connection: job.connection.kind,
            requests: usage.requests.len(),
            reported: usage.totals().3,
            applied_steps: job.committed_steps,
            reply_defect,
            rejected_replies: job.work.rejections(),
        };
        self.diagnostics
            .record(crate::diagnostics::EventKind::AiFailure {
                invocation: record.invocation,
                category,
                connection: record.connection,
                requests: record.requests,
                reported_calls: record.reported,
                applied_steps: record.applied_steps,
                reply_defect,
                rejected_replies: record.rejected_replies,
            });
        if self.chat.failures.len() == KEPT_FAILURES {
            self.chat.failures.pop_front();
        }
        self.chat.failures.push_back(record);
    }

    pub(super) fn remember_chat_failure(
        &mut self,
        ctx: &egui::Context,
        job: &ChatJob,
        error: String,
    ) {
        let (category, cli) = if job.cancel.load(std::sync::atomic::Ordering::Acquire) {
            (TurnFailureCategory::Cancelled, None)
        } else if error == text(ctx, "chat.stale") || error == text(ctx, "chat.profile_changed") {
            (TurnFailureCategory::Stale, None)
        } else {
            job.work
                .failure()
                .unwrap_or_else(|| (TurnFailureCategory::from_host_message(&error), None))
        };
        // Only the reply that ended the turn is shown; corrected ones are counted.
        let unreadable = category == TurnFailureCategory::InvalidReply;
        let rejected = unreadable.then(|| job.work.rejected()).flatten();
        self.record_chat_failure(job, category, rejected.as_ref().map(|reply| reply.defect));
        if let Some(failure) = HttpFailure::from_message(&error) {
            self.diagnostics
                .record(crate::diagnostics::EventKind::AiHttpFailure {
                    invocation: self.chat.invocation,
                    failure,
                });
        }
        let Ok(mut task_guard) = job.work.task.lock() else {
            self.chat.retry = None;
            self.chat.error = Some("Task state unavailable; send a new request".into());
            return;
        };
        task_guard.interrupt(job.cancel.load(std::sync::atomic::Ordering::Acquire));
        let mut task = task_guard.clone();
        drop(task_guard);
        self.chat.conversations[self.chat.active].task = task.clone();
        task.resume();
        // The same context would be exhausted again: explain, never offer a repeat.
        let exhausted = category == TurnFailureCategory::ContextLimit;
        let error = if exhausted {
            text(ctx, "chat.failure.context_limit")
        } else if unreadable {
            // The last refused reply got no correction request of its own.
            match job.work.rejections().saturating_sub(1) {
                0 => text(ctx, "chat.failure.invalid_reply"),
                corrections => text_with(
                    ctx,
                    "chat.failure.invalid_reply_corrected",
                    &[("count", corrections.to_string())],
                ),
            }
        } else if let Some(cause) = cli {
            cli_failure_text(ctx, cause)
        } else {
            error
        };
        let error = if job.committed_steps > 0 {
            format!("{}\n{}", error, text(ctx, "chat.completed_steps"))
        } else {
            error
        };
        self.chat.retry = (!exhausted).then(|| ChatRetry {
            references: job.references.clone(),
            epoch: job.epoch,
            revision: job.revision,
            selection: job.selection.clone(),
            attachment_ids: job.attachment_ids.clone(),
            conversation: self.chat.active,
            profile: job.profile.clone(),
            connection: job.connection.clone(),
            request: job.request.clone(),
            completed: job.completed.clone(),
            history: self.chat.conversations[self.chat.active].messages.clone(),
            turn_message: job.turn_message,
            error: error.clone(),
            resume: ChatResume {
                document_only: job
                    .work
                    .document_only
                    .load(std::sync::atomic::Ordering::Acquire),
                usage: self.chat.conversations[self.chat.active].usage.clone(),
                task,
            },
        });
        self.capture_chat_recovery(job);
        self.chat.rejected = rejected.map(|reply| RejectedView {
            error: error.clone(),
            reply,
            reveal: Default::default(),
        });
        self.chat.error = Some(error);
    }

    /// The refused reply that belongs to the error currently on screen.
    pub(in crate::app) fn chat_rejected_reply(&self) -> Option<&RejectedReply> {
        self.chat_rejected_view().map(|view| &view.reply)
    }
    pub(super) fn chat_rejected_view(&self) -> Option<&RejectedView> {
        self.chat
            .rejected
            .as_ref()
            .filter(|view| self.chat.error.as_ref() == Some(&view.error))
    }
    /// Unfolds the received reply for a capture. False when none is shown.
    pub(in crate::app) fn reveal_chat_rejected_reply(&self) -> bool {
        self.chat_rejected_view()
            .map(|view| view.reveal.set(true))
            .is_some()
    }

    pub(super) fn has_chat_retry(&self) -> bool {
        self.chat
            .retry
            .as_ref()
            .is_some_and(|r| self.chat.error.as_ref() == Some(&r.error))
    }

    /// Only a turn that already published something has "remaining" work.
    pub(super) fn chat_retry_continues_steps(&self) -> bool {
        self.chat
            .retry
            .as_ref()
            .is_some_and(|r| !r.completed.is_empty())
    }

    pub(in crate::app) fn can_retry_chat(&self) -> bool {
        self.retry_context_matches(true)
    }

    pub(super) fn can_continue_chat(&self) -> bool {
        self.retry_context_matches(false)
    }

    fn retry_context_matches(&self, exact_document: bool) -> bool {
        let Some(r) = &self.chat.retry else {
            return false;
        };
        let conversation = &self.chat.conversations[self.chat.active];
        let mut selected = self
            .preferences
            .assistant
            .chat
            .connections
            .iter()
            .find(|c| c.id == self.chat.connection_id)
            .cloned();
        if let Some(connection) = &mut selected {
            if conversation.apply_connection_overrides(connection).is_err() {
                return false;
            }
        }
        self.has_chat_retry()
            && self.chat.job.is_none()
            && self.chat.pending_deletion.is_none()
            && !self.chat_edit_busy()
            && r.epoch == self.chat.epoch
            && (!exact_document
                || (r.revision == self.revision && r.selection == self.selected_ids()))
            && r.attachment_ids == conversation.attachment_ids()
            && r.conversation == self.chat.active
            && r.history == conversation.messages
            && conversation.scope == self.chat_scope()
            && conversation.disclosure
            && self
                .preferences
                .assistant
                .chat
                .connections
                .iter()
                .any(|c| c == &r.profile)
            && selected.as_ref() == Some(&r.connection)
    }

    /// A changed drawing requires a new immutable read/plan, never the old proposal.
    pub(super) fn continue_chat(&mut self, ctx: &egui::Context) {
        if self.can_retry_chat() {
            self.retry_chat(ctx);
            return;
        }
        if !self.can_continue_chat() {
            return;
        }
        let mut retry = self.chat.retry.as_ref().unwrap().clone();
        let continuation = ChatMessage {
            role: crate::assistant::chat::ChatRole::Result,
            text: format!("The operator explicitly chose to continue from the current drawing after it or the selection changed. Original selected object IDs: {:?}. Re-read current affected objects and remaining task requirements. Prior host receipts describe effects that happened, not proof those effects still exist after user edits or Undo. Do not replay completed batches, overwrite intervening edits, or substitute the current selection for the original targets. Re-plan only the remaining document work; if the current state already meets the request, report completion without changes. Processing and external file effects require a new explicit request.", retry.selection),
        };
        let history = &mut self.chat.conversations[self.chat.active].messages;
        if crate::assistant::chat::validate_turn(
            &retry.request,
            &[history.as_slice(), std::slice::from_ref(&continuation)].concat(),
        )
        .is_err()
        {
            self.chat.error = Some(text(ctx, "chat.history_full"));
            return;
        }
        history.push(continuation);
        retry.history = history.clone();
        retry.revision = self.revision;
        retry.selection = self.selected_ids();
        retry.references = self.chat.conversations[self.chat.active].live_references(
            &self.doc,
            self.chat.epoch,
            self.revision,
        );
        retry.resume.task = Default::default();
        retry.resume.document_only = true;
        self.chat.retry = Some(retry);
        self.chat.history.changed();
        self.retry_chat(ctx);
    }

    pub(in crate::app) fn retry_chat(&mut self, ctx: &egui::Context) {
        if !self.can_retry_chat() {
            self.chat.error = Some(text(ctx, "chat.retry_stale"));
            return;
        }
        let r = self.chat.retry.as_ref().unwrap().clone();
        self.chat.invocation = self.chat.invocation.wrapping_add(1);
        let history = history_without_request(&r.history, r.turn_message);
        match ChatJob::start_retry(
            r.profile,
            r.connection,
            r.request,
            history,
            ChatSnapshot {
                project_source: self.project_source.clone(),
                preferences: self.capture_chat_preferences(),
                references: r.references.clone(),
                preparation: self.capture_chat_preparation(),
                materials: std::sync::Arc::new(self.materials_store.catalog.clone()),
                document: self.doc.clone(),
                revision: self.revision,
                selected: self.selected_ids(),
                epoch: self.chat.epoch,
                invocation: self.chat.invocation,
                symbol_cache: self.preferences_path.parent().map(|p| p.join("symbols")),
                images: self.chat.conversations[self.chat.active].images.clone(),
                attachments: self.chat.conversations[self.chat.active]
                    .attachments
                    .clone(),
            },
            r.completed,
            r.resume,
        ) {
            Ok(mut job) => {
                job.turn_message = r.turn_message;
                self.chat.job = Some(job);
                self.chat.retry = None;
                self.chat.error = None;
                ctx.request_repaint();
            }
            Err(error) => self.chat.error = Some(error),
        }
    }
}
