//! Source-addressed individual corners. Existing fillets require verified circular controls.
use crate::corner_rounding::{self, CornerId, CornerSupport};
use kurbo::{BezPath, PathEl, PathSeg, Point, Vec2};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Sharp {
        subpath: usize,
        incoming_element: usize,
        outgoing_element: usize,
    },
    Rounded {
        first_element: usize,
        last_element: usize,
    },
}
#[derive(Serialize)]
pub struct Candidate {
    pub target: Target,
    pub position_mm: [f64; 2],
    pub radius_mm: Option<f64>,
}
struct Fillet {
    first: usize,
    last: usize,
    previous: usize,
    next: usize,
    moveto: usize,
    previous_start: Point,
    next_end: Point,
    corner: Point,
    radius: f64,
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Corner edit cancelled".into())
    } else {
        Ok(())
    }
}
fn native_id(target: &Target) -> Option<CornerId> {
    match target {
        Target::Sharp {
            subpath,
            incoming_element,
            outgoing_element,
        } => Some(CornerId {
            source_index: 0,
            subpath_index: *subpath,
            incoming_element: *incoming_element,
            outgoing_element: *outgoing_element,
        }),
        _ => None,
    }
}
pub fn candidates(
    path: &BezPath,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<Vec<Candidate>, String> {
    let rounded = fillets(path, tolerance, cancel)?;
    let smooth_elements: BTreeSet<_> = rounded.iter().flat_map(|f| f.first..=f.last).collect();
    let seam_exits: BTreeSet<_> = rounded
        .iter()
        .filter(|f| f.next < f.first)
        .map(|f| f.next)
        .collect();
    let mut result = corner_rounding::candidates(std::slice::from_ref(path), tolerance, cancel)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|c| c.support == CornerSupport::Supported)
        .filter(|c| {
            // Verified tangent arc joins are not new sharp corners. Native
            // emission can leave a microscopic closing segment at the seam.
            !(smooth_elements.contains(&c.id.incoming_element)
                || smooth_elements.contains(&c.id.outgoing_element)
                || (seam_exits.contains(&c.id.outgoing_element)
                    && matches!(
                        path.elements().get(c.id.incoming_element),
                        Some(PathEl::ClosePath)
                    )))
        })
        .map(|c| Candidate {
            target: Target::Sharp {
                subpath: c.id.subpath_index,
                incoming_element: c.id.incoming_element,
                outgoing_element: c.id.outgoing_element,
            },
            position_mm: [c.point.x, c.point.y],
            radius_mm: None,
        })
        .collect::<Vec<_>>();
    for f in rounded {
        result.push(Candidate {
            target: Target::Rounded {
                first_element: f.first,
                last_element: f.last,
            },
            position_mm: [f.corner.x, f.corner.y],
            radius_mm: Some(f.radius),
        });
    }
    Ok(result)
}
pub fn propose(
    path: &BezPath,
    target: &Target,
    radius: f64,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<BezPath, String> {
    check(cancel)?;
    if let Some(id) = native_id(target) {
        if !candidates(path, tolerance, cancel)?
            .iter()
            .any(|candidate| &candidate.target == target)
        {
            return Err(
                "Selected corner is not an editable sharp corner; read fresh corners".into(),
            );
        }
        return corner_rounding::propose(
            std::slice::from_ref(path),
            &BTreeSet::from([id]),
            radius,
            tolerance,
            cancel,
        )
        .map(|p| p.paths[0].clone())
        .map_err(|e| e.to_string());
    }
    let Target::Rounded {
        first_element,
        last_element,
    } = target
    else {
        unreachable!()
    };
    // Native admission validates finite radius/tolerance and path topology below.
    let f = fillets(path, tolerance, cancel)?
        .into_iter()
        .find(|f| f.first == *first_element && f.last == *last_element)
        .ok_or(
            "Selected curve is not a verified circular line-to-line fillet; read fresh corners",
        )?;
    let mut fragment = BezPath::new();
    fragment.move_to(f.previous_start);
    fragment.line_to(f.corner);
    fragment.line_to(f.next_end);
    let candidate = corner_rounding::candidates(std::slice::from_ref(&fragment), tolerance, cancel)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|c| c.support == CornerSupport::Supported)
        .ok_or("No supported corner between the adjacent edges")?;
    let prepared = corner_rounding::propose(
        &[fragment],
        &BTreeSet::from([candidate.id]),
        radius,
        tolerance,
        cancel,
    )
    .map_err(|e| e.to_string())?;
    let replacement = prepared.paths[0].elements();
    if replacement.len() < 4 {
        return Err("Native fillet produced an invalid replacement".into());
    }
    let entry = replacement[1].end_point().ok_or("Missing fillet entry")?;
    let exit = replacement[replacement.len() - 2]
        .end_point()
        .ok_or("Missing fillet exit")?;
    let arc = &replacement[2..replacement.len() - 1];
    if !arc.iter().all(|el| matches!(el, PathEl::CurveTo(..))) {
        return Err("Native fillet did not produce cubic arc controls".into());
    }
    let mut result = BezPath::new();
    for (index, original) in path.elements().iter().enumerate() {
        check(cancel)?;
        if index == f.first {
            for el in arc {
                result.push(*el);
            }
        }
        if (f.first..=f.last).contains(&index) {
            continue;
        }
        let el = if index == f.previous && matches!(original, PathEl::LineTo(_)) {
            PathEl::LineTo(entry)
        } else if index == f.moveto && f.previous > f.first {
            // The incoming edge is the closing segment.
            PathEl::MoveTo(entry)
        } else if index == f.moveto && f.next < f.first {
            // The outgoing edge is the first segment after the closure seam.
            PathEl::MoveTo(exit)
        } else {
            *original
        };
        result.push(el);
    }
    // Validate native topology without altering untouched segments.
    corner_rounding::candidates(std::slice::from_ref(&result), tolerance, cancel)
        .map_err(|e| e.to_string())?;
    crate::path_contacts::validate_equivalent_compound(
        std::slice::from_ref(path),
        std::slice::from_ref(&result),
        tolerance,
        cancel,
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
}
#[derive(Clone)]
struct Segment {
    element: usize,
    path: PathSeg,
}
fn fillets(path: &BezPath, tolerance: f64, cancel: &AtomicBool) -> Result<Vec<Fillet>, String> {
    if !tolerance.is_finite() || !(1e-9..=1.).contains(&tolerance) {
        return Err("Invalid corner tolerance".into());
    }
    if path.elements().len() > 100_000 {
        return Err("Corner source exceeds native element admission".into());
    }
    let mut result = Vec::new();
    let mut pieces = Vec::new();
    let mut moveto = 0;
    let mut first = Point::ZERO;
    let mut current = first;
    for (index, el) in path.elements().iter().enumerate() {
        check(cancel)?;
        match *el {
            PathEl::MoveTo(p) => {
                inspect(&pieces, false, moveto, tolerance, &mut result, cancel)?;
                pieces.clear();
                moveto = index;
                first = p;
                current = p;
            }
            PathEl::LineTo(p) => {
                pieces.push(Segment {
                    element: index,
                    path: PathSeg::Line(kurbo::Line::new(current, p)),
                });
                current = p;
            }
            PathEl::QuadTo(a, p) => {
                pieces.push(Segment {
                    element: index,
                    path: PathSeg::Quad(kurbo::QuadBez::new(current, a, p)),
                });
                current = p;
            }
            PathEl::CurveTo(a, b, p) => {
                pieces.push(Segment {
                    element: index,
                    path: PathSeg::Cubic(kurbo::CubicBez::new(current, a, b, p)),
                });
                current = p;
            }
            PathEl::ClosePath => {
                if current.distance(first) > tolerance {
                    pieces.push(Segment {
                        element: index,
                        path: PathSeg::Line(kurbo::Line::new(current, first)),
                    });
                }
                inspect(&pieces, true, moveto, tolerance, &mut result, cancel)?;
                pieces.clear();
                current = first;
            }
        }
    }
    inspect(&pieces, false, moveto, tolerance, &mut result, cancel)?;
    Ok(result)
}
fn inspect(
    pieces: &[Segment],
    closed: bool,
    moveto: usize,
    tolerance: f64,
    result: &mut Vec<Fillet>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut index = 0;
    while index < pieces.len() {
        check(cancel)?;
        if !matches!(pieces[index].path, PathSeg::Cubic(_)) {
            index += 1;
            continue;
        }
        let start = index;
        while index < pieces.len() && matches!(pieces[index].path, PathSeg::Cubic(_)) {
            index += 1;
        }
        let end = index - 1;
        if !closed && (start == 0 || end + 1 == pieces.len()) {
            continue;
        }
        let previous = (start + pieces.len() - 1) % pieces.len();
        let next = (end + 1) % pieces.len();
        let (PathSeg::Line(before), PathSeg::Line(after), PathSeg::Cubic(a), PathSeg::Cubic(b)) = (
            pieces[previous].path,
            pieces[next].path,
            pieces[start].path,
            pieces[end].path,
        ) else {
            continue;
        };
        let incoming = a.p1 - a.p0;
        let outgoing = b.p3 - b.p2;
        if incoming.hypot() <= tolerance || outgoing.hypot() <= tolerance {
            continue;
        }
        let incoming = incoming.normalize();
        let outgoing = outgoing.normalize();
        let cross = incoming.cross(outgoing);
        if cross.abs() < 1e-8 {
            continue;
        }
        let delta = b.p3 - a.p0;
        let t = delta.cross(outgoing) / cross;
        let u = delta.cross(incoming) / cross;
        if t <= tolerance || u >= -tolerance || (t + u).abs() > tolerance {
            continue;
        }
        let corner = a.p0 + incoming * t;
        let sweep = cross.atan2(incoming.dot(outgoing));
        let radius = t / (sweep.abs() / 2.).tan();
        if !radius.is_finite() || radius <= tolerance {
            continue;
        }
        let aligned = |vector: Vec2, unit: Vec2| {
            vector.hypot() <= tolerance
                || (vector.cross(unit).abs() <= tolerance && vector.dot(unit) > 0.)
        };
        if !aligned(before.p1 - before.p0, incoming) || !aligned(after.p1 - after.p0, outgoing) {
            continue;
        }
        let normal = Vec2::new(-incoming.y, incoming.x) * cross.signum();
        let center = a.p0 + normal * radius;
        if ((b.p3 - center).hypot() - radius).abs() > tolerance {
            continue;
        }
        // Verify each stored cubic against its own circular span. Native arc
        // subdivision depends on the creation tolerance, which is not retained
        // in flattened paths; re-tessellating at the read tolerance is invalid.
        let mut total_sweep = 0.;
        let matches = pieces[start..=end].iter().all(|segment| {
            let PathSeg::Cubic(c) = segment.path else {
                return false;
            };
            let from = c.p0 - center;
            let to = c.p3 - center;
            if (from.hypot() - radius).abs() > tolerance || (to.hypot() - radius).abs() > tolerance
            {
                return false;
            }
            let angle = from.cross(to).atan2(from.dot(to));
            if angle.signum() != sweep.signum() || angle.abs() > std::f64::consts::FRAC_PI_2 + 1e-8
            {
                return false;
            }
            total_sweep += angle;
            let arm = (4. / 3.) * (angle / 4.).tan();
            let p1 = c.p0 + Vec2::new(-from.y, from.x) * arm;
            let p2 = c.p3 - Vec2::new(-to.y, to.x) * arm;
            p1.distance(c.p1) <= tolerance && p2.distance(c.p2) <= tolerance
        }) && (total_sweep - sweep).abs() * radius <= tolerance;
        if matches {
            result.push(Fillet {
                first: pieces[start].element,
                last: pieces[end].element,
                previous: pieces[previous].element,
                next: pieces[next].element,
                moveto,
                previous_start: before.p0,
                next_end: after.p1,
                corner,
                radius,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Affine, Shape};
    fn rounded(path: &BezPath) -> BezPath {
        let cancel = AtomicBool::new(false);
        let ids = corner_rounding::candidates(std::slice::from_ref(path), 0.001, &cancel)
            .unwrap()
            .into_iter()
            .filter(|c| c.support == CornerSupport::Supported)
            .map(|c| c.id)
            .collect();
        corner_rounding::propose(std::slice::from_ref(path), &ids, 5., 0.001, &cancel)
            .unwrap()
            .paths
            .remove(0)
    }
    #[test]
    fn native_creation_tolerances_remain_addressable_after_placement() {
        let cancel = AtomicBool::new(false);
        for creation_tolerance in [0.001, 0.01, 0.05] {
            let source = kurbo::Rect::new(0., 0., 30., 20.).to_path(0.001);
            let ids = corner_rounding::candidates(
                std::slice::from_ref(&source),
                creation_tolerance,
                &cancel,
            )
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
            let path = corner_rounding::propose(
                std::slice::from_ref(&source),
                &ids,
                5.,
                creation_tolerance,
                &cancel,
            )
            .unwrap()
            .paths
            .remove(0);
            let path = Affine::translate((84.0452575683554, 80.)) * path;
            let corners = candidates(&path, 0.001, &cancel).unwrap();
            assert_eq!(corners.len(), 4, "Creation tolerance {creation_tolerance}");
            for corner in &corners {
                assert!((corner.radius_mm.unwrap() - 5.).abs() < 1e-8);
                let changed = propose(&path, &corner.target, 2., 0.001, &cancel).unwrap();
                let after = candidates(&changed, 0.001, &cancel).unwrap();
                assert_eq!(
                    after
                        .iter()
                        .filter(|c| c.radius_mm.is_some_and(|r| (r - 2.).abs() < 1e-8))
                        .count(),
                    1
                );
                assert_eq!(
                    after
                        .iter()
                        .filter(|c| c.radius_mm.is_some_and(|r| (r - 5.).abs() < 1e-8))
                        .count(),
                    3
                );
            }
        }
    }
    #[test]
    fn increasing_radius_cannot_intersect_an_existing_hole() {
        let cancel = AtomicBool::new(false);
        let mut path = rounded(&kurbo::Rect::new(10., 20., 50., 50.).to_path(0.001));
        let hole = kurbo::Circle::new((46., 24.), 1.).to_path(0.001);
        for element in hole.elements() {
            path.push(*element);
        }
        crate::path_contacts::validate_equivalent_compound(
            std::slice::from_ref(&path),
            std::slice::from_ref(&path),
            0.001,
            &cancel,
        )
        .unwrap();
        let target = candidates(&path, 0.001, &cancel)
            .unwrap()
            .into_iter()
            .find(|c| {
                (c.position_mm[0] - 50.).abs() < 1e-8 && (c.position_mm[1] - 20.).abs() < 1e-8
            })
            .unwrap()
            .target;
        assert!(propose(&path, &target, 12., 0.001, &cancel).is_err());
    }
    #[test]
    fn each_existing_fillet_changes_five_to_two_preserving_other_curves_and_seam() {
        let cancel = AtomicBool::new(false);
        let forward = kurbo::Rect::new(10., 20., 50., 50.).to_path(0.001);
        let mut reverse = BezPath::new();
        reverse.move_to((10., 20.));
        reverse.line_to((10., 50.));
        reverse.line_to((50., 50.));
        reverse.line_to((50., 20.));
        reverse.close_path();
        for source in [forward, reverse] {
            for pose in [Affine::IDENTITY, Affine::rotate(0.37)] {
                // A native rounded source subsequently rotated by ordinary placement.
                let path = pose * rounded(&source);
                let found = candidates(&path, 0.001, &cancel).unwrap();
                assert_eq!(
                    found.len(),
                    4,
                    "{} path={:?}",
                    serde_json::to_string(&found).unwrap(),
                    path
                );
                assert!(found
                    .iter()
                    .all(|c| (c.radius_mm.unwrap() - 5.).abs() < 1e-8));
                for candidate in found {
                    let Target::Rounded {
                        first_element,
                        last_element,
                    } = candidate.target
                    else {
                        panic!("Expected rounded corners")
                    };
                    let changed = propose(
                        &path,
                        &Target::Rounded {
                            first_element,
                            last_element,
                        },
                        2.,
                        0.001,
                        &cancel,
                    )
                    .unwrap();
                    let after = candidates(&changed, 0.001, &cancel).unwrap();
                    assert_eq!(after.len(), 4);
                    assert_eq!(
                        after
                            .iter()
                            .filter(|c| (c.radius_mm.unwrap() - 2.).abs() < 1e-8)
                            .count(),
                        1
                    );
                    assert_eq!(
                        after
                            .iter()
                            .filter(|c| (c.radius_mm.unwrap() - 5.).abs() < 1e-8)
                            .count(),
                        3
                    );
                    for (index, el) in path.elements().iter().enumerate() {
                        if matches!(el, PathEl::CurveTo(..))
                            && !(first_element..=last_element).contains(&index)
                        {
                            assert!(
                                changed.elements().contains(el),
                                "Untouched cubic controls changed"
                            );
                        }
                    }
                    assert!(propose(
                        &path,
                        &Target::Rounded {
                            first_element,
                            last_element
                        },
                        100.,
                        0.001,
                        &cancel
                    )
                    .is_err());
                    assert!(propose(
                        &path,
                        &Target::Rounded {
                            first_element,
                            last_element
                        },
                        2.,
                        0.001,
                        &AtomicBool::new(true)
                    )
                    .is_err());
                }
            }
        }
    }
    #[test]
    fn sharp_single_corner_and_arbitrary_curve_rejection() {
        let cancel = AtomicBool::new(false);
        let original = kurbo::Rect::new(10., 20., 50., 50.).to_path(0.001);
        let corners = candidates(&original, 0.001, &cancel).unwrap();
        let target = &corners
            .iter()
            .find(|c| c.position_mm == [10., 20.])
            .unwrap()
            .target;
        let result = propose(&original, target, 2., 0.001, &cancel).unwrap();
        assert!(
            result
                .elements()
                .iter()
                .filter(|el| matches!(el, PathEl::CurveTo(..)))
                .count()
                > 0
        );
        let after = candidates(&result, 0.001, &cancel).unwrap();
        assert_eq!(after.len(), 4);
        assert_eq!(after.iter().filter(|c| c.radius_mm.is_some()).count(), 1);
        let mut distorted = result.elements().to_vec();
        let index = distorted
            .iter()
            .position(|el| matches!(el, PathEl::CurveTo(..)))
            .unwrap();
        if let PathEl::CurveTo(a, _, _) = &mut distorted[index] {
            a.x += 0.7;
        }
        assert!(propose(
            &BezPath::from_vec(distorted),
            &Target::Rounded {
                first_element: index,
                last_element: index
            },
            3.,
            0.001,
            &cancel
        )
        .is_err());
    }
}
