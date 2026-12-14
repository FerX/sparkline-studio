//! Real synthetic wire-to-presentation regression; never opens a physical port.
use super::*;
use crate::machine::{MachineTransport, TransportPoll};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, PartialEq)]
enum Reset {
    Accepted,
    Fails,
    /// Exceeds the 3 s communication budget before failing.
    Stalls,
}

/// What the controller does with the fresh position request of a captured Start.
#[derive(Clone, Copy, PartialEq)]
enum Fresh {
    /// Answers with `fault` instead of the status report.
    Record,
    /// Delivers only this many bytes of the status report until released.
    Partial(usize),
    /// Never answers.
    Silent,
    /// The next read fails.
    ReadError,
    /// The link reports that it is gone.
    Lost,
    /// From now on the head is reported one millimetre away.
    Moved,
    /// From now on status reports carry no position.
    NoPosition,
}

struct FaultReply {
    line: Vec<u8>,
    reads: VecDeque<u8>,
    replies: BTreeMap<Vec<u8>, Vec<u8>>,
    armed: Arc<AtomicBool>,
    fault: &'static [u8],
    /// Complete written line that receives the fault instead of its reply.
    trigger: &'static [u8],
    /// With trigger `?`: status requests seen after the armed `$#` recheck.
    statuses_after_offsets: Option<u8>,
    fresh: Fresh,
    /// Rest of a partially delivered status report, and its release.
    held: Vec<u8>,
    release: Arc<AtomicBool>,
    /// Set once the fresh position request has been seen.
    reached: Arc<AtomicBool>,
    read_fails: bool,
    lost: bool,
    reset: Reset,
    wire: Arc<std::sync::Mutex<Vec<u8>>>,
}
impl Drop for FaultReply {
    fn drop(&mut self) {
        if self.reset == Reset::Stalls {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
            while !self.release.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
}

impl MachineTransport for FaultReply {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if bytes == [0x18] && self.reset != Reset::Accepted {
            if self.reset == Reset::Stalls {
                std::thread::sleep(std::time::Duration::from_millis(3_200));
            }
            return Err("Synthetic reset write failure".into());
        }
        self.wire.lock().unwrap().extend_from_slice(bytes);
        for &byte in bytes {
            match byte {
                b'!' => self.reads.extend(b"<Hold:0|WPos:0,0,0|FS:0,0>\r\n"),
                0x18 => self.reads.extend(b"Grbl 1.1h ['$' for help]\r\n"),
                b'?' if self.line.is_empty() => {
                    // A captured Start rechecks the controller, ending with one
                    // status request, then reads a fresh position: fault that one.
                    let fresh_position = self.statuses_after_offsets.as_mut().is_some_and(|seen| {
                        *seen += 1;
                        *seen == 2
                    });
                    if fresh_position && self.armed.swap(false, Ordering::AcqRel) {
                        self.statuses_after_offsets = None;
                        match self.fresh {
                            Fresh::Record => self.reads.extend(self.fault),
                            Fresh::Partial(prefix) => {
                                let reply = self.replies[b"?".as_slice()].clone();
                                self.reads.extend(&reply[..prefix]);
                                self.held = reply[prefix..].to_vec();
                            }
                            // 724 asks again: the status channel stays silent.
                            Fresh::Silent => {
                                self.replies.insert(b"?".to_vec(), vec![]);
                            }
                            Fresh::ReadError => self.read_fails = true,
                            Fresh::Lost => self.lost = true,
                            Fresh::Moved | Fresh::NoPosition => {
                                let reply = if self.fresh == Fresh::Moved {
                                    String::from_utf8(self.replies[b"?".as_slice()].clone())
                                        .unwrap()
                                        .replace("MPos:15.000", "MPos:16.000")
                                        .into_bytes()
                                } else {
                                    b"<Idle|Bf:15,128|FS:0,0>\r\n".to_vec()
                                };
                                self.replies.insert(b"?".to_vec(), reply.clone());
                                self.reads.extend(reply);
                            }
                        }
                        if !matches!(self.fresh, Fresh::Partial(_)) {
                            self.reached.store(true, Ordering::Release);
                        }
                    } else {
                        self.reads.extend(&self.replies[b"?".as_slice()]);
                    }
                }
                b'\n' => {
                    self.line.push(byte);
                    if self.trigger == b"?"
                        && self.line == b"$#\n"
                        && self.armed.load(Ordering::Acquire)
                    {
                        self.statuses_after_offsets = Some(0);
                    }
                    if self.line == self.trigger && self.armed.swap(false, Ordering::AcqRel) {
                        self.reads.extend(self.fault);
                    } else if let Some(reply) = self.replies.get(&self.line) {
                        self.reads.extend(reply);
                    } else {
                        return Err("Unexpected synthetic query".into());
                    }
                    self.line.clear();
                }
                _ => self.line.push(byte),
            }
        }
        Ok(bytes.len())
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        if self.read_fails {
            return Err("Synthetic read failure".into());
        }
        if self.lost {
            return Ok(TransportPoll::Disconnected);
        }
        if !self.held.is_empty() && self.release.load(Ordering::Acquire) {
            let held = std::mem::take(&mut self.held);
            self.reads.extend(held);
        }
        // Keep the no-position case on the completed-response path. Giving
        // each of its 256 replies a scheduler delay would make this fixture
        // compete with the independent real-time deadline test.
        let fragment = if self.fresh == Fresh::NoPosition && self.reached.load(Ordering::Acquire) {
            buffer.len()
        } else {
            3
        };
        let n = buffer.len().min(self.reads.len()).min(fragment);
        for slot in &mut buffer[..n] {
            *slot = self.reads.pop_front().unwrap();
        }
        if !self.held.is_empty() && self.reads.is_empty() {
            self.reached.store(true, Ordering::Release);
        }
        Ok(if n == 0 {
            TransportPoll::NoData
        } else {
            TransportPoll::Read(n)
        })
    }
}
#[test]
fn codes554_wire_to_details_connection_and_report_is_localized_without_mutation() {
    for fault in [b"ALARM:1\r\n".as_slice(), b"error:20\r\n".as_slice()] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let doc = app.doc.clone();
        let profile: MachineProfile = serde_json::from_str(r#"{"id":"codes554","name":"Virtual code test","serial_port":"virtual://codes","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
        let source: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/firmware/grbl-1.1h.json"))
                .unwrap();
        let stages = source["stages"].as_array().unwrap();
        let armed = Arc::new(AtomicBool::new(false));
        let wire = Arc::new(std::sync::Mutex::new(Vec::new()));
        let transport = FaultReply {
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
            armed: armed.clone(),
            fault,
            trigger: b"$G\n",
            statuses_after_offsets: None,
            fresh: Fresh::Record,
            held: vec![],
            release: Arc::default(),
            reached: Arc::default(),
            read_fails: false,
            lost: false,
            reset: Reset::Accepted,
            wire: wire.clone(),
        };
        app.machine_ui.catalog.profiles = vec![profile.clone()];
        app.machine_ui.catalog.active_profile = Some(profile.id.clone());
        app.machine_ui.begin_incident_session();
        app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, transport).unwrap());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while app.machine_ui.runtime.as_mut().unwrap().poll().state != RuntimeState::Ready {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        armed.store(true, Ordering::Release);
        app.machine_ui
            .runtime
            .as_mut()
            .unwrap()
            .query("$G")
            .unwrap();
        loop {
            app.poll_machine(&ctx);
            let status = app.machine_ui.runtime.as_ref().unwrap().status();
            if matches!(
                status.state,
                RuntimeState::Alarm | RuntimeState::Uncertain | RuntimeState::Error
            ) {
                break;
            }
            assert!(
                std::time::Instant::now() < until,
                "{:?}: {}",
                status.state,
                status.message
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let raw = app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .message
            .clone();
        for (locale, expected) in [
            (
                localization::UiLocale::English,
                if fault.starts_with(b"ALARM") {
                    "Hard limit triggered"
                } else {
                    "G-code command not supported"
                },
            ),
            (
                localization::UiLocale::Italian,
                if fault.starts_with(b"ALARM") {
                    "Finecorsa attivato"
                } else {
                    "Comando G-code non supportato"
                },
            ),
        ] {
            localization::set_locale(&ctx, locale);
            let view = app.machine_ui.status_presentation(&ctx);
            assert!(view.guidance.unwrap().contains(expected));
            assert!(view.detail.unwrap().contains(&raw));
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.machine_connection_controls(ui, ctx);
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
        }
        assert_eq!(app.doc, doc);
        assert!(app.history.undo.is_empty());
        assert!(!wire.lock().unwrap().windows(4).any(|w| w == b"$30="));
        app.machine_ui.catalog.profiles[0].s_max = 255;
        assert!(app
            .machine_ui
            .controller_error_explanation(&ctx, &raw)
            .is_none());
    }
}

const PROGRAM: &[u8] = b"G1 X1 F100 S0\n";
const GRBL_11H: &str = include_str!("../../tests/fixtures/firmware/grbl-1.1h.json");
const FLUIDNC: &str = include_str!("../../tests/fixtures/firmware/fluidnc-laser.json");

/// Connects `app` to a retained transcript and waits until it is ready, with a
/// fresh position and, for Home, a current admission.
fn connect_transcript(
    app: &mut Studio,
    ctx: &egui::Context,
    transcript: &str,
    homing: bool,
    fault: &'static [u8],
    trigger: &'static [u8],
    reset: Reset,
) -> (Arc<AtomicBool>, Arc<std::sync::Mutex<Vec<u8>>>) {
    let link = connect_link(
        app,
        ctx,
        transcript,
        homing,
        fault,
        trigger,
        reset,
        Fresh::Record,
    );
    (link.armed, link.wire)
}

struct Link {
    armed: Arc<AtomicBool>,
    wire: Arc<std::sync::Mutex<Vec<u8>>>,
    release: Arc<AtomicBool>,
    reached: Arc<AtomicBool>,
}

#[allow(clippy::too_many_arguments)]
fn connect_link(
    app: &mut Studio,
    ctx: &egui::Context,
    transcript: &str,
    homing: bool,
    fault: &'static [u8],
    trigger: &'static [u8],
    reset: Reset,
    fresh: Fresh,
) -> Link {
    let mut profile: MachineProfile = serde_json::from_str(r#"{"id":"codes554","name":"Virtual code test","serial_port":"virtual://codes","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    if homing {
        profile.coordinate_mode = crate::machine::CoordinateMode::DeclaredBounds;
        profile.homing = crate::machine::HomingAssumption::ControllerConfigured;
    }
    let source: serde_json::Value = serde_json::from_str(transcript).unwrap();
    let stages = source["stages"].as_array().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let wire = Arc::new(std::sync::Mutex::new(Vec::new()));
    let release = Arc::new(AtomicBool::new(false));
    let reached = Arc::new(AtomicBool::new(false));
    let mut replies: BTreeMap<Vec<u8>, Vec<u8>> = stages
        .iter()
        .skip(1)
        .map(|s| {
            let reply = s["reply"].as_str().unwrap();
            (
                s["query"].as_str().unwrap().as_bytes().to_vec(),
                if homing {
                    reply.replace("$22=0", "$22=1")
                } else {
                    reply.to_owned()
                }
                .into_bytes(),
            )
        })
        .collect();
    if fresh == Fresh::Moved {
        // This case goes on to run the program after the refusal.
        replies.insert(PROGRAM.to_vec(), b"ok\r\n".to_vec());
    }
    let transport = FaultReply {
        line: vec![],
        reads: stages[0]["reply"].as_str().unwrap().bytes().collect(),
        replies,
        armed: armed.clone(),
        fault,
        trigger,
        statuses_after_offsets: None,
        fresh,
        held: vec![],
        release: release.clone(),
        reached: reached.clone(),
        read_fails: false,
        lost: false,
        reset,
        wire: wire.clone(),
    };
    app.machine_ui.catalog.profiles = vec![profile.clone()];
    app.machine_ui.catalog.active_profile = Some(profile.id.clone());
    app.machine_ui.begin_incident_session();
    app.machine_ui.runtime = Some(RuntimeHandle::connect(profile, transport).unwrap());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        app.poll_machine(ctx);
        let runtime = app.machine_ui.runtime.as_ref().unwrap();
        if runtime.status().state == RuntimeState::Ready
            && runtime
                .fresh_work_position(std::time::Duration::from_secs(2))
                .is_some()
            && (!homing || runtime.status().home_admission.is_some())
        {
            break;
        }
        assert!(std::time::Instant::now() < until, "{:?}", runtime.status());
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Link {
        armed,
        wire,
        release,
        reached,
    }
}

fn start_faulting_operation(app: &mut Studio, homing: bool, armed: &AtomicBool) {
    armed.store(true, Ordering::Release);
    let runtime = app.machine_ui.runtime.as_mut().unwrap();
    if homing {
        let admission = runtime.status().home_admission.clone().unwrap();
        runtime.home(admission).unwrap();
    } else {
        runtime
            .start(
                crate::machine::ExecutionSnapshot::from_bytes(Arc::new(PROGRAM.to_vec())).unwrap(),
            )
            .unwrap();
    }
}

fn poll_until(
    app: &mut Studio,
    ctx: &egui::Context,
    seconds: u64,
    done: impl Fn(&RuntimeHandle) -> bool,
) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        app.poll_machine(ctx);
        let runtime = app.machine_ui.runtime.as_ref().unwrap();
        if done(runtime) {
            return;
        }
        assert!(
            std::time::Instant::now() < until,
            "{:?}: {} / {:?}",
            runtime.status().state,
            runtime.status().message,
            runtime.status().interruption
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn rendered_connection_and_diagnostics(app: &mut Studio, ctx: &egui::Context) -> String {
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.machine_connection_controls(ui, ctx);
                app.machine_diagnostics(ui, ctx);
            });
        },
    );
    output
        .shapes
        .iter()
        .filter_map(|s| {
            if let egui::Shape::Text(t) = &s.shape {
                Some(t.galley.text().to_owned())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct CodeCase {
    label: &'static str,
    homing: bool,
    fault: &'static [u8],
    reset: Reset,
    state: RuntimeState,
    /// Exact final runtime message.
    raw: &'static str,
    /// Exact primary cause and stop outcome kept as interruption evidence.
    interruption: Option<(&'static str, crate::machine::StopAttempt)>,
    record: &'static str,
    english: &'static str,
    italian: &'static str,
    wire: ExpectedWire,
}

enum ExpectedWire {
    Suffix(&'static [u8]),
    RejectedProgram,
}

impl ExpectedWire {
    fn check(&self, wire: &[u8], label: &str) {
        let matches = match self {
            Self::Suffix(tail) => wire.ends_with(tail),
            Self::RejectedProgram => matches_rejected_program(wire),
        };
        assert!(matches, "{label}: {wire:?}");
    }
}

fn settle(app: &mut Studio, ctx: &egui::Context, case: &CodeCase) {
    poll_until(app, ctx, 6, |runtime| {
        let status = runtime.status();
        status.state == case.state
            && status.message == case.raw
            && status
                .interruption
                .as_ref()
                .map(|i| (i.cause.as_str(), i.stop))
                == case.interruption
    });
}

/// The explanation is added to the guidance; state summary, raw cause and
/// stop outcome keep their own places in both languages.
fn assert_explained(app: &mut Studio, ctx: &egui::Context, case: &CodeCase) -> String {
    let mut english_report = String::new();
    for (locale, text, summary) in [
        (
            localization::UiLocale::English,
            case.english,
            if case.state == RuntimeState::Alarm {
                "Controller alarm — review the details"
            } else {
                "Machine state is uncertain — check before continuing"
            },
        ),
        (
            localization::UiLocale::Italian,
            case.italian,
            if case.state == RuntimeState::Alarm {
                "Allarme controller — verifica i dettagli"
            } else {
                "Stato macchina incerto — verifica prima di continuare"
            },
        ),
    ] {
        localization::set_locale(ctx, locale);
        let explained = format!("{} — {text}", case.record);
        let view = app.machine_ui.status_presentation(ctx);
        assert_eq!(view.summary, summary, "{}", case.label);
        assert!(view.detail.unwrap().contains(case.raw), "{}", case.label);
        assert!(
            view.guidance.unwrap().contains(&explained),
            "{}",
            case.label
        );
        let rendered = rendered_connection_and_diagnostics(app, ctx);
        assert!(rendered.contains(&explained), "{}: {rendered}", case.label);
        let report = app.machine_ui.incidents.last.as_ref().unwrap().report(ctx);
        assert!(report.contains(&explained), "{}: {report}", case.label);
        assert!(report.contains(case.raw), "{}: {report}", case.label);
        if let Some((cause, _)) = case.interruption {
            assert!(report.contains(cause), "{}: {report}", case.label);
        }
        if locale == localization::UiLocale::English {
            english_report = report;
        }
    }
    localization::set_locale(ctx, localization::UiLocale::English);
    english_report
}

#[test]
fn codes_during_a_job_and_during_home_keep_cause_text_and_explanation_to_the_report() {
    use crate::machine::StopAttempt;
    let cases = [
        CodeCase {
            label: "error during a job",
            homing: false,
            fault: b"error:20\r\n",
            reset: Reset::Accepted,
            state: RuntimeState::Uncertain,
            raw: "Controller rejected command: error:20; Fault reset byte transmitted; physical stop remains unverified",
            interruption: Some(("Controller rejected command: error:20", StopAttempt::Transmitted)),
            record: "error:20",
            english: "G-code command not supported",
            italian: "Comando G-code non supportato",
            wire: ExpectedWire::RejectedProgram,
        },
        CodeCase {
            label: "alarm during a job",
            homing: false,
            fault: b"ALARM:1\r\n",
            reset: Reset::Accepted,
            state: RuntimeState::Alarm,
            raw: "ALARM:1",
            interruption: Some(("ALARM:1", StopAttempt::NotRequired)),
            record: "ALARM:1",
            english: "Hard limit triggered",
            italian: "Finecorsa attivato",
            wire: ExpectedWire::Suffix(b"G1 X1 F100 S0\n"),
        },
        CodeCase {
            label: "alarm during Home",
            homing: true,
            fault: b"ALARM:8\r\n",
            reset: Reset::Accepted,
            state: RuntimeState::Uncertain,
            raw: "Home failed: ALARM:8",
            interruption: None,
            record: "ALARM:8",
            english: "Homing did not release the limit switch",
            italian: "L’homing non ha liberato il finecorsa",
            wire: ExpectedWire::Suffix(b"$H\n"),
        },
        CodeCase {
            label: "error during Home",
            homing: true,
            fault: b"error:9\r\n",
            reset: Reset::Accepted,
            state: RuntimeState::Uncertain,
            raw: "Home failed: error:9",
            interruption: None,
            record: "error:9",
            english: "Command blocked by the controller state",
            italian: "Comando bloccato dallo stato del controller",
            wire: ExpectedWire::Suffix(b"$H\n"),
        },
    ];
    for case in cases {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let doc = app.doc.clone();
        let trigger: &'static [u8] = if case.homing { b"$H\n" } else { PROGRAM };
        let (armed, wire) = connect_transcript(
            &mut app,
            &ctx,
            GRBL_11H,
            case.homing,
            case.fault,
            trigger,
            case.reset,
        );
        start_faulting_operation(&mut app, case.homing, &armed);
        settle(&mut app, &ctx, &case);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        assert_eq!(status.fault_recovery, None, "{}", case.label);
        // The typed code is the one in the record, on the status and on the
        // interruption evidence when there is one.
        let code = crate::machine::ControllerCode::from_record(case.record);
        assert!(code.is_some());
        assert_eq!(status.controller_code, code, "{}", case.label);
        assert_eq!(
            status
                .interruption
                .as_ref()
                .and_then(|evidence| evidence.code),
            case.interruption.and(code),
            "{}",
            case.label
        );
        assert_explained(&mut app, &ctx, &case);
        case.wire.check(&wire.lock().unwrap(), case.label);
        assert_eq!(app.doc, doc);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn failed_or_stalled_reset_keeps_the_original_code_and_firmware_after_reconnection() {
    use crate::machine::StopAttempt;
    const CAUSE: &str = "Controller rejected command: error:38";
    for (reset, raw) in [
        (
            Reset::Fails,
            "Controller rejected command: error:38; Fault reset could not be transmitted: Controller port write failed: Synthetic reset write failure",
        ),
        (
            Reset::Stalls,
            "Machine communication call stalled: write exceeded 3000 ms; controller state and physical Stop are unverified; late call outcome: write failed: Synthetic reset write failure; earlier cause: Controller rejected command: error:38; communication worker exited; explicit reconnect required",
        ),
    ] {
        let case = CodeCase {
            label: if reset == Reset::Fails {
                "reset not transmitted"
            } else {
                "reset stalled"
            },
            homing: false,
            fault: b"error:38\r\n",
            reset,
            state: RuntimeState::Uncertain,
            raw,
            interruption: Some((CAUSE, StopAttempt::Unconfirmed)),
            record: "error:38",
            english: "Tool number exceeds the supported limit",
            italian: "Numero utensile oltre il limite supportato",
            wire: ExpectedWire::Suffix(b"G1 X1 F100 S0\n!"),
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let link = connect_link(
            &mut app,
            &ctx,
            GRBL_11H,
            false,
            case.fault,
            PROGRAM,
            reset,
            Fresh::Record,
        );
        start_faulting_operation(&mut app, false, &link.armed);
        if reset == Reset::Stalls {
            poll_until(&mut app, &ctx, 6, |runtime| {
                runtime.status().interruption.as_ref().map(|fault| fault.stop)
                    == Some(StopAttempt::Unconfirmed)
                    && matches!(
                        runtime.communication_notice(),
                        Some(crate::machine::CommunicationNotice::Stalled {
                            port_released: false
                        })
                    )
            });
            let report = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
            assert!(report.contains("communication worker still owns the port"), "{report}");
            assert!(report.contains("earlier cause: Controller rejected command: error:38"));
            link.release.store(true, Ordering::Release);
        }
        settle(&mut app, &ctx, &case);
        {
            // After a stall the watchdog text replaces the message: the code no
            // longer describes the status and stays with the primary cause.
            let code = crate::machine::ControllerCode::from_record("error:38");
            let status = app.machine_ui.runtime.as_ref().unwrap().status();
            assert_eq!(
                status.controller_code,
                if reset == Reset::Stalls { None } else { code }
            );
            assert_eq!(status.interruption.as_ref().unwrap().code, code);
        }
        if reset == Reset::Stalls {
            // The watchdog summary replaces the state summary; the code still
            // belongs to the retained primary cause.
            localization::set_locale(&ctx, localization::UiLocale::English);
            let view = app.machine_ui.status_presentation(&ctx);
            assert_eq!(view.summary, "Communication is not responding");
            assert!(view
                .guidance
                .unwrap()
                .contains("Original cause: error:38 — Tool number exceeds the supported limit"));
            assert!(view.detail.unwrap().contains(raw));
        }
        let report = if reset == Reset::Stalls {
            let report = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
            assert!(report.contains("error:38 — Tool number exceeds the supported limit"));
            assert!(report.contains(CAUSE) && report.contains(raw), "{report}");
            report
        } else {
            assert_explained(&mut app, &ctx, &case)
        };
        case.wire.check(&link.wire.lock().unwrap(), case.label);
        poll_until(&mut app, &ctx, 6, |runtime| !runtime.connection_alive());

        // Reconnect to a different firmware family, whose error:38 has another
        // documented meaning. The retained incident keeps its own cause and firmware.
        connect_transcript(&mut app, &ctx, FLUIDNC, false, b"", b"never\n", Reset::Accepted);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        assert_eq!(
            status
                .observation
                .as_ref()
                .unwrap()
                .detected_firmware()
                .map(crate::machine::ControllerDialect::key),
            Some("fluidnc-laser")
        );
        assert_eq!(status.interruption, None);
        assert_eq!(status.controller_code, None);
        localization::set_locale(&ctx, localization::UiLocale::English);
        let after = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
        assert_eq!(after, report, "{}", case.label);
        assert_eq!(
            app.feedback_report(&ctx).metadata["last_machine_incident"],
            after.as_str(),
            "{}",
            case.label
        );
        assert!(!after.contains("G-code value"), "{}", case.label);
        localization::set_locale(&ctx, localization::UiLocale::Italian);
        let italian = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
        assert!(
            italian.contains("error:38 — Numero utensile oltre il limite supportato"),
            "{}: {italian}",
            case.label
        );
    }
}

// A fragmented reply can span status polls both while running and while
// waiting for the hold acknowledgement. Check the entire transcript so a
// repeat, an interrupted command or a write after reset cannot go unnoticed.
fn matches_rejected_program(mut wire: &[u8]) -> bool {
    fn after_polls(mut bytes: &[u8]) -> &[u8] {
        while let Some(rest) = bytes.strip_prefix(b"?") {
            bytes = rest;
        }
        bytes
    }

    let observe = b"$I\n$$\n$G\n$#\n?".as_slice();
    for phase in [observe, observe, PROGRAM, b"!"] {
        let Some(rest) = wire.strip_prefix(phase) else {
            return false;
        };
        wire = after_polls(rest);
    }
    wire == b"\x18"
}

#[test]
fn rejected_program_accepts_only_status_polls_between_complete_phases() {
    let handshake = b"$I\n$$\n$G\n$#\n?";
    let prefix = [handshake.as_slice(), b"?", handshake, PROGRAM].concat();
    for tail in [b"!\x18".as_slice(), b"?!\x18", b"!?\x18", b"?!??\x18"] {
        assert!(matches_rejected_program(
            &[prefix.as_slice(), tail].concat()
        ));
    }
    for tail in [
        b"".as_slice(),
        b"!",
        b"\x18",
        b"\x18!",
        b"!!\x18",
        b"!~\x18",
        b"!\x18?",
        b"!\x18\x18",
        b"G1 X1 F100 S0\n!\x18",
        b"?$G\n!\x18",
    ] {
        assert!(!matches_rejected_program(
            &[prefix.as_slice(), tail].concat()
        ));
    }
    for bad in [b"G1 X1? F100 S0\n".as_slice(), b"G1 X1 F100 S0", b""] {
        assert!(!matches_rejected_program(
            &[handshake.as_slice(), handshake, bad, b"!\x18"].concat()
        ));
    }
    assert!(!matches_rejected_program(
        &[handshake.as_slice(), PROGRAM, b"!\x18"].concat()
    ));
}

#[test]
fn a_reset_suffix_received_from_the_controller_is_not_read_as_a_code() {
    use crate::machine::StopAttempt;
    // The controller itself appends text that looks like the runtime's reset
    // note. The record is not `error:n`, so no code may be explained; the raw
    // sentences and the fault handling stay exactly as they were.
    let case = CodeCase {
        label: "suffix from the controller",
        homing: false,
        fault: b"error:20; Fault reset byte transmitted; physical stop remains unverified\r\n",
        reset: Reset::Accepted,
        state: RuntimeState::Uncertain,
        raw: "Controller rejected command: error:20; Fault reset byte transmitted; physical stop remains unverified; Fault reset byte transmitted; physical stop remains unverified",
        interruption: Some((
            "Controller rejected command: error:20; Fault reset byte transmitted; physical stop remains unverified",
            StopAttempt::Transmitted,
        )),
        record: "error:20",
        english: "G-code command not supported",
        italian: "Comando G-code non supportato",
        wire: ExpectedWire::RejectedProgram,
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let (armed, wire) = connect_transcript(
        &mut app, &ctx, GRBL_11H, false, case.fault, PROGRAM, case.reset,
    );
    start_faulting_operation(&mut app, false, &armed);
    settle(&mut app, &ctx, &case);
    case.wire.check(&wire.lock().unwrap(), case.label);
    {
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        assert_eq!(status.controller_code, None);
        assert_eq!(status.interruption.as_ref().unwrap().code, None);
    }
    for (locale, text) in [
        (localization::UiLocale::English, case.english),
        (localization::UiLocale::Italian, case.italian),
    ] {
        localization::set_locale(&ctx, locale);
        let view = app.machine_ui.status_presentation(&ctx);
        assert!(view.detail.unwrap().contains(case.raw));
        assert!(!view.guidance.unwrap().contains(text));
        assert!(!rendered_connection_and_diagnostics(&mut app, &ctx).contains(text));
        let report = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
        assert!(
            report.contains(case.raw) && !report.contains(text),
            "{report}"
        );
    }
}

#[test]
fn an_alarm_during_the_final_position_check_before_start_blocks_the_runtime_and_keeps_its_code() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let (armed, wire) = connect_transcript(
        &mut app,
        &ctx,
        GRBL_11H,
        false,
        b"ALARM:1\r\n",
        b"?",
        Reset::Accepted,
    );
    let before = wire.lock().unwrap().len();
    let snapshot =
        || crate::machine::ExecutionSnapshot::from_bytes(Arc::new(PROGRAM.to_vec())).unwrap();
    let (profile, admission) = {
        let runtime = app.machine_ui.runtime.as_ref().unwrap();
        let status = runtime.status();
        (
            runtime.profile().clone(),
            crate::machine::CapturedStartAdmission::capture(
                runtime.profile(),
                &status.coordinates.unwrap(),
                status.observation.as_ref().unwrap().connection_epoch,
            )
            .unwrap(),
        )
    };
    armed.store(true, Ordering::Release);
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start_captured(snapshot(), admission.clone())
        .unwrap();
    poll_until(&mut app, &ctx, 6, |runtime| {
        runtime.status().message == "ALARM:1" && !runtime.connection_alive()
    });
    let status = app.machine_ui.runtime.as_ref().unwrap().status().clone();
    // The alarm ends the worker before any program byte: the earlier Ready
    // state and coordinates are not kept, and the raw record keeps its code.
    assert_eq!(status.state, RuntimeState::Uncertain);
    assert_eq!(status.coordinates, None);
    assert_eq!(status.work_position_mm, None);
    assert_eq!(status.home_admission, None);
    assert_eq!(
        status.controller_code,
        crate::machine::ControllerCode::from_record("ALARM:1")
    );
    assert!(status.controller_code.is_some());
    assert_eq!(status.interruption, None);
    assert_eq!(&wire.lock().unwrap()[before..], b"$I\n$$\n$G\n$#\n??");

    // A second attempt is refused at once, without waiting for the controller.
    {
        let runtime = app.machine_ui.runtime.as_mut().unwrap();
        assert_eq!(
            runtime.start_captured(snapshot(), admission).unwrap_err(),
            "Read a fresh idle machine position before starting this job"
        );
        assert_eq!(
            runtime.start(snapshot()).unwrap_err(),
            "Controller is not ready for a new reviewed execution"
        );
        assert!(runtime.origin_admission(&profile).is_err());
        assert!(runtime
            .fresh_work_position(std::time::Duration::from_secs(60))
            .is_none());
    }
    for _ in 0..50 {
        app.poll_machine(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(&wire.lock().unwrap()[before..], b"$I\n$$\n$G\n$#\n??");

    for (locale, summary, explained) in [
        (
            localization::UiLocale::English,
            "Machine state is uncertain — check before continuing",
            "ALARM:1 — Hard limit triggered",
        ),
        (
            localization::UiLocale::Italian,
            "Stato macchina incerto — verifica prima di continuare",
            "ALARM:1 — Finecorsa attivato",
        ),
    ] {
        localization::set_locale(&ctx, locale);
        let view = app.machine_ui.status_presentation(&ctx);
        assert_eq!(view.summary, summary);
        assert!(view.detail.unwrap().contains("ALARM:1"));
        assert!(view.guidance.unwrap().contains(explained));
        assert!(rendered_connection_and_diagnostics(&mut app, &ctx).contains(explained));
        let report = app.machine_ui.incidents.last.as_ref().unwrap().report(&ctx);
        assert!(report.contains(explained), "{report}");
    }
}

/// Bytes written by a captured Start up to and including the fresh position
/// request: the recheck, its status request and the final one. No program
/// byte and no reset.
const FINAL_READ_WIRE: &[u8] = b"$I\n$$\n$G\n$#\n??";

struct FinalRead {
    app: Studio,
    ctx: egui::Context,
    link: Link,
    /// Wire length before the Start.
    before: usize,
    admission: crate::machine::CapturedStartAdmission,
    profile: MachineProfile,
}

fn program() -> crate::machine::ExecutionSnapshot {
    crate::machine::ExecutionSnapshot::from_bytes(Arc::new(PROGRAM.to_vec())).unwrap()
}

/// Connects, captures the current position and sends a captured Start whose
/// final position read meets `fresh`.
fn start_with_final_read(fresh: Fresh, fault: &'static [u8]) -> FinalRead {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let link = connect_link(
        &mut app,
        &ctx,
        GRBL_11H,
        false,
        fault,
        b"?",
        Reset::Accepted,
        fresh,
    );
    let before = link.wire.lock().unwrap().len();
    let (profile, admission) = current_admission(&app);
    link.armed.store(true, Ordering::Release);
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start_captured(program(), admission.clone())
        .unwrap();
    FinalRead {
        app,
        ctx,
        link,
        before,
        admission,
        profile,
    }
}

fn current_admission(app: &Studio) -> (MachineProfile, crate::machine::CapturedStartAdmission) {
    let runtime = app.machine_ui.runtime.as_ref().unwrap();
    let status = runtime.status();
    (
        runtime.profile().clone(),
        crate::machine::CapturedStartAdmission::capture(
            runtime.profile(),
            &status.coordinates.unwrap(),
            status.observation.as_ref().unwrap().connection_epoch,
        )
        .unwrap(),
    )
}

impl FinalRead {
    fn sent(&self) -> Vec<u8> {
        self.link.wire.lock().unwrap()[self.before..].to_vec()
    }

    fn status(&self) -> crate::machine::RuntimeStatus {
        self.app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .clone()
    }

    /// The worker is gone, nothing more reaches the wire and every new
    /// operation is refused at once.
    fn assert_blocked_without_program_or_reset(&mut self, state: RuntimeState, message: &str) {
        let status = self.status();
        assert_eq!(status.state, state, "{message}");
        assert_eq!(status.message, message);
        assert_eq!(status.coordinates, None, "{message}");
        assert_eq!(status.work_position_mm, None, "{message}");
        assert_eq!(status.home_admission, None, "{message}");
        assert_eq!(status.interruption, None, "{message}");
        // Only repeats of the unanswered status query may follow.
        let sent = self.sent();
        assert!(sent.starts_with(FINAL_READ_WIRE), "{message}: {sent:?}");
        assert!(
            sent[FINAL_READ_WIRE.len()..]
                .iter()
                .all(|byte| *byte == b'?'),
            "{message}: {sent:?}"
        );
        // A late remainder of the status report must not reach any session.
        self.link.release.store(true, Ordering::Release);
        for _ in 0..50 {
            self.app.poll_machine(&self.ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // Only repeats of the unanswered status query may follow.
        let sent = self.sent();
        assert!(sent.starts_with(FINAL_READ_WIRE), "{message}: {sent:?}");
        assert!(
            sent[FINAL_READ_WIRE.len()..]
                .iter()
                .all(|byte| *byte == b'?'),
            "{message}: {sent:?}"
        );
        let runtime = self.app.machine_ui.runtime.as_mut().unwrap();
        assert!(!runtime.connection_alive(), "{message}");
        assert_eq!(runtime.status().state, state, "{message}");
        assert_eq!(
            runtime
                .start_captured(program(), self.admission.clone())
                .unwrap_err(),
            "Read a fresh idle machine position before starting this job",
            "{message}"
        );
        assert_eq!(
            runtime.start(program()).unwrap_err(),
            "Controller is not ready for a new reviewed execution",
            "{message}"
        );
        assert!(
            runtime.origin_admission(&self.profile).is_err(),
            "{message}"
        );
    }
}

#[test]
fn stop_during_the_final_position_read_ends_like_a_cancelled_recheck() {
    // With 0 bytes the whole status report is still in flight; with 20 the new
    // session has already consumed its first part when Stop arrives.
    for delivered in [0, 20] {
        let mut run = start_with_final_read(Fresh::Partial(delivered), b"");
        poll_until(&mut run.app, &run.ctx, 6, |_| {
            run.link.reached.load(Ordering::Acquire)
        });
        run.app.machine_ui.runtime.as_ref().unwrap().stop().unwrap();
        poll_until(&mut run.app, &run.ctx, 6, |runtime| {
            runtime.status().state == RuntimeState::Disconnected && !runtime.connection_alive()
        });
        assert_eq!(run.status().controller_code, None);
        assert!(run.status().readiness_blockers.is_empty());
        run.assert_blocked_without_program_or_reset(
            RuntimeState::Disconnected,
            "Reviewed execution cancelled during controller recheck",
        );
    }
}

#[test]
fn disconnect_during_the_final_position_read_is_a_clean_disconnection() {
    let mut run = start_with_final_read(Fresh::Partial(20), b"");
    poll_until(&mut run.app, &run.ctx, 6, |_| {
        run.link.reached.load(Ordering::Acquire)
    });
    run.app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .disconnect()
        .unwrap();
    // The interface retires the runtime once the worker has released the port.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(6);
    while run.app.machine_ui.runtime.is_some() {
        run.app.poll_machine(&run.ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    run.link.release.store(true, Ordering::Release);
    for _ in 0..50 {
        run.app.poll_machine(&run.ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(run.sent(), FINAL_READ_WIRE);
    // The interface shows its ordinary not-connected notice, not a failure.
    assert_eq!(
        run.app
            .machine_ui
            .status_semantic
            .as_ref()
            .map(|notice| notice.key),
        Some("machine.offline")
    );
    // A requested disconnection is not recorded as an incident.
    assert!(run.app.machine_ui.incidents.last.is_none());
}

#[test]
fn a_failed_final_position_read_blocks_the_runtime_with_its_own_cause() {
    for (fresh, message) in [
        (
            Fresh::ReadError,
            "Controller port read failed: Synthetic read failure",
        ),
        (Fresh::Lost, "Controller connection lost"),
        // The new session's own 5 s status deadline, before the 8 s read deadline.
        (
            Fresh::Silent,
            "Idle controller status response timed out; reconnect required",
        ),
    ] {
        let mut run = start_with_final_read(fresh, b"");
        poll_until(&mut run.app, &run.ctx, 12, |runtime| {
            runtime.status().state == RuntimeState::Uncertain && !runtime.connection_alive()
        });
        // No controller record produced this cause, so it carries no code.
        assert_eq!(run.status().controller_code, None, "{message}");
        run.assert_blocked_without_program_or_reset(RuntimeState::Uncertain, message);
    }
}

#[test]
fn a_moved_head_refuses_the_start_and_a_newly_captured_start_runs() {
    let mut run = start_with_final_read(Fresh::Moved, b"");
    const REFUSAL: &str = "Controller position or coordinate basis changed; prepare the job again";
    poll_until(&mut run.app, &run.ctx, 6, |runtime| {
        runtime.status().message == REFUSAL
    });
    let status = run.status();
    assert_eq!(status.state, RuntimeState::Ready);
    assert_eq!(status.controller_code, None);
    assert!(run
        .app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .connection_alive());
    let sent = run.sent();
    assert!(sent.starts_with(FINAL_READ_WIRE), "{sent:?}");
    assert!(sent[FINAL_READ_WIRE.len()..]
        .iter()
        .all(|byte| *byte == b'?'));

    // The link is intact and the position is fresh again: the same job can be
    // captured at the new position and started.
    poll_until(&mut run.app, &run.ctx, 6, |runtime| {
        runtime.status().state == RuntimeState::Ready
            && runtime
                .fresh_work_position(std::time::Duration::from_secs(1))
                .is_some_and(|position| (position[0] - 3.5).abs() < 1.0e-9)
    });
    let runtime = run.app.machine_ui.runtime.as_mut().unwrap();
    assert_eq!(
        runtime
            .start_captured(program(), run.admission.clone())
            .unwrap_err(),
        REFUSAL
    );
    let (_, admission) = current_admission(&run.app);
    let before = run.link.wire.lock().unwrap().len();
    run.app
        .machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start_captured(program(), admission)
        .unwrap();
    poll_until(&mut run.app, &run.ctx, 6, |runtime| {
        runtime.status().state == RuntimeState::Complete
    });
    let wire = run.link.wire.lock().unwrap();
    let sent = &wire[before..];
    assert_eq!(
        sent.windows(PROGRAM.len())
            .filter(|window| *window == PROGRAM)
            .count(),
        1
    );
    assert!(!sent.contains(&0x18));
}

#[test]
fn a_final_read_without_a_position_refuses_the_start_and_keeps_the_link() {
    let mut run = start_with_final_read(Fresh::NoPosition, b"");
    const REFUSAL: &str = "Controller did not provide coherent WPos/MPos/WCO coordinates";
    poll_until(&mut run.app, &run.ctx, 12, |runtime| {
        runtime.status().message == REFUSAL
    });
    let status = run.status();
    assert_eq!(status.state, RuntimeState::Ready);
    assert_eq!(status.controller_code, None);
    let sent = run.sent();
    assert!(sent.starts_with(FINAL_READ_WIRE), "{sent:?}");
    assert!(sent[FINAL_READ_WIRE.len()..]
        .iter()
        .all(|byte| *byte == b'?'));
    // Every exchange completed, so the link stays usable; a new captured Start
    // still needs a fresh position, which this controller no longer reports.
    poll_until(&mut run.app, &run.ctx, 6, |runtime| {
        runtime.connection_alive()
            && runtime
                .fresh_work_position(std::time::Duration::from_secs(2))
                .is_none()
    });
    let runtime = run.app.machine_ui.runtime.as_mut().unwrap();
    assert_eq!(
        runtime
            .start_captured(program(), run.admission.clone())
            .unwrap_err(),
        "Controller position or coordinate basis changed; prepare the job again"
    );
    let sent = run.sent();
    assert!(!sent.windows(PROGRAM.len()).any(|window| window == PROGRAM));
    assert!(!sent.contains(&0x18));
}

#[test]
fn an_error_record_at_the_final_position_read_ends_the_read_without_a_feed_hold() {
    // During a job an `error:` record queues a feed hold. Before a Start
    // nothing is moving: the read must end on the cause, before another poll
    // could transmit that byte.
    let mut run = start_with_final_read(Fresh::Record, b"error:20\r\n");
    poll_until(&mut run.app, &run.ctx, 6, |runtime| {
        runtime.status().state == RuntimeState::Uncertain && !runtime.connection_alive()
    });
    assert_eq!(
        run.status().controller_code,
        crate::machine::ControllerCode::from_record("error:20")
    );
    assert!(run.status().controller_code.is_some());
    run.assert_blocked_without_program_or_reset(
        RuntimeState::Uncertain,
        "Controller rejected command: error:20",
    );
    assert!(!run.sent().contains(&b'!'));
    for (locale, explained) in [
        (
            localization::UiLocale::English,
            "error:20 — G-code command not supported",
        ),
        (
            localization::UiLocale::Italian,
            "error:20 — Comando G-code non supportato",
        ),
    ] {
        localization::set_locale(&run.ctx, locale);
        let view = run.app.machine_ui.status_presentation(&run.ctx);
        assert!(view
            .detail
            .unwrap()
            .contains("Controller rejected command: error:20"));
        assert!(view.guidance.unwrap().contains(explained));
        let report = run
            .app
            .machine_ui
            .incidents
            .last
            .as_ref()
            .unwrap()
            .report(&run.ctx);
        assert!(report.contains(explained), "{report}");
    }
}
