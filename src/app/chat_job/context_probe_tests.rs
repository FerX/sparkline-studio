//! Measurement probe for the chat context study. Ignored: it writes fixture data.
use super::*;
use crate::assistant::chat::SceneRead;
use crate::document::Geometry;
use serde_json::{json, Value};

/// Three Jobs, five Pages and 465 objects, mixed rectangles and ellipses.
pub(super) fn study_document() -> (Document, Vec<(u64, String)>) {
    let mut document = Document::default();
    let mut pages = Vec::new();
    let plan: [(&str, &[(&str, usize)]); 3] = [
        ("Insegne", &[("Insegne 1", 120), ("Insegne 2", 80)]),
        ("Targhe", &[("Targhe 1", 60), ("Targhe 2", 55)]),
        ("Portachiavi", &[("Portachiavi 1", 150)]),
    ];
    let mut first = true;
    for (job_name, job_pages) in plan {
        let job = if first {
            document.jobs[0].name = job_name.into();
            first = false;
            document.jobs[0].id
        } else {
            document.add_job(job_name).unwrap()
        };
        for (index, (page_name, count)) in job_pages.iter().enumerate() {
            let page = if index == 0 {
                let page = document.pages.iter().find(|p| p.job_id == job).unwrap().id;
                document
                    .pages
                    .iter_mut()
                    .find(|p| p.id == page)
                    .unwrap()
                    .name = (*page_name).into();
                page
            } else {
                document
                    .add_page(job, page_name, [600., 400.], [700. * index as f64, 0.])
                    .unwrap()
            };
            document.set_active_page(page).unwrap();
            pages.push((page, (*page_name).to_owned()));
            for n in 0..*count {
                let circle = n % 3 == 0;
                let size = 4. + (n % 17) as f64 * 1.25;
                document.add(
                    &format!(
                        "{} {}",
                        if circle { "Cerchio" } else { "Rettangolo" },
                        n + 1
                    ),
                    if circle {
                        Geometry::Ellipse
                    } else {
                        Geometry::Rectangle
                    },
                    [(n % 20) as f64 * 28.123, (n / 20) as f64 * 31.456],
                    [size, if circle { size } else { size * 0.6 }],
                );
            }
        }
    }
    // The operator usually works on the last Job.
    document.set_active_page(pages[4].0).unwrap();
    (document, pages)
}

/// A Page with 26 letter-sized outlines named A to Z and a second Page holding
/// five copies of each, 156 objects in all.
fn letters_document() -> (Document, Vec<(u64, String)>) {
    let mut document = Document::default();
    let job = document.jobs[0].id;
    let page = document.active_page;
    let size = |index: usize| [28. + (index % 5) as f64 * 4., 40. + (index % 4) as f64 * 5.];
    for (index, letter) in ('A'..='Z').enumerate() {
        document.add(
            &letter.to_string(),
            Geometry::Rectangle,
            [
                10. + (index % 6) as f64 * 62.,
                10. + (index / 6) as f64 * 72.,
            ],
            size(index),
        );
    }
    let copies = document
        .add_page(job, "5 copie", [400., 400.], [450., 0.])
        .unwrap();
    document.set_active_page(copies).unwrap();
    for copy in 0..130usize {
        let index = copy % 26;
        document.add(
            &char::from(b'A' + index as u8).to_string(),
            Geometry::Rectangle,
            [(copy % 13) as f64 * 30., (copy / 13) as f64 * 39.],
            size(index),
        );
    }
    document.set_active_page(page).unwrap();
    (
        document,
        vec![(page, "Lettere".to_owned()), (copies, "5 copie".to_owned())],
    )
}

fn snapshot(document: Document) -> ChatSnapshot {
    ChatSnapshot {
        project_source: None,
        preferences: Default::default(),
        document,
        revision: 1,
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

fn read(family: &str, target: Value, query: &str, offset: usize) -> Value {
    json!({"family":family,"target":target,"query":query,"offset":offset,"limit":100})
}

/// Plays scripted provider replies and returns every input the provider would receive.
fn play(document: Document, replies: Vec<Value>) -> (Vec<String>, Result<ChatOutcome, String>) {
    let turn = ChatTurn {
        task: Default::default(),
        usage: Default::default(),
        prompt: "Nella pagina Targhe 2 quanti cerchi ci sono e qual e il piu grande?".into(),
        history: vec![],
        snapshot: snapshot(document),
        completed: vec![],
    };
    let mut inputs = Vec::new();
    let mut queue = replies.into_iter();
    let result = run_exchange_with_hooks(
        ChatConnection::claude(),
        turn,
        &Arc::new(AtomicBool::new(false)),
        |_, input, _, _, _| {
            inputs.push(input.to_owned());
            let next = queue.next().expect("scripted reply");
            Ok::<_, String>(ChatReply::parse(&serde_json::to_vec(&next).unwrap()).unwrap())
        },
        None,
        None,
        None,
    );
    (inputs, result)
}

/// Real provider run of the current protocol on the study document. Paid request.
#[test]
#[ignore = "Live context study; uses the installed CLI selected by SPARKLINE_PROBE_CLI"]
fn context_study_live() {
    let out = std::path::PathBuf::from(std::env::var("SPARKLINE_PROBE_DIR").unwrap());
    let cli = std::env::var("SPARKLINE_PROBE_CLI").unwrap();
    let prompt = std::env::var("SPARKLINE_PROBE_PROMPT").unwrap();
    let label = std::env::var("SPARKLINE_PROBE_LABEL").unwrap();
    let mut connection = if cli == "codex" {
        ChatConnection::codex()
    } else {
        ChatConnection::claude()
    };
    if let Ok(model) = std::env::var("SPARKLINE_PROBE_MODEL") {
        connection.model = model;
    }
    if let Ok(effort) = std::env::var("SPARKLINE_PROBE_EFFORT") {
        connection.reasoning_effort = effort;
    }
    let (document, _) = load_project().unwrap_or_else(|| {
        if std::env::var("SPARKLINE_PROBE_DOCUMENT").as_deref() == Ok("letters") {
            letters_document()
        } else {
            study_document()
        }
    });
    // An earlier conversation, as the panel would resend it: [{"role","text"}].
    let history: Vec<ChatMessage> = std::env::var("SPARKLINE_PROBE_HISTORY")
        .ok()
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
        .unwrap_or_default();
    let turn = ChatTurn {
        task: Default::default(),
        usage: Default::default(),
        prompt,
        history,
        snapshot: snapshot(document),
        completed: vec![],
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let mut requests = Vec::new();
    let started = std::time::Instant::now();
    let result = run_exchange_with_hooks(
        connection,
        turn,
        &cancel,
        |connection, input, scope, images, reads| {
            let begin = std::time::Instant::now();
            let mut observed = crate::assistant::chat_transport::Observed::default();
            let reply = crate::assistant::chat_transport::generate_observed_with_reads(
                connection,
                input,
                None,
                &cancel,
                scope,
                images,
                (std::env::var("SPARKLINE_PROBE_DOOR").as_deref() == Ok("1")).then_some(reads),
                &mut observed,
            );
            requests.push(json!({"input_bytes":input.len(),
                "system_bytes":scope.instructions().len(),
                "seconds":begin.elapsed().as_secs_f64(),
                "tokens":reply.as_ref().ok().and_then(|r| r.reported_tokens.clone()),
                "reads":reply.as_ref().ok().map(|r| r.read_requests().count()),
                "error":reply.as_ref().err()}));
            reply
        },
        None,
        None,
        None,
    );
    let (message, actions) = match &result {
        Ok(outcome) => (
            outcome.reply.message.clone(),
            serde_json::to_value(&outcome.reply.actions).unwrap(),
        ),
        Err(error) => (format!("ERROR: {error}"), Value::Null),
    };
    std::fs::write(
        out.join(format!("live-{label}.json")),
        serde_json::to_string_pretty(
            &json!({"label":label,"seconds":started.elapsed().as_secs_f64(),
            "requests":requests,"message":message,"actions":actions}),
        )
        .unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "Context study probe; writes fixture files to SPARKLINE_PROBE_DIR"]
fn context_study_probe() {
    let out = std::path::PathBuf::from(std::env::var("SPARKLINE_PROBE_DIR").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let (document, pages) = study_document();
    let scope = SchemaScope::default();
    let system = scope.instructions();
    let schema = scope.schema().to_string();
    std::fs::write(out.join("system.txt"), &system).unwrap();
    std::fs::write(out.join("schema.json"), &schema).unwrap();
    std::fs::write(
        out.join("schema-all.json"),
        SchemaScope::all().schema().to_string(),
    )
    .unwrap();
    std::fs::write(
        out.join("system-all.txt"),
        SchemaScope::all().instructions(),
    )
    .unwrap();

    // Scenario 1: find the Page, read its artwork, answer.
    let targhe2 = pages.iter().find(|(_, n)| n == "Targhe 2").unwrap().0;
    let scenario_page = vec![
        json!({"message":"","actions":[],"read":read("workspace",Value::Null,"",0)}),
        json!({"message":"","actions":[],"read":read("artwork",json!({"location":targhe2}),"",0)}),
        json!({"message":"Risposta","actions":[],"read":null}),
    ];
    // Scenario 2: whole Job Insegne (two Pages, 200 objects) through artwork pages.
    let insegne: Vec<u64> = pages[..2].iter().map(|(id, _)| *id).collect();
    let scenario_job = vec![
        json!({"message":"","actions":[],"read":read("workspace",Value::Null,"",0)}),
        json!({"message":"","actions":[],"reads":[
            read("artwork",json!({"location":insegne[0]}),"",0),
            read("artwork",json!({"location":insegne[1]}),"",0)]}),
        json!({"message":"","actions":[],"read":read("artwork",json!({"location":insegne[0]}),"",100)}),
        json!({"message":"Risposta","actions":[],"read":null}),
    ];
    let mut report = Vec::new();
    for (name, replies) in [("page", scenario_page), ("job", scenario_job)] {
        let (inputs, result) = play(document.clone(), replies);
        let lengths: Vec<usize> = inputs.iter().map(String::len).collect();
        let sent: usize = lengths
            .iter()
            .map(|l| l + system.len() + schema.len())
            .sum();
        report.push(json!({"scenario":name,"ok":result.is_ok(),"error":result.err(),
            "input_bytes_per_request":lengths,"system_bytes":system.len(),"schema_bytes":schema.len(),
            "total_bytes_sent":sent}));
        std::fs::write(out.join(format!("input-{name}-first.txt")), &inputs[0]).unwrap();
        std::fs::write(
            out.join(format!("input-{name}-last.txt")),
            inputs.last().unwrap(),
        )
        .unwrap();
    }

    dump_fixture(&document, &pages, &out.join("fixture.json"));
    std::fs::write(
        out.join("report.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
}

/// Native read results for the MCP prototype, captured with the same projections.
fn dump_fixture(document: &Document, pages: &[(u64, String)], path: &std::path::Path) {
    let catalog = crate::symbols::SymbolCatalog::builtins();
    let cancel = AtomicBool::new(false);
    let capture = |request: Value| {
        let request: SceneRead = serde_json::from_value(request).unwrap();
        crate::assistant::application::read::capture(document, &request, &catalog, &cancel).unwrap()
    };
    let workspace = capture(read("workspace", Value::Null, "", 0));
    let mut artwork = serde_json::Map::new();
    for (id, _) in pages {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = capture(read("artwork", json!({"location":id}), "", offset));
            items.extend(page["items"].as_array().cloned().unwrap_or_default());
            match page["next_offset"].as_u64() {
                Some(next) => offset = next as usize,
                None => break,
            }
        }
        artwork.insert(id.to_string(), Value::Array(items));
    }
    let session =
        crate::assistant::direct::DirectSession::new("probe".into(), document, 1, &[]).unwrap();
    let mut scene = Vec::new();
    let mut offset = 0;
    loop {
        let page = session
            .scene(
                document,
                1,
                &crate::assistant::direct::DirectSceneCursor {
                    protocol_version: crate::assistant::direct::DIRECT_PROTOCOL_VERSION,
                    document_id: "probe".into(),
                    revision: 1,
                    offset,
                    limit: 100,
                },
            )
            .unwrap();
        scene.extend(
            page.objects
                .iter()
                .map(|o| serde_json::to_value(o).unwrap()),
        );
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    let overview = crate::assistant::application::read::workspace_overview(
        &session.overview(document, 1).unwrap(),
    )
    .unwrap();
    std::fs::write(
        path,
        serde_json::to_string(
            &json!({"workspace":workspace,"artwork":artwork,"overview":overview,"scene":scene,
            "active_page_id":document.active_page,"pages":pages}),
        )
        .unwrap(),
    )
    .unwrap();
}

fn load_project() -> Option<(Document, Vec<(u64, String)>)> {
    let path = std::env::var("SPARKLINE_PROBE_PROJECT").ok()?;
    let loaded =
        crate::project_storage::load(std::path::Path::new(&path), &AtomicBool::new(false)).unwrap();
    let pages = loaded
        .document
        .pages
        .iter()
        .map(|p| (p.id, p.name.clone()))
        .collect();
    Some((loaded.document, pages))
}

#[test]
#[ignore = "Context study probe on a copied operator project; read-only"]
fn context_study_project_probe() {
    let out = std::path::PathBuf::from(std::env::var("SPARKLINE_PROBE_DIR").unwrap());
    let (document, pages) = load_project().unwrap();
    let (inputs, result) = play(
        document.clone(),
        vec![json!({"message":"Risposta","actions":[],"read":null})],
    );
    result.unwrap();
    std::fs::write(out.join("input-project-first.txt"), &inputs[0]).unwrap();
    dump_fixture(&document, &pages, &out.join("fixture-project.json"));
}
