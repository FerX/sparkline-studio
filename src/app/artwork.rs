//! Canonical artwork command regression coverage. Menu presentation lives in menu_commands.
#[cfg(test)]
use super::*;
#[cfg(test)]
use crate::commands::{ArtworkCommand as Command, Axis};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Alignment;
    fn studio() -> Studio {
        let ctx = egui::Context::default();
        let mut s = Studio::initialize(&ctx, false, None);
        s.doc.add("A", Geometry::Rectangle, [10., 10.], [20., 10.]);
        s.doc.add("B", Geometry::Rectangle, [40., 10.], [20., 10.]);
        s.saved = s.doc.clone();
        s
    }
    #[test]
    fn shift_selection_duplicate_and_undo_are_single_transactions() {
        let mut s = studio();
        s.select_hit(Some(1), false);
        s.select_hit(Some(2), true);
        assert_eq!(s.selected_ids().len(), 2);
        let before = s.doc.clone();
        s.apply_artwork(Command::Duplicate { offset: [5., 5.] });
        assert_eq!(s.doc.objects.len(), 4);
        assert_eq!(s.history.undo.len(), 1);
        s.undo_action();
        assert_eq!(s.doc, before);
        s.redo_action();
        assert_eq!(s.doc.objects.len(), 4);
    }
    #[test]
    fn grouped_selection_and_delete_keep_group_integrity() {
        let mut s = studio();
        s.doc
            .create_group(s.doc.active_page, "Pair", &[1, 2])
            .unwrap();
        s.select_hit(Some(1), false);
        assert_eq!(s.selected_ids().len(), 2);
        s.apply_artwork(Command::Duplicate { offset: [5., 0.] });
        assert_eq!(s.doc.groups.len(), 2);
        assert_eq!(s.selected_ids().len(), 2);
        s.delete();
        assert_eq!(s.doc.objects.len(), 2);
        assert_eq!(s.doc.groups.len(), 1);
        s.doc.validate().unwrap();
    }
    #[test]
    fn linked_conversion_refusal_explains_recovery_and_preserves_exact_state() {
        let mut s = studio();
        let linked = crate::linked_artwork::create_in_document(
            &s.doc,
            1,
            crate::linked_artwork::LinkKind::Clone,
            [70.0, 0.0],
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        s.doc = linked.document;
        s.select_single(Some(linked.selection[0]));
        let before = s.doc.clone();
        s.apply_artwork(Command::ConvertToPath);
        assert_eq!(s.doc, before);
        assert!(s.history.undo.is_empty());
        assert_eq!(s.notice, s.notice_text("command.notice.linked_conversion"));
        assert!(s.has_notice_details());
        s.select_single(Some(1));
        s.apply_artwork(Command::ConvertToPath);
        assert!(matches!(s.doc.objects[0].geometry, Geometry::Path { .. }));
        assert_eq!(s.history.undo.len(), 1);
    }

    #[test]
    fn invalid_selection_cannot_change_history() {
        let mut s = studio();
        s.select_single(Some(1));
        let before = s.doc.clone();
        s.apply_artwork(Command::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::Center,
        });
        assert_eq!(s.doc, before);
        assert!(s.history.undo.is_empty());
    }
}
