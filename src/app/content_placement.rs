//! Deferred single-object creation: pointing never constructs an editor or document object.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ContentPlacementKind {
    Text,
    Image,
    Code(crate::generators::CodeKind),
}

impl Studio {
    pub(super) fn begin_content_placement(&mut self, kind: ContentPlacementKind) {
        if self.reject_pending_node_job() {
            return;
        }
        self.activate_tool(Tool::Select);
        self.contextual_family = match kind {
            ContentPlacementKind::Text => Some(super::contextual_rail::Family::Text),
            ContentPlacementKind::Image => Some(super::contextual_rail::Family::Image),
            ContentPlacementKind::Code(_) => None,
        };
        self.return_to_page_editing();
        self.content_placement = Some(kind);
    }

    pub(super) fn confirm_content_placement(&mut self, anchor: [f64; 2]) {
        if !anchor.iter().all(|v| v.is_finite()) {
            return;
        }
        match self.content_placement.take() {
            Some(ContentPlacementKind::Image) => self.import_at(false, Some(anchor)),
            Some(ContentPlacementKind::Text) => self.start_text_at(anchor),
            Some(ContentPlacementKind::Code(kind)) => self.open_code_editor_at(kind, Some(anchor)),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_defers_sidebar_and_history_until_confirmed_then_preserves_anchor() {
        let ctx = egui::Context::default();
        for kind in [
            ContentPlacementKind::Text,
            ContentPlacementKind::Code(crate::generators::CodeKind::Qr),
            ContentPlacementKind::Code(crate::generators::CodeKind::Code128),
        ] {
            let mut app = Studio::initialize(&ctx, false, None);
            let before = app.doc.clone();
            match kind {
                ContentPlacementKind::Image => unreachable!(),
                ContentPlacementKind::Text => app.open_text_editor(false),
                ContentPlacementKind::Code(kind) => app.open_code_editor(kind),
            }
            assert_eq!(app.content_placement, Some(kind));
            assert!(app.text_editor.is_none() && app.code_editor.is_none());
            assert_eq!(app.doc, before);
            app.confirm_content_placement([f64::NAN, 17.]);
            assert_eq!(app.content_placement, Some(kind));
            app.confirm_content_placement([13.125, 27.75]);
            assert!(app.content_placement.is_none());
            assert_eq!(app.doc, before);
            match kind {
                ContentPlacementKind::Image => unreachable!(),
                ContentPlacementKind::Text => assert!(app.text_editor.is_some()),
                ContentPlacementKind::Code(_) => assert!(app.code_editor.is_some()),
            }
            app.activate_tool(Tool::Rectangle);
            assert!(app.content_placement.is_none());
        }
    }

    #[test]
    fn switching_tools_cancels_pending_insert_without_mutation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.open_text_editor(false);
        app.activate_tool(Tool::Select);
        app.confirm_content_placement([20., 30.]);
        assert!(app.text_editor.is_none());
        assert_eq!(app.doc, before);
    }
    #[test]
    fn direct_content_actions_show_their_family_before_pointer_confirmation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.open_text_editor(false);
        assert_eq!(
            app.contextual_family,
            Some(super::super::contextual_rail::Family::Text)
        );
        assert_eq!(app.content_placement, Some(ContentPlacementKind::Text));
        app.import(false);
        assert_eq!(
            app.contextual_family,
            Some(super::super::contextual_rail::Family::Image)
        );
        assert_eq!(app.content_placement, Some(ContentPlacementKind::Image));
        app.activate_tool(Tool::Select);
        assert_eq!(app.contextual_family, None);
        assert!(app.content_placement.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
