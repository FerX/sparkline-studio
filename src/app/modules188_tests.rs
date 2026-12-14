//! Cross-editor lifecycle acceptance for the newly wired independent services.
use super::*;

fn application(ctx: &egui::Context) -> Studio {
    let mut app = Studio::initialize(ctx, false, None);
    app.doc.pages[0].size = [400., 400.];
    app.doc
        .add("Piece", Geometry::Rectangle, [20., 20.], [30., 20.]);
    app.saved = app.doc.clone();
    app
}

#[test]
fn box_and_nesting_drafts_use_exclusive_editor_lifecycle_without_mutation() {
    let ctx = egui::Context::default();
    let mut app = application(&ctx);
    let before = app.doc.clone();
    app.begin_box_editor(&ctx);
    assert!(app.box_editor.is_some());
    app.begin_nesting_editor(&ctx);
    assert!(app.box_editor.is_none());
    assert!(app.nesting_editor.is_some());
    app.begin_box_editor(&ctx);
    assert!(app.nesting_editor.is_none());
    assert!(app.box_editor.is_some());
    app.activate_tool(Tool::Select);
    assert!(app.box_editor.is_none());
    assert!(app.nesting_editor.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn project_replacement_cancels_both_module_drafts() {
    let ctx = egui::Context::default();
    let mut app = application(&ctx);
    app.begin_box_editor(&ctx);
    app.adopt_project(Document::default(), None);
    assert!(app.box_editor.is_none());
    app.doc
        .add("Piece", Geometry::Rectangle, [10., 10.], [20., 20.]);
    app.begin_nesting_editor(&ctx);
    assert!(app.nesting_editor.is_some());
    app.adopt_project(Document::default(), None);
    assert!(app.nesting_editor.is_none());
    assert!(app.history.undo.is_empty());
}
