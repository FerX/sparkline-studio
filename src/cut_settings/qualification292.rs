//! Exact retained-oracle comparisons for contour ownership changes.
use super::*;
#[path = "oracle292.rs"]
mod oracle;

fn square(x: f64, y: f64, size: f64) -> Vec<Point> {
    vec![
        Point::new(x, y),
        Point::new(x + size, y),
        Point::new(x + size, y + size),
        Point::new(x, y + size),
        Point::new(x, y),
    ]
}

#[test]
fn clean_contours_borrow_and_dedup_preserves_exact_old_points_292() {
    let cancel = AtomicBool::new(false);
    let clean = square(0., 0., 10.);
    let borrowed = clean_points(&clean, &cancel).unwrap();
    assert!(matches!(borrowed, Cow::Borrowed(_)));
    assert_eq!(borrowed.as_ptr(), clean.as_ptr());
    let cases = [
        vec![Point::ZERO; 2],
        vec![Point::ZERO, Point::new(1e-13, 0.), Point::new(1., 0.)],
        vec![Point::ZERO, Point::new(f64::NAN, 0.)],
        clean,
    ];
    for points in cases {
        assert_eq!(
            clean_points(&points, &cancel).map(Cow::into_owned),
            oracle::clean_points(&points)
        );
    }
    assert!(scratch::<Point>(usize::MAX).is_err());
}

#[test]
fn classification_matches_legacy_on_separated_nested_touching_and_invalid_contours_292() {
    let cancel = AtomicBool::new(false);
    for scale in [0.001, 1., 100.] {
        for gap in [-1., 0., 1e-8, 1e-6, 0.1, 20.] {
            for reversed in [false, true] {
                let outer = square(0., 0., 10. * scale);
                let mut other = square((10. + gap) * scale, 0., 2. * scale);
                if reversed {
                    other.reverse();
                }
                let contours = vec![outer, other];
                assert_eq!(
                    classify_inner_contours(&contours, 1e-7, &cancel),
                    oracle::classify_inner_contours(&contours, 1e-7, &cancel)
                );
            }
        }
        let contours = vec![square(0., 0., 10. * scale), square(scale, scale, scale)];
        assert_eq!(
            classify_inner_contours(&contours, 1e-7, &cancel),
            oracle::classify_inner_contours(&contours, 1e-7, &cancel)
        );
    }
    for contours in [
        vec![],
        vec![vec![Point::ZERO]],
        vec![vec![Point::ZERO, Point::new(1., 0.)]],
        vec![vec![Point::ZERO, Point::new(f64::INFINITY, 0.)]],
    ] {
        assert_eq!(
            classify_inner_contours(&contours, 1e-7, &cancel),
            oracle::classify_inner_contours(&contours, 1e-7, &cancel)
        );
    }
}

#[test]
fn manual_projection_matches_exact_minimum_tie_dedup_and_refusal_292() {
    let cancel = AtomicBool::new(false);
    for scale in [0.001, 1., 100.] {
        let points = square(0., 0., 10. * scale);
        for anchors in [
            vec![],
            vec![points[0]],
            vec![points[0], points[0]],
            vec![Point::new(5. * scale, 0.)],
            vec![Point::new(5. * scale, 5. * scale)],
            vec![Point::new(20. * scale, 20. * scale)],
        ] {
            for tolerance in [0., 0.01, 1000.] {
                assert_eq!(
                    project_manual_centers(&points, &anchors, tolerance, &cancel),
                    oracle::project_manual_centers(&points, &anchors, tolerance, &cancel)
                );
            }
        }
    }
}

#[test]
fn cancellation_refuses_clean_projection_and_classification_without_results_292() {
    let points = square(0., 0., 10.);
    let cancel = AtomicBool::new(true);
    assert_eq!(clean_points(&points, &cancel).unwrap_err(), "Cancelled");
    assert_eq!(
        project_manual_centers(&points, &[Point::ZERO], 0.01, &cancel).unwrap_err(),
        "Cancelled"
    );
    assert_eq!(
        classify_inner_contours(&[points], 1e-7, &cancel).unwrap_err(),
        "Cancelled"
    );
}

#[test]
#[ignore = "Explicit same-process old/new timing comparison"]
fn contour_work_benchmark_292() {
    use std::{hint::black_box, time::Instant};
    let cancel = AtomicBool::new(false);
    let contours: Vec<_> = (0..600)
        .map(|i| square((i % 30) as f64 * 12., (i / 30) as f64 * 12., 10.))
        .collect();
    let mut old = Vec::new();
    let mut new = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        let expected =
            oracle::classify_inner_contours(black_box(&contours), 1e-7, &cancel).unwrap();
        old.push(start.elapsed().as_secs_f64() * 1000.);
        let start = Instant::now();
        let actual = classify_inner_contours(black_box(&contours), 1e-7, &cancel).unwrap();
        new.push(start.elapsed().as_secs_f64() * 1000.);
        assert_eq!(actual, expected);
    }
    println!(
        "CONTOUR292 {}",
        serde_json::json!({"profile":"debug","contours":600,"edges_per_contour":4,"runs":5,"old_ms":old,"new_ms":new,"exact_outputs":true})
    );
}
