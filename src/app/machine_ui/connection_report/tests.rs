use super::*;

fn offline() -> (Studio, egui::Context) {
    let (mut app, ctx) = super::super::frame_tests::fixture();
    app.toggle_machine_connection(&ctx);
    super::super::frame_tests::wait_for_connection_release(&mut app, &ctx);
    app.machine_ui.retire_ended_connection();
    app.machine_ui.catalog.profiles[0].serial_port = MachineProfile::SIMULATOR_PORT.into();
    assert!(app.machine_ui.runtime.is_none());
    assert!(!app.preferences.debug_mode);
    (app, ctx)
}

fn failed(app: &mut Studio, ctx: &egui::Context, issue: CommunicationIssue) {
    let profile = app.machine_ui.active().unwrap().clone();
    let reports = &mut app.machine_ui.reports;
    let trace = reports.begin(false);
    trace.fixture("tx", b"$I\n");
    trace.fixture("rx", b"[MSG:PRIVATE]\r\n");
    reports.failed_open(ctx, &profile, Some(issue));
    app.poll_connection_report(ctx);
}

#[test]
fn report826_everyday_port_problems_and_alarms_do_not_interrupt() {
    let (app, ctx) = super::super::frame_tests::fixture();
    let mut status = app.machine_ui.runtime.as_ref().unwrap().status().clone();
    assert!(Problem::from_status(&ctx, &status).is_none());
    status.state = RuntimeState::Error;
    status.observation = None;
    for fault in [
        ToocaaFault::CoverOpen,
        ToocaaFault::ChildLock,
        ToocaaFault::Alarm("L2"),
        ToocaaFault::Exception(2),
        ToocaaFault::Invalid,
        ToocaaFault::Identity,
        ToocaaFault::Status,
    ] {
        status.readiness_blockers = vec![ReadinessBlocker::Toocaa {
            fault,
            query: Some(ObservationKind::Settings),
        }];
        let problem = Problem::from_status(&ctx, &status).unwrap();
        assert_eq!(
            problem.prompt == Prompt::Once,
            matches!(
                fault,
                ToocaaFault::Invalid | ToocaaFault::Identity | ToocaaFault::Status
            )
        );
        assert!(problem.label.contains("$$"));
    }
    for (detail, auto) in [
        ("ALARM:1", false),
        ("critical [MSG:]", false),
        ("unexpected settings record", true),
    ] {
        status.readiness_blockers = vec![ReadinessBlocker::MalformedResponse {
            query: ObservationKind::Settings,
            detail: detail.into(),
        }];
        assert_eq!(
            Problem::from_status(&ctx, &status).unwrap().prompt == Prompt::Once,
            auto
        );
    }
    status.state = RuntimeState::Running;
    assert!(Problem::from_status(&ctx, &status).is_none());
    for issue in [
        CommunicationIssue::PortOwned,
        CommunicationIssue::Port(crate::machine::PortError::Missing),
        CommunicationIssue::LinkLost,
    ] {
        assert!(Problem::communication(&ctx, issue).prompt == Prompt::Manual);
    }
}

#[test]
fn report826_timeouts_repeat_on_the_same_query_and_prompt_only_once() {
    let (mut app, ctx) = offline();
    for (query, open) in [
        (ObservationKind::Build, false),
        (ObservationKind::Settings, false),
        (ObservationKind::Settings, true),
        (ObservationKind::Settings, false),
    ] {
        failed(
            &mut app,
            &ctx,
            CommunicationIssue::ObservationTimeout(query),
        );
        assert_eq!(app.machine_ui.reports.open, open);
        assert!(app.machine_ui.reports.last.is_some());
        assert!(app.machine_ui.reports.capture.is_none());
        app.machine_ui.reports.open = false;
    }
    app.machine_ui.reports.muted = true;
    failed(&mut app, &ctx, CommunicationIssue::UnrecognizedResponse);
    assert!(!app.machine_ui.reports.open);
    app.machine_ui.catalog.profiles[0].name.push('!');
    app.open_connection_report();
    assert!(!app.machine_ui.reports.open);
}

#[test]
fn report826_deferred_prompt_never_replaces_an_editor_or_a_successful_connection() {
    let (mut app, ctx) = offline();
    app.open_feedback();
    failed(&mut app, &ctx, CommunicationIssue::UnrecognizedResponse);
    assert!(!app.machine_ui.reports.open && app.feedback.open);
    assert!(app.feedback_report(&ctx).connection.is_none());
    app.feedback.open = false;
    app.poll_connection_report(&ctx);
    assert!(app.machine_ui.reports.open);
    app.machine_ui.reports.open = false;
    let doc = app.doc.clone();
    app.toggle_machine_connection(&ctx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.machine_ui.reports.capture.is_some() {
        app.poll_machine(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Ready
    );
    assert!(app.machine_ui.connection_capture.is_none() && app.machine_ui.reports.last.is_none());
    assert!(!app.machine_ui.reports.open);
    assert_eq!(app.doc, doc);
}

fn frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100., 720.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            app.draw_connection_report(ctx, |json, _| Err(json));
        },
    )
}

fn click(app: &mut Studio, ctx: &egui::Context, key: &str) -> egui::FullOutput {
    let label = localization::text(ctx, key);
    for _ in 0..3 {
        frame(app, ctx, vec![]);
    }
    let output = frame(app, ctx, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {label}"));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    frame(app, ctx, vec![button(false)])
}

#[test]
fn report826_clicks_open_only_a_constant_url_and_export_the_exact_preview() {
    let (mut app, ctx) = offline();
    failed(&mut app, &ctx, CommunicationIssue::UnrecognizedResponse);
    assert!(app.machine_ui.reports.open);
    let last = app.machine_ui.reports.last.as_mut().unwrap();
    last.draft.model = "NOVA".into();
    let preview = last.draft.json();
    assert!(preview.contains("NOVA") && !preview.contains("PRIVATE"));
    let output = click(&mut app, &ctx, "connection_report.github");
    assert_eq!(
        output
            .platform_output
            .commands
            .iter()
            .filter_map(|cmd| match cmd {
                egui::OutputCommand::OpenUrl(url) => Some(url.url.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [ISSUES]
    );
    assert!(app
        .machine_ui
        .reports
        .last
        .as_ref()
        .unwrap()
        .result
        .is_none());
    let output = click(&mut app, &ctx, "connection_report.save");
    assert!(!output
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd, egui::OutputCommand::OpenUrl(_))));
    assert_eq!(
        app.machine_ui.reports.last.as_ref().unwrap().result,
        Some(Err(preview))
    );
    click(&mut app, &ctx, "close");
    assert!(!app.machine_ui.reports.open && app.machine_ui.runtime.is_none());
    app.open_connection_report();
    click(&mut app, &ctx, "connection_report.retry");
    assert!(!app.machine_ui.reports.open && app.machine_ui.reports.last.is_none());
    assert!(app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .profile()
        .is_simulator());
}

#[test]
fn report826_failed_handshake_keeps_the_manual_action_visible_on_retry() {
    use crate::machine::{MachineTransport, TransportPoll};
    struct Unknown(bool);
    impl MachineTransport for Unknown {
        fn read(&mut self, buf: &mut [u8]) -> Result<TransportPoll, String> {
            if std::mem::take(&mut self.0) {
                let bytes = b"FF AL ? 0\r\n";
                buf[..bytes.len()].copy_from_slice(bytes);
                return Ok(TransportPoll::Read(bytes.len()));
            }
            Ok(TransportPoll::NoData)
        }
        fn write(&mut self, buf: &[u8]) -> Result<usize, String> {
            Ok(buf.len())
        }
    }
    let (mut app, ctx) = offline();
    let profile = app.machine_ui.active().unwrap().clone();
    for (selected, expected, show) in [
        (MachineTab::Processing, MachineTab::Connection, true),
        (MachineTab::Processing, MachineTab::Connection, false),
        (MachineTab::Position, MachineTab::Position, false),
    ] {
        app.machine_ui.sidebar_tab = selected;
        app.machine_ui.reports.begin(false);
        app.machine_ui.runtime =
            Some(RuntimeHandle::connect(profile.clone(), Unknown(true)).unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.machine_ui.reports.capture.is_some() {
            app.poll_machine(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        assert!(app.machine_ui.reports.available(Some(&profile)));
        assert_eq!(app.machine_ui.reports.open, show);
        assert_eq!(app.machine_ui.sidebar_tab, expected);
        app.machine_ui.reports.open = false;
        app.machine_ui.runtime.take();
    }
}

#[test]
fn compat828_partial_report_continues_without_retry_and_remembers_firmware() {
    let (mut app, ctx) = offline();
    let profile = app.machine_ui.active().unwrap().clone();
    let reports = &mut app.machine_ui.reports;
    reports
        .begin(false)
        .fixture("rx", b"[V4.00(8M.H35.20230512)]\n");
    reports.finish(&profile, Some(Problem::partial(&ctx)), None);
    app.poll_connection_report(&ctx);
    assert!(app.machine_ui.reports.open);
    click(&mut app, &ctx, "connection_report.continue");
    assert!(!app.machine_ui.reports.open);
    assert!(app.machine_ui.runtime.is_none());
    assert!(app.machine_ui.reports.partial());
    app.open_connection_report();
    assert!(app.machine_ui.reports.open);
}

#[test]
fn compat828_mute_only_this_profile_firmware_and_never_alarms() {
    let (mut app, ctx) = offline();
    let dir = tempfile::tempdir().unwrap();
    app.preferences_path = dir.path().join("settings.json");
    let profile = app.machine_ui.active().unwrap().clone();
    let reports = &mut app.machine_ui.reports;
    reports.firmware = "build-a".into();
    reports.begin(false);
    reports.finish(&profile, Some(Problem::partial(&ctx)), None);
    app.poll_connection_report(&ctx);
    click(&mut app, &ctx, "connection_report.mute_partial");
    assert!(mute_path(&app.preferences_path, &profile.id, "build-a").is_file());
    assert!(!mute_path(&app.preferences_path, &profile.id, "build-b").exists());
    assert!(!mute_path(&app.preferences_path, "other", "build-a").exists());
    assert!(!app.machine_ui.reports.muted);
    click(&mut app, &ctx, "connection_report.mute_partial");
    assert!(!mute_path(&app.preferences_path, &profile.id, "build-a").exists());
}

#[test]
fn guided836_probe_returns_to_report_without_promoting_or_losing_fields() {
    let (mut app, ctx) = offline();
    let profile = app.machine_ui.active().unwrap().clone();
    let r = &mut app.machine_ui.reports;
    r.begin(false)
        .fixture("rx", b"[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\n");
    let problem = || {
        Some(Problem {
            code: "missing_capacity",
            phase: Some(ObservationKind::Build),
            prompt: Prompt::Once,
            label: "test".into(),
        })
    };
    r.finish(&profile, problem(), None);
    r.last.as_mut().unwrap().draft.brand = "Synthetic".into();
    assert!(r.last.as_ref().unwrap().probe_available.is_some());
    let capture = r.begin_probe().unwrap();
    assert!(capture.is_probe());
    r.finish(&profile, problem(), None);
    assert!(r.suggest);
    let f = r.last.as_ref().unwrap();
    assert_eq!(f.draft.brand, "Synthetic");
    assert!(!f.partial && f.probe_available.is_none());
    assert!(f.draft.summary().contains("interrupted"));
    app.poll_connection_report(&ctx);
}
