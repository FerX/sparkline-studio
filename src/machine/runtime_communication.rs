//! Observe driver-call latency without waiting on or pretending to interrupt I/O.
use super::{Cause, Command, MachineTransport, TransportPoll, WireEvent, WorkerControls};
use crate::machine::{CommunicationIssue, PortError};
use std::{
    collections::HashSet,
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

const STALLED: &str = "Machine communication call stalled: ";
#[cfg(debug_assertions)]
static VIRTUAL_DELAY_USED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Open,
    Read,
    Write,
    Close,
}
impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Read => "read",
            Self::Write => "write",
            Self::Close => "close",
        }
    }
    fn budget(self) -> Duration {
        Duration::from_secs(if self == Self::Open { 10 } else { 3 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AbortKind {
    Reset,
    JogCancel,
}

struct Call {
    operation: Operation,
    began: Instant,
    abort: Option<AbortKind>,
    abort_after_failure: bool,
}
struct Failure {
    operation: Operation,
    outcome: Option<String>,
    abort_outcome: Option<String>,
}

pub(super) struct StallReport {
    pub(super) message: String,
    pub(super) port_released: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DisconnectRequest {
    #[default]
    None,
    Queued,
    Confirmed,
}

#[derive(Default)]
struct State {
    active: Option<Call>,
    failure: Option<Failure>,
    worker_alive: Option<bool>,
    abort_permitted: Option<AbortKind>,
    abort_spent: bool,
    disconnect: DisconnectRequest,
    earlier_cause: Option<String>,
    #[cfg(test)]
    fixture_worker: Option<std::thread::JoinHandle<()>>,
}
impl State {
    fn observe(&mut self) {
        if self.failure.is_none() {
            if let Some(call) = self
                .active
                .as_ref()
                .filter(|call| call.began.elapsed() >= call.operation.budget())
            {
                self.abort_spent |= call.abort.is_some();
                self.failure = Some(Failure {
                    operation: call.operation,
                    outcome: None,
                    abort_outcome: None,
                });
            }
        }
    }
    fn stall_report(&self) -> Option<StallReport> {
        let failure = self.failure.as_ref()?;
        let port_released = self.worker_alive == Some(false);
        let mut message = format!(
            "{STALLED}{} exceeded {} ms; controller state and physical Stop are unverified",
            failure.operation.name(),
            failure.operation.budget().as_millis()
        );
        if let Some(outcome) = &failure.outcome {
            message.push_str(&format!("; late call outcome: {outcome}"));
        }
        if let Some(outcome) = &failure.abort_outcome {
            message.push_str(&format!("; existing abort attempt: {outcome}"));
        }
        if let Some(cause) = &self.earlier_cause {
            message.push_str(&format!("; earlier cause: {cause}"));
        }
        let mut report = StallReport {
            message,
            port_released,
        };
        report.message.push_str(if report.port_released {
            "; communication worker exited; explicit reconnect required"
        } else {
            "; communication worker still owns the port; reconnect unavailable"
        });
        Some(report)
    }

    fn message(&self) -> Option<String> {
        self.stall_report().map(|report| report.message)
    }
}

#[derive(Clone, Default)]
pub(super) struct Watch(Arc<Mutex<State>>);
impl Watch {
    pub(super) fn failure(&self) -> Option<String> {
        self.stall_report().map(|report| report.message)
    }

    pub(super) fn stall_report(&self) -> Option<StallReport> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.observe();
        state.stall_report()
    }
    pub(super) fn worker_alive(&self) -> Option<bool> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker_alive
    }
    pub(super) fn begin(
        &self,
        operation: Operation,
        abort: Option<AbortKind>,
    ) -> Result<(), String> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.observe();
        if state.active.is_some() {
            return Err(state
                .message()
                .unwrap_or_else(|| "Communication operation is already active".into()));
        }
        let abort_after_failure = state.failure.is_some();
        if abort_after_failure {
            if abort.is_none() || state.abort_permitted != abort || state.abort_spent {
                return Err(state.message().unwrap());
            }
            state.abort_spent = true;
        }
        state.active = Some(Call {
            operation,
            began: Instant::now(),
            abort,
            abort_after_failure,
        });
        Ok(())
    }
    pub(super) fn finish(&self, outcome: impl FnOnce() -> String) -> Result<(), String> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.observe();
        let call = state.active.take();
        if let Some(failure) = &mut state.failure {
            if let Some(call) = call {
                if call.abort_after_failure {
                    failure.abort_outcome = Some(outcome());
                } else if call.operation == failure.operation && failure.outcome.is_none() {
                    failure.outcome = Some(outcome());
                }
            }
        }
        state.message().map_or(Ok(()), Err)
    }
    /// Only an existing typed abort decision may create this scoped permission.
    pub(super) fn permit_abort(&self, kind: AbortKind) -> AbortPermit {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .abort_permitted = Some(kind);
        AbortPermit(self.clone())
    }
    pub(super) fn request_disconnect(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.disconnect == DisconnectRequest::None {
            state.disconnect = DisconnectRequest::Queued;
        }
    }

    // Called by the worker when it chooses to end the session for this request.
    // Transport destruction and lease release still have to finish.
    pub(super) fn confirm_disconnect(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).disconnect = DisconnectRequest::Confirmed;
    }

    pub(super) fn try_command(
        &self,
        commands: &mpsc::Receiver<Command>,
    ) -> Result<Command, mpsc::TryRecvError> {
        let command = commands.try_recv()?;
        if matches!(command, Command::Disconnect) {
            self.confirm_disconnect();
        }
        Ok(command)
    }

    pub(super) fn disconnect_requested(&self) -> bool {
        self.disconnect_request() != DisconnectRequest::None
    }

    pub(super) fn disconnect_request(&self) -> DisconnectRequest {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).disconnect
    }
    pub(super) fn retain_cause(&self, cause: &str) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.earlier_cause.is_none() {
            state.earlier_cause = Some(cause.to_owned());
        }
    }
    pub(super) fn finish_recovery(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.failure.is_none() {
            state.earlier_cause = None;
        }
    }
    fn begin_close(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.observe();
        state.active = Some(Call {
            operation: Operation::Close,
            began: Instant::now(),
            abort: None,
            abort_after_failure: false,
        });
    }
    #[cfg(test)]
    pub(super) fn expire_active(&self) {
        let mut state = self.0.lock().unwrap();
        let call = state.active.as_mut().expect("fixture must be inside I/O");
        call.began -= call.operation.budget() + Duration::from_millis(1);
    }
    #[cfg(test)]
    pub(super) fn retain_fixture_worker(&self, worker: std::thread::JoinHandle<()>) {
        self.0.lock().unwrap().fixture_worker = Some(worker);
    }
    #[cfg(test)]
    pub(super) fn join_fixture_worker(&self) {
        let worker = self.0.lock().unwrap().fixture_worker.take();
        if let Some(worker) = worker {
            worker
                .join()
                .expect("fixture communication worker panicked");
        }
    }
}

pub(super) struct AbortPermit(Watch);
impl Drop for AbortPermit {
    fn drop(&mut self) {
        self.0
             .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .abort_permitted = None;
    }
}

static SERIAL_OWNERS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
pub(super) struct SerialLease(String);
impl SerialLease {
    pub(super) fn acquire(port: &str) -> Result<Self, super::Cause> {
        #[cfg(windows)]
        let key = port.to_ascii_uppercase();
        #[cfg(not(windows))]
        let key = port.to_owned();
        let mut owners = SERIAL_OWNERS
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| "Communication port ownership is unavailable")?;
        if !owners.insert(key.clone()) {
            return Err(super::Cause::communication(
                format!(
                    "Controller port is still owned by the previous communication worker: {port}"
                ),
                super::super::CommunicationIssue::PortOwned,
            ));
        }
        Ok(Self(key))
    }
}
impl Drop for SerialLease {
    fn drop(&mut self) {
        if let Ok(mut owners) = SERIAL_OWNERS.get_or_init(Default::default).lock() {
            owners.remove(&self.0);
        }
    }
}

pub(super) struct WorkerLifetime {
    watch: Watch,
    lease: Option<SerialLease>,
}
impl WorkerLifetime {
    pub(super) fn new(watch: Watch, lease: Option<SerialLease>) -> Self {
        watch
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker_alive = Some(true);
        Self { watch, lease }
    }
}
impl Drop for WorkerLifetime {
    fn drop(&mut self) {
        drop(self.lease.take());
        let mut state = self.watch.0.lock().unwrap_or_else(|e| e.into_inner());
        state.active = None;
        state.worker_alive = Some(false);
    }
}

pub(super) struct MonitoredTransport<T> {
    inner: Option<T>,
    controls: WorkerControls,
    #[cfg(debug_assertions)]
    virtual_read_delay: Option<Duration>,
}
impl<T> MonitoredTransport<T> {
    pub(super) fn new(inner: T, controls: WorkerControls, virtual_link: bool) -> Self {
        #[cfg(not(debug_assertions))]
        let _ = virtual_link;
        Self {
            inner: Some(inner),
            controls,
            #[cfg(debug_assertions)]
            virtual_read_delay: virtual_link
                .then(|| std::env::var("SPARKLINE_VIRTUAL_READ_STALL_MS").ok())
                .flatten()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|ms| (3_100..=30_000).contains(ms))
                .filter(|_| !VIRTUAL_DELAY_USED.swap(true, std::sync::atomic::Ordering::AcqRel))
                .map(Duration::from_millis),
        }
    }
}
impl<T: MachineTransport> MachineTransport for MonitoredTransport<T> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.write_with_cause(bytes).map_err(|cause| cause.text)
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        self.read_with_cause(bytes).map_err(|cause| cause.text)
    }

    fn write_with_cause(&mut self, bytes: &[u8]) -> Result<usize, Cause> {
        if let Err(error) = self.controls.communication.begin(
            Operation::Write,
            match bytes {
                [0x18] => Some(AbortKind::Reset),
                [0x85] => Some(AbortKind::JogCancel),
                _ => None,
            },
        ) {
            self.controls.revoke_communication();
            return Err(Cause::communication(
                error,
                CommunicationIssue::DriverStalled,
            ));
        }
        let result = self.inner.as_mut().unwrap().write(bytes);
        let finished = self.controls.communication.finish(|| match &result {
            Ok(count) => format!("write accepted {count} of {} bytes", bytes.len()),
            Err(error) => format!("write failed: {error}"),
        });
        if finished.is_err() {
            self.controls.revoke_communication();
        }
        match result {
            Ok(count) if count > bytes.len() => {
                self.controls.record_wire(WireEvent::InvalidWriteCount, &[])
            }
            Ok(count) if count > 0 => self.controls.record_wire(WireEvent::Tx, &bytes[..count]),
            Err(_) => self.controls.record_wire(WireEvent::WriteFailed, &[]),
            Ok(_) => {}
        }
        // Accepted bytes remain accepted, including a first partial prefix. The
        // existing actor must account for them before deciding its abort duty.
        result.map_err(|error| {
            let message = format!("Controller port write failed: {error}");
            self.controls.communication.retain_cause(&message);
            Cause::port(message, PortError::Write)
        })
    }
    fn read_with_cause(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, Cause> {
        self.controls
            .require_communication()
            .map_err(|error| Cause::communication(error, CommunicationIssue::DriverStalled))?;
        self.controls
            .communication
            .begin(Operation::Read, None)
            .map_err(|error| Cause::communication(error, CommunicationIssue::DriverStalled))?;
        #[cfg(debug_assertions)]
        if let Some(delay) = self.virtual_read_delay.take() {
            std::thread::sleep(delay);
        }
        let result = self.inner.as_mut().unwrap().read(bytes).map_err(|error| {
            let message = format!("Controller port read failed: {error}");
            self.controls.communication.retain_cause(&message);
            Cause::port(message, PortError::Read)
        });
        let finished = self.controls.communication.finish(|| match &result {
            Ok(value) => format!("read returned {value:?}"),
            Err(error) => format!("read failed: {error}"),
        });
        match result {
            Ok(TransportPoll::Read(count)) if count > bytes.len() => {
                self.controls.record_wire(WireEvent::InvalidReadCount, &[])
            }
            Ok(TransportPoll::Read(count)) if count > 0 => {
                self.controls.record_wire(WireEvent::Rx, &bytes[..count])
            }
            Ok(TransportPoll::Disconnected) => {
                self.controls.record_wire(WireEvent::Disconnected, &[])
            }
            Err(_) => self.controls.record_wire(WireEvent::ReadFailed, &[]),
            Ok(_) => {}
        }
        if let Err(error) = finished {
            self.controls.revoke_communication();
            return Err(Cause::communication(
                error,
                CommunicationIssue::DriverStalled,
            ));
        }
        result
    }
}
impl<T> Drop for MonitoredTransport<T> {
    fn drop(&mut self) {
        self.controls.communication.begin_close();
        self.controls.record_wire(WireEvent::Closing, &[]);
        // A normal field would be dropped AFTER this method, outside the watch.
        drop(self.inner.take());
        let _ = self
            .controls
            .communication
            .finish(|| "transport destruction returned".into());
        self.controls.record_wire(WireEvent::Closed, &[]);
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use crate::machine::WireJournal;

    struct PartialIo;

    impl MachineTransport for PartialIo {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            if bytes == b"fail" {
                Err("private driver error".into())
            } else {
                Ok(2)
            }
        }

        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            buffer[..4].copy_from_slice(b"ok\r\n");
            Ok(TransportPoll::Read(4))
        }
    }

    #[test]
    fn wire_trace_contains_accepted_prefix_and_typed_failure_without_driver_text() {
        let journal = WireJournal::default();
        let controls = WorkerControls {
            wire: Some(journal.start("virtual")),
            ..Default::default()
        };
        let mut transport = MonitoredTransport::new(PartialIo, controls, false);
        assert_eq!(transport.write(b"$I\n").unwrap(), 2);
        assert_eq!(transport.read(&mut [0; 8]).unwrap(), TransportPoll::Read(4));
        assert!(transport.write(b"fail").is_err());
        drop(transport);

        let report = serde_json::to_value(journal.snapshot().unwrap()).unwrap();
        let records = report["records"].as_array().unwrap();
        assert_eq!(records[0]["event"], "tx");
        assert_eq!(records[0]["bytes_hex"], "2449");
        assert_eq!(records[1]["event"], "rx");
        assert_eq!(records[1]["bytes_hex"], "6f6b0d0a");
        assert_eq!(records[2]["event"], "write_failed");
        assert_eq!(records[2]["bytes_hex"], "");
        assert!(!report.to_string().contains("private driver error"));
        assert_eq!(records.last().unwrap()["event"], "closed");
    }
}
