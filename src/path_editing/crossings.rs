//! Crossings among a set of spans, classified by the shared contact authority.
use super::*;

/// What a search over spans found; nothing is changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpanCrossings {
    /// Span index and parameter of every true crossing strictly inside a span,
    /// sorted by span and parameter.
    pub cuts: Vec<(usize, f64)>,
    /// Distinct crossing points among the cuts.
    pub points: usize,
    /// Pairs of spans that overlap along a length; they are never cut.
    pub overlaps: usize,
    /// Pairs whose contact cannot be classified at the tolerance.
    pub unclear: usize,
}

/// Finds the true crossings of every pair with at least one active span.
/// `adjacent` tells whether two spans share a node; their common end is not a
/// crossing.
pub fn span_crossings(
    spans: &[PathSeg],
    active: &[bool],
    adjacent: &dyn Fn(usize, usize) -> bool,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<SpanCrossings, String> {
    validate_tolerance(tolerance_mm)?;
    if spans.len() != active.len() {
        return Err("Crossing search received inconsistent spans".into());
    }
    if spans.len() > MAX_SEGMENTS {
        return Err("Path editing supports at most 4,096 segments per request".into());
    }
    let cancelled = || cancel.load(Ordering::Relaxed);
    let boxes: Vec<Rect> = spans
        .iter()
        .map(|span| span.bounding_box().inset(tolerance_mm))
        .collect();
    if boxes.iter().any(|b| !finite_rect(*b)) {
        return Err("Path editing requires finite coordinates".into());
    }
    // A span collapsed to a point is a duplicate node, not something to cut.
    let empty: Vec<bool> = boxes
        .iter()
        .map(|b| b.width().max(b.height()) <= tolerance_mm * 3.)
        .collect();
    let mut found = SpanCrossings::default();
    let mut hits: Vec<(usize, f64, Point)> = Vec::new();
    let mut work = 0usize;
    for i in 0..spans.len() {
        if cancelled() {
            return Err("Path edit cancelled".into());
        }
        for j in i + 1..spans.len() {
            if !(active[i] || active[j]) || empty[i] || empty[j] {
                continue;
            }
            let (a, b) = (boxes[i], boxes[j]);
            if a.x1 < b.x0 || b.x1 < a.x0 || a.y1 < b.y0 || b.y1 < a.y0 {
                continue;
            }
            if overlapping(&spans[i], &spans[j], tolerance_mm) {
                found.overlaps += 1;
                continue;
            }
            let shared = adjacent(i, j);
            let mut unclear = false;
            for (index, other) in [(i, j), (j, i)] {
                let span = spans[index];
                match contacts::segment_contacts(
                    &span,
                    &spans[other],
                    tolerance_mm,
                    cancel,
                    &mut work,
                ) {
                    Ok(contact) => {
                        for t in contact.crossings {
                            let point = span.eval(t.clamp(0., 1.));
                            // An existing node already marks this crossing.
                            if point.distance(span.start()) > tolerance_mm
                                && point.distance(span.end()) > tolerance_mm
                            {
                                hits.push((index, t, point));
                            }
                        }
                    }
                    Err(_) if cancelled() => return Err("Path edit cancelled".into()),
                    Err(error) if work > MAX_INTERSECTION_WORK => return Err(error),
                    // Spans that share a node always touch there.
                    Err(_) => unclear |= !shared,
                }
            }
            found.unclear += usize::from(unclear);
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    hits.dedup_by(|later, earlier| {
        later.0 == earlier.0 && later.2.distance(earlier.2) <= tolerance_mm
    });
    let mut points: Vec<Point> = hits.iter().map(|hit| hit.2).collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    for (index, point) in points.iter().enumerate() {
        if index % 1024 == 0 && cancelled() {
            return Err("Path edit cancelled".into());
        }
        let repeated = points[..index]
            .iter()
            .rev()
            .take_while(|earlier| point.x - earlier.x <= tolerance_mm * 2.)
            .any(|earlier| point.distance(*earlier) <= tolerance_mm * 2.);
        found.points += usize::from(!repeated);
    }
    found.cuts = hits.into_iter().map(|(index, t, _)| (index, t)).collect();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::CubicBez;

    fn line(a: (f64, f64), b: (f64, f64)) -> PathSeg {
        PathSeg::Line(Line::new(a, b))
    }
    fn search(spans: &[PathSeg]) -> SpanCrossings {
        span_crossings(
            spans,
            &vec![true; spans.len()],
            &|_, _| false,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    #[test]
    fn two_lines_and_a_curve_cut_each_other_at_the_same_points() {
        let found = search(&[line((0., 0.), (10., 10.)), line((0., 10.), (10., 0.))]);
        assert_eq!(found.cuts.len(), 2);
        assert_eq!((found.points, found.overlaps, found.unclear), (1, 0, 0));
        assert!(found.cuts.iter().all(|(_, t)| (t - 0.5).abs() < 1e-9));

        let arc = PathSeg::Cubic(CubicBez::new((0., 0.), (0., 8.), (10., 8.), (10., 0.)));
        let chord = line((-2., 3.), (12., 3.));
        let found = search(&[arc, chord]);
        assert_eq!(found.points, 2);
        assert_eq!(found.cuts.len(), 4);
        for (index, t) in &found.cuts {
            let point = [arc, chord][*index].eval(*t);
            assert!((point.y - 3.).abs() < 1e-6, "{point:?}");
        }
    }

    #[test]
    fn three_lines_through_one_point_cut_each_span_once() {
        let found = search(&[
            line((0., 0.), (10., 10.)),
            line((0., 10.), (10., 0.)),
            line((5., -1.), (5., 11.)),
        ]);
        assert_eq!(found.cuts.len(), 3);
        assert_eq!(found.points, 1);
    }

    #[test]
    fn touches_overlaps_shared_nodes_and_inactive_pairs_never_cut() {
        // A crossing at an existing node of one span cuts only the other.
        let found = search(&[line((0., 0.), (10., 0.)), line((5., 0.), (5., 8.))]);
        assert!(found.cuts.iter().all(|(index, _)| *index == 0));
        assert!(found.cuts.len() <= 1);

        let found = search(&[line((0., 0.), (10., 0.)), line((4., 0.), (14., 0.))]);
        assert_eq!((found.cuts.len(), found.overlaps), (0, 1));

        let spans = [line((0., 0.), (10., 0.)), line((10., 0.), (10., 10.))];
        let found = span_crossings(
            &spans,
            &[true, true],
            &|a, b| a.abs_diff(b) == 1,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(found, SpanCrossings::default());

        let crossing = [line((0., 0.), (10., 10.)), line((0., 10.), (10., 0.))];
        let found = span_crossings(
            &crossing,
            &[false, false],
            &|_, _| false,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(found, SpanCrossings::default());
        let found = span_crossings(
            &crossing,
            &[true, false],
            &|_, _| false,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(found.cuts.len(), 2);
    }

    #[test]
    fn cancellation_bad_input_and_the_span_limit_refuse() {
        let crossing = [line((0., 0.), (10., 10.)), line((0., 10.), (10., 0.))];
        let none = |_: usize, _: usize| false;
        assert!(span_crossings(
            &crossing,
            &[true, true],
            &none,
            0.001,
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(span_crossings(&crossing, &[true], &none, 0.001, &AtomicBool::new(false)).is_err());
        let many = vec![line((0., 0.), (1., 0.)); MAX_SEGMENTS + 1];
        assert!(span_crossings(
            &many,
            &vec![true; many.len()],
            &none,
            0.001,
            &AtomicBool::new(false)
        )
        .is_err());
    }
}
