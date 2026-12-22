//! Bounded memory-only capture of the initial read-only handshake.
mod technical;
use super::{MachineTransport, TransportPoll};
use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: usize = 64 * 1024;
const MAX_RECORDS: usize = 256;

#[derive(Clone, Debug, Serialize)]
pub struct ConnectionRecord {
    pub elapsed_ms: u64,
    pub direction: &'static str,
    pub bytes_hex: String,
    pub text: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionSnapshot {
    pub schema: u32,
    pub transport: &'static str,
    pub started_unix_ms: u64,
    pub outcome: String,
    pub records: Vec<ConnectionRecord>,
    pub captured_bytes: usize,
    pub dropped_bytes: usize,
    pub redacted_bytes: usize,
}
struct State {
    consumed: Arc<std::sync::atomic::AtomicUsize>,
    trace: technical::Trace,
    started: Instant,
    snapshot: ConnectionSnapshot,
    mask: super::controller_text::FeedbackMask,
}
#[derive(Clone)]
pub struct ConnectionCapture(Arc<Mutex<State>>, Option<(String, String)>);
impl Default for ConnectionCapture {
    fn default() -> Self {
        Self::new()
    }
}
impl ConnectionCapture {
    pub fn new() -> Self {
        Self(
            Arc::new(Mutex::new(State {
                started: Instant::now(),
                consumed: Default::default(),
                trace: Default::default(),
                mask: Default::default(),
                snapshot: ConnectionSnapshot {
                    schema: 1,
                    transport: "serial",
                    started_unix_ms: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    outcome: "observing".into(),
                    records: vec![],
                    captured_bytes: 0,
                    dropped_bytes: 0,
                    redacted_bytes: 0,
                },
            })),
            None,
        )
    }
    pub(crate) fn read_only_probe(&self) -> Option<Self> {
        let identity = self.0.lock().ok()?.trace.probe_identity()?;
        Some(Self(Self::new().0, Some(identity)))
    }
    pub(super) fn expected_build(&self) -> Option<(String, String)> {
        self.1.clone()
    }
    pub(crate) fn is_probe(&self) -> bool {
        self.1.is_some()
    }
    pub(super) fn mark_simulator(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.snapshot.transport = "virtual";
        }
    }
    pub(super) fn cursor(&self) -> Option<Arc<std::sync::atomic::AtomicUsize>> {
        self.0.lock().ok().map(|s| s.consumed.clone())
    }
    pub(crate) fn technical(&self) -> Option<serde_json::Value> {
        self.0
            .lock()
            .ok()
            .filter(|s| s.snapshot.captured_bytes > 0)
            .map(|s| {
                let mut trace = s.trace.export();
                trace["rx_consumed"] = s.consumed.load(std::sync::atomic::Ordering::Relaxed).into();
                trace
            })
    }
    pub fn snapshot(&self) -> Option<ConnectionSnapshot> {
        self.0.lock().ok().map(|s| s.snapshot.clone())
    }
    pub(super) fn finish(&self, outcome: &str) {
        if let Ok(mut state) = self.0.lock() {
            state.snapshot.outcome = outcome.into();
        }
    }
    #[cfg(test)]
    pub(crate) fn fixture(&self, direction: &'static str, bytes: &[u8]) {
        self.record(direction, bytes);
    }
    fn record(&self, direction: &'static str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Ok(mut state) = self.0.lock() {
            let elapsed_ms = state.started.elapsed().as_millis() as u64;
            let State {
                snapshot: s,
                mask,
                trace,
                ..
            } = &mut *state;
            if s.outcome != "observing" {
                return;
            }
            trace.append(elapsed_ms, direction, bytes);
            let merge =
                s.dropped_bytes == 0 && s.records.last().is_some_and(|r| r.direction == direction);
            let count = if s.records.len() >= MAX_RECORDS && !merge {
                0
            } else {
                bytes.len().min(MAX_BYTES - s.captured_bytes)
            };
            s.dropped_bytes = s.dropped_bytes.saturating_add(bytes.len() - count);
            if count == 0 {
                return;
            }
            let mut bytes = bytes[..count].to_vec();
            if direction == "rx" {
                s.redacted_bytes += mask.redact(&mut bytes);
            }
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let text: String = bytes
                .iter()
                .flat_map(|b| std::ascii::escape_default(*b))
                .map(char::from)
                .collect();
            if merge {
                let last = s.records.last_mut().unwrap();
                last.bytes_hex.push_str(&hex);
                last.text.push_str(&text);
            } else {
                s.records.push(ConnectionRecord {
                    elapsed_ms,
                    direction,
                    bytes_hex: hex,
                    text,
                });
            }
            s.captured_bytes += count;
        }
    }
}

pub(super) struct ObservationTransport<'a, T> {
    inner: &'a mut T,
    capture: Option<ConnectionCapture>,
    pub transport_failed: bool,
}
impl<'a, T> ObservationTransport<'a, T> {
    pub(super) fn new(inner: &'a mut T, capture: Option<ConnectionCapture>) -> Self {
        Self {
            inner,
            capture,
            transport_failed: false,
        }
    }
}
impl<T: MachineTransport> MachineTransport for ObservationTransport<'_, T> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.write_with_cause(bytes).map_err(|cause| cause.text)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        self.read_with_cause(bytes).map_err(|cause| cause.text)
    }
    fn write_with_cause(&mut self, bytes: &[u8]) -> Result<usize, super::Cause> {
        let result = self.inner.write_with_cause(bytes);
        self.transport_failed |=
            result.as_ref().is_err() || matches!(result, Ok(count) if count > bytes.len());
        if let (Some(capture), Ok(count)) = (&self.capture, &result) {
            if *count <= bytes.len() {
                capture.record("tx", &bytes[..*count]);
            }
        }
        result
    }
    fn read_with_cause(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, super::Cause> {
        let result = self.inner.read_with_cause(bytes);
        self.transport_failed |= result.as_ref().is_err()
            || matches!(result, Ok(TransportPoll::Disconnected))
            || matches!(result, Ok(TransportPoll::Read(count)) if count > bytes.len());
        if let (Some(capture), Ok(TransportPoll::Read(count))) = (&self.capture, &result) {
            if *count <= bytes.len() {
                capture.record("rx", &bytes[..*count]);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct FaultTransport {
        writes: usize,
        reads: usize,
    }
    impl MachineTransport for FaultTransport {
        fn write(&mut self, _: &[u8]) -> Result<usize, String> {
            self.writes += 1;
            if self.writes > 2 {
                Err("write failure".into())
            } else {
                Ok(1)
            }
        }
        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            self.reads += 1;
            match self.reads {
                1 => {
                    bytes[0] = 0xff;
                    Ok(TransportPoll::Read(1))
                }
                2 => Ok(TransportPoll::NoData),
                _ => Err("read failure".into()),
            }
        }
    }
    #[test]
    fn partial_writes_and_read_failures_preserve_exact_io_without_extra_calls() {
        let capture = ConnectionCapture::new();
        let mut inner = FaultTransport {
            writes: 0,
            reads: 0,
        };
        let mut transport = ObservationTransport::new(&mut inner, Some(capture.clone()));
        assert_eq!(transport.write(b"$I").unwrap(), 1);
        assert_eq!(transport.write(b"I").unwrap(), 1);
        assert_eq!(
            transport.write(b"not accepted").unwrap_err(),
            "write failure"
        );
        let mut bytes = [0; 10];
        assert!(matches!(
            transport.read(&mut bytes).unwrap(),
            TransportPoll::Read(1)
        ));
        assert!(matches!(
            transport.read(&mut bytes).unwrap(),
            TransportPoll::NoData
        ));
        assert_eq!(transport.read(&mut bytes).unwrap_err(), "read failure");
        assert_eq!(inner.writes, 3);
        assert_eq!(inner.reads, 3);
        let snapshot = capture.snapshot().unwrap();
        assert_eq!(snapshot.captured_bytes, 3);
        assert_eq!(snapshot.records.len(), 2);
        assert_eq!(snapshot.records[0].bytes_hex, "2449");
        assert_eq!(snapshot.records[1].bytes_hex, "ff");
    }
    #[test]
    fn byte_and_record_budgets_report_loss_without_erasing_original_bytes() {
        let capture = ConnectionCapture::new();
        capture.record("rx", &vec![0xff; MAX_BYTES + 17]);
        let snapshot = capture.snapshot().unwrap();
        assert_eq!(snapshot.captured_bytes, MAX_BYTES);
        assert_eq!(snapshot.dropped_bytes, 17);
        assert_eq!(snapshot.records[0].bytes_hex, "ff".repeat(MAX_BYTES));
        capture.record("rx", b"later");
        assert_eq!(capture.snapshot().unwrap().dropped_bytes, 22);
        let capture = ConnectionCapture::new();
        for i in 0..MAX_RECORDS + 3 {
            capture.record(if i % 2 == 0 { "rx" } else { "tx" }, b"x");
        }
        let snapshot = capture.snapshot().unwrap();
        assert_eq!(snapshot.records.len(), MAX_RECORDS);
        assert_eq!(snapshot.dropped_bytes, 3);
    }
    #[test]
    fn completed_capture_and_frozen_snapshot_do_not_admit_later_job_data() {
        let capture = ConnectionCapture::new();
        capture.record("rx", b"[G54:nan,0,0]\r\n\xff");
        let snapshot = capture.snapshot().unwrap();
        capture.finish("observation_failed");
        capture.record("tx", b"PRIVATE JOB DATA");
        let final_snapshot = capture.snapshot().unwrap();
        assert_eq!(snapshot.records[0].text, "[G54:nan,0,0]\\r\\n\\xff");
        assert_eq!(
            snapshot.records[0].bytes_hex,
            "5b4735343a6e616e2c302c305d0d0aff"
        );
        assert_eq!(final_snapshot.captured_bytes, snapshot.captured_bytes);
        assert_eq!(snapshot.outcome, "observing");
        assert_eq!(final_snapshot.outcome, "observation_failed");
    }
}

#[test]
fn feedback804_capture_masks_message_payload_even_across_chunks() {
    let c = ConnectionCapture::new();
    for b in b"[MSG:Mode=AP:SSDI=secret:IP=1.2.3.4]\r\n$30=1000\r\n" {
        c.record("rx", &[*b]);
        let s = c.snapshot().unwrap();
        assert!(!s.records[0].text.contains("secret"));
        assert!(!s.records[0].bytes_hex.contains("736563726574"));
    }
    let s = c.snapshot().unwrap();
    assert!(s.records[0].text.contains("[MSG:"));
    assert!(s.records[0].text.contains("$30=1000"));
}

#[cfg(test)]
#[test]
fn nova825_capture_masks_metadata_across_reads_and_interleaved_tx() {
    let source = b"FF F1 c2VjcmV0\r\nFF F2 c2VjcmV0\nFF AL L2 1\r\nok\n";
    for split in 0..=source.len() {
        let cap = ConnectionCapture::new();
        cap.record("rx", &source[..split]);
        cap.record("tx", b"?");
        cap.record("rx", &source[split..]);
        let s = cap.snapshot().unwrap();
        let rx: Vec<_> = s.records.iter().filter(|r| r.direction == "rx").collect();
        let text: String = rx.iter().map(|r| r.text.as_str()).collect();
        let hex: String = rx.iter().map(|r| r.bytes_hex.as_str()).collect();
        assert!(!text.contains("c2VjcmV0") && !hex.contains("6332566a636d5630"));
        assert!(text.contains("FF AL L2 1") && text.contains("ok"));
        assert_eq!(s.redacted_bytes, 16);
    }
}

#[test]
fn compat827_replay_preserves_reads_and_filters_secrets_before_encoding() {
    let c = ConnectionCapture::new();
    let input=b"[V4.00(8M.H35.20230512)]\r\n[MSG:Mode=AP:SSDI=myhome:IP=1.2.3.4:MAC=12-34-56-78-90-AB]\r\n[MSG:Using machine:TTS-20 PRO]\npassword:secret\ntoken=private\nFF F1 private\nAA:BB:CC:DD:EE:FF\n";
    for (i, b) in input.iter().enumerate() {
        c.record("rx", &[*b]);
        if i == 45 {
            c.record("tx", b"?")
        }
    }
    let trace = c.technical().unwrap();
    let blocks = trace["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), input.len() + 1);
    let joined = blocks
        .iter()
        .filter(|v| v[1] == "rx")
        .map(|v| u8::from_str_radix(v[2].as_str().unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    let text = String::from_utf8(joined).unwrap();
    assert_eq!(text.len(), input.len());
    for secret in ["myhome", "12-34", "secret", "private", "AA:BB"] {
        assert!(!text.contains(secret), "{text}");
    }
    assert!(
        text.contains("V4.00") && text.contains("Using machine:TTS") && text.contains("1.2.3.4")
    );
}
