use super::*;
use crate::machine::WireJournal;
use std::io::Write;

fn event(elapsed_ms: u64, kind: WireEvent, bytes: &[u8]) -> Event {
    Event {
        elapsed_ms,
        kind,
        bytes: bytes.to_vec(),
    }
}

fn session(events: Vec<Event>) -> Session {
    let mut all = vec![
        event(0, WireEvent::Opening, b""),
        event(0, WireEvent::Opened, b""),
    ];
    all.extend(events);
    Session {
        id: 1,
        transport: "serial".into(),
        events: all,
    }
}

fn read_now(transport: &mut ReplayTransport) -> Result<TransportPoll, String> {
    let mut buffer = [0_u8; 512];
    transport.read(&mut buffer)
}

fn read_until(transport: &mut ReplayTransport, expected: &[u8]) -> Duration {
    let started = Instant::now();
    let mut received = Vec::new();
    let mut buffer = [0_u8; 512];
    while received.len() < expected.len() {
        assert!(started.elapsed() < Duration::from_secs(5), "{received:?}");
        match transport.read(&mut buffer).unwrap() {
            TransportPoll::Read(count) => received.extend_from_slice(&buffer[..count]),
            TransportPoll::NoData => thread::sleep(Duration::from_millis(1)),
            TransportPoll::Disconnected => panic!("unexpected disconnect"),
        }
    }
    assert_eq!(received, expected);
    started.elapsed()
}

/// Runs the in-process virtual controller once and returns the journal it produced.
fn record_virtual_session() -> (String, String) {
    let journal = WireJournal::default();
    let profile: MachineProfile = serde_json::from_value(serde_json::json!({
        "id": "wire-replay-source",
        "name": "Wire replay source",
        "serial_port": "virtual://grbl",
        "baud": 115200,
        "workspace_mm": [400, 415],
        "s_max": 1000,
        "version_prefix": "auto",
        "coordinate_mode": "ManualPositioning",
    }))
    .unwrap();
    let mut runtime =
        RuntimeHandle::connect_virtual_with_capture(profile, None, Some(&journal)).unwrap();
    let started = Instant::now();
    let mut settled: Option<(Instant, RuntimeState)> = None;
    // Keep the link idle long enough to record periodic status polls.
    while settled.is_none_or(|(at, _)| at.elapsed() < Duration::from_millis(1600)) {
        let state = runtime.poll().state;
        if settled.is_none() && !matches!(state, RuntimeState::Connecting | RuntimeState::Observing)
        {
            settled = Some((Instant::now(), state));
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{state:?}");
        thread::sleep(Duration::from_millis(2));
    }
    runtime.disconnect().unwrap();
    drop(runtime);
    let closed = Instant::now();
    loop {
        let json = serde_json::to_string(&journal.snapshot().unwrap()).unwrap();
        if json.contains("\"closed\"") {
            return (json, format!("{:?}", settled.unwrap().1));
        }
        assert!(closed.elapsed() < Duration::from_secs(5), "port not closed");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn journal_recording_of_the_virtual_controller_replays_to_the_same_state_in_both_modes() {
    let (json, recorded_state) = record_virtual_session();
    let sessions = parse_recording(&json).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].transport, "virtual");
    assert_eq!(sessions[0].setting(30), Some(1000));
    for mode in [ReplayMode::Exact, ReplayMode::Responder] {
        let verdict = replay(
            &sessions[0],
            default_profile(&sessions[0]),
            mode,
            Duration::from_millis(700),
        )
        .unwrap();
        assert_eq!(
            verdict.state.as_deref(),
            Some(recorded_state.as_str()),
            "{verdict:?}"
        );
        assert_eq!(verdict.final_state, recorded_state, "{verdict:?}");
        assert_eq!(verdict.log.divergence, None, "{verdict:?}");
        assert!(verdict.log.unrecorded.is_empty(), "{verdict:?}");
        assert!(verdict.has_coordinates, "{verdict:?}");
        assert!(verdict.firmware.is_some(), "{verdict:?}");
        if mode == ReplayMode::Exact {
            assert!(verdict.log.matched_tx_bytes > 0, "{verdict:?}");
            assert_eq!(verdict.log.beyond_recording, None, "{verdict:?}");
        }
    }
}

#[test]
fn altered_expected_byte_is_reported_as_a_divergence_at_its_offset_without_a_fake_state() {
    let (json, _) = record_virtual_session();
    let mut recorded = parse_recording(&json).unwrap().remove(0);
    let writes: Vec<usize> = recorded
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| event.kind == WireEvent::Tx)
        .map(|(index, _)| index)
        .collect();
    let offset: usize = recorded.events[writes[0]].bytes.len();
    recorded.events[writes[1]].bytes[0] ^= 0x01;
    let verdict = replay(
        &recorded,
        default_profile(&recorded),
        ReplayMode::Exact,
        Duration::from_millis(200),
    )
    .unwrap();
    let divergence = verdict.log.divergence.clone().expect("divergence");
    assert_eq!(divergence.tx_offset, offset, "{verdict:?}");
    assert_ne!(divergence.expected, divergence.actual);
    assert_eq!(verdict.log.matched_tx_bytes, offset);
    assert_eq!(verdict.state, None, "{verdict:?}");
    assert!(
        matches!(verdict.final_state.as_str(), "Connecting" | "Observing"),
        "{verdict:?}"
    );
}

#[test]
fn quality883_delayed_status_requires_every_byte_in_both_replay_modes() {
    // The first write opens the virtual link and anchors both schedulers at
    // the same instant. Ask each for due bytes directly, with no wall-time wait.
    fn due(transport: &mut ReplayTransport, elapsed_ms: u64) -> Option<Vec<u8>> {
        let start = transport.opened.unwrap();
        let now = start + Duration::from_millis(elapsed_ms);
        match &mut transport.mode {
            Mode::Exact(exact) => exact.take_due(start, now).map(|action| {
                let Action::Rx(bytes) = action else {
                    panic!("expected status data")
                };
                bytes
            }),
            Mode::Responder(responder) => responder.take_due(start, now),
            Mode::Silent => panic!("unexpected divergence"),
        }
    }
    let status = b"<Idle|MPos:0,0,0>\r\n";
    for mode in [ReplayMode::Exact, ReplayMode::Responder] {
        for delay in [2499, 2501] {
            let trace = session(vec![
                event(10, WireEvent::Tx, b"?"),
                event(10 + delay, WireEvent::Rx, status),
            ]);
            let (mut link, log) = ReplayTransport::new(&trace, mode).unwrap();
            assert_eq!(link.write(b"?"), Ok(1));
            assert!(!log.lock().unwrap().exact_fallback);
            assert!(link.mode.pending_input());
            assert!(!log.lock().unwrap().complete());
            assert!(due(&mut link, delay - 1).is_none());
            let bytes = due(&mut link, delay).unwrap();
            assert_eq!(bytes, status);
            assert!(!link.mode.pending_input());
            // Hand the scheduled fragment to the regular read path.
            link.pending.extend(bytes);
            let mut first = [0u8; 1];
            assert_eq!(link.read(&mut first), Ok(TransportPoll::Read(1)));
            assert_eq!(first[0], status[0]);
            assert!(!log.lock().unwrap().complete());
            let mut rest = [0u8; 64];
            assert_eq!(
                link.read(&mut rest),
                Ok(TransportPoll::Read(status.len() - 1))
            );
            assert_eq!(&rest[..status.len() - 1], &status[1..]);
            assert!(log.lock().unwrap().complete());
        }
    }
}

#[test]
fn quality883_unrecorded_query_cannot_complete_a_pending_status_trace() {
    let trace = session(vec![
        event(10, WireEvent::Tx, b"?"),
        event(2511, WireEvent::Rx, b"<Idle|MPos:0,0,0>\r\n"),
    ]);
    for mode in [ReplayMode::Exact, ReplayMode::Responder] {
        let (mut link, log) = ReplayTransport::new(&trace, mode).unwrap();
        assert_eq!(link.write(b"$I\n"), Ok(3));
        assert_eq!(read_now(&mut link), Ok(TransportPoll::NoData));
        let log = log.lock().unwrap();
        assert!(!log.complete());
        match mode {
            ReplayMode::Exact => assert_eq!(log.divergence.as_ref().unwrap().tx_offset, 0),
            ReplayMode::Responder => assert_eq!(log.unrecorded, ["$I"]),
        }
    }
}

#[test]
fn exact_reply_keeps_its_recorded_delay_and_fragments() {
    let status = b"<Idle|MPos:0.000,0.000,0.000|FS:0,0>\r\n";
    let recorded = session(vec![
        event(10, WireEvent::Tx, b"?"),
        event(130, WireEvent::Rx, &status[..5]),
        event(131, WireEvent::Rx, &status[5..]),
    ]);
    let (mut transport, log) = ReplayTransport::new(&recorded, ReplayMode::Exact).unwrap();
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    let written = Instant::now();
    assert_eq!(transport.write(b"?"), Ok(1));
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    let mut buffer = [0_u8; 512];
    let first = loop {
        match transport.read(&mut buffer).unwrap() {
            TransportPoll::Read(count) => break count,
            _ => thread::sleep(Duration::from_millis(1)),
        }
    };
    assert!(written.elapsed() >= Duration::from_millis(120));
    assert_eq!(first, 5);
    read_until(&mut transport, &status[5..]);
    let log = log.lock().unwrap();
    assert_eq!((log.expected_tx_bytes, log.matched_tx_bytes), (1, 1));
}

#[test]
fn exact_replay_reports_writes_after_the_recording_and_stays_silent() {
    let recorded = session(vec![
        event(1, WireEvent::Tx, b"?"),
        event(2, WireEvent::Rx, b"<Idle>\r\n"),
    ]);
    let (mut transport, log) = ReplayTransport::new(&recorded, ReplayMode::Exact).unwrap();
    assert_eq!(transport.write(b"?$G\n"), Ok(4));
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    thread::sleep(Duration::from_millis(5));
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    let log = log.lock().unwrap();
    assert_eq!(log.beyond_recording.as_deref(), Some("$G\\n"));
    assert_eq!(log.divergence, None);
    assert_eq!(log.matched_tx_bytes, 1);
}

#[test]
fn recorded_disconnect_and_io_failures_are_reproduced_in_order() {
    let recorded = session(vec![
        event(1, WireEvent::Rx, b"Grbl 1.1h ['$' for help]\r\n"),
        event(2, WireEvent::ReadFailed, b""),
        event(3, WireEvent::WriteFailed, b""),
        event(4, WireEvent::Rx, b"ok\r\n"),
        event(5, WireEvent::Disconnected, b""),
    ]);
    let (transport, _) = ReplayTransport::new(&recorded, ReplayMode::Exact).unwrap();
    let mut transport = transport.with_max_read(7);
    let started = Instant::now();
    let mut banner = Vec::new();
    let mut buffer = [0_u8; 512];
    let failure = loop {
        assert!(started.elapsed() < Duration::from_secs(5));
        match transport.read(&mut buffer) {
            Ok(TransportPoll::Read(count)) => {
                assert!(count <= 7);
                banner.extend_from_slice(&buffer[..count]);
            }
            Ok(_) => thread::sleep(Duration::from_millis(1)),
            Err(failure) => break failure,
        }
    };
    assert_eq!(banner, b"Grbl 1.1h ['$' for help]\r\n");
    assert_eq!(failure, "Replayed read failure");
    thread::sleep(Duration::from_millis(5));
    // The later reply stays behind the recorded write failure.
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    assert_eq!(
        transport.write(b"?"),
        Err("Replayed write failure".to_string())
    );
    read_until(&mut transport, b"ok\r\n");
    thread::sleep(Duration::from_millis(5));
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::Disconnected));
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::Disconnected));
    assert!(transport.write(b"?").is_err());
}

#[test]
fn ctrl824_partial_reads_truncation_and_driver_events_invalidate_a_replay() {
    for mode in [ReplayMode::Exact, ReplayMode::Responder] {
        let trace = session(vec![
            event(0, WireEvent::Tx, b"$I\n"),
            event(0, WireEvent::Rx, b"ok\n"),
        ]);
        let (transport, log) = ReplayTransport::new(&trace, mode).unwrap();
        let mut transport = transport.with_max_read(1);
        transport.write(b"$I\n").unwrap();
        read_until(&mut transport, b"o");
        assert!(!log.lock().unwrap().complete());
        read_until(&mut transport, b"k\n");
        assert!(log.lock().unwrap().complete());
        for interrupted in [
            event(0, WireEvent::Rx, b"ALA"),
            event(0, WireEvent::Tx, b"$"),
            event(0, WireEvent::DriverStalled, b""),
            event(0, WireEvent::InvalidReadCount, b""),
        ] {
            let input = session(vec![interrupted]);
            let (mut link, log) = ReplayTransport::new(&input, mode).unwrap();
            let _ = read_now(&mut link);
            assert!(!log.lock().unwrap().complete());
        }
    }
}

#[test]
fn ctrl824_an_unattributed_alarm_cannot_vanish_when_reconstructing_replies() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/firmware/grbl-1.1h.json"
    ))
    .unwrap();
    for late in [false, true] {
        let mut events = Vec::new();
        for stage in fixture["stages"].as_array().unwrap() {
            let query = stage["query"].as_str().unwrap();
            if !query.is_empty() {
                events.push(event(0, WireEvent::Tx, query.as_bytes()));
            }
            let mut answer = stage["reply"].as_str().unwrap().as_bytes().to_vec();
            if query == "?" && !late {
                answer.extend_from_slice(b"ALARM:1\r\n");
            }
            events.push(event(0, WireEvent::Rx, &answer));
        }
        if late {
            events.push(event(75, WireEvent::Rx, b"ALA"));
            events.push(event(80, WireEvent::Rx, b"RM:1\r\n"));
        }
        let input = session(events);
        for mode in [ReplayMode::Exact, ReplayMode::Responder] {
            if late {
                let mut delayed = input.clone();
                delayed.events.last_mut().unwrap().elapsed_ms = 3000;
                let v = replay(
                    &delayed,
                    default_profile(&delayed),
                    mode,
                    Duration::from_millis(5),
                )
                .unwrap();
                let ready = Expectation {
                    session: input.id,
                    mode,
                    state: "Ready".into(),
                    final_state: None,
                };
                assert_eq!(v.final_state, "Ready", "{v:?}");
                assert!(!ready.matches(&v), "unread alarm: {v:?}");
            }
            let v = replay(
                &input,
                default_profile(&input),
                mode,
                Duration::from_millis(220),
            )
            .unwrap();
            assert_eq!(v.final_state, if late { "Alarm" } else { "Error" }, "{v:?}");
            assert!(v.message.contains("ALARM:1"), "{v:?}");
            assert!(!v.has_coordinates, "{v:?}");
            assert_eq!(v.log.written_bytes, b"$I\n$$\n$G\n$#\n?".len());
            assert!(v.log.divergence.is_none() && v.log.beyond_recording.is_none());
            assert_eq!(v.log.exact_fallback, mode == ReplayMode::Responder);
            assert_eq!(
                v.log.unattributed_lines,
                usize::from(mode == ReplayMode::Responder)
            );
            let expected = Expectation {
                session: input.id,
                mode,
                state: v.state.clone().unwrap(),
                final_state: None,
            };
            assert_eq!(expected.matches(&v), !late);
            assert!(Expectation {
                final_state: Some(v.final_state.clone()),
                ..expected
            }
            .matches(&v));
        }
    }
}

#[test]
fn responder_attributes_replies_by_protocol_and_never_answers_unrecorded_commands() {
    let idle = b"<Idle|MPos:0,0,0>\r\n";
    let offset = b"<Idle|MPos:0,0,0|WCO:0,0,0>\r\n";
    let recorded = session(vec![
        // Sent while the controller boots: lost, as the banner shows.
        event(20, WireEvent::Tx, b"$I\n"),
        event(60, WireEvent::Rx, b"\r\nGrbl 1.1f ['$' for help]\r\n"),
        event(70, WireEvent::Tx, b"$I\n"),
        event(72, WireEvent::Tx, b"?"),
        // The status report overtakes the build reply and is split across reads.
        event(74, WireEvent::Rx, &idle[..9]),
        event(75, WireEvent::Rx, &idle[9..]),
        event(80, WireEvent::Rx, b"[VER:1.1f.20220810:]\r\nok\r\n"),
        event(90, WireEvent::Tx, b"?"),
        event(92, WireEvent::Rx, offset),
        // First motion command: everything from here is outside the read-only part.
        event(100, WireEvent::Tx, b"$H\n"),
        event(900, WireEvent::Rx, b"ok\r\n"),
        event(910, WireEvent::Tx, b"?"),
        event(912, WireEvent::Rx, b"<Run|MPos:5,5,0>\r\n"),
    ]);
    let (mut transport, log) = ReplayTransport::new(&recorded, ReplayMode::Responder).unwrap();
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    assert_eq!(transport.write(b"$I\n"), Ok(3));
    let booted = read_until(&mut transport, b"\r\nGrbl 1.1f ['$' for help]\r\n");
    assert!(booted >= Duration::from_millis(55), "{booted:?}");
    assert_eq!(log.lock().unwrap().lost_before_boot, 1);

    assert_eq!(transport.write(b"$I\n"), Ok(3));
    read_until(&mut transport, b"[VER:1.1f.20220810:]\r\nok\r\n");
    // Status replies cycle through the recorded idle reports only.
    for expected in [idle.as_slice(), offset, idle, offset] {
        assert_eq!(transport.write(b"?"), Ok(1));
        read_until(&mut transport, expected);
    }
    // A repeated query keeps its last recorded reply.
    assert_eq!(transport.write(b"$I\n"), Ok(3));
    read_until(&mut transport, b"[VER:1.1f.20220810:]\r\nok\r\n");

    assert_eq!(transport.write(b"$H\n$J=G91X1F100\n\x18"), Ok(17));
    thread::sleep(Duration::from_millis(10));
    assert_eq!(read_now(&mut transport), Ok(TransportPoll::NoData));
    let log = log.lock().unwrap();
    assert_eq!(log.unrecorded, ["$H", "$J=G91X1F100", "\\x18"]);
    assert_eq!(log.unattributed_lines, 0);
    assert_eq!(log.divergence, None);
}

#[test]
fn unsupported_schema_invalid_hex_and_truncated_sessions_are_distinct_errors() {
    assert_eq!(
        parse_recording(r#"{"schema":2,"records":[{"future":true}]}"#),
        Err(RecordingError::UnsupportedSchema(2))
    );
    assert!(matches!(parse_recording("{"), Err(RecordingError::Json(_))));
    let record = |hex: &str| {
        format!(
            r#"{{"schema":1,"captured_bytes":0,"evicted_bytes":0,"evicted_records":0,"records":[
            {{"session":4,"transport":"serial","started_unix_ms":1,"elapsed_ms":0,"event":"opening","bytes_hex":""}},
            {{"session":4,"transport":"serial","started_unix_ms":1,"elapsed_ms":7,"event":"tx","bytes_hex":"{hex}"}}]}}"#
        )
    };
    for hex in ["3", "3g", "+3"] {
        assert_eq!(
            parse_recording(&record(hex)),
            Err(RecordingError::InvalidHex { record: 1 }),
            "{hex}"
        );
    }
    let never_opened = parse_recording(&record("3f")).unwrap().remove(0);
    assert_eq!(never_opened.id, 4);
    assert_eq!(never_opened.events[1], event(7, WireEvent::Tx, b"?"));
    assert!(matches!(
        ReplayTransport::new(&never_opened, ReplayMode::Exact),
        Err(ReplayError::NotOpened)
    ));
    let mut truncated = session(vec![event(5, WireEvent::Tx, b"?")]);
    truncated.events.remove(0);
    for mode in [ReplayMode::Exact, ReplayMode::Responder] {
        assert!(matches!(
            ReplayTransport::new(&truncated, mode),
            Err(ReplayError::Truncated)
        ));
    }
    assert!(matches!(
        replay(
            &truncated,
            default_profile(&truncated),
            ReplayMode::Exact,
            Duration::ZERO
        ),
        Err(ReplayError::Truncated)
    ));
}

#[test]
fn report_zip_and_bare_json_yield_the_same_sessions() {
    let (json, _) = record_virtual_session();
    let directory = tempfile::tempdir().unwrap();
    let bare = directory.path().join("machine-communication.json");
    std::fs::write(&bare, &json).unwrap();
    let report = directory.path().join("report.ZIP");
    let mut archive = zip::ZipWriter::new(std::fs::File::create(&report).unwrap());
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    archive.start_file("report.json", options).unwrap();
    archive.write_all(b"{}").unwrap();
    archive.start_file(REPORT_ENTRY, options).unwrap();
    archive.write_all(json.as_bytes()).unwrap();
    archive.finish().unwrap();
    let sessions = load_recording(&bare).unwrap();
    assert!(!sessions.is_empty());
    assert_eq!(load_recording(&report).unwrap(), sessions);
    let empty = directory.path().join("without-journal.zip");
    let mut archive = zip::ZipWriter::new(std::fs::File::create(&empty).unwrap());
    archive.start_file("report.json", options).unwrap();
    archive.finish().unwrap();
    assert!(matches!(
        load_recording(&empty),
        Err(RecordingError::Unreadable(_))
    ));
    assert!(matches!(
        load_recording(&directory.path().join("missing.json")),
        Err(RecordingError::Unreadable(_))
    ));
}

#[derive(Deserialize)]
struct Sidecar {
    profile: Option<MachineProfile>,
    #[serde(default)]
    expect: Vec<Expectation>,
}

#[derive(Deserialize)]
struct Expectation {
    session: u64,
    mode: ReplayMode,
    state: String,
    final_state: Option<String>,
}

impl Expectation {
    fn matches(&self, verdict: &Verdict) -> bool {
        self.session == verdict.session
            && self.mode == verdict.mode
            && verdict.state.as_deref() == Some(&self.state)
            && verdict.final_state == self.final_state.as_ref().unwrap_or(&self.state).as_str()
            && verdict.log.complete()
    }
}

/// Replays every local feedback report in `SPARKLINE_WIRE_REPLAY_DIR` and writes one
/// `<name>.verdict.json` next to it. An optional `<name>.replay.json` supplies the
/// profile and the expected settled states.
#[test]
#[ignore = "local feedback reports required; no hardware"]
fn local_reports() {
    let directory =
        std::env::var_os("SPARKLINE_WIRE_REPLAY_DIR").expect("SPARKLINE_WIRE_REPLAY_DIR required");
    let directory = Path::new(&directory);
    let mut reports: Vec<_> = std::fs::read_dir(directory)
        .expect("replay directory is readable")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let derived = name.ends_with(".verdict.json") || name.ends_with(".replay.json");
            !derived && (name.ends_with(".zip") || name.ends_with(".json"))
        })
        .collect();
    reports.sort();
    assert!(
        !reports.is_empty(),
        "no .zip or .json report in {directory:?}"
    );
    let mut failures = Vec::new();
    for report in reports {
        let name = report.file_name().unwrap().to_string_lossy().into_owned();
        // Report names may contain dots, so derived names are built from the stem text.
        let stem = report.file_stem().unwrap().to_string_lossy().into_owned();
        let sidecar: Option<Sidecar> =
            match std::fs::read_to_string(directory.join(format!("{stem}.replay.json"))) {
                Ok(text) => Some(serde_json::from_str(&text).expect("valid .replay.json")),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("cannot read expectations for {stem}: {error}"),
            };
        let mut results = Vec::new();
        match load_recording(&report) {
            Err(error) => {
                println!("{name}: {error:?}");
                failures.push(format!("{name}: {error:?}"));
                results.push(serde_json::json!({"error": format!("{error:?}")}));
            }
            Ok(sessions) => {
                if sessions.is_empty() {
                    failures.push(format!("{name}: empty recording"));
                }
                for expected in sidecar.iter().flat_map(|s| &s.expect) {
                    if !sessions
                        .iter()
                        .any(|session| session.id == expected.session)
                    {
                        failures.push(format!("{name}: missing session {}", expected.session));
                    }
                }
                for session in &sessions {
                    for mode in [ReplayMode::Exact, ReplayMode::Responder] {
                        let profile = sidecar
                            .as_ref()
                            .and_then(|sidecar| sidecar.profile.clone())
                            .unwrap_or_else(|| default_profile(session));
                        match replay(session, profile, mode, Duration::from_millis(2500)) {
                            Err(error) => {
                                println!("{name} session {} {mode:?}: {error:?}", session.id);
                                if sidecar
                                    .iter()
                                    .flat_map(|s| &s.expect)
                                    .any(|e| e.session == session.id && e.mode == mode)
                                {
                                    failures.push(format!(
                                        "{name} session {} {mode:?}: {error:?}",
                                        session.id
                                    ));
                                }
                                results.push(serde_json::json!({
                                    "session": session.id,
                                    "mode": mode,
                                    "skipped": format!("{error:?}"),
                                }));
                            }
                            Ok(verdict) => {
                                println!(
                                    "{name} session {} {mode:?}: state {:?}, final {}, tx {}/{}, divergence {:?}, beyond {:?}, unrecorded {:?}; {}",
                                    session.id,
                                    verdict.state,
                                    verdict.final_state,
                                    verdict.log.matched_tx_bytes,
                                    verdict.log.expected_tx_bytes,
                                    verdict.log.divergence,
                                    verdict.log.beyond_recording,
                                    verdict.log.unrecorded,
                                    verdict.message,
                                );
                                for expected in
                                    sidecar
                                        .iter()
                                        .flat_map(|s| &s.expect)
                                        .filter(|expectation| {
                                            expectation.session == session.id
                                                && expectation.mode == mode
                                        })
                                {
                                    if !expected.matches(&verdict) {
                                        failures.push(format!(
                                            "{name} session {} {mode:?}: expected {} -> {}, got {:?} -> {} ({:?})",
                                            session.id, expected.state, expected.final_state.as_ref().unwrap_or(&expected.state), verdict.state, verdict.final_state, verdict.log
                                        ));
                                    }
                                }
                                results.push(serde_json::to_value(&verdict).unwrap());
                            }
                        }
                    }
                }
            }
        }
        let output = serde_json::json!({
            "source": name,
            "revision": include_str!("../../../BUILD_REVISION").trim(),
            "results": results,
        });
        std::fs::write(
            directory.join(format!("{stem}.verdict.json")),
            serde_json::to_vec_pretty(&output).unwrap(),
        )
        .expect("verdict is writable");
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
