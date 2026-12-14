//! Operator-owned file admission. No provider sees a path or unreviewed candidate.
use super::{text, Studio};
use crate::{app::dataset_import, assistant::dataset_attachment::DatasetAttachment};
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

enum Attached {
    Dataset(DatasetAttachment),
    Image(crate::assistant::image_attachment::ImageAttachment),
}
struct Admission {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Attached, String>>,
}
impl Drop for Admission {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
enum Stage {
    Review(dataset_import::Review),
    Admitting(Admission),
}
pub(in crate::app) struct AttachmentFlow {
    conversation: usize,
    scope: String,
    epoch: u64,
    stage: Stage,
}
impl AttachmentFlow {
    fn current(&self, app: &Studio) -> bool {
        self.epoch == app.chat.epoch
            && self.conversation == app.chat.active
            && self.scope == app.chat_scope()
    }
}
impl Studio {
    pub(super) fn choose_chat_attachment(&mut self, ctx: &egui::Context) {
        if self.chat.job.is_some()
            || self.chat.pending_deletion.is_some()
            || self.chat.attachment_flow.is_some()
        {
            return;
        }
        if self.chat_edit_busy() {
            self.chat.error = Some(text(ctx, "chat.finish_edit"));
            return;
        }
        let scope = self.chat_scope();
        let conversation = &self.chat.conversations[self.chat.active];
        if !conversation.scope.is_empty() && conversation.scope != scope {
            self.chat.error = Some(text(ctx, "chat.other_document"));
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                text(ctx, "file_filter.variable_data"),
                &["csv", "tsv", "txt"],
            )
            .add_filter(text(ctx, "chat.reference_images"), &["png", "jpg", "jpeg"])
            .pick_file()
        else {
            return;
        };
        self.chat.error = None;
        if self.chat.conversations[self.chat.active].scope.is_empty() {
            self.chat.conversations[self.chat.active].scope = scope.clone();
        }
        let is_image = path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
            ["png", "jpg", "jpeg"]
                .iter()
                .any(|extension| s.eq_ignore_ascii_case(extension))
        });
        let stage = if is_image {
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let (sender, receiver) = mpsc::sync_channel(1);
            if std::thread::Builder::new()
                .name("sparkline-chat-image".into())
                .spawn(move || {
                    let result =
                        crate::assistant::image_attachment::ImageAttachment::read(&path, &stop)
                            .map(Attached::Image);
                    let _ = sender.send(result);
                })
                .is_err()
            {
                self.chat.error = Some(text(ctx, "generator.worker_stopped"));
                return;
            }
            Stage::Admitting(Admission { cancel, receiver })
        } else {
            Stage::Review(dataset_import::Review::new(path))
        };
        self.chat.attachment_flow = Some(AttachmentFlow {
            conversation: self.chat.active,
            scope,
            epoch: self.chat.epoch,
            stage,
        });
        ctx.request_repaint();
    }

    pub(super) fn remove_chat_attachment(&mut self, index: usize) {
        let conversation = &mut self.chat.conversations[self.chat.active];
        if index < conversation.attachments.len() {
            let mut attachments = conversation.attachments.as_ref().clone();
            attachments.remove(index);
            conversation.attachments = Arc::new(attachments);
        } else {
            let index = index - conversation.attachments.len();
            if index >= conversation.images.len() {
                return;
            }
            let mut images = conversation.images.as_ref().clone();
            let removed = images.remove(index);
            self.chat.image_textures.remove(removed.id());
            conversation.images = Arc::new(images);
        }
        self.chat.job = None;
        self.chat.pending_deletion = None;
        self.chat.attachment_flow = None;
        self.chat.retry = None;
        self.chat.error = None;
    }

    pub(super) fn poll_chat_attachment(&mut self, ctx: &egui::Context) {
        let Some(mut flow) = self.chat.attachment_flow.take() else {
            return;
        };
        if !flow.current(self) {
            self.chat.error = Some(text(ctx, "chat.stale"));
            return;
        }
        match &mut flow.stage {
            Stage::Review(review) => match review.show(ctx) {
                dataset_import::Action::None => {}
                dataset_import::Action::Cancel => return,
                dataset_import::Action::Accept(candidate) => {
                    let cancel = Arc::new(AtomicBool::new(false));
                    let stop = cancel.clone();
                    let (sender, receiver) = mpsc::sync_channel(1);
                    let result = std::thread::Builder::new()
                        .name("sparkline-chat-data".into())
                        .spawn(move || {
                            let result = DatasetAttachment::from_dataset(
                                &candidate.display_name,
                                candidate.original_bytes,
                                candidate.encoding,
                                candidate.delimiter,
                                candidate.dataset,
                                &stop,
                            );
                            let _ = sender.send(result.map(Attached::Dataset));
                        });
                    if result.is_err() {
                        self.chat.error = Some(text(ctx, "generator.worker_stopped"));
                        return;
                    }
                    flow.stage = Stage::Admitting(Admission { cancel, receiver });
                    ctx.request_repaint();
                }
            },
            Stage::Admitting(job) => match job.receiver.try_recv() {
                Ok(Ok(attachment)) => {
                    let conversation = &mut self.chat.conversations[flow.conversation];
                    match attachment {
                        Attached::Dataset(attachment) => {
                            let mut attachments = conversation.attachments.as_ref().clone();
                            attachments.push(attachment);
                            conversation.attachments = Arc::new(attachments);
                        }
                        Attached::Image(image) => {
                            let total = conversation
                                .images
                                .iter()
                                .map(|i| i.bytes().len() as u64)
                                .sum::<u64>()
                                + image.bytes().len() as u64;
                            if total > crate::image_tools::MAX_EMBEDDED_ASSET_BYTES {
                                self.chat.error = Some(text(ctx, "chat.image_memory"));
                                return;
                            }
                            let mut images = conversation.images.as_ref().clone();
                            images.push(image);
                            conversation.images = Arc::new(images);
                        }
                    }
                    if conversation.scope.is_empty() {
                        conversation.scope = flow.scope;
                    }
                    self.chat.retry = None;
                    self.chat.error = None;
                    ctx.request_repaint();
                    return;
                }
                Ok(Err(error)) => {
                    self.chat.error = Some(error);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.chat.error = Some(text(ctx, "generator.worker_stopped"));
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    let mut cancel = false;
                    let modal = egui::Modal::new(egui::Id::new("chat-attachment-admission"))
                        .frame(crate::app::form_controls::dialog_frame(ctx))
                        .show(ctx, |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(text(ctx, "chat.attachment_preparing"));
                            });
                            cancel = ui.button(text(ctx, "cancel")).clicked();
                        });
                    if cancel
                        || modal.should_close()
                        || ctx.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        return;
                    }
                }
            },
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
        self.chat.attachment_flow = Some(flow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::dataset_attachment::DatasetEncoding;
    fn attachment() -> DatasetAttachment {
        DatasetAttachment::admit(
            "data.csv",
            b"Code\n0007",
            DatasetEncoding::Utf8,
            ',',
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    fn completed(app: &Studio) -> (AttachmentFlow, Arc<AtomicBool>) {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .send(Ok(Attached::Dataset(attachment())))
            .unwrap_or_else(|_| panic!("test receiver disconnected"));
        let cancel = Arc::new(AtomicBool::new(false));
        (
            AttachmentFlow {
                conversation: app.chat.active,
                scope: app.chat_scope(),
                epoch: app.chat.epoch,
                stage: Stage::Admitting(Admission {
                    cancel: cancel.clone(),
                    receiver,
                }),
            },
            cancel,
        )
    }
    #[test]
    fn current_admission_only_attaches_data_without_document_or_history_changes() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let revision = app.revision;
        let (flow, _) = completed(&app);
        app.chat.attachment_flow = Some(flow);
        app.poll_chat_attachment(&ctx);
        assert!(app.chat.attachment_flow.is_none());
        assert_eq!(app.chat.conversations[0].attachments.len(), 1);
        assert_eq!(
            app.chat.conversations[0].attachments[0].dataset().rows[0].values,
            ["0007"]
        );
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn late_candidate_cannot_attach_after_epoch_or_conversation_changes() {
        for changed_conversation in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let (flow, cancel) = completed(&app);
            app.chat.attachment_flow = Some(flow);
            if changed_conversation {
                app.chat.conversations.push(Default::default());
                app.chat.active = 1;
            } else {
                app.chat.epoch += 1;
            }
            app.poll_chat_attachment(&ctx);
            assert!(cancel.load(Ordering::Acquire));
            assert!(app
                .chat
                .conversations
                .iter()
                .all(|c| c.attachments.is_empty()));
            assert!(app.chat.attachment_flow.is_none());
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn removal_keeps_other_attachments_and_cancels_pending_admission_without_drawing_edits() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = attachment();
        let id = first.id().to_owned();
        app.chat.conversations[0].attachments = Arc::new(vec![first, attachment()]);
        let (flow, cancel) = completed(&app);
        app.chat.attachment_flow = Some(flow);
        let before = app.doc.clone();
        app.remove_chat_attachment(1);
        assert_eq!(app.chat.conversations[0].attachments.len(), 1);
        assert_eq!(app.chat.conversations[0].attachments[0].id(), id);
        assert!(cancel.load(Ordering::Acquire));
        assert!(app.chat.attachment_flow.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn image_admission_removal_and_document_change_preserve_drawing() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let (mut flow, _) = completed(&app);
        let (sender, receiver) = mpsc::channel();
        let image = crate::assistant::image_attachment::fixture();
        let id = image.id().to_owned();
        sender
            .send(Ok(Attached::Image(image)))
            .unwrap_or_else(|_| panic!("receiver"));
        flow.stage = Stage::Admitting(Admission {
            cancel: Arc::new(AtomicBool::new(false)),
            receiver,
        });
        app.chat.attachment_flow = Some(flow);
        app.poll_chat_attachment(&ctx);
        assert_eq!(app.chat.conversations[0].images[0].id(), id);
        assert_eq!(app.chat.conversations[0].attachment_ids(), [id]);
        app.remove_chat_attachment(0);
        assert!(app.chat.conversations[0].images.is_empty());
        app.chat.conversations[0].images =
            Arc::new(vec![crate::assistant::image_attachment::fixture()]);
        app.chat.reset_document();
        assert!(app.chat.conversations.iter().all(|c| c.images.is_empty()));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn unsupported_image_send_preserves_draft_and_does_not_start_a_job() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.chat.connection_id = "chat-claude".into();
        let conversation = &mut app.chat.conversations[0];
        conversation.images = Arc::new(vec![crate::assistant::image_attachment::fixture()]);
        conversation.draft = "Draw this reference".into();
        conversation.disclosure = true;
        app.send_chat(&ctx);
        assert!(app.chat.job.is_none());
        assert!(app.chat.error.is_some());
        assert_eq!(app.chat.conversations[0].draft, "Draw this reference");
        assert!(app.chat.conversations[0].messages.is_empty());
    }
}
