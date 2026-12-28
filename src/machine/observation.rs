//! Typed, read-only GRBL controller observation.
//!
//! This module deliberately owns no transport, thread, profile mutation, or
//! execution bytes. The runtime drives the state machine with partial writes and
//! fragmented reads, then evaluates the completed facts against a local profile.

use super::controller_text::Residue;
use super::{
    firmware::ExtendedFamily, ControllerDialect, FirmwareExpectation, HomingAssumption,
    MachineProfile,
};
use std::collections::BTreeMap;

#[path = "observation_feedback.rs"]
mod feedback;

const MAX_LINE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservationKind {
    Build,
    Settings,
    Spindle,
    Configuration,
    Parser,
    Offsets,
    Startup,
    Status,
}

impl ObservationKind {
    pub(crate) fn command(self) -> &'static str {
        match self {
            Self::Build => "$I\n",
            Self::Settings => "$$\n",
            Self::Spindle => "$SPINDLESH\n",
            Self::Configuration => "$CD\n",
            Self::Parser => "$G\n",
            Self::Offsets => "$#\n",
            Self::Startup => "$N\n",
            Self::Status => "?",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OffsetRecord {
    G54,
    G92,
    #[serde(rename = "TLO")]
    Tlo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OffsetAxis {
    X,
    Y,
    Z,
}

impl OffsetAxis {
    const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WorkOffsetFailure {
    Missing,
    InvalidStatus,
    ConnectionLost,
    Prerequisites,
    Conflict(OffsetAxis),
}

#[derive(Clone, Copy, Debug)]
struct PartialG54 {
    axes: [Option<f64>; 3],
    missing: OffsetAxis,
}

impl PartialG54 {
    fn parse(value: &str) -> Option<Self> {
        let mut fields = value.split(',');
        let mut axes = [None; 3];
        let mut missing = None;
        for (slot, axis) in axes.iter_mut().zip(OffsetAxis::ALL) {
            let n = fields.next()?.parse::<f64>().ok()?;
            if n.is_finite() {
                *slot = Some(n);
            } else if !n.is_nan() || missing.replace(axis).is_some() {
                return None;
            }
        }
        if fields.next().is_some() {
            return None;
        }
        Some(Self {
            axes,
            missing: missing?,
        })
    }

    fn failure(self, reason: WorkOffsetFailure) -> ReadinessBlocker {
        ReadinessBlocker::UnverifiedWorkOffset {
            axis: self.missing,
            reason,
        }
    }

    fn reconcile(self, mut wco: [f64; 3]) -> Result<[f64; 3], ReadinessBlocker> {
        for (i, known) in self.axes.into_iter().enumerate() {
            if let Some(known) = known {
                if (wco[i] - known).abs() > super::coordinates::BASIS_AGREEMENT_EPSILON_MM {
                    return Err(self.failure(WorkOffsetFailure::Conflict(OffsetAxis::ALL[i])));
                }
                wco[i] = known;
            }
        }
        Ok(wco)
    }
}

enum OffsetRecordError {
    Malformed(String),
    NonFinite(OffsetAxis),
}

impl From<&str> for OffsetRecordError {
    fn from(message: &str) -> Self {
        Self::Malformed(message.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildObservation {
    pub vendor_notice: Option<String>,
    pub version: String,
    pub creality_build: Option<String>,
    pub grblhal_xyz: bool,
    pub fluidnc_laser: bool,
    pub options: String,
    pub planner_blocks: Option<u32>,
    pub rx_buffer_bytes: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsObservation {
    pub report_inches: bool,
    pub homing_enabled: bool,
    pub spindle_max: u32,
    pub spindle_min: u32,
    pub laser_mode: bool,
    pub xy_steps_per_mm: Option<[f64; 2]>,
}

impl SettingsObservation {
    pub(crate) fn frame_position_tolerance_um(&self) -> [u32; 2] {
        self.xy_steps_per_mm.map_or([0; 2], |steps| {
            steps.map(|steps| (500.0 / steps + 1.0).ceil() as u32)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedControllerState {
    Idle,
    Alarm,
}

impl std::fmt::Display for ObservedControllerState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Idle => "Idle",
            Self::Alarm => "Alarm",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeAdmission {
    pub(crate) operation: u64,
    pub(crate) connection_epoch: u64,
    pub(crate) profile_id: String,
    pub(crate) observed_state: ObservedControllerState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParserObservation {
    pub modes: Vec<String>,
}

impl ParserObservation {
    fn contains(&self, mode: &str) -> bool {
        self.modes.iter().any(|candidate| candidate == mode)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoordinateBasisObservation {
    /// Effective G54, which can be verified from live status when parameters are damaged.
    pub g54_mm: [f64; 3],
    pub recovered_axis: Option<OffsetAxis>,
    pub g92_mm: [f64; 3],
    pub tlo_mm: f64,
}

impl CoordinateBasisObservation {
    pub fn wco_mm(self) -> [f64; 3] {
        [
            self.g54_mm[0] + self.g92_mm[0],
            self.g54_mm[1] + self.g92_mm[1],
            self.g54_mm[2] + self.g92_mm[2] + self.tlo_mm,
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ControllerObservation {
    pub connection_epoch: u64,
    pub banner_version: String,
    pub build: BuildObservation,
    pub settings: SettingsObservation,
    pub parser: ParserObservation,
    pub coordinate_basis: CoordinateBasisObservation,
    pub controller_state: ObservedControllerState,
    pub completed_at_ms: u64,
    pub(super) double_crlf: bool,
    pub(super) cv50_g54_status: Option<Box<str>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PoweredControllerProof {
    pub(crate) controller: ControllerObservation,
    pub(crate) g92_offset_mm: [f64; 3],
    pub(crate) startup_blocks: [String; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadinessBlocker {
    Toocaa {
        query: Option<ObservationKind>,
        fault: super::ToocaaFault,
    },
    Incomplete(ObservationKind),
    UnsupportedBuild {
        observed: String,
    },
    SpindleMaxMismatch {
        profile: u32,
        controller: u32,
    },
    NonZeroSpindleMinimum {
        observed: u32,
    },
    LaserModeDisabled,
    HomingDisabled,
    HomingProfileNotConfigured,
    ManualPositioningRequired {
        controller: String,
    },
    LaserPowerNotZero,
    NonZeroG92Offset,
    StartupBlockConfigured {
        index: u8,
    },
    ReportUnitsInches,
    ParserModeMismatch {
        expected: String,
    },
    NotIdle {
        observed: String,
    },
    ReceiveCapacityTooSmall {
        observed: u32,
    },
    StaleConnection,
    ProfileChanged,
    UnverifiedWorkOffset {
        axis: OffsetAxis,
        reason: WorkOffsetFailure,
    },
    NonFiniteOffset {
        offset: OffsetRecord,
        axis: OffsetAxis,
    },
    MalformedResponse {
        query: ObservationKind,
        detail: String,
    },
    CommunicationFailure {
        query: ObservationKind,
        issue: super::CommunicationIssue,
        detail: String,
    },
    TimedOut {
        query: ObservationKind,
    },
}

impl std::fmt::Display for ReadinessBlocker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Toocaa { query, fault } => match query {
                Some(kind) => write!(formatter, "{fault} during {}", kind.command().trim_end()),
                None => write!(formatter, "{fault} outside a GRBL query"),
            },
            Self::Incomplete(kind) => {
                write!(formatter, "Controller {kind:?} observation is incomplete")
            }
            Self::UnsupportedBuild { observed } => {
                write!(formatter, "Unsupported controller build: {observed}")
            }
            Self::SpindleMaxMismatch {
                profile,
                controller,
            } => write!(
                formatter,
                "Controller $30 is {controller}, but the selected profile uses S{profile}"
            ),
            Self::NonZeroSpindleMinimum { observed } => {
                write!(formatter, "Controller $31 must be 0, not {observed}")
            }
            Self::LaserModeDisabled => {
                write!(formatter, "Controller laser mode $32 must be enabled")
            }
            Self::HomingDisabled => {
                write!(formatter, "Controller homing setting $22 must be enabled")
            }
            Self::HomingProfileNotConfigured => write!(
                formatter,
                "The selected device profile does not declare controller-configured homing"
            ),
            Self::ManualPositioningRequired { controller } => write!(
                formatter,
                "Detected {controller} requires manual positioning with controller homing disabled"
            ),
            Self::LaserPowerNotZero => write!(
                formatter,
                "Controller parser spindle power must be exactly S0 before Home"
            ),
            Self::NonZeroG92Offset => {
                formatter.write_str("Controller G92 offsets must be exactly zero")
            }
            Self::StartupBlockConfigured { index } => {
                write!(
                    formatter,
                    "Controller startup block $N{index} must be empty"
                )
            }
            Self::ReportUnitsInches => {
                write!(formatter, "Controller report-units setting $13 must be 0")
            }
            Self::ParserModeMismatch { expected } => {
                write!(
                    formatter,
                    "Controller parser is not in required mode {expected}"
                )
            }
            Self::NotIdle { observed } => write!(formatter, "Controller is {observed}, not Idle"),
            Self::ReceiveCapacityTooSmall { observed } => write!(
                formatter,
                "Controller reports only {observed} receive-buffer bytes; 127 are required"
            ),
            Self::StaleConnection => write!(
                formatter,
                "Controller observation belongs to an old connection"
            ),
            Self::ProfileChanged => write!(
                formatter,
                "Selected device profile changed after observation"
            ),
            Self::UnverifiedWorkOffset { axis, reason } => {
                write!(formatter, "G54 axis {axis:?} is non-finite: ")?;
                match reason {
                    WorkOffsetFailure::ConnectionLost => {
                        formatter.write_str("connection lost before WCO confirmation")
                    }
                    WorkOffsetFailure::Missing => formatter.write_str("no fresh WCO received"),
                    WorkOffsetFailure::InvalidStatus => {
                        formatter.write_str("invalid coordinate status")
                    }
                    WorkOffsetFailure::Prerequisites => {
                        formatter.write_str("G54, zero G92/TLO and millimetres are required")
                    }
                    WorkOffsetFailure::Conflict(axis) => {
                        write!(formatter, "WCO disagrees on axis {axis:?}")
                    }
                }
            }
            Self::NonFiniteOffset { offset, axis } => write!(
                formatter,
                "Malformed Offsets observation: {offset:?} axis {axis:?} must be finite"
            ),
            Self::MalformedResponse { query, detail }
            | Self::CommunicationFailure { query, detail, .. } => {
                write!(formatter, "Malformed {query:?} observation: {detail}")
            }
            Self::TimedOut { query } => {
                write!(formatter, "Controller {query:?} observation timed out")
            }
        }
    }
}

impl ReadinessBlocker {
    pub(crate) fn communication_issue(&self) -> Option<super::CommunicationIssue> {
        match self {
            Self::CommunicationFailure { issue, .. } => Some(*issue),
            Self::TimedOut { query } => Some(super::CommunicationIssue::ObservationTimeout(*query)),
            _ => None,
        }
    }

    pub(super) fn from_poll_error(query: ObservationKind, cause: super::cause::Cause) -> Self {
        match cause.communication_issue {
            Some(issue) => Self::CommunicationFailure {
                query,
                issue,
                detail: cause.text,
            },
            _ => Self::MalformedResponse {
                query,
                detail: cause.text,
            },
        }
    }
}

impl ControllerObservation {
    /// Recognized protocol identity only; all readiness guards remain separate.
    pub fn detected_firmware(&self) -> Option<ControllerDialect> {
        super::firmware::identify(&self.banner_version, &self.build)
    }

    fn firmware_blocker(&self, profile: &MachineProfile) -> Option<ReadinessBlocker> {
        let expected = profile.firmware_expectation();
        let unsupported = || ReadinessBlocker::UnsupportedBuild {
            observed: self
                .build
                .creality_build
                .clone()
                .unwrap_or_else(|| self.build.version.clone()),
        };
        let Some(dialect) = self.detected_firmware().filter(|&d| expected.accepts(d)) else {
            return Some(unsupported());
        };
        let family = dialect.spec().manual_only?;
        if profile.homing == HomingAssumption::Manual && !self.settings.homing_enabled {
            return None;
        }
        Some(if expected == FirmwareExpectation::Automatic {
            ReadinessBlocker::ManualPositioningRequired {
                controller: family.name().into(),
            }
        } else {
            unsupported()
        })
    }

    pub fn blockers(
        &self,
        profile: &MachineProfile,
        connection_epoch: u64,
    ) -> Vec<ReadinessBlocker> {
        let mut blockers = Vec::new();
        if self.connection_epoch != connection_epoch {
            blockers.push(ReadinessBlocker::StaleConnection);
        }
        if let Some(blocker) = self.firmware_blocker(profile) {
            blockers.push(blocker);
        }
        if self.settings.spindle_max != profile.s_max {
            blockers.push(ReadinessBlocker::SpindleMaxMismatch {
                profile: profile.s_max,
                controller: self.settings.spindle_max,
            });
        }
        if self.settings.spindle_min != 0 {
            blockers.push(ReadinessBlocker::NonZeroSpindleMinimum {
                observed: self.settings.spindle_min,
            });
        }
        if !self.settings.laser_mode {
            blockers.push(ReadinessBlocker::LaserModeDisabled);
        }
        if self.settings.report_inches {
            blockers.push(ReadinessBlocker::ReportUnitsInches);
        }
        if self.coordinate_basis.g92_mm[0] != 0.0 || self.coordinate_basis.g92_mm[1] != 0.0 {
            blockers.push(ReadinessBlocker::NonZeroG92Offset);
        }
        for expected in ["G54", "G17", "G21", "G90", "G94", "M5"] {
            if !self.parser.contains(expected) {
                blockers.push(ReadinessBlocker::ParserModeMismatch {
                    expected: expected.into(),
                });
            }
        }
        if self.controller_state != ObservedControllerState::Idle {
            blockers.push(ReadinessBlocker::NotIdle {
                observed: self.controller_state.to_string(),
            });
        }
        if !self.build.fluidnc_laser && self.build.rx_buffer_bytes.is_none_or(|bytes| bytes < 127) {
            blockers.push(ReadinessBlocker::ReceiveCapacityTooSmall {
                observed: self.build.rx_buffer_bytes.unwrap_or(0),
            });
        }
        blockers
    }

    pub fn home_admission(
        &self,
        profile: &MachineProfile,
        connection_epoch: u64,
    ) -> Result<HomeAdmission, Vec<ReadinessBlocker>> {
        let mut blockers = self.blockers_without_state(profile, connection_epoch);
        if profile.homing != HomingAssumption::ControllerConfigured
            || profile.coordinate_mode == super::CoordinateMode::ManualPositioning
        {
            blockers.push(ReadinessBlocker::HomingProfileNotConfigured);
        }
        if !self.settings.homing_enabled {
            blockers.push(ReadinessBlocker::HomingDisabled);
        }
        if !self.parser.contains("S0") {
            blockers.push(ReadinessBlocker::LaserPowerNotZero);
        }
        if blockers.is_empty() {
            Ok(HomeAdmission {
                operation: 0,
                connection_epoch,
                profile_id: profile.id.clone(),
                observed_state: self.controller_state,
            })
        } else {
            Err(blockers)
        }
    }

    fn blockers_without_state(
        &self,
        profile: &MachineProfile,
        connection_epoch: u64,
    ) -> Vec<ReadinessBlocker> {
        self.blockers(profile, connection_epoch)
            .into_iter()
            .filter(|blocker| !matches!(blocker, ReadinessBlocker::NotIdle { .. }))
            .collect()
    }
}

impl PoweredControllerProof {
    pub fn blockers(
        &self,
        profile: &MachineProfile,
        connection_epoch: u64,
    ) -> Vec<ReadinessBlocker> {
        let mut blockers = self.controller.blockers(profile, connection_epoch);
        if !self.controller.parser.contains("S0") {
            blockers.push(ReadinessBlocker::LaserPowerNotZero);
        }
        if self.g92_offset_mm != [0.0; 3] && !blockers.contains(&ReadinessBlocker::NonZeroG92Offset)
        {
            blockers.push(ReadinessBlocker::NonZeroG92Offset);
        }
        for (index, block) in self.startup_blocks.iter().enumerate() {
            if !block.is_empty() {
                blockers.push(ReadinessBlocker::StartupBlockConfigured { index: index as u8 });
            }
        }
        blockers
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Banner,
    Query(ObservationKind),
    StartupStatus,
    StartupHoming,
    WaitWorkOffsetPoll,
    Status,
    Complete,
}

#[derive(Clone, Debug)]
struct PendingWrite {
    bytes: &'static [u8],
    written: usize,
}

const HOME_POLL_MS: u64 = 250;
const OFFSET_ACK_WAIT_MS: u64 = 500;
const OFFSET_RETRY_DELAY_MS: u64 = 400;
pub(super) const WORK_OFFSET_POLL_MS: u64 = 125;
pub(super) const CV50_WORK_OFFSET_POLLS: u8 = 30;
pub(super) const WORK_OFFSET_POLLS: u8 = 12;

#[derive(Clone, Debug, Default)]
enum OffsetRetry {
    #[default]
    Available,
    AwaitingAck(ReadinessBlocker, Option<u64>),
    Waiting(ReadinessBlocker, Option<u64>),
    Used,
}

// Learn wire framing from consecutive solicited acknowledgements only.
// A single extra CR may be the first byte of a restart, not a terminator.
#[derive(Clone, Debug, Default)]
struct AckEndings {
    crs: u8,
    doubled: u8,
    mixed: bool,
}

impl AckEndings {
    fn feed(&mut self, byte: u8, record: &[u8]) {
        if self.crs > 0 {
            match (self.crs, byte) {
                (1, b'\r') => {
                    self.crs = 2;
                    return;
                }
                (2, b'\n') => self.doubled = self.doubled.saturating_add(1),
                _ => self.mixed = true,
            }
            self.crs = 0;
        } else if record == b"ok" && matches!(byte, b'\r' | b'\n') {
            if byte == b'\r' {
                self.crs = 1;
            } else {
                self.mixed = true;
            }
        }
    }

    fn double_crlf(&self) -> bool {
        self.doubled >= 2 && !self.mixed && self.crs == 0
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ObservationSession {
    ack_endings: AckEndings,
    pub(super) guided_read: Option<(String, String)>,
    machine_notice: bool,
    vendor_notice: Option<String>,
    pub(super) diagnostic_cursor: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    phase: Phase,
    pending: Option<PendingWrite>,
    receive: Vec<u8>,
    banner: Option<String>,
    version: Option<String>,
    creality_build: Option<String>,
    options: Option<String>,
    extended_banner: Option<ExtendedFamily>,
    extended_build: Option<ExtendedFamily>,
    allow_fluidnc_laser: bool,
    fluidnc_laser: bool,
    fluidnc_config: super::fluidnc::LaserConfiguration,
    allow_grblhal_xyz: bool,
    grblhal_xyz: bool,
    axes: Option<String>,
    realtime_options: Option<String>,
    spindle_range: Option<[u32; 2]>,
    settings: BTreeMap<u32, String>,
    parser: Option<Vec<String>>,
    powered: bool,
    g54_offset_mm: Option<[f64; 3]>,
    g92_offset_mm: Option<[f64; 3]>,
    tlo_mm: Option<f64>,
    startup_blocks: BTreeMap<u8, String>,
    state: Option<String>,
    failure: Option<ReadinessBlocker>,
    expected_firmware: Option<ControllerDialect>,
    initial_retry_enabled: bool,
    late_initial_banner: bool,
    startup_retry_due_ms: Option<u64>,
    startup_retry_used: bool,
    build_response_started: bool,
    offset_retry: OffsetRetry,
    home_poll_due_ms: Option<u64>,
    startup_home_reported: bool,
    startup_locked: bool,
    home_reply_pending: bool,
    partial_g54: Option<PartialG54>,
    cv50_g54_status: Option<Box<str>>,
    wco_probes: u8,
    wco_poll_due_ms: Option<u64>,
    /// Remaining restart text allowed before identity, after a soft reset.
    restart: Option<Residue>,
    discarding_record: bool,
}

#[derive(Clone, Debug)]
// The runtime observation driver rechecks this typed session. Keeping it
// private prevents ordinary readiness from accidentally claiming powered proof.
pub(crate) struct PoweredObservationSession(ObservationSession);

impl PoweredObservationSession {
    #[cfg(test)] // the runtime only rechecks a session; tests start one
    pub(crate) fn initial() -> Self {
        let mut session = ObservationSession::initial();
        session.powered = true;
        Self(session)
    }

    pub(crate) fn recheck(previous: &ControllerObservation) -> Self {
        let mut session = ObservationSession::recheck(previous);
        session.powered = true;
        Self(session)
    }

    pub(crate) fn current_kind(&self) -> ObservationKind {
        self.0.current_kind()
    }

    pub(crate) fn next_write(&self) -> Option<&[u8]> {
        self.0.next_write()
    }

    pub(crate) fn written(&mut self, count: usize) -> Result<(), String> {
        self.0.written(count)
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.0.feed(bytes);
    }

    pub(crate) fn work_offset_tick(&mut self, elapsed_ms: u64) {
        self.0.work_offset_tick(elapsed_ms);
    }

    pub(super) fn cv50_work_offset_probes(&self) -> Option<u8> {
        self.0.cv50_work_offset_probes()
    }

    pub(crate) fn failure(&self) -> Option<&ReadinessBlocker> {
        self.0.failure()
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.0.is_complete()
    }

    pub(crate) fn finish(
        self,
        connection_epoch: u64,
        completed_at_ms: u64,
    ) -> Result<PoweredControllerProof, ReadinessBlocker> {
        self.0.finish_powered(connection_epoch, completed_at_ms)
    }
}

impl ObservationSession {
    pub(crate) fn initial() -> Self {
        Self {
            ack_endings: AckEndings::default(),
            guided_read: None,
            vendor_notice: None,
            machine_notice: false,
            diagnostic_cursor: None,
            phase: Phase::Banner,
            pending: None,
            receive: vec![],
            banner: None,
            version: None,
            creality_build: None,
            options: None,
            extended_banner: None,
            extended_build: None,
            allow_fluidnc_laser: false,
            fluidnc_laser: false,
            fluidnc_config: super::fluidnc::LaserConfiguration::default(),
            allow_grblhal_xyz: false,
            grblhal_xyz: false,
            axes: None,
            realtime_options: None,
            spindle_range: None,
            settings: BTreeMap::new(),
            parser: None,
            powered: false,
            g54_offset_mm: None,
            g92_offset_mm: None,
            tlo_mm: None,
            startup_blocks: BTreeMap::new(),
            state: None,
            failure: None,
            expected_firmware: None,
            initial_retry_enabled: false,
            late_initial_banner: false,
            startup_retry_due_ms: None,
            startup_retry_used: false,
            build_response_started: false,
            offset_retry: OffsetRetry::default(),
            home_poll_due_ms: None,
            startup_home_reported: false,
            startup_locked: false,
            home_reply_pending: false,
            partial_g54: None,
            cv50_g54_status: None,
            wco_probes: 0,
            wco_poll_due_ms: None,
            restart: None,
            discarding_record: false,
        }
    }

    pub(super) fn parameter_values(&self) -> &BTreeMap<u32, String> {
        &self.settings
    }

    pub(crate) fn for_profile(profile: &MachineProfile) -> Self {
        let mut session = Self::initial();
        let expected = profile.firmware_expectation();
        session.allow_fluidnc_laser = expected.accepts(ControllerDialect::FluidNcLaser);
        session.allow_grblhal_xyz = expected.accepts(ControllerDialect::GrblHalXyz);
        session
    }

    pub(crate) fn recheck(previous: &ControllerObservation) -> Self {
        let mut session = Self::initial();
        session.banner = Some(previous.banner_version.clone());
        session.allow_fluidnc_laser = previous.build.fluidnc_laser;
        session.allow_grblhal_xyz = previous.build.grblhal_xyz;
        session.expected_firmware = previous.detected_firmware();
        session.begin_query(ObservationKind::Build);
        session
    }

    /// This session reads a controller that was just reset: unusable text may
    /// precede the identity reply.
    pub(crate) fn after_reset(mut self) -> Self {
        self.restart = Some(Residue::default());
        self
    }

    fn before_identity_after_reset(&self) -> bool {
        self.restart.is_some()
            && !self.build_response_started
            && matches!(
                self.phase,
                Phase::Banner | Phase::Query(ObservationKind::Build)
            )
    }

    fn discard_restart_residue(&mut self) {
        if !self.restart.as_mut().is_some_and(Residue::admit) {
            self.fail("Controller sent too much unrecognized text after reset");
        }
    }

    pub(crate) fn has_startup_identity(&self) -> bool {
        self.banner.is_some()
            || self.extended_banner.is_some()
            || self.version.is_some()
            || self.options.is_some()
            || self.extended_build.is_some()
    }

    pub(crate) fn enable_initial_retry(&mut self) {
        self.initial_retry_enabled = true;
        // Opening the port can restart the board: allow the same bounded
        // boot text before identity as after a soft reset.
        self.restart.get_or_insert_with(Residue::default);
    }

    /// Only the initial connection driver opts into this bounded grace. The
    /// pending write remains authoritative: never splice two query suffixes.
    pub(crate) fn startup_tick(&mut self, elapsed_ms: u64) {
        if !self.initial_retry_enabled
            || self.startup_retry_used
            || self.build_response_started
            || self.phase != Phase::Query(ObservationKind::Build)
            || self.failure.is_some()
        {
            return;
        }
        if self.late_initial_banner {
            let due = *self
                .startup_retry_due_ms
                .get_or_insert(elapsed_ms.saturating_add(400));
            if elapsed_ms >= due && self.pending.is_none() {
                self.startup_retry_used = true;
                self.pending = Some(PendingWrite {
                    bytes: b"$I\n",
                    written: 0,
                });
            }
        }
    }

    pub(crate) fn offset_retry_tick(&mut self, elapsed_ms: u64) {
        match &mut self.offset_retry {
            OffsetRetry::AwaitingAck(blocker, deadline) => {
                let due = *deadline.get_or_insert(elapsed_ms.saturating_add(OFFSET_ACK_WAIT_MS));
                if elapsed_ms >= due {
                    self.failure = Some(blocker.clone());
                }
            }
            OffsetRetry::Waiting(blocker, deadline) => {
                let due = *deadline.get_or_insert(elapsed_ms.saturating_add(OFFSET_RETRY_DELAY_MS));
                if elapsed_ms >= due {
                    // An incomplete record could otherwise be attributed to the next query.
                    if !self.receive.is_empty() {
                        self.failure = Some(blocker.clone());
                        return;
                    }
                    self.offset_retry = OffsetRetry::Used;
                    self.g54_offset_mm = None;
                    self.g92_offset_mm = None;
                    self.tlo_mm = None;
                    self.begin_query(ObservationKind::Offsets);
                }
            }
            OffsetRetry::Available | OffsetRetry::Used => {}
        }
    }

    pub(crate) fn take_home_reply(&mut self) -> bool {
        std::mem::take(&mut self.home_reply_pending)
    }

    pub(crate) fn startup_homing_tick(&mut self, elapsed_ms: u64) {
        if self.phase == Phase::StartupHoming {
            let due = *self
                .home_poll_due_ms
                .get_or_insert(elapsed_ms.saturating_add(HOME_POLL_MS));
            if elapsed_ms >= due && self.receive.is_empty() {
                self.begin_startup_status();
            }
        }
    }

    pub(crate) fn work_offset_tick(&mut self, elapsed_ms: u64) {
        if self.phase == Phase::WaitWorkOffsetPoll && self.receive.is_empty() {
            let due = *self
                .wco_poll_due_ms
                .get_or_insert(elapsed_ms.saturating_add(WORK_OFFSET_POLL_MS));
            if elapsed_ms >= due {
                self.begin_status();
            }
        }
    }

    fn is_initial_falcon(&self) -> bool {
        use super::firmware::GrblRelease;
        self.initial_retry_enabled
            && self.creality_build.is_some()
            && self.version.as_deref().and_then(GrblRelease::from_report) == Some(GrblRelease::V11f)
    }

    pub(crate) fn link_loss_blocker(&self) -> ReadinessBlocker {
        self.partial_g54
            .map_or(ReadinessBlocker::StaleConnection, |p| {
                p.failure(WorkOffsetFailure::ConnectionLost)
            })
    }

    pub(crate) fn pending_offset_failure(&self) -> Option<ReadinessBlocker> {
        match &self.offset_retry {
            OffsetRetry::AwaitingAck(blocker, _) | OffsetRetry::Waiting(blocker, _) => {
                Some(blocker.clone())
            }
            OffsetRetry::Available | OffsetRetry::Used => self
                .partial_g54
                .map(|p| p.failure(WorkOffsetFailure::Missing)),
        }
    }

    pub(crate) fn probe_running_controller(&mut self) {
        if self.phase == Phase::Banner {
            self.begin_query(ObservationKind::Build);
        }
    }

    pub(crate) fn current_kind(&self) -> ObservationKind {
        match self.phase {
            Phase::Banner | Phase::Query(ObservationKind::Build) => ObservationKind::Build,
            Phase::Query(kind) => kind,
            Phase::StartupStatus
            | Phase::StartupHoming
            | Phase::WaitWorkOffsetPoll
            | Phase::Status
            | Phase::Complete => ObservationKind::Status,
        }
    }

    pub(crate) fn next_write(&self) -> Option<&[u8]> {
        let pending = self.pending.as_ref()?;
        // Do not splice a new request into an unfinished incoming record.
        if self.failure.is_some() || self.discarding_record || !self.receive.is_empty() {
            return None;
        }
        Some(&pending.bytes[pending.written..])
    }

    pub(crate) fn written(&mut self, count: usize) -> Result<(), String> {
        if !self.receive.is_empty() || self.discarding_record {
            return Err("Cannot write across a partial observation record".into());
        }
        let pending = self
            .pending
            .as_mut()
            .ok_or("No controller observation write is pending")?;
        let remaining = pending.bytes.len().saturating_sub(pending.written);
        if count == 0 || count > remaining {
            return Err("Invalid partial controller-observation write progress".into());
        }
        pending.written += count;
        if pending.written == pending.bytes.len() {
            self.pending = None;
        }
        Ok(())
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        if self.failure.is_some() {
            return;
        }
        for (index, &byte) in bytes.iter().enumerate() {
            self.ack_endings.feed(byte, &self.receive);
            if let Some(cursor) = &self.diagnostic_cursor {
                cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if matches!(byte, b'\r' | b'\n') {
                if std::mem::take(&mut self.discarding_record) {
                    self.discard_restart_residue();
                    if self.failure.is_some() {
                        return;
                    }
                    continue;
                }
                if self.receive.is_empty() {
                    continue;
                }
                let line = match std::str::from_utf8(&self.receive) {
                    Ok(line) if line.is_ascii() => line.to_owned(),
                    _ => {
                        self.fail("Controller returned non-ASCII observation data");
                        return;
                    }
                };
                self.receive.clear();
                self.line(&line);
                // NotIdle hands the port to an owner that can recheck later.
                // Do not discard an interlock already read past that boundary.
                if matches!(self.failure, Some(ReadinessBlocker::NotIdle { .. })) {
                    let mut tail = super::toocaa::PassiveInput::default();
                    if let Err(fault) = tail.feed(&bytes[index + 1..]) {
                        self.extension_fault(fault);
                    } else if tail.partial() {
                        self.extension_fault(super::ToocaaFault::Invalid);
                    }
                }
                if self.failure.is_some() {
                    return;
                }
            } else if self.discarding_record {
                continue;
            } else if (!(32..=126).contains(&byte) || self.receive.len() >= MAX_LINE)
                && super::toocaa::prefix(&self.receive)
            {
                self.extension_fault(super::ToocaaFault::Invalid);
                return;
            } else if (!(32..=126).contains(&byte) || self.receive.len() >= MAX_LINE)
                && self.before_identity_after_reset()
            {
                self.receive.clear();
                self.discarding_record = true;
            } else if !(32..=126).contains(&byte) {
                let detail = format!("Controller returned an invalid observation control byte 0x{byte:02X} after {} bytes", self.receive.len());
                self.receive.clear();
                self.fail(&detail);
                return;
            } else {
                self.receive.push(byte);
                if self.receive.len() > MAX_LINE {
                    self.receive.clear();
                    self.fail("Controller observation line is too long");
                    return;
                }
            }
        }
    }

    fn extension_fault(&mut self, fault: super::ToocaaFault) {
        self.failure = Some(ReadinessBlocker::Toocaa {
            query: (self.phase != Phase::Banner).then(|| self.current_kind()),
            fault,
        });
    }

    fn line(&mut self, line: &str) {
        if let Some(event) = super::toocaa::classify(line) {
            if let super::toocaa::Event::Block(fault) = event {
                self.extension_fault(fault);
            }
            return;
        }
        let upstream = parse_banner(line);
        let extended = ExtendedFamily::from_banner(line);
        if upstream.is_some() || extended.is_some() {
            if self.phase != Phase::Banner
                && !(self.phase == Phase::Query(ObservationKind::Build)
                    && self.banner.is_none()
                    && self.extended_banner.is_none()
                    && self.version.is_none())
            {
                self.fail("Controller reset during observation");
                return;
            }
            if let Some(version) = &upstream {
                if super::firmware::GrblRelease::from_report(version).is_none() {
                    self.failure = Some(ReadinessBlocker::UnsupportedBuild {
                        observed: version.clone(),
                    });
                    return;
                }
            }
            self.late_initial_banner = self.initial_retry_enabled
                && self.phase == Phase::Query(ObservationKind::Build)
                && self.pending.is_none()
                && !self.build_response_started;
            self.banner = upstream;
            self.extended_banner = extended;
            // Feeding a delayed banner never rewinds a partial probe. Only the
            // initial driver may arm one timed retry after this first banner.
            if self.phase == Phase::Banner {
                self.begin_query(ObservationKind::Build);
            }
            return;
        }
        if self.before_identity_after_reset()
            && !line.starts_with(['[', '<'])
            && line != "ok"
            && !line.starts_with("error:")
            && !line.starts_with("ALARM:")
        {
            self.discard_restart_residue();
            return;
        }
        if line.starts_with("ALARM:") || line.starts_with("error:") {
            self.fail(line);
            return;
        }
        if line.contains("[MSG:") {
            self.feedback(line);
            if self.failure.is_none()
                && self.phase == Phase::Query(ObservationKind::Build)
                && self.pending.is_none()
                && self.version.is_some()
                && line
                    .strip_prefix("[MSG:Using machine:")
                    .and_then(|v| v.strip_suffix(']'))
                    .is_some_and(|s| !s.trim().is_empty())
            {
                self.machine_notice = true;
            }
            return;
        }
        if line.starts_with('<') {
            self.status_report(line);
            return;
        }
        if self.phase == Phase::Query(ObservationKind::Offsets) {
            match &self.offset_retry {
                OffsetRetry::AwaitingAck(blocker, _) => {
                    if line == "ok" {
                        self.offset_retry = OffsetRetry::Waiting(blocker.clone(), None);
                    } else if !feedback::offset_metadata(line, false)
                        && !line.starts_with("[G92:")
                        && !line.starts_with("[TLO:")
                    {
                        self.failure = Some(blocker.clone());
                    }
                    return;
                }
                OffsetRetry::Waiting(blocker, _) => {
                    self.failure = Some(blocker.clone());
                    return;
                }
                _ => {}
            }
        }
        let Phase::Query(kind) = self.phase else {
            // No other phase can consume a command acknowledgement or payload.
            if self.phase != Phase::Banner || line == "ok" || line.starts_with(['[', '$']) {
                self.fail("Unexpected record outside a controller query");
            }
            return;
        };
        if let Some(pending) = &self.pending {
            // A late reply to the completed first probe cancels an unsent retry.
            if kind == ObservationKind::Build && self.startup_retry_used && pending.written == 0 {
                self.pending = None;
            } else {
                self.fail("Controller replied before the query was fully written");
                return;
            }
        }
        if kind == ObservationKind::Build {
            self.build_response_started = true;
        }
        if line == "ok" {
            if let Err(detail) = self.finish_query(kind) {
                self.failure = Some(ReadinessBlocker::MalformedResponse {
                    query: kind,
                    detail,
                });
            }
        } else if kind == ObservationKind::Offsets {
            if let Err(blocker) = self.query_offset_record(line) {
                let recoverable = self.is_initial_falcon()
                    && self.pending.is_none()
                    && matches!(self.offset_retry, OffsetRetry::Available)
                    && matches!(blocker, ReadinessBlocker::NonFiniteOffset { .. });
                if recoverable {
                    self.offset_retry = OffsetRetry::AwaitingAck(blocker, None);
                } else {
                    self.failure = Some(blocker);
                }
            }
        } else if let Err(detail) = self.query_record(kind, line) {
            self.failure = Some(ReadinessBlocker::MalformedResponse {
                query: kind,
                detail,
            });
        }
    }

    fn confirm_partial_g54(&mut self, line: &str) {
        let partial = self.partial_g54.expect("partial G54 observation");
        let cv50 = self.cv50_has_damaged_g54(partial);
        let poll_limit = if cv50 {
            CV50_WORK_OFFSET_POLLS
        } else {
            WORK_OFFSET_POLLS
        };
        match super::coordinates::fresh_idle_wco(line) {
            Ok(Some(wco)) => {
                let resolved = if cv50 {
                    // This build has returned a bad X and a conflicting finite Y
                    // in the same $# record. Use one complete live XYZ basis.
                    self.cv50_g54_status = Some(line.into());
                    Ok(wco)
                } else {
                    partial.reconcile(wco)
                };
                match resolved {
                    Ok(g54) => {
                        self.g54_offset_mm = Some(g54);
                        self.state = Some("Idle".into());
                        self.phase = Phase::Complete;
                    }
                    Err(blocker) => self.failure = Some(blocker),
                }
            }
            Ok(None) if self.wco_probes < poll_limit => {
                self.phase = Phase::WaitWorkOffsetPoll;
                self.wco_poll_due_ms = None;
            }
            Ok(None) => self.failure = Some(partial.failure(WorkOffsetFailure::Missing)),
            Err(_) => self.failure = Some(partial.failure(WorkOffsetFailure::InvalidStatus)),
        }
    }

    /// Probes sent so far while the wait for the CV50 periodic WCO is active.
    pub(super) fn cv50_work_offset_probes(&self) -> Option<u8> {
        self.waiting_for_intermittent_cv50_wco()
            .then_some(self.wco_probes)
    }

    fn waiting_for_intermittent_cv50_wco(&self) -> bool {
        // Extend the recheck budget only after receiving a valid Idle position
        // without WCO. Identity, ordinary queries and the first poll keep their deadline.
        (self.phase == Phase::WaitWorkOffsetPoll
            || (self.phase == Phase::Status && self.wco_probes > 1))
            && self
                .partial_g54
                .is_some_and(|partial| self.cv50_has_damaged_g54(partial))
    }

    fn cv50_has_damaged_g54(&self, partial: PartialG54) -> bool {
        use super::firmware::{GrblRelease, CV50_PRO_DAMAGED_G54_BUILD};

        partial.missing == OffsetAxis::X
            && self.creality_build.as_deref() == Some(CV50_PRO_DAMAGED_G54_BUILD)
            && self.version.as_deref() == Some("1.1f.20220810")
            && self.banner.as_deref().and_then(GrblRelease::from_report) == Some(GrblRelease::V11f)
    }

    fn query_record(&mut self, kind: ObservationKind, line: &str) -> Result<(), String> {
        if kind != ObservationKind::Configuration
            && line.starts_with('[')
            && feedback::bracketed(line).is_none()
        {
            return Err("Malformed controller record".into());
        }
        match kind {
            ObservationKind::Build => {
                if let Some(family) = ExtendedFamily::from_build_record(line) {
                    if self.extended_build.replace(family).is_some() {
                        return Err("duplicate or conflicting extended firmware identity".into());
                    }
                    // FluidNC identifies itself in VER. Keep the record for diagnostics.
                    if family == ExtendedFamily::FluidNc {
                        if self.version.replace(line.into()).is_some() {
                            return Err("duplicate [VER:] record".into());
                        }
                        if self.banner.is_none() {
                            self.banner = self.version.clone();
                        }
                    }
                    return Ok(());
                }
                if self.allow_grblhal_xyz {
                    for (prefix, slot) in [
                        ("[AXS:", &mut self.axes),
                        ("[NEWOPT:", &mut self.realtime_options),
                    ] {
                        if let Some(value) =
                            line.strip_prefix(prefix).and_then(|v| v.strip_suffix(']'))
                        {
                            if slot.replace(value.into()).is_some() {
                                return Err(format!("duplicate {prefix}] record"));
                            }
                            return Ok(());
                        }
                    }
                }
                if let Some(build) = super::firmware::creality_falcon2_pro_build(line) {
                    if self.creality_build.replace(build.into()).is_some() {
                        return Err("duplicate Creality build record".into());
                    }
                    return Ok(());
                }
                if let Some(value) = line.strip_prefix("[VER:").and_then(|v| v.strip_suffix(']')) {
                    if self
                        .version
                        .replace(value.split(':').next().unwrap_or_default().to_owned())
                        .is_some()
                    {
                        return Err("duplicate [VER:] record".into());
                    }
                    if self.banner.is_none() {
                        self.banner = self.version.clone();
                    }
                    return Ok(());
                }
                if let Some(value) = line.strip_prefix("[OPT:").and_then(|v| v.strip_suffix(']')) {
                    if self.options.replace(value.into()).is_some() {
                        return Err("duplicate [OPT:] record".into());
                    }
                    return Ok(());
                }
                if feedback::board_version(line) {
                    if self.vendor_notice.replace(line.to_owned()).is_some() {
                        return Err("duplicate board version".into());
                    }
                    return Ok(());
                }
                if feedback::build_metadata(line, self.extended_build.or(self.extended_banner)) {
                    return Ok(());
                }
                Err(format!("unexpected build record {line}"))
            }
            ObservationKind::Settings => {
                let Some(rest) = line.strip_prefix('$') else {
                    return Err(format!("unexpected settings record {line}"));
                };
                let Some((key, value)) = rest.split_once('=') else {
                    return Err("invalid setting record".into());
                };
                if !key.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("invalid setting number".into());
                }
                let key = key.parse::<u32>().map_err(|_| "invalid setting number")?;
                if !value.parse::<f64>().is_ok_and(f64::is_finite) {
                    return Err(format!("invalid value for ${key}"));
                }
                if self.settings.insert(key, value.into()).is_some() {
                    return Err(format!("duplicate setting ${key}"));
                }
                Ok(())
            }
            ObservationKind::Configuration if line.trim_start().starts_with('[') => {
                Err("Unexpected record in FluidNC configuration".into())
            }
            ObservationKind::Configuration => self.fluidnc_config.record(line),
            ObservationKind::Spindle => {
                let range = parse_grblhal_spindle(line)?;
                if self.spindle_range.replace(range).is_some() {
                    return Err("grblHAL XYZ requires exactly one spindle".into());
                }
                Ok(())
            }
            ObservationKind::Parser => {
                let Some(value) = line.strip_prefix("[GC:").and_then(|v| v.strip_suffix(']'))
                else {
                    return Err(format!("unexpected parser record {line}"));
                };
                let modes = value
                    .split_ascii_whitespace()
                    .map(|mode| {
                        if (self.grblhal_xyz && mode == "S0.")
                            || mode
                                .strip_prefix('S')
                                .is_some_and(|v| parse_whole_decimal_setting(v) == Ok(0))
                        {
                            "S0".into()
                        } else {
                            mode.into()
                        }
                    })
                    .collect::<Vec<_>>();
                let required_modes: &[&str] = if self.grblhal_xyz {
                    &["G40", "G49", "G50", "T0"]
                } else if self.fluidnc_laser {
                    &["T0"]
                } else {
                    &[]
                };
                for &required in required_modes {
                    if !modes.iter().any(|mode| mode == required) {
                        return Err(format!("The selected firmware profile requires {required}"));
                    }
                }
                if modes.is_empty() || self.parser.replace(modes).is_some() {
                    return Err("missing or duplicate [GC:] record".into());
                }
                Ok(())
            }
            ObservationKind::Offsets => unreachable!("Offsets have a typed record parser"),
            ObservationKind::Startup => {
                let Some(value) = line.strip_prefix("$N") else {
                    return Err(format!("unexpected startup-block record {line}"));
                };
                let Some((index, command)) = value.split_once('=') else {
                    return Err("invalid startup-block record".into());
                };
                let index = index
                    .parse::<u8>()
                    .map_err(|_| "invalid startup-block index")?;
                if index > 1 {
                    return Err("startup-block index must be 0 or 1".into());
                }
                if self.startup_blocks.insert(index, command.into()).is_some() {
                    return Err(format!("duplicate startup block $N{index}"));
                }
                Ok(())
            }
            ObservationKind::Status => Err("status is not an ordinary observation query".into()),
        }
    }

    fn query_offset_record(&mut self, line: &str) -> Result<(), ReadinessBlocker> {
        let malformed = |detail: String| ReadinessBlocker::MalformedResponse {
            query: ObservationKind::Offsets,
            detail,
        };
        let parse_triplet = |offset, value| {
            parse_coordinate_triplet(value).map_err(|error| match error {
                OffsetRecordError::Malformed(detail) => malformed(detail),
                OffsetRecordError::NonFinite(axis) => {
                    ReadinessBlocker::NonFiniteOffset { offset, axis }
                }
            })
        };
        if let Some(value) = line.strip_prefix("[G54:").and_then(|v| v.strip_suffix(']')) {
            if self.g54_offset_mm.is_some() || self.partial_g54.is_some() {
                return Err(malformed("duplicate [G54:] record".into()));
            }
            match parse_triplet(OffsetRecord::G54, value) {
                Ok(offset) => self.g54_offset_mm = Some(offset),
                Err(error) => {
                    // Preserve the initial Falcon retry for a transient bad read.
                    if self.is_initial_falcon()
                        && matches!(self.offset_retry, OffsetRetry::Available)
                    {
                        return Err(error);
                    }
                    self.partial_g54 = Some(PartialG54::parse(value).ok_or(error)?);
                }
            }
        } else if let Some(value) = line.strip_prefix("[G92:").and_then(|v| v.strip_suffix(']')) {
            let offset = parse_triplet(OffsetRecord::G92, value)?;
            if self.g92_offset_mm.replace(offset).is_some() {
                return Err(malformed("duplicate [G92:] record".into()));
            }
        } else if let Some(value) = line.strip_prefix("[TLO:").and_then(|v| v.strip_suffix(']')) {
            let tlo = if self.grblhal_xyz || self.fluidnc_laser {
                if parse_triplet(OffsetRecord::Tlo, value)? != [0.0; 3] {
                    return Err(malformed(
                        "The selected extended firmware profile requires zero tool-length offsets"
                            .into(),
                    ));
                }
                0.0
            } else {
                parse_finite_coordinate(value, "tool-length offset").map_err(malformed)?
            };
            if self.tlo_mm.replace(tlo).is_some() {
                return Err(malformed("duplicate [TLO:] record".into()));
            }
        } else if !feedback::offset_metadata(line, self.grblhal_xyz) {
            return Err(malformed(format!(
                "unexpected coordinate-offset record {line}"
            )));
        }
        Ok(())
    }

    fn finish_query(&mut self, kind: ObservationKind) -> Result<(), String> {
        match kind {
            ObservationKind::Build => {
                if let Some(family) = self.extended_build.or(self.extended_banner) {
                    if self.extended_build.is_some_and(|build| build != family)
                        || self.extended_banner.is_some_and(|banner| banner != family)
                        || self.creality_build.is_some()
                    {
                        return Err("conflicting controller family evidence".into());
                    }
                    if self.allow_fluidnc_laser
                        && self.extended_build == Some(ExtendedFamily::FluidNc)
                    {
                        self.fluidnc_laser = true;
                    } else if !(self.allow_grblhal_xyz
                        && self.extended_build == Some(ExtendedFamily::GrblHal))
                    {
                        self.failure = Some(ReadinessBlocker::UnsupportedBuild {
                            observed: format!(
                                "{}: {}",
                                family.name(),
                                self.version.as_deref().unwrap_or("missing build version")
                            ),
                        });
                        return Ok(());
                    }
                    if !self.fluidnc_laser {
                        if self.axes.as_deref() != Some("3:XYZ")
                            || !self.realtime_options.as_deref().is_some_and(|options| {
                                options
                                    .split(',')
                                    .filter(|token| matches!(*token, "RT+" | "RT-"))
                                    .eq(["RT+"])
                            })
                            || !self.version.as_deref().is_some_and(|value| {
                                super::firmware::GrblRelease::from_report(value).is_some()
                            })
                        {
                            return Err(
                                "grblHAL XYZ requires a supported build, three XYZ axes and RT+"
                                    .into(),
                            );
                        }
                        self.grblhal_xyz = true;
                    }
                }
                if self.vendor_notice.is_some()
                    && (self.extended_build.is_some()
                        || self.extended_banner.is_some()
                        || self.creality_build.is_some())
                {
                    return Err("conflicting board identity".into());
                }
                if !self.grblhal_xyz && (self.axes.is_some() || self.realtime_options.is_some()) {
                    return Err(
                        "Extended capability records require a matching grblHAL identity".into(),
                    );
                }
                let Some(options) = &self.options else {
                    return Err("$I did not return both [VER:] and [OPT:]".into());
                };
                if self.version.is_none() {
                    return Err("$I did not return both [VER:] and [OPT:]".into());
                }
                if let Some((version, flags)) = &self.guided_read {
                    // A second, explicitly requested read must never upgrade a controller.
                    if self.creality_build.is_some()
                        || self.extended_build.is_some()
                        || self.extended_banner.is_some()
                        || self.startup_home_reported
                        || options != flags
                        || self.version.as_ref() != Some(version)
                        || options.len() > 32
                        || options.is_empty()
                        || !options.bytes().all(|b| b.is_ascii_alphabetic())
                        || !self.version.as_deref().is_some_and(probe_version)
                    {
                        return Err("Unexpected identity during read-only diagnostics".into());
                    }
                    self.begin_query(ObservationKind::Settings);
                    return Ok(());
                }
                if self.fluidnc_laser {
                    validate_fluidnc_options(options)?;
                } else {
                    let (flags, _, _) = parse_build_options(options, self.grblhal_xyz)?;
                    if self.creality_build.is_none()
                        && !self.grblhal_xyz
                        && self.vendor_notice.is_none()
                    {
                        if self.machine_notice {
                            self.vendor_notice = Some("machine metadata".into());
                        } else if flags.is_empty() {
                            self.vendor_notice = Some("empty flags".into());
                        }
                    } else if flags.is_empty() {
                        return Err("missing vendor options".into());
                    }
                }
                if self.is_initial_falcon() || self.startup_home_reported {
                    self.begin_startup_status();
                } else {
                    self.begin_query(ObservationKind::Settings);
                }
            }
            ObservationKind::Settings => {
                for key in [13, 22, 30, 31, 32] {
                    if key == 31 && self.fluidnc_laser {
                        continue;
                    }
                    if !self.settings.contains_key(&key) {
                        return Err(format!("$$ did not return required setting ${key}"));
                    }
                }
                self.begin_query(if self.fluidnc_laser {
                    ObservationKind::Configuration
                } else if self.grblhal_xyz {
                    ObservationKind::Spindle
                } else {
                    ObservationKind::Parser
                });
            }
            ObservationKind::Configuration => {
                let maximum = parse_whole_decimal_setting(&self.settings[&30])?;
                let inches = parse_setting_u32(&self.settings[&13])?;
                self.fluidnc_config.power_range(maximum, inches == 1)?;
                for (index, block) in self
                    .fluidnc_config
                    .startup_blocks()?
                    .into_iter()
                    .enumerate()
                {
                    self.startup_blocks.insert(index as u8, block);
                }
                self.begin_query(ObservationKind::Parser);
            }
            ObservationKind::Spindle => {
                let range = self
                    .spindle_range
                    .ok_or("grblHAL did not report a laser spindle")?;
                let settings = [
                    parse_whole_decimal_setting(&self.settings[&31])?,
                    parse_whole_decimal_setting(&self.settings[&30])?,
                ];
                if range != settings || range[0] != 0 || range[1] == 0 {
                    return Err("grblHAL laser spindle range must agree with zero minimum and configured maximum".into());
                }
                self.begin_query(ObservationKind::Parser);
            }
            ObservationKind::Parser => {
                if self.parser.is_none() {
                    return Err("$G did not return [GC:]".into());
                }
                self.begin_query(ObservationKind::Offsets);
            }
            ObservationKind::Offsets => {
                if let Some(partial) = self.partial_g54 {
                    let modes = self.parser.as_deref().unwrap_or_default();
                    let only = |group: &[&str], expected| {
                        modes
                            .iter()
                            .map(String::as_str)
                            .filter(|mode| group.contains(mode))
                            .eq([expected])
                    };
                    let safe_modes = only(
                        &[
                            "G54", "G55", "G56", "G57", "G58", "G59", "G59.1", "G59.2", "G59.3",
                        ],
                        "G54",
                    ) && only(&["G20", "G21"], "G21")
                        && only(&["M3", "M4", "M5"], "M5")
                        && modes
                            .iter()
                            .map(String::as_str)
                            .filter(|mode| mode.starts_with('S'))
                            .eq(["S0"]);
                    if !safe_modes
                        || self.g92_offset_mm != Some([0.0; 3])
                        || self.tlo_mm != Some(0.0)
                        || self.settings.get(&13).map(String::as_str) != Some("0")
                    {
                        self.failure = Some(partial.failure(WorkOffsetFailure::Prerequisites));
                        return Ok(());
                    }
                }
                if (self.g54_offset_mm.is_none() && self.partial_g54.is_none())
                    || self.g92_offset_mm.is_none()
                    || self.tlo_mm.is_none()
                {
                    return Err(
                        "$# did not return complete [G54:], [G92:] and [TLO:] records".into(),
                    );
                }
                if self.powered && !self.fluidnc_laser {
                    self.begin_query(ObservationKind::Startup);
                } else {
                    self.begin_status();
                }
            }
            ObservationKind::Startup => {
                for index in 0..=1 {
                    if !self.startup_blocks.contains_key(&index) {
                        return Err(format!("$N did not return $N{index}"));
                    }
                }
                self.begin_status();
            }
            ObservationKind::Status => return Err("invalid status acknowledgement".into()),
        }
        Ok(())
    }

    fn begin_query(&mut self, kind: ObservationKind) {
        self.phase = Phase::Query(kind);
        let bytes = kind.command().as_bytes();
        self.pending = Some(PendingWrite { bytes, written: 0 });
    }

    fn begin_startup_status(&mut self) {
        self.begin_status();
        self.phase = Phase::StartupStatus;
    }

    fn begin_status(&mut self) {
        if self.partial_g54.is_some() {
            self.wco_probes += 1;
        }
        self.phase = Phase::Status;
        self.pending = Some(PendingWrite {
            bytes: b"?",
            written: 0,
        });
    }

    fn fail(&mut self, detail: &str) {
        self.failure = Some(ReadinessBlocker::MalformedResponse {
            query: self.current_kind(),
            detail: detail.into(),
        });
    }

    pub(crate) fn failure(&self) -> Option<&ReadinessBlocker> {
        self.failure.as_ref()
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.phase == Phase::Complete && self.failure.is_none() && self.receive.is_empty()
    }

    pub(crate) fn finish(
        self,
        connection_epoch: u64,
        completed_at_ms: u64,
    ) -> Result<ControllerObservation, ReadinessBlocker> {
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        if !self.is_complete() {
            return Err(ReadinessBlocker::Incomplete(self.current_kind()));
        }
        if self.guided_read.is_some() {
            return Err(ReadinessBlocker::UnsupportedBuild {
                observed: self.version.unwrap_or_default(),
            });
        }
        if self.startup_locked && self.state.as_deref() != Some("Alarm") {
            return Err(ReadinessBlocker::NotIdle {
                observed: "Alarm".into(),
            });
        }
        let options_record = self
            .options
            .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Build))?;
        let (options, planner_blocks, rx_buffer_bytes) = if self.fluidnc_laser {
            validate_fluidnc_options(&options_record).map_err(|detail| {
                ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Build,
                    detail,
                }
            })?;
            (options_record, None, None)
        } else {
            let (flags, planner, rx) = parse_build_options(&options_record, self.grblhal_xyz)
                .map_err(|detail| ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Build,
                    detail,
                })?;
            (flags, Some(planner), Some(rx))
        };
        let integer = |key| {
            self.settings
                .get(&key)
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Settings))
                .and_then(|value| {
                    let parsed = if matches!(key, 30 | 31) {
                        parse_whole_decimal_setting(value)
                    } else {
                        parse_setting_u32(value)
                    };
                    parsed.map_err(|detail| ReadinessBlocker::MalformedResponse {
                        query: ObservationKind::Settings,
                        detail: format!("${key}: {detail}"),
                    })
                })
        };
        let report_units = integer(13)?;
        let homing_enabled = integer(22)?;
        let laser_mode = integer(32)?;
        if report_units > 1 || homing_enabled > 1 || laser_mode > 1 {
            return Err(ReadinessBlocker::MalformedResponse {
                query: ObservationKind::Settings,
                detail: "$13, $22 and $32 must be boolean values 0 or 1".into(),
            });
        }
        let coordinate_basis = CoordinateBasisObservation {
            recovered_axis: self.partial_g54.map(|partial| partial.missing),
            g54_mm: self
                .g54_offset_mm
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Offsets))?,
            g92_mm: self
                .g92_offset_mm
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Offsets))?,
            tlo_mm: self
                .tlo_mm
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Offsets))?,
        };
        if !coordinate_basis
            .wco_mm()
            .iter()
            .all(|value| value.is_finite())
        {
            return Err(ReadinessBlocker::MalformedResponse {
                query: ObservationKind::Offsets,
                detail: "combined G54/G92/TLO coordinate basis must be finite".into(),
            });
        }
        let xy_steps_per_mm = match (self.settings.get(&100), self.settings.get(&101)) {
            (None, None) => None,
            (Some(x), Some(y)) => {
                let parse_steps = |value: &str| {
                    value.parse::<f64>().ok().filter(|steps| {
                        steps.is_finite()
                            && *steps > 0.0
                            && (500.0 / steps + 1.0).ceil() <= f64::from(u32::MAX)
                    })
                };
                match (parse_steps(x), parse_steps(y)) {
                    (Some(x), Some(y)) => Some([x, y]),
                    _ => {
                        return Err(ReadinessBlocker::MalformedResponse {
                            query: ObservationKind::Settings,
                            detail: "$100/$101 must be finite positive steps per millimetre".into(),
                        })
                    }
                }
            }
            _ => {
                return Err(ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Settings,
                    detail: "XY step calibration requires both $100 and $101".into(),
                })
            }
        };
        let observed = ControllerObservation {
            connection_epoch,
            banner_version: self
                .banner
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Build))?,
            build: BuildObservation {
                version: self
                    .version
                    .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Build))?,
                vendor_notice: self.vendor_notice,
                creality_build: self.creality_build,
                grblhal_xyz: self.grblhal_xyz,
                fluidnc_laser: self.fluidnc_laser,
                options,
                planner_blocks,
                rx_buffer_bytes,
            },
            settings: SettingsObservation {
                report_inches: report_units != 0,
                homing_enabled: homing_enabled != 0,
                spindle_max: integer(30)?,
                spindle_min: if self.fluidnc_laser {
                    self.fluidnc_config
                        .power_range(integer(30)?, report_units != 0)
                        .map_err(|detail| ReadinessBlocker::MalformedResponse {
                            query: ObservationKind::Configuration,
                            detail,
                        })?[0]
                } else {
                    integer(31)?
                },
                laser_mode: laser_mode != 0,
                xy_steps_per_mm,
            },
            parser: ParserObservation {
                modes: self
                    .parser
                    .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Parser))?,
            },
            coordinate_basis,
            controller_state: match self
                .state
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Status))?
                .as_str()
            {
                "Idle" => ObservedControllerState::Idle,
                "Alarm" => ObservedControllerState::Alarm,
                other => {
                    return Err(ReadinessBlocker::NotIdle {
                        observed: other.into(),
                    })
                }
            },
            completed_at_ms,
            double_crlf: self.ack_endings.double_crlf(),
            cv50_g54_status: self.cv50_g54_status,
        };
        if self
            .expected_firmware
            .is_some_and(|expected| observed.detected_firmware() != Some(expected))
        {
            return Err(ReadinessBlocker::UnsupportedBuild {
                observed: format!(
                    "controller identity changed during verification: {}",
                    observed.build.version
                ),
            });
        }
        Ok(observed)
    }

    fn finish_powered(
        self,
        connection_epoch: u64,
        completed_at_ms: u64,
    ) -> Result<PoweredControllerProof, ReadinessBlocker> {
        if !self.powered {
            return Err(ReadinessBlocker::Incomplete(ObservationKind::Offsets));
        }
        let g92_offset_mm = self
            .g92_offset_mm
            .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Offsets))?;
        let startup_blocks = [
            self.startup_blocks
                .get(&0)
                .cloned()
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Startup))?,
            self.startup_blocks
                .get(&1)
                .cloned()
                .ok_or(ReadinessBlocker::Incomplete(ObservationKind::Startup))?,
        ];
        let controller = self.finish(connection_epoch, completed_at_ms)?;
        Ok(PoweredControllerProof {
            controller,
            g92_offset_mm,
            startup_blocks,
        })
    }
}

fn parse_banner(line: &str) -> Option<String> {
    line.strip_prefix("Grbl ")
        .and_then(|rest| rest.split_once(' '))
        .filter(|(_, suffix)| *suffix == "['$' for help]")
        .map(|(version, _)| version.to_owned())
}

pub(super) fn probe_version(value: &str) -> bool {
    let Some((release, build)) = value
        .split_once('.')
        .and_then(|(major, rest)| (major == "1").then(|| rest.split_once('.')).flatten())
    else {
        return false;
    };
    release.len() == 2
        && release.as_bytes()[0].is_ascii_digit()
        && release.as_bytes()[1].is_ascii_lowercase()
        && (1..=16).contains(&build.len())
        && build.bytes().all(|b| b.is_ascii_digit())
}

fn validate_fluidnc_options(options: &str) -> Result<(), String> {
    if options.is_empty() || !options.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err("FluidNC requires a flags-only OPT record".into());
    }
    Ok(())
}

fn parse_build_options(value: &str, grblhal_xyz: bool) -> Result<(String, u32, u32), String> {
    let mut fields = value.split(',');
    let flags = fields.next().unwrap_or_default();
    if !grblhal_xyz && !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err("Missing GRBL buffer capacities".into());
    }
    let planner = parse_u32(fields.next(), "planner capacity")?;
    let rx = parse_u32(fields.next(), "receive capacity")?;
    if grblhal_xyz && (fields.next() != Some("3") || fields.next() != Some("0") || planner == 0) {
        return Err(
            "grblHAL XYZ requires a five-field OPT report with three axes and zero tools".into(),
        );
    }
    if fields.next().is_some()
        || planner == 0
        || (flags.is_empty() && grblhal_xyz)
        || !flags
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+*$#".contains(&c))
    {
        return Err("invalid [OPT:] record".into());
    }
    Ok((flags.into(), planner, rx))
}

fn parse_u32(value: Option<&str>, label: &str) -> Result<u32, String> {
    value
        .filter(|s| s.bytes().all(|c| c.is_ascii_digit()))
        .ok_or_else(|| format!("missing {label}"))?
        .parse::<u32>()
        .map_err(|_| format!("invalid {label}"))
}

fn parse_coordinate_triplet(value: &str) -> Result<[f64; 3], OffsetRecordError> {
    let mut fields = value.split(',');
    let mut values = [0.0; 3];
    for (number, axis) in values
        .iter_mut()
        .zip([OffsetAxis::X, OffsetAxis::Y, OffsetAxis::Z])
    {
        *number = fields
            .next()
            .ok_or("coordinate offset must contain exactly three axes")?
            .parse::<f64>()
            .map_err(|_| "invalid coordinate-offset value")?;
        if !number.is_finite() {
            return Err(OffsetRecordError::NonFinite(axis));
        }
    }
    if fields.next().is_some() {
        return Err("coordinate offset must contain exactly three axes".into());
    }
    Ok(values)
}

fn parse_finite_coordinate(value: &str, label: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .map_err(|_| format!("invalid {label}"))
        .and_then(|value| {
            value
                .is_finite()
                .then_some(value)
                .ok_or_else(|| format!("{label} must be finite"))
        })
}

fn parse_grblhal_spindle(line: &str) -> Result<[u32; 2], String> {
    let record = line
        .strip_prefix("[SPINDLE:")
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or("invalid grblHAL spindle record")?;
    let fields: Vec<_> = record.split('|').collect();
    let [id, "0", "0", caps, name, range] = fields.as_slice() else {
        return Err("grblHAL XYZ requires a PWM spindle at logical index zero".into());
    };
    parse_setting_u32(id)?;
    if !caps.starts_with('*') || !caps.contains('L') || !caps.contains('V') || name.is_empty() {
        return Err("grblHAL XYZ requires the current spindle to be a variable laser".into());
    }
    let (min, max) = range
        .split_once(',')
        .ok_or("missing grblHAL spindle range")?;
    Ok([
        parse_whole_decimal_setting(min)?,
        parse_whole_decimal_setting(max)?,
    ])
}

fn parse_whole_decimal_setting(value: &str) -> Result<u32, String> {
    let integer = value
        .split_once('.')
        .filter(|(_, fraction)| !fraction.is_empty() && fraction.bytes().all(|byte| byte == b'0'))
        .map_or(value, |(integer, _)| integer);
    parse_setting_u32(integer)
}

fn parse_setting_u32(value: &str) -> Result<u32, String> {
    if value.is_empty() || value.starts_with('-') || value.contains(['.', 'e', 'E']) {
        return Err("expected a non-negative integer".into());
    }
    value
        .parse::<u32>()
        .map_err(|_| "integer is out of range".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{CoordinateMode, HomingAssumption, OriginCorner};
    use std::collections::BTreeSet;

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual".into(),
            serial_port: "virtual".into(),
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

    fn drive(records: &[&[u8]]) -> ObservationSession {
        let mut session = ObservationSession::initial();
        for record in records {
            session.feed(record);
            while let Some(bytes) = session.next_write() {
                let count = bytes.len().min(1);
                session.written(count).unwrap();
            }
        }
        session
    }

    #[test]
    fn documented_grbl11f_observation_reaches_existing_readiness_checks() {
        let records: [&[u8]; 6] = [
            b"Grbl 1.1f ['$' for help]\r\n",
            b"[VER:1.1f.20170801:]\r\n[OPT:V,15,128]\r\nok\r\n",
            b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1\r\nok\r\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\nok\r\n",
            b"[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\nok\r\n",
            b"<Idle|WPos:0,0,0|FS:0,0>\r\n",
        ];
        let observation = drive(&records)
            .finish(1, 0)
            .expect("documented GRBL1.1f observation");
        let mut expected = profile();
        expected.version_prefix = "1.1f".into();
        assert!(observation.blockers(&expected, 1).is_empty());
        assert!(observation
            .blockers(&profile(), 1)
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::UnsupportedBuild { .. })));
        let mut invalid = observation;
        invalid.settings.laser_mode = false;
        assert!(invalid
            .blockers(&expected, 1)
            .contains(&ReadinessBlocker::LaserModeDisabled));
    }

    #[test]
    fn guided836_reads_only_and_never_qualifies() {
        let mut s = ObservationSession::initial();
        s.guided_read = Some(("1.3a.202506201830".into(), "PHBW".into()));
        s.feed(b"Grbl 1.1h ['$' for help]\r\n");
        for (command, reply) in [
            ("$I\n", "[VER:1.3a.202506201830:]\r\n[OPT:PHBW]\r\nok\r\n"),
            ("$$\n", "$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n"),
            ("$G\n", "[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\nok\n"),
            ("$#\n", "[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n"),
            ("?", "<Idle|WPos:0,0,0|FS:0,0>\n"),
        ] {
            assert_eq!(
                s.next_write(),
                Some(command.as_bytes()),
                "{:?}",
                s.failure()
            );
            s.written(command.len()).unwrap();
            for byte in reply.as_bytes() {
                s.feed(&[*byte]);
            }
        }
        assert!(s.is_complete());
        assert!(s.next_write().is_none());
        assert!(matches!(
            s.finish(1, 0),
            Err(ReadinessBlocker::UnsupportedBuild { .. })
        ));
    }
    fn compatible() -> ObservationSession {
        drive(&[
            b"Grbl 1.1h ['$' for help]\r\n",
            b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\nok\r\n",
            b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1\r\nok\r\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\nok\r\n",
            b"[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\nok\r\n",
            b"<Idle|WPos:0,0,0|FS:0,0>\r\n",
        ])
    }

    fn powered(records: &[&[u8]]) -> PoweredObservationSession {
        let mut session = PoweredObservationSession::initial();
        for record in records {
            session.feed(record);
            while let Some(bytes) = session.next_write() {
                session.written(bytes.len().min(1)).unwrap();
            }
        }
        session
    }

    fn compatible_powered() -> PoweredObservationSession {
        powered(&[
            b"Grbl 1.1h ['$' for help]\r\n",
            b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\nok\r\n",
            b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1\r\nok\r\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]\r\nok\r\n",
            b"[G54:0.000,0.000,0.000]\r\n[G92:0.000,0.000,0.000]\r\n[TLO:0.000]\r\nok\r\n",
            b"$N0=\r\n$N1=\r\nok\r\n",
            b"<Idle|WPos:0,0,0|FS:0,0>\r\n",
        ])
    }

    #[test]
    fn partial_writes_and_fragmented_records_complete() {
        let mut session = ObservationSession::initial();
        let transcript = b"Grbl 1.1h ['$' for help]\r\n[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\nok\r\n$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=1\r\nok\r\n[GC:G0 G54 G17 G21 G90 G94 M5]\r\nok\r\n[G54:0,0,0]\r\n[G92:0,0,0]\r\n[TLO:0]\r\nok\r\n<Idle|WPos:0,0,0>\r\n";
        for byte in transcript {
            session.feed(&[*byte]);
            while let Some(bytes) = session.next_write() {
                session.written(bytes.len().min(1)).unwrap();
            }
        }
        let observation = session.finish(4, 10).unwrap();
        assert!(observation.blockers(&profile(), 4).is_empty());
    }

    #[test]
    fn spindle_scale_and_laser_mode_are_authoritative() {
        let mut observation = compatible().finish(1, 0).unwrap();
        observation.settings.spindle_max = 10_000;
        observation.settings.laser_mode = false;
        assert_eq!(
            observation.blockers(&profile(), 1),
            vec![
                ReadinessBlocker::SpindleMaxMismatch {
                    profile: 1_000,
                    controller: 10_000
                },
                ReadinessBlocker::LaserModeDisabled,
            ]
        );
    }

    #[test]
    fn missing_duplicate_and_fractional_settings_fail_closed() {
        for records in [
            b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\nok\r\n".as_slice(),
            b"$13=0\r\n$22=1\r\n$30=1000\r\n$30=1000\r\n$31=0\r\n$32=1\r\nok\r\n".as_slice(),
            b"$13=0\r\n$22=1\r\n$30=1000.5\r\n$31=0\r\n$32=1\r\nok\r\n".as_slice(),
        ] {
            let session = drive(&[
                b"Grbl 1.1h ['$' for help]\n",
                b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
                records,
            ]);
            assert!(session.failure().is_some() || session.finish(1, 0).is_err());
        }
    }

    #[test]
    fn non_boolean_report_and_laser_settings_fail_closed() {
        for records in [
            b"$13=2\r\n$30=1000\r\n$31=0\r\n$32=1\r\nok\r\n".as_slice(),
            b"$13=0\r\n$22=1\r\n$30=1000\r\n$31=0\r\n$32=2\r\nok\r\n".as_slice(),
        ] {
            let session = drive(&[
                b"Grbl 1.1h ['$' for help]\n",
                b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
                records,
                b"[GC:G0 G54 G17 G21 G90 G94 M5]\nok\n",
                b"[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n",
                b"<Idle|WPos:0,0,0>\n",
            ]);
            assert!(matches!(
                session.finish(1, 0),
                Err(ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Settings,
                    ..
                })
            ));
        }
    }

    #[test]
    fn reset_banner_invalidates_partial_observation() {
        let session = drive(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"[VER:1.1h.20190825:]\n",
            b"Grbl 1.1h ['$' for help]\n",
        ]);
        assert!(matches!(
            session.failure(),
            Some(ReadinessBlocker::MalformedResponse { detail, .. }) if detail.contains("reset")
        ));
    }

    #[test]
    fn build_capacity_and_modal_state_block_readiness() {
        let mut observation = compatible().finish(9, 0).unwrap();
        observation.build.rx_buffer_bytes = Some(64);
        observation.parser.modes.retain(|mode| mode != "G21");
        let blockers = observation.blockers(&profile(), 9);
        assert!(blockers.contains(&ReadinessBlocker::ReceiveCapacityTooSmall { observed: 64 }));
        assert!(blockers.contains(&ReadinessBlocker::ParserModeMismatch {
            expected: "G21".into()
        }));
    }

    #[test]
    fn connection_epoch_invalidates_complete_proof() {
        let observation = compatible().finish(7, 0).unwrap();
        assert_eq!(
            observation.blockers(&profile(), 8).first(),
            Some(&ReadinessBlocker::StaleConnection)
        );
    }

    #[test]
    fn recovery335_calibration_bounds_are_observed_and_invalid_values_refused() {
        let missing = compatible().finish(7, 0).unwrap();
        assert_eq!(missing.settings.frame_position_tolerance_um(), [0; 2]);
        for (x, y, expected) in [(80., 100., [8, 6]), (250., 400., [3, 3])] {
            let mut session = compatible();
            session.settings.insert(100, x.to_string());
            session.settings.insert(101, y.to_string());
            let observed = session.finish(7, 0).unwrap();
            assert_eq!(observed.settings.xy_steps_per_mm, Some([x, y]));
            assert_eq!(observed.settings.frame_position_tolerance_um(), expected);
        }
        for value in ["0", "-80", "NaN", "inf", "garbage", "0.00000000001"] {
            let mut session = compatible();
            session.settings.insert(100, value.into());
            session.settings.insert(101, "80".into());
            assert!(session.finish(7, 0).is_err(), "{value}");
        }
        let mut partial = compatible();
        partial.settings.insert(100, "80".into());
        assert!(partial.finish(7, 0).is_err());
    }

    #[test]
    fn startup_alarm_is_observed_but_never_execution_ready() {
        let session = drive(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
            b"$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5]\nok\n",
            b"[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n",
            b"<Alarm|MPos:0,0,0>\n",
        ]);
        let observation = session.finish(1, 0).unwrap();
        assert_eq!(observation.controller_state, ObservedControllerState::Alarm);
        assert!(observation
            .blockers(&profile(), 1)
            .contains(&ReadinessBlocker::NotIdle {
                observed: "Alarm".into()
            }));
    }

    #[test]
    fn unsolicited_status_does_not_steal_query_acknowledgement() {
        let session = drive(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"<Idle|MPos:0,0,0>\n[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
            b"<Idle|MPos:0,0,0>\n$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5]\nok\n",
            b"[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n",
            b"<Idle|MPos:0,0,0>\n",
        ]);
        assert!(session.finish(1, 0).is_ok());
    }

    #[test]
    fn extra_settings_are_retained_as_non_authoritative_input() {
        let session = drive(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
            b"$0=10\n$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\n$130=400\nok\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5]\nok\n",
            b"[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n",
            b"<Idle|MPos:0,0,0>\n",
        ]);
        assert!(session.finish(1, 0).is_ok());
    }

    #[test]
    fn required_modal_set_is_unique_and_complete() {
        let observation = compatible().finish(1, 0).unwrap();
        let modes = observation.parser.modes.iter().collect::<BTreeSet<_>>();
        assert!(modes.len() >= 6);
        assert!(observation.blockers(&profile(), 1).is_empty());
    }

    #[test]
    fn powered_observation_requires_zero_g92_and_empty_startup_blocks() {
        let proof = compatible_powered().finish(3, 10).unwrap();
        assert!(proof.blockers(&profile(), 3).is_empty());

        let nonzero = powered(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
            b"$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5 S0]\nok\n",
            b"[G54:0,0,0]\n[G92:10.000,0.000,0.000]\n[TLO:0]\nok\n",
            b"$N0=G92 X10\n$N1=\nok\n",
            b"<Idle|WPos:0,0,0>\n",
        ])
        .finish(3, 10)
        .unwrap();
        assert_eq!(
            nonzero.blockers(&profile(), 3),
            vec![
                ReadinessBlocker::NonZeroG92Offset,
                ReadinessBlocker::StartupBlockConfigured { index: 0 }
            ]
        );
    }

    #[test]
    fn powered_observation_rejects_missing_duplicate_and_malformed_extra_facts() {
        for offsets in [
            b"[G54:0,0,0]\nok\n".as_slice(),
            b"[G92:0,0,0]\n[G92:0,0,0]\nok\n".as_slice(),
            b"[G92:nan,0,0]\nok\n".as_slice(),
        ] {
            let session = powered(&[
                b"Grbl 1.1h ['$' for help]\n",
                b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
                b"$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
                b"[GC:G0 G54 G17 G21 G90 G94 M5 S0]\nok\n",
                offsets,
            ]);
            assert!(session.failure().is_some() || session.finish(1, 0).is_err());
        }
        let missing_startup = powered(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
            b"$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5 S0]\nok\n",
            b"[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n",
            b"$N0=\nok\n",
        ]);
        assert!(missing_startup.failure().is_some() || missing_startup.finish(1, 0).is_err());
    }

    #[test]
    fn ordinary_observation_acquires_coordinate_basis_without_powered_startup_query() {
        let session = compatible();
        assert!(session.is_complete());
        assert!(session.finish(1, 0).is_ok());
    }

    #[test]
    fn ordinary_observation_retains_actual_complete_parameter_basis() {
        let session = drive(&[
            b"Grbl 1.1h ['$' for help]\n",
            b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
            b"$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
            b"[GC:G0 G54 G17 G21 G90 G94 M5 S0]\nok\n",
            b"[G54:2,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n",
            b"<Idle|MPos:0,0,0>\n",
        ]);
        let observation = session.finish(11, 25).unwrap();
        assert_eq!(observation.coordinate_basis.wco_mm(), [2.0, 0.0, 0.0]);
    }

    #[test]
    fn ordinary_observation_blocks_nonzero_g92_xy() {
        let mut observation = compatible().finish(1, 0).unwrap();
        observation.coordinate_basis.g92_mm = [0.001, 0.0, 0.0];
        assert!(observation
            .blockers(&profile(), 1)
            .contains(&ReadinessBlocker::NonZeroG92Offset));
    }

    #[test]
    fn ordinary_observation_rejects_partial_duplicate_and_nonfinite_basis() {
        for offsets in [
            b"[G54:0,0,0]\n[G92:0,0,0]\nok\n".as_slice(),
            b"[G54:0,0,0]\n[G54:0,0,0]\n[G92:0,0,0]\n[TLO:0]\nok\n".as_slice(),
            b"[G54:0,0,0]\n[G92:0,0,0]\n[TLO:nan]\nok\n".as_slice(),
        ] {
            let session = drive(&[
                b"Grbl 1.1h ['$' for help]\n",
                b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n",
                b"$13=0\n$22=1\n$30=1000\n$31=0\n$32=1\nok\n",
                b"[GC:G0 G54 G17 G21 G90 G94 M5 S0]\nok\n",
                offsets,
            ]);
            assert!(session.failure().is_some() || session.finish(1, 0).is_err());
        }
    }
}

#[cfg(test)]
mod delayed_banner_regression {
    use super::*;
    #[test]
    fn late_initial_banner_does_not_reissue_fully_or_partially_written_probe() {
        for written in [1, 3] {
            let mut observation = ObservationSession::initial();
            observation.probe_running_controller();
            observation.written(written).unwrap();
            observation.feed(b"Grbl 1.1h ['$' for help]\r\n");
            assert_eq!(
                observation.next_write(),
                if written == 1 {
                    Some(b"I\n".as_slice())
                } else {
                    None
                }
            );
            if written == 1 {
                observation.written(2).unwrap();
            }
            observation.feed(b"[VER:1.1h.20190825:]\r\n[OPT:V,15,128]\r\nok\r\n");
            assert!(observation.failure().is_none());
            assert_eq!(observation.next_write(), Some(b"$$\n".as_slice()));
        }
    }
}

#[cfg(test)]
#[path = "firmware_compatibility_tests.rs"]
mod firmware_compatibility_tests;

#[cfg(test)]
mod startup548_tests {
    use super::*;
    fn delayed() -> ObservationSession {
        let mut s = ObservationSession::initial();
        s.enable_initial_retry();
        s.probe_running_controller();
        s.written(3).unwrap();
        s.feed(b"Grbl 1.1h ['$' for help]\n[MSG:'$H'|'$X' to unlock]\n");
        s
    }
    #[test]
    fn one_retry_requires_grace_and_full_initial_probe_then_preserves_duplicates() {
        let mut s = delayed();
        s.startup_tick(1_200);
        s.startup_tick(1_599);
        assert!(s.next_write().is_none());
        s.startup_tick(1_600);
        assert_eq!(s.next_write(), Some(b"$I\n".as_slice()));
        s.written(3).unwrap();
        s.startup_tick(5_000);
        assert!(s.next_write().is_none());
        s.feed(b"[VER:1.1h.20190825:]\n[VER:1.1h.20190825:]\n");
        assert!(s.failure().is_some());
    }
    #[test]
    fn response_during_grace_avoids_retry_and_corruption_remains_strict() {
        let mut s = delayed();
        s.startup_tick(1_200);
        s.feed(b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n");
        s.startup_tick(1_600);
        assert_eq!(s.next_write(), Some(b"$$\n".as_slice()));
        // 724: unreadable bytes before identity are bounded boot text; once the
        // identity reply has begun they are corruption again.
        let mut noisy = delayed();
        noisy.feed(b"\0\xff boot\nets Jun  8 2016 00:22:57\n");
        assert!(noisy.failure().is_none());
        noisy.feed(b"[VER:1.1h.20190825:]\n[OPT:V,15,128]\nok\n");
        assert_eq!(noisy.next_write(), Some(b"$$\n".as_slice()));
        let mut bad = delayed();
        bad.feed(b"[VER:1.1h.20190825:]\n\0");
        assert!(bad.failure().is_some());
        let mut flood = delayed();
        for _ in 0..65 {
            flood.feed(b"boot text\n");
        }
        assert!(flood.failure().is_some());
    }
    #[test]
    fn partial_probe_never_arms_retry_and_partial_retry_response_is_refused() {
        let mut s = ObservationSession::initial();
        s.enable_initial_retry();
        s.probe_running_controller();
        s.written(1).unwrap();
        s.feed(b"Grbl 1.1h ['$' for help]\n");
        s.written(2).unwrap();
        s.startup_tick(1_200);
        s.startup_tick(4_000);
        assert!(s.next_write().is_none());
        let mut s = delayed();
        s.startup_tick(1_200);
        s.startup_tick(1_600);
        s.written(1).unwrap();
        s.feed(b"[VER:1.1h.20190825:]\n");
        assert!(s.failure().is_some());
    }
    #[test]
    fn second_banner_and_ack_without_identity_fail_closed() {
        let mut s = delayed();
        s.feed(b"Grbl 1.1h ['$' for help]\n");
        assert!(s.failure().is_some());
        let mut s = delayed();
        s.feed(b"ok\n");
        assert!(s.failure().is_some());
    }
}

#[test]
fn guided836_ambiguous_fault_or_different_controller_stops_probe() {
    for reply in [
        "[VER:1.3a.202506201831:]\n[OPT:PHBW]\nok\n",
        "[VER:1.3a.202506201830:]\n[OPT:PHBW]\nALARM:1\nok\n",
        "[VER:1.3a.202506201830:]\n[OPT:PHBW]\n[MSG:***]\nok\n",
        "[VER:1.1h.20190101:]\n[OPT:V,15,128]\nok\n",
        "[VER:foo:]\n[OPT:ABC]\nok\n",
        "error:2\n",
    ] {
        let mut s = ObservationSession::initial();
        s.guided_read = Some(("1.3a.202506201830".into(), "PHBW".into()));
        s.probe_running_controller();
        s.written(3).unwrap();
        s.feed(reply.as_bytes());
        assert!(s.failure().is_some(), "{reply}");
        assert!(s.next_write().is_none());
    }
}
