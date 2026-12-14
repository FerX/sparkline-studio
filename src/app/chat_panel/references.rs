//! Composer-only selection capture; immutable native identity mappings go to the worker.
use super::Studio;
use crate::assistant::references::{insert_marker, remove_marker, Reference};
use eframe::egui;
pub(super) fn label(ctx: &egui::Context, reference: &Reference) -> String {
    crate::app::localization::text_with(
        ctx,
        "chat.reference.label",
        &[
            ("number", reference.key.trim_start_matches("ref").into()),
            ("count", reference.object_ids.len().to_string()),
        ],
    )
}
pub(super) fn tooltip(reference: &Reference) -> String {
    let mut lines: Vec<_> = reference.names.iter().take(8).cloned().collect();
    if reference.names.len() > 8 {
        lines.push(format!("… +{}", reference.names.len() - 8));
    }
    lines.join("\n")
}
impl Studio {
    pub(in crate::app) fn refresh_chat_references(&mut self) {
        let objects: std::collections::HashMap<_, _> =
            self.doc.objects.iter().map(|o| (o.id, o)).collect();
        for conversation in &mut self.chat.conversations {
            for reference in conversation
                .references
                .iter_mut()
                .chain(conversation.reference_messages.values_mut().flatten())
            {
                if reference.valid
                    && reference.epoch == self.chat.epoch
                    && reference
                        .object_ids
                        .iter()
                        .all(|id| objects.contains_key(id))
                {
                    reference.revision = self.revision;
                    reference.names = reference
                        .object_ids
                        .iter()
                        .map(|id| objects[id].name.chars().take(128).collect())
                        .collect();
                } else {
                    reference.valid = false;
                }
            }
        }
    }
    pub(in crate::app) fn capture_chat_reference(
        &mut self,
        ctx: &egui::Context,
        input: egui::Id,
        character: usize,
    ) {
        if self.chat.job.is_some() || self.chat.pending_deletion.is_some() || self.chat_edit_busy()
        {
            return;
        }
        let ids = self.selected_ids();
        let number = self.chat.conversations[self.chat.active]
            .next_reference
            .saturating_add(1);
        match Reference::capture(&self.doc, self.chat.epoch, self.revision, number, &ids) {
            Ok(reference) => {
                let conversation = &mut self.chat.conversations[self.chat.active];
                let next = insert_marker(&mut conversation.draft, character, &reference.marker());
                conversation.next_reference = number;
                conversation.references.push(reference);
                self.chat.error = None;
                if let Some(mut state) = egui::TextEdit::load_state(ctx, input) {
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(next),
                        )));
                    state.store(ctx, input);
                }
                ctx.memory_mut(|m| m.request_focus(input));
                self.chat.history.changed();
            }
            Err(error) => self.chat.error = Some(error),
        }
    }
    pub(in crate::app) fn remove_chat_reference(&mut self, index: usize) {
        if self.chat.job.is_some() {
            return;
        }
        let conversation = &mut self.chat.conversations[self.chat.active];
        if index >= conversation.references.len() {
            return;
        }
        let reference = conversation.references.remove(index);
        remove_marker(&mut conversation.draft, &reference.marker());
        self.chat.error = None;
        self.chat.history.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn several_selection_sets_become_message_pills_without_document_mutation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app.doc.add(
            "A",
            crate::document::Geometry::Rectangle,
            [1., 2.],
            [3., 4.],
        );
        let b = app.doc.add(
            "B",
            crate::document::Geometry::Rectangle,
            [10., 2.],
            [3., 4.],
        );
        let c = app
            .doc
            .add("C", crate::document::Geometry::Ellipse, [20., 2.], [3., 4.]);
        let before = app.doc.clone();
        app.chat.conversations[0].draft = "Allinea ".into();
        app.select_single(Some(a));
        app.selection.insert(b);
        app.capture_chat_reference(&ctx, egui::Id::new("reference-test"), 8);
        app.select_single(Some(c));
        let count = app.chat.conversations[0].draft.chars().count();
        app.capture_chat_reference(&ctx, egui::Id::new("reference-test"), count);
        let conversation = &app.chat.conversations[0];
        assert_eq!(conversation.references.len(), 2);
        assert_eq!(conversation.references[0].object_ids, vec![a, b]);
        assert_eq!(conversation.references[1].object_ids, vec![c]);
        assert!(conversation.draft.contains("@ref1"));
        assert!(conversation.draft.contains("@ref2"));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.chat.error = Some("Stale reference".into());
        app.remove_chat_reference(0);
        assert!(app.chat.error.is_none());
        assert_eq!(app.chat.conversations[0].references[0].key, "ref2");
        assert!(!app.chat.conversations[0].draft.contains("@ref1"));
    }
    #[test]
    fn conversation_references_survive_edits_but_never_deleted_identity_reuse() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "A",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let reference =
            Reference::capture(&app.doc, app.chat.epoch, app.revision, 1, &[id]).unwrap();
        app.chat.conversations[0]
            .reference_messages
            .insert(0, vec![reference]);
        let before = app.doc.clone();
        let mut moved = before.clone();
        moved.objects[0].origin[0] += 4.;
        app.publish_assistant_document(moved, Some(vec![id]))
            .unwrap();
        app.select_single(None);
        assert_eq!(
            app.chat.conversations[0].live_references(&app.doc, app.chat.epoch, app.revision)[0]
                .object_ids,
            vec![id]
        );
        app.undo_action();
        assert_eq!(
            app.chat.conversations[0]
                .live_references(&app.doc, app.chat.epoch, app.revision)
                .len(),
            1
        );
        let mut removed = app.doc.clone();
        removed.objects.clear();
        app.publish_assistant_document(removed, Some(vec![]))
            .unwrap();
        assert!(app.chat.conversations[0]
            .live_references(&app.doc, app.chat.epoch, app.revision)
            .is_empty());
        app.undo_action();
        assert_eq!(app.doc, before);
        assert!(app.chat.conversations[0]
            .live_references(&app.doc, app.chat.epoch, app.revision)
            .is_empty());
        app.chat.reset_document();
        assert!(app.chat.conversations[0]
            .live_references(&app.doc, app.chat.epoch, app.revision)
            .is_empty());
    }
}
