//! Rendered footer regressions; no physical controller or operator settings.
use super::*;

fn footer_fixture_479(locale: localization::UiLocale) -> (Studio, egui::Context) {
    let ctx = egui::Context::default();
    super::super::typography::configure(&ctx);
    localization::set_locale(&ctx, locale);
    let mut app = Studio::initialize(&ctx, false, None);
    app.tool = Tool::Circle;
    app.notice = localization::text(&ctx, "rail.circle_hint");
    app.machine_ui
        .catalog
        .profiles
        .push(crate::machine::MachineProfile {
            id: "status-fixture".into(),
            name: "Synthetic disconnected device".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115200,
            workspace_mm: [400., 400.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: crate::machine::CoordinateMode::ManualPositioning,
            origin: crate::machine::OriginCorner::LowerLeft,
            homing: crate::machine::HomingAssumption::Manual,
            control_lines: Default::default(),
        });
    app.machine_ui.catalog.active_profile = Some("status-fixture".into());
    app.machine_ui.status = "Offline".into();
    (app, ctx)
}

#[test]
fn circle_guidance_is_complete_beside_disconnected_state_479() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let (mut app, ctx) = footer_fixture_479(locale);
        let before = app.doc.clone();
        let notice = app.notice.clone();
        for _ in 0..4 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 852.))),
                    ..Default::default()
                },
                |ctx| app.workspace(ctx),
            );
            let guidance = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text().starts_with(&notice) => {
                        Some(text)
                    }
                    _ => None,
                })
                .expect("actual Circle instruction is painted");
            assert!(
                !guidance.galley.elided,
                "{locale:?}: guidance is visibly truncated"
            );
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.machine_ui.runtime.is_none());
    }
}

fn footer_frame_479(app: &mut Studio, ctx: &egui::Context, width: f32) -> egui::FullOutput {
    let mut result = None;
    for _ in 0..4 {
        result = Some(ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 852.))),
                ..Default::default()
            },
            |ctx| app.workspace(ctx),
        ));
    }
    result.unwrap()
}

#[test]
fn footer_wraps_full_messages_and_uses_compact_secondary_width_479() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for dark in [false, true] {
            for width in [1000., 1280., 1536.] {
                let (mut app, ctx) = footer_fixture_479(locale);
                ctx.set_os(egui::os::OperatingSystem::Windows);
                ctx.set_pixels_per_point(1.25);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let before = app.doc.clone();
                let preferences = app.preferences.clone();
                let output = footer_frame_479(&mut app, &ctx, width);
                let footer = ctx
                    .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("workspace-status-rect479")))
                    .unwrap();
                let machine = ctx
                    .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("context-status-machine-rect")))
                    .unwrap();
                assert!(machine.width() < 130., "{locale:?}/{width}: {machine:?}");
                let (metrics, parent) = ctx
                    .data_mut(|d| {
                        d.get_temp::<(Rect, Rect)>(egui::Id::new("context-status-metrics"))
                    })
                    .unwrap();
                assert!(
                    (metrics.right() - parent.right()).abs() < 2.,
                    "{metrics:?} {parent:?}"
                );
                assert!(footer.contains_rect(metrics));
                let mut seen = 0;
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        if footer.contains(text.pos) {
                            seen += 1;
                            if text.galley.text().starts_with(&app.notice) {
                                assert!(
                                    text.pos.x <= footer.left() + 12.,
                                    "guidance must start at the left gutter: {:?} {footer:?}",
                                    text.pos
                                );
                            }
                            assert!(
                                !text.galley.elided,
                                "{locale:?}/{width}: {}",
                                text.galley.text()
                            );
                            let ink = text.galley.rect.translate(text.pos.to_vec2());
                            assert!(
                                shape.clip_rect.expand(1.).contains_rect(ink),
                                "{ink:?} {:?}",
                                shape.clip_rect
                            );
                        }
                    }
                }
                assert!(seen >= 3);
                assert_eq!(app.doc, before);
                assert_eq!(app.preferences, preferences);
                assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
            }
        }
    }
}

#[test]
fn footer_long_notice_and_machine_summary_wrap_then_shrink_479() {
    let (mut app, ctx) = footer_fixture_479(localization::UiLocale::Italian);
    app.tool = Tool::Select;
    app.notice = "A meaningful operation message that must remain completely visible. ".repeat(6);
    let output = footer_frame_479(&mut app, &ctx, 1000.);
    let grown = ctx
        .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("workspace-status-rect479")))
        .unwrap();
    assert!(grown.height() > 32.);
    let text = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text().contains("A meaningful") => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(!text.galley.elided);
    assert!(grown.contains_rect(text.galley.rect.translate(text.pos.to_vec2())));
    app.notice = "Ready".into();
    footer_frame_479(&mut app, &ctx, 1536.);
    let small = ctx
        .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("workspace-status-rect479")))
        .unwrap();
    assert!((small.height() - 32.).abs() < 0.1, "{small:?}");
    let summary = localization::text(&ctx, "machine.recovery.uncertain");
    app.machine_ui.status = summary.clone();
    app.machine_ui.status_semantic = Some(super::super::machine_status::SemanticStatus {
        rendered: summary.clone(),
        key: "machine.recovery.uncertain",
        values: vec![],
        communication_issue: None,
    });
    let output = footer_frame_479(&mut app, &ctx, 850.);
    let footer = ctx
        .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("workspace-status-rect479")))
        .unwrap();
    let text = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text)
                if text.galley.text() == summary && footer.contains(text.pos) =>
            {
                Some(text)
            }
            _ => None,
        })
        .unwrap();
    assert!(!text.galley.elided);
}

#[test]
fn footer_notice_details_stays_reachable_after_wrapping_479() {
    let (mut app, ctx) = footer_fixture_479(localization::UiLocale::English);
    ctx.enable_accesskit();
    app.attach_notice_details("Exact diagnostic evidence479 ".repeat(40));
    let before = app.doc.clone();
    let output = footer_frame_479(&mut app, &ctx, 1000.);
    let footer = ctx
        .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("workspace-status-rect479")))
        .unwrap();
    let detail_label = localization::text(&ctx, "generator.details");
    let target = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text)
                if text.galley.text() == detail_label && footer.contains(text.pos) =>
            {
                Some(text.galley.rect.translate(text.pos.to_vec2()).center())
            }
            _ => None,
        })
        .expect("Details is visible in footer");
    let mut saw_evidence = false;
    for pressed in [true, false] {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 852.))),
                events: vec![
                    egui::Event::PointerMoved(target),
                    egui::Event::PointerButton {
                        pos: target,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| app.workspace(ctx),
        );
        saw_evidence |= output.shapes.iter().any(|shape| {
            matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.text().starts_with("Exact diagnostic evidence479"))
        });
    }
    let settled = footer_frame_479(&mut app, &ctx, 1000.);
    saw_evidence |= settled.shapes.iter().any(|shape| {
        matches!(&shape.shape,
        egui::Shape::Text(t) if t.galley.text().starts_with("Exact diagnostic evidence479"))
    });
    assert!(
        saw_evidence,
        "actual footer Details click opens exact diagnostic evidence"
    );
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn group_navigation_preserves_compact_footer_and_wrapped_notices_877() {
    for locale in [
        localization::UiLocale::Italian,
        localization::UiLocale::English,
    ] {
        let (mut app, ctx) = footer_fixture_479(locale);
        app.tool = Tool::Select;
        app.notice = "Ready".into();
        app.doc.pages[0].size = [320., 320.];
        let a = app.doc.add("A", Geometry::Rectangle, [10., 10.], [8., 8.]);
        let b = app.doc.add("B", Geometry::Rectangle, [20., 10.], [8., 8.]);
        let group = app
            .doc
            .create_group(app.doc.active_page, "Group", &[b, a])
            .unwrap();
        let before = app.doc.clone();
        let footer = || {
            ctx.data_mut(|d| d.get_temp::<Rect>(egui::Id::new("workspace-status-rect479")))
                .unwrap()
        };
        app.select_single(None);
        footer_frame_479(&mut app, &ctx, 1536.);
        app.fit = true;
        footer_frame_479(&mut app, &ctx, 1536.);
        let baseline = footer();
        assert!((baseline.height() - 32.).abs() < 0.1);
        let camera = (
            app.zoom,
            app.offset,
            app.view_zoom_rect,
            app.view_zoom_reference,
        );
        app.select_hit(Some(a), false);
        for (scope, key) in [(None, "groups.enter"), (Some(group), "groups.exit")] {
            app.group_scope = scope;
            if scope.is_some() {
                app.select_single(None);
            }
            let output = footer_frame_479(&mut app, &ctx, 1536.);
            let label = localization::text(&ctx, key);
            let button = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t),
                    _ => None,
                })
                .expect("group navigation is visible");
            assert!(footer().contains_rect(button.galley.rect.translate(button.pos.to_vec2())));
            assert_eq!(footer(), baseline, "{locale:?} {key}");
            assert_eq!(
                (
                    app.zoom,
                    app.offset,
                    app.view_zoom_rect,
                    app.view_zoom_reference
                ),
                camera
            );
        }
        app.notice = "Keep the complete status message visible. ".repeat(6);
        let output = footer_frame_479(&mut app, &ctx, 1536.);
        let wrapped = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains("Keep the complete") => Some(t),
                _ => None,
            })
            .expect("the long notice is painted");
        assert!(footer().height() > baseline.height());
        assert!(!wrapped.galley.elided);
        assert!(footer().contains_rect(wrapped.galley.rect.translate(wrapped.pos.to_vec2())));
        app.notice = "Ready".into();
        footer_frame_479(&mut app, &ctx, 1536.);
        assert_eq!(footer(), baseline);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    }
}
