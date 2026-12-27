//! Asynchronous, revision-guarded project Open/Save controller.
//!
//! Native file dialogs remain a caller responsibility. This controller owns
//! only bounded worker scheduling and the truth about whether a completed I/O
//! result still belongs to the current document revision.

use crate::{
    document::Document,
    lbrn_import::PageFormat,
    project_storage::{self, LoadedProject, SaveReceipt},
};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OpenPurpose {
    User,
    Startup,
    /// Chosen in "Open recent": an unavailable file is reported by name.
    Recent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecentFailure {
    Missing,
    Unreadable,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Continuation {
    New,
    ChooseOpen,
    OpenRecent,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectIoOperation {
    Open,
    Save,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ProjectIoStatus {
    Idle,
    Opening { path: PathBuf },
    Saving { path: PathBuf },
    Cancelling { operation: ProjectIoOperation },
}

#[derive(Debug)]
pub(super) enum ProjectIoEvent {
    LbrnReady {
        path: PathBuf,
        prepared: Box<crate::lbrn_import::proposal::PreparedLbrn>,
        revision: u64,
        epoch: u64,
    },
    Loaded {
        loaded: LoadedProject,
        purpose: OpenPurpose,
    },
    LoadDiscarded {
        path: PathBuf,
        requested_revision: u64,
        current_revision: u64,
    },
    SavedCurrent {
        receipt: SaveReceipt,
        continuation: Option<Continuation>,
    },
    SavedStale {
        receipt: SaveReceipt,
        snapshot_revision: u64,
        current_revision: u64,
    },
    Cancelled {
        operation: ProjectIoOperation,
    },
    Failed {
        operation: ProjectIoOperation,
        message: String,
    },
    RecentFailed {
        path: PathBuf,
        reason: RecentFailure,
        message: String,
    },
}

enum Request {
    Lbrn {
        format: PageFormat,
        path: PathBuf,
        revision: u64,
        epoch: u64,
        recent: bool,
    },
    Open {
        path: PathBuf,
        revision: u64,
        purpose: OpenPurpose,
    },
    Save {
        snapshot: Box<Document>,
        revision: u64,
        destination: Result<Box<crate::plan_export::DestinationReview>, (PathBuf, String)>,
        metadata: project_storage::Metadata,
        baseline: Option<project_storage::DiskBaseline>,
        continuation: Option<Continuation>,
    },
}

impl Request {
    fn operation(&self) -> ProjectIoOperation {
        match self {
            Self::Open { .. } | Self::Lbrn { .. } => ProjectIoOperation::Open,
            Self::Save { .. } => ProjectIoOperation::Save,
        }
    }

    /// Runs on the worker: why a recent entry cannot even be read.
    fn unavailable_recent(&self) -> Option<(PathBuf, std::io::Error)> {
        let path = match self {
            Self::Lbrn {
                path, recent: true, ..
            }
            | Self::Open {
                path,
                purpose: OpenPurpose::Recent,
                ..
            } => path,
            _ => return None,
        };
        std::fs::File::open(path)
            .err()
            .map(|error| (path.clone(), error))
    }
}

fn is_lbrn(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("lbrn") || extension.eq_ignore_ascii_case("lbrn2")
    })
}

enum WorkerResult {
    Unavailable {
        path: PathBuf,
        error: std::io::Error,
    },
    Lbrn {
        path: PathBuf,
        recent: bool,
        revision: u64,
        epoch: u64,
        result: Result<Box<crate::lbrn_import::proposal::PreparedLbrn>, String>,
    },
    Open {
        path: PathBuf,
        revision: u64,
        purpose: OpenPurpose,
        result: Result<LoadedProject, String>,
    },
    Save {
        revision: u64,
        continuation: Option<Continuation>,
        result: Result<SaveReceipt, String>,
    },
}

struct ActiveJob {
    operation: ProjectIoOperation,
    path: PathBuf,
    revision: u64,
    rx: mpsc::Receiver<WorkerResult>,
    cancel: Arc<AtomicBool>,
    superseded: bool,
    continuation_override: Option<Continuation>,
    discard_continuation: bool,
}

/// Owns at most one active I/O worker and one queued latest request.
///
/// Replacing a request first cancels the active worker. The replacement starts
/// only after that worker has returned, so two saves can never race to publish
/// the same target from this controller.
#[derive(Default)]
pub(super) struct ProjectIoController {
    active: Option<ActiveJob>,
    queued: Option<Request>,
}

impl ProjectIoController {
    #[cfg(test)]
    pub(super) fn request_project(
        &mut self,
        path: PathBuf,
        revision: u64,
        epoch: u64,
        purpose: OpenPurpose,
    ) {
        self.request_with_format(path, revision, epoch, purpose, PageFormat::Drawing)
    }

    /// Route startup, file dialog and recent paths through the same format check.
    pub(super) fn request_with_format(
        &mut self,
        path: PathBuf,
        revision: u64,
        epoch: u64,
        purpose: OpenPurpose,
        format: PageFormat,
    ) {
        if is_lbrn(&path) {
            self.submit(Request::Lbrn {
                format,
                path,
                revision,
                epoch,
                recent: purpose == OpenPurpose::Recent,
            });
        } else {
            self.request_open(path, revision, purpose);
        }
    }
    pub(super) fn request_open(&mut self, path: PathBuf, revision: u64, purpose: OpenPurpose) {
        self.submit(Request::Open {
            path,
            revision,
            purpose,
        });
    }

    #[cfg(test)]
    pub(super) fn request_save(
        &mut self,
        snapshot: Document,
        revision: u64,
        target: PathBuf,
        source: Option<crate::project_storage::ProjectSource>,
        continuation: Option<Continuation>,
    ) {
        let baseline = source
            .as_ref()
            .map(project_storage::ProjectSource::baseline);
        self.request_save_with_metadata(
            snapshot,
            revision,
            target,
            source.map(|s| s.metadata).unwrap_or_default(),
            baseline,
            continuation,
        );
    }
    pub(super) fn request_save_with_metadata(
        &mut self,
        snapshot: Document,
        revision: u64,
        target: PathBuf,
        metadata: project_storage::Metadata,
        baseline: Option<project_storage::DiskBaseline>,
        continuation: Option<Continuation>,
    ) {
        let destination = project_storage::review_target(&target)
            .map(Box::new)
            .map_err(|error| (target, error));
        self.submit(Request::Save {
            snapshot: Box::new(snapshot),
            revision,
            destination,
            metadata,
            baseline,
            continuation,
        });
    }

    pub(super) fn is_busy(&self) -> bool {
        self.active.is_some() || self.queued.is_some()
    }

    pub(super) fn status(&self) -> ProjectIoStatus {
        let Some(active) = &self.active else {
            return ProjectIoStatus::Idle;
        };
        if active.cancel.load(Ordering::Relaxed) {
            return ProjectIoStatus::Cancelling {
                operation: active.operation,
            };
        }
        match active.operation {
            ProjectIoOperation::Open => ProjectIoStatus::Opening {
                path: active.path.clone(),
            },
            ProjectIoOperation::Save => ProjectIoStatus::Saving {
                path: active.path.clone(),
            },
        }
    }

    /// Request cooperative cancellation. The controller remains busy until the
    /// worker acknowledges cancellation; callers must keep close requests
    /// cancelled during that interval.
    pub(super) fn cancel(&mut self) {
        self.queued = None;
        if let Some(active) = &mut self.active {
            active.cancel.store(true, Ordering::Relaxed);
            active.continuation_override = None;
            active.discard_continuation = true;
        }
    }

    /// Attach a continuation to an already-running save only when it represents
    /// the exact current revision. This is used by Save-then-Quit without
    /// starting a second write.
    pub(super) fn continue_after_current_save(
        &mut self,
        current_revision: u64,
        continuation: Continuation,
    ) -> bool {
        if let Some(active) = self.active.as_mut() {
            if active.operation == ProjectIoOperation::Save
                && active.revision == current_revision
                && !active.superseded
                && !active.cancel.load(Ordering::Relaxed)
            {
                active.continuation_override = Some(continuation);
                return true;
            }
        }
        false
    }

    /// Drain completed work without blocking. A load or save may have produced
    /// a valid disk result and still be stale for the current editor revision.
    pub(super) fn poll(&mut self, current_revision: u64) -> Vec<ProjectIoEvent> {
        let mut events = Vec::new();
        let completed = self.active.as_ref().map(|active| active.rx.try_recv());
        match completed {
            Some(Ok(result)) => {
                let active = self.active.take().expect("completed active project job");
                if !active.superseded {
                    if active.operation == ProjectIoOperation::Open
                        && active.cancel.load(Ordering::Relaxed)
                    {
                        events.push(ProjectIoEvent::Cancelled {
                            operation: ProjectIoOperation::Open,
                        });
                    } else {
                        let event = event_from_result(
                            result,
                            current_revision,
                            active.continuation_override,
                            active.discard_continuation,
                        );
                        events.push(event);
                    }
                }
                self.start_queued();
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                let active = self.active.take().expect("disconnected active project job");
                if !active.superseded {
                    events.push(ProjectIoEvent::Failed {
                        operation: active.operation,
                        message: "Project worker stopped without a result".into(),
                    });
                }
                self.start_queued();
            }
            Some(Err(mpsc::TryRecvError::Empty)) => {}
            None => self.start_queued(),
        }
        events
    }

    /// Compact honest status: the backend does not expose byte progress, so the
    /// UI deliberately shows an indeterminate spinner rather than a fake bar.
    pub(super) fn show_status(&mut self, ui: &mut egui::Ui) {
        if !self.is_busy() {
            return;
        }
        let status = self.status();
        ui.horizontal(|ui| {
            ui.spinner();
            let (label, path) = match &status {
                ProjectIoStatus::Opening { path } => ("project.io.opening", Some(path)),
                ProjectIoStatus::Saving { path } => ("project.io.saving", Some(path)),
                ProjectIoStatus::Cancelling { .. } => ("project.io.cancelling", None),
                ProjectIoStatus::Idle => ("project.io.working", None),
            };
            ui.label(super::localization::text(ui.ctx(), label));
            if let Some(path) = path {
                ui.label(
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("project"),
                )
                .on_hover_text(path.display().to_string());
            }
            if !matches!(status, ProjectIoStatus::Cancelling { .. })
                && ui
                    .button(super::localization::text(ui.ctx(), "cancel"))
                    .clicked()
            {
                self.cancel();
            }
        });
    }

    fn submit(&mut self, request: Request) {
        if let Some(active) = &mut self.active {
            active.cancel.store(true, Ordering::Relaxed);
            active.superseded = true;
            self.queued = Some(request);
        } else {
            self.queued = Some(request);
            self.start_queued();
        }
    }

    fn start_queued(&mut self) {
        if self.active.is_some() {
            return;
        }
        let Some(request) = self.queued.take() else {
            return;
        };
        let operation = request.operation();
        let (path, revision) = match &request {
            Request::Lbrn { path, revision, .. } => (path.clone(), *revision),
            Request::Open { path, revision, .. } => (path.clone(), *revision),
            Request::Save {
                destination,
                revision,
                ..
            } => (
                match destination {
                    Ok(review) => review.target().to_owned(),
                    Err((path, _)) => path.clone(),
                },
                *revision,
            ),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Some((path, error)) = request.unavailable_recent() {
                let _ = tx.send(WorkerResult::Unavailable { path, error });
                return;
            }
            let result = match request {
                Request::Lbrn {
                    format,
                    path,
                    revision,
                    epoch,
                    recent,
                } => WorkerResult::Lbrn {
                    revision,
                    epoch,
                    result: crate::lbrn_import::proposal::prepare(&path, &worker_cancel)
                        .and_then(|proposal| proposal.with_format(format, &worker_cancel))
                        .map(Box::new),
                    path,
                    recent,
                },
                Request::Open {
                    path,
                    revision,
                    purpose,
                } => WorkerResult::Open {
                    result: project_storage::load(&path, &worker_cancel),
                    path,
                    revision,
                    purpose,
                },
                Request::Save {
                    snapshot,
                    revision,
                    destination,
                    metadata,
                    baseline,
                    continuation,
                } => {
                    let result = destination
                        .map_err(|(_, error)| error)
                        .and_then(|review| {
                            project_storage::stage_with_metadata(
                                &snapshot,
                                *review,
                                metadata,
                                baseline,
                                &worker_cancel,
                            )
                        })
                        .and_then(|staged| staged.publish(&worker_cancel));
                    WorkerResult::Save {
                        revision,
                        continuation,
                        result,
                    }
                }
            };
            let _ = tx.send(result);
        });
        self.active = Some(ActiveJob {
            operation,
            path,
            revision,
            rx,
            cancel,
            superseded: false,
            continuation_override: None,
            discard_continuation: false,
        });
    }
}

fn event_from_result(
    result: WorkerResult,
    current_revision: u64,
    continuation_override: Option<Continuation>,
    discard_continuation: bool,
) -> ProjectIoEvent {
    match result {
        WorkerResult::Unavailable { path, error } => ProjectIoEvent::RecentFailed {
            path,
            reason: if error.kind() == std::io::ErrorKind::NotFound {
                RecentFailure::Missing
            } else {
                RecentFailure::Unreadable
            },
            message: error.to_string(),
        },
        WorkerResult::Lbrn {
            path,
            recent,
            revision,
            epoch,
            result,
        } => match result {
            Ok(prepared) if revision == current_revision => ProjectIoEvent::LbrnReady {
                path,
                prepared,
                revision,
                epoch,
            },
            Ok(_) => ProjectIoEvent::Failed {
                operation: ProjectIoOperation::Open,
                message: "Import result discarded because the document changed".into(),
            },
            Err(message) if is_cancelled(&message) => ProjectIoEvent::Cancelled {
                operation: ProjectIoOperation::Open,
            },
            Err(message) if recent => ProjectIoEvent::RecentFailed {
                path,
                reason: RecentFailure::Invalid,
                message,
            },
            Err(message) => ProjectIoEvent::Failed {
                operation: ProjectIoOperation::Open,
                message,
            },
        },
        WorkerResult::Open {
            path,
            revision,
            purpose,
            result,
        } => match result {
            Ok(loaded) if revision == current_revision => {
                ProjectIoEvent::Loaded { loaded, purpose }
            }
            Ok(_) => ProjectIoEvent::LoadDiscarded {
                path,
                requested_revision: revision,
                current_revision,
            },
            Err(message) if is_cancelled(&message) => ProjectIoEvent::Cancelled {
                operation: ProjectIoOperation::Open,
            },
            Err(message) if purpose == OpenPurpose::Recent => ProjectIoEvent::RecentFailed {
                path,
                reason: RecentFailure::Invalid,
                message,
            },
            Err(message) => ProjectIoEvent::Failed {
                operation: ProjectIoOperation::Open,
                message,
            },
        },
        WorkerResult::Save {
            revision,
            mut continuation,
            result,
        } => {
            if discard_continuation {
                continuation = None;
            } else if continuation_override.is_some() {
                continuation = continuation_override;
            }
            match result {
                Ok(receipt) if revision == current_revision => ProjectIoEvent::SavedCurrent {
                    receipt,
                    continuation,
                },
                Ok(receipt) => ProjectIoEvent::SavedStale {
                    receipt,
                    snapshot_revision: revision,
                    current_revision,
                },
                Err(message) if is_cancelled(&message) => ProjectIoEvent::Cancelled {
                    operation: ProjectIoOperation::Save,
                },
                Err(message) => ProjectIoEvent::Failed {
                    operation: ProjectIoOperation::Save,
                    message,
                },
            }
        }
    }
}

fn is_cancelled(message: &str) -> bool {
    message == "Project operation cancelled"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_storage::ProjectFormat;
    use std::{fs, path::Path, thread, time::Duration};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "sparkline-project-io-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait_for_event(controller: &mut ProjectIoController, revision: u64) -> ProjectIoEvent {
        for _ in 0..500 {
            if let Some(event) = controller.poll(revision).into_iter().next() {
                return event;
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("project worker did not finish");
    }

    #[test]
    fn lbrn_latest_request_is_ready_without_an_extra_busy_review_state() {
        let temp = TempDir::new("lbrn-simple-open");
        let first = temp.path().join("first.lbrn2");
        let latest = temp.path().join("latest.lbrn2");
        for path in [&first, &latest] {
            fs::write(path, include_bytes!("../../fixtures/lbrn/compact.lbrn2")).unwrap();
        }
        let mut controller = ProjectIoController::default();
        controller.request_project(first, 8, 3, OpenPurpose::User);
        controller.request_project(latest, 8, 3, OpenPurpose::Recent);
        let ProjectIoEvent::LbrnReady {
            prepared, epoch, ..
        } = wait_for_event(&mut controller, 8)
        else {
            panic!("expected ready artwork");
        };
        assert_eq!(prepared.document.name, "latest");
        assert_eq!(epoch, 3);
        assert!(!controller.is_busy());
    }

    #[test]
    fn lbrn_cancelled_worker_never_returns_artwork_for_adoption() {
        let temp = TempDir::new("lbrn-cancel");
        let path = temp.path().join("source.lbrn2");
        fs::write(&path, include_bytes!("../../fixtures/lbrn/compact.lbrn2")).unwrap();
        let mut controller = ProjectIoController::default();
        controller.request_project(path, 8, 3, OpenPurpose::User);
        controller.cancel();
        assert!(matches!(
            wait_for_event(&mut controller, 8),
            ProjectIoEvent::Cancelled {
                operation: ProjectIoOperation::Open
            }
        ));
        assert!(!controller.is_busy());
    }

    #[test]
    fn lbrn_completed_proposal_is_rejected_after_revision_change() {
        let temp = TempDir::new("lbrn-stale");
        let path = temp.path().join("source.lbrn2");
        fs::write(&path, include_bytes!("../../fixtures/lbrn/compact.lbrn2")).unwrap();
        let mut controller = ProjectIoController::default();
        controller.request_project(path, 8, 3, OpenPurpose::Startup);
        assert!(matches!(
            wait_for_event(&mut controller, 9),
            ProjectIoEvent::Failed {
                operation: ProjectIoOperation::Open,
                ..
            }
        ));
        assert!(!controller.is_busy());
    }

    #[test]
    fn continuation_variants_keep_open_dialog_distinct_from_other_actions() {
        assert_ne!(Continuation::New, Continuation::ChooseOpen);
        assert_ne!(Continuation::ChooseOpen, Continuation::Quit);
    }

    #[test]
    fn same_revision_save_returns_authoritative_receipt_and_continuation() {
        let temp = TempDir::new("save-current");
        let target = temp.path().join("current.spark");
        let snapshot = Document::demo();
        let mut controller = ProjectIoController::default();
        controller.request_save(
            snapshot.clone(),
            7,
            target.clone(),
            None,
            Some(Continuation::Quit),
        );

        match wait_for_event(&mut controller, 7) {
            ProjectIoEvent::SavedCurrent {
                receipt,
                continuation,
            } => {
                assert_eq!(receipt.document, snapshot);
                assert_eq!(receipt.source.path, target);
                assert_eq!(continuation, Some(Continuation::Quit));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn close_continuation_can_attach_to_an_exact_running_save() {
        let temp = TempDir::new("attach-continuation");
        let target = temp.path().join("current.spark");
        let mut controller = ProjectIoController::default();
        controller.request_save(Document::demo(), 12, target, None, None);

        assert!(!controller.continue_after_current_save(13, Continuation::Quit));
        assert!(controller.continue_after_current_save(12, Continuation::Quit));
        match wait_for_event(&mut controller, 12) {
            ProjectIoEvent::SavedCurrent { continuation, .. } => {
                assert_eq!(continuation, Some(Continuation::Quit));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn stale_save_writes_valid_file_but_drops_continuation() {
        let temp = TempDir::new("save-stale");
        let target = temp.path().join("stale.spark");
        let snapshot = Document::demo();
        let mut controller = ProjectIoController::default();
        controller.request_save(
            snapshot.clone(),
            3,
            target.clone(),
            None,
            Some(Continuation::ChooseOpen),
        );

        match wait_for_event(&mut controller, 4) {
            ProjectIoEvent::SavedStale {
                receipt,
                snapshot_revision,
                current_revision,
            } => {
                assert_eq!(snapshot_revision, 3);
                assert_eq!(current_revision, 4);
                assert_eq!(receipt.source.path, target);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let loaded = project_storage::load(&target, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.document, snapshot);
    }

    #[test]
    fn late_load_is_discarded_after_document_revision_changes() {
        let temp = TempDir::new("load-stale");
        let target = temp.path().join("source.spark");
        let document = Document::demo();
        project_storage::save(&document, &target, None, &AtomicBool::new(false)).unwrap();
        let mut controller = ProjectIoController::default();
        controller.request_open(target.clone(), 10, OpenPurpose::User);

        match wait_for_event(&mut controller, 11) {
            ProjectIoEvent::LoadDiscarded {
                path,
                requested_revision,
                current_revision,
            } => {
                assert_eq!(path, target);
                assert_eq!(requested_revision, 10);
                assert_eq!(current_revision, 11);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn older_schema_source_is_upgraded_in_place() {
        let temp = TempDir::new("legacy-overwrite");
        let target = temp.path().join("legacy.spark");
        std::fs::write(&target, b"older bytes").unwrap();
        let mut controller = ProjectIoController::default();
        controller.request_save(
            Document::demo(),
            2,
            target.clone(),
            Some(crate::project_storage::ProjectSource {
                metadata: Default::default(),
                path: target.clone(),
                format: ProjectFormat::LegacyJson(1),
                disk_sha256: <sha2::Sha256 as sha2::Digest>::digest(b"older bytes").into(),
            }),
            None,
        );

        match wait_for_event(&mut controller, 2) {
            ProjectIoEvent::SavedCurrent { receipt, .. } => {
                assert_eq!(receipt.source.path, target);
                assert_eq!(receipt.source.format, ProjectFormat::Container5);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(
            crate::project_storage::inspect(&target).unwrap(),
            ProjectFormat::Container5
        );
    }

    #[test]
    fn latest_request_waits_for_cancelled_worker_and_wins() {
        let temp = TempDir::new("coalesce");
        let first_path = temp.path().join("first.spark");
        let second_path = temp.path().join("second.spark");
        let first = Document::default();
        let second = Document::demo();
        project_storage::save(&first, &first_path, None, &AtomicBool::new(false)).unwrap();
        project_storage::save(&second, &second_path, None, &AtomicBool::new(false)).unwrap();
        let mut controller = ProjectIoController::default();
        controller.request_open(first_path, 5, OpenPurpose::User);
        controller.request_open(second_path, 5, OpenPurpose::Startup);

        let event = wait_for_event(&mut controller, 5);
        match event {
            ProjectIoEvent::Loaded { loaded, purpose } => {
                assert_eq!(loaded.document, second);
                assert_eq!(purpose, OpenPurpose::Startup);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!controller.is_busy());
    }

    #[test]
    fn explicit_cancel_reports_operation_and_keeps_controller_bounded() {
        let temp = TempDir::new("cancel");
        let target = temp.path().join("cancel.spark");
        let mut controller = ProjectIoController::default();
        controller.request_save(Document::demo(), 1, target.clone(), None, None);
        assert_eq!(
            controller.status(),
            ProjectIoStatus::Saving { path: target }
        );
        controller.cancel();

        match wait_for_event(&mut controller, 1) {
            ProjectIoEvent::Cancelled { operation } => {
                assert_eq!(operation, ProjectIoOperation::Save);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!controller.is_busy());
    }

    #[test]
    fn cancelling_finished_but_unpolled_open_never_adopts_it() {
        let loaded = LoadedProject {
            document: Document::demo(),
            source: crate::project_storage::ProjectSource {
                metadata: Default::default(),
                path: PathBuf::from("finished.spark"),
                disk_sha256: [0; 32],
                format: ProjectFormat::Container5,
            },
        };
        let (tx, rx) = mpsc::channel();
        tx.send(WorkerResult::Open {
            path: PathBuf::from("finished.spark"),
            revision: 9,
            purpose: OpenPurpose::Startup,
            result: Ok(loaded),
        })
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut controller = ProjectIoController {
            active: Some(ActiveJob {
                operation: ProjectIoOperation::Open,
                path: PathBuf::from("finished.spark"),
                revision: 9,
                rx,
                cancel,
                superseded: false,
                continuation_override: None,
                discard_continuation: false,
            }),
            queued: None,
        };

        controller.cancel();
        assert!(matches!(
            controller.poll(9).as_slice(),
            [ProjectIoEvent::Cancelled {
                operation: ProjectIoOperation::Open
            }]
        ));
        assert!(!controller.is_busy());
    }

    #[test]
    fn quality869_save_as_preserves_a_file_created_while_queued() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chosen.spark");
        let mut io = ProjectIoController::default();
        io.request_open(dir.path().join("missing.spark"), 1, OpenPurpose::User);
        // Until poll() sees completion of the first worker, the save is queued.
        io.request_save(Document::demo(), 1, path.clone(), None, None);
        fs::write(&path, b"external project").unwrap();
        let event = wait_for_event(&mut io, 1);
        assert_eq!(fs::read(path).unwrap(), b"external project");
        assert!(matches!(
            event,
            ProjectIoEvent::Failed {
                operation: ProjectIoOperation::Save,
                ..
            }
        ));
    }
}
