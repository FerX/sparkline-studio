use super::*;
use crate::commands::text::{TextFont, TextSpec};
use crate::document::{ContentSource, Geometry};
use crate::text::{HorizontalAlign, VerticalAlign};

fn spec(content: &str) -> TextSpec {
    TextSpec {
        content: content.into(),
        font: TextFont::BundledOutline,
        height_mm: 10.,
        line_height_mm: 12.,
        letter_spacing_mm: 0.,
        horizontal_align: HorizontalAlign::Left,
        vertical_align: VerticalAlign::Top,
        uppercase: false,
        welded: false,
        bend_angle_degrees: 0.,
    }
}
fn create(spec: TextSpec) -> ApplicationStep {
    ApplicationStep::CreateText {
        name: "Custom title".into(),
        page: EntityRef::Id(0),
        layer: EntityRef::Id(0),
        origin_mm: [30., 40.],
        spec,
        bind_as: "text".into(),
    }
}
fn alias() -> EntityRef {
    EntityRef::Created {
        created: "text".into(),
    }
}

#[test]
fn editable_text_has_native_physical_capital_height_and_shared_immutable_font() {
    let document = Document::default();
    let prepared = prepare(
        &document,
        &[create(spec("M"))],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let object = &prepared.document.objects[0];
    assert!((object.size[1] - 10.).abs() < 1e-9);
    assert!((object.origin[0] - 30.).abs() < 1e-9 && (object.origin[1] - 40.).abs() < 1e-9);
    assert_eq!(object.name, "Custom title");
    let Some(ContentSource::Text(source)) = &object.content_source else {
        panic!("Expected editable text")
    };
    assert_eq!(source.content, "M");
    assert_eq!(source.font_family, "Roboto");
    assert!(!source.monoline);
    assert!(!source.font_data.is_empty());
    assert!(document.objects.is_empty());
}

#[test]
fn source_update_after_rotation_keeps_identity_pose_anchor_and_custom_name() {
    let source = prepare(
        &Document::default(),
        &[create(spec("M"))],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let mut source = source;
    source.add("Keep", Geometry::Rectangle, [1., 2.], [3., 4.]);
    let object = &mut source.objects[0];
    let id = object.id;
    object.placement =
        crate::placement::AffinePlacement::new([0., 2., -1.5, 0., 80., 12.]).unwrap();
    let original = object.clone();
    let mut change = spec("Caffè 0002");
    change.font = TextFont::Current;
    change.height_mm = 12.;
    let after = prepare(
        &source,
        &[ApplicationStep::UpdateText {
            object: EntityRef::Id(id),
            spec: change,
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let updated = &after.objects[0];
    assert_eq!(updated.id, id);
    assert_eq!(updated.placement, original.placement);
    assert_eq!(updated.location, original.location);
    assert_eq!(updated.layer_id, original.layer_id);
    assert_eq!(updated.name, "Custom title");
    assert_eq!(updated.origin, original.origin);
    assert_eq!(source.objects[1], after.objects[1]);
    let (Some(ContentSource::Text(a)), Some(ContentSource::Text(b))) =
        (&original.content_source, &updated.content_source)
    else {
        panic!("Expected editable sources")
    };
    assert!(std::sync::Arc::ptr_eq(&a.font_data, &b.font_data));
    assert_eq!(b.content, "Caffè 0002");
}

#[test]
fn font_read_exposes_selectors_and_pins_document_face_without_bytes_or_paths() {
    let source = prepare(
        &Document::default(),
        &[create(spec("M"))],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let rows =
        crate::commands::text::font_rows(&source, "Roboto", &AtomicBool::new(false)).unwrap();
    let record = rows.iter().find(|r| r["origin"] == "document").unwrap();
    let reference: TextFont = serde_json::from_value(record["reference"].clone()).unwrap();
    let mut reused = spec("Reused");
    reused.font = reference;
    let resolved = crate::commands::text::resolve_source(
        &source,
        &reused,
        None,
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let Some(ContentSource::Text(previous)) = &source.objects[0].content_source else {
        panic!("Expected text")
    };
    assert!(std::sync::Arc::ptr_eq(
        &resolved.font_data,
        &previous.font_data
    ));
    let encoded = serde_json::to_string(&rows).unwrap();
    assert!(!encoded.contains("font_data"));
    assert!(!encoded.contains("file_path"));
    if let TextFont::DocumentText { content_sha256, .. } = &mut reused.font {
        *content_sha256 = "0".repeat(64)
    }
    assert!(crate::commands::text::resolve_source(
        &source,
        &reused,
        None,
        &AtomicBool::new(false),
        None
    )
    .is_err());
    reused.font = serde_json::from_value(record["reference"].clone()).unwrap();
    if let TextFont::DocumentText { face_index, .. } = &mut reused.font {
        *face_index += 1;
    }
    assert!(crate::commands::text::resolve_source(
        &source,
        &reused,
        None,
        &AtomicBool::new(false),
        None
    )
    .is_err());
    reused.font = serde_json::from_value(record["reference"].clone()).unwrap();
    if let TextFont::DocumentText { monoline, .. } = &mut reused.font {
        *monoline = !*monoline;
    }
    assert!(crate::commands::text::resolve_source(
        &source,
        &reused,
        None,
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(
        crate::commands::text::font_rows(&Document::default(), "", &AtomicBool::new(false))
            .unwrap()
            .len(),
        7
    );
}

#[test]
fn missing_glyph_or_wrong_source_or_cancel_cannot_publish_partial_text_batch() {
    let document = Document::default();
    assert!(prepare(
        &document,
        &[
            create(spec("M")),
            ApplicationStep::UpdateText {
                object: alias(),
                spec: spec("\u{10ffff}")
            }
        ],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert!(document.objects.is_empty());
    let mut invalid = spec("M");
    invalid.font = TextFont::Current;
    assert!(prepare(&document, &[create(invalid)], &AtomicBool::new(false), None).is_err());
    assert!(prepare(
        &document,
        &[create(spec("M"))],
        &AtomicBool::new(true),
        None
    )
    .is_err());
    let mut document = document;
    let id = document.add("Keep", Geometry::Rectangle, [1., 2.], [3., 4.]);
    let before = document.clone();
    assert!(prepare(
        &document,
        &[ApplicationStep::UpdateText {
            object: EntityRef::Id(id),
            spec: spec("M")
        }],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(document, before);
}

#[test]
fn native_monoline_fonts_bend_weld_and_unknown_font_are_explicit() {
    let document = Document::default();
    for font in crate::text::BundledSingleLineFont::ALL {
        let mut options = spec("HELLO");
        options.font = TextFont::BundledSingleLine {
            family: font.family().into(),
        };
        let result = prepare(
            &document,
            &[create(options.clone())],
            &AtomicBool::new(false),
            None,
        )
        .unwrap()
        .document;
        let Some(ContentSource::Text(source)) = &result.objects[0].content_source else {
            panic!("Expected source")
        };
        assert!(source.monoline);
        assert_eq!(source.font_family, font.family());
        options.welded = true;
        assert!(prepare(&document, &[create(options)], &AtomicBool::new(false), None).is_err());
    }
    let mut bent = spec("HELLO");
    bent.bend_angle_degrees = 30.;
    bent.welded = true;
    let result = prepare(&document, &[create(bent)], &AtomicBool::new(false), None)
        .unwrap()
        .document;
    let Some(ContentSource::Text(source)) = &result.objects[0].content_source else {
        panic!("Expected source")
    };
    assert!(source.welded);
    assert_eq!(source.bend_angle_degrees, 30.);
    let mut unknown = spec("M");
    unknown.font = TextFont::BundledSingleLine {
        family: "Invented".into(),
    };
    assert!(prepare(&document, &[create(unknown)], &AtomicBool::new(false), None).is_err());
}

#[test]
fn text_schema_loads_independently_and_fonts_read_returns_only_admitted_metadata() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("create_text"));
    scope.enable("text").unwrap();
    let schema = scope.schema();
    assert!(schema["$defs"]["text_spec"].is_object());
    assert!(!schema.to_string().contains("font_data"));
    assert!(!schema.to_string().contains("create_code"));
    assert!(scope.instructions().contains("INK BOUNDING-BOX TOP LEFT"));
    let read = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Fonts,
        query: "SparkLine".into(),
        target: None,
        offset: 0,
        limit: 2,
    };
    let result = read::capture(
        &Document::default(),
        &read,
        &crate::symbols::SymbolCatalog::builtins(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result["items"].as_array().unwrap().len(), 2);
    assert!(result["scope"]
        .as_str()
        .unwrap()
        .contains("system discovery is not available"));
}

#[test]
fn cancelled_native_layouts_return_no_geometry_in_either_font_mode() {
    let cancelled = AtomicBool::new(true);
    let bytes = include_bytes!("../../../assets/fonts/text/Roboto-Regular.ttf");
    assert_eq!(
        crate::text::layout_outline_cancellable(
            bytes,
            0,
            "M",
            crate::text::TextOptions::default(),
            &cancelled
        )
        .unwrap_err(),
        crate::text::TextError::Cancelled
    );
    let font = crate::text::BundledSingleLineFont::Sans.parse().unwrap();
    assert_eq!(
        crate::text::layout_single_line_cancellable(
            &font,
            "M",
            crate::text::SingleLineOptions::default(),
            &cancelled
        )
        .unwrap_err(),
        crate::text::TextError::Cancelled
    );
}

#[test]
fn admitted_system_font_requires_exact_identity_and_embeds_native_bytes() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets/fonts/text/Roboto-Regular.ttf");
    let catalog = crate::font_catalog::FontCatalog::from_files(&[path]).unwrap();
    let face = &catalog.entries()[0];
    let cancel = AtomicBool::new(false);
    let document = Document::default();
    let mut text = spec("M");
    text.font = TextFont::System {
        content_sha256: face.id.content_sha256(),
        face_index: face.face_index,
    };
    assert!(prepare(&document, &[create(text.clone())], &cancel, None).is_err());
    let result = prepare_with_fonts(
        &document,
        &[create(text.clone())],
        &cancel,
        None,
        Some(&catalog),
    )
    .unwrap();
    let Some(ContentSource::Text(source)) = &result.document.objects[0].content_source else {
        panic!("Expected editable text")
    };
    assert_eq!(
        source.font_data.as_slice(),
        include_bytes!("../../../assets/fonts/text/Roboto-Regular.ttf")
    );
    assert!((result.document.objects[0].size[1] - 10.).abs() < 1e-9);
    let rows =
        crate::commands::text::font_rows_with_system(&document, "Roboto", &cancel, Some(&catalog))
            .unwrap();
    let metadata = serde_json::to_string(&rows).unwrap();
    assert!(metadata.contains(&face.id.content_sha256()));
    assert!(!metadata.contains("font_data"));
    assert!(!metadata.contains(env!("CARGO_MANIFEST_DIR")));
    text.font = TextFont::System {
        content_sha256: "0".repeat(64),
        face_index: face.face_index,
    };
    assert!(prepare_with_fonts(&document, &[create(text)], &cancel, None, Some(&catalog)).is_err());
    assert!(document.objects.is_empty());
    cancel.store(true, Ordering::Release);
    assert!(catalog.load_cancellable(face.id, &cancel).is_err());
}
