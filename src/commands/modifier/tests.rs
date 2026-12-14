use super::*;
use crate::document::{History, ImportedFormat, ImportedSource, LayerMode};
use kurbo::Shape;

pub(crate) fn fixture() -> (Document, u64, u64, u64) {
    let mut d = Document::default();
    let a = d.add("A", Geometry::Rectangle, [10., 20.], [10., 10.]);
    let b = d.add("B", Geometry::Rectangle, [15., 20.], [10., 10.]);
    let peer = d.add(
        "Preserved peer",
        Geometry::Ellipse,
        [100., 100.],
        [10., 15.],
    );
    for (i, o) in d.objects[..2].iter_mut().enumerate() {
        o.imported_source = Some(ImportedSource {
            format: ImportedFormat::Svg,
            source_sha256: format!("{:064x}", i + 1),
            element_id: Some(format!("shape-{i}")),
            group_ids: vec![],
        });
    }
    (d, a, b, peer)
}
fn history(before: &Document, after: &Document) {
    let mut h = History::default();
    h.record(before.clone(), after);
    let mut current = after.clone();
    h.undo(&mut current);
    assert_eq!(current, *before);
    h.redo(&mut current);
    assert_eq!(current, *after);
}
fn new_area(d: &Document, first: usize) -> f64 {
    d.objects
        .iter()
        .skip(first)
        .map(|o| o.path().area().abs())
        .sum()
}
#[test]
fn four_boolean_areas_provenance_hidden_sources_and_exact_history() {
    for (operation, area) in [
        (BooleanKind::Union, 150.),
        (BooleanKind::Difference, 50.),
        (BooleanKind::Intersection, 50.),
        (BooleanKind::Xor, 100.),
    ] {
        let (mut d, a, b, _) = fixture();
        d.objects[0].processing_policy = ArtworkProcessingPolicy::LineOnly;
        d.objects[0].color = [10, 30, 50];
        d.objects[0].stroke_width_mm = 0.65;
        let before = d.clone();
        let prepared =
            boolean(&d, a, &[b], operation, false, true, &AtomicBool::new(false)).unwrap();
        let result = prepared.proposal.document;
        assert_eq!(d, before);
        assert!((new_area(&result, 3) - area).abs() < 1e-6);
        assert!(prepared.max_error_mm > 0.);
        assert!(!prepared.diagnostics.is_empty());
        for (original, actual) in before.objects[..2].iter().zip(&result.objects[..2]) {
            let mut expected = original.clone();
            expected.visible = false;
            assert_eq!(*actual, expected);
        }
        assert_eq!(result.objects[2], before.objects[2]);
        for o in result.objects.iter().skip(3) {
            assert_eq!(o.color, [10, 30, 50]);
            assert_eq!(o.stroke_width_mm, 0.65);
            assert_eq!(o.processing_policy, ArtworkProcessingPolicy::LineOnly);
            assert!(o.imported_source.is_none());
            assert_eq!(o.contributor_provenance.len(), 2);
            assert_eq!(o.placement, crate::placement::AffinePlacement::identity());
        }
        history(&before, &result);
    }
}
#[test]
fn explicit_difference_base_hole_and_affine_pose_use_physical_paths() {
    let (mut d, a, b, _) = fixture();
    d.objects[0].size = [20., 20.];
    d.objects[1].origin = [15., 25.];
    d.objects[1].size = [10., 10.];
    let pose = crate::placement::AffinePlacement::new([0., 2., -2., 0., 90., 10.]).unwrap();
    d.objects[0].placement = pose;
    d.objects[1].placement = pose;
    let before = d.clone();
    let out = boolean(
        &d,
        a,
        &[b],
        BooleanKind::Difference,
        true,
        true,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!((new_area(&out.proposal.document, 3) - 1200.).abs() < 1e-6);
    assert_eq!(out.proposal.document.objects[..3], before.objects[..]);
    assert!(out.proposal.document.objects.iter().skip(3).any(|o| o
        .path()
        .elements()
        .iter()
        .filter(|e| matches!(e, kurbo::PathEl::ClosePath))
        .count()
        == 2));
    assert!(boolean(
        &d,
        b,
        &[a],
        BooleanKind::Difference,
        true,
        true,
        &AtomicBool::new(false)
    )
    .is_err());
    history(&before, &out.proposal.document);
}
#[test]
fn offsets_preserve_per_source_owners_styles_imports_and_native_grow_inset_bounds() {
    let (mut d, a, b, _) = fixture();
    let page = d
        .add_page(d.active_job, "Other", [100., 100.], [320., 0.])
        .unwrap();
    d.objects[1].location = crate::document::ArtworkLocation::Page(page);
    d.objects[1].color = [200, 100, 50];
    d.objects[1].fill = Some([200, 100, 50]);
    let fill = d
        .add_layer("Fill", [200, 100, 50], LayerMode::Fill, 1000., 20.)
        .unwrap();
    d.objects[1].layer_id = fill;
    d.objects[1].processing_policy = ArtworkProcessingPolicy::FillOnly;
    let before = d.clone();
    let spec = OffsetSpec {
        side: Side::Both,
        join: Join::Miter,
        ..Default::default()
    };
    let result = offset(&d, &[a, b], &spec, &AtomicBool::new(false)).unwrap();
    assert_eq!(result.created_count, 4);
    assert_eq!(result.proposal.document.objects[..3], before.objects[..]);
    for (index, o) in result.proposal.document.objects.iter().skip(3).enumerate() {
        let source = &before.objects[index / 2];
        assert_eq!(o.location, source.location);
        assert_eq!(o.layer_id, source.layer_id);
        assert_eq!(o.imported_source, source.imported_source);
        assert!(o.contributor_provenance.is_empty());
        assert_eq!(o.color, source.color);
        assert_eq!(o.processing_policy, source.processing_policy);
        let expected = if index % 2 == 0 { 12. } else { 8. };
        assert!((o.bounds().width() - expected).abs() < 1e-7);
    }
    history(&before, &result.proposal.document);
    assert!(boolean(
        &d,
        a,
        &[b],
        BooleanKind::Union,
        true,
        true,
        &AtomicBool::new(false)
    )
    .is_err());
}
#[test]
fn open_offset_sides_repetitions_caps_and_cancellation_are_atomic() {
    let (mut d, a, _, _) = fixture();
    d.objects[0].geometry = Geometry::Path {
        ops: vec![
            crate::document::Op::M([0., 0.]),
            crate::document::Op::L([1., 0.]),
        ],
    };
    d.objects[0].size = [10., 1.];
    let before = d.clone();
    let spec = OffsetSpec {
        count: 2,
        step_mm: 1.,
        side: Side::Both,
        ..Default::default()
    };
    let output = offset(&d, &[a], &spec, &AtomicBool::new(false)).unwrap();
    assert_eq!(output.created_count, 4);
    let ys = output
        .proposal
        .document
        .objects
        .iter()
        .skip(3)
        .map(|o| o.bounds().y0)
        .collect::<Vec<_>>();
    assert_eq!(ys, vec![21., 19., 22., 18.]);
    let band = offset(
        &d,
        &[a],
        &OffsetSpec {
            close_open: true,
            side: Side::OutwardOrLeft,
            cap: Cap::Straight,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!((new_area(&band.proposal.document, 3) - 20.).abs() < 1e-6);
    let round = offset(
        &d,
        &[a],
        &OffsetSpec {
            close_open: true,
            side: Side::OutwardOrLeft,
            cap: Cap::Round,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(new_area(&round.proposal.document, 3) > 22.);
    let cancelled = AtomicBool::new(false);
    let result = compute_offsets_cancellable_indexed(
        &[d.objects[0].path()],
        spec.native_settings(),
        &cancelled,
        |_, _| cancelled.store(true, Ordering::Release),
    );
    assert!(matches!(
        result,
        Err(native::ModifierComputeError::Cancelled)
    ));
    assert_eq!(d, before);
}

#[test]
fn offset_compound_open_keeps_each_direction_and_curve_in_one_object_per_pass() {
    use kurbo::{PathEl, Point};

    let (mut document, source, _, _) = fixture();
    let mut path = BezPath::new();
    path.move_to((20., 20.));
    path.line_to((10., 20.));
    path.move_to((30., 30.));
    path.curve_to((30., 40.), (40., 40.), (40., 30.));
    crate::commands::replace_local_path(&mut document.objects[0], path).unwrap();
    let before = document.clone();

    let result = offset(
        &document,
        &[source],
        &OffsetSpec {
            count: 2,
            distance_mm: 1.5,
            step_mm: 0.5,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result.created_count, 4);
    let after = result.proposal.document;
    assert_eq!(after.objects[..3], before.objects[..]);
    for (object, distance) in after.objects[3..].iter().zip([1.5, -1.5, 2., -2.]) {
        let path = object.path();
        let starts = path
            .elements()
            .iter()
            .enumerate()
            .filter_map(|(index, element)| matches!(element, PathEl::MoveTo(_)).then_some(index))
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 2);
        let (first, second) = path.elements().split_at(starts[1]);
        let expected = [
            (
                first,
                Point::new(20., 20. - distance),
                Point::new(10., 20. - distance),
            ),
            (
                second,
                Point::new(30. - distance, 30.),
                Point::new(40. + distance, 30.),
            ),
        ];
        for (elements, start, end) in expected {
            assert!(elements[0].end_point().unwrap().distance(start) <= 0.001);
            assert!(elements.last().unwrap().end_point().unwrap().distance(end) <= 0.001);
            assert!(!elements.iter().any(|el| matches!(el, PathEl::ClosePath)));
        }
        assert!(second.iter().any(|el| matches!(el, PathEl::CurveTo(..))));
        assert_eq!(object.imported_source, before.objects[0].imported_source);
        assert_eq!(object.layer_id, before.objects[0].layer_id);
    }
    history(&before, &after);
}

#[test]
fn offset_compound_mixed_keeps_the_hole_and_caps_open_components_once() {
    use kurbo::{PathEl, Rect};

    let (mut document, source, _, _) = fixture();
    let mut path = Rect::new(0., 0., 40., 30.).to_path(0.);
    path.move_to((50., 8.));
    path.line_to((60., 8.));
    path.extend(Rect::new(8., 8., 20., 20.).to_path(0.).reverse_subpaths());
    path.move_to((50., 14.));
    path.line_to((60., 14.));
    crate::commands::replace_local_path(&mut document.objects[0], path).unwrap();
    let before = document.clone();

    let result = offset(
        &document,
        &[source],
        &OffsetSpec {
            close_open: true,
            join: Join::Miter,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result.created_count, 3);
    let after = result.proposal.document;
    assert_eq!(after.objects[..3], before.objects[..]);
    for (object, area) in after.objects[3..].iter().zip([1244., 868., 40.]) {
        let path = object.path();
        assert!(
            (path.area().abs() - area).abs() <= 0.001,
            "expected {area}, got {}",
            path.area()
        );
        assert_eq!(
            path.elements()
                .iter()
                .filter(|el| matches!(el, PathEl::ClosePath))
                .count(),
            2
        );
        assert_eq!(object.imported_source, before.objects[0].imported_source);
    }
    history(&before, &after);
}

#[test]
fn offset_compound_caps_unite_crossing_bands_with_either_source_orientation() {
    use kurbo::{PathEl, Point};

    for (start, end) in [((25., 25.), (25., 35.)), ((25., 35.), (25., 25.))] {
        let (mut document, source, _, _) = fixture();
        let mut path = BezPath::new();
        path.move_to((20., 30.));
        path.line_to((30., 30.));
        path.move_to(start);
        path.line_to(end);
        crate::commands::replace_local_path(&mut document.objects[0], path).unwrap();
        let result = offset(
            &document,
            &[source],
            &OffsetSpec {
                close_open: true,
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.created_count, 1);
        let output = result.proposal.document.objects[3].path();
        assert!((output.area().abs() - 36.).abs() <= 0.001);
        assert_eq!(output.winding(Point::new(25., 30.)).abs(), 1);
        assert_eq!(
            output
                .elements()
                .iter()
                .filter(|el| matches!(el, PathEl::ClosePath))
                .count(),
            1
        );
        assert_eq!(
            result
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.code == "fixed-grid-open-band-union")
                .count(),
            1
        );
    }
}

#[test]
fn offset_compound_refuses_a_bad_open_member_even_after_a_closed_result() {
    let (mut document, source, _, _) = fixture();
    let mut path = kurbo::Rect::new(0., 0., 20., 20.).to_path(0.);
    path.move_to((30., 0.));
    path.line_to((40., 10.));
    path.line_to((30., 10.));
    path.line_to((40., 0.));
    crate::commands::replace_local_path(&mut document.objects[0], path).unwrap();
    let before = document.clone();
    let spec = OffsetSpec {
        side: Side::OutwardOrLeft,
        ..Default::default()
    };

    let cancel = AtomicBool::new(false);
    let input = [document.objects[0].path()];
    let mut finished_region = false;
    let result = compute_offsets_cancellable_indexed(
        &input,
        spec.native_settings(),
        &cancel,
        |index, count| {
            assert_eq!((index, count), (0, 1));
            finished_region = true;
        },
    );
    assert!(finished_region);
    assert!(matches!(
        result,
        Err(native::ModifierComputeError::Geometry(
            geometry::GeometryError::SelfIntersectingInput
        ))
    ));
    assert!(offset(&document, &[source], &spec, &cancel).is_err());
    assert_eq!(document, before);

    let result =
        compute_offsets_cancellable_indexed(&input, spec.native_settings(), &cancel, |_, _| {
            cancel.store(true, Ordering::Relaxed)
        });
    assert!(matches!(
        result,
        Err(native::ModifierComputeError::Cancelled)
    ));
    assert_eq!(document, before);
}

#[test]
fn unsupported_policies_invalid_sources_and_partial_publication_never_change_inputs() {
    let (mut d, a, b, _) = fixture();
    let before = d.clone();
    let cancel = AtomicBool::new(false);
    assert!(boolean(&d, a, &[a], BooleanKind::Union, true, true, &cancel).is_err());
    assert!(boolean(
        &d,
        a,
        &[b],
        BooleanKind::Union,
        true,
        true,
        &AtomicBool::new(true)
    )
    .is_err());
    assert!(offset(
        &d,
        &[a],
        &OffsetSpec {
            count: 0,
            ..Default::default()
        },
        &cancel
    )
    .is_err());
    assert!(offset(
        &d,
        &[a],
        &OffsetSpec {
            distance_mm: 100.,
            side: Side::InwardOrRight,
            ..Default::default()
        },
        &cancel
    )
    .is_err());
    assert_eq!(d, before);
    d.objects[0].processing_policy = ArtworkProcessingPolicy::LineOnly;
    d.objects[1].processing_policy = ArtworkProcessingPolicy::FillOnly;
    assert!(boolean(&d, a, &[b], BooleanKind::Union, true, true, &cancel).is_err());
    d.objects[1].processing_policy = ArtworkProcessingPolicy::ReferenceOnly;
    d.objects[1].processing_assigned = false;
    assert!(boolean(&d, a, &[b], BooleanKind::Union, true, true, &cancel).is_err());
    let mut proposal = geometry::offset_closed(
        &[before.objects[0].path()],
        1.,
        LineJoin::Miter,
        PlanarOptions::default(),
    )
    .unwrap();
    proposal.paths.push(kurbo::BezPath::new());
    assert!(adopt(
        before.clone(),
        &[a],
        &proposal,
        Publication {
            name: "Bad",
            keep_original: false,
            select_result: true,
            output_sources: Some(&[0, 0]),
            base_id: None
        },
        &cancel
    )
    .is_err());
    assert_eq!(before.objects.len(), 3);
}
#[test]
fn canonical_arrays_and_lazy_schema_keep_one_exact_history_entry() {
    use crate::assistant::application::{self, ApplicationStep, EntityRef};
    let (d, a, b, _) = fixture();
    let steps = vec![
        ApplicationStep::BooleanArtwork {
            base: EntityRef::Id(a),
            others: vec![EntityRef::Id(b)],
            operation: BooleanKind::Union,
            keep_original: true,
            select_result: true,
        },
        ApplicationStep::OffsetArtwork {
            objects: vec![EntityRef::Id(a)],
            spec: OffsetSpec {
                side: Side::OutwardOrLeft,
                join: Join::Miter,
                ..Default::default()
            },
        },
    ];
    let result = application::prepare(&d, &steps, &AtomicBool::new(false), None).unwrap();
    assert_eq!(result.document.objects[..3], d.objects[..]);
    assert!((new_area(&result.document, 3) - 294.).abs() < 1e-6);
    assert!(result
        .notices
        .iter()
        .any(|n| n.code == "geometry.native_boolean"));
    history(&d, &result.document);
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("\"boolean_artwork\""));
    scope.enable("geometry").unwrap();
    assert!(scope.schema().to_string().contains("\"boolean_artwork\""));
    assert!(scope.schema().to_string().contains("\"offset_artwork\""));
    assert!(scope.instructions().contains("native boolean_artwork"));
    for step in steps {
        let json = serde_json::to_value(&step).unwrap();
        assert_eq!(
            serde_json::from_value::<ApplicationStep>(json).unwrap(),
            step
        );
    }
}

#[test]
fn three_operand_materials_do_not_cancel_clip_overlaps_and_binary_cases_are_exact() {
    let mut d = Document::default();
    let a = d.add("Base", Geometry::Rectangle, [0., 0.], [40., 10.]);
    let b = d.add("B", Geometry::Rectangle, [20., 0.], [10., 10.]);
    let c = d.add("C", Geometry::Rectangle, [25., 0.], [10., 10.]);
    let cancel = AtomicBool::new(false);
    for (operation, area) in [
        (BooleanKind::Union, 400.),
        (BooleanKind::Difference, 250.),
        (BooleanKind::Intersection, 50.),
        (BooleanKind::Xor, 300.),
    ] {
        let output = boolean(&d, a, &[b, c], operation, true, true, &cancel).unwrap();
        assert!((new_area(&output.proposal.document, 3) - area).abs() < 1e-6);
        assert_eq!(output.proposal.document.objects[..3], d.objects[..]);
        let reverse = boolean(&d, a, &[c, b], operation, true, true, &cancel).unwrap();
        assert!((new_area(&reverse.proposal.document, 3) - area).abs() < 1e-6);
        history(&d, &output.proposal.document);
    }
    d.objects[0].size = [10., 10.];
    let union = boolean(&d, a, &[b, c], BooleanKind::Union, true, true, &cancel).unwrap();
    assert!((new_area(&union.proposal.document, 3) - 250.).abs() < 1e-6);
    assert_eq!(union.proposal.selection.len(), 2);
    let paths = vec![d.objects[0].path(), d.objects[1].path()];
    for operation in [
        BooleanOperation::Union,
        BooleanOperation::Difference,
        BooleanOperation::Xor,
    ] {
        let old = geometry::boolean_closed(
            &paths[..1],
            &paths[1..],
            operation,
            PlanarOptions::default(),
        )
        .unwrap();
        assert_eq!(prepare_boolean(&paths, operation, &cancel).unwrap(), old);
    }
}

#[test]
fn special_nesting_roles_never_become_default_modifier_artwork() {
    let (mut d, a, b, _) = fixture();
    d.objects[0].nesting_role = ArtworkNestingRole::NoGo;
    let before = d.clone();
    assert!(offset(&d, &[a], &OffsetSpec::default(), &AtomicBool::new(false)).is_err());
    assert_eq!(d, before);
    let native = d.objects[0].path();
    crate::commands::replace_path(&mut d.objects[0], native).unwrap();
    d.objects[0].nesting_role = ArtworkNestingRole::CutoutPart;
    d.objects[0].processing_policy = ArtworkProcessingPolicy::LineOnly;
    assert!(boolean(
        &d,
        a,
        &[b],
        BooleanKind::Union,
        true,
        true,
        &AtomicBool::new(false)
    )
    .is_err());
    let output = offset(&d, &[a], &OffsetSpec::default(), &AtomicBool::new(false)).unwrap();
    assert!(output
        .proposal
        .document
        .objects
        .iter()
        .skip(3)
        .all(|o| o.nesting_role == ArtworkNestingRole::CutoutPart
            && o.processing_policy == ArtworkProcessingPolicy::LineOnly));
}
