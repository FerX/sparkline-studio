//! Private script proposals. Call only from a background job; publication belongs to app.
use super::{application, DocumentReadModel};
use crate::document::Document;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

const FRAME_BYTES: usize = 1024 * 1024;
const MAX_CALLS: usize = 1024;

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Read {
        request: super::chat::SceneRead,
    },
    ReadScene,
    Apply {
        steps: Vec<application::ApplicationStep>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptSource {
    pub sdk_version: u32,
    pub title: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub parameters: std::collections::BTreeMap<String, parameters::Parameter>,
}
pub mod parameters;
impl ScriptSource {
    pub fn validate(&self) -> Result<(), String> {
        parameters::validate(&self.parameters)?;
        if self.sdk_version != 1
            || self.title.trim().is_empty()
            || self.title.len() > 128
            || self.source.trim().is_empty()
            || self.source.len() > 128 * 1024
            || self.source.contains('\0')
        {
            return Err("Invalid Python source artifact or SDK version".into());
        }
        Ok(())
    }
    /// JSON data, not executable parameter expressions. The existing SDK imports json.
    pub fn executable_source(&self) -> Result<String, String> {
        self.validate()?;
        if self.parameters.is_empty() {
            return Ok(self.source.clone());
        }
        let values: std::collections::BTreeMap<_, _> = self
            .parameters
            .iter()
            .map(|(key, parameter)| (key, &parameter.value))
            .collect();
        let data = serde_json::to_string(&values).map_err(|e| e.to_string())?;
        let literal = serde_json::to_string(&data).map_err(|e| e.to_string())?;
        let source = format!("params = json.loads({literal})\n{}", self.source);
        if source.len() > 128 * 1024 {
            return Err("Parameterized Python source exceeds the worker admission size".into());
        }
        Ok(source)
    }
}
pub fn source_schema() -> Value {
    json!({"anyOf":[{"type":"null"},{"type":"object","additionalProperties":false,
        "required":["sdk_version","title","source"],"properties":{
        "sdk_version":{"type":"integer","enum":[1]},"title":{"type":"string","minLength":1,"maxLength":128},
        "source":{"type":"string","minLength":1,"maxLength":131072},
        "parameters":parameters::schema()}}]})
}
pub fn sdk_discovery() -> Value {
    json!({"family":"python","available":true,"reply_field":"python","schema_loaded_in_system":true,
        "sdk_version":1,"units":"f64 millimetres",
        "execution_scope":"Runtime-free canonical preparation. generate_box and nest_artwork require host runtime and must use normal operations, not app.apply. Other commands still require their admitted resources and native validation.",
        "parameters":"Optional parameters map: identifier -> {label,value}; value is a finite number, boolean or string. Read values using params['identifier']. Use this for reusable automation inputs; discover current document IDs/selection at runtime rather than retaining prior object IDs. Source is internal; the user can explicitly save accepted automation and edit its parameters.",
        "methods":["app.read(family,query=\"\",target=None,offset=0,limit=100) supports workspace (including query:snapping, optimization, reference_sheets, reference_sheet:<id>, points:<JSON>), image_assets, image_palette, calibration, symbols, measurements, artwork, nodes, corners, group_members, distance, processing, effects, boxes, nesting, series and capabilities on the current private draft",
        "app.import_svg(name,source,x=0,y=0,page=None,layer=None,tolerance_mm=0.0001,width_mm=None,height_mm=None) imports native vector SVG; specify width_mm/height_mm to fit real geometric bounds at x/y (one axis preserves aspect); discover svg first",
        "app.read_scene() returns bounded active-page context including objects and bounds_mm",
        "app.rectangle(name,x,y,width,height,page=None,layer=None,bind_as=None) defaults to current draft Page/layer and returns a host alias",
        "app.translate(objects,dx,dy) accepts native IDs or returned aliases",
        "app.rectangles(items,page=None,layer=None) and app.ellipses(items,page=None,layer=None) create one bulk batch and return aliases; each item has exactly name,x,y,width,height in mm",
        "app.create_job(name,first_page_name,width,height) returns {job:alias,page:alias}; dimensions in mm",
        "app.create_page(job,name,width,height,x=0,y=0) returns Page alias; app.activate_page(page) changes private active Page",
        "app.create_layer(job,name,color,speed_mm_min,power_percent,mode=\"Line\",enabled=False) returns Layer alias; color is RGB list; parameters are explicit, no machine action",
        "app.ellipse(name,x,y,width,height,page=None,layer=None,bind_as=None) shares rectangle Page/layer defaults and returns an alias",
        "app.apply(steps) accepts discovered canonical application operations; aliases persist across calls"],
        "instructions":"Return a standalone internal python source request. The host executes it on a private draft and automatically publishes a canonical transaction, then returns actual receipts. Never show source in message or claim execution before a receipt. Read current scene/workspace and discover additional operation families before referencing their IDs/schemas. Python is a Monty subset; no pip, native packages, host files, environment, networking, process launch or machines. Source uses app, not imports of a SparkLine package. Reads observe prior private proposed changes. Canonical script capacity is 1024 steps and aggregate artwork actions, with existing native per-command target limits. If the context already identifies the target, perform initial and subsequent geometry reads inside the script, not separate provider turns. Prefer one script for dependent edits: after changing a path, use app.read('corners',query=str(object_id)) on the updated private draft, then pass its fresh node_version and target to app.apply for the next corner. Re-resolve corners by physical position rather than retaining old indices. This performs local SDK calls and one final publication, not a model call per corner. Independent compatible operations can use one ordinary native array instead. Prefer bulk shape helpers for grids; time/memory/frame/host-call resources still apply. Loops/functions/calculations are supported. Printing is disabled. Use a short plain-language message explaining the intended change; no code fences or source in message."})
}

/// Product workers always use the bundled runtime. Tests opt into an explicit built fixture.
pub fn chat_worker(cancel: &AtomicBool) -> Result<std::path::PathBuf, String> {
    #[cfg(test)]
    if let Some(path) = std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST") {
        return Ok(path.into());
    }
    bundled_worker(cancel)
}

fn packaged_runtime_directory(directory: &std::path::Path, windows: bool) -> std::path::PathBuf {
    if windows {
        directory.join("runtime")
    } else {
        directory.to_owned()
    }
}

/// Locate and verify the packaged worker off the UI thread. No system Python fallback.
pub fn bundled_worker(cancel: &AtomicBool) -> Result<std::path::PathBuf, String> {
    use sha2::{Digest, Sha256};
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let directory = executable.parent().ok_or("Missing executable directory")?;
    let runtime = packaged_runtime_directory(directory, cfg!(windows));
    let worker = runtime.join(if cfg!(windows) {
        "sparkline-python-worker.exe"
    } else {
        "sparkline-python-worker"
    });
    let manifest_path = if cfg!(target_os = "macos") {
        directory
            .parent()
            .ok_or("Missing app Contents directory")?
            .join("Resources/python-worker.json")
    } else {
        runtime.join("python-worker.json")
    };
    let manifest_bytes =
        std::fs::read(&manifest_path).map_err(|_| "Bundled Python runtime is missing")?;
    if manifest_bytes.len() > 4096 {
        return Err("Invalid worker manifest".into());
    }
    let manifest: Value = serde_json::from_slice(&manifest_bytes).map_err(|e| e.to_string())?;
    if manifest["identity"] != "SparkLine Python worker protocol1 Monty1.4.0" {
        return Err("Unsupported Python runtime identity".into());
    }
    let mut file = std::fs::File::open(&worker).map_err(|_| "Bundled Python runtime is missing")?;
    if file.metadata().map_err(|e| e.to_string())?.len() > 256 * 1024 * 1024 {
        return Err("Python runtime size exceeds admission bound".into());
    }
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Script cancelled".into());
        }
        let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    if manifest["sha256"].as_str() != Some(format!("{:x}", hash.finalize()).as_str()) {
        return Err("Python runtime integrity check failed".into());
    }
    Ok(worker)
}

/// Run against immutable source. The worker path is trusted host configuration,
/// never model input. The host rechecks freshness before canonical publication.
pub fn prepare(
    worker: &Path,
    source: &str,
    document: &Document,
    revision: u64,
    selection: &[u64],
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
) -> Result<application::ApplicationProposal, String> {
    if source.len() > 128 * 1024 || source.trim().is_empty() {
        return Err("Script requires 1..=131072 bytes".into());
    }
    if !worker.is_absolute() || !worker.is_file() {
        return Err("A trusted bundled Python worker is required".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Script cancelled".into());
    }
    let mut child = crate::process_window::hide_console(&mut Command::new(worker))
        .env_clear()
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start Python worker: {e}"))?;
    let stdin = child.stdin.take().ok_or("Missing worker input")?;
    let stdout = child.stdout.take().ok_or("Missing worker output")?;
    let result = std::thread::scope(|scope| {
        let (incoming_tx, incoming) = mpsc::sync_channel(1);
        let (outgoing, outgoing_rx) = mpsc::sync_channel::<Value>(1);
        scope.spawn(move || {
            let mut input = BufReader::new(stdout);
            loop {
                let mut bytes = Vec::new();
                let result = input
                    .by_ref()
                    .take((FRAME_BYTES + 1) as u64)
                    .read_until(b'\n', &mut bytes)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        if bytes.is_empty()
                            || bytes.len() > FRAME_BYTES
                            || bytes.last() != Some(&b'\n')
                        {
                            Err("Invalid Python worker frame".into())
                        } else {
                            serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())
                        }
                    });
                let failed = result.is_err();
                if incoming_tx.send(result).is_err() || failed {
                    break;
                }
            }
        });
        scope.spawn(move || {
            let mut output = stdin;
            for value in outgoing_rx {
                let Ok(mut bytes) = serde_json::to_vec(&value) else {
                    break;
                };
                if bytes.len() >= FRAME_BYTES {
                    break;
                }
                bytes.push(b'\n');
                if output
                    .write_all(&bytes)
                    .and_then(|_| output.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let result = (|| {
            outgoing
                .try_send(json!({"version":1,"source":source}))
                .map_err(|_| "Worker input closed")?;
            let deadline = Instant::now() + Duration::from_secs(35);
            let mut steps = Vec::new();
            let mut proposal = application::ApplicationProposal {
                document: document.clone(),
                selection: None,
                notices: vec![],
            };
            let mut calls = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Script cancelled".into());
                }
                if Instant::now() >= deadline {
                    return Err("Script execution deadline exceeded".into());
                }
                let frame = match incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(value) => value?,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => return Err("Python worker disconnected".into()),
                };
                match frame["kind"].as_str() {
                    Some("complete") => {
                        if cancel.load(Ordering::Relaxed) {
                            return Err("Script cancelled".into());
                        }
                        return Ok(proposal);
                    }
                    Some("error") => {
                        return Err(frame["message"]
                            .as_str()
                            .unwrap_or("Script failed")
                            .to_owned())
                    }
                    Some("call") => {
                        if calls >= MAX_CALLS || frame["sequence"] != calls {
                            return Err("Invalid Python call sequence".into());
                        }
                        let request: Request = serde_json::from_value(frame["request"].clone())
                            .map_err(|e| e.to_string())?;
                        let response = match request {
                            Request::Read { request } => {
                                use super::chat::ReadFamily;
                                if !matches!(
                                    request.family,
                                    ReadFamily::Workspace
                                        | ReadFamily::ImageAssets
                                        | ReadFamily::ImagePalette
                                        | ReadFamily::Calibration
                                        | ReadFamily::Nodes
                                        | ReadFamily::Corners
                                        | ReadFamily::Symbols
                                        | ReadFamily::Measurements
                                        | ReadFamily::Artwork
                                        | ReadFamily::GroupMembers
                                        | ReadFamily::Distance
                                        | ReadFamily::Processing
                                        | ReadFamily::Effects
                                        | ReadFamily::Boxes
                                        | ReadFamily::Nesting
                                        | ReadFamily::Series
                                        | ReadFamily::Capabilities
                                ) {
                                    return Err(
                                        "This Python SDK read family is not integrated yet".into(),
                                    );
                                }
                                let builtins = crate::symbols::SymbolCatalog::builtins();
                                application::read::capture(
                                    &proposal.document,
                                    &request,
                                    catalog.unwrap_or(&builtins),
                                    cancel,
                                )?
                            }
                            Request::ReadScene => serde_json::to_value(DocumentReadModel::capture(
                                &proposal.document,
                                revision,
                                proposal.selection.as_deref().unwrap_or(selection),
                            ))
                            .map_err(|e| e.to_string())?,
                            Request::Apply { steps: new_steps } => {
                                if new_steps.is_empty()
                                    || steps.len() + new_steps.len() > application::MAX_SCRIPT_STEPS
                                {
                                    return Err(
                                        "Script exceeds canonical application batch capacity"
                                            .into(),
                                    );
                                }
                                steps.extend(new_steps);
                                proposal =
                                    application::prepare_script(document, &steps, cancel, catalog)
                                        .map_err(|e| e.to_string())?;
                                json!({"prepared_steps":steps.len()})
                            }
                        };
                        outgoing
                            .try_send(json!({"sequence":calls,"result":response}))
                            .map_err(|_| "Worker input closed")?;
                        calls += 1;
                    }
                    _ => return Err("Unsupported Python worker response".into()),
                }
            }
        })();
        // Always kill/reap before scoped pipe threads join, including all early errors.
        let _ = child.kill();
        let _ = child.wait();
        drop(outgoing);
        drop(incoming);
        result
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn worker() -> std::path::PathBuf {
        std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST")
            .map(Into::into)
            .expect("Set SPARKLINE_PYTHON_WORKER_TEST to the separately built worker")
    }
    #[test]
    #[ignore = "Requires the pinned separately built Monty worker"]
    fn real_worker_private_alias_draft_and_exact_history() {
        let original = Document::default();
        let script = r#"
shape = app.rectangle("Python rectangle", 10.0, 20.0, 30.0, 40.0, bind_as="first")
assert len(app.read_scene()["objects"]) == 1
for i in range(2):
    app.translate([shape], 2.0, 0.0)
assert app.read_scene()["objects"][0]["bounds_mm"][0] == 14.0
"#;
        let proposal = prepare(
            &worker(),
            script,
            &original,
            17,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert!(original.objects.is_empty());
        assert_eq!(proposal.document.objects.len(), 1);
        assert_eq!(proposal.document.objects[0].bounds().x0, 14.);
        let mut live = proposal.document;
        let final_document = live.clone();
        let mut history = crate::document::History::default();
        history.record(original.clone(), &live);
        assert_eq!(history.undo.len(), 1);
        history.undo(&mut live);
        assert_eq!(live, original);
        history.redo(&mut live);
        assert_eq!(live, final_document);
        let current_page_script = r#"
app.apply([{"kind":"create_page","job":0,"name":"Script page","size_mm":[200,100],"origin_mm":[0,0],"bind_as":"page"},
           {"kind":"activate_page","page":{"created":"page"}}])
shape = app.rectangle("Current page", 1, 2, 3, 4)
assert app.read_scene()["active_page_id"] != 0
"#;
        let current = prepare(
            &worker(),
            current_page_script,
            &original,
            18,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_ne!(current.document.active_page, original.active_page);
        assert!(current.document.objects[0]
            .location
            .is_page(current.document.active_page));
        assert_eq!(original.pages.len(), 1);
    }
    #[test]
    #[ignore = "Requires the pinned separately built Monty worker"]
    fn real_worker_failure_discards_all_changes_and_denies_os() {
        let original = Document::default();
        let boundary = format!(
            "for i in range({}):\n    app.read_scene()\n{}",
            MAX_CALLS - 1,
            r#"app.apply([{"kind":"create_page","job":0,"name":"Last call","size_mm":[200,100],"origin_mm":[400,0],"bind_as":"page"}])"#
        );
        let draft = |source: &str| {
            prepare(
                &worker(),
                source,
                &original,
                0,
                &[],
                &AtomicBool::new(false),
                None,
            )
        };
        assert_eq!(draft(&boundary).unwrap().document.pages.len(), 2);
        assert_eq!(
            draft(&format!("{boundary}\napp.read_scene()")).unwrap_err(),
            "Script host-call resource limit exceeded"
        );
        assert_eq!(original, Document::default());
        for script in [
            "app.rectangle('draft', 0, 0, 10, 10)\napp.translate([999999], 1, 0)",
            "app.rectangle('draft', 0, 0, 10, 10)\nraise ValueError('stop')",
            "open('/etc/passwd').read()",
        ] {
            assert!(draft(script).is_err());
            assert_eq!(original, Document::default());
        }
    }
    #[test]
    #[ignore = "Requires the pinned separately built Monty worker"]
    fn real_worker_cancel_interrupts_busy_script() {
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            });
            let error = prepare(
                &worker(),
                "while True: pass",
                &Document::default(),
                0,
                &[],
                &cancel,
                None,
            )
            .unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
        });
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    #[test]
    fn python_artifact_is_standalone_and_validated_before_any_execution() {
        let valid = json!({"message":"Review this source before Run","python":{"sdk_version":1,"title":"Rectangle","source":"app.rectangle('Tag',10,20,30,40)"},"actions":[],"read":null});
        assert!(
            crate::assistant::chat::ChatReply::parse(&serde_json::to_vec(&valid).unwrap())
                .unwrap()
                .command("d".into(), "r".into(), 1)
                .is_none()
        );
        for (field, value) in [
            (
                "actions",
                json!([{"kind":"translate","object_ids":[1],"delta_mm":[4,0]}]),
            ),
            (
                "read",
                json!({"family":"scene","query":"","offset":0,"limit":1}),
            ),
            ("message", json!("")),
            ("task", json!({"kind":"verify","checks":[]})),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert!(
                crate::assistant::chat::ChatReply::parse(&serde_json::to_vec(&invalid).unwrap())
                    .is_err(),
                "{field}"
            );
        }
        let mut invalid = valid.clone();
        invalid["python"]["sdk_version"] = json!(2);
        assert!(
            crate::assistant::chat::ChatReply::parse(&serde_json::to_vec(&invalid).unwrap())
                .is_err()
        );
    }
    #[test]
    fn python_sdk_details_are_loaded_lazily_with_measured_schema_bytes() {
        let mut scope = crate::assistant::chat_context::SchemaScope::default();
        let default = scope.schema();
        assert_eq!(default["properties"]["python"], json!({"type":"null"}));
        assert!(!scope.instructions().contains("sdk_version"));
        assert!(scope.instructions().contains("first discover python"));
        assert!(!scope
            .instructions()
            .contains("Do not run tools, shell, scripts"));
        scope.enable("python").unwrap();
        let loaded = scope.schema();
        assert!(loaded["properties"]["python"]["anyOf"].is_array());
        assert!(scope.instructions().contains("sdk_version"));
        println!(
            "Python lazy schema bytes: default={}, loaded={}; SDK discovery={}",
            default.to_string().len(),
            loaded.to_string().len(),
            sdk_discovery().to_string().len()
        );
    }
}

#[cfg(test)]
mod expanded_sdk_tests {
    use super::*;
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn workspace_catalog_and_svg_reads_share_the_private_draft() {
        let worker = std::path::PathBuf::from(
            std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").expect("Built worker required"),
        );
        let original = Document::default();
        let code = r#"
app.apply([{"kind":"create_page","job":0,"name":"SDK page","size_mm":[200,100],"origin_mm":[400,0],"bind_as":"page"},
           {"kind":"activate_page","page":{"created":"page"}}])
workspace = app.read("workspace")
assert any(item["kind"] == "page" and item["name"] == "SDK page" for item in workspace["items"])
symbols = app.read("symbols", query="star", limit=3)
assert len(symbols["items"]) > 0
svg = '<svg width="10mm" height="10mm" viewBox="0 0 10 10"><rect id="body" x="1" y="2" width="3" height="4"/></svg>'
app.import_svg("SVG tile", svg, x=30, y=40)
assert len(app.read_scene()["objects"]) == 1
"#;
        let prepared = prepare(
            &worker,
            code,
            &original,
            1,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(original.pages.len(), 1);
        assert!(original.objects.is_empty());
        assert_eq!(prepared.document.pages.len(), 2);
        let object = &prepared.document.objects[0];
        assert!(object.location.is_page(prepared.document.active_page));
        assert_eq!([object.bounds().x0, object.bounds().y0], [31., 42.]);
        assert!(object.imported_source.is_some());
    }
}

#[cfg(test)]
mod workspace_sdk_tests;

#[cfg(test)]
mod bulk_tests;

#[cfg(test)]
mod corner_tests {
    use super::*;
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_native_boolean_then_offset_uses_actual_private_selection() {
        use kurbo::Shape;
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let (original, a, b, _) = crate::commands::modifier::tests::fixture();
        let source=format!("options=app.read('capabilities',query='geometry')['modifier_defaults']['offset']\napp.apply([{{'kind':'boolean_artwork','base':{a},'others':[{b}],'operation':'union','keep_original':False,'select_result':True}}])\nids=app.read_scene()['selected_ids']\noptions['side']='outward_or_left'\noptions['join']='miter'\noptions['keep_original']=False\napp.apply([{{'kind':'offset_artwork','objects':ids,'spec':options}}])\n");
        let result = prepare(
            &worker,
            &source,
            &original,
            1,
            &[a, b],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(result.document.objects.len(), 5);
        assert_eq!(result.document.objects[2], original.objects[2]);
        for i in 0..2 {
            let mut expected = original.objects[i].clone();
            expected.visible = false;
            assert_eq!(result.document.objects[i], expected);
        }
        assert!(!result.document.objects[3].visible);
        let output = &result.document.objects[4];
        assert!(output.visible);
        assert!((output.path().area().abs() - 204.).abs() < 1e-6);
        assert_eq!(output.contributor_provenance.len(), 2);
        let mut history = crate::document::History::default();
        history.record(original.clone(), &result.document);
        let mut current = result.document.clone();
        history.undo(&mut current);
        assert_eq!(current, original);
        history.redo(&mut current);
        assert_eq!(current, result.document);
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_native_palette_and_both_trace_modes_publish_one_private_draft() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let (mut original, color_id) = crate::commands::image_trace::modes_tests::fixture(true);
        let (line, _) = crate::commands::image_trace::modes_tests::fixture(false);
        let line_id = original.add(
            "Line source",
            line.objects[0].geometry.clone(),
            [60., 20.],
            line.objects[0].size,
        );
        let source=format!("palette=app.read('image_palette',query=json.dumps({{'object_id':{color_id},'count':2,'alpha_cutoff':1}}))\ncolors=[row['color'] for row in palette['items']]\nsettings=app.read('capabilities',query='images')['centerline_defaults']\napp.apply([{{'kind':'trace_image_colors','object':{color_id},'settings':{{'palette':{{'colors':colors,'included':[True,True],'alpha_cutoff':1}},'output':'fill_regions'}},'layer_mappings':[None,None]}},{{'kind':'trace_image_centerline','object':{line_id},'layer':None,'settings':settings,'keep_isolated_marks':True}}])\n");
        let proposal = prepare(
            &worker,
            &source,
            &original,
            1,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(proposal.document.objects[..3], original.objects[..]);
        assert_eq!(proposal.document.objects.len(), 7);
        assert_eq!(
            proposal
                .document
                .objects
                .iter()
                .filter(
                    |o| o.processing_policy == crate::document::ArtworkProcessingPolicy::FillOnly
                )
                .count(),
            2
        );
        assert_eq!(
            proposal
                .document
                .objects
                .iter()
                .filter(|o| o.processing_policy
                    == crate::document::ArtworkProcessingPolicy::ReferenceOnly)
                .count(),
            1
        );
        let mut history = crate::document::History::default();
        history.record(original.clone(), &proposal.document);
        let mut current = proposal.document.clone();
        history.undo(&mut current);
        assert_eq!(current, original);
        history.redo(&mut current);
        assert_eq!(current, proposal.document);
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_optimization_and_point_reads_share_native_private_draft() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let mut original = Document::default();
        original.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        let source=format!("state=app.read('workspace',query='optimization')\nsettings=state['settings']\nsettings['enabled']=True\nsettings['by_group']=True\napp.apply([{{'kind':'workspace','command':{{'kind':'set_optimization','job_id':state['job_id'],'settings_sha256':state['settings_sha256'],'settings_json':json.dumps(settings)}}}}])\nassert app.read('workspace',query='optimization')['persisted']\nquery='points:'+json.dumps({{'page_id':{},'points_mm':[[10.0,20.0],[7.0,24.0]]}})\nassert app.read('workspace',query=query)['distance_mm']==5.0\nassert len(app.read('workspace',query='reference_sheets')['items'])==0\n",original.active_page);
        let proposal = prepare(
            &worker,
            &source,
            &original,
            1,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        let mut expected = original.clone();
        expected.jobs[0].optimization = Some(
            crate::path_optimization::OptimizationProfile::new(
                crate::path_optimization::OptimizationSettings {
                    enabled: true,
                    by_group: true,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        assert_eq!(proposal.document, expected);
        assert!(original.jobs[0].optimization.is_none());
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_document_snap_and_native_calibration_share_one_private_draft() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let original = Document::default();
        let source="state=app.read('workspace',query='snapping')\nsettings=state['settings']\nsettings['enabled']=True\napp.apply([{'kind':'workspace','command':{'kind':'set_snapping','settings_sha256':state['settings_sha256'],'settings_json':json.dumps(settings)}}])\nstate=app.read('calibration',query='new:engrave')\nconfig=json.loads(state['config_json'])\nconfig['horizontal']['values']=[20.0,40.0,60.0]\nconfig['vertical']=None\nconfig['headers']=False\napp.apply([{'kind':'generate_calibration','request':{'config_json':json.dumps(config),'page_size_mm':[150.0,100.0],'margin_mm':5.0,'replace_group':None,'publication_sha256':None}}])\nassert len(app.read('calibration')['items'])==1\nassert app.read('workspace',query='snapping')['settings']['enabled']\n";
        let proposal = prepare(
            &worker,
            source,
            &original,
            1,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert!(proposal.document.snapping.enabled);
        assert_eq!(proposal.document.jobs.len(), 2);
        let saved = crate::commands::calibration::ownership::resolve_with_cancel(
            &proposal.document,
            proposal.document.groups[0].id,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(saved.stored.config.horizontal.values, vec![20., 40., 60.]);
        assert!(saved.stored.results.is_empty());
        assert!(original.groups.is_empty());
        assert!(!original.snapping.enabled);
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_bridge_metadata_reads_evolving_private_draft() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let mut original = Document::default();
        let id = original.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let code=format!("for anchors in [[[25.0,20.0]], [[25.0,20.0],[25.0,60.0]]]:\n    state=app.read('nodes',query='{id}')\n    app.apply([{{'kind':'edit_path','object':{id},'node_version':state['node_version'],'convert_to_contours':False,'clear_manual_bridges':False,'tolerance_mm':0.001,'edit':{{'kind':'set_manual_bridges','anchors_mm':anchors}}}}])\nstate=app.read('nodes',query='{id}')\nassert state['manual_bridge_count']==2\n");
        let proposal = prepare(
            &worker,
            &code,
            &original,
            1,
            &[id],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        let mut expected = original.clone();
        expected.objects[0].manual_bridge_anchors = vec![[25., 20.], [25., 60.]];
        assert_eq!(proposal.document, expected);
        assert!(original.objects[0].manual_bridge_anchors.is_empty());
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_rounds_native_corners_with_fresh_private_node_read() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let mut original = Document::default();
        let id = original.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let code=format!("nodes = app.read('nodes', query='{id}')\napp.apply([{{'kind':'edit_path','object':{id},'node_version':nodes['node_version'],'convert_to_contours':False,'clear_manual_bridges':False,'tolerance_mm':0.001,'edit':{{'kind':'round_corners','radius_mm':3.0}}}}])");
        let proposal = prepare(
            &worker,
            &code,
            &original,
            1,
            &[id],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(proposal.document.objects.len(), 1);
        assert_eq!(proposal.document.objects[0].id, id);
        assert!(proposal.document.objects[0]
            .path()
            .elements()
            .iter()
            .any(|el| matches!(el, kurbo::PathEl::CurveTo(..))));
        let version =
            crate::commands::node_editing::snapshot(&original, id, &AtomicBool::new(false))
                .unwrap()
                .version;
        let native = crate::commands::path_editing::edit(
            &original,
            id,
            &version,
            crate::commands::path_editing::AdoptionOptions::default(),
            &crate::commands::path_editing::Edit::RoundCorners { radius_mm: 3. },
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.document, native.document);
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_python_four_different_corner_radii_use_one_private_proposal_on_rotated_artwork() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let mut original = Document::default();
        let id = original.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [100., 80.],
        );
        let peer = original.add(
            "Preserved peer",
            crate::document::Geometry::Rectangle,
            [160., 20.],
            [30., 40.],
        );
        original = crate::commands::propose(
            &original,
            &[id],
            crate::commands::ArtworkCommand::Rotate { degrees: 18. },
        )
        .unwrap()
        .document;
        let cancel = AtomicBool::new(false);
        let mut anchors = crate::commands::path_corners::candidates(
            &original.objects.iter().find(|o| o.id == id).unwrap().path(),
            0.001,
            &cancel,
        )
        .unwrap()
        .iter()
        .map(|c| c.position_mm)
        .collect::<Vec<_>>();
        let center = [
            anchors.iter().map(|p| p[0]).sum::<f64>() / 4.,
            anchors.iter().map(|p| p[1]).sum::<f64>() / 4.,
        ];
        anchors.sort_by(|a, b| {
            (a[1] - center[1])
                .atan2(a[0] - center[0])
                .total_cmp(&(b[1] - center[1]).atan2(b[0] - center[0]))
        });
        let code=format!("anchors = {}\nradii = [3.0, 5.0, 8.0, 12.0]\nfor i in range(4):\n    state = app.read('corners', query='{}')\n    anchor = anchors[i]\n    corner = min(state['items'], key=lambda c: (c['position_mm'][0]-anchor[0])**2 + (c['position_mm'][1]-anchor[1])**2)\n    app.apply([{{'kind':'edit_path','object':{},'node_version':state['node_version'],'convert_to_contours':True,'clear_manual_bridges':False,'tolerance_mm':0.001,'edit':{{'kind':'round_corner','target':corner['target'],'radius_mm':radii[i]}}}}])",serde_json::to_string(&anchors).unwrap(),id,id);
        let start = std::time::Instant::now();
        let proposed = prepare(&worker, &code, &original, 1, &[id], &cancel, None).unwrap();
        println!("four_corner_python_ms={}", start.elapsed().as_millis());
        assert_eq!(
            original.objects.iter().find(|o| o.id == peer),
            proposed.document.objects.iter().find(|o| o.id == peer)
        );
        let corners = crate::commands::path_corners::candidates(
            &proposed
                .document
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap()
                .path(),
            0.001,
            &cancel,
        )
        .unwrap();
        assert_eq!(corners.len(), 4);
        for (anchor, radius) in anchors.iter().zip([3., 5., 8., 12.]) {
            let corner = corners
                .iter()
                .min_by(|a, b| {
                    let distance =
                        |p: [f64; 2]| (p[0] - anchor[0]).powi(2) + (p[1] - anchor[1]).powi(2);
                    distance(a.position_mm).total_cmp(&distance(b.position_mm))
                })
                .unwrap();
            assert!((corner.radius_mm.unwrap() - radius).abs() < 0.001);
        }
    }
}

#[cfg(test)]
mod generated_svg_precision_tests {
    use super::*;
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn python_generated_svg_dimensions_share_native_bounds_and_preserve_peers() {
        let worker =
            std::path::PathBuf::from(std::env::var_os("SPARKLINE_PYTHON_WORKER_TEST").unwrap());
        let mut original = Document::default();
        original.add(
            "Peer",
            crate::document::Geometry::Rectangle,
            [1., 2.],
            [3., 4.],
        );
        let code = r#"
svg='<svg width="100mm" height="100mm" viewBox="0 0 100 100"><path d="M10 10C10 90 90 90 90 10Z"/></svg>'
app.import_svg("Precise",svg,x=120,y=40,width_mm=80)
"#;
        let result = prepare(
            &worker,
            code,
            &original,
            1,
            &[],
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(result.document.objects[0], original.objects[0]);
        let bounds = result.document.objects[1].bounds();
        assert!((bounds.width() - 80.).abs() < 1e-9);
        assert!((bounds.height() - 60.).abs() < 1e-9);
        assert!((bounds.x0 - 120.).abs() < 1e-9 && (bounds.y0 - 40.).abs() < 1e-9);
    }
}

#[cfg(test)]
mod package_layout_tests {
    #[test]
    fn worker_layout_uses_one_windows_runtime_and_preserves_other_platforms_472() {
        let root = std::path::Path::new("package with spaces");
        assert_eq!(
            super::packaged_runtime_directory(root, true),
            root.join("runtime")
        );
        assert_eq!(super::packaged_runtime_directory(root, false), root);
    }
}
