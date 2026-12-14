//! Worker-lifecycle and wall-time tests against synthetic transports only.
use super::*;
use std::sync::Mutex;

#[derive(Clone, Copy)]
enum Fault {
    Healthy,
    ReadError,
    Lost,
    ControllerHold,
}
struct Link {
    controller: VirtualController,
    fault: Arc<Mutex<Fault>>,
    wire: Arc<Mutex<Vec<u8>>>,
    dropped: Arc<AtomicBool>,
    clock: Instant,
    gaps: bool,
    blocked: Arc<AtomicBool>,
}
impl Link {
    fn gap(&self) -> bool {
        self.blocked.load(Ordering::Acquire)
            || (self.gaps && self.clock.elapsed().as_millis() % 17_000 < 500)
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}
impl MachineTransport for Link {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.gap() {
            return Ok(0);
        }
        let n = self.controller.write(bytes)?;
        self.wire.lock().unwrap().extend_from_slice(&bytes[..n]);
        Ok(n)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        match *self.fault.lock().unwrap() {
            Fault::ReadError => return Err("Injected endpoint read failure".into()),
            Fault::Lost => return Ok(TransportPoll::Disconnected),
            Fault::ControllerHold => {
                self.controller.holding = true;
            }
            Fault::Healthy => {}
        }
        if self.gap() {
            return Ok(TransportPoll::NoData);
        }
        self.controller.read(bytes)
    }
}
fn profile() -> MachineProfile {
    MachineProfile {
        id: "worker-bench".into(),
        name: "Offline worker bench".into(),
        serial_port: "virtual://grbl".into(),
        baud: 115_200,
        workspace_mm: [400.; 2],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: crate::machine::CoordinateMode::ManualPositioning,
        origin: crate::machine::OriginCorner::LowerLeft,
        homing: crate::machine::HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}
fn wait_ready(runtime: &mut RuntimeHandle) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        runtime.poll();
        if runtime.status().state == RuntimeState::Ready
            && runtime
                .fresh_work_position(Duration::from_secs(2))
                .is_some()
        {
            return;
        }
        assert!(Instant::now() < deadline, "{:?}", runtime.status());
        thread::sleep(Duration::from_millis(2));
    }
}
fn link(gaps: bool) -> Link {
    Link {
        controller: VirtualController::new(),
        fault: Arc::new(Mutex::new(Fault::Healthy)),
        wire: Arc::new(Mutex::new(vec![])),
        dropped: Arc::new(AtomicBool::new(false)),
        clock: Instant::now(),
        gaps,
        blocked: Arc::new(AtomicBool::new(false)),
    }
}
#[test]
fn active_worker_fault_releases_transport_and_fresh_actor_has_no_job_replay() {
    for fault in [Fault::ReadError, Fault::Lost] {
        let mut transport = link(false);
        transport.controller.motion_delay = Duration::from_secs(1);
        let trigger = transport.fault.clone();
        let dropped = transport.dropped.clone();
        let wire = transport.wire.clone();
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        wait_ready(&mut runtime);
        runtime
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(
                    b"G1 X10 F100 S0\nG1 X20 F100 S0\n".to_vec(),
                ))
                .unwrap(),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while runtime.poll().progress.fully_written_lines == 0 {
            assert!(Instant::now() < deadline, "{:?}", runtime.status());
            thread::sleep(Duration::from_millis(2));
        }
        *trigger.lock().unwrap() = fault;
        while !dropped.load(Ordering::Acquire) {
            runtime.poll();
            assert!(Instant::now() < deadline, "fault worker retained transport");
            thread::sleep(Duration::from_millis(2));
        }
        runtime.poll();
        assert_eq!(runtime.status().state, RuntimeState::Uncertain);
        assert!(runtime.status().coordinates.is_none());
        let final_wire = wire.lock().unwrap().clone();
        drop(runtime);
        let mut fresh = RuntimeHandle::connect_virtual(profile()).unwrap();
        wait_ready(&mut fresh);
        assert_eq!(fresh.status().progress.fully_written_lines, 0);
        assert_eq!(*wire.lock().unwrap(), final_wire);
        fresh.disconnect().unwrap();
    }
}
#[test]
#[ignore = "two-hour real-time virtual worker endurance; run explicitly, no hardware"]
fn real_time_two_hour_worker_endurance_with_periodic_delivery_gaps() {
    let seconds = std::env::var("SPARKLINE_BENCH_SECONDS")
        .ok()
        .map(|v| v.parse::<u64>().unwrap())
        .unwrap_or(7200);
    assert!((60..=28_800).contains(&seconds));
    let mut transport = link(true);
    transport.controller.motion_delay = Duration::from_millis(200);
    let pause_trigger = transport.fault.clone();
    let pause_period = std::env::var("SPARKLINE_BENCH_PAUSE_SECONDS")
        .ok()
        .map(|value| value.parse::<u64>().unwrap());
    if let Some(period) = pause_period {
        assert!((5..=3600).contains(&period));
    }
    let wire = transport.wire.clone();
    let dropped = transport.dropped.clone();
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    wait_ready(&mut runtime);
    let lines = seconds * 5 + 1;
    let program = (0..lines)
        .map(|i| format!("G1 X{} F3000 S0\n", if i % 2 == 0 { 10 } else { 0 }))
        .collect::<String>();
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.clone().into_bytes())).unwrap())
        .unwrap();
    let started = Instant::now();
    let mut next_report = Duration::ZERO;
    let mut next_pause = pause_period.unwrap_or(u64::MAX);
    let mut resumed = 0usize;
    loop {
        let status = runtime.poll().clone();
        assert!(
            !matches!(
                status.state,
                RuntimeState::Error
                    | RuntimeState::Uncertain
                    | RuntimeState::Disconnected
                    | RuntimeState::Alarm
            ),
            "{status:?}"
        );
        if started.elapsed() >= next_report {
            eprintln!(
                "WALL elapsed={:.1}s state={:?} written={} ack={}",
                started.elapsed().as_secs_f64(),
                status.state,
                status.progress.fully_written_lines,
                status.progress.acknowledged_lines
            );
            next_report += Duration::from_secs(60);
        }
        if status.state == RuntimeState::Complete {
            break;
        }
        if started.elapsed().as_secs() >= next_pause && status.state == RuntimeState::Running {
            *pause_trigger.lock().unwrap() = Fault::ControllerHold;
            wait_state(&mut runtime, RuntimeState::Holding);
            thread::sleep(Duration::from_millis(250));
            *pause_trigger.lock().unwrap() = Fault::Healthy;
            runtime.resume().unwrap();
            resumed += 1;
            eprintln!(
                "WALL RESUME count={resumed} elapsed={:.1}s",
                started.elapsed().as_secs_f64()
            );
            next_pause = started.elapsed().as_secs() + pause_period.unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_secs(seconds + 600),
            "endurance deadline exceeded"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(started.elapsed() >= Duration::from_secs(seconds.saturating_sub(1)));
    let captured = wire.lock().unwrap().clone();
    assert_eq!(
        captured.iter().filter(|&&byte| byte == b'~').count(),
        resumed
    );
    if pause_period.is_some() {
        assert!(resumed > 0);
    }
    let ordinary: Vec<u8> = captured
        .into_iter()
        .filter(|byte| !matches!(byte, b'?' | b'~'))
        .collect();
    let start = ordinary
        .windows(3)
        .position(|bytes| bytes == b"G1 ")
        .unwrap();
    assert_eq!(
        &ordinary[start..],
        program.as_bytes(),
        "ordinary program differs from reviewed source"
    );
    runtime.disconnect().unwrap();
    drop(runtime);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !dropped.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    eprintln!(
        "WALL COMPLETE elapsed={:.1}s lines={lines}",
        started.elapsed().as_secs_f64()
    );
}

fn wait_state(runtime: &mut RuntimeHandle, expected: RuntimeState) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if runtime.poll().state == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected:?}, got {:?}",
            runtime.status()
        );
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn hold_resume_stop_and_owner_close_remain_actionable_during_delivery_gap() {
    for action in 0..3 {
        let mut transport = link(false);
        transport.controller.motion_delay = Duration::from_secs(1);
        let blocked = transport.blocked.clone();
        let wire = transport.wire.clone();
        let dropped = transport.dropped.clone();
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        wait_ready(&mut runtime);
        let program = b"G1 X10 F100 S0\nG1 X0 F100 S0\n";
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while runtime.poll().progress.acknowledged_lines < 2 {
            assert!(Instant::now() < deadline, "{:?}", runtime.status());
            thread::sleep(Duration::from_millis(2));
        }
        blocked.store(true, Ordering::Release);
        let before = Instant::now();
        match action {
            0 => runtime.hold().unwrap(),
            1 => {
                runtime.stop().unwrap();
                runtime.stop().unwrap();
            }
            _ => {
                drop(runtime);
                while !dropped.load(Ordering::Acquire) {
                    assert!(
                        before.elapsed() < Duration::from_secs(1),
                        "owner close retained transport"
                    );
                    thread::sleep(Duration::from_millis(2));
                }
                continue;
            }
        }
        assert!(
            before.elapsed() < Duration::from_millis(100),
            "command admission blocked"
        );
        thread::sleep(Duration::from_millis(250));
        blocked.store(false, Ordering::Release);
        if action == 0 {
            wait_state(&mut runtime, RuntimeState::Holding);
            runtime.resume().unwrap();
            wait_state(&mut runtime, RuntimeState::Complete);
        } else {
            wait_state(&mut runtime, RuntimeState::Ready);
            assert!(runtime.status().plan_id.is_none());
        }
        let captured = wire.lock().unwrap().clone();
        assert_eq!(captured.windows(3).filter(|w| *w == b"G1 ").count(), 2);
        assert_eq!(
            captured.iter().filter(|&&b| b == 0x18).count(),
            usize::from(action == 1)
        );
        assert_eq!(
            captured.iter().filter(|&&b| b == b'~').count(),
            usize::from(action == 0)
        );
        runtime.disconnect().unwrap();
    }
}

#[test]
fn external_controller_pause_and_explicit_resume_preserve_worker_program() {
    let mut transport = link(false);
    transport.controller.motion_delay = Duration::from_millis(500);
    let trigger = transport.fault.clone();
    let wire = transport.wire.clone();
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    wait_ready(&mut runtime);
    let program = b"G1 X10 F100 S0\nG1 X0 F100 S0\nG1 X10 F100 S0\nG1 X0 F100 S0\n";
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.poll().progress.acknowledged_lines == 0 {
        assert!(Instant::now() < deadline, "{:?}", runtime.status());
        thread::sleep(Duration::from_millis(2));
    }
    *trigger.lock().unwrap() = Fault::ControllerHold;
    wait_state(&mut runtime, RuntimeState::Holding);
    *trigger.lock().unwrap() = Fault::Healthy;
    runtime.resume().unwrap();
    wait_state(&mut runtime, RuntimeState::Complete);
    let captured = wire.lock().unwrap().clone();
    assert_eq!(captured.iter().filter(|&&byte| byte == b'~').count(), 1);
    assert!(!captured.contains(&0x18));
    let ordinary: Vec<u8> = captured
        .into_iter()
        .filter(|byte| !matches!(byte, b'?' | b'~'))
        .collect();
    let start = ordinary
        .windows(3)
        .position(|bytes| bytes == b"G1 ")
        .unwrap();
    assert_eq!(&ordinary[start..], program);
    runtime.disconnect().unwrap();
}

struct FragmentedObservation {
    controller: VirtualController,
    invalid_count: bool,
}
impl MachineTransport for FragmentedObservation {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = self.controller.write(bytes)?;
        if bytes == b"$$\n" {
            // Additional vendor settings are valid observation input. A verbose
            // reply must not consume a polling sleep for every available byte.
            let extra = (1000..1200)
                .map(|setting| format!("${setting}=0\r\n"))
                .collect::<String>();
            self.controller.reads.push_front(extra.into_bytes());
        }
        Ok(count)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.invalid_count {
            Ok(TransportPoll::Read(bytes.len() + 1))
        } else {
            self.controller.read(&mut bytes[..1])
        }
    }
}

#[test]
fn ordinary_and_powered_observers_drain_verbose_one_byte_fragments() {
    for powered in [false, true] {
        let mut transport = FragmentedObservation {
            controller: VirtualController::new(),
            invalid_count: false,
        };
        let (_tx, commands) = mpsc::channel();
        let controls = WorkerControls::default();
        let clock = Instant::now();
        let result = if powered {
            drive_powered_observation(
                PoweredObservationSession::initial(),
                &mut transport,
                &commands,
                1,
                &clock,
                &controls,
                PoweredObservationPurpose::Execution,
            )
            .map(|_| ())
        } else {
            drive_observation(
                ObservationSession::initial(),
                &mut transport,
                &commands,
                1,
                &clock,
                &controls,
            )
            .map(|_| ())
        };
        if let Err(failure) = result {
            match failure {
                ObservationFailure::Blocker(blocker) => panic!("powered={powered}: {blocker:?}"),
                ObservationFailure::Cancelled(reason) => panic!("powered={powered}: {reason}"),
            }
        }
        assert!(clock.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn ordinary_and_powered_observers_reject_invalid_transport_counts_without_panicking() {
    for powered in [false, true] {
        let mut transport = FragmentedObservation {
            controller: VirtualController::new(),
            invalid_count: true,
        };
        let (_tx, commands) = mpsc::channel();
        let controls = WorkerControls::default();
        let clock = Instant::now();
        let result = if powered {
            drive_powered_observation(
                PoweredObservationSession::initial(),
                &mut transport,
                &commands,
                1,
                &clock,
                &controls,
                PoweredObservationPurpose::Execution,
            )
            .map(|_| ())
        } else {
            drive_observation(
                ObservationSession::initial(),
                &mut transport,
                &commands,
                1,
                &clock,
                &controls,
            )
            .map(|_| ())
        };
        assert!(
            matches!(result, Err(ObservationFailure::Blocker(ReadinessBlocker::MalformedResponse { detail, .. })) if detail == "Transport returned an invalid read count")
        );
    }
}

#[test]
fn endurance_faults_during_send_hold_and_final_confirmation_never_complete_or_replay() {
    let wait = |runtime: &mut RuntimeHandle, predicate: &dyn Fn(&RuntimeStatus) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let started = Instant::now();
            let status = runtime.poll();
            assert!(
                started.elapsed() < Duration::from_millis(100),
                "poll blocked"
            );
            if predicate(status) {
                break;
            }
            assert!(Instant::now() < deadline, "{status:?}");
            thread::sleep(Duration::from_millis(2));
        }
    };
    for phase in ["sending", "holding", "final-confirmation"] {
        for fault in [Fault::ReadError, Fault::Lost] {
            let mut transport = link(false);
            transport.controller.motion_delay = Duration::from_millis(500);
            let trigger = transport.fault.clone();
            let dropped = transport.dropped.clone();
            let wire = transport.wire.clone();
            let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
            wait_ready(&mut runtime);
            let lines = if phase == "final-confirmation" {
                8
            } else {
                1000
            };
            let program = (0..lines)
                .map(|i| format!("G1 X{} F3000 S0\n", i % 2 * 10))
                .collect::<String>();
            runtime
                .start(
                    ExecutionSnapshot::from_bytes(Arc::new(program.clone().into_bytes())).unwrap(),
                )
                .unwrap();
            wait(&mut runtime, &|s| {
                s.state == RuntimeState::Running && s.progress.acknowledged_lines > 0
            });
            if phase == "holding" {
                runtime.hold().unwrap();
                wait(&mut runtime, &|s| s.state == RuntimeState::Holding);
            } else if phase == "final-confirmation" {
                wait(&mut runtime, &|s| {
                    s.state == RuntimeState::Running && s.progress.acknowledged_lines == lines
                });
                // All ACKs are present, but the virtual motion queue is still active.
                assert_ne!(runtime.status().state, RuntimeState::Complete);
            } else {
                assert!(runtime.status().progress.acknowledged_lines < lines);
            }
            *trigger.lock().unwrap() = fault;
            wait(&mut runtime, &|s| {
                s.state == RuntimeState::Uncertain && s.interruption.is_some()
            });
            assert!(runtime.status().coordinates.is_none());
            let cause = runtime
                .status()
                .interruption
                .as_ref()
                .unwrap()
                .cause
                .clone();
            if matches!(fault, Fault::ReadError) {
                assert!(cause.contains("Injected endpoint read failure"), "{cause}");
            }
            let _ = runtime.resume();
            wait(&mut runtime, &|_| dropped.load(Ordering::Acquire));
            assert_eq!(runtime.status().interruption.as_ref().unwrap().cause, cause);
            let captured = wire.lock().unwrap().clone();
            let ordinary: Vec<u8> = captured
                .iter()
                .copied()
                .filter(|b| !matches!(b, b'?' | b'!' | b'~' | 0x18))
                .collect();
            let offset = ordinary.windows(3).position(|b| b == b"G1 ").unwrap();
            assert!(
                program.as_bytes().starts_with(&ordinary[offset..]),
                "{phase}: replay/corruption"
            );
            assert!(!captured.contains(&b'~'));
            assert!(captured.iter().filter(|&&b| b == 0x18).count() <= 1);
            drop(runtime);
            let fresh_link = link(false);
            let fresh_wire = fresh_link.wire.clone();
            let mut fresh = RuntimeHandle::connect(profile(), fresh_link).unwrap();
            wait_ready(&mut fresh);
            assert_eq!(fresh.status().progress.fully_written_lines, 0);
            assert!(!fresh_wire.lock().unwrap().windows(3).any(|b| b == b"G1 "));
            assert_eq!(*wire.lock().unwrap(), captured);
            fresh.disconnect().unwrap();
            eprintln!(
                "ENDURANCE phase={phase} fault={} no-replay=true cause={cause}",
                if matches!(fault, Fault::ReadError) {
                    "read-error"
                } else {
                    "disconnect"
                }
            );
        }
    }
}
