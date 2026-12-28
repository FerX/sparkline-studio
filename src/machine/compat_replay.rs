//! Developer-only replay. No transport, filesystem extraction or machine commands.
use super::*;
use crate::{
    diagnostics::{connection::Draft, report::write_connection},
    machine::ConnectionCapture,
};
use std::{path::Path, sync::atomic::AtomicBool};

fn archive(dir: &Path, f: &Fixture) -> std::path::PathBuf {
    let c = ConnectionCapture::new();
    for stage in &f.stages {
        for b in stage.query.as_bytes().chunks(1) {
            c.fixture("tx", b);
        }
        for b in stage.reply.as_bytes().chunks(3) {
            c.fixture("rx", b);
        }
    }
    let mut draft = Draft::new(&profile("auto"), c.snapshot(), "partial", Some("$I"), None);
    draft.attach(c.technical());
    let path = dir.join("test.zip");
    write_connection(&draft.json(), &path, &AtomicBool::new(false)).unwrap();
    path
}

#[test]
fn compat830_exported_zip_replays_real_parser_and_rejects_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture("1.1h");
    f.stages[1].reply.insert_str(0,"[V4.00(8M.H35.20230512)]\r\n[MSG:Mode=AP:SSDI=myhome:IP=1.2.3.4:MAC=12-34-56-78-90-AB]\r\n");
    let file = archive(dir.path(), &f);
    assert_eq!(replay_zip(&file).unwrap(), "parsed:partial");
    f.stages[1].query = "$H\n".into();
    assert!(replay_zip(&archive(dir.path(), &f)).is_err());
    f.stages[1].query = "$I\n".into();
    f.stages[1].reply = "ALARM:2\r\n".into();
    f.stages.truncate(2);
    assert!(replay_zip(&archive(dir.path(), &f))
        .unwrap()
        .starts_with("rejected:Build"));
    f.stages[1].reply = "x".repeat(65537);
    assert!(replay_zip(&archive(dir.path(), &f)).is_err());
    write_connection("{}", &file, &AtomicBool::new(false)).unwrap();
    assert!(replay_zip(&file).is_err());
    std::fs::write(&file, b"broken").unwrap();
    assert!(replay_zip(&file).is_err());
}

#[derive(Deserialize)]
struct Report {
    diagnostics: Diagnostic,
}
#[derive(Deserialize)]
struct Diagnostic {
    schema: u8,
    expected: String,
    trace: Trace,
}
#[derive(Deserialize)]
struct Trace {
    dropped: u64,
    blocks: Vec<(u64, String, String)>,
}

fn replay_zip(path: &Path) -> Result<String, String> {
    use std::io::Read;
    const LIMIT: u64 = 2 * 1024 * 1024;
    let input = std::fs::File::open(path).map_err(|_| "cannot open report")?;
    let metadata = input.metadata().map_err(|_| "missing metadata")?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err("invalid file".into());
    }
    let mut zip = zip::ZipArchive::new(input).map_err(|_| "invalid archive")?;
    if zip.len() != 1 {
        return Err("expected one report".into());
    }
    let entry = zip.by_index(0).map_err(|_| "invalid member")?;
    if entry.name().map_err(|_| "invalid name")? != "connection-report.json"
        || entry.compression() != zip::CompressionMethod::Stored
        || entry.size() > LIMIT
    {
        return Err("unexpected member".into());
    }
    let mut data = Vec::new();
    entry
        .take(LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| "unreadable report")?;
    if data.len() as u64 > LIMIT {
        return Err("oversized report".into());
    }
    let report: Report =
        serde_json::from_slice(&data).map_err(|_| "expected a technical report, schema 2")?;
    let Diagnostic {
        schema,
        expected,
        trace,
    } = report.diagnostics;
    if schema != 2
        || trace.dropped != 0
        || !(1..=4096).contains(&trace.blocks.len())
        || matches!(
            FirmwareExpectation::from_key(&expected),
            FirmwareExpectation::Unknown(_)
        )
    {
        return Err("unsupported or truncated trace".into());
    }
    let mut p = profile("auto");
    p.version_prefix = expected;
    let mut session = ObservationSession::for_profile(&p);
    session.enable_initial_retry();
    let mut elapsed = 0;
    let mut total = 0;
    let mut rx = 0;
    let mut rejected = None;
    for (index, (ms, dir, hex)) in trace.blocks.iter().enumerate() {
        total += hex.len();
        if *ms < elapsed
            || *ms > 600_000
            || total > 2 * 65536
            || hex.is_empty()
            || hex.len() % 2 != 0
            || !hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(format!("invalid block {index}"));
        }
        let bytes = hex
            .as_bytes()
            .chunks_exact(2)
            .map(|p| {
                u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).map_err(|_| "invalid hex")
            })
            .collect::<Result<Vec<_>, _>>()?;
        elapsed = *ms;
        if dir != "tx" && dir != "rx" {
            return Err("invalid direction".into());
        }
        if rejected.is_some() {
            continue;
        }
        if elapsed >= 500 {
            session.probe_running_controller();
        }
        session.startup_tick(elapsed);
        session.work_offset_tick(elapsed);
        session.startup_homing_tick(elapsed);
        session.offset_retry_tick(elapsed);
        if dir == "tx" {
            if !session.next_write().is_some_and(|q| q.starts_with(&bytes)) {
                return Err(format!(
                    "command divergence at block {index}, phase {:?}",
                    session.current_kind()
                ));
            }
            session.written(bytes.len())?;
        } else {
            let phase = session.current_kind();
            session.feed(&bytes);
            rx += bytes.len();
            if session.failure().is_some() {
                rejected = Some(format!(
                    "rejected:{phase:?} block={index} rx_end={rx} elapsed_ms={elapsed}"
                ));
            }
        }
    }
    if let Some(reason) = rejected {
        return Ok(reason);
    }
    if !session.is_complete() {
        return Ok(format!(
            "incomplete:{:?} rx_end={rx}",
            session.current_kind()
        ));
    }
    let observation = session
        .finish(1, elapsed)
        .map_err(|_| "invalid final observation")?;
    Ok(if observation.detected_firmware().is_none() {
        "parsed:unknown"
    } else if observation.build.vendor_notice.is_some() {
        "parsed:partial"
    } else {
        "parsed:recognized"
    }
    .into())
}

#[test]
fn quality883_independent_stored_trace_requires_every_block() {
    use std::{fmt::Write as _, io::Write as _};
    let mut blocks = Vec::new();
    for stage in fixture("1.1h").stages {
        for (dir, data, width) in [("tx", stage.query, 1), ("rx", stage.reply, 3)] {
            for part in data.as_bytes().chunks(width) {
                let mut hex = String::new();
                for byte in part {
                    write!(hex, "{byte:02x}").unwrap();
                }
                blocks.push((blocks.len(), dir, hex));
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    for dropped in [0, 1] {
        let json = serde_json::json!({"diagnostics": {
            "schema": 2, "expected": "auto",
            "trace": {"dropped": dropped, "blocks": blocks}
        }});
        let file = dir.path().join(format!("stored-{dropped}.zip"));
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        archive
            .start_file("connection-report.json", options)
            .unwrap();
        archive
            .write_all(&serde_json::to_vec(&json).unwrap())
            .unwrap();
        archive.finish().unwrap();
        if dropped == 0 {
            assert_eq!(replay_zip(&file).unwrap(), "parsed:recognized");
        } else {
            assert_eq!(
                replay_zip(&file).unwrap_err(),
                "unsupported or truncated trace"
            );
        }
    }
}

#[test]
#[ignore = "Set SPARKLINE_REPLAY_ZIP to a reviewed local connection report"]
fn compat830_local_report() {
    let path = std::env::var_os("SPARKLINE_REPLAY_ZIP").expect("missing local ZIP path");
    println!("{}", replay_zip(Path::new(&path)).expect("replay failed"));
}

#[test]
fn compat830_preserves_identity_across_all_five_dialects() {
    let dir = tempfile::tempdir().unwrap();
    for firmware in ["1.1f", "1.1h", "grblhal", "fluidnc", "falcon"] {
        let mut f = reference_fixture(firmware, false);
        if firmware == "falcon" {
            f.stages.insert(
                2,
                Stage {
                    query: "?".into(),
                    reply: "<Idle|MPos:0,0,0>\r\n".into(),
                },
            );
        }
        let file = archive(dir.path(), &f);
        assert_eq!(
            replay_zip(&file).unwrap(),
            "parsed:recognized",
            "{firmware}"
        );
    }
}
