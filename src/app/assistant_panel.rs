//! SparkLine guide dialog and publication of assistant-prepared documents.

use super::Studio;
use crate::assistant::{help_catalog, AssistantLanguage};
use crate::preferences::LanguagePreference;
use eframe::egui;

fn guide_language(preference: LanguagePreference) -> AssistantLanguage {
    match preference {
        LanguagePreference::Italian => AssistantLanguage::Italian,
        LanguagePreference::English => AssistantLanguage::English,
        LanguagePreference::System => {
            if std::env::var("LANG")
                .unwrap_or_default()
                .to_lowercase()
                .starts_with("it")
            {
                AssistantLanguage::Italian
            } else {
                AssistantLanguage::English
            }
        }
    }
}

impl Studio {
    pub(super) fn open_help_panel(&mut self) {
        self.help_open = true;
    }
    /// The SparkLine guide in its own dialog, opened from the Help menu.
    pub(super) fn help_modal(&mut self, ctx: &egui::Context) {
        if !self.help_open {
            return;
        }
        let title = super::localization::text(ctx, "menu.help_contents");
        let language = guide_language(self.preferences.display.language);
        let viewport = ctx.screen_rect().size();
        let mut close = false;
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("sparkline-help"),
            &title,
            |ui| {
                ui.set_width((viewport.x - 64.).clamp(320., 560.));
                ui.heading(&title);
                let height = (viewport.y - 230.).clamp(160., 520.);
                egui::ScrollArea::vertical()
                    .id_salt("sparkline-help-body")
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for entry in help_catalog(language) {
                            super::form_controls::section_title(ui, entry.title);
                            ui.label(entry.body);
                            ui.add_space(10.);
                        }
                    });
                close =
                    super::editor_footer::EditorFooter::below(ui, |footer, ui| footer.close(ui));
            },
        );
        if close || response.should_close() {
            self.help_open = false;
        }
    }

    pub(super) fn publish_assistant_document(
        &mut self,
        document: crate::document::Document,
        selection: Option<Vec<u64>>,
    ) -> Result<bool, String> {
        document.validate()?;
        if document == self.doc {
            if let Some(ids) = selection {
                self.set_direct_selection(&ids);
            }
            return Ok(true);
        }
        let owner_changed = self.doc.active_job != document.active_job
            || self.doc.active_page != document.active_page;
        let before = std::mem::replace(&mut self.doc, document);
        let changed = self.commit_change(before);
        if changed {
            if owner_changed {
                self.fit = true;
            }
            if let Some(ids) = selection {
                self.set_direct_selection(&ids);
            }
            self.prune_hidden_selection();
        }
        Ok(changed)
    }

    fn set_direct_selection(&mut self, ids: &[u64]) {
        self.selection.clear();
        self.selection.extend(ids.iter().copied());
        self.selected = ids.first().copied();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_page_activation_fits_new_owner_and_same_page_edits_preserve_camera() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc = crate::document::Document::default();
        let id = app.doc.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        app.fit = false;
        let mut next = app.doc.clone();
        let page = next
            .add_page(next.active_job, "Generated", [120., 100.], [320., 0.])
            .unwrap();
        next.set_active_page(page).unwrap();
        assert!(app.publish_assistant_document(next, None).unwrap());
        assert!(app.fit);
        assert_eq!(app.history.undo.len(), 1);
        app.fit = false;
        let mut next = app.doc.clone();
        next.objects.iter_mut().find(|o| o.id == id).unwrap().name = "Same owner edit".into();
        assert!(app.publish_assistant_document(next.clone(), None).unwrap());
        assert!(!app.fit);
        app.publish_assistant_document(next, None).unwrap();
        assert!(!app.fit);
        assert_eq!(app.history.undo.len(), 2);
    }
}
