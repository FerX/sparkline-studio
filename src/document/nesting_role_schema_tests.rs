use super::*;

#[test]
fn schema22_defaults_to_material_without_inference_or_implicit_upgrade() {
    let mut old = Document {
        version: 22,
        ..Document::default()
    };
    let id = old.add(
        "Reference-looking label",
        Geometry::Rectangle,
        [0., 0.],
        [20., 10.],
    );
    let encoded = serde_json::to_string(&old).unwrap();
    assert!(!encoded.contains("nesting_role"));
    let restored: Document = serde_json::from_str(&encoded).unwrap();
    assert_eq!(restored.version, 22);
    assert!(restored.requires_save_as());
    assert_eq!(restored.objects[0].id, id);
    assert_eq!(
        restored.objects[0].nesting_role,
        ArtworkNestingRole::Material
    );
    restored.validate().unwrap();
}

#[test]
fn follower_roundtrip_is_independent_of_processing_and_requires_schema23() {
    let mut doc = Document::default();
    doc.add(
        "Engravable follower",
        Geometry::Rectangle,
        [0., 0.],
        [20., 10.],
    );
    doc.objects[0].nesting_role = ArtworkNestingRole::Follower;
    doc.validate().unwrap();
    assert_eq!(
        doc.objects[0].processing_policy,
        ArtworkProcessingPolicy::Any
    );
    assert!(doc.objects[0].processing_assigned);
    let encoded = serde_json::to_string(&doc).unwrap();
    assert!(encoded.contains("\"nesting_role\":\"follower\""));
    let restored: Document = serde_json::from_str(&encoded).unwrap();
    assert_eq!(restored, doc);
    let mut legacy = doc.clone();
    legacy.version = 22;
    assert!(legacy.validate().unwrap_err().contains("Save As"));
    assert_eq!(legacy.objects, doc.objects);
}
