//! Observable connection phases over partial writes and fragmented virtual replies.
use super::*;
use std::sync::{atomic::AtomicUsize, Mutex};

struct GatedLink {
    inner: VirtualController,
    allowed: Arc<AtomicUsize>,
    group: usize,
    line: Vec<u8>,
    wire: Arc<Mutex<Vec<u8>>>,
}
impl MachineTransport for GatedLink {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let n = bytes.len().min(2);
        for &byte in &bytes[..n] {
            self.line.push(byte);
            if byte == b'\n' || byte == b'?' {
                self.group = match self.line.as_slice() {
                    b"$I\n" => 0,
                    b"$$\n" => 1,
                    _ => 2,
                };
                self.line.clear();
            }
        }
        self.wire.lock().unwrap().extend_from_slice(&bytes[..n]);
        self.inner.write(&bytes[..n])
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.allowed.load(Ordering::Acquire) <= self.group {
            return Ok(TransportPoll::NoData);
        }
        let n = bytes.len().min(3);
        self.inner.read(&mut bytes[..n])
    }
}
fn profile() -> MachineProfile {
    serde_json::from_str(r#"{"id":"phases555","name":"Virtual phases555","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap()
}
fn link(allowed: usize) -> (GatedLink, Arc<AtomicUsize>, Arc<Mutex<Vec<u8>>>) {
    let gate = Arc::new(AtomicUsize::new(allowed));
    let wire = Arc::new(Mutex::new(vec![]));
    (
        GatedLink {
            inner: VirtualController::new(),
            allowed: gate.clone(),
            group: 0,
            line: vec![],
            wire: wire.clone(),
        },
        gate,
        wire,
    )
}
fn wait(runtime: &mut RuntimeHandle, predicate: impl Fn(&RuntimeStatus) -> bool) {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let status = runtime.poll();
        if predicate(status) {
            return;
        }
        assert!(Instant::now() < until, "{status:?}");
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn phases555_real_worker_phases_never_admit_commands_and_disconnect_cancels() {
    for cancel in [false, true] {
        let (link, gate, wire) = link(0);
        let mut runtime = RuntimeHandle::connect(profile(), link).unwrap();
        assert_eq!(runtime.status().message, "Opening connection…");
        assert_eq!(
            runtime.status().activity,
            Some(RuntimeActivity::Connection(ConnectionPhase::Opening))
        );
        for (allowed, phase, message) in [
            (
                0,
                ConnectionPhase::Waiting,
                "Waiting for controller response…",
            ),
            (1, ConnectionPhase::Settings, "Reading controller settings…"),
            (2, ConnectionPhase::State, "Checking controller state…"),
        ] {
            gate.store(allowed, Ordering::Release);
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Observing
                    && s.activity == Some(RuntimeActivity::Connection(phase))
                    && s.message == message
            });
            assert!(runtime.query("$G").is_err());
            assert!(runtime.status().observation.is_none());
            assert!(runtime.status().coordinates.is_none());
            assert!(runtime.status().console_records.is_empty());
            assert!(runtime
                .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 S0\n".to_vec())).unwrap())
                .is_err());
        }
        if cancel {
            runtime.disconnect().unwrap();
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Disconnected && s.message == "Disconnected"
            });
            assert_eq!(runtime.status().message, "Disconnected");
            assert!(!wire.lock().unwrap().contains(&0x18));
        } else {
            gate.store(3, Ordering::Release);
            wait(&mut runtime, |s| s.state == RuntimeState::Ready);
            assert!(wire.lock().unwrap().starts_with(b"$I\n$$\n$G\n$#\n?"));
            assert!(runtime.status().observation.is_some());
            runtime.disconnect().unwrap();
        }
    }
}
#[test]
fn phases555_driver_sink_does_not_change_wire_or_recheck_semantics() {
    let mut baseline = None;
    for mode in 0..3 {
        let (mut link, _, wire) = link(3);
        let (_, commands) = mpsc::sync_channel(8);
        let seen = std::cell::RefCell::new(vec![]);
        let record = |kind| seen.borrow_mut().push(kind);
        let controls = WorkerControls::default();
        let purpose = match mode {
            0 => ObservationPurpose::Initial(&record),
            1 => ObservationPurpose::Recheck,
            _ => ObservationPurpose::StopRecovery,
        };
        let result = drive_observation_for(
            ObservationSession::for_profile(&profile()),
            &mut link,
            &commands,
            17,
            &Instant::now(),
            &controls,
            purpose,
        );
        assert!(result.is_ok());
        let bytes = wire.lock().unwrap().clone();
        if mode == 0 {
            assert_eq!(
                *seen.borrow(),
                vec![
                    ObservationKind::Build,
                    ObservationKind::Settings,
                    ObservationKind::Parser,
                    ObservationKind::Offsets,
                    ObservationKind::Status
                ]
            );
            baseline = Some(bytes);
        } else {
            assert!(seen.borrow().is_empty());
            assert_eq!(Some(bytes), baseline);
        }
    }
}
#[test]
fn phases555_silent_query_preserves_typed_timeout_and_owner_cancellation() {
    for allowed in [0, 1, 2] {
        let (mut link, _, wire) = link(allowed);
        let (_, commands) = mpsc::sync_channel(8);
        let seen = std::cell::RefCell::new(vec![]);
        let controls = WorkerControls::default();
        let record = |kind| seen.borrow_mut().push(ConnectionPhase::for_query(kind));
        let result = drive_observation_for(
            ObservationSession::for_profile(&profile()),
            &mut link,
            &commands,
            18,
            &Instant::now(),
            &controls,
            ObservationPurpose::Initial(&record),
        );
        let query = match allowed {
            0 => ObservationKind::Build,
            1 => ObservationKind::Settings,
            _ => ObservationKind::Parser,
        };
        assert!(
            matches!(result.as_ref(), Err(ObservationFailure::Blocker(ReadinessBlocker::TimedOut { query: observed })) if *observed == query)
        );
        let (events, statuses) = status_events::channel();
        send_observation_failure(&events, result.unwrap_err(), None);
        let status = statuses.try_recv().unwrap();
        assert_eq!(
            status.communication_issue,
            Some(super::super::CommunicationIssue::ObservationTimeout(query))
        );
        assert_eq!(
            status.message,
            ReadinessBlocker::TimedOut { query }.to_string()
        );
        assert_eq!(
            seen.borrow().last(),
            Some(&ConnectionPhase::for_query(query))
        );
        assert!(!wire.lock().unwrap().contains(&0x18));
    }
    let (mut link, _, wire) = link(3);
    let (_, commands) = mpsc::sync_channel(8);
    let controls = WorkerControls::default();
    controls.owner_closed.store(true, Ordering::Release);
    let seen = std::cell::Cell::new(0);
    let record = |_| seen.set(seen.get() + 1);
    let result = drive_observation_for(
        ObservationSession::for_profile(&profile()),
        &mut link,
        &commands,
        19,
        &Instant::now(),
        &controls,
        ObservationPurpose::Initial(&record),
    );
    assert!(matches!(result, Err(ObservationFailure::Cancelled(_))));
    assert!(wire.lock().unwrap().is_empty());
    assert_eq!(seen.get(), 0);
}
