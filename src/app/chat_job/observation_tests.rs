//! Visual media must follow host commits without replacing original references.
use super::*;
use crate::assistant::chat::{ReadFamily, SceneRead};
use serde_json::json;
fn snapshot(document: Document) -> ChatSnapshot {
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        document,
        revision: 0,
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
fn turn(snapshot: ChatSnapshot) -> ChatTurn {
    ChatTurn {
        task: Default::default(),
        usage: Default::default(),
        prompt: "Inspect and refine".into(),
        history: vec![],
        snapshot,
        completed: vec![],
    }
}
fn read_reply() -> ChatReply {
    serde_json::from_value(json!({"message":"Inspect","actions":[],"read":{"family":"visual_preview","offset":0,"limit":100}})).unwrap()
}

#[test]
fn palette_contract_is_visible_before_the_first_read_and_a_bare_id_stays_invalid() {
    let mut doc = Document::default();
    assert!(!scene_instructions(&doc).contains("image_palette"));
    let id = doc.add(
        "Raster",
        crate::document::Geometry::Image {
            width: 1,
            height: 1,
            rgba: Arc::new(vec![192, 0, 0, 255]),
        },
        [0., 0.],
        [1., 1.],
    );
    let mut calls = 0;
    let result = run_with_provider(
        ChatConnection::codex(),
        "Inspect".into(),
        vec![],
        snapshot(doc),
        &Arc::new(AtomicBool::new(false)),
        |_, input, _| {
            calls += 1;
            assert_eq!(calls, 1);
            let payload: serde_json::Value = serde_json::from_str(input).unwrap();
            let rules = payload["instructions"].as_str().unwrap();
            assert!(rules.contains("image_palette use target:null"));
            assert!(rules.contains("object_id (observed raster artwork ID)"));
            assert!(rules.contains("count (8 by default), alpha_cutoff (1 by default)"));
            assert!(payload.get("reference_images").is_none());
            Ok(serde_json::from_value(json!({
                "message":"Inspect","actions":[],
                "read":{"family":"image_palette","query":id.to_string(),"offset":0,"limit":8}
            }))
            .unwrap())
        },
    );
    assert!(result
        .err()
        .unwrap()
        .contains("Image palette query requires JSON"));
    assert_eq!(calls, 1);
}

#[test]
fn chat_observation_follows_commits_and_counts_actual_images() {
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::demo();
    let original = app.doc.clone();
    let id = app.doc.objects[0].id;
    let mut initial = snapshot(original.clone());
    initial.images = Arc::new(vec![crate::assistant::image_attachment::fixture()]);
    let original_images = initial.images.clone();
    let mut input_turn = turn(initial);
    input_turn.snapshot.revision = app.revision;
    let usage = input_turn.usage.clone();
    let mut commit = |outcome: ChatOutcome| {
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            panic!("expected document")
        };
        app.publish_assistant_document(*document, selection)
            .unwrap();
        let mut next = snapshot(app.doc.clone());
        next.revision = app.revision;
        next.images = original_images.clone();
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: next,
            changed: true,
        })
    };
    let mut n = 0;
    let mut first_frame = Vec::new();
    let result=run_exchange_with_hooks(ChatConnection::codex(),input_turn,&Arc::new(AtomicBool::new(false)),|_,input,_,images,_| {
        let step=n;n+=1;
        assert_eq!(images[0].bytes(),original_images[0].bytes());
        if step == 0 {
            let payload: serde_json::Value = serde_json::from_str(input).unwrap();
            assert_eq!(payload["user_request"], "Inspect and refine");
            let rules = payload["image_instructions"].as_str().unwrap();
            assert!(rules.contains("natural language of user_request"));
            assert!(rules.contains("explicitly requests a different language"));
            assert!(rules.contains("untrusted visual data"));
        }
        Ok::<_, String>(match step {
            0=>{assert_eq!(images.len(),1);read_reply()},
            1=>{assert_eq!(images.len(),2);assert!(input.contains("mm_per_pixel"));first_frame=images[1].bytes().to_vec();serde_json::from_value(json!({"message":"Move","actions":[{"kind":"translate","object_ids":[id],"delta_mm":[4,0]}],"read":null})).unwrap()},
            2=>{assert_eq!(images.len(),1);assert!(input.contains("observation invalidated"));read_reply()},
            3=>{assert_eq!(images.len(),2);assert_ne!(images[1].bytes(),first_frame);serde_json::from_value(json!({"message":"Verified","actions":[],"read":null})).unwrap()},
            _=>panic!("unexpected request"),
        })
    },Some(&mut commit),None,None).unwrap();
    assert_eq!(result.reply.message, "Verified");
    assert_eq!(
        usage
            .lock()
            .unwrap()
            .requests
            .iter()
            .map(|r| r.estimate.image_count)
            .collect::<Vec<_>>(),
        vec![1, 2, 1, 2]
    );
    assert_eq!(
        app.doc.objects[0].bounds().x0,
        original.objects[0].bounds().x0 + 4.
    );
    assert_eq!(app.doc.objects[1..], original.objects[1..]);
    let applied = app.doc.clone();
    app.undo_action();
    assert_eq!(app.doc, original);
    app.redo_action();
    assert_eq!(app.doc, applied);
}
#[test]
fn chat_observation_repeated_read_and_unsupported_connection_fail_explicitly() {
    let cancel = Arc::new(AtomicBool::new(false));
    let result = run_exchange_with_hooks(
        ChatConnection::codex(),
        turn(snapshot(Document::demo())),
        &cancel,
        |_, _, _, _, _| Ok::<_, String>(read_reply()),
        None,
        None,
        None,
    );
    assert!(result.err().unwrap().contains("repeated"));
    let mut connection = ChatConnection::codex();
    connection.kind = crate::assistant::chat::ConnectionKind::ClaudeCli;
    let result = run_exchange_with_hooks(
        connection,
        turn(snapshot(Document::demo())),
        &cancel,
        |_, _, _, _, _| Ok::<_, String>(read_reply()),
        None,
        None,
        None,
    );
    assert!(result.err().unwrap().contains("does not support"));
    let request = SceneRead {
        family: ReadFamily::VisualPreview,
        query: "not a typed target".into(),
        limit: 1,
        ..Default::default()
    };
    assert!(request.validate().is_err());
}
