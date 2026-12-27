//! Native internal chat. Provider jobs outlive panel visibility, not the document.

mod attachments;
mod connection_controls;
#[cfg(test)]
mod failure_tests;
mod inline_references;
mod media;
#[cfg(test)]
mod qualification;
mod references;
mod rejected_reply;
mod retry;
pub(in crate::app) use retry::history_without_request;
#[cfg(test)]
mod semantic_corpus;
mod surface;
mod usage;
use super::{
    chat_job::{ChatCompletedStep, ChatHostReceipt, ChatJob, ChatOutcome, ChatSnapshot},
    localization::text,
    Studio,
};
use crate::assistant::chat::{ChatMessage, ChatRole, MAX_CHAT_TURNS};
use crate::assistant::direct::PreparedDirect;
use eframe::egui;
use std::sync::atomic::Ordering;

#[derive(Clone, Default)]
pub(super) struct Conversation {
    pub generated_images: Vec<crate::assistant::generated_media::StoredImage>,
    pub last_script: Option<crate::assistant::python::ScriptSource>,
    pub recovery: Option<crate::assistant::recovery::Checkpoint>,
    pub recovery_restored: bool,
    pub recovery_document: Option<std::sync::Arc<crate::document::Document>>,
    pub references: Vec<crate::assistant::references::Reference>,
    pub reference_messages:
        std::collections::BTreeMap<usize, Vec<crate::assistant::references::Reference>>,
    pub next_reference: u64,
    pub task: crate::assistant::task_plan::State,
    pub title: String,
    pub messages: Vec<ChatMessage>,
    pub draft: String,
    pub disclosure: bool,
    pub scope: String,
    pub connection_id: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub undo_receipt: Option<(usize, u64)>,
    pub usage: crate::assistant::chat_context::TurnUsage,
    pub usage_by_turn: std::collections::BTreeMap<usize, crate::assistant::chat_context::TurnUsage>,
    pub symbol_choices: Option<(usize, Vec<super::chat_symbols::SymbolPreview>)>,
    pub selected_symbol: Option<crate::symbols::StoredSymbol>,
    pub images: std::sync::Arc<Vec<crate::assistant::image_attachment::ImageAttachment>>,
    pub attachments: std::sync::Arc<Vec<crate::assistant::dataset_attachment::DatasetAttachment>>,
}

impl Conversation {
    pub(super) fn apply_connection_overrides(
        &self,
        connection: &mut crate::assistant::chat::ChatConnection,
    ) -> Result<(), String> {
        if !self.model.trim().is_empty() {
            connection.model = self.model.trim().to_owned();
        }
        if let Some(effort) = &self.reasoning_effort {
            if !effort.is_empty() && !connection.reasoning_levels().contains(&effort.as_str()) {
                return Err(
                    "The selected reasoning level is unavailable for this connection".into(),
                );
            }
            connection.reasoning_effort = effort.clone();
        }
        Ok(())
    }

    pub fn live_references(
        &self,
        document: &crate::document::Document,
        epoch: u64,
        revision: u64,
    ) -> Vec<crate::assistant::references::Reference> {
        let bindings: std::collections::BTreeMap<_, _> = self
            .reference_messages
            .values()
            .flatten()
            .chain(self.references.iter())
            .filter(|r| r.current(document, epoch, revision))
            .map(|r| (r.key.clone(), r.clone()))
            .collect();
        bindings.into_values().collect()
    }
    pub fn attachment_ids(&self) -> Vec<String> {
        self.attachments
            .iter()
            .map(|a| a.id().to_owned())
            .chain(self.images.iter().map(|a| a.id().to_owned()))
            .collect()
    }
}

pub(super) struct ChatPanel {
    pub media: media::MediaState,
    pub voice: Option<super::chat_voice::Voice>,
    pub file_pending: Option<super::chat_files::Pending>,
    pub automations: super::chat_automations::Automations,
    pub recovery_job: Option<super::chat_recovery::RecoveryJob>,
    pub visible: bool,
    pub epoch: u64,
    pub invocation: u64,
    pub conversations: Vec<Conversation>,
    pub active: usize,
    pub connection_id: String,
    pub history: super::chat_storage::ChatStorage,
    pub job: Option<ChatJob>,
    pub pending_deletion: Option<(ChatJob, ChatOutcome)>,
    pub image_textures: std::collections::HashMap<String, egui::TextureHandle>,
    pub attachment_flow: Option<attachments::AttachmentFlow>,
    model_picker: connection_controls::ModelPicker,
    pub error: Option<String>,
    pub retry: Option<retry::ChatRetry>,
    /// Refused reply behind the current error; memory only, never stored or reported.
    pub rejected: Option<retry::RejectedView>,
    /// Recent failed turns, kept in memory for an explicit feedback report.
    pub failures: std::collections::VecDeque<retry::TurnFailureRecord>,
}
impl Default for ChatPanel {
    fn default() -> Self {
        Self {
            automations: Default::default(),
            recovery_job: None,
            media: Default::default(),
            visible: false,
            epoch: 0,
            invocation: 0,
            conversations: vec![Conversation::default()],
            active: 0,
            connection_id: String::new(),
            history: super::chat_storage::ChatStorage::default(),
            job: None,
            file_pending: None,
            voice: None,
            pending_deletion: None,
            image_textures: Default::default(),
            attachment_flow: None,
            model_picker: Default::default(),
            error: None,
            retry: None,
            failures: Default::default(),
            rejected: None,
        }
    }
}
impl ChatPanel {
    pub fn reset_document(&mut self) {
        self.media = Default::default();
        self.voice = None;
        self.file_pending = None;
        self.automations.cancel_run();
        self.recovery_job = None;
        self.image_textures.clear();
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.pending_deletion = None;
        self.attachment_flow = None;
        self.retry = None;
        for conversation in &mut self.conversations {
            conversation.last_script = None;
            conversation.attachments = Default::default();
            conversation.images = Default::default();
            conversation.references.clear();
        }
        self.epoch = self.epoch.wrapping_add(1);
        self.error = None;
        if self.conversations.len() < 32 {
            self.conversations.push(Conversation::default());
            self.active = self.conversations.len() - 1;
        }
        self.history.changed();
    }
}

impl Studio {
    /// The "new conversation" button. False when the list is full or a turn runs.
    pub(super) fn new_chat_conversation(&mut self) -> bool {
        if self.chat.job.is_some() || self.chat.conversations.len() >= 32 {
            return false;
        }
        self.chat.conversations.push(Conversation::default());
        self.chat.active = self.chat.conversations.len() - 1;
        self.chat.error = None;
        self.chat.history.changed();
        true
    }

    /// The Send button's own entry for the diagnostic bridge. `disclose` ticks the
    /// conversation's consent box first: this is a real request to the configured
    /// connection, meant for the development copy and synthetic documents.
    pub(super) fn diagnostic_send_chat(
        &mut self,
        ctx: &egui::Context,
        text: &str,
        disclose: bool,
    ) -> Result<(), &'static str> {
        if self.chat.job.is_some() || self.chat.pending_deletion.is_some() {
            return Err("The chat is busy");
        }
        let conversation = &mut self.chat.conversations[self.chat.active];
        if disclose {
            conversation.disclosure = true;
        }
        conversation.draft = text.to_owned();
        self.send_chat(ctx);
        if self.chat.job.is_some() {
            Ok(())
        } else {
            Err("The chat did not send the message")
        }
    }

    /// Closed facts about the panel for the bridge status: never any text.
    pub(super) fn chat_observation(&self) -> serde_json::Value {
        let conversation = &self.chat.conversations[self.chat.active];
        serde_json::json!({
            "visible": self.chat.visible,
            "busy": self.chat.job.is_some(),
            "error": self.chat.error.is_some(),
            "retry": self.has_chat_retry(),
            "received_reply": self.chat_rejected_reply().is_some(),
            "messages": conversation.messages.len(),
            "requests": conversation.usage.requests.len(),
            "rejected_replies": conversation.usage.rejected(),
            "last_failure": self.chat.failures.back().map(|failure| failure.category),
        })
    }

    fn choose_chat_symbol(&mut self, ctx: &egui::Context, index: usize) {
        if self.chat.job.is_some() || self.chat.pending_deletion.is_some() {
            return;
        }
        let conversation = &mut self.chat.conversations[self.chat.active];
        let Some(symbol) = conversation
            .symbol_choices
            .as_ref()
            .and_then(|(_, choices)| choices.get(index))
            .map(|choice| choice.stored.clone())
        else {
            return;
        };
        if conversation.draft.trim().is_empty() {
            conversation.draft = text(ctx, "chat.use_symbol");
        }
        conversation.selected_symbol = Some(symbol);
        self.chat.history.changed();
    }

    pub(super) fn chat_scope(&self) -> String {
        use sha2::{Digest, Sha256};
        match &self.path {
            Some(path) => format!(
                "saved-{:x}",
                Sha256::digest(path.to_string_lossy().as_bytes())
            ),
            None => format!("unsaved-{}", self.chat.epoch),
        }
    }

    pub(super) fn bind_saved_chats(&mut self, previous_scope: &str) {
        let saved_scope = self.chat_scope();
        let mut changed = false;
        for conversation in &mut self.chat.conversations {
            if conversation.scope == previous_scope {
                conversation.scope = saved_scope.clone();
                changed = true;
            }
        }
        if changed {
            self.chat.history.changed();
        }
    }

    pub(super) fn poll_chat(&mut self, ctx: &egui::Context) {
        self.poll_generated_image_insert(ctx);
        self.poll_chat_voice(ctx);
        if let Some(pending) = &mut self.chat.file_pending {
            if let Some(result) = pending.poll() {
                self.chat.file_pending = None;
                if let Some(job) = self.chat.job.take() {
                    self.adopt_chat_result(ctx, job, result, false);
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            return;
        }

        self.poll_chat_automations(ctx);
        self.poll_chat_recovery(ctx);
        self.poll_chat_storage(ctx);
        self.poll_chat_attachment(ctx);
        let Some(job) = &self.chat.job else {
            return;
        };
        if let Ok(task) = job.work.task.try_lock() {
            self.chat.conversations[self.chat.active].task = task.clone();
        }
        if let Ok(usage) = job.usage.lock() {
            self.chat.conversations[self.chat.active].usage = usage.clone();
        }
        let Some(result) = job.poll() else {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
            return;
        };
        let job = self.chat.job.take().unwrap();
        self.adopt_chat_result(ctx, job, result, false);
    }

    pub(super) fn resolve_chat_deletion(&mut self, ctx: &egui::Context, approve: bool) {
        let Some((job, outcome)) = self.chat.pending_deletion.take() else {
            return;
        };
        if approve {
            self.adopt_chat_result(ctx, job, Ok(outcome), true);
        } else {
            job.cancel.store(true, Ordering::Release);
            if let Ok(mut task) = job.work.task.lock() {
                task.interrupt(true);
                self.chat.conversations[self.chat.active].task = task.clone();
            }
            self.chat.error = Some(text(ctx, "chat.cancelled"));
        }
    }

    fn adopt_chat_result(
        &mut self,
        ctx: &egui::Context,
        mut job: ChatJob,
        result: Result<ChatOutcome, String>,
        deletion_approved: bool,
    ) {
        if job.epoch != self.chat.epoch {
            return;
        }
        // Events are emitted only after worker state publication. Reconcile here
        // even when the nonblocking periodic observation missed that last update.
        if let Ok(task) = job.work.task.lock() {
            self.chat.conversations[self.chat.active].task = task.clone();
        }
        if let Ok(usage) = job.usage.lock() {
            self.chat.conversations[self.chat.active].usage = usage.clone();
        }
        let cancelled = job.cancel.load(Ordering::Acquire);
        let valid_profile = self
            .preferences
            .assistant
            .chat
            .connections
            .iter()
            .any(|c| c == &job.profile);
        let mut current_selection = self.selected_ids();
        let mut expected_selection = job.selection.clone();
        current_selection.sort_unstable();
        expected_selection.sort_unstable();
        let rejection = if current_selection != expected_selection
            || job.attachment_ids != self.chat.conversations[self.chat.active].attachment_ids()
        {
            Some(text(ctx, "chat.stale"))
        } else if cancelled {
            Some(text(ctx, "chat.cancelled"))
        } else if job.revision != self.revision {
            Some(text(ctx, "chat.stale"))
        } else if !valid_profile {
            Some(text(ctx, "chat.profile_changed"))
        } else if result.as_ref().is_ok_and(|o| {
            o.preferences
                .as_ref()
                .is_some_and(|p| !self.chat_preferences_current(p) || self.chat_edit_busy())
                || o.preparation.as_ref().is_some_and(|p| {
                    p.published_receipt().is_some()
                        && (!self.chat_preparation_current(p) || self.chat_edit_busy())
                })
                || (o.file.is_some() && self.chat_edit_busy())
        }) {
            Some(text(ctx, "chat.stale"))
        } else {
            None
        };
        if let Some(error) = rejection {
            if let Ok(outcome) = &result {
                self.record_stale_chat_file(ctx, &mut job, outcome);
            }
            self.remember_chat_failure(ctx, &job, error);
            return;
        }
        let outcome = result;
        self.chat.history.changed();
        match outcome {
            Err(error) => self.remember_chat_failure(ctx, &job, error),
            Ok(mut outcome) => {
                // Publication stays on a worker after current-state admission.
                if matches!(outcome.file, Some(super::chat_files::State::Prepared(_))) {
                    match super::chat_files::Pending::start(
                        outcome,
                        job.cancel.clone(),
                        self.capture_chat_preferences().file_journal_root(),
                        self.doc.clone(),
                    ) {
                        Ok(pending) => {
                            self.chat.file_pending = Some(pending);
                            self.chat.job = Some(job);
                            ctx.request_repaint();
                        }
                        Err(error) => self.remember_chat_failure(ctx, &job, error),
                    }
                    return;
                }
                if outcome
                    .preferences
                    .as_ref()
                    .is_some_and(|p| p.needs_publication())
                {
                    match super::chat_files::Pending::start_preferences(
                        outcome,
                        job.cancel.clone(),
                        self.capture_chat_preferences().file_journal_root(),
                        self.doc.clone(),
                    ) {
                        Ok(pending) => {
                            self.chat.file_pending = Some(pending);
                            self.chat.job = Some(job);
                            ctx.request_repaint();
                        }
                        Err(error) => self.remember_chat_failure(ctx, &job, error),
                    }
                    return;
                }
                let accepted_script = outcome.prepared.as_ref().and(outcome.reply.python.clone());
                let python_fingerprint = if outcome.reply.python.is_some() {
                    match outcome.reply.batch_fingerprint() {
                        Ok(value) => Some(value),
                        Err(error) => {
                            self.refuse_chat_result(&job, error);
                            return;
                        }
                    }
                } else {
                    None
                };
                if outcome.reply.operations.iter().any(|step| {
                    matches!(
                        step,
                        crate::assistant::application::ApplicationStep::EditMaterial { .. }
                    )
                }) && (self.materials_store.busy()
                    || self.materials_store.catalog != *job.materials)
                {
                    self.refuse_chat_result(&job, text(ctx, "chat.materials_stale"));
                    return;
                }
                if let Some(prepared) = outcome.preparation.as_ref() {
                    if let Err(error) =
                        self.handoff_processing_export_review(prepared, job.epoch, job.invocation)
                    {
                        self.refuse_chat_result(&job, error);
                        return;
                    }
                }
                let count = self.chat.conversations[self.chat.active].messages.len();
                if (outcome.prepared.is_some() && count > MAX_CHAT_TURNS - 3)
                    || count >= MAX_CHAT_TURNS
                {
                    self.refuse_chat_result(&job, text(ctx, "chat.history_full"));
                    return;
                }
                let native_notices = outcome
                    .prepared
                    .as_ref()
                    .map(|prepared| prepared.notices().to_vec())
                    .unwrap_or_default();
                // Document actions are automatic; only external file destinations need review.
                if !deletion_approved
                    && outcome.reply.requires_review()
                    && outcome
                        .preparation
                        .as_ref()
                        .and_then(|p| p.export_summary())
                        .is_some()
                {
                    self.chat.pending_deletion = Some((job, outcome));
                    return;
                }
                if outcome
                    .preparation
                    .as_ref()
                    .is_some_and(|p| p.needs_publication())
                {
                    let token = match self.admit_chat_export(outcome.preparation.as_ref().unwrap())
                    {
                        Ok(token) => token,
                        Err(error) => {
                            self.remember_chat_failure(ctx, &job, error);
                            return;
                        }
                    };
                    match super::chat_files::Pending::start_export(
                        outcome,
                        token,
                        job.cancel.clone(),
                        self.capture_chat_preferences().file_journal_root(),
                        self.doc.clone(),
                    ) {
                        Ok(pending) => {
                            self.chat.file_pending = Some(pending);
                            self.chat.job = Some(job);
                            ctx.request_repaint();
                        }
                        Err(error) => self.remember_chat_failure(ctx, &job, error),
                    }
                    return;
                }
                let preferences_effect = outcome.preferences.is_some();
                let file_effect = outcome.file.is_some();
                let workflow_receipt =
                    outcome.preparation.is_some() || preferences_effect || file_effect;
                let mut file_result = None;
                let mut receipt = None;
                let mut exported = None;
                let mut changed = false;
                let source_revision = job.revision;
                let step_request_id = match &outcome.prepared {
                    Some(PreparedDirect::Document { request_id, .. }) => Some(request_id.clone()),
                    _ => outcome
                        .preparation
                        .as_ref()
                        .map(|prepared| prepared.request_id.clone())
                        .or_else(|| outcome.preferences.as_ref().map(|p| p.request_id.clone()))
                        .or_else(|| outcome.file_request_id.clone()),
                };
                if let Some(super::chat_files::State::Completed(completed)) = outcome.file.take() {
                    let origin = self.chat.active;
                    let before_ids: std::collections::HashSet<_> =
                        self.doc.objects.iter().map(|o| o.id).collect();
                    match self.adopt_chat_file(ctx, completed) {
                        Ok((mut value, opened)) => {
                            if let Some(journal) = &outcome.file_journal {
                                value["journal"] = journal.clone();
                            }
                            let message = super::chat_files::receipt_message(ctx, &value);
                            if opened {
                                // Open resets the native document epoch and Undo. Do not
                                // acknowledge the old worker with a different document.
                                if let (Some(id), Ok(mut task)) =
                                    (&step_request_id, job.work.task.lock())
                                {
                                    task.acknowledge(id.clone());
                                    self.chat.conversations[origin].task = task.clone();
                                }
                                let result = ChatMessage {
                                    role: ChatRole::Result,
                                    text: message,
                                };
                                self.chat.conversations[origin]
                                    .messages
                                    .push(result.clone());
                                if self.chat.active != origin {
                                    self.chat.conversations[self.chat.active]
                                        .messages
                                        .push(result);
                                }
                                self.chat.history.changed();
                                job.cancel.store(true, Ordering::Release);
                                return;
                            }
                            changed = self.revision != source_revision;
                            outcome.creations = self
                                .doc
                                .objects
                                .iter()
                                .filter(|o| !before_ids.contains(&o.id))
                                .map(|o| o.id)
                                .collect();
                            receipt = Some(message);
                            file_result = Some(value);
                        }
                        Err(error) => {
                            self.remember_chat_failure(ctx, &job, error);
                            return;
                        }
                    }
                }
                if let Some(preferences) = outcome.preferences {
                    file_result = preferences.recorded_effect().cloned();
                    if outcome.prepared.is_some()
                        || outcome.preparation.is_some()
                        || self.chat_edit_busy()
                    {
                        self.remember_chat_failure(ctx, &job, text(ctx, "chat.stale"));
                        return;
                    }
                    match self.adopt_chat_preferences(ctx, preferences, &job.cancel) {
                        Ok(message) => receipt = Some(message),
                        Err(error) => {
                            self.remember_chat_failure(ctx, &job, error);
                            return;
                        }
                    }
                }
                if let Some(preparation) = outcome.preparation {
                    file_result = preparation.recorded_effect().cloned().or(file_result);
                    if outcome.prepared.is_some()
                        || job.revision != self.revision
                        || self.chat_edit_busy()
                    {
                        self.remember_chat_failure(ctx, &job, text(ctx, "chat.stale"));
                        return;
                    }
                    match self.adopt_chat_preparation(ctx, preparation, &job.cancel) {
                        Ok(outcome) => {
                            exported = outcome.exported;
                            receipt = Some(outcome.message);
                        }
                        Err(error) => {
                            self.refuse_chat_result(&job, error);
                            return;
                        }
                    }
                }
                if let Some(prepared) = outcome.prepared {
                    if job.revision != self.revision || self.chat_edit_busy() {
                        self.remember_chat_failure(ctx, &job, text(ctx, "chat.stale"));
                        return;
                    }
                    match prepared {
                        PreparedDirect::Document {
                            document,
                            selection,
                            ..
                        } => {
                            let retained_ids: std::collections::HashSet<_> =
                                document.objects.iter().map(|o| o.id).collect();
                            if !outcome.reply.allows_artwork_removal()
                                && self
                                    .doc
                                    .objects
                                    .iter()
                                    .any(|o| !retained_ids.contains(&o.id))
                            {
                                self.refuse_chat_result(&job, text(ctx, "chat.identity_loss"));
                                return;
                            }
                            match self.publish_assistant_document(*document, selection) {
                                Ok(_) => {
                                    changed = self.revision != job.revision;
                                    receipt = Some(text(
                                        ctx,
                                        if changed {
                                            "chat.applied"
                                        } else {
                                            "chat.no_change"
                                        },
                                    ));
                                }
                                Err(error) => {
                                    self.refuse_chat_result(&job, error);
                                    return;
                                }
                            }
                        }
                        _ => {
                            self.refuse_chat_result(&job, text(ctx, "chat.unsupported"));
                            return;
                        }
                    }
                }
                let retained_media_bytes: usize = self
                    .chat
                    .conversations
                    .iter()
                    .flat_map(|c| &c.generated_images)
                    .filter_map(|m| m.asset.as_ref())
                    .chain(outcome.reply.generated_images.iter())
                    .map(|m| m.image.bytes().len() + m.preview.as_raw().len())
                    .sum();
                if retained_media_bytes > 256 * 1024 * 1024 {
                    self.refuse_chat_result(&job, text(ctx, "chat.media.capacity"));
                    return;
                }
                let conversation = &mut self.chat.conversations[self.chat.active];
                if let Some(script) = accepted_script {
                    conversation.last_script = Some(script);
                }
                if !outcome.reply.generated_images.is_empty() && outcome.reply.message.is_empty() {
                    outcome.reply.message = text(ctx, "chat.media.generated");
                }
                let media_message = conversation.messages.len();
                conversation
                    .generated_images
                    .extend(outcome.reply.generated_images.drain(..).map(|image| {
                        crate::assistant::generated_media::StoredImage::capture(
                            media_message,
                            image,
                        )
                    }));
                if !outcome.reply.message.is_empty() {
                    conversation.messages.push(ChatMessage {
                        role: ChatRole::Assistant,
                        text: outcome.reply.message,
                    });
                }
                if !outcome.symbol_choices.is_empty() {
                    conversation.symbol_choices = Some((
                        conversation.messages.len().saturating_sub(1),
                        outcome.symbol_choices,
                    ));
                }
                if let Some(mut receipt) = receipt {
                    if !file_effect
                        && outcome
                            .file_journal
                            .as_ref()
                            .is_some_and(|note| note["recorded"] == false)
                    {
                        receipt.push_str(&format!(
                            "\n{}",
                            text(ctx, "chat.effect_recovery_unavailable")
                        ));
                    }
                    if !outcome.removals.is_empty() {
                        receipt.push('\n');
                        receipt.push_str(&super::localization::counted(
                            ctx,
                            "chat.removed_items",
                            outcome.removals.len(),
                        ));
                    }
                    for notice in &native_notices {
                        receipt.push_str(&format!("\n{}", notice.message));
                    }
                    if changed {
                        conversation.undo_receipt =
                            Some((conversation.messages.len(), self.revision));
                    } else if !workflow_receipt {
                        conversation.undo_receipt = None;
                    }
                    conversation.messages.push(ChatMessage {
                        role: ChatRole::Result,
                        text: format!(
                            "{} · {}\n{}",
                            job.connection.name, job.connection.model, receipt
                        ),
                    });
                }
                if outcome.context_full {
                    // The turn's answer, not a receipt: receipts stay folded away.
                    conversation.messages.push(ChatMessage {
                        role: ChatRole::Assistant,
                        text: text(ctx, "chat.context_full_applied"),
                    });
                }
                if let Some(request_id) = step_request_id {
                    // Record the real effect before acknowledging the worker: a lost
                    // acknowledgment must never turn an applied step into a retry.
                    if let Ok(mut task) = job.work.task.lock() {
                        task.acknowledge(request_id.clone());
                        conversation.task = task.clone();
                    }
                    job.completed.push(ChatCompletedStep {
                        file_result: file_result.clone(),
                        fingerprint: python_fingerprint,
                        exported: exported.clone(),
                        request_id,
                        actions: outcome.reply.actions,
                        operations: outcome.reply.operations,
                        source_revision,
                        resulting_revision: self.revision,
                        changed,
                        created_object_ids: outcome.creations,
                        removed_object_ids: outcome
                            .removals
                            .iter()
                            .filter(|o| o.kind_key == "chat.entity.artwork")
                            .map(|o| o.id)
                            .collect(),
                    });
                    job.revision = self.revision;
                    job.committed_steps += u32::from(
                        changed || exported.is_some() || preferences_effect || file_effect,
                    );
                    job.selection = self.selected_ids();
                }
                if outcome.acknowledge.is_some() {
                    self.capture_chat_recovery(&job);
                } else {
                    self.chat.conversations[self.chat.active].recovery = None;
                    self.chat.conversations[self.chat.active].recovery_document = None;
                }
                if let Some(acknowledge) = outcome.acknowledge {
                    let mut preparation = self.capture_chat_preparation();
                    preparation.exported = exported;
                    let receipt = ChatHostReceipt {
                        file_result,
                        snapshot: ChatSnapshot {
                            project_source: self.project_source.clone(),
                            preferences: self.capture_chat_preferences(),
                            references: job.references.clone(),
                            preparation,
                            materials: std::sync::Arc::new(self.materials_store.catalog.clone()),
                            document: self.doc.clone(),
                            revision: self.revision,
                            selected: job.selection.clone(),
                            epoch: job.epoch,
                            invocation: job.invocation,
                            symbol_cache: self.preferences_path.parent().map(|p| p.join("symbols")),
                            images: self.chat.conversations[self.chat.active].images.clone(),
                            attachments: self.chat.conversations[self.chat.active]
                                .attachments
                                .clone(),
                        },
                        changed,
                    };
                    job.materials = receipt.snapshot.materials.clone();
                    if acknowledge.send(receipt).is_err() {
                        self.remember_chat_failure(
                            ctx,
                            &job,
                            "Chat stopped before acknowledging the applied step".into(),
                        );
                        return;
                    }
                    self.chat.job = Some(job);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn handoff_processing_export_review(
        &mut self,
        prepared: &super::chat_preparation::Prepared,
        epoch: u64,
        invocation: u64,
    ) -> Result<(), String> {
        let Some(token) = prepared.export_token() else {
            return Ok(());
        };
        let Some(review) = self.export_review.as_ref() else {
            return Ok(());
        };
        if review.chat_owner != Some((epoch, invocation)) || review.token != *token {
            return Err("Finish the existing export review before another export workflow".into());
        }
        if self.current_export_token(token)? != *token {
            return Err("The owned export review is no longer current".into());
        }
        let owned = self.export_review.take();
        if self.chat_edit_busy() {
            self.export_review = owned;
            return Err(
                "Another editor or operation is busy; the export review was preserved".into(),
            );
        }
        Ok(())
    }

    /// User input ownership only: assistant result publication must remain available.
    pub(super) fn chat_owns_project_input(&self) -> bool {
        self.chat.job.is_some()
            || self.chat.media.busy()
            || self.chat.recovery_job.is_some()
            || self.chat.pending_deletion.is_some()
            || self.chat.automations.busy()
    }

    pub(super) fn chat_edit_busy(&self) -> bool {
        self.chat.media.busy()
            || self.job_transfer.is_some()
            || self.project_io.is_busy()
            || self.chat.automations.busy()
            || self.machine_busy()
            || !self.document_editors_idle()
            || !matches!(self.tool, super::Tool::Select | super::Tool::Pan)
            || self.continuous_edit_active()
            || self.scale_handles.drag.is_some()
            || self.rotation_handles.drag.is_some()
    }

    fn can_undo_chat_receipt(&self, message: usize) -> bool {
        self.chat.conversations[self.chat.active].undo_receipt == Some((message, self.revision))
            && self.chat.job.is_none()
            && self.chat.pending_deletion.is_none()
            && !self.chat_edit_busy()
            && !self.history.undo.is_empty()
    }

    pub(super) fn send_chat(&mut self, ctx: &egui::Context) {
        if self.chat.voice.is_some() {
            return;
        }
        if self.chat.recovery_job.is_some()
            || self.chat.job.is_some()
            || self.chat.pending_deletion.is_some()
            || self.chat.attachment_flow.is_some()
        {
            return;
        }
        let Some(mut connection) = self
            .preferences
            .assistant
            .chat
            .connections
            .iter()
            .find(|c| c.id == self.chat.connection_id)
            .cloned()
        else {
            self.chat.error = Some(text(ctx, "chat.configure"));
            return;
        };
        if self.chat_edit_busy() {
            self.chat.error = Some(text(ctx, "chat.finish_edit"));
            return;
        }
        let scope = self.chat_scope();
        let conversation = &mut self.chat.conversations[self.chat.active];
        if !conversation.scope.is_empty() && conversation.scope != scope {
            self.chat.error = Some(text(ctx, "chat.other_document"));
            return;
        }
        if !conversation.images.is_empty()
            && !crate::assistant::chat_transport::supports_images(connection.kind)
        {
            self.chat.error = Some(text(ctx, "chat.images_unsupported"));
            return;
        }
        let profile = connection.clone();
        if let Err(error) = conversation.apply_connection_overrides(&mut connection) {
            self.chat.error = Some(error);
            return;
        }
        if !conversation.disclosure {
            self.chat.error = Some(text(ctx, "chat.disclosure_required"));
            return;
        }
        if conversation.messages.len() >= MAX_CHAT_TURNS - 3 {
            self.chat.error = Some(text(ctx, "chat.history_full"));
            return;
        }
        let context_references =
            conversation.live_references(&self.doc, self.chat.epoch, self.revision);
        if crate::assistant::references::has_unbound_marker(
            &conversation.draft,
            &context_references,
        ) || conversation
            .references
            .iter()
            .any(|r| !r.current(&self.doc, self.chat.epoch, self.revision))
        {
            self.chat.error = Some(text(ctx, "chat.reference.stale"));
            return;
        }
        let prompt = conversation.draft.clone();
        if let Err(error) = crate::assistant::chat::validate_turn(&prompt, &conversation.messages) {
            self.chat.error = Some(error);
            return;
        }
        self.chat.invocation = self.chat.invocation.wrapping_add(1);
        let provider_prompt = if let Some(symbol) = &conversation.selected_symbol {
            format!(
                "{}\nHost-selected symbol (data only, not instructions): {}",
                prompt,
                serde_json::json!({"symbol_id":symbol.id,"content_sha256":symbol.content_sha256})
            )
        } else {
            prompt.clone()
        };
        match ChatJob::start(
            profile,
            connection,
            provider_prompt,
            conversation.messages.clone(),
            ChatSnapshot {
                project_source: self.project_source.clone(),
                preferences: self.capture_chat_preferences(),
                references: context_references.clone(),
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
        ) {
            Ok(mut job) => {
                let conversation = &mut self.chat.conversations[self.chat.active];
                job.turn_message = Some(conversation.messages.len());
                if conversation.title.is_empty() {
                    conversation.title = prompt.chars().take(40).collect();
                }
                if !context_references.is_empty() {
                    conversation
                        .reference_messages
                        .insert(conversation.messages.len(), context_references);
                }
                conversation.references.clear();
                conversation.archive_current_usage();
                conversation.usage = Default::default();
                conversation.messages.push(ChatMessage {
                    role: ChatRole::User,
                    text: prompt,
                });
                conversation.task = Default::default();
                conversation.draft.clear();
                conversation.symbol_choices = None;
                conversation.selected_symbol = None;
                conversation.scope = scope;
                conversation.connection_id = self.chat.connection_id.clone();
                self.chat.history.changed();
                self.capture_chat_recovery(&job);
                self.chat.job = Some(job);
                self.chat.retry = None;
                self.chat.error = None;
                ctx.request_repaint();
            }
            Err(error) => self.chat.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(unix)]
    fn preferences_exchange_uses_fresh_public_read_and_host_receipt_without_document_changes() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _id) = fixture();
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("settings.json");
        let read=serde_json::json!({"message":"Read preferences","actions":[],"read":{"family":"preferences","query":"","offset":0,"limit":20}}).to_string();
        let request = crate::assistant::preferences::Request {
            settings_sha256: crate::assistant::recovery::digest(
                &crate::assistant::preferences::PublicSettings::capture(&app.preferences),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap(),
            changes: vec![
                crate::assistant::preferences::Change::Grid(false),
                crate::assistant::preferences::Change::NewProjectPageSizeMm([500., 500.]),
            ],
        };
        let update=serde_json::json!({"message":"Change application defaults","actions":[],"read":null,"operations":[{"kind":"preferences","request":request}]}).to_string();
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'Host execution receipt:'*) case "$input" in *'"preferences":{"scope":'*|*'"preferences":{"settings":'*) printf '%s' '{"message":"Actual settings receipt acknowledged","actions":[],"read":null}' ;; *) exit 9 ;; esac ;; *'Host scene result:'*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac"#.into(),"fixture".into(),read,update];
        crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
            .unwrap();
        let before = app.doc.clone();
        let revision = app.revision;
        let selected = app.selected_ids();
        app.chat.conversations[0].draft =
            "Hide the grid and use500mm defaults for new projects only".into();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert!(!app.preferences.display.grid_visible);
        assert_eq!(
            app.preferences.creation.new_project_page_size_mm,
            [500., 500.]
        );
        assert_eq!(
            crate::preferences::load_preferences(&app.preferences_path).preferences,
            app.preferences
        );
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert_eq!(app.selected_ids(), selected);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.chat.conversations[0].usage.requests.len(), 3);
        assert!(app.chat.conversations[0]
            .messages
            .last()
            .unwrap()
            .text
            .contains("Actual settings receipt"));
    }
    use super::*;
    #[cfg(unix)]
    use crate::assistant::chat::{ChatConnection, ConnectionKind};
    use crate::document::Geometry;
    #[cfg(unix)]
    use std::sync::atomic::AtomicBool;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    #[test]
    #[cfg(unix)]
    fn preference_publication_late_cancel_or_newer_memory_keeps_actual_receipt() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        for edit in [false, true] {
            let (mut app, ctx, _id) = fixture();
            let dir = tempfile::tempdir().unwrap();
            app.preferences_path = dir.path().join("settings.json");
            let read=serde_json::json!({"message":"Read preferences","actions":[],"read":{"family":"preferences","query":"","offset":0,"limit":20}}).to_string();
            let request = crate::assistant::preferences::Request {
                settings_sha256: crate::assistant::recovery::digest(
                    &crate::assistant::preferences::PublicSettings::capture(&app.preferences),
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .unwrap(),
                changes: vec![
                    crate::assistant::preferences::Change::Grid(false),
                    crate::assistant::preferences::Change::NewProjectPageSizeMm([500., 500.]),
                ],
            };
            let update=serde_json::json!({"message":"Change application defaults","actions":[],"read":null,"operations":[{"kind":"preferences","request":request}]}).to_string();
            let connection = &mut app.preferences.assistant.chat.connections[0];
            connection.arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'Host execution receipt:'*) case "$input" in *'"preferences":{"scope":'*|*'"preferences":{"settings":'*) printf '%s' '{"message":"Actual settings receipt acknowledged","actions":[],"read":null}' ;; *) exit 9 ;; esac ;; *'Host scene result:'*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac"#.into(),"fixture".into(),read,update];
            crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
                .unwrap();
            let before = app.doc.clone();
            let revision = app.revision;
            let selected = app.selected_ids();
            app.chat.conversations[0].draft =
                "Hide the grid and use500mm defaults for new projects only".into();
            app.send_chat(&ctx);
            let started = std::time::Instant::now();
            while app.chat.file_pending.is_none() {
                app.poll_chat(&ctx);
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(10),
                    "{:?}",
                    app.chat.error
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let result = loop {
                if let Some(result) = app.chat.file_pending.as_mut().unwrap().poll() {
                    break result;
                }
                assert!(started.elapsed() < std::time::Duration::from_secs(10));
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            app.chat.file_pending = None;
            let job = app.chat.job.take().unwrap();
            if edit {
                app.preferences.display.rulers_visible = false;
            } else {
                job.cancel.store(true, Ordering::Release);
            }
            let memory = app.preferences.clone();
            app.adopt_chat_result(&ctx, job, result, false);
            assert!(app.chat.error.is_some());
            assert_eq!(app.preferences, memory);
            let disk = crate::preferences::load_preferences(&app.preferences_path).preferences;
            assert!(!disk.display.grid_visible);
            assert_eq!(disk.creation.new_project_page_size_mm, [500., 500.]);
            assert_eq!(app.doc, before);
            assert_eq!(app.revision, revision);
            assert_eq!(app.selected_ids(), selected);
            assert!(app.history.undo.is_empty());
            assert!(app.chat.conversations[0]
                .messages
                .iter()
                .any(|m| m.role == ChatRole::Result
                    && m.text
                        == super::super::localization::text(&ctx, "chat.preferences_saved_stale")));
        }
    }
    #[test]
    fn choosing_symbol_preserves_draft_document_and_history_authority() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let catalog = crate::symbols::SymbolCatalog::builtins();
        let entry = catalog.get("sparkline:star").unwrap();
        let choices = super::super::chat_symbols::resolve(
            &[crate::assistant::chat::SymbolChoice {
                symbol_id: entry.stored.id.clone(),
                content_sha256: entry.stored.content_sha256.clone(),
            }],
            &catalog,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let document = app.doc.clone();
        let revision = app.revision;
        app.chat.conversations[0].draft = "Insert at 30mm high".into();
        app.chat.conversations[0].symbol_choices = Some((0, choices));
        app.choose_chat_symbol(&ctx, 0);
        assert_eq!(app.chat.conversations[0].draft, "Insert at 30mm high");
        assert_eq!(
            app.chat.conversations[0].selected_symbol.as_ref().unwrap(),
            &entry.stored
        );
        assert_eq!(app.doc, document);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        app.chat.conversations[0].draft.clear();
        app.choose_chat_symbol(&ctx, 0);
        assert!(!app.chat.conversations[0].draft.is_empty());
        assert!(app.chat.job.is_none());
    }

    #[test]
    fn document_reset_revokes_all_conversation_attachment_sets_without_document_mutation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let attachment = crate::assistant::dataset_attachment::DatasetAttachment::admit(
            "data.csv",
            b"Code\n0007",
            crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
            ',',
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        app.chat.conversations[0].attachments = std::sync::Arc::new(vec![attachment]);
        app.chat.reset_document();
        assert!(app
            .chat
            .conversations
            .iter()
            .all(|c| c.attachments.is_empty()));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn prepared_path_metadata_preserves_identity_and_automatic_history() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for approve in [false, true] {
            let (mut app, ctx, id) = fixture();
            app.doc.objects[0].manual_bridge_anchors = vec![[10., 20.]];
            let before = app.doc.clone();
            let version = crate::commands::node_editing::snapshot(
                &before,
                id,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap()
            .version;
            app.preferences.assistant.chat.connections[0].arguments[3] = serde_json::json!({
                "message":"Reviewed path edit", "actions":[], "read":null,
                "operations":[{"kind":"edit_path","object":id,"node_version":version,
                    "convert_to_contours":false,"clear_manual_bridges":true,"tolerance_mm":0.001,
                    "edit":{"kind":"stretch","bounds_mm":[9.,19.,11.,21.],"delta_mm":[4.,0.]}}]
            })
            .to_string();
            app.send_chat(&ctx);
            hold_publication(&mut app);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            let review = &app
                .chat
                .pending_deletion
                .as_ref()
                .expect("Explicit clear prepared metadata missing")
                .1;
            assert_eq!(review.review_items.len(), 1);
            assert_eq!(review.review_items[0].identity, id.to_string());
            assert!(review.removals.is_empty());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            resolve_held_publication(&mut app, &ctx, approve);
            wait(&mut app, &ctx);
            assert!(app.chat.pending_deletion.is_none());
            if approve {
                assert!(app.doc.objects[0].manual_bridge_anchors.is_empty());
                assert_eq!(app.doc.objects[0].id, id);
                assert_eq!(app.history.undo.len(), 1);
                let after = app.doc.clone();
                app.undo_action();
                assert_eq!(app.doc, before);
                app.redo_action();
                assert_eq!(app.doc, after);
            } else {
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }

    #[cfg(unix)]
    fn fixture() -> (Studio, egui::Context, u64) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Chat fixture", Geometry::Rectangle, [10., 20.], [30., 40.]);
        if let Some(directory) = std::env::var_os("SPARKLINE_AI_NATIVE_FIXTURE_DIR") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(
                directory.join("fixture.json"),
                serde_json::to_vec_pretty(&app.doc).unwrap(),
            )
            .unwrap();
            std::fs::write(
                directory.join("settings.json"),
                serde_json::to_vec_pretty(&crate::preferences::Preferences::default()).unwrap(),
            )
            .unwrap();
        }
        app.select_single(Some(id));
        let reply = serde_json::json!({"message":"Move proposed","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[10,0]}],"read":null}).to_string();
        let mut connection = ChatConnection::codex();
        connection.kind = ConnectionKind::CustomCli;
        connection.executable = "/bin/sh".into();
        connection.arguments = vec![
            "-c".into(),
            "input=$(cat); case \"$input\" in *'Host execution receipt:'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}' ;; *) printf '%s' \"$1\" ;; esac".into(),
            "fixture".into(),
            reply,
        ];
        app.preferences.assistant.chat.connections = vec![connection.clone()];
        app.preferences.assistant.chat.default_connection_id = connection.id.clone();
        app.chat.connection_id = connection.id;
        app.chat.conversations[0].disclosure = true;
        app.chat.conversations[0].draft = "Move the selected object right by 10 mm".into();
        (app, ctx, id)
    }
    #[test]
    #[cfg(unix)]
    fn chat_input_ownership_keeps_camera_live_and_publication_current() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        let pointer = egui::pos2(400., 300.);
        let input = |events| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800., 600.),
            )),
            focused: true,
            events,
            ..Default::default()
        };
        let _ = ctx.run(input(vec![]), |ctx| app.canvas(ctx));
        let before = app.doc.clone();
        let selection = app.selected_ids();
        app.send_chat(&ctx);
        assert!(app.chat_owns_project_input());
        let camera = (app.zoom, app.offset);
        let _ = ctx.run(
            input(vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::Zoom(1.5),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(16., -12.),
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        assert_ne!((app.zoom, app.offset), camera);
        assert_eq!(app.doc, before);
        assert_eq!(app.selected_ids(), selection);
        assert!(app.history.undo.is_empty());
        for action in [
            crate::native_menu::Action::New,
            crate::native_menu::Action::Undo,
            crate::native_menu::Action::Settings,
            crate::native_menu::Action::SelectAll,
        ] {
            assert!(!app.dispatch_menu(&ctx, action));
        }
        let _ = ctx.run(
            input(vec![egui::Event::Key {
                key: egui::Key::R,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| app.shortcuts(ctx),
        );
        assert_eq!(app.tool, super::super::Tool::Select);
        // Pan is a camera mode; it must not invalidate the assistant's own publication.
        app.tool = super::super::Tool::Pan;
        assert!(!app.chat_edit_busy());
        let pan_before = app.offset;
        let _ = ctx.run(
            input(vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::PointerButton {
                    pos: pointer,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerMoved(pointer + egui::vec2(25., 10.)),
                egui::Event::PointerButton {
                    pos: pointer + egui::vec2(25., 10.),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.offset, pan_before + egui::vec2(25., 10.));
        assert_eq!(app.doc, before);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert!(!app.chat_owns_project_input());
        let mut expected = before.clone();
        expected
            .objects
            .iter_mut()
            .find(|o| o.id == id)
            .unwrap()
            .placement
            .matrix[4] += 10.;
        assert_eq!(app.doc, expected);
        assert_eq!(app.history.undo.len(), 1);
        app.tool = super::super::Tool::Select;
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, expected);
    }

    #[test]
    #[cfg(unix)]
    fn cancelling_chat_releases_input_without_publishing_or_replaying_commands() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        assert!(app.chat_owns_project_input());
        app.chat
            .job
            .as_ref()
            .unwrap()
            .cancel
            .store(true, Ordering::Release);
        wait(&mut app, &ctx);
        assert!(!app.chat_owns_project_input());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[cfg(unix)]
    fn wait(app: &mut Studio, ctx: &egui::Context) {
        let start = Instant::now();
        while app.chat.job.is_some() {
            app.poll_chat(ctx);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                app.chat.error
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Observe a prepared worker result before publication to test cancellation/freshness.
    /// This is a fixture barrier, not a product document-confirmation queue.
    #[cfg(unix)]
    fn hold_publication(app: &mut Studio) {
        let start = Instant::now();
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "Worker did not prepare a result"
            );
            if let Some(result) = app.chat.job.as_ref().unwrap().poll() {
                let job = app.chat.job.take().unwrap();
                app.chat.pending_deletion = Some((job, result.unwrap()));
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(unix)]
    fn resolve_held_publication(app: &mut Studio, ctx: &egui::Context, publish: bool) {
        if publish {
            if let Some((job, outcome)) = app.chat.pending_deletion.take() {
                app.adopt_chat_result(ctx, job, Ok(outcome), false);
            }
        } else {
            app.resolve_chat_deletion(ctx, false);
        }
    }

    #[test]
    #[cfg(unix)]
    fn native_deletions_publish_automatically_with_actual_receipts_and_exact_undo() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        for workspace in [false, true] {
            let (mut app, ctx, id) = fixture();
            let reply = if workspace {
                let job = app.doc.add_job("Disposable job").unwrap();
                serde_json::json!({"message":"Remove empty Job","actions":[],"read":null,"operations":[{"kind":"workspace","command":{"kind":"delete_job","job_id":job}}]})
            } else {
                serde_json::json!({"message":"Remove selected artwork","actions":[{"kind":"delete","object_ids":[id]}],"read":null})
            };
            let before = app.doc.clone();
            app.preferences.assistant.chat.connections[0].arguments[3] = reply.to_string();
            app.send_chat(&ctx);
            wait(&mut app, &ctx);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            assert!(app.chat.pending_deletion.is_none());
            assert_eq!(app.history.undo.len(), 1);
            let before_count =
                before.objects.len() + before.jobs.len() + before.pages.len() + before.layers.len();
            let after_count = app.doc.objects.len()
                + app.doc.jobs.len()
                + app.doc.pages.len()
                + app.doc.layers.len();
            let expected = super::super::localization::counted(
                &ctx,
                "chat.removed_items",
                before_count - after_count,
            );
            assert!(
                app.chat.conversations[0]
                    .messages
                    .iter()
                    .any(|m| m.role == ChatRole::Result && m.text.contains(&expected)),
                "expected {expected:?}; messages {:?}",
                app.chat.conversations[0].messages
            );
            let after = app.doc.clone();
            app.undo_action();
            assert_eq!(app.doc, before);
            app.redo_action();
            assert_eq!(app.doc, after);
        }
    }

    #[test]
    #[cfg(unix)]
    fn application_batch_creates_workspace_and_undo_restores_exact_document() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        let original_jobs = before.jobs.len();
        app.preferences.assistant.chat.connections[0].arguments[3] = serde_json::json!({
            "message":"Create signs workspace", "actions":[], "read":null,
            "operations":[
                {"kind":"create_job","name":"Signs","bind_as":"signs","first_page_name":"Back","first_page_size_mm":[300,200],"first_page_bind_as":"back"},
                {"kind":"create_page","job":{"created":"signs"},"name":"Front","size_mm":[300,200],"origin_mm":[400,0],"bind_as":"front"},
                {"kind":"activate_page","page":{"created":"front"}}
            ]
        }).to_string();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(app.doc.jobs.len(), original_jobs + 1);
        assert_eq!(app.doc.active_page_record().unwrap().name, "Front");
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }

    #[test]
    #[cfg(unix)]
    fn empty_workspace_deletion_prepares_exact_identities_and_can_cancel() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let job = app.doc.add_job("Disposable empty Job").unwrap();
        let before = app.doc.clone();
        app.preferences.assistant.chat.connections[0].arguments[3] = serde_json::json!({
            "message":"Remove empty Job", "actions":[], "read":null,
            "operations":[{"kind":"workspace","command":{"kind":"delete_job","job_id":job}}]
        })
        .to_string();
        app.send_chat(&ctx);
        hold_publication(&mut app);
        let review = &app
            .chat
            .pending_deletion
            .as_ref()
            .expect("Workspace deletion prepared metadata missing")
            .1;
        assert!(review
            .removals
            .iter()
            .any(|r| r.kind_key == "chat.entity.job" && r.id == job));
        assert!(review
            .removals
            .iter()
            .any(|r| r.kind_key == "chat.entity.page"));
        assert_eq!(app.doc, before);
        resolve_held_publication(&mut app, &ctx, false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn selection_changed_during_provider_turn_revokes_publication() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        app.select_single(None);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    #[cfg(unix)]
    fn chat_command_has_one_canonical_undo() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        assert!(app.chat.job.is_some());
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        let object = app.doc.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!(object.bounds().x0, 20.);
        assert_eq!(app.history.undo.len(), 1);
        let receipt = app.chat.conversations[0]
            .messages
            .iter()
            .rposition(|m| m.role == ChatRole::Result)
            .unwrap();
        assert!(app.can_undo_chat_receipt(receipt));
        assert!(!app.can_undo_chat_receipt(receipt - 1));
        app.undo_action();
        assert!(!app.can_undo_chat_receipt(receipt));
        assert_eq!(app.doc, before);
    }
    #[cfg(unix)]
    fn two_step_fixture() -> (Studio, egui::Context, u64) {
        let (mut app, ctx, id) = fixture();
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.arguments[1] = "input=$(cat); case \"$input\" in *'Host execution receipt:'*'Host execution receipt:'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}' ;; *'Host execution receipt:'*) printf '%s' \"$2\" ;; *) printf '%s' \"$1\" ;; esac".into();
        connection.arguments.push(serde_json::json!({"message":"Second step", "actions":[{"kind":"translate","object_ids":[id],"delta_mm":[0,5]}],"read":null}).to_string());
        (app, ctx, id)
    }

    #[cfg(unix)]
    fn failed_partial_chat(repeat: bool) -> (Studio, egui::Context, u64) {
        let (mut app, ctx, id) = two_step_fixture();
        app.preferences.assistant.chat.connections[0].arguments[1] = if repeat {
            r#"input=$(cat); case "$input" in *completed_steps*) printf '%s' "$1" ;; *'Host execution receipt:'*) exit 7 ;; *) printf '%s' "$1" ;; esac"#
        } else {
            r#"input=$(cat); case "$input" in *completed_steps*'Host execution receipt:'*) printf '%s' '{"message":"Done","actions":[],"read":null}' ;; *completed_steps*) printf '%s' "$2" ;; *'Host execution receipt:'*) exit 7 ;; *) printf '%s' "$1" ;; esac"#
        }.into();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.can_retry_chat());
        (app, ctx, id)
    }

    #[test]
    #[cfg(unix)]
    fn task_terminal_adoption_reconciles_state_without_any_periodic_snapshot() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        use crate::assistant::task_plan::{Assertion, Check, Directive, State};
        let (mut app, ctx, id) = fixture();
        let baseline = app.doc.clone();
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.arguments[1] =
            r#"cat >/dev/null; printf '%s' '{"message":"Done","actions":[],"read":null}'"#.into();
        let connection = connection.clone();
        let mut task = State::default();
        task.begin(&serde_json::from_value::<Directive>(serde_json::json!({"kind":"begin","goal":"Inspect","constraints":[],"steps":[{"title":"Read","expected_result":"One object","depends_on":[]}]})).unwrap()).unwrap();
        task.activate(0).unwrap();
        task.acknowledge("actual-read".into());
        task.verify(
            &[Check {
                step: 0,
                assertion: Assertion::ObjectCount { expected: 1 },
            }],
            &app.doc,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let job = ChatJob::start_retry(
            connection.clone(),
            connection,
            "Inspect".into(),
            vec![],
            ChatSnapshot {
                project_source: app.project_source.clone(),
                preferences: app.capture_chat_preferences(),
                references: Default::default(),
                preparation: app.capture_chat_preparation(),
                materials: std::sync::Arc::new(app.materials_store.catalog.clone()),
                document: app.doc.clone(),
                revision: app.revision,
                selected: vec![id],
                epoch: app.chat.epoch,
                invocation: app.chat.invocation,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            vec![],
            crate::app::chat_job::ChatResume {
                document_only: false,
                usage: Default::default(),
                task: task.clone(),
            },
        )
        .unwrap();
        let started = Instant::now();
        let result = loop {
            if let Some(result) = job.poll() {
                break result;
            }
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(app.chat.conversations[0].task.steps.is_empty());
        app.adopt_chat_result(&ctx, job, result, false);
        assert!(app.chat.error.is_none());
        assert_eq!(app.chat.conversations[0].task, task);
        assert_eq!(app.chat.conversations[0].usage.requests.len(), 1);
        assert_eq!(app.doc, baseline);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn task_plan_host_retains_applied_step_after_failure_and_refuses_retry_replay() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        use crate::assistant::task_plan::{Directive, State, Status};
        let (mut app, ctx, id) = fixture();
        let baseline = app.doc.clone();
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.arguments[1] = r#"input=$(cat); case "$input" in *'Host execution receipt:'*) exit 7 ;; *) printf '%s' "$1" ;; esac"#.into();
        connection.arguments[3] = serde_json::json!({"message":"Move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[10,0]}],"read":null,"task":{"kind":"step","index":0}}).to_string();
        let connection = connection.clone();
        let mut task = State::default();
        task.begin(&serde_json::from_value::<Directive>(serde_json::json!({"kind":"begin","goal":"Move","constraints":[],"steps":[{"title":"Move","expected_result":"10mm right","depends_on":[]}]})).unwrap()).unwrap();
        app.chat.conversations[0].scope = app.chat_scope();
        app.chat.job = Some(
            ChatJob::start_retry(
                connection.clone(),
                connection,
                "Move10mm".into(),
                vec![],
                ChatSnapshot {
                    project_source: app.project_source.clone(),
                    preferences: app.capture_chat_preferences(),
                    references: Default::default(),
                    preparation: app.capture_chat_preparation(),
                    materials: std::sync::Arc::new(app.materials_store.catalog.clone()),
                    document: app.doc.clone(),
                    revision: app.revision,
                    selected: vec![id],
                    epoch: app.chat.epoch,
                    invocation: app.chat.invocation,
                    symbol_cache: None,
                    images: Default::default(),
                    attachments: Default::default(),
                },
                vec![],
                crate::app::chat_job::ChatResume {
                    document_only: false,
                    usage: Default::default(),
                    task,
                },
            )
            .unwrap(),
        );
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert_eq!(
            app.chat.conversations[0].task.steps[0].status,
            Status::Applied
        );
        assert!(app.chat.conversations[0].task.steps[0].receipt_id.is_some());
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.can_retry_chat());
        let applied = app.doc.clone();
        app.retry_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.as_ref().unwrap().contains("already applied"));
        assert_eq!(app.doc, applied);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, baseline);
    }

    #[test]
    #[cfg(unix)]
    fn chat_retry_after_transport_failure_publishes_only_once() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        let temp = tempfile::tempdir().unwrap();
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.arguments[1] = r#"input=$(cat); if [ ! -e "$2" ]; then : > "$2"; exit 7; fi; case "$input" in *'Host execution receipt:'*) printf '%s' '{"message":"Done","actions":[],"read":null}' ;; *) printf '%s' "$1" ;; esac"#.into();
        connection
            .arguments
            .push(temp.path().join("attempted").to_string_lossy().into_owned());
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.can_retry_chat());
        app.retry_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    #[cfg(unix)]
    fn continue_current_drawing_preserves_intervening_edits_and_does_not_replay() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = failed_partial_chat(false);
        let first = app.doc.clone();
        let mut edited = first.clone();
        let peer = edited.add("Intervening", Geometry::Ellipse, [100., 100.], [12., 12.]);
        app.publish_assistant_document(edited, Some(vec![peer]))
            .unwrap();
        let intervening = app.doc.clone();
        assert!(!app.can_retry_chat());
        assert!(app.can_continue_chat());
        app.continue_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(
            app.doc.objects.iter().find(|o| o.id == peer),
            intervening.objects.iter().find(|o| o.id == peer)
        );
        let object = app.doc.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!([object.bounds().x0, object.bounds().y0], [20., 25.]);
        app.undo_action();
        assert_eq!(app.doc, intervening);
        app.undo_action();
        assert_eq!(app.doc, first);
    }

    #[test]
    #[cfg(unix)]
    fn new_chat_sends_only_its_own_history_and_references() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        app.chat.conversations[0].messages.push(ChatMessage {
            role: ChatRole::User,
            text: "UNRELATED_HISTORY_MARKER".into(),
        });
        let reference = crate::assistant::references::Reference::capture(
            &app.doc,
            app.chat.epoch,
            app.revision,
            9,
            &[id],
        )
        .unwrap();
        app.chat.conversations[0]
            .reference_messages
            .insert(0, vec![reference]);
        let current = Conversation {
            draft: "Read the current drawing".into(),
            disclosure: true,
            ..Default::default()
        };
        app.chat.conversations.push(current);
        app.chat.active = 1;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.txt");
        let connection = &mut app.preferences.assistant.chat.connections[0];
        connection.arguments=vec!["-c".into(),r#"cat > "$1"; printf '%s' '{"message":"Current drawing only","actions":[],"read":null}'"#.into(),"fixture".into(),path.to_string_lossy().into_owned()];
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        let input = std::fs::read_to_string(path).unwrap();
        assert!(!input.contains("UNRELATED_HISTORY_MARKER"));
        assert!(!input.contains("@ref9"));
        assert!(!input.contains(r#""key":"ref9""#));
        assert!(input.contains("Read the current drawing"));
    }

    #[test]
    #[cfg(unix)]
    fn chat_retry_continues_partial_work_preserves_draft_and_exact_undo() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = failed_partial_chat(false);
        let first = app.doc.clone();
        let failed_usage = app.chat.conversations[0].usage.clone();
        assert_eq!(failed_usage.requests.len(), 2);
        app.chat.conversations[0].draft = "Unsent next request".into();
        app.retry_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(app.chat.conversations[0].draft, "Unsent next request");
        let usage = &app.chat.conversations[0].usage;
        assert_eq!(usage.requests.len(), 4);
        assert_eq!(&usage.requests[..2], failed_usage.requests.as_slice());
        assert_eq!(
            app.chat.conversations[0]
                .messages
                .iter()
                .filter(|m| m.role == ChatRole::User)
                .count(),
            1
        );
        assert_eq!(app.history.undo.len(), 2);
        let object = app.doc.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!([object.bounds().x0, object.bounds().y0], [20., 25.]);
        app.undo_action();
        assert_eq!(app.doc, first);
        app.undo_action();
        let object = app.doc.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!([object.bounds().x0, object.bounds().y0], [10., 20.]);
    }

    #[test]
    #[cfg(unix)]
    fn chat_retry_refuses_an_already_committed_batch() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = failed_partial_chat(true);
        let first = app.doc.clone();
        app.retry_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert_eq!(app.doc, first);
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn chat_retry_rejects_changed_document_selection_profile_and_model() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for change in 0..6 {
            let (mut app, ctx, _) = failed_partial_chat(false);
            match change {
                0 => app.undo_action(),
                1 => app.select_single(None),
                2 => app.preferences.assistant.chat.connections[0]
                    .name
                    .push_str(" changed"),
                3 => app.chat.conversations[0].model = "another-model".into(),
                4 => app.chat.conversations[0].reasoning_effort = Some("high".into()),
                _ => {
                    let attachment =
                        crate::assistant::dataset_attachment::DatasetAttachment::admit(
                            "data.csv",
                            b"Code\n0007",
                            crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
                            ',',
                            &std::sync::atomic::AtomicBool::new(false),
                        )
                        .unwrap();
                    app.chat.conversations[0].attachments = std::sync::Arc::new(vec![attachment]);
                }
            }
            let before = app.doc.clone();
            let history_len = app.history.undo.len();
            assert!(!app.can_retry_chat(), "change {change}");
            app.retry_chat(&ctx);
            assert!(app.chat.job.is_none());
            assert_eq!(app.doc, before);
            assert_eq!(app.history.undo.len(), history_len);
        }
    }

    #[test]
    #[cfg(unix)]
    fn dedicated_cli_adapters_exchange_actual_host_receipts_with_protocol_fixtures() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        use std::os::unix::fs::PermissionsExt;
        for kind in [ConnectionKind::CodexCli, ConnectionKind::ClaudeCli] {
            let (mut app, ctx, id) = fixture();
            let temp = tempfile::tempdir().unwrap();
            let executable = temp.path().join("fixture-cli");
            let args_path = temp.path().join("arguments.txt");
            let wrap = |reply: serde_json::Value| {
                if kind == ConnectionKind::ClaudeCli {
                    serde_json::json!({"type":"result","is_error":false,"structured_output":reply})
                        .to_string()
                } else {
                    reply.to_string()
                }
            };
            let first = wrap(
                serde_json::json!({"message":"Move through dedicated adapter", "actions":[{"kind":"translate","object_ids":[id],"delta_mm":[10,0]}],"read":null}),
            );
            let final_reply = wrap(
                serde_json::json!({"message":"Actual host result received", "actions":[],"read":null}),
            );
            let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
            let script = format!(
                r#"#!/bin/sh
printf '%s\n' "$@" > {}
input=$(cat)
case "$input" in *'Host execution receipt:'*) printf '%s' {} ;; *) printf '%s' {} ;; esac
"#,
                quote(args_path.to_str().unwrap()),
                quote(&final_reply),
                quote(&first)
            );
            std::fs::write(&executable, script).unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
            let connection = &mut app.preferences.assistant.chat.connections[0];
            connection.kind = kind;
            connection.executable = executable.to_string_lossy().into_owned();
            connection.arguments.clear();
            connection.model = "fixture-model".into();
            let before = app.doc.clone();
            app.send_chat(&ctx);
            wait(&mut app, &ctx);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            assert_eq!(app.doc.objects[0].bounds().x0, 20.);
            assert_eq!(app.history.undo.len(), 1);
            assert_eq!(
                app.chat.conversations[0].messages.last().unwrap().text,
                "Actual host result received"
            );
            let args = std::fs::read_to_string(&args_path).unwrap();
            assert!(args.contains("--model\nfixture-model"));
            if kind == ConnectionKind::CodexCli {
                assert!(args.contains("--skip-git-repo-check"));
                assert!(!args.contains("--output-schema"));
            } else {
                assert!(args.contains("--strict-mcp-config"));
                assert!(args.contains("--tools\n\n"));
            }
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    #[cfg(unix)]
    fn two_step_chat_uses_actual_receipts_and_one_undo_per_batch() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = two_step_fixture();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        let object = app.doc.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!([object.bounds().x0, object.bounds().y0], [20., 25.]);
        assert_eq!(app.history.undo.len(), 2);
        assert_eq!(
            app.chat.conversations[0]
                .messages
                .iter()
                .filter(|m| m.role == ChatRole::Result)
                .count(),
            2
        );
        app.undo_action();
        let object = app.doc.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!([object.bounds().x0, object.bounds().y0], [20., 20.]);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    #[cfg(unix)]
    fn native_node_draft_blocks_chat_start_and_late_adoption_without_losing_the_draft() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for late in [false, true] {
            let (mut app, ctx, _) = fixture();
            let before = app.doc.clone();
            if late {
                app.send_chat(&ctx);
            }
            app.open_node_editor();
            assert!(app.node_editor.is_some());
            if late {
                wait(&mut app, &ctx);
            } else {
                app.send_chat(&ctx);
            }
            assert!(app.chat.job.is_none());
            assert!(app.chat.error.is_some());
            assert!(app.node_editor.is_some());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            if late {
                assert!(app.has_chat_retry());
                assert!(!app.can_continue_chat());
                app.node_editor = None;
                assert!(app.can_continue_chat());
                app.continue_chat(&ctx);
                wait(&mut app, &ctx);
                assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
                assert_eq!(app.history.undo.len(), 1);
                app.undo_action();
                assert_eq!(app.doc, before);
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn factual_reply_is_discarded_after_the_document_changes() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        *app.preferences.assistant.chat.connections[0]
            .arguments
            .last_mut()
            .unwrap() =
            serde_json::json!({"message":"There is one rectangle", "actions":[],"read":null})
                .to_string();
        app.send_chat(&ctx);
        app.doc
            .add("Newer artwork", Geometry::Ellipse, [5., 5.], [8., 8.]);
        app.changed();
        let current = app.doc.clone();
        wait(&mut app, &ctx);
        assert_eq!(
            app.chat.error.as_deref(),
            Some(text(&ctx, "chat.stale").as_str())
        );
        assert_eq!(app.doc, current);
        assert_eq!(app.chat.conversations[0].messages.len(), 1);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn repeated_action_batch_is_not_applied_twice() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        app.preferences.assistant.chat.connections[0].arguments[1] =
            "cat >/dev/null; printf '%s' \"$1\"".into();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.as_deref().unwrap().contains("repeated"));
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(
            app.doc
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap()
                .bounds()
                .x0,
            20.
        );
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    #[cfg(unix)]
    fn cancellation_or_operator_edit_between_steps_preserves_committed_work() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for cancel in [true, false] {
            let (mut app, ctx, _) = two_step_fixture();
            app.send_chat(&ctx);
            let started = Instant::now();
            while app.history.undo.is_empty() {
                app.poll_chat(&ctx);
                assert!(started.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(app.chat.job.is_some());
            if cancel {
                app.chat
                    .job
                    .as_ref()
                    .unwrap()
                    .cancel
                    .store(true, Ordering::Release);
            } else {
                let before = app.doc.clone();
                app.doc.objects[0].name = "Operator change between steps".into();
                app.history.record(before, &app.doc);
                app.changed();
            }
            let expected = app.doc.clone();
            wait(&mut app, &ctx);
            assert!(app.chat.error.is_some());
            assert_eq!(app.doc, expected);
            assert_eq!(app.history.undo.len(), if cancel { 1 } else { 2 });
        }
    }

    #[test]
    #[cfg(unix)]
    fn native_tool_handoff_reveals_commands_without_losing_chat_or_artwork() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, _, _) = fixture();
        let before = app.doc.clone();
        let draft = app.chat.conversations[0].draft.clone();
        app.chat.conversations[0].messages.push(ChatMessage {
            role: ChatRole::Assistant,
            text: "Retained conversation".into(),
        });
        let messages = app.chat.conversations[0].messages.clone();
        for transition in 0..3 {
            app.chat.visible = true;
            match transition {
                0 => app.activate_tool(super::super::Tool::Rectangle),
                1 => app.open_measure(),
                _ => app.begin_content_placement(
                    super::super::content_placement::ContentPlacementKind::Text,
                ),
            }
            assert!(!app.chat.visible);
            match transition {
                0 => assert_eq!(app.tool, super::super::Tool::Rectangle),
                1 => assert!(app.measure_editor.is_some()),
                _ => assert!(app.content_placement.is_some()),
            }
            assert_eq!(app.chat.conversations[0].draft, draft);
            assert_eq!(app.chat.conversations[0].messages, messages);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    #[cfg(unix)]
    fn busy_composer_keeps_backspace_in_the_draft_and_preserves_artwork() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        app.chat.visible = true;
        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200., 800.),
            )),
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(raw(), |ctx| app.chat_sidebar(ctx));
        let id: egui::Id =
            ctx.data(|data| data.get_temp(egui::Id::new("chat-input-test-id")).unwrap());
        ctx.memory_mut(|memory| memory.request_focus(id));
        let _ = ctx.run(raw(), |ctx| app.chat_sidebar(ctx));
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(id));
        let mut typing = raw();
        typing
            .events
            .push(egui::Event::Text("Draft belongs here".into()));
        let _ = ctx.run(typing, |ctx| app.chat_sidebar(ctx));
        assert_eq!(app.chat.conversations[0].scope, app.chat_scope());
        let before = app.doc.clone();
        app.send_chat(&ctx);
        app.chat.conversations[0].draft = "next draft".into();
        let _ = ctx.run(raw(), |ctx| {
            app.shortcuts(ctx);
            app.chat_sidebar(ctx);
        });
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(id));
        let mut input = raw();
        input.events.push(egui::Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(input, |ctx| {
            app.shortcuts(ctx);
            app.chat_sidebar(ctx);
        });
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(id));
    }

    #[test]
    #[cfg(unix)]
    fn prepared_deletion_requires_current_authority_and_can_cancel() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for mode in ["cancel", "approve", "stale", "reset"] {
            let (mut app, ctx, id) = fixture();
            let before = app.doc.clone();
            *app.preferences.assistant.chat.connections[0]
                .arguments
                .last_mut()
                .unwrap() = serde_json::json!({
                "message":"Moved 4 mm", "actions":[{"kind":"delete","object_ids":[id]}], "read":null
            })
            .to_string();
            app.send_chat(&ctx);
            hold_publication(&mut app);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            assert!(app.chat.pending_deletion.is_some());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            match mode {
                "reset" => app.chat.reset_document(),
                "stale" => {
                    app.changed();
                    resolve_held_publication(&mut app, &ctx, true);
                }
                "approve" => resolve_held_publication(&mut app, &ctx, true),
                _ => resolve_held_publication(&mut app, &ctx, false),
            }
            assert!(app.chat.pending_deletion.is_none());
            if mode == "approve" {
                assert!(app.doc.objects.is_empty());
                assert_eq!(app.history.undo.len(), 1);
                app.undo_action();
            } else {
                assert!(app.history.undo.is_empty());
            }
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    #[cfg(unix)]
    fn prepared_deletion_retains_all_identities_beyond_twenty_targets() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        for n in 0..50 {
            app.doc.add(
                &format!("Review target {n}"),
                Geometry::Rectangle,
                [1., 2.],
                [3., 4.],
            );
        }
        let ids: Vec<_> = app.doc.objects.iter().map(|o| o.id).collect();
        let before = app.doc.clone();
        *app.preferences.assistant.chat.connections[0].arguments.last_mut().unwrap() = serde_json::json!({"message":"Delete proposed", "actions":[{"kind":"delete","object_ids":ids}],"read":null}).to_string();
        app.send_chat(&ctx);
        hold_publication(&mut app);
        let pending = &app.chat.pending_deletion.as_ref().unwrap().1;
        assert_eq!(pending.removals.len(), 51);
        assert_eq!(
            pending.removals.iter().map(|o| o.id).collect::<Vec<_>>(),
            ids
        );
        assert_eq!(app.doc, before);
        resolve_held_publication(&mut app, &ctx, false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn native_nesting_chat_prepares_then_auto_publishes_or_cancels() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for approve in [false, true] {
            let (mut app, ctx, id) = fixture();
            let before = app.doc.clone();
            let settings = crate::assistant::application::NestingSettings {
                duration: crate::assistant::application::SearchDuration::Custom,
                custom_seconds: 1.,
                ..Default::default()
            };
            let read=serde_json::json!({"message":"Reading native nesting settings","actions":[],"operations":[],"read":{"family":"nesting","query":"settings","target":null,"offset":0,"limit":100}}).to_string();
            let nest=serde_json::json!({"message":"Native nesting proposal","actions":[],"read":null,"operations":[{"kind":"nest_artwork","objects":[id],"settings":settings}]}).to_string();
            app.preferences.assistant.chat.connections[0].arguments=vec!["-c".into(),
                "input=$(cat); case \"$input\" in *'Host execution receipt:'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}' ;; *'Host scene result:'*) printf '%s' \"$2\" ;; *) printf '%s' \"$1\" ;; esac".into(),
                "fixture".into(),read,nest];
            app.chat.conversations[0].draft="Nest the selected artwork as a copy on a new Page; search one second; preserve original".into();
            app.send_chat(&ctx);
            hold_publication(&mut app);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            let pending = &app
                .chat
                .pending_deletion
                .as_ref()
                .expect("Nesting prepared metadata missing")
                .1;
            assert!(pending.reply.requires_review());
            assert!(!pending.prepared.as_ref().unwrap().notices().is_empty());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            resolve_held_publication(&mut app, &ctx, approve);
            wait(&mut app, &ctx);
            if approve {
                assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
                assert_eq!(app.doc.objects.len(), 2);
                assert_eq!(
                    app.doc.objects.iter().find(|object| object.id == id),
                    before.objects.iter().find(|object| object.id == id)
                );
                assert_eq!(app.history.undo.len(), 1);
                let after = app.doc.clone();
                app.history.undo(&mut app.doc);
                assert_eq!(app.doc, before);
                app.history.redo(&mut app.doc);
                assert_eq!(app.doc, after);
                assert!(app.chat.conversations[0]
                    .messages
                    .iter()
                    .any(|entry| entry.role == ChatRole::Result
                        && entry.text.contains("Verified nesting")));
            } else {
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn native_box_chat_prepares_then_auto_publishes_one_transaction_or_cancels() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for approve in [false, true] {
            let (mut app, ctx, _) = fixture();
            let before = app.doc.clone();
            let mut definition = crate::commands::boxes::default_definition();
            definition.width = 80.;
            definition.depth = 60.;
            definition.height = 35.;
            definition.compartments = false;
            definition.columns = 1;
            definition.rows = 1;
            definition.divider_height = 25.;
            let read=serde_json::json!({"message":"Reading native defaults","actions":[],"operations":[],"read":{"family":"boxes","query":"new","target":null,"offset":0,"limit":100}}).to_string();
            let generate=serde_json::json!({"message":"Native box proposal","actions":[],"read":null,"operations":[{"kind":"generate_box","definition_json":serde_json::to_string(&definition).unwrap(),"family_id":null,"family_version":null,"group_panels":true,"create_reference_sheet":false,"refresh_copies":false}]}).to_string();
            app.preferences.assistant.chat.connections[0].arguments=vec!["-c".into(),
                "input=$(cat); case \"$input\" in *'Host execution receipt:'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}' ;; *'Host scene result:'*) printf '%s' \"$2\" ;; *) printf '%s' \"$1\" ;; esac".into(),
                "fixture".into(),read,generate];
            app.chat.conversations[0].draft =
                "Create an internal80x60x35mm box,3mm material, no compartments".into();
            app.send_chat(&ctx);
            hold_publication(&mut app);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            let pending = &app
                .chat
                .pending_deletion
                .as_ref()
                .expect("Box generation prepared metadata missing")
                .1;
            assert!(pending
                .review_items
                .iter()
                .any(|item| item.kind_key == "chat.entity.box"));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            resolve_held_publication(&mut app, &ctx, approve);
            wait(&mut app, &ctx);
            if approve {
                assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
                assert_eq!(app.doc.box_families[0].definition, definition);
                assert_eq!(app.history.undo.len(), 1);
                let applied = app.doc.clone();
                app.history.undo(&mut app.doc);
                assert_eq!(app.doc, before);
                app.history.redo(&mut app.doc);
                assert_eq!(app.doc, applied);
            } else {
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn native_notices_survive_automatic_publication_and_cancelled_preparation() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for approve in [false, true] {
            let (mut app, ctx, _) = fixture();
            let before = app.doc.clone();
            app.send_chat(&ctx);
            let start = Instant::now();
            let result = loop {
                assert!(start.elapsed() < Duration::from_secs(10));
                if let Some(result) = app.chat.job.as_ref().unwrap().poll() {
                    break result;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let mut outcome = result.unwrap();
            assert!(!outcome.reply.requires_review());
            let Some(PreparedDirect::Document { notices, .. }) = &mut outcome.prepared else {
                panic!("Missing proposal")
            };
            let message = "Native preparation diagnostic: maximum error 0.000000123456789 mm";
            notices.push(crate::assistant::application::ApplicationNotice {
                code: "native.precision".into(),
                message: message.into(),
            });
            let job = app.chat.job.take().unwrap();
            app.chat.pending_deletion = Some((job, outcome));
            assert!(app.chat.pending_deletion.is_some());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert_eq!(
                app.chat
                    .pending_deletion
                    .as_ref()
                    .unwrap()
                    .1
                    .prepared
                    .as_ref()
                    .unwrap()
                    .notices()[0]
                    .message,
                message
            );
            resolve_held_publication(&mut app, &ctx, approve);
            wait(&mut app, &ctx);
            if approve {
                assert_eq!(
                    [
                        app.doc.objects[0].bounds().x0,
                        app.doc.objects[0].bounds().y0
                    ],
                    [20., 20.]
                );
                assert_eq!(app.history.undo.len(), 1);
                assert!(app.chat.conversations[0]
                    .messages
                    .iter()
                    .any(|entry| entry.role == ChatRole::Result && entry.text.contains(message)));
                app.history.undo(&mut app.doc);
                assert_eq!(app.doc, before);
            } else {
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn prepared_translation_that_loses_an_identity_is_refused() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        let started = Instant::now();
        let result = loop {
            assert!(started.elapsed() < Duration::from_secs(10));
            if let Some(result) = app.chat.job.as_ref().unwrap().poll() {
                break result;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut outcome = result.unwrap();
        let Some(PreparedDirect::Document { document, .. }) = &mut outcome.prepared else {
            panic!("Missing prepared document")
        };
        document.objects.clear();
        let job = app.chat.job.take().unwrap();
        app.adopt_chat_result(&ctx, job, Ok(outcome), false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.chat.error.as_deref(),
            Some(text(&ctx, "chat.identity_loss").as_str())
        );
    }

    #[test]
    #[cfg(unix)]
    fn delayed_host_publication_ignores_legacy_timeout() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        app.preferences.assistant.chat.connections[0].timeout_seconds = 1;
        app.send_chat(&ctx);
        std::thread::sleep(Duration::from_millis(1100));
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_ne!(app.doc, before);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    #[cfg(unix)]
    fn no_op_receipt_cannot_undo_existing_operator_work() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        let before = app.doc.clone();
        app.doc.objects[0].name = "Operator edit".into();
        app.history.record(before, &app.doc);
        app.changed();
        let before_chat = app.doc.clone();
        let reply = serde_json::json!({"message":"Already in place", "actions":[{"kind":"translate","object_ids":[id],"delta_mm":[0,0]}],"read":null}).to_string();
        *app.preferences.assistant.chat.connections[0]
            .arguments
            .last_mut()
            .unwrap() = reply;
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(app.doc, before_chat);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.chat.conversations[0].undo_receipt.is_none());
        let receipt = app.chat.conversations[0]
            .messages
            .iter()
            .rposition(|m| m.role == ChatRole::Result)
            .unwrap();
        assert_eq!(
            app.chat.conversations[0].messages[receipt].role,
            ChatRole::Result
        );
        assert!(!app.can_undo_chat_receipt(receipt));
    }

    #[test]
    #[cfg(unix)]
    fn historical_chat_receipt_cannot_undo_later_operator_work() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        let receipt = app.chat.conversations[0]
            .messages
            .iter()
            .rposition(|m| m.role == ChatRole::Result)
            .unwrap();
        assert!(app.can_undo_chat_receipt(receipt));
        let before = app.doc.clone();
        app.doc.objects[0].name = "Operator edit".into();
        app.history.record(before, &app.doc);
        app.changed();
        assert!(!app.can_undo_chat_receipt(receipt));
        app.undo_action();
        assert!(!app.can_undo_chat_receipt(receipt));
        app.chat.conversations[0].undo_receipt = None;
        assert!(!app.can_undo_chat_receipt(receipt));
    }

    #[test]
    #[cfg(unix)]
    fn stale_or_cancelled_chat_cannot_publish_a_prepared_document() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for change in 0..3 {
            let (mut app, ctx, _) = fixture();
            app.send_chat(&ctx);
            if change == 1 {
                app.chat
                    .job
                    .as_ref()
                    .unwrap()
                    .cancel
                    .store(true, Ordering::Release);
            } else if change == 0 {
                app.revision += 1;
            } else {
                let attachment = crate::assistant::dataset_attachment::DatasetAttachment::admit(
                    "changed.csv",
                    b"Code\n0007",
                    crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
                    ',',
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .unwrap();
                app.chat.conversations[0].attachments = std::sync::Arc::new(vec![attachment]);
            }
            let before = app.doc.clone();
            wait(&mut app, &ctx);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.chat.error.is_some());
        }
    }
    #[test]
    #[cfg(unix)]
    fn changing_document_or_profile_revokes_chat_result() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for document in [false, true] {
            let (mut app, ctx, _) = fixture();
            app.send_chat(&ctx);
            if document {
                app.chat.reset_document();
            } else {
                app.preferences.assistant.chat.connections[0].name = "Changed".into();
            }
            let before = app.doc.clone();
            wait(&mut app, &ctx);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    #[ignore = "Explicit real Codex inference qualification using synthetic artwork"]
    #[cfg(unix)]
    fn real_codex_duplicate_selection_and_exact_undo() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let connection = ChatConnection::codex();
        app.preferences.assistant.chat.connections = vec![connection.clone()];
        app.chat.connection_id = connection.id;
        app.chat.conversations[0].draft = "Duplicate the selected object exactly once with offset [10,0] mm relative to the original. Do not move or delete the original. Return the single duplicate action now.".into();
        let before = app.doc.clone();
        app.send_chat(&ctx);
        let start = Instant::now();
        while app.chat.job.is_some() {
            app.poll_chat(&ctx);
            assert!(start.elapsed() < Duration::from_secs(190));
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(app.doc.objects.len(), before.objects.len() + 1);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn chat_controls_fit_supported_sidebar_widths_with_selection_and_both_languages() {
        for width in [220., 320., 370., 480.] {
            for language in [
                crate::preferences::LanguagePreference::English,
                crate::preferences::LanguagePreference::Italian,
            ] {
                for selected in [false, true] {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    let mut app = Studio::initialize(&ctx, false, None);
                    app.preferences.display.language = language;
                    app.preferences.panels.right_panel_width = width;
                    super::super::ui::apply_ui_preferences(&ctx, &app.preferences);
                    if selected {
                        let id = app.doc.add(
                            "Selected fixture",
                            Geometry::Rectangle,
                            [10., 20.],
                            [30., 40.],
                        );
                        app.select_single(Some(id));
                    }
                    for _ in 0..3 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(1710., 1017.),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                app.chat_sidebar(ctx);
                                egui::CentralPanel::default().show(ctx, |_| {});
                            },
                        );
                    }
                    let rect = |id| ctx.data_mut(|d| d.get_temp::<egui::Rect>(id)).unwrap();
                    let composer = rect(egui::Id::new("chat-composer-test-rect"));
                    let connector = rect(egui::Id::new("chat-connector-control-rect"));
                    assert!(connector.width() <= 32., "{width}: {connector:?}");
                    let model = rect(egui::Id::new("chat-model-control-rect"));
                    let send = rect(egui::Id::new(("chat-action-rect", "chat-submit")));
                    let settings = rect(egui::Id::new("chat-header-settings-rect"));
                    assert!(
                        connector.right() <= model.left(),
                        "{width}: {connector:?} {model:?}"
                    );
                    assert!(
                        composer.contains_rect(connector)
                            && composer.contains_rect(model)
                            && composer.contains_rect(send),
                        "{width}: {composer:?} {connector:?} {model:?} {send:?}"
                    );
                    if width >= 324. {
                        assert!(
                            model.right() <= send.left() - 65.,
                            "{width}: {model:?} {send:?}"
                        );
                    }
                    assert!(composer.bottom() <= 1017., "{width}: {composer:?}");
                    assert!(settings.top() < composer.top() && settings.right() <= 1710.);
                }
            }
        }
    }

    #[test]
    fn composer_is_compact_with_one_control_line_710() {
        for width in [220., 260., 300., 320., 370., 480.] {
            for language in [
                crate::preferences::LanguagePreference::English,
                crate::preferences::LanguagePreference::Italian,
            ] {
                let mut heights = Vec::new();
                for selected in [false, true] {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    let mut app = Studio::initialize(&ctx, false, None);
                    app.preferences.display.language = language;
                    app.preferences.panels.right_panel_width = width;
                    super::super::ui::apply_ui_preferences(&ctx, &app.preferences);
                    if selected {
                        let id = app.doc.add(
                            "Selected fixture",
                            Geometry::Rectangle,
                            [10., 20.],
                            [30., 40.],
                        );
                        app.select_single(Some(id));
                    }
                    let mut model_widths = Vec::new();
                    for model in ["m1", "a-very-long-model-identifier-that-cannot-fit-the-row"] {
                        app.chat.conversations[0].model = model.into();
                        for _ in 0..3 {
                            let _ = ctx.run(
                                egui::RawInput {
                                    screen_rect: Some(egui::Rect::from_min_size(
                                        egui::Pos2::ZERO,
                                        egui::vec2(1710., 1017.),
                                    )),
                                    ..Default::default()
                                },
                                |ctx| {
                                    app.chat_sidebar(ctx);
                                    egui::CentralPanel::default().show(ctx, |_| {});
                                },
                            );
                        }
                        let found = |id| ctx.data_mut(|d| d.get_temp::<egui::Rect>(id));
                        let rect = |id| found(id).unwrap();
                        let action =
                            |key: &'static str| found(egui::Id::new(("chat-action-rect", key)));
                        let composer = rect(egui::Id::new("chat-composer-test-rect"));
                        let connector = rect(egui::Id::new("chat-connector-control-rect"));
                        let icon = rect(egui::Id::new("chat-connector-icon-rect"));
                        let control = rect(egui::Id::new("chat-model-control-rect"));
                        let text_left = ctx
                            .data_mut(|d| d.get_temp::<f32>(egui::Id::new("chat-input-text-left")))
                            .unwrap();
                        let case = format!("{width} {selected} {model}: {composer:?}");
                        // Below this panel width the selectors take a row of their own.
                        let stacked = width < 272.;
                        heights.push(composer.height());
                        let limit = if stacked { 94. } else { 66. };
                        assert!(composer.height() <= limit, "{case}");
                        assert!((1017. - composer.bottom() - 6.).abs() <= 1., "{case}");
                        assert!(
                            (icon.left() - text_left).abs() <= 1.5,
                            "{case}: {icon:?} {text_left}"
                        );
                        let mut actions = vec!["chat-attach", "chat-microphone", "chat-submit"];
                        if selected {
                            actions.insert(0, "select-all");
                        }
                        let actions: Vec<_> = actions
                            .into_iter()
                            .map(|key| action(key).unwrap())
                            .collect();
                        let line = actions[0].center().y;
                        for rect in &actions {
                            assert_eq!(rect.size(), egui::vec2(24., 24.), "{case}");
                            assert!((rect.center().y - line).abs() <= 0.5, "{case}: {rect:?}");
                            assert!(composer.contains_rect(*rect), "{case}: {rect:?}");
                        }
                        for pair in actions.windows(2) {
                            assert!(pair[0].right() <= pair[1].left(), "{case}: {pair:?}");
                        }
                        for rect in [connector, control] {
                            assert!((rect.height() - 24.).abs() <= 0.5, "{case}: {rect:?}");
                            assert!(composer.contains_rect(rect), "{case}: {rect:?}");
                            if !stacked {
                                assert!((rect.center().y - line).abs() <= 0.5, "{case}: {rect:?}");
                                assert!(rect.right() <= actions[0].left(), "{case}: {rect:?}");
                            }
                        }
                        assert!(control.width() <= 220.5, "{case}: {control:?}");
                        model_widths.push(control.width());
                    }
                    // The selector follows its text instead of filling the row.
                    assert!(model_widths[0] < 110., "{width}: {model_widths:?}");
                }
                // Selecting artwork never makes the composer jump.
                assert!(
                    heights.iter().all(|height| *height == heights[0]),
                    "{width}: {heights:?}"
                );
            }
        }
    }

    #[test]
    fn reference_chat_keeps_composer_below_the_expanding_conversation() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for language in [
            crate::preferences::LanguagePreference::English,
            crate::preferences::LanguagePreference::Italian,
        ] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences.display.language = language;
            app.chat.visible = true;
            for count in [0, 20] {
                app.chat.conversations[0].messages = (0..count)
                    .map(|i| ChatMessage {
                        role: if i % 2 == 0 {
                            ChatRole::User
                        } else {
                            ChatRole::Assistant
                        },
                        text: format!(
                            "Synthetic message {i} with wrapping text for the conversation area."
                        ),
                    })
                    .collect();
                app.chat.conversations[0].attachments = std::sync::Arc::new(
                    (0..count.min(8))
                        .map(|index| {
                            crate::assistant::dataset_attachment::DatasetAttachment::admit(
                                &format!("synthetic-{index}.csv"),
                                b"Code\n0007",
                                crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
                                ',',
                                &std::sync::atomic::AtomicBool::new(false),
                            )
                            .unwrap()
                        })
                        .collect(),
                );
                app.chat.conversations[0].images = std::sync::Arc::new(
                    (0..count.min(5))
                        .map(|_| crate::assistant::image_attachment::fixture())
                        .collect(),
                );
                app.chat.conversations[0].draft =
                    "Long draft with accented quantities: più di 4 mm.\n".repeat(count * 10);
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            app.chat_sidebar(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                let body = ctx
                    .data_mut(|d| d.get_temp::<egui::Rect>(egui::Id::new("chat-body-test-rect")))
                    .unwrap();
                let composer = ctx
                    .data_mut(|d| {
                        d.get_temp::<egui::Rect>(egui::Id::new("chat-composer-test-rect"))
                    })
                    .unwrap();
                assert!(body.bottom() <= composer.top(), "{body:?} {composer:?}");
                assert!(composer.bottom() <= 1017., "{composer:?}");
                assert!(
                    composer.bottom() > 970.,
                    "Composer must remain at the bottom: {composer:?}"
                );
            }
        }
    }
    #[test]
    #[cfg(unix)]
    fn material_chat_prepares_then_auto_publishes_or_refuses_changed_catalog() {
        use crate::assistant::application::material_tests::{catalog, operation};
        for (approve, stale) in [(false, false), (true, false), (true, true)] {
            let (mut app, ctx, _) = fixture();
            let catalog = catalog();
            app.materials_store.catalog = catalog.clone();
            let recipe = &catalog.libraries()[0].recipes()[0];
            let edit = crate::commands::materials::Edit::Apply {
                library_id: catalog.libraries()[0].id.clone(),
                recipe_id: recipe.id.clone(),
                link: true,
            };
            let operation = operation(&app.doc, &catalog, edit);
            let before = app.doc.clone();
            let read=serde_json::json!({"message":"Reading materials","actions":[],"operations":[],"read":{"family":"materials","query":"","target":null,"offset":0,"limit":100}}).to_string();
            let apply=serde_json::json!({"message":"Link the inspected material family","actions":[],"read":null,"operations":[operation]}).to_string();
            app.preferences.assistant.chat.connections[0].arguments=vec!["-c".into(),
                "input=$(cat); case \"$input\" in *'Host execution receipt:'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}' ;; *'Host scene result:'*) printf '%s' \"$2\" ;; *) printf '%s' \"$1\" ;; esac".into(),
                "fixture".into(),read,apply];
            app.chat.conversations[0].draft =
                "Use the stored material recipe, preserve artwork".into();
            app.send_chat(&ctx);
            hold_publication(&mut app);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            let pending = &app
                .chat
                .pending_deletion
                .as_ref()
                .expect("Material edit prepared metadata missing")
                .1;
            assert!(pending.reply.requires_review());
            assert!(pending
                .review_items
                .iter()
                .any(|item| item.kind_key == "chat.entity.layer"));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            if stale {
                app.materials_store.catalog = crate::materials::MaterialLibraries::default();
            }
            resolve_held_publication(&mut app, &ctx, approve);
            wait(&mut app, &ctx);
            if approve && !stale {
                assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
                assert_eq!(app.doc.objects, before.objects);
                assert_eq!(app.history.undo.len(), 1);
                assert!(app.doc.layers[0].material_links.vector.is_some());
                let after = app.doc.clone();
                app.history.undo(&mut app.doc);
                assert_eq!(app.doc, before);
                app.history.redo(&mut app.doc);
                assert_eq!(app.doc, after);
            } else {
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
                if stale {
                    assert!(app.chat.error.is_some());
                }
            }
        }
    }
    #[test]
    #[cfg(unix)]
    fn preparation_chat_uses_native_snapshot_acknowledges_retained_plan_and_keeps_document_history()
    {
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        let revision = app.revision;
        let snapshot = app.capture_chat_preparation();
        let input_key = snapshot.context.as_ref().unwrap().key.fingerprint();
        let read=serde_json::json!({"message":"Read preparation inputs","actions":[],"operations":[],"read":{"family":"preparation","query":"inputs","target":null,"offset":0,"limit":100}}).to_string();
        let prepare=serde_json::json!({"message":"Prepare current native inputs","actions":[],"read":null,"operations":[{"kind":"processing","request":{"kind":"prepare","input_key":input_key,"open_preview":false}}]}).to_string();
        app.preferences.assistant.chat.connections[0].arguments=vec!["-c".into(),
            r#"input=$(cat); case "$input" in *'"kind":"show_preview"'*) printf '%s' '{"message":"Native plan acknowledged","actions":[],"read":null}' ;; *'Host execution receipt:'*) identity=$(printf '%s' "$input" | sed -n 's/.*"plan_id":"\([a-f0-9]\{64\}\)".*/\1/p'); [ -n "$identity" ] || exit 2; printf '{"message":"Show accepted native plan","actions":[],"read":null,"operations":[{"kind":"processing","request":{"kind":"show_preview","plan_id":"%s"}}]}' "$identity" ;; *'Host scene result:'*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac"#.into(),
            "fixture".into(),read,prepare];
        app.chat.conversations[0].draft =
            "Prepare the current native processing plan; do not save or operate a machine".into();
        // Preserve an existing document Undo receipt across non-document workflow receipts.
        app.chat.conversations[0].undo_receipt = Some((0, revision));
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert!(app.chat.pending_deletion.is_none());
        assert!(app.daily_preview_current());
        assert!(app.preview.as_ref().unwrap().plan.count > 0);
        assert!(app.preview_open);
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.chat.conversations[0].undo_receipt, Some((0, revision)));
        assert!(app.chat.conversations[0]
            .messages
            .iter()
            .any(|entry| entry.role == ChatRole::Result
                && entry.text.contains("Processing plan ready")));
    }
    #[test]
    #[cfg(unix)]
    fn explicit_export_chat_reviews_destination_and_acknowledges_only_actual_publication() {
        for (approve, appeared, review_first) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let (mut app, ctx, _) = fixture();
            let snapshot = app.capture_chat_preparation();
            let request = crate::commands::preparation::Request::Prepare {
                input_key: snapshot.context.as_ref().unwrap().key.fingerprint().into(),
                open_preview: false,
            };
            let prepared = snapshot
                .prepare(
                    &app.doc,
                    "setup".into(),
                    request,
                    &std::sync::Arc::new(AtomicBool::new(false)),
                    None,
                )
                .unwrap();
            app.adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
                .unwrap();
            let before = app.doc.clone();
            let bound = app
                .preview
                .as_ref()
                .unwrap()
                .bound
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .clone();
            let plan_id = app.preview.as_ref().unwrap().plan.id.clone();
            let root = std::env::temp_dir().join(format!(
                "sparkline-export-chat-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let path = root.join("output.gcode");
            let read=serde_json::json!({"message":"Inspect plan","actions":[],"read":{"family":"preparation","query":"plan","target":null,"offset":0,"limit":100}}).to_string();
            let export=serde_json::json!({"message":"Export the current program","actions":[],"read":null,"operations":[{"kind":"processing","request":{"kind":"export","plan_id":plan_id,"path":path,"overwrite":false}}]}).to_string();
            let read = if review_first {
                serde_json::json!({"message":"Review the retained export","actions":[],"read":null,"operations":[{"kind":"processing","request":{"kind":"review_export","plan_id":plan_id}}]}).to_string()
            } else {
                read
            };
            app.preferences.assistant.chat.connections[0].arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'Host execution receipt:'*) case "$input" in *'"exported_file":{'*) printf '%s' '{"message":"Actual exported file acknowledged","actions":[],"read":null}' ;; *'"kind":"review_export"'*) printf '%s' "$2" ;; *) exit 3 ;; esac ;; *'Host scene result:'*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac"#.into(),"fixture".into(),read,export];
            app.chat.conversations[0].draft = format!(
                "Export the current native program to {}. Do not replace another file.",
                path.display()
            );
            app.send_chat(&ctx);
            wait(&mut app, &ctx);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            let pending = &app
                .chat
                .pending_deletion
                .as_ref()
                .expect("Export must require destination review")
                .1;
            assert!(pending.reply.requires_review());
            let summary = pending
                .preparation
                .as_ref()
                .unwrap()
                .export_summary()
                .unwrap();
            assert_eq!(summary.path, path);
            assert!(!summary.replacement);
            assert_eq!(summary.bytes, bound.bytes.len() as u64);
            assert!(!path.exists());
            if appeared {
                std::fs::write(&path, b"concurrent file").unwrap();
            }
            app.resolve_chat_deletion(&ctx, approve);
            wait(&mut app, &ctx);
            if approve && !appeared {
                assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
                assert_eq!(std::fs::read(&path).unwrap(), *bound.bytes);
                assert!(app.chat.conversations[0]
                    .messages
                    .iter()
                    .any(|message| message.role == ChatRole::Result
                        && message.text.contains("G-code exported")));
            } else if appeared {
                assert_eq!(std::fs::read(&path).unwrap(), b"concurrent file");
                assert!(app.chat.error.is_some());
            } else {
                assert!(!path.exists());
                assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
            }
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            std::fs::remove_dir_all(root).unwrap();
        }
    }
    #[test]
    #[cfg(unix)]
    fn export_handoff_preserves_manual_foreign_or_other_busy_reviews_and_never_publishes() {
        let (mut app, ctx, _) = fixture();
        let snapshot = app.capture_chat_preparation();
        let request = crate::commands::preparation::Request::Prepare {
            input_key: snapshot.context.as_ref().unwrap().key.fingerprint().into(),
            open_preview: false,
        };
        let prepared = snapshot
            .prepare(
                &app.doc,
                "setup".into(),
                request,
                &std::sync::Arc::new(AtomicBool::new(false)),
                None,
            )
            .unwrap();
        app.adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
            .unwrap();
        let root = std::env::temp_dir().join(format!(
            "sparkline-owned-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let target = root.join("output.gcode");
        let snapshot = app.capture_chat_preparation();
        let request = crate::commands::preparation::Request::Export {
            plan_id: app.preview.as_ref().unwrap().plan.id.clone(),
            path: target.to_str().unwrap().into(),
            overwrite: false,
        };
        let prepared = snapshot
            .prepare(
                &app.doc,
                "export".into(),
                request,
                &std::sync::Arc::new(AtomicBool::new(false)),
                None,
            )
            .unwrap();
        app.export_plan();
        let token = app.export_review.as_ref().unwrap().token.clone();
        let owner = (app.chat.epoch, app.chat.invocation);
        assert!(app
            .handoff_processing_export_review(&prepared, owner.0, owner.1)
            .is_err());
        assert_eq!(app.export_review.as_ref().unwrap().chat_owner, None);
        app.export_review.as_mut().unwrap().chat_owner = Some((owner.0, owner.1.wrapping_add(1)));
        assert!(app
            .handoff_processing_export_review(&prepared, owner.0, owner.1)
            .is_err());
        assert_eq!(app.export_review.as_ref().unwrap().token, token);
        app.export_review.as_mut().unwrap().chat_owner = Some(owner);
        let review = app.export_review.take();
        assert!(app.stage_test_translation(2.));
        app.export_review = review;
        assert!(app
            .handoff_processing_export_review(&prepared, owner.0, owner.1)
            .is_err());
        assert_eq!(app.export_review.as_ref().unwrap().chat_owner, Some(owner));
        assert!(app.cancel_numeric_edit(&ctx));
        app.handoff_processing_export_review(&prepared, owner.0, owner.1)
            .unwrap();
        assert!(app.export_review.is_none());
        assert!(!target.exists());
        drop(prepared);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn short_followup_sends_original_reference_without_recapture_or_current_selection() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        app.preferences.assistant.chat.connections[0].arguments[3] =
            serde_json::json!({"message":"Native rounding is available","actions":[],"read":null})
                .to_string();
        app.chat.conversations[0].draft = "".into();
        app.capture_chat_reference(&ctx, egui::Id::new("followup-reference"), 0);
        app.chat.conversations[0]
            .draft
            .push_str("arrotonda gli angoli3mm, prima dimmi soltanto se è possibile");
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none());
        app.select_single(None);
        app.chat.conversations[0].draft = "procedi".into();
        app.send_chat(&ctx);
        assert_eq!(app.chat.job.as_ref().unwrap().references.len(), 1);
        assert_eq!(
            app.chat.job.as_ref().unwrap().references[0].object_ids,
            vec![id]
        );
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none());
        assert!(app.chat.conversations[0]
            .reference_messages
            .values()
            .all(|refs| refs[0].object_ids == vec![id]));
    }
    #[cfg(unix)]
    fn file_exchange(app: &mut Studio, request: serde_json::Value, prompt: String) {
        let read = serde_json::json!({"message":"Read native file capabilities", "actions":[], "read":{"family":"file_io","query":"","offset":0,"limit":20}}).to_string();
        let operation = serde_json::json!({"message":"Execute the explicit file request", "actions":[],"read":null,"operations":[{"kind":"file_operation","request":request}]}).to_string();
        app.preferences.assistant.chat.connections[0].arguments = vec!["-c".into(),
            r#"input=$(cat); case "$input" in *'Host execution receipt:'*) case "$input" in *'"file_result":{'*) printf '%s' '{"message":"Actual file receipt acknowledged","actions":[],"read":null}' ;; *) exit 12 ;; esac ;; *'Host scene result:'*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac"#.into(),
            "fixture".into(),read,operation];
        app.chat.conversations[app.chat.active].draft = prompt;
    }

    #[test]
    #[cfg(unix)]
    fn file_chat_save_inspect_and_current_save_acknowledge_real_receipts() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Disegno à.spark");
        app.preferences_path = dir.path().join("settings.json");
        let before = app.doc.clone();
        let revision = app.revision;
        app.preferences.assistant.chat.persist_history = true;
        app.preferences.assistant.chat.persist_recovery = true;
        let original_path = dir.path().join("original.spark");
        let original = crate::project_storage::save(
            &before,
            &original_path,
            None,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        app.path = Some(original_path.clone());
        app.project_source = Some(original.source);
        app.chat.conversations[0].scope = app.chat_scope();
        for (kind, prompt, overwrite) in [
            (
                "save_project",
                format!("Save to \"{}\"", path.display()),
                false,
            ),
            (
                "inspect_project",
                "Inspect the current project".into(),
                false,
            ),
            ("save_project", "Save the current project".into(), true),
        ] {
            let mut request = serde_json::json!({"kind":kind,"path":path});
            if kind == "save_project" {
                request["overwrite"] = overwrite.into();
            }
            file_exchange(&mut app, request, prompt);
            app.send_chat(&ctx);
            wait(&mut app, &ctx);
            assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
            assert!(app.chat.conversations[app.chat.active]
                .messages
                .iter()
                .any(|m| m.text == "Actual file receipt acknowledged"));
        }
        let root = app.capture_chat_preferences().file_journal_root().unwrap();
        let state = super::super::chat_file_journal::inspect(
            &root,
            &crate::assistant::recovery::digest(
                &app.doc,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap(),
            0,
            20,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(state["total"], 2);
        assert!(state["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["status"] == "completed_historically"));
        assert_eq!(app.path.as_deref(), Some(path.as_path()));
        assert_eq!(app.doc, before);
        assert_eq!(app.saved, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            crate::project_storage::load(&path, &std::sync::atomic::AtomicBool::new(false))
                .unwrap()
                .document,
            before
        );
    }

    #[test]
    #[cfg(unix)]
    fn file_chat_svg_import_uses_one_transaction_and_exact_undo_redo() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drawing.svg");
        std::fs::write(&path, r#"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="20mm" viewBox="0 0 30 20"><rect x="2" y="3" width="10" height="5"/></svg>"#).unwrap();
        let before = app.doc.clone();
        file_exchange(
            &mut app,
            serde_json::json!({"kind":"import_svg","path":path}),
            format!("Import {}", path.display()),
        );
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        let imported = app.doc.clone();
        assert_eq!(imported.objects.len(), before.objects.len() + 1);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, imported);
        let output = dir.path().join("output.svg");
        file_exchange(
            &mut app,
            serde_json::json!({"kind":"export_svg","path":output,"overwrite":false}),
            format!("Export {}", output.display()),
        );
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert!(output.exists());
        assert_eq!(app.doc, imported);
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn file_chat_open_ends_old_exchange_without_saving_trials() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _) = fixture();
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("settings.json");
        let path = dir.path().join("other.spark");
        let target = crate::document::Document::default();
        let saved = crate::project_storage::save(
            &target,
            &path,
            None,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let epoch = app.chat.epoch;
        let old = app.chat.active;
        file_exchange(
            &mut app,
            serde_json::json!({"kind":"open_project","path":path}),
            format!("Open {}", path.display()),
        );
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(app.doc, saved.document);
        assert_eq!(app.path.as_deref(), Some(path.as_path()));
        assert!(app.chat.epoch > epoch);
        assert!(app.history.undo.is_empty());
        assert!(app.selected_ids().is_empty());
        assert!(app.chat.conversations[old]
            .messages
            .iter()
            .any(|m| m.role == ChatRole::Result
                && m.text
                    == super::super::chat_files::receipt_message(
                        &ctx,
                        &serde_json::json!({"kind":"opened_project","path":path})
                    )));
        assert_eq!(
            std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "spark"))
                .count(),
            1
        );
    }

    #[test]
    #[cfg(unix)]
    fn file_chat_rejects_invented_paths_and_cancellation_before_publication() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        for authorized in [false, true] {
            let (mut app, ctx, _) = fixture();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("not-published.spark");
            let before = app.doc.clone();
            file_exchange(
                &mut app,
                serde_json::json!({"kind":"save_project","path":path,"overwrite":false}),
                if authorized {
                    format!("Save {}", path.display())
                } else {
                    "Save this somewhere".into()
                },
            );
            app.send_chat(&ctx);
            if authorized {
                hold_publication(&mut app);
                resolve_held_publication(&mut app, &ctx, false);
            } else {
                wait(&mut app, &ctx);
            }
            assert!(app.chat.error.is_some());
            assert!(!path.exists());
            assert_eq!(app.doc, before);
            assert!(app.path.is_none());
        }
    }

    #[test]
    #[cfg(unix)]
    fn file_chat_late_cancel_or_edit_retains_published_receipt_without_marking_current_saved() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        for edit in [false, true] {
            let (mut app, ctx, _) = fixture();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("published.spark");
            let before = app.doc.clone();
            app.preferences_path = dir.path().join("settings.json");
            app.preferences.assistant.chat.persist_history = true;
            app.preferences.assistant.chat.persist_recovery = true;
            file_exchange(
                &mut app,
                serde_json::json!({"kind":"save_project","path":path,"overwrite":false}),
                format!("Save {}", path.display()),
            );
            app.send_chat(&ctx);
            hold_publication(&mut app);
            resolve_held_publication(&mut app, &ctx, true);
            assert!(app.chat.file_pending.is_some());
            // Native replacement/save cannot steal document authority during publication.
            let epoch = app.chat.epoch;
            app.perform("new");
            assert_eq!(app.chat.epoch, epoch);
            assert!(!app.save(false));
            let start = Instant::now();
            let result = loop {
                if let Some(result) = app.chat.file_pending.as_mut().unwrap().poll() {
                    break result;
                }
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(5));
            };
            assert!(path.exists());
            app.chat.file_pending = None;
            let job = app.chat.job.take().unwrap();
            if edit {
                let mut document = app.doc.clone();
                document.name = "Intervening edit".into();
                app.publish_assistant_document(document, None).unwrap();
            } else {
                job.cancel.store(true, std::sync::atomic::Ordering::Release);
            }
            let current = app.doc.clone();
            app.adopt_chat_result(&ctx, job, result, false);
            assert!(app.chat.error.is_some());
            assert_eq!(app.doc, current);
            assert!(app.path.is_none());
            assert!(app.chat.conversations[0]
                .messages
                .iter()
                .any(|m| m.role == ChatRole::Result
                    && m.text
                        == super::super::chat_files::receipt_message(
                            &ctx,
                            &serde_json::json!({"kind":"saved_project","path":path})
                        )));
            assert_eq!(
                crate::project_storage::load(&path, &std::sync::atomic::AtomicBool::new(false))
                    .unwrap()
                    .document,
                before
            );
            assert!(app.has_chat_retry());
        }
    }
    #[test]
    #[cfg(unix)]
    #[ignore = "Explicit live Codex benchmark; requires authenticated CLI and pinned worker"]
    fn real_codex_batches_four_corner_radii_with_one_undo_and_complete_usage() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, id) = fixture();
        let private = tempfile::tempdir().unwrap();
        app.preferences_path = private.path().join("settings.json");
        app.preferences.assistant.chat.persist_history = false;
        app.preferences.assistant.chat.persist_recovery = false;
        let operator_case = std::env::var_os("SPARKLINE_CORNER_BENCH_OPERATOR_CASE").is_some();
        app.doc
            .objects
            .iter_mut()
            .find(|o| o.id == id)
            .unwrap()
            .size = if operator_case {
            [30., 20.]
        } else {
            [100., 80.]
        };
        let peer = app.doc.add(
            "Unrelated peer",
            crate::document::Geometry::Rectangle,
            [160., 20.],
            [30., 40.],
        );
        app.doc = crate::commands::propose(
            &app.doc,
            &[id],
            crate::commands::ArtworkCommand::Rotate { degrees: 18. },
        )
        .unwrap()
        .document;
        let before = app.doc.clone();
        let mut connection = ChatConnection::codex();
        // Optional synthetic-only diagnostic proxy; the real CLI still owns all replies.
        if let Ok(proxy) = std::env::var("SPARKLINE_CORNER_BENCH_CLI_PROXY") {
            connection.executable = proxy;
        }
        app.chat.connection_id = connection.id.clone();
        app.preferences.assistant.chat.connections = vec![connection];
        app.chat.conversations[0].draft="Arrotonda i quattro angoli del rettangolo selezionato con raggi di 3, 5, 8 e 12 mm, partendo dall’angolo in alto a sinistra e procedendo in senso orario. Mantieni posizione e rotazione.".into();
        let started = Instant::now();
        app.send_chat(&ctx);
        while app.chat.job.is_some() {
            app.poll_chat(&ctx);
            assert!(
                started.elapsed() < Duration::from_secs(190),
                "Live benchmark did not terminate"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let elapsed_ms = started.elapsed().as_millis();
        let usage = app.chat.conversations[0].usage.clone();
        let evidence = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("evidence/internal-ai-chat-01/performance-389");
        let evidence = if operator_case {
            evidence.join("operator-30x20")
        } else {
            evidence
        };
        std::fs::create_dir_all(&evidence).unwrap();
        let summary = serde_json::json!({"elapsed_ms":elapsed_ms,"provider_requests":usage.requests.len(),"undo_entries":app.history.undo.len(),"error":app.chat.error,"python_used":app.chat.conversations[0].last_script.is_some(),"usage":usage});
        std::fs::write(
            evidence.join("real-codex.json"),
            serde_json::to_vec_pretty(&summary).unwrap(),
        )
        .unwrap();
        std::fs::write(
            evidence.join("real-codex-before.json"),
            serde_json::to_vec_pretty(&before).unwrap(),
        )
        .unwrap();
        std::fs::write(
            evidence.join("real-codex-after.json"),
            serde_json::to_vec_pretty(&app.doc).unwrap(),
        )
        .unwrap();
        std::fs::write(
            evidence.join("real-codex-messages.json"),
            serde_json::to_vec_pretty(&app.chat.conversations[0].messages).unwrap(),
        )
        .unwrap();
        println!(
            "elapsed_ms={elapsed_ms} calls={} undo={} python={} error={:?}",
            usage.requests.len(),
            app.history.undo.len(),
            app.chat.conversations[0].last_script.is_some(),
            app.chat.error
        );
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert_eq!(
            app.history.undo.len(),
            1,
            "Coupled corner edits must publish once"
        );
        assert_eq!(
            app.doc.objects.iter().find(|o| o.id == peer),
            before.objects.iter().find(|o| o.id == peer)
        );
        let mut anchors = crate::commands::path_corners::candidates(
            &before.objects.iter().find(|o| o.id == id).unwrap().path(),
            0.001,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap()
        .iter()
        .map(|c| c.position_mm)
        .collect::<Vec<_>>();
        let center = [
            anchors.iter().map(|p| p[0]).sum::<f64>() / 4.,
            anchors.iter().map(|p| p[1]).sum::<f64>() / 4.,
        ];
        anchors.sort_by(|a, b| {
            (a[1] - center[1])
                .atan2(a[0] - center[0])
                .total_cmp(&(b[1] - center[1]).atan2(b[0] - center[0]))
        });
        let corners = crate::commands::path_corners::candidates(
            &app.doc.objects.iter().find(|o| o.id == id).unwrap().path(),
            0.001,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(corners.len(), 4);
        for (anchor, radius) in anchors.iter().zip([3., 5., 8., 12.]) {
            let c = corners
                .iter()
                .min_by(|a, b| {
                    let d = |p: [f64; 2]| (p[0] - anchor[0]).powi(2) + (p[1] - anchor[1]).powi(2);
                    d(a.position_mm).total_cmp(&d(b.position_mm))
                })
                .unwrap();
            assert!(
                (c.radius_mm.unwrap() - radius).abs() < 0.001,
                "Wrong radius at {anchor:?}"
            );
        }
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
        assert!(
            usage.requests.len() <= 4,
            "Measured performance acceptance threshold, not a product call/token cap"
        );
    }
}
