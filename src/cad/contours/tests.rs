use super::*;
use kurbo::{PathEl, Shape};
use std::f64::consts::PI;
fn l(x: f64, y: f64, u: f64, v: f64) -> Primitive {
    Primitive::Line(Line::new((x, y), (u, v)))
}
fn c(r: f64) -> Primitive {
    Primitive::Round(Round::circle(Point::ORIGIN, r))
}
fn grid() -> [Primitive; 4] {
    [l(-30., 0., 30., 0.), l(0., -30., 0., 30.), c(10.), c(20.)]
}
fn graph(edges: &[Primitive]) -> Graph {
    Graph::build(edges, &AtomicBool::new(false)).unwrap()
}
#[test]
fn quarter_rings_do_not_depend_on_the_circle_seam_or_input_order() {
    let mut edges = grid();
    for _ in 0..2 {
        let g = graph(&edges);
        assert_eq!(g.spans.len(), 20);
        for x in [-12., 12.] {
            for y in [-9., 9.] {
                let p = g.region(Point::new(x, y)).unwrap();
                assert!((p.area() - 75. * PI).abs() < 0.0001, "{}", p.area());
                assert_eq!(p.winding(Point::new(1., 1.)), 0);
                assert!(matches!(p.elements().last(), Some(PathEl::ClosePath)));
            }
        }
        assert_eq!(g.region(Point::new(0., 10.)), Err(Error::Boundary));
        assert_eq!(g.region(Point::new(40., 40.)), Err(Error::NoRegion));
        edges.reverse();
    }
}
#[test]
fn holes_and_dangling_branches_keep_only_real_boundaries() {
    let g = graph(&[c(20.), c(10.), c(5.), l(20., 0., 11., 0.)]);
    let p = g.region(Point::new(-16., 2.)).unwrap();
    assert_eq!(p.winding(Point::ORIGIN), 0);
    assert!((p.area() - 300. * PI).abs() < 0.0002, "{}", p.area());
    assert_eq!(
        p.elements()
            .iter()
            .filter(|v| matches!(v, PathEl::ClosePath))
            .count(),
        2
    );
    assert!((g.region(Point::ORIGIN).unwrap().area() - 25. * PI).abs() < 0.0001);
}
#[test]
fn trace_turns_the_first_span_and_rejects_jumps_and_reuse() {
    let g = graph(&grid());
    let mut trace = Trace::default();
    let mut pick = |x, y| trace.step(&g.spans, Point::new(x, y), 0.2);
    pick(19., 0.).unwrap();
    assert_eq!(pick(12., 0.), Err(Error::Disconnected));
    assert_eq!(pick(-15., 0.), Err(Error::Disconnected));
    pick(8., 6.).unwrap();
    pick(0., 12.).unwrap();
    pick(12., 16.).unwrap();
    assert!(trace.closed());
    let p = path(&trace.edges, true).unwrap();
    assert!((p.area().abs() - 75. * PI).abs() < 0.0001);
    trace.pop();
    assert!(!trace.closed());
    assert!(!matches!(
        path(&trace.edges, false).unwrap().elements().last(),
        Some(PathEl::ClosePath)
    ));
}
#[test]
fn clip_to_partial_arcs_and_refuse_overlaps_cancellation_and_unbounded_input() {
    let arc = c(20.).portion(0., 0.5);
    assert_eq!(intersections(arc, l(0., -30., 0., 30.)).unwrap().len(), 1);
    let g = graph(&[arc, l(-21., 0., 21., 0.)]);
    assert!(g.region(Point::new(1., 5.)).is_ok());
    assert_eq!(g.region(Point::new(1., -5.)), Err(Error::NoRegion));
    let flag = AtomicBool::new(false);
    assert_eq!(split(&[c(2.), c(2.)], &flag), Err(Error::Overlap));
    assert_eq!(
        split(&[l(0., 0., 5., 0.), l(4., 0., 12., 0.)], &flag),
        Err(Error::Overlap)
    );
    assert_eq!(split(&[c(2.); 257], &flag), Err(Error::TooComplex));
    flag.store(true, Ordering::Relaxed);
    assert_eq!(split(&grid(), &flag), Err(Error::Cancelled));
}
#[test]
fn lens_boundary_is_made_of_two_arcs() {
    let g = graph(&[
        c(10.),
        Primitive::Round(Round::circle(Point::new(10., 0.), 10.)),
    ]);
    assert_eq!(g.spans.len(), 4);
    let lens = g.region(Point::new(5., 0.)).unwrap();
    assert!((lens.area() - (200. * PI / 3. - 50. * 3f64.sqrt())).abs() < 0.0001);
    assert_eq!(lens.winding(Point::new(-1., 0.)), 0);
}
