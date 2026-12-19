//! Real runtime port failure rendered through existing connection/diagnostics UI.
use super::*;
use crate::machine::{MachineTransport, TransportPoll};

struct FailedRead;
impl MachineTransport for FailedRead {
    fn write(&mut self, _: &[u8]) -> Result<usize, String> {
        panic!("read failure must close before any query or reset")
    }
    fn read(&mut self, _: &mut [u8]) -> Result<TransportPoll, String> {
        Err("Original driver failure à".into())
    }
}
#[test]
fn ports556_connection_and_diagnostics_render_failure_and_reject_stale_profile() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let doc = app.doc.clone();
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"ports556-ui","name":"Virtual port test","serial_port":"virtual://ports","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    app.machine_ui.catalog.profiles = vec![profile.clone()];
    app.machine_ui.catalog.active_profile = Some(profile.id.clone());
    app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, FailedRead).unwrap());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        app.poll_machine(&ctx);
        if app.machine_ui.runtime.as_ref().unwrap().status().state == RuntimeState::Error {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let raw = app.machine_ui.status.clone();
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        let expected = localization::text(&ctx, "machine.port_read_failed");
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.machine_connection_controls(ui, ctx);
                app.machine_diagnostics(ui, ctx);
            });
        });
        let text = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    Some(t.galley.text())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(&expected), "{text}");
        assert!(!text.contains(&localization::text(&ctx, "controller.reason.invalid")));
        let view = app.machine_ui.status_presentation(&ctx);
        assert_eq!(view.detail.as_deref(), Some(raw.as_str()));
        let report = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
        assert!(
            report.contains(&expected) && report.contains(&raw),
            "{report}"
        );
        app.machine_ui.catalog.profiles[0].serial_port = "virtual://changed".into();
        let changed = app.machine_ui.status_presentation(&ctx);
        assert_eq!(
            changed.summary,
            localization::text(&ctx, "controller.profile_changed")
        );
        assert!(!changed.guidance.as_ref().unwrap().contains(&expected));
        assert_eq!(
            app.machine_ui.runtime.as_ref().unwrap().status().message,
            raw
        );
        app.machine_ui.catalog.profiles[0].serial_port = "virtual://ports".into();
    }
    while app.machine_ui.connected() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.machine_ui.retire_ended_connection();
    assert!(app.machine_ui.runtime.is_none());
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        let view = app.machine_ui.status_presentation(&ctx);
        assert_eq!(
            view.summary,
            localization::text(&ctx, "machine.port_read_failed")
        );
        assert_eq!(view.detail.as_deref(), Some(raw.as_str()));
        assert_eq!(
            view.guidance,
            Some(localization::text(&ctx, "machine.port_io_help"))
        );
    }
    assert_eq!(app.doc, doc);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
}

#[test]
fn ambiguous_open_shows_recovery_after_worker_release() {
    use crate::machine::{CommunicationIssue, PortError};
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.machine_ui.set_status_with_issue(
        "Driver unavailable".into(),
        Some(CommunicationIssue::Port(PortError::Open)),
    );
    assert_eq!(app.machine_ui.opening_issue(), Some(PortError::Open));
    for locale in [
        localization::UiLocale::Italian,
        localization::UiLocale::English,
    ] {
        localization::set_locale(&ctx, locale);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.machine_connection_controls(ui, ctx));
        });
        let help = localization::text(&ctx, "machine.port_open_help");
        assert!(output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==help)));
    }
    app.machine_ui.status = "A later notice".into();
    assert_eq!(app.machine_ui.opening_issue(), None);
}
