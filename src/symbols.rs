//! Deterministic, attribution-preserving vector symbol catalogs.
//!
//! The module is deliberately independent from the document. Loading, searching and
//! resolving a symbol produces an immutable placement proposal; the application owns
//! the eventual one-shot insertion transaction.

mod indexed;
mod motifs;
pub(crate) use motifs::MOTIF_COLLECTION;
pub mod library_operations;
mod library_store;
pub(crate) mod profile;
pub mod registry;

use kurbo::{Affine, BezPath, Circle, Point, Shape};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

mod clip_admission;
#[cfg(test)]
mod clip_admission_tests;
mod local_cache;
mod rectangle_clip;
mod thumbnail;
pub use local_cache::{install_local_svg, load_installed_catalog};

pub const MAX_PACK_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ICONS: usize = 10_000;
const MAX_BODY_BYTES: usize = 256 * 1024;
// Inert catalog storage; rendering and conversion retain MAX_BODY_BYTES.
const MAX_STORED_BODY_BYTES: usize = 512 * 1024;
const MAX_ALIAS_DEPTH: usize = 8;
const MAX_PATHS: usize = 256;
const MAX_PATH_ELEMENTS: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolLicense {
    pub spdx: String,
    pub author: String,
    pub license_url: String,
    pub notice: String,
}

impl SymbolLicense {
    fn validate(&self) -> Result<(), String> {
        if self.spdx.is_empty()
            || self.spdx.len() > 64
            || self.author.is_empty()
            || self.author.len() > 256
            || self.license_url.len() > 1_024
            || self.notice.len() > 32_768
        {
            return Err("Symbol license metadata is incomplete or exceeds supported limits".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSymbol {
    pub id: String,
    pub title: String,
    pub collection: String,
    pub collection_version: String,
    pub source_url: String,
    pub content_sha256: String,
    pub license: SymbolLicense,
}

impl StoredSymbol {
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.id)?;
        if self.title.is_empty()
            || self.title.len() > 256
            || self.collection.is_empty()
            || self.collection.len() > 128
            || self.collection_version.len() > 128
            || self.source_url.len() > 1_024
            || !is_sha256(&self.content_sha256)
        {
            return Err("Stored symbol provenance is invalid".into());
        }
        self.license.validate()
    }
}

#[derive(Clone, Debug)]
pub struct SymbolEntry {
    pub stored: StoredSymbol,
    pub category: String,
    source: SymbolSource,
}

#[derive(Clone, Debug)]
enum SymbolSource {
    Builtin(&'static str),
    Indexed {
        database: PathBuf,
        prefix: String,
        name: String,
        generation: String,
    },
    Iconify {
        body: String,
        view_box: [f64; 4],
        transform: IconTransform,
    },
}

#[derive(Clone, Copy, Debug, Default)]
struct IconTransform {
    rotate: u8,
    horizontal_flip: bool,
    vertical_flip: bool,
}

#[derive(Clone, Debug)]
pub struct SymbolPlacementProposal {
    pub stored: StoredSymbol,
    /// Canonical paths in a local `[0, footprint]` frame.
    pub paths: Vec<BezPath>,
    pub footprint_mm: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
pub struct PackAdmission {
    pub prefix: String,
    pub collection: String,
    pub collection_version: String,
    pub expected_sha256: String,
    pub source_url: String,
    pub license: SymbolLicense,
}

#[derive(Clone, Debug)]
pub struct PinnedPack {
    pub key: &'static str,
    pub url: &'static str,
    pub admission: PackAdmission,
}

/// Reviewed immutable payloads. Updating any value requires a new source review and
/// digest measurement; normal application startup never follows a moving release.
pub fn pinned_packs() -> Vec<PinnedPack> {
    const REVISION: &str = "db4c0e1c75f933ae45c4484cd02ee3781a789363";
    vec![
        PinnedPack {
            key: "tabler",
            url: "https://raw.githubusercontent.com/iconify/icon-sets/db4c0e1c75f933ae45c4484cd02ee3781a789363/json/tabler.json",
            admission: PackAdmission {
                prefix: "tabler".into(),
                collection: "Tabler Icons".into(),
                collection_version: "3.49.0".into(),
                expected_sha256: "814d9457602a791daa87add663f251a40a39a254054eeec276224ed97e31636e".into(),
                source_url: format!("https://github.com/iconify/icon-sets/blob/{REVISION}/json/tabler.json"),
                license: SymbolLicense {
                    spdx: "MIT".into(),
                    author: "Paweł Kuna".into(),
                    license_url: "https://github.com/tabler/tabler-icons/blob/v3.49.0/LICENSE".into(),
                    notice: TABLER_NOTICE.into(),
                },
            },
        },
        PinnedPack {
            key: "lucide",
            url: "https://raw.githubusercontent.com/iconify/icon-sets/db4c0e1c75f933ae45c4484cd02ee3781a789363/json/lucide.json",
            admission: PackAdmission {
                prefix: "lucide".into(),
                collection: "Lucide".into(),
                collection_version: REVISION.into(),
                expected_sha256: "bcf5691ce5db582f7810db9009d5821050c67dbab78f126e92de218732fb8863".into(),
                source_url: format!("https://github.com/iconify/icon-sets/blob/{REVISION}/json/lucide.json"),
                license: SymbolLicense {
                    spdx: "ISC AND MIT".into(),
                    author: "Lucide Contributors and Feather contributors".into(),
                    license_url: "https://github.com/lucide-icons/lucide/blob/main/LICENSE".into(),
                    notice: LUCIDE_NOTICE.into(),
                },
            },
        },
    ]
}

/// Fetch exactly one reviewed pack with HTTPS-only transport, no redirects, a global
/// timeout, chunk-level cancellation and a hard body limit. Publication remains a
/// separate `with_iconify_json` step.
pub fn download_pinned_pack(pack: &PinnedPack, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    if !pinned_packs().iter().any(|known| {
        known.key == pack.key
            && known.url == pack.url
            && known.admission.expected_sha256 == pack.admission.expected_sha256
    }) {
        return Err("Only reviewed pinned symbol-pack URLs can be downloaded".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Symbol pack download cancelled".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let response = agent
        .get(pack.url)
        .call()
        .map_err(|error| format!("Could not download symbol pack: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Symbol pack server returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let (_, body) = response.into_parts();
    let mut reader = body
        .into_with_config()
        .limit((MAX_PACK_BYTES + 1) as u64)
        .reader();
    let mut payload = Vec::with_capacity(512 * 1024);
    let mut chunk = [0u8; 32 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol pack download cancelled".into());
        }
        let read = reader
            .read(&mut chunk)
            .map_err(|error| format!("Could not read symbol pack: {error}"))?;
        if read == 0 {
            break;
        }
        payload.extend_from_slice(&chunk[..read]);
        if payload.len() > MAX_PACK_BYTES {
            return Err("Symbol pack exceeds the 4 MiB supported limit".into());
        }
    }
    if digest(&payload) != pack.admission.expected_sha256 {
        return Err("Downloaded symbol pack failed SHA-256 verification".into());
    }
    Ok(payload)
}

pub fn pinned_cache_path(directory: &Path, pack: &PinnedPack) -> PathBuf {
    directory.join(format!("{}.json", pack.key))
}

/// Download, fully admit, then atomically cache a reviewed pack. A failed or cancelled
/// update never truncates the previous usable file.
pub fn install_pinned_pack(
    current: &SymbolCatalog,
    directory: &Path,
    pack: &PinnedPack,
    cancel: &AtomicBool,
) -> Result<SymbolCatalog, String> {
    let payload = download_pinned_pack(pack, cancel)?;
    let updated = current.with_iconify_json(&payload, &pack.admission, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Symbol pack installation cancelled".into());
    }
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("Could not create symbol catalog directory: {error}"))?;
    let destination = pinned_cache_path(directory, pack);
    let temporary = directory.join(format!(".{}.{}.tmp", pack.key, std::process::id()));
    let backup = directory.join(format!(".{}.backup", pack.key));
    if temporary.exists() || backup.exists() {
        return Err("A previous symbol-pack update needs recovery before retrying".into());
    }
    let write_result = (|| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| format!("Could not stage symbol pack: {error}"))?;
        file.write_all(&payload)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("Could not persist symbol pack: {error}"))?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol pack installation cancelled".into());
        }
        if destination.exists() {
            std::fs::rename(&destination, &backup)
                .map_err(|error| format!("Could not preserve previous symbol pack: {error}"))?;
        }
        match std::fs::rename(&temporary, &destination) {
            Ok(()) => {
                if backup.exists() {
                    std::fs::remove_file(&backup).map_err(|error| {
                        format!("Symbol pack updated but old backup could not be removed: {error}")
                    })?;
                }
                Ok(())
            }
            Err(error) => {
                if backup.exists() {
                    let _ = std::fs::rename(&backup, &destination);
                }
                Err(format!("Could not publish symbol pack: {error}"))
            }
        }
    })();
    if temporary.exists() {
        let _ = std::fs::remove_file(&temporary);
    }
    write_result?;
    Ok(updated)
}

/// Load present reviewed caches into a draft. Invalid files are reported and the
/// caller keeps its previous catalog; damaged caches are never overwritten silently.
pub fn load_pinned_cache(
    current: &SymbolCatalog,
    directory: &Path,
    cancel: &AtomicBool,
) -> Result<SymbolCatalog, String> {
    let mut draft = current.clone();
    if !directory.exists() {
        return Ok(draft);
    }
    let database = directory.join("libraries.sqlite");
    let mut store = library_store::LibraryStore::open(&database)?;
    let installed: BTreeSet<_> = store
        .installed_admissions(cancel)?
        .into_iter()
        .map(|a| a.prefix)
        .collect();
    for pack in pinned_packs() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol catalog loading cancelled".into());
        }
        if installed.contains(pack.key) || store.was_removed(pack.key)? {
            continue;
        }
        let path = pinned_cache_path(directory, &pack);
        if !path.exists() {
            continue;
        }
        let metadata = std::fs::metadata(&path)
            .map_err(|e| format!("Could not inspect cached symbol pack: {e}"))?;
        if metadata.len() > MAX_PACK_BYTES as u64 {
            return Err(format!("Cached {} pack exceeds supported limits", pack.key));
        }
        let input = std::fs::File::open(&path)
            .map_err(|e| format!("Could not read cached symbol pack: {e}"))?;
        store.import_pinned(input, &pack.admission, cancel)?;
    }
    let current_prefixes: BTreeSet<_> = draft
        .entries
        .keys()
        .filter_map(|id| id.split_once(':').map(|(prefix, _)| prefix.to_owned()))
        .chain(draft.installed_collections.keys().cloned())
        .collect();
    for prefix in current_prefixes {
        if store.was_removed(&prefix)? {
            draft.installed_collections.remove(&prefix);
            let namespace = format!("{prefix}:");
            draft.entries.retain(|id, _| !id.starts_with(&namespace));
        }
    }
    for admission in store.installed_admissions(cancel)? {
        draft = draft.with_indexed_collection(&database, &admission, cancel)?;
    }
    Ok(draft)
}

impl PackAdmission {
    pub fn validate(&self) -> Result<(), String> {
        validate_component(&self.prefix)?;
        if self.collection.is_empty() || self.collection_version.is_empty() {
            return Err("Pinned symbol collection metadata is incomplete".into());
        }
        if !is_sha256(&self.expected_sha256) {
            return Err("Pinned symbol pack SHA-256 is invalid".into());
        }
        self.license.validate()
    }
}

#[derive(Clone, Debug, Default)]
pub struct SymbolCatalog {
    installed_collections: BTreeMap<String, String>,
    entries: BTreeMap<String, SymbolEntry>,
}

fn original(key: &str, title: &str, collection: &str) -> StoredSymbol {
    StoredSymbol {
        id: format!("sparkline:{}", key.replace('.', "-")),
        title: title.into(),
        collection: collection.into(),
        collection_version: env!("CARGO_PKG_VERSION").into(),
        source_url: format!("builtin:{key}"),
        content_sha256: digest(format!("sparkline-original-v1:{key}").as_bytes()),
        license: SymbolLicense {
            spdx: "GPL-3.0-only".into(),
            author: "SparkLine contributors".into(),
            license_url: "https://www.gnu.org/licenses/gpl-3.0.html".into(),
            notice: "Original SparkLine geometry.".into(),
        },
    }
}

impl SymbolCatalog {
    pub fn installed_collection_names(&self) -> impl Iterator<Item = (&String, &String)> {
        self.installed_collections.iter()
    }

    pub fn builtins() -> Self {
        let mut entries = BTreeMap::new();
        for (key, title, category) in BUILTINS {
            let stored = original(key, title, "SparkLine Originals");
            let id = stored.id.clone();
            entries.insert(
                id,
                SymbolEntry {
                    stored,
                    category: (*category).into(),
                    source: SymbolSource::Builtin(key),
                },
            );
        }
        Self {
            entries,
            installed_collections: BTreeMap::new(),
        }
    }

    /// Admit a complete pinned Iconify collection without mutating the existing catalog
    /// until every record, alias and provenance field has passed validation.
    pub fn with_iconify_json(
        &self,
        payload: &[u8],
        admission: &PackAdmission,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        admission.validate()?;
        if matches!(admission.prefix.as_str(), "sparkline" | "local") {
            return Err("External symbol packs cannot replace reserved namespaces".into());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol pack loading cancelled".into());
        }
        if payload.len() > MAX_PACK_BYTES {
            return Err("Symbol pack exceeds the 4 MiB supported limit".into());
        }
        if digest(payload) != admission.expected_sha256 {
            return Err("Symbol pack failed SHA-256 verification".into());
        }
        let raw: IconifySet = serde_json::from_slice(payload)
            .map_err(|error| format!("Invalid Iconify JSON: {error}"))?;
        if raw.prefix != admission.prefix {
            return Err("Symbol pack prefix does not match its pinned manifest".into());
        }
        if raw.icons.len() > MAX_ICONS || raw.aliases.len() > MAX_ICONS {
            return Err("Symbol pack contains too many records".into());
        }
        let mut draft = self.clone();
        let namespace = format!("{}:", raw.prefix);
        draft.entries.retain(|id, _| !id.starts_with(&namespace));
        let mut names: BTreeSet<String> = raw.icons.keys().cloned().collect();
        names.extend(raw.aliases.keys().cloned());
        for name in names {
            if cancel.load(Ordering::Relaxed) {
                return Err("Symbol pack loading cancelled".into());
            }
            validate_component(&name)?;
            if name.starts_with("brand-") {
                continue;
            }
            if icon_is_hidden(&raw, &name, &mut vec![])? {
                continue;
            }
            let resolved = resolve_icon(&raw, &name, &mut vec![])?;
            validate_body(&resolved.body)?;
            let id = format!("{}:{name}", raw.prefix);
            let title = title_from_name(&name);
            let source_url = format!("{}#{name}", admission.source_url);
            let stored = StoredSymbol {
                id: id.clone(),
                title,
                collection: admission.collection.clone(),
                collection_version: admission.collection_version.clone(),
                source_url,
                content_sha256: digest(resolved.body.as_bytes()),
                license: admission.license.clone(),
            };
            stored.validate()?;
            draft.entries.insert(
                id,
                SymbolEntry {
                    stored,
                    category: raw
                        .categories
                        .iter()
                        .find_map(|(category, members)| {
                            members.contains(&name).then(|| category.clone())
                        })
                        .unwrap_or_else(|| "Icons".into()),
                    source: SymbolSource::Iconify {
                        body: resolved.body,
                        view_box: [resolved.left, resolved.top, resolved.width, resolved.height],
                        transform: resolved.transform,
                    },
                },
            );
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol pack loading cancelled".into());
        }
        draft
            .installed_collections
            .insert(admission.prefix.clone(), admission.collection.clone());
        Ok(draft)
    }

    /// Import one passive local SVG as a reusable symbol. The persisted provenance
    /// records that licensing was supplied by the user; no personal filesystem path is
    /// retained. Existing catalog contents are unchanged on every failure path.
    pub fn with_local_svg(
        &self,
        display_name: &str,
        payload: &[u8],
        cancel: &AtomicBool,
    ) -> Result<(Self, String), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Local symbol import cancelled".into());
        }
        if payload.len() > MAX_BODY_BYTES {
            return Err("Local symbol SVG exceeds the 256 KiB supported limit".into());
        }
        let text = std::str::from_utf8(payload).map_err(|_| "Local symbol SVG must be UTF-8")?;
        validate_body(text)?;
        let document = roxmltree::Document::parse(text)
            .map_err(|error| format!("Invalid local symbol SVG: {error}"))?;
        let root = document.root_element();
        if root.tag_name().name() != "svg" {
            return Err("Local symbol file must have an SVG root element".into());
        }
        let view_box = parse_view_box(
            root.attribute("viewBox")
                .ok_or("Local symbol SVG requires a finite positive viewBox")?,
        )?;
        // Parse and convert before publishing the new entry.
        let paths = iconify_paths(text, view_box, IconTransform::default(), cancel)?;
        if paths.is_empty() {
            return Err("Local symbol SVG contains no usable vector geometry".into());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Local symbol import cancelled".into());
        }
        let content_sha256 = digest(payload);
        let id = format!("local:{}", &content_sha256[..24]);
        let title = display_name.trim();
        if title.is_empty() || title.len() > 256 {
            return Err("Local symbol name must contain 1 to 256 characters".into());
        }
        let stored = StoredSymbol {
            id: id.clone(),
            title: title.into(),
            collection: "Local symbols".into(),
            collection_version: "1".into(),
            source_url: format!("local-import:sha256:{content_sha256}"),
            content_sha256,
            license: SymbolLicense {
                spdx: "LicenseRef-User-Supplied".into(),
                author: "User-supplied local file".into(),
                license_url: "about:blank".into(),
                notice: "SparkLine did not verify licensing for this user-supplied local symbol."
                    .into(),
            },
        };
        stored.validate()?;
        let mut draft = self.clone();
        draft.entries.insert(
            id.clone(),
            SymbolEntry {
                stored,
                category: "Local".into(),
                source: SymbolSource::Iconify {
                    body: text.into(),
                    view_box,
                    transform: IconTransform::default(),
                },
            },
        );
        Ok((draft, id))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&SymbolEntry> {
        self.entries.get(id)
    }

    pub fn entries(&self) -> impl Iterator<Item = &SymbolEntry> {
        self.entries.values()
    }

    /// Deterministic English token search. No hidden translation or network request is made.
    pub fn search(&self, query: &str, limit: usize, cancel: &AtomicBool) -> Vec<SymbolEntry> {
        let terms: Vec<_> = query
            .split(|character: char| !character.is_ascii_alphanumeric())
            .filter(|term| !term.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let mut found = Vec::new();
        for entry in self.entries.values() {
            if cancel.load(Ordering::Relaxed) || found.len() >= limit {
                break;
            }
            let haystack = format!(
                "{} {} {} {}",
                entry.stored.id, entry.stored.title, entry.category, entry.stored.collection
            )
            .to_ascii_lowercase();
            let words: Vec<_> = haystack
                .split(|character: char| !character.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .collect();
            if terms
                .iter()
                .all(|term| words.iter().any(|word| word.starts_with(term)))
            {
                found.push(entry.clone());
            }
        }
        found
    }

    pub fn place(
        &self,
        id: &str,
        size_mm: f64,
        cancel: &AtomicBool,
    ) -> Result<SymbolPlacementProposal, String> {
        if !size_mm.is_finite() || !(0.1..=10_000.0).contains(&size_mm) {
            return Err("Symbol size must be between 0.1 and 10,000 mm".into());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol generation cancelled".into());
        }
        let entry = self.entries.get(id).ok_or("Choose an available symbol")?;
        let source = entry.resolved_source(cancel)?;
        let mut paths = match &source {
            SymbolSource::Indexed { .. } => return Err("Unresolved indexed symbol source".into()),
            SymbolSource::Builtin(key) => builtin_paths(key)?,
            SymbolSource::Iconify {
                body,
                view_box,
                transform,
            } => iconify_paths(body, *view_box, *transform, cancel)?,
        };
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol generation cancelled".into());
        }
        let bounds = combined_bounds(&paths).ok_or("Symbol contains no usable vector geometry")?;
        let longest = bounds.width().max(bounds.height());
        if !longest.is_finite() || longest <= 1e-9 {
            return Err("Symbol contains no usable vector geometry".into());
        }
        let scale = size_mm / longest;
        let footprint = [bounds.width() * scale, bounds.height() * scale];
        let affine = Affine::translate((-bounds.x0, -bounds.y0)).then_scale(scale);
        for path in &mut paths {
            path.apply_affine(affine);
        }
        Ok(SymbolPlacementProposal {
            stored: entry.stored.clone(),
            paths,
            footprint_mm: footprint,
        })
    }
}

#[derive(Debug, Deserialize)]
struct IconifySet {
    prefix: String,
    #[serde(default = "default_dimension")]
    width: f64,
    #[serde(default = "default_dimension")]
    height: f64,
    icons: BTreeMap<String, IconRecord>,
    #[serde(default)]
    aliases: BTreeMap<String, AliasRecord>,
    #[serde(default)]
    categories: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Deserialize)]
struct IconRecord {
    body: String,
    #[serde(default)]
    left: Option<f64>,
    #[serde(default)]
    top: Option<f64>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    rotate: u8,
    #[serde(default, rename = "hFlip")]
    horizontal_flip: bool,
    #[serde(default, rename = "vFlip")]
    vertical_flip: bool,
    #[serde(default)]
    hidden: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct AliasRecord {
    parent: String,
    #[serde(default)]
    left: Option<f64>,
    #[serde(default)]
    top: Option<f64>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    rotate: u8,
    #[serde(default, rename = "hFlip")]
    horizontal_flip: bool,
    #[serde(default, rename = "vFlip")]
    vertical_flip: bool,
    #[serde(default)]
    hidden: bool,
}

struct ResolvedIcon {
    body: String,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    transform: IconTransform,
}

fn resolve_icon(
    set: &IconifySet,
    name: &str,
    ancestry: &mut Vec<String>,
) -> Result<ResolvedIcon, String> {
    if ancestry.len() >= MAX_ALIAS_DEPTH || ancestry.iter().any(|item| item == name) {
        return Err("Unsupported cyclic or overlong symbol alias chain".into());
    }
    if let Some(icon) = set.icons.get(name) {
        if icon.hidden {
            return Err("Hidden symbols cannot be inserted".into());
        }
        return resolved(
            icon.body.clone(),
            icon.left.unwrap_or(0.0),
            icon.top.unwrap_or(0.0),
            icon.width.unwrap_or(set.width),
            icon.height.unwrap_or(set.height),
            IconTransform {
                rotate: icon.rotate % 4,
                horizontal_flip: icon.horizontal_flip,
                vertical_flip: icon.vertical_flip,
            },
        );
    }
    let alias = set
        .aliases
        .get(name)
        .ok_or("Symbol alias has no valid parent")?;
    ancestry.push(name.into());
    let mut parent = resolve_icon(set, &alias.parent, ancestry)?;
    ancestry.pop();
    parent.left = alias.left.unwrap_or(parent.left);
    parent.top = alias.top.unwrap_or(parent.top);
    parent.width = alias.width.unwrap_or(parent.width);
    parent.height = alias.height.unwrap_or(parent.height);
    parent.transform.rotate = (parent.transform.rotate + alias.rotate) % 4;
    parent.transform.horizontal_flip ^= alias.horizontal_flip;
    parent.transform.vertical_flip ^= alias.vertical_flip;
    Ok(parent)
}

fn icon_is_hidden(
    set: &IconifySet,
    name: &str,
    ancestry: &mut Vec<String>,
) -> Result<bool, String> {
    if ancestry.len() >= MAX_ALIAS_DEPTH || ancestry.iter().any(|item| item == name) {
        return Err("Unsupported cyclic or overlong symbol alias chain".into());
    }
    if let Some(icon) = set.icons.get(name) {
        return Ok(icon.hidden);
    }
    let alias = set
        .aliases
        .get(name)
        .ok_or("Symbol alias has no valid parent")?;
    if alias.hidden {
        return Ok(true);
    }
    ancestry.push(name.into());
    let hidden = icon_is_hidden(set, &alias.parent, ancestry);
    ancestry.pop();
    hidden
}

fn resolved(
    body: String,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    transform: IconTransform,
) -> Result<ResolvedIcon, String> {
    if [left, top, width, height]
        .iter()
        .any(|value| !value.is_finite())
        || width <= 0.0
        || height <= 0.0
        || width > 4_096.0
        || height > 4_096.0
        || body.len() > MAX_STORED_BODY_BYTES
    {
        return Err("Symbol dimensions or body exceed supported limits".into());
    }
    Ok(ResolvedIcon {
        body,
        left,
        top,
        width,
        height,
        transform,
    })
}

fn iconify_paths(
    body: &str,
    view_box: [f64; 4],
    transform: IconTransform,
    cancel: &AtomicBool,
) -> Result<Vec<BezPath>, String> {
    validate_body(body)?;
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {} {}">{body}</svg>"#,
        view_box[0], view_box[1], view_box[2], view_box[3]
    );
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &resvg::usvg::Options::default())
        .map_err(|error| format!("Symbol SVG cannot be parsed: {error}"))?;
    let mut paths = Vec::new();
    collect_usvg_paths(tree.root(), &mut paths, cancel, 0, &[])?;
    let center = Point::new(
        view_box[0] + view_box[2] / 2.0,
        view_box[1] + view_box[3] / 2.0,
    );
    let mut affine = Affine::translate((-center.x, -center.y));
    if transform.horizontal_flip {
        affine = affine.then_scale_non_uniform(-1.0, 1.0);
    }
    if transform.vertical_flip {
        affine = affine.then_scale_non_uniform(1.0, -1.0);
    }
    if transform.rotate != 0 {
        affine = affine.then_rotate(transform.rotate as f64 * std::f64::consts::FRAC_PI_2);
    }
    affine = affine.then_translate((center.x, center.y).into());
    for path in &mut paths {
        path.apply_affine(affine);
    }
    Ok(paths)
}

fn collect_usvg_paths(
    group: &resvg::usvg::Group,
    output: &mut Vec<BezPath>,
    cancel: &AtomicBool,
    depth: usize,
    inherited: &[clip_admission::RectangleClip],
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Symbol generation cancelled".into());
    }
    if depth > 32 {
        return Err("Symbol group nesting exceeds supported limits".into());
    }
    let mut clips = inherited.to_vec();
    if let Some(clip) = clip_admission::for_group(group)? {
        clips.push(clip);
    }
    for node in group.children() {
        match node {
            resvg::usvg::Node::Group(group) => {
                collect_usvg_paths(group, output, cancel, depth + 1, &clips)?
            }
            resvg::usvg::Node::Path(path) => {
                if output.len() >= MAX_PATHS {
                    return Err("Symbol contains too many vector contours".into());
                }
                if !clips.is_empty() && path.stroke().is_some() {
                    return Err("Symbol clipping of stroked contours is unsupported".into());
                }
                let mut result = usvg_path(path, cancel)?;
                for clip in clips.iter().rev() {
                    result = clip.apply(result, cancel)?;
                }
                if !result.is_empty() {
                    output.push(result);
                }
            }
            _ => return Err("Symbol contains unsupported non-vector artwork".into()),
        }
    }
    Ok(())
}

fn usvg_path(path: &resvg::usvg::Path, cancel: &AtomicBool) -> Result<BezPath, String> {
    let transform = path.abs_transform();
    let point = |point: resvg::tiny_skia::Point| {
        Point::new(
            transform.sx as f64 * point.x as f64
                + transform.kx as f64 * point.y as f64
                + transform.tx as f64,
            transform.ky as f64 * point.x as f64
                + transform.sy as f64 * point.y as f64
                + transform.ty as f64,
        )
    };
    let mut result = BezPath::new();
    for (index, segment) in path.data().segments().enumerate() {
        if index % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Symbol generation cancelled".into());
        }
        if index >= MAX_PATH_ELEMENTS {
            return Err("Symbol path contains too many commands".into());
        }
        use resvg::tiny_skia::PathSegment::*;
        match segment {
            MoveTo(value) => result.move_to(point(value)),
            LineTo(value) => result.line_to(point(value)),
            QuadTo(a, b) => result.quad_to(point(a), point(b)),
            CubicTo(a, b, c) => result.curve_to(point(a), point(b), point(c)),
            Close => result.close_path(),
        }
    }
    Ok(result)
}

fn validate_body(body: &str) -> Result<(), String> {
    validate_body_for_display(body, false)
}

// Display-only paint admission never broadens machine-contour conversion.
fn validate_body_for_display(body: &str, gradients: bool) -> Result<(), String> {
    if body.len() > MAX_BODY_BYTES || body.contains("<!DOCTYPE") || body.contains("<!ENTITY") {
        return Err("Symbol SVG exceeds supported safety limits".into());
    }
    let wrapped = format!("<svg>{body}</svg>");
    let document = roxmltree::Document::parse(&wrapped)
        .map_err(|error| format!("Invalid symbol SVG: {error}"))?;
    let mut elements = 0usize;
    for node in document.descendants().filter(|node| node.is_element()) {
        elements += 1;
        if elements > MAX_PATHS * 4 {
            return Err("Symbol SVG contains too many elements".into());
        }
        let name = node.tag_name().name();
        if !(matches!(
            name,
            "svg"
                | "g"
                | "defs"
                | "clipPath"
                | "use"
                | "path"
                | "circle"
                | "ellipse"
                | "rect"
                | "line"
                | "polyline"
                | "polygon"
        ) || (gradients && matches!(name, "linearGradient" | "radialGradient" | "stop")))
        {
            return Err(format!("Unsupported symbol SVG element: {name}"));
        }
        if gradients && matches!(name, "linearGradient" | "radialGradient") {
            let mut current = node;
            let mut visited = std::collections::HashSet::new();
            loop {
                if !visited.insert(current.id()) || visited.len() > 32 {
                    return Err("Symbol gradient inheritance is cyclic or too deep".into());
                }
                let Some(href) = current
                    .attributes()
                    .find(|attribute| attribute.name() == "href")
                else {
                    break;
                };
                let id = href
                    .value()
                    .strip_prefix('#')
                    .ok_or("Symbol gradient requires a local reference")?;
                let mut matches = document.descendants().filter(|candidate| {
                    candidate.is_element() && candidate.attribute("id") == Some(id)
                });
                current = matches
                    .next()
                    .ok_or("Symbol gradient inheritance is unresolved")?;
                if matches.next().is_some()
                    || !matches!(
                        current.tag_name().name(),
                        "linearGradient" | "radialGradient"
                    )
                {
                    return Err("Symbol gradient inheritance is ambiguous or unsupported".into());
                }
            }
        }
        for attribute in node.attributes() {
            let attr = attribute.name();
            let local_fragment_reference = attr == "href"
                && attribute.value().strip_prefix('#').is_some_and(|id| {
                    !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                });
            let local_paint_reference = gradients
                && matches!(attr, "fill" | "stroke")
                && attribute
                    .value()
                    .strip_prefix("url(#")
                    .and_then(|value| value.strip_suffix(')'))
                    .is_some_and(|id| {
                        !id.is_empty()
                            && id.len() <= 128
                            && id.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
                            })
                    });
            if local_paint_reference {
                let id = &attribute.value()[5..attribute.value().len() - 1];
                let mut targets = document
                    .descendants()
                    .filter(|node| node.is_element() && node.attribute("id") == Some(id));
                let target = targets
                    .next()
                    .ok_or("Symbol paint reference is unresolved")?;
                if targets.next().is_some()
                    || !matches!(
                        target.tag_name().name(),
                        "linearGradient" | "radialGradient"
                    )
                {
                    return Err("Symbol paint reference is ambiguous or unsupported".into());
                }
            }
            let local_clip_reference = attr == "clip-path";
            if local_clip_reference {
                clip_admission::local_clip_id(attribute.value())?;
            }
            if attr.starts_with("on")
                || (attr == "href" && !local_fragment_reference)
                || matches!(attr, "style" | "filter" | "mask")
                || (attribute.value().contains("url(")
                    && !local_paint_reference
                    && !local_clip_reference)
            {
                return Err("Symbol SVG contains active or referenced content".into());
            }
        }
    }
    clip_admission::validate_references(&document)?;
    Ok(())
}

fn builtin_paths(key: &str) -> Result<Vec<BezPath>, String> {
    if let Some(paths) = motifs::paths(key) {
        return Ok(paths);
    }
    let polygon = |points: &[(f64, f64)]| {
        let mut path = BezPath::new();
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        path.close_path();
        path
    };
    let regular = |count: usize| {
        let points: Vec<_> = (0..count)
            .map(|index| {
                let angle = std::f64::consts::FRAC_PI_2
                    + index as f64 * std::f64::consts::TAU / count as f64;
                (10.0 * angle.cos(), 10.0 * angle.sin())
            })
            .collect();
        polygon(&points)
    };
    Ok(match key {
        "star" => {
            let points: Vec<_> = (0..10)
                .map(|index| {
                    let radius = if index % 2 == 0 { 10.0 } else { 4.5 };
                    let angle =
                        std::f64::consts::FRAC_PI_2 + index as f64 * std::f64::consts::PI / 5.0;
                    (radius * angle.cos(), radius * angle.sin())
                })
                .collect();
            vec![polygon(&points)]
        }
        "diamond" => vec![polygon(&[(0., 10.), (7., 0.), (0., -10.), (-7., 0.)])],
        "hexagon" => vec![regular(6)],
        "triangle" => vec![regular(3)],
        "circle" => vec![Circle::new((0., 0.), 10.).to_path(0.01)],
        "ring" => vec![
            Circle::new((0., 0.), 10.).to_path(0.01),
            Circle::new((0., 0.), 6.).to_path(0.01),
        ],
        "arrow" => vec![polygon(&[
            (-10., -3.),
            (2., -3.),
            (2., -8.),
            (10., 0.),
            (2., 8.),
            (2., 3.),
            (-10., 3.),
        ])],
        "cross" => vec![polygon(&[
            (-3., -10.),
            (3., -10.),
            (3., -3.),
            (10., -3.),
            (10., 3.),
            (3., 3.),
            (3., 10.),
            (-3., 10.),
            (-3., 3.),
            (-10., 3.),
            (-10., -3.),
            (-3., -3.),
        ])],
        "bolt" => vec![polygon(&[
            (1., 10.),
            (-8., -1.),
            (-1., -1.),
            (-4., -10.),
            (8., 2.),
            (1., 2.),
        ])],
        "tag" => vec![polygon(&[
            (-10., -6.),
            (4., -6.),
            (10., 0.),
            (4., 6.),
            (-10., 6.),
        ])],
        _ => return Err("Choose an available symbol".into()),
    })
}

fn combined_bounds(paths: &[BezPath]) -> Option<kurbo::Rect> {
    paths
        .iter()
        .filter(|path| !path.is_empty())
        .map(Shape::bounding_box)
        .reduce(|left, right| left.union(right))
}

fn validate_id(id: &str) -> Result<(), String> {
    let Some((prefix, name)) = id.split_once(':') else {
        return Err("Symbol ID must include its collection prefix".into());
    };
    validate_component(prefix)?;
    validate_component(name)
}

fn validate_component(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || value.starts_with('-')
        || value.ends_with('-')
    {
        return Err("Symbol identifier is invalid".into());
    }
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn title_from_name(name: &str) -> String {
    name.split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut characters = part.chars();
            characters
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + characters.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn default_dimension() -> f64 {
    16.0
}

fn parse_view_box(value: &str) -> Result<[f64; 4], String> {
    let values: Vec<_> = value
        .split(|character: char| character.is_ascii_whitespace() || character == ',')
        .filter(|part| !part.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<_, _>>()
        .map_err(|_| "Local symbol SVG has an invalid viewBox")?;
    if values.len() != 4
        || values.iter().any(|value| !value.is_finite())
        || values[2] <= 0.0
        || values[3] <= 0.0
        || values[2] > 4_096.0
        || values[3] > 4_096.0
    {
        return Err("Local symbol SVG requires a finite positive viewBox".into());
    }
    Ok([values[0], values[1], values[2], values[3]])
}

const BUILTINS: &[(&str, &str, &str)] = &[
    ("star", "Star", "Decorative"),
    ("diamond", "Diamond", "Geometric"),
    ("hexagon", "Hexagon", "Geometric"),
    ("triangle", "Triangle", "Geometric"),
    ("circle", "Circle", "Geometric"),
    ("ring", "Ring", "Geometric"),
    ("arrow", "Arrow", "Signs"),
    ("cross", "Cross", "Signs"),
    ("bolt", "Lightning", "Signs"),
    ("tag", "Tag", "Workshop"),
];

const TABLER_NOTICE: &str = r#"MIT License

Copyright (c) 2020-2026 Paweł Kuna

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."#;

const LUCIDE_NOTICE: &str = r#"ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

---

The following Lucide icons are derived from the Feather project:

airplay, alert-circle, alert-octagon, alert-triangle, aperture, arrow-down-circle, arrow-down-left, arrow-down-right, arrow-down, arrow-left-circle, arrow-left, arrow-right-circle, arrow-right, arrow-up-circle, arrow-up-left, arrow-up-right, arrow-up, at-sign, calendar, cast, check, chevron-down, chevron-left, chevron-right, chevron-up, chevrons-down, chevrons-left, chevrons-right, chevrons-up, circle, clipboard, clock, code, columns, command, compass, corner-down-left, corner-down-right, corner-left-down, corner-left-up, corner-right-down, corner-right-up, corner-up-left, corner-up-right, crosshair, database, divide-circle, divide-square, dollar-sign, download, external-link, feather, frown, hash, headphones, help-circle, info, italic, key, layout, life-buoy, link-2, link, loader, lock, log-in, log-out, maximize, meh, minimize, minimize-2, minus-circle, minus-square, minus, monitor, moon, more-horizontal, more-vertical, move, music, navigation-2, navigation, octagon, pause-circle, percent, plus-circle, plus-square, plus, power, radio, rss, search, server, share, shopping-bag, sidebar, smartphone, smile, square, table-2, tablet, target, terminal, trash-2, trash, triangle, tv, type, upload, x-circle, x-octagon, x-square, x, zoom-in, zoom-out

The MIT License (MIT) (for the icons listed above)

Copyright (c) 2013-present Cole Bemis

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."#;

#[cfg(test)]
mod tests {
    use super::*;

    fn admission(payload: &[u8]) -> PackAdmission {
        PackAdmission {
            prefix: "tabler".into(),
            collection: "Tabler".into(),
            collection_version: "test".into(),
            expected_sha256: digest(payload),
            source_url: "https://github.com/tabler/tabler-icons".into(),
            license: SymbolLicense {
                spdx: "MIT".into(),
                author: "Paweł Kuna".into(),
                license_url: "https://github.com/tabler/tabler-icons/blob/master/LICENSE".into(),
                notice: "MIT test notice".into(),
            },
        }
    }

    #[test]
    fn builtins_match_reviewed_inventory_and_place_at_exact_longest_size() {
        let catalog = SymbolCatalog::builtins();
        assert_eq!(catalog.len(), 10);
        let cancel = AtomicBool::new(false);
        for (key, _, _) in BUILTINS {
            let proposal = catalog
                .place(&format!("sparkline:{key}"), 20.0, &cancel)
                .unwrap();
            assert!((proposal.footprint_mm[0].max(proposal.footprint_mm[1]) - 20.0).abs() < 1e-9);
            proposal.stored.validate().unwrap();
        }
    }

    #[test]
    fn english_token_search_is_deterministic_and_cancelable() {
        let catalog = SymbolCatalog::builtins();
        let cancel = AtomicBool::new(false);
        let found = catalog.search("geometric tri", 32, &cancel);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].stored.id, "sparkline:triangle");
        cancel.store(true, Ordering::Relaxed);
        assert!(catalog.search("", 32, &cancel).is_empty());
    }

    #[test]
    fn iconify_alias_transform_and_provenance_roundtrip() {
        let payload = serde_json::to_vec(&serde_json::json!({
            "prefix":"tabler", "width":24, "height":24,
            "icons":{"arrow-left":{"body":"<path d='M20 12L4 12M4 12L10 6' fill='none' stroke='black'/>"}},
            "aliases":{"arrow-right":{"parent":"arrow-left","hFlip":true}}
        })).unwrap();
        let catalog = SymbolCatalog::builtins()
            .with_iconify_json(&payload, &admission(&payload), &AtomicBool::new(false))
            .unwrap();
        let proposal = catalog
            .place("tabler:arrow-right", 24.0, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(proposal.stored.license.spdx, "MIT");
        let encoded = serde_json::to_vec(&proposal.stored).unwrap();
        let restored: StoredSymbol = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(restored, proposal.stored);
    }

    #[test]
    fn rejects_digest_mismatch_cycles_and_active_svg_without_partial_adoption() {
        let original = SymbolCatalog::builtins();
        let malicious = serde_json::to_vec(&serde_json::json!({
            "prefix":"tabler", "icons":{"bad":{"body":"<image href='https://example.invalid/a.png'/>"}}
        })).unwrap();
        let mut manifest = admission(&malicious);
        manifest.expected_sha256 = "0".repeat(64);
        assert!(original
            .with_iconify_json(&malicious, &manifest, &AtomicBool::new(false))
            .is_err());
        assert_eq!(original.len(), 10);

        let cycle =
            br#"{"prefix":"tabler","icons":{},"aliases":{"a":{"parent":"b"},"b":{"parent":"a"}}}"#;
        assert!(original
            .with_iconify_json(cycle, &admission(cycle), &AtomicBool::new(false))
            .is_err());
        assert_eq!(original.len(), 10);
    }

    #[test]
    fn accepts_bounded_local_svg_references_but_rejects_external_references() {
        let passive = br##"{"prefix":"tabler","width":24,"height":24,"icons":{"copy":{"body":"<defs><path id='shape_1' d='M2 2L22 22'/></defs><use href='#shape_1'/>"}}}"##;
        let catalog = SymbolCatalog::builtins()
            .with_iconify_json(passive, &admission(passive), &AtomicBool::new(false))
            .unwrap();
        assert!(catalog
            .place("tabler:copy", 24.0, &AtomicBool::new(false))
            .is_ok());

        let external = br#"{"prefix":"tabler","icons":{"bad":{"body":"<use href='https://example.invalid/symbol.svg#shape'/>"}}}"#;
        assert!(SymbolCatalog::builtins()
            .with_iconify_json(external, &admission(external), &AtomicBool::new(false))
            .is_err());
    }

    #[test]
    fn cancellation_never_publishes_a_partial_pack() {
        let payload = serde_json::to_vec(&serde_json::json!({
            "prefix":"tabler", "icons":{"one":{"body":"<path d='M0 0L1 1'/>"}}
        }))
        .unwrap();
        let cancel = AtomicBool::new(true);
        let catalog = SymbolCatalog::builtins();
        assert!(catalog
            .with_iconify_json(&payload, &admission(&payload), &cancel)
            .is_err());
        assert_eq!(catalog.len(), 10);
    }

    #[test]
    fn complete_collection_update_replaces_only_its_namespace() {
        let cancel = AtomicBool::new(false);
        let first = br#"{"prefix":"tabler","icons":{"old":{"body":"<path d='M0 0L10 10'/>"},"keep":{"body":"<path d='M0 0L10 0'/>"}},"aliases":{"old-alias":{"parent":"old"}}}"#;
        let next = br#"{"prefix":"tabler","icons":{"keep":{"body":"<path d='M0 0L0 10'/>"},"new":{"body":"<path d='M0 0L5 10'/>"}}}"#;
        let neighbor =
            br#"{"prefix":"tabler-extra","icons":{"other":{"body":"<path d='M0 0L10 10'/>"}}}"#;
        let mut neighbor_admission = admission(neighbor);
        neighbor_admission.prefix = "tabler-extra".into();
        let original = SymbolCatalog::builtins()
            .with_iconify_json(neighbor, &neighbor_admission, &cancel)
            .unwrap()
            .with_iconify_json(first, &admission(first), &cancel)
            .unwrap();
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20"><path d="M0 0L10 20"/></svg>"#;
        let (original, local_id) = original.with_local_svg("Personal", svg, &cancel).unwrap();
        let placed = original.place("tabler:old-alias", 20.0, &cancel).unwrap();
        let before = format!("{:?}", original.entries);
        let mut next_admission = admission(next);
        next_admission.collection_version = "next".into();
        let updated = original
            .with_iconify_json(next, &next_admission, &cancel)
            .unwrap();
        assert!(!updated.entries.contains_key("tabler:old"));
        assert!(!updated.entries.contains_key("tabler:old-alias"));
        assert!(updated.entries.contains_key("tabler:new"));
        assert_eq!(
            updated.entries["tabler:keep"].stored.collection_version,
            "next"
        );
        assert_ne!(
            updated.entries["tabler:keep"].stored.content_sha256,
            original.entries["tabler:keep"].stored.content_sha256
        );
        for id in [
            "tabler-extra:other",
            "sparkline:triangle",
            local_id.as_str(),
        ] {
            assert_eq!(
                format!("{:?}", updated.entries[id]),
                format!("{:?}", original.entries[id])
            );
        }
        assert_eq!(format!("{:?}", original.entries), before);
        let original_placement = original.place("tabler:old-alias", 20.0, &cancel).unwrap();
        assert_eq!(placed.stored, original_placement.stored);
        assert_eq!(placed.paths, original_placement.paths);
    }

    #[test]
    fn empty_and_failed_collection_replacements_preserve_atomicity() {
        let cancel = AtomicBool::new(false);
        let first = br#"{"prefix":"tabler","icons":{"old":{"body":"<path d='M0 0L10 10'/>"}}}"#;
        let original = SymbolCatalog::builtins()
            .with_iconify_json(first, &admission(first), &cancel)
            .unwrap();
        let before = format!("{:?}", original.entries);
        let empty = br#"{"prefix":"tabler","icons":{}}"#;
        let cleared = original
            .with_iconify_json(empty, &admission(empty), &cancel)
            .unwrap();
        assert_eq!(cleared.len(), 10);
        assert!(!cleared.entries.contains_key("tabler:old"));
        assert!(original
            .with_iconify_json(empty, &admission(empty), &AtomicBool::new(true))
            .is_err());
        let invalid = br#"{"prefix":"tabler","icons":{"a-valid":{"body":"<path d='M0 0L10 10'/>"},"z-bad":{"body":"<image href='https://example.invalid/a'/>"}}}"#;
        assert!(original
            .with_iconify_json(invalid, &admission(invalid), &cancel)
            .is_err());
        let mut mismatch = admission(empty);
        mismatch.expected_sha256 = "0".repeat(64);
        assert!(original
            .with_iconify_json(empty, &mismatch, &cancel)
            .is_err());
        assert_eq!(format!("{:?}", original.entries), before);
        for prefix in ["local", "sparkline"] {
            let payload = format!(r#"{{"prefix":"{prefix}","icons":{{}}}}"#);
            let mut manifest = admission(payload.as_bytes());
            manifest.prefix = prefix.into();
            assert!(original
                .with_iconify_json(payload.as_bytes(), &manifest, &cancel)
                .is_err());
        }
    }

    #[test]
    fn cancelled_download_never_starts_network_io() {
        let cancel = AtomicBool::new(true);
        let error = download_pinned_pack(&pinned_packs()[0], &cancel).unwrap_err();
        assert_eq!(error, "Symbol pack download cancelled");
    }

    #[test]
    fn local_svg_import_is_bounded_attributed_and_does_not_retain_a_path() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20"><path d="M0 0L10 20" fill="none" stroke="black"/></svg>"#;
        let original = SymbolCatalog::builtins();
        let (catalog, id) = original
            .with_local_svg("My line", svg, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(original.len(), 10);
        assert_eq!(catalog.len(), 11);
        let entry = catalog.get(&id).unwrap();
        assert_eq!(entry.stored.license.spdx, "LicenseRef-User-Supplied");
        assert!(entry.stored.source_url.starts_with("local-import:sha256:"));
        assert!(!entry.stored.source_url.contains('/'));
        let placed = catalog.place(&id, 20.0, &AtomicBool::new(false)).unwrap();
        assert!((placed.footprint_mm[1] - 20.0).abs() < 1e-9);

        let active = br#"<svg viewBox="0 0 10 10"><image href="file:///private/a.png"/></svg>"#;
        assert!(original
            .with_local_svg("Unsafe", active, &AtomicBool::new(false))
            .is_err());
        assert_eq!(original.len(), 10);
    }

    #[test]
    #[ignore = "explicit network qualification of pinned upstream payloads"]
    fn pinned_upstream_payloads_match_and_admit_completely() {
        let cancel = AtomicBool::new(false);
        let mut catalog = SymbolCatalog::builtins();
        for pack in pinned_packs() {
            let payload = download_pinned_pack(&pack, &cancel).unwrap();
            catalog = catalog
                .with_iconify_json(&payload, &pack.admission, &cancel)
                .unwrap();
        }
        assert!(catalog.len() > 8_000);
        assert!(catalog.get("tabler:heart").is_some());
        assert!(catalog.get("lucide:house").is_some());
    }
}
