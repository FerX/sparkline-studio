//! Public issue attachment. Construct new, allowlisted facts instead of
//! attempting to remove every possible identifier from a device transcript.
use crate::machine::{
    ConnectionSnapshot, ControllerDialect, FirmwareExpectation, MachineProfile, ObservationKind,
};
use serde::Serialize;
pub(crate) mod submission;

#[derive(Default, Serialize)]
pub(crate) struct Draft {
    pub brand: String,
    pub model: String,
    pub notes: String,
    diagnostics: serde_json::Value,
}

impl Draft {
    pub fn new(
        profile: &MachineProfile,
        trace: Option<ConnectionSnapshot>,
        problem: &'static str,
        phase: Option<&'static str>,
        detected: Option<ControllerDialect>,
    ) -> Self {
        let expected = match FirmwareExpectation::from_key(&profile.version_prefix) {
            FirmwareExpectation::Automatic => "auto",
            FirmwareExpectation::Fixed(kind) => kind.key(),
            FirmwareExpectation::Unknown(_) => "unknown",
        };
        Self {
            diagnostics: serde_json::json!({
                "schema":1,"version":env!("CARGO_PKG_VERSION"),"build":crate::BUILD_REVISION.trim(),
                "os":std::env::consts::OS,"arch":std::env::consts::ARCH,
                "transport":if profile.is_simulator() {"virtual"}else{"serial"},
                "baud":profile.baud,"control_lines":profile.control_lines,"homing":profile.homing,
                "expected":expected,"detected":detected.map(ControllerDialect::key),
                "problem":problem,"phase":phase,"handshake":trace.map(summarize)
            }),
            ..Self::default()
        }
    }
    pub fn attach(&mut self, trace: Option<serde_json::Value>) {
        if let Some(trace) = trace {
            self.diagnostics["schema"] = 2.into();
            self.diagnostics["trace"] = trace;
        }
    }
    pub fn json(&self) -> String {
        serde_json::to_string_pretty(self).expect("only strings and JSON data")
    }
}

fn category(tx: bool, line: &[u8]) -> &'static str {
    use ObservationKind::*;
    if tx {
        return [
            Build,
            Settings,
            Spindle,
            Configuration,
            Parser,
            Offsets,
            Startup,
            Status,
        ]
        .into_iter()
        .map(|kind| kind.command().trim_end())
        .find(|cmd| cmd.as_bytes() == line)
        .unwrap_or("other");
    }
    // Return only fixed labels, even for apparently valid tags and settings.
    for prefix in [
        "FF F1",
        "FF F2",
        "FF AL",
        "FF ER",
        "FF LD",
        "FF",
        "[VER:1.1h",
        "[VER:1.1g",
        "[VER:1.1f",
        "[VER:",
        "[OPT:",
        "[MSG:",
        "[GC:",
        "[G54:",
        "[G92:",
        "[TLO:",
        "Grbl 1.1h",
        "Grbl 1.1f",
        "Grbl 1.1g",
        "Grbl",
        "grblHAL",
        "FluidNC",
        "ALARM:",
        "error:",
        "<Idle|",
        "<Alarm|",
        "<Door",
        "<",
        "[",
    ] {
        if line.starts_with(prefix.as_bytes()) {
            return prefix;
        }
    }
    match line {
        b"ok" => "ok",
        b"$13=0" => "$13=0",
        b"$13=1" => "$13=1",
        b"$22=0" => "$22=0",
        b"$22=1" => "$22=1",
        b"$32=0" => "$32=0",
        b"$32=1" => "$32=1",
        _ if line.starts_with(b"$") => "setting",
        _ if line.is_ascii() => "unknown",
        _ => "binary",
    }
}

fn kind(tx: bool, line: &[u8]) -> String {
    if !tx {
        if let Ok(text) = std::str::from_utf8(line) {
            if let Some(code) = crate::machine::ControllerCode::from_record(text) {
                return code.record();
            }
            if let Some(digits) = text.strip_prefix("FF ER ") {
                if let Ok(n) = digits.parse::<u8>() {
                    if n.to_string() == digits {
                        return format!("FF ER {n}");
                    }
                }
            }
        }
    }
    category(tx, line).into()
}

fn summarize(trace: ConnectionSnapshot) -> serde_json::Value {
    // Keep the beginning and the failure even when a firmware floods the port.
    const LIMIT: usize = 128;
    let mut first = Vec::new();
    let mut last = std::collections::VecDeque::new();
    let mut omitted = 0;
    for rec in trace.records {
        let tx = rec.direction == "tx";
        let bytes: Vec<u8> = rec
            .bytes_hex
            .as_bytes()
            .chunks_exact(2)
            .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        for line in bytes
            .split(|b| matches!(*b, b'\r' | b'\n'))
            .filter(|line| !line.is_empty())
        {
            let row = (
                rec.elapsed_ms,
                if tx { "tx" } else { "rx" },
                kind(tx, line),
                line.len(),
            );
            if first.len() < LIMIT {
                first.push(row);
            } else {
                if last.len() == LIMIT {
                    last.pop_front();
                    omitted += 1;
                }
                last.push_back(row);
            }
        }
    }
    first.extend(last);
    serde_json::json!({"bytes":trace.captured_bytes,"dropped_bytes":trace.dropped_bytes,"omitted_rows":omitted,
        "columns":["batch_ms","direction","kind","length"],"rows":first})
}

#[test]
fn guided836_summary_has_no_raw_feedback_or_notes() {
    let mut d = Draft {
        notes: "private".into(),
        ..Default::default()
    };
    d.diagnostics = serde_json::json!({"problem":"missing_capacity","transport":"serial","trace":{
        "blocks":[[0,"tx","24"],[1,"tx","490a24240a3f"]],
        "rx_text":"[VER:1.3a.202506201830:private]\r\n[OPT:PHBW]\r\n[MSG:private]\r\n$32=1\r\n$987=123\n$30=NaN\n"
    }});
    let body = d.summary();
    assert!(!body.contains("private") && !body.contains("987") && !body.contains("NaN"));
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["steps"], serde_json::json!(["$I", "$$", "?"]));
    assert_eq!(v["version"], "1.3a.202506201830");
    assert_eq!(v["options"], "PHBW");
    assert_eq!(v["settings"]["32"], 1.0);
}

#[test]
fn guided836_keep_release_without_exposing_masked_suffix() {
    let capture = crate::machine::ConnectionCapture::new();
    capture.fixture("rx", b"[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\n");
    let mut d = Draft {
        diagnostics: serde_json::json!({}),
        ..Default::default()
    };
    d.attach(capture.technical());
    assert!(!d.summary().contains("202506201830"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&d.summary()).unwrap()["version"],
        "1.3a"
    );
}
