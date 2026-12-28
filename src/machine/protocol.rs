use super::automation::{Event, Run};
use super::cause::{Cause, ControllerCode};
use super::controller_text::{self, Message, Residue};
use super::coordinates::{
    coordinate_report_present, standalone_work_position, CoordinateObservation, CoordinateTracker,
};
use super::{
    ControllerDialect, DirectFrame, LowPowerFrame, MachineProfile, ProgramCursor, ProgramSource,
};
use std::{
    collections::VecDeque,
    sync::{atomic::AtomicBool, Arc},
};

const RX_CREDIT: usize = 127;
const MAX_RESPONSE_LINE: usize = 512;
const MAX_DIAGNOSTIC_RECORDS: usize = 512;
const MAX_DIAGNOSTIC_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct ExecutionSnapshot {
    pub plan_id: String,
    pub program_sha256: String,
    pub program: ProgramSource,
    pub(crate) automation: Option<Run>,
    end_check: Option<Arc<EndCheck>>,
}

#[derive(Clone, Copy, Debug)]
struct EndCheck {
    target_um: [i32; 2],
    jog_start: Option<CoordinateObservation>,
}

impl ExecutionSnapshot {
    pub(crate) fn with_plan_end(mut self, target_um: [i32; 2]) -> Self {
        self.end_check = Some(Arc::new(EndCheck {
            target_um,
            jog_start: None,
        }));
        self
    }

    pub(super) fn with_jog_end(
        mut self,
        target_um: [i32; 2],
        start: CoordinateObservation,
    ) -> Self {
        self.end_check = Some(Arc::new(EndCheck {
            target_um,
            jog_start: Some(start),
        }));
        self
    }

    pub fn new(plan_id: String, bytes: Arc<Vec<u8>>) -> Result<Self, String> {
        Self::new_cancellable(plan_id, bytes, &AtomicBool::new(false))
    }

    pub fn new_cancellable(
        plan_id: String,
        bytes: Arc<Vec<u8>>,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        if plan_id.len() != 64 || !plan_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Source plan ID must be a 64-digit hexadecimal digest".into());
        }
        let program = ProgramSource::admit(bytes, cancel)?;
        Self::from_program(plan_id, program)
    }

    pub(crate) fn from_program(plan_id: String, program: ProgramSource) -> Result<Self, String> {
        if plan_id.len() != 64 || !plan_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Source plan ID must be a 64-digit hexadecimal digest".into());
        }
        let program_sha256 = program.metadata().sha256.clone();
        Ok(Self {
            plan_id: plan_id.to_ascii_lowercase(),
            program_sha256,
            program,
            automation: None,
            end_check: None,
        })
    }

    pub fn from_bytes(bytes: Arc<Vec<u8>>) -> Result<Self, String> {
        let program = ProgramSource::admit(bytes, &AtomicBool::new(false))?;
        let plan_id = program.metadata().sha256.clone();
        Ok(Self {
            program_sha256: plan_id.clone(),
            plan_id,
            program,
            automation: None,
            end_check: None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportPoll {
    NoData,
    Read(usize),
    Disconnected,
}

pub trait MachineTransport {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String>;
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String>;

    fn write_with_cause(&mut self, bytes: &[u8]) -> Result<usize, Cause> {
        self.write(bytes)
            .map_err(|error| Cause::port(error, super::PortError::Write))
    }

    fn read_with_cause(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, Cause> {
        self.read(buffer)
            .map_err(|error| Cause::port(error, super::PortError::Read))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Ready,
    Running,
    HoldRequested,
    Holding,
    Stopping,
    Complete,
    Alarm,
    Uncertain,
    Error,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteKind {
    Ordinary,
    Realtime,
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWrite {
    pub kind: WriteKind,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub total_lines: usize,
    pub fully_written_lines: usize,
    pub acknowledged_lines: usize,
    pub reserved_rx_bytes: usize,
}

#[derive(Clone, Debug)]
struct InFlightLine {
    bytes: usize,
    dwell_ms: u64,
}

#[derive(Clone, Debug)]
struct CurrentLine {
    bytes: Vec<u8>,
    written: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectFramePhase {
    Approach,
    EntryBarrier,
    Remainder,
}

struct DirectFrameState {
    frame: DirectFrame,
    phase: DirectFramePhase,
}

struct LowPowerFrameState {
    frame: LowPowerFrame,
    phase: DirectFramePhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResumePhase {
    Queued,
    AwaitQuery,
    AwaitStatus,
}

enum StopRecovery {
    AwaitHold,
    AwaitReset {
        held: Option<CoordinateObservation>,
        written: bool,
    },
    ResetObserved {
        held: Option<CoordinateObservation>,
    },
}

/// Without a banner, only a status query written this long after the reset
/// proves that the restarted controller is answering.
const NO_BANNER_PROOF_MS: u64 = 1_000;
/// A restarting controller may drop one status query; ask again after this.
const RESET_QUERY_RETRY_MS: u64 = 1_000;

/// A status query unanswered this long is repeated. The original query stays
/// outstanding, so its deadline and every proof bound to it are unchanged.
const STATUS_RETRY_MS: u64 = 1_000;
const STATUS_RETRY_LIMIT: u8 = 3;
/// After a report that followed a repeat, no new query is written for this
/// long: a duplicate report then arrives while nothing is outstanding.
const STATUS_QUIET_MS: u64 = 250;
/// Status cadence while a Frame waits for the idle proof after its approach.
/// A non-idle reply used to re-query at once, at the read-loop rate.
const ENTRY_BARRIER_POLL_MS: u64 = 125;
/// Upper bound of writes in one transport poll; receive credit bounds the bytes.
const MAX_WRITES_PER_POLL: usize = 16;

const WORK_MODAL_LINE: &[u8] = b"G21 G17 G90 G94 G54 G40 G49 G92.1\n";

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkOffsetBarrier {
    Prefix,
    AwaitAck,
    Drain(u64),
    Confirm { since: u64, polls: u8 },
}

/// Receive credit for this controller. Only upstream GRBL builds that report
/// one of the larger buffer sizes known from the field get more than the
/// default; a ring buffer of N bytes holds N - 1. Every other dialect and
/// every other reported size keeps the 127-byte bound.
fn observed_rx_credit(observation: &super::ControllerObservation) -> usize {
    match (
        observation.detected_firmware(),
        observation.build.rx_buffer_bytes,
    ) {
        (Some(dialect), Some(bytes @ 254..=256))
            if dialect.spec().extended_rx_credit && observation.build.vendor_notice.is_none() =>
        {
            bytes as usize - 1
        }
        _ => RX_CREDIT,
    }
}

fn harmless_prefix(line: &[u8]) -> bool {
    matches!(line, b"M5\n" | b"S0\n")
        || line
            .strip_prefix(b"(")
            .and_then(|comment| comment.strip_suffix(b")\n"))
            .is_some_and(|comment| !comment.iter().any(|b| matches!(b, b'(' | b')')))
}

#[derive(Default)]
struct ActionBarrier {
    initial_off: bool,
    waiting_idle: bool,
    ready: bool,
    sent: bool,
    await_ack: bool,
}

pub struct GrblSession {
    actions: ActionBarrier,
    profile: MachineProfile,
    detected_firmware: Option<ControllerDialect>,
    state: SessionState,
    snapshot: Option<ExecutionSnapshot>,
    direct_frame: Option<DirectFrameState>,
    low_power_frame: Option<LowPowerFrameState>,
    powered_reset_required: bool,
    program_cursor: Option<ProgramCursor>,
    staged_line: Option<Vec<u8>>,
    current: Option<CurrentLine>,
    in_flight: VecDeque<InFlightLine>,
    reserved_rx_bytes: usize,
    total_lines: usize,
    written_lines: usize,
    acknowledged_lines: usize,
    realtime: VecDeque<u8>,
    status_pending: bool,
    status_barrier_armed: bool,
    receive_buffer: Vec<u8>,
    timeout_ms: u64,
    last_progress_ms: u64,
    last_status_query_ms: Option<u64>,
    status_outstanding_since: Option<u64>,
    last_ack_or_motion_ms: u64,
    control_transition_ms: Option<u64>,
    resume_phase: Option<ResumePhase>,
    any_job_byte_written: bool,
    drain_before_retry: bool,
    reviewed_coordinates: Option<super::daily_admission::ReviewedCoordinates>,
    record_crs: u8,
    double_crlf: bool,
    boot_prefix_since_ms: Option<u64>,
    fragment_since_ms: Option<u64>,
    terminal_idle: bool,
    ambiguous_position_tail: bool,
    fault_reset_taken: bool,
    ordinary_reset_required: bool,
    fault: Option<Cause>,
    extension_blocked: bool,
    extension_since_ms: Option<u64>,
    work_position_mm: Option<[f64; 2]>,
    work_position_observed_ms: Option<u64>,
    coordinates: CoordinateTracker,
    recovered_wco: Option<[f64; 3]>,
    cv50_work_offset: bool,
    awaiting_position_wco: bool,
    work_offset_barrier: Option<WorkOffsetBarrier>,
    diagnostic_mode: bool,
    query_completed: bool,
    idle_messages: VecDeque<String>,
    idle_message_bytes: usize,
    idle_messages_dropped: u64,
    diagnostic_revision: u64,
    diagnostic_records: VecDeque<String>,
    diagnostic_bytes: usize,
    capture_next_status: bool,
    execution_trace: VecDeque<String>,
    frame_position_tolerance_um: [u32; 2],
    stop_recovery: Option<StopRecovery>,
    reset_sent_ms: Option<u64>,
    reset_residue: Residue,
    discarding_record: bool,
    status_retries: u8,
    status_retry_ms: Option<u64>,
    status_retry_pending: bool,
    status_quiet_until_ms: Option<u64>,
    idle_residue: Residue,
    damaged_status_reports: u8,
    stream_activity: bool,
    rx_credit: usize,
}

impl GrblSession {
    pub fn new(profile: MachineProfile, timeout_ms: u64) -> Result<Self, String> {
        profile.validate()?;
        if timeout_ms == 0 {
            return Err("Protocol timeout must be positive".into());
        }
        Ok(Self {
            profile,
            detected_firmware: None,
            state: SessionState::Ready,
            snapshot: None,
            actions: ActionBarrier::default(),
            direct_frame: None,
            low_power_frame: None,
            powered_reset_required: false,
            program_cursor: None,
            staged_line: None,
            current: None,
            in_flight: VecDeque::new(),
            reserved_rx_bytes: 0,
            total_lines: 0,
            written_lines: 0,
            acknowledged_lines: 0,
            realtime: VecDeque::new(),
            status_pending: false,
            status_barrier_armed: false,
            receive_buffer: vec![],
            timeout_ms,
            last_progress_ms: 0,
            last_status_query_ms: None,
            status_outstanding_since: None,
            last_ack_or_motion_ms: 0,
            control_transition_ms: None,
            resume_phase: None,
            any_job_byte_written: false,
            drain_before_retry: false,
            reviewed_coordinates: None,
            record_crs: 0,
            double_crlf: false,
            boot_prefix_since_ms: None,
            fragment_since_ms: None,
            terminal_idle: false,
            ambiguous_position_tail: false,
            fault_reset_taken: false,
            ordinary_reset_required: false,
            fault: None,
            extension_blocked: false,
            extension_since_ms: None,
            work_position_mm: None,
            work_position_observed_ms: None,
            coordinates: CoordinateTracker::default(),
            recovered_wco: None,
            cv50_work_offset: false,
            awaiting_position_wco: false,
            work_offset_barrier: None,
            diagnostic_mode: false,
            query_completed: false,
            idle_messages: VecDeque::new(),
            idle_message_bytes: 0,
            idle_messages_dropped: 0,
            diagnostic_revision: 0,
            diagnostic_records: VecDeque::new(),
            diagnostic_bytes: 0,
            capture_next_status: false,
            execution_trace: VecDeque::new(),
            frame_position_tolerance_um: [0; 2],
            stop_recovery: None,
            reset_sent_ms: None,
            reset_residue: Residue::default(),
            discarding_record: false,
            status_retries: 0,
            status_retry_ms: None,
            status_retry_pending: false,
            status_quiet_until_ms: None,
            idle_residue: Residue::default(),
            damaged_status_reports: 0,
            stream_activity: false,
            rx_credit: RX_CREDIT,
        })
    }

    pub fn profile(&self) -> &MachineProfile {
        &self.profile
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    pub fn fault(&self) -> Option<&str> {
        self.fault.as_ref().map(|cause| cause.text.as_str())
    }

    /// The fault text with the controller code read from the same record.
    pub(crate) fn fault_cause(&self) -> Option<Cause> {
        self.fault.clone()
    }

    pub fn work_position_mm(&self, now_ms: u64, max_age_ms: u64) -> Option<[f64; 2]> {
        let observed_ms = self.work_position_observed_ms?;
        (now_ms.saturating_sub(observed_ms) <= max_age_ms).then_some(self.work_position_mm?)
    }

    pub fn latest_work_position(&self) -> Option<([f64; 2], u64)> {
        Some((self.work_position_mm?, self.work_position_observed_ms?))
    }

    pub fn latest_coordinates(&self) -> Option<CoordinateObservation> {
        self.coordinates.latest()
    }

    pub(crate) fn seed_parameter_wco(&mut self, wco_mm: [f64; 3]) -> Result<(), String> {
        let seeded = self
            .coordinates
            .seed_parameter_wco([wco_mm[0], wco_mm[1]])
            .then_some(())
            .ok_or_else(|| "Observed coordinate basis must be finite".into());
        self.work_position_mm = None;
        self.work_position_observed_ms = None;
        seeded
    }

    pub(crate) fn seed_controller_observation(
        &mut self,
        observation: &super::ControllerObservation,
    ) -> Result<(), String> {
        let detected = if self.profile.version_prefix == MachineProfile::AUTOMATIC_FIRMWARE {
            let key = observation
                .detected_firmware()
                .ok_or("Controller identity is unsupported")?;
            if self
                .detected_firmware
                .is_some_and(|previous| previous != key)
            {
                return Err("Controller identity changed within the connection".into());
            }
            let blockers = observation.blockers(&self.profile, observation.connection_epoch);
            if !blockers.is_empty() {
                return Err(blockers
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "));
            }
            Some(key)
        } else {
            self.detected_firmware
        };
        let basis = observation.coordinate_basis;
        self.seed_parameter_wco(basis.wco_mm())?;
        self.recovered_wco = basis.recovered_axis.map(|_| basis.wco_mm());
        self.cv50_work_offset = observation.cv50_g54_status.is_some();
        self.double_crlf = observation.double_crlf;
        self.record_crs = 0;
        self.awaiting_position_wco = self.recovered_wco.is_some();
        self.frame_position_tolerance_um = observation.settings.frame_position_tolerance_um();
        self.detected_firmware = detected;
        self.rx_credit = observed_rx_credit(observation);
        Ok(())
    }

    /// Only the runtime that just completed observation on this transport
    /// may install its verified realtime position along with the basis.
    pub(super) fn seed_current_controller_observation(
        &mut self,
        observation: &super::ControllerObservation,
    ) -> Result<(), String> {
        self.seed_controller_observation(observation)?;
        if let Some(record) = &observation.cv50_g54_status {
            let position = self
                .coordinates
                .observe(record, observation.completed_at_ms)
                .ok_or("Verified CV50-Pro status did not establish a position")?;
            self.work_position_mm = Some(position.work_mm);
            self.work_position_observed_ms = Some(position.observed_ms);
            self.awaiting_position_wco = false;
        }
        Ok(())
    }

    /// Wire rules bound to this connection: the identity verified for an
    /// Automatic profile, otherwise the profile's fixed dialect.
    fn bound_dialect(&self) -> Option<ControllerDialect> {
        self.detected_firmware
            .or_else(|| ControllerDialect::from_key(&self.profile.version_prefix))
    }

    fn require_controller_identity(&self) -> Result<(), String> {
        if self.bound_dialect().is_none() {
            return Err("Automatic controller identity must be verified before execution".into());
        }
        Ok(())
    }

    fn frame_position_matches(&self, expected: [i32; 2], observed: [i32; 2]) -> bool {
        (0..2).all(|axis| {
            i64::from(expected[axis]).abs_diff(i64::from(observed[axis]))
                <= u64::from(self.frame_position_tolerance_um[axis])
        })
    }

    pub(crate) fn take_stop_recovery(&mut self) -> Option<Option<CoordinateObservation>> {
        if self.state != SessionState::Stopping
            || !self.response_boundary()
            || !matches!(self.stop_recovery, Some(StopRecovery::ResetObserved { .. }))
        {
            return None;
        }
        match self.stop_recovery.take()? {
            StopRecovery::ResetObserved { held } => Some(held),
            _ => unreachable!(),
        }
    }

    fn begin_stop_reset(&mut self) {
        self.stop_recovery = Some(StopRecovery::AwaitReset {
            held: self.coordinates.latest(),
            written: false,
        });
        self.realtime.clear();
        self.realtime.push_back(0x18);
    }

    fn frame_position_fault<T>(
        &mut self,
        reason: &str,
        expected: [i32; 2],
        observed: [i32; 2],
    ) -> Result<T, String> {
        self.protocol_fault(&format!(
            "{reason}; target_um={expected:?}; observed_um={observed:?}; bound_um={:?}",
            self.frame_position_tolerance_um
        ))
    }

    /// True only when no fragmented controller record remains owned by this
    /// session's receive parser.
    pub(crate) fn response_boundary(&self) -> bool {
        self.receive_buffer.is_empty()
            && !self.discarding_record
            && !(self.double_crlf && self.record_crs != 0)
    }

    /// From the written Stop reset until read-only verification takes over.
    fn reset_window_open(&self) -> bool {
        self.state == SessionState::Stopping
            && matches!(
                self.stop_recovery,
                Some(
                    StopRecovery::AwaitReset { written: true, .. }
                        | StopRecovery::ResetObserved { .. }
                )
            )
    }

    /// At rest nothing is owed to the controller, so text that answers no
    /// command cannot be mistaken for an acknowledgement.
    fn idle_tolerant(&self) -> bool {
        matches!(self.state, SessionState::Ready | SessionState::Complete)
            && !self.any_job_byte_written
            && self.in_flight.is_empty()
            && !self.diagnostic_mode
    }

    fn residue_tolerated(&self) -> bool {
        self.reset_window_open() || self.idle_tolerant()
    }

    fn discard_reset_residue(&mut self, record: &str) -> Result<(), String> {
        if self.reset_window_open() {
            if !self.reset_residue.admit() {
                return self
                    .protocol_fault("Controller sent too much unrecognized text after reset");
            }
        } else if !self.idle_residue.admit() {
            return self.protocol_fault("Controller sent too much unrecognized text while idle");
        }
        self.retain_idle_message(record);
        Ok(())
    }

    /// True once when bytes moved, an acknowledgement arrived, or the next
    /// poll can reconsider a partially written line after draining the input.
    pub(crate) fn take_stream_activity(&mut self) -> bool {
        std::mem::take(&mut self.stream_activity)
    }

    /// Only consulted on a fresh position session before releasing a command.
    /// NoData alone cannot resolve an already observed restart prefix.
    pub(super) fn ambiguous_position_tail(&self) -> bool {
        self.ambiguous_position_tail
    }

    pub(super) fn status_exchange_drained(&self) -> bool {
        self.response_boundary() && !self.status_pending && self.status_outstanding_since.is_none()
    }

    /// A solicited Idle report may legitimately omit its intermittent WCO.
    /// Release only the completed query, never a partial record or position proof.
    pub(super) fn finished_idle_refresh(&self, baseline: Option<u64>) -> bool {
        self.response_boundary()
            && (self
                .latest_work_position()
                .is_some_and(|(_, ms)| Some(ms) != baseline)
                || (self.awaiting_position_wco
                    && self.state == SessionState::Ready
                    && !self.status_pending
                    && self.status_outstanding_since.is_none()))
    }

    pub fn diagnostic_records(&self) -> Vec<String> {
        self.diagnostic_records.iter().cloned().collect()
    }

    pub(crate) fn diagnostic_revision(&self) -> u64 {
        self.diagnostic_revision
    }

    pub(crate) fn console_evidence(&self) -> Vec<String> {
        let omitted = (self.idle_messages_dropped > 0).then(|| {
            format!(
                "[Host: {} earlier idle messages omitted]",
                self.idle_messages_dropped
            )
        });
        omitted
            .into_iter()
            .chain(
                self.execution_trace
                    .iter()
                    .chain(self.diagnostic_records.iter())
                    .chain(self.idle_messages.iter())
                    .cloned(),
            )
            .collect()
    }

    pub(crate) fn retain_cancelled_trace(&mut self, cancelled: &Self) {
        self.execution_trace = cancelled.execution_trace.clone();
    }

    fn trace(&mut self, now: u64, direction: &str, data: &str) {
        if self.diagnostic_mode
            || matches!(
                self.state,
                SessionState::Ready | SessionState::Complete | SessionState::Disconnected
            )
        {
            return;
        }
        if self.execution_trace.len() >= 192 {
            self.execution_trace.pop_front();
        }
        self.execution_trace.push_back(format!(
            "[{now} ms {direction} {:?} {}/{} ACK] {}",
            self.state,
            self.acknowledged_lines,
            self.total_lines,
            data.chars().take(512).collect::<String>()
        ));
    }

    pub(crate) fn diagnostic_query_complete(&self) -> bool {
        self.query_completed && self.state == SessionState::Ready
    }

    pub(crate) fn mark_typed_operation_complete(&mut self) -> Result<(), String> {
        if self.state != SessionState::Ready
            || self.snapshot.is_some()
            || self.direct_frame.is_some()
            || self.low_power_frame.is_some()
            || self.status_pending
            || !self.response_boundary()
        {
            return Err("Typed operation completion requires a verified idle session".into());
        }
        self.diagnostic_mode = false;
        self.query_completed = false;
        self.state = SessionState::Complete;
        Ok(())
    }

    pub fn clear_diagnostic_records(&mut self) {
        self.diagnostic_revision = self.diagnostic_revision.wrapping_add(1);
        self.idle_messages.clear();
        self.idle_message_bytes = 0;
        self.idle_messages_dropped = 0;
        self.diagnostic_records.clear();
        self.execution_trace.clear();
        self.diagnostic_bytes = 0;
    }

    pub fn request_diagnostic_status(&mut self) -> Result<(), String> {
        self.request_status()?;
        self.capture_next_status = true;
        Ok(())
    }

    pub fn request_status(&mut self) -> Result<(), String> {
        if !matches!(self.state, SessionState::Ready | SessionState::Complete) {
            return Err("Status refresh requires an inactive controller".into());
        }
        if self.status_pending {
            return Ok(());
        }
        self.status_pending = true;
        self.status_barrier_armed = false;
        Ok(())
    }

    pub fn progress(&self) -> Progress {
        Progress {
            total_lines: self.total_lines,
            fully_written_lines: self.written_lines,
            acknowledged_lines: self.acknowledged_lines,
            reserved_rx_bytes: self.reserved_rx_bytes,
        }
    }

    pub(super) fn job_plan_id(&self) -> Option<&str> {
        self.snapshot
            .as_ref()
            .filter(|_| !self.diagnostic_mode)
            .map(|snapshot| snapshot.plan_id.as_str())
    }

    pub fn start(&mut self, snapshot: ExecutionSnapshot, now_ms: u64) -> Result<(), String> {
        self.start_cancellable(snapshot, now_ms, &AtomicBool::new(false))
    }

    pub fn start_cancellable(
        &mut self,
        snapshot: ExecutionSnapshot,
        now_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.start_reviewed(snapshot, now_ms, cancel, None)
    }

    pub(super) fn start_reviewed(
        &mut self,
        snapshot: ExecutionSnapshot,
        now_ms: u64,
        cancel: &AtomicBool,
        admission: Option<super::CapturedStartAdmission>,
    ) -> Result<(), String> {
        self.require_controller_identity()?;
        if !self.response_boundary() {
            return Err("A controller response is still incomplete".into());
        }
        if snapshot.program.is_direct_frame() {
            return Err("Direct Frame requires the typed Frame entry point".into());
        }
        if self.state == SessionState::Complete {
            self.snapshot = None;
            self.program_cursor = None;
            self.direct_frame = None;
            self.low_power_frame = None;
        }
        if !matches!(self.state, SessionState::Ready | SessionState::Complete)
            || self.snapshot.is_some()
            || self.direct_frame.is_some()
            || self.low_power_frame.is_some()
        {
            return Err("Controller is not ready for a new reviewed execution".into());
        }
        let cursor = snapshot.program.cursor(cancel)?;
        self.query_completed = false;
        self.diagnostic_mode = snapshot.program.is_observation_query();
        self.total_lines = usize::try_from(snapshot.program.metadata().line_count)
            .map_err(|_| "Execution program has too many lines")?;
        self.reviewed_coordinates = admission.map(super::daily_admission::ReviewedCoordinates::new);
        self.work_offset_barrier = self
            .recovered_wco
            .filter(|_| !self.diagnostic_mode)
            .map(|_| WorkOffsetBarrier::Prefix);
        self.actions = ActionBarrier::default();
        if let Some(run) = &snapshot.automation {
            self.actions.initial_off = run.initial_air_off;
            run.send(Event::Start);
        }
        self.snapshot = Some(snapshot);
        self.program_cursor = Some(cursor);
        self.staged_line = None;
        self.current = None;
        self.in_flight.clear();
        self.reserved_rx_bytes = 0;
        self.written_lines = 0;
        self.acknowledged_lines = 0;
        self.status_pending = false;
        self.status_barrier_armed = false;
        self.any_job_byte_written = false;
        self.fault_reset_taken = false;
        self.ordinary_reset_required = !self.diagnostic_mode;
        self.stop_recovery = None;
        self.powered_reset_required = false;
        self.fault = None;
        self.last_progress_ms = now_ms;
        self.last_ack_or_motion_ms = now_ms;
        self.control_transition_ms = None;
        self.last_status_query_ms = Some(now_ms);
        self.status_outstanding_since = None;
        self.state = SessionState::Running;
        Ok(())
    }

    /// Dedicated Jog and G10 actors build and validate their own single-purpose
    /// operations. Neither selects G54 through the reviewed job prologue.
    pub(super) fn start_coordinate_operation(
        &mut self,
        snapshot: ExecutionSnapshot,
        now_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if self.awaiting_position_wco {
            return Err("A fresh idle WCO is required for the coordinate operation".into());
        }
        self.start_cancellable(snapshot, now_ms, cancel)?;
        self.work_offset_barrier = None;
        Ok(())
    }

    pub(crate) fn start_direct_frame(
        &mut self,
        frame: DirectFrame,
        now_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.require_controller_identity()?;
        if self.state == SessionState::Complete {
            self.snapshot = None;
            self.program_cursor = None;
            self.direct_frame = None;
            self.low_power_frame = None;
        }
        if !matches!(self.state, SessionState::Ready | SessionState::Complete)
            || self.snapshot.is_some()
            || self.direct_frame.is_some()
            || self.low_power_frame.is_some()
        {
            return Err("Controller is not ready for a new reviewed execution".into());
        }
        // Reparse every line after ProgramSource has reverified its immutable backing.
        frame.recheck(cancel)?;
        let cursor = frame.cursor(cancel)?;
        self.work_offset_barrier = self.recovered_wco.map(|_| WorkOffsetBarrier::Prefix);
        self.total_lines = frame.total_lines()?;
        self.program_cursor = Some(cursor);
        self.direct_frame = Some(DirectFrameState {
            frame,
            phase: DirectFramePhase::Approach,
        });
        self.diagnostic_mode = false;
        self.query_completed = false;
        self.staged_line = None;
        self.current = None;
        self.in_flight.clear();
        self.reserved_rx_bytes = 0;
        self.written_lines = 0;
        self.acknowledged_lines = 0;
        self.status_pending = false;
        self.status_barrier_armed = false;
        self.any_job_byte_written = false;
        self.fault_reset_taken = false;
        self.ordinary_reset_required = false;
        self.stop_recovery = None;
        self.powered_reset_required = false;
        self.fault = None;
        self.last_progress_ms = now_ms;
        self.last_ack_or_motion_ms = now_ms;
        self.control_transition_ms = None;
        self.last_status_query_ms = Some(now_ms);
        self.status_outstanding_since = None;
        self.state = SessionState::Running;
        Ok(())
    }

    pub(crate) fn start_low_power_frame(
        &mut self,
        frame: LowPowerFrame,
        now_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.require_controller_identity()?;
        if self.state == SessionState::Complete {
            self.snapshot = None;
            self.program_cursor = None;
            self.direct_frame = None;
            self.low_power_frame = None;
        }
        if !matches!(self.state, SessionState::Ready | SessionState::Complete)
            || self.snapshot.is_some()
            || self.direct_frame.is_some()
            || self.low_power_frame.is_some()
        {
            return Err("Controller is not ready for a new reviewed execution".into());
        }
        frame.recheck(cancel)?;
        let cursor = frame.cursor(cancel)?;
        self.work_offset_barrier = self.recovered_wco.map(|_| WorkOffsetBarrier::Prefix);
        self.total_lines = frame.total_lines()?;
        self.program_cursor = Some(cursor);
        self.low_power_frame = Some(LowPowerFrameState {
            frame,
            phase: DirectFramePhase::Approach,
        });
        self.powered_reset_required = false;
        self.diagnostic_mode = false;
        self.query_completed = false;
        self.staged_line = None;
        self.current = None;
        self.in_flight.clear();
        self.reserved_rx_bytes = 0;
        self.written_lines = 0;
        self.acknowledged_lines = 0;
        self.status_pending = false;
        self.status_barrier_armed = false;
        self.any_job_byte_written = false;
        self.fault_reset_taken = false;
        self.ordinary_reset_required = false;
        self.stop_recovery = None;
        self.fault = None;
        self.last_progress_ms = now_ms;
        self.last_ack_or_motion_ms = now_ms;
        self.control_transition_ms = None;
        self.last_status_query_ms = Some(now_ms);
        self.status_outstanding_since = None;
        self.state = SessionState::Running;
        Ok(())
    }

    pub(crate) fn take_powered_reset_required(&mut self) -> bool {
        let required = self.powered_reset_required;
        self.powered_reset_required = false;
        if required {
            self.discard_ordinary();
            self.realtime.clear();
            self.state = SessionState::Uncertain;
            if !self.extension_blocked {
                self.fault = Some(
                    "Low-power Frame was interrupted after M4; controller reset was required"
                        .into(),
                );
            }
        }
        required
    }

    /// Consume fault control once while the actor still owns the transport.
    /// Read-only diagnostics and inactive link loss never reset an idle machine.
    pub(crate) fn take_fault_reset_required(&mut self) -> bool {
        if self.fault_reset_taken {
            return false;
        }
        let powered = self.take_powered_reset_required();
        let ordinary = self.any_job_byte_written
            && self.ordinary_reset_required
            && !self.diagnostic_mode
            && matches!(self.state, SessionState::Uncertain | SessionState::Error);
        if !powered && !ordinary {
            return false;
        }
        self.fault_reset_taken = true;
        self.discard_ordinary();
        self.realtime.clear();
        self.invalidate_coordinates();
        self.state = SessionState::Uncertain;
        true
    }

    pub(crate) fn note_fault_reset_result(&mut self, result: Result<(), String>) {
        let outcome = match result {
            Ok(()) => "Fault reset byte transmitted; physical stop remains unverified".to_owned(),
            Err(error) => format!("Fault reset could not be transmitted: {error}"),
        };
        // The reset note is appended to the same cause: its code is unchanged.
        self.fault = Some(Cause {
            text: format!(
                "{}; {outcome}",
                self.fault().unwrap_or("Execution interrupted")
            ),
            code: self.fault.as_ref().and_then(|cause| cause.code),
            communication_issue: self
                .fault
                .as_ref()
                .and_then(|cause| cause.communication_issue),
        });
    }

    fn actions(&self) -> Option<&Run> {
        self.snapshot.as_ref()?.automation.as_ref()
    }

    fn finish_actions(&mut self, event: Event) {
        if let Some(run) = self.snapshot.as_mut().and_then(|s| s.automation.take()) {
            run.finish(event);
        }
        self.actions = ActionBarrier::default();
    }

    fn admit_air_line(&mut self) -> bool {
        let line = self.staged_line.as_deref().unwrap();
        let event = match line {
            b"M8\n" | b"M7\n" | b"(SL air on)\n" => Event::AirOn,
            b"M9\n" | b"(SL air off)\n" => Event::AirOff,
            _ => return true,
        };
        if !self.in_flight.is_empty() {
            return false;
        }
        if self
            .actions()
            .is_some_and(|run| run.has(event) && run.air.command(event == Event::AirOn) == line)
            && !self.admit_air_event(event)
        {
            return false;
        }
        // Never pipeline motion behind a rejected coolant command.
        self.actions = ActionBarrier {
            await_ack: true,
            ..Default::default()
        };
        true
    }

    fn admit_air_event(&mut self, event: Event) -> bool {
        if !self.actions.sent {
            if !self.actions.ready {
                if !self.actions.waiting_idle {
                    self.actions.waiting_idle = true;
                    self.status_barrier_armed = false;
                    self.status_pending = true;
                }
                return false;
            }
            self.actions.sent = true;
            self.actions().unwrap().send(event);
            if self.actions().unwrap().status().waiting.is_some() {
                return false;
            }
        }
        true
    }

    pub fn next_write(&mut self) -> Result<Option<PendingWrite>, String> {
        // A partial reply can still become a restart, rejection or alarm.
        // This also applies to plain programs and Resume after the last line.
        let blocked = self.drain_before_retry || self.terminal_idle || !self.response_boundary();
        let suspect_restart = self.boot_prefix_since_ms.is_some();
        if let Some(byte) = self.realtime.front().copied() {
            if (blocked || suspect_restart) && !matches!(byte, b'!' | 0x18 | 0x85) {
                return Ok(None);
            }
            return Ok(Some(PendingWrite {
                kind: WriteKind::Realtime,
                bytes: vec![byte],
            }));
        }
        // After the final line, keep read-only drain polls available, even
        // after a damaged report with an unexpected trailing separator.
        if blocked
            || (suspect_restart
                && (self.state != SessionState::Running || self.written_lines != self.total_lines))
        {
            return Ok(None);
        }
        // A repeat of the outstanding query; see STATUS_RETRY_MS.
        if self.status_retry_pending && self.status_outstanding_since.is_some() {
            return Ok(Some(PendingWrite {
                kind: WriteKind::Status,
                bytes: vec![b'?'],
            }));
        }
        // GRBL strips real-time bytes before ordinary parsing. A backpressured
        // partial line must not starve the bounded liveness query.
        if self.status_pending
            && !matches!(self.work_offset_barrier, Some(WorkOffsetBarrier::Drain(_)))
            && self.status_outstanding_since.is_none()
            && self.status_quiet_until_ms.is_none()
            && (self.receive_buffer.is_empty()
                || !matches!(
                    self.work_offset_barrier,
                    Some(WorkOffsetBarrier::Confirm { .. })
                ))
        {
            return Ok(Some(PendingWrite {
                kind: WriteKind::Status,
                bytes: vec![b'?'],
            }));
        }
        if suspect_restart || self.state != SessionState::Running || self.resume_phase.is_some() {
            return Ok(None);
        }
        if matches!(
            self.work_offset_barrier,
            Some(
                WorkOffsetBarrier::AwaitAck
                    | WorkOffsetBarrier::Drain(_)
                    | WorkOffsetBarrier::Confirm { .. }
            )
        ) {
            return Ok(None);
        }
        if self.direct_frame.as_ref().is_some_and(|direct| {
            direct.phase != DirectFramePhase::Remainder
                && self.written_lines >= direct.frame.approach_lines()
        }) {
            return Ok(None);
        }
        if self.low_power_frame.as_ref().is_some_and(|frame| {
            frame.phase != DirectFramePhase::Remainder
                && self.written_lines >= frame.frame.approach_lines()
        }) {
            return Ok(None);
        }
        if self.current.is_none() {
            if self.actions.await_ack && !self.in_flight.is_empty() {
                return Ok(None);
            }
            self.actions.await_ack = false;
            if self
                .actions()
                .is_some_and(|run| run.status().waiting.is_some())
            {
                return Ok(None);
            }
            // Restore an external output left on manually before the first
            // motion. Keep the reviewed program and its line map unchanged.
            if self.actions.initial_off {
                if !self.admit_air_event(Event::AirOff) {
                    return Ok(None);
                }
                self.actions = ActionBarrier::default();
            }
            if self
                .bound_dialect()
                .is_some_and(|dialect| dialect.spec().one_line_per_ack)
                && !self.in_flight.is_empty()
            {
                return Ok(None);
            }
            if self.staged_line.is_none() {
                self.staged_line = match self
                    .program_cursor
                    .as_mut()
                    .ok_or("Execution cursor is unavailable")?
                    .next_line(&AtomicBool::new(false))
                {
                    Ok(line) => line,
                    Err(error) => return self.protocol_fault(&error),
                };
            }
            let Some(line_len) = self.staged_line.as_ref().map(Vec::len) else {
                return Ok(None);
            };
            if self.reserved_rx_bytes + line_len > self.rx_credit {
                return Ok(None);
            }
            if !self.admit_air_line() {
                return Ok(None);
            }
            let line = self.staged_line.take().unwrap();
            if self.work_offset_barrier == Some(WorkOffsetBarrier::Prefix)
                && line != WORK_MODAL_LINE
                && !harmless_prefix(&line)
            {
                return self.protocol_fault(
                    "Recovered G54 requires the verified modal prologue before motion",
                );
            }
            self.reserved_rx_bytes += line_len;
            self.current = Some(CurrentLine {
                bytes: line,
                written: 0,
            });
        }
        let current = self.current.as_ref().unwrap();
        Ok(Some(PendingWrite {
            kind: WriteKind::Ordinary,
            bytes: current.bytes[current.written..].to_vec(),
        }))
    }

    pub fn advance_write(
        &mut self,
        kind: WriteKind,
        count: usize,
        now_ms: u64,
    ) -> Result<(), String> {
        let pending = self.next_write()?.ok_or("No output is pending")?;
        if pending.kind != kind || count == 0 || count > pending.bytes.len() {
            return Err("Transport reported invalid write progress".into());
        }
        let sent = match kind {
            WriteKind::Status => "?".to_owned(),
            WriteKind::Realtime => self
                .realtime
                .front()
                .map(|b| format!("0x{b:02X}"))
                .unwrap_or_default(),
            WriteKind::Ordinary => self
                .current
                .as_ref()
                .map(|line| {
                    String::from_utf8_lossy(
                        &line.bytes[line.written..(line.written + count).min(line.bytes.len())],
                    )
                    .into_owned()
                })
                .unwrap_or_default(),
        };
        self.trace(now_ms, "TX", &sent);
        match kind {
            WriteKind::Realtime => {
                if count != 1 {
                    return Err("Real-time writes are one byte".into());
                }
                let sent = self.realtime.pop_front();
                if sent == Some(b'~') && self.resume_phase == Some(ResumePhase::Queued) {
                    self.resume_phase = Some(ResumePhase::AwaitQuery);
                    self.status_pending = true;
                }
                if sent == Some(0x18) {
                    self.ordinary_reset_required = false;
                    if let Some(StopRecovery::AwaitReset { written, .. }) = &mut self.stop_recovery
                    {
                        *written = true;
                        self.powered_reset_required = false;
                        // The restart has its own bounded deadline.
                        self.reset_sent_ms = Some(now_ms);
                        self.reset_residue = Residue::default();
                        self.control_transition_ms = Some(now_ms);
                    }
                }
            }
            WriteKind::Status => {
                if count != 1 {
                    return Err("Status queries are one byte".into());
                }
                if self.status_retry_pending && self.status_outstanding_since.is_some() {
                    // Liveness only: no barrier, probe count or deadline changes.
                    self.status_retry_pending = false;
                    self.status_retries = self.status_retries.saturating_add(1);
                    self.status_retry_ms = Some(now_ms);
                    return Ok(());
                }
                self.status_retries = 0;
                self.status_retry_ms = None;
                self.status_pending = false;
                if let Some(WorkOffsetBarrier::Confirm { polls: count, .. }) =
                    &mut self.work_offset_barrier
                {
                    *count = count.saturating_add(1);
                }
                self.status_barrier_armed = true;
                self.last_status_query_ms = Some(now_ms);
                self.status_outstanding_since = Some(now_ms);
                if self.resume_phase == Some(ResumePhase::AwaitQuery) {
                    self.resume_phase = Some(ResumePhase::AwaitStatus);
                }
            }
            WriteKind::Ordinary => {
                if self
                    .low_power_frame
                    .as_ref()
                    .is_some_and(|frame| self.written_lines == frame.frame.power_arm_line())
                {
                    self.powered_reset_required = true;
                }
                let current = self.current.as_mut().unwrap();
                current.written += count;
                self.any_job_byte_written = true;
                self.stream_activity = true;
                if current.written == current.bytes.len() {
                    if self.recovered_wco.is_some() && current.bytes == WORK_MODAL_LINE {
                        self.work_offset_barrier = Some(WorkOffsetBarrier::AwaitAck);
                    }
                    if let Some(review) = &mut self.reviewed_coordinates {
                        review.completed_line(&current.bytes);
                    }
                    let length = current.bytes.len();
                    // A drained Frame barrier may outlive the previous ACK interval.
                    // Start this interval once; later writes cannot hide an older lost ACK.
                    if self.in_flight.is_empty() {
                        self.last_ack_or_motion_ms = now_ms;
                    }
                    self.in_flight.push_back(InFlightLine {
                        bytes: length,
                        dwell_ms: crate::grbl_syntax::dwell_wait_ms(&current.bytes),
                    });
                    self.written_lines += 1;
                    self.current = None;
                }
            }
        }
        Ok(())
    }

    pub(super) fn extension_blocked(&self) -> bool {
        self.extension_blocked
    }

    fn block_extension(&mut self, fault: super::ToocaaFault) -> Result<(), String> {
        self.extension_blocked = true;
        self.extension_since_ms = None;
        self.receive_buffer.clear();
        // Preserve the original GRBL fault when a second notification follows.
        if matches!(
            self.state,
            SessionState::Alarm | SessionState::Uncertain | SessionState::Error
        ) {
            self.invalidate_coordinates();
            return Err(self
                .fault()
                .unwrap_or("Controller already blocked")
                .to_owned());
        }
        self.protocol_fault(&fault.to_string())
    }

    fn fragment_expired(&self, now_ms: u64) -> bool {
        [self.fragment_since_ms, self.boot_prefix_since_ms]
            .into_iter()
            .flatten()
            .any(|start| now_ms.saturating_sub(start) >= self.timeout_ms)
    }

    pub fn receive(&mut self, bytes: &[u8], now_ms: u64) -> Result<(), String> {
        // A late final byte must not clear a timeout between two polls. Keep
        // parsing the input so controller faults can still take precedence.
        if self.fragment_expired(now_ms) {
            self.tick(now_ms);
        }
        if self.extension_blocked {
            return Err(self
                .fault()
                .unwrap_or("Controller already blocked")
                .to_owned());
        }
        // Latch the mismatch across this entire read. A later valid report
        // cannot clear it, but a controller error or alarm takes precedence.
        let mut reference_changed = false;
        for byte in bytes {
            let completes_crlf = self.record_crs > 0 && *byte == b'\n';
            if self.double_crlf && self.record_crs == 1 && *byte == b'\r' {
                self.record_crs = 2;
                continue;
            }
            let delimiter = matches!(*byte, b'\r' | b'\n');
            let broken_ending = self.double_crlf && self.record_crs != 0 && !completes_crlf;
            let extra_delimiter = delimiter
                && !completes_crlf
                && self.receive_buffer.is_empty()
                && !self.discarding_record;
            self.record_crs = u8::from(*byte == b'\r' && !self.receive_buffer.is_empty());
            if broken_ending || extra_delimiter {
                match self.state {
                    SessionState::Running | SessionState::HoldRequested | SessionState::Holding => {
                        // A fully written job can still be in the planner.
                        self.boot_prefix_since_ms.get_or_insert(now_ms);
                    }
                    SessionState::Ready if self.latest_coordinates().is_some() => {
                        self.ambiguous_position_tail = true;
                    }
                    _ => {}
                }
            }
            if delimiter {
                if !self.double_crlf || self.record_crs == 0 {
                    self.fragment_since_ms = None;
                }
                self.extension_since_ms = None;
                if std::mem::take(&mut self.discarding_record) {
                    self.discard_reset_residue(if self.reset_window_open() {
                        "[Host: unreadable record after reset]"
                    } else {
                        "[Host: unreadable record ignored]"
                    })?;
                } else if !self.receive_buffer.is_empty() {
                    let record = std::str::from_utf8(&self.receive_buffer)
                        .map_err(|_| "GRBL returned non-ASCII data")?
                        .to_owned();
                    self.receive_buffer.clear();
                    self.handle_record(&record, now_ms, &mut reference_changed)?;
                }
            } else if !self.discarding_record {
                if (!(32..=126).contains(byte) || self.receive_buffer.len() >= MAX_RESPONSE_LINE)
                    && super::toocaa::prefix(&self.receive_buffer)
                {
                    return self.block_extension(super::ToocaaFault::Invalid);
                }
                if !(32..=126).contains(byte) {
                    if self.residue_tolerated() {
                        self.receive_buffer.clear();
                        self.discarding_record = true;
                        continue;
                    }
                    return self.protocol_fault("GRBL returned an invalid control byte");
                }
                self.receive_buffer.push(*byte);
                if self.receive_buffer.len() > MAX_RESPONSE_LINE {
                    self.receive_buffer.clear();
                    if self.residue_tolerated() {
                        self.discarding_record = true;
                        continue;
                    }
                    return self.protocol_fault("GRBL response line is too long");
                }
            }
        }
        if !self.response_boundary()
            && matches!(
                self.state,
                SessionState::Running | SessionState::HoldRequested | SessionState::Holding
            )
        {
            self.fragment_since_ms.get_or_insert(now_ms);
        }
        if super::toocaa::pending(&self.receive_buffer) {
            self.extension_since_ms.get_or_insert(now_ms);
        } else {
            self.extension_since_ms = None;
        }
        if reference_changed {
            self.invalidate_coordinates();
            if self.reviewed_coordinates.is_some() {
                return self.protocol_fault(
                    "Controller position or coordinate basis changed; prepare the job again",
                );
            }
        }
        if self.terminal_idle && self.response_boundary() && self.boot_prefix_since_ms.is_none() {
            self.terminal_idle = false;
            self.reviewed_coordinates = None;
            self.state = SessionState::Complete;
            self.finish_actions(Event::Completed);
            self.any_job_byte_written = false;
            self.status_barrier_armed = false;
        }
        Ok(())
    }

    pub(crate) fn poll_transport<T: MachineTransport>(
        &mut self,
        transport: &mut T,
        now_ms: u64,
    ) -> Result<(), Cause> {
        self.expire_status_quiet(now_ms);
        // An empty read in the very poll that wrote zero bytes is not progress.
        let was_draining = self.drain_before_retry;
        // Fill the controller's receive buffer: credit bounds the bytes, the
        // loop bound and the first short write bound the work of one poll.
        // Control bytes keep one write per poll, with a read in between.
        for index in 0..MAX_WRITES_PER_POLL {
            let Some(pending) = self.next_write()? else {
                break;
            };
            if index > 0 && pending.kind != WriteKind::Ordinary {
                break;
            }
            if pending.kind == WriteKind::Ordinary
                && self
                    .reviewed_coordinates
                    .as_ref()
                    .is_some_and(|review| !review.may_write(self.latest_coordinates(), now_ms))
            {
                return self
                    .protocol_fault(
                        "Controller start position changed or expired; prepare the job again",
                    )
                    .map_err(Cause::from);
            }
            match transport.write_with_cause(&pending.bytes) {
                Ok(count) => {
                    // A boot record can start with CR/LF alone (grblHAL). Drain
                    // queued input before retrying any short write.
                    let drain = pending.kind == WriteKind::Ordinary && count < pending.bytes.len();
                    if count == 0 {
                        self.drain_before_retry |= drain;
                        break;
                    }
                    self.advance_write(pending.kind, count, now_ms)?;
                    self.drain_before_retry |= drain;
                    if count < pending.bytes.len() || pending.kind != WriteKind::Ordinary {
                        break;
                    }
                }
                Err(error) => {
                    self.disconnect();
                    return Err(error);
                }
            }
        }
        let empty = self.poll_input(transport, now_ms)?;
        if was_draining
            && empty
            && self.state == SessionState::Running
            && self.current.as_ref().is_some_and(|line| line.written > 0)
            && self.response_boundary()
            && self.boot_prefix_since_ms.is_none()
            && !self.terminal_idle
        {
            // Wake the owner once. The next poll still checks urgent controls,
            // controller credit and the reviewed coordinates before writing.
            self.stream_activity = true;
        }
        Ok(())
    }

    /// One bounded read, without any outgoing bytes. True means the transport
    /// reported an empty queue, not merely the end of one response.
    pub(super) fn poll_input<T: MachineTransport>(
        &mut self,
        transport: &mut T,
        now_ms: u64,
    ) -> Result<bool, Cause> {
        let mut received = [0u8; 4_096];
        let mut empty = false;
        match transport.read_with_cause(&mut received) {
            Ok(TransportPoll::NoData | TransportPoll::Read(0)) => {
                empty = true;
                self.drain_before_retry = false;
                if let Some(WorkOffsetBarrier::Drain(since)) = self.work_offset_barrier {
                    if self.response_boundary() && self.status_outstanding_since.is_none() {
                        self.work_offset_barrier =
                            Some(WorkOffsetBarrier::Confirm { since, polls: 0 });
                        self.status_pending = true;
                    }
                }
            }
            Ok(TransportPoll::Read(count)) if count <= received.len() => {
                self.receive(&received[..count], now_ms).map_err(|error| {
                    self.fault_cause()
                        .filter(|cause| cause.text == error)
                        .unwrap_or_else(|| error.into())
                })?;
            }
            Ok(TransportPoll::Read(_)) => {
                return self
                    .protocol_fault("Transport returned an invalid read count")
                    .map_err(Cause::from);
            }
            Ok(TransportPoll::Disconnected) => self.disconnect(),
            Err(error) => {
                self.disconnect();
                return Err(error);
            }
        }
        self.tick(now_ms);
        Ok(empty)
    }

    pub fn hold(&mut self) -> Result<(), String> {
        if self.state != SessionState::Running {
            return Err("Hold is available only while running".into());
        }
        self.resume_phase = None;
        self.realtime.retain(|byte| *byte != b'~');
        self.realtime.push_back(b'!');
        self.state = SessionState::HoldRequested;
        self.control_transition_ms = Some(self.last_progress_ms);
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), String> {
        if self.state != SessionState::Holding {
            return Err("Resume requires a confirmed stable hold".into());
        }
        self.realtime.push_back(b'~');
        self.resume_phase = Some(ResumePhase::Queued);
        self.control_transition_ms = Some(self.last_progress_ms);
        self.state = SessionState::Running;
        self.last_ack_or_motion_ms = self.last_progress_ms;
        self.status_barrier_armed = false;
        if self
            .direct_frame
            .as_ref()
            .is_some_and(|direct| direct.phase == DirectFramePhase::EntryBarrier)
        {
            self.status_pending = true;
        }
        if self
            .low_power_frame
            .as_ref()
            .is_some_and(|frame| frame.phase == DirectFramePhase::EntryBarrier)
        {
            self.status_pending = true;
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        if self.state == SessionState::Stopping && self.stop_recovery.is_some() {
            return Ok(());
        }
        if !matches!(
            self.state,
            SessionState::Running | SessionState::HoldRequested | SessionState::Holding
        ) {
            return Err("Stop requires an active execution".into());
        }
        let was_holding = self.state == SessionState::Holding;
        self.finish_actions(Event::Stopped);
        self.discard_ordinary();
        self.state = SessionState::Stopping;
        self.control_transition_ms = Some(self.last_progress_ms);
        self.stop_recovery = Some(StopRecovery::AwaitHold);
        if was_holding {
            self.begin_stop_reset();
        } else if self.realtime.back() != Some(&b'!') {
            self.realtime.push_back(b'!');
        }
        Ok(())
    }

    fn expire_status_quiet(&mut self, now_ms: u64) {
        if self
            .status_quiet_until_ms
            .is_some_and(|until| now_ms >= until)
        {
            self.status_quiet_until_ms = None;
        }
    }

    pub fn tick(&mut self, now_ms: u64) {
        if self
            .extension_since_ms
            .is_some_and(|t| now_ms.saturating_sub(t) >= self.timeout_ms)
        {
            let _ = self.block_extension(super::ToocaaFault::Invalid);
            return;
        }
        self.expire_status_quiet(now_ms);
        match self.status_outstanding_since {
            Some(sent)
                if !self.reset_window_open()
                    && self.status_retries < STATUS_RETRY_LIMIT
                    && now_ms.saturating_sub(self.status_retry_ms.unwrap_or(sent))
                        >= STATUS_RETRY_MS =>
            {
                self.status_retry_pending = true;
            }
            Some(_) => {}
            None => self.status_retry_pending = false,
        }
        let active = matches!(
            self.state,
            SessionState::Running
                | SessionState::HoldRequested
                | SessionState::Holding
                | SessionState::Stopping
        );
        if !active {
            if matches!(self.state, SessionState::Ready | SessionState::Complete)
                && self
                    .status_outstanding_since
                    .is_some_and(|sent| now_ms.saturating_sub(sent) >= self.timeout_ms)
            {
                self.discard_ordinary();
                self.invalidate_coordinates();
                self.state = SessionState::Error;
                self.fault = Some(Cause::communication(
                    "Idle controller status response timed out; reconnect required".into(),
                    super::CommunicationIssue::ResponseTimeout,
                ));
                // A previously completed job is not an active reset obligation.
                self.any_job_byte_written = false;
            }
            return;
        }
        if let Some(WorkOffsetBarrier::Drain(since) | WorkOffsetBarrier::Confirm { since, .. }) =
            self.work_offset_barrier
        {
            if now_ms.saturating_sub(since) >= self.timeout_ms {
                let _: Result<(), _> = self
                    .protocol_fault("Fresh G54 work offset confirmation timed out before motion");
                return;
            }
        }
        if self.reset_window_open()
            && self
                .status_outstanding_since
                .is_some_and(|sent| now_ms.saturating_sub(sent) >= RESET_QUERY_RETRY_MS)
        {
            self.status_outstanding_since = None;
        }
        // Host writes do not establish controller liveness. One bounded outstanding
        // poll also observes planner drain after every program byte was accepted.
        let missing_status = self
            .status_outstanding_since
            .is_some_and(|sent| now_ms.saturating_sub(sent) >= self.timeout_ms);
        let no_response = self.fragment_expired(now_ms)
            || (self.state != SessionState::Holding
                && now_ms.saturating_sub(self.last_progress_ms) >= self.timeout_ms);
        let missing_ack = self.state == SessionState::Running
            && !self.in_flight.is_empty()
            && now_ms.saturating_sub(self.last_ack_or_motion_ms)
                >= self
                    .timeout_ms
                    .saturating_add(self.in_flight.front().map_or(0, |line| line.dwell_ms));
        let control_stalled = (matches!(
            self.state,
            SessionState::HoldRequested | SessionState::Stopping
        ) || self.resume_phase.is_some())
            && self
                .control_transition_ms
                .is_some_and(|began| now_ms.saturating_sub(began) >= self.timeout_ms);
        if missing_status || no_response || missing_ack || control_stalled {
            self.discard_ordinary();
            if !self.powered_reset_required {
                self.realtime.push_back(0x18);
            }
            self.state = SessionState::Uncertain;
            use super::CommunicationIssue::{AcknowledgementTimeout, ResponseTimeout};
            let (text, issue) = if missing_status {
                (
                    "Controller status response timed out; execution outcome is uncertain",
                    ResponseTimeout,
                )
            } else if missing_ack {
                ("Controller acknowledgement stalled without observed motion; execution outcome is uncertain", AcknowledgementTimeout)
            } else {
                (
                    "Controller response timed out; execution outcome is uncertain",
                    ResponseTimeout,
                )
            };
            self.fault = Some(Cause::communication(text.into(), issue));
            let fault = self.fault().unwrap_or_default().to_owned();
            self.trace(now_ms, "FAULT", &fault);
            return;
        }
        let status_interval = if self.cv50_work_offset
            && matches!(
                self.work_offset_barrier,
                Some(WorkOffsetBarrier::Confirm { .. })
            ) {
            super::observation::WORK_OFFSET_POLL_MS
        } else if self.at_frame_entry_barrier() {
            ENTRY_BARRIER_POLL_MS
        } else {
            250
        };
        if self.status_outstanding_since.is_none()
            && self
                .last_status_query_ms
                .is_none_or(|sent| now_ms.saturating_sub(sent) >= status_interval)
        {
            self.status_pending = true;
        }
    }

    fn at_frame_entry_barrier(&self) -> bool {
        self.state == SessionState::Running
            && (self
                .direct_frame
                .as_ref()
                .is_some_and(|frame| frame.phase == DirectFramePhase::EntryBarrier)
                || self
                    .low_power_frame
                    .as_ref()
                    .is_some_and(|frame| frame.phase == DirectFramePhase::EntryBarrier))
    }

    pub fn disconnect(&mut self) {
        self.finish_actions(Event::Disconnected);
        let active = matches!(
            self.state,
            SessionState::Running
                | SessionState::HoldRequested
                | SessionState::Holding
                | SessionState::Stopping
        ) || self.any_job_byte_written;
        self.discard_ordinary();
        self.realtime.clear();
        self.status_pending = false;
        self.invalidate_coordinates();
        self.state = if active {
            self.fault = Some(Cause::communication(
                "Connection lost; execution outcome is uncertain".into(),
                super::CommunicationIssue::LinkLost,
            ));
            SessionState::Uncertain
        } else {
            SessionState::Disconnected
        };
    }

    fn handle_record(
        &mut self,
        record: &str,
        now_ms: u64,
        reference_changed: &mut bool,
    ) -> Result<(), String> {
        if let Some(event) = super::toocaa::classify(record) {
            return match event {
                super::toocaa::Event::Block(fault) => self.block_extension(fault),
                super::toocaa::Event::Notice(summary) => {
                    self.retain_idle_message(summary);
                    Ok(())
                }
            };
        }
        self.trace(now_ms, "RX", record);
        if (matches!(self.state, SessionState::Alarm | SessionState::Uncertain)
            || (self.state == SessionState::Stopping
                && (self.fault.is_some() || self.stop_recovery.is_some())))
            && (record == "ok" || record.starts_with("error:"))
        {
            return Ok(());
        }
        if record == "ok" {
            let Some(line) = self.in_flight.pop_front() else {
                return self.protocol_fault("Unexpected GRBL acknowledgement");
            };
            self.reserved_rx_bytes -= line.bytes;
            self.acknowledged_lines += 1;
            self.stream_activity = true;
            self.last_ack_or_motion_ms = now_ms;
            self.last_progress_ms = now_ms;
            if self.work_offset_barrier == Some(WorkOffsetBarrier::AwaitAck)
                && self.in_flight.is_empty()
            {
                self.work_offset_barrier = Some(WorkOffsetBarrier::Drain(now_ms));
                self.status_barrier_armed = false;
                self.status_pending = false;
            } else if self.acknowledged_lines == self.total_lines
                && self.written_lines == self.total_lines
                && self.program_cursor.as_ref().is_some_and(|cursor| {
                    let expected = self.snapshot.as_ref().map_or_else(
                        || {
                            self.direct_frame
                                .as_ref()
                                .map(|direct| direct.frame.byte_len())
                                .or_else(|| {
                                    self.low_power_frame
                                        .as_ref()
                                        .map(|frame| frame.frame.byte_len())
                                })
                        },
                        |snapshot| Some(snapshot.program.metadata().byte_len),
                    );
                    Some(cursor.bytes_read()) == expected
                })
            {
                self.status_barrier_armed = false;
                self.status_pending = true;
            } else if let Some(direct) = self.direct_frame.as_mut() {
                if direct.phase == DirectFramePhase::Approach
                    && self.acknowledged_lines == direct.frame.approach_lines()
                    && self.written_lines == direct.frame.approach_lines()
                {
                    direct.phase = DirectFramePhase::EntryBarrier;
                    self.status_barrier_armed = false;
                    self.status_pending = true;
                }
            } else if let Some(frame) = self.low_power_frame.as_mut() {
                if frame.phase == DirectFramePhase::Approach
                    && self.acknowledged_lines == frame.frame.approach_lines()
                    && self.written_lines == frame.frame.approach_lines()
                {
                    frame.phase = DirectFramePhase::EntryBarrier;
                    self.status_barrier_armed = false;
                    self.status_pending = true;
                }
            }
            if self.low_power_frame.as_ref().is_some_and(|frame| {
                frame
                    .frame
                    .power_off_acknowledged_lines()
                    .is_ok_and(|lines| self.acknowledged_lines >= lines)
            }) {
                self.powered_reset_required = false;
            }
            return Ok(());
        }
        if record.starts_with("error:") {
            self.fault = Some(Cause {
                text: format!("Controller rejected command: {record}"),
                code: ControllerCode::from_record(record),
                communication_issue: None,
            });
            self.discard_ordinary();
            self.state = SessionState::Stopping;
            self.realtime.push_back(b'!');
            return Ok(());
        }
        if record.starts_with("ALARM:") {
            self.fault = Some(Cause {
                text: record.into(),
                code: ControllerCode::from_record(record),
                communication_issue: None,
            });
            self.discard_ordinary();
            self.state = SessionState::Alarm;
            self.invalidate_coordinates();
            return Ok(());
        }
        if record.starts_with("Grbl ")
            || super::firmware::ExtendedFamily::from_banner(record).is_some()
        {
            self.invalidate_coordinates();
            if let Some(StopRecovery::AwaitReset {
                held,
                written: true,
            }) = self.stop_recovery.take()
            {
                self.stop_recovery = Some(StopRecovery::ResetObserved { held });
                self.last_progress_ms = now_ms;
                return Ok(());
            }
            if matches!(
                self.state,
                SessionState::Running | SessionState::HoldRequested | SessionState::Holding
            ) || (self.any_job_byte_written && self.state == SessionState::Stopping)
            {
                self.fault = Some(Cause::communication(
                    "Controller reset during execution; outcome is uncertain".into(),
                    super::CommunicationIssue::ControllerRestarted,
                ));
                self.discard_ordinary();
                self.state = SessionState::Uncertain;
            } else if matches!(self.state, SessionState::Ready | SessionState::Complete) {
                // Recognition and requested reset recovery own their banners.
                // A position poll must never re-establish identity by itself.
                self.fault = Some(Cause::communication(
                    "Controller restarted; reconnect before the next operation".into(),
                    super::CommunicationIssue::ControllerRestarted,
                ));
                self.discard_ordinary();
                self.state = SessionState::Error;
            }
            return Ok(());
        }
        if record.starts_with('<') && record.ends_with('>') {
            if self.work_offset_barrier.is_some()
                && self.state == SessionState::Running
                && ["<Home|", "<Door", "<Sleep", "<Jog", "<Run"]
                    .iter()
                    .any(|prefix| record.starts_with(prefix))
            {
                return self.protocol_fault("Controller left Idle before G54 confirmation");
            }
            if let Some(WorkOffsetBarrier::Confirm { polls, .. }) = self.work_offset_barrier {
                if self.state == SessionState::Running
                    && self.status_barrier_armed
                    && polls > 0
                    && self.status_outstanding_since.is_some()
                {
                    match super::coordinates::fresh_idle_wco(record) {
                        Ok(Some(actual)) => {
                            let expected = self
                                .recovered_wco
                                .expect("WCO confirmation requires a basis");
                            if let Some(axis) = (0..3).find(|&i| {
                                (actual[i] - expected[i]).abs()
                                    > super::coordinates::BASIS_AGREEMENT_EPSILON_MM
                            }) {
                                return self.protocol_fault(&format!(
                                    "G54 changed WCO on axis {} after the modal prologue",
                                    ["X", "Y", "Z"][axis]
                                ));
                            }
                            self.work_offset_barrier = None;
                        }
                        Ok(None) if polls < self.work_offset_poll_limit() => {}
                        Ok(None) => {
                            return self.protocol_fault("No fresh WCO after the G54 modal prologue")
                        }
                        Err(reason) => {
                            return self.protocol_fault(&format!("Invalid WCO after G54: {reason}"))
                        }
                    }
                }
            }
            let query_sent_ms = self.status_outstanding_since;
            let solicited = query_sent_ms.is_some();
            let confirms_resume = self.resume_phase == Some(ResumePhase::AwaitStatus)
                && self.status_outstanding_since.is_some();
            self.status_outstanding_since = None;
            if std::mem::take(&mut self.status_retries) > 0 {
                self.status_quiet_until_ms = Some(now_ms.saturating_add(STATUS_QUIET_MS));
            }
            self.status_retry_ms = None;
            self.status_retry_pending = false;
            self.idle_residue = Residue::default();
            self.damaged_status_reports = 0;
            let previous_position = self.work_position_mm;
            if self.capture_next_status {
                self.push_diagnostic(record)?;
                self.capture_next_status = false;
            }
            let fields = record[1..record.len() - 1].split('|').collect::<Vec<_>>();
            let state = fields.first().copied().unwrap_or("");
            if self.terminal_idle {
                // A second status supersedes the pending proof. Require a
                // new solicited Idle before handing off to another segment.
                self.terminal_idle = false;
                self.status_pending = true;
            }
            if self.awaiting_position_wco && state == "Idle" && solicited {
                match super::coordinates::fresh_idle_wco(record) {
                    Ok(Some(actual))
                        if self.recovered_wco.is_some_and(|expected| {
                            actual.iter().zip(expected).all(|(a, b)| {
                                (a - b).abs() <= super::coordinates::BASIS_AGREEMENT_EPSILON_MM
                            })
                        }) =>
                    {
                        self.awaiting_position_wco = false
                    }
                    Ok(None) => {}
                    _ => {
                        return self.protocol_fault(
                            "Fresh coordinate report conflicts with the recovered G54",
                        )
                    }
                }
            }
            // Keep parsing alarms and invalid reports, but a status after a
            // terminal fault cannot restore the invalidated reference.
            let accept_position = !self.awaiting_position_wco
                && !matches!(
                    self.state,
                    SessionState::Uncertain | SessionState::Alarm | SessionState::Error
                );
            let previous_coordinates = self.coordinates.latest();
            let coherent_coordinates = accept_position
                .then(|| self.coordinates.observe(record, now_ms))
                .flatten();
            if let Some(start) = &self.reviewed_coordinates {
                if state != "Alarm"
                    && coordinate_report_present(record)
                    && !coherent_coordinates.is_some_and(|position| {
                        start.matches_report(position, matches!(state, "Hold:0" | "Hold:1"), now_ms)
                    })
                {
                    *reference_changed = true;
                    return Ok(());
                }
            }
            let standalone_position = accept_position
                .then(|| standalone_work_position(record))
                .flatten();
            if (previous_coordinates.is_some() && self.coordinates.latest().is_none())
                || (coordinate_report_present(record)
                    && coherent_coordinates.is_none()
                    && standalone_position.is_none())
            {
                self.work_position_mm = None;
                self.work_position_observed_ms = None;
            }
            let record_position = standalone_position
                .or_else(|| coherent_coordinates.map(|coordinates| coordinates.work_mm));
            if let Some(position) = record_position {
                self.work_position_mm = Some(position);
                self.work_position_observed_ms = Some(now_ms);
            }
            if self.actions.waiting_idle
                && solicited
                && self.status_barrier_armed
                && state == "Idle"
                && self.state == SessionState::Running
            {
                self.actions.ready = true;
                self.actions.waiting_idle = false;
            }
            if confirms_resume && matches!(state, "Run" | "Idle") {
                if let Some(run) = self.actions() {
                    run.send(Event::Resumed);
                }
                self.resume_phase = None;
                self.control_transition_ms = None;
                self.last_ack_or_motion_ms = now_ms;
            } else if self.resume_phase == Some(ResumePhase::AwaitQuery) {
                self.status_pending = true;
            }
            if state == "Hold:1"
                && self.state == SessionState::Running
                && self.resume_phase.is_none()
            {
                self.state = SessionState::HoldRequested;
                self.control_transition_ms = Some(now_ms);
            }
            if state == "Hold:0" {
                if self.state == SessionState::Stopping {
                    if matches!(self.stop_recovery, Some(StopRecovery::AwaitHold)) {
                        self.begin_stop_reset();
                    } else if self.stop_recovery.is_none() {
                        if !self.powered_reset_required {
                            self.realtime.push_back(0x18);
                        }
                        self.state = SessionState::Uncertain;
                    }
                } else if self.state == SessionState::HoldRequested
                    || (self.state == SessionState::Running && self.resume_phase.is_none())
                {
                    self.state = SessionState::Holding;
                    if let Some(run) = self.actions() {
                        run.send(Event::Paused);
                    }
                    self.control_transition_ms = None;
                }
            } else if state == "Idle"
                && self.state == SessionState::Stopping
                && matches!(self.stop_recovery, Some(StopRecovery::AwaitHold))
                && self.status_barrier_armed
            {
                // The last move can finish before the hold reaches GRBL. Only
                // a new post-Stop status query can prove this already-idle case.
                self.begin_stop_reset();
            } else if state == "Idle"
                && self.state == SessionState::Stopping
                && query_sent_ms
                    .zip(self.reset_sent_ms)
                    .is_some_and(|(query, reset)| query >= reset.saturating_add(NO_BANNER_PROOF_MS))
                && matches!(
                    self.stop_recovery,
                    Some(StopRecovery::AwaitReset { written: true, .. })
                )
            {
                if let Some(StopRecovery::AwaitReset { held, .. }) = self.stop_recovery.take() {
                    self.stop_recovery = Some(StopRecovery::ResetObserved { held });
                    self.retain_idle_message("[Host: no reset banner; verifying read-only]");
                }
            } else if state == "Idle"
                && self
                    .direct_frame
                    .as_ref()
                    .is_some_and(|direct| direct.phase == DirectFramePhase::EntryBarrier)
                && self.status_barrier_armed
                && self.state == SessionState::Running
            {
                let Some(position) = record_position else {
                    return self.protocol_fault(
                        "Direct Frame entry status did not include a work position",
                    );
                };
                let observed = match super::quantize_frame_point(position) {
                    Ok(observed) => observed,
                    Err(_) => {
                        return self.protocol_fault(
                            "Direct Frame entry position is outside the supported range",
                        )
                    }
                };
                let expected = self.direct_frame.as_ref().unwrap().frame.entry_um();
                if !self.frame_position_matches(expected, observed) {
                    return self.frame_position_fault(
                        "Direct Frame did not reach the reviewed entry position",
                        expected,
                        observed,
                    );
                }
                self.direct_frame.as_mut().unwrap().phase = DirectFramePhase::Remainder;
                self.status_barrier_armed = false;
                self.last_progress_ms = now_ms;
            } else if state == "Idle"
                && self
                    .low_power_frame
                    .as_ref()
                    .is_some_and(|frame| frame.phase == DirectFramePhase::EntryBarrier)
                && self.status_barrier_armed
                && self.state == SessionState::Running
            {
                let Some(position) = record_position else {
                    return self.protocol_fault(
                        "Low-power Frame entry status did not include a work position",
                    );
                };
                let observed = match super::quantize_frame_point(position) {
                    Ok(observed) => observed,
                    Err(_) => {
                        return self.protocol_fault(
                            "Low-power Frame entry position is outside the supported range",
                        )
                    }
                };
                let expected = self.low_power_frame.as_ref().unwrap().frame.entry_um();
                if !self.frame_position_matches(expected, observed) {
                    return self.frame_position_fault(
                        "Low-power Frame did not reach the reviewed entry position",
                        expected,
                        observed,
                    );
                }
                self.low_power_frame.as_mut().unwrap().phase = DirectFramePhase::Remainder;
                self.status_barrier_armed = false;
                self.last_progress_ms = now_ms;
            } else if state == "Idle"
                && self.state != SessionState::Stopping
                && (self.snapshot.is_some()
                    || self.direct_frame.is_some()
                    || self.low_power_frame.is_some())
                && self.any_job_byte_written
                && self.status_barrier_armed
                && self.acknowledged_lines == self.total_lines
                && self.work_offset_barrier.is_none()
            {
                // Only the solicited terminal record can prove a typed destination.
                // Never fall back to a cached position or infer one from arbitrary G-code.
                if let Some(check) = self.snapshot.as_ref().and_then(|s| s.end_check.as_deref()) {
                    let Some(end) = coherent_coordinates.filter(|end| solicited && end.idle) else {
                        return self
                            .protocol_fault("Final position missing from requested idle report");
                    };
                    if check.jog_start.is_some_and(|start| {
                        !start.basis_compatible(end) || end.sequence <= start.sequence
                    }) {
                        return self
                            .protocol_fault("Final position has a different Jog coordinate basis");
                    }
                    let Ok(observed) = super::quantize_frame_point(end.work_mm) else {
                        return self.protocol_fault("Final position outside the supported range");
                    };
                    if !self.frame_position_matches(check.target_um, observed) {
                        return self.frame_position_fault(
                            "Final position differs from the requested target",
                            check.target_um,
                            observed,
                        );
                    }
                }
                let frame_start = self
                    .direct_frame
                    .as_ref()
                    .map(|frame| frame.frame.start_um())
                    .or_else(|| {
                        self.low_power_frame
                            .as_ref()
                            .map(|frame| frame.frame.start_um())
                    });
                if let Some(expected) = frame_start {
                    let Some(position) = record_position else {
                        return self.protocol_fault(
                            "Frame completion status did not include a work position",
                        );
                    };
                    let observed = match super::quantize_frame_point(position) {
                        Ok(observed) => observed,
                        Err(_) => {
                            return self.protocol_fault(
                                "Frame completion position is outside the supported range",
                            )
                        }
                    };
                    if !self.frame_position_matches(expected, observed) {
                        return self.frame_position_fault(
                            "Frame did not return to the reviewed captured position",
                            expected,
                            observed,
                        );
                    }
                }
                if self.diagnostic_mode {
                    self.state = SessionState::Ready;
                    self.discard_ordinary();
                    self.diagnostic_mode = false;
                    self.query_completed = true;
                    self.any_job_byte_written = false;
                } else {
                    // A reset or alarm may follow Idle in this very read.
                    // Publish completion only after consuming the whole reply.
                    self.boot_prefix_since_ms = None;
                    self.terminal_idle = true;
                }
            } else if state == "Alarm" {
                self.state = SessionState::Alarm;
                self.discard_ordinary();
                self.invalidate_coordinates();
            } else if !matches!(
                state.split(':').next().unwrap_or(""),
                "Idle" | "Run" | "Hold" | "Jog" | "Alarm" | "Door" | "Check" | "Home" | "Sleep"
            ) {
                return self.fail_protocol(Cause::communication(
                    "Unknown GRBL status state".into(),
                    super::CommunicationIssue::UnrecognizedResponse,
                ));
            }
            if self
                .direct_frame
                .as_ref()
                .is_some_and(|direct| direct.phase == DirectFramePhase::EntryBarrier)
                && self.status_barrier_armed
                && state != "Idle"
            {
                // The next entry query is paced by `tick`; see ENTRY_BARRIER_POLL_MS.
                self.status_barrier_armed = false;
            }
            if self
                .low_power_frame
                .as_ref()
                .is_some_and(|frame| frame.phase == DirectFramePhase::EntryBarrier)
                && self.status_barrier_armed
                && state != "Idle"
            {
                // The next entry query is paced by `tick`; see ENTRY_BARRIER_POLL_MS.
                self.status_barrier_armed = false;
            }
            if state == "Run"
                && self.work_position_mm.is_some()
                && self.work_position_mm != previous_position
            {
                self.last_ack_or_motion_ms = now_ms;
            }
            if matches!(
                self.state,
                SessionState::Running
                    | SessionState::HoldRequested
                    | SessionState::Holding
                    | SessionState::Stopping
            ) {
                self.status_barrier_armed = false;
            }
            if self.state == SessionState::Holding {
                self.last_ack_or_motion_ms = now_ms;
            }
            self.last_progress_ms = now_ms;
            return Ok(());
        }
        if matches!(self.state, SessionState::Ready | SessionState::Complete)
            && !self.any_job_byte_written
            && self.in_flight.is_empty()
            && record.starts_with("[MSG:")
            && record.ends_with(']')
            && !record[5..record.len() - 1].contains(['[', ']'])
        {
            self.retain_idle_message(record);
            // The runtime alone owns idle status polling and admission barriers.
            // A message must not create an untracked query or a polling flood.
            return Ok(());
        }
        if self.diagnostic_mode {
            self.push_diagnostic(record)?;
            return Ok(());
        }
        // A report that lost its tail on the wire proves nothing: the query it
        // answered stays outstanding. An acknowledgement that ran into it is
        // still exactly one acknowledgement.
        if !self.residue_tolerated()
            && !matches!(
                self.state,
                SessionState::Alarm
                    | SessionState::Uncertain
                    | SessionState::Error
                    | SessionState::Disconnected
            )
            && self.damaged_status_reports < controller_text::DAMAGED_STATUS_LIMIT
        {
            if let Some(acknowledged) = controller_text::damaged_status(record) {
                self.damaged_status_reports += 1;
                self.retain_idle_message(&format!(
                    "[Host: damaged status report ignored: {record}]"
                ));
                return if acknowledged {
                    self.handle_record("ok", now_ms, reference_changed)
                } else {
                    Ok(())
                };
            }
        }
        // Informational pushes are not command responses or liveness proof.
        // Alarms, reset banners and status use their own branches. A critical
        // message must not replace the cause of an already terminal session.
        match controller_text::message(record) {
            Some(Message::Informational) => {
                self.retain_idle_message(record);
                return Ok(());
            }
            Some(Message::Critical)
                if matches!(self.state, SessionState::Alarm | SessionState::Uncertain) =>
            {
                self.retain_idle_message(record);
                return Ok(());
            }
            Some(Message::Critical) => {}
            None if self.reset_window_open() => return self.discard_reset_residue(record),
            None if self.idle_tolerant() && !controller_text::critical_text(record) => {
                return self.discard_reset_residue(record)
            }
            None => {}
        }
        self.fail_protocol(Cause::communication(
            format!("Unknown GRBL response: {record}"),
            super::CommunicationIssue::UnrecognizedResponse,
        ))
    }

    fn protocol_fault<T>(&mut self, message: &str) -> Result<T, String> {
        self.fail_protocol(message.into())
    }

    fn fail_protocol<T>(&mut self, cause: Cause) -> Result<T, String> {
        self.stop_recovery = None;
        self.query_completed = false;
        self.invalidate_coordinates();
        let message = cause.text.clone();
        self.fault = Some(cause);
        self.discard_ordinary();
        self.state = if self.any_job_byte_written {
            SessionState::Uncertain
        } else {
            SessionState::Error
        };
        Err(message)
    }

    fn invalidate_coordinates(&mut self) {
        self.coordinates.invalidate();
        self.work_position_mm = None;
        self.work_position_observed_ms = None;
    }

    fn work_offset_poll_limit(&self) -> u8 {
        if self.cv50_work_offset {
            super::observation::CV50_WORK_OFFSET_POLLS
        } else {
            super::observation::WORK_OFFSET_POLLS
        }
    }

    fn discard_ordinary(&mut self) {
        self.finish_actions(Event::Error);
        self.drain_before_retry = false;
        self.reviewed_coordinates = None;
        self.boot_prefix_since_ms = None;
        self.fragment_since_ms = None;
        self.terminal_idle = false;
        self.work_offset_barrier = None;
        self.resume_phase = None;
        self.realtime.retain(|byte| *byte != b'~');
        self.staged_line = None;
        self.current = None;
        self.program_cursor = None;
        self.snapshot = None;
        self.direct_frame = None;
        self.low_power_frame = None;
        self.in_flight.clear();
        self.reserved_rx_bytes = 0;
        self.status_pending = false;
        self.status_barrier_armed = false;
        self.status_outstanding_since = None;
    }

    fn retain_idle_message(&mut self, record: &str) {
        const MAX_IDLE_MESSAGES: usize = 128;
        const MAX_IDLE_BYTES: usize = 32 * 1024;
        while self.idle_messages.len() >= MAX_IDLE_MESSAGES
            || self.idle_message_bytes.saturating_add(record.len()) > MAX_IDLE_BYTES
        {
            let Some(old) = self.idle_messages.pop_front() else {
                break;
            };
            self.idle_message_bytes -= old.len();
            self.idle_messages_dropped = self.idle_messages_dropped.saturating_add(1);
        }
        self.idle_message_bytes += record.len();
        self.idle_messages.push_back(record.to_owned());
        self.diagnostic_revision = self.diagnostic_revision.wrapping_add(1);
    }

    fn push_diagnostic(&mut self, record: &str) -> Result<(), String> {
        if self.diagnostic_records.len() >= MAX_DIAGNOSTIC_RECORDS
            || self.diagnostic_bytes.saturating_add(record.len()) > MAX_DIAGNOSTIC_BYTES
        {
            return self.protocol_fault("GRBL diagnostic response exceeds supported limits");
        }
        self.diagnostic_revision = self.diagnostic_revision.wrapping_add(1);
        self.diagnostic_bytes += record.len();
        self.diagnostic_records.push_back(record.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_execution_requires_a_bound_identity_for_every_entrypoint() {
        let mut profile = profile();
        profile.version_prefix = MachineProfile::AUTOMATIC_FIRMWARE.into();
        let mut session = GrblSession::new(profile.clone(), 100).unwrap();
        assert!(session.start(snapshot(b"G1 X1 F100 S0\n"), 0).is_err());
        assert!(session
            .start_direct_frame(direct_frame(), 0, &AtomicBool::new(false))
            .is_err());
        assert!(session
            .start_low_power_frame(low_power_frame(), 0, &AtomicBool::new(false))
            .is_err());
        assert_eq!(session.state(), SessionState::Ready);
        assert!(session.next_write().unwrap().is_none());
        assert_eq!(session.profile(), &profile);
    }

    #[test]
    fn automatic_wire_binding_keeps_the_profile_and_refuses_an_identity_switch() {
        let mut profile = profile();
        profile.version_prefix = MachineProfile::AUTOMATIC_FIRMWARE.into();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/firmware/grbl-1.1h.json"))
                .unwrap();
        let mut reader = super::super::observation::ObservationSession::for_profile(&profile);
        for stage in fixture["stages"].as_array().unwrap() {
            let pending = reader.next_write().unwrap_or_default().to_vec();
            assert_eq!(pending, stage["query"].as_str().unwrap().as_bytes());
            if !pending.is_empty() {
                reader.written(pending.len()).unwrap();
            }
            reader.feed(stage["reply"].as_str().unwrap().as_bytes());
        }
        let observed = reader.finish(7, 42).unwrap();
        let mut session = GrblSession::new(profile.clone(), 100).unwrap();
        session.seed_controller_observation(&observed).unwrap();
        assert_eq!(session.profile(), &profile);
        assert_eq!(
            session.bound_dialect().map(ControllerDialect::key),
            Some("1.1h")
        );
        let mut changed = observed.clone();
        changed.banner_version = "1.1f".into();
        changed.build.version = "1.1f.20170801".into();
        assert!(session.seed_controller_observation(&changed).is_err());
        assert_eq!(
            session.bound_dialect().map(ControllerDialect::key),
            Some("1.1h")
        );
        session.start(snapshot(b"G1 X1 F100 S0\n"), 0).unwrap();
        assert_eq!(
            session.next_write().unwrap().unwrap().bytes,
            b"G1 X1 F100 S0\n"
        );
    }

    #[test]
    fn audit_status_coordinates_are_invariant_under_every_byte_split() {
        let transcript = b"<Idle|WPos:-2.500,3.250,0|FS:0,0>\r\n";
        let mut whole = GrblSession::new(profile(), 1_000).unwrap();
        whole.receive(transcript, 10).unwrap();
        for split in 0..=transcript.len() {
            let mut fragmented = GrblSession::new(profile(), 1_000).unwrap();
            fragmented.receive(&transcript[..split], 10).unwrap();
            fragmented.receive(&transcript[split..], 10).unwrap();
            assert_eq!(fragmented.state(), whole.state(), "split {split}");
            assert_eq!(
                fragmented.work_position_mm(10, 1_000),
                whole.work_position_mm(10, 1_000),
                "split {split}"
            );
        }
        assert_eq!(whole.work_position_mm(10, 1_000), Some([-2.5, 3.25]));
    }

    use crate::machine::{
        BuildObservation, ControllerObservation, CoordinateMode, DirectFrame, FrameProposal,
        HomingAssumption, LowPowerFrame, LowPowerFrameAdmission, ObservedControllerState,
        OriginCorner, ParserObservation, PoweredControllerProof, SettingsObservation,
    };
    use std::fs::OpenOptions;

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual-grbl".into(),
            name: "Virtual GRBL".into(),
            serial_port: "/dev/virtual".into(),
            baud: 115_200,
            workspace_mm: [400., 400.],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn snapshot(bytes: &[u8]) -> ExecutionSnapshot {
        ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec())).unwrap()
    }

    fn direct_frame() -> DirectFrame {
        let plan_id = "a".repeat(64);
        let bytes = Arc::new(b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X20.000 Y10.000 F1000.000 S0\nG1 X20.000 Y20.000 F1000.000 S0\nG1 X10.000 Y20.000 F1000.000 S0\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n".to_vec());
        let proposal = FrameProposal {
            source_plan_id: plan_id.clone(),
            source_bounds_um: [10_000, 10_000, 20_000, 20_000],
            anchor_target_um: [10_000, 10_000],
            translation_um: [0, 0],
            start_um: [0, 0],
            perimeter_um: vec![
                [10_000, 10_000],
                [20_000, 10_000],
                [20_000, 20_000],
                [10_000, 20_000],
            ],
            snapshot: ExecutionSnapshot::new(plan_id, bytes).unwrap(),
        };
        DirectFrame::admit(&proposal, &AtomicBool::new(false)).unwrap()
    }

    fn direct_frame_at_entry_barrier() -> GrblSession {
        let mut session = GrblSession::new(profile(), 100).unwrap();
        session
            .start_direct_frame(direct_frame(), 0, &AtomicBool::new(false))
            .unwrap();
        for now in 1..=5 {
            write_pending(&mut session, now);
            session.receive(b"ok\n", now).unwrap();
        }
        assert_eq!(write_pending(&mut session, 6).kind, WriteKind::Status);
        session
    }

    fn direct_frame_at_completion_barrier() -> GrblSession {
        let mut session = direct_frame_at_entry_barrier();
        session
            .receive(b"<Idle|WPos:10.000,10.000,0>\n", 7)
            .unwrap();
        while session.progress().acknowledged_lines < session.progress().total_lines {
            write_pending(&mut session, 8);
            session.receive(b"ok\n", 8).unwrap();
        }
        assert_eq!(write_pending(&mut session, 9).kind, WriteKind::Status);
        session
    }

    /// 725: a moving controller is asked again on a fixed cadence, not on
    /// every reply, and the idle proof still needs a query sent at the barrier.
    #[test]
    fn frame725_entry_barrier_paces_status_queries_for_both_frames() {
        for mut session in [
            direct_frame_at_entry_barrier(),
            low_power_at_entry_barrier(),
        ] {
            // The direct helper uses a 100 ms watchdog, shorter than the cadence.
            session.timeout_ms = 1_000;
            let mut queries = 0;
            let mut sent = 6;
            for now in 7..=1_006 {
                session.tick(now);
                if let Some(pending) = session.next_write().unwrap() {
                    assert_eq!(
                        pending.kind,
                        WriteKind::Status,
                        "at {now}: {:?} {:?}",
                        pending.bytes,
                        session.fault()
                    );
                    assert_eq!(now - sent, ENTRY_BARRIER_POLL_MS);
                    session.advance_write(pending.kind, 1, now).unwrap();
                    sent = now;
                    queries += 1;
                }
                if now == sent + 2 {
                    // Motion keeps the stall watchdog quiet, as on a real approach.
                    let moving = format!("<Run|WPos:{0}.000,{0}.000,0|FS:1000,0>\n", queries);
                    session.receive(moving.as_bytes(), now).unwrap();
                }
            }
            assert_eq!(queries, 8);
            assert_eq!(session.state(), SessionState::Running);
            // The eighth query is still unanswered: its idle reply is the proof.
            assert_eq!(sent, 1_006);
            session
                .receive(b"<Idle|WPos:10.000,10.000,0|FS:0,0>\n", sent + 2)
                .unwrap();
            assert_eq!(
                session.next_write().unwrap().unwrap().kind,
                WriteKind::Ordinary
            );
        }
    }

    #[test]
    fn recovery335_step_quantized_entry_and_return_keep_fresh_barriers() {
        let mut session = direct_frame_at_entry_barrier();
        // A10.000 work target plus0.003 G54 offset rounds to10.000 machine
        // at80 steps/mm. The report therefore legitimately says9.997 work.
        session.seed_parameter_wco([0.003, 0.003, 0.]).unwrap();
        session.frame_position_tolerance_um = [8; 2];
        session
            .receive(b"<Idle|MPos:10.000,10.000,0>\n", 7)
            .unwrap();
        assert_eq!(session.state(), SessionState::Running);
        assert_eq!(
            session.next_write().unwrap().unwrap().kind,
            WriteKind::Ordinary
        );
        while session.progress().acknowledged_lines < session.progress().total_lines {
            write_pending(&mut session, 8);
            session.receive(b"ok\n", 8).unwrap();
        }
        assert_eq!(session.state(), SessionState::Running);
        write_pending(&mut session, 9);
        session.receive(b"<Idle|MPos:0.000,0.000,0>\n", 10).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    #[test]
    fn recovery335_position_bound_rejects_wrong_axes_and_applies_to_powered_entry() {
        for offset in [-9, 9] {
            let mut session = direct_frame_at_entry_barrier();
            session.frame_position_tolerance_um = [8, 3];
            let record = format!("<Idle|WPos:{:.3},10,0>\n", 10. + f64::from(offset) / 1000.);
            assert!(session.receive(record.as_bytes(), 7).is_err());
            assert!(session.fault().unwrap().contains("bound_um=[8, 3]"));
            assert!(session.next_write().unwrap().is_none());
        }
        let mut narrow_y = direct_frame_at_entry_barrier();
        narrow_y.frame_position_tolerance_um = [8, 3];
        assert!(narrow_y
            .receive(b"<Idle|WPos:10.008,10.004,0>\n", 7)
            .is_err());
        let mut powered = low_power_at_entry_barrier();
        powered.frame_position_tolerance_um = [8, 3];
        powered.receive(b"<Idle|WPos:10.008,9.997,0>\n", 7).unwrap();
        assert_eq!(powered.state(), SessionState::Running);
        assert_eq!(powered.next_write().unwrap().unwrap().bytes, b"M4 S0\n");
        let mut missing = low_power_at_entry_barrier();
        missing.frame_position_tolerance_um = [8; 2];
        assert!(missing.receive(b"<Idle|FS:0,0>\n", 7).is_err());
        assert!(!missing.take_powered_reset_required());
    }

    fn low_power_frame() -> LowPowerFrame {
        let proof = PoweredControllerProof {
            controller: ControllerObservation {
                connection_epoch: 7,
                banner_version: "1.1h".into(),
                build: BuildObservation {
                    vendor_notice: None,
                    creality_build: None,
                    grblhal_xyz: false,
                    fluidnc_laser: false,
                    version: "1.1h.20190825".into(),
                    options: "V".into(),
                    planner_blocks: Some(15),
                    rx_buffer_bytes: Some(128),
                },
                settings: SettingsObservation {
                    report_inches: false,
                    homing_enabled: true,
                    spindle_max: 1_000,
                    spindle_min: 0,
                    laser_mode: true,
                    xy_steps_per_mm: Some([80., 80.]),
                },
                parser: ParserObservation {
                    modes: ["G54", "G17", "G21", "G90", "G94", "M5", "S0"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                },
                coordinate_basis: super::super::observation::CoordinateBasisObservation {
                    recovered_axis: None,
                    g54_mm: [0.0; 3],
                    g92_mm: [0.0; 3],
                    tlo_mm: 0.0,
                },
                controller_state: ObservedControllerState::Idle,
                completed_at_ms: 1,
                cv50_g54_status: None,
                double_crlf: false,
            },
            g92_offset_mm: [0.0; 3],
            startup_blocks: [String::new(), String::new()],
        };
        let plan_id = "a".repeat(64);
        let bytes = Arc::new(b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X20.000 Y10.000 F1000.000 S0\nG1 X20.000 Y20.000 F1000.000 S0\nG1 X10.000 Y20.000 F1000.000 S0\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n".to_vec());
        let proposal = FrameProposal {
            source_plan_id: plan_id.clone(),
            source_bounds_um: [10_000, 10_000, 20_000, 20_000],
            anchor_target_um: [10_000, 10_000],
            translation_um: [0, 0],
            start_um: [0, 0],
            perimeter_um: vec![
                [10_000, 10_000],
                [20_000, 10_000],
                [20_000, 20_000],
                [10_000, 20_000],
            ],
            snapshot: ExecutionSnapshot::new(plan_id, bytes).unwrap(),
        };
        LowPowerFrame::admit(
            LowPowerFrameAdmission {
                proposal: &proposal,
                profile: &profile(),
                observation: &proof,
                connection_epoch: 7,
                power_s: 10,
            },
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    fn low_power_at_entry_barrier() -> GrblSession {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session
            .start_low_power_frame(low_power_frame(), 0, &AtomicBool::new(false))
            .unwrap();
        for now in 1..=5 {
            write_pending(&mut session, now);
            session.receive(b"ok\n", now).unwrap();
        }
        write_pending(&mut session, 6);
        session
    }

    fn low_power_after_m4_partial() -> GrblSession {
        let mut session = low_power_at_entry_barrier();
        session
            .receive(b"<Idle|WPos:10.000,10.000,0>\n", 7)
            .unwrap();
        session.advance_write(WriteKind::Ordinary, 1, 8).unwrap();
        session
    }

    #[test]
    fn direct_frame_waits_at_entry_without_resetting_progress_or_false_complete() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session
            .start_direct_frame(direct_frame(), 0, &AtomicBool::new(false))
            .unwrap();
        for now in 1..=5 {
            let pending = write_pending(&mut session, now);
            assert_eq!(pending.kind, WriteKind::Ordinary);
            session.receive(b"ok\n", now).unwrap();
        }
        assert_eq!(session.progress().acknowledged_lines, 5);
        assert_eq!(session.state(), SessionState::Running);
        let status = write_pending(&mut session, 6);
        assert_eq!(status.kind, WriteKind::Status);
        session.receive(b"<Run|WPos:10.000,10.000,0>\n", 7).unwrap();
        // 725: the entry query repeats on its cadence, not on the reply.
        assert!(session.next_write().unwrap().is_none());
        session.tick(131);
        let retry = write_pending(&mut session, 131);
        assert_eq!(retry.kind, WriteKind::Status);
        session
            .receive(b"<Idle|WPos:10.000,10.000,0>\n", 132)
            .unwrap();
        assert_eq!(session.progress().acknowledged_lines, 5);
        assert_eq!(
            session.next_write().unwrap().unwrap().kind,
            WriteKind::Ordinary
        );

        while session.progress().acknowledged_lines < session.progress().total_lines {
            let pending = write_pending(&mut session, 133);
            assert_eq!(pending.kind, WriteKind::Ordinary);
            session.receive(b"ok\n", 133).unwrap();
        }
        assert_eq!(session.state(), SessionState::Running);
        let final_status = write_pending(&mut session, 134);
        assert_eq!(final_status.kind, WriteKind::Status);
        session
            .receive(b"<Idle|WPos:0.000,0.000,0>\n", 135)
            .unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    #[test]
    fn low_power_frame_arms_on_first_m4_byte_and_reset_is_consumed_once() {
        let mut session = low_power_after_m4_partial();
        assert!(session.take_powered_reset_required());
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(!session.take_powered_reset_required());
        assert!(session.next_write().unwrap().is_none());
    }

    #[test]
    fn low_power_entry_requires_fresh_exact_idle_position_before_m4() {
        let mut missing = low_power_at_entry_barrier();
        assert!(missing.receive(b"<Idle|FS:0,0>\n", 7).is_err());
        assert!(!missing.take_powered_reset_required());

        let mut wrong = low_power_at_entry_barrier();
        assert!(wrong.receive(b"<Idle|WPos:9.999,10.000,0>\n", 7).is_err());
        assert!(!wrong.take_powered_reset_required());
    }

    #[test]
    fn low_power_faults_keep_reset_latched_without_releasing_remainder() {
        let mut alarm = low_power_after_m4_partial();
        alarm.receive(b"ALARM:1\n", 9).unwrap();
        assert_eq!(alarm.state(), SessionState::Alarm);
        assert!(alarm.take_powered_reset_required());
        assert!(!alarm.take_powered_reset_required());

        let mut reset = low_power_after_m4_partial();
        reset.receive(b"Grbl 1.1h ['$' for help]\n", 9).unwrap();
        assert_eq!(reset.state(), SessionState::Uncertain);
        assert!(reset.take_powered_reset_required());

        let mut disconnected = low_power_after_m4_partial();
        disconnected.disconnect();
        assert_eq!(disconnected.state(), SessionState::Uncertain);
        assert!(disconnected.take_powered_reset_required());
    }

    #[test]
    fn wrong_direct_frame_entry_is_uncertain_and_never_releases_remainder() {
        let mut session = direct_frame_at_entry_barrier();
        assert!(session.receive(b"<Idle|WPos:9.999,10.000,0>\n", 7).is_err());
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(session.next_write().unwrap().is_none());
    }

    #[test]
    fn cached_entry_position_cannot_authorize_an_idle_record_without_wpos() {
        let mut session = direct_frame_at_entry_barrier();
        session.timeout_ms = 1_000;
        session.receive(b"<Run|WPos:10.000,10.000,0>\n", 7).unwrap();
        session.tick(131);
        assert_eq!(write_pending(&mut session, 131).kind, WriteKind::Status);
        assert!(session.receive(b"<Idle|FS:0,0>\n", 132).is_err());
        assert_eq!(session.state(), SessionState::Uncertain);
        assert_eq!(session.progress().fully_written_lines, 5);
        assert!(session.next_write().unwrap().is_none());
    }

    #[test]
    fn frame_completion_requires_current_exact_position_not_cached_wpos() {
        let mut missing = direct_frame_at_completion_barrier();
        assert!(missing.receive(b"<Idle|FS:0,0>\n", 10).is_err());
        assert_eq!(missing.state(), SessionState::Uncertain);

        let mut wrong = direct_frame_at_completion_barrier();
        assert!(wrong
            .receive(b"<Idle|WPos:0.001,0.000,0|FS:0,0>\n", 10)
            .is_err());
        assert_eq!(wrong.state(), SessionState::Uncertain);
    }

    #[test]
    fn audit_status_write_does_not_hide_missing_response_and_hold_stays_observed() {
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"ok\n", 2).unwrap();
        write_pending(&mut session, 3);
        session.tick(1004);
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(session.fault().unwrap().contains("status response"));
        assert_eq!(
            session.fault_cause().unwrap().communication_issue,
            Some(super::super::CommunicationIssue::ResponseTimeout)
        );
        assert!(session.next_write().unwrap().is_some()); // reset, never ordinary replay

        let mut held = GrblSession::new(profile(), 1000).unwrap();
        held.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut held, 1);
        held.hold().unwrap();
        write_pending(&mut held, 2);
        held.receive(b"<Hold:0|WPos:0,0,0>\n", 3).unwrap();
        for now in (253..30_000).step_by(250) {
            held.tick(now);
            let query = held.next_write().unwrap().unwrap();
            assert_eq!(query.kind, WriteKind::Status);
            held.advance_write(query.kind, 1, now).unwrap();
            held.receive(b"<Hold:0|WPos:0,0,0>\n", now + 1).unwrap();
            assert_eq!(held.state(), SessionState::Holding);
        }
        held.resume().unwrap();
        assert_eq!(held.state(), SessionState::Running);
    }

    #[test]
    fn audit_motion_progress_allows_slow_ack_but_unrelated_status_cannot_hide_lost_ack() {
        for moving in [false, true] {
            let mut session = GrblSession::new(profile(), 1000).unwrap();
            session.start(snapshot(b"G1 X1\n"), 0).unwrap();
            write_pending(&mut session, 1);
            for now in (250..2000).step_by(250) {
                session.tick(now);
                if session.state() == SessionState::Uncertain {
                    break;
                }
                let query = session.next_write().unwrap().unwrap();
                session.advance_write(query.kind, 1, now).unwrap();
                let x = if moving { now as f64 / 10000. } else { 0. };
                session
                    .receive(format!("<Run|WPos:{x},0,0>\n").as_bytes(), now + 1)
                    .unwrap();
            }
            if moving {
                assert_eq!(session.state(), SessionState::Running);
                session.receive(b"ok\n", 2001).unwrap();
                write_pending(&mut session, 2002);
                session.receive(b"<Idle|WPos:1,0,0>\n", 2003).unwrap();
                assert_eq!(session.state(), SessionState::Complete);
            } else {
                assert_eq!(session.state(), SessionState::Uncertain);
            }
        }
    }

    #[test]
    fn frame333_new_ack_interval_after_drained_barrier_does_not_extend_existing_flight() {
        for existing_flight in [false, true] {
            let mut session = GrblSession::new(profile(), 1000).unwrap();
            session.receive(b"<Idle|WPos:0,0,0>\n", 0).unwrap();
            session.start(snapshot(b"G1 X1\nG1 X2\n"), 0).unwrap();
            write_pending(&mut session, 1);
            if !existing_flight {
                session.receive(b"ok\n", 2).unwrap();
            }
            // A healthy barrier/hold can outlive the previous ACK interval.
            session.receive(b"<Run|WPos:0,0,0>\n", 1500).unwrap();
            assert_eq!(write_pending(&mut session, 1501).kind, WriteKind::Ordinary);
            session.tick(1502);
            assert_eq!(
                session.state(),
                if existing_flight {
                    SessionState::Uncertain
                } else {
                    SessionState::Running
                }
            );
            if existing_flight {
                assert_eq!(
                    session.fault_cause().unwrap().communication_issue,
                    Some(super::super::CommunicationIssue::AcknowledgementTimeout)
                );
            }
        }
    }

    #[test]
    fn audit_query_issued_before_final_ack_cannot_confirm_completion() {
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.tick(250);
        write_pending(&mut session, 250);
        session.receive(b"ok\n", 251).unwrap();
        assert!(session.next_write().unwrap().is_none());
        session.receive(b"<Idle|WPos:0,0,0>\n", 252).unwrap();
        assert_eq!(session.state(), SessionState::Running);
        write_pending(&mut session, 253);
        session.receive(b"<Run|WPos:0.1,0,0>\n", 254).unwrap();
        assert_eq!(session.state(), SessionState::Running);
        assert!(session
            .console_evidence()
            .iter()
            .any(|line| line.contains("TX") && line.contains("?")));
    }

    #[test]
    fn audit_delayed_planner_run_keeps_polling_until_real_idle() {
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"ok\n", 2).unwrap();
        write_pending(&mut session, 3);
        session.receive(b"<Run|WPos:0,0,0>\n", 4).unwrap();
        for now in (254..90_000).step_by(250) {
            session.tick(now);
            assert_eq!(session.state(), SessionState::Running);
            let poll = session
                .next_write()
                .unwrap()
                .expect("must keep observing physical motion after final ACK");
            assert_eq!(poll.kind, WriteKind::Status);
            session.advance_write(poll.kind, 1, now).unwrap();
            session
                .receive(
                    format!("<Run|WPos:{},0,0>\n", now as f64 / 100000.).as_bytes(),
                    now + 1,
                )
                .unwrap();
        }
        session.tick(90_254);
        let poll = session.next_write().unwrap().unwrap();
        session.advance_write(poll.kind, 1, 90_254).unwrap();
        session.receive(b"<Idle|WPos:1,0,0>\n", 90_255).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
        let execution = session.console_evidence();
        for now in (91_000..191_000).step_by(500) {
            session.request_status().unwrap();
            write_pending(&mut session, now);
            session.receive(b"<Idle|WPos:1,0,0>\n", now + 1).unwrap();
        }
        assert_eq!(
            session.console_evidence(),
            execution,
            "idle monitoring must not evict the final execution evidence"
        );
    }

    #[test]
    fn verify835_jog_cannot_confirm_a_matching_target_on_a_changed_basis() {
        let mut s = GrblSession::new(profile(), 1000).unwrap();
        s.receive(b"<Idle|WPos:0,0,0|WCO:0,0,0>\n", 0).unwrap();
        let start = s.latest_coordinates().unwrap();
        let jog = snapshot(b"$J=G21 G90 X5 Y0 F1000\n").with_jog_end([5000, 0], start);
        s.start_coordinate_operation(jog, 1, &AtomicBool::new(false))
            .unwrap();
        write_pending(&mut s, 2);
        s.receive(b"ok\n", 3).unwrap();
        assert_eq!(write_pending(&mut s, 4).kind, WriteKind::Status);
        let reason = s.receive(b"<Idle|WPos:5,0,0|WCO:1,0,0>\n", 5).unwrap_err();
        assert!(reason.contains("basis"), "{reason}");
        assert_eq!(s.state(), SessionState::Uncertain);
    }

    #[test]
    fn verify835_final_report_must_itself_prove_both_axes() {
        for (report, success) in [
            ("<Idle|WPos:3.008,3.997,0>", true),
            ("<Idle|WPos:3.009,4,0>", false),
            ("<Idle|WPos:3,4.004,0>", false),
            ("<Idle|WPos:0,0,0>", false),
            ("<Idle|FS:0,0>", false),
        ] {
            let mut s = GrblSession::new(profile(), 1000).unwrap();
            s.seed_parameter_wco([0.; 3]).unwrap();
            s.frame_position_tolerance_um = [8, 3];
            s.receive(b"<Idle|WPos:3,4,0>\n", 0).unwrap();
            s.start(snapshot(b"G1 X3 Y4 S0\n").with_plan_end([3000, 4000]), 1)
                .unwrap();
            write_pending(&mut s, 2);
            s.receive(b"ok\n", 3).unwrap();
            assert_eq!(write_pending(&mut s, 4).kind, WriteKind::Status);
            s.receive(&report.as_bytes()[..4], 5).unwrap();
            assert_ne!(s.state(), SessionState::Complete);
            assert_eq!(
                s.receive(format!("{}\n", &report[4..]).as_bytes(), 6)
                    .is_ok(),
                success,
                "{report}"
            );
            if success {
                assert_eq!(s.state(), SessionState::Complete);
            } else {
                assert_eq!(s.state(), SessionState::Uncertain);
                assert!(s.latest_coordinates().is_none());
            }
        }
    }

    #[test]
    fn ordinary_program_completion_does_not_gain_frame_position_contract() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"ok\n", 2).unwrap();
        assert_eq!(write_pending(&mut session, 3).kind, WriteKind::Status);
        session.receive(b"<Idle|FS:0,0>\n", 4).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    #[test]
    fn direct_frame_barrier_faults_discard_remainder_and_hold_cannot_skip_gate() {
        let mut alarm = direct_frame_at_entry_barrier();
        alarm.receive(b"ALARM:1\n", 7).unwrap();
        assert_eq!(alarm.state(), SessionState::Alarm);
        assert!(alarm.next_write().unwrap().is_none());

        let mut reset = direct_frame_at_entry_barrier();
        reset.receive(b"Grbl 1.1h ['$' for help]\n", 7).unwrap();
        assert_eq!(reset.state(), SessionState::Uncertain);
        assert!(reset.next_write().unwrap().is_none());

        let mut disconnected = direct_frame_at_entry_barrier();
        disconnected.disconnect();
        assert_eq!(disconnected.state(), SessionState::Uncertain);
        assert!(disconnected.next_write().unwrap().is_none());

        let mut timed_out = direct_frame_at_entry_barrier();
        timed_out.tick(107);
        assert_eq!(timed_out.state(), SessionState::Uncertain);

        let mut stopped = direct_frame_at_entry_barrier();
        stopped.stop().unwrap();
        assert_eq!(
            stopped.next_write().unwrap().unwrap().kind,
            WriteKind::Realtime
        );
        assert_eq!(stopped.progress().fully_written_lines, 5);

        let mut held = direct_frame_at_entry_barrier();
        held.hold().unwrap();
        write_pending(&mut held, 7);
        held.receive(b"<Hold:0|WPos:10.000,10.000,0>\n", 8).unwrap();
        held.resume().unwrap();
        assert_eq!(write_pending(&mut held, 9).kind, WriteKind::Realtime);
        assert_eq!(write_pending(&mut held, 10).kind, WriteKind::Status);
        held.receive(b"<Idle|WPos:10.000,10.000,0>\n", 11).unwrap();
        assert_eq!(held.progress().fully_written_lines, 5);
        assert_eq!(
            held.next_write().unwrap().unwrap().kind,
            WriteKind::Ordinary
        );
    }

    #[test]
    fn generic_session_reserves_all_direct_frame_marker_versions() {
        for marker in [
            "(SparkLine reviewed direct frame v1)\n",
            "(SparkLine reviewed direct frame v2)\n",
            "(SparkLine reviewed direct frame future)\n",
        ] {
            let snapshot = snapshot(format!("{marker}M5\n").as_bytes());
            let mut session = GrblSession::new(profile(), 100).unwrap();
            assert!(session.start(snapshot, 0).is_err());
            assert_eq!(session.state(), SessionState::Ready);
        }
    }

    fn spooled_snapshot(bytes: Vec<u8>, directory: &std::path::Path) -> ExecutionSnapshot {
        let source = ProgramSource::admit_spooled_for_test(Arc::new(bytes), directory).unwrap();
        let plan_id = source.metadata().sha256.clone();
        ExecutionSnapshot::from_program(plan_id, source).unwrap()
    }

    #[test]
    fn air792_no_motion_before_coolant_acknowledgement() {
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(snapshot(b"M8\nG1 X2\nM9\n"), 0).unwrap();
        assert_eq!(write_pending(&mut session, 1).bytes, b"M8\n");
        assert!(session.next_write().unwrap().is_none());
        let _ = session.receive(b"error:20\n", 2);
        assert_ne!(session.state(), SessionState::Running);
        assert_eq!(session.progress().fully_written_lines, 1);
    }

    #[cfg(unix)]
    #[test]
    fn air792_required_action_stays_interruptible_and_rejects_late_answers() {
        use crate::machine::automation::{Action, Hook, Mode, Settings};
        let mut start = Hook::new(Event::Start);
        start.mode = Mode::Required;
        start.action = Action::Script;
        start.target = "/usr/bin/false".into();
        let run = Run::new(Settings {
            hooks: vec![start],
            ..Default::default()
        })
        .unwrap();
        let mut job = snapshot(b"G1 X2\n");
        job.automation = Some(run.clone());
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(job, 0).unwrap();
        assert!(session.next_write().unwrap().is_none());
        for _ in 0..200 {
            if run.status().failed.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(run.status().failed, Some(Event::Start));
        assert!(session.next_write().unwrap().is_none());
        session.stop().unwrap();
        assert_eq!(write_pending(&mut session, 1).bytes, b"!");
        run.monitor().retry();
        assert_eq!(session.progress().fully_written_lines, 0);
        assert_eq!(session.state(), SessionState::Stopping);
    }

    #[cfg(unix)]
    #[test]
    fn air_shutdown_external_reset_precedes_the_first_line_and_requires_idle() {
        use crate::machine::automation::{Action, Air, Hook, Mode, Settings};
        let hooks = [Event::AirOn, Event::AirOff].map(|event| {
            let mut hook = Hook::new(event);
            hook.mode = Mode::Required;
            hook.action = Action::Script;
            hook.target = "/usr/bin/true".into();
            hook.delay_ms = 50;
            hook
        });
        let mut run = Run::new(Settings {
            air: Air::External,
            whole_job: false,
            hooks: hooks.to_vec(),
        })
        .unwrap();
        run.initial_air_off = true;
        let mut job = snapshot(b"G21\nG1 X2\nM5\n");
        job.automation = Some(run.clone());
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(job, 0).unwrap();
        assert!(session.next_write().unwrap().is_none());
        assert_eq!(write_pending(&mut session, 1).kind, WriteKind::Status);
        session.receive(b"<Idle|MPos:0,0,0>\n", 2).unwrap();
        assert!(session.next_write().unwrap().is_none());
        assert_eq!(run.status().waiting, Some(Event::AirOff));
        for _ in 0..300 {
            if run.status().waiting.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(write_pending(&mut session, 3).bytes, b"G21\n");
        session.receive(b"ok\n", 4).unwrap();
        assert_eq!(write_pending(&mut session, 5).bytes, b"G1 X2\n");
    }

    #[cfg(unix)]
    #[test]
    fn air798_interrupted_session_keeps_realtime_stop_and_releases_external_relay() {
        use crate::machine::automation::{Action, Air, Hook, Mode, Settings};
        for event in [Event::Stopped, Event::Error, Event::Disconnected] {
            let hooks = [Event::AirOn, Event::AirOff].map(|event| {
                let mut hook = Hook::new(event);
                hook.mode = Mode::Required;
                hook.action = Action::Script;
                hook.target = "/usr/bin/true".into();
                hook
            });
            let run = Run::new(Settings {
                air: Air::External,
                whole_job: true,
                hooks: hooks.to_vec(),
            })
            .unwrap();
            let mut job = snapshot(
                b"G21
(SL air on)
G1 X2
(SL air off)
M5
",
            );
            job.automation = Some(run.clone());
            let mut session = GrblSession::new(profile(), 1000).unwrap();
            session.start(job, 0).unwrap();
            assert_eq!(
                write_pending(&mut session, 1).bytes,
                b"G21
"
            );
            session
                .receive(
                    b"ok
", 2,
                )
                .unwrap();
            assert!(session.next_write().unwrap().is_none());
            assert_eq!(write_pending(&mut session, 3).kind, WriteKind::Status);
            session
                .receive(
                    b"<Idle|MPos:0,0,0>
",
                    4,
                )
                .unwrap();
            assert!(session.next_write().unwrap().is_none());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while run.status().waiting.is_some() {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(
                write_pending(&mut session, 5).bytes,
                b"(SL air on)
"
            );
            session
                .receive(
                    b"ok
", 6,
                )
                .unwrap();
            assert_eq!(
                write_pending(&mut session, 7).bytes,
                b"G1 X2
"
            );
            match event {
                Event::Stopped => {
                    session.stop().unwrap();
                    assert_eq!(write_pending(&mut session, 8).bytes, b"!");
                }
                Event::Error => {
                    let _ = session.receive(
                        b"error:20
",
                        8,
                    );
                }
                Event::Disconnected => session.disconnect(),
                _ => unreachable!(),
            }
            while !run.status().done {
                assert!(std::time::Instant::now() < deadline, "{event:?}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(run.status().interrupted_off_confirmed, "{event:?}");
            assert!(!run.status().unknown_air);
        }
    }

    #[cfg(unix)]
    #[test]
    fn air792_external_change_waits_for_ack_then_fresh_idle_and_confirmation() {
        use crate::machine::automation::{Action, Air, Hook, Mode, Settings};
        let hooks = [Event::AirOn, Event::AirOff].map(|event| {
            let mut hook = Hook::new(event);
            hook.mode = Mode::Required;
            hook.action = Action::Script;
            hook.target = "/usr/bin/true".into();
            hook.delay_ms = 50;
            hook
        });
        let run = Run::new(Settings {
            air: Air::External,
            whole_job: false,
            hooks: hooks.to_vec(),
        })
        .unwrap();
        let mut job = snapshot(b"G21\n(SL air on)\nG1 X2\n(SL air off)\nM5\n");
        job.automation = Some(run.clone());
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(job, 0).unwrap();
        assert_eq!(write_pending(&mut session, 1).bytes, b"G21\n");
        assert!(session.next_write().unwrap().is_none());
        session.receive(b"ok\n", 2).unwrap();
        for (i, (event, marker)) in [
            (Event::AirOn, b"(SL air on)\n".as_slice()),
            (Event::AirOff, b"(SL air off)\n"),
        ]
        .into_iter()
        .enumerate()
        {
            let now = 3 + 10 * i as u64;
            assert!(session.next_write().unwrap().is_none());
            session.receive(b"<Idle|MPos:0,0,0>\n", now).unwrap();
            assert!(run.status().waiting.is_none());
            assert_eq!(write_pending(&mut session, now + 1).kind, WriteKind::Status);
            session.receive(b"<Idle|MPos:0,0,0>\n", now + 2).unwrap();
            assert!(session.next_write().unwrap().is_none());
            assert_eq!(run.status().waiting, Some(event));
            for _ in 0..300 {
                if run.status().waiting.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(write_pending(&mut session, now + 3).bytes, marker);
            assert!(session.next_write().unwrap().is_none());
            session.receive(b"ok\n", now + 4).unwrap();
            write_pending(&mut session, now + 5);
            session.receive(b"ok\n", now + 6).unwrap();
        }
        assert_eq!(session.state(), SessionState::Running);
        assert_eq!(write_pending(&mut session, 25).kind, WriteKind::Status);
        session.receive(b"<Idle|MPos:0,0,0>\n", 26).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    fn write_pending(session: &mut GrblSession, now: u64) -> PendingWrite {
        let pending = session.next_write().unwrap().unwrap();
        session
            .advance_write(pending.kind, pending.bytes.len(), now)
            .unwrap();
        pending
    }

    struct VirtualTransport {
        max_write: usize,
        written: Vec<u8>,
        reads: VecDeque<Vec<u8>>,
    }

    impl MachineTransport for VirtualTransport {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = bytes.len().min(self.max_write);
            self.written.extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            let Some(fragment) = self.reads.pop_front() else {
                return Ok(TransportPoll::NoData);
            };
            buffer[..fragment.len()].copy_from_slice(&fragment);
            Ok(TransportPoll::Read(fragment.len()))
        }
    }

    #[test]
    #[ignore = "full reviewed Nottingham protocol qualification; run explicitly in release"]
    fn nottingham_full_program_streams_exactly_with_partial_writes_and_fifo_ack() {
        use sha2::{Digest, Sha256};
        let artifact = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("evidence/rewrite-wave6/Nottingham-reviewed.gcode");
        let snapshot =
            ExecutionSnapshot::from_bytes(Arc::new(std::fs::read(artifact).unwrap())).unwrap();
        assert!(snapshot.program.is_spooled());
        let expected = snapshot.program.metadata().clone();
        assert_eq!(expected.byte_len, 149_784_898);
        assert_eq!(expected.line_count, 4_305_500);
        let mut session = GrblSession::new(profile(), 60_000).unwrap();
        session.start(snapshot, 0).unwrap();
        let started = std::time::Instant::now();
        let mut digest = Sha256::new();
        let mut sent = 0u64;
        let mut now = 0;
        while session.progress().acknowledged_lines < expected.line_count as usize {
            now += 1;
            if let Some(pending) = session.next_write().unwrap() {
                assert_eq!(pending.kind, WriteKind::Ordinary);
                let count = pending.bytes.len().min(17);
                digest.update(&pending.bytes[..count]);
                sent += count as u64;
                session.advance_write(pending.kind, count, now).unwrap();
                assert!(session.progress().reserved_rx_bytes <= RX_CREDIT);
            } else {
                // Delay acknowledgements until receive credit blocks the next
                // line, exercising the real staged-line retention path.
                assert!(
                    session.progress().fully_written_lines > session.progress().acknowledged_lines
                );
                session.receive(b"o", now).unwrap();
                session.receive(b"k\n", now).unwrap();
            }
        }
        assert_eq!(sent, expected.byte_len);
        assert_eq!(format!("{:x}", digest.finalize()), expected.sha256);
        assert_eq!(session.progress().fully_written_lines, 4_305_500);
        assert_eq!(session.progress().reserved_rx_bytes, 0);
        assert_eq!(session.state(), SessionState::Running);
        let query = write_pending(&mut session, now + 1);
        assert_eq!(query.kind, WriteKind::Status);
        assert_eq!(query.bytes, b"?");
        session.receive(b"<Idle|WPos:0,0,0>\n", now + 2).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
        eprintln!(
            "Nottingham full protocol: {} bytes / {} acknowledged lines / {:?}",
            sent,
            expected.line_count,
            started.elapsed()
        );
    }

    #[test]
    fn common_line_plan_streams_unchanged_to_fragmented_virtual_controller() {
        use crate::{
            document::{Document, Geometry},
            path_optimization::{OptimizationProfile, OptimizationSettings},
        };
        let cancel = AtomicBool::new(false);
        let mut document = Document::default();
        document.add("Left", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
        document.add("Right", Geometry::Rectangle, [20.0, 10.0], [10.0, 10.0]);
        document.jobs[0].optimization = Some(
            OptimizationProfile::new(OptimizationSettings {
                enabled: true,
                remove_shared_cuts: true,
                ..Default::default()
            })
            .unwrap(),
        );
        let plan = crate::processing::prepare(&document, &cancel, |_, _| {}).unwrap();
        assert!((plan.powered_length_mm - 70.0).abs() < 1e-9);
        let bytes = Arc::new(plan.export(&cancel).unwrap());
        let snapshot = ExecutionSnapshot::new(plan.id.clone(), bytes.clone()).unwrap();
        assert_eq!(snapshot.plan_id, plan.id);
        let total_lines = snapshot.program.metadata().line_count as usize;
        let mut session = GrblSession::new(profile(), 10_000).unwrap();
        session.start(snapshot, 0).unwrap();
        // Later document edits cannot change the admitted immutable program.
        document.objects.clear();
        document.jobs[0].optimization = None;
        let mut transport = VirtualTransport {
            max_write: 3,
            written: Vec::new(),
            reads: VecDeque::new(),
        };
        let mut scanned = 0;
        let mut actual = Vec::new();
        let mut idle_issued = false;
        for now in 1..100_000 {
            session.poll_transport(&mut transport, now).unwrap();
            assert!(session.progress().reserved_rx_bytes <= RX_CREDIT);
            for &byte in &transport.written[scanned..] {
                if byte == b'?' {
                    let report = if session.progress().acknowledged_lines == total_lines {
                        idle_issued = true;
                        b"<Idle|MPos:0,0,0>\n".as_slice()
                    } else {
                        b"<Run|MPos:0,0,0>\n".as_slice()
                    };
                    transport.reads.push_back(report.to_vec());
                } else {
                    actual.push(byte);
                    if byte == b'\n' {
                        transport.reads.push_back(b"o".to_vec());
                        transport.reads.push_back(b"k\n".to_vec());
                    }
                }
            }
            scanned = transport.written.len();
            if session.state() == SessionState::Complete {
                break;
            }
            assert!(matches!(session.state(), SessionState::Running));
        }
        assert!(
            idle_issued,
            "completion requires a fresh controller Idle report"
        );
        assert_eq!(session.state(), SessionState::Complete);
        assert_eq!(session.progress().acknowledged_lines, total_lines);
        assert_eq!(session.progress().reserved_rx_bytes, 0);
        assert_eq!(
            actual, *bytes,
            "send must consume exactly the reviewed/exported bytes"
        );
        assert!(document.objects.is_empty());
    }

    #[test]
    fn virtual_transport_preserves_partial_writes_and_fragmented_input() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"M5 S0\n"), 0).unwrap();
        let mut transport = VirtualTransport {
            max_write: 2,
            written: vec![],
            reads: VecDeque::from([vec![], vec![], vec![], vec![b'o'], vec![b'k', b'\n']]),
        };
        for now in 1..=6 {
            session.poll_transport(&mut transport, now).unwrap();
        }
        assert_eq!(transport.written, b"M5 S0\n?");
        transport.reads.push_back(b"<Idle|MPos:0,0,0>\n".to_vec());
        session.poll_transport(&mut transport, 7).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    #[test]
    fn forced_spool_preserves_partial_writes_ack_and_fresh_idle_completion() {
        let directory = tempfile::tempdir().unwrap();
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session
            .start(
                spooled_snapshot(b"G21\nM5 S0\n".to_vec(), directory.path()),
                0,
            )
            .unwrap();
        let mut transport = VirtualTransport {
            max_write: 2,
            written: vec![],
            reads: VecDeque::from([vec![], vec![], vec![], vec![], b"ok\nok\n".to_vec()]),
        };
        for now in 1..=12 {
            session.poll_transport(&mut transport, now).unwrap();
            if session.progress().acknowledged_lines == 2 {
                break;
            }
        }
        assert_eq!(session.progress().acknowledged_lines, 2);
        transport.reads.push_back(b"<Idle|WPos:0,0,0>\n".to_vec());
        for now in 13..=20 {
            session.poll_transport(&mut transport, now).unwrap();
            if session.state() == SessionState::Complete {
                break;
            }
        }
        assert_eq!(session.state(), SessionState::Complete);
        assert_eq!(transport.written, b"G21\nM5 S0\n?");
    }

    #[test]
    fn cancelled_spool_verification_never_starts_or_writes() {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = spooled_snapshot(b"G1 X1\n".to_vec(), directory.path());
        let cancel = AtomicBool::new(true);
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        assert!(session
            .start_cancellable(snapshot, 0, &cancel)
            .unwrap_err()
            .contains("cancelled"));
        assert_eq!(session.state(), SessionState::Ready);
        assert_eq!(session.progress().fully_written_lines, 0);
        assert!(session.next_write().unwrap().is_none());
    }

    #[test]
    fn spool_read_failure_is_error_before_bytes_and_uncertain_after_bytes() {
        let before_directory = tempfile::tempdir().unwrap();
        let before_snapshot = spooled_snapshot(b"G1 X1\n".to_vec(), before_directory.path());
        let before_path = before_snapshot.program.spool_path().unwrap().to_path_buf();
        let mut before = GrblSession::new(profile(), 1_000).unwrap();
        before.start(before_snapshot, 0).unwrap();
        OpenOptions::new()
            .write(true)
            .open(before_path)
            .unwrap()
            .set_len(0)
            .unwrap();
        assert!(before.next_write().is_err());
        assert_eq!(before.state(), SessionState::Error);

        let after_directory = tempfile::tempdir().unwrap();
        let line = format!("G1 X{}\n", "1".repeat(119));
        let bytes = line.repeat(700).into_bytes();
        let after_snapshot = spooled_snapshot(bytes, after_directory.path());
        let after_path = after_snapshot.program.spool_path().unwrap().to_path_buf();
        let mut after = GrblSession::new(profile(), 1_000).unwrap();
        after.start(after_snapshot, 0).unwrap();
        write_pending(&mut after, 1);
        after.receive(b"ok\n", 2).unwrap();
        OpenOptions::new()
            .write(true)
            .open(after_path)
            .unwrap()
            .set_len(0)
            .unwrap();
        let mut failed = false;
        for now in 3..1_000 {
            match after.next_write() {
                Ok(Some(_)) => {
                    write_pending(&mut after, now);
                    after.receive(b"ok\n", now).unwrap();
                }
                Ok(None) => {}
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(failed, "the truncated spool must fail after buffered bytes");
        assert_eq!(after.state(), SessionState::Uncertain);
    }

    #[test]
    fn partial_writes_fragmented_ack_and_fresh_idle_complete() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"G21\nM5 S0\n"), 0).unwrap();
        let first = session.next_write().unwrap().unwrap();
        assert_eq!(first.bytes, b"G21\n");
        session.advance_write(WriteKind::Ordinary, 2, 1).unwrap();
        assert_eq!(session.next_write().unwrap().unwrap().bytes, b"1\n");
        session.advance_write(WriteKind::Ordinary, 2, 2).unwrap();
        write_pending(&mut session, 3);
        assert_eq!(session.progress().fully_written_lines, 2);

        session.receive(b"<Idle|MPos:0,0,0>\ro", 4).unwrap();
        assert_eq!(session.state(), SessionState::Running);
        session.receive(b"k\nok\n", 5).unwrap();
        assert_eq!(session.progress().acknowledged_lines, 2);
        assert_eq!(session.state(), SessionState::Running);
        let query = write_pending(&mut session, 6);
        assert_eq!((query.kind, query.bytes), (WriteKind::Status, vec![b'?']));
        session.receive(b"<Idle|MPos:0,0,0>\n", 7).unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    /// The record a Falcon sent in report 731-1796158771488: the status report
    /// stops at 64 bytes and the next acknowledgement runs into it.
    const FALCON_731: &[u8] =
        b"<Run|MPos:54.588,98.463,0.000|Bf:95,65500|FS:2837,0|Ov:100,100,1ok\r\r\n";

    fn job732_with_open_query() -> GrblSession {
        let mut session = GrblSession::new(profile(), 5_000).unwrap();
        session
            .start(snapshot(b"G1 X1 F1000 S200\nG1 X2 F1000 S200\nM5\n"), 0)
            .unwrap();
        for now in 1..=3 {
            assert_eq!(write_pending(&mut session, now).kind, WriteKind::Ordinary);
        }
        session.receive(b"ok\n", 4).unwrap();
        session
            .receive(b"<Run|WPos:1.000,0.000,0.000|FS:1000,200>\n", 5)
            .unwrap();
        session.tick(300);
        assert_eq!(write_pending(&mut session, 300).kind, WriteKind::Status);
        session
    }

    #[test]
    fn status732_damaged_report_keeps_the_job_and_counts_its_trailing_ok_once() {
        let mut session = job732_with_open_query();
        let position = session.work_position_mm(301, 10_000);
        assert!(position.is_some());

        session.receive(FALCON_731, 301).unwrap();
        assert_eq!(session.state(), SessionState::Running);
        assert_eq!(session.fault(), None);
        assert_eq!(session.progress().acknowledged_lines, 2);
        assert_eq!(session.work_position_mm(301, 10_000), position);
        // The damaged report answered nothing: the query stays open and is
        // repeated by the 724 rule instead of a new one being issued.
        assert_eq!(session.status_outstanding_since, Some(300));
        assert!(session
            .idle_messages
            .iter()
            .any(|note| note.starts_with("[Host: damaged status report ignored: <Run|")));
        session.tick(1_300);
        assert_eq!(write_pending(&mut session, 1_300).kind, WriteKind::Status);
        session
            .receive(b"<Run|WPos:2.000,0.000,0.000|FS:1000,200>\n", 1_301)
            .unwrap();
        assert_eq!(session.status_outstanding_since, None);
        assert_eq!(session.work_position_mm(1_301, 10_000), Some([2., 0.]));

        session.receive(b"ok\n", 1_302).unwrap();
        assert_eq!(session.progress().acknowledged_lines, 3);
        session.tick(1_600);
        assert_eq!(write_pending(&mut session, 1_600).kind, WriteKind::Status);
        // A damaged Idle report is no proof of completion.
        session
            .receive(b"<Idle|WPos:2.000,0.000,0.000|FS:0,0|Ov:100,1\n", 1_601)
            .unwrap();
        assert_eq!(session.state(), SessionState::Running);
        session.tick(2_600);
        assert_eq!(write_pending(&mut session, 2_600).kind, WriteKind::Status);
        session
            .receive(b"<Idle|WPos:2.000,0.000,0.000|FS:0,0>\n", 2_601)
            .unwrap();
        assert_eq!(session.state(), SessionState::Complete);
    }

    #[test]
    fn endings_884_only_final_polls_can_pass_a_stray_separator_before_idle() {
        for late in [false, true] {
            let mut session = job732_with_open_query();
            // The final Idle must answer a poll sent after all acknowledgements.
            session
                .receive(b"<Run|WPos:2,0,0|FS:1000,0>\nok\r\nok\r\n\r\n", 301)
                .unwrap();
            assert_eq!(session.progress().acknowledged_lines, 3);
            session.tick(1300);
            assert_eq!(write_pending(&mut session, 1300).kind, WriteKind::Status);
            let now = if late { 5301 } else { 1301 };
            let _ = session.receive(b"<Idle|WPos:2,0,0|FS:0,0>\n", now);
            if late {
                assert_eq!(session.state(), SessionState::Uncertain);
            } else {
                assert_eq!(session.state(), SessionState::Complete);
                session.start(snapshot(b"M5\n"), now + 1).unwrap();
                assert_eq!(write_pending(&mut session, now + 2).bytes, b"M5\n");
            }
        }
        let mut session = job732_with_open_query();
        session.receive(FALCON_731, 301).unwrap();
        session.hold().unwrap();
        assert_eq!(write_pending(&mut session, 302).bytes, b"!");
        session
            .receive(b"<Hold:0|WPos:2,0,0|FS:0,0>\n", 303)
            .unwrap();
        let _ = session.resume();
        session.tick(1300);
        assert!(session.next_write().unwrap().is_none());
    }

    #[test]
    fn status732_other_text_after_a_truncated_report_still_stops_the_job() {
        for record in [
            &b"<Run|MPos:1.000,0.000,0.0error:9\n"[..],
            b"<Run|MPos:1.000,0.000,0.0ALARM:1\n",
            b"<Run|MPos:1.000,0.000,0.0[MSG:Pgm End]\n",
            b"<Alarm|MPos:1.000,0.000,0.0ok\n",
            b"<Run|MPos:1.000<Run|MPos:1.000ok\n",
        ] {
            let mut session = job732_with_open_query();
            let error = session.receive(record, 301).unwrap_err();
            assert!(error.starts_with("Unknown GRBL response: <"), "{error}");
            assert_eq!(session.state(), SessionState::Uncertain);
            assert_eq!(session.progress().acknowledged_lines, 1);
        }
    }

    #[test]
    fn status732_ninth_consecutive_damaged_report_is_a_fault() {
        let mut session = job732_with_open_query();
        let damaged = b"<Run|MPos:1.000,0.000,0.000|FS:1000,2\n";
        for _ in 0..8 {
            session.receive(damaged, 301).unwrap();
        }
        // One valid report clears the count.
        session
            .receive(b"<Run|MPos:1.500,0.000,0.000|FS:1000,200>\n", 302)
            .unwrap();
        for _ in 0..8 {
            session.receive(damaged, 303).unwrap();
        }
        assert_eq!(session.state(), SessionState::Running);
        assert_eq!(session.progress().acknowledged_lines, 1);
        let error = session.receive(damaged, 304).unwrap_err();
        assert_eq!(
            error,
            "Unknown GRBL response: <Run|MPos:1.000,0.000,0.000|FS:1000,2"
        );
        assert_eq!(session.state(), SessionState::Uncertain);
    }

    #[test]
    fn status732_trailing_ok_with_nothing_in_flight_is_still_unexpected() {
        let mut session = job732_with_open_query();
        session.receive(b"ok\nok\n", 301).unwrap();
        assert_eq!(session.progress().acknowledged_lines, 3);
        let error = session.receive(FALCON_731, 302).unwrap_err();
        assert_eq!(error, "Unexpected GRBL acknowledgement");
    }

    #[test]
    fn endings_884_confirm_completion_only_at_a_clean_boundary() {
        for tail in ["Gr", "ALA", "[MSG:late", "\r", "\r\n"] {
            let mut session = GrblSession::new(profile(), 5000).unwrap();
            session.start(snapshot(b"M5\n"), 0).unwrap();
            write_pending(&mut session, 1);
            session.receive(b"ok\n", 2).unwrap();
            assert_eq!(write_pending(&mut session, 3).kind, WriteKind::Status);
            session
                .receive(format!("<Idle|WPos:0,0,0|FS:0,0>\r\n{tail}").as_bytes(), 4)
                .unwrap();
            assert_ne!(session.state(), SessionState::Complete, "{tail:?}");
            assert!(session.next_write().unwrap().is_none());
            match tail {
                "[MSG:late" => {
                    session.receive(b"]\r\n", 5).unwrap();
                    assert_eq!(session.state(), SessionState::Complete);
                }
                "ALA" => {
                    session.receive(b"RM:1\r\n", 5).unwrap();
                    assert_eq!(session.state(), SessionState::Alarm);
                }
                _ => {
                    let banner = if tail == "Gr" { "bl 1.1h" } else { "Grbl 1.1h" };
                    session
                        .receive(format!("{banner} ['$' for help]\r\n").as_bytes(), 5)
                        .unwrap();
                    assert_eq!(session.state(), SessionState::Uncertain);
                    assert!(session.latest_coordinates().is_none());
                }
            }
        }
    }

    #[test]
    fn endings_884_restart_clears_the_idle_proof_even_after_a_clean_idle() {
        for complete in [true, false] {
            let mut session = GrblSession::new(profile(), 5000).unwrap();
            if complete {
                session.start(snapshot(b"M5\n"), 0).unwrap();
                write_pending(&mut session, 1);
                session.receive(b"ok\n", 2).unwrap();
            } else {
                session.request_status().unwrap();
            }
            assert_eq!(write_pending(&mut session, 3).kind, WriteKind::Status);
            if complete {
                session.receive(b"<Idle|WPos:0,0,0|FS:0,0>\r\n", 4).unwrap();
                assert_eq!(session.state(), SessionState::Complete);
            }
            session
                .receive(
                    b"Grbl 1.1h ['$' for help]\r\n<Idle|WPos:0,0,0|WCO:0,0,0|FS:0,0>\r\n",
                    5,
                )
                .unwrap();
            assert!(matches!(
                session.state(),
                SessionState::Error | SessionState::Uncertain
            ));
            assert!(session.latest_coordinates().is_none());
            assert!(session.start(snapshot(b"M5\n"), 6).is_err());
            assert!(session.next_write().unwrap().is_none());
        }
    }

    #[test]
    fn explicit_start_after_complete_uses_a_fresh_snapshot() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"ok\n", 2).unwrap();
        write_pending(&mut session, 3);
        session.receive(b"<Idle|MPos:1,0,0>\n", 4).unwrap();
        assert_eq!(session.state(), SessionState::Complete);

        let second = snapshot(b"G1 X2\n");
        let second_digest = second.program_sha256.clone();
        session.start(second, 5).unwrap();
        assert_eq!(session.state(), SessionState::Running);
        assert_eq!(session.progress().total_lines, 1);
        assert_eq!(session.progress().acknowledged_lines, 0);
        assert_eq!(
            session.snapshot.as_ref().unwrap().program_sha256,
            second_digest
        );
        assert_eq!(session.next_write().unwrap().unwrap().bytes, b"G1 X2\n");
    }

    #[test]
    fn idle_status_refresh_without_a_program_keeps_ready() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.request_status().unwrap();
        let query = write_pending(&mut session, 1);
        assert_eq!(query.kind, WriteKind::Status);
        session.receive(b"<Idle|WPos:0,0,0>\n", 2).unwrap();
        assert_eq!(session.state(), SessionState::Ready);
        assert_eq!(session.progress().acknowledged_lines, 0);
    }

    #[test]
    fn observation_query_captures_records_and_returns_to_ready() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"$G\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"[GC:G0 G54 G21 G90 M5]\nok\n", 2).unwrap();
        assert_eq!(session.state(), SessionState::Running);
        assert_eq!(session.diagnostic_records(), vec!["[GC:G0 G54 G21 G90 M5]"]);
        let query = write_pending(&mut session, 3);
        assert_eq!(query.kind, WriteKind::Status);
        session.receive(b"<Idle|WPos:0,0,0>\n", 4).unwrap();
        assert_eq!(session.state(), SessionState::Ready);
        assert!(session.diagnostic_query_complete());
        session.start(snapshot(b"$I\n"), 5).unwrap();
        assert_eq!(session.state(), SessionState::Running);
    }

    #[test]
    fn diagnostic_capture_is_bounded_and_can_be_cleared() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"$$\n"), 0).unwrap();
        write_pending(&mut session, 1);
        for index in 0..MAX_DIAGNOSTIC_RECORDS {
            session
                .receive(format!("${index}=1\n").as_bytes(), 2)
                .unwrap();
        }
        assert_eq!(session.diagnostic_records().len(), MAX_DIAGNOSTIC_RECORDS);
        assert!(session.receive(b"$999=1\n", 3).is_err());

        session.clear_diagnostic_records();
        assert!(session.diagnostic_records().is_empty());
    }

    #[test]
    fn rx_credit_waits_for_fifo_ack() {
        let line = format!("G1 X{}\n", "1".repeat(53));
        let bytes = format!("{line}{line}{line}");
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(bytes.as_bytes()), 0).unwrap();
        assert_eq!(write_pending(&mut session, 1).bytes, line.as_bytes());
        assert_eq!(write_pending(&mut session, 2).bytes, line.as_bytes());
        assert!(session.next_write().unwrap().is_none());
        assert!(session.progress().reserved_rx_bytes <= RX_CREDIT);
        session.receive(b"ok\n", 3).unwrap();
        assert_eq!(write_pending(&mut session, 4).bytes, line.as_bytes());
        assert_eq!(session.progress().fully_written_lines, 3);
    }

    #[test]
    fn forced_spool_keeps_credit_blocked_line_without_skipping_it() {
        let directory = tempfile::tempdir().unwrap();
        let line = format!("G1 X{}\n", "2".repeat(53));
        let bytes = format!("{line}{line}{line}");
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session
            .start(
                spooled_snapshot(bytes.as_bytes().to_vec(), directory.path()),
                0,
            )
            .unwrap();
        assert_eq!(write_pending(&mut session, 1).bytes, line.as_bytes());
        assert_eq!(write_pending(&mut session, 2).bytes, line.as_bytes());
        assert!(session.next_write().unwrap().is_none());
        session.receive(b"ok\n", 3).unwrap();
        assert_eq!(write_pending(&mut session, 4).bytes, line.as_bytes());
        assert_eq!(session.progress().fully_written_lines, 3);
    }

    #[test]
    fn hold_resume_and_controlled_stop_never_replay() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"G1 X1\nG1 X2\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.hold().unwrap();
        assert_eq!(write_pending(&mut session, 2).bytes, vec![b'!']);
        session.receive(b"<Hold:0|MPos:0,0,0>\n", 3).unwrap();
        assert_eq!(session.state(), SessionState::Holding);
        session.resume().unwrap();
        assert_eq!(write_pending(&mut session, 4).bytes, vec![b'~']);
        session.stop().unwrap();
        assert_eq!(write_pending(&mut session, 5).bytes, vec![b'!']);
        session.receive(b"<Hold:0|MPos:0,0,0>\n", 6).unwrap();
        assert_eq!(session.state(), SessionState::Stopping);
        assert_eq!(write_pending(&mut session, 7).bytes, vec![0x18]);
        assert!(session.next_write().unwrap().is_none());
    }

    #[test]
    fn fault_after_transmitted_stop_reset_does_not_send_a_second_reset() {
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.start(snapshot(b"G1 X1\nG1 X2\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.stop().unwrap();
        assert_eq!(write_pending(&mut session, 2).bytes, b"!");
        session.receive(b"<Hold:0|WPos:0,0,0>\n", 3).unwrap();
        assert_eq!(write_pending(&mut session, 4).bytes, [0x18]);
        session.disconnect();
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(!session.take_fault_reset_required());
        assert_eq!(
            session.fault_cause().unwrap().communication_issue,
            Some(super::super::CommunicationIssue::LinkLost)
        );
    }

    #[test]
    fn observed_restart_and_unrecognized_response_keep_distinct_causes() {
        use super::super::CommunicationIssue::{ControllerRestarted, UnrecognizedResponse};
        for (raw, expected, text) in [
            (
                b"Grbl 1.1h ['$' for help]\n".as_slice(),
                ControllerRestarted,
                "Controller reset during execution; outcome is uncertain",
            ),
            (
                b"unrecognized-controller-record\n".as_slice(),
                UnrecognizedResponse,
                "Unknown GRBL response: unrecognized-controller-record",
            ),
        ] {
            let mut session = GrblSession::new(profile(), 1000).unwrap();
            session.start(snapshot(b"G1 X1\n"), 0).unwrap();
            write_pending(&mut session, 1);
            let result = session.receive(raw, 2);
            assert_eq!(result.is_err(), expected == UnrecognizedResponse);
            let cause = session.fault_cause().unwrap();
            assert_eq!(cause.text, text);
            assert_eq!(cause.communication_issue, Some(expected));
        }
    }

    #[test]
    fn recovery335_stop_at_motion_end_requires_new_idle_before_reset_recovery() {
        let mut session = GrblSession::new(profile(), 1000).unwrap();
        session.seed_parameter_wco([0.; 3]).unwrap();
        session.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"ok\n", 2).unwrap();
        write_pending(&mut session, 3);
        session.stop().unwrap();
        assert_eq!(write_pending(&mut session, 4).bytes, b"!");
        session.receive(b"<Idle|WPos:1,0,0>\n", 5).unwrap();
        assert!(session.next_write().unwrap().is_none());
        session.tick(254);
        assert_eq!(write_pending(&mut session, 255).bytes, b"?");
        session.receive(b"<Idle|WPos:1,0,0>\n", 256).unwrap();
        assert_eq!(write_pending(&mut session, 257).bytes, [0x18]);
        session.receive(b"Grbl 1.1h ['$' for help]\n", 258).unwrap();
        assert_eq!(session.state(), SessionState::Stopping);
        assert_eq!(
            session.take_stop_recovery().unwrap().unwrap().machine_mm,
            [1., 0.]
        );
        assert!(session.take_stop_recovery().is_none());
    }

    #[test]
    fn error_alarm_timeout_disconnect_and_reset_are_terminal() {
        let mut error = GrblSession::new(profile(), 10).unwrap();
        error.start(snapshot(b"G1 X1\nG1 X2\n"), 0).unwrap();
        write_pending(&mut error, 1);
        error.receive(b"error:20\n", 2).unwrap();
        assert_eq!(error.state(), SessionState::Stopping);
        assert!(error.fault().unwrap().contains("error:20"));

        let mut alarm = GrblSession::new(profile(), 10).unwrap();
        alarm.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut alarm, 1);
        alarm.receive(b"ALARM:1\n", 2).unwrap();
        assert_eq!(alarm.state(), SessionState::Alarm);

        let mut timeout = GrblSession::new(profile(), 10).unwrap();
        timeout.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut timeout, 1);
        timeout.tick(11);
        assert_eq!(timeout.state(), SessionState::Uncertain);

        let mut reset = GrblSession::new(profile(), 10).unwrap();
        reset.start(snapshot(b"G1 X1\n"), 0).unwrap();
        write_pending(&mut reset, 1);
        reset.receive(b"Grbl 1.1h ['$' for help]\n", 2).unwrap();
        assert_eq!(reset.state(), SessionState::Uncertain);
        reset.disconnect();
        assert_eq!(reset.state(), SessionState::Uncertain);
    }

    #[test]
    fn invalid_program_and_oversized_response_are_rejected() {
        assert!(ExecutionSnapshot::new("p".into(), Arc::new(vec![])).is_err());
        assert!(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1".to_vec())).is_err());
        assert!(ExecutionSnapshot::from_bytes(Arc::new(vec![b'A'; 128])).is_err());
        let source_plan_id = "a".repeat(64);
        let program = Arc::new(b"M5\n".to_vec());
        let valid = ExecutionSnapshot::new(source_plan_id.clone(), Arc::clone(&program)).unwrap();
        assert_eq!(valid.plan_id, source_plan_id);
        assert_ne!(valid.plan_id, valid.program_sha256);
        assert!(Arc::ptr_eq(&program, valid.program.memory_bytes().unwrap()));
        assert!(ExecutionSnapshot::new("wrong".into(), Arc::new(b"M5\n".to_vec())).is_err());
        let mut session = GrblSession::new(profile(), 10).unwrap();
        session.start(snapshot(b"M5\n"), 0).unwrap();
        assert!(session
            .receive(&vec![b'A'; MAX_RESPONSE_LINE + 1], 0)
            .is_err());
        assert_eq!(session.state(), SessionState::Error);
        // 724: at rest an oversized record is dropped up to its line end.
        let mut session = GrblSession::new(profile(), 10).unwrap();
        session
            .receive(&vec![b'A'; MAX_RESPONSE_LINE + 1], 0)
            .unwrap();
        assert!(!session.response_boundary());
        session.receive(b"\n", 0).unwrap();
        assert!(session.response_boundary());
        assert_eq!(session.state(), SessionState::Ready);
    }

    #[test]
    fn work_position_uses_explicit_wpos_or_mpos_with_known_wco() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session
            .receive(b"<Idle|MPos:99,88,0|FS:0,0>\n", 10)
            .unwrap();
        assert_eq!(session.work_position_mm(10, 1_000), None);
        session
            .receive(b"<Idle|WPos:-2.500,3.250,0|FS:0,0>\n", 20)
            .unwrap();
        assert_eq!(session.work_position_mm(500, 1_000), Some([-2.5, 3.25]));
        assert_eq!(session.work_position_mm(1_021, 1_000), None);
        session
            .receive(b"<Idle|MPos:7.500,8.250,0|WCO:2.500,3.250,0>\n", 30)
            .unwrap();
        assert_eq!(session.work_position_mm(30, 1_000), Some([5.0, 5.0]));
        let coordinates = session.latest_coordinates().unwrap();
        assert_eq!(coordinates.machine_mm, [7.5, 8.25]);
        assert_eq!(coordinates.work_mm, [5.0, 5.0]);
        session.receive(b"<Idle|MPos:8.500,9.250,0>\n", 40).unwrap();
        assert_eq!(session.latest_work_position(), Some(([6.0, 6.0], 40)));
        session.disconnect();
        assert_eq!(session.latest_coordinates(), None);
        assert_eq!(session.latest_work_position(), None);
    }

    #[test]
    fn alarm_and_controller_reset_invalidate_coordinate_basis() {
        let mut alarm = GrblSession::new(profile(), 1_000).unwrap();
        alarm
            .receive(b"<Idle|MPos:10,20,0|WCO:1,2,0>\n", 1)
            .unwrap();
        assert!(alarm.latest_coordinates().is_some());
        alarm.receive(b"ALARM:1\n", 2).unwrap();
        assert_eq!(alarm.latest_coordinates(), None);
        assert_eq!(alarm.latest_work_position(), None);

        let mut reset = GrblSession::new(profile(), 1_000).unwrap();
        reset
            .receive(b"<Idle|MPos:10,20,0|WCO:1,2,0>\n", 1)
            .unwrap();
        reset.receive(b"Grbl 1.1h ['$' for help]\n", 2).unwrap();
        assert_eq!(reset.latest_coordinates(), None);
        assert_eq!(reset.latest_work_position(), None);
        assert_eq!(reset.receive(b"<Idle|MPos:11,21,0>\n", 3), Ok(()));
        assert_eq!(reset.latest_coordinates(), None);
    }

    #[test]
    fn reseeding_parameter_basis_clears_session_position_and_timestamp() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.seed_parameter_wco([2.0, 0.0, 0.0]).unwrap();
        session.receive(b"<Idle|MPos:0,0,0>\n", 1).unwrap();
        assert_eq!(session.latest_work_position(), Some(([-2.0, 0.0], 1)));
        session.seed_parameter_wco([2.0, 0.0, 0.0]).unwrap();
        assert_eq!(session.latest_coordinates(), None);
        assert_eq!(session.latest_work_position(), None);
    }

    #[test]
    fn malformed_coordinate_status_clears_legacy_and_coherent_positions() {
        let mut legacy = GrblSession::new(profile(), 1_000).unwrap();
        legacy.receive(b"<Idle|WPos:1,2,0>\n", 1).unwrap();
        assert_eq!(legacy.latest_work_position(), Some(([1.0, 2.0], 1)));
        legacy.receive(b"<Idle|WPos:broken,2,0>\n", 2).unwrap();
        assert_eq!(legacy.latest_work_position(), None);

        let mut coherent = GrblSession::new(profile(), 1_000).unwrap();
        coherent
            .receive(b"<Idle|MPos:1,2,0|WCO:0,0,0>\n", 1)
            .unwrap();
        coherent
            .receive(b"<Idle|MPos:1,2,nan|WCO:0,0,0>\n", 2)
            .unwrap();
        assert_eq!(coherent.latest_coordinates(), None);
        assert_eq!(coherent.latest_work_position(), None);
    }

    #[test]
    fn communication548_idle_ring_is_bounded_fragment_safe_and_never_renews_status() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.receive(b"[MSG:Reset to continue]\n", 0).unwrap();
        assert!(session.next_write().unwrap().is_none());
        session.request_status().unwrap();
        assert_eq!(write_pending(&mut session, 1).kind, WriteKind::Status);
        for i in 0..10_000 {
            let msg = format!("[MSG:INFO: {i}]\n");
            for byte in msg.bytes() {
                session.receive(&[byte], 2).unwrap();
            }
        }
        assert_eq!(session.state(), SessionState::Ready);
        assert!(session.idle_messages.len() <= 128 && session.idle_message_bytes <= 32 * 1024);
        assert!(session.idle_messages_dropped > 0);
        assert_eq!(session.diagnostic_revision(), 10_001);
        assert!(session.console_evidence()[0].contains("omitted"));
        assert_eq!(session.status_outstanding_since, Some(1));
        session.tick(1_001);
        assert_eq!(session.state(), SessionState::Error);
        assert_eq!(session.progress().acknowledged_lines, 0);
    }
    #[test]
    fn communication548_query_completion_removes_permissive_mode_and_uncertain_residue() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.start(snapshot(b"$G\n"), 0).unwrap();
        write_pending(&mut session, 1);
        session.receive(b"[GC:G0 G54 G21 G90 M5]\nok\n", 2).unwrap();
        write_pending(&mut session, 3);
        session.receive(b"<Idle|WPos:0,0,0>\n", 4).unwrap();
        assert!(session.diagnostic_query_complete());
        assert!(!session.diagnostic_mode && !session.any_job_byte_written);
        session.receive(b"[MSG:INFO: Network]\n", 5).unwrap();
        assert_eq!(session.state(), SessionState::Ready);
        session.disconnect();
        assert_eq!(session.state(), SessionState::Disconnected);
    }
    #[test]
    fn communication548_idle_message_does_not_hide_alarm_or_unframed_corruption() {
        // 724: at rest unframed text is noted, unless it names a fault.
        for input in [b"[MSG:broken[inner]]\n".as_slice(), b"garbage\n".as_slice()] {
            let mut session = GrblSession::new(profile(), 1_000).unwrap();
            session.receive(input, 0).unwrap();
            assert_eq!(session.state(), SessionState::Ready);
            assert_eq!(session.console_evidence().len(), 1);
        }
        for input in [b"garbage alarm\n".as_slice(), b"ok\n".as_slice()] {
            let mut session = GrblSession::new(profile(), 1_000).unwrap();
            assert!(session.receive(input, 0).is_err());
            assert_eq!(session.state(), SessionState::Error);
        }
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.receive(b"[MSG:Reset to continue]\n", 0).unwrap();
        session.request_status().unwrap();
        write_pending(&mut session, 1);
        session.receive(b"<Alarm|WPos:0,0,0>\n", 2).unwrap();
        assert_eq!(session.state(), SessionState::Alarm);
    }
    #[test]
    fn communication548_active_job_refuses_unknown_message_and_fragment_blocks_start() {
        let mut session = GrblSession::new(profile(), 1_000).unwrap();
        session.receive(b"[MSG:unfinished", 0).unwrap();
        assert!(session.start(snapshot(b"G1 X1\n"), 1).is_err());
        session.receive(b"]\n", 2).unwrap();
        // Only the runtime/caller owns status requests, not the message parser.
        session.request_status().unwrap();
        write_pending(&mut session, 3);
        session.receive(b"<Idle|WPos:0,0,0>\n", 4).unwrap();
        session.start(snapshot(b"G1 X1\n"), 5).unwrap();
        write_pending(&mut session, 6);
        session.receive(b"[MSG:INFO: unknown]\n", 7).unwrap();
        assert_eq!(session.progress().acknowledged_lines, 0);
        assert!(session.receive(b"[MSG:ERR: unknown]\n", 8).is_err());
        assert_eq!(session.state(), SessionState::Uncertain);
        assert!(!session.diagnostic_query_complete());
    }

    #[test]
    fn nova825_idle_cover_event_latches_at_every_split_and_discards_position() {
        let msg = b"FF LD 1\r\nFF LD 0\r\nok\n<Idle|WPos:0,0,0>\n";
        for split in 0..=msg.len() {
            let mut s = GrblSession::new(profile(), 1000).unwrap();
            s.receive(b"<Idle|WPos:1,2,0>\n", 1).unwrap();
            assert!(s.latest_work_position().is_some());
            let _ = s.receive(&msg[..split], 2);
            let _ = s.receive(&msg[split..], 3);
            assert!(
                matches!(s.state(), SessionState::Error | SessionState::Alarm),
                "{split}"
            );
            assert!(
                s.fault()
                    .is_some_and(|f| f.contains("TOOCAA") && f.contains("LD")),
                "{split} {:?}",
                s.fault()
            );
            assert!(s.latest_work_position().is_none() && s.latest_coordinates().is_none());
            assert!(s.next_write().unwrap().is_none());
            assert!(!s.take_fault_reset_required());
        }
    }

    #[test]
    fn nova825_telemetry_neither_acknowledges_nor_leaks_to_the_console() {
        let mut s = GrblSession::new(profile(), 1000).unwrap();
        s.start(snapshot(b"$G\n"), 0).unwrap();
        write_pending(&mut s, 1);
        s.receive(b"FF AL L3 0\nFF LD 0\n", 2).unwrap();
        assert_eq!(s.progress().acknowledged_lines, 0);
        let _ = s.receive(b"FF F1 SECRET\nok\n", 3);
        assert!(s
            .fault()
            .is_some_and(|f| f.contains("TOOCAA") && !f.contains("SECRET")));
        assert!(!s.diagnostic_records().join(" ").contains("SECRET"));
        assert!(!s.diagnostic_query_complete() && !s.take_fault_reset_required());
    }

    #[test]
    fn nova825_split_fault_blocks_the_next_job_record_and_keeps_stop_control() {
        let mut s = GrblSession::new(profile(), 1000).unwrap();
        s.start(snapshot(b"G90\nG21\nM5\n"), 0).unwrap();
        write_pending(&mut s, 1);
        s.receive(b"FF AL L2", 2).unwrap();
        assert!(s.next_write().unwrap().is_none());
        let _ = s.receive(b" 1\r\nok\n", 3);
        assert_eq!(s.state(), SessionState::Uncertain);
        assert_eq!(s.progress().acknowledged_lines, 0);
        assert!(s.fault().unwrap().contains("L2"));
        assert!(s.next_write().unwrap().is_none());
        assert!(s.take_fault_reset_required());
        assert!(!s.take_fault_reset_required());
    }
    #[test]
    fn nova825_a_stalled_fragment_must_not_hold_the_controller_ready_forever() {
        let mut s = GrblSession::new(profile(), 1000).unwrap();
        s.receive(b"<Idle|WPos:1,2,0>\nFF AL", 30).unwrap();
        s.tick(700);
        assert!(s.next_write().unwrap().is_none());
        s.receive(b" L2", 990).unwrap();
        s.tick(1031);
        assert_eq!(s.state(), SessionState::Error);
        assert!(s.latest_coordinates().is_none() && s.latest_work_position().is_none());
        assert!(s.fault().unwrap().contains("TOOCAA"));
        assert!(!s.take_fault_reset_required());
    }

    #[test]
    fn nova825_each_known_alarm_blocks_and_clears_are_only_notices() {
        for code in ["M1", "M2", "L1", "L2", "L3", "L4", "L5", "L6", "L7"] {
            let mut s = GrblSession::new(profile(), 1000).unwrap();
            s.receive(format!("FF AL {code} 0\r\n").as_bytes(), 0)
                .unwrap();
            assert_eq!(s.state(), SessionState::Ready);
            assert!(s
                .receive(format!("FF AL {code} 1\nFF AL {code} 0\n").as_bytes(), 1)
                .is_err());
            assert!(s.fault().unwrap().contains(code));
            assert!(!s.take_fault_reset_required());
        }
    }

    #[test]
    fn nova825_split_does_not_prevent_stop_and_clear_never_overrides_an_alarm() {
        let mut s = GrblSession::new(profile(), 1000).unwrap();
        s.start(snapshot(b"G90\nG21\nM5\n"), 0).unwrap();
        write_pending(&mut s, 1);
        s.receive(b"FF L", 2).unwrap();
        s.stop().unwrap();
        assert_eq!(write_pending(&mut s, 3).bytes, b"!");
        let _ = s.receive(b"D 1\n<Hold:0|WPos:0,0,0>\n", 4);
        assert_eq!(s.state(), SessionState::Uncertain);
        assert!(s.take_stop_recovery().is_none());
        assert!(s.take_fault_reset_required());
        let mut alarm = GrblSession::new(profile(), 1000).unwrap();
        alarm.receive(b"ALARM:1\nFF LD 0\nFF AL L2 0\n", 1).unwrap();
        assert_eq!(alarm.state(), SessionState::Alarm);
        assert_eq!(alarm.fault(), Some("ALARM:1"));
    }
}

#[cfg(test)]
#[path = "protocol_bench_tests.rs"]
mod reliability_bench;
