//! Provider-free grouped-read semantics, using the existing immutable worker path.
use super::*;
use crate::{
    assistant::chat::ChatRole,
    document::{Document, Geometry},
    symbols::SymbolCatalog,
};
use serde_json::json;
fn snapshot(document: Document) -> ChatSnapshot {
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        references: vec![],
        preparation: Default::default(),
        materials: Default::default(),
        document,
        revision: 7,
        selected: vec![],
        epoch: 1,
        invocation: 1,
        symbol_cache: None,
        images: Default::default(),
        attachments: Default::default(),
    }
}
fn read(family: &str, query: &str, offset: usize, limit: usize) -> serde_json::Value {
    json!({"family":family,"query":query,"target":null,"offset":offset,"limit":limit})
}
fn reply(value: serde_json::Value) -> ChatReply {
    ChatReply::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}
#[test]
fn grouped_reads_preserve_snapshot_order_paging_history_and_final_schema_scope() {
    let mut document = Document::default();
    document.add("Preserved", Geometry::Rectangle, [10., 20.], [30., 40.]);
    document
        .add_layer(
            "Other",
            [20, 30, 40],
            crate::document::LayerMode::Line,
            1000.,
            20.,
        )
        .unwrap();
    let before = document.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let requests = vec![
        read("capabilities", "processing,layers", 0, 100),
        read("processing", "", 0, 1),
        read("processing", "", 1, 1),
    ];
    let mut calls = 0;
    let outcome = run_with_provider(
        ChatConnection::codex(),
        "Inspect independent inputs".into(),
        vec![ChatMessage {
            role: ChatRole::User,
            text: "KEEP-ALL-HISTORY-446".repeat(500),
        }],
        snapshot(document),
        &cancel,
        |_, input, scope| {
            calls += 1;
            assert!(input.contains(&"KEEP-ALL-HISTORY-446".repeat(500)));
            Ok(if calls == 1 {
                reply(json!({"message":"","actions":[],"read":null,"reads":requests}))
            } else {
                assert_eq!(calls, 2);
                assert!(scope.names().iter().any(|n| n == "processing"));
                assert!(scope.names().iter().any(|n| n == "layers"));
                let result: serde_json::Value =
                    serde_json::from_str(input.rsplit("Host scene result:\n").next().unwrap())
                        .unwrap();
                assert_eq!(result["revision"], 7);
                assert_eq!(result["results"].as_array().unwrap().len(), 3);
                for (index, request) in requests.iter().enumerate() {
                    assert_eq!(result["results"][index]["index"], index);
                    let request: crate::assistant::chat::SceneRead =
                        serde_json::from_value(request.clone()).unwrap();
                    let mut expected = crate::assistant::application::read::capture(
                        &before,
                        &request,
                        &SymbolCatalog::builtins(),
                        &cancel,
                    )
                    .unwrap();
                    if index == 0 {
                        capability_projection::project(&mut expected, scope);
                    }
                    assert_eq!(result["results"][index]["result"], expected);
                }
                reply(json!({"message":"Observed without changes","actions":[],"read":null}))
            })
        },
    )
    .unwrap();
    assert_eq!(calls, 2);
    assert!(outcome.prepared.is_none());
    assert!(outcome.reply.actions.is_empty());
}
#[test]
fn failed_read_batch_returns_indexed_error_without_a_partial_provider_response() {
    let mut calls = 0;
    let cancel = Arc::new(AtomicBool::new(false));
    let result = run_with_provider(
        ChatConnection::codex(),
        "Inspect".into(),
        vec![],
        snapshot(Document::default()),
        &cancel,
        |_, _, _| {
            calls += 1;
            assert_eq!(calls, 1);
            Ok(reply(
                json!({"message":"","actions":[],"read":null,"reads":[read("scene","",0,1),read("processing","not-a-layer",0,1)]}),
            ))
        },
    );
    let error = result.err().expect("The entire batch fails");
    assert!(error.contains("Read batch item 1"));
    assert_eq!(calls, 1);
}
#[test]
fn repeated_batch_and_pre_cancelled_batch_do_not_loop_or_publish() {
    for pre_cancelled in [false, true] {
        let cancel = Arc::new(AtomicBool::new(pre_cancelled));
        let mut calls = 0;
        let result = run_with_provider(
            ChatConnection::codex(),
            "Inspect".into(),
            vec![],
            snapshot(Document::default()),
            &cancel,
            |_, _, _| {
                calls += 1;
                Ok(reply(
                    json!({"message":"","actions":[],"read":null,"reads":[read("workspace","",0,1),read("processing","",0,1)]}),
                ))
            },
        );
        assert!(result.is_err());
        assert_eq!(calls, if pre_cancelled { 0 } else { 2 });
    }
}
