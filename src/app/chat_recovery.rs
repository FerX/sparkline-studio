//! Explicit restart continuation; hashes and IO never run in a UI callback.
use super::{
    chat_job::{ChatJob, ChatResume, ChatSnapshot},
    localization::text,
    Studio,
};
use crate::assistant::{
    chat::ChatConnection,
    recovery::{self, Checkpoint},
};
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

pub(super) struct RecoveryJob {
    cancel: Arc<AtomicBool>,
    epoch: u64,
    revision: u64,
    conversation: usize,
    selected_at_start: Vec<u64>,
    history: Vec<crate::assistant::chat::ChatMessage>,
    checkpoint: Checkpoint,
    profile: ChatConnection,
    connection: ChatConnection,
    admitted_ids: Vec<String>,
    rx: mpsc::Receiver<Result<recovery::resources::Rebound, String>>,
}
impl Drop for RecoveryJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Studio {
    pub(super) fn capture_chat_recovery(&mut self, job: &ChatJob) {
        let scope = self.chat_scope();
        let enabled = self.preferences.assistant.chat.persist_history
            && self.preferences.assistant.chat.persist_recovery
            && scope.starts_with("saved-");
        let conversation = &mut self.chat.conversations[self.chat.active];
        conversation.recovery = None;
        conversation.recovery_restored = false;
        conversation.recovery_document = None;
        // External effects are never replayed by document-only restart continuation.
        if !enabled
            || job.epoch != self.chat.epoch
            || job.revision != self.revision
            || job
                .completed
                .iter()
                .any(|s| !s.supports_document_recovery())
        {
            return;
        }
        let cancel = AtomicBool::new(false);
        let (Ok(profile_sha256), Ok(connection_sha256)) = (
            recovery::digest(&job.profile, &cancel),
            recovery::digest(&job.connection, &cancel),
        ) else {
            return;
        };
        conversation.recovery = Some(Checkpoint {
            version: 1,
            invocation: job.invocation,
            scope,
            document_sha256: String::new(),
            history_sha256: String::new(),
            profile_sha256,
            connection_sha256,
            request: job.request.clone(),
            completed: job.completed.clone(),
            task: conversation.task.clone(),
            selection: job.selection.clone(),
            references: job
                .references
                .iter()
                .map(|r| recovery::Binding {
                    key: r.key.clone(),
                    object_ids: r.object_ids.clone(),
                })
                .collect(),
            attachment_ids: job.attachment_ids.clone(),
            resources: recovery::resources::capture(
                &conversation.attachments,
                &conversation.images,
            ),
        });
        conversation.recovery_document = Some(Arc::new(self.doc.clone()));
        self.chat.history.changed();
    }
    pub(super) fn forget_chat_recovery(&mut self) {
        self.chat.recovery_job = None;
        let conversation = &mut self.chat.conversations[self.chat.active];
        conversation.recovery = None;
        conversation.recovery_document = None;
        conversation.recovery_restored = false;
        self.chat.error = None;
        self.chat.history.changed();
    }
    pub(super) fn has_chat_recovery(&self) -> bool {
        self.preferences.assistant.chat.persist_history
            && self.preferences.assistant.chat.persist_recovery
            && self.chat.conversations[self.chat.active].recovery.is_some()
            && self.chat.conversations[self.chat.active].recovery_restored
            && self.chat.conversations[self.chat.active]
                .recovery_document
                .is_none()
            && self.chat.job.is_none()
    }
    pub(super) fn start_chat_recovery(&mut self, ctx: &egui::Context) {
        if self.chat.recovery_job.is_some() {
            self.chat.recovery_job = None;
            return;
        }
        if !self.has_chat_recovery()
            || self.chat_edit_busy()
            || self.chat.pending_deletion.is_some()
            || self.chat.attachment_flow.is_some()
        {
            return;
        }
        let c = &self.chat.conversations[self.chat.active];
        let checkpoint = c.recovery.as_ref().unwrap().clone();
        if c.scope != self.chat_scope() || checkpoint.scope != c.scope {
            self.chat.error = Some(text(ctx, "chat.recovery.scope"));
            return;
        }
        let Some(profile) = self
            .preferences
            .assistant
            .chat
            .connections
            .iter()
            .find(|p| p.id == self.chat.connection_id)
            .cloned()
        else {
            return;
        };
        let mut connection = profile.clone();
        if !c.model.trim().is_empty() {
            connection.model = c.model.clone();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let document = self.doc.clone();
        let history = c.messages.clone();
        let worker_history = history.clone();
        let admitted_ids = c.attachment_ids();
        let datasets = c.attachments.clone();
        let images = c.images.clone();
        let cp = checkpoint.clone();
        let native_preferences = self.capture_chat_preferences();
        let file_journal = native_preferences.file_journal_root();
        let p = profile.clone();
        let connection_for_worker = connection.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("sparkline-chat-recovery".into())
            .spawn(move || {
                let result = cp
                    .verify(
                        &document,
                        &worker_history,
                        &p,
                        &connection_for_worker,
                        &stop,
                    )
                    .and_then(|_| {
                        super::chat_file_journal::verify_completed(
                            file_journal.as_deref(),
                            &cp.completed,
                            Some(&native_preferences),
                            &stop,
                        )
                    })
                    .and_then(|_| {
                        recovery::resources::rebind(
                            &cp.resources,
                            &cp.attachment_ids,
                            datasets,
                            images,
                            &stop,
                        )
                    });
                let _ = tx.send(result);
            })
            .is_err()
        {
            self.chat.error = Some("Could not start recovery verification".into());
            return;
        }
        self.chat.recovery_job = Some(RecoveryJob {
            cancel,
            epoch: self.chat.epoch,
            revision: self.revision,
            conversation: self.chat.active,
            selected_at_start: self.selected_ids(),
            admitted_ids,
            history,
            checkpoint,
            profile,
            connection,
            rx,
        });
        self.chat.error = None;
        ctx.request_repaint();
    }
    pub(super) fn poll_chat_recovery(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.chat.recovery_job else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(40));
                return;
            }
            Err(_) => Err("Recovery verification stopped".into()),
        };
        let job = self.chat.recovery_job.take().unwrap();
        if job.cancel.load(Ordering::Acquire)
            || job.epoch != self.chat.epoch
            || job.revision != self.revision
            || job.conversation != self.chat.active
            || self.chat.job.is_some()
            || self.chat.attachment_flow.is_some()
            || job.selected_at_start != self.selected_ids()
            || job.checkpoint.scope != self.chat_scope()
            || self.chat.conversations[self.chat.active].scope != job.checkpoint.scope
            || self.chat_edit_busy()
            || !self.has_chat_recovery()
        {
            self.chat.error = Some(text(ctx, "chat.retry_stale"));
            return;
        }
        let rebound = match result {
            Ok(resources) => resources,
            Err(error) => {
                self.chat.error = Some(error);
                return;
            }
        };
        let c = &self.chat.conversations[self.chat.active];
        let profile = self
            .preferences
            .assistant
            .chat
            .connections
            .iter()
            .find(|p| p.id == self.chat.connection_id);
        let mut connection = profile.cloned();
        if let Some(p) = &mut connection {
            if !c.model.trim().is_empty() {
                p.model = c.model.clone();
            }
        }
        if c.messages != job.history
            || c.attachment_ids() != job.admitted_ids
            || profile != Some(&job.profile)
            || connection.as_ref() != Some(&job.connection)
        {
            self.chat.error = Some(text(ctx, "chat.retry_stale"));
            return;
        }
        if c.references
            .iter()
            .chain(c.reference_messages.values().flatten())
            .any(|r| {
                job.checkpoint
                    .references
                    .iter()
                    .any(|old| old.key == r.key && old.object_ids != r.object_ids)
            })
        {
            self.chat.error = Some(text(ctx, "chat.retry_stale"));
            return;
        }
        let references: Vec<_> = job
            .checkpoint
            .references
            .iter()
            .map(|r| crate::assistant::references::Reference {
                valid: true,
                key: r.key.clone(),
                object_ids: r.object_ids.clone(),
                names: r
                    .object_ids
                    .iter()
                    .filter_map(|id| {
                        self.doc
                            .objects
                            .iter()
                            .find(|o| o.id == *id)
                            .map(|o| o.name.clone())
                    })
                    .collect(),
                epoch: self.chat.epoch,
                revision: self.revision,
            })
            .collect();
        let mut task = job.checkpoint.task.clone();
        task.resume();
        self.chat.invocation = self
            .chat
            .invocation
            .max(job.checkpoint.invocation)
            .wrapping_add(1);
        let snapshot = ChatSnapshot {
            project_source: self.project_source.clone(),
            preferences: self.capture_chat_preferences(),
            references: references.clone(),
            preparation: self.capture_chat_preparation(),
            materials: Arc::new(self.materials_store.catalog.clone()),
            document: self.doc.clone(),
            revision: self.revision,
            selected: job.checkpoint.selection.clone(),
            epoch: self.chat.epoch,
            invocation: self.chat.invocation,
            symbol_cache: self.preferences_path.parent().map(|p| p.join("symbols")),
            images: rebound.images.clone(),
            attachments: rebound.datasets.clone(),
        };
        let resume = ChatResume {
            document_only: true,
            usage: c
                .usage_by_turn
                .last_key_value()
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
            task,
        };
        // The interrupted request is the latest user message it started with.
        let turn_message = job
            .history
            .iter()
            .rposition(|m| m.role == crate::assistant::chat::ChatRole::User)
            .filter(|index| {
                job.checkpoint
                    .request
                    .starts_with(&job.history[*index].text)
            });
        match ChatJob::start_retry(
            job.profile.clone(),
            job.connection.clone(),
            job.checkpoint.request.clone(),
            super::chat_panel::history_without_request(&job.history, turn_message),
            snapshot,
            job.checkpoint.completed.clone(),
            resume,
        ) {
            Ok(mut worker) => {
                worker.turn_message = turn_message;
                let conversation = &mut self.chat.conversations[self.chat.active];
                conversation.next_reference = conversation
                    .next_reference
                    .max(job.checkpoint.reference_counter());
                if let Some(index) = conversation
                    .messages
                    .iter()
                    .rposition(|m| m.role == crate::assistant::chat::ChatRole::User)
                {
                    let retained = conversation.reference_messages.entry(index).or_default();
                    retained.retain(|r| !references.iter().any(|old| old.key == r.key));
                    retained.extend(references);
                }
                self.chat.conversations[self.chat.active].images = rebound.images;
                self.chat.conversations[self.chat.active].attachments = rebound.datasets;
                self.selection = job.checkpoint.selection.iter().copied().collect();
                self.selected = job.checkpoint.selection.first().copied();
                self.chat.conversations[self.chat.active].disclosure = true;
                if let Ok(task) = worker.work.task.lock() {
                    self.chat.conversations[self.chat.active].task = task.clone();
                }
                self.capture_chat_recovery(&worker);
                self.chat.job = Some(worker);
                self.chat.retry = None;
                self.chat.error = None;
            }
            Err(error) => self.chat.error = Some(error),
        }
        ctx.request_repaint();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::assistant::{
        chat::{ChatRole, ConnectionKind},
        chat_history::{self, StoredConversation},
    };
    use std::time::{Duration, Instant};
    fn fixture() -> (Studio, egui::Context, tempfile::TempDir, u64) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.path = Some(dir.path().join("project.json"));
        app.preferences_path = dir.path().join("settings.json");
        let id = app.doc.add(
            "Recovery rectangle",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        app.select_single(Some(id));
        let mut profile = ChatConnection::codex();
        profile.kind = ConnectionKind::CustomCli;
        profile.executable = "/bin/sh".into();
        let first=serde_json::json!({"message":"First move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4.,0.]}],"read":null}).to_string();
        let second=serde_json::json!({"message":"Remaining move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[0.,2.]}],"read":null}).to_string();
        profile.arguments=vec!["-c".into(),"input=$(cat); case \"$input\" in *'Host execution receipt:'*) case \"$input\" in *'completed_steps'*) printf '%s' '{\"message\":\"Done\",\"actions\":[],\"read\":null}';; *) exit 7;; esac;; *'completed_steps'*) printf '%s' \"$2\";; *) printf '%s' \"$1\";; esac".into(),"recovery-fixture".into(),first,second];
        app.preferences.assistant.chat.connections = vec![profile.clone()];
        app.preferences.assistant.chat.persist_history = true;
        app.preferences.assistant.chat.persist_recovery = true;
        app.chat.connection_id = profile.id;
        app.chat.conversations[0].disclosure = true;
        app.chat.conversations[0].draft = "Move4mm right, then2mm down".into();
        (app, ctx, dir, id)
    }
    fn wait(app: &mut Studio, ctx: &egui::Context) {
        let start = Instant::now();
        while app.chat.job.is_some() || app.chat.recovery_job.is_some() {
            app.poll_chat(ctx);
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "{:?}",
                app.chat.error
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn checkpoint(app: &Studio) -> Checkpoint {
        let c = &app.chat.conversations[app.chat.active];
        let mut cp = c.recovery.clone().unwrap();
        let cancel = AtomicBool::new(false);
        if let Some(document) = &c.recovery_document {
            cp.document_sha256 = recovery::digest(document.as_ref(), &cancel).unwrap();
        }
        cp.history_sha256 = recovery::digest(&c.messages, &cancel).unwrap();
        cp
    }
    #[test]
    fn durable_recovery_reopens_exact_commit_then_only_remaining_step_with_undo() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, dir, id) = fixture();
        let baseline = app.doc.clone();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert_eq!(app.history.undo.len(), 1);
        let after_first = app.doc.clone();
        let cp = checkpoint(&app);
        assert_eq!(cp.completed.len(), 1);
        cp.validate().unwrap();
        let c = &app.chat.conversations[0];
        let history = StoredConversation {
            generated_images: vec![],
            recovery: Some(cp),
            title: c.title.clone(),
            messages: c.messages.clone(),
            scope: c.scope.clone(),
            connection_id: c.connection_id.clone(),
            ..Default::default()
        };
        let path = dir.path().join("roundtrip.json");
        chat_history::save(&path, vec![history]).unwrap();
        let restored = chat_history::load(&path).unwrap().remove(0);
        // Synthetic project reopen, with no reused Undo or live retry authority.
        let mut reopened = Studio::initialize(&ctx, false, None);
        reopened.doc = after_first.clone();
        reopened.path = app.path.clone();
        reopened.preferences_path = dir.path().join("reopened-settings.json");
        reopened.preferences = app.preferences.clone();
        reopened.chat.connection_id = restored.connection_id.clone();
        reopened.chat.conversations[0] = super::super::chat_panel::Conversation {
            recovery_restored: true,
            recovery: restored.recovery,
            messages: restored.messages,
            scope: restored.scope,
            connection_id: restored.connection_id,
            ..Default::default()
        };
        assert!(!reopened.chat.conversations[0].disclosure);
        assert!(reopened.chat.retry.is_none());
        assert!(reopened.history.undo.is_empty());
        reopened.start_chat_recovery(&ctx);
        wait(&mut reopened, &ctx);
        assert!(reopened.chat.error.is_none(), "{:?}", reopened.chat.error);
        assert_eq!(reopened.history.undo.len(), 1);
        assert!(reopened.chat.invocation > app.chat.invocation);
        let after_second = reopened.doc.clone();
        let object = after_second.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!(object.bounds(), kurbo::Rect::new(14., 22., 44., 62.));
        reopened.undo_action();
        assert_eq!(reopened.doc, after_first);
        reopened.redo_action();
        assert_eq!(reopened.doc, after_second);
        assert_ne!(after_second, baseline);
        assert!(reopened.chat.conversations[0].recovery.is_none());
    }
    fn dataset(bytes: &[u8]) -> crate::assistant::dataset_attachment::DatasetAttachment {
        crate::assistant::dataset_attachment::DatasetAttachment::admit(
            "codes.csv",
            bytes,
            crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
            ',',
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    #[test]
    fn restored_task_rebinds_exact_admissions_and_keeps_prior_commit_and_history() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _dir, id) = fixture();
        let original = dataset(b"Code\n0007");
        let old_id = original.id().to_owned();
        app.chat.conversations[0].attachments = Arc::new(vec![original]);
        let reference = crate::assistant::references::Reference::capture(
            &app.doc,
            app.chat.epoch,
            app.revision,
            9,
            &[id],
        )
        .unwrap();
        app.chat.conversations[0].references.push(reference);
        app.chat.conversations[0].draft = "@ref9 Move4mm right, then2mm down".into();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        let cp = checkpoint(&app);
        assert_eq!(cp.resources.len(), 1);
        let cp: Checkpoint = serde_json::from_slice(&serde_json::to_vec(&cp).unwrap()).unwrap();
        let after_first = app.doc.clone();
        let mut reopened = Studio::initialize(&ctx, false, None);
        reopened.doc = after_first.clone();
        reopened.path = app.path.clone();
        reopened.preferences = app.preferences.clone();
        reopened.preferences_path = app.preferences_path.clone();
        reopened.chat.connection_id = app.chat.connection_id.clone();
        reopened.chat.conversations[0] = super::super::chat_panel::Conversation {
            recovery_restored: true,
            recovery: Some(cp),
            messages: app.chat.conversations[0].messages.clone(),
            scope: app.chat_scope(),
            connection_id: app.chat.connection_id.clone(),
            attachments: Arc::new(vec![dataset(b"Code\n0007")]),
            ..Default::default()
        };
        assert_ne!(reopened.chat.conversations[0].attachments[0].id(), old_id);
        reopened.start_chat_recovery(&ctx);
        wait(&mut reopened, &ctx);
        assert!(reopened.chat.error.is_none(), "{:?}", reopened.chat.error);
        assert_eq!(reopened.chat.conversations[0].attachments[0].id(), old_id);
        let refs = reopened.chat.conversations[0].live_references(
            &reopened.doc,
            reopened.chat.epoch,
            reopened.revision,
        );
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].key, "ref9");
        assert_eq!(refs[0].object_ids, vec![id]);
        assert_eq!(reopened.chat.conversations[0].next_reference, 9);
        assert_eq!(
            reopened
                .doc
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap()
                .bounds(),
            kurbo::Rect::new(14., 22., 44., 62.)
        );
        assert_eq!(reopened.history.undo.len(), 1);
        reopened.undo_action();
        assert_eq!(reopened.doc, after_first);
    }
    fn interrupted_mixed_resources(
        root: &std::path::Path,
    ) -> (
        Studio,
        egui::Context,
        u64,
        StoredConversation,
        crate::assistant::image_attachment::ImageAttachment,
        String,
    ) {
        let (mut app, ctx, _scratch, id) = fixture();
        app.path = Some(root.join("fixture.spark"));
        app.preferences_path = root.join("settings.json");
        use std::os::unix::fs::PermissionsExt;
        let profile = &mut app.preferences.assistant.chat.connections[0];
        let event = |text: &str| {
            format!(
                "{}\n{{\"type\":\"turn.completed\"}}",
                serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":text}})
            )
        };
        let first = event(&profile.arguments[3]);
        let second = event(&profile.arguments[4]);
        let done = event(r#"{"message":"Done","actions":[],"read":null}"#);
        let executable = root.join("codex-image-fixture");
        let script = format!("#!/bin/sh\ninput=$(cat)\ncase \"$input\" in *'Host execution receipt:'*) case \"$input\" in *'completed_steps'*) printf '%s\\n' '{done}';; *) exit 7;; esac;; *'completed_steps'*) printf '%s\\n' '{second}';; *) printf '%s\\n' '{first}';; esac\n");
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        profile.name = "Mixed recovery fixture".into();
        profile.kind = ConnectionKind::CodexCli;
        profile.executable = executable.to_string_lossy().into();
        profile.arguments.clear();
        let image = crate::assistant::image_attachment::fixture();
        app.chat.conversations[0].images = Arc::new(vec![image.clone()]);
        let original = dataset(b"Code\n0007");
        let old_id = original.id().to_owned();
        app.chat.conversations[0].attachments = Arc::new(vec![original]);
        let reference = crate::assistant::references::Reference::capture(
            &app.doc,
            app.chat.epoch,
            app.revision,
            9,
            &[id],
        )
        .unwrap();
        app.chat.conversations[0].references.push(reference);
        app.chat.conversations[0].draft = "@ref9 Move4mm right, then2mm down".into();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        let cp = checkpoint(&app);
        assert_eq!(cp.resources.len(), 2);
        let stored = StoredConversation {
            generated_images: vec![],
            recovery: Some(cp.clone()),
            messages: app.chat.conversations[0].messages.clone(),
            scope: app.chat_scope(),
            connection_id: app.chat.connection_id.clone(),
            ..Default::default()
        };
        (app, ctx, id, stored, image, old_id)
    }
    #[test]
    fn persisted_mixed_image_dataset_reference_resume_rejects_missing_or_renamed_image() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let dir = tempfile::tempdir().unwrap();
        let (app, ctx, id, stored, image, old_id) = interrupted_mixed_resources(dir.path());
        let image_id = image.id().to_owned();
        let history_path = dir.path().join("image-history.json");
        chat_history::save(&history_path, vec![stored]).unwrap();
        let restored = chat_history::load(&history_path).unwrap().remove(0);
        let cp = restored.recovery.unwrap();
        let after_first = app.doc.clone();
        for variant in ["missing", "renamed", "exact"] {
            let admitted_image = crate::assistant::image_attachment::fixture();
            let admitted_image = if variant == "renamed" {
                crate::assistant::image_attachment::ImageAttachment::admit(
                    "renamed.png",
                    admitted_image.bytes().to_vec(),
                    &AtomicBool::new(false),
                )
                .unwrap()
            } else {
                admitted_image
            };
            let mut reopened = Studio::initialize(&ctx, false, None);
            reopened.doc = after_first.clone();
            reopened.path = app.path.clone();
            reopened.preferences = app.preferences.clone();
            reopened.preferences_path = app.preferences_path.clone();
            reopened.chat.connection_id = app.chat.connection_id.clone();
            reopened.chat.conversations[0] = super::super::chat_panel::Conversation {
                recovery_restored: true,
                recovery: Some(cp.clone()),
                messages: app.chat.conversations[0].messages.clone(),
                scope: app.chat_scope(),
                connection_id: app.chat.connection_id.clone(),
                images: Arc::new(if variant == "missing" {
                    vec![]
                } else {
                    vec![admitted_image]
                }),
                attachments: Arc::new(vec![dataset(b"Code\n0007")]),
                ..Default::default()
            };
            assert_ne!(reopened.chat.conversations[0].attachments[0].id(), old_id);
            reopened.start_chat_recovery(&ctx);
            wait(&mut reopened, &ctx);
            if variant != "exact" {
                assert!(reopened.chat.error.is_some());
                assert_eq!(reopened.doc, after_first);
                assert!(reopened.history.undo.is_empty());
                assert_ne!(reopened.chat.conversations[0].attachments[0].id(), old_id);
                continue;
            }
            assert!(reopened.chat.error.is_none(), "{:?}", reopened.chat.error);
            assert_eq!(reopened.chat.conversations[0].images[0].id(), image_id);
            assert_eq!(
                reopened.chat.conversations[0].images[0].bytes(),
                image.bytes()
            );
            assert_eq!(reopened.chat.conversations[0].attachments[0].id(), old_id);
            let refs = reopened.chat.conversations[0].live_references(
                &reopened.doc,
                reopened.chat.epoch,
                reopened.revision,
            );
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0].key, "ref9");
            assert_eq!(refs[0].object_ids, vec![id]);
            assert_eq!(reopened.chat.conversations[0].next_reference, 9);
            assert_eq!(
                reopened
                    .doc
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .unwrap()
                    .bounds(),
                kurbo::Rect::new(14., 22., 44., 62.)
            );
            assert_eq!(reopened.history.undo.len(), 1);
            reopened.undo_action();
            assert_eq!(reopened.doc, after_first);
        }
    }
    #[test]
    fn resource_change_cancel_and_forget_never_adopt_or_erase_conversation() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _dir, _) = fixture();
        app.chat.conversations[0].attachments = Arc::new(vec![dataset(b"Code\n0007")]);
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        let cp = checkpoint(&app);
        for mode in 0..3 {
            app.chat.conversations[0].recovery = Some(cp.clone());
            app.chat.conversations[0].recovery_restored = true;
            app.chat.conversations[0].recovery_document = None;
            app.chat.conversations[0].attachments = Arc::new(vec![dataset(b"Code\n0007")]);
            app.chat.error = None;
            let before = app.doc.clone();
            let messages = app.chat.conversations[0].messages.clone();
            let count = app.history.undo.len();
            app.start_chat_recovery(&ctx);
            assert!(app.chat.recovery_job.is_some());
            match mode {
                0 => app.chat.conversations[0].attachments = Arc::new(vec![dataset(b"Code\n0008")]),
                1 => app.start_chat_recovery(&ctx),
                _ => app.forget_chat_recovery(),
            }
            wait(&mut app, &ctx);
            assert_eq!(app.doc, before);
            assert_eq!(app.history.undo.len(), count);
            assert_eq!(app.chat.conversations[0].messages, messages);
            if mode == 0 {
                assert!(app.chat.error.is_some());
            }
            if mode == 2 {
                assert!(app.chat.conversations[0].recovery.is_none());
                assert_eq!(app.chat.conversations[0].attachments.len(), 1);
            }
        }
    }
    #[test]
    fn durable_recovery_refuses_changed_document_connection_resources_and_stale_worker() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, _dir, _) = fixture();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        let cp = checkpoint(&app);
        for change in 0..7 {
            let mut restored = Studio::initialize(&ctx, false, None);
            restored.doc = app.doc.clone();
            restored.path = app.path.clone();
            restored.preferences = app.preferences.clone();
            restored.chat.connection_id = app.chat.connection_id.clone();
            restored.chat.conversations[0] = app.chat.conversations[0].clone();
            restored.chat.conversations[0].recovery = Some(cp.clone());
            restored.chat.conversations[0].recovery_restored = true;
            restored.chat.conversations[0].recovery_document = None;
            match change {
                0 => restored.doc.objects[0].name.push_str(" altered"),
                1 => restored.preferences.assistant.chat.connections[0].model = "different".into(),
                2 => restored.chat.conversations[0]
                    .recovery
                    .as_mut()
                    .unwrap()
                    .attachment_ids
                    .push("missing".into()),
                _ => {}
            }
            restored.start_chat_recovery(&ctx);
            if change == 3 {
                restored.revision += 1;
            }
            if change == 5 {
                restored.select_single(Some(restored.doc.objects[0].id));
            }
            if change == 6 {
                restored.path = Some(std::path::PathBuf::from("/tmp/other-project.json"));
            }
            if change == 4 {
                restored.chat.conversations[0]
                    .messages
                    .push(crate::assistant::chat::ChatMessage {
                        role: ChatRole::User,
                        text: "Changed".into(),
                    });
            }
            wait(&mut restored, &ctx);
            assert!(restored.chat.error.is_some(), "change {change}");
            assert!(restored.history.undo.is_empty());
            assert!(restored.chat.job.is_none());
        }
    }
    #[test]
    fn opt_out_and_unsaved_projects_never_capture_recovery() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        for mode in 0..3 {
            let (mut app, ctx, _dir, _) = fixture();
            match mode {
                0 => app.path = None,
                1 => app.preferences.assistant.chat.persist_recovery = false,
                _ => app.preferences.assistant.chat.persist_history = false,
            }
            app.send_chat(&ctx);
            wait(&mut app, &ctx);
            assert!(app.chat.conversations[0].recovery.is_none());
        }
    }
    #[test]
    fn recovery_never_replays_prior_batch_or_external_workflow() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        for external in [false, true] {
            let (mut app, ctx, _dir, id) = fixture();
            app.preferences.assistant.chat.connections[0].arguments[4] = if external {
                serde_json::json!({"message":"Export","actions":[],"read":null,"operations":[{"kind":"processing","request":{"kind":"export","plan_id":"a".repeat(64),"path":"/tmp/sparkline-must-not-exist-recovery380.gcode","overwrite":false}}]}).to_string()
            } else {
                serde_json::json!({"message":"Repeat","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4.,0.]}],"read":null}).to_string()
            };
            app.send_chat(&ctx);
            wait(&mut app, &ctx);
            let cp = checkpoint(&app);
            let before = app.doc.clone();
            let count = app.history.undo.len();
            app.chat.conversations[0].recovery = Some(cp);
            app.chat.conversations[0].recovery_restored = true;
            app.chat.conversations[0].recovery_document = None;
            app.chat.retry = None;
            app.chat.error = None;
            app.start_chat_recovery(&ctx);
            wait(&mut app, &ctx);
            assert_eq!(app.doc, before);
            assert_eq!(app.history.undo.len(), count);
            let error = app.chat.error.as_ref().unwrap();
            assert!(
                error.contains(if external {
                    "document edits only"
                } else {
                    "already accepted"
                }),
                "{error}"
            );
        }
    }
    #[test]
    fn durable_file_effect_resume_verifies_output_and_applies_only_remaining_document_step() {
        use kurbo::Shape;
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let (mut app, ctx, dir, id) = fixture();
        let target = dir.path().join("saved.spark");
        let read=serde_json::json!({"message":"Read file capabilities","actions":[],"read":{"family":"file_io","query":"","offset":0,"limit":20}}).to_string();
        let save=serde_json::json!({"message":"Save once","actions":[],"read":null,"operations":[{"kind":"file_operation","request":{"kind":"save_project","path":target,"overwrite":false}}]}).to_string();
        let remaining=serde_json::json!({"message":"Remaining move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4.,0.]}],"read":null}).to_string();
        app.preferences.assistant.chat.connections[0].arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'completed_steps'*) case "$input" in *'Host execution receipt:'*) printf '%s' '{"message":"Done","actions":[],"read":null}' ;; *) printf '%s' "$3" ;; esac ;; *'Host execution receipt:'*) exit 7 ;; *'Host scene result:'*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac"#.into(),"file-recovery-fixture".into(),read,save,remaining];
        app.chat.conversations[0].draft = format!(
            "Save to {} then move the rectangle4mm right",
            target.display()
        );
        let baseline = app.doc.clone();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert!(target.exists());
        assert_eq!(app.doc, baseline);
        let cp = checkpoint(&app);
        assert_eq!(cp.completed.len(), 1);
        cp.validate().unwrap();
        assert!(cp.completed[0].file_journal_id().is_some());
        let c = &app.chat.conversations[0];
        let history = StoredConversation {
            generated_images: vec![],
            recovery: Some(cp),
            title: c.title.clone(),
            messages: c.messages.clone(),
            scope: c.scope.clone(),
            connection_id: c.connection_id.clone(),
            ..Default::default()
        };
        let metadata = dir.path().join("recovery.json");
        chat_history::save(&metadata, vec![history]).unwrap();
        let stored = chat_history::load(&metadata).unwrap().remove(0);
        let bytes = std::fs::read(&target).unwrap();
        for mode in ["unchanged", "modified", "missing"] {
            std::fs::write(&target, &bytes).unwrap();
            let loaded = crate::project_storage::load(&target, &AtomicBool::new(false)).unwrap();
            let mut reopened = Studio::initialize(&ctx, false, None);
            reopened.doc = loaded.document;
            reopened.project_source = Some(loaded.source);
            reopened.path = Some(target.clone());
            reopened.preferences_path = app.preferences_path.clone();
            reopened.preferences = app.preferences.clone();
            reopened.chat.connection_id = stored.connection_id.clone();
            reopened.chat.conversations[0] = super::super::chat_panel::Conversation {
                recovery_restored: true,
                recovery: stored.recovery.clone(),
                messages: stored.messages.clone(),
                scope: stored.scope.clone(),
                connection_id: stored.connection_id.clone(),
                ..Default::default()
            };
            match mode {
                "modified" => std::fs::write(&target, b"external replacement").unwrap(),
                "missing" => std::fs::remove_file(&target).unwrap(),
                _ => {}
            }
            let document = reopened.doc.clone();
            reopened.start_chat_recovery(&ctx);
            assert!(
                reopened.chat.recovery_job.is_some(),
                "not started: eligible={} busy={} connection={} profiles={:?} error={:?}",
                reopened.has_chat_recovery(),
                reopened.chat_edit_busy(),
                reopened.chat.connection_id,
                reopened
                    .preferences
                    .assistant
                    .chat
                    .connections
                    .iter()
                    .map(|c| c.id.clone())
                    .collect::<Vec<_>>(),
                reopened.chat.error
            );
            wait(&mut reopened, &ctx);
            if mode == "unchanged" {
                assert!(reopened.chat.error.is_none(), "{:?}", reopened.chat.error);
                assert_eq!(
                    reopened
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id == id)
                        .unwrap()
                        .path()
                        .bounding_box()
                        .x0,
                    document
                        .objects
                        .iter()
                        .find(|o| o.id == id)
                        .unwrap()
                        .path()
                        .bounding_box()
                        .x0
                        + 4.
                );
                assert_eq!(std::fs::read(&target).unwrap(), bytes);
                assert_eq!(reopened.history.undo.len(), 1);
                let after = reopened.doc.clone();
                reopened.undo_action();
                assert_eq!(reopened.doc, document);
                reopened.redo_action();
                assert_eq!(reopened.doc, after);
            } else {
                assert!(reopened.chat.error.is_some());
                assert_eq!(reopened.doc, document);
                assert!(reopened.history.undo.is_empty());
                if mode == "missing" {
                    assert!(!target.exists())
                } else {
                    assert_eq!(std::fs::read(&target).unwrap(), b"external replacement")
                }
            }
        }
    }
    fn interrupted_preference_effect(
        root: &std::path::Path,
    ) -> (Studio, egui::Context, u64, StoredConversation) {
        let (mut app, ctx, _scratch, id) = fixture();
        app.path = Some(root.join("fixture.spark"));
        app.preferences_path = root.join("settings.json");
        app.doc.add(
            "Unchanged peer",
            crate::document::Geometry::Rectangle,
            [100., 100.],
            [10., 15.],
        );
        let read=serde_json::json!({"message":"Read public settings","actions":[],"read":{"family":"preferences","query":"","offset":0,"limit":100}}).to_string();
        let update=serde_json::json!({"message":"Save the requested settings","actions":[],"read":null,"operations":[{"kind":"preferences","request":{"settings_sha256":recovery::digest(&crate::assistant::preferences::PublicSettings::capture(&app.preferences),&AtomicBool::new(false)).unwrap(),"changes":[{"kind":"grid","value":false}]}}]}).to_string();
        // Use the canonical serializer for the actual preference Change representation.
        let mut update: serde_json::Value = serde_json::from_str(&update).unwrap();
        update["operations"][0]["request"]["changes"] =
            serde_json::json!([crate::assistant::preferences::Change::Grid(false)]);
        let move_step=serde_json::json!({"message":"Apply only the remaining move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4.,0.]}],"read":null}).to_string();
        let done =
            serde_json::json!({"message":"Remaining work completed","actions":[],"read":null})
                .to_string();
        let profile = &mut app.preferences.assistant.chat.connections[0];
        profile.name = "Recovery fixture".into();
        profile.arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'completed_steps'*) case "$input" in *'Host execution receipt:'*) printf '%s' "$4";; *) printf '%s' "$3";; esac;; *'Host execution receipt:'*) exit 7;; *'Host scene result:'*) printf '%s' "$2";; *) printf '%s' "$1";; esac"#.into(),"recovery-fixture".into(),read,update.to_string(),move_step,done];
        crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
            .unwrap();
        crate::project_storage::save(
            &app.doc,
            app.path.as_ref().unwrap(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        app.chat.conversations[0].draft = "Hide grid, then move the rectangle4mm right".into();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert!(!app.preferences.display.grid_visible);
        assert!(app.history.undo.is_empty());
        let cp = checkpoint(&app);
        assert_eq!(cp.completed.len(), 1);
        cp.validate().unwrap();
        assert!(cp.completed[0].file_journal_id().is_some());
        let c = &app.chat.conversations[0];
        let stored = StoredConversation {
            generated_images: vec![],
            recovery: Some(cp),
            title: c.title.clone(),
            messages: c.messages.clone(),
            scope: c.scope.clone(),
            connection_id: c.connection_id.clone(),
            ..Default::default()
        };
        (app, ctx, id, stored)
    }
    #[test]
    fn persisted_preference_effect_restart_checks_store_then_only_moves_document_without_replaying_settings(
    ) {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let dir = tempfile::tempdir().unwrap();
        let (app, ctx, id, stored) = interrupted_preference_effect(dir.path());
        let project = app.path.clone().unwrap();
        let preferences_path = app.preferences_path.clone();
        let settings_bytes = std::fs::read(&preferences_path).unwrap();
        let root = app.capture_chat_preferences().file_journal_root().unwrap();
        let count = std::fs::read_dir(root.join("external")).unwrap().count();
        let metadata = dir.path().join("checkpoint.json");
        chat_history::save(&metadata, vec![stored]).unwrap();
        let stored = chat_history::load(&metadata).unwrap().remove(0);
        let loaded = crate::project_storage::load(&project, &AtomicBool::new(false)).unwrap();
        let mut reopened = Studio::initialize(&ctx, false, None);
        reopened.doc = loaded.document;
        reopened.project_source = Some(loaded.source);
        reopened.path = Some(project);
        reopened.preferences_path = preferences_path.clone();
        reopened.preferences = crate::preferences::load_preferences(&preferences_path).preferences;
        reopened.chat.connection_id = stored.connection_id.clone();
        reopened.chat.conversations[0] = super::super::chat_panel::Conversation {
            recovery_restored: true,
            recovery: stored.recovery,
            messages: stored.messages,
            scope: stored.scope,
            connection_id: stored.connection_id,
            ..Default::default()
        };
        let baseline = reopened.doc.clone();
        reopened.start_chat_recovery(&ctx);
        assert!(reopened.chat.recovery_job.is_some());
        wait(&mut reopened, &ctx);
        assert!(reopened.chat.error.is_none(), "{:?}", reopened.chat.error);
        assert_eq!(
            reopened
                .doc
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap()
                .bounds(),
            kurbo::Rect::new(14., 20., 44., 60.)
        );
        assert_eq!(reopened.doc.objects[1], baseline.objects[1]);
        assert_eq!(reopened.history.undo.len(), 1);
        assert_eq!(std::fs::read(&preferences_path).unwrap(), settings_bytes);
        assert_eq!(
            std::fs::read_dir(root.join("external")).unwrap().count(),
            count
        );
        let after = reopened.doc.clone();
        reopened.undo_action();
        assert_eq!(reopened.doc, baseline);
        reopened.redo_action();
        assert_eq!(reopened.doc, after);
        assert!(reopened.chat.conversations[0].recovery.is_none());
    }
    fn interrupted_gcode_effect(
        root: &std::path::Path,
    ) -> (Studio, egui::Context, u64, StoredConversation) {
        let (mut app, ctx, _scratch, id) = fixture();
        app.path = Some(root.join("fixture.spark"));
        app.preferences_path = root.join("settings.json");
        app.doc.add(
            "Unchanged peer",
            crate::document::Geometry::Rectangle,
            [100., 100.],
            [10., 15.],
        );
        let snapshot = app.capture_chat_preparation();
        let prepared = snapshot
            .prepare(
                &app.doc,
                "setup".into(),
                crate::commands::preparation::Request::Prepare {
                    input_key: snapshot.context.as_ref().unwrap().key.fingerprint().into(),
                    open_preview: false,
                },
                &Arc::new(AtomicBool::new(false)),
                None,
            )
            .unwrap();
        app.adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
            .unwrap();
        let result = app.preview.as_ref().unwrap();
        let bound = result.bound.as_ref().unwrap().as_ref().unwrap().clone();
        let output = root.join("output.gcode");
        let read=serde_json::json!({"message":"Read the retained plan","actions":[],"read":{"family":"preparation","query":"plan","offset":0,"limit":100}}).to_string();
        let update=serde_json::json!({"message":"Export the reviewed program","actions":[],"read":null,"operations":[{"kind":"processing","request":{"kind":"export","plan_id":result.plan.id,"path":output,"overwrite":false}}]}).to_string();
        let move_step=serde_json::json!({"message":"Apply only the remaining move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4.,0.]}],"read":null}).to_string();
        let done =
            serde_json::json!({"message":"Remaining work completed","actions":[],"read":null})
                .to_string();
        let profile = &mut app.preferences.assistant.chat.connections[0];
        profile.name = "Recovery fixture".into();
        profile.arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'completed_steps'*) case "$input" in *'Host execution receipt:'*) printf '%s' "$4";; *) printf '%s' "$3";; esac;; *'Host execution receipt:'*) exit 7;; *'Host scene result:'*) printf '%s' "$2";; *) printf '%s' "$1";; esac"#.into(),"recovery-fixture".into(),read,update,move_step,done];
        crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
            .unwrap();
        crate::project_storage::save(
            &app.doc,
            app.path.as_ref().unwrap(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        app.chat.conversations[0].draft = format!(
            "Export the retained G-code to {}, then move the rectangle4mm right",
            output.display()
        );
        let baseline = app.doc.clone();
        app.send_chat(&ctx);
        wait(&mut app, &ctx);
        assert!(app.chat.pending_deletion.is_some());
        assert!(!output.exists());
        app.resolve_chat_deletion(&ctx, true);
        wait(&mut app, &ctx);
        assert!(app.chat.error.is_some());
        assert_eq!(std::fs::read(&output).unwrap(), *bound.bytes);
        assert_eq!(app.doc, baseline);
        assert!(app.history.undo.is_empty());
        let cp = checkpoint(&app);
        assert_eq!(cp.completed.len(), 1);
        cp.validate().unwrap();
        assert!(cp.completed[0].file_journal_id().is_some());
        assert!(cp.completed[0].exported.is_some());
        let c = &app.chat.conversations[0];
        let stored = StoredConversation {
            generated_images: vec![],
            recovery: Some(cp),
            title: c.title.clone(),
            messages: c.messages.clone(),
            scope: c.scope.clone(),
            connection_id: c.connection_id.clone(),
            ..Default::default()
        };
        (app, ctx, id, stored)
    }

    #[test]
    fn persisted_gcode_effect_restart_verifies_output_then_moves_without_reexporting_program() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let dir = tempfile::tempdir().unwrap();
        let (app, ctx, id, stored) = interrupted_gcode_effect(dir.path());
        let project = app.path.clone().unwrap();
        let preferences_path = app.preferences_path.clone();
        let settings_bytes = std::fs::read(&preferences_path).unwrap();
        let output = dir.path().join("output.gcode");
        let program_bytes = std::fs::read(&output).unwrap();
        let root = app.capture_chat_preferences().file_journal_root().unwrap();
        let count = std::fs::read_dir(root.join("external")).unwrap().count();
        let metadata = dir.path().join("checkpoint.json");
        chat_history::save(&metadata, vec![stored]).unwrap();
        let stored = chat_history::load(&metadata).unwrap().remove(0);
        let loaded = crate::project_storage::load(&project, &AtomicBool::new(false)).unwrap();
        let mut reopened = Studio::initialize(&ctx, false, None);
        reopened.doc = loaded.document;
        reopened.project_source = Some(loaded.source);
        reopened.path = Some(project);
        reopened.preferences_path = preferences_path.clone();
        reopened.preferences = crate::preferences::load_preferences(&preferences_path).preferences;
        reopened.chat.connection_id = stored.connection_id.clone();
        reopened.chat.conversations[0] = super::super::chat_panel::Conversation {
            recovery_restored: true,
            recovery: stored.recovery,
            messages: stored.messages,
            scope: stored.scope,
            connection_id: stored.connection_id,
            ..Default::default()
        };
        let baseline = reopened.doc.clone();
        reopened.start_chat_recovery(&ctx);
        assert!(reopened.chat.recovery_job.is_some());
        wait(&mut reopened, &ctx);
        assert!(reopened.chat.error.is_none(), "{:?}", reopened.chat.error);
        assert_eq!(
            reopened
                .doc
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap()
                .bounds(),
            kurbo::Rect::new(14., 20., 44., 60.)
        );
        assert_eq!(reopened.doc.objects[1], baseline.objects[1]);
        assert_eq!(reopened.history.undo.len(), 1);
        assert_eq!(std::fs::read(&preferences_path).unwrap(), settings_bytes);
        assert_eq!(std::fs::read(&output).unwrap(), program_bytes);
        assert_eq!(
            std::fs::read_dir(root.join("external")).unwrap().count(),
            count
        );
        let after = reopened.doc.clone();
        reopened.undo_action();
        assert_eq!(reopened.doc, baseline);
        reopened.redo_action();
        assert_eq!(reopened.doc, after);
        assert!(reopened.chat.conversations[0].recovery.is_none());
    }
    #[test]
    #[ignore = "Explicit synthetic native restart fixture preparation; no live provider"]
    fn prepare_native_external_restart_fixture() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let root = std::path::PathBuf::from(
            std::env::var_os("SPARKLINE_EXTERNAL_RECOVERY_FIXTURE_DIR")
                .expect("Explicit fixture directory required"),
        );
        std::fs::create_dir_all(&root).unwrap();
        assert!(
            std::fs::read_dir(&root).unwrap().next().is_none(),
            "Use a fresh synthetic fixture directory"
        );
        let (_app, _ctx, _id, stored) =
            if std::env::var_os("SPARKLINE_EXTERNAL_RECOVERY_GCODE").is_some() {
                interrupted_gcode_effect(&root)
            } else {
                interrupted_preference_effect(&root)
            };
        chat_history::save(&root.join("chat-history.json"), vec![stored]).unwrap();
    }
    #[test]
    #[ignore = "Explicit synthetic image/reference native recovery fixture; no live provider"]
    fn prepare_native_mixed_restart_fixture() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let root = std::path::PathBuf::from(
            std::env::var_os("SPARKLINE_MIXED_RECOVERY_FIXTURE_DIR")
                .expect("Explicit fixture directory required"),
        );
        std::fs::create_dir_all(&root).unwrap();
        assert!(
            std::fs::read_dir(&root).unwrap().next().is_none(),
            "Use a fresh synthetic fixture directory"
        );
        let (app, _ctx, _id, stored, image, _old_id) = interrupted_mixed_resources(&root);
        crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
            .unwrap();
        crate::project_storage::save(
            &app.doc,
            app.path.as_ref().unwrap(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        std::fs::write(root.join("reference.png"), image.bytes()).unwrap();
        std::fs::write(root.join("codes.csv"), b"Code\n0007").unwrap();
        let library_path = root.join("automations.json");
        let cancel = AtomicBool::new(false);
        let snapshot = crate::assistant::automation_library::load(&library_path, &cancel).unwrap();
        let script = serde_json::from_value(serde_json::json!({
            "sdk_version": 1, "title": "Disposable recovery library fixture",
            "source": "raise ValueError('This inert fixture must never run')",
            "parameters": {}
        }))
        .unwrap();
        crate::assistant::automation_library::change(
            &library_path,
            &snapshot.revision,
            crate::assistant::automation_library::Change::Put {
                previous_id: None,
                script,
            },
            &cancel,
        )
        .unwrap();
        chat_history::save(&root.join("chat-history.json"), vec![stored]).unwrap();
    }
}
