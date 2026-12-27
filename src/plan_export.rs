//! Profile-bound, staged publication of one retained reviewed plan.

use crate::processing::{BoundProgram, MachineExportProfile, Plan};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const IO_CHUNK: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct ExportProfileReview {
    pub profile_id: Option<String>,
    pub profile_name: String,
    pub profile: MachineExportProfile,
    pub fingerprint: String,
}

impl ExportProfileReview {
    pub fn selected(
        profile_id: String,
        profile_name: String,
        profile: MachineExportProfile,
    ) -> Result<Self, String> {
        if profile_id.trim().is_empty() || profile_name.trim().is_empty() {
            return Err("Selected export profile identity is incomplete".into());
        }
        let fingerprint = profile.fingerprint()?;
        Ok(Self {
            profile_id: Some(profile_id),
            profile_name,
            profile,
            fingerprint,
        })
    }

    /// Explicit disconnected fallback. It is never inferred from a hidden device.
    pub fn generic_for_plan(plan: &Plan) -> Result<Self, String> {
        let profile = MachineExportProfile {
            air: Default::default(),
            origin: crate::machine::OriginCorner::LowerLeft,
            policy: plan.coordinate_policy,
            s_max: 1_000,
            workspace_mm: plan.page,
        };
        let fingerprint = profile.fingerprint()?;
        Ok(Self {
            profile_id: None,
            profile_name: "Generic GRBL S1000 · Page-sized workspace".into(),
            profile,
            fingerprint,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.profile_name.trim().is_empty() {
            return Err("Export profile name is empty".into());
        }
        if self.profile.fingerprint()? != self.fingerprint {
            return Err("Export profile no longer matches its reviewed fingerprint".into());
        }
        if self
            .profile_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err("Export profile identity is empty".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportReviewToken {
    pub revision: u64,
    pub plan_id: String,
    pub profile: ExportProfileReview,
}

impl ExportReviewToken {
    pub fn new(revision: u64, plan: &Plan, profile: ExportProfileReview) -> Result<Self, String> {
        profile.validate()?;
        if (plan.needs_air() || profile.profile.air.whole_job)
            && profile.profile.air.output == crate::machine::automation::Air::External
        {
            return Err(
                "External Air Assist needs local actions and cannot be exported to G-code".into(),
            );
        }
        if plan.id.len() != 64 || !plan.id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Reviewed Preview plan identity is invalid".into());
        }
        Ok(Self {
            revision,
            plan_id: plan.id.clone(),
            profile,
        })
    }

    pub fn validate_for_plan(&self, plan: &Plan) -> Result<(), String> {
        self.profile.validate()?;
        if self.plan_id != plan.id {
            return Err("Reviewed Preview changed before export".into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct StagedPlanExport {
    pub review: ExportReviewToken,
    pub program_sha256: String,
    pub byte_len: u64,
    destination: DestinationReview,
    temporary: Option<PathBuf>,
    receipt: FileReceipt,
}

impl StagedPlanExport {
    pub fn target(&self) -> &Path {
        self.destination.target()
    }

    pub fn temporary(&self) -> Option<&Path> {
        self.temporary.as_deref()
    }

    pub fn verify_for_publication(
        mut self,
        cancel: &AtomicBool,
    ) -> Result<VerifiedPlanExport, String> {
        checkpoint(cancel)?;
        let temporary = self
            .temporary
            .as_ref()
            .ok_or("Staged export was already published")?;
        if file_receipt(temporary)? != self.receipt {
            return Err("Staged machine file identity changed before verification".into());
        }
        verify_file(temporary, self.byte_len, &self.program_sha256, cancel)?;
        checkpoint(cancel)?;
        let receipt = file_receipt(temporary)?;
        if receipt != self.receipt {
            return Err("Staged machine file changed during verification".into());
        }
        Ok(VerifiedPlanExport {
            review: self.review.clone(),
            program_sha256: self.program_sha256.clone(),
            byte_len: self.byte_len,
            destination: self.destination.clone(),
            temporary: self.temporary.take(),
            receipt,
        })
    }
}

#[derive(Debug)]
pub struct VerifiedPlanExport {
    pub review: ExportReviewToken,
    pub program_sha256: String,
    pub byte_len: u64,
    destination: DestinationReview,
    temporary: Option<PathBuf>,
    receipt: FileReceipt,
}

/// Captured destination state for a concrete reviewed export, not a file lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationReview {
    target: PathBuf,
    existing: Option<FileReceipt>,
}
impl DestinationReview {
    pub fn capture(target: PathBuf, overwrite: bool) -> Result<Self, String> {
        if !target.is_absolute() || target.file_name().is_none() || target.to_str().is_none() {
            return Err("Export requires an absolute UTF8 file destination".into());
        }
        let existing = match fs::symlink_metadata(&target) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(
                        "Export destination must be a regular file, not a symlink or directory"
                            .into(),
                    );
                }
                if !overwrite {
                    return Err("Export destination already exists; replacement requires explicit intent and review".into());
                }
                Some(file_receipt(&target)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("Could not inspect export destination: {error}")),
        };
        Ok(Self { target, existing })
    }
    pub fn target(&self) -> &Path {
        &self.target
    }
    pub fn is_replacement(&self) -> bool {
        self.existing.is_some()
    }
    /// Publish an already verified sibling file using this captured destination.
    pub(crate) fn publish_staged(
        &self,
        temporary: &Path,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        checkpoint(cancel)?;
        self.validate_current()?;
        checkpoint(cancel)?;
        if self.is_replacement() {
            crate::project_storage::replace_file_atomically(temporary, &self.target)
        } else {
            fs::hard_link(temporary, &self.target).map_err(|error| {
                format!("Could not publish a new file without replacing another file: {error}")
            })
        }
    }
    pub(crate) fn validate_current(&self) -> Result<(), String> {
        let current = Self::capture(self.target.clone(), true)?;
        if current != *self {
            return Err("Export destination changed after review; no output published".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExportReceipt {
    pub path: String,
    pub plan_id: String,
    pub profile_fingerprint: String,
    pub program_sha256: String,
    pub bytes: u64,
}

impl VerifiedPlanExport {
    /// Native checked replacement, or exclusive new-file publication with no clobber fallback.
    pub fn publish_reviewed(
        self,
        current: &ExportReviewToken,
        destination: &DestinationReview,
        cancel: &AtomicBool,
    ) -> Result<ExportReceipt, String> {
        checkpoint(cancel)?;
        if destination != &self.destination {
            return Err("Reviewed export destination does not match staging".into());
        }
        destination.validate_current()?;
        let receipt = ExportReceipt {
            path: destination
                .target()
                .to_str()
                .ok_or("Export destination is not UTF8")?
                .into(),
            plan_id: self.review.plan_id.clone(),
            profile_fingerprint: self.review.profile.fingerprint.clone(),
            program_sha256: self.program_sha256.clone(),
            bytes: self.byte_len,
        };
        let temporary = self.publication_source(current, cancel)?;
        destination.publish_staged(temporary, cancel)?;
        // Drop removes any remaining staging directory entry.
        Ok(receipt)
    }
    fn publication_source(
        &self,
        current: &ExportReviewToken,
        cancel: &AtomicBool,
    ) -> Result<&Path, String> {
        checkpoint(cancel)?;
        if current != &self.review {
            return Err("Document, Preview, or export profile changed before publication".into());
        }
        let temporary = self
            .temporary
            .as_deref()
            .ok_or("Verified export was already published")?;
        if file_receipt(temporary)? != self.receipt {
            return Err("Verified machine file changed before publication".into());
        }
        checkpoint(cancel)?;
        Ok(temporary)
    }
    pub fn publish(
        self,
        current: &ExportReviewToken,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, String> {
        let destination = self.destination.clone();
        self.publish_reviewed(current, &destination, cancel)?;
        Ok(destination.target)
    }
}

impl Drop for VerifiedPlanExport {
    fn drop(&mut self) {
        if let Some(path) = self.temporary.take() {
            remove_owned(&path, &self.receipt);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileReceipt {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    readonly: bool,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume_serial: u64,
    #[cfg(windows)]
    file_id: [u8; 16],
}

impl Drop for StagedPlanExport {
    fn drop(&mut self) {
        if let Some(path) = self.temporary.take() {
            remove_owned(&path, &self.receipt);
        }
    }
}

pub fn stage_plan_export(
    plan: Arc<Plan>,
    target: PathBuf,
    review: ExportReviewToken,
    cancel: &AtomicBool,
) -> Result<StagedPlanExport, String> {
    review.validate_for_plan(&plan)?;
    checkpoint(cancel)?;
    let destination = DestinationReview::capture(target, true)?;
    let bound = plan.export_for_machine(&review.profile.profile, cancel)?;
    stage_reviewed_export(plan, Arc::new(bound), destination, review, cancel)
}

pub fn stage_bound_export(
    plan: Arc<Plan>,
    bound: Arc<BoundProgram>,
    target: PathBuf,
    review: ExportReviewToken,
    cancel: &AtomicBool,
) -> Result<StagedPlanExport, String> {
    let destination = DestinationReview::capture(target, true)?;
    stage_reviewed_export(plan, bound, destination, review, cancel)
}

pub(crate) fn stage_reviewed_export(
    plan: Arc<Plan>,
    bound: Arc<BoundProgram>,
    destination: DestinationReview,
    review: ExportReviewToken,
    cancel: &AtomicBool,
) -> Result<StagedPlanExport, String> {
    review.validate_for_plan(&plan)?;
    checkpoint(cancel)?;
    destination.validate_current()?;
    if bound.source_plan_id != review.plan_id
        || bound.profile_fingerprint != review.profile.fingerprint
    {
        return Err("Machine export result does not match its reviewed source".into());
    }
    if bound.program_sha256 != digest(&bound.bytes) {
        return Err("Machine export byte digest is invalid".into());
    }
    let temporary =
        crate::project_storage::unique_sibling_temporary_path(destination.target(), "gcode")?;
    let mut created = None;
    let result = (|| {
        let mut options = OpenOptions::new();
        // Read access is needed for the handle-based Windows identity query. The file
        // remains exclusively created and owner-only on Unix.
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| format!("Could not create export staging file: {error}"))?;
        created = Some(receipt_from_file(&file)?);
        for chunk in bound.bytes.chunks(IO_CHUNK) {
            checkpoint(cancel)?;
            file.write_all(chunk)
                .map_err(|error| format!("Could not stage machine file: {error}"))?;
        }
        checkpoint(cancel)?;
        file.sync_all()
            .map_err(|error| format!("Could not sync machine file: {error}"))?;
        // Anchor identity to the exclusive creation handle, but do not retain its
        // timestamps: Windows finalizes last-write time only after write handles close.
        let creation_receipt = receipt_from_file(&file)?;
        drop(file);
        checkpoint(cancel)?;
        let receipt = file_receipt(&temporary)?;
        if !same_file_identity(&creation_receipt, &receipt) {
            return Err("Staged machine file identity changed after creation".into());
        }
        verify_file(
            &temporary,
            bound.bytes.len() as u64,
            &bound.program_sha256,
            cancel,
        )?;
        if file_receipt(&temporary)? != receipt {
            return Err("Staged machine file identity changed during staging".into());
        }
        Ok(StagedPlanExport {
            review,
            program_sha256: bound.program_sha256.clone(),
            byte_len: bound.bytes.len() as u64,
            destination,
            temporary: Some(temporary.clone()),
            receipt,
        })
    })();
    if result.is_err() {
        if let Some(owner) = created {
            remove_owned(&temporary, &owner);
        }
    }
    result
}

#[cfg(unix)]
fn same_file_identity(left: &FileReceipt, right: &FileReceipt) -> bool {
    left.device == right.device && left.inode == right.inode
}

#[cfg(windows)]
fn same_file_identity(left: &FileReceipt, right: &FileReceipt) -> bool {
    left.volume_serial == right.volume_serial && left.file_id == right.file_id
}

#[cfg(not(any(unix, windows)))]
fn same_file_identity(left: &FileReceipt, right: &FileReceipt) -> bool {
    left == right
}

pub(crate) fn still_owned(path: &Path, owner: &FileReceipt) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && file_receipt(path).is_ok_and(|f| same_file_identity(owner, &f))
}
pub(crate) fn remove_owned(path: &Path, owner: &FileReceipt) {
    if still_owned(path, owner) {
        let _ = fs::remove_file(path);
    }
}

fn file_receipt(path: &Path) -> Result<FileReceipt, String> {
    let file = File::open(path)
        .map_err(|error| format!("Could not open staged machine file for inspection: {error}"))?;
    receipt_from_file(&file)
}

pub(crate) fn receipt_from_file(file: &File) -> Result<FileReceipt, String> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let metadata = file
        .metadata()
        .map_err(|error| format!("Could not inspect staged machine file: {error}"))?;

    if !metadata.is_file() {
        return Err("Staged machine output is no longer a regular file".into());
    }
    #[cfg(windows)]
    let identity = windows_file_identity(file)?;
    Ok(FileReceipt {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        readonly: metadata.permissions().readonly(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
        #[cfg(windows)]
        volume_serial: identity.0,
        #[cfg(windows)]
        file_id: identity.1,
    })
}

#[cfg(windows)]
fn windows_file_identity(file: &File) -> Result<(u64, [u8; 16]), String> {
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };

    let mut identity = FILE_ID_INFO::default();
    // SAFETY: `file` owns a valid open handle for the complete call and `identity` is
    // the exact writable structure required by the FileIdInfo information class.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle().cast(),
            FileIdInfo,
            (&mut identity as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(format!(
            "Could not identify staged machine file: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok((identity.VolumeSerialNumber, identity.FileId.Identifier))
}

fn verify_file(
    path: &Path,
    expected_len: u64,
    expected_sha256: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut file = File::open(path)
        .map_err(|error| format!("Could not reopen staged machine file: {error}"))?;
    if file
        .metadata()
        .map_err(|error| format!("Could not inspect staged machine file: {error}"))?
        .len()
        != expected_len
    {
        return Err("Staged machine file length changed".into());
    }
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; IO_CHUNK];
    loop {
        checkpoint(cancel)?;
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("Could not verify staged machine file: {error}"))?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    if format!("{:x}", hash.finalize()) != expected_sha256 {
        return Err("Staged machine file digest changed".into());
    }
    Ok(())
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Export cancelled".into())
    } else {
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, processing};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture() -> (Arc<Plan>, PathBuf) {
        let document = Document::demo();
        let plan =
            Arc::new(processing::prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap());
        let path = std::env::temp_dir().join(format!(
            "sparkline-export-test-{}-{}.gcode",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        (plan, path)
    }

    #[test]
    fn generic_fallback_is_explicit_and_page_sized() {
        let (plan, _) = fixture();
        let profile = ExportProfileReview::generic_for_plan(&plan).unwrap();
        assert_eq!(profile.profile_id, None);
        assert_eq!(profile.profile.s_max, 1_000);
        assert_eq!(profile.profile.workspace_mm, plan.page);
        assert!(profile.profile_name.contains("Generic"));
    }

    #[test]
    fn staged_export_publishes_only_with_exact_current_review() {
        let (plan, target) = fixture();
        let review = ExportReviewToken::new(
            7,
            &plan,
            ExportProfileReview::generic_for_plan(&plan).unwrap(),
        )
        .unwrap();
        let staged = stage_plan_export(
            Arc::clone(&plan),
            target.clone(),
            review.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let expected = staged.program_sha256.clone();
        let verified = staged
            .verify_for_publication(&AtomicBool::new(false))
            .unwrap();
        verified.publish(&review, &AtomicBool::new(false)).unwrap();
        assert_eq!(digest(&fs::read(&target).unwrap()), expected);
        fs::remove_file(target).unwrap();
    }

    #[test]
    fn stale_or_cancelled_stage_preserves_existing_target_and_drop_cleans_temp() {
        let (plan, target) = fixture();
        fs::write(&target, b"prior").unwrap();
        let review = ExportReviewToken::new(
            7,
            &plan,
            ExportProfileReview::generic_for_plan(&plan).unwrap(),
        )
        .unwrap();
        let staged = stage_plan_export(
            Arc::clone(&plan),
            target.clone(),
            review.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let temporary = staged.temporary().unwrap().to_path_buf();
        let verified = staged
            .verify_for_publication(&AtomicBool::new(false))
            .unwrap();
        let mut stale = review.clone();
        stale.revision += 1;
        assert!(verified.publish(&stale, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior");
        assert!(!temporary.exists());

        let cancel = AtomicBool::new(true);
        assert!(stage_plan_export(plan, target.clone(), review, &cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior");
        fs::remove_file(target).unwrap();
    }

    #[test]
    fn same_profile_id_with_changed_machine_values_is_stale() {
        let (plan, target) = fixture();
        let profile = ExportProfileReview::selected(
            "machine-a".into(),
            "Machine A".into(),
            MachineExportProfile {
                air: Default::default(),
                origin: crate::machine::OriginCorner::LowerLeft,
                policy: plan.coordinate_policy,
                s_max: 1_000,
                workspace_mm: plan.page,
            },
        )
        .unwrap();
        let review = ExportReviewToken::new(1, &plan, profile).unwrap();
        let staged = stage_plan_export(
            Arc::clone(&plan),
            target.clone(),
            review.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let changed = ExportReviewToken::new(
            1,
            &plan,
            ExportProfileReview::selected(
                "machine-a".into(),
                "Machine A".into(),
                MachineExportProfile {
                    air: Default::default(),
                    origin: crate::machine::OriginCorner::LowerLeft,
                    policy: plan.coordinate_policy,
                    s_max: 10_000,
                    workspace_mm: plan.page,
                },
            )
            .unwrap(),
        )
        .unwrap();
        let verified = staged
            .verify_for_publication(&AtomicBool::new(false))
            .unwrap();
        assert!(verified.publish(&changed, &AtomicBool::new(false)).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn staged_bytes_are_rehashed_before_publication() {
        let (plan, target) = fixture();
        fs::write(&target, b"prior").unwrap();
        let review = ExportReviewToken::new(
            3,
            &plan,
            ExportProfileReview::generic_for_plan(&plan).unwrap(),
        )
        .unwrap();
        let staged =
            stage_plan_export(plan, target.clone(), review, &AtomicBool::new(false)).unwrap();
        let temporary = staged.temporary().unwrap().to_path_buf();
        let len = fs::metadata(&temporary).unwrap().len();
        fs::write(&temporary, vec![b'X'; len as usize]).unwrap();

        assert!(staged
            .verify_for_publication(&AtomicBool::new(false))
            .is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior");
        assert!(!temporary.exists());
        fs::remove_file(target).unwrap();
    }

    #[test]
    fn quality869_gcode_never_overwrites_a_new_destination() {
        let (plan, target) = fixture();
        let review = ExportReviewToken::new(
            1,
            &plan,
            ExportProfileReview::generic_for_plan(&plan).unwrap(),
        )
        .unwrap();
        let stop = AtomicBool::new(false);
        let verified = stage_plan_export(plan, target.clone(), review.clone(), &stop)
            .unwrap()
            .verify_for_publication(&stop)
            .unwrap();
        fs::write(&target, b"keep").unwrap();
        let result = verified.publish(&review, &stop);
        let bytes = fs::read(&target).unwrap();
        fs::remove_file(target).unwrap();
        assert!(result.is_err() && bytes == b"keep");
    }
    #[test]
    fn verified_receipt_rejects_identity_replacement_without_ui_rehash() {
        let (plan, target) = fixture();
        fs::write(&target, b"prior").unwrap();
        let review = ExportReviewToken::new(
            5,
            &plan,
            ExportProfileReview::generic_for_plan(&plan).unwrap(),
        )
        .unwrap();
        let staged = stage_plan_export(
            plan,
            target.clone(),
            review.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let temporary = staged.temporary().unwrap().to_path_buf();
        let verified = staged
            .verify_for_publication(&AtomicBool::new(false))
            .unwrap();
        let replacement = temporary.with_extension("replacement");
        fs::write(&replacement, vec![b'R'; verified.byte_len as usize]).unwrap();
        fs::remove_file(&temporary).unwrap();
        fs::rename(&replacement, &temporary).unwrap();

        assert!(verified.publish(&review, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior");
        assert!(fs::read(&temporary).unwrap().iter().all(|&b| b == b'R'));
        fs::remove_file(temporary).unwrap();
        fs::remove_file(target).unwrap();
    }
    #[test]
    fn reviewed_destination_publishes_exact_bound_bytes_new_or_explicit_replacement() {
        for replace in [false, true] {
            let (plan, path) = fixture();
            if replace {
                fs::write(&path, b"original").unwrap();
            }
            let review = ExportReviewToken::new(
                3,
                &plan,
                ExportProfileReview::generic_for_plan(&plan).unwrap(),
            )
            .unwrap();
            let bound = Arc::new(
                plan.export_for_machine(&review.profile.profile, &AtomicBool::new(false))
                    .unwrap(),
            );
            let destination = DestinationReview::capture(path.clone(), replace).unwrap();
            let staged = stage_bound_export(
                plan,
                bound.clone(),
                path.clone(),
                review.clone(),
                &AtomicBool::new(false),
            )
            .unwrap();
            let temporary = staged.temporary().unwrap().to_path_buf();
            let verified = staged
                .verify_for_publication(&AtomicBool::new(false))
                .unwrap();
            let receipt = verified
                .publish_reviewed(&review, &destination, &AtomicBool::new(false))
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), *bound.bytes);
            assert_eq!(receipt.program_sha256, bound.program_sha256);
            assert_eq!(receipt.bytes, bound.bytes.len() as u64);
            assert!(!temporary.exists());
            fs::remove_file(path).unwrap();
        }
    }
    #[test]
    fn reviewed_destination_changes_and_cancellation_never_replace_files_and_clean_staging() {
        for mode in ["appeared", "changed", "cancelled", "stale"] {
            let (plan, path) = fixture();
            let existing = mode != "appeared";
            if existing {
                fs::write(&path, b"original").unwrap();
                assert!(DestinationReview::capture(path.clone(), false).is_err());
            }
            let destination = DestinationReview::capture(path.clone(), existing).unwrap();
            let review = ExportReviewToken::new(
                3,
                &plan,
                ExportProfileReview::generic_for_plan(&plan).unwrap(),
            )
            .unwrap();
            let staged =
                stage_plan_export(plan, path.clone(), review.clone(), &AtomicBool::new(false))
                    .unwrap();
            let temporary = staged.temporary().unwrap().to_path_buf();
            let verified = staged
                .verify_for_publication(&AtomicBool::new(false))
                .unwrap();
            if mode == "appeared" || mode == "changed" {
                fs::write(&path, b"concurrent destination edit").unwrap();
            }
            let mut current = review;
            if mode == "stale" {
                current.revision += 1;
            }
            assert!(verified
                .publish_reviewed(
                    &current,
                    &destination,
                    &AtomicBool::new(mode == "cancelled")
                )
                .is_err());
            assert!(!temporary.exists());
            assert_eq!(
                fs::read(&path).unwrap(),
                if mode == "appeared" || mode == "changed" {
                    b"concurrent destination edit".as_slice()
                } else {
                    b"original".as_slice()
                }
            );
            fs::remove_file(path).unwrap();
        }
    }
    #[test]
    #[cfg(unix)]
    fn reviewed_destination_refuses_symlink_and_directory_without_changing_referent() {
        let (_, path) = fixture();
        let target = path.with_extension("referent");
        fs::write(&target, b"preserve").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(DestinationReview::capture(path.clone(), true).is_err());
        assert!(DestinationReview::capture(std::env::temp_dir(), true).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"preserve");
        fs::remove_file(path).unwrap();
        fs::remove_file(target).unwrap();
    }
}
