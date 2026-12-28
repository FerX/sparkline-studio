//! Background machine runtime with explicit handshake and immutable execution.
mod origin_macro;
mod plane;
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
#[path = "runtime_parameters.rs"]
mod parameter_worker;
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
    FrameCheck,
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
    OriginMacro(Box<origin_macro::Sequence>),
    Parameters(Box<parameter_worker::Request>),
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
    // Successful jogs are correlated independently of subsequent status refreshes.
    completed_jog: Arc<AtomicU64>,
    reference_generation: Arc<AtomicU64>,
    plane: plane::Plane,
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
    console_epoch: Option<u64>,
    manual_plan: Option<String>,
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
        Self::connect_with_bed(profile, factory, capture, lease, wire, None)
    }

    fn connect_with_bed<T, F>(
        profile: MachineProfile,
        factory: F,
        capture: Option<super::ConnectionCapture>,
        lease: Option<communication::SerialLease>,
        wire: Option<WireSession>,
        bed_path: Option<std::path::PathBuf>,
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
            plane: plane::Plane::new(bed_path),
            wire,
            ..Default::default()
        };
        let worker_controls = controls.clone();
        let status = initial_connection_status(ConnectionPhase::Opening);
        events.send(status.clone()).ok();
        let clock = Instant::now();
        let virtual_link = lease.is_none() && profile.is_simulator();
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
            console_epoch: None,
            manual_plan: None,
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

    /// The only dispatch for a saved destination. Injected test transports
    /// and the built-in simulator never fall through to a physical open.
    pub(crate) fn connect_profile(
        profile: MachineProfile,
        capture: Option<super::ConnectionCapture>,
        journal: &WireJournal,
        store: &super::MachinePreferencesStore,
    ) -> Result<Self, Cause> {
        use super::profile::LocalConnection;
        let serial = match profile.local_connection()? {
            LocalConnection::Simulator => {
                return Self::connect_virtual_with_capture(profile, capture, Some(journal))
                    .map_err(Cause::from);
            }
            LocalConnection::Serial(serial) => serial,
        };
        let wire = journal.start("serial");
        let lease = communication::SerialLease::acquire(&serial.port)
            .inspect_err(|_| wire.record(WireEvent::OpenFailed, &[]))?;
        let path = store.bed_path(&profile);
        Self::connect_with_bed(
            profile,
            move || super::SerialTransport::open(&serial),
            capture,
            Some(lease),
            Some(wire),
            Some(path),
        )
        .map_err(Cause::from)
    }
    pub fn start_jog(
        &mut self,
        profile: &MachineProfile,
        snapshot: ExecutionSnapshot,
    ) -> Result<(), String> {
        self.require_bed_reference()?;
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
        self.status.home_admission = None;
        self.status
            .note("Rechecking controller before manual movement…");
        Ok(())
    }
    pub(crate) fn jog_completed(&self, request: u64) -> bool {
        request != 0
            && self.pending_jog.is_none()
            && self.connection_alive()
            && !self.disconnect_requested()
            && matches!(
                self.status.state,
                RuntimeState::Ready | RuntimeState::Complete
            )
            && self.controls.completed_jog.load(Ordering::Acquire) == request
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

    pub(crate) fn reference_generation(&self) -> u64 {
        self.controls.reference_generation.load(Ordering::Acquire)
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
        self.controls.plane.validate_write(
            action,
            &admission,
            self.status
                .observation
                .as_ref()
                .ok_or("Missing controller observation")?,
        )?;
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
        self.controls
            .reference_generation
            .fetch_add(1, Ordering::AcqRel);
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
        if plane::requires_plane(&snapshot) {
            self.require_bed_reference()?;
        }
        let observation = is_read_only_observation_snapshot(&snapshot);
        self.controls.cancel_start.store(false, Ordering::Release);
        let command = Command::Start {
            snapshot,
            admission,
        };
        self.tx
            .try_send(command)
            .map_err(|e| format!("Machine command queue is busy: {e}"))?;
        if !observation {
            self.console_epoch = None;
        }
        self.manual_plan = None;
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
        self.require_bed_reference()?;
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
        self.console_epoch = None;
        self.manual_plan = None;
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
            activity: Some(RuntimeActivity::FrameCheck),
            controller_code: None,
            communication_issue: None,
        };
        Ok(())
    }

    pub fn start_low_power_frame(&mut self, frame: LowPowerFrame) -> Result<(), String> {
        self.controls.require_admission()?;
        self.require_bed_reference()?;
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
        self.console_epoch = None;
        self.manual_plan = None;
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
            activity: Some(RuntimeActivity::FrameCheck),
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
        self.require_bed_reference()?;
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
            RuntimeState::NeedsHome | RuntimeState::Ready | RuntimeState::Complete
        ) || self.status.home_admission.as_ref() != Some(&admission)
        {
            return Err("Controller is not ready for the reviewed Home operation".into());
        }
        self.tx
            .try_send(Command::Home(admission))
            .map_err(|error| format!("Machine command queue is busy: {error}"))?;
        self.controls
            .reference_generation
            .fetch_add(1, Ordering::AcqRel);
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
    pub(crate) fn console_session(&self) -> Option<u64> {
        self.controls.require_admission().ok()?;
        if !self.connection_alive()
            || self.disconnect_requested()
            || !matches!(
                self.status.state,
                RuntimeState::Ready | RuntimeState::Complete
            )
        {
            return None;
        }
        Some(self.status.observation.as_ref()?.connection_epoch)
    }

    pub(crate) fn console_enabled(&self) -> bool {
        self.console_epoch.is_some() && self.console_epoch == self.console_session()
    }

    pub(crate) fn enable_console(&mut self, enable: bool) {
        self.console_epoch = if enable { self.console_session() } else { None };
    }

    pub(crate) fn start_manual(&mut self, snapshot: ExecutionSnapshot) -> Result<(), String> {
        self.start(snapshot)?;
        self.manual_plan = self.status.plan_id.clone();
        Ok(())
    }

    pub(crate) fn manual_completed(&self) -> bool {
        self.manual_plan.is_some()
            && self.manual_plan == self.status.plan_id
            && self.status.activity
                == Some(RuntimeActivity::Job {
                    status: JobStatus::Completed,
                    show_progress: true,
                })
    }

    pub(crate) fn start_console_block(
        &mut self,
        epoch: u64,
        snapshot: ExecutionSnapshot,
    ) -> Result<(), String> {
        if self.console_epoch != Some(epoch) || !self.console_enabled() {
            return Err("Manual commands require the same unlocked connection".into());
        }
        self.start_manual(snapshot)?;
        // A manual command is not a new job. Admission stays unavailable while busy.
        self.console_epoch = Some(epoch);
        Ok(())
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
        let probe = capture.as_ref().filter(|c| c.is_probe());
        let mut session = if let Some(c) = probe {
            let mut session = ObservationSession::initial();
            session.guided_read = c.expected_build();
            session
        } else {
            ObservationSession::for_profile(&profile)
        };
        session.diagnostic_cursor = capture.as_ref().and_then(super::ConnectionCapture::cursor);
        let result = drive_observation_for(
            session,
            &mut observed,
            &commands,
            connection_epoch,
            &clock,
            &controls,
            probe.map_or(
                ObservationPurpose::Initial(&publish_phase),
                ObservationPurpose::Probe,
            ),
        );
        (result, observed.transport_failed)
    };
    if capture
        .as_ref()
        .is_some_and(super::ConnectionCapture::is_probe)
    {
        // Never hand the transport to a ready, retry or recovery worker.
        drop(transport);
        send_observation_failure(
            &events,
            result.err().unwrap_or(ObservationFailure::Blocker(
                ReadinessBlocker::StaleConnection,
            )),
            None,
        );
        return;
    }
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
    Probe(&'a super::ConnectionCapture),
    Parameters(&'a std::cell::RefCell<super::parameters::Values>),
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
    let mut read_queue_empty = false;
    let mut last_status_write = None;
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
        if let Some(bytes) = observation.next_write().filter(|_| read_queue_empty) {
            match transport.write_with_cause(bytes) {
                Ok(0) => {}
                Ok(count) => {
                    if bytes == b"?" {
                        last_status_write = Some(started.elapsed().as_millis() as u64);
                    }
                    observation.written(count).map_err(|detail| {
                        ObservationFailure::Blocker(ReadinessBlocker::MalformedResponse {
                            query: observation.current_kind(),
                            detail,
                        })
                    })?;
                }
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
            if observation.failure().is_some() {
                break;
            }
        }
        if read_queue_empty && observation.failure().is_none() {
            // Start the minimum interval at the completed write. Only a
            // complete reply and a drained queue may advance the session.
            if let Some(sent) = last_status_write {
                observation.work_offset_tick(sent);
            }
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
        if read_queue_empty && observation.is_complete() {
            if let ObservationPurpose::Probe(capture) = purpose {
                capture.finish("read_only_complete");
            }
            if let ObservationPurpose::Parameters(values) = purpose {
                values.replace(observation.parameter_values().clone());
            }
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
    let mut read_queue_empty = false;
    let mut last_status_write = None;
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
        if let Some(bytes) = observation.next_write().filter(|_| read_queue_empty) {
            match transport.write_with_cause(bytes) {
                Ok(0) => {}
                Ok(count) => {
                    if bytes == b"?" {
                        last_status_write = Some(started.elapsed().as_millis() as u64);
                    }
                    observation.written(count).map_err(|detail| {
                        ObservationFailure::Blocker(ReadinessBlocker::MalformedResponse {
                            query: observation.current_kind(),
                            detail,
                        })
                    })?;
                }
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
            if observation.failure().is_some() {
                break;
            }
        }
        if read_queue_empty {
            // Start the minimum interval at the completed write. Only a
            // complete reply and a drained queue may advance the session.
            if let Some(sent) = last_status_write {
                observation.work_offset_tick(sent);
            }
            observation.work_offset_tick(started.elapsed().as_millis() as u64);
        }
        if let Some(failure) = observation.failure() {
            return Err(ObservationFailure::Blocker(failure.clone()));
        }
        if read_queue_empty && observation.is_complete() {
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
    controls.plane.bind(&profile, &observation);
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
    // A review is valid only until the next operation, including a read query.
    // Periodic position polls must not invalidate an open confirmation.
    let mut home_generation = 0u64;
    let mut automation: Option<super::automation::Monitor> = None;
    let mut last: Option<(SessionState, usize, usize, Option<u64>, u64)> = None;
    let mut last_diagnostic_publish_ms = 0_u64;
    let mut command_refusal: Option<(SessionState, Cause)> = None;
    let mut next_idle_status_ms = 500_u64;
    let mut pending_status_baseline_ms: Option<Option<u64>> = None;
    let mut sequence: Option<Box<origin_macro::Sequence>> = None;
    let mut waiting_read: Option<(Box<parameter_worker::Request>, Instant)> = None;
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
            } else if session.state() == SessionState::Complete && sequence.is_some() {
                Command::OriginMacro(sequence.take().unwrap())
            } else {
                match controls.communication.try_command(&commands) {
                    Ok(command) => command,
                    Err(_) => {
                        let Some((request, since)) = &waiting_read else {
                            break;
                        };
                        if !request.can_wait() || since.elapsed() >= Duration::from_secs(3) {
                            request.refuse();
                            waiting_read = None;
                            break;
                        }
                        if !session.status_exchange_drained() {
                            break;
                        }
                        Command::Parameters(waiting_read.take().unwrap().0)
                    }
                }
            };
            if waiting_read.is_some() && matches!(command, Command::RefreshStatus) {
                continue;
            }
            if !matches!(command, Command::ClearConsole) {
                if let Some((stale, _)) = waiting_read.take() {
                    stale.refuse();
                }
            }
            if controls.owner_closed.load(Ordering::Acquire) {
                session.disconnect();
                reset_fault_with_monitor(
                    &mut session,
                    &mut transport,
                    Some(&controls.communication),
                );
                return;
            }
            let command = match command {
                Command::OriginMacro(mut steps) => {
                    let next = if sequence.is_some()
                        || !matches!(
                            session.state(),
                            SessionState::Ready | SessionState::Complete
                        )
                        || controls.cancel_start.load(Ordering::Acquire)
                    {
                        Err("Macro interrupted before the next step".into())
                    } else {
                        steps.next(&profile, connection_epoch, &session)
                    };
                    match next {
                        Ok(next) => {
                            sequence = Some(steps);
                            next
                        }
                        Err(reason) => {
                            let mut cause = Cause::from(reason);
                            steps.annotate(&mut cause);
                            command_refusal = Some((session.state(), cause));
                            last = None;
                            break;
                        }
                    }
                }
                Command::Stop => {
                    sequence = None;
                    Command::Stop
                }
                other => other,
            };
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
            let previous_generation = home_generation;
            if fresh_operation || matches!(command, Command::Parameters(_)) {
                home_generation = home_generation.wrapping_add(1);
            }
            if fresh_operation {
                fault_recovery = None;
            }
            // A refusal keeps its cause, text and code together, until it is published.
            let result: Result<(), Cause> = match command {
                Command::OriginMacro(_) => unreachable!("expanded before admission"),
                Command::Parameters(request) => {
                    // Let the regular poll finish a fragmented idle report. Never
                    // queue writes or block command admission while waiting.
                    if request.can_wait()
                        && pending_status_baseline_ms.is_some()
                        && !session.status_exchange_drained()
                        && matches!(
                            session.state(),
                            SessionState::Ready | SessionState::Complete
                        )
                    {
                        waiting_read = Some((request, Instant::now()));
                        continue;
                    }
                    if !matches!(
                        session.state(),
                        SessionState::Ready | SessionState::Complete
                    ) || !session.status_exchange_drained()
                    {
                        request.refuse();
                    } else if request.execute(
                        &mut transport,
                        &commands,
                        &events,
                        &clock,
                        &controls,
                        &profile,
                        &observation,
                    ) {
                        return;
                    }
                    Ok(())
                }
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
                                controls.completed_jog.store(
                                    if result.cancelled { 0 } else { request },
                                    Ordering::Release,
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
                                if let Some(steps) = sequence.as_mut() {
                                    steps.verified(&session);
                                    if steps.remaining() {
                                        continue;
                                    }
                                    sequence = None;
                                }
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
                            Err(mut failure) if failure.uncertain => {
                                if let Some(steps) = sequence.take() {
                                    steps.annotate(&mut failure.message);
                                }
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
                            Err(mut failure) => {
                                if let Some(steps) = sequence.take() {
                                    steps.annotate(&mut failure.message);
                                    command_refusal = Some((session.state(), failure.message));
                                    last = None;
                                    break;
                                }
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
                            if let Some(steps) = &sequence {
                                if let Err(message) = steps.validate_segment(
                                    &controls.plane,
                                    &profile,
                                    &refreshed,
                                    &snapshot,
                                ) {
                                    sequence = None;
                                    command_refusal = Some((session.state(), message.into()));
                                    last = None;
                                    break;
                                }
                            } else if plane::requires_plane(&snapshot) {
                                if let Err(message) = controls.plane.verify(&refreshed) {
                                    return send_terminal_error(
                                        &events,
                                        message,
                                        Some(candidate_plan_id),
                                        Some(refreshed),
                                    );
                                }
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
                            let actions = snapshot.automation.as_ref().map(|run| run.monitor());
                            let result = session.start_reviewed(
                                snapshot,
                                start_now,
                                &controls.cancel_start,
                                admission,
                            );
                            if result.is_ok() {
                                if actions.is_some() {
                                    automation = actions;
                                }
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
                            activity: Some(RuntimeActivity::FrameCheck),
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
                        if let Err(message) = controls.plane.verify(&refreshed).and_then(|_| {
                            let point = frame_session
                                .latest_coordinates()
                                .ok_or("Missing frame coordinates")?;
                            controls.plane.check(point.wco_mm)
                        }) {
                            return send_terminal_error(
                                &events,
                                message,
                                Some(candidate_plan_id),
                                Some(refreshed.clone()),
                            );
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
                            activity: Some(RuntimeActivity::FrameCheck),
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
                            activity: Some(RuntimeActivity::FrameCheck),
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
                            controls.plane.verify(&powered.controller).and_then(|_| {
                                frame.recheck_environment(&profile, &powered, connection_epoch)
                            })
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
                        previous_generation,
                    )
                    .as_ref()
                        != Some(&request)
                        || automation.as_ref().is_some_and(|run| !run.status().done)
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
                                plan_id = None;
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
            if let Err(mut error) = result {
                if let Some(steps) = sequence.take() {
                    steps.annotate(&mut error);
                }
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
            && waiting_read.is_none()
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
                sequence.as_deref(),
                &controls.communication,
            );
            let reset = reset_fault_with_monitor(
                &mut session,
                &mut transport,
                Some(&controls.communication),
            );
            // Text and code come from the same cause, and stay together if a
            // verified recovery later replaces the session.
            let mut message: Cause = if !matches!(reset, FaultReset::NotRequired) {
                session.fault_cause().unwrap_or(error)
            } else {
                error
            };
            if let Some(steps) = sequence.take() {
                steps.annotate_rejection(&mut message, &session);
            }
            let mut failed = status(
                &session,
                plan_id.clone(),
                &message,
                Some(observation.clone()),
            );
            finish_interruption(&mut interruption, &reset);
            failed.interruption = interruption.clone();
            let eligibility = match &reset {
                FaultReset::Transmitted if session.extension_blocked() => {
                    Err(FaultRecoveryBlocker::VerificationFailed(
                        "Controller interlock requires an explicit reconnect".into(),
                    ))
                }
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
            sequence = None;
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
                    sequence.as_deref(),
                    &controls.communication,
                );
            }
            let reset = reset_fault_with_monitor(
                &mut session,
                &mut transport,
                Some(&controls.communication),
            );
            finish_interruption(&mut interruption, &reset);
            if let (Some(steps), Some(mut cause)) = (sequence.take(), session.fault_cause()) {
                steps.annotate_rejection(&mut cause, &session);
                command_refusal = Some((session.state(), cause));
            }
        }
        if session.state() == SessionState::Complete && sequence.is_some() {
            if sequence.as_ref().is_some_and(|s| s.remaining()) {
                continue;
            }
            sequence = None;
        }
        if automation.as_ref().is_some_and(|run| run.status().done) {
            automation = None;
            last = None;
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
            if automation.is_none() {
                published.home_admission = ready_home_admission(
                    &session,
                    &observation,
                    &profile,
                    connection_epoch,
                    now,
                    home_generation,
                );
            }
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
    operation: u64,
) -> Option<HomeAdmission> {
    if !matches!(
        session.state(),
        SessionState::Ready | SessionState::Complete
    ) {
        return None;
    }
    let coordinates = session.latest_coordinates()?;
    if !coordinates.idle || now.checked_sub(coordinates.observed_ms)? > 2_000 {
        return None;
    }
    let mut admission = observation.home_admission(profile, epoch).ok()?;
    admission.operation = operation;
    Some(admission)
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
            // The final status byte can land exactly at the end of a read.
            // Drain queued faults before transferring the position proof.
            let now = environment.clock.elapsed().as_millis() as u64;
            let drained = if session.console_evidence().len() > baseline {
                session
                    .poll_input(transport, now)
                    .map_err(PositionReadFailure::Unavailable)?
            } else {
                session
                    .poll_transport(transport, now)
                    .map_err(PositionReadFailure::Unavailable)?;
                false
            };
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
            if drained && session.response_boundary() {
                if session.ambiguous_position_tail() {
                    return Err(PositionReadFailure::Unavailable(Cause::communication(
                        "Unexpected separator after controller position; reconnect before continuing".into(),
                        super::CommunicationIssue::UnrecognizedResponse,
                    )));
                }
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
    environment
        .controls
        .plane
        .validate_write(action, admission, &powered.controller)
        .map_err(|message| OriginFailure {
            message: message.into(),
            uncertain: false,
        })?;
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
    sequence: Option<&origin_macro::Sequence>,
    communication: &communication::Watch,
) {
    if let Some(evidence) = evidence {
        if evidence.communication_issue != Some(super::CommunicationIssue::DriverStalled) {
            communication.retain_cause(&evidence.cause);
        }
        let mut cause = session.fault_cause().unwrap_or_else(|| Cause {
            text: evidence.cause.clone(),
            code: evidence.code,
            communication_issue: evidence.communication_issue,
        });
        if let Some(steps) = sequence {
            steps.annotate_rejection(&mut cause, session);
        }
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
mod tests;

#[cfg(test)]
#[path = "runtime_regression_tests.rs"]
mod audit_regression;

#[cfg(test)]
#[path = "runtime_bench_tests.rs"]
mod reliability_bench;

#[cfg(test)]
#[path = "runtime_startup548_tests.rs"]
mod startup548_tests;
