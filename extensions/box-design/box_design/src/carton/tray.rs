//! Cartons built around a base: a tray with glued corners, the same tray
//! with a telescopic lid, and a strip for testing crease settings.
//!
//! Tray layout: the base in the middle, one wall on each edge. The walls
//! along the length carry a corner tab at each end; the tabs fold a quarter
//! turn and are glued inside the walls along the width.

use crate::error::BoxError;

use super::outline::{BlankBuilder, Frame, Profile};
use super::{CartonDefinition, CartonPiece, PanelKind};

/// Internal size of one tray and the depth of its corner tabs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TraySize {
    pub length: f64,
    pub width: f64,
    pub height: f64,
    pub thickness: f64,
    pub tab: f64,
}

impl TraySize {
    /// Distance between the base folds along the length: the internal length,
    /// half a board for each wall and one board for each glued tab.
    pub(super) fn base_length(&self) -> f64 {
        self.length + 3.0 * self.thickness
    }

    /// Distance between the base folds along the width.
    pub(super) fn base_width(&self) -> f64 {
        self.width + self.thickness
    }

    /// Distance from a base fold to the rim of its wall.
    pub(super) fn wall(&self) -> f64 {
        self.height + self.thickness / 2.0
    }

    /// Gap between a corner tab and the wall it will be glued to, so that the
    /// two cuts never share a line.
    pub(super) fn tab_gap(&self) -> f64 {
        self.thickness.max(0.5)
    }

    /// Deepest tab these walls admit: it stays inside the corner square and
    /// two tabs glued to the same wall do not overlap.
    pub(super) fn tab_limit(&self) -> f64 {
        (self.wall() - self.tab_gap()).min(self.base_width() / 2.0 - self.thickness)
    }

    /// External length, width and height of the erected tray.
    pub(super) fn external(&self) -> [f64; 3] {
        [
            self.base_length() + self.thickness,
            self.base_width() + self.thickness,
            self.wall() + self.thickness / 2.0,
        ]
    }
}

/// A wall along the length, with a chamfered corner tab at each end.
fn tabbed_wall(size: &TraySize, kind: PanelKind) -> Profile {
    let (width, wall, tab, gap) = (size.base_length(), size.wall(), size.tab, size.tab_gap());
    let chamfer = (0.35 * tab).min((wall - gap) / 4.0);
    let mut profile = Profile::straight(width);
    profile.line_to(0.0, gap);
    profile.line_to(-tab, gap + chamfer);
    profile.line_to(-tab, wall - chamfer);
    profile.line_to(0.0, wall);
    profile.line_to(width, wall);
    profile.line_to(width + tab, wall - chamfer);
    profile.line_to(width + tab, gap + chamfer);
    profile.line_to(width, gap);
    profile.fold([0.0, 0.0], [width, 0.0]);
    profile.fold([0.0, gap], [0.0, wall]);
    profile.fold([width, gap], [width, wall]);
    profile.panel(kind, [0.0, 0.0], [width, wall]);
    profile.panel(PanelKind::CornerTab, [-tab, gap], [0.0, wall]);
    profile.panel(PanelKind::CornerTab, [width, gap], [width + tab, wall]);
    profile
}

/// A plain wall along the width.
fn plain_wall(size: &TraySize) -> Profile {
    let (width, wall) = (size.base_width(), size.wall());
    let mut profile = Profile::straight(width);
    profile.line_to(0.0, wall);
    profile.line_to(width, wall);
    profile.fold([0.0, 0.0], [width, 0.0]);
    profile.panel(PanelKind::Side, [0.0, 0.0], [width, wall]);
    profile
}

pub(super) fn tray(id: &str, size: &TraySize) -> Result<CartonPiece, BoxError> {
    let (a, b, wall) = (size.base_length(), size.base_width(), size.wall());
    let (x0, y0) = (wall, wall);
    let mut blank = BlankBuilder::default();
    blank.edge(
        Frame::new([x0, y0], [1.0, 0.0], [0.0, -1.0]),
        &tabbed_wall(size, PanelKind::Back),
    );
    blank.edge(
        Frame::new([x0 + a, y0], [0.0, 1.0], [1.0, 0.0]),
        &plain_wall(size),
    );
    blank.edge(
        Frame::new([x0 + a, y0 + b], [-1.0, 0.0], [0.0, 1.0]),
        &tabbed_wall(size, PanelKind::Front),
    );
    blank.edge(
        Frame::new([x0, y0 + b], [0.0, -1.0], [-1.0, 0.0]),
        &plain_wall(size),
    );
    let point = |x: f64, y: f64| crate::types::Point { x, y };
    blank.panel(PanelKind::Base, point(x0, y0), point(x0 + a, y0 + b));
    blank.finish(id).ok_or_else(|| BoxError::InvalidGeometry {
        message: "the tray blank is empty".into(),
    })
}

/// Clearance between a lid and the base it slides over, per side pair.
pub(super) fn lid_clearance(thickness: f64) -> f64 {
    thickness.max(1.0)
}

/// Height of the lid walls: two fifths of the base, at least 10 mm, never
/// taller than the base.
pub(super) fn lid_height(height: f64) -> f64 {
    (0.4 * height).max(10.0).min(height)
}

/// The lid of a base: a tray whose inside clears the outside of the base.
pub(super) fn lid_for(base: &TraySize) -> TraySize {
    let [length, width, _] = base.external();
    let clearance = lid_clearance(base.thickness);
    TraySize {
        length: length + clearance,
        width: width + clearance,
        height: lid_height(base.height),
        thickness: base.thickness,
        tab: base.tab,
    }
}

/// Number of panels of the crease test strip.
pub(super) const CREASE_TEST_PANELS: usize = 4;

/// A strip `length` by `width` with equally spaced folds across it.
pub(super) fn crease_test(definition: &CartonDefinition) -> Result<CartonPiece, BoxError> {
    let (length, width) = (definition.length, definition.width);
    let mut blank = BlankBuilder::default();
    blank.edge(
        Frame::new([0.0, 0.0], [1.0, 0.0], [0.0, -1.0]),
        &Profile::straight(length),
    );
    blank.edge(
        Frame::new([length, 0.0], [0.0, 1.0], [1.0, 0.0]),
        &Profile::straight(width),
    );
    blank.edge(
        Frame::new([length, width], [-1.0, 0.0], [0.0, 1.0]),
        &Profile::straight(length),
    );
    blank.edge(
        Frame::new([0.0, width], [0.0, -1.0], [-1.0, 0.0]),
        &Profile::straight(width),
    );
    let point = |x: f64, y: f64| crate::types::Point { x, y };
    let step = length / CREASE_TEST_PANELS as f64;
    for index in 0..CREASE_TEST_PANELS {
        let (from, to) = (step * index as f64, step * (index + 1) as f64);
        if index > 0 {
            blank.fold(point(from, 0.0), point(from, width));
        }
        let kind = if index == 0 {
            PanelKind::Base
        } else {
            PanelKind::Side
        };
        blank.panel(kind, point(from, 0.0), point(to, width));
    }
    blank
        .finish("crease-test")
        .ok_or_else(|| BoxError::InvalidGeometry {
            message: "the crease test strip is empty".into(),
        })
}
