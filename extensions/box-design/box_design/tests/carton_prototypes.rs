//! Mating dimensions and fabrication paths, independently of the preview.
use sparkline_box_design::carton::*;
use sparkline_box_design::{BoxError, CancellationToken, Point};

fn sample(name: &str) -> CartonDefinition {
    let path = format!("examples/cartons/{name}.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn blank(d: &CartonDefinition) -> CartonPiece {
    let p = generate_carton(d, &CancellationToken::new()).unwrap();
    assert_eq!(p.pieces.len(), 1);
    assert!(fold_model(&p).is_err());
    p.pieces.into_iter().next().unwrap()
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-7, "{a} != {b}");
}
fn vertices(path: &CartonPath) -> impl Iterator<Item = Point> + '_ {
    std::iter::once(path.start).chain(path.segments.iter().map(PathSegment::to))
}
fn slot_centre(slot: &CartonPath, width: f64) -> Point {
    assert!(slot.closed);
    assert_eq!(slot.segments.len(), 3);
    let far = slot.segments[1].to();
    near(far.x - slot.start.x, width);
    Point {
        x: (far.x + slot.start.x) / 2.,
        y: (far.y + slot.start.y) / 2.,
    }
}
#[test]
fn the_four_tray_slots_match_the_tab_necks_even_on_tall_walls() {
    for (width, height, t) in [
        (62., 23., 0.5),
        (40., 180., 0.3),
        (80., 40., 1.5),
        (180., 30., 3.),
    ] {
        let mut d = sample("lock-tray");
        d.width = width;
        d.height = height;
        d.thickness = t;
        let p = blank(&d);
        let base = &p.panels[0].bounds;
        let h = height + t;
        assert_eq!(p.cuts.len(), 4);
        assert_eq!(
            p.panels
                .iter()
                .filter(|panel| panel.kind == PanelKind::LockTab)
                .count(),
            4
        );
        assert!(p
            .panels
            .iter()
            .all(|panel| !matches!(panel.kind, PanelKind::GlueFlap | PanelKind::CornerTab)));
        assert_eq!(p.folds.len(), 12);
        for slot in &p.cuts {
            let centre = slot_centre(slot, t + 0.2);
            let hinge = if centre.x < base.min_x {
                base.min_x
            } else {
                base.max_x
            };
            let y = if centre.y < (base.min_y + base.max_y) / 2. {
                base.min_y
            } else {
                base.max_y
            };
            let offset = (centre.y - y).abs();
            near((centre.x - hinge).abs(), h / 2.);
            let neck = p
                .folds
                .iter()
                .find(|f| {
                    (f.start.x - f.end.x).abs() < 1e-7
                        && ((f.start.x - hinge).abs() - offset).abs() < 1e-7
                        && (f.start.x - hinge) * (centre.x - hinge) > 0.
                        && (f.start.y - y) * (centre.y - y) < 0.
                })
                .unwrap();
            near(((neck.start.y + neck.end.y) / 2. - y).abs(), h / 2.);
            assert!((neck.start.y - neck.end.y).abs() < 2. * (centre.y - slot.start.y));
            assert!(offset > (centre.y - slot.start.y));
        }
    }
}

#[test]
fn mailer_slots_line_up_with_the_four_feet_after_the_rim_turns_over() {
    for t in [0.4, 1.5, 2.] {
        let mut d = sample("mailer-0427");
        d.thickness = t;
        d.slot_width = Some(t + 0.25);
        let p = blank(&d);
        let base = &p.panels[0].bounds;
        assert_eq!(p.cuts.len(), 4);
        assert_eq!(
            p.panels
                .iter()
                .filter(|panel| panel.kind == PanelKind::LockTab)
                .count(),
            4
        );
        assert!(p
            .panels
            .iter()
            .all(|panel| !matches!(panel.kind, PanelKind::GlueFlap | PanelKind::CornerTab)));
        for slot in &p.cuts {
            let centre = slot_centre(slot, t + 0.25);
            let left = centre.x < (base.min_x + base.max_x) / 2.;
            let hinge = if left { base.min_x } else { base.max_x };
            let rim = (centre.x - hinge).abs();
            near(rim, 3. * t + 0.5);
            let foot = hinge + (if left { -1. } else { 1. }) * (2. * (d.height + t) + rim + t);
            let points: Vec<_> = vertices(&p.outline)
                .filter(|v| {
                    (v.x - foot).abs() < 1e-7 && (v.y - centre.y).abs() < centre.y - slot.start.y
                })
                .collect();
            assert_eq!(points.len(), 2);
            near((points[0].y + points[1].y) / 2., centre.y);
        }
        for kind in [PanelKind::Lid, PanelKind::Tuck, PanelKind::DustFlap] {
            assert!(p.panels.iter().any(|panel| panel.kind == kind));
        }
    }
}
#[test]
fn snap_lock_has_opposing_shoulder_and_tongue_and_mirrored_hooks() {
    let d = sample("snap-lock-0215");
    let p = blank(&d);
    let mut flaps: Vec<_> = p
        .panels
        .iter()
        .filter(|x| {
            matches!(
                x.kind,
                PanelKind::LockTongue | PanelKind::LockWing | PanelKind::LockSocket
            )
        })
        .map(|p| &p.bounds)
        .collect();
    flaps.sort_by(|a, b| a.min_x.total_cmp(&b.min_x));
    assert_eq!(flaps.len(), 4);
    let [a, b, c, e] = flaps[..] else {
        unreachable!()
    };
    let depth = d.width + d.thickness;
    let width_at = |panel: &sparkline_box_design::Bounds, ratio: f64| {
        let y = panel.min_y + depth * ratio;
        let pts: Vec<_> = vertices(&p.outline)
            .filter(|v| {
                v.x >= panel.min_x - 1e-7 && v.x <= panel.max_x + 1e-7 && (v.y - y).abs() < 1e-7
            })
            .collect();
        assert_eq!(pts.len(), 2);
        near((pts[0].x + pts[1].x) / 2., (panel.min_x + panel.max_x) / 2.);
        (pts[0].x - pts[1].x).abs()
    };
    let tongue = width_at(a, 0.63);
    let socket = width_at(c, 0.42);
    assert!(socket > tongue);
    assert!(a.max_y - a.min_y + 0.42 * depth > depth);
    let hooks = |panel: &sparkline_box_design::Bounds| {
        vertices(&p.outline)
            .filter(|v| {
                v.x >= panel.min_x - 1e-7 && v.x <= panel.max_x + 1e-7 && v.y > panel.min_y + 1e-7
            })
            .collect::<Vec<_>>()
    };
    let (left, right) = (hooks(b), hooks(e));
    assert_eq!(left.len(), 5);
    assert_eq!(left.len(), right.len());
    for (l, r) in left.iter().zip(right.iter().rev()) {
        near(l.y, r.y);
        near(l.x - b.min_x, e.max_x - r.x);
    }
}
#[test]
fn each_lock_notch_ends_the_crease_at_the_new_cut_vertex() {
    for model in [
        CartonModel::StraightTuck,
        CartonModel::ReverseTuck,
        CartonModel::SnapLock0215,
    ] {
        let mut d = sample("tuck-notches");
        d.model = model;
        let p = blank(&d);
        d.lock_notches = false;
        let plain = generate_carton(&d, &CancellationToken::new()).unwrap();
        let other = &plain.pieces[0];
        let count = if model == CartonModel::SnapLock0215 {
            1
        } else {
            2
        };
        assert_eq!(p.folds.len(), other.folds.len());
        assert_eq!(
            p.outline.segments.len(),
            other.outline.segments.len() + count * 6
        );
        let changed: Vec<_> = p
            .folds
            .iter()
            .zip(&other.folds)
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(changed.len(), count);
        for (f, old) in changed {
            assert!((f.start.x - f.end.x).abs() < (old.start.x - old.end.x).abs());
            for end in [f.start, f.end] {
                assert!(vertices(&p.outline).any(|v| (v.x - end.x).hypot(v.y - end.y) < 1e-7));
            }
        }
    }
}
#[test]
fn pillow_keeps_four_opposed_open_scores_and_exact_length() {
    let d = sample("pillow");
    let p = blank(&d);
    assert_eq!(p.folds.len(), 2);
    assert_eq!(p.curved_folds.len(), 4);
    let s = d.width / 4.;
    let r = d.length * d.length / (8. * s) + s / 2.;
    near(p.bounds.max_y, d.height + 2. * s);
    near(
        p.bounds.max_x,
        2. * d.length + recommended_construction(&d).glue_flap,
    );
    let mut length = d.height * 2. - 2. * s;
    for curve in &p.curved_folds {
        assert!(!curve.closed);
        let [PathSegment::Arc { to, center }] = curve.segments[..] else {
            panic!("one arc expected")
        };
        let (radius, start, sweep) = arc_parameters(curve.start, to, center);
        near(radius, r);
        let mid = center.y + radius * (start + sweep / 2.).sin();
        near((mid - curve.start.y).abs(), s);
        assert!((mid - curve.start.y) * (p.bounds.max_y / 2. - curve.start.y) > 0.);
        length += r * sweep.abs();
        for end in [curve.start, to] {
            assert!(vertices(&p.outline).any(|v| (v.x - end.x).hypot(v.y - end.y) < 1e-7));
        }
    }
    near(fold_length(&p), length);
}
#[test]
fn inappropriate_or_impossible_options_fail_before_generation() {
    let refused = |d: &CartonDefinition, key: &str| {
        assert!(
            matches!(generate_carton(d,&CancellationToken::new()),Err(BoxError::InvalidInput{field,..}) if field==key)
        )
    };
    let mut d = sample("pillow");
    d.height = d.width / 2.;
    refused(&d, "height");
    let mut d = sample("mailer-0427");
    d.slot_width = Some(0.5);
    refused(&d, "slot_width");
    let mut d = sample("snap-lock-0215");
    d.length = d.width - 1.;
    refused(&d, "length");
    let mut d = sample("tuck-notches");
    d.tuck = Some(4.);
    d.corner_radius = Some(4.);
    refused(&d, "lock_notches");
    let mut d = sample("lock-tray");
    d.lock_notches = true;
    refused(&d, "lock_notches");
    d.lock_notches = false;
    d.external = true;
    refused(&d, "external");
}
