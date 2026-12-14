use super::*;
use crate::document::{Geometry, History};
fn operation(
    definition: &sparkline_box_design::BoxDefinition,
    family: Option<(&str, &str)>,
) -> ApplicationStep {
    ApplicationStep::GenerateBox {
        definition_json: serde_json::to_string(definition).unwrap(),
        family_id: family.map(|v| v.0.into()),
        family_version: family.map(|v| v.1.into()),
        group_panels: true,
        create_reference_sheet: false,
        refresh_copies: false,
    }
}
fn run(document: &Document, steps: &[ApplicationStep]) -> Result<ApplicationProposal, DirectError> {
    prepare_with_runtime(
        document,
        steps,
        &AtomicBool::new(false),
        None,
        None,
        &[],
        Some(&ApplicationRuntime {
            images: &[],
            materials: None,
            document_id: "box-adapter-fixture",
            revision: 1,
            generation: 1,
            nesting: None,
        }),
    )
}
fn definition() -> sparkline_box_design::BoxDefinition {
    let mut source = crate::commands::boxes::default_definition();
    source.width = 80.123456789;
    source.depth = 60.;
    source.height = 35.;
    source.compartments = false;
    source.columns = 1;
    source.rows = 1;
    source.divider_height = 25.;
    source
}
#[test]
fn reviewed_native_box_create_update_preserves_peer_identity_and_exact_history() {
    let mut source = Document::default();
    let peer = source.add("Preserved", Geometry::Rectangle, [10., 20.], [5., 5.]);
    let base = source.clone();
    let definition = definition();
    let create = operation(&definition, None);
    assert!(create.requires_review());
    assert!(!create.allows_artwork_removal());
    assert!(prepare(
        &source,
        std::slice::from_ref(&create),
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let created = run(&source, &[create]).unwrap();
    assert_eq!(source, base);
    created.document.validate().unwrap();
    let family = &created.document.box_families[0];
    assert_eq!(family.definition, definition);
    let id = family.id.clone();
    let ids = family
        .members
        .iter()
        .map(|m| m.object_id)
        .collect::<Vec<_>>();
    let token =
        crate::commands::boxes::family_version(&created.document, &id, &AtomicBool::new(false))
            .unwrap();
    let mut changed = definition.clone();
    changed.width = 75.25;
    let update = operation(&changed, Some((&id, &token)));
    assert!(update.requires_review());
    assert!(update.allows_artwork_removal());
    assert!(run(&created.document, &[update.clone(), update.clone()]).is_err());
    let revised = run(&created.document, &[update]).unwrap();
    assert_eq!(revised.document.box_families[0].id, id);
    assert_eq!(
        revised.document.box_families[0]
            .members
            .iter()
            .map(|m| m.object_id)
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(
        revised.document.objects.iter().find(|o| o.id == peer),
        base.objects.iter().find(|o| o.id == peer)
    );
    for proposal in [&created, &revised] {
        assert!(proposal
            .selection
            .as_ref()
            .unwrap()
            .iter()
            .all(|id| proposal
                .document
                .objects
                .iter()
                .any(|object| object.id == *id
                    && object.location.is_page(proposal.document.active_page))));
    }
    let mut history = History::default();
    history.record(base.clone(), &created.document);
    history.record(created.document.clone(), &revised.document);
    let mut live = revised.document.clone();
    history.undo(&mut live);
    assert_eq!(live, created.document);
    history.undo(&mut live);
    assert_eq!(live, base);
    history.redo(&mut live);
    assert_eq!(live, created.document);
    history.redo(&mut live);
    assert_eq!(live, revised.document);
}
#[test]
fn native_box_wire_is_lazy_strict_and_atomic_for_malformed_definitions() {
    let source = Document::default();
    let before = source.clone();
    let mut value = serde_json::to_value(operation(&definition(), None)).unwrap();
    assert_eq!(
        serde_json::from_value::<ApplicationStep>(value.clone()).unwrap(),
        operation(&definition(), None)
    );
    let mut incomplete = serde_json::to_value(definition()).unwrap();
    incomplete
        .as_object_mut()
        .unwrap()
        .remove("joint_clearance");
    let mut partial = value.clone();
    partial["definition_json"] = serde_json::json!(incomplete.to_string());
    assert!(run(&source, &[serde_json::from_value(partial).unwrap()]).is_err());
    let mut native = serde_json::to_value(definition()).unwrap();
    native["unknown_generator_feature"] = serde_json::json!(true);
    value["definition_json"] = serde_json::json!(serde_json::to_string(&native).unwrap());
    assert!(run(&source, &[serde_json::from_value(value.clone()).unwrap()]).is_err());
    value["definition_json"] = serde_json::json!("{broken");
    assert!(run(&source, &[serde_json::from_value(value).unwrap()]).is_err());
    assert_eq!(source, before);
    let initial = crate::assistant::chat_context::SchemaScope::default().schema();
    assert!(!initial.to_string().contains("generate_box"));
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    scope.enable("boxes").unwrap();
    let loaded = scope.schema();
    assert!(loaded.to_string().contains("generate_box"));
    assert!(!loaded.to_string().contains("update_effects"));
}
#[test]
fn new_definition_read_is_complete_shared_native_default_data() {
    let source = Document::default();
    let before = source.clone();
    let cancel = AtomicBool::new(false);
    let mut offset = 0;
    let mut encoded = String::new();
    loop {
        let page = super::box_read::capture(
            &source,
            &crate::assistant::chat::SceneRead {
                family: crate::assistant::chat::ReadFamily::Boxes,
                query: "new".into(),
                offset,
                limit: 1,
                target: None,
            },
            &cancel,
        )
        .unwrap();
        assert!(page.get("family_version").is_none());
        for item in page["items"].as_array().unwrap() {
            encoded.push_str(item["text"].as_str().unwrap());
        }
        match page["next_offset"].as_u64() {
            Some(next) => offset = next as usize,
            None => break,
        }
    }
    let definition: sparkline_box_design::BoxDefinition = serde_json::from_str(&encoded).unwrap();
    assert_eq!(definition, crate::commands::boxes::default_definition());
    sparkline_box_design::validate_definition(&definition).unwrap();
    assert_eq!(source, before);
}

#[test]
fn existing_page_box_composition_preserves_family_peers_groups_and_exact_history() {
    let mut source = Document::default();
    source.add(
        "Preserved rectangle",
        Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    source.add(
        "Preserved ellipse",
        Geometry::Ellipse,
        [100., 100.],
        [10., 15.],
    );
    let created = run(&source, &[operation(&definition(), None)]).unwrap();
    let family = created.document.box_families[0].clone();
    let ids = family
        .members
        .iter()
        .map(|m| EntityRef::Id(m.object_id))
        .collect();
    let staging: Vec<_> = created
        .document
        .pages
        .iter()
        .filter(|page| !source.pages.iter().any(|old| old.id == page.id))
        .map(|page| page.id)
        .collect();
    assert!(!staging.is_empty());
    let mut steps = vec![
        ApplicationStep::ActivatePage {
            page: EntityRef::Id(source.active_page),
        },
        ApplicationStep::NestArtwork {
            objects: ids,
            settings: NestingSettings {
                destination: NestingDestination::ActivePage,
                duration: SearchDuration::Custom,
                custom_seconds: 1.,
                ..NestingSettings::default()
            },
        },
    ];
    steps.extend(staging.iter().map(|id| ApplicationStep::Workspace {
        command: WorkspaceCommand::DeletePage {
            page_id: *id,
            delete_artwork: false,
        },
    }));
    let result = run(&created.document, &steps).unwrap();
    let after = &result.document;
    assert_eq!(after.pages, source.pages);
    assert_eq!(after.active_page, source.active_page);
    assert_eq!(after.box_families[0], family);
    assert_eq!(after.groups.len(), created.document.groups.len());
    assert!(after
        .groups
        .iter()
        .all(|group| group.location.is_page(source.active_page)));
    for member in &family.members {
        let before = created
            .document
            .objects
            .iter()
            .find(|o| o.id == member.object_id)
            .unwrap();
        let object = after
            .objects
            .iter()
            .find(|o| o.id == member.object_id)
            .unwrap();
        assert!(object.location.is_page(source.active_page));
        assert_eq!(object.geometry, before.geometry);
        assert_eq!(object.size, before.size);
        assert_eq!(object.content_source, before.content_source);
        assert_eq!(object.layer_id, before.layer_id);
        assert_eq!(object.processing_assigned, before.processing_assigned);
        let bounds = object.bounds();
        assert!(bounds.x0 >= 4.999 && bounds.y0 >= 4.999);
        assert!(bounds.x1 <= 295.001 && bounds.y1 <= 215.001);
    }
    for peer in &source.objects {
        assert_eq!(after.objects.iter().find(|o| o.id == peer.id), Some(peer));
    }
    crate::box_family_host::validate_editable(after, &family).unwrap();
    let version =
        crate::commands::boxes::family_version(after, &family.id, &AtomicBool::new(false)).unwrap();
    let regenerated = run(
        after,
        &[operation(&definition(), Some((&family.id, &version)))],
    )
    .unwrap();
    assert_eq!(regenerated.document.pages, source.pages);
    assert_eq!(regenerated.document.box_families[0].id, family.id);
    assert!(regenerated.document.box_families[0]
        .members
        .iter()
        .all(|member| regenerated
            .document
            .objects
            .iter()
            .any(|object| object.id == member.object_id
                && object.location.is_page(source.active_page))));
    let mut history = History::default();
    history.record(source.clone(), &created.document);
    history.record(created.document.clone(), after);
    let mut live = after.clone();
    history.undo(&mut live);
    assert_eq!(live, created.document);
    history.undo(&mut live);
    assert_eq!(live, source);
    history.redo(&mut live);
    assert_eq!(live, created.document);
    history.redo(&mut live);
    assert_eq!(live, *after);
    // delete_artwork:false means retain artwork as Unplaced, not reject a nonempty Page.
    // This workflow must prove all generated members reached the target before cleanup.
    assert_eq!(after.objects.len(), created.document.objects.len());
    // Failure after generation/movement leaves the prior committed generation intact.
    steps.push(ApplicationStep::ActivatePage {
        page: EntityRef::Id(u64::MAX),
    });
    let snapshot = created.document.clone();
    assert!(run(&created.document, &steps).is_err());
    assert_eq!(created.document, snapshot);
}

#[test]
fn first_capability_pages_supply_complete_native_creation_and_search_defaults() {
    use crate::assistant::chat::{ReadFamily, SceneRead};
    let source = Document::default();
    let before = source.clone();
    let request = SceneRead {
        family: ReadFamily::Capabilities,
        query: "boxes,nesting,workspace".into(),
        target: None,
        offset: 0,
        limit: 100,
    };
    let result = read::capture(
        &source,
        &request,
        &crate::symbols::SymbolCatalog::builtins(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let parts = result["families"].as_array().unwrap();
    let default = parts[0]["default_definition_json"].as_str().unwrap();
    assert_eq!(
        crate::commands::boxes::parse_definition_json(default).unwrap(),
        crate::commands::boxes::default_definition()
    );
    let nesting: NestingSettings =
        serde_json::from_value(parts[1]["default_settings"].clone()).unwrap();
    assert_eq!(nesting, NestingSettings::default());
    assert_eq!(nesting.duration, SearchDuration::Minute1);
    assert!(parts[2]["current_state"]["snapping"].is_object());
    let mut later = request.clone();
    later.offset = 1;
    let page = read::capture(
        &source,
        &later,
        &crate::symbols::SymbolCatalog::builtins(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(page["families"][0].get("default_definition_json").is_none());
    assert!(page["families"][1].get("default_settings").is_none());
    assert!(read::capture(
        &source,
        &request,
        &crate::symbols::SymbolCatalog::builtins(),
        &AtomicBool::new(true)
    )
    .is_err());
    assert_eq!(source, before);
}
