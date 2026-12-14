//! Initial wire phases rendered in the existing localized connection surface.
use super::*;
use crate::machine::{MachineTransport, ObservationKind, ReadinessBlocker, TransportPoll};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{atomic::AtomicUsize, Mutex},
};

struct PhasedReply {
    line: Vec<u8>,
    reads: VecDeque<u8>,
    replies: BTreeMap<Vec<u8>, Vec<u8>>,
    group: usize,
    allowed: Arc<AtomicUsize>,
    wire: Arc<Mutex<Vec<u8>>>,
}
impl MachineTransport for PhasedReply {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let n = bytes.len().min(2);
        self.wire.lock().unwrap().extend_from_slice(&bytes[..n]);
        for &byte in &bytes[..n] {
            self.line.push(byte);
            if byte == b'\n' || byte == b'?' {
                self.group = match self.line.as_slice() {
                    b"$I\n" => 0,
                    b"$$\n" => 1,
                    _ => 2,
                };
                self.reads.extend(
                    self.replies
                        .get(&self.line)
                        .ok_or("Unexpected synthetic phase query")?,
                );
                self.line.clear();
            }
        }
        Ok(n)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        if self.allowed.load(Ordering::Acquire) <= self.group {
            return Ok(TransportPoll::NoData);
        }
        let n = buffer.len().min(self.reads.len()).min(3);
        for byte in &mut buffer[..n] {
            *byte = self.reads.pop_front().unwrap();
        }
        Ok(if n == 0 {
            TransportPoll::NoData
        } else {
            TransportPoll::Read(n)
        })
    }
}
#[test]
fn phases555_connection_and_diagnostics_show_real_localized_phase_without_mutation() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let doc = app.doc.clone();
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"phases555-ui","name":"Virtual phases test","serial_port":"virtual://phases","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let source: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/firmware/grbl-1.1h.json")).unwrap();
    let stages = source["stages"].as_array().unwrap();
    let allowed = Arc::new(AtomicUsize::new(0));
    let wire = Arc::new(Mutex::new(vec![]));
    let link = PhasedReply {
        line: vec![],
        reads: stages[0]["reply"].as_str().unwrap().bytes().collect(),
        replies: stages
            .iter()
            .skip(1)
            .map(|s| {
                (
                    s["query"].as_str().unwrap().as_bytes().to_vec(),
                    s["reply"].as_str().unwrap().as_bytes().to_vec(),
                )
            })
            .collect(),
        group: 0,
        allowed: allowed.clone(),
        wire: wire.clone(),
    };
    app.machine_ui.catalog.profiles = vec![profile.clone()];
    app.machine_ui.catalog.active_profile = Some(profile.id.clone());
    app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, link).unwrap());
    for (group, raw, en, it) in [
        (
            0,
            "Waiting for controller response…",
            "Waiting for controller…",
            "In attesa del controller…",
        ),
        (
            1,
            "Reading controller settings…",
            "Reading controller settings…",
            "Lettura impostazioni…",
        ),
        (
            2,
            "Checking controller state…",
            "Checking controller state…",
            "Verifica dello stato…",
        ),
    ] {
        allowed.store(group, Ordering::Release);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            app.poll_machine(&ctx);
            if app.machine_ui.runtime.as_ref().unwrap().status().message == raw {
                break;
            }
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        for (locale, expected) in [
            (localization::UiLocale::English, en),
            (localization::UiLocale::Italian, it),
        ] {
            localization::set_locale(&ctx, locale);
            let view = app.machine_ui.status_presentation(&ctx);
            assert_eq!(view.summary, expected);
            assert!(view.detail.is_none() && view.guidance.is_none());
            // A local UI refusal must not hide the actual connection phase.
            app.machine_ui.status = "Local notice while connecting".into();
            let mut header_has_details = false;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.machine_connection_controls(ui, ctx);
                        header_has_details = ctx.data(|data| {
                            data.get_temp::<(Rect, Rect)>(egui::Id::new(
                                "machine-status-details-rect",
                            ))
                            .is_some()
                        });
                        app.machine_diagnostics(ui, ctx);
                    });
                },
            );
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
            assert!(text.contains(expected), "{text}");
            assert!(!text.contains("Read-only observation failed"));
            assert!(!text.contains("Local notice while connecting"));
            assert!(
                !header_has_details,
                "Phase header unexpectedly shows Details: {text}"
            );
            app.machine_ui.status = raw.into();
        }
    }
    assert_eq!(app.doc, doc);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    assert!(!wire.lock().unwrap().contains(&0x18));
    app.machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .disconnect()
        .unwrap();
}
#[test]
fn phases555_all_typed_timeouts_localize_consistently_and_keep_exact_evidence() {
    use ObservationKind::*;
    let ctx = egui::Context::default();
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        for query in [
            Build,
            Settings,
            Spindle,
            Configuration,
            Parser,
            Offsets,
            Startup,
            Status,
        ] {
            let blocker = ReadinessBlocker::TimedOut { query };
            let raw = blocker.to_string();
            let view = super::super::machine_status::presentation_with_issue(
                &ctx,
                &raw,
                None,
                Some((RuntimeState::Error, &raw)),
                blocker.communication_issue(),
            );
            assert_eq!(
                view.summary,
                controller_presentation::reason(&ctx, &blocker)
            );
            assert!(!view.summary.contains("[missing:"));
            assert_ne!(view.summary, raw);
            assert!(view
                .summary
                .starts_with(if locale == localization::UiLocale::English {
                    "Time expired"
                } else {
                    "Tempo scaduto"
                }));
            assert_eq!(view.detail.as_deref(), Some(raw.as_str()));
            assert!(view.guidance.is_some());
        }
        let imitated = "Reading controller settings…";
        let view = super::super::machine_status::presentation(
            &ctx,
            imitated,
            None,
            Some((RuntimeState::Observing, imitated)),
        );
        assert_eq!(
            view.summary,
            localization::text(&ctx, "machine.lifecycle.observing")
        );
        assert_eq!(view.detail.as_deref(), Some(imitated));
    }
}
