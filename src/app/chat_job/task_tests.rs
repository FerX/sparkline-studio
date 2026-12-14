use super::*;
use crate::assistant::task_plan::{Directive, State, Status};
use serde_json::json;

fn reply(value: serde_json::Value) -> ChatReply {
    ChatReply::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}
fn begin() -> serde_json::Value {
    json!({"kind":"begin","goal":"Move and inspect","constraints":["Keep peer"],"steps":[
        {"title":"Move rectangle","expected_result":"4 mm to the right","depends_on":[]},
        {"title":"Inspect scene","expected_result":"Two preserved objects","depends_on":[0]}
    ]})
}
fn read_capabilities() -> serde_json::Value {
    json!({"message":"","actions":[],"task":null,"read":{"family":"capabilities","query":"planning","offset":0,"limit":10}})
}

#[test]
fn task_plan_worker_uses_canonical_receipt_then_native_checks_and_exact_undo() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    let id = app.doc.add(
        "Rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    app.doc.add(
        "Peer",
        crate::document::Geometry::Ellipse,
        [100., 100.],
        [10., 10.],
    );
    app.select_single(Some(id));
    let baseline = app.doc.clone();
    let task = Arc::new(std::sync::Mutex::new(State::default()));
    let turn = ChatTurn {
        task: task.clone(),
        usage: Default::default(),
        prompt: "Move4mm and inspect".into(),
        history: vec![],
        completed: vec![],
        snapshot: ChatSnapshot {
            project_source: None,
            preferences: Default::default(),
            references: Default::default(),
            preparation: Default::default(),
            materials: Default::default(),
            document: baseline.clone(),
            revision: app.revision,
            selected: vec![id],
            epoch: 1,
            invocation: 1,
            symbol_cache: None,
            images: Default::default(),
            attachments: Default::default(),
        },
    };
    let replies = vec![
        read_capabilities(),
        json!({"message":"Plan","actions":[],"read":null,"task":begin()}),
        json!({"message":"Move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4,0]}],"read":null,"task":{"kind":"step","index":0}}),
        json!({"message":"","actions":[],"read":{"family":"scene","query":"","offset":0,"limit":10},"task":{"kind":"step","index":1}}),
        json!({"message":"Check","actions":[],"read":null,"task":{"kind":"verify","checks":[
            {"step":0,"assertion":{"kind":"bounds","object_id":id,"bounds_mm":[14,20,44,60],"tolerance_mm":0.00001}},
            {"step":1,"assertion":{"kind":"object_count","expected":2}}
        ]}}),
        json!({"message":"Done","actions":[],"read":null,"task":null}),
    ];
    let mut replies = replies.into_iter();
    let mut commit = |outcome: ChatOutcome| {
        assert_eq!(task.lock().unwrap().steps[0].status, Status::Proposed);
        assert!(task.lock().unwrap().steps[0].receipt_id.is_none());
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            panic!("Expected canonical draft")
        };
        app.publish_assistant_document(*document, selection)
            .unwrap();
        Ok(ChatHostReceipt {
            file_result: None,
            changed: true,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: vec![id],
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &Arc::new(AtomicBool::new(false)),
        |_, _, _| Ok(reply(replies.next().expect("Unexpected extra request"))),
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(result.reply.message, "Done");
    assert!(task.lock().unwrap().verified());
    assert!(task.lock().unwrap().steps[0]
        .receipt_id
        .as_ref()
        .unwrap()
        .starts_with("chat-"));
    assert!(task.lock().unwrap().steps[1]
        .receipt_id
        .as_ref()
        .unwrap()
        .starts_with("read-"));
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(app.doc.objects[1], baseline.objects[1]);
    app.undo_action();
    assert_eq!(app.doc, baseline);
}

#[test]
fn task_plan_protocol_refuses_standalone_step_mixed_begin_and_premature_completion() {
    for value in [
        json!({"message":"","actions":[],"read":null,"task":{"kind":"step","index":0}}),
        json!({"message":"","actions":[],"read":{"family":"scene","offset":0,"limit":1},"task":begin()}),
    ] {
        assert!(ChatReply::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    let mut state = State::default();
    state
        .begin(&serde_json::from_value::<Directive>(begin()).unwrap())
        .unwrap();
    let result = run_exchange(
        ChatConnection::codex(),
        ChatTurn {
            task: Arc::new(std::sync::Mutex::new(state)),
            usage: Default::default(),
            prompt: "Continue".into(),
            history: vec![],
            completed: vec![],
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: Document::default(),
                revision: 0,
                selected: vec![],
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
        },
        &Arc::new(AtomicBool::new(false)),
        |_, input, scope| {
            assert!(scope.names().iter().any(|name| name == "planning"));
            assert!(input.contains("Host task state:"));
            Ok(reply(
                json!({"message":"All done","actions":[],"read":null}),
            ))
        },
        None,
    );
    assert!(result.err().unwrap().contains("unapplied or unverified"));
}

#[test]
fn task_plan_schema_is_lazy_and_does_not_ship_with_simple_requests() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    let before = scope.schema();
    assert_eq!(before["properties"]["task"], json!({"type":"null"}));
    let size = before.to_string().len();
    scope.enable("planning").unwrap();
    let after = scope.schema();
    assert!(after["properties"]["task"]["anyOf"].is_array());
    assert!(after.to_string().len() > size);
    assert!(!scope.instructions().contains("model may set status"));
}

#[test]
fn task_plan_two_observed_steps_may_read_same_scene_without_false_nonprogress() {
    let task = Arc::new(std::sync::Mutex::new(State::default()));
    task.lock()
        .unwrap()
        .begin(&serde_json::from_value::<Directive>(begin()).unwrap())
        .unwrap();
    let mut index = 0;
    let result=run_exchange(ChatConnection::codex(),ChatTurn {task:task.clone(),usage:Default::default(),prompt:"Continue".into(),history:vec![],completed:vec![],snapshot:ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(),preparation:Default::default(),materials:Default::default(),document:Document::default(),revision:0,selected:vec![],epoch:1,invocation:1,symbol_cache:None,images:Default::default(),attachments:Default::default()}},&Arc::new(AtomicBool::new(false)),|_,_,_| {
        let value=match index {
            0|1=>json!({"message":"","actions":[],"read":{"family":"scene","offset":0,"limit":1},"task":{"kind":"step","index":index}}),
            2=>json!({"message":"","actions":[],"read":null,"task":{"kind":"verify","checks":[{"step":0,"assertion":{"kind":"object_count","expected":0}},{"step":1,"assertion":{"kind":"object_count","expected":0}}]}}),
            3=>json!({"message":"Done","actions":[],"read":null}),
            _=>panic!("Unexpected request"),
        };index+=1;Ok(reply(value))
    },None).unwrap();
    assert_eq!(result.reply.message, "Done");
    assert!(task.lock().unwrap().verified());
}

#[test]
fn task_repair_same_delta_is_new_reviewed_effect_and_cancel_never_erases_original() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    for approve in [false, true] {
        let ctx = eframe::egui::Context::default();
        let mut app = crate::app::Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        app.select_single(Some(id));
        let baseline = app.doc.clone();
        let task = Arc::new(std::sync::Mutex::new(State::default()));
        let turn = ChatTurn {
            task: task.clone(),
            usage: Default::default(),
            prompt: "Fix target".into(),
            history: vec![],
            completed: vec![],
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: baseline.clone(),
                revision: app.revision,
                selected: vec![id],
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
        };
        let check = json!({"kind":"verify","checks":[{"step":0,"assertion":{"kind":"bounds","object_id":id,"bounds_mm":[14,20,44,60],"tolerance_mm":0.00001}}]});
        let action = json!({"kind":"translate","object_ids":[id],"delta_mm":[2,0]});
        let mut replies=vec![read_capabilities(),json!({"message":"","actions":[],"read":null,"task":{"kind":"begin","goal":"Unique repair goal","constraints":["Keep identity"],"steps":[{"title":"Reach target","expected_result":"4mm right","depends_on":[]}]}}),json!({"message":"Move2","actions":[action.clone()],"read":null,"task":{"kind":"step","index":0}}),json!({"message":"","actions":[],"read":null,"task":check.clone()}),json!({"message":"Correct another2","actions":[action],"read":null,"task":{"kind":"repair","index":0}}),json!({"message":"","actions":[],"read":null,"task":check}),json!({"message":"Done","actions":[],"read":null})].into_iter();
        let mut commits = 0;
        let mut original = None;
        let mut commit = |outcome: ChatOutcome| {
            commits += 1;
            if commits == 2 {
                assert!(outcome.reply.requires_review());
                assert_eq!(app.doc.objects[0].bounds().x0, 12.);
                assert_eq!(app.history.undo.len(), 1);
                if !approve {
                    return Err("Synthetic repair review cancelled".into());
                }
            } else {
                assert!(!outcome.reply.requires_review());
            }
            let Some(PreparedDirect::Document {
                document,
                selection,
                ..
            }) = outcome.prepared
            else {
                panic!("Expected canonical draft")
            };
            app.publish_assistant_document(*document, selection)
                .unwrap();
            if commits == 1 {
                original = Some(app.doc.clone());
            }
            Ok(ChatHostReceipt {
                file_result: None,
                changed: true,
                snapshot: ChatSnapshot {
                    project_source: None,
                    preferences: Default::default(),
                    references: Default::default(),
                    preparation: Default::default(),
                    materials: Default::default(),
                    document: app.doc.clone(),
                    revision: app.revision,
                    selected: vec![id],
                    epoch: 1,
                    invocation: 1,
                    symbol_cache: None,
                    images: Default::default(),
                    attachments: Default::default(),
                },
            })
        };
        let result = run_exchange(
            ChatConnection::codex(),
            turn,
            &Arc::new(AtomicBool::new(false)),
            |_, input, _| {
                if input.contains("Host task state:") {
                    assert_eq!(input.matches("Unique repair goal").count(), 1);
                }
                Ok(reply(replies.next().expect("Unexpected request")))
            },
            Some(&mut commit),
        );
        assert_eq!(commits, 2);
        if approve {
            assert_eq!(result.unwrap().reply.message, "Done");
            assert!(task.lock().unwrap().verified());
            assert_eq!(task.lock().unwrap().steps[0].prior_receipts.len(), 1);
            let final_document = app.doc.clone();
            assert_eq!(app.doc.objects[0].bounds().x0, 14.);
            assert_eq!(app.history.undo.len(), 2);
            app.undo_action();
            assert_eq!(app.doc, original.clone().unwrap());
            app.undo_action();
            assert_eq!(app.doc, baseline);
            app.redo_action();
            app.redo_action();
            assert_eq!(app.doc, final_document);
        } else {
            assert!(result.err().unwrap().contains("cancelled"));
            task.lock().unwrap().interrupt(true);
            task.lock().unwrap().resume();
            assert_eq!(task.lock().unwrap().steps[0].status, Status::Applied);
            assert_eq!(task.lock().unwrap().steps[0].prior_receipts.len(), 0);
            assert_eq!(app.doc, original.unwrap());
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, baseline);
        }
    }
}

#[test]
fn rejected_command_can_be_corrected_without_partial_or_duplicate_publication() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    for repeat in [false, true] {
        let ctx = eframe::egui::Context::default();
        let mut app = crate::app::Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let before = app.doc.clone();
        let turn = ChatTurn {
            task: Default::default(),
            usage: Default::default(),
            prompt: "Move4mm".into(),
            history: vec![],
            completed: vec![],
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: vec![],
                preparation: Default::default(),
                materials: Default::default(),
                document: before.clone(),
                revision: app.revision,
                selected: vec![id],
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
        };
        let mut calls = 0;
        let mut commits = 0;
        let mut commit = |outcome: ChatOutcome| {
            let Some(PreparedDirect::Document {
                document,
                selection,
                ..
            }) = outcome.prepared
            else {
                panic!("Missing draft")
            };
            app.publish_assistant_document(*document, selection)
                .unwrap();
            commits += 1;
            Ok(ChatHostReceipt {
                file_result: None,
                changed: true,
                snapshot: ChatSnapshot {
                    project_source: None,
                    preferences: Default::default(),
                    references: vec![],
                    preparation: Default::default(),
                    materials: Default::default(),
                    document: app.doc.clone(),
                    revision: app.revision,
                    selected: vec![id],
                    epoch: 1,
                    invocation: 1,
                    symbol_cache: None,
                    images: Default::default(),
                    attachments: Default::default(),
                },
            })
        };
        let result = run_exchange(
            ChatConnection::codex(),
            turn,
            &Arc::new(AtomicBool::new(false)),
            |_, input, _| {
                calls += 1;
                if calls > 1 {
                    assert!(input.contains("Host command preparation failure (no live changes)"));
                }
                Ok(if calls == 1 || repeat {
                    reply(
                        json!({"message":"Move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4,0]},{"kind":"translate","object_ids":[999999],"delta_mm":[4,0]}],"read":null}),
                    )
                } else if calls == 2 {
                    reply(
                        json!({"message":"Corrected","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4,0]}],"read":null}),
                    )
                } else {
                    reply(json!({"message":"Done","actions":[],"read":null}))
                })
            },
            Some(&mut commit),
        );
        if repeat {
            assert!(result.err().unwrap().contains("identical rejected command"));
            assert_eq!(app.doc, before);
            assert_eq!(commits, 0);
            assert_eq!(calls, 2);
        } else {
            assert!(result.is_ok());
            assert_eq!(commits, 1);
            assert_eq!(
                app.doc.objects[0].bounds(),
                kurbo::Rect::new(14., 20., 44., 60.)
            );
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }
}
