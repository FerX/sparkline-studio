//! Synthetic incident reproduction; never opens a physical transport.

use super::*;
use std::sync::Mutex;

#[derive(Clone, Copy)]
enum Fault {
    ControlByte,
    Silence,
}

struct ObservationFault {
    inner: VirtualController,
    fault: Fault,
    activated: bool,
    emitted: bool,
    written: Arc<Mutex<Vec<u8>>>,
    dropped: Arc<AtomicBool>,
}

impl Drop for ObservationFault {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

impl MachineTransport for ObservationFault {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = self.inner.write(bytes)?;
        let mut written = self.written.lock().unwrap();
        written.extend_from_slice(&bytes[..count]);
        self.activated |= written.windows(3).any(|value| value == b"$I\n");
        Ok(count)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        if self.activated {
            if matches!(self.fault, Fault::ControlByte) && !self.emitted {
                buffer[0] = 0;
                self.emitted = true;
                return Ok(TransportPoll::Read(1));
            }
            return Ok(TransportPoll::NoData);
        }
        self.inner.read(buffer)
    }
}

fn profile() -> MachineProfile {
    MachineProfile {
        id: "windows472-synthetic".into(),
        name: "Synthetic controller".into(),
        serial_port: "virtual://grbl".into(),
        baud: 115_200,
        workspace_mm: [400., 400.],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: super::super::CoordinateMode::DeclaredBounds,
        origin: super::super::OriginCorner::LowerLeft,
        homing: super::super::HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}

fn wait(runtime: &mut RuntimeHandle, state: RuntimeState) -> RuntimeStatus {
    // Initial identity with an accepted banner now has an 8s hard budget.
    let seconds = if state == RuntimeState::Error { 10 } else { 5 };
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        let status = runtime.poll().clone();
        if status.state == state {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "expected {state:?}, got {status:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn reproduce(fault: Fault) -> RuntimeStatus {
    let written = Arc::new(Mutex::new(Vec::new()));
    let dropped = Arc::new(AtomicBool::new(false));
    let transport = ObservationFault {
        inner: VirtualController::new(),
        fault,
        activated: false,
        emitted: false,
        written: written.clone(),
        dropped: dropped.clone(),
    };
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    let began = Instant::now();
    let status = wait(&mut runtime, RuntimeState::Error);
    {
        assert!(began.elapsed() >= Duration::from_secs(8));
        assert!(began.elapsed() < Duration::from_secs(10));
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while !dropped.load(Ordering::Acquire) || runtime.connection_alive() {
        runtime.poll();
        assert!(
            Instant::now() < deadline,
            "failed actor retained its transport"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(written.lock().unwrap().as_slice(), b"$I\n");
    assert!(status.coordinates.is_none() && status.work_position_mm.is_none());
    drop(runtime);

    // Replacing the failed actor with a healthy virtual transport recovers on the
    // host; this does not reproduce Windows USB reopen/driver behavior.
    let mut fresh = RuntimeHandle::connect_virtual(profile()).unwrap();
    let ready = wait(&mut fresh, RuntimeState::Ready);
    assert!(ready.readiness_blockers.is_empty());
    assert!(ready.observation.is_some());
    fresh.disconnect().unwrap();
    status
}

/// Since 724 an unreadable byte before identity is bounded boot text, so the
/// 472 incident now ends at the silence that followed it. The wire journal
/// keeps the byte.
#[test]
fn windows472_control_byte_before_identity_ends_at_the_following_silence() {
    let status = reproduce(Fault::ControlByte);
    assert_eq!(status.message, "Controller Build observation timed out");
    assert_eq!(
        status.readiness_blockers,
        vec![ReadinessBlocker::TimedOut {
            query: ObservationKind::Build
        }]
    );
}

#[test]
fn windows472_silent_build_reproduces_timeout_and_fresh_actor_recovers() {
    let status = reproduce(Fault::Silence);
    assert_eq!(status.message, "Controller Build observation timed out");
    assert_eq!(
        status.readiness_blockers,
        vec![ReadinessBlocker::TimedOut {
            query: ObservationKind::Build
        }]
    );
}

#[test]
fn windows472_reopening_running_controller_needs_no_reset_banner() {
    let mut controller = VirtualController::new();
    controller.reads.clear();
    let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
    let status = wait(&mut runtime, RuntimeState::Ready);
    let observation = status.observation.unwrap();
    assert!(observation.build.version.starts_with("1.1h"));
    assert!(observation
        .blockers(&profile(), observation.connection_epoch)
        .is_empty());
    assert!(status.readiness_blockers.is_empty());
    runtime.disconnect().unwrap();
}
