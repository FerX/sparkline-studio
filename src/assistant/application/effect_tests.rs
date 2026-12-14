use super::*;
use crate::{
    commands::effects as service,
    document::{ContentSource, Geometry},
    effect_stack::{StoredEffect, StoredStage},
};
use kurbo::Shape;
fn fixture() -> (Document, u64) {
    let mut document = Document::default();
    let id = document.add("Source", Geometry::Rectangle, [10., 20.], [30., 40.]);
    document.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 1., -1., 0., 100., 5.]).unwrap();
    document.add("Preserved", Geometry::Rectangle, [70., 80.], [10., 20.]);
    (document, id)
}
fn spec(shift: f64) -> service::UpdateSpec {
    service::UpdateSpec {
        enabled: true,
        tolerance_mm: 0.01,
        stages: vec![StoredStage {
            id: "local-shift".into(),
            enabled: true,
            frame: [10., 20., 30., 40.],
            fit_input: false,
            effect: StoredEffect::Affine {
                coefficients: [1., 0., 0., 1., shift, 0.],
            },
        }],
    }
}
fn step(document: &Document, id: u64, spec: service::UpdateSpec) -> ApplicationStep {
    ApplicationStep::UpdateEffects {
        object: EntityRef::Id(id),
        effect_version: service::snapshot(document, id, &AtomicBool::new(false))
            .unwrap()
            .version,
        spec,
    }
}
#[test]
fn effects_update_from_immutable_original_preserves_pose_and_supports_bypass_and_restore() {
    let (source, id) = fixture();
    let cancel = AtomicBool::new(false);
    let first_step = step(&source, id, spec(4.));
    let first = prepare(&source, std::slice::from_ref(&first_step), &cancel, None)
        .unwrap()
        .document;
    assert_eq!(first.objects[0].local_path().bounding_box().x0, 14.);
    assert_eq!(first.objects[0].placement, source.objects[0].placement);
    assert_eq!(first.objects[1], source.objects[1]);
    assert_eq!(first.objects[0].path().bounding_box().y0, 19.);
    assert!(prepare(&source, &[first_step.clone(), first_step], &cancel, None).is_err());
    let updated = prepare(&first, &[step(&first, id, spec(7.))], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(updated.objects[0].local_path().bounding_box().x0, 17.);
    let Some(ContentSource::Effects(saved)) = &updated.objects[0].content_source else {
        panic!("Editable effect source missing")
    };
    assert_eq!(saved.source_geometry, source.objects[0].geometry);
    assert_eq!(saved.source_origin, source.objects[0].origin);
    let mut bypass = spec(7.);
    bypass.enabled = false;
    let disabled = prepare(&updated, &[step(&updated, id, bypass)], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(
        disabled.objects[0].local_path(),
        source.objects[0].local_path()
    );
    let Some(ContentSource::Effects(saved)) = &disabled.objects[0].content_source else {
        panic!("Bypass lost definitions")
    };
    assert!(!saved.enabled);
    assert_eq!(saved.stages.len(), 1);
    let mut empty = spec(7.);
    empty.stages.clear();
    let restored = prepare(&disabled, &[step(&disabled, id, empty)], &cancel, None)
        .unwrap()
        .document;
    assert!(restored.objects[0].content_source.is_none());
    assert_eq!(restored.objects[0].path(), source.objects[0].path());
    let mut history = crate::document::History::default();
    history.record(source.clone(), &updated);
    let mut current = updated.clone();
    history.undo(&mut current);
    assert_eq!(current, source);
    history.redo(&mut current);
    assert_eq!(current, updated);
}
#[test]
fn invalid_effect_stack_or_cancel_never_changes_the_original() {
    let (source, id) = fixture();
    let before = source.clone();
    let cancel = AtomicBool::new(false);
    let mut invalid = spec(4.);
    invalid.stages.push(invalid.stages[0].clone());
    assert!(prepare(&source, &[step(&source, id, invalid)], &cancel, None).is_err());
    assert!(prepare(
        &source,
        &[step(&source, id, spec(4.))],
        &AtomicBool::new(true),
        None
    )
    .is_err());
    assert_eq!(source, before);
}
#[test]
fn effects_family_loads_independently_and_strict_wire_roundtrips() {
    let (source, id) = fixture();
    let operation = step(&source, id, spec(4.));
    assert_eq!(
        serde_json::from_value::<ApplicationStep>(serde_json::to_value(&operation).unwrap())
            .unwrap(),
        operation
    );
    assert!(!operation.allows_artwork_removal());
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("update_effects"));
    scope.enable("effects").unwrap();
    let schema = scope.schema().to_string();
    assert!(schema.contains("update_effects"));
    assert!(!schema.contains("create_series"));
}

#[test]
fn perspective_and_envelope_preserve_requested_physical_corners_and_outer_pose() {
    use kurbo::{ParamCurve, Point};
    let (source, id) = fixture();
    let cancel = AtomicBool::new(false);
    let corners = [[10., 20.], [40., 20.], [35., 60.], [15., 60.]];
    for effect in [
        StoredEffect::Perspective { corners },
        StoredEffect::Envelope { corners },
    ] {
        let mut settings = spec(0.);
        settings.stages[0].effect = effect;
        let result = prepare(&source, &[step(&source, id, settings)], &cancel, None)
            .unwrap()
            .document;
        let path = result.objects[0].local_path();
        for [x, y] in corners {
            let point = Point::new(x, y);
            assert!(path
                .segments()
                .any(|segment| segment.start().distance(point) < 1e-9
                    || segment.end().distance(point) < 1e-9));
        }
        assert_eq!(result.objects[0].placement, source.objects[0].placement);
        assert_eq!(result.objects[1], source.objects[1]);
    }
}

#[test]
fn circular_bend_uses_frame_relative_baseline_and_radians_with_native_error_bound() {
    use crate::effect_stack::StoredBendFit;
    use kurbo::{ParamCurve, ParamCurveNearest, Point};
    let (source, id) = fixture();
    let cancel = AtomicBool::new(false);
    let mut settings = spec(0.);
    settings.stages[0].effect = StoredEffect::CircularBend {
        center: [100., 100.],
        radius_mm: 80.,
        start_radians: 0.,
        sweep_radians: std::f64::consts::FRAC_PI_2,
        baseline_mm: 0.,
        offset_mm: 0.,
        reverse: false,
        fit: StoredBendFit::StretchToGuide,
    };
    let result = prepare(&source, &[step(&source, id, settings)], &cancel, None)
        .unwrap()
        .document;
    let path = result.objects[0].local_path();
    for radius in [40., 80.] {
        for sample in 0..=40 {
            let angle = std::f64::consts::FRAC_PI_2 * sample as f64 / 40.;
            let expected = Point::new(100. + radius * angle.cos(), 100. + radius * angle.sin());
            let distance = path
                .segments()
                .map(|segment| {
                    let nearest = segment.nearest(expected, 1e-10);
                    segment.eval(nearest.t).distance(expected)
                })
                .fold(f64::INFINITY, f64::min);
            assert!(
                distance <= 0.01 + 1e-8,
                "radius{radius} sample{sample} distance{distance}"
            );
        }
    }
    assert_eq!(result.objects[0].placement, source.objects[0].placement);
}

#[test]
fn straight_guide_and_identity_curved_envelope_respect_their_precision_contracts() {
    use crate::effect_stack::StoredBendFit;
    let (source, id) = fixture();
    let cancel = AtomicBool::new(false);
    for effect in [
        StoredEffect::identity_curved([10., 20., 30., 40.]).unwrap(),
        StoredEffect::GuideBend {
            guide: vec![[[10., 20.], [20., 20.], [30., 20.], [40., 20.]]],
            baseline_mm: 0.,
            offset_mm: 0.,
            reverse: false,
            fit: StoredBendFit::PreserveLength,
        },
    ] {
        // Native guide arc-length inversion guarantees the declared effect tolerance,
        // while the curved-envelope identity is an exact native shortcut.
        let bound = if matches!(&effect, StoredEffect::CurvedEnvelope { .. }) {
            0.
        } else {
            0.01
        };
        let mut settings = spec(0.);
        settings.stages[0].effect = effect;
        let result = prepare(&source, &[step(&source, id, settings)], &cancel, None)
            .unwrap()
            .document;
        let original = source.objects[0].local_path().bounding_box();
        let actual = result.objects[0].local_path().bounding_box();
        for (a, b) in [original.x0, original.y0, original.x1, original.y1]
            .into_iter()
            .zip([actual.x0, actual.y0, actual.x1, actual.y1])
        {
            assert!(
                (a - b).abs() <= bound + 1e-8,
                "effect source bounds {original:?}, result {actual:?}, delta {}",
                (a - b).abs()
            );
        }
    }
}

#[test]
fn linked_effect_target_and_singular_mapping_refuse_atomically() {
    let (source, id) = fixture();
    let cancel = AtomicBool::new(false);
    let linked = crate::commands::copies::create(
        &source,
        &[id],
        &crate::commands::copies::CopySpec::Clone,
        None,
        &crate::commands::copies::CopyDestination {
            name: "Clone".into(),
            offset_mm: [50., 0.],
        },
        &cancel,
    )
    .unwrap()
    .document;
    let output = linked.linked_artwork[0].output_id;
    assert!(prepare(&linked, &[step(&linked, output, spec(4.))], &cancel, None).is_err());
    let mut invalid = spec(0.);
    invalid.stages[0].effect = StoredEffect::Perspective {
        corners: [[1., 1.]; 4],
    };
    assert!(prepare(&source, &[step(&source, id, invalid)], &cancel, None).is_err());
    assert_eq!(source.objects[0].origin, [10., 20.]);
}
