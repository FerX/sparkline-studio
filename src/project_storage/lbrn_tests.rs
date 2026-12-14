use super::*;

#[test]
fn lbrn_migration_saves_only_native_artwork_and_required_image_assets() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.lbrn2");
    let target = dir.path().join("migrated.spark");
    let original = include_bytes!("../../fixtures/lbrn/interface.lbrn2");
    fs::write(&source, original).unwrap();
    let cancel = AtomicBool::new(false);
    let prepared = crate::lbrn_import::proposal::prepare(&source, &cancel).unwrap();
    assert!(!prepared.partial);
    let document = prepared.document;
    assert_eq!(document.objects.len(), 4);
    let (manifest, assets) = build_manifest(&document).unwrap();
    assert_eq!(manifest.document_schema, CURRENT_VERSION);
    assert_eq!(manifest.container_version, 5);
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].descriptor.kind, AssetKind::RgbaPng);
    assert!(!serde_json::to_string(&manifest)
        .unwrap()
        .contains("LightBurnProject"));
    assert!(document.objects.iter().all(|o| o.imported_source.is_none()));
    save(&document, &target, None, &cancel).unwrap();
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_file(source).unwrap();
    let loaded = load(&target, &cancel).unwrap();
    assert_eq!(loaded.document, document);
    assert!(matches!(
        loaded.document.objects[3].geometry,
        Geometry::Image {
            width: 2,
            height: 2,
            ..
        }
    ));
}

#[test]
fn lbrn_vector_migration_has_no_embedded_source_asset() {
    let cancel = AtomicBool::new(false);
    let source = crate::lbrn_import::read(
        Arc::new(include_bytes!("../../fixtures/lbrn/compact.lbrn2").to_vec()),
        &Default::default(),
        &cancel,
    )
    .unwrap();
    let document = crate::lbrn_import::proposal::from_project(source, "drawing.lbrn2", &cancel)
        .unwrap()
        .document;
    let (_, assets) = build_manifest(&document).unwrap();
    assert!(assets.is_empty());
}
