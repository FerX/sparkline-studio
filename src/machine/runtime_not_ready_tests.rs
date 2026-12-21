//! Connected but not ready (724); virtual controller only.

use super::*;
use std::sync::{atomic::AtomicU32, Mutex};

struct Adjustable {
    inner: VirtualController,
    s_max: Arc<AtomicU32>,
    holding: Arc<AtomicBool>,
    written: Arc<Mutex<Vec<u8>>>,
    dropped: Arc<AtomicBool>,
}

impl Drop for Adjustable {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

impl MachineTransport for Adjustable {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.inner.s_max = self.s_max.load(Ordering::Acquire);
        self.inner.holding = self.holding.load(Ordering::Acquire);
        let count = self.inner.write(bytes)?;
        self.written
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        self.inner.read(buffer)
    }
}

struct Bench {
    runtime: RuntimeHandle,
    s_max: Arc<AtomicU32>,
    holding: Arc<AtomicBool>,
    written: Arc<Mutex<Vec<u8>>>,
    dropped: Arc<AtomicBool>,
}

fn profile() -> MachineProfile {
    MachineProfile {
        id: "not-ready-724".into(),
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

fn connect(s_max: u32, holding: bool) -> Bench {
    let bench = (
        Arc::new(AtomicU32::new(s_max)),
        Arc::new(AtomicBool::new(holding)),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(AtomicBool::new(false)),
    );
    let mut inner = VirtualController::new();
    inner.s_max = s_max;
    inner.holding = holding;
    let transport = Adjustable {
        inner,
        s_max: bench.0.clone(),
        holding: bench.1.clone(),
        written: bench.2.clone(),
        dropped: bench.3.clone(),
    };
    Bench {
        runtime: RuntimeHandle::connect(profile(), transport).unwrap(),
        s_max: bench.0,
        holding: bench.1,
        written: bench.2,
        dropped: bench.3,
    }
}

fn wait(runtime: &mut RuntimeHandle, state: RuntimeState, seconds: u64) -> RuntimeStatus {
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

fn job() -> ExecutionSnapshot {
    ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap()
}

#[test]
fn a_readiness_blocker_keeps_the_port_open_and_a_recheck_reaches_ready() {
    let mut bench = connect(255, false);
    let status = wait(&mut bench.runtime, RuntimeState::NotReady, 5);
    assert!(matches!(
        status.readiness_blockers.as_slice(),
        [ReadinessBlocker::SpindleMaxMismatch { .. }]
    ));
    assert!(status.observation.is_some());
    assert!(bench.runtime.connection_alive());
    assert!(!bench.dropped.load(Ordering::Acquire));

    // Nothing may run and nothing is written while the blocker holds.
    assert!(bench.runtime.start(job()).is_err());
    assert!(bench.runtime.query("$$").is_err());
    let quiet = bench.written.lock().unwrap().len();
    thread::sleep(Duration::from_millis(300));
    bench.runtime.poll();
    assert_eq!(bench.written.lock().unwrap().len(), quiet);
    assert!(!bench.written.lock().unwrap().windows(2).any(|w| w == b"G1"));

    // Still blocked: the recheck reports the same reason and stays connected.
    bench.runtime.recheck().unwrap();
    thread::sleep(Duration::from_millis(400));
    assert_eq!(bench.runtime.poll().state, RuntimeState::NotReady);
    assert!(bench.written.lock().unwrap().len() > quiet);

    bench.s_max.store(1000, Ordering::Release);
    bench.runtime.recheck().unwrap();
    let ready = wait(&mut bench.runtime, RuntimeState::Ready, 5);
    assert!(ready.readiness_blockers.is_empty());
    assert!(bench.runtime.recheck().is_err(), "only while not ready");
    bench.runtime.disconnect().unwrap();
    wait(&mut bench.runtime, RuntimeState::Disconnected, 5);
}

#[test]
fn disconnect_while_not_ready_releases_the_transport() {
    let mut bench = connect(255, false);
    wait(&mut bench.runtime, RuntimeState::NotReady, 5);
    bench.runtime.disconnect().unwrap();
    wait(&mut bench.runtime, RuntimeState::Disconnected, 5);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !bench.dropped.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "transport retained");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_controller_that_is_only_busy_becomes_ready_without_the_operator() {
    let mut bench = connect(1000, true);
    let status = wait(&mut bench.runtime, RuntimeState::NotReady, 5);
    assert!(
        matches!(
            status.readiness_blockers.as_slice(),
            [ReadinessBlocker::NotIdle { .. }]
        ),
        "{:?}",
        status.readiness_blockers
    );
    bench.holding.store(false, Ordering::Release);
    wait(&mut bench.runtime, RuntimeState::Ready, 8);
    bench.runtime.disconnect().unwrap();
}

#[test]
fn grbl799_profile_mismatch_is_readable_but_changed_values_and_false_ok_never_succeed() {
    for stale in [true, false] {
        let mut bench = connect(255, false);
        wait(&mut bench.runtime, RuntimeState::NotReady, 5);
        let read = bench.runtime.parameters(None).unwrap();
        let snapshot = read
            .rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.values[&30], "255");
        assert!(snapshot.writable);
        let mut draft = snapshot.values.clone();
        draft.insert(30, "1000".into());
        let dir = std::env::temp_dir().join(format!(
            "grbl799-not-ready-{}-{}",
            std::process::id(),
            snapshot.epoch
        ));
        let change = snapshot.backup(draft, &dir).unwrap();
        if stale {
            bench.s_max.store(500, Ordering::Release);
        }
        let apply = bench.runtime.parameters(Some(change)).unwrap();
        let error = apply
            .rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert_eq!(
            error,
            if stale {
                "grbl.stale"
            } else {
                "grbl.unverified"
            }
        );
        let wire = String::from_utf8(bench.written.lock().unwrap().clone()).unwrap();
        assert_eq!(wire.matches("$30=1000\n").count(), usize::from(!stale));
        assert_eq!(apply.acknowledged(), usize::from(!stale));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn nova825_not_ready_cannot_drain_a_fragmented_interlock_before_recheck() {
    struct Inject {
        inner: VirtualController,
        send: Arc<AtomicBool>,
        chunks: std::collections::VecDeque<&'static [u8]>,
        tx: Arc<Mutex<Vec<u8>>>,
    }
    impl MachineTransport for Inject {
        fn write(&mut self, data: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(data)?;
            self.tx.lock().unwrap().extend_from_slice(&data[..count]);
            Ok(count)
        }
        fn read(&mut self, out: &mut [u8]) -> Result<TransportPoll, String> {
            if self.send.load(Ordering::Acquire) {
                if let Some(chunk) = self.chunks.pop_front() {
                    out[..chunk.len()].copy_from_slice(chunk);
                    return Ok(TransportPoll::Read(chunk.len()));
                }
            }
            self.inner.read(out)
        }
    }
    let send = Arc::new(AtomicBool::new(false));
    let tx = Arc::new(Mutex::new(Vec::new()));
    let mut inner = VirtualController::new();
    inner.s_max = 99;
    let mut runtime = RuntimeHandle::connect(
        profile(),
        Inject {
            inner,
            send: send.clone(),
            tx: tx.clone(),
            chunks: [b"FF A".as_slice(), b"", b"L L2 1\r\n"].into(),
        },
    )
    .unwrap();
    wait(&mut runtime, RuntimeState::NotReady, 5);
    let initial = tx.lock().unwrap().clone();
    send.store(true, Ordering::Release);
    let fault = wait(&mut runtime, RuntimeState::Error, 2);
    assert!(fault.message.contains("TOOCAA") && fault.coordinates.is_none());
    assert_eq!(initial, *tx.lock().unwrap());
}
