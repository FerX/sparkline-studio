use super::*;
use Mode::*;
fn at(x: f64, y: f64) -> Pick {
    Pick::at(Point::new(x, y))
}
fn line(mode: Mode, points: &[Pick], v: Values) -> Line {
    match construct(mode, points, v, [100., 50.]).unwrap()[0] {
        Primitive::Line(l) => l,
        _ => panic!("expected a line"),
    }
}
#[test]
fn lines_and_coordinates_are_page_space() {
    let v = Values {
        exact: true,
        x: 18.75,
        y: 25.123456,
        angle: 90.,
        length: 40.002,
        ..Values::default()
    };
    let p = at(10., 15.);
    let h = line(Horizontal, &[p], v);
    assert_eq!(h.p0.y, v.y);
    assert!(h.p0.x < 0. && h.p1.x > 100.);
    assert_eq!(line(Vertical, &[p], v).p0.x, v.x);
    assert_eq!(line(Horizontal, &[p], Values::default()).p0.y, 15.);
    let s = line(Segment, &[p], v);
    assert!(s.p1.distance(Point::new(10., -25.002)) < 1e-10);
    let a = line(Angle, &[p], v);
    assert!((a.p0.x - 10.).abs() < 1e-10);
    let t = line(Through, &[p, at(40., 45.)], v);
    assert!((t.p0.y - t.p0.x - 5.).abs() < 1e-10);
    let b = line(Bisector, &[at(0., 1.), at(0., 0.), at(900., 0.)], v);
    assert!((b.p0.y - b.p0.x).abs() < 1e-10);
}
#[test]
fn parallel_and_perpendicular_work_on_both_sides_of_rotated_lines() {
    let v = Values::default();
    let base = Line::new((1., 1.), (4., 5.));
    let pick = Pick {
        point: base.p0,
        primitive: Some(Primitive::Line(base)),
    };
    let d = unit(base.p1 - base.p0).unwrap();
    let n = normal(d);
    for sign in [-1., 1.] {
        let p = Pick::at(base.p0 + n * (3. * sign));
        let offset = line(Parallel, &[pick, p], v);
        assert!(((offset.p0 - base.p0).dot(n) - 10. * sign).abs() < 1e-10);
        let perp = line(Perpendicular, &[pick, p], v);
        assert!((perp.p1 - p.point).dot(d).abs() < 1e-10);
    }
}
#[test]
fn invalid_inputs_cannot_produce_a_partial_guide() {
    let a = at(0., 0.);
    let invalid = |m, p: &[Pick]| construct(m, p, Values::default(), [10., 10.]).is_err();
    assert!(invalid(Through, &[a, a]));
    assert!(invalid(Bisector, &[at(1., 0.), a, at(2., 0.)]));
    assert!(invalid(Bisector, &[at(-3., 0.), a, at(5., 0.)]));
    assert!(invalid(Parallel, &[a, a]));
    assert!(invalid(Axes, &[at(f64::NAN, 0.)]));
    assert!(invalid(Segment, &[]));
}

#[test]
fn native_round_modes_have_explicit_extents_and_sides() {
    let v = Values::default();
    let center = at(10., 10.);
    let a = at(0., 10.);
    let b = at(10., 0.);
    let c = at(20., 10.);
    let round = |m, ps: &[Pick], v| match construct(m, ps, v, [90., 70.]).unwrap()[0] {
        Primitive::Round(r) => r,
        _ => panic!(),
    };
    assert_eq!(round(Radius, &[center], v), round(Diameter, &[center], v));
    let circle = round(ThreePoints, &[a, b, c], v);
    assert!(circle.full() && circle.center.distance(center.point) < EPS);
    let arc = round(ArcThree, &[a, b, c], v);
    assert!(arc.at(0.5).distance(b.point) < EPS);
    for reverse in [true, false] {
        let half = round(Half, &[a, c], Values { reverse, ..v });
        assert_eq!(half.parameter(b.point).is_some(), !reverse);
    }
    let origin = Pick {
        point: a.point,
        primitive: Some(Primitive::Round(circle)),
    };
    assert_eq!(round(Concentric, &[origin, center], v).radius, 5.);
    assert_eq!(round(Concentric, &[origin, at(40., 40.)], v).radius, 15.);
    assert!(construct(ArcThree, &[a, center, c], v, [90., 70.]).is_err());
    assert!(construct(Half, &[a, a], v, [90., 70.]).is_err());
}
