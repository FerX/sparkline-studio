//! Independent checks run on every generated blank before it is returned.

use crate::error::BoxError;
use crate::types::Point;

use super::{CartonPath, CartonPiece, PathSegment};

/// Chord error allowed when an arc is replaced by straight lines for a check.
const CHECK_FLATTEN_MM: f64 = 0.001;
/// Two points closer than this are the same point of the blank.
const TOUCH_MM: f64 = 1e-6;

fn invalid(message: impl Into<String>) -> BoxError {
    BoxError::InvalidGeometry {
        message: message.into(),
    }
}

/// Signed sweep of the minor arc from `from` to `to` around `center`.
pub(super) fn arc_sweep(from: Point, to: Point, center: Point) -> (f64, f64, f64) {
    let radius = (from.x - center.x).hypot(from.y - center.y);
    let start = (from.y - center.y).atan2(from.x - center.x);
    let end = (to.y - center.y).atan2(to.x - center.x);
    let mut sweep = end - start;
    while sweep > std::f64::consts::PI {
        sweep -= std::f64::consts::TAU;
    }
    while sweep <= -std::f64::consts::PI {
        sweep += std::f64::consts::TAU;
    }
    (radius, start, sweep)
}

pub(super) fn flatten(path: &CartonPath, tolerance_mm: f64) -> Vec<Point> {
    let mut points = vec![path.start];
    let mut current = path.start;
    for segment in &path.segments {
        match *segment {
            PathSegment::Line { to } => points.push(to),
            PathSegment::Arc { to, center } => {
                let (radius, start, sweep) = arc_sweep(current, to, center);
                let step = if radius > tolerance_mm {
                    2.0 * (1.0 - tolerance_mm / radius).clamp(-1.0, 1.0).acos()
                } else {
                    std::f64::consts::PI
                };
                let count = ((sweep.abs() / step.max(1e-6)).ceil() as usize).clamp(1, 4096);
                for index in 1..count {
                    let angle = start + sweep * index as f64 / count as f64;
                    points.push(Point {
                        x: center.x + radius * angle.cos(),
                        y: center.y + radius * angle.sin(),
                    });
                }
                points.push(to);
            }
        }
        current = segment.to();
    }
    points
}

fn cross(o: Point, a: Point, b: Point) -> f64 {
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
}

fn distance_to_segment(point: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length2 = dx * dx + dy * dy;
    let along = if length2 > 0.0 {
        (((point.x - a.x) * dx + (point.y - a.y) * dy) / length2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (point.x - a.x - along * dx).hypot(point.y - a.y - along * dy)
}

/// Whether two segments share any point, endpoints included.
fn segments_touch(a: Point, b: Point, c: Point, d: Point) -> bool {
    if a.x.max(b.x) + TOUCH_MM < c.x.min(d.x)
        || c.x.max(d.x) + TOUCH_MM < a.x.min(b.x)
        || a.y.max(b.y) + TOUCH_MM < c.y.min(d.y)
        || c.y.max(d.y) + TOUCH_MM < a.y.min(b.y)
    {
        return false;
    }
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    distance_to_segment(a, c, d) <= TOUCH_MM
        || distance_to_segment(b, c, d) <= TOUCH_MM
        || distance_to_segment(c, a, b) <= TOUCH_MM
        || distance_to_segment(d, a, b) <= TOUCH_MM
}

/// Whether two segments cross at a point interior to both.
fn segments_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    let scale = (b.x - a.x).hypot(b.y - a.y) * (d.x - c.x).hypot(d.y - c.y);
    let margin = TOUCH_MM * scale.sqrt().max(1.0);
    ((d1 > margin && d2 < -margin) || (d1 < -margin && d2 > margin))
        && ((d3 > margin && d4 < -margin) || (d3 < -margin && d4 > margin))
}

fn signed_area(polygon: &[Point]) -> f64 {
    let mut area = 0.0;
    for index in 0..polygon.len() {
        let (a, b) = (polygon[index], polygon[(index + 1) % polygon.len()]);
        area += a.x * b.y - b.x * a.y;
    }
    area / 2.0
}

fn on_boundary(point: Point, polygon: &[Point]) -> bool {
    (0..polygon.len()).any(|index| {
        distance_to_segment(point, polygon[index], polygon[(index + 1) % polygon.len()])
            <= 10.0 * TOUCH_MM
    })
}

fn strictly_inside(point: Point, polygon: &[Point]) -> bool {
    if on_boundary(point, polygon) {
        return false;
    }
    let mut inside = false;
    for index in 0..polygon.len() {
        let (a, b) = (polygon[index], polygon[(index + 1) % polygon.len()]);
        if (a.y > point.y) != (b.y > point.y)
            && point.x < a.x + (point.y - a.y) * (b.x - a.x) / (b.y - a.y)
        {
            inside = !inside;
        }
    }
    inside
}

/// The outline as a polygon without repeated consecutive points.
fn outline_polygon(path: &CartonPath) -> Result<Vec<Point>, BoxError> {
    if !path.closed {
        return Err(invalid("the outline is not closed"));
    }
    let mut polygon: Vec<Point> = Vec::new();
    for point in flatten(path, CHECK_FLATTEN_MM) {
        if !(point.x.is_finite() && point.y.is_finite()) {
            return Err(invalid("the outline has a non-finite coordinate"));
        }
        if polygon
            .last()
            .is_none_or(|last| (last.x - point.x).hypot(last.y - point.y) > TOUCH_MM)
        {
            polygon.push(point);
        }
    }
    while polygon.len() > 1 {
        let (first, last) = (polygon[0], polygon[polygon.len() - 1]);
        if (first.x - last.x).hypot(first.y - last.y) > TOUCH_MM {
            break;
        }
        polygon.pop();
    }
    if polygon.len() < 3 {
        return Err(invalid("the outline has fewer than three corners"));
    }
    Ok(polygon)
}

fn simple_polygon(
    path: &CartonPath,
    cancel: &crate::CancellationToken,
) -> Result<Vec<Point>, BoxError> {
    let polygon = outline_polygon(path)?;
    let count = polygon.len();
    if signed_area(&polygon).abs() <= 1e-6 {
        return Err(invalid("the outline encloses no area"));
    }
    for first in 0..count {
        if first % 32 == 0 && cancel.is_cancelled() {
            return Err(BoxError::Cancelled);
        }
        let (a, b) = (polygon[first], polygon[(first + 1) % count]);
        for second in first + 1..count {
            let adjacent = second == first + 1 || (first == 0 && second == count - 1);
            if adjacent {
                continue;
            }
            let (c, d) = (polygon[second], polygon[(second + 1) % count]);
            if segments_touch(a, b, c, d) {
                return Err(invalid(format!(
                    "the outline touches itself near ({:.3}, {:.3})",
                    c.x, c.y
                )));
            }
        }
    }
    Ok(polygon)
}

fn edges(p: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    p.iter().copied().zip(p.iter().copied().cycle().skip(1))
}

/// Check each cut against the stock, folds and the other apertures.
/// An aperture nested in another would also cut away its entire support.
fn verify_cuts(
    piece: &CartonPiece,
    polygon: &[Point],
    cancel: &crate::CancellationToken,
) -> Result<(), BoxError> {
    let mut previous: Vec<Vec<Point>> = Vec::new();
    for cut in &piece.cuts {
        let hole = simple_polygon(cut, cancel)?;
        let touches = |other: &[Point]| {
            edges(&hole).any(|(a, b)| edges(other).any(|(c, d)| segments_touch(a, b, c, d)))
        };
        if !strictly_inside(hole[0], polygon)
            || touches(polygon)
            || previous.iter().any(|other| {
                touches(other)
                    || strictly_inside(hole[0], other)
                    || strictly_inside(other[0], &hole)
            })
            || piece.folds.iter().any(|fold| {
                strictly_inside(fold.start, &hole)
                    || edges(&hole).any(|(a, b)| segments_touch(fold.start, fold.end, a, b))
            })
        {
            return Err(invalid(
                "an internal cut leaves the material or touches a fold or cut",
            ));
        }
        previous.push(hole);
    }
    Ok(())
}

/// Refuse a blank whose outline is not a simple closed region or whose fold
/// lines leave the material.
pub(super) fn verify_piece(
    piece: &CartonPiece,
    cancel: &crate::CancellationToken,
) -> Result<(), BoxError> {
    let polygon = simple_polygon(&piece.outline, cancel)?;
    let count = polygon.len();
    verify_cuts(piece, &polygon, cancel)?;
    if !piece.curved_folds.is_empty() {
        super::pillow::verify(piece)?;
    }
    for point in &polygon {
        if point.x < piece.bounds.min_x - TOUCH_MM
            || point.y < piece.bounds.min_y - TOUCH_MM
            || point.x > piece.bounds.max_x + TOUCH_MM
            || point.y > piece.bounds.max_y + TOUCH_MM
        {
            return Err(invalid("the outline leaves the declared bounds"));
        }
    }
    for fold in &piece.folds {
        let length = (fold.end.x - fold.start.x).hypot(fold.end.y - fold.start.y);
        if !length.is_finite() || length <= TOUCH_MM {
            return Err(invalid("a fold line has no length"));
        }
        for end in [fold.start, fold.end] {
            if !on_boundary(end, &polygon) && !strictly_inside(end, &polygon) {
                return Err(invalid(format!(
                    "a fold line ends outside the material at ({:.3}, {:.3})",
                    end.x, end.y
                )));
            }
        }
        // Sample the interior: a fold may run along a boundary only at its ends.
        for index in 1..8 {
            let along = index as f64 / 8.0;
            let sample = Point {
                x: fold.start.x + (fold.end.x - fold.start.x) * along,
                y: fold.start.y + (fold.end.y - fold.start.y) * along,
            };
            if !strictly_inside(sample, &polygon) {
                return Err(invalid(format!(
                    "a fold line leaves the material at ({:.3}, {:.3})",
                    sample.x, sample.y
                )));
            }
        }
        for index in 0..count {
            if segments_cross(
                fold.start,
                fold.end,
                polygon[index],
                polygon[(index + 1) % count],
            ) {
                return Err(invalid("a fold line crosses the outline"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::carton::FoldLine;
    use crate::types::Bounds;

    #[test]
    fn internal_slots_must_be_contained_disjoint_and_clear_of_folds() {
        let token = crate::CancellationToken::new();
        let p = |x, y| Point { x, y };
        let hole = |x: f64| CartonPath {
            start: p(x, 2.),
            segments: [p(x + 1., 2.), p(x + 1., 6.), p(x, 6.)]
                .into_iter()
                .map(|to| PathSegment::Line { to })
                .collect(),
            closed: true,
        };
        let mut piece = square(vec![FoldLine {
            start: p(5., 0.),
            end: p(5., 10.),
        }]);
        piece.cuts = vec![hole(2.), hole(7.)];
        assert!(verify_piece(&piece, &token).is_ok());
        for x in [0., 2.5, 4., 4.5, 9.5] {
            piece.cuts[1] = hole(x);
            assert!(verify_piece(&piece, &token).is_err());
        }
    }

    fn square(folds: Vec<FoldLine>) -> CartonPiece {
        let p = |x, y| Point { x, y };
        CartonPiece {
            id: "square".into(),
            outline: CartonPath {
                start: p(0.0, 0.0),
                segments: vec![
                    PathSegment::Line { to: p(10.0, 0.0) },
                    PathSegment::Line { to: p(10.0, 10.0) },
                    PathSegment::Line { to: p(0.0, 10.0) },
                ],
                closed: true,
            },
            cuts: Vec::new(),
            curved_folds: Vec::new(),
            folds,
            panels: Vec::new(),
            bounds: Bounds {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 10.0,
                max_y: 10.0,
            },
        }
    }

    #[test]
    fn a_fold_across_the_material_is_accepted_and_one_leaving_it_is_refused() {
        let p = |x, y| Point { x, y };
        let inside = FoldLine {
            start: p(5.0, 0.0),
            end: p(5.0, 10.0),
        };
        assert!(verify_piece(&square(vec![inside]), &crate::CancellationToken::new()).is_ok());
        let leaving = FoldLine {
            start: p(5.0, 5.0),
            end: p(15.0, 5.0),
        };
        assert!(verify_piece(&square(vec![leaving]), &crate::CancellationToken::new()).is_err());
        let along_edge = FoldLine {
            start: p(0.0, 0.0),
            end: p(10.0, 0.0),
        };
        assert!(verify_piece(&square(vec![along_edge]), &crate::CancellationToken::new()).is_err());
    }

    #[test]
    fn a_self_touching_outline_is_refused() {
        let p = |x, y| Point { x, y };
        let mut piece = square(Vec::new());
        // A bow tie: the second and fourth edges cross.
        piece.outline.segments = vec![
            PathSegment::Line { to: p(10.0, 10.0) },
            PathSegment::Line { to: p(10.0, 0.0) },
            PathSegment::Line { to: p(0.0, 10.0) },
        ];
        assert!(verify_piece(&piece, &crate::CancellationToken::new()).is_err());
    }

    #[test]
    fn a_quarter_arc_is_flattened_within_the_tolerance() {
        let p = |x, y| Point { x, y };
        let path = CartonPath {
            start: p(5.0, 0.0),
            segments: vec![PathSegment::Arc {
                to: p(0.0, 5.0),
                center: p(0.0, 0.0),
            }],
            closed: false,
        };
        let flat = flatten(&path, 0.001);
        assert!(flat.len() > 8);
        for pair in flat.windows(2) {
            let middle = p((pair[0].x + pair[1].x) / 2.0, (pair[0].y + pair[1].y) / 2.0);
            assert!(5.0 - middle.x.hypot(middle.y) <= 0.001 + 1e-12);
        }
        for point in &flat {
            assert!((point.x.hypot(point.y) - 5.0).abs() < 1e-9);
        }
    }
}
