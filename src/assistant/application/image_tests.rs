use super::*;
use crate::commands::image::{ImageAssetRef, ImageSpec};
use crate::document::{ContentSource, Geometry};
use crate::image_tools::{
    CancellationToken, CropRect, ImageSource, QuarterTurn, StoredImageEdits, ToneSettings,
};
use std::sync::Arc;

fn spec() -> ImageSpec {
    ImageSpec {
        crop: None,
        flip_horizontal: false,
        flip_vertical: false,
        quarter_turn: QuarterTurn::None,
        tone: ToneSettings::default(),
    }
}
fn fixture() -> (Document, u64) {
    let mut document = Document::default();
    let mut pixels = Vec::new();
    for y in 0..3 {
        for x in 0..4 {
            pixels.extend_from_slice(&[(y * 4 + x) as u8, 20, 30, 255]);
        }
    }
    let id = document.add(
        "Original image",
        Geometry::Image {
            width: 4,
            height: 3,
            rgba: Arc::new(pixels),
        },
        [20., 30.],
        [80., 30.],
    );
    (document, id)
}
fn source(document: &Document, id: u64) -> &StoredImageEdits {
    let Some(ContentSource::Image(source)) = &document
        .objects
        .iter()
        .find(|o| o.id == id)
        .unwrap()
        .content_source
    else {
        panic!("Expected nondestructive image source")
    };
    source
}
#[test]
fn crop_flip_quarter_turn_keep_original_and_pose_with_native_physical_calibration() {
    let (mut document, id) = fixture();
    document.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 2., -1.5, 0., 90., 10.]).unwrap();
    let before = document.clone();
    let mut edit = spec();
    edit.crop = Some(CropRect {
        x: 1,
        y: 0,
        width: 2,
        height: 3,
    });
    edit.flip_horizontal = true;
    edit.quarter_turn = QuarterTurn::Clockwise90;
    edit.tone.invert = true;
    let after = prepare(
        &document,
        &[ApplicationStep::UpdateImage {
            object: EntityRef::Id(id),
            spec: edit,
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let object = &after.objects[0];
    assert_eq!(object.origin, before.objects[0].origin);
    assert_eq!(object.placement, before.objects[0].placement);
    assert_eq!(object.id, id);
    assert_eq!(object.size, [30., 40.]);
    let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    else {
        panic!("Expected pixels")
    };
    assert_eq!((*width, *height), (3, 2));
    assert_eq!(
        rgba.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>(),
        vec![10, 6, 2, 9, 5, 1]
    );
    let Geometry::Image { rgba: original, .. } = &before.objects[0].geometry else {
        unreachable!()
    };
    assert!(Arc::ptr_eq(&source(&after, id).original.rgba, original));
    assert!(source(&after, id).tone.invert);
    let reset = prepare(
        &after,
        &[ApplicationStep::UpdateImage {
            object: EntityRef::Id(id),
            spec: spec(),
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    assert_eq!(reset.objects[0].geometry, before.objects[0].geometry);
    assert_eq!(reset.objects[0].size, [80., 30.]);
    assert_eq!(document, before);
}
#[test]
fn scalar_calibration_equals_materialized_native_extents_for_all_turns_and_crops() {
    let source = ImageSource::new(4, 3, Arc::new(vec![255; 48]), [17.3, 29.7]).unwrap();
    for turn in [
        QuarterTurn::None,
        QuarterTurn::Clockwise90,
        QuarterTurn::Clockwise180,
        QuarterTurn::Clockwise270,
    ] {
        for crop in [
            None,
            Some(CropRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            }),
        ] {
            let mut edits = StoredImageEdits::new(source.clone());
            edits.crop = crop;
            edits.quarter_turn = turn;
            edits.flip_horizontal = true;
            edits.flip_vertical = true;
            for scale in [[1., 1.], [2.3, 0.7]] {
                let raw = edits
                    .transformed_source(scale, &CancellationToken::default())
                    .unwrap();
                assert_eq!(
                    edits.transformed_physical_mm(scale).unwrap(),
                    raw.physical_mm
                );
                let inferred = edits
                    .source_axis_scale_for_placement(raw.physical_mm)
                    .unwrap();
                assert!(
                    (inferred[0] - scale[0]).abs() < 1e-12
                        && (inferred[1] - scale[1]).abs() < 1e-12
                );
            }
        }
    }
}
#[test]
fn pinned_asset_creation_and_alias_update_reuse_original_without_modifying_donor() {
    let (document, _) = fixture();
    let cancel = AtomicBool::new(false);
    let rows = crate::commands::image::asset_rows(&document, "original", &cancel).unwrap();
    let asset: ImageAssetRef = serde_json::from_value(rows[0]["reference"].clone()).unwrap();
    let mut edit = spec();
    edit.crop = Some(CropRect {
        x: 1,
        y: 0,
        width: 2,
        height: 3,
    });
    edit.quarter_turn = QuarterTurn::Clockwise90;
    let created = prepare(
        &document,
        &[
            ApplicationStep::CreateImage {
                name: "Image copy".into(),
                page: EntityRef::Id(0),
                layer: EntityRef::Id(0),
                asset,
                origin_mm: [100., 50.],
                size_mm: [60., 80.],
                spec: edit,
                bind_as: "copy".into(),
            },
            ApplicationStep::UpdateImage {
                object: EntityRef::Created {
                    created: "copy".into(),
                },
                spec: spec(),
            },
        ],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(created.objects[0], document.objects[0]);
    assert_eq!(created.objects[1].origin, [100., 50.]);
    assert_eq!(created.objects[1].size, [160., 60.]);
    assert_eq!(
        source(&created, created.objects[1].id).original.rgba,
        crate::commands::image::capture_source(&document.objects[0])
            .unwrap()
            .original
            .rgba
    );
    let serialized = serde_json::to_string(&rows).unwrap();
    assert!(!serialized.contains("rgba"));
    assert!(!serialized.contains("original_bytes"));
}
#[test]
fn malformed_pin_crop_settings_and_cancellation_reject_atomic_batch() {
    let (document, id) = fixture();
    let cancel = AtomicBool::new(false);
    let before = document.clone();
    for index in 0..3 {
        let mut edit = spec();
        match index {
            0 => {
                edit.crop = Some(CropRect {
                    x: u32::MAX,
                    y: 0,
                    width: 2,
                    height: 2,
                })
            }
            1 => edit.tone.gamma = 0.,
            _ => edit.tone.contrast = 1.,
        };
        assert!(prepare(
            &document,
            &[ApplicationStep::UpdateImage {
                object: EntityRef::Id(id),
                spec: edit
            }],
            &cancel,
            None
        )
        .is_err());
    }
    let edit = ApplicationStep::UpdateImage {
        object: EntityRef::Id(id),
        spec: spec(),
    };
    let bad = ApplicationStep::CreateImage {
        name: "Refused".into(),
        page: EntityRef::Id(0),
        layer: EntityRef::Id(0),
        asset: ImageAssetRef {
            object_id: id,
            content_sha256: "0".repeat(64),
        },
        origin_mm: [1., 2.],
        size_mm: [4., 3.],
        spec: spec(),
        bind_as: "bad".into(),
    };
    assert!(prepare(&document, &[edit.clone(), bad], &cancel, None).is_err());
    assert_eq!(document, before);
    cancel.store(true, Ordering::Release);
    assert!(prepare(&document, &[edit], &cancel, None).is_err());
    let source = crate::commands::image::capture_source(&document.objects[0]).unwrap();
    assert!(source.transformed_source([1., 1.], &cancel).is_err());
    assert!(crate::commands::image::asset_digest(&source.original, &cancel).is_err());
}
#[test]
fn image_schemas_are_lazy_and_asset_read_has_only_pinned_metadata() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(scope.schema()["$defs"]["image_spec"].is_null());
    scope.enable("images").unwrap();
    let schema = scope.schema();
    assert_eq!(
        schema["$defs"]["image_spec"]["properties"]["quarter_turn"]["enum"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let (document, _) = fixture();
    let read = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::ImageAssets,
        target: None,
        query: "original".into(),
        offset: 0,
        limit: 10,
    };
    let result = read::capture(
        &document,
        &read,
        &crate::symbols::SymbolCatalog::builtins(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        result["items"][0]["original_pixels"],
        serde_json::json!([4, 3])
    );
    assert_eq!(
        result["items"][0]["reference"]["content_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert!(schema["properties"]["operations"]["items"]["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["properties"]["kind"]["enum"][0] == "update_image"));
}

#[test]
fn asset_pin_covers_original_pixel_shape_calibration_and_bytes_but_survives_adjustments() {
    let (document, id) = fixture();
    let cancel = AtomicBool::new(false);
    let original = crate::commands::image::capture_source(&document.objects[0])
        .unwrap()
        .original;
    let digest = crate::commands::image::asset_digest(&original, &cancel).unwrap();
    let mut reshaped = original.clone();
    reshaped.width = 3;
    reshaped.height = 4;
    assert_ne!(
        crate::commands::image::asset_digest(&reshaped, &cancel).unwrap(),
        digest
    );
    let mut recalibrated = original.clone();
    recalibrated.physical_mm[0] += 1.;
    assert_ne!(
        crate::commands::image::asset_digest(&recalibrated, &cancel).unwrap(),
        digest
    );
    let mut changed = original.clone();
    Arc::make_mut(&mut changed.rgba)[0] ^= 1;
    assert_ne!(
        crate::commands::image::asset_digest(&changed, &cancel).unwrap(),
        digest
    );
    let mut edit = spec();
    edit.crop = Some(CropRect {
        x: 1,
        y: 0,
        width: 2,
        height: 3,
    });
    edit.flip_vertical = true;
    let adjusted = prepare(
        &document,
        &[ApplicationStep::UpdateImage {
            object: EntityRef::Id(id),
            spec: edit,
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(
        crate::commands::image::asset_digest(&source(&adjusted, id).original, &cancel).unwrap(),
        digest
    );
    let owned = CancellationToken::default();
    owned.cancel();
    assert!(source(&adjusted, id)
        .transformed_source([1., 1.], &owned)
        .is_err());
}

#[test]
fn image_transform_cancellation_reaches_inside_one_wide_row() {
    use crate::image_tools::{ImageCancellation, ImageError};
    use std::sync::atomic::AtomicUsize;
    struct CancelAfter(AtomicUsize);
    impl ImageCancellation for CancelAfter {
        fn is_cancelled(&self) -> bool {
            self.0.fetch_add(1, Ordering::AcqRel) >= 2
        }
    }
    let source = ImageSource::new(100000, 1, Arc::new(vec![255; 400000]), [100., 1.]).unwrap();
    let cancel = CancelAfter(AtomicUsize::new(0));
    assert!(matches!(
        crate::image_tools::flip_horizontal(&source, &cancel),
        Err(ImageError::Cancelled)
    ));
    assert_eq!(cancel.0.load(Ordering::Acquire), 3);
}

fn imported_steps(
    image: &crate::assistant::image_attachment::ImageAttachment,
) -> Vec<ApplicationStep> {
    vec![
        ApplicationStep::ImportImageAttachment {
            attachment_id: image.id().into(),
            name: "Imported reference".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(0),
            origin_mm: [10., 20.],
            size_mm: [32., 24.],
            bind_as: "raster".into(),
        },
        ApplicationStep::TraceImage {
            object: EntityRef::Created {
                created: "raster".into(),
            },
            layer: EntityRef::Id(0),
            settings: crate::image_tools::SmoothTraceSettings {
                fit: crate::image_tools::SmoothTraceFit::Pixel,
                ..Default::default()
            },
        },
    ]
}
fn imported_run(
    document: &Document,
    steps: &[ApplicationStep],
    images: &[crate::assistant::image_attachment::ImageAttachment],
    cancel: &AtomicBool,
) -> Result<ApplicationProposal, DirectError> {
    prepare_with_runtime(
        document,
        steps,
        cancel,
        None,
        None,
        &[],
        Some(&ApplicationRuntime {
            images,
            materials: None,
            document_id: "image-import-test",
            revision: 0,
            generation: 1,
            nesting: None,
        }),
    )
}
#[test]
fn raster_import_trace_alias_retains_source_pixels_and_explicit_millimetres() {
    let images = vec![crate::assistant::image_attachment::fixture()];
    let before = Document::default();
    let steps = imported_steps(&images[0]);
    let result = imported_run(&before, &steps, &images, &AtomicBool::new(false)).unwrap();
    assert!(result.document.objects.len() >= 2);
    let imported = &result.document.objects[0];
    assert_eq!(imported.origin, [10., 20.]);
    assert_eq!(imported.size, [32., 24.]);
    assert!(!imported.processing_assigned);
    assert_eq!(
        imported.imported_source.as_ref().unwrap().source_sha256,
        images[0].file_digest()
    );
    let original = source(&result.document, imported.id);
    assert_eq!(
        original.original.rgba,
        images[0]
            .source([32., 24.], &AtomicBool::new(false))
            .unwrap()
            .rgba
    );
    let mut single = imported_run(&before, &steps[..1], &images, &AtomicBool::new(false))
        .unwrap()
        .document;
    assert_eq!(single.objects[0], *imported);
    for path in &result.document.objects[1..] {
        assert_eq!(path.location, imported.location);
        let b = path.bounds();
        assert!(
            b.x0 >= 10. - 1e-9 && b.y0 >= 20. - 1e-9 && b.x1 <= 42. + 1e-9 && b.y1 <= 44. + 1e-9
        );
    }
    // Serialized source remains editable and exact, including provenance.
    let roundtrip: Document =
        serde_json::from_str(&serde_json::to_string(&result.document).unwrap()).unwrap();
    assert_eq!(roundtrip, result.document);
    single.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 1., -1., 0., 70., 5.]).unwrap();
    let source_before = single.objects[0].clone();
    let trace = crate::commands::image_trace::propose(
        &single,
        source_before.id,
        0,
        &crate::image_tools::SmoothTraceSettings {
            fit: crate::image_tools::SmoothTraceFit::Pixel,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(trace.document.objects[0], source_before);
    assert!(trace.document.objects[1..]
        .iter()
        .all(|p| p.placement == source_before.placement));
}
#[test]
fn raster_import_trace_rejects_missing_resources_late_error_and_cancellation() {
    let images = vec![crate::assistant::image_attachment::fixture()];
    let before = Document::default();
    let mut steps = imported_steps(&images[0]);
    assert!(imported_run(&before, &steps, &[], &AtomicBool::new(false)).is_err());
    assert!(imported_run(&before, &steps, &images, &AtomicBool::new(true)).is_err());
    steps.push(ApplicationStep::UpdateImage {
        object: EntityRef::Id(u64::MAX),
        spec: spec(),
    });
    assert!(imported_run(&before, &steps, &images, &AtomicBool::new(false)).is_err());
    assert!(before.objects.is_empty());
    let ApplicationStep::ImportImageAttachment { size_mm, .. } = &mut steps[0] else {
        unreachable!()
    };
    *size_mm = [0., 24.];
    assert!(imported_run(&before, &steps[..1], &images, &AtomicBool::new(false)).is_err());
}
#[test]
fn raster_import_direct_replay_requires_still_admitted_image() {
    use crate::assistant::direct::*;
    let images = vec![crate::assistant::image_attachment::fixture()];
    let doc = Document::default();
    let mut session = DirectSession::new("raster".into(), &doc, 0, &[]).unwrap();
    let request = DirectRequest {
        protocol_version: DIRECT_PROTOCOL_VERSION,
        document_id: "raster".into(),
        request_id: "once".into(),
        expected_revision: 0,
        command: DirectCommand::ApplicationTransaction {
            steps: imported_steps(&images[0]),
        },
    };
    session
        .prepare_with_hooks(
            &doc,
            0,
            request.clone(),
            &AtomicBool::new(false),
            None,
            None,
            &[],
            None,
            None,
            &images,
        )
        .unwrap();
    assert!(session
        .prepare_with_hooks(
            &doc,
            0,
            request,
            &AtomicBool::new(false),
            None,
            None,
            &[],
            None,
            None,
            &[]
        )
        .is_err());
}
