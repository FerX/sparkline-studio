use super::*;
use crate::commands::copies::CopySpec;
use crate::document::Geometry;
use crate::linked_artwork::{
    LinearArraySpec, LinkKind, LinkedOffsetSpec, OffsetCap, OffsetDirection, OffsetJoin,
    RadialArraySpec,
};
fn fixture() -> (Document, u64) {
    let mut d = Document::default();
    let id = d.add("Source", Geometry::Rectangle, [10., 20.], [10., 5.]);
    (d, id)
}
fn linear(columns: u32) -> CopySpec {
    CopySpec::LinearArray(LinearArraySpec {
        columns,
        rows: 1,
        pitch_mm: [20., 0.],
    })
}
fn create(source: u64, spec: CopySpec) -> ApplicationStep {
    ApplicationStep::CreateCopies {
        name: "Copies".into(),
        sources: vec![EntityRef::Id(source)],
        spec,
        guide: None,
        world_offset_mm: [0., 30.],
        bind_as: "copies".into(),
    }
}
fn alias() -> EntityRef {
    EntityRef::Created {
        created: "copies".into(),
    }
}
#[test]
fn native_linear_creation_update_and_unlink_retain_parameters_sources_and_identity() {
    let (d, id) = fixture();
    let cancel = AtomicBool::new(false);
    let result = prepare(
        &d,
        &[
            create(id, linear(3)),
            ApplicationStep::UpdateCopies {
                object: alias(),
                spec: linear(4),
                guide: None,
            },
        ],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(result.objects[0], d.objects[0]);
    assert_eq!(result.objects.len(), 2);
    assert_eq!(result.linked_artwork.len(), 1);
    crate::linked_artwork::require_document_fresh(&result).unwrap();
    let output = result.linked_artwork[0].output_id;
    let object = result.objects.iter().find(|o| o.id == output).unwrap();
    assert_eq!(object.name, "Copies");
    assert!((object.bounds().width() - 70.).abs() < 1e-10);
    let unlinked = prepare(
        &result,
        &[ApplicationStep::UnlinkCopies {
            objects: vec![EntityRef::Id(output)],
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert!(unlinked.linked_artwork.is_empty());
    assert_eq!(unlinked.objects, result.objects);
}
#[test]
fn source_change_and_native_link_resolution_are_one_private_result_and_selection_is_read_only() {
    let (d, id) = fixture();
    let cancel = AtomicBool::new(false);
    let mut linked = prepare(&d, &[create(id, linear(3))], &cancel, None)
        .unwrap()
        .document;
    linked.objects[0].size[0] = 12.;
    assert!(crate::linked_artwork::require_document_fresh(&linked).is_err());
    let selected = prepare(
        &linked,
        &[ApplicationStep::SelectArtwork {
            objects: vec![EntityRef::Id(id)],
        }],
        &cancel,
        None,
    )
    .unwrap();
    assert_eq!(selected.document, linked);
    let updated = prepare(
        &linked,
        &[ApplicationStep::TranslateArtwork {
            objects: vec![EntityRef::Id(id)],
            delta_mm: [4., 0.],
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    crate::linked_artwork::require_document_fresh(&updated).unwrap();
    assert!((updated.objects[1].bounds().width() - 52.).abs() < 1e-10);
    assert_eq!(linked.objects[0].origin, [10., 20.]);
    let mut corrupted = updated.clone();
    corrupted.objects[1].size[0] += 2.;
    let before = corrupted.clone();
    assert!(prepare(
        &corrupted,
        &[ApplicationStep::TranslateArtwork {
            objects: vec![EntityRef::Id(id)],
            delta_mm: [4., 0.]
        }],
        &cancel,
        None
    )
    .is_err());
    assert_eq!(corrupted, before);
}
#[test]
fn clone_radial_offset_and_path_use_native_services_and_host_owned_creation_frame() {
    let (mut d, id) = fixture();
    let cancel = AtomicBool::new(false);
    let specs = vec![
        CopySpec::Clone,
        CopySpec::RadialArray(RadialArraySpec {
            count: 4,
            center_mm: [30., 2.5],
            start_degrees: 0.,
            step_degrees: 90.,
            rotate_items: true,
        }),
        CopySpec::Offset(LinkedOffsetSpec {
            distance_mm: 1.,
            count: 2,
            step_mm: 1.,
            direction: OffsetDirection::Both,
            join: OffsetJoin::Round,
            close_open: false,
            cap: OffsetCap::Straight,
            tolerance_mm: 0.001,
        }),
    ];
    for spec in specs {
        let result = prepare(&d, &[create(id, spec)], &cancel, None)
            .unwrap()
            .document;
        assert_eq!(result.objects[0], d.objects[0]);
        crate::linked_artwork::require_document_fresh(&result).unwrap();
    }
    let guide = d.add(
        "Guide",
        Geometry::Path {
            ops: vec![
                crate::document::Op::M([0., 0.]),
                crate::document::Op::L([1., 1.]),
            ],
        },
        [50., 50.],
        [100., 20.],
    );
    d.objects[0].placement =
        crate::placement::AffinePlacement::new([1., 0.2, 0., 1., 3., 4.]).unwrap();
    let spec = CopySpec::PathArray(crate::path_array::PathArraySpec {
        spacing: crate::path_array::PathSpacing::Count { count: 4 },
        ..Default::default()
    });
    let mut step = create(id, spec.clone());
    let ApplicationStep::CreateCopies { guide: g, .. } = &mut step else {
        unreachable!()
    };
    *g = Some(EntityRef::Id(guide));
    let result = prepare(&d, &[step], &cancel, None).unwrap().document;
    assert_eq!(result.objects[1], d.objects[1]);
    let LinkKind::PathArray(path) = &result.linked_artwork[0].kind else {
        panic!("Expected path array")
    };
    assert_eq!(path.creation_frame, d.objects[0].placement);
    let updated = prepare(
        &result,
        &[ApplicationStep::UpdateCopies {
            object: EntityRef::Id(result.linked_artwork[0].output_id),
            spec,
            guide: Some(EntityRef::Id(guide)),
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(updated, result);
}
#[test]
fn multi_parent_clone_and_explicit_explosion_follow_native_semantics_and_rollback() {
    let (mut d, id) = fixture();
    let second = d.add("Second", Geometry::Ellipse, [25., 20.], [5., 5.]);
    let cancel = AtomicBool::new(false);
    let mut step = create(id, CopySpec::Clone);
    let ApplicationStep::CreateCopies { sources, .. } = &mut step else {
        unreachable!()
    };
    sources.push(EntityRef::Id(second));
    let clone = prepare(&d, &[step], &cancel, None).unwrap().document;
    assert_eq!(
        clone.linked_artwork[0].geometry_source_ids(),
        vec![id, second]
    );
    let array = prepare(&d, &[create(id, linear(3))], &cancel, None)
        .unwrap()
        .document;
    let output = array.linked_artwork[0].output_id;
    let explode = ApplicationStep::ExplodeCopies {
        object: EntityRef::Id(output),
    };
    assert!(explode.allows_artwork_removal());
    let proposal = prepare(&array, &[explode], &cancel, None).unwrap();
    let selected = proposal.selection.as_ref().unwrap();
    assert_eq!(selected.len(), 3);
    assert!(selected
        .iter()
        .all(|id| proposal.document.objects.iter().any(|o| o.id == *id)));
    let result = proposal.document;
    assert_eq!(result.objects.len(), 5);
    assert_eq!(result.objects[..2], d.objects);
    assert!(result.linked_artwork.is_empty());
    assert!(!result.objects.iter().any(|o| o.id == output));
    let before = d.clone();
    assert!(prepare(
        &d,
        &[
            create(id, linear(3)),
            ApplicationStep::UpdateCopies {
                object: alias(),
                spec: linear(0),
                guide: None
            }
        ],
        &cancel,
        None
    )
    .is_err());
    assert_eq!(d, before);
    cancel.store(true, Ordering::Release);
    assert!(prepare(&d, &[create(id, linear(3))], &cancel, None).is_err());
}
#[test]
fn copies_metadata_and_schemas_are_scoped_and_do_not_expose_mutable_creation_matrices() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(scope.schema()["$defs"]["copy_spec"].is_null());
    scope.enable("copies").unwrap();
    assert_eq!(
        scope.schema()["$defs"]["copy_spec"]["anyOf"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    let (d, id) = fixture();
    let result = prepare(&d, &[create(id, linear(3))], &AtomicBool::new(false), None)
        .unwrap()
        .document;
    let metadata =
        crate::commands::copies::metadata(&result, result.linked_artwork[0].output_id).unwrap();
    assert_eq!(metadata["source_ids"], serde_json::json!([id]));
    assert_eq!(metadata["spec"]["settings"]["columns"], 3);
    assert!(metadata["source_retained"].as_bool().unwrap());
    assert!(!metadata.to_string().contains("creation_frame"));
}

#[test]
fn path_guide_alias_metadata_and_rejected_sources_preserve_native_boundaries() {
    use crate::assistant::chat::{ReadFamily, SceneRead};
    let (d, id) = fixture();
    let cancel = AtomicBool::new(false);
    let layout = crate::path_array::PathArraySpec {
        pattern: vec![1., 2.],
        ..Default::default()
    };
    let mut step = create(id, CopySpec::PathArray(layout.clone()));
    let ApplicationStep::CreateCopies { guide, .. } = &mut step else {
        unreachable!()
    };
    *guide = Some(EntityRef::Created {
        created: "guide".into(),
    });
    let result = prepare(
        &d,
        &[
            ApplicationStep::CreateDrawing {
                name: "Guide".into(),
                page: EntityRef::Id(0),
                layer: EntityRef::Id(0),
                source: crate::drawing::DrawingSource {
                    kind: crate::drawing::DrawingKind::Line,
                    points: vec![[50., 60.], [150., 60.]],
                    handles: vec![],
                    closed: false,
                },
                bind_as: "guide".into(),
            },
            step,
        ],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let output = result.linked_artwork[0].output_id;
    let read = SceneRead {
        family: ReadFamily::Artwork,
        target: Some(query::ArtworkQuery {
            object_ids: vec![output],
            ..Default::default()
        }),
        query: String::new(),
        offset: 0,
        limit: 1,
    };
    let metadata = query::capture(&result, &read, &cancel).unwrap();
    assert_eq!(
        metadata["items"][0]["linked_copy"]["guide_id"],
        result.objects[1].id
    );
    assert_eq!(
        metadata["items"][0]["linked_copy"]["spec"]["settings"]["pattern"],
        serde_json::json!([1., 2.])
    );
    let mut forged = serde_json::to_value(CopySpec::PathArray(layout)).unwrap();
    forged["settings"]["creation_frame"] = serde_json::json!([1, 0, 0, 1, 0, 0]);
    assert!(serde_json::from_value::<CopySpec>(forged).is_err());
    let mut raster = d.clone();
    let image = raster.add(
        "Raster",
        Geometry::Image {
            width: 1,
            height: 1,
            rgba: std::sync::Arc::new(vec![255; 4]),
        },
        [0., 0.],
        [1., 1.],
    );
    assert!(prepare(&raster, &[create(image, CopySpec::Clone)], &cancel, None).is_err());
    let mut invalid = create(id, linear(3));
    let ApplicationStep::CreateCopies { guide, .. } = &mut invalid else {
        unreachable!()
    };
    *guide = Some(EntityRef::Id(result.objects[1].id));
    assert!(prepare(&result, &[invalid], &cancel, None).is_err());
}

#[test]
fn exact_unlink_and_explode_are_distinct_and_native_output_matches_shared_service() {
    let (d, id) = fixture();
    let cancel = AtomicBool::new(false);
    let result = prepare(&d, &[create(id, linear(3))], &cancel, None)
        .unwrap()
        .document;
    let expected = crate::linked_artwork::create_in_document(
        &d,
        id,
        LinkKind::LinearArray(LinearArraySpec {
            columns: 3,
            rows: 1,
            pitch_mm: [20., 0.],
        }),
        [0., 30.],
        &cancel,
    )
    .unwrap();
    assert_eq!(
        result.objects[1].geometry,
        expected.document.objects[1].geometry
    );
    assert_eq!(
        result.objects[1].placement,
        expected.document.objects[1].placement
    );
    let clone = prepare(&d, &[create(id, CopySpec::Clone)], &cancel, None)
        .unwrap()
        .document;
    assert!(prepare(
        &clone,
        &[ApplicationStep::ExplodeCopies {
            object: EntityRef::Id(clone.linked_artwork[0].output_id)
        }],
        &cancel,
        None
    )
    .is_err());
    let unlinked = prepare(
        &clone,
        &[ApplicationStep::UnlinkCopies {
            objects: vec![EntityRef::Id(clone.linked_artwork[0].output_id)],
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(unlinked.objects, clone.objects);
}
