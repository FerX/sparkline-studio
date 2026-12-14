use super::*;
use crate::placement::AffinePlacement;
use eframe::egui::{Event, Modifiers, RawInput, Shape};

fn canvas_frame(app: &mut Studio, ctx: &egui::Context, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            events,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx);
            app.canvas(ctx);
        },
    )
}

fn fixture(geometry: Geometry) -> (Studio, egui::Context, Rect, u64) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let id = app.doc.add("Source", geometry, [10., 10.], [20., 20.]);
    app.select_single(Some(id));
    app.fit = false;
    app.zoom = 8.;
    app.offset = Vec2::new(30., 30.);
    app.snap = false;
    app.doc.snapping.enabled = false;
    app.saved = app.doc.clone();
    let _ = canvas_frame(&mut app, &ctx, vec![]);
    let rect = app.view_zoom_rect.unwrap();
    (app, ctx, rect, id)
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn queue_preparation(
    app: &mut Studio,
    cancel: Arc<AtomicBool>,
) -> mpsc::Sender<Result<preview::ResultData, String>> {
    let (sender, rx) = mpsc::channel();
    app.job = Some(Job {
        rx,
        observation: Arc::new(Default::default()),
        progress: Arc::new(Mutex::new(None)),
        cancel,
        revision: app.revision,
    });
    app.daily.action = Some(daily_processing::PreparationAction::Start);
    sender
}

#[test]
fn rendering_moves_the_shape_while_document_revision_and_history_stay_confirmed() {
    let (mut app, ctx, rect, _) = fixture(Geometry::Rectangle);
    let before = app.doc.clone();
    let revision = app.revision;
    app.preview_open = true;
    app.preview_revision = Some(revision);
    let cancel = Arc::new(AtomicBool::new(false));
    let _sender = queue_preparation(&mut app, Arc::clone(&cancel));
    let start = app.screen([20., 20.], rect);
    let end = app.screen([25., 22.], rect);
    let _ = canvas_frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
        ],
    );
    assert!(app.drag.is_some());
    assert!(!cancel.load(Ordering::Acquire));
    let drawn = canvas_frame(&mut app, &ctx, vec![Event::PointerMoved(end)]);
    assert!(cancel.load(Ordering::Acquire));
    assert!(app.daily.action.is_none());
    assert_eq!(app.drag.as_ref().unwrap().translation(), Some([5., 2.]));
    assert_eq!(app.doc, before);
    assert!(!app.dirty());
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    assert_eq!(app.preview_revision, Some(revision));
    let confirmed = app.numeric_selection().unwrap().bounds;
    assert_eq!(confirmed.origin(), Point::new(10., 10.));
    assert_eq!(
        app.artwork_drag_display_bounds(confirmed).origin(),
        Point::new(15., 12.)
    );
    let drawn_corner = app.screen([15., 12.], rect);
    let original_corner = app.screen([10., 10.], rect);
    let paints_corner = |corner| {
        drawn
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, Shape::Path(path) if path.points.contains(&corner)))
    };
    assert!(paints_corner(drawn_corner));
    assert!(!paints_corner(original_corner));
    let _ = canvas_frame(&mut app, &ctx, vec![button(end, false, Modifiers::NONE)]);
    assert!(app.drag.is_none());
    assert_eq!(
        app.doc.objects[0].placement.matrix,
        [1., 0., 0., 1., 5., 2.]
    );
    assert_eq!(app.revision, revision + 1);
    assert_eq!(app.history.undo.len(), 1);
    assert!(!app.preview_open && app.preview_revision.is_none());
    app.undo_action();
    assert_eq!(app.doc, before);
    assert!(!app.dirty());
}

#[test]
fn escape_discards_the_drag_while_preparation_is_still_cancelling() {
    let (mut app, ctx, rect, _) = fixture(Geometry::Rectangle);
    let before = app.doc.clone();
    let revision = app.revision;
    let cancel = Arc::new(AtomicBool::new(false));
    let _sender = queue_preparation(&mut app, Arc::clone(&cancel));
    let start = app.screen([20., 20.], rect);
    let end = app.screen([25., 22.], rect);
    let _ = canvas_frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
            Event::PointerMoved(end),
        ],
    );
    assert!(cancel.load(Ordering::Acquire));
    assert_eq!(app.drag.as_ref().unwrap().translation(), Some([5., 2.]));
    let _ = canvas_frame(
        &mut app,
        &ctx,
        vec![
            Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            button(end, false, Modifiers::NONE),
        ],
    );
    assert!(app.job.is_some());
    assert!(app.drag.is_none());
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    assert!(!app.dirty());
}

#[test]
fn rotated_cubic_control_preview_and_commit_match_in_the_source_frame() {
    let points = [[0., 0.], [0.2, 0.], [0.8, 1.], [1., 1.]];
    let (mut app, ctx, rect, id) = fixture(Geometry::Curve { points });
    let pose = AffinePlacement::new([0., 1., -1., 0., 50., 0.]).unwrap();
    app.doc.objects[0].placement = pose;
    let before = app.doc.clone();
    let revision = app.revision;
    app.begin_artwork_drag(app.screen([40., 14.], rect), [40., 14.], id, Some(1));
    app.update_artwork_drag(app.screen([38., 16.], rect), rect, false);
    let preview = app.drag.as_ref().unwrap().cubic_preview(&app.doc).unwrap();
    let mut projected = points;
    projected[1] = [0.3, 0.1];
    assert_eq!(preview.geometry, Geometry::Curve { points: projected });
    assert_eq!(preview.placement, pose);
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    app.finish_artwork_drag(&ctx, None);
    assert_eq!(app.doc.objects[0], preview);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn selection_change_discards_the_motion_without_reselecting_old_artwork() {
    let (mut app, ctx, rect, id) = fixture(Geometry::Rectangle);
    let second = app
        .doc
        .add("Other", Geometry::Ellipse, [40., 30.], [10., 6.]);
    let before = app.doc.clone();
    let revision = app.revision;
    app.begin_artwork_drag(app.screen([20., 20.], rect), [20., 20.], id, None);
    app.update_artwork_drag(app.screen([25., 22.], rect), rect, false);
    app.select_single(Some(second));
    app.finish_artwork_drag(&ctx, None);
    assert_eq!(app.selected, Some(second));
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
}

#[test]
fn a_shift_deselected_hit_leaves_the_other_artwork_in_place() {
    let (mut app, ctx, rect, id) = fixture(Geometry::Rectangle);
    let second = app
        .doc
        .add("Other", Geometry::Rectangle, [40., 30.], [10., 6.]);
    app.selection.insert(second);
    let before = app.doc.clone();
    let start = app.screen([45., 33.], rect);
    let end = app.screen([49., 37.], rect);
    let _ = canvas_frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::SHIFT),
            Event::PointerMoved(end),
            button(end, false, Modifiers::SHIFT),
        ],
    );
    assert_eq!(app.selected_ids(), vec![id]);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn out_of_range_translation_cannot_partially_move_a_selection() {
    let (mut app, ctx, rect, id) = fixture(Geometry::Rectangle);
    let second = app
        .doc
        .add("Other", Geometry::Rectangle, [10., 10.], [10., 10.]);
    app.doc.objects[1].placement =
        AffinePlacement::new([1., 0., 0., 1., 999_999_999., 0.]).unwrap();
    app.selection.insert(second);
    let before = app.doc.clone();
    app.begin_artwork_drag(app.screen([20., 20.], rect), [20., 20.], id, None);
    app.update_artwork_drag(app.screen([25., 22.], rect), rect, false);
    app.finish_artwork_drag(&ctx, None);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.notice_failure.is_some());
}

#[test]
fn pointer_drop_transfers_group_to_visible_page_and_undo_restores_it() {
    let (mut app, ctx, rect, first) = fixture(Geometry::Rectangle);
    let source = app.doc.active_page;
    app.doc.pages[0].size = [60., 45.];
    let dest = app
        .doc
        .add_page(app.doc.active_job, "Second", [60., 45.], [80., 0.])
        .unwrap();
    let second = app
        .doc
        .add("Peer", Geometry::Rectangle, [36., 10.], [8., 8.]);
    app.doc
        .create_group(source, "Pair", &[first, second])
        .unwrap();
    app.zoom = 4.;
    app.selection = [first, second].into_iter().collect();
    let before = app.doc.clone();
    let _ = canvas_frame(&mut app, &ctx, vec![]);
    let start = app.screen([19., 20.], rect);
    let end = app.screen([107., 26.], rect);
    let _ = canvas_frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(start),
            button(start, true, Modifiers::NONE),
        ],
    );
    let _ = canvas_frame(
        &mut app,
        &ctx,
        vec![
            Event::PointerMoved(end),
            button(end, false, Modifiers::NONE),
        ],
    );
    assert_eq!(app.editing_location(), ArtworkLocation::Page(dest));
    assert_eq!(app.doc.groups[0].location, ArtworkLocation::Page(dest));
    assert_eq!(app.doc.objects[0].bounds().origin(), Point::new(18., 16.));
    assert_eq!(app.doc.objects[1].bounds().origin(), Point::new(44., 16.));
    assert_eq!(app.doc.active_objects().count(), 2);
    assert_eq!(app.selected_ids().len(), 2);
    assert_eq!(app.history.undo.len(), 1);
    let after = app.doc.clone();
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    assert_eq!(app.doc, after);
}

#[test]
fn cross_page_drop_rejects_a_partial_group_without_recording_translation() {
    let (mut app, ctx, rect, id) = fixture(Geometry::Rectangle);
    let target = app
        .doc
        .add_page(app.doc.active_job, "Target", [70., 60.], [200., 0.])
        .unwrap();
    let peer = app
        .doc
        .add("Peer", Geometry::Rectangle, [36., 10.], [8., 8.]);
    app.doc
        .create_group(app.doc.active_page, "Full pair", &[id, peer])
        .unwrap();
    let before = app.doc.clone();
    app.begin_artwork_drag(app.screen([15., 15.], rect), [15., 15.], id, None);
    app.update_artwork_drag(app.screen([215., 15.], rect), rect, false);
    app.finish_artwork_drag(&ctx, Some(target));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
