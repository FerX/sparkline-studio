use super::*;
use kurbo::{ParamCurveNearest, Shape};

pub(super) fn run(operator: &PathOperator, path: &BezPath) -> Result<BezPath, EffectError> {
    let cancel = AtomicBool::new(false);
    operator.apply(
        path,
        &Limits {
            cancel: &cancel,
            maximum: 100_000,
            stage: 0,
        },
    )
}

pub(super) fn distance(path: &BezPath, point: Point) -> f64 {
    path.segments()
        .map(|s| s.nearest(point, 1e-12).distance_sq)
        .fold(f64::INFINITY, f64::min)
        .sqrt()
}

/// Largest sampled distance of either path from the other.
fn hausdorff(a: &BezPath, b: &BezPath) -> f64 {
    let one_way = |from: &BezPath, to: &BezPath| {
        from.segments()
            .flat_map(|s| (0..=40).map(move |i| s.eval(f64::from(i) / 40.0)))
            .map(|p| distance(to, p))
            .fold(0.0, f64::max)
    };
    one_way(a, b).max(one_way(b, a))
}

fn simplify(tolerance_mm: f64) -> PathOperator {
    PathOperator::Simplify {
        tolerance_mm,
        corner_radians: 30f64.to_radians(),
    }
}

fn flattened(path: &BezPath, tolerance: f64) -> BezPath {
    let mut result = BezPath::new();
    kurbo::flatten(path.elements().iter().copied(), tolerance, |e| {
        result.push(e)
    });
    result
}

#[test]
fn simplify_turns_a_flattened_circle_into_a_few_curves_within_tolerance_713() {
    let circle = kurbo::Circle::new((40.0, 30.0), 25.0).to_path(1e-9);
    let polygon = flattened(&circle, 0.001);
    assert!(polygon.elements().len() > 200);
    for tolerance in [0.01, 0.05, 0.5] {
        let result = run(&simplify(tolerance), &polygon).unwrap();
        assert!(
            result.elements().len() <= 20,
            "{tolerance}: {}",
            result.elements().len()
        );
        let gap = hausdorff(&polygon, &result);
        assert!(gap <= tolerance, "{tolerance}: {gap}");
        assert!(matches!(result.elements().last(), Some(PathEl::ClosePath)));
    }
}

#[test]
fn simplify_keeps_corners_open_ends_and_contours_713() {
    let mut path = kurbo::Rect::new(0.0, 0.0, 40.0, 20.0).to_path(0.001);
    // A wavy open contour made of many short chords, plus an untouched curve.
    path.move_to((0.0, 40.0));
    for i in 1..=400 {
        let x = f64::from(i) * 0.25;
        path.line_to((x, 40.0 + 6.0 * (x / 12.0).sin()));
    }
    path.move_to((0.0, 60.0));
    path.curve_to((10.0, 80.0), (30.0, 40.0), (40.0, 60.0));
    let result = run(&simplify(0.02), &path).unwrap();
    assert!(hausdorff(&path, &result) <= 0.02);
    assert!(result.elements().len() < 40, "{}", result.elements().len());
    let parts = contours(&result);
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0].segments.len(), 4);
    assert!(parts[0].closed && !parts[1].closed);
    assert_eq!(parts[1].segments[0].start(), Point::new(0.0, 40.0));
    assert_eq!(
        parts[2].segments,
        contours(&path)[2].segments,
        "a single curve must stay original"
    );
}

#[test]
fn simplify_honours_cancellation_capacity_and_input_validation_713() {
    let polygon = flattened(&kurbo::Circle::new((0.0, 0.0), 25.0).to_path(1e-9), 0.001);
    let cancel = AtomicBool::new(true);
    let limits = Limits {
        cancel: &cancel,
        maximum: 100_000,
        stage: 3,
    };
    assert!(matches!(
        simplify(0.01).apply(&polygon, &limits),
        Err(EffectError::Cancelled)
    ));
    let cancel = AtomicBool::new(false);
    let limits = Limits {
        cancel: &cancel,
        maximum: 3,
        stage: 3,
    };
    assert!(matches!(
        simplify(0.01).apply(&polygon, &limits),
        Err(EffectError::OutputCapacity { maximum: 3 })
    ));
    assert!(matches!(
        run(&simplify(0.0), &polygon),
        Err(EffectError::InvalidStage { .. })
    ));
}

fn roughen(seed: u32, smooth: bool) -> PathOperator {
    PathOperator::Roughen {
        amplitude_mm: 0.8,
        segment_mm: 5.0,
        seed,
        smooth,
    }
}

#[test]
fn roughen_is_repeatable_bounded_and_keeps_contours_713() {
    let mut path = kurbo::Rect::new(0.0, 0.0, 40.0, 20.0).to_path(0.001);
    path.move_to((0.0, 40.0));
    path.line_to((40.0, 40.0));
    let first = run(&roughen(7, false), &path).unwrap();
    assert_eq!(first, run(&roughen(7, false), &path).unwrap());
    assert_ne!(first, run(&roughen(8, false), &path).unwrap());
    let parts = contours(&first);
    assert_eq!(parts.len(), 2);
    assert!(parts[0].closed && !parts[1].closed);
    // 8 + 4 + 8 + 4 steps around the rectangle, 8 along the line.
    assert_eq!(parts[0].segments.len(), 24);
    assert_eq!(parts[1].segments.len(), 8);
    assert_eq!(parts[1].segments[0].start(), Point::new(0.0, 40.0));
    assert_eq!(parts[1].segments[7].end(), Point::new(40.0, 40.0));
    for segment in parts.iter().flat_map(|c| &c.segments) {
        assert!(distance(&path, segment.start()) <= 0.8 + 1e-9);
    }
    let smooth = run(&roughen(7, true), &path).unwrap();
    assert!(smooth
        .elements()
        .iter()
        .any(|e| matches!(e, PathEl::CurveTo(..))));
    let cancel = AtomicBool::new(false);
    let limits = Limits {
        cancel: &cancel,
        maximum: 10,
        stage: 0,
    };
    assert!(matches!(
        roughen(1, false).apply(&path, &limits),
        Err(EffectError::OutputCapacity { .. })
    ));
}

fn knot(swap: bool) -> PathOperator {
    PathOperator::Knot { gap_mm: 2.0, swap }
}

#[test]
fn knot_opens_one_gap_per_crossing_and_alternates_713() {
    // Two squares overlapping at a corner cross twice.
    let mut path = kurbo::Rect::new(0.0, 0.0, 20.0, 20.0).to_path(0.001);
    for element in kurbo::Rect::new(10.0, 10.0, 30.0, 30.0)
        .to_path(0.001)
        .elements()
    {
        path.push(*element);
    }
    for swap in [false, true] {
        let result = run(&knot(swap), &path).unwrap();
        let parts = contours(&result);
        // One cut in each square leaves each as a single open strand.
        assert_eq!(parts.len(), 2, "{result:?}");
        assert!(parts.iter().all(|c| !c.closed));
        for crossing in [Point::new(20.0, 10.0), Point::new(10.0, 20.0)] {
            // Exactly one strand still passes through each crossing.
            let through = parts
                .iter()
                .filter(|c| {
                    c.segments
                        .iter()
                        .any(|s| s.nearest(crossing, 1e-9).distance_sq < 1e-6)
                })
                .count();
            assert_eq!(through, 1, "{swap} {crossing:?}");
        }
        let removed: f64 = path.perimeter(1e-6) - result.perimeter(1e-6);
        assert!((removed - 4.0).abs() < 1e-3, "{removed}");
    }
    assert_ne!(
        run(&knot(false), &path).unwrap(),
        run(&knot(true), &path).unwrap()
    );
}

#[test]
fn knot_cuts_a_self_crossing_curve_and_leaves_plain_shapes_alone_713() {
    let rectangle = kurbo::Rect::new(0.0, 0.0, 20.0, 20.0).to_path(0.001);
    let untouched = run(&knot(false), &rectangle).unwrap();
    assert!(contours(&untouched)[0].closed);
    // Four nodes stay four nodes: the closing edge is not repeated.
    assert_eq!(untouched.elements().len(), 5, "{untouched:?}");
    assert!(hausdorff(&rectangle, &untouched) < 1e-9);
    // A single looping cubic that crosses itself once.
    let mut looped = BezPath::new();
    looped.move_to((0.0, 0.0));
    looped.curve_to((80.0, 60.0), (-40.0, 60.0), (40.0, 0.0));
    let result = run(&knot(false), &looped).unwrap();
    assert_eq!(contours(&result).len(), 2, "{result:?}");
    for segment in result.segments() {
        for i in 0..=20 {
            assert!(distance(&looped, segment.eval(f64::from(i) / 20.0)) < 1e-4);
        }
    }
    // A crossing through shared polyline nodes is counted once.
    let mut cross = BezPath::new();
    cross.move_to((0.0, 0.0));
    cross.line_to((10.0, 10.0));
    cross.line_to((20.0, 20.0));
    cross.move_to((0.0, 20.0));
    cross.line_to((10.0, 10.0));
    cross.line_to((20.0, 0.0));
    let result = run(&knot(false), &cross).unwrap();
    assert_eq!(contours(&result).len(), 3, "{result:?}");
}

fn triangle() -> BezPath {
    let mut path = BezPath::new();
    path.move_to((10.0, 0.0));
    path.line_to((20.0, 0.0));
    path.quad_to((18.0, 4.0), (10.0, 6.0));
    path.close_path();
    path
}

#[test]
fn mirror_reflects_exactly_and_keeps_winding_713() {
    let source = triangle();
    let operator = PathOperator::Mirror {
        origin: Point::new(25.0, 0.0),
        angle: std::f64::consts::FRAC_PI_2,
        keep_original: true,
    };
    let result = run(&operator, &source).unwrap();
    assert_eq!(contours(&result).len(), 2);
    let bounds = result.bounding_box();
    assert!((bounds.x0 - 10.0).abs() < 1e-9 && (bounds.x1 - 40.0).abs() < 1e-9);
    // Same signed area twice: the reflected copy does not cancel the original.
    assert!((result.area() - 2.0 * source.area()).abs() < 1e-6);
    for segment in source.segments() {
        let p = segment.eval(0.37);
        assert!(distance(&result, Point::new(50.0 - p.x, p.y)) < 1e-6);
    }
    let alone = PathOperator::Mirror {
        origin: Point::new(25.0, 0.0),
        angle: std::f64::consts::FRAC_PI_2,
        keep_original: false,
    };
    assert_eq!(contours(&run(&alone, &source).unwrap()).len(), 1);
}

#[test]
fn rotation_places_copies_around_the_centre_713() {
    let source = triangle();
    let rotate = |mirror_alternate| PathOperator::Rotate {
        center: Point::ORIGIN,
        copies: 6,
        step: std::f64::consts::TAU / 6.0,
        mirror_alternate,
    };
    for alternate in [false, true] {
        let result = run(&rotate(alternate), &source).unwrap();
        assert_eq!(contours(&result).len(), 6);
        assert!((result.area() - 6.0 * source.area()).abs() < 1e-6);
        // Every copy keeps the same distance from the centre.
        for contour in contours(&result) {
            let radius = contour
                .segments
                .iter()
                .map(|s| s.start().to_vec2().hypot())
                .fold(0.0, f64::max);
            assert!((radius - 20.0).abs() < 1e-6, "{radius}");
        }
    }
    assert_ne!(
        run(&rotate(false), &source).unwrap(),
        run(&rotate(true), &source).unwrap()
    );
    let cancel = AtomicBool::new(false);
    let limits = Limits {
        cancel: &cancel,
        maximum: 12,
        stage: 0,
    };
    assert!(matches!(
        rotate(false).apply(&source, &limits),
        Err(EffectError::OutputCapacity { .. })
    ));
}

fn hinge(angle: f64, keep_outline: bool) -> PathOperator {
    PathOperator::Hinge(super::hinge::Hinge {
        cut_mm: 16.0,
        bridge_mm: 4.0,
        spacing_mm: 2.0,
        angle,
        keep_outline,
    })
}

#[test]
fn hinge_staggers_slits_inside_the_outline_713() {
    let panel = kurbo::Rect::new(0.0, 0.0, 20.0, 50.0).to_path(0.001);
    let result = run(&hinge(0.0, false), &panel).unwrap();
    let parts = contours(&result);
    let mut columns = std::collections::BTreeMap::<i64, Vec<(f64, f64)>>::new();
    for contour in &parts {
        assert!(!contour.closed && contour.segments.len() == 1);
        let (a, b) = (contour.segments[0].start(), contour.segments[0].end());
        assert_eq!(a.x, b.x);
        assert!(a.x > 0.0 && a.x < 20.0);
        assert!(a.y >= -1e-9 && b.y <= 50.0 + 1e-9);
        assert!(b.y - a.y <= 16.0 + 1e-9);
        columns
            .entry((a.x * 1000.0).round() as i64)
            .or_default()
            .push((a.y, b.y));
    }
    assert_eq!(columns.len(), 9);
    let columns: Vec<_> = columns.into_values().collect();
    for column in &columns {
        for pair in column.windows(2) {
            assert!((pair[1].0 - pair[0].1 - 4.0).abs() < 1e-9, "{column:?}");
        }
    }
    // A bridge of one column faces a slit of the next.
    for pair in columns.windows(2) {
        for gap in pair[0].windows(2) {
            let middle = 0.5 * (gap[0].1 + gap[1].0);
            assert!(pair[1].iter().any(|(a, b)| *a < middle && middle < *b));
        }
    }
    let outlined = run(&hinge(0.0, true), &panel).unwrap();
    assert_eq!(contours(&outlined).len(), parts.len() + 1);
}

#[test]
fn hinge_turns_with_its_angle_skips_holes_and_needs_a_closed_outline_713() {
    let mut ring = kurbo::Circle::new((0.0, 0.0), 30.0).to_path(1e-6);
    for element in kurbo::Circle::new((0.0, 0.0), 10.0)
        .to_path(1e-6)
        .elements()
    {
        ring.push(*element);
    }
    for angle in [0.0, std::f64::consts::FRAC_PI_2, 0.7] {
        let result = run(&hinge(angle, false), &ring).unwrap();
        for contour in contours(&result) {
            for i in 0..=10 {
                let p = contour.segments[0].eval(f64::from(i) / 10.0);
                let radius = p.to_vec2().hypot();
                assert!(radius > 10.0 - 0.02 && radius < 30.0 + 0.02, "{radius}");
            }
        }
    }
    let mut open = BezPath::new();
    open.move_to((0.0, 0.0));
    open.line_to((10.0, 10.0));
    assert!(matches!(
        run(&hinge(0.0, false), &open),
        Err(EffectError::InvalidStage { .. })
    ));
}

#[test]
#[ignore = "measurement"]
fn report_operator_times_713() {
    // 20 000 chords along 40 circles, about 7.5 metres of outline.
    let mut path = BezPath::new();
    for index in 0..40 {
        let center = (f64::from(index % 8) * 70.0, f64::from(index / 8) * 70.0);
        for element in
            flattened(&kurbo::Circle::new(center, 30.0).to_path(1e-9), 0.00006).elements()
        {
            path.push(*element);
        }
    }
    let operators = [
        simplify(0.05),
        simplify(0.01),
        knot(false),
        roughen(1, true),
        hinge(0.0, true),
    ];
    for operator in operators {
        let started = std::time::Instant::now();
        let result = run(&operator, &path).map(|p| p.elements().len());
        eprintln!(
            "{} {} -> {result:?} in {:?}",
            operator.code(),
            path.elements().len(),
            started.elapsed()
        );
    }
}
