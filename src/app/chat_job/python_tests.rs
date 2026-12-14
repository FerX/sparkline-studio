use super::*;
use serde_json::json;
fn snapshot(document: Document, revision: u64) -> ChatSnapshot {
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        references: Default::default(),
        preparation: Default::default(),
        materials: Default::default(),
        document,
        revision,
        selected: vec![],
        epoch: 1,
        invocation: 1,
        symbol_cache: None,
        images: Default::default(),
        attachments: Default::default(),
    }
}
fn source() -> ChatReply {
    ChatReply::parse(&serde_json::to_vec(&json!({"message":"Create a rectangle","python":{"sdk_version":1,"title":"Rectangle","source":"app.rectangle('AI',10,20,30,40)"},"actions":[],"read":null})).unwrap()).unwrap()
}
fn discover() -> ChatReply {
    ChatReply::parse(&serde_json::to_vec(&json!({"message":"","actions":[],"read":{"family":"capabilities","query":"python","offset":0,"limit":10}})).unwrap()).unwrap()
}
#[test]
fn python_source_requires_discovery_before_execution() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let cancel = Arc::new(AtomicBool::new(false));
    let result = run_with_provider(
        ChatConnection::codex(),
        "Create with Python".into(),
        vec![],
        snapshot(Document::default(), 1),
        &cancel,
        |_, _, _| Ok(source()),
    );
    assert!(result.err().unwrap().contains("Load Python"));
}
#[test]
#[ignore = "Requires pinned real Python worker"]
fn internal_python_automatically_commits_once_and_blocks_duplicate_execution() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    assert!(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").is_some());
    for repeat in [false, true] {
        let ctx = eframe::egui::Context::default();
        let mut app = crate::app::Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut calls = 0;
        let mut commits = 0;
        let turn = ChatTurn {
            task: Default::default(),
            usage: Default::default(),
            prompt: "Create a rectangle using Python".into(),
            history: vec![],
            snapshot: snapshot(before.clone(), app.revision),
            completed: vec![],
        };
        let mut commit = |outcome: ChatOutcome| {
            let Some(PreparedDirect::Document {
                document,
                selection,
                ..
            }) = outcome.prepared
            else {
                panic!("Expected canonical Python proposal")
            };
            assert!(app.chat.pending_deletion.is_none());
            app.publish_assistant_document(*document, selection)?;
            commits += 1;
            Ok(ChatHostReceipt {
                file_result: None,
                snapshot: snapshot(app.doc.clone(), app.revision),
                changed: true,
            })
        };
        let result = run_exchange(
            ChatConnection::codex(),
            turn,
            &cancel,
            |_, input, scope| {
                calls += 1;
                match calls {
                    1 => {
                        assert!(!scope.instructions().contains("sdk_version"));
                        Ok(discover())
                    }
                    2 => {
                        assert!(scope.instructions().contains("sdk_version"));
                        Ok(source())
                    }
                    _ => {
                        assert!(input.contains("source_fingerprint"));
                        assert!(!input.contains("app.rectangle('AI',10,20,30,40)"));
                        if repeat {
                            Ok(source())
                        } else {
                            ChatReply::parse(
                                br#"{"message":"Rectangle created","actions":[],"read":null}"#,
                            )
                        }
                    }
                }
            },
            Some(&mut commit),
        );
        assert_eq!(commits, 1);
        if repeat {
            assert!(result.err().unwrap().contains("already accepted Python"));
        } else {
            assert!(result.is_ok(), "{:?}", result.err());
        }
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        assert_eq!(after.objects.len(), before.objects.len() + 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }
}

#[test]
#[ignore = "Requires pinned real Python worker"]
fn failed_internal_script_is_corrected_without_partial_live_changes() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    assert!(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").is_some());
    let cancel = Arc::new(AtomicBool::new(false));
    let mut calls = 0;
    let result=run_with_provider(ChatConnection::codex(),"Create a rectangle".into(),vec![],snapshot(Document::default(),1),&cancel,|_,input,_|{
        calls+=1;
        match calls {
            1=>Ok(discover()),
            2=>{let mut bad=source();bad.python.as_mut().unwrap().source="app.rectangle('Unpublished',1,2,3,4)\nraise ValueError('controlled failure')".into();Ok(bad)},
            _=>{assert!(input.contains("Host Python preparation failure"));assert!(input.contains("no live changes"));Ok(source())},
        }
    }).unwrap();
    assert_eq!(calls, 3);
    let Some(PreparedDirect::Document { document, .. }) = result.prepared else {
        panic!("Expected corrected draft")
    };
    assert_eq!(document.objects.len(), 1);
    assert_eq!(document.objects[0].name, "AI");
}

#[test]
#[ignore = "Requires pinned real Python worker"]
fn identical_failed_script_is_not_reexecuted_forever() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut calls = 0;
    let result = run_with_provider(
        ChatConnection::codex(),
        "Create a rectangle".into(),
        vec![],
        snapshot(Document::default(), 1),
        &cancel,
        |_, _, _| {
            calls += 1;
            if calls == 1 {
                Ok(discover())
            } else {
                let mut bad = source();
                bad.python.as_mut().unwrap().source = "raise ValueError('failure')".into();
                Ok(bad)
            }
        },
    );
    assert!(result.err().unwrap().contains("identical failed Python"));
    assert_eq!(calls, 3);
}

#[test]
fn reference_groups_resolve_to_ids_independently_of_last_selection() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let mut doc = Document::default();
    let first = doc.add(
        "Repeated name",
        crate::document::Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    let second = doc.add(
        "Repeated name",
        crate::document::Geometry::Rectangle,
        [20., 2.],
        [3., 4.],
    );
    let before = doc.clone();
    let mut scene = snapshot(doc, 1);
    scene.selected = vec![second];
    scene.references = vec![
        crate::assistant::references::Reference::capture(&scene.document, 1, 1, 1, &[first])
            .unwrap(),
        crate::assistant::references::Reference::capture(&scene.document, 1, 1, 2, &[second])
            .unwrap(),
    ];
    let result=run_with_provider(ChatConnection::codex(),"Move @ref1 by4mm; preserve @ref2".into(),vec![],scene,&Arc::new(AtomicBool::new(false)),|_,input,_|{
        let payload:serde_json::Value=serde_json::from_str(input).unwrap();assert_eq!(payload["references"][0]["object_ids"],json!([first]));assert_eq!(payload["references"][1]["object_ids"],json!([second]));
        ChatReply::parse(&serde_json::to_vec(&json!({"message":"Move first reference","actions":[{"kind":"translate","object_ids":[first],"delta_mm":[4,0]}],"read":null})).unwrap())
    }).unwrap();
    let Some(PreparedDirect::Document { document, .. }) = result.prepared else {
        panic!("Expected referenced draft")
    };
    assert_eq!(document.objects[1], before.objects[1]);
    assert_eq!(document.objects[0].bounds().x0, 5.);
}

#[test]
fn invalid_svg_feedback_allows_correction_without_partial_effects() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let mut calls = 0;
    let result=run_with_provider(ChatConnection::codex(),"Draw vector artwork".into(),vec![],snapshot(Document::default(),1),&Arc::new(AtomicBool::new(false)),|_,input,_|{
        calls+=1;
        let source=if calls==1{r#"<svg width="10mm" height="10mm" viewBox="0 0 10 10"><text>unsupported</text></svg>"#}else{assert!(input.contains("Host SVG preparation failure"));r#"<svg width="10mm" height="10mm" viewBox="0 0 10 10"><path d="M1 1L9 1L5 9Z"/></svg>"#};
        ChatReply::parse(&serde_json::to_vec(&json!({"message":"Create vector drawing","actions":[],"operations":[{"kind":"import_svg","name":"SVG","source":source,"page":0,"layer":0,"origin_mm":[20,30],"tolerance_mm":0.0001}],"read":null})).unwrap())
    }).unwrap();
    assert_eq!(calls, 2);
    let Some(PreparedDirect::Document { document, .. }) = result.prepared else {
        panic!("Expected corrected SVG")
    };
    assert_eq!(document.objects.len(), 1);
}

#[test]
#[ignore = "Requires pinned real Python worker"]
fn identical_python_is_allowed_only_for_an_observed_failed_task_repair() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    let id = app.doc.add(
        "Rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let original = app.doc.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let script = format!("app.translate([{id}],2,0)");
    let read = |family: &str| json!({"message":"","actions":[],"read":{"family":"capabilities","query":family,"offset":0,"limit":10}});
    let check = json!({"kind":"verify","checks":[{"step":0,"assertion":{"kind":"bounds","object_id":id,"bounds_mm":[14,20,44,60],"tolerance_mm":0.00001}}]});
    let replies = vec![
        read("planning"),
        read("python"),
        json!({"message":"Plan","actions":[],"read":null,"task":{"kind":"begin","goal":"Move4mm","constraints":["Preserve rectangle"],"steps":[{"title":"Move","expected_result":"4mm right","depends_on":[]}]}}),
        json!({"message":"Move","actions":[],"read":null,"python":{"sdk_version":1,"title":"Move","source":script},"task":{"kind":"step","index":0}}),
        json!({"message":"Check","actions":[],"read":null,"task":check}),
        json!({"message":"Correct remaining2mm","actions":[],"read":null,"python":{"sdk_version":1,"title":"Move","source":script},"task":{"kind":"repair","index":0}}),
        json!({"message":"Check","actions":[],"read":null,"task":check}),
        json!({"message":"Done","actions":[],"read":null}),
    ];
    let mut replies = replies.into_iter();
    let turn = ChatTurn {
        task: Default::default(),
        usage: Default::default(),
        prompt: "Move4mm".into(),
        history: vec![],
        snapshot: snapshot(original.clone(), app.revision),
        completed: vec![],
    };
    let mut commits = 0;
    let mut commit = |outcome: ChatOutcome| {
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            panic!("Expected Python proposal")
        };
        app.publish_assistant_document(*document, selection)?;
        commits += 1;
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: snapshot(app.doc.clone(), app.revision),
            changed: true,
        })
    };
    run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |_, _, _| {
            ChatReply::parse(
                &serde_json::to_vec(&replies.next().expect("Unexpected extra request")).unwrap(),
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(commits, 2);
    assert_eq!(app.doc.objects[0].bounds().x0, 14.);
    assert_eq!(app.history.undo.len(), 2);
    app.undo_action();
    assert_eq!(app.doc.objects[0].bounds().x0, 12.);
    app.undo_action();
    assert_eq!(app.doc, original);
}
