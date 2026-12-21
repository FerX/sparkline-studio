//! Releasable driver-call fixtures. No physical device or indefinite test worker.
use super::*;
use std::sync::{Condvar, Mutex};

#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}
impl Gate {
    fn pause(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        // The test's RAII cleanup releases this gate even on assertion failure.
        // The external ceiling also prevents a broken fixture stranding a worker.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !state.1 && Instant::now() < deadline {
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap()
                .0;
        }
    }
    fn wait_entered(&self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.state.lock().unwrap().0 {
            assert!(
                Instant::now() < deadline,
                "fixture did not enter driver call"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

struct ReadFixture {
    controller: VirtualController,
    gate: Arc<Gate>,
    paused: bool,
    dropped: Arc<AtomicBool>,
}
impl MachineTransport for ReadFixture {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.controller.write(bytes)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if !self.paused {
            self.paused = true;
            self.gate.pause();
        }
        self.controller.read(bytes)
    }
}
impl Drop for ReadFixture {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

struct Cleanup {
    gate: Arc<Gate>,
    dropped: Arc<AtomicBool>,
    runtime: Option<RuntimeHandle>,
    watch: communication::Watch,
    extra_gate: Option<Arc<Gate>>,
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        self.gate.release();
        if let Some(gate) = &self.extra_gate {
            gate.release();
        }
        drop(self.runtime.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        while (self.watch.worker_alive() != Some(false) || !self.dropped.load(Ordering::Acquire))
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(2));
        }
        if !thread::panicking() {
            assert!(
                self.dropped.load(Ordering::Acquire),
                "fixture transport leaked"
            );
        }
        // Never join before bounded fixture release and observed worker exit.
        if self.watch.worker_alive() == Some(false) {
            self.watch.join_fixture_worker();
        }
    }
}

fn profile() -> MachineProfile {
    MachineProfile {
        id: "communication-fixture".into(),
        name: "Communication fixture".into(),
        serial_port: "virtual://communication-fixture".into(),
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

#[test]
fn a_verified_recovery_ends_the_previous_watchdog_cause_context() {
    let watch = communication::Watch::default();
    watch.retain_cause("previous, resolved interruption");
    watch.finish_recovery();
    watch.begin(communication::Operation::Read, None).unwrap();
    watch.expire_active();
    let report = watch.stall_report().unwrap();
    assert!(!report.message.contains("previous, resolved interruption"));
    watch.retain_cause("cause of the new read failure");
    watch.finish_recovery();
    assert!(watch
        .stall_report()
        .unwrap()
        .message
        .contains("cause of the new read failure"));
}

fn blocked_read() -> Cleanup {
    let gate = Arc::new(Gate::default());
    let dropped = Arc::new(AtomicBool::new(false));
    let runtime = RuntimeHandle::connect(
        profile(),
        ReadFixture {
            controller: VirtualController::new(),
            gate: gate.clone(),
            dropped: dropped.clone(),
            paused: false,
        },
    )
    .unwrap();
    let cleanup = Cleanup {
        gate,
        dropped,
        watch: runtime.controls.communication.clone(),
        runtime: Some(runtime),
        extra_gate: None,
    };
    cleanup.gate.wait_entered();
    cleanup
}

#[test]
fn communication_blocked_read_is_visible_without_waiting_for_driver_return() {
    let mut fixture = blocked_read();
    thread::sleep(Duration::from_millis(3_100));
    let before = Instant::now();
    let status = fixture.runtime.as_mut().unwrap().poll().clone();
    let poll_time = before.elapsed();
    assert!(!fixture.dropped.load(Ordering::Acquire));
    drop(fixture);
    assert!(poll_time < Duration::from_millis(100), "{poll_time:?}");
    assert_eq!(status.state, RuntimeState::Uncertain, "{}", status.message);
    assert!(status
        .message
        .starts_with("Machine communication call stalled: read"));
}

#[test]
fn communication_late_return_is_latched_even_without_ui_polling() {
    let mut fixture = blocked_read();
    thread::sleep(Duration::from_millis(3_100));
    fixture.gate.release();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !fixture.dropped.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "late fixture did not finish");
        thread::sleep(Duration::from_millis(2));
    }
    let status = fixture.runtime.as_mut().unwrap().poll().clone();
    drop(fixture);
    assert_eq!(status.state, RuntimeState::Uncertain);
    assert!(
        status
            .message
            .starts_with("Machine communication call stalled: read"),
        "{}",
        status.message
    );
}

#[derive(Clone, Copy)]
enum ResetResult {
    Accepted,
    Zero,
    Error,
    Late,
}
struct ControlledFixture {
    controller: VirtualController,
    gate: Arc<Gate>,
    trigger: Arc<AtomicU64>,
    wire: Arc<Mutex<Vec<u8>>>,
    dropped: Arc<AtomicBool>,
    reset_attempts: Arc<AtomicU64>,
    reset_result: ResetResult,
    drop_gate: Option<Arc<Gate>>,
    home_seen: bool,
}
impl MachineTransport for ControlledFixture {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if bytes == b"$I\n"
            && self
                .trigger
                .compare_exchange(10, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.gate.pause();
        }
        if bytes == [0x18] {
            self.reset_attempts.fetch_add(1, Ordering::AcqRel);
            match self.reset_result {
                ResetResult::Zero => return Ok(0),
                ResetResult::Error => return Err("injected abort error".into()),
                ResetResult::Late => self.gate.pause(),
                ResetResult::Accepted => {}
            }
        }
        if bytes.starts_with(b"$H") {
            let trigger = self.trigger.load(Ordering::Acquire);
            if matches!(trigger, 3 | 4)
                && self
                    .trigger
                    .compare_exchange(trigger, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                self.gate.pause();
                let count = if trigger == 3 {
                    0
                } else {
                    self.controller.write(&bytes[..1])?
                };
                self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
                return Ok(count);
            }
        }
        if bytes.starts_with(b"$J=")
            && self
                .trigger
                .compare_exchange(5, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.gate.pause();
            let count = self.controller.write(&bytes[..2])?;
            self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
            return Ok(count);
        }
        if bytes == b"?"
            && self.home_seen
            && self
                .trigger
                .compare_exchange(7, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.gate.pause();
            return Err("injected Home status write error".into());
        }
        let count = if bytes.starts_with(b"G1 ")
            && self
                .trigger
                .compare_exchange(2, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.gate.pause();
            self.controller.write(&bytes[..2])?
        } else {
            self.controller.write(bytes)?
        };
        self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
        self.home_seen |= self.controller.home.is_some();
        Ok(count)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.home_seen
            && self.controller.home.is_some()
            && self
                .trigger
                .compare_exchange(6, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.gate.pause();
        }
        if self
            .trigger
            .compare_exchange(8, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Err("injected earlier read error à".into());
        }
        if self
            .trigger
            .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.gate.pause();
        }
        if self
            .trigger
            .compare_exchange(9, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.gate.pause();
            return Ok(TransportPoll::Disconnected);
        }
        self.controller.read(bytes)
    }
}
impl Drop for ControlledFixture {
    fn drop(&mut self) {
        if let Some(gate) = &self.drop_gate {
            gate.pause();
        }
        self.dropped.store(true, Ordering::Release);
    }
}

struct ActorFixture {
    cleanup: Cleanup,
    trigger: Arc<AtomicU64>,
    wire: Arc<Mutex<Vec<u8>>>,
    reset_attempts: Arc<AtomicU64>,
}
fn actor_fixture(
    reset_result: ResetResult,
    port: Option<String>,
    drop_gate: Option<Arc<Gate>>,
) -> ActorFixture {
    actor_with_profile(reset_result, port, drop_gate, profile())
}
fn actor_with_profile(
    reset_result: ResetResult,
    port: Option<String>,
    drop_gate: Option<Arc<Gate>>,
    mut target: MachineProfile,
) -> ActorFixture {
    let gate = Arc::new(Gate::default());
    let dropped = Arc::new(AtomicBool::new(false));
    let trigger = Arc::new(AtomicU64::new(0));
    let wire = Arc::new(Mutex::new(Vec::new()));
    let reset_attempts = Arc::new(AtomicU64::new(0));
    let mut controller = VirtualController::new();
    controller.motion_delay = Duration::from_secs(60);
    let transport = ControlledFixture {
        controller,
        gate: gate.clone(),
        trigger: trigger.clone(),
        wire: wire.clone(),
        dropped: dropped.clone(),
        reset_attempts: reset_attempts.clone(),
        reset_result,
        drop_gate: drop_gate.clone(),
        home_seen: false,
    };
    let runtime = if let Some(port) = port {
        target.serial_port = port;
        let lease = communication::SerialLease::acquire(&target.serial_port).unwrap();
        RuntimeHandle::connect_owned_factory(target, move || Ok(transport), None, Some(lease), None)
    } else {
        RuntimeHandle::connect(target, transport)
    }
    .unwrap();
    let mut fixture = ActorFixture {
        cleanup: Cleanup {
            gate,
            dropped,
            watch: runtime.controls.communication.clone(),
            runtime: Some(runtime),
            extra_gate: drop_gate,
        },
        trigger,
        wire,
        reset_attempts,
    };
    wait_state(fixture.cleanup.runtime.as_mut().unwrap(), |s| {
        s.state == RuntimeState::Ready && s.coordinates.is_some()
    });
    fixture
}
fn wait_state(
    runtime: &mut RuntimeHandle,
    predicate: impl Fn(&RuntimeStatus) -> bool,
) -> RuntimeStatus {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let status = runtime.poll().clone();
        if predicate(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(2));
    }
}
fn wait_exited(watch: &communication::Watch) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while watch.worker_alive() != Some(false) {
        assert!(
            Instant::now() < deadline,
            "worker did not release fixture transport"
        );
        thread::sleep(Duration::from_millis(2));
    }
}
fn job() -> ExecutionSnapshot {
    ExecutionSnapshot::from_bytes(Arc::new(b"G1 X50 F1000 S0\nG1 X60 F1000 S0\n".to_vec())).unwrap()
}

#[test]
fn communication_first_late_positive_write_keeps_accounting_and_existing_abort_once() {
    for reset in [ResetResult::Accepted, ResetResult::Zero, ResetResult::Error] {
        let mut fixture = actor_fixture(reset, None, None);
        fixture.trigger.store(2, Ordering::Release);
        let runtime = fixture.cleanup.runtime.as_mut().unwrap();
        runtime.start(job()).unwrap();
        fixture.cleanup.gate.wait_entered();
        let before = fixture.wire.lock().unwrap().len();
        runtime.stop().unwrap(); // queued before the operation exceeded its budget
        runtime
            .tx
            .try_send(Command::Start {
                snapshot: job(),
                admission: None,
            })
            .unwrap();
        runtime.controls.communication.expire_active();
        assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
        assert!(runtime.stop().is_err());
        assert!(runtime.start(job()).is_err());
        assert!(runtime.query("?").is_err());
        assert!(runtime.origin_admission(&profile()).is_err());
        fixture.cleanup.gate.release();
        wait_exited(&fixture.cleanup.watch);
        let status = fixture.cleanup.runtime.as_mut().unwrap().poll().clone();
        let written = fixture.wire.lock().unwrap()[before..].to_vec();
        assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 1);
        assert_eq!(
            written,
            if matches!(reset, ResetResult::Accepted) {
                b"G1\x18".as_slice()
            } else {
                b"G1".as_slice()
            }
        );
        assert_eq!(status.state, RuntimeState::Uncertain);
        assert!(
            status.message.contains("write accepted 2 of"),
            "{}",
            status.message
        );
        assert!(status.coordinates.is_none() && status.home_admission.is_none());
        assert_eq!(
            status.fault_recovery,
            Some(FaultRecovery::Unavailable(
                if matches!(reset, ResetResult::Accepted) {
                    FaultRecoveryBlocker::PositionUnproven
                } else {
                    FaultRecoveryBlocker::ResetUnconfirmed
                }
            ))
        );
    }
}

#[test]
fn communication_late_reset_consumes_abort_allowance_without_second_attempt() {
    let mut fixture = actor_fixture(ResetResult::Late, None, None);
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    runtime.start(job()).unwrap();
    wait_state(runtime, |s| {
        s.state == RuntimeState::Running && s.progress.acknowledged_lines > 0
    });
    runtime.stop().unwrap();
    fixture.cleanup.gate.wait_entered();
    runtime.controls.communication.expire_active();
    assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
    fixture.cleanup.gate.release();
    wait_exited(&fixture.cleanup.watch);
    let status = fixture.cleanup.runtime.as_mut().unwrap().poll().clone();
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 1);
    assert!(status
        .message
        .starts_with("Machine communication call stalled: write"));
    assert_eq!(status.state, RuntimeState::Uncertain);
}

#[test]
fn communication_idle_late_read_invalidates_old_ready_and_has_no_reset() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    fixture.trigger.store(1, Ordering::Release);
    fixture.cleanup.gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    runtime.controls.communication.expire_active();
    // Admissions must reject even before the UI's next poll applies Uncertain.
    assert!(runtime.start(job()).is_err());
    assert!(runtime
        .fresh_work_position(Duration::from_secs(2))
        .is_none());
    assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
    fixture.cleanup.gate.release();
    wait_exited(&fixture.cleanup.watch);
    assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 0);
}

#[test]
fn ctrl824_saved_simulator_profile_needs_neither_a_serial_lease_nor_a_bed_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::machine::MachinePreferencesStore::new(dir.path().join("machines.json"));
    let mut target = profile();
    target.serial_port = MachineProfile::SIMULATOR_PORT.into();
    target.version_prefix = "auto".into();
    let _owned = communication::SerialLease::acquire(&target.serial_port).unwrap();
    let journal = WireJournal::default();
    let mut runtime = RuntimeHandle::connect_profile(target, None, &journal, &store).unwrap();
    wait_state(&mut runtime, |s| {
        s.state == RuntimeState::Ready && s.coordinates.is_some()
    });
    runtime.disconnect().unwrap();
    let raw = serde_json::to_value(journal.snapshot().unwrap()).unwrap();
    assert_eq!(raw["records"][0]["transport"], "virtual");
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn ctrl824_an_unrecognized_uri_never_acquires_a_serial_lease() {
    for port in [
        "other://example",
        "virtual://grbl-extra",
        "tcp://example.invalid:123",
    ] {
        let mut target = profile();
        target.serial_port = port.into();
        // Even a regression cannot reach the OS through this path.
        let _owned = communication::SerialLease::acquire(port).unwrap();
        let journal = WireJournal::default();
        let cause = RuntimeHandle::connect_profile(
            target,
            None,
            &journal,
            &crate::machine::MachinePreferencesStore::new(std::env::temp_dir().join("unused.json")),
        )
        .err()
        .expect("invalid destination");
        assert_eq!(cause.text, "Machine serial port is invalid");
        assert!(journal.snapshot().is_none());
    }
}

#[test]
fn communication_open_stall_keeps_serial_lease_after_handle_drop_and_rejects_late_factory() {
    let gate = Arc::new(Gate::default());
    let dropped = Arc::new(AtomicBool::new(false));
    let mut target = profile();
    target.serial_port = "/synthetic/communication-open-fixture".into();
    let lease = communication::SerialLease::acquire(&target.serial_port).unwrap();
    let (factory_gate, transport_gate, transport_dropped) =
        (gate.clone(), gate.clone(), dropped.clone());
    let runtime = RuntimeHandle::connect_owned_factory(
        target.clone(),
        move || {
            factory_gate.pause();
            Ok(ReadFixture {
                controller: VirtualController::new(),
                gate: transport_gate,
                paused: true,
                dropped: transport_dropped,
            })
        },
        None,
        Some(lease),
        None,
    )
    .unwrap();
    let mut fixture = Cleanup {
        gate,
        dropped,
        watch: runtime.controls.communication.clone(),
        runtime: Some(runtime),
        extra_gate: None,
    };
    fixture.gate.wait_entered();
    fixture.watch.expire_active();
    assert_eq!(
        fixture.runtime.as_mut().unwrap().poll().state,
        RuntimeState::Uncertain
    );
    let before = Instant::now();
    drop(fixture.runtime.take());
    assert!(before.elapsed() < Duration::from_millis(100));
    let refusal = RuntimeHandle::connect_profile(
        target.clone(),
        None,
        &WireJournal::default(),
        &crate::machine::MachinePreferencesStore::new(std::env::temp_dir().join("unused.json")),
    )
    .err()
    .expect("owned path must be refused before OS open");
    assert!(refusal.text.contains("still owned"), "{refusal}");
    assert_eq!(
        refusal.communication_issue,
        Some(crate::machine::CommunicationIssue::PortOwned)
    );
    fixture.gate.release();
    wait_exited(&fixture.watch);
    assert!(communication::SerialLease::acquire(&target.serial_port).is_ok());
}

#[test]
fn communication_blocked_drop_does_not_release_owner_when_status_channel_closes() {
    let close_gate = Arc::new(Gate::default());
    let port = "/synthetic/communication-drop-fixture".to_owned();
    let mut fixture = actor_fixture(
        ResetResult::Accepted,
        Some(port.clone()),
        Some(close_gate.clone()),
    );
    let old_epoch = fixture
        .cleanup
        .runtime
        .as_mut()
        .unwrap()
        .poll()
        .observation
        .as_ref()
        .unwrap()
        .connection_epoch;
    fixture
        .cleanup
        .runtime
        .as_ref()
        .unwrap()
        .disconnect()
        .unwrap();
    close_gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    assert!(runtime.rx.is_closed());
    assert!(
        runtime.connection_alive(),
        "closed publication is not released port"
    );
    runtime.controls.communication.expire_active();
    let failed = runtime.poll().clone();
    assert!(failed
        .message
        .starts_with("Machine communication call stalled: close"));
    assert!(failed.message.contains("still owns the port"));
    let pending = fixture.cleanup.watch.stall_report().unwrap();
    assert!(!pending.port_released);
    assert_eq!(pending.message, failed.message);
    drop(fixture.cleanup.runtime.take());
    assert!(communication::SerialLease::acquire(&port).is_err());
    close_gate.release();
    wait_exited(&fixture.cleanup.watch);
    assert!(communication::SerialLease::acquire(&port).is_ok());
    let released = fixture.cleanup.watch.stall_report().unwrap();
    assert!(released.port_released);
    assert!(released.message.contains("worker exited"));
    let mut fresh = RuntimeHandle::connect_virtual(profile()).unwrap();
    let fresh_status = wait_state(&mut fresh, |s| s.state == RuntimeState::Ready);
    assert_ne!(
        fresh_status.observation.unwrap().connection_epoch,
        old_epoch
    );
    assert!(fresh_status.plan_id.is_none());
    fresh.disconnect().unwrap();
    wait_exited(&fresh.controls.communication);
    fresh.controls.communication.join_fixture_worker();
}

#[test]
fn requested_disconnect_waits_for_transport_drop_without_a_watchdog_failure() {
    let close_gate = Arc::new(Gate::default());
    let port = "/synthetic/communication-requested-close-fixture".to_owned();
    let mut fixture = actor_fixture(
        ResetResult::Accepted,
        Some(port.clone()),
        Some(close_gate.clone()),
    );
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    runtime.disconnect().unwrap();
    close_gate.wait_entered();
    let closing = runtime.poll();
    assert_eq!(closing.state, RuntimeState::Disconnected);
    assert_eq!(
        closing.message,
        "Waiting for communication worker to release port…"
    );
    assert!(runtime.connection_alive());
    assert!(communication::SerialLease::acquire(&port).is_err());

    close_gate.release();
    wait_exited(&fixture.cleanup.watch);
    let closed = runtime.poll();
    assert_eq!(closed.state, RuntimeState::Disconnected);
    assert_eq!(closed.message, "Disconnected");
    assert!(!runtime.connection_alive());
    assert!(!runtime.communication_stalled());
    assert!(communication::SerialLease::acquire(&port).is_ok());
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 0);
}

#[test]
fn pending_disconnect_does_not_replace_a_loss_returned_by_an_in_flight_read() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    fixture.trigger.store(9, Ordering::Release);
    fixture.cleanup.gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    let written = fixture.wire.lock().unwrap().len();
    runtime.disconnect().unwrap();
    assert_eq!(runtime.poll().state, RuntimeState::Stopping);
    fixture.cleanup.gate.release();
    wait_exited(&fixture.cleanup.watch);

    let lost = runtime.poll();
    assert_eq!(lost.state, RuntimeState::Disconnected);
    assert_eq!(lost.message, "Controller connection lost");
    assert!(!runtime.connection_alive());
    assert!(!runtime.communication_stalled());
    assert_eq!(fixture.wire.lock().unwrap().len(), written);
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 0);
}

#[test]
fn disconnect_consumed_by_home_recheck_ends_the_connection_before_motion() {
    let mut target = profile();
    target.homing = crate::machine::HomingAssumption::ControllerConfigured;
    target.coordinate_mode = crate::machine::CoordinateMode::DeclaredBounds;
    let mut fixture = actor_with_profile(ResetResult::Accepted, None, None, target);
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    let admission = wait_state(runtime, |status| status.home_admission.is_some())
        .home_admission
        .unwrap();
    fixture.trigger.store(10, Ordering::Release);
    runtime.home(admission).unwrap();
    fixture.cleanup.gate.wait_entered();
    let written = fixture.wire.lock().unwrap().len();
    runtime.disconnect().unwrap();
    fixture.cleanup.gate.release();
    wait_exited(&fixture.cleanup.watch);

    let status = runtime.poll();
    assert_eq!(status.state, RuntimeState::Disconnected);
    assert_eq!(status.message, "Disconnected");
    assert_eq!(&fixture.wire.lock().unwrap()[written..], b"$I\n");
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 0);
}

#[test]
fn disconnect_consumed_by_origin_recheck_ends_the_connection_before_coordinate_write() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    let admission = runtime.origin_admission(&profile()).unwrap();
    fixture.trigger.store(10, Ordering::Release);
    runtime.change_origin(OriginAction::Set, admission).unwrap();
    fixture.cleanup.gate.wait_entered();
    let written = fixture.wire.lock().unwrap().len();
    runtime.disconnect().unwrap();
    fixture.cleanup.gate.release();
    wait_exited(&fixture.cleanup.watch);

    let status = runtime.poll();
    assert_eq!(status.state, RuntimeState::Disconnected);
    assert_eq!(status.message, "Disconnected");
    assert_eq!(&fixture.wire.lock().unwrap()[written..], b"$I\n");
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 0);
}

#[test]
fn close_stall_retains_a_connection_loss_already_observed_by_the_ui() {
    let close_gate = Arc::new(Gate::default());
    let mut fixture = actor_fixture(ResetResult::Accepted, None, Some(close_gate.clone()));
    fixture.trigger.store(9, Ordering::Release);
    fixture.cleanup.gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    runtime.disconnect().unwrap();
    fixture.cleanup.gate.release();
    close_gate.wait_entered();
    assert_eq!(runtime.poll().message, "Controller connection lost");
    assert!(!runtime.disconnected_by_request());

    fixture.cleanup.watch.expire_active();
    let failed = runtime.poll();
    assert_eq!(failed.state, RuntimeState::Uncertain);
    assert!(failed
        .message
        .contains("earlier cause: Controller connection lost"));
    assert_eq!(
        runtime.communication_notice(),
        Some(CommunicationNotice::Stalled {
            port_released: false
        })
    );
    close_gate.release();
    wait_exited(&fixture.cleanup.watch);
    runtime.poll();
    assert_eq!(
        runtime.communication_notice(),
        Some(CommunicationNotice::Stalled {
            port_released: true
        })
    );
}

#[test]
fn communication_short_io_and_no_data_do_not_use_protocol_silence_as_driver_stall() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    fixture.trigger.store(1, Ordering::Release);
    fixture.cleanup.gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    thread::sleep(Duration::from_millis(2_800));
    assert!(!runtime.communication_stalled());
    assert_eq!(runtime.poll().state, RuntimeState::Ready);
    fixture.cleanup.gate.release();
    thread::sleep(Duration::from_millis(20));
    assert!(!runtime.communication_stalled());
}

#[test]
fn communication_home_zero_and_accepted_late_prefix_keep_existing_abort_eligibility() {
    for trigger in [3, 4] {
        let mut target = profile();
        target.homing = crate::machine::HomingAssumption::ControllerConfigured;
        target.coordinate_mode = crate::machine::CoordinateMode::DeclaredBounds;
        let mut fixture = actor_with_profile(ResetResult::Accepted, None, None, target);
        let runtime = fixture.cleanup.runtime.as_mut().unwrap();
        let admission = wait_state(runtime, |s| s.home_admission.is_some())
            .home_admission
            .unwrap();
        fixture.trigger.store(trigger, Ordering::Release);
        runtime.home(admission).unwrap();
        fixture.cleanup.gate.wait_entered();
        let before = fixture.wire.lock().unwrap().len();
        runtime.controls.communication.expire_active();
        assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
        assert!(runtime.stop_home().is_err());
        fixture.cleanup.gate.release();
        wait_exited(&fixture.cleanup.watch);
        let wire = fixture.wire.lock().unwrap()[before..].to_vec();
        assert_eq!(
            wire,
            if trigger == 3 {
                b"".as_slice()
            } else {
                b"$\x18".as_slice()
            }
        );
        assert_eq!(
            fixture.reset_attempts.load(Ordering::Acquire),
            u64::from(trigger == 4)
        );
        assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
    }
}

#[test]
fn communication_only_typed_abort_permit_allows_one_reset_after_revocation() {
    struct Port(Arc<AtomicU64>);
    impl MachineTransport for Port {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            assert_eq!(bytes, [0x18]);
            self.0.fetch_add(1, Ordering::AcqRel);
            Ok(1)
        }
        fn read(&mut self, _: &mut [u8]) -> Result<TransportPoll, String> {
            panic!("no read admitted")
        }
    }
    let controls = WorkerControls::default();
    controls
        .communication
        .begin(communication::Operation::Read, None)
        .unwrap();
    controls.communication.expire_active();
    assert!(controls.require_communication().is_err());
    // The overdue call must have returned before any exceptional abort.
    assert!(controls
        .communication
        .finish(|| "read returned NoData".into())
        .is_err());
    let attempts = Arc::new(AtomicU64::new(0));
    let mut transport =
        communication::MonitoredTransport::new(Port(attempts.clone()), controls.clone(), false);
    assert!(
        transport.write(&[0x18]).is_err(),
        "matching byte alone is not authorization"
    );
    assert_eq!(attempts.load(Ordering::Acquire), 0);
    {
        let _permit = controls
            .communication
            .permit_abort(communication::AbortKind::Reset);
        assert_eq!(transport.write(&[0x18]), Ok(1));
        assert!(transport.write(&[0x18]).is_err());
        assert!(transport.write(b"?").is_err());
    }
    assert_eq!(attempts.load(Ordering::Acquire), 1);
}

#[test]
fn communication_call_budgets_are_separate_from_cpu_work_and_open_failure_releases_lease() {
    let controls = WorkerControls::default();
    assert!(controls.communication.failure().is_none()); // no active I/O has no call deadline
    controls
        .communication
        .begin(communication::Operation::Open, None)
        .unwrap();
    controls.communication.expire_active();
    // Completion enforces the10s budget without a poll-side observation.
    assert!(controls
        .communication
        .finish(|| "late open".into())
        .is_err());
    assert!(controls
        .communication
        .failure()
        .unwrap()
        .contains("open exceeded 10000 ms"));

    let mut target = profile();
    target.serial_port = "/synthetic/communication-open-error".into();
    let lease = communication::SerialLease::acquire(&target.serial_port).unwrap();
    let mut runtime = RuntimeHandle::connect_owned_factory(
        target.clone(),
        || Err::<VirtualController, _>("injected open error".into()),
        None,
        Some(lease),
        None,
    )
    .unwrap();
    let status = wait_state(&mut runtime, |s| s.state == RuntimeState::Error);
    wait_exited(&runtime.controls.communication);
    runtime.controls.communication.join_fixture_worker();
    assert!(status.message.contains("injected open error"));
    assert!(!runtime.communication_stalled());
    assert!(communication::SerialLease::acquire(&target.serial_port).is_ok());
}

#[test]
fn monitored_transport_keeps_watchdog_refusal_distinct_from_port_io_failure() {
    let controls = WorkerControls::default();
    let mut transport =
        communication::MonitoredTransport::new(VirtualController::new(), controls.clone(), false);
    controls
        .communication
        .begin(communication::Operation::Read, None)
        .unwrap();
    controls.communication.expire_active();
    let cause = transport.read_with_cause(&mut [0; 8]).unwrap_err();
    assert_eq!(
        cause.communication_issue,
        Some(crate::machine::CommunicationIssue::DriverStalled)
    );
    assert!(cause
        .text
        .starts_with("Machine communication call stalled: read"));
    let cause = transport.write_with_cause(b"?").unwrap_err();
    assert_eq!(
        cause.communication_issue,
        Some(crate::machine::CommunicationIssue::DriverStalled)
    );
}

#[test]
fn communication_silent_controller_expires_protocol_observation_without_driver_stall() {
    struct Silent(Arc<AtomicBool>);
    impl MachineTransport for Silent {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            assert_ne!(bytes, [0x18]);
            Ok(bytes.len())
        }
        fn read(&mut self, _: &mut [u8]) -> Result<TransportPoll, String> {
            Ok(TransportPoll::NoData)
        }
    }
    impl Drop for Silent {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let runtime = RuntimeHandle::connect(profile(), Silent(dropped.clone())).unwrap();
    let mut cleanup = Cleanup {
        gate: Arc::new(Gate::default()),
        dropped,
        watch: runtime.controls.communication.clone(),
        runtime: Some(runtime),
        extra_gate: None,
    };
    let runtime = cleanup.runtime.as_mut().unwrap();
    let status = wait_state(runtime, |s| s.state == RuntimeState::Error);
    assert!(!runtime.communication_stalled());
    assert!(
        status.message.contains("observation timed out"),
        "{}",
        status.message
    );
}

#[test]
fn communication_review_late_jog_prefix_keeps_typed_cancel_without_reset() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    fixture.trigger.store(5, Ordering::Release);
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    let snapshot =
        crate::machine::build_incremental_jog(&profile(), [0.; 2], [5., 0.], 1000.).unwrap();
    runtime.start_jog(&profile(), snapshot).unwrap();
    fixture.cleanup.gate.wait_entered();
    let before = fixture.wire.lock().unwrap().len();
    runtime.cancel_jog().unwrap();
    runtime.controls.communication.expire_active();
    assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
    fixture.cleanup.gate.release();
    wait_exited(&fixture.cleanup.watch);
    let bytes = fixture.wire.lock().unwrap()[before..].to_vec();
    assert_eq!(bytes, b"$J\x85");
    assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 0);
    assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
}

#[test]
fn communication_review_home_completion_late_read_and_status_error_honor_queued_stop() {
    let mut outcomes = Vec::new();
    for trigger in [6, 7] {
        let mut target = profile();
        target.homing = crate::machine::HomingAssumption::ControllerConfigured;
        target.coordinate_mode = crate::machine::CoordinateMode::DeclaredBounds;
        let mut fixture = actor_with_profile(ResetResult::Accepted, None, None, target);
        let runtime = fixture.cleanup.runtime.as_mut().unwrap();
        let admission = wait_state(runtime, |s| s.home_admission.is_some())
            .home_admission
            .unwrap();
        fixture.trigger.store(trigger, Ordering::Release);
        runtime.home(admission).unwrap();
        fixture.cleanup.gate.wait_entered();
        runtime.stop_home().unwrap();
        runtime.controls.communication.expire_active();
        assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
        fixture.cleanup.gate.release();
        wait_exited(&fixture.cleanup.watch);
        let status = runtime.poll().clone();
        outcomes.push((trigger, fixture.reset_attempts.load(Ordering::Acquire)));
        assert!(status
            .message
            .starts_with("Machine communication call stalled:"));
        if trigger == 7 {
            assert!(status.message.contains("injected Home status write error"));
        }
    }
    assert_eq!(outcomes, [(6, 1), (7, 1)]);
}

#[test]
fn communication_review_disconnect_blocks_new_admissions_before_call_becomes_overdue() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    fixture.trigger.store(1, Ordering::Release);
    fixture.cleanup.gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    runtime.disconnect().unwrap();
    assert!(
        runtime.query("?").is_err(),
        "accepted Disconnect must immediately revoke new admission"
    );
    assert!(runtime.start(job()).is_err());
    assert!(runtime.connection_alive());
    runtime.controls.communication.expire_active();
    assert_eq!(runtime.poll().state, RuntimeState::Uncertain);
}

#[test]
fn communication_review_later_close_stall_preserves_original_io_error() {
    let close_gate = Arc::new(Gate::default());
    let mut fixture = actor_fixture(ResetResult::Accepted, None, Some(close_gate.clone()));
    fixture.trigger.store(8, Ordering::Release);
    close_gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    runtime.controls.communication.expire_active();
    let status = runtime.poll().clone();
    assert!(status
        .message
        .starts_with("Machine communication call stalled: close"));
    assert!(
        status.message.contains("injected earlier read error à"),
        "{}",
        status.message
    );
}

#[test]
fn communication_disconnect_queue_full_reports_failure_without_pending_release_flag() {
    let mut fixture = actor_fixture(ResetResult::Accepted, None, None);
    fixture.trigger.store(1, Ordering::Release);
    fixture.cleanup.gate.wait_entered();
    let runtime = fixture.cleanup.runtime.as_mut().unwrap();
    for _ in 0..8 {
        runtime.tx.try_send(Command::RefreshStatus).unwrap();
    }
    assert!(runtime.disconnect().is_err());
    assert!(!runtime.disconnect_requested());
    assert!(!runtime.controls.cancel_start.load(Ordering::Acquire));
    assert_eq!(runtime.poll().state, RuntimeState::Ready);
    assert!(!runtime.communication_stalled());
}

#[test]
fn communication_active_home_disconnect_keeps_existing_abort_before_driver_timeout() {
    for reset in [ResetResult::Accepted, ResetResult::Zero, ResetResult::Error] {
        let mut target = profile();
        target.homing = crate::machine::HomingAssumption::ControllerConfigured;
        target.coordinate_mode = crate::machine::CoordinateMode::DeclaredBounds;
        let mut fixture = actor_with_profile(reset, None, None, target);
        let runtime = fixture.cleanup.runtime.as_mut().unwrap();
        let admission = wait_state(runtime, |s| s.home_admission.is_some())
            .home_admission
            .unwrap();
        fixture.trigger.store(6, Ordering::Release);
        runtime.home(admission).unwrap();
        fixture.cleanup.gate.wait_entered();
        runtime.disconnect().unwrap();
        assert!(!runtime.communication_stalled());
        fixture.cleanup.gate.release();
        wait_exited(&fixture.cleanup.watch);
        let status = runtime.poll().clone();
        assert_eq!(status.state, RuntimeState::Uncertain);
        assert!(
            status
                .message
                .starts_with("Connection interrupted during Home;"),
            "{}",
            status.message
        );
        assert_eq!(fixture.reset_attempts.load(Ordering::Acquire), 1);
        let accepted = fixture
            .wire
            .lock()
            .unwrap()
            .iter()
            .filter(|&&byte| byte == 0x18)
            .count();
        assert_eq!(
            accepted,
            usize::from(matches!(reset, ResetResult::Accepted))
        );
        if !matches!(reset, ResetResult::Accepted) {
            assert!(status.message.contains("not confirmed"));
        }
    }
}
