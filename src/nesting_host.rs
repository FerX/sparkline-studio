//! Host bridge for the isolated nesting service.
//!
//! Capture is immutable and publication returns a fully validated document draft.
//! The application remains the owner of Undo/Redo and adopts the draft once.

use crate::document::{
    ArtworkLocation, ArtworkNestingRole, ContentSource, Document, Geometry, Group, Object, PageId,
    MAX_DOCUMENT_OBJECTS,
};
use crate::linked_artwork::{LinkKind, LinkedArtwork};
use crate::placement::AffinePlacement;
use kurbo::{BezPath, PathEl, PathSeg, Point as KPoint, Shape};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sparkline_nesting::{
    adapter::{prepare_apply, HostPlacementCommand},
    analytic, AnalyticShape, BezierContour, BezierSegment, GeometryAuthority, IncompletePolicy,
    NestOptions, NestOutcome, NestRequest, Piece, Point, Region, Sheet, WorkBudget, SCHEMA_VERSION,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const DEFAULT_MAX_CANDIDATES: u64 = 250_000;
const DEFAULT_AXIS_CANDIDATES: usize = 96;
mod containment;
mod fill;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationChoice {
    Off,
    Deg90,
    Deg45,
    Deg15,
}

impl RotationChoice {
    pub(crate) const ALL: [Self; 4] = [Self::Off, Self::Deg90, Self::Deg45, Self::Deg15];
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Off => "nesting.rotation.off",
            Self::Deg90 => "nesting.rotation.90",
            Self::Deg45 => "nesting.rotation.45",
            Self::Deg15 => "nesting.rotation.15",
        }
    }
    fn angles(self) -> Vec<f64> {
        let step = match self {
            Self::Off => return vec![0.0],
            Self::Deg90 => 90,
            Self::Deg45 => 45,
            Self::Deg15 => 15,
        };
        (0..360).step_by(step).map(f64::from).collect()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchDuration {
    Seconds10,
    Minute1,
    Minutes5,
    Custom,
    Unlimited,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NestingDestination {
    #[default]
    NewPages,
    ActivePage,
    ExistingJobPages,
}

impl NestingDestination {
    pub(crate) const ALL: [Self; 3] = [Self::NewPages, Self::ActivePage, Self::ExistingJobPages];

    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::NewPages => "nesting.destination.new_pages",
            Self::ActivePage => "nesting.destination.active_page",
            Self::ExistingJobPages => "nesting.destination.existing_pages",
        }
    }
}

impl SearchDuration {
    pub(crate) const ALL: [Self; 5] = [
        Self::Seconds10,
        Self::Minute1,
        Self::Minutes5,
        Self::Custom,
        Self::Unlimited,
    ];
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Seconds10 => "nesting.time.10s",
            Self::Minute1 => "nesting.time.1m",
            Self::Minutes5 => "nesting.time.5m",
            Self::Custom => "nesting.time.custom",
            Self::Unlimited => "nesting.time.unlimited",
        }
    }
    fn milliseconds(self, custom_seconds: f64) -> u64 {
        match self {
            Self::Seconds10 => 10_000,
            Self::Minute1 => 60_000,
            Self::Minutes5 => 300_000,
            Self::Custom => (custom_seconds.clamp(0.01, 86_400.0) * 1_000.0) as u64,
            Self::Unlimited => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NestingObjective {
    #[default]
    Material,
    SharedCuts,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NestingSettings {
    pub fill_sheet: bool,
    pub objective: NestingObjective,
    pub spacing_mm: f64,
    pub edge_margin_mm: f64,
    pub rotation: RotationChoice,
    pub destination: NestingDestination,
    pub quantity: u32,
    pub max_pages: u32,
    pub tolerance_mm: f64,
    pub duration: SearchDuration,
    pub custom_seconds: f64,
    pub memory_mib: usize,
    pub allow_parts_in_holes: bool,
    pub keep_internal_objects: bool,
    pub allow_incomplete: bool,
}

impl Default for NestingSettings {
    fn default() -> Self {
        Self {
            fill_sheet: false,
            objective: NestingObjective::Material,
            spacing_mm: 0.0,
            edge_margin_mm: 5.0,
            rotation: RotationChoice::Deg90,
            destination: NestingDestination::NewPages,
            quantity: 1,
            max_pages: 10,
            tolerance_mm: 0.05,
            duration: SearchDuration::Minute1,
            custom_seconds: 60.0,
            memory_mib: 512,
            allow_parts_in_holes: false,
            keep_internal_objects: true,
            allow_incomplete: false,
        }
    }
}

impl NestingSettings {
    fn effective_spacing_mm(&self) -> f64 {
        if self.objective == NestingObjective::SharedCuts {
            0.0
        } else {
            self.spacing_mm
        }
    }
    pub(crate) fn validate_persistent(&self) -> Result<(), String> {
        if !self.spacing_mm.is_finite()
            || self.spacing_mm < 0.0
            || !self.edge_margin_mm.is_finite()
            || self.edge_margin_mm < 0.0
            || self.quantity == 0
            || self.max_pages == 0
            || !self.tolerance_mm.is_finite()
            || !(0.001..=1.0).contains(&self.tolerance_mm)
            || !self.custom_seconds.is_finite()
            || !(0.01..=86_400.0).contains(&self.custom_seconds)
            || !(16..=512).contains(&self.memory_mib)
        {
            return Err("Saved nesting settings are outside the supported ranges".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CapturedNestingDraft {
    pub source_object_count: usize,
    pub keep_internal_objects: bool,
    pub source_revision: u64,
    pub common_recipe: Result<Option<crate::common_line::Recipe>, String>,
    pub document_id: String,
    pub job_id: u64,
    pub active_page: PageId,
    pub page_size: [f64; 2],
    pub job_pages: Vec<CapturedNestingPage>,
    pub pieces: Vec<Piece>,
    pub source_units: BTreeMap<String, CapturedSourceUnit>,
    pub member_review: Vec<CapturedMemberReview>,
    pub group_review: Vec<String>,
    pub move_missing_dependency_ids: Vec<u64>,
    /// Carried members that no material region of their unit covers. Each
    /// one is declared to the search as clearance of its piece.
    pub protruding_followers: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct CapturedNestingPage {
    pub page_id: PageId,
    pub name: String,
    pub size: [f64; 2],
    pub obstacles: Vec<Region>,
    pub no_go_ranges: Vec<std::ops::Range<usize>>,
}

#[derive(Clone, Debug)]
pub(crate) struct CapturedSourceUnit {
    pub copy_bytes: usize,
    pub preview_lines: Vec<Vec<Point>>,
    pub fill_supported: bool,
    pub member_ids: Vec<u64>,
    pub groups: Vec<CapturedGroup>,
    pub link_ids: Vec<u64>,
    pub pivot: Point,
    pub original_page: Option<PageId>,
    pub image_rotation_locked: bool,
    pub principal_edge_angle_deg: Option<f64>,
}

#[derive(Clone, Debug)]
pub(crate) struct CapturedGroup {
    pub id: u64,
    pub parent_id: Option<u64>,
    pub name: String,
    pub member_ids: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CapturedMemberRole {
    Material,
    Follower,
    LinkedSource,
    LinkedGuide,
    LinkedOutput,
}

impl CapturedMemberRole {
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Material => "nesting.member.material",
            Self::Follower => "nesting.member.follower",
            Self::LinkedSource => "nesting.member.source",
            Self::LinkedGuide => "nesting.member.guide",
            Self::LinkedOutput => "nesting.member.output",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CapturedMemberReview {
    pub id: u64,
    pub name: String,
    pub auto_included: bool,
    pub roles: Vec<CapturedMemberRole>,
}

#[derive(Clone, Debug)]
pub(crate) struct PublishedNesting {
    pub document: Document,
    pub selected_ids: Vec<u64>,
}

impl CapturedNestingDraft {
    pub(crate) fn request(&self, settings: &NestingSettings) -> Result<NestRequest, String> {
        if settings.keep_internal_objects != self.keep_internal_objects {
            return Err("Nesting containment settings changed; recapture the artwork".into());
        }
        if settings.fill_sheet {
            return fill::request(self, settings);
        }
        let moves_originals = settings.destination != NestingDestination::NewPages;
        validate_settings(settings, self.target_page_sizes(settings.destination))?;
        if moves_originals && settings.quantity != 1 {
            return Err(
                "Moving originals supports one instance per piece; choose new Pages for multiple quantities"
                    .into(),
            );
        }
        let memory_bytes = settings.memory_mib.saturating_mul(1024 * 1024);
        let mut pieces = self.pieces.clone();
        for piece in &mut pieces {
            piece.quantity = settings.quantity;
            let unit = self
                .source_units
                .get(&piece.piece_id)
                .ok_or("Captured nesting unit is missing")?;
            piece.allowed_rotations_deg = if unit.image_rotation_locked {
                vec![0.0]
            } else {
                aligned_rotations(settings.rotation.angles(), unit.principal_edge_angle_deg)
            };
        }
        if moves_originals && !self.move_missing_dependency_ids.is_empty() {
            let missing = self
                .move_missing_dependency_ids
                .iter()
                .map(|id| {
                    self.member_review
                        .iter()
                        .find(|member| member.id == *id)
                        .map(|member| format!("{} (#{id})", member.name))
                        .unwrap_or_else(|| format!("#{id}"))
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "Select linked sources, guides and results together before moving originals: {missing}"
            ));
        }
        let sheets = match settings.destination {
            NestingDestination::NewPages => vec![Sheet {
                sheet_id: format!("page-template:{}", self.job_id),
                size_mm: self.page_size,
                quantity: settings.max_pages,
                obstacles: Vec::new(),
            }],
            NestingDestination::ActivePage => {
                let page = self
                    .job_pages
                    .iter()
                    .find(|page| page.page_id == self.active_page)
                    .ok_or("The captured active Page is no longer available")?;
                vec![captured_page_sheet(page)]
            }
            NestingDestination::ExistingJobPages => {
                if self.job_pages.is_empty() {
                    return Err("The active Job has no existing Pages available for nesting".into());
                }
                self.job_pages.iter().map(captured_page_sheet).collect()
            }
        };
        let target_page_count = sheets.len() as u32;
        Ok(NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: format!("nest:{}:{}", self.job_id, self.source_revision),
            document_id: self.document_id.clone(),
            document_revision: self.source_revision,
            job_id: self.job_id.to_string(),
            pieces,
            sheets,
            options: NestOptions {
                prefer_common_lines: settings.objective == NestingObjective::SharedCuts,
                spacing_mm: settings.effective_spacing_mm(),
                edge_margin_mm: settings.edge_margin_mm,
                allow_parts_in_holes: settings.allow_parts_in_holes,
                incomplete_policy: if settings.allow_incomplete {
                    IncompletePolicy::AllowPartial
                } else {
                    IncompletePolicy::RejectPartial
                },
                max_pages: match settings.destination {
                    NestingDestination::NewPages => settings.max_pages,
                    NestingDestination::ActivePage | NestingDestination::ExistingJobPages => {
                        target_page_count
                    }
                },
                max_candidates: DEFAULT_MAX_CANDIDATES,
                max_axis_candidates: DEFAULT_AXIS_CANDIDATES,
            },
            work_budget: WorkBudget {
                max_input_bytes: memory_bytes / 2,
                max_vertices: (memory_bytes / 2 / 128).max(3),
                max_search_time_ms: settings.duration.milliseconds(settings.custom_seconds),
                max_strategies: 4,
            },
        })
    }

    fn target_page_sizes(&self, destination: NestingDestination) -> Vec<[f64; 2]> {
        match destination {
            NestingDestination::NewPages => vec![self.page_size],
            NestingDestination::ActivePage => self
                .job_pages
                .iter()
                .find(|page| page.page_id == self.active_page)
                .map(|page| vec![page.size])
                .unwrap_or_default(),
            NestingDestination::ExistingJobPages => {
                self.job_pages.iter().map(|page| page.size).collect()
            }
        }
    }

    pub(crate) fn sheet_size(&self, sheet_instance_id: &str) -> [f64; 2] {
        existing_page_id(sheet_instance_id)
            .and_then(|id| self.job_pages.iter().find(|page| page.page_id == id))
            .map(|page| page.size)
            .unwrap_or(self.page_size)
    }
}

fn captured_page_sheet(page: &CapturedNestingPage) -> Sheet {
    Sheet {
        sheet_id: format!("existing-page:{}", page.page_id),
        size_mm: page.size,
        quantity: 1,
        obstacles: page.obstacles.clone(),
    }
}

fn expand_explicit_groups(
    document: &Document,
    selected: &BTreeSet<u64>,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<BTreeSet<u64>, String> {
    let mut expanded = selected.clone();
    loop {
        let before = expanded.len();
        for group in &document.groups {
            checkpoint()?;
            if group.member_ids.iter().any(|id| expanded.contains(id)) {
                expanded.extend(group.member_ids.iter().copied());
            }
        }
        if expanded.len() == before {
            return Ok(expanded);
        }
    }
}

fn dependency_group_closure(
    document: &Document,
    selected: &BTreeSet<u64>,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<BTreeSet<u64>, String> {
    let mut closure = selected.clone();
    loop {
        let before = closure.len();
        checkpoint()?;
        closure = expand_explicit_groups(document, &closure, checkpoint)?;
        closure = crate::linked_artwork::dependency_closure_with_checkpoint(
            &document.linked_artwork,
            &closure.iter().copied().collect::<Vec<_>>(),
            checkpoint,
        )?;
        if closure.len() > MAX_DOCUMENT_OBJECTS {
            return Err("Nesting dependency closure exceeds the document object limit".into());
        }
        if closure.len() == before {
            return Ok(closure);
        }
    }
}

fn dependency_components(
    document: &Document,
    closure: &BTreeSet<u64>,
    internal_edges: &[[u64; 2]],
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<Vec<u64>>, String> {
    let mut adjacency = closure
        .iter()
        .map(|id| (*id, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    let mut connect = |members: &[u64]| -> Result<(), String> {
        checkpoint()?;
        let Some(first) = members.first().copied() else {
            return Ok(());
        };
        for other in members.iter().copied().skip(1) {
            checkpoint()?;
            if closure.contains(&first) && closure.contains(&other) {
                adjacency.get_mut(&first).unwrap().insert(other);
                adjacency.get_mut(&other).unwrap().insert(first);
            }
        }
        Ok(())
    };
    for edge in internal_edges {
        connect(edge)?;
    }
    for group in &document.groups {
        connect(&group.member_ids)?;
    }
    for link in &document.linked_artwork {
        connect(&link.endpoint_ids())?;
    }
    let order = document
        .objects
        .iter()
        .enumerate()
        .map(|(index, object)| (object.id, index))
        .collect::<HashMap<_, _>>();
    let mut remaining = closure.clone();
    let mut result = Vec::new();
    while let Some(seed) = remaining.iter().next().copied() {
        let mut component = BTreeSet::new();
        let mut pending = vec![seed];
        while let Some(id) = pending.pop() {
            checkpoint()?;
            if !component.insert(id) {
                continue;
            }
            if let Some(neighbours) = adjacency.get(&id) {
                pending.extend(neighbours.iter().rev().copied());
            }
        }
        remaining.retain(|id| !component.contains(id));
        let mut members = component.into_iter().collect::<Vec<_>>();
        members.sort_by_key(|id| order.get(id).copied().unwrap_or(usize::MAX));
        result.push(members);
    }
    Ok(result)
}

fn principal_edge_angle(
    objects: &HashMap<u64, &Object>,
    member_ids: &[u64],
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Option<f64>, String> {
    let mut best = None::<(f64, f64)>;
    for id in member_ids {
        checkpoint()?;
        let Some(object) = objects.get(id) else {
            continue;
        };
        if matches!(object.geometry, Geometry::Image { .. }) {
            continue;
        }
        let path = object.path();
        for segment in path.segments() {
            checkpoint()?;
            if let PathSeg::Line(line) = segment {
                let delta = line.p1 - line.p0;
                let length2 = delta.x * delta.x + delta.y * delta.y;
                if length2 > 1e-16
                    && best.is_none_or(|(length, _)| length2.total_cmp(&length).is_ge())
                {
                    best = Some((length2, delta.y.atan2(delta.x).to_degrees()));
                }
            }
        }
    }
    Ok(best.map(|(_, angle)| angle))
}

fn aligned_rotations(mut rotations: Vec<f64>, principal_edge_angle: Option<f64>) -> Vec<f64> {
    if rotations.len() <= 1 {
        return rotations;
    }
    if let Some(angle) = principal_edge_angle {
        let aligned = rotations
            .iter()
            .map(|rotation| (rotation - angle).rem_euclid(360.0))
            .collect::<Vec<_>>();
        rotations.extend(aligned);
    }
    let mut unique = Vec::<f64>::new();
    for rotation in rotations {
        let normalized = rotation.rem_euclid(360.0);
        if !unique.iter().any(|existing| {
            ((normalized - *existing + 180.0).rem_euclid(360.0) - 180.0).abs() < 1e-7
        }) {
            unique.push(normalized);
        }
    }
    unique
}

/// Requested artwork that cannot form a nesting piece on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutlineLessArtwork {
    pub id: u64,
    pub name: String,
}

/// A unit with material that also moves artwork without its own outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CarryingUnit {
    pub member_ids: Vec<u64>,
    /// Members that contribute no material outline.
    pub carried: usize,
}

/// Why a nesting capture produced no draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CaptureError {
    /// At least one requested unit has no closed material outline. The capture
    /// never packs such a unit by bounds, closes it or drops it on its own.
    NoMaterialOutline {
        artwork: Vec<OutlineLessArtwork>,
        /// Units that did capture a material outline.
        nestable_units: usize,
        /// The request without the outline-less units, explicit even when the
        /// original request meant every visible object of the active Page.
        remaining_ids: Vec<u64>,
        /// Valid units that carry artwork without an outline of its own.
        carrying_units: Vec<CarryingUnit>,
        detail: String,
    },
    Other(String),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoMaterialOutline { detail, .. } | Self::Other(detail) => {
                formatter.write_str(detail)
            }
        }
    }
}

impl From<String> for CaptureError {
    fn from(detail: String) -> Self {
        Self::Other(detail)
    }
}

impl From<&str> for CaptureError {
    fn from(detail: &str) -> Self {
        Self::Other(detail.into())
    }
}

impl From<CaptureError> for String {
    fn from(error: CaptureError) -> Self {
        error.to_string()
    }
}

#[cfg(test)]
pub(crate) fn capture_document(
    document: &Document,
    source_revision: u64,
    selected_ids: &[u64],
    tolerance_mm: f64,
) -> Result<CapturedNestingDraft, CaptureError> {
    capture_document_cancellable(
        document,
        source_revision,
        selected_ids,
        tolerance_mm,
        true,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub(crate) fn capture_document_cancellable(
    document: &Document,
    source_revision: u64,
    selected_ids: &[u64],
    tolerance_mm: f64,
    keep_internal_objects: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<CapturedNestingDraft, CaptureError> {
    let checkpoint = &|| -> Result<(), String> {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            Err("Nesting capture cancelled".into())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    document.validate()?;
    checkpoint()?;
    crate::linked_artwork::require_fresh_with_checkpoint(
        document,
        &document.linked_artwork,
        checkpoint,
    )?;
    if !tolerance_mm.is_finite() || !(0.001..=1.0).contains(&tolerance_mm) {
        return Err("Geometry tolerance must be between 0.001 and 1 mm".into());
    }
    let active_page = document.active_page_record()?;
    let requested: BTreeSet<u64> = if selected_ids.is_empty() {
        document
            .active_objects()
            .filter(|object| object.visible && !object.is_no_go())
            .map(|object| object.id)
            .collect()
    } else {
        selected_ids.iter().copied().collect()
    };
    if requested.is_empty() {
        return Err("Create artwork on the active Page or select pieces to nest".into());
    }
    if document
        .objects
        .iter()
        .any(|o| requested.contains(&o.id) && o.is_no_go())
    {
        return Err("Select pieces to nest, not fixed no-go zones".into());
    }
    let objects: HashMap<u64, &Object> = document.objects.iter().map(|o| (o.id, o)).collect();
    if requested.iter().any(|id| !objects.contains_key(id)) {
        return Err("Nesting selection contains missing artwork".into());
    }
    let explicit_group_selection = expand_explicit_groups(document, &requested, checkpoint)?;
    let initial_closure = dependency_group_closure(document, &requested, checkpoint)?;
    let (closure, internal_edges) = if keep_internal_objects {
        containment::expand(document, &initial_closure, tolerance_mm, checkpoint)?
    } else {
        (initial_closure, Vec::new())
    };
    if closure.iter().any(|id| !objects.contains_key(id)) {
        return Err("Nesting dependency closure contains missing artwork".into());
    }
    let mut auto_selection = explicit_group_selection;
    auto_selection.extend(internal_edges.iter().map(|edge| edge[1]));
    let auto_selection = expand_explicit_groups(document, &auto_selection, checkpoint)?;
    let move_missing_dependency_ids = closure
        .difference(&auto_selection)
        .copied()
        .collect::<Vec<_>>();
    let components = dependency_components(document, &closure, &internal_edges, checkpoint)?;

    let mut pieces = Vec::new();
    let mut outline_less = Vec::<(String, Vec<u64>)>::new();
    let mut carrying_units = Vec::new();
    let mut protruding_followers = 0usize;
    let mut source_units = BTreeMap::new();
    let mut display_vertices = 0usize;
    for member_ids in components {
        checkpoint()?;
        let groups = document
            .groups
            .iter()
            .filter(|group| group.member_ids.iter().any(|id| member_ids.contains(id)))
            .map(|group| CapturedGroup {
                id: group.id,
                parent_id: group.parent_id,
                name: group.name.clone(),
                member_ids: group.member_ids.clone(),
            })
            .collect::<Vec<_>>();
        let link_ids = document
            .linked_artwork
            .iter()
            .filter(|link| link.endpoint_ids().iter().any(|id| member_ids.contains(id)))
            .map(|link| link.id)
            .collect::<Vec<_>>();
        let piece_id = if groups.len() == 1 && groups[0].member_ids.len() == member_ids.len() {
            format!("group:{}", groups[0].id)
        } else if member_ids.len() == 1 {
            format!("object:{}", member_ids[0])
        } else {
            format!("unit:{}", member_ids[0])
        };
        let mut regions = Vec::new();
        let mut carried = Vec::new();
        for id in &member_ids {
            checkpoint()?;
            let object = objects
                .get(id)
                .ok_or_else(|| format!("Artwork object {id} no longer exists"))?;
            if document.location_job(object.location) != Some(document.active_job) {
                return Err("Every nested member must belong to the active Job".into());
            }
            if object.nesting_role == ArtworkNestingRole::Follower {
                carried.push(*id);
                continue;
            }
            let outlined = regions.len();
            regions.extend(capture_material_regions(
                object,
                tolerance_mm,
                format!("object:{}:revision:{source_revision}", object.id),
                checkpoint,
            )?);
            if regions.len() == outlined {
                carried.push(*id);
            }
        }
        if member_ids.len() > 1 {
            sparkline_nesting::rigid::remove_covered_regions(&mut regions, &|| {
                checkpoint().map_err(|_| sparkline_nesting::service::NestError::Cancelled)
            })
            .map_err(|e| e.to_string())?;
        }
        if regions.is_empty() {
            outline_less.push((piece_id, member_ids));
            continue;
        }
        if !carried.is_empty() {
            carrying_units.push(CarryingUnit {
                member_ids: member_ids.clone(),
                carried: carried.len(),
            });
        }
        // What the unit carries outside its own material keeps other pieces
        // away without becoming material.
        let mut clearance = Vec::with_capacity(carried.len());
        for id in &carried {
            checkpoint()?;
            clearance.push(carried_clearance(objects[id], tolerance_mm, checkpoint)?);
        }
        let clearance = sparkline_nesting::rigid::uncovered_clearance(&regions, clearance, &|| {
            checkpoint().map_err(|_| sparkline_nesting::service::NestError::Cancelled)
        })
        .map_err(|e| e.to_string())?;
        protruding_followers += clearance.len();
        let bounds = region_bounds(&regions);
        let pivot = Point {
            x: (bounds[0] + bounds[2]) * 0.5,
            y: (bounds[1] + bounds[3]) * 0.5,
        };
        let locations = member_ids
            .iter()
            .filter_map(|id| objects.get(id).map(|object| object.location))
            .collect::<HashSet<_>>();
        if locations.len() != 1 {
            return Err(format!(
                "{piece_id} crosses Page or Unplaced owners and cannot move as one rigid unit"
            )
            .into());
        }
        let original_page = locations.iter().next().and_then(|location| match location {
            ArtworkLocation::Page(page) => Some(*page),
            ArtworkLocation::Unplaced { .. } => None,
        });
        let image_rotation_locked = member_ids.iter().any(|id| {
            objects
                .get(id)
                .is_some_and(|object| matches!(object.geometry, Geometry::Image { .. }))
        });
        let principal_edge_angle_deg = principal_edge_angle(&objects, &member_ids, checkpoint)?;
        let member_strings = member_ids.iter().map(u64::to_string).collect();
        pieces.push(Piece {
            clearance,
            piece_id: piece_id.clone(),
            member_ids: member_strings,
            group_id: (member_ids.len() > 1).then(|| piece_id.clone()),
            regions,
            quantity: 1,
            pivot_mm: Some(pivot),
            allowed_rotations_deg: if image_rotation_locked {
                vec![0.0]
            } else {
                aligned_rotations(vec![0.0, 90.0], principal_edge_angle_deg)
            },
        });
        let preview_lines = containment::display_lines(&member_ids, &objects, checkpoint)?;
        display_vertices += preview_lines.iter().map(Vec::len).sum::<usize>();
        if display_vertices > 200_000 {
            return Err("Nesting source preview exceeds its display vertex budget".into());
        }
        source_units.insert(
            piece_id,
            CapturedSourceUnit {
                preview_lines,
                fill_supported: link_ids.is_empty()
                    && !document
                        .box_copies
                        .iter()
                        .any(|c| member_ids.contains(&c.member.object_id))
                    && !document.groups.iter().any(|g| {
                        g.source.is_some() && g.member_ids.iter().any(|id| member_ids.contains(id))
                    }),
                copy_bytes: fill::copy_budget(
                    &member_ids
                        .iter()
                        .filter_map(|id| objects.get(id).copied())
                        .collect::<Vec<_>>(),
                    cancel,
                )?,
                member_ids,
                groups,
                link_ids,
                pivot,
                original_page,
                image_rotation_locked,
                principal_edge_angle_deg,
            },
        );
    }
    if !outline_less.is_empty() {
        let members: BTreeSet<u64> = outline_less
            .iter()
            .flat_map(|(_, member_ids)| member_ids.iter().copied())
            .collect();
        return Err(CaptureError::NoMaterialOutline {
            artwork: members
                .iter()
                .filter_map(|id| objects.get(id))
                .map(|object| OutlineLessArtwork {
                    id: object.id,
                    name: object.name.clone(),
                })
                .collect(),
            nestable_units: pieces.len(),
            remaining_ids: requested.difference(&members).copied().collect(),
            carrying_units,
            detail: outline_less
                .iter()
                .map(|(piece_id, _)| {
                    format!(
                        "{piece_id} has no physical material outline; follower or open artwork must belong to a rigid group with material"
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        });
    }
    if pieces.is_empty() {
        return Err("No supported closed artwork was captured".into());
    }
    let captured_members: BTreeSet<u64> = source_units
        .values()
        .flat_map(|unit| unit.member_ids.iter().copied())
        .collect();
    let mut job_pages = Vec::new();
    for page in document
        .pages
        .iter()
        .filter(|page| page.job_id == document.active_job)
    {
        checkpoint()?;
        let mut obstacles = Vec::new();
        let mut no_go_ranges = Vec::new();
        for object in document
            .objects_at(ArtworkLocation::Page(page.id))
            .filter(|object| {
                (object.visible || object.is_no_go())
                    && !captured_members.contains(&object.id)
                    && object.nesting_role != ArtworkNestingRole::Follower
            })
        {
            let start = obstacles.len();
            obstacles.extend(capture_material_regions(
                object,
                tolerance_mm,
                format!("obstacle:{}:revision:{source_revision}", object.id),
                checkpoint,
            )?);
            if object.is_no_go() {
                no_go_ranges.push(start..obstacles.len());
            }
        }
        job_pages.push(CapturedNestingPage {
            page_id: page.id,
            name: page.name.clone(),
            size: page.size,
            obstacles,
            no_go_ranges,
        });
    }
    let mut member_roles = closure
        .iter()
        .map(|id| {
            let object = objects[id];
            let base = if object.nesting_role == ArtworkNestingRole::Follower {
                CapturedMemberRole::Follower
            } else {
                CapturedMemberRole::Material
            };
            (*id, BTreeSet::from([base]))
        })
        .collect::<BTreeMap<_, _>>();
    for link in &document.linked_artwork {
        checkpoint()?;
        let endpoints = link.endpoint_ids();
        if !endpoints.iter().any(|id| closure.contains(id)) {
            continue;
        }
        for id in link.geometry_source_ids() {
            member_roles
                .get_mut(&id)
                .ok_or("Linked source is outside the nesting closure")?
                .insert(CapturedMemberRole::LinkedSource);
        }
        if let LinkKind::PathArray(spec) = &link.kind {
            member_roles
                .get_mut(&spec.guide_id)
                .ok_or("Linked guide is outside the nesting closure")?
                .insert(CapturedMemberRole::LinkedGuide);
        }
        member_roles
            .get_mut(&link.output_id)
            .ok_or("Linked result is outside the nesting closure")?
            .insert(CapturedMemberRole::LinkedOutput);
    }
    let member_review: Vec<CapturedMemberReview> = document
        .objects
        .iter()
        .filter(|object| closure.contains(&object.id))
        .map(|object| CapturedMemberReview {
            id: object.id,
            name: object.name.clone(),
            auto_included: !requested.contains(&object.id),
            roles: member_roles
                .remove(&object.id)
                .unwrap_or_default()
                .into_iter()
                .collect(),
        })
        .collect();
    let group_review = document
        .groups
        .iter()
        .filter(|group| group.member_ids.iter().any(|id| closure.contains(id)))
        .map(|group| group.name.clone())
        .collect();
    let material_is_line = member_review
        .iter()
        .filter(|member| member.roles.contains(&CapturedMemberRole::Material))
        .all(|member| {
            document
                .objects
                .iter()
                .find(|object| object.id == member.id)
                .and_then(|object| document.layer(object.layer_id))
                .is_some_and(|layer| {
                    layer.is_processing_output()
                        && layer.program.stages().iter().any(|stage| {
                            stage.enabled && stage.recipe.mode == crate::document::LayerMode::Line
                        })
                })
        });
    let common_recipe = if material_is_line {
        crate::common_line::qualify_document_lines(document, cancel)
    } else {
        Err("Common-line material requires compatible enabled Line processing".into())
    };
    checkpoint()?;
    Ok(CapturedNestingDraft {
        source_object_count: document.objects.len(),
        keep_internal_objects,
        source_revision,
        common_recipe,
        document_id: format!("studio-job:{}", document.active_job),
        job_id: document.active_job,
        active_page: document.active_page,
        page_size: active_page.size,
        job_pages,
        pieces,
        source_units,
        member_review,
        group_review,
        protruding_followers,
        move_missing_dependency_ids,
    })
}

#[cfg(test)]
pub(crate) fn publish_new_pages(
    document: &Document,
    current_revision: u64,
    capture: &CapturedNestingDraft,
    outcome: &NestOutcome,
    allow_incomplete: bool,
) -> Result<PublishedNesting, String> {
    let settings = NestingSettings {
        allow_incomplete,
        destination: NestingDestination::NewPages,
        ..NestingSettings::default()
    };
    publish_layout(document, current_revision, capture, outcome, &settings)
}

pub(crate) fn publish_layout(
    document: &Document,
    current_revision: u64,
    capture: &CapturedNestingDraft,
    outcome: &NestOutcome,
    settings: &NestingSettings,
) -> Result<PublishedNesting, String> {
    publish_layout_cancellable(
        document,
        current_revision,
        capture,
        outcome,
        settings,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub(crate) fn publish_layout_cancellable(
    document: &Document,
    current_revision: u64,
    capture: &CapturedNestingDraft,
    outcome: &NestOutcome,
    settings: &NestingSettings,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<PublishedNesting, String> {
    let checkpoint = &|| {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            Err("Nesting publication cancelled".into())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    if settings.objective == NestingObjective::SharedCuts || settings.fill_sheet {
        let request = capture.request(settings)?;
        sparkline_nesting::verify_outcome(&request, outcome).map_err(|error| error.to_string())?;
        if settings.fill_sheet {
            sparkline_nesting::equal_sets::verify_counts(&request, outcome)
                .map_err(|e| e.to_string())?;
        }
    }
    let allow_incomplete = settings.allow_incomplete || settings.fill_sheet;
    let destination = settings.destination;
    let available = document
        .objects
        .iter()
        .map(|object| object.id.to_string())
        .collect::<HashSet<_>>();
    let commands = if outcome.complete {
        prepare_apply(outcome, &capture.document_id, current_revision, &available)
            .map_err(|error| error.to_string())?
    } else {
        if !allow_incomplete {
            return Err(
                "The proposal leaves pieces unplaced; enable incomplete layouts before Apply"
                    .into(),
            );
        }
        prepare_partial_apply(outcome, capture, current_revision, &available)?
    };
    if current_revision != capture.source_revision {
        return Err("Artwork or Pages changed; calculate the layout again".into());
    }

    let mut published = if settings.fill_sheet {
        if commands.is_empty() {
            return Err("No verified copy fits on the sheet".into());
        }
        publish_copies_on_new_pages(document, capture, commands, settings, checkpoint)?
    } else {
        match destination {
            NestingDestination::NewPages => {
                publish_copies_on_new_pages(document, capture, commands, settings, checkpoint)
            }
            NestingDestination::ActivePage => {
                if !outcome.complete {
                    verify_partial_move_clearance(capture, outcome, settings)?;
                }
                publish_rearranged_existing_pages(
                    document,
                    capture,
                    commands,
                    true,
                    outcome.complete,
                    checkpoint,
                )
            }
            NestingDestination::ExistingJobPages => {
                if !outcome.complete {
                    verify_partial_move_clearance(capture, outcome, settings)?;
                }
                publish_rearranged_existing_pages(
                    document,
                    capture,
                    commands,
                    false,
                    outcome.complete,
                    checkpoint,
                )
            }
        }?
    };
    if destination != NestingDestination::NewPages {
        let selected: HashSet<_> = published.selected_ids.iter().copied().collect();
        for copy in &mut published.document.box_copies {
            checkpoint()?;
            if selected.contains(&copy.member.object_id) {
                copy.clearance = Some(box_clearance(settings));
            }
        }
        published.document.validate()?;
    }
    if settings.objective == NestingObjective::SharedCuts
        && matches!(capture.common_recipe, Ok(Some(_)))
    {
        crate::common_line::qualify_document_lines(&published.document, cancel)?;
        let job = published
            .document
            .jobs
            .iter_mut()
            .find(|job| job.id == capture.job_id)
            .ok_or("Nesting Job is no longer available")?;
        let mut policy = job
            .optimization
            .as_ref()
            .map(|profile| profile.settings.clone())
            .unwrap_or_default();
        policy.enabled = true;
        policy.remove_shared_cuts = true;
        job.optimization = Some(crate::path_optimization::OptimizationProfile::new(policy)?);
        published.document.validate()?;
    }
    checkpoint()?;
    Ok(published)
}

fn box_clearance(settings: &NestingSettings) -> crate::document::BoxCopyClearance {
    crate::document::BoxCopyClearance {
        spacing_mm: settings.effective_spacing_mm(),
        margin_mm: settings.edge_margin_mm,
        tolerance_mm: settings.tolerance_mm,
        parts_in_holes: settings.allow_parts_in_holes,
    }
}

fn publish_copies_on_new_pages(
    document: &Document,
    capture: &CapturedNestingDraft,
    commands: Vec<HostPlacementCommand>,
    settings: &NestingSettings,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<PublishedNesting, String> {
    checkpoint()?;
    let mut draft = document.clone();
    checkpoint()?;
    let mut sheet_instances: Vec<String> = commands
        .iter()
        .map(|command| command.target_sheet_instance_id.clone())
        .collect();
    sheet_instances.sort_by_key(|id| sheet_index(id).unwrap_or(usize::MAX));
    sheet_instances.dedup();
    let mut pages = HashMap::<String, PageId>::new();
    for (index, sheet) in sheet_instances.iter().enumerate() {
        checkpoint()?;
        if settings.fill_sheet {
            if existing_page_id(sheet) != Some(capture.active_page) {
                return Err("Fill must target the active Page".into());
            }
            pages.insert(sheet.clone(), capture.active_page);
            continue;
        }
        let origin = crate::workspace_canvas::suggest_page_origin(&draft, capture.job_id);
        let page = draft.add_page(
            capture.job_id,
            &format!("Nesting {}", index + 1),
            capture.page_size,
            origin,
        )?;
        pages.insert(sheet.clone(), page);
    }

    let originals: HashMap<u64, Object> = document
        .objects
        .iter()
        .cloned()
        .map(|object| (object.id, object))
        .collect();
    let mut selected_ids = Vec::new();
    let mut reused_types = HashSet::new();
    for command in commands {
        let reuse = settings.fill_sheet && reused_types.insert(command.source_piece_id.clone());
        checkpoint()?;
        let unit = capture
            .source_units
            .get(&command.source_piece_id)
            .ok_or_else(|| format!("Missing captured source {}", command.source_piece_id))?;
        let page = *pages
            .get(&command.target_sheet_instance_id)
            .ok_or("Nesting result references an unknown destination Page")?;
        let transform = rigid_transform(unit, &command)?;
        let mut object_ids = HashMap::new();
        let mut copies = Vec::with_capacity(unit.member_ids.len());
        for source_id in &unit.member_ids {
            checkpoint()?;
            let mut copy = originals
                .get(source_id)
                .cloned()
                .ok_or_else(|| format!("Source artwork {source_id} no longer exists"))?;
            let id = if reuse { *source_id } else { draft.next_id };
            if !reuse {
                draft.next_id = draft
                    .next_id
                    .checked_add(1)
                    .ok_or("Artwork identifier overflow")?;
            }
            copy.id = id;
            if !reuse {
                copy.name = format!("{} (nested)", copy.name);
            }
            copy.location = ArtworkLocation::Page(page);
            copy.placement = copy.placement.then(transform)?;
            object_ids.insert(*source_id, id);
            selected_ids.push(id);
            copies.push(copy);
        }
        for copy in &mut copies {
            checkpoint()?;
            remap_content_ids(&mut copy.content_source, &object_ids);
        }
        if reuse {
            draft.objects.retain(|o| !unit.member_ids.contains(&o.id));
        }
        draft.objects.extend(copies);

        let mut group_ids = HashMap::new();
        for group in &unit.groups {
            let id = if reuse {
                group.id
            } else {
                let id = draft.next_group_id;
                draft.next_group_id = id.checked_add(1).ok_or("Group identifier overflow")?;
                id
            };
            group_ids.insert(group.id, id);
        }
        for group in &unit.groups {
            checkpoint()?;
            if reuse {
                draft.groups.retain(|g| g.id != group.id);
            }
            draft.groups.push(Group {
                id: group_ids[&group.id],
                parent_id: group.parent_id.and_then(|id| group_ids.get(&id).copied()),
                location: ArtworkLocation::Page(page),
                name: group.name.clone(),
                source: None,
                member_ids: group
                    .member_ids
                    .iter()
                    .map(|id| {
                        object_ids
                            .get(id)
                            .copied()
                            .ok_or("Captured group member is missing")
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            });
        }
        draft.normalize_group_order()?;
        let mut remapped = crate::linked_artwork::remap_links(
            &document.linked_artwork,
            &object_ids,
            &mut draft.next_link_id,
        )?;
        for link in &mut remapped {
            checkpoint()?;
            adapt_link_frame(link, transform)?;
        }
        draft.linked_artwork.extend(remapped);
        let lineage = crate::document::box_copies::BoxLineageSnapshot::capture(
            document,
            &object_ids.keys().copied().collect(),
        );
        crate::document::box_copies::record_copies(
            &mut draft,
            &lineage,
            &object_ids,
            false,
            Some(box_clearance(settings)),
            false,
            false,
        )?;
    }
    if let Some(page) = sheet_instances.first().and_then(|sheet| pages.get(sheet)) {
        draft.set_active_page(*page)?;
    }
    draft.validate()?;
    crate::linked_artwork::require_fresh_with_checkpoint(
        &draft,
        &draft.linked_artwork,
        checkpoint,
    )?;
    checkpoint()?;
    Ok(PublishedNesting {
        document: draft,
        selected_ids,
    })
}

fn publish_rearranged_existing_pages(
    document: &Document,
    capture: &CapturedNestingDraft,
    commands: Vec<HostPlacementCommand>,
    active_page_only: bool,
    require_complete: bool,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<PublishedNesting, String> {
    if commands.is_empty() || (require_complete && commands.len() != capture.source_units.len()) {
        return Err("The reviewed layout does not place every captured original".into());
    }
    let allowed_pages: BTreeSet<PageId> =
        capture.job_pages.iter().map(|page| page.page_id).collect();

    checkpoint()?;
    let mut draft = document.clone();
    checkpoint()?;
    let mut moved = BTreeSet::new();
    let mut selected_ids = Vec::new();
    for command in commands {
        checkpoint()?;
        let target_page = existing_page_id(&command.target_sheet_instance_id)
            .ok_or("The reviewed layout references an invalid existing Page")?;
        if !allowed_pages.contains(&target_page)
            || (active_page_only && target_page != capture.active_page)
        {
            return Err(if active_page_only {
                "The reviewed layout does not target exactly the active Page".into()
            } else {
                "The reviewed layout targets a Page outside the active Job".into()
            });
        }
        let unit = capture
            .source_units
            .get(&command.source_piece_id)
            .ok_or_else(|| format!("Missing captured source {}", command.source_piece_id))?;
        let transform = rigid_transform(unit, &command)?;
        for source_id in &unit.member_ids {
            checkpoint()?;
            if !moved.insert(*source_id) {
                return Err(format!(
                    "Source artwork {source_id} is placed more than once"
                ));
            }
            let object = draft
                .objects
                .iter_mut()
                .find(|object| object.id == *source_id)
                .ok_or_else(|| format!("Source artwork {source_id} no longer exists"))?;
            object.location = ArtworkLocation::Page(target_page);
            object.placement = object.placement.then(transform)?;
            selected_ids.push(*source_id);
        }
        for source_group in &unit.groups {
            let group = draft
                .groups
                .iter_mut()
                .find(|group| group.id == source_group.id)
                .ok_or_else(|| format!("Source group {} no longer exists", source_group.id))?;
            group.location = ArtworkLocation::Page(target_page);
        }
        for link_id in &unit.link_ids {
            checkpoint()?;
            let link = draft
                .linked_artwork
                .iter_mut()
                .find(|link| link.id == *link_id)
                .ok_or_else(|| format!("Linked artwork {link_id} no longer exists"))?;
            adapt_link_frame(link, transform)?;
        }
    }
    let expected_members: BTreeSet<_> = capture
        .source_units
        .values()
        .flat_map(|unit| unit.member_ids.iter().copied())
        .collect();
    if !moved.is_subset(&expected_members) || (require_complete && moved != expected_members) {
        return Err("The reviewed layout does not place every captured original".into());
    }
    if active_page_only {
        draft.set_active_page(capture.active_page)?;
    }
    draft.validate()?;
    crate::linked_artwork::require_fresh_with_checkpoint(
        &draft,
        &draft.linked_artwork,
        checkpoint,
    )?;
    checkpoint()?;
    Ok(PublishedNesting {
        document: draft,
        selected_ids,
    })
}

fn rigid_transform(
    unit: &CapturedSourceUnit,
    command: &HostPlacementCommand,
) -> Result<AffinePlacement, String> {
    AffinePlacement::identity()
        .rotate_about_world(
            command.transform.rotation_deg.to_radians(),
            KPoint::new(unit.pivot.x, unit.pivot.y),
        )?
        .translate_world([
            command.transform.translation_mm.x,
            command.transform.translation_mm.y,
        ])
}

fn adapt_link_frame(link: &mut LinkedArtwork, transform: AffinePlacement) -> Result<(), String> {
    if let Some(frame) = &mut link.clone_frame {
        frame.coordinate_frame = frame.coordinate_frame.then(transform)?;
        frame.accepted_primary_placement = frame.accepted_primary_placement.then(transform)?;
    }
    if let LinkKind::PathArray(spec) = &mut link.kind {
        spec.creation_frame = spec.creation_frame.then(transform)?;
    }
    Ok(())
}

fn remap_content_ids(content: &mut Option<ContentSource>, ids: &HashMap<u64, u64>) {
    fn visit(content: &mut ContentSource, ids: &HashMap<u64, u64>) {
        match content {
            ContentSource::TextOnPath(source) => {
                source.source_text_id = source.source_text_id.and_then(|id| ids.get(&id).copied());
                source.source_path_id = source.source_path_id.and_then(|id| ids.get(&id).copied());
            }
            ContentSource::Effects(source) => {
                if let Some(nested) = source.source_content.as_deref_mut() {
                    visit(nested, ids);
                }
            }
            ContentSource::Text(_)
            | ContentSource::Image(_)
            | ContentSource::Code(_)
            | ContentSource::Symbol(_)
            | ContentSource::Drawing(_) => {}
        }
    }
    if let Some(content) = content {
        visit(content, ids);
    }
}

fn verify_partial_move_clearance(
    capture: &CapturedNestingDraft,
    outcome: &NestOutcome,
    settings: &NestingSettings,
) -> Result<(), String> {
    let placed: BTreeSet<_> = outcome
        .placements
        .iter()
        .map(|placement| placement.piece_id.as_str())
        .collect();
    let mut request = capture.request(settings)?;
    for piece in &capture.pieces {
        if placed.contains(piece.piece_id.as_str()) {
            continue;
        }
        let Some(page) = capture
            .source_units
            .get(&piece.piece_id)
            .and_then(|unit| unit.original_page)
        else {
            continue;
        };
        if let Some(sheet) = request
            .sheets
            .iter_mut()
            .find(|sheet| sheet.sheet_id == format!("existing-page:{page}"))
        {
            // Captured regions are already expressed in their Page-local artwork
            // coordinates, including the source object's affine placement. They
            // are therefore the exact unchanged footprint expected by Sheet
            // obstacle verification; no pivot normalization is applied here.
            sheet.obstacles.extend(piece.regions.clone());
        }
    }
    let mut adjusted = outcome.clone();
    let bytes = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
    adjusted.request_sha256 = format!("{:x}", Sha256::digest(bytes));
    sparkline_nesting::verify_outcome(&request, &adjusted)
        .map_err(|error| format!("Partial move would overlap an unchanged original: {error}"))?;
    Ok(())
}

pub(crate) fn existing_page_id(sheet_instance_id: &str) -> Option<PageId> {
    let base = sheet_instance_id.strip_suffix("#1")?;
    base.strip_prefix("existing-page:")?.parse().ok()
}

fn prepare_partial_apply(
    outcome: &NestOutcome,
    capture: &CapturedNestingDraft,
    current_revision: u64,
    available: &HashSet<String>,
) -> Result<Vec<HostPlacementCommand>, String> {
    if !outcome.verification.verified {
        return Err("The partial proposal has no independent verification receipt".into());
    }
    if outcome.document_id != capture.document_id
        || outcome.document_revision != current_revision
        || current_revision != capture.source_revision
    {
        return Err("Artwork or Pages changed; calculate the layout again".into());
    }
    outcome
        .placements
        .iter()
        .map(|placement| {
            let source = capture
                .source_units
                .get(&placement.piece_id)
                .ok_or_else(|| format!("Unknown captured piece {}", placement.piece_id))?;
            let expected: Vec<String> = source.member_ids.iter().map(u64::to_string).collect();
            if placement.member_ids != expected
                || placement
                    .member_ids
                    .iter()
                    .any(|member| !available.contains(member))
            {
                return Err(format!(
                    "{} source membership is stale",
                    placement.instance_id
                ));
            }
            Ok(HostPlacementCommand {
                instance_id: placement.instance_id.clone(),
                source_piece_id: placement.piece_id.clone(),
                source_member_ids: placement.member_ids.clone(),
                target_sheet_instance_id: placement.sheet_instance_id.clone(),
                transform: placement.transform,
            })
        })
        .collect()
}

fn validate_settings(settings: &NestingSettings, page_sizes: Vec<[f64; 2]>) -> Result<(), String> {
    if !settings.spacing_mm.is_finite()
        || settings.spacing_mm < 0.0
        || !settings.edge_margin_mm.is_finite()
        || settings.edge_margin_mm < 0.0
        || page_sizes.is_empty()
        || page_sizes
            .iter()
            .any(|page_size| settings.edge_margin_mm * 2.0 >= page_size[0].min(page_size[1]))
        || settings.quantity == 0
        || (settings.destination == NestingDestination::NewPages && settings.max_pages == 0)
        || settings.memory_mib < 16
        || settings.memory_mib > 512
    {
        return Err("Review spacing, margin, quantity, Page limit and memory budget".into());
    }
    Ok(())
}

pub(crate) fn box_refresh_regions(object: &Object) -> Result<Vec<Region>, String> {
    let bytes = serde_json::to_vec(&(
        &object.geometry,
        object.origin,
        object.size,
        object.placement,
    ))
    .map_err(|e| e.to_string())?;
    capture_material_regions(
        object,
        0.001,
        format!("{:x}", Sha256::digest(bytes)),
        &|| Ok(()),
    )
}

const CLEARANCE_POINT_BUDGET: usize = 20_000;

/// Conservative keep-out for artwork a unit carries without an outline of
/// its own: the convex hull of its path, flattened at the geometry tolerance
/// and widened by the same amount so a straight line still has an area.
fn carried_clearance(
    object: &Object,
    tolerance_mm: f64,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Region, String> {
    let mut points = Vec::<KPoint>::new();
    let mut failure = None;
    kurbo::flatten(
        object.path().elements().iter().copied(),
        tolerance_mm,
        |element| {
            if failure.is_some() {
                return;
            }
            if points.len().is_multiple_of(128) {
                if let Err(error) = checkpoint() {
                    failure = Some(error);
                    return;
                }
            }
            if let PathEl::MoveTo(point) | PathEl::LineTo(point) = element {
                if points.len() >= CLEARANCE_POINT_BUDGET {
                    failure = Some(format!(
                        "object:{} carried outline exceeds its vertex budget",
                        object.id
                    ));
                    return;
                }
                points.push(point);
            }
        },
    );
    if let Some(error) = failure {
        return Err(error);
    }
    if points.is_empty() {
        let bounds = object.bounds();
        points.extend([
            KPoint::new(bounds.x0, bounds.y0),
            KPoint::new(bounds.x1, bounds.y1),
        ]);
    }
    if points
        .iter()
        .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return Err(format!("object:{} has non-finite geometry", object.id));
    }
    let mut widened = Vec::with_capacity(points.len() * 4);
    for point in points {
        for (dx, dy) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            widened.push([point.x + dx * tolerance_mm, point.y + dy * tolerance_mm]);
        }
    }
    Ok(Region {
        outer: convex_hull(widened)
            .into_iter()
            .map(|[x, y]| Point { x, y })
            .collect(),
        holes: Vec::new(),
        authority: GeometryAuthority::ExactPolygon,
    })
}

/// Andrew's monotone chain. Collinear points are dropped.
fn convex_hull(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut hull = Vec::<[f64; 2]>::with_capacity(points.len().min(64));
    for pass in 0..2 {
        let start = hull.len();
        let ordered: Box<dyn Iterator<Item = &[f64; 2]>> = if pass == 0 {
            Box::new(points.iter())
        } else {
            Box::new(points.iter().rev())
        };
        for point in ordered {
            while hull.len() >= start + 2
                && cross(hull[hull.len() - 2], hull[hull.len() - 1], *point) <= 0.0
            {
                hull.pop();
            }
            hull.push(*point);
        }
        hull.pop();
    }
    hull
}

fn capture_material_regions(
    object: &Object,
    tolerance_mm: f64,
    digest: String,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<Region>, String> {
    checkpoint()?;
    match &object.geometry {
        Geometry::Rectangle | Geometry::Image { .. } => {
            let [x, y] = object.origin;
            let [w, h] = object.size;
            let points = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]]
                .map(|[x, y]| object.placement.map_point(KPoint::new(x, y)))
                .map(|point| Point {
                    x: point.x,
                    y: point.y,
                });
            Ok(vec![Region {
                outer: points.into(),
                holes: Vec::new(),
                authority: GeometryAuthority::ExactPolygon,
            }])
        }
        Geometry::Curve { .. } => Ok(Vec::new()),
        Geometry::Ellipse | Geometry::Path { .. } => {
            path_regions(&object.path(), tolerance_mm, digest, checkpoint)
        }
    }
}

/// Preserve existing compound-hole semantics without turning separate objects into waste.
pub(crate) fn source_has_material_holes(
    object: &Object,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<bool, String> {
    let Geometry::Path { ops } = &object.geometry else {
        return Ok(false);
    };
    if ops
        .iter()
        .filter(|op| matches!(op, crate::geometry::Op::Z))
        .take(2)
        .count()
        < 2
    {
        return Ok(false);
    }
    let checkpoint = || {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            Err("Hole classification cancelled".into())
        } else {
            Ok(())
        }
    };
    let Some(contours) = closed_contours(&object.path(), &checkpoint)? else {
        return Ok(false);
    };
    let paths: Vec<_> = contours.iter().map(contour_path).collect();
    let areas: Vec<_> = paths.iter().map(|p| p.area().abs()).collect();
    let mut comparisons = 0usize;
    for (child, contour) in contours.iter().enumerate() {
        let point = KPoint::new(contour.start.x, contour.start.y);
        for parent in 0..contours.len() {
            checkpoint()?;
            comparisons += paths[parent].elements().len();
            if comparisons > 8_000_000 {
                return Err("Compound-hole classification exceeds its comparison budget".into());
            }
            if parent != child
                && areas[parent] > areas[child] + 1e-12
                && paths[parent].winding(point) != 0
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn validate_cutout_program(
    program: &crate::document::ProcessingProgram,
) -> Result<(), String> {
    let stages: Vec<_> = program
        .stages()
        .iter()
        .filter(|s| {
            s.enabled
                && s.recipe.power_percent > 0.
                && s.recipe.mode == crate::document::LayerMode::Line
        })
        .cloned()
        .collect();
    if stages.len() != 1 || program.global_passes() != 1 || stages[0].recipe.passes != 1 {
        return Err(
            "Usable holes currently require one powered Line stage, one pass and one global repeat"
                .into(),
        );
    }
    let line = crate::document::ProcessingProgram::new(stages, 1)?;
    crate::common_line::qualify_program(&line).map_err(|_| "Usable holes currently require plain Line cuts without kerf, leads, bridges, overcut or perforation".to_owned())?;
    Ok(())
}

/// Ordinary artwork with holes cuts with any stages, passes and repeats.
/// Options that move or interrupt a boundary are still refused on it, because
/// they do not yet tell a hole from its outline.
pub(crate) fn validate_hole_artwork_program(
    program: &crate::document::ProcessingProgram,
) -> Result<(), String> {
    for stage in program.stages().iter().filter(|s| {
        s.enabled
            && s.recipe.power_percent > 0.
            && s.recipe.mode == crate::document::LayerMode::Line
    }) {
        let line = crate::document::ProcessingProgram::new(vec![stage.clone()], 1)?;
        crate::common_line::qualify_program(&line).map_err(|_| "Usable holes currently require plain Line cuts without kerf, leads, bridges, overcut or perforation".to_owned())?;
    }
    Ok(())
}

/// Reuse the solver's bounded independent topology admission without searching.
pub(crate) fn validate_stock_regions(
    object: &Object,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<Region>, String> {
    let checkpoint = || {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            Err("Stock contour validation cancelled".to_owned())
        } else {
            Ok(())
        }
    };
    let regions =
        capture_material_regions(object, 0.001, format!("stock:{}", object.id), &checkpoint)?;
    if regions.is_empty() {
        return Err("Stock requires closed material contours".into());
    }
    let request = NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "stock-validation".into(),
        document_id: "stock".into(),
        document_revision: 0,
        job_id: "stock".into(),
        pieces: vec![Piece {
            clearance: Vec::new(),
            piece_id: "stock".into(),
            member_ids: vec![object.id.to_string()],
            group_id: None,
            regions: regions.clone(),
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.],
        }],
        sheets: vec![Sheet {
            sheet_id: "stock".into(),
            size_mm: [10000., 10000.],
            quantity: 1,
            obstacles: vec![],
        }],
        options: NestOptions::default(),
        work_budget: WorkBudget::default(),
    };
    sparkline_nesting::service::validate_request_with_checkpoint(&request, &|| {
        checkpoint().map_err(|_| sparkline_nesting::service::NestError::Cancelled)
    })
    .map_err(|e| e.to_string())?;
    Ok(regions)
}

fn path_regions(
    path: &BezPath,
    tolerance_mm: f64,
    digest: String,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<Region>, String> {
    checkpoint()?;
    let Some(contours) = closed_contours(path, checkpoint)? else {
        return Ok(Vec::new());
    };
    let paths: Vec<_> = contours.iter().map(contour_path).collect();
    let areas: Vec<_> = paths.iter().map(|path| path.area().abs()).collect();
    if areas.iter().any(|area| !area.is_finite() || *area <= 1e-12) {
        return Err("Closed path contains a collapsed material contour".into());
    }
    // A strict containment forest preserves disconnected material islands, holes,
    // and islands inside holes. The final independent nesting verifier still owns
    // intersection and clearance acceptance; no bounding-box material is invented.
    let mut parents = vec![None; contours.len()];
    for (child, contour) in contours.iter().enumerate() {
        checkpoint()?;
        let point = KPoint::new(contour.start.x, contour.start.y);
        let mut best = None::<usize>;
        for parent in 0..contours.len() {
            checkpoint()?;
            if parent != child
                && areas[parent] > areas[child] + 1e-12
                && paths[parent].winding(point) != 0
                && best.is_none_or(|previous| areas[parent].total_cmp(&areas[previous]).is_lt())
            {
                best = Some(parent);
            }
        }
        parents[child] = best;
    }
    let depths = (0..contours.len())
        .map(|index| {
            let mut depth = 0usize;
            let mut cursor = parents[index];
            while let Some(parent) = cursor {
                checkpoint()?;
                depth += 1;
                if depth > contours.len() {
                    return Err("Closed path containment is cyclic".to_string());
                }
                cursor = parents[parent];
            }
            Ok(depth)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut regions = Vec::new();
    for (outer_index, outer) in contours.iter().enumerate() {
        checkpoint()?;
        if depths[outer_index] % 2 != 0 {
            continue;
        }
        let holes = contours
            .iter()
            .enumerate()
            .filter(|(index, _)| parents[*index] == Some(outer_index) && depths[*index] % 2 == 1)
            .map(|(_, contour)| contour.clone())
            .collect::<Vec<_>>();
        let line_only = std::iter::once(outer).chain(holes.iter()).all(|contour| {
            contour
                .segments
                .iter()
                .all(|segment| matches!(segment, BezierSegment::Line { .. }))
        });
        let region = if line_only {
            Region {
                outer: contour_line_points(outer),
                holes: holes.iter().map(contour_line_points).collect(),
                authority: GeometryAuthority::ExactPolygon,
            }
        } else {
            analytic::certified_proxy_with_checkpoint(
                AnalyticShape::BezierRegion {
                    outer: outer.clone(),
                    holes,
                },
                tolerance_mm,
                format!("{digest}:region:{outer_index}"),
                &|| checkpoint().map_err(|_| sparkline_nesting::service::NestError::Cancelled),
            )
            .map_err(|error| error.to_string())?
        };
        regions.push(region);
    }
    if regions.is_empty() {
        return Err("Closed path has no material contour".into());
    }
    Ok(regions)
}

fn closed_contours(
    path: &BezPath,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Option<Vec<BezierContour>>, String> {
    checkpoint()?;
    let mut result = Vec::new();
    let mut start = None::<Point>;
    let mut current = None::<Point>;
    let mut segments = Vec::new();
    let mut open_subpaths = 0usize;
    for element in path.elements() {
        checkpoint()?;
        match *element {
            PathEl::MoveTo(point) => {
                if start.is_some() {
                    open_subpaths += 1;
                    segments.clear();
                }
                let point = Point {
                    x: point.x,
                    y: point.y,
                };
                start = Some(point);
                current = Some(point);
            }
            PathEl::LineTo(point) => {
                current.ok_or("Path segment appears before its start")?;
                let to = Point {
                    x: point.x,
                    y: point.y,
                };
                segments.push(BezierSegment::Line { to });
                current = Some(to);
            }
            PathEl::QuadTo(control, point) => {
                current.ok_or("Path segment appears before its start")?;
                let to = Point {
                    x: point.x,
                    y: point.y,
                };
                segments.push(BezierSegment::Quadratic {
                    control: Point {
                        x: control.x,
                        y: control.y,
                    },
                    to,
                });
                current = Some(to);
            }
            PathEl::CurveTo(a, b, point) => {
                current.ok_or("Path segment appears before its start")?;
                let to = Point {
                    x: point.x,
                    y: point.y,
                };
                segments.push(BezierSegment::Cubic {
                    control1: Point { x: a.x, y: a.y },
                    control2: Point { x: b.x, y: b.y },
                    to,
                });
                current = Some(to);
            }
            PathEl::ClosePath => {
                let first = start.take().ok_or("Close appears before path start")?;
                let last = current.take().ok_or("Closed path has no segments")?;
                if segments.is_empty() {
                    return Err("Closed path has no segments".into());
                }
                if (last.x - first.x).hypot(last.y - first.y) > 1e-9 {
                    segments.push(BezierSegment::Line { to: first });
                }
                result.push(BezierContour {
                    start: first,
                    segments: std::mem::take(&mut segments),
                });
            }
        }
    }
    if start.is_some() {
        open_subpaths += 1;
    }
    if result.is_empty() {
        return Ok(None);
    }
    if open_subpaths > 0 {
        return Err("One artwork object cannot mix open and closed subpaths".into());
    }
    Ok(Some(result))
}

fn contour_path(contour: &BezierContour) -> BezPath {
    let mut path = BezPath::new();
    path.move_to((contour.start.x, contour.start.y));
    for segment in &contour.segments {
        match *segment {
            BezierSegment::Line { to } => path.line_to((to.x, to.y)),
            BezierSegment::Quadratic { control, to } => {
                path.quad_to((control.x, control.y), (to.x, to.y))
            }
            BezierSegment::Cubic {
                control1,
                control2,
                to,
            } => path.curve_to(
                (control1.x, control1.y),
                (control2.x, control2.y),
                (to.x, to.y),
            ),
        }
    }
    path.close_path();
    path
}

fn contour_line_points(contour: &BezierContour) -> Vec<Point> {
    let mut result = vec![contour.start];
    for segment in &contour.segments {
        if let BezierSegment::Line { to } = *segment {
            result.push(to);
        }
    }
    if result.last() == result.first() {
        result.pop();
    }
    result
}

fn region_bounds(regions: &[Region]) -> [f64; 4] {
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for point in regions.iter().flat_map(|region| region.outer.iter()) {
        bounds[0] = bounds[0].min(point.x);
        bounds[1] = bounds[1].min(point.y);
        bounds[2] = bounds[2].max(point.x);
        bounds[3] = bounds[3].max(point.y);
    }
    bounds
}

fn sheet_index(value: &str) -> Option<usize> {
    value.rsplit_once('#')?.1.parse().ok()
}

#[cfg(test)]
mod qualification_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{TextOnPathSource, TextSource};
    use crate::geometry::Op;
    use crate::linked_artwork::{self, LinkKind, LinkedPathArraySpec};
    use sparkline_nesting::{
        CancellationToken, NestService, Objective, Placement, RigidTransform, Unplaced,
        VerificationReceipt,
    };
    use std::sync::{atomic::AtomicBool, Arc};

    fn settings(destination: NestingDestination) -> NestingSettings {
        NestingSettings {
            destination,
            ..NestingSettings::default()
        }
    }

    #[test]
    #[ignore = "Local operator seven-shape313 reproduction; private fixture"]
    fn operator_seven_shapes313_fit_one_sheet() {
        let document: Document = serde_json::from_slice(
            &std::fs::read("evidence/batch-312/nesting-user-document.json").unwrap(),
        )
        .unwrap();
        let capture = capture_document(&document, 1, &[], 0.05).unwrap();
        let settings = NestingSettings {
            duration: SearchDuration::Seconds10,
            ..NestingSettings::default()
        };
        let request = capture.request(&settings).unwrap();
        std::fs::write(
            "evidence/batch-313/nesting-request.json",
            serde_json::to_vec_pretty(&request).unwrap(),
        )
        .unwrap();
        let now = std::time::Instant::now();
        struct Trace(std::time::Instant);
        impl sparkline_nesting::ProgressSink for Trace {
            fn event(&self, event: sparkline_nesting::ProgressEvent) {
                println!(
                    "trace313 elapsed_ms={} {event:?}",
                    self.0.elapsed().as_millis()
                );
            }
            fn verified_proposal(&self, proposal: &sparkline_nesting::NestOutcome) {
                println!(
                    "verified316 elapsed_ms={} pages={} pieces={} solver={}",
                    self.0.elapsed().as_millis(),
                    proposal.objective.pages_used,
                    proposal.placements.len(),
                    proposal.solver_id
                );
            }
        }
        let outcome = NestService
            .solve(&request, &CancellationToken::default(), Some(&Trace(now)))
            .unwrap();
        println!(
            "operator313 pages={} placed={} elapsed_ms={}",
            outcome.objective.pages_used,
            outcome.placements.len(),
            now.elapsed().as_millis()
        );
        sparkline_nesting::verify_outcome(&request, &outcome).unwrap();
        assert!(outcome.complete);
        assert_eq!(outcome.objective.pages_used, 1);
    }

    #[test]
    fn seven_mixed_shapes_publish_compact_sheet_with_finite_budget() {
        let mut document = Document::default();
        document.pages[0].size = [400.0, 400.0];
        for (index, size) in [
            [61., 32.],
            [33., 61.],
            [45., 24.],
            [49., 49.],
            [111., 36.],
            [59., 59.],
            [134., 112.],
        ]
        .into_iter()
        .enumerate()
        {
            let geometry = if (3..6).contains(&index) {
                Geometry::Ellipse
            } else {
                Geometry::Rectangle
            };
            document.add("Mixed piece", geometry, [20., 20.], size);
        }
        let capture = capture_document(&document, 1, &[], 0.05).unwrap();
        let settings = NestingSettings {
            duration: SearchDuration::Seconds10,
            ..NestingSettings::default()
        };
        let request = capture.request(&settings).unwrap();
        let outcome = NestService
            .solve(&request, &CancellationToken::default(), None)
            .unwrap();
        sparkline_nesting::verify_outcome(&request, &outcome).unwrap();
        assert!(outcome.complete);
        assert_eq!(outcome.placements.len(), 7);
        assert_eq!(outcome.objective.pages_used, 1);
        let mut settings = settings;
        settings.max_pages = 1;
        let request = capture.request(&settings).unwrap();
        let one_sheet = NestService
            .solve(&request, &CancellationToken::default(), None)
            .unwrap();
        sparkline_nesting::verify_outcome(&request, &one_sheet).unwrap();
        assert!(one_sheet.complete);
        assert_eq!(one_sheet.placements.len(), 7);
        assert_eq!(one_sheet.objective.pages_used, 1);
    }

    #[test]
    fn repeated_rectangles_compact_under_actual_host_budget_and_rotations() {
        let mut document = Document::default();
        document.pages[0].size = [120.0, 100.0];
        let tile = document.add("Tile", Geometry::Rectangle, [10.0, 10.0], [18.0, 12.0]);
        let capture = capture_document(&document, 1, &[tile], 0.05).unwrap();
        let settings = NestingSettings {
            quantity: 31,
            max_pages: 3,
            spacing_mm: 1.0,
            edge_margin_mm: 2.0,
            ..NestingSettings::default()
        };
        let request = capture.request(&settings).unwrap();
        assert_eq!(request.options.max_candidates, DEFAULT_MAX_CANDIDATES);
        let result = NestService
            .solve(&request, &CancellationToken::default(), None)
            .unwrap();
        assert!(result.complete);
        assert_eq!(result.objective.pages_used, 1);
        assert!(result.objective.required_stock_area_mm2 <= 8453.0 + 1e-7);
        sparkline_nesting::verify_outcome(&request, &result).unwrap();
        let published = publish_layout(&document, 1, &capture, &result, &settings).unwrap();
        assert_eq!(published.selected_ids.len(), 31);
        assert_eq!(published.document.objects.len(), 32);
        assert_eq!(published.document.objects[0], document.objects[0]);
    }

    #[test]
    fn shared_cut_publication_binds_settings_and_records_policy_with_layout() {
        let mut document = Document::default();
        document.pages[0].size = [20.0, 10.0];
        let a = document.add("Left", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        let b = document.add("Right", Geometry::Rectangle, [10.0, 0.0], [10.0, 10.0]);
        let capture = capture_document(&document, 9, &[a, b], 0.05).unwrap();
        let settings = NestingSettings {
            objective: NestingObjective::SharedCuts,
            spacing_mm: 3.0,
            edge_margin_mm: 0.0,
            max_pages: 1,
            ..Default::default()
        };
        let request = capture.request(&settings).unwrap();
        assert_eq!(request.options.spacing_mm, 0.0);
        assert_eq!(settings.spacing_mm, 3.0);
        let outcome = sparkline_nesting::NestService
            .solve(
                &request,
                &sparkline_nesting::CancellationToken::default(),
                None,
            )
            .unwrap();
        let published = publish_layout(&document, 9, &capture, &outcome, &settings).unwrap();
        let mut after = published.document;
        assert!(
            after
                .jobs
                .iter()
                .find(|job| job.id == document.active_job)
                .unwrap()
                .optimization
                .as_ref()
                .unwrap()
                .settings
                .remove_shared_cuts
        );
        let plan = crate::processing::prepare(&after, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert!((plan.powered_length_mm - 70.0).abs() < 1e-8);
        let mut history = crate::document::History {
            undo: Vec::new(),
            redo: Vec::new(),
        };
        let accepted = after.clone();
        history.record(document.clone(), &after);
        history.undo(&mut after);
        assert_eq!(after, document);
        history.redo(&mut after);
        assert_eq!(after, accepted);
        let mut changed = settings.clone();
        changed.rotation = RotationChoice::Deg15;
        assert!(publish_layout(&document, 9, &capture, &outcome, &changed).is_err());
        assert!(publish_layout(&document, 10, &capture, &outcome, &settings).is_err());
    }

    #[test]
    fn common_line_layout_only_never_enables_manufacturing_policy() {
        let mut document = Document::default();
        let id = document.add(
            "Filled piece",
            Geometry::Rectangle,
            [10.0, 10.0],
            [10.0, 10.0],
        );
        document.layers[0]
            .update_primary_stage(|stage| stage.mode = crate::document::LayerMode::Fill)
            .unwrap();
        let capture = capture_document(&document, 11, &[id], 0.05).unwrap();
        assert!(capture.common_recipe.is_err());
        let settings = NestingSettings {
            objective: NestingObjective::SharedCuts,
            max_pages: 1,
            ..Default::default()
        };
        let request = capture.request(&settings).unwrap();
        let outcome = sparkline_nesting::NestService
            .solve(
                &request,
                &sparkline_nesting::CancellationToken::default(),
                None,
            )
            .unwrap();
        let published = publish_layout(&document, 11, &capture, &outcome, &settings).unwrap();
        assert!(published
            .document
            .jobs
            .iter()
            .all(|job| job.optimization.is_none()));
    }

    fn grouped_document() -> (Document, u64, u64) {
        let mut document = Document::default();
        document.pages[0].size = [400.0, 400.0];
        // Box publication uses one compound cut path for the outer contour and
        // its holes, plus open marking followers in the same rigid group.
        let outline = document.add(
            "Panel",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([1.0, 0.0]),
                    Op::L([1.0, 1.0]),
                    Op::L([0.0, 1.0]),
                    Op::Z,
                    Op::M([0.25, 0.25]),
                    Op::L([0.25, 0.75]),
                    Op::L([0.75, 0.75]),
                    Op::L([0.75, 0.25]),
                    Op::Z,
                ],
            },
            [10.0, 20.0],
            [80.0, 40.0],
        );
        let engraving = document.add(
            "Mark",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([1.0, 1.0]),
                    Op::M([1.0, 0.0]),
                    Op::L([0.0, 1.0]),
                ],
            },
            [20.0, 30.0],
            [50.0, 15.0],
        );
        document
            .objects
            .iter_mut()
            .find(|object| object.id == engraving)
            .unwrap()
            .nesting_role = ArtworkNestingRole::Follower;
        document.groups.push(Group {
            parent_id: None,
            id: document.next_group_id,
            location: ArtworkLocation::Page(document.active_page),
            name: "Rigid panel".into(),
            member_ids: vec![outline, engraving],
            source: None,
        });
        document.next_group_id += 1;
        (document, outline, engraving)
    }

    #[test]
    fn box_copy_publication_records_actual_clearance_and_existing_move_updates_it() {
        let document = crate::document::box_copies::tests::fixture();
        let id = document.objects[0].id;
        let capture = capture_document(&document, 7, &[id], 0.05).unwrap();
        let settings = NestingSettings {
            spacing_mm: 3.5,
            edge_margin_mm: 6.25,
            ..NestingSettings::default()
        };
        let result =
            publish_layout(&document, 7, &capture, &outcome(&capture, true), &settings).unwrap();
        assert_eq!(result.document.box_copies.len(), 1);
        let copy = &result.document.box_copies[0];
        assert_eq!(copy.member.object_id, result.selected_ids[0]);
        assert_eq!(copy.family_id, document.box_families[0].id);
        assert_eq!(copy.clearance.as_ref().unwrap().spacing_mm, 3.5);
        assert_eq!(copy.clearance.as_ref().unwrap().margin_mm, 6.25);
        assert_eq!(document.box_copies.len(), 0);
        let moved_capture =
            capture_document(&result.document, 8, &result.selected_ids, 0.05).unwrap();
        let settings = NestingSettings {
            destination: NestingDestination::ActivePage,
            spacing_mm: 8.0,
            ..NestingSettings::default()
        };
        let mut moved = outcome(&moved_capture, true);
        moved.placements[0].sheet_instance_id =
            format!("existing-page:{}#1", result.document.active_page);
        let next = publish_layout(&result.document, 8, &moved_capture, &moved, &settings).unwrap();
        assert_eq!(
            next.document.box_copies[0].member.object_id,
            copy.member.object_id
        );
        assert_eq!(
            next.document.box_copies[0]
                .clearance
                .as_ref()
                .unwrap()
                .spacing_mm,
            8.0
        );
    }

    fn outcome(capture: &CapturedNestingDraft, complete: bool) -> NestOutcome {
        let piece = &capture.pieces[0];
        NestOutcome {
            schema_version: SCHEMA_VERSION,
            operation_id: "test".into(),
            document_id: capture.document_id.clone(),
            document_revision: capture.source_revision,
            request_sha256: "0".repeat(64),
            solver_id: "test-solver".into(),
            complete,
            placements: vec![Placement {
                instance_id: format!("{}#0", piece.piece_id),
                piece_id: piece.piece_id.clone(),
                member_ids: piece.member_ids.clone(),
                sheet_instance_id: "page-template:0#0".into(),
                sheet_id: "page-template:0".into(),
                transform: RigidTransform {
                    rotation_deg: 90.0,
                    translation_mm: Point { x: 120.0, y: 40.0 },
                },
            }],
            unplaced: if complete {
                Vec::new()
            } else {
                vec![Unplaced {
                    instance_id: format!("{}#1", piece.piece_id),
                    piece_id: piece.piece_id.clone(),
                    reason_code: "no_fit".into(),
                    explanation: "No verified fit".into(),
                }]
            },
            objective: Objective {
                shared_cut_mm: 0.0,
                pages_used: 1,
                placed_count: 1,
                total_count: if complete { 1 } else { 2 },
                material_area_mm2: 3_200.0,
                required_stock_area_mm2: 4_500.0,
                allocated_sheet_area_mm2: 160_000.0,
                used_envelope_area_mm2: 3_200.0,
            },
            candidates_tested: 12,
            verification: VerificationReceipt {
                verifier_id: "independent-test".into(),
                verified: true,
                minimum_clearance_mm: Some(1.0),
                checked_pairs: 0,
            },
        }
    }

    fn outcome_on_existing_pages(
        capture: &CapturedNestingDraft,
        target_pages: &[PageId],
    ) -> NestOutcome {
        assert_eq!(capture.pieces.len(), target_pages.len());
        let placements = capture
            .pieces
            .iter()
            .zip(target_pages)
            .enumerate()
            .map(|(index, (piece, page))| Placement {
                instance_id: format!("{}#0", piece.piece_id),
                piece_id: piece.piece_id.clone(),
                member_ids: piece.member_ids.clone(),
                sheet_instance_id: format!("existing-page:{page}#1"),
                sheet_id: format!("existing-page:{page}"),
                transform: RigidTransform {
                    rotation_deg: 0.0,
                    translation_mm: Point {
                        x: 20.0 + index as f64 * 30.0,
                        y: 25.0,
                    },
                },
            })
            .collect::<Vec<_>>();
        NestOutcome {
            schema_version: SCHEMA_VERSION,
            operation_id: "existing-pages-test".into(),
            document_id: capture.document_id.clone(),
            document_revision: capture.source_revision,
            request_sha256: "0".repeat(64),
            solver_id: "test-solver".into(),
            complete: true,
            objective: Objective {
                shared_cut_mm: 0.0,
                pages_used: target_pages.iter().copied().collect::<BTreeSet<_>>().len() as u32,
                placed_count: placements.len(),
                total_count: placements.len(),
                material_area_mm2: 1.0,
                required_stock_area_mm2: 1.0,
                allocated_sheet_area_mm2: target_pages
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .filter_map(|page| capture.job_pages.iter().find(|item| item.page_id == page))
                    .map(|page| page.size[0] * page.size[1])
                    .sum(),
                used_envelope_area_mm2: 1.0,
            },
            placements,
            unplaced: Vec::new(),
            candidates_tested: 1,
            verification: VerificationReceipt {
                verifier_id: "independent-test".into(),
                verified: true,
                minimum_clearance_mm: Some(1.0),
                checked_pairs: 0,
            },
        }
    }

    fn partial_rearrangement_fixture(
        second_piece_on_other_page: bool,
    ) -> (Document, CapturedNestingDraft, NestOutcome, u64, u64) {
        let mut document = Document::default();
        document.pages[0].size = [100.0, 100.0];
        let first = document.add("First", Geometry::Rectangle, [4.0, 4.0], [70.0, 70.0]);
        let second = document.add("Second", Geometry::Rectangle, [15.0, 15.0], [70.0, 70.0]);
        let follower = document.add(
            "First mark",
            Geometry::Curve {
                points: [[0.0, 0.0], [0.25, 0.2], [0.75, 0.8], [1.0, 1.0]],
            },
            [8.0, 8.0],
            [12.0, 12.0],
        );
        document
            .objects
            .iter_mut()
            .find(|object| object.id == follower)
            .unwrap()
            .nesting_role = ArtworkNestingRole::Follower;
        let group_id = document.next_group_id;
        document.next_group_id += 1;
        document.groups.push(Group {
            parent_id: None,
            id: group_id,
            location: ArtworkLocation::Page(document.active_page),
            name: "First with mark".into(),
            member_ids: vec![first, follower],
            source: None,
        });
        let second_object = document
            .objects
            .iter_mut()
            .find(|object| object.id == second)
            .unwrap();
        second_object.placement = second_object
            .placement
            .rotate_about_world(17_f64.to_radians(), KPoint::new(50.0, 50.0))
            .unwrap();
        if second_piece_on_other_page {
            let page = document
                .add_page(document.active_job, "Other", [100.0, 100.0], [120.0, 0.0])
                .unwrap();
            for object in &mut document.objects {
                object.location = ArtworkLocation::Page(page);
            }
            document.groups[0].location = ArtworkLocation::Page(page);
        }
        let capture = capture_document(&document, 11, &[first, second], 0.05).unwrap();
        let settings = NestingSettings {
            destination: NestingDestination::ActivePage,
            edge_margin_mm: 0.0,
            allow_incomplete: true,
            ..NestingSettings::default()
        };
        let request = capture.request(&settings).unwrap();
        let grouped_piece = capture
            .pieces
            .iter()
            .find(|piece| piece.member_ids.len() == 2)
            .unwrap();
        let standalone_piece = capture
            .pieces
            .iter()
            .find(|piece| piece.member_ids.len() == 1)
            .unwrap();
        // This fixture specifically tests moving the group while retaining the
        // other original. Never relabel an unrelated solver winner: its angle
        // and pivot belong to a different source and can be forbidden here.
        let mut group_request = request.clone();
        group_request
            .pieces
            .retain(|piece| piece.piece_id == grouped_piece.piece_id);
        let mut outcome = NestService
            .solve(&group_request, &CancellationToken::default(), None)
            .unwrap();
        assert!(outcome.complete);
        outcome.complete = false;
        outcome.unplaced = vec![sparkline_nesting::Unplaced {
            instance_id: format!("{}#1", standalone_piece.piece_id),
            piece_id: standalone_piece.piece_id.clone(),
            reason_code: "fixture-unplaced".into(),
            explanation: "Retain this original in the partial-move qualification fixture".into(),
        }];
        outcome.objective.total_count = 2;
        outcome.request_sha256 = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&request).unwrap())
        );
        sparkline_nesting::verify_outcome(&request, &outcome).unwrap();
        (document, capture, outcome, first, second)
    }

    #[test]
    fn capture_keeps_open_path_engraving_with_its_rigid_compound_panel() {
        let (document, outline, engraving) = grouped_document();
        let capture = capture_document(&document, 7, &[outline], 0.05).unwrap();
        assert_eq!(capture.pieces.len(), 1);
        assert_eq!(capture.pieces[0].regions.len(), 1);
        assert_eq!(capture.pieces[0].regions[0].holes.len(), 1);
        assert_eq!(
            capture.source_units.values().next().unwrap().member_ids,
            vec![outline, engraving]
        );
        assert_eq!(capture.page_size, [400.0, 400.0]);
    }

    #[test]
    fn standalone_follower_is_rejected_without_a_physical_footprint() {
        let (document, _, engraving) = grouped_document();
        let mut ungrouped = document.clone();
        ungrouped.groups.clear();
        let error = capture_document(&ungrouped, 2, &[engraving], 0.05)
            .unwrap_err()
            .to_string();
        assert!(error.contains("no physical material outline"));
    }

    #[test]
    fn capture_lists_every_outline_less_unit_and_what_remains_689() {
        let mut document = Document::default();
        let part = document.add("Part", Geometry::Rectangle, [10.0, 10.0], [30.0, 20.0]);
        let open = |document: &mut Document, name: &str, y: f64| {
            document.add(
                name,
                Geometry::Path {
                    ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 1.0])],
                },
                [60.0, y],
                [40.0, 10.0],
            )
        };
        let first = open(&mut document, "First open", 10.0);
        let second = open(&mut document, "Second open", 40.0);
        let before = document.clone();
        // An empty request means every visible object of the active Page.
        for request in [vec![], vec![part, first, second]] {
            let Err(CaptureError::NoMaterialOutline {
                artwork,
                nestable_units,
                remaining_ids,
                carrying_units,
                detail,
            }) = capture_document(&document, 2, &request, 0.05)
            else {
                panic!("open artwork was captured");
            };
            assert_eq!(
                artwork,
                [(first, "First open"), (second, "Second open")].map(|(id, name)| {
                    OutlineLessArtwork {
                        id,
                        name: name.into(),
                    }
                })
            );
            assert_eq!(nestable_units, 1);
            assert_eq!(remaining_ids, vec![part]);
            assert!(carrying_units.is_empty());
            assert_eq!(detail.lines().count(), 2);
            let capture = capture_document(&document, 2, &remaining_ids, 0.05).unwrap();
            assert_eq!(capture.pieces.len(), 1);
            assert_eq!(capture.pieces[0].member_ids, vec![part.to_string()]);
        }
        let Err(CaptureError::NoMaterialOutline {
            nestable_units,
            remaining_ids,
            ..
        }) = capture_document(&document, 2, &[first, second], 0.05)
        else {
            panic!("open artwork was captured");
        };
        assert_eq!((nestable_units, remaining_ids), (0, vec![]));
        assert_eq!(document, before);
    }

    #[test]
    fn capture_counts_followers_that_leave_their_material_bounds_691() {
        let (mut document, outline, engraving) = grouped_document();
        let place = |document: &mut Document, origin: [f64; 2], size: [f64; 2]| {
            let mark = document
                .objects
                .iter_mut()
                .find(|object| object.id == engraving)
                .unwrap();
            (mark.origin, mark.size) = (origin, size);
            capture_document(document, 7, &[outline], 0.05).unwrap()
        };
        // In solid material of the panel: its material already keeps others away.
        let inside = place(&mut document, [12.0, 22.0], [15.0, 6.0]);
        assert_eq!(inside.protruding_followers, 0);
        assert!(inside.pieces[0].clearance.is_empty());
        // Across the panel's hole, where another piece may be allowed.
        let across_hole = place(&mut document, [20.0, 30.0], [50.0, 15.0]);
        assert_eq!(across_hole.protruding_followers, 1);
        // Beside the panel: it still travels with it and needs its own room.
        let beside = place(&mut document, [120.0, 30.0], [50.0, 15.0]);
        assert_eq!(beside.pieces.len(), 1);
        assert_eq!(beside.protruding_followers, 1);
        let clearance = &beside.pieces[0].clearance;
        assert_eq!(clearance.len(), 1);
        let bounds = region_bounds(clearance);
        for (actual, expected) in bounds.iter().zip([120.0, 30.0, 170.0, 45.0]) {
            assert!((actual - expected).abs() <= 0.05 + 1e-9, "{bounds:?}");
        }
        // Material accounting is untouched.
        assert_eq!(beside.pieces[0].regions, inside.pieces[0].regions);
    }

    #[test]
    fn a_line_carried_beside_its_piece_keeps_other_pieces_away_692() {
        let mut document = Document::default();
        document.pages[0].size = [50.0, 22.0];
        let part = document.add("Part", Geometry::Rectangle, [0.0, 0.0], [20.0, 20.0]);
        let other = document.add("Other", Geometry::Rectangle, [25.0, 0.0], [20.0, 20.0]);
        let solve = |document: &Document, ids: &[u64]| {
            let capture = capture_document(document, 3, ids, 0.05).unwrap();
            let settings = NestingSettings {
                spacing_mm: 0.0,
                edge_margin_mm: 0.0,
                ..NestingSettings::default()
            };
            let request = capture.request(&settings).unwrap();
            let outcome = sparkline_nesting::NestService
                .solve(
                    &request,
                    &sparkline_nesting::CancellationToken::default(),
                    None,
                )
                .unwrap();
            sparkline_nesting::verify_outcome(&request, &outcome).unwrap();
            (request, outcome)
        };
        // Two 20 mm squares share one 50 mm page.
        let (_, alone) = solve(&document, &[part, other]);
        assert!(alone.complete);
        assert_eq!(alone.objective.pages_used, 1);
        // A line grouped with the first square reaches 20 mm beyond it: the
        // second square no longer fits beside it on the same page.
        let seam = document.add(
            "Seam",
            Geometry::Path {
                ops: vec![Op::M([0.0, 0.5]), Op::L([1.0, 0.5])],
            },
            [20.0, 0.0],
            [20.0, 20.0],
        );
        document.groups.push(Group {
            parent_id: None,
            id: document.next_group_id,
            location: ArtworkLocation::Page(document.active_page),
            name: "Part with seam".into(),
            member_ids: vec![part, seam],
            source: None,
        });
        document.next_group_id += 1;
        let before = document.clone();
        let (request, guarded) = solve(&document, &[part, other]);
        assert_eq!(
            request
                .pieces
                .iter()
                .map(|p| p.clearance.len())
                .sum::<usize>(),
            1
        );
        assert!(guarded.complete);
        assert_eq!(guarded.objective.pages_used, 2);
        assert_eq!(
            guarded.objective.material_area_mm2,
            alone.objective.material_area_mm2
        );
        assert_eq!(document, before);
    }

    #[test]
    fn refusal_names_the_units_that_carry_outline_less_artwork_690() {
        let (mut document, outline, engraving) = grouped_document();
        let alone = document.add(
            "Alone",
            Geometry::Path {
                ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 1.0])],
            },
            [300.0, 300.0],
            [40.0, 10.0],
        );
        let Err(CaptureError::NoMaterialOutline {
            artwork,
            carrying_units,
            remaining_ids,
            ..
        }) = capture_document(&document, 2, &[outline, alone], 0.05)
        else {
            panic!("open artwork was captured");
        };
        assert_eq!(artwork.len(), 1);
        assert_eq!(artwork[0].id, alone);
        assert_eq!(
            carrying_units,
            vec![CarryingUnit {
                member_ids: vec![outline, engraving],
                carried: 1
            }]
        );
        assert_eq!(remaining_ids, vec![outline]);
    }

    #[test]
    fn standalone_open_material_is_rejected_instead_of_packed_by_bounds() {
        let mut document = Document::default();
        let open = document.add(
            "Open cut",
            Geometry::Path {
                ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 1.0])],
            },
            [10.0, 20.0],
            [80.0, 40.0],
        );
        let error = capture_document(&document, 2, &[open], 0.05)
            .unwrap_err()
            .to_string();
        assert!(error.contains("no physical material outline"));
    }

    #[test]
    fn closed_follower_stays_rigid_without_becoming_material() {
        let (mut document, outline, _) = grouped_document();
        let mark = document.add(
            "Closed assembly mark",
            Geometry::Rectangle,
            [25.0, 30.0],
            [12.0, 8.0],
        );
        document
            .objects
            .iter_mut()
            .find(|object| object.id == mark)
            .unwrap()
            .nesting_role = ArtworkNestingRole::Follower;
        document.groups[0].member_ids.push(mark);
        let capture = capture_document(&document, 3, &[outline], 0.05).unwrap();
        assert_eq!(capture.pieces[0].regions.len(), 1);
        assert_eq!(capture.pieces[0].regions[0].holes.len(), 1);
        assert!(capture
            .source_units
            .values()
            .next()
            .unwrap()
            .member_ids
            .contains(&mark));
    }

    #[test]
    fn one_object_cannot_hide_a_mixed_open_and_closed_path() {
        let (mut document, outline, _) = grouped_document();
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == outline)
            .unwrap();
        let Geometry::Path { ops } = &mut object.geometry else {
            panic!("fixture must be a path");
        };
        ops.extend([Op::M([0.1, 0.1]), Op::L([0.9, 0.9])]);
        let error = capture_document(&document, 7, &[outline], 0.05)
            .unwrap_err()
            .to_string();
        assert!(error.contains("mix open and closed"));
    }

    #[test]
    fn publication_preserves_originals_and_copies_the_complete_rigid_group() {
        let (document, outline, engraving) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let published =
            publish_new_pages(&document, 5, &capture, &outcome(&capture, true), false).unwrap();
        assert_eq!(document.objects.len(), 2);
        assert_eq!(published.document.objects.len(), 4);
        assert_eq!(published.selected_ids.len(), 2);
        assert!(published
            .document
            .objects
            .iter()
            .any(|object| object.id == engraving));
        let copied_group = published.document.groups.last().unwrap();
        assert_eq!(copied_group.name, "Rigid panel");
        assert_eq!(copied_group.member_ids.len(), 2);
        assert_eq!(published.document.pages.len(), 2);
        published.document.validate().unwrap();
    }

    #[test]
    fn new_nesting_pages_use_suggested_origins_without_rearranging_existing_pages() {
        let (mut document, outline, _) = grouped_document();
        document.pages[0].origin = [37.0, 19.0];
        let second = document
            .add_page(
                document.active_job,
                "Existing",
                [120.0, 90.0],
                [510.0, 44.0],
            )
            .unwrap();
        assert_eq!(document.pages[1].id, second);
        let original_pages = document.pages.clone();
        let expected_origin =
            crate::workspace_canvas::suggest_page_origin(&document, document.active_job);
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let published =
            publish_new_pages(&document, 5, &capture, &outcome(&capture, true), false).unwrap();

        assert_eq!(
            &published.document.pages[..original_pages.len()],
            original_pages.as_slice()
        );
        assert_eq!(
            published.document.pages.last().unwrap().origin,
            expected_origin
        );
        published.document.validate().unwrap();
    }

    #[test]
    fn publication_preserves_an_explicit_singleton_group() {
        let (mut document, outline, _) = grouped_document();
        document.groups[0].member_ids = vec![outline];
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let published =
            publish_new_pages(&document, 5, &capture, &outcome(&capture, true), false).unwrap();
        let copied_group = published.document.groups.last().unwrap();
        assert_eq!(copied_group.name, "Rigid panel");
        assert_eq!(copied_group.member_ids.len(), 1);
        assert_ne!(copied_group.id, document.groups[0].id);
        published.document.validate().unwrap();
    }

    #[test]
    fn active_page_rearrangement_moves_original_group_and_followers_atomically() {
        let (mut document, outline, engraving) = grouped_document();
        let source_page = document
            .add_page(document.active_job, "Source", [400.0, 400.0], [0.0, 0.0])
            .unwrap();
        for object in &mut document.objects {
            object.location = ArtworkLocation::Page(source_page);
        }
        document.groups[0].location = ArtworkLocation::Page(source_page);
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let mut reviewed = outcome(&capture, true);
        reviewed.placements[0].sheet_instance_id =
            format!("existing-page:{}#1", capture.active_page);
        reviewed.placements[0].sheet_id = format!("existing-page:{}", capture.active_page);
        let published = publish_layout(
            &document,
            5,
            &capture,
            &reviewed,
            &settings(NestingDestination::ActivePage),
        )
        .unwrap();

        assert_eq!(published.document.objects.len(), document.objects.len());
        assert_eq!(published.document.pages, document.pages);
        assert_eq!(published.document.groups, {
            let mut groups = document.groups.clone();
            groups[0].location = ArtworkLocation::Page(capture.active_page);
            groups
        });
        assert_eq!(published.selected_ids, vec![outline, engraving]);
        for id in [outline, engraving] {
            let before = document
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap();
            let after = published
                .document
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap();
            assert_ne!(after.placement, before.placement);
            assert_eq!(after.location, ArtworkLocation::Page(capture.active_page));
        }
        published.document.validate().unwrap();
    }

    #[test]
    fn rearrangement_preflight_refuses_quantity_but_admits_explicit_partial_policy() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let mut settings = NestingSettings {
            destination: NestingDestination::ActivePage,
            quantity: 2,
            ..NestingSettings::default()
        };
        assert!(capture
            .request(&settings)
            .unwrap_err()
            .contains("one instance"));
        settings.quantity = 1;
        settings.allow_incomplete = true;
        assert_eq!(
            capture
                .request(&settings)
                .unwrap()
                .options
                .incomplete_policy,
            IncompletePolicy::AllowPartial
        );
        settings.destination = NestingDestination::ExistingJobPages;
        settings.quantity = 2;
        settings.allow_incomplete = false;
        assert!(capture
            .request(&settings)
            .unwrap_err()
            .contains("one instance"));
        settings.quantity = 1;
        settings.allow_incomplete = true;
        assert_eq!(
            capture
                .request(&settings)
                .unwrap()
                .options
                .incomplete_policy,
            IncompletePolicy::AllowPartial
        );
    }

    #[test]
    fn partial_rearrangement_moves_only_placed_originals_and_preserves_unplaced_exactly() {
        let (document, capture, reviewed, _, _) = partial_rearrangement_fixture(true);
        let moved: Vec<u64> = reviewed.placements[0]
            .member_ids
            .iter()
            .map(|id| id.parse().unwrap())
            .collect();
        let unplaced = document
            .objects
            .iter()
            .find(|object| !moved.contains(&object.id))
            .unwrap()
            .id;
        let before_unplaced = document
            .objects
            .iter()
            .find(|object| object.id == unplaced)
            .unwrap()
            .clone();
        let settings = NestingSettings {
            destination: NestingDestination::ActivePage,
            edge_margin_mm: 0.0,
            allow_incomplete: true,
            ..NestingSettings::default()
        };
        let published = publish_layout(&document, 11, &capture, &reviewed, &settings).unwrap();
        let after_unplaced = published
            .document
            .objects
            .iter()
            .find(|object| object.id == unplaced)
            .unwrap();
        assert_eq!(after_unplaced, &before_unplaced);
        assert_eq!(published.document.objects.len(), document.objects.len());
        assert_eq!(published.document.pages, document.pages);
        assert_eq!(published.selected_ids, moved);
        for moved_id in moved {
            assert_ne!(
                published
                    .document
                    .objects
                    .iter()
                    .find(|object| object.id == moved_id)
                    .unwrap()
                    .placement,
                document
                    .objects
                    .iter()
                    .find(|object| object.id == moved_id)
                    .unwrap()
                    .placement
            );
        }
        assert_eq!(
            published.document.groups[0].member_ids,
            document.groups[0].member_ids
        );
        assert_eq!(
            published.document.groups[0].location,
            ArtworkLocation::Page(capture.active_page)
        );
        published.document.validate().unwrap();
    }

    #[test]
    fn partial_rearrangement_refuses_overlap_with_unchanged_original_atomically() {
        let (document, capture, reviewed, _, _) = partial_rearrangement_fixture(false);
        let before = document.clone();
        let settings = NestingSettings {
            destination: NestingDestination::ActivePage,
            edge_margin_mm: 0.0,
            allow_incomplete: true,
            ..NestingSettings::default()
        };
        let error = publish_layout(&document, 11, &capture, &reviewed, &settings).unwrap_err();
        assert!(error.contains("unchanged original"));
        assert_eq!(document, before);
    }

    #[test]
    fn rearrangement_rejects_wrong_page_without_touching_originals() {
        let (mut document, outline, _) = grouped_document();
        let other_page = document
            .add_page(
                document.active_job,
                "Other target",
                [300., 220.],
                [400., 0.],
            )
            .unwrap();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let reviewed = outcome_on_existing_pages(&capture, &[other_page]);
        let original = document.clone();
        let error = publish_layout(
            &document,
            5,
            &capture,
            &reviewed,
            &settings(NestingDestination::ActivePage),
        )
        .unwrap_err();
        assert!(error.contains("active Page"));
        assert_eq!(document, original);
    }

    #[test]
    fn stale_rearrangement_rejects_without_touching_originals() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let mut reviewed = outcome(&capture, true);
        reviewed.placements[0].sheet_instance_id =
            format!("existing-page:{}#1", capture.active_page);
        reviewed.placements[0].sheet_id = format!("existing-page:{}", capture.active_page);
        let original = document.clone();
        let error = publish_layout(
            &document,
            6,
            &capture,
            &reviewed,
            &settings(NestingDestination::ActivePage),
        )
        .unwrap_err();
        assert!(error.contains("revision") || error.contains("changed"));
        assert_eq!(document, original);
    }

    #[test]
    fn active_page_request_reserves_visible_unselected_material() {
        let (mut document, outline, _) = grouped_document();
        document.add(
            "Existing artwork",
            Geometry::Rectangle,
            [250.0, 180.0],
            [40.0, 30.0],
        );
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let request = capture
            .request(&NestingSettings {
                destination: NestingDestination::ActivePage,
                ..NestingSettings::default()
            })
            .unwrap();
        assert_eq!(request.sheets.len(), 1);
        assert_eq!(request.sheets[0].quantity, 1);
        assert_eq!(request.sheets[0].obstacles.len(), 1);
    }

    #[test]
    fn existing_pages_request_captures_every_job_page_and_its_obstacles() {
        let (mut document, outline, _) = grouped_document();
        let second_page = document
            .add_page(document.active_job, "Second", [300.0, 250.0], [420.0, 0.0])
            .unwrap();
        let obstacle = document.add("Reserved", Geometry::Rectangle, [20.0, 30.0], [40.0, 35.0]);
        document
            .objects
            .iter_mut()
            .find(|object| object.id == obstacle)
            .unwrap()
            .location = ArtworkLocation::Page(second_page);
        let capture = capture_document(&document, 8, &[outline], 0.05).unwrap();
        let request = capture
            .request(&NestingSettings {
                destination: NestingDestination::ExistingJobPages,
                ..NestingSettings::default()
            })
            .unwrap();
        assert_eq!(request.sheets.len(), 2);
        let second = request
            .sheets
            .iter()
            .find(|sheet| sheet.sheet_id == format!("existing-page:{second_page}"))
            .unwrap();
        assert_eq!(second.size_mm, [300.0, 250.0]);
        assert_eq!(second.quantity, 1);
        assert_eq!(second.obstacles.len(), 1);
        assert_eq!(request.options.max_pages, 2);
    }

    #[test]
    fn existing_pages_rearrangement_moves_exact_original_units_across_job_pages() {
        let (mut document, outline, engraving) = grouped_document();
        let second_page = document
            .add_page(document.active_job, "Second", [400.0, 400.0], [420.0, 0.0])
            .unwrap();
        let standalone = document.add(
            "Standalone",
            Geometry::Rectangle,
            [160.0, 80.0],
            [30.0, 20.0],
        );
        let capture = capture_document(&document, 9, &[outline, standalone], 0.05).unwrap();
        let reviewed = outcome_on_existing_pages(&capture, &[capture.active_page, second_page]);
        let published = publish_layout(
            &document,
            9,
            &capture,
            &reviewed,
            &settings(NestingDestination::ExistingJobPages),
        )
        .unwrap();
        assert_eq!(published.document.objects.len(), document.objects.len());
        assert_eq!(published.document.pages, document.pages);
        assert_eq!(published.document.active_page, document.active_page);
        assert_eq!(published.selected_ids.len(), 3);
        let group = published
            .document
            .groups
            .iter()
            .find(|group| group.member_ids.contains(&outline))
            .unwrap();
        assert_eq!(group.location, ArtworkLocation::Page(capture.active_page));
        assert_eq!(group.member_ids, vec![outline, engraving]);
        assert_eq!(
            published
                .document
                .objects
                .iter()
                .find(|object| object.id == standalone)
                .unwrap()
                .location,
            ArtworkLocation::Page(second_page)
        );
        published.document.validate().unwrap();
    }

    #[test]
    fn existing_pages_reject_foreign_page_atomically() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 10, &[outline], 0.05).unwrap();
        let reviewed = outcome_on_existing_pages(&capture, &[999_999]);
        let before = document.clone();
        let error = publish_layout(
            &document,
            10,
            &capture,
            &reviewed,
            &settings(NestingDestination::ExistingJobPages),
        )
        .unwrap_err();
        assert!(error.contains("outside the active Job"));
        assert_eq!(document, before);
    }

    #[test]
    fn stale_revision_is_rejected_before_publication() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let error =
            publish_new_pages(&document, 6, &capture, &outcome(&capture, true), false).unwrap_err();
        assert!(error.contains("revision") || error.contains("changed"));
    }

    #[test]
    fn partial_publication_requires_the_explicit_editor_policy() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let partial = outcome(&capture, false);
        assert!(publish_new_pages(&document, 5, &capture, &partial, false).is_err());
        let published = publish_new_pages(&document, 5, &capture, &partial, true).unwrap();
        assert_eq!(published.selected_ids.len(), 2);
    }

    #[test]
    fn malformed_membership_is_rejected_without_mutating_the_source_document() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let mut malformed = outcome(&capture, true);
        malformed.placements[0].member_ids.push("999999".into());
        let before = document.clone();
        assert!(publish_new_pages(&document, 5, &capture, &malformed, false).is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn published_document_survives_the_normal_persistence_round_trip() {
        let (document, outline, _) = grouped_document();
        let capture = capture_document(&document, 5, &[outline], 0.05).unwrap();
        let published =
            publish_new_pages(&document, 5, &capture, &outcome(&capture, true), false).unwrap();
        let encoded = serde_json::to_vec(&published.document).unwrap();
        let restored: Document = serde_json::from_slice(&encoded).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored, published.document);
    }

    #[test]
    fn image_rotation_is_locked_while_vector_candidates_align_to_the_longest_edge() {
        let mut image_document = Document::default();
        let pixels = Arc::new(vec![255, 0, 0, 255]);
        let image = image_document.add(
            "Raster",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::clone(&pixels),
            },
            [20.0, 30.0],
            [80.0, 50.0],
        );
        image_document.objects[0].placement = image_document.objects[0]
            .placement
            .rotate_about_world(31_f64.to_radians(), KPoint::new(60.0, 55.0))
            .unwrap();
        let capture = capture_document(&image_document, 1, &[image], 0.05).unwrap();
        let request = capture
            .request(&NestingSettings {
                rotation: RotationChoice::Deg15,
                ..NestingSettings::default()
            })
            .unwrap();
        assert_eq!(request.pieces[0].allowed_rotations_deg, vec![0.0]);
        assert!(
            capture
                .source_units
                .values()
                .next()
                .unwrap()
                .image_rotation_locked
        );
        let mut reviewed = outcome(&capture, true);
        reviewed.placements[0].transform.rotation_deg = 0.0;
        let published = publish_new_pages(&image_document, 1, &capture, &reviewed, false).unwrap();
        let copied = published
            .document
            .objects
            .iter()
            .find(|object| object.id != image)
            .unwrap();
        let Geometry::Image { rgba, .. } = &copied.geometry else {
            panic!("nested raster copy")
        };
        assert_eq!(rgba.as_slice(), pixels.as_slice());
        assert_eq!(
            image_document.objects[0].geometry,
            published.document.objects[0].geometry
        );

        let mut vector_document = Document::default();
        let rectangle = vector_document.add(
            "Tilted rectangle",
            Geometry::Rectangle,
            [20.0, 30.0],
            [80.0, 50.0],
        );
        vector_document.objects[0].placement = vector_document.objects[0]
            .placement
            .rotate_about_world(30_f64.to_radians(), KPoint::new(60.0, 55.0))
            .unwrap();
        let capture = capture_document(&vector_document, 1, &[rectangle], 0.05).unwrap();
        let request = capture.request(&NestingSettings::default()).unwrap();
        assert!(request.pieces[0]
            .allowed_rotations_deg
            .iter()
            .any(|angle| (*angle - 330.0).abs() < 1e-7));
        assert!(request.pieces[0]
            .allowed_rotations_deg
            .iter()
            .any(|angle| (*angle - 90.0).abs() < 1e-7));
    }

    #[test]
    fn linked_dependency_closure_is_reviewed_and_move_requires_explicit_selection() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [30.0, 20.0]);
        let proposal = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::Clone,
            [60.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        document = proposal.document;
        let output = proposal.selection[0];
        let capture = capture_document(&document, 3, &[source], 0.05).unwrap();
        assert_eq!(capture.pieces.len(), 1);
        assert_eq!(
            capture.source_units.values().next().unwrap().member_ids,
            vec![source, output]
        );
        assert_eq!(capture.move_missing_dependency_ids, vec![output]);
        assert!(
            capture
                .member_review
                .iter()
                .find(|member| member.id == output)
                .unwrap()
                .auto_included
        );
        assert!(capture.request(&NestingSettings::default()).is_ok());
        let error = capture
            .request(&settings(NestingDestination::ActivePage))
            .unwrap_err();
        assert!(error.contains("sources, guides and results"));

        let explicit = capture_document(&document, 3, &[source, output], 0.05).unwrap();
        assert!(explicit.move_missing_dependency_ids.is_empty());
        assert!(explicit
            .request(&settings(NestingDestination::ActivePage))
            .is_ok());
    }

    #[test]
    fn copied_linked_unit_rekeys_links_groups_and_text_path_provenance_atomically() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [30.0, 20.0]);
        let proposal = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::Clone,
            [60.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        document = proposal.document;
        let output = proposal.selection[0];
        let guide = document.add("Text guide", Geometry::Rectangle, [10.0, 70.0], [80.0, 5.0]);
        let text = document.add(
            "Source text",
            Geometry::Rectangle,
            [10.0, 85.0],
            [20.0, 8.0],
        );
        let attached = document.add(
            "Attached text",
            Geometry::Rectangle,
            [40.0, 85.0],
            [30.0, 8.0],
        );
        document
            .objects
            .iter_mut()
            .find(|object| object.id == attached)
            .unwrap()
            .content_source = Some(ContentSource::TextOnPath(Box::new(TextOnPathSource {
            text: TextSource {
                content: "Fixture".into(),
                font_family: "Fixture".into(),
                font_style: "Regular".into(),
                font_weight: 400,
                italic: false,
                welded: false,
                bend_angle_degrees: 0.0,
                font_data: Arc::new(vec![1]),
                face_index: 0,
                monoline: false,
                height_mm: 8.0,
                line_height_mm: 8.0,
                letter_spacing_mm: 0.0,
                horizontal_align: 0,
                vertical_align: 0,
                uppercase: false,
            },
            text_anchor: None,
            path_ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
            path_origin: [0.0, 0.0],
            path_size: [1.0, 1.0],
            source_text_id: Some(text),
            source_path_id: Some(guide),
            alignment: 0,
            start_offset_mm: 0.0,
            baseline_offset_mm: 0.0,
            extra_spacing_mm: 0.0,
            reverse_path: false,
            use_kerning: true,
            tolerance_mm: 0.001,
        })));
        for (name, members) in [
            ("Linked pair", vec![source, text]),
            ("Result family", vec![output, guide, attached]),
        ] {
            let id = document.next_group_id;
            document.next_group_id += 1;
            document.groups.push(Group {
                parent_id: None,
                id,
                location: ArtworkLocation::Page(document.active_page),
                name: name.into(),
                member_ids: members,
                source: None,
            });
        }
        document.validate().unwrap();
        let capture = capture_document(&document, 4, &[source], 0.05).unwrap();
        assert_eq!(capture.pieces.len(), 1);
        assert_eq!(capture.group_review.len(), 2);
        assert_eq!(
            capture
                .source_units
                .values()
                .next()
                .unwrap()
                .member_ids
                .len(),
            5
        );
        let published =
            publish_new_pages(&document, 4, &capture, &outcome(&capture, true), false).unwrap();
        assert_eq!(published.document.linked_artwork.len(), 2);
        let copied_link = published.document.linked_artwork.last().unwrap();
        assert_ne!(copied_link.source_id, source);
        assert_ne!(copied_link.output_id, output);
        assert!(published.selected_ids.contains(&copied_link.source_id));
        assert!(published.selected_ids.contains(&copied_link.output_id));
        let copied_attached = published
            .document
            .objects
            .iter()
            .find(|object| object.name == "Attached text (nested)")
            .unwrap();
        let Some(ContentSource::TextOnPath(text_path)) = &copied_attached.content_source else {
            panic!("copied text-on-path content")
        };
        assert!(published
            .selected_ids
            .contains(&text_path.source_text_id.unwrap()));
        assert!(published
            .selected_ids
            .contains(&text_path.source_path_id.unwrap()));
        assert_ne!(text_path.source_text_id, Some(text));
        assert_ne!(text_path.source_path_id, Some(guide));
        crate::linked_artwork::require_fresh(
            &published.document,
            &published.document.linked_artwork,
        )
        .unwrap();
        published.document.validate().unwrap();
    }

    #[test]
    fn path_array_move_adapts_guide_frame_and_remains_fresh() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [12.0, 8.0]);
        let guide = document.add(
            "Guide",
            Geometry::Path {
                ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
            },
            [20.0, 70.0],
            [100.0, 1.0],
        );
        let proposal = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: Default::default(),
                layout: Default::default(),
            }),
            [0.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        document = proposal.document;
        let output = proposal.selection[0];
        for id in [guide, output] {
            document
                .objects
                .iter_mut()
                .find(|object| object.id == id)
                .unwrap()
                .nesting_role = ArtworkNestingRole::Follower;
        }
        let capture = capture_document(&document, 6, &[source, guide, output], 0.05).unwrap();
        let mut reviewed = outcome(&capture, true);
        reviewed.placements[0].sheet_instance_id =
            format!("existing-page:{}#1", capture.active_page);
        reviewed.placements[0].sheet_id = format!("existing-page:{}", capture.active_page);
        let published = publish_layout(
            &document,
            6,
            &capture,
            &reviewed,
            &settings(NestingDestination::ActivePage),
        )
        .unwrap();
        crate::linked_artwork::require_fresh(
            &published.document,
            &published.document.linked_artwork,
        )
        .unwrap();
        assert_eq!(published.selected_ids.len(), 3);
    }

    #[test]
    fn stale_linked_output_is_refused_before_nesting_capture() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [30.0, 20.0]);
        let proposal = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::Clone,
            [60.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        document = proposal.document;
        document
            .objects
            .iter_mut()
            .find(|object| object.id == source)
            .unwrap()
            .size[0] += 2.0;
        let before = document.clone();
        let error = capture_document(&document, 7, &[source], 0.05)
            .unwrap_err()
            .to_string();
        assert!(error.contains("stale") || error.contains("updating"));
        assert_eq!(document, before);
    }
}

#[cfg(test)]
#[path = "nesting_host/cancellation_tests.rs"]
mod cancellation_tests;

#[cfg(test)]
mod containment_tests;
