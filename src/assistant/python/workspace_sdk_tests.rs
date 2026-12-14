//! Exercise real interpreter/host aliases, ownership, rollback and exact history.
use super::*;
fn run(source: &str, document: &Document) -> Result<application::ApplicationProposal, String> {
    let worker = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").expect("Built worker required"),
    );
    prepare(
        &worker,
        source,
        document,
        1,
        &[],
        &AtomicBool::new(false),
        None,
    )
}
#[test]
#[ignore = "Requires pinned real Python worker"]
fn workspace_helpers_preserve_aliases_ownership_and_one_exact_undo() {
    let original = Document::default();
    let proposal = run(
        r#"
workspace = app.create_job("Procedural job", "Front", 120, 80)
back = app.create_page(workspace["job"], "Back", 100, 60, x=150)
layer = app.create_layer(workspace["job"], "Outline", [0, 120, 220], 600, 20)
app.activate_page(back)
a = app.ellipse("Oval", 10, 20, 30, 15, layer=layer)
b = app.rectangle("Plate", 50, 20, 20, 10, page=back, layer=layer)
app.translate([a, b], 4, 0)
assert len(app.read_scene()["objects"]) == 2
assert app.read_scene()["objects"][0]["bounds_mm"][0] == 14
"#,
        &original,
    )
    .unwrap();
    assert!(original.objects.is_empty());
    let mut result = proposal.document;
    assert_eq!(result.jobs.len(), 2);
    assert_eq!(result.pages.len(), 3);
    assert_eq!(result.objects.len(), 2);
    assert_eq!(
        result.objects[0].geometry,
        crate::document::Geometry::Ellipse
    );
    assert!(result
        .objects
        .iter()
        .all(|o| o.location.is_page(result.active_page)));
    assert!(
        !result
            .layers
            .iter()
            .find(|l| l.name == "Outline")
            .unwrap()
            .enabled
    );
    let applied = result.clone();
    let mut history = crate::document::History::default();
    history.record(original.clone(), &result);
    assert_eq!(history.undo.len(), 1);
    history.undo(&mut result);
    assert_eq!(result, original);
    history.redo(&mut result);
    assert_eq!(result, applied);
}
#[test]
#[ignore = "Requires pinned real Python worker"]
fn workspace_helpers_reject_cross_job_layer_and_late_failure_atomically() {
    let original = Document::default();
    for tail in [
        "app.rectangle('Wrong owner',1,2,3,4,page=0,layer=layer)",
        "app.activate_page(workspace['page'])\nraise ValueError('late failure')",
    ] {
        let script = format!("workspace = app.create_job('New', 'Front',120,80)\nlayer = app.create_layer(workspace['job'],'Outline',[1,2,3],600,20)\n{tail}");
        assert!(run(&script, &original).is_err());
        assert_eq!(original, Document::default());
    }
}
