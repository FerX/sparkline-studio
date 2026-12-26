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

fn prepare(app: &mut Studio) {
    let c = app.build_daily_context().unwrap();
    let preview = crate::preview::calculate_daily_with_progress(
        app.doc.clone(),
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        &c.request,
        c.profile.clone(),
        &mut |_| {},
    )
    .unwrap();
    app.daily.accepted = Some(c);
    app.preview_revision = Some(app.revision);
    app.preview = Some(preview);
}
fn job(ctx: &egui::Context) -> Studio {
    let mut app = Studio::initialize(ctx, false, None);
    app.doc.set_page_size([280., 230.]).unwrap();
    app.doc.add(
        "Tag",
        crate::document::Geometry::Rectangle,
        [80., 60.],
        [110., 45.],
    );
    app
}
#[test]
fn photo_is_not_part_of_the_plan_or_machine_bytes() {
    let ctx = egui::Context::default();
    let mut app = job(&ctx);
    let doc = app.doc.clone();
    prepare(&mut app);
    let first = app.retained_daily_program().unwrap();
    let before = app.preview.as_ref().unwrap().plan.clone();
    virtual_photo(&mut app, &ctx);
    assert!(app.preview_photo().is_some());
    assert!(std::sync::Arc::ptr_eq(
        &first,
        &app.retained_daily_program().unwrap()
    ));
    for show in [false, true] {
        let retained = app.retained_daily_program().unwrap();
        app.bed_camera.photo.as_mut().unwrap().show = show;
        assert_eq!(app.preview_photo().is_some(), show);
        assert!(std::sync::Arc::ptr_eq(
            &retained,
            &app.retained_daily_program().unwrap()
        ));
        prepare(&mut app);
        let last = app.retained_daily_program().unwrap();
        assert_eq!(last.bytes, first.bytes);
        let plan = &app.preview.as_ref().unwrap().plan;
        assert_eq!(
            (plan.seconds, &plan.id, plan.display_bounds),
            (before.seconds, &before.id, before.display_bounds)
        );
    }
    assert_eq!(doc, app.doc);
    assert!(app.history.undo.is_empty());
    app.revision += 1;
    assert!(app.preview_photo().is_none());
    assert!(app.bed_camera.photo.is_some());
}

#[test]
fn connected_work_zero_obeys_the_coordinate_capture_not_the_page_extent() {
    let ctx = egui::Context::default();
    let mut app = job(&ctx);
    app.connect_simulator(&ctx).unwrap();
    let wait_idle = |app: &mut Studio| {
        let start = Instant::now();
        loop {
            app.poll_machine(&ctx);
            if app.daily_coordinate_context().is_ok() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait_idle(&mut app);
    virtual_photo(&mut app, &ctx);
    wait_idle(&mut app);
    prepare(&mut app);
    assert!(app.preview.as_ref().unwrap().plan.is_placed());
    assert_ne!(app.preview.as_ref().unwrap().plan.page, app.doc.page_size());
    assert!(app.preview_photo().is_some());
    app.daily
        .accepted
        .as_mut()
        .unwrap()
        .request
        .placement
        .as_mut()
        .unwrap()
        .translation_um = [100, 0];
    assert!(app.preview_photo().is_none());
    app.bed_camera
        .basis
        .as_mut()
        .unwrap()
        .coordinates
        .as_mut()
        .unwrap()
        .0[0] += 1.;
    app.check_photo();
    assert!(app.bed_camera.photo.is_none());
}

#[test]
fn controller_corners_do_not_change_the_preview_coordinate_system() {
    let point = [80_000, 60_000];
    for corner in crate::machine::OriginCorner::ALL {
        let physical = corner.map_um(point, [400., 300.]).unwrap();
        assert_eq!(corner.map_um(physical, [400., 300.]).unwrap(), point);
    }
}

#[test]
fn relative_photo_uses_final_plan_and_expires_on_anchor_change() {
    let ctx = egui::Context::default();
    let mut app = job(&ctx);
    app.connect_simulator(&ctx).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        app.poll_machine(&ctx);
        if app.daily_coordinate_context().is_ok() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    for fixed in [false, true] {
        app.daily.options.start = StartFrom::CurrentPosition;
        if fixed {
            app.pin_daily_position().unwrap()
        }
        for anchor in crate::machine::FrameAnchor::ALL {
            app.daily.options.anchor = anchor;
            let basis = app.photo_basis().unwrap();
            let placement = app
                .build_daily_context()
                .unwrap()
                .request
                .placement
                .unwrap();
            assert!(basis.target.is_some());
            assert_eq!(basis.target, placement.anchor_target);
        }
        app.daily.options.anchor = crate::machine::FrameAnchor::BottomLeft;
        virtual_photo(&mut app, &ctx);
        app.poll_machine(&ctx);
        prepare(&mut app);
        assert!(app.preview_photo().is_some());
        app.daily.options.anchor = crate::machine::FrameAnchor::TopRight;
        assert!(app.preview_photo().is_none());
        app.check_photo();
        assert!(app.bed_camera.photo.is_none());
    }
}

#[test]
fn metric_crop_is_a_single_undoable_change_and_never_adopts_stale_selection() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    virtual_photo(&mut app, &ctx);
    let mut desk = tools::Desk::new(&app, app.bed_camera.photo.clone().unwrap());
    assert!(desk.current(&app));
    let before = app.doc.clone();
    let layer = before.active_layer_id();
    let grid = crate::camera::region::Grid::new(
        &app.bed_camera.photo.as_ref().unwrap().image.frame,
        app.bed_camera.photo.as_ref().unwrap().setup.area,
        before.page_size()[1],
    );
    let region = [[2, 5], [34, 29]];
    let [a, b] = grid.bounds(region).unwrap();
    let proposal = crate::commands::photo::crop(
        &before,
        layer,
        grid,
        &app.bed_camera.photo.as_ref().unwrap().image.frame,
        region,
        &Stop::default(),
    )
    .unwrap();
    let o = proposal.document.objects.last().unwrap();
    assert_eq!(o.origin, a);
    assert!((o.size[0] - (b[0] - a[0])).abs() < 1e-8);
    assert!(matches!(
        o.geometry,
        crate::document::Geometry::Image {
            width: 32,
            height: 24,
            ..
        }
    ));
    desk.ready = Some(proposal);
    app.adopt_artwork_proposal(desk.ready.take().unwrap());
    let after = app.doc.clone();
    assert!(!desk.current(&app));
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    assert_eq!(app.doc, after);
}

#[test]
fn vector_only_retains_a_hole_but_no_image() {
    use crate::{
        camera::{contour, region::Grid},
        document::{Document, Geometry, Op},
    };
    let d = Document::default();
    let s = Stop::default();
    let grid = Grid {
        dims: [128, 90],
        step: [0.5; 2],
        origin: [1., 4.],
    };
    let frame =
        Frame::generate(grid.dims, &s, |[x, y]| {
            [if (10. ..100.).contains(&x)
                && (15. ..75.).contains(&y)
                && (x - 40.).hypot(y - 50.) > 10.
            {
                200
            } else {
                30
            }; 3]
        })
        .unwrap();
    let map = contour::trace(&frame, grid, 110, true, &[], &s).unwrap();
    let result =
        crate::commands::photo::vectors(&d, d.active_layer_id(), &map, &[true], &s).unwrap();
    assert_eq!(result.document.objects.len(), 1);
    let obj = &result.document.objects[0];
    assert_eq!(obj.origin, [6., 11.5]);
    assert_eq!(obj.size, [45., 30.]);
    let Geometry::Path { ops } = &obj.geometry else {
        panic!()
    };
    assert_eq!(ops.iter().filter(|op| matches!(op, Op::Z)).count(), 2);
    assert!(obj.content_source.is_none());
}

impl Studio {
    pub(in crate::app) fn start_camera_fixture(&mut self, ctx: &egui::Context) {
        let settings = Setup {
            source: Source::Simulation,
            area: Surface {
                mm: [400., 400.],
                top_mm: 0.,
            },
            device: None,
            scene: Scene::default(),
        };
        let mut live = monitor::Monitor::start(ctx, &settings).unwrap();
        live.wait_for_frame();
        self.bed_camera.monitor = Some(live);
    }
}
