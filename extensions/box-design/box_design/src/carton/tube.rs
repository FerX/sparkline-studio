//! Cartons built as a tube: four walls in a row closed by a glue flap, with
//! the closures of each model hinged on the top and bottom edges.
//!
//! Layout, left to right: glue flap, front, side, back, side. The glue flap
//! lies inside the last side wall, so the front panel next to it is one board
//! thickness narrower than the back panel.

use crate::error::BoxError;

use super::outline::{BlankBuilder, Frame, Profile};
use super::{CartonConstruction, CartonDefinition, CartonModel, CartonPiece, PanelKind};

/// Gap left on each side of a tuck lid so that it enters between the walls.
pub(super) fn lid_side_clearance(thickness: f64) -> f64 {
    thickness / 2.0 + 0.25
}

/// Width of the narrowest lid: the one hinged on the front panel.
pub(super) fn narrowest_lid_width(length_creased: f64, thickness: f64) -> f64 {
    length_creased - thickness - 2.0 * lid_side_clearance(thickness)
}

/// A rectangular flap between two slots, hinged on the whole edge.
fn slotted_flap(width: f64, depth: f64, inset: f64) -> Profile {
    let mut profile = Profile::straight(width);
    if depth <= 0.0 {
        return profile;
    }
    profile.line_to(inset, 0.0);
    profile.line_to(inset, depth);
    profile.line_to(width - inset, depth);
    profile.line_to(width - inset, 0.0);
    profile.fold([inset, 0.0], [width - inset, 0.0]);
    profile.panel(PanelKind::Flap, [inset, 0.0], [width - inset, depth]);
    profile
}

/// A lid hinged one thickness above the edge, ending in a tuck with rounded
/// corners that slides behind the opposite wall.
fn tuck_lid(
    width: f64,
    thickness: f64,
    depth: f64,
    tuck: f64,
    radius: f64,
    locks: bool,
) -> Profile {
    let side = lid_side_clearance(thickness);
    let hinge = thickness;
    let crease = hinge + depth;
    let tip = crease + tuck;
    let mut profile = Profile::straight(width);
    profile.line_to(0.0, hinge);
    profile.line_to(side, hinge);
    let notch = if locks {
        super::locks::notch_depth(thickness)
    } else {
        0.
    };
    if locks {
        profile.line_to(side, crease - notch);
        profile.line_to(side + notch, crease);
        profile.line_to(side, crease + notch);
    }
    profile.line_to(side, tip - radius);
    profile.arc_to(side + radius, tip, [side + radius, tip - radius]);
    profile.line_to(width - side - radius, tip);
    profile.arc_to(
        width - side,
        tip - radius,
        [width - side - radius, tip - radius],
    );
    if locks {
        profile.line_to(width - side, crease + notch);
        profile.line_to(width - side - notch, crease);
        profile.line_to(width - side, crease - notch);
    }
    profile.line_to(width - side, hinge);
    profile.line_to(width, hinge);
    profile.fold([side, hinge], [width - side, hinge]);
    profile.fold([side + notch, crease], [width - side - notch, crease]);
    profile.panel(PanelKind::Lid, [side, hinge], [width - side, crease]);
    profile.panel(PanelKind::Tuck, [side, crease], [width - side, tip]);
    profile
}

/// A dust flap: tapered next to the lid hinge, chamfered where the tuck passes.
fn dust_flap(width: f64, thickness: f64, depth: f64, lid_at_start: bool) -> Profile {
    let lid_inset = thickness;
    let lid_taper = (0.15 * depth).min(0.1 * width);
    let tuck_inset = thickness + (0.05 * width).min(0.5);
    let tuck_chamfer = (0.35 * depth).min(0.25 * width);
    let mut profile = Profile::straight(width);
    profile.line_to(lid_inset, 0.0);
    profile.line_to(lid_inset + lid_taper, depth);
    profile.line_to(width - tuck_inset - tuck_chamfer, depth);
    profile.line_to(width - tuck_inset, depth - tuck_chamfer);
    profile.line_to(width - tuck_inset, 0.0);
    profile.fold([lid_inset, 0.0], [width - tuck_inset, 0.0]);
    profile.panel(
        PanelKind::DustFlap,
        [lid_inset, 0.0],
        [width - tuck_inset, depth],
    );
    if lid_at_start {
        profile
    } else {
        profile.mirrored()
    }
}

/// The glue flap along the left edge of the front panel, chamfered at both ends.
pub(super) fn glue_flap(height: f64, depth: f64, end_inset: f64) -> Profile {
    let chamfer = (0.35 * depth)
        .min(height / 6.0)
        .min((height - 2.0 * end_inset) / 3.0);
    let mut profile = Profile::straight(height);
    profile.line_to(end_inset, 0.0);
    profile.line_to(end_inset + chamfer, depth);
    profile.line_to(height - end_inset - chamfer, depth);
    profile.line_to(height - end_inset, 0.0);
    profile.fold([end_inset, 0.0], [height - end_inset, 0.0]);
    profile.panel(
        PanelKind::GlueFlap,
        [end_inset, 0.0],
        [height - end_inset, depth],
    );
    profile
}

/// A bare edge with a half-round notch cut into the panel at its middle.
fn thumb_notch(width: f64, diameter: f64) -> Profile {
    let (middle, radius) = (width / 2.0, diameter / 2.0);
    let mut profile = Profile::straight(width);
    profile.line_to(middle - radius, 0.0);
    // Two quarter arcs: a half turn has no minor arc.
    profile.arc_to(middle, -radius, [middle, 0.0]);
    profile.arc_to(middle + radius, 0.0, [middle, 0.0]);
    profile
}

/// A header that extends the panel past its edge without a fold, with
/// rounded outer corners. The hanging hole is cut in it afterwards.
fn hang_header(width: f64, height: f64) -> Profile {
    let radius = 5.0_f64.min(height / 4.0).min(width / 4.0);
    let mut profile = Profile::straight(width);
    profile.line_to(0.0, height - radius);
    profile.arc_to(radius, height, [radius, height - radius]);
    profile.line_to(width - radius, height);
    profile.arc_to(width, height - radius, [width - radius, height - radius]);
    profile.panel(PanelKind::Header, [0.0, 0.0], [width, height]);
    profile
}

/// Which wall carries the lid at one end of a tuck carton.
#[derive(Clone, Copy, PartialEq)]
enum LidWall {
    Front,
    Back,
}

/// Profiles of one end of the tube, for the walls front, side, back, side, in
/// a frame whose `u` grows from the front panel towards the last side panel.
fn end_profiles(
    definition: &CartonDefinition,
    construction: &CartonConstruction,
    widths: [f64; 4],
    top: bool,
) -> [Profile; 4] {
    let t = definition.thickness;
    let b = definition.width + t;
    let front_width = widths[0];
    let bare = || widths.map(Profile::straight);
    match definition.model {
        CartonModel::Sleeve
        | CartonModel::GluedTray
        | CartonModel::TrayWithLid
        | CartonModel::CreaseTest
        | CartonModel::LockTray
        | CartonModel::Pillow
        | CartonModel::Mailer0427
        | CartonModel::CrossDividers => bare(),
        CartonModel::HalfSlotted0200 if top => bare(),
        CartonModel::Slotted0201 | CartonModel::HalfSlotted0200 | CartonModel::FullOverlap0203 => {
            let inset = construction.slot_width / 2.0;
            let outer = if definition.model == CartonModel::FullOverlap0203 {
                b - t
            } else {
                b / 2.0
            };
            // Inner flaps on the side walls never reach past the middle.
            let inner = outer.min(front_width / 2.0);
            [
                slotted_flap(widths[0], outer, inset),
                slotted_flap(widths[1], inner, inset),
                slotted_flap(widths[2], outer, inset),
                slotted_flap(widths[3], inner, inset),
            ]
        }
        CartonModel::SnapLock0215 if !top => super::locks::bottom(widths, t),
        CartonModel::StraightTuck | CartonModel::ReverseTuck | CartonModel::SnapLock0215 => {
            // A header on the back wall sends the top lid to the front wall.
            let header = definition.hang_hole.filter(|_| top);
            let lid_wall =
                if header.is_some() || (definition.model == CartonModel::ReverseTuck && !top) {
                    LidWall::Front
                } else {
                    LidWall::Back
                };
            let dust_depth = (0.75 * b).min(front_width / 2.0 - 0.5);
            let lid = |width: f64| {
                tuck_lid(
                    width,
                    t,
                    b - t,
                    construction.tuck,
                    construction.corner_radius,
                    definition.lock_notches,
                )
            };
            // The first side wall has the front on its `u = 0` end; the last
            // one has the back there and meets the front across the glue flap.
            let back = lid_wall == LidWall::Back;
            [
                if back {
                    match definition.thumb_notch.filter(|_| top) {
                        Some(diameter) => thumb_notch(widths[0], diameter),
                        None => Profile::straight(widths[0]),
                    }
                } else {
                    lid(widths[0])
                },
                dust_flap(widths[1], t, dust_depth, !back),
                if back {
                    lid(widths[2])
                } else {
                    match header {
                        Some(diameter) => {
                            hang_header(widths[2], super::hang_header_height(diameter))
                        }
                        None => Profile::straight(widths[2]),
                    }
                },
                dust_flap(widths[3], t, dust_depth, back),
            ]
        }
    }
}

pub(super) fn build(
    definition: &CartonDefinition,
    construction: &CartonConstruction,
) -> Result<CartonPiece, BoxError> {
    let t = definition.thickness;
    let a = definition.length + t;
    let b = definition.width + t;
    // Distance between the fold lines of the two ends.
    let body = match definition.model {
        CartonModel::GluedTray
        | CartonModel::TrayWithLid
        | CartonModel::CreaseTest
        | CartonModel::LockTray
        | CartonModel::Pillow
        | CartonModel::Mailer0427
        | CartonModel::CrossDividers => {
            return Err(BoxError::InvalidGeometry {
                message: "this model is not a tube".into(),
            })
        }
        CartonModel::Sleeve => definition.height,
        CartonModel::StraightTuck
        | CartonModel::ReverseTuck
        | CartonModel::SnapLock0215
        | CartonModel::HalfSlotted0200 => definition.height + t,
        CartonModel::Slotted0201 | CartonModel::FullOverlap0203 => definition.height + 2.0 * t,
    };
    let widths = [a - t, b, a, b];
    let glue = construction.glue_flap;
    let mut x = [glue; 5];
    for index in 0..4 {
        x[index + 1] = x[index] + widths[index];
    }
    let (top_y, bottom_y) = (0.0, body);

    let top = end_profiles(definition, construction, widths, true);
    // The bottom is walked from the last side wall back to the front, so each
    // profile is seen from its other end.
    let bottom = end_profiles(definition, construction, widths, false).map(Profile::mirrored);

    let mut blank = BlankBuilder::default();
    for index in 0..4 {
        blank.edge(
            Frame::new([x[index], top_y], [1.0, 0.0], [0.0, -1.0]),
            &top[index],
        );
    }
    blank.edge(
        Frame::new([x[4], top_y], [0.0, 1.0], [1.0, 0.0]),
        &Profile::straight(body),
    );
    for index in (0..4).rev() {
        blank.edge(
            Frame::new([x[index + 1], bottom_y], [-1.0, 0.0], [0.0, 1.0]),
            &bottom[index],
        );
    }
    let glue_inset = if definition.model.has_tuck() { t } else { 0.0 };
    blank.edge(
        Frame::new([x[0], bottom_y], [0.0, -1.0], [-1.0, 0.0]),
        &glue_flap(body, glue, glue_inset),
    );

    let point = |x: f64, y: f64| crate::types::Point { x, y };
    for crease in &x[1..4] {
        blank.fold(point(*crease, top_y), point(*crease, bottom_y));
    }
    for (index, kind) in [
        PanelKind::Front,
        PanelKind::Side,
        PanelKind::Back,
        PanelKind::Side,
    ]
    .into_iter()
    .enumerate()
    {
        blank.panel(kind, point(x[index], top_y), point(x[index + 1], bottom_y));
    }
    blank
        .finish("blank")
        .ok_or_else(|| BoxError::InvalidGeometry {
            message: "the carton blank is empty".into(),
        })
}
