//! Real-provider intent checks. These qualify outcomes, not a prescribed tool route.
use super::*;
use crate::{
    assistant::chat::ChatConnection,
    document::{ContentSource, Document, Geometry},
};
use std::{
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

mod expanded;
mod remaining;

struct Case {
    name: &'static str,
    prompts: [&'static str; 2],
    verify: fn(&Document, &Document) -> bool,
}
fn fixture_document(case: &str) -> (Document, u64, u64, Option<u64>) {
    if matches!(case, "native_actions" | "layer_state") {
        let f = crate::assistant::application::completion_tests::fixture();
        return (f.document, f.workpiece, f.peer, None);
    }

    if matches!(
        case,
        "centerline_trace" | "color_fill_trace" | "color_outline_trace"
    ) {
        let (document, selected) =
            crate::commands::image_trace::modes_tests::fixture(case != "centerline_trace");
        let peer = document.objects[1].id;
        return (document, selected, peer, None);
    }
    let mut document = Document::default();
    let selected = document.add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 40.]);
    let peer = document.add(
        "Preserved peer",
        Geometry::Ellipse,
        [100., 100.],
        [10., 15.],
    );
    if case == "native_qr" {
        document
            .add_layer(
                "Fill",
                [30, 40, 50],
                crate::document::LayerMode::Fill,
                1000.,
                20.,
            )
            .unwrap();
    }
    let other = if case == "native_nesting" {
        document.objects[0].size = [20., 10.];
        Some(document.add("Second part", Geometry::Rectangle, [70., 60.], [15., 10.]))
    } else if case == "join_paths" {
        document.objects[0].geometry = Geometry::Path {
            ops: vec![
                crate::document::Op::M([0., 0.]),
                crate::document::Op::L([1., 0.]),
            ],
        };
        document.objects[0].size = [30., 1.];
        Some(document.add(
            "Continuation",
            Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0., 0.]),
                    crate::document::Op::L([1., 0.]),
                ],
            },
            [40., 20.],
            [15., 1.],
        ))
    } else {
        None
    };
    (document, selected, peer, other)
}
fn native_trace_operation(
    document: &Document,
    mode: &str,
) -> crate::assistant::application::ApplicationStep {
    use crate::assistant::application::{ApplicationStep, EntityRef};
    if mode == "centerline_trace" {
        ApplicationStep::TraceImageCenterline {
            object: EntityRef::Id(document.objects[0].id),
            layer: None,
            settings: crate::image_tools::CenterlineSettings::default(),
            keep_isolated_marks: true,
        }
    } else {
        ApplicationStep::TraceImageColors {
            object: EntityRef::Id(document.objects[0].id),
            settings: crate::image_tools::ColorRegionSettings {
                palette: crate::image_tools::ReviewedPalette {
                    colors: vec![[255, 0, 0], [0, 0, 255]],
                    included: vec![true, true],
                    alpha_cutoff: 1,
                },
                output: if mode == "color_fill_trace" {
                    crate::image_tools::ColorOutput::FillRegions
                } else {
                    crate::image_tools::ColorOutput::UniqueSharedOutlines
                },
            },
            layer_mappings: vec![None, None],
        }
    }
}
fn native_trace_outcome(before: &Document, after: &Document, mode: &str) -> bool {
    let Ok(proposal) = crate::assistant::application::prepare(
        before,
        &[native_trace_operation(before, mode)],
        &AtomicBool::new(false),
        None,
    ) else {
        return false;
    };
    let mut expected = proposal.document;
    if mode != "color_fill_trace" {
        return expected == *after;
    }
    if expected.objects.len() != after.objects.len() {
        return false;
    }
    for source in expected.objects.iter().skip(before.objects.len()) {
        let Some(actual) = after
            .objects
            .iter()
            .skip(before.objects.len())
            .find(|o| o.color == source.color)
        else {
            return false;
        };
        let mut source = source.clone();
        source.id = actual.id;
        source.name = actual.name.clone();
        if source != *actual {
            return false;
        }
    }
    // Palette ordering/names are not prescribed by the user; all existing metadata,
    // native geometry/style/policy and the exact resource/identity set still are.
    expected.objects = after.objects.clone();
    expected == *after
}
fn cases() -> Vec<Case> {
    let mut cases = vec![
        Case {name:"centerline_trace",prompts:["Vettorizza in un solo passaggio l'immagine selezionata con la modalità nativa linea centrale. Conserva tutti i punti isolati come riferimenti non lavorabili, l'immagine originale e gli altri oggetti. Lascia i risultati non assegnati alla lavorazione.","Vectorize the selected image in one step using native centerline tracing. Preserve all isolated marks as non-processing references, the original image and other objects. Leave outputs unassigned for processing."],verify:|before,after|native_trace_outcome(before,after,"centerline_trace")},
        Case {name:"color_fill_trace",prompts:["Vettorizza in un solo passaggio l'immagine selezionata in regioni di colore native, conservando esattamente i colori presenti e i fori. Mantieni l'immagine originale e gli altri oggetti, senza assegnare lavorazioni.","Vectorize the selected image in one step into native color regions, retaining its exact existing colors and holes. Preserve the original image and other objects, without processing assignments."],verify:|before,after|native_trace_outcome(before,after,"color_fill_trace")},
        Case {name:"color_outline_trace",prompts:["Vettorizza in un solo passaggio l'immagine selezionata con i contorni condivisi unici delle regioni di colore native. I confini tra colori adiacenti devono comparire una volta sola. Conserva originale e altri oggetti, senza assegnare lavorazioni.","Vectorize the selected image in one step using unique shared outlines of native color regions. Boundaries between adjacent colors must appear only once. Preserve the original and other objects, without processing assignments."],verify:|before,after|native_trace_outcome(before,after,"color_outline_trace")},
        Case {
            name:"job_optimization",
            prompts:["Attiva l'ottimizzazione dei percorsi del lavoro attuale e mantieni raggruppati gli oggetti dei gruppi. Lascia invariate tutte le altre opzioni e il disegno. Non avviare la macchina.",
                     "Enable path optimization for the current Job and keep grouped objects together. Leave every other option and the drawing unchanged. Do not operate the machine."],
            verify:|before,after| {
                let mut expected=before.clone();
                let settings=crate::path_optimization::OptimizationSettings{enabled:true,by_group:true,..Default::default()};
                expected.jobs.iter_mut().find(|job|job.id==before.active_job).unwrap().optimization=Some(crate::path_optimization::OptimizationProfile::new(settings).unwrap());
                expected==*after
            },
        },
        Case {
            name: "relative_move",
            prompts: ["Sposta il rettangolo selezionato di 4 mm a destra e 2 mm in basso.",
                      "Move the selected rectangle 4 mm right and 2 mm down."],
            verify: |before, after| crate::commands::propose(before, &[before.objects[0].id],
                crate::commands::ArtworkCommand::Translate { delta: [4., 2.] })
                .is_ok_and(|proposal| proposal.document==*after),
        },
        Case {
            name: "new_page",
            prompts: ["Aggiungi una pagina chiamata Clock di 500 per 500 mm nel lavoro attuale e rendila attiva. Lascia gli oggetti dove sono.",
                      "Add a page named Clock, 500 by 500 mm, to the current Job and make it active. Leave the objects where they are."],
            verify: |before, after| after.objects == before.objects
                && after.pages.len()==before.pages.len()+1
                && after.pages.iter().any(|p| p.name=="Clock" && p.size==[500.,500.] && p.id==after.active_page && p.job_id==before.active_job),
        },
        Case {
            name: "editable_text",
            prompts: ["Aggiungi il testo CIAO alto 10 mm. Mantienilo modificabile e lascia intatti gli altri oggetti.",
                      "Add the text CIAO, 10 mm high. Keep it editable and leave the other objects unchanged."],
            verify: |before, after| after.objects.len()==before.objects.len()+1
                && after.objects.iter().any(|o| matches!(&o.content_source, Some(ContentSource::Text(t)) if t.content=="CIAO" && (t.height_mm-10.).abs()<1e-7)),
        },
        Case {
            name: "builtin_symbol",
            prompts: ["Inserisci dalla libreria una stella a cinque punte larga 20 mm. Non modificare gli oggetti esistenti.",
                      "Insert a five-point star from the symbol library, 20 mm wide. Do not modify existing objects."],
            verify: |before, after| after.objects.len()==before.objects.len()+1
                && after.objects.iter().any(|o| matches!(&o.content_source, Some(ContentSource::Symbol(symbol)) if symbol.id=="sparkline:star") && (o.bounds().width()-20.).abs()<1e-5),
        },
        Case {
            name: "manual_bridges",
            prompts: ["Metti due ponticelli manuali sul rettangolo selezionato: uno al centro del lato superiore e uno al centro del lato inferiore. Non cambiare la geometria.",
                      "Put two manual bridge anchors on the selected rectangle: one at the middle of its top edge and one at the middle of its bottom edge. Keep its geometry unchanged."],
            verify: |before, after| {
                let mut expected=before.clone();
                expected.objects[0].manual_bridge_anchors=vec![[25.,20.],[25.,60.]];
                expected==*after
            },
        },
        Case {
            name: "join_paths",
            prompts: ["Unisci i due tracciati aperti selezionati in un unico tracciato continuo, mantenendo la forma e lasciando intatta l'ellisse.",
                      "Join the two selected open paths into one continuous path, preserving their shape and leaving the ellipse unchanged."],
            verify: |before, after| {
                let cancel=AtomicBool::new(false);
                let id=before.objects[0].id; let other=before.objects[2].id;
                let target=crate::commands::node_editing::snapshot(before,id,&cancel).unwrap();
                let reference=crate::commands::node_editing::snapshot(before,other,&cancel).unwrap();
                crate::commands::path_editing::edit(before,id,&target.version,
                    crate::commands::path_editing::AdoptionOptions::default(),
                    &crate::commands::path_editing::Edit::Join { others:vec![crate::commands::path_editing::SourceRef {
                        object_id:other,node_version:reference.version }] },0.001,&cancel)
                    .is_ok_and(|proposal|proposal.document==*after)
            },
        },
        Case {
            name:"document_snap",
            prompts:["Attiva lo snap del documento e l'aggancio alla griglia con passo di 2 mm. Lascia invariati il disegno e tutte le altre impostazioni.",
                     "Enable document snapping and grid snapping with a 2 mm grid step. Leave the drawing and every other setting unchanged."],
            verify:|before,after| {let mut expected=before.clone();expected.snapping.enabled=true;expected.snapping.grid=true;expected.snapping.grid_step_mm=2.;expected==*after},
        },
        Case {
            name:"native_calibration",
            prompts:["Genera un test nativo di incisione con tre campioni in una riga: potenze 20, 40 e 60 percento, velocità fissa 1000 mm/min, pagina 150 per 100 mm. Non modificare gli oggetti esistenti e non azionare la macchina.",
                     "Generate a native engraving test with three samples in one row: power 20, 40 and 60 percent, fixed speed 1000 mm/min, page 150 by 100 mm. Do not modify existing objects or operate the machine."],
            verify:|before,after| {
                if after.jobs.len()!=before.jobs.len()+1 || after.groups.is_empty() {return false;}
                let Ok(saved)=crate::commands::calibration::ownership::resolve_with_cancel(after,after.groups[0].id,&AtomicBool::new(false)) else {return false;};
                saved.stored.config.kind==crate::calibration::CalibrationKind::Engrave
                    && saved.stored.config.horizontal.parameter==crate::calibration::AxisParameter::Power
                    && saved.stored.config.horizontal.values==vec![20.,40.,60.]
                    && saved.stored.config.vertical.as_ref().is_none_or(|axis|axis.values.len()==1)
                    && ["R1C1","R1C2","R1C3"].iter().all(|id|saved.stored.recipe_for_cell(id).is_ok_and(|recipe|recipe.speed_mm_min==1000.))
                    && saved.page_size_mm==[150.,100.] && saved.stored.results.is_empty()
                    && before.snapping==after.snapping
            },
        },
    ];
    cases.extend(expanded::cases());
    cases
}

#[test]
#[ignore = "Explicit real Codex bilingual semantic corpus on fresh synthetic fixtures"]
fn real_codex_bilingual_outcomes_and_exact_history() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let root = PathBuf::from(
        std::env::var_os("SPARKLINE_AI_CORPUS_DIR")
            .expect("Explicit fresh corpus evidence directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        std::fs::read_dir(&root).unwrap().next().is_none(),
        "Use a fresh evidence directory"
    );
    let mut failures = Vec::new();
    let mut completed = 0;
    let selected_cases = std::env::var("SPARKLINE_AI_CORPUS_CASES").ok();
    if let Some(filter) = &selected_cases {
        assert!(
            filter
                .split(',')
                .all(|name| cases().iter().any(|case| case.name == name)),
            "Unknown corpus case"
        );
    }
    for case in cases() {
        if selected_cases
            .as_ref()
            .is_some_and(|filter| !filter.split(',').any(|name| name == case.name))
        {
            continue;
        }
        for (language, prompt) in ["it", "en"].into_iter().zip(case.prompts) {
            let label = format!("{}-{language}", case.name);
            let dir = root.join(&label);
            std::fs::create_dir(&dir).unwrap();
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences = crate::preferences::Preferences::default();
            app.preferences_path = dir.join("settings.json");
            let (document, selected, peer, other) = fixture_document(case.name);
            app.doc = document;
            app.select_single(Some(selected));
            if let Some(other) = other {
                app.selection.insert(other);
            }
            app.saved = app.doc.clone();
            let baseline = app.doc.clone();
            let profile = ChatConnection::codex();
            app.preferences.assistant.chat.connections = vec![profile.clone()];
            app.preferences.assistant.chat.persist_history = false;
            app.preferences.assistant.chat.persist_recovery = false;
            app.chat.connection_id = profile.id;
            app.chat.conversations[0].disclosure = true;
            app.chat.conversations[0].draft = prompt.into();
            let started = Instant::now();
            app.send_chat(&ctx);
            let mut timed_out = false;
            while app.chat.job.is_some() || app.chat.pending_deletion.is_some() {
                app.poll_chat(&ctx);
                if started.elapsed() > Duration::from_secs(330) {
                    timed_out = true;
                    app.chat.job = None;
                    break;
                }
                // These cases authorize document edits only and require no external review.
                if app.chat.pending_deletion.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            let final_document = app.doc.clone();
            let outcome = !timed_out
                && app.chat.error.is_none()
                && app.chat.pending_deletion.is_none()
                && (case.verify)(&baseline, &final_document)
                && baseline
                    .jobs
                    .iter()
                    .filter(|job| {
                        !matches!(case.name, "job_optimization" | "layer_state")
                            || job.id != baseline.active_job
                    })
                    .all(|job| final_document.jobs.contains(job))
                && baseline
                    .layers
                    .iter()
                    .filter(|layer| {
                        !matches!(case.name, "native_actions" | "layer_state")
                            || layer.name != "Program target"
                    })
                    .all(|layer| final_document.layers.contains(layer))
                && baseline
                    .groups
                    .iter()
                    .all(|group| final_document.groups.contains(group))
                && (matches!(case.name, "new_page" | "native_calibration" | "native_box")
                    || baseline.pages == final_document.pages)
                && baseline
                    .objects
                    .iter()
                    .filter(|o| {
                        o.id == peer
                            || !matches!(
                                case.name,
                                "relative_move"
                                    | "manual_bridges"
                                    | "join_paths"
                                    | "editable_effect"
                                    | "native_nesting"
                                    | "native_actions"
                            )
                    })
                    .all(|o| final_document.objects.iter().any(|a| a == o));
            let count = app.history.undo.len();
            for _ in 0..count {
                app.undo_action();
            }
            let exact_undo = app.doc == baseline;
            for _ in 0..count {
                app.redo_action();
            }
            let exact_redo = app.doc == final_document;
            let usage = &app.chat.conversations[0].usage;
            let passed = outcome
                && exact_undo
                && exact_redo
                && if matches!(
                    case.name,
                    "centerline_trace"
                        | "color_fill_trace"
                        | "color_outline_trace"
                        | "native_actions"
                        | "layer_state"
                ) {
                    count == 1
                } else {
                    count > 0
                };
            let result = serde_json::json!({"case":label,"prompt":prompt,"passed":passed,
                "semantic_outcome":outcome,"exact_undo":exact_undo,"exact_redo":exact_redo,
                "undo_entries":count,"elapsed_seconds":started.elapsed().as_secs_f64(),
                "requests":usage.requests.len(),"reported_usage":usage.totals(),"usage":usage,
                "error":app.chat.error,"timed_out":timed_out,"document":final_document,
                "messages":app.chat.conversations[0].messages,"native_rendered":false});
            std::fs::write(
                dir.join("result.json"),
                serde_json::to_vec_pretty(&result).unwrap(),
            )
            .unwrap();
            println!(
                "corpus {label} passed={passed} requests={} elapsed={:.1}s",
                usage.requests.len(),
                started.elapsed().as_secs_f64()
            );
            completed += 1;
            if !passed {
                failures.push(label);
            }
        }
    }
    std::fs::write(
        root.join("summary.json"),
        serde_json::to_vec_pretty(
            &serde_json::json!({"cases":completed,"failures":failures,"all_families_qualified":false}),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        failures.is_empty(),
        "Semantic corpus failures: {failures:?}"
    );
}

#[test]
#[ignore = "Explicit synthetic native path adapter fixture; no live provider"]
fn prepare_native_path_adapter_fixture() {
    let root = PathBuf::from(
        std::env::var_os("SPARKLINE_AI_PATH_FIXTURE_DIR")
            .expect("Explicit fresh fixture directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        std::fs::read_dir(&root).unwrap().next().is_none(),
        "Use a fresh synthetic fixture directory"
    );
    let mode = std::env::var("SPARKLINE_AI_PATH_FIXTURE_KIND").unwrap();
    assert!(matches!(
        mode.as_str(),
        "manual_bridges"
            | "join_paths"
            | "document_snap"
            | "native_calibration"
            | "job_optimization"
            | "centerline_trace"
            | "color_fill_trace"
            | "color_outline_trace"
    ));
    let (document, id, _peer, other) = fixture_document(&mode);
    let cancel = AtomicBool::new(false);
    let operation = match mode.as_str() {
        "centerline_trace" | "color_fill_trace" | "color_outline_trace" => {
            native_trace_operation(&document, &mode)
        }
        "job_optimization" => {
            let settings = crate::path_optimization::OptimizationSettings {
                enabled: true,
                by_group: true,
                ..Default::default()
            };
            crate::assistant::application::ApplicationStep::Workspace {
                command: crate::assistant::direct::WorkspaceCommand::SetOptimization {
                    job_id: document.active_job,
                    settings_sha256: crate::commands::optimization::fingerprint(
                        &document,
                        document.active_job,
                    )
                    .unwrap(),
                    settings_json: serde_json::to_string(&settings).unwrap(),
                },
            }
        }
        "document_snap" => {
            let mut settings = document.snapping.clone();
            settings.enabled = true;
            settings.grid = true;
            settings.grid_step_mm = 2.;
            crate::assistant::application::ApplicationStep::Workspace {
                command: crate::assistant::direct::WorkspaceCommand::SetSnapping {
                    settings_sha256: crate::commands::snapping::fingerprint(&document.snapping)
                        .unwrap(),
                    settings_json: serde_json::to_string(&settings).unwrap(),
                },
            }
        }
        "native_calibration" => {
            let mut config = crate::calibration::CalibrationConfig::default();
            config.horizontal.values = vec![20., 40., 60.];
            config.vertical = None;
            config.fixed_recipe.speed_mm_min = 1000.;
            config.output_language = crate::calibration::OutputLanguage::Italian;
            crate::assistant::application::ApplicationStep::GenerateCalibration {
                request: crate::commands::calibration::Request {
                    config_json: serde_json::to_string(&config).unwrap(),
                    page_size_mm: [150., 100.],
                    margin_mm: crate::calibration::DEFAULT_MARGIN_MM,
                    replace_group: None,
                    publication_sha256: None,
                },
            }
        }
        _ => {
            let version = crate::commands::node_editing::snapshot(&document, id, &cancel)
                .unwrap()
                .version;
            let edit = if let Some(other) = other {
                crate::commands::path_editing::Edit::Join {
                    others: vec![crate::commands::path_editing::SourceRef {
                        object_id: other,
                        node_version: crate::commands::node_editing::snapshot(
                            &document, other, &cancel,
                        )
                        .unwrap()
                        .version,
                    }],
                }
            } else {
                crate::commands::path_editing::Edit::SetManualBridges {
                    anchors_mm: vec![[25., 20.], [25., 60.]],
                }
            };
            crate::assistant::application::ApplicationStep::EditPath {
                object: crate::assistant::application::EntityRef::Id(id),
                node_version: version,
                convert_to_contours: false,
                clear_manual_bridges: false,
                tolerance_mm: 0.001,
                edit,
            }
        }
    };
    let expected = crate::assistant::application::prepare(
        &document,
        std::slice::from_ref(&operation),
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let read=serde_json::json!({"message":"Inspect native application capabilities","actions":[],"read":{"family":"capabilities","query":if mode=="document_snap" || mode=="job_optimization" {"workspace"} else if mode=="native_calibration" {"calibration"} else if matches!(mode.as_str(),"centerline_trace"|"color_fill_trace"|"color_outline_trace") {"images"} else {"geometry"},"offset":0,"limit":100}}).to_string();
    let apply=serde_json::json!({"message":"Apply the native application operation","actions":[],"read":null,"operations":[operation]}).to_string();
    let done =
        serde_json::json!({"message":"Native application operation completed","actions":[],"read":null})
            .to_string();
    let mut profile = ChatConnection::codex();
    profile.id = "native-path-fixture".into();
    profile.name = "Native integration fixture".into();
    profile.kind = crate::assistant::chat::ConnectionKind::CustomCli;
    profile.executable = "/bin/sh".into();
    profile.arguments=vec!["-c".into(),r#"input=$(cat); case "$input" in *'Host execution receipt:'*) printf '%s' "$3";; *'Host scene result:'*) printf '%s' "$2";; *) printf '%s' "$1";; esac"#.into(),"native-path-fixture".into(),read,apply,done];
    let mut preferences = crate::preferences::Preferences::default();
    preferences.display.theme = crate::preferences::ThemePreference::Dark;
    preferences.display.language = crate::preferences::LanguagePreference::English;
    if mode == "native_calibration" {
        preferences.display.theme = crate::preferences::ThemePreference::Light;
        preferences.display.language = crate::preferences::LanguagePreference::Italian;
    }
    preferences.assistant.chat.default_connection_id = profile.id.clone();
    preferences.assistant.chat.connections = vec![profile];
    crate::preferences::save_preferences_atomic(&root.join("settings.json"), &preferences).unwrap();
    crate::project_storage::save(&document, &root.join("fixture.spark"), None, &cancel).unwrap();
    std::fs::write(
        root.join("expected.json"),
        serde_json::to_vec_pretty(&expected).unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.join("prompt.txt"),
        cases()
            .into_iter()
            .find(|case| case.name == mode)
            .unwrap()
            .prompts[1],
    )
    .unwrap();
}
