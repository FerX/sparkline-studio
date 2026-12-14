//! Final responses depend on actual canonical publication, never provider assertions.
use super::*;
use crate::{assistant::chat::ChatRole, document::Geometry};
use serde_json::json;
fn snapshot(document: Document, revision: u64) -> ChatSnapshot {
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        references: vec![],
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
fn proposal(finish: bool) -> ChatReply {
    ChatReply::parse(
        &serde_json::to_vec(
            &json!({"message":"Moved right by4mm", "finish_after_apply":finish,
        "actions":[{"kind":"translate","object_ids":[1],"delta_mm":[4,0]}],"read":null}),
        )
        .unwrap(),
    )
    .unwrap()
}
#[test]
fn final_document_batch_commits_once_without_a_confirmation_model_call() {
    for finish in [true, false] {
        let ctx = eframe::egui::Context::default();
        let mut app = crate::app::Studio::initialize(&ctx, false, None);
        app.doc
            .add("Target", Geometry::Rectangle, [10., 20.], [30., 40.]);
        app.doc
            .add("Peer", Geometry::Ellipse, [90., 70.], [10., 15.]);
        let before = app.doc.clone();
        let mut expected = before.clone();
        expected.objects[0].placement =
            crate::placement::AffinePlacement::new([1., 0., 0., 1., 4., 0.]).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut calls = 0;
        let mut commits = 0;
        let turn = ChatTurn {
            task: Default::default(),
            usage: Default::default(),
            prompt: "Move Target right4mm".into(),
            history: vec![crate::assistant::chat::ChatMessage {
                role: ChatRole::User,
                text: "Keep all history".into(),
            }],
            snapshot: snapshot(app.doc.clone(), app.revision),
            completed: vec![],
        };
        let mut commit = |outcome: ChatOutcome| {
            commits += 1;
            if finish {
                assert!(outcome.reply.message.is_empty());
            }
            let Some(PreparedDirect::Document {
                document,
                selection,
                ..
            }) = outcome.prepared
            else {
                panic!("Document proposal required")
            };
            app.publish_assistant_document(*document, selection)?;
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
            |_, input, _| {
                calls += 1;
                assert!(input.contains("Keep all history"));
                if calls == 1 {
                    Ok(proposal(finish))
                } else {
                    assert!(!finish);
                    assert!(input.contains("Host execution receipt:"));
                    ChatReply::parse(br#"{"message":"Moved right by4mm","actions":[],"read":null}"#)
                }
            },
            Some(&mut commit),
        )
        .unwrap();
        assert_eq!(calls, if finish { 1 } else { 2 });
        assert_eq!(commits, 1);
        assert_eq!(result.reply.message, "Moved right by4mm");
        assert!(!result.reply.finish_after_apply);
        assert!(result.prepared.is_none() && result.reply.actions.is_empty());
        assert_eq!(app.doc, expected);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, expected);
    }
}
#[test]
fn failed_stale_or_cancelled_receipt_never_returns_a_successful_final_reply() {
    for mode in ["failed", "stale", "cancelled"] {
        let mut doc = Document::default();
        doc.add("Target", Geometry::Rectangle, [10., 20.], [30., 40.]);
        let cancel = Arc::new(AtomicBool::new(false));
        let snapshot = snapshot(doc.clone(), 7);
        let turn = ChatTurn {
            task: Default::default(),
            usage: Default::default(),
            prompt: "Move".into(),
            history: vec![],
            snapshot,
            completed: vec![],
        };
        let mut commits = 0;
        let mut commit = |outcome: ChatOutcome| {
            commits += 1;
            if mode == "failed" {
                return Err("Rejected by live host".into());
            }
            let Some(PreparedDirect::Document { document, .. }) = outcome.prepared else {
                panic!()
            };
            if mode == "cancelled" {
                cancel.store(true, Ordering::Release);
            }
            Ok(ChatHostReceipt {
                file_result: None,
                snapshot: self::snapshot(*document, if mode == "stale" { 7 } else { 8 }),
                changed: true,
            })
        };
        let result = run_exchange(
            ChatConnection::codex(),
            turn,
            &cancel,
            |_, _, _| Ok(proposal(true)),
            Some(&mut commit),
        );
        assert!(result.is_err(), "{mode}");
        assert_eq!(commits, 1);
    }
}
#[test]
fn completion_flag_is_backward_compatible_and_rejects_non_document_envelopes() {
    let legacy = ChatReply::parse(br#"{"message":"Hello","actions":[],"read":null}"#).unwrap();
    assert!(!legacy.finish_after_apply);
    for value in [
        json!({"message":"Done","actions":[],"read":null,"finish_after_apply":true}),
        json!({"message":"Done","actions":[],"read":{"family":"scene","query":"","offset":0,"limit":1},"finish_after_apply":true}),
        json!({"message":"","actions":[{"kind":"translate","object_ids":[1],"delta_mm":[4,0]}],"finish_after_apply":true}),
    ] {
        assert!(ChatReply::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    assert!(proposal(true).finish_after_apply);
}

#[test]
#[ignore = "Explicit real Codex long-history measurements on synthetic documents"]
fn real_codex_long_history_preserves_early_and_late_context_and_exact_edits() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let root = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_AI_LONG_CONTEXT_DIR")
            .expect("Fresh evidence directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc
        .add("Target", Geometry::Rectangle, [10., 20.], [30., 40.]);
    app.doc
        .add("Peer", Geometry::Ellipse, [90., 70.], [10., 15.]);
    let baseline = app.doc.clone();
    let mut history = vec![crate::assistant::chat::ChatMessage {
        role: ChatRole::User,
        text: "The first historical identifier is ALPHA451.".into(),
    }];
    for i in 0..100 {
        history.push(crate::assistant::chat::ChatMessage {
            role: if i % 2 == 0 {
                ChatRole::Assistant
            } else {
                ChatRole::User
            },
            text: format!(
                "Historical context {i}: {}",
                "This is retained synthetic design discussion; no pending operations. ".repeat(8)
            ),
        });
    }
    history.push(crate::assistant::chat::ChatMessage {
        role: ChatRole::Assistant,
        text: "The last historical identifier is OMEGA451.".into(),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut results = vec![];
    for (index,prompt) in ["Move Target4mm to the right as one complete operation. Preserve all other objects/settings. In your final message include the first and last historical identifiers.","Now move Target2mm down as one complete operation. Preserve everything else. Include both original historical identifiers in the final message."].into_iter().enumerate() {
        let before=app.doc.clone();let revision=app.revision;let usage=Arc::new(std::sync::Mutex::new(TurnUsage::default()));let mut calls=0;let mut commits=0;
        let turn=ChatTurn{task:Default::default(),usage:usage.clone(),prompt:prompt.into(),history:history.clone(),snapshot:snapshot(before.clone(),revision),completed:vec![]};
        let started=Instant::now();let mut commit=|outcome:ChatOutcome| {
            commits+=1;let Some(PreparedDirect::Document{document,selection,..})=outcome.prepared else{ return Err("Expected document proposal".into())};
            app.publish_assistant_document(*document,selection)?;
            Ok(ChatHostReceipt{file_result:None,snapshot:snapshot(app.doc.clone(),app.revision),changed:true})
        };
        let result=run_exchange(ChatConnection::codex(),turn,&cancel,|connection,input,scope|{calls+=1;crate::assistant::chat_transport::generate_scoped(connection,input,None,&cancel,scope)},Some(&mut commit)).unwrap();
        let mut expected=before.clone();expected.objects[0].placement=crate::placement::AffinePlacement::new(if index==0{[1.,0.,0.,1.,4.,0.]}else{[1.,0.,0.,1.,4.,2.]}).unwrap();
        let final_document=app.doc.clone();let correct=final_document==expected;app.undo_action();let undo=app.doc==before;app.redo_action();let redo=app.doc==expected;
        let remembered=result.reply.message.contains("ALPHA451") && result.reply.message.contains("OMEGA451");
        let entry=json!({"turn":index+1,"calls":calls,"commits":commits,"seconds":started.elapsed().as_secs_f64(),"exact_document":correct,"exact_undo":undo,"exact_redo":redo,"early_late_identifiers":remembered,"usage":*usage.lock().unwrap(),"final_message":result.reply.message});
        std::fs::write(root.join(format!("turn-{}.json",index+1)),serde_json::to_vec_pretty(&entry).unwrap()).unwrap();results.push(entry);
        assert!(correct && undo && redo && remembered);assert_eq!(commits,1);
        history.push(crate::assistant::chat::ChatMessage{role:ChatRole::User,text:prompt.into()});history.push(crate::assistant::chat::ChatMessage{role:ChatRole::Assistant,text:result.reply.message});
    }
    std::fs::write(root.join("summary.json"),serde_json::to_vec_pretty(&json!({"turns":results,"preserved_history_messages":history.len(),"baseline_objects":baseline.objects.len(),"no_truncation":true,"cache_hit_guarantee":false})).unwrap()).unwrap();
}
