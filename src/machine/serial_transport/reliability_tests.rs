use super::*;
#[cfg(unix)]
use crate::machine::WriteKind;
use crate::machine::{
    CoordinateMode, ExecutionSnapshot, GrblSession, HomingAssumption, OriginCorner, SessionState,
};
use std::{collections::VecDeque, io, sync::Arc};

#[cfg(unix)]
mod runtime_cases;

enum Attempt {
    Accept(usize),
    Fail(io::ErrorKind),
}

#[derive(Default)]
struct ScriptedPort {
    attempts: VecDeque<Attempt>,
    accepted: Vec<u8>,
    offered: Vec<Vec<u8>>,
    reads: VecDeque<Vec<u8>>,
    read_count: usize,
}

impl Write for ScriptedPort {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.offered.push(bytes.to_vec());
        let count = match self.attempts.pop_front() {
            Some(Attempt::Fail(kind)) => return Err(io::Error::new(kind, "scripted serial fault")),
            Some(Attempt::Accept(count)) => count.min(bytes.len()),
            None => bytes.len(),
        };
        self.accepted.extend_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        panic!("serial streaming must not flush or hide a retry loop")
    }
}

impl MachineTransport for ScriptedPort {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        write_once(self, bytes)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        self.read_count += 1;
        let Some(bytes) = self.reads.pop_front() else {
            return Ok(TransportPoll::NoData);
        };
        assert!(bytes.len() <= buffer.len());
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(TransportPoll::Read(bytes.len()))
    }
}

fn profile() -> MachineProfile {
    MachineProfile {
        id: "serial-reliability-fixture".into(),
        name: "Serial reliability fixture".into(),
        serial_port: "/dev/virtual-no-open".into(),
        baud: 115_200,
        workspace_mm: [400.; 2],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: CoordinateMode::ManualPositioning,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}

fn running(bytes: &[u8]) -> GrblSession {
    let mut session = GrblSession::new(profile(), 100).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec())).unwrap(),
            0,
        )
        .unwrap();
    session
}

#[test]
fn partial_writes_require_real_acknowledgements_and_a_later_idle_report() {
    let program = b"G1 X1 F100 S0\nG1 X2 F100 S0\n";
    let mut session = running(program);
    let mut port = ScriptedPort {
        attempts: VecDeque::from([Attempt::Accept(5), Attempt::Accept(2)]),
        ..Default::default()
    };
    for now in 0..10 {
        session.poll_transport(&mut port, now).unwrap();
        if session.progress().fully_written_lines > session.progress().acknowledged_lines {
            session.receive(b"ok\r\n", now).unwrap();
        }
        if session.progress().acknowledged_lines == 2 {
            break;
        }
    }
    assert_eq!(port.accepted, program);
    assert_eq!(session.progress().acknowledged_lines, 2);
    assert_eq!(session.progress().reserved_rx_bytes, 0);
    assert_eq!(session.state(), SessionState::Running);
    session.receive(b"<Idle|WPos:2,0,0>\r\n", 11).unwrap();
    assert_eq!(session.state(), SessionState::Running);
    session.poll_transport(&mut port, 12).unwrap();
    assert_eq!(port.accepted.last(), Some(&b'?'));
    session.receive(b"<Idle|WPos:2,0,0>\r\n", 13).unwrap();
    assert_eq!(session.state(), SessionState::Complete);
    assert_eq!(&port.accepted[..program.len()], program);
}

#[cfg(unix)]
#[test]
fn transient_write_after_a_partial_prefix_keeps_the_suffix_and_reads() {
    for kind in [
        io::ErrorKind::TimedOut,
        io::ErrorKind::WouldBlock,
        io::ErrorKind::Interrupted,
    ] {
        let program = b"G1 X1 F100 S0\n";
        let mut session = running(program);
        let mut port = ScriptedPort {
            attempts: VecDeque::from([Attempt::Accept(5), Attempt::Fail(kind), Attempt::Accept(2)]),
            ..Default::default()
        };
        session.poll_transport(&mut port, 0).unwrap();
        let before = session.progress();
        port.reads.push_back(b"<Run|WPos:0,0,0>\r\n".to_vec());
        session.poll_transport(&mut port, 1).unwrap();
        assert_eq!(port.read_count, 2, "read starved after {kind:?}");
        assert_eq!(session.progress(), before);
        assert_eq!(port.accepted, program[..5]);
        assert_eq!(session.state(), SessionState::Running);
        for now in 2..5 {
            session.poll_transport(&mut port, now).unwrap();
            if session.progress().fully_written_lines == 1 {
                break;
            }
        }
        assert_eq!(port.accepted, program);
        assert_eq!(session.progress().fully_written_lines, 1);
        assert_eq!(session.progress().acknowledged_lines, 0);
        session.receive(b"ok\n", 5).unwrap();
        session.poll_transport(&mut port, 6).unwrap();
        session.receive(b"<Idle|WPos:1,0,0>\n", 7).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
        assert_eq!(port.offered.len(), 5, "adapter retried inside a poll");
    }
}

#[test]
fn fatal_errors_never_retry_or_replay_an_accepted_prefix() {
    for kind in [
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::Other,
        io::ErrorKind::PermissionDenied,
    ] {
        let mut session = running(b"G1 X1 F100 S0\n");
        let mut port = ScriptedPort {
            attempts: VecDeque::from([Attempt::Accept(5), Attempt::Fail(kind)]),
            ..Default::default()
        };
        session.poll_transport(&mut port, 0).unwrap();
        assert!(session.poll_transport(&mut port, 1).is_err());
        assert_eq!(port.accepted, b"G1 X1");
        assert_eq!(port.offered.len(), 2);
        assert_ne!(session.state(), SessionState::Complete);
        assert!(session.next_write().unwrap().is_none());
    }
}

#[cfg(not(unix))]
#[test]
fn unqualified_platform_write_errors_remain_fatal() {
    for kind in [
        io::ErrorKind::TimedOut,
        io::ErrorKind::WouldBlock,
        io::ErrorKind::Interrupted,
    ] {
        let mut port = ScriptedPort {
            attempts: VecDeque::from([Attempt::Fail(kind)]),
            ..Default::default()
        };
        assert!(write_once(&mut port, b"!").is_err());
        assert!(port.accepted.is_empty());
        assert_eq!(port.offered, [b"!".to_vec()]);
    }
}

#[cfg(unix)]
#[test]
fn hold_preempts_a_backpressured_ordinary_suffix_without_confirming_a_failed_write() {
    let mut session = running(b"G1 X1 F100 S0\n");
    let mut port = ScriptedPort {
        attempts: VecDeque::from([Attempt::Accept(5), Attempt::Fail(io::ErrorKind::TimedOut)]),
        ..Default::default()
    };
    session.poll_transport(&mut port, 0).unwrap();
    session.poll_transport(&mut port, 1).unwrap();
    session.hold().unwrap();
    port.attempts
        .push_back(Attempt::Fail(io::ErrorKind::Interrupted));
    session.poll_transport(&mut port, 2).unwrap();
    assert_eq!(session.state(), SessionState::HoldRequested);
    assert_eq!(session.next_write().unwrap().unwrap().bytes, b"!");
    session.poll_transport(&mut port, 3).unwrap();
    assert_eq!(port.accepted, b"G1 X1!");
    session.receive(b"<Hold:0|WPos:0,0,0>\n", 4).unwrap();
    assert_eq!(session.state(), SessionState::Holding);
    assert!(session.next_write().unwrap().is_none());
    assert_eq!(session.progress().acknowledged_lines, 0);
}

#[cfg(unix)]
#[test]
fn stop_supersedes_a_backpressured_resume_and_retains_an_unwritten_reset() {
    let mut session = running(b"G1 X1 F100 S0\nG1 X2 F100 S0\n");
    // 724 writes every line the credit allows; hold the second one back.
    let mut port = ScriptedPort {
        attempts: VecDeque::from([
            Attempt::Accept(14),
            Attempt::Fail(io::ErrorKind::WouldBlock),
        ]),
        ..Default::default()
    };
    session.poll_transport(&mut port, 0).unwrap();
    session.receive(b"ok\n", 1).unwrap();
    session.hold().unwrap();
    session.poll_transport(&mut port, 2).unwrap();
    session.receive(b"<Hold:0|WPos:1,0,0>\n", 3).unwrap();
    session.resume().unwrap();
    port.attempts
        .push_back(Attempt::Fail(io::ErrorKind::WouldBlock));
    session.poll_transport(&mut port, 4).unwrap();
    assert_eq!(session.next_write().unwrap().unwrap().bytes, b"~");
    session.stop().unwrap();
    session.poll_transport(&mut port, 5).unwrap();
    assert!(!port.accepted.contains(&b'~'));
    session.receive(b"<Hold:0|WPos:1,0,0>\n", 6).unwrap();
    port.attempts
        .push_back(Attempt::Fail(io::ErrorKind::TimedOut));
    session.poll_transport(&mut port, 7).unwrap();
    assert_eq!(session.state(), SessionState::Stopping);
    assert_eq!(session.next_write().unwrap().unwrap().bytes, [0x18]);
    session.poll_transport(&mut port, 8).unwrap();
    assert_eq!(port.accepted.iter().filter(|&&b| b == 0x18).count(), 1);
    assert!(!port.accepted.windows(5).any(|w| w == b"G1 X2"));
    assert_ne!(session.state(), SessionState::Complete);
}

#[cfg(unix)]
#[test]
fn persistent_zero_byte_writes_do_not_refresh_the_session_deadline() {
    let mut session = running(b"G1 X1 F100 S0\n");
    let mut port = ScriptedPort::default();
    for now in [0, 25, 50, 75, 100] {
        port.attempts
            .push_back(Attempt::Fail(io::ErrorKind::TimedOut));
        session.poll_transport(&mut port, now).unwrap();
    }
    assert_eq!(session.state(), SessionState::Uncertain);
    assert_eq!(session.progress().fully_written_lines, 0);
    assert_eq!(session.progress().acknowledged_lines, 0);
    assert!(port.accepted.is_empty());
    assert_eq!(port.read_count, 5);
    assert_eq!(
        session.next_write().unwrap().unwrap().kind,
        WriteKind::Realtime
    );
    assert!(session.fault().unwrap().contains("timed out"));
}

#[cfg(unix)]
#[test]
fn backpressured_resume_needs_an_accepted_byte_and_a_fresh_queried_status() {
    let program = b"G1 X1 F100 S0\n";
    let mut session = running(program);
    let mut port = ScriptedPort {
        attempts: VecDeque::from([Attempt::Accept(5)]),
        ..Default::default()
    };
    session.poll_transport(&mut port, 0).unwrap();
    session.hold().unwrap();
    session.poll_transport(&mut port, 1).unwrap();
    session.receive(b"<Hold:0|WPos:0,0,0>\n", 2).unwrap();
    session.resume().unwrap();
    port.attempts
        .push_back(Attempt::Fail(io::ErrorKind::TimedOut));
    session.poll_transport(&mut port, 3).unwrap();
    session.receive(b"<Run|WPos:0,0,0>\n", 4).unwrap();
    assert_eq!(session.next_write().unwrap().unwrap().bytes, b"~");
    session.poll_transport(&mut port, 5).unwrap();
    session.receive(b"<Run|WPos:0,0,0>\n", 6).unwrap();
    assert_eq!(session.next_write().unwrap().unwrap().bytes, b"?");
    session.poll_transport(&mut port, 7).unwrap();
    session.receive(b"<Run|WPos:0,0,0>\n", 8).unwrap();
    assert_eq!(session.next_write().unwrap().unwrap().bytes, program[5..]);
    session.poll_transport(&mut port, 9).unwrap();
    let ordinary = port
        .accepted
        .iter()
        .copied()
        .filter(|byte| !matches!(byte, b'!' | b'~' | b'?'))
        .collect::<Vec<_>>();
    assert_eq!(ordinary, program);
    assert_eq!(session.progress().acknowledged_lines, 0);
}

#[cfg(unix)]
#[test]
fn fresh_status_does_not_extend_an_unaccepted_hold_transition() {
    let mut session = running(b"G1 X1 F100 S0\n");
    let mut port = ScriptedPort::default();
    session.poll_transport(&mut port, 0).unwrap();
    session.hold().unwrap();
    for now in [1, 25, 50, 75, 100] {
        port.attempts
            .push_back(Attempt::Fail(io::ErrorKind::WouldBlock));
        port.reads.push_back(b"<Run|WPos:0,0,0>\n".to_vec());
        session.poll_transport(&mut port, now).unwrap();
    }
    assert_eq!(session.state(), SessionState::Uncertain);
    assert!(!port.accepted.contains(&b'!'));
    assert_eq!(port.read_count, 6);
    assert_eq!(session.progress().acknowledged_lines, 0);
}

#[cfg(unix)]
#[test]
#[ignore = "explicit OS PTY backpressure qualification; no physical ports"]
fn os_pty_backpressure_returns_zero_then_delivers_the_exact_pending_suffix() {
    use serialport::SerialPort;
    use std::time::Instant;
    let (mut peer, mut port) = serialport::TTYPort::pair().unwrap();
    peer.set_timeout(Duration::from_millis(100)).unwrap();
    port.set_timeout(Duration::from_millis(5)).unwrap();
    let mut adapter = SerialTransport {
        port: Box::new(port),
        empty_reads: 0,
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut expected = Vec::new();
    let mut pending = vec![b'A'; 64];
    loop {
        assert!(
            Instant::now() < deadline,
            "OS adapter never reported backpressure"
        );
        let count = adapter.write(&pending).unwrap();
        if count == 0 {
            break;
        }
        expected.extend_from_slice(&pending[..count]);
        pending.drain(..count);
        if pending.is_empty() {
            pending = vec![b'A' + (expected.len() / 64 % 26) as u8; 64];
        }
    }
    assert!(!expected.is_empty());
    let mut received = vec![0; expected.len()];
    peer.read_exact(&mut received).unwrap();
    assert_eq!(received, expected);
    let suffix = pending.clone();
    while !pending.is_empty() {
        assert!(
            Instant::now() < deadline,
            "OS adapter did not recover after drain"
        );
        let count = adapter.write(&pending).unwrap();
        pending.drain(..count);
    }
    let mut received_suffix = vec![0; suffix.len()];
    peer.read_exact(&mut received_suffix).unwrap();
    assert_eq!(received_suffix, suffix);
}
