//! Rectangle half-plane clipping of filled Bezier contours; no tessellation.
use super::*;
use kurbo::{ParamCurve, ParamCurveExtrema, PathEl, PathSeg};

#[derive(Clone, Copy)]
struct Plane {
    axis: usize,
    value: f64,
    greater: bool,
}
impl Plane {
    fn coordinate(self, p: Point) -> f64 {
        if self.axis == 0 {
            p.x
        } else {
            p.y
        }
    }
    fn inside(self, p: Point) -> bool {
        if self.greater {
            self.coordinate(p) >= self.value
        } else {
            self.coordinate(p) <= self.value
        }
    }
    fn project(self, mut p: Point) -> Point {
        if self.axis == 0 {
            p.x = self.value;
        } else {
            p.y = self.value;
        }
        p
    }
    fn along(self, p: Point) -> f64 {
        if self.axis == 0 {
            p.y
        } else {
            p.x
        }
    }
}

pub(super) fn clip(
    path: &BezPath,
    rect: kurbo::Rect,
    cancel: &AtomicBool,
) -> Result<BezPath, String> {
    let bounds = path.bounding_box();
    if !bounds.is_finite() {
        return Err("Symbol clipping has non-finite contours".into());
    }
    if rect.contains_rect(bounds) {
        return Ok(path.clone());
    }
    let mut result = path.clone();
    for plane in [
        Plane {
            axis: 0,
            value: rect.x0,
            greater: true,
        },
        Plane {
            axis: 0,
            value: rect.x1,
            greater: false,
        },
        Plane {
            axis: 1,
            value: rect.y0,
            greater: true,
        },
        Plane {
            axis: 1,
            value: rect.y1,
            greater: false,
        },
    ] {
        result = half_plane(&result, plane, cancel)?;
        if result.is_empty() {
            break;
        }
    }
    Ok(result)
}

fn half_plane(path: &BezPath, plane: Plane, cancel: &AtomicBool) -> Result<BezPath, String> {
    let mut result = BezPath::new();
    let mut contour = BezPath::new();
    let mut spans = Vec::new();
    for element in path.elements() {
        if matches!(element, PathEl::MoveTo(_)) && !contour.is_empty() {
            clip_contour(&contour, plane, cancel, &mut result, &mut spans)?;
            contour = BezPath::new();
        }
        contour.push(*element);
    }
    if !contour.is_empty() {
        clip_contour(&contour, plane, cancel, &mut result, &mut spans)?;
    }
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
    for pair in spans.windows(2) {
        if pair[0][1] > pair[1][0] {
            return Err("Symbol clipping would create overlapping boundary contours".into());
        }
    }
    Ok(result)
}

fn clip_contour(
    path: &BezPath,
    plane: Plane,
    cancel: &AtomicBool,
    result: &mut BezPath,
    spans: &mut Vec<[f64; 2]>,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Symbol generation cancelled".into());
    }
    let bounds = path.bounding_box();
    if !bounds.is_finite() {
        return Err("Symbol clipping has non-finite contours".into());
    }
    let scale = bounds.width().max(bounds.height()).max(f64::MIN_POSITIVE);
    // Root evaluation/endpoint projection budget, not a geometry flattening tolerance.
    let roundoff = 256.0 * f64::EPSILON * scale;
    if roundoff > 1e-9 {
        return Err("Symbol clipping exceeds the supported numerical coordinate range".into());
    }
    let mut closed = path.clone();
    if !matches!(closed.elements().last(), Some(PathEl::ClosePath)) {
        closed.close_path();
    }
    let mut kept = Vec::new();
    let mut removed = false;
    let mut was_inside = false;
    let mut first_inside = None;
    for segment in closed.segments() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol generation cancelled".into());
        }
        let cuts = intersection_parameters(segment, plane, roundoff, cancel)?;
        for interval in cuts.windows(2) {
            let (start, end) = (interval[0], interval[1]);
            let inside = plane.inside(segment.eval((start + end) * 0.5));
            first_inside.get_or_insert(inside);
            if inside {
                let mut piece = if start == 0.0 && end == 1.0 {
                    segment
                } else {
                    segment.subsegment(start..end)
                };
                if start == 0.0 {
                    set_start(&mut piece, segment.start());
                }
                if end == 1.0 {
                    set_end(&mut piece, segment.end());
                }
                if start > 0.0 {
                    let p = plane.project(piece.start());
                    check_projection(piece.start(), p, roundoff)?;
                    set_start(&mut piece, p);
                }
                if end < 1.0 {
                    let p = plane.project(piece.end());
                    check_projection(piece.end(), p, roundoff)?;
                    set_end(&mut piece, p);
                }
                if was_inside {
                    if let Some(previous) = kept.last() {
                        let previous: &PathSeg = previous;
                        check_projection(piece.start(), previous.end(), roundoff)?;
                        set_start(&mut piece, previous.end());
                    }
                }
                kept.push(piece);
                was_inside = true;
            } else {
                was_inside = false;
                removed = true;
            }
        }
    }
    if !removed {
        // A numeric extrema evaluation can undershoot a tangent endpoint slightly.
        let min = if plane.axis == 0 {
            bounds.x0
        } else {
            bounds.y0
        };
        let max = if plane.axis == 0 {
            bounds.x1
        } else {
            bounds.y1
        };
        if (plane.greater && min < plane.value - roundoff)
            || (!plane.greater && max > plane.value + roundoff)
        {
            return Err("Symbol clipping intersections could not be certified".into());
        }
        result.extend(path.elements().iter().copied());
        return Ok(());
    }
    if kept.is_empty() {
        return Ok(());
    }
    if closed.area() == 0.0 {
        return Err("Symbol clipping cannot convert an effective zero-area fill".into());
    }
    if first_inside == Some(true) && was_inside {
        let start = kept[0].start();
        let last = kept.last_mut().expect("nonempty kept segments");
        check_projection(last.end(), start, roundoff)?;
        set_end(last, start);
    }
    // Project both ends of each connector before emitting the closed contour.
    for i in 0..kept.len() {
        let next_index = (i + 1) % kept.len();
        let end = kept[i].end();
        let next = kept[next_index].start();
        if end != next {
            let a = plane.project(end);
            let b = plane.project(next);
            check_projection(end, a, roundoff)?;
            check_projection(next, b, roundoff)?;
            set_end(&mut kept[i], a);
            set_start(&mut kept[next_index], b);
        }
    }
    result.move_to(kept[0].start());
    for i in 0..kept.len() {
        let piece = kept[i];
        result.push(piece.as_path_el());
        let end = piece.end();
        let next = kept[(i + 1) % kept.len()].start();
        if end != next {
            let a = plane.project(end);
            let b = plane.project(next);
            check_projection(end, a, roundoff)?;
            check_projection(next, b, roundoff)?;
            if a != b {
                result.line_to(b);
                spans.push([
                    plane.along(a).min(plane.along(b)),
                    plane.along(a).max(plane.along(b)),
                ]);
            }
        }
        if result.elements().len() > MAX_PATH_ELEMENTS {
            return Err("Symbol clipping exceeds the contour budget".into());
        }
    }
    result.close_path();
    Ok(())
}

fn intersection_parameters(
    segment: PathSeg,
    plane: Plane,
    roundoff: f64,
    cancel: &AtomicBool,
) -> Result<Vec<f64>, String> {
    let distance = |t: f64| plane.coordinate(segment.eval(t)) - plane.value;
    let mut breaks = vec![0.0, 1.0];
    breaks.extend(segment.extrema());
    breaks.sort_by(f64::total_cmp);
    breaks.dedup();
    let mut cuts = vec![0.0, 1.0];
    for range in breaks.windows(2) {
        let (mut lo, mut hi) = (range[0], range[1]);
        let mut left = distance(lo);
        let right = distance(hi);
        if left == 0.0 && lo > 0.0 && lo < 1.0 {
            cuts.push(lo);
        }
        if right == 0.0 && hi > 0.0 && hi < 1.0 {
            cuts.push(hi);
        }
        if left == 0.0 || right == 0.0 || left.is_sign_negative() == right.is_sign_negative() {
            continue;
        }
        for iteration in 0..80 {
            if iteration % 8 == 0 && cancel.load(Ordering::Relaxed) {
                return Err("Symbol generation cancelled".into());
            }
            let mid = lo + (hi - lo) * 0.5;
            if mid == lo || mid == hi {
                break;
            }
            let value = distance(mid);
            if value == 0.0 {
                lo = mid;
                hi = mid;
                break;
            }
            if left.is_sign_negative() == value.is_sign_negative() {
                lo = mid;
                left = value;
            } else {
                hi = mid;
            }
        }
        let root = if distance(lo).abs() < distance(hi).abs() {
            lo
        } else {
            hi
        };
        if !root.is_finite() || distance(root).abs() > roundoff {
            return Err("Symbol clipping root could not be certified".into());
        }
        if root > 0.0 && root < 1.0 {
            cuts.push(root);
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    Ok(cuts)
}

fn check_projection(from: Point, to: Point, budget: f64) -> Result<(), String> {
    if !from.is_finite() || !to.is_finite() || (from - to).hypot() > budget {
        return Err(format!("Symbol clipping root exceeds the f64 roundoff budget: {from:?} -> {to:?}, budget={budget}"));
    }
    Ok(())
}
fn set_start(segment: &mut PathSeg, p: Point) {
    match segment {
        PathSeg::Line(s) => s.p0 = p,
        PathSeg::Quad(s) => s.p0 = p,
        PathSeg::Cubic(s) => s.p0 = p,
    }
}
fn set_end(segment: &mut PathSeg, p: Point) {
    match segment {
        PathSeg::Line(s) => s.p1 = p,
        PathSeg::Quad(s) => s.p2 = p,
        PathSeg::Cubic(s) => s.p3 = p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cubic_clipping_preserves_curves_and_matches_original_interior_winding() {
        let original =
            BezPath::from_svg("M-2 2 C4 -2 16 -2 22 2 L22 8 C16 12 4 12 -2 8 Z").unwrap();
        let rect = kurbo::Rect::new(0., 0., 20., 10.);
        let clipped = clip(&original, rect, &AtomicBool::new(false)).unwrap();
        let b = clipped.bounding_box();
        assert!(
            b.x0 >= -1e-12 && b.y0 >= -1e-12 && b.x1 <= 20. + 1e-12 && b.y1 <= 10. + 1e-12,
            "{b:?}"
        );
        assert!(clipped
            .elements()
            .iter()
            .any(|e| matches!(e, PathEl::CurveTo(..))));
        for y in 0..20 {
            for x in 0..40 {
                let p = Point::new(x as f64 * 0.5 + 0.25, y as f64 * 0.5 + 0.25);
                assert_eq!(original.winding(p) != 0, clipped.winding(p) != 0, "{p:?}");
            }
        }
        let inside = BezPath::from_svg("M2 2 C3 1 4 1 5 2 L5 8H2Z").unwrap();
        assert_eq!(
            clip(&inside, rect, &AtomicBool::new(false)).unwrap(),
            inside
        );
    }
    #[test]
    fn clipped_outer_region_keeps_an_interior_hole_and_rejects_split_topology() {
        let rect = kurbo::Rect::new(0., 0., 20., 10.);
        let cancel = AtomicBool::new(false);
        let ring = BezPath::from_svg("M-2 -2H22V12H-2Z M6 3V7H14V3Z").unwrap();
        let result = clip(&ring, rect, &cancel).unwrap();
        assert!((result.area() - 168.0).abs() < 1e-10, "{}", result.area());
        assert_eq!(result.winding(Point::new(10., 5.)), 0);
        let split = BezPath::from_svg("M-4 1H6V3H-2V7H6V9H-4Z").unwrap();
        assert!(clip(&split, rect, &cancel)
            .unwrap_err()
            .contains("overlapping"));
        let crossing_hole = BezPath::from_svg("M-2 -2H22V12H-2Z M-1 3V7H4V3Z").unwrap();
        assert!(clip(&crossing_hole, rect, &cancel).is_err());
    }
}
