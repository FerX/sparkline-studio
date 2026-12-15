use super::*;
fn circle(x: f64, y: f64, r: f64) -> Primitive {
    Primitive::Round(Round::circle(Point::new(x, y), r))
}
fn line(x: f64, y: f64, u: f64, v: f64) -> Primitive {
    Primitive::Line(Line::new((x, y), (u, v)))
}
fn has(edges: &[Primitive], fixed: Option<f64>, x: f64, y: f64, r: f64) {
    let solutions = candidates(edges, fixed).unwrap();
    assert!(
        solutions
            .iter()
            .any(|a| a.center.distance(Point::new(x, y)) < 1e-6 && (a.radius - r).abs() < 1e-6),
        "{solutions:?}"
    );
}
#[test]
fn three_thirty_millimetre_circles_resolve_the_diameter_in_a_large_frame() {
    for d in [0., 1000000.] {
        let edges = [
            circle(d + 24., d + 51., 15.),
            circle(d + 66., d + 51., 15.),
            circle(d + 45., d + 16., 15.),
        ];
        has(&edges, None, d + 45., d + 39.8, 8.8);
        let mut picks = edges
            .map(|e| Pick {
                point: Point::ORIGIN,
                primitive: Some(e),
            })
            .to_vec();
        picks.push(Pick::at(Point::new(d + 45., d + 40.)));
        let Primitive::Round(c) = choose(Mode::TangentThree, &picks, Values::default()).unwrap()
        else {
            panic!()
        };
        assert!((c.radius * 2. - 17.6).abs() < 1e-6);
    }
}
#[test]
fn diameter_constraints_solve_both_sides_and_internal_contacts() {
    let base = line(-60., 0., 60., 0.);
    for side in [-1., 1.] {
        let edge = line(0., -50., 0., 50.);
        has(&[base, edge], Some(5.), side * 5., 5., 5.);
        has(&[base, circle(0., 5., 0.)], Some(5.), side * 5., 5., 5.);
        has(&[base, circle(0., 5., 7.)], Some(5.), side * 12., 5., 5.);
        has(&[base, circle(0., 5., 7.)], Some(5.), side * 2., 5., 5.);
    }
    has(
        &[base, line(0., 0., 0., 40.), line(30., 0., 0., 40.)],
        None,
        10.,
        10.,
        10.,
    );
    has(
        &[base, line(0., 0., 0., 40.), circle(10., 25., 5.)],
        None,
        10.,
        10.,
        10.,
    );
}
#[test]
fn common_tangents_are_orthogonal_and_limited_to_the_actual_sweeps() {
    let a = Round::circle(Point::ORIGIN, 5.);
    let b = Round::circle(Point::new(22., 0.), 7.);
    let lines = common(a, b).unwrap();
    assert_eq!(lines.len(), 4);
    for l in lines {
        assert!((l.p1 - l.p0).dot(l.p0 - a.center).abs() < 1e-8);
        assert!((l.p1 - l.p0).dot(l.p1 - b.center).abs() < 1e-8);
    }
    assert_eq!(
        common(
            Round {
                sweep: std::f64::consts::PI,
                ..a
            },
            b
        )
        .unwrap()
        .len(),
        2
    );
    assert!(common(a, a).is_err());
    assert!(candidates(
        &[line(-10., 0., -5., 0.), line(20., 0., 20., 20.)],
        Some(1.)
    )
    .unwrap()
    .is_empty());
    assert!(candidates(&[Primitive::Round(a); 3], None)
        .unwrap()
        .is_empty());
}
