use super::*;
use crate::machine::{
    CapturedStartAdmission, ExecutionSnapshot, MachineProfile, RuntimeHandle, RuntimeState,
};

const MODAL: &[u8] = b"G21 G17 G90 G94 G54 G40 G49 G92.1\n";
const PROGRAM: &[u8] = b"(SparkLine finalized GRBL)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nM4 S0\nG1 X1.000 Y2.000 F600 S0\nM5\n";
const PARALLEL: usize = 6;

fn profile() -> MachineProfile {
    serde_json::from_value(serde_json::json!({
        "id": "firmware-model",
        "name": "Firmware model",
        "serial_port": "virtual://firmware-model",
        "baud": 115200,
        "workspace_mm": [400, 415],
        "s_max": 1000,
        "version_prefix": "auto",
        "coordinate_mode": "ManualPositioning",
    }))
    .unwrap()
}

fn milliseconds(value: u64) -> Duration {
    Duration::from_millis(value)
}

/// Polls until `done` accepts a status; a terminal state or the deadline is an error.
fn wait(
    runtime: &mut RuntimeHandle,
    limit: Duration,
    done: impl Fn(&crate::machine::RuntimeStatus) -> bool,
) -> Result<Duration, String> {
    let started = Instant::now();
    loop {
        let status = runtime.poll();
        if done(status) {
            return Ok(started.elapsed());
        }
        if matches!(
            status.state,
            RuntimeState::Error
                | RuntimeState::Uncertain
                | RuntimeState::Alarm
                | RuntimeState::Diagnostics
                | RuntimeState::Disconnected
        ) {
            return Err(format!(
                "{:?} after {:?}: {}",
                status.state,
                started.elapsed(),
                status.message
            ));
        }
        if started.elapsed() > limit {
            return Err(format!(
                "still {:?} after {limit:?}: {}",
                status.state, status.message
            ));
        }
        thread::sleep(milliseconds(2));
    }
}

fn connect(config: ModelConfig) -> Result<(RuntimeHandle, Arc<Mutex<ModelShared>>), String> {
    let (model, shared) = FirmwareModel::new(config);
    let mut runtime = RuntimeHandle::connect(profile(), model)?;
    wait(&mut runtime, Duration::from_secs(15), |status| {
        status.state == RuntimeState::Ready && status.coordinates.is_some()
    })?;
    Ok((runtime, shared))
}

/// Runs the cases a few at a time, so sleeping threads keep honest timing.
fn run_matrix<C: Send + std::fmt::Debug + Clone + 'static>(
    cases: Vec<C>,
    run: fn(C) -> Result<String, String>,
) -> (Vec<String>, Vec<String>) {
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    for batch in cases.chunks(PARALLEL) {
        let handles: Vec<_> = batch
            .iter()
            .cloned()
            .map(|case| (case.clone(), thread::spawn(move || run(case))))
            .collect();
        for (case, handle) in handles {
            match handle.join().expect("case thread") {
                Ok(detail) => passed.push(format!("{case:?}: {detail}")),
                Err(detail) => failed.push(format!("{case:?}: {detail}")),
            }
        }
    }
    (passed, failed)
}

fn read_line(model: &mut FirmwareModel) -> String {
    let started = Instant::now();
    let mut line = Vec::new();
    let mut buffer = [0_u8; 64];
    while !line.ends_with(b"\n") {
        assert!(started.elapsed() < Duration::from_secs(2), "{line:?}");
        if let TransportPoll::Read(count) = model.read(&mut buffer).unwrap() {
            line.extend_from_slice(&buffer[..count]);
        }
    }
    String::from_utf8(line).unwrap()
}

#[test]
fn work_offset_field_follows_the_grbl_report_counter() {
    let mut config = ModelConfig::falcon(1);
    config.read_block = Duration::ZERO;
    config.motion = milliseconds(30);
    let (mut model, shared) = FirmwareModel::new(config);
    let mut with_wco = Vec::new();
    for index in 0..21 {
        model.write(b"?").unwrap();
        let report = read_line(&mut model);
        assert!(report.starts_with("<Idle|MPos:") && report.ends_with(">\r\r\n"));
        if report.contains("|WCO:") {
            with_wco.push(index);
        }
    }
    assert_eq!(with_wco, [0, 10, 20]);

    // Reselecting G54 does not refresh; G92.1 does.
    model.write(b"G54\n").unwrap();
    assert_eq!(read_line(&mut model), "ok\r\r\n");
    model.write(b"?").unwrap();
    assert!(!read_line(&mut model).contains("|WCO:"));
    model.write(MODAL).unwrap();
    assert_eq!(read_line(&mut model), "ok\r\r\n");
    model.write(b"?").unwrap();
    assert!(read_line(&mut model).contains("|WCO:"));

    // A report issued while moving reloads the slow count, which then keeps
    // running down after the controller is idle again.
    shared.lock().unwrap().wco_counter = 0;
    model.write(b"G1 X1.000 Y2.000 F600 S0\n").unwrap();
    assert_eq!(read_line(&mut model), "ok\r\r\n");
    model.write(b"?").unwrap();
    let moving = read_line(&mut model);
    assert!(moving.starts_with("<Run|MPos:1.000,2.000,") && moving.contains("|WCO:"));
    thread::sleep(milliseconds(40));
    for _ in 0..29 {
        model.write(b"?").unwrap();
        let report = read_line(&mut model);
        assert!(report.starts_with("<Idle|") && !report.contains("|WCO:"));
    }
    model.write(b"?").unwrap();
    assert!(read_line(&mut model).contains("|WCO:"));
    assert!(shared.lock().unwrap().unsupported.is_empty());
}

#[test]
fn replies_are_delayed_fragmented_and_lost_during_boot() {
    let mut config = ModelConfig::falcon(7);
    config.boot = Some(milliseconds(60));
    config.latency = milliseconds(25);
    config.jitter = milliseconds(5);
    config.max_read = 3;
    let (mut model, shared) = FirmwareModel::new(config);
    let opened = Instant::now();
    model.write(b"$I\n").unwrap();
    assert_eq!(read_line(&mut model), "\r\r\n");
    assert_eq!(read_line(&mut model), "Grbl 1.1f ['$' for help]\r\r\n");
    assert!(opened.elapsed() >= milliseconds(60));
    assert_eq!(shared.lock().unwrap().lost_before_boot, 1);
    let asked = Instant::now();
    model.write(b"?").unwrap();
    let mut buffer = [0_u8; 512];
    let first = loop {
        if let TransportPoll::Read(count) = model.read(&mut buffer).unwrap() {
            break count;
        }
    };
    assert!(asked.elapsed() >= milliseconds(25));
    assert_eq!(first, 3);
    model.write(b"$RST=*\n").unwrap();
    assert_eq!(shared.lock().unwrap().unsupported, ["$RST=*"]);
}

#[derive(Clone, Debug)]
struct ConnectCase {
    counter: u8,
    latency_ms: u64,
    boot_ms: Option<u64>,
    max_read: usize,
}

fn connect_case(case: ConnectCase) -> Result<String, String> {
    let mut config = ModelConfig::falcon(u64::from(case.counter) * 1000 + case.latency_ms);
    config.wco_counter = case.counter;
    config.latency = milliseconds(case.latency_ms);
    config.jitter = milliseconds(case.latency_ms / 2);
    config.boot = case.boot_ms.map(milliseconds);
    config.max_read = case.max_read;
    let started = Instant::now();
    let (runtime, shared) = connect(config)?;
    let elapsed = started.elapsed();
    runtime.disconnect().ok();
    let shared = shared.lock().unwrap();
    if !shared.unsupported.is_empty() {
        return Err(format!("unsupported {:?}", shared.unsupported));
    }
    Ok(format!("ready in {elapsed:?}"))
}

#[test]
fn falcon_model_connects_for_every_counter_phase_delay_and_fragment() {
    let mut cases = Vec::new();
    for counter in [0, 4, 9] {
        for latency_ms in [0, 12, 30] {
            for boot_ms in [None, Some(150)] {
                for max_read in [3, 64] {
                    cases.push(ConnectCase {
                        counter,
                        latency_ms,
                        boot_ms,
                        max_read,
                    });
                }
            }
        }
    }
    let (passed, failed) = run_matrix(cases, connect_case);
    println!("{}", passed.join("\n"));
    assert!(failed.is_empty(), "{failed:#?}");
}

#[derive(Clone, Debug)]
struct StartCase {
    /// Firmware counter when the job is requested, as left by earlier activity.
    counter: u8,
    latency_ms: u64,
    /// Whether the modelled firmware refreshes WCO after `G92.1`, as GRBL does.
    refresh: bool,
}

fn start_case(case: StartCase) -> Result<String, String> {
    let mut config = ModelConfig::falcon(u64::from(case.counter) * 1000 + case.latency_ms);
    config.latency = milliseconds(case.latency_ms);
    config.jitter = milliseconds(case.latency_ms / 2);
    config.g92_1_refreshes_wco = case.refresh;
    let (mut runtime, shared) = connect(config)?;
    let (coordinates, epoch) = {
        let status = runtime.status();
        (
            status.coordinates.expect("ready with coordinates"),
            status
                .observation
                .as_ref()
                .expect("observation")
                .connection_epoch,
        )
    };
    let admission = CapturedStartAdmission::capture(&profile(), &coordinates, epoch)?;
    let before = {
        let mut shared = shared.lock().unwrap();
        shared.wco_counter = case.counter;
        shared.events.len()
    };
    let started = Instant::now();
    runtime.start_captured(
        ExecutionSnapshot::from_bytes(Arc::new(PROGRAM.to_vec()))?,
        admission,
    )?;
    wait(&mut runtime, Duration::from_secs(25), |status| {
        status.state == RuntimeState::Complete
    })?;
    let elapsed = started.elapsed();
    runtime.disconnect().ok();
    let shared = shared.lock().unwrap();
    if !shared.unsupported.is_empty() {
        return Err(format!("unsupported {:?}", shared.unsupported));
    }
    let events = &shared.events[before..];
    let command = |bytes: &[u8]| {
        events
            .iter()
            .position(|event| *event == ModelEvent::Command(bytes.to_vec()))
            .ok_or(format!("{:?} never sent", bytes.escape_ascii().to_string()))
    };
    let modal = command(MODAL)?;
    let motion = command(b"M4 S0\n")?;
    let probes_before = events[..modal]
        .iter()
        .filter(|event| matches!(event, ModelEvent::Status { .. }))
        .count();
    let confirmed = events[modal..motion].iter().any(|event| {
        matches!(
            event,
            ModelEvent::Status {
                busy: false,
                wco: true
            }
        )
    });
    if !confirmed {
        return Err("motion started without a fresh WCO after the modal prologue".into());
    }
    Ok(format!(
        "complete in {elapsed:?}, {probes_before} status reports before the prologue"
    ))
}

#[test]
fn silent_controller_during_the_work_offset_wait_ends_the_start_without_motion() {
    let mut config = ModelConfig::falcon(29);
    config.latency = milliseconds(12);
    let (mut runtime, shared) = connect(config).unwrap();
    let (coordinates, epoch) = {
        let status = runtime.status();
        (
            status.coordinates.unwrap(),
            status.observation.as_ref().unwrap().connection_epoch,
        )
    };
    let admission = CapturedStartAdmission::capture(&profile(), &coordinates, epoch).unwrap();
    let before = {
        let mut shared = shared.lock().unwrap();
        shared.wco_counter = WCO_REFRESH_BUSY - 1;
        shared.events.len()
    };
    runtime
        .start_captured(
            ExecutionSnapshot::from_bytes(Arc::new(PROGRAM.to_vec())).unwrap(),
            admission,
        )
        .unwrap();
    // Let the wait make progress, then stop answering in the middle of it.
    let muted = loop {
        runtime.poll();
        let mut shared = shared.lock().unwrap();
        let probes = shared.events[before..]
            .iter()
            .filter(|event| matches!(event, ModelEvent::Status { .. }))
            .count();
        if probes >= 8 {
            shared.mute = true;
            break Instant::now();
        }
        drop(shared);
        thread::sleep(milliseconds(2));
    };
    let failure = wait(&mut runtime, Duration::from_secs(12), |_| false).unwrap_err();
    let silence = muted.elapsed();
    assert!(failure.starts_with("Error after"), "{failure}");
    assert!(
        silence >= Duration::from_millis(2900) && silence < Duration::from_secs(5),
        "{silence:?}: {failure}"
    );
    let shared = shared.lock().unwrap();
    let sent: Vec<_> = shared.events[before..]
        .iter()
        .filter_map(|event| match event {
            ModelEvent::Command(bytes) => Some(bytes.as_slice()),
            ModelEvent::Status { .. } => None,
        })
        .collect();
    assert!(
        sent.iter().all(|bytes| matches!(
            *bytes,
            b"?" | b"$I\n" | b"$$\n" | b"$G\n" | b"$#\n" | b"$N\n"
        )),
        "{:?}",
        sent.iter()
            .map(|bytes| bytes.escape_ascii().to_string())
            .collect::<Vec<_>>()
    );
}

fn start_cases(counters: &[u8], latencies: &[u64]) -> Vec<StartCase> {
    counters
        .iter()
        .flat_map(|&counter| {
            latencies.iter().map(move |&latency_ms| StartCase {
                counter,
                latency_ms,
                refresh: true,
            })
        })
        .collect()
}

#[test]
fn falcon_model_starts_a_job_from_the_slowest_counter_phases() {
    let mut cases = start_cases(&[0, 9, 19, 29], &[0, 12, 30]);
    // A fork without the G92.1 refresh still confirms through the counter.
    cases.extend(
        start_cases(&[0, 29], &[0, 30])
            .into_iter()
            .map(|case| StartCase {
                refresh: false,
                ..case
            }),
    );
    let (passed, failed) = run_matrix(cases, start_case);
    println!("{}", passed.join("\n"));
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
#[ignore = "full counter sweep, about two minutes; no hardware"]
fn falcon_model_starts_a_job_from_every_counter_phase() {
    let counters: Vec<u8> = (0..WCO_REFRESH_BUSY).collect();
    let (passed, failed) = run_matrix(start_cases(&counters, &[0, 12, 30, 60]), start_case);
    println!("{}", passed.join("\n"));
    assert!(failed.is_empty(), "{failed:#?}");
}
