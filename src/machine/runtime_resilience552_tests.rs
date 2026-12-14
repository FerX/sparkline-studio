//! Long zero-power workloads through the real runtime; no physical transport.
use super::*;
use std::sync::{atomic::AtomicUsize, Mutex};

struct NoisyLink {
    inner: VirtualController,
    wire: Arc<Mutex<Vec<u8>>>,
    fault: Arc<AtomicUsize>,
    writes: usize,
    injected: bool,
}
impl MachineTransport for NoisyLink {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.fault.load(Ordering::Acquire) == 4 {
            return Err("Synthetic write loss552".into());
        }
        self.writes += 1;
        if self.writes == 7 {
            self.writes = 0;
            return Ok(0);
        }
        thread::sleep(Duration::from_millis(1));
        let count = self.inner.write(&bytes[..bytes.len().min(3)])?;
        self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
        Ok(count)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        let fault = self.fault.load(Ordering::Acquire);
        if fault == 1 {
            return Ok(TransportPoll::Disconnected);
        }
        if fault == 4 || fault == 5 {
            return Ok(TransportPoll::NoData);
        }
        if fault != 0 && !self.injected {
            self.injected = true;
            self.inner.reads.clear();
            self.inner.reads.push_back(if fault == 2 {
                b"ALARM:1\n".to_vec()
            } else {
                b"Grbl 1.1h ['$' for help]\n".to_vec()
            });
        }
        thread::sleep(Duration::from_millis(1));
        self.inner.read(&mut bytes[..3])
    }
}
fn setup() -> (RuntimeHandle, Arc<Mutex<Vec<u8>>>, Arc<AtomicUsize>) {
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"resilience552","name":"Synthetic552","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let wire = Arc::new(Mutex::new(vec![]));
    let fault = Arc::new(AtomicUsize::new(0));
    let mut inner = VirtualController::new();
    inner.motion_delay = Duration::from_millis(12);
    let mut runtime = RuntimeHandle::connect(
        profile,
        NoisyLink {
            inner,
            wire: wire.clone(),
            fault: fault.clone(),
            writes: 0,
            injected: false,
        },
    )
    .unwrap();
    wait(&mut runtime, |s| s.state == RuntimeState::Ready);
    (runtime, wire, fault)
}
fn wait(runtime: &mut RuntimeHandle, predicate: impl Fn(&RuntimeStatus) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let s = runtime.poll();
        if predicate(s) {
            return;
        }
        assert!(Instant::now() < deadline, "{s:?}");
        thread::sleep(Duration::from_millis(2));
    }
}
fn program() -> Vec<u8> {
    (1..=320)
        .map(|i| format!("G1 X{i} F600 S0\n"))
        .collect::<String>()
        .into_bytes()
}
fn ordinary(wire: &[u8]) -> Vec<u8> {
    let clean = wire
        .iter()
        .copied()
        .filter(|b| !matches!(b, b'?' | b'!' | b'~' | 0x18))
        .collect::<Vec<_>>();
    clean
        .split_inclusive(|b| *b == b'\n')
        .filter(|l| l.starts_with(b"G1 "))
        .flatten()
        .copied()
        .collect()
}
#[test]
fn resilience552_long_job_repeated_pause_resume_keeps_exact_wire_and_completes() {
    let (mut runtime, wire, _) = setup();
    let program = program();
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.clone())).unwrap())
        .unwrap();
    for threshold in [20, 80, 160] {
        wait(&mut runtime, |s| {
            s.state == RuntimeState::Running && s.progress.acknowledged_lines >= threshold
        });
        runtime.hold().unwrap();
        wait(&mut runtime, |s| s.state == RuntimeState::Holding);
        let ack = runtime.status().progress.acknowledged_lines;
        runtime.resume().unwrap();
        wait(&mut runtime, |s| s.state == RuntimeState::Running);
        assert!(runtime.status().progress.acknowledged_lines >= ack);
    }
    wait(&mut runtime, |s| {
        matches!(
            s.state,
            RuntimeState::Complete | RuntimeState::Uncertain | RuntimeState::Error
        )
    });
    assert_eq!(
        runtime.status().state,
        RuntimeState::Complete,
        "{:?}",
        runtime.status()
    );
    assert_eq!(runtime.status().progress.acknowledged_lines, 320);
    let wire = wire.lock().unwrap();
    assert_eq!(ordinary(&wire), program);
    assert_eq!(wire.iter().filter(|&&b| b == b'!').count(), 3);
    assert_eq!(wire.iter().filter(|&&b| b == b'~').count(), 3);
    assert!(!wire.contains(&0x18));
}
#[test]
fn resilience552_fault_matrix_running_and_holding_never_replays_or_completes() {
    for held in [false, true] {
        for mode in 1..=5 {
            let (mut runtime, wire, fault) = setup();
            let program = program();
            runtime
                .start(ExecutionSnapshot::from_bytes(Arc::new(program.clone())).unwrap())
                .unwrap();
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Running && s.progress.acknowledged_lines >= 20
            });
            if held {
                runtime.hold().unwrap();
                wait(&mut runtime, |s| s.state == RuntimeState::Holding);
            }
            fault.store(mode, Ordering::Release);
            wait(&mut runtime, |s| {
                matches!(
                    s.state,
                    RuntimeState::Uncertain
                        | RuntimeState::Alarm
                        | RuntimeState::Error
                        | RuntimeState::Disconnected
                )
            });
            assert_ne!(runtime.status().state, RuntimeState::Complete);
            // Queue acceptance is not command admission; the worker must never send Resume.
            let _ = runtime.resume();
            runtime.disconnect().ok();
            let deadline = Instant::now() + Duration::from_secs(4);
            while runtime.connection_alive() {
                runtime.poll();
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            assert_ne!(runtime.poll().state, RuntimeState::Complete);
            let captured = wire.lock().unwrap().clone();
            let clean = captured
                .iter()
                .copied()
                .filter(|b| !matches!(b, b'?' | b'!' | b'~' | 0x18))
                .collect::<Vec<_>>();
            for line in clean.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                assert!(
                    line.starts_with(b"G1 ")
                        || [b"$I".as_slice(), b"$$", b"$G", b"$#", b"$N"].contains(&line),
                    "unexpected command: {:?}",
                    String::from_utf8_lossy(line)
                );
            }
            let sent = ordinary(&captured);
            assert!(!sent.is_empty());
            assert!(
                program.starts_with(&sent),
                "mode{mode} held{held}: wire replay or corruption"
            );
            assert!(sent.len() < program.len());
            assert!(captured.iter().filter(|&&b| b == 0x18).count() <= 1);
            assert!(!captured.contains(&b'~'));
            thread::sleep(Duration::from_millis(30));
            assert_eq!(*wire.lock().unwrap(), captured);
        }
    }
}
