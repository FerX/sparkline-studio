use super::*;
use crate::document::{ArtworkLocation, ArtworkProcessingPolicy, LayerMode};
use crate::palette::PaletteKey;

fn sample() -> (tempfile::TempDir, egui::Context, Studio, LayerId) {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.preferences_path = dir.path().join("preferences.json");
    app.machine_ui = machine_ui::MachineUi::load(dir.path().join("machines.json"));
    let doc = &mut app.doc;
    let page = doc.active_page;
    let source = doc.active_layer_id();
    for x in 1..=5 {
        doc.add("Part", Geometry::Rectangle, [x as f64 * 10., 10.], [5., 5.]);
    }
    doc.create_group(page, "Mixed", &[1, 2]).unwrap();
    let to = doc.resolve_palette_layer(PaletteKey::Blue).unwrap();
    doc.assign_layer(&[2], to).unwrap();
    doc.set_layer_processing_enabled(to, false).unwrap();
    doc.objects[0].visible = false;
    let second = doc
        .add_page(doc.active_job, "Second", [100., 80.], [300., 0.])
        .unwrap();
    doc.objects[2].location = ArtworkLocation::Page(second);
    doc.objects[3].location = ArtworkLocation::Unplaced {
        unplaced_job: doc.active_job,
    };
    doc.unassign_processing(&[4]).unwrap();
    doc.add_job("Separate").unwrap();
    doc.add("Separate", Geometry::Ellipse, [8., 9.], [3., 5.]);
    doc.set_active_page(page).unwrap();
    doc.set_active_layer(source).unwrap();
    doc.validate().unwrap();
    app.saved = doc.clone();
    app.select_single(Some(5));
    (dir, ctx, app, to)
}

#[test]
fn move_only_changes_layer_references_and_active_layer_across_the_job() {
    let (_dir, ctx, mut app, to) = sample();
    let original = app.doc.clone();
    app.request_layer_removal(&ctx);
    assert!(app.menu_modal_open() && !app.document_editors_idle());
    let mut editor = app.layer_removal.take().unwrap();
    assert!(!editor.delete && editor.action().is_none());
    let review = &editor.review;
    assert_eq!(
        (review.count(), review.pages, review.hidden, review.unplaced),
        (4, 2, 1, 1)
    );
    assert_eq!(review.targets, vec![to]);
    editor.destination = Some(to);
    app.commit_layer_removal(review, editor.action().unwrap())
        .unwrap();
    let mut expected = original.clone();
    for o in &mut expected.objects {
        if o.layer_id == review.source {
            o.layer_id = to;
        }
    }
    expected.set_active_layer(to).unwrap();
    expected.remove_layer(review.source).unwrap();
    assert_eq!(app.doc, expected);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, original);
    app.redo_action();
    assert_eq!(app.doc, expected);
}

#[test]
fn deletion_prunes_groups_and_selection_and_undo_restores_the_exact_job() {
    let (_dir, ctx, mut app, to) = sample();
    let original = app.doc.clone();
    app.request_layer_removal(&ctx);
    let mut editor = app.layer_removal.take().unwrap();
    editor.delete = true;
    app.commit_layer_removal(&editor.review, editor.action().unwrap())
        .unwrap();
    assert_eq!(app.doc.active_layer_id(), to);
    assert_eq!(
        app.doc.objects.iter().map(|o| o.id).collect::<Vec<_>>(),
        [2, 6]
    );
    assert_eq!(app.doc.groups[0].member_ids, [2]);
    assert!(app.selected_ids().is_empty());
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, original);
    app.request_layer_removal(&ctx);
    let reopened = app.layer_removal.as_ref().unwrap();
    assert!(!reopened.delete && reopened.destination.is_none());
}

#[test]
fn empty_layer_is_immediate_and_the_last_one_is_protected_per_job() {
    let (_dir, ctx, mut app, to) = sample();
    app.doc
        .assign_layer(&[2], app.doc.active_layer_id())
        .unwrap();
    app.doc.set_active_layer(to).unwrap();
    let before = app.doc.clone();
    app.request_layer_removal(&ctx);
    assert!(app.layer_removal.is_none() && app.doc.layer(to).is_none());
    assert!(Review::capture(&app.doc)
        .propose(&app.doc, Action::Delete)
        .is_err());
    app.request_layer_removal(&ctx);
    assert!(app.layer_removal.is_none());
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn incompatible_missing_same_and_other_job_targets_fail_without_mutation() {
    let (_dir, _, mut app, to) = sample();
    let doc = &mut app.doc;
    let fill = doc
        .add_layer("Fill", [30, 40, 50], LayerMode::Fill, 450., 12.)
        .unwrap();
    doc.objects[0].processing_policy = ArtworkProcessingPolicy::LineOnly;
    doc.validate().unwrap();
    let before = doc.clone();
    let review = Review::capture(doc);
    assert_eq!(review.targets, [to]);
    for id in [fill, review.source, doc.jobs[1].active_layer, u64::MAX] {
        assert!(review.propose(doc, Action::Move(id)).is_err());
    }
    assert!(review.propose(doc, Action::Empty).is_err());
    assert_eq!(*doc, before);
    doc.add("More", Geometry::Rectangle, [1., 2.], [5., 4.]);
    assert!(review.propose(doc, Action::Delete).is_err());
}

#[test]
fn dependencies_on_another_layer_prevent_deleting_but_not_transferring() {
    use crate::linked_artwork::{create_in_document, LinkKind};
    let mut doc = Document::default();
    let id = doc.add("Source", Geometry::Rectangle, [5., 5.], [10., 10.]);
    let to = doc.resolve_palette_layer(PaletteKey::Blue).unwrap();
    let pair = create_in_document(
        &doc,
        id,
        LinkKind::Clone,
        [30., 0.],
        &AtomicBool::new(false),
    )
    .unwrap();
    let mut doc = pair.document;
    let all = Review::capture(&doc).propose(&doc, Action::Delete).unwrap();
    assert!(all.objects.is_empty() && all.linked_artwork.is_empty());
    doc.assign_layer(&pair.selection, to).unwrap();
    let review = Review::capture(&doc);
    assert!(review.linked_outside && review.propose(&doc, Action::Delete).is_err());
    let moved = review.propose(&doc, Action::Move(to)).unwrap();
    assert_eq!(moved.linked_artwork, doc.linked_artwork);
}

#[test]
fn escape_and_stale_dialog_discard_destructive_choice() {
    let (_dir, ctx, mut app, _) = sample();
    let before = app.doc.clone();
    app.request_layer_removal(&ctx);
    app.layer_removal.as_mut().unwrap().delete = true;
    for _ in 0..3 {
        let _ = ctx.run(Default::default(), |ctx| app.layer_removal_modal(ctx));
    }
    let input = egui::RawInput {
        events: vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| app.layer_removal_modal(ctx));
    assert!(app.layer_removal.is_none());
    for project_change in [true, false] {
        app.request_layer_removal(&ctx);
        if project_change {
            app.project_epoch += 1;
        } else {
            app.revision += 1;
        }
        let _ = ctx.run(Default::default(), |ctx| app.layer_removal_modal(ctx));
        assert!(app.layer_removal.is_none());
    }
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
