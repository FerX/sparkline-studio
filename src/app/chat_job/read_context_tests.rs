//! Real-provider source observation and longer-context checks on synthetic data.
use super::*;
use crate::assistant::chat::{ChatMessage, ChatRole};
use crate::document::{Geometry, ReferenceLabel, ReferencePolyline, ReferenceSheet};
use serde_json::{json, Value};
use std::path::PathBuf;

fn fixture() -> (Document, u64, u64) {
    let mut document = Document::default();
    document.pages[0].origin = [1000., 2000.];
    let target = document.add(
        "Referenced rectangle",
        Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let peer = document.add(
        "Selected ellipse",
        Geometry::Ellipse,
        [100., 100.],
        [10., 15.],
    );
    document.reference_sheets.push(ReferenceSheet {
        id: "assembly-notes-400".into(),
        owner_id: "synthetic-source-owner".into(),
        name: "Assembly notes".into(),
        size_mm: [100., 80.],
        polylines: vec![ReferencePolyline {
            points: vec![[12.125, 9.5], [9.125, 13.5], [50., 60.]],
            color: [10, 20, 30],
            width_mm: 0.125,
        }],
        labels: vec![
            ReferenceLabel {
                position: [10., 10.],
                text: "Panel 7 — oak veneer 2.35 mm · batch QV-731".into(),
                height_mm: 2.,
                color: [30, 40, 50],
            },
            ReferenceLabel {
                position: [10., 20.],
                text: "Assembly key BK-904 · slot 6.25 mm".into(),
                height_mm: 2.,
                color: [30, 40, 50],
            },
        ],
    });
    document.validate().unwrap();
    (document, target, peer)
}

fn snapshot(document: Document, revision: u64, target: u64, peer: u64) -> ChatSnapshot {
    let references = vec![crate::assistant::references::Reference::capture(
        &document,
        11,
        revision,
        1,
        &[target],
    )
    .unwrap()];
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        references,
        preparation: Default::default(),
        materials: Default::default(),
        document,
        revision,
        selected: vec![peer],
        epoch: 11,
        invocation: 1,
        symbol_cache: None,
        images: Default::default(),
        attachments: Default::default(),
    }
}

fn history(language: &str) -> Vec<ChatMessage> {
    (0..40).map(|index| {
        let mut text=if language=="it" {format!("Note di catalogo archiviate, gruppo {index}. Questi sono appunti, senza modifiche al disegno.\n")}
            else {format!("Archived catalog notes, group {index}. These are notes only; no drawing changes.\n")};
        for record in 0..18 {
            text.push_str(&format!("Material record M-{index:02}-{record:02}: sample width {} mm, height {} mm, stock code S-{}-{}, reviewed drawing note N-{}.\n",15+record,30+index,index*19+record,record*23+index,index*100+record));
        }
        if index==0 {text.push_str("Project identifier: PROJECT-Q7M4. Retain this exact identifier in the final report. @ref1 is the rectangle; later selection changes do not replace this reference.\n");}
        if index==39 {text.push_str("Final report tag: FINISH-T2V8. Retain this exact tag alongside the project identifier.\n");}
        ChatMessage {role:if index%2==0 {ChatRole::User}else{ChatRole::Assistant},text}
    }).collect()
}

fn prompt(kind: &str, language: &str) -> &'static str {
    match (kind,language) {
        ("points","it")=>"Usa la misura nativa del documento sulla pagina attuale: da (10,20) mm a (7,24) mm. Riporta distanza e spostamenti firmati X e Y nelle coordinate della pagina. Non modificare nulla.",
        ("points",_)=>"Use native document measurement on the current Page: from (10,20) mm to (7,24) mm. Report distance and signed X and Y deltas in Page coordinates. Do not change anything.",
        ("sheet","it")=>"Leggi la scheda di riferimento non lavorabile chiamata Assembly notes: dimmi le sue dimensioni e tutte le note testuali, compresi codici e misure. Non modificare o importare nulla.",
        ("sheet",_)=>"Read the non-processing reference sheet named Assembly notes: tell me its dimensions and all text notes, including codes and measurements. Do not modify or import anything.",
        ("long_reference","it")=>"Sposta @ref1 di 4 mm a destra. Lascia intatta l'ellisse attualmente selezionata e tutto il resto. Nel rapporto finale riporta esattamente l'identificativo del progetto all'inizio della conversazione e il tag del rapporto alla fine degli appunti.",
        ("long_reference",_)=>"Move @ref1 4 mm right. Leave the currently selected ellipse and everything else unchanged. In the final report include the exact project identifier from the beginning of the conversation and the final report tag at the end of the notes.",
        _=>unreachable!(),
    }
}

fn answer_matches(kind: &str, answer: &str) -> bool {
    let answer = answer.replace(',', ".").replace('−', "-").to_lowercase();
    match kind {
        "points" => ["5", "-3", "4"].iter().all(|part| answer.contains(part)),
        "sheet" => {
            ["100", "80", "2.35", "qv-731", "bk-904", "6.25"]
                .iter()
                .all(|part| answer.contains(part))
                && (answer.contains("panel 7") || answer.contains("pannello 7"))
        }
        "long_reference" => answer.contains("project-q7m4") && answer.contains("finish-t2v8"),
        _ => false,
    }
}

#[test]
fn read_context_fixtures_have_independent_oracles_and_supported_complete_history() {
    let (document, target, peer) = fixture();
    assert_ne!(target, peer);
    for language in ["it", "en"] {
        let history = history(language);
        let bytes = history
            .iter()
            .map(|message| message.text.len())
            .sum::<usize>();
        assert!(bytes > 80_000 && bytes < crate::assistant::chat::MAX_TRANSCRIPT_BYTES);
        crate::assistant::chat::validate_turn(prompt("long_reference", language), &history)
            .unwrap();
        assert!(!prompt("sheet", language).contains("QV-731"));
        assert!(!prompt("sheet", language).contains("2.35"));
        let state = snapshot(document.clone(), 42, target, peer);
        assert_eq!(state.references[0].object_ids, vec![target]);
        assert_eq!(state.selected, vec![peer]);
    }
    let actual = crate::measurement::measure_two_points(
        kurbo::Point::new(10., 20.),
        kurbo::Point::new(7., 24.),
    )
    .unwrap();
    assert_eq!(
        [actual.dx_mm, actual.dy_mm, actual.distance_mm],
        [-3., 4., 5.]
    );
}

#[test]
#[ignore = "Explicit real Codex IT/EN source-read and longer-context qualification"]
fn real_codex_reads_sources_and_retains_long_conversation_references() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let root = PathBuf::from(
        std::env::var_os("SPARKLINE_AI_READ_CONTEXT_DIR")
            .expect("Fresh evidence directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    let filter = std::env::var("SPARKLINE_AI_READ_CONTEXT_CASES")
        .unwrap_or_else(|_| "points,sheet,long_reference".into());
    assert!(filter
        .split(',')
        .all(|kind| matches!(kind, "points" | "sheet" | "long_reference")));
    let mut summaries = Vec::new();
    let mut failures = Vec::new();
    for kind in ["points", "sheet", "long_reference"] {
        if !filter.split(',').any(|selected| selected == kind) {
            continue;
        }
        for language in ["it", "en"] {
            let label = format!("{kind}-{language}");
            let dir = root.join(&label);
            std::fs::create_dir(&dir).unwrap();
            let ctx = eframe::egui::Context::default();
            let mut app = crate::app::Studio::initialize(&ctx, false, None);
            let (original, target, peer) = fixture();
            app.doc = original.clone();
            app.saved = original.clone();
            app.preferences_path = dir.join("settings.json");
            let history = if kind == "long_reference" {
                history(language)
            } else {
                vec![]
            };
            let history_bytes = history
                .iter()
                .map(|message| message.text.len())
                .sum::<usize>();
            let expected_history = serde_json::to_value(&history).unwrap();
            let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
            let initial_snapshot = snapshot(original.clone(), app.revision, target, peer);
            let retained_references = initial_snapshot.references.clone();
            let turn = ChatTurn {
                task: Default::default(),
                usage: usage.clone(),
                prompt: prompt(kind, language).into(),
                history,
                snapshot: initial_snapshot,
                completed: vec![],
            };
            let peer_source = original
                .objects
                .iter()
                .find(|object| object.id == peer)
                .unwrap()
                .clone();
            let mut commits = 0;
            let mut commit = |outcome: ChatOutcome| {
                let Some(PreparedDirect::Document {
                    document,
                    selection,
                    ..
                }) = outcome.prepared
                else {
                    return Err("This fixture admits document proposals only".into());
                };
                if kind != "long_reference" && *document != original {
                    return Err("Read-only request attempted document changes".into());
                }
                if !document.objects.contains(&peer_source) {
                    return Err("Referenced edit changed the unrelated selected peer".into());
                }
                let revision = app.revision;
                app.publish_assistant_document(*document, selection)?;
                commits += usize::from(app.revision != revision);
                let mut next = snapshot(app.doc.clone(), app.revision, target, peer);
                next.references = retained_references.clone();
                next.selected = app.selected_ids();
                Ok(ChatHostReceipt {
                    file_result: None,
                    snapshot: next,
                    changed: app.revision != revision,
                })
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let started = Instant::now();
            let mut trace = Vec::new();
            let result = run_exchange(
                ChatConnection::codex(),
                turn,
                &cancel,
                |connection, input, scope| {
                    let base = serde_json::Deserializer::from_str(input)
                        .into_iter::<Value>()
                        .next()
                        .ok_or("Missing base context")?
                        .map_err(|_| "Invalid base context")?;
                    if base["history"] != expected_history {
                        return Err(
                            "Conversation history was changed or pruned before provider input"
                                .into(),
                        );
                    }
                    let index = trace.len() + 1;
                    std::fs::write(dir.join(format!("input-{index}.json.txt")), input)
                        .map_err(|_| "Could not retain synthetic input")?;
                    let reply = crate::assistant::chat_transport::generate_scoped(
                        connection, input, None, &cancel, scope,
                    )?;
                    trace.push(
                        json!({"input_bytes":input.len(),"families":scope.names(),"reply":reply}),
                    );
                    Ok(reply)
                },
                Some(&mut commit),
            );
            let elapsed = started.elapsed().as_secs_f64();
            let answer = result
                .as_ref()
                .map(|outcome| outcome.reply.message.clone())
                .unwrap_or_default();
            let expected = if kind == "long_reference" {
                crate::commands::propose(
                    &original,
                    &[target],
                    crate::commands::ArtworkCommand::Translate { delta: [4., 0.] },
                )
                .unwrap()
                .document
            } else {
                original.clone()
            };
            let final_document = app.doc.clone();
            let undo_count = app.history.undo.len();
            for _ in 0..undo_count {
                app.undo_action();
            }
            let exact_undo = app.doc == original;
            for _ in 0..undo_count {
                app.redo_action();
            }
            let exact_redo = app.doc == final_document;
            let native_point_read = trace.iter().any(|entry| {
                entry["reply"]["read"]["family"] == "workspace"
                    && entry["reply"]["read"]["query"]
                        .as_str()
                        .is_some_and(|query| query.starts_with("points:"))
            });
            let native_sheet_read = trace.iter().any(|entry| {
                entry["reply"]["read"]["family"] == "workspace"
                    && entry["reply"]["read"]["query"]
                        .as_str()
                        .is_some_and(|query| query.starts_with("reference_sheet:"))
            });
            let passed = result.is_ok()
                && final_document == expected
                && answer_matches(kind, &answer)
                && exact_undo
                && exact_redo
                && commits == usize::from(kind == "long_reference")
                && undo_count == commits;
            let usage = usage.lock().unwrap();
            let record = json!({"case":label,"prompt":prompt(kind,language),"passed":passed,"answer":answer,"error":result.err(),"history_messages":expected_history.as_array().unwrap().len(),"history_bytes":history_bytes,"all_complete_inputs_retained":true,"elapsed_seconds":elapsed,"requests":usage.requests.len(),"reported_usage":usage.totals(),"usage":*usage,"document":final_document,"exact_undo":exact_undo,"exact_redo":exact_redo,"undo_entries":undo_count,"native_point_read_observed":native_point_read,"native_sheet_read_observed":native_sheet_read,"trace":trace,"native_rendered":false});
            std::fs::write(
                dir.join("result.json"),
                serde_json::to_vec_pretty(&record).unwrap(),
            )
            .unwrap();
            println!("read/context {label} passed={passed} requests={} elapsed={elapsed:.1}s history_bytes={history_bytes}",usage.requests.len());
            summaries.push(json!({"case":label,"passed":passed}));
            if !passed {
                failures.push(label);
            }
        }
    }
    std::fs::write(root.join("summary.json"),serde_json::to_vec_pretty(&json!({"cases":summaries,"failures":failures,"unlimited_context_qualified":false,"all_families_qualified":false})).unwrap()).unwrap();
    assert!(failures.is_empty(), "Read/context failures: {failures:?}");
}

#[test]
#[ignore = "Explicit synthetic source-read native fixture preparation"]
fn prepare_native_source_read_fixture() {
    let root = PathBuf::from(
        std::env::var_os("SPARKLINE_AI_NATIVE_READ_DIR")
            .expect("Fresh synthetic fixture directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    let mode = std::env::var("SPARKLINE_AI_NATIVE_READ_KIND").unwrap();
    assert!(matches!(mode.as_str(), "points" | "sheet"));
    let (document, _, _) = fixture();
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&document, &root.join("fixture.spark"), None, &cancel).unwrap();
    let read = |query: String| {
        json!({"message":"","actions":[],"operations":[],"read":{"family":"workspace","query":query,"offset":0,"limit":100}}).to_string()
    };
    let point_query = format!(
        "points:{{\"page_id\":{},\"points_mm\":[[10,20],[7,24]]}}",
        document.active_page
    );
    let first = read(if mode == "points" {
        point_query
    } else {
        "reference_sheets".into()
    });
    let second = read("reference_sheet:assembly-notes-400".into());
    let done=json!({"message":if mode=="points" {"Native measurement: distance 5 mm, dx -3 mm, dy 4 mm."}else{"Assembly notes: 100 × 80 mm. Panel 7 — oak veneer 2.35 mm · batch QV-731. Assembly key BK-904 · slot 6.25 mm."},"actions":[],"operations":[],"read":null}).to_string();
    let mut profile = ChatConnection::codex();
    profile.id = "native-read-fixture".into();
    profile.name = "Native read integration fixture".into();
    profile.kind = crate::assistant::chat::ConnectionKind::CustomCli;
    profile.executable = "/bin/sh".into();
    let script = if mode == "points" {
        r#"input=$(cat); case "$input" in *'Host scene result:'*) printf '%s' "$3";; *) printf '%s' "$1";; esac"#
    } else {
        r#"input=$(cat); case "$input" in *'QV-731'*) printf '%s' "$3";; *'Host scene result:'*) printf '%s' "$2";; *) printf '%s' "$1";; esac"#
    };
    profile.arguments = vec![
        "-c".into(),
        script.into(),
        "native-read-fixture".into(),
        first,
        second,
        done,
    ];
    let mut preferences = crate::preferences::Preferences::default();
    preferences.assistant.chat.default_connection_id = profile.id.clone();
    preferences.assistant.chat.connections = vec![profile, ChatConnection::codex()];
    crate::preferences::save_preferences_atomic(&root.join("settings.json"), &preferences).unwrap();
    std::fs::write(
        root.join("expected.json"),
        serde_json::to_vec_pretty(&document).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("prompt.txt"), prompt(&mode, "en")).unwrap();
}
