//! Background load/save of explicitly enabled local conversation history.
use super::{chat_panel::Conversation, Studio};
use crate::assistant::chat_history::{self, StoredConversation};
use eframe::egui;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct ChatStorage {
    loaded: bool,
    generation: u64,
    saved: u64,
    dirty_since: Option<Instant>,
    job: Option<StorageJob>,
    failed: bool,
}
struct StorageJob {
    generation: u64,
    loading: bool,
    rx: mpsc::Receiver<Result<Vec<StoredConversation>, String>>,
}
impl ChatStorage {
    pub fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.dirty_since = Some(Instant::now());
        self.failed = false;
    }
}
impl Studio {
    pub(super) fn poll_chat_storage(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.chat.history.job {
            let result = match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Chat storage worker stopped".into()))
                }
            };
            if let Some(result) = result {
                let job = self.chat.history.job.take().unwrap();
                match result {
                    Ok(chats) => {
                        if job.loading {
                            self.chat.history.loaded = true;
                            let placeholder = &self.chat.conversations[0];
                            let replacing_placeholder = self.chat.conversations.len() == 1
                                && placeholder.messages.is_empty()
                                && placeholder.draft.is_empty()
                                && placeholder.title.is_empty()
                                && placeholder.scope.is_empty()
                                && placeholder.connection_id.is_empty()
                                && placeholder.model.is_empty()
                                && placeholder.reasoning_effort.is_none()
                                && !placeholder.disclosure
                                && placeholder.attachments.is_empty()
                                && placeholder.images.is_empty()
                                && self.chat.attachment_flow.is_none();
                            if replacing_placeholder {
                                self.chat.conversations.clear();
                            }
                            if self.chat.conversations.len() + chats.len() > 32 {
                                self.chat.error = Some("Saved and current chats exceed the conversation limit; the saved file was preserved".into());
                                self.chat.history.failed = true;
                                return;
                            }
                            for chat in chats {
                                if self.chat.conversations.len() == 32 {
                                    break;
                                }
                                let next_reference = chat.recovery.as_ref().map_or(
                                    0,
                                    crate::assistant::recovery::Checkpoint::reference_counter,
                                );
                                self.chat.conversations.push(Conversation {
                                    generated_images: chat.generated_images,
                                    last_script: None,
                                    recovery: if self.preferences.assistant.chat.persist_recovery {
                                        chat.recovery
                                    } else {
                                        None
                                    },
                                    recovery_restored: true,
                                    recovery_document: None,
                                    references: Default::default(),
                                    reference_messages: Default::default(),
                                    next_reference,
                                    task: Default::default(),
                                    title: chat.title,
                                    messages: chat.messages,
                                    draft: chat.draft,
                                    scope: chat.scope,
                                    connection_id: chat.connection_id,
                                    model: chat.model,
                                    reasoning_effort: chat.reasoning_effort,
                                    disclosure: false,
                                    undo_receipt: None,
                                    usage: Default::default(),
                                    usage_by_turn: chat.usage_by_turn,
                                    symbol_choices: None,
                                    selected_symbol: None,
                                    images: Default::default(),
                                    attachments: Default::default(),
                                });
                            }
                            if self.chat.conversations.is_empty() {
                                self.chat.conversations.push(Conversation::default());
                            }
                            self.chat.active =
                                self.chat.active.min(self.chat.conversations.len() - 1);
                            if replacing_placeholder {
                                self.chat.connection_id = self.chat.conversations[self.chat.active]
                                    .connection_id
                                    .clone();
                            }
                        } else {
                            self.chat.history.saved = job.generation;
                            if job.generation == self.chat.history.generation {
                                for (conversation, stored) in self
                                    .chat
                                    .conversations
                                    .iter_mut()
                                    .filter(|c| c.scope.starts_with("saved-"))
                                    .zip(chats)
                                {
                                    conversation.recovery = stored.recovery;
                                    conversation.recovery_document = None;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        self.chat.error = Some(error);
                        self.chat.history.failed = true;
                    }
                }
            }
        }
        if !self.preferences.assistant.chat.persist_history || self.chat.history.failed {
            return;
        }
        if self.chat.history.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let loading = !self.chat.history.loaded;
        if !loading
            && (self.chat.history.generation == self.chat.history.saved
                || self
                    .chat
                    .history
                    .dirty_since
                    .is_none_or(|t| t.elapsed() < Duration::from_millis(800)))
        {
            if self.chat.history.generation != self.chat.history.saved {
                ctx.request_repaint_after(Duration::from_millis(800));
            }
            return;
        }
        let path = self.preferences_path.with_file_name("chat-history.json");
        let chats: Vec<_> = self
            .chat
            .conversations
            .iter()
            .filter(|c| c.scope.starts_with("saved-"))
            .map(|c| StoredConversation {
                generated_images: c.generated_images.clone(),
                recovery: if self.preferences.assistant.chat.persist_recovery {
                    c.recovery.clone()
                } else {
                    None
                },
                title: c.title.clone(),
                messages: c.messages.clone(),
                draft: c.draft.clone(),
                scope: c.scope.clone(),
                model: c.model.clone(),
                reasoning_effort: c.reasoning_effort.clone(),
                connection_id: c.connection_id.clone(),
                usage_by_turn: c.stored_usage(),
            })
            .collect();
        let documents: Vec<_> = self
            .chat
            .conversations
            .iter()
            .filter(|c| c.scope.starts_with("saved-"))
            .map(|c| c.recovery_document.clone())
            .collect();
        let generation = self.chat.history.generation;
        let (tx, rx) = mpsc::sync_channel(1);
        let spawn = std::thread::Builder::new()
            .name("sparkline-chat-history".into())
            .spawn(move || {
                let result = if loading {
                    chat_history::load(&path)
                } else {
                    let mut chats = chats;
                    let prepared = (|| {
                        let cancel = std::sync::atomic::AtomicBool::new(false);
                        for (chat, document) in chats.iter_mut().zip(documents) {
                            if let (Some(checkpoint), Some(document)) =
                                (&mut chat.recovery, document)
                            {
                                checkpoint.document_sha256 =
                                    crate::assistant::recovery::digest(document.as_ref(), &cancel)?;
                                checkpoint.history_sha256 =
                                    crate::assistant::recovery::digest(&chat.messages, &cancel)?;
                            }
                        }
                        chat_history::save(&path, chats.clone())?;
                        Ok(chats)
                    })();
                    prepared
                };
                let _ = tx.send(result);
            });
        if spawn.is_ok() {
            self.chat.history.job = Some(StorageJob {
                generation,
                loading,
                rx,
            });
        } else {
            self.chat.error = Some("Could not start chat storage worker".into());
            self.chat.history.failed = true;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::chat::{ChatMessage, ChatRole};

    #[test]
    fn restored_receipts_do_not_restore_execution_or_disclosure_authority() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("chat-history.json");
        chat_history::save(
            &path,
            vec![StoredConversation {
                generated_images: vec![],
                title: "Previous chat".into(),
                scope: "saved-fixture".into(),
                connection_id: "claude-cli".into(),
                messages: vec![ChatMessage {
                    role: ChatRole::Result,
                    text: "Applied".into(),
                }],
                ..StoredConversation::default()
            }],
        )
        .unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(chat_history::load(&path)).unwrap();
        app.chat.connection_id = "chat-codex".into();
        app.chat.history.job = Some(StorageJob {
            generation: 0,
            loading: true,
            rx,
        });
        app.poll_chat_storage(&ctx);
        let conversation = &app.chat.conversations[0];
        assert_eq!(conversation.title, "Previous chat");
        assert_eq!(conversation.messages[0].role, ChatRole::Result);
        assert!(!conversation.disclosure);
        assert!(conversation.undo_receipt.is_none());
        assert_eq!(app.chat.connection_id, conversation.connection_id);
    }
    #[test]
    fn restored_history_does_not_replace_a_live_conversation_with_attached_data() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let attachment = crate::assistant::dataset_attachment::DatasetAttachment::admit(
            "current.csv",
            b"Code\n0007",
            crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
            ',',
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let id = attachment.id().to_owned();
        app.chat.conversations[0].attachments = std::sync::Arc::new(vec![attachment]);
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Ok(vec![StoredConversation {
            generated_images: vec![],
            title: "Previous chat".into(),
            scope: "saved-fixture".into(),
            ..Default::default()
        }]))
        .unwrap();
        app.chat.history.job = Some(StorageJob {
            generation: 0,
            loading: true,
            rx,
        });
        app.poll_chat_storage(&ctx);
        assert_eq!(app.chat.conversations.len(), 2);
        assert_eq!(app.chat.active, 0);
        assert_eq!(app.chat.conversations[0].attachments[0].id(), id);
        assert_eq!(app.chat.conversations[1].title, "Previous chat");
        assert!(app.chat.conversations[1].attachments.is_empty());
    }
}
