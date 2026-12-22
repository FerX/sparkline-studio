//! Explicitly opened blocking serial adapter. Construction is the only open point.

#[cfg(test)]
use super::MachineProfile;
use super::{profile::SerialConnection, MachineTransport, TransportPoll};
use std::{
    io::{Read, Write},
    time::Duration,
};

pub struct SerialTransport {
    port: Box<dyn serialport::SerialPort>,
    /// Consecutive reads that reported data and delivered none.
    empty_reads: u8,
}

/// serialport 4.10.1 reads only after the system reported the port readable.
/// A read of zero bytes then means end of file; this many in a row, with no
/// timeout in between, is a closed link rather than a race.
const EMPTY_READS_BEFORE_DISCONNECT: u8 = 20;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsbPortIdentity {
    pub vid: u16,
    pub pid: u16,
    pub serial: Option<String>,
}
impl UsbPortIdentity {
    pub fn unique_serial(&self) -> bool {
        self.serial.as_ref().is_some_and(|s| !s.trim().is_empty())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerialPortChoice {
    pub path: String,
    pub description: String,
    pub usb: Option<UsbPortIdentity>,
}

/// Enumerates ports without opening them. Only `SerialTransport::open` performs
/// I/O against a controller.
pub fn available_serial_ports() -> Result<Vec<SerialPortChoice>, String> {
    let mut ports = serialport::available_ports()
        .map_err(|error| format!("Cannot enumerate serial ports: {error}"))?
        .into_iter()
        .map(|port| {
            let usb = match &port.port_type {
                serialport::SerialPortType::UsbPort(usb) => Some(UsbPortIdentity {
                    vid: usb.vid,
                    pid: usb.pid,
                    serial: usb.serial_number.clone(),
                }),
                _ => None,
            };
            let description = match port.port_type {
                serialport::SerialPortType::UsbPort(usb) => usb
                    .product
                    .or(usb.manufacturer)
                    .unwrap_or_else(|| "USB serial device".into()),
                serialport::SerialPortType::BluetoothPort => "Bluetooth serial device".into(),
                serialport::SerialPortType::PciPort => "PCI serial device".into(),
                serialport::SerialPortType::Unknown => "Serial device".into(),
            };
            SerialPortChoice {
                path: port.port_name,
                description,
                usb,
            }
        })
        .collect::<Vec<_>>();
    if ports.len() > 1024 {
        return Err("Port search exceeds the supported port count".into());
    }
    ports.sort_by(|a, b| a.path.cmp(&b.path));
    ports.dedup_by(|a, b| a.path == b.path);
    Ok(ports)
}

impl SerialTransport {
    /// Opens a physical port. Call only from the user's explicit Connect action.
    pub(super) fn open(serial: &SerialConnection) -> Result<Self, super::cause::Cause> {
        let asserted = serial.control_lines == super::ControlLines::Asserted;
        // Without this Windows opens with DTR off while POSIX systems raise it.
        let mut port = serialport::new(&serial.port, serial.baud)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .timeout(Duration::from_millis(5))
            .dtr_on_open(asserted)
            .open()
            .map_err(|e| super::port_error::open_error(&serial.port, &e))?;
        // Some adapters lack these lines; the controller's answer decides.
        let _ = port.write_data_terminal_ready(asserted);
        let _ = port.write_request_to_send(asserted);
        Ok(Self {
            port,
            empty_reads: 0,
        })
    }
}

impl MachineTransport for SerialTransport {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        write_once(&mut *self.port, bytes)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        match self.port.read(buffer) {
            Ok(0) if buffer.is_empty() => Ok(TransportPoll::NoData),
            Ok(0) => {
                self.empty_reads = self.empty_reads.saturating_add(1);
                Ok(if self.empty_reads >= EMPTY_READS_BEFORE_DISCONNECT {
                    TransportPoll::Disconnected
                } else {
                    TransportPoll::NoData
                })
            }
            Ok(n) => {
                self.empty_reads = 0;
                Ok(TransportPoll::Read(n))
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                self.empty_reads = 0;
                Ok(TransportPoll::NoData)
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

fn write_once(port: &mut (impl Write + ?Sized), bytes: &[u8]) -> Result<usize, String> {
    match port.write(bytes) {
        Ok(count) => Ok(count),
        // serialport 4.10.1 POSIX reports these without accepting bytes. Keep
        // the suffix pending; the caller owns retries and finite deadlines.
        #[cfg(unix)]
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::Interrupted
            ) =>
        {
            Ok(0)
        }
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod reliability_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::machine::{
        CoordinateMode, ExecutionSnapshot, HomingAssumption, OriginCorner, RuntimeHandle,
        RuntimeState,
    };
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        sync::Arc,
        thread,
        time::Instant,
    };
    /// Experiment of 724: what a read reports once the other end is gone.
    #[test]
    fn a_closed_pseudo_terminal_is_reported_within_a_bounded_number_of_reads() {
        let (master, slave) = serialport::TTYPort::pair().unwrap();
        let mut transport = SerialTransport {
            port: Box::new(slave),
            empty_reads: 0,
        };
        transport
            .port
            .set_timeout(Duration::from_millis(5))
            .unwrap();
        let mut buffer = [0_u8; 64];
        assert!(matches!(
            transport.read(&mut buffer),
            Ok(TransportPoll::NoData)
        ));
        drop(master);
        let outcomes = (0..EMPTY_READS_BEFORE_DISCONNECT)
            .map(|_| transport.read(&mut buffer))
            .collect::<Vec<_>>();
        eprintln!(
            "724 closed pty: first {:?}, last {:?}",
            outcomes[0],
            outcomes.last()
        );
        assert!(
            outcomes
                .iter()
                .any(|outcome| matches!(outcome, Err(_) | Ok(TransportPoll::Disconnected))),
            "{outcomes:?}"
        );
    }

    mod nova;

    struct Controller(Child);
    impl Drop for Controller {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_until_ready(runtime: &mut RuntimeHandle, deadline: Instant) {
        loop {
            runtime.poll();
            if runtime.status().state == RuntimeState::Ready
                && runtime
                    .fresh_work_position(Duration::from_secs(2))
                    .is_some()
            {
                break;
            }
            assert!(Instant::now() < deadline, "{:?}", runtime.status());
            thread::sleep(Duration::from_millis(3));
        }
    }

    #[test]
    #[ignore = "explicit Unix PTY adapter qualification; Python required, no physical ports"]
    fn independent_pty_process_streams_exact_job_through_os_serial_adapter() {
        for fault in ["healthy", "lost-ack", "disconnect", "board"] {
            let directory = tempfile::tempdir().unwrap();
            let capture = directory.path().join("wire.gcode");
            let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/grbl_pty_controller.py");
            let mut child = Controller(
                Command::new("python3")
                    .arg(script)
                    .arg(&capture)
                    .arg(fault)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
            let mut port = String::new();
            BufReader::new(child.0.stdout.as_mut().unwrap())
                .read_line(&mut port)
                .unwrap();
            let port = port.trim().to_owned();
            assert!(
                port.starts_with("/dev/ttys") || port.starts_with("/dev/pts/"),
                "not a child PTY: {port}"
            );
            let profile = MachineProfile {
                id: "independent-pty".into(),
                name: "Independent PTY".into(),
                serial_port: port.clone(),
                baud: 115_200,
                workspace_mm: [400.; 2],
                s_max: 1000,
                version_prefix: "1.1h".into(),
                coordinate_mode: CoordinateMode::ManualPositioning,
                origin: OriginCorner::LowerLeft,
                homing: HomingAssumption::Manual,
                control_lines: Default::default(),
            };
            // Pseudo-terminals have no physical baud/modem hardware. serialport's
            // documented baud0 mode avoids modem ioctls unsupported by Mac PTYs.
            let open = || {
                serialport::new(&port, 0)
                    .timeout(Duration::from_millis(5))
                    .open()
            };
            let transport = SerialTransport {
                port: open().unwrap(),
                empty_reads: 0,
            };
            let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            wait_until_ready(&mut runtime, deadline);
            if fault == "board" {
                assert_eq!(
                    runtime
                        .status()
                        .observation
                        .as_ref()
                        .unwrap()
                        .build
                        .vendor_notice
                        .as_deref(),
                    Some("[V4.00(8M.H35.20230512)]")
                );
            }
            let bytes = b"G1 X1 F100 S0\nG1 X2 F100 S0\nG1 X0 F100 S0\n";
            runtime
                .start(ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec())).unwrap())
                .unwrap();
            loop {
                let status = runtime.poll();
                if matches!(fault, "healthy" | "board") {
                    assert!(
                        !matches!(
                            status.state,
                            RuntimeState::Error
                                | RuntimeState::Uncertain
                                | RuntimeState::Disconnected
                        ),
                        "{status:?}"
                    );
                    if status.state == RuntimeState::Complete {
                        break;
                    }
                } else {
                    assert_ne!(
                        status.state,
                        RuntimeState::Complete,
                        "fault falsely completed"
                    );
                    if status.state == RuntimeState::Uncertain {
                        break;
                    }
                }
                assert!(Instant::now() < deadline, "{status:?}");
                thread::sleep(Duration::from_millis(3));
            }
            let captured = std::fs::read(&capture).unwrap();
            if fault == "disconnect" {
                assert_eq!(captured, b"G1 X1 F100 S0\n");
            } else {
                assert_eq!(captured, bytes);
            }
            if matches!(fault, "healthy" | "board") {
                let old_epoch = runtime
                    .status()
                    .observation
                    .as_ref()
                    .unwrap()
                    .connection_epoch;
                let busy = open().expect_err("second PTY open must fail");
                assert_eq!(busy.kind(), serialport::ErrorKind::NoDevice, "{busy}");
                runtime.disconnect().unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while runtime.connection_alive() {
                    assert!(Instant::now() < deadline, "PTY retained after Disconnect");
                    runtime.poll();
                    thread::sleep(Duration::from_millis(3));
                }
                let status = runtime.poll();
                assert_eq!(status.state, RuntimeState::Disconnected);
                assert_eq!(status.message, "Disconnected");
                assert!(status.communication_issue.is_none());
                assert!(runtime.disconnected_by_request());
                assert!(!runtime.communication_stalled());

                let reopened = SerialTransport {
                    port: open().unwrap(),
                    empty_reads: 0,
                };
                let mut fresh = RuntimeHandle::connect(profile, reopened).unwrap();
                wait_until_ready(&mut fresh, Instant::now() + Duration::from_secs(10));
                assert_ne!(
                    fresh
                        .status()
                        .observation
                        .as_ref()
                        .unwrap()
                        .connection_epoch,
                    old_epoch
                );
                assert_eq!(fresh.status().progress.fully_written_lines, 0);
                assert!(fresh.status().plan_id.is_none());
                assert_eq!(std::fs::read(&capture).unwrap(), bytes);
                eprintln!(
                    "PTY exclusive=true released=true same_port_ready=true job_capture_unchanged=true"
                );
                fresh.disconnect().unwrap();
            }
        }
    }
}
