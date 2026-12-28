use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

struct CaptureProbe {
    inner: VirtualController,
    corrupt: bool,
    writes: Arc<Mutex<Vec<u8>>>,
}
impl MachineTransport for CaptureProbe {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = self.inner.write(&bytes[..bytes.len().min(1)])?;
        self.writes
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        if self.corrupt {
            for record in &mut self.inner.reads {
                if record.starts_with(b"[G54:") {
                    *record = b"[G54:nan,nan,0.000]\r\n".to_vec();
                }
            }
        }
        Ok(count)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        self.inner.read(&mut buffer[..1])
    }
}
fn session_with_one_written_line() -> GrblSession {
    let mut session = GrblSession::new(profile(), 5000).unwrap();
    session
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap(),
            0,
        )
        .unwrap();
    let write = session.next_write().unwrap().unwrap();
    session
        .advance_write(write.kind, write.bytes.len(), 1)
        .unwrap();
    session
}

#[test]
fn published_status_takes_code_and_text_from_the_same_cause() {
    use crate::machine::{ControllerCode, Interruption};
    for (record, text) in [
        ("error:20", "Controller rejected command: error:20"),
        ("ALARM:1", "ALARM:1"),
    ] {
        let mut session = session_with_one_written_line();
        session
            .receive(format!("{record}\r\n").as_bytes(), 2)
            .unwrap();
        let cause = session.fault_cause().unwrap();
        assert_eq!(cause.text, text);
        assert_eq!(cause.code, ControllerCode::from_record(record));
        assert!(cause.code.is_some());
        let published = status(&session, None, &cause, None);
        assert_eq!(published.message, text);
        assert_eq!(published.controller_code, cause.code);
        // The same sentence as plain text never gains a code.
        assert_eq!(status(&session, None, text, None).controller_code, None);
        // The reset note extends the same cause; its code is unchanged.
        session.note_fault_reset_result(Err("driver text error:99".into()));
        let noted = session.fault_cause().unwrap();
        assert_eq!(
            noted.text,
            format!("{text}; Fault reset could not be transmitted: driver text error:99")
        );
        assert_eq!(noted.code, cause.code);
        // Interruption evidence keeps the code of its own cause. A message
        // written by the handle, such as the watchdog text, carries none.
        let evidence = Interruption::new(&cause);
        assert_eq!((evidence.cause.as_str(), evidence.code), (text, cause.code));
        let mut current = status(&session, None, &noted, None);
        current.interruption = Some(evidence);
        current.note("Machine communication call stalled: write exceeded 3000 ms");
        assert_eq!(current.controller_code, None);
        assert_eq!(current.interruption.unwrap().code, cause.code);
    }
}

#[test]
fn only_a_whole_code_record_gives_the_fault_a_code_and_a_later_fault_replaces_it() {
    let mut session = session_with_one_written_line();
    session
        .receive(
            b"error:20; Fault reset byte transmitted; physical stop remains unverified\r\n",
            2,
        )
        .unwrap();
    let cause = session.fault_cause().unwrap();
    assert_eq!(
        cause.text,
        "Controller rejected command: error:20; Fault reset byte transmitted; physical stop remains unverified"
    );
    assert_eq!(cause.code, None);
    assert_eq!(session.state(), SessionState::Stopping);

    let mut session = session_with_one_written_line();
    session.receive(b"error:20\r\n", 2).unwrap();
    assert!(session.fault_cause().unwrap().code.is_some());
    assert!(session.receive(b"unexpected\r\n", 3).is_err());
    let replaced = session.fault_cause().unwrap();
    assert_eq!(replaced.text, "Unknown GRBL response: unexpected");
    assert_eq!(replaced.code, None);
}

#[test]
fn connection_capture_retains_rejected_offset_and_never_adds_transport_writes() {
    for corrupt in [false, true] {
        let mut baseline = None;
        for enabled in [false, true] {
            let capture = super::super::ConnectionCapture::new();
            let writes = Arc::new(Mutex::new(Vec::new()));
            let probe = CaptureProbe {
                inner: VirtualController::new(),
                corrupt,
                writes: writes.clone(),
            };
            let mut runtime = RuntimeHandle::connect_factory_with_capture(
                profile(),
                move || Ok(probe),
                enabled.then(|| capture.clone()),
                None,
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let state = runtime.poll().state;
                if matches!(state, RuntimeState::Ready | RuntimeState::Diagnostics) {
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            let snapshot = capture.snapshot().unwrap();
            let captured = serde_json::to_string(&snapshot).unwrap();
            if corrupt {
                assert!(runtime
                    .status()
                    .message
                    .contains("G54 axis X must be finite"));
                assert_eq!(runtime.status().state, RuntimeState::Diagnostics);
            } else {
                assert_eq!(runtime.status().state, RuntimeState::Ready);
            }
            let tx = writes.lock().unwrap().clone();
            if let Some(before) = &baseline {
                assert_eq!(&tx, before);
            } else {
                baseline = Some(tx.clone());
            }
            assert!(!tx.contains(&0x18));
            assert_eq!(
                tx,
                if corrupt {
                    b"$I\n$$\n$G\n$#\n".to_vec()
                } else {
                    b"$I\n$$\n$G\n$#\n?".to_vec()
                }
            );
            if enabled {
                let rx = snapshot
                    .records
                    .iter()
                    .filter(|r| r.direction == "rx")
                    .map(|r| r.text.as_str())
                    .collect::<String>();
                if corrupt {
                    assert!(rx.contains("[G54:nan,nan,0.000]"));
                }
                assert_ne!(snapshot.outcome, "observing");
                if !corrupt {
                    runtime.tx.try_send(Command::RefreshStatus).unwrap();
                }
                thread::sleep(Duration::from_millis(20));
                assert_eq!(
                    serde_json::to_string(&capture.snapshot().unwrap()).unwrap(),
                    captured
                );
            } else {
                assert!(snapshot.records.is_empty());
            }
            let _ = runtime.disconnect();
        }
    }
}
#[test]
fn malformed_initial_offsets_preserve_passive_diagnostics_without_any_more_writes() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let probe = CaptureProbe {
        inner: VirtualController::new(),
        corrupt: true,
        writes: writes.clone(),
    };
    let mut runtime = RuntimeHandle::connect(profile(), probe).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(runtime.poll().state, RuntimeState::Diagnostics) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(10));
    assert!(
        runtime.connection_alive(),
        "offset diagnostics must retain its read-only transport"
    );
    assert!(runtime
        .fresh_work_position(Duration::from_secs(2))
        .is_none());
    assert!(runtime.origin_admission(&profile()).is_err());
    assert!(runtime.query("?").is_err());
    let baseline = writes.lock().unwrap().clone();
    runtime.tx.try_send(Command::RefreshStatus).unwrap();
    runtime.tx.try_send(Command::Hold).unwrap();
    runtime.tx.try_send(Command::Stop).unwrap();
    thread::sleep(Duration::from_millis(30));
    assert_eq!(*writes.lock().unwrap(), baseline);
    runtime.disconnect().unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while runtime.connection_alive() {
        runtime.poll();
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(*writes.lock().unwrap(), baseline);
}

#[test]
fn connection_capture_finishes_when_factory_open_fails() {
    let capture = super::super::ConnectionCapture::new();
    let mut runtime = RuntimeHandle::connect_factory_with_capture::<VirtualController, _>(
        profile(),
        || Err("synthetic open failure".into()),
        Some(capture.clone()),
        None,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while runtime.poll().state != RuntimeState::Error {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(capture.snapshot().unwrap().outcome, "open_failed");
    assert!(capture.snapshot().unwrap().records.is_empty());
}

#[test]
fn observation_clock_includes_transport_factory_delay() {
    let profile = profile();
    let mut runtime = RuntimeHandle::connect_factory(profile.clone(), || {
        thread::sleep(Duration::from_millis(50));
        Ok(VirtualController::new())
    })
    .unwrap();
    let admission = wait_origin_ready(&mut runtime, &profile);
    assert!(
        admission.coordinates.observed_ms >= 50,
        "worker observation discarded factory time: {:?}",
        admission.coordinates
    );
    assert!(runtime.clock.elapsed().as_millis() as u64 >= admission.coordinates.observed_ms);
    assert!(runtime.origin_review_current(&admission));
    assert!(runtime
        .fresh_work_position(Duration::from_secs(2))
        .is_some());
    assert_eq!(runtime.status().progress.total_lines, 0);
    runtime.disconnect().unwrap();
}

#[test]
fn future_position_timestamp_is_unavailable_instead_of_zero_age() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    runtime.status.work_position_mm = Some([12., 34.]);
    runtime.status.position_observed_ms = Some(runtime.clock.elapsed().as_millis() as u64 + 10_000);
    assert_eq!(runtime.fresh_work_position(Duration::from_secs(2)), None);
    runtime.disconnect().unwrap();
}

struct OwnerDropProbe {
    inner: Box<dyn MachineTransport + Send>,
    dropped: Arc<AtomicBool>,
    written: Arc<Mutex<Vec<u8>>>,
    stall_observation: bool,
    stall_program: bool,
}
impl Drop for OwnerDropProbe {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}
impl MachineTransport for OwnerDropProbe {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = self.inner.write(bytes)?;
        self.written
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        Ok(count)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.stall_observation
            || (self.stall_program
                && self
                    .written
                    .lock()
                    .unwrap()
                    .windows(2)
                    .any(|bytes| bytes == b"G1"))
        {
            return Ok(TransportPoll::NoData);
        }
        self.inner.read(bytes)
    }
}

#[test]
fn dropped_runtime_owner_releases_transport_in_every_worker_phase() {
    for phase in 0..5 {
        let dropped = Arc::new(AtomicBool::new(false));
        let written = Arc::new(Mutex::new(Vec::new()));
        let inner: Box<dyn MachineTransport + Send> = if phase >= 3 {
            let mut controller = HomeVirtual::new(Arc::new(Mutex::new(Vec::new())));
            controller.hold_home_ack = true;
            Box::new(controller)
        } else {
            Box::new(VirtualController::new())
        };
        let transport = OwnerDropProbe {
            inner,
            dropped: dropped.clone(),
            written: written.clone(),
            stall_observation: phase == 0,
            stall_program: phase == 2,
        };
        let mut runtime = RuntimeHandle::connect(
            if phase >= 3 {
                homing_profile()
            } else {
                profile()
            },
            transport,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        if phase == 0 {
            while runtime.poll().state != RuntimeState::Observing {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
        } else {
            let expected = if phase >= 3 {
                RuntimeState::NeedsHome
            } else {
                RuntimeState::Ready
            };
            while runtime.poll().state != expected {
                assert!(
                    Instant::now() < deadline,
                    "phase {phase}: {:?}",
                    runtime.status()
                );
                thread::sleep(Duration::from_millis(1));
            }
            if phase == 2 {
                runtime
                    .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap())
                    .unwrap();
                while runtime.poll().state != RuntimeState::Running
                    || !written
                        .lock()
                        .unwrap()
                        .windows(2)
                        .any(|bytes| bytes == b"G1")
                {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
            } else if phase == 4 {
                runtime
                    .home(runtime.status().home_admission.clone().unwrap())
                    .unwrap();
                while runtime.poll().state != RuntimeState::Homing {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
        let started = Instant::now();
        drop(runtime);
        while !dropped.load(Ordering::Acquire) {
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "phase {phase}: transport retained after owner Drop"
            );
            thread::sleep(Duration::from_millis(1));
        }
        eprintln!(
            "owner teardown phase {phase}: {:.3} ms",
            started.elapsed().as_secs_f64() * 1000.
        );
        let closed_bytes = written.lock().unwrap().clone();
        thread::sleep(Duration::from_millis(10));
        assert_eq!(
            *written.lock().unwrap(),
            closed_bytes,
            "phase {phase}: writes continued after resource release"
        );
        if phase == 4 {
            assert_eq!(
                closed_bytes.iter().filter(|byte| **byte == 0x18).count(),
                1,
                "closing an active Home must reset once before releasing transport"
            );
        }
        if phase == 0 || phase == 3 {
            assert!(!closed_bytes.windows(3).any(|bytes| bytes == b"$H\n"));
            assert!(!closed_bytes.windows(2).any(|bytes| bytes == b"G1"));
        }
    }
}

struct Virtual {
    reads: VecDeque<Vec<u8>>,
    written: Vec<u8>,
    line: Vec<u8>,
    partial: usize,
}
impl MachineTransport for Virtual {
    fn write(&mut self, b: &[u8]) -> Result<usize, String> {
        let n = b.len().min(self.partial.max(1));
        self.written.extend_from_slice(&b[..n]);
        for byte in &b[..n] {
            if *byte == b'?' {
                self.reads
                    .push_back(b"<Idle|MPos:0,0,0|FS:0,0>\r\n".to_vec());
            } else if *byte == b'\n' {
                match self.line.as_slice() {
                    b"$I" => self
                        .reads
                        .push_back(b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n".to_vec()),
                    b"$$" => self
                        .reads
                        .push_back(b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1\r\n".to_vec()),
                    b"$G" => self
                        .reads
                        .push_back(b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n".to_vec()),
                    b"$#" => self
                        .reads
                        .push_back(b"[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\n".to_vec()),
                    _ => {}
                }
                self.line.clear();
                self.reads.push_back(b"ok\r\n".to_vec());
            } else {
                self.line.push(*byte);
            }
        }
        Ok(n)
    }
    fn read(&mut self, b: &mut [u8]) -> Result<TransportPoll, String> {
        let Some(mut v) = self.reads.pop_front() else {
            return Ok(TransportPoll::NoData);
        };
        let n = v.len().min(b.len()).min(7);
        b[..n].copy_from_slice(&v[..n]);
        if n < v.len() {
            v.drain(..n);
            self.reads.push_front(v);
        }
        Ok(TransportPoll::Read(n))
    }
}

struct ScenarioVirtual {
    reads: VecDeque<Vec<u8>>,
    line: Vec<u8>,
    transcript: Arc<Mutex<Vec<u8>>>,
    s_max_by_observation: Vec<u32>,
    observation: usize,
    stall_observation: Option<usize>,
    hold_program_ack: bool,
    status_queries: usize,
    poison_status_query: Option<usize>,
    work_position: [f64; 2],
    hold_powered_ack: bool,
    powered_write_stalled: bool,
    fail_ordinary_after_m4: bool,
    fail_partial_m4: bool,
    fail_reset: bool,
    m4_seen: bool,
    final_position_mode: u8,
    shutdown_s0: usize,
    parameter_g54_x: f64,
    mpos_only: bool,
}

struct HomeVirtual {
    reads: VecDeque<Vec<u8>>,
    line: Vec<u8>,
    transcript: Arc<Mutex<Vec<u8>>>,
    alarm: bool,
    homing_enabled: bool,
    hold_home_ack: bool,
}

impl HomeVirtual {
    fn new(transcript: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            reads: VecDeque::from([b"Grbl 1.1h ['$' for help]\r\n".to_vec()]),
            line: vec![],
            transcript,
            alarm: true,
            homing_enabled: true,
            hold_home_ack: false,
        }
    }
}

impl MachineTransport for HomeVirtual {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = bytes.len().min(1);
        self.transcript
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        for &byte in &bytes[..count] {
            match byte {
                0x18 => {}
                b'?' => self.reads.push_back(
                    if self.alarm {
                        b"<Alarm|MPos:0,0,0>\r\n".as_slice()
                    } else {
                        b"<Idle|MPos:0,0,0>\r\n".as_slice()
                    }
                    .to_vec(),
                ),
                b'\n' => {
                    let command = String::from_utf8(std::mem::take(&mut self.line)).unwrap();
                    match command.as_str() {
                        "$I" => self
                            .reads
                            .push_back(b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n".to_vec()),
                        "$$" => self.reads.push_back(
                            format!(
                                "$13=0\r\n$22={}\r\n$30=1000\r\n$31=0\r\n$32=1\r\n",
                                u8::from(self.homing_enabled)
                            )
                            .into_bytes(),
                        ),
                        "$G" => self
                            .reads
                            .push_back(b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n".to_vec()),
                        "$#" => self
                            .reads
                            .push_back(b"[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\n".to_vec()),
                        "$H" => {
                            self.alarm = false;
                            if self.hold_home_ack {
                                continue;
                            }
                        }
                        _ => {}
                    }
                    self.reads.push_back(b"ok\r\n".to_vec());
                }
                other => self.line.push(other),
            }
        }
        Ok(count)
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        let Some(mut record) = self.reads.pop_front() else {
            return Ok(TransportPoll::NoData);
        };
        let count = record.len().min(bytes.len()).min(4);
        bytes[..count].copy_from_slice(&record[..count]);
        if count < record.len() {
            record.drain(..count);
            self.reads.push_front(record);
        }
        Ok(TransportPoll::Read(count))
    }
}

impl ScenarioVirtual {
    fn new(s_max_by_observation: Vec<u32>, transcript: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            reads: VecDeque::from([b"Grbl 1.1h ['$' for help]\r\n".to_vec()]),
            line: vec![],
            transcript,
            s_max_by_observation,
            observation: 0,
            stall_observation: None,
            hold_program_ack: false,
            status_queries: 0,
            poison_status_query: None,
            work_position: [0.0, 0.0],
            hold_powered_ack: false,
            powered_write_stalled: false,
            fail_ordinary_after_m4: false,
            fail_partial_m4: false,
            fail_reset: false,
            m4_seen: false,
            final_position_mode: 0,
            shutdown_s0: 0,
            parameter_g54_x: 0.0,
            mpos_only: false,
        }
    }

    fn stall_observation(mut self, observation: usize) -> Self {
        self.stall_observation = Some(observation);
        self
    }

    fn hold_program_ack(mut self) -> Self {
        self.hold_program_ack = true;
        self
    }

    fn poison_status_query(mut self, query: usize) -> Self {
        self.poison_status_query = Some(query);
        self
    }

    fn hold_powered_ack(mut self) -> Self {
        self.hold_powered_ack = true;
        self
    }

    fn fail_ordinary_after_m4(mut self) -> Self {
        self.fail_ordinary_after_m4 = true;
        self
    }

    fn fail_partial_m4(mut self) -> Self {
        self.fail_partial_m4 = true;
        self
    }

    fn fail_reset(mut self) -> Self {
        self.fail_reset = true;
        self
    }

    fn wrong_final_position(mut self) -> Self {
        self.final_position_mode = 1;
        self
    }

    fn missing_final_position(mut self) -> Self {
        self.final_position_mode = 2;
        self
    }

    fn mpos_only_with_g54_x(mut self, offset_mm: f64) -> Self {
        self.parameter_g54_x = offset_mm;
        self.mpos_only = true;
        self
    }
}

impl MachineTransport for ScenarioVirtual {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.fail_reset && bytes.first() == Some(&0x18) {
            self.transcript.lock().unwrap().push(0x18);
            return Err("synthetic reset write failure".into());
        }
        if self.fail_ordinary_after_m4
            && self.m4_seen
            && !bytes
                .first()
                .is_some_and(|byte| matches!(*byte, b'?' | b'!' | b'~' | 0x18))
        {
            return Err("synthetic powered write failure".into());
        }
        if self.fail_partial_m4 && self.line == b"M4" && bytes.first() != Some(&0x18) {
            return Err("synthetic partial M4 write failure".into());
        }
        if self.powered_write_stalled
            && !bytes
                .first()
                .is_some_and(|byte| matches!(*byte, b'?' | b'!' | b'~' | 0x18))
        {
            return Ok(0);
        }
        let count = bytes.len().min(2);
        self.transcript
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        for &byte in &bytes[..count] {
            match byte {
                b'!' => self
                    .reads
                    .push_back(b"<Hold:0|WPos:10,10,0|FS:0,0>\r\n".to_vec()),
                b'~' => self
                    .reads
                    .push_back(b"<Run|WPos:10,10,0|FS:0,0>\r\n".to_vec()),
                0x18 => self
                    .reads
                    .push_back(b"Grbl 1.1h ['$' for help]\r\n".to_vec()),
                b'?' => {
                    self.status_queries += 1;
                    if self.poison_status_query == Some(self.status_queries) {
                        self.reads
                            .push_back(b"<Idle|WPos:0,0,0|FS:0,0>\r\nALA".to_vec());
                        self.reads.push_back(b"RM:1\r\n".to_vec());
                    } else {
                        let final_status = self.m4_seen && self.shutdown_s0 >= 2;
                        let record = if self.mpos_only {
                            "<Idle|MPos:0.000,0.000,0|FS:0,0>\r\n".to_owned()
                        } else if final_status && self.final_position_mode == 2 {
                            "<Idle|FS:0,0>\r\n".to_owned()
                        } else {
                            let position = if final_status && self.final_position_mode == 1 {
                                [99.0, 99.0]
                            } else {
                                self.work_position
                            };
                            format!(
                                "<Idle|WPos:{:.3},{:.3},0|WCO:0.000,0.000,0|FS:0,0>\r\n",
                                position[0], position[1]
                            )
                        };
                        self.reads.push_back(record.into_bytes());
                    }
                }
                b'\n' => {
                    let command = String::from_utf8(self.line.clone()).unwrap();
                    self.line.clear();
                    let mut acknowledge = true;
                    match command.as_str() {
                        "$I" => {
                            self.observation += 1;
                            if self.stall_observation == Some(self.observation) {
                                acknowledge = false;
                            } else {
                                self.reads.push_back(
                                    b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n".to_vec(),
                                );
                            }
                        }
                        "$$" => {
                            let index = self.observation.saturating_sub(1);
                            let s_max = self
                                .s_max_by_observation
                                .get(index)
                                .copied()
                                .unwrap_or(1_000);
                            self.reads.push_back(
                                format!("$13=0\r\n$22=1\r\n$30={s_max}\r\n$31=0\r\n$32=1\r\n")
                                    .into_bytes(),
                            );
                        }
                        "$G" => self.reads.push_back(
                            b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n".to_vec(),
                        ),
                        "$#" => self.reads.push_back(
                            format!(
                                "[G54:{:.3},0.000,0.000]\r\n[G92:0.000,0.000,0.000]\r\n[TLO:0.000]\r\n",
                                self.parameter_g54_x
                            )
                            .into_bytes(),
                        ),
                        "$N" => self.reads.push_back(b"$N0=\r\n$N1=\r\n".to_vec()),
                        _ => {
                            acknowledge = !self.hold_program_ack
                                && (!self.hold_powered_ack || command != "M4 S0");
                            if self.hold_powered_ack && command == "M4 S0" {
                                self.powered_write_stalled = true;
                            }
                        }
                    }
                    if command == "M4 S0" {
                        self.m4_seen = true;
                    } else if self.m4_seen && command == "S0" {
                        self.shutdown_s0 += 1;
                    }
                    if command.split_whitespace().next() == Some("G1") {
                        for word in command.split_whitespace() {
                            if let Some(value) = word
                                .strip_prefix('X')
                                .and_then(|value| value.parse::<f64>().ok())
                            {
                                self.work_position[0] = value;
                            }
                            if let Some(value) = word
                                .strip_prefix('Y')
                                .and_then(|value| value.parse::<f64>().ok())
                            {
                                self.work_position[1] = value;
                            }
                        }
                    }
                    if acknowledge {
                        self.reads.push_back(b"ok\r\n".to_vec());
                    }
                }
                other => self.line.push(other),
            }
        }
        Ok(count)
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        let Some(mut record) = self.reads.pop_front() else {
            return Ok(TransportPoll::NoData);
        };
        let count = record.len().min(bytes.len()).min(3);
        bytes[..count].copy_from_slice(&record[..count]);
        if count < record.len() {
            record.drain(..count);
            self.reads.push_front(record);
        }
        Ok(TransportPoll::Read(count))
    }
}

fn wait_terminal(runtime: &mut RuntimeHandle) -> RuntimeStatus {
    for _ in 0..600 {
        let status = runtime.poll().clone();
        if matches!(
            status.state,
            RuntimeState::Ready | RuntimeState::Error | RuntimeState::NotReady
        ) {
            return status;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("virtual controller did not reach a terminal observation state")
}
fn profile() -> MachineProfile {
    MachineProfile {
        id: "virtual".into(),
        name: "Virtual".into(),
        serial_port: "virtual".into(),
        baud: 115200,
        workspace_mm: [400., 400.],
        s_max: 1000,
        version_prefix: "1.1h".into(),
        coordinate_mode: super::super::CoordinateMode::DeclaredBounds,
        origin: super::super::OriginCorner::LowerLeft,
        homing: super::super::HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}

fn wait_coordinates(runtime: &mut RuntimeHandle) -> CoordinateObservation {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = runtime.poll().clone();
        if let Some(coordinates) = status.coordinates.filter(|value| value.idle) {
            return coordinates;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn captured_start_reobserves_matching_idle_coordinates_before_program_bytes() {
    let profile = profile();
    let mut runtime = RuntimeHandle::connect_virtual(profile.clone()).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let coordinates = wait_coordinates(&mut runtime);
    let epoch = runtime
        .status()
        .observation
        .as_ref()
        .unwrap()
        .connection_epoch;
    let admission = CapturedStartAdmission::capture(&profile, &coordinates, epoch).unwrap();
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(b"G21 G17 G90 G94 G54\nM5 S0\n".to_vec()))
                .unwrap(),
            admission,
        )
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Complete {
            return;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        assert!(!matches!(
            status.state,
            RuntimeState::Error
                | RuntimeState::Uncertain
                | RuntimeState::Alarm
                | RuntimeState::Disconnected
        ));
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_origin_ready(runtime: &mut RuntimeHandle, profile: &MachineProfile) -> OriginAdmission {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        runtime.poll();
        if let Ok(admission) = runtime.origin_admission(profile) {
            return admission;
        }
        assert!(Instant::now() < deadline, "{}", runtime.status().message);
        thread::sleep(Duration::from_millis(2));
    }
}

struct OriginProbe {
    inner: VirtualController,
    written: Arc<Mutex<Vec<u8>>>,
    corrupt_after_origin: bool,
    pending: Vec<u8>,
}
impl MachineTransport for OriginProbe {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = self.inner.write(bytes)?;
        self.written
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        for byte in &bytes[..count] {
            if *byte == b'\n' {
                if self.corrupt_after_origin && self.pending.starts_with(b"G10 ") {
                    self.inner.work_position = [99., 99.];
                }
                self.pending.clear();
            } else if *byte >= b' ' {
                self.pending.push(*byte);
            }
        }
        Ok(count)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        self.inner.read(buffer)
    }
}

fn wait_origin_terminal(runtime: &mut RuntimeHandle) -> RuntimeStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = runtime.poll().clone();
        if matches!(
            status.state,
            RuntimeState::Complete | RuntimeState::Uncertain | RuntimeState::Error
        ) {
            return status;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn pending_jog_ignores_old_ready_and_completion_events() {
    let (tx, _commands) = mpsc::sync_channel(8);
    let (events, rx) = status_events::channel();
    let session = GrblSession::new(profile(), 5000).unwrap();
    let mut current = status(&session, None, "Pending jog", None);
    current.state = RuntimeState::JogStarting;
    current.jog_request = Some(9);
    let mut runtime = RuntimeHandle {
        console_epoch: None,
        manual_plan: None,
        profile: profile(),
        tx,
        rx,
        status: current,
        communication_notice: None,
        pending_origin: None,
        pending_jog: Some(9),
        clock: Instant::now(),
        controls: WorkerControls::default(),
    };
    events
        .send(status(&session, None, "Old Ready", None))
        .unwrap();
    let mut stale = status(&session, None, "Old jog complete", None);
    stale.jog_request = Some(8);
    events.send(stale).unwrap();
    assert_eq!(runtime.poll().state, RuntimeState::JogStarting);
    let mut fresh = status(&session, None, "Jog cancelled", None);
    fresh.jog_request = Some(9);
    events.send(fresh).unwrap();
    assert_eq!(runtime.poll().state, RuntimeState::Ready);
    assert!(runtime.pending_jog.is_none());
}

#[test]
fn typed_jog_cancel_returns_fresh_idle_without_hold_reset_or_replay() {
    let profile = profile();
    let written = Arc::new(Mutex::new(vec![]));
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        OriginProbe {
            inner: VirtualController::new(),
            written: written.clone(),
            corrupt_after_origin: false,
            pending: vec![],
        },
    )
    .unwrap();
    wait_origin_ready(&mut runtime, &profile);
    let jog = super::super::build_absolute_jog(&profile, [0., 0.], [50., 60.], 1000.).unwrap();
    assert!(runtime.start(jog.clone()).is_err());
    let baseline = written.lock().unwrap().len();
    runtime.start_jog(&profile, jog).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.poll().state != RuntimeState::Jogging {
        assert!(Instant::now() < deadline, "{}", runtime.status().message);
        thread::sleep(Duration::from_millis(2));
    }
    let cancelled_id = runtime.status().jog_request.unwrap();
    runtime.cancel_jog().unwrap();
    runtime.cancel_jog().unwrap();
    loop {
        let state = runtime.poll().clone();
        if matches!(state.state, RuntimeState::Ready | RuntimeState::Complete) {
            let c = state.coordinates.unwrap();
            assert!(c.idle);
            assert!(c.work_mm[0] < 50. && c.work_mm[1] < 60.);
            assert_eq!(c.wco_mm, [0., 0.]);
            break;
        }
        assert!(Instant::now() < deadline, "{}", state.message);
        assert!(!matches!(
            state.state,
            RuntimeState::Error | RuntimeState::Uncertain
        ));
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!runtime.jog_completed(cancelled_id));
    let wire = written.lock().unwrap()[baseline..].to_vec();
    assert_eq!(wire.iter().filter(|&&b| b == 0x85).count(), 1);
    for byte in [b'!', b'~', 0x18] {
        assert!(!wire.contains(&byte));
    }
    assert_eq!(wire.windows(3).filter(|w| *w == b"$J=").count(), 1);
    runtime.disconnect().unwrap();
}

#[test]
fn origin_request_never_adopts_a_previous_jobs_queued_complete_event() {
    let (tx, _commands) = mpsc::sync_channel(8);
    let (events, rx) = status_events::channel();
    let session = GrblSession::new(profile(), 5000).unwrap();
    let mut old = status(&session, None, "Old execution complete", None);
    old.state = RuntimeState::Complete;
    let mut current = old.clone();
    current.state = RuntimeState::Observing;
    current.origin_request = Some(7);
    let mut runtime = RuntimeHandle {
        console_epoch: None,
        manual_plan: None,
        profile: profile(),
        tx,
        rx,
        status: current.clone(),
        communication_notice: None,
        pending_origin: Some(7),
        pending_jog: None,
        clock: Instant::now(),
        controls: WorkerControls::default(),
    };
    events.send(old.clone()).unwrap();
    events.send(current).unwrap();
    events.send(old.clone()).unwrap();
    assert_eq!(runtime.poll().state, RuntimeState::Observing);
    assert_eq!(runtime.pending_origin, Some(7));
    old.origin_request = Some(7);
    old.message = "Origin updated and verified".into();
    events.send(old).unwrap();
    assert_eq!(runtime.poll().state, RuntimeState::Complete);
    assert!(runtime.pending_origin.is_none());
}

#[test]
fn typed_origin_set_and_clear_prove_unchanged_machine_position() {
    let profile = profile();
    let written = Arc::new(Mutex::new(vec![]));
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        OriginProbe {
            inner: VirtualController::new(),
            written: written.clone(),
            corrupt_after_origin: false,
            pending: vec![],
        },
    )
    .unwrap();
    wait_origin_ready(&mut runtime, &profile);
    let jog = super::super::build_absolute_jog(&profile, [0., 0.], [20., 30.], 1000.).unwrap();
    runtime.start_jog(&profile, jog).unwrap();
    let status = wait_origin_terminal(&mut runtime);
    assert_eq!(status.state, RuntimeState::Complete, "{}", status.message);
    for (action, work, offset) in [
        (OriginAction::Set, [0., 0.], [20., 30.]),
        (OriginAction::Clear, [20., 30.], [0., 0.]),
    ] {
        let admission = wait_origin_ready(&mut runtime, &profile);
        let baseline = written.lock().unwrap().len();
        runtime.change_origin(action, admission).unwrap();
        let result = wait_origin_terminal(&mut runtime);
        assert_eq!(result.state, RuntimeState::Complete, "{}", result.message);
        let coordinates = result.coordinates.unwrap();
        assert!(coordinates.idle);
        assert_eq!(coordinates.machine_mm, [20., 30.]);
        assert_eq!(coordinates.work_mm, work);
        assert_eq!(coordinates.wco_mm, offset);
        let trace = written.lock().unwrap();
        let text = String::from_utf8_lossy(&trace[baseline..]);
        assert!(text.contains(if action == OriginAction::Set {
            "G10 L20 P1 X0 Y0"
        } else {
            "G10 L2 P1 X0 Y0"
        }));
        assert!(!text
            .lines()
            .any(|line| matches!(line.split_whitespace().next(), Some("G0" | "G1" | "$H"))));
    }
}

#[test]
fn origin_wrong_post_write_coordinates_are_uncertain_without_replay() {
    let profile = profile();
    let written = Arc::new(Mutex::new(vec![]));
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        OriginProbe {
            inner: VirtualController::new(),
            written: written.clone(),
            corrupt_after_origin: true,
            pending: vec![],
        },
    )
    .unwrap();
    let admission = wait_origin_ready(&mut runtime, &profile);
    runtime.change_origin(OriginAction::Set, admission).unwrap();
    let result = wait_origin_terminal(&mut runtime);
    assert_eq!(result.state, RuntimeState::Uncertain, "{}", result.message);
    assert!(result.coordinates.is_none());
    assert!(result.work_position_mm.is_none());
    assert_eq!(
        String::from_utf8_lossy(&written.lock().unwrap())
            .matches("G10 L20 P1 X0 Y0")
            .count(),
        1
    );
}

#[test]
fn origin_queue_boundary_rechecks_profile_epoch_position_and_basis_without_writes() {
    for change in 0..4 {
        let profile = profile();
        let written = Arc::new(Mutex::new(vec![]));
        let mut runtime = RuntimeHandle::connect(
            profile.clone(),
            OriginProbe {
                inner: VirtualController::new(),
                written: written.clone(),
                corrupt_after_origin: false,
                pending: vec![],
            },
        )
        .unwrap();
        let mut admission = wait_origin_ready(&mut runtime, &profile);
        match change {
            0 => admission.profile.workspace_mm[0] = 399.,
            1 => admission.connection_epoch += 1,
            2 => admission.coordinates.work_mm[0] = 1.,
            _ => admission.coordinates.wco_mm[0] = 1.,
        }
        // Bypass the host method deliberately to exercise actor-side admission.
        runtime
            .tx
            .try_send(Command::Origin(OriginAction::Clear, admission, 99))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            runtime.poll();
            if runtime
                .status()
                .message
                .contains("review the origin operation again")
            {
                break;
            }
            assert!(Instant::now() < deadline, "{}", runtime.status().message);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(!String::from_utf8_lossy(&written.lock().unwrap()).contains("G10"));
        assert!(matches!(
            runtime.status().state,
            RuntimeState::Ready | RuntimeState::Complete
        ));
    }
}

#[test]
fn generic_start_cannot_bypass_typed_coordinate_write_admission() {
    let profile = profile();
    let mut runtime = RuntimeHandle::connect_virtual(profile.clone()).unwrap();
    wait_origin_ready(&mut runtime, &profile);
    for line in [
        "G10 L20 P1 X0 Y0\n",
        "g010.0L2P1X0Y0\n",
        "N10G10L20P1X0Y0\n",
    ] {
        let snapshot = ExecutionSnapshot::from_bytes(Arc::new(line.as_bytes().to_vec())).unwrap();
        assert!(runtime
            .start(snapshot)
            .unwrap_err()
            .contains("dedicated reviewed origin"));
    }
    assert_eq!(runtime.status().progress.total_lines, 0);
}

fn frame_proposal() -> FrameProposal {
    let plan_id = "a".repeat(64);
    let bytes = Arc::new(b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X20.000 Y10.000 F1000.000 S0\nG1 X20.000 Y20.000 F1000.000 S0\nG1 X10.000 Y20.000 F1000.000 S0\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n".to_vec());
    FrameProposal {
        source_plan_id: plan_id.clone(),
        source_bounds_um: [10_000, 10_000, 20_000, 20_000],
        anchor_target_um: [10_000, 10_000],
        translation_um: [0, 0],
        start_um: [0, 0],
        perimeter_um: vec![
            [10_000, 10_000],
            [20_000, 10_000],
            [20_000, 20_000],
            [10_000, 20_000],
        ],
        snapshot: ExecutionSnapshot::new(plan_id, bytes).unwrap(),
    }
}

fn low_power_frame(controller: ControllerObservation) -> LowPowerFrame {
    let connection_epoch = controller.connection_epoch;
    let proof = PoweredControllerProof {
        controller,
        g92_offset_mm: [0.0; 3],
        startup_blocks: [String::new(), String::new()],
    };
    LowPowerFrame::admit(
        LowPowerFrameAdmission {
            proposal: &frame_proposal(),
            profile: &profile(),
            observation: &proof,
            connection_epoch,
            power_s: 10,
        },
        &AtomicBool::new(false),
    )
    .unwrap()
}

fn homing_profile() -> MachineProfile {
    MachineProfile {
        homing: super::super::HomingAssumption::ControllerConfigured,
        ..profile()
    }
}

fn wait_ready_home(runtime: &mut RuntimeHandle) -> HomeAdmission {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Ready {
            if let Some(admission) = status.home_admission {
                return admission;
            }
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn home_after_manual_jog_needs_fresh_idle_and_explicit_review() {
    for absolute in [false, true] {
        let profile = homing_profile();
        let written = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile.clone(),
            OriginProbe {
                inner: VirtualController::new(),
                written: written.clone(),
                corrupt_after_origin: false,
                pending: vec![],
            },
        )
        .unwrap();
        let previous = wait_ready_home(&mut runtime);
        let jog = if absolute {
            super::super::build_absolute_jog(&profile, [0., 0.], [5., 0.], 1000.)
        } else {
            super::super::build_incremental_jog(&profile, [0., 0.], [5., 0.], 1000.)
        }
        .unwrap();
        runtime.start_jog(&profile, jog).unwrap();
        assert!(runtime.home(previous).is_err());
        let status = wait_origin_terminal(&mut runtime);
        assert_eq!(status.state, RuntimeState::Complete);
        let deadline = Instant::now() + Duration::from_secs(3);
        let admission = loop {
            let status = runtime.poll();
            if let Some(admission) = status.home_admission.clone() {
                assert!(status.coordinates.unwrap().idle);
                assert_eq!(status.work_position_mm, Some([5., 0.]));
                break admission;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(5));
        };
        assert!(!written.lock().unwrap().windows(3).any(|w| w == b"$H\n"));
        runtime.home(admission).unwrap();
        wait_ready_home(&mut runtime);
        assert_eq!(
            written
                .lock()
                .unwrap()
                .windows(3)
                .filter(|w| *w == b"$H\n")
                .count(),
            1
        );
    }
}

#[test]
fn reviewed_ready_home_is_explicit_async_and_reobserves_coordinates() {
    let written = Arc::new(Mutex::new(vec![]));
    let mut controller = VirtualController::new();
    controller.work_position = [20., 30.];
    controller.work_offset = [5., 7.];
    let mut runtime = RuntimeHandle::connect(
        homing_profile(),
        OriginProbe {
            inner: controller,
            written: written.clone(),
            corrupt_after_origin: false,
            pending: vec![],
        },
    )
    .unwrap();
    let admission = wait_ready_home(&mut runtime);
    assert!(!written
        .lock()
        .unwrap()
        .windows(3)
        .any(|bytes| bytes == b"$H\n"));
    let mut wrong = admission.clone();
    wrong.connection_epoch += 1;
    assert!(runtime.home(wrong).is_err());
    runtime.home(admission).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut homing = false;
    loop {
        let state = runtime.poll().clone();
        homing |= state.state == RuntimeState::Homing;
        if homing && state.state == RuntimeState::Ready {
            if let Some(coordinates) = &state.coordinates {
                assert_eq!(coordinates.machine_mm, [0., 0.]);
                assert_eq!(coordinates.wco_mm, [5., 7.]);
                assert_eq!(coordinates.work_mm, [-5., -7.]);
                break;
            }
        }
        assert!(
            !matches!(state.state, RuntimeState::Error | RuntimeState::Uncertain),
            "{}",
            state.message
        );
        assert!(Instant::now() < deadline, "{}", state.message);
        thread::sleep(Duration::from_millis(2));
    }
    let bytes = written.lock().unwrap();
    assert_eq!(
        bytes.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
        1
    );
    assert!(!bytes.contains(&0x18));
}

#[test]
fn ready_home_stop_is_one_reset_and_never_replays() {
    let written = Arc::new(Mutex::new(vec![]));
    let mut runtime = RuntimeHandle::connect(
        homing_profile(),
        OriginProbe {
            inner: VirtualController::new(),
            written: written.clone(),
            corrupt_after_origin: false,
            pending: vec![],
        },
    )
    .unwrap();
    let admission = wait_ready_home(&mut runtime);
    runtime.home(admission).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Homing {
            runtime.stop_home().unwrap();
            break;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(2));
    }
    loop {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Uncertain {
            assert!(status.coordinates.is_none());
            assert!(status.home_admission.is_none());
            break;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(2));
    }
    let bytes = written.lock().unwrap();
    assert_eq!(bytes.iter().filter(|byte| **byte == 0x18).count(), 1);
    assert_eq!(
        bytes.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
        1
    );
}

#[test]
fn home_819_reopens_only_after_verified_idle_with_a_new_review() {
    for case in [
        "$G", "$#", "$$", "$I", "$N", "M8", "M9", "G21", "G0 X1 Y1", "set", "clear",
    ] {
        let p = homing_profile();
        let mut r = RuntimeHandle::connect_virtual(p.clone()).unwrap();
        let old = wait_ready_home(&mut r);
        match case {
            "set" | "clear" => {
                let proof = r.origin_admission(&p).unwrap();
                r.change_origin(
                    if case == "set" {
                        OriginAction::Set
                    } else {
                        OriginAction::Clear
                    },
                    proof,
                )
                .unwrap();
            }
            q if q.starts_with('$') => r.query(q).unwrap(),
            block => r
                .start(
                    ExecutionSnapshot::from_bytes(Arc::new(format!("{block}\n").into_bytes()))
                        .unwrap(),
                )
                .unwrap(),
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let fresh = loop {
            let status = r.poll();
            if let Some(admission) = status.home_admission.clone().filter(|a| a != &old) {
                assert!(status.coordinates.unwrap().idle);
                break admission;
            }
            assert!(
                Instant::now() < deadline,
                "{case} {:?} {}",
                status.state,
                status.message
            );
            thread::sleep(Duration::from_millis(4));
        };
        assert!(r.home(old).is_err());
        r.home(fresh).unwrap();
        wait_ready_home(&mut r);
    }
}

#[test]
fn manual_profile_never_offers_ready_home() {
    let mut profile = homing_profile();
    profile.coordinate_mode = super::super::CoordinateMode::ManualPositioning;
    let mut runtime = RuntimeHandle::connect_virtual(profile).unwrap();
    wait_coordinates(&mut runtime);
    assert!(runtime.poll().home_admission.is_none());
}

#[test]
fn startup_alarm_requires_explicit_reviewed_home_then_reobserves_ready() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime =
        RuntimeHandle::connect(homing_profile(), HomeVirtual::new(transcript.clone())).unwrap();
    for _ in 0..800 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::NeedsHome {
            let admission = status.home_admission.expect("typed Home admission");
            runtime.home(admission).unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    for _ in 0..1200 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Ready {
            let written = transcript.lock().unwrap();
            assert_eq!(
                written.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
                1
            );
            assert_eq!(
                written.windows(3).filter(|bytes| *bytes == b"$I\n").count(),
                3
            );
            assert!(!written.windows(3).any(|bytes| bytes == b"$X\n"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("reviewed Home did not return to fully observed Ready");
}

#[test]
fn homing_disabled_never_offers_home_or_writes_home_bytes() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut transport = HomeVirtual::new(transcript.clone());
    transport.homing_enabled = false;
    let mut runtime = RuntimeHandle::connect(homing_profile(), transport).unwrap();
    for _ in 0..800 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Error {
            assert!(status.home_admission.is_none());
            assert!(status
                .readiness_blockers
                .contains(&ReadinessBlocker::HomingDisabled));
            assert!(!transcript
                .lock()
                .unwrap()
                .windows(3)
                .any(|bytes| bytes == b"$H\n"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("disabled homing was not rejected");
}

#[test]
fn stop_during_home_sends_one_reset_and_never_replays() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut transport = HomeVirtual::new(transcript.clone());
    transport.hold_home_ack = true;
    let mut runtime = RuntimeHandle::connect(homing_profile(), transport).unwrap();
    for _ in 0..800 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::NeedsHome {
            runtime.home(status.home_admission.unwrap()).unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    for _ in 0..800 {
        if runtime.poll().state == RuntimeState::Homing {
            runtime.stop_home().unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    for _ in 0..800 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Uncertain {
            let written = transcript.lock().unwrap();
            assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 1);
            assert_eq!(
                written.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
                1
            );
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("Stop Home did not fail closed as Uncertain");
}
#[test]
fn stale_idle_before_banner_does_not_complete_handshake() {
    let transport = Virtual {
        reads: VecDeque::from([
            b"<Idle|MPos:0,0,0>\n".to_vec(),
            b"Grbl 1.1h ['$' for help]\r\n".to_vec(),
        ]),
        written: vec![],
        line: vec![],
        partial: 2,
    };
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    for _ in 0..200 {
        if runtime.poll().state == RuntimeState::Ready {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("fresh post-banner Idle was not accepted");
}

const INITIAL_READ_ONLY_OBSERVATION: &[u8] = b"$I\n$$\n$G\n$#\n?";

// Preserve the exact handshake. Only asynchronous read-only idle polls may
// precede the next ordinary protocol phase.
fn after_initial_idle_polls(bytes: &[u8]) -> Option<&[u8]> {
    let tail = bytes.strip_prefix(INITIAL_READ_ONLY_OBSERVATION)?;
    let polls = tail.iter().take_while(|&&byte| byte == b'?').count();
    Some(&tail[polls..])
}

#[test]
fn idle_poll_transcript_checks_reject_every_extra_ordinary_or_mutating_byte_343() {
    for tail in [b"".as_slice(), b"?", b"???"] {
        let bytes = [INITIAL_READ_ONLY_OBSERVATION, tail].concat();
        assert_eq!(after_initial_idle_polls(&bytes), Some(b"".as_slice()));
    }
    for tail in [
        b"G1 X9\n".as_slice(),
        b"M3 S1\n",
        b"$30=1\n",
        b"\x18",
        b"!",
        b"~",
        b"$$\n",
        b"$I\n$I\n",
        b"$?I\n",
    ] {
        let bytes = [INITIAL_READ_ONLY_OBSERVATION, b"??", tail].concat();
        let remainder = after_initial_idle_polls(&bytes).unwrap();
        assert!(!remainder.is_empty());
        assert!(
            !b"$I\n".starts_with(remainder),
            "unexpected accepted prestart bytes: {tail:?}"
        );
    }
    assert!(after_initial_idle_polls(b"?$I\n$$\n$G\n$#\n?").is_none());
    for tail in [b"$".as_slice(), b"$I", b"$I\n"] {
        let bytes = [INITIAL_READ_ONLY_OBSERVATION, b"??", tail].concat();
        assert!(b"$I\n".starts_with(after_initial_idle_polls(&bytes).unwrap()));
    }
}

// Wait for a real periodic poll, not an assumed worker/consumer schedule.
fn wait_additional_idle_poll(runtime: &mut RuntimeHandle, transcript: &Arc<Mutex<Vec<u8>>>) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        runtime.poll();
        if transcript.lock().unwrap().len() > b"$I\n$$\n$G\n$#\n?".len() {
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("virtual idle worker did not issue its periodic status poll");
}

#[test]
fn readiness_transcript_contains_only_bounded_read_only_observation() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000], transcript.clone());
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    let status = wait_terminal(&mut runtime);
    wait_additional_idle_poll(&mut runtime, &transcript);
    assert_eq!(status.state, RuntimeState::Ready);
    assert!(status.readiness_blockers.is_empty());
    assert!(status.observation.is_some());
    assert_eq!(
        after_initial_idle_polls(&transcript.lock().unwrap()),
        Some(b"".as_slice())
    );
}

#[test]
fn runtime_derives_actual_mpos_only_position_from_observed_g54() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000], transcript).mpos_only_with_g54_x(2.0);
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    let mut status = runtime.poll().clone();
    for _ in 0..600 {
        status = runtime.poll().clone();
        if status.coordinates.is_some() || status.state == RuntimeState::Error {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(status.state, RuntimeState::Ready);
    assert_eq!(status.work_position_mm, Some([-2.0, 0.0]));
    let coordinates = status.coordinates.unwrap();
    assert_eq!(coordinates.machine_mm, [0.0, 0.0]);
    assert_eq!(coordinates.wco_mm, [2.0, 0.0]);
}

#[test]
fn mismatched_controller_spindle_scale_never_reaches_ready() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![10_000], transcript.clone());
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    let status = wait_terminal(&mut runtime);
    // 724: the port stays open, yet nothing was written beyond the reading.
    assert_eq!(status.state, RuntimeState::NotReady);
    assert!(status
        .readiness_blockers
        .contains(&ReadinessBlocker::SpindleMaxMismatch {
            profile: 1_000,
            controller: 10_000
        }));
    let written = transcript.lock().unwrap();
    assert_eq!(written.as_slice(), b"$I\n$$\n$G\n$#\n?");
    assert!(!written.windows(4).any(|window| window == b"$30="));
}

#[test]
fn reviewed_start_reobserves_and_never_writes_after_settings_change() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000, 10_000], transcript.clone());
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    // A periodic status query may complete before Start is admitted. Make that
    // scheduling case explicit instead of asserting a timing-dependent transcript.
    for _ in 0..600 {
        runtime.poll();
        if transcript
            .lock()
            .unwrap()
            .iter()
            .filter(|byte| **byte == b'?')
            .count()
            >= 2
        {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    let status_queries_before_start = transcript
        .lock()
        .unwrap()
        .iter()
        .filter(|byte| **byte == b'?')
        .count();
    assert!(
        status_queries_before_start >= 2,
        "periodic status query was not observed"
    );
    let program = b"G21 G17 G90 G94 G54\nM5 S0\n";
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
        .unwrap();
    for _ in 0..600 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Error {
            assert!(status
                .readiness_blockers
                .contains(&ReadinessBlocker::SpindleMaxMismatch {
                    profile: 1_000,
                    controller: 10_000,
                }));
            let written = transcript.lock().unwrap();
            let non_status = written
                .iter()
                .copied()
                .filter(|byte| *byte != b'?')
                .collect::<Vec<_>>();
            assert_eq!(non_status.as_slice(), b"$I\n$$\n$G\n$#\n$I\n$$\n$G\n$#\n");
            assert!(
                written.iter().filter(|byte| **byte == b'?').count() > status_queries_before_start
            );
            assert!(!written.windows(3).any(|window| window == b"G21"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("changed controller settings did not block reviewed execution")
}

#[test]
fn captured_start_preserves_settings_recheck_before_fresh_position_or_program() {
    let profile = profile();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000, 10_000], transcript.clone());
    let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let coordinates = wait_coordinates(&mut runtime);
    let epoch = runtime
        .status()
        .observation
        .as_ref()
        .unwrap()
        .connection_epoch;
    let admission = CapturedStartAdmission::capture(&profile, &coordinates, epoch).unwrap();
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap(),
            admission,
        )
        .unwrap();

    for _ in 0..600 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Error {
            assert!(status
                .readiness_blockers
                .contains(&ReadinessBlocker::SpindleMaxMismatch {
                    profile: 1_000,
                    controller: 10_000,
                }));
            let written = transcript.lock().unwrap();
            let non_status = written
                .iter()
                .copied()
                .filter(|byte| *byte != b'?')
                .collect::<Vec<_>>();
            assert_eq!(non_status.as_slice(), b"$I\n$$\n$G\n$#\n$I\n$$\n$G\n$#\n");
            assert!(
                (2..=4).contains(&written.iter().filter(|byte| **byte == b'?').count()),
                "only bounded explicit status reads may surround the two observations"
            );
            assert!(!written.windows(3).any(|window| window == b"G1 "));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("changed controller settings did not block captured execution")
}

#[test]
fn fragmented_idle_status_is_completed_before_reviewed_start_recheck() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone());
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);

    // The initial observation owns the first '?'. Wait for the periodic idle
    // refresh to be written; ScenarioVirtual returns each response in 3-byte
    // fragments, so Start races a deliberately partial status record.
    let deadline = Instant::now() + Duration::from_secs(2);
    while transcript
        .lock()
        .unwrap()
        .iter()
        .filter(|byte| **byte == b'?')
        .count()
        < 2
    {
        assert!(
            Instant::now() < deadline,
            "periodic status was not requested"
        );
        thread::sleep(Duration::from_millis(1));
    }
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap())
        .unwrap();
    runtime.tx.try_send(Command::RefreshStatus).unwrap();
    runtime.tx.try_send(Command::ClearConsole).unwrap();

    for _ in 0..900 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Complete {
            // Real-time status can interrupt an ordinary line; GRBL strips
            // these bytes before parsing commands.
            let written = transcript
                .lock()
                .unwrap()
                .iter()
                .copied()
                .filter(|byte| *byte != b'?')
                .collect::<Vec<_>>();
            assert_eq!(
                written
                    .windows(6)
                    .filter(|window| *window == b"G1 X1\n")
                    .count(),
                1
            );
            assert_eq!(
                written
                    .windows(3)
                    .filter(|window| *window == b"$I\n")
                    .count(),
                2,
                "safe queued UI commands must not cancel the complete typed recheck"
            );
            return;
        }
        assert_ne!(status.state, RuntimeState::Error, "{}", status.message);
        thread::sleep(Duration::from_millis(3));
    }
    panic!("fragmented idle status prevented reviewed execution completion")
}

#[test]
fn status_followed_by_partial_alarm_is_refused_without_program_write() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport =
        ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).poison_status_query(2);
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);

    let deadline = Instant::now() + Duration::from_secs(2);
    while transcript
        .lock()
        .unwrap()
        .iter()
        .filter(|byte| **byte == b'?')
        .count()
        < 2
    {
        assert!(
            Instant::now() < deadline,
            "periodic status was not requested"
        );
        thread::sleep(Duration::from_millis(1));
    }
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X7\n".to_vec())).unwrap())
        .unwrap();

    for _ in 0..600 {
        let status = runtime.poll().clone();
        if matches!(
            status.state,
            RuntimeState::Error | RuntimeState::Alarm | RuntimeState::Disconnected
        ) {
            assert!(
                status
                    .readiness_blockers
                    .contains(&ReadinessBlocker::NotIdle {
                        observed: "Alarm".into()
                    }),
                "{}",
                status.message
            );
            let written = transcript.lock().unwrap();
            assert!(!written.windows(6).any(|window| window == b"G1 X7\n"));
            assert_eq!(
                written
                    .windows(3)
                    .filter(|window| *window == b"$I\n")
                    .count(),
                1,
                "Alarm suffix must be consumed before a new observation starts"
            );
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("partial Alarm after status was not refused")
}

#[test]
fn duplicate_start_is_rejected_immediately_without_a_third_observation() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).hold_program_ack();
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let first = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap();
    let first_id = first.plan_id.clone();
    runtime.start(first).unwrap();
    let second = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X2\n".to_vec())).unwrap();
    assert!(runtime.start(second).is_err());
    for _ in 0..600 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Running && status.progress.fully_written_lines > 0 {
            assert_eq!(status.plan_id.as_deref(), Some(first_id.as_str()));
            let written = transcript
                .lock()
                .unwrap()
                .iter()
                .copied()
                .filter(|byte| *byte != b'?')
                .collect::<Vec<_>>();
            assert_eq!(
                written
                    .windows(3)
                    .filter(|window| *window == b"$I\n")
                    .count(),
                2
            );
            assert_eq!(
                written
                    .windows(6)
                    .filter(|window| *window == b"G1 X1\n")
                    .count(),
                1
            );
            assert!(!written.windows(6).any(|window| window == b"G1 X2\n"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("first immutable program did not remain active")
}

#[test]
fn generic_start_cannot_bypass_typed_home_admission() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000], transcript.clone());
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let snapshot = ExecutionSnapshot::from_bytes(Arc::new(b"$H\n".to_vec())).unwrap();
    assert!(runtime.start(snapshot.clone()).is_err());
    runtime
        .tx
        .try_send(Command::Start {
            snapshot,
            admission: None,
        })
        .unwrap();
    for _ in 0..200 {
        let status = runtime.poll().clone();
        if status.message == "Home requires the dedicated reviewed Home operation" {
            assert_eq!(status.state, RuntimeState::Ready);
            assert!(!transcript
                .lock()
                .unwrap()
                .windows(3)
                .any(|bytes| bytes == b"$H\n"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("worker did not reject generic Home snapshot");
}

#[test]
fn worker_rejects_queued_start_while_running_without_observation_or_replacement() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).hold_program_ack();
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let first = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap();
    let first_id = first.plan_id.clone();
    runtime.start(first).unwrap();
    for _ in 0..600 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Running && status.progress.fully_written_lines > 0 {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    let progress = runtime.status().progress.clone();
    let second = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X2\n".to_vec())).unwrap();
    runtime
        .tx
        .try_send(Command::Start {
            snapshot: second,
            admission: None,
        })
        .unwrap();
    for _ in 0..200 {
        let status = runtime.poll().clone();
        if status.message == "Controller is not ready for a new reviewed execution" {
            assert_eq!(status.state, RuntimeState::Running);
            assert_eq!(status.plan_id.as_deref(), Some(first_id.as_str()));
            assert_eq!(status.progress, progress);
            let written = transcript.lock().unwrap();
            assert_eq!(
                written
                    .windows(3)
                    .filter(|window| *window == b"$I\n")
                    .count(),
                2
            );
            assert!(!written.windows(6).any(|window| window == b"G1 X2\n"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("worker did not report the rejected queued Start")
}

#[test]
fn stop_during_prestart_observation_cancels_without_program_bytes() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let transport = ScenarioVirtual::new(vec![1_000], transcript.clone()).stall_observation(2);
    let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    wait_additional_idle_poll(&mut runtime, &transcript);
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X9\n".to_vec())).unwrap())
        .unwrap();
    for _ in 0..300 {
        if runtime.poll().state == RuntimeState::Observing {
            runtime.stop().unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    for _ in 0..300 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Disconnected {
            assert_eq!(
                status.message,
                "Reviewed execution cancelled during controller recheck"
            );
            assert!(status.readiness_blockers.is_empty());
            let written = transcript.lock().unwrap();
            let ordinary = after_initial_idle_polls(&written).expect("exact initial observation");
            assert!(b"$I\n".starts_with(ordinary));
            assert!(!written.windows(6).any(|window| window == b"G1 X9\n"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("Stop did not cancel the pending reviewed execution")
}

#[test]
fn virtual_runtime_acknowledges_then_confirms_fresh_idle_completion() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    for _ in 0..200 {
        if runtime.poll().state == RuntimeState::Ready {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(runtime.status().state, RuntimeState::Ready);
    let bytes = std::sync::Arc::new(b"G21\nM5 S0\n".to_vec());
    let retained = bytes.clone();
    runtime
        .start(ExecutionSnapshot::from_bytes(bytes).unwrap())
        .unwrap();
    let mut saw_ack = false;
    for _ in 0..400 {
        let status = runtime.poll().clone();
        saw_ack |= status.progress.acknowledged_lines > 0;
        if status.state == RuntimeState::Complete {
            assert!(saw_ack);
            assert_eq!(
                status.progress.acknowledged_lines,
                status.progress.total_lines
            );
            assert_eq!(&*retained, b"G21\nM5 S0\n");
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("virtual execution did not reach confirmed completion");
}

#[test]
fn virtual_runtime_requires_explicit_fresh_start_for_a_second_job() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    for _ in 0..200 {
        if runtime.poll().state == RuntimeState::Ready {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    for program in [b"G1 X1\n".as_slice(), b"G1 X2\n".as_slice()] {
        let snapshot = ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap();
        let expected = snapshot.plan_id.clone();
        runtime.start(snapshot).unwrap();
        for _ in 0..400 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Complete {
                assert_eq!(status.plan_id.as_deref(), Some(expected.as_str()));
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(runtime.status().state, RuntimeState::Complete);
    }
}

#[test]
fn virtual_runtime_captures_read_only_query_and_clears_history() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    for _ in 0..200 {
        if runtime.poll().state == RuntimeState::Ready {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    runtime.query("  $g  ").unwrap();
    for _ in 0..400 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Ready && status.message == "Query complete" {
            assert_eq!(
                status.console_records,
                vec!["[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]"]
            );
            assert_ne!(status.state, RuntimeState::Complete);
            runtime.clear_console().unwrap();
            for _ in 0..100 {
                if runtime.poll().console_records.is_empty() {
                    return;
                }
                thread::sleep(Duration::from_millis(3));
            }
            panic!("console history was not cleared");
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("virtual observation query did not complete");
}

#[test]
fn read_only_query_does_not_mix_with_running_program() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    for _ in 0..200 {
        if runtime.poll().state == RuntimeState::Ready {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap())
        .unwrap();
    assert!(runtime.query("$G").is_err());
}

#[test]
fn explicit_status_query_is_captured_but_periodic_status_is_not() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    for _ in 0..200 {
        if runtime.poll().state == RuntimeState::Ready {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    assert!(runtime.status().console_records.is_empty());
    runtime.query("?").unwrap();
    for _ in 0..200 {
        let status = runtime.poll().clone();
        if status.console_records.len() == 1 {
            assert!(status.console_records[0].starts_with("<Idle|WPos:"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("explicit status response was not captured");
}

#[test]
fn powered_review_is_explicit_single_and_cancellable_without_program_bytes() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).stall_observation(2),
    )
    .unwrap();
    wait_terminal(&mut runtime);
    let mut review = runtime
        .review_low_power_frame(frame_proposal(), 10)
        .unwrap();
    assert!(runtime
        .review_low_power_frame(frame_proposal(), 10)
        .is_err());
    // Stop must target an active powered-observation review, not the earlier
    // pending-status preflight, whose legitimate cancellation wording differs.
    let mut review_started = false;
    for _ in 0..500 {
        runtime.poll();
        if transcript
            .lock()
            .unwrap()
            .windows(3)
            .filter(|bytes| *bytes == b"$I\n")
            .count()
            >= 2
        {
            review_started = true;
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    assert!(
        review_started,
        "powered review did not reach its second observation"
    );
    runtime.stop().unwrap();
    for _ in 0..500 {
        runtime.poll();
        if let Some(result) = review.try_recv() {
            assert!(result.unwrap_err().contains("Stop"));
            let written = transcript.lock().unwrap();
            assert!(!written.windows(5).any(|window| window == b"M4 S0"));
            assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 0);
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("cancelled powered review did not return");
}

struct StatusCounter {
    inner: VirtualController,
    queries: Arc<std::sync::atomic::AtomicUsize>,
}

impl MachineTransport for StatusCounter {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = self.inner.write(bytes)?;
        let sent = bytes[..count].iter().filter(|byte| **byte == b'?').count();
        self.queries.fetch_add(sent, Ordering::Relaxed);
        Ok(count)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        self.inner.read(buffer)
    }
}

/// 725: through the real worker, a Frame whose approach takes 600 ms asks
/// for status on a cadence instead of once per reply.
#[test]
fn frame725_delayed_approach_keeps_status_queries_bounded() {
    let queries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut inner = VirtualController::new();
    inner.motion_delay = Duration::from_millis(600);
    let controller = StatusCounter {
        inner,
        queries: queries.clone(),
    };
    let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let before = queries.load(Ordering::Relaxed);
    let frame = DirectFrame::admit(&frame_proposal(), &AtomicBool::new(false)).unwrap();
    let began = Instant::now();
    runtime.start_frame(frame).unwrap();
    let deadline = began + Duration::from_secs(8);
    loop {
        let status = runtime.poll().clone();
        assert!(
            !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
            "{}",
            status.message
        );
        if status.state == RuntimeState::Complete {
            break;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(3));
    }
    let sent = queries.load(Ordering::Relaxed) - before;
    let elapsed = began.elapsed();
    println!("frame725: {sent} status queries in {elapsed:?}");
    // Eight per second at the entry barrier, four elsewhere, plus slack.
    let allowed = elapsed.as_millis() as usize / 125 + 4;
    assert!(sent >= 2, "entry and completion each need a fresh query");
    assert!(sent <= allowed, "{sent} queries in {elapsed:?}");
    assert_eq!(runtime.status().work_position_mm, Some([0., 0.]));
    runtime.disconnect().unwrap();
}

/// Cuts the tail off the first status report once armed, as a Falcon did in
/// report 731-1796158771488.
struct TruncatedStatus {
    inner: VirtualController,
    armed: Arc<AtomicBool>,
    damaged: Arc<std::sync::atomic::AtomicUsize>,
}

impl MachineTransport for TruncatedStatus {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.inner.write(bytes)
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        let poll = self.inner.read(buffer)?;
        let TransportPoll::Read(count) = poll else {
            return Ok(poll);
        };
        // The simulator hands out short fragments, so the cut is per byte:
        // the first closing bracket after arming never arrives.
        let mut kept = 0;
        for index in 0..count {
            if buffer[index] == b'>' && self.armed.swap(false, Ordering::Relaxed) {
                self.damaged.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            buffer[kept] = buffer[index];
            kept += 1;
        }
        Ok(if kept == 0 {
            TransportPoll::NoData
        } else {
            TransportPoll::Read(kept)
        })
    }
}

/// 732: through the real worker, a status report that lost its tail does not
/// stop a Frame, and the entry and completion proofs still need valid reports.
#[test]
fn status732_truncated_status_report_does_not_stop_a_frame() {
    let armed = Arc::new(AtomicBool::new(false));
    let damaged = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut inner = VirtualController::new();
    inner.motion_delay = Duration::from_millis(600);
    let controller = TruncatedStatus {
        inner,
        armed: armed.clone(),
        damaged: damaged.clone(),
    };
    let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let frame = DirectFrame::admit(&frame_proposal(), &AtomicBool::new(false)).unwrap();
    runtime.start_frame(frame).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut arm = true;
    loop {
        let status = runtime.poll().clone();
        // Arm once the Frame is streaming: the read-only observation that
        // precedes it has its own strict parser and is not under test.
        if arm && status.progress.acknowledged_lines > 0 {
            armed.store(true, Ordering::Relaxed);
            arm = false;
        }
        assert!(
            !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
            "{}",
            status.message
        );
        if status.state == RuntimeState::Complete {
            break;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(damaged.load(Ordering::Relaxed), 1);
    assert_eq!(runtime.status().work_position_mm, Some([0., 0.]));
    runtime.disconnect().unwrap();
}

#[test]
fn audit_delayed_virtual_frame_then_start_and_hold_need_no_reconnect() {
    let mut controller = VirtualController::new();
    controller.motion_delay = Duration::from_millis(600);
    let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
    assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
    let epoch = runtime
        .status()
        .observation
        .as_ref()
        .unwrap()
        .connection_epoch;
    let frame = DirectFrame::admit(&frame_proposal(), &AtomicBool::new(false)).unwrap();
    runtime.start_frame(frame).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut observed_drain = false;
    loop {
        let status = runtime.poll().clone();
        assert!(
            !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
            "{}",
            status.message
        );
        if status.state == RuntimeState::Running
            && status.progress.total_lines > 0
            && status.progress.acknowledged_lines == status.progress.total_lines
        {
            assert_eq!(
                status.activity, None,
                "Frame progress must not count as a job"
            );
            observed_drain = true;
        }
        if status.state == RuntimeState::Complete {
            assert_eq!(
                status.activity, None,
                "Frame completion must not count as a completed job"
            );
            break;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(
        observed_drain,
        "ACK completion must precede simulated planner drain"
    );
    assert_eq!(runtime.status().work_position_mm, Some([0., 0.]));
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100\nM5\nS0\n".to_vec())).unwrap())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut attempted_resume = false;
    let mut paused = false;
    loop {
        let status = runtime.poll().clone();
        assert!(
            !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
            "{}",
            status.message
        );
        if !attempted_resume
            && status.state == RuntimeState::Running
            && status.progress.acknowledged_lines == status.progress.total_lines
            && status.progress.total_lines > 0
        {
            assert_eq!(
                status.activity,
                Some(RuntimeActivity::Job {
                    status: JobStatus::AwaitingCompletion,
                    show_progress: true
                })
            );
            runtime.resume().unwrap();
            attempted_resume = true;
        }
        if !paused && status.message == "Resume requires a confirmed stable hold" {
            assert_eq!(
                status.activity,
                Some(RuntimeActivity::Job {
                    status: JobStatus::AwaitingCompletion,
                    show_progress: false
                }),
                "an active refusal hides the progress presentation"
            );
            runtime.hold().unwrap();
            paused = true;
        }
        if status.state == RuntimeState::Holding {
            runtime.resume().unwrap();
        }
        if status.state == RuntimeState::Complete {
            assert_eq!(
                status.activity,
                Some(RuntimeActivity::Job {
                    status: JobStatus::Completed,
                    show_progress: true
                })
            );
            break;
        }
        assert!(Instant::now() < deadline, "{}", status.message);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(paused);
    assert_eq!(
        runtime
            .status()
            .observation
            .as_ref()
            .unwrap()
            .connection_epoch,
        epoch
    );
    assert_eq!(runtime.status().work_position_mm, Some([1., 0.]));
    assert!(runtime
        .status()
        .console_records
        .iter()
        .any(|record| record.contains("TX") && record.contains("?")));
}

#[test]
fn powered_review_returns_typed_frame_without_auto_start() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()),
    )
    .unwrap();
    wait_terminal(&mut runtime);
    let mut review = runtime
        .review_low_power_frame(frame_proposal(), 10)
        .unwrap();
    for _ in 0..500 {
        runtime.poll();
        if let Some(result) = review.try_recv() {
            let frame = result.unwrap();
            assert_eq!(frame.power_s(), 10);
            assert_eq!(runtime.poll().state, RuntimeState::Ready);
            let written = transcript.lock().unwrap();
            assert!(written.windows(3).any(|window| window == b"$#\n"));
            assert!(written.windows(3).any(|window| window == b"$N\n"));
            assert!(!written.windows(5).any(|window| window == b"M4 S0"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("powered review did not return");
}

fn receive_powered_review(
    runtime: &mut RuntimeHandle,
    review: &mut LowPowerFrameReview,
) -> LowPowerFrame {
    for _ in 0..500 {
        runtime.poll();
        if let Some(result) = review.try_recv() {
            return result.unwrap();
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("powered review did not return")
}

#[test]
fn partial_m4_write_failure_resets_once_without_replay() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000, 1_000], transcript.clone()).fail_partial_m4(),
    )
    .unwrap();
    wait_terminal(&mut runtime);
    let mut review = runtime
        .review_low_power_frame(frame_proposal(), 10)
        .unwrap();
    let frame = receive_powered_review(&mut runtime, &mut review);
    runtime.poll();
    runtime.start_low_power_frame(frame).unwrap();
    for _ in 0..1_000 {
        let status = runtime.poll();
        if status.state == RuntimeState::Uncertain
            && status.interruption.as_ref().map(|report| report.stop)
                == Some(crate::machine::StopAttempt::Transmitted)
        {
            let written = transcript.lock().unwrap();
            assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 1);
            assert_eq!(
                written.windows(2).filter(|window| *window == b"M4").count(),
                1
            );
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("powered write failure did not end Uncertain");
}

#[test]
fn powered_reset_write_failure_is_reported_uncertain_once() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000, 1_000], transcript.clone())
            .fail_ordinary_after_m4()
            .fail_reset(),
    )
    .unwrap();
    wait_terminal(&mut runtime);
    let mut review = runtime
        .review_low_power_frame(frame_proposal(), 10)
        .unwrap();
    let frame = receive_powered_review(&mut runtime, &mut review);
    runtime.poll();
    runtime.start_low_power_frame(frame).unwrap();
    for _ in 0..1_000 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Uncertain
            && status.interruption.as_ref().map(|report| report.stop)
                == Some(crate::machine::StopAttempt::Unconfirmed)
        {
            assert!(status.message.contains("synthetic reset write failure"));
            assert_eq!(
                transcript
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|byte| **byte == 0x18)
                    .count(),
                1
            );
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("reset failure was not reported Uncertain");
}

#[test]
fn powered_review_facts_changed_before_start_refuse_without_m4() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000, 900], transcript.clone()),
    )
    .unwrap();
    wait_terminal(&mut runtime);
    let mut review = runtime
        .review_low_power_frame(frame_proposal(), 10)
        .unwrap();
    let frame = receive_powered_review(&mut runtime, &mut review);
    runtime.poll();
    runtime.start_low_power_frame(frame).unwrap();
    for _ in 0..500 {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Error {
            assert!(status.message.contains("Controller $30 is 900"));
            assert!(!transcript
                .lock()
                .unwrap()
                .windows(5)
                .any(|window| window == b"M4 S0"));
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!("stale powered facts were not refused");
}

#[test]
fn powered_final_idle_requires_fresh_exact_captured_position() {
    for missing in [false, true] {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000, 1_000, 1_000], transcript.clone());
        let transport = if missing {
            transport.missing_final_position()
        } else {
            transport.wrong_final_position()
        };
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        wait_terminal(&mut runtime);
        let mut review = runtime
            .review_low_power_frame(frame_proposal(), 10)
            .unwrap();
        let frame = receive_powered_review(&mut runtime, &mut review);
        runtime.poll();
        runtime.start_low_power_frame(frame).unwrap();
        for _ in 0..1_000 {
            let status = runtime.poll().clone();
            assert_ne!(status.state, RuntimeState::Complete);
            if status.state == RuntimeState::Uncertain {
                assert!(status.message.contains("position"));
                assert_eq!(
                    transcript
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|byte| **byte == 0x18)
                        .count(),
                    0,
                    "laser-off final-position refusal must not add a reset"
                );
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(runtime.status().state, RuntimeState::Uncertain);
    }
}

#[test]
fn low_power_runtime_reobserves_enters_and_completes_without_reset() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()),
    )
    .unwrap();
    let ready = wait_terminal(&mut runtime);
    let observation = ready.observation.unwrap();
    runtime
        .start_low_power_frame(low_power_frame(observation))
        .unwrap();
    for _ in 0..1_000 {
        let status = runtime.poll().clone();
        assert!(
            !matches!(status.state, RuntimeState::Error | RuntimeState::Uncertain),
            "low-power Frame failed before completion: state={:?}, message={}, progress={:?}, transcript={}",
            status.state,
            status.message,
            status.progress,
            String::from_utf8_lossy(&transcript.lock().unwrap())
        );
        if status.state == RuntimeState::Complete {
            let written = transcript.lock().unwrap();
            assert!(written.windows(5).any(|window| window == b"M4 S0"));
            assert!(written.windows(3).any(|window| window == b"$#\n"));
            assert!(written.windows(3).any(|window| window == b"$N\n"));
            assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 0);
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!(
        "low-power Frame did not complete: state={:?}, message={}, progress={:?}, transcript={}",
        runtime.status().state,
        runtime.status().message,
        runtime.status().progress,
        String::from_utf8_lossy(&transcript.lock().unwrap())
    );
}

#[test]
fn low_power_runtime_stop_after_m4_resets_once_and_never_replays() {
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile(),
        ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).hold_powered_ack(),
    )
    .unwrap();
    let ready = wait_terminal(&mut runtime);
    let observation = ready.observation.unwrap();
    runtime
        .start_low_power_frame(low_power_frame(observation))
        .unwrap();
    let mut saw_m4 = false;
    for _ in 0..1_000 {
        let status = runtime.poll().clone();
        assert!(
            !matches!(status.state, RuntimeState::Error | RuntimeState::Uncertain),
            "low-power Frame failed before M4: state={:?}, message={}, progress={:?}, transcript={}",
            status.state,
            status.message,
            status.progress,
            String::from_utf8_lossy(&transcript.lock().unwrap())
        );
        if transcript
            .lock()
            .unwrap()
            .windows(5)
            .any(|window| window == b"M4 S0")
        {
            runtime.hold().unwrap();
            saw_m4 = true;
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    assert!(
        saw_m4,
        "runtime never transported M4 S0: state={:?}, message={}, progress={:?}, transcript={}",
        runtime.status().state,
        runtime.status().message,
        runtime.status().progress,
        String::from_utf8_lossy(&transcript.lock().unwrap())
    );
    let mut saw_holding = false;
    for _ in 0..500 {
        if runtime.poll().state == RuntimeState::Holding {
            runtime.resume().unwrap();
            saw_holding = true;
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    assert!(saw_holding, "runtime never confirmed Hold");
    for _ in 0..100 {
        runtime.poll();
        if runtime.status().state == RuntimeState::Running {
            break;
        }
        thread::sleep(Duration::from_millis(3));
    }
    runtime.stop().unwrap();
    // The stalled transport also prevents the post-reset build query.
    // Allow its full timeout plus scheduling margin on fast hosts.
    let deadline = std::time::Instant::now() + Duration::from_secs(7);
    while std::time::Instant::now() < deadline {
        let status = runtime.poll().clone();
        if status.state == RuntimeState::Uncertain {
            assert!(
                status
                    .message
                    .contains("Stop recovery could not verify the controller"),
                "{}",
                status.message
            );
            let written = transcript.lock().unwrap();
            assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 1);
            assert_eq!(
                written
                    .windows(5)
                    .filter(|window| *window == b"M4 S0")
                    .count(),
                1
            );
            return;
        }
        thread::sleep(Duration::from_millis(3));
    }
    panic!(
        "powered Stop did not end Uncertain: {}",
        runtime.status().message
    );
}

#[test]
fn ctrl824_settings_write_is_refused_before_queueing_if_the_observed_family_changed() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    wait_coordinates(&mut runtime);
    let snapshot = runtime
        .parameters(None)
        .unwrap()
        .rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let mut draft = snapshot.values.clone();
    draft.insert(3, "2".into());
    let dir = tempfile::tempdir().unwrap();
    let change = snapshot.backup(draft, dir.path()).unwrap();
    // A prepared edit must not grant a different controller write access.
    runtime
        .status
        .observation
        .as_mut()
        .unwrap()
        .build
        .fluidnc_laser = true;
    assert_eq!(
        runtime.parameters(Some(change)).err().as_deref(),
        Some("grbl.stale")
    );
}

#[test]
fn grbl799_verified_backup_and_long_writes_close_the_old_session() {
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    wait_coordinates(&mut runtime);
    let read = runtime.parameters(None).unwrap();
    let snapshot = read
        .rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(snapshot.writable);
    assert_eq!(snapshot.values.len(), 34);
    let mut draft = snapshot.values.clone();
    draft.insert(3, "2".into());
    draft.insert(110, "1250.125".into());
    let dir =
        std::env::temp_dir().join(format!("grbl799-{}-{}", std::process::id(), snapshot.epoch));
    let change = snapshot.clone().backup(draft.clone(), &dir).unwrap();
    let restore = crate::machine::parameters::read(&change.path).unwrap();
    assert_eq!(restore, snapshot.values);
    // A backup cannot be created inside a file. The reviewed data must
    // also survive a rejected attempt to overwrite its recovery copy.
    assert!(snapshot
        .clone()
        .backup(draft.clone(), &change.path)
        .is_err());
    assert!(crate::machine::parameters::save(&draft, &change.path).is_err());
    assert_eq!(
        crate::machine::parameters::read(&change.path).unwrap(),
        restore
    );
    let request = runtime.parameters(Some(change)).unwrap();
    let verified = request
        .rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(verified.values, draft);
    assert_eq!(request.acknowledged(), 2);
    assert_eq!(verified.changes(&restore).unwrap(), vec![3, 110]);
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime.connection_alive() {
        runtime.poll();
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(runtime.parameters(None).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn grbl799_other_connection_rejects_review_and_untrusted_files() {
    let mut first = RuntimeHandle::connect_virtual(profile()).unwrap();
    wait_coordinates(&mut first);
    let read = first.parameters(None).unwrap();
    let snapshot = read
        .rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let dir = std::env::temp_dir().join(format!(
        "grbl799-other-{}-{}",
        std::process::id(),
        snapshot.epoch
    ));
    let mut draft = snapshot.values.clone();
    for invalid in ["NaN", "-1", "1.5", "8", "3\n$H", "1e2", "0;G0"] {
        draft.insert(3, invalid.into());
        assert!(snapshot.changes(&draft).is_err());
    }
    draft.insert(3, "3".into());
    let mut other = RuntimeHandle::connect_virtual(profile()).unwrap();
    wait_coordinates(&mut other);
    let change = snapshot.clone().backup(draft, &dir).unwrap();
    let apply = other.parameters(Some(change)).unwrap();
    assert_eq!(
        apply
            .rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err(),
        "grbl.stale"
    );
    assert_eq!(apply.acknowledged(), 0);
    let file = dir.join("unsafe.grbl");
    for input in [
        "$3=1\n$3=0",
        "$3=2\nG0 X100",
        "$3=NaN",
        "$N0=G1",
        "$3=+3",
        "$3=1\n$H",
    ] {
        std::fs::write(&file, input).unwrap();
        assert!(crate::machine::parameters::read(&file).is_err());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn grbl799_masks_dependencies_and_controller_identity_gate() {
    use crate::machine::parameters::Snapshot;
    let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
    wait_coordinates(&mut runtime);
    let read = runtime.parameters(None).unwrap();
    let snap = read
        .rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let mut original = snap.clone();
    original.values.insert(22, "0".into());
    let mut draft = original.values.clone();
    draft.insert(20, "1".into());
    assert_eq!(original.changes(&draft).unwrap_err(), "grbl.limits");
    draft.insert(22, "1".into());
    assert_eq!(original.changes(&draft).unwrap(), [22, 20]);
    draft.insert(31, "1001".into());
    assert_eq!(original.changes(&draft).unwrap_err(), "grbl.range");
    draft.insert(31, "0".into());
    draft.insert(23, "7".into());
    assert_eq!(original.changes(&draft).unwrap(), [22, 20, 23]);
    draft.insert(23, "9".into());
    assert!(original.changes(&draft).is_err());
    let mut obs = runtime.status().observation.clone().unwrap();
    obs.build.grblhal_xyz = true;
    assert!(!Snapshot::from_read(&profile(), &obs, snap.values.clone()).writable);
    obs.build.grblhal_xyz = false;
    obs.parser.modes.retain(|m| m != "M5");
    assert!(!Snapshot::from_read(&profile(), &obs, snap.values.clone()).writable);
    let mut unknown = snap;
    unknown.values.insert(999, "1".into());
    let mut values = unknown.values.clone();
    values.insert(999, "2".into());
    assert!(unknown.changes(&values).is_err());
    values.remove(&999);
    assert_eq!(unknown.changes(&values).unwrap_err(), "grbl.keys");
}

#[test]
fn parameters801_waits_for_fragmented_status_and_cancel_never_starts_an_observation() {
    struct Delayed(ScenarioVirtual, Arc<AtomicBool>);
    impl MachineTransport for Delayed {
        fn write(&mut self, data: &[u8]) -> Result<usize, String> {
            self.0.write(data)
        }
        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            if self.0.status_queries == 2 && self.1.load(Ordering::Acquire) {
                Ok(TransportPoll::NoData)
            } else {
                self.0.read(bytes)
            }
        }
    }
    for cancel in [false, true] {
        let wire = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::new(AtomicBool::new(true));
        let port = Delayed(
            ScenarioVirtual::new(vec![1000, 1000], wire.clone()),
            held.clone(),
        );
        let mut runtime = RuntimeHandle::connect(profile(), port).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let deadline = Instant::now() + Duration::from_secs(3);
        while wire.lock().unwrap().iter().filter(|b| **b == b'?').count() < 2 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        let read = runtime.parameters(None).unwrap();
        assert!(matches!(
            read.rx.recv_timeout(Duration::from_millis(65)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        if cancel {
            read.cancel();
        }
        held.store(false, Ordering::Release);
        let result = read.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if cancel {
            assert!(result.is_err())
        } else {
            assert_eq!(result.unwrap().values[&30], "1000");
        }
        let trace = String::from_utf8(wire.lock().unwrap().clone()).unwrap();
        assert_eq!(trace.matches("$$").count(), if cancel { 1 } else { 2 });
        assert!(!trace.contains('='));
    }
}

#[test]
fn changing_g54_cannot_translate_the_declared_bed() {
    let mut p = profile();
    p.workspace_mm = [810., 435.];
    let mut v = VirtualController::new();
    v.work_position = [0., 400.];
    let mut rt = RuntimeHandle::connect(p.clone(), v).unwrap();
    let initial = wait_origin_ready(&mut rt, &p);
    let jog = |c| crate::machine::build_incremental_jog(&p, c, [0., 50.], 1000.);
    assert!(jog(initial.position_mm()).is_err());
    rt.change_origin(OriginAction::Set, initial).unwrap();
    assert_eq!(wait_origin_terminal(&mut rt).state, RuntimeState::Complete);
    let now = wait_origin_ready(&mut rt, &p);
    assert_eq!(now.coordinates.machine_mm, [0., 400.]);
    assert_eq!(now.position_mm(), [0., 0.]);
    assert!(rt.start_jog(&p, jog(now.position_mm()).unwrap()).is_err());
    assert!(rt
        .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 Y50 F100 S0\n".to_vec())).unwrap())
        .is_err());
    rt.change_origin(OriginAction::Clear, now).unwrap();
    assert_eq!(wait_origin_terminal(&mut rt).state, RuntimeState::Complete);
    assert_eq!(wait_origin_ready(&mut rt, &p).position_mm(), [0., 400.]);
}

#[test]
fn bed_reference_survives_reconnect_and_restores_only_verified_g54() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bed.json");
    for (i, origin) in crate::machine::OriginCorner::ALL.into_iter().enumerate() {
        let mut p = profile();
        p.origin = origin;
        let reference = [-355.125, 435.];
        let connect = |offset, port: &str| {
            let mut profile = p.clone();
            profile.serial_port = port.into();
            let mut v = VirtualController::new();
            v.work_position = [100., 100.];
            v.work_offset = offset;
            RuntimeHandle::connect_with_bed(
                profile,
                move || Ok(v),
                None,
                None,
                None,
                Some(path.with_extension(i.to_string())),
            )
            .unwrap()
        };
        let mut rt = connect(reference, "virtual");
        let before = wait_origin_ready(&mut rt, &p);
        assert!(rt.require_bed_reference().is_ok());
        rt.change_origin(OriginAction::Set, before).unwrap();
        assert_eq!(wait_origin_terminal(&mut rt).state, RuntimeState::Complete);
        assert!(rt.require_bed_reference().is_err());
        drop(rt);
        let mut rt = connect([-255.125, 535.], "virtual");
        let changed = wait_origin_ready(&mut rt, &p);
        assert!(rt.require_bed_reference().is_err());
        assert!(rt
            .change_origin(OriginAction::Restore([0, 0]), changed.clone())
            .is_err());
        let action = rt.restore_bed_action(&p).unwrap();
        assert_eq!(action, OriginAction::Restore([-355125, 435000]));
        rt.change_origin(action, changed).unwrap();
        let status = wait_origin_terminal(&mut rt);
        assert_eq!(status.state, RuntimeState::Complete, "{}", status.message);
        assert_eq!(status.coordinates.unwrap().wco_mm, reference);
        assert!(rt.require_bed_reference().is_ok());
        let mut other = connect([0., 0.], "other");
        let mut other_profile = p.clone();
        other_profile.serial_port = "other".into();
        let current = wait_origin_ready(&mut other, &other_profile);
        assert!(other.restore_bed_action(&other_profile).is_none());
        assert!(other.change_origin(action, current).is_err());
    }
}

#[test]
fn corrupt_bed_reference_blocks_motion_but_keeps_read_and_air_off_available() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bed.json");
    std::fs::write(&path, b"?").unwrap();
    let p = profile();
    let mut rt = RuntimeHandle::connect_with_bed(
        p.clone(),
        || Ok(VirtualController::new()),
        None,
        None,
        None,
        Some(path.clone()),
    )
    .unwrap();
    let admission = wait_origin_ready(&mut rt, &p);
    assert!(rt.change_origin(OriginAction::Clear, admission).is_err());
    assert!(rt
        .start_jog(
            &p,
            crate::machine::build_incremental_jog(&p, [0., 0.], [10., 0.], 1000.).unwrap()
        )
        .is_err());
    assert!(rt.query("?").is_ok());
    rt.start(ExecutionSnapshot::from_bytes(Arc::new(b"M9\n".to_vec())).unwrap())
        .unwrap();
    assert_eq!(wait_origin_terminal(&mut rt).state, RuntimeState::Complete);
    assert_eq!(std::fs::read(path).unwrap(), b"?");
}

fn run_g10_macro(source: &str, corrupt: bool) -> (RuntimeStatus, String) {
    let profile = profile();
    let written = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        OriginProbe {
            inner: VirtualController::new(),
            written: written.clone(),
            corrupt_after_origin: corrupt,
            pending: vec![],
        },
    )
    .unwrap();
    wait_origin_ready(&mut runtime, &profile);
    let snapshot = ExecutionSnapshot::from_bytes(Arc::new(source.as_bytes().to_vec())).unwrap();
    assert!(runtime.start(snapshot.clone()).is_err());
    runtime.start_macro(snapshot).unwrap();
    let result = wait_origin_terminal(&mut runtime);
    let trace = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
    (result, trace)
}

#[test]
fn macro_g10_rechecks_before_resuming_and_can_restore_in_one_sequence() {
    let (result, trace) = run_g10_macro(
        "G0 X20 Y30\ng10l20p1x0y0\nG0 X3 Y5\nG10 L2 P1 X0 Y0\n",
        false,
    );
    assert_eq!(
        result.state,
        RuntimeState::Complete,
        "{} {trace}",
        result.message
    );
    let after = trace.split_once("G10 L20 P1 X0 Y0\n").unwrap().1;
    let (before_motion, tail) = after.split_once("G0 X3 Y5\n").unwrap();
    assert!(before_motion.contains("$#\n"), "{trace}");
    assert!(tail.contains("G10 L2 P1 X0 Y0\n"));
    let c = result.coordinates.unwrap();
    assert_eq!(c.machine_mm, [23., 35.]);
    assert_eq!(c.work_mm, c.machine_mm);
}

#[test]
fn endings_884_restart_cannot_bridge_two_origin_macro_segments() {
    #[derive(Clone, Copy, PartialEq)]
    enum Injection {
        Before,
        After,
        AfterGap,
    }
    use Injection::*;
    struct Restart {
        inner: VirtualController,
        wire: Arc<Mutex<Vec<u8>>>,
        trigger: &'static [u8],
        injection: Injection,
        delayed: bool,
        fired: bool,
        width: usize,
    }
    impl MachineTransport for Restart {
        fn write(&mut self, data: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(data)?;
            let mut wire = self.wire.lock().unwrap();
            wire.extend_from_slice(&data[..count]);
            if !self.fired && wire.ends_with(self.trigger) {
                let idle = self.inner.reads.pop_back().unwrap();
                assert!(idle.starts_with(b"<Idle|"));
                let banner = b"\r\nGrbl 1.1h ['$' for help]\r\n".as_slice();
                self.inner.reads.push_back(match self.injection {
                    Before => [banner, &idle].concat(),
                    After => [idle.as_slice(), banner].concat(),
                    AfterGap => {
                        self.delayed = true;
                        [idle.as_slice(), b"\r\n"].concat()
                    }
                });
                self.fired = true;
            }
            Ok(count)
        }
        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            if self.delayed && self.inner.reads.is_empty() {
                self.inner
                    .reads
                    .push_back(b"Grbl 1.1h ['$' for help]\r\n".to_vec());
                self.delayed = false;
                return Ok(TransportPoll::NoData);
            }
            let limit = self.width.min(bytes.len());
            self.inner.read(&mut bytes[..limit])
        }
    }

    let mut violations = Vec::new();
    for (trigger, injection, forbidden, width) in [
        (
            b"G0 X20 Y30\n?$I\n$$\n$G\n$#\n$N\n??".as_slice(),
            Before,
            "G10 L20",
            512,
        ),
        (b"G0 X20 Y30\n?$I\n$$\n$G\n$#\n$N\n??", After, "G10 L20", 3),
        (b"G10 L20 P1 X0 Y0\n?", After, "G0 X3 Y5", 512),
        (
            b"G10 L20 P1 X0 Y0\n?$I\n$$\n$G\n$#\n$N\n??",
            Before,
            "G0 X3 Y5",
            3,
        ),
        (b"G0 X20 Y30\n?$I\n$$\n$G\n$#\n$N\n??", AfterGap, "M5", 512),
        (b"G0 X20 Y30\n?$I\n$$\n$G\n$#\n$N\n??", AfterGap, "M5", 3),
    ] {
        let wire = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            Restart {
                inner: VirtualController::new(),
                wire: wire.clone(),
                trigger,
                injection,
                delayed: false,
                fired: false,
                width,
            },
        )
        .unwrap();
        wait_origin_ready(&mut runtime, &profile());
        runtime
            .start_macro(
                ExecutionSnapshot::from_bytes(Arc::new(
                    b"G0 X20 Y30\nG10 L20 P1 X0 Y0\nG0 X3 Y5\nG10 L2 P1 X0 Y0\n".to_vec(),
                ))
                .unwrap(),
            )
            .unwrap();
        let result = wait_origin_terminal(&mut runtime);
        let trace = wire.lock().unwrap();
        let tail = trace
            .windows(trigger.len())
            .position(|s| s == trigger)
            .expect("origin poll")
            + trigger.len();
        let later = String::from_utf8_lossy(&trace[tail..]);
        if later.contains(forbidden)
            || !matches!(result.state, RuntimeState::Error | RuntimeState::Uncertain)
            || result.coordinates.is_some()
        {
            violations.push((result.state, result.message, later.into_owned()));
        }
    }
    assert!(violations.is_empty(), "{violations:?}");
}

#[test]
fn macro_g10_unproven_origin_stops_at_source_line() {
    let (result, trace) = run_g10_macro("G21\nM5\nG10 L20 P1 X0 Y0\nG0 X8 Y8\n", true);
    assert_eq!(
        result.state,
        RuntimeState::Uncertain,
        "{} {trace}",
        result.message
    );
    assert!(result.message.contains("Macro L3"), "{}", result.message);
    assert!(!trace.contains("G0 X8"));
}

#[test]
fn macro_g10_keeps_the_physical_bed_pinned() {
    let (result, trace) = run_g10_macro("G0 X20 Y30\nG10 L20 P1 X0 Y0\nG0 X390 Y5\n", false);
    assert!(
        result.message.contains("Macro L3"),
        "{} {trace}",
        result.message
    );
    assert!(!trace.contains("G0 X390"));
}

#[test]
fn macro_g10_rejection_and_stop_never_release_the_next_segment() {
    struct RejectStep(OriginProbe, bool, &'static [u8]);
    impl MachineTransport for RejectStep {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let reject = self.0.pending.starts_with(self.2) && bytes.starts_with(b"\n");
            let count = self.0.write(&bytes[..bytes.len().min(1)])?;
            if reject && count == 1 {
                assert_eq!(self.0.inner.reads.pop_back().unwrap(), b"ok\r\n");
                if !self.1 {
                    self.0.inner.reads.push_back(b"error:20\r\n".to_vec());
                }
            }
            Ok(count)
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<TransportPoll, String> {
            self.0.read(buf)
        }
    }
    for (stop, target, failed_line) in [
        (false, &b"G10 "[..], 2),
        (true, b"G10 ", 2),
        (false, b"G0 X12", 4),
    ] {
        let written = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            RejectStep(
                OriginProbe {
                    inner: VirtualController::new(),
                    written: written.clone(),
                    corrupt_after_origin: false,
                    pending: vec![],
                },
                stop,
                target,
            ),
        )
        .unwrap();
        wait_origin_ready(&mut runtime, &profile());
        runtime
            .start_macro(
                ExecutionSnapshot::from_bytes(Arc::new(
                    b"G21\nG10 L20 P1 X0 Y0\nG21\nG0 X12\nG10 L2 P1 X0 Y0\nG0 X99\n".to_vec(),
                ))
                .unwrap(),
            )
            .unwrap();
        if stop {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !String::from_utf8_lossy(&written.lock().unwrap()).contains("G10 L20 P1 X0 Y0\n")
            {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            runtime.stop().unwrap();
        }
        let terminal = wait_origin_terminal(&mut runtime);
        assert_eq!(
            terminal.state,
            RuntimeState::Uncertain,
            "{}",
            terminal.message
        );
        assert!(
            terminal.message.contains(&format!("Macro L{failed_line}")),
            "{}",
            terminal.message
        );
        if !stop {
            assert!(terminal.controller_code.is_some(), "{}", terminal.message);
        }
        let trace = written.lock().unwrap();
        let trace = String::from_utf8_lossy(&trace);
        assert!(!trace.contains("G10 L2 P1") && !trace.contains("G0 X99"));
        assert_eq!(trace.contains("G0 X12"), failed_line == 4);
    }
}

#[test]
fn guided836_fragmented_probe_closes_and_never_admits_commands() {
    struct Flags(Virtual);
    impl MachineTransport for Flags {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let n = self.0.write(bytes)?;
            for row in &mut self.0.reads {
                if row.starts_with(b"[VER:1.1h") {
                    *row = b"[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\n".to_vec();
                }
            }
            Ok(n)
        }
        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            self.0.read(&mut bytes[..1])
        }
    }
    let original = crate::machine::ConnectionCapture::new();
    original.fixture("rx", b"[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\n");
    let trace = original.read_only_probe().unwrap();
    let mut runtime = RuntimeHandle::connect_factory_with_capture(
        profile(),
        || {
            Ok(Flags(Virtual {
                reads: VecDeque::new(),
                written: vec![],
                line: vec![],
                partial: 1,
            }))
        },
        Some(trace.clone()),
        None,
    )
    .unwrap();
    let status = wait_terminal(&mut runtime);
    assert_eq!(status.state, RuntimeState::Error, "{status:?}");
    assert!(status.observation.is_none() && status.coordinates.is_none());
    let snapshot = trace.snapshot().unwrap();
    assert_eq!(snapshot.outcome, "read_only_complete", "{status:?}");
    let tx: String = snapshot
        .records
        .into_iter()
        .filter(|r| r.direction == "tx")
        .map(|r| r.bytes_hex)
        .collect();
    assert_eq!(tx, "24490a24240a24470a24230a3f");
}

#[test]
fn guided836_result_survives_later_position_refresh_only_for_same_request() {
    let profile = profile();
    let mut r = RuntimeHandle::connect_virtual(profile.clone()).unwrap();
    wait_origin_ready(&mut r, &profile);
    let jog = super::super::build_incremental_jog(&profile, [0., 0.], [1., 0.], 300.).unwrap();
    r.start_jog(&profile, jog).unwrap();
    let id = r.status().jog_request.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(r.poll().state, RuntimeState::Ready | RuntimeState::Complete) {
        assert!(Instant::now() < deadline, "{:?}", r.status());
        thread::sleep(Duration::from_millis(4));
    }
    // A later position update can replace the visible text and request number.
    r.status.jog_request = None;
    r.status.note("Idle position refreshed");
    assert!(r.jog_completed(id));
    assert!(!r.jog_completed(id + 1));
    r.status.state = RuntimeState::Alarm;
    assert!(!r.jog_completed(id));
}
