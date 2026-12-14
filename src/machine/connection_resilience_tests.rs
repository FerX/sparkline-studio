//! Lost status reports, text at rest and program throughput (724).
//! In-memory only; no port is opened.

use super::{
    ControllerDialect, CoordinateMode, ExecutionSnapshot, GrblSession, HomingAssumption,
    MachineProfile, MachineTransport, OriginCorner, SessionState, TransportPoll, WriteKind,
};
use std::{collections::VecDeque, sync::Arc};

const IDLE: &[u8] = b"<Idle|WPos:0.000,0.000,0.000|FS:0,0>\r\n";

fn profile(dialect: ControllerDialect) -> MachineProfile {
    MachineProfile {
        id: "resilience".into(),
        name: "Offline resilience".into(),
        serial_port: "virtual://resilience".into(),
        baud: 115_200,
        workspace_mm: [400.; 2],
        s_max: 1000,
        version_prefix: dialect.key().into(),
        coordinate_mode: CoordinateMode::ManualPositioning,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}

fn idle() -> GrblSession {
    GrblSession::new(profile(ControllerDialect::Grbl11h), 5_000).unwrap()
}

fn write(session: &mut GrblSession, now: u64) -> Option<(WriteKind, Vec<u8>)> {
    let pending = session.next_write().unwrap()?;
    session
        .advance_write(pending.kind, pending.bytes.len(), now)
        .unwrap();
    Some((pending.kind, pending.bytes))
}

fn status(session: &mut GrblSession, now: u64) {
    assert_eq!(write(session, now).unwrap().0, WriteKind::Status, "{now}");
}

#[test]
fn one_lost_idle_status_report_is_asked_again_and_three_still_fail() {
    let mut session = idle();
    session.request_status().unwrap();
    status(&mut session, 0);
    session.tick(999);
    assert!(session.next_write().unwrap().is_none());
    session.tick(1_000);
    status(&mut session, 1_000);
    session.receive(IDLE, 1_100).unwrap();
    session.tick(6_000);
    assert_eq!(session.state(), SessionState::Ready);

    let mut session = idle();
    session.request_status().unwrap();
    status(&mut session, 0);
    for now in [1_000, 2_000, 3_000] {
        session.tick(now);
        status(&mut session, now);
    }
    session.tick(4_000);
    assert!(session.next_write().unwrap().is_none(), "three repeats");
    session.tick(4_999);
    assert_eq!(session.state(), SessionState::Ready);
    session.tick(5_000);
    assert_eq!(session.state(), SessionState::Error);
    assert!(session
        .fault()
        .unwrap()
        .contains("status response timed out"));
}

#[test]
fn a_report_after_a_repeat_holds_new_queries_until_duplicates_have_passed() {
    let mut session = idle();
    session.request_status().unwrap();
    status(&mut session, 0);
    session.tick(1_000);
    status(&mut session, 1_000);
    session.receive(IDLE, 1_100).unwrap();
    session.request_status().unwrap();
    session.tick(1_349);
    assert!(session.next_write().unwrap().is_none());
    // The duplicate answers nothing and changes nothing.
    session.receive(IDLE, 1_120).unwrap();
    assert_eq!(session.state(), SessionState::Ready);
    session.tick(1_350);
    status(&mut session, 1_350);
}

fn running(program: &[u8]) -> GrblSession {
    let mut session = idle();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap(),
            0,
        )
        .unwrap();
    session
}

#[test]
fn a_repeated_query_never_proves_completion_for_the_original_one() {
    let mut session = running(b"G1 X1 S0\n");
    session.tick(250);
    status(&mut session, 250);
    assert_eq!(write(&mut session, 251).unwrap().0, WriteKind::Ordinary);
    // The final acknowledgement arrives after the query was written.
    session.receive(b"ok\n", 260).unwrap();
    session.tick(1_250);
    status(&mut session, 1_250);
    assert!(session.next_write().unwrap().is_none());
    session.receive(IDLE, 1_260).unwrap();
    assert_eq!(session.state(), SessionState::Running);
    assert!(session.next_write().unwrap().is_none(), "quiet window");
    session.receive(IDLE, 1_270).unwrap();
    assert_eq!(session.state(), SessionState::Running, "duplicate report");
    session.tick(1_510);
    status(&mut session, 1_510);
    session.receive(IDLE, 1_520).unwrap();
    assert_eq!(session.state(), SessionState::Complete);
}

#[test]
fn repeats_do_not_extend_the_deadline_of_a_silent_status_channel_during_work() {
    let mut session = running(b"G1 X1 S0\nG1 X2 S0\n");
    session.tick(250);
    status(&mut session, 250);
    let mut repeats = 0;
    for now in (500..5_250).step_by(250) {
        session.tick(now);
        while let Some((kind, _)) = write(&mut session, now) {
            repeats += usize::from(kind == WriteKind::Status);
        }
        if now == 500 {
            // Acknowledgements alone are not liveness of the status channel.
            session.receive(b"ok\nok\n", 700).unwrap();
        }
        assert_eq!(session.state(), SessionState::Running, "{now}");
    }
    assert_eq!(repeats, 3);
    session.tick(5_250);
    assert_eq!(session.state(), SessionState::Uncertain);
    assert!(session
        .fault()
        .unwrap()
        .contains("status response timed out"));
}

#[test]
fn text_at_rest_is_noted_within_a_bound_and_faults_keep_their_meaning() {
    let mut session = idle();
    for record in [
        b"ets Jun  8 2016 00:22:57\r\n".as_slice(),
        b"[echo: G0]\n",
        b"<Idle|MPos:0.000,0.0\n",
        b"\x00\xff\x1b[0m\n",
    ] {
        session.receive(record, 0).unwrap();
        assert_eq!(session.state(), SessionState::Ready);
    }
    assert_eq!(session.console_evidence().len(), 4);
    for record in [b"ALARM:1\n".as_slice(), b"motor error\n", b"ok\n"] {
        let mut session = idle();
        let _ = session.receive(record, 0);
        assert!(
            !matches!(session.state(), SessionState::Ready),
            "{}",
            String::from_utf8_lossy(record)
        );
    }

    let mut session = idle();
    for _ in 0..64 {
        session.receive(b"noise\n", 0).unwrap();
    }
    // A valid report shows the controller is still speaking the protocol.
    session.receive(IDLE, 1).unwrap();
    for _ in 0..64 {
        session.receive(b"noise\n", 2).unwrap();
    }
    assert!(session.receive(b"noise\n", 3).is_err());
    assert_eq!(session.state(), SessionState::Error);
}

#[test]
fn text_during_work_is_still_a_protocol_error() {
    for record in [b"noise\n".as_slice(), b"\x00\n"] {
        let mut session = running(b"G1 X1 S0\n");
        assert_eq!(write(&mut session, 1).unwrap().0, WriteKind::Ordinary);
        assert!(session.receive(record, 2).is_err());
        assert_eq!(session.state(), SessionState::Uncertain);
    }
}

/// Acknowledges every line at once and reports the bytes it accepted.
#[derive(Default)]
struct InstantController {
    wire: Vec<u8>,
    replies: VecDeque<u8>,
    lines: usize,
    total: usize,
}

impl MachineTransport for InstantController {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        for &byte in bytes {
            match byte {
                b'?' => self.replies.extend(if self.lines == self.total {
                    IDLE.iter()
                } else {
                    b"<Run|WPos:0.000,0.000,0.000|FS:500,0>\r\n".iter()
                }),
                _ => {
                    self.wire.push(byte);
                    if byte == b'\n' {
                        self.lines += 1;
                        self.replies.extend(b"ok\r\n");
                    }
                }
            }
        }
        Ok(bytes.len())
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        let count = buffer.len().min(self.replies.len());
        if count == 0 {
            return Ok(TransportPoll::NoData);
        }
        for (slot, byte) in buffer.iter_mut().zip(self.replies.drain(..count)) {
            *slot = byte;
        }
        Ok(TransportPoll::Read(count))
    }
}

fn raster_program(lines: usize) -> Vec<u8> {
    let mut program = b"G90\nM4 S0\n".to_vec();
    for line in 0..lines {
        program.extend_from_slice(
            format!("G1X{}.{}S{}\n", line % 400, line % 10, line % 1000).as_bytes(),
        );
    }
    program.extend_from_slice(b"M5\n");
    program
}

/// Polls needed to stream the program; one poll is one turn of the worker loop.
fn polls_to_complete(dialect: ControllerDialect, program: &[u8], single_write: bool) -> usize {
    let mut session = GrblSession::new(profile(dialect), 5_000).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap(),
            0,
        )
        .unwrap();
    let mut controller = InstantController {
        total: program.iter().filter(|&&byte| byte == b'\n').count(),
        ..Default::default()
    };
    let mut polls = 0;
    while session.state() != SessionState::Complete {
        polls += 1;
        let now = polls as u64 * 3;
        if single_write {
            // The loop of revision 723: one write, one read, one tick.
            if let Some(pending) = session.next_write().unwrap() {
                let count = controller.write(&pending.bytes).unwrap();
                session.advance_write(pending.kind, count, now).unwrap();
            }
            let mut received = [0_u8; 4_096];
            if let TransportPoll::Read(count) = controller.read(&mut received).unwrap() {
                session.receive(&received[..count], now).unwrap();
            }
            session.tick(now);
        } else {
            session.poll_transport(&mut controller, now).unwrap();
        }
        assert!(polls < 1_000_000, "{:?}", session.state());
    }
    assert_eq!(
        controller.wire, program,
        "the program reaches the wire unchanged"
    );
    polls
}

#[test]
fn a_poll_fills_the_receive_credit_and_the_wire_stays_byte_identical() {
    let program = raster_program(5_000);
    let before = polls_to_complete(ControllerDialect::Grbl11h, &program, true);
    let after = polls_to_complete(ControllerDialect::Grbl11h, &program, false);
    eprintln!("724 throughput: {before} polls before, {after} after, for 5003 lines");
    assert!(before > 5_000, "{before}");
    assert!(after * 4 < before, "{after} vs {before}");
    // One line per acknowledgement stays the FluidNC rule.
    let fluid = polls_to_complete(ControllerDialect::FluidNcLaser, &program, false);
    assert!(fluid > 5_000, "{fluid}");
}
