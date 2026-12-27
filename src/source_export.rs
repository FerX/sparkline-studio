//! Bounded, staged publication of one immutable SVG artwork snapshot.

use crate::{document::Document, svg_io};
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
use svg_io::MAX_SVG_EXPORT_BYTES;

const IO_CHUNK: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SvgExportReview {
    pub revision: u64,
    target: PathBuf,
    destination: Option<Arc<crate::plan_export::DestinationReview>>,
}

impl SvgExportReview {
    pub fn new(revision: u64, target: PathBuf) -> Result<Self, String> {
        if target.file_name().is_none() {
            return Err("SVG export target must name a file".into());
        }
        // Relative paths are used only for the in-app demonstration.
        let destination = target
            .is_absolute()
            .then(|| crate::plan_export::DestinationReview::capture(target.clone(), true))
            .transpose()?
            .map(Arc::new);
        Ok(Self {
            revision,
            target,
            destination,
        })
    }

    pub fn target(&self) -> &Path {
        &self.target
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SvgExportSummary {
    pub svg_sha256: String,
    pub byte_len: u64,
    pub omitted_reference_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SvgExportReceipt {
    pub path: PathBuf,
    pub summary: SvgExportSummary,
}

#[derive(Debug)]
pub struct StagedSvgExport {
    review: SvgExportReview,
    summary: SvgExportSummary,
    target_expectation: TargetExpectation,
    temporary: Option<PathBuf>,
    receipt: FileReceipt,
}

impl StagedSvgExport {
    pub fn review(&self) -> &SvgExportReview {
        &self.review
    }

    pub fn summary(&self) -> &SvgExportSummary {
        &self.summary
    }

    pub fn temporary(&self) -> Option<&Path> {
        self.temporary.as_deref()
    }

    pub fn verify_for_publication(
        mut self,
        cancel: &AtomicBool,
    ) -> Result<VerifiedSvgExport, String> {
        checkpoint(cancel)?;
        let temporary = self
            .temporary
            .as_ref()
            .ok_or("Staged SVG export was already published")?;
        if file_receipt(temporary)? != self.receipt {
            return Err("Staged SVG file identity changed before verification".into());
        }
        verify_svg_file(
            temporary,
            self.summary.byte_len,
            &self.summary.svg_sha256,
            cancel,
        )?;
        checkpoint(cancel)?;
        if file_receipt(temporary)? != self.receipt {
            return Err("Staged SVG file changed during verification".into());
        }
        Ok(VerifiedSvgExport {
            review: self.review.clone(),
            summary: self.summary.clone(),
            target_expectation: self.target_expectation.clone(),
            temporary: self.temporary.take(),
            receipt: self.receipt.clone(),
        })
    }
}

impl Drop for StagedSvgExport {
    fn drop(&mut self) {
        if let Some(path) = self.temporary.take() {
            remove_owned(&path, &self.receipt);
        }
    }
}

#[derive(Debug)]
pub struct VerifiedSvgExport {
    review: SvgExportReview,
    summary: SvgExportSummary,
    target_expectation: TargetExpectation,
    temporary: Option<PathBuf>,
    receipt: FileReceipt,
}

impl VerifiedSvgExport {
    pub fn publish(
        self,
        current: &SvgExportReview,
        cancel: &AtomicBool,
    ) -> Result<SvgExportReceipt, String> {
        self.publish_inner(current, None, cancel)
    }
    pub(crate) fn publish_reviewed(
        self,
        current: &SvgExportReview,
        destination: &crate::plan_export::DestinationReview,
        cancel: &AtomicBool,
    ) -> Result<SvgExportReceipt, String> {
        if current.destination.as_deref() != Some(destination) {
            return Err("SVG destination does not match the admitted request".into());
        }
        self.publish_inner(current, Some(destination), cancel)
    }
    fn publish_inner(
        self,
        current: &SvgExportReview,
        destination: Option<&crate::plan_export::DestinationReview>,
        cancel: &AtomicBool,
    ) -> Result<SvgExportReceipt, String> {
        checkpoint(cancel)?;
        if current != &self.review {
            return Err("Document revision or SVG destination changed before publication".into());
        }
        let temporary = self
            .temporary
            .as_ref()
            .ok_or("Verified SVG export was already published")?;
        if file_receipt(temporary)? != self.receipt {
            return Err("Verified SVG file changed before publication".into());
        }
        verify_svg_file(
            temporary,
            self.summary.byte_len,
            &self.summary.svg_sha256,
            cancel,
        )?;
        checkpoint(cancel)?;
        if capture_target(&self.review.target, cancel)? != self.target_expectation {
            return Err("SVG destination changed after it was selected".into());
        }
        checkpoint(cancel)?;
        let destination = destination
            .or(self.review.destination.as_deref())
            .ok_or("SVG publication requires a reviewed file destination")?;
        destination.publish_staged(temporary, cancel)?;
        // Drop removes the owned staging name after exclusive creation.
        Ok(SvgExportReceipt {
            path: self.review.target.clone(),
            summary: self.summary.clone(),
        })
    }
}

impl Drop for VerifiedSvgExport {
    fn drop(&mut self) {
        if let Some(path) = self.temporary.take() {
            remove_owned(&path, &self.receipt);
        }
    }
}

/// Generate and stage the exact SVG for an immutable document snapshot.
///
/// The destination must already have been selected by the caller. This function is
/// intended for a background worker; SVG construction checks cancellation between objects.
pub fn stage_svg_export(
    document: Arc<Document>,
    review: SvgExportReview,
    cancel: &AtomicBool,
) -> Result<StagedSvgExport, String> {
    checkpoint(cancel)?;
    document.validate()?;
    let target_expectation = capture_target(&review.target, cancel)?;
    checkpoint(cancel)?;

    let omitted_reference_count = document
        .active_objects()
        .filter(|object| {
            object.visible
                && object.processing_policy
                    == crate::document::ArtworkProcessingPolicy::ReferenceOnly
        })
        .count();
    let svg = svg_io::export_checked(&document, || checkpoint(cancel))?;
    stage_svg_text(
        &svg,
        review,
        target_expectation,
        omitted_reference_count,
        cancel,
    )
}

/// Stage a bounded standalone educational sheet, independent of production artwork.
pub(crate) fn stage_illustration(
    svg: &str,
    review: SvgExportReview,
    cancel: &AtomicBool,
) -> Result<StagedSvgExport, String> {
    checkpoint(cancel)?;
    if svg.len() > MAX_SVG_EXPORT_BYTES {
        return Err("Illustration exceeds SVG size limit".into());
    }
    let target = capture_target(&review.target, cancel)?;
    stage_svg_text(svg, review, target, 0, cancel)
}

fn stage_svg_text(
    svg: &str,
    review: SvgExportReview,
    target_expectation: TargetExpectation,
    omitted_reference_count: usize,
    cancel: &AtomicBool,
) -> Result<StagedSvgExport, String> {
    checkpoint(cancel)?;
    let bytes = svg.as_bytes();
    let summary = SvgExportSummary {
        svg_sha256: digest(bytes),
        byte_len: bytes.len() as u64,
        omitted_reference_count,
    };
    let temporary = crate::project_storage::unique_sibling_temporary_path(&review.target, "svg")?;
    let mut created = None;
    let result = (|| {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| format!("Could not create SVG staging file: {error}"))?;
        created = Some(receipt_from_file(&file)?);
        write_cancelled(&mut file, bytes, cancel)?;
        checkpoint(cancel)?;
        file.sync_all()
            .map_err(|error| format!("Could not sync staged SVG: {error}"))?;
        let creation_receipt = receipt_from_file(&file)?;
        drop(file);
        checkpoint(cancel)?;
        let receipt = file_receipt(&temporary)?;
        if !same_file_identity(&creation_receipt, &receipt) {
            return Err("Staged SVG file identity changed after creation".into());
        }
        verify_svg_file(&temporary, summary.byte_len, &summary.svg_sha256, cancel)?;
        if file_receipt(&temporary)? != receipt {
            return Err("Staged SVG file changed during staging".into());
        }
        Ok(StagedSvgExport {
            review,
            summary,
            target_expectation,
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum TargetExpectation {
    Absent,
    Present {
        receipt: FileReceipt,
        sha256: String,
    },
}

fn capture_target(path: &Path, cancel: &AtomicBool) -> Result<TargetExpectation, String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(TargetExpectation::Absent)
        }
        Err(error) => return Err(format!("Could not inspect SVG destination: {error}")),
    };
    let receipt = receipt_from_file(&file)?;
    if receipt.len > MAX_SVG_EXPORT_BYTES as u64 {
        return Err("Existing SVG destination exceeds the 384 MiB inspection limit".into());
    }
    let sha256 = digest_reader(&mut file, cancel, receipt.len)?;
    if receipt_from_file(&file)? != receipt {
        return Err("SVG destination changed during inspection".into());
    }
    Ok(TargetExpectation::Present { receipt, sha256 })
}

fn verify_svg_file(
    path: &Path,
    expected_len: u64,
    expected_sha256: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if expected_len > MAX_SVG_EXPORT_BYTES as u64 {
        return Err("Staged SVG exceeds the publication limit".into());
    }
    let mut file =
        File::open(path).map_err(|error| format!("Could not reopen staged SVG: {error}"))?;
    if file
        .metadata()
        .map_err(|error| format!("Could not inspect staged SVG: {error}"))?
        .len()
        != expected_len
    {
        return Err("Staged SVG length changed".into());
    }
    let mut bytes = Vec::with_capacity(expected_len as usize);
    let mut buffer = [0_u8; IO_CHUNK];
    loop {
        checkpoint(cancel)?;
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("Could not verify staged SVG: {error}"))?;
        if count == 0 {
            break;
        }
        if count as u64 > expected_len.saturating_sub(bytes.len() as u64) {
            return Err("Staged SVG grew during verification".into());
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    if bytes.len() as u64 != expected_len {
        return Err("Staged SVG length changed during verification".into());
    }
    if digest(&bytes) != expected_sha256 {
        return Err("Staged SVG digest changed".into());
    }
    resvg::usvg::Tree::from_data(&bytes, &resvg::usvg::Options::default())
        .map_err(|error| format!("Staged SVG verification failed: {error}"))?;
    Ok(())
}

fn write_cancelled(
    writer: &mut impl Write,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<(), String> {
    for chunk in bytes.chunks(IO_CHUNK) {
        checkpoint(cancel)?;
        writer
            .write_all(chunk)
            .map_err(|error| format!("Could not stage SVG: {error}"))?;
    }
    Ok(())
}

fn digest_reader(
    reader: &mut impl Read,
    cancel: &AtomicBool,
    expected_len: u64,
) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut read_len = 0u64;
    let mut buffer = [0_u8; IO_CHUNK];
    loop {
        checkpoint(cancel)?;
        let count = reader
            .read(&mut buffer)
            .map_err(|error| format!("Could not inspect SVG destination: {error}"))?;
        if count == 0 {
            break;
        }
        if count as u64 > expected_len.saturating_sub(read_len) {
            return Err("SVG destination grew during inspection".into());
        }
        read_len += count as u64;
        hash.update(&buffer[..count]);
    }
    if read_len != expected_len {
        return Err("SVG destination length changed during inspection".into());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("SVG export cancelled".into())
    } else {
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileReceipt {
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

fn remove_owned(path: &Path, owner: &FileReceipt) {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && file_receipt(path).is_ok_and(|f| same_file_identity(owner, &f))
    {
        let _ = fs::remove_file(path);
    }
}

fn file_receipt(path: &Path) -> Result<FileReceipt, String> {
    let file = File::open(path)
        .map_err(|error| format!("Could not open staged SVG for inspection: {error}"))?;
    receipt_from_file(&file)
}

fn receipt_from_file(file: &File) -> Result<FileReceipt, String> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let metadata = file
        .metadata()
        .map_err(|error| format!("Could not inspect SVG file: {error}"))?;
    if !metadata.is_file() {
        return Err("SVG publication path is not a regular file".into());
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

#[cfg(windows)]
fn windows_file_identity(file: &File) -> Result<(u64, [u8; 16]), String> {
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };

    let mut identity = FILE_ID_INFO::default();
    // SAFETY: `file` owns a valid handle throughout the call and `identity` is the
    // exact writable structure required by the FileIdInfo information class.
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
            "Could not identify SVG file: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok((identity.VolumeSerialNumber, identity.FileId.Identifier))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ArtworkProcessingPolicy, Geometry};
    use std::io;

    fn fixture() -> Document {
        let mut document = Document::default();
        document.add("Cut", Geometry::Rectangle, [10., 20.], [30., 40.]);
        document
    }

    fn target(directory: &Path, name: &str) -> PathBuf {
        directory.join(name)
    }

    #[test]
    fn publishes_exact_immutable_snapshot_to_unicode_path() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "Disegno à.svg");
        let mut document = fixture();
        document.add("Between", Geometry::Ellipse, [15., 20.], [10., 10.]);
        let later_member =
            document.add("Other member", Geometry::Rectangle, [20., 30.], [10., 10.]);
        document
            .create_group(
                document.active_page,
                "Mixed",
                &[document.objects[0].id, later_member],
            )
            .unwrap();
        let snapshot = Arc::new(document.clone());
        let expected = svg_io::export(&snapshot).unwrap().into_bytes();
        assert_eq!(
            std::str::from_utf8(&expected)
                .unwrap()
                .matches("<g ")
                .count(),
            2
        );
        document.add("Later edit", Geometry::Ellipse, [60., 20.], [10., 10.]);
        assert_ne!(svg_io::export(&document).unwrap().as_bytes(), expected);
        let review = SvgExportReview::new(4, target.clone()).unwrap();
        let staged = stage_svg_export(snapshot, review.clone(), &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(staged.temporary().unwrap()).unwrap(), expected);
        let receipt = staged
            .verify_for_publication(&AtomicBool::new(false))
            .unwrap()
            .publish(&review, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(receipt.path, target);
        assert_eq!(fs::read(receipt.path).unwrap(), expected);
        assert_eq!(receipt.summary.svg_sha256, digest(&expected));
    }

    #[test]
    fn invalid_group_xml_name_preserves_the_destination() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "existing.svg");
        fs::write(&target, b"prior").unwrap();
        let review = SvgExportReview::new(3, target.clone()).unwrap();
        let mut document = fixture();
        let other = document.add("Second", Geometry::Rectangle, [20., 20.], [10., 10.]);
        document
            .create_group(
                document.active_page,
                "Group\u{1}",
                &[document.objects[0].id, other],
            )
            .unwrap();
        let error =
            stage_svg_export(Arc::new(document), review, &AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("unsupported by XML"), "{error}");
        assert_eq!(fs::read(target).unwrap(), b"prior");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn cancellation_and_stale_source_preserve_prior_destination() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "prior.svg");
        fs::write(&target, b"prior").unwrap();
        let review = SvgExportReview::new(7, target.clone()).unwrap();
        let cancelled = AtomicBool::new(true);
        assert!(stage_svg_export(Arc::new(fixture()), review.clone(), &cancelled).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior");

        let verified =
            stage_svg_export(Arc::new(fixture()), review.clone(), &AtomicBool::new(false))
                .unwrap()
                .verify_for_publication(&AtomicBool::new(false))
                .unwrap();
        let stale = SvgExportReview::new(8, target.clone()).unwrap();
        assert!(verified.publish(&stale, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(target).unwrap(), b"prior");
    }

    #[test]
    fn verification_failure_preserves_prior_destination_and_cleans_staging() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "verified.svg");
        fs::write(&target, b"prior").unwrap();
        let review = SvgExportReview::new(2, target.clone()).unwrap();
        let staged =
            stage_svg_export(Arc::new(fixture()), review, &AtomicBool::new(false)).unwrap();
        let temporary = staged.temporary().unwrap().to_path_buf();
        fs::write(&temporary, b"not an svg").unwrap();
        assert!(staged
            .verify_for_publication(&AtomicBool::new(false))
            .is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior");
        assert!(!temporary.exists());
    }

    #[test]
    fn target_change_after_staging_is_a_conflict_not_an_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "race.svg");
        fs::write(&target, b"prior").unwrap();
        let review = SvgExportReview::new(9, target.clone()).unwrap();
        let verified =
            stage_svg_export(Arc::new(fixture()), review.clone(), &AtomicBool::new(false))
                .unwrap()
                .verify_for_publication(&AtomicBool::new(false))
                .unwrap();
        fs::write(&target, b"external change").unwrap();
        assert!(verified.publish(&review, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(target).unwrap(), b"external change");
    }

    #[test]
    fn quality869_svg_rejects_destination_created_before_the_worker_starts() {
        let dir = tempfile::tempdir().unwrap();
        let path = target(dir.path(), "drawing.svg");
        let review = SvgExportReview::new(7, path.clone()).unwrap();
        fs::write(&path, b"external").unwrap();
        let cancel = AtomicBool::new(false);
        let result = stage_svg_export(Arc::new(fixture()), review.clone(), &cancel)
            .and_then(|staged| staged.verify_for_publication(&cancel))
            .and_then(|verified| verified.publish(&review, &cancel));
        assert!(result.is_err());
        assert_eq!(fs::read(path).unwrap(), b"external");
    }
    #[test]
    fn newly_created_target_after_absent_review_is_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "appeared.svg");
        let review = SvgExportReview::new(10, target.clone()).unwrap();
        let verified =
            stage_svg_export(Arc::new(fixture()), review.clone(), &AtomicBool::new(false))
                .unwrap()
                .verify_for_publication(&AtomicBool::new(false))
                .unwrap();
        fs::write(&target, b"created by another process").unwrap();
        assert!(verified.publish(&review, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(target).unwrap(), b"created by another process");
    }

    #[test]
    fn reports_visible_non_machining_references_omitted_by_existing_svg_semantics() {
        let directory = tempfile::tempdir().unwrap();
        let mut document = fixture();
        let reference = document.add("Reference", Geometry::Rectangle, [0., 0.], [2., 2.]);
        document
            .set_processing_policy(&[reference], ArtworkProcessingPolicy::ReferenceOnly)
            .unwrap();
        let review = SvgExportReview::new(1, target(directory.path(), "references.svg")).unwrap();
        let staged = stage_svg_export(Arc::new(document), review, &AtomicBool::new(false)).unwrap();
        assert_eq!(staged.summary().omitted_reference_count, 1);
    }

    struct FailWriter;

    impl Write for FailWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("injected write failure"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_failure_happens_before_any_destination_publication() {
        let directory = tempfile::tempdir().unwrap();
        let target = target(directory.path(), "write.svg");
        fs::write(&target, b"prior").unwrap();
        assert!(write_cancelled(&mut FailWriter, b"<svg/>", &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(target).unwrap(), b"prior");
    }
}

#[cfg(test)]
mod bounded_read_tests {
    use super::*;

    #[test]
    fn destination_growth_or_truncation_is_terminal_without_unbounded_reading() {
        struct GrowingReader {
            calls: usize,
        }
        impl Read for GrowingReader {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                self.calls += 1;
                buffer.fill(1);
                Ok(buffer.len())
            }
        }
        let mut growing = GrowingReader { calls: 0 };
        assert!(digest_reader(&mut growing, &AtomicBool::new(false), 8).is_err());
        assert_eq!(growing.calls, 1);
        assert!(digest_reader(
            &mut std::io::Cursor::new(b"short"),
            &AtomicBool::new(false),
            10
        )
        .is_err());
        assert_eq!(
            digest_reader(
                &mut std::io::Cursor::new(b"exact"),
                &AtomicBool::new(false),
                5
            )
            .unwrap(),
            digest(b"exact")
        );
    }
}
