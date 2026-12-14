use super::*;
use crate::commands::text::{TextFont, TextSpec};
use crate::commands::text_path::TextPathSpec;
use crate::document::{ContentSource, Geometry};
use crate::text::{HorizontalAlign, VerticalAlign};
use crate::text_on_path::PathAlignment;

fn text_spec(content: &str) -> TextSpec {
    TextSpec {
        content: content.into(),
        font: TextFont::BundledOutline,
        height_mm: 5.,
        line_height_mm: 6.,
        letter_spacing_mm: 0.,
        horizontal_align: HorizontalAlign::Left,
        vertical_align: VerticalAlign::Top,
        uppercase: false,
        welded: false,
        bend_angle_degrees: 0.,
    }
}
fn path_spec() -> TextPathSpec {
    TextPathSpec {
        alignment: PathAlignment::Start,
        start_offset_mm: 2.,
        baseline_offset_mm: 1.,
        extra_spacing_mm: 0.,
        reverse_path: false,
        use_kerning: true,
        tolerance_mm: 0.001,
    }
}
fn fixture() -> (Document, u64, u64) {
    let document = prepare(
        &Document::default(),
        &[ApplicationStep::CreateText {
            name: "Retain name".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(0),
            origin_mm: [12., 34.],
            spec: text_spec("AB"),
            bind_as: "text".into(),
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let mut document = document;
    let text = document.objects[0].id;
    let guide = document.add(
        "Guide",
        Geometry::Path {
            ops: vec![
                crate::document::Op::M([0., 0.]),
                crate::document::Op::C([0.25, -0.1], [0.75, 0.1], [1., 0.]),
            ],
        },
        [20., 80.],
        [150., 30.],
    );
    (document, text, guide)
}
fn attach(text: u64, guide: u64) -> ApplicationStep {
    ApplicationStep::AttachTextToPath {
        object: EntityRef::Id(text),
        guide: EntityRef::Id(guide),
        path_spec: path_spec(),
    }
}
fn attached(document: &Document, id: u64) -> &crate::document::TextOnPathSource {
    let object = document.objects.iter().find(|o| o.id == id).unwrap();
    let Some(ContentSource::TextOnPath(source)) = &object.content_source else {
        panic!("Expected editable path text")
    };
    source
}

#[test]
fn transformed_attachment_and_detach_preserve_native_pose_anchor_assets_and_guide() {
    let (mut document, text, guide) = fixture();
    document.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 1.5, -2., 0., 80., 40.]).unwrap();
    document.objects[1].placement =
        crate::placement::AffinePlacement::new([1., 0.2, 0., 1., 5., -3.]).unwrap();
    let original = document.objects[0].clone();
    let guide_before = document.objects[1].clone();
    let result = prepare(
        &document,
        &[attach(text, guide)],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let source = attached(&result, text);
    assert_eq!(source.text_anchor, Some(original.origin));
    assert_eq!(source.source_path_id, Some(guide));
    assert_eq!(result.objects[0].placement, original.placement);
    assert_eq!(result.objects[0].name, original.name);
    assert_eq!(result.objects[1], guide_before);
    let restored_guide = Geometry::Path {
        ops: source.path_ops.clone(),
    }
    .path(source.path_origin, source.path_size);
    let expected = original
        .placement
        .inverse()
        .unwrap()
        .map_path(guide_before.path());
    assert_eq!(restored_guide.elements().len(), expected.elements().len());
    let point = |a: kurbo::Point, b: kurbo::Point| {
        assert!(
            a.distance(b) < 1e-10,
            "Guide coordinate error: {a:?} vs {b:?}"
        )
    };
    for (actual, expected) in restored_guide.elements().iter().zip(expected.elements()) {
        match (actual, expected) {
            (kurbo::PathEl::MoveTo(a), kurbo::PathEl::MoveTo(b))
            | (kurbo::PathEl::LineTo(a), kurbo::PathEl::LineTo(b)) => point(*a, *b),
            (kurbo::PathEl::CurveTo(a, b, c), kurbo::PathEl::CurveTo(x, y, z)) => {
                point(*a, *x);
                point(*b, *y);
                point(*c, *z);
            }
            other => panic!("Unexpected guide elements {other:?}"),
        }
    }
    let detached = prepare(
        &result,
        &[ApplicationStep::DetachTextFromPath {
            object: EntityRef::Id(text),
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    assert_eq!(detached.objects[0], original);
    assert_eq!(detached.objects[1], guide_before);
}

#[test]
fn updates_retain_snapshot_and_explicit_reattachment_refreshes_it_without_losing_anchor() {
    let (document, text, guide) = fixture();
    let cancel = AtomicBool::new(false);
    let mut result = prepare(&document, &[attach(text, guide)], &cancel, None)
        .unwrap()
        .document;
    let snapshot = attached(&result, text).clone();
    result.objects[1].origin[1] += 20.;
    let mut changed = text_spec("CD");
    changed.font = TextFont::Current;
    let updated = prepare(
        &result,
        &[ApplicationStep::UpdateTextOnPath {
            object: EntityRef::Id(text),
            text: changed,
            path_spec: path_spec(),
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let source = attached(&updated, text);
    assert_eq!(source.path_ops, snapshot.path_ops);
    assert_eq!(source.path_origin, snapshot.path_origin);
    assert_eq!(source.text.content, "CD");
    assert!(std::sync::Arc::ptr_eq(
        &source.text.font_data,
        &snapshot.text.font_data
    ));
    let refreshed = prepare(&updated, &[attach(text, guide)], &cancel, None)
        .unwrap()
        .document;
    assert_ne!(attached(&refreshed, text).path_origin, snapshot.path_origin);
    assert_eq!(attached(&refreshed, text).text_anchor, snapshot.text_anchor);
    assert_eq!(refreshed.objects[1], updated.objects[1]);
}

#[test]
fn invalid_guides_wrong_owner_hidden_sources_missing_glyphs_and_cancel_reject_whole_batch() {
    let (document, text, guide) = fixture();
    let cancel = AtomicBool::new(false);
    for kind in 0..4 {
        let mut broken = document.clone();
        match kind {
            0 => broken.objects[1].visible = false,
            1 => broken.objects[1].content_source = broken.objects[0].content_source.clone(),
            2 => {
                broken.objects[1].location =
                    crate::document::ArtworkLocation::Unplaced { unplaced_job: 0 }
            }
            _ => {
                broken.objects[1].geometry = Geometry::Path {
                    ops: vec![
                        crate::document::Op::M([0., 0.]),
                        crate::document::Op::L([1., 0.]),
                        crate::document::Op::M([0., 1.]),
                        crate::document::Op::L([1., 1.]),
                    ],
                }
            }
        }
        let before = broken.clone();
        assert!(prepare(&broken, &[attach(text, guide)], &cancel, None).is_err());
        assert_eq!(broken, before);
    }
    let result = prepare(&document, &[attach(text, guide)], &cancel, None)
        .unwrap()
        .document;
    let mut unavailable = text_spec("\u{10ffff}");
    unavailable.font = TextFont::Current;
    assert!(prepare(
        &result,
        &[ApplicationStep::UpdateTextOnPath {
            object: EntityRef::Id(text),
            text: unavailable,
            path_spec: path_spec()
        }],
        &cancel,
        None
    )
    .is_err());
    cancel.store(true, Ordering::Release);
    assert!(prepare(&document, &[attach(text, guide)], &cancel, None).is_err());
    assert!(crate::commands::text_path::layout(attached(&result, text), &cancel).is_err());
    assert!(matches!(
        document.objects[0].content_source,
        Some(ContentSource::Text(_))
    ));
}

#[test]
fn text_path_aliases_are_atomic_and_scoped_schema_and_metadata_are_complete() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(scope.schema()["$defs"]["text_path_spec"].is_null());
    scope.enable("text_path").unwrap();
    let schema = scope.schema();
    assert_eq!(
        schema["$defs"]["text_path_spec"]["properties"]["alignment"]["enum"],
        serde_json::json!(["start", "center", "end"])
    );
    assert!(!schema["$defs"]["text_spec"].is_null());
    let alias = |name: &str| EntityRef::Created {
        created: name.into(),
    };
    let steps = vec![
        ApplicationStep::CreateText {
            name: "Alias text".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(0),
            origin_mm: [12., 34.],
            spec: text_spec("AB"),
            bind_as: "text".into(),
        },
        ApplicationStep::CreateShape {
            shape: ShapeKind::Rectangle,
            name: "Alias guide".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(0),
            origin_mm: [10., 60.],
            size_mm: [100., 30.],
            bind_as: "guide".into(),
        },
        ApplicationStep::AttachTextToPath {
            object: alias("text"),
            guide: alias("guide"),
            path_spec: path_spec(),
        },
    ];
    let source = Document::default();
    let result = prepare(&source, &steps, &AtomicBool::new(false), None)
        .unwrap()
        .document;
    let rows =
        crate::commands::text::font_rows(&result, "Roboto", &AtomicBool::new(false)).unwrap();
    assert!(rows.iter().any(|r| r["origin"] == "document"));
    let mut failing = steps.clone();
    failing.push(ApplicationStep::AttachTextToPath {
        object: alias("text"),
        guide: EntityRef::Id(99999),
        path_spec: path_spec(),
    });
    assert!(prepare(&source, &failing, &AtomicBool::new(false), None).is_err());
    assert!(source.objects.is_empty());
    let mut legacy = result.clone();
    let Some(ContentSource::TextOnPath(path)) = &mut legacy.objects[0].content_source else {
        panic!("Expected path text")
    };
    path.text_anchor = None;
    let fallback = legacy.objects[0].origin;
    let (straight, anchor) =
        crate::commands::text_path::detached_source(&legacy.objects[0]).unwrap();
    assert_eq!(anchor, fallback);
    assert_eq!(straight.bend_angle_degrees, 0.);
}

#[test]
fn path_text_reads_expose_detach_anchor_kerning_and_snapshot_semantics_without_font_bytes() {
    use crate::assistant::chat::{ReadFamily, SceneRead};
    let (document, text, guide) = fixture();
    let cancel = AtomicBool::new(false);
    let result = prepare(&document, &[attach(text, guide)], &cancel, None)
        .unwrap()
        .document;
    let request = SceneRead {
        family: ReadFamily::Artwork,
        target: Some(query::ArtworkQuery {
            object_ids: vec![text],
            ..Default::default()
        }),
        query: String::new(),
        offset: 0,
        limit: 10,
    };
    let read = query::capture(&result, &request, &cancel).unwrap();
    let source = &read["items"][0]["editable_source"];
    assert_eq!(source["text_anchor_mm"], serde_json::json!([12., 34.]));
    assert_eq!(source["text_anchor_is_legacy_fallback"], false);
    assert_eq!(source["use_kerning"], true);
    assert_eq!(source["source_path_id"], guide);
    assert!(source["guide_semantics"]
        .as_str()
        .unwrap()
        .contains("snapshot"));
    assert!(!read.to_string().contains("font_data"));
    let rows = crate::commands::text::font_rows(&result, "Roboto", &cancel).unwrap();
    let reference =
        rows.iter().find(|row| row["origin"] == "document").unwrap()["reference"].clone();
    let mut reused = text_spec("M");
    reused.font = serde_json::from_value(reference).unwrap();
    let source =
        crate::commands::text::resolve_source(&result, &reused, None, &cancel, None).unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &source.font_data,
        &attached(&result, text).text.font_data
    ));
}
