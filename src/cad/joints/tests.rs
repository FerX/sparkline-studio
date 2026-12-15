use super::*;
use kurbo::{Affine, Rect};
fn edge(p: &BezPath, i: usize) -> Edge {
    let l = contours(p).unwrap()[0].line(i).unwrap();
    Edge {
        id: 1,
        part: 0,
        index: i,
        line: l,
    }
}
fn panel() -> BezPath {
    Rect::new(0., 0., 46., 18.).to_path(0.01)
}
#[test]
fn paired_fingers_have_equal_pitch_and_explicit_total_clearance() {
    let settings = Settings {
        count: 3,
        margin: 2.,
        clearance: 0.2,
        ..Default::default()
    };
    let p = panel();
    for reverse in [true, false] {
        let path = if reverse {
            p.reverse_subpaths()
        } else {
            p.clone()
        };
        let chosen = contours(&path).unwrap()[0]
            .segments
            .iter()
            .position(|s| s.start().distance(s.end()) > 30.)
            .unwrap();
        let generate = |tabs| fingers(&path, edge(&path, chosen), 46., tabs, settings).unwrap();
        let tabs = generate(true);
        let slots = generate(false);
        let width = (46. - 4.) / 7.;
        assert!((tabs.area().abs() - p.area() - (width - 0.1) * 9.).abs() < EPS);
        assert!((slots.area().abs() - p.area() + (width + 0.1) * 9.).abs() < EPS);
        assert_eq!(tabs.segments().count(), 16);
        assert_eq!(slots.segments().count(), 16);
    }
}
#[test]
fn rotated_slots_and_tabs_change_only_the_specified_measurement() {
    for tab in [false, true] {
        let p = Affine::rotate(0.623) * panel();
        let source = fingers(
            &p,
            edge(&p, 0),
            46.,
            tab,
            Settings {
                margin: 2.,
                ..Default::default()
            },
        )
        .unwrap();
        let sign = if tab { 1. } else { -1. };
        let (deep, n) = resize(
            &source,
            tab,
            Settings {
                depth: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(n, 3);
        assert!((deep.area() - source.area() - sign * 3. * 6.).abs() < 1e-6);
        let (wide, n) = resize(
            &source,
            tab,
            Settings {
                old: 6.,
                replacement: 7.,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(n, 3);
        assert!((wide.area() - source.area() - sign * 3. * 3.).abs() < 1e-6);
        assert_eq!(
            resize(
                &source,
                tab,
                Settings {
                    old: 6.,
                    replacement: 14.,
                    ..Default::default()
                }
            ),
            Err(Error::DoesNotFit)
        );
    }
}
#[test]
fn curved_slot_area_matches_arc_length_and_two_caps() {
    for angle in [0., 33.75] {
        for sweep in [-180., 90., 225.] {
            let v = Settings {
                angle,
                sweep,
                ..Default::default()
            };
            let p = curved_slot(Point::new(20., 40.), v).unwrap();
            let expected =
                v.width * v.radius * sweep.to_radians().abs() + PI * (v.width / 2.).powi(2);
            assert!((p.area().abs() - expected).abs() < 0.0002);
            assert!(matches!(p.elements().last(), Some(PathEl::ClosePath)));
            assert!(p
                .elements()
                .iter()
                .any(|el| matches!(el, PathEl::CurveTo(..))));
        }
    }
    for sweep in [0., 360., 359.] {
        assert!(curved_slot(
            Point::ORIGIN,
            Settings {
                sweep,
                ..Default::default()
            }
        )
        .is_err());
    }
}
#[test]
fn rejected_geometry_cannot_shrink_a_shoulder_or_fabricate_a_match() {
    let p = panel();
    assert!(fingers(
        &p,
        edge(&p, 0),
        46.,
        true,
        Settings {
            margin: 24.,
            ..Default::default()
        }
    )
    .is_err());
    assert_eq!(resize(&p, true, Settings::default()), Err(Error::NoMatch));
    let mut p = p;
    p.pop();
    assert!(matches!(contours(&p), Err(Error::ClosedRequired)));
}
