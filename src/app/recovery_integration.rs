//! Non-blocking application lifecycle for verified artwork recovery.
//!
//! `Studio` remains responsible for document adoption, dirty prompts and widgets. This
//! controller schedules storage work and exposes explicit events/actions without ever
//! performing project I/O on the egui thread.

use crate::{
    document::Document,
    project_recovery::{
        RecoveryCandidate, RecoveryDocumentId, RecoveryError, RecoveryLimits, RecoverySession,
        RecoverySessionId, RecoverySnapshot, RecoveryStore,
    },
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

const SNAPSHOT_DEBOUNCE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RecoveryOrigin {
    pub session_id: RecoverySessionId,
    pub document_id: RecoveryDocumentId,
}

#[derive(Clone, Debug)]
pub(super) struct RecoveredDocument {
    pub document: Document,
    pub origin: RecoveryOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RecoveryEvent {
    Ready,
    CandidatesChanged,
    DiscoveryWarning { message: String },
    SnapshotSaved { revision: u64 },
    CurrentRetired,
    CandidateDiscarded { origin: RecoveryOrigin },
    ReadyToClose,
    Failed { message: String },
}

#[derive(Clone)]
struct CurrentDocument {
    generation: u64,
    document_id: Option<RecoveryDocumentId>,
    allocation_pending: bool,
    retirement_pending: bool,
    dirty: bool,
    observed_revision: u64,
    scheduled_revision: Option<u64>,
    debounce_deadline: Option<Instant>,
    saved_path: Option<PathBuf>,
    recovered_origin: Option<RecoveryOrigin>,
}

impl CurrentDocument {
    fn initial() -> Self {
        Self {
            generation: 0,
            document_id: None,
            allocation_pending: false,
            retirement_pending: false,
            dirty: false,
            observed_revision: 0,
            scheduled_revision: None,
            debounce_deadline: None,
            saved_path: None,
            recovered_origin: None,
        }
    }
}

enum Intent {
    Allocate {
        generation: u64,
        saved_path: Option<PathBuf>,
        timestamp_ms: u64,
    },
    Snapshot {
        generation: u64,
        document_id: RecoveryDocumentId,
        document: Box<Document>,
        revision: u64,
        saved_path: Option<PathBuf>,
        timestamp_ms: u64,
    },
    Retire {
        generation: u64,
        document_id: RecoveryDocumentId,
        timestamp_ms: u64,
    },
    DiscardCandidate {
        origin: RecoveryOrigin,
        timestamp_ms: u64,
    },
    MarkClean {
        timestamp_ms: u64,
    },
}

impl Intent {
    fn is_snapshot_for(&self, generation: u64) -> bool {
        matches!(self, Self::Snapshot { generation: value, .. } if *value == generation)
    }

    fn is_terminal_clean(&self) -> bool {
        matches!(self, Self::MarkClean { .. })
    }
}

enum WorkerOutput {
    Initialized {
        store: RecoveryStore,
        session: RecoverySession,
        candidates: Vec<RecoveryCandidate>,
        discovery_warning: Option<String>,
    },
    Allocated {
        generation: u64,
        document_id: RecoveryDocumentId,
    },
    Snapshotted {
        generation: u64,
        snapshot: RecoverySnapshot,
    },
    Retired {
        generation: u64,
        document_id: RecoveryDocumentId,
    },
    CandidateDiscarded {
        origin: RecoveryOrigin,
    },
    Clean,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveKind {
    Initialize,
    Allocate,
    Snapshot { generation: u64, revision: u64 },
    Retire,
    DiscardCandidate { origin: RecoveryOrigin },
    MarkClean,
}

struct ActiveJob {
    kind: ActiveKind,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<WorkerOutput>,
}

pub(super) struct RecoveryController {
    store: Option<RecoveryStore>,
    session: Option<RecoverySession>,
    active: Option<ActiveJob>,
    queued: VecDeque<Intent>,
    candidates: Vec<RecoveryCandidate>,
    current: CurrentDocument,
    closing: bool,
    ready_to_close: bool,
    failed: bool,
    root: PathBuf,
    last_error: Option<String>,
    shutdown_failure: Option<String>,
    shutdown_started: Option<Instant>,
    unclean_exit_reviewed: bool,
    // Keep the fixture alive across failed initialization and retry.
    #[cfg(test)]
    test_directory: Option<Arc<tempfile::TempDir>>,
}

impl RecoveryController {
    #[cfg(not(test))]
    pub(super) fn start_for_preferences(preferences_path: &Path, timestamp_ms: u64) -> Self {
        Self::start(preferences_path.with_file_name("recovery"), timestamp_ms)
    }

    #[cfg(test)]
    pub(super) fn start_for_preferences(_preferences_path: &Path, timestamp_ms: u64) -> Self {
        let directory = Arc::new(
            tempfile::TempDir::with_prefix("sparkline-test-recovery-")
                .expect("create an isolated recovery directory for Studio"),
        );
        Self::start_with_directory(directory.path().to_owned(), timestamp_ms, Some(directory))
    }

    fn start(root: PathBuf, timestamp_ms: u64) -> Self {
        Self::start_with_directory(
            root,
            timestamp_ms,
            #[cfg(test)]
            None,
        )
    }

    fn start_with_directory(
        root: PathBuf,
        timestamp_ms: u64,
        #[cfg(test)] test_directory: Option<Arc<tempfile::TempDir>>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let worker_root = root.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        #[cfg(test)]
        let worker_directory = test_directory.clone();
        let _ = thread::spawn(move || {
            let result = (|| {
                let store = RecoveryStore::new(worker_root, RecoveryLimits::default())?;
                #[cfg(test)]
                let store = store.with_test_directory(worker_directory);
                let (candidates, mut warnings) = match store.discover_with_warnings(&worker_cancel)
                {
                    Ok(found) => found,
                    Err(RecoveryError::Cancelled) => return Err(RecoveryError::Cancelled),
                    Err(error) => (Vec::new(), vec![error.to_string()]),
                };
                // Hold each lock only while needed. A cancelled initializer must
                // never advance from discovery to pruning or admission.
                store.prune_cancellable(&worker_cancel, Some(&mut warnings))?;
                let session = store.begin_session_cancellable(timestamp_ms, &worker_cancel)?;
                let discovery_warning = (!warnings.is_empty()).then(|| warnings.join("\n"));
                Ok::<_, RecoveryError>((store, session, candidates, discovery_warning))
            })();
            let output = match result {
                Ok((store, session, candidates, discovery_warning)) => WorkerOutput::Initialized {
                    store,
                    session,
                    candidates,
                    discovery_warning,
                },
                Err(RecoveryError::Cancelled) => WorkerOutput::Cancelled,
                Err(error) => WorkerOutput::Failed(error.to_string()),
            };
            let _ = sender.send(output);
        });
        Self {
            store: None,
            session: None,
            active: Some(ActiveJob {
                kind: ActiveKind::Initialize,
                cancel,
                receiver,
            }),
            queued: VecDeque::new(),
            candidates: Vec::new(),
            current: CurrentDocument::initial(),
            closing: false,
            ready_to_close: false,
            failed: false,
            root,
            last_error: None,
            shutdown_failure: None,
            shutdown_started: None,
            unclean_exit_reviewed: false,
            #[cfg(test)]
            test_directory,
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        self.active.is_some() || !self.queued.is_empty()
    }

    fn next_wakeup(&self, now: Instant) -> Option<Duration> {
        if self.is_busy() {
            return Some(Duration::from_millis(20));
        }
        if self.failed || self.closing || self.ready_to_close() {
            return None;
        }
        self.current
            .debounce_deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    pub(super) fn ready_to_close(&self) -> bool {
        self.ready_to_close || self.unclean_exit_reviewed
    }

    pub(super) fn candidates(&self) -> &[RecoveryCandidate] {
        &self.candidates
    }

    /// Whether the operator still has to decide about this candidate. The one
    /// already recovered into the current document stays stored until Save or
    /// discard, but it is no longer a pending question.
    pub(super) fn awaits_review(&self, index: usize) -> bool {
        self.candidates.get(index).is_some_and(|candidate| {
            self.current.recovered_origin.as_ref().is_none_or(|open| {
                !self.candidates.iter().any(|other| {
                    open.session_id == other.snapshot.session_id
                        && open.document_id == other.snapshot.document_id
                        && candidate.sha256 == other.sha256
                })
            })
        })
    }

    // Only group verified bytes for display. Each origin keeps its own actions.
    fn review_groups(&self) -> Vec<Vec<usize>> {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut positions = std::collections::HashMap::new();
        for (index, candidate) in self.candidates.iter().enumerate() {
            if self.awaits_review(index) {
                let position = *positions.entry(&candidate.sha256).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
                groups[position].push(index);
            }
        }
        groups
    }

    /// Clone a verified candidate for application adoption without deleting its
    /// crashed-session source. The source is retained until explicit Save/discard.
    pub(super) fn candidate_for_recovery(&self, index: usize) -> Option<RecoveredDocument> {
        let candidate = self.candidates.get(index)?;
        Some(RecoveredDocument {
            document: candidate.document.clone(),
            origin: RecoveryOrigin {
                session_id: candidate.snapshot.session_id.clone(),
                document_id: candidate.snapshot.document_id.clone(),
            },
        })
    }

    /// Observe the current revision. This method is cheap on ordinary frames;
    /// it clones `document` only when the debounce expires and a snapshot can be queued.
    pub(super) fn observe(
        &mut self,
        document: &Document,
        revision: u64,
        dirty: bool,
        saved_path: Option<PathBuf>,
        now: Instant,
        timestamp_ms: u64,
    ) {
        if self.closing || self.failed {
            return;
        }
        self.current.saved_path = saved_path;
        if !dirty {
            self.current.dirty = false;
            self.current.debounce_deadline = None;
            self.current.scheduled_revision = None;
            self.queue_current_retirement(timestamp_ms);
            self.pump();
            return;
        }
        self.current.dirty = true;
        if self.current.observed_revision != revision {
            self.current.observed_revision = revision;
            self.current.debounce_deadline = Some(now + SNAPSHOT_DEBOUNCE);
        }
        self.ensure_current_allocation(timestamp_ms);
        let due = self
            .current
            .debounce_deadline
            .is_some_and(|deadline| now >= deadline);
        if due
            && self.current.document_id.is_some()
            && self.current.scheduled_revision != Some(revision)
            && !self.current.retirement_pending
        {
            let document_id = self
                .current
                .document_id
                .clone()
                .expect("checked recovery id");
            self.queue_snapshot(Intent::Snapshot {
                generation: self.current.generation,
                document_id,
                document: Box::new(document.clone()),
                revision,
                saved_path: self.current.saved_path.clone(),
                timestamp_ms,
            });
            self.current.scheduled_revision = Some(revision);
            self.current.debounce_deadline = None;
        }
        self.pump();
    }

    /// Call only after a clean/new/open/demo document has actually been adopted.
    /// A failed asynchronous Open must not call this method.
    pub(super) fn adopt_clean_after_success(&mut self, revision: u64, timestamp_ms: u64) {
        self.retire_and_discard_current(timestamp_ms);
        self.advance_generation(revision, None);
        self.pump();
    }

    /// An imported replacement has no native save, even before its first edit.
    pub(super) fn adopt_imported_after_success(&mut self, revision: u64, timestamp_ms: u64) {
        self.adopt_clean_after_success(revision, timestamp_ms);
        self.current.dirty = true;
        self.current.debounce_deadline = Some(Instant::now() + SNAPSHOT_DEBOUNCE);
    }

    /// Call only after the candidate document has actually been adopted by Studio.
    pub(super) fn adopt_recovered_after_success(
        &mut self,
        origin: RecoveryOrigin,
        revision: u64,
        timestamp_ms: u64,
    ) {
        self.retire_and_discard_current(timestamp_ms);
        self.advance_generation(revision, Some(origin));
        self.current.dirty = true;
        self.current.debounce_deadline = Some(Instant::now() + SNAPSHOT_DEBOUNCE);
        self.pump();
    }

    /// Same-revision explicit Save acknowledgement. Stale saves must not call this.
    pub(super) fn acknowledge_saved(&mut self, revision: u64, timestamp_ms: u64) {
        if revision != self.current.observed_revision {
            return;
        }
        self.retire_and_discard_current(timestamp_ms);
        self.current.dirty = false;
        self.current.debounce_deadline = None;
        self.current.scheduled_revision = None;
        self.pump();
    }

    /// Call only after the operator's dirty-discard choice is committed.
    pub(super) fn discard_current_after_review(&mut self, timestamp_ms: u64) {
        self.retire_and_discard_current(timestamp_ms);
        self.current.dirty = false;
        self.current.debounce_deadline = None;
        self.current.scheduled_revision = None;
        self.pump();
    }

    pub(super) fn discard_candidate(&mut self, index: usize, timestamp_ms: u64) -> bool {
        let Some(candidate) = self.candidates.get(index) else {
            return false;
        };
        let origin = RecoveryOrigin {
            session_id: candidate.snapshot.session_id.clone(),
            document_id: candidate.snapshot.document_id.clone(),
        };
        if self
            .current
            .recovered_origin
            .as_ref()
            .is_some_and(|active| active == &origin)
        {
            return false;
        }
        if self.queued.iter().any(|intent| {
            matches!(intent, Intent::DiscardCandidate { origin: queued, .. } if queued == &origin)
        }) || self.active.as_ref().is_some_and(|active| {
            matches!(&active.kind, ActiveKind::DiscardCandidate { origin: active } if active == &origin)
        }) {
            return false;
        }
        self.queued.push_back(Intent::DiscardCandidate {
            origin,
            timestamp_ms,
        });
        self.pump();
        true
    }

    pub(super) fn request_clean_shutdown(&mut self, timestamp_ms: u64) {
        if self.closing || self.ready_to_close {
            return;
        }
        if self.failed {
            self.shutdown_failure = Some(
                self.last_error
                    .clone()
                    .unwrap_or_else(|| "Recovery storage is unavailable".into()),
            );
            return;
        }
        self.closing = true;
        self.shutdown_started = Some(Instant::now());
        if let Some(active) = &self.active {
            if matches!(&active.kind, ActiveKind::Snapshot { .. }) {
                active.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.queued
            .retain(|intent| !matches!(intent, Intent::Allocate { .. } | Intent::Snapshot { .. }));
        self.queue_current_retirement(timestamp_ms);
        self.enqueue_before_clean(Intent::MarkClean { timestamp_ms });
        self.pump();
    }

    fn retry_shutdown(&mut self) -> bool {
        if self.active.is_some() {
            return false;
        }
        if self.session.is_none() {
            *self = Self::start_with_directory(
                self.root.clone(),
                unix_ms_now(),
                #[cfg(test)]
                self.test_directory.clone(),
            );
        } else {
            self.failed = false;
            self.last_error = None;
            self.current.retirement_pending = false;
        }
        self.request_clean_shutdown(unix_ms_now());
        true
    }

    fn permit_unclean_exit(&mut self) {
        if let Some(active) = &self.active {
            active.cancel.store(true, Ordering::Relaxed);
        }
        self.queued.clear();
        self.closing = false;
        self.unclean_exit_reviewed = true;
    }

    pub(super) fn poll(&mut self) -> Vec<RecoveryEvent> {
        let mut events = Vec::new();
        if let Some(message) = self.shutdown_failure.take() {
            events.push(RecoveryEvent::Failed { message });
        }
        if self.closing
            && self
                .shutdown_started
                .is_some_and(|started| started.elapsed() >= Duration::from_secs(5))
        {
            if let Some(active) = &self.active {
                active.cancel.store(true, Ordering::Relaxed);
            }
            self.failed = true;
            self.closing = false;
            self.queued.clear();
            let message =
                "Recovery shutdown timed out; existing recovery files were retained".to_owned();
            self.last_error = Some(message.clone());
            events.push(RecoveryEvent::Failed { message });
        }
        let output = self
            .active
            .as_ref()
            .and_then(|job| match job.receiver.try_recv() {
                Ok(output) => Some(output),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(WorkerOutput::Failed(
                    "Recovery worker stopped without returning a result".into(),
                )),
            });
        if let Some(output) = output {
            let active = self.active.take().expect("completed recovery worker");
            self.accept_worker_output(active.kind, output, &mut events);
        }
        self.pump();
        events
    }

    fn accept_worker_output(
        &mut self,
        active: ActiveKind,
        output: WorkerOutput,
        events: &mut Vec<RecoveryEvent>,
    ) {
        match output {
            WorkerOutput::Initialized {
                store,
                session,
                candidates,
                discovery_warning,
            } => {
                if self.failed || self.unclean_exit_reviewed {
                    return;
                }
                self.store = Some(store);
                self.session = Some(session);
                self.candidates = candidates;
                events.push(RecoveryEvent::Ready);
                if !self.candidates.is_empty() {
                    events.push(RecoveryEvent::CandidatesChanged);
                }
                if let Some(message) = discovery_warning {
                    events.push(RecoveryEvent::DiscoveryWarning { message });
                }
            }
            WorkerOutput::Allocated {
                generation,
                document_id,
            } => {
                if generation == self.current.generation && !self.closing {
                    self.current.document_id = Some(document_id);
                    self.current.allocation_pending = false;
                } else {
                    self.enqueue_before_clean(Intent::Retire {
                        generation,
                        document_id,
                        timestamp_ms: unix_ms_now(),
                    });
                }
            }
            WorkerOutput::Snapshotted {
                generation,
                snapshot,
            } => {
                if generation == self.current.generation
                    && snapshot.revision == self.current.observed_revision
                    && self.current.dirty
                {
                    events.push(RecoveryEvent::SnapshotSaved {
                        revision: snapshot.revision,
                    });
                }
            }
            WorkerOutput::Retired {
                generation,
                document_id,
            } => {
                if generation == self.current.generation
                    && self.current.document_id.as_ref() == Some(&document_id)
                {
                    self.current.document_id = None;
                    self.current.retirement_pending = false;
                    self.current.scheduled_revision = None;
                    if self.current.dirty && !self.closing {
                        self.ensure_current_allocation(unix_ms_now());
                    }
                }
                events.push(RecoveryEvent::CurrentRetired);
            }
            WorkerOutput::CandidateDiscarded { origin } => {
                self.candidates.retain(|candidate| {
                    candidate.snapshot.session_id != origin.session_id
                        || candidate.snapshot.document_id != origin.document_id
                });
                events.push(RecoveryEvent::CandidateDiscarded { origin });
                events.push(RecoveryEvent::CandidatesChanged);
            }
            WorkerOutput::Clean => {
                if self.closing {
                    self.ready_to_close = true;
                    events.push(RecoveryEvent::ReadyToClose);
                }
            }
            WorkerOutput::Cancelled => {
                if let ActiveKind::Snapshot { generation, .. } = active {
                    if generation == self.current.generation {
                        self.current.scheduled_revision = None;
                    }
                }
            }
            WorkerOutput::Failed(message) => {
                self.failed = true;
                self.closing = false;
                self.queued.clear();
                self.last_error = Some(message.clone());
                events.push(RecoveryEvent::Failed { message });
            }
        }
    }

    fn ensure_current_allocation(&mut self, timestamp_ms: u64) {
        if self.session.is_none()
            || self.current.document_id.is_some()
            || self.current.allocation_pending
            || self.current.retirement_pending
            || self.closing
        {
            return;
        }
        self.current.allocation_pending = true;
        self.queued.push_back(Intent::Allocate {
            generation: self.current.generation,
            saved_path: self.current.saved_path.clone(),
            timestamp_ms,
        });
    }

    fn queue_snapshot(&mut self, intent: Intent) {
        let Intent::Snapshot {
            generation,
            revision,
            ..
        } = &intent
        else {
            return;
        };
        self.queued
            .retain(|queued| !queued.is_snapshot_for(*generation));
        if let Some(active) = &self.active {
            if matches!(active.kind, ActiveKind::Snapshot { generation: value, revision: old } if value == *generation && old != *revision)
            {
                active.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.queued.push_back(intent);
    }

    fn queue_current_retirement(&mut self, timestamp_ms: u64) {
        let Some(document_id) = self.current.document_id.clone() else {
            return;
        };
        if self.current.retirement_pending {
            return;
        }
        self.current.retirement_pending = true;
        self.enqueue_before_clean(Intent::Retire {
            generation: self.current.generation,
            document_id,
            timestamp_ms,
        });
    }

    fn retire_and_discard_current(&mut self, timestamp_ms: u64) {
        self.queue_current_retirement(timestamp_ms);
        if let Some(origin) = self.current.recovered_origin.take() {
            self.enqueue_before_clean(Intent::DiscardCandidate {
                origin,
                timestamp_ms,
            });
        }
    }

    fn advance_generation(&mut self, revision: u64, recovered_origin: Option<RecoveryOrigin>) {
        self.current = CurrentDocument {
            generation: self
                .current
                .generation
                .checked_add(1)
                .expect("Recovery document generation exhausted"),
            document_id: None,
            allocation_pending: false,
            retirement_pending: false,
            dirty: recovered_origin.is_some(),
            observed_revision: revision,
            scheduled_revision: None,
            debounce_deadline: recovered_origin
                .as_ref()
                .map(|_| Instant::now() + SNAPSHOT_DEBOUNCE),
            saved_path: None,
            recovered_origin,
        };
    }

    fn enqueue_before_clean(&mut self, intent: Intent) {
        if let Some(index) = self.queued.iter().position(Intent::is_terminal_clean) {
            self.queued.insert(index, intent);
        } else {
            self.queued.push_back(intent);
        }
    }

    fn pump(&mut self) {
        if self.failed || self.active.is_some() || self.session.is_none() {
            return;
        }
        let Some(intent) = self.queued.pop_front() else {
            return;
        };
        let session = self.session.clone().expect("checked recovery session");
        let store = self
            .store
            .clone()
            .expect("store accompanies recovery session");
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (sender, receiver) = mpsc::channel();
        let kind = match &intent {
            Intent::Allocate { .. } => ActiveKind::Allocate,
            Intent::Snapshot {
                generation,
                revision,
                ..
            } => ActiveKind::Snapshot {
                generation: *generation,
                revision: *revision,
            },
            Intent::Retire { .. } => ActiveKind::Retire,
            Intent::DiscardCandidate { origin, .. } => ActiveKind::DiscardCandidate {
                origin: origin.clone(),
            },
            Intent::MarkClean { .. } => ActiveKind::MarkClean,
        };
        let _ = thread::spawn(move || {
            if worker_cancel.load(Ordering::Relaxed) {
                let _ = sender.send(WorkerOutput::Cancelled);
                return;
            }
            let output = match intent {
                Intent::Allocate {
                    generation,
                    saved_path,
                    timestamp_ms,
                } => session
                    .allocate_document(saved_path, timestamp_ms)
                    .map(|document_id| WorkerOutput::Allocated {
                        generation,
                        document_id,
                    }),
                Intent::Snapshot {
                    generation,
                    document_id,
                    document,
                    revision,
                    saved_path,
                    timestamp_ms,
                } => session
                    .write_snapshot(
                        &document_id,
                        &document,
                        revision,
                        saved_path,
                        timestamp_ms,
                        &worker_cancel,
                    )
                    .map(|snapshot| WorkerOutput::Snapshotted {
                        generation,
                        snapshot,
                    }),
                Intent::Retire {
                    generation,
                    document_id,
                    timestamp_ms,
                } => session
                    .retire_document_cancellable(&document_id, timestamp_ms, &worker_cancel)
                    .map(|()| WorkerOutput::Retired {
                        generation,
                        document_id,
                    }),
                Intent::DiscardCandidate {
                    origin,
                    timestamp_ms,
                } => store
                    .discard_document_cancellable(
                        &origin.session_id,
                        &origin.document_id,
                        timestamp_ms,
                        &worker_cancel,
                    )
                    .or_else(|e| match e {
                        // Another instance may already have discarded this exact
                        // candidate. The store verified its absence under lock.
                        RecoveryError::NotFound => Ok(()),
                        error => Err(error),
                    })
                    .map(|()| WorkerOutput::CandidateDiscarded { origin }),
                Intent::MarkClean { timestamp_ms } => session
                    .mark_clean_shutdown(timestamp_ms)
                    .map(|()| WorkerOutput::Clean),
            };
            let output = match output {
                Ok(output) => output,
                Err(RecoveryError::Cancelled) => WorkerOutput::Cancelled,
                Err(error) => WorkerOutput::Failed(error.to_string()),
            };
            let _ = sender.send(output);
        });
        self.active = Some(ActiveJob {
            kind,
            cancel,
            receiver,
        });
    }
}

pub(super) fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

impl super::Studio {
    pub(super) fn poll_recovery(&mut self, ctx: &eframe::egui::Context) {
        for event in self.recovery.poll() {
            match event {
                RecoveryEvent::Ready => {}
                RecoveryEvent::CandidatesChanged => ctx.request_repaint(),
                RecoveryEvent::SnapshotSaved { .. } => {}
                RecoveryEvent::CurrentRetired => {}
                RecoveryEvent::CandidateDiscarded { .. } => ctx.request_repaint(),
                RecoveryEvent::ReadyToClose => {
                    if self.close_origin.is_some() {
                        self.finish_close_request(ctx);
                    }
                }
                RecoveryEvent::DiscoveryWarning { message } => {
                    // A warning must not consume an otherwise healthy close request.
                    self.fail_notice("recovery.notice.failed", message);
                }
                RecoveryEvent::Failed { message } => {
                    if self.close_origin.is_some() {
                        self.recovery_close_error = Some(message.clone());
                    }
                    self.cancel_close_request();
                    self.fail_notice("recovery.notice.failed", message);
                }
            }
        }
    }

    /// Observe the final revision after this frame's commands. A quiet window
    /// must still wake when the last edit becomes eligible for a snapshot.
    pub(super) fn observe_recovery(&mut self, ctx: &eframe::egui::Context) {
        let now = Instant::now();
        self.recovery.observe(
            &self.doc,
            self.revision,
            self.dirty(),
            self.path.clone(),
            now,
            unix_ms_now(),
        );
        if let Some(delay) = self.recovery.next_wakeup(now) {
            ctx.request_repaint_after(delay);
        }
    }

    pub(super) fn recovery_close_modal(&mut self, ctx: &eframe::egui::Context) {
        let Some(error) = self.recovery_close_error.clone() else {
            return;
        };
        let mut action = 0;
        let response = eframe::egui::Modal::new(eframe::egui::Id::new("recovery-close-failed"))
            .frame(super::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(420.);
                ui.heading(super::localization::text(ctx, "recovery.close_title"));
                ui.label(super::localization::text(ctx, "recovery.close_prompt"));
                ui.collapsing(super::localization::text(ctx, "modifier.details"), |ui| {
                    super::form_controls::exact_detail_body(ui, "recovery-close-error", &error);
                });
                ui.separator();
                ui.allocate_ui_with_layout(
                    eframe::egui::vec2(ui.available_width(), 32.),
                    eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                    |ui| {
                        if ui
                            .button(super::localization::text(ctx, "recovery.exit_preserve"))
                            .clicked()
                        {
                            action = 3;
                        }
                        if ui
                            .add_enabled(
                                self.recovery.active.is_none(),
                                eframe::egui::Button::new(super::localization::text(
                                    ctx,
                                    "recovery.retry_close",
                                )),
                            )
                            .clicked()
                        {
                            action = 2;
                        }
                        if ui
                            .button(super::localization::text(ctx, "cancel"))
                            .clicked()
                        {
                            action = 1;
                        }
                    },
                );
            });
        if response.should_close() {
            action = 1;
        }
        match action {
            1 => self.recovery_close_error = None,
            2 => {
                if self.recovery.retry_shutdown() {
                    self.recovery_close_error = None;
                    self.close_origin = Some(crate::native_quit::QuitOrigin::Viewport);
                }
            }
            3 => {
                self.recovery_close_error = None;
                self.recovery.permit_unclean_exit();
                self.handle_close_request(ctx, crate::native_quit::QuitOrigin::Viewport);
            }
            _ => {}
        }
    }

    pub(super) fn recovery_review_modal(&mut self, ctx: &eframe::egui::Context) {
        use super::localization::{text, text_with};
        use eframe::egui;
        let groups = self.recovery.review_groups();
        if groups.is_empty() {
            return;
        }
        let name_for = |index: usize| {
            let candidate = &self.recovery.candidates()[index];
            candidate
                .snapshot
                .saved_path
                .as_ref()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .unwrap_or(&candidate.document.name)
                .to_owned()
        };
        let can_replace = !self.dirty()
            && !self.machine_busy()
            && !self.project_io.is_busy()
            && self.chat.file_pending.is_none();
        let mut recover = None;
        let mut discard = None;
        eframe::egui::Window::new(super::localization::text(ctx, "recovery.title"))
            .frame(crate::app::form_controls::review_window_frame(ctx))
            .collapsible(false)
            .resizable(true)
            .default_width(550.)
            .min_width(380.)
            .max_width((ctx.screen_rect().width() - 56.).max(380.))
            .anchor(
                eframe::egui::Align2::CENTER_CENTER,
                eframe::egui::Vec2::ZERO,
            )
            .show(ctx, |ui| {
                ui.label(super::localization::text(ctx, "recovery.intro"));
                if !can_replace {
                    ui.label(
                        eframe::egui::RichText::new(super::localization::text(
                            ctx,
                            "recovery.finish_current",
                        ))
                        .color(eframe::egui::Color32::from_rgb(166, 92, 24)),
                    );
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("recovery-copies")
                    .max_height(ctx.screen_rect().height() * 0.60)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_max_width(
                            ui.available_width() - super::form_controls::TOOLBAR_ROW_GAP,
                        );
                        let mut row = |ui: &mut egui::Ui, index: usize| {
                            let snapshot = &self.recovery.candidates()[index].snapshot;
                            let origin = snapshot
                                .saved_path
                                .as_deref()
                                .and_then(Path::parent)
                                .filter(|path| !path.as_os_str().is_empty())
                                .map(|path| path.to_string_lossy().into_owned())
                                .unwrap_or_else(|| snapshot.session_id.as_str().to_owned());
                            let [year, month, day, hour, minute] = crate::box_history::utc_fields(
                                (snapshot.captured_unix_ms / 1000) as i64,
                            );
                            let when =
                                format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC");
                            let identity =
                                (snapshot.session_id.as_str(), snapshot.document_id.as_str());
                            let result = ui.push_id(identity, |ui| {
                                let title = ui.add(
                                    egui::Label::new(egui::RichText::new(name_for(index)).strong())
                                        .wrap(),
                                );
                                let folder = ui.add(egui::Label::new(origin).wrap());
                                let info = text_with(
                                    ctx,
                                    "recovery.item",
                                    &[("name", when), ("revision", snapshot.revision.to_string())],
                                );
                                ui.horizontal(|ui| {
                                    let info = ui.small(info);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let action = |ui: &mut egui::Ui, key: &str, enabled| {
                                                ui.add_enabled(
                                                    enabled,
                                                    egui::Button::new(text(ctx, key)),
                                                )
                                                .labelled_by(title.id)
                                                .labelled_by(folder.id)
                                                .labelled_by(info.id)
                                            };
                                            let remove = action(ui, "recovery.discard", true);
                                            let restore =
                                                action(ui, "recovery.recover", can_replace);
                                            // A keyboard shortcut must not discard an invisible copy.
                                            let visible = |r: &egui::Response| {
                                                ui.clip_rect().contains_rect(r.rect)
                                            };
                                            if remove.clicked() && visible(&remove) {
                                                discard = Some(index);
                                            }
                                            if restore.clicked() && visible(&restore) {
                                                recover = Some(index);
                                            }
                                            remove.gained_focus()
                                                || restore.gained_focus()
                                                || (remove.clicked() && !visible(&remove))
                                                || (restore.clicked() && !visible(&restore))
                                        },
                                    )
                                    .inner
                                })
                                .inner
                            });
                            if result.inner {
                                ui.scroll_to_rect_animation(
                                    result.response.rect,
                                    Some(egui::Align::Center),
                                    egui::style::ScrollAnimation::none(),
                                );
                            }
                        };
                        for (n, group) in groups.iter().enumerate() {
                            if n > 0 {
                                ui.separator();
                            }
                            let first = group[0];
                            if group.len() == 1 {
                                row(ui, first);
                                continue;
                            }
                            let named = group
                                .iter()
                                .copied()
                                .find(|&i| {
                                    self.recovery.candidates()[i].snapshot.saved_path.is_some()
                                })
                                .unwrap_or(first);
                            let title = text_with(
                                ctx,
                                "recovery.identical",
                                &[
                                    ("name", name_for(named)),
                                    ("count", group.len().to_string()),
                                ],
                            );
                            let header = egui::CollapsingHeader::new(title)
                                .id_salt(&self.recovery.candidates()[first].sha256)
                                .show(ui, |ui| {
                                    for (i, &index) in group.iter().enumerate() {
                                        if i > 0 {
                                            ui.separator();
                                        }
                                        row(ui, index);
                                    }
                                })
                                .header_response;
                            if header.gained_focus() {
                                header.scroll_to_me_animation(
                                    None,
                                    egui::style::ScrollAnimation::none(),
                                );
                            }
                        }
                    });
            });
        if let Some(index) = discard {
            self.recovery.discard_candidate(index, unix_ms_now());
        } else if let Some(index) = recover {
            if let Some(recovered) = self.recovery.candidate_for_recovery(index) {
                self.adopt_recovered_project(ctx, recovered);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Geometry, Op};
    use tempfile::tempdir;

    fn document(name: &str) -> Document {
        let mut document = Document::default();
        document.name = name.into();
        document.add(
            "line",
            Geometry::Path {
                ops: vec![Op::M([0., 0.]), Op::L([1., 1.])],
            },
            [0., 0.],
            [20., 10.],
        );
        document
    }

    fn wait_until(
        controller: &mut RecoveryController,
        predicate: impl Fn(&RecoveryController) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !predicate(controller) {
            let _ = controller.poll();
            assert!(Instant::now() < deadline, "recovery worker did not settle");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for_directory_removal(root: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while root.exists() {
            assert!(Instant::now() < deadline, "recovery directory still exists");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn studio_recovery_directory_outlives_an_unadopted_session() {
        let ctx = eframe::egui::Context::default();
        let mut studio = super::super::Studio::initialize(&ctx, false, None);
        let root = studio.recovery.root.clone();
        let active = studio.recovery.active.take().unwrap();
        let output = active
            .receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(output, WorkerOutput::Initialized { .. }));
        drop(studio);
        assert!(root.is_dir());
        drop(output);
        wait_for_directory_removal(&root);
    }

    #[test]
    fn test_recovery_directory_is_removed_after_starting_a_worker() {
        let preferences = Path::new("preferences.json");
        let abandoned = RecoveryController::start_for_preferences(preferences, 1);
        let abandoned_root = abandoned.root.clone();
        let mut controller = RecoveryController::start_for_preferences(preferences, 1);
        let root = controller.root.clone();
        assert_ne!(root, abandoned_root);
        drop(abandoned);
        wait_for_directory_removal(&abandoned_root);
        assert!(root.is_dir());

        wait_until(&mut controller, |controller| controller.session.is_some());
        controller.ensure_current_allocation(2);
        controller.pump();
        wait_until(&mut controller, |controller| {
            controller.current.document_id.is_some()
        });
        controller.queue_snapshot(Intent::Snapshot {
            generation: controller.current.generation,
            document_id: controller.current.document_id.clone().unwrap(),
            document: Box::new(document("Pending recovery")),
            revision: 1,
            saved_path: None,
            timestamp_ms: 3,
        });
        controller.pump();
        assert!(matches!(
            controller.active.as_ref().unwrap().kind,
            ActiveKind::Snapshot { .. }
        ));
        drop(controller);
        wait_for_directory_removal(&root);
    }

    #[test]
    fn test_recovery_retry_keeps_the_same_directory_owner() {
        let directory = Arc::new(tempdir().unwrap());
        let fixture_root = directory.path().to_owned();
        let root = fixture_root.join("recovery");
        std::fs::write(&root, b"synthetic path conflict").unwrap();
        let mut controller =
            RecoveryController::start_with_directory(root.clone(), 1, Some(directory));
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert!(controller.failed);
        std::fs::remove_file(&root).unwrap();
        let owner = Arc::downgrade(controller.test_directory.as_ref().unwrap());
        assert!(controller.retry_shutdown());
        assert_eq!(
            owner.as_ptr(),
            Arc::as_ptr(controller.test_directory.as_ref().unwrap())
        );
        wait_until(&mut controller, RecoveryController::ready_to_close);
        assert!(root.is_dir());
        drop(controller);
        wait_for_directory_removal(&fixture_root);
    }

    #[test]
    fn one_corrupt_snapshot_does_not_hide_unrelated_recoverable_drawing() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(10).unwrap();
        let cancel = AtomicBool::new(false);
        let good = session.allocate_document(None, 11).unwrap();
        let bad = session.allocate_document(None, 12).unwrap();
        let mut document = Document::default();
        document.name = "Healthy recovery".into();
        session
            .write_snapshot(&good, &document, 1, None, 13, &cancel)
            .unwrap();
        let damaged = session
            .write_snapshot(&bad, &Document::default(), 1, None, 14, &cancel)
            .unwrap();
        std::fs::write(&damaged.snapshot_path, b"interrupted/corrupt snapshot").unwrap();
        drop(session);
        let mut controller = RecoveryController::start(root.path().to_path_buf(), 20);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert_eq!(
            controller.candidates().len(),
            1,
            "healthy recovery must remain available"
        );
        assert_eq!(controller.candidates()[0].document, document);
        assert!(damaged.snapshot_path.exists(), "retain damaged evidence");
    }

    fn start_with_draft(root: &Path) -> PathBuf {
        let store = RecoveryStore::new(root.to_owned(), RecoveryLimits::default()).unwrap();
        let stale = store.begin_session(1).unwrap();
        let id = stale.allocate_document(None, 2).unwrap();
        stale
            .write_snapshot(
                &id,
                &document("Keep this draft"),
                3,
                None,
                4,
                &AtomicBool::new(false),
            )
            .unwrap()
            .snapshot_path
    }

    fn expire_shutdown(controller: &mut RecoveryController) {
        controller.request_clean_shutdown(9);
        controller.shutdown_started = Some(Instant::now() - Duration::from_secs(6));
        let events = controller.poll();
        assert!(events
            .iter()
            .any(|e| matches!(e, RecoveryEvent::Failed { .. })));
        assert!(!events.contains(&RecoveryEvent::Ready));
        assert!(!controller.ready_to_close());
    }

    fn stops_while_locked(controller: &mut RecoveryController, lock: std::fs::File) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while controller.is_busy() && Instant::now() < deadline {
            assert!(controller.poll().is_empty());
            thread::sleep(Duration::from_millis(1));
        }
        let stopped = !controller.is_busy();
        drop(lock);
        wait_until(controller, |state| !state.is_busy());
        stopped
    }

    #[test]
    fn quality884_timeout_interrupts_the_real_initializer_without_a_late_session() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let unused = store.begin_session(1).unwrap();
        let path = root.path().join(unused.id().as_str());
        drop(unused);
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join("store.lock"))
            .unwrap();
        lock.lock().unwrap();
        let mut controller = RecoveryController::start(root.path().to_owned(), 2);
        expire_shutdown(&mut controller);
        let stopped = stops_while_locked(&mut controller, lock);
        assert!(
            stopped,
            "initializer still needed another process to release its lock"
        );
        assert!(controller.session.is_none() && controller.failed && path.exists());
        assert!(controller.retry_shutdown());
        wait_until(&mut controller, |state| !state.is_busy());
        assert!(controller.ready_to_close() && !path.exists());
    }

    #[test]
    fn quality884_timeout_rejects_an_initialized_session_already_in_transit() {
        let root = tempdir().unwrap();
        let mut controller = RecoveryController::start(root.path().to_owned(), 1);
        let active = controller.active.as_mut().unwrap();
        let ready = active
            .receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(ready, WorkerOutput::Initialized { .. }));
        let (tx, rx) = mpsc::channel();
        active.receiver = rx;
        tx.send(ready).unwrap();
        expire_shutdown(&mut controller);
        assert!(controller.failed && !controller.is_busy() && controller.session.is_none());
        assert!(controller.retry_shutdown());
        wait_until(&mut controller, |state| !state.is_busy());
        assert!(controller.ready_to_close());
    }

    #[test]
    fn quality884_shutdown_cancels_retirement_queued_behind_a_different_process() {
        let (root, mut controller) = ready_controller();
        snapshot_dirty(&mut controller, &document("Keep until retry"), 1);
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join("store.lock"))
            .unwrap();
        lock.lock().unwrap();
        controller.discard_current_after_review(8);
        assert!(matches!(
            controller.active.as_ref().map(|j| &j.kind),
            Some(ActiveKind::Retire)
        ));
        expire_shutdown(&mut controller);
        let stopped = stops_while_locked(&mut controller, lock);
        assert!(stopped, "retirement ignored cancellation of the lock wait");
        let store = controller.store.clone().unwrap();
        drop(controller);
        let drafts = store.discover(&AtomicBool::new(false)).unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].document.name, "Keep until retry");
    }

    #[test]
    fn quality884_repeated_discard_from_two_instances_keeps_new_snapshots_enabled() {
        for pruned in [false, true] {
            let root = tempdir().unwrap();
            let saved = start_with_draft(root.path());
            let mut first = RecoveryController::start(root.path().to_owned(), 5);
            wait_until(&mut first, |state| !state.is_busy());
            let mut second = RecoveryController::start(root.path().to_owned(), 6);
            wait_until(&mut second, |state| !state.is_busy());
            assert_eq!(
                first.candidates()[0].snapshot,
                second.candidates()[0].snapshot
            );
            assert!(first.discard_candidate(0, 7));
            wait_until(&mut first, |state| !state.is_busy());
            assert!(!first.failed && !saved.exists());
            if pruned {
                assert_eq!(
                    first
                        .store
                        .as_ref()
                        .unwrap()
                        .prune_unused_sessions()
                        .unwrap(),
                    1
                );
            }
            assert!(second.discard_candidate(0, 8));
            wait_until(&mut second, |state| !state.is_busy());
            assert!(!second.failed, "{:?}", second.last_error);
            assert!(second.candidates().is_empty());
            snapshot_dirty(&mut second, &document("New draft"), 9);
            assert!(!second.failed);
            drop(second);
            let fresh = first
                .store
                .as_ref()
                .unwrap()
                .discover(&AtomicBool::new(false))
                .unwrap();
            assert_eq!(fresh.len(), 1);
            assert_eq!(fresh[0].document.name, "New draft");
        }
    }

    #[test]
    fn quality884_startup_quarantines_only_a_mismatched_identity_without_hiding_valid_work() {
        let root = tempdir().unwrap();
        let draft = start_with_draft(root.path());
        let foreign = start_with_draft(root.path());
        let folder = foreign.ancestors().nth(3).unwrap();
        let file = folder.join("recovery.json");
        let mut contents: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        contents["clean_shutdown"] = serde_json::json!(true);
        contents["session_id"] = serde_json::json!("session-other");
        let bytes = serde_json::to_vec(&contents).unwrap();
        std::fs::write(&file, &bytes).unwrap();
        let original = std::fs::read(&foreign).unwrap();
        let mut controller = RecoveryController::start(root.path().to_owned(), 7);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut events = Vec::new();
        while controller.is_busy() {
            events.extend(controller.poll());
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(events.iter().any(|e| matches!(e, RecoveryEvent::DiscoveryWarning { message } if message.contains("identity"))));
        assert!(!events
            .iter()
            .any(|e| matches!(e, RecoveryEvent::Failed { .. })));
        assert!(
            controller.session.is_some() && !controller.failed,
            "{:?}",
            controller.last_error
        );
        assert_eq!(controller.candidates().len(), 1);
        assert_eq!(controller.candidates()[0].snapshot.snapshot_path, draft);
        snapshot_dirty(&mut controller, &document("New draft"), 8);
        assert!(!controller.failed && controller.current.scheduled_revision == Some(8));
        drop(controller);
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let (candidates, warnings) = store
            .discover_with_warnings(&AtomicBool::new(false))
            .unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(warnings.len(), 1);
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        assert_eq!(std::fs::read(foreign).unwrap(), original);
    }

    fn ready_controller() -> (tempfile::TempDir, RecoveryController) {
        let root = tempdir().unwrap();
        let mut controller = RecoveryController::start(root.path().to_path_buf(), 1);
        wait_until(&mut controller, |controller| controller.session.is_some());
        (root, controller)
    }

    #[test]
    fn quality884_restart_prunes_unused_sessions_without_hiding_recoverable_work() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let crashed = store.begin_session(1).unwrap();
        let id = crashed.allocate_document(None, 2).unwrap();
        let draft = document("Recoverable");
        let cancel = AtomicBool::new(false);
        let snapshot = crashed
            .write_snapshot(&id, &draft, 1, None, 3, &cancel)
            .unwrap();
        let clean = store.begin_session(4).unwrap();
        clean.mark_clean_shutdown(5).unwrap();
        let empty = store.begin_session(6).unwrap();
        let unused = [&clean, &empty].map(|session| root.path().join(session.id().as_str()));
        drop((crashed, clean, empty));

        let mut controller = RecoveryController::start(root.path().to_owned(), 7);
        wait_until(&mut controller, |state| !state.is_busy());
        assert!(!controller.failed, "{:?}", controller.last_error);
        assert!(controller.session.is_some());
        assert_eq!(controller.candidates().len(), 1);
        assert_eq!(controller.candidates()[0].document, draft);
        assert_eq!(controller.candidates()[0].snapshot, snapshot);
        assert!(unused.iter().all(|path| !path.try_exists().unwrap()));
        snapshot_dirty(&mut controller, &document("New draft"), 2);
        assert!(!controller.failed, "{:?}", controller.last_error);
        assert_eq!(controller.current.scheduled_revision, Some(2));
        assert_eq!(store.discover(&cancel).unwrap()[0].snapshot, snapshot);
    }

    #[test]
    fn first_launch_creates_missing_recovery_directory_without_failure() {
        let parent = tempdir().unwrap();
        let root = parent.path().join("new-recovery-store");
        assert!(!root.exists());
        let mut controller = RecoveryController::start(root.clone(), 1);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert!(!controller.failed);
        assert!(controller.session.is_some());
        assert!(root.is_dir());
        assert!(controller.candidates().is_empty());
    }

    #[test]
    fn windows472_failed_initialization_shutdown_must_complete_or_report_failure() {
        let parent = tempdir().unwrap();
        let root = parent.path().join("blocked-store");
        std::fs::write(&root, b"synthetic path conflict").unwrap();
        let mut controller = RecoveryController::start(root.clone(), 1);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert!(controller.failed && controller.session.is_none());

        controller.request_clean_shutdown(2);
        let mut terminal = false;
        // No worker exists after failed initialization, so repeated polling is a
        // deterministic dead-end check rather than a timing race with disk I/O.
        for _ in 0..100 {
            terminal |= controller.poll().iter().any(|event| {
                matches!(
                    event,
                    RecoveryEvent::ReadyToClose | RecoveryEvent::Failed { .. }
                )
            });
        }
        assert_eq!(std::fs::read(root).unwrap(), b"synthetic path conflict");
        assert!(
            terminal,
            "shutdown stranded: closing={}, active={}, queued={}, session={}",
            controller.closing,
            controller.active.is_some(),
            controller.queued.len(),
            controller.session.is_some()
        );
    }

    #[test]
    fn windows472_failed_recovery_must_not_leave_studio_close_pending_forever() {
        let ctx = eframe::egui::Context::default();
        let mut studio = super::super::Studio::initialize(&ctx, false, None);
        let parent = tempdir().unwrap();
        let root = parent.path().join("blocked-store");
        std::fs::write(&root, b"synthetic path conflict").unwrap();
        studio.recovery = RecoveryController::start(root, 1);
        wait_until(&mut studio.recovery, |controller| !controller.is_busy());
        assert!(studio.recovery.failed);
        let document = studio.doc.clone();
        assert!(!studio.dirty());
        studio.handle_close_request(&ctx, crate::native_quit::QuitOrigin::Viewport);
        for _ in 0..100 {
            studio.poll_recovery(&ctx);
        }
        assert_eq!(studio.doc, document);
        assert!(studio.recovery_close_error.is_some());
        assert!(
            studio.close_origin.is_none(),
            "Studio cancelled close indefinitely with no recovery worker or failure event"
        );
    }

    #[test]
    fn windows473_shutdown_timeout_reports_failure_and_late_clean_cannot_close() {
        let (_root, mut controller) = ready_controller();
        let (_sender, receiver) = mpsc::channel();
        controller.active = Some(ActiveJob {
            kind: ActiveKind::MarkClean,
            cancel: Arc::new(AtomicBool::new(false)),
            receiver,
        });
        controller.request_clean_shutdown(10);
        controller.shutdown_started = Some(Instant::now() - Duration::from_secs(6));
        assert!(controller
            .poll()
            .iter()
            .any(|event| matches!(event, RecoveryEvent::Failed { .. })));
        assert!(!controller.closing && controller.queued.is_empty());
        let mut events = Vec::new();
        controller.accept_worker_output(ActiveKind::MarkClean, WorkerOutput::Clean, &mut events);
        assert!(!controller.ready_to_close() && events.is_empty());
        assert!(
            !controller.retry_shutdown(),
            "must not overlap a blocked worker"
        );
        controller.permit_unclean_exit();
        assert!(controller.ready_to_close());
    }

    #[test]
    fn windows473_failed_initialization_can_retry_after_path_is_repaired() {
        let parent = tempdir().unwrap();
        let root = parent.path().join("blocked-store");
        std::fs::write(&root, b"synthetic path conflict").unwrap();
        let mut controller = RecoveryController::start(root.clone(), 1);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert!(controller.failed);
        std::fs::remove_file(&root).unwrap();
        assert!(controller.retry_shutdown());
        wait_until(&mut controller, RecoveryController::ready_to_close);
        assert!(root.is_dir());
    }

    fn snapshot_dirty(controller: &mut RecoveryController, document: &Document, revision: u64) {
        let start = Instant::now();
        controller.observe(document, revision, true, None, start, 10);
        wait_until(controller, |controller| {
            controller.current.document_id.is_some()
        });
        controller.observe(
            document,
            revision,
            true,
            None,
            start + SNAPSHOT_DEBOUNCE,
            11,
        );
        wait_until(controller, |controller| !controller.is_busy());
    }

    #[test]
    fn lbrn_unedited_migration_is_recoverable_then_retires_on_save() {
        let (root, mut controller) = ready_controller();
        let source = crate::lbrn_import::read(
            Arc::new(include_bytes!("../../fixtures/lbrn/compact.lbrn2").to_vec()),
            &Default::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let document = crate::lbrn_import::proposal::from_project(
            source,
            "original.lbrn2",
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        controller.adopt_imported_after_success(7, 10);
        snapshot_dirty(&mut controller, &document, 7);
        let id = controller.current.document_id.clone().unwrap();
        assert_eq!(controller.current.scheduled_revision, Some(7));
        // The ordinary snapshot reader, not a separate import recovery path.
        let directory = root
            .path()
            .join(controller.session.as_ref().unwrap().id().as_str())
            .join("documents")
            .join(id.as_str());
        let snapshot = std::fs::read_dir(directory)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "spark"))
            .unwrap();
        assert_eq!(
            crate::project_storage::load(&snapshot, &AtomicBool::new(false))
                .unwrap()
                .document,
            document
        );
        controller.acknowledge_saved(7, 20);
        wait_until(&mut controller, |c| !c.is_busy());
        assert!(controller.current.document_id.is_none());
    }

    #[test]
    fn idle_recovery_wakes_at_the_latest_edit_without_polling_forever() {
        let (_root, mut controller) = ready_controller();
        let document = document("idle");
        let start = Instant::now();
        controller.observe(&document, 1, true, None, start, 10);
        assert_eq!(
            controller.next_wakeup(start),
            Some(Duration::from_millis(20))
        );
        wait_until(&mut controller, |c| !c.is_busy());

        let later = start + Duration::from_millis(700);
        assert_eq!(
            controller.next_wakeup(later),
            Some(Duration::from_millis(300))
        );
        controller.observe(&document, 2, true, None, later, 11);
        let early = start + SNAPSHOT_DEBOUNCE;
        controller.observe(&document, 2, true, None, early, 12);
        assert_eq!(
            controller.next_wakeup(early),
            Some(Duration::from_millis(700))
        );
        let due = later + SNAPSHOT_DEBOUNCE;
        controller.observe(&document, 2, true, None, due, 13);
        assert_eq!(controller.current.scheduled_revision, Some(2));
        wait_until(&mut controller, |c| !c.is_busy());
        assert_eq!(controller.next_wakeup(due), None);
    }

    #[test]
    fn idle_recovery_cancels_the_wakeup_on_undo_or_shutdown() {
        let (_root, mut controller) = ready_controller();
        let document = document("cancel");
        let start = Instant::now();
        controller.observe(&document, 1, true, None, start, 10);
        wait_until(&mut controller, |c| !c.is_busy());
        controller.observe(&document, 2, false, None, start, 11);
        wait_until(&mut controller, |c| !c.is_busy());
        assert_eq!(controller.next_wakeup(start), None);
        controller.observe(&document, 3, true, None, start, 12);
        wait_until(&mut controller, |c| !c.is_busy());
        assert_eq!(controller.next_wakeup(start), Some(SNAPSHOT_DEBOUNCE));
        controller.request_clean_shutdown(13);
        wait_until(&mut controller, |c| !c.is_busy());
        assert_eq!(controller.next_wakeup(start), None);
    }

    #[test]
    fn dirty_revision_waits_for_debounce_and_then_publishes() {
        let (_root, mut controller) = ready_controller();
        let document = document("draft");
        let start = Instant::now();
        controller.observe(&document, 1, true, None, start, 10);
        wait_until(&mut controller, |controller| {
            controller.current.document_id.is_some()
        });
        assert_eq!(controller.current.scheduled_revision, None);
        controller.observe(
            &document,
            1,
            true,
            None,
            start + SNAPSHOT_DEBOUNCE - Duration::from_millis(1),
            11,
        );
        assert_eq!(controller.current.scheduled_revision, None);
        controller.observe(&document, 1, true, None, start + SNAPSHOT_DEBOUNCE, 12);
        assert_eq!(controller.current.scheduled_revision, Some(1));
        wait_until(&mut controller, |controller| !controller.is_busy());
    }

    #[test]
    fn explicit_save_retires_current_recovery_but_stale_revision_does_not() {
        let (_root, mut controller) = ready_controller();
        let document = document("draft");
        snapshot_dirty(&mut controller, &document, 4);
        let id = controller.current.document_id.clone().unwrap();

        controller.acknowledge_saved(3, 20);
        assert_eq!(controller.current.document_id, Some(id.clone()));
        controller.acknowledge_saved(4, 21);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert_eq!(controller.current.document_id, None);
    }

    #[test]
    fn quality868_recovery_keeps_origins_and_focused_actions_visible() {
        use eframe::egui::{
            self,
            accesskit::{Action, ActionRequest, Role},
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = crate::app::Studio::initialize(&ctx, false, None);
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let name = format!("{}.spark", "P".repeat(205));
        for n in 0..14 {
            let path = Some(root.path().join(format!("Folder-{n:02}")).join(&name));
            let id = session.allocate_document(path.clone(), 2).unwrap();
            session
                .write_snapshot(
                    &id,
                    &document(&format!("art-{n}")),
                    3,
                    path,
                    10 + n,
                    &AtomicBool::new(false),
                )
                .unwrap();
        }
        drop(session);
        app.recovery = RecoveryController::start(root.path().to_path_buf(), 50);
        wait_until(&mut app.recovery, |c| c.session.is_some());
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960., 475.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.recovery_review_modal(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        for _ in 0..3 {
            frame(vec![]);
        }
        let tree = frame(vec![]);
        let label = crate::app::localization::text(&ctx, "recovery.discard");
        let actions = tree
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == Role::Button && n.label() == Some(&label))
            .collect::<Vec<_>>();
        assert_eq!(actions.len(), 14);
        let target = actions.last().unwrap().0;
        frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target,
            data: None,
        })]);
        frame(vec![]);
        let tree = frame(vec![]);
        assert_eq!(tree.focus, target);
        let action = tree
            .nodes
            .iter()
            .find(|(id, _)| *id == target)
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(
            action.x0 >= 0. && action.y0 >= 0. && action.x1 <= 960. && action.y1 <= 475.,
            "{action:?}"
        );
        for folder in ["Folder-00", "Folder-13"] {
            assert!(tree
                .nodes
                .iter()
                .any(|(_, n)| n.value().is_some_and(|v| v.contains(folder))));
        }
        assert_eq!(app.recovery.candidates().len(), 14);
    }

    #[test]
    fn quality867_double_crash_groups_only_identical_verified_snapshots() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let original = document("recovered");
        let other = document("another");
        let mut paths = Vec::new();
        for (time, doc, path) in [
            (1, &original, Some(root.path().join("B.spark"))),
            (4, &original, None),
            (7, &other, None),
        ] {
            let session = store.begin_session(time).unwrap();
            let id = session.allocate_document(path.clone(), time + 1).unwrap();
            paths.push(
                session
                    .write_snapshot(&id, doc, time, path, time + 2, &AtomicBool::new(false))
                    .unwrap()
                    .snapshot_path,
            );
        }
        let mut controller = RecoveryController::start(root.path().to_path_buf(), 10);
        wait_until(&mut controller, |c| c.session.is_some());
        assert_eq!(controller.review_groups(), vec![vec![0], vec![1, 2]]);
        let origin = controller.candidate_for_recovery(1).unwrap().origin;
        controller.adopt_recovered_after_success(origin, 9, 20);
        assert_eq!(controller.review_groups(), vec![vec![0]]);
        assert!(paths.iter().all(|p| p.exists()));
    }

    #[test]
    fn recovered_origin_is_retained_until_explicit_save() {
        let root = tempdir().unwrap();
        let crashed_store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let crashed_session = crashed_store.begin_session(1).unwrap();
        let crashed_id = crashed_session.allocate_document(None, 2).unwrap();
        crashed_session
            .write_snapshot(
                &crashed_id,
                &document("recovered"),
                8,
                None,
                3,
                &AtomicBool::new(false),
            )
            .unwrap();
        drop(crashed_session);
        let mut controller = RecoveryController::start(root.path().to_path_buf(), 10);
        wait_until(&mut controller, |controller| controller.session.is_some());
        assert_eq!(controller.candidates.len(), 1);
        assert!(controller.awaits_review(0));
        let recovered = controller.candidate_for_recovery(0).unwrap();
        let origin = recovered.origin.clone();

        controller.adopt_recovered_after_success(origin.clone(), 9, 20);
        assert_eq!(controller.current.recovered_origin, Some(origin));
        assert_eq!(controller.candidates.len(), 1);
        // 739: the recovered candidate is kept on disk but no longer asked about.
        assert!(!controller.awaits_review(0));
        assert!(!controller.discard_candidate(0, 21));
        controller.acknowledge_saved(9, 30);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert!(controller.current.recovered_origin.is_none());
        assert!(controller.candidates.is_empty());
    }

    #[test]
    fn successful_adoption_advances_generation_after_old_retirement_is_queued() {
        let (_root, mut controller) = ready_controller();
        snapshot_dirty(&mut controller, &document("old"), 2);
        let old_generation = controller.current.generation;
        controller.adopt_clean_after_success(3, 20);
        assert_eq!(controller.current.generation, old_generation + 1);
        wait_until(&mut controller, |controller| !controller.is_busy());
        assert!(controller.current.document_id.is_none());
    }

    #[test]
    fn clean_shutdown_waits_for_retirement_and_emits_ready_to_close() {
        let (_root, mut controller) = ready_controller();
        snapshot_dirty(&mut controller, &document("dirty"), 2);
        controller.discard_current_after_review(20);
        controller.request_clean_shutdown(21);
        let mut ready = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready {
            ready = controller
                .poll()
                .into_iter()
                .any(|event| event == RecoveryEvent::ReadyToClose);
            assert!(Instant::now() < deadline, "clean shutdown did not settle");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(controller.ready_to_close);
    }
}
