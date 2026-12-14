//! Deterministic transport endurance; never opens an operating-system port.
use super::*;
use crate::machine::{CoordinateMode, HomingAssumption, OriginCorner};

struct Link {
    now: u64,
    stall_ms: u64,
    next_ack: u64,
    replies: VecDeque<(u64, Vec<u8>)>,
    active_reply: Vec<u8>,
    line: Vec<u8>,
    ordinary: Vec<u8>,
    lines: usize,
    total: usize,
    calls: usize,
    resets: usize,
    disconnect_at: Option<u64>,
    drop_ack: Option<usize>,
    duplicate_ack: Option<usize>,
    silence_at: Option<u64>,
    random: Option<u64>,
    gaps: Vec<(u64, u64)>,
}
impl Link {
    fn stalled(&self) -> bool {
        (self.now >= 1000 && self.now % 17_000 < self.stall_ms)
            || self
                .gaps
                .iter()
                .any(|&(start, end)| start <= self.now && self.now < end)
    }
    fn chunk(&mut self, limit: usize) -> usize {
        if let Some(seed) = &mut self.random {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            1 + (*seed as usize % limit)
        } else {
            1 + self.calls % limit
        }
    }
}
impl MachineTransport for Link {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.stalled() {
            return Ok(0);
        }
        self.calls += 1;
        let count = bytes.len().min(self.chunk(11));
        for &byte in &bytes[..count] {
            match byte {
                b'?' => self.replies.push_back((
                    self.now,
                    format!(
                        "<{}|WPos:{:.3},0,0|FS:0,0>\r\n",
                        if self.lines == self.total {
                            "Idle"
                        } else {
                            "Run"
                        },
                        self.lines as f64 / 1000.0
                    )
                    .into_bytes(),
                )),
                0x18 => self.resets += 1,
                other => {
                    self.ordinary.push(other);
                    self.line.push(other);
                    if other == b'\n' {
                        self.lines += 1;
                        self.line.clear();
                        self.next_ack = self.next_ack.max(self.now) + 200;
                        if self.drop_ack != Some(self.lines) {
                            self.replies.push_back((self.next_ack, b"ok\r\n".to_vec()));
                        }
                        if self.duplicate_ack == Some(self.lines) {
                            self.replies.push_back((self.next_ack, b"ok\r\n".to_vec()));
                        }
                    }
                }
            }
        }
        Ok(count)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.disconnect_at.is_some_and(|at| self.now >= at) {
            return Ok(TransportPoll::Disconnected);
        }
        if self.stalled() || self.silence_at.is_some_and(|at| self.now >= at) {
            return Ok(TransportPoll::NoData);
        }
        if self.active_reply.is_empty() {
            let Some((index, _)) = self
                .replies
                .iter()
                .enumerate()
                .filter(|(_, (due, _))| *due <= self.now)
                .min_by_key(|(_, (due, _))| *due)
            else {
                return Ok(TransportPoll::NoData);
            };
            self.active_reply = self.replies.remove(index).unwrap().1;
        }
        // Finish each serial record before delivering another; due times retain
        // FIFO ACK order while allowing independent status pushes between ACKs.
        let chunk = self.chunk(64);
        let n = self.active_reply.len().min(bytes.len()).min(chunk);
        bytes[..n].copy_from_slice(&self.active_reply[..n]);
        self.active_reply.drain(..n);
        Ok(TransportPoll::Read(n))
    }
}
fn fixture(lines: usize, stall_ms: u64) -> (GrblSession, Link, Vec<u8>) {
    fixture_for_release(lines, stall_ms, "1.1h")
}
fn fixture_for_release(lines: usize, stall_ms: u64, release: &str) -> (GrblSession, Link, Vec<u8>) {
    let profile = MachineProfile {
        id: "fault-bench".into(),
        name: "Offline fault bench".into(),
        serial_port: "virtual://fault-bench".into(),
        baud: 115_200,
        workspace_mm: [400.; 2],
        s_max: 1000,
        version_prefix: release.into(),
        coordinate_mode: CoordinateMode::ManualPositioning,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    };
    let bytes = (0..lines)
        .map(|i| format!("G1 X{} F100 S0\n", i % 100))
        .collect::<String>()
        .into_bytes();
    let mut session = GrblSession::new(profile, 5000).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(bytes.clone())).unwrap(),
            0,
        )
        .unwrap();
    let link = Link {
        now: 0,
        stall_ms,
        next_ack: 0,
        replies: VecDeque::new(),
        active_reply: vec![],
        line: vec![],
        ordinary: vec![],
        lines: 0,
        total: lines,
        calls: 0,
        resets: 0,
        disconnect_at: None,
        drop_ack: None,
        duplicate_ack: None,
        silence_at: None,
        random: None,
        gaps: vec![],
    };
    (session, link, bytes)
}
fn endurance(duration_ms: u64, stall_ms: u64) {
    endurance_for_release(duration_ms, stall_ms, "1.1h")
}
fn endurance_for_release(duration_ms: u64, stall_ms: u64, release: &str) {
    let lines = (duration_ms / 200) as usize;
    let (mut session, mut link, expected) = fixture_for_release(lines, stall_ms, release);
    // ACK latency plus fragmented writes accumulates with one outstanding line.
    // Keep the requested minimum simulated duration and allow the serial
    // handshake to finish every byte within its explicit per-line budget.
    let completion_budget_ms = duration_ms.saturating_mul(2).saturating_add(60_000);
    for now in (0..completion_budget_ms).step_by(10) {
        link.now = now;
        session.poll_transport(&mut link, now).unwrap();
        assert!(session.progress().reserved_rx_bytes <= 127);
        if session.state() == SessionState::Complete {
            break;
        }
        assert_eq!(
            session.state(),
            SessionState::Running,
            "at {now}, stall {stall_ms}: {:?}",
            session.fault()
        );
    }
    assert_eq!(
        session.state(),
        SessionState::Complete,
        "{release} {duration_ms}ms"
    );
    assert!(link.now >= duration_ms);
    assert_eq!(link.ordinary, expected);
    assert_eq!(session.progress().acknowledged_lines, lines);
    assert_eq!(link.resets, 0);
}
#[test]
fn short_usb_delivery_gaps_continue_without_reset_or_replay() {
    for gap in [10, 50, 100, 250, 500, 1000, 2000] {
        endurance(60_000, gap);
    }
}
#[test]
fn two_eight_and_twenty_four_logical_hours_preserve_exact_stream() {
    for hours in [2, 8, 24] {
        endurance(hours * 3_600_000, 500);
    }
}
#[test]
fn actual_endpoint_loss_is_uncertain_without_ordinary_replay() {
    let (mut session, mut link, _) = fixture(100, 0);
    link.disconnect_at = Some(500);
    for now in (0..=500).step_by(10) {
        link.now = now;
        session.poll_transport(&mut link, now).unwrap();
    }
    assert_eq!(session.state(), SessionState::Uncertain);
    assert!(session.next_write().unwrap().is_none());
}

#[test]
fn lost_ack_and_prolonged_silence_never_report_completion() {
    for silence in [false, true] {
        let (mut session, mut link, _) = fixture(20, 0);
        if silence {
            link.silence_at = Some(500);
        } else {
            link.drop_ack = Some(1);
        }
        for now in (0..20_000).step_by(10) {
            link.now = now;
            session.poll_transport(&mut link, now).unwrap();
            if session.state() == SessionState::Uncertain {
                break;
            }
            assert_eq!(session.state(), SessionState::Running);
        }
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(session
            .next_write()
            .unwrap()
            .is_none_or(|p| p.kind != WriteKind::Ordinary));
    }
}
#[test]
fn extra_ack_at_drained_boundary_fails_closed() {
    let (mut session, mut link, _) = fixture(1, 0);
    link.duplicate_ack = Some(1);
    let mut rejected = false;
    for now in (0..2000).step_by(10) {
        link.now = now;
        if session.poll_transport(&mut link, now).is_err() {
            rejected = true;
            break;
        }
    }
    assert!(rejected);
    assert_eq!(session.state(), SessionState::Uncertain);
    assert!(session
        .fault()
        .unwrap()
        .contains("Unexpected GRBL acknowledgement"));
}

#[test]
fn seeded_fragmentation_and_short_gap_corpus_preserves_exact_jobs() {
    for seed in 1..=256u64 {
        let (mut session, mut link, expected) = fixture(100, 0);
        link.random = Some(seed);
        for interval in 0..12 {
            let start = interval * 6000 + (link.chunk(1000) as u64);
            let duration = link.chunk(2000) as u64;
            link.gaps.push((start, start + duration));
        }
        for now in (0..100_000).step_by(5) {
            link.now = now;
            session
                .poll_transport(&mut link, now)
                .unwrap_or_else(|error| panic!("seed {seed} at {now}: {error}"));
            assert!(session.progress().reserved_rx_bytes <= 127, "seed {seed}");
            if session.state() == SessionState::Complete {
                break;
            }
            assert_eq!(
                session.state(),
                SessionState::Running,
                "seed {seed} at {now}: {:?}",
                session.fault()
            );
        }
        assert_eq!(session.state(), SessionState::Complete, "seed {seed}");
        assert_eq!(link.ordinary, expected, "seed {seed}");
        assert_eq!(session.progress().acknowledged_lines, 100, "seed {seed}");
        assert_eq!(link.resets, 0, "seed {seed}");
    }
}

#[test]
fn every_partial_line_cut_preserves_resume_suffix_and_discards_stop_suffix() {
    for stopping in [false, true] {
        let (_, _, expected) = fixture(1, 0);
        for cut in 1..expected.len() {
            let (mut session, _, _) = fixture(1, 0);
            let pending = session.next_write().unwrap().unwrap();
            assert_eq!(pending.kind, WriteKind::Ordinary);
            session.advance_write(pending.kind, cut, 1).unwrap();
            let mut ordinary = pending.bytes[..cut].to_vec();
            if stopping {
                session.stop().unwrap();
            } else {
                session.hold().unwrap();
            }
            let hold = session.next_write().unwrap().unwrap();
            assert_eq!(hold.bytes, b"!");
            session.advance_write(hold.kind, 1, 2).unwrap();
            session.receive(b"<Hold:0|WPos:0,0,0|FS:0,0>\n", 3).unwrap();
            if stopping {
                let reset = session.next_write().unwrap().unwrap();
                assert_eq!(reset.bytes, [0x18]);
                session.advance_write(reset.kind, 1, 4).unwrap();
                session.receive(b"Grbl 1.1h ['$' for help]\n", 5).unwrap();
                assert!(session.next_write().unwrap().is_none());
                assert_eq!(ordinary, expected[..cut]);
            } else {
                assert_eq!(session.state(), SessionState::Holding);
                session.resume().unwrap();
                let resume = session.next_write().unwrap().unwrap();
                assert_eq!(resume.bytes, b"~");
                session.advance_write(resume.kind, 1, 4).unwrap();
                let confirmation = session.next_write().unwrap().unwrap();
                assert_eq!(confirmation.kind, WriteKind::Status);
                session.advance_write(confirmation.kind, 1, 4).unwrap();
                session.receive(b"<Idle|WPos:0,0,0|FS:0,0>\n", 4).unwrap();
                let suffix = session.next_write().unwrap().unwrap();
                assert_eq!(suffix.kind, WriteKind::Ordinary);
                assert_eq!(suffix.bytes, expected[cut..]);
                session
                    .advance_write(suffix.kind, suffix.bytes.len(), 5)
                    .unwrap();
                ordinary.extend_from_slice(&suffix.bytes);
                assert_eq!(ordinary, expected);
                session.receive(b"ok\n", 6).unwrap();
                let status = session.next_write().unwrap().unwrap();
                assert_eq!(status.kind, WriteKind::Status);
                session.advance_write(status.kind, 1, 7).unwrap();
                session.receive(b"<Idle|WPos:0,0,0|FS:0,0>\n", 8).unwrap();
                assert_eq!(session.state(), SessionState::Complete);
            }
        }
    }
}

#[test]
fn controller_initiated_hold_blocks_ordinary_stream_without_host_hold_request() {
    let (mut session, _, _) = fixture(100, 0);
    let first = session.next_write().unwrap().unwrap();
    session
        .advance_write(first.kind, first.bytes.len(), 1)
        .unwrap();
    session.receive(b"ok\n", 2).unwrap();
    session
        .receive(b"<Hold:1|WPos:0,0,0|FS:100,0>\n", 3)
        .unwrap();
    assert_eq!(session.state(), SessionState::HoldRequested);
    assert!(session
        .next_write()
        .unwrap()
        .is_none_or(|write| write.kind != WriteKind::Ordinary));
    session.receive(b"<Hold:0|WPos:0,0,0|FS:0,0>\n", 4).unwrap();
    assert_eq!(session.state(), SessionState::Holding);
    assert!(session
        .next_write()
        .unwrap()
        .is_none_or(|write| write.kind != WriteKind::Ordinary));
}

fn externally_held() -> GrblSession {
    let (mut session, _, _) = fixture(2, 0);
    let first = session.next_write().unwrap().unwrap();
    session
        .advance_write(first.kind, first.bytes.len(), 1)
        .unwrap();
    session
        .receive(b"ok\n<Hold:0|WPos:0,0,0|FS:0,0>\n", 2)
        .unwrap();
    assert_eq!(session.state(), SessionState::Holding);
    session
}
#[test]
fn resume_drains_old_status_and_requires_post_command_confirmation() {
    for old_before_resume_write in [false, true] {
        let mut session = externally_held();
        session.tick(250);
        let old_query = session.next_write().unwrap().unwrap();
        assert_eq!(old_query.kind, WriteKind::Status);
        session.advance_write(old_query.kind, 1, 250).unwrap();
        session.resume().unwrap();
        if old_before_resume_write {
            session.receive(b"<Hold:0|WPos:0,0,0>\n", 251).unwrap();
        }
        assert_eq!(session.state(), SessionState::Running);
        let resume = session.next_write().unwrap().unwrap();
        assert_eq!(resume.bytes, b"~");
        session.advance_write(resume.kind, 1, 252).unwrap();
        if !old_before_resume_write {
            assert!(session.next_write().unwrap().is_none());
            session.receive(b"<Hold:0|WPos:0,0,0>\n", 252).unwrap();
        }
        let query = session.next_write().unwrap().unwrap();
        assert_eq!(query.kind, WriteKind::Status);
        session.advance_write(query.kind, 1, 253).unwrap();
        session.receive(b"<Hold:0|WPos:0,0,0>\n", 254).unwrap();
        assert!(session.next_write().unwrap().is_none());
        session.tick(503);
        let query = session.next_write().unwrap().unwrap();
        assert_eq!(query.kind, WriteKind::Status);
        session.advance_write(query.kind, 1, 503).unwrap();
        session.receive(b"<Run|WPos:0.1,0,0>\n", 504).unwrap();
        assert_eq!(
            session.next_write().unwrap().unwrap().kind,
            WriteKind::Ordinary
        );
    }
}
#[test]
fn stop_supersedes_unsent_resume_without_releasing_job() {
    let mut session = externally_held();
    session.resume().unwrap();
    session.stop().unwrap();
    assert_eq!(session.next_write().unwrap().unwrap().bytes, b"!");
    assert!(session.resume_phase.is_none());
}
#[test]
fn resume_confirmation_deadline_is_bounded_even_with_healthy_hold_status() {
    let mut session = externally_held();
    assert!(session.in_flight.is_empty());
    assert_eq!(session.reserved_rx_bytes, 0);
    session.resume().unwrap();
    let resume = session.next_write().unwrap().unwrap();
    session.advance_write(resume.kind, 1, 3).unwrap();
    for now in (4..6000).step_by(250) {
        session.tick(now);
        if session.state() == SessionState::Uncertain {
            break;
        }
        if let Some(query) = session.next_write().unwrap() {
            assert_eq!(query.kind, WriteKind::Status);
            session.advance_write(query.kind, 1, now).unwrap();
            session.receive(b"<Hold:0|WPos:0,0,0>\n", now + 1).unwrap();
        }
    }
    assert_eq!(session.state(), SessionState::Uncertain);
}

fn blocking_program(bytes: &[u8]) -> GrblSession {
    let profile = fixture(1, 0).0.profile.clone();
    let mut session = GrblSession::new(profile, 1000).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec())).unwrap(),
            0,
        )
        .unwrap();
    while let Some(write) = session.next_write().unwrap() {
        assert_eq!(write.kind, WriteKind::Ordinary);
        session
            .advance_write(write.kind, write.bytes.len(), 1)
            .unwrap();
    }
    session
}

fn fresh_idle(session: &mut GrblSession, now: u64) {
    session.tick(now);
    assert_eq!(
        session.state(),
        SessionState::Running,
        "{:?}",
        session.fault()
    );
    if let Some(query) = session.next_write().unwrap() {
        assert_eq!(query.kind, WriteKind::Status);
        session.advance_write(query.kind, 1, now).unwrap();
        session.receive(b"<Idle|WPos:0,0,0>\n", now + 1).unwrap();
    }
}

#[test]
fn declared_dwell_waits_for_real_ack_and_fails_after_its_finite_budget() {
    for seconds in [7, 3600] {
        let program = format!("G4 P{seconds}\nG1 X1\n");
        for lose_ack in [false, true] {
            let mut session = blocking_program(program.as_bytes());
            let duration = seconds * 1000;
            for now in (250..duration + 1000).step_by(250) {
                fresh_idle(&mut session, now);
                assert_eq!(session.progress().acknowledged_lines, 0);
            }
            if lose_ack {
                session.tick(duration + 1002);
                assert_eq!(session.state(), SessionState::Uncertain);
            } else {
                session.receive(b"ok\nok\n", duration + 1000).unwrap();
                assert_eq!(session.state(), SessionState::Running);
                let query = session.next_write().unwrap().unwrap();
                assert_eq!(query.kind, WriteKind::Status);
                session
                    .advance_write(query.kind, 1, duration + 1001)
                    .unwrap();
                session
                    .receive(b"<Idle|WPos:1,0,0>\n", duration + 1002)
                    .unwrap();
                assert_eq!(session.state(), SessionState::Complete);
            }
        }
    }
}

#[test]
fn queued_or_acknowledged_dwell_never_masks_an_ordinary_lost_ack() {
    for dwell_first in [false, true] {
        let mut session = blocking_program(if dwell_first {
            b"G4 P3600\nG1 X1\n"
        } else {
            b"G1 X1\nG4 P3600\n"
        });
        if dwell_first {
            session.receive(b"ok\n", 2).unwrap();
        }
        for now in (250..=1000).step_by(250) {
            fresh_idle(&mut session, now);
        }
        session.tick(1003);
        assert_eq!(session.state(), SessionState::Uncertain);
    }
}

#[test]
fn declared_dwell_does_not_extend_status_response_deadline() {
    let mut session = blocking_program(b"G4 P3600\n");
    session.tick(250);
    let query = session.next_write().unwrap().unwrap();
    assert_eq!(query.kind, WriteKind::Status);
    session.advance_write(query.kind, 1, 250).unwrap();
    session.tick(1251);
    assert_eq!(session.state(), SessionState::Uncertain);
    assert!(session.fault().unwrap().contains("status response"));
}

#[test]
fn firmware_profile_variants_preserve_exact_stream_for_two_and_twenty_four_logical_hours() {
    for release in [
        "1.1f",
        "creality-falcon2-pro",
        "grblhal-xyz",
        "fluidnc-laser",
    ] {
        for hours in [2, 24] {
            endurance_for_release(hours * 3_600_000, 500, release);
        }
        for fault in ["disconnect", "lost_ack", "silence"] {
            let (mut session, mut link, _) = fixture_for_release(20, 0, release);
            match fault {
                "disconnect" => link.disconnect_at = Some(500),
                "lost_ack" => link.drop_ack = Some(1),
                "silence" => link.silence_at = Some(500),
                _ => unreachable!(),
            }
            for now in (0..20_000).step_by(10) {
                link.now = now;
                session.poll_transport(&mut link, now).unwrap();
                if session.state() == SessionState::Uncertain {
                    break;
                }
                assert_eq!(session.state(), SessionState::Running, "{release} {fault}");
            }
            assert_eq!(
                session.state(),
                SessionState::Uncertain,
                "{release} {fault}"
            );
            assert!(session
                .next_write()
                .unwrap()
                .is_none_or(|pending| pending.kind != WriteKind::Ordinary));
        }
    }
}
