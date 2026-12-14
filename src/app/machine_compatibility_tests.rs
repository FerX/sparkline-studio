//! Rendered compatibility feedback using a synthetic transcript.
use super::*;
use crate::machine::{MachineTransport, TransportPoll};
use std::collections::{BTreeMap, VecDeque};

struct FailedOffsets {
    line: Vec<u8>,
    reads: VecDeque<u8>,
    responses: BTreeMap<Vec<u8>, Vec<u8>>,
    offset_queries: usize,
    disconnect_after_retry: bool,
}
impl FailedOffsets {
    fn new() -> Self {
        let source: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/firmware/creality-falcon2-pro.json"
        ))
        .unwrap();
        let stages = source["stages"].as_array().unwrap();
        Self {
            line: vec![],
            offset_queries: 0,
            disconnect_after_retry: false,
            reads: stages[0]["reply"].as_str().unwrap().bytes().collect(),
            responses: stages
                .iter()
                .skip(1)
                .map(|stage| {
                    let reply = stage["reply"].as_str().unwrap().replace("12.500", "-nan");
                    (
                        stage["query"].as_str().unwrap().as_bytes().to_vec(),
                        reply.into_bytes(),
                    )
                })
                .collect(),
        }
    }
}
impl MachineTransport for FailedOffsets {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.line.extend_from_slice(bytes);
        if self.line.ends_with(b"\n") || self.line == b"?" {
            let response = self
                .responses
                .get(&self.line)
                .ok_or("Unexpected fixture query")?;
            self.reads.extend(response);
            if self.line == b"$#\n" {
                self.offset_queries += 1;
            }
            self.line.clear();
        }
        Ok(bytes.len())
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        let count = buffer.len().min(self.reads.len());
        if count == 0 {
            return Ok(if self.disconnect_after_retry && self.offset_queries >= 2 {
                TransportPoll::Disconnected
            } else {
                TransportPoll::NoData
            });
        }
        for byte in &mut buffer[..count] {
            *byte = self.reads.pop_front().unwrap();
        }
        Ok(TransportPoll::Read(count))
    }
}

#[test]
fn passive_diagnostics_is_a_failure_in_processing_and_never_pending() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        localization::set_locale(&ctx, locale);
        let mut app = Studio::initialize(&ctx, false, None);
        let profile: MachineProfile = serde_json::from_str(r#"{"id":"falcon-test","name":"Falcon fixture","serial_port":"virtual://fixture","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"creality-falcon2-pro","coordinate_mode":"ManualPositioning"}"#).unwrap();
        let debug = tempfile::tempdir().unwrap();
        app.diagnostics = crate::diagnostics::Recorder::new(debug.path().to_path_buf(), true);
        app.machine_ui.catalog.profiles = vec![profile.clone()];
        app.machine_ui.catalog.active_profile = Some(profile.id.clone());
        app.machine_ui.runtime =
            Some(RuntimeHandle::connect(profile, FailedOffsets::new()).unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.machine_ui.runtime.as_mut().unwrap().poll().state != RuntimeState::Diagnostics {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        app.poll_machine(&ctx);
        app.poll_machine(&ctx);
        let entries = app.diagnostics.capture().current;
        let reasons = entries
            .iter()
            .filter_map(|entry| match &entry.event {
                crate::diagnostics::EventKind::MachineDiagnostics { reason } => Some(reason),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(matches!(
            reasons.as_slice(),
            [
                crate::diagnostics::MachineDiagnosticReason::UnverifiedWorkOffset {
                    reason: crate::machine::WorkOffsetFailure::InvalidStatus,
                    offset: crate::machine::OffsetRecord::G54,
                    axis: crate::machine::OffsetAxis::X,
                }
            ]
        ));
        app.diagnostics.set_enabled(false);
        let report = app.feedback_report(&ctx);
        assert!(report.connection.is_none());
        let reason = &report.metadata["last_machine_diagnostic"]["reason"];
        assert_eq!(
            reason,
            &serde_json::json!({
                "kind": "unverified_work_offset", "offset": "G54", "axis": "X", "reason": "InvalidStatus"
            })
        );
        let (status, critical) = app.bottom_machine_feedback(&ctx).unwrap();
        assert!(critical, "diagnostics must supersede job setup");
        assert_eq!(
            status.summary,
            localization::text(&ctx, "machine.lifecycle.diagnostics")
        );
        assert_eq!(
            app.job_setup_context_typed().unwrap_err(),
            JobSetupRefusal::ControllerFailed
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.machine_diagnostics(ui, ctx));
            },
        );
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    Some(text.galley.text())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains(&localization::text(&ctx, "machine.lifecycle.diagnostics")),
            "{text}"
        );
        assert!(
            text.contains(&localization::text(&ctx, "machine.diagnostics_unavailable")),
            "{text}"
        );
        assert!(
            !text.contains(&localization::text(&ctx, "machine.diagnostics_pending")),
            "{text}"
        );
        assert!(
            !text.contains(&localization::text(&ctx, "machine.position_stale")),
            "{text}"
        );
    }
}

#[test]
fn quick_disconnect_keeps_the_falcon_diagnostic_in_the_report() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let profile: MachineProfile = serde_json::from_str(
        r#"{"id":"falcon-loss","name":"Falcon fixture","serial_port":"virtual://fixture","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"creality-falcon2-pro","coordinate_mode":"ManualPositioning"}"#,
    )
    .unwrap();
    let mut transport = FailedOffsets::new();
    transport.disconnect_after_retry = true;
    app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, transport).unwrap());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let runtime = app.machine_ui.runtime.as_mut().unwrap();
    while runtime.connection_alive() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.poll_machine(&ctx);
    assert_eq!(
        app.machine_ui.runtime.as_ref().unwrap().status().state,
        RuntimeState::Disconnected
    );
    let report = app.feedback_report(&ctx);
    assert_eq!(
        report.metadata["last_machine_diagnostic"]["reason"],
        serde_json::json!({"kind": "unverified_work_offset", "offset": "G54", "axis": "X", "reason": "ConnectionLost"})
    );
}
