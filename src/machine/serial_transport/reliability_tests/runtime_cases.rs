use super::*;
use crate::machine::{runtime::VirtualController, RuntimeHandle, RuntimeState};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

struct ControllerIo {
    inner: VirtualController,
    blocked: Arc<AtomicBool>,
    accepted: Arc<Mutex<Vec<u8>>>,
    failures: usize,
    fault_after_program: bool,
    injected: bool,
    reset_attempts: Arc<AtomicUsize>,
}

impl Write for ControllerIo {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        thread::sleep(Duration::from_millis(1));
        if bytes == [0x18] {
            let attempt = self.reset_attempts.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "reset backpressure",
                ));
            }
        } else if self.blocked.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "persistent backpressure",
            ));
        } else if self.failures > 0 {
            self.failures -= 1;
            let kind = [
                io::ErrorKind::TimedOut,
                io::ErrorKind::WouldBlock,
                io::ErrorKind::Interrupted,
            ][self.failures % 3];
            return Err(io::Error::new(kind, "temporary backpressure"));
        }
        let count = self
            .inner
            .write(&bytes[..bytes.len().min(3)])
            .map_err(io::Error::other)?;
        self.accepted
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        panic!("unexpected flush");
    }
}
impl MachineTransport for ControllerIo {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        write_once(self, bytes)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        thread::sleep(Duration::from_millis(1));
        if self.fault_after_program
            && !self.injected
            && self
                .accepted
                .lock()
                .unwrap()
                .windows(3)
                .any(|w| w == b"G1 ")
        {
            self.injected = true;
            let fault = b"unknown response\n";
            buffer[..fault.len()].copy_from_slice(fault);
            return Ok(TransportPoll::Read(fault.len()));
        }
        self.inner.read(&mut buffer[..3])
    }
}

fn controller(blocked: bool, fault_after_program: bool) -> ControllerIo {
    ControllerIo {
        inner: VirtualController::new(),
        blocked: Arc::new(AtomicBool::new(blocked)),
        accepted: Arc::new(Mutex::new(Vec::new())),
        failures: 6,
        fault_after_program,
        injected: false,
        reset_attempts: Arc::new(AtomicUsize::new(0)),
    }
}

fn wait_for(runtime: &mut RuntimeHandle, expected: RuntimeState, budget: Duration) {
    let deadline = Instant::now() + budget;
    loop {
        let status = runtime.poll();
        if status.state == expected {
            return;
        }
        assert!(
            !matches!(
                status.state,
                RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Disconnected
            ),
            "{status:?}"
        );
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn observation_and_execution_survive_finite_delays_and_partial_zero_byte_writes() {
    let port = controller(false, false);
    let accepted = port.accepted.clone();
    let mut runtime = RuntimeHandle::connect(profile(), port).unwrap();
    wait_for(&mut runtime, RuntimeState::Ready, Duration::from_secs(3));
    let program = b"G1 X1 F100 S0\nG1 X2 F100 S0\n";
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
        .unwrap();
    wait_for(&mut runtime, RuntimeState::Complete, Duration::from_secs(4));
    assert_eq!(runtime.status().progress.acknowledged_lines, 2);
    let wire = accepted.lock().unwrap().clone();
    let ordinary_wire = wire
        .iter()
        .copied()
        .filter(|&byte| byte != b'?')
        .collect::<Vec<_>>();
    let ordinary = ordinary_wire
        .split(|&b| b == b'\n')
        .filter(|line| line.starts_with(b"G1 "))
        .flat_map(|line| line.iter().copied().chain([b'\n']))
        .collect::<Vec<_>>();
    assert_eq!(ordinary, program);
    assert!(!wire.contains(&0x18));
    runtime.disconnect().unwrap();
}

#[test]
fn initial_observation_under_persistent_backpressure_has_a_finite_failure() {
    let port = controller(true, false);
    let accepted = port.accepted.clone();
    let began = Instant::now();
    let mut runtime = RuntimeHandle::connect(profile(), port).unwrap();
    // The valid initial banner opts into the bounded 8s startup window.
    let deadline = began + Duration::from_secs(10);
    loop {
        let status = runtime.poll();
        if status.state == RuntimeState::Error {
            break;
        }
        assert_ne!(status.state, RuntimeState::Ready);
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(3));
    }
    assert!(began.elapsed() >= Duration::from_secs(8));
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(accepted.lock().unwrap().is_empty());
    assert!(!runtime.status().readiness_blockers.is_empty());
}

#[test]
fn fault_reset_retries_only_unaccepted_bytes_and_never_replays_the_program() {
    let port = controller(false, true);
    let accepted = port.accepted.clone();
    let attempts = port.reset_attempts.clone();
    let mut runtime = RuntimeHandle::connect(profile(), port).unwrap();
    wait_for(&mut runtime, RuntimeState::Ready, Duration::from_secs(3));
    runtime
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\nG1 X2 F100 S0\n".to_vec()))
                .unwrap(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let status = runtime.poll();
        assert_ne!(status.state, RuntimeState::Complete);
        if status.state == RuntimeState::Uncertain && accepted.lock().unwrap().contains(&0x18) {
            break;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    let wire = accepted.lock().unwrap().clone();
    assert_eq!(wire.iter().filter(|&&b| b == 0x18).count(), 1);
    assert_eq!(wire.windows(3).filter(|w| *w == b"G1 ").count(), 1);
    assert!(!wire.windows(5).any(|w| w == b"G1 X2"));
    assert!(
        runtime.status().message.contains("unknown response"),
        "{:?}",
        runtime.status()
    );
}
