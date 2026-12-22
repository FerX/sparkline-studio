pub(crate) mod automation;
mod cause;
mod connection_capture;
mod controller_text;
mod dialect;
pub use cause::ControllerCode;
pub(crate) use cause::{Cause, CommunicationIssue};
#[cfg(test)]
mod connection_resilience_tests;
mod firmware;
#[cfg(test)]
mod firmware_model;
#[cfg(test)]
mod reset_noise_tests;
pub use dialect::{ControllerDialect, FirmwareExpectation};
mod fluidnc;
pub use connection_capture::{ConnectionCapture, ConnectionSnapshot};
mod jog;
pub use jog::{JogAdmission, JogMode};
mod daily_admission;
pub use daily_admission::CapturedStartAdmission;
mod coordinates;
pub use coordinates::CoordinateObservation;
mod program;
pub use program::{
    ProgramCursor, ProgramMetadata, ProgramSource, MAX_IN_MEMORY_PROGRAM_BYTES,
    MAX_PROGRAM_LINE_BYTES, MAX_SPOOLED_PROGRAM_BYTES,
};
mod direct_frame;
mod frame;
pub use direct_frame::DirectFrame;
mod line_map;
pub use line_map::LineMap;
mod low_power_frame;
pub use low_power_frame::{LowPowerFrame, LowPowerFrameAdmission};
mod observation;
mod operations;
pub use frame::{
    build_frame_outline_cancellable, build_placed_frame_cancellable,
    build_placed_outline_cancellable, frame_anchor, frame_outline_translation,
    quantize_frame_point, FrameAnchor, FrameOutline, FramePlacementDraft, FramePlacementMode,
    FrameProposal, FrameShape,
};
mod interruption;
pub(crate) mod parameters;
mod port_error;
mod positioning;
mod preferences;
mod profile;
mod protocol;
mod runtime;
pub use interruption::{Interruption, StopAttempt};
mod serial_transport;
mod simulator;
pub(crate) use port_error::PortError;
mod storage;
mod toocaa;
pub use toocaa::Fault as ToocaaFault;
mod wire_journal;
#[cfg(test)]
mod wire_replay;
pub use wire_journal::{WireJournal, WireSnapshot};

pub use observation::{
    BuildObservation, ControllerObservation, CoordinateBasisObservation, HomeAdmission,
    ObservationKind, ObservedControllerState, OffsetAxis, OffsetRecord, ParserObservation,
    PoweredControllerProof, ReadinessBlocker, SettingsObservation, WorkOffsetFailure,
};
pub use operations::{
    build_absolute_jog, build_home, build_incremental_jog, build_set_origin, OriginAction,
    OriginAdmission,
};
pub use positioning::{anchor_point, selection_envelope, validate_page_target, PositionAnchor};
pub(crate) use preferences::macro_origin;
pub use preferences::{
    classify_macro, CommandMacro, MachinePreferences, MachinePreferencesStore, MacroClass, Parking,
    PositionDraft, SavedPosition, PARKING_MARGIN_MM,
};
pub use profile::{
    ControlLines, CoordinateMode, HomingAssumption, MachineProfile, OriginCorner, ProfileCatalog,
    PROFILE_CATALOG_VERSION, SUPPORTED_BAUD_RATES,
};
pub use protocol::{
    ExecutionSnapshot, GrblSession, MachineTransport, PendingWrite, Progress, SessionState,
    TransportPoll, WriteKind,
};
pub use runtime::{
    FaultRecovery, FaultRecoveryBlocker, LowPowerFrameReview, RuntimeHandle, RuntimeState,
    RuntimeStatus,
};
pub use serial_transport::{
    available_serial_ports, SerialPortChoice, SerialTransport, UsbPortIdentity,
};
pub use storage::CatalogStore;

mod port_discovery;
pub(crate) use port_discovery::PortDiscovery;

pub(crate) use runtime::{CommunicationNotice, ConnectionPhase, JobStatus, RuntimeActivity};

mod usb_hint_store;
pub(crate) use usb_hint_store::UsbHintStore;
