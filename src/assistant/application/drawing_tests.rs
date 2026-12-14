use super::*;
use crate::drawing::{DrawingKind, DrawingSource};

fn source() -> DrawingSource {
    DrawingSource {
        kind: DrawingKind::BezierPath,
        points: vec![[10., 10.], [30., 20.]],
        handles: vec![[[10., 10.], [15., 5.]], [[25., 30.], [30., 20.]]],
        closed: false,
    }
}
fn create() -> ApplicationStep {
    ApplicationStep::CreateDrawing {
        name: "Editable curve".into(),
        page: EntityRef::Id(0),
        layer: EntityRef::Id(0),
        source: source(),
        bind_as: "curve".into(),
    }
}
fn alias() -> EntityRef {
    EntityRef::Created {
        created: "curve".into(),
    }
}

#[test]
fn drawing_alias_update_and_transform_preserve_editable_source_in_one_batch() {
    let original = Document::default();
    let mut updated = source();
    updated.handles[0][1] = [18., 4.];
    let prepared = prepare(
        &original,
        &[
            create(),
            ApplicationStep::TranslateArtwork {
                objects: vec![alias()],
                delta_mm: [4., 0.],
            },
            ApplicationStep::UpdateDrawing {
                object: alias(),
                source: updated.clone(),
            },
            ApplicationStep::SelectArtwork {
                objects: vec![alias()],
            },
        ],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert!(original.objects.is_empty());
    let object = &prepared.document.objects[0];
    assert_eq!(
        object.content_source,
        Some(crate::document::ContentSource::Drawing(Box::new(updated)))
    );
    assert_eq!(object.placement.matrix, [1., 0., 0., 1., 4., 0.]);
    assert_eq!(prepared.selection, Some(vec![object.id]));
    assert_eq!(object.name, "Editable curve");
}

#[test]
fn invalid_late_drawing_update_discards_whole_batch_and_cannot_replace_other_content() {
    let original = Document::default();
    let mut invalid = source();
    invalid.handles.pop();
    assert!(prepare(
        &original,
        &[
            create(),
            ApplicationStep::UpdateDrawing {
                object: alias(),
                source: invalid
            }
        ],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert!(original.objects.is_empty());
    let mut document = original;
    let id = document.add(
        "Keep rectangle",
        crate::document::Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    let before = document.clone();
    assert!(prepare(
        &document,
        &[ApplicationStep::UpdateDrawing {
            object: EntityRef::Id(id),
            source: source()
        }],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(document, before);
}

#[test]
fn drawing_schema_and_instructions_load_only_on_requested_family() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    // Discovery prose may name a route; executable variants and definitions stay lazy.
    let admits_drawing = |schema: &serde_json::Value| {
        schema
            .pointer("/properties/operations/items/anyOf")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|variants| {
                variants.iter().any(|variant| {
                    variant
                        .pointer("/properties/kind/enum/0")
                        .and_then(serde_json::Value::as_str)
                        == Some("create_drawing")
                })
            })
    };
    assert!(!admits_drawing(&scope.schema()));
    assert!(scope.schema().pointer("/$defs/drawing_source").is_none());
    assert!(!scope.instructions().contains("create_code/update_code"));
    scope.enable("drawing").unwrap();
    let schema = scope.schema();
    assert!(schema["$defs"]["drawing_source"].is_object());
    assert!(admits_drawing(&schema));
    assert!(!schema.to_string().contains("quiet_modules"));
    assert!(scope
        .instructions()
        .contains("BEFORE existing affine placement"));
    assert!(!scope.instructions().contains("create_code/update_code"));
    scope.enable("content").unwrap();
    assert!(scope.instructions().contains("create_code/update_code"));
    let unsupported = serde_json::json!({"kind":"create_drawing","name":"Curve","page":0,"layer":0,"bind_as":"curve","source":{"kind":{"BSpline":{"periodic":false,"ignored_tension":5}},"points":[[0,0],[10,10]],"handles":[],"closed":false}});
    assert!(serde_json::from_value::<ApplicationStep>(unsupported).is_err());
}

#[test]
fn generated_svg_is_lazy_canonical_and_redacted_from_successful_context() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("import_svg"));
    scope.enable("svg").unwrap();
    assert!(scope.schema().to_string().contains("import_svg"));
    let step:ApplicationStep=serde_json::from_value(serde_json::json!({"kind":"import_svg","name":"Vector","source":"<svg width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\"><path d=\"M1 1L9 1L5 9Z\"/></svg>","page":0,"layer":0,"origin_mm":[20,30],"tolerance_mm":0.0001})).unwrap();
    let before = Document::default();
    let result = prepare(
        &before,
        std::slice::from_ref(&step),
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert_eq!(result.document.objects.len(), 1);
    assert!(before.objects.is_empty());
    let context = super::context_steps(&[step]).unwrap();
    assert!(context[0].get("source").is_none());
    assert!(context[0]["source_sha256"].is_string());
}

#[test]
fn generated_svg_requested_bounds_are_native_and_legacy_remains_unchanged() {
    let before = Document::default();
    let mut raw = serde_json::json!({"kind":"import_svg","name":"Fitted","source":"<svg width=\"10mm\" height=\"10mm\" viewBox=\"0 0 10 10\"><rect x=\"1\" y=\"2\" width=\"3\" height=\"4\"/></svg>","page":0,"layer":0,"origin_mm":[20,30],"tolerance_mm":0.0001});
    let legacy: ApplicationStep = serde_json::from_value(raw.clone()).unwrap();
    raw["fit_bounds_mm"] = serde_json::json!({"width_mm":80,"height_mm":null});
    let fitted: ApplicationStep = serde_json::from_value(raw).unwrap();
    let cancel = AtomicBool::new(false);
    let a = prepare(&before, &[legacy], &cancel, None).unwrap();
    let b = prepare(&before, std::slice::from_ref(&fitted), &cancel, None).unwrap();
    assert_eq!(a.document.objects[0].bounds().x0, 21.);
    let bounds = b.document.objects[0].bounds();
    assert!((bounds.width() - 80.).abs() < 1e-9);
    assert!((bounds.height() - 80. * 4. / 3.).abs() < 1e-9);
    assert!((bounds.x0 - 20.).abs() < 1e-9 && (bounds.y0 - 30.).abs() < 1e-9);
    let projected = super::context_steps(&[fitted]).unwrap();
    assert_eq!(projected[0]["fit_bounds_mm"]["width_mm"], 80.);
    assert!(projected[0].get("source").is_none());
}
