use super::*;
use crate::document::ContentSource;
use crate::generators::{CodeSizing, StoredCode};

fn alias(key: &str) -> EntityRef {
    EntityRef::Created {
        created: key.into(),
    }
}
fn create(spec: StoredCode, page: EntityRef, layer: EntityRef) -> ApplicationStep {
    ApplicationStep::CreateCode {
        name: "Label 001".into(),
        page,
        layer,
        origin_mm: [15., 20.],
        spec,
        bind_as: "code".into(),
    }
}

#[test]
fn dependent_job_page_fill_layer_code_and_update_is_one_private_draft() {
    let source = Document::default();
    let original = source.clone();
    let mut final_spec = StoredCode::code128("001234");
    final_spec.sizing = CodeSizing::ModuleWidthMm(0.25);
    final_spec.caption.enabled = true;
    final_spec.caption.use_payload = true;
    let expected = crate::generators::generate(&final_spec, &AtomicBool::new(false)).unwrap();
    let result = prepare(
        &source,
        &[
            ApplicationStep::CreateJob {
                name: "Labels".into(),
                bind_as: "job".into(),
                first_page_name: "Front".into(),
                first_page_size_mm: [300., 200.],
                first_page_bind_as: "page".into(),
            },
            ApplicationStep::CreateLayer {
                job: alias("job"),
                name: "Engrave".into(),
                color: [21, 70, 90],
                mode: LayerMode::Fill,
                speed_mm_min: 1000.,
                power_percent: 20.,
                enabled: true,
                bind_as: "fill".into(),
            },
            create(StoredCode::qr("Caffè 001234"), alias("page"), alias("fill")),
            ApplicationStep::UpdateCode {
                object: alias("code"),
                spec: final_spec.clone(),
            },
            ApplicationStep::ActivatePage {
                page: alias("page"),
            },
            ApplicationStep::SelectArtwork {
                objects: vec![alias("code")],
            },
        ],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert_eq!(source, original);
    assert_eq!(result.document.objects.len(), 1);
    let object = &result.document.objects[0];
    assert_eq!(object.name, "Label 001");
    assert_eq!(object.origin, [15., 20.]);
    assert_eq!(object.size, expected.footprint_mm);
    assert_eq!(
        object.content_source,
        Some(ContentSource::Code(Box::new(final_spec)))
    );
    assert_eq!(object.color, [21, 70, 90]);
    assert_eq!(object.fill, Some([21, 70, 90]));
    assert_eq!(result.selection, Some(vec![object.id]));
    result.document.validate().unwrap();
}

#[test]
fn code_update_preserves_affine_pose_owner_identity_and_other_artwork() {
    let mut source = Document::default();
    let original_id = source.add(
        "Keep",
        crate::document::Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    let fill = source
        .add_layer("Fill", [1, 2, 3], LayerMode::Fill, 1000., 20.)
        .unwrap();
    let mut source = prepare(
        &source,
        &[create(
            StoredCode::qr("old"),
            EntityRef::Id(source.active_page),
            EntityRef::Id(fill),
        )],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let code = source.objects.last_mut().unwrap();
    let id = code.id;
    code.placement = crate::placement::AffinePlacement::new([0., 2., -1.5, 0., 80., 12.]).unwrap();
    let before = code.clone();
    let changed = prepare(
        &source,
        &[ApplicationStep::UpdateCode {
            object: EntityRef::Id(id),
            spec: StoredCode::qr("new Caffè 0001"),
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let after = changed.objects.iter().find(|o| o.id == id).unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(after.location, before.location);
    assert_eq!(after.name, before.name);
    assert_eq!(after.placement, before.placement);
    assert_eq!(after.origin, before.origin);
    assert_eq!(after.layer_id, before.layer_id);
    assert_eq!(
        source.objects.iter().find(|o| o.id == original_id),
        changed.objects.iter().find(|o| o.id == original_id)
    );
    assert_ne!(after.geometry, before.geometry);
}

#[test]
fn invalid_code_or_wrong_fill_owner_rolls_back_all_preceding_steps() {
    let mut source = Document::default();
    let fill = source
        .add_layer("Fill", [1, 2, 3], LayerMode::Fill, 1000., 20.)
        .unwrap();
    let snapshot = source.clone();
    let mut invalid = StoredCode::qr("valid");
    invalid.qr.quiet_modules = 0;
    let steps = [
        create(
            StoredCode::qr("first"),
            EntityRef::Id(source.active_page),
            EntityRef::Id(fill),
        ),
        ApplicationStep::UpdateCode {
            object: alias("code"),
            spec: invalid,
        },
    ];
    assert!(prepare(&source, &steps, &AtomicBool::new(false), None).is_err());
    assert_eq!(source, snapshot);
    assert!(prepare(
        &source,
        &[create(
            StoredCode::qr("value"),
            EntityRef::Id(source.active_page),
            EntityRef::Id(0)
        )],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let other = source.add_job("Other").unwrap();
    let foreign = source
        .add_layer_for_job(other, "Foreign", [1, 2, 3], LayerMode::Fill, 1000., 20.)
        .unwrap();
    assert!(prepare(
        &source,
        &[create(
            StoredCode::qr("value"),
            EntityRef::Id(snapshot.active_page),
            EntityRef::Id(foreign)
        )],
        &AtomicBool::new(false),
        None
    )
    .is_err());
}

#[test]
fn code_cannot_replace_drawing_and_cancel_discards_creation() {
    let mut source = Document::default();
    let id = source.add(
        "Rectangle",
        crate::document::Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    let snapshot = source.clone();
    assert!(prepare(
        &source,
        &[ApplicationStep::UpdateCode {
            object: EntityRef::Id(id),
            spec: StoredCode::qr("value")
        }],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let fill = source
        .add_layer("Fill", [1, 2, 3], LayerMode::Fill, 1000., 20.)
        .unwrap();
    assert!(prepare(
        &source,
        &[create(
            StoredCode::qr("value"),
            EntityRef::Id(source.active_page),
            EntityRef::Id(fill)
        )],
        &AtomicBool::new(true),
        None
    )
    .is_err());
    assert_eq!(source.objects, snapshot.objects);
}

#[test]
fn content_discovery_and_scoped_schema_share_exact_operation_ownership() {
    let all = crate::assistant::chat_schema::reply_schema();
    for variant in all["properties"]["operations"]["items"]["anyOf"]
        .as_array()
        .unwrap()
    {
        let kind = variant["properties"]["kind"]["enum"][0].as_str().unwrap();
        assert!(
            capabilities::operation_family(kind).is_some(),
            "Unclassified operation {kind}"
        );
    }
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("quiet_modules"));
    scope.enable("content").unwrap();
    let schema = scope.schema();
    assert!(schema["$defs"]["code_spec"].is_object());
    let variants = schema["properties"]["operations"]["items"]["anyOf"]
        .as_array()
        .unwrap();
    assert_eq!(
        variants
            .iter()
            .filter(|v| v["properties"]["spec"]["$ref"] == "#/$defs/code_spec")
            .count(),
        2
    );
    assert!(schema.to_string().contains("create_code"));
    assert!(!schema.to_string().contains("create_text"));
    assert!(capabilities::operation_family("unknown_mutation").is_none());
}
