//! A locked session marker survives native termination without a signal handler.
//! Never send paths, process IDs, timestamps, exception strings or raw reports.
use serde_json::json;
#[cfg(any(test, target_os = "macos"))]
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Phase {
    #[default]
    Startup = b'0',
    Editor = b'1',
    Preview = b'2',
    PreviewClose = b'3',
    Shutdown = b'4',
}

#[derive(Default)]
pub(crate) struct Session {
    file: Option<Arc<File>>,
    phase: Phase,
    pub previous: Option<String>,
}

impl Session {
    pub fn start(preferences: &Path) -> Self {
        let root = preferences.with_extension("sessions");
        if root.is_symlink() || std::fs::create_dir_all(&root).is_err() {
            return Self::default();
        }
        // Each live instance owns one slot, including during native teardown.
        let mut fallback = None;
        for n in 0..8 {
            let path = root.join(format!("gui-{n}"));
            if path.is_symlink() {
                continue;
            }
            let Ok(mut f) = OpenOptions::new()
                .read(true)
                .write(true)
                .create(fallback.is_none())
                .truncate(false)
                .open(path)
            else {
                continue;
            };
            if f.try_lock().is_err() {
                continue;
            }
            let mut bytes = Vec::new();
            if (&mut f).take(257).read_to_end(&mut bytes).is_err() || bytes.len() > 256 {
                continue;
            }
            // Hold the first reusable slot while checking later instances.
            let previous = if bytes.is_empty() {
                None
            } else {
                match bytes.strip_prefix(b"SparkLine ").and_then(summary) {
                    Some(Marker::Interrupted(report)) => Some(report),
                    Some(Marker::Expired) => None,
                    None => continue,
                }
            };
            if previous.is_some() {
                return Self::claim(f, previous);
            }
            fallback.get_or_insert(f);
        }
        fallback
            .map(|file| Self::claim(file, None))
            .unwrap_or_default()
    }

    fn claim(mut f: File, previous: Option<String>) -> Self {
        let record = format!(
            "SparkLine 0 {} {} {} {} {}",
            crate::BUILD_REVISION.trim(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::process::id(),
            super::unix_ms()
        );
        if f.rewind()
            .and_then(|_| f.set_len(0))
            .and_then(|_| f.write_all(record.as_bytes()))
            .is_ok()
        {
            return Self {
                file: Some(Arc::new(f)),
                phase: Phase::Startup,
                previous,
            };
        }
        Self {
            previous,
            ..Default::default()
        }
    }

    // AppKit can terminate the process without returning from run_native.
    // Clear only once the application has completed its own shutdown.
    pub fn finish(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.set_len(0);
        }
    }

    pub fn handle(&self) -> Option<Arc<File>> {
        self.file.clone()
    }

    pub fn phase(&mut self, phase: Phase) {
        if self.phase == phase {
            return;
        }
        self.phase = phase;
        if let Some(mut f) = self.file.as_deref() {
            let _ = f
                .seek(std::io::SeekFrom::Start(10))
                .and_then(|_| f.write_all(&[phase as u8]));
        }
    }
}

enum Marker {
    Expired,
    Interrupted(String),
}

fn summary(bytes: &[u8]) -> Option<Marker> {
    let s = std::str::from_utf8(bytes).ok()?;
    let fields: Vec<_> = s.split_ascii_whitespace().collect();
    let [stage, build, os, arch, pid, started] = fields.as_slice() else {
        return None;
    };
    let phase = match *stage {
        "0" => "startup",
        "1" => "editor",
        "2" => "preview",
        "3" => "preview_close",
        "4" => "shutdown",
        _ => return None,
    };
    if !(1..=9).contains(&build.len())
        || !build.bytes().all(|b| b.is_ascii_digit())
        || !matches!(*os, "macos" | "windows" | "linux")
        || !matches!(*arch, "aarch64" | "x86_64")
    {
        return None;
    }
    let pid = pid.parse::<u32>().ok()?;
    let started = started.parse::<u64>().ok()?;
    if super::unix_ms().checked_sub(started)? > 30 * 86400000 {
        return Some(Marker::Expired);
    }
    let d = json!({"schema":3,"problem":"unexpected_exit","phase":phase,"build":build,"os":os,"arch":arch});
    #[cfg(target_os = "macos")]
    let d = if *os == "macos" {
        let mut d = d;
        if let Some(home) = std::env::var_os("HOME") {
            if let Some(info) = apple_report(
                &Path::new(&home).join("Library/Logs/DiagnosticReports"),
                pid,
                build,
                started,
            ) {
                d["apple"] = info;
            }
        }
        d
    } else {
        d
    };
    #[cfg(not(target_os = "macos"))]
    let _ = pid;
    serde_json::to_string_pretty(&d)
        .ok()
        .map(Marker::Interrupted)
}

#[cfg(target_os = "macos")]
fn apple_report(root: &Path, pid: u32, build: &str, started: u64) -> Option<Value> {
    use std::time::UNIX_EPOCH;
    for entry in std::fs::read_dir(root)
        .ok()?
        .take(2048)
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("sparkline-studio-") && name.ends_with(".ips")
        })
        .take(24)
    {
        let Ok(m) = entry.metadata() else { continue };
        if !m.is_file()
            || m.len() > 2_000_000
            || m.modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_millis()
                < started as u128
        {
            continue;
        }
        let Ok(file) = File::open(entry.path()) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(2_000_001).read_to_end(&mut bytes).is_err() || bytes.len() > 2_000_000 {
            continue;
        }
        if let Some(info) = parse_apple(&bytes, pid, build) {
            return Some(info);
        }
    }
    None
}

#[cfg(any(test, target_os = "macos"))]
fn parse_apple(bytes: &[u8], pid: u32, build: &str) -> Option<Value> {
    let mut json = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    let header = json.next()?.ok()?;
    let report = json.next()?.ok()?;
    if header["app_name"] != "sparkline-studio"
        || header["build_version"] != build
        || report["procName"] != "sparkline-studio"
        || report["pid"] != pid
        || report["bundleInfo"]["CFBundleVersion"] != build
    {
        return None;
    }
    let signal = report["exception"]["signal"].as_str()?;
    if !matches!(
        signal,
        "SIGILL" | "SIGABRT" | "SIGSEGV" | "SIGBUS" | "SIGTRAP" | "SIGFPE" | "SIGKILL"
    ) {
        return None;
    }
    let trace = report["asiBacktraces"][0].as_str().unwrap_or_default();
    let system = report["osVersion"]["train"]
        .as_str()?
        .strip_prefix("macOS ")?;
    if system.len() > 16 || !system.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let frames: Vec<_> = report["threads"]
        .as_array()?
        .iter()
        .find(|t| t["triggered"] == true)?["frames"]
        .as_array()?
        .iter()
        .filter(|f| f["imageIndex"] == 0)
        .filter_map(|f| f["imageOffset"].as_u64())
        .filter(|v| *v <= u32::MAX as u64)
        .take(12)
        .collect();
    Some(
        json!({"signal":signal,"system":system,"touch_bar_kvo":trace.contains("_NSTouchBarFinderObservation")&&trace.contains("removeObserver:"),"offsets":frames}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report841_prioritize_later_interruptions_once_without_disturbing_live_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        let mut a = Session::start(&p);
        let mut b = Session::start(&p);
        let mut c = Session::start(&p);
        let mut live = Session::start(&p);
        b.phase(Phase::PreviewClose);
        c.phase(Phase::Editor);
        drop((b, c));
        a.finish();
        for phase in ["preview_close", "editor"] {
            let mut session = Session::start(&p);
            assert!(session.previous.as_ref().unwrap().contains(phase));
            session.finish();
        }
        let mut fresh = Session::start(&p);
        assert!(fresh.previous.is_none());
        fresh.finish();
        live.finish();
    }

    #[test]
    fn report841_skip_foreign_and_locked_slots_and_reuse_expired() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        let root = p.with_extension("sessions");
        std::fs::create_dir(&root).unwrap();
        for (i, data) in [
            "other",
            "SparkLine invalid",
            "SparkLine 0 840 linux x86_64 123 1",
        ]
        .iter()
        .enumerate()
        {
            std::fs::write(root.join(format!("gui-{i}")), data).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("gui-0"), root.join("gui-3")).unwrap();
        let mut sessions: Vec<_> = (0..if cfg!(unix) { 5 } else { 6 })
            .map(|_| Session::start(&p))
            .collect();
        assert!(sessions
            .iter()
            .all(|s| s.handle().is_some() && s.previous.is_none()));
        assert!(Session::start(&p).handle().is_none());
        for s in &mut sessions {
            s.finish();
        }
        assert_eq!(std::fs::read(root.join("gui-0")).unwrap(), b"other");
        assert_eq!(
            std::fs::read(root.join("gui-1")).unwrap(),
            b"SparkLine invalid"
        );
        assert_eq!(std::fs::metadata(root.join("gui-2")).unwrap().len(), 0);
    }

    #[test]
    fn concurrent_clean_and_interrupted_sessions() {
        let dir =
            std::env::temp_dir().join(format!("sparkline-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fake.json");
        let mut a = Session::start(&p);
        a.phase(Phase::PreviewClose);
        let b = Session::start(&p);
        assert!(b.previous.is_none());
        b.handle().unwrap().set_len(0).unwrap();
        drop(a);
        let mut c = Session::start(&p);
        assert!(c.previous.as_ref().unwrap().contains("preview_close"));
        c.phase(Phase::Shutdown);
        c.finish();
        drop(c);
        let fresh = Session::start(&p);
        assert!(fresh.previous.is_none());
        drop((fresh, b));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn only_known_fields_and_matching_apple_report() {
        assert!(summary(b"2 secret macos x86_64 555 0").is_none());
        let data=br#"{"app_name":"sparkline-studio","build_version":"837"}
        {"pid":543,"procName":"sparkline-studio","bundleInfo":{"CFBundleVersion":"837"},"osVersion":{"train":"macOS 15.7"},"exception":{"signal":"SIGILL"},"asiBacktraces":["_NSTouchBarFinderObservation removeObserver: SECRET"],"threads":[{"triggered":true,"frames":[{"imageIndex":0,"imageOffset":123,"symbol":"SECRET"},{"imageIndex":2,"imageOffset":321}]}]}"#;
        assert!(parse_apple(data, 544, "837").is_none());
        assert!(parse_apple(data, 543, "836").is_none());
        assert_eq!(
            parse_apple(data, 543, "837").unwrap(),
            json!({"signal":"SIGILL","system":"15.7","touch_bar_kvo":true,"offsets":[123]})
        );
    }
}
