//! Independent endpoint-boundary regressions before node trim/extend integration.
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
fn endpoint_trim_accepts_a_transverse_intersection_at_an_internal_vertex() {
    let target = source(1, &[(0., 0.), (5., 0.), (10., 0.)]);
    let boundary = source(2, &[(5., -2.), (5., 2.)]);
    for (endpoint, first, last) in [
        (Endpoint::Start, Point::new(5., 0.), Point::new(10., 0.)),
        (Endpoint::End, Point::new(0., 0.), Point::new(5., 0.)),
    ] {
        let result = trim_or_extend(&target, endpoint, &boundary, 1e-6).unwrap();
        let segments: Vec<_> = result.replacements[0].segments().collect();
        assert_eq!(segments.first().unwrap().start(), first);
        assert_eq!(segments.last().unwrap().end(), last);
        assert_eq!(segments.len(), 1);
    }
}
#[test]
fn endpoint_trim_rejects_partial_overlap_in_both_orientations() {
    let target = source(1, &[(0., 0.), (10., 0.)]);
    for boundary in [
        source(2, &[(5., 0.), (15., 0.)]),
        source(2, &[(15., 0.), (5., 0.)]),
    ] {
        let result = trim_or_extend(&target, Endpoint::Start, &boundary, 1e-4);
        assert!(
            result.is_err(),
            "An overlap must not authorize an arbitrary endpoint trim: {result:?}"
        );
    }
}
#[test]
fn endpoint_trim_rejects_a_tangent_instead_of_removing_half_the_curve() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.curve_to((0., 10.), (10., 10.), (10., 0.));
    let target = PathSource { object_id: 1, path };
    let boundary = source(2, &[(-5., 7.5), (15., 7.5)]);
    let result = trim_or_extend(&target, Endpoint::Start, &boundary, 1e-4);
    assert!(
        result.is_err(),
        "Tangent contact must not be classified as a crossing: {result:?}"
    );
}

#[test]
fn vertex_trim_preserves_surviving_cubic_controls_verbatim() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.line_to((5., 0.));
    path.curve_to((6., 2.), (9., 2.), (10., 0.));
    let target = PathSource {
        object_id: 1,
        path: path.clone(),
    };
    let result = trim_or_extend(
        &target,
        Endpoint::Start,
        &source(2, &[(5., -3.), (5., 3.)]),
        1e-6,
    )
    .unwrap();
    assert_eq!(
        result.replacements[0].elements(),
        &[PathEl::MoveTo(Point::new(5., 0.)), path.elements()[2]]
    );
    assert_eq!(target.path, path);
}

#[test]
fn vertex_trim_is_invariant_under_axis_rotation_reflection_and_translation() {
    let target = source(1, &[(0., 0.), (5., 0.), (10., 0.)]);
    let boundary = source(2, &[(5., -2.), (5., 2.)]);
    let transform = kurbo::Affine::new([0., -2., 3., 0., 40., 50.]);
    let transformed = PathSource {
        object_id: 1,
        path: transform * &target.path,
    };
    let transformed_boundary = PathSource {
        object_id: 2,
        path: transform * &boundary.path,
    };
    let result =
        trim_or_extend(&transformed, Endpoint::Start, &transformed_boundary, 1e-6).unwrap();
    assert_eq!(
        result.replacements[0].elements(),
        &[
            PathEl::MoveTo(transform * Point::new(5., 0.)),
            PathEl::LineTo(transform * Point::new(10., 0.))
        ]
    );
}

#[test]
fn short_source_line_at_large_coordinates_extends_without_sampled_tangent_loss() {
    let x = 1e12;
    let target = source(1, &[(x, 0.), (x + 0.25, 0.)]);
    let boundary = source(2, &[(x + 1., -2.), (x + 1., 2.)]);
    let result = trim_or_extend(&target, Endpoint::End, &boundary, 1e-6).unwrap();
    assert_eq!(
        result.replacements[0].segments().last().unwrap().end(),
        Point::new(x + 1., 0.)
    );
    assert_eq!(
        result.replacements[0].elements()[0],
        PathEl::MoveTo(Point::new(x, 0.))
    );
}

#[test]
fn endpoint_requests_reject_nonfinite_cancelled_and_combined_overbudget_sources() {
    let target = source(1, &[(0., 0.), (5., 0.)]);
    let boundary = source(2, &[(8., -2.), (8., 2.)]);
    let bad = source(2, &[(f64::NAN, 0.), (8., 2.)]);
    assert!(trim_or_extend(&target, Endpoint::End, &bad, 1e-6)
        .unwrap_err()
        .contains("finite"));
    let request = PathEditRequest::TrimExtend {
        target: target.clone(),
        endpoint: Endpoint::End,
        boundary: boundary.clone(),
        tolerance_mm: 1e-6,
    };
    assert!(evaluate(&request, &AtomicBool::new(true))
        .unwrap_err()
        .contains("cancelled"));
    let points: Vec<_> = (0..4096).map(|i| (i as f64, 0.)).collect();
    let many = source(1, &points);
    let two_edges = source(2, &[(8., -2.), (8., 2.), (9., 3.)]);
    assert!(trim_or_extend(&many, Endpoint::End, &two_edges, 1e-6)
        .unwrap_err()
        .contains("4,096"));
}

#[test]
fn endpoint_extension_rejects_overflow_before_intersecting_a_nonfinite_ray() {
    let target = source(1, &[(1e308, 0.), (1.1e308, 0.)]);
    let boundary = source(2, &[(1.5e308, -2.), (1.5e308, 2.)]);
    assert!(trim_or_extend(&target, Endpoint::End, &boundary, 1e-6).is_err());
}

#[test]
#[ignore = "Explicit coordinator-only native endpoint fixture writer"]
fn write_endpoint515_native_fixtures() {
    let dir = std::path::PathBuf::from(std::env::var("SPARKLINE_ENDPOINT_FIXTURE_DIR").unwrap());
    std::fs::create_dir(&dir).unwrap();
    let vertex = source(1, &[(50., 60.), (100., 60.), (150., 60.)]).path;
    let mut tangent = BezPath::new();
    tangent.move_to((50., 80.));
    tangent.curve_to((50., 120.), (150., 120.), (150., 80.));
    for (name, target, boundary) in [
        (
            "vertex",
            vertex,
            source(2, &[(100., 30.), (100., 100.)]).path,
        ),
        (
            "tangent",
            tangent,
            source(2, &[(30., 110.), (170., 110.)]).path,
        ),
        (
            "overlap",
            source(1, &[(50., 60.), (150., 60.)]).path,
            source(2, &[(100., 60.), (200., 60.)]).path,
        ),
    ] {
        let mut doc = crate::document::Document::default();
        for (label, path) in [("Target", target), ("Boundary", boundary)] {
            let id = doc.add(
                label,
                crate::document::Geometry::Rectangle,
                [0., 0.],
                [1., 1.],
            );
            let proposal = PathEditProposal {
                source_ids: vec![id],
                replacements: vec![path],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 1e-6,
                diagnostics: vec![],
            };
            crate::commands::path_editing::adopt_paths(&mut doc, &proposal).unwrap();
        }
        doc.save(&dir.join(format!("endpoint515-{name}.spark")))
            .unwrap();
    }
}

#[test]
fn extension_ray_tangent_is_not_an_authorized_boundary_crossing() {
    let target = source(1, &[(0., 0.), (5., 0.)]);
    let mut path = BezPath::new();
    path.move_to((6., 2.));
    path.curve_to((6., -2. / 3.), (10., -2. / 3.), (10., 2.));
    let boundary = PathSource { object_id: 2, path };
    assert!(
        trim_or_extend(&target, Endpoint::End, &boundary, 1e-6).is_err(),
        "A tangent beyond the endpoint is not a separating boundary"
    );
}
#[test]
fn shared_boundary_vertex_is_one_extension_hit_not_two_ambiguous_hits() {
    let target = source(1, &[(0., 0.), (5., 0.)]);
    let boundary = source(2, &[(8., -2.), (8., 0.), (8., 2.)]);
    let result = trim_or_extend(&target, Endpoint::End, &boundary, 1e-6).unwrap();
    assert_eq!(
        result.replacements[0].segments().last().unwrap().end(),
        Point::new(8., 0.)
    );
}
#[test]
fn curved_extension_uses_the_exact_source_endpoint_tangent() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    path.curve_to((0., 1.), (4., 0.), (5., 0.));
    let target = PathSource { object_id: 1, path };
    let boundary = source(2, &[(8., -1.), (8., 1.)]);
    let result = trim_or_extend(&target, Endpoint::End, &boundary, 1e-6).unwrap();
    assert_eq!(
        result.replacements[0].segments().last().unwrap().end(),
        Point::new(8., 0.)
    );
}
