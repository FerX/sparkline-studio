//! Generated image presentation and canonical, revision-checked native insertion.
use super::{text, Studio};
use crate::assistant::{
    application::{ApplicationRuntime, ApplicationStep, EntityRef},
    generated_media::{GeneratedImage, StoredImage},
};
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Default)]
pub(in crate::app) struct MediaState {
    preview: Option<GeneratedImage>,
    dialog: Option<InsertDialog>,
    job: Option<InsertJob>,
}
struct InsertDialog {
    asset: GeneratedImage,
    page: u64,
    layer: u64,
    width: f64,
    height: f64,
    lock: bool,
}
struct InsertJob {
    epoch: u64,
    revision: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<crate::assistant::application::ApplicationProposal, String>>,
}
impl Drop for InsertJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
pub(in crate::app) enum Action {
    View(GeneratedImage),
    Reference(GeneratedImage),
    Vector(GeneratedImage),
    Insert(GeneratedImage),
}
impl MediaState {
    pub(in crate::app) fn modal(&self) -> bool {
        self.dialog.is_some()
    }
    pub(in crate::app) fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub(in crate::app) fn cancel(&self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
    }
}
pub(super) fn paint(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    stored: &StoredImage,
    textures: &mut std::collections::HashMap<String, egui::TextureHandle>,
    busy: bool,
) -> Option<Action> {
    let Some(asset) = stored.asset.as_ref() else {
        ui.label(text(ctx, "chat.media.unavailable"));
        return None;
    };
    let texture = texture(ctx, textures, asset);
    let native = texture.size_vec2();
    let scale = (ui.available_width() / native.x)
        .min(210. / native.y)
        .min(1.);
    let mut action = None;
    if ui
        .add(egui::Image::new((texture.id(), native * scale)).sense(egui::Sense::click()))
        .on_hover_text(text(ctx, "chat.media.view"))
        .clicked()
    {
        action = Some(Action::View(asset.clone()));
    }
    ui.label(
        egui::RichText::new(format!(
            "{} · {} × {} px",
            asset.image.extension().to_ascii_uppercase(),
            asset.image.dimensions[0],
            asset.image.dimensions[1]
        ))
        .small()
        .weak(),
    );
    ui.horizontal_wrapped(|ui| {
        if ui.small_button(text(ctx, "chat.media.view")).clicked() {
            action = Some(Action::View(asset.clone()));
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(text(ctx, "chat.media.reference")).small(),
            )
            .clicked()
        {
            action = Some(Action::Reference(asset.clone()));
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(text(ctx, "chat.media.vector")).small(),
            )
            .clicked()
        {
            action = Some(Action::Vector(asset.clone()));
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(text(ctx, "chat.media.insert")).small(),
            )
            .clicked()
        {
            action = Some(Action::Insert(asset.clone()));
        }
    });
    action
}
fn texture<'a>(
    ctx: &egui::Context,
    textures: &'a mut std::collections::HashMap<String, egui::TextureHandle>,
    asset: &GeneratedImage,
) -> &'a egui::TextureHandle {
    let key = format!("generated-{}", asset.image.id());
    textures.entry(key.clone()).or_insert_with(|| {
        ctx.load_texture(
            key,
            egui::ColorImage::from_rgba_unmultiplied(
                [
                    asset.preview.width() as usize,
                    asset.preview.height() as usize,
                ],
                asset.preview.as_raw(),
            ),
            egui::TextureOptions::LINEAR,
        )
    })
}
impl Studio {
    pub(in crate::app) fn generated_media_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::View(asset) => self.chat.media.preview = Some(asset),
            Action::Reference(asset) => {
                if self.chat.job.is_some() || self.chat.media.busy() {
                    return;
                }
                let conversation = &mut self.chat.conversations[self.chat.active];
                if !conversation
                    .images
                    .iter()
                    .any(|image| image.file_digest() == asset.image.file_digest())
                {
                    Arc::make_mut(&mut conversation.images).push(asset.image);
                    conversation.disclosure = false;
                }
                self.chat.history.changed();
                self.notice = text(ctx, "chat.media.reference_ready");
            }
            Action::Vector(asset) => {
                if self.chat_owns_project_input() {
                    return;
                }
                self.generated_media_action(ctx, Action::Reference(asset));
                let conversation = &mut self.chat.conversations[self.chat.active];
                if !conversation.draft.trim().is_empty() {
                    conversation.draft.push_str("\n\n");
                }
                conversation
                    .draft
                    .push_str(&text(ctx, "chat.media.vector_request"));
                self.chat.history.changed();
                self.notice = text(ctx, "chat.media.vector_ready");
            }
            Action::Insert(asset) => {
                if self.chat_edit_busy() || self.chat.job.is_some() || self.chat.media.busy() {
                    self.chat.error = Some(text(ctx, "chat.finish_edit"));
                    return;
                }
                let Some(page) = self.doc.pages.iter().find(|p| p.id == self.doc.active_page)
                else {
                    return;
                };
                let Some(layer) = self
                    .doc
                    .layers
                    .iter()
                    .find(|l| {
                        l.job_id == page.job_id
                            && self
                                .doc
                                .jobs
                                .iter()
                                .any(|j| j.id == page.job_id && j.active_layer == l.id)
                    })
                    .or_else(|| self.doc.layers.iter().find(|l| l.job_id == page.job_id))
                else {
                    return;
                };
                let width = (page.size[0] * 0.5).min(100.);
                self.chat.media.dialog = Some(InsertDialog {
                    height: width * f64::from(asset.image.dimensions[1])
                        / f64::from(asset.image.dimensions[0]),
                    width,
                    asset,
                    page: page.id,
                    layer: layer.id,
                    lock: true,
                });
            }
        }
    }
    pub(in crate::app) fn show_generated_media_windows(&mut self, ctx: &egui::Context) {
        if let Some(asset) = self.chat.media.preview.clone() {
            let mut open = true;
            egui::Window::new(text(ctx, "chat.media.preview"))
                .id(egui::Id::new("generated-image-preview"))
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    let tex = texture(ctx, &mut self.chat.image_textures, &asset);
                    let size = tex.size_vec2();
                    let screen = ctx.screen_rect().size();
                    let scale = (screen.x * 0.7 / size.x)
                        .min(screen.y * 0.65 / size.y)
                        .min(1.);
                    ui.image((tex.id(), size * scale));
                });
            if !open {
                self.chat.media.preview = None;
            }
        }
        let Some(mut dialog) = self.chat.media.dialog.take() else {
            return;
        };
        let mut insert = false;
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("generated-image-insert")).show(ctx, |ui| {
            ui.set_min_width(340.);
            ui.heading(text(ctx, "chat.media.insert"));
            let previous = dialog.page;
            egui::ComboBox::from_id_salt("generated-page")
                .selected_text(
                    self.doc
                        .pages
                        .iter()
                        .find(|p| p.id == dialog.page)
                        .map_or("Page", |p| p.name.as_str()),
                )
                .show_ui(ui, |ui| {
                    for page in &self.doc.pages {
                        ui.selectable_value(&mut dialog.page, page.id, &page.name);
                    }
                });
            if previous != dialog.page {
                if let Some(page) = self.doc.pages.iter().find(|p| p.id == dialog.page) {
                    if let Some(layer) = self.doc.layers.iter().find(|l| l.job_id == page.job_id) {
                        dialog.layer = layer.id;
                    }
                }
            }
            let page = self.doc.pages.iter().find(|p| p.id == dialog.page);
            egui::ComboBox::from_id_salt("generated-layer")
                .selected_text(
                    self.doc
                        .layers
                        .iter()
                        .find(|l| l.id == dialog.layer)
                        .map_or("Layer", |l| l.name.as_str()),
                )
                .show_ui(ui, |ui| {
                    for layer in &self.doc.layers {
                        if page.is_some_and(|p| p.job_id == layer.job_id) {
                            ui.selectable_value(&mut dialog.layer, layer.id, &layer.name);
                        }
                    }
                });
            ui.horizontal(|ui| {
                ui.label(text(ctx, "chat.media.width"));
                let old = dialog.width;
                if ui
                    .add(
                        egui::DragValue::new(&mut dialog.width)
                            .speed(0.1)
                            .suffix(" mm"),
                    )
                    .changed()
                    && dialog.lock
                    && old > 0.
                {
                    dialog.height *= dialog.width / old;
                }
                ui.label(text(ctx, "chat.media.height"));
                let old = dialog.height;
                if ui
                    .add(
                        egui::DragValue::new(&mut dialog.height)
                            .speed(0.1)
                            .suffix(" mm"),
                    )
                    .changed()
                    && dialog.lock
                    && old > 0.
                {
                    dialog.width *= dialog.height / old;
                }
            });
            ui.checkbox(&mut dialog.lock, text(ctx, "chat.media.lock"));
            ui.label(egui::RichText::new(text(ctx, "chat.media.placement")).small());
            if page.is_some_and(|p| dialog.width > p.size[0] || dialog.height > p.size[1]) {
                ui.label(text(ctx, "chat.media.outside"));
            }
            ui.horizontal(|ui| {
                if ui.button(text(ctx, "cancel")).clicked() {
                    close = true;
                }
                let valid = dialog.width.is_finite()
                    && dialog.height.is_finite()
                    && dialog.width > 0.
                    && dialog.height > 0.
                    && page.is_some();
                if ui
                    .add_enabled(valid, egui::Button::new(text(ctx, "chat.media.insert")))
                    .clicked()
                {
                    insert = true;
                }
            });
        });
        if response.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if insert {
            let document = self.doc.clone();
            let revision = self.revision;
            let epoch = self.chat.epoch;
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            match std::thread::Builder::new()
                .name("sparkline-generated-image-insert".into())
                .spawn(move || {
                    let result = prepare_insert(
                        &document,
                        &dialog.asset,
                        dialog.page,
                        dialog.layer,
                        [dialog.width, dialog.height],
                        &flag,
                    );
                    let _ = tx.send(result);
                }) {
                Ok(_) => {
                    self.chat.media.job = Some(InsertJob {
                        epoch,
                        revision,
                        cancel,
                        rx,
                    })
                }
                Err(_) => self.chat.error = Some(text(ctx, "chat.media.insert_failed")),
            }
        } else if !close {
            self.chat.media.dialog = Some(dialog);
        }
    }
    pub(in crate::app) fn poll_generated_image_insert(&mut self, ctx: &egui::Context) {
        let Some(job) = self.chat.media.job.as_mut() else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(v) => Some(v),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err("Image insertion worker stopped".into())),
        };
        let Some(result) = result else {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
            return;
        };
        let job = self.chat.media.job.take().unwrap();
        if job.epoch != self.chat.epoch
            || job.revision != self.revision
            || job.cancel.load(Ordering::Acquire)
        {
            self.chat.error = Some(text(ctx, "chat.media.stale"));
            return;
        }
        match result {
            Ok(proposal) => {
                match self.publish_assistant_document(proposal.document, proposal.selection) {
                    Ok(_) => self.notice = text(ctx, "chat.media.inserted"),
                    Err(error) => self.chat.error = Some(error),
                }
            }
            Err(error) => self.chat.error = Some(error),
        }
    }
}
pub(super) fn prepare_insert(
    document: &crate::document::Document,
    asset: &GeneratedImage,
    page: u64,
    layer: u64,
    size: [f64; 2],
    cancel: &AtomicBool,
) -> Result<crate::assistant::application::ApplicationProposal, String> {
    let owner = document
        .pages
        .iter()
        .find(|p| p.id == page)
        .ok_or("Image destination Page no longer exists")?;
    let origin = [
        (owner.size[0] - size[0]) / 2.,
        (owner.size[1] - size[1]) / 2.,
    ];
    let step = ApplicationStep::ImportImageAttachment {
        attachment_id: asset.image.id().into(),
        name: "Generated image".into(),
        page: EntityRef::Id(page),
        layer: EntityRef::Id(layer),
        origin_mm: origin,
        size_mm: size,
        bind_as: "generated_image".into(),
    };
    let runtime = ApplicationRuntime {
        images: std::slice::from_ref(&asset.image),
        materials: None,
        document_id: "generated-image-insert",
        revision: 0,
        generation: 0,
        nesting: None,
    };
    crate::assistant::application::prepare_with_runtime(
        document,
        &[step],
        cancel,
        None,
        None,
        &[],
        Some(&runtime),
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vector_request_keeps_draft_original_reference_and_document() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.chat.conversations[0].draft = "Width80mm; outline only".into();
        let asset = crate::assistant::generated_media::tests::asset();
        app.generated_media_action(&ctx, Action::Vector(asset.clone()));
        let conversation = &app.chat.conversations[0];
        assert!(conversation
            .draft
            .starts_with("Width80mm; outline only\n\n"));
        assert!(conversation.draft.contains("SVG"));
        assert_eq!(conversation.images[0].bytes(), asset.image.bytes());
        assert_eq!(app.doc, before);
        assert!(app.chat.job.is_none());
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn native_insertion_preserves_original_pixels_peers_page_and_exact_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.add(
            "Peer",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let before = app.doc.clone();
        let asset = crate::assistant::generated_media::tests::asset();
        let cancel = AtomicBool::new(false);
        let page = app.doc.active_page;
        let layer = app.doc.layers[0].id;
        let proposed = prepare_insert(&app.doc, &asset, page, layer, [40., 20.], &cancel).unwrap();
        assert_eq!(proposed.document.objects[0], before.objects[0]);
        assert_eq!(proposed.document.pages, before.pages);
        assert_eq!(proposed.document.layers, before.layers);
        let object = proposed.document.objects.last().unwrap();
        assert_eq!(object.size, [40., 20.]);
        assert!(!object.processing_assigned);
        assert_eq!(
            object.imported_source.as_ref().unwrap().source_sha256,
            asset.image.file_digest()
        );
        let Some(crate::document::ContentSource::Image(source)) = &object.content_source else {
            panic!("Retained original image source required")
        };
        assert!(
            source.original.rgba.as_slice()
                == [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128]
        );
        let after = proposed.document.clone();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("generated.spark");
        crate::project_storage::save(&after, &path, None, &cancel).unwrap();
        assert_eq!(
            crate::project_storage::load(&path, &cancel)
                .unwrap()
                .document,
            after
        );

        app.publish_assistant_document(proposed.document, proposed.selection)
            .unwrap();
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
        for size in [[0., 20.], [f64::NAN, 20.]] {
            assert!(prepare_insert(&before, &asset, page, layer, size, &cancel).is_err());
        }
        assert!(prepare_insert(&before, &asset, u64::MAX, layer, [40., 20.], &cancel).is_err());
        cancel.store(true, Ordering::Release);
        assert!(prepare_insert(&before, &asset, page, layer, [40., 20.], &cancel).is_err());
    }
    #[test]
    fn using_a_generated_reference_does_not_change_the_document_or_duplicate_attachments() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let asset = crate::assistant::generated_media::tests::asset();
        app.generated_media_action(&ctx, Action::Reference(asset.clone()));
        app.generated_media_action(&ctx, Action::Reference(asset.clone()));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.chat.conversations[0].images.len(), 1);
        assert_eq!(
            app.chat.conversations[0].images[0].bytes(),
            asset.image.bytes()
        );
    }
}
