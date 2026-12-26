use super::*;
use std::time::{Duration, Instant};

fn wait(e: &mut Editor, ctx: &egui::Context) {
    let start = Instant::now();
    while e.worker.busy() {
        e.poll(ctx);
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(e.error, None);
}

fn virtual_photo(app: &mut Studio, ctx: &egui::Context) {
    app.open_bed_camera(ctx);
    let e = app.bed_camera.editor.as_mut().unwrap();
    wait(e, ctx);
    assert!(e.setup.source.virtualized());
    for step in [Stage::Lens, Stage::Plane, Stage::Review] {
        assert!(e.ready_photo().is_none());
        e.act(ctx, Action::Next);
        wait(e, ctx);
        assert!(e.step == step);
    }
    assert!(e.ready_photo().is_none());
    e.confirmed = true;
    let photo = e.ready_photo().unwrap();
    e.setup.area.top_mm += 0.5;
    assert!(e.ready_photo().is_none());
    app.bed_camera.photo = Some(photo);
    app.bed_camera.editor = None;
}

#[test]
fn guided_still_never_edits_the_document_and_expires_on_resize() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let before = app.doc.clone();
    virtual_photo(&mut app, &ctx);
    app.check_photo();
    assert!(app.bed_camera.photo.is_some());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(!app.bed_camera.private());
    let photo = app.bed_camera.photo.as_mut().unwrap();
    photo.setup.source = Source::File;
    photo.show = false;
    assert!(app.bed_camera.private());
    app.doc.pages[0].size[0] += 1.;
    app.check_photo();
    assert!(app.bed_camera.photo.is_none());
    assert!(app.bed_camera.private());
    for _ in 0..3 {
        app.check_photo()
    }
    assert!(!app.bed_camera.private());
}

#[test]
fn a_new_project_or_relative_start_retires_pending_camera_work() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.open_bed_camera(&ctx);
    assert!(app.bed_camera.open() && !app.document_editors_idle());
    app.project_epoch += 1;
    app.check_photo();
    assert!(!app.bed_camera.open());
    for start in [StartFrom::CurrentPosition, StartFrom::FixedPoint] {
        app.daily.options.start = start;
        app.open_bed_camera(&ctx);
        assert!(!app.bed_camera.open());
    }
}

#[test]
fn exclusive_device_session_survives_async_close_without_opening_a_camera() {
    let stop = Stop::default();
    stop.cancel();
    assert!(matches!(input::devices(&stop), Err(Fault::Cancelled)));
}
