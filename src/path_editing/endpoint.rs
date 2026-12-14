//! Shared outward source-ray authority; Extend-only never performs an interior trim.
use super::*;

pub(super) fn source_data(
    target: &PathSource,
    boundary: &PathSource,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<(Subpath, Vec<PathSeg>), String> {
    validate_tolerance(tolerance)?;
    require_finite_scissors_path(&target.path)?;
    require_finite_scissors_path(&boundary.path)?;
    if target
        .path
        .segments()
        .count()
        .saturating_add(boundary.path.segments().count())
        > MAX_SEGMENTS
    {
        return Err("Path editing supports at most 4,096 segments per request".into());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Path edit cancelled".into());
    }
    let mut paths = parse_path(&target.path)?;
    if paths.len() != 1 || paths[0].closed {
        return Err("Trim/extend requires one open target path".into());
    }
    let boundaries = parse_path(&boundary.path)?
        .into_iter()
        .flat_map(|p| p.segments)
        .collect();
    Ok((paths.remove(0), boundaries))
}
/// Find a strictly outward crossing on the chosen boundary without shortening source.
pub fn extension_point(
    target: &PathSource,
    end: Endpoint,
    boundary: &PathSource,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<Point, String> {
    let (path, boundaries) = source_data(target, boundary, tolerance, cancel)?;
    hit(
        &path,
        end,
        &boundaries,
        combined_bounds(&target.path, &boundary.path),
        tolerance,
        cancel,
        &mut 0,
    )
}
fn outward(segment: PathSeg, end: Endpoint) -> Result<Vec2, String> {
    let (anchor, controls) = match segment {
        PathSeg::Line(l) => match end {
            Endpoint::Start => (l.p0, [l.p1, l.p1, l.p1]),
            Endpoint::End => (l.p1, [l.p0, l.p0, l.p0]),
        },
        PathSeg::Quad(q) => match end {
            Endpoint::Start => (q.p0, [q.p1, q.p2, q.p2]),
            Endpoint::End => (q.p2, [q.p1, q.p0, q.p0]),
        },
        PathSeg::Cubic(c) => match end {
            Endpoint::Start => (c.p0, [c.p1, c.p2, c.p3]),
            Endpoint::End => (c.p3, [c.p2, c.p1, c.p0]),
        },
    };
    for control in controls {
        let vector = anchor - control;
        let length = vector.hypot();
        if !length.is_finite() {
            return Err("Endpoint tangent exceeds finite geometry bounds".into());
        }
        if length > 0. {
            return Ok(Vec2::new(vector.x / length, vector.y / length));
        }
    }
    Err("The selected endpoint has no usable tangent".into())
}
pub(super) fn hit(
    path: &Subpath,
    end: Endpoint,
    boundaries: &[PathSeg],
    bounds: Rect,
    tolerance: f64,
    cancel: &AtomicBool,
    work: &mut usize,
) -> Result<Point, String> {
    let segment = match end {
        Endpoint::Start => path.segments[0],
        Endpoint::End => *path.segments.last().ok_or("Empty extension source")?,
    };
    let anchor = match end {
        Endpoint::Start => segment.start(),
        Endpoint::End => segment.end(),
    };
    let direction = outward(segment, end)?;
    let extent = bounds.width().max(bounds.height()) * 4. + 1.;
    if !extent.is_finite() || extent <= 0. || !point_is_finite(anchor + direction * extent) {
        return Err("Endpoint extension exceeds finite geometry bounds".into());
    }
    let ray = PathSeg::Line(Line::new(anchor, anchor + direction * extent));
    let mut hits = Vec::new();
    let mut contact = false;
    for boundary in boundaries {
        let result = contacts::segment_contacts(boundary, &ray, tolerance, cancel, work)?;
        contact |= result.had_contact;
        for t in result.crossings {
            let point = boundary.eval(t);
            let distance = (point - anchor).dot(direction);
            if point_is_finite(point)
                && distance.is_finite()
                && distance > tolerance
                && distance <= extent
            {
                hits.push((distance, point));
            }
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Exact shared source vertices are one physical hit. Nearby distinct points
    // remain ambiguous; do not weld them by tolerance just to choose a result.
    hits.dedup_by(|a, b| a.1 == b.1);
    if hits.is_empty() {
        return Err(if contact {
            "The extension only touches the boundary without a separating crossing"
        } else {
            "The selected endpoint tangent does not reach the boundary"
        }
        .into());
    }
    if hits.len() > 1 && hits[1].0 - hits[0].0 <= tolerance {
        return Err("Trim/extend has an ambiguous boundary intersection".into());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Path edit cancelled".into());
    }
    Ok(hits[0].1)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(id: u64, points: &[(f64, f64)]) -> PathSource {
        let mut path = BezPath::new();
        path.move_to(points[0]);
        for p in &points[1..] {
            path.line_to(*p);
        }
        PathSource {
            object_id: id,
            path,
        }
    }
    #[test]
    fn extend_only_reaches_forward_boundary_while_legacy_retains_trim_priority() {
        let target = source(1, &[(0., 0.), (5., 0.)]);
        let boundary = source(2, &[(3., -2.), (3., 2.), (8., 2.), (8., -2.)]);
        let hit = extension_point(
            &target,
            Endpoint::End,
            &boundary,
            1e-6,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(hit, Point::new(8., 0.));
        let legacy = trim_or_extend(&target, Endpoint::End, &boundary, 1e-6).unwrap();
        assert_eq!(
            legacy.replacements[0].segments().last().unwrap().end(),
            Point::new(3., 0.)
        );
    }
    #[test]
    fn distinct_near_hits_cancel_and_closed_source_refuse_without_guessing() {
        let target = source(1, &[(0., 0.), (5., 0.)]);
        let boundary = source(2, &[(8., -2.), (8., 2.), (8.0005, 2.), (8.0005, -2.)]);
        assert!(extension_point(
            &target,
            Endpoint::End,
            &boundary,
            0.001,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("ambiguous"));
        assert!(extension_point(
            &target,
            Endpoint::End,
            &boundary,
            0.001,
            &AtomicBool::new(true)
        )
        .unwrap_err()
        .contains("cancelled"));
        let mut closed = target;
        closed.path.line_to((0., 2.));
        closed.path.close_path();
        assert!(extension_point(
            &closed,
            Endpoint::End,
            &boundary,
            0.001,
            &AtomicBool::new(false)
        )
        .is_err());
    }
    #[test]
    fn start_end_and_reflected_sheared_line_intersections_are_source_exact() {
        let target = source(1, &[(0., 0.), (5., 0.)]);
        for (end, x) in [(Endpoint::Start, -3.), (Endpoint::End, 8.)] {
            let boundary = source(2, &[(x, -2.), (x, 2.)]);
            let hit =
                extension_point(&target, end, &boundary, 1e-6, &AtomicBool::new(false)).unwrap();
            assert_eq!(hit, Point::new(x, 0.));
            let pose = kurbo::Affine::new([2., 0.3, 0.6, -1.5, 80., 70.]);
            let transformed = PathSource {
                object_id: 1,
                path: pose * &target.path,
            };
            let transformed_boundary = PathSource {
                object_id: 2,
                path: pose * &boundary.path,
            };
            let actual = extension_point(
                &transformed,
                end,
                &transformed_boundary,
                1e-6,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(actual.distance(pose * hit) < 1e-9);
        }
    }
}
