//! Bounded byte history for local machine feedback, independent of app debug mode.
use serde::{Serialize, Serializer};
use std::{
    collections::VecDeque,
    fmt::Write as _,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_RECORDS: usize = 32_768;

#[derive(Clone, Copy, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq, serde::Deserialize))]
#[serde(rename_all = "snake_case")]
pub(super) enum WireEvent {
    Opening,
    Opened,
    OpenFailed,
    Tx,
    Rx,
    WriteFailed,
    ReadFailed,
    Disconnected,
    DriverStalled,
    Closing,
    Closed,
    InvalidWriteCount,
    InvalidReadCount,
}

#[derive(Serialize)]
struct WireRecord {
    session: u64,
    transport: &'static str,
    started_unix_ms: u64,
    elapsed_ms: u64,
    event: WireEvent,
    #[serde(serialize_with = "serialize_hex")]
    bytes_hex: Vec<u8>,
    redacted_bytes: usize,
}

fn serialize_hex<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    serializer.serialize_str(&hex)
}

#[derive(Serialize)]
pub struct WireSnapshot {
    schema: u32,
    captured_bytes: usize,
    evicted_bytes: u64,
    evicted_records: u64,
    records: Vec<Arc<WireRecord>>,
}

#[derive(Default)]
struct State {
    next_session: u64,
    captured_bytes: usize,
    evicted_bytes: u64,
    evicted_records: u64,
    records: VecDeque<Arc<WireRecord>>,
}

#[derive(Clone, Default)]
pub struct WireJournal(Arc<Mutex<State>>);

impl WireJournal {
    pub(super) fn start(&self, transport: &'static str) -> WireSession {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.next_session += 1;
        WireSession {
            journal: self.clone(),
            mask: Default::default(),
            id: state.next_session,
            transport,
            started: Instant::now(),
            started_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        }
    }

    pub fn has_records(&self) -> bool {
        !self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .records
            .is_empty()
    }

    pub fn snapshot(&self) -> Option<WireSnapshot> {
        let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        (!state.records.is_empty()).then(|| WireSnapshot {
            schema: 1,
            captured_bytes: state.captured_bytes,
            evicted_bytes: state.evicted_bytes,
            evicted_records: state.evicted_records,
            records: state.records.iter().cloned().collect(),
        })
    }
}

#[derive(Clone)]
pub(super) struct WireSession {
    journal: WireJournal,
    mask: Arc<Mutex<super::controller_text::FeedbackMask>>,
    id: u64,
    transport: &'static str,
    started: Instant,
    started_unix_ms: u64,
}

impl WireSession {
    pub(super) fn record(&self, event: WireEvent, bytes: &[u8]) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        let omitted = bytes.len().saturating_sub(MAX_BYTES);
        let mut bytes_hex = bytes[omitted..].to_vec();
        let redacted_bytes = if matches!(event, WireEvent::Rx) {
            let mut mask = self.mask.lock().unwrap_or_else(|e| e.into_inner());
            if omitted > 0 {
                // Even a truncated read can start inside a message.
                for part in bytes[..omitted].chunks(512) {
                    mask.redact(&mut part.to_vec());
                }
            }
            mask.redact(&mut bytes_hex)
        } else {
            0
        };
        let count = bytes_hex.len();
        let record = Arc::new(WireRecord {
            session: self.id,
            transport: self.transport,
            started_unix_ms: self.started_unix_ms,
            elapsed_ms,
            event,
            bytes_hex,
            redacted_bytes,
        });
        let mut state = self
            .journal
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while state.records.len() >= MAX_RECORDS || state.captured_bytes + count > MAX_BYTES {
            let removed = state.records.pop_front().expect("journal limit exceeded");
            state.captured_bytes -= removed.bytes_hex.len();
            state.evicted_bytes += removed.bytes_hex.len() as u64;
            state.evicted_records += 1;
        }
        state.evicted_bytes += omitted as u64;
        state.captured_bytes += count;
        state.records.push_back(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_journal_keeps_recent_bytes_and_reports_evictions_at_both_limits() {
        let journal = WireJournal::default();
        assert!(journal.snapshot().is_none());
        let session = journal.start("virtual");
        session.record(WireEvent::Rx, &vec![0; MAX_BYTES]);
        session.record(WireEvent::Tx, b"?");
        let snapshot = journal.snapshot().unwrap();
        assert_eq!(snapshot.captured_bytes, 1);
        assert_eq!(snapshot.evicted_bytes, MAX_BYTES as u64);
        assert_eq!(snapshot.evicted_records, 1);
        for _ in 0..MAX_RECORDS {
            session.record(WireEvent::Rx, b"ok");
        }
        let latest = journal.snapshot().unwrap();
        assert_eq!(latest.records.len(), MAX_RECORDS);
        assert_eq!(latest.captured_bytes, 2 * MAX_RECORDS);
        assert_eq!(latest.evicted_records, 2);
        assert_eq!(latest.evicted_bytes, MAX_BYTES as u64 + 1);
        assert_eq!(snapshot.records[0].bytes_hex, b"?");
    }
}

#[test]
fn feedback804_journal_redacts_rx_across_writes_and_session_clones() {
    let journal = WireJournal::default();
    let a = journal.start("virtual");
    let b = journal.start("virtual");
    a.record(WireEvent::Rx, b"[MS");
    a.record(WireEvent::Tx, b"$$\n");
    a.clone().record(WireEvent::Rx, b"G:Mode=AP:SSDI=private");
    b.record(WireEvent::Rx, b"$30=1000\n");
    a.record(WireEvent::Rx, b":IP=1.2.3.4]\r\nALARM:1\r\n");
    let snapshot = journal.snapshot().unwrap();
    let r = &snapshot.records;
    assert_eq!(r[1].bytes_hex, b"$$\n");
    assert_eq!(r[3].bytes_hex, b"$30=1000\n");
    assert!(!r[2].bytes_hex.ends_with(b"private"));
    assert!(!r[4].bytes_hex.starts_with(b":IP=1.2.3.4"));
    assert!(r[4].bytes_hex.ends_with(b"ALARM:1\r\n"));
}

#[cfg(test)]
#[test]
fn nova825_journal_does_not_expose_metadata_or_lose_the_next_alarm() {
    let journal = WireJournal::default();
    let session = journal.start("virtual");
    for byte in b"FF F1 c2VjcmV0\r\nFF LD 1\r\n" {
        session.record(WireEvent::Rx, &[*byte]);
    }
    let bytes: Vec<_> = journal
        .snapshot()
        .unwrap()
        .records
        .iter()
        .flat_map(|e| e.bytes_hex.iter().copied())
        .collect();
    assert_eq!(bytes, b"FF F1 ********\r\nFF LD 1\r\n");
}
