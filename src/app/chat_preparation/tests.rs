use super::*;
use crate::document::Geometry;
fn fixture() -> (Studio, egui::Context, u64) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let id = app
        .doc
        .add("Output", Geometry::Rectangle, [10., 10.], [20., 10.]);
    app.doc
        .add("Peer", Geometry::Rectangle, [80., 80.], [100., 100.]);
    app.select_single(Some(id));
    app.saved = app.doc.clone();
    (app, ctx, id)
}
fn ready(app: &Studio) -> (Snapshot, Request) {
    let snapshot = app.capture_chat_preparation();
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    let request = Request::Prepare {
        input_key: snapshot.context.as_ref().unwrap().key.fingerprint().into(),
        open_preview: false,
    };
    (snapshot, request)
}
#[test]
fn preparation_configure_prepare_report_preview_and_export_review_share_native_artifact_without_history(
) {
    let (mut app, ctx, _) = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    let snapshot = app.capture_chat_preparation();
    let mut options = snapshot.options.clone();
    options.selected_only = true;
    let request = Request::Configure {
        configuration_sha256: snapshot.configuration_sha256.clone(),
        options,
    };
    let configured = snapshot
        .prepare(
            &app.doc,
            "configure".into(),
            request,
            &Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
    app.adopt_chat_preparation(&ctx, configured, &AtomicBool::new(false))
        .unwrap();
    assert!(app.daily.options.selected_only);
    let (snapshot, request) = ready(&app);
    let events = std::sync::Mutex::new(Vec::new());
    let progress = |event| events.lock().unwrap().push(event);
    let prepared = snapshot
        .prepare(
            &app.doc,
            "prepare".into(),
            request,
            &Arc::new(AtomicBool::new(false)),
            Some(&progress),
        )
        .unwrap();
    let plan = prepared.result.as_ref().unwrap().plan.clone();
    let bound = prepared
        .result
        .as_ref()
        .unwrap()
        .bound
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .clone();
    let pixels = prepared.result.as_ref().unwrap().display.flat.clone();
    assert!(app.preview.is_none());
    assert!(!events.lock().unwrap().is_empty());
    app.adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
        .unwrap();
    let native = app.preview.as_ref().unwrap();
    assert!(Arc::ptr_eq(&native.plan, &plan));
    assert!(Arc::ptr_eq(&native.display.flat, &pixels));
    assert!(Arc::ptr_eq(
        &native.bound.as_ref().unwrap().as_ref().unwrap().bytes,
        &bound.bytes
    ));
    assert!(app.daily_preview_current());
    assert!(
        (plan.powered_length_mm - 60.).abs() < 0.001,
        "{}",
        plan.powered_length_mm
    );
    let snapshot = app.capture_chat_preparation();
    let read = SceneRead {
        family: crate::assistant::chat::ReadFamily::Preparation,
        target: None,
        query: "plan".into(),
        offset: 0,
        limit: 1,
    };
    let report = snapshot
        .read(&app.doc, &read, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(report["plan_id"], plan.id);
    assert_eq!(
        report["bound_program"]["program_sha256"],
        bound.program_sha256
    );
    assert_eq!(report["motion_count"], plan.count);
    for request in [
        Request::ShowPreview {
            plan_id: plan.id.clone(),
        },
        Request::ReviewExport {
            plan_id: plan.id.clone(),
        },
    ] {
        let prepared = snapshot
            .prepare(
                &app.doc,
                "view".into(),
                request,
                &Arc::new(AtomicBool::new(false)),
                None,
            )
            .unwrap();
        app.adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
            .unwrap();
        assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
    }
    assert!(app.preview_open);
    assert_eq!(app.export_review.as_ref().unwrap().token.plan_id, plan.id);
    assert_eq!(app.doc, before);
    assert_eq!(app.saved, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    assert!(app.history.redo.is_empty());
}
#[test]
fn preparation_failed_configuration_stale_adoption_and_cancellation_preserve_document_and_native_options(
) {
    let (mut app, ctx, _) = fixture();
    let before = app.doc.clone();
    let options = app.daily.options.clone();
    let snapshot = app.capture_chat_preparation();
    let mut invalid = options.clone();
    invalid.return_to_finish = true;
    let request = Request::Configure {
        configuration_sha256: snapshot.configuration_sha256.clone(),
        options: invalid,
    };
    let prepared = snapshot
        .prepare(
            &app.doc,
            "invalid-config".into(),
            request,
            &Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
    assert!(app
        .adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
        .is_err());
    assert_eq!(app.daily.options, options);
    let (snapshot, request) = ready(&app);
    let cancelled = Arc::new(AtomicBool::new(true));
    assert!(snapshot
        .prepare(&app.doc, "cancel".into(), request.clone(), &cancelled, None)
        .is_err());
    let cancel = Arc::new(AtomicBool::new(false));
    let late = |_| cancel.store(true, Ordering::Release);
    assert!(snapshot
        .prepare(
            &app.doc,
            "late-cancel".into(),
            request.clone(),
            &cancel,
            Some(&late)
        )
        .is_err());
    let prepared = snapshot
        .prepare(
            &app.doc,
            "stale".into(),
            request,
            &Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
    app.revision += 1;
    assert!(app
        .adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
        .is_err());
    assert!(app.preview.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
#[test]
fn preparation_protocol_is_standalone_lazy_and_never_a_document_mutation() {
    use crate::assistant::{application::ApplicationStep, chat::ChatReply};
    let request = Request::Prepare {
        input_key: "a".repeat(64),
        open_preview: false,
    };
    let operation = ApplicationStep::Processing { request };
    let source = Document::default();
    assert!(crate::assistant::application::prepare(
        &source,
        std::slice::from_ref(&operation),
        &AtomicBool::new(false),
        None
    )
    .is_err());
    let valid =
        json!({"message":"Prepare","actions":[],"read":null,"operations":[operation.clone()]})
            .to_string();
    assert!(ChatReply::parse(valid.as_bytes()).is_ok());
    let invalid=json!({"message":"Mixed","actions":[],"read":null,"operations":[operation.clone(),operation]}).to_string();
    assert!(ChatReply::parse(invalid.as_bytes()).is_err());
    let mut scope = crate::assistant::chat_context::SchemaScope::probe();
    assert!(!scope.schema().to_string().contains("review_export"));
    let initial = crate::assistant::chat_context::SchemaScope::default().instructions();
    assert!(!initial.contains("Export stages/verifies"));
    scope.enable("preparation").unwrap();
    assert!(scope.instructions().contains("Export stages/verifies"));
    println!(
        "preparation_instructions initial_bytes={} enabled_bytes={} (not token counts)",
        initial.len(),
        scope.instructions().len()
    );
    assert!(scope.schema().to_string().contains("review_export"));
    for anchor in crate::machine::FrameAnchor::ALL {
        let encoded = serde_json::to_value(anchor).unwrap();
        assert_eq!(
            serde_json::from_value::<crate::machine::FrameAnchor>(encoded).unwrap(),
            anchor
        );
    }
}
#[test]
fn preparation_progress_uses_native_phases_and_counts_and_never_exposes_nesting_stop() {
    use crate::app::localization::{set_locale, UiLocale};
    let work = crate::app::chat_job::ChatWork::default();
    let ctx = egui::Context::default();
    let mut labels = Vec::new();
    for locale in [UiLocale::English, UiLocale::Italian] {
        set_locale(&ctx, locale);
        work.report_preparation(
            preview::ProgressSnapshot::determinate(preview::ProgressPhase::RasterizingImage, 2, 7)
                .unwrap(),
        );
        let label = work.label(&ctx);
        assert!(label.contains("2/7"));
        assert!(!label.contains('%'));
        assert!(!work.can_stop());
        labels.push(label);
        work.clear();
    }
    assert_ne!(labels[0], labels[1]);
}

#[test]
fn explicit_export_stages_privately_cancels_or_publishes_exact_retained_program_without_document_change(
) {
    let (mut app, ctx, _) = fixture();
    let before = app.doc.clone();
    let (snapshot, request) = ready(&app);
    let prepared = snapshot
        .prepare(
            &app.doc,
            "prepare".into(),
            request,
            &Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
    app.adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
        .unwrap();
    let root = std::env::temp_dir().join(format!(
        "sparkline-chat-export-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("output.gcode");
    let snapshot = app.capture_chat_preparation();
    let result = snapshot.result.as_ref().unwrap();
    let bound = result.bound.as_ref().unwrap().as_ref().unwrap().clone();
    let request = Request::Export {
        plan_id: result.plan.id.clone(),
        path: path.to_str().unwrap().into(),
        overwrite: false,
    };
    let operation = crate::assistant::application::ApplicationStep::Processing {
        request: request.clone(),
    };
    assert!(operation.requires_review());
    let cancelled = snapshot
        .prepare(
            &app.doc,
            "cancelled-review".into(),
            request.clone(),
            &Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
    assert!(!path.exists());
    assert!(cancelled.export_summary().is_some());
    drop(cancelled);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    let prepared = snapshot
        .prepare(
            &app.doc,
            "late-cancel".into(),
            request.clone(),
            &Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
    assert!(app
        .adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(true))
        .is_err());
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    let events = std::sync::Mutex::new(Vec::new());
    let progress = |event: preview::ProgressSnapshot| events.lock().unwrap().push(event.phase);
    let prepared = snapshot
        .prepare(
            &app.doc,
            "export".into(),
            request,
            &Arc::new(AtomicBool::new(false)),
            Some(&progress),
        )
        .unwrap();
    let token = app.admit_chat_export(&prepared).unwrap();
    let prepared =
        std::thread::spawn(move || prepared.publish_export(token, &AtomicBool::new(false)))
            .join()
            .unwrap()
            .unwrap();
    let outcome = app
        .adopt_chat_preparation(&ctx, prepared, &AtomicBool::new(false))
        .unwrap();
    let receipt = outcome.exported.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), *bound.bytes);
    assert_eq!(receipt.program_sha256, bound.program_sha256);
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            preview::ProgressPhase::WritingExport,
            preview::ProgressPhase::VerifyingExport
        ]
    );
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}
