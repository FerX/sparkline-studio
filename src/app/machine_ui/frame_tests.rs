use super::*;

pub(super) fn wait_for_connection_release(app: &mut Studio, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app
        .machine_ui
        .runtime
        .as_ref()
        .is_some_and(RuntimeHandle::connection_alive)
    {
        app.poll_machine(ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "fixture connection did not release"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.poll_machine(ctx);
}
#[test]
fn offline_position_actions_render_localized_disabled_guidance_without_side_effects_295() {
    for dark in [false, true] {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for (label_key, reason_key) in [
                (
                    "connection.read_position",
                    "machine.read_position_requires_connection",
                ),
                ("machine.go", "machine.read_position_requires_connection"),
                (
                    "machine.clear_origin",
                    "machine.read_position_requires_connection",
                ),
                (
                    "machine.parking_hint",
                    "machine.read_position_requires_connection",
                ),
            ] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                ctx.style_mut(|style| style.interaction.tooltip_delay = 0.0);
                localization::set_locale(&ctx, locale);
                let mut app = Studio::initialize(&ctx, false, None);
                localization::set_locale(&ctx, locale);
                let before = app.doc.clone();
                let label = localization::text(&ctx, label_key);
                let reason = localization::text(&ctx, reason_key);
                let mut pointer = None;
                let mut rendered = false;
                for frame in 0..60 {
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1710.0, 1017.0),
                            )),
                            time: Some(1. + frame as f64 / 60.),
                            events: pointer
                                .map(|point| vec![egui::Event::PointerMoved(point)])
                                .unwrap_or_default(),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default()
                                .show(ctx, |ui| app.machine_position_controls(ui));
                        },
                    );
                    {
                        let update = output.platform_output.accesskit_update.as_ref().unwrap();
                        let node = update
                            .nodes
                            .iter()
                            .find(|(_, node)| node.label() == Some(label.as_str()))
                            .unwrap_or_else(|| panic!("missing {label}"));
                        assert!(node.1.is_disabled());
                        let bounds = node.1.bounds().unwrap();
                        pointer = Some(Pos2::new(
                            ((bounds.x0 + bounds.x1) * 0.5) as f32,
                            ((bounds.y0 + bounds.y1) * 0.5) as f32,
                        ));
                    }
                    rendered |= output.shapes.iter().any(|shape| match &shape.shape {
                        egui::Shape::Text(text) => text.galley.text().contains(&reason),
                        _ => false,
                    });
                }
                assert!(rendered, "missing rendered hint {label}: {reason}");
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
                assert!(app.machine_ui.runtime.is_none());
                assert!(app.machine_ui.operation_review.is_none());
            }
        }
    }
}

#[test]
fn machine_tool_dialog_groups_its_controls_and_closes_through_accesskit() {
    use egui::accesskit::{Action, ActionRequest, Role};

    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        localization::set_locale(&ctx, locale);
        let text = |key| localization::text(&ctx, key);
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.machine_tools_modal(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };

        for (tool, title) in [
            (MachineToolsTab::Console, "connection.console"),
            (MachineToolsTab::Macros, "machine.macros"),
            (MachineToolsTab::Diagnostics, "connection.diagnostics"),
        ] {
            app.machine_ui.tools_tab = tool;
            app.machine_ui.library.editing = tool == MachineToolsTab::Macros;
            app.machine_ui.tools_open = true;
            let _ = frame(&mut app, vec![]);
            let visible = frame(&mut app, vec![]);
            let nodes: std::collections::HashMap<_, _> = visible.nodes.into_iter().collect();
            let dialog_title = text(title);
            let (dialog_id, dialog) = nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == Role::Dialog && node.label() == Some(&dialog_title)
                })
                .expect("named machine tool dialog");
            assert!(dialog.is_modal() && !dialog.is_hidden());
            let controls = || dialog.children().iter().map(|id| (*id, &nodes[id]));
            match tool {
                MachineToolsTab::Console => assert!(controls().any(|(_, node)| {
                    node.role() == Role::TextInput
                        && node.is_disabled()
                        && node.label() == Some(&text("machine.console_query"))
                })),
                MachineToolsTab::Macros => {
                    for (role, label) in [
                        (Role::TextInput, "machine.macro_name"),
                        (Role::MultilineTextInput, "machine.reviewed_commands"),
                    ] {
                        assert!(controls().any(|(_, node)| node.role() == role
                            && node
                                .labelled_by()
                                .iter()
                                .any(|id| nodes[id].value() == Some(&text(label)))));
                    }
                }
                MachineToolsTab::Parameters => unreachable!(),
                MachineToolsTab::Diagnostics => assert!(controls().any(|(_, node)| {
                    node.role() == Role::CheckBox
                        && node.label() == Some(&text("connection.capture_next"))
                })),
            }
            let close = controls()
                .find(|(_, node)| {
                    node.role() == Role::Button && node.label() == Some(&text("close"))
                })
                .expect("close button in dialog")
                .0;
            let _ = frame(
                &mut app,
                vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target: close,
                    data: None,
                })],
            );
            assert!(!app.machine_ui.tools_open);
            assert!(app.machine_ui.runtime.is_none());
            assert!(frame(&mut app, vec![])
                .nodes
                .iter()
                .all(|(id, _)| id != dialog_id));
        }
    }
}

#[test]
fn macro_tool_modal_keeps_complete_catalog_and_footer_in_desktop() {
    for dark in [false, true] {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            localization::set_locale(&ctx, locale);
            let mut app = Studio::initialize(&ctx, false, None);
            app.machine_ui.sidebar_tab = MachineTab::Connection;
            app.machine_ui.tools_tab = MachineToolsTab::Macros;
            app.machine_ui.tools_open = true;
            app.machine_ui.preferences.macros = (0..50)
                .map(|index| CommandMacro {
                    id: format!("synthetic-{index}"),
                    name: format!("Macro{index} {}", "long name ".repeat(8)),
                    source: "M5\n".repeat(80),
                })
                .collect();
            assert!(app.machine_ui.preferences.validate().is_ok());
            let preferences = app.machine_ui.preferences.clone();
            let document = app.doc.clone();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.));
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        app.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                        app.machine_tools_modal(ctx);
                    },
                );
            }
            let modal = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("machine-tool-bounds-462")))
                .unwrap();
            let close = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("machine-tool-close-462")))
                .unwrap();
            assert!(screen.contains_rect(modal));
            assert!(modal.contains_rect(close.expand(super::super::form_controls::FOCUS_CLEARANCE)));
            assert!(modal.bottom() - close.bottom() <= 24.);
            assert_eq!(app.doc, document);
            assert_eq!(app.machine_ui.preferences, preferences);
            assert!(app.machine_ui.runtime.is_none());
        }
    }
}

#[test]
fn connect_split_menu_has_accessible_name_and_bounded_joined_hit_target() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, true, None);
        localization::set_locale(&ctx, locale);
        let before = app.doc.clone();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(354., 36.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| app.machine_connection_actions(ui, ctx),
                );
            });
        });
        let primary = ctx
            .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("machine-connect-test-rect")))
            .unwrap();
        let menu = ctx
            .data_mut(|data| {
                data.get_temp::<Rect>(egui::Id::new("machine-connection-menu-test-rect"))
            })
            .unwrap();
        assert_eq!(menu.size(), Vec2::new(28., 36.));
        assert_eq!(primary.size(), Vec2::new(326., 36.));
        assert_eq!(primary.right(), menu.left());
        assert_eq!(primary.top(), menu.top());
        let label = localization::text(&ctx, "machine.connection_options");
        assert!(output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(label.as_str())));
        assert!(app.machine_ui.runtime.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn audit_local_refusal_survives_idle_poll_until_a_new_runtime_notice() {
    let (mut app, ctx) = fixture();
    app.poll_machine(&ctx);
    app.machine_ui.status = "Manual Go is limited to 100 mm per axis".into();
    for _ in 0..30 {
        app.poll_machine(&ctx);
    }
    assert_eq!(
        app.machine_ui.status,
        "Manual Go is limited to 100 mm per axis"
    );
    let view = app.machine_ui.status_presentation(&ctx);
    assert_eq!(view.summary, localization::text(&ctx, "machine.move_limit"));
    app.submit_console_query(&ctx, "$G");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        app.poll_machine(&ctx);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        if status.state == RuntimeState::Ready && status.message == "Query complete" {
            break;
        }
        // A query that arrives while a status reply is still being read is
        // refused; the operator repeats it, and so does this test.
        let refused = status.message == "A controller response is still incomplete";
        assert!(
            std::time::Instant::now() < deadline,
            "{:?} {} / {}",
            status.state,
            status.message,
            app.machine_ui.status
        );
        if refused {
            app.submit_console_query(&ctx, "$G");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.machine_ui.status, "Query complete");
}

#[test]
fn audit_console_refuses_writes_and_preserves_draft_position_and_document() {
    let (mut app, ctx) = fixture();
    app.poll_machine(&ctx);
    let before = app.doc.clone();
    let position = app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .status()
        .work_position_mm;
    for query in ["G0 X1", "$30=500", "$H", "$X", "!", "~", "$G\nG0 X1", ""] {
        app.machine_ui.console_input = query.to_owned();
        app.submit_console_query(&ctx, query);
        app.poll_machine(&ctx);
        assert_eq!(app.machine_ui.console_input, query);
        assert_eq!(
            app.machine_ui.status_presentation(&ctx).summary,
            localization::text(&ctx, "machine.query_refused")
        );
        assert!(app.machine_ui.last_query_request.is_none());
        let runtime = app.machine_ui.runtime.as_ref().unwrap();
        assert_eq!(runtime.status().state, RuntimeState::Ready);
        assert_eq!(runtime.status().work_position_mm, position);
    }
    assert_eq!(app.doc, before);
    assert!(app.machine_ui.operation_review.is_none());
}

#[test]
fn audit_all_console_reports_complete_without_job_completion_or_motion() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    for (query, expected) in [
        ("$I", "[VER:"),
        ("$$", "$30="),
        ("$G", "[GC:"),
        (" $g ", "[GC:"),
        ("$#", "[G54:"),
        ("$N", "$N0="),
        ("?", "<Idle|"),
    ] {
        app.machine_ui
            .runtime
            .as_mut()
            .unwrap()
            .clear_console()
            .unwrap();
        app.submit_console_query(&ctx, query);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            app.poll_machine(&ctx);
            let status = app.machine_ui.runtime.as_ref().unwrap().status();
            if status.state == RuntimeState::Ready
                && status.console_records.iter().any(|r| r.contains(expected))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "query {query}: {:?}",
                status
            );
            // Refused while a status reply was still being read: repeat it.
            if status.message == "A controller response is still incomplete" {
                app.submit_console_query(&ctx, query);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(
            app.machine_ui.last_query_request.as_deref(),
            Some(query.trim())
        );
        assert_eq!(
            app.machine_ui
                .runtime
                .as_ref()
                .unwrap()
                .status()
                .work_position_mm,
            Some([0., 0.])
        );
    }
    app.machine_ui.console_input = "$G".into();
    // The shared legacy fixture uses a transport placeholder; reconnect through
    // the production UI must use the explicit virtual URL, never a serial path.
    app.machine_ui.catalog.profiles[0].serial_port = "virtual://grbl".into();
    app.toggle_machine_connection(&ctx);
    wait_for_connection_release(&mut app, &ctx);
    // The normal clean-disconnect path retires the actor after a read-only
    // query. It must not retain a false Uncertain job outcome.
    assert!(app.machine_ui.runtime.is_none());
    assert_eq!(app.machine_ui.console_input, "$G");
    assert!(app.machine_ui.last_query_request.is_none());
    app.toggle_machine_connection(&ctx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.machine_ui.runtime.as_mut().unwrap().poll().state != RuntimeState::Ready {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc, before);
    assert!(app.machine_ui.start_job.is_none());
    assert!(app.machine_ui.operation_review.is_none());
}

pub(super) fn fixture() -> (Studio, egui::Context) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.add(
        "Frame rectangle",
        Geometry::Rectangle,
        [10., 10.],
        [20., 10.],
    );
    app.preview =
        Some(crate::preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap());
    app.preview_revision = Some(app.revision);
    let profile = MachineProfile {
        id: "frame-virtual".into(),
        name: "Frame virtual only".into(),
        serial_port: "virtual".into(),
        baud: 115200,
        workspace_mm: [400., 400.],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: CoordinateMode::DeclaredBounds,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    };
    app.machine_ui.catalog.profiles = vec![profile.clone()];
    app.machine_ui.catalog.active_profile = Some(profile.id.clone());
    app.machine_ui.runtime = Some(RuntimeHandle::connect_virtual(profile).unwrap());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while {
        let runtime = app.machine_ui.runtime.as_mut().unwrap();
        runtime.poll();
        if runtime.status().state == RuntimeState::Ready
            && runtime
                .fresh_work_position(std::time::Duration::from_secs(2))
                .is_none()
        {
            let _ = runtime.query("?");
        }
        runtime.status().state != RuntimeState::Ready
            || runtime
                .fresh_work_position(std::time::Duration::from_secs(2))
                .is_none()
    } {
        assert!(
            std::time::Instant::now() < deadline,
            "virtual controller readiness timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    (app, ctx)
}
#[test]
fn diagnostics_labels_the_reported_build_in_both_locales() {
    let (app, ctx) = fixture();
    super::super::typography::configure(&ctx);
    for (locale, expected) in [
        (
            localization::UiLocale::English,
            "Reported build: 1.1h.20261025",
        ),
        (
            localization::UiLocale::Italian,
            "Build riportata: 1.1h.20261025",
        ),
    ] {
        localization::set_locale(&ctx, locale);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.machine_diagnostics(ui, ctx));
            },
        );
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == expected)
            }),
            "missing diagnostics text: {expected}"
        );
    }
}

fn open_ready_frame(app: &mut Studio) {
    app.open_frame_review();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !app.frame_position_ready()
        || app
            .machine_ui
            .frame_editor
            .as_ref()
            .unwrap()
            .outline
            .is_none()
    {
        app.poll_frame_outline();
        app.machine_ui.runtime.as_mut().unwrap().poll();
        app.refresh_frame_position();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
fn position_preferences_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "sparkline-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn positions_draft_offline_cancel_preserves_live_file_document_and_machine() {
    let (mut app, ctx) = fixture();
    drop(app.machine_ui.runtime.take());
    let path = position_preferences_path("draft-cancel");
    app.machine_ui.preferences_store = MachinePreferencesStore::new(path.clone());
    let entry = saved_fixture(&app, [12.345678901234, 98.765432109876]);
    app.machine_ui.preferences.positions.push(entry);
    app.machine_ui
        .preferences_store
        .save(&app.machine_ui.preferences)
        .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let live = app.machine_ui.preferences.clone();
    let doc = app.doc.clone();
    app.open_position_manager();
    let draft = app.machine_ui.position_draft.as_mut().unwrap();
    draft.entries[0].name = "Draft only".into();
    draft.entries[0].xy_mm = [31., 42.];
    draft.entries.clear();
    for esc in [false, true] {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
            ..Default::default()
        };
        if esc {
            input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let _ = ctx.run(input, |ctx| app.machine_positions_modal(ctx));
    }
    assert!(!app.machine_ui.positions_open);
    assert!(app.machine_ui.position_draft.is_none());
    assert_eq!(app.machine_ui.preferences, live);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(app.doc, doc);
    assert!(app.machine_ui.runtime.is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn position_table_header_aligns_with_editable_name_cell() {
    let (mut app, ctx) = fixture();
    drop(app.machine_ui.runtime.take());
    let entry = saved_fixture(&app, [20., 30.]);
    app.machine_ui.preferences.positions.push(entry);
    app.open_position_manager();
    for _ in 0..3 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                ..Default::default()
            },
            |ctx| app.machine_positions_modal(ctx),
        );
    }
    let header: Rect = ctx
        .data_mut(|d| d.get_temp(egui::Id::new("position-name-heading-rect")))
        .unwrap();
    let cell: Rect = ctx
        .data_mut(|d| d.get_temp(egui::Id::new("position-first-name-rect")))
        .unwrap();
    assert!(cell.width() >= 180., "name field collapsed: {cell:?}");
    assert!(
        (header.left() - cell.left()).abs() <= ctx.style().spacing.button_padding.x,
        "{header:?} {cell:?}"
    );
}

const MANAGER_SCREEN: Vec2 = Vec2::new(1710., 1017.);

fn manager_frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    show: impl FnMut(&egui::Context),
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, MANAGER_SCREEN)),
            events,
            ..Default::default()
        },
        show,
    )
}

/// Bounds of the buttons named `label` in a frame, from top to bottom.
fn named_buttons(output: &egui::FullOutput, label: &str) -> Vec<(Rect, bool)> {
    let mut found: Vec<_> = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.role() == egui::accesskit::Role::Button && node.label() == Some(label)
        })
        .map(|(_, node)| {
            let bounds = node.bounds().unwrap();
            let rect = Rect::from_min_max(
                Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
                Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
            );
            (rect, node.is_disabled())
        })
        .collect();
    found.sort_by(|a, b| {
        a.0.top()
            .total_cmp(&b.0.top())
            .then_with(|| a.0.left().total_cmp(&b.0.left()))
    });
    found
}

/// A real pointer click, so anything painted over the target would take it.
fn pointer_click(ctx: &egui::Context, at: Pos2, mut show: impl FnMut(&egui::Context)) {
    for pressed in [true, false] {
        let _ = manager_frame(
            ctx,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut show,
        );
    }
}

/// The painted text `wanted`: its bounds, its clip, whether it was cut
/// short, and its colour.
fn painted_text(output: &egui::FullOutput, wanted: &str) -> Option<(Rect, Rect, bool, Color32)> {
    output.shapes.iter().find_map(|entry| match &entry.shape {
        egui::Shape::Text(text) if text.galley.text() == wanted => Some((
            text.galley.rect.translate(text.pos.to_vec2()),
            entry.clip_rect,
            text.galley.elided,
            text.galley.job.sections[0].format.color,
        )),
        _ => None,
    })
}

#[test]
fn macro_outcome_stays_in_view_and_only_the_saved_list_scrolls() {
    for size in [MANAGER_SCREEN, Vec2::new(1100., 720.)] {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let (mut app, ctx) = fixture();
            super::super::typography::configure(&ctx);
            ctx.enable_accesskit();
            localization::set_locale(&ctx, locale);
            let path = position_preferences_path("macro-outcome");
            app.machine_ui.preferences_store = MachinePreferencesStore::new(path.clone());
            app.machine_ui.preferences = MachinePreferences {
                automations: Default::default(),
                pending_imports: vec![],
                positions: vec![],
                macros: (0..40)
                    .map(|index| CommandMacro {
                        id: format!("macro-{index}"),
                        name: format!("Macro {index}"),
                        source: "M5\n".repeat(12),
                    })
                    .collect(),
                parking: vec![],
            };
            app.machine_ui
                .preferences_store
                .save(&app.machine_ui.preferences)
                .unwrap();
            app.machine_ui.macro_name = "New".into();
            app.machine_ui.macro_source = "M3 S100".into();
            let before = app.machine_ui.preferences.clone();
            let stored = std::fs::read(&path).unwrap();
            let frame = |app: &mut Studio, events: Vec<egui::Event>| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.machine_tools_modal(ctx),
                )
            };
            let settle = |app: &mut Studio| {
                for _ in 0..30 {
                    let _ = frame(app, vec![]);
                }
                frame(app, vec![])
            };
            let click = |app: &mut Studio, at: Pos2| {
                for pressed in [true, false] {
                    let _ = frame(
                        app,
                        vec![
                            egui::Event::PointerMoved(at),
                            egui::Event::PointerButton {
                                pos: at,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                }
            };
            let rect_of = |key: &'static str| {
                ctx.data_mut(|data| data.get_temp::<Rect>(egui::Id::new(key)))
                    .unwrap()
            };
            let assert_outcome = |output: &egui::FullOutput, key: &str| {
                let wanted = localization::text(&ctx, key);
                let (text, clip, elided, _) =
                    painted_text(output, &wanted).expect("outcome is painted");
                let modal = rect_of("machine-tool-bounds-462");
                let close = rect_of("machine-tool-close-462");
                assert!(!elided, "{locale:?} {size:?} {wanted}");
                assert!(clip.expand(0.5).contains_rect(text), "{text:?} {clip:?}");
                assert!(modal.contains_rect(text), "{text:?} {modal:?}");
                // Feedback stays in the fixed status strip, above the scrolling list.
                assert!(text.bottom() < modal.top() + 110. && text.bottom() < close.top());
                assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(modal));
            };
            assert!(app.open_macro_manager());
            app.machine_ui.library.editing = true;
            let output = settle(&mut app);
            let modal = rect_of("machine-tool-bounds-462");
            let save = localization::text(&ctx, "machine.save_macro");
            let run = localization::text(&ctx, "machine.run_macro");
            let save_rect = named_buttons(&output, &save)[0].0;

            // A refused Save writes nothing and says why, without scrolling.
            click(&mut app, save_rect.center());
            let output = settle(&mut app);
            let refusal = localization::text(&ctx, "machine.macro_source_refused");
            assert!(output.shapes.iter().any(|e|matches!(&e.shape,egui::Shape::Text(t) if t.galley.text()==refusal && !t.galley.elided && e.clip_rect.expand(1.).contains_rect(t.galley.rect.translate(t.pos.to_vec2())))));
            assert_eq!(app.machine_ui.preferences, before);
            assert_eq!(std::fs::read(&path).unwrap(), stored);
            assert_eq!(rect_of("machine-tool-bounds-462"), modal);

            // The wheel over the saved list moves its rows and nothing else.
            let cancel = named_buttons(&output, &localization::text(&ctx, "settings_cancel"))[0].0;
            click(&mut app, cancel.center());
            let output = settle(&mut app);
            let first = named_buttons(&output, &run)[0].0;
            let new = localization::text(&ctx, "library.new");
            let header = named_buttons(&output, &new)[0].0;
            let wheel = |delta: f32| egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0., delta),
                modifiers: egui::Modifiers::NONE,
            };
            let _ = frame(
                &mut app,
                vec![egui::Event::PointerMoved(first.center()), wheel(-60.)],
            );
            let output = settle(&mut app);
            assert!(named_buttons(&output, &run)[0].0.top() < first.top() - 20.);
            assert_eq!(named_buttons(&output, &new)[0].0, header);
            assert_eq!(rect_of("machine-tool-bounds-462"), modal);
            click(&mut app, header.center());
            let output = settle(&mut app);
            let save_rect = named_buttons(&output, &save)[0].0;
            app.machine_ui.macro_name = "New".into();
            app.machine_ui.macro_source = "M5\nS0".into();
            let _ = settle(&mut app);
            click(&mut app, save_rect.center());
            let output = settle(&mut app);
            assert_eq!(app.machine_ui.preferences.macros.len(), 41);
            assert_eq!(app.machine_ui.preferences.macros[40].source, "M5\nS0");
            assert!(app.machine_ui.macro_name.is_empty());
            assert_eq!(
                app.machine_ui.preferences_store.load().unwrap(),
                app.machine_ui.preferences
            );
            assert_outcome(&output, "machine.macro_saved");
            std::fs::remove_file(path).unwrap();
        }
    }
}

#[test]
fn macro_run_click_only_asks_and_its_warning_follows_the_theme() {
    for dark in [false, true] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        let entry = |id: &str, name: &str, source: &str| CommandMacro {
            id: id.into(),
            name: name.into(),
            source: source.into(),
        };
        app.machine_ui.preferences.macros = vec![
            entry("macro-1", "Query", "?"),
            entry("macro-2", "Off", "M5\nS0"),
        ];
        let before = app.machine_ui.preferences.clone();
        let doc = app.doc.clone();
        let machine = app.machine_ui.runtime.as_mut().unwrap().poll().clone();
        let expected = ExecutionSnapshot::from_bytes(Arc::new(b"M5\nS0\n".to_vec())).unwrap();
        for from_button in [true, false] {
            app.machine_ui.operation_review = None;
            assert!(app.open_macro_manager());
            for _ in 0..3 {
                let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
            }
            if from_button {
                let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
                let runs = named_buttons(&output, &localization::text(&ctx, "machine.run_macro"));
                assert_eq!(runs.len(), 2);
                pointer_click(&ctx, runs[1].0.center(), |ctx| app.machine_tools_modal(ctx));
            } else {
                // The diagnostic state skips the query, which would run at once.
                assert!(app.ask_first_program_macro_run(&ctx));
            }
            assert!(!app.machine_ui.tools_open);
            let review = app.machine_ui.operation_review.as_ref().unwrap();
            assert!(review.title.ends_with("Off"), "{}", review.title);
            assert!(review.detail.ends_with("M5\nS0"), "{}", review.detail);
            let ReviewedOperation::Program(snapshot) = &review.operation else {
                panic!("a macro asks to run a program");
            };
            assert_eq!(snapshot.program_sha256, expected.program_sha256);
        }
        let mut output = manager_frame(&ctx, vec![], |ctx| app.machine_operation_modal(ctx));
        for _ in 0..2 {
            output = manager_frame(&ctx, vec![], |ctx| app.machine_operation_modal(ctx));
        }
        let warning = localization::text(&ctx, "machine.clearance_review");
        let (_, _, _, color) = painted_text(&output, &warning).expect("clearance warning");
        assert_eq!(color, ctx.style().visuals.warn_fg_color);
        assert_eq!(app.machine_ui.preferences, before);
        assert_eq!(app.doc, doc);
        let after = app.machine_ui.runtime.as_mut().unwrap().poll();
        assert_eq!(after.progress, machine.progress);
        assert_eq!(
            commands_only(&after.console_records),
            commands_only(&machine.console_records)
        );
        assert_eq!(after.state, machine.state);
    }
}

#[test]
fn operation_review_footer_cancels_and_reaches_run_only_while_current() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        localization::set_locale(&ctx, locale);
        // The runtime refuses this program, so reaching it moves nothing.
        let ask = |app: &mut Studio| {
            let snapshot =
                ExecutionSnapshot::from_bytes(Arc::new(b"G10 L20 P1 X0 Y0\n".to_vec())).unwrap();
            app.machine_ui.operation_review_error = None;
            app.machine_ui.operation_review = Some(OperationReview {
                title: "Review".into(),
                detail: "Review fixture".into(),
                operation: ReviewedOperation::Program(snapshot),
                revision: app.revision,
                profile_id: app.machine_ui.active().unwrap().id.clone(),
                position_guard: None,
                frame_guard: None,
            });
        };
        let button = |app: &mut Studio, key: &str| {
            let mut output = manager_frame(&ctx, vec![], |ctx| app.machine_operation_modal(ctx));
            for _ in 0..2 {
                output = manager_frame(&ctx, vec![], |ctx| app.machine_operation_modal(ctx));
            }
            let found = named_buttons(&output, &localization::text(&ctx, key));
            assert_eq!(found.len(), 1, "{key}");
            found[0]
        };

        ask(&mut app);
        let cancel = button(&mut app, "cancel");
        let run = button(&mut app, "machine.run_reviewed");
        assert!(!run.1);
        assert!(cancel.0.right() < run.0.left());
        assert!((cancel.0.center().y - run.0.center().y).abs() < 0.5);
        pointer_click(&ctx, cancel.0.center(), |ctx| {
            app.machine_operation_modal(ctx)
        });
        assert!(app.machine_ui.operation_review.is_none());
        assert!(app.machine_ui.operation_review_error.is_none());

        ask(&mut app);
        app.revision += 1;
        app.machine_ui.operation_review.as_mut().unwrap().revision = app.revision - 1;
        let run = button(&mut app, "machine.run_reviewed");
        assert!(run.1);
        pointer_click(&ctx, run.0.center(), |ctx| app.machine_operation_modal(ctx));
        assert!(app.machine_ui.operation_review.is_some());
        assert!(app.machine_ui.operation_review_error.is_none());

        ask(&mut app);
        let run = button(&mut app, "machine.run_reviewed");
        pointer_click(&ctx, run.0.center(), |ctx| app.machine_operation_modal(ctx));
        assert_eq!(
            app.machine_ui
                .operation_review_error
                .as_ref()
                .unwrap()
                .message_key,
            "machine.operation_start_failed"
        );
        assert_eq!(
            app.machine_ui
                .runtime
                .as_ref()
                .unwrap()
                .status()
                .progress
                .total_lines,
            0
        );
    }
}

#[test]
fn macro_refusal_state_changes_only_the_draft_and_the_status() {
    let (mut app, _) = fixture();
    let path = position_preferences_path("macro-refusal");
    app.machine_ui.preferences_store = MachinePreferencesStore::new(path.clone());
    let before = app.machine_ui.preferences.clone();
    assert!(app.show_macro_save_refusal());
    assert_eq!(app.machine_ui.preferences, before);
    assert!(!path.exists());
    assert!(app.machine_ui.operation_review.is_none());
}

#[test]
fn macro_798_expansion_only_reveals_source_and_preserves_draft() {
    let (mut app, ctx) = fixture();
    ctx.style_mut(|style| style.animation_time = 0.);
    app.machine_ui.preferences.macros = vec![CommandMacro {
        id: "macro-798".into(),
        name: "Details 798".into(),
        source: "?".into(),
    }];
    app.machine_ui.macro_name = "Draft".into();
    app.machine_ui.macro_source = "M5".into();
    let before = app.machine_ui.preferences.clone();
    assert!(app.open_macro_manager());
    let frame = |app: &mut Studio| manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
    for _ in 0..3 {
        frame(&mut app);
    }
    let output = frame(&mut app);
    assert!(painted_text(&output, "?").is_none());
    let target = painted_text(&output, "Details 798").unwrap().0.center();
    for open in [true, false] {
        pointer_click(&ctx, target, |ctx| app.machine_tools_modal(ctx));
        frame(&mut app);
        let output = frame(&mut app);
        assert_eq!(painted_text(&output, "?").is_some(), open);
        assert_eq!(app.machine_ui.preferences, before);
        assert_eq!(app.machine_ui.macro_name, "Draft");
        assert_eq!(app.machine_ui.macro_source, "M5");
        assert!(app.machine_ui.operation_review.is_none());
    }
}

#[test]
fn macro_bin_click_removes_only_that_macro_and_runs_nothing() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        localization::set_locale(&ctx, locale);
        let path = position_preferences_path("macro-bin");
        app.machine_ui.preferences_store = MachinePreferencesStore::new(path.clone());
        let entry = |id: &str, name: String, source: &str| CommandMacro {
            id: id.into(),
            name,
            source: source.into(),
        };
        app.machine_ui.preferences = MachinePreferences {
            automations: Default::default(),
            pending_imports: vec![],
            positions: vec![saved_fixture(&app, [20., 30.])],
            macros: vec![
                entry("macro-1", "Laser off".into(), "M5\nS0"),
                entry("macro-2", "long name ".repeat(11), "?"),
                entry("macro-3", "Corner".into(), "G21 G90\nG0 X10 Y10"),
            ],
            parking: vec![],
        };
        app.machine_ui
            .preferences_store
            .save(&app.machine_ui.preferences)
            .unwrap();
        app.machine_ui.macro_name = "Unsaved draft".into();
        app.machine_ui.macro_source = "M5\n".into();
        let before = app.machine_ui.preferences.clone();
        let doc = app.doc.clone();
        let machine = app.machine_ui.runtime.as_mut().unwrap().poll().clone();
        assert!(app.open_macro_manager());
        for _ in 0..3 {
            let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        }
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        let label = localization::text(&ctx, "machine.remove_saved_macro");
        let menus = named_buttons(&output, "…");
        let runs = named_buttons(&output, &localization::text(&ctx, "machine.run_macro"));
        assert_eq!(menus.len(), 3);
        assert_eq!(runs.len(), 3);
        for ((menu, _), (run, _)) in menus.iter().zip(&runs) {
            assert!(menu.left() > run.right() + 100.);
        }
        let target = menus[1].0.center();
        let ask = |app: &mut Studio| {
            for _ in 0..3 {
                let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
            }
            pointer_click(&ctx, target, |ctx| app.machine_tools_modal(ctx));
            let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
            let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
            let bin = named_buttons(&output, &label);
            assert_eq!(bin.len(), 1);
            pointer_click(&ctx, bin[0].0.center(), |ctx| app.machine_tools_modal(ctx));
        };
        let confirm = localization::text(&ctx, "machine.remove_macro_confirmed");
        let cancel = localization::text(&ctx, "settings_cancel");
        let stored = std::fs::read(&path).unwrap();
        // Deleting through the menu requires a separate confirmation.
        ask(&mut app);
        let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        assert_eq!(app.machine_ui.preferences.macros, before.macros);
        assert_eq!(
            app.machine_ui.macro_remove_pending.as_deref(),
            Some("macro-2")
        );
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        pointer_click(&ctx, named_buttons(&output, &cancel)[0].0.center(), |ctx| {
            app.machine_tools_modal(ctx)
        });
        assert!(app.machine_ui.macro_remove_pending.is_none(), "{locale:?}");
        assert_eq!(app.machine_ui.preferences.macros, before.macros);
        // Escape leaves the question first and keeps the window open.
        ask(&mut app);
        let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = manager_frame(&ctx, vec![escape], |ctx| app.machine_tools_modal(ctx));
        assert!(app.machine_ui.macro_remove_pending.is_none());
        assert!(app.machine_ui.tools_open);
        assert_eq!(std::fs::read(&path).unwrap(), stored);
        // Only the explicit Delete removes.
        ask(&mut app);
        let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        assert_eq!(named_buttons(&output, &cancel).len(), 1);
        let delete = named_buttons(&output, &confirm);
        assert_eq!(delete.len(), 1);
        pointer_click(&ctx, delete[0].0.center(), |ctx| {
            app.machine_tools_modal(ctx)
        });

        let kept = vec![before.macros[0].clone(), before.macros[2].clone()];
        assert_eq!(app.machine_ui.preferences.macros, kept, "{locale:?}");
        assert_eq!(app.machine_ui.preferences.positions, before.positions);
        assert_eq!(
            app.machine_ui.preferences_store.load().unwrap(),
            app.machine_ui.preferences
        );
        assert!(app.machine_ui.tools_open);
        assert_eq!(app.machine_ui.macro_name, "Unsaved draft");
        assert_eq!(app.machine_ui.macro_source, "M5\n");
        assert!(app.machine_ui.operation_review.is_none());
        let after = app.machine_ui.runtime.as_mut().unwrap().poll();
        assert_eq!(after.progress, machine.progress);
        assert_eq!(
            commands_only(&after.console_records),
            commands_only(&machine.console_records)
        );
        assert_eq!(after.state, machine.state);
        assert_eq!(app.doc, doc);
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        assert_eq!(named_buttons(&output, "…").len(), 2);
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn position_bin_click_removes_only_that_row_and_waits_for_apply() {
    let (mut app, ctx) = fixture();
    ctx.enable_accesskit();
    drop(app.machine_ui.runtime.take());
    let path = position_preferences_path("position-bin");
    app.machine_ui.preferences_store = MachinePreferencesStore::new(path.clone());
    for (index, name) in ["First", "Second", "Third"].into_iter().enumerate() {
        let mut entry = saved_fixture(&app, [12.345678901234 + index as f64, 98.765432109876]);
        entry.id = format!("saved-{index}");
        entry.name = name.into();
        app.machine_ui.preferences.positions.push(entry);
    }
    app.machine_ui
        .preferences_store
        .save(&app.machine_ui.preferences)
        .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let live = app.machine_ui.preferences.clone();
    let kept = vec![live.positions[0].clone(), live.positions[2].clone()];
    let doc = app.doc.clone();
    let label = localization::text(&ctx, "machine.remove_saved_position");

    for finish in ["settings_cancel", "layer_editor.apply"] {
        assert!(app.open_position_manager());
        for _ in 0..3 {
            let _ = manager_frame(&ctx, vec![], |ctx| app.machine_positions_modal(ctx));
        }
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_positions_modal(ctx));
        let bins = named_buttons(&output, &label);
        assert_eq!(bins.len(), 3);
        pointer_click(&ctx, bins[1].0.center(), |ctx| {
            app.machine_positions_modal(ctx)
        });
        assert_eq!(
            app.machine_ui.position_draft.as_ref().unwrap().entries,
            kept
        );
        assert_eq!(app.machine_ui.preferences, live);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        let output = manager_frame(&ctx, vec![], |ctx| app.machine_positions_modal(ctx));
        assert_eq!(named_buttons(&output, &label).len(), 2);
        let button = named_buttons(&output, &localization::text(&ctx, finish));
        assert_eq!(button.len(), 1);
        pointer_click(&ctx, button[0].0.center(), |ctx| {
            app.machine_positions_modal(ctx)
        });
        assert!(!app.machine_ui.positions_open, "{finish}");
        if finish == "settings_cancel" {
            assert_eq!(app.machine_ui.preferences, live);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }
    assert_eq!(app.machine_ui.preferences.positions, kept);
    assert_eq!(app.machine_ui.preferences.macros, live.macros);
    assert_eq!(
        app.machine_ui.preferences_store.load().unwrap(),
        app.machine_ui.preferences
    );
    assert_eq!(app.doc, doc);
    assert!(app.machine_ui.runtime.is_none());
    assert!(app.machine_ui.operation_review.is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn position_other_device_warning_uses_theme_error_ink_and_refuses_apply() {
    for dark in [false, true] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        drop(app.machine_ui.runtime.take());
        let entry = saved_fixture(&app, [20., 30.]);
        app.machine_ui.preferences.positions.push(entry);
        let live = app.machine_ui.preferences.clone();
        assert!(app.open_position_manager_for_other_device());
        for _ in 0..3 {
            let _ = manager_frame(&ctx, vec![], |ctx| app.machine_positions_modal(ctx));
        }
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_positions_modal(ctx));
        let warning = localization::text(&ctx, "machine.saved_position_device_changed");
        let ink = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == warning => {
                    Some(text.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .expect("painted device warning");
        assert_eq!(ink, ctx.style().visuals.error_fg_color);
        let apply = named_buttons(&output, &localization::text(&ctx, "layer_editor.apply"));
        assert!(apply.len() == 1 && apply[0].1, "Apply stays disabled");
        pointer_click(&ctx, apply[0].0.center(), |ctx| {
            app.machine_positions_modal(ctx)
        });
        assert!(app.machine_ui.positions_open);
        assert!(app.save_position_draft().is_err());
        assert_eq!(app.machine_ui.preferences, live);
    }
}

#[test]
fn disabled_jog_uses_one_semantic_disabled_state_without_disabling_parent_ui() {
    let (mut app, ctx) = fixture();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            app.machine_jog_pad(ui, false, None);
        });
    });
    assert_eq!(
        ctx.data_mut(|data| {
            data.get_temp::<(bool, bool)>(egui::Id::new("machine-jog-admission"))
        }),
        Some((true, false))
    );
    assert_eq!(
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .progress
            .total_lines,
        0
    );
}

#[test]
fn positions_ok_publishes_exact_values_and_failed_io_retains_draft_and_live() {
    let (mut app, _) = fixture();
    drop(app.machine_ui.runtime.take());
    let path = position_preferences_path("draft-save");
    app.machine_ui.preferences_store = MachinePreferencesStore::new(path.clone());
    let entry = saved_fixture(&app, [12.345678901234, 98.765432109876]);
    app.machine_ui.preferences.positions.push(entry.clone());
    app.open_position_manager();
    app.machine_ui.position_draft.as_mut().unwrap().entries[0].name = "Renamed".into();
    app.save_position_draft().unwrap();
    assert_eq!(
        app.machine_ui.preferences_store.load().unwrap(),
        app.machine_ui.preferences
    );
    assert_eq!(app.machine_ui.preferences.positions[0].xy_mm, entry.xy_mm);
    let live = app.machine_ui.preferences.clone();
    let bytes = std::fs::read(&path).unwrap();
    app.open_position_manager();
    app.machine_ui.position_draft.as_mut().unwrap().entries[0]
        .name
        .clear();
    assert!(app.save_position_draft().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    app.machine_ui.position_draft.as_mut().unwrap().entries[0].name = "Recoverable".into();
    let directory = position_preferences_path("draft-io");
    std::fs::create_dir(&directory).unwrap();
    app.machine_ui.preferences_store = MachinePreferencesStore::new(directory.clone());
    assert!(app.save_position_draft().is_err());
    assert_eq!(app.machine_ui.preferences, live);
    assert_eq!(
        app.machine_ui.position_draft.as_ref().unwrap().entries[0].name,
        "Recoverable"
    );
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
}

#[test]
fn simulator_menu_connection_is_ephemeral_and_restores_exact_catalog() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let path = position_preferences_path("simulator-catalog");
    app.machine_ui.store = CatalogStore::new(path.clone());
    // Empty catalog still exposes the virtual connection; no physical profile is required.
    app.machine_ui.catalog = ProfileCatalog::default();
    let empty = app.machine_ui.catalog.clone();
    app.connect_simulator(&ctx).unwrap();
    assert_eq!(
        app.machine_ui.active().unwrap().serial_port,
        "virtual://grbl"
    );
    assert!(!path.exists());
    assert!(app.connect_simulator(&ctx).is_err());
    app.toggle_machine_connection(&ctx);
    wait_for_connection_release(&mut app, &ctx);
    assert_eq!(app.machine_ui.catalog, empty);
    let (mut app, ctx) = fixture();
    drop(app.machine_ui.runtime.take());
    app.machine_ui.store = CatalogStore::new(path.clone());
    app.machine_ui.catalog.profiles[0].serial_port = "hardware-must-not-open".into();
    app.machine_ui.catalog.profiles[0].workspace_mm = [333., 222.];
    app.machine_ui.catalog.profiles[0].s_max = 12345;
    app.machine_ui.store.save(&app.machine_ui.catalog).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let catalog = app.machine_ui.catalog.clone();
    app.connect_simulator(&ctx).unwrap();
    let p = app.machine_ui.active().unwrap();
    assert_eq!(p.workspace_mm, [333., 222.]);
    assert_eq!(p.s_max, 12345);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let state = app.machine_ui.runtime.as_mut().unwrap().poll().state;
        if state == RuntimeState::Ready {
            break;
        }
        assert!(
            !matches!(state, RuntimeState::Error | RuntimeState::Disconnected),
            "{:?}",
            app.machine_ui.runtime.as_ref().unwrap().status()
        );
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.toggle_machine_connection(&ctx);
    wait_for_connection_release(&mut app, &ctx);
    assert_eq!(app.machine_ui.catalog, catalog);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(app.machine_ui.runtime.is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn communication_disconnect_retains_prethreshold_owner_without_blocking_document_or_quit() {
    check_loss_during_disconnect(false);
}

#[test]
fn communication_immediate_retirement_reads_terminal_incident_before_reconnect() {
    check_loss_during_disconnect(true);
}

fn check_loss_during_disconnect(retire_immediately: bool) {
    struct PendingRead {
        release: Arc<AtomicBool>,
        entered: Arc<AtomicBool>,
        dropped: Arc<AtomicBool>,
    }
    impl crate::machine::MachineTransport for PendingRead {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            Ok(bytes.len())
        }
        fn read(&mut self, _: &mut [u8]) -> Result<crate::machine::TransportPoll, String> {
            self.entered.store(true, Ordering::Release);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !self.release.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Ok(crate::machine::TransportPoll::Disconnected)
        }
    }
    impl Drop for PendingRead {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }
    struct ReleaseRead(Arc<AtomicBool>, Arc<AtomicBool>);
    impl Drop for ReleaseRead {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !self.1.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
    let (mut app, ctx) = fixture();
    drop(app.machine_ui.runtime.take());
    let release = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicBool::new(false));
    let _cleanup = ReleaseRead(release.clone(), dropped.clone());
    app.machine_ui.runtime = Some(
        RuntimeHandle::connect(
            app.machine_ui.active().unwrap().clone(),
            PendingRead {
                release: release.clone(),
                entered: entered.clone(),
                dropped: dropped.clone(),
            },
        )
        .unwrap(),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !entered.load(Ordering::Acquire) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let before = app.doc.clone();
    app.toggle_machine_connection(&ctx);
    assert!(app.machine_ui.runtime.as_ref().unwrap().connection_alive());
    assert!(app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .disconnect_requested());
    assert!(
        !app.machine_busy(),
        "accepted Disconnect cannot hold document/Quit behind I/O"
    );
    app.toggle_machine_connection(&ctx); // repeated input cannot detach the owner
    assert!(app.machine_ui.runtime.is_some());
    assert_eq!(app.doc, before);
    release.store(true, Ordering::Release);
    if retire_immediately {
        while app.machine_ui.connected() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_ne!(
            app.machine_ui.runtime.as_ref().unwrap().status().state,
            RuntimeState::Disconnected
        );
        app.machine_ui.retire_ended_connection();
        assert!(app.machine_ui.runtime.is_none());
    } else {
        wait_for_connection_release(&mut app, &ctx);
        let runtime = app.machine_ui.runtime.as_ref().unwrap();
        assert_eq!(runtime.status().state, RuntimeState::Disconnected);
        assert_eq!(
            runtime.status().message,
            "Controller observation belongs to an old connection"
        );
        assert_eq!(
            runtime.stop().unwrap_err(),
            "Controller connection is closed"
        );
    }
    assert!(dropped.load(Ordering::Acquire));
    assert_eq!(app.doc, before);
    let incident = app
        .machine_ui
        .incidents
        .last
        .as_ref()
        .expect("a failed read must be recorded even with a queued Disconnect");
    localization::set_locale(&ctx, localization::UiLocale::English);
    let report = incident.report(&ctx);
    assert!(report.contains("Controller observation belongs to an old connection"));
    assert!(report.contains("Disconnect was requested by the operator."));
}

#[test]
fn long_machine_status_does_not_expand_the_configured_sidebar() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        localization::set_locale(&ctx, locale);
        app.machine_ui.sidebar_tab = MachineTab::Connection;
        app.machine_ui.status = "Persistent controller diagnostic ".repeat(30);
        for _ in 0..4 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| app.inspector(ctx),
            );
        }
        let panel =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-sidebar"))
                .unwrap()
                .rect;
        assert!(
            panel.width() <= app.preferences.panels.right_panel_width + 1.,
            "{}",
            panel.width()
        );
    }
}

fn saved_fixture(app: &Studio, target: [f64; 2]) -> SavedPosition {
    SavedPosition {
        id: "saved-test".into(),
        profile_id: app.machine_ui.active().unwrap().id.clone(),
        name: "Fixture destination".into(),
        xy_mm: target,
    }
}

#[test]
fn saved_position_go_is_direct_and_device_bounded_not_page_bounded_336() {
    let (mut app, _) = fixture();
    app.doc.set_page_size([100., 100.]).unwrap();
    let source = app.doc.clone();
    let undo = app.history.undo.len();
    let saved = saved_fixture(&app, [350., 350.]);
    app.review_saved_position(localization::UiLocale::English, &saved)
        .unwrap();
    assert!(app.machine_ui.operation_review.is_none());
    let runtime = app.machine_ui.runtime.as_mut().unwrap();
    assert_eq!(runtime.status().state, RuntimeState::JogStarting);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let status = runtime.poll();
        if matches!(status.state, RuntimeState::Ready | RuntimeState::Complete) {
            assert_eq!(status.work_position_mm, Some([350., 350.]));
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status:?}");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc, source);
    assert_eq!(app.history.undo.len(), undo);
    assert!(app
        .open_position_review(
            localization::UiLocale::English,
            [350., 350.],
            "Canvas target".into(),
            app.position_guard().unwrap()
        )
        .is_err());
}

#[test]
fn saved_position_wrong_device_or_workspace_never_opens_a_review() {
    let (mut app, _) = fixture();
    let mut saved = saved_fixture(&app, [20., 20.]);
    saved.profile_id = "other-device".into();
    assert!(app
        .review_saved_position(localization::UiLocale::Italian, &saved)
        .is_err());
    assert!(app.machine_ui.operation_review.is_none());
    saved.profile_id = app.machine_ui.active().unwrap().id.clone();
    for target in [[401., 20.], [-1., 20.], [f64::NAN, 20.]] {
        saved.xy_mm = target;
        assert!(app
            .review_saved_position(localization::UiLocale::English, &saved)
            .is_err());
        assert!(app.machine_ui.operation_review.is_none());
    }
    assert_eq!(
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .progress
            .total_lines,
        0
    );
}

#[test]
fn origin_review_pins_fresh_position_and_rejects_missing_connection() {
    let (mut app, ctx) = fixture();
    let source = app.doc.clone();
    app.open_set_origin_review(&ctx);
    let review = app.machine_ui.operation_review.as_ref().unwrap();
    assert!(review.position_guard.is_some());
    let ReviewedOperation::Origin(action, admission) = &review.operation else {
        panic!("expected typed origin operation");
    };
    let snapshot = action.snapshot(admission.position_mm()).unwrap();
    assert_eq!(
        &**snapshot.program.memory_bytes().unwrap(),
        b"M5\nS0\nG10 L20 P1 X0 Y0\n"
    );
    assert_eq!(
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .progress
            .total_lines,
        0
    );
    assert_eq!(app.doc, source);
    app.machine_ui.operation_review = None;
    app.machine_ui.runtime = None;
    app.open_set_origin_review(&ctx);
    assert!(app.machine_ui.operation_review.is_none());
}

#[test]
fn origin_and_saved_position_reviews_reject_each_changed_host_admission() {
    for origin in [false, true] {
        for change in 0..5 {
            let (mut app, ctx) = fixture();
            if origin {
                app.open_set_origin_review(&ctx);
            } else {
                let guard = app.position_guard().unwrap();
                let snapshot = crate::machine::build_absolute_jog(
                    &guard.profile,
                    guard.current,
                    [20., 20.],
                    1000.,
                )
                .unwrap();
                app.machine_ui.operation_review = Some(OperationReview {
                    title: "Automatic candidate".into(),
                    detail: String::new(),
                    operation: ReviewedOperation::Jog(snapshot),
                    revision: app.revision,
                    profile_id: guard.profile.id.clone(),
                    position_guard: Some(guard),
                    frame_guard: None,
                });
            }
            assert!(
                app.machine_ui.operation_review.is_some(),
                "review was not opened: origin={origin} change={change}: {}",
                app.machine_ui.status
            );
            match change {
                0 => {
                    app.machine_ui
                        .operation_review
                        .as_mut()
                        .unwrap()
                        .position_guard
                        .as_mut()
                        .unwrap()
                        .current = [1., 0.]
                }
                1 => {
                    app.machine_ui
                        .operation_review
                        .as_mut()
                        .unwrap()
                        .position_guard
                        .as_mut()
                        .unwrap()
                        .connection_epoch += 1
                }
                2 => app.machine_ui.catalog.profiles[0].workspace_mm = [399., 400.],
                3 => app.revision += 1,
                _ => app
                    .machine_ui
                    .operation_review
                    .as_mut()
                    .unwrap()
                    .position_guard
                    .as_mut()
                    .unwrap()
                    .selection
                    .push(999),
            }
            app.run_reviewed_operation();
            assert!(
                app.machine_ui.operation_review.is_some(),
                "changed review was accepted: origin={origin} change={change}"
            );
            let expected = match change {
                0 | 1 => "machine.review.position_changed",
                2 => "machine.review.device_changed",
                3 => "machine.review.document_changed",
                _ => "machine.review.selection_changed",
            };
            assert_eq!(
                app.machine_ui
                    .operation_review_error
                    .as_ref()
                    .unwrap()
                    .message_key,
                expected
            );
            assert_eq!(
                app.machine_ui
                    .runtime
                    .as_ref()
                    .unwrap()
                    .status()
                    .progress
                    .total_lines,
                0
            );
        }
    }
}

#[test]
fn reviewed_runtime_refusal_retains_exact_payload_and_local_failure() {
    let (mut app, _) = fixture();
    let snapshot = ExecutionSnapshot::from_bytes(Arc::new(b"G10 L20 P1 X0 Y0\n".to_vec())).unwrap();
    let expected = snapshot.program.memory_bytes().unwrap().clone();
    app.machine_ui.operation_review = Some(OperationReview {
        title: "Invalid generic program".into(),
        detail: "Review fixture".into(),
        operation: ReviewedOperation::Program(snapshot),
        revision: app.revision,
        profile_id: app.machine_ui.active().unwrap().id.clone(),
        position_guard: None,
        frame_guard: None,
    });

    app.run_reviewed_operation();

    let review = app.machine_ui.operation_review.as_ref().unwrap();
    let ReviewedOperation::Program(snapshot) = &review.operation else {
        panic!("review payload changed operation family");
    };
    assert_eq!(&**snapshot.program.memory_bytes().unwrap(), &*expected);
    let failure = app.machine_ui.operation_review_error.as_ref().unwrap();
    assert_eq!(failure.message_key, "machine.operation_start_failed");
    assert!(failure.detail.contains("dedicated reviewed origin"));
    assert_eq!(
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .progress
            .total_lines,
        0
    );
}

#[test]
fn connection_choices_persist_without_document_mutation_or_connecting() {
    let (mut app, _) = fixture();
    app.machine_ui.runtime = None;
    let temporary = tempfile::tempdir().unwrap();
    app.machine_ui.store = CatalogStore::new(temporary.path().join("devices.json"));
    let before = app.doc.clone();
    let history = app.history.undo.len();
    let original = app.machine_ui.active().unwrap().clone();
    let mut second = original.clone();
    second.id = "second".into();
    second.name = "Second".into();
    app.machine_ui.catalog.profiles.push(second);
    app.save_connection_choice(Some("second".into()), Some("virtual://grbl".into()))
        .unwrap();
    assert_eq!(app.machine_ui.active().unwrap().id, "second");
    assert_eq!(
        app.machine_ui.active().unwrap().serial_port,
        "virtual://grbl"
    );
    assert_eq!(app.machine_ui.store.load().unwrap(), app.machine_ui.catalog);
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), history);
    assert!(app.machine_ui.runtime.is_none());
    let saved = app.machine_ui.catalog.clone();
    assert!(app
        .save_connection_choice(Some("missing".into()), None)
        .is_err());
    assert_eq!(app.machine_ui.catalog, saved);
    app.machine_ui.load_error = Some("corrupt preserved file".into());
    assert!(app.save_connection_choice(Some(original.id), None).is_err());
    assert_eq!(app.machine_ui.store.load().unwrap(), saved);
}

#[test]
fn connected_catalog_cannot_be_changed_and_xy_edit_sends_nothing() {
    let (mut app, ctx) = fixture();
    let before = app.machine_ui.catalog.clone();
    assert!(app
        .save_connection_choice(None, Some("different".into()))
        .is_err());
    assert_eq!(app.machine_ui.catalog, before);
    let source = app.doc.clone();
    app.machine_ui.target_xy_mm = [30., 40.];
    assert!(app.machine_ui.operation_review.is_none());
    assert_eq!(
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .progress
            .total_lines,
        0
    );
    let guard = app.position_guard().unwrap();
    app.open_position_review(
        localization::locale(&ctx),
        app.machine_ui.target_xy_mm,
        "Target".into(),
        guard,
    )
    .unwrap();
    assert!(app.machine_ui.operation_review.is_none());
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::JogStarting
    );
    assert_eq!(app.doc, source);
}

#[test]
fn connection_header_and_tools_stay_above_main_tabs_in_desktop_composition() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            super::super::typography::configure(&ctx);
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            localization::set_locale(&ctx, locale);
            let mut app = Studio::initialize(&ctx, true, None);
            app.preferences.display.language = if locale == localization::UiLocale::Italian {
                crate::preferences::LanguagePreference::Italian
            } else {
                crate::preferences::LanguagePreference::English
            };
            app.machine_ui.sidebar_tab = MachineTab::Connection;
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        app.workspace(ctx);
                    },
                );
            }
            let button = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("machine-connect-test-rect")))
                .unwrap();
            let tabs = ctx
                .data_mut(|data| {
                    data.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                        "tab-strip-test",
                        "machine-sections",
                    )))
                })
                .unwrap();
            assert!(
                button.bottom() + 2. <= tabs[0].1.top(),
                "{locale:?} {dark} button={button:?} tabs={:?}",
                tabs[0].1
            );
            assert!((tabs[0].1.bottom() - (1017. - 8.)).abs() < 0.1);
            assert!(app.machine_ui.runtime.is_none());
            assert!(!app.dirty());
        }
    }
}

#[test]
fn machine460_navigation_remains_at_panel_bottom_across_tabs_and_viewports() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for tab in [
            MachineTab::Connection,
            MachineTab::Processing,
            MachineTab::Position,
        ] {
            for size in [Vec2::new(1000., 700.), Vec2::new(1710., 1017.)] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                localization::set_locale(&ctx, locale);
                let mut app = Studio::initialize(&ctx, true, None);
                app.machine_ui.sidebar_tab = tab;
                for _ in 0..4 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            app.top(ctx);
                            app.inspector(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                let tabs = ctx
                    .data_mut(|data| {
                        data.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                            "tab-strip-test",
                            "machine-sections",
                        )))
                    })
                    .unwrap();
                let bottom = ctx
                    .data_mut(|data| {
                        data.get_temp::<f32>(egui::Id::new("machine-panel-bottom-460"))
                    })
                    .unwrap();
                assert!(
                    (tabs[0].1.bottom() - bottom).abs() <= 8.,
                    "{locale:?} {tab:?} {size:?} tabs={:?} panel_bottom={bottom}",
                    tabs[0].1
                );
                assert!(app.machine_ui.runtime.is_none());
                assert!(!app.dirty());
            }
        }
    }
}

#[test]
fn on_demand_tools_keep_buttons_quiet_and_modals_bounded_with_retained_drafts() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            super::super::typography::configure(&ctx);
            let mut app = Studio::initialize(&ctx, true, None);
            app.preferences.display.theme = if dark {
                crate::preferences::ThemePreference::Dark
            } else {
                crate::preferences::ThemePreference::Light
            };
            app.preferences.display.language = if locale == localization::UiLocale::Italian {
                crate::preferences::LanguagePreference::Italian
            } else {
                crate::preferences::LanguagePreference::English
            };
            app.machine_ui.sidebar_tab = MachineTab::Connection;
            app.machine_ui.console_input = "$G".into();
            app.machine_ui.macro_name = "Draft macro".into();
            app.machine_ui.macro_source = "M5\n".into();
            let before = app.doc.clone();
            let catalog = app.machine_ui.catalog.clone();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.));
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        app.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    },
                );
            }
            let buttons = ctx
                .data_mut(|data| {
                    data.get_temp::<Vec<(MachineToolsTab, Rect)>>(egui::Id::new(
                        "machine-tools-buttons-462",
                    ))
                })
                .unwrap();
            assert_eq!(buttons.len(), 4);
            assert_eq!(buttons[2].0, MachineToolsTab::Parameters);
            assert!(buttons.iter().all(|(_, rect)| rect.height() == 32.));
            let target = ctx
                .data_mut(|data| {
                    data.get_temp::<Rect>(egui::Id::new("connection-target-button-462"))
                })
                .unwrap();
            let connect = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("machine-connect-test-rect")))
                .unwrap();
            assert_eq!(target.height(), 36.);
            assert!(
                target.bottom() < connect.top(),
                "port stays between device and Connect"
            );
            assert!(!app.machine_ui.modal_open());
            for tool in [
                MachineToolsTab::Console,
                MachineToolsTab::Macros,
                MachineToolsTab::Diagnostics,
            ] {
                app.machine_ui.tools_tab = tool;
                app.machine_ui.tools_open = true;
                let mut bounds = None;
                for frame in 0..180 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            app.inspector(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                            app.machine_tools_modal(ctx);
                        },
                    );
                    let rect = ctx
                        .data_mut(|data| {
                            data.get_temp::<Rect>(egui::Id::new("machine-tool-bounds-462"))
                        })
                        .unwrap();
                    assert!(screen.contains_rect(rect), "{locale:?} {tool:?}: {rect:?}");
                    if frame >= 3 {
                        if let Some(previous) = bounds {
                            assert_eq!(rect, previous);
                        }
                        bounds = Some(rect);
                    }
                }
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events: vec![egui::Event::Key {
                            key: egui::Key::Escape,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        }],
                        ..Default::default()
                    },
                    |ctx| app.machine_tools_modal(ctx),
                );
                assert!(!app.machine_ui.tools_open);
                assert_eq!(app.machine_ui.console_input, "$G");
                assert_eq!(app.machine_ui.macro_name, "Draft macro");
                assert_eq!(app.machine_ui.macro_source, "M5\n");
                assert_eq!(app.doc, before);
                assert_eq!(app.machine_ui.catalog, catalog);
                assert!(app.machine_ui.runtime.is_none());
                assert!(app.history.undo.is_empty());
            }
        }
    }
}

#[test]
fn idle_tab_actions_belong_to_their_surface_in_both_languages() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for tab in [
            MachineTab::Connection,
            MachineTab::Processing,
            MachineTab::Position,
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            localization::set_locale(&ctx, locale);
            let mut app = Studio::initialize(&ctx, false, None);
            app.machine_ui.sidebar_tab = tab;
            let before = app.doc.clone();
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        app.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    },
                );
                labels = output
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .into_iter()
                    .filter_map(|(_, node)| node.label().map(str::to_owned))
                    .collect();
            }
            let preview = localization::text(&ctx, "preview");
            assert_eq!(
                labels.iter().any(|value| value == &preview),
                tab == MachineTab::Processing,
                "{tab:?} {locale:?}"
            );
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.machine_ui.runtime.is_none());
        }
    }
}

/// Console evidence without the idle status reports the virtual controller
/// publishes on its own schedule. A slow run receives more of them; any
/// command trace or reply still differs.
fn commands_only(records: &[String]) -> Vec<&String> {
    records
        .iter()
        .filter(|record| {
            !(record.starts_with("<Idle|")
                || (record.starts_with("[Host: ")
                    && record.ends_with(" earlier idle messages omitted]")))
        })
        .collect()
}

/// A link that fails on its own, like an unplugged USB cable: never a request.
struct LostLink;
impl crate::machine::MachineTransport for LostLink {
    fn write(&mut self, _: &[u8]) -> Result<usize, String> {
        Err("USB link lost".into())
    }
    fn read(&mut self, _: &mut [u8]) -> Result<crate::machine::TransportPoll, String> {
        Err("USB link lost".into())
    }
}

/// Replaces the live handle with one whose link is lost, then polls the UI
/// until the loss is observed. An unrequested loss is never retired by
/// polling: the ended handle stays so the operator can reconnect.
fn lose_link(app: &mut Studio, ctx: &egui::Context) {
    let profile = app.machine_ui.runtime.as_ref().unwrap().profile().clone();
    app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, LostLink).unwrap());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while app.machine_ui.connected() {
        assert!(std::time::Instant::now() < deadline);
        app.poll_machine(ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    for _ in 0..5 {
        app.poll_machine(ctx);
    }
    assert!(
        app.machine_ui.runtime.is_some(),
        "a lost link stays until reconnect"
    );
}

#[test]
fn recovery456_idle_connection_schedules_ui_polling_and_dead_handle_offers_reconnect() {
    let (mut app, ctx) = fixture();
    // The fixture creates a ready virtual runtime; no hardware is accessed.
    // Warm up egui's initial repaint passes: startup's immediate repaint
    // alone would not establish an ongoing idle publication schedule.
    for _ in 0..5 {
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_machine(ctx));
    }
    let output = ctx.run(egui::RawInput::default(), |ctx| app.poll_machine(ctx));
    assert!(
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
            <= std::time::Duration::from_millis(250)
    );
    assert!(app.machine_ui.connected());
    // A requested disconnect is retired by polling and offers Connect; only
    // a lost link keeps the ended handle and offers Reconnect.
    lose_link(&mut app, &ctx);
    ctx.enable_accesskit();
    localization::set_locale(&ctx, localization::UiLocale::Italian);
    let mut labels = Vec::new();
    for _ in 0..3 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| app.machine_connection_actions(ui, ctx));
                });
            },
        );
        labels = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect::<Vec<_>>();
    }
    assert!(labels.iter().any(|label| label.contains("Riconnetti")));
    let before = app.doc.clone();
    app.toggle_machine_connection(&ctx);
    // The fixture profile names a serial path that does not exist, so the
    // new attempt ends on its own; what Reconnect owes is a new attempt in
    // place of the ended handle, announced as connecting.
    assert!(app.machine_ui.runtime.is_some());
    assert_eq!(
        app.machine_ui.status,
        localization::text(&ctx, "machine.connecting")
    );
    assert_eq!(app.doc, before);
    // Temporary simulator recovery must keep its destination even when the
    // saved active device is physical. This sentinel must never be opened.
    app.machine_ui.runtime = None;
    app.machine_ui.catalog.profiles[0].serial_port = "hardware-must-not-open".into();
    app.connect_simulator(&ctx).unwrap();
    lose_link(&mut app, &ctx);
    app.toggle_machine_connection(&ctx);
    assert_eq!(
        app.machine_ui.active().unwrap().serial_port,
        "virtual://grbl"
    );
    assert!(app.machine_ui.simulator_catalog.is_some());
}

#[test]
fn position_all_controls_fit_with_central_home_and_reference_row_466() {
    for dark in [false, true] {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let (mut app, ctx) = fixture();
            ctx.enable_accesskit();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            localization::set_locale(&ctx, locale);
            app.preferences.panels.right_panel_width = 370.;
            app.machine_ui.sidebar_tab = MachineTab::Position;
            let document = app.doc.clone();
            let catalog = serde_json::to_value(&app.machine_ui.catalog).unwrap();
            let mut labels = Vec::new();
            for _ in 0..4 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        app.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    },
                );
                labels = output.platform_output.accesskit_update.unwrap().nodes;
            }
            let setting_labels =
                ["machine.step", "machine.speed"].map(|key| localization::text(&ctx, key));
            ctx.data_mut(|data| {
                let content = data
                    .get_temp::<Rect>(egui::Id::new("position-content-463"))
                    .unwrap();
                let viewport = data
                    .get_temp::<Rect>(egui::Id::new("machine-auxiliary-test-rect"))
                    .unwrap();
                let arrows = data
                    .get_temp::<Vec<Rect>>(egui::Id::new("position-jog-targets-462"))
                    .unwrap();
                assert!(content.height() <= 340., "{locale:?} {dark}: {content:?}");
                assert!(
                    viewport.contains_rect(content),
                    "{locale:?} {dark}: {content:?} outside {viewport:?}"
                );
                assert!(
                    content.left() >= viewport.left() && content.right() <= viewport.right(),
                    "{content:?} outside {viewport:?}"
                );
                for arrow in arrows {
                    assert_eq!(arrow.size(), Vec2::splat(40.));
                    assert!(content.contains_rect(arrow));
                }
                let fields = setting_labels.map(|label| {
                    let field = data
                        .get_temp::<Rect>(egui::Id::new(("position-setting-464", &label)))
                        .unwrap();
                    assert!(content.contains_rect(field));
                    field
                });
                assert_eq!(fields[0].top(), fields[1].top());
                assert_eq!(fields[0].bottom(), fields[1].bottom());
                assert!(fields[0].right() < fields[1].left());
                let left = data
                    .get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", "nudge-left")))
                    .unwrap()
                    .0;
                assert_eq!(fields[0].height(), 32.);
                assert_eq!(fields[0].center().y, left.center().y);
                assert_eq!(fields[1].center().y, left.center().y);
                for key in ["nudge-up", "nudge-left", "nudge-right", "nudge-down"] {
                    let (button, glyph) = data
                        .get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", key)))
                        .unwrap();
                    assert_eq!(button.center(), glyph.center());
                    assert!(button.contains_rect(glyph));
                }
            });
            let read_label = localization::text(&ctx, "connection.read_position");
            let read = labels
                .iter()
                .find(|(_, node)| node.label() == Some(read_label.as_str()))
                .unwrap();
            assert!(!read.1.is_disabled());
            let names = ["machine.step", "machine.speed"].map(|key| localization::text(&ctx, key));
            let fields = ctx.data_mut(|data| {
                names.map(|name| {
                    data.get_temp::<Rect>(egui::Id::new(("position-setting-464", name)))
                        .unwrap()
                })
            });
            let mut actions = Vec::new();
            for key in [
                "machine.set_origin",
                "machine.clear_origin",
                "machine.parking_hint",
            ] {
                let label = localization::text(&ctx, key);
                let bounds = labels
                    .iter()
                    .find(|(_, node)| node.label() == Some(label.as_str()))
                    .unwrap_or_else(|| panic!("missing {label}"))
                    .1
                    .bounds()
                    .unwrap();
                let rect = Rect::from_min_max(
                    egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                    egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                );
                assert!(rect.top() >= fields[0].bottom());
                let pad_bottom = ctx.data_mut(|data| {
                    data.get_temp::<(Rect, Rect)>(egui::Id::new((
                        "position-icon-464",
                        "nudge-down",
                    )))
                    .unwrap()
                    .0
                    .bottom()
                });
                assert!(rect.top() >= pad_bottom + 12.);
                assert_eq!(rect.height(), 40.);
                actions.push(rect);
            }
            for (i, rect) in actions.iter().enumerate() {
                for other in &actions[i + 1..] {
                    assert!(!rect.intersects(*other));
                }
            }
            assert_eq!(actions[0].top(), actions[1].top());
            assert_eq!(actions[1].top(), actions[2].top());
            ctx.data_mut(|data| {
                let (home, glyph) = data
                    .get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", "machine-home")))
                    .unwrap();
                let up = data
                    .get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", "nudge-up")))
                    .unwrap()
                    .0;
                let left = data
                    .get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", "nudge-left")))
                    .unwrap()
                    .0;
                assert_eq!(home.center(), glyph.center());
                assert_eq!(home.center().x, up.center().x);
                assert_eq!(home.center().y, left.center().y);
            });

            assert_eq!(app.doc, document);
            assert_eq!(
                serde_json::to_value(&app.machine_ui.catalog).unwrap(),
                catalog
            );
            assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
            assert_eq!(
                app.machine_ui.runtime.as_ref().unwrap().status().state,
                RuntimeState::Ready
            );
            assert!(app.machine_ui.operation_review.is_none());
        }
    }
}

fn position_frame_466(
    app: &mut Studio,
    ctx: &egui::Context,
    modifiers: egui::Modifiers,
    events: Vec<egui::Event>,
) {
    let _ = ctx.run(
        egui::RawInput {
            modifiers,
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(370., 600.))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.machine_position_controls(ui));
        },
    );
}

#[test]
fn jog_modifier_feedback_is_readonly_transient_and_stationary_466() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for dark in [false, true] {
            let (mut app, ctx) = fixture();
            ctx.enable_accesskit();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            localization::set_locale(&ctx, locale);
            app.machine_ui.jog_step_mm = 5.;
            let doc = app.doc.clone();
            let mut baseline = None;
            for (mods, expected, factor, editable) in [
                (egui::Modifiers::NONE, 5., "", true),
                (egui::Modifiers::SHIFT, 50., " ×10", false),
                (egui::Modifiers::CTRL, 0.5, " ÷10", false),
                (
                    egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                    5.,
                    " ×1",
                    false,
                ),
                (egui::Modifiers::MAC_CMD, 5., "", true),
                (egui::Modifiers::NONE, 5., "", true),
            ] {
                for _ in 0..3 {
                    position_frame_466(&mut app, &ctx, mods, vec![]);
                }
                ctx.data_mut(|data| {
                    let step = data
                        .get_temp::<(f64, bool, bool, &'static str)>(egui::Id::new(
                            "position-step-466",
                        ))
                        .unwrap();
                    assert_eq!(step, (expected, !editable, true, factor));
                });
                let name = localization::text(&ctx, "machine.step");
                let geometry = ctx.data_mut(|data| {
                    assert_eq!(
                        data.get_temp::<bool>(egui::Id::new(("position-editable-466", &name))),
                        Some(editable)
                    );
                    let content = data
                        .get_temp::<Rect>(egui::Id::new("position-content-463"))
                        .unwrap();
                    (
                        content,
                        data.get_temp::<Rect>(egui::Id::new(("position-setting-464", &name)))
                            .unwrap(),
                        data.get_temp::<Vec<Rect>>(egui::Id::new("position-jog-targets-462"))
                            .unwrap(),
                    )
                });
                if let Some(ref first) = baseline {
                    assert_eq!(&geometry, first);
                } else {
                    baseline = Some(geometry);
                }
                assert_eq!(app.machine_ui.jog_step_mm, 5.);
                assert_eq!(
                    app.machine_ui.runtime.as_ref().unwrap().status().state,
                    RuntimeState::Ready
                );
                assert!(app
                    .machine_ui
                    .runtime
                    .as_ref()
                    .unwrap()
                    .status()
                    .jog_request
                    .is_none());
            }
            for (base, mods, expected) in [
                (20., egui::Modifiers::SHIFT, 200.),
                (0.001, egui::Modifiers::CTRL, 0.0001),
            ] {
                app.machine_ui.jog_step_mm = base;
                position_frame_466(&mut app, &ctx, mods, vec![]);
                ctx.data_mut(|data| {
                    let step = data
                        .get_temp::<(f64, bool, bool, &'static str)>(egui::Id::new(
                            "position-step-466",
                        ))
                        .unwrap();
                    assert_eq!(step.0, expected);
                    assert!(!step.2);
                    assert_eq!(
                        data.get_temp::<(bool, bool)>(egui::Id::new("machine-jog-admission")),
                        Some((true, false))
                    );
                });
                assert_eq!(app.machine_ui.jog_step_mm, base);
            }
            assert_eq!(app.doc, doc);
            assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        }
    }
}

#[test]
fn jog_uses_release_modifiers_and_preserves_base_feed_and_guards_466() {
    for (mods, button, base, expected) in [
        (
            egui::Modifiers::SHIFT,
            egui::PointerButton::Primary,
            5.,
            Some(50.),
        ),
        (
            egui::Modifiers::CTRL,
            egui::PointerButton::Primary,
            5.,
            Some(0.5),
        ),
        (
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
            egui::PointerButton::Primary,
            5.,
            Some(5.),
        ),
        (
            egui::Modifiers::MAC_CMD,
            egui::PointerButton::Primary,
            5.,
            Some(5.),
        ),
        (
            egui::Modifiers::NONE,
            egui::PointerButton::Secondary,
            5.,
            None,
        ),
        (
            egui::Modifiers::CTRL,
            egui::PointerButton::Secondary,
            5.,
            if cfg!(target_os = "macos") {
                Some(0.5)
            } else {
                None
            },
        ),
        (
            egui::Modifiers::SHIFT,
            egui::PointerButton::Primary,
            20.,
            None,
        ),
        (
            egui::Modifiers::CTRL,
            egui::PointerButton::Primary,
            0.001,
            None,
        ),
        (
            egui::Modifiers::CTRL,
            egui::PointerButton::Primary,
            0.015,
            Some(0.002),
        ),
    ] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        app.machine_ui.jog_step_mm = base;
        app.machine_ui.jog_feed_mm_min = 1234.;
        let doc = app.doc.clone();
        for _ in 0..3 {
            position_frame_466(&mut app, &ctx, egui::Modifiers::NONE, vec![]);
        }
        let centre = ctx.data_mut(|data| {
            data.get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", "nudge-right")))
                .unwrap()
                .0
                .center()
        });
        position_frame_466(
            &mut app,
            &ctx,
            mods,
            vec![
                egui::Event::PointerMoved(centre),
                egui::Event::PointerButton {
                    pos: centre,
                    button,
                    pressed: true,
                    modifiers: mods,
                },
            ],
        );
        // Key release can follow mouse release in the same native frame.
        position_frame_466(
            &mut app,
            &ctx,
            egui::Modifiers::NONE,
            vec![egui::Event::PointerButton {
                pos: centre,
                button,
                pressed: false,
                modifiers: mods,
            }],
        );
        let runtime = app.machine_ui.runtime.as_mut().unwrap();
        if let Some(expected) = expected {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                runtime.poll();
                if matches!(
                    runtime.status().state,
                    RuntimeState::Ready | RuntimeState::Complete
                ) && runtime.fresh_work_position(std::time::Duration::from_secs(2))
                        // This virtual controller uses80steps/mm, so the .002mm
                        // command remains observable in TX but quantizes to zero.
                        == Some([if expected == 0.002 { 0. } else { expected }, 0.])
                {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{mods:?}/{button:?}/{base}: {:?}",
                    runtime.status()
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let tx = runtime
                .status()
                .console_records
                .iter()
                .filter(|line| line.contains(" ms TX "))
                .filter_map(|line| line.split_once("] ").map(|(_, payload)| payload))
                .collect::<String>();
            let command = format!("$J=G21 G91 X{expected:.3} Y0.000 F1234.000\n");
            assert!(tx.contains(&command), "{mods:?}/{base}: {tx:?}");
        } else {
            assert_eq!(runtime.status().state, RuntimeState::Ready);
            assert!(runtime.status().jog_request.is_none());
            assert_eq!(
                runtime.fresh_work_position(std::time::Duration::from_secs(2)),
                Some([0., 0.])
            );
        }
        assert_eq!(app.machine_ui.jog_step_mm, base);
        assert_eq!(app.machine_ui.jog_feed_mm_min, 1234.);
        assert_eq!(app.doc, doc);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        assert!(app.machine_ui.operation_review.is_none());
    }
}

#[test]
fn processing_all_options_and_actions_fit_without_mutation_469() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        for dark in [false, true] {
            for size in [
                Vec2::new(1000., 700.),
                Vec2::new(1280., 852.),
                Vec2::new(1710., 1017.),
            ] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                super::super::typography::configure(&ctx);
                localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut app = Studio::initialize(&ctx, true, None);
                app.preferences.panels.right_panel_width = 370.;
                app.machine_ui.sidebar_tab = MachineTab::Processing;
                let doc = app.doc.clone();
                let options = app.daily.options.clone();
                let mut initial = None;
                for head in [false, true, false] {
                    app.daily.show_head = head;
                    app.daily.error = Some("Changed captured position ".repeat(80));
                    for _ in 0..4 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                                ..Default::default()
                            },
                            |ctx| {
                                app.top(ctx);
                                app.inspector(ctx);
                                egui::CentralPanel::default().show(ctx, |_| {});
                            },
                        );
                    }
                    let geometry = ctx.data_mut(|data| {
                        let body = data
                            .get_temp::<Rect>(egui::Id::new("machine-auxiliary-test-rect"))
                            .unwrap();
                        let options = data
                            .get_temp::<Rect>(egui::Id::new("processing-options-467"))
                            .unwrap();
                        let controls = data
                            .get_temp::<Rect>(egui::Id::new("processing-controls-469"))
                            .unwrap();
                        let status = data
                            .get_temp::<Rect>(egui::Id::new("processing-status-467"))
                            .unwrap();
                        let actions = data
                            .get_temp::<[Rect; 3]>(egui::Id::new("processing-actions-467"))
                            .unwrap();
                        let placement = data
                            .get_temp::<Rect>(egui::Id::new("processing-placement-467"))
                            .unwrap();
                        let origin = data
                            .get_temp::<Rect>(egui::Id::new("processing-origin-467"))
                            .unwrap();
                        let tabs = data
                            .get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                                "tab-strip-test",
                                "machine-sections",
                            )))
                            .unwrap();
                        assert_eq!(origin.size(), Vec2::splat(78.));
                        assert!(
                            body.expand(0.5).contains_rect(origin),
                            "{locale:?} {size:?} origin {origin:?} outside {body:?}"
                        );
                        let recipe =
                            data.get_temp::<(Rect, Rect)>(egui::Id::new("layer-recipe-test-rect"));
                        assert_eq!(recipe.is_some(), size.y > 700.);
                        if let Some((recipe, clip)) = recipe {
                            assert!(
                                clip.expand(0.5).contains_rect(recipe),
                                "{locale:?} {size:?} recipe {recipe:?} outside {clip:?}"
                            );
                        } else {
                            let tabs = data
                                .get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                                    "tab-strip-test",
                                    "compact-inspector",
                                )))
                                .unwrap();
                            assert_eq!(tabs.len(), 2);
                        }
                        assert!(placement.right() < origin.left());
                        assert!(controls.bottom() <= tabs[0].1.top());
                        let compact = data
                            .get_temp::<bool>(egui::Id::new("processing-compact-473"))
                            .unwrap_or(false);
                        assert_eq!(controls.height(), if compact { 60. } else { 72. });
                        for action in actions {
                            assert_eq!(action.height(), if compact { 28. } else { 32. });
                            assert!(controls.contains_rect(action));
                        }
                        assert!(
                            actions[0].right() < actions[1].left()
                                && actions[1].right() < actions[2].left()
                        );
                        assert!(status.bottom() <= controls.top());
                        assert!(controls.bottom() <= body.top());
                        if size.y >= 1017. {
                            assert!(
                                body.contains_rect(options),
                                "{locale:?}/{dark}/{size:?}: {options:?} outside {body:?}"
                            );
                        }
                        (options, controls, status, actions, tabs)
                    });
                    if let Some(ref first) = initial {
                        assert_eq!(&geometry, first);
                    } else {
                        initial = Some(geometry);
                    }
                    assert_eq!(app.doc, doc);
                    assert_eq!(app.daily.options, options);
                    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
                    assert!(
                        app.machine_ui.runtime.is_none()
                            && app.machine_ui.start_job.is_none()
                            && app.job.is_none()
                    );
                }
            }
        }
    }
}

#[test]
fn processing_snapshot_cancel_and_origin_click_keep_existing_authorities_467() {
    let (mut app, ctx) = fixture();
    ctx.enable_accesskit();
    app.machine_ui.sidebar_tab = MachineTab::Processing;
    let doc = app.doc.clone();
    let (sender, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    app.machine_ui.start_job = Some(StartJob {
        rx,
        cancel: cancel.clone(),
        revision: app.revision,
        profile_id: app.machine_ui.active().unwrap().id.clone(),
        profile_fingerprint: String::new(),
        connection_epoch: app.machine_action_epoch(),
        daily: None,
        external: None,
        live: None,
        line_map: mpsc::channel().1,
    });
    let render = |app: &mut Studio, events| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.inspector(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
            },
        );
    };
    for _ in 0..4 {
        render(&mut app, vec![]);
    }
    let rects = ctx.data_mut(|data| {
        data.get_temp::<[Rect; 3]>(egui::Id::new("processing-actions-467"))
            .unwrap()
    });
    let pos = rects[0].center();
    render(
        &mut app,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    render(
        &mut app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(cancel.load(Ordering::Acquire));
    assert!(app.machine_ui.start_job.is_none());
    render(&mut app, vec![]);
    assert_eq!(
        ctx.data_mut(|data| data
            .get_temp::<[Rect; 3]>(egui::Id::new("processing-actions-467"))
            .unwrap()),
        rects
    );
    let original = app.daily.options.anchor;
    let origin = ctx.data_mut(|data| {
        data.get_temp::<Rect>(egui::Id::new("processing-origin-467"))
            .unwrap()
    });
    let pos = origin.center();
    for start in [
        super::super::daily_processing::StartFrom::WorkZero,
        super::super::daily_processing::StartFrom::CurrentPosition,
    ] {
        app.daily.options.start = start;
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        render(
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(
            app.daily.options.anchor,
            if start == super::super::daily_processing::StartFrom::WorkZero {
                original
            } else {
                crate::machine::FrameAnchor::Center
            }
        );
    }
    assert_eq!(app.doc, doc);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Ready
    );
    drop(sender);
}

/// 724: the guided test is the ordinary read-only Connect followed by the
/// report dialog with the outcome and the machine log, nothing else.
#[test]
fn connection_test_connects_read_only_and_prepares_the_report() {
    let (mut app, ctx) = fixture();
    let wait = |app: &mut Studio, done: &dyn Fn(&Studio) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while !done(app) {
            app.poll_machine(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    // Already connected: the test does nothing.
    app.start_connection_test(&ctx);
    app.poll_machine(&ctx);
    assert!(!app.feedback.open);
    app.toggle_machine_connection(&ctx);
    wait(&mut app, &|app| !app.machine_ui.connected());
    app.machine_ui.retire_ended_connection();
    assert!(!app.feedback.open);

    // Connect follows the saved port: only the built-in simulator here.
    app.machine_ui.catalog.profiles[0].serial_port = "virtual://grbl".into();
    app.start_connection_test(&ctx);
    wait(&mut app, &|app| app.feedback.open);
    let runtime = app.machine_ui.runtime.as_ref().unwrap();
    assert_eq!(runtime.status().state, RuntimeState::Ready);
    assert!(runtime.connection_alive());
    let report = app.feedback_report(&ctx);
    assert!(report
        .description
        .starts_with(&localization::text(&ctx, "machine.connection_test_report")));
    assert!(report
        .description
        .contains(&localization::text(&ctx, "machine.lifecycle.ready")));
    assert!(report.machine_communication.is_some());
    assert!(report.project.is_none() && report.conversation.is_none());
    // One report per test.
    app.feedback.open = false;
    app.poll_machine(&ctx);
    assert!(!app.feedback.open);
}

#[test]
fn processing_pause_resume_stop_keep_exact_targets_and_dispatch_once_467() {
    check_processing_controls(false);
}

#[cfg(debug_assertions)]
#[test]
fn camera_monitor_keeps_pause_resume_and_stop_reachable_865() {
    check_processing_controls(true);
}

fn check_processing_controls(monitor: bool) {
    let (mut app, ctx) = fixture();
    #[cfg(debug_assertions)]
    if monitor {
        app.start_camera_fixture(&ctx);
    }
    ctx.enable_accesskit();
    app.machine_ui.sidebar_tab = MachineTab::Processing;
    let doc = app.doc.clone();
    let render = |app: &mut Studio, events| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.inspector(ctx);
                if monitor {
                    app.bed_monitor(ctx);
                }
                egui::CentralPanel::default().show(ctx, |_| {});
            },
        );
    };
    for _ in 0..3 {
        render(&mut app, vec![]);
    }
    let geometry = || {
        ctx.data_mut(|data| {
            (
                data.get_temp::<[Rect; 3]>(egui::Id::new("processing-actions-467"))
                    .unwrap(),
                data.get_temp::<Rect>(egui::Id::new("processing-controls-469"))
                    .unwrap(),
                data.get_temp::<Rect>(egui::Id::new("processing-options-467"))
                    .unwrap(),
            )
        })
    };
    let initial = geometry();
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start(
            // 724 streams as fast as the simulator acknowledges: the job
            // must still be running when Pause, Resume and Stop are pressed.
            ExecutionSnapshot::from_bytes(Arc::new("G1 X1 F1000 S0\n".repeat(65_536).into_bytes()))
                .unwrap(),
        )
        .unwrap();
    wait_motion_state(&mut app, &ctx, RuntimeState::Running);
    app.select_single(Some(doc.objects[0].id));
    assert!(app.machine_busy());
    assert!(app.rotation_context().is_none());
    assert!(!app.stage_test_translation(5.));
    assert!(!app.dispatch_menu(&ctx, crate::native_menu::Action::RotateClockwise));
    app.place_selection_reference(4, None);
    assert!(app.arrangement_job.is_none());
    assert_eq!(app.doc, doc);
    app.select_single(None);
    for (action, wanted) in [
        (1, RuntimeState::Holding),
        (1, RuntimeState::Running),
        (2, RuntimeState::Ready),
    ] {
        render(&mut app, vec![]);
        assert_eq!(geometry(), initial);
        let enabled = ctx.data_mut(|data| {
            data.get_temp::<[bool; 3]>(egui::Id::new("processing-enabled-467"))
                .unwrap()
        });
        assert!(enabled[action]);
        assert!(!enabled[0]);
        let pos = initial.0[action].center();
        let pressed = std::time::Instant::now();
        render(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        render(
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        wait_motion_state(&mut app, &ctx, wanted);
        println!("monitor {monitor} to {wanted:?}: {:?}", pressed.elapsed());
    }
    render(&mut app, vec![]);
    assert_eq!(geometry(), initial);
    assert_eq!(app.doc, doc);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
}

#[test]
fn processing_preview_cancel_keeps_progress_and_footer_bounds_467() {
    let (mut app, ctx) = fixture();
    ctx.enable_accesskit();
    app.machine_ui.sidebar_tab = MachineTab::Processing;
    let doc = app.doc.clone();
    let render = |app: &mut Studio, events| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.inspector(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
            },
        );
    };
    for _ in 0..3 {
        render(&mut app, vec![]);
    }
    let bounds = || {
        ctx.data_mut(|data| {
            (
                data.get_temp::<[Rect; 3]>(egui::Id::new("processing-actions-467"))
                    .unwrap(),
                data.get_temp::<Rect>(egui::Id::new("processing-status-467"))
                    .unwrap(),
                data.get_temp::<Rect>(egui::Id::new("processing-options-467"))
                    .unwrap(),
            )
        })
    };
    let before = bounds();
    let (sender, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx,
        progress: Arc::new(Mutex::new(None)),
        cancel: cancel.clone(),
        revision: app.revision,
    });
    render(&mut app, vec![]);
    assert_eq!(bounds(), before);
    let pos = before.0[0].center();
    render(
        &mut app,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    render(
        &mut app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(cancel.load(Ordering::Acquire));
    render(&mut app, vec![]);
    assert_eq!(bounds(), before);
    assert!(
        !ctx.data_mut(|data| data
            .get_temp::<[bool; 3]>(egui::Id::new("processing-enabled-467"))
            .unwrap())[0]
    );
    assert_eq!(app.doc, doc);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Ready
    );
    app.job = None;
    drop(sender);
}

#[test]
fn central_home_opens_only_its_review_and_never_dispatches_a_jog_465() {
    for configured in [false, true] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        if configured {
            app.machine_ui.catalog.profiles[0].homing = HomingAssumption::ControllerConfigured;
            app.machine_ui.runtime = Some(
                RuntimeHandle::connect_virtual(app.machine_ui.active().unwrap().clone()).unwrap(),
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while app
                .machine_ui
                .runtime
                .as_mut()
                .unwrap()
                .poll()
                .home_admission
                .is_none()
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "Home admission timeout"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        let before = app.doc.clone();
        let render = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.machine_jog_pad(ui, true, Some([0., 0.])));
                },
            );
        };
        for _ in 0..3 {
            render(&mut app, vec![]);
        }
        let centre = ctx.data_mut(|data| {
            data.get_temp::<(Rect, Rect)>(egui::Id::new(("position-icon-464", "machine-home")))
                .unwrap()
                .0
                .center()
        });
        render(
            &mut app,
            vec![
                egui::Event::PointerMoved(centre),
                egui::Event::PointerButton {
                    pos: centre,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        render(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: centre,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(
            app.machine_ui.runtime.as_ref().unwrap().status().state,
            RuntimeState::Ready
        );
        assert!(app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .jog_request
            .is_none());
        assert_eq!(app.machine_ui.operation_review.is_some(), configured);
        if let Some(review) = &app.machine_ui.operation_review {
            assert!(matches!(review.operation, ReviewedOperation::Home(_)));
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    }
}

#[test]
fn position_jog_keeps_body_and_cancel_stationary_in_both_languages() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let (mut app, ctx) = fixture();
        localization::set_locale(&ctx, locale);
        app.machine_ui.sidebar_tab = MachineTab::Position;
        let render = |app: &mut Studio| {
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        app.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    },
                );
            }
            ctx.data_mut(|data| {
                (
                    data.get_temp::<Rect>(egui::Id::new("machine-auxiliary-test-rect"))
                        .unwrap(),
                    data.get_temp::<Rect>(egui::Id::new("position-cancel-test-rect"))
                        .unwrap(),
                    data.get_temp::<Vec<Rect>>(egui::Id::new("position-jog-targets-462"))
                        .unwrap(),
                )
            })
        };
        let before_doc = app.doc.clone();
        let idle = render(&mut app);
        assert_eq!(idle.2.len(), 4);
        let profile = app.machine_ui.active().unwrap().clone();
        let jog =
            crate::machine::build_incremental_jog(&profile, [0., 0.], [5., 0.], 1000.).unwrap();
        app.machine_ui
            .runtime
            .as_mut()
            .unwrap()
            .start_jog(&profile, jog)
            .unwrap();
        let active = render(&mut app);
        assert_eq!(
            idle, active,
            "{locale:?}: Position shifted on Jog admission"
        );
        assert!(
            active.1.bottom() <= active.0.top(),
            "Cancel must remain outside scrolling content"
        );
        app.machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .cancel_jog()
            .unwrap();
        assert_eq!(app.doc, before_doc);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn machine_sections_preserve_document_catalog_and_virtual_connection() {
    let (mut app, ctx) = fixture();
    ctx.enable_accesskit();
    let before = app.doc.clone();
    let catalog = serde_json::to_value(&app.machine_ui.catalog).unwrap();
    let revision = app.revision;
    let history = app.history.undo.len();
    for tab in [
        MachineTab::Connection,
        MachineTab::Position,
        MachineTab::Processing,
    ] {
        app.machine_ui.sidebar_tab = tab;
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    app.inspector(ctx);
                    egui::CentralPanel::default().show(ctx, |_| {});
                },
            ));
        }
        let panel =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-sidebar"))
                .unwrap()
                .rect;
        assert!(
            panel.width() <= app.preferences.panels.right_panel_width + 1.,
            "{tab:?} expanded to {panel:?}"
        );
        let (controls, clip) = ctx
            .data_mut(|data| {
                data.get_temp::<(Rect, Rect)>(egui::Id::new("machine-essential-test-rect"))
            })
            .unwrap();
        assert!(controls.top() >= clip.top() && controls.bottom() <= clip.bottom());
        let update = output.unwrap().platform_output.accesskit_update.unwrap();
        assert!(update
            .nodes
            .iter()
            .any(|(_, node)| node.role() == egui::accesskit::Role::Tab));
        assert!(app.machine_ui.runtime.is_some());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert_eq!(app.history.undo.len(), history);
        assert_eq!(
            serde_json::to_value(&app.machine_ui.catalog).unwrap(),
            catalog
        );
    }
    app.machine_ui.runtime = None;
    super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::Italian);
    for tab in [
        MachineTab::Connection,
        MachineTab::Position,
        MachineTab::Processing,
    ] {
        app.machine_ui.sidebar_tab = tab;
        for _ in 0..4 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    app.inspector(ctx);
                    egui::CentralPanel::default().show(ctx, |_| {});
                },
            );
        }
        let panel =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-sidebar"))
                .unwrap()
                .rect;
        assert!(
            panel.width() <= app.preferences.panels.right_panel_width + 1.,
            "{tab:?} expanded to {panel:?}"
        );
        assert!(app.machine_ui.runtime.is_none());
        assert_eq!(app.doc, before);
    }
}

#[test]
fn offline_outline_switches_shapes_and_cancels_without_connection_or_history() {
    let (mut app, _) = fixture();
    app.machine_ui.runtime = None;
    use crate::geometry::Op;
    app.doc.objects[0].geometry = Geometry::Path {
        ops: vec![Op::M([0., 0.]), Op::L([10., 0.]), Op::L([0., 10.]), Op::Z],
    };
    app.preview =
        Some(crate::preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap());
    let before = app.doc.clone();
    app.open_frame_review();
    assert!(matches!(
        app.machine_ui.frame_editor.as_ref().unwrap().draft.mode,
        crate::machine::FramePlacementMode::Absolute(_)
    ));
    for shape in [
        crate::machine::FrameShape::Rectangle,
        crate::machine::FrameShape::Hull,
    ] {
        app.machine_ui.frame_editor.as_mut().unwrap().draft.shape = shape;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            app.poll_frame_outline();
            if app
                .machine_ui
                .frame_editor
                .as_ref()
                .unwrap()
                .outline
                .as_ref()
                .is_some_and(|o| o.shape == shape)
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let editor = app.machine_ui.frame_editor.as_ref().unwrap();
        assert_eq!(
            editor.outline.as_ref().unwrap().perimeter_um.len(),
            if shape == crate::machine::FrameShape::Hull {
                3
            } else {
                4
            }
        );
        assert!(app.prepare_frame().is_err());
        assert!(app.machine_ui.runtime.is_none());
        assert!(app.machine_ui.operation_review.is_none());
        assert_eq!(app.doc, before);
    }
    app.machine_ui.frame_editor.as_mut().unwrap().draft.shape =
        crate::machine::FrameShape::Rectangle;
    app.poll_frame_outline();
    let cancel = app
        .machine_ui
        .frame_editor
        .as_ref()
        .unwrap()
        .outline_job
        .as_ref()
        .unwrap()
        .cancel
        .clone();
    app.cancel_frame();
    assert!(cancel.load(Ordering::Relaxed));
    assert!(app.machine_ui.frame_editor.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
#[test]
fn typed_hull_frame_from_nonzero_head_returns_exactly_without_intermediate_completion() {
    let (mut app, ctx) = fixture();
    let profile = app.machine_ui.active().unwrap().clone();
    let jog = crate::machine::build_absolute_jog(&profile, [0., 0.], [50., 60.], 1000.).unwrap();
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start_jog(&profile, jog)
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.machine_ui.runtime.as_mut().unwrap().poll().state != RuntimeState::Complete {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    super::daily_integration_tests::adopt(&mut app, &ctx);
    open_ready_frame(&mut app);
    app.machine_ui.frame_editor.as_mut().unwrap().draft.shape = crate::machine::FrameShape::Hull;
    app.machine_ui.frame_editor.as_mut().unwrap().draft.anchor =
        crate::machine::FrameAnchor::Center;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        app.poll_frame_outline();
        if app
            .machine_ui
            .frame_editor
            .as_ref()
            .unwrap()
            .outline
            .as_ref()
            .is_some_and(|o| o.shape == crate::machine::FrameShape::Hull)
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let before = app.doc.clone();
    app.prepare_frame().unwrap();
    let job = app.machine_ui.frame_job.take().unwrap();
    let prepared = job
        .rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert_eq!(prepared.proposal.start_um, [50000, 60000]);
    app.machine_ui.operation_review = Some(OperationReview {
        title: "Hull Frame".into(),
        detail: String::new(),
        operation: ReviewedOperation::Frame(prepared.execution),
        revision: app.revision,
        profile_id: profile.id,
        position_guard: None,
        frame_guard: Some(job.guard.clone()),
    });
    app.machine_ui.frame_editor = None;
    app.run_reviewed_operation();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let status = app.machine_ui.runtime.as_mut().unwrap().poll();
        if status.state == RuntimeState::Complete {
            assert_eq!(status.work_position_mm, Some([50., 60.]));
            assert_eq!(
                status.progress.acknowledged_lines,
                status.progress.total_lines
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}: {}",
            status.state,
            status.message
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
#[test]
fn contour334_click_runs_validated_frame_without_confirmation_or_document_mutation() {
    let (mut app, ctx) = fixture();
    super::daily_integration_tests::adopt(&mut app, &ctx);
    open_ready_frame(&mut app);
    let before = app.doc.clone();
    app.machine_ui
        .frame_editor
        .as_mut()
        .unwrap()
        .requested_action = true;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.machine_ui.runtime.as_mut().unwrap().poll();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.machine_operation_modal(ctx)
        });
        assert!(
            app.machine_ui.operation_review.is_none(),
            "Contour must not show confirmation"
        );
        let state = app.machine_ui.runtime.as_ref().unwrap().status();
        if matches!(state.state, RuntimeState::Running | RuntimeState::Complete)
            && state.progress.total_lines > 0
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{}", state.message);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn frame_reference_form_aligns_xy_and_preserves_precise_drafts_333() {
    for decimals in [0, 2, 6] {
        let (mut app, ctx) = fixture();
        // Absolute targets are editable only before the plan has been placed.
        app.machine_ui.runtime = None;
        app.preferences.display.decimal_places = decimals;
        ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
        super::daily_integration_tests::adopt(&mut app, &ctx);
        app.open_frame_review();
        let editor = app.machine_ui.frame_editor.as_mut().unwrap();
        editor.absolute_target = [100.123456789, 100.987654321];
        editor.draft.mode = crate::machine::FramePlacementMode::Absolute(editor.absolute_target);
        editor.draft.feed_mm_min = 1000.123456789;
        let before = editor.draft.clone();
        for dark in [false, true] {
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1710., 985.),
                    )),
                    ..Default::default()
                },
                |ctx| app.frame_placement_modal(ctx),
            );
            let feed = ctx
                .data_mut(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("frame-feed-layout-242"))
                })
                .unwrap();
            let heads = [0, 1].map(|axis| {
                ctx.data_mut(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new(("frame-head-layout-333", axis)))
                })
                .unwrap()
            });
            assert!(heads[0].top() >= feed.bottom());
            assert!(heads[1].top() >= heads[0].bottom());
            assert!(
                (heads[0].left() - heads[1].left()).abs() < 0.1,
                "X/Y fields must share one column"
            );
            let footer = ["frame.rectangle_action", "frame.hull_action"].map(|key| {
                ctx.data_mut(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new(("frame-action-layout-333", key)))
                })
                .unwrap()
            });
            let close = ctx
                .data_mut(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("frame-close-layout-333"))
                })
                .unwrap();
            assert!(footer[0].right() <= footer[1].left());
            assert!(footer[1].right() <= close.left());
            assert!((footer[0].bottom() - close.bottom()).abs() < 0.1);
            assert!(footer[0].top() > heads[1].bottom());
            assert!(
                close.bottom() < 985.,
                "footer must remain inside the viewport"
            );
            let current = &app.machine_ui.frame_editor.as_ref().unwrap().draft;
            assert_eq!(
                current.mode, before.mode,
                "display precision must not round coordinates"
            );
            assert_eq!(
                current.feed_mm_min, before.feed_mm_min,
                "display precision must not round speed"
            );
            assert!(app.history.undo.is_empty());
        }
    }
}

#[test]
fn frame_requires_post_open_observation_and_all_absolute_anchors_share_immutable_input() {
    let (mut app, ctx) = fixture();
    // The fixture's original preview predates the virtual connection.
    let unplaced = app.preview.as_ref().unwrap().plan.clone();
    let profile = app.machine_ui.active().unwrap().clone();
    app.open_frame_review();
    assert!(app.machine_ui.frame_editor.is_none());
    super::daily_integration_tests::adopt(&mut app, &ctx);
    app.open_frame_review();
    assert!(!app.frame_position_ready());
    assert!(app
        .prepare_frame()
        .unwrap_err()
        .contains("new current-position"));
    open_ready_frame(&mut app);
    let before = app.doc.clone();
    let original_plan = app.preview.as_ref().unwrap().plan.clone();
    for anchor in crate::machine::FrameAnchor::ALL {
        let editor = app.machine_ui.frame_editor.as_mut().unwrap();
        editor.draft.anchor = anchor;
        editor.draft.mode = crate::machine::FramePlacementMode::Absolute([100., 100.]);
        let mut offline = editor.draft.clone();
        offline.plan_id = unplaced.id.clone();
        let free = crate::machine::build_placed_frame_cancellable(
            &unplaced,
            &profile,
            &offline,
            [0., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(free.anchor_target_um, [100000, 100000]);
        assert_eq!(free.source_plan_id, unplaced.id);

        // A connected plan must retain the placement reviewed in Preview.
        let expected =
            crate::machine::frame_anchor(editor.outline.as_ref().unwrap().source_bounds_um, anchor);
        assert!(app
            .prepare_frame()
            .unwrap_err()
            .contains("retain the finalized daily placement"));
        assert!(app.machine_ui.frame_job.is_none());
        app.machine_ui.frame_editor.as_mut().unwrap().draft.mode =
            crate::machine::FramePlacementMode::Absolute(expected.map(|v| f64::from(v) / 1000.));
        app.prepare_frame().unwrap();
        let job = app.machine_ui.frame_job.take().unwrap();
        let proposal = job
            .rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .proposal;
        assert_eq!(proposal.anchor_target_um, expected);
        assert_eq!(proposal.start_um, [0, 0]);
        assert_eq!(proposal.source_plan_id, original_plan.id);
        assert_eq!(app.doc, before);
        assert_eq!(app.preview.as_ref().unwrap().plan.data, original_plan.data);
        assert!(app.history.undo.is_empty());
    }
    app.machine_ui.frame_editor = None;
    app.machine_ui.runtime = None;
    assert!(app.frame_available());
    app.open_frame_review();
    assert!(app.machine_ui.frame_editor.is_none());
    super::daily_integration_tests::adopt(&mut app, &ctx);
    app.open_frame_review();
    assert!(app.machine_ui.frame_editor.is_some());
    assert!(!app.frame_position_ready());
}
#[test]
fn frame_review_guard_binds_plan_page_revision_profile_epoch_and_quantized_position() {
    let (mut app, ctx) = fixture();
    super::daily_integration_tests::adopt(&mut app, &ctx);
    open_ready_frame(&mut app);
    let before = app.doc.clone();
    app.prepare_frame().unwrap();
    let guard = app.machine_ui.frame_job.as_ref().unwrap().guard.clone();
    assert!(app.frame_guard_current(&guard));
    for altered in [
        FrameReviewGuard {
            revision: guard.revision + 1,
            ..guard.clone()
        },
        FrameReviewGuard {
            page_id: guard.page_id + 1,
            ..guard.clone()
        },
        FrameReviewGuard {
            plan_id: "f".repeat(64),
            ..guard.clone()
        },
        FrameReviewGuard {
            connection_epoch: guard.connection_epoch + 1,
            ..guard.clone()
        },
        FrameReviewGuard {
            start_um: [1, 0],
            ..guard.clone()
        },
    ] {
        assert!(!app.frame_guard_current(&altered));
    }
    let mut altered = guard.clone();
    altered.profile.name.push_str(" changed");
    assert!(!app.frame_guard_current(&altered));
    app.machine_ui.frame_job = None;
    app.machine_ui.frame_editor = None;
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
#[test]
fn reviewed_frame_executes_once_on_virtual_controller_without_document_mutation() {
    let (mut app, ctx) = fixture();
    super::daily_integration_tests::adopt(&mut app, &ctx);
    open_ready_frame(&mut app);
    app.prepare_frame().unwrap();
    let job = app.machine_ui.frame_job.take().unwrap();
    let prepared = job
        .rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert!(app.frame_guard_current(&job.guard));
    let before = app.doc.clone();
    app.machine_ui.frame_editor = None;
    app.machine_ui.operation_review = Some(OperationReview {
        title: "Frame virtual".into(),
        detail: String::new(),
        operation: ReviewedOperation::Frame(prepared.execution),
        revision: app.revision,
        profile_id: job.guard.profile.id.clone(),
        position_guard: None,
        frame_guard: Some(job.guard.clone()),
    });
    app.run_reviewed_operation();
    assert!(app.machine_ui.operation_review.is_none());
    app.run_reviewed_operation();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let status = app.machine_ui.runtime.as_mut().unwrap().poll();
        if status.state == RuntimeState::Complete {
            assert!(status.progress.acknowledged_lines > 0);
            assert_eq!(
                status.progress.acknowledged_lines,
                status.progress.total_lines
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "virtual Frame completion timeout: {:?}: {}",
            status.state,
            status.message
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
#[test]
fn frame_cancel_wins_ready_worker_and_stale_review_cannot_start() {
    let (mut app, ctx) = fixture();
    super::daily_integration_tests::adopt(&mut app, &ctx);
    open_ready_frame(&mut app);
    app.prepare_frame().unwrap();
    let guard = app.machine_ui.frame_job.as_ref().unwrap().guard.clone();
    let before = app.doc.clone();
    app.machine_ui.frame_job = None;
    app.machine_ui.frame_editor = None;
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        app.frame_placement_modal(ctx)
    });
    assert!(app.machine_ui.operation_review.is_none());
    assert_eq!(app.doc, before);
    let plan = &app.preview.as_ref().unwrap().plan;
    let draft = crate::machine::FramePlacementDraft {
        shape: crate::machine::FrameShape::Rectangle,
        plan_id: plan.id.clone(),
        anchor: crate::machine::FrameAnchor::BottomLeft,
        mode: crate::machine::FramePlacementMode::FreshCurrent,
        feed_mm_min: 1000.,
    };
    let proposal = crate::machine::build_placed_frame_cancellable(
        plan,
        &guard.profile,
        &draft,
        [0., 0.],
        &AtomicBool::new(false),
    )
    .unwrap();
    app.machine_ui.operation_review = Some(OperationReview {
        title: "Frame".into(),
        detail: String::new(),
        operation: ReviewedOperation::Frame(
            crate::machine::DirectFrame::admit(&proposal, &AtomicBool::new(false)).unwrap(),
        ),
        revision: app.revision,
        profile_id: guard.profile.id.clone(),
        position_guard: None,
        frame_guard: Some(guard),
    });
    app.revision += 1;
    app.run_reviewed_operation();
    assert!(app.machine_ui.operation_review.is_some());
    assert_eq!(
        app.machine_ui
            .operation_review_error
            .as_ref()
            .unwrap()
            .message_key,
        "machine.review.document_changed"
    );
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Ready
    );
    app.run_reviewed_operation();
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn low_power_final_detail_never_reuses_laser_off_claim() {
    let ctx = egui::Context::default();
    let values = [
        ("shape", "Rectangle".to_owned()),
        ("feed", "1000".to_owned()),
        ("target", "X10 Y10".to_owned()),
        ("entry", "X10 Y10".to_owned()),
        ("bounds", "X10..20 Y10..20".to_owned()),
        ("start", "X0 Y0".to_owned()),
        ("power", "10".to_owned()),
        ("percent", "1.0".to_owned()),
    ];
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        let title = localization::text(&ctx, "frame.power_review_title");
        let detail = localization::text_with(&ctx, "frame.power_review_detail", &values);
        assert!(!title.to_ascii_lowercase().contains("laser off"));
        assert!(!title.to_ascii_lowercase().contains("laser spento"));
        assert!(detail.contains("M4"));
        assert!(detail.contains("S10"));
        assert!(detail.contains("1.0%"));
        assert!(detail.contains("S0"));
        assert!(detail.contains("M5"));
        assert!(!detail.contains("all movement is laser off"));
        assert!(!detail.contains("tutti i movimenti sono a laser spento"));
        assert!(!detail.contains("{shape}"));
    }
}

#[test]
fn compact_inspector_keeps_actions_and_manual_air_reachable() {
    use crate::machine::automation::{Air, Settings};
    let (mut app, ctx) = fixture();
    ctx.set_os(egui::os::OperatingSystem::Windows);
    typography::configure(&ctx);
    localization::set_locale(&ctx, localization::UiLocale::Italian);
    let id = app.machine_ui.active().unwrap().id.clone();
    app.machine_ui.preferences.automations.insert(
        id,
        Settings {
            air: Air::M7,
            whole_job: false,
            hooks: vec![],
        },
    );
    let before = app.doc.clone();
    let rect = |name| {
        ctx.data(|d| d.get_temp::<Rect>(egui::Id::new(name)))
            .unwrap()
    };
    let tabs = |name| {
        ctx.data(|d| d.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new(("tab-strip-test", name))))
            .unwrap()
    };
    for (width, height, dpi) in [
        (1366., 768., 1.),
        (1366., 696., 1.),
        (1280., 648., 1.),
        (1024., 600., 1.),
        (1093., 557., 1.25),
        (911., 464., 1.5),
        (900., 450., 1.),
    ] {
        let size = Vec2::new(width, height);
        let frame = |app: &mut Studio, events| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(dpi);
            let _ = ctx.run(input, |ctx| app.workspace(ctx));
        };
        for _ in 0..4 {
            frame(&mut app, vec![]);
        }
        let sidebar = rect("sidebar-content-test-rect");
        let body = rect("machine-auxiliary-test-rect");
        let (actions, clip) = ctx
            .data(|d| d.get_temp::<(Rect, Rect)>(egui::Id::new("machine-essential-test-rect")))
            .unwrap();
        assert!(
            body.height() >= 55. && actions.bottom() <= clip.bottom(),
            "{size:?} {actions:?} {body:?}"
        );
        for (_, tab) in tabs("machine-sections") {
            assert!(
                sidebar.expand(1.).contains_rect(tab),
                "{size:?} {tab:?} {sidebar:?}"
            );
        }
        if !body.expand(1.).contains_rect(rect("manual-air-row")) {
            frame(
                &mut app,
                vec![
                    egui::Event::PointerMoved(body.center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0., -400.),
                        modifiers: Default::default(),
                    },
                ],
            );
            for _ in 0..12 {
                frame(&mut app, vec![]);
            }
        }
        let air = rect("manual-air-row");
        assert!(
            body.expand(1.).contains_rect(air),
            "{size:?} air {air:?} body {body:?}"
        );
        if height <= 600. {
            for index in [0, 1] {
                let pos = tabs("compact-inspector")[index].1.center();
                for pressed in [true, false] {
                    frame(
                        &mut app,
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                    );
                }
                frame(&mut app, vec![]);
                assert_eq!(
                    ctx.data(|d| d.get_temp::<bool>(egui::Id::new("compact-inspector-machine"))),
                    Some(index == 1)
                );
                if index == 0 {
                    assert!(rect("layer-table-five-473").height() >= 172.);
                }
            }
        }
        assert_eq!(app.doc, before);
    }
}

#[test]
fn grbl800_search_and_footer_stay_visible_and_clear_restores_the_list() {
    let (mut app, ctx) = fixture();
    super::super::typography::configure(&ctx);
    localization::set_locale(&ctx, localization::UiLocale::English);
    ctx.enable_accesskit();
    app.machine_ui.tools_open = true;
    app.machine_ui.tools_tab = MachineToolsTab::Parameters;
    let before = app.doc.clone();
    // Keep input/layout independent of the worker's periodic status query.
    let snapshot = crate::machine::parameters::Snapshot {
        profile: app.machine_ui.active().unwrap().clone(),
        epoch: app.machine_action_epoch().unwrap(),
        build: "1.1h".into(),
        writable: true,
        values: (0..=6)
            .chain(10..=13)
            .chain(20..=27)
            .map(|id| (id, "0".into()))
            .collect(),
    };
    app.machine_ui.parameters = Some(parameters::Editor::with_snapshot(snapshot));
    let render =
        |app: &mut Studio, events| manager_frame(&ctx, events, |ctx| app.machine_tools_modal(ctx));
    for _ in 0..4 {
        render(&mut app, vec![]);
    }
    let text = |key| localization::text(&ctx, key);
    let out = render(&mut app, vec![]);
    let search = painted_text(&out, &text("grbl.search")).unwrap().0;
    pointer_click(&ctx, search.center(), |ctx| app.machine_tools_modal(ctx));
    render(&mut app, vec![egui::Event::Text("$23".into())]);
    let filtered = render(&mut app, vec![]);
    assert!(painted_text(&filtered, &text("grbl.p23")).is_some());
    assert!(painted_text(&filtered, &text("grbl.p0")).is_none());
    let clear = named_buttons(&filtered, &text("grbl.clear"))[0].0;
    pointer_click(&ctx, clear.center(), |ctx| app.machine_tools_modal(ctx));
    for size in [Vec2::new(1366., 768.), Vec2::new(1024., 600.)] {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let frame = |app: &mut Studio| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| app.machine_tools_modal(ctx),
            )
        };
        for _ in 0..3 {
            frame(&mut app);
        }
        let out = frame(&mut app);
        for key in ["grbl.title", "grbl.p0", "grbl.help6", "grbl.draft"] {
            let (rect, clip, elided, _) = painted_text(&out, &text(key)).unwrap();
            assert!(
                !elided && screen.contains_rect(rect) && clip.contains_rect(rect),
                "{key} at {size:?}: {rect:?} in {clip:?}"
            );
        }
        let review = named_buttons(&out, &text("grbl.review"))[0].0;
        assert!(screen.contains_rect(review));
        assert!(review.contains(egui::pos2(
            review.center().x,
            painted_text(&out, &text("grbl.draft"))
                .unwrap()
                .0
                .center()
                .y
        )));
    }
    assert_eq!(before, app.doc);
}

#[test]
fn console803_enable_confirm_cancel_reconnect_and_job_lock() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    app.machine_ui.console_input = "G21".into();
    app.send_console_line(&ctx);
    assert!(app.machine_ui.console.pending.is_none());
    let epoch = app.console_session().unwrap();
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .enable_console(true);
    app.send_console_line(&ctx);
    assert_eq!(app.machine_ui.console.pending.as_ref().unwrap().0, epoch);
    app.machine_ui.console_input = "G90".into();
    app.confirm_console_line();
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Ready
    );
    app.send_console_line(&ctx);
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .enable_console(false);
    app.confirm_console_line();
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Ready
    );
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .enable_console(true);
    app.send_console_line(&ctx);
    app.confirm_console_line();
    assert!(app.console_session().is_none());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.console_session().is_none() {
        app.poll_machine(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let r = app.machine_ui.runtime.as_mut().unwrap();
    assert!(r.console_enabled());
    assert!(r.manual_completed());
    assert_eq!(r.status().state, RuntimeState::Complete);
    assert_eq!(
        app.machine_ui.status_presentation(&ctx).summary,
        localization::text(&ctx, "console.completed")
    );
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G90\n".to_vec())).unwrap())
        .unwrap();
    while app.console_session().is_none() {
        app.poll_machine(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let r = app.machine_ui.runtime.as_mut().unwrap();
    assert!(!r.console_enabled());
    assert!(!r.manual_completed());
    r.enable_console(true);
    let profile = r.profile().clone();
    r.disconnect().unwrap();
    assert!(!r.console_enabled());
    wait_for_connection_release(&mut app, &ctx);
    app.machine_ui.runtime = Some(RuntimeHandle::connect_virtual(profile).unwrap());
    while app.console_session().is_none() {
        app.poll_machine(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_ne!(app.console_session(), Some(epoch));
    assert!(!app.machine_ui.runtime.as_ref().unwrap().console_enabled());
    assert_eq!(app.doc, before);
}

#[test]
fn console803_transfer_replaces_example_but_preserves_macro_edits() {
    let (mut app, _) = fixture();
    assert!(app.macro_draft_available("$G"));
    app.machine_ui.macro_name = "My command".into();
    assert!(!app.macro_draft_available("$G"));
    app.machine_ui.macro_name.clear();
    app.machine_ui.macro_source = "G21".into();
    assert!(!app.macro_draft_available("$G"));
    assert!(app.macro_draft_available("G21"));
}

#[test]
fn console_g10_requires_unlock_then_sends_without_another_review() {
    let (mut app, ctx) = fixture();
    let before = app.doc.clone();
    app.machine_ui.tools_open = true;
    app.machine_ui.console_input = "g10l20p1x0y0".into();
    app.send_console_line(&ctx);
    assert!(app.machine_ui.operation_review.is_none());
    assert_eq!(app.machine_ui.console_input, "g10l20p1x0y0");
    let rt = app.machine_ui.runtime.as_mut().unwrap();
    assert_eq!(rt.status().state, RuntimeState::Ready);
    rt.enable_console(true);
    app.send_console_line(&ctx);
    assert!(app.machine_ui.console.pending.is_none());
    assert!(app.machine_ui.operation_review.is_none());
    assert!(app.machine_ui.tools_open);
    assert!(app.machine_ui.console_input.is_empty());
    let rt = app.machine_ui.runtime.as_mut().unwrap();
    assert_eq!(rt.status().state, RuntimeState::Observing);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rt.poll().state != RuntimeState::Complete {
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            rt.status().message
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(rt.status().coordinates.unwrap().machine_mm, [0., 0.]);
    assert_eq!(app.doc, before);
}

#[test]
fn console_g10_shift_blocks_motion_and_preparation_until_reviewed_restore() {
    let (mut app, ctx) = fixture();
    let guard = app.position_guard().unwrap();
    app.open_machine_position_review(
        localization::UiLocale::English,
        [20., 30.],
        "Go".into(),
        guard,
    )
    .unwrap();
    super::daily_integration_tests::wait_idle(&mut app, &ctx);
    app.pin_daily_position().unwrap();
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .enable_console(true);
    app.machine_ui.console_input = "G10 L20 P1 X0 Y0".into();
    app.send_console_line(&ctx);
    assert!(app.machine_ui.operation_review.is_none());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.machine_ui.runtime.as_mut().unwrap().poll().state != RuntimeState::Complete {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.machine_ui.bed_blocked());
    assert!(app.daily_observed_position().is_none());
    assert_eq!(
        app.machine_ui.status_presentation(&ctx).summary,
        localization::text(&ctx, "machine.bed_shifted")
    );
    assert!(!app.frame_available() && !app.machine_execution_ready());
    assert!(app.build_daily_context().is_err());
    assert!(app.position_guard().is_err());
    assert!(app.origin_position_guard().is_ok());
    let action = app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .restore_bed_action(app.machine_ui.active().unwrap())
        .unwrap();
    app.open_origin_review(&ctx, action);
    app.run_reviewed_operation();
    super::daily_integration_tests::wait_idle(&mut app, &ctx);
    assert!(!app.machine_ui.bed_blocked());
    assert!(app.machine_execution_ready());
    assert_eq!(app.position_guard().unwrap().current, [20., 30.]);
    assert!(app.daily_observed_position().is_some());
    assert!(app.daily_fixed_position().is_none());
    assert!(!app.frame_available());
    assert_eq!(
        app.daily_placement_blocker(),
        Some("daily.need_fixed_point")
    );
    let before = app.doc.clone();
    app.request_daily_action(&ctx, crate::app::daily_processing::PreparationAction::Start);
    assert_eq!(app.doc, before);
    assert!(app.job.is_none());
    app.pin_daily_position().unwrap();
    assert!(app.daily_placement_blocker().is_none());
    assert!(app.frame_available());
}

#[test]
fn macro_g10_single_click_and_mixed_program_use_the_expected_ui_paths() {
    for (source, single) in [
        ("G10 L2 P1 X0 Y0", true),
        ("G21\nG10 L20 P1 X0 Y0\nM5", false),
    ] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        app.machine_ui.preferences.macros = vec![CommandMacro {
            id: "test".into(),
            name: "Origin".into(),
            source: source.into(),
        }];
        assert!(app.open_macro_manager());
        for _ in 0..3 {
            let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        }
        let output = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
        let runs = named_buttons(&output, &localization::text(&ctx, "machine.run_macro"));
        pointer_click(&ctx, runs[0].0.center(), |ctx| app.machine_tools_modal(ctx));
        if !single {
            assert!(app
                .machine_ui
                .operation_review
                .as_ref()
                .unwrap()
                .detail
                .contains(source));
            app.run_reviewed_operation();
        }
        assert!(app.machine_ui.operation_review.is_none());
        let rt = app.machine_ui.runtime.as_mut().unwrap();
        assert!(matches!(
            rt.status().state,
            RuntimeState::Starting | RuntimeState::Observing
        ));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while rt.poll().state != RuntimeState::Complete {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                rt.status().message
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

#[test]
fn console832_confirmed_block_keeps_the_console_and_stop_available() {
    let (mut app, ctx) = fixture();
    ctx.enable_accesskit();
    app.open_machine_tool(MachineToolsTab::Console);
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .enable_console(true);
    app.machine_ui.console_input = "G0 X3 Y5".into();
    app.send_console_line(&ctx);
    assert!(app.machine_ui.console.pending.is_some());
    app.confirm_console_line();
    assert!(app.machine_ui.tools_open);
    assert!(app.machine_ui.console.pending.is_none());
    assert!(app.console_session().is_none());
    for _ in 0..3 {
        let _ = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
    }
    let out = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
    let stop = named_buttons(&out, &localization::text(&ctx, "machine.stop"));
    assert_eq!(stop.len(), 1);
    assert!(!stop[0].1);
    assert!(!named_buttons(&out, &localization::text(&ctx, "machine.hold")).is_empty());
    assert!(
        named_buttons(&out, &localization::text(&ctx, "machine.send_query"))
            .iter()
            .all(|b| b.1)
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.console_session().is_none() {
        app.poll_machine(&ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.machine_ui.tools_open);
    assert!(app.machine_ui.runtime.as_ref().unwrap().console_enabled());
    let out = manager_frame(&ctx, vec![], |ctx| app.machine_tools_modal(ctx));
    let idle = named_buttons(&out, &localization::text(&ctx, "machine.stop"));
    assert_eq!(idle, vec![(stop[0].0, true)]);
}

#[test]
fn console832_quick_reads_input_and_footer_fit_short_windows() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        super::super::typography::configure(&ctx);
        localization::set_locale(&ctx, locale);
        app.open_machine_tool(MachineToolsTab::Console);
        for size in [
            Vec2::new(1366., 768.),
            Vec2::new(1024., 600.),
            Vec2::new(800., 480.),
        ] {
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            for _ in 0..5 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| app.machine_tools_modal(ctx),
                );
            }
            let rect = |name| {
                ctx.data(|d| d.get_temp::<Rect>(egui::Id::new(name)))
                    .unwrap()
            };
            let modal = rect("machine-tool-bounds-462");
            assert!(screen.contains_rect(modal), "{size:?} {modal:?}");
            let entry = rect("console832-input");
            assert!(entry.width() >= 450. && entry.height() >= 35., "{entry:?}");
            assert!(modal.contains_rect(rect("machine-tool-close-462")));
            let stop = rect("console832-stop");
            assert!(modal.contains_rect(stop) && stop.bottom() < entry.top());
            if size.y >= 768. {
                let log = rect("console832-log");
                assert!(log.height() >= 230., "{log:?}");
                assert!(log.bottom() < rect("machine-tool-close-462").top());
            }
        }
    }
}

fn wait_motion_state(app: &mut Studio, ctx: &egui::Context, state: RuntimeState) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        app.poll_machine(ctx);
        if app.machine_ui.runtime.as_ref().unwrap().status().state == state {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "waiting {state:?}: {:?}",
            app.machine_ui.runtime.as_ref().unwrap().status()
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn console832_pause_resume_stop_keep_their_slots_and_dispatch_in_both_views() {
    for console in [true, false] {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        let show = |app: &mut Studio, ctx: &egui::Context| {
            if console {
                app.machine_tools_modal(ctx)
            } else {
                egui::SidePanel::right("motion-panel")
                    .exact_width(350.)
                    .show(ctx, |ui| app.position_machine_strip(ui));
            }
        };
        if console {
            app.open_machine_tool(MachineToolsTab::Console);
        }
        let doc = app.doc.clone();
        let controls = |app: &mut Studio, key: &str| {
            let frame = manager_frame(&ctx, vec![], |ctx| show(app, ctx));
            let btn = |k| named_buttons(&frame, &localization::text(&ctx, k))[0];
            (btn(key), btn("machine.stop"))
        };
        for _ in 0..3 {
            let _ = manager_frame(&ctx, vec![], |ctx| show(&mut app, ctx));
        }
        let (pause, stop) = controls(&mut app, "machine.hold");
        assert!(pause.1 && stop.1 && pause.0.right() < stop.0.left());
        let snapshot =
            ExecutionSnapshot::from_bytes(Arc::new("G1 X1 F1000 S0\n".repeat(65_536).into_bytes()))
                .unwrap();
        app.machine_ui
            .runtime
            .as_mut()
            .unwrap()
            .start_manual(snapshot)
            .unwrap();
        wait_motion_state(&mut app, &ctx, RuntimeState::Running);
        for (key, next) in [
            ("machine.hold", RuntimeState::Holding),
            ("machine.resume", RuntimeState::Running),
            ("machine.hold", RuntimeState::Ready),
        ] {
            let (left, right) = controls(&mut app, key);
            assert_eq!(left, (pause.0, false));
            assert_eq!(right, (stop.0, false));
            let target = if next == RuntimeState::Ready {
                right.0
            } else {
                left.0
            };
            pointer_click(&ctx, target.center(), |ctx| show(&mut app, ctx));
            wait_motion_state(&mut app, &ctx, next);
        }
        assert_eq!(app.doc, doc);
        assert_eq!(app.machine_ui.tools_open, console);
    }
}

#[test]
fn macro_833_dragging_names_reorders_without_execution() {
    let (mut app, ctx) = fixture();
    let dir = tempfile::tempdir().unwrap();
    app.machine_ui.preferences_store = MachinePreferencesStore::new(dir.path().join("prefs.json"));
    let p = &mut app.machine_ui.preferences;
    p.macros = ["First", "Second"]
        .iter()
        .map(|name| CommandMacro {
            id: name.to_string(),
            name: name.to_string(),
            source: "?".into(),
        })
        .collect();
    assert!(app.open_macro_manager());
    let frame =
        |app: &mut Studio, events| manager_frame(&ctx, events, |ctx| app.machine_tools_modal(ctx));
    let settle = |app: &mut Studio| {
        for _ in 0..5 {
            frame(app, vec![]);
        }
        frame(app, vec![])
    };
    let drag = |app: &mut Studio, from: Pos2, to: Pos2| {
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            app,
            vec![egui::Event::PointerMoved(from), press(from, true)],
        );
        frame(app, vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
        frame(app, vec![egui::Event::PointerMoved(to)]);
        frame(app, vec![press(to, false)]);
    };
    let output = settle(&mut app);
    let at = |s| painted_text(&output, s).unwrap().0.center();
    drag(&mut app, at("First"), at("Second"));
    assert_eq!(app.machine_ui.preferences.macros[0].name, "Second");
    assert_eq!(
        app.machine_ui.preferences_store.load().unwrap(),
        app.machine_ui.preferences
    );
    assert!(app.machine_ui.operation_review.is_none());
    assert_eq!(
        app.machine_ui.runtime.as_mut().unwrap().poll().state,
        RuntimeState::Ready
    );
}

#[test]
fn profile834_new_device_requires_explicit_port_even_on_review() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let old = app.machine_ui.catalog.clone();
    app.machine_ui.devices_open = true;
    app.begin_device_draft(&ctx);
    assert!(app
        .machine_ui
        .draft
        .as_ref()
        .unwrap()
        .serial_port
        .is_empty());
    for (step, key, port, disabled) in [
        (DeviceStep::Connection, "devices.next", "", true),
        (DeviceStep::Review, "devices.save", "", true),
        (
            DeviceStep::Review,
            "devices.save",
            MachineProfile::SIMULATOR_PORT,
            false,
        ),
        (DeviceStep::Connection, "devices.next", "COM7", false),
    ] {
        app.machine_ui.draft_step = step;
        app.machine_ui.draft.as_mut().unwrap().serial_port = port.into();
        let mut buttons = vec![];
        for _ in 0..3 {
            let frame = manager_frame(&ctx, vec![], |ctx| app.devices_modal(ctx));
            buttons = named_buttons(&frame, &localization::text(&ctx, key));
        }
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0].1, disabled);
    }
    assert_eq!(app.machine_ui.catalog, old);
}

#[test]
fn profile834_simulation_follows_live_transport_not_name_or_selection() {
    let (mut app, ctx) = fixture();
    drop(app.machine_ui.runtime.take());
    let p = &mut app.machine_ui.catalog.profiles[0];
    p.name = "My custom machine".into();
    p.serial_port = MachineProfile::SIMULATOR_PORT.into();
    let virtual_profile = p.clone();
    assert!(!app.machine_ui.simulating());
    assert_eq!(app.machine_ui.page_workspace(), None);
    app.machine_ui.runtime = Some(RuntimeHandle::connect_virtual(virtual_profile).unwrap());
    assert!(app.machine_ui.simulating());
    app.machine_ui.request_disconnect().unwrap();
    wait_for_connection_release(&mut app, &ctx);
    assert!(!app.machine_ui.simulating());
    app.machine_ui.catalog = ProfileCatalog::default();
    app.connect_simulator(&ctx).unwrap();
    assert_eq!(app.machine_ui.page_workspace(), None);
    app.machine_ui.request_disconnect().unwrap();
    wait_for_connection_release(&mut app, &ctx);
}

#[test]
fn profile834_machine_size_only_changes_page_on_apply_with_exact_undo() {
    let (mut app, ctx) = fixture();
    drop(app.machine_ui.runtime.take());
    app.machine_ui.catalog.profiles[0].serial_port = "COM7".into();
    app.machine_ui.catalog.profiles[0].workspace_mm = [290., 210.];
    app.doc.set_page_size([300., 220.]).unwrap();
    let before = app.doc.clone();
    ctx.enable_accesskit();
    let click = |app: &mut Studio, label: &str| {
        let mut buttons = vec![];
        for _ in 0..4 {
            let frame = manager_frame(&ctx, vec![], |ctx| app.workspace_modal(ctx));
            buttons = named_buttons(&frame, label);
        }
        assert_eq!(buttons.len(), 1, "{label}");
        pointer_click(&ctx, buttons[0].0.center(), |ctx| app.workspace_modal(ctx));
    };
    for key in ["workspace.cancel", "workspace.apply"] {
        app.open_page_settings_from_canvas(app.doc.active_page);
        click(
            &mut app,
            &localization::text_with(
                &ctx,
                "workspace.use_machine_size",
                &[("width", "290".into()), ("height", "210".into())],
            ),
        );
        assert_eq!(app.doc, before);
        click(&mut app, &localization::text(&ctx, key));
        if key == "workspace.cancel" {
            assert_eq!(app.doc, before);
        }
    }
    assert_eq!(app.doc.page_size(), [290., 210.]);
    assert_eq!(app.doc.objects, before.objects);
    let after = app.doc.clone();
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    assert_eq!(app.doc, after);
}
