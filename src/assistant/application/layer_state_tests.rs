//! Native layer masks remain independent and compose without replacing programs.
use super::*;
use crate::document::History;

pub(crate) fn fixture() -> Document {
    super::completion_tests::fixture().document
}

pub(crate) fn outcome(before: &Document, after: &Document) -> bool {
    let Some(target) = before.layers.iter().find(|l| l.name == "Program target") else {
        return false;
    };
    let mut expected = before.clone();
    let layer = expected
        .layers
        .iter_mut()
        .find(|l| l.id == target.id)
        .unwrap();
    layer.enabled = false;
    layer.view_enabled = false;
    expected
        .jobs
        .iter_mut()
        .find(|j| j.id == expected.active_job)
        .unwrap()
        .active_layer = target.id;
    *after == expected
}

fn operations(id: u64) -> Vec<ApplicationStep> {
    vec![
        ApplicationStep::ActivateLayer {
            layer: EntityRef::Id(id),
        },
        ApplicationStep::UpdateLayer {
            layer: EntityRef::Id(id),
            enabled: Some(false),
            visible: Some(false),
        },
    ]
}

#[test]
fn native_layer_state_compound_preserves_entire_document_and_exact_history() {
    let source = fixture();
    let target = source
        .layers
        .iter()
        .find(|l| l.name == "Program target")
        .unwrap()
        .id;
    let proposed = prepare(&source, &operations(target), &AtomicBool::new(false), None).unwrap();
    assert!(outcome(&source, &proposed.document));
    assert!(source.objects.iter().all(|o| o.visible));
    let mut history = History::default();
    history.record(source.clone(), &proposed.document);
    let mut live = proposed.document.clone();
    history.undo(&mut live);
    assert_eq!(live, source);
    history.redo(&mut live);
    assert_eq!(live, proposed.document);
    let noop = prepare(&live, &operations(target), &AtomicBool::new(false), None).unwrap();
    assert_eq!(noop.document, live);
}

#[test]
fn output_and_display_change_only_the_requested_mask() {
    let source = fixture();
    let id = source.layers[1].id;
    for (enabled, visible) in [(Some(false), None), (None, Some(false)), (None, None)] {
        let result = prepare(
            &source,
            &[ApplicationStep::UpdateLayer {
                layer: EntityRef::Id(id),
                enabled,
                visible,
            }],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        let mut expected = source.clone();
        let layer = expected.layers.iter_mut().find(|l| l.id == id).unwrap();
        if let Some(value) = enabled {
            layer.enabled = value;
        }
        if let Some(value) = visible {
            layer.view_enabled = value;
        }
        assert_eq!(result.document, expected);
    }
}

#[test]
fn missing_wrong_job_tool_legacy_and_cancelled_state_refuse_atomically() {
    let mut source = fixture();
    let id = source.layers[1].id;
    let other = source.add_job("Other owner").unwrap();
    let foreign = source
        .jobs
        .iter()
        .find(|j| j.id == other)
        .unwrap()
        .active_layer;
    let tool = source
        .resolve_palette_layer(crate::palette::PaletteKey::Tool1)
        .unwrap();
    let before = source.clone();
    for steps in [
        operations(u64::MAX),
        operations(id),
        vec![ApplicationStep::UpdateLayer {
            layer: EntityRef::Id(tool),
            enabled: Some(true),
            visible: Some(false),
        }],
    ] {
        assert!(prepare(&source, &steps, &AtomicBool::new(false), None).is_err());
        assert_eq!(source, before);
    }
    // The foreign Job's layer is current; a failed late reference must roll back its earlier mask.
    let mut steps = operations(foreign);
    steps.push(ApplicationStep::ActivateLayer {
        layer: EntityRef::Id(u64::MAX),
    });
    assert!(prepare(&source, &steps, &AtomicBool::new(false), None).is_err());
    assert!(prepare(&source, &operations(foreign), &AtomicBool::new(true), None).is_err());
    let mut legacy = Document::default();
    legacy.version = 13;
    assert!(prepare(
        &legacy,
        &[ApplicationStep::UpdateLayer {
            layer: EntityRef::Id(legacy.layers[0].id),
            enabled: Some(false),
            visible: Some(false)
        }],
        &AtomicBool::new(false),
        None
    )
    .is_err());
    // Tool display and activation are supported, independently from forbidden output.
    let display = prepare(
        &source,
        &[
            ApplicationStep::ActivateLayer {
                layer: EntityRef::Id(tool),
            },
            ApplicationStep::UpdateLayer {
                layer: EntityRef::Id(tool),
                enabled: None,
                visible: Some(false),
            },
        ],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert!(!display.document.layer(tool).unwrap().view_enabled);
    assert!(!display.document.layer(tool).unwrap().enabled);
}

#[test]
fn newly_created_layer_alias_can_be_activated_and_hidden_in_same_array() {
    let source = Document::default();
    let alias = EntityRef::Created {
        created: "new_layer".into(),
    };
    let result = prepare(
        &source,
        &[
            ApplicationStep::CreateLayer {
                job: EntityRef::Id(source.active_job),
                name: "New layer".into(),
                color: [1, 2, 3],
                mode: LayerMode::Line,
                speed_mm_min: 500.,
                power_percent: 10.,
                enabled: true,
                bind_as: "new_layer".into(),
            },
            ApplicationStep::ActivateLayer {
                layer: alias.clone(),
            },
            ApplicationStep::UpdateLayer {
                layer: alias,
                enabled: None,
                visible: Some(false),
            },
        ],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    let added = result.document.layers.last().unwrap();
    assert_eq!(result.document.jobs[0].active_layer, added.id);
    assert!(added.enabled);
    assert!(!added.view_enabled);
    assert_eq!(result.document.objects, source.objects);
}

#[test]
#[ignore = "Requires pinned real Python worker"]
fn real_python_uses_local_version_listing_and_layer_state_without_live_partial_edits() {
    let worker = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").expect("Explicit built worker required"),
    );
    let source = fixture();
    let script = r#"
rows = app.read('processing')['items']
target = [row for row in rows if row['name'] == 'Program target'][0]
assert len(target['layer_sha256']) == 64
app.apply([
 {'kind':'activate_layer','layer':target['layer_id']},
 {'kind':'update_layer','layer':target['layer_id'],'enabled':False,'visible':False}
])
"#;
    let result = crate::assistant::python::prepare(
        &worker,
        script,
        &source,
        1,
        &[],
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    assert!(outcome(&source, &result.document));
    assert!(crate::assistant::python::prepare(
        &worker,
        &format!("{script}\nassert False, 'late failure'"),
        &source,
        1,
        &[],
        &AtomicBool::new(false),
        None
    )
    .is_err());
}
