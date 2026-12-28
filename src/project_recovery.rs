//! Local crash-recovery storage built from verified native project containers.
//!
//! This module deliberately does not schedule background work or adopt recovered
//! documents. The application owns revision coalescing and explicit Recover/Discard UI.

use crate::{document::Document, project_storage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, TryLockError},
    io::{BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

const RECOVERY_SCHEMA: u32 = 1;
const MANIFEST_NAME: &str = "recovery.json";
const LEASE_NAME: &str = "session.lock";
const STORE_LOCK_NAME: &str = "store.lock";
const DOCUMENTS_DIRECTORY: &str = "documents";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const HASH_CHUNK_BYTES: usize = 64 * 1024;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
thread_local! {
    static FAIL_MANIFEST_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryLimits {
    pub max_sessions: usize,
    pub max_documents_per_session: usize,
    pub max_snapshot_bytes: u64,
    pub max_selected_bytes: u64,
}

impl Default for RecoveryLimits {
    fn default() -> Self {
        Self {
            max_sessions: 32,
            max_documents_per_session: 64,
            max_snapshot_bytes: 384 * 1024 * 1024,
            max_selected_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

impl RecoveryLimits {
    fn validate(self) -> Result<Self, RecoveryError> {
        if self.max_sessions == 0
            || self.max_documents_per_session == 0
            || self.max_snapshot_bytes == 0
            || self.max_selected_bytes < self.max_snapshot_bytes
        {
            return Err(RecoveryError::InvalidLimits);
        }
        Ok(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecoverySessionId(String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecoveryDocumentId(String);

impl RecoverySessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl RecoveryDocumentId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug)]
pub struct RecoveryStore {
    root: PathBuf,
    limits: RecoveryLimits,
    #[cfg(test)]
    test_directory: Option<Arc<tempfile::TempDir>>,
}

#[derive(Clone)]
pub struct RecoverySession {
    // Close the file before the store can release the last temporary-directory owner.
    _lease: Arc<File>,
    store: RecoveryStore,
    id: RecoverySessionId,
    operation: Arc<Mutex<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoverySnapshot {
    pub session_id: RecoverySessionId,
    pub document_id: RecoveryDocumentId,
    pub revision: u64,
    pub captured_unix_ms: u64,
    pub saved_path: Option<PathBuf>,
    pub snapshot_path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct RecoveryCandidate {
    pub(crate) sha256: String,
    pub snapshot: RecoverySnapshot,
    pub document: Document,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    Cancelled,
    InvalidLimits,
    InvalidIdentity,
    InvalidManifest(String),
    CorruptSnapshot(String),
    CapacityExceeded(String),
    NotFound,
    Io(String),
    Project(String),
}

impl std::fmt::Display for RecoveryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(formatter, "Recovery operation cancelled"),
            Self::InvalidLimits => write!(formatter, "Recovery limits are invalid"),
            Self::InvalidIdentity => write!(formatter, "Recovery identity is invalid"),
            Self::InvalidManifest(message) => {
                write!(formatter, "Invalid recovery manifest: {message}")
            }
            Self::CorruptSnapshot(message) => {
                write!(formatter, "Corrupt recovery snapshot: {message}")
            }
            Self::CapacityExceeded(message) => {
                write!(formatter, "Recovery capacity exceeded: {message}")
            }
            Self::NotFound => write!(formatter, "Recovery entry was not found"),
            Self::Io(message) => write!(formatter, "Recovery storage error: {message}"),
            Self::Project(message) => write!(formatter, "Recovery project error: {message}"),
        }
    }
}

impl std::error::Error for RecoveryError {}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryManifest {
    schema: u32,
    session_id: RecoverySessionId,
    clean_shutdown: bool,
    created_unix_ms: u64,
    updated_unix_ms: u64,
    documents: Vec<RecoveryDocumentRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryDocumentRecord {
    document_id: RecoveryDocumentId,
    saved_path: Option<PathBuf>,
    snapshot: Option<RecoverySnapshotRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoverySnapshotRecord {
    revision: u64,
    captured_unix_ms: u64,
    relative_path: PathBuf,
    bytes: u64,
    sha256: String,
}

impl RecoveryStore {
    pub fn new(root: PathBuf, limits: RecoveryLimits) -> Result<Self, RecoveryError> {
        let limits = limits.validate()?;
        Ok(Self {
            root,
            limits,
            #[cfg(test)]
            test_directory: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_directory(mut self, directory: Option<Arc<tempfile::TempDir>>) -> Self {
        self.test_directory = directory;
        self
    }

    pub fn begin_session(&self, created_unix_ms: u64) -> Result<RecoverySession, RecoveryError> {
        self.begin_session_cancellable(created_unix_ms, &AtomicBool::new(false))
    }

    pub(crate) fn begin_session_cancellable(
        &self,
        created_unix_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<RecoverySession, RecoveryError> {
        checkpoint(cancel)?;
        fs::create_dir_all(&self.root).map_err(io_error)?;
        let _store_lock = lock_store(&self.root, cancel)?;
        if self.session_directories()?.len() >= self.limits.max_sessions {
            return Err(RecoveryError::CapacityExceeded(
                "discard or prune an older recovery session".into(),
            ));
        }
        for _ in 0..64 {
            checkpoint(cancel)?;
            let id = RecoverySessionId(unique_id("session"));
            let directory = self.session_directory(&id)?;
            match fs::create_dir(&directory) {
                Ok(()) => {
                    fs::create_dir(directory.join(DOCUMENTS_DIRECTORY)).map_err(io_error)?;
                    let lease = match open_and_lock_lease(&directory) {
                        Ok(lease) => lease,
                        Err(error) => {
                            let _ = fs::remove_dir_all(&directory);
                            return Err(error);
                        }
                    };
                    let manifest = RecoveryManifest {
                        schema: RECOVERY_SCHEMA,
                        session_id: id.clone(),
                        clean_shutdown: false,
                        created_unix_ms,
                        updated_unix_ms: created_unix_ms,
                        documents: Vec::new(),
                    };
                    if let Err(error) = write_manifest(&directory, &manifest) {
                        drop(lease);
                        let _ = fs::remove_dir_all(&directory);
                        return Err(error);
                    }
                    return Ok(RecoverySession {
                        _lease: Arc::new(lease),
                        store: self.clone(),
                        id,
                        operation: Arc::new(Mutex::new(())),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error(error)),
            }
        }
        Err(RecoveryError::Io(
            "Could not allocate a unique recovery session".into(),
        ))
    }

    pub fn discover(&self, cancel: &AtomicBool) -> Result<Vec<RecoveryCandidate>, RecoveryError> {
        let (candidates, _) = self.scan_snapshots(cancel, false)?;
        Ok(candidates)
    }

    /// Keep verified unrelated work available while reporting damaged snapshots.
    pub(crate) fn discover_with_warnings(
        &self,
        cancel: &AtomicBool,
    ) -> Result<(Vec<RecoveryCandidate>, Vec<String>), RecoveryError> {
        self.scan_snapshots(cancel, true)
    }

    fn scan_snapshots(
        &self,
        cancel: &AtomicBool,
        isolate_snapshot_errors: bool,
    ) -> Result<(Vec<RecoveryCandidate>, Vec<String>), RecoveryError> {
        checkpoint(cancel)?;
        let mut warnings = Vec::new();
        if !self.root.try_exists().map_err(io_error)? {
            return Ok((Vec::new(), warnings));
        }
        let directories = {
            let _guard = lock_store(&self.root, cancel)?;
            self.session_directories()?
        };
        if directories.len() > self.limits.max_sessions {
            return Err(RecoveryError::CapacityExceeded(
                "too many recovery session directories".into(),
            ));
        }
        let mut candidates = Vec::new();
        let mut loaded_bytes = 0u64;
        for directory in directories {
            checkpoint(cancel)?;
            // Serialize acquisition with deletion, not the expensive snapshot
            // reads. A pruner may already have removed this listed session.
            let _lease = {
                let _guard = lock_store(&self.root, cancel)?;
                match fs::symlink_metadata(&directory) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(io_error(e)),
                    Ok(m) if !m.file_type().is_dir() => {
                        return Err(RecoveryError::InvalidManifest(
                            "recovery session is no longer a directory".into(),
                        ));
                    }
                    Ok(_) => {}
                }
                let Some(lease) = try_lock_stale_session(&directory)? else {
                    continue;
                };
                lease
            };
            let manifest = read_manifest(&directory)?;
            if !validate_session_owner(
                &manifest,
                &directory,
                self.limits,
                isolate_snapshot_errors.then_some(&mut warnings),
            )? {
                // Skipping a foreign session must not create free quota.
                loaded_bytes =
                    charge_session_bytes(loaded_bytes, selected_bytes(&manifest)?, self.limits)?;
                continue;
            }
            if manifest.clean_shutdown {
                continue;
            }
            for record in manifest.documents {
                checkpoint(cancel)?;
                let Some(snapshot) = record.snapshot else {
                    continue;
                };
                loaded_bytes = charge_session_bytes(loaded_bytes, snapshot.bytes, self.limits)?;
                let path = safe_relative_join(&directory, &snapshot.relative_path)?;
                let loaded =
                    match verify_snapshot(&path, &snapshot, cancel, self.limits).and_then(|()| {
                        project_storage::load(&path, cancel).map_err(RecoveryError::Project)
                    }) {
                        Ok(loaded) => loaded,
                        Err(error) => {
                            checkpoint(cancel)?;
                            if !isolate_snapshot_errors {
                                return Err(error);
                            }
                            warnings.push(format!(
                                "Recovery snapshot {}: {error}",
                                record.document_id.as_str()
                            ));
                            continue;
                        }
                    };
                candidates.push(RecoveryCandidate {
                    sha256: snapshot.sha256,
                    snapshot: RecoverySnapshot {
                        session_id: manifest.session_id.clone(),
                        document_id: record.document_id,
                        revision: snapshot.revision,
                        captured_unix_ms: snapshot.captured_unix_ms,
                        saved_path: record.saved_path,
                        snapshot_path: path,
                        bytes: snapshot.bytes,
                    },
                    document: loaded.document,
                });
            }
        }
        candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.snapshot.captured_unix_ms));
        Ok((candidates, warnings))
    }

    pub fn discard_session(&self, id: &RecoverySessionId) -> Result<(), RecoveryError> {
        let _store_lock = open_and_lock_store(&self.root)?;
        let directory = self.session_directory(id)?;
        if !directory.is_dir() {
            return Err(RecoveryError::NotFound);
        }
        let Some(lease) = try_lock_stale_session(&directory)? else {
            return Err(RecoveryError::Io(
                "Cannot discard a recovery session owned by a live process".into(),
            ));
        };
        // The store lock still excludes readers while Windows closes session.lock.
        drop(lease);
        fs::remove_dir_all(directory).map_err(io_error)
    }

    pub fn discard_document(
        &self,
        session_id: &RecoverySessionId,
        document_id: &RecoveryDocumentId,
        updated_unix_ms: u64,
    ) -> Result<(), RecoveryError> {
        self.discard_document_cancellable(
            session_id,
            document_id,
            updated_unix_ms,
            &AtomicBool::new(false),
        )
    }

    pub(crate) fn discard_document_cancellable(
        &self,
        session_id: &RecoverySessionId,
        document_id: &RecoveryDocumentId,
        updated_unix_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<(), RecoveryError> {
        let _store_lock = lock_store(&self.root, cancel)?;
        let directory = self.session_directory(session_id)?;
        match fs::symlink_metadata(&directory) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(RecoveryError::NotFound)
            }
            Err(e) => return Err(io_error(e)),
            Ok(m) if !m.is_dir() => {
                return Err(RecoveryError::InvalidManifest(
                    "expected a session directory".into(),
                ))
            }
            Ok(_) => {}
        }
        let Some(_lease) = try_lock_stale_session(&directory)? else {
            return Err(RecoveryError::Io(
                "Cannot discard recovery work owned by a live process".into(),
            ));
        };
        let mut manifest = read_manifest(&directory)?;
        validate_manifest(&manifest, &directory, self.limits)?;
        let index = manifest
            .documents
            .iter()
            .position(|record| &record.document_id == document_id)
            .ok_or(RecoveryError::NotFound)?;
        checkpoint(cancel)?;
        let removed = manifest.documents.remove(index);
        manifest.updated_unix_ms = updated_unix_ms;
        write_manifest(&directory, &manifest)?;
        let document_directory = document_directory(&directory, &removed.document_id)?;
        if document_directory.is_dir() {
            fs::remove_dir_all(document_directory).map_err(io_error)?;
        }
        Ok(())
    }

    /// Delete abandoned sessions that hold nothing to recover: clean ones, and
    /// ones without any listed document or file. Everything else, including a
    /// session owned by a live process, requires an explicit discard.
    pub fn prune_unused_sessions(&self) -> Result<usize, RecoveryError> {
        self.prune_cancellable(&AtomicBool::new(false), None)
    }

    pub(crate) fn prune_cancellable(
        &self,
        cancel: &AtomicBool,
        mut warnings: Option<&mut Vec<String>>,
    ) -> Result<usize, RecoveryError> {
        checkpoint(cancel)?;
        fs::create_dir_all(&self.root).map_err(io_error)?;
        // Also held by `begin_session` until its manifest is published.
        let _store_lock = lock_store(&self.root, cancel)?;
        let mut removed = 0;
        for directory in self.session_directories()? {
            checkpoint(cancel)?;
            let Some(lease) = try_lock_stale_session(&directory)? else {
                continue;
            };
            let manifest = read_manifest(&directory)?;
            if !validate_session_owner(&manifest, &directory, self.limits, warnings.as_deref_mut())?
            {
                continue;
            }
            if manifest.clean_shutdown || holds_nothing(&manifest, &directory) {
                checkpoint(cancel)?;
                drop(lease);
                fs::remove_dir_all(directory).map_err(io_error)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn session_directories(&self) -> Result<Vec<PathBuf>, RecoveryError> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut directories = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let file_type = entry.file_type().map_err(io_error)?;
            if file_type.is_symlink() {
                return Err(RecoveryError::InvalidManifest(
                    "recovery root contains a symbolic link".into(),
                ));
            }
            if file_type.is_dir() {
                directories.push(entry.path());
                if directories.len() > self.limits.max_sessions {
                    break;
                }
            }
        }
        Ok(directories)
    }

    fn session_directory(&self, id: &RecoverySessionId) -> Result<PathBuf, RecoveryError> {
        validate_id(id.as_str())?;
        Ok(self.root.join(id.as_str()))
    }

    fn selected_bytes_on_disk(&self) -> Result<u64, RecoveryError> {
        self.session_directories()?
            .into_iter()
            .try_fold(0u64, |sum, directory| {
                let manifest = read_manifest(&directory)?;
                sum.checked_add(selected_bytes(&manifest)?)
                    .ok_or_else(|| RecoveryError::CapacityExceeded("snapshot size overflow".into()))
            })
    }
}

impl RecoverySession {
    pub fn id(&self) -> &RecoverySessionId {
        &self.id
    }

    pub fn allocate_document(
        &self,
        saved_path: Option<PathBuf>,
        updated_unix_ms: u64,
    ) -> Result<RecoveryDocumentId, RecoveryError> {
        let _guard = self.lock()?;
        let directory = self.store.session_directory(&self.id)?;
        let mut manifest = read_manifest(&directory)?;
        if manifest.clean_shutdown {
            return Err(RecoveryError::InvalidManifest(
                "clean recovery session cannot accept documents".into(),
            ));
        }
        if manifest.documents.len() >= self.store.limits.max_documents_per_session {
            return Err(RecoveryError::CapacityExceeded(
                "too many documents in the recovery session".into(),
            ));
        }
        for _ in 0..64 {
            let id = RecoveryDocumentId(unique_id("document"));
            let document_directory = document_directory(&directory, &id)?;
            match fs::create_dir(&document_directory) {
                Ok(()) => {
                    manifest.documents.push(RecoveryDocumentRecord {
                        document_id: id.clone(),
                        saved_path,
                        snapshot: None,
                    });
                    manifest.updated_unix_ms = updated_unix_ms;
                    if let Err(error) = write_manifest(&directory, &manifest) {
                        let _ = fs::remove_dir(document_directory);
                        return Err(error);
                    }
                    return Ok(id);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error(error)),
            }
        }
        Err(RecoveryError::Io(
            "Could not allocate a unique recovery document".into(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn write_snapshot(
        &self,
        document_id: &RecoveryDocumentId,
        document: &Document,
        revision: u64,
        saved_path: Option<PathBuf>,
        captured_unix_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<RecoverySnapshot, RecoveryError> {
        checkpoint(cancel)?;
        let _guard = self.lock()?;
        let _store_lock = lock_store(&self.store.root, cancel)?;
        let directory = self.store.session_directory(&self.id)?;
        let mut manifest = read_manifest(&directory)?;
        validate_manifest(&manifest, &directory, self.store.limits)?;
        if manifest.clean_shutdown {
            return Err(RecoveryError::InvalidManifest(
                "clean recovery session cannot accept snapshots".into(),
            ));
        }
        let index = manifest
            .documents
            .iter()
            .position(|record| &record.document_id == document_id)
            .ok_or(RecoveryError::NotFound)?;
        let document_directory = document_directory(&directory, document_id)?;
        let filename = format!("revision-{revision}-{}.spark", unique_id("snapshot"));
        let snapshot_path = document_directory.join(filename);
        let previous = manifest.documents[index].snapshot.clone();
        project_storage::save(document, &snapshot_path, None, cancel)
            .map_err(RecoveryError::Project)?;
        checkpoint(cancel).inspect_err(|_| {
            let _ = fs::remove_file(&snapshot_path);
        })?;
        let bytes = fs::metadata(&snapshot_path)
            .map_err(io_error)
            .inspect_err(|_| {
                let _ = fs::remove_file(&snapshot_path);
            })?
            .len();
        if bytes > self.store.limits.max_snapshot_bytes {
            let _ = fs::remove_file(&snapshot_path);
            return Err(RecoveryError::CapacityExceeded(
                "recovery snapshot exceeds its size limit".into(),
            ));
        }
        let sha256 = hash_file(&snapshot_path, cancel, self.store.limits.max_snapshot_bytes)
            .inspect_err(|_| {
                let _ = fs::remove_file(&snapshot_path);
            })?;
        let current_selected = self.store.selected_bytes_on_disk().inspect_err(|_| {
            let _ = fs::remove_file(&snapshot_path);
        })?;
        let previous_bytes = previous.as_ref().map_or(0, |snapshot| snapshot.bytes);
        let selected_after = current_selected
            .checked_sub(previous_bytes)
            .and_then(|value| value.checked_add(bytes))
            .ok_or_else(|| RecoveryError::CapacityExceeded("snapshot size overflow".into()))
            .inspect_err(|_| {
                let _ = fs::remove_file(&snapshot_path);
            })?;
        if selected_after > self.store.limits.max_selected_bytes {
            let _ = fs::remove_file(&snapshot_path);
            return Err(RecoveryError::CapacityExceeded(
                "unclean recovery sessions exceed the configured storage budget".into(),
            ));
        }
        let relative_path = snapshot_path
            .strip_prefix(&directory)
            .map_err(|_| RecoveryError::InvalidIdentity)
            .inspect_err(|_| {
                let _ = fs::remove_file(&snapshot_path);
            })?
            .to_path_buf();
        manifest.documents[index].saved_path = saved_path.clone();
        manifest.documents[index].snapshot = Some(RecoverySnapshotRecord {
            revision,
            captured_unix_ms,
            relative_path,
            bytes,
            sha256,
        });
        manifest.updated_unix_ms = captured_unix_ms;
        if let Err(error) = write_manifest(&directory, &manifest) {
            let _ = fs::remove_file(&snapshot_path);
            return Err(error);
        }
        if let Some(previous) = previous {
            let old = safe_relative_join(&directory, &previous.relative_path)?;
            if old != snapshot_path {
                let _ = fs::remove_file(old);
            }
        }
        Ok(RecoverySnapshot {
            session_id: self.id.clone(),
            document_id: document_id.clone(),
            revision,
            captured_unix_ms,
            saved_path,
            snapshot_path,
            bytes,
        })
    }

    pub fn mark_clean_shutdown(&self, updated_unix_ms: u64) -> Result<(), RecoveryError> {
        let _guard = self.lock()?;
        let directory = self.store.session_directory(&self.id)?;
        let mut manifest = read_manifest(&directory)?;
        manifest.clean_shutdown = true;
        manifest.updated_unix_ms = updated_unix_ms;
        write_manifest(&directory, &manifest)
    }

    /// Retire recovery data for this live document after an explicit Save or
    /// reviewed dirty-document discard. Future edits must allocate a new
    /// recovery document identity before scheduling another snapshot.
    pub fn retire_document(
        &self,
        document_id: &RecoveryDocumentId,
        updated_unix_ms: u64,
    ) -> Result<(), RecoveryError> {
        self.retire_document_cancellable(document_id, updated_unix_ms, &AtomicBool::new(false))
    }

    pub(crate) fn retire_document_cancellable(
        &self,
        document_id: &RecoveryDocumentId,
        updated_unix_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<(), RecoveryError> {
        checkpoint(cancel)?;
        let _guard = self.lock()?;
        let _store_lock = lock_store(&self.store.root, cancel)?;
        let directory = self.store.session_directory(&self.id)?;
        let mut manifest = read_manifest(&directory)?;
        validate_manifest(&manifest, &directory, self.store.limits)?;
        if manifest.clean_shutdown {
            return Err(RecoveryError::InvalidManifest(
                "clean recovery session cannot retire documents".into(),
            ));
        }
        let index = manifest
            .documents
            .iter()
            .position(|record| &record.document_id == document_id)
            .ok_or(RecoveryError::NotFound)?;
        checkpoint(cancel)?;
        let removed = manifest.documents.remove(index);
        manifest.updated_unix_ms = updated_unix_ms;
        write_manifest(&directory, &manifest)?;
        let document_directory = document_directory(&directory, &removed.document_id)?;
        if document_directory.is_dir() {
            fs::remove_dir_all(document_directory).map_err(io_error)?;
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>, RecoveryError> {
        self.operation
            .lock()
            .map_err(|_| RecoveryError::Io("Recovery session lock was poisoned".into()))
    }
}

fn read_manifest(directory: &Path) -> Result<RecoveryManifest, RecoveryError> {
    let path = directory.join(MANIFEST_NAME);
    let metadata = fs::symlink_metadata(&path).map_err(io_error)?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return Err(RecoveryError::InvalidManifest(
            "manifest is missing or exceeds its size limit".into(),
        ));
    }
    let file = File::open(path).map_err(io_error)?;
    serde_json::from_reader(BufReader::new(file))
        .map_err(|error| RecoveryError::InvalidManifest(error.to_string()))
}

fn open_and_lock_lease(directory: &Path) -> Result<File, RecoveryError> {
    let lease = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(LEASE_NAME))
        .map_err(io_error)?;
    lease.lock().map_err(io_error)?;
    Ok(lease)
}

/// Serialize quota-changing operations across all SparkLine processes that use
/// the same recovery root. The lock is advisory but every writer in this module
/// participates, matching the session-liveness lease contract.
fn open_and_lock_store(root: &Path) -> Result<File, RecoveryError> {
    let lock = open_store_lock(root)?;
    lock.lock().map_err(io_error)?;
    Ok(lock)
}

fn lock_store(root: &Path, cancel: &AtomicBool) -> Result<File, RecoveryError> {
    let lock = open_store_lock(root)?;
    loop {
        checkpoint(cancel)?;
        match lock.try_lock() {
            Ok(()) => {
                checkpoint(cancel)?;
                return Ok(lock);
            }
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Err(TryLockError::Error(error)) => return Err(io_error(error)),
        }
    }
}

fn open_store_lock(root: &Path) -> Result<File, RecoveryError> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(STORE_LOCK_NAME))
        .map_err(io_error)
}

/// Return a held lease for a stale session, or `None` for a live owner.
fn try_lock_stale_session(directory: &Path) -> Result<Option<File>, RecoveryError> {
    let lease_path = directory.join(LEASE_NAME);
    let metadata = fs::symlink_metadata(&lease_path).map_err(io_error)?;
    if !metadata.file_type().is_file() {
        return Err(RecoveryError::InvalidManifest(
            "session lease is missing or is not a regular file".into(),
        ));
    }
    let lease = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lease_path)
        .map_err(io_error)?;
    match lease.try_lock() {
        Ok(()) => Ok(Some(lease)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(io_error(error)),
    }
}

fn write_manifest(directory: &Path, manifest: &RecoveryManifest) -> Result<(), RecoveryError> {
    let bytes = serde_json::to_vec(manifest)
        .map_err(|error| RecoveryError::InvalidManifest(error.to_string()))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(RecoveryError::InvalidManifest(
            "manifest exceeds its size limit".into(),
        ));
    }
    let target = directory.join(MANIFEST_NAME);
    let temporary = project_storage::unique_sibling_temporary_path(&target, "recovery")
        .map_err(RecoveryError::Io)?;
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(io_error)?;
        file.write_all(&bytes).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        drop(file);
        #[cfg(test)]
        if FAIL_MANIFEST_PUBLISH.with(|fault| fault.replace(false)) {
            return Err(RecoveryError::Io(
                "Injected recovery manifest publication failure".into(),
            ));
        }
        project_storage::replace_file_atomically(&temporary, &target).map_err(RecoveryError::Io)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

/// Whether an unclean session is provably empty. Doubt keeps it.
fn holds_nothing(manifest: &RecoveryManifest, directory: &Path) -> bool {
    manifest.documents.is_empty()
        && match fs::read_dir(directory.join(DOCUMENTS_DIRECTORY)) {
            Ok(mut entries) => entries.next().is_none(),
            Err(_) => false,
        }
}

fn validate_manifest(
    manifest: &RecoveryManifest,
    directory: &Path,
    limits: RecoveryLimits,
) -> Result<(), RecoveryError> {
    validate_session_owner(manifest, directory, limits, None).map(|_| ())
}

/// Only startup can retain a readable, well-formed but unrelated session with a
/// warning. Never adopt or prune its work, even if it declares a clean exit.
fn validate_session_owner(
    manifest: &RecoveryManifest,
    directory: &Path,
    limits: RecoveryLimits,
    warnings: Option<&mut Vec<String>>,
) -> Result<bool, RecoveryError> {
    if manifest.schema != RECOVERY_SCHEMA {
        return Err(RecoveryError::InvalidManifest(
            "unsupported recovery schema".into(),
        ));
    }
    validate_id(manifest.session_id.as_str())?;
    if manifest.documents.len() > limits.max_documents_per_session {
        return Err(RecoveryError::CapacityExceeded(
            "too many documents in recovery manifest".into(),
        ));
    }
    let mut ids = HashSet::new();
    for record in &manifest.documents {
        validate_id(record.document_id.as_str())?;
        if !ids.insert(record.document_id.as_str()) {
            return Err(RecoveryError::InvalidManifest(
                "duplicate recovery document identity".into(),
            ));
        }
        if let Some(snapshot) = &record.snapshot {
            if snapshot.bytes > limits.max_snapshot_bytes {
                return Err(RecoveryError::CapacityExceeded(
                    "recovery snapshot exceeds its size limit".into(),
                ));
            }
            let _ = safe_relative_join(directory, &snapshot.relative_path)?;
        }
    }
    if directory.file_name().and_then(|name| name.to_str()) == Some(manifest.session_id.as_str()) {
        return Ok(true);
    }
    let error =
        RecoveryError::InvalidManifest("session identity does not own its directory".into());
    let Some(warnings) = warnings else {
        return Err(error);
    };
    let message = error.to_string();
    if !warnings.contains(&message) {
        warnings.push(message);
    }
    Ok(false)
}

fn charge_session_bytes(
    total: u64,
    added: u64,
    limits: RecoveryLimits,
) -> Result<u64, RecoveryError> {
    total
        .checked_add(added)
        .filter(|n| *n <= limits.max_selected_bytes)
        .ok_or_else(|| {
            RecoveryError::CapacityExceeded(
                "unclean recovery sessions exceed the configured storage budget".into(),
            )
        })
}

fn verify_snapshot(
    path: &Path,
    record: &RecoverySnapshotRecord,
    cancel: &AtomicBool,
    limits: RecoveryLimits,
) -> Result<(), RecoveryError> {
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    if !metadata.file_type().is_file() || metadata.len() != record.bytes {
        return Err(RecoveryError::CorruptSnapshot(
            "snapshot size or file type does not match its manifest".into(),
        ));
    }
    let digest = hash_file(path, cancel, limits.max_snapshot_bytes)?;
    if digest != record.sha256 {
        return Err(RecoveryError::CorruptSnapshot(
            "snapshot digest does not match its manifest".into(),
        ));
    }
    Ok(())
}

fn hash_file(path: &Path, cancel: &AtomicBool, limit: u64) -> Result<String, RecoveryError> {
    let mut file = File::open(path).map_err(io_error)?;
    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut buffer = [0u8; HASH_CHUNK_BYTES];
    loop {
        checkpoint(cancel)?;
        let count = file.read(&mut buffer).map_err(io_error)?;
        if count == 0 {
            break;
        }
        bytes = bytes
            .checked_add(count as u64)
            .ok_or_else(|| RecoveryError::CapacityExceeded("snapshot size overflow".into()))?;
        if bytes > limit {
            return Err(RecoveryError::CapacityExceeded(
                "recovery snapshot exceeds its size limit".into(),
            ));
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn selected_bytes(manifest: &RecoveryManifest) -> Result<u64, RecoveryError> {
    manifest.documents.iter().try_fold(0u64, |sum, record| {
        sum.checked_add(
            record
                .snapshot
                .as_ref()
                .map_or(0, |snapshot| snapshot.bytes),
        )
        .ok_or_else(|| RecoveryError::CapacityExceeded("snapshot size overflow".into()))
    })
}

fn document_directory(
    session_directory: &Path,
    id: &RecoveryDocumentId,
) -> Result<PathBuf, RecoveryError> {
    validate_id(id.as_str())?;
    Ok(session_directory
        .join(DOCUMENTS_DIRECTORY)
        .join(id.as_str()))
}

fn safe_relative_join(root: &Path, relative: &Path) -> Result<PathBuf, RecoveryError> {
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(RecoveryError::InvalidManifest(
            "snapshot path escapes its recovery session".into(),
        ));
    }
    let mut joined = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return Err(RecoveryError::InvalidManifest(
                "snapshot path escapes its recovery session".into(),
            ));
        };
        joined.push(component);
        if joined.exists() {
            let metadata = fs::symlink_metadata(&joined).map_err(io_error)?;
            if metadata.file_type().is_symlink() {
                return Err(RecoveryError::InvalidManifest(
                    "snapshot path contains a symbolic link".into(),
                ));
            }
        }
    }
    Ok(joined)
}

fn validate_id(id: &str) -> Result<(), RecoveryError> {
    if !(8..=96).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(RecoveryError::InvalidIdentity);
    }
    Ok(())
}

fn unique_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let counter = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{:x}-{:x}-{counter:x}", std::process::id(), nanos)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), RecoveryError> {
    if cancel.load(Ordering::Relaxed) {
        Err(RecoveryError::Cancelled)
    } else {
        Ok(())
    }
}

fn io_error(error: std::io::Error) -> RecoveryError {
    RecoveryError::Io(error.to_string())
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
            [1., 2.],
            [29., 38.],
        );
        document
    }

    #[test]
    fn abandoned_empty_sessions_never_exhaust_admission_718() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        // A process that ends without a clean shutdown releases only its lease.
        let live = store.begin_session(1).unwrap();
        for time in 0..RecoveryLimits::default().max_sessions - 1 {
            drop(store.begin_session(time as u64 + 2).unwrap());
        }
        assert!(store.begin_session(100).is_err());
        assert_eq!(
            store.prune_unused_sessions().unwrap(),
            RecoveryLimits::default().max_sessions - 1
        );
        assert!(store.session_directory(live.id()).unwrap().is_dir());
        store.begin_session(101).unwrap();
    }

    #[test]
    fn pruning_keeps_every_session_that_may_hold_work_718() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let cancel = AtomicBool::new(false);
        // A saved snapshot.
        let saved = store.begin_session(1).unwrap();
        let id = saved.allocate_document(None, 2).unwrap();
        saved
            .write_snapshot(&id, &document("kept"), 1, None, 3, &cancel)
            .unwrap();
        // An allocated document whose first snapshot never completed.
        let allocated = store.begin_session(4).unwrap();
        allocated.allocate_document(None, 5).unwrap();
        // A file the manifest does not list.
        let unlisted = store.begin_session(6).unwrap();
        let stray = store
            .session_directory(unlisted.id())
            .unwrap()
            .join(DOCUMENTS_DIRECTORY)
            .join("stray");
        fs::create_dir(&stray).unwrap();
        fs::write(stray.join("data"), b"work").unwrap();
        let kept: Vec<_> = [&saved, &allocated, &unlisted]
            .map(|session| store.session_directory(session.id()).unwrap())
            .into();
        drop((saved, allocated, unlisted));
        assert_eq!(store.prune_unused_sessions().unwrap(), 0);
        assert!(kept.iter().all(|directory| directory.is_dir()));
        assert_eq!(store.discover(&cancel).unwrap().len(), 1);
    }

    #[test]
    fn failed_manifest_commit_retains_previous_recovery_and_allows_exact_retry() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let id = session.allocate_document(None, 2).unwrap();
        let cancel = AtomicBool::new(false);
        let original = document("old recovery");
        let old = session
            .write_snapshot(&id, &original, 1, None, 3, &cancel)
            .unwrap();
        let manifest = store
            .session_directory(session.id())
            .unwrap()
            .join(MANIFEST_NAME);
        let bytes = fs::read(&manifest).unwrap();
        FAIL_MANIFEST_PUBLISH.with(|fault| fault.set(true));
        assert!(session
            .write_snapshot(&id, &document("new recovery"), 2, None, 4, &cancel)
            .is_err());
        assert_eq!(fs::read(&manifest).unwrap(), bytes);
        assert_eq!(
            project_storage::load(&old.snapshot_path, &cancel)
                .unwrap()
                .document,
            original
        );
        let files: Vec<_> = fs::read_dir(old.snapshot_path.parent().unwrap())
            .unwrap()
            .collect();
        assert_eq!(files.len(), 1, "unpublished new snapshot must be removed");
        let updated = document("new recovery");
        let new = session
            .write_snapshot(&id, &updated, 2, None, 5, &cancel)
            .unwrap();
        assert!(!old.snapshot_path.exists());
        drop(session);
        let candidates = store.discover(&cancel).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].document, updated);
        assert_eq!(candidates[0].snapshot, new);
    }

    #[test]
    fn diagnostic_discovery_keeps_healthy_work_and_reports_every_damaged_snapshot() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let cancel = AtomicBool::new(false);
        let mut damaged = Vec::new();
        for index in 0..3 {
            let id = session.allocate_document(None, 2).unwrap();
            let snapshot = session
                .write_snapshot(&id, &document("synthetic"), index, None, 3, &cancel)
                .unwrap();
            if index != 1 {
                fs::write(&snapshot.snapshot_path, b"corrupt").unwrap();
                damaged.push(snapshot.snapshot_path);
            }
        }
        drop(session);
        assert!(
            store.discover(&cancel).is_err(),
            "strict discovery must retain refusal"
        );
        let (candidates, warnings) = store.discover_with_warnings(&cancel).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].snapshot.revision, 1);
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().all(|s| s.contains("Recovery snapshot")));
        assert!(damaged.iter().all(|p| fs::read(p).unwrap() == b"corrupt"));
        assert!(store
            .discover_with_warnings(&AtomicBool::new(true))
            .is_err());
    }

    #[test]
    fn diagnostic_discovery_does_not_relax_manifest_or_global_capacity_limits() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let directory = store.session_directory(session.id()).unwrap();
        drop(session);
        let manifest = directory.join(MANIFEST_NAME);
        fs::write(&manifest, b"interrupted manifest").unwrap();
        assert!(store
            .discover_with_warnings(&AtomicBool::new(false))
            .is_err());
        assert_eq!(fs::read(manifest).unwrap(), b"interrupted manifest");
    }

    #[test]
    fn verified_snapshot_is_discovered_without_becoming_original_source() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let id = session
            .allocate_document(Some(PathBuf::from("original.spark")), 101)
            .unwrap();
        let source = document("Recovered");
        let snapshot = session
            .write_snapshot(
                &id,
                &source,
                7,
                Some(PathBuf::from("original.spark")),
                102,
                &AtomicBool::new(false),
            )
            .unwrap();

        assert!(store.discover(&AtomicBool::new(false)).unwrap().is_empty());
        drop(session);

        let candidates = store.discover(&AtomicBool::new(false)).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].document, source);
        assert_eq!(candidates[0].snapshot, snapshot);
        assert_eq!(
            candidates[0].snapshot.saved_path,
            Some(PathBuf::from("original.spark"))
        );
    }

    #[test]
    fn quality884_clean_flag_cannot_authorize_removing_an_unrelated_manifest() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let id = session.allocate_document(None, 2).unwrap();
        let path = store.session_directory(session.id()).unwrap();
        let cancel = AtomicBool::new(false);
        let snapshot = session
            .write_snapshot(&id, &document("Preserve"), 1, None, 3, &cancel)
            .unwrap();
        drop(session);
        let original = fs::read(&snapshot.snapshot_path).unwrap();
        let mut manifest = read_manifest(&path).unwrap();
        manifest.clean_shutdown = true;
        manifest.session_id = RecoverySessionId("session-other".into());
        write_manifest(&path, &manifest).unwrap();

        let result = store.prune_unused_sessions();
        assert_eq!(fs::read(&snapshot.snapshot_path).unwrap(), original);
        assert!(matches!(result, Err(RecoveryError::InvalidManifest(_))));
        assert!(matches!(
            store.discover(&cancel),
            Err(RecoveryError::InvalidManifest(_))
        ));
    }

    #[test]
    fn clean_shutdown_hides_candidates_and_clean_prune_removes_only_clean_session() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let crashed = store.begin_session(100).unwrap();
        let crashed_session_id = crashed.id().clone();
        let crashed_id = crashed.allocate_document(None, 101).unwrap();
        crashed
            .write_snapshot(
                &crashed_id,
                &document("crashed"),
                1,
                None,
                102,
                &AtomicBool::new(false),
            )
            .unwrap();
        let clean = store.begin_session(200).unwrap();
        let clean_id = clean.allocate_document(None, 201).unwrap();
        clean
            .write_snapshot(
                &clean_id,
                &document("clean"),
                1,
                None,
                202,
                &AtomicBool::new(false),
            )
            .unwrap();
        clean.mark_clean_shutdown(203).unwrap();

        drop(clean);
        drop(crashed);

        let candidates = store.discover(&AtomicBool::new(false)).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].snapshot.session_id, crashed_session_id);
        assert_eq!(store.prune_unused_sessions().unwrap(), 1);
        assert!(store
            .session_directory(&candidates[0].snapshot.session_id)
            .unwrap()
            .exists());
    }

    #[test]
    fn replacement_keeps_only_latest_selected_revision() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let id = session.allocate_document(None, 101).unwrap();
        let first = session
            .write_snapshot(
                &id,
                &document("first"),
                1,
                None,
                102,
                &AtomicBool::new(false),
            )
            .unwrap();
        let second = session
            .write_snapshot(
                &id,
                &document("second"),
                2,
                None,
                103,
                &AtomicBool::new(false),
            )
            .unwrap();

        assert!(!first.snapshot_path.exists());
        assert!(second.snapshot_path.exists());
        drop(session);
        let candidates = store.discover(&AtomicBool::new(false)).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].snapshot.revision, 2);
        assert_eq!(candidates[0].document.name, "second");
    }

    #[test]
    fn corrupt_snapshot_is_rejected_instead_of_partially_recovered() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let id = session.allocate_document(None, 101).unwrap();
        let snapshot = session
            .write_snapshot(
                &id,
                &document("source"),
                1,
                None,
                102,
                &AtomicBool::new(false),
            )
            .unwrap();
        fs::write(snapshot.snapshot_path, b"corrupt").unwrap();

        drop(session);

        assert!(matches!(
            store.discover(&AtomicBool::new(false)),
            Err(RecoveryError::CorruptSnapshot(_))
        ));
    }

    #[test]
    fn cancellation_and_capacity_failure_preserve_previous_candidate() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().join("cancel"), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let id = session.allocate_document(None, 101).unwrap();
        session
            .write_snapshot(
                &id,
                &document("first"),
                1,
                None,
                102,
                &AtomicBool::new(false),
            )
            .unwrap();
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            session
                .write_snapshot(&id, &document("cancelled"), 2, None, 103, &cancelled)
                .unwrap_err(),
            RecoveryError::Cancelled
        );
        drop(session);
        let candidates = store.discover(&AtomicBool::new(false)).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].snapshot.revision, 1);

        let limits = RecoveryLimits {
            max_snapshot_bytes: 1024,
            max_selected_bytes: 1024,
            ..RecoveryLimits::default()
        };
        let store = RecoveryStore::new(root.path().join("capacity"), limits).unwrap();
        let session = store.begin_session(200).unwrap();
        let id = session.allocate_document(None, 201).unwrap();
        assert!(matches!(
            session.write_snapshot(
                &id,
                &document("too-large"),
                1,
                None,
                202,
                &AtomicBool::new(false)
            ),
            Err(RecoveryError::CapacityExceeded(_))
        ));
        drop(session);
        assert!(store.discover(&AtomicBool::new(false)).unwrap().is_empty());
    }

    #[test]
    fn explicit_document_discard_does_not_remove_other_unclean_work() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let first = session.allocate_document(None, 101).unwrap();
        let second = session.allocate_document(None, 102).unwrap();
        let session_id = session.id().clone();
        session
            .write_snapshot(
                &first,
                &document("first"),
                1,
                None,
                103,
                &AtomicBool::new(false),
            )
            .unwrap();
        session
            .write_snapshot(
                &second,
                &document("second"),
                1,
                None,
                104,
                &AtomicBool::new(false),
            )
            .unwrap();
        drop(session);
        store.discard_document(&session_id, &first, 105).unwrap();

        let candidates = store.discover(&AtomicBool::new(false)).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].snapshot.document_id, second);
    }

    #[test]
    fn quality884_foreign_identity_still_counts_against_the_startup_budget() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let cancel = AtomicBool::new(false);
        let mut bytes = 0;
        for i in [1, 2] {
            let session = store.begin_session(i).unwrap();
            let id = session.allocate_document(None, 3).unwrap();
            let written = session
                .write_snapshot(&id, &document("Keep"), 1, None, 4, &cancel)
                .unwrap();
            bytes += written.bytes;
            if i == 1 {
                let path = store.session_directory(session.id()).unwrap();
                let mut manifest = read_manifest(&path).unwrap();
                manifest.clean_shutdown = true;
                manifest.session_id = RecoverySessionId("session-wrong".into());
                write_manifest(&path, &manifest).unwrap();
            }
        }
        let restricted = RecoveryStore::new(
            root.path().to_owned(),
            RecoveryLimits {
                max_snapshot_bytes: bytes - 1,
                max_selected_bytes: bytes - 1,
                ..RecoveryLimits::default()
            },
        )
        .unwrap();
        assert!(matches!(
            restricted.discover_with_warnings(&cancel),
            Err(RecoveryError::CapacityExceeded(_))
        ));
        let mut warnings = Vec::new();
        assert_eq!(
            restricted
                .prune_cancellable(&cancel, Some(&mut warnings))
                .unwrap(),
            0
        );
        assert_eq!(warnings.len(), 1);
        assert_eq!(restricted.session_directories().unwrap().len(), 2);
    }

    #[test]
    fn quality884_cancellation_precedes_pruning_admission_and_discard() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let id = session.allocate_document(None, 2).unwrap();
        let snapshot = session
            .write_snapshot(&id, &document("Keep"), 3, None, 4, &AtomicBool::new(false))
            .unwrap();
        drop(session);
        drop(store.begin_session(5).unwrap());
        let interrupted = AtomicBool::new(true);
        assert!(matches!(
            store.prune_cancellable(&interrupted, None),
            Err(RecoveryError::Cancelled)
        ));
        assert!(matches!(
            store.begin_session_cancellable(6, &interrupted),
            Err(RecoveryError::Cancelled)
        ));
        assert!(matches!(
            store.discard_document_cancellable(&snapshot.session_id, &id, 7, &interrupted),
            Err(RecoveryError::Cancelled)
        ));
        assert_eq!(store.session_directories().unwrap().len(), 2);
        assert_eq!(
            store.discover(&AtomicBool::new(false)).unwrap()[0].snapshot,
            snapshot
        );
    }

    #[cfg(unix)]
    #[test]
    fn quality884_linked_manifest_cannot_authorize_session_cleanup() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        session.mark_clean_shutdown(2).unwrap();
        let path = store.session_directory(session.id()).unwrap();
        drop(session);
        let target = root.path().join("unrelated.json");
        let manifest = path.join(MANIFEST_NAME);
        fs::rename(&manifest, &target).unwrap();
        std::os::unix::fs::symlink(&target, &manifest).unwrap();
        assert!(matches!(
            store.prune_unused_sessions(),
            Err(RecoveryError::InvalidManifest(_))
        ));
        assert!(manifest.is_symlink() && target.is_file());
    }

    #[test]
    fn quality884_scan_waiting_for_store_lock_can_be_cancelled() {
        let root = tempdir().unwrap();
        let lease = open_and_lock_store(root.path()).unwrap();
        let interrupted = AtomicBool::new(true);
        assert!(matches!(
            lock_store(root.path(), &interrupted),
            Err(RecoveryError::Cancelled)
        ));
        drop(lease);
        assert!(lock_store(root.path(), &AtomicBool::new(false)).is_ok());
    }

    #[test]
    fn quality884_discard_refuses_cloned_owners_and_active_readers() {
        let root = tempdir().unwrap();
        let store = RecoveryStore::new(root.path().to_owned(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(1).unwrap();
        let id = session.id().clone();
        let path = store.session_directory(&id).unwrap();
        let worker = session.clone();
        drop(session);
        assert!(store.discard_session(&id).is_err());
        assert_eq!(store.prune_unused_sessions().unwrap(), 0);
        drop(worker);

        let reader = try_lock_stale_session(&path).unwrap().unwrap();
        assert!(store.discard_session(&id).is_err());
        assert_eq!(store.prune_unused_sessions().unwrap(), 0);
        assert_eq!(read_manifest(&path).unwrap().session_id, id);
        drop(reader);
        store.discard_session(&id).unwrap();
        assert!(!path.try_exists().unwrap());
        assert_eq!(store.prune_unused_sessions().unwrap(), 0);
    }

    #[test]
    fn live_session_is_not_misreported_as_crashed() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let session_id = session.id().clone();
        let id = session.allocate_document(None, 101).unwrap();
        session
            .write_snapshot(
                &id,
                &document("live"),
                1,
                None,
                102,
                &AtomicBool::new(false),
            )
            .unwrap();

        assert!(store.discover(&AtomicBool::new(false)).unwrap().is_empty());
        assert!(store.discard_session(&session_id).is_err());
        drop(session);
        assert_eq!(store.discover(&AtomicBool::new(false)).unwrap().len(), 1);
    }

    #[test]
    fn live_session_can_retire_saved_document_without_marking_session_clean() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let session = store.begin_session(100).unwrap();
        let id = session.allocate_document(None, 101).unwrap();
        let snapshot = session
            .write_snapshot(
                &id,
                &document("saved"),
                1,
                None,
                102,
                &AtomicBool::new(false),
            )
            .unwrap();

        session.retire_document(&id, 103).unwrap();
        assert!(!snapshot.snapshot_path.exists());
        assert!(matches!(
            session.retire_document(&id, 104),
            Err(RecoveryError::NotFound)
        ));
        drop(session);
        assert!(store.discover(&AtomicBool::new(false)).unwrap().is_empty());
    }

    #[test]
    fn allocated_session_and_document_identities_are_unique() {
        let root = tempdir().unwrap();
        let store =
            RecoveryStore::new(root.path().to_path_buf(), RecoveryLimits::default()).unwrap();
        let first = store.begin_session(100).unwrap();
        let second = store.begin_session(101).unwrap();
        assert_ne!(first.id(), second.id());
        let first_document = first.allocate_document(None, 102).unwrap();
        let second_document = first.allocate_document(None, 103).unwrap();
        assert_ne!(first_document, second_document);
    }
}
