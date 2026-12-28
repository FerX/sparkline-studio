//! Bounded, content-addressed project container persistence.
//!
//! These functions perform blocking I/O and compression. Application callers must
//! invoke them on a worker and revision-check the returned snapshot before adoption.

use crate::{
    document::{ContentSource, Document, TextSource, CURRENT_VERSION},
    geometry::Geometry,
    image_tools::{MAX_EMBEDDED_ASSET_BYTES, MAX_SOURCE_PIXELS},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub const CONTAINER_VERSION: u32 = 5;
const MAGIC: &[u8; 8] = b"SPARKPK5";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CONTAINER_BYTES: u64 = 384 * 1024 * 1024;
const MAX_ASSETS: usize = 20_000;
const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;
const IO_CHUNK: usize = 64 * 1024;

#[cfg(test)]
thread_local! {
    static FAIL_CONTAINER_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectFormat {
    Container5,
    Container5Legacy(u32),
    LegacyJson(u32),
}

/// Inert, versioned presentation data. Never used to interpret artwork or output.
pub type Metadata = BTreeMap<String, serde_json::Value>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSource {
    /// Exact on-disk bytes, independent of normalization or view metadata.
    pub(crate) disk_sha256: [u8; 32],
    pub metadata: Metadata,
    pub path: PathBuf,
    pub format: ProjectFormat,
}

pub(crate) struct DiskBaseline {
    path: PathBuf,
    digest: [u8; 32],
}

impl ProjectSource {
    pub(crate) fn baseline(&self) -> DiskBaseline {
        DiskBaseline {
            path: self.path.clone(),
            digest: self.disk_sha256,
        }
    }

    pub fn requires_save_as(&self) -> bool {
        !matches!(self.format, ProjectFormat::Container5)
    }
}

#[derive(Clone, Debug)]
pub struct LoadedProject {
    pub document: Document,
    pub source: ProjectSource,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SaveReceipt {
    pub source: ProjectSource,
    /// Canonical current-schema snapshot reproduced from the written container.
    /// UI callers adopt this only after their revision/freshness check succeeds.
    pub document: Document,
    pub manifest_bytes: u64,
    pub stored_asset_bytes: u64,
    pub expanded_asset_bytes: u64,
    pub unique_assets: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AssetKind {
    RgbaPng,
    FontRaw,
}

impl AssetKind {
    fn tag(self) -> u8 {
        match self {
            Self::RgbaPng => 1,
            Self::FontRaw => 2,
        }
    }

    fn from_tag(value: u8) -> Result<Self, String> {
        match value {
            1 => Ok(Self::RgbaPng),
            2 => Ok(Self::FontRaw),
            _ => Err("Project contains an unsupported asset type".into()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case", tag = "slot")]
enum AssetSlot {
    GeometryImage { object_id: u64 },
    ContentImageOriginal { object_id: u64 },
    ContentTextFont { object_id: u64 },
    ContentTextOnPathFont { object_id: u64 },
    EffectSourceTextFont { object_id: u64 },
    EffectNestedTextFont { object_id: u64 },
    EffectNestedTextOnPathFont { object_id: u64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AssetBinding {
    asset_id: String,
    location: AssetSlot,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AssetDescriptor {
    id: String,
    kind: AssetKind,
    width: u32,
    height: u32,
    raw_len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    metadata: Metadata,
    container_version: u32,
    document_schema: u32,
    document: Document,
    assets: Vec<AssetDescriptor>,
    bindings: Vec<AssetBinding>,
}

#[derive(Deserialize)]
struct ManifestHeader {
    container_version: u32,
    document_schema: u32,
}

#[derive(Clone)]
struct PendingAsset {
    descriptor: AssetDescriptor,
    bytes: Arc<Vec<u8>>,
}

struct StoredRecord {
    descriptor: AssetDescriptor,
    payload_offset: u64,
    payload_len: u64,
    payload_sha256: [u8; 32],
}

pub fn inspect(path: &Path) -> Result<ProjectFormat, String> {
    let mut file = File::open(path).map_err(|error| format!("Could not open project: {error}"))?;
    let mut prefix = [0u8; 8];
    file.read_exact(&mut prefix)
        .map_err(|error| format!("Could not read project header: {error}"))?;
    if &prefix == MAGIC {
        let manifest_len = u64::from(read_u32(&mut file)?);
        let asset_count = read_u32(&mut file)? as usize;
        if manifest_len > MAX_MANIFEST_BYTES || asset_count > MAX_ASSETS {
            return Err("Project manifest or asset count exceeds its limit".into());
        }
        let mut expected_hash = [0; 32];
        file.read_exact(&mut expected_hash).map_err(io_error)?;
        let mut manifest = vec![0; manifest_len as usize];
        file.read_exact(&mut manifest).map_err(io_error)?;
        if Sha256::digest(&manifest).as_slice() != expected_hash {
            return Err("Project manifest digest does not match its contents".into());
        }
        let header: ManifestHeader = serde_json::from_slice(&manifest)
            .map_err(|error| format!("Project manifest is invalid: {error}"))?;
        if header.container_version != CONTAINER_VERSION
            || !matches!(header.document_schema, 4..=CURRENT_VERSION)
        {
            return Err("Unsupported project container or document schema version".into());
        }
        return Ok(if header.document_schema == CURRENT_VERSION {
            ProjectFormat::Container5
        } else {
            ProjectFormat::Container5Legacy(header.document_schema)
        });
    }
    drop(file);
    let bytes = bounded_read(path, MAX_CONTAINER_BYTES, &AtomicBool::new(false))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        format!("Project is neither a SparkLine container nor valid JSON: {error}")
    })?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or("Legacy project has no valid schema version")?;
    if !(1..=CURRENT_VERSION).contains(&version) {
        return Err("Unsupported legacy project version".into());
    }
    Ok(ProjectFormat::LegacyJson(version))
}

pub(crate) const EXTERNAL_CHANGE: &str =
    "The open project changed on disk. Save a copy under another name.";

fn fingerprint(file: &mut File, cancel: &AtomicBool) -> Result<[u8; 32], String> {
    let mut hash = Sha256::new();
    let mut buffer = [0; IO_CHUNK];
    let mut total = 0u64;
    loop {
        checkpoint(cancel)?;
        let n = file.read(&mut buffer).map_err(io_error)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        total += n as u64;
        if total > MAX_CONTAINER_BYTES {
            return Err("Project exceeds the container size limit".into());
        }
        hash.update(&buffer[..n]);
    }
}

fn check_original(
    target: &Path,
    expected: Option<[u8; 32]>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if let Some(expected) = expected {
        let mut file = File::open(target).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                EXTERNAL_CHANGE.to_owned()
            } else {
                io_error(error)
            }
        })?;
        if fingerprint(&mut file, cancel)? != expected {
            return Err(EXTERNAL_CHANGE.into());
        }
    }
    Ok(())
}

pub fn load(path: &Path, cancel: &AtomicBool) -> Result<LoadedProject, String> {
    checkpoint(cancel)?;
    let mut file = File::open(path).map_err(|error| format!("Could not open project: {error}"))?;
    let mut prefix = [0u8; 8];
    file.read_exact(&mut prefix)
        .map_err(|error| format!("Could not read project header: {error}"))?;
    if &prefix == MAGIC {
        return load_container(path, cancel);
    }
    drop(file);
    let bytes = bounded_read(path, 256 * 1024 * 1024, cancel)?;
    checkpoint(cancel)?;
    let document = Document::load_legacy_bytes(&bytes, absolute_path(path))?;
    checkpoint(cancel)?;
    Ok(LoadedProject {
        source: ProjectSource {
            path: absolute_path(path),
            format: ProjectFormat::LegacyJson(document.version),
            disk_sha256: Sha256::digest(&bytes).into(),
            metadata: Metadata::new(),
        },
        document,
    })
}

pub fn save(
    document: &Document,
    target: &Path,
    source: Option<&ProjectSource>,
    cancel: &AtomicBool,
) -> Result<SaveReceipt, String> {
    stage_save(document, target, source, cancel)?.publish(cancel)
}

/// Verified native container, inert until explicitly published by its owner.
pub(crate) struct StagedProjectSave {
    temporary: PathBuf,
    owner: crate::plan_export::FileReceipt,
    destination: crate::plan_export::DestinationReview,
    receipt: Option<Box<SaveReceipt>>,
    expected: Option<[u8; 32]>,
}
impl Drop for StagedProjectSave {
    fn drop(&mut self) {
        crate::plan_export::remove_owned(&self.temporary, &self.owner);
    }
}
impl StagedProjectSave {
    pub(crate) fn publish(mut self, cancel: &AtomicBool) -> Result<SaveReceipt, String> {
        checkpoint(cancel)?;
        let verified = load_container(&self.temporary, cancel)?;
        let receipt = self.receipt.as_ref().expect("Unpublished receipt");
        if verified.document != receipt.document
            || verified.source.disk_sha256 != receipt.source.disk_sha256
        {
            return Err("Staged project changed before publication".into());
        }
        checkpoint(cancel)?;
        check_original(self.destination.target(), self.expected, cancel)?;
        if !crate::plan_export::still_owned(&self.temporary, &self.owner) {
            return Err("Project staging file was replaced".into());
        }
        self.destination.publish_staged(&self.temporary, cancel)?;
        Ok(*self.receipt.take().expect("A staged save publishes once"))
    }
}

pub(crate) fn review_target(
    target: &Path,
) -> Result<crate::plan_export::DestinationReview, String> {
    crate::plan_export::DestinationReview::capture(absolute_path(target), true)
}

pub(crate) fn stage_save(
    document: &Document,
    target: &Path,
    source: Option<&ProjectSource>,
    cancel: &AtomicBool,
) -> Result<StagedProjectSave, String> {
    checkpoint(cancel)?;
    let destination = review_target(target)?;
    stage_save_reviewed(document, destination, source, cancel)
}

/// AI callers capture this destination with their explicit overwrite intent.
/// Native Save captures the destination before queuing the worker.
/// An older-schema source may be the target: it is replaced only by the
/// verified current-schema container.
pub(crate) fn stage_save_reviewed(
    document: &Document,
    destination: crate::plan_export::DestinationReview,
    source: Option<&ProjectSource>,
    cancel: &AtomicBool,
) -> Result<StagedProjectSave, String> {
    stage_with_metadata(
        document,
        destination,
        source.map(|s| s.metadata.clone()).unwrap_or_default(),
        source.map(ProjectSource::baseline),
        cancel,
    )
}

#[cfg(test)]
pub(crate) fn save_with_metadata(
    document: &Document,
    target: &Path,
    metadata: Metadata,
    baseline: Option<DiskBaseline>,
    cancel: &AtomicBool,
) -> Result<SaveReceipt, String> {
    checkpoint(cancel)?;
    let destination = review_target(target)?;
    stage_with_metadata(document, destination, metadata, baseline, cancel)?.publish(cancel)
}

pub(crate) fn stage_with_metadata(
    document: &Document,
    destination: crate::plan_export::DestinationReview,
    metadata: Metadata,
    baseline: Option<DiskBaseline>,
    cancel: &AtomicBool,
) -> Result<StagedProjectSave, String> {
    checkpoint(cancel)?;
    destination.validate_current()?;
    let target = destination.target();
    let expected = baseline
        .filter(|s| same_path(&s.path, target))
        .map(|s| s.digest);
    check_original(target, expected, cancel)?;
    let canonical = document.canonical_container_copy()?;
    let (mut manifest, assets) = build_manifest(&canonical)?;
    manifest.metadata = metadata;
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|error| error.to_string())?;
    if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("Project manifest exceeds 64 MiB".into());
    }
    checkpoint(cancel)?;
    let temp = temporary_path(target);
    let file = create_container(&temp)?;
    let owner = crate::plan_export::receipt_from_file(&file)?;
    let result =
        write_created_container(file, &manifest_bytes, &assets, cancel).and_then(|written| {
            checkpoint(cancel)?;
            let verified = load_container(&temp, cancel)?;
            if verified.document != canonical || verified.source.metadata != manifest.metadata {
                return Err(
                    "Written project verification did not reproduce the source document".into(),
                );
            }
            checkpoint(cancel)?;
            Ok((written, verified))
        });
    if result.is_err() {
        crate::plan_export::remove_owned(&temp, &owner);
    }
    let ((stored_asset_bytes, expanded_asset_bytes), verified) = result?;
    let receipt = SaveReceipt {
        source: ProjectSource {
            path: absolute_path(target),
            format: ProjectFormat::Container5,
            metadata: verified.source.metadata,
            disk_sha256: verified.source.disk_sha256,
        },
        document: verified.document,
        manifest_bytes: manifest_bytes.len() as u64,
        stored_asset_bytes,
        expanded_asset_bytes,
        unique_assets: assets.len(),
    };
    Ok(StagedProjectSave {
        temporary: temp,
        owner,
        destination,
        receipt: Some(Box::new(receipt)),
        expected,
    })
}

fn build_manifest(document: &Document) -> Result<(Manifest, Vec<PendingAsset>), String> {
    let mut stripped = document.clone();
    let mut assets = BTreeMap::<String, PendingAsset>::new();
    let mut bindings = Vec::new();
    for object in &mut stripped.objects {
        if let Geometry::Image {
            width,
            height,
            rgba,
        } = &mut object.geometry
        {
            add_asset(
                &mut assets,
                &mut bindings,
                AssetKind::RgbaPng,
                *width,
                *height,
                rgba,
                AssetSlot::GeometryImage {
                    object_id: object.id,
                },
            )?;
            *rgba = Arc::new(Vec::new());
        }
        if let Some(content) = object.content_source.as_mut() {
            extract_content_assets(object.id, content, &mut assets, &mut bindings)?;
        }
    }
    if assets.len() > MAX_ASSETS {
        return Err("Project contains too many embedded assets".into());
    }
    let expanded = assets
        .values()
        .try_fold(0u64, |sum, asset| sum.checked_add(asset.descriptor.raw_len))
        .ok_or("Expanded project asset size overflow")?;
    if expanded > MAX_EMBEDDED_ASSET_BYTES {
        return Err("Expanded project assets exceed 256 MiB".into());
    }
    let descriptors = assets
        .values()
        .map(|asset| asset.descriptor.clone())
        .collect();
    Ok((
        Manifest {
            metadata: Metadata::new(),
            container_version: CONTAINER_VERSION,
            document_schema: document.version,
            document: stripped,
            assets: descriptors,
            bindings,
        },
        assets.into_values().collect(),
    ))
}

fn extract_content_assets(
    object_id: u64,
    content: &mut ContentSource,
    assets: &mut BTreeMap<String, PendingAsset>,
    bindings: &mut Vec<AssetBinding>,
) -> Result<(), String> {
    match content {
        ContentSource::Text(text) => extract_font(
            object_id,
            text,
            AssetSlot::ContentTextFont { object_id },
            assets,
            bindings,
        ),
        ContentSource::TextOnPath(source) => extract_font(
            object_id,
            &mut source.text,
            AssetSlot::ContentTextOnPathFont { object_id },
            assets,
            bindings,
        ),
        ContentSource::Image(source) => {
            let image = &mut source.original;
            add_asset(
                assets,
                bindings,
                AssetKind::RgbaPng,
                image.width,
                image.height,
                &image.rgba,
                AssetSlot::ContentImageOriginal { object_id },
            )?;
            image.rgba = Arc::new(Vec::new());
            Ok(())
        }
        ContentSource::Effects(source) => {
            if let Some(text) = source.source_text.as_mut() {
                extract_font(
                    object_id,
                    text,
                    AssetSlot::EffectSourceTextFont { object_id },
                    assets,
                    bindings,
                )?;
            }
            match source.source_content.as_deref_mut() {
                Some(ContentSource::Text(text)) => extract_font(
                    object_id,
                    text,
                    AssetSlot::EffectNestedTextFont { object_id },
                    assets,
                    bindings,
                )?,
                Some(ContentSource::TextOnPath(text)) => extract_font(
                    object_id,
                    &mut text.text,
                    AssetSlot::EffectNestedTextOnPathFont { object_id },
                    assets,
                    bindings,
                )?,
                Some(ContentSource::Effects(_) | ContentSource::Image(_)) => {
                    return Err("Effect source contains a forbidden recursive binary source".into())
                }
                _ => {}
            }
            Ok(())
        }
        ContentSource::Code(_) | ContentSource::Symbol(_) | ContentSource::Drawing(_) => Ok(()),
    }
}

fn extract_font(
    _object_id: u64,
    text: &mut TextSource,
    slot: AssetSlot,
    assets: &mut BTreeMap<String, PendingAsset>,
    bindings: &mut Vec<AssetBinding>,
) -> Result<(), String> {
    add_asset(
        assets,
        bindings,
        AssetKind::FontRaw,
        0,
        0,
        &text.font_data,
        slot,
    )?;
    text.font_data = Arc::new(Vec::new());
    Ok(())
}

fn add_asset(
    assets: &mut BTreeMap<String, PendingAsset>,
    bindings: &mut Vec<AssetBinding>,
    kind: AssetKind,
    width: u32,
    height: u32,
    bytes: &Arc<Vec<u8>>,
    location: AssetSlot,
) -> Result<(), String> {
    validate_raw(kind, width, height, bytes.len())?;
    let id = asset_id(kind, width, height, bytes);
    let descriptor = AssetDescriptor {
        id: id.clone(),
        kind,
        width,
        height,
        raw_len: bytes.len() as u64,
    };
    if let Some(existing) = assets.get(&id) {
        if existing.descriptor != descriptor || existing.bytes.as_slice() != bytes.as_slice() {
            return Err("Embedded asset digest collision".into());
        }
    } else {
        assets.insert(
            id.clone(),
            PendingAsset {
                descriptor,
                bytes: Arc::clone(bytes),
            },
        );
    }
    bindings.push(AssetBinding {
        asset_id: id,
        location,
    });
    Ok(())
}

fn create_container(path: &Path) -> Result<File, String> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("Could not create project temporary file: {error}"))
}

#[cfg(test)]
fn write_container(
    path: &Path,
    manifest: &[u8],
    assets: &[PendingAsset],
    cancel: &AtomicBool,
) -> Result<(u64, u64), String> {
    write_created_container(create_container(path)?, manifest, assets, cancel)
}

fn write_created_container(
    file: File,
    manifest: &[u8],
    assets: &[PendingAsset],
    cancel: &AtomicBool,
) -> Result<(u64, u64), String> {
    let mut file = BufWriter::new(file);
    let counts = write_container_payload(&mut file, manifest, assets, cancel)?;
    let inner = file
        .into_inner()
        .map_err(|error| io_error(error.into_error()))?;
    #[cfg(test)]
    if FAIL_CONTAINER_SYNC.with(|fault| fault.replace(false)) {
        return Err(io_error(io::Error::other(
            "Injected container sync failure",
        )));
    }
    inner.sync_all().map_err(io_error)?;
    Ok(counts)
}

fn write_container_payload<W: Write + Seek>(
    mut file: &mut W,
    manifest: &[u8],
    assets: &[PendingAsset],
    cancel: &AtomicBool,
) -> Result<(u64, u64), String> {
    file.write_all(MAGIC).map_err(io_error)?;
    write_u32(
        &mut file,
        u32::try_from(manifest.len()).map_err(|_| "Manifest too large")?,
    )?;
    write_u32(
        &mut file,
        u32::try_from(assets.len()).map_err(|_| "Too many assets")?,
    )?;
    file.write_all(&Sha256::digest(manifest))
        .map_err(io_error)?;
    file.write_all(manifest).map_err(io_error)?;
    let mut stored = 0u64;
    let mut expanded = 0u64;
    for asset in assets {
        checkpoint(cancel)?;
        let id = decode_id(&asset.descriptor.id)?;
        file.write_all(&id).map_err(io_error)?;
        file.write_all(&[asset.descriptor.kind.tag()])
            .map_err(io_error)?;
        write_u32(&mut file, asset.descriptor.width)?;
        write_u32(&mut file, asset.descriptor.height)?;
        write_u64(&mut file, asset.descriptor.raw_len)?;
        file.flush().map_err(io_error)?;
        let len_position = file.stream_position().map_err(io_error)?;
        write_u64(&mut file, 0)?;
        let hash_position = file.stream_position().map_err(io_error)?;
        file.write_all(&[0; 32]).map_err(io_error)?;
        let payload_start = file.stream_position().map_err(io_error)?;
        let payload_hash = {
            let mut hashing = HashingWriter::new(&mut file);
            match asset.descriptor.kind {
                AssetKind::RgbaPng => encode_png(
                    &mut hashing,
                    asset.descriptor.width,
                    asset.descriptor.height,
                    &asset.bytes,
                    cancel,
                )?,
                AssetKind::FontRaw => copy_cancelled(&asset.bytes, &mut hashing, cancel)?,
            }
            hashing.finish()
        };
        file.flush().map_err(io_error)?;
        let payload_end = file.stream_position().map_err(io_error)?;
        let payload_len = payload_end
            .checked_sub(payload_start)
            .ok_or("Invalid asset offset")?;
        file.seek(SeekFrom::Start(len_position)).map_err(io_error)?;
        write_u64(&mut file, payload_len)?;
        file.seek(SeekFrom::Start(hash_position))
            .map_err(io_error)?;
        file.write_all(&payload_hash).map_err(io_error)?;
        file.seek(SeekFrom::Start(payload_end)).map_err(io_error)?;
        stored = stored
            .checked_add(payload_len)
            .ok_or("Stored asset size overflow")?;
        expanded = expanded
            .checked_add(asset.descriptor.raw_len)
            .ok_or("Expanded asset size overflow")?;
        if payload_end > MAX_CONTAINER_BYTES {
            return Err("Project container exceeds 384 MiB".into());
        }
    }
    checkpoint(cancel)?;
    file.flush().map_err(io_error)?;
    Ok((stored, expanded))
}

fn encode_png<W: Write>(
    writer: &mut W,
    width: u32,
    height: u32,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png = encoder.write_header().map_err(|error| error.to_string())?;
    let mut stream = png.stream_writer().map_err(|error| error.to_string())?;
    for chunk in bytes.chunks(IO_CHUNK) {
        checkpoint(cancel)?;
        stream.write_all(chunk).map_err(io_error)?;
    }
    stream.finish().map_err(|error| error.to_string())?;
    Ok(())
}

fn load_container(path: &Path, cancel: &AtomicBool) -> Result<LoadedProject, String> {
    let mut input = File::open(path).map_err(io_error)?;
    let metadata = input.metadata().map_err(io_error)?;
    if !metadata.is_file() || metadata.len() > MAX_CONTAINER_BYTES {
        return Err("Project container exceeds 384 MiB or is not a regular file".into());
    }
    let disk_sha256 = fingerprint(&mut input, cancel)?;
    input.rewind().map_err(io_error)?;
    let mut file = BufReader::new(input);
    let mut magic = [0; 8];
    file.read_exact(&mut magic).map_err(io_error)?;
    if &magic != MAGIC {
        return Err("Project is not a generation-5 container".into());
    }
    let manifest_len = u64::from(read_u32(&mut file)?);
    let asset_count = read_u32(&mut file)? as usize;
    if manifest_len > MAX_MANIFEST_BYTES || asset_count > MAX_ASSETS {
        return Err("Project manifest or asset count exceeds its limit".into());
    }
    let mut expected_manifest_hash = [0; 32];
    file.read_exact(&mut expected_manifest_hash)
        .map_err(io_error)?;
    let mut manifest_bytes = vec![0; manifest_len as usize];
    read_cancelled(&mut file, &mut manifest_bytes, cancel)?;
    if Sha256::digest(&manifest_bytes).as_slice() != expected_manifest_hash {
        return Err("Project manifest digest does not match its contents".into());
    }
    let mut manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| format!("Project manifest is invalid: {error}"))?;
    if manifest.container_version != CONTAINER_VERSION
        || !matches!(manifest.document_schema, 4..=CURRENT_VERSION)
        || manifest.document.version != manifest.document_schema
    {
        return Err("Unsupported project container or document schema version".into());
    }
    if manifest.assets.len() != asset_count || manifest.assets.len() > MAX_ASSETS {
        return Err("Project asset table does not match its header".into());
    }
    let mut descriptor_ids = HashSet::new();
    let mut expanded = 0u64;
    for descriptor in &manifest.assets {
        validate_descriptor(descriptor)?;
        if !descriptor_ids.insert(descriptor.id.clone()) {
            return Err("Project asset table contains duplicate identities".into());
        }
        expanded = expanded
            .checked_add(descriptor.raw_len)
            .ok_or("Expanded asset size overflow")?;
    }
    if expanded > MAX_EMBEDDED_ASSET_BYTES {
        return Err("Expanded project assets exceed 256 MiB".into());
    }
    let mut records = HashMap::new();
    for _ in 0..asset_count {
        checkpoint(cancel)?;
        let mut id = [0; 32];
        file.read_exact(&mut id).map_err(io_error)?;
        let mut tag = [0; 1];
        file.read_exact(&mut tag).map_err(io_error)?;
        let descriptor = AssetDescriptor {
            id: hex_id(&id),
            kind: AssetKind::from_tag(tag[0])?,
            width: read_u32(&mut file)?,
            height: read_u32(&mut file)?,
            raw_len: read_u64(&mut file)?,
        };
        let payload_len = read_u64(&mut file)?;
        let mut payload_sha256 = [0; 32];
        file.read_exact(&mut payload_sha256).map_err(io_error)?;
        let payload_offset = file.stream_position().map_err(io_error)?;
        let end = payload_offset
            .checked_add(payload_len)
            .ok_or("Asset range overflow")?;
        if end > metadata.len()
            || records
                .insert(
                    descriptor.id.clone(),
                    StoredRecord {
                        descriptor,
                        payload_offset,
                        payload_len,
                        payload_sha256,
                    },
                )
                .is_some()
        {
            return Err("Project contains a duplicate or truncated asset record".into());
        }
        file.seek(SeekFrom::Start(end)).map_err(io_error)?;
    }
    if file.stream_position().map_err(io_error)? != metadata.len() {
        return Err("Project contains unlisted trailing data".into());
    }
    let declared = manifest
        .assets
        .iter()
        .map(|d| (&d.id, d))
        .collect::<HashMap<_, _>>();
    if records.len() != declared.len() {
        return Err("Project asset records are incomplete".into());
    }
    let mut decoded = HashMap::<String, Arc<Vec<u8>>>::new();
    for (id, descriptor) in declared {
        let record = records
            .get(id)
            .ok_or("Project is missing an asset record")?;
        if &record.descriptor != descriptor {
            return Err("Project asset record metadata does not match its manifest".into());
        }
        let bytes = decode_record(path, record, cancel)?;
        if asset_id(descriptor.kind, descriptor.width, descriptor.height, &bytes) != *id {
            return Err("Project asset digest does not match decoded bytes".into());
        }
        decoded.insert(id.clone(), Arc::new(bytes));
    }
    apply_bindings(&mut manifest.document, &manifest.bindings, &decoded)?;
    manifest.document.normalize_next_stage_id()?;
    manifest.document.validate()?;
    checkpoint(cancel)?;
    let document_schema = manifest.document_schema;
    Ok(LoadedProject {
        document: manifest.document,
        source: ProjectSource {
            path: absolute_path(path),
            metadata: manifest.metadata,
            disk_sha256,
            format: if document_schema == CURRENT_VERSION {
                ProjectFormat::Container5
            } else {
                ProjectFormat::Container5Legacy(document_schema)
            },
        },
    })
}

fn decode_record(
    path: &Path,
    record: &StoredRecord,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    checkpoint(cancel)?;
    let mut digest_reader = BoundedReader::new(path, record.payload_offset, record.payload_len)?;
    let mut digest = Sha256::new();
    let mut chunk = [0; IO_CHUNK];
    loop {
        checkpoint(cancel)?;
        let count = digest_reader.read(&mut chunk).map_err(io_error)?;
        if count == 0 {
            break;
        }
        digest.update(&chunk[..count]);
    }
    if digest.finalize().as_slice() != record.payload_sha256 {
        return Err("Stored asset payload digest does not match its record".into());
    }
    let bounded = BoundedReader::new(path, record.payload_offset, record.payload_len)?;
    let bytes = match record.descriptor.kind {
        AssetKind::FontRaw => {
            let mut bytes = vec![0; record.descriptor.raw_len as usize];
            let mut reader = BufReader::new(bounded);
            read_cancelled(&mut reader, &mut bytes, cancel)?;
            let mut extra = [0; 1];
            if reader.read(&mut extra).map_err(io_error)? != 0 {
                return Err("Font asset length does not match its manifest".into());
            }
            bytes
        }
        AssetKind::RgbaPng => {
            let decoder = png::Decoder::new(BufReader::new(bounded));
            let mut reader = decoder
                .read_info()
                .map_err(|error| format!("Invalid PNG asset: {error}"))?;
            let info = reader.info();
            if info.width != record.descriptor.width
                || info.height != record.descriptor.height
                || info.color_type != png::ColorType::Rgba
                || info.bit_depth != png::BitDepth::Eight
            {
                return Err(
                    "PNG asset dimensions or pixel format do not match its manifest".into(),
                );
            }
            let size = reader
                .output_buffer_size()
                .ok_or("PNG output size overflow")?;
            if size as u64 != record.descriptor.raw_len {
                return Err("PNG expanded length does not match its manifest".into());
            }
            let mut bytes = vec![0; size];
            reader
                .next_frame(&mut bytes)
                .map_err(|error| format!("Invalid PNG asset: {error}"))?;
            checkpoint(cancel)?;
            bytes
        }
    };
    if bytes.len() as u64 != record.descriptor.raw_len {
        return Err("Decoded asset length does not match its manifest".into());
    }
    Ok(bytes)
}

fn apply_bindings(
    document: &mut Document,
    bindings: &[AssetBinding],
    assets: &HashMap<String, Arc<Vec<u8>>>,
) -> Result<(), String> {
    let mut occupied = HashSet::new();
    for binding in bindings {
        if !occupied.insert(binding.location.clone()) {
            return Err("Project has multiple assets bound to one field".into());
        }
        let bytes = assets
            .get(&binding.asset_id)
            .ok_or("Project binding references a missing asset")?
            .clone();
        let object_id = match binding.location {
            AssetSlot::GeometryImage { object_id }
            | AssetSlot::ContentImageOriginal { object_id }
            | AssetSlot::ContentTextFont { object_id }
            | AssetSlot::ContentTextOnPathFont { object_id }
            | AssetSlot::EffectSourceTextFont { object_id }
            | AssetSlot::EffectNestedTextFont { object_id }
            | AssetSlot::EffectNestedTextOnPathFont { object_id } => object_id,
        };
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == object_id)
            .ok_or("Project asset binding references missing artwork")?;
        match (&binding.location, &mut object.content_source) {
            (AssetSlot::GeometryImage { .. }, _) => match &mut object.geometry {
                Geometry::Image { rgba, .. } if rgba.is_empty() => *rgba = bytes,
                _ => return Err("Geometry asset binding does not target an empty image".into()),
            },
            (AssetSlot::ContentImageOriginal { .. }, Some(ContentSource::Image(source)))
                if source.original.rgba.is_empty() =>
            {
                source.original.rgba = bytes
            }
            (AssetSlot::ContentTextFont { .. }, Some(ContentSource::Text(source)))
                if source.font_data.is_empty() =>
            {
                source.font_data = bytes
            }
            (AssetSlot::ContentTextOnPathFont { .. }, Some(ContentSource::TextOnPath(source)))
                if source.text.font_data.is_empty() =>
            {
                source.text.font_data = bytes
            }
            (AssetSlot::EffectSourceTextFont { .. }, Some(ContentSource::Effects(source)))
                if source
                    .source_text
                    .as_ref()
                    .is_some_and(|text| text.font_data.is_empty()) =>
            {
                source.source_text.as_mut().unwrap().font_data = bytes
            }
            (AssetSlot::EffectNestedTextFont { .. }, Some(ContentSource::Effects(source))) => {
                match source.source_content.as_deref_mut() {
                    Some(ContentSource::Text(text)) if text.font_data.is_empty() => {
                        text.font_data = bytes
                    }
                    _ => return Err("Nested text asset binding has no empty target".into()),
                }
            }
            (
                AssetSlot::EffectNestedTextOnPathFont { .. },
                Some(ContentSource::Effects(source)),
            ) => match source.source_content.as_deref_mut() {
                Some(ContentSource::TextOnPath(text)) if text.text.font_data.is_empty() => {
                    text.text.font_data = bytes
                }
                _ => return Err("Nested path-text asset binding has no empty target".into()),
            },
            _ => return Err("Project asset binding does not match its target field".into()),
        }
    }
    ensure_no_empty_binary_fields(document)
}

fn ensure_no_empty_binary_fields(document: &Document) -> Result<(), String> {
    for object in &document.objects {
        if matches!(&object.geometry, Geometry::Image { rgba, .. } if rgba.is_empty()) {
            return Err("Project image is missing its asset binding".into());
        }
        if let Some(content) = &object.content_source {
            ensure_content_bound(content)?;
        }
    }
    Ok(())
}

fn ensure_content_bound(content: &ContentSource) -> Result<(), String> {
    match content {
        ContentSource::Text(text) if text.font_data.is_empty() => {
            Err("Project text is missing its font asset".into())
        }
        ContentSource::TextOnPath(text) if text.text.font_data.is_empty() => {
            Err("Project path text is missing its font asset".into())
        }
        ContentSource::Image(image) if image.original.rgba.is_empty() => {
            Err("Project image source is missing its asset".into())
        }
        ContentSource::Effects(effect) => {
            if effect
                .source_text
                .as_ref()
                .is_some_and(|text| text.font_data.is_empty())
            {
                return Err("Project effect text is missing its font asset".into());
            }
            if let Some(content) = effect.source_content.as_deref() {
                ensure_content_bound(content)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_descriptor(descriptor: &AssetDescriptor) -> Result<(), String> {
    decode_id(&descriptor.id)?;
    validate_raw(
        descriptor.kind,
        descriptor.width,
        descriptor.height,
        usize::try_from(descriptor.raw_len).map_err(|_| "Asset length is not addressable")?,
    )
}

fn validate_raw(kind: AssetKind, width: u32, height: u32, len: usize) -> Result<(), String> {
    match kind {
        AssetKind::RgbaPng => {
            let pixels = u64::from(width)
                .checked_mul(u64::from(height))
                .ok_or("Image dimensions overflow")?;
            let expected = pixels.checked_mul(4).ok_or("Image length overflow")?;
            if width == 0 || height == 0 || pixels > MAX_SOURCE_PIXELS || expected != len as u64 {
                return Err("Embedded image dimensions or RGBA length are invalid".into());
            }
        }
        AssetKind::FontRaw => {
            if width != 0 || height != 0 || len == 0 || len > MAX_FONT_BYTES {
                return Err("Embedded font must contain at most 16 MiB".into());
            }
        }
    }
    Ok(())
}

fn asset_id(kind: AssetKind, width: u32, height: u32, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"SparkLine asset v1\0");
    hash.update([kind.tag()]);
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Project operation cancelled".into())
    } else {
        Ok(())
    }
}

fn bounded_read(path: &Path, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let len = fs::metadata(path).map_err(io_error)?.len();
    if len == 0 || len > limit {
        return Err("Project exceeds its file-size limit".into());
    }
    let mut bytes = vec![0; len as usize];
    let mut file = File::open(path).map_err(io_error)?;
    read_cancelled(&mut file, &mut bytes, cancel)?;
    Ok(bytes)
}

fn read_cancelled<R: Read>(
    reader: &mut R,
    bytes: &mut [u8],
    cancel: &AtomicBool,
) -> Result<(), String> {
    for chunk in bytes.chunks_mut(IO_CHUNK) {
        checkpoint(cancel)?;
        reader.read_exact(chunk).map_err(io_error)?;
    }
    Ok(())
}

fn copy_cancelled<W: Write>(
    bytes: &[u8],
    writer: &mut W,
    cancel: &AtomicBool,
) -> Result<(), String> {
    for chunk in bytes.chunks(IO_CHUNK) {
        checkpoint(cancel)?;
        writer.write_all(chunk).map_err(io_error)?;
    }
    Ok(())
}

/// Atomically publish a complete sibling temporary file.
///
/// The caller must finish and verify the temporary file first. Cross-directory
/// replacement is rejected so platform rename semantics stay atomic.
pub(crate) fn replace_file_atomically(temp: &Path, target: &Path) -> Result<(), String> {
    if temp == target || !temp.is_file() {
        return Err("Atomic publish requires a complete temporary file".into());
    }
    let temp_parent = normalized_path(temp.parent().unwrap_or_else(|| Path::new(".")));
    let target_parent = normalized_path(target.parent().unwrap_or_else(|| Path::new(".")));
    if temp_parent != target_parent {
        return Err("Atomic publish requires temporary and target files to be siblings".into());
    }
    #[cfg(not(windows))]
    {
        fs::rename(temp, target).map_err(|error| format!("Could not replace project: {error}"))?;
    }
    #[cfg(windows)]
    {
        windows::publish(temp, target)?;
    }
    if let Some(parent) = target.parent() {
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    unique_sibling_temporary_path(path, "project")
        .expect("the internal project temporary-file tag is valid")
}

/// Create a collision-resistant temporary path beside `target`.
///
/// This does not create the file. `tag` is deliberately restricted so callers
/// cannot smuggle a path component into the sibling name.
pub(crate) fn unique_sibling_temporary_path(target: &Path, tag: &str) -> Result<PathBuf, String> {
    if tag.is_empty()
        || tag.len() > 24
        || !tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("Temporary-file tag must be a short safe identifier".into());
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Target file name is not valid UTF-8")?;
    Ok(parent.join(format!(
        ".{name}.{tag}.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )))
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}
fn same_path(left: &Path, right: &Path) -> bool {
    if left == right || normalized_path(left) == normalized_path(right) {
        return true;
    }
    same_existing_file(left, right)
}

fn normalized_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let absolute = absolute_path(path);
    let Some(name) = absolute.file_name() else {
        return absolute;
    };
    let parent = absolute.parent().unwrap_or_else(|| Path::new("."));
    fs::canonicalize(parent)
        .unwrap_or_else(|_| parent.to_path_buf())
        .join(name)
}

#[cfg(unix)]
fn same_existing_file(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(left), fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

#[cfg(windows)]
fn same_existing_file(_left: &Path, _right: &Path) -> bool {
    // `canonicalize` above resolves Windows symlinks and junctions. Stable Rust
    // does not expose the volume/file index needed to identify hard links.
    false
}

#[cfg(not(any(unix, windows)))]
fn same_existing_file(_left: &Path, _right: &Path) -> bool {
    false
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::take_backup_warning;
fn io_error(error: io::Error) -> String {
    error.to_string()
}
fn write_u32<W: Write>(writer: &mut W, value: u32) -> Result<(), String> {
    writer.write_all(&value.to_le_bytes()).map_err(io_error)
}
fn write_u64<W: Write>(writer: &mut W, value: u64) -> Result<(), String> {
    writer.write_all(&value.to_le_bytes()).map_err(io_error)
}
fn read_u32<R: Read>(reader: &mut R) -> Result<u32, String> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes).map_err(io_error)?;
    Ok(u32::from_le_bytes(bytes))
}
fn read_u64<R: Read>(reader: &mut R) -> Result<u64, String> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes).map_err(io_error)?;
    Ok(u64::from_le_bytes(bytes))
}
fn decode_id(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 64 {
        return Err("Invalid asset identity".into());
    }
    let mut out = [0; 32];
    for (index, chunk) in value.as_bytes().chunks_exact(2).enumerate() {
        out[index] = u8::from_str_radix(
            std::str::from_utf8(chunk).map_err(|_| "Invalid asset identity")?,
            16,
        )
        .map_err(|_| "Invalid asset identity")?;
    }
    Ok(out)
}
fn hex_id(value: &[u8; 32]) -> String {
    value.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct BoundedReader {
    file: File,
    start: u64,
    len: u64,
    position: u64,
}
impl BoundedReader {
    fn new(path: &Path, start: u64, len: u64) -> Result<Self, String> {
        let mut file = File::open(path).map_err(io_error)?;
        file.seek(SeekFrom::Start(start)).map_err(io_error)?;
        Ok(Self {
            file,
            start,
            len,
            position: 0,
        })
    }
}
impl Read for BoundedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remain = self.len.saturating_sub(self.position);
        let take = usize::try_from(remain.min(buf.len() as u64)).unwrap_or(buf.len());
        if take == 0 {
            return Ok(0);
        }
        let read = self.file.read(&mut buf[..take])?;
        self.position += read as u64;
        Ok(read)
    }
}
impl Seek for BoundedReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next: i128 = match pos {
            SeekFrom::Start(v) => v as i128,
            SeekFrom::Current(v) => self.position as i128 + v as i128,
            SeekFrom::End(v) => self.len as i128 + v as i128,
        };
        if next < 0 || next as u128 > self.len as u128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "asset seek outside record",
            ));
        }
        self.position = next as u64;
        self.file
            .seek(SeekFrom::Start(self.start + self.position))?;
        Ok(self.position)
    }
}

struct HashingWriter<'a, W> {
    inner: &'a mut W,
    digest: Sha256,
}
impl<'a, W> HashingWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self {
            inner,
            digest: Sha256::new(),
        }
    }
    fn finish(self) -> [u8; 32] {
        self.digest.finalize().into()
    }
}
impl<W: Write> Write for HashingWriter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.digest.update(&bytes[..count]);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
#[path = "project_storage/lbrn_tests.rs"]
mod lbrn_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality883_schema39_asset_copy_survives_two_saves_and_rejects_mismatched_versions() {
        let cancel = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("synthetic39.spark");
        let copy = dir.path().join("current.spark");
        let doc = image_document(true);
        let expected = doc.canonical_container_copy().unwrap();
        let (mut manifest, assets) = build_manifest(&doc).unwrap();
        assert!(!assets.is_empty());
        // This is a generated compatible subset, not a historical archive.
        manifest.document.version = 39;
        manifest.document_schema = 40;
        let mismatch = dir.path().join("mismatch.spark");
        write_container(
            &mismatch,
            &serde_json::to_vec(&manifest).unwrap(),
            &assets,
            &cancel,
        )
        .unwrap();
        assert_eq!(
            load(&mismatch, &cancel).err().unwrap(),
            "Unsupported project container or document schema version"
        );
        manifest.document_schema = 39;
        write_container(
            &original,
            &serde_json::to_vec(&manifest).unwrap(),
            &assets,
            &cancel,
        )
        .unwrap();
        let bytes = fs::read(&original).unwrap();
        let old = load(&original, &cancel).unwrap();
        assert_eq!(old.source.format, ProjectFormat::Container5Legacy(39));
        assert!(old.source.requires_save_as());
        assert_eq!(old.document.version, 39);
        let saved = save(&old.document, &copy, Some(&old.source), &cancel).unwrap();
        assert_eq!(saved.document, expected);
        let current = load(&copy, &cancel).unwrap();
        assert_eq!(current.source.format, ProjectFormat::Container5);
        assert_eq!(current.document, expected);
        save(&current.document, &copy, Some(&current.source), &cancel).unwrap();
        assert_eq!(load(&copy, &cancel).unwrap().document, expected);
        assert_eq!(fs::read(&original).unwrap(), bytes);
    }

    #[test]
    #[ignore = "Requires a directory of copied historical projects in SPARK_CHECK_COPIES"]
    fn historical_copies_survive_migration_and_second_save() {
        let cancel = AtomicBool::new(false);
        let mut count = 0;
        for file in fs::read_dir(std::env::var("SPARK_CHECK_COPIES").unwrap()).unwrap() {
            let path = file.unwrap().path();
            if !path.is_file() || path.extension().is_none_or(|ext| ext != "spark") {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let dst = dir.path().join("saved.spark");
            let doc = load(&path, &cancel).unwrap().document;
            let expected = doc.canonical_container_copy().unwrap();
            println!("{path:?}: schema {} -> {}", doc.version, expected.version);
            let saved = save(&doc, &dst, None, &cancel).unwrap();
            assert_eq!(saved.document, expected);
            let again = load(&dst, &cancel).unwrap();
            assert_eq!(again.document, expected);
            save(&again.document, &dst, Some(&again.source), &cancel).unwrap();
            assert_eq!(load(&dst, &cancel).unwrap().document, expected);
            count += 1;
        }
        assert!(count > 0);
    }

    #[test]
    fn audit_container_prefixes_never_load_partial_documents() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let cancel = AtomicBool::new(false);
        save(&image_document(true), file.path(), None, &cancel).unwrap();
        let bytes = fs::read(file.path()).unwrap();
        assert!(load(file.path(), &cancel).is_ok());
        let step = (bytes.len() / 128).max(1);
        for length in (0..bytes.len()).step_by(step).chain([bytes.len() - 1]) {
            fs::write(file.path(), &bytes[..length]).unwrap();
            assert!(
                load(file.path(), &cancel).is_err(),
                "accepted prefix {length}/{}",
                bytes.len()
            );
        }
    }

    use crate::{
        document::{ContentSource, TextSource},
        image_tools::{ImageSource, StoredImageEdits},
    };

    fn temp(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sparkline-container-{label}-{}-{}.spark",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }
    fn image_document(shared: bool) -> Document {
        let mut doc = Document::default();
        let pixels = Arc::new(vec![10, 20, 30, 255, 40, 50, 60, 255]);
        let id = doc.add(
            "Image",
            Geometry::Image {
                width: 2,
                height: 1,
                rgba: pixels.clone(),
            },
            [1., 2.],
            [20., 10.],
        );
        if shared {
            let object = doc.objects.iter_mut().find(|o| o.id == id).unwrap();
            object.content_source = Some(ContentSource::Image(Box::new(StoredImageEdits::new(
                ImageSource::new(2, 1, pixels, [20., 10.]).unwrap(),
            ))));
        }
        doc
    }

    #[test]
    fn hidden_layer_roundtrips_without_changing_source_export_or_artwork() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hidden.spark");
        let mut doc = Document::default();
        doc.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        let artwork = doc.objects.clone();
        let svg = crate::svg_io::export(&doc).unwrap();
        doc.set_layer_visibility(doc.active_layer_id(), false)
            .unwrap();
        save(&doc, &path, None, &AtomicBool::new(false)).unwrap();
        let loaded = load(&path, &AtomicBool::new(false)).unwrap();
        assert!(
            !loaded
                .document
                .layer(doc.active_layer_id())
                .unwrap()
                .view_enabled
        );
        assert_eq!(loaded.document.objects, artwork);
        assert_eq!(crate::svg_io::export(&loaded.document).unwrap(), svg);
    }

    #[test]
    fn every_supported_older_container_upgrades_in_place_or_to_a_copy() {
        for schema in 4..CURRENT_VERSION {
            let dir = tempfile::tempdir().unwrap();
            let old = dir.path().join("v7.spark");
            let new = dir.path().join("v8.spark");
            let (mut manifest, assets) = build_manifest(&Document::default()).unwrap();
            manifest.document_schema = schema;
            manifest.document.version = schema;
            let bytes = serde_json::to_vec(&manifest).unwrap();
            write_container(&old, &bytes, &assets, &AtomicBool::new(false)).unwrap();
            let original = fs::read(&old).unwrap();
            assert_eq!(
                inspect(&old).unwrap(),
                ProjectFormat::Container5Legacy(schema)
            );
            let loaded = load(&old, &AtomicBool::new(false)).unwrap();
            assert_eq!(
                loaded.source.format,
                ProjectFormat::Container5Legacy(schema)
            );
            assert!(loaded.source.requires_save_as());
            let receipt = save(
                &loaded.document,
                &new,
                Some(&loaded.source),
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(receipt.document.version, CURRENT_VERSION);
            assert_eq!(fs::read(&old).unwrap(), original);
            assert_eq!(
                load(&new, &AtomicBool::new(false)).unwrap().source.format,
                ProjectFormat::Container5
            );
            let in_place = save(
                &loaded.document,
                &old,
                Some(&loaded.source),
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(in_place.source.path, absolute_path(&old));
            assert!(!in_place.source.requires_save_as());
            let reopened = load(&old, &AtomicBool::new(false)).unwrap();
            assert_eq!(reopened.source.format, ProjectFormat::Container5);
            assert_eq!(reopened.document, receipt.document);
        }
    }

    #[test]
    fn schema12_policies_survive_protected_save_as_without_touching_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("schema12.spark");
        let upgraded = directory.path().join("schema13.spark");
        let mut document = Document::default();
        let line = document.add(
            "Centerline",
            crate::document::Geometry::Rectangle,
            [2., 3.],
            [4., 5.],
        );
        let reference = document.add(
            "Reference",
            crate::document::Geometry::Rectangle,
            [8., 3.],
            [1., 1.],
        );
        document
            .set_processing_policy(&[line], crate::document::ArtworkProcessingPolicy::LineOnly)
            .unwrap();
        document
            .set_processing_policy(
                &[reference],
                crate::document::ArtworkProcessingPolicy::ReferenceOnly,
            )
            .unwrap();
        document.version = 12;
        document.validate().unwrap();
        let expected_policies = document
            .objects
            .iter()
            .map(|object| object.processing_policy)
            .collect::<Vec<_>>();
        let (mut manifest, assets) = build_manifest(&document).unwrap();
        manifest.document_schema = 12;
        manifest.document.version = 12;
        let bytes = serde_json::to_vec(&manifest).unwrap();
        write_container(&source, &bytes, &assets, &AtomicBool::new(false)).unwrap();
        let original = fs::read(&source).unwrap();

        let loaded = load(&source, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.source.format, ProjectFormat::Container5Legacy(12));
        assert_eq!(
            loaded
                .document
                .objects
                .iter()
                .map(|object| object.processing_policy)
                .collect::<Vec<_>>(),
            expected_policies
        );
        let receipt = save(
            &loaded.document,
            &upgraded,
            Some(&loaded.source),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(receipt.document.version, CURRENT_VERSION);
        assert_eq!(fs::read(&source).unwrap(), original);
        assert_eq!(
            receipt
                .document
                .objects
                .iter()
                .map(|object| object.processing_policy)
                .collect::<Vec<_>>(),
            expected_policies
        );
    }

    #[test]
    fn schema13_roundtrips_explicit_artwork_processing_policies() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("policies.spark");
        let mut document = Document::default();
        let line = document.add(
            "Centerline",
            crate::document::Geometry::Rectangle,
            [2., 3.],
            [4., 5.],
        );
        let reference = document.add(
            "Reference",
            crate::document::Geometry::Rectangle,
            [8., 3.],
            [1., 1.],
        );
        let fill = document.add(
            "Color region",
            crate::document::Geometry::Rectangle,
            [12., 3.],
            [4., 5.],
        );
        document
            .objects
            .iter_mut()
            .find(|object| object.id == line)
            .unwrap()
            .processing_policy = crate::document::ArtworkProcessingPolicy::LineOnly;
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == reference)
            .unwrap();
        object.processing_policy = crate::document::ArtworkProcessingPolicy::ReferenceOnly;
        object.processing_assigned = false;
        document
            .objects
            .iter_mut()
            .find(|object| object.id == fill)
            .unwrap()
            .processing_policy = crate::document::ArtworkProcessingPolicy::FillOnly;
        document
            .objects
            .iter_mut()
            .find(|object| object.id == fill)
            .unwrap()
            .processing_assigned = false;
        document.validate().unwrap();
        save(&document, &path, None, &AtomicBool::new(false)).unwrap();
        let restored = load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(restored.document.version, CURRENT_VERSION);
        assert_eq!(restored.document.objects, document.objects);
        assert!(!restored.source.requires_save_as());
    }

    #[test]
    fn schema11_container_roundtrips_imported_contributors_and_multi_parent_membership() {
        let path = temp("schema11-contributors-and-multi-parent");
        let mut document = Document::default();
        let first_id = document.add(
            "Joined",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [2., 2.],
        );
        let second_id = document.add(
            "Second",
            crate::document::Geometry::Rectangle,
            [4., 0.],
            [2., 2.],
        );
        document.objects[0]
            .set_imported_contributors([
                crate::document::ImportedSource {
                    format: crate::document::ImportedFormat::Svg,
                    source_sha256: "a".repeat(64),
                    element_id: Some("first".into()),
                    group_ids: vec!["group-a".into()],
                },
                crate::document::ImportedSource {
                    format: crate::document::ImportedFormat::Svg,
                    source_sha256: "b".repeat(64),
                    element_id: Some("second".into()),
                    group_ids: vec!["group-b".into()],
                },
            ])
            .unwrap();
        let proposal = crate::linked_artwork::create_in_document(
            &document,
            first_id,
            crate::linked_artwork::LinkKind::Clone,
            [10., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut document = proposal.document;
        document.linked_artwork[0].additional_source_ids = vec![second_id];
        document.linked_artwork[0].clone_frame = Some(crate::linked_artwork::CloneFrame {
            coordinate_frame: crate::placement::AffinePlacement::identity(),
            accepted_primary_placement: document
                .objects
                .iter()
                .find(|o| o.id == first_id)
                .unwrap()
                .placement,
        });
        let receipt = save(&document, &path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(receipt.document.version, CURRENT_VERSION);
        let reopened = load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            reopened.document.objects[0].contributor_provenance,
            document.objects[0].contributor_provenance
        );
        assert_eq!(
            reopened.document.linked_artwork[0].additional_source_ids,
            [second_id]
        );
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn container_roundtrip_deduplicates_shared_image_bytes() {
        let path = temp("dedup");
        let doc = image_document(true);
        let cancel = AtomicBool::new(false);
        let receipt = save(&doc, &path, None, &cancel).unwrap();
        assert_eq!(receipt.unique_assets, 1);
        let loaded = load(&path, &cancel).unwrap();
        assert_eq!(loaded.document, doc);
        assert_eq!(loaded.source.format, ProjectFormat::Container5);
        let object = &loaded.document.objects[0];
        let Geometry::Image { rgba, .. } = &object.geometry else {
            panic!()
        };
        let Some(ContentSource::Image(source)) = &object.content_source else {
            panic!()
        };
        assert!(Arc::ptr_eq(rgba, &source.original.rgba));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn different_original_and_rendered_pixels_remain_distinct() {
        let path = temp("two-images");
        let mut doc = image_document(true);
        let Some(ContentSource::Image(source)) = doc.objects[0].content_source.as_mut() else {
            panic!()
        };
        source.original.rgba = Arc::new(vec![1, 2, 3, 255, 4, 5, 6, 255]);
        let receipt = save(&doc, &path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(receipt.unique_assets, 2);
        assert_eq!(load(&path, &AtomicBool::new(false)).unwrap().document, doc);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn cancelled_save_preserves_existing_target() {
        let path = temp("cancel");
        fs::write(&path, b"old project").unwrap();
        let cancel = AtomicBool::new(true);
        assert!(save(&image_document(false), &path, None, &cancel)
            .unwrap_err()
            .contains("cancelled"));
        assert_eq!(fs::read(&path).unwrap(), b"old project");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn schema10_json_save_as_preserves_source_and_save_upgrades_it_in_place() {
        let path = temp("schema10-json");
        let target = temp("schema10-json-upgraded");
        let mut value = serde_json::to_value(Document::default()).unwrap();
        value["version"] = serde_json::json!(10);
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let original = fs::read(&path).unwrap();
        let loaded = load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.source.format, ProjectFormat::LegacyJson(10));
        assert!(loaded.source.requires_save_as());
        let receipt = save(
            &loaded.document,
            &target,
            Some(&loaded.source),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(receipt.document.version, CURRENT_VERSION);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(
            load(&target, &AtomicBool::new(false))
                .unwrap()
                .source
                .format,
            ProjectFormat::Container5
        );
        let in_place = save(
            &loaded.document,
            &path,
            Some(&loaded.source),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(in_place.document, receipt.document);
        assert_eq!(
            load(&path, &AtomicBool::new(false)).unwrap().source.format,
            ProjectFormat::Container5
        );
        fs::remove_file(path).unwrap();
        fs::remove_file(target).unwrap();
    }

    #[test]
    fn schema_three_save_as_container_returns_canonical_snapshot_without_touching_source() {
        let source_path = temp("legacy-three-source");
        let target_path = temp("legacy-three-target");
        let current = image_document(true);
        let mut value = serde_json::to_value(&current).unwrap();
        value["version"] = serde_json::json!(3);
        value["active_layer"] = serde_json::json!(0);
        for job in value["jobs"].as_array_mut().unwrap() {
            job.as_object_mut().unwrap().remove("active_layer");
            job.as_object_mut().unwrap().remove("optimization");
        }
        for layer in value["layers"].as_array_mut().unwrap() {
            let layer = layer.as_object_mut().unwrap();
            layer.remove("job_id");
            let program = layer.remove("program").unwrap();
            let stage = &program["stages"][0];
            let recipe = &stage["recipe"];
            for key in [
                "mode",
                "speed_mm_min",
                "power_percent",
                "passes",
                "sample_interval_mm",
                "fill",
                "cut",
            ] {
                layer.insert(key.into(), recipe[key].clone());
            }
            layer.insert("outline".into(), serde_json::Value::Null);
        }
        value.as_object_mut().unwrap().remove("next_stage_id");
        value.as_object_mut().unwrap().remove("snapping");
        let source_bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&source_path, &source_bytes).unwrap();

        let loaded = load(&source_path, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.document.version, 3);
        let receipt = save(
            &loaded.document,
            &target_path,
            Some(&loaded.source),
            &AtomicBool::new(false),
        )
        .unwrap();

        assert_eq!(receipt.document.version, CURRENT_VERSION);
        assert!(!receipt.document.requires_save_as());
        assert_eq!(fs::read(&source_path).unwrap(), source_bytes);
        let reopened = load(&target_path, &AtomicBool::new(false)).unwrap();
        assert_eq!(reopened.document, receipt.document);
        let Geometry::Image { rgba, .. } = &reopened.document.objects[0].geometry else {
            panic!()
        };
        let Some(ContentSource::Image(source)) = &reopened.document.objects[0].content_source
        else {
            panic!()
        };
        assert_eq!(rgba.as_slice(), &[10, 20, 30, 255, 40, 50, 60, 255]);
        assert_eq!(source.original.rgba.as_slice(), rgba.as_slice());
        assert!(Arc::ptr_eq(rgba, &source.original.rgba));

        fs::remove_file(source_path).unwrap();
        fs::remove_file(target_path).unwrap();
    }

    #[test]
    fn corrupt_asset_is_rejected_without_partial_document() {
        let path = temp("corrupt");
        let doc = image_document(false);
        save(&doc, &path, None, &AtomicBool::new(false)).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 0x55;
        fs::write(&path, &bytes).unwrap();
        assert!(load(&path, &AtomicBool::new(false)).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn embedded_font_roundtrips_as_one_raw_asset() {
        let path = temp("font");
        let mut document = Document::default();
        let id = document.add("Text", Geometry::Rectangle, [1., 2.], [20., 8.]);
        let font = Arc::new(vec![0, 1, 0, 0, 83, 70, 78, 84]);
        document.objects[0].content_source = Some(ContentSource::Text(TextSource {
            content: "Test".into(),
            font_family: "Fixture".into(),
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.,
            font_data: font.clone(),
            face_index: 0,
            monoline: false,
            height_mm: 8.,
            line_height_mm: 10.,
            letter_spacing_mm: 0.,
            horizontal_align: 0,
            vertical_align: 0,
            uppercase: false,
        }));
        assert_eq!(document.objects[0].id, id);
        let receipt = save(&document, &path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(receipt.unique_assets, 1);
        let loaded = load(&path, &AtomicBool::new(false)).unwrap();
        let Some(ContentSource::Text(text)) = &loaded.document.objects[0].content_source else {
            panic!()
        };
        assert_eq!(text.font_data, font);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn sixty_four_million_pixel_persistence_boundary_is_not_lowered() {
        assert!(validate_raw(AssetKind::RgbaPng, 8_000, 8_000, 256_000_000).is_ok());
        assert!(validate_raw(AssetKind::RgbaPng, 8_001, 8_000, 256_032_000).is_err());
    }

    #[test]
    fn shared_atomic_publish_helpers_keep_temporary_files_beside_the_target() {
        let target = temp("atomic-target");
        let temporary = unique_sibling_temporary_path(&target, "export").unwrap();
        assert_eq!(temporary.parent(), target.parent());
        assert!(unique_sibling_temporary_path(&target, "../bad").is_err());
        fs::write(&temporary, b"complete").unwrap();
        replace_file_atomically(&temporary, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"complete");
        fs::remove_file(target).unwrap();
    }

    #[test]
    fn legacy_overwrite_guard_rejects_dot_aliases() {
        let source = temp("same-path-alias");
        fs::write(&source, b"legacy").unwrap();
        let alias = source
            .parent()
            .unwrap()
            .join(".")
            .join(source.file_name().unwrap());
        assert!(same_path(&source, &alias));
        fs::remove_file(source).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn legacy_overwrite_guard_rejects_hard_link_aliases() {
        let source = temp("same-file-source");
        let alias = temp("same-file-link");
        fs::write(&source, b"legacy").unwrap();
        fs::hard_link(&source, &alias).unwrap();
        assert!(same_path(&source, &alias));
        fs::remove_file(source).unwrap();
        fs::remove_file(alias).unwrap();
    }
}

#[cfg(test)]
mod staged_save_tests {
    use super::*;

    #[test]
    fn concurrent_destination_change_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("concurrent.spark");
        let cancel = AtomicBool::new(false);
        let document = Document::default();
        for exists in [false, true] {
            if exists {
                save(&document, &path, None, &cancel).unwrap();
            }
            let staged = stage_save(&document, &path, None, &cancel).unwrap();
            fs::write(&path, b"concurrent content").unwrap();
            assert!(staged.publish(&cancel).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"concurrent content");
            fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn quality869_project_does_not_remove_a_substituted_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.spark");
        let cancel = AtomicBool::new(false);
        let staged = stage_save(&Document::demo(), &path, None, &cancel).unwrap();
        let tmp = staged.temporary.clone();
        fs::rename(&tmp, dir.path().join("moved.spark")).unwrap();
        fs::write(&tmp, b"other").unwrap();
        assert!(staged.publish(&cancel).is_err());
        assert_eq!(fs::read(tmp).unwrap(), b"other");
        assert!(!path.exists());
    }
    #[test]
    fn changed_staged_container_is_rejected_before_replacing_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.spark");
        let cancel = AtomicBool::new(false);
        let original = Document::default();
        save(&original, &path, None, &cancel).unwrap();
        let bytes = fs::read(&path).unwrap();
        let staged = stage_save(&original, &path, None, &cancel).unwrap();
        let temporary = staged.temporary.clone();
        fs::write(&temporary, b"changed staged data").unwrap();
        assert!(staged.publish(&cancel).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(!temporary.exists());
    }

    #[test]
    fn staged_project_is_inert_and_cancel_or_drop_preserves_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drawing.spark");
        let cancel = AtomicBool::new(false);
        let original = Document::default();
        save(&original, &path, None, &cancel).unwrap();
        let bytes = fs::read(&path).unwrap();
        let mut edited = original.clone();
        edited.add("New", Geometry::Rectangle, [1., 2.], [3., 4.]);
        let staged = stage_save(&edited, &path, None, &cancel).unwrap();
        let temporary = staged.temporary.clone();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        drop(staged);
        assert!(!temporary.exists());
        let staged = stage_save(&edited, &path, None, &cancel).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(staged.publish(&cancel).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        cancel.store(false, Ordering::Release);
        stage_save(&edited, &path, None, &cancel)
            .unwrap()
            .publish(&cancel)
            .unwrap();
        assert_eq!(
            load(&path, &cancel).unwrap().document,
            edited.canonical_container_copy().unwrap()
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[cfg(test)]
#[path = "project_storage_fault_tests.rs"]
mod fault_bench;
