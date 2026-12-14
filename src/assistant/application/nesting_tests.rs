use super::*;
use crate::document::{Geometry, History};
fn spec(destination: NestingDestination) -> NestingSettings {
    NestingSettings {
        destination,
        spacing_mm: 2.,
        edge_margin_mm: 3.,
        duration: SearchDuration::Custom,
        custom_seconds: 1.,
        max_pages: 1,
        ..NestingSettings::default()
    }
}
fn operation(ids: &[u64], settings: NestingSettings) -> ApplicationStep {
    ApplicationStep::NestArtwork {
        objects: ids.iter().copied().map(EntityRef::Id).collect(),
        settings,
    }
}
fn run(
    source: &Document,
    step: ApplicationStep,
    cancel: &AtomicBool,
    hooks: Option<NestingHooks<'_>>,
) -> Result<ApplicationProposal, DirectError> {
    prepare_with_runtime(
        source,
        &[step],
        cancel,
        None,
        None,
        &[],
        Some(&ApplicationRuntime {
            images: &[],
            materials: None,
            document_id: "nesting-adapter-fixture",
            revision: 7,
            generation: 1,
            nesting: hooks,
        }),
    )
}
#[test]
fn nesting_typed_copy_and_move_require_review_and_preserve_peer_and_history() {
    for destination in [NestingDestination::NewPages, NestingDestination::ActivePage] {
        let mut source = Document::default();
        let a = source.add("A", Geometry::Rectangle, [10., 20.], [20., 10.]);
        let b = source.add("B", Geometry::Rectangle, [70., 60.], [15., 10.]);
        let peer = source.add(
            "Preserved obstacle",
            Geometry::Rectangle,
            [170., 170.],
            [5., 5.],
        );
        let before = source.clone();
        let step = operation(&[a, b], spec(destination));
        assert!(step.requires_review());
        assert!(!step.allows_artwork_removal());
        let events = std::sync::Mutex::new(Vec::new());
        let sink = |event| events.lock().unwrap().push(event);
        let prepared = run(
            &source,
            step,
            &AtomicBool::new(false),
            Some(NestingHooks {
                stop: None,
                progress: Some(&sink),
            }),
        )
        .unwrap();
        assert_eq!(source, before);
        prepared.document.validate().unwrap();
        assert!(prepared
            .notices
            .iter()
            .any(|notice| notice.code == "nesting.verified_result"));
        assert_eq!(
            prepared
                .document
                .objects
                .iter()
                .find(|object| object.id == peer),
            before.objects.iter().find(|object| object.id == peer)
        );
        assert!(prepared
            .selection
            .as_ref()
            .unwrap()
            .iter()
            .all(|id| prepared
                .document
                .objects
                .iter()
                .any(|object| object.id == *id
                    && object.location.is_page(prepared.document.active_page))));
        if destination == NestingDestination::NewPages {
            for original in &before.objects {
                assert_eq!(
                    prepared
                        .document
                        .objects
                        .iter()
                        .find(|object| object.id == original.id),
                    Some(original)
                );
            }
        } else {
            assert_eq!(prepared.document.objects.len(), 3);
        }
        let progress = events.lock().unwrap();
        assert!(matches!(progress.first(), Some(NestingProgress::Capture)));
        assert!(matches!(progress.last(), Some(NestingProgress::Publish)));
        let after = prepared.document;
        let mut live = after.clone();
        let mut history = History::default();
        history.record(before.clone(), &after);
        history.undo(&mut live);
        assert_eq!(live, before);
        history.redo(&mut live);
        assert_eq!(live, after);
    }
}
#[test]
fn nesting_runtime_stop_is_disclosed_and_cancel_discards_the_batch() {
    for also_cancel in [false, true] {
        let mut source = Document::default();
        let id = source.add("Material", Geometry::Rectangle, [10., 20.], [20., 10.]);
        let before = source.clone();
        let stop = AtomicBool::new(false);
        let cancel = AtomicBool::new(false);
        let sink = |event| {
            if matches!(
                event,
                NestingProgress::Native(sparkline_nesting::ProgressEvent::Proposal { .. })
            ) {
                stop.store(true, Ordering::Release);
                if also_cancel {
                    cancel.store(true, Ordering::Release);
                }
            }
        };
        let result = run(
            &source,
            operation(&[id], spec(NestingDestination::NewPages)),
            &cancel,
            Some(NestingHooks {
                stop: Some(&stop),
                progress: Some(&sink),
            }),
        );
        assert!(stop.load(Ordering::Acquire));
        assert_eq!(source, before);
        if also_cancel {
            assert!(result.is_err());
        } else {
            assert!(result
                .unwrap()
                .notices
                .iter()
                .any(|notice| notice.code == "nesting.stopped"));
        }
    }
}
#[test]
fn incomplete_nesting_is_explicit_and_reports_every_unplaced_instance() {
    let mut source = Document::default();
    let small = source.add("Fits", Geometry::Rectangle, [10., 20.], [20., 10.]);
    let large = source.add("Cannot fit", Geometry::Rectangle, [0., 0.], [500., 500.]);
    let before = source.clone();
    let mut settings = spec(NestingDestination::NewPages);
    settings.keep_internal_objects = false;
    assert!(run(
        &source,
        operation(&[small, large], settings.clone()),
        &AtomicBool::new(false),
        None
    )
    .is_err());
    assert_eq!(source, before);
    settings.allow_incomplete = true;
    let prepared = run(
        &source,
        operation(&[small, large], settings),
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let notice = prepared
        .notices
        .iter()
        .find(|notice| notice.code == "nesting.unplaced")
        .unwrap();
    let unplaced: Vec<sparkline_nesting::Unplaced> = serde_json::from_str(
        notice
            .message
            .strip_prefix("Unplaced instances remain unprocessed: ")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(unplaced.len(), 1);
    assert_eq!(unplaced[0].piece_id, format!("object:{large}"));
    assert_eq!(source, before);
    assert_eq!(prepared.document.objects.len(), 3);
    for original in &before.objects {
        assert_eq!(
            prepared
                .document
                .objects
                .iter()
                .find(|object| object.id == original.id),
            Some(original)
        );
    }
}
#[test]
fn nesting_wire_rejects_duplicate_references_unknown_settings_and_loads_lazily() {
    let mut source = Document::default();
    let id = source.add("Material", Geometry::Rectangle, [10., 20.], [20., 10.]);
    let before = source.clone();
    assert!(run(
        &source,
        operation(&[id, id], spec(NestingDestination::NewPages)),
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let step = operation(&[id], spec(NestingDestination::NewPages));
    let mut value = serde_json::to_value(&step).unwrap();
    assert_eq!(
        serde_json::from_value::<ApplicationStep>(value.clone()).unwrap(),
        step
    );
    value["settings"]["invented_feature"] = serde_json::json!(true);
    assert!(serde_json::from_value::<ApplicationStep>(value).is_err());
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("nest_artwork"));
    scope.enable("nesting").unwrap();
    assert!(scope.schema().to_string().contains("nest_artwork"));
    assert!(!scope.schema().to_string().contains("generate_box"));
    let schema = schema::nesting_settings_schema();
    let values = serde_json::to_value(spec(NestingDestination::NewPages)).unwrap();
    for key in values.as_object().unwrap().keys() {
        assert!(schema["properties"].get(key).is_some(), "{key}");
    }
    for rotation in RotationChoice::ALL {
        assert!(schema["properties"]["rotation"]["enum"]
            .as_array()
            .unwrap()
            .contains(&serde_json::to_value(rotation).unwrap()));
    }
    for duration in SearchDuration::ALL {
        assert!(schema["properties"]["duration"]["enum"]
            .as_array()
            .unwrap()
            .contains(&serde_json::to_value(duration).unwrap()));
    }
    assert_eq!(source, before);
}
