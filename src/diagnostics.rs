//! Opt-in, bounded local diagnostics. No free-form application content enters events.
pub(crate) mod connection;
pub(crate) mod interruption;
pub mod report;

use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::{SystemTime, UNIX_EPOCH},
};

fn is_zero(count: &usize) -> bool {
    *count == 0
}

pub const LOG_BYTES: u64 = 256 * 1024;
pub const REPORT_BYTES: u64 = 64 * 1024 * 1024;
const QUEUE: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventKind {
    Tool {
        tool: ToolName,
    },
    Session {
        enabled: bool,
    },
    Menu {
        action: crate::native_menu::Action,
    },
    Document {
        revision: u64,
        objects: usize,
        pages: usize,
        jobs: usize,
    },
    MachineDiagnostics {
        reason: MachineDiagnosticReason,
    },
    Failure {
        key: String,
    },
    ArtworkDrop {
        files: usize,
        outcome: ArtworkDropOutcome,
    },
    AiHttpFailure {
        invocation: u64,
        failure: crate::assistant::chat_failure::HttpFailure,
    },
    AiFailure {
        invocation: u64,
        category: crate::assistant::chat_failure::TurnFailureCategory,
        connection: crate::assistant::chat::ConnectionKind,
        requests: usize,
        reported_calls: usize,
        applied_steps: u32,
        /// Closed form of the refused reply that ended the turn; never its text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_defect: Option<crate::assistant::chat_failure::ReplyDefect>,
        /// Replies refused during the turn, the final one included.
        #[serde(default, skip_serializing_if = "is_zero")]
        rejected_replies: usize,
    },
    Ai {
        invocation: u64,
        busy: bool,
        failed: bool,
        calls: usize,
        reported_calls: usize,
        input: u64,
        output: u64,
        cached: u64,
    },
    Panic {
        source_file: String,
        line: u32,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtworkDropOutcome {
    Admitted,
    ReviewOpen,
    Busy,
    Invalid,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MachineDiagnosticReason {
    NonFiniteOffset {
        offset: crate::machine::OffsetRecord,
        axis: crate::machine::OffsetAxis,
    },
    UnverifiedWorkOffset {
        offset: crate::machine::OffsetRecord,
        axis: crate::machine::OffsetAxis,
        reason: crate::machine::WorkOffsetFailure,
    },
    MalformedOffsets,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct MachineDiagnostic {
    pub unix_ms: u64,
    pub reason: MachineDiagnosticReason,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolName {
    Select,
    Pan,
    Rectangle,
    Circle,
    Ellipse,
    Drawing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub unix_ms: u64,
    pub session: u64,
    pub build: String,
    pub event: EventKind,
}
type PanicSender = Option<(u64, mpsc::SyncSender<Event>)>;
static PANIC_SENDER: OnceLock<Mutex<PanicSender>> = OnceLock::new();

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn event(session: u64, event: EventKind) -> Event {
    Event {
        unix_ms: unix_ms(),
        session,
        build: crate::BUILD_REVISION.trim().into(),
        event,
    }
}
/// Keep the ordinary panic handler. Do not collect arbitrary payloads or user paths.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some((session, sender)) = PANIC_SENDER
            .get()
            .and_then(|slot| slot.try_lock().ok())
            .and_then(|slot| slot.clone())
        {
            let source_file = info
                .location()
                .and_then(|l| Path::new(l.file()).file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let _ = sender.try_send(event(
                session,
                EventKind::Panic {
                    source_file,
                    line: info.location().map_or(0, |l| l.line()),
                },
            ));
        }
        previous(info);
    }));
}

pub struct Recorder {
    root: PathBuf,
    session: Option<Session>,
    enabled: bool,
}
struct Session {
    id: u64,
    sender: mpsc::SyncSender<Event>,
    dropped: Arc<AtomicU64>,
    io_failed: Arc<AtomicBool>,
    ring: Ring,
}
#[derive(Clone)]
pub struct Capture {
    pub root: PathBuf,
    pub current: Vec<Event>,
    pub dropped: u64,
    pub io_failed: bool,
}
// Current events are bounded independently of slow/unavailable storage.
type Ring = Arc<Mutex<std::collections::VecDeque<Event>>>;
impl Recorder {
    pub fn new(root: PathBuf, enabled: bool) -> Self {
        let mut recorder = Self {
            root,
            session: None,
            enabled: false,
        };
        recorder.set_enabled(enabled);
        recorder
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled == self.enabled() {
            return;
        }
        if !enabled {
            self.record(EventKind::Session { enabled: false });
            self.enabled = false;
            if let Some(session) = &self.session {
                if let Ok(mut slot) = PANIC_SENDER.get_or_init(Default::default).lock() {
                    if slot.as_ref().is_some_and(|(id, _)| *id == session.id) {
                        *slot = None;
                    }
                }
            }
            return;
        }
        if let Some(session) = &self.session {
            self.enabled = true;
            if let Ok(mut slot) = PANIC_SENDER.get_or_init(Default::default).lock() {
                *slot = Some((session.id, session.sender.clone()));
            }
            self.record(EventKind::Session { enabled: true });
            return;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = unix_ms()
            .saturating_mul(1000)
            .saturating_add(NEXT.fetch_add(1, Ordering::Relaxed) % 1000);
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        let ring: Ring = Default::default();
        let io_failed = Arc::new(AtomicBool::new(false));
        let failure = io_failed.clone();
        let root = self.root.clone();
        if std::thread::Builder::new()
            .name("sparkline-diagnostics".into())
            .spawn(move || {
                while let Ok(record) = receiver.recv() {
                    if append(&root, &record).is_err() {
                        failure.store(true, Ordering::Relaxed);
                    }
                }
            })
            .is_err()
        {
            return;
        }
        if let Ok(mut slot) = PANIC_SENDER.get_or_init(Default::default).lock() {
            *slot = Some((id, sender.clone()));
        }
        self.session = Some(Session {
            id,
            sender,
            dropped: Arc::new(AtomicU64::new(0)),
            io_failed,
            ring,
        });
        self.enabled = true;
        self.record(EventKind::Session { enabled: true });
    }
    pub fn record(&self, kind: EventKind) {
        if !self.enabled {
            return;
        }
        if let Some(session) = &self.session {
            let record = event(session.id, kind);
            if let Ok(mut ring) = session.ring.try_lock() {
                if ring.len() == QUEUE {
                    ring.pop_front();
                }
                ring.push_back(record.clone());
            }
            if session.sender.try_send(record).is_err() {
                session.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    pub fn capture(&self) -> Capture {
        let session = self.session.as_ref();
        let current = session
            .and_then(|s| s.ring.lock().ok().map(|r| r.iter().cloned().collect()))
            .unwrap_or_default();
        Capture {
            root: self.root.clone(),
            current,
            dropped: session.map_or(0, |s| s.dropped.load(Ordering::Relaxed)),
            io_failed: session.is_some_and(|s| s.io_failed.load(Ordering::Relaxed)),
        }
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

fn append(root: &Path, record: &Event) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let path = root.join("events-0.jsonl");
    if fs::metadata(&path).is_ok_and(|m| m.len() + data.len() as u64 + 1 > LOG_BYTES) {
        let _ = fs::remove_file(root.join("events-2.jsonl"));
        if root.join("events-1.jsonl").exists() {
            fs::rename(root.join("events-1.jsonl"), root.join("events-2.jsonl"))
                .map_err(|e| e.to_string())?;
        }
        fs::rename(&path, root.join("events-1.jsonl")).map_err(|e| e.to_string())?;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    file.write_all(&data)
        .and_then(|_| file.write_all(b"\n"))
        .map_err(|e| e.to_string())
}

/// Decode fixed files to typed events; never include arbitrary log file contents.
pub fn read_events(capture: &Capture) -> (Vec<Event>, usize) {
    let mut events = Vec::new();
    let mut rejected = 0;
    let keys: serde_json::Value =
        serde_json::from_str(include_str!("../assets/i18n/en.json")).unwrap_or_default();
    for index in (0..3).rev() {
        let path = capture.root.join(format!("events-{index}.jsonl"));
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > LOG_BYTES {
            rejected += 1;
            continue;
        }
        let Ok(file) = fs::File::open(path) else {
            rejected += 1;
            continue;
        };
        let mut data = String::new();
        if file.take(LOG_BYTES + 1).read_to_string(&mut data).is_err()
            || data.len() as u64 > LOG_BYTES
        {
            rejected += 1;
            continue;
        }
        for line in data.lines() {
            match serde_json::from_str::<Event>(line) {
                Ok(record)
                    if record.build.len() <= 16
                        && record.build.bytes().all(|b| b.is_ascii_digit())
                        && match &record.event {
                            EventKind::AiHttpFailure { failure, .. } => {
                                failure.status.is_none_or(|s| (100..=599).contains(&s))
                            }
                            EventKind::Failure { key } => keys.get(key).is_some(),
                            EventKind::Panic { source_file, .. } => {
                                source_file.len() <= 128
                                    && source_file
                                        .chars()
                                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
                            }
                            _ => true,
                        } =>
                {
                    events.push(record)
                }
                _ => rejected += 1,
            }
        }
    }
    // Reread the current ring in case the journal is unavailable; remove duplicates.
    for record in &capture.current {
        if !events.iter().any(|e| {
            e.session == record.session
                && e.unix_ms == record.unix_ms
                && serde_json::to_string(&e.event).ok() == serde_json::to_string(&record.event).ok()
        }) {
            events.push(record.clone());
        }
    }
    (events, rejected)
}

#[cfg(test)]
mod tests;
