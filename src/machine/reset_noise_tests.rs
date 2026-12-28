//! Controller text around a reset and during work, for every supported dialect.
//! In-memory only; no port is opened.

use super::firmware_model::{FirmwareModel, ModelConfig};
use super::{
    CapturedStartAdmission, ControllerDialect, CoordinateMode, ExecutionSnapshot, GrblSession,
    HomingAssumption, MachineProfile, MachineTransport, OriginCorner, RuntimeHandle, RuntimeState,
    RuntimeStatus, SessionState, TransportPoll, WriteKind,
};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// Recorded in report 707, sessions 1 and 2.
const RECORDED: &str = "[MSG:Using cpu_map...esp32-s3]\r\r\n";
const RESET_AT: u64 = 10;
const HELD: &str = "<Hold:0|MPos:6.738,4.613,0.000|FS:0,0>\r\n";
const IDLE: &str = "<Idle|MPos:6.738,4.613,0.000|FS:0,0>\r\n";

fn banner(dialect: ControllerDialect) -> &'static str {
    match dialect {
        ControllerDialect::GrblHalXyz => "GrblHAL 1.1f ['$' or '$HELP' for help]\r\n",
        ControllerDialect::FluidNcLaser => "Grbl 3.9 [FluidNC v3.9.0 (wifi) '$' for help]\r\n",
        ControllerDialect::Grbl11h => "Grbl 1.1h ['$' for help]\r\n",
        ControllerDialect::Grbl11f | ControllerDialect::Falcon2Pro => {
            "Grbl 1.1f ['$' for help]\r\n"
        }
    }
}

fn profile(dialect: ControllerDialect) -> MachineProfile {
    MachineProfile {
        id: "reset-noise".into(),
        name: "Offline reset noise".into(),
        serial_port: "virtual://reset-noise".into(),
        baud: 115_200,
        workspace_mm: [400.; 2],
        s_max: 1000,
        version_prefix: dialect.key().into(),
        coordinate_mode: CoordinateMode::ManualPositioning,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}

fn write(session: &mut GrblSession, now: u64) -> Option<(WriteKind, Vec<u8>)> {
    let pending = session.next_write().unwrap()?;
    session
        .advance_write(pending.kind, pending.bytes.len(), now)
        .unwrap();
    Some((pending.kind, pending.bytes))
}

fn running(dialect: ControllerDialect) -> GrblSession {
    let mut session = GrblSession::new(profile(dialect), 5_000).unwrap();
    let program = Arc::new(b"G1 X1 S0\nG1 X2 S0\n".to_vec());
    session
        .start(ExecutionSnapshot::from_bytes(program).unwrap(), 0)
        .unwrap();
    write(&mut session, 1).unwrap();
    session
}

/// Stop through confirmed hold, up to and including the reset byte.
fn reset_sent(dialect: ControllerDialect) -> GrblSession {
    let mut session = running(dialect);
    session.stop().unwrap();
    assert_eq!(write(&mut session, 2).unwrap().1, b"!");
    session.receive(HELD.as_bytes(), RESET_AT - 1).unwrap();
    assert_eq!(write(&mut session, RESET_AT).unwrap().1, [0x18]);
    session
}

fn recovered(session: &mut GrblSession) -> bool {
    session.take_stop_recovery().is_some()
}

#[test]
fn text_around_the_reset_still_reaches_stop_recovery_on_every_dialect() {
    for dialect in ControllerDialect::ALL {
        let banner = banner(dialect).as_bytes();
        let overlong = [vec![b'x'; 4_000], b"\r\n".to_vec()].concat();
        let cases: [(&str, Vec<&[u8]>); 6] = [
            ("recorded message", vec![RECORDED.as_bytes(), banner]),
            (
                "message after banner",
                vec![banner, b"[MSG:Using cpu_map...esp32-s3]\r\n"],
            ),
            (
                "boot chatter",
                vec![
                    b"ets Jul 29 2019 12:21:46\r\nrst:0x1 (POWERON_RESET)\r\n",
                    banner,
                ],
            ),
            (
                "unreadable bytes",
                vec![b"\xff\xfe\x00boot\r\n\tconfig\r\n", &overlong, banner],
            ),
            (
                "truncated status",
                vec![
                    b"<Hold:0|MPos:6.7[MSG:Using cpu_map...esp32-s3]\r\n",
                    banner,
                ],
            ),
            ("stale replies", vec![b"ok\r\nerror:9\r\n", banner]),
        ];
        for (name, chunks) in cases {
            let mut session = reset_sent(dialect);
            session
                .receive(&chunks.concat(), RESET_AT + 1)
                .unwrap_or_else(|error| panic!("{dialect:?} {name}: {error}"));
            assert!(recovered(&mut session), "{dialect:?} {name}");
        }
    }
}

#[test]
fn without_a_banner_only_a_late_enough_idle_reply_hands_over_to_verification() {
    for dialect in ControllerDialect::ALL {
        let mut session = reset_sent(dialect);
        session.receive(RECORDED.as_bytes(), RESET_AT + 1).unwrap();
        session.tick(RESET_AT + 300);
        assert_eq!(write(&mut session, RESET_AT + 300).unwrap().1, b"?");
        session.receive(IDLE.as_bytes(), RESET_AT + 301).unwrap();
        assert!(!recovered(&mut session), "{dialect:?}: early idle");
        session.tick(RESET_AT + 1_100);
        assert_eq!(write(&mut session, RESET_AT + 1_100).unwrap().1, b"?");
        session.receive(IDLE.as_bytes(), RESET_AT + 1_101).unwrap();
        assert!(recovered(&mut session), "{dialect:?}");
    }
}

#[test]
fn a_status_query_lost_in_reinitialisation_is_repeated() {
    let mut session = reset_sent(ControllerDialect::Grbl11f);
    session.tick(RESET_AT + 300);
    assert_eq!(write(&mut session, RESET_AT + 300).unwrap().1, b"?");
    session.tick(RESET_AT + 1_000);
    assert!(write(&mut session, RESET_AT + 1_000).is_none());
    session.tick(RESET_AT + 1_400);
    assert_eq!(write(&mut session, RESET_AT + 1_400).unwrap().1, b"?");
    session.receive(IDLE.as_bytes(), RESET_AT + 1_401).unwrap();
    assert!(recovered(&mut session));
}

#[test]
fn unsafe_outcomes_after_the_reset_stay_visible() {
    for dialect in ControllerDialect::ALL {
        let mut alarm = reset_sent(dialect);
        alarm
            .receive(b"ALARM:3\r\n[MSG:Reset to continue]\r\n", RESET_AT + 1)
            .unwrap();
        assert_eq!(alarm.state(), SessionState::Alarm);
        assert_eq!(alarm.fault(), Some("ALARM:3"));
        assert!(!recovered(&mut alarm));

        let mut locked = reset_sent(dialect);
        assert!(locked
            .receive(b"[MSG:'$H'|'$X' to unlock]\r\n", RESET_AT + 1)
            .is_err());
        assert_eq!(locked.state(), SessionState::Uncertain);
        assert!(locked.fault().unwrap().contains("to unlock"));

        let mut flood = reset_sent(dialect);
        let noise = b"noise\r\n".repeat(64);
        flood.receive(&noise, RESET_AT + 1).unwrap();
        assert!(flood.receive(b"noise\r\n", RESET_AT + 2).is_err());
        assert_eq!(flood.state(), SessionState::Uncertain);

        let mut held = reset_sent(dialect);
        let mut now = RESET_AT;
        while now < RESET_AT + 5_100 && held.state() == SessionState::Stopping {
            now += 50;
            held.tick(now);
            if matches!(write(&mut held, now), Some((WriteKind::Status, _))) {
                held.receive(HELD.as_bytes(), now + 1).unwrap();
            }
            assert!(!recovered(&mut held));
        }
        assert_eq!(held.state(), SessionState::Uncertain, "{dialect:?}");
        assert!(now >= RESET_AT + 5_000);
    }
}

#[test]
fn informational_messages_never_interrupt_work_or_acknowledge_a_line() {
    for dialect in ControllerDialect::ALL {
        for phase in 0..3 {
            let mut session = running(dialect);
            if phase == 1 {
                session.hold().unwrap();
            } else if phase == 2 {
                session.stop().unwrap();
            }
            let before = (session.state(), session.progress().acknowledged_lines);
            session
                .receive(b"[MSG:Synthetic board notice]\r\n[MSG:INFO: ready]\r\n", 3)
                .unwrap();
            assert_eq!(
                (session.state(), session.progress().acknowledged_lines),
                before,
                "{dialect:?} phase {phase}"
            );
            assert!(session
                .console_evidence()
                .iter()
                .any(|line| line.contains("[MSG:Synthetic board notice]")));
        }
    }
}

#[test]
fn critical_messages_and_other_unknown_records_still_fail_during_work() {
    for record in [
        "[MSG:Reset to continue]",
        "[MSG:'$H'|'$X' to unlock]",
        "[MSG:Check Door]",
        "[MSG:Check Limits]",
        "[MSG:Sleeping]",
        "[MSG:Restoring defaults]",
        "[MSG:Caution: Unlocked]",
        "[MSG:ERR: Motor driver fault]",
        "[MSG:Emergency stop]",
        "[MSG:nested [bracket]]",
        "[MSG:unterminated",
        "free text",
    ] {
        for dialect in ControllerDialect::ALL {
            let mut session = running(dialect);
            assert!(
                session
                    .receive(format!("{record}\r\n").as_bytes(), 3)
                    .is_err(),
                "{dialect:?} {record}"
            );
            assert_eq!(session.state(), SessionState::Uncertain);
            assert!(session.fault().unwrap().contains(record));
        }
    }
}

#[test]
fn a_message_after_an_alarm_keeps_the_alarm_as_the_cause() {
    for dialect in ControllerDialect::ALL {
        let mut session = running(dialect);
        session
            .receive(b"ALARM:1\r\n[MSG:Reset to continue]\r\n", 3)
            .unwrap();
        assert_eq!(session.state(), SessionState::Alarm);
        assert_eq!(session.fault(), Some("ALARM:1"));
    }
}

/// Records what the runtime read from the model.
struct Recording {
    model: FirmwareModel,
    read: Arc<Mutex<Vec<u8>>>,
}

impl MachineTransport for Recording {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.model.write(bytes)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        let poll = self.model.read(buffer)?;
        if let TransportPoll::Read(count) = poll {
            self.read
                .lock()
                .unwrap()
                .extend_from_slice(&buffer[..count]);
        }
        Ok(poll)
    }
}

fn wait(runtime: &mut RuntimeHandle, done: impl Fn(&RuntimeStatus) -> bool) -> RuntimeStatus {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = runtime.poll().clone();
        if done(&status) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "{:?}: {}",
            status.state,
            status.message
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn stop_a_falcon_job(
    reset_reply: &'static [&'static str],
    reset_releases_hold: bool,
) -> (RuntimeHandle, RuntimeStatus, Arc<Mutex<Vec<u8>>>) {
    let profile: MachineProfile = serde_json::from_value(serde_json::json!({
        "id": "reset-noise-model",
        "name": "Firmware model",
        "serial_port": "virtual://firmware-model",
        "baud": 115200,
        "workspace_mm": [400, 415],
        "s_max": 1000,
        "version_prefix": "auto",
        "coordinate_mode": "ManualPositioning",
    }))
    .unwrap();
    let mut config = ModelConfig::falcon(7);
    config.motion = Duration::from_secs(20);
    config.max_read = 5;
    config.reset_reply = reset_reply;
    config.reset_releases_hold = reset_releases_hold;
    let (model, _) = FirmwareModel::new(config);
    let read = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        Recording {
            model,
            read: read.clone(),
        },
    )
    .unwrap();
    let ready = wait(&mut runtime, |s| {
        s.state == RuntimeState::Ready && s.coordinates.is_some()
    });
    let admission = CapturedStartAdmission::capture(
        &profile,
        &ready.coordinates.unwrap(),
        ready.observation.unwrap().connection_epoch,
    )
    .unwrap();
    let program = b"(SparkLine finalized GRBL)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nM4 S0\nG1 X1.000 Y2.000 F600 S0\nM5\n";
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap(),
            admission,
        )
        .unwrap();
    wait(&mut runtime, |s| {
        s.state == RuntimeState::Running && s.progress.acknowledged_lines == 7
    });
    runtime.stop().unwrap();
    let outcome = wait(&mut runtime, |s| {
        matches!(
            s.state,
            RuntimeState::Ready | RuntimeState::Uncertain | RuntimeState::Alarm
        )
    });
    (runtime, outcome, read)
}

#[test]
fn falcon_model_stop_returns_to_ready_with_every_recoverable_reset_reply() {
    let replies: [&'static [&'static str]; 4] = [
        &[
            "[MSG:Using cpu_map...esp32-s3]",
            "",
            "Grbl 1.1f ['$' for help]",
        ],
        &[
            "",
            "Grbl 1.1f ['$' for help]",
            "[MSG:Using cpu_map...esp32-s3]",
        ],
        &[
            "ets Jul 29 2019",
            "",
            "Grbl 1.1f ['$' for help]",
            "boot done",
        ],
        &["[MSG:Using cpu_map...esp32-s3]"],
    ];
    for reply in replies {
        let (runtime, outcome, _) = stop_a_falcon_job(reply, true);
        assert_eq!(
            outcome.state,
            RuntimeState::Ready,
            "{reply:?}: {}",
            outcome.message
        );
        assert_eq!(outcome.message, "Execution cancelled; controller ready");
        assert!(outcome.plan_id.is_none());
        assert!(outcome.coordinates.unwrap().idle);
        runtime.disconnect().unwrap();
    }
}

#[test]
fn falcon_model_stop_stays_uncertain_when_the_controller_remains_held() {
    let (_runtime, outcome, _) = stop_a_falcon_job(&["[MSG:Using cpu_map...esp32-s3]"], false);
    assert_eq!(
        outcome.state,
        RuntimeState::Uncertain,
        "{}",
        outcome.message
    );
}

#[test]
fn text_following_a_fault_is_still_read_before_the_port_is_released() {
    let (mut runtime, outcome, read) =
        stop_a_falcon_job(&["[MSG:Reset to continue]", "late controller detail"], true);
    assert_eq!(outcome.state, RuntimeState::Uncertain);
    assert!(outcome.message.contains("Reset to continue"));
    let deadline = Instant::now() + Duration::from_secs(2);
    while runtime.connection_alive() {
        runtime.poll();
        assert!(Instant::now() < deadline, "transport was not released");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(String::from_utf8_lossy(&read.lock().unwrap()).contains("late controller detail"));
}

#[test]
fn quality873_restart_invalidates_before_first_byte_and_across_every_split() {
    for dialect in ControllerDialect::ALL {
        let reply = banner(dialect).as_bytes();
        for split in (1..=reply.len()).rev() {
            let mut session = GrblSession::new(profile(dialect), 5000).unwrap();
            let program = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 S0\n".to_vec())).unwrap();
            session.start(program.clone(), 0).unwrap();
            // The transport accepted nothing. Simply retrying is valid until a banner arrives.
            let first = session.next_write().unwrap().unwrap();
            assert_eq!(session.next_write().unwrap().unwrap().bytes, first.bytes);
            session.receive(&reply[..split], 1).unwrap();
            assert!(
                session.next_write().unwrap().is_none(),
                "{dialect:?} {split}"
            );
            session.receive(&reply[split..], 2).unwrap();
            assert_eq!(session.state(), SessionState::Uncertain);
            assert!(session.latest_coordinates().is_none());
            assert!(session.next_write().unwrap().is_none());
            session
                .receive(b"<Idle|WPos:3,3,0|WCO:2,1,0|FS:0,0>\r\n", 3)
                .unwrap();
            assert!(session.latest_coordinates().is_none());
            assert!(session.start(program, 4).is_err());
        }
    }
}

/// Swap the simulator after admission, at the transport boundary. Only
/// the first write stalls. Any accidental retry would reach the new peer.
struct RestartAtWrite {
    peer: super::simulator::VirtualController,
    replacement: Option<super::simulator::VirtualController>,
    accepted: usize,
    hit: bool,
    after: Arc<Mutex<Vec<u8>>>,
}

impl MachineTransport for RestartAtWrite {
    fn write(&mut self, data: &[u8]) -> Result<usize, String> {
        if !self.hit && data == b"M5\n" {
            self.hit = true;
            if let Some(peer) = self.replacement.take() {
                self.peer = peer;
            }
            return Ok(self.accepted);
        }
        let count = self.peer.write(data)?;
        if self.hit {
            self.after.lock().unwrap().extend_from_slice(&data[..count]);
        }
        Ok(count)
    }
    fn read(&mut self, out: &mut [u8]) -> Result<TransportPoll, String> {
        self.peer.read(out)
    }
}

#[test]
fn quality873_worker_never_retries_on_a_restarted_device() {
    use super::simulator::VirtualController;
    let mut device = profile(ControllerDialect::Grbl11h);
    device.serial_port = "virtual://grbl".into();
    for captured in [false, true] {
        for (replacement, accepted) in [
            (None, 0),
            (Some([0., 0.]), 0),
            (Some([2., 1.]), 0),
            (Some([2., 1.]), 1),
        ] {
            let mut peer = VirtualController::for_connection(1000);
            peer.work_position = [5., 4.];
            let after = Arc::new(Mutex::new(Vec::new()));
            let transport = RestartAtWrite {
                peer,
                accepted,
                hit: false,
                after: after.clone(),
                replacement: replacement.map(|offset| {
                    let mut next = VirtualController::for_connection(1000);
                    next.work_offset = offset;
                    next.work_position = [5. - offset[0], 4. - offset[1]];
                    next
                }),
            };
            let mut runtime = RuntimeHandle::connect(device.clone(), transport).unwrap();
            let ready = wait(&mut runtime, |s| {
                s.state == RuntimeState::Ready && s.coordinates.is_some()
            });
            let admission = CapturedStartAdmission::capture(
                &device,
                &ready.coordinates.unwrap(),
                ready.observation.unwrap().connection_epoch,
            )
            .unwrap();
            assert_eq!(admission.position_mm(), [5., 4.]);
            let bytes=Arc::new(b"M5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG0\nG0 X1 Y2\nG1 X2 F240 S0\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49\n".to_vec());
            let snapshot = ExecutionSnapshot::from_bytes(bytes.clone()).unwrap();
            if captured {
                runtime.start_captured(snapshot, admission).unwrap()
            } else {
                runtime.start(snapshot).unwrap()
            }
            let end = wait(&mut runtime, |s| {
                matches!(
                    s.state,
                    RuntimeState::Complete
                        | RuntimeState::Uncertain
                        | RuntimeState::Error
                        | RuntimeState::Disconnected
                        | RuntimeState::Alarm
                )
            });
            let sent = after.lock().unwrap().clone();
            if replacement.is_some() {
                assert_eq!(end.state, RuntimeState::Uncertain, "{}", end.message);
                assert!(
                    sent.iter().all(|byte| matches!(byte, b'?' | b'!' | 0x18)),
                    "{sent:?}"
                );
                assert!(end.coordinates.is_none());
            } else {
                assert_eq!(end.state, RuntimeState::Complete, "{}", end.message);
                assert_eq!(
                    sent.into_iter().filter(|b| *b != b'?').collect::<Vec<_>>(),
                    *bytes
                );
            }
        }
    }
}

#[test]
fn quality873_short_write_drains_blank_lines_before_fragmented_boot() {
    struct Boot {
        data: std::collections::VecDeque<u8>,
        writes: usize,
    }
    impl MachineTransport for Boot {
        fn write(&mut self, _: &[u8]) -> Result<usize, String> {
            self.writes += 1;
            Ok(0)
        }
        fn read(&mut self, b: &mut [u8]) -> Result<TransportPoll, String> {
            if let Some(byte) = self.data.pop_front() {
                b[0] = byte;
                Ok(TransportPoll::Read(1))
            } else {
                Ok(TransportPoll::NoData)
            }
        }
    }
    for dialect in ControllerDialect::ALL {
        let mut session = GrblSession::new(profile(dialect), 5000).unwrap();
        let mut boot = Boot {
            data: format!("\r\n{}", banner(dialect)).bytes().collect(),
            writes: 0,
        };
        session
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 S0\n".to_vec())).unwrap(),
                0,
            )
            .unwrap();
        for now in 1..=boot.data.len() as u64 + 1 {
            session.poll_transport(&mut boot, now).unwrap();
        }
        assert_eq!(boot.writes, 1);
        assert_eq!(session.state(), SessionState::Uncertain);
    }
}

struct InterruptedStart {
    first: Option<usize>,
    sent: Vec<u8>,
    input: Vec<u8>,
    empty_read: bool,
}

impl MachineTransport for InterruptedStart {
    fn write(&mut self, data: &[u8]) -> Result<usize, String> {
        let n = self.first.take().unwrap_or(data.len());
        self.sent.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn read(&mut self, out: &mut [u8]) -> Result<TransportPoll, String> {
        if self.input.is_empty() && !self.empty_read {
            return Ok(TransportPoll::NoData);
        }
        let bytes = std::mem::take(&mut self.input);
        out[..bytes.len()].copy_from_slice(&bytes);
        Ok(TransportPoll::Read(bytes.len()))
    }
}

const START_BYTES: &[u8] = b"M5\nG0 X1 Y2\n";

fn interrupted_start(
    dialect: ControllerDialect,
    accepted: usize,
    prefix: &[u8],
    empty_read: bool,
) -> (GrblSession, InterruptedStart) {
    let mut session = GrblSession::new(profile(dialect), 5000).unwrap();
    // A previous response may have ended with a CR in a separate read.
    session
        .receive(IDLE.trim_end_matches('\n').as_bytes(), 0)
        .unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(START_BYTES.to_vec())).unwrap(),
            1,
        )
        .unwrap();
    let mut link = InterruptedStart {
        first: Some(accepted),
        sent: vec![],
        input: prefix.to_vec(),
        empty_read,
    };
    session.poll_transport(&mut link, 2).unwrap();
    (session, link)
}

#[test]
fn quality874_empty_polls_cannot_release_a_split_boot() {
    for dialect in ControllerDialect::ALL {
        let boot = format!("\r\n{}", banner(dialect));
        for n in 0..=2 {
            for cut in 1..=3 {
                for empty in [true, false] {
                    let (mut session, mut link) =
                        interrupted_start(dialect, n, &boot.as_bytes()[..cut], empty);
                    for now in 3..16 {
                        session.poll_transport(&mut link, now).unwrap();
                    }
                    assert_eq!(
                        link.sent,
                        &START_BYTES[..n],
                        "{dialect:?} {n} {cut} {empty}"
                    );
                    link.input = boot.as_bytes()[cut..].to_vec();
                    session.poll_transport(&mut link, 16).unwrap();
                    assert_eq!(session.state(), SessionState::Uncertain);
                    assert!(session.latest_coordinates().is_none());
                    assert!(session.resume().is_err());
                    assert_eq!(link.sent, &START_BYTES[..n]);
                }
            }
        }
    }
}

#[test]
fn quality874_short_writes_preserve_normal_split_terminators() {
    for n in 0..=2 {
        for prefix in [
            b"".as_slice(),
            b"\n",
            b"\n<Idle|MPos:6.738,4.613,0.000|FS:0,0>\r",
        ] {
            let (mut session, mut link) =
                interrupted_start(ControllerDialect::Grbl11h, n, prefix, false);
            if prefix.ends_with(b"\r") {
                link.input.push(b'\n');
            }
            for now in 3..8 {
                session.poll_transport(&mut link, now).unwrap();
            }
            assert_eq!(link.sent, START_BYTES);
        }
    }
}

#[test]
fn quality874_ambiguous_boot_respects_deadline_alarm_and_stop() {
    for n in 0..=2 {
        let start = || interrupted_start(ControllerDialect::GrblHalXyz, n, b"\r\n", false);
        let (mut session, mut link) = start();
        session.poll_transport(&mut link, 3).unwrap();
        session.receive(IDLE.as_bytes(), 4900).unwrap();
        session.tick(5002);
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(session.latest_coordinates().is_none());
        assert_eq!(link.sent, &START_BYTES[..n]);
        let (mut session, _) = start();
        session.receive(b"ALARM:1\r\n", 3).unwrap();
        session.tick(5100);
        assert_eq!(session.state(), SessionState::Alarm);
        let (mut session, _) = start();
        session.stop().unwrap();
        assert_eq!(session.next_write().unwrap().unwrap().bytes, b"!");
    }
}

#[test]
fn captured_start_rechecks_incoming_coordinates_during_a_short_write() {
    struct ChangedStart {
        peer: super::simulator::VirtualController,
        prefix: Option<usize>,
        report: &'static [u8],
        whole: bool,
        sent: Arc<Mutex<Vec<u8>>>,
    }
    impl MachineTransport for ChangedStart {
        fn write(&mut self, data: &[u8]) -> Result<usize, String> {
            if data == b"M5\n" {
                if let Some(n) = self.prefix.take() {
                    if n > 0 {
                        assert_eq!(self.peer.write(&data[..n])?, n);
                    }
                    return Ok(n);
                }
            }
            let n = self.peer.write(data)?;
            if self.prefix.is_none() {
                self.sent.lock().unwrap().extend_from_slice(&data[..n]);
            }
            Ok(n)
        }
        fn read(&mut self, out: &mut [u8]) -> Result<TransportPoll, String> {
            if self.prefix.is_none() && !self.report.is_empty() {
                let size = if self.whole {
                    let bytes = self.report;
                    out[..bytes.len()].copy_from_slice(bytes);
                    self.report = &[];
                    bytes.len()
                } else {
                    out[0] = self.report[0];
                    self.report = &self.report[1..];
                    1
                };
                return Ok(TransportPoll::Read(size));
            }
            self.peer.read(out)
        }
    }

    let mut device = profile(ControllerDialect::Grbl11h);
    device.serial_port = "virtual://grbl".into();
    for n in 0..3 {
        for (report, valid) in [
            ("<Idle|WPos:8,7,0|WCO:0,0,0|FS:0,0>\r\nALARM:1\r\n", false),
            ("<Idle|WPos:8,7,0|WCO:0,0,0|FS:0,0>\r\nerror:20\r\n", false),
            ("<Idle|WPos:8,7,0|WCO:2,0,0|FS:0,0>\r\n", false),
            ("<Idle|WPos:8,7,0|WCO:0,0,0|FS:0,0>\r\n", false),
            ("<Idle|WPos:10,7,0|WCO:2,0,0|FS:0,0>\r\n", false),
            ("<Idle|WPos:10,7,0|WCO:0,0,0|FS:0,0>\r\n", true),
        ] {
            let mut peer = super::simulator::VirtualController::for_connection(1000);
            peer.work_position = [10., 7.];
            let sent = Arc::new(Mutex::new(Vec::new()));
            let transport = ChangedStart {
                peer,
                prefix: Some(n),
                report: report.as_bytes(),
                whole: report.lines().count() > 1,
                sent: sent.clone(),
            };
            let mut runtime = RuntimeHandle::connect(device.clone(), transport).unwrap();
            let ready = wait(&mut runtime, |s| {
                s.state == RuntimeState::Ready && s.coordinates.is_some()
            });
            let admission = CapturedStartAdmission::capture(
                &device,
                &ready.coordinates.unwrap(),
                ready.observation.unwrap().connection_epoch,
            )
            .unwrap();
            let program = b"M5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG0\nG21 G90\nG1 X24 F100 S0\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49\n";
            let snapshot = ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap();
            runtime.start_captured(snapshot, admission).unwrap();
            let end = wait(&mut runtime, |s| {
                matches!(
                    s.state,
                    RuntimeState::Complete
                        | RuntimeState::Error
                        | RuntimeState::Uncertain
                        | RuntimeState::Disconnected
                        | RuntimeState::Alarm
                )
            });
            let bytes = sent.lock().unwrap().clone();
            if valid {
                assert_eq!(end.state, RuntimeState::Complete, "{}", end.message);
                assert_eq!(
                    bytes.into_iter().filter(|b| *b != b'?').collect::<Vec<_>>(),
                    &program[n..]
                );
            } else if report.contains("ALARM:1") {
                assert_eq!(end.state, RuntimeState::Alarm, "{}", end.message);
                assert!(end.message.contains("ALARM:1"));
            } else if report.contains("error:20") {
                assert!(end.message.contains("error:20"), "{}", end.message);
            } else {
                assert!(
                    bytes.iter().all(|b| matches!(b, b'?' | b'!' | 0x18)),
                    "{bytes:?}"
                );
                assert!(
                    matches!(end.state, RuntimeState::Error | RuntimeState::Uncertain),
                    "{}",
                    end.message
                );
                assert!(end.coordinates.is_none());
            }
        }
    }
}

#[test]
fn blank_boot_prefix_during_a_later_short_write_cannot_release_motion() {
    for accepted in 0..=2 {
        let mut session = GrblSession::new(profile(ControllerDialect::GrblHalXyz), 5000).unwrap();
        session
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(START_BYTES.to_vec())).unwrap(),
                1,
            )
            .unwrap();
        assert_eq!(write(&mut session, 2).unwrap().1, b"M5\n");
        let mut link = InterruptedStart {
            first: Some(accepted),
            sent: vec![],
            input: b"ok\r\n\r\n".to_vec(),
            empty_read: false,
        };
        session.poll_transport(&mut link, 3).unwrap();
        for now in 4..16 {
            session.poll_transport(&mut link, now).unwrap();
        }
        assert_eq!(link.sent, &START_BYTES[3..3 + accepted]);
        session
            .receive(banner(ControllerDialect::GrblHalXyz).as_bytes(), 17)
            .unwrap();
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(session.latest_coordinates().is_none());
    }
}

#[test]
fn blank_boot_prefix_between_complete_lines_cannot_release_motion() {
    for ack in [b"ok\r\n".as_slice(), b"ok\n", b"ok\r"] {
        let mut session = GrblSession::new(profile(ControllerDialect::Grbl11h), 5000).unwrap();
        session
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(START_BYTES.to_vec())).unwrap(),
                1,
            )
            .unwrap();
        assert_eq!(write(&mut session, 2).unwrap().1, b"M5\n");
        session.receive(ack, 3).unwrap();
        session.receive(b"\r\n", 4).unwrap();
        for now in 5..17 {
            session.tick(now);
            assert!(write(&mut session, now).is_none());
        }
        session
            .receive(banner(ControllerDialect::Grbl11h).as_bytes(), 17)
            .unwrap();
        assert_eq!(session.state(), SessionState::Uncertain);
    }
}

#[test]
fn captured_start_uses_effective_motion_and_keeps_the_offset_until_completion() {
    let device = profile(ControllerDialect::Grbl11h);
    for (start, locate, x, offset, allowed) in [
        (10., "G0 X10 Y7", 8., 2., false),
        (10., "G0 X10 Y7", 8., 0., false),
        (10., "G0 X10", 10., 0., true),
        (10., "G0 Y7", 8., 0., false),
        (10., "G1 X10 Y7 F100 S0", 11., 0., false),
        (10., "G0 X11 Y7", 9., 2., false),
        (10., "G0 X11 Y7", 11., 0., true),
        (10., "G0 X11 Y7", 10.5, 0., true),
        (10., "G20 G0 X1 Y1", 25.4, 0., true),
        (10., "G0 X9.9996 Y7\nG91 G0 X0.0006\nG90", 8., 0., false),
        (10., "G0 X10.0004 Y7\nG91 G0 X-0.0006\nG90", 8., 0., false),
        (10., "G0 X10.0004 Y7\nG91 G0 X0.0006\nG90", 10.001, 0., true),
        (76.2, "G20 G0 X3", 74.2, 0., false),
        (76.2, "G20 G0 X3", 76.2, 0., true),
    ] {
        let mut session = GrblSession::new(device.clone(), 5000).unwrap();
        session
            .receive(
                format!("<Idle|WPos:{start},7,0|WCO:0,0,0|FS:0,0>\r\n").as_bytes(),
                1,
            )
            .unwrap();
        let admission =
            CapturedStartAdmission::capture(&device, &session.latest_coordinates().unwrap(), 1)
                .unwrap();
        let bytes = format!("M5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG0\nG21 G90\n{locate}\nG21 G1 X24 F100 S0\nM5\n");
        session
            .start_reviewed(
                ExecutionSnapshot::from_bytes(Arc::new(bytes.into_bytes())).unwrap(),
                2,
                &Default::default(),
                Some(admission),
            )
            .unwrap();
        for n in 3..8 + locate.lines().count() as u64 {
            assert_eq!(write(&mut session, n).unwrap().0, WriteKind::Ordinary);
            session.receive(b"ok\r\n", n).unwrap();
        }
        let status = format!("<Idle|WPos:{x},7,0|WCO:{offset},0,0|FS:0,0>\r\n");
        let result = session.receive(status.as_bytes(), 16);
        if allowed {
            result.unwrap();
            assert_eq!(write(&mut session, 17).unwrap().1, b"G21 G1 X24 F100 S0\n");
        } else {
            assert!(result.is_err(), "{locate} {status}");
            assert!(session.latest_coordinates().is_none());
            assert_eq!(session.state(), SessionState::Uncertain);
            assert!(write(&mut session, 17).is_none());
        }
    }
}

fn session_after_query_endings(endings: [&str; 4]) -> GrblSession {
    let mut observation = super::observation::ObservationSession::initial();
    let responses = [
        "[VER:1.1h.20190825:]\r\n[OPT:V,15,128]",
        "$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1",
        "[GC:G0 G54 G17 G21 G90 G94 M5]",
        "[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]",
    ];
    let mut records = banner(ControllerDialect::Grbl11h).to_string();
    for (response, ending) in responses.into_iter().zip(endings) {
        records.push_str(&format!("{response}\r\nok{ending}"));
    }
    records.push_str("<Idle|WPos:0,0,0>\r\n");
    for byte in records.bytes() {
        observation.feed(&[byte]);
        while observation.next_write().is_some() {
            observation.written(1).unwrap();
        }
    }
    let mut session = GrblSession::new(profile(ControllerDialect::Grbl11h), 5000).unwrap();
    session
        .seed_controller_observation(&observation.finish(1, 0).unwrap())
        .unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(START_BYTES.to_vec())).unwrap(),
            1,
        )
        .unwrap();
    assert_eq!(write(&mut session, 2).unwrap().1, b"M5\n");
    session
}

#[test]
fn endings_884_only_complete_proven_double_crlf_may_release_the_next_line() {
    const DOUBLE: &str = "\r\r\n";
    for cut in 1..5 {
        let mut s = session_after_query_endings([DOUBLE; 4]);
        let ack = b"ok\r\r\n";
        s.receive(&ack[..cut], 3).unwrap();
        if cut >= 3 {
            assert!(write(&mut s, 4).is_none(), "cut {cut}");
        }
        s.receive(&ack[cut..], 5).unwrap();
        assert_eq!(write(&mut s, 6).unwrap().1, b"G0 X1 Y2\n");
    }
    for endings in [
        ["\r\n"; 4],
        ["\r"; 4],
        ["\n"; 4],
        [DOUBLE, "\r\n", DOUBLE, DOUBLE],
        ["\n", "\r", DOUBLE, "\r\n"],
    ] {
        let mut s = session_after_query_endings(endings);
        s.receive(b"ok\r\r\n", 3).unwrap();
        assert!(write(&mut s, 4).is_none(), "{endings:?}");
        s.receive(banner(ControllerDialect::Grbl11h).as_bytes(), 5)
            .unwrap();
        assert_eq!(s.state(), SessionState::Uncertain);
    }
}

#[test]
fn endings_884_additional_or_truncated_delimiters_do_not_authorize_motion() {
    for ack in [
        b"ok\r\r\n\r\n".as_slice(),
        b"ok\r\r\r\n",
        b"ok\r\r",
        b"ok\r",
        b"ok\r\r[MSG:detail]\r\r\n",
    ] {
        let mut s = session_after_query_endings(["\r\r\n"; 4]);
        s.receive(ack, 3).unwrap();
        assert!(write(&mut s, 4).is_none(), "{ack:?}");
        s.tick(5010);
        assert!(matches!(
            s.state(),
            SessionState::Uncertain | SessionState::Error
        ));
    }
    let mut s = session_after_query_endings(["\r\r\n"; 4]);
    s.receive(b"ok\r\r", 3).unwrap();
    s.hold().unwrap();
    assert_eq!(write(&mut s, 4).unwrap().1, b"!");
    let _ = s.receive(b"\nALARM:1\r\r\n", 5);
    assert_eq!(s.state(), SessionState::Alarm);
}

#[test]
fn endings_884_planner_hold_after_the_last_line_still_guards_resume() {
    for ack in [false, true] {
        for extra in ["", "\r", "\r\n"] {
            let mut session = running(ControllerDialect::Grbl11h);
            session.receive(b"ok\r\n", 2).unwrap();
            assert_eq!(write(&mut session, 3).unwrap().1, b"G1 X2 S0\n");
            if ack {
                session.receive(b"ok\r\n", 4).unwrap();
            }
            session.hold().unwrap();
            assert_eq!(write(&mut session, 5).unwrap().1, b"!");
            session
                .receive(b"<Hold:0|WPos:0,0,0|FS:0,0>\r\n", 6)
                .unwrap();
            assert_eq!(session.state(), SessionState::Holding);
            session.receive(extra.as_bytes(), 7).unwrap();
            session.tick(17);
            let _ = session.resume();
            if extra.is_empty() {
                assert_eq!(write(&mut session, 18).unwrap().1, b"~");
            } else {
                assert!(
                    write(&mut session, 18).is_none(),
                    "ack {ack} suffix {extra:?}"
                );
                session.tick(5010);
                assert!(matches!(
                    session.state(),
                    SessionState::Uncertain | SessionState::Error
                ));
                assert!(write(&mut session, 5011).is_none_or(|(_, bytes)| bytes == [0x18]));
            }
        }
    }
}

#[test]
fn endings_884_late_lf_cannot_revive_a_stalled_hold() {
    for tick in [true, false] {
        for delay in [20, 4999, 5000, 60000] {
            let mut session = session_after_query_endings(["\r\r\n"; 4]);
            session.hold().unwrap();
            assert_eq!(write(&mut session, 3).unwrap().1, b"!");
            session
                .receive(b"<Hold:0|WPos:0,0,0|FS:0,0>\r\r", 4)
                .unwrap();
            assert_eq!(session.state(), SessionState::Holding);
            if tick {
                session.tick(4 + delay);
            }
            let _ = session.receive(b"\n", 4 + delay);
            let _ = session.resume();
            let pending = write(&mut session, 5 + delay);
            if delay < 5000 {
                assert_eq!(pending.unwrap().1, b"~");
            } else {
                assert!(
                    pending.is_none_or(|(_, bytes)| bytes == [0x18]),
                    "delay {delay} tick {tick}"
                );
                assert!(matches!(
                    session.state(),
                    SessionState::Uncertain | SessionState::Error
                ));
            }
        }
    }
}

#[test]
fn endings_884_fragmented_alarm_does_not_allow_resume() {
    let mut session = running(ControllerDialect::Grbl11h);
    session.hold().unwrap();
    assert_eq!(write(&mut session, 3).unwrap().1, b"!");
    session
        .receive(b"<Hold:0|WPos:0,0,0|FS:0,0>\r\nALA", 4)
        .unwrap();
    let _ = session.resume();
    assert!(write(&mut session, 5).is_none());
    session.receive(b"RM:1\r\n", 6).unwrap();
    assert_eq!(session.state(), SessionState::Alarm);
    assert!(write(&mut session, 7).is_none_or(|(_, bytes)| bytes == [0x18]));
}

#[test]
fn endings_884_no_ordinary_writes_through_fragmented_faults_in_plain_programs() {
    for record in [
        "ALARM:1",
        "error:20",
        "<Alarm|WPos:0,0,0|FS:0,0>",
        "[MSG:notice]",
    ] {
        for cut in 1..=record.len() {
            let mut s = running(ControllerDialect::Grbl11h);
            s.receive(b"ok\r\n", 2).unwrap();
            s.receive(&record.as_bytes()[..cut], 3).unwrap();
            assert!(write(&mut s, 4).is_none(), "{record} cut {cut}");
            let _ = s.receive(format!("{}\r\n", &record[cut..]).as_bytes(), 5);
            if record.starts_with("[MSG:") {
                assert_eq!(write(&mut s, 6).unwrap().1, b"G1 X2 S0\n");
            } else {
                assert!(matches!(
                    s.state(),
                    SessionState::Alarm | SessionState::Stopping | SessionState::Uncertain
                ));
                assert!(write(&mut s, 6).is_none_or(|(kind, _)| kind == WriteKind::Realtime));
            }
        }
    }
    let mut s = running(ControllerDialect::Grbl11h);
    s.receive(b"AL", 2).unwrap();
    s.hold().unwrap();
    assert_eq!(write(&mut s, 3).unwrap().1, b"!");
    s.tick(5002);
    assert_eq!(s.state(), SessionState::Uncertain);
}

#[test]
fn drained_suffix_wakes_the_stream_once_without_writing_or_spinning() {
    for empty_read in [false, true] {
        let (mut session, mut link) =
            interrupted_start(ControllerDialect::Grbl11h, 1, b"\n", empty_read);
        assert!(session.take_stream_activity());
        session.poll_transport(&mut link, 3).unwrap();
        assert_eq!(link.sent, b"M");
        assert!(session.take_stream_activity());
        assert!(!session.take_stream_activity());
        for now in 4..20 {
            link.first = Some(0);
            session.poll_transport(&mut link, now).unwrap();
            assert!(!session.take_stream_activity());
            assert_eq!(link.sent, b"M");
        }
        session.poll_transport(&mut link, 20).unwrap();
        assert_eq!(link.sent, START_BYTES);
    }
}

#[test]
fn drained_suffix_never_wakes_on_unfinished_or_ambiguous_responses() {
    for prefix in [b"\r\n".as_slice(), b"ALA", b"Gr", b"<Idle"] {
        let (mut session, mut link) =
            interrupted_start(ControllerDialect::Grbl11h, 1, prefix, false);
        assert!(session.take_stream_activity());
        for now in 3..20 {
            session.poll_transport(&mut link, now).unwrap();
            assert!(!session.take_stream_activity());
            assert_eq!(link.sent, b"M");
        }
        session.stop().unwrap();
        assert_eq!(session.next_write().unwrap().unwrap().bytes, b"!");
    }
}
