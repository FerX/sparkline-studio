use super::{adopt, propose, RasterPolicy};
use crate::document::Document;
use kurbo::{BezPath, CubicBez, ParamCurve, PathEl, Point, Shape};
use std::path::Path;
use std::sync::atomic::AtomicBool;

fn named_path(document: &Document, name: &str) -> BezPath {
    document
        .objects
        .iter()
        .find(|object| object.name == name)
        .unwrap_or_else(|| panic!("missing migrated contour {name}"))
        .path()
}

fn assert_point(actual: Point, expected: impl Into<Point>) {
    let expected = expected.into();
    assert!(
        actual.distance(expected) < 0.001,
        "{actual:?} vs {expected:?}"
    );
}

fn samples(path: &BezPath) -> impl Iterator<Item = Point> + '_ {
    path.segments()
        .flat_map(|segment| (0..=32).map(move |index| segment.eval(f64::from(index) / 32.)))
}

#[test]
fn migrated_cad_contours_keep_dimension_topology_and_native_roundtrip() {
    let file = include_bytes!("../../fixtures/fcstd_migration/planar.svg");
    let mut document = Document::default();
    let proposal = propose(
        file,
        &document,
        RasterPolicy::VectorsOnly,
        Some(Path::new("planar.svg")),
    )
    .unwrap();
    assert_eq!(proposal.inspection().raster_image_count, 0);
    assert_eq!(proposal.inspection().vector_path_count, 8);
    assert_eq!(adopt(proposal, &mut document).unwrap(), 8);
    assert!(document
        .objects
        .iter()
        .all(|object| !object.processing_assigned));

    let plate = named_path(&document, "Plate-1");
    let bounds = plate.bounding_box();
    assert!((bounds.width() - 42.).abs() < 0.001);
    assert!((bounds.height() - 28.).abs() < 0.001);
    assert_eq!(
        plate
            .elements()
            .iter()
            .filter(|el| **el == PathEl::ClosePath)
            .count(),
        3
    );

    // The importer centers the composite; the plate fixes its common XY reference.
    let to_xy = |p: Point| Point::new(p.x - bounds.x0 - 35., bounds.y1 + 12. - p.y);
    let from_xy = |x, y| Point::new(bounds.x0 + 35. + x, bounds.y1 + 12. - y);
    assert_eq!(plate.winding(from_xy(0., 17.)).rem_euclid(2), 1);
    assert_eq!(plate.winding(from_xy(-22., 21.)).rem_euclid(2), 0);
    assert_eq!(plate.winding(from_xy(-3., 31.)).rem_euclid(2), 0);

    let cubic = named_path(&document, "OpenCurve-2");
    let [PathEl::MoveTo(start), PathEl::CurveTo(first, second, end)] = cubic.elements() else {
        panic!("the cubic must remain one open segment");
    };
    for (actual, expected) in [
        (*start, (0., 53.)),
        (*first, (15., 53.)),
        (*second, (12., 63.)),
        (*end, (22., 63.)),
    ] {
        assert_point(to_xy(actual), expected);
    }

    let circle = named_path(&document, "Circle-3");
    assert_eq!(circle.elements().last(), Some(&PathEl::ClosePath));
    for p in samples(&circle).map(to_xy) {
        assert!(
            (p.distance(Point::new(24., 35.)) - 8.).abs() < 0.005,
            "{p:?}"
        );
    }
    let arc = named_path(&document, "OpenArc-4");
    assert!(!arc.elements().contains(&PathEl::ClosePath));
    for p in samples(&arc).map(to_xy) {
        assert!(
            (p.distance(Point::new(38., 19.)) - 5.).abs() < 0.005 && p.y >= 18.999,
            "{p:?}"
        );
    }

    let (sin, cos) = 31_f64.to_radians().sin_cos();
    let placed = |p: Point| {
        let x = p.x + 6.25;
        let y = p.y + 2.5;
        Point::new(54.25 + x * cos - y * sin, 37.5 + x * sin + y * cos)
    };
    let ellipse = named_path(&document, "Positioned-5");
    let center = placed(Point::ORIGIN);
    for p in samples(&ellipse).map(to_xy) {
        let delta = p - center;
        let x = delta.x * cos + delta.y * sin;
        let y = -delta.x * sin + delta.y * cos;
        let normalized = (x / 9.).hypot(y / 4.);
        assert!((normalized - 1.).abs() * 9. < 0.005, "{p:?}");
    }
    let reverse_wire = named_path(&document, "Positioned-6");
    assert!(!reverse_wire.elements().contains(&PathEl::ClosePath));
    let first = reverse_wire.segments().next().unwrap();
    let last = reverse_wire.segments().last().unwrap();
    assert_point(to_xy(first.start()), placed(Point::new(8., -12.)));
    assert_point(to_xy(last.end()), placed(Point::new(0., -11.)));

    let trimmed = named_path(&document, "Positioned-7");
    let [PathEl::MoveTo(start), PathEl::CurveTo(first, second, end)] = trimmed.elements() else {
        panic!("the trimmed cubic must remain one open segment");
    };
    let expected = CubicBez::new((4., 8.), (6., 13.), (10., 12.), (17., 9.)).subsegment(0.2..0.8);
    for (actual, expected) in [
        (*start, expected.p3),
        (*first, expected.p2),
        (*second, expected.p1),
        (*end, expected.p0),
    ] {
        assert_point(to_xy(actual), placed(expected));
    }

    let spline = named_path(&document, "Spline-8");
    let [PathEl::MoveTo(start), PathEl::CurveTo(_, _, knot), PathEl::CurveTo(_, _, end)] =
        spline.elements()
    else {
        panic!("the spline must contain two open cubic segments");
    };
    // Source kernel evaluations at 0.1, the internal knot 0.45, and 0.9.
    assert_point(to_xy(*start), (48.37377229, 6.74973937));
    assert_point(to_xy(*knot), (54.41, 8.17));
    assert_point(to_xy(*end), (64.33589782, 6.67435011));

    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("migrated.spark");
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&document, &target, None, &cancel).unwrap();
    assert_eq!(
        crate::project_storage::load(&target, &cancel)
            .unwrap()
            .document,
        document
    );
}
