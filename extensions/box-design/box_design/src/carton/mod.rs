//! Folding cartons: one flat blank with cut and fold lines.
//!
//! Independent of the finger-jointed box generator in this crate. Every
//! dimension is an f64 millimetre; `y` grows downwards, like the host Page.
//! A blank is generated whole or refused: `generate` re-checks its own output
//! (closed simple outline, folds inside the material) before returning it.

mod check;
mod dividers;
mod fold;
mod locks;
mod outline;
mod pillow;
mod tray;
mod tube;

use serde::{Deserialize, Serialize};

use crate::cancel::CancellationToken;
use crate::error::BoxError;
use crate::types::{Bounds, Point};

pub use fold::{fold_model, FoldModel, FoldPanel, FOLD_STAGES};

pub const CARTON_SCHEMA_V1: u32 = 1;
pub const CARTON_ALGORITHM_REVISION: &str = "sparkline-folding-carton-1";

/// Smallest and largest accepted internal dimension.
pub const CARTON_SIDE_RANGE_MM: std::ops::RangeInclusive<f64> = 5.0..=2000.0;
/// Accepted board thickness.
pub const CARTON_THICKNESS_RANGE_MM: std::ops::RangeInclusive<f64> = 0.1..=10.0;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CartonModel {
    /// Tuck lids at both ends, hinged on the same panel.
    StraightTuck,
    /// Tuck lids at both ends, hinged on opposite panels.
    ReverseTuck,
    /// Four walls and a glue flap, open at both ends.
    Sleeve,
    /// FEFCO 0201: flaps top and bottom, outer flaps meet in the middle.
    #[serde(rename = "slotted_0201")]
    Slotted0201,
    /// FEFCO 0200: bottom flaps only.
    #[serde(rename = "half_slotted_0200")]
    HalfSlotted0200,
    /// FEFCO 0203: outer flaps overlap across the whole width.
    #[serde(rename = "full_overlap_0203")]
    FullOverlap0203,
    /// A tray: base, four walls, corner tabs glued inside the end walls.
    GluedTray,
    /// A glued tray and a telescopic lid, as two blanks.
    TrayWithLid,
    /// A strip with folds across it, for testing crease settings.
    CreaseTest,
    /// Two slotted strips that cross to divide a box into cells.
    CrossDividers,
    LockTray,
    #[serde(rename = "mailer_0427")]
    Mailer0427,
    #[serde(rename = "snap_lock_0215")]
    SnapLock0215,
    Pillow,
}

impl CartonModel {
    pub const ALL: [Self; 14] = [
        Self::StraightTuck,
        Self::ReverseTuck,
        Self::Sleeve,
        Self::Slotted0201,
        Self::HalfSlotted0200,
        Self::FullOverlap0203,
        Self::GluedTray,
        Self::TrayWithLid,
        Self::CreaseTest,
        Self::CrossDividers,
        Self::LockTray,
        Self::Mailer0427,
        Self::SnapLock0215,
        Self::Pillow,
    ];

    /// Original four-wall tubes with a rigid folding preview.
    pub const TUBES: [Self; 6] = [
        Self::StraightTuck,
        Self::ReverseTuck,
        Self::Sleeve,
        Self::Slotted0201,
        Self::HalfSlotted0200,
        Self::FullOverlap0203,
    ];

    pub fn is_tube(self) -> bool {
        Self::TUBES.contains(&self) || self == Self::SnapLock0215
    }

    pub fn has_lock_slots(self) -> bool {
        matches!(self, Self::LockTray | Self::Mailer0427)
    }

    pub fn is_prototype(self) -> bool {
        self.has_lock_slots() || matches!(self, Self::SnapLock0215 | Self::Pillow)
    }

    pub fn is_tray(self) -> bool {
        matches!(self, Self::GluedTray | Self::TrayWithLid)
    }

    /// Whether the model has a glued flap or tab whose depth can be chosen.
    pub fn has_glue(self) -> bool {
        !self.has_lock_slots() && !matches!(self, Self::CreaseTest | Self::CrossDividers)
    }

    /// Whether the front wall can carry a window.
    pub fn has_window(self) -> bool {
        self.is_tube()
    }

    pub fn has_tuck(self) -> bool {
        matches!(
            self,
            Self::StraightTuck | Self::ReverseTuck | Self::SnapLock0215
        )
    }

    pub fn has_slots(self) -> bool {
        matches!(
            self,
            Self::Slotted0201 | Self::HalfSlotted0200 | Self::FullOverlap0203
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Board {
    Paperboard,
    Corrugated,
}

/// Internal dimensions of the erected carton and the optional overrides of
/// the recommended construction values.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CartonDefinition {
    pub model: CartonModel,
    pub board: Board,
    /// Internal width of the front and back panels.
    pub length: f64,
    /// Internal width of the side panels.
    pub width: f64,
    /// Internal height between the closures.
    pub height: f64,
    pub thickness: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glue_flap: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuck: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corner_radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_width: Option<f64>,
    /// Whether length, width and height are the outside of the erected
    /// carton instead of its inside.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    /// Recesses at the ends of each tuck hinge.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_notches: bool,
    /// Diameter of the half-round notch in the top edge of the front wall of
    /// a tuck carton, for pulling the lid open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_notch: Option<f64>,
    /// Width and height of a window cut in the middle of the front wall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<[f64; 2]>,
    /// Diameter of a round hanging hole in a header panel that extends the
    /// back wall of a tuck carton upwards. The top lid then hinges on the
    /// front wall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hang_hole: Option<f64>,
    /// Cells along the length and along the width, for cross dividers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<[u8; 2]>,
}

/// Cells of cross dividers when none are chosen.
pub const DEFAULT_DIVIDER_CELLS: [u8; 2] = [3, 2];
/// Accepted number of cells in each direction.
pub const DIVIDER_CELLS_RANGE: std::ops::RangeInclusive<u8> = 2..=12;
/// Material left around a window and beside a thumb notch.
pub const OPENING_MARGIN_MM: f64 = 5.0;
/// Accepted diameter of a hanging hole.
pub const HANG_HOLE_RANGE_MM: std::ops::RangeInclusive<f64> = 4.0..=20.0;
/// Board left above and below a hanging hole in its header.
pub const HANG_HOLE_MARGIN_MM: f64 = 10.0;

/// Height of the header that carries a hanging hole of `diameter`.
pub fn hang_header_height(diameter: f64) -> f64 {
    diameter + 2.0 * HANG_HOLE_MARGIN_MM
}

/// The construction values actually used: the override, else the recommendation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct CartonConstruction {
    pub glue_flap: f64,
    pub tuck: f64,
    pub corner_radius: f64,
    pub slot_width: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PathSegment {
    Line {
        to: Point,
    },
    /// The minor circular arc from the current point to `to` around `center`.
    Arc {
        to: Point,
        center: Point,
    },
}

impl PathSegment {
    pub fn to(&self) -> Point {
        match *self {
            Self::Line { to } | Self::Arc { to, .. } => to,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CartonPath {
    pub start: Point,
    pub segments: Vec<PathSegment>,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct FoldLine {
    pub start: Point,
    pub end: Point,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    Front,
    Back,
    Side,
    GlueFlap,
    Lid,
    Tuck,
    DustFlap,
    Flap,
    /// The bottom of a tray, or the first panel of a crease test.
    Base,
    /// A tab at the end of a tray wall, glued inside the next wall.
    CornerTab,
    /// Wing captured in a rolled side or fastened through a slot.
    LockTab,
    InnerSide,
    /// Assembly order of a snap-lock bottom.
    LockSocket,
    LockWing,
    LockTongue,
    /// The extension of the back wall that carries a hanging hole. It has
    /// no fold: it stays in the plane of the back wall.
    Header,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CartonPanel {
    pub kind: PanelKind,
    pub bounds: Bounds,
}

/// One flat blank. Its bounds start at the origin.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CartonPiece {
    pub id: String,
    /// The material boundary: closed and simple.
    pub outline: CartonPath,
    /// Cuts inside the material, in addition to the outline.
    pub cuts: Vec<CartonPath>,
    pub folds: Vec<FoldLine>,
    /// Open circular score paths. These never close along their chord.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curved_folds: Vec<CartonPath>,
    pub panels: Vec<CartonPanel>,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CartonProposal {
    pub schema: u32,
    pub algorithm_revision: String,
    pub definition: CartonDefinition,
    pub construction: CartonConstruction,
    pub pieces: Vec<CartonPiece>,
}

fn input(field: &str, message: impl Into<String>) -> BoxError {
    BoxError::InvalidInput {
        field: field.into(),
        message: message.into(),
    }
}

fn in_range(
    field: &str,
    value: f64,
    range: &std::ops::RangeInclusive<f64>,
) -> Result<(), BoxError> {
    if value.is_finite() && range.contains(&value) {
        Ok(())
    } else {
        Err(input(
            field,
            format!("must be between {} and {} mm", range.start(), range.end()),
        ))
    }
}

/// Distance between the fold lines of the length panels and of the width
/// panels: the internal size plus one board thickness.
fn creased_sides(definition: &CartonDefinition) -> (f64, f64) {
    (
        definition.length + definition.thickness,
        definition.width + definition.thickness,
    )
}

/// Recommended construction values for the dimensions, ignoring overrides.
/// Meaningful for any definition that passes the dimension checks.
pub fn recommended_construction(definition: &CartonDefinition) -> CartonConstruction {
    let definition = &internal_definition(definition);
    if !definition.model.is_tube() {
        let glue_flap = if definition.model == CartonModel::Pillow {
            (definition.length * 0.18)
                .clamp(4.0, 16.0)
                .max(3.0 * definition.thickness)
        } else if definition.model.is_tray() {
            let wanted = match definition.board {
                Board::Paperboard => 15.0_f64,
                Board::Corrugated => 30.0,
            };
            wanted.min(tray_size(definition, 0.0).tab_limit().max(0.0))
        } else {
            0.0
        };
        return CartonConstruction {
            glue_flap,
            tuck: 0.0,
            corner_radius: 0.0,
            slot_width: if definition.model.has_lock_slots() {
                definition.thickness + 0.2
            } else {
                0.0
            },
        };
    }
    let t = definition.thickness;
    let (a, b) = creased_sides(definition);
    let glue_limit = (b - 2.0 * t - 1.0).max(0.0);
    let glue_flap = match definition.board {
        Board::Paperboard => 15.0_f64.min(glue_limit),
        Board::Corrugated => 30.0_f64.min(glue_limit),
    };
    let tuck_limit = (definition.height - t - 1.0).max(0.0);
    let tuck = (0.6 * b).clamp(6.0, 18.0).min(tuck_limit);
    let lid_width = tube::narrowest_lid_width(a, t);
    let corner_radius = (0.5 * tuck).min(5.0).min((lid_width / 4.0).max(0.0));
    let slot_width = match definition.board {
        Board::Paperboard => t.max(1.0),
        Board::Corrugated => t.max(2.0),
    };
    CartonConstruction {
        glue_flap,
        tuck,
        corner_radius,
        slot_width,
    }
}

/// The override of each construction value, else its recommendation.
pub fn resolve_construction(definition: &CartonDefinition) -> CartonConstruction {
    let recommended = recommended_construction(definition);
    if !definition.model.has_glue() && !definition.model.has_lock_slots() {
        return recommended;
    }
    CartonConstruction {
        glue_flap: definition.glue_flap.unwrap_or(recommended.glue_flap),
        tuck: definition.tuck.unwrap_or(recommended.tuck),
        corner_radius: definition
            .corner_radius
            .unwrap_or(recommended.corner_radius),
        slot_width: definition.slot_width.unwrap_or(recommended.slot_width),
    }
}

/// Board thicknesses taken off each external dimension to obtain the internal
/// one: length, width, height. The tray with lid is measured over its lid.
fn external_allowance(definition: &CartonDefinition) -> [f64; 3] {
    let t = definition.thickness;
    match definition.model {
        CartonModel::Sleeve => [2.0 * t, 2.0 * t, 0.0],
        CartonModel::StraightTuck | CartonModel::ReverseTuck | CartonModel::SnapLock0215 => {
            [2.0 * t, 2.0 * t, 2.0 * t]
        }
        CartonModel::HalfSlotted0200 => [2.0 * t, 2.0 * t, 2.0 * t],
        CartonModel::Slotted0201 | CartonModel::FullOverlap0203 => [2.0 * t, 2.0 * t, 4.0 * t],
        CartonModel::GluedTray => [4.0 * t, 2.0 * t, t],
        CartonModel::TrayWithLid => {
            let clearance = tray::lid_clearance(t);
            [8.0 * t + clearance, 4.0 * t + clearance, 2.0 * t]
        }
        CartonModel::CreaseTest
        | CartonModel::CrossDividers
        | CartonModel::LockTray
        | CartonModel::Mailer0427
        | CartonModel::Pillow => [0.0; 3],
    }
}

/// The same definition with internal dimensions: unchanged unless it is
/// expressed as external measures.
pub fn internal_definition(definition: &CartonDefinition) -> CartonDefinition {
    let mut internal = definition.clone();
    if definition.external {
        let [length, width, height] = external_allowance(definition);
        internal.length -= length;
        internal.width -= width;
        internal.height -= height;
        internal.external = false;
    }
    internal
}

/// External length, width and height of the erected carton, from its
/// internal definition.
pub fn external_size(definition: &CartonDefinition) -> [f64; 3] {
    let internal = internal_definition(definition);
    let [length, width, height] = external_allowance(&internal);
    [
        internal.length + length,
        internal.width + width,
        internal.height + height,
    ]
}

fn tray_size(definition: &CartonDefinition, tab: f64) -> tray::TraySize {
    tray::TraySize {
        length: definition.length,
        width: definition.width,
        height: definition.height,
        thickness: definition.thickness,
        tab,
    }
}

fn validate_base_carton(definition: &CartonDefinition) -> Result<CartonConstruction, BoxError> {
    let construction = resolve_construction(definition);
    if definition.model.has_lock_slots() || definition.model == CartonModel::Pillow {
        let model = definition.model;
        if definition.tuck.is_some()
            || definition.corner_radius.is_some()
            || definition.hang_hole.is_some()
            || definition.window.is_some()
            || definition.thumb_notch.is_some()
            || definition.cells.is_some()
            || (model.has_lock_slots() && definition.glue_flap.is_some())
            || (model == CartonModel::Pillow && definition.slot_width.is_some())
        {
            return Err(input("model", "the prototype has incompatible options"));
        }
        if model == CartonModel::Pillow {
            pillow::validate(definition, construction.glue_flap)?;
        } else {
            locks::validate(definition, construction.slot_width)?;
        }
        return Ok(construction);
    }
    if definition.model == CartonModel::CreaseTest {
        return Ok(construction);
    }
    if definition.model == CartonModel::CrossDividers {
        dividers::validate(definition)?;
        return Ok(construction);
    }
    let t = definition.thickness;
    let size = tray_size(definition, construction.glue_flap);
    let (tab_min, tab_max) = ((3.0 * t).max(3.0), size.tab_limit());
    if !construction.glue_flap.is_finite()
        || construction.glue_flap < tab_min
        || construction.glue_flap > tab_max
    {
        return Err(input(
            "glue_flap",
            format!("must be between {tab_min:.2} and {tab_max:.2} mm for these walls"),
        ));
    }
    Ok(construction)
}

/// Reject a definition that cannot be built, naming the field to change.
pub fn validate_carton(definition: &CartonDefinition) -> Result<CartonConstruction, BoxError> {
    if definition.lock_notches && !definition.model.has_tuck() {
        return Err(input("lock_notches", "only tuck lids have locking notches"));
    }
    if definition.external
        && (definition.model.has_lock_slots() || definition.model == CartonModel::Pillow)
    {
        return Err(input("external", "the prototype uses blank dimensions"));
    }
    let definition = &internal_definition(definition);
    in_range("length", definition.length, &CARTON_SIDE_RANGE_MM)?;
    in_range("width", definition.width, &CARTON_SIDE_RANGE_MM)?;
    in_range("height", definition.height, &CARTON_SIDE_RANGE_MM)?;
    in_range(
        "thickness",
        definition.thickness,
        &CARTON_THICKNESS_RANGE_MM,
    )?;
    let t = definition.thickness;
    if definition.length.min(definition.width) < 6.0 * t {
        return Err(input(
            "thickness",
            "length and width must be at least six times the thickness",
        ));
    }
    if definition.height < 3.0 * t {
        return Err(input(
            "thickness",
            "height must be at least three times the thickness",
        ));
    }
    if !definition.model.is_tube() {
        return validate_base_carton(definition);
    }
    let construction = resolve_construction(definition);
    let (a, b) = creased_sides(definition);
    for (field, value) in [
        ("glue_flap", construction.glue_flap),
        ("tuck", construction.tuck),
        ("corner_radius", construction.corner_radius),
        ("slot_width", construction.slot_width),
    ] {
        if !value.is_finite() || value < 0.0 {
            return Err(input(field, "must be a non-negative finite length"));
        }
    }
    let glue_min = (3.0 * t).max(3.0);
    let glue_max = b - 2.0 * t;
    if construction.glue_flap < glue_min || construction.glue_flap > glue_max {
        return Err(input(
            "glue_flap",
            format!("must be between {glue_min:.2} and {glue_max:.2} mm for this width"),
        ));
    }
    if definition.model.has_tuck() {
        let tuck_min = (3.0 * t).max(3.0);
        let tuck_max = definition.height - t;
        if construction.tuck < tuck_min || construction.tuck > tuck_max {
            return Err(input(
                "tuck",
                format!("must be between {tuck_min:.2} and {tuck_max:.2} mm for this height"),
            ));
        }
        let lid_width = tube::narrowest_lid_width(a, t);
        let radius_max = construction.tuck.min((lid_width - 1.0) / 2.0);
        if lid_width < 3.0 || construction.corner_radius > radius_max {
            return Err(input(
                "corner_radius",
                format!("must be at most {:.2} mm for this lid", radius_max.max(0.0)),
            ));
        }
    }
    if definition.lock_notches {
        let depth = locks::notch_depth(t);
        if construction.tuck - construction.corner_radius < depth
            || tube::narrowest_lid_width(a, t) <= 4.0 * depth
        {
            return Err(input("lock_notches", "leave more room at the tuck hinge"));
        }
    }
    if definition.model == CartonModel::SnapLock0215 {
        locks::validate_bottom(definition)?;
    }
    if definition.model.has_slots() {
        let slot_max = (a - t).min(b) / 4.0;
        if construction.slot_width < 0.2 || construction.slot_width > slot_max {
            return Err(input(
                "slot_width",
                format!("must be between 0.20 and {slot_max:.2} mm for these panels"),
            ));
        }
    }
    validate_openings(definition)?;
    Ok(construction)
}

/// Width of the front wall between its folds.
fn front_wall_width(definition: &CartonDefinition) -> f64 {
    definition.length
}

fn validate_openings(definition: &CartonDefinition) -> Result<(), BoxError> {
    let front = front_wall_width(definition);
    if let Some(diameter) = definition.thumb_notch {
        if !definition.model.has_tuck() {
            return Err(input("thumb_notch", "only tuck cartons have a thumb notch"));
        }
        let largest = (front - 2.0 * OPENING_MARGIN_MM).min(2.0 * definition.height / 3.0);
        if !diameter.is_finite() || diameter < 8.0 || diameter > largest {
            return Err(input(
                "thumb_notch",
                format!("must be between 8.00 and {largest:.2} mm for this wall"),
            ));
        }
    }
    if let Some(diameter) = definition.hang_hole {
        if !definition.model.has_tuck() {
            return Err(input("hang_hole", "only tuck cartons have a hanging hole"));
        }
        if definition.thumb_notch.is_some() {
            return Err(input(
                "hang_hole",
                "cannot be combined with a thumb notch: the header takes its edge",
            ));
        }
        // The header is as wide as the back wall between its folds.
        let back = definition.length + definition.thickness;
        let largest = HANG_HOLE_RANGE_MM.end().min(back - 2.0 * OPENING_MARGIN_MM);
        if !diameter.is_finite() || diameter < *HANG_HOLE_RANGE_MM.start() || diameter > largest {
            return Err(input(
                "hang_hole",
                format!(
                    "must be between {:.2} and {largest:.2} mm for this wall",
                    HANG_HOLE_RANGE_MM.start()
                ),
            ));
        }
    }
    if let Some([width, height]) = definition.window {
        let notch = definition
            .thumb_notch
            .map_or(0.0, |diameter| diameter / 2.0);
        let (widest, tallest) = (
            front - 2.0 * OPENING_MARGIN_MM,
            definition.height - 2.0 * OPENING_MARGIN_MM - notch,
        );
        let usable = |value: f64, most: f64| value.is_finite() && value >= 5.0 && value <= most;
        if !usable(width, widest) || !usable(height, tallest) {
            return Err(input(
                "window",
                format!("must be between 5.00 mm and {widest:.2} by {tallest:.2} mm for this wall"),
            ));
        }
    }
    Ok(())
}

/// Cut a window with rounded corners in the middle of the front wall, below
/// the thumb notch when there is one.
fn add_window(piece: &mut CartonPiece, definition: &CartonDefinition) -> Result<(), BoxError> {
    let Some([width, height]) = definition.window else {
        return Ok(());
    };
    let front = piece
        .panels
        .iter()
        .find(|panel| panel.kind == PanelKind::Front)
        .ok_or_else(|| BoxError::InvalidGeometry {
            message: "the blank has no front wall for the window".into(),
        })?
        .bounds
        .clone();
    let notch = definition
        .thumb_notch
        .map_or(0.0, |diameter| diameter / 2.0);
    let center = Point {
        x: (front.min_x + front.max_x) / 2.0,
        y: (front.min_y + notch + front.max_y) / 2.0,
    };
    let (x0, x1) = (center.x - width / 2.0, center.x + width / 2.0);
    let (y0, y1) = (center.y - height / 2.0, center.y + height / 2.0);
    if x0 < front.min_x + OPENING_MARGIN_MM - 1e-9
        || x1 > front.max_x - OPENING_MARGIN_MM + 1e-9
        || y0 < front.min_y + notch + OPENING_MARGIN_MM - 1e-9
        || y1 > front.max_y - OPENING_MARGIN_MM + 1e-9
    {
        return Err(input("window", "does not fit the front wall"));
    }
    let radius = 3.0_f64.min(width / 4.0).min(height / 4.0);
    let point = |x: f64, y: f64| Point { x, y };
    let line = |x: f64, y: f64| PathSegment::Line { to: point(x, y) };
    let arc = |x: f64, y: f64, cx: f64, cy: f64| PathSegment::Arc {
        to: point(x, y),
        center: point(cx, cy),
    };
    piece.cuts.push(CartonPath {
        start: point(x0 + radius, y0),
        segments: vec![
            line(x1 - radius, y0),
            arc(x1, y0 + radius, x1 - radius, y0 + radius),
            line(x1, y1 - radius),
            arc(x1 - radius, y1, x1 - radius, y1 - radius),
            line(x0 + radius, y1),
            arc(x0, y1 - radius, x0 + radius, y1 - radius),
            line(x0, y0 + radius),
            arc(x0 + radius, y0, x0 + radius, y0 + radius),
        ],
        closed: true,
    });
    Ok(())
}

/// Cut the round hanging hole in the middle of the header panel.
fn add_hang_hole(piece: &mut CartonPiece, definition: &CartonDefinition) -> Result<(), BoxError> {
    let Some(diameter) = definition.hang_hole else {
        return Ok(());
    };
    let header = piece
        .panels
        .iter()
        .find(|panel| panel.kind == PanelKind::Header)
        .ok_or_else(|| BoxError::InvalidGeometry {
            message: "the blank has no header for the hanging hole".into(),
        })?
        .bounds
        .clone();
    let (cx, cy) = (
        (header.min_x + header.max_x) / 2.0,
        (header.min_y + header.max_y) / 2.0,
    );
    let radius = diameter / 2.0;
    let point = |x: f64, y: f64| Point { x, y };
    // Four quarter arcs: a longer turn has no minor arc.
    let arc = |x: f64, y: f64| PathSegment::Arc {
        to: point(x, y),
        center: point(cx, cy),
    };
    piece.cuts.push(CartonPath {
        start: point(cx + radius, cy),
        segments: vec![
            arc(cx, cy + radius),
            arc(cx - radius, cy),
            arc(cx, cy - radius),
            arc(cx + radius, cy),
        ],
        closed: true,
    });
    Ok(())
}

/// Build the blank of a folding carton, or refuse the whole request.
pub fn generate_carton(
    definition: &CartonDefinition,
    cancel: &CancellationToken,
) -> Result<CartonProposal, BoxError> {
    if cancel.is_cancelled() {
        return Err(BoxError::Cancelled);
    }
    let construction = validate_carton(definition)?;
    let internal = internal_definition(definition);
    let pieces = match internal.model {
        CartonModel::GluedTray => {
            vec![tray::tray(
                "blank",
                &tray_size(&internal, construction.glue_flap),
            )?]
        }
        CartonModel::TrayWithLid => {
            let base = tray_size(&internal, construction.glue_flap);
            let lid = tray::lid_for(&base);
            vec![tray::tray("base", &base)?, tray::tray("lid", &lid)?]
        }
        CartonModel::LockTray | CartonModel::Mailer0427 => {
            vec![locks::tray(&internal, construction.slot_width)?]
        }
        CartonModel::Pillow => vec![pillow::build(&internal, construction.glue_flap)?],
        CartonModel::CreaseTest => vec![tray::crease_test(&internal)?],
        CartonModel::CrossDividers => dividers::build(&internal)?,
        _ => {
            let mut piece = tube::build(&internal, &construction)?;
            add_window(&mut piece, &internal)?;
            add_hang_hole(&mut piece, &internal)?;
            vec![piece]
        }
    };
    for piece in &pieces {
        if cancel.is_cancelled() {
            return Err(BoxError::Cancelled);
        }
        check::verify_piece(piece, cancel)?;
    }
    if cancel.is_cancelled() {
        return Err(BoxError::Cancelled);
    }
    Ok(CartonProposal {
        schema: CARTON_SCHEMA_V1,
        algorithm_revision: CARTON_ALGORITHM_REVISION.into(),
        definition: definition.clone(),
        construction,
        pieces,
    })
}

/// Straight-line approximation of a path for display and checks: every arc is
/// split so that its chord error stays under `tolerance_mm`.
pub fn flatten_path(path: &CartonPath, tolerance_mm: f64) -> Vec<Point> {
    check::flatten(path, tolerance_mm)
}

/// Radius, start angle and signed sweep of the minor arc from `from` to `to`
/// around `center`, for hosts that draw the arc themselves.
pub fn arc_parameters(from: Point, to: Point, center: Point) -> (f64, f64, f64) {
    check::arc_sweep(from, to, center)
}

/// Total length of the fold lines of a piece.
pub fn fold_length(piece: &CartonPiece) -> f64 {
    piece
        .folds
        .iter()
        .map(|fold| (fold.end.x - fold.start.x).hypot(fold.end.y - fold.start.y))
        .chain(piece.curved_folds.iter().map(|path| {
            let mut current = path.start;
            path.segments
                .iter()
                .map(|segment| {
                    let length = match *segment {
                        PathSegment::Arc { to, center } => {
                            let (radius, _, sweep) = arc_parameters(current, to, center);
                            radius * sweep.abs()
                        }
                        PathSegment::Line { to } => (to.x - current.x).hypot(to.y - current.y),
                    };
                    current = segment.to();
                    length
                })
                .sum::<f64>()
        }))
        .sum()
}
