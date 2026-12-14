//! Large documents must leave room to work, and an applied step never ends as a failure.
use super::*;
use crate::assistant::chat::{ChatRole, SceneRead, MAX_MESSAGE_BYTES};
use crate::assistant::chat_failure::{TurnFailureCategory, CONTEXT_EXHAUSTED};
use serde_json::{json, Value};

fn document(count: usize) -> Document {
    let mut document = Document::default();
    for index in 0..count {
        document.add(
            &format!("path{index}"),
            crate::document::Geometry::Rectangle,
            [
                (index % 40) as f64 * 7.123456,
                (index / 40) as f64 * 5.654321,
            ],
            [3.3, 2.2],
        );
    }
    document
}
fn snapshot(document: Document, revision: u64) -> ChatSnapshot {
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        document,
        revision,
        epoch: 1,
        invocation: 1,
        selected: vec![],
        references: Default::default(),
        preparation: Default::default(),
        materials: Default::default(),
        symbol_cache: None,
        images: Default::default(),
        attachments: Default::default(),
    }
}
fn reply(value: Value) -> ChatReply {
    ChatReply::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn page_context_keeps_every_identity_and_one_page_of_rows_selected_first() {
    use crate::assistant::application::read::active_context;
    let small = document(32);
    let context = active_context(&small, 0, &[]).unwrap();
    assert_eq!(context["objects"].as_array().unwrap().len(), 32);
    assert_eq!(context["truncated"], false);
    assert_eq!(context["objects"][0]["id"], small.objects[0].id);

    let large = document(465);
    let ids: Vec<u64> = large.objects.iter().map(|o| o.id).collect();
    let selected = [ids[400], ids[7]];
    let context = active_context(&large, 0, &selected).unwrap();
    let rows: Vec<u64> = context["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_u64().unwrap())
        .collect();
    assert_eq!(rows.len(), 32);
    assert_eq!(&rows[..3], &[ids[7], ids[400], ids[0]]);
    assert_eq!(context["truncated"], true);
    assert_eq!(context["object_count"], 465);
    assert_eq!(context["all_object_ids"], json!(ids));
    assert!(context.to_string().len() < 12 * 1024);
    // The advertised read is a valid request that returns the omitted rows.
    let read: SceneRead = serde_json::from_value(context["complete_objects_read"].clone()).unwrap();
    read.validate().unwrap();
    assert_eq!(read.limit, 100);
}

/// Runs a translation of every object, then lets the provider answer once more.
fn translate_all(
    count: usize,
    history: Vec<ChatMessage>,
) -> (Result<ChatOutcome, String>, Vec<String>, bool, usize) {
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = document(count);
    let before = app.doc.clone();
    let ids: Vec<u64> = app.doc.objects.iter().map(|o| o.id).collect();
    let undo = app.history.undo.len();
    let mut initial = snapshot(app.doc.clone(), app.revision);
    initial.revision = app.revision;
    let turn = ChatTurn {
        task: Default::default(),
        usage: Default::default(),
        prompt: "Move everything".into(),
        history,
        snapshot: initial,
        completed: vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            panic!("document")
        };
        app.publish_assistant_document(*document, selection)
            .unwrap();
        let mut next = snapshot(app.doc.clone(), app.revision);
        next.selected = app.selected_ids();
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: next,
            changed: true,
        })
    };
    let mut inputs = Vec::new();
    let result = run_exchange_with_hooks(
        ChatConnection::codex(),
        turn,
        &Arc::new(AtomicBool::new(false)),
        |_, input, _, _, _| {
            inputs.push(input.to_owned());
            Ok::<_, String>(if inputs.len() == 1 {
                reply(
                    json!({"message":"Moving","actions":[{"kind":"translate","object_ids":ids,"delta_mm":[1,0]}],"read":null}),
                )
            } else {
                reply(json!({"message":"Done","actions":[],"read":null}))
            })
        },
        Some(&mut commit),
        None,
        None,
    );
    let changed = app.doc != before;
    let commits = app.history.undo.len() - undo;
    (result, inputs, changed, commits)
}

#[test]
fn large_document_continues_after_an_applied_change() {
    let (result, inputs, changed, commits) = translate_all(1000, vec![]);
    let outcome = result.unwrap();
    assert_eq!(outcome.reply.message, "Done");
    assert!(!outcome.context_full);
    assert!(changed);
    assert_eq!(commits, 1);
    assert_eq!(inputs.len(), 2);
    assert!(inputs[1].len() < MAX_TRANSCRIPT_BYTES / 2);
    assert!(inputs[1].contains("complete_objects_read"));
}

#[test]
fn receipt_without_room_closes_the_turn_as_applied() {
    // Fill the conversation until the first request and the action still fit,
    // while the receipt cannot.
    let (_, probe, _, _) = translate_all(465, vec![]);
    let action = serde_json::to_string(&(1..=465u64).collect::<Vec<_>>())
        .unwrap()
        .len()
        + 512;
    let mut missing = MAX_TRANSCRIPT_BYTES - probe[0].len() - action - 256;
    let mut history = Vec::new();
    while missing > 64 {
        let size = (missing - 48).min(MAX_MESSAGE_BYTES);
        history.push(ChatMessage {
            role: ChatRole::User,
            text: "x".repeat(size),
        });
        missing -= size + 48;
    }
    let (result, inputs, changed, commits) = translate_all(465, history);
    let outcome = result.expect("an applied change is never reported as a failure");
    assert!(outcome.context_full);
    assert!(outcome.reply.message.is_empty());
    assert!(outcome.reply.actions.is_empty() && outcome.prepared.is_none());
    assert!(changed);
    assert_eq!(commits, 1);
    assert_eq!(inputs.len(), 1);
}

#[test]
fn exhaustion_before_any_change_stays_a_classified_failure() {
    let history = (0..4)
        .map(|_| ChatMessage {
            role: ChatRole::User,
            text: "x".repeat(MAX_MESSAGE_BYTES - 64),
        })
        .collect();
    let (result, inputs, changed, _) = translate_all(465, history);
    let error = result.err().unwrap();
    assert_eq!(error, CONTEXT_EXHAUSTED);
    assert_eq!(
        TurnFailureCategory::from_host_message(&error),
        TurnFailureCategory::ContextLimit
    );
    assert!(inputs.is_empty() && !changed);
}
