//! Explicit opt-in original-firmware qualification; never opens serial devices.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdin, Command as ProcessCommand, Stdio},
    sync::Mutex,
};

struct Firmware {
    child: Child,
    input: ChildStdin,
    reader: Option<thread::JoinHandle<()>>,
    replies: mpsc::Receiver<Vec<u8>>,
    buffered: VecDeque<u8>,
    blocked: Arc<AtomicBool>,
    wire: Arc<Mutex<Vec<u8>>>,
    released: Arc<AtomicBool>,
}
impl Drop for Firmware {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.released.store(true, Ordering::Release);
    }
}
impl MachineTransport for Firmware {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.blocked.load(Ordering::Acquire) {
            return Ok(0);
        }
        let n = self
            .input
            .write(&bytes[..bytes.len().min(3)])
            .map_err(|error| error.to_string())?;
        self.wire.lock().unwrap().extend_from_slice(&bytes[..n]);
        Ok(n)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if self.blocked.load(Ordering::Acquire) {
            return Ok(TransportPoll::NoData);
        }
        if self.buffered.is_empty() {
            match self.replies.try_recv() {
                Ok(reply) => self.buffered.extend(reply),
                Err(mpsc::TryRecvError::Empty) => return Ok(TransportPoll::NoData),
                Err(mpsc::TryRecvError::Disconnected) => return Ok(TransportPoll::Disconnected),
            }
        }
        let n = bytes.len().min(self.buffered.len()).min(7);
        for byte in &mut bytes[..n] {
            *byte = self.buffered.pop_front().unwrap();
        }
        Ok(TransportPoll::Read(n))
    }
}

fn oracle_release() -> &'static str {
    match std::env::var("SPARKLINE_AVR_FIRMWARE").as_deref() {
        Ok("1.1f") => "1.1f",
        Ok("1.1h") | Err(std::env::VarError::NotPresent) => "1.1h",
        value => panic!("Unsupported AVR oracle release: {value:?}"),
    }
}

fn firmware_profile(id: &str, name: &str) -> MachineProfile {
    MachineProfile {
        id: id.into(),
        name: name.into(),
        serial_port: "virtual://avr-grbl".into(),
        baud: 115_200,
        workspace_mm: [200.; 2],
        s_max: 1000,
        version_prefix: oracle_release().into(),
        coordinate_mode: crate::machine::CoordinateMode::ManualPositioning,
        origin: crate::machine::OriginCorner::LowerLeft,
        homing: crate::machine::HomingAssumption::Manual,
        control_lines: Default::default(),
    }
}

fn firmware(root: &std::path::Path, transcript: &std::path::Path) -> Firmware {
    firmware_with_options(root, transcript, &[])
}

fn firmware_with_options(
    root: &std::path::Path,
    transcript: &std::path::Path,
    options: &[&str],
) -> Firmware {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/avr_grbl_oracle.cjs");
    let mut command = ProcessCommand::new("node");
    command
        .arg(script)
        .arg(root)
        .arg(transcript)
        .args(options)
        .args((oracle_release() == "1.1f").then_some("--grbl-1.1f"));
    spawn_firmware(command, true)
}

fn spawn_firmware(mut command: ProcessCommand, ready_handshake: bool) -> Firmware {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let (ready_tx, ready_rx) = mpsc::channel();
    let (tx, replies) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        let ready =
            !ready_handshake || (output.read_line(&mut line).is_ok() && line == "FIXTURE_READY\n");
        let _ = ready_tx.send(ready);
        if !ready {
            return;
        }
        let mut bytes = [0; 256];
        while let Ok(n) = output.read(&mut bytes) {
            if n == 0 || tx.send(bytes[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    // Construct the owner before assertions so timeout/error also kills/reaps.
    let fixture = Firmware {
        child,
        input,
        reader: Some(reader),
        replies,
        buffered: VecDeque::new(),
        blocked: Arc::new(AtomicBool::new(false)),
        wire: Arc::new(Mutex::new(vec![])),
        released: Arc::new(AtomicBool::new(false)),
    };
    assert_eq!(ready_rx.recv_timeout(Duration::from_secs(15)), Ok(true));
    fixture
}

#[test]
#[ignore = "original GRBL HEX/avr8js prepared assets and Node required; no hardware"]
fn original_grbl_dense_stream_fills_planner_and_waits_for_actual_idle() {
    let assets =
        std::env::var_os("SPARKLINE_AVR_ORACLE_ASSETS").expect("Prepared AVR assets required");
    let temporary = tempfile::tempdir().unwrap();
    let output = std::env::var_os("SPARKLINE_AVR_ORACLE_EVIDENCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temporary.path().to_owned());
    std::fs::create_dir_all(&output).unwrap();
    let transcript = output.join("firmware-dense.jsonl");
    let transport =
        firmware_with_options(std::path::Path::new(&assets), &transcript, &["--buffers"]);
    let blocked = transport.blocked.clone();
    let wire = transport.wire.clone();
    let released = transport.released.clone();
    let profile = firmware_profile("firmware-dense", "Original GRBL planner");
    let mut runtime = RuntimeHandle::connect(profile, transport).unwrap();
    wait_for(&mut runtime, |status| {
        status.state == RuntimeState::Ready && status.coordinates.is_some()
    });
    let mut program = b"G90 G21 G1 X0.1 F600 S0\n".to_vec();
    for line in 1..64 {
        program.extend_from_slice(if line % 2 == 0 {
            b"G1 X0.1 F600 S0\n"
        } else {
            b"G1 X0 F600 S0\n"
        });
    }
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.clone())).unwrap())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut gap_done = false;
    let mut pause = 0;
    let mut reserved_max = 0;
    let mut had_inflight = false;
    let mut acknowledged_before_idle = false;
    loop {
        let status = runtime.poll();
        assert!(
            !matches!(
                status.state,
                RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Disconnected
            ),
            "{status:?}"
        );
        reserved_max = reserved_max.max(status.progress.reserved_rx_bytes);
        assert!(reserved_max <= 127);
        had_inflight |= status.progress.fully_written_lines > status.progress.acknowledged_lines;
        acknowledged_before_idle |=
            status.progress.acknowledged_lines == 64 && status.state == RuntimeState::Running;
        if status.state == RuntimeState::Complete {
            break;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        if !gap_done && status.progress.fully_written_lines >= 12 {
            blocked.store(true, Ordering::Release);
            thread::sleep(Duration::from_millis(250));
            blocked.store(false, Ordering::Release);
            gap_done = true;
        } else if pause == 0 && status.progress.fully_written_lines >= 20 {
            runtime.hold().unwrap();
            pause = 1;
        } else if pause == 1 && status.state == RuntimeState::Holding {
            runtime.resume().unwrap();
            pause = 2;
        }
        thread::sleep(Duration::from_millis(3));
    }
    assert!(gap_done && pause == 2 && had_inflight && acknowledged_before_idle);
    assert_eq!(runtime.status().progress.acknowledged_lines, 64);
    assert!(runtime
        .status()
        .work_position_mm
        .is_some_and(|position| position[0].abs() < 0.005));
    let bytes = wire.lock().unwrap().clone();
    assert!(!bytes.contains(&0x18));
    let ordinary: Vec<u8> = bytes
        .into_iter()
        .filter(|byte| !matches!(byte, b'?' | b'!' | b'~'))
        .collect();
    let start = ordinary
        .windows(7)
        .position(|bytes| bytes == b"G90 G21")
        .unwrap();
    assert_eq!(&ordinary[start..], program);
    release_firmware(runtime, &released);
    let records: Vec<serde_json::Value> = std::fs::read_to_string(&transcript)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let available_min = records
        .iter()
        .filter(|record| record["kind"] == "RX")
        .filter_map(|record| record["value"].as_str())
        .filter_map(|line| line.split('|').find_map(|field| field.strip_prefix("Bf:")))
        .filter_map(|field| field.split(',').next()?.parse::<usize>().ok())
        .min();
    assert_eq!(
        available_min,
        Some(0),
        "Actual firmware planner never saturated"
    );
    eprintln!("FIRMWARE dense_lines=64 reserved_max={reserved_max} planner_available_min=0 ack_before_idle=true pause_resume=1 gap_ms=250 complete=true");
}

fn release_firmware(runtime: RuntimeHandle, released: &AtomicBool) {
    runtime.disconnect().unwrap();
    drop(runtime);
    let release_deadline = Instant::now() + Duration::from_secs(2);
    while !released.load(Ordering::Acquire) {
        assert!(
            Instant::now() < release_deadline,
            "Firmware child retained after owner close"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for(runtime: &mut RuntimeHandle, predicate: impl Fn(&RuntimeStatus) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = runtime.poll();
        assert!(
            !matches!(
                status.state,
                RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Disconnected
            ),
            "{status:?}"
        );
        if predicate(status) {
            return;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(3));
    }
}

#[test]
#[ignore = "original GRBL HEX/avr8js prepared assets and Node required; no hardware"]
fn original_grbl_firmware_runs_pause_resume_and_short_delivery_gaps() {
    let root = std::env::var_os("SPARKLINE_AVR_ORACLE_ASSETS")
        .expect("Set SPARKLINE_AVR_ORACLE_ASSETS to the documented prepared assets directory");
    let root = std::path::Path::new(&root);
    let evidence = tempfile::tempdir().unwrap();
    let output = std::env::var_os("SPARKLINE_AVR_ORACLE_EVIDENCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| evidence.path().to_owned());
    std::fs::create_dir_all(&output).unwrap();
    for gap_ms in [0, 250, 1000] {
        // Write directly to requested evidence so a panic retains the red trace.
        let transcript = output.join(format!("firmware-{gap_ms}.jsonl"));
        let transport = firmware(root, &transcript);
        let blocked = transport.blocked.clone();
        let wire = transport.wire.clone();
        let released = transport.released.clone();
        let profile = firmware_profile("firmware-bench", "Original GRBL firmware");
        let mut runtime = RuntimeHandle::connect(profile, transport).unwrap();
        wait_for(&mut runtime, |status| {
            status.state == RuntimeState::Ready && status.coordinates.is_some()
        });
        let program = b"G90 G21 G1 X10 F600 S0\nG1 X0 F600 S0\nG1 X10 F600 S0\nG1 X0 F600 S0\n";
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
            .unwrap();
        wait_for(&mut runtime, |status| {
            status.progress.fully_written_lines > 0
        });
        blocked.store(true, Ordering::Release);
        thread::sleep(Duration::from_millis(gap_ms));
        blocked.store(false, Ordering::Release);
        wait_for(&mut runtime, |status| {
            status
                .work_position_mm
                .is_some_and(|position| position[0] > 0.01)
        });
        runtime.hold().unwrap();
        wait_for(&mut runtime, |status| status.state == RuntimeState::Holding);
        runtime.resume().unwrap();
        wait_for(&mut runtime, |status| {
            status.state == RuntimeState::Complete
        });
        assert_eq!(runtime.status().progress.acknowledged_lines, 4);
        assert!(runtime
            .status()
            .work_position_mm
            .is_some_and(|position| position[0].abs() < 0.01));
        let bytes = wire.lock().unwrap().clone();
        assert!(!bytes.contains(&0x18));
        assert_eq!(bytes.iter().filter(|&&byte| byte == b'!').count(), 1);
        assert_eq!(bytes.iter().filter(|&&byte| byte == b'~').count(), 1);
        let ordinary: Vec<u8> = bytes
            .into_iter()
            .filter(|byte| !matches!(byte, b'?' | b'!' | b'~'))
            .collect();
        let start = ordinary
            .windows(7)
            .position(|bytes| bytes == b"G90 G21")
            .unwrap();
        assert_eq!(&ordinary[start..], program);
        release_firmware(runtime, &released);
        eprintln!("FIRMWARE gap_ms={gap_ms} exact_lines=4 pause_resume=1 complete=true");
    }
}

#[test]
#[ignore = "original GRBL HEX/avr8js prepared assets and Node required; no hardware"]
fn original_grbl_reviewable_long_dwell_does_not_look_like_lost_ack() {
    let assets =
        std::env::var_os("SPARKLINE_AVR_ORACLE_ASSETS").expect("Prepared AVR assets required");
    let temporary = tempfile::tempdir().unwrap();
    let output = std::env::var_os("SPARKLINE_AVR_ORACLE_EVIDENCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temporary.path().to_owned());
    std::fs::create_dir_all(&output).unwrap();
    let transport = firmware(
        std::path::Path::new(&assets),
        &output.join("firmware-dwell.jsonl"),
    );
    let released = transport.released.clone();
    let wire = transport.wire.clone();
    let mut runtime = RuntimeHandle::connect(
        firmware_profile("firmware-dwell", "Original GRBL dwell"),
        transport,
    )
    .unwrap();
    wait_for(&mut runtime, |status| {
        status.state == RuntimeState::Ready && status.coordinates.is_some()
    });
    let program = b"G90 G21 G1 X1 F600 S0\nG4 P7\nG1 X0 F600 S0\n";
    runtime
        .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
        .unwrap();
    let started = Instant::now();
    wait_for(&mut runtime, |status| {
        status.state == RuntimeState::Complete
    });
    assert!(started.elapsed() >= Duration::from_secs(7));
    assert_eq!(runtime.status().progress.acknowledged_lines, 3);
    let captured = wire.lock().unwrap().clone();
    assert!(!captured.contains(&0x18));
    let ordinary: Vec<u8> = captured.into_iter().filter(|byte| *byte != b'?').collect();
    let start = ordinary
        .windows(7)
        .position(|bytes| bytes == b"G90 G21")
        .unwrap();
    assert_eq!(&ordinary[start..], program);
    release_firmware(runtime, &released);
    eprintln!("FIRMWARE dwell_seconds=7 exact_lines=3 no_reset=true complete=true");
}

#[test]
#[ignore = "pinned grblHAL Simulator and private laser EEPROM required; no hardware"]
fn grblhal_simulator_streams_exact_program_across_gap_and_hold() {
    let binary =
        std::env::var_os("SPARKLINE_GRBLHAL_ORACLE").expect("Simulator executable required");
    let source_eeprom =
        std::env::var_os("SPARKLINE_GRBLHAL_LASER_EEPROM").expect("Laser EEPROM fixture required");
    let temporary = tempfile::tempdir().unwrap();
    let eeprom = temporary.path().join("test.eeprom");
    std::fs::copy(source_eeprom, &eeprom).unwrap();
    let mut command = ProcessCommand::new(binary);
    command
        .current_dir(temporary.path())
        .args(["-n", "-b", "blocks", "-s", "steps", "-e"])
        .arg(eeprom);
    let transport = spawn_firmware(command, false);
    let blocked = transport.blocked.clone();
    let wire = transport.wire.clone();
    let released = transport.released.clone();
    let mut profile = firmware_profile("grblhal-laser", "grblHAL simulator");
    profile.version_prefix = crate::machine::ControllerDialect::GrblHalXyz.key().into();
    profile.serial_port = "virtual://grblhal-oracle".into();
    let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
    wait_for(&mut runtime, |status| {
        status.state == RuntimeState::Ready && status.coordinates.is_some()
    });
    let mut program = b"G90 G21 G1 X0.2 F120 S0\n".to_vec();
    for line in 1..24 {
        program.extend_from_slice(if line % 2 == 0 {
            b"G1 X0.2 F120 S0\n"
        } else {
            b"G1 X0 F120 S0\n"
        });
    }
    let status = runtime.status();
    let epoch = status.observation.as_ref().unwrap().connection_epoch;
    let admission =
        CapturedStartAdmission::capture(&profile, &status.coordinates.unwrap(), epoch).unwrap();
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(program.clone())).unwrap(),
            admission,
        )
        .unwrap();
    wait_for(&mut runtime, |status| {
        status.progress.fully_written_lines >= 8 && status.state == RuntimeState::Running
    });
    blocked.store(true, Ordering::Release);
    thread::sleep(Duration::from_millis(250));
    blocked.store(false, Ordering::Release);
    runtime.hold().unwrap();
    wait_for(&mut runtime, |status| status.state == RuntimeState::Holding);
    runtime.resume().unwrap();
    wait_for(&mut runtime, |status| {
        status.state == RuntimeState::Complete
    });
    assert_eq!(runtime.status().progress.acknowledged_lines, 24);
    let bytes = wire.lock().unwrap().clone();
    assert!(!bytes.contains(&0x18));
    assert!(bytes.contains(&b'!') && bytes.contains(&b'~'));
    let ordinary: Vec<u8> = bytes
        .into_iter()
        .filter(|byte| !matches!(byte, b'?' | b'!' | b'~'))
        .collect();
    let start = ordinary
        .windows(7)
        .position(|bytes| bytes == b"G90 G21")
        .unwrap();
    assert_eq!(&ordinary[start..], program);
    assert_eq!(
        ordinary[..start]
            .split_inclusive(|byte| *byte == b'\n')
            .filter(|line| *line == b"$SPINDLESH\n")
            .count(),
        2
    );
    release_firmware(runtime, &released);
}

/// Inject the single damaged display field seen in the Falcon capture. Status,
/// parser state, acknowledgements and program execution come from the emulator.
struct DamagedG54 {
    inner: Firmware,
    line: Vec<u8>,
    output: VecDeque<u8>,
}
impl MachineTransport for DamagedG54 {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.inner.write(bytes)
    }
    fn read(&mut self, dest: &mut [u8]) -> Result<TransportPoll, String> {
        let mut scratch = [0; 256];
        while self.output.is_empty() {
            match self.inner.read(&mut scratch)? {
                TransportPoll::Read(n) => {
                    for &byte in &scratch[..n] {
                        self.line.push(byte);
                        if byte == b'\n' {
                            if self.line.starts_with(b"[G54:") {
                                let end = self.line.iter().position(|b| *b == b',').unwrap();
                                self.line.splice(5..end, b"-nan".iter().copied());
                            }
                            self.output.extend(self.line.drain(..));
                        }
                    }
                }
                other => return Ok(other),
            }
        }
        let count = dest.len().min(self.output.len());
        for slot in &mut dest[..count] {
            *slot = self.output.pop_front().unwrap();
        }
        Ok(TransportPoll::Read(count))
    }
}

#[test]
#[ignore = "original GRBL HEX/avr8js prepared assets and Node required; no hardware"]
fn original_grbl_confirms_recovered_g54_before_first_move() {
    let assets = std::env::var_os("SPARKLINE_AVR_ORACLE_ASSETS").unwrap();
    let output = tempfile::tempdir().unwrap();
    let evidence = std::env::var_os("SPARKLINE_AVR_ORACLE_EVIDENCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| output.path().into());
    std::fs::create_dir_all(&evidence).unwrap();
    let firmware = firmware(
        std::path::Path::new(&assets),
        &evidence.join("recovered-g54.jsonl"),
    );
    let released = firmware.released.clone();
    let wire = firmware.wire.clone();
    let profile = firmware_profile("damaged-display", "GRBL coordinate test");
    let mut runtime = RuntimeHandle::connect(
        profile.clone(),
        DamagedG54 {
            inner: firmware,
            line: vec![],
            output: VecDeque::new(),
        },
    )
    .unwrap();
    wait_for(&mut runtime, |s| {
        s.state == RuntimeState::Ready && s.coordinates.is_some()
    });
    let state = runtime.status();
    let proof = state.observation.as_ref().unwrap();
    assert_eq!(
        proof.coordinate_basis.recovered_axis,
        Some(crate::machine::OffsetAxis::X)
    );
    let admission = CapturedStartAdmission::capture(
        &profile,
        &state.coordinates.unwrap(),
        proof.connection_epoch,
    )
    .unwrap();
    let program = b"M5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nM4 S0\nG1 X0.2 F120 S0\nM5\n";
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap(),
            admission,
        )
        .unwrap();
    wait_for(&mut runtime, |s| s.state == RuntimeState::Complete);
    let bytes = wire.lock().unwrap().clone();
    assert!(bytes
        .windows(b"G49 G92.1\n?".len())
        .any(|w| w == b"G49 G92.1\n?"));
    let ordinary = bytes.into_iter().filter(|b| *b != b'?').collect::<Vec<_>>();
    assert!(ordinary.ends_with(program));
    release_firmware(runtime, &released);
}

#[test]
#[ignore = "original GRBL HEX/avr8js prepared assets and Node required; no hardware"]
fn original_grbl_hard_limit_blocks_start_at_the_final_position_read() {
    let assets = std::env::var_os("SPARKLINE_AVR_ORACLE_ASSETS").unwrap();
    let temporary = tempfile::tempdir().unwrap();
    let evidence = std::env::var_os("SPARKLINE_AVR_ORACLE_EVIDENCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temporary.path().into());
    std::fs::create_dir_all(&evidence).unwrap();
    let transcript = evidence.join("start-hard-limit.jsonl");
    let firmware = firmware_with_options(
        std::path::Path::new(&assets),
        &transcript,
        &["--final-start-limit"],
    );
    let released = firmware.released.clone();
    let wire = firmware.wire.clone();
    let profile = firmware_profile("start-hard-limit", "Original GRBL hard limit");
    let mut runtime = RuntimeHandle::connect(profile.clone(), firmware).unwrap();
    wait_for(&mut runtime, |status| {
        status.state == RuntimeState::Ready && status.coordinates.is_some()
    });
    let status = runtime.status();
    let observation = status.observation.as_ref().unwrap();
    let observed_firmware = observation.detected_firmware().unwrap();
    assert_eq!(observed_firmware.key(), oracle_release());
    let admission = CapturedStartAdmission::capture(
        &profile,
        &status.coordinates.unwrap(),
        observation.connection_epoch,
    )
    .unwrap();
    let snapshot = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap();
    runtime.start_captured(snapshot.clone(), admission).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while runtime.connection_alive() {
        let status = runtime.poll();
        assert!(
            !matches!(status.state, RuntimeState::Running | RuntimeState::Complete)
                && Instant::now() < deadline,
            "{status:?}"
        );
        thread::sleep(Duration::from_millis(3));
    }
    let status = runtime.poll();
    assert_eq!(status.state, RuntimeState::Uncertain, "{status:?}");
    assert_eq!(status.message, "ALARM:1");
    assert_eq!(
        status.controller_code,
        Some(crate::machine::ControllerCode::Alarm(
            std::num::NonZeroU8::MIN
        ))
    );
    assert_eq!(
        status.observation.as_ref().unwrap().detected_firmware(),
        Some(observed_firmware)
    );
    assert!(status.coordinates.is_none() && status.work_position_mm.is_none());
    assert_eq!(status.progress.fully_written_lines, 0);
    assert!(runtime.start(snapshot).is_err());
    assert!(released.load(Ordering::Acquire));

    let bytes = wire.lock().unwrap();
    assert!(bytes.ends_with(b"$I\n$$\n$G\n$#\n??"), "{bytes:?}");
    let ordinary: Vec<u8> = bytes.iter().copied().filter(|byte| *byte != b'?').collect();
    assert_eq!(ordinary, b"$I\n$$\n$G\n$#\n$I\n$$\n$G\n$#\n");
    let records: Vec<serde_json::Value> = std::fs::read_to_string(&transcript)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let input = records
        .iter()
        .position(|row| row["kind"] == "LIMIT_INPUT")
        .unwrap();
    let alarm = records
        .iter()
        .position(|row| row["kind"] == "RX" && row["value"] == "ALARM:1")
        .unwrap();
    let traced_tx: Vec<u8> = records[..input]
        .iter()
        .filter(|row| row["kind"] == "TX")
        .flat_map(|row| row["value"].as_array().unwrap())
        .map(|value| u8::try_from(value.as_u64().unwrap()).unwrap())
        .collect();
    assert_eq!(*bytes, traced_tx);
    assert!(!records[input..].iter().any(|row| row["kind"] == "TX"));
    let host_start = records.iter().position(|row| row["kind"] == "TX").unwrap();
    assert_eq!(
        records[host_start..input]
            .iter()
            .filter(|row| row["kind"] == "RX" && row["value"] == "$21=1")
            .count(),
        2
    );
    assert!(input < alarm);
    eprintln!(
        "FIRMWARE {} hard-limit=ALARM:1 typed=true program_bytes=0",
        oracle_release()
    );
}
