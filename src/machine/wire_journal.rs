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
    id: u64,
    transport: &'static str,
    started: Instant,
    started_unix_ms: u64,
}

impl WireSession {
    pub(super) fn record(&self, event: WireEvent, bytes: &[u8]) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        let omitted = bytes.len().saturating_sub(MAX_BYTES);
        let bytes = &bytes[omitted..];
        let record = Arc::new(WireRecord {
            session: self.id,
            transport: self.transport,
            started_unix_ms: self.started_unix_ms,
            elapsed_ms,
            event,
            bytes_hex: bytes.to_vec(),
        });
        let mut state = self
            .journal
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while state.records.len() >= MAX_RECORDS || state.captured_bytes + bytes.len() > MAX_BYTES {
            let removed = state.records.pop_front().expect("journal limit exceeded");
            state.captured_bytes -= removed.bytes_hex.len();
            state.evicted_bytes += removed.bytes_hex.len() as u64;
            state.evicted_records += 1;
        }
        state.evicted_bytes += omitted as u64;
        state.captured_bytes += bytes.len();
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
