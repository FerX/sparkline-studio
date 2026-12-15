//! How a generated blank folds: its panels as a tree joined by fold lines, and
//! the pose of every panel at a given point of the erection.
//!
//! The model is a thin sheet. Every fold of the supported cartons turns its
//! panel a quarter turn towards the inside, so a pose is a chain of rigid
//! rotations about the fold lines from the back panel outwards.

use crate::error::BoxError;
use crate::types::{Bounds, Point};

use super::{check, CartonProposal, FoldLine, PanelKind};

/// Chord error of the curved panel edges, in millimetres.
const FOLD_FLATTEN_MM: f64 = 0.05;
const TOUCH_MM: f64 = 1e-6;
/// Folding steps shown one after the other.
pub const FOLD_STAGES: u8 = 4;

/// One rigid panel of the blank and the fold that joins it to its parent.
#[derive(Clone, Debug, PartialEq)]
pub struct FoldPanel {
    pub kind: PanelKind,
    /// The panel on the flat blank: a convex polygon.
    pub outline: Vec<Point>,
    /// Index of the panel this one is hinged on; none for the back panel.
    pub parent: Option<usize>,
    pub hinge: Option<FoldLine>,
    /// Folding step in which this panel turns, from 0.
    pub stage: u8,
    /// Sign of the turn about the hinge that lifts the panel to the inside.
    turn: f64,
}

/// The panels of one blank, parents before their children.
#[derive(Clone, Debug, PartialEq)]
pub struct FoldModel {
    pub panels: Vec<FoldPanel>,
}

fn invalid(message: impl Into<String>) -> BoxError {
    BoxError::InvalidGeometry {
        message: message.into(),
    }
}

/// Keep the part of a polygon on the inner side of one edge of a rectangle.
fn clip_half_plane(polygon: &[Point], inside: impl Fn(Point) -> f64) -> Vec<Point> {
    let mut clipped = Vec::with_capacity(polygon.len() + 4);
    for index in 0..polygon.len() {
        let (a, b) = (polygon[index], polygon[(index + 1) % polygon.len()]);
        let (da, db) = (inside(a), inside(b));
        if da >= 0.0 {
            clipped.push(a);
        }
        if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
            let along = da / (da - db);
            clipped.push(Point {
                x: a.x + (b.x - a.x) * along,
                y: a.y + (b.y - a.y) * along,
            });
        }
    }
    clipped
}

fn clip_to_rect(polygon: &[Point], rect: &Bounds) -> Vec<Point> {
    let mut clipped = clip_half_plane(polygon, |p| p.x - rect.min_x);
    clipped = clip_half_plane(&clipped, |p| rect.max_x - p.x);
    clipped = clip_half_plane(&clipped, |p| p.y - rect.min_y);
    clipped = clip_half_plane(&clipped, |p| rect.max_y - p.y);
    let mut clean: Vec<Point> = Vec::with_capacity(clipped.len());
    for point in clipped {
        if clean
            .last()
            .is_none_or(|last| (last.x - point.x).hypot(last.y - point.y) > TOUCH_MM)
        {
            clean.push(point);
        }
    }
    while clean.len() > 1 {
        let (first, last) = (clean[0], clean[clean.len() - 1]);
        if (first.x - last.x).hypot(first.y - last.y) > TOUCH_MM {
            break;
        }
        clean.pop();
    }
    clean
}

/// A fold between two panels, with how far each rectangle is from the line.
struct Joint {
    fold: FoldLine,
    panels: [usize; 2],
}

/// The panel lying on one side of an axis-parallel fold, if any: its rectangle
/// spans part of the fold and ends within `reach` of it.
fn panel_beside(
    rects: &[Bounds],
    fold: &FoldLine,
    positive_side: bool,
    reach: f64,
) -> Option<(usize, f64)> {
    let vertical = (fold.start.x - fold.end.x).abs() <= TOUCH_MM;
    let (line, low, high) = if vertical {
        (
            fold.start.x,
            fold.start.y.min(fold.end.y),
            fold.start.y.max(fold.end.y),
        )
    } else {
        (
            fold.start.y,
            fold.start.x.min(fold.end.x),
            fold.start.x.max(fold.end.x),
        )
    };
    let mut best: Option<(usize, f64)> = None;
    for (index, rect) in rects.iter().enumerate() {
        let (near, far, span_low, span_high) = if vertical {
            (rect.min_x, rect.max_x, rect.min_y, rect.max_y)
        } else {
            (rect.min_y, rect.max_y, rect.min_x, rect.max_x)
        };
        if span_high.min(high) - span_low.max(low) <= 10.0 * TOUCH_MM {
            continue;
        }
        // Distance from the fold to the facing edge of the rectangle.
        let gap = if positive_side {
            near - line
        } else {
            line - far
        };
        if gap < -TOUCH_MM || gap > reach {
            continue;
        }
        if best.is_none_or(|(_, other)| gap < other) {
            best = Some((index, gap));
        }
    }
    best
}

fn stage_of(kind: PanelKind, parent: PanelKind) -> Result<u8, BoxError> {
    Ok(match kind {
        // A tray: tabbed walls, then their tabs, then the walls that cover them.
        PanelKind::CornerTab => 1,
        PanelKind::LockTab
        | PanelKind::LockSocket
        | PanelKind::InnerSide
        | PanelKind::LockWing
        | PanelKind::LockTongue => {
            return Err(invalid("a flat-only panel cannot turn on a rigid joint"));
        }
        PanelKind::Side if parent == PanelKind::Base => 2,
        PanelKind::Base => 0,
        PanelKind::Front
        | PanelKind::Back
        | PanelKind::Side
        | PanelKind::GlueFlap
        | PanelKind::Header => 0,
        PanelKind::DustFlap => 1,
        PanelKind::Flap if parent == PanelKind::Side => 1,
        PanelKind::Tuck => 2,
        PanelKind::Lid | PanelKind::Flap => 3,
    })
}

/// Split a generated blank into rigid panels joined by its fold lines.
pub fn fold_model(proposal: &CartonProposal) -> Result<FoldModel, BoxError> {
    if proposal.definition.model.is_prototype() || proposal.definition.lock_notches {
        return Err(invalid("the prototype has no rigid folding preview"));
    }
    let piece = proposal
        .pieces
        .first()
        .ok_or_else(|| invalid("the proposal has no blank"))?;
    let reach = proposal.definition.thickness + TOUCH_MM;
    let mut rects: Vec<Bounds> = piece
        .panels
        .iter()
        .map(|panel| panel.bounds.clone())
        .collect();
    let mut joints = Vec::with_capacity(piece.folds.len());
    for fold in &piece.folds {
        let vertical = (fold.start.x - fold.end.x).abs() <= TOUCH_MM;
        let horizontal = (fold.start.y - fold.end.y).abs() <= TOUCH_MM;
        if vertical == horizontal {
            return Err(invalid("a fold line is not parallel to an axis"));
        }
        let before = panel_beside(&rects, fold, false, reach);
        let after = panel_beside(&rects, fold, true, reach);
        let (Some((first, _)), Some((second, _))) = (before, after) else {
            return Err(invalid("a fold line does not join two panels"));
        };
        // A panel hinged a board thickness beyond its edge reaches the fold.
        let line = if vertical { fold.start.x } else { fold.start.y };
        match (vertical, &mut rects) {
            (true, rects) => {
                rects[first].max_x = line;
                rects[second].min_x = line;
            }
            (false, rects) => {
                rects[first].max_y = line;
                rects[second].min_y = line;
            }
        }
        joints.push(Joint {
            fold: *fold,
            panels: [first, second],
        });
    }
    let sheet = check::flatten(&piece.outline, FOLD_FLATTEN_MM);
    let root = piece
        .panels
        .iter()
        .position(|panel| panel.kind == PanelKind::Base)
        .or_else(|| {
            piece
                .panels
                .iter()
                .position(|panel| panel.kind == PanelKind::Back)
        })
        .ok_or_else(|| invalid("the blank has no base or back panel"))?;

    // Walk the panels from the back one, parents before children.
    let mut order = vec![root];
    let mut new_index = vec![usize::MAX; rects.len()];
    new_index[root] = 0;
    let mut panels = vec![FoldPanel {
        kind: piece.panels[root].kind,
        outline: clip_to_rect(&sheet, &rects[root]),
        parent: None,
        hinge: None,
        stage: 0,
        turn: 0.0,
    }];
    let mut next = 0;
    while next < order.len() {
        let current = order[next];
        next += 1;
        for joint in &joints {
            let child = match joint.panels {
                [a, b] if a == current => b,
                [a, b] if b == current => a,
                _ => continue,
            };
            if new_index[child] != usize::MAX {
                continue;
            }
            let outline = clip_to_rect(&sheet, &rects[child]);
            if outline.len() < 3 {
                return Err(invalid("a panel has no area"));
            }
            let center = centroid(&outline);
            let (dx, dy) = (
                joint.fold.end.x - joint.fold.start.x,
                joint.fold.end.y - joint.fold.start.y,
            );
            // Cross product of the hinge direction and the offset of the panel:
            // its sign tells which way round lifts the panel out of the sheet.
            let side = dx * (center.y - joint.fold.start.y) - dy * (center.x - joint.fold.start.x);
            if side.abs() <= TOUCH_MM {
                return Err(invalid("a panel lies on its own fold line"));
            }
            new_index[child] = panels.len();
            order.push(child);
            panels.push(FoldPanel {
                kind: piece.panels[child].kind,
                outline,
                parent: Some(new_index[current]),
                hinge: Some(joint.fold),
                stage: stage_of(piece.panels[child].kind, piece.panels[current].kind)?,
                turn: side.signum(),
            });
        }
    }
    // A header has no fold: it stays rigid with the back panel, the root.
    for (index, panel) in piece.panels.iter().enumerate() {
        if panel.kind != PanelKind::Header || new_index[index] != usize::MAX {
            continue;
        }
        let outline = clip_to_rect(&sheet, &rects[index]);
        if outline.len() < 3 {
            return Err(invalid("a panel has no area"));
        }
        new_index[index] = panels.len();
        panels.push(FoldPanel {
            kind: PanelKind::Header,
            outline,
            parent: Some(0),
            hinge: None,
            stage: 0,
            turn: 0.0,
        });
    }
    if panels.len() != rects.len() {
        return Err(invalid("a panel is not joined to the others by a fold"));
    }
    if panels[0].outline.len() < 3 {
        return Err(invalid("the back panel has no area"));
    }
    Ok(FoldModel { panels })
}

fn centroid(polygon: &[Point]) -> Point {
    let count = polygon.len().max(1) as f64;
    Point {
        x: polygon.iter().map(|p| p.x).sum::<f64>() / count,
        y: polygon.iter().map(|p| p.y).sum::<f64>() / count,
    }
}

/// A rigid motion: `point * rotation + translation`, rotation by rows.
#[derive(Clone, Copy)]
struct Motion {
    rotation: [[f64; 3]; 3],
    translation: [f64; 3],
}

impl Motion {
    const IDENTITY: Self = Self {
        rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        translation: [0.0; 3],
    };

    fn apply(&self, p: [f64; 3]) -> [f64; 3] {
        let r = &self.rotation;
        [
            r[0][0] * p[0] + r[0][1] * p[1] + r[0][2] * p[2] + self.translation[0],
            r[1][0] * p[0] + r[1][1] * p[1] + r[1][2] * p[2] + self.translation[1],
            r[2][0] * p[0] + r[2][1] * p[1] + r[2][2] * p[2] + self.translation[2],
        ]
    }

    /// The motion that applies `inner` first and then `self`.
    fn after(&self, inner: &Self) -> Self {
        let mut rotation = [[0.0; 3]; 3];
        for (row, out) in rotation.iter_mut().enumerate() {
            for (column, value) in out.iter_mut().enumerate() {
                *value = (0..3)
                    .map(|k| self.rotation[row][k] * inner.rotation[k][column])
                    .sum();
            }
        }
        Self {
            rotation,
            translation: self.apply(inner.translation),
        }
    }

    /// A turn by `angle` about the line of the sheet through `fold`.
    fn about(fold: &FoldLine, angle: f64) -> Self {
        let (dx, dy) = (fold.end.x - fold.start.x, fold.end.y - fold.start.y);
        let length = dx.hypot(dy);
        let (ux, uy) = (dx / length, dy / length);
        let (sin, cos) = angle.sin_cos();
        let k = 1.0 - cos;
        // Rodrigues' formula for an axis lying in the sheet.
        let rotation = [
            [cos + ux * ux * k, ux * uy * k, uy * sin],
            [ux * uy * k, cos + uy * uy * k, -ux * sin],
            [-uy * sin, ux * sin, cos],
        ];
        let origin = [fold.start.x, fold.start.y, 0.0];
        let turned = Self {
            rotation,
            translation: [0.0; 3],
        }
        .apply(origin);
        Self {
            rotation,
            translation: [
                origin[0] - turned[0],
                origin[1] - turned[1],
                origin[2] - turned[2],
            ],
        }
    }
}

impl FoldModel {
    /// How far one folding step has gone when the whole erection is at
    /// `progress`, from 0 (flat) to 1 (closed).
    pub fn stage_progress(stage: u8, progress: f64) -> f64 {
        (progress.clamp(0.0, 1.0) * f64::from(FOLD_STAGES) - f64::from(stage)).clamp(0.0, 1.0)
    }

    /// Every panel in space, in millimetres: the back panel stays on the plane
    /// `z = 0` and the others turn towards positive `z`, the inside.
    pub fn pose(&self, progress: f64) -> Vec<Vec<[f64; 3]>> {
        let mut motions: Vec<Motion> = Vec::with_capacity(self.panels.len());
        for panel in &self.panels {
            let motion = match (panel.parent, &panel.hinge) {
                (Some(parent), Some(hinge)) => {
                    let step = Self::stage_progress(panel.stage, progress);
                    // Ease in and out so that a played erection does not jerk.
                    let eased = step * step * (3.0 - 2.0 * step);
                    let angle = panel.turn * eased * std::f64::consts::FRAC_PI_2;
                    motions[parent].after(&Motion::about(hinge, angle))
                }
                _ => Motion::IDENTITY,
            };
            motions.push(motion);
        }
        self.panels
            .iter()
            .zip(&motions)
            .map(|(panel, motion)| {
                panel
                    .outline
                    .iter()
                    .map(|point| motion.apply([point.x, point.y, 0.0]))
                    .collect()
            })
            .collect()
    }
}
