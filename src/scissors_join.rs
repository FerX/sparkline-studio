//! Conservative endpoint auto-joining for continuous scissors publication.
//!
//! Three approaches were considered. Reusing `path_editing::join_paths` would
//! inherit its permissive nearest-match chaining and branch errors. Boolean
//! union or tessellation would lose source Bézier pieces and is inappropriate
//! for an editing operation. This module therefore uses a bounded endpoint
//! graph and accepts only reciprocal, unique degree-two connections, matching
//! the legacy scissors rule while leaving ambiguous branches separate.

use kurbo::{BezPath, ParamCurve, ParamCurveNearest, PathEl, Point, Shape};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_PARTS: usize = 1_000;
const MAX_SEGMENTS: usize = 4_096;
const MAX_WORK: usize = 20_000_000;

#[derive(Clone, Debug)]
pub struct JoinPart {
    pub path: BezPath,
    pub seed: bool,
}

#[derive(Clone, Debug)]
pub struct JoinedPart {
    pub indices: Vec<usize>,
    pub path: BezPath,
}

#[derive(Clone, Copy)]
struct End {
    part: usize,
    side: usize,
    point: Point,
}

/// Join unambiguous reciprocal open endpoints without flattening source curves.
pub fn auto_join(
    parts: &[JoinPart],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<JoinedPart>, String> {
    if !tolerance_mm.is_finite() || tolerance_mm <= 0.0 || tolerance_mm > 1.0 {
        return Err("Scissors join tolerance must be finite and between 0 and 1 mm".into());
    }
    if parts.is_empty() || parts.len() > MAX_PARTS {
        return Err("Scissors auto-join requires between 1 and 1,000 paths".into());
    }
    check_cancel(cancel)?;

    let mut segments = Vec::with_capacity(parts.len());
    let mut ends = Vec::with_capacity(parts.len() * 2);
    let mut total_segments = 0usize;
    let mut work = 0usize;
    for (index, part) in parts.iter().enumerate() {
        validate_path(&part.path)?;
        for old in &parts[..index] {
            bounded_step(&mut work, cancel)?;
            if old.path == part.path {
                return Err("Scissors auto-join contains duplicate input paths".into());
            }
        }
        let current = part.path.segments().collect::<Vec<_>>();
        total_segments = total_segments
            .checked_add(current.len())
            .ok_or("Scissors auto-join segment budget overflow")?;
        if total_segments > MAX_SEGMENTS {
            return Err("Scissors auto-join supports at most 4,096 segments".into());
        }
        if !is_closed(&part.path) {
            ends.push(End {
                part: index,
                side: 0,
                point: current[0].start(),
            });
            ends.push(End {
                part: index,
                side: 1,
                point: current.last().unwrap().end(),
            });
        }
        segments.push(current);
    }

    let mut nearby = vec![Vec::new(); ends.len()];
    for left in 0..ends.len() {
        for right in left + 1..ends.len() {
            bounded_step(&mut work, cancel)?;
            if ends[left].part != ends[right].part
                && ends[left].point.distance(ends[right].point) <= tolerance_mm
            {
                nearby[left].push(right);
                nearby[right].push(left);
            }
        }
    }

    let mut links = vec![[None; 2]; parts.len()];
    for index in 0..ends.len() {
        if nearby[index].len() != 1 {
            continue;
        }
        let partner = nearby[index][0];
        if nearby[partner].as_slice() != [index] || index > partner {
            continue;
        }
        let a = ends[index];
        let b = ends[partner];
        let node = Point::new((a.point.x + b.point.x) * 0.5, (a.point.y + b.point.y) * 0.5);
        if has_third_path_at_node(
            node,
            a.part,
            b.part,
            &segments,
            tolerance_mm,
            &mut work,
            cancel,
        )? {
            continue;
        }
        links[a.part][a.side] = Some((b.part, b.side));
        links[b.part][b.side] = Some((a.part, a.side));
    }
    check_cancel(cancel)?;

    let mut seen = vec![false; parts.len()];
    let mut output = Vec::with_capacity(parts.len());
    for seed in 0..parts.len() {
        if seen[seed] {
            continue;
        }
        if is_closed(&parts[seed].path) || links[seed] == [None, None] {
            seen[seed] = true;
            output.push(JoinedPart {
                indices: vec![seed],
                path: parts[seed].path.clone(),
            });
            continue;
        }
        let component = connected_parts(seed, &links);
        let open_end = component.iter().find_map(|&part| {
            (0..2)
                .find(|&side| links[part][side].is_none())
                .map(|side| (part, side))
        });
        let cycle = open_end.is_none();
        let (component_start, entry_side) = open_end.unwrap_or((seed, 0));
        let (indices, path) =
            assemble_component(component_start, entry_side, cycle, parts, &links, &mut seen)?;
        output.push(JoinedPart { indices, path });
    }
    Ok(output)
}

fn connected_parts(start: usize, links: &[[Option<(usize, usize)>; 2]]) -> Vec<usize> {
    let mut result = Vec::new();
    let mut pending = vec![start];
    while let Some(part) = pending.pop() {
        if result.contains(&part) {
            continue;
        }
        result.push(part);
        for (next, _) in links[part].iter().flatten() {
            pending.push(*next);
        }
    }
    result
}

fn validate_path(path: &BezPath) -> Result<(), String> {
    let elements = path.elements();
    if elements.len() > MAX_SEGMENTS + 2 {
        return Err("Scissors auto-join supports at most 4,096 segments".into());
    }
    if !matches!(elements.first(), Some(PathEl::MoveTo(_))) {
        return Err("Scissors auto-join path must begin with MoveTo".into());
    }
    if elements
        .iter()
        .enumerate()
        .any(|(index, element)| matches!(element, PathEl::ClosePath) && index + 1 != elements.len())
    {
        return Err("Scissors auto-join ClosePath must be the final element".into());
    }
    let mut moves = 0usize;
    let mut drawable = 0usize;
    for element in path.elements() {
        let finite = match *element {
            PathEl::MoveTo(point) => {
                moves += 1;
                finite(point)
            }
            PathEl::LineTo(point) => {
                drawable += 1;
                finite(point)
            }
            PathEl::QuadTo(a, b) => {
                drawable += 1;
                finite(a) && finite(b)
            }
            PathEl::CurveTo(a, b, c) => {
                drawable += 1;
                finite(a) && finite(b) && finite(c)
            }
            PathEl::ClosePath => true,
        };
        if !finite {
            return Err("Scissors auto-join path coordinates must be finite".into());
        }
    }
    if moves != 1 || drawable == 0 {
        return Err("Scissors auto-join requires one nonempty wire per part".into());
    }
    if path.segments().all(|segment| {
        segment.bounding_box().width() <= 1e-12 && segment.bounding_box().height() <= 1e-12
    }) {
        return Err("Scissors auto-join rejects collapsed paths".into());
    }
    Ok(())
}

fn has_third_path_at_node(
    node: Point,
    first: usize,
    second: usize,
    segments: &[Vec<kurbo::PathSeg>],
    tolerance: f64,
    work: &mut usize,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let accuracy = (tolerance * 0.1).clamp(1e-12, 0.001);
    for (part, path) in segments.iter().enumerate() {
        if part == first || part == second {
            continue;
        }
        for segment in path {
            bounded_step(work, cancel)?;
            let nearest = segment.nearest(node, accuracy);
            if nearest.distance_sq.sqrt() <= tolerance {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn assemble_component(
    start: usize,
    entry_side: usize,
    cycle: bool,
    parts: &[JoinPart],
    links: &[[Option<(usize, usize)>; 2]],
    seen: &mut [bool],
) -> Result<(Vec<usize>, BezPath), String> {
    let mut indices = Vec::new();
    let mut result = BezPath::new();
    let mut current = start;
    let mut entry = entry_side;
    let mut first_point = None;
    let mut last_point: Option<Point> = None;
    loop {
        if seen[current] {
            if cycle && current == start {
                break;
            }
            return Err("Scissors auto-join graph contains an invalid component".into());
        }
        seen[current] = true;
        indices.push(current);
        let oriented = if entry == 0 {
            parts[current].path.clone()
        } else {
            parts[current].path.reverse_subpaths()
        };
        let start_point = oriented.segments().next().unwrap().start();
        let end_point = oriented.segments().last().unwrap().end();
        if result.elements().is_empty() {
            first_point = Some(start_point);
            result = oriented;
        } else {
            if last_point.unwrap().distance(start_point) > 0.0 {
                result.line_to(start_point);
            }
            for &element in oriented.elements().iter().skip(1) {
                result.push(element);
            }
        }
        last_point = Some(end_point);
        let exit = 1 - entry;
        let Some((next, next_side)) = links[current][exit] else {
            break;
        };
        current = next;
        entry = next_side;
    }
    if cycle {
        if last_point.unwrap().distance(first_point.unwrap()) > 0.0 {
            result.line_to(first_point.unwrap());
        }
        result.close_path();
    }
    Ok((indices, result))
}

fn is_closed(path: &BezPath) -> bool {
    if matches!(path.elements().last(), Some(PathEl::ClosePath)) {
        return true;
    }
    let mut segments = path.segments();
    let Some(first) = segments.next() else {
        return false;
    };
    let start = first.start();
    let end = segments.last().map_or(first.end(), |segment| segment.end());
    start.distance(end) <= 1e-12
}

fn finite(point: Point) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

fn bounded_step(work: &mut usize, cancel: &AtomicBool) -> Result<(), String> {
    *work += 1;
    if *work > MAX_WORK {
        return Err("Scissors auto-join work limit exceeded".into());
    }
    if (*work).is_multiple_of(256) {
        check_cancel(cancel)?;
    }
    Ok(())
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Scissors auto-join cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(a: (f64, f64), b: (f64, f64), seed: bool) -> JoinPart {
        let mut path = BezPath::new();
        path.move_to(a);
        path.line_to(b);
        JoinPart { path, seed }
    }

    #[test]
    fn reordered_chain_reverses_cubic_without_flattening() {
        let mut curve = BezPath::new();
        curve.move_to((10., 0.));
        curve.curve_to((9., 2.), (8., 2.), (5., 0.));
        let parts = [
            line((0., 0.), (5., 0.), false),
            JoinPart {
                path: curve,
                seed: true,
            },
        ];
        let joined = auto_join(&parts, 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].indices, vec![0, 1]);
        assert!(joined[0].path.elements().iter().any(|element| {
            *element == PathEl::CurveTo(Point::new(8., 2.), Point::new(9., 2.), Point::new(10., 0.))
        }));
    }

    #[test]
    fn exact_cycle_is_closed_and_retains_native_lines() {
        let parts = [
            line((0., 0.), (5., 0.), true),
            line((5., 5.), (0., 0.), false),
            line((5., 0.), (5., 5.), false),
        ];
        let joined = auto_join(&parts, 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].indices.len(), 3);
        assert!(matches!(
            joined[0].path.elements().last(),
            Some(PathEl::ClosePath)
        ));
        assert_eq!(joined[0].path.segments().count(), 3);
    }

    #[test]
    fn degree_three_branch_and_interior_t_junction_stay_separate() {
        let branch = [
            line((-2., 0.), (0., 0.), true),
            line((0., 0.), (2., 0.), false),
            line((0., 0.), (0., 2.), false),
        ];
        assert_eq!(
            auto_join(&branch, 1e-6, &AtomicBool::new(false))
                .unwrap()
                .len(),
            3
        );
        let tee = [
            line((-2., 0.), (0., 0.), true),
            line((0., 0.), (2., 0.), false),
            line((0., -2.), (0., 2.), false),
        ];
        assert_eq!(
            auto_join(&tee, 1e-6, &AtomicBool::new(false))
                .unwrap()
                .len(),
            3
        );
        let mut closed_vertex = BezPath::new();
        closed_vertex.move_to((0., 0.));
        closed_vertex.line_to((0., 2.));
        closed_vertex.line_to((2., 1.));
        closed_vertex.close_path();
        let tee_at_closed_vertex = [
            line((-2., 0.), (0., 0.), true),
            line((0., 0.), (2., 0.), false),
            JoinPart {
                path: closed_vertex,
                seed: false,
            },
        ];
        assert_eq!(
            auto_join(&tee_at_closed_vertex, 1e-6, &AtomicBool::new(false))
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn closed_path_is_returned_byte_exact_and_unjoined() {
        let mut closed = BezPath::new();
        closed.move_to((0., 0.));
        closed.quad_to((2., 3.), (4., 0.));
        closed.close_path();
        let parts = [
            JoinPart {
                path: closed.clone(),
                seed: true,
            },
            line((0., 0.), (-2., 0.), false),
        ];
        let joined = auto_join(&parts, 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(joined.len(), 2);
        assert_eq!(joined[0].path, closed);

        let mut geometric_closed = BezPath::new();
        geometric_closed.move_to((10., 0.));
        geometric_closed.line_to((12., 0.));
        geometric_closed.line_to((10., 0.));
        let raw = geometric_closed.clone();
        let result = auto_join(
            &[
                JoinPart {
                    path: geometric_closed,
                    seed: true,
                },
                line((10., 0.), (8., 0.), false),
            ],
            1e-6,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].path, raw);
        assert!(!matches!(
            result[0].path.elements().last(),
            Some(PathEl::ClosePath)
        ));
    }

    #[test]
    fn short_gap_adds_bridge_without_moving_source_endpoints() {
        let joined = auto_join(
            &[
                line((0., 0.), (1., 0.), true),
                line((1.05, 0.), (2., 0.), false),
            ],
            0.1,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].path.segments().count(), 3);
        assert_eq!(
            joined[0].path.elements(),
            &[
                PathEl::MoveTo(Point::new(0., 0.)),
                PathEl::LineTo(Point::new(1., 0.)),
                PathEl::LineTo(Point::new(1.05, 0.)),
                PathEl::LineTo(Point::new(2., 0.)),
            ]
        );
    }

    #[test]
    fn seed_component_can_contain_two_seed_pieces_and_one_peer() {
        let parts = [
            line((0., 0.), (2., 0.), true),
            line((4., 0.), (6., 0.), true),
            line((2., 0.), (4., 0.), false),
            line((20., 0.), (21., 0.), false),
        ];
        let joined = auto_join(&parts, 1e-6, &AtomicBool::new(false)).unwrap();
        let seeded = joined
            .iter()
            .find(|component| component.indices.iter().any(|&index| parts[index].seed))
            .unwrap();
        assert_eq!(seeded.indices, vec![0, 2, 1]);
        assert_eq!(seeded.path.segments().count(), 3);
        assert!(joined.iter().any(|component| component.indices == [3]));
    }

    #[test]
    fn cancellation_limits_duplicates_and_segment_budget_are_rejected() {
        assert!(auto_join(
            &[line((0., 0.), (1., 0.), true)],
            0.01,
            &AtomicBool::new(true)
        )
        .unwrap_err()
        .contains("cancelled"));
        let duplicate = line((0., 0.), (1., 0.), true);
        assert!(auto_join(
            &[duplicate.clone(), duplicate],
            0.01,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("duplicate"));
        let mut oversized = BezPath::new();
        oversized.move_to((0., 0.));
        for index in 1..=MAX_SEGMENTS + 1 {
            oversized.line_to((index as f64, 0.));
        }
        assert!(auto_join(
            &[JoinPart {
                path: oversized,
                seed: true
            }],
            0.01,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("4,096"));

        let mut nan = BezPath::new();
        nan.move_to((0., 0.));
        nan.line_to((f64::NAN, 0.));
        assert!(auto_join(
            &[JoinPart {
                path: nan,
                seed: true,
            }],
            0.01,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("finite"));
        let mut invalid_start = line((0., 0.), (1., 0.), true).path;
        invalid_start.elements_mut()[0] = PathEl::LineTo(Point::new(1., 0.));
        assert!(auto_join(
            &[JoinPart {
                path: invalid_start,
                seed: true,
            }],
            0.01,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("begin with MoveTo"));
        let mut invalid_close = BezPath::new();
        invalid_close.move_to((0., 0.));
        invalid_close.line_to((1., 0.));
        invalid_close.close_path();
        invalid_close.line_to((2., 0.));
        assert!(auto_join(
            &[JoinPart {
                path: invalid_close,
                seed: true,
            }],
            0.01,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("final element"));
    }
}
