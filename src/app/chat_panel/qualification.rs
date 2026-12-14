//! Explicit real-provider qualification on synthetic private data, never operator trials.
use super::*;
use crate::{
    assistant::{chat::ChatConnection, chat_context::TurnUsage},
    document::{Document, Geometry, LayerMode, StageRecipe},
    material_contract::ProcessingFamily,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[test]
#[ignore = "Explicit real Codex Terra Medium material/program/preparation/export journey"]
fn real_codex_materials_program_prepare_export_preserves_artwork_family_and_exact_history() {
    qualify_material_program_export(false);
}

#[test]
#[ignore = "Explicit real Codex journey with native operator Retry after step exhaustion"]
fn real_codex_materials_program_export_explicit_retry_preserves_exact_history() {
    qualify_material_program_export(true);
}

fn qualify_material_program_export(allow_explicit_retry: bool) {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let root = std::env::var_os("SPARKLINE_AI_REAL_MATERIAL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "sparkline-ai-material-real-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ))
        });
    std::fs::create_dir_all(&root).unwrap();
    let target = root.join("output.gcode");
    assert!(!target.exists(), "Use a fresh synthetic export directory");
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.preferences = crate::preferences::Preferences::default();
    app.preferences_path = root.join("settings.json");
    app.machine_ui = crate::app::machine_ui::MachineUi::load(root.join("machines.json"));
    app.doc = Document::default();
    let output = app
        .doc
        .add("Output", Geometry::Rectangle, [10., 10.], [20., 10.]);
    app.doc.add(
        "Preserved peer",
        Geometry::Rectangle,
        [80., 80.],
        [30., 20.],
    );
    app.select_single(Some(output));
    let layer = app.doc.layers[0].id;
    let mut image = StageRecipe::line(1600., 17.);
    image.set_mode(LayerMode::Image).unwrap();
    let image_id = app
        .doc
        .add_processing_stage(layer, 1, "Preserved Image", image)
        .unwrap();
    app.saved = app.doc.clone();
    let baseline = app.doc.clone();
    let image_stage = baseline.layers[0].program.stage(image_id).unwrap().clone();
    app.materials_store.catalog = crate::assistant::application::material_tests::catalog();
    let mut connection = ChatConnection::codex();
    connection.timeout_seconds = 300;
    app.preferences.assistant.chat.connections = vec![connection.clone()];
    app.preferences.assistant.chat.default_connection_id = connection.id.clone();
    app.preferences.assistant.chat.persist_history = false;
    app.chat.connection_id = connection.id;
    app.chat.conversations[0].disclosure = true;
    let prompts=[
        format!("Find the actual stored Plywood cut recipe in the native materials catalog, read its complete recipe and the current program of layer {layer}, then LINK only its Vector family to layer {layer}. Preserve the Image family, all artwork, Jobs, Pages, other layers and every unrequested setting exactly. Use actual catalog/layer identities and current hashes. Do not change geometry, save files, run code or operate machines. Complete this one link and report only actual host results."),
        format!("Read the current native program of layer {layer}. Change ONLY its linked Vector stage speed to420 mm/min, retaining every other native setting and the Image stage exactly. Then inspect the native material status, and UNLINK only the Vector family while retaining the effective updated program. Do not refresh the recipe or undo the420speed. Preserve every artwork/Job/Page/other layer. Use fresh reads/hashes after each successful edit. Do not save files, run code or operate machines. Complete these explicit settings changes."),
        format!("Read current native preparation inputs. Configure selected_only=true for the already selected Output object id{output}, preserving the other native options. Prepare those exact current native inputs with open_preview=false, using the new input key returned by the host. Then export the SAME retained bound program to the explicit absolute path {} with overwrite=false, using the actual acknowledged plan_id and the reviewed export workflow. A destination review is expected; do not claim publication before its host receipt. Never recompute a separate G-code plan, change geometry, save a project, run code or operate a machine. Complete export and report the actual file result.",target.display()),
    ];
    let mut documents = vec![baseline.clone()];
    let mut usages = Vec::<TurnUsage>::new();
    let mut exported_reviews = 0;
    let mut explicit_retries = 0;
    for (turn, prompt) in prompts.into_iter().enumerate() {
        app.chat.conversations[0].draft = prompt;
        app.send_chat(&ctx);
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        let started = Instant::now();
        let mut reported = None;
        while app.chat.job.is_some() || app.chat.pending_deletion.is_some() {
            let undo = app.history.undo.len();
            app.poll_chat(&ctx);
            if app.history.undo.len() != undo {
                assert_eq!(app.history.undo.len(), undo + 1);
                assert_eq!(app.history.undo.last(), documents.last());
                assert_eq!(app.doc.objects, baseline.objects);
                assert_eq!(app.doc.jobs, baseline.jobs);
                assert_eq!(app.doc.pages, baseline.pages);
                assert_eq!(app.doc.groups, baseline.groups);
                assert_eq!(&app.doc.layers[1..], &baseline.layers[1..]);
                assert_eq!(
                    app.doc.layers[0].program.stage(image_id),
                    Some(&image_stage)
                );
                documents.push(app.doc.clone());
            }
            if let Some((_, outcome)) = &app.chat.pending_deletion {
                assert!(outcome
                    .preparation
                    .as_ref()
                    .and_then(|p| p.export_summary())
                    .is_some());
                if let Some(export) = outcome
                    .preparation
                    .as_ref()
                    .and_then(|prepared| prepared.export_summary())
                {
                    assert_eq!(export.path, target);
                    assert!(!export.replacement);
                    assert!(!target.exists());
                    exported_reviews += 1;
                }
                app.resolve_chat_deletion(&ctx, true);
            }
            let usage = &app.chat.conversations[0].usage;
            let counts = (usage.requests.len(), usage.totals());
            if reported != Some(counts) {
                println!("material_real turn={} requests={} reported_input={} reported_output={} cached_subset={} reports={}",turn+1,counts.0,counts.1.0,counts.1.1,counts.1.2,counts.1.3);
                reported = Some(counts);
            }
            if app.chat.error.is_some() {
                std::fs::write(root.join("failure-state.json"),serde_json::to_vec_pretty(&serde_json::json!({"turn":turn+1,"error":app.chat.error,"document":app.doc,"revision":app.revision,"undo":app.history.undo.len(),"messages":app.chat.conversations[0].messages,"export_review":app.export_review.as_ref().map(|review|serde_json::json!({"plan_id":review.token.plan_id,"owner":review.chat_owner})),"target_exists":target.exists()})).unwrap()).unwrap();
            }
            if allow_explicit_retry
                && explicit_retries == 0
                && app
                    .chat
                    .error
                    .as_ref()
                    .is_some_and(|e| e.contains("step limit"))
            {
                assert!(app.can_retry_chat(), "Native Retry must remain admissible");
                let before = app.doc.clone();
                let history = app.history.undo.len();
                app.retry_chat(&ctx);
                assert_eq!(app.doc, before, "Retry submission must not replay effects");
                assert_eq!(app.history.undo.len(), history);
                assert!(app.chat.job.is_some());
                explicit_retries += 1;
                reported = None;
                println!(
                    "material_real explicit_native_retry turn={} undo={history}",
                    turn + 1
                );
            }
            assert!(
                app.chat.error.is_none(),
                "turn{}: {:?}",
                turn + 1,
                app.chat.error
            );
            assert!(
                started.elapsed() < Duration::from_secs(330),
                "Real provider fixture timed out; inspect live worker before retrying"
            );
            std::thread::sleep(Duration::from_millis(30));
        }
        usages.push(app.chat.conversations[0].usage.clone());
        if turn == 0 {
            assert!(app.doc.layers[0].material_links.vector.is_some());
            assert_eq!(app.doc.layers[0].program.primary().speed_mm_min, 350.);
        }
        if turn == 1 {
            assert!(app.doc.layers[0].material_links.vector.is_none());
            assert_eq!(app.doc.layers[0].program.primary().speed_mm_min, 420.);
            assert_eq!(app.doc.layers[0].program.primary().power_percent, 42.);
        }
        std::fs::write(root.join(format!("turn-{}.json",turn+1)),serde_json::to_vec_pretty(&serde_json::json!({"document":app.doc,"messages":app.chat.conversations[0].messages,"reported":usages.last().unwrap().totals(),"request_count":usages.last().unwrap().requests.len()})).unwrap()).unwrap();
    }
    assert_eq!(exported_reviews, 1);
    assert_eq!(documents.len(), 4);
    assert_eq!(app.history.undo.len(), 3);
    assert_eq!(app.doc.objects, baseline.objects);
    assert_eq!(
        app.doc.layers[0].program.stage(image_id),
        Some(&image_stage)
    );
    assert!(app.daily.options.selected_only);
    assert!(app.daily_preview_current());
    let result = app.preview.as_ref().unwrap();
    let bound = result.bound.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), *bound.bytes);
    assert!((result.plan.powered_length_mm - 60.).abs() < 0.001);
    assert!(app.doc.layers[0]
        .material_links
        .get(ProcessingFamily::Vector)
        .is_none());
    let final_document = app.doc.clone();
    for expected in documents[..3].iter().rev() {
        app.history.undo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    for expected in documents[1..].iter() {
        app.history.redo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    assert_eq!(app.doc, final_document);
    let totals = usages
        .iter()
        .fold((0u64, 0u64, 0u64, 0usize, 0usize), |acc, usage| {
            let value = usage.totals();
            (
                acc.0 + value.0,
                acc.1 + value.1,
                acc.2 + value.2,
                acc.3 + value.3,
                acc.4 + usage.requests.len(),
            )
        });
    println!("material_real PASSED requests={} reports={} input={} output={} cached_subset={} transactions=3 plan={} program={}",totals.4,totals.3,totals.0,totals.1,totals.2,result.plan.id,bound.program_sha256);
    std::fs::write(root.join("qualification.json"),serde_json::to_vec_pretty(&serde_json::json!({"model":"gpt-6.1-terra","reasoning":"medium","turns":3,"explicit_retries":explicit_retries,"requests":totals.4,"reports":totals.3,"input":totals.0,"output":totals.1,"cached_subset":totals.2,"transactions":3,"plan_id":result.plan.id,"program_sha256":bound.program_sha256,"export_path":target,"native_rendered":false,"operator_trials_saved":false})).unwrap()).unwrap();
}

#[test]
#[ignore = "Explicit real Codex observed task plan, canonical move, native checks and exact history"]
fn real_codex_task_plan_observes_move_reads_and_native_checks() {
    qualify_observed_task(false);
}

#[test]
#[ignore = "Explicit real Codex failed predicate, same-delta observed repair and exact history"]
fn real_codex_task_repair_preserves_original_effect_and_exact_history() {
    qualify_observed_task(true);
}

fn qualify_observed_task(repair: bool) {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let root = std::env::var_os("SPARKLINE_AI_REAL_TASK_DIR")
        .map(PathBuf::from)
        .expect("Use explicit private synthetic evidence directory");
    std::fs::create_dir_all(&root).unwrap();
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.preferences = crate::preferences::Preferences::default();
    app.preferences_path = root.join("settings.json");
    app.machine_ui = crate::app::machine_ui::MachineUi::load(root.join("machines.json"));
    app.doc = Document::default();
    let id = app
        .doc
        .add("Output", Geometry::Rectangle, [10., 10.], [20., 10.]);
    app.doc.add(
        "Preserved peer",
        Geometry::Rectangle,
        [80., 80.],
        [30., 20.],
    );
    app.select_single(Some(id));
    app.saved = app.doc.clone();
    let baseline = app.doc.clone();
    let mut connection = ChatConnection::codex();
    connection.timeout_seconds = 300;
    app.preferences.assistant.chat.connections = vec![connection.clone()];
    app.preferences.assistant.chat.default_connection_id = connection.id.clone();
    app.preferences.assistant.chat.persist_history = false;
    app.chat.connection_id = connection.id;
    app.chat.conversations[0].disclosure = true;
    app.chat.conversations[0].draft=format!("Qualify the observed task planner: discover planning capabilities, begin exactly2 ordered steps with constraints to preserve both objects and all unrequested settings. Step0 moves Output object id{id} exactly4mm right using the existing translate action, retaining geometry/size/identity. Step1 depends on0 and reads the actual scene. Tag execution replies with task kind step and the zero-based index. After actual host receipts, verify BOTH steps with native task predicates: step0 bounds for id{id} are [14,10,34,20] mm tolerance0.00001; step1 object_count expected2. Begin/verify must be standalone task metadata. Do not claim completion before host checks pass. Never run code, save projects or operate machines.");
    if repair {
        app.chat.conversations[0].draft=format!("Controlled repair qualification, explicitly authorized on this synthetic fixture. Discover planning. Begin one immutable step with final goal Output id{id} exactly4mm right and preserve both objects/all other settings. First intentionally translate id{id} by [2,0] using the existing action, tagging task step0. Then verify bounds [14,10,34,20] mm tolerance0.00001: it MUST fail because only2mm moved. After that ACTUAL failed predicate, issue task repair,index0 with the SAME translate [2,0] as a NEW correction, not replay. Only after the actual correction receipt reverify bounds plus object_count2,job_count1,page_count1,page_job page0/job0, all for step0. Complete only after all provided native checks pass. Never undo the first move, duplicate/remove/recreate objects, run code, save projects or operate machines.");
    }
    app.send_chat(&ctx);
    let started = Instant::now();
    let mut previous = None;
    let mut failed_receipt = None;
    let mut intermediate = None;
    while app.chat.job.is_some() || app.chat.pending_deletion.is_some() {
        let undo = app.history.undo.len();
        app.poll_chat(&ctx);
        assert!(app.chat.pending_deletion.is_none());
        let task = &app.chat.conversations[0].task;
        if repair
            && task
                .checks
                .iter()
                .any(|(check, passed)| check.step == 0 && !passed)
        {
            assert_eq!(app.doc.objects[0].bounds().x0, 12.);
            assert_eq!(app.history.undo.len(), 1);
            failed_receipt = task.steps[0].receipt_id.clone();
        }
        if app.history.undo.len() != undo {
            assert_eq!(app.history.undo.len(), undo + 1);
            let mut expected = baseline.clone();
            expected.objects[0] = app.doc.objects[0].clone();
            assert_eq!(app.doc, expected);
            assert_eq!(app.doc.objects[0].id, id);
            assert_eq!(app.doc.objects[0].size, [20., 10.]);
            let first_move = repair && undo == 0;
            let x = if first_move { 12. } else { 14. };
            assert!((app.doc.objects[0].bounds().x0 - x).abs() < 0.00001);
            if first_move {
                intermediate = Some(app.doc.clone());
            }
        }
        let usage = &app.chat.conversations[0].usage;
        let counts = (usage.requests.len(), usage.totals());
        if previous != Some(counts) {
            println!(
                "task_real requests={} input={} output={} cached_subset={} reports={}",
                counts.0, counts.1 .0, counts.1 .1, counts.1 .2, counts.1 .3
            );
            previous = Some(counts);
        }
        if app.chat.error.is_some() {
            std::fs::write(root.join("failure.json"),serde_json::to_vec_pretty(&serde_json::json!({"error":app.chat.error,"task":app.chat.conversations[0].task,"document":app.doc,"messages":app.chat.conversations[0].messages})).unwrap()).unwrap();
        }
        assert!(app.chat.error.is_none(), "{:?}", app.chat.error);
        assert!(started.elapsed() < Duration::from_secs(330));
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(app.chat.conversations[0].task.verified());
    assert_eq!(app.history.undo.len(), if repair { 2 } else { 1 });
    let step = &app.chat.conversations[0].task.steps[0];
    let observed_repairs = step.prior_receipts.len();
    assert_eq!(observed_repairs, usize::from(repair));
    if repair {
        assert_eq!(step.prior_receipts.first(), failed_receipt.as_ref());
        assert_ne!(step.receipt_id, failed_receipt);
    }
    assert_eq!(app.doc.objects.len(), 2);
    assert_eq!(app.doc.objects[1], baseline.objects[1]);
    assert_eq!(app.doc.objects[0].bounds().x0, 14.);
    assert_eq!(app.doc.objects[0].bounds().y0, 10.);
    let final_document = app.doc.clone();
    app.history.undo(&mut app.doc);
    if repair {
        assert_eq!(Some(&app.doc), intermediate.as_ref());
        app.history.undo(&mut app.doc);
    }
    assert_eq!(app.doc, baseline);
    app.history.redo(&mut app.doc);
    if repair {
        assert_eq!(Some(&app.doc), intermediate.as_ref());
        app.history.redo(&mut app.doc);
    }
    assert_eq!(app.doc, final_document);
    let usage = &app.chat.conversations[0].usage;
    let totals = usage.totals();
    std::fs::write(root.join("qualification.json"),serde_json::to_vec_pretty(&serde_json::json!({"model":"gpt-6.1-terra","reasoning":"medium","requests":usage.requests.len(),"reports":totals.3,"input":totals.0,"output":totals.1,"cached_subset":totals.2,"task":app.chat.conversations[0].task,"document":app.doc,"messages":app.chat.conversations[0].messages,"exact_history":true,"repair":repair,"observed_repairs":observed_repairs,"native_rendered":false,"operator_trials_saved":false})).unwrap()).unwrap();
    println!(
        "task_real PASSED requests={} input={} output={} reports={}",
        usage.requests.len(),
        totals.0,
        totals.1,
        totals.3
    );
}
