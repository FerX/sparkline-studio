use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const SCHEMA_V1: u32 = 1;
pub const ALGORITHM_REVISION: &str = "sparkline-rectangular-box-3";

fn default_true() -> bool {
    true
}
fn default_lid_clearance() -> f64 {
    0.1
}
fn default_lid_play() -> f64 {
    0.3
}
fn default_lid_height() -> f64 {
    12.0
}
fn default_brim_height() -> f64 {
    3.0
}
fn default_handle_height() -> f64 {
    24.0
}
fn default_hole_diameter() -> f64 {
    20.0
}
fn default_slot_length() -> f64 {
    30.0
}
fn default_slot_width() -> f64 {
    10.0
}
fn default_slot_inset() -> f64 {
    15.0
}
fn default_ref_height() -> f64 {
    3.0
}
fn default_ref_margin() -> f64 {
    2.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GenerateRequest {
    pub schema: u32,
    pub operation_id: String,
    pub document_id: String,
    pub document_revision: u64,
    pub generation: u64,
    pub definition: BoxDefinition,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoxDefinition {
    pub width: f64,
    pub depth: f64,
    /// Internal height of the walls; of the back wall when the rim slopes.
    pub height: f64,
    /// Internal height of the front wall when the rim slopes from back to
    /// front. Absent for a level rim, and then never serialized, so existing
    /// definitions keep their bytes and their fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front_height: Option<f64>,
    /// How far the floor climbs from the front wall's inner face to the back
    /// wall's, in millimetres. The walls stay upright and every internal
    /// height is then measured straight up from the floor beneath it. Absent
    /// for a level floor, and then never serialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_rise: Option<f64>,
    pub thickness: f64,
    #[serde(default = "default_true")]
    pub compartments: bool,
    #[serde(default = "default_one")]
    pub columns: u32,
    #[serde(default = "default_one")]
    pub rows: u32,
    pub divider_height: f64,
    #[serde(default)]
    pub removed: Vec<RemovedWall>,
    #[serde(default)]
    pub wall_layout: Option<WallLayout>,
    #[serde(default)]
    pub wall_links: Option<WallLinks>,
    #[serde(default)]
    pub finger_width: Option<f64>,
    #[serde(default)]
    pub finger_space: Option<f64>,
    #[serde(default)]
    pub joint_clearance: f64,
    #[serde(default)]
    pub lid_style: LidStyle,
    #[serde(default)]
    pub lid_handle: LidHandle,
    #[serde(default = "default_lid_clearance")]
    pub lid_clearance: f64,
    #[serde(default = "default_lid_play")]
    pub lid_play: f64,
    #[serde(default = "default_lid_height")]
    pub lid_height: f64,
    #[serde(default = "default_brim_height")]
    pub brim_height: f64,
    #[serde(default = "default_handle_height")]
    pub handle_height: f64,
    #[serde(default)]
    pub fitted_handles: bool,
    #[serde(default)]
    pub handle_width: f64,
    #[serde(default)]
    pub handle_axis: HandleAxis,
    #[serde(default)]
    pub handle_clearance: f64,
    #[serde(default)]
    pub fang_size: f64,
    #[serde(default)]
    pub inset_openings: Vec<InsetOpening>,
    #[serde(default = "default_hole_diameter")]
    pub inset_hole_diameter: f64,
    #[serde(default = "default_slot_length")]
    pub inset_slot_length: f64,
    #[serde(default = "default_slot_width")]
    pub inset_slot_width: f64,
    #[serde(default = "default_slot_inset")]
    pub inset_slot_inset: f64,
    /// Where the slots of an inset lid are cut. The default is never
    /// serialized, so existing definitions keep their bytes and fingerprint.
    #[serde(default, skip_serializing_if = "SlotPlacement::is_inside")]
    pub inset_slot_placement: SlotPlacement,
    #[serde(default)]
    pub assembly_references: bool,
    #[serde(default = "default_ref_height")]
    pub reference_height: f64,
    #[serde(default = "default_ref_margin")]
    pub reference_margin: f64,
    #[serde(default)]
    pub split: Option<SplitPolicy>,
}
impl BoxDefinition {
    /// Height of the front wall; `height` when the rim is level.
    pub fn front_wall_height(&self) -> f64 {
        self.front_height.unwrap_or(self.height)
    }

    /// Whether the front and the back wall differ in height.
    pub fn sloped(&self) -> bool {
        (self.front_wall_height() - self.height).abs() > 1e-9
    }

    /// The taller of the two walls: where the rim is highest.
    pub fn rim_height(&self) -> f64 {
        self.height.max(self.front_wall_height())
    }

    /// The shorter of the two walls: what flat content must stay below.
    pub fn lowest_wall_height(&self) -> f64 {
        self.height.min(self.front_wall_height())
    }

    /// Wall height at a depth measured from the front wall's inner face.
    pub fn wall_height_at(&self, depth_from_front: f64) -> f64 {
        let ratio = (depth_from_front / self.depth).clamp(0.0, 1.0);
        let front = self.front_wall_height();
        front + (self.height - front) * ratio
    }

    /// Whether the floor climbs towards the back.
    pub fn tilted(&self) -> bool {
        self.floor_rise.is_some_and(|rise| rise > 1e-9)
    }

    /// Tangent, sine and cosine of the floor's angle; `(0, 0, 1)` when level.
    pub fn floor_slope(&self) -> (f64, f64, f64) {
        if !self.tilted() {
            return (0.0, 0.0, 1.0);
        }
        let rise = self.floor_rise.unwrap_or(0.0);
        let length = rise.hypot(self.depth);
        (rise / self.depth, rise / length, self.depth / length)
    }

    /// How far the floor's upper face lies above where a level floor has it,
    /// at a depth measured from the front wall's inner face. A tilted floor
    /// passes through the front wall above one thickness of material, so it
    /// starts higher than a level one. Zero for a level floor.
    pub fn floor_lift_at(&self, depth_from_front: f64) -> f64 {
        if !self.tilted() {
            return 0.0;
        }
        let (tan, _, cos) = self.floor_slope();
        self.thickness * (tan + 1.0 / cos) + depth_from_front * tan
    }

    /// How far the walls reach below a level floor's upper face. Walls stand
    /// on a level floor; around a tilted one they go down to the table.
    pub fn wall_foot(&self) -> f64 {
        if self.tilted() {
            self.thickness
        } else {
            0.0
        }
    }

    /// Height of the tallest wall above a level floor's upper face.
    pub fn body_top(&self) -> f64 {
        (self.front_wall_height() + self.floor_lift_at(0.0))
            .max(self.height + self.floor_lift_at(self.depth))
    }
}

fn default_one() -> u32 {
    1
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LidStyle {
    #[default]
    None,
    Flat,
    OverTheTop,
    OnTop,
    FlatBrim,
    FlatFang,
    Inset,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LidHandle {
    #[default]
    None,
    LongRounded,
    LongTrapezoid,
    LongDoubleRounded,
    Knob,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandleAxis {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlotPlacement {
    /// Closed slots inside the panel.
    #[default]
    Inside,
    /// Notches open on the middle of the panel edges; the slot width is their
    /// depth.
    Edge,
}

impl SlotPlacement {
    fn is_inside(&self) -> bool {
        *self == Self::Inside
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum InsetOpening {
    Center,
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemovedWall {
    pub axis: Axis,
    pub x: usize,
    pub y: usize,
}

#[derive(Clone, Copy, Debug, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WallLayout {
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    pub vertical: Vec<Vec<bool>>,
    pub horizontal: Vec<Vec<bool>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WallLinks {
    pub groups: Vec<Vec<WallReference>>,
    #[serde(default)]
    pub free: Vec<WallReference>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WallReference {
    pub axis: Axis,
    pub position: f64,
    pub low: f64,
    pub high: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SplitPolicy {
    pub usable_width: f64,
    pub usable_height: f64,
    #[serde(default)]
    pub rotate: bool,
    pub method: SeamMethod,
    pub pitch: f64,
    pub depth: f64,
    #[serde(default)]
    pub backing_width: Option<f64>,
    /// Panel-local seam plans keyed by the unsplit panel id.
    ///
    /// The empty default preserves schema-1 presets produced before manual seam
    /// editing was available. A stored signature prevents a plan from being
    /// applied to regenerated source geometry with the same display id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub panel_overrides: BTreeMap<String, PanelSplitOverride>,
    /// Optional joint-method overrides keyed by the unsplit panel id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub panel_methods: BTreeMap<String, PanelMethodOverride>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    X,
    Y,
    Xy,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SecondarySeamGroup {
    /// Zero-based primary band receiving these secondary seams.
    pub band_index: usize,
    pub positions: Vec<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PanelSplitOverride {
    pub source_signature: String,
    pub axis: SplitAxis,
    #[serde(default)]
    pub primary_positions: Vec<f64>,
    #[serde(default)]
    pub secondary_groups: Vec<SecondarySeamGroup>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PanelMethodOverride {
    pub source_signature: String,
    pub method: SeamMethod,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SeamMethod {
    Finger,
    Dovetail,
    Backing,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Contour {
    Polygon {
        points: Vec<Point>,
        closed: bool,
    },
    Circle {
        center: Point,
        radius: f64,
    },
    Capsule {
        start: Point,
        end: Point,
        radius: f64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PanelRole {
    Floor,
    FrontWall,
    BackWall,
    LeftWall,
    RightWall,
    VerticalDivider,
    HorizontalDivider,
    LidTop,
    LidBottom,
    LidSide,
    LidBrim,
    LidFang,
    LidSupport,
    Handle,
    BackingStrip,
    JointCoupon,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Bounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Panel {
    pub id: String,
    pub source_id: String,
    pub role: PanelRole,
    pub outer: Contour,
    #[serde(default)]
    pub holes: Vec<Contour>,
    #[serde(default)]
    pub marks: Vec<SemanticMark>,
    pub bounds: Bounds,
    pub assembly: AssemblyTransform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assembly_frame: Option<AssemblyFrameV1>,
    #[serde(default)]
    pub mating_edges: Vec<String>,
    #[serde(default)]
    pub split: Option<SplitProvenance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum SemanticMark {
    AssemblyReference {
        id: String,
        text: String,
        height: f64,
        origin: Point,
    },
    DividerSlot {
        id: String,
        axis: Axis,
        bounds: Bounds,
    },
    HandleSlot {
        id: String,
        bounds: Bounds,
    },
    Seam {
        id: String,
        method: SeamMethod,
        path: Vec<Point>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AssemblyTransform {
    pub translate: [f64; 3],
    pub rotate_deg: [f64; 3],
}

/// Explicit cut-local to assembled-world frame for generated review geometry.
///
/// This is additive to the retained legacy Euler transform. Saved definitions
/// do not contain it, and older generated proposals deserialize with `None`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AssemblyFrameV1 {
    pub version: u32,
    pub origin: [f64; 3],
    pub u: [f64; 3],
    pub v: [f64; 3],
    pub n: [f64; 3],
}

impl AssemblyFrameV1 {
    pub const VERSION: u32 = 1;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SplitProvenance {
    pub parent_id: String,
    pub piece_index: usize,
    pub piece_count: usize,
    pub seams: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JointRun {
    pub id: String,
    pub nominal_length: f64,
    pub count: u32,
    pub finger: f64,
    pub space: f64,
    pub end_remainder: f64,
    pub clearance: f64,
    pub penetration: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Tolerances {
    pub input: f64,
    pub coincidence: f64,
    pub display_flattening: f64,
    pub interference: f64,
    pub legacy_oracle: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BoxProposal {
    pub schema: u32,
    pub algorithm_revision: String,
    pub operation_id: String,
    pub document_id: String,
    pub document_revision: u64,
    pub generation: u64,
    pub definition_fingerprint: String,
    pub panels: Vec<Panel>,
    pub joints: Vec<JointRun>,
    pub assembly_graph: Vec<AssemblyMate>,
    pub warnings: Vec<Diagnostic>,
    pub tolerances: Tolerances,
    pub statistics: Statistics,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AssemblyMate {
    pub id: String,
    pub first_panel: String,
    pub second_panel: String,
    pub joint_run: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub panel_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Statistics {
    pub panel_count: usize,
    pub cut_contours: usize,
    pub hole_count: usize,
    pub mark_count: usize,
}
