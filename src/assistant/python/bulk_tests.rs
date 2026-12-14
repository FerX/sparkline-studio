//! Real-worker bulk geometry/rollback plus ordinary-client admission parity.
use super::*;
fn run(source: &str, original: &Document) -> Result<application::ApplicationProposal, String> {
    let worker = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").expect("Built worker required"),
    );
    prepare(
        &worker,
        source,
        original,
        1,
        &[],
        &AtomicBool::new(false),
        None,
    )
}
#[test]
fn script_budget_never_expands_ordinary_chat_admission() {
    let doc = Document::default();
    let steps = vec![
        application::ApplicationStep::ActivatePage {
            page: application::EntityRef::Id(0)
        };
        33
    ];
    assert!(application::prepare(&doc, &steps, &AtomicBool::new(false), None).is_err());
    assert!(application::prepare_script(&doc, &steps, &AtomicBool::new(false), None).is_ok());
    let too_many = vec![steps[0].clone(); application::MAX_SCRIPT_STEPS + 1];
    assert!(application::prepare_script(&doc, &too_many, &AtomicBool::new(false), None).is_err());
    assert!(application::prepare_script(&doc, &steps, &AtomicBool::new(true), None).is_err());
}
#[test]
#[ignore = "Requires pinned real Python worker"]
fn bulk_grid_workloads_have_exact_f64_bounds_and_one_history_entry() {
    let original = Document::default();
    for count in [128, 512, 1000] {
        let start = Instant::now();
        let script = format!(
            r#"
items = [{{"name": f"Tile {{i}}", "x": (i % 40)*3.25, "y": (i // 40)*2.5, "width": 2, "height": 1}} for i in range({count})]
refs = app.rectangles(items)
app.translate(refs, 0.25, 0.5)
"#
        );
        let mut result = run(&script, &original).unwrap().document;
        println!(
            "BULK_GRID count={count} elapsed_ms={}",
            start.elapsed().as_millis()
        );
        assert_eq!(result.objects.len(), count);
        for (i, object) in result.objects.iter().enumerate() {
            let bounds = object.bounds();
            assert_eq!(
                [bounds.x0, bounds.y0, bounds.width(), bounds.height()],
                [
                    (i % 40) as f64 * 3.25 + 0.25,
                    (i / 40) as f64 * 2.5 + 0.5,
                    2.,
                    1.
                ]
            );
        }
        let after = result.clone();
        let mut history = crate::document::History::default();
        history.record(original.clone(), &result);
        assert_eq!(history.undo.len(), 1);
        history.undo(&mut result);
        assert_eq!(result, original);
        history.redo(&mut result);
        assert_eq!(result, after);
    }
}
#[test]
#[ignore = "Requires pinned real Python worker"]
fn bulk_calls_keep_mixed_aliases_and_reject_late_failures_atomically() {
    let original = Document::default();
    let prefix = r#"
items = [{"name": f"Tile {i}", "x": i*2.5, "y": 10, "width": 2, "height": 1} for i in range(40)]
rectangles = app.rectangles(items)
ellipses = app.ellipses(items)
app.translate(rectangles+ellipses, 0.25, 0.5)
"#;
    let proposal = run(prefix, &original).unwrap();
    assert_eq!(proposal.document.objects.len(), 80);
    assert_eq!(
        proposal.document.objects[40].geometry,
        crate::document::Geometry::Ellipse
    );
    assert_eq!(proposal.document.objects[79].bounds().x0, 97.75);
    for tail in [
        "raise ValueError('late failure')",
        "app.rectangles([{'name':'Bad','x':0,'y':0,'width':-1,'height':1}])",
        "app.ellipses([{'name':'Missing','x':0,'y':0,'width':1,'wrong':1}])",
        "app.rectangles([{'name':'Extra','x':0,'y':0,'width':1,'height':1,'ignored':True}])",
        "app.apply([{'kind':'activate_page','page':0} for i in range(1025)])",
    ] {
        assert!(
            run(&format!("{prefix}\n{tail}"), &original).is_err(),
            "{tail}"
        );
        assert_eq!(original, Document::default());
    }
}
