//! Local device manager and compact machine runtime controls.

mod automation;
pub(super) mod compatibility;
mod console;
mod parameters;
#[cfg(test)]
#[path = "windows472_tests.rs"]
mod windows472_tests;

#[cfg(test)]
#[path = "status479_tests.rs"]
mod status479_tests;

#[cfg(test)]
#[path = "machine_compatibility_tests.rs"]
mod compatibility_tests;

#[cfg(test)]
#[path = "machine_error_tests.rs"]
mod code554_tests;

#[cfg(test)]
#[path = "machine_phase_tests.rs"]
mod phases555_tests;
#[cfg(test)]
#[path = "machine_port_error_tests.rs"]
mod ports556_tests;

#[path = "controller_presentation.rs"]
mod controller_presentation;
#[path = "machine_incident.rs"]
mod incidents;
#[path = "machine_ports.rs"]
mod ports;

use super::*;
#[path = "machine_connection_picker.rs"]
mod connection_picker;
mod connection_report;
#[path = "machine_connection_surface.rs"]
mod connection_surface;
mod diagnostics;
mod job_setup;
mod library;
#[path = "machine_parking.rs"]
mod parking;
#[path = "machine_position_surface.rs"]
mod position_surface;
#[path = "machine_processing_surface.rs"]
mod processing_surface;
#[path = "machine_tools.rs"]
mod tools;
#[cfg(test)]
use job_setup::JobSetupRefusal;

pub(super) const MACHINE_SURFACE_ID: &str = "machine-essential-surface-rendered";
use crate::machine::{
    CatalogStore, CommandMacro, ControllerDialect, CoordinateMode, ExecutionSnapshot,
    FirmwareExpectation, HomeAdmission, HomingAssumption, MachinePreferences,
    MachinePreferencesStore, MachineProfile, OriginAction, OriginAdmission, OriginCorner,
    PositionAnchor, PositionDraft, ProfileCatalog, RuntimeHandle, RuntimeState, SavedPosition,
    SerialPortChoice,
};

/// Room for Automatic plus every dialect: the default menu height hides the last row.
const CONTROLLER_SELECTOR_HEIGHT: f32 = (ControllerDialect::ALL.len() + 1) as f32 * 40.;

fn firmware_label(ctx: &egui::Context, profile: &str) -> String {
    let key = match FirmwareExpectation::from_key(profile) {
        FirmwareExpectation::Automatic => "devices.controller_auto",
        FirmwareExpectation::Fixed(ControllerDialect::GrblHalXyz) => "devices.controller_grblhal",
        FirmwareExpectation::Fixed(ControllerDialect::FluidNcLaser) => "devices.controller_fluidnc",
        FirmwareExpectation::Fixed(ControllerDialect::Falcon2Pro) => "devices.falcon2_pro",
        FirmwareExpectation::Fixed(ControllerDialect::Grbl11f | ControllerDialect::Grbl11h)
        | FirmwareExpectation::Unknown(_) => {
            return localization::text_with(
                ctx,
                "devices.grbl_release_value",
                &[("version", profile.into())],
            );
        }
    };
    localization::text(ctx, key)
}

/// Feed and head position share one cell width, wide enough for the unit.
const FRAME_FIELD_WIDTH: f32 = 140.;

const MACRO_EXAMPLE: &str = "M5\nS0";

/// Text, port and controller share one column width in the device editor.
const DEVICE_FIELD_WIDTH: f32 = 300.;
const DEVICE_NUMBER_WIDTH: f32 = 110.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DeviceStep {
    #[default]
    Connection,
    Workspace,
    Review,
}

struct StartJob {
    connection_epoch: Option<u64>,
    rx: mpsc::Receiver<Result<ExecutionSnapshot, String>>,
    cancel: Arc<AtomicBool>,
    revision: u64,
    profile_id: String,
    profile_fingerprint: String,
    daily: Option<super::daily_processing::Context>,
    external: Option<super::daily_processing::Capture>,
    /// Reviewed result this job was bound from, kept for the Live view.
    live: Option<crate::preview::ResultData>,
    line_map: mpsc::Receiver<Option<crate::machine::LineMap>>,
}

#[derive(Clone)]
struct OperationReview {
    title: String,
    detail: String,
    operation: ReviewedOperation,
    revision: u64,
    profile_id: String,
    position_guard: Option<PositionGuard>,
    frame_guard: Option<FrameReviewGuard>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperationReviewRefusal {
    Document,
    Page,
    Selection,
    Device,
    ControllerPosition,
    Frame,
}

impl OperationReviewRefusal {
    fn message_key(self) -> &'static str {
        match self {
            Self::Document => "machine.review.document_changed",
            Self::Page => "machine.review.page_changed",
            Self::Selection => "machine.review.selection_changed",
            Self::Device => "machine.review.device_changed",
            Self::ControllerPosition => "machine.review.position_changed",
            Self::Frame => "machine.review.frame_changed",
        }
    }
}

#[derive(Clone, Debug)]
struct ReviewFailure {
    message_key: &'static str,
    detail: String,
}

#[derive(Clone)]
struct FrameReviewGuard {
    revision: u64,
    page_id: crate::document::PageId,
    plan_id: String,
    profile: MachineProfile,
    connection_epoch: u64,
    start_um: [i32; 2],
}
struct FrameEditor {
    source_revision: u64,
    page_id: crate::document::PageId,
    outline: Option<Arc<crate::machine::FrameOutline>>,
    outline_requested: Option<crate::machine::FrameShape>,
    outline_job: Option<FrameOutlineJob>,
    texture: Option<egui::TextureHandle>,
    reference_image: Option<egui::ColorImage>,
    reference_hull: Option<Arc<crate::machine::FrameOutline>>,
    head_target_dirty: bool,
    placement_position: Option<[f64; 2]>,
    absolute_target: [f64; 2],
    position_after_ms: Option<u64>,
    draft: crate::machine::FramePlacementDraft,
    error: Option<String>,
    power_mode: FramePowerMode,
    power_s: u32,
    zoom_content: bool,
    requested_action: bool,
    head_target: [f64; 2],
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FramePowerMode {
    #[default]
    LaserOff,
    LowPower,
}
struct PreparedFrame {
    proposal: crate::machine::FrameProposal,
    execution: crate::machine::DirectFrame,
}
struct FrameOutlineResult {
    outline: crate::machine::FrameOutline,
    hull: Result<crate::machine::FrameOutline, String>,
    image: egui::ColorImage,
}
struct FrameOutlineJob {
    rx: mpsc::Receiver<Result<FrameOutlineResult, String>>,
    cancel: Arc<AtomicBool>,
    shape: crate::machine::FrameShape,
}
impl Drop for FrameOutlineJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
struct FrameJob {
    rx: mpsc::Receiver<Result<PreparedFrame, String>>,
    cancel: Arc<AtomicBool>,
    guard: FrameReviewGuard,
    power_mode: FramePowerMode,
    power_s: u32,
    draft: crate::machine::FramePlacementDraft,
}
struct LowPowerFrameJob {
    review: crate::machine::LowPowerFrameReview,
    guard: FrameReviewGuard,
    proposal: crate::machine::FrameProposal,
    detail: String,
    power_s: u32,
    draft: crate::machine::FramePlacementDraft,
}
impl Drop for FrameJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone)]
struct PositionGuard {
    page_id: crate::document::PageId,
    selection: Vec<u64>,
    current: [f64; 2],
    coordinates: Option<crate::machine::CoordinateObservation>,
    connection_epoch: u64,
    profile: MachineProfile,
}

#[derive(Clone)]
pub(super) struct LaserTargeting {
    revision: u64,
    page_id: crate::document::PageId,
    profile_id: String,
    locale: localization::UiLocale,
    connection_epoch: u64,
    profile: MachineProfile,
}

#[derive(Clone)]
enum ReviewedOperation {
    Program(ExecutionSnapshot),
    OriginMacro(ExecutionSnapshot),
    Jog(ExecutionSnapshot),
    Frame(crate::machine::DirectFrame),
    LowPowerFrame(Box<crate::machine::LowPowerFrame>),
    Home(HomeAdmission),
    Origin(OriginAction, OriginAdmission),
}

pub(super) fn localized_anchor(ctx: &egui::Context, anchor: PositionAnchor) -> String {
    let key = match anchor {
        PositionAnchor::TopLeft => "machine.anchor.top_left",
        PositionAnchor::TopCenter => "machine.anchor.top_center",
        PositionAnchor::TopRight => "machine.anchor.top_right",
        PositionAnchor::CenterLeft => "machine.anchor.center_left",
        PositionAnchor::Center => "machine.anchor.center",
        PositionAnchor::CenterRight => "machine.anchor.center_right",
        PositionAnchor::BottomLeft => "machine.anchor.bottom_left",
        PositionAnchor::BottomCenter => "machine.anchor.bottom_center",
        PositionAnchor::BottomRight => "machine.anchor.bottom_right",
    };
    localization::text(ctx, key)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MachineTab {
    Connection,
    #[default]
    Processing,
    Position,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MachineToolsTab {
    #[default]
    Console,
    Macros,
    Parameters,
    Diagnostics,
}

pub(super) struct MachineUi {
    pub(super) sidebar_tab: MachineTab,
    store: CatalogStore,
    catalog: ProfileCatalog,
    load_error: Option<String>,
    devices_open: bool,
    connection_picker: Option<connection_picker::ConnectionPicker>,
    draft: Option<MachineProfile>,
    draft_step: DeviceStep,
    detected_ports: Vec<SerialPortChoice>,
    port_discovery: crate::machine::PortDiscovery,
    usb_bindings: std::collections::HashMap<String, (String, crate::machine::UsbPortIdentity)>,
    usb_hint_store: crate::machine::UsbHintStore,
    port_error: Option<String>,
    device_error: Option<String>,
    runtime: Option<RuntimeHandle>,
    incidents: incidents::Incidents,
    pub(super) capture_next_connection: bool,
    pub(super) connection_capture: Option<crate::machine::ConnectionCapture>,
    pub(super) wire_journal: crate::machine::WireJournal,
    /// A guided connection test is waiting for the connection to settle.
    connection_test: bool,
    reports: connection_report::Reports,
    pub(super) last_check: Option<compatibility::Report>,
    pasted_settings: String,
    start_job: Option<StartJob>,
    pub(super) live_job: Option<super::live_job::LiveJob>,
    pub(super) live_open: bool,
    pub(super) live_view: super::live_view::LiveView,
    status: String,
    runtime_notice: Option<(
        RuntimeState,
        String,
        Option<crate::machine::CommunicationIssue>,
    )>,
    pub(super) last_diagnostic: Option<crate::diagnostics::MachineDiagnostic>,
    runtime_diagnostic_recorded: bool,
    last_query_request: Option<String>,
    status_semantic: Option<super::machine_status::SemanticStatus>,
    operation_review: Option<OperationReview>,
    operation_review_error: Option<ReviewFailure>,
    frame_editor: Option<FrameEditor>,
    frame_job: Option<FrameJob>,
    low_power_frame_job: Option<LowPowerFrameJob>,
    frame_status_query: std::time::Instant,
    laser_targeting: Option<LaserTargeting>,
    jog_step_mm: f64,
    jog_feed_mm_min: f64,
    automation: automation::Panel,
    preferences_store: MachinePreferencesStore,
    preferences: MachinePreferences,
    preferences_error: Option<String>,
    position_draft: Option<PositionDraft>,
    position_draft_error: Option<String>,
    simulator_catalog: Option<ProfileCatalog>,
    parameters: Option<parameters::Editor>,
    tools_tab: MachineToolsTab,
    tools_open: bool,
    target_xy_mm: [f64; 2],
    positions_open: bool,
    parking_draft: Option<parking::ParkingDraft>,
    park_after_home: Option<parking::PendingPark>,
    macro_name: String,
    macro_source: String,
    library: library::LibraryUi,
    /// Saved macro whose bin was pressed and still awaits confirmation.
    pub(super) macro_remove_pending: Option<String>,
    console_input: String,
    console: console::Console,
}

impl MachineUi {
    fn set_status_with_issue(
        &mut self,
        detail: String,
        issue: Option<crate::machine::CommunicationIssue>,
    ) {
        self.status_semantic = issue.map(|issue| super::machine_status::SemanticStatus {
            rendered: detail.clone(),
            key: super::machine_status::issue_keys(issue).0,
            values: vec![],
            communication_issue: Some(issue),
        });
        self.status = detail;
    }

    fn set_semantic_status(
        &mut self,
        ctx: &egui::Context,
        key: &'static str,
        values: &[(&'static str, String)],
    ) {
        let rendered = localization::text_with(ctx, key, values);
        self.status = rendered.clone();
        self.status_semantic = Some(super::machine_status::SemanticStatus {
            rendered,
            key,
            values: values.to_vec(),
            communication_issue: None,
        });
    }
    fn status_is_failure(&self) -> bool {
        self.runtime.as_ref().is_some_and(|runtime| {
            matches!(
                runtime.status().state,
                RuntimeState::Alarm
                    | RuntimeState::Uncertain
                    | RuntimeState::Error
                    | RuntimeState::Diagnostics
                    | RuntimeState::NotReady
            )
        })
    }
    fn bed_blocked(&self) -> bool {
        self.runtime.as_ref().is_some_and(|rt| {
            matches!(
                rt.status().state,
                RuntimeState::Ready | RuntimeState::Complete
            ) && rt.require_bed_reference().is_err()
        })
    }

    pub(super) fn status_presentation(
        &self,
        ctx: &egui::Context,
    ) -> super::machine_status::StatusPresentation {
        use crate::machine::RuntimeActivity;
        let (mut view, cause) = self.base_status_presentation(ctx);
        if let Some((line, _)) = cause
            .and_then(|m| m.strip_prefix("Macro L"))
            .and_then(|m| m.split_once(" · "))
        {
            if let Ok(line) = line.parse::<usize>() {
                view.summary = localization::text_with(
                    ctx,
                    "machine.macro_stopped_line",
                    &[("line", line.to_string())],
                );
                view.detail = cause.map(str::to_owned);
                if self.bed_blocked() {
                    view.guidance = Some(localization::text(ctx, "machine.bed_guidance"));
                }
                return view;
            }
        }
        if self.bed_blocked()
            && self.runtime.as_ref().is_some_and(|rt| {
                rt.communication_notice().is_none()
                    && rt.status().interruption.is_none()
                    && rt.status().fault_recovery.is_none()
                    && self.active() == Some(rt.profile())
            })
        {
            view.summary = localization::text(ctx, "machine.bed_shifted");
            view.guidance = Some(localization::text(ctx, "machine.bed_guidance"));
            return view;
        }
        if let Some(runtime) = self.runtime.as_ref().filter(|runtime| {
            self.active() == Some(runtime.profile())
                && cause == Some(runtime.status().message.as_str())
                && runtime.status().fault_recovery.is_none()
                && runtime.status().interruption.is_none()
                && self
                    .status_semantic
                    .as_ref()
                    .is_none_or(|notice| notice.rendered != self.status)
        }) {
            let status = runtime.status();
            if status.activity == Some(RuntimeActivity::FrameCheck)
                && runtime.communication_notice().is_none()
            {
                view.summary = localization::text(ctx, "frame.checking_position");
            }
            if runtime.manual_completed() {
                view.summary = localization::text(ctx, "console.completed");
            } else if let Some(RuntimeActivity::Job {
                status: job,
                show_progress: true,
            }) = status.activity
            {
                view = super::machine_job_status::annotate(ctx, view, job, &status.progress);
                if let Some(suffix) = self
                    .live_job
                    .as_ref()
                    .filter(|live| live.is_active())
                    .and_then(|live| {
                        super::live_view::status_suffix(ctx, live, std::time::Instant::now())
                    })
                {
                    view.summary.push_str(" · ");
                    view.summary.push_str(&suffix);
                }
            }
        }
        let view = super::controller_errors::annotate(
            view,
            cause.and_then(|cause| self.controller_error_explanation(ctx, cause)),
        );
        self.annotate_interruption(ctx, view, cause)
    }
    fn current_interruption(&self, cause: &str) -> Option<&crate::machine::Interruption> {
        let runtime = self.runtime.as_ref()?;
        (self.active() == Some(runtime.profile()) && runtime.status().message == cause)
            .then_some(runtime.status().interruption.as_ref())
            .flatten()
    }
    fn annotate_interruption(
        &self,
        ctx: &egui::Context,
        view: super::machine_status::StatusPresentation,
        cause: Option<&str>,
    ) -> super::machine_status::StatusPresentation {
        let evidence = cause.and_then(|cause| self.current_interruption(cause));
        let firmware = self
            .runtime
            .as_ref()
            .and_then(|r| controller_presentation::observed_firmware(r.status()));
        super::machine_interruption::annotate(ctx, view, evidence, firmware)
    }
    fn controller_error_explanation(
        &self,
        ctx: &egui::Context,
        cause: &str,
    ) -> Option<super::controller_errors::Explanation> {
        let runtime = self.runtime.as_ref()?;
        if self.active() != Some(runtime.profile())
            || runtime.status().message != cause
            || runtime.status().interruption.is_some()
        {
            return None;
        }
        super::controller_errors::explain(
            ctx,
            controller_presentation::observed_firmware(runtime.status()),
            runtime.status().controller_code,
        )
    }
    fn base_status_presentation(
        &self,
        ctx: &egui::Context,
    ) -> (super::machine_status::StatusPresentation, Option<&str>) {
        use crate::machine::{CommunicationNotice, RuntimeActivity};
        if let Some(presentation) = self.controller_status_override(ctx) {
            return (presentation, None);
        }
        if let Some(runtime) = &self.runtime {
            let status = runtime.status();
            let notice = runtime.communication_notice();
            if status.state == RuntimeState::Diagnostics
                || matches!(notice, Some(CommunicationNotice::Stalled { .. }))
                || (status.message == self.status
                    && (notice.is_some()
                        || status.fault_recovery.is_some()
                        || (matches!(status.activity, Some(RuntimeActivity::Connection(_)))
                            && self
                                .status_semantic
                                .as_ref()
                                .is_none_or(|notice| notice.rendered != self.status))))
            {
                return (
                    super::machine_status::runtime_presentation(ctx, runtime),
                    Some(&status.message),
                );
            }
        }
        let runtime = self
            .runtime
            .as_ref()
            .map(|runtime| (runtime.status().state, runtime.status().message.as_str()));
        (
            super::machine_status::presentation_with_issue(
                ctx,
                &self.status,
                self.status_semantic.as_ref(),
                runtime,
                self.runtime.as_ref().and_then(|runtime| {
                    let status = runtime.status();
                    (status.message == self.status)
                        .then_some(status.communication_issue)
                        .flatten()
                }),
            ),
            runtime
                .filter(|(_, message)| *message == self.status)
                .map(|(_, message)| message),
        )
    }

    pub(super) fn apply_jog_default(&mut self, feed_mm_min: f64) {
        self.jog_feed_mm_min = feed_mm_min;
    }

    pub(super) fn apply_changed_jog_default(&mut self, previous: f64, next: f64) {
        if previous != next {
            self.apply_jog_default(next);
        }
    }

    pub(super) fn load(path: PathBuf) -> Self {
        let preferences_store = MachinePreferencesStore::new(
            path.parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("machine-preferences.json"),
        );
        let (preferences, preferences_error) = match preferences_store.load() {
            Ok(value) => (value, None),
            Err(error) => (MachinePreferences::default(), Some(error)),
        };
        let store = CatalogStore::new(path);
        let (catalog, load_error) = match store.load() {
            Ok(c) => (c, None),
            Err(e) => (ProfileCatalog::default(), Some(e)),
        };
        let mut usb_hint_store = crate::machine::UsbHintStore::new(store.path());
        let usb_bindings = usb_hint_store.load(&catalog);
        Self {
            sidebar_tab: MachineTab::Processing,
            store,
            catalog,
            load_error,
            devices_open: false,
            connection_picker: None,
            draft: None,
            draft_step: DeviceStep::Connection,
            detected_ports: vec![],
            port_discovery: crate::machine::PortDiscovery::default(),
            usb_bindings,
            usb_hint_store,
            port_error: None,
            device_error: None,
            runtime: None,
            incidents: incidents::Incidents::default(),
            capture_next_connection: false,
            connection_capture: None,
            connection_test: false,
            reports: Default::default(),
            last_check: None,
            pasted_settings: String::new(),
            wire_journal: Default::default(),
            start_job: None,
            live_job: None,
            live_open: false,
            live_view: Default::default(),
            status: "Offline".into(),
            runtime_notice: None,
            last_diagnostic: None,
            runtime_diagnostic_recorded: false,
            last_query_request: None,
            status_semantic: None,
            operation_review: None,
            operation_review_error: None,
            frame_editor: None,
            frame_job: None,
            low_power_frame_job: None,
            frame_status_query: std::time::Instant::now(),
            laser_targeting: None,
            jog_step_mm: 5.0,
            jog_feed_mm_min: 1_000.0,
            automation: Default::default(),
            preferences_store,
            preferences,
            preferences_error,
            position_draft: None,
            position_draft_error: None,
            simulator_catalog: None,
            parameters: None,
            tools_tab: MachineToolsTab::Console,
            tools_open: false,
            target_xy_mm: [0.; 2],
            positions_open: false,
            parking_draft: None,
            park_after_home: None,
            macro_name: String::new(),
            macro_source: MACRO_EXAMPLE.into(),
            library: Default::default(),
            macro_remove_pending: None,
            console_input: "$G".into(),
            console: Default::default(),
        }
    }
    pub(super) fn material_references(&self) -> Vec<crate::materials::MachineReference> {
        self.catalog
            .profiles
            .iter()
            .map(|profile| crate::materials::MachineReference {
                id: profile.id.clone(),
                name: profile.name.clone(),
            })
            .collect()
    }

    fn opening_issue(&self) -> Option<crate::machine::PortError> {
        use crate::machine::{CommunicationIssue, PortError};
        let issue = if let Some(runtime) = &self.runtime {
            let status = runtime.status();
            if self.active() != Some(runtime.profile())
                || self.status != status.message
                || runtime.communication_stalled()
                || status.interruption.is_some()
            {
                return None;
            }
            status.communication_issue
        } else {
            self.status_semantic
                .as_ref()
                .filter(|s| s.rendered == self.status)?
                .communication_issue
        };
        match issue {
            Some(CommunicationIssue::Port(
                error @ (PortError::Open | PortError::Denied | PortError::Missing),
            )) => Some(error),
            _ => None,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.runtime.as_ref().is_some_and(|r| {
            // Disconnect has revoked machine admissions; document use and Quit
            // must not wait for driver teardown on the background worker.
            !r.disconnect_requested()
                && matches!(
                    r.status().state,
                    RuntimeState::Connecting
                        | RuntimeState::Observing
                        | RuntimeState::Starting
                        | RuntimeState::Running
                        | RuntimeState::Holding
                        | RuntimeState::Stopping
                        | RuntimeState::Homing
                        | RuntimeState::JogStarting
                        | RuntimeState::Jogging
                )
        })
    }
    pub(super) fn modal_open(&self) -> bool {
        self.live_open
            || self.reports.open
            || self.devices_open
            || self.automation.open()
            || self.connection_picker.is_some()
            || self.operation_review.is_some()
            || self.frame_editor.is_some()
            || self.tools_open
            || self.positions_open
            || self.parking_draft.is_some()
    }
    pub(super) fn apply_restored_preferences(&mut self, data: MachinePreferences) {
        self.preferences = data;
        self.preferences_error = None;
    }
    pub(super) fn backup_devices(&self) -> Option<&[MachineProfile]> {
        self.load_error.is_none().then(|| {
            self.simulator_catalog
                .as_ref()
                .unwrap_or(&self.catalog)
                .profiles
                .as_slice()
        })
    }
    pub(super) fn connected(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(RuntimeHandle::connection_alive)
    }
    /// Reads the controller again while connected but not ready.
    pub(super) fn recheck_connection(&mut self) -> Result<(), String> {
        self.runtime
            .as_mut()
            .ok_or("No machine connection")?
            .recheck()
    }
    /// Diagnostic bridge only: the Disconnect button has its own path.
    pub(super) fn request_disconnect(&self) -> Result<(), String> {
        self.runtime
            .as_ref()
            .ok_or("No machine connection")?
            .disconnect()
    }
    fn retire_ended_connection(&mut self) {
        let ended = self.runtime.as_mut().is_some_and(|runtime| {
            if runtime.connection_alive() {
                return false;
            }
            runtime.poll();
            true
        });
        self.observe_incident();
        if ended {
            if let Some(runtime) = self.runtime.take() {
                let issue = if matches!(
                    runtime.communication_notice(),
                    Some(crate::machine::CommunicationNotice::Stalled { .. })
                ) {
                    Some(crate::machine::CommunicationIssue::DriverStalled)
                } else {
                    runtime.status().communication_issue
                };
                if issue.is_some() {
                    self.set_status_with_issue(runtime.status().message.clone(), issue);
                }
            }
            if let Some(catalog) = self.simulator_catalog.take() {
                self.catalog = catalog;
            }
            self.last_query_request = None;
            self.console = Default::default();
            self.operation_review = None;
            self.operation_review_error = None;
        }
    }
    fn active(&self) -> Option<&MachineProfile> {
        Self::selected_profile(&self.catalog)
    }

    fn selected_profile(catalog: &ProfileCatalog) -> Option<&MachineProfile> {
        let id = catalog
            .active_profile
            .as_ref()
            .or(catalog.default_profile.as_ref())?;
        catalog.profiles.iter().find(|p| &p.id == id)
    }

    pub(super) fn page_workspace(&self) -> Option<[f64; 2]> {
        // The temporary simulator can have a synthetic bed and no saved device.
        let saved = self.simulator_catalog.as_ref().unwrap_or(&self.catalog);
        Self::selected_profile(saved)
            .filter(|p| !p.is_simulator())
            .map(|p| p.workspace_mm)
    }

    pub(super) fn simulating(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|r| r.profile().is_simulator() && r.connection_alive())
    }
}

impl Studio {
    pub(super) fn open_devices_localized(&mut self, ctx: &egui::Context) {
        self.open_devices_with_notice(localization::text(ctx, "devices.stop_before_opening"));
    }

    fn open_devices_with_notice(&mut self, busy_notice: String) {
        if self.machine_busy() {
            self.notice = busy_notice;
            return;
        }
        self.machine_ui.device_error = None;
        self.machine_ui.devices_open = true;
        self.machine_ui.refresh_ports();
    }
    /// Start the draft of a new device, as the New button does. Nothing is saved.
    fn begin_device_draft(&mut self, ctx: &egui::Context) {
        self.machine_ui.device_error = None;
        let serial = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        self.machine_ui.draft = Some(MachineProfile {
            id: format!("grbl-{serial}"),
            name: localization::text(ctx, "devices.new_default_name"),
            serial_port: String::new(),
            baud: 115200,
            workspace_mm: [400., 400.],
            s_max: 1000,
            version_prefix: MachineProfile::AUTOMATIC_FIRMWARE.into(),
            coordinate_mode: CoordinateMode::ManualPositioning,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        });
        self.machine_ui.draft_step = DeviceStep::Connection;
    }

    /// Show a named step of a new device draft in the open Devices dialog.
    pub(super) fn show_device_draft_step(&mut self, ctx: &egui::Context, name: &str) -> bool {
        let step = match name {
            "connection" => DeviceStep::Connection,
            "machine" => DeviceStep::Workspace,
            "review" => DeviceStep::Review,
            _ => return false,
        };
        self.begin_device_draft(ctx);
        self.machine_ui.draft_step = step;
        true
    }

    pub(super) fn running_design_job(&self) -> bool {
        let Some(runtime) = &self.machine_ui.runtime else {
            return false;
        };
        let status = runtime.status();
        matches!(status.state, RuntimeState::Running | RuntimeState::Holding)
            && self.machine_ui.active() == Some(runtime.profile())
            && !runtime.disconnect_requested()
            && !runtime.communication_stalled()
            && self.machine_ui.live_job.as_ref().is_some_and(|job| {
                !job.frozen && job.is_active() && status.plan_id.as_deref() == Some(job.plan_id())
            })
    }

    pub(super) fn machine_busy(&self) -> bool {
        self.machine_ui.busy()
    }
    /// Guided, read-only connection test: the ordinary Connect of the chosen
    /// device, then the report dialog prefilled with the outcome and the log.
    pub(super) fn start_connection_test(&mut self, ctx: &egui::Context) {
        if self.machine_ui.connected() || self.machine_ui.active().is_none() {
            return;
        }
        self.machine_ui.connection_test = true;
        self.toggle_machine_connection(ctx);
    }

    fn finish_connection_test(&mut self, ctx: &egui::Context) {
        if !self.machine_ui.connection_test {
            return;
        }
        let outcome = match self.machine_ui.runtime.as_ref().map(RuntimeHandle::status) {
            Some(status)
                if matches!(
                    status.state,
                    RuntimeState::Connecting | RuntimeState::Observing
                ) =>
            {
                return
            }
            Some(status) => (
                super::machine_status::runtime_key(status.state),
                status.message.clone(),
            ),
            None => (
                "connection.state_disconnected",
                self.machine_ui.status.clone(),
            ),
        };
        self.machine_ui.connection_test = false;
        self.machine_ui.last_check = Some(self.machine_ui.compatibility_report(ctx, outcome.0));
        self.open_connection_test_report(format!(
            "{}\n{}\n{}",
            localization::text(ctx, "machine.connection_test_report"),
            localization::text(ctx, outcome.0),
            outcome.1
        ));
    }

    pub(super) fn poll_machine(&mut self, ctx: &egui::Context) {
        self.finish_connection_test(ctx);
        self.poll_park_after_home(ctx);
        self.machine_ui.poll_ports(ctx);
        if let Some(job) = &self.machine_ui.start_job {
            let result = match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                    "Execution preparation worker stopped; no program was sent".into(),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let job = self.machine_ui.start_job.take().unwrap();
                let profile_matches = self.machine_ui.active().is_some_and(|profile| {
                    profile.id == job.profile_id
                        && crate::processing::MachineExportProfile {
                            air: self.air_plan(),
                            origin: profile.origin,
policy: match &profile.coordinate_mode { crate::machine::CoordinateMode::DeclaredBounds => crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds, crate::machine::CoordinateMode::ManualPositioning => crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning },
                            s_max: profile.s_max,
                            workspace_mm: profile.workspace_mm,
                        }
                        .fingerprint()
                        .is_ok_and(|fingerprint| fingerprint == job.profile_fingerprint)
                });
                let job_confirmation_current = job.daily.is_none() || self.job_device_confirmed();
                let daily_current = job
                    .daily
                    .as_ref()
                    .is_none_or(|context| self.daily_context_current(context));
                if job.cancel.load(Ordering::Acquire)
                    || job.revision != self.revision
                    || !profile_matches
                    || job.connection_epoch != self.machine_action_epoch()
                    || !daily_current
                    || job
                        .external
                        .as_ref()
                        .is_some_and(|c| !self.external_capture_current(c))
                    || !job_confirmation_current
                {
                    self.machine_ui.status =
                        "The document or device changed; Start was cancelled".into();
                } else {
                    match result {
                        Ok(mut snapshot) => {
                            let first_air = job.live.as_ref().map(|live| {
                                self.air_plan().whole_job
                                    || live.plan.provenance.first().is_some_and(|span| {
                                        span.start_motion == 0 && span.air_assist
                                    })
                            });
                            if let Err(error) = self.prepare_automation(&mut snapshot, first_air) {
                                self.machine_ui.status = error;
                                return;
                            }
                            if let Some(runtime) = &mut self.machine_ui.runtime {
                                if matches!(
                                    runtime.status().state,
                                    RuntimeState::Ready | RuntimeState::Complete
                                ) {
                                    let result = if let Some(admission) = job
                                        .daily
                                        .as_ref()
                                        .and_then(|context| context.admission())
                                        .or_else(|| {
                                            job.external.as_ref().map(|c| c.admission.clone())
                                        }) {
                                        runtime.start_captured(snapshot, admission)
                                    } else {
                                        runtime.start(snapshot)
                                    };
                                    match result {
                                        Err(error) => self.machine_ui.status = error,
                                        Ok(()) => {
                                            if let Some(live) = &job.live {
                                                self.track_job_air(&live.plan);
                                            }
                                            self.machine_ui.live_view = Default::default();
                                            self.machine_ui.live_open = job.live.is_some();
                                            if self.machine_ui.live_open {
                                                self.preview_open = false;
                                                ctx.request_repaint();
                                            }
                                            let table = job.line_map.try_recv().ok().flatten();
                                            self.machine_ui.live_job = job.live.map(|result| {
                                                super::live_job::LiveJob::new(
                                                    result,
                                                    table,
                                                    std::time::Instant::now(),
                                                )
                                            });
                                        }
                                    }
                                } else {
                                    self.machine_ui.status =
                                        "Controller is no longer ready for this reviewed job"
                                            .into();
                                }
                            }
                        }
                        Err(error) => {
                            self.daily.error = Some(error.clone());
                            self.machine_ui.status = error;
                        }
                    }
                }
            }
        }
        let mut clean_disconnect = false;
        if self.machine_ui.runtime.is_none() {
            if let Some(live) = &mut self.machine_ui.live_job {
                live.observe_disconnected(std::time::Instant::now());
            }
        }
        if let Some(runtime) = &mut self.machine_ui.runtime {
            let status = runtime.poll().clone();
            if let Some(live) = &mut self.machine_ui.live_job {
                live.observe(
                    std::time::Instant::now(),
                    status.state,
                    status.plan_id.as_deref(),
                    &status.progress,
                );
            }
            self.machine_ui.incidents.observe_runtime(runtime);
            clean_disconnect = runtime.disconnected_by_request()
                && !runtime.connection_alive()
                && !runtime.communication_stalled();
            let notice = (
                status.state,
                status.message.clone(),
                status.communication_issue,
            );
            if self.machine_ui.runtime_notice.as_ref() != Some(&notice) {
                use crate::{
                    diagnostics::{EventKind, MachineDiagnostic, MachineDiagnosticReason},
                    machine::{ObservationKind, ReadinessBlocker},
                };
                // The worker's final snapshot can replace Diagnostics before the UI polls.
                if !self.machine_ui.runtime_diagnostic_recorded
                    && status.observation.is_none()
                    && matches!(
                        status.state,
                        RuntimeState::Diagnostics | RuntimeState::Disconnected
                    )
                {
                    let reason = match status.readiness_blockers.first() {
                        Some(ReadinessBlocker::UnverifiedWorkOffset { axis, reason }) => {
                            Some(MachineDiagnosticReason::UnverifiedWorkOffset {
                                offset: crate::machine::OffsetRecord::G54,
                                axis: *axis,
                                reason: *reason,
                            })
                        }
                        Some(ReadinessBlocker::NonFiniteOffset { offset, axis }) => {
                            Some(MachineDiagnosticReason::NonFiniteOffset {
                                offset: *offset,
                                axis: *axis,
                            })
                        }
                        Some(ReadinessBlocker::MalformedResponse {
                            query: ObservationKind::Offsets,
                            ..
                        }) => Some(MachineDiagnosticReason::MalformedOffsets),
                        _ => None,
                    };
                    if let Some(reason) = reason {
                        self.machine_ui.runtime_diagnostic_recorded = true;
                        self.machine_ui.last_diagnostic = Some(MachineDiagnostic {
                            unix_ms: crate::diagnostics::unix_ms(),
                            reason,
                        });
                        self.diagnostics
                            .record(EventKind::MachineDiagnostics { reason });
                    }
                }
                self.machine_ui.status = status.message;
                self.machine_ui.status_semantic = None;
                self.machine_ui.runtime_notice = Some(notice);
            }
            // The worker has no GUI handle. Poll idle publication without relying
            // on user input, so cable loss reaches the visible state promptly.
            if runtime.connection_alive()
                || matches!(
                    runtime.communication_notice(),
                    Some(
                        crate::machine::CommunicationNotice::WaitingForRelease
                            | crate::machine::CommunicationNotice::Stalled {
                                port_released: false
                            }
                    )
                )
            {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            if matches!(
                status.state,
                RuntimeState::Connecting
                    | RuntimeState::Observing
                    | RuntimeState::Starting
                    | RuntimeState::Running
                    | RuntimeState::Holding
                    | RuntimeState::Stopping
            ) {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
        }
        self.poll_connection_report(ctx);
        if clean_disconnect {
            self.machine_ui.retire_ended_connection();
            self.machine_ui
                .set_semantic_status(ctx, "machine.offline", &[]);
        }
        self.poll_manual_air();
        self.poll_air_guard(ctx);
        if self.machine_ui.runtime.is_none() {
            self.machine_ui.runtime_notice = None;
        }
        if self.machine_ui.start_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn devices_modal(&mut self, ctx: &egui::Context) {
        if self.automation_modal(ctx) || !self.machine_ui.devices_open {
            return;
        }
        let connected = self.machine_ui.connected();
        let mut close_requested = false;
        let response = egui::Modal::new(egui::Id::new("sparkline-devices-modal"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 48.).clamp(320., 620.));
                ui.heading(localization::text(
                    ctx,
                    if self.machine_ui.draft.is_some() {
                        "devices.edit_heading"
                    } else {
                        "devices.title"
                    },
                ));
                ui.add_space(4.0);
                if let Some(error) = &self.machine_ui.load_error {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        localization::text(ctx, "devices.load_error"),
                    );
                    ui.collapsing(localization::text(ctx, "modifier.details"), |ui| {
                        ui.label(error);
                    });
                    ui.label(localization::text(ctx, "devices.file_preserved"));
                }
                if let Some(error) = &self.machine_ui.device_error {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        localization::text(ctx, "devices.save_error"),
                    );
                    ui.collapsing(localization::text(ctx, "modifier.details"), |ui| {
                        ui.label(error);
                    });
                }
                if self.machine_ui.draft.is_none() {
                    if !self.machine_ui.catalog.profiles.is_empty() {
                        ui.weak(localization::text(ctx, "devices.select_hint"));
                    }
                    ui.add_enabled_ui(!connected, |ui| {
                        let active = self.machine_ui.catalog.active_profile.clone();
                        let default_id = self.machine_ui.catalog.default_profile.clone();
                        let mut select_profile = None;
                        if self.machine_ui.catalog.profiles.is_empty() {
                            ui.label(localization::text(ctx, "devices.empty"));
                            super::form_controls::note(
                                ui,
                                localization::text(ctx, "devices.empty_help"),
                            );
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("device-profile-list")
                            .max_height(180.)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for profile in &self.machine_ui.catalog.profiles {
                                    let selected = active.as_deref() == Some(&profile.id);
                                    let name = if default_id.as_deref() == Some(&profile.id) {
                                        localization::text_with(
                                            ctx,
                                            "devices.default_profile",
                                            &[("name", profile.name.clone())],
                                        )
                                    } else {
                                        profile.name.clone()
                                    };
                                    // One full-width entry: identity first, then where it
                                    // connects and the declared work area.
                                    let label = format!(
                                        "{name}   —   {} · {} × {} mm",
                                        profile.serial_port,
                                        super::ui::format_measurement(ctx, profile.workspace_mm[0]),
                                        super::ui::format_measurement(ctx, profile.workspace_mm[1])
                                    );
                                    if super::form_controls::catalog_row(
                                        ui,
                                        selected,
                                        &label,
                                        ui.available_width(),
                                    )
                                    .on_hover_text(&label)
                                    .clicked()
                                    {
                                        select_profile = Some(profile.id.clone());
                                    }
                                }
                            });
                        if let Some(id) = select_profile {
                            let mut next = self.machine_ui.catalog.clone();
                            next.active_profile = Some(id);
                            match self.machine_ui.store.save(&next) {
                                Ok(()) => {
                                    self.machine_ui.catalog = next;
                                    self.machine_ui.device_error = None;
                                }
                                Err(error) => {
                                    self.machine_ui.status = error.clone();
                                    self.machine_ui.device_error = Some(error);
                                }
                            }
                        }
                        if !self.preferences.device_templates.is_empty() {
                            let mut chosen = None;
                            ui.menu_button(localization::text(ctx,"backup.associate"),|ui|{
                                for template in &self.preferences.device_templates {
                                    if ui.button(template.label()).clicked(){
                                        chosen=Some(template.clone());
                                        ui.close_menu();
                                    }
                                }
                            });
                            if let Some(template)=chosen {
                                self.begin_device_draft(ctx);
                                if let Some(draft)=&mut self.machine_ui.draft {
                                    *draft=template.draft(draft.id.clone());
                                }
                            }
                        }
                        ui.horizontal(|ui| {
                            if ui.button(localization::text(ctx, "devices.new")).clicked() {
                                self.begin_device_draft(ctx);
                            }
                            if ui
                                .add_enabled(
                                    self.machine_ui.active().is_some(),
                                    egui::Button::new(localization::text(ctx, "devices.edit")),
                                )
                                .on_disabled_hover_text(localization::text(
                                    ctx,
                                    "devices.select_first",
                                ))
                                .clicked()
                            {
                                self.machine_ui.device_error = None;
                                self.machine_ui.draft = self.machine_ui.active().cloned();
                                self.machine_ui.draft_step = DeviceStep::Connection;
                            }
                            if ui
                                .add_enabled(
                                    self.machine_ui.active().is_some(),
                                    egui::Button::new(localization::text(
                                        ctx,
                                        "devices.set_default",
                                    )),
                                )
                                .on_disabled_hover_text(localization::text(
                                    ctx,
                                    "devices.select_first",
                                ))
                                .clicked()
                            {
                                let mut next = self.machine_ui.catalog.clone();
                                next.default_profile = next.active_profile.clone();
                                match self.machine_ui.store.save(&next) {
                                    Ok(()) => {
                                        self.machine_ui.catalog = next;
                                        self.machine_ui.device_error = None;
                                    }
                                    Err(error) => {
                                        self.machine_ui.status = error.clone();
                                        self.machine_ui.device_error = Some(error);
                                    }
                                }
                            }
                            self.automation_button(ui);
                            // Removal sits apart from the everyday commands.
                            let remove = ui
                                .with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add_enabled(
                                            self.machine_ui.active().is_some(),
                                            egui::Button::new(localization::text(
                                                ctx,
                                                "devices.remove",
                                            )),
                                        )
                                        .on_disabled_hover_text(localization::text(
                                            ctx,
                                            "devices.select_first",
                                        ))
                                        .clicked()
                                    },
                                )
                                .inner;
                            if remove {
                                if let Some(id) = self.machine_ui.catalog.active_profile.clone() {
                                    let mut next = self.machine_ui.catalog.clone();
                                    next.profiles.retain(|p| p.id != id);
                                    next.active_profile =
                                        next.profiles.first().map(|profile| profile.id.clone());
                                    if next.default_profile.as_deref() == Some(&id) {
                                        next.default_profile = next.active_profile.clone();
                                    }
                                    match self.machine_ui.store.save(&next) {
                                        Ok(()) => {
                                            self.machine_ui.catalog = next;
                                            self.machine_ui.device_error = None;
                                        }
                                        Err(error) => {
                                            self.machine_ui.status = error.clone();
                                            self.machine_ui.device_error = Some(error);
                                        }
                                    }
                                }
                            }
                        });
                    });
                }
                if connected {
                    ui.colored_label(
                        ORANGE,
                        localization::text(ctx, "devices.disconnect_to_edit"),
                    );
                }
                let mut cancel_draft = false;
                let mut save_draft = false;
                let detected_ports = self.machine_ui.detected_ports.clone();
                let port_error = self
                    .machine_ui
                    .port_error
                    .clone()
                    .filter(|_| !self.machine_ui.port_discovery.timed_out);
                let port_search_label = self.machine_ui.port_search_label(ctx);
                let step = self.machine_ui.draft_step;
                let mut selected_step = step;
                let mut refresh_ports = false;
                let mut previous = false;
                let mut next_step = false;
                if let Some(draft) = &mut self.machine_ui.draft {
                    use super::form_controls::{field_row, note, numeric_field};
                    let body_height = (ctx.screen_rect().height() - 290.).clamp(220., 340.);
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        super::panel_tabs::on_surface(
                            ui,
                            "device-steps",
                            &mut selected_step,
                            &[
                                (
                                    DeviceStep::Connection,
                                    localization::text(ctx, "devices.step_connection"),
                                ),
                                (
                                    DeviceStep::Workspace,
                                    localization::text(ctx, "devices.step_machine"),
                                ),
                                (
                                    DeviceStep::Review,
                                    localization::text(ctx, "devices.step_review"),
                                ),
                            ],
                            super::panel_tabs::Placement::Top,
                            ui.visuals().window_fill(),
                        );
                        super::panel_tabs::attached_content(
                            ui,
                            super::panel_tabs::Placement::Top,
                            10,
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 8.;
                                super::form_controls::compact_fields(ui);
                                egui::ScrollArea::vertical()
                                    .id_salt(("device-editor-body", step as u8))
                                    .max_height(body_height)
                                    .min_scrolled_height(body_height)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| match step {
                                        DeviceStep::Connection => {
                                            let captions = [
                                                "devices.name",
                                                "devices.serial_port",
                                                "devices.controller",
                                                "devices.connection",
                                                "devices.control_lines",
                                            ]
                                            .map(|key| localization::text(ctx, key));
                                            let label_width =
                                                super::form_controls::label_column_width(
                                                    ui,
                                                    &captions.each_ref().map(String::as_str),
                                                );
                                            field_row(ui, label_width, &captions[0], |ui, caption| {
                                                super::form_controls::with_text_edit_style(
                                                    ui,
                                                    |ui| {
                                                        ui.add_sized(
                                                            [
                                                                DEVICE_FIELD_WIDTH,
                                                                super::form_controls::FIELD_HEIGHT,
                                                            ],
                                                            egui::TextEdit::singleline(
                                                                &mut draft.name,
                                                            ),
                                                        )
                                                    },
                                                )
                                                .labelled_by(caption);
                                            });
                                            field_row(ui, label_width, &captions[1], |ui, _| {
                                                ui.horizontal(|ui| {
                                                    egui::ComboBox::from_id_salt("device-port")
                                                        .width(DEVICE_FIELD_WIDTH)
                                                        .selected_text(
                                                            if draft.serial_port.is_empty() {
                                                                localization::text(ctx,"devices.choose_port")
                                                            } else if draft.is_simulator() {
                                                                localization::text(ctx,"devices.virtual_grbl")
                                                            } else {
                                                                draft.serial_port.clone()
                                                            },
                                                        )
                                                        .show_ui(ui, |ui| {
                                                            for port in &detected_ports {
                                                                ui.selectable_value(
                                                                    &mut draft.serial_port,
                                                                    port.path.clone(),
                                                                    format!(
                                                                        "{} · {}",
                                                                        port.path,
                                                                        port.description
                                                                    ),
                                                                );
                                                            }
                                                            if !detected_ports.is_empty() {
                                                                ui.separator();
                                                            }
                                                            ui.selectable_value(
                                                                &mut draft.serial_port,
                                                                MachineProfile::SIMULATOR_PORT.into(),
                                                                localization::text(
                                                                    ctx,
                                                                    "devices.virtual_grbl",
                                                                ),
                                                            );
                                                        });
                                                    if ui
                                                        .button(localization::text(
                                                            ctx,
                                                            "devices.refresh",
                                                        ))
                                                        .clicked()
                                                    {
                                                        refresh_ports = true;
                                                    }
                                                });
                                            });
                                            field_row(ui, label_width, &captions[2], |ui, _| {
                                                egui::ComboBox::from_id_salt(
                                                    "device-firmware-release",
                                                )
                                                .width(DEVICE_FIELD_WIDTH)
                                                .height(CONTROLLER_SELECTOR_HEIGHT)
                                                .selected_text(firmware_label(
                                                    ctx,
                                                    &draft.version_prefix,
                                                ))
                                                .show_ui(ui, |ui| {
                                                    for version in std::iter::once(
                                                        MachineProfile::AUTOMATIC_FIRMWARE,
                                                    )
                                                    .chain(
                                                        ControllerDialect::ALL
                                                            .map(ControllerDialect::key),
                                                    ) {
                                                        ui.selectable_value(
                                                            &mut draft.version_prefix,
                                                            version.into(),
                                                            firmware_label(ctx, version),
                                                        );
                                                    }
                                                });
                                            });
                                            field_row(ui, label_width, &captions[3], |ui, _| {
                                                ui.horizontal(|ui| {
                                                    egui::ComboBox::from_id_salt("device-baud")
                                                        .width(110.)
                                                        .selected_text(format!(
                                                            "{} baud",
                                                            draft.baud
                                                        ))
                                                        .show_ui(ui, |ui| {
                                                            for baud in
                                                                crate::machine::SUPPORTED_BAUD_RATES
                                                            {
                                                                ui.selectable_value(
                                                                    &mut draft.baud,
                                                                    baud,
                                                                    format!("{baud} baud"),
                                                                );
                                                            }
                                                        });
                                                    ui.weak(localization::text(
                                                        ctx,
                                                        "devices.connection_value",
                                                    ));
                                                });
                                            });
                                            field_row(ui, label_width, &captions[4], |ui, _| {
                                                use crate::machine::ControlLines;
                                                let key = |lines| match lines {
                                                    ControlLines::Asserted => {
                                                        "devices.control_lines_asserted"
                                                    }
                                                    ControlLines::Released => {
                                                        "devices.control_lines_released"
                                                    }
                                                };
                                                egui::ComboBox::from_id_salt(
                                                    "device-control-lines",
                                                )
                                                .width(DEVICE_FIELD_WIDTH)
                                                .selected_text(localization::text(
                                                    ctx,
                                                    key(draft.control_lines),
                                                ))
                                                .show_ui(ui, |ui| {
                                                    for lines in [
                                                        ControlLines::Asserted,
                                                        ControlLines::Released,
                                                    ] {
                                                        ui.selectable_value(
                                                            &mut draft.control_lines,
                                                            lines,
                                                            localization::text(ctx, key(lines)),
                                                        );
                                                    }
                                                })
                                                .response
                                                .on_hover_text(localization::text(
                                                    ctx,
                                                    "devices.control_lines_help",
                                                ));
                                            });
                                            if let Some(label) = &port_search_label {
                                                ui.label(label);
                                            }
                                            if let Some(error) = port_error {
                                                ui.colored_label(
                                                    ui.visuals().error_fg_color,
                                                    localization::text(ctx, "devices.port_error"),
                                                );
                                                ui.collapsing(
                                                    localization::text(ctx, "modifier.details"),
                                                    |ui| {
                                                        ui.label(error);
                                                    },
                                                );
                                            } else if detected_ports.is_empty() {
                                                ui.label(localization::text(
                                                    ctx,
                                                    "devices.no_ports",
                                                ));
                                            }
                                        }
                                        DeviceStep::Workspace => {
                                            let captions = [
                                                "devices.work_area",
                                                "devices.positioning_setup",
                                                super::machine_setup::origin_label(draft),
                                                "devices.s_max",
                                            ]
                                            .map(|key| localization::text(ctx, key));
                                            let label_width =
                                                super::form_controls::label_column_width(
                                                    ui,
                                                    &captions.each_ref().map(String::as_str),
                                                );
                                            field_row(ui, label_width, &captions[0], |ui, _| {
                                                ui.horizontal(|ui| {
                                                    for (axis, hint, value) in [
                                                        ("X", "devices.width_hint", 0),
                                                        ("Y", "devices.height_hint", 1),
                                                    ] {
                                                        ui.label(axis).on_hover_text(
                                                            localization::text(ctx, hint),
                                                        );
                                                        numeric_field(
                                                            ui,
                                                            crate::app::numeric_stepper::DragValue::new(
                                                                &mut draft.workspace_mm[value],
                                                            )
                                                            .suffix(" mm"),
                                                            DEVICE_NUMBER_WIDTH,
                                                        );
                                                    }
                                                });
                                            });
                                            field_row(ui, label_width, &captions[1], |ui, _| {
                                                super::machine_setup::positioning_setup(ui, draft);
                                                note(
                                                    ui,
                                                    localization::text(
                                                        ctx,
                                                        super::machine_setup::setup_hint(draft),
                                                    ),
                                                );
                                            });
                                            field_row(ui, label_width, &captions[2], |ui, _| {
                                                ui.horizontal(|ui| {
                                                    super::machine_setup::origin_corner_selector(
                                                        ui,
                                                        &mut draft.origin,
                                                    );
                                                    ui.label(localization::text(
                                                        ctx,
                                                        draft.origin.label_key(),
                                                    ));
                                                });
                                                note(
                                                    ui,
                                                    localization::text(
                                                        ctx,
                                                        if draft.coordinate_mode
                                                            == CoordinateMode::ManualPositioning
                                                        {
                                                            "devices.axis_orientation_hint"
                                                        } else {
                                                            "devices.origin_hint"
                                                        },
                                                    ),
                                                );
                                            });
                                            field_row(ui, label_width, &captions[3], |ui, caption| {
                                                numeric_field(
                                                    ui,
                                                    crate::app::numeric_stepper::DragValue::new(
                                                        &mut draft.s_max,
                                                    )
                                                    .range(1..=1_000_000),
                                                    DEVICE_NUMBER_WIDTH,
                                                )
                                                .labelled_by(caption);
                                            });
                                        }
                                        DeviceStep::Review => {
                                            super::form_controls::section_title(
                                                ui,
                                                localization::text(ctx, "devices.review_title"),
                                            );
                                            egui::Grid::new("device-review")
                                                .num_columns(2)
                                                .spacing([18., 6.])
                                                .show(ui, |ui| {
                                                    for (label, value) in [
                                                        (
                                                            localization::text(ctx, "devices.device"),
                                                            draft.name.clone(),
                                                        ),
                                                        (
                                                            localization::text(ctx, "devices.port"),
                                                            if draft.serial_port.is_empty() { localization::text(ctx,"devices.choose_port") } else { draft.serial_port.clone() },
                                                        ),
                                                        (
                                                            localization::text(
                                                                ctx,
                                                                "devices.controller",
                                                            ),
                                                            firmware_label(ctx, &draft.version_prefix),
                                                        ),
                                                        (
                                                            localization::text(
                                                                ctx,
                                                                "devices.work_area",
                                                            ),
                                                            format!(
                                                                "{} × {} mm",
                                                                super::ui::format_measurement(
                                                                    ctx,
                                                                    draft.workspace_mm[0]
                                                                ),
                                                                super::ui::format_measurement(
                                                                    ctx,
                                                                    draft.workspace_mm[1]
                                                                )
                                                            ),
                                                        ),
                                                        (
                                                            localization::text(
                                                                ctx,
                                                                "devices.positioning_setup",
                                                            ),
                                                            localization::text(
                                                                ctx,
                                                                super::machine_setup::setup_label(
                                                                    draft,
                                                                ),
                                                            ),
                                                        ),
                                                        (
                                                            localization::text(ctx, "devices.homing"),
                                                            localization::text(
                                                                ctx,
                                                                if draft.homing
                                                                    == HomingAssumption::Manual
                                                                {
                                                                    "devices.homing_none"
                                                                } else {
                                                                    "devices.homing_controller"
                                                                },
                                                            ),
                                                        ),
                                                        (
                                                            localization::text(
                                                                ctx,
                                                                super::machine_setup::origin_label(
                                                                    draft,
                                                                ),
                                                            ),
                                                            localization::text(
                                                                ctx,
                                                                draft.origin.label_key(),
                                                            ),
                                                        ),
                                                        (
                                                            localization::text(
                                                                ctx,
                                                                "devices.power_range",
                                                            ),
                                                            format!("S0–S{}", draft.s_max),
                                                        ),
                                                    ] {
                                                        ui.label(label);
                                                        ui.label(value);
                                                        ui.end_row();
                                                    }
                                                });
                                            note(
                                                ui,
                                                localization::text(ctx, "devices.save_safety"),
                                            );
                                        }
                                    });
                            },
                        );
                    });
                    let forward_label = localization::text(
                        ctx,
                        if step == DeviceStep::Review {
                            "devices.save"
                        } else {
                            "devices.next"
                        },
                    );
                    let (cancelled, back, forward) =
                        super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                            footer.guided(
                                ui,
                                step != DeviceStep::Connection,
                                &forward_label,
                                !draft.serial_port.is_empty(),
                                &localization::text(ctx,"devices.choose_port"),
                            )
                        });
                    cancel_draft = cancelled;
                    previous = back;
                    if step == DeviceStep::Review {
                        save_draft = forward;
                    } else {
                        next_step = forward;
                    }
                }
                if refresh_ports {
                    self.machine_ui.refresh_ports();
                }
                if selected_step != step {
                    self.machine_ui.draft_step = selected_step;
                }
                if previous {
                    self.machine_ui.draft_step = match step {
                        DeviceStep::Workspace => DeviceStep::Connection,
                        DeviceStep::Review => DeviceStep::Workspace,
                        DeviceStep::Connection => DeviceStep::Connection,
                    };
                }
                if next_step {
                    self.machine_ui.draft_step = match step {
                        DeviceStep::Connection => DeviceStep::Workspace,
                        DeviceStep::Workspace => DeviceStep::Review,
                        DeviceStep::Review => DeviceStep::Review,
                    };
                }
                if cancel_draft {
                    self.machine_ui.draft = None;
                    self.machine_ui.device_error = None;
                }
                if save_draft {
                    let candidate = self.machine_ui.draft.as_ref().unwrap().clone();
                    match candidate.validate().and_then(|_| {
                        let mut next = self.machine_ui.catalog.clone();
                        if let Some(existing) =
                            next.profiles.iter_mut().find(|p| p.id == candidate.id)
                        {
                            *existing = candidate.clone();
                        } else {
                            next.profiles.push(candidate.clone());
                        }
                        next.active_profile = Some(candidate.id.clone());
                        if next.default_profile.is_none() {
                            next.default_profile = Some(candidate.id.clone());
                        }
                        let mut paired=self.machine_ui.preferences.clone();
                        crate::preferences::transfer::operations::pair(&mut paired, &candidate)?;
                        self.machine_ui.store.save(&next)?;
                        self.machine_ui.catalog = next;
                        if paired!=self.machine_ui.preferences {
                            self.machine_ui.preferences_store.save(&paired)?;
                            self.machine_ui.preferences=paired;
                        }
                        Ok(())
                    }) {
                        Ok(()) => {
                            self.machine_ui.draft = None;
                            self.machine_ui.load_error = None;
                            self.machine_ui.device_error = None;
                        }
                        Err(error) => {
                            self.machine_ui.status = error.clone();
                            self.machine_ui.device_error = Some(error);
                        }
                    }
                }
                if self.machine_ui.draft.is_none() {
                    ui.separator();
                    close_requested |=
                        super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                            footer.close(ui)
                        });
                }
            });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("devices-modal-473"), response.response.rect)
        });
        if close_requested || response.should_close() {
            self.machine_ui.devices_open = false;
            self.machine_ui.draft = None;
        }
    }

    fn daily_placement_blocker(&self) -> Option<&'static str> {
        if self.machine_ui.bed_blocked() {
            Some("machine.bed_guidance")
        } else if self.daily.options.start == super::daily_processing::StartFrom::FixedPoint
            && self.daily_fixed_position().is_none()
        {
            Some("daily.need_fixed_point")
        } else {
            None
        }
    }

    pub(super) fn frame_available(&self) -> bool {
        self.daily_placement_blocker().is_none()
            && !self.machine_busy()
            && self.job.is_none()
            && self.machine_ui.start_job.is_none()
    }
    fn frame_position_ready(&self) -> bool {
        let Some(editor) = &self.machine_ui.frame_editor else {
            return false;
        };
        self.machine_ui.runtime.as_ref().is_some_and(|r| {
            r.require_bed_reference().is_ok()
                && matches!(
                    r.status().state,
                    RuntimeState::Ready | RuntimeState::Complete
                )
                && r.fresh_work_position(std::time::Duration::from_secs(2))
                    .is_some()
                && r.status().position_observed_ms.is_some_and(|stamp| {
                    editor
                        .position_after_ms
                        .is_none_or(|previous| stamp > previous)
                })
        })
    }
    fn refresh_frame_position(&mut self) {
        if self.machine_ui.frame_status_query.elapsed() >= std::time::Duration::from_millis(500) {
            if let Some(runtime) = &mut self.machine_ui.runtime {
                if matches!(
                    runtime.status().state,
                    RuntimeState::Ready | RuntimeState::Complete
                ) {
                    let _ = runtime.query("?");
                }
            }
            self.machine_ui.frame_status_query = std::time::Instant::now();
        }
    }
    pub(super) fn open_frame_review(&mut self) {
        if !self.daily_preview_current() || !self.frame_available() {
            self.machine_ui.status =
                "Create Preview and finish the current operation before opening Frame".into();
            return;
        }
        let Some(preview) = &self.preview else {
            self.machine_ui.status = "Create and review Preview before Frame".into();
            return;
        };
        if let Some(runtime) = &mut self.machine_ui.runtime {
            if matches!(
                runtime.status().state,
                RuntimeState::Ready | RuntimeState::Complete
            ) {
                let _ = runtime.query("?");
            }
        }
        self.machine_ui.frame_status_query = std::time::Instant::now();
        self.machine_ui.frame_job = None;
        self.machine_ui.frame_editor = Some(FrameEditor {
            source_revision: self.revision,
            page_id: self.doc.active_page,
            outline: None,
            outline_requested: None,
            outline_job: None,
            texture: None,
            reference_image: None,
            reference_hull: None,
            head_target_dirty: false,
            placement_position: None,
            absolute_target: [0., 0.],
            position_after_ms: self
                .machine_ui
                .runtime
                .as_ref()
                .and_then(|r| r.status().position_observed_ms),
            draft: crate::machine::FramePlacementDraft {
                shape: crate::machine::FrameShape::Rectangle,
                plan_id: preview.plan.id.clone(),
                anchor: crate::machine::FrameAnchor::BottomLeft,
                mode: if self.machine_ui.runtime.is_some() {
                    crate::machine::FramePlacementMode::FreshCurrent
                } else {
                    crate::machine::FramePlacementMode::Absolute([0., 0.])
                },
                feed_mm_min: self
                    .machine_ui
                    .active()
                    .and_then(|profile| {
                        self.preferences
                            .motion
                            .frame_feed_by_device
                            .get(&profile.id)
                            .copied()
                    })
                    .unwrap_or(self.machine_ui.jog_feed_mm_min),
            },
            error: None,
            power_mode: FramePowerMode::LaserOff,
            power_s: self
                .machine_ui
                .active()
                .map(|profile| (profile.s_max / 100).max(1))
                .unwrap_or(1),
            zoom_content: true,
            requested_action: false,
            head_target: self
                .machine_ui
                .runtime
                .as_ref()
                .and_then(|r| r.fresh_work_position(std::time::Duration::from_secs(2)))
                .unwrap_or([0.; 2]),
        });
    }

    fn frame_guard_current(&self, guard: &FrameReviewGuard) -> bool {
        self.daily_preview_current()
            && self.revision == guard.revision
            && self.doc.active_page == guard.page_id
            && self
                .preview
                .as_ref()
                .is_some_and(|p| p.plan.id == guard.plan_id)
            && self.machine_ui.active() == Some(&guard.profile)
            && self.machine_ui.runtime.as_ref().is_some_and(|runtime| {
                matches!(
                    runtime.status().state,
                    RuntimeState::Ready | RuntimeState::Complete
                ) && runtime
                    .status()
                    .observation
                    .as_ref()
                    .is_some_and(|o| o.connection_epoch == guard.connection_epoch)
                    && runtime
                        .fresh_work_position(std::time::Duration::from_secs(2))
                        .and_then(|p| crate::machine::quantize_frame_point(p).ok())
                        == Some(guard.start_um)
            })
    }

    fn prepare_frame(&mut self) -> Result<(), String> {
        if !self.frame_position_ready() {
            return Err(
                "Wait for a new current-position observation before reviewing Frame".into(),
            );
        }
        let editor = self
            .machine_ui
            .frame_editor
            .as_ref()
            .ok_or("Open Frame first")?;
        let draft = editor.draft.clone();
        let outline = editor
            .outline
            .as_ref()
            .filter(|o| o.shape == draft.shape)
            .cloned()
            .ok_or("Wait for the complete Frame outline")?;
        if editor.source_revision != self.revision || editor.page_id != self.doc.active_page {
            return Err("Frame source changed; reopen it".into());
        }
        let position = self.position_guard()?;
        let preview = self.preview.as_ref().ok_or("Review Preview again")?;
        if preview.plan.id != draft.plan_id {
            return Err("The plan changed; reopen Frame".into());
        }
        let plan = preview.plan.clone();
        if plan.is_placed() {
            let translation = crate::machine::frame_outline_translation(
                &outline,
                draft.anchor,
                match draft.mode {
                    crate::machine::FramePlacementMode::Absolute(target) => target,
                    crate::machine::FramePlacementMode::FreshCurrent => position
                        .profile
                        .origin
                        .map_point(position.current, position.profile.workspace_mm),
                },
            )?;
            if translation != [0, 0] {
                return Err("Frame must retain the finalized daily placement".into());
            }
        }
        let profile = position.profile.clone();
        let guard = FrameReviewGuard {
            revision: self.revision,
            page_id: self.doc.active_page,
            plan_id: plan.id.clone(),
            profile: profile.clone(),
            connection_epoch: position.connection_epoch,
            start_um: crate::machine::quantize_frame_point(position.current)?,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.machine_ui.frame_job = Some(FrameJob {
            rx,
            cancel,
            guard,
            power_mode: editor.power_mode,
            power_s: editor.power_s,
            draft: editor.draft.clone(),
        });
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                crate::machine::build_placed_outline_cancellable(
                    &profile,
                    &draft,
                    &outline,
                    position.current,
                    &worker_cancel,
                )
                .and_then(|proposal| {
                    let execution = crate::machine::DirectFrame::admit(&proposal, &worker_cancel)?;
                    Ok(PreparedFrame {
                        proposal,
                        execution,
                    })
                })
            })
            .unwrap_or_else(|_| Err("Frame preparation failed safely".into()));
            let _ = tx.send(result);
        });
        Ok(())
    }

    fn poll_frame_outline(&mut self) {
        let Some(editor) = &mut self.machine_ui.frame_editor else {
            return;
        };
        if editor.source_revision != self.revision
            || editor.page_id != self.doc.active_page
            || self
                .preview
                .as_ref()
                .is_none_or(|p| p.plan.id != editor.draft.plan_id)
        {
            editor.outline_job = None;
            editor.outline = None;
            editor.error = Some("Frame source changed; close and reopen it".into());
            return;
        }
        if let Some(job) = &editor.outline_job {
            if job.shape != editor.draft.shape {
                editor.outline_job = None;
            }
        }
        let result = editor
            .outline_job
            .as_ref()
            .and_then(|job| match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Frame outline worker stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(result) = result {
            editor.outline_job = None;
            match result {
                Ok(FrameOutlineResult {
                    outline,
                    hull,
                    image,
                }) if outline.source_plan_id == editor.draft.plan_id
                    && outline.shape == editor.draft.shape =>
                {
                    if self
                        .preview
                        .as_ref()
                        .is_some_and(|preview| preview.plan.is_placed())
                    {
                        let point = crate::machine::frame_anchor(
                            outline.source_bounds_um,
                            editor.draft.anchor,
                        );
                        let target = point.map(|value| f64::from(value) / 1000.);
                        editor.absolute_target = target;
                        editor.draft.mode = crate::machine::FramePlacementMode::Absolute(target);
                    }
                    editor.error = hull.as_ref().err().cloned();
                    editor.reference_hull = hull.ok().map(Arc::new);
                    editor.reference_image = Some(image);
                    editor.outline = Some(Arc::new(outline));
                }
                Ok(_) => editor.error = Some("Frame outline identity mismatch".into()),
                Err(error) => editor.error = Some(error),
            }
        }
        if editor.outline_requested != Some(editor.draft.shape) {
            editor.outline_job = None;
            editor.outline = None;
            editor.error = None;
            let shape = editor.draft.shape;
            editor.outline_requested = Some(shape);
            let preview = self.preview.as_ref().unwrap();
            let plan = preview.plan.clone();
            let pixels = preview.display.flat.clone();
            let dimensions = [preview.width, preview.height];
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = cancel.clone();
            let (tx, rx) = mpsc::channel();
            editor.outline_job = Some(FrameOutlineJob { rx, cancel, shape });
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    let outline = crate::machine::build_frame_outline_cancellable(
                        &plan,
                        shape,
                        &worker_cancel,
                    )?;
                    let hull = if shape == crate::machine::FrameShape::Hull {
                        Ok(outline.clone())
                    } else {
                        crate::machine::build_frame_outline_cancellable(
                            &plan,
                            crate::machine::FrameShape::Hull,
                            &worker_cancel,
                        )
                    };
                    let image =
                        super::frame_preview::reference_image(&pixels, dimensions, &worker_cancel)?;
                    Ok(FrameOutlineResult {
                        outline,
                        hull,
                        image,
                    })
                })
                .unwrap_or_else(|_| Err("Frame outline failed safely".into()));
                let _ = tx.send(result);
            });
        }
    }

    fn cancel_frame(&mut self) {
        self.machine_ui.frame_job = None;
        self.machine_ui.low_power_frame_job = None;
        self.machine_ui.frame_editor = None;
    }

    fn frame_placement_modal(&mut self, ctx: &egui::Context) {
        if self.machine_ui.frame_editor.is_none() || self.machine_ui.operation_review.is_some() {
            return;
        }
        self.poll_frame_outline();
        self.refresh_frame_position();
        let position_ready = self.frame_position_ready();
        let connected = self.machine_ui.connected();
        let current_position = self
            .machine_ui
            .runtime
            .as_ref()
            .and_then(|r| r.fresh_work_position(std::time::Duration::from_secs(2)))
            .map(|point| {
                self.machine_ui.active().map_or(point, |profile| {
                    profile.origin.map_point(point, profile.workspace_mm)
                })
            });
        let frame_profile = self.machine_ui.active().cloned();
        let frame_coordinates = |point| {
            frame_profile
                .as_ref()
                .map_or(point, |p| p.origin.map_point(point, p.workspace_mm))
        };
        let frame_page = self
            .doc
            .pages
            .iter()
            .find(|page| page.id == self.doc.active_page)
            .map(|page| [0., 0., page.size[0], page.size[1]]);
        let preview = self.preview.as_ref();
        let daily_placed = preview.is_some_and(|preview| preview.plan.is_placed());
        let low_power_s_max = self.machine_ui.active().map(|profile| profile.s_max);
        let low_power_cap = low_power_s_max.map(|s_max| s_max / 20);
        let decimals = self.preferences.display.decimal_places as usize;
        let mut cancel = false;
        let prepare = self.machine_ui.frame_editor.as_ref().is_some_and(|e| {
            e.requested_action && e.outline.as_ref().is_some_and(|o| o.shape == e.draft.shape)
        });
        if prepare {
            self.machine_ui
                .frame_editor
                .as_mut()
                .unwrap()
                .requested_action = false;
        }
        let execution_state = self.machine_ui.runtime.as_ref().map(|r| r.status().state);
        let active_frame = matches!(
            execution_state,
            Some(
                RuntimeState::Starting
                    | RuntimeState::Running
                    | RuntimeState::Holding
                    | RuntimeState::Stopping
            )
        );
        let preparing =
            self.machine_ui.frame_job.is_some() || self.machine_ui.low_power_frame_job.is_some();
        let busy = active_frame || preparing;
        let mut move_head = None;
        let mut save_feed = false;
        let mut frame_control = None;
        let response = egui::Modal::new(egui::Id::new("frame-placement"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(660., 920.));
                ui.heading(localization::text(ctx, "frame.placement_settings"));
                let editor = self.machine_ui.frame_editor.as_mut().unwrap();
                ui.set_min_height(420.);
                if let Some(image) = editor.reference_image.take() {
                    editor.texture = Some(ctx.load_texture(
                        "frame-reviewed-plan",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                if !editor.head_target_dirty {
                    if let Some(current) = current_position {
                        editor.head_target = current;
                    }
                }
                ui.horizontal_top(|ui| {
                    ui.set_max_height(350.);
                    egui::ScrollArea::vertical()
                        .max_width(230.)
                        .id_salt("frame-settings-scroll")
                        .max_height((ctx.screen_rect().height() - 190.).max(220.))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(230.);
                                ui.add_enabled_ui(!busy, |ui| {
                                    ui.strong(localization::text(ctx, "frame.settings"))
                                        .context_menu(|ui| {
                                            ui.add_enabled_ui(!busy, |ui| {
                                                let current = matches!(
                                            editor.draft.mode,
                                            crate::machine::FramePlacementMode::FreshCurrent
                                        );
                                                ui.add_enabled_ui(!daily_placed, |ui| {
                                                    ui.horizontal_wrapped(|ui| {
                                                        if ui
                                                            .add_enabled(
                                                                current_position.is_some(),
                                                                egui::Button::new(
                                                                    super::form_controls::selected_text(
                                                                        ui,
                                                                        localization::text(
                                                                            ctx,
                                                                            "frame.current",
                                                                        ),
                                                                        current,
                                                                    ),
                                                                )
                                                                .selected(current),
                                                            )
                                                            .on_disabled_hover_text(
                                                                localization::text(
                                                                    ctx,
                                                                    "frame.current_unavailable",
                                                                ),
                                                            )
                                                            .clicked()
                                                        {
                                                            editor.draft.mode =
                                                crate::machine::FramePlacementMode::FreshCurrent;
                                                        }
                                                        if ui
                                                            .selectable_label(
                                                                !current,
                                                                localization::text(
                                                                    ctx,
                                                                    "frame.absolute",
                                                                ),
                                                            )
                                                            .clicked()
                                                        {
                                                            editor.draft.mode =
                                                    crate::machine::FramePlacementMode::Absolute(
                                                        editor.absolute_target,
                                                    );
                                                        }
                                                    });
                                                    let mut target = match editor.draft.mode {
                                            crate::machine::FramePlacementMode::Absolute(
                                                target,
                                            ) => target,
                                            crate::machine::FramePlacementMode::FreshCurrent => {
                                                current_position.unwrap_or([0., 0.])
                                            }
                                        };
                                                    target = frame_coordinates(target);
                                                    ui.add_enabled_ui(!current, |ui| {
                                                        ui.horizontal(|ui| {
                                                            ui.label("X");
                                                            super::form_controls::numeric_field(
                                                    ui,
                                                    crate::app::numeric_stepper::DragValue::new(
                                                        &mut target[0],
                                                    )
                                                    .speed(0.1)
                                                    .fixed_decimals(decimals)
                                                    .suffix(" mm"),
                                                    100.,
                                                );
                                                            ui.label("Y");
                                                            super::form_controls::numeric_field(
                                                    ui,
                                                    crate::app::numeric_stepper::DragValue::new(
                                                        &mut target[1],
                                                    )
                                                    .speed(0.1)
                                                    .fixed_decimals(decimals)
                                                    .suffix(" mm"),
                                                    100.,
                                                );
                                                        });
                                                    });
                                                    if !current {
                                                        target = frame_coordinates(target);
                                                        editor.absolute_target = target;
                                                        editor.draft.mode =
                                                    crate::machine::FramePlacementMode::Absolute(
                                                        target,
                                                    );
                                                    }
                                                });
                                                ui.label(localization::text(ctx, "frame.anchor"));
                                                let mut selected_anchor =
                                                    crate::machine::FrameAnchor::ALL
                                                        .iter()
                                                        .position(|anchor| {
                                                            *anchor == editor.draft.anchor
                                                        })
                                                        .unwrap();
                                                let anchor_response =
                                                    super::ui::job_anchor_selector(
                                                        ui,
                                                        &mut selected_anchor,
                                                        !daily_placed,
                                                    );
                                                #[cfg(test)]
                                                ctx.data_mut(|data| {
                                                    data.insert_temp(
                                                        egui::Id::new("frame-anchor-layout-242"),
                                                        anchor_response.rect,
                                                    )
                                                });
                                                #[cfg(not(test))]
                                                let _ = anchor_response;
                                                editor.draft.anchor =
                                                    crate::machine::FrameAnchor::ALL
                                                        [selected_anchor];
                                            });
                                        });
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            [64., 24.],
                                            egui::Label::new(localization::text(ctx, "frame.feed")),
                                        );
                                        let feed_response = super::form_controls::numeric_field(
                                            ui,
                                            crate::app::numeric_stepper::DragValue::new(
                                                &mut editor.draft.feed_mm_min,
                                            )
                                            .range(1.0..=10000.0)
                                            .fixed_decimals(decimals)
                                            .suffix(" mm/min"),
                                            FRAME_FIELD_WIDTH,
                                        );
                                        feed_response
                                            .clone()
                                            .on_hover_text(localization::text(
                                                ctx,
                                                "frame.feed_help",
                                            ))
                                            .context_menu(|ui| {
                                                save_feed = ui
                                                    .button(localization::text(
                                                        ctx,
                                                        "frame.save_feed",
                                                    ))
                                                    .clicked();
                                            });
                                        #[cfg(test)]
                                        ctx.data_mut(|data| {
                                            data.insert_temp(
                                                egui::Id::new("frame-feed-layout-242"),
                                                feed_response.rect,
                                            )
                                        });
                                        #[cfg(not(test))]
                                        let _ = feed_response;
                                    });
                                    let mut low_power =
                                        editor.power_mode == FramePowerMode::LowPower;
                                    if ui
                                        .add_enabled(
                                            connected && low_power_cap.is_some_and(|cap| cap > 0),
                                            egui::Checkbox::new(
                                                &mut low_power,
                                                localization::text(ctx, "frame.low_power_checkbox"),
                                            ),
                                        )
                                        .on_hover_text(localization::text(
                                            ctx,
                                            "frame.power_warning",
                                        ))
                                        .changed()
                                    {
                                        editor.power_mode = if low_power {
                                            FramePowerMode::LowPower
                                        } else {
                                            FramePowerMode::LaserOff
                                        };
                                    }
                                    if low_power {
                                        let s_max = low_power_s_max.unwrap_or(1000);
                                        let cap = low_power_cap.unwrap_or(0);
                                        let mut percent =
                                            editor.power_s as f64 * 100. / s_max as f64;
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                [64., 24.],
                                                egui::Label::new(localization::text(ctx, "power")),
                                            );
                                            if super::form_controls::numeric_field(
                                                ui,
                                                crate::app::numeric_stepper::DragValue::new(
                                                    &mut percent,
                                                )
                                                .range((100. / s_max as f64)..=5.)
                                                .fixed_decimals(2),
                                                106.,
                                            )
                                            .changed()
                                            {
                                                editor.power_s = ((percent * s_max as f64 / 100.)
                                                    .round()
                                                    as u32)
                                                    .clamp(1, cap.max(1));
                                            }
                                            ui.label("%");
                                        });
                                    }
                                });
                                ui.checkbox(
                                    &mut editor.zoom_content,
                                    localization::text(ctx, "frame.zoom_content"),
                                );
                                ui.add_space(20.);
                                ui.separator();
                                ui.strong(localization::text(ctx, "frame.head_position"));
                                ui.label(localization::text(ctx, "frame.head_hint"));
                                ui.add_enabled_ui(position_ready && !busy, |ui| {
                                    let mut head_display = frame_coordinates(editor.head_target);
                                    for (axis, label) in ["X", "Y"].iter().enumerate() {
                                        ui.horizontal(|ui| {
                                            ui.add_sized([64., 24.], egui::Label::new(*label));
                                            let response = super::form_controls::numeric_field(
                                                ui,
                                                crate::app::numeric_stepper::DragValue::new(
                                                    &mut head_display[axis],
                                                )
                                                .fixed_decimals(decimals)
                                                .suffix(" mm"),
                                                FRAME_FIELD_WIDTH,
                                            );
                                            #[cfg(test)]
                                            ctx.data_mut(|data| {
                                                data.insert_temp(
                                                    egui::Id::new(("frame-head-layout-333", axis)),
                                                    response.rect,
                                                )
                                            });
                                            editor.head_target_dirty |= response.changed();
                                        });
                                    }
                                    editor.head_target = frame_coordinates(head_display);
                                    if ui
                                        .add_sized(
                                            [230., 32.],
                                            egui::Button::new(localization::text(
                                                ctx,
                                                "frame.move_head",
                                            )),
                                        )
                                        .clicked()
                                    {
                                        move_head = Some(editor.head_target);
                                        editor.head_target_dirty = false;
                                    }
                                });
                            });
                        });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width()).max(340.));
                        if let Some(outline) = editor
                            .outline
                            .as_ref()
                            .filter(|o| o.shape == editor.draft.shape)
                        {
                            let selected_head = super::frame_preview::show(
                                ui,
                                outline,
                                &editor.draft,
                                current_position,
                                editor.texture.as_ref(),
                                preview.map(|p| p.plan.display_bounds),
                                super::frame_preview::View {
                                    device: frame_profile.as_ref(),
                                    sheet: frame_page,
                                    placement_position: editor.placement_position,
                                    zoom_content: editor.zoom_content,
                                    hull: editor.reference_hull.as_deref(),
                                },
                            );
                            if let Some(target) = selected_head {
                                editor.head_target = target;
                                editor.head_target_dirty = false;
                                if position_ready && !busy {
                                    move_head = Some(target);
                                }
                            }
                        } else {
                            super::frame_preview::pending(ui);
                        }
                        if connected && !position_ready && !active_frame {
                            ui.label(localization::text(ctx, "frame.wait_position"));
                        }
                        if let Some(error) = &editor.error {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                localization::text(ctx, "frame.error"),
                            );
                            ui.collapsing(localization::text(ctx, "modifier.details"), |ui| {
                                super::machine_status::show(
                                    ui,
                                    super::machine_status::presentation(ctx, error, None, None),
                                );
                            });
                        }
                        if preparing {
                            ui.spinner();
                            ui.label(localization::text(ctx, "frame.preparing"));
                        }
                    });
                });
                // The footer belongs to the modal, independently of preview/form height.
                ui.add_space((420. - (ui.cursor().top() - ui.min_rect().top()) - 48.).max(0.));
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 32.),
                    egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        let close = super::icons::sized_labeled_action(
                            ui,
                            "action-close",
                            &localization::text(ctx, "close"),
                            true,
                            BLUE,
                            egui::vec2(90., 32.),
                            false,
                        );
                        #[cfg(test)]
                        ctx.data_mut(|data| {
                            data.insert_temp(egui::Id::new("frame-close-layout-333"), close.rect)
                        });
                        cancel = close.clicked();
                        for (shape, key) in [
                            (crate::machine::FrameShape::Hull, "frame.hull_action"),
                            (
                                crate::machine::FrameShape::Rectangle,
                                "frame.rectangle_action",
                            ),
                        ] {
                            let stop_slot = active_frame && editor.draft.shape == shape;
                            let action = if stop_slot {
                                ui.add_enabled(
                                    execution_state != Some(RuntimeState::Stopping),
                                    egui::Button::new(localization::text(ctx, "frame.stop"))
                                        .min_size(egui::vec2(175., 32.)),
                                )
                            } else {
                                super::icons::sized_labeled_action(
                                    ui,
                                    if shape == crate::machine::FrameShape::Rectangle {
                                        "frame-rectangle"
                                    } else {
                                        "frame-hull"
                                    },
                                    &localization::text(ctx, key),
                                    !busy && position_ready,
                                    if shape == crate::machine::FrameShape::Rectangle {
                                        BLUE
                                    } else {
                                        ORANGE
                                    },
                                    egui::vec2(175., 32.),
                                    false,
                                )
                                .on_disabled_hover_text(
                                    localization::text(ctx, "frame.review_unavailable"),
                                )
                            };
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new(("frame-action-layout-333", key)),
                                    action.rect,
                                )
                            });
                            if action.clicked() && stop_slot {
                                frame_control = Some("machine.stop");
                            } else if action.clicked() {
                                editor.draft.shape = shape;
                                editor.placement_position = current_position;
                                editor.requested_action = true;
                            }
                        }
                    },
                );
            });
        if cancel && active_frame {
            frame_control = Some("machine.stop");
        }
        if let Some(control) = frame_control {
            if let Some(runtime) = &self.machine_ui.runtime {
                let result = match control {
                    "machine.hold" => runtime.hold(),
                    "machine.resume" => runtime.resume(),
                    _ => runtime.stop(),
                };
                if let Err(error) = result {
                    self.machine_ui.status = error;
                }
            }
        }
        if cancel || response.should_close() {
            self.cancel_frame();
            return;
        }
        if save_feed {
            if let Some(profile) = self.machine_ui.active() {
                let mut preferences = self.preferences.clone();
                preferences.motion.frame_feed_by_device.insert(
                    profile.id.clone(),
                    self.machine_ui
                        .frame_editor
                        .as_ref()
                        .unwrap()
                        .draft
                        .feed_mm_min,
                );
                match crate::preferences::save_preferences_atomic(
                    &self.preferences_path,
                    &preferences,
                ) {
                    Ok(()) => self.preferences = preferences,
                    Err(error) => {
                        self.machine_ui.frame_editor.as_mut().unwrap().error =
                            Some(error.to_string())
                    }
                }
            }
        }
        if let Some(target) = move_head {
            let old_feed = self.machine_ui.jog_feed_mm_min;
            self.machine_ui.jog_feed_mm_min = self
                .machine_ui
                .frame_editor
                .as_ref()
                .unwrap()
                .draft
                .feed_mm_min;
            let result = self.position_guard().and_then(|guard| {
                let native = guard
                    .profile
                    .origin
                    .map_point(target, guard.profile.workspace_mm);
                self.open_machine_position_review(
                    localization::locale(ctx),
                    native,
                    localization::text(ctx, "frame.head_position"),
                    guard,
                )
            });
            self.machine_ui.jog_feed_mm_min = old_feed;
            if let Err(error) = result {
                self.machine_ui.frame_editor.as_mut().unwrap().error = Some(error);
            }
        }
        if prepare {
            if let Err(error) = self.prepare_frame() {
                self.machine_ui.frame_editor.as_mut().unwrap().error = Some(error);
            }
        }
        let result = self
            .machine_ui
            .frame_job
            .as_ref()
            .and_then(|job| match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Frame worker stopped; review again".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(result) = result {
            let job = self.machine_ui.frame_job.take().unwrap();
            let result = if self.frame_guard_current(&job.guard)
                && self.machine_ui.frame_editor.as_ref().is_some_and(|editor| {
                    editor.power_mode == job.power_mode
                        && editor.power_s == job.power_s
                        && editor.draft == job.draft
                }) {
                result
            } else {
                Err("The plan, device or current position changed; review Frame again".into())
            };
            match result {
                Ok(prepared) => {
                    let proposal = prepared.proposal;
                    if proposal.source_plan_id != job.guard.plan_id
                        || proposal.start_um != job.guard.start_um
                    {
                        self.machine_ui.frame_editor.as_mut().unwrap().error =
                            Some("Frame worker identity mismatch; review again".into());
                        return;
                    }
                    debug_assert_eq!(
                        proposal.source_bounds_um[0].checked_add(proposal.translation_um[0]),
                        Some(proposal.perimeter_um[0][0])
                    );
                    let draft = &self.machine_ui.frame_editor.as_ref().unwrap().draft;
                    let heading = format!(
                        "{} · {} · {:.0} mm/min\n",
                        localization::text(
                            ctx,
                            &format!(
                                "frame.anchor.{}",
                                crate::machine::FrameAnchor::ALL
                                    .iter()
                                    .position(|a| *a == draft.anchor)
                                    .unwrap()
                            )
                        ),
                        localization::text(
                            ctx,
                            if matches!(
                                draft.mode,
                                crate::machine::FramePlacementMode::FreshCurrent
                            ) {
                                "frame.current"
                            } else {
                                "frame.absolute"
                            }
                        ),
                        draft.feed_mm_min
                    );
                    let route_detail = localization::text_with(
                        ctx,
                        "frame.review_detail",
                        &[
                            (
                                "target",
                                format!(
                                    "X{:.3} Y{:.3}",
                                    proposal.anchor_target_um[0] as f64 / 1000.,
                                    proposal.anchor_target_um[1] as f64 / 1000.
                                ),
                            ),
                            (
                                "bounds",
                                format!(
                                    "X{:.3}..{:.3} Y{:.3}..{:.3}",
                                    proposal.perimeter_um.iter().map(|p| p[0]).min().unwrap()
                                        as f64
                                        / 1000.,
                                    proposal.perimeter_um.iter().map(|p| p[0]).max().unwrap()
                                        as f64
                                        / 1000.,
                                    proposal.perimeter_um.iter().map(|p| p[1]).min().unwrap()
                                        as f64
                                        / 1000.,
                                    proposal.perimeter_um.iter().map(|p| p[1]).max().unwrap()
                                        as f64
                                        / 1000.
                                ),
                            ),
                            (
                                "start",
                                format!(
                                    "X{:.3} Y{:.3}",
                                    proposal.start_um[0] as f64 / 1000.,
                                    proposal.start_um[1] as f64 / 1000.
                                ),
                            ),
                        ],
                    );
                    let detail = if job.power_mode == FramePowerMode::LowPower {
                        localization::text_with(
                            ctx,
                            "frame.power_review_detail",
                            &[
                                (
                                    "shape",
                                    localization::text(
                                        ctx,
                                        if job.draft.shape == crate::machine::FrameShape::Rectangle
                                        {
                                            "frame.rectangle"
                                        } else {
                                            "frame.hull"
                                        },
                                    ),
                                ),
                                ("feed", format!("{:.0}", job.draft.feed_mm_min)),
                                ("power", job.power_s.to_string()),
                                (
                                    "percent",
                                    format!(
                                        "{:.1}",
                                        job.power_s as f64 * 100.0 / job.guard.profile.s_max as f64
                                    ),
                                ),
                                (
                                    "target",
                                    format!(
                                        "X{:.3} Y{:.3}",
                                        proposal.anchor_target_um[0] as f64 / 1000.,
                                        proposal.anchor_target_um[1] as f64 / 1000.
                                    ),
                                ),
                                (
                                    "entry",
                                    format!(
                                        "X{:.3} Y{:.3}",
                                        proposal.perimeter_um[0][0] as f64 / 1000.,
                                        proposal.perimeter_um[0][1] as f64 / 1000.
                                    ),
                                ),
                                (
                                    "bounds",
                                    format!(
                                        "X{:.3}..{:.3} Y{:.3}..{:.3}",
                                        proposal.perimeter_um.iter().map(|p| p[0]).min().unwrap()
                                            as f64
                                            / 1000.,
                                        proposal.perimeter_um.iter().map(|p| p[0]).max().unwrap()
                                            as f64
                                            / 1000.,
                                        proposal.perimeter_um.iter().map(|p| p[1]).min().unwrap()
                                            as f64
                                            / 1000.,
                                        proposal.perimeter_um.iter().map(|p| p[1]).max().unwrap()
                                            as f64
                                            / 1000.
                                    ),
                                ),
                                (
                                    "start",
                                    format!(
                                        "X{:.3} Y{:.3}",
                                        proposal.start_um[0] as f64 / 1000.,
                                        proposal.start_um[1] as f64 / 1000.
                                    ),
                                ),
                            ],
                        )
                    } else {
                        heading + &route_detail
                    };
                    if job.power_mode == FramePowerMode::LowPower {
                        let review = self
                            .machine_ui
                            .runtime
                            .as_mut()
                            .ok_or("Connect the reviewed device for low-power Frame".to_owned())
                            .and_then(|runtime| {
                                runtime.review_low_power_frame(proposal.clone(), job.power_s)
                            });
                        match review {
                            Ok(review) => {
                                self.machine_ui.low_power_frame_job = Some(LowPowerFrameJob {
                                    review,
                                    guard: job.guard.clone(),
                                    proposal,
                                    detail,
                                    power_s: job.power_s,
                                    draft: job.draft.clone(),
                                });
                            }
                            Err(error) => {
                                self.machine_ui.frame_editor.as_mut().unwrap().error = Some(error)
                            }
                        }
                    } else {
                        self.machine_ui.operation_review_error = None;
                        self.machine_ui.operation_review = Some(OperationReview {
                            title: localization::text(ctx, "frame.title"),
                            detail,
                            operation: ReviewedOperation::Frame(prepared.execution),
                            revision: job.guard.revision,
                            profile_id: job.guard.profile.id.clone(),
                            position_guard: None,
                            frame_guard: Some(job.guard.clone()),
                        });
                        self.run_frame_direct();
                    }
                }
                Err(error) => self.machine_ui.frame_editor.as_mut().unwrap().error = Some(error),
            }
        }
        let powered_result = self
            .machine_ui
            .low_power_frame_job
            .as_mut()
            .and_then(|job| job.review.try_recv());
        if let Some(result) = powered_result {
            if let Some(runtime) = self.machine_ui.runtime.as_mut() {
                runtime.poll();
            }
            let job = self.machine_ui.low_power_frame_job.take().unwrap();
            let result = if self.frame_guard_current(&job.guard)
                && job.proposal.source_plan_id == job.guard.plan_id
                && job.proposal.start_um == job.guard.start_um
                && self.machine_ui.frame_editor.as_ref().is_some_and(|editor| {
                    editor.power_mode == FramePowerMode::LowPower
                        && editor.power_s == job.power_s
                        && editor.draft == job.draft
                }) {
                result
            } else {
                Err("The plan, device or current position changed; review Frame again".into())
            };
            match result {
                Ok(frame) => {
                    self.machine_ui.operation_review_error = None;
                    self.machine_ui.operation_review = Some(OperationReview {
                        title: localization::text(ctx, "frame.power_review_title"),
                        detail: job.detail,
                        operation: ReviewedOperation::LowPowerFrame(Box::new(frame)),
                        revision: job.guard.revision,
                        profile_id: job.guard.profile.id.clone(),
                        position_guard: None,
                        frame_guard: Some(job.guard),
                    });
                    self.run_frame_direct();
                }
                Err(error) => {
                    if let Some(editor) = self.machine_ui.frame_editor.as_mut() {
                        editor.error = Some(error);
                    }
                }
            }
        }
        let delay = if self.machine_ui.frame_job.is_some()
            || self.machine_ui.low_power_frame_job.is_some()
        {
            8
        } else {
            50
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(delay));
    }

    pub(super) fn open_set_origin_review(&mut self, ctx: &egui::Context) {
        self.open_origin_review(ctx, OriginAction::Set);
    }

    fn open_origin_review(&mut self, ctx: &egui::Context, action: OriginAction) {
        let result = (|| {
            let guard = self.origin_position_guard()?;
            let admission = self
                .machine_ui
                .runtime
                .as_ref()
                .ok_or("Connect a reviewed device first")?
                .origin_admission(&guard.profile)?;
            let (old, new) = admission.offsets(action);
            let xy = |p: [f64; 2]| format!("X{:.3}  Y{:.3}", p[0], p[1]);
            let (title, detail) = match action {
                OriginAction::Restore(_) => ("machine.bed_restore", "machine.bed_restore_detail"),
                OriginAction::Set => (
                    "machine.set_origin_review_title",
                    "machine.set_origin_review_detail",
                ),
                OriginAction::Clear => (
                    "machine.clear_origin_review_title",
                    "machine.clear_origin_review_detail",
                ),
            };
            self.machine_ui.operation_review_error = None;
            self.machine_ui.operation_review = Some(OperationReview {
                title: localization::text(ctx, title),
                detail: localization::text_with(
                    ctx,
                    detail,
                    &[
                        ("old", xy(old)),
                        ("new", xy(new)),
                        ("area", xy(guard.profile.workspace_mm)),
                    ],
                ),
                operation: ReviewedOperation::Origin(action, admission),
                revision: self.revision,
                profile_id: guard.profile.id.clone(),
                position_guard: Some(guard),
                frame_guard: None,
            });
            Ok::<_, String>(())
        })();
        if let Err(error) = result {
            self.machine_ui.status = error;
        }
    }

    fn home_blocker(&self) -> Option<&'static str> {
        let machine = &self.machine_ui;
        let runtime = match &machine.runtime {
            Some(r) if !r.disconnect_requested() => r,
            _ => return Some("machine.read_position_requires_connection"),
        };
        let status = runtime.status();
        if machine.start_job.is_some() || machine.automation.pending_actions() {
            return Some("machine.position_busy");
        }
        if machine.active() != Some(runtime.profile())
            || runtime.profile().homing != HomingAssumption::ControllerConfigured
            || runtime.profile().coordinate_mode == CoordinateMode::ManualPositioning
        {
            return Some("machine.home_profile");
        }
        if status
            .observation
            .as_ref()
            .is_some_and(|o| !o.settings.homing_enabled)
        {
            return Some("machine.home_disabled");
        }
        let fresh = runtime
            .fresh_work_position(std::time::Duration::from_secs(2))
            .is_some();
        if status.home_admission.is_some() && (status.state == RuntimeState::NeedsHome || fresh) {
            return None;
        }
        super::machine_status::position_blocker_key(Some(status.state), false, fresh)
            .or(Some("machine.home_unavailable"))
    }

    pub(super) fn open_home_review(&mut self, ctx: &egui::Context) {
        if let Some(key) = self.home_blocker() {
            self.machine_ui.set_semantic_status(ctx, key, &[]);
            return;
        }
        let Some(profile) = self.machine_ui.active().cloned() else {
            self.machine_ui
                .set_semantic_status(ctx, "machine.connect_unavailable", &[]);
            return;
        };
        let Some(admission) = self
            .machine_ui
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.status().home_admission.clone())
        else {
            self.machine_ui
                .set_semantic_status(ctx, "machine.home_unavailable", &[]);
            return;
        };
        // Say before the confirmation that the head will then go and park.
        let mut detail = localization::text(ctx, "machine.home_review_detail");
        if let Some(parking) = self.parking().filter(|parking| parking.after_homing) {
            detail.push('\n');
            detail.push_str(&localization::text_with(
                ctx,
                "machine.home_review_parking",
                &[
                    ("x", format!("{:.1}", parking.xy_mm[0])),
                    ("y", format!("{:.1}", parking.xy_mm[1])),
                ],
            ));
        }
        self.machine_ui.operation_review_error = None;
        self.machine_ui.operation_review = Some(OperationReview {
            title: localization::text(ctx, "machine.home_review_title"),
            detail,
            operation: ReviewedOperation::Home(admission),
            revision: self.revision,
            profile_id: profile.id,
            position_guard: None,
            frame_guard: None,
        });
    }

    pub(super) fn positioning_work_position(&self) -> Result<[f64; 2], String> {
        self.position_guard().map(|guard| guard.current)
    }

    fn position_guard(&self) -> Result<PositionGuard, String> {
        if let Some(runtime) = &self.machine_ui.runtime {
            runtime.require_bed_reference()?;
        }
        self.origin_position_guard()
    }
    fn origin_position_guard(&self) -> Result<PositionGuard, String> {
        let runtime = self
            .machine_ui
            .runtime
            .as_ref()
            .ok_or("Connect a reviewed device first")?;
        if !matches!(
            runtime.status().state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err("Laser positioning requires an idle, ready controller".into());
        }
        let current = runtime
            .fresh_work_position(std::time::Duration::from_secs(2))
            .ok_or("A fresh G54 work position is required")?;
        let connection_epoch = runtime
            .status()
            .observation
            .as_ref()
            .ok_or("Controller compatibility has not been observed")?
            .connection_epoch;
        Ok(PositionGuard {
            page_id: self.doc.active_page,
            selection: self.selected_ids(),
            current,
            coordinates: runtime.status().coordinates,
            connection_epoch,
            profile: self
                .machine_ui
                .active()
                .cloned()
                .ok_or("Configure a device first")?,
        })
    }

    fn open_position_review(
        &mut self,
        locale: localization::UiLocale,
        target: [f64; 2],
        detail: String,
        guard: PositionGuard,
    ) -> Result<(), String> {
        let target = crate::machine::validate_page_target(target, self.doc.page_size())?;
        let target = self.page_device_point(guard.page_id, target, false);
        self.open_machine_position_review(locale, target, detail, guard)
    }

    fn open_machine_position_review(
        &mut self,
        locale: localization::UiLocale,
        target: [f64; 2],
        detail: String,
        guard: PositionGuard,
    ) -> Result<(), String> {
        let profile = guard.profile.clone();
        let snapshot = crate::machine::build_absolute_jog(
            &profile,
            guard.current,
            target,
            self.machine_ui.jog_feed_mm_min,
        )?;
        self.machine_ui.operation_review_error = None;
        self.machine_ui.operation_review = Some(OperationReview {
            title: localization::text_for(locale, "machine.move_review_title"),
            detail: localization::text_with_for(
                locale,
                "machine.move_review_detail",
                &[
                    ("context", detail),
                    ("from_x", format!("{:.3}", guard.current[0])),
                    ("from_y", format!("{:.3}", guard.current[1])),
                    ("to_x", format!("{:.3}", target[0])),
                    ("to_y", format!("{:.3}", target[1])),
                    ("feed", format!("{:.0}", self.machine_ui.jog_feed_mm_min)),
                ],
            ),
            operation: ReviewedOperation::Jog(snapshot),
            revision: self.revision,
            profile_id: profile.id,
            position_guard: Some(guard),
            frame_guard: None,
        });
        self.run_reviewed_operation();
        self.machine_ui.operation_review = None;
        if let Some(failure) = self.machine_ui.operation_review_error.take() {
            return Err(failure.detail);
        }
        Ok(())
    }

    pub(super) fn open_selection_anchor_review(
        &mut self,
        ctx: &egui::Context,
        anchor: PositionAnchor,
    ) {
        let result = (|| {
            let guard = self.position_guard()?;
            if guard.selection.is_empty() {
                return Err(localization::text(ctx, "machine.selection_required"));
            }
            let envelope = crate::machine::selection_envelope(
                self.doc
                    .active_objects()
                    .filter(|object| guard.selection.contains(&object.id))
                    .map(|object| {
                        let bounds = object.bounds();
                        [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
                    }),
            )?;
            let target = crate::machine::anchor_point(envelope, anchor)?;
            self.open_position_review(
                localization::locale(ctx),
                target,
                localization::text_with(
                    ctx,
                    "machine.align_selection",
                    &[("anchor", localized_anchor(ctx, anchor))],
                ),
                guard,
            )
        })();
        if let Err(error) = result {
            self.machine_ui.status = error;
        }
    }

    pub(super) fn begin_laser_targeting(&mut self, ctx: &egui::Context) {
        let result = (|| {
            let guard = self.position_guard()?;
            let profile = self.machine_ui.active().ok_or("Configure a device first")?;
            self.machine_ui.laser_targeting = Some(LaserTargeting {
                revision: self.revision,
                page_id: guard.page_id,
                profile_id: profile.id.clone(),
                locale: localization::locale(ctx),
                connection_epoch: guard.connection_epoch,
                profile: guard.profile,
            });
            self.notice = localization::text(ctx, "machine.target_instruction");
            Ok(())
        })();
        if let Err(error) = result {
            self.machine_ui.status = error;
        }
    }

    pub(super) fn laser_targeting_active(&self) -> bool {
        self.machine_ui.laser_targeting.is_some()
    }

    pub(super) fn cancel_laser_targeting(&mut self) {
        if self.machine_ui.laser_targeting.take().is_some() {
            self.notice = self.notice_text("machine.notice.target_cancelled");
        }
    }

    pub(super) fn accept_laser_target(&mut self, point: [f64; 2]) {
        let Some(targeting) = self.machine_ui.laser_targeting.take() else {
            return;
        };
        let result = (|| {
            let profile_matches = self
                .machine_ui
                .active()
                .is_some_and(|profile| profile.id == targeting.profile_id);
            if targeting.revision != self.revision
                || targeting.page_id != self.doc.active_page
                || !profile_matches
            {
                return Err(
                    "The document, Page, or device changed; choose the target again".into(),
                );
            }
            let guard = self.position_guard()?;
            if guard.connection_epoch != targeting.connection_epoch
                || guard.profile != targeting.profile
            {
                return Err("The device or connection changed; choose the target again".into());
            }
            self.open_position_review(
                targeting.locale,
                point,
                localization::text_for(targeting.locale, "machine.canvas_target"),
                guard,
            )
        })();
        if let Err(error) = result {
            self.machine_ui.status = error;
        }
    }

    fn operation_review_refusal(&self, review: &OperationReview) -> Option<OperationReviewRefusal> {
        if review.revision != self.revision {
            return Some(OperationReviewRefusal::Document);
        }
        if self
            .machine_ui
            .active()
            .is_none_or(|profile| profile.id != review.profile_id)
        {
            return Some(OperationReviewRefusal::Device);
        }
        if self.machine_ui.runtime.is_none() {
            return Some(OperationReviewRefusal::ControllerPosition);
        }
        if let Some(guard) = &review.position_guard {
            if self.doc.active_page != guard.page_id {
                return Some(OperationReviewRefusal::Page);
            }
            if self.selected_ids() != guard.selection {
                return Some(OperationReviewRefusal::Selection);
            }
            if self.machine_ui.active() != Some(&guard.profile) {
                return Some(OperationReviewRefusal::Device);
            }
            let position_current = self.machine_ui.runtime.as_ref().is_some_and(|runtime| {
                matches!(
                    runtime.status().state,
                    RuntimeState::Ready | RuntimeState::Complete
                ) && runtime.fresh_work_position(std::time::Duration::from_secs(2))
                    == Some(guard.current)
                    && guard.coordinates.is_none_or(|before| {
                        runtime
                            .status()
                            .coordinates
                            .is_some_and(|after| before.basis_compatible(after) && after.idle)
                    })
                    && runtime
                        .status()
                        .observation
                        .as_ref()
                        .is_some_and(|observation| {
                            observation.connection_epoch == guard.connection_epoch
                        })
            });
            if !position_current {
                return Some(OperationReviewRefusal::ControllerPosition);
            }
        }
        if review
            .frame_guard
            .as_ref()
            .is_some_and(|guard| !self.frame_guard_current(guard))
        {
            return Some(OperationReviewRefusal::Frame);
        }
        if let ReviewedOperation::Origin(_, admission) = &review.operation {
            if !self
                .machine_ui
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.origin_review_current(admission))
            {
                return Some(OperationReviewRefusal::ControllerPosition);
            }
        }
        if let ReviewedOperation::Home(admission) = &review.operation {
            let home_current = self.machine_ui.runtime.as_ref().is_some_and(|runtime| {
                matches!(
                    runtime.status().state,
                    RuntimeState::NeedsHome | RuntimeState::Ready | RuntimeState::Complete
                ) && runtime.status().home_admission.as_ref() == Some(admission)
            });
            if !home_current || self.home_blocker().is_some() {
                return Some(OperationReviewRefusal::ControllerPosition);
            }
        }
        None
    }

    fn operation_review_refusal_detail(
        &self,
        review: &OperationReview,
        refusal: OperationReviewRefusal,
    ) -> String {
        match refusal {
            OperationReviewRefusal::Document => format!(
                "Reviewed revision {}; current revision {}.",
                review.revision, self.revision
            ),
            OperationReviewRefusal::Page => review.position_guard.as_ref().map_or_else(
                || "The reviewed Page is no longer active.".into(),
                |guard| {
                    format!(
                        "Reviewed Page {}; current Page {}.",
                        guard.page_id, self.doc.active_page
                    )
                },
            ),
            OperationReviewRefusal::Selection => review.position_guard.as_ref().map_or_else(
                || "The reviewed selection is no longer current.".into(),
                |guard| {
                    format!(
                        "Reviewed object IDs {:?}; current object IDs {:?}.",
                        guard.selection,
                        self.selected_ids()
                    )
                },
            ),
            OperationReviewRefusal::Device => format!(
                "Reviewed device {}; current device {}.",
                review.profile_id,
                self.machine_ui
                    .active()
                    .map_or("none", |profile| profile.id.as_str())
            ),
            OperationReviewRefusal::ControllerPosition => review
                .position_guard
                .as_ref()
                .map_or_else(
                    || "The reviewed controller admission is no longer current.".into(),
                    |guard| {
                        let current = self
                            .machine_ui
                            .runtime
                            .as_ref()
                            .and_then(|runtime| {
                                runtime.fresh_work_position(std::time::Duration::from_secs(2))
                            });
                        format!(
                            "Reviewed position {:?}, connection epoch {}; current position {:?}.",
                            guard.current, guard.connection_epoch, current
                        )
                    },
                ),
            OperationReviewRefusal::Frame => review.frame_guard.as_ref().map_or_else(
                || "The reviewed Frame plan is no longer current.".into(),
                |guard| {
                    format!(
                        "Reviewed Frame plan {} at revision {} and start {:?} is no longer current.",
                        guard.plan_id, guard.revision, guard.start_um
                    )
                },
            ),
        }
    }

    fn run_frame_direct(&mut self) {
        self.run_reviewed_operation();
        if let Some(failure) = self.machine_ui.operation_review_error.take() {
            if let Some(editor) = self.machine_ui.frame_editor.as_mut() {
                editor.error = Some(failure.detail);
            }
        }
        self.machine_ui.operation_review = None;
    }

    fn run_reviewed_operation(&mut self) {
        let Some(review) = self.machine_ui.operation_review.clone() else {
            return;
        };
        if let Some(refusal) = self.operation_review_refusal(&review) {
            self.machine_ui.operation_review_error = Some(ReviewFailure {
                message_key: refusal.message_key(),
                detail: self.operation_review_refusal_detail(&review, refusal),
            });
            return;
        }
        self.machine_ui.operation_review_error = None;
        {
            // The parking is in work coordinates: a new origin or a homing
            // moves where the retained plan would end.
            let invalidates_daily_finish = matches!(
                &review.operation,
                ReviewedOperation::Origin(..)
                    | ReviewedOperation::Home(_)
                    | ReviewedOperation::OriginMacro(_)
            );
            let requested_home = matches!(&review.operation, ReviewedOperation::Home(_));
            let jog_profile = self
                .machine_ui
                .active()
                .cloned()
                .expect("review profile was checked");
            if let Some(runtime) = &mut self.machine_ui.runtime {
                let result = match review.operation {
                    ReviewedOperation::Program(snapshot) => runtime.start_manual(snapshot),
                    ReviewedOperation::OriginMacro(snapshot) => runtime.start_macro(snapshot),
                    ReviewedOperation::Jog(snapshot) => runtime.start_jog(&jog_profile, snapshot),
                    ReviewedOperation::Frame(frame) => runtime.start_frame(frame),
                    ReviewedOperation::LowPowerFrame(frame) => {
                        runtime.start_low_power_frame(*frame)
                    }
                    ReviewedOperation::Home(admission) => runtime.home(admission),
                    ReviewedOperation::Origin(action, admission) => {
                        runtime.change_origin(action, admission)
                    }
                };
                match result {
                    Ok(()) => {
                        if invalidates_daily_finish {
                            self.invalidate_daily_preview();
                        }
                        if requested_home {
                            self.arm_park_after_home();
                        }
                        self.machine_ui.operation_review = None;
                    }
                    Err(error) => {
                        self.machine_ui.operation_review_error = Some(ReviewFailure {
                            message_key: "machine.operation_start_failed",
                            detail: error,
                        });
                    }
                }
            }
        }
    }

    pub(super) fn machine_operation_modal(&mut self, ctx: &egui::Context) {
        self.frame_placement_modal(ctx);
        if self
            .machine_ui
            .operation_review
            .as_ref()
            .is_some_and(|r| r.frame_guard.is_some())
        {
            self.refresh_frame_position();
        }
        let Some(review) = self.machine_ui.operation_review.clone() else {
            return;
        };
        let refusal = self.operation_review_refusal(&review);
        let failure = self.machine_ui.operation_review_error.clone();
        let can_run = refusal.is_none();
        let mut run = false;
        let mut cancel = false;
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("sparkline-machine-operation-review"),
            &review.title,
            |ui| {
                ui.set_width(440.0);
                ui.heading(&review.title);
                ui.add_space(4.);
                ui.add(egui::Label::new(&review.detail).wrap());
                if let Some(refusal) = refusal {
                    ui.add_space(4.);
                    super::form_controls::error_details(
                        ui,
                        refusal.message_key(),
                        &self.operation_review_refusal_detail(&review, refusal),
                    );
                }
                if refusal.is_none() {
                    if let Some(failure) = &failure {
                        ui.add_space(4.);
                        super::form_controls::error_details(
                            ui,
                            failure.message_key,
                            &failure.detail,
                        );
                    }
                }
                if !matches!(&review.operation, ReviewedOperation::Origin(..)) {
                    ui.add_space(4.);
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        localization::text(ctx, "machine.clearance_review"),
                    );
                }
                ui.add_space(4.);
                // A disabled Run names the refusal shown above.
                let reason = refusal
                    .map(|refusal| localization::text(ctx, refusal.message_key()))
                    .unwrap_or_default();
                let actions = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text_and_reason(
                        ui,
                        can_run,
                        &localization::text(ctx, "cancel"),
                        &localization::text(ctx, "machine.run_reviewed"),
                        &reason,
                    )
                });
                cancel |= actions.cancel;
                run |= actions.apply;
            },
        );
        cancel |= response.should_close();
        if review.frame_guard.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        if run {
            self.run_reviewed_operation();
        } else if cancel {
            self.machine_ui.operation_review = None;
            self.machine_ui.operation_review_error = None;
        }
    }

    fn review_saved_position(
        &mut self,
        locale: localization::UiLocale,
        entry: &SavedPosition,
    ) -> Result<(), String> {
        let guard = self.position_guard()?;
        if entry.profile_id != guard.profile.id {
            return Err(localization::text_for(
                locale,
                "machine.saved_position_device_changed",
            ));
        }
        let detail = localization::text_with_for(
            locale,
            "machine.saved_position_review",
            &[("name", entry.name.clone())],
        );
        self.open_machine_position_review(locale, entry.xy_mm, detail, guard)
    }

    /// Returns whether an active device let the manager open.
    pub(super) fn open_position_manager(&mut self) -> bool {
        if let Some(profile) = self.machine_ui.active() {
            self.machine_ui.position_draft = Some(PositionDraft::capture(
                &self.machine_ui.preferences,
                &profile.id,
            ));
            self.machine_ui.position_draft_error = None;
            self.machine_ui.positions_open = true;
        }
        self.machine_ui.positions_open
    }

    /// Show the manager as it looks when its draft belongs to another device
    /// than the active one. Only the draft changes, and Apply stays refused.
    pub(super) fn open_position_manager_for_other_device(&mut self) -> bool {
        if !self.open_position_manager() {
            return false;
        }
        const OTHER: &str = "diagnostic-other-device";
        let active = self.machine_ui.active().map(|profile| profile.id.clone());
        let mut preferences = self.machine_ui.preferences.clone();
        for position in &mut preferences.positions {
            if Some(&position.profile_id) == active.as_ref() {
                position.profile_id = OTHER.into();
            }
        }
        self.machine_ui.position_draft = Some(PositionDraft::capture(&preferences, OTHER));
        true
    }

    fn save_position_draft(&mut self) -> Result<(), String> {
        let draft = self
            .machine_ui
            .position_draft
            .as_ref()
            .ok_or("Reopen saved positions")?;
        let profile = self
            .machine_ui
            .active()
            .ok_or("Select the original device")?;
        let next = draft.propose(&self.machine_ui.preferences, &profile.id)?;
        if self.machine_ui.preferences_error.is_some() {
            return Err("Existing machine preferences could not be loaded; preserve and recover that file first".into());
        }
        self.machine_ui.preferences_store.save(&next)?;
        self.machine_ui.preferences = next;
        Ok(())
    }

    pub(super) fn machine_positions_modal(&mut self, ctx: &egui::Context) {
        if !self.machine_ui.positions_open {
            return;
        }
        let active = self.machine_ui.active().map(|p| p.id.clone());
        let mut cancel = false;
        let mut save = false;
        let response = egui::Modal::new(egui::Id::new("machine-saved-positions-manager"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(500.);
                ui.heading(localization::text(ctx, "machine.saved_positions"));
                ui.add(
                    egui::Label::new(localization::text(
                        ctx,
                        "machine.saved_position_origin_warning",
                    ))
                    .wrap(),
                );
                let Some(draft) = self.machine_ui.position_draft.as_mut() else {
                    cancel = true;
                    return;
                };
                let same_owner = active.as_deref() == Some(draft.profile_id());
                let mut remove = None;
                // The name column takes what the selector and the two
                // coordinates leave, so the table spans the dialog.
                const COORDINATE_WIDTH: f32 = 100.;
                let remove_width = ui.spacing().interact_size.y.max(32.);
                let name_width = (ui.available_width()
                    - remove_width
                    - 2. * COORDINATE_WIDTH
                    - 3. * ui.spacing().item_spacing.x
                    - ui.spacing().scroll.allocated_width())
                .max(190.);
                egui::ScrollArea::vertical()
                    .id_salt("position-draft-rows")
                    .max_height(280.)
                    .min_scrolled_height(120.)
                    .show(ui, |ui| {
                        if draft.entries.is_empty() {
                            return;
                        }
                        egui::Grid::new("position-draft-table")
                            .num_columns(4)
                            .striped(true)
                            .show(ui, |ui| {
                                let heading = ui.strong(localization::text(ctx, "name"));
                                #[cfg(test)]
                                ui.ctx().data_mut(|d| {
                                    d.insert_temp(
                                        egui::Id::new("position-name-heading-rect"),
                                        heading.rect,
                                    )
                                });
                                #[cfg(not(test))]
                                let _ = heading;
                                ui.strong(localization::text(ctx, "machine.saved_position_x"));
                                ui.strong(localization::text(ctx, "machine.saved_position_y"));
                                ui.allocate_space(Vec2::new(remove_width, 0.));
                                ui.end_row();
                                for entry in &mut draft.entries {
                                    // Cells share the height of the remove button and
                                    // centre their field on it.
                                    let centred = egui::Layout::left_to_right(egui::Align::Center);
                                    let name = ui
                                        .allocate_ui_with_layout(
                                            Vec2::new(name_width, remove_width),
                                            centred,
                                            |ui| {
                                                ui.add_sized(
                                                    Vec2::new(
                                                        name_width,
                                                        super::form_controls::FIELD_HEIGHT,
                                                    ),
                                                    egui::TextEdit::singleline(&mut entry.name)
                                                        .id(egui::Id::new((
                                                            "position-name",
                                                            &entry.id,
                                                        )))
                                                        .vertical_align(egui::Align::Center)
                                                        .desired_width(name_width),
                                                )
                                            },
                                        )
                                        .inner;
                                    #[cfg(test)]
                                    ui.ctx().data_mut(|d| {
                                        d.insert_temp(
                                            egui::Id::new("position-first-name-rect"),
                                            name.rect,
                                        )
                                    });
                                    #[cfg(not(test))]
                                    let _ = name;
                                    for value in &mut entry.xy_mm {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(COORDINATE_WIDTH, remove_width),
                                            centred,
                                            |ui| {
                                                super::form_controls::numeric_field(
                                                    ui,
                                                    crate::app::numeric_stepper::DragValue::new(
                                                        value,
                                                    )
                                                    .speed(0.1),
                                                    COORDINATE_WIDTH,
                                                )
                                            },
                                        );
                                    }
                                    let remove_label =
                                        localization::text(ctx, "machine.remove_saved_position");
                                    if super::icons::compact_button(
                                        ui,
                                        "delete",
                                        &remove_label,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        remove = Some(entry.id.clone());
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                if draft.entries.is_empty() {
                    ui.weak(localization::text(ctx, "machine.saved_positions_empty"));
                }
                ui.add_space(super::form_controls::TOOLBAR_ROW_GAP);
                if ui
                    .button(localization::text(ctx, "machine.add_target_position"))
                    .clicked()
                {
                    let serial = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    draft.entries.push(SavedPosition {
                        id: format!("position-{serial}"),
                        profile_id: draft.profile_id().to_owned(),
                        name: String::new(),
                        xy_mm: self.machine_ui.target_xy_mm,
                    });
                }
                if let Some(id) = remove {
                    draft.entries.retain(|entry| entry.id != id);
                }
                if !same_owner {
                    super::form_controls::feedback(
                        ui,
                        Some("machine.saved_position_device_changed"),
                        super::form_controls::FeedbackTone::Error,
                    );
                }
                if let Some(error) = &self.machine_ui.position_draft_error {
                    super::form_controls::error_details(ui, "machine.position_save_failed", error);
                }
                let actions = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_reason(
                        ui,
                        same_owner,
                        &localization::text(ctx, "machine.saved_position_device_changed"),
                    )
                });
                (cancel, save) = (actions.cancel, actions.apply);
            });
        if save {
            match self.save_position_draft() {
                Ok(()) => cancel = true,
                Err(error) => self.machine_ui.position_draft_error = Some(error),
            }
        }
        if cancel || response.should_close() {
            self.machine_ui.positions_open = false;
            self.machine_ui.position_draft = None;
            self.machine_ui.position_draft_error = None;
        }
    }

    fn save_connection_choice(
        &mut self,
        profile_id: Option<String>,
        port: Option<String>,
    ) -> Result<(), String> {
        if self.machine_ui.connected() || self.machine_ui.start_job.is_some() {
            return Err("Disconnect before changing device or port".into());
        }
        if self.machine_ui.load_error.is_some() {
            return Err("Device settings need repair before saving".into());
        }
        self.machine_ui.retire_ended_connection();
        let mut next = self.machine_ui.catalog.clone();
        if let Some(id) = profile_id {
            if !next.profiles.iter().any(|profile| profile.id == id) {
                return Err("The device no longer exists".into());
            }
            next.active_profile = Some(id);
        }
        if let Some(port) = port {
            let id = next
                .active_profile
                .as_ref()
                .or(next.default_profile.as_ref())
                .ok_or("Select a device first")?;
            let profile = next
                .profiles
                .iter_mut()
                .find(|profile| &profile.id == id)
                .ok_or("The device no longer exists")?;
            profile.serial_port = port;
        }
        self.machine_ui.store.save(&next)?;
        self.machine_ui.catalog = next;
        if let Some(profile) = self.machine_ui.active().cloned() {
            self.machine_ui.remember_port_identity(&profile);
        }
        Ok(())
    }

    pub(super) fn connect_simulator(&mut self, ctx: &egui::Context) -> Result<(), String> {
        self.machine_ui.retire_ended_connection();
        if self.machine_ui.runtime.is_some() || self.machine_ui.start_job.is_some() {
            return Err(localization::text(ctx, "machine.disconnect_first"));
        }
        if self.machine_ui.load_error.is_some() {
            return Err("Recover the device catalog before connecting".into());
        }
        let profile = MachineProfile {
            id: format!(
                "simulator-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ),
            name: localization::text(ctx, "machine.builtin_simulator"),
            serial_port: MachineProfile::SIMULATOR_PORT.into(),
            baud: 115_200,
            workspace_mm: self
                .machine_ui
                .active()
                .map_or([400., 400.], |p| p.workspace_mm),
            s_max: self.machine_ui.active().map_or(1000, |p| p.s_max),
            version_prefix: "1.1h".into(),
            coordinate_mode: self
                .machine_ui
                .active()
                .map_or(CoordinateMode::ManualPositioning, |p| {
                    p.coordinate_mode.clone()
                }),
            origin: OriginCorner::LowerLeft,
            homing: self
                .machine_ui
                .active()
                .map_or(HomingAssumption::Manual, |p| p.homing),
            control_lines: Default::default(),
        };
        let runtime = RuntimeHandle::connect_virtual_with_capture(
            profile.clone(),
            None,
            Some(&self.machine_ui.wire_journal),
        )?;
        self.machine_ui.simulator_catalog = Some(self.machine_ui.catalog.clone());
        self.machine_ui.catalog.profiles.push(profile.clone());
        self.machine_ui.catalog.active_profile = Some(profile.id);
        self.machine_ui.runtime = Some(runtime);
        self.machine_ui.begin_incident_session();
        self.machine_ui
            .set_semantic_status(ctx, "machine.connecting", &[]);
        self.machine_ui.sidebar_tab = MachineTab::Connection;
        self.machine_ui.operation_review = None;
        self.machine_ui.operation_review_error = None;
        Ok(())
    }

    fn toggle_machine_connection(&mut self, ctx: &egui::Context) {
        if let Some(runtime) = self.machine_ui.runtime.as_mut() {
            if runtime.communication_stalled() && runtime.connection_alive() {
                // Keep the real owner and cause until transport destruction has
                // returned. Dropping a UI handle cannot prove port release.
                self.machine_ui.status = runtime.poll().message.clone();
                self.machine_ui.status_semantic = None;
                return;
            }
        }
        // A failed temporary simulator must never reconnect the saved physical
        // profile when retiring its temporary catalog.
        let reconnect_simulator =
            self.machine_ui.simulator_catalog.is_some() && !self.machine_ui.connected();
        self.machine_ui.retire_ended_connection();
        if reconnect_simulator {
            if let Err(error) = self.connect_simulator(ctx) {
                self.machine_ui.status = error;
            }
            return;
        }
        if self.machine_ui.runtime.is_some() {
            if let Some(job) = self.machine_ui.start_job.take() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            if !self.defer_air_disconnect(ctx) {
                self.disconnect_now();
            }
            return;
        }
        self.connect_selected(ctx, false);
    }

    fn disconnect_now(&mut self) {
        if let Some(runtime) = self.machine_ui.runtime.as_mut() {
            self.machine_ui.last_query_request = None;
            let result = runtime.disconnect();
            self.machine_ui.status = match result {
                Ok(()) => runtime.poll().message.clone(),
                Err(error) => error,
            };
            self.machine_ui.status_semantic = None;
            self.machine_ui.operation_review = None;
            self.machine_ui.operation_review_error = None;
        }
    }

    fn connect_selected(&mut self, ctx: &egui::Context, probe: bool) {
        let Some(profile) = self.machine_ui.active().cloned() else {
            return;
        };
        if self.machine_ui.port_identity_changed(&profile) {
            self.machine_ui
                .set_semantic_status(ctx, "devices.identity_changed", &[]);
            return;
        }
        self.machine_ui.remember_port_identity(&profile);
        let capture = std::mem::take(&mut self.machine_ui.capture_next_connection);
        let trace = if probe {
            let Some(trace) = self.machine_ui.reports.begin_probe() else {
                return;
            };
            trace
        } else {
            self.machine_ui
                .reports
                .begin(self.machine_ui.connection_test)
        };
        // Only the explicit detailed capture may enter a private feedback report.
        self.machine_ui.connection_capture = capture.then(|| trace.clone());
        let result = RuntimeHandle::connect_profile(
            profile.clone(),
            Some(trace),
            &self.machine_ui.wire_journal,
            &self.machine_ui.preferences_store,
        );
        match result {
            Ok(runtime) => {
                self.machine_ui.runtime = Some(runtime);
                self.machine_ui.begin_incident_session();
                self.machine_ui
                    .set_semantic_status(ctx, "machine.connecting", &[]);
                self.machine_ui.sidebar_tab = MachineTab::Processing;
            }
            Err(error) => {
                self.machine_ui
                    .reports
                    .failed_open(ctx, &profile, error.communication_issue);
                self.machine_ui.reveal_connection_failure();
                self.machine_ui
                    .set_status_with_issue(error.text, error.communication_issue);
            }
        }
    }

    pub(super) fn machine_status_line(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let failure = self.machine_ui.status_is_failure();
        ui.horizontal(|ui| {
            super::machine_status::compact(ui, self.machine_ui.status_presentation(ctx), failure);
        });
    }

    pub(super) fn machine_action_epoch(&self) -> Option<u64> {
        self.machine_ui
            .runtime
            .as_ref()?
            .status()
            .observation
            .as_ref()
            .map(|observation| observation.connection_epoch)
    }

    pub(super) fn continue_daily_action(
        &mut self,
        ctx: &egui::Context,
        action: super::daily_processing::PreparationAction,
    ) {
        if self.node_workbench_blocks_preparation(ctx) {
            return;
        }
        match action {
            super::daily_processing::PreparationAction::Preview => {
                self.preview_open = true;
                self.preview_focus_requested = true;
            }
            super::daily_processing::PreparationAction::Verify => self.verification.open = true,
            super::daily_processing::PreparationAction::Start => {
                if !self.review_start_warning() {
                    self.start_machine_snapshot(ctx);
                }
            }
            super::daily_processing::PreparationAction::Frame => self.open_frame_review(),
        }
    }

    fn request_daily_action(
        &mut self,
        ctx: &egui::Context,
        action: super::daily_processing::PreparationAction,
    ) {
        if self.node_workbench_blocks_preparation(ctx) || self.live_shape_blocks_output() {
            return;
        }
        if self.machine_busy() || self.job.is_some() {
            return;
        }
        if let Some(reason) = self.daily_placement_blocker() {
            self.machine_ui.set_semantic_status(ctx, reason, &[]);
            return;
        }
        // User Start/Frame intent authorizes reuse only after real controller proof.
        // Never mutate artwork or settings from a paint/availability callback.
        if action == super::daily_processing::PreparationAction::Start
            || self.machine_ui.runtime.is_some()
        {
            let review = match self.job_setup_context_typed() {
                Ok(review) => review,
                Err(refusal) => {
                    self.machine_ui
                        .set_semantic_status(ctx, refusal.message_key(), &[]);
                    return;
                }
            };
            if !self.job_device_confirmed() {
                if let Err(error) = self.apply_job_setup(&review) {
                    self.machine_ui.status = error;
                    return;
                }
            }
        }
        self.prepare_daily_action(ctx, action);
    }

    pub(super) fn start_machine_snapshot(&mut self, ctx: &egui::Context) {
        if !self.job_device_confirmed() {
            self.machine_ui
                .set_semantic_status(ctx, "machine.job_setup_required", &[]);
            return;
        }
        let Some(profile) = self.machine_ui.active().cloned() else {
            return;
        };
        let Some(preview) = &self.preview else {
            self.machine_ui
                .set_semantic_status(ctx, "machine.start_needs_preview", &[]);
            return;
        };
        if profile.coordinate_mode == crate::machine::CoordinateMode::DeclaredBounds
            && (preview.plan.page[0] > profile.workspace_mm[0]
                || preview.plan.page[1] > profile.workspace_mm[1])
        {
            self.machine_ui
                .set_semantic_status(ctx, "machine.page_exceeds_workspace", &[]);
            return;
        }
        let bound = match self.retained_daily_program() {
            Ok(bound) => bound,
            Err(error) => {
                self.machine_ui.status = error;
                return;
            }
        };
        let daily = self.daily.accepted.clone();
        let live = Some(preview.clone());
        let plan_motions = preview.plan.count;
        let final_position = preview.plan.final_position;
        let revision = self.revision;
        let profile_id = profile.id.clone();
        let export_profile = crate::processing::MachineExportProfile {
            air: self.air_plan(),
            origin: profile.origin,
            policy: match &profile.coordinate_mode {
                crate::machine::CoordinateMode::DeclaredBounds => {
                    crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds
                }
                crate::machine::CoordinateMode::ManualPositioning => {
                    crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
                }
            },
            s_max: profile.s_max,
            workspace_mm: profile.workspace_mm,
        };
        let profile_fingerprint = match export_profile.fingerprint() {
            Ok(fingerprint) => fingerprint,
            Err(error) => {
                self.machine_ui.status = error;
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let (map_tx, line_map) = mpsc::channel();
        let worker_profile_fingerprint = profile_fingerprint.clone();
        self.machine_ui.start_job = Some(StartJob {
            connection_epoch: self.machine_action_epoch(),
            rx,
            cancel,
            revision,
            profile_id,
            profile_fingerprint,
            daily,
            external: None,
            live,
            line_map,
        });
        self.machine_ui
            .set_semantic_status(ctx, "machine.preparing_snapshot", &[]);
        std::thread::spawn(move || {
            let result = (|| {
                if bound.profile_fingerprint != worker_profile_fingerprint {
                    return Err("Machine export profile changed before snapshot adoption".into());
                }
                let snapshot = ExecutionSnapshot::new_cancellable(
                    bound.source_plan_id.clone(),
                    Arc::clone(&bound.bytes),
                    &worker_cancel,
                )?;
                if snapshot.program_sha256 != bound.program_sha256 {
                    return Err("Machine export program digest changed before adoption".into());
                }
                // Match the native G54 coordinates emitted by the reviewed serializer,
                // including the optional parking move already in the finalized plan.
                let snapshot = snapshot.with_plan_end(
                    profile
                        .origin
                        .map_um(final_position, profile.workspace_mm)?,
                );
                // Display only: a missing table never blocks the job.
                let _ = map_tx.send(
                    crate::machine::LineMap::build(&snapshot.program, plan_motions, &worker_cancel)
                        .ok()
                        .flatten(),
                );
                Ok(snapshot)
            })();
            let _ = tx.send(result);
        });
    }
}

impl Studio {
    pub(super) fn running_machine_strip(&mut self, ui: &mut egui::Ui) {
        let Some(runtime) = &self.machine_ui.runtime else {
            return;
        };
        let ctx = ui.ctx().clone();
        let status = runtime.status();
        let mut action_error = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(super::typography::emphasis(
                ui,
                localization::text(&ctx, "machine.operation"),
            ));
            ui.horizontal_wrapped(|ui| {
                if matches!(
                    status.state,
                    RuntimeState::JogStarting | RuntimeState::Jogging
                ) && ui
                    .button(localization::text(&ctx, "machine.cancel_jog"))
                    .clicked()
                {
                    if let Err(error) = runtime.cancel_jog() {
                        action_error = Some(error);
                    }
                }
                if status.state == RuntimeState::Running
                    && ui
                        .button(localization::text(&ctx, "machine.hold"))
                        .clicked()
                {
                    if let Err(error) = runtime.hold() {
                        action_error = Some(error);
                    }
                }
                if status.state == RuntimeState::Holding
                    && ui
                        .button(localization::text(&ctx, "machine.resume"))
                        .clicked()
                {
                    if let Err(error) = runtime.resume() {
                        action_error = Some(error);
                    }
                }
                if matches!(
                    status.state,
                    RuntimeState::Observing
                        | RuntimeState::Starting
                        | RuntimeState::Running
                        | RuntimeState::Holding
                        | RuntimeState::Homing
                ) && ui
                    .add(
                        egui::Button::new(localization::text(&ctx, "machine.stop"))
                            .fill(Color32::from_rgb(175, 50, 40)),
                    )
                    .clicked()
                {
                    let result = if status.state == RuntimeState::Homing {
                        runtime.stop_home()
                    } else {
                        runtime.stop()
                    };
                    if let Err(error) = result {
                        action_error = Some(error);
                    }
                }
            });
        });
        if let Some(error) = action_error {
            self.fail_notice("machine.notice.action_failed", error);
        }
    }
}

impl Studio {
    pub(super) fn active_machine_profile(&self) -> Option<MachineProfile> {
        self.machine_ui.active().cloned()
    }
    pub(super) fn machine_execution_ready(&self) -> bool {
        !self.machine_ui.bed_blocked()
            && self.machine_ui.start_job.is_none()
            && self.machine_ui.runtime.as_ref().is_some_and(|runtime| {
                matches!(
                    runtime.status().state,
                    RuntimeState::Ready | RuntimeState::Complete
                )
            })
    }
    pub(super) fn run_bound_program(
        &mut self,
        bound: crate::processing::ExternalProgram,
        capture: super::daily_processing::Capture,
    ) -> Result<(), String> {
        if bound.start_mm != capture.admission.position_mm()
            || !self.external_capture_current(&capture)
        {
            return Err("The G54 start changed after review. Reopen the file.".into());
        }
        if !self.machine_execution_ready() {
            return Err("Connect a ready controller before running the reviewed program".into());
        }
        let profile = self
            .active_machine_profile()
            .ok_or("Choose a device before running the program")?;
        let expected = crate::processing::MachineExportProfile {
            air: self.air_plan(),
            origin: profile.origin,
            policy: match &profile.coordinate_mode {
                crate::machine::CoordinateMode::DeclaredBounds => {
                    crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds
                }
                crate::machine::CoordinateMode::ManualPositioning => {
                    crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
                }
            },
            s_max: profile.s_max,
            workspace_mm: profile.workspace_mm,
        }
        .fingerprint()?;
        if expected != bound.profile_fingerprint {
            return Err("The device profile changed after program review".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let revision = self.revision;
        let profile_id = profile.id;
        let profile_fingerprint = bound.profile_fingerprint.clone();
        self.machine_ui.start_job = Some(StartJob {
            connection_epoch: self.machine_action_epoch(),
            rx,
            cancel,
            revision,
            profile_id,
            profile_fingerprint,
            daily: None,
            external: Some(capture),
            live: None,
            line_map: mpsc::channel().1,
        });
        self.machine_ui.status = "Preparing immutable execution snapshot…".into();
        std::thread::spawn(move || {
            let expected_digest = bound.program_sha256;
            let result = ExecutionSnapshot::new_cancellable(
                bound.source_plan_id,
                bound.bytes,
                &worker_cancel,
            )
            .and_then(|snapshot| {
                if snapshot.program_sha256 == expected_digest {
                    Ok(snapshot)
                } else {
                    Err("Reviewed program digest changed before execution".into())
                }
            });
            let _ = tx.send(result);
        });
        Ok(())
    }
}

#[cfg(test)]
mod frame_tests;

#[cfg(test)]
mod jog_default_tests;

impl Studio {
    pub(super) fn daily_machine_connected(&self) -> bool {
        self.machine_ui.connected()
    }

    pub(super) fn daily_reference_generation(&self) -> Option<u64> {
        self.machine_ui
            .runtime
            .as_ref()
            .map(RuntimeHandle::reference_generation)
    }
    pub(super) fn daily_coordinate_context(
        &self,
    ) -> Result<(MachineProfile, crate::machine::CoordinateObservation, u64), String> {
        let guard = self.position_guard()?;
        Ok((
            guard.profile,
            guard
                .coordinates
                .ok_or("A fresh coherent G54 coordinate basis is required")?,
            guard.connection_epoch,
        ))
    }
    pub(super) fn clear_daily_machine_reviews(&mut self) {
        self.cancel_frame();
    }
}

impl Studio {
    /// Runtime state and fresh work position for the Live window.
    pub(super) fn live_runtime_view(&self) -> (Option<RuntimeState>, Option<[f64; 2]>) {
        self.machine_ui
            .runtime
            .as_ref()
            .map_or((None, None), |runtime| {
                (
                    Some(runtime.status().state),
                    runtime.fresh_work_position(std::time::Duration::from_secs(2)),
                )
            })
    }
    /// Hold, resume or stop through the same runtime commands as the strip.
    pub(super) fn live_runtime_command(&mut self, key: &str) {
        let Some(runtime) = &self.machine_ui.runtime else {
            return;
        };
        let result = match key {
            "machine.hold" => runtime.hold(),
            "machine.resume" => runtime.resume(),
            _ => runtime.stop(),
        };
        if let Err(error) = result {
            self.fail_notice("machine.notice.action_failed", error);
        }
    }
    pub(super) fn daily_observed_position(&self) -> Option<[f64; 2]> {
        let runtime = self.machine_ui.runtime.as_ref()?;
        runtime.require_bed_reference().ok()?;
        runtime
            .fresh_work_position(std::time::Duration::from_secs(2))
            .map(|point| {
                self.machine_ui.active().map_or(point, |profile| {
                    profile.origin.map_point(point, profile.workspace_mm)
                })
            })
    }
}

#[cfg(test)]
mod daily_integration_tests;

/// Bounded presentation of the existing authorities; never writes runtime state.
impl Studio {
    pub(super) fn bottom_machine_feedback(
        &self,
        ctx: &egui::Context,
    ) -> Option<(super::machine_status::StatusPresentation, bool)> {
        let state = self
            .machine_ui
            .runtime
            .as_ref()
            .map(|runtime| runtime.status().state);
        let critical = matches!(
            state,
            Some(
                RuntimeState::Alarm
                    | RuntimeState::Uncertain
                    | RuntimeState::Error
                    | RuntimeState::Diagnostics
                    | RuntimeState::NotReady
            )
        );
        let preparation = super::machine_status::preparation_replaces_status(
            state,
            self.daily_error_detail().is_some(),
            self.job.is_some(),
            false,
        );
        let mut failure = critical;
        let status = if preparation && self.daily_error_detail().is_some() {
            let error = self.daily_error_detail().unwrap();
            failure = true;
            let (summary, guidance) = match error {
                crate::processing::UNASSIGNED_ARTWORK_ERROR => (
                    localization::text(ctx, "preview_ui.assignment_required"),
                    Some(localization::text(ctx, "preview_ui.assignment_guidance")),
                ),
                "A fresh G54 work position is required"
                | "A fresh coherent G54 coordinate basis is required" => {
                    (localization::text(ctx, "machine.position_required"), None)
                }
                "Processing inputs or captured position changed; prepare Preview again" => (
                    localization::text(ctx, "machine.stale_capture_preview"),
                    None,
                ),
                _ => localization::preparation_failure_feedback(ctx, &self.doc, error),
            };
            super::machine_status::StatusPresentation {
                summary,
                detail: Some(error.to_owned()),
                guidance,
            }
        } else if preparation && self.job.is_some() {
            super::machine_status::StatusPresentation {
                summary: localization::text(ctx, "preview_ui.preparing"),
                detail: None,
                guidance: None,
            }
        } else {
            if self.machine_ui.runtime.is_none()
                && self.machine_ui.active().is_none()
                && self.machine_ui.status == "Offline"
            {
                return None;
            }
            self.machine_ui.status_presentation(ctx)
        };
        Some((status, failure))
    }
}

impl Studio {
    pub(super) fn completed_machine_program_id(&self) -> Option<&str> {
        use crate::machine::{JobStatus, RuntimeActivity};
        let runtime = self.machine_ui.runtime.as_ref()?;
        let status = runtime.status();
        (self.machine_ui.active() == Some(runtime.profile())
            && matches!(
                status.activity,
                Some(RuntimeActivity::Job {
                    status: JobStatus::Completed,
                    ..
                })
            ))
        .then_some(status.plan_id.as_deref())
        .flatten()
    }
}

#[cfg(test)]
mod coordinate_display_tests;

#[cfg(test)]
mod positioning_origin_337;
