//! Immutable, verified machine-program storage.
//!
//! Small controller operations remain in memory. Larger reviewed programs are copied to a
//! private temporary spool and are re-verified before a sequential cursor is returned. The
//! protocol owns acknowledgement and replay policy; this module owns byte identity only.

use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::{self, File, Metadata, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

pub const MAX_IN_MEMORY_PROGRAM_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_SPOOLED_PROGRAM_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_PROGRAM_LINE_BYTES: usize = 127;

const IO_CHUNK: usize = 64 * 1024;
static SPOOL_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct ProgramSource {
    metadata: ProgramMetadata,
    backing: ProgramBacking,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramMetadata {
    pub sha256: String,
    pub byte_len: u64,
    pub line_count: u64,
    contains_home_command: bool,
    contains_coordinate_write: bool,
    contains_jog_command: bool,
    observation_query: bool,
    direct_frame: bool,
    low_power_frame: bool,
}

#[derive(Clone)]
enum ProgramBacking {
    Memory(Arc<Vec<u8>>),
    Spool(Arc<SpoolFile>),
}

struct SpoolFile {
    path: PathBuf,
    receipt: FileReceipt,
}

pub struct ProgramCursor {
    backing: CursorBacking,
}

enum CursorBacking {
    Memory {
        bytes: Arc<Vec<u8>>,
        offset: usize,
        lines_read: u64,
        metadata: ProgramMetadata,
    },
    Spool {
        reader: BufReader<File>,
        // Keep the spool alive until after the reader is closed. This matters on Windows,
        // where removing an open file is not generally permitted.
        _owner: Arc<SpoolFile>,
        lines_read: u64,
        bytes_read: u64,
        metadata: ProgramMetadata,
    },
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
}

#[derive(Default)]
struct ProgramValidator {
    digest: Sha256,
    byte_len: u64,
    line_count: u64,
    current_line_len: usize,
    current_line: Vec<u8>,
    first_line: Option<Vec<u8>>,
    contains_home_command: bool,
    contains_coordinate_write: bool,
    contains_jog_command: bool,
}

impl ProgramSource {
    /// Admit complete reviewed bytes without changing their identity.
    ///
    /// The caller may release its `Arc<Vec<u8>>` after this returns. Programs above the
    /// in-memory limit retain only the private spool.
    pub fn admit(bytes: Arc<Vec<u8>>, cancel: &AtomicBool) -> Result<Self, String> {
        Self::admit_in(bytes, cancel, &std::env::temp_dir())
    }

    fn admit_in(
        bytes: Arc<Vec<u8>>,
        cancel: &AtomicBool,
        spool_directory: &Path,
    ) -> Result<Self, String> {
        Self::admit_in_with_memory_limit(
            bytes,
            cancel,
            spool_directory,
            MAX_IN_MEMORY_PROGRAM_BYTES,
        )
    }

    fn admit_in_with_memory_limit(
        bytes: Arc<Vec<u8>>,
        cancel: &AtomicBool,
        spool_directory: &Path,
        memory_limit: u64,
    ) -> Result<Self, String> {
        checkpoint(cancel)?;
        let byte_len = u64::try_from(bytes.len()).map_err(|_| "Program is too large")?;
        if byte_len == 0 || byte_len > MAX_SPOOLED_PROGRAM_BYTES {
            return Err(format!(
                "Execution program must contain 1-{MAX_SPOOLED_PROGRAM_BYTES} bytes"
            ));
        }
        if byte_len <= memory_limit {
            let metadata = validate_reader(std::io::Cursor::new(bytes.as_slice()), cancel)?;
            return Ok(Self {
                metadata,
                backing: ProgramBacking::Memory(bytes),
            });
        }

        let (path, mut file) = create_private_spool(spool_directory)?;
        let result = (|| {
            let metadata = write_validated(bytes.as_slice(), &mut file, cancel)?;
            file.sync_all()
                .map_err(|error| format!("Could not flush execution spool: {error}"))?;
            checkpoint(cancel)?;
            let receipt = file_receipt_from_file(&file)?;
            if receipt.len != metadata.byte_len {
                return Err("Execution spool length changed while it was written".into());
            }
            drop(file);
            verify_spool(&path, &receipt, &metadata, cancel)?;
            Ok(Self {
                metadata,
                backing: ProgramBacking::Spool(Arc::new(SpoolFile {
                    path: path.clone(),
                    receipt,
                })),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(&path);
        }
        result
    }

    pub fn metadata(&self) -> &ProgramMetadata {
        &self.metadata
    }

    pub fn is_spooled(&self) -> bool {
        matches!(&self.backing, ProgramBacking::Spool(_))
    }

    pub fn contains_home_command(&self) -> bool {
        self.metadata.contains_home_command
    }

    pub(crate) fn contains_coordinate_write(&self) -> bool {
        self.metadata.contains_coordinate_write
    }

    pub(crate) fn contains_jog_command(&self) -> bool {
        self.metadata.contains_jog_command
    }

    pub fn is_observation_query(&self) -> bool {
        self.metadata.observation_query
    }

    pub(crate) fn is_direct_frame(&self) -> bool {
        // All reserved Frame marker families use the existing generic-start gate.
        // Exact typed validators distinguish direct from low-power grammar.
        self.metadata.direct_frame
    }

    pub(crate) fn is_low_power_frame(&self) -> bool {
        self.metadata.low_power_frame
    }

    pub fn memory_bytes(&self) -> Option<&Arc<Vec<u8>>> {
        match &self.backing {
            ProgramBacking::Memory(bytes) => Some(bytes),
            ProgramBacking::Spool(_) => None,
        }
    }

    /// Open a new forward-only cursor after rechecking byte identity.
    pub fn cursor(&self, cancel: &AtomicBool) -> Result<ProgramCursor, String> {
        checkpoint(cancel)?;
        match &self.backing {
            ProgramBacking::Memory(bytes) => Ok(ProgramCursor {
                backing: CursorBacking::Memory {
                    bytes: Arc::clone(bytes),
                    offset: 0,
                    lines_read: 0,
                    metadata: self.metadata.clone(),
                },
            }),
            ProgramBacking::Spool(spool) => {
                let mut file = open_verified_spool(spool, &self.metadata, cancel)?;
                file.seek(SeekFrom::Start(0))
                    .map_err(|error| format!("Could not rewind execution spool: {error}"))?;
                Ok(ProgramCursor {
                    backing: CursorBacking::Spool {
                        reader: BufReader::with_capacity(IO_CHUNK, file),
                        _owner: Arc::clone(spool),
                        lines_read: 0,
                        bytes_read: 0,
                        metadata: self.metadata.clone(),
                    },
                })
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn spool_path(&self) -> Option<&Path> {
        match &self.backing {
            ProgramBacking::Memory(_) => None,
            ProgramBacking::Spool(spool) => Some(&spool.path),
        }
    }

    #[cfg(test)]
    pub(crate) fn admit_spooled_for_test(
        bytes: Arc<Vec<u8>>,
        spool_directory: &Path,
    ) -> Result<Self, String> {
        Self::admit_in_with_memory_limit(bytes, &AtomicBool::new(false), spool_directory, 0)
    }
}

impl ProgramCursor {
    pub fn next_line(&mut self, cancel: &AtomicBool) -> Result<Option<Vec<u8>>, String> {
        checkpoint(cancel)?;
        match &mut self.backing {
            CursorBacking::Memory {
                bytes,
                offset,
                lines_read,
                metadata,
            } => {
                if *offset == bytes.len() {
                    verify_cursor_end(*offset as u64, *lines_read, metadata)?;
                    return Ok(None);
                }
                let relative_end = bytes[*offset..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .ok_or("Verified in-memory program lost its line terminator")?;
                let end = *offset + relative_end + 1;
                let line = bytes[*offset..end].to_vec();
                *offset = end;
                *lines_read += 1;
                Ok(Some(line))
            }
            CursorBacking::Spool {
                reader,
                lines_read,
                bytes_read,
                metadata,
                ..
            } => {
                let mut line = Vec::with_capacity(MAX_PROGRAM_LINE_BYTES);
                let count = reader
                    .take((MAX_PROGRAM_LINE_BYTES + 1) as u64)
                    .read_until(b'\n', &mut line)
                    .map_err(|error| format!("Could not read execution spool: {error}"))?;
                if count == 0 {
                    verify_cursor_end(*bytes_read, *lines_read, metadata)?;
                    return Ok(None);
                }
                validate_line(&line)?;
                *bytes_read = bytes_read
                    .checked_add(count as u64)
                    .ok_or("Execution cursor byte count overflow")?;
                *lines_read += 1;
                if *bytes_read > metadata.byte_len || *lines_read > metadata.line_count {
                    return Err("Execution spool grew after verification".into());
                }
                Ok(Some(line))
            }
        }
    }

    pub fn bytes_read(&self) -> u64 {
        match &self.backing {
            CursorBacking::Memory { offset, .. } => *offset as u64,
            CursorBacking::Spool { bytes_read, .. } => *bytes_read,
        }
    }

    pub fn lines_read(&self) -> u64 {
        match &self.backing {
            CursorBacking::Memory { lines_read, .. } | CursorBacking::Spool { lines_read, .. } => {
                *lines_read
            }
        }
    }
}

fn contains_g10(line: &[u8]) -> bool {
    let mut i = 0;
    let mut comment = false;
    while i < line.len() {
        match line[i] {
            b';' if !comment => break,
            b'(' => comment = true,
            b')' => comment = false,
            b'G' | b'g' if !comment => {
                let begin = i + 1;
                i = begin;
                while i < line.len() && (line[i].is_ascii_digit() || line[i] == b'.') {
                    i += 1;
                }
                if std::str::from_utf8(&line[begin..i])
                    .ok()
                    .and_then(|v| v.parse::<f64>().ok())
                    == Some(10.)
                {
                    return true;
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

impl ProgramValidator {
    fn push(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.digest.update(bytes);
        self.byte_len = self
            .byte_len
            .checked_add(bytes.len() as u64)
            .ok_or("Execution program byte count overflow")?;
        if self.byte_len > MAX_SPOOLED_PROGRAM_BYTES {
            return Err("Execution program exceeds the spool limit".into());
        }
        for byte in bytes {
            if *byte == b'\n' {
                if self.current_line_len == 0 || self.current_line_len + 1 > MAX_PROGRAM_LINE_BYTES
                {
                    return Err(
                        "Execution lines must contain 1-126 ASCII bytes plus newline".into(),
                    );
                }
                if self.current_line == b"$H" {
                    self.contains_home_command = true;
                }
                self.contains_coordinate_write |= contains_g10(&self.current_line);
                self.contains_jog_command |= self.current_line.starts_with(b"$J=");
                if self.line_count == 0 {
                    self.first_line = Some(self.current_line.clone());
                }
                self.current_line.clear();
                self.current_line_len = 0;
                self.line_count += 1;
            } else {
                if !(32..=126).contains(byte) || matches!(*byte, b'!' | b'~' | b'?' | 0x18) {
                    return Err("Execution program contains unsupported bytes".into());
                }
                self.current_line_len += 1;
                self.current_line.push(*byte);
                if self.current_line_len + 1 > MAX_PROGRAM_LINE_BYTES {
                    return Err(
                        "Execution lines must contain 1-126 ASCII bytes plus newline".into(),
                    );
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<ProgramMetadata, String> {
        if self.byte_len == 0 || self.line_count == 0 || self.current_line_len != 0 {
            return Err("Execution program must be nonempty and newline terminated".into());
        }
        let observation_query = self.line_count == 1
            && self
                .first_line
                .as_deref()
                .is_some_and(|line| matches!(line, b"$$" | b"$G" | b"$#" | b"$I" | b"$N"));
        let direct_marker = self
            .first_line
            .as_deref()
            .is_some_and(|line| line.starts_with(b"(SparkLine reviewed direct frame"));
        let low_power_frame = self
            .first_line
            .as_deref()
            .is_some_and(|line| line.starts_with(b"(SparkLine reviewed low-power direct frame"));
        let direct_frame = direct_marker || low_power_frame;
        Ok(ProgramMetadata {
            sha256: format!("{:x}", self.digest.finalize()),
            byte_len: self.byte_len,
            line_count: self.line_count,
            contains_home_command: self.contains_home_command,
            contains_coordinate_write: self.contains_coordinate_write,
            contains_jog_command: self.contains_jog_command,
            observation_query,
            direct_frame,
            low_power_frame,
        })
    }
}

impl Drop for SpoolFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl fmt::Debug for ProgramSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProgramSource")
            .field("metadata", &self.metadata)
            .field(
                "backing",
                &if self.is_spooled() { "spool" } else { "memory" },
            )
            .finish()
    }
}

impl fmt::Debug for ProgramCursor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProgramCursor")
            .field(
                "backing",
                &if matches!(&self.backing, CursorBacking::Spool { .. }) {
                    "spool"
                } else {
                    "memory"
                },
            )
            .field("bytes_read", &self.bytes_read())
            .field("lines_read", &self.lines_read())
            .finish()
    }
}

fn validate_reader<R: Read>(mut reader: R, cancel: &AtomicBool) -> Result<ProgramMetadata, String> {
    let mut validator = ProgramValidator::default();
    let mut buffer = vec![0_u8; IO_CHUNK];
    loop {
        checkpoint(cancel)?;
        let count = reader
            .read(&mut buffer)
            .map_err(|error| format!("Could not read execution program: {error}"))?;
        if count == 0 {
            return validator.finish();
        }
        validator.push(&buffer[..count])?;
    }
}

fn write_validated<W: Write>(
    bytes: &[u8],
    writer: &mut W,
    cancel: &AtomicBool,
) -> Result<ProgramMetadata, String> {
    let mut validator = ProgramValidator::default();
    for chunk in bytes.chunks(IO_CHUNK) {
        checkpoint(cancel)?;
        validator.push(chunk)?;
        writer
            .write_all(chunk)
            .map_err(|error| format!("Could not write execution spool: {error}"))?;
    }
    validator.finish()
}

fn validate_line(line: &[u8]) -> Result<(), String> {
    if line.last() != Some(&b'\n') || line.len() == 1 || line.len() > MAX_PROGRAM_LINE_BYTES {
        return Err("Execution spool returned an invalid line".into());
    }
    if line[..line.len() - 1]
        .iter()
        .any(|byte| !(32..=126).contains(byte) || matches!(*byte, b'!' | b'~' | b'?' | 0x18))
    {
        return Err("Execution spool returned unsupported bytes".into());
    }
    Ok(())
}

fn verify_cursor_end(
    bytes_read: u64,
    lines_read: u64,
    metadata: &ProgramMetadata,
) -> Result<(), String> {
    if bytes_read != metadata.byte_len || lines_read != metadata.line_count {
        return Err("Execution cursor ended before the verified program boundary".into());
    }
    Ok(())
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Execution program admission cancelled".into())
    } else {
        Ok(())
    }
}

fn create_private_spool(directory: &Path) -> Result<(PathBuf, File), String> {
    fs::create_dir_all(directory)
        .map_err(|error| format!("Could not create execution spool directory: {error}"))?;
    for _ in 0..128 {
        let sequence = SPOOL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            ".sparkline-execution-{}-{sequence}.tmp",
            std::process::id()
        ));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not create execution spool: {error}")),
        }
    }
    Err("Could not allocate a unique execution spool".into())
}

fn verify_spool(
    path: &Path,
    receipt: &FileReceipt,
    expected: &ProgramMetadata,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let file =
        File::open(path).map_err(|error| format!("Could not open execution spool: {error}"))?;
    if &file_receipt_from_file(&file)? != receipt {
        return Err("Execution spool identity changed before verification".into());
    }
    let actual = validate_reader(BufReader::with_capacity(IO_CHUNK, file), cancel)?;
    if &actual != expected {
        return Err("Execution spool bytes changed during verification".into());
    }
    Ok(())
}

fn open_verified_spool(
    spool: &SpoolFile,
    expected: &ProgramMetadata,
    cancel: &AtomicBool,
) -> Result<File, String> {
    let mut file = File::open(&spool.path)
        .map_err(|error| format!("Could not reopen execution spool: {error}"))?;
    if file_receipt_from_file(&file)? != spool.receipt {
        return Err("Execution spool identity changed before use".into());
    }
    let actual = validate_reader(&mut file, cancel)?;
    if &actual != expected {
        return Err("Execution spool bytes changed before use".into());
    }
    if file_receipt_from_file(&file)? != spool.receipt {
        return Err("Execution spool identity changed while it was verified".into());
    }
    Ok(file)
}

fn file_receipt_from_file(file: &File) -> Result<FileReceipt, String> {
    file_receipt(
        &file
            .metadata()
            .map_err(|error| format!("Could not inspect execution spool metadata: {error}"))?,
    )
}

fn file_receipt(metadata: &Metadata) -> Result<FileReceipt, String> {
    if !metadata.is_file() {
        return Err("Execution spool is not a regular file".into());
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(FileReceipt {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        readonly: metadata.permissions().readonly(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::OpenOptions, io::Write, sync::Weak, time::Instant};

    struct FailingWriter {
        remaining: usize,
    }

    impl Write for FailingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.remaining == 0 {
                return Err(std::io::Error::other("injected disk failure"));
            }
            let count = bytes.len().min(self.remaining);
            self.remaining -= count;
            Ok(count)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn temp_directory(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "sparkline-program-test-{label}-{}-{}",
            std::process::id(),
            SPOOL_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn program_over_memory_limit() -> Arc<Vec<u8>> {
        let mut line = vec![b'A'; MAX_PROGRAM_LINE_BYTES - 1];
        line.push(b'\n');
        let count = (MAX_IN_MEMORY_PROGRAM_BYTES as usize / line.len()) + 2;
        let mut bytes = Vec::with_capacity(count * line.len());
        for _ in 0..count {
            bytes.extend_from_slice(&line);
        }
        Arc::new(bytes)
    }

    fn force_spool(bytes: &[u8], directory: &Path) -> ProgramSource {
        ProgramSource::admit_in_with_memory_limit(
            Arc::new(bytes.to_vec()),
            &AtomicBool::new(false),
            directory,
            0,
        )
        .unwrap()
    }

    #[test]
    fn small_program_stays_in_memory_and_cursor_is_exact() {
        let bytes = Arc::new(b"G21\nG1 X1 Y2\nM5\n".to_vec());
        let source = ProgramSource::admit(Arc::clone(&bytes), &AtomicBool::new(false)).unwrap();
        assert!(!source.is_spooled());
        assert_eq!(source.metadata().byte_len, bytes.len() as u64);
        assert_eq!(source.metadata().line_count, 3);

        let mut cursor = source.cursor(&AtomicBool::new(false)).unwrap();
        let mut restored = vec![];
        while let Some(line) = cursor.next_line(&AtomicBool::new(false)).unwrap() {
            restored.extend(line);
        }
        assert_eq!(restored, *bytes);
        assert_eq!(cursor.bytes_read(), bytes.len() as u64);
        assert_eq!(cursor.lines_read(), 3);
    }

    #[test]
    fn coordinate_write_classification_survives_spooling_and_ignores_comments() {
        let directory = temp_directory("origin-classify");
        for line in ["G10 L2 P1 X0 Y0\n", "N5g010.0L20P1X0Y0\n"] {
            let program = force_spool(line.as_bytes(), &directory);
            assert!(program.contains_coordinate_write());
        }
        for line in ["G1 X10 (G10 is a comment)\n", "G1 X10 ; G10 is a comment\n"] {
            let program = force_spool(line.as_bytes(), &directory);
            assert!(!program.contains_coordinate_write());
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn command_classification_is_exact_and_backing_independent() {
        for query in [b"$$\n".as_slice(), b"$G\n", b"$#\n", b"$I\n", b"$N\n"] {
            let memory =
                ProgramSource::admit(Arc::new(query.to_vec()), &AtomicBool::new(false)).unwrap();
            assert!(memory.is_observation_query());
            assert!(!memory.contains_home_command());
        }

        let directory = temp_directory("classify");
        let spooled = force_spool(b"G1 X1\n$H\nG1 X2\n", &directory);
        assert!(spooled.contains_home_command());
        assert!(!spooled.is_observation_query());
        let generic = force_spool(b"G1 X1 ; $H is text\n", &directory);
        assert!(!generic.contains_home_command());
        assert!(!generic.is_observation_query());
        drop(generic);
        drop(spooled);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn invalid_and_cancelled_programs_never_publish_a_source() {
        assert!(
            ProgramSource::admit(Arc::new(b"G1 X1".to_vec()), &AtomicBool::new(false)).is_err()
        );
        assert!(
            ProgramSource::admit(Arc::new(b"G1 X1\n".to_vec()), &AtomicBool::new(true))
                .unwrap_err()
                .contains("cancelled")
        );
        assert!(ProgramSource::admit(
            Arc::new(vec![b'A'; MAX_PROGRAM_LINE_BYTES + 1]),
            &AtomicBool::new(false)
        )
        .is_err());
    }

    #[test]
    fn low_power_frame_marker_family_is_reserved_in_memory_and_spool() {
        for marker in [
            "(SparkLine reviewed low-power direct frame v1)\n",
            "(SparkLine reviewed low-power direct frame future)\n",
        ] {
            let bytes = Arc::new(format!("{marker}M5\n").into_bytes());
            let memory = ProgramSource::admit(bytes.clone(), &AtomicBool::new(false)).unwrap();
            assert!(memory.is_direct_frame());
            assert!(memory.is_low_power_frame());

            let directory = tempfile::tempdir().unwrap();
            let spool = ProgramSource::admit_in_with_memory_limit(
                bytes,
                &AtomicBool::new(false),
                directory.path(),
                0,
            )
            .unwrap();
            assert!(spool.is_direct_frame());
            assert!(spool.is_low_power_frame());
        }
    }

    #[test]
    fn partial_filesystem_write_is_an_error_not_a_short_program() {
        let mut writer = FailingWriter { remaining: 4 };
        let error =
            write_validated(b"G1 X1\nG1 X2\n", &mut writer, &AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("injected disk failure"));
    }

    #[test]
    fn large_program_spools_and_final_arc_owner_removes_it() {
        let directory = temp_directory("cleanup");
        let source = force_spool(b"G1 X0 Y0\n", &directory);
        assert!(source.is_spooled());
        let path = source.spool_path().unwrap().to_owned();
        assert!(path.exists());
        let clone = source.clone();
        drop(source);
        assert!(path.exists());
        drop(clone);
        assert!(!path.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    #[ignore = "large-program diagnostic; run explicitly in release qualification"]
    fn large_cursor_keeps_only_bounded_lines_and_matches_digest() {
        let directory = temp_directory("large");
        let source = ProgramSource::admit_in(
            program_over_memory_limit(),
            &AtomicBool::new(false),
            &directory,
        )
        .unwrap();
        assert!(source.metadata().byte_len > MAX_IN_MEMORY_PROGRAM_BYTES);
        let expected = source.metadata().clone();
        let mut digest = Sha256::new();
        let mut cursor = source.cursor(&AtomicBool::new(false)).unwrap();
        while let Some(line) = cursor.next_line(&AtomicBool::new(false)).unwrap() {
            assert!(line.len() <= MAX_PROGRAM_LINE_BYTES);
            digest.update(&line);
        }
        assert_eq!(format!("{:x}", digest.finalize()), expected.sha256);
        assert_eq!(cursor.bytes_read(), expected.byte_len);
        assert_eq!(cursor.lines_read(), expected.line_count);
        drop(source);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    #[ignore = "reviewed Nottingham artifact qualification; run explicitly"]
    fn nottingham_reviewed_artifact_is_spooled_and_exact() {
        let artifact = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("evidence/rewrite-wave6/Nottingham-reviewed.gcode");
        assert!(
            artifact.is_file(),
            "reviewed Nottingham artifact is required at {}",
            artifact.display()
        );
        let expected_bytes = fs::read(&artifact).unwrap();
        let expected = Arc::new(expected_bytes);
        let expected_weak = Arc::downgrade(&expected);
        let expected_len = expected.len() as u64;
        let admitted_at = Instant::now();
        let source = ProgramSource::admit(Arc::clone(&expected), &AtomicBool::new(false)).unwrap();
        let admission_elapsed = admitted_at.elapsed();
        drop(expected);
        assert!(expected_weak.upgrade().is_none());
        assert!(source.is_spooled());
        assert_eq!(source.metadata().byte_len, expected_len);
        assert_eq!(source.metadata().line_count, 4_305_500);
        assert_eq!(
            source.metadata().sha256,
            "c161de6434c8a86389fa615bf6b03d600f027efd93f14591b60716129e874004"
        );
        let spool_path = source.spool_path().unwrap().to_path_buf();
        assert!(spool_path.is_file());

        let cursor_at = Instant::now();
        let mut cursor = source.cursor(&AtomicBool::new(false)).unwrap();
        let mut digest = Sha256::new();
        let mut largest_line = 0_usize;
        while let Some(line) = cursor.next_line(&AtomicBool::new(false)).unwrap() {
            largest_line = largest_line.max(line.len());
            assert!(line.len() <= MAX_PROGRAM_LINE_BYTES);
            digest.update(line);
        }
        let cursor_elapsed = cursor_at.elapsed();
        assert_eq!(cursor.bytes_read(), expected_len);
        assert_eq!(cursor.lines_read(), source.metadata().line_count);
        assert_eq!(format!("{:x}", digest.finalize()), source.metadata().sha256);
        drop(cursor);
        drop(source);
        assert!(!spool_path.exists());
        eprintln!(
            "nottingham bytes={expected_len} lines=4305500 max_line={largest_line} admission_ms={} cursor_ms={}",
            admission_elapsed.as_millis(),
            cursor_elapsed.as_millis()
        );
    }

    #[test]
    fn tampering_is_rejected_before_cursor_is_returned() {
        let directory = temp_directory("tamper");
        let source = force_spool(b"G1 X0 Y0\nG1 X1 Y1\n", &directory);
        let path = source.spool_path().unwrap();
        let mut file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .unwrap();
        file.write_all(b"G1 X9\n").unwrap();
        file.sync_all().unwrap();
        assert!(source
            .cursor(&AtomicBool::new(false))
            .unwrap_err()
            .contains("changed"));
        drop(source);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cursor_cancellation_does_not_change_the_source() {
        let source = ProgramSource::admit(
            Arc::new(b"G1 X1\nG1 X2\n".to_vec()),
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut cursor = source.cursor(&AtomicBool::new(false)).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(cursor.next_line(&cancel).unwrap_err().contains("cancelled"));
        cancel.store(false, Ordering::Relaxed);
        assert_eq!(cursor.next_line(&cancel).unwrap().unwrap(), b"G1 X1\n");
    }

    #[test]
    fn spool_cursor_keeps_final_owner_until_its_reader_is_closed() {
        let directory = temp_directory("cursor-owner");
        let source = force_spool(b"G1 X0 Y0\n", &directory);
        let path = source.spool_path().unwrap().to_owned();
        let mut cursor = source.cursor(&AtomicBool::new(false)).unwrap();
        drop(source);
        assert!(path.exists());
        assert_eq!(
            cursor.next_line(&AtomicBool::new(false)).unwrap().unwrap(),
            b"G1 X0 Y0\n"
        );
        drop(cursor);
        assert!(!path.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cursor_rejects_a_post_verification_overlong_line_with_bounded_read() {
        let directory = temp_directory("bounded-line");
        let source = force_spool(b"G1 X0\n", &directory);
        let path = source.spool_path().unwrap().to_owned();
        let mut cursor = source.cursor(&AtomicBool::new(false)).unwrap();
        let mut file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.write_all(&[b'A'; MAX_PROGRAM_LINE_BYTES + 16])
            .unwrap();
        file.write_all(b"\n").unwrap();
        file.sync_all().unwrap();
        assert!(cursor
            .next_line(&AtomicBool::new(false))
            .unwrap_err()
            .contains("invalid line"));
        drop(cursor);
        drop(source);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn source_clones_share_one_spool_owner() {
        let directory = temp_directory("weak");
        let source = force_spool(b"G1 X0 Y0\n", &directory);
        let weak: Weak<SpoolFile> = match &source.backing {
            ProgramBacking::Spool(spool) => Arc::downgrade(spool),
            ProgramBacking::Memory(_) => panic!("large fixture must spool"),
        };
        let clone = source.clone();
        drop(source);
        assert!(weak.upgrade().is_some());
        drop(clone);
        assert!(weak.upgrade().is_none());
        fs::remove_dir_all(directory).unwrap();
    }
}
