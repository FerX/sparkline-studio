//! Semantic recovery text with owner-bound, exact diagnostic evidence.
use super::*;

pub(super) struct FailureNotice {
    key: Option<&'static str>,
    summary: String,
    detail: String,
}

impl Studio {
    pub(super) fn notice_text(&self, key: &str) -> String {
        localization::text_for(
            localization::locale_for_preference(self.preferences.display.language),
            key,
        )
    }

    pub(super) fn notice_with(&self, key: &str, values: &[(&str, String)]) -> String {
        localization::text_with_for(
            localization::locale_for_preference(self.preferences.display.language),
            key,
            values,
        )
    }

    pub(super) fn report_history_page(&mut self, key: &str) {
        if self.current_notice_failure().is_some() || self.daily.error.is_some() {
            return;
        }
        if let Ok(page) = self.doc.active_page_record() {
            self.notice = self.notice_with(key, &[("page", page.name.clone())]);
        }
    }

    pub(super) fn fail_notice(&mut self, key: &'static str, detail: impl Into<String>) {
        self.diagnostics
            .record(crate::diagnostics::EventKind::Failure { key: key.into() });
        let summary = self.notice_text(key);
        self.notice = summary.clone();
        self.notice_failure = Some(FailureNotice {
            key: Some(key),
            summary,
            detail: detail.into(),
        });
    }

    pub(super) fn attach_notice_details(&mut self, detail: String) {
        if !detail.is_empty() {
            self.notice_failure = Some(FailureNotice {
                key: None,
                summary: self.notice.clone(),
                detail,
            });
        }
    }

    fn current_notice_failure(&self) -> Option<&FailureNotice> {
        self.notice_failure
            .as_ref()
            .filter(|failure| failure.summary == self.notice)
    }

    pub(super) fn rendered_notice(&self, ctx: &egui::Context) -> String {
        self.current_notice_failure().map_or_else(
            || self.notice.clone(),
            |failure| {
                failure.key.map_or_else(
                    || failure.summary.clone(),
                    |key| localization::text(ctx, key),
                )
            },
        )
    }

    #[cfg(test)]
    pub(super) fn notice_detail(&self) -> Option<&str> {
        self.current_notice_failure()
            .map(|failure| failure.detail.as_str())
    }

    pub(super) fn has_notice_details(&self) -> bool {
        self.current_notice_failure().is_some()
    }

    pub(super) fn notice_details_menu(&self, ui: &mut egui::Ui) {
        if let Some(failure) = self.current_notice_failure() {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 20.;
                ui.spacing_mut().button_padding.y = 2.;
                ui.menu_button(localization::text(ui.ctx(), "generator.details"), |ui| {
                    ui.set_min_width(280.);
                    ui.set_max_width(560.);
                    egui::ScrollArea::vertical()
                        .max_height(300.)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(&failure.detail).wrap());
                        });
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::LanguagePreference;

    #[test]
    fn current_failure_keeps_exact_detail_and_relocalizes_without_document_changes() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.preferences.display.language = LanguagePreference::English;
        let document = app.doc.clone();
        let revision = app.revision;
        let detail = "font file /tmp/è prova.ttf: glyph U+00E8 missing · 0.123456789";
        app.fail_notice("node.notice.failed", detail);
        assert_eq!(app.current_notice_failure().unwrap().detail, detail);
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            assert_eq!(
                app.rendered_notice(&ctx),
                localization::text(&ctx, "node.notice.failed")
            );
            assert!(app.has_notice_details());
            assert_eq!(app.doc, document);
            assert_eq!(app.revision, revision);
            assert!(app.history.undo.is_empty());
        }
        app.notice = "Later unrelated operation".into();
        assert!(!app.has_notice_details());
        assert_eq!(app.rendered_notice(&ctx), "Later unrelated operation");
    }
    #[test]
    fn invalid_canonical_commit_has_bilingual_recovery_and_restores_the_document() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences.display.language = language;
            let before = app.doc.clone();
            let revision = app.revision;
            app.doc.pages[0].size[0] = -1.;
            assert!(!app.commit_change(before.clone()));
            assert_eq!(app.doc, before);
            assert_eq!(app.revision, revision);
            assert!(app.history.undo.is_empty());
            assert_eq!(app.notice, app.notice_text("command.notice.failed"));
            assert!(app.has_notice_details());
        }
    }
}
