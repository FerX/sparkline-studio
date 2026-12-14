//! Provider-owned catalogs, independent of inference and bounded across all pages.
use super::{endpoint, kill_tree, resolve_executable, PrivateRun, RequestPermit};
use crate::assistant::chat::{ChatConnection, ConnectionKind};
use crate::assistant::ProviderSecret;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_MODELS: usize = 1000;
const MAX_PAGES: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(20);
const FAILED: &str = "Could not load the model catalog; enter a model manually";

fn check(cancel: &AtomicBool, deadline: Instant) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Model discovery cancelled".into());
    }
    if Instant::now() >= deadline {
        return Err("Model discovery timed out".into());
    }
    Ok(())
}
fn identifier(value: &str) -> Result<&str, String> {
    if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err("Invalid model identifier".into());
    }
    Ok(value)
}
fn push(models: &mut Vec<String>, id: &str) -> Result<(), String> {
    if models.len() >= MAX_MODELS {
        return Err("Model catalog exceeds supported entry limit".into());
    }
    models.push(identifier(id)?.to_owned());
    Ok(())
}
fn cursor(value: Option<&Value>, seen: &mut HashSet<String>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() && value.len() <= 1024 => {
            if !seen.insert(value.clone()) {
                return Err("Model catalog repeated a pagination cursor".into());
            }
            Ok(Some(value.clone()))
        }
        _ => Err("Invalid model catalog cursor".into()),
    }
}

pub fn list_models(
    connection: &ChatConnection,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<String>, String> {
    let _permit = RequestPermit::acquire()?;
    let deadline = Instant::now() + TIMEOUT;
    check(cancel, deadline)?;
    let mut models = match connection.kind {
        ConnectionKind::CodexCli | ConnectionKind::ClaudeCli => {
            list_cli(connection, cancel, deadline)?
        }
        ConnectionKind::CustomCli => {
            return Err("This custom CLI does not declare a model catalog".into())
        }
        _ => list_http(connection, secret, cancel, deadline)?,
    };
    check(cancel, deadline)?;
    models.sort();
    models.dedup();
    Ok(models)
}

struct CatalogProcess {
    child: Child,
    reader: Option<std::thread::JoinHandle<()>>,
    writer: Option<std::thread::JoinHandle<()>>,
    requests: Option<mpsc::SyncSender<Value>>,
    rx: mpsc::Receiver<Result<Value, String>>,
}
impl Drop for CatalogProcess {
    fn drop(&mut self) {
        self.requests.take();
        self.child.stdin.take();
        kill_tree(&mut self.child);
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}
impl CatalogProcess {
    fn spawn(mut command: Command) -> Result<Self, String> {
        crate::process_window::hide_console(&mut command);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = super::spawn_cli(&mut command).map_err(|_| FAILED.to_owned())?;
        let (tx, rx) = mpsc::sync_channel(32);
        let mut process = Self {
            child,
            reader: None,
            writer: None,
            requests: None,
            rx,
        };
        let stdout = process.child.stdout.take().ok_or(FAILED)?;
        let mut stdin = process.child.stdin.take().ok_or(FAILED)?;
        let (requests, inputs) = mpsc::sync_channel::<Value>(4);
        process.requests = Some(requests);
        let errors = tx.clone();
        process.writer = Some(
            std::thread::Builder::new()
                .name("sparkline-model-catalog-input".into())
                .spawn(move || {
                    while let Ok(value) = inputs.recv() {
                        if writeln!(stdin, "{value}")
                            .and_then(|_| stdin.flush())
                            .is_err()
                        {
                            let _ = errors.try_send(Err(FAILED.into()));
                            break;
                        }
                    }
                })
                .map_err(|_| FAILED.to_owned())?,
        );
        process.reader = Some(
            std::thread::Builder::new()
                .name("sparkline-model-catalog-output".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stdout.take((MAX_BYTES + 1) as u64));
                    let mut total = 0;
                    loop {
                        let mut line = Vec::new();
                        let result = match reader.read_until(b'\n', &mut line) {
                            Ok(0) => {
                                let _ = tx.try_send(Err(FAILED.into()));
                                break;
                            }
                            Ok(count) => {
                                total += count;
                                if total > MAX_BYTES {
                                    Err("Model catalog exceeds supported byte limit".into())
                                } else {
                                    serde_json::from_slice(&line)
                                        .map_err(|_| "Invalid model catalog JSON".into())
                                }
                            }
                            Err(_) => Err(FAILED.into()),
                        };
                        let failed = result.is_err();
                        if tx.try_send(result).is_err() || failed {
                            break;
                        }
                    }
                })
                .map_err(|_| FAILED.to_owned())?,
        );
        Ok(process)
    }
    fn send(&self, value: Value) -> Result<(), String> {
        self.requests
            .as_ref()
            .ok_or(FAILED)?
            .try_send(value)
            .map_err(|_| FAILED.to_owned())
    }
    fn response(
        &self,
        cancel: &AtomicBool,
        deadline: Instant,
        matches: impl Fn(&Value) -> bool,
    ) -> Result<Value, String> {
        loop {
            check(cancel, deadline)?;
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(value) => {
                    let value = value?;
                    if matches(&value) {
                        return Ok(value);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(FAILED.into()),
            }
        }
    }
}

fn list_cli(
    connection: &ChatConnection,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<String>, String> {
    let run = PrivateRun::new()?;
    let mut command = Command::new(resolve_executable(&connection.executable));
    command.current_dir(&run.0);
    let codex = connection.kind == ConnectionKind::CodexCli;
    if codex {
        command.args(["app-server", "--listen", "stdio://"]);
    } else {
        command.args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--setting-sources",
            "",
            "--no-session-persistence",
        ]);
    }
    let process = CatalogProcess::spawn(command)?;
    let mut models = Vec::new();
    if codex {
        process.send(json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"sparkline_catalog","version":env!("CARGO_PKG_VERSION")},"capabilities":{}}}))?;
        let init = process.response(cancel, deadline, |v| v.get("id") == Some(&json!(1)))?;
        if init.get("result").is_none() || init.get("error").is_some() {
            return Err(FAILED.into());
        }
        process.send(json!({"method":"initialized"}))?;
        let mut next = None;
        let mut seen = HashSet::new();
        for page in 0..MAX_PAGES {
            let id = page + 2;
            process.send(json!({"id":id,"method":"model/list","params":{"limit":100,"cursor":next,"includeHidden":false}}))?;
            let reply = process.response(cancel, deadline, |v| v.get("id") == Some(&json!(id)))?;
            let result = reply.get("result").ok_or(FAILED)?;
            let entries = result.get("data").and_then(Value::as_array).ok_or(FAILED)?;
            for entry in entries {
                if entry.get("hidden").and_then(Value::as_bool) != Some(true) {
                    push(
                        &mut models,
                        entry.get("model").and_then(Value::as_str).ok_or(FAILED)?,
                    )?;
                }
            }
            next = cursor(result.get("nextCursor"), &mut seen)?;
            if next.is_none() {
                return Ok(models);
            }
        }
        Err("Model catalog exceeds supported page limit".into())
    } else {
        process.send(json!({"type":"control_request","request_id":"sparkline-models","request":{"subtype":"initialize","hooks":{}}}))?;
        let reply = process.response(cancel, deadline, |v| {
            v.get("type").and_then(Value::as_str) == Some("control_response")
                && v.pointer("/response/request_id").and_then(Value::as_str)
                    == Some("sparkline-models")
        })?;
        if reply.pointer("/response/subtype").and_then(Value::as_str) != Some("success") {
            return Err(FAILED.into());
        }
        let entries = reply
            .pointer("/response/response/models")
            .and_then(Value::as_array)
            .ok_or(FAILED)?;
        for entry in entries {
            push(
                &mut models,
                entry.get("value").and_then(Value::as_str).ok_or(FAILED)?,
            )?;
        }
        Ok(models)
    }
}

fn list_http(
    connection: &ChatConnection,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
    deadline: Instant,
) -> Result<Vec<String>, String> {
    let generation = endpoint(connection)?;
    let anthropic = connection.kind == ConnectionKind::AnthropicCompatible;
    let suffix = if anthropic {
        "/messages"
    } else {
        "/chat/completions"
    };
    let url = format!(
        "{}/models",
        generation
            .strip_suffix(suffix)
            .ok_or("Invalid model endpoint")?
    );
    let mut models = Vec::new();
    let mut next = None;
    let mut seen = HashSet::new();
    let mut total = 0;
    for _ in 0..MAX_PAGES {
        check(cancel, deadline)?;
        let seconds = deadline
            .saturating_duration_since(Instant::now())
            .as_secs()
            .max(1);
        let agent = crate::assistant::chat_http::agent(&url, Some(seconds), cancel.clone());
        let mut request = agent.get(&url);
        if anthropic {
            request = request
                .header("anthropic-version", "2023-06-01")
                .query("limit", "100");
        }
        if let Some(cursor) = &next {
            request = request.query("after_id", cursor);
        }
        if let Some(secret) = &secret {
            let key = secret.expose().map_err(|_| "Invalid AI credential")?;
            request = if anthropic {
                request.header("x-api-key", key)
            } else {
                request.header("Authorization", &format!("Bearer {key}"))
            };
        }
        let response = request.call().map_err(|_| FAILED.to_owned())?;
        let remaining = MAX_BYTES - total;
        let mut bytes = Vec::new();
        response
            .into_body()
            .into_with_config()
            .limit((remaining + 1) as u64)
            .reader()
            .read_to_end(&mut bytes)
            .map_err(|_| FAILED.to_owned())?;
        total += bytes.len();
        if total > MAX_BYTES {
            return Err("Model catalog exceeds supported byte limit".into());
        }
        check(cancel, deadline)?;
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid model list JSON")?;
        let entries = body
            .get("data")
            .or_else(|| body.get("models"))
            .and_then(Value::as_array)
            .ok_or(FAILED)?;
        for entry in entries {
            let id = entry
                .as_str()
                .or_else(|| {
                    entry
                        .get("id")
                        .or_else(|| entry.get("name"))
                        .and_then(Value::as_str)
                })
                .ok_or(FAILED)?;
            push(&mut models, id)?;
        }
        let more = match body.get("has_more") {
            None => false,
            Some(value) => value.as_bool().ok_or("Invalid model catalog pagination")?,
        };
        if !more {
            return Ok(models);
        }
        if !anthropic {
            return Err("Provider uses unsupported model catalog pagination".into());
        }
        next = cursor(body.get("last_id"), &mut seen)?;
        if next.is_none() {
            return Err("Model catalog omitted its pagination cursor".into());
        }
    }
    Err("Model catalog exceeds supported page limit".into())
}

#[cfg(test)]
mod tests;
