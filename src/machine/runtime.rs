//! Background machine runtime with explicit handshake and immutable execution.
use super::wire_journal::{WireEvent, WireJournal, WireSession};
#[cfg(any(test, debug_assertions))]
#[path = "runtime_interruption557.rs"]
mod interruption557;
#[cfg(debug_assertions)]
#[path = "runtime_port556.rs"]
mod port556;

#[cfg(test)]
#[path = "runtime_phases555_tests.rs"]
mod phases555_tests;

#[cfg(test)]
#[path = "runtime_firmware_tests.rs"]
mod firmware_bench;

#[cfg(test)]
#[path = "runtime_dialect_tests.rs"]
mod dialect_tests;

#[cfg(test)]
#[path = "runtime_communication_tests.rs"]
mod communication_tests;
#[cfg(test)]
#[path = "runtime_resilience552_tests.rs"]
mod resilience552_tests;

#[cfg(test)]
#[path = "runtime_not_ready_tests.rs"]
mod not_ready_tests;
#[cfg(test)]
#[path = "runtime_windows472_tests.rs"]
mod windows472_tests;

#[path = "runtime_communication.rs"]
mod communication;
#[path = "runtime_diagnostics.rs"]
mod diagnostic_worker;
#[path = "runtime_fault.rs"]
mod fault_worker;
#[path = "runtime_home.rs"]
mod home_worker;
#[path = "runtime_jog.rs"]
mod jog_worker;
#[path = "runtime_not_ready.rs"]
mod not_ready_worker;
#[path = "runtime_events.rs"]
mod status_events;
#[path = "runtime_stop.rs"]
mod stop_worker;
#[path = "runtime_trailing.rs"]
mod trailing;
use fault_worker::FaultReset;
pub use fault_worker::{FaultRecovery, FaultRecoveryBlocker};
use home_worker::{perform_home, run_needs_home, HomeFailure};

use super::cause::{Cause, StatusText};
pub(super) use super::simulator::VirtualController;
use super::{
    observation::{ObservationSession, PoweredObservationSession},
    CapturedStartAdmission, ControllerObservation, CoordinateObservation, DirectFrame,
    ExecutionSnapshot, FrameProposal, GrblSession, HomeAdmission, JogAdmission, LowPowerFrame,
    LowPowerFrameAdmission, MachineProfile, MachineTransport, ObservationKind,
    ObservedControllerState, OriginAction, OriginAdmission, PoweredControllerProof, Progress,
    ReadinessBlocker, SessionState, TransportPoll,
};
#[cfg(test)]
use std::collections::VecDeque;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

static NEXT_JOG_REQUEST: AtomicU64 = AtomicU64::new(1);

static NEXT_ORIGIN_REQUEST: AtomicU64 = AtomicU64::new(1);

static NEXT_CONNECTION_EPOCH: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectionPhase {
    Opening,
    Waiting,
    Settings,
    State,
}

impl ConnectionPhase {
    fn for_query(kind: ObservationKind) -> Self {
        match kind {
            ObservationKind::Build => Self::Waiting,
            ObservationKind::Settings
            | ObservationKind::Spindle
            | ObservationKind::Configuration => Self::Settings,
            ObservationKind::Parser
            | ObservationKind::Offsets
            | ObservationKind::Startup
            | ObservationKind::Status => Self::State,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Opening => "Opening connection…",
            Self::Waiting => "Waiting for controller response…",
            Self::Settings => "Reading controller settings…",
            Self::State => "Checking controller state…",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobStatus {
    Running,
    AwaitingCompletion,
    Completed,
}

impl JobStatus {
    fn from_session(state: SessionState, progress: &Progress) -> Option<Self> {
        let has_lines = progress.total_lines > 0;
        let acknowledged = has_lines && progress.acknowledged_lines == progress.total_lines;
        match state {
            SessionState::Running if acknowledged => Some(Self::AwaitingCompletion),
            SessionState::Running if has_lines => Some(Self::Running),
            SessionState::Complete if acknowledged => Some(Self::Completed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeActivity {
    Connection(ConnectionPhase),
    Job {
        status: JobStatus,
        show_progress: bool,
    },
}

fn job_activity(
    session: &GrblSession,
    plan_id: Option<&str>,
    show_progress: bool,
) -> Option<RuntimeActivity> {
    let plan_id = plan_id?;
    if session.job_plan_id() != Some(plan_id) {
        return None;
    }
    JobStatus::from_session(session.state(), &session.progress()).map(|status| {
        RuntimeActivity::Job {
            status,
            show_progress,
        }
    })
}

fn initial_connection_status(phase: ConnectionPhase) -> RuntimeStatus {
    RuntimeStatus {
        state: if phase == ConnectionPhase::Opening {
            RuntimeState::Connecting
        } else {
            RuntimeState::Observing
        },
        progress: empty_progress(),
        message: phase.message().into(),
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation: None,
        readiness_blockers: vec![],
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: Some(RuntimeActivity::Connection(phase)),
        controller_code: None,
        communication_issue: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeState {
    Connecting,
    Observing,
    Diagnostics,
    /// The controller answers, but a readiness blocker holds; nothing may run.
    NotReady,
    NeedsHome,
    Homing,
    JogStarting,
    Jogging,
    Starting,
    Ready,
    Running,
    Holding,
    Stopping,
    Complete,
    Alarm,
    Uncertain,
    Error,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommunicationNotice {
    WaitingForRelease,
    Stalled { port_released: bool },
}

#[derive(Clone, Debug)]
pub struct RuntimeStatus {
    pub interruption: Option<super::Interruption>,
    pub fault_recovery: Option<FaultRecovery>,
    pub state: RuntimeState,
    pub progress: Progress,
    pub message: String,
    pub plan_id: Option<String>,
    pub work_position_mm: Option<[f64; 2]>,
    pub coordinates: Option<CoordinateObservation>,
    pub origin_request: Option<u64>,
    pub jog_request: Option<u64>,
    pub position_observed_ms: Option<u64>,
    pub console_records: Vec<String>,
    pub observation: Option<ControllerObservation>,
    pub readiness_blockers: Vec<ReadinessBlocker>,
    pub home_admission: Option<HomeAdmission>,
    /// Code read from the controller record that produced `message`, if any.
    pub controller_code: Option<super::ControllerCode>,
    pub(crate) communication_issue: Option<super::CommunicationIssue>,
    pub(crate) activity: Option<RuntimeActivity>,
}

impl RuntimeStatus {
    /// Replaces the message with text that never comes from a controller record.
    fn note(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.controller_code = None;
        self.communication_issue = None;
        self.activity = None;
    }
}

enum Command {
    Start {
        snapshot: ExecutionSnapshot,
        admission: Option<CapturedStartAdmission>,
    },
    Jog(Box<JogAdmission>, u64),
    CancelJog,
    Origin(OriginAction, OriginAdmission, u64),
    StartFrame(DirectFrame),
    StartLowPowerFrame(Box<LowPowerFrame>),
    ReviewLowPowerFrame {
        proposal: Box<FrameProposal>,
        power_s: u32,
        cancel: Arc<AtomicBool>,
        reply: mpsc::SyncSender<Result<LowPowerFrame, String>>,
    },
    Hold,
    Resume,
    Stop,
    Home(HomeAdmission),
    StopHome,
    Disconnect,
    RefreshStatus,
    ClearConsole,
}

#[derive(Clone, Default)]
struct WorkerControls {
    cancel_start: Arc<AtomicBool>,
    owner_closed: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    communication: communication::Watch,
    wire: Option<WireSession>,
}

impl WorkerControls {
    fn record_wire(&self, event: WireEvent, bytes: &[u8]) {
        if let Some(wire) = &self.wire {
            wire.record(event, bytes);
        }
    }

    fn revoke_communication(&self) {
        self.cancel_start.store(true, Ordering::Release);
        self.owner_closed.store(true, Ordering::Release);
    }

    fn require_communication(&self) -> Result<(), String> {
        if let Some(error) = self.communication.failure() {
            self.revoke_communication();
            Err(error)
        } else {
            Ok(())
        }
    }

    fn require_admission(&self) -> Result<(), String> {
        self.require_communication()?;
        if self.communication.disconnect_requested() {
            return Err(if self.communication.worker_alive() == Some(false) {
                "Controller connection is closed"
            } else {
                "Waiting for communication worker to release port…"
            }
            .into());
        }
        Ok(())
    }
}

pub struct RuntimeHandle {
    profile: MachineProfile,
    tx: mpsc::SyncSender<Command>,
    rx: status_events::Receiver,
    status: RuntimeStatus,
    communication_notice: Option<CommunicationNotice>,
    pending_origin: Option<u64>,
    pending_jog: Option<u64>,
    clock: Instant,
    controls: WorkerControls,
}

pub struct LowPowerFrameReview {
    rx: mpsc::Receiver<Result<LowPowerFrame, String>>,
    cancel: Arc<AtomicBool>,
    controls: WorkerControls,
}

impl LowPowerFrameReview {
    pub fn try_recv(&mut self) -> Option<Result<LowPowerFrame, String>> {
        if let Err(error) = self.controls.require_admission() {
            self.cancel();
            return Some(Err(error));
        }
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Low-power Frame review worker disconnected".into()))
            }
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Drop for LowPowerFrameReview {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Drop for RuntimeHandle {
    fn drop(&mut self) {
        self.controls.cancel_start.store(true, Ordering::Release);
        self.controls.owner_closed.store(true, Ordering::Release);
    }
}

impl RuntimeHandle {
    pub fn connect<T: MachineTransport + Send + 'static>(
        profile: MachineProfile,
        transport: T,
    ) -> Result<Self, String> {
        Self::connect_factory(profile, move || Ok(transport))
    }
    fn connect_factory<T, F>(profile: MachineProfile, factory: F) -> Result<Self, String>
    where
        T: MachineTransport + Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        Self::connect_factory_with_capture(profile, factory, None, None)
    }
    fn connect_factory_with_capture<T, F>(
        profile: MachineProfile,
        factory: F,
        capture: Option<super::ConnectionCapture>,
        wire: Option<WireSession>,
    ) -> Result<Self, String>
    where
        T: MachineTransport + Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        Self::connect_owned_factory(
            profile,
            move || factory().map_err(Cause::from),
            capture,
            None,
            wire,
        )
    }

    fn connect_owned_factory<T, F>(
        profile: MachineProfile,
        factory: F,
        capture: Option<super::ConnectionCapture>,
        lease: Option<communication::SerialLease>,
        wire: Option<WireSession>,
    ) -> Result<Self, String>
    where
        T: MachineTransport + Send + 'static,
        F: FnOnce() -> Result<T, Cause> + Send + 'static,
    {
        if let Err(error) = profile.validate() {
            if let Some(wire) = wire {
                wire.record(WireEvent::OpenFailed, &[]);
            }
            if let Some(capture) = capture {
                capture.finish("profile_invalid");
            }
            return Err(error);
        }
        let (tx, commands) = mpsc::sync_channel(8);
        let (events, rx) = status_events::channel();
        let controls = WorkerControls {
            wire,
            ..Default::default()
        };
        let worker_controls = controls.clone();
        let status = initial_connection_status(ConnectionPhase::Opening);
        events.send(status.clone()).ok();
        let clock = Instant::now();
        let virtual_link = lease.is_none() && profile.serial_port == "virtual://grbl";
        let retained_profile = profile.clone();
        let worker = thread::spawn(move || {
            // This first local outlives factory/actor/transport destruction. A
            // closed status sender alone cannot release the serial-path lease.
            let _lifetime =
                communication::WorkerLifetime::new(worker_controls.communication.clone(), lease);
            worker_controls
                .communication
                .begin(communication::Operation::Open, None)
                .expect("new communication worker has no prior operation");
            worker_controls.record_wire(WireEvent::Opening, &[]);
            let result = factory();
            let completed = worker_controls.communication.finish(|| match &result {
                Ok(_) => "open returned a transport".into(),
                Err(error) => format!("open failed: {}", error.text),
            });
            let open_event = if result.is_ok() {
                WireEvent::Opened
            } else {
                WireEvent::OpenFailed
            };
            worker_controls.record_wire(open_event, &[]);
            match result {
                Ok(transport) => {
                    let transport = communication::MonitoredTransport::new(
                        transport,
                        worker_controls.clone(),
                        virtual_link,
                    );
                    if completed.is_err() {
                        worker_controls.revoke_communication();
                        if let Some(capture) = capture {
                            capture.finish("communication_stalled");
                        }
                        drop(transport);
                        return;
                    }
                    worker(
                        profile,
                        transport,
                        commands,
                        events,
                        worker_controls,
                        clock,
                        capture,
                    );
                }
                Err(error) => {
                    if let Some(capture) = capture {
                        capture.finish("open_failed");
                    }
                    let _ = events.send(RuntimeStatus {
                        state: RuntimeState::Error,
                        progress: empty_progress(),
                        message: format!("Controller port open failed: {}", error.text),
                        plan_id: None,
                        work_position_mm: None,
                        position_observed_ms: None,
                        coordinates: None,
                        origin_request: None,
                        jog_request: None,
                        console_records: vec![],
                        observation: None,
                        readiness_blockers: vec![],
                        home_admission: None,
                        interruption: None,
                        fault_recovery: None,
                        activity: None,
                        controller_code: None,
                        communication_issue: error.communication_issue.or(Some(
                            super::CommunicationIssue::Port(super::PortError::Open),
                        )),
                    });
                }
            }
        });
        #[cfg(test)]
        controls.communication.retain_fixture_worker(worker);
        #[cfg(not(test))]
        drop(worker);
        Ok(Self {
            profile: retained_profile,
            tx,
            rx,
            status,
            communication_notice: None,
            pending_origin: None,
            pending_jog: None,
            clock,
            controls,
        })
    }
    pub fn connect_virtual(profile: MachineProfile) -> Result<Self, String> {
        Self::connect_virtual_with_capture(profile, None, None)
    }
    pub fn connect_virtual_with_capture(
        profile: MachineProfile,
        capture: Option<super::ConnectionCapture>,
        journal: Option<&WireJournal>,
    ) -> Result<Self, String> {
        let wire = journal.map(|journal| journal.start("virtual"));
        #[cfg(debug_assertions)]
        if let Some(mode) = interruption557::take_fixture() {
            return interruption557::connect(profile, capture, mode, wire);
        }
        #[cfg(debug_assertions)]
        if let Some(mode) = port556::take_fixture() {
            return port556::connect(profile, capture, mode, wire);
        }
        let controller = VirtualController::for_connection(profile.s_max);
        if let Some(capture) = &capture {
            capture.mark_simulator();
        }
        Self::connect_factory_with_capture(profile, move || Ok(controller), capture, wire)
    }

    pub(crate) fn connect_serial(
        profile: MachineProfile,
        capture: Option<super::ConnectionCapture>,
        journal: &WireJournal,
    ) -> Result<Self, Cause> {
        let wire = journal.start("serial");
        let lease = profile
            .validate()
            .map_err(Cause::from)
            .and_then(|()| communication::SerialLease::acquire(&profile.serial_port))
            .inspect_err(|_| wire.record(WireEvent::OpenFailed, &[]))?;
        let open_profile = profile.clone();
        Self::connect_owned_factory(
            profile,
            move || super::SerialTransport::open(&open_profile),
            capture,
            Some(lease),
            Some(wire),
        )
        .map_err(Cause::from)
    }
    pub fn start_jog(
        &mut self,
        profile: &MachineProfile,
        snapshot: ExecutionSnapshot,
    ) -> Result<(), String> {
        let origin = self.origin_admission(profile)?;
        let admission = JogAdmission::capture(
            profile,
            origin.connection_epoch,
            origin.coordinates,
            self.clock.elapsed().as_millis() as u64,
            snapshot,
        )?;
        let request = NEXT_JOG_REQUEST.fetch_add(1, Ordering::Relaxed);
        self.controls.cancel_start.store(false, Ordering::Release);
        self.tx
            .try_send(Command::Jog(Box::new(admission), request))
            .map_err(|e| format!("Machine command queue is busy: {e}"))?;
        self.status.state = RuntimeState::Observing;
        self.pending_jog = Some(request);
        self.status.jog_request = Some(request);
        self.status.state = RuntimeState::JogStarting;
        self.status
            .note("Rechecking controller before manual movement…");
        Ok(())
    }
    pub fn cancel_jog(&self) -> Result<(), String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::Jogging | RuntimeState::JogStarting
        ) {
            return Err("No manual movement is active".into());
        }
        self.controls.cancel_start.store(true, Ordering::Release);
        self.tx
            .try_send(Command::CancelJog)
            .map_err(|e| e.to_string())
    }

    pub fn origin_admission(&self, profile: &MachineProfile) -> Result<OriginAdmission, String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Origin changes require an idle, ready controller".into());
        }
        let coordinates = self
            .status
            .coordinates
            .ok_or("Read a fresh machine position and work offset before changing origin")?;
        let epoch = self
            .status
            .observation
            .as_ref()
            .ok_or("Controller compatibility has not been observed")?
            .connection_epoch;
        let admission = OriginAdmission {
            profile: profile.clone(),
            connection_epoch: epoch,
            coordinates,
        };
        if !admission.current(
            profile,
            epoch,
            coordinates,
            self.clock.elapsed().as_millis() as u64,
            true,
        ) {
            return Err(
                "Read a fresh idle machine position and work offset before changing origin".into(),
            );
        }
        Ok(admission)
    }

    pub fn origin_review_current(&self, admission: &OriginAdmission) -> bool {
        self.origin_admission(&admission.profile)
            .is_ok_and(|current| {
                admission.current(
                    &current.profile,
                    current.connection_epoch,
                    current.coordinates,
                    self.clock.elapsed().as_millis() as u64,
                    true,
                )
            })
    }

    pub fn change_origin(
        &mut self,
        action: OriginAction,
        admission: OriginAdmission,
    ) -> Result<(), String> {
        let current = self.origin_admission(&admission.profile)?;
        if !admission.current(
            &current.profile,
            current.connection_epoch,
            current.coordinates,
            self.clock.elapsed().as_millis() as u64,
            true,
        ) {
            return Err("Controller coordinates changed; review the origin operation again".into());
        }
        let request = NEXT_ORIGIN_REQUEST.fetch_add(1, Ordering::Relaxed);
        self.controls.cancel_start.store(false, Ordering::Release);
        self.tx
            .try_send(Command::Origin(action, admission, request))
            .map_err(|e| format!("Machine command queue is busy: {e}"))?;
        self.pending_origin = Some(request);
        self.status.origin_request = Some(request);
        self.status.state = RuntimeState::Observing;
        self.status
            .note("Rechecking work coordinates before changing origin…");
        Ok(())
    }

    pub fn start(&mut self, snapshot: ExecutionSnapshot) -> Result<(), String> {
        self.start_impl(snapshot, None)
    }

    pub fn start_captured(
        &mut self,
        snapshot: ExecutionSnapshot,
        admission: CapturedStartAdmission,
    ) -> Result<(), String> {
        let coordinates = self
            .status
            .coordinates
            .ok_or("Read a fresh idle machine position before starting this job")?;
        let connection_epoch = self
            .status
            .observation
            .as_ref()
            .ok_or("Controller compatibility has not been observed")?
            .connection_epoch;
        if !admission.current_connection(
            connection_epoch,
            coordinates,
            self.clock.elapsed().as_millis() as u64,
            true,
        ) {
            return Err(
                "Controller position or coordinate basis changed; prepare the job again".into(),
            );
        }
        self.start_impl(snapshot, Some(admission))
    }

    fn start_impl(
        &mut self,
        snapshot: ExecutionSnapshot,
        admission: Option<CapturedStartAdmission>,
    ) -> Result<(), String> {
        self.controls.require_admission()?;
        if snapshot.program.contains_jog_command() {
            return Err("Manual movement requires dedicated jog admission".into());
        } else if snapshot.program.contains_coordinate_write() {
            return Err("Coordinate writes require the dedicated reviewed origin operation".into());
        }
        if is_home_command_snapshot(&snapshot) {
            return Err("Home requires the dedicated reviewed Home operation".into());
        }
        if snapshot.program.is_direct_frame() {
            return Err("Direct Frame requires the typed Frame entry point".into());
        }
        if admission.is_some() && is_read_only_observation_snapshot(&snapshot) {
            return Err("Captured start requires a reviewed executable job".into());
        }
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Controller is not ready for a new reviewed execution".into());
        }
        let plan_id = snapshot.plan_id.clone();
        self.controls.cancel_start.store(false, Ordering::Release);
        let command = Command::Start {
            snapshot,
            admission,
        };
        self.tx
            .try_send(command)
            .map_err(|e| format!("Machine command queue is busy: {e}"))?;
        self.status = RuntimeStatus {
            state: RuntimeState::Starting,
            progress: empty_progress(),
            message: "Starting reviewed job…".into(),
            plan_id: Some(plan_id),
            work_position_mm: self.status.work_position_mm,
            position_observed_ms: self.status.position_observed_ms,
            coordinates: self.status.coordinates,
            origin_request: None,
            jog_request: None,
            console_records: self.status.console_records.clone(),
            observation: self.status.observation.clone(),
            readiness_blockers: self.status.readiness_blockers.clone(),
            home_admission: None,
            interruption: None,
            fault_recovery: None,
            activity: None,
            controller_code: None,
            communication_issue: None,
        };
        Ok(())
    }

    pub fn start_frame(&mut self, frame: DirectFrame) -> Result<(), String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Controller is not ready for a new reviewed execution".into());
        }
        let plan_id = frame.plan_id().to_owned();
        self.controls.cancel_start.store(false, Ordering::Release);
        self.tx
            .try_send(Command::StartFrame(frame))
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.status = RuntimeStatus {
            state: RuntimeState::Starting,
            progress: empty_progress(),
            message: "Starting reviewed Frame…".into(),
            plan_id: Some(plan_id),
            work_position_mm: self.status.work_position_mm,
            position_observed_ms: self.status.position_observed_ms,
            coordinates: self.status.coordinates,
            origin_request: None,
            jog_request: None,
            console_records: self.status.console_records.clone(),
            observation: self.status.observation.clone(),
            readiness_blockers: self.status.readiness_blockers.clone(),
            home_admission: None,
            interruption: None,
            fault_recovery: None,
            activity: None,
            controller_code: None,
            communication_issue: None,
        };
        Ok(())
    }

    pub fn start_low_power_frame(&mut self, frame: LowPowerFrame) -> Result<(), String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Controller is not ready for a new reviewed execution".into());
        }
        let plan_id = frame.plan_id().to_owned();
        self.controls.cancel_start.store(false, Ordering::Release);
        self.tx
            .try_send(Command::StartLowPowerFrame(Box::new(frame)))
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.status = RuntimeStatus {
            state: RuntimeState::Starting,
            progress: empty_progress(),
            message: "Starting reviewed low-power Frame…".into(),
            plan_id: Some(plan_id),
            work_position_mm: self.status.work_position_mm,
            position_observed_ms: self.status.position_observed_ms,
            coordinates: self.status.coordinates,
            origin_request: None,
            jog_request: None,
            console_records: self.status.console_records.clone(),
            observation: self.status.observation.clone(),
            readiness_blockers: self.status.readiness_blockers.clone(),
            home_admission: None,
            interruption: None,
            fault_recovery: None,
            activity: None,
            controller_code: None,
            communication_issue: None,
        };
        Ok(())
    }

    pub fn review_low_power_frame(
        &mut self,
        proposal: FrameProposal,
        power_s: u32,
    ) -> Result<LowPowerFrameReview, String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Controller is not ready for low-power Frame review".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.controls.cancel_start.store(false, Ordering::Release);
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .try_send(Command::ReviewLowPowerFrame {
                proposal: Box::new(proposal),
                power_s,
                cancel: cancel.clone(),
                reply,
            })
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.status.state = RuntimeState::Observing;
        self.status
            .note("Checking controller for low-power Frame review…");
        Ok(LowPowerFrameReview {
            rx,
            cancel,
            controls: self.controls.clone(),
        })
    }
    pub fn hold(&self) -> Result<(), String> {
        self.controls.require_admission()?;
        self.tx.try_send(Command::Hold).map_err(|e| e.to_string())
    }
    pub fn resume(&self) -> Result<(), String> {
        self.controls.require_admission()?;
        self.tx.try_send(Command::Resume).map_err(|e| e.to_string())
    }
    pub fn stop(&self) -> Result<(), String> {
        self.controls.cancel_start.store(true, Ordering::Release);
        self.controls.require_admission()?;
        if self.rx.is_closed() {
            return Err("Machine worker disconnected".into());
        }
        if matches!(
            self.status.state,
            RuntimeState::Running | RuntimeState::Holding | RuntimeState::Stopping
        ) {
            self.controls.stop_requested.store(true, Ordering::Release);
            Ok(())
        } else {
            self.tx.try_send(Command::Stop).map_err(|e| e.to_string())
        }
    }
    pub fn home(&mut self, admission: HomeAdmission) -> Result<(), String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::NeedsHome | RuntimeState::Ready
        ) || self.status.home_admission.as_ref() != Some(&admission)
        {
            return Err("Controller is not ready for the reviewed Home operation".into());
        }
        self.tx
            .try_send(Command::Home(admission))
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.status.state = RuntimeState::Observing;
        self.status.note("Rechecking controller before Home…");
        self.status.home_admission = None;
        Ok(())
    }
    pub fn stop_home(&self) -> Result<(), String> {
        self.controls.require_admission()?;
        self.tx
            .try_send(Command::StopHome)
            .map_err(|e| e.to_string())
    }
    pub fn disconnect(&self) -> Result<(), String> {
        self.controls.require_communication()?;
        if self.controls.communication.disconnect_requested() {
            return Ok(());
        }
        self.tx
            .try_send(Command::Disconnect)
            .map_err(|e| e.to_string())?;
        self.controls.communication.request_disconnect();
        self.controls.cancel_start.store(true, Ordering::Release);
        Ok(())
    }
    pub fn poll(&mut self) -> &RuntimeStatus {
        self.communication_notice = None;
        if self.apply_communication_failure() {
            return &self.status;
        }
        for _ in 0..3 {
            let status = match self.rx.try_recv() {
                Ok(status) => status,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !matches!(
                        self.status.state,
                        RuntimeState::Error
                            | RuntimeState::Uncertain
                            | RuntimeState::Alarm
                            | RuntimeState::Disconnected
                    ) {
                        self.status.state = RuntimeState::Uncertain;
                        self.status.note(
                            "Machine worker disconnected; controller state must be rechecked",
                        );
                        self.status.communication_issue =
                            Some(super::CommunicationIssue::WorkerEnded);
                    }
                    self.status.coordinates = None;
                    self.status.work_position_mm = None;
                    self.status.position_observed_ms = None;
                    self.status.home_admission = None;
                    self.pending_origin = None;
                    self.pending_jog = None;
                    break;
                }
            };
            let was_pending = self.pending_jog.is_some() || self.pending_origin.is_some();
            if let Some(request) = self.pending_jog {
                let fatal = matches!(
                    status.state,
                    RuntimeState::Error
                        | RuntimeState::Uncertain
                        | RuntimeState::Alarm
                        | RuntimeState::Disconnected
                );
                if status.jog_request != Some(request) && !fatal {
                    continue;
                }
                if fatal || matches!(status.state, RuntimeState::Ready | RuntimeState::Complete) {
                    self.pending_jog = None;
                }
            }
            if let Some(request) = self.pending_origin {
                let fatal = matches!(
                    status.state,
                    RuntimeState::Error
                        | RuntimeState::Uncertain
                        | RuntimeState::Alarm
                        | RuntimeState::Disconnected
                );
                if status.origin_request != Some(request) && !fatal {
                    continue;
                }
                if fatal || matches!(status.state, RuntimeState::Ready | RuntimeState::Complete) {
                    self.pending_origin = None;
                }
            }
            if status.state == RuntimeState::Disconnected {
                self.retain_terminal_communication_cause(&status);
            }
            self.status = status;
            if was_pending
                && self.pending_jog.is_none()
                && self.pending_origin.is_none()
                && self.connection_alive()
            {
                break;
            }
        }
        if !self.apply_communication_failure() {
            self.apply_pending_disconnect();
        }
        &self.status
    }

    fn apply_pending_disconnect(&mut self) {
        if !self.disconnect_requested() {
            return;
        }
        if self.connection_alive() {
            if (self.status.state != RuntimeState::Disconnected || self.disconnected_by_request())
                && !matches!(
                    self.status.state,
                    RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Alarm
                )
            {
                if self.status.state != RuntimeState::Disconnected {
                    self.status.state = RuntimeState::Stopping;
                }
                self.communication_notice = Some(CommunicationNotice::WaitingForRelease);
                self.status
                    .note("Waiting for communication worker to release port…");
            }
            self.status.coordinates = None;
            self.status.work_position_mm = None;
            self.status.position_observed_ms = None;
            self.status.home_admission = None;
        } else if self.disconnected_by_request() {
            self.status.note("Disconnected");
        }
    }

    fn retain_terminal_communication_cause(&self, status: &RuntimeStatus) {
        if status.communication_issue == Some(super::CommunicationIssue::DriverStalled) {
            return;
        }
        if matches!(
            status.state,
            RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Alarm
        ) || (status.state == RuntimeState::Disconnected
            && self.controls.communication.disconnect_request()
                != communication::DisconnectRequest::Confirmed)
        {
            self.controls.communication.retain_cause(&status.message);
        }
    }

    fn retain_failed_communication_evidence(&mut self) {
        for _ in 0..3 {
            let Ok(evidence) = self.rx.try_recv() else {
                break;
            };
            self.retain_terminal_communication_cause(&evidence);
            if evidence.fault_recovery == Some(FaultRecovery::Verified) {
                self.status.interruption = None;
            } else if let Some(next) = evidence.interruption {
                if let Some(current) = self
                    .status
                    .interruption
                    .as_mut()
                    .filter(|e| e.id == next.id)
                {
                    current.update_stop(&next);
                } else {
                    self.status.interruption = Some(next);
                }
            }
            if matches!(evidence.fault_recovery, Some(FaultRecovery::Unavailable(_))) {
                self.status.fault_recovery = evidence.fault_recovery;
            }
            if evidence.plan_id == self.status.plan_id {
                self.status.progress = evidence.progress;
                self.status.console_records = evidence.console_records;
            }
        }
    }

    fn apply_communication_failure(&mut self) -> bool {
        if self.controls.require_communication().is_ok() {
            return false;
        }
        if self.status.fault_recovery == Some(FaultRecovery::Verified) {
            self.status.interruption = None;
        }
        self.retain_failed_communication_evidence();
        let report = self
            .controls
            .communication
            .stall_report()
            .expect("latched communication failure");
        self.status.state = RuntimeState::Uncertain;
        // The watchdog text is a new message: the code of the earlier cause
        // stays with the retained interruption evidence.
        self.status.note(report.message);
        self.status.communication_issue = Some(super::CommunicationIssue::DriverStalled);
        if !matches!(
            self.communication_notice,
            Some(CommunicationNotice::Stalled { .. })
        ) {
            self.controls.record_wire(WireEvent::DriverStalled, &[]);
        }
        self.communication_notice = Some(CommunicationNotice::Stalled {
            port_released: report.port_released,
        });
        self.status.coordinates = None;
        self.status.work_position_mm = None;
        self.status.position_observed_ms = None;
        self.status.home_admission = None;
        if !matches!(
            self.status.fault_recovery,
            Some(FaultRecovery::Unavailable(_))
        ) {
            self.status.fault_recovery = None;
        }
        self.pending_origin = None;
        self.pending_jog = None;
        true
    }

    pub fn communication_stalled(&self) -> bool {
        self.controls.require_communication().is_err()
    }
    pub fn disconnect_requested(&self) -> bool {
        self.controls.communication.disconnect_requested()
    }
    pub(crate) fn disconnected_by_request(&self) -> bool {
        self.status.state == RuntimeState::Disconnected
            && self.controls.communication.disconnect_request()
                == communication::DisconnectRequest::Confirmed
    }
    pub(crate) fn communication_notice(&self) -> Option<CommunicationNotice> {
        self.communication_notice
    }
    pub(crate) fn profile(&self) -> &MachineProfile {
        &self.profile
    }
    pub fn status(&self) -> &RuntimeStatus {
        &self.status
    }
    /// Port ownership ends after transport destruction, not status publication.
    pub fn connection_alive(&self) -> bool {
        self.controls
            .communication
            .worker_alive()
            .unwrap_or_else(|| {
                !self.rx.is_closed() && self.status.state != RuntimeState::Disconnected
            })
    }

    pub fn fresh_work_position(&self, max_age: Duration) -> Option<[f64; 2]> {
        self.controls.require_admission().ok()?;
        let observed = self.status.position_observed_ms?;
        (self.clock.elapsed().as_millis() as u64)
            .checked_sub(observed)?
            .le(&(max_age.as_millis() as u64))
            .then_some(self.status.work_position_mm?)
    }
    pub fn query(&mut self, query: &str) -> Result<(), String> {
        self.controls.require_admission()?;
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Read-only queries require an idle connected controller".into());
        }
        match super::classify_macro(query)? {
            super::MacroClass::Status => {
                self.tx
                    .try_send(Command::RefreshStatus)
                    .map_err(|error| format!("Machine command queue is busy: {error}"))?;
                self.status.note("Status query queued…");
                Ok(())
            }
            super::MacroClass::Observation => {
                // Canonicalize only whitelisted read queries so diagnostic ownership
                // matches GRBL's case-insensitive command syntax. Generic program
                // bytes retain their immutable reviewed identity.
                let mut bytes = query.trim().to_ascii_uppercase().into_bytes();
                bytes.push(b'\n');
                self.start(ExecutionSnapshot::from_bytes(std::sync::Arc::new(bytes))?)
            }
            _ => Err("Use reviewed execution for commands that are not read-only queries".into()),
        }
    }

    /// Reads the controller again while it is connected but not ready.
    pub fn recheck(&mut self) -> Result<(), String> {
        self.controls.require_admission()?;
        if self.status.state != RuntimeState::NotReady {
            return Err("Recheck is available only while connected and not ready".into());
        }
        self.tx
            .try_send(Command::RefreshStatus)
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.status.note("Rechecking controller…");
        Ok(())
    }

    pub fn clear_console(&mut self) -> Result<(), String> {
        self.controls.require_admission()?;
        self.tx
            .try_send(Command::ClearConsole)
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.status.console_records.clear();
        Ok(())
    }
}

enum ObservationFailure {
    Blocker(ReadinessBlocker),
    Cancelled(String),
}

impl From<ObservationFailure> for Cause {
    fn from(failure: ObservationFailure) -> Self {
        match failure {
            ObservationFailure::Blocker(blocker) => blocker.into(),
            ObservationFailure::Cancelled(message) => message.into(),
        }
    }
}

#[derive(Clone, Copy)]
enum PoweredObservationPurpose<'a> {
    Review(&'a AtomicBool),
    Execution,
}

fn empty_progress() -> Progress {
    Progress {
        total_lines: 0,
        fully_written_lines: 0,
        acknowledged_lines: 0,
        reserved_rx_bytes: 0,
    }
}
fn runtime_state(s: SessionState) -> RuntimeState {
    match s {
        SessionState::Ready => RuntimeState::Ready,
        SessionState::Running | SessionState::HoldRequested => RuntimeState::Running,
        SessionState::Holding => RuntimeState::Holding,
        SessionState::Stopping => RuntimeState::Stopping,
        SessionState::Complete => RuntimeState::Complete,
        SessionState::Alarm => RuntimeState::Alarm,
        SessionState::Uncertain => RuntimeState::Uncertain,
        SessionState::Error => RuntimeState::Error,
        SessionState::Disconnected => RuntimeState::Disconnected,
    }
}

fn worker<T: MachineTransport>(
    profile: MachineProfile,
    mut transport: T,
    commands: mpsc::Receiver<Command>,
    events: status_events::Sender,
    controls: WorkerControls,
    clock: Instant,
    capture: Option<super::ConnectionCapture>,
) {
    let connection_epoch = NEXT_CONNECTION_EPOCH.fetch_add(1, Ordering::Relaxed);
    let last_phase = std::cell::Cell::new(None);
    let publish_phase = |kind| {
        let phase = ConnectionPhase::for_query(kind);
        if last_phase.replace(Some(phase)) != Some(phase) {
            let _ = events.send(initial_connection_status(phase));
        }
    };
    let (result, transport_failed) = {
        let mut observed =
            super::connection_capture::ObservationTransport::new(&mut transport, capture.clone());
        let result = drive_observation_for(
            ObservationSession::for_profile(&profile),
            &mut observed,
            &commands,
            connection_epoch,
            &clock,
            &controls,
            ObservationPurpose::Initial(&publish_phase),
        );
        (result, observed.transport_failed)
    };
    if let Some(capture) = capture {
        capture.finish(if result.is_ok() {
            "observation_complete"
        } else {
            "observation_failed"
        });
    }
    let observation = match result {
        Ok(observation) => observation,
        Err(ObservationFailure::Blocker(
            blocker @ (ReadinessBlocker::MalformedResponse {
                query: ObservationKind::Offsets,
                ..
            }
            | ReadinessBlocker::NonFiniteOffset { .. }
            | ReadinessBlocker::UnverifiedWorkOffset { .. }),
        )) if !transport_failed => {
            diagnostic_worker::run_offset_diagnostics(
                transport, commands, events, controls, blocker,
            );
            return;
        }
        // 724: a controller that answers but is busy keeps the port open.
        Err(ObservationFailure::Blocker(blocker @ ReadinessBlocker::NotIdle { .. }))
            if !transport_failed =>
        {
            not_ready_worker::run_not_ready(
                transport,
                commands,
                events,
                clock,
                not_ready_worker::NotReady {
                    connection_epoch,
                    profile,
                    observation: None,
                    blockers: vec![blocker],
                },
                controls,
            );
            return;
        }
        Err(failure) => {
            send_observation_failure(&events, failure, None);
            return;
        }
    };
    if observation.controller_state == ObservedControllerState::Alarm {
        match observation.home_admission(&profile, connection_epoch) {
            Ok(admission) => {
                run_needs_home(
                    transport,
                    commands,
                    events,
                    clock,
                    ConnectionProof {
                        connection_epoch,
                        profile,
                        observation,
                    },
                    admission,
                    controls,
                );
            }
            Err(blockers) => send_blocked_observation(&events, observation, blockers),
        }
        return;
    }
    let blockers = observation.blockers(&profile, connection_epoch);
    if !blockers.is_empty() {
        // 724: a complete observation keeps the port open while it is not ready.
        not_ready_worker::run_not_ready(
            transport,
            commands,
            events,
            clock,
            not_ready_worker::NotReady {
                connection_epoch,
                profile,
                observation: Some(observation),
                blockers,
            },
            controls,
        );
        return;
    }
    let session = GrblSession::new(profile.clone(), 5_000).unwrap();
    let transport = trailing::TrailingText::new(transport, events.fault_latch(), &controls);
    run(
        session,
        transport,
        commands,
        events,
        clock,
        ConnectionProof {
            connection_epoch,
            profile,
            observation,
        },
        controls,
    );
}

fn send_blocked_observation(
    events: &status_events::Sender,
    observation: ControllerObservation,
    blockers: Vec<ReadinessBlocker>,
) {
    let message = blockers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    let _ = events.send(RuntimeStatus {
        state: RuntimeState::Error,
        progress: empty_progress(),
        message,
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation: Some(observation),
        readiness_blockers: blockers,
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    });
}

/// Silence allowed after one work-offset probe.
const WORK_OFFSET_PROBE_SILENCE: Duration = Duration::from_secs(3);
/// Upper bound of the whole wait: the CV50 probe limit at four times its interval.
const WORK_OFFSET_WAIT_LIMIT: Duration = Duration::from_secs(15);

/// The firmware decides which status report carries WCO, so the wait for it is
/// bounded by the probe count. Wall-clock time only detects a silent controller:
/// a fixed total cannot hold 30 probes at 125 ms plus real serial latency.
#[derive(Default)]
struct WorkOffsetWait {
    active: Option<(Instant, u8, Instant)>,
    /// Time spent in finished waits, credited to the budget of later queries.
    credit: Duration,
}

impl WorkOffsetWait {
    /// `probes` is the probe count while the wait is active. Returns whether the
    /// observation deadline has passed.
    fn expired(&mut self, probes: Option<u8>, elapsed: Duration, ordinary: Duration) -> bool {
        let now = Instant::now();
        let Some(probes) = probes else {
            if let Some((since, ..)) = self.active.take() {
                self.credit += now.duration_since(since);
            }
            return elapsed > ordinary + self.credit;
        };
        let (since, seen, probe_at) = self.active.get_or_insert((now, probes, now));
        if *seen != probes {
            *seen = probes;
            *probe_at = now;
        }
        now.duration_since(*probe_at) > WORK_OFFSET_PROBE_SILENCE
            || now.duration_since(*since) > WORK_OFFSET_WAIT_LIMIT
    }
}

struct ConnectionProof {
    connection_epoch: u64,
    profile: MachineProfile,
    observation: ControllerObservation,
}

fn drive_observation<T: MachineTransport>(
    observation: ObservationSession,
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    connection_epoch: u64,
    clock: &Instant,
    controls: &WorkerControls,
) -> Result<ControllerObservation, ObservationFailure> {
    drive_observation_for(
        observation,
        transport,
        commands,
        connection_epoch,
        clock,
        controls,
        ObservationPurpose::Recheck,
    )
}

#[derive(Clone, Copy)]
enum ObservationPurpose<'a> {
    Initial(&'a dyn Fn(ObservationKind)),
    Recheck,
    StopRecovery,
}

fn drive_observation_for<T: MachineTransport>(
    mut observation: ObservationSession,
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    connection_epoch: u64,
    clock: &Instant,
    controls: &WorkerControls,
    purpose: ObservationPurpose<'_>,
) -> Result<ControllerObservation, ObservationFailure> {
    let initial = matches!(purpose, ObservationPurpose::Initial(_));
    if initial {
        observation.enable_initial_retry();
    }
    let started = Instant::now();
    let mut read_queue_empty = true;
    let mut reported_kind = None;
    let mut home_extension = Duration::ZERO;
    let mut work_offset_wait = WorkOffsetWait::default();
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            return Err(ObservationFailure::Cancelled(
                "Connection owner closed during observation".into(),
            ));
        }
        let budget = if initial && observation.has_startup_identity() {
            8
        } else {
            3
        };
        if observation.take_home_reply() {
            home_extension = started.elapsed().min(Duration::from_secs(120));
        }
        if work_offset_wait.expired(
            observation.cv50_work_offset_probes(),
            started.elapsed(),
            Duration::from_secs(budget) + home_extension,
        ) {
            let blocker =
                observation
                    .pending_offset_failure()
                    .unwrap_or(ReadinessBlocker::TimedOut {
                        query: observation.current_kind(),
                    });
            return Err(ObservationFailure::Blocker(blocker));
        }
        if let Ok(command) = controls.communication.try_command(commands) {
            if matches!(command, Command::RefreshStatus | Command::ClearConsole)
                || (matches!(purpose, ObservationPurpose::StopRecovery)
                    && matches!(command, Command::Stop))
            {
                continue;
            }
            let reason = match command {
                Command::Disconnect => "Connection cancelled during controller observation",
                Command::Stop => RECHECK_CANCELLED,
                Command::StopHome => "Home cancelled before motion",
                Command::Home(_) => "Controller observation interrupted by another Home request",
                _ => "Controller observation interrupted by another command",
            };
            return Err(ObservationFailure::Cancelled(reason.into()));
        }
        let kind = observation.current_kind();
        if Some(kind) != reported_kind {
            if let ObservationPurpose::Initial(publish) = purpose {
                publish(kind);
            }
            reported_kind = Some(kind);
        }
        // Reopening a running controller need not produce a new reset banner.
        // Probe identity read-only after a passive grace, never force a reset.
        if started.elapsed() >= Duration::from_millis(500) {
            observation.probe_running_controller();
        }
        if initial {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            observation.startup_tick(elapsed_ms);
        }
        if let Some(bytes) = observation
            .next_write()
            .filter(|bytes| read_queue_empty || *bytes != b"?")
        {
            match transport.write_with_cause(bytes) {
                Ok(0) => {}
                Ok(count) => observation.written(count).map_err(|detail| {
                    ObservationFailure::Blocker(ReadinessBlocker::MalformedResponse {
                        query: observation.current_kind(),
                        detail,
                    })
                })?,
                Err(cause) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::from_poll_error(observation.current_kind(), cause),
                    ))
                }
            }
        }
        // Bound work, but drain queued fragments before the polling sleep.
        let mut bytes = [0_u8; 512];
        read_queue_empty = false;
        for _ in 0..16 {
            match transport.read_with_cause(&mut bytes) {
                Ok(TransportPoll::Read(count)) if count > 0 && count <= bytes.len() => {
                    observation.feed(&bytes[..count]);
                }
                Ok(TransportPoll::Read(0) | TransportPoll::NoData) => {
                    read_queue_empty = true;
                    break;
                }
                Ok(TransportPoll::Read(_)) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::MalformedResponse {
                            query: observation.current_kind(),
                            detail: "Transport returned an invalid read count".into(),
                        },
                    ));
                }
                Ok(TransportPoll::Disconnected) => {
                    return Err(ObservationFailure::Blocker(observation.link_loss_blocker()))
                }
                Err(cause) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::from_poll_error(observation.current_kind(), cause),
                    ))
                }
            }
            if observation.failure().is_some() || observation.is_complete() {
                break;
            }
        }
        if read_queue_empty && observation.failure().is_none() {
            observation.work_offset_tick(started.elapsed().as_millis() as u64);
        }
        if initial && read_queue_empty && observation.failure().is_none() {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            observation.startup_homing_tick(elapsed_ms);
            observation.offset_retry_tick(elapsed_ms);
        }
        if let Some(failure) = observation.failure() {
            return Err(ObservationFailure::Blocker(failure.clone()));
        }
        if observation.is_complete() {
            return observation
                .finish(connection_epoch, clock.elapsed().as_millis() as u64)
                .map_err(ObservationFailure::Blocker);
        }
        thread::sleep(Duration::from_millis(3));
    }
}

fn drive_powered_observation<T: MachineTransport>(
    mut observation: PoweredObservationSession,
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    connection_epoch: u64,
    clock: &Instant,
    controls: &WorkerControls,
    purpose: PoweredObservationPurpose<'_>,
) -> Result<PoweredControllerProof, ObservationFailure> {
    let started = Instant::now();
    let mut read_queue_empty = true;
    let mut work_offset_wait = WorkOffsetWait::default();
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            return Err(ObservationFailure::Cancelled(
                "Connection owner closed during powered observation".into(),
            ));
        }
        if matches!(purpose, PoweredObservationPurpose::Review(cancel) if cancel.load(Ordering::Acquire))
        {
            return Err(ObservationFailure::Cancelled(
                "Low-power Frame review cancelled".into(),
            ));
        }
        if controls.cancel_start.load(Ordering::Acquire) {
            if !controls.communication.disconnect_requested() {
                return Err(ObservationFailure::Cancelled(
                    "Low-power Frame review cancelled by Stop".into(),
                ));
            }
            if matches!(purpose, PoweredObservationPurpose::Review(_)) {
                return Err(ObservationFailure::Cancelled(
                    "Connection cancelled during powered observation".into(),
                ));
            }
        }
        if work_offset_wait.expired(
            observation.cv50_work_offset_probes(),
            started.elapsed(),
            Duration::from_secs(3),
        ) {
            return Err(ObservationFailure::Blocker(ReadinessBlocker::TimedOut {
                query: observation.current_kind(),
            }));
        }
        if matches!(purpose, PoweredObservationPurpose::Execution) {
            if let Ok(command) = controls.communication.try_command(commands) {
                let reason = match command {
                    Command::Disconnect => "Connection cancelled during powered observation",
                    Command::Stop => "Low-power Frame cancelled during controller recheck",
                    _ => "Powered observation interrupted by another command",
                };
                return Err(ObservationFailure::Cancelled(reason.into()));
            }
        }
        if let Some(bytes) = observation
            .next_write()
            .filter(|bytes| read_queue_empty || *bytes != b"?")
        {
            match transport.write_with_cause(bytes) {
                Ok(0) => {}
                Ok(count) => observation.written(count).map_err(|detail| {
                    ObservationFailure::Blocker(ReadinessBlocker::MalformedResponse {
                        query: observation.current_kind(),
                        detail,
                    })
                })?,
                Err(cause) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::from_poll_error(observation.current_kind(), cause),
                    ))
                }
            }
        }
        let mut bytes = [0_u8; 512];
        read_queue_empty = false;
        for _ in 0..16 {
            match transport.read_with_cause(&mut bytes) {
                Ok(TransportPoll::Read(count)) if count > 0 && count <= bytes.len() => {
                    observation.feed(&bytes[..count]);
                }
                Ok(TransportPoll::Read(0) | TransportPoll::NoData) => {
                    read_queue_empty = true;
                    break;
                }
                Ok(TransportPoll::Read(_)) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::MalformedResponse {
                            query: observation.current_kind(),
                            detail: "Transport returned an invalid read count".into(),
                        },
                    ))
                }
                Ok(TransportPoll::Disconnected) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::StaleConnection,
                    ))
                }
                Err(cause) => {
                    return Err(ObservationFailure::Blocker(
                        ReadinessBlocker::from_poll_error(observation.current_kind(), cause),
                    ))
                }
            }
            if observation.failure().is_some() || observation.is_complete() {
                break;
            }
        }
        if read_queue_empty {
            observation.work_offset_tick(started.elapsed().as_millis() as u64);
        }
        if let Some(failure) = observation.failure() {
            return Err(ObservationFailure::Blocker(failure.clone()));
        }
        if observation.is_complete() {
            return observation
                .finish(connection_epoch, clock.elapsed().as_millis() as u64)
                .map_err(ObservationFailure::Blocker);
        }
        thread::sleep(Duration::from_millis(3));
    }
}

/// Finish a realtime status record with the `GrblSession` that already owns its
/// partial receive buffer before handing the transport to `ObservationSession`.
fn finish_pending_status<T: MachineTransport>(
    session: &mut GrblSession,
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    baseline_observed_ms: Option<u64>,
    clock: &Instant,
    controls: &WorkerControls,
) -> Result<(), ObservationFailure> {
    let started = Instant::now();
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            return Err(ObservationFailure::Cancelled(
                "Connection owner closed during status refresh".into(),
            ));
        }
        if started.elapsed() > Duration::from_secs(3) {
            return Err(ObservationFailure::Blocker(ReadinessBlocker::TimedOut {
                query: ObservationKind::Status,
            }));
        }
        if let Ok(command) = controls.communication.try_command(commands) {
            let reason = match command {
                // A refresh is already in flight. Coalesce duplicate UI ticks
                // instead of aborting the reviewed Start or issuing another '?'.
                Command::RefreshStatus => continue,
                // Console history is local presentation state and does not alter
                // the controller or the pending review; honor it immediately.
                Command::ClearConsole => {
                    session.clear_diagnostic_records();
                    continue;
                }
                Command::Disconnect => "Connection cancelled during status refresh",
                Command::Stop => RECHECK_CANCELLED,
                Command::StopHome => "Home cancelled before motion",
                Command::Home(_) => "Status refresh interrupted by another Home request",
                _ => "Status refresh interrupted by another command",
            };
            return Err(ObservationFailure::Cancelled(reason.into()));
        }
        let now = clock.elapsed().as_millis() as u64;
        // A record completed in the same millisecond as the previous one cannot
        // prove that the outstanding response was consumed. Let the monotonic
        // runtime clock advance before giving its completion a timestamp.
        if baseline_observed_ms.is_some_and(|baseline| now <= baseline) {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        session.poll_transport(transport, now).map_err(|cause| {
            ObservationFailure::Blocker(ReadinessBlocker::from_poll_error(
                ObservationKind::Status,
                cause,
            ))
        })?;
        match session.state() {
            SessionState::Disconnected => {
                return Err(ObservationFailure::Blocker(
                    ReadinessBlocker::StaleConnection,
                ))
            }
            SessionState::Alarm => {
                return Err(ObservationFailure::Blocker(ReadinessBlocker::NotIdle {
                    observed: "Alarm".into(),
                }))
            }
            SessionState::Uncertain | SessionState::Error => {
                return Err(ObservationFailure::Blocker(
                    ReadinessBlocker::from_poll_error(
                        ObservationKind::Status,
                        session
                            .fault_cause()
                            .unwrap_or_else(|| "Controller status refresh failed".into()),
                    ),
                ))
            }
            _ => {}
        }
        if session.finished_idle_refresh(baseline_observed_ms) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(3));
    }
}

fn send_observation_failure(
    events: &status_events::Sender,
    failure: ObservationFailure,
    observation: Option<ControllerObservation>,
) {
    let (state, message, readiness_blockers) = match failure {
        ObservationFailure::Blocker(blocker) => {
            let state = if matches!(
                blocker,
                ReadinessBlocker::StaleConnection
                    | ReadinessBlocker::UnverifiedWorkOffset {
                        reason: super::WorkOffsetFailure::ConnectionLost,
                        ..
                    }
            ) {
                RuntimeState::Disconnected
            } else {
                RuntimeState::Error
            };
            (state, blocker.to_string(), vec![blocker])
        }
        ObservationFailure::Cancelled(message) => (RuntimeState::Disconnected, message, Vec::new()),
    };
    let communication_issue = readiness_blockers
        .first()
        .and_then(ReadinessBlocker::communication_issue);
    let _ = events.send(RuntimeStatus {
        state,
        progress: empty_progress(),
        message: message.clone(),
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![format!("Read-only observation failed: {message}")],
        observation,
        readiness_blockers,
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue,
    });
}

fn run<T: MachineTransport>(
    mut session: GrblSession,
    mut transport: T,
    commands: mpsc::Receiver<Command>,
    events: status_events::Sender,
    clock: Instant,
    proof: ConnectionProof,
    controls: WorkerControls,
) {
    let ConnectionProof {
        mut connection_epoch,
        profile,
        mut observation,
    } = proof;
    if let Err(message) = session.seed_current_controller_observation(&observation) {
        let _ = events.send(RuntimeStatus {
            state: RuntimeState::Error,
            progress: empty_progress(),
            message,
            plan_id: None,
            work_position_mm: None,
            position_observed_ms: None,
            coordinates: None,
            origin_request: None,
            jog_request: None,
            console_records: vec![],
            observation: Some(observation),
            readiness_blockers: vec![],
            home_admission: None,
            interruption: None,
            fault_recovery: None,
            activity: None,
            controller_code: None,
            communication_issue: None,
        });
        return;
    }
    let mut plan_id = None;
    let mut fault_recovery = None;
    let mut interruption: Option<super::Interruption> = None;
    // Manual operations may replace the session object; they must not erase the
    // connection's prior program admission when deciding whether Home is offered.
    let mut program_started = false;
    let mut last: Option<(SessionState, usize, usize, Option<u64>, u64)> = None;
    let mut last_diagnostic_publish_ms = 0_u64;
    let mut command_refusal: Option<(SessionState, Cause)> = None;
    let mut next_idle_status_ms = 500_u64;
    let mut pending_status_baseline_ms: Option<Option<u64>> = None;
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            session.disconnect();
            reset_fault_with_monitor(&mut session, &mut transport, Some(&controls.communication));
            return;
        }
        loop {
            let command = if controls.communication.disconnect_request()
                == communication::DisconnectRequest::Confirmed
            {
                // An inner operation may have consumed Disconnect while
                // cancelling a read-only recheck or refusing admission.
                Command::Disconnect
            } else if controls.stop_requested.swap(false, Ordering::AcqRel) {
                Command::Stop
            } else {
                match controls.communication.try_command(&commands) {
                    Ok(command) => command,
                    Err(_) => break,
                }
            };
            if controls.owner_closed.load(Ordering::Acquire) {
                session.disconnect();
                reset_fault_with_monitor(
                    &mut session,
                    &mut transport,
                    Some(&controls.communication),
                );
                return;
            }
            let now = clock.elapsed().as_millis() as u64;
            let fresh_operation = matches!(
                &command,
                Command::Start { .. }
                    | Command::Jog(..)
                    | Command::Origin(..)
                    | Command::StartFrame(..)
                    | Command::StartLowPowerFrame(..)
                    | Command::Home(..)
            );
            if fresh_operation {
                fault_recovery = None;
            }
            // A refusal keeps its cause, text and code together, until it is published.
            let result: Result<(), Cause> = match command {
                Command::Jog(admission, request) => {
                    if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) {
                        let mut refused = status(
                            &session,
                            None,
                            "Controller is not ready for manual movement",
                            Some(observation.clone()),
                        );
                        refused.jog_request = Some(request);
                        let _ = events.send(refused);
                        Ok(())
                    } else {
                        if pending_status_baseline_ms.is_some() || !session.response_boundary() {
                            let baseline = pending_status_baseline_ms
                                .take()
                                .flatten()
                                .or_else(|| session.latest_work_position().map(|v| v.1));
                            if let Err(failure) = finish_pending_status(
                                &mut session,
                                &mut transport,
                                &commands,
                                baseline,
                                &clock,
                                &controls,
                            ) {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        }
                        let proof = ConnectionProof {
                            connection_epoch,
                            profile: profile.clone(),
                            observation: observation.clone(),
                        };
                        match jog_worker::perform_jog(
                            (*admission, request),
                            &mut transport,
                            &proof,
                            &commands,
                            &events,
                            &clock,
                            &controls,
                        ) {
                            Ok(result) => {
                                session = result.session;
                                last = None;
                                plan_id = None;
                                next_idle_status_ms = clock.elapsed().as_millis() as u64 + 500;
                                let mut completed = status(
                                    &session,
                                    None,
                                    if result.cancelled {
                                        "Manual movement cancelled"
                                    } else {
                                        "Manual movement complete"
                                    },
                                    Some(observation.clone()),
                                );
                                completed.jog_request = Some(request);
                                let _ = events.send(completed);
                                Ok(())
                            }
                            Err(failure) if failure.uncertain => {
                                let mut terminal = status(
                                    &session,
                                    None,
                                    &failure.message,
                                    Some(observation.clone()),
                                );
                                terminal.state = RuntimeState::Uncertain;
                                terminal.jog_request = Some(request);
                                terminal.coordinates = None;
                                terminal.work_position_mm = None;
                                terminal.position_observed_ms = None;
                                let _ = events.send(terminal);
                                return;
                            }
                            Err(failure) => {
                                let mut refused = status(
                                    &session,
                                    None,
                                    &failure.message,
                                    Some(observation.clone()),
                                );
                                refused.jog_request = Some(request);
                                let _ = events.send(refused);
                                Ok(())
                            }
                        }
                    }
                }
                Command::CancelJog => Ok(()),
                Command::Origin(action, admission, request) => {
                    if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) {
                        let mut refused = status(
                            &session,
                            None,
                            "Origin changes require an idle, ready controller",
                            Some(observation.clone()),
                        );
                        refused.origin_request = Some(request);
                        let _ = events.send(refused);
                        Ok(())
                    } else {
                        if pending_status_baseline_ms.is_some() || !session.response_boundary() {
                            let baseline = pending_status_baseline_ms
                                .take()
                                .flatten()
                                .or_else(|| session.latest_work_position().map(|p| p.1));
                            if let Err(failure) = finish_pending_status(
                                &mut session,
                                &mut transport,
                                &commands,
                                baseline,
                                &clock,
                                &controls,
                            ) {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        }
                        let mut observing = status(
                            &session,
                            None,
                            "Rechecking origin operation…",
                            Some(observation.clone()),
                        );
                        observing.state = RuntimeState::Observing;
                        observing.origin_request = Some(request);
                        let _ = events.send(observing);
                        match perform_origin_operation(
                            action,
                            &admission,
                            &mut transport,
                            OriginEnvironment {
                                profile: &profile,
                                connection_epoch,
                                observation: &observation,
                                commands: &commands,
                                clock: &clock,
                                controls: &controls,
                            },
                        ) {
                            Ok((updated, refreshed)) => {
                                session = updated;
                                last = None;
                                observation = refreshed;
                                plan_id = None;
                                next_idle_status_ms = clock.elapsed().as_millis() as u64 + 500;
                                let mut verified = status(
                                    &session,
                                    None,
                                    "Origin updated and verified",
                                    Some(observation.clone()),
                                );
                                verified.origin_request = Some(request);
                                let _ = events.send(verified);
                                Ok(())
                            }
                            Err(failure) if failure.uncertain => {
                                let mut terminal = status(
                                    &session,
                                    None,
                                    &failure.message,
                                    Some(observation.clone()),
                                );
                                terminal.state = RuntimeState::Uncertain;
                                terminal.origin_request = Some(request);
                                terminal.coordinates = None;
                                terminal.work_position_mm = None;
                                terminal.position_observed_ms = None;
                                let _ = events.send(terminal);
                                return;
                            }
                            Err(failure) => {
                                let mut refused = status(
                                    &session,
                                    None,
                                    &failure.message,
                                    Some(observation.clone()),
                                );
                                refused.origin_request = Some(request);
                                let _ = events.send(refused);
                                Ok(())
                            }
                        }
                    }
                }
                Command::Start {
                    snapshot,
                    admission,
                } => {
                    let candidate_plan_id = snapshot.plan_id.clone();
                    if snapshot.program.contains_coordinate_write() {
                        Err(
                            "Coordinate writes require the dedicated reviewed origin operation"
                                .into(),
                        )
                    } else if is_home_command_snapshot(&snapshot) {
                        Err("Home requires the dedicated reviewed Home operation".into())
                    } else if snapshot.program.is_direct_frame() {
                        Err("Direct Frame requires the typed Frame entry point".into())
                    } else if admission.is_some() && is_read_only_observation_snapshot(&snapshot) {
                        Err("Captured start requires a reviewed executable job".into())
                    } else if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) {
                        Err("Controller is not ready for a new reviewed execution".into())
                    } else {
                        let mut admission_error = None;
                        if !is_read_only_observation_snapshot(&snapshot) {
                            let _ = events.send(RuntimeStatus {
                                state: RuntimeState::Observing,
                                progress: empty_progress(),
                                message: "Rechecking controller settings before execution…".into(),
                                plan_id: Some(candidate_plan_id.clone()),
                                work_position_mm: session
                                    .latest_work_position()
                                    .map(|value| value.0),
                                position_observed_ms: session
                                    .latest_work_position()
                                    .map(|value| value.1),
                                coordinates: session.latest_coordinates(),
                                origin_request: None,
                                jog_request: None,
                                console_records: session.console_evidence(),
                                observation: Some(observation.clone()),
                                readiness_blockers: vec![],
                                home_admission: None,
                                interruption: None,
                                fault_recovery: None,
                                activity: None,
                                controller_code: None,
                                communication_issue: None,
                            });
                            if pending_status_baseline_ms.is_some() || !session.response_boundary()
                            {
                                let baseline =
                                    pending_status_baseline_ms.take().flatten().or_else(|| {
                                        session.latest_work_position().map(|value| value.1)
                                    });
                                if let Err(failure) = finish_pending_status(
                                    &mut session,
                                    &mut transport,
                                    &commands,
                                    baseline,
                                    &clock,
                                    &controls,
                                ) {
                                    send_observation_failure(
                                        &events,
                                        failure,
                                        Some(observation.clone()),
                                    );
                                    return;
                                }
                            }
                            let refreshed = match drive_observation(
                                ObservationSession::recheck(&observation),
                                &mut transport,
                                &commands,
                                connection_epoch,
                                &clock,
                                &controls,
                            ) {
                                Ok(refreshed) => refreshed,
                                Err(failure) => {
                                    send_observation_failure(
                                        &events,
                                        failure,
                                        Some(observation.clone()),
                                    );
                                    return;
                                }
                            };
                            let blockers = refreshed.blockers(&profile, connection_epoch);
                            if !blockers.is_empty() {
                                let message = blockers
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join("; ");
                                let _ = events.send(RuntimeStatus {
                                    state: RuntimeState::Error,
                                    progress: empty_progress(),
                                    message,
                                    plan_id: Some(candidate_plan_id),
                                    work_position_mm: None,
                                    position_observed_ms: None,
                                    coordinates: session.latest_coordinates(),
                                    origin_request: None,
                                    jog_request: None,
                                    console_records: vec![],
                                    observation: Some(refreshed),
                                    readiness_blockers: blockers,
                                    home_admission: None,
                                    interruption: None,
                                    fault_recovery: None,
                                    activity: None,
                                    controller_code: None,
                                    communication_issue: None,
                                });
                                return;
                            }
                            observation = refreshed;
                            if let Some(admission) = &admission {
                                let environment = OriginEnvironment {
                                    profile: &profile,
                                    connection_epoch,
                                    observation: &observation,
                                    commands: &commands,
                                    clock: &clock,
                                    controls: &controls,
                                };
                                match fresh_coordinate_session(
                                    &mut transport,
                                    &environment,
                                    PositionReadFor::StartAdmission,
                                ) {
                                    Ok(fresh_session) => {
                                        session = fresh_session;
                                        last = None;
                                        admission_error = match session.latest_coordinates() {
                                            Some(coordinates)
                                                if admission.current(
                                                    &profile,
                                                    connection_epoch,
                                                    coordinates,
                                                    clock.elapsed().as_millis() as u64,
                                                    false,
                                                ) => None,
                                            Some(_) => Some(
                                                "Controller position or coordinate basis changed; prepare the job again"
                                                    .into(),
                                            ),
                                            None => Some(
                                                "Controller did not provide coherent WPos/MPos/WCO coordinates"
                                                    .into(),
                                            ),
                                        };
                                    }
                                    Err(PositionReadFailure::Interrupted(reason)) => {
                                        // A status request may still be in flight, so the
                                        // stream cannot be handed back to the earlier
                                        // session: end exactly like a cancel during the
                                        // recheck that precedes this read.
                                        send_observation_failure(
                                            &events,
                                            ObservationFailure::Cancelled(reason.into()),
                                            Some(observation.clone()),
                                        );
                                        return;
                                    }
                                    Err(PositionReadFailure::Unavailable(cause)) => {
                                        // The controller answered this final check with a
                                        // fault, or not coherently. The earlier session's
                                        // Ready state and coordinates are no longer evidence:
                                        // end like origin, jog and Frame do, before any
                                        // program byte.
                                        let mut terminal = status(
                                            &session,
                                            Some(candidate_plan_id),
                                            &cause,
                                            Some(observation.clone()),
                                        );
                                        terminal.state = RuntimeState::Uncertain;
                                        terminal.coordinates = None;
                                        terminal.work_position_mm = None;
                                        terminal.position_observed_ms = None;
                                        let _ = events.send(terminal);
                                        return;
                                    }
                                    Err(PositionReadFailure::Refused(cause)) => {
                                        admission_error = Some(cause)
                                    }
                                }
                            } else {
                                session = GrblSession::new(profile.clone(), 5_000).unwrap();
                                session.seed_controller_observation(&observation).unwrap();
                            }
                        }
                        if let Some(error) = admission_error {
                            Err(error)
                        } else {
                            // The recheck and position read above can take seconds. The
                            // loop timestamp would start the session with its response
                            // timeout already partly, or wholly, spent.
                            let start_now = clock.elapsed().as_millis() as u64;
                            let result = session.start_cancellable(
                                snapshot,
                                start_now,
                                &controls.cancel_start,
                            );
                            if result.is_ok() {
                                program_started = true;
                                plan_id = Some(candidate_plan_id);
                            }
                            result.map_err(Cause::from)
                        }
                    }
                }
                Command::StartFrame(frame) => {
                    let candidate_plan_id = frame.plan_id().to_owned();
                    if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) {
                        Err("Controller is not ready for a new reviewed execution".into())
                    } else if let Err(error) = frame.recheck(&controls.cancel_start) {
                        Err(error.into())
                    } else if let Err(error) = frame.validate_profile(&profile) {
                        Err(error.into())
                    } else {
                        let _ = events.send(RuntimeStatus {
                            state: RuntimeState::Observing,
                            progress: empty_progress(),
                            message: "Rechecking controller settings before Frame…".into(),
                            plan_id: Some(candidate_plan_id.clone()),
                            work_position_mm: session.latest_work_position().map(|value| value.0),
                            position_observed_ms: session
                                .latest_work_position()
                                .map(|value| value.1),
                            coordinates: session.latest_coordinates(),
                            origin_request: None,
                            jog_request: None,
                            console_records: session.console_evidence(),
                            observation: Some(observation.clone()),
                            readiness_blockers: vec![],
                            home_admission: None,
                            interruption: None,
                            fault_recovery: None,
                            activity: None,
                            controller_code: None,
                            communication_issue: None,
                        });
                        if pending_status_baseline_ms.is_some() || !session.response_boundary() {
                            let baseline = pending_status_baseline_ms
                                .take()
                                .flatten()
                                .or_else(|| session.latest_work_position().map(|value| value.1));
                            if let Err(failure) = finish_pending_status(
                                &mut session,
                                &mut transport,
                                &commands,
                                baseline,
                                &clock,
                                &controls,
                            ) {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        }
                        let refreshed = match drive_observation(
                            ObservationSession::recheck(&observation),
                            &mut transport,
                            &commands,
                            connection_epoch,
                            &clock,
                            &controls,
                        ) {
                            Ok(refreshed) => refreshed,
                            Err(failure) => {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        };
                        let blockers = refreshed.blockers(&profile, connection_epoch);
                        if !blockers.is_empty() {
                            let message = blockers
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join("; ");
                            let _ = events.send(RuntimeStatus {
                                state: RuntimeState::Error,
                                progress: empty_progress(),
                                message,
                                plan_id: Some(candidate_plan_id),
                                work_position_mm: None,
                                position_observed_ms: None,
                                coordinates: session.latest_coordinates(),
                                origin_request: None,
                                jog_request: None,
                                console_records: vec![],
                                observation: Some(refreshed),
                                readiness_blockers: blockers,
                                home_admission: None,
                                interruption: None,
                                fault_recovery: None,
                                activity: None,
                                controller_code: None,
                                communication_issue: None,
                            });
                            return;
                        }
                        let mut frame_session = GrblSession::new(profile.clone(), 5_000).unwrap();
                        frame_session
                            .seed_current_controller_observation(&refreshed)
                            .unwrap();
                        let baseline = frame_session.latest_work_position().map(|value| value.1);
                        frame_session.request_status().unwrap();
                        if let Err(failure) = finish_pending_status(
                            &mut frame_session,
                            &mut transport,
                            &commands,
                            baseline,
                            &clock,
                            &controls,
                        ) {
                            send_observation_failure(&events, failure, Some(refreshed.clone()));
                            return;
                        }
                        let observed_start = frame_session
                            .latest_work_position()
                            .and_then(|value| super::quantize_frame_point(value.0).ok());
                        if observed_start != Some(frame.start_um()) {
                            let _ = events.send(RuntimeStatus {
                                state: RuntimeState::Error,
                                progress: empty_progress(),
                                message: "Current position changed before Frame execution; review Frame again".into(),
                                plan_id: Some(candidate_plan_id),
                                work_position_mm: frame_session
                                    .latest_work_position()
                                    .map(|value| value.0),
                                position_observed_ms: frame_session
                                    .latest_work_position()
                                    .map(|value| value.1),
                                coordinates: session.latest_coordinates(),
                                origin_request: None,
                                jog_request: None,
                                console_records: frame_session.console_evidence(),
                                observation: Some(refreshed),
                                readiness_blockers: vec![],
                                home_admission: None,
            interruption: None,
            fault_recovery: None,
            activity: None,
            controller_code: None,
            communication_issue: None,
                            });
                            return;
                        }
                        observation = refreshed;
                        session = frame_session;
                        last = None;
                        let frame_now = clock.elapsed().as_millis() as u64;
                        let result =
                            session.start_direct_frame(frame, frame_now, &controls.cancel_start);
                        if result.is_ok() {
                            program_started = true;
                            plan_id = Some(candidate_plan_id);
                        }
                        result.map_err(Cause::from)
                    }
                }
                Command::ReviewLowPowerFrame {
                    proposal,
                    power_s,
                    cancel,
                    reply,
                } => {
                    if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) {
                        let error: String =
                            "Controller is not ready for low-power Frame review".into();
                        let _ = reply.send(Err(error.clone()));
                        Err(error.into())
                    } else {
                        let _ = events.send(RuntimeStatus {
                            state: RuntimeState::Observing,
                            progress: empty_progress(),
                            message: "Checking controller for low-power Frame review…".into(),
                            plan_id: Some(proposal.source_plan_id.clone()),
                            work_position_mm: session.latest_work_position().map(|value| value.0),
                            position_observed_ms: session
                                .latest_work_position()
                                .map(|value| value.1),
                            coordinates: session.latest_coordinates(),
                            origin_request: None,
                            jog_request: None,
                            console_records: session.console_evidence(),
                            observation: Some(observation.clone()),
                            readiness_blockers: vec![],
                            home_admission: None,
                            interruption: None,
                            fault_recovery: None,
                            activity: None,
                            controller_code: None,
                            communication_issue: None,
                        });
                        let review: Result<LowPowerFrame, Cause> = (|| {
                            if cancel.load(Ordering::Acquire) {
                                return Err("Low-power Frame review cancelled".into());
                            }
                            if pending_status_baseline_ms.is_some() || !session.response_boundary()
                            {
                                let baseline =
                                    pending_status_baseline_ms.take().flatten().or_else(|| {
                                        session.latest_work_position().map(|value| value.1)
                                    });
                                finish_pending_status(
                                    &mut session,
                                    &mut transport,
                                    &commands,
                                    baseline,
                                    &clock,
                                    &controls,
                                )
                                .map_err(Cause::from)?;
                            }
                            let powered = drive_powered_observation(
                                PoweredObservationSession::recheck(&observation),
                                &mut transport,
                                &commands,
                                connection_epoch,
                                &clock,
                                &controls,
                                PoweredObservationPurpose::Review(&cancel),
                            )
                            .map_err(Cause::from)?;
                            LowPowerFrame::admit(
                                LowPowerFrameAdmission {
                                    proposal: &proposal,
                                    profile: &profile,
                                    observation: &powered,
                                    connection_epoch,
                                    power_s,
                                },
                                &cancel,
                            )
                            .map_err(Cause::from)
                        })();
                        let result = review.as_ref().map(|_| ()).map_err(Clone::clone);
                        let _ = events.send(status(
                            &session,
                            plan_id.clone(),
                            if result.is_ok() {
                                "Low-power Frame review ready"
                            } else {
                                "Low-power Frame review refused"
                            },
                            Some(observation.clone()),
                        ));
                        let _ = reply.send(review.map_err(|cause| cause.text));
                        result
                    }
                }
                Command::StartLowPowerFrame(frame) => {
                    let frame = *frame;
                    let candidate_plan_id = frame.plan_id().to_owned();
                    if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) {
                        Err("Controller is not ready for a new reviewed execution".into())
                    } else if let Err(error) = frame.recheck(&controls.cancel_start) {
                        Err(error.into())
                    } else {
                        let _ = events.send(RuntimeStatus {
                            state: RuntimeState::Observing,
                            progress: empty_progress(),
                            message: "Rechecking powered controller facts before Frame…".into(),
                            plan_id: Some(candidate_plan_id.clone()),
                            work_position_mm: session.latest_work_position().map(|value| value.0),
                            position_observed_ms: session
                                .latest_work_position()
                                .map(|value| value.1),
                            coordinates: session.latest_coordinates(),
                            origin_request: None,
                            jog_request: None,
                            console_records: session.console_evidence(),
                            observation: Some(observation.clone()),
                            readiness_blockers: vec![],
                            home_admission: None,
                            interruption: None,
                            fault_recovery: None,
                            activity: None,
                            controller_code: None,
                            communication_issue: None,
                        });
                        if pending_status_baseline_ms.is_some() || !session.response_boundary() {
                            let baseline = pending_status_baseline_ms
                                .take()
                                .flatten()
                                .or_else(|| session.latest_work_position().map(|value| value.1));
                            if let Err(failure) = finish_pending_status(
                                &mut session,
                                &mut transport,
                                &commands,
                                baseline,
                                &clock,
                                &controls,
                            ) {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        }
                        let powered = match drive_powered_observation(
                            PoweredObservationSession::recheck(&observation),
                            &mut transport,
                            &commands,
                            connection_epoch,
                            &clock,
                            &controls,
                            PoweredObservationPurpose::Execution,
                        ) {
                            Ok(powered) => powered,
                            Err(failure) => {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        };
                        if let Err(error) =
                            frame.recheck_environment(&profile, &powered, connection_epoch)
                        {
                            return send_terminal_error(
                                &events,
                                error,
                                Some(candidate_plan_id),
                                Some(powered.controller.clone()),
                            );
                        }
                        let mut frame_session = GrblSession::new(profile.clone(), 5_000).unwrap();
                        frame_session
                            .seed_current_controller_observation(&powered.controller)
                            .unwrap();
                        let baseline = frame_session.latest_work_position().map(|value| value.1);
                        frame_session.request_status().unwrap();
                        if let Err(failure) = finish_pending_status(
                            &mut frame_session,
                            &mut transport,
                            &commands,
                            baseline,
                            &clock,
                            &controls,
                        ) {
                            send_observation_failure(
                                &events,
                                failure,
                                Some(powered.controller.clone()),
                            );
                            return;
                        }
                        let observed_start = frame_session
                            .latest_work_position()
                            .and_then(|value| super::quantize_frame_point(value.0).ok());
                        if observed_start != Some(frame.start_um()) {
                            return send_terminal_error(
                                &events,
                                "Current position changed before low-power Frame execution; review Frame again".into(),
                                Some(candidate_plan_id),
                                Some(powered.controller.clone()),
                            );
                        }
                        observation = powered.controller.clone();
                        session = frame_session;
                        last = None;
                        let frame_now = clock.elapsed().as_millis() as u64;
                        let result =
                            session.start_low_power_frame(frame, frame_now, &controls.cancel_start);
                        if result.is_ok() {
                            program_started = true;
                            plan_id = Some(candidate_plan_id);
                        }
                        result.map_err(Cause::from)
                    }
                }
                Command::Hold => session.hold().map_err(Cause::from),
                Command::Resume => session.resume().map_err(Cause::from),
                Command::Stop
                    if session.state() == SessionState::Ready
                        && controls.cancel_start.load(Ordering::Acquire) =>
                {
                    Ok(())
                }
                Command::Stop => session.stop().map_err(Cause::from),
                Command::Home(request) => {
                    if ready_home_admission(
                        &session,
                        &observation,
                        &profile,
                        connection_epoch,
                        now,
                        !program_started,
                    )
                    .as_ref()
                        != Some(&request)
                    {
                        Err("Home requires a fresh, inactive, reviewed controller session".into())
                    } else {
                        if pending_status_baseline_ms.is_some() || !session.response_boundary() {
                            let baseline = pending_status_baseline_ms
                                .take()
                                .flatten()
                                .or_else(|| session.latest_work_position().map(|value| value.1));
                            if let Err(failure) = finish_pending_status(
                                &mut session,
                                &mut transport,
                                &commands,
                                baseline,
                                &clock,
                                &controls,
                            ) {
                                send_observation_failure(
                                    &events,
                                    failure,
                                    Some(observation.clone()),
                                );
                                return;
                            }
                        }
                        let proof = ConnectionProof {
                            connection_epoch,
                            profile: profile.clone(),
                            observation: observation.clone(),
                        };
                        match perform_home(
                            &mut transport,
                            &commands,
                            &events,
                            &clock,
                            &proof,
                            &request,
                            &controls,
                        ) {
                            Ok(verified) => {
                                observation = verified;
                                session = GrblSession::new(profile.clone(), 5_000).unwrap();
                                session.seed_controller_observation(&observation).unwrap();
                                pending_status_baseline_ms = None;
                                next_idle_status_ms = 0;
                                last = None;
                                Ok(())
                            }
                            Err(HomeFailure::CancelledBeforeMotion(message)) => Err(message.into()),
                            Err(HomeFailure::Terminal(state, message)) => {
                                let mut failed =
                                    status(&session, None, &message, Some(observation.clone()));
                                failed.state = state;
                                failed.coordinates = None;
                                failed.work_position_mm = None;
                                failed.position_observed_ms = None;
                                let _ = events.send(failed);
                                return;
                            }
                        }
                    }
                }
                Command::StopHome => Err("No Home operation is active".into()),
                Command::Disconnect => {
                    session.disconnect();
                    reset_fault_with_monitor(
                        &mut session,
                        &mut transport,
                        Some(&controls.communication),
                    );
                    let _ = events.send(status(
                        &session,
                        plan_id.clone(),
                        "Disconnected",
                        Some(observation.clone()),
                    ));
                    return;
                }
                Command::RefreshStatus => {
                    let result = session.request_diagnostic_status();
                    if result.is_ok() && pending_status_baseline_ms.is_none() {
                        pending_status_baseline_ms =
                            Some(session.latest_work_position().map(|value| value.1));
                    }
                    result.map_err(Cause::from)
                }
                Command::ClearConsole => {
                    session.clear_diagnostic_records();
                    Ok(())
                }
            };
            if result.is_ok() {
                command_refusal = None;
            }
            if fresh_operation && result.is_ok() {
                interruption = None;
            }
            if let Err(error) = result {
                command_refusal = Some((session.state(), error.clone()));
                let _ = events.send(RuntimeStatus {
                    state: runtime_state(session.state()),
                    progress: session.progress(),
                    activity: job_activity(&session, plan_id.as_deref(), false),
                    controller_code: error.code,
                    communication_issue: error.communication_issue,
                    message: error.text,
                    plan_id: plan_id.clone(),
                    work_position_mm: session.latest_work_position().map(|value| value.0),
                    position_observed_ms: session.latest_work_position().map(|value| value.1),
                    coordinates: session.latest_coordinates(),
                    origin_request: None,
                    jog_request: None,
                    console_records: session.console_evidence(),
                    observation: Some(observation.clone()),
                    readiness_blockers: vec![],
                    home_admission: None,
                    interruption: None,
                    fault_recovery: None,
                });
            }
        }
        let now = clock.elapsed().as_millis() as u64;
        if now >= next_idle_status_ms
            && pending_status_baseline_ms.is_none()
            && matches!(
                session.state(),
                SessionState::Ready | SessionState::Complete
            )
        {
            if session.request_status().is_ok() {
                pending_status_baseline_ms =
                    Some(session.latest_work_position().map(|value| value.1));
            }
            next_idle_status_ms = now.saturating_add(500);
        }
        let held_before_fault = (session.state() == SessionState::Holding)
            .then(|| session.latest_coordinates())
            .flatten()
            .filter(|c| now.saturating_sub(c.observed_ms) <= 2_000);
        let active_before_poll = matches!(
            session.state(),
            SessionState::Running
                | SessionState::HoldRequested
                | SessionState::Holding
                | SessionState::Stopping
        );
        if let Err(error) = session.poll_transport(&mut transport, now) {
            if !matches!(
                session.state(),
                SessionState::Uncertain
                    | SessionState::Error
                    | SessionState::Alarm
                    | SessionState::Disconnected
            ) {
                session.disconnect();
            }
            interruption = active_before_poll.then(|| super::Interruption::new(&error));
            publish_pending_interruption(
                &events,
                &session,
                &plan_id,
                &observation,
                interruption.as_ref(),
                &controls.communication,
            );
            let reset = reset_fault_with_monitor(
                &mut session,
                &mut transport,
                Some(&controls.communication),
            );
            // Text and code come from the same cause, and stay together if a
            // verified recovery later replaces the session.
            let message: Cause = if !matches!(reset, FaultReset::NotRequired) {
                session.fault_cause().unwrap_or(error)
            } else {
                error
            };
            let mut failed = status(
                &session,
                plan_id.clone(),
                &message,
                Some(observation.clone()),
            );
            finish_interruption(&mut interruption, &reset);
            failed.interruption = interruption.clone();
            let eligibility = match &reset {
                FaultReset::Transmitted if held_before_fault.is_some() => Ok(()),
                FaultReset::Transmitted => Err(FaultRecoveryBlocker::PositionUnproven),
                FaultReset::Failed => Err(FaultRecoveryBlocker::ResetUnconfirmed),
                FaultReset::NotRequired => {
                    let _ = events.send(failed);
                    return;
                }
            };
            if let Err(reason) = eligibility {
                failed.fault_recovery = Some(FaultRecovery::Unavailable(reason));
                let _ = events.send(failed);
                return;
            }
            failed.state = RuntimeState::Observing;
            failed.fault_recovery = Some(FaultRecovery::Checking);
            let _ = events.send(failed);
            let epoch = NEXT_CONNECTION_EPOCH.fetch_add(1, Ordering::Relaxed);
            let proof = ConnectionProof {
                connection_epoch: epoch,
                profile: profile.clone(),
                observation: observation.clone(),
            };
            match fault_worker::recover(
                &mut transport,
                &commands,
                &clock,
                &controls,
                &proof,
                held_before_fault.unwrap(),
            ) {
                Ok((verified, mut recovered)) => {
                    controls.communication.finish_recovery();
                    recovered.retain_cancelled_trace(&session);
                    session = recovered;
                    observation = verified;
                    program_started = false;
                    plan_id = None;
                    pending_status_baseline_ms = None;
                    next_idle_status_ms = now.saturating_add(500);
                    command_refusal = Some((SessionState::Ready, message));
                    fault_recovery = Some(FaultRecovery::Verified);
                    last = None;
                    connection_epoch = epoch;
                    continue;
                }
                Err(reason) => {
                    let mut failed = status(
                        &session,
                        plan_id.clone(),
                        &message,
                        Some(observation.clone()),
                    );
                    failed.interruption = interruption.clone();
                    failed.fault_recovery = Some(FaultRecovery::Unavailable(
                        FaultRecoveryBlocker::VerificationFailed(reason),
                    ));
                    let _ = events.send(failed);
                    return;
                }
            }
        }
        if let Some(held) = session.take_stop_recovery() {
            let mut recovering = status(
                &session,
                None,
                "Rechecking controller after Stop…",
                Some(observation.clone()),
            );
            recovering.state = RuntimeState::Stopping;
            let _ = events.send(recovering);
            let proof = ConnectionProof {
                connection_epoch,
                profile: profile.clone(),
                observation: observation.clone(),
            };
            match stop_worker::recover(
                &mut transport,
                &commands,
                &clock,
                &controls,
                &proof,
                stop_worker::RecoveryCheckpoint::Stop(held),
            ) {
                Ok((verified, mut recovered)) => {
                    recovered.retain_cancelled_trace(&session);
                    session = recovered;
                    observation = verified;
                    program_started = false;
                    plan_id = None;
                    pending_status_baseline_ms = None;
                    next_idle_status_ms = 0;
                    command_refusal = Some((
                        SessionState::Ready,
                        "Execution cancelled; controller ready".into(),
                    ));
                    last = None;
                }
                Err(message) => {
                    let mut failed = status(&session, None, &message, Some(observation.clone()));
                    failed.state = RuntimeState::Uncertain;
                    failed.coordinates = None;
                    failed.work_position_mm = None;
                    failed.position_observed_ms = None;
                    let _ = events.send(failed);
                    return;
                }
            }
        }
        if pending_status_baseline_ms.is_some() && session.status_exchange_drained() {
            pending_status_baseline_ms = None;
        }
        // Final fault evidence must include actual control transmission.
        if matches!(
            session.state(),
            SessionState::Uncertain
                | SessionState::Error
                | SessionState::Alarm
                | SessionState::Disconnected
        ) {
            if active_before_poll && interruption.is_none() {
                interruption = Some(super::Interruption::new(
                    &session
                        .fault_cause()
                        .unwrap_or_else(|| "Execution interrupted".into()),
                ));
                publish_pending_interruption(
                    &events,
                    &session,
                    &plan_id,
                    &observation,
                    interruption.as_ref(),
                    &controls.communication,
                );
            }
            let reset = reset_fault_with_monitor(
                &mut session,
                &mut transport,
                Some(&controls.communication),
            );
            finish_interruption(&mut interruption, &reset);
        }
        let signature = (
            session.state(),
            session.progress().acknowledged_lines,
            session.progress().fully_written_lines,
            session.latest_work_position().map(|value| value.1),
            session.diagnostic_revision(),
        );
        let diagnostics_only = last.is_some_and(|previous| {
            (previous.0, previous.1, previous.2, previous.3)
                == (signature.0, signature.1, signature.2, signature.3)
        });
        if last != Some(signature)
            && (!diagnostics_only || now.saturating_sub(last_diagnostic_publish_ms) >= 150)
        {
            last = Some(signature);
            last_diagnostic_publish_ms = now;
            let refusal = command_refusal
                .as_ref()
                .filter(|(state, _)| *state == session.state());
            let message: Cause = refusal
                .map(|(_, message)| message.clone())
                .unwrap_or_else(|| match session.state() {
                    SessionState::Ready if session.diagnostic_query_complete() => {
                        "Query complete".into()
                    }
                    SessionState::Ready => "Ready".into(),
                    SessionState::Complete => "Execution complete".into(),
                    SessionState::Running => "Running".into(),
                    SessionState::Holding => "Paused".into(),
                    SessionState::Disconnected => Cause::communication(
                        "Controller connection lost".into(),
                        super::CommunicationIssue::LinkLost,
                    ),
                    _ => session
                        .fault_cause()
                        .unwrap_or_else(|| "Controller state changed".into()),
                });
            let mut published = status(
                &session,
                plan_id.clone(),
                &message,
                Some(observation.clone()),
            );
            published.activity = job_activity(&session, plan_id.as_deref(), refusal.is_none());
            published.fault_recovery = fault_recovery.clone();
            published.interruption = (fault_recovery.is_some()
                || matches!(
                    session.state(),
                    SessionState::Uncertain
                        | SessionState::Error
                        | SessionState::Alarm
                        | SessionState::Disconnected
                ))
            .then(|| interruption.clone())
            .flatten();
            published.home_admission = ready_home_admission(
                &session,
                &observation,
                &profile,
                connection_epoch,
                now,
                !program_started,
            );
            let _ = events.send(published);
        }
        if matches!(
            session.state(),
            SessionState::Disconnected
                | SessionState::Uncertain
                | SessionState::Alarm
                | SessionState::Error
        ) {
            reset_fault_with_monitor(&mut session, &mut transport, Some(&controls.communication));
            return;
        }
        // While program bytes or acknowledgements flow, refill without the pause.
        if !session.take_stream_activity() {
            thread::sleep(Duration::from_millis(3));
        }
    }
}

fn ready_home_admission(
    session: &GrblSession,
    observation: &ControllerObservation,
    profile: &MachineProfile,
    epoch: u64,
    now: u64,
    no_program: bool,
) -> Option<HomeAdmission> {
    if session.state() != SessionState::Ready || !no_program {
        return None;
    }
    let coordinates = session.latest_coordinates()?;
    if !coordinates.idle || now.saturating_sub(coordinates.observed_ms) > 2_000 {
        return None;
    }
    observation.home_admission(profile, epoch).ok()
}

struct OriginFailure {
    message: Cause,
    uncertain: bool,
}

struct OriginEnvironment<'a> {
    profile: &'a MachineProfile,
    connection_epoch: u64,
    observation: &'a ControllerObservation,
    commands: &'a mpsc::Receiver<Command>,
    clock: &'a Instant,
    controls: &'a WorkerControls,
}

fn origin_interruption(
    environment: &OriginEnvironment<'_>,
    uncertain: bool,
) -> Result<(), OriginFailure> {
    if environment.controls.owner_closed.load(Ordering::Acquire)
        || environment.controls.cancel_start.load(Ordering::Acquire)
        || environment
            .controls
            .communication
            .try_command(environment.commands)
            .is_ok()
    {
        return Err(OriginFailure {
            message: "Origin operation interrupted; no automatic replay".into(),
            uncertain,
        });
    }
    Ok(())
}

/// Why a fresh machine position is being read on a new session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PositionReadFor {
    OriginChange,
    StartAdmission,
}

enum PositionReadFailure {
    /// Stopped while a status request may still be in flight.
    Interrupted(&'static str),
    /// The controller faulted, the link failed or the read timed out.
    Unavailable(Cause),
    /// Nothing went wrong on the link, but no position can be admitted.
    Refused(Cause),
}

impl From<PositionReadFailure> for OriginFailure {
    fn from(failure: PositionReadFailure) -> Self {
        match failure {
            PositionReadFailure::Interrupted(message) => Self {
                message: message.into(),
                uncertain: false,
            },
            PositionReadFailure::Unavailable(message) => Self {
                message,
                uncertain: true,
            },
            PositionReadFailure::Refused(message) => Self {
                message,
                uncertain: false,
            },
        }
    }
}

const RECHECK_CANCELLED: &str = "Reviewed execution cancelled during controller recheck";

/// The reason this read must stop now, in the words already used for the
/// operation it serves.
fn position_read_interruption(
    environment: &OriginEnvironment<'_>,
    purpose: PositionReadFor,
) -> Option<&'static str> {
    if purpose == PositionReadFor::OriginChange {
        return origin_interruption(environment, false)
            .is_err()
            .then_some("Origin operation interrupted; no automatic replay");
    }
    if environment.controls.owner_closed.load(Ordering::Acquire) {
        return Some("Connection owner closed during status refresh");
    }
    let stopped = environment.controls.cancel_start.load(Ordering::Acquire)
        && !environment.controls.communication.disconnect_requested();
    loop {
        match environment
            .controls
            .communication
            .try_command(environment.commands)
        {
            // Neither changes the controller nor the reviewed Start.
            Ok(Command::RefreshStatus | Command::ClearConsole) => continue,
            Ok(Command::Disconnect) => return Some("Connection cancelled during status refresh"),
            Ok(Command::Stop) => return Some(RECHECK_CANCELLED),
            Ok(_) => return Some("Status refresh interrupted by another command"),
            Err(_) => break,
        }
    }
    stopped.then_some(RECHECK_CANCELLED)
}

fn fresh_coordinate_session<T: MachineTransport>(
    transport: &mut T,
    environment: &OriginEnvironment<'_>,
    purpose: PositionReadFor,
) -> Result<GrblSession, PositionReadFailure> {
    let mut session = GrblSession::new(environment.profile.clone(), 5_000)
        .map_err(|message| PositionReadFailure::Refused(message.into()))?;
    session
        .seed_controller_observation(environment.observation)
        .map_err(|message| PositionReadFailure::Refused(message.into()))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    // Retry bounded status acquisition for controllers that interleave other records.
    for _ in 0..256 {
        if let Some(reason) = position_read_interruption(environment, purpose) {
            return Err(PositionReadFailure::Interrupted(reason));
        }
        let baseline = session.console_evidence().len();
        session
            .request_diagnostic_status()
            .map_err(|message| PositionReadFailure::Refused(message.into()))?;
        loop {
            if let Some(reason) = position_read_interruption(environment, purpose) {
                return Err(PositionReadFailure::Interrupted(reason));
            }
            if Instant::now() >= deadline {
                return Err(PositionReadFailure::Unavailable(
                    "Timed out reading a coherent machine position".into(),
                ));
            }
            session
                .poll_transport(transport, environment.clock.elapsed().as_millis() as u64)
                .map_err(PositionReadFailure::Unavailable)?;
            if purpose == PositionReadFor::StartAdmission {
                // An `error:` record leaves the session Stopping with a feed
                // hold queued, as a job in motion requires. Before a Start
                // nothing is moving: end on the cause before another poll
                // could transmit that byte.
                if let Some(cause) = session.fault_cause() {
                    return Err(PositionReadFailure::Unavailable(cause));
                }
            }
            if matches!(
                session.state(),
                SessionState::Alarm
                    | SessionState::Error
                    | SessionState::Uncertain
                    | SessionState::Disconnected
            ) {
                return Err(PositionReadFailure::Unavailable(
                    session.fault_cause().unwrap_or_else(|| {
                        match purpose {
                            PositionReadFor::OriginChange => {
                                "Controller is not available for an origin change"
                            }
                            PositionReadFor::StartAdmission => {
                                return Cause::communication(
                                    "Controller connection lost".into(),
                                    super::CommunicationIssue::LinkLost,
                                )
                            }
                        }
                        .into()
                    }),
                ));
            }
            if session.response_boundary() && session.console_evidence().len() > baseline {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        if session.latest_coordinates().is_some() {
            return Ok(session);
        }
    }
    Err(PositionReadFailure::Refused(
        match purpose {
            PositionReadFor::OriginChange => {
                "Controller did not provide a coherent position; origin operation unavailable"
            }
            PositionReadFor::StartAdmission => {
                "Controller did not provide coherent WPos/MPos/WCO coordinates"
            }
        }
        .into(),
    ))
}

fn perform_origin_operation<T: MachineTransport>(
    action: OriginAction,
    admission: &OriginAdmission,
    transport: &mut T,
    environment: OriginEnvironment<'_>,
) -> Result<(GrblSession, ControllerObservation), OriginFailure> {
    origin_interruption(&environment, false)?;
    let powered = drive_powered_observation(
        PoweredObservationSession::recheck(environment.observation),
        transport,
        environment.commands,
        environment.connection_epoch,
        environment.clock,
        environment.controls,
        PoweredObservationPurpose::Execution,
    )
    .map_err(|failure| OriginFailure {
        uncertain: !matches!(failure, ObservationFailure::Cancelled(_))
            || environment.controls.communication.disconnect_request()
                != communication::DisconnectRequest::Confirmed,
        message: failure.into(),
    })?;
    let blockers = powered.blockers(environment.profile, environment.connection_epoch);
    if !blockers.is_empty() {
        return Err(OriginFailure {
            message: blockers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
                .into(),
            uncertain: false,
        });
    }
    let mut session =
        fresh_coordinate_session(transport, &environment, PositionReadFor::OriginChange)?;
    let before = session.latest_coordinates().ok_or_else(|| OriginFailure {
        message: "No coherent work-coordinate basis".into(),
        uncertain: false,
    })?;
    if !admission.current(
        environment.profile,
        environment.connection_epoch,
        before,
        environment.clock.elapsed().as_millis() as u64,
        false,
    ) {
        return Err(OriginFailure {
            message: "Machine position or work offset changed; review the origin operation again"
                .into(),
            uncertain: false,
        });
    }
    origin_interruption(&environment, false)?;
    let snapshot = action
        .snapshot(before.work_mm)
        .map_err(|message| OriginFailure {
            message: message.into(),
            uncertain: false,
        })?;
    session
        .start_coordinate_operation(
            snapshot,
            environment.clock.elapsed().as_millis() as u64,
            &environment.controls.cancel_start,
        )
        .map_err(|message| OriginFailure {
            message: message.into(),
            uncertain: false,
        })?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        origin_interruption(&environment, true)?;
        if Instant::now() >= deadline {
            return Err(OriginFailure { message: "Origin acknowledgement or coordinate verification timed out; reconnect and inspect the controller".into(), uncertain: true });
        }
        session
            .poll_transport(transport, environment.clock.elapsed().as_millis() as u64)
            .map_err(|message| OriginFailure {
                message,
                uncertain: true,
            })?;
        if matches!(
            session.state(),
            SessionState::Alarm
                | SessionState::Error
                | SessionState::Uncertain
                | SessionState::Disconnected
        ) {
            return Err(OriginFailure {
                message: session
                    .fault_cause()
                    .unwrap_or_else(|| "Origin outcome is uncertain".into()),
                uncertain: true,
            });
        }
        if session.state() == SessionState::Complete {
            let verified = drive_powered_observation(
                PoweredObservationSession::recheck(environment.observation),
                transport,
                environment.commands,
                environment.connection_epoch,
                environment.clock,
                environment.controls,
                PoweredObservationPurpose::Execution,
            )
            .map_err(|failure| OriginFailure {
                message: failure.into(),
                uncertain: true,
            })?;
            let blockers = verified.blockers(environment.profile, environment.connection_epoch);
            if !blockers.is_empty() {
                return Err(OriginFailure {
                    message: blockers
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                        .into(),
                    uncertain: true,
                });
            }
            let verified_environment = OriginEnvironment {
                observation: &verified.controller,
                ..environment
            };
            let mut verified_session = fresh_coordinate_session(
                transport,
                &verified_environment,
                PositionReadFor::OriginChange,
            )
            .map_err(|failure| {
                let mut failure = OriginFailure::from(failure);
                failure.uncertain = true;
                failure
            })?;
            let after = verified_session.latest_coordinates().ok_or_else(|| OriginFailure {
                message: "Origin acknowledged without a fresh coordinate basis; reconnect and inspect the controller".into(),
                uncertain: true,
            })?;
            if !action.verifies(before, after) {
                return Err(OriginFailure { message: "Controller did not prove the expected origin update with unchanged machine position".into(), uncertain: true });
            }
            verified_session
                .mark_typed_operation_complete()
                .map_err(|message| OriginFailure {
                    message: message.into(),
                    uncertain: true,
                })?;
            return Ok((verified_session, verified.controller));
        }
        thread::sleep(Duration::from_millis(3));
    }
}

#[cfg(test)]
fn reset_fault_once<T: MachineTransport>(
    session: &mut GrblSession,
    transport: &mut T,
) -> FaultReset {
    reset_fault_with_monitor(session, transport, None)
}

fn reset_fault_with_monitor<T: MachineTransport>(
    session: &mut GrblSession,
    transport: &mut T,
    communication: Option<&communication::Watch>,
) -> FaultReset {
    if !session.take_fault_reset_required() {
        return FaultReset::NotRequired;
    }
    let _permit = communication.map(|watch| watch.permit_abort(communication::AbortKind::Reset));
    let deadline = Instant::now() + Duration::from_millis(100);
    let outcome = loop {
        match transport.write(&[0x18]) {
            Ok(1) => break Ok(()),
            Ok(0) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            Ok(0) => break Err("transport accepted no reset byte before the deadline".into()),
            Ok(_) => break Err("transport returned an invalid reset write count".into()),
            Err(error) => break Err(error),
        }
    };
    let reset = if outcome.is_ok() {
        FaultReset::Transmitted
    } else {
        FaultReset::Failed
    };
    session.note_fault_reset_result(outcome);
    reset
}
fn is_read_only_observation_snapshot(snapshot: &ExecutionSnapshot) -> bool {
    snapshot.program.is_observation_query()
}

fn is_home_command_snapshot(snapshot: &ExecutionSnapshot) -> bool {
    snapshot.program.contains_home_command()
}

fn publish_pending_interruption(
    events: &status_events::Sender,
    session: &GrblSession,
    plan_id: &Option<String>,
    observation: &ControllerObservation,
    evidence: Option<&super::Interruption>,
    communication: &communication::Watch,
) {
    if let Some(evidence) = evidence {
        if evidence.communication_issue != Some(super::CommunicationIssue::DriverStalled) {
            communication.retain_cause(&evidence.cause);
        }
        let cause = session.fault_cause().unwrap_or_else(|| Cause {
            text: evidence.cause.clone(),
            code: evidence.code,
            communication_issue: evidence.communication_issue,
        });
        let mut pending = status(session, plan_id.clone(), &cause, Some(observation.clone()));
        pending.interruption = Some(evidence.clone());
        let _ = events.send(pending);
    }
}

fn finish_interruption(evidence: &mut Option<super::Interruption>, result: &FaultReset) {
    if let Some(evidence) = evidence
        .as_mut()
        .filter(|e| e.stop == super::StopAttempt::Pending)
    {
        evidence.stop = match result {
            FaultReset::NotRequired => super::StopAttempt::NotRequired,
            FaultReset::Transmitted => super::StopAttempt::Transmitted,
            FaultReset::Failed => super::StopAttempt::Unconfirmed,
        };
    }
}

fn status(
    session: &GrblSession,
    plan_id: Option<String>,
    message: &(impl StatusText + ?Sized),
    observation: Option<ControllerObservation>,
) -> RuntimeStatus {
    let position = session.latest_work_position();
    RuntimeStatus {
        state: runtime_state(session.state()),
        progress: session.progress(),
        message: message.text().into(),
        plan_id,
        work_position_mm: position.map(|value| value.0),
        position_observed_ms: position.map(|value| value.1),
        coordinates: session.latest_coordinates(),
        origin_request: None,
        jog_request: None,
        console_records: session.console_evidence(),
        observation,
        readiness_blockers: vec![],
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: message.code(),
        communication_issue: message.communication_issue(),
    }
}

fn send_terminal_error(
    events: &status_events::Sender,
    message: String,
    plan_id: Option<String>,
    observation: Option<ControllerObservation>,
) {
    let _ = events.send(RuntimeStatus {
        state: RuntimeState::Error,
        progress: empty_progress(),
        message,
        plan_id,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation,
        readiness_blockers: vec![],
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct CaptureProbe {
        inner: VirtualController,
        corrupt: bool,
        writes: Arc<Mutex<Vec<u8>>>,
    }
    impl MachineTransport for CaptureProbe {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(&bytes[..bytes.len().min(1)])?;
            self.writes
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            if self.corrupt {
                for record in &mut self.inner.reads {
                    if record.starts_with(b"[G54:") {
                        *record = b"[G54:nan,nan,0.000]\r\n".to_vec();
                    }
                }
            }
            Ok(count)
        }
        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            self.inner.read(&mut buffer[..1])
        }
    }
    fn session_with_one_written_line() -> GrblSession {
        let mut session = GrblSession::new(profile(), 5000).unwrap();
        session
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap(),
                0,
            )
            .unwrap();
        let write = session.next_write().unwrap().unwrap();
        session
            .advance_write(write.kind, write.bytes.len(), 1)
            .unwrap();
        session
    }

    #[test]
    fn published_status_takes_code_and_text_from_the_same_cause() {
        use crate::machine::{ControllerCode, Interruption};
        for (record, text) in [
            ("error:20", "Controller rejected command: error:20"),
            ("ALARM:1", "ALARM:1"),
        ] {
            let mut session = session_with_one_written_line();
            session
                .receive(format!("{record}\r\n").as_bytes(), 2)
                .unwrap();
            let cause = session.fault_cause().unwrap();
            assert_eq!(cause.text, text);
            assert_eq!(cause.code, ControllerCode::from_record(record));
            assert!(cause.code.is_some());
            let published = status(&session, None, &cause, None);
            assert_eq!(published.message, text);
            assert_eq!(published.controller_code, cause.code);
            // The same sentence as plain text never gains a code.
            assert_eq!(status(&session, None, text, None).controller_code, None);
            // The reset note extends the same cause; its code is unchanged.
            session.note_fault_reset_result(Err("driver text error:99".into()));
            let noted = session.fault_cause().unwrap();
            assert_eq!(
                noted.text,
                format!("{text}; Fault reset could not be transmitted: driver text error:99")
            );
            assert_eq!(noted.code, cause.code);
            // Interruption evidence keeps the code of its own cause. A message
            // written by the handle, such as the watchdog text, carries none.
            let evidence = Interruption::new(&cause);
            assert_eq!((evidence.cause.as_str(), evidence.code), (text, cause.code));
            let mut current = status(&session, None, &noted, None);
            current.interruption = Some(evidence);
            current.note("Machine communication call stalled: write exceeded 3000 ms");
            assert_eq!(current.controller_code, None);
            assert_eq!(current.interruption.unwrap().code, cause.code);
        }
    }

    #[test]
    fn only_a_whole_code_record_gives_the_fault_a_code_and_a_later_fault_replaces_it() {
        let mut session = session_with_one_written_line();
        session
            .receive(
                b"error:20; Fault reset byte transmitted; physical stop remains unverified\r\n",
                2,
            )
            .unwrap();
        let cause = session.fault_cause().unwrap();
        assert_eq!(
            cause.text,
            "Controller rejected command: error:20; Fault reset byte transmitted; physical stop remains unverified"
        );
        assert_eq!(cause.code, None);
        assert_eq!(session.state(), SessionState::Stopping);

        let mut session = session_with_one_written_line();
        session.receive(b"error:20\r\n", 2).unwrap();
        assert!(session.fault_cause().unwrap().code.is_some());
        assert!(session.receive(b"unexpected\r\n", 3).is_err());
        let replaced = session.fault_cause().unwrap();
        assert_eq!(replaced.text, "Unknown GRBL response: unexpected");
        assert_eq!(replaced.code, None);
    }

    #[test]
    fn connection_capture_retains_rejected_offset_and_never_adds_transport_writes() {
        for corrupt in [false, true] {
            let mut baseline = None;
            for enabled in [false, true] {
                let capture = super::super::ConnectionCapture::new();
                let writes = Arc::new(Mutex::new(Vec::new()));
                let probe = CaptureProbe {
                    inner: VirtualController::new(),
                    corrupt,
                    writes: writes.clone(),
                };
                let mut runtime = RuntimeHandle::connect_factory_with_capture(
                    profile(),
                    move || Ok(probe),
                    enabled.then(|| capture.clone()),
                    None,
                )
                .unwrap();
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    let state = runtime.poll().state;
                    if matches!(state, RuntimeState::Ready | RuntimeState::Diagnostics) {
                        break;
                    }
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
                let snapshot = capture.snapshot().unwrap();
                let captured = serde_json::to_string(&snapshot).unwrap();
                if corrupt {
                    assert!(runtime
                        .status()
                        .message
                        .contains("G54 axis X must be finite"));
                    assert_eq!(runtime.status().state, RuntimeState::Diagnostics);
                } else {
                    assert_eq!(runtime.status().state, RuntimeState::Ready);
                }
                let tx = writes.lock().unwrap().clone();
                if let Some(before) = &baseline {
                    assert_eq!(&tx, before);
                } else {
                    baseline = Some(tx.clone());
                }
                assert!(!tx.contains(&0x18));
                assert_eq!(
                    tx,
                    if corrupt {
                        b"$I\n$$\n$G\n$#\n".to_vec()
                    } else {
                        b"$I\n$$\n$G\n$#\n?".to_vec()
                    }
                );
                if enabled {
                    let rx = snapshot
                        .records
                        .iter()
                        .filter(|r| r.direction == "rx")
                        .map(|r| r.text.as_str())
                        .collect::<String>();
                    if corrupt {
                        assert!(rx.contains("[G54:nan,nan,0.000]"));
                    }
                    assert_ne!(snapshot.outcome, "observing");
                    if !corrupt {
                        runtime.tx.try_send(Command::RefreshStatus).unwrap();
                    }
                    thread::sleep(Duration::from_millis(20));
                    assert_eq!(
                        serde_json::to_string(&capture.snapshot().unwrap()).unwrap(),
                        captured
                    );
                } else {
                    assert!(snapshot.records.is_empty());
                }
                let _ = runtime.disconnect();
            }
        }
    }
    #[test]
    fn malformed_initial_offsets_preserve_passive_diagnostics_without_any_more_writes() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let probe = CaptureProbe {
            inner: VirtualController::new(),
            corrupt: true,
            writes: writes.clone(),
        };
        let mut runtime = RuntimeHandle::connect(profile(), probe).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !matches!(runtime.poll().state, RuntimeState::Diagnostics) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(10));
        assert!(
            runtime.connection_alive(),
            "offset diagnostics must retain its read-only transport"
        );
        assert!(runtime
            .fresh_work_position(Duration::from_secs(2))
            .is_none());
        assert!(runtime.origin_admission(&profile()).is_err());
        assert!(runtime.query("?").is_err());
        let baseline = writes.lock().unwrap().clone();
        runtime.tx.try_send(Command::RefreshStatus).unwrap();
        runtime.tx.try_send(Command::Hold).unwrap();
        runtime.tx.try_send(Command::Stop).unwrap();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(*writes.lock().unwrap(), baseline);
        runtime.disconnect().unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while runtime.connection_alive() {
            runtime.poll();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(*writes.lock().unwrap(), baseline);
    }

    #[test]
    fn connection_capture_finishes_when_factory_open_fails() {
        let capture = super::super::ConnectionCapture::new();
        let mut runtime = RuntimeHandle::connect_factory_with_capture::<VirtualController, _>(
            profile(),
            || Err("synthetic open failure".into()),
            Some(capture.clone()),
            None,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while runtime.poll().state != RuntimeState::Error {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(capture.snapshot().unwrap().outcome, "open_failed");
        assert!(capture.snapshot().unwrap().records.is_empty());
    }

    #[test]
    fn observation_clock_includes_transport_factory_delay() {
        let profile = profile();
        let mut runtime = RuntimeHandle::connect_factory(profile.clone(), || {
            thread::sleep(Duration::from_millis(50));
            Ok(VirtualController::new())
        })
        .unwrap();
        let admission = wait_origin_ready(&mut runtime, &profile);
        assert!(
            admission.coordinates.observed_ms >= 50,
            "worker observation discarded factory time: {:?}",
            admission.coordinates
        );
        assert!(runtime.clock.elapsed().as_millis() as u64 >= admission.coordinates.observed_ms);
        assert!(runtime.origin_review_current(&admission));
        assert!(runtime
            .fresh_work_position(Duration::from_secs(2))
            .is_some());
        assert_eq!(runtime.status().progress.total_lines, 0);
        runtime.disconnect().unwrap();
    }

    #[test]
    fn future_position_timestamp_is_unavailable_instead_of_zero_age() {
        let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
        runtime.status.work_position_mm = Some([12., 34.]);
        runtime.status.position_observed_ms =
            Some(runtime.clock.elapsed().as_millis() as u64 + 10_000);
        assert_eq!(runtime.fresh_work_position(Duration::from_secs(2)), None);
        runtime.disconnect().unwrap();
    }

    struct OwnerDropProbe {
        inner: Box<dyn MachineTransport + Send>,
        dropped: Arc<AtomicBool>,
        written: Arc<Mutex<Vec<u8>>>,
        stall_observation: bool,
        stall_program: bool,
    }
    impl Drop for OwnerDropProbe {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }
    impl MachineTransport for OwnerDropProbe {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(bytes)?;
            self.written
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            Ok(count)
        }
        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            if self.stall_observation
                || (self.stall_program
                    && self
                        .written
                        .lock()
                        .unwrap()
                        .windows(2)
                        .any(|bytes| bytes == b"G1"))
            {
                return Ok(TransportPoll::NoData);
            }
            self.inner.read(bytes)
        }
    }

    #[test]
    fn dropped_runtime_owner_releases_transport_in_every_worker_phase() {
        for phase in 0..5 {
            let dropped = Arc::new(AtomicBool::new(false));
            let written = Arc::new(Mutex::new(Vec::new()));
            let inner: Box<dyn MachineTransport + Send> = if phase >= 3 {
                let mut controller = HomeVirtual::new(Arc::new(Mutex::new(Vec::new())));
                controller.hold_home_ack = true;
                Box::new(controller)
            } else {
                Box::new(VirtualController::new())
            };
            let transport = OwnerDropProbe {
                inner,
                dropped: dropped.clone(),
                written: written.clone(),
                stall_observation: phase == 0,
                stall_program: phase == 2,
            };
            let mut runtime = RuntimeHandle::connect(
                if phase >= 3 {
                    homing_profile()
                } else {
                    profile()
                },
                transport,
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            if phase == 0 {
                while runtime.poll().state != RuntimeState::Observing {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
            } else {
                let expected = if phase >= 3 {
                    RuntimeState::NeedsHome
                } else {
                    RuntimeState::Ready
                };
                while runtime.poll().state != expected {
                    assert!(
                        Instant::now() < deadline,
                        "phase {phase}: {:?}",
                        runtime.status()
                    );
                    thread::sleep(Duration::from_millis(1));
                }
                if phase == 2 {
                    runtime
                        .start(
                            ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap(),
                        )
                        .unwrap();
                    while runtime.poll().state != RuntimeState::Running
                        || !written
                            .lock()
                            .unwrap()
                            .windows(2)
                            .any(|bytes| bytes == b"G1")
                    {
                        assert!(Instant::now() < deadline);
                        thread::sleep(Duration::from_millis(1));
                    }
                } else if phase == 4 {
                    runtime
                        .home(runtime.status().home_admission.clone().unwrap())
                        .unwrap();
                    while runtime.poll().state != RuntimeState::Homing {
                        assert!(Instant::now() < deadline);
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            let started = Instant::now();
            drop(runtime);
            while !dropped.load(Ordering::Acquire) {
                assert!(
                    started.elapsed() < Duration::from_secs(1),
                    "phase {phase}: transport retained after owner Drop"
                );
                thread::sleep(Duration::from_millis(1));
            }
            eprintln!(
                "owner teardown phase {phase}: {:.3} ms",
                started.elapsed().as_secs_f64() * 1000.
            );
            let closed_bytes = written.lock().unwrap().clone();
            thread::sleep(Duration::from_millis(10));
            assert_eq!(
                *written.lock().unwrap(),
                closed_bytes,
                "phase {phase}: writes continued after resource release"
            );
            if phase == 4 {
                assert_eq!(
                    closed_bytes.iter().filter(|byte| **byte == 0x18).count(),
                    1,
                    "closing an active Home must reset once before releasing transport"
                );
            }
            if phase == 0 || phase == 3 {
                assert!(!closed_bytes.windows(3).any(|bytes| bytes == b"$H\n"));
                assert!(!closed_bytes.windows(2).any(|bytes| bytes == b"G1"));
            }
        }
    }

    struct Virtual {
        reads: VecDeque<Vec<u8>>,
        written: Vec<u8>,
        line: Vec<u8>,
        partial: usize,
    }
    impl MachineTransport for Virtual {
        fn write(&mut self, b: &[u8]) -> Result<usize, String> {
            let n = b.len().min(self.partial.max(1));
            self.written.extend_from_slice(&b[..n]);
            for byte in &b[..n] {
                if *byte == b'?' {
                    self.reads
                        .push_back(b"<Idle|MPos:0,0,0|FS:0,0>\r\n".to_vec());
                } else if *byte == b'\n' {
                    match self.line.as_slice() {
                        b"$I" => self
                            .reads
                            .push_back(b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n".to_vec()),
                        b"$$" => self.reads.push_back(
                            b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1\r\n".to_vec(),
                        ),
                        b"$G" => self
                            .reads
                            .push_back(b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n".to_vec()),
                        b"$#" => self
                            .reads
                            .push_back(b"[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\n".to_vec()),
                        _ => {}
                    }
                    self.line.clear();
                    self.reads.push_back(b"ok\r\n".to_vec());
                } else {
                    self.line.push(*byte);
                }
            }
            Ok(n)
        }
        fn read(&mut self, b: &mut [u8]) -> Result<TransportPoll, String> {
            let Some(mut v) = self.reads.pop_front() else {
                return Ok(TransportPoll::NoData);
            };
            let n = v.len().min(b.len()).min(7);
            b[..n].copy_from_slice(&v[..n]);
            if n < v.len() {
                v.drain(..n);
                self.reads.push_front(v);
            }
            Ok(TransportPoll::Read(n))
        }
    }

    struct ScenarioVirtual {
        reads: VecDeque<Vec<u8>>,
        line: Vec<u8>,
        transcript: Arc<Mutex<Vec<u8>>>,
        s_max_by_observation: Vec<u32>,
        observation: usize,
        stall_observation: Option<usize>,
        hold_program_ack: bool,
        status_queries: usize,
        poison_status_query: Option<usize>,
        work_position: [f64; 2],
        hold_powered_ack: bool,
        powered_write_stalled: bool,
        fail_ordinary_after_m4: bool,
        fail_partial_m4: bool,
        fail_reset: bool,
        m4_seen: bool,
        final_position_mode: u8,
        shutdown_s0: usize,
        parameter_g54_x: f64,
        mpos_only: bool,
    }

    struct HomeVirtual {
        reads: VecDeque<Vec<u8>>,
        line: Vec<u8>,
        transcript: Arc<Mutex<Vec<u8>>>,
        alarm: bool,
        homing_enabled: bool,
        hold_home_ack: bool,
    }

    impl HomeVirtual {
        fn new(transcript: Arc<Mutex<Vec<u8>>>) -> Self {
            Self {
                reads: VecDeque::from([b"Grbl 1.1h ['$' for help]\r\n".to_vec()]),
                line: vec![],
                transcript,
                alarm: true,
                homing_enabled: true,
                hold_home_ack: false,
            }
        }
    }

    impl MachineTransport for HomeVirtual {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = bytes.len().min(1);
            self.transcript
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            for &byte in &bytes[..count] {
                match byte {
                    0x18 => {}
                    b'?' => self.reads.push_back(
                        if self.alarm {
                            b"<Alarm|MPos:0,0,0>\r\n".as_slice()
                        } else {
                            b"<Idle|MPos:0,0,0>\r\n".as_slice()
                        }
                        .to_vec(),
                    ),
                    b'\n' => {
                        let command = String::from_utf8(std::mem::take(&mut self.line)).unwrap();
                        match command.as_str() {
                            "$I" => self
                                .reads
                                .push_back(b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n".to_vec()),
                            "$$" => self.reads.push_back(
                                format!(
                                    "$13=0\r\n$22={}\r\n$30=1000\r\n$31=0\r\n$32=1\r\n",
                                    u8::from(self.homing_enabled)
                                )
                                .into_bytes(),
                            ),
                            "$G" => self.reads.push_back(
                                b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n".to_vec(),
                            ),
                            "$#" => self
                                .reads
                                .push_back(b"[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\n".to_vec()),
                            "$H" => {
                                self.alarm = false;
                                if self.hold_home_ack {
                                    continue;
                                }
                            }
                            _ => {}
                        }
                        self.reads.push_back(b"ok\r\n".to_vec());
                    }
                    other => self.line.push(other),
                }
            }
            Ok(count)
        }

        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            let Some(mut record) = self.reads.pop_front() else {
                return Ok(TransportPoll::NoData);
            };
            let count = record.len().min(bytes.len()).min(4);
            bytes[..count].copy_from_slice(&record[..count]);
            if count < record.len() {
                record.drain(..count);
                self.reads.push_front(record);
            }
            Ok(TransportPoll::Read(count))
        }
    }

    impl ScenarioVirtual {
        fn new(s_max_by_observation: Vec<u32>, transcript: Arc<Mutex<Vec<u8>>>) -> Self {
            Self {
                reads: VecDeque::from([b"Grbl 1.1h ['$' for help]\r\n".to_vec()]),
                line: vec![],
                transcript,
                s_max_by_observation,
                observation: 0,
                stall_observation: None,
                hold_program_ack: false,
                status_queries: 0,
                poison_status_query: None,
                work_position: [0.0, 0.0],
                hold_powered_ack: false,
                powered_write_stalled: false,
                fail_ordinary_after_m4: false,
                fail_partial_m4: false,
                fail_reset: false,
                m4_seen: false,
                final_position_mode: 0,
                shutdown_s0: 0,
                parameter_g54_x: 0.0,
                mpos_only: false,
            }
        }

        fn stall_observation(mut self, observation: usize) -> Self {
            self.stall_observation = Some(observation);
            self
        }

        fn hold_program_ack(mut self) -> Self {
            self.hold_program_ack = true;
            self
        }

        fn poison_status_query(mut self, query: usize) -> Self {
            self.poison_status_query = Some(query);
            self
        }

        fn hold_powered_ack(mut self) -> Self {
            self.hold_powered_ack = true;
            self
        }

        fn fail_ordinary_after_m4(mut self) -> Self {
            self.fail_ordinary_after_m4 = true;
            self
        }

        fn fail_partial_m4(mut self) -> Self {
            self.fail_partial_m4 = true;
            self
        }

        fn fail_reset(mut self) -> Self {
            self.fail_reset = true;
            self
        }

        fn wrong_final_position(mut self) -> Self {
            self.final_position_mode = 1;
            self
        }

        fn missing_final_position(mut self) -> Self {
            self.final_position_mode = 2;
            self
        }

        fn mpos_only_with_g54_x(mut self, offset_mm: f64) -> Self {
            self.parameter_g54_x = offset_mm;
            self.mpos_only = true;
            self
        }
    }

    impl MachineTransport for ScenarioVirtual {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            if self.fail_reset && bytes.first() == Some(&0x18) {
                self.transcript.lock().unwrap().push(0x18);
                return Err("synthetic reset write failure".into());
            }
            if self.fail_ordinary_after_m4
                && self.m4_seen
                && !bytes
                    .first()
                    .is_some_and(|byte| matches!(*byte, b'?' | b'!' | b'~' | 0x18))
            {
                return Err("synthetic powered write failure".into());
            }
            if self.fail_partial_m4 && self.line == b"M4" && bytes.first() != Some(&0x18) {
                return Err("synthetic partial M4 write failure".into());
            }
            if self.powered_write_stalled
                && !bytes
                    .first()
                    .is_some_and(|byte| matches!(*byte, b'?' | b'!' | b'~' | 0x18))
            {
                return Ok(0);
            }
            let count = bytes.len().min(2);
            self.transcript
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            for &byte in &bytes[..count] {
                match byte {
                    b'!' => self
                        .reads
                        .push_back(b"<Hold:0|WPos:10,10,0|FS:0,0>\r\n".to_vec()),
                    b'~' => self
                        .reads
                        .push_back(b"<Run|WPos:10,10,0|FS:0,0>\r\n".to_vec()),
                    0x18 => self
                        .reads
                        .push_back(b"Grbl 1.1h ['$' for help]\r\n".to_vec()),
                    b'?' => {
                        self.status_queries += 1;
                        if self.poison_status_query == Some(self.status_queries) {
                            self.reads
                                .push_back(b"<Idle|WPos:0,0,0|FS:0,0>\r\nALA".to_vec());
                            self.reads.push_back(b"RM:1\r\n".to_vec());
                        } else {
                            let final_status = self.m4_seen && self.shutdown_s0 >= 2;
                            let record = if self.mpos_only {
                                "<Idle|MPos:0.000,0.000,0|FS:0,0>\r\n".to_owned()
                            } else if final_status && self.final_position_mode == 2 {
                                "<Idle|FS:0,0>\r\n".to_owned()
                            } else {
                                let position = if final_status && self.final_position_mode == 1 {
                                    [99.0, 99.0]
                                } else {
                                    self.work_position
                                };
                                format!(
                                    "<Idle|WPos:{:.3},{:.3},0|WCO:0.000,0.000,0|FS:0,0>\r\n",
                                    position[0], position[1]
                                )
                            };
                            self.reads.push_back(record.into_bytes());
                        }
                    }
                    b'\n' => {
                        let command = String::from_utf8(self.line.clone()).unwrap();
                        self.line.clear();
                        let mut acknowledge = true;
                        match command.as_str() {
                            "$I" => {
                                self.observation += 1;
                                if self.stall_observation == Some(self.observation) {
                                    acknowledge = false;
                                } else {
                                    self.reads.push_back(
                                        b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\n".to_vec(),
                                    );
                                }
                            }
                            "$$" => {
                                let index = self.observation.saturating_sub(1);
                                let s_max = self
                                    .s_max_by_observation
                                    .get(index)
                                    .copied()
                                    .unwrap_or(1_000);
                                self.reads.push_back(
                                    format!("$13=0\r\n$22=1\r\n$30={s_max}\r\n$31=0\r\n$32=1\r\n")
                                        .into_bytes(),
                                );
                            }
                            "$G" => self.reads.push_back(
                                b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\n".to_vec(),
                            ),
                            "$#" => self.reads.push_back(
                                format!(
                                    "[G54:{:.3},0.000,0.000]\r\n[G92:0.000,0.000,0.000]\r\n[TLO:0.000]\r\n",
                                    self.parameter_g54_x
                                )
                                .into_bytes(),
                            ),
                            "$N" => self.reads.push_back(b"$N0=\r\n$N1=\r\n".to_vec()),
                            _ => {
                                acknowledge = !self.hold_program_ack
                                    && (!self.hold_powered_ack || command != "M4 S0");
                                if self.hold_powered_ack && command == "M4 S0" {
                                    self.powered_write_stalled = true;
                                }
                            }
                        }
                        if command == "M4 S0" {
                            self.m4_seen = true;
                        } else if self.m4_seen && command == "S0" {
                            self.shutdown_s0 += 1;
                        }
                        if command.split_whitespace().next() == Some("G1") {
                            for word in command.split_whitespace() {
                                if let Some(value) = word
                                    .strip_prefix('X')
                                    .and_then(|value| value.parse::<f64>().ok())
                                {
                                    self.work_position[0] = value;
                                }
                                if let Some(value) = word
                                    .strip_prefix('Y')
                                    .and_then(|value| value.parse::<f64>().ok())
                                {
                                    self.work_position[1] = value;
                                }
                            }
                        }
                        if acknowledge {
                            self.reads.push_back(b"ok\r\n".to_vec());
                        }
                    }
                    other => self.line.push(other),
                }
            }
            Ok(count)
        }

        fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
            let Some(mut record) = self.reads.pop_front() else {
                return Ok(TransportPoll::NoData);
            };
            let count = record.len().min(bytes.len()).min(3);
            bytes[..count].copy_from_slice(&record[..count]);
            if count < record.len() {
                record.drain(..count);
                self.reads.push_front(record);
            }
            Ok(TransportPoll::Read(count))
        }
    }

    fn wait_terminal(runtime: &mut RuntimeHandle) -> RuntimeStatus {
        for _ in 0..600 {
            let status = runtime.poll().clone();
            if matches!(
                status.state,
                RuntimeState::Ready | RuntimeState::Error | RuntimeState::NotReady
            ) {
                return status;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("virtual controller did not reach a terminal observation state")
    }
    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual".into(),
            serial_port: "virtual".into(),
            baud: 115200,
            workspace_mm: [400., 400.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: super::super::CoordinateMode::DeclaredBounds,
            origin: super::super::OriginCorner::LowerLeft,
            homing: super::super::HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn wait_coordinates(runtime: &mut RuntimeHandle) -> CoordinateObservation {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let status = runtime.poll().clone();
            if let Some(coordinates) = status.coordinates.filter(|value| value.idle) {
                return coordinates;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn captured_start_reobserves_matching_idle_coordinates_before_program_bytes() {
        let profile = profile();
        let mut runtime = RuntimeHandle::connect_virtual(profile.clone()).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let coordinates = wait_coordinates(&mut runtime);
        let epoch = runtime
            .status()
            .observation
            .as_ref()
            .unwrap()
            .connection_epoch;
        let admission = CapturedStartAdmission::capture(&profile, &coordinates, epoch).unwrap();
        runtime
            .start_captured(
                ExecutionSnapshot::from_bytes(Arc::new(b"G21 G17 G90 G94 G54\nM5 S0\n".to_vec()))
                    .unwrap(),
                admission,
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Complete {
                return;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            assert!(!matches!(
                status.state,
                RuntimeState::Error
                    | RuntimeState::Uncertain
                    | RuntimeState::Alarm
                    | RuntimeState::Disconnected
            ));
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_origin_ready(runtime: &mut RuntimeHandle, profile: &MachineProfile) -> OriginAdmission {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            runtime.poll();
            if let Ok(admission) = runtime.origin_admission(profile) {
                return admission;
            }
            assert!(Instant::now() < deadline, "{}", runtime.status().message);
            thread::sleep(Duration::from_millis(2));
        }
    }

    struct OriginProbe {
        inner: VirtualController,
        written: Arc<Mutex<Vec<u8>>>,
        corrupt_after_origin: bool,
        pending: Vec<u8>,
    }
    impl MachineTransport for OriginProbe {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(bytes)?;
            self.written
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            for byte in &bytes[..count] {
                if *byte == b'\n' {
                    if self.corrupt_after_origin && self.pending.starts_with(b"G10 ") {
                        self.inner.work_position = [99., 99.];
                    }
                    self.pending.clear();
                } else if *byte >= b' ' {
                    self.pending.push(*byte);
                }
            }
            Ok(count)
        }
        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            self.inner.read(buffer)
        }
    }

    fn wait_origin_terminal(runtime: &mut RuntimeHandle) -> RuntimeStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = runtime.poll().clone();
            if matches!(
                status.state,
                RuntimeState::Complete | RuntimeState::Uncertain | RuntimeState::Error
            ) {
                return status;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn pending_jog_ignores_old_ready_and_completion_events() {
        let (tx, _commands) = mpsc::sync_channel(8);
        let (events, rx) = status_events::channel();
        let session = GrblSession::new(profile(), 5000).unwrap();
        let mut current = status(&session, None, "Pending jog", None);
        current.state = RuntimeState::JogStarting;
        current.jog_request = Some(9);
        let mut runtime = RuntimeHandle {
            profile: profile(),
            tx,
            rx,
            status: current,
            communication_notice: None,
            pending_origin: None,
            pending_jog: Some(9),
            clock: Instant::now(),
            controls: WorkerControls::default(),
        };
        events
            .send(status(&session, None, "Old Ready", None))
            .unwrap();
        let mut stale = status(&session, None, "Old jog complete", None);
        stale.jog_request = Some(8);
        events.send(stale).unwrap();
        assert_eq!(runtime.poll().state, RuntimeState::JogStarting);
        let mut fresh = status(&session, None, "Jog cancelled", None);
        fresh.jog_request = Some(9);
        events.send(fresh).unwrap();
        assert_eq!(runtime.poll().state, RuntimeState::Ready);
        assert!(runtime.pending_jog.is_none());
    }

    #[test]
    fn typed_jog_cancel_returns_fresh_idle_without_hold_reset_or_replay() {
        let profile = profile();
        let written = Arc::new(Mutex::new(vec![]));
        let mut runtime = RuntimeHandle::connect(
            profile.clone(),
            OriginProbe {
                inner: VirtualController::new(),
                written: written.clone(),
                corrupt_after_origin: false,
                pending: vec![],
            },
        )
        .unwrap();
        wait_origin_ready(&mut runtime, &profile);
        let jog = super::super::build_absolute_jog(&profile, [0., 0.], [50., 60.], 1000.).unwrap();
        assert!(runtime.start(jog.clone()).is_err());
        let baseline = written.lock().unwrap().len();
        runtime.start_jog(&profile, jog).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while runtime.poll().state != RuntimeState::Jogging {
            assert!(Instant::now() < deadline, "{}", runtime.status().message);
            thread::sleep(Duration::from_millis(2));
        }
        runtime.cancel_jog().unwrap();
        runtime.cancel_jog().unwrap();
        loop {
            let state = runtime.poll().clone();
            if matches!(state.state, RuntimeState::Ready | RuntimeState::Complete) {
                let c = state.coordinates.unwrap();
                assert!(c.idle);
                assert!(c.work_mm[0] < 50. && c.work_mm[1] < 60.);
                assert_eq!(c.wco_mm, [0., 0.]);
                break;
            }
            assert!(Instant::now() < deadline, "{}", state.message);
            assert!(!matches!(
                state.state,
                RuntimeState::Error | RuntimeState::Uncertain
            ));
            thread::sleep(Duration::from_millis(2));
        }
        let wire = written.lock().unwrap()[baseline..].to_vec();
        assert_eq!(wire.iter().filter(|&&b| b == 0x85).count(), 1);
        for byte in [b'!', b'~', 0x18] {
            assert!(!wire.contains(&byte));
        }
        assert_eq!(wire.windows(3).filter(|w| *w == b"$J=").count(), 1);
        runtime.disconnect().unwrap();
    }

    #[test]
    fn origin_request_never_adopts_a_previous_jobs_queued_complete_event() {
        let (tx, _commands) = mpsc::sync_channel(8);
        let (events, rx) = status_events::channel();
        let session = GrblSession::new(profile(), 5000).unwrap();
        let mut old = status(&session, None, "Old execution complete", None);
        old.state = RuntimeState::Complete;
        let mut current = old.clone();
        current.state = RuntimeState::Observing;
        current.origin_request = Some(7);
        let mut runtime = RuntimeHandle {
            profile: profile(),
            tx,
            rx,
            status: current.clone(),
            communication_notice: None,
            pending_origin: Some(7),
            pending_jog: None,
            clock: Instant::now(),
            controls: WorkerControls::default(),
        };
        events.send(old.clone()).unwrap();
        events.send(current).unwrap();
        events.send(old.clone()).unwrap();
        assert_eq!(runtime.poll().state, RuntimeState::Observing);
        assert_eq!(runtime.pending_origin, Some(7));
        old.origin_request = Some(7);
        old.message = "Origin updated and verified".into();
        events.send(old).unwrap();
        assert_eq!(runtime.poll().state, RuntimeState::Complete);
        assert!(runtime.pending_origin.is_none());
    }

    #[test]
    fn typed_origin_set_and_clear_prove_unchanged_machine_position() {
        let profile = profile();
        let written = Arc::new(Mutex::new(vec![]));
        let mut runtime = RuntimeHandle::connect(
            profile.clone(),
            OriginProbe {
                inner: VirtualController::new(),
                written: written.clone(),
                corrupt_after_origin: false,
                pending: vec![],
            },
        )
        .unwrap();
        wait_origin_ready(&mut runtime, &profile);
        let jog = super::super::build_absolute_jog(&profile, [0., 0.], [20., 30.], 1000.).unwrap();
        runtime.start_jog(&profile, jog).unwrap();
        let status = wait_origin_terminal(&mut runtime);
        assert_eq!(status.state, RuntimeState::Complete, "{}", status.message);
        for (action, work, offset) in [
            (OriginAction::Set, [0., 0.], [20., 30.]),
            (OriginAction::Clear, [20., 30.], [0., 0.]),
        ] {
            let admission = wait_origin_ready(&mut runtime, &profile);
            let baseline = written.lock().unwrap().len();
            runtime.change_origin(action, admission).unwrap();
            let result = wait_origin_terminal(&mut runtime);
            assert_eq!(result.state, RuntimeState::Complete, "{}", result.message);
            let coordinates = result.coordinates.unwrap();
            assert!(coordinates.idle);
            assert_eq!(coordinates.machine_mm, [20., 30.]);
            assert_eq!(coordinates.work_mm, work);
            assert_eq!(coordinates.wco_mm, offset);
            let trace = written.lock().unwrap();
            let text = String::from_utf8_lossy(&trace[baseline..]);
            assert!(text.contains(if action == OriginAction::Set {
                "G10 L20 P1 X0 Y0"
            } else {
                "G10 L2 P1 X0 Y0"
            }));
            assert!(!text
                .lines()
                .any(|line| matches!(line.split_whitespace().next(), Some("G0" | "G1" | "$H"))));
        }
    }

    #[test]
    fn origin_wrong_post_write_coordinates_are_uncertain_without_replay() {
        let profile = profile();
        let written = Arc::new(Mutex::new(vec![]));
        let mut runtime = RuntimeHandle::connect(
            profile.clone(),
            OriginProbe {
                inner: VirtualController::new(),
                written: written.clone(),
                corrupt_after_origin: true,
                pending: vec![],
            },
        )
        .unwrap();
        let admission = wait_origin_ready(&mut runtime, &profile);
        runtime.change_origin(OriginAction::Set, admission).unwrap();
        let result = wait_origin_terminal(&mut runtime);
        assert_eq!(result.state, RuntimeState::Uncertain, "{}", result.message);
        assert!(result.coordinates.is_none());
        assert!(result.work_position_mm.is_none());
        assert_eq!(
            String::from_utf8_lossy(&written.lock().unwrap())
                .matches("G10 L20 P1 X0 Y0")
                .count(),
            1
        );
    }

    #[test]
    fn origin_queue_boundary_rechecks_profile_epoch_position_and_basis_without_writes() {
        for change in 0..4 {
            let profile = profile();
            let written = Arc::new(Mutex::new(vec![]));
            let mut runtime = RuntimeHandle::connect(
                profile.clone(),
                OriginProbe {
                    inner: VirtualController::new(),
                    written: written.clone(),
                    corrupt_after_origin: false,
                    pending: vec![],
                },
            )
            .unwrap();
            let mut admission = wait_origin_ready(&mut runtime, &profile);
            match change {
                0 => admission.profile.workspace_mm[0] = 399.,
                1 => admission.connection_epoch += 1,
                2 => admission.coordinates.work_mm[0] = 1.,
                _ => admission.coordinates.wco_mm[0] = 1.,
            }
            // Bypass the host method deliberately to exercise actor-side admission.
            runtime
                .tx
                .try_send(Command::Origin(OriginAction::Clear, admission, 99))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                runtime.poll();
                if runtime
                    .status()
                    .message
                    .contains("review the origin operation again")
                {
                    break;
                }
                assert!(Instant::now() < deadline, "{}", runtime.status().message);
                thread::sleep(Duration::from_millis(2));
            }
            assert!(!String::from_utf8_lossy(&written.lock().unwrap()).contains("G10"));
            assert!(matches!(
                runtime.status().state,
                RuntimeState::Ready | RuntimeState::Complete
            ));
        }
    }

    #[test]
    fn generic_start_cannot_bypass_typed_coordinate_write_admission() {
        let profile = profile();
        let mut runtime = RuntimeHandle::connect_virtual(profile.clone()).unwrap();
        wait_origin_ready(&mut runtime, &profile);
        for line in [
            "G10 L20 P1 X0 Y0\n",
            "g010.0L2P1X0Y0\n",
            "N10G10L20P1X0Y0\n",
        ] {
            let snapshot =
                ExecutionSnapshot::from_bytes(Arc::new(line.as_bytes().to_vec())).unwrap();
            assert!(runtime
                .start(snapshot)
                .unwrap_err()
                .contains("dedicated reviewed origin"));
        }
        assert_eq!(runtime.status().progress.total_lines, 0);
    }

    fn frame_proposal() -> FrameProposal {
        let plan_id = "a".repeat(64);
        let bytes = Arc::new(b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X20.000 Y10.000 F1000.000 S0\nG1 X20.000 Y20.000 F1000.000 S0\nG1 X10.000 Y20.000 F1000.000 S0\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n".to_vec());
        FrameProposal {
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
        }
    }

    fn low_power_frame(controller: ControllerObservation) -> LowPowerFrame {
        let connection_epoch = controller.connection_epoch;
        let proof = PoweredControllerProof {
            controller,
            g92_offset_mm: [0.0; 3],
            startup_blocks: [String::new(), String::new()],
        };
        LowPowerFrame::admit(
            LowPowerFrameAdmission {
                proposal: &frame_proposal(),
                profile: &profile(),
                observation: &proof,
                connection_epoch,
                power_s: 10,
            },
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    fn homing_profile() -> MachineProfile {
        MachineProfile {
            homing: super::super::HomingAssumption::ControllerConfigured,
            ..profile()
        }
    }

    fn wait_ready_home(runtime: &mut RuntimeHandle) -> HomeAdmission {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Ready {
                if let Some(admission) = status.home_admission {
                    return admission;
                }
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn reviewed_ready_home_is_explicit_async_and_reobserves_coordinates() {
        let written = Arc::new(Mutex::new(vec![]));
        let mut controller = VirtualController::new();
        controller.work_position = [20., 30.];
        controller.work_offset = [5., 7.];
        let mut runtime = RuntimeHandle::connect(
            homing_profile(),
            OriginProbe {
                inner: controller,
                written: written.clone(),
                corrupt_after_origin: false,
                pending: vec![],
            },
        )
        .unwrap();
        let admission = wait_ready_home(&mut runtime);
        assert!(!written
            .lock()
            .unwrap()
            .windows(3)
            .any(|bytes| bytes == b"$H\n"));
        let mut wrong = admission.clone();
        wrong.connection_epoch += 1;
        assert!(runtime.home(wrong).is_err());
        runtime.home(admission).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut homing = false;
        loop {
            let state = runtime.poll().clone();
            homing |= state.state == RuntimeState::Homing;
            if homing && state.state == RuntimeState::Ready {
                if let Some(coordinates) = &state.coordinates {
                    assert_eq!(coordinates.machine_mm, [0., 0.]);
                    assert_eq!(coordinates.wco_mm, [5., 7.]);
                    assert_eq!(coordinates.work_mm, [-5., -7.]);
                    break;
                }
            }
            assert!(
                !matches!(state.state, RuntimeState::Error | RuntimeState::Uncertain),
                "{}",
                state.message
            );
            assert!(Instant::now() < deadline, "{}", state.message);
            thread::sleep(Duration::from_millis(2));
        }
        let bytes = written.lock().unwrap();
        assert_eq!(
            bytes.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
            1
        );
        assert!(!bytes.contains(&0x18));
    }

    #[test]
    fn ready_home_stop_is_one_reset_and_never_replays() {
        let written = Arc::new(Mutex::new(vec![]));
        let mut runtime = RuntimeHandle::connect(
            homing_profile(),
            OriginProbe {
                inner: VirtualController::new(),
                written: written.clone(),
                corrupt_after_origin: false,
                pending: vec![],
            },
        )
        .unwrap();
        let admission = wait_ready_home(&mut runtime);
        runtime.home(admission).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Homing {
                runtime.stop_home().unwrap();
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(2));
        }
        loop {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Uncertain {
                assert!(status.coordinates.is_none());
                assert!(status.home_admission.is_none());
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(2));
        }
        let bytes = written.lock().unwrap();
        assert_eq!(bytes.iter().filter(|byte| **byte == 0x18).count(), 1);
        assert_eq!(
            bytes.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
            1
        );
    }

    #[test]
    fn prior_program_home_refusal_survives_origin_session_replacement() {
        let profile = homing_profile();
        let mut runtime = RuntimeHandle::connect_virtual(profile.clone()).unwrap();
        wait_ready_home(&mut runtime);
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"M5\nS0\nG0 X1 Y1\n".to_vec())).unwrap())
            .unwrap();
        let status = wait_origin_terminal(&mut runtime);
        assert_eq!(status.state, RuntimeState::Complete);
        assert!(status.home_admission.is_none());
        let admission = runtime.origin_admission(&profile).unwrap();
        runtime.change_origin(OriginAction::Set, admission).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Complete
                && status
                    .coordinates
                    .as_ref()
                    .is_some_and(|value| value.work_mm == [0., 0.])
            {
                assert!(status.home_admission.is_none());
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn manual_profile_never_offers_ready_home() {
        let mut profile = homing_profile();
        profile.coordinate_mode = super::super::CoordinateMode::ManualPositioning;
        let mut runtime = RuntimeHandle::connect_virtual(profile).unwrap();
        wait_coordinates(&mut runtime);
        assert!(runtime.poll().home_admission.is_none());
    }

    #[test]
    fn startup_alarm_requires_explicit_reviewed_home_then_reobserves_ready() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime =
            RuntimeHandle::connect(homing_profile(), HomeVirtual::new(transcript.clone())).unwrap();
        for _ in 0..800 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::NeedsHome {
                let admission = status.home_admission.expect("typed Home admission");
                runtime.home(admission).unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..1200 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Ready {
                let written = transcript.lock().unwrap();
                assert_eq!(
                    written.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
                    1
                );
                assert_eq!(
                    written.windows(3).filter(|bytes| *bytes == b"$I\n").count(),
                    3
                );
                assert!(!written.windows(3).any(|bytes| bytes == b"$X\n"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("reviewed Home did not return to fully observed Ready");
    }

    #[test]
    fn homing_disabled_never_offers_home_or_writes_home_bytes() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut transport = HomeVirtual::new(transcript.clone());
        transport.homing_enabled = false;
        let mut runtime = RuntimeHandle::connect(homing_profile(), transport).unwrap();
        for _ in 0..800 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Error {
                assert!(status.home_admission.is_none());
                assert!(status
                    .readiness_blockers
                    .contains(&ReadinessBlocker::HomingDisabled));
                assert!(!transcript
                    .lock()
                    .unwrap()
                    .windows(3)
                    .any(|bytes| bytes == b"$H\n"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("disabled homing was not rejected");
    }

    #[test]
    fn stop_during_home_sends_one_reset_and_never_replays() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut transport = HomeVirtual::new(transcript.clone());
        transport.hold_home_ack = true;
        let mut runtime = RuntimeHandle::connect(homing_profile(), transport).unwrap();
        for _ in 0..800 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::NeedsHome {
                runtime.home(status.home_admission.unwrap()).unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..800 {
            if runtime.poll().state == RuntimeState::Homing {
                runtime.stop_home().unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..800 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Uncertain {
                let written = transcript.lock().unwrap();
                assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 1);
                assert_eq!(
                    written.windows(3).filter(|bytes| *bytes == b"$H\n").count(),
                    1
                );
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("Stop Home did not fail closed as Uncertain");
    }
    #[test]
    fn stale_idle_before_banner_does_not_complete_handshake() {
        let transport = Virtual {
            reads: VecDeque::from([
                b"<Idle|MPos:0,0,0>\n".to_vec(),
                b"Grbl 1.1h ['$' for help]\r\n".to_vec(),
            ]),
            written: vec![],
            line: vec![],
            partial: 2,
        };
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        for _ in 0..200 {
            if runtime.poll().state == RuntimeState::Ready {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("fresh post-banner Idle was not accepted");
    }

    const INITIAL_READ_ONLY_OBSERVATION: &[u8] = b"$I\n$$\n$G\n$#\n?";

    // Preserve the exact handshake. Only asynchronous read-only idle polls may
    // precede the next ordinary protocol phase.
    fn after_initial_idle_polls(bytes: &[u8]) -> Option<&[u8]> {
        let tail = bytes.strip_prefix(INITIAL_READ_ONLY_OBSERVATION)?;
        let polls = tail.iter().take_while(|&&byte| byte == b'?').count();
        Some(&tail[polls..])
    }

    #[test]
    fn idle_poll_transcript_checks_reject_every_extra_ordinary_or_mutating_byte_343() {
        for tail in [b"".as_slice(), b"?", b"???"] {
            let bytes = [INITIAL_READ_ONLY_OBSERVATION, tail].concat();
            assert_eq!(after_initial_idle_polls(&bytes), Some(b"".as_slice()));
        }
        for tail in [
            b"G1 X9\n".as_slice(),
            b"M3 S1\n",
            b"$30=1\n",
            b"\x18",
            b"!",
            b"~",
            b"$$\n",
            b"$I\n$I\n",
            b"$?I\n",
        ] {
            let bytes = [INITIAL_READ_ONLY_OBSERVATION, b"??", tail].concat();
            let remainder = after_initial_idle_polls(&bytes).unwrap();
            assert!(!remainder.is_empty());
            assert!(
                !b"$I\n".starts_with(remainder),
                "unexpected accepted prestart bytes: {tail:?}"
            );
        }
        assert!(after_initial_idle_polls(b"?$I\n$$\n$G\n$#\n?").is_none());
        for tail in [b"$".as_slice(), b"$I", b"$I\n"] {
            let bytes = [INITIAL_READ_ONLY_OBSERVATION, b"??", tail].concat();
            assert!(b"$I\n".starts_with(after_initial_idle_polls(&bytes).unwrap()));
        }
    }

    // Wait for a real periodic poll, not an assumed worker/consumer schedule.
    fn wait_additional_idle_poll(runtime: &mut RuntimeHandle, transcript: &Arc<Mutex<Vec<u8>>>) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            runtime.poll();
            if transcript.lock().unwrap().len() > b"$I\n$$\n$G\n$#\n?".len() {
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("virtual idle worker did not issue its periodic status poll");
    }

    #[test]
    fn readiness_transcript_contains_only_bounded_read_only_observation() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000], transcript.clone());
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        let status = wait_terminal(&mut runtime);
        wait_additional_idle_poll(&mut runtime, &transcript);
        assert_eq!(status.state, RuntimeState::Ready);
        assert!(status.readiness_blockers.is_empty());
        assert!(status.observation.is_some());
        assert_eq!(
            after_initial_idle_polls(&transcript.lock().unwrap()),
            Some(b"".as_slice())
        );
    }

    #[test]
    fn runtime_derives_actual_mpos_only_position_from_observed_g54() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000], transcript).mpos_only_with_g54_x(2.0);
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        let mut status = runtime.poll().clone();
        for _ in 0..600 {
            status = runtime.poll().clone();
            if status.coordinates.is_some() || status.state == RuntimeState::Error {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(status.state, RuntimeState::Ready);
        assert_eq!(status.work_position_mm, Some([-2.0, 0.0]));
        let coordinates = status.coordinates.unwrap();
        assert_eq!(coordinates.machine_mm, [0.0, 0.0]);
        assert_eq!(coordinates.wco_mm, [2.0, 0.0]);
    }

    #[test]
    fn mismatched_controller_spindle_scale_never_reaches_ready() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![10_000], transcript.clone());
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        let status = wait_terminal(&mut runtime);
        // 724: the port stays open, yet nothing was written beyond the reading.
        assert_eq!(status.state, RuntimeState::NotReady);
        assert!(status
            .readiness_blockers
            .contains(&ReadinessBlocker::SpindleMaxMismatch {
                profile: 1_000,
                controller: 10_000
            }));
        let written = transcript.lock().unwrap();
        assert_eq!(written.as_slice(), b"$I\n$$\n$G\n$#\n?");
        assert!(!written.windows(4).any(|window| window == b"$30="));
    }

    #[test]
    fn reviewed_start_reobserves_and_never_writes_after_settings_change() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000, 10_000], transcript.clone());
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        // A periodic status query may complete before Start is admitted. Make that
        // scheduling case explicit instead of asserting a timing-dependent transcript.
        for _ in 0..600 {
            runtime.poll();
            if transcript
                .lock()
                .unwrap()
                .iter()
                .filter(|byte| **byte == b'?')
                .count()
                >= 2
            {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        let status_queries_before_start = transcript
            .lock()
            .unwrap()
            .iter()
            .filter(|byte| **byte == b'?')
            .count();
        assert!(
            status_queries_before_start >= 2,
            "periodic status query was not observed"
        );
        let program = b"G21 G17 G90 G94 G54\nM5 S0\n";
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap())
            .unwrap();
        for _ in 0..600 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Error {
                assert!(status.readiness_blockers.contains(
                    &ReadinessBlocker::SpindleMaxMismatch {
                        profile: 1_000,
                        controller: 10_000,
                    }
                ));
                let written = transcript.lock().unwrap();
                let non_status = written
                    .iter()
                    .copied()
                    .filter(|byte| *byte != b'?')
                    .collect::<Vec<_>>();
                assert_eq!(non_status.as_slice(), b"$I\n$$\n$G\n$#\n$I\n$$\n$G\n$#\n");
                assert!(
                    written.iter().filter(|byte| **byte == b'?').count()
                        > status_queries_before_start
                );
                assert!(!written.windows(3).any(|window| window == b"G21"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("changed controller settings did not block reviewed execution")
    }

    #[test]
    fn captured_start_preserves_settings_recheck_before_fresh_position_or_program() {
        let profile = profile();
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000, 10_000], transcript.clone());
        let mut runtime = RuntimeHandle::connect(profile.clone(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let coordinates = wait_coordinates(&mut runtime);
        let epoch = runtime
            .status()
            .observation
            .as_ref()
            .unwrap()
            .connection_epoch;
        let admission = CapturedStartAdmission::capture(&profile, &coordinates, epoch).unwrap();
        runtime
            .start_captured(
                ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap(),
                admission,
            )
            .unwrap();

        for _ in 0..600 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Error {
                assert!(status.readiness_blockers.contains(
                    &ReadinessBlocker::SpindleMaxMismatch {
                        profile: 1_000,
                        controller: 10_000,
                    }
                ));
                let written = transcript.lock().unwrap();
                let non_status = written
                    .iter()
                    .copied()
                    .filter(|byte| *byte != b'?')
                    .collect::<Vec<_>>();
                assert_eq!(non_status.as_slice(), b"$I\n$$\n$G\n$#\n$I\n$$\n$G\n$#\n");
                assert!(
                    (2..=4).contains(&written.iter().filter(|byte| **byte == b'?').count()),
                    "only bounded explicit status reads may surround the two observations"
                );
                assert!(!written.windows(3).any(|window| window == b"G1 "));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("changed controller settings did not block captured execution")
    }

    #[test]
    fn fragmented_idle_status_is_completed_before_reviewed_start_recheck() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone());
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);

        // The initial observation owns the first '?'. Wait for the periodic idle
        // refresh to be written; ScenarioVirtual returns each response in 3-byte
        // fragments, so Start races a deliberately partial status record.
        let deadline = Instant::now() + Duration::from_secs(2);
        while transcript
            .lock()
            .unwrap()
            .iter()
            .filter(|byte| **byte == b'?')
            .count()
            < 2
        {
            assert!(
                Instant::now() < deadline,
                "periodic status was not requested"
            );
            thread::sleep(Duration::from_millis(1));
        }
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap())
            .unwrap();
        runtime.tx.try_send(Command::RefreshStatus).unwrap();
        runtime.tx.try_send(Command::ClearConsole).unwrap();

        for _ in 0..900 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Complete {
                // Real-time status can interrupt an ordinary line; GRBL strips
                // these bytes before parsing commands.
                let written = transcript
                    .lock()
                    .unwrap()
                    .iter()
                    .copied()
                    .filter(|byte| *byte != b'?')
                    .collect::<Vec<_>>();
                assert_eq!(
                    written
                        .windows(6)
                        .filter(|window| *window == b"G1 X1\n")
                        .count(),
                    1
                );
                assert_eq!(
                    written
                        .windows(3)
                        .filter(|window| *window == b"$I\n")
                        .count(),
                    2,
                    "safe queued UI commands must not cancel the complete typed recheck"
                );
                return;
            }
            assert_ne!(status.state, RuntimeState::Error, "{}", status.message);
            thread::sleep(Duration::from_millis(3));
        }
        panic!("fragmented idle status prevented reviewed execution completion")
    }

    #[test]
    fn status_followed_by_partial_alarm_is_refused_without_program_write() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport =
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).poison_status_query(2);
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);

        let deadline = Instant::now() + Duration::from_secs(2);
        while transcript
            .lock()
            .unwrap()
            .iter()
            .filter(|byte| **byte == b'?')
            .count()
            < 2
        {
            assert!(
                Instant::now() < deadline,
                "periodic status was not requested"
            );
            thread::sleep(Duration::from_millis(1));
        }
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X7\n".to_vec())).unwrap())
            .unwrap();

        for _ in 0..600 {
            let status = runtime.poll().clone();
            if matches!(
                status.state,
                RuntimeState::Error | RuntimeState::Alarm | RuntimeState::Disconnected
            ) {
                assert!(
                    status
                        .readiness_blockers
                        .contains(&ReadinessBlocker::NotIdle {
                            observed: "Alarm".into()
                        }),
                    "{}",
                    status.message
                );
                let written = transcript.lock().unwrap();
                assert!(!written.windows(6).any(|window| window == b"G1 X7\n"));
                assert_eq!(
                    written
                        .windows(3)
                        .filter(|window| *window == b"$I\n")
                        .count(),
                    1,
                    "Alarm suffix must be consumed before a new observation starts"
                );
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("partial Alarm after status was not refused")
    }

    #[test]
    fn duplicate_start_is_rejected_immediately_without_a_third_observation() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport =
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).hold_program_ack();
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let first = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap();
        let first_id = first.plan_id.clone();
        runtime.start(first).unwrap();
        let second = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X2\n".to_vec())).unwrap();
        assert!(runtime.start(second).is_err());
        for _ in 0..600 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Running && status.progress.fully_written_lines > 0 {
                assert_eq!(status.plan_id.as_deref(), Some(first_id.as_str()));
                let written = transcript
                    .lock()
                    .unwrap()
                    .iter()
                    .copied()
                    .filter(|byte| *byte != b'?')
                    .collect::<Vec<_>>();
                assert_eq!(
                    written
                        .windows(3)
                        .filter(|window| *window == b"$I\n")
                        .count(),
                    2
                );
                assert_eq!(
                    written
                        .windows(6)
                        .filter(|window| *window == b"G1 X1\n")
                        .count(),
                    1
                );
                assert!(!written.windows(6).any(|window| window == b"G1 X2\n"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("first immutable program did not remain active")
    }

    #[test]
    fn generic_start_cannot_bypass_typed_home_admission() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000], transcript.clone());
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let snapshot = ExecutionSnapshot::from_bytes(Arc::new(b"$H\n".to_vec())).unwrap();
        assert!(runtime.start(snapshot.clone()).is_err());
        runtime
            .tx
            .try_send(Command::Start {
                snapshot,
                admission: None,
            })
            .unwrap();
        for _ in 0..200 {
            let status = runtime.poll().clone();
            if status.message == "Home requires the dedicated reviewed Home operation" {
                assert_eq!(status.state, RuntimeState::Ready);
                assert!(!transcript
                    .lock()
                    .unwrap()
                    .windows(3)
                    .any(|bytes| bytes == b"$H\n"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("worker did not reject generic Home snapshot");
    }

    #[test]
    fn worker_rejects_queued_start_while_running_without_observation_or_replacement() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport =
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).hold_program_ack();
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let first = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap();
        let first_id = first.plan_id.clone();
        runtime.start(first).unwrap();
        for _ in 0..600 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Running && status.progress.fully_written_lines > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        let progress = runtime.status().progress.clone();
        let second = ExecutionSnapshot::from_bytes(Arc::new(b"G1 X2\n".to_vec())).unwrap();
        runtime
            .tx
            .try_send(Command::Start {
                snapshot: second,
                admission: None,
            })
            .unwrap();
        for _ in 0..200 {
            let status = runtime.poll().clone();
            if status.message == "Controller is not ready for a new reviewed execution" {
                assert_eq!(status.state, RuntimeState::Running);
                assert_eq!(status.plan_id.as_deref(), Some(first_id.as_str()));
                assert_eq!(status.progress, progress);
                let written = transcript.lock().unwrap();
                assert_eq!(
                    written
                        .windows(3)
                        .filter(|window| *window == b"$I\n")
                        .count(),
                    2
                );
                assert!(!written.windows(6).any(|window| window == b"G1 X2\n"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("worker did not report the rejected queued Start")
    }

    #[test]
    fn stop_during_prestart_observation_cancels_without_program_bytes() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let transport = ScenarioVirtual::new(vec![1_000], transcript.clone()).stall_observation(2);
        let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        wait_additional_idle_poll(&mut runtime, &transcript);
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X9\n".to_vec())).unwrap())
            .unwrap();
        for _ in 0..300 {
            if runtime.poll().state == RuntimeState::Observing {
                runtime.stop().unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        for _ in 0..300 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Disconnected {
                assert_eq!(
                    status.message,
                    "Reviewed execution cancelled during controller recheck"
                );
                assert!(status.readiness_blockers.is_empty());
                let written = transcript.lock().unwrap();
                let ordinary =
                    after_initial_idle_polls(&written).expect("exact initial observation");
                assert!(b"$I\n".starts_with(ordinary));
                assert!(!written.windows(6).any(|window| window == b"G1 X9\n"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("Stop did not cancel the pending reviewed execution")
    }

    #[test]
    fn virtual_runtime_acknowledges_then_confirms_fresh_idle_completion() {
        let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
        for _ in 0..200 {
            if runtime.poll().state == RuntimeState::Ready {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runtime.status().state, RuntimeState::Ready);
        let bytes = std::sync::Arc::new(b"G21\nM5 S0\n".to_vec());
        let retained = bytes.clone();
        runtime
            .start(ExecutionSnapshot::from_bytes(bytes).unwrap())
            .unwrap();
        let mut saw_ack = false;
        for _ in 0..400 {
            let status = runtime.poll().clone();
            saw_ack |= status.progress.acknowledged_lines > 0;
            if status.state == RuntimeState::Complete {
                assert!(saw_ack);
                assert_eq!(
                    status.progress.acknowledged_lines,
                    status.progress.total_lines
                );
                assert_eq!(&*retained, b"G21\nM5 S0\n");
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("virtual execution did not reach confirmed completion");
    }

    #[test]
    fn virtual_runtime_requires_explicit_fresh_start_for_a_second_job() {
        let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
        for _ in 0..200 {
            if runtime.poll().state == RuntimeState::Ready {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        for program in [b"G1 X1\n".as_slice(), b"G1 X2\n".as_slice()] {
            let snapshot = ExecutionSnapshot::from_bytes(Arc::new(program.to_vec())).unwrap();
            let expected = snapshot.plan_id.clone();
            runtime.start(snapshot).unwrap();
            for _ in 0..400 {
                let status = runtime.poll().clone();
                if status.state == RuntimeState::Complete {
                    assert_eq!(status.plan_id.as_deref(), Some(expected.as_str()));
                    break;
                }
                thread::sleep(Duration::from_millis(3));
            }
            assert_eq!(runtime.status().state, RuntimeState::Complete);
        }
    }

    #[test]
    fn virtual_runtime_captures_read_only_query_and_clears_history() {
        let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
        for _ in 0..200 {
            if runtime.poll().state == RuntimeState::Ready {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        runtime.query("  $g  ").unwrap();
        for _ in 0..400 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Ready && status.message == "Query complete" {
                assert_eq!(
                    status.console_records,
                    vec!["[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]"]
                );
                assert_ne!(status.state, RuntimeState::Complete);
                runtime.clear_console().unwrap();
                for _ in 0..100 {
                    if runtime.poll().console_records.is_empty() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(3));
                }
                panic!("console history was not cleared");
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("virtual observation query did not complete");
    }

    #[test]
    fn read_only_query_does_not_mix_with_running_program() {
        let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
        for _ in 0..200 {
            if runtime.poll().state == RuntimeState::Ready {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1\n".to_vec())).unwrap())
            .unwrap();
        assert!(runtime.query("$G").is_err());
    }

    #[test]
    fn explicit_status_query_is_captured_but_periodic_status_is_not() {
        let mut runtime = RuntimeHandle::connect_virtual(profile()).unwrap();
        for _ in 0..200 {
            if runtime.poll().state == RuntimeState::Ready {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert!(runtime.status().console_records.is_empty());
        runtime.query("?").unwrap();
        for _ in 0..200 {
            let status = runtime.poll().clone();
            if status.console_records.len() == 1 {
                assert!(status.console_records[0].starts_with("<Idle|WPos:"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("explicit status response was not captured");
    }

    #[test]
    fn powered_review_is_explicit_single_and_cancellable_without_program_bytes() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).stall_observation(2),
        )
        .unwrap();
        wait_terminal(&mut runtime);
        let mut review = runtime
            .review_low_power_frame(frame_proposal(), 10)
            .unwrap();
        assert!(runtime
            .review_low_power_frame(frame_proposal(), 10)
            .is_err());
        // Stop must target an active powered-observation review, not the earlier
        // pending-status preflight, whose legitimate cancellation wording differs.
        let mut review_started = false;
        for _ in 0..500 {
            runtime.poll();
            if transcript
                .lock()
                .unwrap()
                .windows(3)
                .filter(|bytes| *bytes == b"$I\n")
                .count()
                >= 2
            {
                review_started = true;
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert!(
            review_started,
            "powered review did not reach its second observation"
        );
        runtime.stop().unwrap();
        for _ in 0..500 {
            runtime.poll();
            if let Some(result) = review.try_recv() {
                assert!(result.unwrap_err().contains("Stop"));
                let written = transcript.lock().unwrap();
                assert!(!written.windows(5).any(|window| window == b"M4 S0"));
                assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 0);
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("cancelled powered review did not return");
    }

    struct StatusCounter {
        inner: VirtualController,
        queries: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl MachineTransport for StatusCounter {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(bytes)?;
            let sent = bytes[..count].iter().filter(|byte| **byte == b'?').count();
            self.queries.fetch_add(sent, Ordering::Relaxed);
            Ok(count)
        }

        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            self.inner.read(buffer)
        }
    }

    /// 725: through the real worker, a Frame whose approach takes 600 ms asks
    /// for status on a cadence instead of once per reply.
    #[test]
    fn frame725_delayed_approach_keeps_status_queries_bounded() {
        let queries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut inner = VirtualController::new();
        inner.motion_delay = Duration::from_millis(600);
        let controller = StatusCounter {
            inner,
            queries: queries.clone(),
        };
        let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let before = queries.load(Ordering::Relaxed);
        let frame = DirectFrame::admit(&frame_proposal(), &AtomicBool::new(false)).unwrap();
        let began = Instant::now();
        runtime.start_frame(frame).unwrap();
        let deadline = began + Duration::from_secs(8);
        loop {
            let status = runtime.poll().clone();
            assert!(
                !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
                "{}",
                status.message
            );
            if status.state == RuntimeState::Complete {
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(3));
        }
        let sent = queries.load(Ordering::Relaxed) - before;
        let elapsed = began.elapsed();
        println!("frame725: {sent} status queries in {elapsed:?}");
        // Eight per second at the entry barrier, four elsewhere, plus slack.
        let allowed = elapsed.as_millis() as usize / 125 + 4;
        assert!(sent >= 2, "entry and completion each need a fresh query");
        assert!(sent <= allowed, "{sent} queries in {elapsed:?}");
        assert_eq!(runtime.status().work_position_mm, Some([0., 0.]));
        runtime.disconnect().unwrap();
    }

    /// Cuts the tail off the first status report once armed, as a Falcon did in
    /// report 731-1796158771488.
    struct TruncatedStatus {
        inner: VirtualController,
        armed: Arc<AtomicBool>,
        damaged: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl MachineTransport for TruncatedStatus {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            self.inner.write(bytes)
        }

        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            let poll = self.inner.read(buffer)?;
            let TransportPoll::Read(count) = poll else {
                return Ok(poll);
            };
            // The simulator hands out short fragments, so the cut is per byte:
            // the first closing bracket after arming never arrives.
            let mut kept = 0;
            for index in 0..count {
                if buffer[index] == b'>' && self.armed.swap(false, Ordering::Relaxed) {
                    self.damaged.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                buffer[kept] = buffer[index];
                kept += 1;
            }
            Ok(if kept == 0 {
                TransportPoll::NoData
            } else {
                TransportPoll::Read(kept)
            })
        }
    }

    /// 732: through the real worker, a status report that lost its tail does not
    /// stop a Frame, and the entry and completion proofs still need valid reports.
    #[test]
    fn status732_truncated_status_report_does_not_stop_a_frame() {
        let armed = Arc::new(AtomicBool::new(false));
        let damaged = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut inner = VirtualController::new();
        inner.motion_delay = Duration::from_millis(600);
        let controller = TruncatedStatus {
            inner,
            armed: armed.clone(),
            damaged: damaged.clone(),
        };
        let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let frame = DirectFrame::admit(&frame_proposal(), &AtomicBool::new(false)).unwrap();
        runtime.start_frame(frame).unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut arm = true;
        loop {
            let status = runtime.poll().clone();
            // Arm once the Frame is streaming: the read-only observation that
            // precedes it has its own strict parser and is not under test.
            if arm && status.progress.acknowledged_lines > 0 {
                armed.store(true, Ordering::Relaxed);
                arm = false;
            }
            assert!(
                !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
                "{}",
                status.message
            );
            if status.state == RuntimeState::Complete {
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(damaged.load(Ordering::Relaxed), 1);
        assert_eq!(runtime.status().work_position_mm, Some([0., 0.]));
        runtime.disconnect().unwrap();
    }

    #[test]
    fn audit_delayed_virtual_frame_then_start_and_hold_need_no_reconnect() {
        let mut controller = VirtualController::new();
        controller.motion_delay = Duration::from_millis(600);
        let mut runtime = RuntimeHandle::connect(profile(), controller).unwrap();
        assert_eq!(wait_terminal(&mut runtime).state, RuntimeState::Ready);
        let epoch = runtime
            .status()
            .observation
            .as_ref()
            .unwrap()
            .connection_epoch;
        let frame = DirectFrame::admit(&frame_proposal(), &AtomicBool::new(false)).unwrap();
        runtime.start_frame(frame).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut observed_drain = false;
        loop {
            let status = runtime.poll().clone();
            assert!(
                !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
                "{}",
                status.message
            );
            if status.state == RuntimeState::Running
                && status.progress.total_lines > 0
                && status.progress.acknowledged_lines == status.progress.total_lines
            {
                assert_eq!(
                    status.activity, None,
                    "Frame progress must not count as a job"
                );
                observed_drain = true;
            }
            if status.state == RuntimeState::Complete {
                assert_eq!(
                    status.activity, None,
                    "Frame completion must not count as a completed job"
                );
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(3));
        }
        assert!(
            observed_drain,
            "ACK completion must precede simulated planner drain"
        );
        assert_eq!(runtime.status().work_position_mm, Some([0., 0.]));
        runtime
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100\nM5\nS0\n".to_vec())).unwrap(),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut attempted_resume = false;
        let mut paused = false;
        loop {
            let status = runtime.poll().clone();
            assert!(
                !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
                "{}",
                status.message
            );
            if !attempted_resume
                && status.state == RuntimeState::Running
                && status.progress.acknowledged_lines == status.progress.total_lines
                && status.progress.total_lines > 0
            {
                assert_eq!(
                    status.activity,
                    Some(RuntimeActivity::Job {
                        status: JobStatus::AwaitingCompletion,
                        show_progress: true
                    })
                );
                runtime.resume().unwrap();
                attempted_resume = true;
            }
            if !paused && status.message == "Resume requires a confirmed stable hold" {
                assert_eq!(
                    status.activity,
                    Some(RuntimeActivity::Job {
                        status: JobStatus::AwaitingCompletion,
                        show_progress: false
                    }),
                    "an active refusal hides the progress presentation"
                );
                runtime.hold().unwrap();
                paused = true;
            }
            if status.state == RuntimeState::Holding {
                runtime.resume().unwrap();
            }
            if status.state == RuntimeState::Complete {
                assert_eq!(
                    status.activity,
                    Some(RuntimeActivity::Job {
                        status: JobStatus::Completed,
                        show_progress: true
                    })
                );
                break;
            }
            assert!(Instant::now() < deadline, "{}", status.message);
            thread::sleep(Duration::from_millis(3));
        }
        assert!(paused);
        assert_eq!(
            runtime
                .status()
                .observation
                .as_ref()
                .unwrap()
                .connection_epoch,
            epoch
        );
        assert_eq!(runtime.status().work_position_mm, Some([1., 0.]));
        assert!(runtime
            .status()
            .console_records
            .iter()
            .any(|record| record.contains("TX") && record.contains("?")));
    }

    #[test]
    fn powered_review_returns_typed_frame_without_auto_start() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()),
        )
        .unwrap();
        wait_terminal(&mut runtime);
        let mut review = runtime
            .review_low_power_frame(frame_proposal(), 10)
            .unwrap();
        for _ in 0..500 {
            runtime.poll();
            if let Some(result) = review.try_recv() {
                let frame = result.unwrap();
                assert_eq!(frame.power_s(), 10);
                assert_eq!(runtime.poll().state, RuntimeState::Ready);
                let written = transcript.lock().unwrap();
                assert!(written.windows(3).any(|window| window == b"$#\n"));
                assert!(written.windows(3).any(|window| window == b"$N\n"));
                assert!(!written.windows(5).any(|window| window == b"M4 S0"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("powered review did not return");
    }

    fn receive_powered_review(
        runtime: &mut RuntimeHandle,
        review: &mut LowPowerFrameReview,
    ) -> LowPowerFrame {
        for _ in 0..500 {
            runtime.poll();
            if let Some(result) = review.try_recv() {
                return result.unwrap();
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("powered review did not return")
    }

    #[test]
    fn partial_m4_write_failure_resets_once_without_replay() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000, 1_000], transcript.clone()).fail_partial_m4(),
        )
        .unwrap();
        wait_terminal(&mut runtime);
        let mut review = runtime
            .review_low_power_frame(frame_proposal(), 10)
            .unwrap();
        let frame = receive_powered_review(&mut runtime, &mut review);
        runtime.poll();
        runtime.start_low_power_frame(frame).unwrap();
        for _ in 0..1_000 {
            let status = runtime.poll();
            if status.state == RuntimeState::Uncertain
                && status.interruption.as_ref().map(|report| report.stop)
                    == Some(crate::machine::StopAttempt::Transmitted)
            {
                let written = transcript.lock().unwrap();
                assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 1);
                assert_eq!(
                    written.windows(2).filter(|window| *window == b"M4").count(),
                    1
                );
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("powered write failure did not end Uncertain");
    }

    #[test]
    fn powered_reset_write_failure_is_reported_uncertain_once() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000, 1_000], transcript.clone())
                .fail_ordinary_after_m4()
                .fail_reset(),
        )
        .unwrap();
        wait_terminal(&mut runtime);
        let mut review = runtime
            .review_low_power_frame(frame_proposal(), 10)
            .unwrap();
        let frame = receive_powered_review(&mut runtime, &mut review);
        runtime.poll();
        runtime.start_low_power_frame(frame).unwrap();
        for _ in 0..1_000 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Uncertain
                && status.interruption.as_ref().map(|report| report.stop)
                    == Some(crate::machine::StopAttempt::Unconfirmed)
            {
                assert!(status.message.contains("synthetic reset write failure"));
                assert_eq!(
                    transcript
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|byte| **byte == 0x18)
                        .count(),
                    1
                );
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("reset failure was not reported Uncertain");
    }

    #[test]
    fn powered_review_facts_changed_before_start_refuse_without_m4() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000, 900], transcript.clone()),
        )
        .unwrap();
        wait_terminal(&mut runtime);
        let mut review = runtime
            .review_low_power_frame(frame_proposal(), 10)
            .unwrap();
        let frame = receive_powered_review(&mut runtime, &mut review);
        runtime.poll();
        runtime.start_low_power_frame(frame).unwrap();
        for _ in 0..500 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Error {
                assert!(status.message.contains("Controller $30 is 900"));
                assert!(!transcript
                    .lock()
                    .unwrap()
                    .windows(5)
                    .any(|window| window == b"M4 S0"));
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("stale powered facts were not refused");
    }

    #[test]
    fn powered_final_idle_requires_fresh_exact_captured_position() {
        for missing in [false, true] {
            let transcript = Arc::new(Mutex::new(Vec::new()));
            let transport = ScenarioVirtual::new(vec![1_000, 1_000, 1_000], transcript.clone());
            let transport = if missing {
                transport.missing_final_position()
            } else {
                transport.wrong_final_position()
            };
            let mut runtime = RuntimeHandle::connect(profile(), transport).unwrap();
            wait_terminal(&mut runtime);
            let mut review = runtime
                .review_low_power_frame(frame_proposal(), 10)
                .unwrap();
            let frame = receive_powered_review(&mut runtime, &mut review);
            runtime.poll();
            runtime.start_low_power_frame(frame).unwrap();
            for _ in 0..1_000 {
                let status = runtime.poll().clone();
                assert_ne!(status.state, RuntimeState::Complete);
                if status.state == RuntimeState::Uncertain {
                    assert!(status.message.contains("position"));
                    assert_eq!(
                        transcript
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|byte| **byte == 0x18)
                            .count(),
                        0,
                        "laser-off final-position refusal must not add a reset"
                    );
                    break;
                }
                thread::sleep(Duration::from_millis(3));
            }
            assert_eq!(runtime.status().state, RuntimeState::Uncertain);
        }
    }

    #[test]
    fn low_power_runtime_reobserves_enters_and_completes_without_reset() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()),
        )
        .unwrap();
        let ready = wait_terminal(&mut runtime);
        let observation = ready.observation.unwrap();
        runtime
            .start_low_power_frame(low_power_frame(observation))
            .unwrap();
        for _ in 0..1_000 {
            let status = runtime.poll().clone();
            assert!(
                !matches!(status.state, RuntimeState::Error | RuntimeState::Uncertain),
                "low-power Frame failed before completion: state={:?}, message={}, progress={:?}, transcript={}",
                status.state,
                status.message,
                status.progress,
                String::from_utf8_lossy(&transcript.lock().unwrap())
            );
            if status.state == RuntimeState::Complete {
                let written = transcript.lock().unwrap();
                assert!(written.windows(5).any(|window| window == b"M4 S0"));
                assert!(written.windows(3).any(|window| window == b"$#\n"));
                assert!(written.windows(3).any(|window| window == b"$N\n"));
                assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 0);
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!(
            "low-power Frame did not complete: state={:?}, message={}, progress={:?}, transcript={}",
            runtime.status().state,
            runtime.status().message,
            runtime.status().progress,
            String::from_utf8_lossy(&transcript.lock().unwrap())
        );
    }

    #[test]
    fn low_power_runtime_stop_after_m4_resets_once_and_never_replays() {
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = RuntimeHandle::connect(
            profile(),
            ScenarioVirtual::new(vec![1_000, 1_000], transcript.clone()).hold_powered_ack(),
        )
        .unwrap();
        let ready = wait_terminal(&mut runtime);
        let observation = ready.observation.unwrap();
        runtime
            .start_low_power_frame(low_power_frame(observation))
            .unwrap();
        let mut saw_m4 = false;
        for _ in 0..1_000 {
            let status = runtime.poll().clone();
            assert!(
                !matches!(status.state, RuntimeState::Error | RuntimeState::Uncertain),
                "low-power Frame failed before M4: state={:?}, message={}, progress={:?}, transcript={}",
                status.state,
                status.message,
                status.progress,
                String::from_utf8_lossy(&transcript.lock().unwrap())
            );
            if transcript
                .lock()
                .unwrap()
                .windows(5)
                .any(|window| window == b"M4 S0")
            {
                runtime.hold().unwrap();
                saw_m4 = true;
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert!(
            saw_m4,
            "runtime never transported M4 S0: state={:?}, message={}, progress={:?}, transcript={}",
            runtime.status().state,
            runtime.status().message,
            runtime.status().progress,
            String::from_utf8_lossy(&transcript.lock().unwrap())
        );
        let mut saw_holding = false;
        for _ in 0..500 {
            if runtime.poll().state == RuntimeState::Holding {
                runtime.resume().unwrap();
                saw_holding = true;
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        assert!(saw_holding, "runtime never confirmed Hold");
        for _ in 0..100 {
            runtime.poll();
            if runtime.status().state == RuntimeState::Running {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        runtime.stop().unwrap();
        for _ in 0..1_000 {
            let status = runtime.poll().clone();
            if status.state == RuntimeState::Uncertain {
                let written = transcript.lock().unwrap();
                assert_eq!(written.iter().filter(|byte| **byte == 0x18).count(), 1);
                assert_eq!(
                    written
                        .windows(5)
                        .filter(|window| *window == b"M4 S0")
                        .count(),
                    1
                );
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        panic!("powered Stop did not end Uncertain");
    }
}

#[cfg(test)]
#[path = "runtime_regression_tests.rs"]
mod audit_regression;

#[cfg(test)]
#[path = "runtime_bench_tests.rs"]
mod reliability_bench;

#[cfg(test)]
#[path = "runtime_startup548_tests.rs"]
mod startup548_tests;
