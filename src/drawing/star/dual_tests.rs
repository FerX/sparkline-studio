use super::*;
use kurbo::PathEl;
use std::sync::atomic::AtomicBool;

#[test]
fn dual_star_has_one_closed_contour_exact_radii_and_independent_area() {
    for pairs in [3u16, 5, 13, 512] {
        let result =
            dual_proposal(&[Point::new(7., 9.), Point::new(17., 9.)], pairs, 0.35, 0.7).unwrap();
        let vertices = result
            .path
            .elements()
            .iter()
            .filter_map(|e| match e {
                PathEl::MoveTo(p) | PathEl::LineTo(p) => Some(*p),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(vertices.len(), usize::from(pairs) * 4);
        assert_eq!(
            result
                .path
                .elements()
                .iter()
                .filter(|e| matches!(e, PathEl::MoveTo(_)))
                .count(),
            1
        );
        assert_eq!(result.path.elements().last(), Some(&PathEl::ClosePath));
        let mut area = 0.;
        for (i, p) in vertices.iter().enumerate() {
            let q = vertices[(i + 1) % vertices.len()];
            let expected = match i % 4 {
                0 => 10.,
                2 => 7.,
                _ => 3.5,
            };
            assert!((p.distance(Point::new(7., 9.)) - expected).abs() < 1e-11);
            area += (p.x - 7.) * (q.y - 9.) - (q.x - 7.) * (p.y - 9.);
        }
        let expected = f64::from(pairs) * 100. * 0.35 * 1.7 * (PI / (2. * f64::from(pairs))).sin();
        assert!((area * 0.5 - expected).abs() < 1e-9);
        assert_eq!(result.source_points, vec![[7., 9.], [17., 9.], [7., 19.]]);
    }
}

#[test]
fn dual_star_regeneration_preserves_reflection_shear_and_original_frame() {
    let original =
        dual_proposal(&[Point::new(7., 9.), Point::new(17., 9.)], 7, 0.29, 0.68).unwrap();
    for matrix in [
        [2., 0.3, 0.6, 1.4, 70., -20.],
        [-2., 0.3, 0.6, 1.4, 70., -20.],
    ] {
        let pose = crate::placement::AffinePlacement::new(matrix).unwrap();
        let points = original
            .source_points
            .iter()
            .map(|p| pose.map_point(Point::new(p[0], p[1])))
            .collect::<Vec<_>>();
        let mapped = dual_proposal(&points, 7, 0.29, 0.68).unwrap();
        let expected = pose.map_path(original.path.clone());
        for (a, b) in expected.elements().iter().zip(mapped.path.elements()) {
            match (a, b) {
                (PathEl::MoveTo(a) | PathEl::LineTo(a), PathEl::MoveTo(b) | PathEl::LineTo(b)) => {
                    assert!(a.distance(*b) < 1e-11)
                }
                _ => assert_eq!(a, b),
            }
        }
    }
}

#[test]
fn dual_star_invalid_parameters_and_cancellation_never_yield_a_source() {
    for (pairs, inner, short) in [
        (2, 0.3, 0.7),
        (513, 0.3, 0.7),
        (5, 0., 0.7),
        (5, 0.7, 0.7),
        (5, 0.8, 0.7),
        (5, 0.3, 1.),
        (5, f64::NAN, 0.7),
        (5, 0.3, f64::INFINITY),
    ] {
        assert!(dual_proposal(&[Point::ZERO, Point::new(10., 0.)], pairs, inner, short).is_err());
    }
    let source = DrawingSource {
        kind: DrawingKind::DualStar {
            pairs: 5,
            inner_ratio: 0.35,
            secondary_ratio: 0.7,
        },
        points: vec![[20., 20.], [30., 20.], [20., 30.]],
        handles: vec![],
        closed: true,
    };
    assert!(evaluate_source(&source, &AtomicBool::new(true)).is_err());
    let mut open = source.clone();
    open.closed = false;
    assert!(open.validate().is_err());
}

#[test]
fn dual_star_schema31_roundtrip_upgrades_a_private_copy_and_rejects_schema30() {
    use crate::commands::drawing::{propose_generated, DrawingTarget, SourceFrame};
    use crate::document::{ContentSource, Document};
    let mut legacy = Document::default();
    legacy.version = 30;
    let old = DrawingSource {
        kind: DrawingKind::Star {
            tips: 5,
            inner_ratio: 0.4,
        },
        points: vec![[20., 20.], [30., 20.], [20., 30.]],
        handles: vec![],
        closed: true,
    };
    let cancel = AtomicBool::new(false);
    legacy = propose_generated(
        &legacy,
        old.kind,
        &evaluate_source(&old, &cancel).unwrap(),
        &DrawingTarget::Create {
            name: "Legacy star".into(),
            location: 0.into(),
            layer_id: 0,
        },
        SourceFrame::BeforePlacement,
        &cancel,
    )
    .unwrap()
    .document;
    assert_eq!(legacy.version, 30);
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("legacy30.spark");
    let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
    std::fs::write(&legacy_path, &legacy_bytes).unwrap();
    let legacy = Document::load(&legacy_path).unwrap();
    let before = legacy.clone();
    let source = DrawingSource {
        kind: DrawingKind::DualStar {
            pairs: 7,
            inner_ratio: 0.3,
            secondary_ratio: 0.65,
        },
        points: vec![[20., 20.], [30., 20.], [20., 30.]],
        handles: vec![],
        closed: true,
    };
    let cancel = AtomicBool::new(false);
    let output = evaluate_source(&source, &cancel).unwrap();
    let proposal = propose_generated(
        &legacy,
        source.kind,
        &output,
        &DrawingTarget::Create {
            name: "Dual star".into(),
            location: 0.into(),
            layer_id: 0,
        },
        SourceFrame::BeforePlacement,
        &cancel,
    )
    .unwrap();
    assert_eq!(legacy, before);
    assert_eq!(proposal.document.version, crate::document::CURRENT_VERSION);
    assert_eq!(proposal.document.objects[0], legacy.objects[0]);
    assert!(proposal.document.save(&legacy_path).is_err());
    assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy_bytes);
    let mut wrong = proposal.document.clone();
    wrong.version = 30;
    assert!(wrong.validate().unwrap_err().contains("schema 31"));
    let path = dir.path().join("dual.spark");
    proposal.document.save(&path).unwrap();
    let loaded = Document::load(&path).unwrap();
    assert_eq!(loaded.objects, proposal.document.objects);
    let Some(ContentSource::Drawing(saved)) = &loaded.objects[1].content_source else {
        panic!("Retained dual star missing");
    };
    assert_eq!(**saved, source);
}
