//! Debug-only, once-per-process virtual port failures. Never opens hardware.
use super::*;

pub(super) fn take_fixture() -> Option<&'static str> {
    static USED: AtomicBool = AtomicBool::new(false);
    let mode = match std::env::var("SPARKLINE_VIRTUAL_PORT556").as_deref() {
        Ok("missing") => "missing",
        Ok("denied") => "denied",
        Ok("unavailable") => "unavailable",
        Ok("read") => "read",
        Ok("write") => "write",
        _ => return None,
    };
    (std::env::args().any(|arg| arg == "--automation-dir") && !USED.swap(true, Ordering::AcqRel))
        .then_some(mode)
}

pub(super) fn connect(
    profile: MachineProfile,
    capture: Option<super::super::ConnectionCapture>,
    mode: &'static str,
    wire: Option<WireSession>,
) -> Result<RuntimeHandle, String> {
    let mut inner = VirtualController::new();
    inner.s_max = profile.s_max;
    inner.xy_steps_per_mm = Some([80.; 2]);
    let port = profile.serial_port.clone();
    if let Some(capture) = &capture {
        capture.mark_simulator();
    }
    RuntimeHandle::connect_owned_factory(
        profile,
        move || {
            let kind = match mode {
                "missing" => Some(serialport::ErrorKind::Io(std::io::ErrorKind::NotFound)),
                "denied" => Some(serialport::ErrorKind::Io(
                    std::io::ErrorKind::PermissionDenied,
                )),
                "unavailable" => Some(serialport::ErrorKind::NoDevice),
                _ => None,
            };
            if let Some(kind) = kind {
                return Err(super::super::port_error::open_error(
                    &port,
                    &serialport::Error::new(kind, "Synthetic port failure (no hardware opened)"),
                ));
            }
            Ok(FailingLink { inner, mode })
        },
        capture,
        None,
        wire,
    )
}

struct FailingLink {
    inner: VirtualController,
    mode: &'static str,
}
impl MachineTransport for FailingLink {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.mode == "write" {
            return Err("Synthetic port write failure (no hardware opened)".into());
        }
        self.inner.write(bytes)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.mode == "read" {
            return Err("Synthetic port read failure (no hardware opened)".into());
        }
        self.inner.read(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::PortError;

    #[test]
    fn ports556_factory_and_observation_failures_keep_context_without_ready_or_commands() {
        for (mode, expected) in [
            ("missing", PortError::Missing),
            ("denied", PortError::Denied),
            ("unavailable", PortError::Open),
            ("read", PortError::Read),
            ("write", PortError::Write),
        ] {
            let profile: MachineProfile = serde_json::from_str(r#"{"id":"ports556","name":"Virtual ports556","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
            let mut runtime = connect(profile, None, mode, None).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while runtime.poll().state != RuntimeState::Error {
                assert_ne!(runtime.status().state, RuntimeState::Ready);
                assert!(Instant::now() < deadline, "{mode}: {:?}", runtime.status());
                thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(
                runtime.status().communication_issue,
                Some(super::super::super::CommunicationIssue::Port(expected))
            );
            assert!(runtime.status().message.contains("Synthetic port"));
            assert_eq!(runtime.status().progress.fully_written_lines, 0);
            assert!(runtime.status().coordinates.is_none());
            assert!(runtime
                .start(
                    ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap()
                )
                .is_err());
        }
    }
}
