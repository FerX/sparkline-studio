//! Regression coverage for laser audit fault and publication findings.
use super::*;
use crate::machine::{
    BuildObservation, CoordinateBasisObservation, CoordinateMode, HomingAssumption, OriginCorner,
    ParserObservation, SettingsObservation, WriteKind,
};
use std::sync::Mutex;

fn profile() -> MachineProfile {
    MachineProfile {
        id: "laser-audit".into(),
        name: "Synthetic audit".into(),
        serial_port: "virtual://audit".into(),
        baud: 115_200,
        workspace_mm: [400., 400.],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: CoordinateMode::DeclaredBounds,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}
fn observation() -> ControllerObservation {
    ControllerObservation {
        connection_epoch: 1,
        banner_version: "1.1h".into(),
        build: BuildObservation {
            vendor_notice: None,
            creality_build: None,
            grblhal_xyz: false,
            fluidnc_laser: false,
            version: "1.1h".into(),
            options: "V".into(),
            planner_blocks: Some(15),
            rx_buffer_bytes: Some(128),
        },
        settings: SettingsObservation {
            report_inches: false,
            homing_enabled: false,
            spindle_max: 1000,
            spindle_min: 0,
            laser_mode: true,
            xy_steps_per_mm: None,
        },
        parser: ParserObservation {
            modes: ["G54", "G17", "G21", "G90", "G94", "M5", "S0"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
        coordinate_basis: CoordinateBasisObservation {
            recovered_axis: None,
            g54_mm: [0.; 3],
            g92_mm: [0.; 3],
            tlo_mm: 0.,
        },
        controller_state: ObservedControllerState::Idle,
        completed_at_ms: 0,
        cv50_g54_status: None,
        double_crlf: false,
    }
}
struct Probe {
    wire: Arc<Mutex<Vec<u8>>>,
    replies: VecDeque<Vec<u8>>,
    dropped: Arc<AtomicBool>,
}
impl MachineTransport for Probe {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.wire.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        if let Some(reply) = self.replies.pop_front() {
            buffer[..reply.len()].copy_from_slice(&reply);
            Ok(TransportPoll::Read(reply.len()))
        } else {
            Ok(TransportPoll::NoData)
        }
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}
fn run_probe(
    session: GrblSession,
    replies: Vec<Vec<u8>>,
    stop_after: Option<Duration>,
) -> (Vec<u8>, Vec<RuntimeStatus>) {
    let wire = Arc::new(Mutex::new(Vec::new()));
    let dropped = Arc::new(AtomicBool::new(false));
    let transport = Probe {
        wire: wire.clone(),
        replies: replies.into(),
        dropped: dropped.clone(),
    };
    let (_tx, commands) = mpsc::sync_channel(8);
    let (events, rx) = status_events::channel();
    let controls = WorkerControls::default();
    let owner = controls.owner_closed.clone();
    let worker = thread::spawn(move || {
        run(
            session,
            transport,
            commands,
            events,
            Instant::now(),
            ConnectionProof {
                connection_epoch: 1,
                profile: profile(),
                observation: observation(),
            },
            controls,
        )
    });
    if let Some(delay) = stop_after {
        thread::sleep(delay);
        assert!(
            !dropped.load(Ordering::Acquire),
            "worker unexpectedly terminated"
        );
        owner.store(true, Ordering::Release);
    }
    worker.join().unwrap();
    assert!(dropped.load(Ordering::Acquire));
    let bytes = wire.lock().unwrap().clone();
    (bytes, rx.try_iter().collect())
}
fn active() -> GrblSession {
    let mut session = GrblSession::new(profile(), 30).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(b"M4 S0\nG1 X20 Y20 F500 S200\nM5\n".to_vec()))
                .unwrap(),
            0,
        )
        .unwrap();
    session
}

#[test]
fn ordinary_timeout_transmits_one_reset_before_exit() {
    let (wire, statuses) = run_probe(active(), vec![], None);
    assert!(wire.windows(2).any(|v| v == b"M4"));
    assert_eq!(statuses.last().unwrap().state, RuntimeState::Uncertain);
    assert_eq!(wire.iter().filter(|&&b| b == 0x18).count(), 1);
}

#[test]
fn ordinary_error_hold_transmits_one_reset_before_exit() {
    let (wire, statuses) = run_probe(
        active(),
        vec![b"error:20\n".to_vec(), b"<Hold:0|WPos:0,0,0>\n".to_vec()],
        None,
    );
    assert_eq!(statuses.last().unwrap().state, RuntimeState::Uncertain);
    assert!(wire.contains(&b'!'));
    assert_eq!(wire.iter().filter(|&&b| b == 0x18).count(), 1);
}

#[test]
fn extra_ack_resets_and_reports_uncertain() {
    let (wire, statuses) = run_probe(active(), vec![b"ok\nok\nok\nok\n".to_vec()], None);
    assert_eq!(statuses.last().unwrap().state, RuntimeState::Uncertain);
    assert!(statuses
        .last()
        .unwrap()
        .message
        .contains("Unexpected GRBL acknowledgement"));
    assert_eq!(wire.iter().filter(|&&b| b == 0x18).count(), 1);
}

#[test]
fn missing_idle_status_expires_without_reset() {
    let session = GrblSession::new(profile(), 30).unwrap();
    let (wire, statuses) = run_probe(session, vec![], None);
    assert_eq!(wire, b"?");
    assert_eq!(statuses.last().unwrap().state, RuntimeState::Error);
}

#[test]
fn idle_position_recovers_automatically_after_statuses_without_coordinates() {
    struct IntermittentPosition {
        polls: usize,
        reply: Option<&'static [u8]>,
    }
    impl MachineTransport for IntermittentPosition {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            assert_eq!(bytes, b"?");
            assert!(self.reply.is_none());
            self.polls += 1;
            self.reply = Some(match self.polls {
                1 => b"<Idle|MPos:10,20,0>\n",
                2..=6 => b"<Idle|FS:0,0>\n",
                _ => b"<Idle|MPos:11,21,0>\n",
            });
            Ok(bytes.len())
        }

        fn read(&mut self, dest: &mut [u8]) -> Result<TransportPoll, String> {
            let Some(reply) = self.reply.take() else {
                return Ok(TransportPoll::NoData);
            };
            dest[..reply.len()].copy_from_slice(reply);
            Ok(TransportPoll::Read(reply.len()))
        }
    }

    let (_tx, commands) = mpsc::sync_channel(8);
    let (events, status) = status_events::channel();
    let controls = WorkerControls::default();
    let owner = controls.owner_closed.clone();
    let clock = Instant::now();
    let worker = thread::spawn(move || {
        run(
            GrblSession::new(profile(), 5000).unwrap(),
            IntermittentPosition {
                polls: 0,
                reply: None,
            },
            commands,
            events,
            clock,
            ConnectionProof {
                connection_epoch: 1,
                profile: profile(),
                observation: observation(),
            },
            controls,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut first_observed = None;
    let mut expired = false;
    let mut recovered = None;
    while Instant::now() < deadline {
        while let Ok(snapshot) = status.try_recv() {
            if snapshot.work_position_mm == Some([10., 20.]) {
                first_observed = snapshot.position_observed_ms;
            }
            if snapshot.work_position_mm == Some([11., 21.]) {
                recovered = snapshot.coordinates;
                break;
            }
        }
        if recovered.is_some() {
            break;
        }
        expired |=
            first_observed.is_some_and(|ms| clock.elapsed().as_millis() >= u128::from(ms) + 2000);
        thread::sleep(Duration::from_millis(5));
    }
    owner.store(true, Ordering::Release);
    worker.join().unwrap();
    assert!(expired);
    let recovered = recovered.expect("automatic polling never restored the work position");
    assert_eq!(recovered.work_mm, [11., 21.]);
    assert!(recovered.idle);
    assert!(recovered.observed_ms >= first_observed.unwrap() + 2500);
}

#[test]
fn malformed_reply_transmits_reset_before_terminal_publication() {
    let (wire, statuses) = run_probe(active(), vec![b"unexpected\n".to_vec()], None);
    assert_eq!(wire.iter().filter(|&&b| b == 0x18).count(), 1);
    let final_status = statuses.last().unwrap();
    assert_eq!(final_status.state, RuntimeState::Uncertain);
    assert!(final_status
        .message
        .contains("Fault reset byte transmitted"));
    assert!(final_status.coordinates.is_none());
}

#[test]
fn feedback_does_not_acknowledge_or_extend_a_lost_ack_deadline() {
    let mut session = active();
    let pending = session.next_write().unwrap().unwrap();
    session
        .advance_write(pending.kind, pending.bytes.len(), 1)
        .unwrap();
    session.receive(b"[MSG:Pgm End]\n", 29).unwrap();
    assert_eq!(session.progress().acknowledged_lines, 0);
    session.tick(31);
    assert_eq!(session.state(), SessionState::Uncertain);
}

#[test]
fn program_end_feedback_accepts_fifo_ack_and_still_requires_fresh_idle() {
    let mut session = GrblSession::new(profile(), 100).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(b"M2\n".to_vec())).unwrap(),
            0,
        )
        .unwrap();
    let pending = session.next_write().unwrap().unwrap();
    session
        .advance_write(pending.kind, pending.bytes.len(), 1)
        .unwrap();
    session.receive(b"[MSG:Pgm End]\nok\n", 2).unwrap();
    assert_eq!(session.progress().acknowledged_lines, 1);
    assert_eq!(session.state(), SessionState::Running);
    let pending = session.next_write().unwrap().unwrap();
    session
        .advance_write(pending.kind, pending.bytes.len(), 3)
        .unwrap();
    session.receive(b"<Idle|WPos:0,0,0>\n", 4).unwrap();
    assert_eq!(session.state(), SessionState::Complete);
}

#[test]
fn slow_ui_retains_bounded_status_and_terminal_result() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime.poll().state != RuntimeState::Ready {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    let bytes = (0..128)
        .map(|i| format!("G1 X{i} F100 S10\n"))
        .collect::<String>();
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(bytes.into_bytes())).unwrap())
        .unwrap();
    thread::sleep(Duration::from_secs(2));
    let statuses: Vec<_> = runtime.rx.try_iter().collect();
    assert!(statuses.len() <= 3);
    assert_eq!(statuses.last().unwrap().state, RuntimeState::Complete);
}

#[test]
fn worker_loss_invalidates_ready_and_running_and_typed_admission() {
    for state in [
        RuntimeState::Ready,
        RuntimeState::Running,
        RuntimeState::Starting,
    ] {
        let (tx, _commands) = mpsc::sync_channel(8);
        let (events, rx) = status_events::channel();
        let session = active();
        let mut current = status(&session, None, "Ready", Some(observation()));
        current.state = state;
        current.work_position_mm = Some([1., 2.]);
        let mut runtime = RuntimeHandle {
            console_epoch: None,
            manual_plan: None,
            profile: profile(),
            tx,
            rx,
            status: current,
            communication_notice: None,
            pending_origin: Some(7),
            pending_jog: None,
            clock: Instant::now(),
            controls: WorkerControls::default(),
        };
        drop(events);
        assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
        assert!(runtime.status.work_position_mm.is_none());
        assert!(runtime.pending_origin.is_none());
    }
}

#[test]
fn active_stop_is_admitted_even_when_the_command_queue_is_full() {
    let (tx, _commands) = mpsc::sync_channel(8);
    let (_events, rx) = status_events::channel();
    for _ in 0..8 {
        tx.try_send(Command::RefreshStatus).unwrap();
    }
    let runtime = RuntimeHandle {
        console_epoch: None,
        manual_plan: None,
        profile: profile(),
        tx,
        rx,
        status: status(&active(), None, "Running", None),
        communication_notice: None,
        pending_origin: None,
        pending_jog: None,
        clock: Instant::now(),
        controls: WorkerControls::default(),
    };
    assert_eq!(runtime.status.state, RuntimeState::Running);
    runtime.stop().unwrap();
    assert!(runtime.controls.stop_requested.load(Ordering::Acquire));
}

#[test]
fn reset_failure_is_bounded_reported_and_never_replayed() {
    struct RefuseReset(usize);
    impl MachineTransport for RefuseReset {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            assert_eq!(bytes, &[0x18]);
            self.0 += 1;
            Ok(0)
        }
        fn read(&mut self, _: &mut [u8]) -> Result<TransportPoll, String> {
            panic!("no read/replay during teardown")
        }
    }
    let mut session = active();
    let pending = session.next_write().unwrap().unwrap();
    session
        .advance_write(pending.kind, pending.bytes.len(), 1)
        .unwrap();
    session.tick(40);
    let mut transport = RefuseReset(0);
    let began = Instant::now();
    assert!(matches!(
        reset_fault_once(&mut session, &mut transport),
        FaultReset::Failed
    ));
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(session
        .fault()
        .unwrap()
        .contains("could not be transmitted"));
    assert!(matches!(
        reset_fault_once(&mut session, &mut transport),
        FaultReset::NotRequired
    ));
    assert!(transport.0 > 0);
}

#[test]
fn recovery456_restore_feedback_fragmentation_keeps_ack_credit_and_deadline() {
    for split in 0..=b"[MSG:Restoring spindle]\r\n".len() {
        let mut session = active();
        let pending = session.next_write().unwrap().unwrap();
        session
            .advance_write(pending.kind, pending.bytes.len(), 1)
            .unwrap();
        let record = b"[MSG:Restoring spindle]\r\n";
        session.receive(&record[..split], 28).unwrap();
        session.receive(&record[split..], 29).unwrap();
        assert_eq!(session.progress().acknowledged_lines, 0);
        session.tick(31);
        assert_eq!(session.state(), SessionState::Uncertain);
    }
}

#[test]
fn recovery456_restore_and_ack_coalesced_but_unknown_feedback_preserves_exact_cause() {
    let mut session = active();
    let pending = session.next_write().unwrap().unwrap();
    session
        .advance_write(pending.kind, pending.bytes.len(), 1)
        .unwrap();
    session
        .receive(b"[MSG:Restoring spindle]\nok\n", 2)
        .unwrap();
    assert_eq!(session.state(), SessionState::Running);
    assert_eq!(session.progress().acknowledged_lines, 1);
    let error = session.receive(b"[MSG:Sleeping]\n", 3).unwrap_err();
    assert_eq!(error, "Unknown GRBL response: [MSG:Sleeping]");
    assert_eq!(session.state(), SessionState::Uncertain);
}

#[test]
fn status_query_preempts_backpressured_partial_line_without_ack_credit() {
    let mut session = GrblSession::new(profile(), 5_000).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(b"M4 S0\nG1 X20 Y20 F500 S200\nM5\n".to_vec()))
                .unwrap(),
            0,
        )
        .unwrap();
    let first = session.next_write().unwrap().unwrap();
    assert_eq!(first.kind, WriteKind::Ordinary);
    session.advance_write(first.kind, 1, 1).unwrap();
    let suffix = first.bytes[1..].to_vec();
    session.tick(250);
    let query = session.next_write().unwrap().unwrap();
    assert_eq!(query.kind, WriteKind::Status);
    assert_eq!(query.bytes, b"?");
    session.advance_write(query.kind, 1, 251).unwrap();
    session.receive(b"<Run|WPos:0,0,0>\n", 252).unwrap();
    assert_eq!(session.progress().acknowledged_lines, 0);
    let ordinary = session.next_write().unwrap().unwrap();
    assert_eq!(ordinary.kind, WriteKind::Ordinary);
    assert_eq!(ordinary.bytes, suffix);
    session
        .advance_write(ordinary.kind, ordinary.bytes.len(), 253)
        .unwrap();
    session.receive(b"ok\n", 254).unwrap();
    assert_eq!(session.progress().acknowledged_lines, 1);
    assert_eq!(session.state(), SessionState::Running);
}
