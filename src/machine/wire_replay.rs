//! Test-only replay of recorded machine communication through the production runtime.
//!
//! Reads the `machine-communication.json` written by feedback reports. Nothing here
//! opens a port: the recorded controller bytes are the only source of replies.

mod responder;
mod tests;

use super::wire_journal::WireEvent;
use super::{MachineProfile, MachineTransport, RuntimeHandle, RuntimeState, TransportPoll};
use responder::Responder;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const REPORT_ENTRY: &str = "machine-communication.json";
const MAX_REPORT_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const CONTEXT_BYTES: usize = 32;
const MAX_UNRECORDED: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecordingError {
    Unreadable(String),
    Json(String),
    UnsupportedSchema(u32),
    InvalidHex { record: usize },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReplayError {
    /// The journal window evicted the opening of this session.
    Truncated,
    /// The recorded port never opened, so there is no exchange to replay.
    NotOpened,
    Connect(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Event {
    pub elapsed_ms: u64,
    pub kind: WireEvent,
    pub bytes: Vec<u8>,
}

/// One recorded connection, from port opening to close or snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Session {
    pub id: u64,
    pub transport: String,
    pub events: Vec<Event>,
}

impl Session {
    /// Opening time and the events between the successful open and the recorded close.
    fn exchange(&self) -> Result<(u64, &[Event]), ReplayError> {
        if self.events.first().map(|event| event.kind) != Some(WireEvent::Opening) {
            return Err(ReplayError::Truncated);
        }
        let opened = self
            .events
            .iter()
            .position(|event| event.kind == WireEvent::Opened)
            .ok_or(ReplayError::NotOpened)?;
        let end = self
            .events
            .iter()
            .position(|event| matches!(event.kind, WireEvent::Closing | WireEvent::Closed))
            .unwrap_or(self.events.len())
            .max(opened + 1);
        Ok((
            self.events[opened].elapsed_ms,
            &self.events[opened + 1..end],
        ))
    }

    pub(super) fn duration(&self) -> Duration {
        Duration::from_millis(self.events.last().map_or(0, |event| event.elapsed_ms))
    }

    /// Integer part of a `$n=value` setting line received in this session.
    pub(super) fn setting(&self, number: u16) -> Option<u32> {
        let received: Vec<u8> = self
            .events
            .iter()
            .filter(|event| event.kind == WireEvent::Rx)
            .flat_map(|event| event.bytes.iter().copied())
            .collect();
        let prefix = format!("${number}=");
        String::from_utf8_lossy(&received).lines().find_map(|line| {
            let value = line.trim().strip_prefix(&prefix)?;
            let digits = value.split(|c: char| !c.is_ascii_digit()).next()?;
            digits.parse().ok()
        })
    }
}

#[derive(Deserialize)]
struct RawHeader {
    schema: u32,
}

#[derive(Deserialize)]
struct RawSnapshot {
    records: Vec<RawRecord>,
}

#[derive(Deserialize)]
struct RawRecord {
    session: u64,
    transport: String,
    elapsed_ms: u64,
    event: WireEvent,
    bytes_hex: String,
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    bytes
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

/// Splits a schema 1 journal snapshot into its sessions, in recording order.
pub(super) fn parse_recording(json: &str) -> Result<Vec<Session>, RecordingError> {
    let header: RawHeader =
        serde_json::from_str(json).map_err(|error| RecordingError::Json(error.to_string()))?;
    if header.schema != 1 {
        return Err(RecordingError::UnsupportedSchema(header.schema));
    }
    let snapshot: RawSnapshot =
        serde_json::from_str(json).map_err(|error| RecordingError::Json(error.to_string()))?;
    let mut sessions = BTreeMap::<u64, Session>::new();
    for (record, raw) in snapshot.records.into_iter().enumerate() {
        let bytes = decode_hex(&raw.bytes_hex).ok_or(RecordingError::InvalidHex { record })?;
        sessions
            .entry(raw.session)
            .or_insert_with(|| Session {
                id: raw.session,
                transport: raw.transport,
                events: Vec::new(),
            })
            .events
            .push(Event {
                elapsed_ms: raw.elapsed_ms,
                kind: raw.event,
                bytes,
            });
    }
    Ok(sessions.into_values().collect())
}

/// Reads a bare journal JSON or the journal entry of a feedback report ZIP.
pub(super) fn load_recording(path: &Path) -> Result<Vec<Session>, RecordingError> {
    let unreadable = |error: &dyn std::fmt::Display| RecordingError::Unreadable(error.to_string());
    let is_zip = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
    let mut json = String::new();
    let file = std::fs::File::open(path).map_err(|error| unreadable(&error))?;
    if is_zip {
        let mut archive = zip::ZipArchive::new(file).map_err(|error| unreadable(&error))?;
        let entry = archive
            .by_name(REPORT_ENTRY)
            .map_err(|error| unreadable(&error))?;
        entry
            .take(MAX_REPORT_ENTRY_BYTES)
            .read_to_string(&mut json)
            .map_err(|error| unreadable(&error))?;
    } else {
        file.take(MAX_REPORT_ENTRY_BYTES)
            .read_to_string(&mut json)
            .map_err(|error| unreadable(&error))?;
    }
    parse_recording(&json)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReplayMode {
    /// The host must write the recorded bytes; replies keep recorded delay and fragments.
    Exact,
    /// Replies are looked up per command from the read-only part of the recording.
    Responder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Divergence {
    pub tx_offset: usize,
    pub expected: String,
    pub actual: String,
}

/// What the replayed link observed from the host under test.
#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct ReplayLog {
    pub expected_tx_bytes: usize,
    pub matched_tx_bytes: usize,
    pub written_bytes: usize,
    /// Exact mode: first host byte that differs from the recording.
    pub divergence: Option<Divergence>,
    /// Exact mode: first host bytes written after the recorded exchange ended.
    pub beyond_recording: Option<String>,
    /// Responder mode: commands the recording never answered. They get no reply.
    pub unrecorded: Vec<String>,
    /// Responder mode: recorded lines that belong to no read-only command.
    pub unattributed_lines: usize,
    /// Reply attribution would discard part of the recording. The exact
    /// transport is used for the entire exchange, never just for its tail.
    pub exact_fallback: bool,
    pub partial_record: bool,
    /// An expectation cannot pass while a delayed reply or failure is pending.
    pub pending_input: bool,
    pub unsupported_event: bool,
    /// Responder mode: host commands sent before the recorded boot banner.
    pub lost_before_boot: usize,
}

impl ReplayLog {
    fn stopped(&self) -> bool {
        self.divergence.is_some() || self.beyond_recording.is_some()
    }

    fn complete(&self) -> bool {
        !self.stopped()
            && !self.pending_input
            && !self.partial_record
            && !self.unsupported_event
            && self.unrecorded.is_empty()
            && self.matched_tx_bytes == self.expected_tx_bytes
    }
}

fn show(bytes: &[u8]) -> String {
    bytes[..bytes.len().min(CONTEXT_BYTES)]
        .escape_ascii()
        .to_string()
}

enum Action {
    Rx(Vec<u8>),
    Disconnected,
    ReadFailed,
    WriteFailed,
}

struct Step {
    /// Index of the recorded write this step follows; `None` follows the open.
    anchor: Option<usize>,
    delay: Duration,
    action: Action,
}

struct Exact {
    expected: Vec<u8>,
    written: usize,
    tx_ends: Vec<usize>,
    tx_times: Vec<Option<Instant>>,
    next_tx: usize,
    steps: VecDeque<Step>,
}

impl Exact {
    fn new(opened_ms: u64, events: &[Event]) -> Self {
        let mut expected = Vec::new();
        let mut tx_ends = Vec::new();
        let mut steps = VecDeque::new();
        let mut anchor_ms = opened_ms;
        for event in events {
            let action = match event.kind {
                WireEvent::Tx => {
                    expected.extend_from_slice(&event.bytes);
                    tx_ends.push(expected.len());
                    anchor_ms = event.elapsed_ms;
                    continue;
                }
                WireEvent::Rx => Action::Rx(event.bytes.clone()),
                WireEvent::Disconnected => Action::Disconnected,
                WireEvent::ReadFailed => Action::ReadFailed,
                WireEvent::WriteFailed => Action::WriteFailed,
                _ => continue,
            };
            steps.push_back(Step {
                anchor: tx_ends.len().checked_sub(1),
                delay: Duration::from_millis(event.elapsed_ms.saturating_sub(anchor_ms)),
                action,
            });
        }
        Self {
            tx_times: vec![None; tx_ends.len()],
            expected,
            written: 0,
            tx_ends,
            next_tx: 0,
            steps,
        }
    }

    fn front_due(&self, opened: Instant, now: Instant) -> bool {
        self.steps.front().is_some_and(|step| {
            let anchored = match step.anchor {
                None => Some(opened),
                Some(index) => self.tx_times[index],
            };
            anchored.is_some_and(|at| now >= at + step.delay)
        })
    }

    fn write_failure_due(&self, opened: Instant, now: Instant) -> bool {
        matches!(
            self.steps.front().map(|step| &step.action),
            Some(Action::WriteFailed)
        ) && self.front_due(opened, now)
    }

    fn take_due(&mut self, opened: Instant, now: Instant) -> Option<Action> {
        let waits_for_write = matches!(
            self.steps.front().map(|step| &step.action),
            Some(Action::WriteFailed)
        );
        if waits_for_write || !self.front_due(opened, now) {
            return None;
        }
        self.steps.pop_front().map(|step| step.action)
    }

    fn accept(&mut self, now: Instant) {
        self.written += 1;
        while self
            .tx_ends
            .get(self.next_tx)
            .is_some_and(|end| *end <= self.written)
        {
            self.tx_times[self.next_tx] = Some(now);
            self.next_tx += 1;
        }
    }
}

enum Mode {
    Exact(Exact),
    Responder(Responder),
    Silent,
}

/// A link whose controller side is one recorded session.
pub(super) struct ReplayTransport {
    mode: Mode,
    opened: Option<Instant>,
    pending: VecDeque<u8>,
    max_read: usize,
    disconnected: bool,
    log: Arc<Mutex<ReplayLog>>,
}

impl ReplayTransport {
    pub(super) fn new(
        session: &Session,
        mode: ReplayMode,
    ) -> Result<(Self, Arc<Mutex<ReplayLog>>), ReplayError> {
        let (opened_ms, events) = session.exchange()?;
        let last_rx = events
            .iter()
            .rev()
            .filter(|e| e.kind == WireEvent::Rx)
            .find_map(|e| e.bytes.last());
        let last_tx = events
            .iter()
            .rev()
            .filter(|e| e.kind == WireEvent::Tx)
            .flat_map(|e| e.bytes.iter().rev().copied())
            .find(|&b| b != b'?' && !responder::is_realtime(b));
        let mut log = ReplayLog {
            partial_record: [last_rx.copied(), last_tx]
                .into_iter()
                .flatten()
                .any(|b| !matches!(b, b'\r' | b'\n')),
            unsupported_event: events.iter().any(|e| {
                !matches!(
                    e.kind,
                    WireEvent::Tx
                        | WireEvent::Rx
                        | WireEvent::Disconnected
                        | WireEvent::ReadFailed
                        | WireEvent::WriteFailed
                )
            }),
            ..ReplayLog::default()
        };
        let responder =
            (mode == ReplayMode::Responder).then(|| Responder::new(opened_ms, events, &mut log));
        let mode = if let Some(responder) = responder.filter(|_| !log.exact_fallback) {
            Mode::Responder(responder)
        } else {
            let exact = Exact::new(opened_ms, events);
            log.expected_tx_bytes = exact.expected.len();
            Mode::Exact(exact)
        };
        log.pending_input = mode.pending_input();
        let log = Arc::new(Mutex::new(log));
        Ok((
            Self {
                mode,
                opened: None,
                pending: VecDeque::new(),
                max_read: usize::MAX,
                disconnected: false,
                log: log.clone(),
            },
            log,
        ))
    }

    /// Caps every read, to vary fragmentation independently of the recording.
    pub(super) fn with_max_read(mut self, max_read: usize) -> Self {
        self.max_read = max_read.max(1);
        self
    }
}

impl Mode {
    fn pending_input(&self) -> bool {
        match self {
            Self::Exact(exact) => !exact.steps.is_empty(),
            Self::Responder(responder) => responder.pending_input(),
            Self::Silent => false,
        }
    }
}

impl MachineTransport for ReplayTransport {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let now = Instant::now();
        let opened = *self.opened.get_or_insert(now);
        if self.disconnected {
            return Err("Replayed link is disconnected".into());
        }
        let mut log = self.log.lock().unwrap_or_else(|error| error.into_inner());
        let mut silence = false;
        match &mut self.mode {
            Mode::Exact(exact) => {
                if exact.write_failure_due(opened, now) {
                    exact.steps.pop_front();
                    log.pending_input = !self.pending.is_empty() || self.mode.pending_input();
                    return Err("Replayed write failure".into());
                }
                for (index, &byte) in bytes.iter().enumerate() {
                    match exact.expected.get(exact.written) {
                        Some(&expected) if expected == byte => exact.accept(now),
                        Some(_) => {
                            log.divergence = Some(Divergence {
                                tx_offset: exact.written,
                                expected: show(&exact.expected[exact.written..]),
                                actual: show(&bytes[index..]),
                            });
                            silence = true;
                            break;
                        }
                        None => {
                            log.beyond_recording = Some(show(&bytes[index..]));
                            silence = true;
                            break;
                        }
                    }
                }
                log.matched_tx_bytes = exact.written;
            }
            Mode::Responder(responder) => responder.accept(bytes, opened, now, &mut log),
            Mode::Silent => {}
        }
        log.written_bytes += bytes.len();
        log.pending_input = !self.pending.is_empty() || self.mode.pending_input();
        if silence {
            self.mode = Mode::Silent;
        }
        Ok(bytes.len())
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        let now = Instant::now();
        let opened = *self.opened.get_or_insert(now);
        if self.pending.is_empty() {
            if self.disconnected {
                return Ok(TransportPoll::Disconnected);
            }
            match &mut self.mode {
                Mode::Exact(exact) => {
                    if let Some(action) = exact.take_due(opened, now) {
                        match action {
                            Action::Rx(bytes) => self.pending.extend(bytes),
                            Action::Disconnected | Action::ReadFailed => {
                                self.log
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .pending_input = !exact.steps.is_empty();
                                if matches!(action, Action::ReadFailed) {
                                    return Err("Replayed read failure".into());
                                }
                                self.disconnected = true;
                                return Ok(TransportPoll::Disconnected);
                            }
                            Action::WriteFailed => unreachable!("handled on write"),
                        }
                    }
                }
                Mode::Responder(responder) => {
                    if let Some(bytes) = responder.take_due(opened, now) {
                        self.pending.extend(bytes);
                    }
                }
                Mode::Silent => {}
            }
        }
        let count = self.pending.len().min(buffer.len()).min(self.max_read);
        for (slot, byte) in buffer.iter_mut().zip(self.pending.drain(..count)) {
            *slot = byte;
        }
        Ok(if count == 0 {
            TransportPoll::NoData
        } else {
            self.log
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_input = !self.pending.is_empty() || self.mode.pending_input();
            TransportPoll::Read(count)
        })
    }
}

/// Result of driving the production runtime against one recorded session.
#[derive(Debug, Serialize)]
pub(super) struct Verdict {
    pub session: u64,
    pub transport: String,
    pub mode: ReplayMode,
    /// First state after Connecting/Observing; absent when the replay stopped earlier.
    pub state: Option<String>,
    pub settle_ms: Option<u64>,
    pub final_state: String,
    pub message: String,
    pub blockers: Vec<String>,
    pub firmware: Option<&'static str>,
    pub has_coordinates: bool,
    pub log: ReplayLog,
}

/// Automatic profile for a recording that carries no profile of its own.
pub(super) fn default_profile(session: &Session) -> MachineProfile {
    serde_json::from_value(serde_json::json!({
        "id": "wire-replay",
        "name": "Wire replay",
        "serial_port": "virtual://wire-replay",
        "baud": 115200,
        "workspace_mm": [400, 415],
        "s_max": session.setting(30).unwrap_or(1000),
        "version_prefix": "auto",
        "coordinate_mode": "ManualPositioning",
    }))
    .expect("replay profile literal is valid")
}

/// Connects the production runtime to the recorded controller and reports where it
/// settles. After settling it keeps polling for `idle`, to exercise status refresh.
pub(super) fn replay(
    session: &Session,
    profile: MachineProfile,
    mode: ReplayMode,
    idle: Duration,
) -> Result<Verdict, ReplayError> {
    let (transport, log) = ReplayTransport::new(session, mode)?;
    let mut runtime = RuntimeHandle::connect(profile, transport).map_err(ReplayError::Connect)?;
    let started = Instant::now();
    let limit = session.duration().min(Duration::from_secs(180)) + Duration::from_secs(15);
    let mut settled: Option<(Instant, String)> = None;
    let status = loop {
        let status = runtime.poll().clone();
        if settled.is_none()
            && !matches!(
                status.state,
                RuntimeState::Connecting | RuntimeState::Observing
            )
        {
            settled = Some((Instant::now(), format!("{:?}", status.state)));
        }
        let stopped = log
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stopped();
        let idle_done = settled.as_ref().is_some_and(|(at, _)| at.elapsed() >= idle);
        if stopped || idle_done || started.elapsed() > limit {
            break status;
        }
        thread::sleep(Duration::from_millis(2));
    };
    let _ = runtime.disconnect();
    drop(runtime);
    let log = log
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    Ok(Verdict {
        session: session.id,
        transport: session.transport.clone(),
        mode,
        settle_ms: settled
            .as_ref()
            .map(|(at, _)| at.duration_since(started).as_millis() as u64),
        state: settled.map(|(_, state)| state),
        final_state: format!("{:?}", status.state),
        message: status.message.clone(),
        blockers: status
            .readiness_blockers
            .iter()
            .map(ToString::to_string)
            .collect(),
        firmware: status
            .observation
            .as_ref()
            .and_then(|observation| observation.detected_firmware())
            .map(|dialect| dialect.key()),
        has_coordinates: status.coordinates.is_some(),
        log,
    })
}
