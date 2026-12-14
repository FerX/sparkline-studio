//! Bounded f64 layout candidates, independent of curve snapping and document mutation.
use crate::measurement::{SnapKind, SnapResult};
use crate::preferences::SnapPreferences;
use kurbo::{Point, Rect};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Candidate {
    pub result: SnapResult,
    pub guides: [Option<f64>; 2],
    pub contact: Option<Point>,
    pub references: [Option<Point>; 2],
}
fn valid(rect: Rect) -> bool {
    [rect.x0, rect.y0, rect.x1, rect.y1]
        .iter()
        .all(|v| v.is_finite())
        && rect.x0 <= rect.x1
        && rect.y0 <= rect.y1
}
fn offer(
    best: &mut Option<Candidate>,
    cursor: Point,
    point: Point,
    kind: SnapKind,
    guides: [Option<f64>; 2],
    contact: Option<Point>,
    tolerance: f64,
) {
    let distance = point.distance(cursor);
    if !distance.is_finite() || distance > tolerance {
        return;
    }
    let next = Candidate {
        result: SnapResult {
            point,
            kind,
            distance_mm: distance,
        },
        guides,
        contact,
        references: [None, None],
    };
    let preferred = best.as_ref().is_none_or(|old| {
        distance
            .total_cmp(&old.result.distance_mm)
            .then_with(|| point.x.total_cmp(&old.result.point.x))
            .then_with(|| point.y.total_cmp(&old.result.point.y))
            .is_lt()
    });
    if preferred {
        *best = Some(next);
    }
}
/// Coordinate alignment with source anchors, without allocating paths or bounds.
pub(crate) fn snap_points(
    cursor: Point,
    points: impl Iterator<Item = Point>,
    tolerance: f64,
) -> Option<Candidate> {
    if !cursor.x.is_finite() || !cursor.y.is_finite() || !tolerance.is_finite() || tolerance <= 0. {
        return None;
    }
    let mut axes: [Option<(f64, f64)>; 2] = [None, None];
    let mut references = [None, None];
    for point in points.filter(|p| p.x.is_finite() && p.y.is_finite()) {
        for (axis, correction, coordinate) in [
            (0, point.x - cursor.x, point.x),
            (1, point.y - cursor.y, point.y),
        ] {
            let previous = axes[axis];
            axis_offer(&mut axes[axis], correction, coordinate, tolerance);
            if axes[axis] != previous {
                references[axis] = Some(point);
            }
        }
    }
    let mut best = None;
    axis_candidate(&mut best, cursor, axes, SnapKind::Alignment, tolerance);
    best.map(|mut candidate| {
        candidate.references = std::array::from_fn(|i| candidate.guides[i].and(references[i]));
        candidate
    })
}
fn rect_candidate(
    best: &mut Option<Candidate>,
    cursor: Point,
    source: Point,
    rect: Rect,
    modes: [bool; 4],
    kind: SnapKind,
    tolerance: f64,
) {
    let probe = cursor + source.to_vec2();
    if !rect.inflate(tolerance, tolerance).contains(probe) {
        return;
    }
    let [corners, edges, midpoints, center] = modes;
    let xs = [rect.x0, rect.center().x, rect.x1];
    let ys = [rect.y0, rect.center().y, rect.y1];
    for (x, y) in [
        (0, 0),
        (2, 0),
        (2, 2),
        (0, 2),
        (1, 0),
        (2, 1),
        (1, 2),
        (0, 1),
        (1, 1),
    ] {
        let allowed = if x == 1 && y == 1 {
            center
        } else if x == 1 || y == 1 {
            midpoints
        } else {
            corners
        };
        if allowed {
            offer(
                best,
                cursor,
                Point::new(xs[x] - source.x, ys[y] - source.y),
                kind,
                [None, None],
                Some(Point::new(xs[x], ys[y])),
                tolerance,
            );
        }
    }
    if edges {
        for target in [
            Point::new(rect.x0, probe.y.clamp(rect.y0, rect.y1)),
            Point::new(rect.x1, probe.y.clamp(rect.y0, rect.y1)),
            Point::new(probe.x.clamp(rect.x0, rect.x1), rect.y0),
            Point::new(probe.x.clamp(rect.x0, rect.x1), rect.y1),
        ] {
            offer(
                best,
                cursor,
                target - source.to_vec2(),
                kind,
                [None, None],
                Some(target),
                tolerance,
            );
        }
    }
}
fn axis_offer(best: &mut Option<(f64, f64)>, correction: f64, target: f64, tolerance: f64) {
    if correction.abs() <= tolerance
        && best.is_none_or(|(old, old_target)| {
            correction
                .abs()
                .total_cmp(&old.abs())
                .then_with(|| target.total_cmp(&old_target))
                .is_lt()
        })
    {
        *best = Some((correction, target));
    }
}
fn axis_candidate(
    best: &mut Option<Candidate>,
    cursor: Point,
    axes: [Option<(f64, f64)>; 2],
    kind: SnapKind,
    tolerance: f64,
) {
    if let [Some((dx, x)), Some((dy, y))] = axes {
        if dx.hypot(dy) <= tolerance {
            offer(
                best,
                cursor,
                Point::new(cursor.x + dx, cursor.y + dy),
                kind,
                [Some(x), Some(y)],
                None,
                tolerance,
            );
            return;
        }
    }
    for axis in 0..2 {
        if let Some((delta, target)) = axes[axis] {
            let mut point = cursor;
            let mut guides = [None, None];
            guides[axis] = Some(target);
            if axis == 0 {
                point.x += delta;
            } else {
                point.y += delta;
            }
            offer(best, cursor, point, kind, guides, None, tolerance);
        }
    }
}
/// `moving` contains original union bounds and pointer grab point, in the same Page
/// coordinate frame. Targets must already exclude the moving selection.
pub(crate) fn snap(
    cursor: Point,
    targets: &[Rect],
    page: Option<Rect>,
    moving: Option<(Rect, Point)>,
    preferences: &SnapPreferences,
    tolerance: f64,
) -> Option<Candidate> {
    if !cursor.x.is_finite() || !cursor.y.is_finite() || !tolerance.is_finite() || tolerance <= 0. {
        return None;
    }
    let mut best = None;
    let moving =
        moving.filter(|(bounds, grab)| valid(*bounds) && grab.x.is_finite() && grab.y.is_finite());
    let (offsets_x, offsets_y) = if let Some((bounds, grab)) = moving {
        (
            [
                bounds.x0 - grab.x,
                bounds.center().x - grab.x,
                bounds.x1 - grab.x,
            ],
            [
                bounds.y0 - grab.y,
                bounds.center().y - grab.y,
                bounds.y1 - grab.y,
            ],
        )
    } else {
        ([0.; 3], [0.; 3])
    };
    let sources = if moving.is_some() { 3 } else { 1 };
    let modes = [
        preferences.bbox_corners,
        preferences.bbox_edges,
        preferences.bbox_midpoints,
        preferences.bbox_center,
    ];
    if modes.iter().any(|v| *v) || preferences.page_edges || preferences.page_center {
        for x in offsets_x.iter().take(sources) {
            for y in offsets_y.iter().take(sources) {
                let source = Point::new(*x, *y);
                if modes.iter().any(|v| *v) {
                    for rect in targets.iter().copied().filter(|r| valid(*r)) {
                        rect_candidate(
                            &mut best,
                            cursor,
                            source,
                            rect,
                            modes,
                            SnapKind::BoundingBox,
                            tolerance,
                        );
                    }
                }
                if let Some(page) = page.filter(|r| valid(*r)) {
                    rect_candidate(
                        &mut best,
                        cursor,
                        source,
                        page,
                        [
                            preferences.page_edges,
                            preferences.page_edges,
                            false,
                            preferences.page_center,
                        ],
                        SnapKind::Page,
                        tolerance,
                    );
                }
            }
        }
    }
    if let Some((bounds, grab)) = moving {
        let source = bounds + (cursor - grab);
        let mut move_axes = [None, None];
        if preferences.alignment {
            let axes = &mut move_axes;
            for rect in targets.iter().copied().filter(|r| valid(*r)) {
                for target in [rect.x0, rect.center().x, rect.x1] {
                    for edge in [source.x0, source.center().x, source.x1] {
                        axis_offer(&mut axes[0], target - edge, target, tolerance);
                    }
                }
                for target in [rect.y0, rect.center().y, rect.y1] {
                    for edge in [source.y0, source.center().y, source.y1] {
                        axis_offer(&mut axes[1], target - edge, target, tolerance);
                    }
                }
            }
        }
        let mut gap_wins = false;
        if preferences.equal_spacing {
            let (mut left, mut right, mut top, mut bottom) =
                (None::<f64>, None::<f64>, None::<f64>, None::<f64>);
            for rect in targets.iter().copied().filter(|r| valid(*r)) {
                if rect.y1 >= source.y0 && rect.y0 <= source.y1 {
                    if rect.x1 <= source.x0 {
                        left = Some(left.map_or(rect.x1, |v| v.max(rect.x1)));
                    }
                    if rect.x0 >= source.x1 {
                        right = Some(right.map_or(rect.x0, |v| v.min(rect.x0)));
                    }
                }
                if rect.x1 >= source.x0 && rect.x0 <= source.x1 {
                    if rect.y1 <= source.y0 {
                        top = Some(top.map_or(rect.y1, |v| v.max(rect.y1)));
                    }
                    if rect.y0 >= source.y1 {
                        bottom = Some(bottom.map_or(rect.y0, |v| v.min(rect.y0)));
                    }
                }
            }
            let mut axes = [None, None];
            if let (Some(left), Some(right)) = (left, right) {
                let x = (left + right - source.width()) * 0.5;
                axis_offer(&mut axes[0], x - source.x0, x, tolerance);
            }
            if let (Some(top), Some(bottom)) = (top, bottom) {
                let y = (top + bottom - source.height()) * 0.5;
                axis_offer(&mut axes[1], y - source.y0, y, tolerance);
            }
            for (axis, candidate) in axes.into_iter().enumerate() {
                if let Some((delta, target)) = candidate {
                    let before = move_axes[axis];
                    axis_offer(&mut move_axes[axis], delta, target, tolerance);
                    gap_wins |= before != move_axes[axis];
                }
            }
        }
        axis_candidate(
            &mut best,
            cursor,
            move_axes,
            if gap_wins {
                SnapKind::EqualSpacing
            } else {
                SnapKind::Alignment
            },
            tolerance,
        );
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn individual_bounds_modes_are_exact_and_independent() {
        let rect = Rect::new(10., 20., 50., 60.);
        for (cursor, expected, mode) in [
            (Point::new(9.8, 20.3), Point::new(10., 20.), 0),
            (Point::new(9.8, 33.), Point::new(10., 33.), 1),
            (Point::new(30.2, 19.9), Point::new(30., 20.), 2),
            (Point::new(30.2, 40.1), Point::new(30., 40.), 3),
        ] {
            let mut prefs = SnapPreferences::default();
            match mode {
                0 => prefs.bbox_corners = true,
                1 => prefs.bbox_edges = true,
                2 => prefs.bbox_midpoints = true,
                _ => prefs.bbox_center = true,
            }
            let result = snap(cursor, &[rect], None, None, &prefs, 0.5).unwrap();
            assert_eq!(result.result.point, expected);
            assert_eq!(result.result.kind, SnapKind::BoundingBox);
            assert!(snap(
                cursor,
                &[rect],
                None,
                None,
                &SnapPreferences::default(),
                0.5
            )
            .is_none());
        }
    }
    #[test]
    fn page_coordinates_tolerance_and_no_page_are_explicit() {
        let mut prefs = SnapPreferences {
            page_edges: true,
            ..Default::default()
        };
        let page = Rect::new(0., 0., 400., 300.);
        assert_eq!(
            snap(Point::new(399.8, 40.), &[], Some(page), None, &prefs, 0.3)
                .unwrap()
                .result
                .point,
            Point::new(400., 40.)
        );
        assert!(snap(Point::new(399.6, 40.), &[], Some(page), None, &prefs, 0.3).is_none());
        assert!(snap(Point::new(399.8, 40.), &[], None, None, &prefs, 0.3).is_none());
        prefs.page_edges = false;
        prefs.page_center = true;
        assert_eq!(
            snap(Point::new(200.1, 149.8), &[], Some(page), None, &prefs, 0.3)
                .unwrap()
                .result
                .point,
            page.center()
        );
    }
    #[test]
    fn moving_alignment_uses_actual_bounds_not_grab_point_and_preserves_group_shape() {
        let prefs = SnapPreferences {
            alignment: true,
            ..Default::default()
        };
        let bounds = Rect::new(10., 10., 40., 30.);
        let grab = Point::new(17., 18.);
        let cursor = Point::new(36.8, 57.8);
        let target = Rect::new(60., 70., 90., 90.);
        let result = snap(cursor, &[target], None, Some((bounds, grab)), &prefs, 1.).unwrap();
        assert_eq!(result.result.point, Point::new(37., 58.));
        assert_eq!(result.guides, [Some(60.), Some(70.)]);
        let moved = bounds + (result.result.point - grab);
        assert_eq!(moved, Rect::new(30., 50., 60., 70.));
        assert_eq!(moved.width(), bounds.width());
        assert_eq!(moved.height(), bounds.height());
    }
    #[test]
    fn equal_gaps_choose_nearest_overlapping_neighbors_without_pairwise_scan() {
        let prefs = SnapPreferences {
            equal_spacing: true,
            ..Default::default()
        };
        let bounds = Rect::new(0., 0., 20., 10.);
        let grab = Point::new(3., 4.);
        let targets = [
            Rect::new(0., 40., 20., 60.),
            Rect::new(80., 40., 100., 60.),
            Rect::new(38., 200., 39., 210.),
        ];
        let result = snap(
            Point::new(42.7, 49.),
            &targets,
            None,
            Some((bounds, grab)),
            &prefs,
            0.5,
        )
        .unwrap();
        let moved = bounds + (result.result.point - grab);
        assert_eq!(moved.x0, 40.);
        assert_eq!(moved.x1, 60.);
        assert_eq!(moved.x0 - targets[0].x1, targets[1].x0 - moved.x1);
        assert_eq!(result.result.kind, SnapKind::EqualSpacing);
    }
    #[test]
    fn tie_order_is_stable_and_nonfinite_inputs_are_rejected() {
        let prefs = SnapPreferences {
            alignment: true,
            ..Default::default()
        };
        let bounds = Rect::new(0., 0., 10., 10.);
        let grab = Point::new(2., 2.);
        let targets = [
            Rect::new(20., 100., 30., 110.),
            Rect::new(22., 200., 32., 210.),
        ];
        let forward = snap(
            Point::new(13., 30.),
            &targets,
            None,
            Some((bounds, grab)),
            &prefs,
            2.,
        )
        .unwrap();
        let reverse = snap(
            Point::new(13., 30.),
            &[targets[1], targets[0]],
            None,
            Some((bounds, grab)),
            &prefs,
            2.,
        )
        .unwrap();
        assert_eq!(forward.result, reverse.result);
        assert!(snap(Point::new(f64::NAN, 0.), &targets, None, None, &prefs, 2.).is_none());
    }
    #[test]
    fn legacy_preferences_leave_layout_modes_disabled() {
        let prefs: SnapPreferences =
            serde_json::from_str(r#"{"enabled":true,"endpoint":true}"#).unwrap();
        assert!(
            !prefs.bbox_corners && !prefs.page_edges && !prefs.alignment && !prefs.equal_spacing
        );
    }
}

#[cfg(test)]
mod performance_329 {
    use super::*;
    #[test]
    fn bounded_layout_scan_timings_329() {
        let targets: Vec<_> = (0..10_000)
            .map(|i| {
                let x = (i % 100) as f64 * 30.;
                let y = (i / 100) as f64 * 30.;
                Rect::new(x, y, x + 20., y + 20.)
            })
            .collect();
        let moving = Some((Rect::new(0., 0., 12., 8.), Point::new(3., 4.)));
        for active in [false, true] {
            let prefs = SnapPreferences {
                bbox_corners: active,
                bbox_edges: active,
                bbox_midpoints: active,
                bbox_center: active,
                alignment: active,
                equal_spacing: active,
                page_edges: active,
                page_center: active,
                ..Default::default()
            };
            let start = std::time::Instant::now();
            for i in 0..100 {
                std::hint::black_box(snap(
                    Point::new(114.2 + i as f64 * 0.001, 84.2),
                    &targets,
                    Some(Rect::new(0., 0., 400., 400.)),
                    moving,
                    &prefs,
                    0.5,
                ));
            }
            eprintln!(
                "layout329 active={active} targets=10000 samples=100 mean_us={:.2}",
                start.elapsed().as_secs_f64() * 1e6 / 100.
            );
        }
    }
}

#[cfg(test)]
mod combined_329 {
    use super::*;
    #[test]
    fn gap_and_alignment_can_snap_different_axes_in_one_gesture() {
        let prefs = SnapPreferences {
            alignment: true,
            equal_spacing: true,
            ..Default::default()
        };
        let bounds = Rect::new(110., 150., 150., 190.);
        let grab = Point::new(120., 160.);
        let targets = [
            Rect::new(30., 120., 70., 160.),
            Rect::new(250., 120., 290., 160.),
        ];
        let cursor = Point::new(148., 133.);
        let result = snap(cursor, &targets, None, Some((bounds, grab)), &prefs, 6.).unwrap();
        let moved = bounds + (result.result.point - grab);
        assert_eq!(moved, Rect::new(140., 120., 180., 160.));
        assert_eq!(result.guides, [Some(140.), Some(120.)]);
    }
}
