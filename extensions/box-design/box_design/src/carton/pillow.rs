//! Two bowed faces. Each end has an outside cut and an opposite open
//! crease with a shared chord. Split cuts at their exact bounding extrema.

use super::outline::{BlankBuilder, Frame, Profile};
use super::{input, CartonDefinition, CartonPath, CartonPiece, PanelKind, PathSegment};
use crate::error::BoxError;
use crate::types::Point;

pub(super) fn validate(d: &CartonDefinition, glue: f64) -> Result<(), BoxError> {
    let s = d.width / 4.;
    let margin = (2. * d.thickness).max(1.);
    if s * 2. + margin >= d.length {
        return Err(input(
            "length",
            "the chord must exceed half the closure span plus clearance",
        ));
    }
    if s * 2. + margin >= d.height {
        return Err(input("height", "leave room between the curved creases"));
    }
    let min = (3. * d.thickness).max(3.);
    let max = d.length / 3.;
    if !(min..=max).contains(&glue) {
        return Err(input(
            "glue_flap",
            format!("must be between {min:.2} and {max:.2} mm for the face"),
        ));
    }
    Ok(())
}

pub(super) fn build(d: &CartonDefinition, glue: f64) -> Result<CartonPiece, BoxError> {
    let (l, h, s) = (d.length, d.height, d.width / 4.);
    let r = l * l / (8. * s) + s / 2.;
    let mut end = Profile::straight(l);
    let centre = [l / 2., s - r];
    end.arc_to(l / 2., s, centre);
    end.arc_to(l, 0., centre);
    let mut blank = BlankBuilder::default();
    for x in [0., l] {
        blank.edge(Frame::new([x, 0.], [1., 0.], [0., -1.]), &end);
    }
    blank.edge(
        Frame::new([2. * l, 0.], [0., 1.], [1., 0.]),
        &Profile::straight(h),
    );
    for x in [2. * l, l] {
        blank.edge(Frame::new([x, h], [-1., 0.], [0., 1.]), &end);
    }
    // The glue flap must clear the nearest curved crease even on a
    // short face, so it only spans the middle band between both crowns.
    blank.edge(
        Frame::new([0., h], [0., -1.], [-1., 0.]),
        &super::tube::glue_flap(h, glue, s),
    );
    blank.fold(Point { x: l, y: 0. }, Point { x: l, y: h });
    for (x, kind) in [(0., PanelKind::Front), (l, PanelKind::Back)] {
        blank.panel(kind, Point { x, y: s }, Point { x: x + l, y: h - s });
    }
    let mut piece = blank
        .finish("blank")
        .ok_or_else(|| input("model", "empty pillow"))?;
    for x in [glue, glue + l] {
        for (y, sign) in [(s, 1.), (s + h, -1.)] {
            let center = Point {
                x: x + l / 2.,
                y: y + sign * (s - r),
            };
            let to = Point { x: x + l, y };
            piece.curved_folds.push(CartonPath {
                start: Point { x, y },
                segments: vec![PathSegment::Arc { to, center }],
                closed: false,
            });
        }
    }
    Ok(piece)
}

/// Check the four minor arcs analytically using the two face rectangles
/// and the exact extremes of the outer boundary, independently of display
/// tessellation. Each arc stays inside its own band and never closes.
pub(super) fn verify(piece: &CartonPiece) -> Result<(), BoxError> {
    let invalid = || BoxError::InvalidGeometry {
        message: "invalid curved crease or face clearance".into(),
    };
    if piece.curved_folds.len() != 4 || !piece.cuts.is_empty() {
        return Err(invalid());
    }
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    for (i, path) in piece.curved_folds.iter().enumerate() {
        let kind = if i < 2 {
            PanelKind::Front
        } else {
            PanelKind::Back
        };
        let face = &piece
            .panels
            .iter()
            .find(|p| p.kind == kind)
            .ok_or_else(invalid)?
            .bounds;
        let [PathSegment::Arc { to, center }] = path.segments.as_slice() else {
            return Err(invalid());
        };
        let start = path.start;
        let (r, _, sweep) = super::arc_parameters(start, *to, *center);
        let rise = 2. * r * (sweep / 4.).sin().powi(2);
        let (sign, edge) = if i % 2 == 0 {
            (1., face.min_y)
        } else {
            (-1., face.max_y)
        };
        let chord_y = edge - sign * rise;
        let bottom = if i % 2 == 0 { 0. } else { piece.bounds.max_y };
        if path.closed
            || !close(start.x, face.min_x)
            || !close(to.x, face.max_x)
            || !close(start.y, chord_y)
            || !close(to.y, chord_y)
            || !close(center.x, (start.x + to.x) / 2.)
            || !close(center.y + sign * r, edge)
            || !close(edge - 2. * sign * rise, bottom)
            || face.max_y <= face.min_y
            || rise <= 0.
        {
            return Err(invalid());
        }
    }
    Ok(())
}
