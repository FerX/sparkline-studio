//! Explicit, bounded outline-font discovery and Unicode coverage checks.
//!
//! System discovery is intentionally blocking: callers must invoke it from a worker, never from
//! a UI frame. The catalog stores physical face identity and paths, but artwork adopts immutable
//! bytes plus the face index through [`FontCatalog::load`].

mod compatibility_batch;
pub mod stroke_library;

use sha2::{Digest, Sha256};
use skrifa::{FontRef, MetadataProvider};
use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_SCAN_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ADOPT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FACES: usize = 20_000;
const MAX_REPORTED_SKIPS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontId {
    digest: [u8; 32],
    face_index: u32,
}

impl FontId {
    pub fn face_index(self) -> u32 {
        self.face_index
    }
    pub fn content_sha256(self) -> String {
        self.digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

impl fmt::Display for FontId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.digest[..8] {
            write!(formatter, "{byte:02x}")?;
        }
        write!(formatter, "-{}", self.face_index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontOrigin {
    System,
    Imported,
    Bundled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontStyle {
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontSource {
    File { path: PathBuf, origin: FontOrigin },
    BundledRoboto,
    BundledRobotoBold,
    Embedded(Arc<Vec<u8>>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontEntry {
    pub id: FontId,
    pub family: String,
    pub style_name: String,
    pub style: FontStyle,
    pub weight: u16,
    pub stretch: String,
    pub monospaced: bool,
    pub source: FontSource,
    pub face_index: u32,
    /// Characters the face draws, noted while installed fonts are read, so a
    /// compatibility check needs no second read of the file.
    pub coverage: Option<Arc<Coverage>>,
}

/// Sorted, separate ranges of code points a face maps to glyphs.
#[derive(Debug, PartialEq, Eq)]
pub struct Coverage(Vec<(u32, u32)>);

impl Coverage {
    /// `None` for symbol encodings, whose lookup remaps characters.
    fn of(font: &FontRef<'_>) -> Option<Self> {
        let charmap = font.charmap();
        if charmap.is_symbol() {
            return None;
        }
        let mut points: Vec<u32> = charmap.mappings().map(|(point, _)| point).collect();
        points.sort_unstable();
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for point in points {
            match ranges.last_mut() {
                Some((_, end)) if point <= end.saturating_add(1) => *end = (*end).max(point),
                _ => ranges.push((point, point)),
            }
        }
        Some(Self(ranges))
    }

    pub fn contains(&self, character: char) -> bool {
        let point = u32::from(character);
        let after = self.0.partition_point(|(start, _)| *start <= point);
        after > 0 && point <= self.0[after - 1].1
    }
}

#[derive(Clone, Debug)]
pub struct LoadedFace {
    pub id: FontId,
    pub bytes: Arc<Vec<u8>>,
    pub face_index: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compatibility {
    pub id: FontId,
    pub missing_characters: Vec<char>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanSkip {
    pub path: PathBuf,
    pub reason: String,
}

/// A usable catalog plus bounded evidence about local files that were not admitted.
/// `skipped_count` can exceed `skipped.len()`; only the first bounded samples are retained.
pub struct ScanReport {
    pub catalog: FontCatalog,
    pub skipped_count: usize,
    pub skipped: Vec<ScanSkip>,
}

impl Compatibility {
    pub fn compatible(&self) -> bool {
        self.missing_characters.is_empty()
    }
}

#[derive(Debug)]
pub enum CatalogError {
    Io { path: PathBuf, reason: String },
    FileTooLarge { path: PathBuf, maximum: u64 },
    AdoptionTooLarge { path: PathBuf, maximum: u64 },
    InvalidFont { path: PathBuf },
    InvalidFaceIndex { path: PathBuf, face_index: u32 },
    TooManyFaces { maximum: usize },
    UnknownFont(FontId),
    CachePoisoned,
    Cancelled,
    TraversalLimit,
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("font catalog scan cancelled"),
            Self::TraversalLimit => {
                formatter.write_str("font catalog traversal exceeds supported entry count")
            }
            Self::Io { path, reason } => write!(formatter, "{}: {reason}", path.display()),
            Self::FileTooLarge { path, maximum } => write!(
                formatter,
                "font {} exceeds the {} MiB catalog limit",
                path.display(),
                maximum / 1024 / 1024
            ),
            Self::AdoptionTooLarge { path, maximum } => write!(
                formatter,
                "font {} exceeds the {} MiB embedded-font limit",
                path.display(),
                maximum / 1024 / 1024
            ),
            Self::InvalidFont { path } => {
                write!(formatter, "{} is not a valid font", path.display())
            }
            Self::InvalidFaceIndex { path, face_index } => write!(
                formatter,
                "font {} has no face at index {face_index}",
                path.display()
            ),
            Self::TooManyFaces { maximum } => {
                write!(formatter, "font catalog exceeds {maximum} faces")
            }
            Self::UnknownFont(id) => write!(formatter, "unknown font face {id}"),
            Self::CachePoisoned => write!(formatter, "font compatibility cache is unavailable"),
        }
    }
}

impl std::error::Error for CatalogError {}

pub struct FontCatalog {
    entries: Vec<FontEntry>,
    compatibility_cache: Mutex<HashMap<(FontId, [u8; 32]), Compatibility>>,
}

impl FontCatalog {
    /// Catalogs the actual bundled outline faces. Stroke fonts remain separate.
    pub fn bundled() -> Result<Self, CatalogError> {
        let mut entries = Vec::new();
        for (bytes, filename, style_name, weight, source) in [
            (
                include_bytes!("../assets/fonts/text/Roboto-Regular.ttf").as_slice(),
                "Roboto-Regular.ttf",
                "Regular",
                400,
                FontSource::BundledRoboto,
            ),
            (
                include_bytes!("../assets/fonts/text/Roboto-Bold.ttf").as_slice(),
                "Roboto-Bold.ttf",
                "Bold",
                700,
                FontSource::BundledRobotoBold,
            ),
        ] {
            FontRef::from_index(bytes, 0).map_err(|_| CatalogError::InvalidFont {
                path: PathBuf::from("assets/fonts/text").join(filename),
            })?;
            entries.push(FontEntry {
                id: id_for_bytes(bytes, 0),
                family: "Roboto".into(),
                style_name: style_name.into(),
                style: FontStyle::Normal,
                weight,
                stretch: "Normal".into(),
                monospaced: false,
                source,
                face_index: 0,
                coverage: None,
            });
        }
        Ok(Self::new(entries))
    }

    /// Performs a bounded scan of known local system/user font directories. It deliberately
    /// excludes network font roots and custom recursive mounts.
    pub fn scan_system() -> Result<Self, CatalogError> {
        Self::scan_system_report().map(|report| report.catalog)
    }

    pub fn scan_system_report() -> Result<ScanReport, CatalogError> {
        scan_directories(&system_font_directories(), FontOrigin::System)
    }

    /// Cooperative cancellation covers traversal and reads; one bounded font parse is atomic.
    pub fn scan_system_report_cancellable(
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<ScanReport, CatalogError> {
        scan_directories_cancellable(&system_font_directories(), FontOrigin::System, &|| {
            cancel.load(std::sync::atomic::Ordering::Acquire)
        })
    }

    /// Catalogs files selected explicitly by the user. Collections produce one row per face.
    pub fn from_files(paths: &[PathBuf]) -> Result<Self, CatalogError> {
        let mut entries = Vec::new();
        for path in paths {
            entries.extend(entries_from_file(path, FontOrigin::Imported)?);
            if entries.len() > MAX_FACES {
                return Err(CatalogError::TooManyFaces { maximum: MAX_FACES });
            }
        }
        Ok(Self::new(entries))
    }

    /// Admit one current immutable face without writing an intermediate font file.
    /// Call on a worker: hashing and font metadata parsing are bounded but not free.
    pub fn from_embedded(
        bytes: Arc<Vec<u8>>,
        face_index: u32,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, CatalogError> {
        let cancelled = || cancel.load(std::sync::atomic::Ordering::Acquire);
        scan_checkpoint(&cancelled)?;
        let path = PathBuf::from("embedded current font");
        if bytes.len() as u64 > MAX_ADOPT_BYTES {
            return Err(CatalogError::AdoptionTooLarge {
                path,
                maximum: MAX_ADOPT_BYTES,
            });
        }
        FontRef::from_index(&bytes, face_index).map_err(|_| CatalogError::InvalidFaceIndex {
            path: path.clone(),
            face_index,
        })?;
        let mut hasher = Sha256::new();
        for chunk in bytes.chunks(65536) {
            scan_checkpoint(&cancelled)?;
            hasher.update(chunk);
        }
        let digest = hasher.finalize().into();
        let mut database = fontdb::Database::new();
        database.load_font_source(fontdb::Source::Binary(bytes.clone()));
        scan_checkpoint(&cancelled)?;
        let face = database
            .faces()
            .find(|face| face.index == face_index)
            .ok_or_else(|| CatalogError::InvalidFaceIndex {
                path: path.clone(),
                face_index,
            })?;
        let mut entry = entry_from_face(face, path, FontOrigin::Imported, digest);
        entry.source = FontSource::Embedded(bytes);
        Ok(Self::new(vec![entry]))
    }

    pub fn entries(&self) -> &[FontEntry] {
        &self.entries
    }

    pub fn entry(&self, index: usize) -> Option<&FontEntry> {
        self.entries.get(index)
    }

    /// Combines independently scanned catalogs without rescanning or changing physical IDs.
    pub fn merge(catalogs: impl IntoIterator<Item = FontCatalog>) -> Self {
        Self::new(
            catalogs
                .into_iter()
                .flat_map(|catalog| catalog.entries)
                .collect(),
        )
    }

    pub fn merged(&self, other: FontCatalog) -> Self {
        Self::new(self.entries.iter().cloned().chain(other.entries).collect())
    }

    pub fn load(&self, id: FontId) -> Result<LoadedFace, CatalogError> {
        self.load_cancellable(id, &std::sync::atomic::AtomicBool::new(false))
    }

    pub fn load_cancellable(
        &self,
        id: FontId,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<LoadedFace, CatalogError> {
        let cancelled = || cancel.load(std::sync::atomic::Ordering::Acquire);
        scan_checkpoint(&cancelled)?;
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or(CatalogError::UnknownFont(id))?;
        let bytes = match &entry.source {
            FontSource::Embedded(bytes) => Arc::clone(bytes),
            FontSource::BundledRoboto => {
                Arc::new(include_bytes!("../assets/fonts/text/Roboto-Regular.ttf").to_vec())
            }
            FontSource::BundledRobotoBold => {
                Arc::new(include_bytes!("../assets/fonts/text/Roboto-Bold.ttf").to_vec())
            }
            FontSource::File { path, .. } => {
                let length = file_length(path)?;
                if length > MAX_ADOPT_BYTES {
                    return Err(CatalogError::AdoptionTooLarge {
                        path: path.clone(),
                        maximum: MAX_ADOPT_BYTES,
                    });
                }
                Arc::new(read_file_cancellable(path, &cancelled)?)
            }
        };
        FontRef::from_index(&bytes, entry.face_index).map_err(|_| {
            CatalogError::InvalidFaceIndex {
                path: source_path(entry),
                face_index: entry.face_index,
            }
        })?;
        if id_for_bytes(&bytes, entry.face_index) != entry.id {
            return Err(CatalogError::InvalidFont {
                path: source_path(entry),
            });
        }
        scan_checkpoint(&cancelled)?;
        Ok(LoadedFace {
            id,
            bytes,
            face_index: entry.face_index,
        })
    }

    /// Checks physical cmap coverage. No fallback face is consulted or substituted.
    pub fn compatibility(&self, id: FontId, text: &str) -> Result<Compatibility, CatalogError> {
        let text_hash: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        if let Some(cached) = self
            .compatibility_cache
            .lock()
            .map_err(|_| CatalogError::CachePoisoned)?
            .get(&(id, text_hash))
            .cloned()
        {
            return Ok(cached);
        }
        if let Some(coverage) = self
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.coverage.as_deref())
        {
            return Ok(Compatibility {
                id,
                missing_characters: text
                    .chars()
                    .filter(|character| !character.is_control())
                    .filter(|character| !coverage.contains(*character))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            });
        }
        let loaded = self.load(id)?;
        let font = FontRef::from_index(&loaded.bytes, loaded.face_index).map_err(|_| {
            CatalogError::InvalidFaceIndex {
                path: self
                    .entries
                    .iter()
                    .find(|entry| entry.id == id)
                    .map(source_path)
                    .unwrap_or_default(),
                face_index: loaded.face_index,
            }
        })?;
        let charmap = font.charmap();
        let missing_characters = text
            .chars()
            .filter(|character| !character.is_control())
            .filter(|character| charmap.map(*character).is_none())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let result = Compatibility {
            id,
            missing_characters,
        };
        self.compatibility_cache
            .lock()
            .map_err(|_| CatalogError::CachePoisoned)?
            .insert((id, text_hash), result.clone());
        Ok(result)
    }

    /// Returns catalog results in stable display order. Compatibility filtering is enabled by
    /// default at the UI boundary; passing `false` keeps incompatible rows with diagnostics.
    pub fn filter(
        &self,
        text: &str,
        only_compatible: bool,
    ) -> Result<Vec<Compatibility>, CatalogError> {
        let mut results = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let compatibility = self.compatibility(entry.id, text)?;
            if !only_compatible || compatibility.compatible() {
                results.push(compatibility);
            }
        }
        Ok(results)
    }

    /// The installed fonts, read once per run and shared. A read starts when
    /// asked for if none is current: the first caller waits for it, as does
    /// anyone arriving meanwhile. Cancelling stops only the caller's wait.
    pub fn installed_report(
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<ScanReport, CatalogError> {
        installed::SHARED.report(cancel, system_font_directories, |directories| {
            scan_directories(directories, FontOrigin::System)
        })
    }

    /// Read the installed fonts in the background, so that they are ready when
    /// a font list is first opened.
    pub fn prepare_installed() {
        std::thread::spawn(|| {
            // A failure is reported to whoever asks next.
            let _ = Self::installed_report(&std::sync::atomic::AtomicBool::new(false));
        });
    }

    fn new(mut entries: Vec<FontEntry>) -> Self {
        entries.sort_by(|first, second| {
            first
                .family
                .to_lowercase()
                .cmp(&second.family.to_lowercase())
                .then_with(|| first.style_name.cmp(&second.style_name))
                .then_with(|| first.id.cmp(&second.id))
                .then_with(|| {
                    (!matches!(first.source, FontSource::Embedded(_)))
                        .cmp(&(!matches!(second.source, FontSource::Embedded(_))))
                })
        });
        entries.dedup_by_key(|entry| entry.id);
        Self {
            entries,
            compatibility_cache: Mutex::new(HashMap::new()),
        }
    }
}

fn scan_directories(
    directories: &[PathBuf],
    origin: FontOrigin,
) -> Result<ScanReport, CatalogError> {
    scan_directories_cancellable(directories, origin, &|| false)
}

fn scan_checkpoint(cancelled: &dyn Fn() -> bool) -> Result<(), CatalogError> {
    if cancelled() {
        Err(CatalogError::Cancelled)
    } else {
        Ok(())
    }
}

fn scan_directories_cancellable(
    directories: &[PathBuf],
    origin: FontOrigin,
    cancelled: &dyn Fn() -> bool,
) -> Result<ScanReport, CatalogError> {
    use std::collections::VecDeque;
    scan_checkpoint(cancelled)?;
    let mut skipped_paths = BTreeSet::new();
    let mut skipped_count = 0;
    let mut skipped = Vec::new();
    let mut roots = Vec::new();
    for directory in directories {
        scan_checkpoint(cancelled)?;
        match std::fs::canonicalize(directory) {
            Ok(path) if path.is_dir() => roots.push(path),
            Ok(_) => record_skip(
                directory,
                "configured font root is not a directory".into(),
                &mut skipped_paths,
                &mut skipped_count,
                &mut skipped,
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => record_skip(
                directory,
                error.to_string(),
                &mut skipped_paths,
                &mut skipped_count,
                &mut skipped,
            ),
        }
    }
    let mut queue: VecDeque<_> = roots.iter().cloned().collect();
    let mut visited = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut entries = Vec::new();
    let mut walked = 0;
    while let Some(directory) = queue.pop_front() {
        scan_checkpoint(cancelled)?;
        if !visited.insert(directory.clone()) {
            continue;
        }
        let children = match std::fs::read_dir(&directory) {
            Ok(children) => children,
            Err(error) => {
                record_skip(
                    &directory,
                    error.to_string(),
                    &mut skipped_paths,
                    &mut skipped_count,
                    &mut skipped,
                );
                continue;
            }
        };
        for child in children {
            scan_checkpoint(cancelled)?;
            walked += 1;
            if walked > MAX_FACES * 4 {
                return Err(CatalogError::TraversalLimit);
            }
            let child = match child {
                Ok(child) => child,
                Err(error) => {
                    record_skip(
                        &directory,
                        error.to_string(),
                        &mut skipped_paths,
                        &mut skipped_count,
                        &mut skipped,
                    );
                    continue;
                }
            };
            let original = child.path();
            let path = match std::fs::canonicalize(&original) {
                Ok(path) => path,
                Err(error) => {
                    record_skip(
                        &original,
                        error.to_string(),
                        &mut skipped_paths,
                        &mut skipped_count,
                        &mut skipped,
                    );
                    continue;
                }
            };
            if !roots.iter().any(|root| path.starts_with(root)) {
                record_skip(
                    &original,
                    "symbolic link leaves the configured font roots".into(),
                    &mut skipped_paths,
                    &mut skipped_count,
                    &mut skipped,
                );
                continue;
            }
            if path.is_dir() {
                queue.push_back(path);
                continue;
            }
            let supported = original
                .extension()
                .and_then(|v| v.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "ttf" | "otf" | "ttc" | "otc"
                    )
                });
            if !supported || !files.insert(path.clone()) {
                continue;
            }
            match entries_from_file_cancellable(&path, origin, cancelled) {
                Ok(admitted) => entries.extend(admitted),
                Err(CatalogError::Cancelled) => return Err(CatalogError::Cancelled),
                Err(error) => record_skip(
                    &path,
                    error.to_string(),
                    &mut skipped_paths,
                    &mut skipped_count,
                    &mut skipped,
                ),
            }
            if entries.len() > MAX_FACES {
                return Err(CatalogError::TooManyFaces { maximum: MAX_FACES });
            }
        }
    }
    scan_checkpoint(cancelled)?;
    Ok(ScanReport {
        catalog: FontCatalog::new(entries),
        skipped_count,
        skipped,
    })
}

fn record_skip(
    path: &Path,
    reason: String,
    seen: &mut BTreeSet<PathBuf>,
    count: &mut usize,
    samples: &mut Vec<ScanSkip>,
) {
    if !seen.insert(path.to_path_buf()) {
        return;
    }
    *count = count.saturating_add(1);
    if samples.len() < MAX_REPORTED_SKIPS {
        samples.push(ScanSkip {
            path: path.to_path_buf(),
            reason,
        });
    }
}

fn entries_from_file(path: &Path, origin: FontOrigin) -> Result<Vec<FontEntry>, CatalogError> {
    entries_from_file_cancellable(path, origin, &|| false)
}

fn entries_from_file_cancellable(
    path: &Path,
    origin: FontOrigin,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<FontEntry>, CatalogError> {
    scan_checkpoint(cancelled)?;
    let length = file_length(path)?;
    if length > MAX_SCAN_BYTES {
        return Err(CatalogError::FileTooLarge {
            path: path.into(),
            maximum: MAX_SCAN_BYTES,
        });
    }
    if length > MAX_ADOPT_BYTES {
        return Err(CatalogError::AdoptionTooLarge {
            path: path.into(),
            maximum: MAX_ADOPT_BYTES,
        });
    }
    let bytes = read_file_cancellable(path, cancelled)?;
    let mut hasher = Sha256::new();
    for chunk in bytes.chunks(65536) {
        scan_checkpoint(cancelled)?;
        hasher.update(chunk)
    }
    let digest = hasher.finalize().into();
    let bytes = Arc::new(bytes);
    let mut database = fontdb::Database::new();
    database.load_font_source(fontdb::Source::Binary(bytes.clone()));
    scan_checkpoint(cancelled)?;
    let entries: Vec<_> = database
        .faces()
        .map(|face| {
            let mut entry = entry_from_face(face, path.into(), origin, digest);
            if origin == FontOrigin::System {
                entry.coverage = FontRef::from_index(&bytes, face.index)
                    .ok()
                    .and_then(|font| Coverage::of(&font))
                    .map(Arc::new);
            }
            entry
        })
        .collect();
    if entries.is_empty() {
        return Err(CatalogError::InvalidFont { path: path.into() });
    }
    Ok(entries)
}

fn entry_from_face(
    face: &fontdb::FaceInfo,
    path: PathBuf,
    origin: FontOrigin,
    digest: [u8; 32],
) -> FontEntry {
    let family = face
        .families
        .first()
        .map(|(name, _)| name.clone())
        .unwrap_or_else(|| face.post_script_name.clone());
    let style = match face.style {
        fontdb::Style::Normal => FontStyle::Normal,
        fontdb::Style::Italic => FontStyle::Italic,
        fontdb::Style::Oblique => FontStyle::Oblique,
    };
    let style_name = match style {
        FontStyle::Normal => weight_name(face.weight.0),
        FontStyle::Italic => format!("{} Italic", weight_name(face.weight.0)),
        FontStyle::Oblique => format!("{} Oblique", weight_name(face.weight.0)),
    };
    FontEntry {
        id: FontId {
            digest,
            face_index: face.index,
        },
        family,
        style_name,
        style,
        weight: face.weight.0,
        stretch: format!("{:?}", face.stretch),
        monospaced: face.monospaced,
        source: FontSource::File { path, origin },
        face_index: face.index,
        coverage: None,
    }
}

fn weight_name(weight: u16) -> String {
    match weight {
        100 => "Thin".into(),
        200 => "Extra Light".into(),
        300 => "Light".into(),
        400 => "Regular".into(),
        500 => "Medium".into(),
        600 => "Semi Bold".into(),
        700 => "Bold".into(),
        800 => "Extra Bold".into(),
        900 => "Black".into(),
        other => format!("Weight {other}"),
    }
}

fn id_for_bytes(bytes: &[u8], face_index: u32) -> FontId {
    FontId {
        digest: Sha256::digest(bytes).into(),
        face_index,
    }
}

fn file_length(path: &Path) -> Result<u64, CatalogError> {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .map_err(|error| CatalogError::Io {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })
}

fn read_file_cancellable(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>, CatalogError> {
    scan_checkpoint(cancelled)?;
    let mut file = File::open(path).map_err(|error| CatalogError::Io {
        path: path.into(),
        reason: error.to_string(),
    })?;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        scan_checkpoint(cancelled)?;
        let count = file.read(&mut buffer).map_err(|error| CatalogError::Io {
            path: path.into(),
            reason: error.to_string(),
        })?;
        if count == 0 {
            break;
        }
        if bytes.len() as u64 + count as u64 > MAX_ADOPT_BYTES {
            return Err(CatalogError::AdoptionTooLarge {
                path: path.into(),
                maximum: MAX_ADOPT_BYTES,
            });
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    scan_checkpoint(cancelled)?;
    Ok(bytes)
}

fn source_path(entry: &FontEntry) -> PathBuf {
    match &entry.source {
        FontSource::File { path, .. } => path.clone(),
        FontSource::Embedded(_) => PathBuf::from("embedded current font"),
        FontSource::BundledRoboto => PathBuf::from("assets/fonts/text/Roboto-Regular.ttf"),
        FontSource::BundledRobotoBold => PathBuf::from("assets/fonts/text/Roboto-Bold.ttf"),
    }
}

mod installed {
    use super::{CatalogError, FontCatalog, ScanReport};
    use std::{
        path::{Path, PathBuf},
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Condvar, Mutex,
        },
        time::{Duration, SystemTime},
    };

    /// What changes when fonts are added, removed or renamed.
    type Stamp = Vec<(PathBuf, Option<SystemTime>)>;

    #[derive(Default)]
    struct State {
        reading: bool,
        ready: Option<(Stamp, Result<Arc<ScanReport>, String>)>,
    }

    pub(super) struct Shared {
        state: Mutex<State>,
        finished: Condvar,
    }

    pub(super) static SHARED: Shared = Shared::new();

    fn stamp(roots: &[PathBuf]) -> Stamp {
        let mut found = Vec::new();
        let mut pending: Vec<(PathBuf, u8)> = roots.iter().map(|root| (root.clone(), 0)).collect();
        while let Some((directory, depth)) = pending.pop() {
            let modified = std::fs::metadata(&directory)
                .and_then(|data| data.modified())
                .ok();
            if let Ok(children) = std::fs::read_dir(&directory) {
                // Symbolic links are not followed here; the scan checks them.
                pending.extend(
                    children
                        .flatten()
                        .filter(|child| {
                            depth < 8 && child.file_type().is_ok_and(|kind| kind.is_dir())
                        })
                        .map(|child| (child.path(), depth + 1)),
                );
            }
            found.push((directory, modified));
        }
        found.sort();
        found
    }

    fn copy(report: &ScanReport) -> ScanReport {
        ScanReport {
            catalog: FontCatalog::new(report.catalog.entries().to_vec()),
            skipped_count: report.skipped_count,
            skipped: report.skipped.clone(),
        }
    }

    fn unavailable(reason: String) -> CatalogError {
        CatalogError::Io {
            path: Path::new("installed fonts").to_path_buf(),
            reason,
        }
    }

    impl Shared {
        pub(super) const fn new() -> Self {
            Self {
                state: Mutex::new(State {
                    reading: false,
                    ready: None,
                }),
                finished: Condvar::new(),
            }
        }

        pub(super) fn report(
            &'static self,
            cancel: &AtomicBool,
            roots: impl FnOnce() -> Vec<PathBuf>,
            read: impl FnOnce(&[PathBuf]) -> Result<ScanReport, CatalogError> + Send + 'static,
        ) -> Result<ScanReport, CatalogError> {
            let roots = roots();
            let current = stamp(&roots);
            let mut read = Some(read);
            let mut state = self.state.lock().map_err(|_| CatalogError::CachePoisoned)?;
            loop {
                if cancel.load(Ordering::Acquire) {
                    return Err(CatalogError::Cancelled);
                }
                if let Some((stamp, result)) = &state.ready {
                    // After its own read, a caller takes whatever is newest.
                    if *stamp == current || (read.is_none() && !state.reading) {
                        return match result {
                            Ok(report) => Ok(copy(report)),
                            Err(reason) => Err(unavailable(reason.clone())),
                        };
                    }
                }
                if !state.reading {
                    if let Some(read) = read.take() {
                        state.reading = true;
                        let (roots, stamp) = (roots.clone(), current.clone());
                        // Its own thread: no caller's cancellation can stop a
                        // read that others are waiting for.
                        std::thread::spawn(move || {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    read(&roots)
                                }))
                                .map_err(|_| "Font reading stopped unexpectedly".to_owned())
                                .and_then(|result| result.map_err(|error| error.to_string()))
                                .map(Arc::new);
                            if let Ok(mut state) = self.state.lock() {
                                state.reading = false;
                                state.ready = Some((stamp, result));
                            }
                            self.finished.notify_all();
                        });
                    }
                }
                state = self
                    .finished
                    .wait_timeout(state, Duration::from_millis(30))
                    .map_err(|_| CatalogError::CachePoisoned)?
                    .0;
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::AtomicUsize;

        #[test]
        fn one_read_serves_every_caller_until_the_folders_change() {
            static SHARED: Shared = Shared::new();
            static READS: AtomicUsize = AtomicUsize::new(0);
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path().to_path_buf();
            let read = |_: &[PathBuf]| {
                READS.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(60));
                Ok(ScanReport {
                    catalog: FontCatalog::bundled()?,
                    skipped_count: 0,
                    skipped: Vec::new(),
                })
            };
            let ask =
                |cancel: bool| SHARED.report(&AtomicBool::new(cancel), || vec![root.clone()], read);
            // A cancelled caller leaves without stopping anyone else.
            assert!(matches!(ask(true), Err(CatalogError::Cancelled)));
            std::thread::scope(|scope| {
                let waiting: Vec<_> = (0..4).map(|_| scope.spawn(|| ask(false))).collect();
                for caller in waiting {
                    assert_eq!(caller.join().unwrap().unwrap().catalog.entries().len(), 2);
                }
            });
            assert_eq!(ask(false).unwrap().catalog.entries().len(), 2);
            assert_eq!(READS.load(Ordering::SeqCst), 1);
            std::thread::sleep(Duration::from_millis(20));
            std::fs::create_dir(folder.path().join("added")).unwrap();
            ask(false).unwrap();
            assert_eq!(READS.load(Ordering::SeqCst), 2);
        }
    }
}

fn system_font_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    #[cfg(target_os = "macos")]
    {
        directories.push(PathBuf::from("/System/Library/Fonts"));
        directories.push(PathBuf::from("/Library/Fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            directories.push(PathBuf::from(home).join("Library/Fonts"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var_os("SYSTEMROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        directories.push(root.join("Fonts"));
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let profile = PathBuf::from(profile);
            directories.push(profile.join(r"AppData\Local\Microsoft\Windows\Fonts"));
            directories.push(profile.join(r"AppData\Roaming\Microsoft\Windows\Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        directories.push(PathBuf::from("/usr/share/fonts"));
        directories.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            directories.push(home.join(".fonts"));
            directories.push(home.join(".local/share/fonts"));
        }
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            directories.push(PathBuf::from(data_home).join("fonts"));
        }
    }
    directories
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noted_characters_match_the_font_and_answer_without_its_file() {
        let bytes = include_bytes!("../assets/fonts/text/Roboto-Regular.ttf");
        let font = FontRef::from_index(bytes, 0).unwrap();
        let coverage = Coverage::of(&font).unwrap();
        let charmap = font.charmap();
        for character in (0..0x3000).filter_map(char::from_u32) {
            assert_eq!(
                coverage.contains(character),
                charmap.map(character).is_some(),
                "{character:?}"
            );
        }
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("copy.ttf");
        std::fs::write(&path, bytes).unwrap();
        let read = scan_directories(&[folder.path().to_path_buf()], FontOrigin::System).unwrap();
        let id = read.catalog.entries()[0].id;
        // Imported files keep checking the file itself.
        let imported = FontCatalog::from_files(std::slice::from_ref(&path)).unwrap();
        assert!(imported.entries()[0].coverage.is_none());
        std::fs::remove_file(path).unwrap();
        let text = "Aè\u{e000}";
        assert_eq!(
            read.catalog
                .compatibility(id, text)
                .unwrap()
                .missing_characters,
            vec!['\u{e000}']
        );
        let batch = read
            .catalog
            .compatibility_batch(&[id], text, &Default::default())
            .unwrap();
        assert_eq!(
            batch[0].1.as_ref().unwrap().missing_characters,
            vec!['\u{e000}']
        );
        assert!(imported
            .compatibility(imported.entries()[0].id, text)
            .is_err());
    }

    #[test]
    fn bundled_styles_load_distinct_real_faces_without_disk_files() {
        let catalog = FontCatalog::bundled().unwrap();
        assert_eq!(catalog.entries().len(), 2);
        let regular = catalog.entries().iter().find(|e| e.weight == 400).unwrap();
        let bold = catalog.entries().iter().find(|e| e.weight == 700).unwrap();
        assert_eq!(regular.style_name, "Regular");
        assert_eq!(bold.style_name, "Bold");
        assert_ne!(regular.id, bold.id);
        assert_eq!(
            catalog.load(regular.id).unwrap().bytes.as_slice(),
            include_bytes!("../assets/fonts/text/Roboto-Regular.ttf")
        );
        assert_eq!(
            catalog.load(bold.id).unwrap().bytes.as_slice(),
            include_bytes!("../assets/fonts/text/Roboto-Bold.ttf")
        );
        assert!(matches!(
            catalog.load_cancellable(bold.id, &std::sync::atomic::AtomicBool::new(true)),
            Err(CatalogError::Cancelled)
        ));
    }

    #[test]
    fn embedded_face_survives_disk_catalog_merge_without_a_file_dependency() {
        let bytes = Arc::new(include_bytes!("../assets/fonts/text/Roboto-Bold.ttf").to_vec());
        let catalog = FontCatalog::from_embedded(
            bytes.clone(),
            0,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let id = catalog.entries()[0].id;
        let disk = FontCatalog::from_files(&[
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/text/Roboto-Bold.ttf")
        ])
        .unwrap();
        for merged in [
            catalog.merged(disk),
            FontCatalog::bundled().unwrap().merged(
                FontCatalog::from_embedded(
                    bytes.clone(),
                    0,
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .unwrap(),
            ),
        ] {
            let loaded = merged.load(id).unwrap();
            assert!(Arc::ptr_eq(&loaded.bytes, &bytes));
            assert_eq!(loaded.face_index, 0);
            assert_eq!(
                merged
                    .entries()
                    .iter()
                    .filter(|entry| entry.id == id)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn embedded_admission_refuses_invalid_index_oversize_and_cancellation() {
        let bytes = Arc::new(include_bytes!("../assets/fonts/text/Roboto-Bold.ttf").to_vec());
        let no = std::sync::atomic::AtomicBool::new(false);
        assert!(matches!(
            FontCatalog::from_embedded(bytes.clone(), 999, &no),
            Err(CatalogError::InvalidFaceIndex { .. })
        ));
        assert!(matches!(
            FontCatalog::from_embedded(Arc::new(vec![0; MAX_ADOPT_BYTES as usize + 1]), 0, &no),
            Err(CatalogError::AdoptionTooLarge { .. })
        ));
        assert!(matches!(
            FontCatalog::from_embedded(bytes, 0, &std::sync::atomic::AtomicBool::new(true)),
            Err(CatalogError::Cancelled)
        ));
    }

    fn fixture_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/text/Roboto-Regular.ttf")
    }

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("sparkline-font-{name}-{}", std::process::id()))
    }

    #[test]
    fn bundled_face_loads_physical_bytes_with_stable_identity() {
        let first = FontCatalog::bundled().unwrap();
        let second = FontCatalog::bundled().unwrap();
        assert_eq!(first.entries()[0].id, second.entries()[0].id);
        let regular = first
            .entries()
            .iter()
            .find(|entry| entry.weight == 400)
            .unwrap();
        let loaded = first.load(regular.id).unwrap();
        assert_eq!(loaded.face_index, 0);
        assert_eq!(
            loaded.bytes.as_slice(),
            include_bytes!("../assets/fonts/text/Roboto-Regular.ttf")
        );
    }

    #[test]
    fn unicode_coverage_reports_missing_without_fallback() {
        let catalog = FontCatalog::bundled().unwrap();
        let id = catalog.entries()[0].id;
        assert!(catalog.compatibility(id, "Caffè già").unwrap().compatible());
        let result = catalog.compatibility(id, "Latin 🦀").unwrap();
        assert_eq!(result.missing_characters, vec!['🦀']);
        assert!(catalog.filter("Latin 🦀", true).unwrap().is_empty());
    }

    #[test]
    fn corrupt_explicit_font_is_rejected() {
        let path = temp_path("corrupt.ttf");
        std::fs::write(&path, b"not a font").unwrap();
        let result = FontCatalog::from_files(std::slice::from_ref(&path));
        let _ = std::fs::remove_file(&path);
        assert!(matches!(result, Err(CatalogError::InvalidFont { .. })));
    }

    #[test]
    fn collection_face_index_is_loaded_and_wrong_index_is_rejected() {
        let source = std::fs::read(fixture_path()).unwrap();
        let collection = one_face_collection(&source);
        let path = temp_path("collection.ttc");
        std::fs::write(&path, collection).unwrap();
        let catalog = FontCatalog::from_files(std::slice::from_ref(&path)).unwrap();
        assert_eq!(catalog.entries().len(), 1);
        assert_eq!(catalog.entries()[0].face_index, 0);
        assert!(catalog.load(catalog.entries()[0].id).is_ok());
        assert!(FontRef::from_index(&std::fs::read(&path).unwrap(), 1).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn explicit_font_above_adoption_limit_is_rejected_before_parsing() {
        let path = temp_path("over-adoption.ttf");
        let file = File::create(&path).unwrap();
        file.set_len(MAX_ADOPT_BYTES + 1).unwrap();

        let result = FontCatalog::from_files(std::slice::from_ref(&path));

        let _ = std::fs::remove_file(&path);
        assert!(matches!(
            result,
            Err(CatalogError::AdoptionTooLarge { maximum, .. }) if maximum == MAX_ADOPT_BYTES
        ));
    }

    #[test]
    fn scan_skip_samples_are_bounded_and_count_unique_files() {
        let mut seen = BTreeSet::new();
        let mut count = 0;
        let mut samples = Vec::new();
        for index in 0..(MAX_REPORTED_SKIPS + 4) {
            let path = PathBuf::from(format!("font-{index}.ttc"));
            record_skip(
                &path,
                "over budget".into(),
                &mut seen,
                &mut count,
                &mut samples,
            );
            record_skip(
                &path,
                "duplicate face".into(),
                &mut seen,
                &mut count,
                &mut samples,
            );
        }
        assert_eq!(count, MAX_REPORTED_SKIPS + 4);
        assert_eq!(samples.len(), MAX_REPORTED_SKIPS);
    }

    #[test]
    fn directory_scan_keeps_usable_face_and_reports_oversized_collection() {
        let directory = temp_path("scan-report");
        std::fs::create_dir_all(&directory).unwrap();
        let usable = directory.join("usable.ttf");
        let oversized = directory.join("oversized.ttf");
        std::fs::copy(fixture_path(), &usable).unwrap();
        std::fs::copy(fixture_path(), &oversized).unwrap();
        File::options()
            .write(true)
            .open(&oversized)
            .unwrap()
            .set_len(MAX_ADOPT_BYTES + 1)
            .unwrap();

        let report =
            scan_directories(std::slice::from_ref(&directory), FontOrigin::System).unwrap();

        assert!(!report.catalog.entries().is_empty());
        assert_eq!(report.skipped_count, 1);
        assert_eq!(
            report.skipped[0].path,
            std::fs::canonicalize(&oversized).unwrap()
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn cancellable_scan_keeps_nested_faces_and_rejects_canonical_escape() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let font = nested.join("usable.ttf");
        std::fs::copy(fixture_path(), &font).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let external = outside.path().join("external.ttf");
        std::fs::copy(fixture_path(), &external).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path(), nested.join("loop")).unwrap();
            std::os::unix::fs::symlink(&external, root.path().join("escape.ttf")).unwrap();
        }
        let report =
            scan_directories_cancellable(&[root.path().into()], FontOrigin::System, &|| false)
                .unwrap();
        assert_eq!(report.catalog.entries().len(), 1);
        assert_eq!(report.catalog.entries()[0].family, "Roboto");
        let entry = &report.catalog.entries()[0];
        let loaded = report.catalog.load(entry.id).unwrap();
        assert_eq!(
            loaded.bytes.as_slice(),
            std::fs::read(fixture_path()).unwrap().as_slice()
        );
        #[cfg(unix)]
        {
            assert_eq!(report.skipped_count, 1);
            assert!(report.skipped[0].reason.contains("leaves"));
        }
        std::fs::write(&font, b"changed").unwrap();
        assert!(report.catalog.load(entry.id).is_err());
    }

    #[test]
    fn cancellation_during_chunk_reads_discards_catalog_without_sleep_or_partial_result() {
        let root = tempfile::tempdir().unwrap();
        std::fs::copy(fixture_path(), root.path().join("font.ttf")).unwrap();
        assert!(matches!(
            scan_directories_cancellable(&[root.path().into()], FontOrigin::System, &|| true),
            Err(CatalogError::Cancelled)
        ));
        let checkpoints = std::cell::Cell::new(0);
        let result =
            scan_directories_cancellable(&[root.path().into()], FontOrigin::System, &|| {
                let value = checkpoints.get() + 1;
                checkpoints.set(value);
                value >= 8
            });
        assert!(matches!(result, Err(CatalogError::Cancelled)));
        assert_eq!(checkpoints.get(), 8);
    }

    #[test]
    fn non_directory_roots_are_reported_without_guessing_a_catalog() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("not-a-directory");
        std::fs::write(&file, b"not a font root").unwrap();
        let report = scan_directories_cancellable(&[file], FontOrigin::System, &|| false).unwrap();
        assert!(report.catalog.entries().is_empty());
        assert_eq!(report.skipped_count, 1);
        assert!(report.skipped[0].reason.contains("not a directory"));
    }

    fn one_face_collection(font: &[u8]) -> Vec<u8> {
        let mut collection = Vec::with_capacity(font.len() + 16);
        collection.extend_from_slice(b"ttcf");
        collection.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        collection.extend_from_slice(&1_u32.to_be_bytes());
        collection.extend_from_slice(&16_u32.to_be_bytes());
        collection.extend_from_slice(font);
        let table_count = u16::from_be_bytes([collection[20], collection[21]]) as usize;
        for table in 0..table_count {
            let offset_position = 16 + 12 + table * 16 + 8;
            let old = u32::from_be_bytes(
                collection[offset_position..offset_position + 4]
                    .try_into()
                    .unwrap(),
            );
            collection[offset_position..offset_position + 4]
                .copy_from_slice(&(old + 16).to_be_bytes());
        }
        collection
    }
}
