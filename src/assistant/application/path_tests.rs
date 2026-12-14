use super::*;
use crate::{
    commands::{node_editing, path_editing},
    document::{Geometry, Op},
};
use kurbo::Shape;

fn fixture() -> (Document, u64) {
    let mut document = Document::default();
    let id = document.add(
        "Line",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
        },
        [10., 20.],
        [30., 1.],
    );
    document.add("Preserved", Geometry::Rectangle, [70., 80.], [10., 20.]);
    (document, id)
}
fn step(document: &Document, id: u64, edit: path_editing::Edit) -> ApplicationStep {
    ApplicationStep::EditPath {
        object: EntityRef::Id(id),
        node_version: node_editing::snapshot(document, id, &AtomicBool::new(false))
            .unwrap()
            .version,
        convert_to_contours: false,
        clear_manual_bridges: false,
        tolerance_mm: 0.001,
        edit,
    }
}

#[test]
fn native_join_retains_first_identity_policy_group_and_exact_history() {
    let (mut source, id) = fixture();
    let other = source.add(
        "Continuation",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
        },
        [40., 20.],
        [15., 1.],
    );
    let peer = source.objects[1].id;
    source
        .create_group(source.active_page, "Joined group", &[id, other, peer])
        .unwrap();
    let reference = path_editing::SourceRef {
        object_id: other,
        node_version: node_editing::snapshot(&source, other, &AtomicBool::new(false))
            .unwrap()
            .version,
    };
    let action = step(
        &source,
        id,
        path_editing::Edit::Join {
            others: vec![reference],
        },
    );
    assert!(action.allows_artwork_removal());
    assert!(action.requires_review());
    let result = prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let native = crate::path_editing::join_paths(
        &[id, other].map(|object_id| crate::path_editing::PathSource {
            object_id,
            path: source
                .objects
                .iter()
                .find(|o| o.id == object_id)
                .unwrap()
                .path(),
        }),
        0.001,
    )
    .unwrap();
    assert_eq!(result.document.objects.len(), 2);
    assert_eq!(result.document.objects[0].id, id);
    assert_eq!(result.document.objects[0].path(), native.replacements[0]);
    assert_eq!(result.document.objects[1], source.objects[1]);
    assert_eq!(result.document.groups[0].member_ids, vec![id, peer]);
    assert_eq!(result.selection, Some(vec![id]));
    let mut history = crate::document::History::default();
    history.record(source.clone(), &result.document);
    let mut current = result.document.clone();
    history.undo(&mut current);
    assert_eq!(current, source);
    history.redo(&mut current);
    assert_eq!(current, result.document);
    assert!(prepare(&result.document, &[action], &AtomicBool::new(false), None).is_err());
}

#[test]
fn join_rejects_duplicate_stale_cross_owner_and_unapproved_consumed_sources_atomically() {
    let (mut source, id) = fixture();
    let other = source.add(
        "Continuation",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
        },
        [40., 20.],
        [15., 1.],
    );
    for mode in ["duplicate", "stale", "cross_owner", "bridges"] {
        let mut document = source.clone();
        if mode == "cross_owner" {
            document.objects[2].location = crate::document::ArtworkLocation::Unplaced {
                unplaced_job: document.active_job,
            };
        }
        if mode == "bridges" {
            document.objects[2].manual_bridge_anchors = vec![[45., 20.]];
        }
        let mut reference = path_editing::SourceRef {
            object_id: other,
            node_version: node_editing::snapshot(&document, other, &AtomicBool::new(false))
                .unwrap()
                .version,
        };
        if mode == "stale" {
            reference.node_version = "0".repeat(64);
        }
        let others = if mode == "duplicate" {
            vec![reference.clone(), reference]
        } else {
            vec![reference]
        };
        let before = document.clone();
        assert!(
            prepare(
                &document,
                &[step(&document, id, path_editing::Edit::Join { others })],
                &AtomicBool::new(false),
                None
            )
            .is_err(),
            "{mode}"
        );
        assert_eq!(document, before);
    }
}

#[test]
fn manual_bridge_metadata_preserves_editable_source_pose_and_native_projection() {
    let base = Document::default();
    let mut source = prepare(
        &base,
        &[ApplicationStep::CreateDrawing {
            name: "Editable closed curve".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(0),
            source: crate::drawing::DrawingSource {
                kind: crate::drawing::DrawingKind::Polyline,
                points: vec![[10., 10.], [40., 10.], [40., 30.], [10., 30.]],
                handles: vec![],
                closed: true,
            },
            bind_as: "curve".into(),
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let id = source.objects[0].id;
    source.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 1., -1., 0., 80., 5.]).unwrap();
    source.add("Preserved", Geometry::Rectangle, [100., 100.], [10., 20.]);
    let action = step(
        &source,
        id,
        path_editing::Edit::SetManualBridges {
            anchors_mm: vec![[70., 25.], [60., 45.]],
        },
    );
    let result = prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let anchors = &result.document.objects[0].manual_bridge_anchors;
    assert_eq!(anchors.len(), 2);
    assert!(anchors.contains(&[20., 10.]));
    assert!(anchors.contains(&[40., 20.]));
    let mut expected = source.clone();
    expected.objects[0].manual_bridge_anchors = anchors.clone();
    assert_eq!(result.document, expected);
    let read = super::node_read::capture(
        &result.document,
        &crate::assistant::chat::SceneRead {
            family: crate::assistant::chat::ReadFamily::Nodes,
            query: id.to_string(),
            target: None,
            offset: 0,
            limit: 100,
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(read["manual_bridge_count"], 2);
    assert_eq!(
        read["manual_bridge_anchors_mm"],
        serde_json::json!([[60., 45.], [70., 25.]])
    );
    assert!(prepare(&result.document, &[action], &AtomicBool::new(false), None).is_err());
    let cleared = prepare(
        &result.document,
        &[step(
            &result.document,
            id,
            path_editing::Edit::SetManualBridges { anchors_mm: vec![] },
        )],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert_eq!(cleared.document, source);
    let mut history = crate::document::History::default();
    history.record(source.clone(), &result.document);
    let mut current = result.document.clone();
    history.undo(&mut current);
    assert_eq!(current, source);
    history.redo(&mut current);
    assert_eq!(current, result.document);
    for anchors_mm in [vec![[65., 30.]], vec![[f64::NAN, 0.]]] {
        assert!(prepare(
            &source,
            &[step(
                &source,
                id,
                path_editing::Edit::SetManualBridges { anchors_mm }
            )],
            &AtomicBool::new(false),
            None
        )
        .is_err());
    }
    assert!(prepare(
        &source,
        &[step(
            &source,
            id,
            path_editing::Edit::SetManualBridges { anchors_mm: vec![] }
        )],
        &AtomicBool::new(true),
        None
    )
    .is_err());
}
#[test]
fn path_split_keeps_first_identity_group_and_exact_physical_partition_with_history() {
    let (mut source, id) = fixture();
    let peer = source.objects[1].id;
    source
        .create_group(source.active_page, "Pair", &[id, peer])
        .unwrap();
    let action = step(
        &source,
        id,
        path_editing::Edit::Split {
            subpath: 0,
            segment: 0,
            t: 0.25,
        },
    );
    assert!(action.requires_review());
    assert!(!action.allows_artwork_removal());
    assert_eq!(
        serde_json::from_value::<ApplicationStep>(serde_json::to_value(&action).unwrap()).unwrap(),
        action
    );
    let prepared = prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let first = &prepared.document.objects[0];
    let last = prepared.document.objects.last().unwrap();
    assert_eq!(first.id, id);
    assert_eq!(first.location, source.objects[0].location);
    assert_eq!(first.layer_id, source.objects[0].layer_id);
    assert_eq!(prepared.document.objects[1], source.objects[1]);
    let a = first.path().bounding_box();
    let b = last.path().bounding_box();
    assert!((a.x0 - 10.).abs() < 1e-10 && (a.x1 - 17.5).abs() < 1e-10);
    assert!((b.x0 - 17.5).abs() < 1e-10 && (b.x1 - 40.).abs() < 1e-10);
    assert_eq!(
        prepared.document.groups[0].member_ids,
        vec![id, last.id, peer]
    );
    assert_eq!(prepared.selection, Some(vec![id, last.id]));
    assert!(prepare(
        &source,
        &[action.clone(), action],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let mut history = crate::document::History::default();
    history.record(source.clone(), &prepared.document);
    let mut current = prepared.document.clone();
    history.undo(&mut current);
    assert_eq!(current, source);
    history.redo(&mut current);
    assert_eq!(current, prepared.document);
}
#[test]
fn path_stretch_changes_only_selected_points_and_refuses_empty_or_invalid_areas() {
    let (source, id) = fixture();
    let action = step(
        &source,
        id,
        path_editing::Edit::Stretch {
            bounds_mm: [9., 19., 11., 21.],
            delta_mm: [4., 0.],
        },
    );
    assert!(!action.requires_review());
    let result = prepare(&source, &[action], &AtomicBool::new(false), None)
        .unwrap()
        .document;
    let model = node_editing::snapshot(&result, id, &AtomicBool::new(false))
        .unwrap()
        .model;
    assert_eq!(
        model.subpaths()[0].nodes[0].anchor,
        kurbo::Point::new(14., 20.)
    );
    assert_eq!(
        model.subpaths()[0].nodes[1].anchor,
        kurbo::Point::new(40., 20.)
    );
    assert_eq!(result.objects[1], source.objects[1]);
    for bounds in [
        [11., 21., 9., 19.],
        [0., 0., 0., 0.],
        [100., 100., 110., 110.],
    ] {
        let action = step(
            &source,
            id,
            path_editing::Edit::Stretch {
                bounds_mm: bounds,
                delta_mm: [4., 0.],
            },
        );
        assert!(prepare(&source, &[action], &AtomicBool::new(false), None).is_err());
    }
}

#[test]
fn path_split_preserves_affine_cubic_locus_against_bernstein_reference() {
    use kurbo::{ParamCurve, PathEl, Point};
    let mut source = Document::default();
    let id = source.add(
        "Affine cubic",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::C([0.15, 0.9], [0.8, -0.2], [1., 1.])],
        },
        [10., 20.],
        [30., 40.],
    );
    source.objects[0].placement =
        crate::placement::AffinePlacement::new([0.3, 1.1, -0.8, 0.2, 80., 5.]).unwrap();
    let path = source.objects[0].path();
    let PathEl::MoveTo(p0) = path.elements()[0] else {
        panic!("Expected start")
    };
    let PathEl::CurveTo(p1, p2, p3) = path.elements()[1] else {
        panic!("Expected cubic")
    };
    let reference = |t: f64| {
        let u = 1. - t;
        Point::new(
            u * u * u * p0.x + 3. * u * u * t * p1.x + 3. * u * t * t * p2.x + t * t * t * p3.x,
            u * u * u * p0.y + 3. * u * u * t * p1.y + 3. * u * t * t * p2.y + t * t * t * p3.y,
        )
    };
    let split = 0.37;
    let result = prepare(
        &source,
        &[step(
            &source,
            id,
            path_editing::Edit::Split {
                subpath: 0,
                segment: 0,
                t: split,
            },
        )],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    assert_eq!(result.objects.len(), 2);
    for (index, object) in result.objects.iter().enumerate() {
        let path = object.path();
        assert_eq!(path.segments().count(), 1);
        let segment = path.segments().next().unwrap();
        assert!(matches!(segment, kurbo::PathSeg::Cubic(_)));
        for sample in 0..=100 {
            let local = sample as f64 / 100.;
            let global = if index == 0 {
                local * split
            } else {
                split + local * (1. - split)
            };
            assert!(
                segment.eval(local).distance(reference(global)) < 1e-9,
                "piece{index} sample{sample}"
            );
        }
    }
}

#[test]
fn path_conversion_cancel_and_invalid_split_never_publish_partial_outputs() {
    let (mut source, id) = fixture();
    source.objects[0].content_source = Some(crate::document::ContentSource::Code(Box::new(
        crate::generators::StoredCode::qr("private source"),
    )));
    let original = source.clone();
    let mut action = step(
        &source,
        id,
        path_editing::Edit::Split {
            subpath: 0,
            segment: 0,
            t: 0.5,
        },
    );
    assert!(prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None
    )
    .is_err());
    if let ApplicationStep::EditPath {
        convert_to_contours,
        ..
    } = &mut action
    {
        *convert_to_contours = true;
    }
    assert!(action.requires_review());
    let result = prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert!(result
        .document
        .objects
        .iter()
        .filter(|object| object.id != source.objects[1].id)
        .all(|object| object.content_source.is_none()));
    assert!(prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(true),
        None
    )
    .is_err());
    if let ApplicationStep::EditPath { edit, .. } = &mut action {
        *edit = path_editing::Edit::Split {
            subpath: 0,
            segment: 99,
            t: 0.5,
        };
    }
    assert!(prepare(&source, &[action], &AtomicBool::new(false), None).is_err());
    assert_eq!(source, original);
}

fn add_boundary(document: &mut Document, x: f64) -> u64 {
    document.add(
        "Boundary",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([0., 1.])],
        },
        [x, 10.],
        [1., 20.],
    )
}
fn reference(document: &Document, id: u64) -> path_editing::SourceRef {
    path_editing::SourceRef {
        object_id: id,
        node_version: node_editing::snapshot(document, id, &AtomicBool::new(false))
            .unwrap()
            .version,
    }
}
#[test]
fn path_trim_removes_only_picked_span_preserves_cutters_and_refuses_stale_cutters() {
    let (mut source, id) = fixture();
    let left = add_boundary(&mut source, 20.);
    let right = add_boundary(&mut source, 30.);
    let action = step(
        &source,
        id,
        path_editing::Edit::Trim {
            cutters: vec![reference(&source, left), reference(&source, right)],
            picked_mm: [25., 20.],
        },
    );
    assert!(action.requires_review());
    assert!(!action.allows_artwork_removal());
    let result = prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    assert_eq!(result.objects.len(), source.objects.len() + 1);
    for original in source.objects.iter().filter(|object| object.id != id) {
        assert_eq!(
            result
                .objects
                .iter()
                .find(|object| object.id == original.id)
                .unwrap(),
            original
        );
    }
    let first = result
        .objects
        .iter()
        .find(|object| object.id == id)
        .unwrap()
        .path()
        .bounding_box();
    let last = result.objects.last().unwrap().path().bounding_box();
    assert!((first.x0 - 10.).abs() < 1e-9 && (first.x1 - 20.).abs() < 1e-9);
    assert!((last.x0 - 30.).abs() < 1e-9 && (last.x1 - 40.).abs() < 1e-9);
    let moved = ApplicationStep::TranslateArtwork {
        objects: vec![EntityRef::Id(left)],
        delta_mm: [1., 0.],
    };
    assert!(prepare(&source, &[moved, action], &AtomicBool::new(false), None).is_err());
}
#[test]
fn path_extend_reaches_exact_boundary_and_refuses_self_or_foreign_owner() {
    let (mut source, id) = fixture();
    let boundary = add_boundary(&mut source, 50.);
    let action = step(
        &source,
        id,
        path_editing::Edit::TrimExtend {
            boundary: reference(&source, boundary),
            endpoint: crate::path_editing::Endpoint::End,
        },
    );
    assert!(action.requires_review());
    let result = prepare(&source, &[action], &AtomicBool::new(false), None)
        .unwrap()
        .document;
    let bounds = result.objects[0].path().bounding_box();
    assert!((bounds.x0 - 10.).abs() < 1e-9 && (bounds.x1 - 50.).abs() < 1e-9);
    assert_eq!(result.objects[2], source.objects[2]);
    let self_ref = step(
        &source,
        id,
        path_editing::Edit::TrimExtend {
            boundary: reference(&source, id),
            endpoint: crate::path_editing::Endpoint::End,
        },
    );
    assert!(prepare(&source, &[self_ref], &AtomicBool::new(false), None).is_err());
    source.objects[2].location = crate::document::ArtworkLocation::Unplaced { unplaced_job: 0 };
    let foreign = step(
        &source,
        id,
        path_editing::Edit::TrimExtend {
            boundary: reference(&source, boundary),
            endpoint: crate::path_editing::Endpoint::End,
        },
    );
    assert!(prepare(&source, &[foreign], &AtomicBool::new(false), None).is_err());
}

#[test]
fn path_manual_bridges_require_explicit_reviewed_clear_and_invalidate_old_snapshots() {
    let (mut source, id) = fixture();
    let previous = node_editing::snapshot(&source, id, &AtomicBool::new(false))
        .unwrap()
        .version;
    source.objects[0].manual_bridge_anchors = vec![[25., 20.]];
    let snapshot = node_editing::snapshot(&source, id, &AtomicBool::new(false)).unwrap();
    assert_ne!(snapshot.version, previous);
    assert_eq!(snapshot.manual_bridge_count, 1);
    let read = node_read::capture(
        &source,
        &crate::assistant::chat::SceneRead {
            family: crate::assistant::chat::ReadFamily::Nodes,
            query: id.to_string(),
            target: None,
            offset: 0,
            limit: 100,
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(read["manual_bridge_count"], 1);
    let original = source.clone();
    let mut action = step(
        &source,
        id,
        path_editing::Edit::Stretch {
            bounds_mm: [9., 19., 11., 21.],
            delta_mm: [4., 0.],
        },
    );
    assert!(prepare(
        &source,
        std::slice::from_ref(&action),
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(source, original);
    if let ApplicationStep::EditPath {
        clear_manual_bridges,
        ..
    } = &mut action
    {
        *clear_manual_bridges = true;
    }
    assert!(action.requires_review());
    let result = prepare(&source, &[action], &AtomicBool::new(false), None)
        .unwrap()
        .document;
    assert!(result.objects[0].manual_bridge_anchors.is_empty());
    let mut history = crate::document::History::default();
    history.record(source.clone(), &result);
    let mut current = result.clone();
    history.undo(&mut current);
    assert_eq!(current, original);
    history.redo(&mut current);
    assert_eq!(current, result);
}

#[test]
fn native_three_mm_corner_rounding_preserves_identity_peers_and_exact_history() {
    let mut source = Document::default();
    let id = source.add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 40.]);
    source.add("Peer", Geometry::Ellipse, [80., 20.], [20., 20.]);
    for posed in [false, true] {
        let mut source = source.clone();
        if posed {
            source.objects[0].placement.matrix = kurbo::Affine::rotate(0.4).as_coeffs();
        }
        let before = source.clone();
        let action = step(
            &source,
            id,
            path_editing::Edit::RoundCorners { radius_mm: 3. },
        );
        let result = prepare(&source, &[action], &AtomicBool::new(false), None).unwrap();
        let paths = vec![source.objects[0].path()];
        let selected = crate::corner_rounding::candidates(&paths, 0.001, &AtomicBool::new(false))
            .unwrap()
            .iter()
            .filter(|c| c.support == crate::corner_rounding::CornerSupport::Supported)
            .map(|c| c.id)
            .collect();
        let native =
            crate::corner_rounding::propose(&paths, &selected, 3., 0.001, &AtomicBool::new(false))
                .unwrap();
        assert_eq!(native.diagnostics.len(), 4);
        let path = result.document.objects[0].path();
        let expected = &native.paths[0];
        assert_eq!(path.elements().len(), expected.elements().len());
        for (a, b) in path.elements().iter().zip(expected.elements()) {
            let coordinates = |el: &kurbo::PathEl| match el {
                kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => vec![*p],
                kurbo::PathEl::QuadTo(a, b) => vec![*a, *b],
                kurbo::PathEl::CurveTo(a, b, c) => vec![*a, *b, *c],
                kurbo::PathEl::ClosePath => vec![],
            };
            for (a, b) in coordinates(a).iter().zip(coordinates(b)) {
                assert!(a.distance(b) < 1e-10);
            }
        }
        assert_eq!(result.document.objects[0].id, id);
        assert_eq!(
            result.document.objects[0].location,
            before.objects[0].location
        );
        assert_eq!(
            result.document.objects[0].layer_id,
            before.objects[0].layer_id
        );
        assert_eq!(result.document.objects[1], before.objects[1]);
        assert_eq!(result.document.objects.len(), 2);
        for corner in &native.diagnostics {
            assert!((corner.entry.distance(corner.center) - 3.).abs() < 0.001);
            assert!((corner.exit.distance(corner.center) - 3.).abs() < 0.001);
        }
        let mut history = crate::document::History::default();
        history.record(before.clone(), &result.document);
        let mut current = result.document.clone();
        history.undo(&mut current);
        assert_eq!(current, before);
        history.redo(&mut current);
        assert_eq!(current, result.document);
        assert!(prepare(
            &source,
            &[step(
                &source,
                id,
                path_editing::Edit::RoundCorners { radius_mm: 100. }
            )],
            &AtomicBool::new(false),
            None
        )
        .is_err());
        assert_eq!(source, before);
        assert!(prepare(
            &source,
            &[step(
                &source,
                id,
                path_editing::Edit::RoundCorners { radius_mm: 3. }
            )],
            &AtomicBool::new(true),
            None
        )
        .is_err());
    }
}

#[test]
fn individual_existing_corner_uses_read_addresses_and_exact_canonical_history() {
    let cancel = AtomicBool::new(false);
    let mut source = Document::default();
    let id = source.add("Rectangle", Geometry::Rectangle, [10., 20.], [40., 30.]);
    source.add("Peer", Geometry::Ellipse, [80., 90.], [10., 20.]);
    let rounded = prepare(
        &source,
        &[step(
            &source,
            id,
            path_editing::Edit::RoundCorners { radius_mm: 5. },
        )],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let read = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Corners,
        query: id.to_string(),
        limit: 100,
        ..Default::default()
    };
    let corners = super::node_read::capture_corners(&rounded, &read, &cancel).unwrap();
    assert_eq!(corners["total"], 4);
    let corner = corners["items"]
        .as_array()
        .unwrap()
        .iter()
        .min_by(|a, b| {
            let score = |v: &serde_json::Value| {
                v["position_mm"][0].as_f64().unwrap() + v["position_mm"][1].as_f64().unwrap()
            };
            score(a).partial_cmp(&score(b)).unwrap()
        })
        .unwrap();
    let target = serde_json::from_value(corner["target"].clone()).unwrap();
    let action = step(
        &rounded,
        id,
        path_editing::Edit::RoundCorner {
            target,
            radius_mm: 2.,
        },
    );
    let changed = prepare(&rounded, std::slice::from_ref(&action), &cancel, None)
        .unwrap()
        .document;
    assert_eq!(changed.objects[0].id, id);
    assert_eq!(changed.objects[0].location, rounded.objects[0].location);
    assert_eq!(changed.objects[0].layer_id, rounded.objects[0].layer_id);
    assert_eq!(changed.objects[1], rounded.objects[1]);
    let after = super::node_read::capture_corners(&changed, &read, &cancel).unwrap();
    assert_eq!(
        after["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| (c["radius_mm"].as_f64().unwrap() - 2.).abs() < 1e-8)
            .count(),
        1
    );
    assert!(prepare(&changed, &[action], &cancel, None).is_err());
    let mut history = crate::document::History::default();
    history.record(rounded.clone(), &changed);
    let mut current = changed.clone();
    history.undo(&mut current);
    assert_eq!(current, rounded);
    history.redo(&mut current);
    assert_eq!(current, changed);
}
