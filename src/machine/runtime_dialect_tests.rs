//! Independent dialect transcript replay through the production runtime.
use super::*;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Deserialize)]
struct Fixture {
    stages: Vec<Stage>,
}
#[derive(Deserialize)]
struct Stage {
    query: String,
    reply: String,
}

struct TranscriptTransport {
    replies: VecDeque<u8>,
    responses: BTreeMap<Vec<u8>, Vec<u8>>,
    line: Vec<u8>,
    wire: Arc<Mutex<Vec<u8>>>,
    withhold: Arc<AtomicBool>,
    job_started: bool,
    released: Arc<AtomicBool>,
}
impl Drop for TranscriptTransport {
    fn drop(&mut self) {
        self.released.store(true, Ordering::Release);
    }
}
impl MachineTransport for TranscriptTransport {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let n = bytes.len().min(2);
        self.wire.lock().unwrap().extend_from_slice(&bytes[..n]);
        for &byte in &bytes[..n] {
            if byte == b'?' {
                self.replies.extend(self.responses[b"?".as_slice()].iter());
            } else {
                self.line.push(byte);
                if byte == b'\n' {
                    if let Some(response) = self.responses.get(&self.line) {
                        self.replies.extend(response);
                    } else if self.line.starts_with(b"G1 ") {
                        self.job_started = true;
                        self.replies.extend(b"ok\r\n");
                    } else {
                        return Err(format!("Unexpected dialect fixture write {:?}", self.line));
                    }
                    self.line.clear();
                }
            }
        }
        Ok(n)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.job_started && self.withhold.load(Ordering::Acquire) {
            return Ok(TransportPoll::NoData);
        }
        if let Some(byte) = self.replies.pop_front() {
            bytes[0] = byte;
            Ok(TransportPoll::Read(1))
        } else {
            Ok(TransportPoll::NoData)
        }
    }
}

fn wait(runtime: &mut RuntimeHandle, predicate: impl Fn(&RuntimeStatus) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = runtime.poll();
        assert!(
            !matches!(
                status.state,
                RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Disconnected
            ),
            "{status:?}"
        );
        if predicate(status) {
            return;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn fluidnc_captured_start_rechecks_config_and_waits_for_each_ack() {
    captured_start_transcript(
        include_str!("../../tests/fixtures/firmware/fluidnc-laser.json"),
        "fluidnc-laser",
        true,
    );
}

#[test]
fn falcon_captured_start_preserves_bounded_exact_program_and_releases_connection() {
    captured_start_transcript(
        include_str!("../../tests/fixtures/firmware/creality-falcon2-pro.json"),
        "creality-falcon2-pro",
        false,
    );
}

#[test]
fn automatic_falcon_captured_start_preserves_the_saved_profile_and_exact_wire() {
    captured_start_transcript(
        include_str!("../../tests/fixtures/firmware/creality-falcon2-pro.json"),
        "auto",
        false,
    );
}

#[test]
fn automatic_fluidnc_captured_start_preserves_one_line_ack_flow_control() {
    captured_start_transcript(
        include_str!("../../tests/fixtures/firmware/fluidnc-laser.json"),
        "auto",
        true,
    );
}

#[test]
fn automatic_fault_recovery_cannot_adopt_another_supported_release() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("../../tests/fixtures/firmware/grbl-1.1h.json")).unwrap();
    let wire = Arc::new(Mutex::new(Vec::new()));
    let mut transport = TranscriptTransport {
        replies: fixture.stages[0].reply.as_bytes().iter().copied().collect(),
        responses: fixture
            .stages
            .into_iter()
            .skip(1)
            .map(|stage| (stage.query.into_bytes(), stage.reply.into_bytes()))
            .collect(),
        line: Vec::new(),
        wire: wire.clone(),
        withhold: Arc::new(AtomicBool::new(false)),
        job_started: false,
        released: Arc::new(AtomicBool::new(false)),
    };
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"auto-recovery","name":"Auto fixture","serial_port":"virtual://fixture","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let (_tx, commands) = mpsc::sync_channel(8);
    let controls = WorkerControls::default();
    let clock = Instant::now();
    let observation = drive_observation(
        ObservationSession::for_profile(&profile),
        &mut transport,
        &commands,
        7,
        &clock,
        &controls,
    )
    .unwrap_or_else(|_| panic!("initial Auto observation failed"));
    let proof = ConnectionProof {
        profile,
        observation,
        connection_epoch: 7,
    };
    let build = transport.responses.get_mut(b"$I\n".as_slice()).unwrap();
    *build = String::from_utf8(build.clone())
        .unwrap()
        .replace("1.1h.20190825", "1.1f.20170801")
        .into_bytes();
    let held = CoordinateObservation {
        work_mm: [0.; 2],
        machine_mm: [0.; 2],
        wco_mm: [0.; 2],
        observed_ms: 1,
        basis_revision: 1,
        sequence: 1,
        idle: false,
    };
    let result = stop_worker::recover(
        &mut transport,
        &commands,
        &clock,
        &controls,
        &proof,
        stop_worker::RecoveryCheckpoint::Fault(held),
    );
    assert!(matches!(result, Err(message) if message.contains("identity changed")));
    let wire = wire.lock().unwrap();
    assert!(!wire.contains(&0x18));
    assert!(!wire.windows(3).any(|bytes| bytes == b"G1 "));
}

#[test]
fn automatic_bound_actor_completes_direct_powered_frame_and_jog_without_profile_rewriting() {
    use crate::machine::{
        build_incremental_jog, build_placed_outline_cancellable, FrameAnchor, FrameOutline,
        FramePlacementDraft, FramePlacementMode, FrameShape,
    };
    struct WireVirtual {
        inner: VirtualController,
        wire: Arc<Mutex<Vec<u8>>>,
    }
    impl MachineTransport for WireVirtual {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(&bytes[..bytes.len().min(2)])?;
            self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
            Ok(count)
        }
        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            self.inner.read(bytes)
        }
    }
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"auto-operations","name":"Auto operations fixture","serial_port":"virtual://fixture","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"auto","coordinate_mode":"DeclaredBounds"}"#).unwrap();
    let original_profile = profile.clone();
    let wire = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        WireVirtual {
            inner: VirtualController::new(),
            wire: wire.clone(),
        },
    )
    .unwrap();
    wait(&mut runtime, |status| status.state == RuntimeState::Ready);
    let outline = FrameOutline {
        source_plan_id: "a".repeat(64),
        shape: FrameShape::Rectangle,
        source_bounds_um: [10_000, 10_000, 20_000, 20_000],
        perimeter_um: vec![
            [10_000, 10_000],
            [20_000, 10_000],
            [20_000, 20_000],
            [10_000, 20_000],
        ],
    };
    let draft = FramePlacementDraft {
        plan_id: outline.source_plan_id.clone(),
        shape: FrameShape::Rectangle,
        anchor: FrameAnchor::BottomLeft,
        mode: FramePlacementMode::Absolute([10., 10.]),
        feed_mm_min: 1000.,
    };
    let proposal = build_placed_outline_cancellable(
        &profile,
        &draft,
        &outline,
        [0., 0.],
        &AtomicBool::new(false),
    )
    .unwrap();
    runtime
        .start_frame(DirectFrame::admit(&proposal, &AtomicBool::new(false)).unwrap())
        .unwrap();
    wait(&mut runtime, |status| {
        status.state == RuntimeState::Complete
    });
    assert_eq!(
        runtime.fresh_work_position(Duration::from_secs(2)),
        Some([0., 0.])
    );
    let mut review = runtime.review_low_power_frame(proposal, 10).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let powered = loop {
        runtime.poll();
        if let Some(result) = review.try_recv() {
            break result.unwrap();
        }
        assert!(Instant::now() < deadline, "{:?}", runtime.status());
        thread::sleep(Duration::from_millis(2));
    };
    runtime.start_low_power_frame(powered).unwrap();
    wait(&mut runtime, |status| {
        status.state == RuntimeState::Complete
    });
    let current = runtime.fresh_work_position(Duration::from_secs(2)).unwrap();
    let jog = build_incremental_jog(&profile, current, [5., 0.], 1000.).unwrap();
    runtime.start_jog(&profile, jog).unwrap();
    wait(&mut runtime, |status| {
        matches!(status.state, RuntimeState::Ready | RuntimeState::Complete)
            && status.work_position_mm == Some([5., 0.])
    });
    assert_eq!(
        runtime.fresh_work_position(Duration::from_secs(2)),
        Some([5., 0.])
    );
    assert_eq!(profile, original_profile);
    let bytes = wire.lock().unwrap().clone();
    assert!(bytes.windows(5).any(|bytes| bytes == b"M4 S0"));
    assert!(bytes.windows(3).any(|bytes| bytes == b"$J="));
    assert!(!bytes.contains(&0x18));
    runtime.disconnect().unwrap();
}

fn captured_start_transcript(source: &str, release: &str, one_line_ack: bool) {
    let fixture: Fixture = serde_json::from_str(source).unwrap();
    let wire = Arc::new(Mutex::new(vec![]));
    let withhold = Arc::new(AtomicBool::new(true));
    let released = Arc::new(AtomicBool::new(false));
    let transport = TranscriptTransport {
        replies: fixture.stages[0].reply.as_bytes().iter().copied().collect(),
        responses: fixture
            .stages
            .into_iter()
            .skip(1)
            .map(|stage| (stage.query.into_bytes(), stage.reply.into_bytes()))
            .collect(),
        line: vec![],
        wire: wire.clone(),
        withhold: withhold.clone(),
        job_started: false,
        released: released.clone(),
    };
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"fluidnc","name":"FluidNC fixture","serial_port":"virtual://dialect","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"fluidnc-laser","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let mut profile = profile;
    profile.version_prefix = release.into();
    let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
    wait(&mut runtime, |status| {
        status.state == RuntimeState::Ready && status.coordinates.is_some()
    });
    let build = &runtime.status().observation.as_ref().unwrap().build;
    if one_line_ack {
        assert_eq!(build.rx_buffer_bytes, None);
    } else {
        assert_eq!(build.rx_buffer_bytes, Some(65536));
        assert!(build.creality_build.is_some());
    }
    let status = runtime.status();
    let admission = CapturedStartAdmission::capture(
        &profile,
        &status.coordinates.unwrap(),
        status.observation.as_ref().unwrap().connection_epoch,
    )
    .unwrap();
    let program = b"G1 X15 Y0.75 F600 S0
G1 X15 Y0.75 F600 S0
"
    .to_vec();
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(program.clone())).unwrap(),
            admission,
        )
        .unwrap();
    wait(&mut runtime, |status| {
        status.progress.fully_written_lines >= 1
    });
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline {
        let status = runtime.poll();
        if one_line_ack {
            assert_eq!(status.progress.fully_written_lines, 1);
        }
        assert_eq!(status.progress.acknowledged_lines, 0);
        assert!(status.progress.reserved_rx_bytes <= 127);
        thread::sleep(Duration::from_millis(2));
    }
    withhold.store(false, Ordering::Release);
    wait(&mut runtime, |status| {
        status.state == RuntimeState::Complete
    });
    assert_eq!(runtime.status().progress.acknowledged_lines, 2);
    let ordinary: Vec<_> = wire
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|byte| *byte != b'?')
        .collect();
    assert!(!ordinary.contains(&0x18));
    let lines: Vec<_> = ordinary.split_inclusive(|byte| *byte == b'\n').collect();
    assert_eq!(
        lines.iter().filter(|line| **line == b"$CD\n").count(),
        if one_line_ack { 2 } else { 0 }
    );
    let first = ordinary
        .windows(3)
        .position(|bytes| bytes == b"G1 ")
        .unwrap();
    assert_eq!(&ordinary[first..], program);
    runtime.disconnect().unwrap();
    drop(runtime);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !released.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn fluidnc_known_feedback_is_informational_and_never_acknowledges_program_bytes() {
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"fluidnc","name":"FluidNC fixture","serial_port":"virtual://dialect","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"fluidnc-laser","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let mut session = GrblSession::new(profile, 5000).unwrap();
    for record in [
        b"[MSG:INFO: Restoring spindle]\n".as_slice(),
        b"[MSG:INFO: Program End]\n".as_slice(),
    ] {
        session.receive(record, 1).unwrap();
        assert_eq!(session.progress().acknowledged_lines, 0);
    }
}

/// One fully written, unacknowledged program line: feedback here must not be
/// handled by the idle message path.
fn session_awaiting_acknowledgement(release: &str) -> GrblSession {
    let mut profile: MachineProfile = serde_json::from_str(r#"{"id":"dialect","name":"Dialect fixture","serial_port":"virtual://dialect","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"ManualPositioning"}"#).unwrap();
    profile.version_prefix = release.into();
    let mut session = GrblSession::new(profile, 5000).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\nG1 X2 F100 S0\n".to_vec()))
                .unwrap(),
            0,
        )
        .unwrap();
    let write = session.next_write().unwrap().unwrap();
    assert_eq!(write.kind, crate::machine::WriteKind::Ordinary);
    assert_eq!(write.bytes, b"G1 X1 F100 S0\n");
    session
        .advance_write(write.kind, write.bytes.len(), 1)
        .unwrap();
    assert_eq!(session.progress().fully_written_lines, 1);
    session
}

#[test]
fn informational_feedback_during_a_job_is_tolerated_by_every_dialect() {
    for dialect in crate::machine::ControllerDialect::ALL {
        let release = dialect.key();
        for record in [
            "[MSG:Pgm End]",
            "[MSG:Enabled]",
            "[MSG:Disabled]",
            "[MSG:Restoring spindle]",
            "[MSG:INFO: Restoring spindle]",
            "[MSG:INFO: Program End]",
            "[MSG:]",
        ] {
            let mut session = session_awaiting_acknowledgement(release);
            let before = session.progress();
            session
                .receive(format!("{record}\r\n").as_bytes(), 2)
                .unwrap_or_else(|error| panic!("{release} {record}: {error}"));
            assert_eq!(session.progress(), before, "{release} {record}");
            assert_eq!(session.state(), SessionState::Running, "{release} {record}");
            assert_eq!(session.fault(), None, "{release} {record}");
        }
    }
}

#[test]
fn only_fluidnc_withholds_the_next_line_until_the_previous_acknowledgement() {
    for (release, one_line_per_ack) in [
        ("1.1f", false),
        ("1.1h", false),
        ("creality-falcon2-pro", false),
        ("grblhal-xyz", false),
        ("fluidnc-laser", true),
    ] {
        let mut session = session_awaiting_acknowledgement(release);
        let next = session.next_write().unwrap();
        if one_line_per_ack {
            assert_eq!(next, None, "{release}");
            session.receive(b"ok\r\n", 2).unwrap();
        }
        let next = session.next_write().unwrap().unwrap();
        assert_eq!(next.kind, crate::machine::WriteKind::Ordinary, "{release}");
        assert_eq!(next.bytes, b"G1 X2 F100 S0\n", "{release}");
        assert!(session.progress().reserved_rx_bytes <= 127, "{release}");
    }
}

#[test]
#[cfg(debug_assertions)]
fn debug_virtual_invalid_offset_fixture_reaches_passive_diagnostics() {
    let mut profile: MachineProfile = serde_json::from_str(r#"{"id":"native-fixture","name":"Native fixture","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"ManualPositioning"}"#).unwrap();
    profile.homing = crate::machine::HomingAssumption::Manual;
    let mut controller = VirtualController::new();
    controller.invalid_offsets = true;
    let mut runtime = RuntimeHandle::connect(profile, controller).unwrap();
    wait(&mut runtime, |status| {
        status.state == RuntimeState::Diagnostics
    });
    assert!(runtime.status().coordinates.is_none());
    assert!(runtime.status().plan_id.is_none());
    runtime.disconnect().unwrap();
}

#[test]
fn falcon_connection_recheck_and_job_confirm_the_same_origin_on_the_wire() {
    use std::sync::OnceLock;

    const REPLAY: &str =
        include_str!("../../tests/fixtures/firmware/falcon-nonfinite-origin-replay.json");
    const MODAL: &[u8] = b"G21 G17 G90 G94 G54 G40 G49 G92.1\n";
    const PROGRAM: &[u8] = b"(SparkLine finalized GRBL)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nM4 S0\nG1 X1.000 Y2.000 F600 S0\nM5\n";
    const MATCHING: &[u8] = b"<Idle|MPos:0,0,0|WCO:0,0,0>\r\n";
    const WITHOUT_WCO: &[u8] = b"<Idle|MPos:0,0,0>\r\n";
    struct Falcon {
        stages: Vec<Stage>,
        startup: usize,
        rx: VecDeque<u8>,
        line: Vec<u8>,
        wire: Arc<Mutex<Vec<Vec<u8>>>>,
        offset_polls: usize,
        rechecking: bool,
        modal_seen: bool,
        post_polls: u8,
        post_reply: &'static [u8],
        confirmed_at: Arc<OnceLock<usize>>,
    }
    impl MachineTransport for Falcon {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = bytes.len().min(2);
            for &byte in &bytes[..count] {
                if byte == 0x18 {
                    continue;
                }
                if byte != b'?' {
                    if self.modal_seen {
                        assert!(self.confirmed_at.get().is_some(), "Premature program byte");
                    }
                    self.line.push(byte);
                }
                if !matches!(byte, b'?' | b'\n') {
                    continue;
                }
                let command = if byte == b'?' {
                    vec![b'?']
                } else {
                    std::mem::take(&mut self.line)
                };
                self.wire.lock().unwrap().push(command.clone());
                if let Some(stage) = self.stages.get(self.startup) {
                    assert_eq!(command, stage.query.as_bytes());
                    self.rx.extend(stage.reply.bytes());
                    self.startup += 1;
                    if self.startup == self.stages.len() {
                        // Finish the partial retry with the suffix of the first synthetic reply.
                        let full = self.stages[4].reply.strip_prefix(&stage.reply).unwrap();
                        self.rx.extend(full.bytes());
                    }
                    continue;
                }
                if command == MODAL {
                    self.modal_seen = true;
                    self.rx.extend(MATCHING); // unsolicited before the modal acknowledgement
                    self.rx.extend(b"ok\n");
                    self.rx.extend(MATCHING); // queued after ACK but before a fresh request
                } else if command == b"?" {
                    if self.modal_seen {
                        self.post_polls += 1;
                        let first_wco = if self.post_reply == MATCHING { 30 } else { 2 };
                        if self.post_polls < first_wco {
                            self.rx.extend(WITHOUT_WCO);
                        } else {
                            self.rx.extend(self.post_reply);
                        }
                    } else {
                        self.offset_polls += 1;
                        let period = if self.rechecking && self.post_reply == MATCHING {
                            30
                        } else {
                            10
                        };
                        if self.offset_polls == period
                            || (self.rechecking && self.offset_polls.is_multiple_of(period))
                        {
                            self.rx.extend(MATCHING);
                        } else {
                            self.rx.extend(WITHOUT_WCO);
                        }
                    }
                } else if let Some(stage) = self.stages[..5]
                    .iter()
                    .find(|s| s.query.as_bytes() == command)
                {
                    self.rx.extend(stage.reply.bytes());
                    if command == b"$#\n" {
                        self.rechecking = true;
                        self.offset_polls = 0;
                    }
                } else if PROGRAM
                    .split_inclusive(|&b| b == b'\n')
                    .any(|line| line == command)
                {
                    assert!(!matches!(command.first(), Some(b'G')) || self.post_polls >= 2);
                    self.rx.extend(b"ok\n");
                } else {
                    return Err(format!("Unexpected command {command:?}"));
                }
            }
            Ok(count)
        }
        fn read(&mut self, dest: &mut [u8]) -> Result<TransportPoll, String> {
            let count = self.rx.len().min(dest.len()).min(7);
            for slot in &mut dest[..count] {
                *slot = self.rx.pop_front().unwrap();
            }
            // Only the solicited reply to poll 30 may release the program.
            if self.post_polls == 30 && self.post_reply == MATCHING && dest[..count].contains(&b'>')
            {
                self.confirmed_at
                    .set(self.wire.lock().unwrap().len())
                    .unwrap();
            }
            Ok(if count == 0 {
                TransportPoll::NoData
            } else {
                TransportPoll::Read(count)
            })
        }
    }

    for (reply, succeeds) in [
        (MATCHING, true),
        (b"<Idle|MPos:0,0,0|WCO:0,0.008,0>\n".as_slice(), false),
        (WITHOUT_WCO, false),
        (b"<Idle|MPos:0,0,0|WCO:0,0,nan>\n", false),
        (b"ALARM:3\n", false),
        (b"Grbl 1.1f ['$' for help]\n", false),
    ] {
        let wire = Arc::new(Mutex::new(vec![]));
        let profile: MachineProfile = serde_json::from_str(r#"{"id":"falcon-replay","name":"Falcon replay","serial_port":"virtual://falcon-replay","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
        let confirmed_at = Arc::new(OnceLock::new());
        let transport = Falcon {
            stages: serde_json::from_str::<Fixture>(REPLAY).unwrap().stages,
            startup: 0,
            rx: VecDeque::new(),
            line: vec![],
            wire: wire.clone(),
            offset_polls: 0,
            rechecking: false,
            modal_seen: false,
            post_polls: 0,
            post_reply: reply,
            confirmed_at: confirmed_at.clone(),
        };
        let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
        wait(&mut runtime, |s| {
            s.state == RuntimeState::Ready && s.coordinates.is_some()
        });
        let status = runtime.status();
        let observed = status.observation.as_ref().unwrap();
        assert_eq!(
            observed.coordinate_basis.recovered_axis,
            Some(crate::machine::OffsetAxis::X)
        );
        assert_eq!(observed.settings.spindle_max, 1000);
        assert_eq!(observed.coordinate_basis.wco_mm(), [0.0; 3]);
        assert_eq!(status.coordinates.unwrap().work_mm, [0.0; 2]);
        assert!(wire.lock().unwrap().iter().all(|command| matches!(
            command.as_slice(),
            b"$I\n" | b"$$\n" | b"$G\n" | b"$#\n" | b"?"
        )));
        let start = CapturedStartAdmission::capture(
            &profile,
            &status.coordinates.unwrap(),
            observed.connection_epoch,
        )
        .unwrap();
        runtime
            .start_captured(
                ExecutionSnapshot::from_bytes(Arc::new(PROGRAM.to_vec())).unwrap(),
                start,
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let status = runtime.poll();
            if matches!(
                status.state,
                RuntimeState::Complete
                    | RuntimeState::Uncertain
                    | RuntimeState::Error
                    | RuntimeState::Alarm
            ) {
                assert_eq!(
                    status.state == RuntimeState::Complete,
                    succeeds,
                    "{status:?}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "{status:?}");
            thread::sleep(Duration::from_millis(3));
        }
        let commands = wire.lock().unwrap().clone();
        let modal = commands.iter().position(|line| line == MODAL).unwrap();
        assert_eq!(commands[modal + 1], b"?");
        if succeeds {
            assert!(commands[modal + 1..modal + 31]
                .iter()
                .all(|line| line == b"?"));
            assert_eq!(confirmed_at.get(), Some(&(modal + 31)));
            // The normal periodic status timer can fire after confirmation.
            let first = commands[modal + 31..]
                .iter()
                .find(|line| line.as_slice() != b"?");
            assert_eq!(first.map(Vec::as_slice), Some(b"M4 S0\n".as_slice()));
            let sent: Vec<_> = commands
                .iter()
                .skip_while(|line| !line.starts_with(b"("))
                .filter(|line| line.as_slice() != b"?")
                .flatten()
                .copied()
                .collect();
            assert_eq!(sent, PROGRAM);
        } else {
            assert!(confirmed_at.get().is_none());
            assert!(
                commands[modal + 1..].iter().all(|line| line == b"?"),
                "{commands:?}"
            );
        }
    }
}

/// A recorded dialect transcript extended with hold, soft reset and the text a
/// board may print around it. `?` replies keep the transcript's position.
struct Resettable {
    inner: TranscriptTransport,
    reset_reply: Vec<u8>,
    held: bool,
}

impl MachineTransport for Resettable {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        match bytes.first() {
            Some(b'!') => {
                self.held = true;
                Ok(1)
            }
            Some(0x18) => {
                self.held = false;
                self.inner.job_started = false;
                self.inner.replies.clear();
                self.inner.line.clear();
                self.inner.replies.extend(self.reset_reply.iter());
                Ok(1)
            }
            Some(b'?') => {
                let idle = self.inner.responses[b"?".as_slice()].clone();
                let idle = String::from_utf8(idle).map_err(|error| error.to_string())?;
                let state = if self.held {
                    "<Hold:0"
                } else if self.inner.job_started {
                    "<Run"
                } else {
                    "<Idle"
                };
                self.inner
                    .replies
                    .extend(idle.replacen("<Idle", state, 1).into_bytes());
                Ok(1)
            }
            _ => self.inner.write(bytes),
        }
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        self.inner.read(bytes)
    }
}

#[test]
fn every_dialect_transcript_returns_to_ready_after_stop_with_reset_text() {
    for (source, release) in [
        (
            include_str!("../../tests/fixtures/firmware/grbl-1.1f.json"),
            "1.1f",
        ),
        (
            include_str!("../../tests/fixtures/firmware/grbl-1.1h.json"),
            "1.1h",
        ),
        (
            include_str!("../../tests/fixtures/firmware/creality-falcon2-pro.json"),
            "creality-falcon2-pro",
        ),
        (
            include_str!("../../tests/fixtures/firmware/grblhal-simulator-laser.json"),
            "grblhal-xyz",
        ),
        (
            include_str!("../../tests/fixtures/firmware/fluidnc-laser.json"),
            "fluidnc-laser",
        ),
    ] {
        for with_banner in [true, false] {
            let fixture: Fixture = serde_json::from_str(source).unwrap();
            let banner = fixture.stages[0].reply.clone();
            let mut reset_reply = b"[MSG:Using cpu_map...esp32-s3]\r\r\nboot text\r\n".to_vec();
            if with_banner {
                reset_reply.extend_from_slice(banner.as_bytes());
                reset_reply.extend_from_slice(b"[MSG:Synthetic notice]\r\n");
            }
            let transport = Resettable {
                inner: TranscriptTransport {
                    replies: banner.into_bytes().into(),
                    responses: fixture
                        .stages
                        .into_iter()
                        .skip(1)
                        .map(|stage| (stage.query.into_bytes(), stage.reply.into_bytes()))
                        .collect(),
                    line: vec![],
                    wire: Arc::default(),
                    withhold: Arc::default(),
                    job_started: false,
                    released: Arc::default(),
                },
                reset_reply,
                held: false,
            };
            let mut profile: MachineProfile = serde_json::from_str(r#"{"id":"reset","name":"Reset fixture","serial_port":"virtual://dialect","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
            profile.version_prefix = release.into();
            let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
            let case = format!("{release} banner={with_banner}");
            wait(&mut runtime, |status| {
                status.state == RuntimeState::Ready && status.coordinates.is_some()
            });
            let status = runtime.status();
            let admission = CapturedStartAdmission::capture(
                &profile,
                &status.coordinates.unwrap(),
                status.observation.as_ref().unwrap().connection_epoch,
            )
            .unwrap();
            runtime
                .start_captured(
                    ExecutionSnapshot::from_bytes(Arc::new(b"G1 X15 Y0.75 F600 S0\n".to_vec()))
                        .unwrap(),
                    admission,
                )
                .unwrap();
            wait(&mut runtime, |status| {
                status.state == RuntimeState::Running && status.progress.acknowledged_lines == 1
            });
            runtime.stop().unwrap();
            wait(&mut runtime, |status| status.state == RuntimeState::Ready);
            assert_eq!(
                runtime.status().message,
                "Execution cancelled; controller ready",
                "{case}"
            );
            runtime.disconnect().unwrap();
        }
    }
}
