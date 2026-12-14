//! Background-owned artwork clipboard. The OS receives only an opaque session marker.
use super::*;
use crate::artwork_clipboard::Snapshot;
use crate::document::ArtworkLocation;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Copy,
    Cut,
    Paste,
}

enum Output {
    Captured(Arc<Snapshot>, Option<crate::commands::Proposal>, String),
    Pasted(crate::commands::Proposal),
}

struct Work {
    revision: u64,
    owner: ArtworkLocation,
    selection: Vec<u64>,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Output, String>>,
}
impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Clipboard {
    snapshot: Option<Arc<Snapshot>>,
    marker: Option<String>,
    work: Option<Work>,
}

impl Clipboard {
    pub(super) fn busy(&self) -> bool {
        self.work.is_some()
    }
    pub(super) fn has_artwork(&self) -> bool {
        self.snapshot.is_some()
    }
}

impl Studio {
    /// Text SparkLine put on the system clipboard for its own artwork.
    pub(super) fn artwork_clipboard_marker(&self) -> Option<String> {
        self.artwork_clipboard.marker.clone()
    }
    pub(super) fn cancel_artwork_clipboard(&mut self) {
        self.artwork_clipboard.work = None;
    }
    pub(super) fn start_artwork_clipboard(
        &mut self,
        ctx: &egui::Context,
        operation: Operation,
    ) -> bool {
        if self.artwork_clipboard.busy() || self.machine_busy() {
            return false;
        }
        let marker = match operation {
            Operation::Copy | Operation::Cut => {
                let mut nonce = [0u8; 24];
                if let Err(error) = getrandom::fill(&mut nonce) {
                    self.fail_notice("clipboard.entropy_failed", error.to_string());
                    return false;
                }
                format!(
                    "sparkline-artwork-v1:{}",
                    nonce.iter().map(|n| format!("{n:02x}")).collect::<String>()
                )
            }
            Operation::Paste => String::new(),
        };
        let scope = self.current_group_scope();
        let document = self.doc.clone();
        let ids = self.selected_ids();
        let selection = ids.clone();
        let owner = self.editing_location();
        let snapshot = self.artwork_clipboard.snapshot.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| match operation {
                Operation::Copy | Operation::Cut => {
                    let snapshot = if scope.is_some() {
                        crate::artwork_clipboard::capture_in(
                            &document,
                            &ids,
                            scope,
                            &worker_cancel,
                        )?
                    } else {
                        crate::artwork_clipboard::capture(&document, &ids, &worker_cancel)?
                    };
                    let cut = if matches!(operation, Operation::Cut) {
                        if snapshot.ids().len() != ids.len() {
                            return Err("Select every grouped or linked source and result together before cutting".into());
                        }
                        Some(crate::commands::propose(
                            &document,
                            snapshot.ids(),
                            crate::commands::ArtworkCommand::Delete,
                        )?)
                    } else {
                        None
                    };
                    Ok(Output::Captured(Arc::new(snapshot), cut, marker))
                }
                Operation::Paste => {
                    let snapshot = snapshot.ok_or("Copy artwork first")?;
                    crate::artwork_clipboard::paste(
                        &document,
                        &snapshot,
                        owner,
                        [5., 5.],
                        &worker_cancel,
                    )
                    .map(Output::Pasted)
                }
            })();
            if !worker_cancel.load(Ordering::Relaxed) {
                let _ = tx.send(result);
            }
        });
        self.artwork_clipboard.work = Some(Work {
            revision: self.revision,
            owner,
            selection,
            cancel,
            rx,
        });
        self.notice = localization::text(ctx, "clipboard.working");
        ctx.request_repaint();
        true
    }

    pub(super) fn poll_artwork_clipboard(&mut self, ctx: &egui::Context) {
        let Some(work) = &self.artwork_clipboard.work else {
            return;
        };
        let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if escape
            || work.revision != self.revision
            || work.owner != self.editing_location()
            || work.selection != self.selected_ids()
            || self.machine_busy()
            || !self.selection_transform_available()
            || self.project_io.is_busy()
            || self.close_origin.is_some()
            || ctx.input(|i| i.viewport().close_requested())
        {
            self.artwork_clipboard.work = None;
            self.notice = localization::text(ctx, "clipboard.cancelled");
            return;
        }
        let result = match work.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("Artwork clipboard worker stopped".into()),
        };
        self.artwork_clipboard.work = None;
        match result {
            Ok(Output::Captured(snapshot, cut, marker)) => {
                if let Some(proposal) = cut {
                    if !self.adopt_clipboard_proposal(proposal) {
                        return;
                    }
                }
                self.artwork_clipboard.snapshot = Some(snapshot);
                self.artwork_clipboard.marker = Some(marker.clone());
                ctx.copy_text(marker);
                self.notice = localization::text(ctx, "clipboard.copied");
            }
            Ok(Output::Pasted(proposal)) => {
                if self.adopt_clipboard_proposal(proposal) {
                    self.notice = localization::text(ctx, "clipboard.pasted");
                }
            }
            Err(error) => {
                self.fail_notice("clipboard.operation_failed", error);
            }
        }
    }

    fn adopt_clipboard_proposal(&mut self, proposal: crate::commands::Proposal) -> bool {
        let before = std::mem::replace(&mut self.doc, proposal.document);
        let changed = before != self.doc;
        if !self.commit_change(before) {
            if changed {
                let detail = self.notice.clone();
                self.fail_notice("clipboard.adoption_failed", detail);
            }
            return false;
        }
        self.selection = proposal.selection.into_iter().collect();
        self.selected = self.selection.first().copied();
        true
    }

    /// Run before canvas keyboard shortcuts, but never consume text-editor clipboard events.
    pub(super) fn artwork_clipboard_events(&mut self, ctx: &egui::Context) {
        use super::menu_commands::document_actions::{definition, Admission};
        use crate::native_menu::Action;
        if !self.artwork_clipboard_input_available(ctx) {
            return;
        }
        let text_selected = egui::text_selection::LabelSelectionState::load(ctx).has_selection();
        let events = ctx.input_mut(|i| {
            let mut events = Vec::new();
            i.events.retain(|event| {
                if text_selected && matches!(event, egui::Event::Copy | egui::Event::Cut) {
                    return true;
                }
                if matches!(
                    event,
                    egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)
                ) {
                    events.push(event.clone());
                    false
                } else {
                    true
                }
            });
            events
        });
        for event in events {
            match event {
                egui::Event::Copy => {
                    self.dispatch_menu(ctx, Action::Copy);
                }
                egui::Event::Cut => {
                    self.dispatch_menu(ctx, Action::Cut);
                }
                egui::Event::Paste(text) => {
                    if self.artwork_clipboard.marker.as_deref() != Some(text.as_str()) {
                        // Not SparkLine artwork: files, a picture or SVG text
                        // may still be importable.
                        self.request_system_paste(ctx);
                        continue;
                    }
                    if self
                        .document_actions(ctx)
                        .admission(definition(Action::Paste).unwrap())
                        == Admission::Document
                    {
                        self.start_artwork_clipboard(ctx, Operation::Paste);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_menu::Action;
    use crate::preferences::LanguagePreference;
    fn fixture() -> (egui::Context, Studio) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Copy me", Geometry::Rectangle, [10., 20.], [30., 40.]);
        app.select_single(Some(id));
        app.saved = app.doc.clone();
        let _ = ctx.run(Default::default(), |_| {});
        (ctx, app)
    }
    fn wait(ctx: &egui::Context, app: &mut Studio) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.artwork_clipboard.busy() && std::time::Instant::now() < deadline {
            app.poll_artwork_clipboard(ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!app.artwork_clipboard.busy());
    }
    fn paste(ctx: &egui::Context, app: &mut Studio, text: String) {
        ctx.input_mut(|i| i.events.push(egui::Event::Paste(text)));
        app.artwork_clipboard_events(ctx);
        wait(ctx, app);
    }
    #[test]
    fn copy_cut_paste_and_undo_use_the_same_atomic_authority() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::Copy));
        wait(&ctx, &mut app);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let marker = app.artwork_clipboard.marker.clone().unwrap();
        paste(&ctx, &mut app, marker.clone());
        assert_eq!(app.doc.objects.len(), 2);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.select_single(Some(1));
        assert!(app.dispatch_menu(&ctx, Action::Cut));
        wait(&ctx, &mut app);
        assert!(app.doc.objects.is_empty());
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        let marker = app.artwork_clipboard.marker.clone().unwrap();
        paste(&ctx, &mut app, marker);
        assert_eq!(app.doc.objects.len(), 2);
    }
    #[test]
    fn stale_cancelled_and_foreign_pastes_cannot_publish_or_replace_buffer() {
        let (ctx, mut app) = fixture();
        app.dispatch_menu(&ctx, Action::Copy);
        wait(&ctx, &mut app);
        let marker = app.artwork_clipboard.marker.clone();
        let before = app.doc.clone();
        paste(&ctx, &mut app, "unrelated clipboard".into());
        assert_eq!(app.doc, before);
        app.dispatch_menu(&ctx, Action::Cut);
        app.select_single(None);
        wait(&ctx, &mut app);
        assert_eq!(app.doc, before);
        assert_eq!(app.artwork_clipboard.marker, marker);
        app.select_single(Some(1));
        app.dispatch_menu(&ctx, Action::Cut);
        app.changed();
        wait(&ctx, &mut app);
        assert_eq!(app.doc, before);
        assert_eq!(app.artwork_clipboard.marker, marker);
        app.dispatch_menu(&ctx, Action::Cut);
        app.activate_tool(Tool::Pan);
        assert!(!app.artwork_clipboard.busy());
        assert_eq!(app.doc, before);
    }

    #[test]
    fn worker_failure_is_localized_and_preserves_document_and_buffer() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let (ctx, mut app) = fixture();
            app.preferences.display.language = language;
            let before = app.doc.clone();
            let (tx, rx) = mpsc::channel();
            tx.send(Err("synthetic exact clipboard detail".into()))
                .unwrap();
            app.artwork_clipboard.work = Some(Work {
                revision: app.revision,
                owner: app.editing_location(),
                selection: app.selected_ids(),
                cancel: Arc::new(AtomicBool::new(false)),
                rx,
            });

            app.poll_artwork_clipboard(&ctx);

            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(!app.artwork_clipboard.has_artwork());
            assert_eq!(app.notice, app.notice_text("clipboard.operation_failed"));
            assert!(app.has_notice_details());
        }
    }
    #[test]
    fn selected_label_retains_copy_events_without_stealing_artwork_paste() {
        let (ctx, mut app) = fixture();
        let mut rect = egui::Rect::NOTHING;
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rect = ui
                            .add(egui::Label::new("Select this chat answer").selectable(true))
                            .rect;
                    });
                },
            );
            rect
        };
        let rect = frame(vec![]);
        let start = rect.left_center() + egui::vec2(2., 0.);
        let end = start + egui::vec2(45., 0.);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(start), press(start, true)]);
        frame(vec![egui::Event::PointerMoved(end)]);
        frame(vec![press(end, false)]);
        assert!(egui::text_selection::LabelSelectionState::load(&ctx).has_selection());
        ctx.input_mut(|i| {
            i.events = vec![egui::Event::Copy, egui::Event::Paste("plain text".into())]
        });
        app.artwork_clipboard_events(&ctx);
        assert!(ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))));
        assert!(!ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))));
        assert!(!app.artwork_clipboard.has_artwork());
        assert_eq!(app.doc, app.saved);
    }

    #[test]
    fn modal_and_text_clipboard_events_remain_owned_by_their_editor() {
        let (ctx, mut app) = fixture();
        app.about_open = true;
        ctx.input_mut(|i| i.events.push(egui::Event::Paste("table\tdata".into())));
        app.artwork_clipboard_events(&ctx);
        assert!(ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))));
        app.about_open = false;
        let id = egui::Id::new("clipboard-text");
        egui::text_edit::TextEditState::default().store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        app.artwork_clipboard_events(&ctx);
        assert!(ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))));
        assert!(!app.artwork_clipboard.has_artwork());
    }
    #[test]
    fn clipboard_survives_project_replacement_without_live_source_aliases() {
        let (ctx, mut app) = fixture();
        app.dispatch_menu(&ctx, Action::Copy);
        wait(&ctx, &mut app);
        let marker = app.artwork_clipboard.marker.clone().unwrap();
        app.adopt_project(Document::default(), None);
        paste(&ctx, &mut app, marker);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.doc.objects[0].origin, [10., 20.]);
        assert_eq!(app.doc.objects[0].placement.matrix[4..], [5., 5.]);
        assert_eq!(app.history.undo.len(), 1);
    }
    #[test]
    fn cut_does_not_silently_remove_unselected_linked_companions() {
        let (ctx, mut app) = fixture();
        let proposal = crate::linked_artwork::create_in_document(
            &app.doc,
            1,
            crate::linked_artwork::LinkKind::Clone,
            [20., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        app.doc = proposal.document;
        app.select_single(Some(1));
        let before = app.doc.clone();
        app.dispatch_menu(&ctx, Action::Copy);
        wait(&ctx, &mut app);
        assert!(app.artwork_clipboard.has_artwork());
        let marker = app.artwork_clipboard.marker.clone();
        app.dispatch_menu(&ctx, Action::Cut);
        wait(&ctx, &mut app);
        assert_eq!(app.doc, before);
        assert_eq!(app.artwork_clipboard.marker, marker);
        assert!(app.history.undo.is_empty());
    }
}
