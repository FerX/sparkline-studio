//! Immutable live-parameter proposals; session lifetime and adoption belong to app.
use super::{drawing, Proposal};
use crate::{
    document::{ArtworkProcessingPolicy, ContentSource, Document, Geometry},
    drawing::{evaluate_source, DrawingKind},
};
use std::sync::atomic::{AtomicBool, Ordering};

mod variants;
pub use variants::{max_star_step, MAX_GEAR_TEETH, MAX_ROSETTE_PETALS, MAX_SPIRAL_TURNS};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Parameters {
    Rectangle {
        size: [f64; 2],
    },
    /// Corners in local order: top-left, top-right, bottom-right, bottom-left.
    RoundedRectangle {
        size: [f64; 2],
        radius: f64,
        corners: [bool; 4],
    },
    Circle {
        radius: f64,
    },
    /// A circle with a concentric circular hole; both radii in millimetres.
    Ring {
        radius: f64,
        inner_radius: f64,
    },
    Ellipse {
        axes: [f64; 2],
    },
    /// A pie slice of the circle; degrees, counter-clockwise on screen from +X.
    Sector {
        radius: f64,
        start_degrees: f64,
        sweep_degrees: f64,
    },
    /// An open Archimedean spiral from `inner_radius` out to `radius`.
    Spiral {
        radius: f64,
        inner_radius: f64,
        turns: f64,
    },
    /// A closed rosette of `petals` lobes between `inner_radius` and `radius`.
    Rosette {
        radius: f64,
        inner_radius: f64,
        petals: u16,
    },
    /// A decorative gear of `teeth` straight teeth between `inner_radius`
    /// (roots) and `radius` (tips).
    Gear {
        radius: f64,
        inner_radius: f64,
        teeth: u16,
    },
    Polygon {
        sides: u16,
        side_length: Option<f64>,
    },
    /// A star polygon joining every `step`-th vertex of the regular polygon.
    StepStar {
        sides: u16,
        side_length: Option<f64>,
        step: u16,
    },
    Star {
        tips: u16,
        inner_ratio: f64,
    },
    DualStar {
        pairs: u16,
        inner_ratio: f64,
        secondary_ratio: f64,
    },
    /// A regular polygon with every corner rounded by one radius.
    RoundedPolygon {
        sides: u16,
        side_length: Option<f64>,
        radius: f64,
    },
}

const CORNER_TOLERANCE_MM: f64 = 0.001;

/// Call from an immutable proposal worker, not a per-frame numeric-widget callback.
pub fn propose(
    source: &Document,
    object_id: u64,
    parameters: Parameters,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    checkpoint(cancel)?;
    let object = source
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    if object.processing_policy == ArtworkProcessingPolicy::ReferenceOnly
        || source
            .linked_artwork
            .iter()
            .any(|link| link.output_id == object_id)
    {
        return Err("Live parameters require independent editable artwork".into());
    }
    let size = match parameters {
        Parameters::Rectangle { size }
            if matches!(object.geometry, Geometry::Rectangle)
                && object.content_source.is_none() =>
        {
            size
        }
        Parameters::RoundedRectangle {
            size,
            radius,
            corners,
        } if matches!(object.geometry, Geometry::Rectangle) && object.content_source.is_none() => {
            return rounded_rectangle(source, object_id, size, radius, corners, cancel);
        }
        Parameters::Ellipse { axes }
            if matches!(object.geometry, Geometry::Ellipse) && object.content_source.is_none() =>
        {
            axes
        }
        Parameters::Circle { radius }
            if matches!(object.geometry, Geometry::Ellipse)
                && object.content_source.is_none()
                && object.size[0] == object.size[1] =>
        {
            [2. * radius; 2]
        }
        Parameters::Ring {
            radius,
            inner_radius,
        } if matches!(object.geometry, Geometry::Ellipse)
            && object.content_source.is_none()
            && object.size[0] == object.size[1] =>
        {
            return ring(source, object_id, radius, inner_radius, cancel);
        }
        Parameters::Sector { .. }
        | Parameters::Spiral { .. }
        | Parameters::Rosette { .. }
        | Parameters::Gear { .. }
            if !(matches!(object.geometry, Geometry::Ellipse)
                && object.content_source.is_none()
                && object.size[0] == object.size[1]) =>
        {
            return Err("Live parameters do not match the source shape".into());
        }
        Parameters::Sector {
            radius,
            start_degrees,
            sweep_degrees,
        } => {
            return variants::sector(
                source,
                object_id,
                radius,
                start_degrees,
                sweep_degrees,
                cancel,
            );
        }
        Parameters::Spiral {
            radius,
            inner_radius,
            turns,
        } => return variants::spiral(source, object_id, radius, inner_radius, turns, cancel),
        Parameters::Rosette {
            radius,
            inner_radius,
            petals,
        } => return variants::rosette(source, object_id, radius, inner_radius, petals, cancel),
        Parameters::Gear {
            radius,
            inner_radius,
            teeth,
        } => return variants::gear(source, object_id, radius, inner_radius, teeth, cancel),
        Parameters::StepStar {
            sides,
            side_length,
            step,
        } => {
            let proposal = generated(
                source,
                object_id,
                DrawingKind::RegularPolygon { sides },
                side_length,
                cancel,
            )?;
            return variants::step_star(proposal, object_id, step, cancel);
        }
        Parameters::Polygon { sides, side_length } => {
            return generated(
                source,
                object_id,
                DrawingKind::RegularPolygon { sides },
                side_length,
                cancel,
            )
        }
        Parameters::RoundedPolygon {
            sides,
            side_length,
            radius,
        } => {
            let proposal = generated(
                source,
                object_id,
                DrawingKind::RegularPolygon { sides },
                side_length,
                cancel,
            )?;
            return rounded_polygon(proposal, object_id, radius, cancel);
        }
        Parameters::Star { tips, inner_ratio } => {
            return generated(
                source,
                object_id,
                DrawingKind::Star { tips, inner_ratio },
                None,
                cancel,
            )
        }
        Parameters::DualStar {
            pairs,
            inner_ratio,
            secondary_ratio,
        } => {
            return generated(
                source,
                object_id,
                DrawingKind::DualStar {
                    pairs,
                    inner_ratio,
                    secondary_ratio,
                },
                None,
                cancel,
            )
        }
        _ => return Err("Live parameters do not match the source shape".into()),
    };
    resize_native(source, object_id, size, cancel)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Live parameter update cancelled".into())
    } else {
        Ok(())
    }
}
fn resize_native(
    source: &Document,
    object_id: u64,
    size: [f64; 2],
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if size.iter().any(|v| !v.is_finite() || *v <= 0.) {
        return Err("Shape dimensions must be finite and positive".into());
    }
    checkpoint(cancel)?;
    let mut document = source.clone();
    let object = document
        .objects
        .iter_mut()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    // Unchanged axes stay byte-identical, including sub-millimetre coordinates.
    for (axis, dimension) in size.into_iter().enumerate() {
        if object.size[axis] != dimension {
            let center = object.origin[axis] + object.size[axis] * 0.5;
            object.origin[axis] = center - dimension * 0.5;
            object.size[axis] = dimension;
        }
    }
    checkpoint(cancel)?;
    document.validate()?;
    checkpoint(cancel)?;
    Ok(Proposal {
        document,
        selection: vec![object_id],
    })
}
/// Largest radius the chosen corners admit: two rounded ends of one side share it.
pub fn max_corner_radius(size: [f64; 2], corners: [bool; 4]) -> f64 {
    let [top_left, top_right, bottom_right, bottom_left] = corners;
    let shared = |a: bool, b: bool, side: f64| if a && b { side * 0.5 } else { side };
    shared(top_left, top_right, size[0])
        .min(shared(bottom_left, bottom_right, size[0]))
        .min(shared(top_left, bottom_left, size[1]))
        .min(shared(top_right, bottom_right, size[1]))
}

/// Resize the native rectangle, then draw it with tangent quarter arcs at the
/// chosen corners. The arcs use the corner service's own emission, so the
/// result is an ordinary path whose fillets stay recognisable and editable.
fn rounded_rectangle(
    source: &Document,
    object_id: u64,
    size: [f64; 2],
    radius: f64,
    corners: [bool; 4],
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    let mut proposal = resize_native(source, object_id, size, cancel)?;
    if corners == [false; 4] {
        return Ok(proposal);
    }
    if !radius.is_finite() || radius <= 0. {
        return Err("Corner radius must be finite and positive".into());
    }
    if radius > max_corner_radius(size, corners) {
        return Err("Corner radius does not fit the rectangle sides".into());
    }
    let object = proposal
        .document
        .objects
        .iter_mut()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    let path = crate::geometry::rounded_rectangle_path(
        object.origin,
        object.size,
        radius,
        corners,
        CORNER_TOLERANCE_MM,
        || checkpoint(cancel),
    )?;
    super::replace_local_path(object, path)?;
    checkpoint(cancel)?;
    proposal.document.validate()?;
    checkpoint(cancel)?;
    Ok(proposal)
}
/// Resize the native circle, then replace it with one path of two closed
/// concentric contours wound in opposite directions, so the hole survives
/// either fill rule. Bounds, pose and identity stay those of the circle.
fn ring(
    source: &Document,
    object_id: u64,
    radius: f64,
    inner_radius: f64,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if !radius.is_finite() || radius <= 0. {
        return Err("Ring radius must be finite and positive".into());
    }
    if !inner_radius.is_finite() || inner_radius <= 0. || inner_radius >= radius {
        return Err("Ring inner radius must be positive and smaller than the outer radius".into());
    }
    let mut proposal = resize_native(source, object_id, [2. * radius; 2], cancel)?;
    let object = proposal
        .document
        .objects
        .iter_mut()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    let center = kurbo::Point::new(
        object.origin[0] + object.size[0] * 0.5,
        object.origin[1] + object.size[1] * 0.5,
    );
    let mut path = kurbo::BezPath::new();
    for (radius, sweep) in [
        (radius, std::f64::consts::TAU),
        (inner_radius, -std::f64::consts::TAU),
    ] {
        checkpoint(cancel)?;
        // Four quarter arcs between the exact axis points, so the bounds are
        // exactly the circle's and carry no trigonometric noise.
        let quarter = sweep / 4.;
        let axis_point = |turn: usize| {
            let (x, y) = [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)][turn % 4];
            let y = y * sweep.signum();
            kurbo::Point::new(center.x + radius * x, center.y + radius * y)
        };
        path.move_to(axis_point(0));
        for turn in 0..4 {
            let mut arc =
                kurbo::Arc::new(center, (radius, radius), quarter * turn as f64, quarter, 0.)
                    .append_iter(CORNER_TOLERANCE_MM / 4.)
                    .collect::<Vec<_>>();
            if let Some(kurbo::PathEl::CurveTo(_, _, end)) = arc.last_mut() {
                *end = axis_point(turn + 1);
            } else {
                return Err("Ring contour produced no curve".into());
            }
            path.extend(arc);
        }
        path.close_path();
    }
    super::replace_local_path(object, path)?;
    checkpoint(cancel)?;
    proposal.document.validate()?;
    checkpoint(cancel)?;
    Ok(proposal)
}
/// Largest radius every corner of a regular polygon admits: its apothem, where
/// neighbouring arcs meet at the middle of each side and the outline is a circle.
pub fn max_polygon_corner_radius(sides: u16, side_length: f64) -> f64 {
    side_length * 0.5 / (std::f64::consts::PI / f64::from(sides)).tan()
}

/// Replace every corner of the generated polygon with a tangent arc. The result
/// is an ordinary path: its drawing source no longer describes it and is dropped.
fn rounded_polygon(
    mut proposal: Proposal,
    object_id: u64,
    radius: f64,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    if !radius.is_finite() || radius <= 0. {
        return Err("Corner radius must be finite and positive".into());
    }
    let object = proposal
        .document
        .objects
        .iter_mut()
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
    if count < 3 {
        return Err("Polygon outline has fewer than three corners".into());
    }
    // Per corner: tangent points on the incoming and outgoing side, arc centre
    // and signed sweep.
    let mut turns = Vec::with_capacity(count);
    for index in 0..count {
        checkpoint(cancel)?;
        let vertex = vertices[index];
        let before = vertices[(index + count - 1) % count] - vertex;
        let after = vertices[(index + 1) % count] - vertex;
        let (to_before, to_after) = (before.normalize(), after.normalize());
        let half = 0.5 * to_before.dot(to_after).clamp(-1., 1.).acos();
        let reach = radius / half.tan();
        let turn = to_after.cross(to_before);
        if !reach.is_finite() || half.sin() <= 1e-9 || turn == 0. {
            return Err("Polygon corner cannot be rounded".into());
        }
        let center = vertex + (to_before + to_after).normalize() * (radius / half.sin());
        let sweep = (std::f64::consts::PI - 2. * half).copysign(turn);
        turns.push((
            vertex + to_before * reach,
            vertex + to_after * reach,
            center,
            sweep,
            reach,
        ));
    }
    for index in 0..count {
        let side = (vertices[(index + 1) % count] - vertices[index]).hypot();
        if turns[index].4 + turns[(index + 1) % count].4 > side * (1. + 1e-12) {
            return Err("Corner radius does not fit the polygon sides".into());
        }
    }
    let mut path = kurbo::BezPath::new();
    let mut current = turns[count - 1].1;
    path.move_to(current);
    for (entry, exit, center, sweep, _) in turns.iter().copied() {
        checkpoint(cancel)?;
        if (entry - current).hypot() > CORNER_TOLERANCE_MM * 1e-3 {
            path.line_to(entry);
            current = entry;
        }
        let start = (current - center).atan2();
        let mut arc = kurbo::Arc::new(center, (radius, radius), start, sweep, 0.)
            .append_iter(CORNER_TOLERANCE_MM / 4.)
            .collect::<Vec<_>>();
        if let Some(kurbo::PathEl::CurveTo(_, _, end)) = arc.last_mut() {
            *end = exit;
        } else {
            return Err("Corner arc produced no curve".into());
        }
        path.extend(arc);
        current = exit;
    }
    path.close_path();
    super::replace_local_path(object, path)?;
    object.content_source = None;
    checkpoint(cancel)?;
    proposal.document.validate()?;
    checkpoint(cancel)?;
    Ok(proposal)
}
fn generated(
    source: &Document,
    object_id: u64,
    kind: DrawingKind,
    side_length: Option<f64>,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    let object = source
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Live shape no longer exists")?;
    let Some(ContentSource::Drawing(original)) = &object.content_source else {
        return Err("Shape has no retained drawing parameters".into());
    };
    let compatible = matches!(
        (original.kind, kind),
        (
            DrawingKind::RegularPolygon { .. },
            DrawingKind::RegularPolygon { .. }
        ) | (DrawingKind::Star { .. }, DrawingKind::Star { .. })
            | (DrawingKind::DualStar { .. }, DrawingKind::DualStar { .. })
    );
    if !compatible {
        return Err("Live parameters do not match the source shape".into());
    }
    if original.kind == kind && side_length.is_none() {
        checkpoint(cancel)?;
        source.validate()?;
        let document = source.clone();
        checkpoint(cancel)?;
        return Ok(Proposal {
            document,
            selection: vec![object_id],
        });
    }
    let mut editable = (**original).clone();
    editable.kind = kind;
    if let Some(length) = side_length {
        crate::drawing::DrawingSession::new(crate::drawing::DrawingSettings::new(kind))
            .map_err(|e| e.to_string())?;
        if !length.is_finite() || length <= 0. {
            return Err("Polygon side length must be finite and positive".into());
        }
        let DrawingKind::RegularPolygon { sides } = kind else {
            return Err("Side length requires a regular polygon".into());
        };
        let center = kurbo::Point::new(editable.points[0][0], editable.points[0][1]);
        let endpoint = kurbo::Point::new(editable.points[1][0], editable.points[1][1]);
        let vector = endpoint - center;
        let old_radius = vector.hypot();
        let factor = 2. * (std::f64::consts::PI / f64::from(sides)).sin();
        if length != old_radius * factor {
            let point = center + vector * ((length / factor) / old_radius);
            editable.points[1] = [point.x, point.y];
        }
    }
    let evaluated = evaluate_source(&editable, cancel).map_err(|error| error.to_string())?;
    drawing::propose_generated(
        source,
        kind,
        &evaluated,
        &drawing::DrawingTarget::Update { object_id },
        drawing::SourceFrame::BeforePlacement,
        cancel,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{drawing::DrawingSource, placement::AffinePlacement};
    use kurbo::Shape;
    fn flag() -> AtomicBool {
        AtomicBool::new(false)
    }
    #[test]
    fn native_families_keep_analytic_geometry_center_pose_and_peer_identity() {
        for (geometry, parameters, expected) in [
            (
                Geometry::Rectangle,
                Parameters::Rectangle { size: [40., 10.] },
                [40., 10.],
            ),
            (
                Geometry::Ellipse,
                Parameters::Circle { radius: 4. },
                [8., 8.],
            ),
            (
                Geometry::Ellipse,
                Parameters::Ellipse { axes: [12., 28.] },
                [12., 28.],
            ),
        ] {
            let mut source = Document::default();
            let id = source.add("Target", geometry, [10., 20.], [20., 20.]);
            let peer = source.add("Peer", Geometry::Rectangle, [80., 50.], [9., 11.]);
            source
                .create_group(source.active_page, "Pair", &[id, peer])
                .unwrap();
            source.objects[0].placement =
                AffinePlacement::new([1.1, 0.3, 0.2, 0.7, 3., -4.]).unwrap();
            let before = source.clone();
            let proposal = propose(&source, id, parameters, &flag()).unwrap();
            let updated = &proposal.document.objects[0];
            assert_eq!(updated.size, expected);
            assert_eq!(updated.origin[0] + updated.size[0] * 0.5, 20.);
            assert_eq!(updated.origin[1] + updated.size[1] * 0.5, 30.);
            let mut restored = updated.clone();
            restored.origin = before.objects[0].origin;
            restored.size = before.objects[0].size;
            assert_eq!(restored, before.objects[0]);
            assert_eq!(proposal.document.objects[1], before.objects[1]);
            assert_eq!(proposal.document.groups, before.groups);
            assert_eq!(source, before);
            assert_eq!(proposal.selection, [id]);
        }
    }
    fn generated_fixture(kind: DrawingKind) -> (Document, u64) {
        let control = DrawingSource {
            kind,
            points: if matches!(kind, DrawingKind::Star { .. }) {
                vec![[20., 20.], [30., 20.], [20., 30.]]
            } else {
                vec![[20., 20.], [30., 20.]]
            },
            handles: vec![],
            closed: true,
        };
        let source = Document::default();
        let proposal = evaluate_source(&control, &flag()).unwrap();
        let output = drawing::propose_generated(
            &source,
            kind,
            &proposal,
            &drawing::DrawingTarget::Create {
                name: "Source".into(),
                location: source.active_page.into(),
                layer_id: source.active_layer_id(),
            },
            drawing::SourceFrame::BeforePlacement,
            &flag(),
        )
        .unwrap();
        let id = output.selection[0];
        (output.document, id)
    }
    #[test]
    fn polygon_update_retains_controls_and_has_independently_known_area() {
        let (mut source, id) = generated_fixture(DrawingKind::RegularPolygon { sides: 5 });
        source.objects[0].placement = AffinePlacement::new([0., 1., -1., 0., 4., 7.]).unwrap();
        let before = source.clone();
        let p = propose(
            &source,
            id,
            Parameters::Polygon {
                sides: 7,
                side_length: None,
            },
            &flag(),
        )
        .unwrap();
        let area = p.document.objects[0].path().area().abs();
        let expected = 0.5 * 7. * 100. * (std::f64::consts::TAU / 7.).sin();
        assert!((area - expected).abs() < 1e-10, "{area} != {expected}");
        let Some(ContentSource::Drawing(old)) = &source.objects[0].content_source else {
            panic!()
        };
        let Some(ContentSource::Drawing(new)) = &p.document.objects[0].content_source else {
            panic!()
        };
        assert_eq!(old.points, new.points);
        assert_eq!(new.kind, DrawingKind::RegularPolygon { sides: 7 });
        assert_eq!(p.document.objects[0].placement, source.objects[0].placement);
        assert_eq!(source, before);
    }
    #[test]
    fn rounded_polygon_rounds_every_corner_drops_its_source_and_respects_the_apothem() {
        use std::f64::consts::PI;
        for sides in [3_u16, 5, 8] {
            let (mut source, id) = generated_fixture(DrawingKind::RegularPolygon { sides });
            source.objects[0].placement = AffinePlacement::new([0., 1., -1., 0., 4., 7.]).unwrap();
            let before = source.clone();
            let n = f64::from(sides);
            let side = 20. * (PI / n).sin();
            let apothem = 10. * (PI / n).cos();
            assert!((max_polygon_corner_radius(sides, side) - apothem).abs() < 1e-12);
            let request = |radius| {
                propose(
                    &source,
                    id,
                    Parameters::RoundedPolygon {
                        sides,
                        side_length: Some(side),
                        radius,
                    },
                    &flag(),
                )
            };
            let sharp = 0.5 * n * 100. * (2. * PI / n).sin();
            // Each corner loses the kite between its tangent points less the arc sector.
            let lost = |radius: f64| n * radius * radius * ((PI / n).tan() - PI / n);
            let rounded = request(2.).unwrap();
            let object = &rounded.document.objects[0];
            assert!((object.local_path().area().abs() - (sharp - lost(2.))).abs() < 1e-3);
            assert!(object.content_source.is_none());
            assert_eq!(object.placement, before.objects[0].placement);
            let outer = before.objects[0]
                .local_path()
                .bounding_box()
                .inflate(1e-9, 1e-9);
            assert!(outer.union(object.local_path().bounding_box()) == outer);
            let read =
                crate::commands::path_corners::candidates(&object.local_path(), 0.001, &flag())
                    .unwrap();
            assert_eq!(read.len(), usize::from(sides));
            assert!(read
                .iter()
                .all(|corner| corner.radius_mm.is_some_and(|r| (r - 2.).abs() < 1e-6)));
            // At the apothem the sides vanish and the outline is the inscribed circle.
            let circle = request(apothem).unwrap();
            let area = circle.document.objects[0].local_path().area().abs();
            // Wide arcs stay within the emission tolerance along the whole outline.
            let bound = 2. * PI * apothem * CORNER_TOLERANCE_MM / 4.;
            assert!(
                (area - PI * apothem * apothem).abs() < bound,
                "{sides}: {area}"
            );
            assert!(request(apothem * 1.001).is_err());
            assert!(request(0.).is_err());
            assert!(request(f64::NAN).is_err());
            assert_eq!(source, before);
            rounded.document.validate().unwrap();
        }
    }
    #[test]
    fn star_update_preserves_affine_source_controls_and_roundtrips() {
        let (source, id) = generated_fixture(DrawingKind::Star {
            tips: 5,
            inner_ratio: 0.5,
        });
        let p = propose(
            &source,
            id,
            Parameters::Star {
                tips: 8,
                inner_ratio: 0.3,
            },
            &flag(),
        )
        .unwrap();
        let Some(ContentSource::Drawing(new)) = &p.document.objects[0].content_source else {
            panic!()
        };
        assert_eq!(new.points, vec![[20., 20.], [30., 20.], [20., 30.]]);
        assert_eq!(
            new.kind,
            DrawingKind::Star {
                tips: 8,
                inner_ratio: 0.3
            }
        );
        let bytes = serde_json::to_vec(&p.document).unwrap();
        let reopened: Document = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reopened, p.document);
        assert_eq!(reopened.objects[0].id, id);
    }
    #[test]
    fn invalid_wrong_family_cancelled_and_missing_target_never_mutate_source() {
        let mut source = Document::default();
        let id = source.add("Circle", Geometry::Ellipse, [0., 0.], [20., 20.]);
        let before = source.clone();
        for parameters in [
            Parameters::Circle { radius: f64::NAN },
            Parameters::Circle {
                radius: f64::INFINITY,
            },
            Parameters::Circle { radius: 0. },
            Parameters::Circle { radius: -2. },
            Parameters::Circle { radius: f64::MAX },
            Parameters::Rectangle { size: [4., 5.] },
            Parameters::Polygon {
                sides: 2,
                side_length: None,
            },
        ] {
            assert!(propose(&source, id, parameters, &flag()).is_err());
            assert_eq!(source, before);
        }
        assert!(propose(
            &source,
            id,
            Parameters::Circle { radius: 3. },
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(propose(&source, 999, Parameters::Circle { radius: 3. }, &flag()).is_err());
        assert_eq!(source, before);
        let (poly, pid) = generated_fixture(DrawingKind::RegularPolygon { sides: 5 });
        assert!(propose(
            &poly,
            pid,
            Parameters::Polygon {
                sides: 2,
                side_length: None
            },
            &flag()
        )
        .is_err());
        assert!(propose(
            &poly,
            pid,
            Parameters::Star {
                tips: 7,
                inner_ratio: 0.5
            },
            &flag()
        )
        .is_err());
    }
    #[test]
    fn unchanged_values_and_axes_remain_byte_identical_at_fractional_coordinates() {
        let mut source = Document::default();
        let id = source.add("Fractional", Geometry::Rectangle, [0.1, 0.1], [0.1, 0.1]);
        let unchanged = propose(
            &source,
            id,
            Parameters::Rectangle { size: [0.1, 0.1] },
            &flag(),
        )
        .unwrap();
        assert_eq!(
            unchanged.document, source,
            "a repeated parameter must not create phantom history"
        );
        let wider = propose(
            &source,
            id,
            Parameters::Rectangle { size: [0.3, 0.1] },
            &flag(),
        )
        .unwrap();
        assert_eq!(
            wider.document.objects[0].origin[1].to_bits(),
            source.objects[0].origin[1].to_bits()
        );
        assert_eq!(
            wider.document.objects[0].size[1].to_bits(),
            source.objects[0].size[1].to_bits()
        );
        for kind in [
            DrawingKind::RegularPolygon { sides: 5 },
            DrawingKind::Star {
                tips: 5,
                inner_ratio: 0.5,
            },
        ] {
            let (doc, id) = generated_fixture(kind);
            let parameters = match kind {
                DrawingKind::RegularPolygon { sides } => Parameters::Polygon {
                    sides,
                    side_length: None,
                },
                DrawingKind::Star { tips, inner_ratio } => Parameters::Star { tips, inner_ratio },
                _ => unreachable!(),
            };
            assert_eq!(
                propose(&doc, id, parameters, &flag()).unwrap().document,
                doc
            );
        }
    }

    #[test]
    fn rounded_rectangle_rounds_only_chosen_corners_and_keeps_bounds_and_pose() {
        let mut source = Document::default();
        let id = source.add("Target", Geometry::Rectangle, [10., 20.], [20., 20.]);
        source.objects[0].placement = AffinePlacement::new([0.8, 0.6, -0.6, 0.8, 3., -4.]).unwrap();
        let before = source.clone();
        let parameters = Parameters::RoundedRectangle {
            size: [40., 10.],
            radius: 3.,
            corners: [true, false, true, false],
        };
        let proposal = propose(&source, id, parameters, &flag()).unwrap();
        assert_eq!(source, before);
        let updated = &proposal.document.objects[0];
        assert_eq!(updated.placement, before.objects[0].placement);
        assert!(matches!(updated.geometry, Geometry::Path { .. }));
        let bounds = updated.local_path().bounding_box();
        for (actual, expected) in [
            (bounds.x0, 0.),
            (bounds.y0, 25.),
            (bounds.x1, 40.),
            (bounds.y1, 35.),
        ] {
            assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
        }
        // Two quarter discs of radius 3 are replaced by their inscribed arcs.
        let removed = 2. * (9. - std::f64::consts::PI * 9. / 4.);
        assert!((updated.local_path().area().abs() - (400. - removed)).abs() < 1e-3);
        let path = updated.local_path();
        let on_outline = |x: f64, y: f64| {
            path.segments().any(|segment| {
                use kurbo::ParamCurveNearest;
                segment.nearest(kurbo::Point::new(x, y), 1e-9).distance_sq < 1e-12
            })
        };
        assert!(!on_outline(0., 25.) && !on_outline(40., 35.));
        assert!(on_outline(40., 25.) && on_outline(0., 35.));
        proposal.document.validate().unwrap();
    }
    #[test]
    fn rounded_rectangle_admits_slots_rejects_oversized_radii_and_stays_editable() {
        let mut source = Document::default();
        let id = source.add("Target", Geometry::Rectangle, [10., 20.], [40., 10.]);
        let request = |radius, corners| {
            propose(
                &source,
                id,
                Parameters::RoundedRectangle {
                    size: [40., 10.],
                    radius,
                    corners,
                },
                &flag(),
            )
        };
        assert_eq!(max_corner_radius([40., 10.], [true; 4]), 5.);
        assert_eq!(
            max_corner_radius([40., 10.], [true, false, false, false]),
            10.
        );
        // The exact half is a slot: its short sides are two joined quarter arcs.
        let slot = request(5., [true; 4]).unwrap();
        let outline = slot.document.objects[0].local_path();
        assert!((outline.area().abs() - (300. + std::f64::consts::PI * 25.)).abs() < 1e-3);
        assert_eq!(outline.bounding_box(), kurbo::Rect::new(10., 20., 50., 30.));
        assert!(request(5.01, [true; 4]).is_err());
        assert!(request(10., [true, false, false, false]).is_ok());
        assert!(request(10.01, [true, false, false, false]).is_err());
        // Every arc of an ordinary rounding is read back as a native fillet.
        let rounded = request(2., [true, true, false, true]).unwrap();
        let path = rounded.document.objects[0].local_path();
        let read = crate::commands::path_corners::candidates(&path, 0.001, &flag()).unwrap();
        let radii = read
            .iter()
            .filter_map(|candidate| candidate.radius_mm)
            .collect::<Vec<_>>();
        assert_eq!(radii.len(), 3);
        assert!(radii.iter().all(|radius| (radius - 2.).abs() < 1e-6));
        assert_eq!(read.len(), 4);
        assert!(request(0., [true; 4]).is_err());
        assert!(request(f64::NAN, [true; 4]).is_err());
        let sharp = request(3., [false; 4]).unwrap();
        assert!(matches!(
            sharp.document.objects[0].geometry,
            Geometry::Rectangle
        ));
        let cancelled = AtomicBool::new(true);
        assert!(propose(
            &source,
            id,
            Parameters::RoundedRectangle {
                size: [40., 10.],
                radius: 2.,
                corners: [true; 4],
            },
            &cancelled,
        )
        .is_err());
    }
    #[test]
    fn capsule_of_a_square_is_a_circle_of_four_arcs() {
        let mut source = Document::default();
        let id = source.add("Target", Geometry::Rectangle, [0., 0.], [12., 12.]);
        let parameters = Parameters::RoundedRectangle {
            size: [12., 12.],
            radius: 6.,
            corners: [true; 4],
        };
        let proposal = propose(&source, id, parameters, &flag()).unwrap();
        let outline = proposal.document.objects[0].local_path();
        assert!((outline.area().abs() - std::f64::consts::PI * 36.).abs() < 1e-3);
        assert_eq!(outline.bounding_box(), kurbo::Rect::new(0., 0., 12., 12.));
        assert!(!outline
            .elements()
            .iter()
            .any(|element| matches!(element, kurbo::PathEl::LineTo(_))));
    }
    #[test]
    fn ring_is_two_opposite_closed_contours_with_the_circle_bounds_and_pose() {
        let mut source = Document::default();
        let id = source.add("Target", Geometry::Ellipse, [10., 20.], [20., 20.]);
        source.objects[0].placement = AffinePlacement::new([0.8, 0.6, -0.6, 0.8, 3., -4.]).unwrap();
        let before = source.clone();
        let request = |radius, inner_radius| {
            propose(
                &source,
                id,
                Parameters::Ring {
                    radius,
                    inner_radius,
                },
                &flag(),
            )
        };
        let proposal = request(15., 6.).unwrap();
        assert_eq!(source, before);
        assert_eq!(proposal.selection, vec![id]);
        let updated = &proposal.document.objects[0];
        assert_eq!(updated.id, id);
        assert_eq!(updated.placement, before.objects[0].placement);
        let path = updated.local_path();
        // The centre stays at (20, 30); the bounds are those of the outer circle.
        let bounds = path.bounding_box();
        for (actual, expected) in [
            (bounds.x0, 5.),
            (bounds.y0, 15.),
            (bounds.x1, 35.),
            (bounds.y1, 45.),
        ] {
            assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
        }
        // Signed areas of opposite contours subtract: what remains is the band.
        // An arc may sit off its circle by the emission tolerance along its length.
        let slack = |radius: f64| std::f64::consts::TAU * radius * CORNER_TOLERANCE_MM / 4.;
        let band = std::f64::consts::PI * (225. - 36.);
        assert!((path.area().abs() - band).abs() < slack(15.) + slack(6.));
        let elements = path.elements();
        let starts = elements
            .iter()
            .filter(|element| matches!(element, kurbo::PathEl::MoveTo(_)))
            .count();
        let closes = elements
            .iter()
            .filter(|element| matches!(element, kurbo::PathEl::ClosePath))
            .count();
        assert_eq!((starts, closes), (2, 2));
        let split = elements
            .iter()
            .rposition(|element| matches!(element, kurbo::PathEl::MoveTo(_)))
            .unwrap();
        let outer = kurbo::BezPath::from_vec(elements[..split].to_vec());
        let inner = kurbo::BezPath::from_vec(elements[split..].to_vec());
        assert!(outer.area() * inner.area() < 0.);
        assert!((outer.area().abs() - std::f64::consts::PI * 225.).abs() < slack(15.));
        assert!((inner.area().abs() - std::f64::consts::PI * 36.).abs() < slack(6.));
        // Every point of each contour lies on its circle within the emission tolerance.
        for (contour, radius) in [(&outer, 15.), (&inner, 6.)] {
            for segment in contour.segments() {
                use kurbo::ParamCurve;
                for step in 0..=8 {
                    let point = segment.eval(f64::from(step) / 8.);
                    let distance = (point - kurbo::Point::new(20., 30.)).hypot();
                    assert!((distance - radius).abs() < CORNER_TOLERANCE_MM);
                }
            }
        }
        proposal.document.validate().unwrap();
        for (radius, inner_radius) in [
            (15., 15.),
            (15., 16.),
            (15., 0.),
            (15., -1.),
            (15., f64::NAN),
            (0., 0.),
            (f64::NAN, 1.),
        ] {
            assert!(request(radius, inner_radius).is_err());
        }
        assert_eq!(source, before);
        let cancelled = AtomicBool::new(true);
        let parameters = Parameters::Ring {
            radius: 15.,
            inner_radius: 6.,
        };
        assert!(propose(&source, id, parameters, &cancelled).is_err());
        // An ellipse or a rectangle is not a circle: the ring does not apply.
        let mut other = Document::default();
        let ellipse = other.add("Ellipse", Geometry::Ellipse, [0., 0.], [20., 10.]);
        let rectangle = other.add("Rectangle", Geometry::Rectangle, [0., 0.], [20., 20.]);
        assert!(propose(&other, ellipse, parameters, &flag()).is_err());
        assert!(propose(&other, rectangle, parameters, &flag()).is_err());
    }
}
