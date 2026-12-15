//! Flat prototypes. Dimensions shared by each pair of mating features.

use super::outline::{BlankBuilder, Frame, Profile};
use super::{
    input, CartonDefinition, CartonModel, CartonPath, CartonPiece, PanelKind, PathSegment,
};
use crate::error::BoxError;
use crate::types::Point;

pub(super) fn validate(d: &CartonDefinition, slot: f64) -> Result<(), BoxError> {
    let t = d.thickness;
    let mailer = d.model == CartonModel::Mailer0427;
    let min_side = if mailer {
        (24. * t).max(28.)
    } else {
        (12. * t).max(18.)
    };
    let min_height = (8. * t).max(10.);
    for (field, val, min) in [
        ("length", d.length, min_side),
        ("width", d.width, min_side),
        ("height", d.height, min_height),
    ] {
        if val < min {
            return Err(input(
                field,
                format!("must be at least {min:.2} mm for this board"),
            ));
        }
    }
    let limit = t + 0.5 * t + 0.4;
    if !(t..=limit).contains(&slot) {
        return Err(input(
            "slot_width",
            format!("must be between {t:.2} and {limit:.2} mm for the lock"),
        ));
    }
    Ok(())
}

pub(super) fn validate_bottom(d: &CartonDefinition) -> Result<(), BoxError> {
    let t = d.thickness;
    let min = (12. * t).max(18.);
    if d.width < min {
        return Err(input(
            "width",
            format!("must be at least {min:.2} mm for the locking flaps"),
        ));
    }
    if d.length < d.width {
        return Err(input(
            "length",
            "must be at least the width for the locking flaps",
        ));
    }
    if d.cells.is_some() || d.slot_width.is_some() {
        return Err(input("model", "the bottom has fixed locking flaps"));
    }
    Ok(())
}

pub(super) fn notch_depth(t: f64) -> f64 {
    (1.5 * t).clamp(0.8, 4.)
}

/// Walk the two mirrored sides of a wall. The free edge joins their tips.
fn sym(p: &mut Profile, span: f64, side: &[[f64; 2]]) {
    for &[u, v] in side {
        p.line_to(u, v);
    }
    for &[u, v] in side.iter().rev() {
        p.line_to(span - u, v);
    }
}

struct Tray {
    l: f64,
    w: f64,
    h: f64,
    t: f64,
    rim: f64,
    slot: f64,
}

impl Tray {
    fn reach(&self) -> f64 {
        (self.w * 0.25).min(self.h * 0.85)
    }
    fn lug_span(&self) -> f64 {
        (self.w * 0.16).min(24.).max(self.t * 2.)
    }
    fn lug_centres(&self) -> [f64; 2] {
        [0.25 * self.w, 0.75 * self.w]
    }
    fn neck(&self) -> f64 {
        self.h.min(self.w) * 0.30
    }
    fn overhang(&self) -> f64 {
        (0.06 * self.h.min(self.w)).min(1.5)
    }

    // A wall with an arrow tab on either end. The shoulder goes through
    // under flexion. The neck folds on the centre of the receiving slot.
    fn hooked_wall(&self, kind: PanelKind) -> Profile {
        let (l, h, t) = (self.l, self.h, self.t);
        let mut p = Profile::straight(l);
        let (r, s) = (self.reach(), self.overhang());
        let (a, b) = ((h - self.neck()) / 2., (h + self.neck()) / 2.);
        let tip = r + (2. * t).max(2.) + s;
        sym(
            &mut p,
            l,
            &[
                [0., t],
                [-r * 0.65, t],
                [-r, a],
                [-r - t, a],
                [-r - t, a - s],
                [-tip, a + s],
                [-tip, b - s],
                [-r - t, b + s],
                [-r - t, b],
                [-r, b],
                [-r * 0.65, h - t],
                [0., h - t],
                [0., h],
            ],
        );
        for (x, sign) in [(0., -1.), (l, 1.)] {
            p.fold([x, t], [x, h - t]);
            p.fold([x + sign * r, a], [x + sign * r, b]);
            p.panel(
                PanelKind::LockTab,
                [x.min(x + sign * r), t],
                [x.max(x + sign * r), h - t],
            );
        }
        p.fold([0., 0.], [l, 0.]);
        p.panel(kind, [0., 0.], [l, h]);
        p
    }

    fn side(&self) -> Profile {
        let (w, h, t) = (self.w, self.h, self.t);
        let mut p = Profile::straight(w);
        p.fold([0., 0.], [w, 0.]);
        p.panel(PanelKind::Side, [0., 0.], [w, h]);
        if self.rim == 0. {
            p.line_to(0., h);
            p.line_to(w, h);
            return p;
        }
        // Inside wall stops one thickness above the base. Two feet
        // project through it. The bridging strip sets the slot offset.
        let inside = h + self.rim;
        let edge = inside + h - t;
        p.line_to(0., h);
        p.line_to(t, inside);
        p.line_to(t, edge);
        for y in self.lug_centres() {
            let a = y - self.lug_span() / 2.;
            let b = y + self.lug_span() / 2.;
            p.line_to(a, edge);
            p.line_to(a + t * 0.4, edge + 2. * t);
            p.line_to(b - t * 0.4, edge + 2. * t);
            p.line_to(b, edge);
        }
        p.line_to(w - t, edge);
        p.line_to(w - t, inside);
        p.line_to(w, h);
        p.fold([0., h], [w, h]);
        p.fold([t, inside], [w - t, inside]);
        p.panel(PanelKind::InnerSide, [t, inside], [w - t, edge]);
        p
    }

    // Rear and front wings tuck into the rolled sides. Only the rear
    // wall carries a hinged lid, dust flaps and a wrap-around apron.
    fn end(&self, back: bool) -> Profile {
        let kind = if back {
            PanelKind::Back
        } else {
            PanelKind::Front
        };
        if self.rim == 0. {
            return self.hooked_wall(kind);
        }
        let (l, w, h, t) = (self.l, self.w, self.h, self.t);
        let mut p = Profile::straight(l);
        let wing = (0.38 * w).min(h);
        let mut side = vec![
            [0., t],
            [-wing, t * 2.],
            [-wing, h - t * 2.],
            [0., h - t],
            [0., h],
        ];
        p.panel(kind, [0., 0.], [l, h]);
        p.fold([0., 0.], [l, 0.]);
        for (x, sign) in [(0., -1.), (l, 1.)] {
            p.fold([x, t], [x, h - t]);
            p.panel(
                PanelKind::LockTab,
                [x.min(x + sign * wing), t],
                [x.max(x + sign * wing), h - t],
            );
        }
        if back {
            let inset = self.rim + t;
            let apron = h + w + t;
            let flap = (h - t).min(w / 2.);
            let ear = self.rim / 2.;
            side.extend([
                [inset, h],
                [inset, h + t],
                [inset - flap, h + t + flap * 0.35],
                [inset - flap, apron - t - flap * 0.35],
                [inset, apron - t],
                [inset, apron],
                [ear, apron],
                [ear, apron + t],
                [ear - wing, apron + 2. * t],
                [ear - wing, apron + h - 2. * t],
                [ear, apron + h - t],
                [ear, apron + h],
            ]);
            p.fold([inset, h], [l - inset, h]);
            p.fold([inset, apron], [l - inset, apron]);
            p.panel(PanelKind::Lid, [inset, h], [l - inset, apron]);
            p.panel(PanelKind::Tuck, [ear, apron], [l - ear, apron + h]);
            for (x, z, sign) in [(inset, ear, -1.), (l - inset, l - ear, 1.)] {
                p.fold([x, h + t], [x, apron - t]);
                p.fold([z, apron + t], [z, apron + h - t]);
                p.panel(
                    PanelKind::DustFlap,
                    [x.min(x + sign * flap), h + t],
                    [x.max(x + sign * flap), apron - t],
                );
            }
        }
        sym(&mut p, l, &side);
        p
    }

    fn slots(&self, base: &crate::types::Bounds) -> Vec<CartonPath> {
        let mut slots = Vec::new();
        let gap = self.slot - self.t;
        for (x, sign) in [(base.min_x, 1.), (base.max_x, -1.)] {
            if self.rim > 0. {
                for y in self.lug_centres() {
                    slots.push(slot(
                        x + sign * self.rim,
                        base.min_y + y,
                        self.slot,
                        self.lug_span() + gap,
                    ));
                }
            } else {
                for y in [base.min_y + self.reach(), base.max_y - self.reach()] {
                    slots.push(slot(
                        x - sign * self.h / 2.,
                        y,
                        self.slot,
                        self.neck() + self.overhang(),
                    ));
                }
            }
        }
        slots
    }
}

fn slot(x: f64, y: f64, width: f64, height: f64) -> CartonPath {
    let (a, b) = (width / 2., height / 2.);
    CartonPath {
        start: Point { x: x - a, y: y - b },
        segments: [(a, -b), (a, b), (-a, b)]
            .into_iter()
            .map(|(dx, dy)| PathSegment::Line {
                to: Point {
                    x: x + dx,
                    y: y + dy,
                },
            })
            .collect(),
        closed: true,
    }
}

pub(super) fn tray(d: &CartonDefinition, slot: f64) -> Result<CartonPiece, BoxError> {
    let t = d.thickness;
    let rim = if d.model == CartonModel::Mailer0427 {
        3. * t + 0.5
    } else {
        0.
    };
    let (l, w) = (d.length + t + 2. * rim, d.width + t);
    let tray = Tray {
        l,
        w,
        h: d.height + t,
        t,
        rim,
        slot,
    };
    let mut blank = BlankBuilder::default();
    blank.panel(
        PanelKind::Base,
        Point { x: 0., y: 0. },
        Point { x: l, y: w },
    );
    let side = tray.side();
    blank.edge(Frame::new([0., 0.], [1., 0.], [0., -1.]), &tray.end(true));
    blank.edge(Frame::new([l, 0.], [0., 1.], [1., 0.]), &side);
    blank.edge(Frame::new([l, w], [-1., 0.], [0., 1.]), &tray.end(false));
    blank.edge(Frame::new([0., w], [0., -1.], [-1., 0.]), &side);
    let mut piece = blank
        .finish("blank")
        .ok_or_else(|| input("model", "empty tray"))?;
    piece.cuts = tray.slots(&piece.panels[0].bounds);
    Ok(piece)
}

/// The rear socket accepts the tapered tongue, with the two shoulders
/// captured under the lateral hooks. Input widths follow the tube walk.
pub(super) fn bottom(widths: [f64; 4], t: f64) -> [Profile; 4] {
    let [l, w, back, _] = widths;
    let gap = t * 0.5 + 0.25;
    let tongue = l * 0.32;
    let mut rear = Profile::straight(back);
    let mut front = Profile::straight(l);
    let mut wing = Profile::straight(w);
    let opening = (back - tongue) / 2. - gap;
    let root = (l - tongue) / 2.;
    sym(
        &mut rear,
        back,
        &[
            [gap, 0.],
            [gap, w * 0.68],
            [opening - 0.05 * l, w * 0.68],
            [opening, w * 0.54],
            [opening, w * 0.42],
        ],
    );
    sym(
        &mut front,
        l,
        &[
            [gap, 0.],
            [gap, w * 0.32],
            [root, w * 0.50],
            [root, w * 0.63],
            [root + 0.04 * l, w * 0.72],
        ],
    );
    // From front to back: relief on the front and a return on the rear.
    let reach = (w * 0.5).min(l * 0.45);
    for [u, v] in [
        [gap, 0.],
        [gap, reach * 0.5],
        [w * 0.32, reach],
        [w * 0.55, reach],
        [w * 0.55, reach * 0.83],
        [w * 0.66, reach * 0.83],
        [w - gap, 0.],
    ] {
        wing.line_to(u, v);
    }
    for (panel, kind, width, depth) in [
        (&mut rear, PanelKind::LockSocket, back, 0.68 * w),
        (&mut front, PanelKind::LockTongue, l, 0.72 * w),
        (&mut wing, PanelKind::LockWing, w, reach),
    ] {
        panel.fold([gap, 0.], [width - gap, 0.]);
        panel.panel(kind, [gap, 0.], [width - gap, depth]);
    }
    [front, wing.clone(), rear, wing.mirrored()]
}
