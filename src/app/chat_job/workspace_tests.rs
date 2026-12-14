//! Domain reads admit only their matching lazy mutation schemas.
use super::*;
use crate::app::Studio;
use eframe::egui;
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
fn reply(value: serde_json::Value) -> ChatReply {
    ChatReply::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn native_option_reads_admit_workspace_and_commit_once_without_extra_discovery() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    for query in ["optimization", "snapping"] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        let before = app.doc.clone();
        let mut expected = before.clone();
        let operation = if query == "optimization" {
            let settings = crate::path_optimization::OptimizationSettings {
                enabled: true,
                by_group: true,
                ..Default::default()
            };
            expected.jobs[0].optimization =
                Some(crate::path_optimization::OptimizationProfile::new(settings.clone()).unwrap());
            crate::assistant::direct::WorkspaceCommand::SetOptimization {
                job_id: before.active_job,
                settings_sha256: crate::commands::optimization::fingerprint(
                    &before,
                    before.active_job,
                )
                .unwrap(),
                settings_json: serde_json::to_string(&settings).unwrap(),
            }
        } else {
            expected.snapping.enabled = true;
            crate::assistant::direct::WorkspaceCommand::SetSnapping {
                settings_sha256: crate::commands::snapping::fingerprint(&before.snapping).unwrap(),
                settings_json: serde_json::to_string(&expected.snapping).unwrap(),
            }
        };
        let key = match &operation {
            crate::assistant::direct::WorkspaceCommand::SetSnapping {
                settings_sha256, ..
            }
            | crate::assistant::direct::WorkspaceCommand::SetOptimization {
                settings_sha256, ..
            } => settings_sha256.clone(),
            _ => unreachable!(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let turn = ChatTurn {
            task: Default::default(),
            usage: Default::default(),
            prompt: "Update native options".into(),
            history: vec![],
            snapshot: snapshot(before.clone(), app.revision),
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
                panic!("Expected document proposal")
            };
            app.publish_assistant_document(*document, selection)?;
            commits += 1;
            Ok(ChatHostReceipt {
                file_result: None,
                snapshot: snapshot(app.doc.clone(), app.revision),
                changed: true,
            })
        };
        let mut calls = 0;
        run_exchange(ChatConnection::codex(),turn,&cancel,|_,input,scope| {
            calls+=1;
            Ok(match calls {
                1=>{
                    assert!(!scope.names().iter().any(|name|name=="workspace"));
                    reply(json!({"message":"","actions":[],"operations":[],"read":{"family":"workspace","query":query,"offset":0,"limit":100}}))
                },
                2=>{
                    assert!(scope.names().iter().any(|name|name=="workspace"));
                    assert!(input.contains(&key));
                    reply(json!({"message":"","actions":[],"read":null,"operations":[{"kind":"workspace","command":operation}]}))
                },
                3=>{
                    assert!(input.contains("Host execution receipt:"));
                    reply(json!({"message":"Native options updated","actions":[],"operations":[],"read":null}))
                },
                _=>panic!("Redundant exchange"),
            })
        },Some(&mut commit)).unwrap();
        assert_eq!(calls, 3);
        assert_eq!(commits, 1);
        assert_eq!(app.doc, expected);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, expected);
    }
}

#[test]
fn read_only_reference_listing_does_not_load_workspace_mutation_schemas() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let before = Document::default();
    let mut calls = 0;
    let result=run_with_provider(ChatConnection::codex(),"List reference sheets".into(),vec![],snapshot(before.clone(),1),&Arc::new(AtomicBool::new(false)),|_,_,scope| {
        calls+=1;
        assert!(!scope.names().iter().any(|name|name=="workspace"));
        Ok(if calls==1 {reply(json!({"message":"","actions":[],"read":{"family":"workspace","query":"reference_sheets","offset":0,"limit":100}}))}
           else {reply(json!({"message":"No reference sheets","actions":[],"read":null}))})
    }).unwrap();
    assert_eq!(calls, 2);
    assert!(result.prepared.is_none());
}

#[test]
fn native_measurement_capability_is_read_only_and_reaches_point_measurement() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let source = Document::default();
    let query = format!(
        "points:{{\"page_id\":{},\"points_mm\":[[10,20],[7,24]]}}",
        source.active_page
    );
    let mut calls = 0;
    let outcome=run_with_provider(ChatConnection::codex(),"Measure native points".into(),vec![],snapshot(source,1),&Arc::new(AtomicBool::new(false)),|_,input,scope| {
        calls+=1;
        assert!(!scope.names().iter().any(|name|name=="workspace"));
        Ok(match calls {
            1=>reply(json!({"message":"","actions":[],"read":{"family":"capabilities","query":"measurements","offset":0,"limit":100}})),
            2=>{
                assert!(input.contains("two_points"));
                assert!(scope.names().iter().any(|name|name=="measurements"));
                reply(json!({"message":"","actions":[],"read":{"family":"workspace","query":query,"offset":0,"limit":100}}))
            },
            3=>{
                assert!(input.contains("\"distance_mm\":5.0"));
                assert!(input.contains("\"dx_mm\":-3.0"));
                reply(json!({"message":"5 mm; dx -3 mm; dy 4 mm","actions":[],"read":null}))
            },
            _=>panic!("Unexpected read exchange"),
        })
    }).unwrap();
    assert_eq!(calls, 3);
    assert!(outcome.prepared.is_none());
}

#[test]
fn layer_visibility_publication_prunes_only_hidden_selection_and_keeps_programs() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = crate::assistant::application::layer_state_tests::fixture();
    let before = app.doc.clone();
    let target = before
        .layers
        .iter()
        .find(|l| l.name == "Program target")
        .unwrap()
        .id;
    let selected = before
        .objects
        .iter()
        .find(|o| o.layer_id == target)
        .unwrap()
        .id;
    let peer = before
        .objects
        .iter()
        .find(|o| o.layer_id != target)
        .unwrap()
        .id;
    app.selection = [selected, peer].into_iter().collect();
    app.selected = Some(selected);
    let mut proposed = before.clone();
    proposed.set_layer_visibility(target, false).unwrap();
    assert!(app
        .publish_assistant_document(proposed.clone(), None)
        .unwrap());
    assert_eq!(app.selection, [peer].into_iter().collect());
    assert_eq!(app.selected, None);
    assert_eq!(app.doc, proposed);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    assert_eq!(app.doc, proposed);
}
