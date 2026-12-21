use super::report::{write_report, Report};
use super::*;
use std::io::Read;

fn report(root: &Path) -> Report {
    Report {
        description: "Steps: draw a rectangle, then round a corner.".into(),
        metadata: serde_json::json!({"schema":1,"build":crate::BUILD_REVISION.trim()}),
        capture: Capture {
            root: root.into(),
            current: vec![],
            dropped: 0,
            io_failed: false,
        },
        project: None,
        conversation: None,
        screenshot: None,
        connection: None,
        machine_communication: None,
    }
}
fn unzip(path: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            let name = file.name().unwrap().into_owned();
            let mut bytes = vec![];
            file.read_to_end(&mut bytes).unwrap();
            (name, bytes)
        })
        .collect()
}
#[test]
fn disabled_debug_has_no_disk_side_effect_and_legacy_preferences_stay_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("absent");
    let recorder = Recorder::new(root.clone(), false);
    recorder.record(EventKind::Menu {
        action: crate::native_menu::Action::New,
    });
    assert!(recorder.capture().current.is_empty());
    assert!(!root.exists());
    let mut prefs: crate::preferences::Preferences =
        serde_json::from_str("{\"schema_version\":1}").unwrap();
    assert!(!prefs.debug_mode);
    prefs.debug_mode = true;
    assert!(
        serde_json::from_str::<crate::preferences::Preferences>(
            &serde_json::to_string(&prefs).unwrap()
        )
        .unwrap()
        .debug_mode
    );
}

#[test]
fn artwork_drop_event_contains_only_a_count_and_an_outcome() {
    assert_eq!(
        serde_json::to_value(EventKind::ArtworkDrop {
            files: 4,
            outcome: ArtworkDropOutcome::ReviewOpen,
        })
        .unwrap(),
        serde_json::json!({"kind": "artwork_drop", "files": 4, "outcome": "review_open"})
    );
}

#[test]
fn disabling_stops_collection_and_reenabling_reuses_one_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = Recorder::new(dir.path().join("debug"), true);
    recorder.record(EventKind::Document {
        revision: 41,
        objects: 3,
        pages: 2,
        jobs: 1,
    });
    let id = recorder.capture().current[0].session;
    recorder.set_enabled(false);
    let count = recorder.capture().current.len();
    recorder.record(EventKind::Document {
        revision: 99,
        objects: 0,
        pages: 0,
        jobs: 0,
    });
    assert_eq!(recorder.capture().current.len(), count);
    recorder.set_enabled(true);
    assert!(recorder.capture().current.iter().all(|e| e.session == id));
    assert!(!recorder
        .capture()
        .current
        .iter()
        .any(|e| matches!(e.event, EventKind::Document { revision: 99, .. })));
}
#[test]
fn journal_rotation_is_bounded_and_preserves_newest_records() {
    let dir = tempfile::tempdir().unwrap();
    for revision in 0..7000 {
        append(
            dir.path(),
            &event(
                1,
                EventKind::Document {
                    revision,
                    objects: 4,
                    pages: 1,
                    jobs: 1,
                },
            ),
        )
        .unwrap();
    }
    let capture = report(dir.path()).capture;
    for index in 0..3 {
        assert!(
            fs::metadata(dir.path().join(format!("events-{index}.jsonl")))
                .unwrap()
                .len()
                <= LOG_BYTES
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    let (events, rejected) = read_events(&capture);
    assert_eq!(rejected, 0);
    assert!(matches!(
        events.last().unwrap().event,
        EventKind::Document { revision: 6999, .. }
    ));
    assert!(!events
        .iter()
        .any(|e| matches!(e.event, EventKind::Document { revision: 0, .. })));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dir.path().join("events-0.jsonl"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
#[test]
fn untrusted_log_fields_unknown_keys_and_paths_never_enter_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let valid = serde_json::to_value(event(
        2,
        EventKind::Menu {
            action: crate::native_menu::Action::New,
        },
    ))
    .unwrap();
    let mut injected = valid.clone();
    injected["secret"] = "sk-sensitive-value".into();
    let unknown_key = serde_json::to_value(event(
        2,
        EventKind::Failure {
            key: "sk-sensitive-value".into(),
        },
    ))
    .unwrap();
    let path = serde_json::to_value(event(
        2,
        EventKind::Panic {
            source_file: "/Users/private/code.rs".into(),
            line: 1,
        },
    ))
    .unwrap();
    fs::write(
        dir.path().join("events-0.jsonl"),
        format!("{valid}\n{injected}\n{unknown_key}\n{path}\n"),
    )
    .unwrap();
    fs::write(
        dir.path().join("preferences.json"),
        "NEVER INCLUDE SETTINGS",
    )
    .unwrap();
    let target = dir.path().join("report.zip");
    write_report(report(dir.path()), &target, &AtomicBool::new(false)).unwrap();
    let files = unzip(&target);
    assert_eq!(files.len(), 4);
    let events: Vec<Event> = serde_json::from_slice(&files["events.json"]).unwrap();
    assert_eq!(events.len(), 1);
    let metadata: serde_json::Value = serde_json::from_slice(&files["report.json"]).unwrap();
    assert_eq!(metadata["journal"]["rejected_log_records"], 3);
    assert!(!files
        .values()
        .any(|bytes| String::from_utf8_lossy(bytes).contains("sk-sensitive-value")));
}
#[test]
fn oversized_and_symlinked_log_files_are_not_copied() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("events-0.jsonl"),
        vec![b'x'; LOG_BYTES as usize + 1],
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("events-0.jsonl", dir.path().join("events-1.jsonl")).unwrap();
    let (events, rejected) = read_events(&report(dir.path()).capture);
    assert!(events.is_empty());
    assert!(rejected >= 1);
}
#[test]
fn cancelled_or_invalid_export_preserves_existing_target_and_leaves_no_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("existing.zip");
    fs::write(&target, b"original").unwrap();
    assert!(write_report(report(dir.path()), &target, &AtomicBool::new(true)).is_err());
    let mut oversized = report(dir.path());
    oversized.description = "x".repeat(16 * 1024 + 1);
    assert!(write_report(oversized, &target, &AtomicBool::new(false)).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
#[test]
fn optional_project_chat_and_screenshot_roundtrip_only_when_selected() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.zip");
    let mut input = report(dir.path());
    let doc = crate::document::Document::demo();
    input.project = Some(doc.clone());
    input.conversation = Some(vec![crate::assistant::chat::ChatMessage {
        role: crate::assistant::chat::ChatRole::User,
        text: "Explicit private report text".into(),
    }]);
    input.screenshot = Some(Arc::new(eframe::egui::ColorImage::new(
        [2, 3],
        eframe::egui::Color32::RED,
    )));
    write_report(input, &target, &AtomicBool::new(false)).unwrap();
    let files = unzip(&target);
    assert_eq!(files.len(), 7);
    let project = dir.path().join("copy.spark");
    fs::write(&project, &files["project.spark"]).unwrap();
    assert_eq!(
        crate::project_storage::load(&project, &AtomicBool::new(false))
            .unwrap()
            .document,
        doc
    );
    let image = image::load_from_memory(&files["screenshot.png"]).unwrap();
    assert_eq!((image.width(), image.height()), (2, 3));
    assert!(String::from_utf8_lossy(&files["conversation.json"])
        .contains("Explicit private report text"));
}
#[test]
fn missing_destination_directory_fails_without_creating_output() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("missing/report.zip");
    assert!(write_report(report(dir.path()), &target, &AtomicBool::new(false)).is_err());
    assert!(!target.exists());
}

#[test]
fn connection_attachment_requires_explicit_frozen_snapshot_and_does_not_enter_events() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.zip");
    let mut selected = report(dir.path());
    let mut snapshot = crate::machine::ConnectionCapture::new().snapshot().unwrap();
    snapshot.outcome = "PRIVATE DEVICE MESSAGE".into();
    selected.connection = Some(snapshot.clone());
    write_report(selected, &target, &AtomicBool::new(false)).unwrap();
    let files = unzip(&target);
    assert_eq!(
        files["connection.json"],
        serde_json::to_vec_pretty(&snapshot).unwrap()
    );
    assert!(!String::from_utf8_lossy(&files["events.json"]).contains("PRIVATE DEVICE MESSAGE"));
    let metadata: serde_json::Value = serde_json::from_slice(&files["report.json"]).unwrap();
    assert_eq!(metadata["attachments"]["connection"], true);
    let mut summary_only = report(dir.path());
    summary_only.capture.current.push(event(
        1,
        EventKind::MachineDiagnostics {
            reason: MachineDiagnosticReason::NonFiniteOffset {
                offset: crate::machine::OffsetRecord::G92,
                axis: crate::machine::OffsetAxis::Y,
            },
        },
    ));
    write_report(summary_only, &target, &AtomicBool::new(false)).unwrap();
    let files = unzip(&target);
    let journal: serde_json::Value = serde_json::from_slice(&files["events.json"]).unwrap();
    assert_eq!(
        journal[0]["event"]["reason"],
        serde_json::json!({
            "kind": "non_finite_offset", "offset": "G92", "axis": "Y"
        })
    );
    assert!(!files.contains_key("connection.json"));
    assert!(!files
        .values()
        .any(|v| String::from_utf8_lossy(v).contains("PRIVATE DEVICE MESSAGE")));
}

#[test]
fn ai_failure_events_remain_typed_opt_in_and_exportable() {
    use crate::assistant::chat_failure::{FailureKind, HttpFailure};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("debug");
    let failure = HttpFailure::http(
        429,
        br#"{"error":{"code":"insufficient_quota","message":"sk-private prompt"}}"#,
    );
    let event = EventKind::AiHttpFailure {
        invocation: 7,
        failure,
    };
    let mut recorder = Recorder::new(root.clone(), false);
    recorder.record(event.clone());
    assert!(recorder.capture().current.is_empty());
    assert!(!root.exists());
    recorder.set_enabled(true);
    recorder.record(event);
    let capture = recorder.capture();
    let (events, rejected) = read_events(&capture);
    assert_eq!(rejected, 0);
    assert!(events.iter().any(|e| matches!(e.event, EventKind::AiHttpFailure { invocation: 7, failure } if failure.category == FailureKind::Quota && failure.status == Some(429))));
    let encoded = serde_json::to_string(&events).unwrap();
    assert!(!encoded.contains("private"));
    let mut malicious = serde_json::to_value(events.last().unwrap()).unwrap();
    malicious["event"]["failure"]["raw"] = serde_json::json!("sk-private");
    assert!(serde_json::from_value::<Event>(malicious).is_err());
}

#[test]
fn report826_general_archive_does_not_suggest_email_or_public_upload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private.zip");
    write_report(report(dir.path()), &path, &AtomicBool::new(false)).unwrap();
    let files = unzip(&path);
    let readme = String::from_utf8_lossy(&files["README.txt"]).to_lowercase();
    assert!(!readme.contains("email"));
    assert!(!readme.contains("github"));
}

#[test]
fn report826_only_reviewed_data_is_in_the_public_zip() {
    use super::connection::Draft;
    use crate::machine::{ConnectionCapture, MachineProfile};
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"PRIVATE","name":"Name PRIVATE","serial_port":"COM99PRIVATE","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let capture = ConnectionCapture::new();
    let data = b"[VER:1.1h.PRIVATE]\r\n[MSG:SSID=PRIVATE]\n$32=1\r\n$100=1234.99\n<Idle|MPos:123,456,0>\nFF F1 PRIVATE\nFF AL ? 0\nFF ER 12\r\nALARM:7\nerror:3 PRIVATE\nFF ER 42 PRIVATE\n";
    for (direction, bytes) in [
        ("tx", b"$$\n".as_slice()),
        ("rx", data.as_slice()),
        ("tx", b"G1 X123 PRIVATE\n"),
    ] {
        capture.fixture(direction, bytes);
    }
    let mut trace = capture.snapshot().unwrap();
    trace.outcome = "PRIVATE".into();
    let mut draft = Draft::new(&profile, Some(trace), "unrecognized", Some("$$"), None);
    draft.brand = "TOOCAA".into();
    draft.model = "NOVA".into();
    draft.notes = "USB".into();
    let preview = draft.json();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("connection.zip");
    report::write_connection(&preview, &target, &AtomicBool::new(false)).unwrap();
    let files = unzip(&target);
    assert_eq!(files.len(), 1);
    assert_eq!(files["connection-report.json"], preview.as_bytes());
    for bad in [
        "PRIVATE",
        "50524956415445",
        "FF ER 42",
        "error:3",
        "COM99",
        "MPos",
        "123,456",
        "1234.99",
        "G1 X",
        "SSID",
        "unix_ms",
        "bytes_hex",
    ] {
        assert!(!preview.contains(bad), "{bad} in {preview}");
    }
    for good in [
        "TOOCAA",
        "NOVA",
        "USB",
        "$$",
        "115200",
        "$32=1",
        "FF F1",
        "FF AL",
        "ALARM:7",
        "FF ER 12",
        "1.1h",
        "unrecognized",
    ] {
        assert!(preview.contains(good), "{good} absent from {preview}");
    }
    let original = fs::read(&target).unwrap();
    assert!(report::write_connection("cancelled", &target, &AtomicBool::new(true)).is_err());
    assert_eq!(fs::read(&target).unwrap(), original);
}

#[test]
fn report826_fragmentation_and_floods_preserve_only_bounded_facts() {
    use super::connection::Draft;
    use crate::machine::{ConnectionCapture, MachineProfile};
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"test","name":"demo","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let c = ConnectionCapture::new();
    c.fixture("rx", b"Gr");
    c.fixture("rx", b"bl 1.1h PRIVATE\r");
    c.fixture("rx", b"\n");
    c.fixture("rx", &b"PRIVATE\n".repeat(1000));
    c.fixture("rx", b"FF A");
    c.fixture("rx", b"L ? 0\r\n");
    let json = Draft::new(&profile, c.snapshot(), "ff_unknown", None, None).json();
    assert!(!json.contains("PRIVATE"));
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    let trace = &v["diagnostics"]["handshake"];
    let rows = trace["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 256);
    assert_eq!(trace["omitted_rows"], 746);
    assert_eq!(rows[0][2], "Grbl 1.1h");
    assert_eq!(rows[255][2], "FF AL");
}
