use super::*;
use crate::project_storage;
use egui::{Event, Pos2};
use std::sync::atomic::AtomicBool;

fn frame(app: &mut Studio, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(920., 604.))),
            events,
            ..Default::default()
        },
        |ctx| app.canvas(ctx),
    )
}
fn setup() -> (Context, Studio) {
    let ctx = Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.add(
        "A",
        crate::document::Geometry::Rectangle,
        [10., 10.],
        [20., 10.],
    );
    app.saved = app.doc.clone();
    app.preferences.display.single_page = false;
    app.preferences.display.save_page_views = false;
    app.fit = true;
    frame(&mut app, &ctx, vec![]);
    (ctx, app)
}
fn click(app: &mut Studio, ctx: &Context, label: &str) {
    let output = frame(app, ctx, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {label}"));
    for pressed in [true, false] {
        frame(
            app,
            ctx,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
}

#[test]
fn clicks_move_within_job_and_restore_free_view_without_edits() {
    let (ctx, mut app) = setup();
    let dir = tempfile::tempdir().unwrap();
    app.preferences_path = dir.path().join("prefs.json");
    let first = app.doc.active_page;
    for action in [Action::AddPage, Action::NewJob] {
        assert!(app.dispatch_menu_intent(
            &ctx,
            Intent {
                action,
                target: None,
                revision: Some(app.revision)
            }
        ));
    }
    let second = app.doc.pages[1].id;
    assert!(app.dispatch_menu_intent(
        &ctx,
        Intent {
            action: Action::SelectPage,
            target: Some(first),
            revision: Some(app.revision)
        }
    ));
    app.saved = app.doc.clone();
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    frame(&mut app, &ctx, vec![]);
    app.zoom_view(1.7);
    let free = (app.zoom, app.offset);
    app.set_single_page(&ctx, true);
    frame(&mut app, &ctx, vec![]);
    assert_eq!(WorkspaceLayout::for_view(&app.doc, true).frames().len(), 1);
    click(&mut app, &ctx, "›");
    assert_eq!(app.doc.active_page, second);
    click(&mut app, &ctx, "›");
    assert_eq!(app.doc.active_page, second);
    click(&mut app, &ctx, "‹");
    assert_eq!(app.doc.active_page, first);
    click(&mut app, &ctx, &text(&ctx, "focus.free"));
    frame(&mut app, &ctx, vec![]);
    assert!(!app.page_focus.active);
    assert!((app.zoom - free.0).abs() < 0.001 && (app.offset - free.1).length() < 0.01);
    assert_eq!(app.history.undo.len(), undo);
    assert_eq!(app.doc, before);
    assert!(!app.dirty());
}
#[test]
fn clamp_centres_fit_and_stops_panning_at_remote_sheet_edges() {
    let (_, mut app) = setup();
    app.page_focus.active = true;
    let mut page = WorkspaceLayout::from_document(&app.doc).active().unwrap();
    page.origin = [1250., -430.];
    page.size = [200., 100.];
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(496., 296.));
    app.zoom = 0.01;
    app.offset = vec2(1e6, -1e6);
    app.constrain_page(Some(page), rect);
    assert_eq!(app.zoom, 2.);
    assert_eq!(app.offset + vec2(1250., -430.) * app.zoom, vec2(48., 48.));
    app.zoom = 4.;
    app.offset = vec2(-1e6, 1e6);
    app.constrain_page(Some(page), rect);
    assert_eq!(app.offset + vec2(1250., -430.) * app.zoom, vec2(-304., 0.));
}
#[test]
fn optional_metadata_survives_save_open_and_second_save() {
    let (ctx, mut app) = setup();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("view.spark");
    let cancel = AtomicBool::new(false);
    assert!(app.project_metadata().is_empty());
    app.preferences.display.save_page_views = true;
    app.zoom_view(1.5);
    frame(&mut app, &ctx, vec![]);
    let free = app.zoom;
    app.preferences.display.single_page = true;
    frame(&mut app, &ctx, vec![]);
    app.zoom_view(2.);
    frame(&mut app, &ctx, vec![]);
    let focused = app.zoom;
    let mut metadata = app.project_metadata();
    let future = serde_json::json!({"color":"amber","ids":[2,31]});
    metadata.insert("future.v3".into(), future.clone());
    project_storage::save_with_metadata(&app.doc, &file, metadata, None, &cancel).unwrap();
    let loaded = project_storage::load(&file, &cancel).unwrap();
    app.adopt_project(loaded.document, Some(loaded.source));
    frame(&mut app, &ctx, vec![]);
    assert!((app.zoom - focused).abs() < 0.001);
    app.preferences.display.single_page = false;
    frame(&mut app, &ctx, vec![]);
    assert!((app.zoom - free).abs() < 0.001);
    assert!(!app.dirty());
    app.preferences.display.save_page_views = false;
    project_storage::save_with_metadata(&app.doc, &file, app.project_metadata(), None, &cancel)
        .unwrap();
    let loaded = project_storage::load(&file, &cancel).unwrap();
    assert_eq!(loaded.source.metadata["future.v3"], future);
    assert!(loaded.source.metadata.contains_key(VIEWS));
    app.adopt_project(loaded.document, Some(loaded.source));
    assert!(app.page_views.is_empty() && app.page_focus.other.is_empty());
}
#[test]
fn invalid_view_and_missing_page_never_set_camera() {
    let (_, mut app) = setup();
    app.preferences.display.save_page_views = true;
    let invalid = serde_json::json!([{"page":app.doc.active_page,"single":false,"center":[1,1],"scale":-1},{"page":99999,"single":true,"center":[0,0],"scale":2}]);
    app.project_source = Some(project_storage::ProjectSource {
        path: "test.spark".into(),
        disk_sha256: [0; 32],
        format: project_storage::ProjectFormat::Container5,
        metadata: [(VIEWS.to_string(), invalid)].into(),
    });
    app.page_views.clear();
    app.restore_page_metadata();
    assert!(app.page_views.is_empty() && app.page_focus.other.is_empty());
}

#[test]
fn explicit_save_records_latest_view_only_when_enabled() {
    let (ctx, mut app) = setup();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("native.spark");
    app.path = Some(path.clone());
    let cancel = AtomicBool::new(false);
    for enabled in [false, true] {
        app.preferences.display.save_page_views = enabled;
        app.zoom_view(1.25);
        assert!(!app.save(false));
        assert!(app.project_io.is_busy());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while app.project_io.is_busy() {
            assert!(std::time::Instant::now() < deadline);
            app.poll_project_io(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let loaded = project_storage::load(&path, &cancel).unwrap();
        assert_eq!(loaded.source.metadata.contains_key(VIEWS), enabled);
        let bytes = std::fs::read(&path).unwrap();
        let size = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        let manifest: serde_json::Value = serde_json::from_slice(&bytes[48..48 + size]).unwrap();
        assert_eq!(manifest.get("metadata").is_some(), enabled);
        if enabled {
            assert!(
                (manifest["metadata"][VIEWS][0]["scale"].as_f64().unwrap()
                    - f64::from(app.zoom * app.canvas_interface_zoom))
                .abs()
                    < 0.001
            );
        }
        assert!(!app.dirty());
    }
}

#[test]
fn strip_moves_without_shrinking_free_view_or_overwriting_conflicting_preferences() {
    let (ctx, mut app) = setup();
    let dir = tempfile::tempdir().unwrap();
    app.preferences_path = dir.path().join("prefs.json");
    let full = app.view_zoom_rect.unwrap();
    app.set_single_page(&ctx, true);
    frame(&mut app, &ctx, vec![]);
    let top = app.view_zoom_rect.unwrap();
    assert_eq!(top.top(), full.top() + 32.);
    assert_eq!(top.bottom(), full.bottom());
    app.preferences.display.page_bar_bottom = true;
    frame(&mut app, &ctx, vec![]);
    let bottom = app.view_zoom_rect.unwrap();
    assert_eq!(bottom.top(), full.top());
    assert_eq!(bottom.bottom(), full.bottom() - 32.);
    let original = std::fs::read(&app.preferences_path).unwrap();
    app.set_single_page(&ctx, false);
    assert_eq!(original, std::fs::read(&app.preferences_path).unwrap());
    assert_eq!(app.notice, text(&ctx, "focus.failed"));
}
