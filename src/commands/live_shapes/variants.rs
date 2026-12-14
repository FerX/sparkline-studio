//! Circle and polygon variants of the just-created shape: sector, spiral,
//! rosette, decorative gear and step star. Each replaces the resized native shape with an
//! ordinary path built from source geometry in millimetres.
use super::{checkpoint, resize_native, CORNER_TOLERANCE_MM};
use crate::{commands::Proposal, document::Document};
use std::f64::consts::TAU;
use std::sync::atomic::AtomicBool;

/// Cubic pieces per full turn of a polar curve; see `polar_curve`.
const PIECES_PER_TURN: f64 = 48.;
pub const MAX_SPIRAL_TURNS: f64 = 200.;
pub const MAX_ROSETTE_PETALS: u16 = 256;
pub const MAX_GEAR_TEETH: u16 = 512;
/// Share of one tooth pitch taken by the flat tip and by the flat root.
const GEAR_FLAT: f64 = 0.3;

fn circle_center(
    source: &Document,
    object_id: u64,
    radius: f64,
    cancel: &AtomicBool,
) -> Result<(Proposal, kurbo::Point), String> {
    if !radius.is_finite() || radius <= 0. {
        return Err("Radius must be finite and positive".into());
    }
    let proposal = resize_native(source, object_id, [2. * radius; 2], cancel)?;
    let object = proposal
        .document
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    let center = kurbo::Point::new(
        object.origin[0] + object.size[0] * 0.5,
        object.origin[1] + object.size[1] * 0.5,
    );
    Ok((proposal, center))
}

fn finish(
    mut proposal: Proposal,
    object_id: u64,
    path: kurbo::BezPath,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    let object = proposal
        .document
        .objects
        .iter_mut()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    crate::commands::replace_local_path(object, path)?;
    object.content_source = None;
    checkpoint(cancel)?;
    proposal.document.validate()?;
    checkpoint(cancel)?;
    Ok(proposal)
}

/// Point at `angle` radians, counter-clockwise on screen (Y grows downward).
fn polar(center: kurbo::Point, radius: f64, angle: f64) -> kurbo::Point {
    let (sin, cos) = angle.sin_cos();
    kurbo::Point::new(center.x + radius * cos, center.y - radius * sin)
}

/// A pie slice: centre, radius to the start angle, arc, back to the centre.
/// Angles in degrees, counter-clockwise on screen from the positive X axis.
pub(super) fn sector(
    source: &Document,
    object_id: u64,
    radius: f64,
    start_degrees: f64,
    sweep_degrees: f64,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if !start_degrees.is_finite() || start_degrees.abs() > 360. {
        return Err("Sector start angle must lie between -360 and 360 degrees".into());
    }
    if !sweep_degrees.is_finite() || sweep_degrees <= 0. || sweep_degrees >= 360. {
        return Err("Sector sweep must be greater than 0 and smaller than 360 degrees".into());
    }
    let (proposal, center) = circle_center(source, object_id, radius, cancel)?;
    let (start, sweep) = (start_degrees.to_radians(), sweep_degrees.to_radians());
    let (first, last) = (
        polar(center, radius, start),
        polar(center, radius, start + sweep),
    );
    // kurbo measures angles with Y downward: negate for the on-screen sense.
    let mut arc = kurbo::Arc::new(center, (radius, radius), -start, -sweep, 0.)
        .append_iter(CORNER_TOLERANCE_MM / 4.)
        .collect::<Vec<_>>();
    if let Some(kurbo::PathEl::CurveTo(_, _, end)) = arc.last_mut() {
        *end = last;
    } else {
        return Err("Sector arc produced no curve".into());
    }
    checkpoint(cancel)?;
    let mut path = kurbo::BezPath::new();
    path.move_to(center);
    path.line_to(first);
    path.extend(arc);
    path.close_path();
    finish(proposal, object_id, path, cancel)
}

/// Cubic Hermite pieces through a polar curve `r(angle)` with derivative
/// `dr(angle)`. Each piece spans at most 1/48 of a turn, where the distance
/// from the true curve stays far below the corner tolerance for the radii the
/// document admits; the tests measure it.
fn polar_curve(
    center: kurbo::Point,
    end_angle: f64,
    pieces: usize,
    radius: impl Fn(f64) -> f64,
    slope: impl Fn(f64) -> f64,
    cancel: &AtomicBool,
) -> Result<kurbo::BezPath, String> {
    let step = end_angle / pieces as f64;
    let tangent = |angle: f64| {
        let (sin, cos) = angle.sin_cos();
        let (r, dr) = (radius(angle), slope(angle));
        kurbo::Vec2::new(dr * cos - r * sin, -dr * sin - r * cos)
    };
    let mut path = kurbo::BezPath::new();
    let mut point = polar(center, radius(0.), 0.);
    let mut leaving = tangent(0.);
    path.move_to(point);
    for piece in 1..=pieces {
        if piece % 256 == 0 {
            checkpoint(cancel)?;
        }
        let angle = step * piece as f64;
        let next = polar(center, radius(angle), angle);
        let arriving = tangent(angle);
        path.curve_to(
            point + leaving * (step / 3.),
            next - arriving * (step / 3.),
            next,
        );
        (point, leaving) = (next, arriving);
    }
    Ok(path)
}

/// An open Archimedean spiral from `inner_radius` at angle zero outward to
/// `radius`, counter-clockwise on screen, in `turns` turns.
pub(super) fn spiral(
    source: &Document,
    object_id: u64,
    radius: f64,
    inner_radius: f64,
    turns: f64,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if !inner_radius.is_finite() || inner_radius < 0. || inner_radius >= radius {
        return Err("Spiral inner radius must be zero or more and smaller than the radius".into());
    }
    if !turns.is_finite() || turns <= 0. || turns > MAX_SPIRAL_TURNS {
        return Err("Spiral turns must be greater than 0 and at most 200".into());
    }
    let (proposal, center) = circle_center(source, object_id, radius, cancel)?;
    let end_angle = TAU * turns;
    let growth = (radius - inner_radius) / end_angle;
    let pieces = (turns * PIECES_PER_TURN).ceil().max(1.) as usize;
    let path = polar_curve(
        center,
        end_angle,
        pieces,
        |angle| inner_radius + growth * angle,
        |_| growth,
        cancel,
    )?;
    finish(proposal, object_id, path, cancel)
}

/// A closed rosette: `petals` lobes reaching `radius`, with valleys at
/// `inner_radius`. One petal points along the positive X axis.
pub(super) fn rosette(
    source: &Document,
    object_id: u64,
    radius: f64,
    inner_radius: f64,
    petals: u16,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if !inner_radius.is_finite() || inner_radius <= 0. || inner_radius >= radius {
        return Err("Rosette inner radius must be positive and smaller than the radius".into());
    }
    if !(2..=MAX_ROSETTE_PETALS).contains(&petals) {
        return Err("Rosette petals must lie between 2 and 256".into());
    }
    let (proposal, center) = circle_center(source, object_id, radius, cancel)?;
    let (mean, swing) = ((radius + inner_radius) * 0.5, (radius - inner_radius) * 0.5);
    let count = f64::from(petals);
    // The radius oscillates `petals` times per turn: keep the same number of
    // pieces per oscillation as a plain turn has.
    let pieces = usize::from(petals) * PIECES_PER_TURN as usize;
    let mut path = polar_curve(
        center,
        TAU,
        pieces,
        |angle| mean + swing * (count * angle).cos(),
        |angle| -swing * count * (count * angle).sin(),
        cancel,
    )?;
    // The contour ends exactly where it starts; do not keep trigonometric noise.
    let start = polar(center, radius, 0.);
    if let Some(kurbo::PathEl::CurveTo(_, _, end)) = path.elements_mut().last_mut() {
        *end = start;
    }
    path.close_path();
    finish(proposal, object_id, path, cancel)
}

/// A decorative gear: `teeth` straight-sided teeth with tips on `radius` and
/// roots on `inner_radius`. Tip and root each span three tenths of the pitch
/// and the flanks the rest. It is an ornament, not an involute profile: it
/// does not mesh. One tooth points along the positive X axis.
pub(super) fn gear(
    source: &Document,
    object_id: u64,
    radius: f64,
    inner_radius: f64,
    teeth: u16,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if !inner_radius.is_finite() || inner_radius <= 0. || inner_radius >= radius {
        return Err("Gear root radius must be positive and smaller than the radius".into());
    }
    if !(3..=MAX_GEAR_TEETH).contains(&teeth) {
        return Err("Gear teeth must lie between 3 and 512".into());
    }
    let (proposal, center) = circle_center(source, object_id, radius, cancel)?;
    let pitch = TAU / f64::from(teeth);
    let half_flat = GEAR_FLAT * pitch * 0.5;
    let mut path = kurbo::BezPath::new();
    for tooth in 0..teeth {
        checkpoint(cancel)?;
        let middle = f64::from(tooth) * pitch;
        let root = middle + pitch * 0.5;
        let corners = [
            polar(center, radius, middle - half_flat),
            polar(center, radius, middle + half_flat),
            polar(center, inner_radius, root - half_flat),
            polar(center, inner_radius, root + half_flat),
        ];
        for (index, corner) in corners.into_iter().enumerate() {
            if tooth == 0 && index == 0 {
                path.move_to(corner);
            } else {
                path.line_to(corner);
            }
        }
    }
    path.close_path();
    finish(proposal, object_id, path, cancel)
}

/// Largest step a star polygon of `sides` vertices admits: the chord must not
/// be a diameter, which would draw overlapping straight lines.
pub fn max_star_step(sides: u16) -> u16 {
    sides.saturating_sub(1) / 2
}

/// Join every `step`-th vertex of the generated regular polygon. When sides
/// and step share a divisor the result has that many separate closed contours.
pub(super) fn step_star(
    proposal: Proposal,
    object_id: u64,
    step: u16,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    let object = proposal
        .document
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    let mut vertices = Vec::new();
    for element in object.local_path().elements() {
        match *element {
            kurbo::PathEl::MoveTo(point) | kurbo::PathEl::LineTo(point) => vertices.push(point),
            kurbo::PathEl::ClosePath => {}
            _ => return Err("Polygon outline is not made of straight sides".into()),
        }
    }
    if vertices.len() > 1 && vertices.first() == vertices.last() {
        vertices.pop();
    }
    let count = vertices.len();
    let step = usize::from(step);
    if step < 2 || 2 * step >= count {
        return Err("Star step must be at least 2 and smaller than half the vertices".into());
    }
    let contours = gcd(count, step);
    let mut path = kurbo::BezPath::new();
    for first in 0..contours {
        checkpoint(cancel)?;
        path.move_to(vertices[first]);
        let mut index = (first + step) % count;
        while index != first {
            path.line_to(vertices[index]);
            index = (index + step) % count;
        }
        path.close_path();
    }
    finish(proposal, object_id, path, cancel)
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{propose, Parameters};
    use super::*;
    use crate::document::Geometry;
    use crate::drawing::{DrawingKind, DrawingSource};
    use crate::placement::AffinePlacement;
    use kurbo::{ParamCurve, Shape};

    fn flag() -> AtomicBool {
        AtomicBool::new(false)
    }
    /// A circle of diameter 40 centred at (30, 40), posed off-axis.
    fn circle() -> (Document, u64) {
        let mut source = Document::default();
        let id = source.add("Circle", Geometry::Ellipse, [10., 20.], [40., 40.]);
        source.objects[0].placement = AffinePlacement::new([0.8, 0.6, -0.6, 0.8, 3., -4.]).unwrap();
        (source, id)
    }
    const CENTER: kurbo::Point = kurbo::Point::new(30., 40.);

    #[test]
    fn sector_has_the_formula_area_exact_ends_and_refuses_impossible_angles() {
        let (source, id) = circle();
        let before = source.clone();
        let request = |start_degrees, sweep_degrees| {
            let parameters = Parameters::Sector {
                radius: 20.,
                start_degrees,
                sweep_degrees,
            };
            propose(&source, id, parameters, &flag())
        };
        for (start, sweep) in [(0., 90.), (30., 210.), (-45., 300.), (350., 1.)] {
            let proposal = request(start, sweep).unwrap();
            let object = &proposal.document.objects[0];
            assert_eq!(object.id, id);
            assert_eq!(object.placement, before.objects[0].placement);
            let path = object.local_path();
            let expected = 400. * sweep.to_radians() / 2.;
            let slack = 20. * sweep.to_radians() * CORNER_TOLERANCE_MM / 4. + 1e-9;
            assert!(
                (path.area().abs() - expected).abs() < slack,
                "{start} {sweep}"
            );
            // Centre, start of the arc and end of the arc are exact vertices.
            let elements = path.elements();
            let kurbo::PathEl::MoveTo(apex) = elements[0] else {
                panic!("apex")
            };
            let kurbo::PathEl::LineTo(first) = elements[1] else {
                panic!("first radius")
            };
            assert!((apex - CENTER).hypot() < 1e-9);
            let expected_first = polar(CENTER, 20., start.to_radians());
            assert!((first - expected_first).hypot() < 1e-9);
            assert!(matches!(elements.last(), Some(kurbo::PathEl::ClosePath)));
            proposal.document.validate().unwrap();
        }
        // A quarter from 0 degrees goes up on screen: its bounds are the top-right box.
        let quarter = request(0., 90.).unwrap().document.objects[0]
            .local_path()
            .bounding_box();
        for (actual, expected) in [
            (quarter.x0, 30.),
            (quarter.y0, 20.),
            (quarter.x1, 50.),
            (quarter.y1, 40.),
        ] {
            assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
        }
        for (start, sweep) in [
            (0., 0.),
            (0., 360.),
            (0., -10.),
            (0., f64::NAN),
            (361., 10.),
            (f64::INFINITY, 10.),
        ] {
            assert!(request(start, sweep).is_err(), "{start} {sweep}");
        }
        assert_eq!(source, before);
    }

    #[test]
    fn spiral_follows_the_archimedean_curve_between_exact_ends() {
        let (source, id) = circle();
        let before = source.clone();
        let request = |inner_radius, turns| {
            let parameters = Parameters::Spiral {
                radius: 20.,
                inner_radius,
                turns,
            };
            propose(&source, id, parameters, &flag())
        };
        for (inner, turns) in [(0., 3.), (5., 1.5), (2., 0.25), (0., 40.)] {
            let proposal = request(inner, turns).unwrap();
            let path = proposal.document.objects[0].local_path();
            assert!(!path
                .elements()
                .iter()
                .any(|element| matches!(element, kurbo::PathEl::ClosePath)));
            let segments = path.segments().collect::<Vec<_>>();
            let start = segments[0].start();
            let end = segments.last().unwrap().end();
            assert!((start - polar(CENTER, inner, 0.)).hypot() < 1e-9);
            assert!((end - polar(CENTER, 20., TAU * turns)).hypot() < 1e-9);
            // Every sampled point lies on r = inner + growth * angle.
            let growth = (20. - inner) / (TAU * turns);
            let span = TAU * turns / segments.len() as f64;
            for (index, segment) in segments.iter().enumerate() {
                for sample in 1..8 {
                    let point = segment.eval(f64::from(sample) / 8.);
                    let offset = point - CENTER;
                    let from = span * index as f64;
                    // Unwrap the angle inside this piece.
                    let mut angle = (-offset.y).atan2(offset.x).rem_euclid(TAU);
                    angle += TAU * ((from + span * 0.5 - angle) / TAU).round();
                    let expected = inner + growth * angle;
                    assert!(
                        (offset.hypot() - expected).abs() < CORNER_TOLERANCE_MM / 4.,
                        "{inner} {turns} piece {index}"
                    );
                }
            }
            proposal.document.validate().unwrap();
        }
        for (inner, turns) in [
            (20., 3.),
            (-1., 3.),
            (f64::NAN, 3.),
            (0., 0.),
            (0., -1.),
            (0., 200.5),
            (0., f64::NAN),
        ] {
            assert!(request(inner, turns).is_err(), "{inner} {turns}");
        }
        let cancelled = AtomicBool::new(true);
        let parameters = Parameters::Spiral {
            radius: 20.,
            inner_radius: 0.,
            turns: 3.,
        };
        assert!(propose(&source, id, parameters, &cancelled).is_err());
        assert_eq!(source, before);
    }

    #[test]
    fn gear_has_four_corners_per_tooth_on_both_radii_and_the_formula_area() {
        let (source, id) = circle();
        let request = |inner_radius, teeth| {
            let parameters = Parameters::Gear {
                radius: 20.,
                inner_radius,
                teeth,
            };
            propose(&source, id, parameters, &flag())
        };
        for (inner, teeth) in [(15., 12_u16), (5., 3), (19., 512), (10., 7)] {
            let proposal = request(inner, teeth).unwrap();
            let object = &proposal.document.objects[0];
            assert!(object.content_source.is_none());
            let path = object.local_path();
            assert!(matches!(
                path.elements().last(),
                Some(kurbo::PathEl::ClosePath)
            ));
            let corners: Vec<_> = path
                .elements()
                .iter()
                .filter_map(|element| match *element {
                    kurbo::PathEl::MoveTo(point) | kurbo::PathEl::LineTo(point) => Some(point),
                    _ => None,
                })
                .collect();
            assert_eq!(corners.len(), 4 * usize::from(teeth));
            for (index, corner) in corners.iter().enumerate() {
                let expected = if index % 4 < 2 { 20. } else { inner };
                assert!(((*corner - CENTER).hypot() - expected).abs() < 1e-9);
            }
            // Fan of triangles from the centre: tip, root and two flanks per tooth.
            let pitch = std::f64::consts::TAU / f64::from(teeth);
            let (flat, flank) = ((0.3 * pitch).sin(), (0.2 * pitch).sin());
            let expected = f64::from(teeth)
                * 0.5
                * (400. * flat + inner * inner * flat + 2. * 20. * inner * flank);
            assert!(
                (path.area().abs() - expected).abs() < 1e-6,
                "{inner} {teeth}: {} != {expected}",
                path.area().abs()
            );
            proposal.document.validate().unwrap();
        }
        let before = source.clone();
        for (inner, teeth) in [
            (0., 12_u16),
            (20., 12),
            (25., 12),
            (f64::NAN, 12),
            (10., 2),
            (10., 513),
        ] {
            assert!(request(inner, teeth).is_err(), "{inner} {teeth}");
        }
        let cancelled = AtomicBool::new(true);
        let parameters = Parameters::Gear {
            radius: 20.,
            inner_radius: 10.,
            teeth: 12,
        };
        assert!(propose(&source, id, parameters, &cancelled).is_err());
        assert_eq!(source, before);
    }

    #[test]
    fn rosette_is_closed_reaches_both_radii_and_has_the_formula_area() {
        let (source, id) = circle();
        let request = |inner_radius, petals| {
            let parameters = Parameters::Rosette {
                radius: 20.,
                inner_radius,
                petals,
            };
            propose(&source, id, parameters, &flag())
        };
        for (inner, petals) in [(10., 5_u16), (4., 2), (18., 12), (1., 64)] {
            let proposal = request(inner, petals).unwrap();
            let path = proposal.document.objects[0].local_path();
            assert!(matches!(
                path.elements().last(),
                Some(kurbo::PathEl::ClosePath)
            ));
            // Area of r = mean + swing cos(n angle): pi (mean^2 + swing^2 / 2).
            let (mean, swing) = ((20. + inner) / 2., (20. - inner) / 2.);
            let expected = std::f64::consts::PI * (mean * mean + swing * swing / 2.);
            assert!(
                (path.area().abs() - expected).abs() < 1e-3,
                "{inner} {petals}: {} != {expected}",
                path.area().abs()
            );
            let count = f64::from(petals);
            let (mut nearest, mut farthest) = (f64::INFINITY, 0_f64);
            for segment in path.segments() {
                for sample in 0..=8 {
                    let offset = segment.eval(f64::from(sample) / 8.) - CENTER;
                    let angle = (-offset.y).atan2(offset.x);
                    let expected = mean + swing * (count * angle).cos();
                    assert!((offset.hypot() - expected).abs() < CORNER_TOLERANCE_MM / 4.);
                    nearest = nearest.min(offset.hypot());
                    farthest = farthest.max(offset.hypot());
                }
            }
            assert!((farthest - 20.).abs() < 1e-9 && (nearest - inner).abs() < 1e-3);
            proposal.document.validate().unwrap();
        }
        for (inner, petals) in [
            (20., 5),
            (0., 5),
            (-1., 5),
            (f64::NAN, 5),
            (10., 1),
            (10., 257),
        ] {
            assert!(request(inner, petals).is_err(), "{inner} {petals}");
        }
    }

    fn polygon(sides: u16) -> (Document, u64) {
        let mut source = Document::default();
        let kind = DrawingKind::RegularPolygon { sides };
        let drawing = DrawingSource {
            kind,
            points: vec![[50., 50.], [60., 50.]],
            handles: Vec::new(),
            closed: true,
        };
        let evaluated = crate::drawing::evaluate_source(&drawing, &flag()).unwrap();
        let proposal = crate::commands::drawing::propose_generated(
            &source,
            kind,
            &evaluated,
            &crate::commands::drawing::DrawingTarget::Create {
                name: "Source".into(),
                location: source.active_page.into(),
                layer_id: source.active_layer_id(),
            },
            crate::commands::drawing::SourceFrame::BeforePlacement,
            &flag(),
        )
        .unwrap();
        source = proposal.document;
        let id = proposal.selection[0];
        (source, id)
    }

    #[test]
    fn step_star_joins_every_kth_vertex_and_splits_when_sides_and_step_share_a_divisor() {
        for (sides, step, contours) in [(5_u16, 2_u16, 1_usize), (7, 3, 1), (6, 2, 2), (9, 3, 3)] {
            let (source, id) = polygon(sides);
            let before = source.clone();
            let parameters = Parameters::StepStar {
                sides,
                side_length: None,
                step,
            };
            let proposal = propose(&source, id, parameters, &flag()).unwrap();
            assert_eq!(source, before);
            let object = proposal
                .document
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap();
            assert!(object.content_source.is_none());
            let path = object.local_path();
            let elements = path.elements();
            let starts = elements
                .iter()
                .filter(|element| matches!(element, kurbo::PathEl::MoveTo(_)))
                .count();
            let closes = elements
                .iter()
                .filter(|element| matches!(element, kurbo::PathEl::ClosePath))
                .count();
            assert_eq!((starts, closes), (contours, contours), "{sides}/{step}");
            let lines = elements
                .iter()
                .filter(|element| matches!(element, kurbo::PathEl::LineTo(_)))
                .count();
            assert_eq!(lines + starts, usize::from(sides));
            // Shoelace area of the star polygon on radius 10.
            let expected =
                f64::from(sides) / 2. * 100. * (TAU * f64::from(step) / f64::from(sides)).sin();
            assert!(
                (path.area().abs() - expected).abs() < 1e-9,
                "{sides}/{step}"
            );
            // Every vertex stays on the circle of the polygon.
            for element in elements {
                if let kurbo::PathEl::MoveTo(point) | kurbo::PathEl::LineTo(point) = *element {
                    assert!(((point - kurbo::Point::new(50., 50.)).hypot() - 10.).abs() < 1e-9);
                }
            }
            proposal.document.validate().unwrap();
        }
        assert_eq!(max_star_step(5), 2);
        assert_eq!(max_star_step(6), 2);
        assert_eq!(max_star_step(4), 1);
        for (sides, step) in [(5_u16, 1_u16), (5, 3), (6, 3), (4, 2), (5, 0)] {
            let (source, id) = polygon(sides);
            let parameters = Parameters::StepStar {
                sides,
                side_length: None,
                step,
            };
            assert!(
                propose(&source, id, parameters, &flag()).is_err(),
                "{sides}/{step}"
            );
        }
    }
}
