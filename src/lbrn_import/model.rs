use kurbo::{Affine, BezPath, Rect};
use std::{
    collections::BTreeMap,
    fmt,
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[derive(Clone, Debug)]
pub struct Limits {
    pub input_bytes: usize,
    pub working_bytes: usize,
    pub xml_nodes: u32,
    pub depth: usize,
    pub objects: usize,
    pub path_operations: usize,
    pub total_path_operations: usize,
    pub image_pixels: u64,
    pub issues: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: 64 * 1024 * 1024,
            working_bytes: 256 * 1024 * 1024,
            xml_nodes: 100_000,
            depth: 64,
            objects: 10_000,
            path_operations: 100_000,
            total_path_operations: 1_000_000,
            image_pixels: 64_000_000,
            issues: 1_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Cancelled,
    Limit,
    InvalidXml,
    InvalidData,
    UnsupportedVersion,
    UnsupportedCoordinates,
    UnsupportedContent,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadError {
    pub kind: ErrorKind,
    pub message: String,
}
impl ReadError {
    pub(super) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidData, message)
    }
}
impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ReadError {}
pub(super) type Result<T> = std::result::Result<T, ReadError>;
pub(super) fn checkpoint(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(ReadError::new(
            ErrorKind::Cancelled,
            "LBRN reading cancelled",
        ))
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IssueKind {
    LaserSettingsNotApplied,
    UnsupportedContent,
    OutlineConversion,
    RoundedConversion,
    AppearanceNotApplied,
    ExtentRelativePlacement,
    SourceLayerState,
    MetadataPreserved,
}
#[derive(Clone, Debug)]
pub struct Issue {
    pub kind: IssueKind,
    pub source_range: Range<usize>,
    pub message: String,
}
#[derive(Clone, Debug, Default)]
pub struct Compatibility {
    pub issues: Vec<Issue>,
    /// Exact category counts even after detailed entries reach their admission limit.
    pub totals: BTreeMap<IssueKind, usize>,
}
impl Compatibility {
    pub(super) fn push(
        &mut self,
        kind: IssueKind,
        source_range: Range<usize>,
        message: impl Into<String>,
        max: usize,
    ) {
        *self.totals.entry(kind.clone()).or_default() += 1;
        if self.issues.len() < max {
            self.issues.push(Issue {
                kind,
                source_range,
                message: message.into(),
            });
        }
    }
    pub fn is_partial(&self) -> bool {
        [
            IssueKind::UnsupportedContent,
            IssueKind::AppearanceNotApplied,
            IssueKind::RoundedConversion,
        ]
        .iter()
        .any(|k| self.totals.contains_key(k))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Vector,
    Image,
}
#[derive(Clone, Debug)]
pub struct SourceLayer {
    pub index: u32,
    pub kind: LayerKind,
    pub name: String,
    pub visible: bool,
    pub output_enabled: bool,
    pub tool: bool,
    /// Source values, not a SparkLine executable recipe. Units are not rewritten.
    pub settings: BTreeMap<String, String>,
    pub source_range: Range<usize>,
}
#[derive(Clone, Debug)]
pub struct SourceGroup {
    pub id: usize,
    pub parent: Option<usize>,
    /// Fully composed source-world transform. Parent is identity/ownership only;
    /// consumers must not multiply this by parent transforms again.
    pub transform: Affine,
    pub source_range: Range<usize>,
}
#[derive(Clone, Debug)]
pub enum ArtworkGeometry {
    Path(BezPath),
    /// Centered at local 0,0; analytic geometry is not flattened into screen points.
    Rectangle {
        width_mm: f64,
        height_mm: f64,
        radius_mm: f64,
    },
    Ellipse {
        radii_mm: [f64; 2],
    },
    /// Pixel row zero maps to local y=-height/2, as encoded by LBRN bitmaps.
    Bitmap {
        width_px: u32,
        height_px: u32,
        size_mm: [f64; 2],
        rgba: Arc<Vec<u8>>,
        encoded: Arc<Vec<u8>>,
    },
}
#[derive(Clone, Debug)]
pub struct SourceArtwork {
    pub id: usize,
    pub parent: Option<usize>,
    pub layer_index: u32,
    /// Fully composed source-world transform; apply source_to_document exactly once.
    pub transform: Affine,
    pub geometry: ArtworkGeometry,
    /// Bounded native conversion. Source bounds still use the analytic rectangle.
    pub(super) rounded_outline: Option<BezPath>,
    pub source_range: Range<usize>,
    pub text: Option<String>,
    /// Conservative host mapping: ordinary supported artwork is unassigned, true
    /// tool/reference or unresolved appearance remains reference-only.
    pub reference_only: bool,
}
#[derive(Clone, Debug)]
pub struct LbrnProject {
    pub original: Arc<Vec<u8>>,
    pub source_sha256: String,
    pub format_version: u32,
    pub app_version: Option<String>,
    pub layers: Vec<SourceLayer>,
    pub groups: Vec<SourceGroup>,
    pub artwork: Vec<SourceArtwork>,
    pub compatibility: Compatibility,
    pub source_bounds: Option<Rect>,
    pub source_to_document: Affine,
}

pub(super) struct Budget<'a> {
    pub limits: &'a Limits,
    pub cancel: &'a AtomicBool,
    pub bytes: usize,
    pub operations: usize,
}
impl Budget<'_> {
    pub fn reserve(&mut self, bytes: usize) -> Result<()> {
        checkpoint(self.cancel)?;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .filter(|n| *n <= self.limits.working_bytes)
            .ok_or_else(|| {
                ReadError::new(ErrorKind::Limit, "LBRN working allocation budget exceeded")
            })?;
        Ok(())
    }
    pub fn operations(&mut self, count: usize) -> Result<()> {
        checkpoint(self.cancel)?;
        self.operations = self
            .operations
            .checked_add(count)
            .filter(|n| *n <= self.limits.total_path_operations)
            .ok_or_else(|| {
                ReadError::new(ErrorKind::Limit, "LBRN aggregate path limit exceeded")
            })?;
        if count > self.limits.path_operations {
            return Err(ReadError::new(
                ErrorKind::Limit,
                "LBRN object path limit exceeded",
            ));
        }
        Ok(())
    }
}
