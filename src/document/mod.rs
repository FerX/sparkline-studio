pub(crate) mod box_copies;
pub use box_copies::{BoxCopyClearance, BoxPartCopy, BOX_COPY_SCHEMA};
mod box_family;
pub(crate) use box_family::geometry_digest as box_geometry_digest;
pub use box_family::{BoxFamily, BoxFamilyMember};
mod content;
mod location;
mod unplaced;
pub use location::ArtworkLocation;
mod groups;
pub(crate) use groups::MAX_GROUP_DEPTH;
mod job_machine;
mod job_transfer;
mod no_go;
mod processing_program;
mod reference_sheets;
mod workspace;
pub(crate) use processing_program::{ProcessingField, ProcessingValidationError};
pub use processing_program::{
    ProcessingProgram, ProcessingStage, StageId, StageRecipe, MAX_PROCESSING_STAGES,
};
pub use reference_sheets::{ReferenceLabel, ReferencePolyline, ReferenceSheet};
pub use workspace::MoveCoordinates;

pub use crate::geometry::{Geometry, Op};
use crate::material_contract::MaterialLinks;
use crate::palette::PaletteKey;
pub use content::{ContentSource, EffectSource, TextOnPathSource, TextSource};
use kurbo::{BezPath, Rect, Shape};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const CURRENT_VERSION: u32 = 40;
pub const POLYHEDRON_VERSION: u32 = 40;
pub const DRAFTING_VERSION: u32 = 39;
/// Longest note a Job may carry.
pub const MAX_JOB_NOTES_CHARS: usize = 4_000;
/// First project schema that stores Job notes.
pub const JOB_NOTES_VERSION: u32 = 38;
pub const MAX_DOCUMENT_OBJECTS: usize = 10_000;
pub const MAX_PATH_OPERATIONS: usize = 100_000;
pub const MAX_PAGE_DIMENSION_MM: f64 = 10_000.;
pub const DEFAULT_LAYER_ID: LayerId = 0;
pub const DEFAULT_JOB_ID: JobId = 0;
pub const DEFAULT_PAGE_ID: PageId = 0;
pub const DEFAULT_SAMPLE_INTERVAL_MM: f64 = 0.1;
pub type LayerId = u64;
pub type JobId = u64;
pub type PageId = u64;
pub type GroupId = u64;

fn default_next_stage_id() -> StageId {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: JobId,
    pub name: String,
    pub active_layer: LayerId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimization: Option<crate::path_optimization::OptimizationProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_s_max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_page_size_mm: Option<[f64; 2]>,
    /// Operator reminders for this Job. They stay in the project and follow the
    /// Job between files; they are never part of a plan or of machine output.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Page {
    /// Immutable construction inputs for generating a fresh page after free edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polyhedron: Option<sparkline_box_design::polyhedron::Design>,
    pub id: PageId,
    pub job_id: JobId,
    pub name: String,
    pub size: [f64; 2],
    pub origin: [f64; 2],
    pub visible: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub enum GeneratorSource {
    Calibration(Box<crate::calibration::StoredCalibration>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: GroupId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<GroupId>,
    #[serde(rename = "page_id")]
    pub location: ArtworkLocation,
    pub name: String,
    pub member_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<GeneratorSource>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LayerMode {
    Line,
    Image,
    Fill,
    FillLine,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct OutlineRecipe {
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub passes: u32,
}

impl Default for OutlineRecipe {
    fn default() -> Self {
        Self {
            speed_mm_min: 1_000.0,
            power_percent: 20.0,
            passes: 1,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub id: LayerId,
    pub job_id: JobId,
    pub name: String,
    pub color: [u8; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette_key: Option<PaletteKey>,
    pub enabled: bool,
    #[serde(
        default = "default_layer_visibility",
        skip_serializing_if = "layer_is_shown"
    )]
    pub view_enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub air_assist: bool,
    pub program: ProcessingProgram,
    #[serde(default, skip_serializing_if = "MaterialLinks::is_empty")]
    pub material_links: MaterialLinks,
}

fn layer_is_shown(shown: &bool) -> bool {
    *shown
}

fn default_layer_visibility() -> bool {
    true
}

impl Layer {
    pub fn default_line() -> Self {
        Self::default_line_for(DEFAULT_JOB_ID, DEFAULT_LAYER_ID)
    }

    pub fn default_line_for(job_id: JobId, id: LayerId) -> Self {
        let stage_id = legacy_stage_id(id, 0).expect("default layer identity is valid");
        Self {
            id,
            job_id,
            name: "C00".into(),
            color: [22, 121, 160],
            palette_key: None,
            enabled: true,
            view_enabled: true,
            air_assist: false,
            program: ProcessingProgram::single(ProcessingStage {
                id: stage_id,
                name: "Line".into(),
                enabled: true,
                recipe: StageRecipe::line(1_000.0, 20.0),
            })
            .expect("default processing program is valid"),
            material_links: MaterialLinks::default(),
        }
    }

    pub fn palette_label(&self) -> String {
        self.palette_key.map_or_else(
            || (u128::from(self.id) + 30).to_string(),
            |key| {
                key.processing_index().map_or_else(
                    || key.stable_name().to_owned(),
                    |index| format!("{index:02}"),
                )
            },
        )
    }

    pub fn is_processing_output(&self) -> bool {
        self.enabled && !self.palette_key.is_some_and(PaletteKey::is_tool)
    }

    pub fn primary_stage(&self) -> &StageRecipe {
        self.program.primary()
    }

    pub fn replace_program(&mut self, program: ProcessingProgram) -> Result<(), String> {
        program.validate()?;
        self.material_links.validate_for_program(&program)?;
        self.program = program;
        Ok(())
    }

    pub fn replace_stage(&mut self, stage: ProcessingStage) -> Result<(), String> {
        let program = self.program.replace_stage(stage.id, stage)?;
        self.replace_program(program)
    }

    /// Atomic compatibility path for producers that still create one-stage
    /// layers. General editors must replace the reviewed complete program.
    pub(crate) fn update_primary_stage(
        &mut self,
        update: impl FnOnce(&mut StageRecipe),
    ) -> Result<(), String> {
        let id = self.program.stages()[0].id;
        let mut stage = self.program.stages()[0].clone();
        update(&mut stage.recipe);
        let program = self.program.replace_stage(id, stage)?;
        self.replace_program(program)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        self.program.validate()?;
        if self
            .palette_key
            .is_some_and(|key| self.color != key.display_rgb())
        {
            return Err("Canonical layer display color does not match its palette identity".into());
        }
        self.material_links.validate_for_program(&self.program)?;
        if self.name.trim().is_empty() {
            return Err("Layer name cannot be empty".into());
        }
        Ok(())
    }
}

impl std::ops::Deref for Layer {
    type Target = StageRecipe;

    fn deref(&self) -> &Self::Target {
        self.primary_stage()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LayerWire {
    Current {
        id: LayerId,
        job_id: JobId,
        name: String,
        color: [u8; 3],
        #[serde(default)]
        palette_key: Option<PaletteKey>,
        enabled: bool,
        #[serde(default = "default_layer_visibility")]
        view_enabled: bool,
        #[serde(default)]
        air_assist: bool,
        program: ProcessingProgram,
        #[serde(default)]
        material_links: MaterialLinks,
    },
    Legacy(LegacyLayer),
}

impl<'de> Deserialize<'de> for Layer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match LayerWire::deserialize(deserializer)? {
            LayerWire::Current {
                id,
                job_id,
                name,
                color,
                palette_key,
                enabled,
                view_enabled,
                air_assist,
                program,
                material_links,
            } => Ok(Self {
                id,
                job_id,
                name,
                color,
                palette_key,
                enabled,
                view_enabled,
                air_assist,
                program,
                material_links,
            }),
            LayerWire::Legacy(layer) => {
                let id = layer.id;
                let job_id = layer.job_id.unwrap_or(DEFAULT_JOB_ID);
                layer
                    .into_layer(job_id, id)
                    .map_err(serde::de::Error::custom)
            }
        }
    }
}

fn legacy_stage_id(layer_id: LayerId, offset: u64) -> Result<StageId, String> {
    layer_id
        .checked_mul(2)
        .and_then(|id| id.checked_add(offset + 1))
        .ok_or_else(|| "Stage identifier overflow".into())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ImportedFormat {
    Svg,
    Raster,
    Pdf,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct ImportedSource {
    pub format: ImportedFormat,
    pub source_sha256: String,
    pub element_id: Option<String>,
    pub group_ids: Vec<String>,
}

impl ImportedSource {
    fn validate(&self) -> Result<(), String> {
        if self.source_sha256.len() != 64
            || !self
                .source_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || self.element_id.as_ref().is_some_and(|id| id.len() > 512)
            || self.group_ids.len() > 64
            || self.group_ids.iter().any(|id| id.len() > 512)
        {
            return Err("Invalid or oversized imported-source provenance".into());
        }
        Ok(())
    }
}

const MAX_IMPORTED_CONTRIBUTORS: usize = 1_000;
const MAX_RAW_IMPORTED_CONTRIBUTORS: usize = 100_000;
const MAX_IMPORTED_GROUP_IDS: usize = 4_096;
const MAX_IMPORTED_SOURCE_STRING_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct ImportedContributorBudget {
    group_ids: usize,
    string_bytes: usize,
}

impl ImportedContributorBudget {
    fn add(&mut self, source: &ImportedSource, unique_count: usize) -> Result<(), String> {
        if unique_count > MAX_IMPORTED_CONTRIBUTORS {
            return Err("Imported contributor provenance exceeds 1,000 sources".into());
        }
        source.validate()?;
        let group_ids = self
            .group_ids
            .checked_add(source.group_ids.len())
            .ok_or("Imported contributor group budget overflow")?;
        let source_strings = source
            .source_sha256
            .len()
            .checked_add(source.element_id.as_ref().map_or(0, String::len))
            .ok_or("Imported contributor string budget overflow")?;
        let source_strings = source
            .group_ids
            .iter()
            .try_fold(source_strings, |sum, id| sum.checked_add(id.len()))
            .ok_or("Imported contributor string budget overflow")?;
        let string_bytes = self
            .string_bytes
            .checked_add(source_strings)
            .ok_or("Imported contributor string budget overflow")?;
        if group_ids > MAX_IMPORTED_GROUP_IDS || string_bytes > MAX_IMPORTED_SOURCE_STRING_BYTES {
            return Err(
                "Imported contributor provenance exceeds its bounded metadata budget".into(),
            );
        }
        self.group_ids = group_ids;
        self.string_bytes = string_bytes;
        Ok(())
    }
}

fn validate_imported_contributors(sources: &[ImportedSource]) -> Result<(), String> {
    let mut seen = HashSet::with_capacity(sources.len().min(MAX_IMPORTED_CONTRIBUTORS));
    let mut budget = ImportedContributorBudget::default();
    for source in sources {
        if !seen.insert(source) {
            return Err("Imported contributor provenance contains duplicates".into());
        }
        budget.add(source, seen.len())?;
    }
    Ok(())
}
fn default_processing_assigned() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArtworkNestingRole {
    #[default]
    Material,
    Follower,
    NoGo,
    CutoutPart,
}

impl ArtworkNestingRole {
    fn is_material(&self) -> bool {
        *self == Self::Material
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArtworkProcessingPolicy {
    #[default]
    Any,
    LineOnly,
    FillOnly,
    ReferenceOnly,
}

impl ArtworkProcessingPolicy {
    fn is_any(&self) -> bool {
        *self == Self::Any
    }

    /// Combine only actual geometry contributors; guides do not contribute policy.
    pub fn combine_for_geometry(
        policies: impl IntoIterator<Item = Self>,
    ) -> Result<Self, &'static str> {
        let mut line = false;
        let mut fill = false;
        for policy in policies {
            match policy {
                Self::Any => {}
                Self::LineOnly => line = true,
                Self::FillOnly => fill = true,
                Self::ReferenceOnly => {
                    return Err("Reference-only artwork cannot contribute machining geometry")
                }
            }
        }
        match (line, fill) {
            (true, true) => {
                Err("Line-only and fill-only sources cannot be combined into one processing result")
            }
            (true, false) => Ok(Self::LineOnly),
            (false, true) => Ok(Self::FillOnly),
            (false, false) => Ok(Self::Any),
        }
    }

    pub fn allows_program(self, program: &ProcessingProgram) -> bool {
        match self {
            Self::Any => true,
            Self::LineOnly => {
                !program.stages().is_empty()
                    && program
                        .stages()
                        .iter()
                        .all(|stage| stage.recipe.mode == LayerMode::Line)
            }
            Self::FillOnly => {
                !program.stages().is_empty()
                    && program
                        .stages()
                        .iter()
                        .all(|stage| stage.recipe.mode == LayerMode::Fill)
            }
            Self::ReferenceOnly => false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub id: u64,
    pub name: String,
    pub origin: [f64; 2],
    pub size: [f64; 2],
    #[serde(
        default,
        skip_serializing_if = "crate::placement::AffinePlacement::is_identity"
    )]
    pub placement: crate::placement::AffinePlacement,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_bridge_anchors: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_coupling: Option<crate::nodes::coupling::Coupling>,
    pub color: [u8; 3],
    pub fill: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_fill_rule: Option<crate::fill::FillRule>,
    pub stroke_width_mm: f64,
    pub visible: bool,
    pub geometry: Geometry,
    pub layer_id: LayerId,
    #[serde(rename = "page_id")]
    pub location: ArtworkLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_source: Option<ContentSource>,
    #[serde(default = "default_processing_assigned")]
    pub processing_assigned: bool,
    #[serde(default, skip_serializing_if = "ArtworkProcessingPolicy::is_any")]
    pub processing_policy: ArtworkProcessingPolicy,
    #[serde(default, skip_serializing_if = "ArtworkNestingRole::is_material")]
    pub nesting_role: ArtworkNestingRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_source: Option<ImportedSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_centers: Option<crate::snap_centers::ImportedCenters>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contributor_provenance: Vec<ImportedSource>,
    #[serde(default, skip_serializing_if = "crate::cad::Drafting::is_empty")]
    pub drafting: crate::cad::Drafting,
}

impl Object {
    /// The font file a text-backed object keeps so the text can be edited
    /// again. Copies of the object share it, so cache keys and estimates of
    /// what a copy costs leave it out.
    pub(crate) fn font_file_mut(&mut self) -> Option<&mut Arc<Vec<u8>>> {
        match &mut self.content_source {
            Some(ContentSource::Text(text)) => Some(&mut text.font_data),
            Some(ContentSource::TextOnPath(source)) => Some(&mut source.text.font_data),
            Some(ContentSource::Effects(source)) => {
                source.source_text.as_mut().map(|text| &mut text.font_data)
            }
            _ => None,
        }
    }

    pub fn uses_even_odd_fill(&self) -> bool {
        self.nesting_role == ArtworkNestingRole::CutoutPart
            || self.source_fill_rule == Some(crate::fill::FillRule::EvenOdd)
    }

    pub fn node_model(
        &self,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<crate::nodes::NodeModel, String> {
        let mut model = crate::nodes::NodeModel::from_path_cancel(&self.path(), cancel)
            .map_err(|error| format!("Invalid node source: {error:?}"))?;
        if let Some(coupling) = &self.node_coupling {
            coupling.apply(&self.geometry, &mut model, cancel)?;
        }
        Ok(model)
    }

    pub fn effective_imported_sources(&self) -> Vec<ImportedSource> {
        if self.contributor_provenance.is_empty() {
            self.imported_source.iter().cloned().collect()
        } else {
            self.contributor_provenance.clone()
        }
    }

    pub fn set_imported_contributors(
        &mut self,
        sources: impl IntoIterator<Item = ImportedSource>,
    ) -> Result<(), String> {
        let canonical = Self::canonical_imported_contributors(sources)?;
        self.assign_canonical_imported_contributors(canonical);
        Ok(())
    }

    /// Validate, bound and stably deduplicate imported leaves without mutating an object.
    pub fn canonical_imported_contributors(
        sources: impl IntoIterator<Item = ImportedSource>,
    ) -> Result<Vec<ImportedSource>, String> {
        let mut canonical = Vec::new();
        let mut seen = HashSet::with_capacity(MAX_IMPORTED_CONTRIBUTORS);
        let mut budget = ImportedContributorBudget::default();
        let mut raw_count = 0usize;
        for source in sources {
            raw_count = raw_count
                .checked_add(1)
                .ok_or("Imported contributor input count overflow")?;
            if raw_count > MAX_RAW_IMPORTED_CONTRIBUTORS {
                return Err("Imported contributor input exceeds 100,000 sources".into());
            }
            if seen.contains(&source) {
                continue;
            }
            budget.add(&source, seen.len() + 1)?;
            seen.insert(source.clone());
            canonical.push(source);
        }
        Ok(canonical)
    }

    fn assign_canonical_imported_contributors(&mut self, mut canonical: Vec<ImportedSource>) {
        let (imported_source, contributor_provenance) = match canonical.len() {
            0 => (None, Vec::new()),
            1 => (canonical.pop(), Vec::new()),
            _ => (None, canonical),
        };
        self.imported_source = imported_source;
        self.contributor_provenance = contributor_provenance;
    }

    pub fn local_path(&self) -> BezPath {
        self.geometry.path(self.origin, self.size)
    }

    pub fn path(&self) -> BezPath {
        self.placement.map_path(self.local_path())
    }

    pub fn local_bounds(&self) -> Rect {
        if crate::reference_points::reference_point(self).is_some() {
            return Rect::new(
                self.origin[0],
                self.origin[1],
                self.origin[0],
                self.origin[1],
            );
        }
        if matches!(self.content_source, Some(ContentSource::Code(_))) {
            Rect::from_origin_size(
                (self.origin[0], self.origin[1]),
                (self.size[0], self.size[1]),
            )
        } else {
            self.geometry.bounds(self.origin, self.size)
        }
    }

    pub fn bounds(&self) -> Rect {
        if let Some(point) = crate::reference_points::reference_point(self) {
            return Rect::from_points(point, point);
        }
        if matches!(self.content_source, Some(ContentSource::Code(_))) {
            self.placement.map_bounds(self.local_bounds())
        } else {
            self.path().bounding_box()
        }
    }
}

fn legacy_document_snapping() -> crate::snap_settings::SnapPreferences {
    crate::snap_settings::SnapPreferences {
        inherited_defaults: true,
        ..Default::default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub version: u32,
    pub name: String,
    #[serde(default = "legacy_document_snapping")]
    pub snapping: crate::snap_settings::SnapPreferences,
    pub jobs: Vec<Job>,
    pub pages: Vec<Page>,
    pub groups: Vec<Group>,
    #[serde(default)]
    pub variable_templates: Vec<crate::variable_text::PersistedVariableTemplate>,
    #[serde(default)]
    pub linked_artwork: Vec<crate::linked_artwork::LinkedArtwork>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_sheets: Vec<ReferenceSheet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub box_families: Vec<BoxFamily>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub box_copies: Vec<BoxPartCopy>,
    #[serde(default = "default_next_link_id")]
    pub next_link_id: u64,
    pub next_job_id: JobId,
    pub next_page_id: PageId,
    pub next_group_id: GroupId,
    pub active_job: JobId,
    pub active_page: PageId,
    pub objects: Vec<Object>,
    pub next_id: u64,
    pub layers: Vec<Layer>,
    pub next_layer_id: LayerId,
    #[serde(default = "default_next_stage_id")]
    pub next_stage_id: StageId,
    #[serde(skip)]
    loaded_from: Option<PathBuf>,
    #[serde(skip)]
    loaded_legacy: bool,
}

impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.name == other.name
            && self.snapping == other.snapping
            && self.jobs == other.jobs
            && self.pages == other.pages
            && self.groups == other.groups
            && self.variable_templates == other.variable_templates
            && self.linked_artwork == other.linked_artwork
            && self.reference_sheets == other.reference_sheets
            && self.box_families == other.box_families
            && self.box_copies == other.box_copies
            && self.next_link_id == other.next_link_id
            && self.next_job_id == other.next_job_id
            && self.next_page_id == other.next_page_id
            && self.next_group_id == other.next_group_id
            && self.active_job == other.active_job
            && self.active_page == other.active_page
            && self.objects == other.objects
            && self.next_id == other.next_id
            && self.layers == other.layers
            && self.next_layer_id == other.next_layer_id
            && self.next_stage_id == other.next_stage_id
    }
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            name: "Untitled".into(),
            snapping: Default::default(),
            jobs: vec![Job {
                id: DEFAULT_JOB_ID,
                name: "Job 1".into(),
                active_layer: DEFAULT_LAYER_ID,
                optimization: None,
                confirmed_s_max: None,
                default_page_size_mm: None,
                notes: String::new(),
            }],
            pages: vec![Page {
                polyhedron: None,
                id: DEFAULT_PAGE_ID,
                job_id: DEFAULT_JOB_ID,
                name: "Page 1".into(),
                size: [300., 220.],
                origin: [0., 0.],
                visible: true,
            }],
            groups: vec![],
            variable_templates: vec![],
            linked_artwork: vec![],
            reference_sheets: vec![],
            box_families: vec![],
            box_copies: vec![],
            next_link_id: 1,
            next_job_id: 1,
            next_page_id: 1,
            next_group_id: 1,
            active_job: DEFAULT_JOB_ID,
            active_page: DEFAULT_PAGE_ID,
            objects: vec![],
            next_id: 1,
            layers: vec![Layer::default_line()],
            next_layer_id: 1,
            next_stage_id: 2,
            loaded_from: None,
            loaded_legacy: false,
        }
    }
}

impl Document {
    pub fn add(&mut self, name: &str, geometry: Geometry, origin: [f64; 2], size: [f64; 2]) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.objects.push(Object {
            processing_assigned: true,
            processing_policy: ArtworkProcessingPolicy::Any,
            nesting_role: ArtworkNestingRole::Material,
            imported_source: None,
            snap_centers: None,
            contributor_provenance: Vec::new(),
            drafting: Default::default(),
            id,
            name: name.into(),
            geometry,
            origin,
            size,
            placement: crate::placement::AffinePlacement::identity(),
            manual_bridge_anchors: Vec::new(),
            node_coupling: None,
            color: [22, 121, 160],
            fill: None,
            source_fill_rule: None,
            stroke_width_mm: 0.35,
            visible: true,
            layer_id: self.active_layer_id(),
            location: self.active_page.into(),
            content_source: None,
        });
        id
    }

    pub fn active_page_record(&self) -> Result<&Page, String> {
        self.pages
            .iter()
            .find(|page| page.id == self.active_page)
            .ok_or_else(|| "Active page does not exist".into())
    }

    pub fn page_size(&self) -> [f64; 2] {
        self.active_page_record()
            .map(|page| page.size)
            .expect("validated documents always have an active page")
    }

    pub fn set_page_size(&mut self, size: [f64; 2]) -> Result<(), String> {
        self.resize_page(self.active_page, size, None)
    }

    pub fn active_objects(&self) -> impl DoubleEndedIterator<Item = &Object> + Clone {
        self.objects_at(ArtworkLocation::Page(self.active_page))
    }

    /// Editing membership only; callers must not broaden active-Page processing.
    pub fn objects_at(
        &self,
        location: ArtworkLocation,
    ) -> impl DoubleEndedIterator<Item = &Object> + Clone {
        self.objects
            .iter()
            .filter(move |object| object.location == location)
    }

    /// Owner-local to Document XY translation. Invalid owners have no frame.
    pub fn location_origin(&self, location: ArtworkLocation) -> Option<[f64; 2]> {
        match location {
            ArtworkLocation::Page(id) => self.pages.iter().find(|p| p.id == id).map(|p| p.origin),
            ArtworkLocation::Unplaced { .. } => self.location_job(location).map(|_| [0., 0.]),
        }
    }

    pub fn location_job(&self, location: ArtworkLocation) -> Option<JobId> {
        match location {
            ArtworkLocation::Page(id) => self.pages.iter().find(|p| p.id == id).map(|p| p.job_id),
            ArtworkLocation::Unplaced { unplaced_job } => self
                .jobs
                .iter()
                .any(|j| j.id == unplaced_job)
                .then_some(unplaced_job),
        }
    }

    pub fn active_layer_id(&self) -> LayerId {
        self.jobs
            .iter()
            .find(|job| job.id == self.active_job)
            .map(|job| job.active_layer)
            .expect("validated documents always have an active Job")
    }

    pub fn job_layers(&self, job_id: JobId) -> impl DoubleEndedIterator<Item = &Layer> + Clone {
        self.layers
            .iter()
            .filter(move |layer| layer.job_id == job_id)
    }

    pub fn active_job_layers(&self) -> impl DoubleEndedIterator<Item = &Layer> + Clone {
        self.job_layers(self.active_job)
    }

    pub fn layer(&self, layer_id: LayerId) -> Option<&Layer> {
        self.layers.iter().find(|layer| layer.id == layer_id)
    }

    pub fn set_active_page(&mut self, page_id: PageId) -> Result<(), String> {
        let page = self
            .pages
            .iter()
            .find(|page| page.id == page_id)
            .ok_or("Page does not exist")?;
        self.active_job = page.job_id;
        self.active_page = page.id;
        Ok(())
    }

    pub fn add_job(&mut self, name: &str) -> Result<JobId, String> {
        if name.trim().is_empty() {
            return Err("Job name cannot be empty".into());
        }
        let job_id = self.next_job_id;
        let page_id = self.next_page_id;
        let next_job_id = job_id.checked_add(1).ok_or("Job identifier overflow")?;
        let next_page_id = page_id.checked_add(1).ok_or("Page identifier overflow")?;
        let layer_id = self.next_layer_id;
        let next_layer_id = layer_id.checked_add(1).ok_or("Layer identifier overflow")?;
        let stage_id = self.next_stage_id;
        let next_stage_id = stage_id.checked_add(1).ok_or("Stage identifier overflow")?;
        let size = self.page_size();
        self.jobs.push(Job {
            id: job_id,
            name: name.into(),
            active_layer: layer_id,
            optimization: None,
            confirmed_s_max: None,
            default_page_size_mm: None,
            notes: String::new(),
        });
        self.layers.push(Layer {
            id: layer_id,
            job_id,
            name: PaletteKey::Gray.stable_name().into(),
            color: PaletteKey::Gray.display_rgb(),
            palette_key: Some(PaletteKey::Gray),
            enabled: true,
            view_enabled: true,
            air_assist: false,
            program: ProcessingProgram::single(ProcessingStage {
                id: stage_id,
                name: "Line".into(),
                enabled: true,
                recipe: StageRecipe::line(1_000.0, 20.0),
            })?,
            material_links: MaterialLinks::default(),
        });
        self.pages.push(Page {
            polyhedron: None,
            id: page_id,
            job_id,
            name: "Page 1".into(),
            size,
            origin: [0., 0.],
            visible: true,
        });
        self.next_job_id = next_job_id;
        self.next_page_id = next_page_id;
        self.next_layer_id = next_layer_id;
        self.next_stage_id = next_stage_id;
        self.active_job = job_id;
        self.active_page = page_id;
        Ok(job_id)
    }

    pub fn add_page(
        &mut self,
        job_id: JobId,
        name: &str,
        size: [f64; 2],
        origin: [f64; 2],
    ) -> Result<PageId, String> {
        if !self.jobs.iter().any(|job| job.id == job_id) {
            return Err("Job does not exist".into());
        }
        if name.trim().is_empty() {
            return Err("Page name cannot be empty".into());
        }
        validate_page_size(size)?;
        validate_page_origin(origin)?;
        let page_id = self.next_page_id;
        let next_page_id = page_id.checked_add(1).ok_or("Page identifier overflow")?;
        self.pages.push(Page {
            polyhedron: None,
            id: page_id,
            job_id,
            name: name.into(),
            size,
            origin,
            visible: true,
        });
        self.next_page_id = next_page_id;
        Ok(page_id)
    }

    pub fn add_layer(
        &mut self,
        name: &str,
        color: [u8; 3],
        mode: LayerMode,
        speed_mm_min: f64,
        power_percent: f64,
    ) -> Result<LayerId, String> {
        self.add_layer_for_job(
            self.active_job,
            name,
            color,
            mode,
            speed_mm_min,
            power_percent,
        )
    }

    pub fn add_layer_for_job(
        &mut self,
        job_id: JobId,
        name: &str,
        color: [u8; 3],
        mode: LayerMode,
        speed_mm_min: f64,
        power_percent: f64,
    ) -> Result<LayerId, String> {
        if !self.jobs.iter().any(|job| job.id == job_id) {
            return Err("Job does not exist".into());
        }
        let stage_count = usize::from(mode == LayerMode::FillLine) + 1;
        let first_stage_id = self.next_stage_id;
        let next_stage_id = self
            .next_stage_id
            .checked_add(stage_count as u64)
            .ok_or("Stage identifier overflow")?;
        let program = legacy_program(
            mode,
            speed_mm_min,
            power_percent,
            1,
            DEFAULT_SAMPLE_INTERVAL_MM,
            crate::fill::FillSettings::default(),
            crate::cut_settings::CutSettings::default(),
            None,
            first_stage_id,
        )?;
        let layer = Layer {
            id: self.next_layer_id,
            job_id,
            name: name.into(),
            color,
            palette_key: None,
            enabled: true,
            view_enabled: true,
            air_assist: false,
            program,
            material_links: MaterialLinks::default(),
        };
        layer.validate()?;
        if self
            .layers
            .iter()
            .any(|current| current.job_id == job_id && current.name == layer.name)
        {
            return Err("Layer names must be unique within a Job".into());
        }
        let next_layer_id = self
            .next_layer_id
            .checked_add(1)
            .ok_or("Layer identifier overflow")?;
        let id = layer.id;
        self.layers.push(layer);
        self.next_layer_id = next_layer_id;
        self.next_stage_id = next_stage_id;
        Ok(id)
    }

    /// Explicit palette activation/assignment is the only creation entrypoint.
    /// Drawing a swatch or matching an old custom RGB never creates an identity.
    pub fn resolve_palette_layer(&mut self, key: PaletteKey) -> Result<LayerId, String> {
        self.resolve_palette_layer_with_defaults(
            key,
            &crate::layer_defaults::LayerProgramDefaults::default(),
        )
    }

    pub fn resolve_palette_layer_with_defaults(
        &mut self,
        key: PaletteKey,
        defaults: &crate::layer_defaults::LayerProgramDefaults,
    ) -> Result<LayerId, String> {
        if let Some(layer) = self
            .active_job_layers()
            .find(|layer| layer.palette_key == Some(key))
        {
            return Ok(layer.id);
        }
        let mut draft = self.clone();
        let base = key.processing_index().map_or_else(
            || key.stable_name().to_owned(),
            |index| format!("C{index:02}"),
        );
        let name =
            crate::job_layers::unique_layer_name(&base, draft.active_job, draft.layers.iter());
        let id = draft.add_layer(&name, key.display_rgb(), LayerMode::Line, 1000.0, 20.0)?;
        let layer = draft
            .layers
            .iter_mut()
            .find(|layer| layer.id == id)
            .expect("new layer exists");
        layer.palette_key = Some(key);
        layer.enabled = !key.is_tool();
        if !key.is_tool() {
            let (program, next) = defaults.instantiate(key, None, draft.next_stage_id)?;
            layer.program = program;
            draft.next_stage_id = next;
        }
        draft.validate()?;
        *self = draft;
        Ok(id)
    }

    pub fn remove_layer(&mut self, layer_id: LayerId) -> Result<(), String> {
        let index = self
            .layers
            .iter()
            .position(|layer| layer.id == layer_id)
            .ok_or("Layer does not exist")?;
        let job_id = self.layers[index].job_id;
        if self.job_layers(job_id).count() == 1 {
            return Err("A Job must keep at least one layer".into());
        }
        if self
            .jobs
            .iter()
            .any(|job| job.id == job_id && job.active_layer == layer_id)
        {
            return Err("The active layer cannot be removed".into());
        }
        if self
            .objects
            .iter()
            .any(|object| object.layer_id == layer_id)
        {
            return Err("A layer assigned to artwork cannot be removed".into());
        }
        self.layers.remove(index);
        Ok(())
    }

    /// Move within the owning Job's layer order; unrelated Job slots stay fixed.
    pub fn reorder_layer(&mut self, layer_id: LayerId, direction: i8) -> Result<(), String> {
        if !matches!(direction, -1 | 1) {
            return Err("Layer direction must be -1 or 1".into());
        }
        let index = self
            .layers
            .iter()
            .position(|l| l.id == layer_id)
            .ok_or("Layer does not exist")?;
        let job = self.layers[index].job_id;
        let peers: Vec<_> = self
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| l.job_id == job)
            .map(|(i, _)| i)
            .collect();
        let rank = peers.iter().position(|i| *i == index).unwrap();
        let next = rank
            .checked_add_signed(isize::from(direction))
            .filter(|r| *r < peers.len())
            .ok_or("Layer is already at this end of its Job")?;
        self.layers.swap(index, peers[next]);
        Ok(())
    }

    /// Return draft stage identities without mutating the document. An editor
    /// adopts both its reviewed programs and the returned counter in one
    /// revision-checked transaction; Cancel consumes no identity.
    pub(crate) fn allocate_stage_ids(
        &self,
        count: usize,
    ) -> Result<(Vec<StageId>, StageId), String> {
        if count == 0 || count > MAX_PROCESSING_STAGES {
            return Err("Stage identity reservation must contain 1 to 11 identities".into());
        }
        let count = u64::try_from(count).map_err(|_| "Stage identity count overflow")?;
        let next = self
            .next_stage_id
            .checked_add(count)
            .ok_or("Stage identifier overflow")?;
        Ok(((self.next_stage_id..next).collect(), next))
    }

    pub fn replace_layer_program(
        &mut self,
        layer_id: LayerId,
        program: ProcessingProgram,
    ) -> Result<(), String> {
        program.validate()?;
        let foreign_ids = self
            .layers
            .iter()
            .filter(|layer| layer.id != layer_id)
            .flat_map(|layer| layer.program.stages().iter().map(|stage| stage.id))
            .collect::<HashSet<_>>();
        if program
            .stages()
            .iter()
            .any(|stage| stage.id >= self.next_stage_id || foreign_ids.contains(&stage.id))
        {
            return Err("Replacement program contains an invalid stage identity".into());
        }
        self.validate_processing_policy_for_program(layer_id, &program)?;
        self.layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .ok_or("Layer does not exist")?
            .replace_program(program)
    }

    pub fn add_processing_stage(
        &mut self,
        layer_id: LayerId,
        index: usize,
        name: &str,
        recipe: StageRecipe,
    ) -> Result<StageId, String> {
        recipe.validate()?;
        let (ids, next_id) = self.allocate_stage_ids(1)?;
        let id = ids[0];
        let layer = self
            .layers
            .iter()
            .find(|layer| layer.id == layer_id)
            .ok_or("Layer does not exist")?;
        let program = layer.program.insert_stage(
            index,
            ProcessingStage {
                id,
                name: name.into(),
                enabled: true,
                recipe,
            },
        )?;
        self.validate_processing_policy_for_program(layer_id, &program)?;
        self.layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .expect("layer was validated above")
            .program = program;
        self.next_stage_id = next_id;
        Ok(id)
    }

    pub fn replace_processing_stage(
        &mut self,
        layer_id: LayerId,
        stage: ProcessingStage,
    ) -> Result<(), String> {
        let layer = self.layer(layer_id).ok_or("Layer does not exist")?;
        let program = layer.program.replace_stage(stage.id, stage)?;
        self.replace_layer_program(layer_id, program)
    }

    pub fn duplicate_processing_stage(
        &mut self,
        layer_id: LayerId,
        stage_id: StageId,
    ) -> Result<StageId, String> {
        let layer = self.layer(layer_id).ok_or("Layer does not exist")?;
        let source = layer
            .program
            .stage(stage_id)
            .cloned()
            .ok_or("Stage does not exist")?;
        let index = layer
            .program
            .stages()
            .iter()
            .position(|stage| stage.id == stage_id)
            .expect("stage was just found")
            + 1;
        self.add_processing_stage(
            layer_id,
            index,
            &format!("{} copy", source.name),
            source.recipe,
        )
    }

    pub fn remove_processing_stage(
        &mut self,
        layer_id: LayerId,
        stage_id: StageId,
    ) -> Result<(), String> {
        let layer = self
            .layers
            .iter()
            .find(|layer| layer.id == layer_id)
            .ok_or("Layer does not exist")?;
        let program = layer.program.remove_stage(stage_id)?;
        self.validate_processing_policy_for_program(layer_id, &program)?;
        self.layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .expect("layer was validated above")
            .replace_program(program)
    }

    pub fn move_processing_stage(
        &mut self,
        layer_id: LayerId,
        stage_id: StageId,
        index: usize,
    ) -> Result<(), String> {
        let layer = self
            .layers
            .iter()
            .find(|layer| layer.id == layer_id)
            .ok_or("Layer does not exist")?;
        let program = layer.program.move_stage(stage_id, index)?;
        self.validate_processing_policy_for_program(layer_id, &program)?;
        self.layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .expect("layer was validated above")
            .program = program;
        Ok(())
    }

    fn validate_processing_policy_for_program(
        &self,
        layer_id: LayerId,
        program: &ProcessingProgram,
    ) -> Result<(), String> {
        if self.objects.iter().any(|object| {
            object.processing_assigned
                && object.layer_id == layer_id
                && !object.processing_policy.allows_program(program)
        }) {
            return Err("The layer program is incompatible with assigned artwork".into());
        }
        Ok(())
    }

    pub fn set_active_layer(&mut self, layer_id: LayerId) -> Result<(), String> {
        if !self
            .layers
            .iter()
            .any(|layer| layer.id == layer_id && layer.job_id == self.active_job)
        {
            return Err("Layer does not belong to the active Job".into());
        }
        self.jobs
            .iter_mut()
            .find(|job| job.id == self.active_job)
            .ok_or("Active Job does not exist")?
            .active_layer = layer_id;
        Ok(())
    }

    pub fn assign_layer(&mut self, object_ids: &[u64], layer_id: LayerId) -> Result<(), String> {
        let layer = self
            .layers
            .iter()
            .find(|layer| layer.id == layer_id)
            .ok_or("Layer does not exist")?;
        let layer_job = layer.job_id;
        let requested: HashSet<u64> = object_ids.iter().copied().collect();
        if requested.is_empty() {
            return Err("Select at least one object".into());
        }
        if requested.iter().any(|id| {
            self.objects
                .iter()
                .find(|object| object.id == *id)
                .is_none_or(|object| self.location_job(object.location) != Some(layer_job))
        }) {
            return Err("Every selected object and its layer must belong to the same Job".into());
        }
        if requested.iter().any(|id| {
            self.objects.iter().any(|object| {
                object.id == *id && !object.processing_policy.allows_program(&layer.program)
            })
        }) {
            return Err("Selected artwork is incompatible with this processing layer".into());
        }
        for object in &mut self.objects {
            if requested.contains(&object.id) {
                object.layer_id = layer_id;
                object.processing_assigned = true;
            }
        }
        Ok(())
    }

    pub fn unassign_processing(&mut self, object_ids: &[u64]) -> Result<(), String> {
        let requested: HashSet<_> = object_ids.iter().copied().collect();
        if requested.is_empty()
            || requested
                .iter()
                .any(|id| !self.objects.iter().any(|object| object.id == *id))
        {
            return Err("Select existing artwork to remove its processing assignment".into());
        }
        for object in &mut self.objects {
            if requested.contains(&object.id) {
                object.processing_assigned = false;
            }
        }
        Ok(())
    }

    pub fn set_processing_policy(
        &mut self,
        object_ids: &[u64],
        policy: ArtworkProcessingPolicy,
    ) -> Result<(), String> {
        let requested: HashSet<_> = object_ids.iter().copied().collect();
        if requested.is_empty()
            || requested
                .iter()
                .any(|id| !self.objects.iter().any(|object| object.id == *id))
        {
            return Err("Select existing artwork before changing its processing policy".into());
        }
        if policy != ArtworkProcessingPolicy::ReferenceOnly
            && self.objects.iter().any(|object| {
                requested.contains(&object.id)
                    && object.processing_assigned
                    && self
                        .layers
                        .iter()
                        .find(|layer| layer.id == object.layer_id)
                        .is_none_or(|layer| !policy.allows_program(&layer.program))
            })
        {
            return Err("The processing policy is incompatible with the assigned layer".into());
        }
        for object in &mut self.objects {
            if requested.contains(&object.id) {
                object.processing_policy = policy;
                if policy == ArtworkProcessingPolicy::ReferenceOnly {
                    object.processing_assigned = false;
                }
            }
        }
        Ok(())
    }

    /// Display-only layer mask; machining retains its own inclusion policy.
    pub fn artwork_visible(&self, object: &Object) -> bool {
        object.is_no_go()
            || (object.visible
                && self
                    .layer(object.layer_id)
                    .is_some_and(|layer| layer.view_enabled))
    }

    /// Processing inclusion is independent from the display-only visibility mask.
    pub fn set_layer_processing_enabled(
        &mut self,
        id: LayerId,
        enabled: bool,
    ) -> Result<(), String> {
        let layer = self
            .layers
            .iter_mut()
            .find(|layer| layer.id == id && layer.job_id == self.active_job)
            .ok_or("The layer does not belong to the active Job")?;
        if layer
            .palette_key
            .is_some_and(crate::palette::PaletteKey::is_tool)
        {
            return Err("Reference layers do not produce processing output".into());
        }
        layer.enabled = enabled;
        Ok(())
    }

    pub fn set_layer_visibility(&mut self, id: LayerId, shown: bool) -> Result<(), String> {
        let layer = self
            .layers
            .iter_mut()
            .find(|layer| layer.id == id && layer.job_id == self.active_job)
            .ok_or("The layer does not belong to the active Job")?;
        if !shown && self.version < 14 {
            return Err("Layer visibility requires project schema 14".into());
        }
        layer.view_enabled = shown;
        Ok(())
    }

    pub fn requires_save_as(&self) -> bool {
        self.version != CURRENT_VERSION || self.loaded_legacy
    }

    pub fn loaded_from(&self) -> Option<&Path> {
        self.loaded_from.as_deref()
    }

    pub fn upgraded_copy(&self) -> Result<Self, String> {
        if !(1..=CURRENT_VERSION).contains(&self.version) {
            return Err("Unsupported project version".into());
        }
        let mut upgraded = self.clone();
        upgraded.version = CURRENT_VERSION;
        upgraded.snapping.inherited_defaults = false;
        upgraded.loaded_legacy = self.requires_save_as();
        upgraded.validate()?;
        Ok(upgraded)
    }

    /// Return the canonical current-schema value written inside a project
    /// container. This does not mutate the loaded legacy document or its path.
    pub fn canonical_container_copy(&self) -> Result<Self, String> {
        if !(1..=CURRENT_VERSION).contains(&self.version) {
            return Err("Unsupported project version".into());
        }
        let mut canonical = self.clone();
        canonical.version = CURRENT_VERSION;
        canonical.snapping.inherited_defaults = false;
        canonical.loaded_from = None;
        canonical.loaded_legacy = false;
        canonical.validate()?;
        Ok(canonical)
    }

    pub fn save_as_current(&self, path: &Path) -> Result<Self, String> {
        if self.requires_save_as() {
            if let Some(source) = self.loaded_from() {
                if same_path(source, path) {
                    return Err("Legacy projects must be saved to a different path".into());
                }
            }
        }
        let mut upgraded = self.upgraded_copy()?;
        upgraded.write_current(path)?;
        upgraded.loaded_from = Some(absolute_path(path));
        upgraded.loaded_legacy = false;
        Ok(upgraded)
    }

    pub fn validate(&self) -> Result<(), String> {
        no_go::validate(self)?;
        box_family::validate_families(self)?;
        box_copies::validate(self)?;
        if self.version < 24 && !self.reference_sheets.is_empty() {
            return Err("Reference sheets require project schema 24; use explicit Save As".into());
        }
        reference_sheets::validate_reference_sheets(&self.reference_sheets)?;
        if self.version < 23
            && self
                .objects
                .iter()
                .any(|object| object.nesting_role != ArtworkNestingRole::Material)
        {
            return Err(
                "Nesting follower roles require project schema 23; use explicit Save As".into(),
            );
        }
        if !(1..=CURRENT_VERSION).contains(&self.version)
            || self.objects.len() > MAX_DOCUMENT_OBJECTS
        {
            return Err("Unsupported project or object count".into());
        }
        if self.version >= 28 && self.snapping.inherited_defaults {
            return Err("Current project is missing Snap settings".into());
        }
        for page in &self.pages {
            if let Some(design) = &page.polyhedron {
                if self.version < POLYHEDRON_VERSION || !design.valid_parameters() {
                    return Err("Invalid polyhedron page parameters or schema".into());
                }
            }
        }
        self.snapping.validate()?;
        if self.version < 37
            && self.objects.iter().any(|object| {
                matches!(&object.content_source, Some(ContentSource::Effects(source))
                    if source.stages.iter().any(|stage| stage.effect.requires_schema_37()))
            })
        {
            return Err("These effects require project schema 37; use Save As".into());
        }
        if self.jobs.is_empty() || self.pages.is_empty() {
            return Err("A document must contain at least one Job and Page".into());
        }
        let mut job_ids = HashSet::new();
        for job in &self.jobs {
            if job.name.trim().is_empty() || !job_ids.insert(job.id) || job.id >= self.next_job_id {
                return Err("Invalid Job identity or name".into());
            }
            if job
                .confirmed_s_max
                .is_some_and(|value| !(1..=1_000_000).contains(&value))
            {
                return Err("Invalid Job controller power confirmation".into());
            }
            if self.version < 21 && job.confirmed_s_max.is_some() {
                return Err("Job controller power confirmation requires schema21".into());
            }
            if let Some(size) = job.default_page_size_mm {
                if self.version < 36 {
                    return Err("Job Page defaults require project schema 36; use Save As".into());
                }
                validate_page_size(size)?;
            }
            if !job.notes.is_empty() {
                if self.version < JOB_NOTES_VERSION {
                    return Err("Job notes require project schema 38; use Save As".into());
                }
                if job.notes.chars().count() > MAX_JOB_NOTES_CHARS || job.notes.contains('\0') {
                    return Err("Job notes are too long or contain invalid characters".into());
                }
            }
            if let Some(profile) = &job.optimization {
                if profile.version != 1 {
                    return Err("Unsupported optimization profile version".into());
                }
                profile.settings.validate()?;
            }
        }
        let mut page_ids = HashSet::new();
        for page in &self.pages {
            validate_page_size(page.size)?;
            validate_page_origin(page.origin)?;
            if page.name.trim().is_empty()
                || !page_ids.insert(page.id)
                || page.id >= self.next_page_id
                || !job_ids.contains(&page.job_id)
            {
                return Err("Invalid Page identity, name or Job".into());
            }
        }
        if self
            .jobs
            .iter()
            .any(|job| !self.pages.iter().any(|page| page.job_id == job.id))
        {
            return Err("Every Job must contain at least one Page".into());
        }
        let active_page = self
            .pages
            .iter()
            .find(|page| page.id == self.active_page)
            .ok_or("Active Page does not exist")?;
        if self.active_job != active_page.job_id || !job_ids.contains(&self.active_job) {
            return Err("Active Job and Page do not agree".into());
        }
        if self.layers.is_empty() {
            return Err("A document must contain at least one layer".into());
        }
        let mut layer_ids = HashSet::new();
        let mut layer_names = HashSet::new();
        let mut palette_keys = HashSet::new();
        let mut stage_ids = HashSet::new();
        for layer in &self.layers {
            if self.version < 18
                && layer
                    .program
                    .stages()
                    .iter()
                    .any(|s| s.recipe.image_tone.is_some())
            {
                return Err("Image tone overrides require project schema 18; use Save As".into());
            }
            layer.validate()?;
            if layer
                .palette_key
                .is_some_and(|key| !palette_keys.insert((layer.job_id, key)))
            {
                return Err("Palette identities must be unique within a Job".into());
            }
            if !job_ids.contains(&layer.job_id)
                || !layer_ids.insert(layer.id)
                || !layer_names.insert((layer.job_id, layer.name.as_str()))
            {
                return Err(
                    "Layer identities must be unique and names unique within their Job".into(),
                );
            }
            if layer.id >= self.next_layer_id {
                return Err("Invalid next layer identifier".into());
            }
            for stage in layer.program.stages() {
                if stage.id >= self.next_stage_id || !stage_ids.insert(stage.id) {
                    return Err(
                        "Stage identities must be unique and below the next identity".into(),
                    );
                }
            }
        }
        for job in &self.jobs {
            if !self
                .layers
                .iter()
                .any(|layer| layer.job_id == job.id && layer.id == job.active_layer)
            {
                return Err("Every Job must own its active layer and at least one layer".into());
            }
        }

        let page_jobs = self
            .pages
            .iter()
            .map(|p| (ArtworkLocation::Page(p.id), p.job_id))
            .chain(
                self.jobs
                    .iter()
                    .map(|j| (ArtworkLocation::Unplaced { unplaced_job: j.id }, j.id)),
            )
            .collect::<std::collections::HashMap<_, _>>();
        let layer_jobs = self
            .layers
            .iter()
            .map(|layer| (layer.id, layer.job_id))
            .collect::<std::collections::HashMap<_, _>>();
        let layer_programs = self
            .layers
            .iter()
            .map(|layer| (layer.id, &layer.program))
            .collect::<std::collections::HashMap<_, _>>();

        let mut ids = HashSet::new();
        let mut embedded_assets = HashSet::new();
        let mut embedded_asset_bytes = 0u64;
        for object in &self.objects {
            if !object.drafting.is_empty() {
                if self.version < DRAFTING_VERSION {
                    return Err(
                        "CAD annotations require project schema 39; save the project first".into(),
                    );
                }
                object.drafting.validate()?;
            }
            if self.version < 34
                && object
                    .effective_imported_sources()
                    .iter()
                    .any(|source| source.format == ImportedFormat::Pdf)
            {
                return Err("PDF provenance requires project schema 34; use Save As".into());
            }
            if self.version < 12 && object.processing_policy != ArtworkProcessingPolicy::Any {
                return Err("Artwork processing policies require project schema 12".into());
            }
            if self.version < 13 && object.processing_policy == ArtworkProcessingPolicy::FillOnly {
                return Err("Fill-only artwork policy requires project schema 13".into());
            }
            if object.processing_assigned
                && !layer_programs
                    .get(&object.layer_id)
                    .is_some_and(|program| object.processing_policy.allows_program(program))
            {
                return Err("Artwork processing policy is incompatible with its layer".into());
            }
            if object.imported_source.is_some() && !object.contributor_provenance.is_empty() {
                return Err("Imported source and contributor provenance cannot coexist".into());
            }
            if let Some(centers) = &object.snap_centers {
                if self.version < 27 {
                    return Err("Imported snap centers require project schema 27".into());
                }
                centers.validate()?;
            }
            if let Some(source) = &object.imported_source {
                source.validate()?;
            }
            if object.contributor_provenance.len() == 1 {
                return Err("A single imported contributor must use imported_source".into());
            }
            validate_imported_contributors(&object.contributor_provenance)?;
            if object.manual_bridge_anchors.len() > 100
                || object
                    .manual_bridge_anchors
                    .iter()
                    .flatten()
                    .any(|value| !value.is_finite() || value.abs() > 100_000.)
            {
                return Err("Invalid manual bridge anchors".into());
            }
            if object.node_coupling.is_some() {
                if self.version < 29 {
                    return Err("Node coupling requires project schema 29".into());
                }
                object.node_model(&std::sync::atomic::AtomicBool::new(false))?;
            }
            if !ids.insert(object.id)
                || object.id >= self.next_id
                || layer_jobs.get(&object.layer_id) != page_jobs.get(&object.location)
                || !page_jobs.contains_key(&object.location)
                || !object.stroke_width_mm.is_finite()
                || object.stroke_width_mm < 0.
                || object.placement.validate().is_err()
                || object
                    .origin
                    .iter()
                    .any(|value| !value.is_finite() || value.abs() > 100_000.)
                || object.size.iter().any(|value| {
                    !value.is_finite() || *value <= 0. || *value > MAX_PAGE_DIMENSION_MM
                })
            {
                return Err("Invalid object coordinates, identity or layer".into());
            }
            if let Some(content_source) = &object.content_source {
                if self.version < 31
                    && matches!(content_source, ContentSource::Drawing(source) if matches!(source.kind,crate::drawing::DrawingKind::DualStar { .. }))
                {
                    return Err("Dual-radius stars require project schema 31".into());
                }
                if self.version < 30
                    && matches!(content_source, ContentSource::Drawing(source) if matches!(source.kind, crate::drawing::DrawingKind::Star { .. }))
                {
                    return Err("Parametric stars require project schema 30".into());
                }
                content_source.validate()?;
                accumulate_content_assets(
                    content_source,
                    &mut embedded_assets,
                    &mut embedded_asset_bytes,
                )?;
            }
            match &object.geometry {
                Geometry::Curve { points } => {
                    if points
                        .iter()
                        .flatten()
                        .any(|value| !value.is_finite() || value.abs() > 1000.)
                    {
                        return Err("Invalid curve handles".into());
                    }
                }
                Geometry::Path { ops } => {
                    if ops.len() > MAX_PATH_OPERATIONS {
                        return Err("Path is too complex for this prototype".into());
                    }
                    for op in ops {
                        let values: Vec<f64> = match op {
                            Op::M(a) | Op::L(a) => a.to_vec(),
                            Op::Q(a, b) => [a.as_slice(), b.as_slice()].concat(),
                            Op::C(a, b, c) => [a.as_slice(), b.as_slice(), c.as_slice()].concat(),
                            Op::Z => vec![],
                        };
                        if values
                            .iter()
                            .any(|value| !value.is_finite() || value.abs() > 1000.)
                        {
                            return Err("Invalid path coordinates".into());
                        }
                    }
                }
                Geometry::Image {
                    width,
                    height,
                    rgba,
                } => {
                    let pixels = u64::from(*width)
                        .checked_mul(u64::from(*height))
                        .ok_or("Image overflow")?;
                    let size = pixels.checked_mul(4).ok_or("Image overflow")?;
                    if *width == 0
                        || *height == 0
                        || pixels > crate::image_tools::MAX_SOURCE_PIXELS
                        || usize::try_from(size).ok() != Some(rgba.len())
                    {
                        return Err("Invalid or oversized embedded image".into());
                    }
                    accumulate_arc_bytes(rgba, &mut embedded_assets, &mut embedded_asset_bytes)?;
                }
                _ => {}
            }
        }
        if self.variable_templates.len() > 64 {
            return Err("Too many saved variable templates".into());
        }
        let mut template_ids = HashSet::new();
        for template in &self.variable_templates {
            if !template_ids.insert(&template.id) {
                return Err("Duplicate variable template identity".into());
            }
            template
                .validate_structure()
                .map_err(|error| error.to_string())?;
        }
        if self.version < 16
            && self.variable_templates.iter().any(|template| {
                template.generated_definition_fingerprint.is_some()
                    || !template.generated_value_fingerprints.is_empty()
            })
        {
            return Err(
                "Generated input baselines require project version 16 and explicit Save As".into(),
            );
        }
        if self.version < 15
            && self.variable_templates.iter().any(|template| {
                !template.detached_item_keys.is_empty()
                    || template
                        .generated
                        .iter()
                        .any(|part| part.baseline.is_some())
            })
        {
            return Err(
                "Variable update baselines require project version 15 and explicit Save As".into(),
            );
        }
        if self.linked_artwork.len() > 4096
            || self
                .linked_artwork
                .iter()
                .any(|link| link.id >= self.next_link_id)
        {
            return Err("Invalid linked artwork identity budget".into());
        }
        if self.version < 14 && self.layers.iter().any(|layer| !layer.view_enabled) {
            return Err("Layer visibility requires project schema 14".into());
        }
        if self.version < 10
            && self
                .objects
                .iter()
                .any(|object| !object.contributor_provenance.is_empty())
        {
            return Err("Imported contributor provenance requires project schema 10; use Save As to upgrade".into());
        }
        if self.version < 11
            && self
                .linked_artwork
                .iter()
                .any(|link| !link.additional_source_ids.is_empty() || link.clone_frame.is_some())
        {
            return Err(
                "Multi-parent Clone membership requires project schema 11; use Save As to upgrade"
                    .into(),
            );
        }
        if self.version < 9
            && self.objects.iter().any(|object| {
                object
                    .content_source
                    .as_ref()
                    .is_some_and(content_requires_text_path_schema9)
            })
        {
            return Err("Retained text anchors and extended path text options require project schema 9; use Save As to upgrade".into());
        }
        if self.version < 8
            && (self.objects.iter().any(|o| o.location.page_id().is_none())
                || self.groups.iter().any(|g| g.location.page_id().is_none()))
        {
            return Err(
                "Unplaced artwork requires project schema 8; use Save As to upgrade".into(),
            );
        }
        if self.version < 7
            && self
                .linked_artwork
                .iter()
                .any(|link| matches!(link.kind, crate::linked_artwork::LinkKind::PathArray(_)))
        {
            return Err("Path Array requires project schema 7; use Save As to upgrade".into());
        }
        crate::linked_artwork::validate_graph(self, &self.linked_artwork)?;
        for link in &self.linked_artwork {
            let output = self
                .objects
                .iter()
                .find(|object| object.id == link.output_id)
                .ok_or("Linked output does not exist")?;
            for input_id in link.input_ids() {
                let input = self
                    .objects
                    .iter()
                    .find(|object| object.id == input_id)
                    .ok_or("Linked input does not exist")?;
                if page_jobs.get(&input.location) != page_jobs.get(&output.location) {
                    return Err("Linked inputs and output must belong to the same Job".into());
                }
            }
        }
        self.validate_group_hierarchy()?;
        let mut group_ids = HashSet::new();

        for group in &self.groups {
            if let Some(GeneratorSource::Calibration(source)) = &group.source {
                source.validate().map_err(|error| error.to_string())?;
                if self.version < 20 && !source.config.output_language.is_english() {
                    return Err("Localized calibration output requires project version 20 and explicit Save As".into());
                }
                if self.version < 17 && source.config.annotation_recipe.is_some() {
                    return Err("Custom calibration annotations require project version 17 and explicit Save As".into());
                }
                if self.version < 19 && source.publication.is_some() {
                    return Err("Calibration publication ownership requires project version 19 and explicit Save As".into());
                }
                if self.version < 22 && source.schema_version == 4 {
                    return Err("Compact calibration processing requires project version 22 and explicit Save As".into());
                }
            }
            if group.name.trim().is_empty()
                || !group_ids.insert(group.id)
                || group.id >= self.next_group_id
                || !page_jobs.contains_key(&group.location)
                || group.member_ids.is_empty()
            {
                return Err("Invalid group identity, name or artwork location".into());
            }
            let mut local_members = HashSet::new();
            for member_id in &group.member_ids {
                if !local_members.insert(*member_id)
                    || !self
                        .objects
                        .iter()
                        .any(|object| object.id == *member_id && object.location == group.location)
                {
                    return Err("Group members must be unique artwork in the same location".into());
                }
            }
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if self.version != CURRENT_VERSION {
            return Err("This legacy project requires Save As before it can be upgraded".into());
        }
        if self.loaded_legacy
            && self
                .loaded_from()
                .is_some_and(|source| same_path(source, path))
        {
            return Err("Legacy projects cannot overwrite their original source".into());
        }
        self.write_current(path)
    }

    fn write_current(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        for template in &self.variable_templates {
            template.validate().map_err(|error| error.to_string())?;
        }
        if self.version != CURRENT_VERSION {
            return Err("Only the current project schema can be written".into());
        }
        let bytes = serde_json::to_vec(self).map_err(|error| error.to_string())?;
        let tmp = path.with_extension(format!(
            "spark.tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| error.to_string())?
                .as_nanos()
        ));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map_err(|error: std::io::Error| error.to_string())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        if fs::metadata(path).map_err(|error| error.to_string())?.len() > 256 * 1024 * 1024 {
            return Err("Project exceeds prototype size limit".into());
        }
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        Self::load_legacy_bytes(&bytes, absolute_path(path))
    }

    /// Decode a bounded legacy JSON payload already read by a storage worker.
    pub(crate) fn load_legacy_bytes(bytes: &[u8], source: PathBuf) -> Result<Self, String> {
        let header: VersionHeader =
            serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let mut document = match header.version {
            1 => LegacyDocumentV1::read(bytes, source)?,
            2 => LegacyDocumentV2::read(bytes, source)?,
            3 => LegacyDocumentV3::read(bytes, source)?,
            4..=CURRENT_VERSION => {
                let mut document: Self =
                    serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
                document.loaded_from = Some(source);
                document.loaded_legacy = header.version != CURRENT_VERSION;
                document
            }
            _ => return Err("Unsupported project version".into()),
        };
        document.normalize_next_stage_id()?;
        document.validate()?;
        for template in &document.variable_templates {
            template.validate().map_err(|error| error.to_string())?;
        }
        Ok(document)
    }

    pub(crate) fn normalize_next_stage_id(&mut self) -> Result<(), String> {
        let required = self
            .layers
            .iter()
            .flat_map(|layer| layer.program.stages())
            .map(|stage| stage.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("Stage identifier overflow")?;
        self.next_stage_id = self.next_stage_id.max(required);
        Ok(())
    }

    pub fn demo() -> Self {
        let mut document = Self {
            name: "First light".into(),
            ..Self::default()
        };
        document.add(
            "Rounded study / rectangle",
            Geometry::Rectangle,
            [32., 32.],
            [94., 60.],
        );
        document.add("Circle", Geometry::Ellipse, [160., 32.], [60., 60.]);
        document.add(
            "Bezier study",
            Geometry::Curve {
                points: [[0., 0.8], [0.2, -0.15], [0.75, 1.25], [1., 0.2]],
            },
            [32., 118.],
            [98., 55.],
        );
        let mut rgba = vec![];
        for y in 0..64u32 {
            for x in 0..64u32 {
                let value = ((x ^ y) * 4) as u8;
                let circle = (x as f32 - 32.).hypot(y as f32 - 32.) < 22.;
                let pixel = if circle {
                    [value, 80, 190, 255]
                } else {
                    [240, 243, 246, 255]
                };
                rgba.extend_from_slice(&pixel);
            }
        }
        let image_layer = document
            .add_layer("C01", [225, 80, 40], LayerMode::Image, 1_500., 35.)
            .expect("demo image layer is valid");
        document
            .set_active_layer(image_layer)
            .expect("demo image layer exists");
        document.add(
            "Embedded image",
            Geometry::Image {
                width: 64,
                height: 64,
                rgba: Arc::new(rgba),
            },
            [166., 118.],
            [54., 54.],
        );
        document
            .set_active_layer(DEFAULT_LAYER_ID)
            .expect("default demo layer exists");
        document
    }
}

fn content_requires_text_path_schema9(content: &ContentSource) -> bool {
    match content {
        ContentSource::TextOnPath(source) => {
            source.text_anchor.is_some() || !source.use_kerning || source.start_offset_mm < 0.
        }
        ContentSource::Effects(source) => source
            .source_content
            .as_deref()
            .is_some_and(content_requires_text_path_schema9),
        _ => false,
    }
}

fn accumulate_content_assets(
    content: &ContentSource,
    identities: &mut HashSet<usize>,
    total: &mut u64,
) -> Result<(), String> {
    match content {
        ContentSource::Text(text) => accumulate_arc_bytes(&text.font_data, identities, total),
        ContentSource::TextOnPath(source) => {
            accumulate_arc_bytes(&source.text.font_data, identities, total)
        }
        ContentSource::Effects(source) => {
            if let Some(text) = &source.source_text {
                accumulate_arc_bytes(&text.font_data, identities, total)?;
            }
            if let Some(nested) = &source.source_content {
                accumulate_content_assets(nested, identities, total)?;
            }
            Ok(())
        }
        ContentSource::Image(source) => {
            accumulate_arc_bytes(&source.original.rgba, identities, total)
        }
        ContentSource::Code(_) | ContentSource::Symbol(_) | ContentSource::Drawing(_) => Ok(()),
    }
}

fn accumulate_arc_bytes(
    bytes: &Arc<Vec<u8>>,
    identities: &mut HashSet<usize>,
    total: &mut u64,
) -> Result<(), String> {
    let identity = Arc::as_ptr(bytes) as usize;
    if identities.insert(identity) {
        *total = checked_embedded_asset_total(*total, bytes.len() as u64)?;
    }
    Ok(())
}

fn checked_embedded_asset_total(current: u64, additional: u64) -> Result<u64, String> {
    let total = current
        .checked_add(additional)
        .ok_or("Embedded asset size overflow")?;
    if total > crate::image_tools::MAX_EMBEDDED_ASSET_BYTES {
        Err("Embedded source assets exceed 256 MiB".into())
    } else {
        Ok(total)
    }
}

#[derive(Deserialize)]
struct VersionHeader {
    version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyDocumentV1 {
    version: u32,
    name: String,
    page: [f64; 2],
    objects: Vec<LegacyObjectV1>,
    next_id: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyDocumentV2 {
    version: u32,
    name: String,
    page: [f64; 2],
    objects: Vec<LegacyObjectV2>,
    next_id: u64,
    layers: Vec<LegacyLayer>,
    next_layer_id: LayerId,
    active_layer: LayerId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyDocumentV3 {
    version: u32,
    name: String,
    jobs: Vec<LegacyJobV3>,
    pages: Vec<Page>,
    groups: Vec<Group>,
    #[serde(default)]
    variable_templates: Vec<crate::variable_text::PersistedVariableTemplate>,
    #[serde(default)]
    linked_artwork: Vec<crate::linked_artwork::LinkedArtwork>,
    #[serde(default = "default_next_link_id")]
    next_link_id: u64,
    next_job_id: JobId,
    next_page_id: PageId,
    next_group_id: GroupId,
    active_job: JobId,
    active_page: PageId,
    objects: Vec<Object>,
    next_id: u64,
    layers: Vec<LegacyLayer>,
    next_layer_id: LayerId,
    active_layer: LayerId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyJobV3 {
    id: JobId,
    name: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyLayer {
    id: LayerId,
    #[serde(default)]
    job_id: Option<JobId>,
    name: String,
    color: [u8; 3],
    mode: LayerMode,
    speed_mm_min: f64,
    power_percent: f64,
    passes: u32,
    enabled: bool,
    sample_interval_mm: f64,
    #[serde(default)]
    fill: crate::fill::FillSettings,
    #[serde(default)]
    cut: crate::cut_settings::CutSettings,
    #[serde(default)]
    outline: Option<OutlineRecipe>,
}

impl LegacyLayer {
    fn into_layer(self, job_id: JobId, id: LayerId) -> Result<Layer, String> {
        let first_stage_id = legacy_stage_id(id, 0)?;
        Ok(Layer {
            id,
            job_id,
            name: self.name,
            color: self.color,
            palette_key: None,
            enabled: self.enabled,
            view_enabled: true,
            air_assist: false,
            program: legacy_program(
                self.mode,
                self.speed_mm_min,
                self.power_percent,
                self.passes,
                self.sample_interval_mm,
                self.fill,
                self.cut,
                self.outline,
                first_stage_id,
            )?,
            material_links: MaterialLinks::default(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn legacy_program(
    mode: LayerMode,
    speed_mm_min: f64,
    power_percent: f64,
    passes: u32,
    sample_interval_mm: f64,
    fill: crate::fill::FillSettings,
    cut: crate::cut_settings::CutSettings,
    outline: Option<OutlineRecipe>,
    first_stage_id: StageId,
) -> Result<ProcessingProgram, String> {
    let base = StageRecipe {
        image_tone: None,
        mode: match mode {
            LayerMode::FillLine => LayerMode::Fill,
            other => other,
        },
        speed_mm_min,
        power_percent,
        passes,
        sample_interval_mm,
        fill,
        cut,
    };
    let mut stages = vec![ProcessingStage {
        id: first_stage_id,
        name: match base.mode {
            LayerMode::Line => "Line",
            LayerMode::Image => "Image",
            LayerMode::Fill => "Fill",
            LayerMode::FillLine => unreachable!(),
        }
        .into(),
        enabled: true,
        recipe: base.clone(),
    }];
    if mode == LayerMode::FillLine {
        let outline = outline.unwrap_or(OutlineRecipe {
            speed_mm_min,
            power_percent,
            passes,
        });
        let second = first_stage_id
            .checked_add(1)
            .ok_or("Stage identifier overflow")?;
        stages.push(ProcessingStage {
            id: second,
            name: "Line".into(),
            enabled: true,
            recipe: StageRecipe {
                image_tone: None,
                mode: LayerMode::Line,
                speed_mm_min: outline.speed_mm_min,
                power_percent: outline.power_percent,
                passes: outline.passes,
                sample_interval_mm,
                fill: base.fill,
                cut: crate::cut_settings::CutSettings::default(),
            },
        });
    }
    ProcessingProgram::new(stages, 1)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyObjectV2 {
    id: u64,
    name: String,
    origin: [f64; 2],
    size: [f64; 2],
    color: [u8; 3],
    fill: Option<[u8; 3]>,
    stroke_width_mm: f64,
    visible: bool,
    geometry: Geometry,
    layer_id: LayerId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyObjectV1 {
    id: u64,
    name: String,
    origin: [f64; 2],
    size: [f64; 2],
    color: [u8; 3],
    fill: Option<[u8; 3]>,
    visible: bool,
    geometry: Geometry,
}

impl LegacyDocumentV1 {
    fn read(bytes: &[u8], source: PathBuf) -> Result<Document, String> {
        let legacy: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if legacy.version != 1 {
            return Err("Invalid legacy project version".into());
        }
        Ok(Document {
            snapping: legacy_document_snapping(),
            version: 1,
            name: legacy.name,
            jobs: compatibility_jobs(),
            pages: compatibility_pages(legacy.page),
            groups: vec![],
            variable_templates: vec![],
            linked_artwork: vec![],
            reference_sheets: vec![],
            box_families: vec![],
            box_copies: vec![],
            next_link_id: 1,
            next_job_id: 1,
            next_page_id: 1,
            next_group_id: 1,
            active_job: DEFAULT_JOB_ID,
            active_page: DEFAULT_PAGE_ID,
            objects: legacy
                .objects
                .into_iter()
                .map(|object| Object {
                    processing_assigned: true,
                    processing_policy: ArtworkProcessingPolicy::Any,
                    nesting_role: ArtworkNestingRole::Material,
                    imported_source: None,
                    snap_centers: None,
                    contributor_provenance: Vec::new(),
                    drafting: Default::default(),
                    id: object.id,
                    name: object.name,
                    origin: object.origin,
                    size: object.size,
                    placement: crate::placement::AffinePlacement::identity(),
                    manual_bridge_anchors: Vec::new(),
                    node_coupling: None,
                    color: object.color,
                    fill: object.fill,
                    source_fill_rule: None,
                    stroke_width_mm: 0.35,
                    visible: object.visible,
                    geometry: object.geometry,
                    layer_id: DEFAULT_LAYER_ID,
                    location: DEFAULT_PAGE_ID.into(),
                    content_source: None,
                })
                .collect(),
            next_id: legacy.next_id,
            layers: vec![Layer::default_line()],
            next_layer_id: 1,
            next_stage_id: 2,
            loaded_from: Some(source),
            loaded_legacy: true,
        })
    }
}

impl LegacyDocumentV2 {
    fn read(bytes: &[u8], source: PathBuf) -> Result<Document, String> {
        let legacy: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if legacy.version != 2 {
            return Err("Invalid legacy project version".into());
        }
        Ok(Document {
            snapping: legacy_document_snapping(),
            version: 2,
            name: legacy.name,
            jobs: vec![Job {
                id: DEFAULT_JOB_ID,
                name: "Job 1".into(),
                active_layer: legacy.active_layer,
                optimization: None,
                confirmed_s_max: None,
                default_page_size_mm: None,
                notes: String::new(),
            }],
            pages: compatibility_pages(legacy.page),
            groups: vec![],
            variable_templates: vec![],
            linked_artwork: vec![],
            reference_sheets: vec![],
            box_families: vec![],
            box_copies: vec![],
            next_link_id: 1,
            next_job_id: 1,
            next_page_id: 1,
            next_group_id: 1,
            active_job: DEFAULT_JOB_ID,
            active_page: DEFAULT_PAGE_ID,
            objects: legacy
                .objects
                .into_iter()
                .map(|object| Object {
                    processing_assigned: true,
                    processing_policy: ArtworkProcessingPolicy::Any,
                    nesting_role: ArtworkNestingRole::Material,
                    imported_source: None,
                    snap_centers: None,
                    contributor_provenance: Vec::new(),
                    drafting: Default::default(),
                    id: object.id,
                    name: object.name,
                    origin: object.origin,
                    size: object.size,
                    placement: crate::placement::AffinePlacement::identity(),
                    manual_bridge_anchors: Vec::new(),
                    node_coupling: None,
                    color: object.color,
                    fill: object.fill,
                    source_fill_rule: None,
                    stroke_width_mm: object.stroke_width_mm,
                    visible: object.visible,
                    geometry: object.geometry,
                    layer_id: object.layer_id,
                    location: DEFAULT_PAGE_ID.into(),
                    content_source: None,
                })
                .collect(),
            next_id: legacy.next_id,
            layers: legacy
                .layers
                .into_iter()
                .map(|layer| {
                    let id = layer.id;
                    layer.into_layer(DEFAULT_JOB_ID, id)
                })
                .collect::<Result<Vec<_>, _>>()?,
            next_layer_id: legacy.next_layer_id,
            next_stage_id: legacy
                .next_layer_id
                .checked_mul(2)
                .and_then(|id| id.checked_add(1))
                .ok_or("Stage identifier overflow")?,
            loaded_from: Some(source),
            loaded_legacy: true,
        })
    }
}

impl LegacyDocumentV3 {
    fn read(bytes: &[u8], source: PathBuf) -> Result<Document, String> {
        let mut legacy: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if legacy.version != 3 || legacy.jobs.is_empty() || legacy.layers.is_empty() {
            return Err("Invalid schema-3 project".into());
        }
        let page_jobs = legacy
            .pages
            .iter()
            .map(|page| (page.id, page.job_id))
            .collect::<std::collections::HashMap<_, _>>();
        let first_free_layer = legacy
            .layers
            .iter()
            .map(|layer| layer.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("Layer identifier overflow")?;
        let mut next_layer_id = legacy.next_layer_id.max(first_free_layer);
        let mut layer_map = std::collections::HashMap::new();
        let mut layers = Vec::with_capacity(legacy.layers.len() * legacy.jobs.len());
        let mut jobs = Vec::with_capacity(legacy.jobs.len());
        for (job_index, job) in legacy.jobs.into_iter().enumerate() {
            for source_layer in legacy.layers.iter().cloned() {
                let old_id = source_layer.id;
                let new_id = if job_index == 0 {
                    old_id
                } else {
                    let id = next_layer_id;
                    next_layer_id = next_layer_id
                        .checked_add(1)
                        .ok_or("Layer identifier overflow")?;
                    id
                };
                layer_map.insert((job.id, old_id), new_id);
                layers.push(source_layer.into_layer(job.id, new_id)?);
            }
            let active_layer = *layer_map
                .get(&(job.id, legacy.active_layer))
                .ok_or("Schema-3 active layer does not exist")?;
            jobs.push(Job {
                id: job.id,
                name: job.name,
                active_layer,
                optimization: None,
                confirmed_s_max: None,
                default_page_size_mm: None,
                notes: String::new(),
            });
        }
        for object in &mut legacy.objects {
            let job_id = *page_jobs
                .get(
                    &object
                        .location
                        .page_id()
                        .ok_or("Schema-3 artwork has no Page")?,
                )
                .ok_or("Schema-3 object Page does not exist")?;
            object.layer_id = *layer_map
                .get(&(job_id, object.layer_id))
                .ok_or("Schema-3 object layer does not exist")?;
        }
        Ok(Document {
            snapping: legacy_document_snapping(),
            version: 3,
            name: legacy.name,
            jobs,
            pages: legacy.pages,
            groups: legacy.groups,
            variable_templates: legacy.variable_templates,
            linked_artwork: legacy.linked_artwork,
            reference_sheets: vec![],
            box_families: vec![],
            box_copies: vec![],
            next_link_id: legacy.next_link_id,
            next_job_id: legacy.next_job_id,
            next_page_id: legacy.next_page_id,
            next_group_id: legacy.next_group_id,
            active_job: legacy.active_job,
            active_page: legacy.active_page,
            objects: legacy.objects,
            next_id: legacy.next_id,
            layers,
            next_layer_id,
            next_stage_id: next_layer_id
                .checked_mul(2)
                .and_then(|id| id.checked_add(1))
                .ok_or("Stage identifier overflow")?,
            loaded_from: Some(source),
            loaded_legacy: true,
        })
    }
}

fn compatibility_jobs() -> Vec<Job> {
    vec![Job {
        id: DEFAULT_JOB_ID,
        name: "Job 1".into(),
        active_layer: DEFAULT_LAYER_ID,
        optimization: None,
        confirmed_s_max: None,
        default_page_size_mm: None,
        notes: String::new(),
    }]
}

fn compatibility_pages(size: [f64; 2]) -> Vec<Page> {
    vec![Page {
        polyhedron: None,
        id: DEFAULT_PAGE_ID,
        job_id: DEFAULT_JOB_ID,
        name: "Page 1".into(),
        size,
        origin: [0., 0.],
        visible: true,
    }]
}

fn validate_page_size(size: [f64; 2]) -> Result<(), String> {
    if size
        .iter()
        .any(|value| !value.is_finite() || *value <= 0. || *value > MAX_PAGE_DIMENSION_MM)
    {
        return Err("Page size must be finite and between 0 and 10,000 mm".into());
    }
    Ok(())
}

fn validate_page_origin(origin: [f64; 2]) -> Result<(), String> {
    if origin
        .iter()
        .any(|value| !value.is_finite() || value.abs() > 100_000.)
    {
        return Err("Page origin must be finite and within 100,000 mm".into());
    }
    Ok(())
}

fn absolute_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(path)
        }
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    absolute_path(left) == absolute_path(right)
}

#[derive(Default)]
pub struct History {
    pub undo: Vec<Document>,
    pub redo: Vec<Document>,
}

impl History {
    pub fn record(&mut self, before: Document, after: &Document) {
        if before != *after {
            self.undo.push(before);
            while self.undo.len() > 64
                || self.undo.len() > 1
                    && self
                        .undo
                        .iter()
                        .map(|document| {
                            document
                                .objects
                                .iter()
                                .map(|object| {
                                    if let Geometry::Image { rgba, .. } = &object.geometry {
                                        rgba.len()
                                    } else {
                                        512
                                    }
                                })
                                .sum::<usize>()
                        })
                        .sum::<usize>()
                        > 128 * 1024 * 1024
            {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    pub fn undo(&mut self, document: &mut Document) {
        if let Some(previous) = self.undo.pop() {
            self.redo.push(document.clone());
            *document = previous;
        }
    }

    pub fn redo(&mut self, document: &mut Document) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(document.clone());
            *document = next;
        }
    }
}

fn default_next_link_id() -> u64 {
    1
}

#[cfg(test)]
mod tests;

mod construction;

#[cfg(test)]
mod palette_identity_tests;

#[cfg(test)]
mod nesting_role_schema_tests;

#[cfg(test)]
mod reference_sheet_schema_tests;
