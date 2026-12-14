//! Synthetic active-job failures; never opens a serial device.
use super::*;
#[cfg(test)]
use crate::machine::StopAttempt;

#[cfg(debug_assertions)]
pub(super) fn take_fixture() -> Option<&'static str> {
    static USED: AtomicBool = AtomicBool::new(false);
    let mode = match std::env::var("SPARKLINE_VIRTUAL_INTERRUPTION557").as_deref() {
        Ok("read-failed") => "read-failed",
        Ok("read-sent") => "read-sent",
        Ok("write-failed") => "write-failed",
        Ok("stall-reset") => "stall-reset",
        _ => return None,
    };
    (std::env::args().any(|arg| arg == "--automation-dir") && !USED.swap(true, Ordering::AcqRel))
        .then_some(mode)
}

#[cfg(debug_assertions)]
pub(super) fn connect(
    profile: MachineProfile,
    capture: Option<super::super::ConnectionCapture>,
    mode: &'static str,
    wire: Option<WireSession>,
) -> Result<RuntimeHandle, String> {
    let mut link = Link::new(mode);
    link.inner.s_max = profile.s_max;
    if let Some(capture) = &capture {
        capture.mark_simulator();
    }
    RuntimeHandle::connect_factory_with_capture(profile, move || Ok(link), capture, wire)
}

struct Link {
    inner: VirtualController,
    mode: &'static str,
    armed: bool,
    failed: bool,
    #[cfg(test)]
    accepted: Arc<std::sync::Mutex<Vec<u8>>>,
    #[cfg(test)]
    reset_attempts: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    fault_gate: Option<Arc<AtomicBool>>,
}
impl Link {
    fn new(mode: &'static str) -> Self {
        let mut inner = VirtualController::new();
        inner.xy_steps_per_mm = Some([80.; 2]);
        inner.motion_delay = Duration::from_millis(100);
        Self {
            inner,
            mode,
            armed: false,
            failed: false,
            #[cfg(test)]
            accepted: Arc::default(),
            #[cfg(test)]
            reset_attempts: Arc::default(),
            #[cfg(test)]
            fault_gate: None,
        }
    }
}
impl MachineTransport for Link {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if bytes == [0x18] {
            #[cfg(test)]
            self.reset_attempts.fetch_add(1, Ordering::Relaxed);
            if self.mode == "reset-zero" {
                return Ok(0);
            }
            if self.mode == "stall-reset" {
                thread::sleep(Duration::from_millis(3_200));
            }
            if self.mode.ends_with("failed") || self.mode == "stall-reset" {
                return Err("Secondary synthetic reset write failure".into());
            }
        }
        if self.mode == "write-first-failed" && bytes.starts_with(b"G1") {
            return Err("Primary synthetic job write failure".into());
        }
        if self.mode == "write-failed" && self.armed && !self.failed {
            self.failed = true;
            return Err("Primary synthetic job write failure".into());
        }
        let first_move = bytes.starts_with(b"G1") && !self.failed;
        let count = if first_move && self.mode == "write-failed" {
            bytes.len().min(3)
        } else {
            bytes.len()
        };
        let count = self.inner.write(&bytes[..count])?;
        #[cfg(test)]
        self.accepted
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        if first_move {
            self.armed = true;
        }
        Ok(count)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        if self.armed && !self.failed && self.mode != "write-failed" {
            #[cfg(test)]
            if self
                .fault_gate
                .as_ref()
                .is_some_and(|gate| !gate.load(Ordering::Acquire))
            {
                return self.inner.read(buffer);
            }
            self.failed = true;
            return Err("Primary synthetic job read failure; Fault reset is driver text".into());
        }
        self.inner.read(buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> MachineProfile {
        serde_json::from_str(r#"{"id":"interruption557","name":"Interruption557","serial_port":"virtual://interruption","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap()
    }
    fn wait(runtime: &mut RuntimeHandle, state: RuntimeState) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while runtime.poll().state != state {
            assert!(Instant::now() < deadline, "{:?}", runtime.status());
            thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    fn interruption557_original_read_or_write_survives_secondary_reset_failure() {
        for (mode, expected) in [
            ("read-failed", "Primary synthetic job read failure"),
            ("write-failed", "Primary synthetic job write failure"),
            ("read-sent", "Primary synthetic job read failure"),
            ("reset-zero", "Primary synthetic job read failure"),
            ("write-first-failed", "Primary synthetic job write failure"),
        ] {
            let link = Link::new(mode);
            let wire = link.accepted.clone();
            let resets = link.reset_attempts.clone();
            let mut runtime = RuntimeHandle::connect(profile(), link).unwrap();
            wait(&mut runtime, RuntimeState::Ready);
            runtime
                .start(
                    ExecutionSnapshot::from_bytes(Arc::new(
                        b"G1 X1 F100 S0\nG1 X2 F100 S0\n".to_vec(),
                    ))
                    .unwrap(),
                )
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                runtime.poll();
                assert_ne!(runtime.status().state, RuntimeState::Complete);
                if runtime
                    .status()
                    .interruption
                    .as_ref()
                    .is_some_and(|e| e.stop != StopAttempt::Pending)
                {
                    break;
                }
                assert!(Instant::now() < deadline, "{:?}", runtime.status());
                thread::sleep(Duration::from_millis(2));
            }
            let evidence = runtime.status().interruption.as_ref().unwrap();
            assert!(evidence.cause.contains(expected), "{evidence:?}");
            assert!(!evidence.cause.contains("Secondary"));
            assert_eq!(
                evidence.stop,
                if mode == "read-sent" {
                    StopAttempt::Transmitted
                } else if mode == "write-first-failed" {
                    StopAttempt::NotRequired
                } else {
                    StopAttempt::Unconfirmed
                }
            );
            assert_eq!(runtime.status().state, RuntimeState::Uncertain);
            assert!(runtime.status().coordinates.is_none());
            assert_eq!(runtime.status().progress.acknowledged_lines, 0);
            if mode == "reset-zero" {
                assert!(resets.load(Ordering::Relaxed) > 0);
            } else {
                assert_eq!(
                    resets.load(Ordering::Relaxed),
                    usize::from(mode != "write-first-failed")
                );
            }
            let captured = wire.lock().unwrap();
            assert_eq!(
                captured.windows(3).filter(|b| *b == b"G1 ").count(),
                usize::from(mode != "write-first-failed")
            );
            assert!(!captured.windows(5).any(|b| b == b"G1 X2"));
            assert_eq!(
                captured.iter().filter(|&&b| b == 0x18).count(),
                usize::from(mode == "read-sent")
            );
            drop(captured);
            assert!(runtime
                .start(
                    ExecutionSnapshot::from_bytes(Arc::new(b"G1 X9 F100 S0\n".to_vec())).unwrap()
                )
                .is_err());
        }
    }
    #[test]
    fn interruption557_pending_cause_survives_reset_watchdog_and_late_result() {
        let mut runtime = RuntimeHandle::connect(profile(), Link::new("stall-reset")).unwrap();
        wait(&mut runtime, RuntimeState::Ready);
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pending = false;
        let mut stalled = false;
        loop {
            runtime.poll();
            if let Some(e) = &runtime.status().interruption {
                assert!(e.cause.contains("Primary synthetic job read failure"));
                pending |= e.stop == StopAttempt::Pending;
                stalled |= runtime.communication_stalled();
                if e.stop == StopAttempt::Unconfirmed {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "{:?}", runtime.status());
            thread::sleep(Duration::from_millis(5));
        }
        assert!(pending && stalled);
        assert_eq!(runtime.status().state, RuntimeState::Uncertain);
        assert!(runtime
            .status()
            .message
            .starts_with("Machine communication call stalled: "));
    }
    #[test]
    fn interruption557_verified_held_recovery_retains_cause_and_fresh_start_clears_it() {
        let gate = Arc::new(AtomicBool::new(false));
        let mut link = Link::new("held");
        link.inner.motion_delay = Duration::from_secs(3);
        link.fault_gate = Some(gate.clone());
        let mut runtime = RuntimeHandle::connect(profile(), link).unwrap();
        wait(&mut runtime, RuntimeState::Ready);
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while runtime.poll().progress.fully_written_lines == 0 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        runtime.hold().unwrap();
        wait(&mut runtime, RuntimeState::Holding);
        gate.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut checked = false;
        loop {
            runtime.poll();
            if let Some(evidence) = &runtime.status().interruption {
                assert!(evidence
                    .cause
                    .contains("Primary synthetic job read failure"));
                checked |= runtime.status().fault_recovery == Some(FaultRecovery::Checking);
            }
            if runtime.status().fault_recovery == Some(FaultRecovery::Verified) {
                break;
            }
            assert!(Instant::now() < deadline, "{:?}", runtime.status());
            thread::sleep(Duration::from_millis(2));
        }
        assert!(checked);
        assert_eq!(runtime.status().state, RuntimeState::Ready);
        assert_eq!(
            runtime.status().interruption.as_ref().unwrap().stop,
            StopAttempt::Transmitted
        );
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X2 F100 S0\n".to_vec())).unwrap())
            .unwrap();
        assert!(runtime.status().interruption.is_none());
        runtime.disconnect().unwrap();
    }
}
