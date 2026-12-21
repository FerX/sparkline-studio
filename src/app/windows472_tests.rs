//! Local incident checks using synthetic artwork and a virtual controller only.

use super::*;
use crate::machine;

fn wait_ready(app: &mut Studio, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.poll_machine(ctx);
        let state = app.machine_ui.runtime.as_ref().unwrap().status().state;
        if matches!(
            state,
            machine::RuntimeState::Ready | machine::RuntimeState::Complete
        ) && app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .fresh_work_position(std::time::Duration::from_secs(2))
            .is_some()
        {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{state:?}");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn windows472_healthy_virtual_jog_then_preview_preserves_document_and_connection() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.add(
        "Synthetic rectangle",
        Geometry::Rectangle,
        [10., 10.],
        [20., 20.],
    );
    app.connect_simulator(&ctx).unwrap();
    wait_ready(&mut app, &ctx);
    let before = app.doc.clone();
    let history = app.history.undo.len();
    let profile = app.machine_ui.active().unwrap().clone();
    let runtime = app.machine_ui.runtime.as_mut().unwrap();
    let current = runtime.status().work_position_mm.unwrap();
    let epoch = runtime
        .status()
        .observation
        .as_ref()
        .unwrap()
        .connection_epoch;
    let jog = machine::build_incremental_jog(&profile, current, [1., 0.], 1000.).unwrap();
    runtime.start_jog(&profile, jog).unwrap();
    wait_ready(&mut app, &ctx);
    assert_eq!(
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .work_position_mm,
        Some([current[0] + 1., current[1]])
    );
    app.start_preview(&ctx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.job.is_some() {
        app.poll(&ctx);
        app.poll_machine(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "Preview worker did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.preview_open && app.preview.is_some(), "{}", app.notice);
    let runtime = app.machine_ui.runtime.as_ref().unwrap();
    assert!(runtime.connection_alive());
    assert_eq!(
        runtime
            .status()
            .observation
            .as_ref()
            .unwrap()
            .connection_epoch,
        epoch
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), history);
}

#[test]
fn windows472_terminal_controller_error_must_not_request_endless_observation_wait() {
    struct FailedTransport;
    impl machine::MachineTransport for FailedTransport {
        fn write(&mut self, _: &[u8]) -> Result<usize, String> {
            Err("synthetic controller connection failure".into())
        }
        fn read(&mut self, _: &mut [u8]) -> Result<machine::TransportPoll, String> {
            Err("synthetic controller connection failure".into())
        }
    }
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.connect_simulator(&ctx).unwrap();
    wait_ready(&mut app, &ctx);
    let profile = app.machine_ui.active().unwrap().clone();
    app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, FailedTransport).unwrap());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        app.poll_machine(&ctx);
        if app.machine_ui.runtime.as_ref().unwrap().status().state == RuntimeState::Error {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_ne!(
        app.job_setup_context_typed().unwrap_err(),
        JobSetupRefusal::ControllerNotReady,
        "Terminal Error is incorrectly mapped to 'Wait for the controller observation to complete'"
    );
}

#[test]
fn windows472_full_shell_position_controls_fit_logical_desktop_budget() {
    let mut failures = Vec::new();
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for height in [864., 800.] {
            for layers in [1, 2] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut app = Studio::initialize(&ctx, false, None);
                localization::set_locale(&ctx, locale);
                if layers == 2 {
                    app.doc
                        .add_layer(
                            "Second layer",
                            [30, 60, 90],
                            crate::document::LayerMode::Line,
                            1000.,
                            20.,
                        )
                        .unwrap();
                }
                app.machine_ui.sidebar_tab = MachineTab::Position;
                let before = app.doc.clone();
                for _ in 0..4 {
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(1536., height),
                        )),
                        ..Default::default()
                    };
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(1.25);
                    let _ = ctx.run(input, |ctx| {
                        app.top(ctx);
                        egui::TopBottomPanel::bottom("status")
                            .exact_height(32.)
                            .show(ctx, |ui| {
                                ui.horizontal_centered(|ui| app.context_status(ui));
                            });
                        app.tools(ctx);
                        app.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    });
                }
                let (body, _) = ctx
                    .data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new("machine-essential-test-rect"))
                    })
                    .unwrap();
                let clip = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new("windows472-position-clip"))
                    })
                    .unwrap();
                let position = ctx
                    .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("position-content-463")))
                    .unwrap();
                let arrows = ctx
                    .data_mut(|data| {
                        data.get_temp::<Vec<Rect>>(egui::Id::new("position-jog-targets-462"))
                    })
                    .unwrap();
                eprintln!("{locale:?} 1536x{height}: Machine={body:?}, clip={clip:?}, Position={position:?}, arrows={arrows:?}");
                let (recipe, recipe_clip) = ctx
                    .data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new("layer-recipe-test-rect"))
                    })
                    .unwrap();
                assert!(
                    recipe_clip.expand(0.1).contains_rect(recipe),
                    "recipe clipped: {recipe:?} by {recipe_clip:?}"
                );
                let table = ctx
                    .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("layer-table-five-473")))
                    .unwrap();
                assert!(
                    table.height() >= 172.,
                    "five reserved layer rows: {table:?}"
                );
                assert_eq!(app.doc, before);
                assert_eq!(arrows.len(), 4);
                let middle = arrows[1].center().y;
                assert!((middle - arrows[2].center().y).abs() < 0.05);
                let (home, glyph) = ctx
                    .data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new((
                            "position-icon-464",
                            "machine-home",
                        )))
                    })
                    .unwrap();
                assert!((home.center().y - middle).abs() < 0.05);
                assert_eq!(home.center(), glyph.center());
                for key in ["machine.step", "machine.speed"] {
                    let label = localization::text(&ctx, key);
                    let field = ctx
                        .data_mut(|data| {
                            data.get_temp::<Rect>(egui::Id::new((
                                "position-setting-464",
                                label.as_str(),
                            )))
                        })
                        .unwrap();
                    assert!(
                        (field.center().y - middle).abs() < 0.05,
                        "{key} not aligned with arrow row: {field:?}, {middle}"
                    );
                }
                if !clip.expand(0.1).contains_rect(position)
                    || !arrows
                        .iter()
                        .all(|rect| clip.expand(0.1).contains_rect(*rect))
                {
                    failures.push(format!(
                    "{locale:?} 1536x{height}: Position content {position:?} clipped by {clip:?}"
                ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn windows473_device_modal_footer_stays_bounded_across_editor_transitions() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let profile = machine::MachineProfile {
        id: "synthetic".into(),
        name: "Synthetic controller".into(),
        serial_port: "virtual://grbl".into(),
        baud: 115200,
        workspace_mm: [400., 400.],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: machine::CoordinateMode::DeclaredBounds,
        origin: machine::OriginCorner::LowerLeft,
        homing: machine::HomingAssumption::Manual,
        control_lines: Default::default(),
    };
    app.machine_ui.catalog.profiles = vec![profile.clone()];
    app.machine_ui.catalog.active_profile = Some(profile.id.clone());
    app.machine_ui.catalog.default_profile = Some(profile.id.clone());
    app.machine_ui.devices_open = true;
    let document = app.doc.clone();
    for step in [
        None,
        Some(DeviceStep::Connection),
        Some(DeviceStep::Workspace),
        Some(DeviceStep::Review),
        None,
    ] {
        app.machine_ui.draft = step.map(|_| profile.clone());
        app.machine_ui.draft_step = step.unwrap_or_default();
        let mut settled = None;
        for frame in 0..8 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1536., 800.))),
                    ..Default::default()
                },
                |ctx| app.devices_modal(ctx),
            );
            let rect = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("devices-modal-473")))
                .unwrap();
            assert!(
                rect.width() <= 700. && rect.height() <= 620.,
                "{step:?}: {rect:?}"
            );
            if frame == 5 {
                settled = Some(rect.size());
            }
            if frame > 5 {
                assert_eq!(Some(rect.size()), settled, "dialog keeps growing");
            }
        }
    }
    assert_eq!(app.doc, document);
    assert!(app.machine_ui.runtime.is_none());
}

#[test]
fn manual481_virtual_jog_crosses_zero_then_preview_uses_signed_initial_position() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.add(
        "Synthetic rectangle",
        Geometry::Rectangle,
        [17.4, 22.25],
        [52.05, 38.69],
    );
    app.doc.add(
        "Synthetic circle",
        Geometry::Ellipse,
        [44.67, 36.17],
        [49.54, 49.54],
    );
    app.connect_simulator(&ctx).unwrap();
    wait_ready(&mut app, &ctx);
    let profile = app.machine_ui.active().unwrap().clone();
    assert_eq!(
        profile.coordinate_mode,
        machine::CoordinateMode::ManualPositioning
    );
    let runtime = app.machine_ui.runtime.as_mut().unwrap();
    let current = runtime.status().work_position_mm.unwrap();
    let target = [current[0] - 5., current[1] - 5.];
    let jog = machine::build_incremental_jog(&profile, current, [-5., -5.], 1000.).unwrap();
    runtime.start_jog(&profile, jog).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.poll_machine(&ctx);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        if status.work_position_mm == Some(target)
            && matches!(
                status.state,
                machine::RuntimeState::Ready | machine::RuntimeState::Complete
            )
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "signed virtual jog did not finish: {status:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    wait_ready(&mut app, &ctx);
    let before = app.doc.clone();
    app.start_preview(&ctx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.job.is_some() {
        app.poll(&ctx);
        app.poll_machine(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "Preview worker did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        app.preview_open && app.preview.is_some(),
        "{} {:?}",
        app.notice,
        app.daily_error_detail()
    );
    assert_eq!(
        app.preview.as_ref().unwrap().plan.coordinate_policy,
        crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
    );
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn position_go_row_is_visible_without_scrolling_823() {
    for locale in [
        localization::UiLocale::Italian,
        localization::UiLocale::English,
    ] {
        for (width, height) in [(1366., 768.), (1366., 720.), (1100., 650.), (900., 600.)] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            localization::set_locale(&ctx, locale);
            app.machine_ui.sidebar_tab = MachineTab::Position;
            let mut draw = |events| {
                let _ = ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(width, height),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::TopBottomPanel::top("toolbar")
                            .exact_height(80.)
                            .show(ctx, |_| {});
                        app.inspector(ctx);
                    },
                );
            };
            for _ in 0..4 {
                draw(vec![]);
            }
            let (go, clip) = ctx
                .data_mut(|data| data.get_temp::<(Rect, Rect)>(egui::Id::new("position-go-823")))
                .unwrap();
            let remaining = clip.bottom() - go.bottom();
            assert!(
                remaining <= 3. || remaining >= go.height(),
                "Partial saved position row at {width}x{height}"
            );
            assert!(
                clip.contains_rect(go),
                "{locale:?} {width}x{height}: {go:?} clipped by {clip:?}"
            );
            if remaining <= 3. {
                let arrows = || {
                    ctx.data_mut(|d| {
                        d.get_temp::<Vec<Rect>>(egui::Id::new("position-jog-targets-462"))
                    })
                    .unwrap()
                };
                let fixed = arrows();
                draw(vec![egui::Event::PointerMoved(clip.center())]);
                draw(vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0., -100.),
                    modifiers: Default::default(),
                }]);
                for _ in 0..10 {
                    draw(vec![]);
                }
                let (scrolled, viewport) = ctx
                    .data_mut(|d| d.get_temp::<(Rect, Rect)>(egui::Id::new("position-go-823")))
                    .unwrap();
                assert!(
                    viewport.contains_rect(scrolled)
                        && viewport.bottom() - scrolled.bottom() >= go.height()
                );
                assert_eq!(fixed, arrows());
            }
        }
    }
}
