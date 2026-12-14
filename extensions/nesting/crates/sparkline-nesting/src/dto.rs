use serde::{Deserialize, Serialize};

/// Version 2 adds the independently verified allocated Page-area objective.
/// Version 3 adds collision-only piece clearance; a version-2 consumer would
/// ignore it, so version 2 is rejected rather than read leniently.
pub const SCHEMA_VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

pub type Ring = Vec<Point>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Region {
    pub outer: Ring,
    #[serde(default)]
    pub holes: Vec<Ring>,
    pub authority: GeometryAuthority,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GeometryAuthority {
    ExactPolygon,
    AnalyticProxy {
        shape: AnalyticShape,
        max_error_mm: f64,
        conservative: bool,
        source_digest: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum AnalyticShape {
    Circle {
        center: Point,
        radius_mm: f64,
    },
    Ellipse {
        center: Point,
        radii_mm: [f64; 2],
        rotation_deg: f64,
    },
    BezierRegion {
        outer: BezierContour,
        #[serde(default)]
        holes: Vec<BezierContour>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct BezierContour {
    pub start: Point,
    pub segments: Vec<BezierSegment>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "segment", rename_all = "snake_case")]
pub enum BezierSegment {
    Line {
        to: Point,
    },
    Quadratic {
        control: Point,
        to: Point,
    },
    Cubic {
        control1: Point,
        control2: Point,
        to: Point,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Piece {
    pub piece_id: String,
    pub member_ids: Vec<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    pub regions: Vec<Region>,
    /// Keep-out geometry that moves rigidly with the piece without being
    /// material: artwork the piece carries outside its own outline. Every
    /// other piece, obstacle and sheet margin stays clear of it; it adds no
    /// material area and no shared cut, and may overlap this piece's material.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clearance: Vec<Region>,
    #[serde(default = "default_quantity")]
    pub quantity: u32,
    #[serde(default)]
    pub pivot_mm: Option<Point>,
    #[serde(default = "default_rotations")]
    pub allowed_rotations_deg: Vec<f64>,
}

impl Piece {
    /// Everything other pieces must stay clear of: material, then clearance.
    pub fn footprint(&self) -> impl Iterator<Item = &Region> + '_ {
        self.regions.iter().chain(&self.clearance)
    }
}

fn default_quantity() -> u32 {
    1
}
fn default_rotations() -> Vec<f64> {
    vec![0.0]
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Sheet {
    pub sheet_id: String,
    pub size_mm: [f64; 2],
    #[serde(default = "default_quantity")]
    pub quantity: u32,
    #[serde(default)]
    pub obstacles: Vec<Region>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IncompletePolicy {
    #[default]
    RejectPartial,
    AllowPartial,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct NestOptions {
    #[serde(default)]
    pub prefer_common_lines: bool,
    #[serde(default)]
    pub spacing_mm: f64,
    #[serde(default)]
    pub edge_margin_mm: f64,
    #[serde(default)]
    pub allow_parts_in_holes: bool,
    #[serde(default)]
    pub incomplete_policy: IncompletePolicy,
    #[serde(default = "default_pages")]
    pub max_pages: u32,
    #[serde(default = "default_candidates")]
    pub max_candidates: u64,
    #[serde(default = "default_axis_candidates")]
    pub max_axis_candidates: usize,
}

fn default_pages() -> u32 {
    1
}
fn default_candidates() -> u64 {
    250_000
}
fn default_axis_candidates() -> usize {
    96
}

impl Default for NestOptions {
    fn default() -> Self {
        Self {
            prefer_common_lines: false,
            spacing_mm: 0.0,
            edge_margin_mm: 0.0,
            allow_parts_in_holes: false,
            incomplete_policy: IncompletePolicy::RejectPartial,
            max_pages: default_pages(),
            max_candidates: default_candidates(),
            max_axis_candidates: default_axis_candidates(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct WorkBudget {
    #[serde(default = "default_input_bytes")]
    pub max_input_bytes: usize,
    #[serde(default = "default_vertices")]
    pub max_vertices: usize,
    /// Zero means no wall-clock limit; candidate and input limits still apply.
    #[serde(default)]
    pub max_search_time_ms: u64,
    #[serde(default = "default_strategies")]
    pub max_strategies: u8,
}

fn default_input_bytes() -> usize {
    64 * 1024 * 1024
}
fn default_vertices() -> usize {
    2_000_000
}
fn default_strategies() -> u8 {
    4
}

impl Default for WorkBudget {
    fn default() -> Self {
        Self {
            max_input_bytes: default_input_bytes(),
            max_vertices: default_vertices(),
            max_search_time_ms: 0,
            max_strategies: default_strategies(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct NestRequest {
    pub schema_version: u32,
    pub operation_id: String,
    pub document_id: String,
    pub document_revision: u64,
    pub job_id: String,
    pub pieces: Vec<Piece>,
    pub sheets: Vec<Sheet>,
    #[serde(default)]
    pub options: NestOptions,
    #[serde(default)]
    pub work_budget: WorkBudget,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub struct RigidTransform {
    pub rotation_deg: f64,
    pub translation_mm: Point,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Placement {
    pub instance_id: String,
    pub piece_id: String,
    pub member_ids: Vec<String>,
    pub sheet_instance_id: String,
    pub sheet_id: String,
    pub transform: RigidTransform,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Unplaced {
    pub instance_id: String,
    pub piece_id: String,
    pub reason_code: String,
    pub explanation: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Objective {
    /// Straight-edge estimate only; finalized machining coverage is host-owned.
    #[serde(default)]
    pub shared_cut_mm: f64,
    pub pages_used: u32,
    pub placed_count: usize,
    pub total_count: usize,
    pub material_area_mm2: f64,
    /// Rectangular stock required around each used sheet's placed extents,
    /// including the configured edge margin once on every side.
    pub required_stock_area_mm2: f64,
    /// Full physical area of the sheet instances used by this proposal.
    pub allocated_sheet_area_mm2: f64,
    pub used_envelope_area_mm2: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct VerificationReceipt {
    pub verifier_id: String,
    pub verified: bool,
    pub minimum_clearance_mm: Option<f64>,
    pub checked_pairs: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct NestOutcome {
    pub schema_version: u32,
    pub operation_id: String,
    pub document_id: String,
    pub document_revision: u64,
    pub request_sha256: String,
    pub solver_id: String,
    pub complete: bool,
    pub placements: Vec<Placement>,
    pub unplaced: Vec<Unplaced>,
    pub objective: Objective,
    pub candidates_tested: u64,
    pub verification: VerificationReceipt,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct NestPortfolioOutcome {
    pub schema_version: u32,
    pub operation_id: String,
    pub proposals: Vec<NestOutcome>,
    pub stopped: bool,
    pub timed_out: bool,
    pub total_candidates_tested: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ProgressEvent {
    Prepare {
        expanded_pieces: usize,
        sheet_instances: usize,
    },
    Search {
        placed: usize,
        total: usize,
        candidates_tested: u64,
    },
    Verify {
        placements: usize,
    },
    Proposal {
        index: usize,
        complete: bool,
        pages_used: u32,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VerifyEnvelope {
    pub request: NestRequest,
    pub outcome: NestOutcome,
}
