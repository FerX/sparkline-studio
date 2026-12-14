//! Complete shell and Windows-native modifier regressions, without hardware.
use super::*;

fn windows_input(events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
        events,
        modifiers,
        ..Default::default()
    }
}

fn control() -> egui::Modifiers {
    egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    }
}

fn button(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn snap_fixture(tool: Tool, enabled: bool) -> (Studio, egui::Context) {
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Windows);
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    app.fit = false;
    app.zoom = 1.;
    app.offset = Vec2::ZERO;
    app.doc.pages[0].size = [600., 600.];
    app.doc.add(
        "Synthetic snap target",
        Geometry::Rectangle,
        [200., 200.],
        [40., 40.],
    );
    app.snap = enabled;
    app.doc.snapping = crate::preferences::SnapPreferences {
        enabled,
        endpoint: true,
        midpoint: false,
        center: false,
        intersections: false,
        perpendicular: false,
        ..Default::default()
    };
    if let Tool::Drawing(kind) = tool {
        app.start_drawing(kind);
    } else {
        app.activate_tool(tool);
    }
    let _ = ctx.run(windows_input(vec![], egui::Modifiers::NONE), |ctx| {
        app.canvas(ctx)
    });
    (app, ctx)
}

#[test]
fn windows476_control_changes_initial_drawing_hover_without_mutation() {
    for tool in [
        Tool::Rectangle,
        Tool::Circle,
        Tool::Ellipse,
        Tool::Drawing(crate::drawing::DrawingKind::Line),
    ] {
        for enabled in [false, true] {
            let (mut app, ctx) = snap_fixture(tool, enabled);
            let before = app.doc.clone();
            let p = app.screen([201., 201.], app.view_zoom_rect.unwrap());
            for held in [false, true, false] {
                let modifiers = if held {
                    control()
                } else {
                    egui::Modifiers::NONE
                };
                let events = if held {
                    vec![]
                } else {
                    vec![egui::Event::PointerMoved(p)]
                };
                let _ = ctx.run(windows_input(events, modifiers), |ctx| app.canvas(ctx));
                assert_eq!(
                    app.snap_feedback.is_some(),
                    enabled ^ held,
                    "{tool:?}, configured={enabled}, Control={held}"
                );
                if let Some(snap) = app.snap_feedback {
                    assert_eq!(snap.point, Point::new(200., 200.));
                }
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }
}

#[test]
fn windows476_control_updates_established_gestures_and_final_event() {
    use kurbo::ParamCurve;
    for tool in [
        Tool::Rectangle,
        Tool::Circle,
        Tool::Ellipse,
        Tool::Drawing(crate::drawing::DrawingKind::Line),
    ] {
        for enabled in [false, true] {
            let (mut app, ctx) = snap_fixture(tool, enabled);
            let before = app.doc.clone();
            let rect = app.view_zoom_rect.unwrap();
            let start = app.screen([100., 100.], rect);
            let end = app.screen([201., 201.], rect);
            let raw = app.world(end, rect);
            let mut events = vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ];
            if matches!(tool, Tool::Drawing(_)) {
                events.push(button(start, false, egui::Modifiers::NONE));
            }
            events.push(egui::Event::PointerMoved(end));
            let _ = ctx.run(windows_input(events, egui::Modifiers::NONE), |ctx| {
                app.canvas(ctx)
            });
            for held in [true, false, true] {
                let _ = ctx.run(
                    windows_input(
                        vec![],
                        if held {
                            control()
                        } else {
                            egui::Modifiers::NONE
                        },
                    ),
                    |ctx| app.canvas(ctx),
                );
                assert_eq!(
                    app.snap_feedback.is_some(),
                    enabled ^ held,
                    "{tool:?}, configured={enabled}, Control={held}"
                );
            }
            let mut events = vec![];
            if matches!(tool, Tool::Drawing(_)) {
                events.push(button(end, true, control()));
            }
            events.push(button(end, false, control()));
            // The release owns its modifier even when the frame state has changed.
            let _ = ctx.run(windows_input(events, egui::Modifiers::NONE), |ctx| {
                app.canvas(ctx)
            });
            assert_eq!(app.history.undo.len(), 1);
            let object = app.doc.objects.last().unwrap();
            let expected = if enabled {
                Point::new(raw[0], raw[1])
            } else {
                Point::new(200., 200.)
            };
            if tool == Tool::Circle {
                assert_eq!(object.bounds().center(), Point::new(100., 100.));
                assert!(
                    (object.size[0] * 0.5 - expected.distance(Point::new(100., 100.))).abs() < 1e-9
                );
            } else if matches!(tool, Tool::Drawing(_)) {
                assert_eq!(object.path().segments().last().unwrap().end(), expected);
            } else {
                assert_eq!(object.origin, [100., 100.]);
                assert_eq!(object.size, [expected.x - 100., expected.y - 100.]);
            }
            assert_eq!(app.doc.snapping, before.snapping);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }
}

#[test]
fn windows476_control_first_press_owns_the_created_geometry() {
    use kurbo::ParamCurve;
    for tool in [
        Tool::Rectangle,
        Tool::Circle,
        Tool::Ellipse,
        Tool::Drawing(crate::drawing::DrawingKind::Line),
    ] {
        for enabled in [false, true] {
            let (mut app, ctx) = snap_fixture(tool, enabled);
            let before = app.doc.clone();
            let rect = app.view_zoom_rect.unwrap();
            let start = app.screen([201., 201.], rect);
            let end = app.screen([280., 270.], rect);
            let raw = app.world(start, rect);
            let _ = ctx.run(
                windows_input(vec![egui::Event::PointerMoved(start)], control()),
                |ctx| app.canvas(ctx),
            );
            let mut events = vec![button(start, true, control())];
            if matches!(tool, Tool::Drawing(_)) {
                events.push(button(start, false, control()));
            }
            let _ = ctx.run(windows_input(events, control()), |ctx| app.canvas(ctx));
            let mut events = vec![egui::Event::PointerMoved(end)];
            if matches!(tool, Tool::Drawing(_)) {
                events.push(button(end, true, egui::Modifiers::NONE));
            }
            events.push(button(end, false, egui::Modifiers::NONE));
            let _ = ctx.run(windows_input(events, egui::Modifiers::NONE), |ctx| {
                app.canvas(ctx)
            });
            let expected = if enabled {
                Point::new(raw[0], raw[1])
            } else {
                Point::new(200., 200.)
            };
            assert_eq!(app.history.undo.len(), 1);
            let object = app.doc.objects.last().unwrap();
            if tool == Tool::Circle {
                assert_eq!(object.bounds().center(), expected);
            } else if matches!(tool, Tool::Drawing(_)) {
                assert_eq!(object.path().segments().next().unwrap().start(), expected);
            } else {
                assert_eq!(object.origin, [expected.x, expected.y]);
            }
            assert_eq!(app.doc.snapping, before.snapping);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }
}

#[test]
fn windows476_initial_hint_displays_control_and_effective_state() {
    let (app, ctx) = snap_fixture(Tool::Circle, true);
    localization::set_locale(&ctx, localization::UiLocale::English);
    for held in [false, true, false] {
        let output = ctx.run(
            windows_input(
                vec![],
                if held {
                    control()
                } else {
                    egui::Modifiers::NONE
                },
            ),
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.context_status(ui));
            },
        );
        let expected = if held {
            "Snap suspended"
        } else {
            "Hold Ctrl: temporarily invert snap"
        };
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(expected))), "missing {expected}");
    }
}

#[test]
fn windows476_processing_shell_keeps_options_visible_and_footer_left_of_inspector() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for height in [800., 864.] {
            for (dark, layers, scale) in [
                (false, 1, 1.25),
                (true, 2, 1.25),
                (false, 6, 1.5),
                (true, 1, 1.),
            ] {
                let ctx = egui::Context::default();
                ctx.set_os(egui::os::OperatingSystem::Windows);
                ctx.enable_accesskit();
                typography::configure(&ctx);
                let mut app = Studio::initialize(&ctx, false, None);
                localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for index in 1..layers {
                    app.doc
                        .add_layer(
                            &format!("Synthetic layer {index}"),
                            [12, 34, 56],
                            crate::document::LayerMode::Line,
                            1000.,
                            20.,
                        )
                        .unwrap();
                }
                app.machine_ui.sidebar_tab = machine_ui::MachineTab::Processing;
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
                        .native_pixels_per_point = Some(scale);
                    let _ = ctx.run(input, |ctx| {
                        app.workspace(ctx);
                    });
                }
                let sidebar = ctx
                    .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("sidebar-content-test-rect")))
                    .unwrap();
                for id in ["processing-palette", "status"] {
                    let footer = egui::containers::panel::PanelState::load(&ctx, egui::Id::new(id))
                        .unwrap()
                        .rect;
                    assert!(
                        footer.right() <= sidebar.left(),
                        "{locale:?} {height}: {id} overlaps inspector: {footer:?}/{sidebar:?}"
                    );
                }
                assert!((sidebar.bottom() - (height - 8.)).abs() < 0.1);
                let body = ctx
                    .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("machine-auxiliary-test-rect")))
                    .unwrap();
                let options = ctx
                    .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("processing-options-467")))
                    .unwrap();
                assert!(
                    body.expand(0.1).contains_rect(options),
                    "{locale:?} {height}: options clipped: {options:?}/{body:?}"
                );
                let table = ctx
                    .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("layer-table-five-473")))
                    .unwrap();
                assert!(table.height() >= 172.);
                assert_eq!(app.doc, before);
                assert_eq!(ctx.zoom_factor(), 1.);
            }
        }
    }
}
