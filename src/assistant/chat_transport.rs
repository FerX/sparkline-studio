//! Bounded provider transports. Called only by host-owned background workers.
use super::application::compact_read::ReadSnapshot;
use super::chat::{ChatConnection, ChatReply, ConnectionKind, RejectedReply};
use super::chat_context::{ReportedTokens, SchemaScope};
use super::chat_failure::{CliFailure, TurnFailureCategory};
use super::chat_read_door::DoorEndpoint;
use super::image_attachment::ImageAttachment;
use super::{ProviderSecret, MAX_RESPONSE_BYTES};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
#[cfg(test)]
use std::time::Instant;

const MAX_INPUT: usize = 512 * 1024;
const MAX_STDERR: usize = 64 * 1024;

static LIVE_REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Only fixtures sharing the process-wide transport quota serialize; production is unchanged.
#[cfg(test)]
pub(crate) fn test_request_guard() -> std::sync::MutexGuard<'static, ()> {
    static FIXTURES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = FIXTURES.lock().unwrap_or_else(|poison| poison.into_inner());
    let deadline = Instant::now() + Duration::from_secs(5);
    while LIVE_REQUESTS.load(Ordering::Acquire) != 0 {
        assert!(
            Instant::now() < deadline,
            "The preceding AI fixture leaked an active transport request"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    guard
}

struct RequestPermit;
impl RequestPermit {
    fn acquire() -> Result<Self, String> {
        LIVE_REQUESTS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 4).then_some(n + 1)
            })
            .map_err(|_| "AI requests are busy; wait for cancellation to finish")?;
        Ok(Self)
    }
}
impl Drop for RequestPermit {
    fn drop(&mut self) {
        LIVE_REQUESTS.fetch_sub(1, Ordering::AcqRel);
    }
}

struct PrivateRun(PathBuf);
impl PrivateRun {
    fn new() -> Result<Self, String> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "Could not allocate a private chat run")?;
        let id: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("sparkline-chat-{id}"));
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder
            .create(&path)
            .map_err(|_| "Could not create a private chat directory")?;
        Ok(Self(path))
    }
}
impl Drop for PrivateRun {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Group cleanup is off the render thread. Kill descendants even if the leader exited.
fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // A new process group is installed before spawn; never target our own group.
        if let Ok(pid) = i32::try_from(child.id()) {
            unsafe {
                kill(-pid, 9);
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = crate::process_window::hide_console(&mut Command::new("taskkill"))
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

fn capture(
    mut pipe: impl Read,
    limit: usize,
    overflow: Option<Arc<AtomicBool>>,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = pipe
            .read(&mut chunk)
            .map_err(|_| "Could not read CLI output")?;
        if count == 0 {
            break;
        }
        let remaining = limit.saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..count.min(remaining)]);
        if count > remaining {
            if let Some(flag) = &overflow {
                flag.store(true, Ordering::Release);
            }
            // Keep draining stderr; stdout overflow asks the supervisor to kill.
        }
    }
    Ok(bytes)
}

pub fn generate(
    connection: &ChatConnection,
    input: &str,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
) -> Result<ChatReply, String> {
    generate_scoped(connection, input, secret, cancel, &SchemaScope::all())
}

pub fn generate_scoped(
    connection: &ChatConnection,
    input: &str,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
    scope: &SchemaScope,
) -> Result<ChatReply, String> {
    generate_with_images(connection, input, secret, cancel, scope, &[])
}

pub fn supports_images(kind: ConnectionKind) -> bool {
    !matches!(kind, ConnectionKind::ClaudeCli | ConnectionKind::CustomCli)
}

/// What a request established even when it fails: the declared consumption,
/// where the failure originated and, for a refused reply, the reply itself.
#[derive(Debug, Default)]
pub struct Observed {
    pub usage: Option<ReportedTokens>,
    pub failure: Option<TurnFailureCategory>,
    pub cli_failure: Option<CliFailure>,
    /// The reply the reader refused, for a correction request in the same turn.
    /// Set only together with `InvalidReply`; it never enters a record.
    pub rejected: Option<RejectedReply>,
}
impl Observed {
    fn fail_cli<T>(
        &mut self,
        category: TurnFailureCategory,
        cause: CliFailure,
    ) -> Result<T, String> {
        self.failure = Some(category);
        self.cli_failure = Some(cause);
        Err(cause.message())
    }

    fn fail<T>(
        &mut self,
        category: TurnFailureCategory,
        message: impl Into<String>,
    ) -> Result<T, String> {
        self.failure = Some(category);
        self.cli_failure = None;
        Err(message.into())
    }
}

pub fn generate_with_images(
    connection: &ChatConnection,
    input: &str,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
    scope: &SchemaScope,
    images: &[ImageAttachment],
) -> Result<ChatReply, String> {
    let mut observed = Observed::default();
    generate_observed(
        connection,
        input,
        secret,
        cancel,
        scope,
        images,
        &mut observed,
    )
}

pub fn generate_observed(
    connection: &ChatConnection,
    input: &str,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
    scope: &SchemaScope,
    images: &[ImageAttachment],
    observed: &mut Observed,
) -> Result<ChatReply, String> {
    generate_observed_with_reads(
        connection, input, secret, cancel, scope, images, None, observed,
    )
}

/// As `generate_observed`; CLI connections that support it also receive the
/// read-only MCP door over `reads` for this one provider call.
#[allow(clippy::too_many_arguments)]
pub fn generate_observed_with_reads(
    connection: &ChatConnection,
    input: &str,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
    scope: &SchemaScope,
    images: &[ImageAttachment],
    reads: Option<ReadSnapshot<'_>>,
    observed: &mut Observed,
) -> Result<ChatReply, String> {
    *observed = Observed::default();
    if !images.is_empty() && !supports_images(connection.kind) {
        return Err("This CLI connection does not support reference images. Choose Codex CLI or a vision-capable API model".into());
    }
    let _permit = RequestPermit::acquire()?;
    connection.validate()?;
    if input.len() > MAX_INPUT {
        return observed.fail(
            TurnFailureCategory::ContextLimit,
            super::chat_failure::TRANSPORT_CONTEXT_EXCEEDED,
        );
    }
    if cancel.load(Ordering::Acquire) {
        return observed.fail(TurnFailureCategory::Cancelled, "Chat request cancelled");
    }
    let reply = if connection.is_cli() {
        generate_cli(connection, input, cancel, scope, images, reads, observed)
    } else {
        generate_http(connection, input, secret, cancel, scope, images, observed)
    };
    if cancel.load(Ordering::Acquire) {
        observed.rejected = None;
        return observed.fail(TurnFailureCategory::Cancelled, "Chat request cancelled");
    }
    reply
}

fn configure_cli(
    command: &mut Command,
    connection: &ChatConnection,
    scope: &SchemaScope,
    door: Option<&DoorEndpoint>,
) -> Result<(), String> {
    let toml = |value: Value| value.to_string();
    match connection.kind {
        ConnectionKind::CodexCli => {
            command.args([
                "-c",
                "features.shell_tool=false",
                "-c",
                "web_search=\"disabled\"",
            ]);
            if let Some(door) = door {
                let server = super::chat_read_door::SERVER_NAME;
                command
                    .arg("-c")
                    .arg(format!(
                        "mcp_servers.{server}.command={}",
                        toml(json!(door.relay.to_string_lossy()))
                    ))
                    .arg("-c")
                    .arg(format!(
                        "mcp_servers.{server}.args={}",
                        toml(json!(door.relay_args()))
                    ))
                    .arg("-c")
                    .arg(format!("mcp_servers.{server}.required=true"));
            }
            command.args([
                "exec",
                "--ignore-user-config",
                "--json",
                "--skip-git-repo-check",
                "--ephemeral",
                "--sandbox",
                "read-only",
                "--color",
                "never",
            ]);
            if !connection.model.trim().is_empty() {
                command.args(["--model", &connection.model]);
            }
            if !connection.reasoning_effort.is_empty() {
                command.args([
                    "-c",
                    &format!("model_reasoning_effort=\"{}\"", connection.reasoning_effort),
                ]);
            }
            command.arg("-");
        }
        ConnectionKind::ClaudeCli => {
            let servers = match door {
                Some(door) => json!({"mcpServers":{super::chat_read_door::SERVER_NAME:{
                    "type":"stdio","command":door.relay.to_string_lossy(),"args":door.relay_args()}}}),
                None => json!({"mcpServers":{}}),
            };
            command
                .args(["--print", "--output-format", "json", "--json-schema"])
                .arg(scope.schema().to_string())
                .args(["--tools", "", "--strict-mcp-config", "--mcp-config"])
                .arg(servers.to_string())
                .args(["--setting-sources", "", "--no-session-persistence"]);
            if door.is_some() {
                command
                    .arg("--allowedTools")
                    .arg(DoorEndpoint::claude_tool_names());
            }
            if !connection.model.trim().is_empty() {
                command.args(["--model", &connection.model]);
            }
        }
        ConnectionKind::CustomCli => {
            // Arguments are already an argv vector. The prompt is delivered through stdin.
            command.args(
                connection
                    .arguments
                    .iter()
                    .map(|arg| arg.replace("{model}", &connection.model)),
            );
        }
        _ => return Err("This profile is not a CLI connection".into()),
    }
    Ok(())
}

fn generate_cli(
    connection: &ChatConnection,
    input: &str,
    cancel: &AtomicBool,
    scope: &SchemaScope,
    images: &[ImageAttachment],
    reads: Option<ReadSnapshot<'_>>,
    observed: &mut Observed,
) -> Result<ChatReply, String> {
    let media_started = std::time::SystemTime::now();
    let run = PrivateRun::new()?;
    let call = CliCall {
        connection,
        input,
        cancel,
        scope,
        images,
        media_started,
        run: &run,
    };
    match reads.filter(|_| {
        matches!(
            connection.kind,
            ConnectionKind::CodexCli | ConnectionKind::ClaudeCli
        )
    }) {
        Some(snapshot) => super::chat_read_door::with_door(snapshot, &run.0, cancel, |door| {
            run_cli(&call, door, observed)
        }),
        None => run_cli(&call, None, observed),
    }
}

struct CliCall<'a> {
    connection: &'a ChatConnection,
    input: &'a str,
    cancel: &'a AtomicBool,
    scope: &'a SchemaScope,
    images: &'a [ImageAttachment],
    media_started: std::time::SystemTime,
    run: &'a PrivateRun,
}

fn run_cli(
    call: &CliCall<'_>,
    door: Option<&DoorEndpoint>,
    observed: &mut Observed,
) -> Result<ChatReply, String> {
    let CliCall {
        connection,
        input,
        cancel,
        scope,
        images,
        media_started,
        run,
    } = *call;
    let executable = resolve_executable(&connection.executable);
    let mut command = Command::new(executable);
    crate::process_window::hide_console(&mut command);
    configure_cli(&mut command, connection, scope, door)?;
    for (index, image) in images.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Chat request cancelled".into());
        }
        let path = run
            .0
            .join(format!("reference-{index}.{}", image.extension()));
        std::fs::write(&path, image.bytes()).map_err(|_| "Could not stage reference image")?;
        command.arg("--image").arg(path);
    }

    command
        .current_dir(&run.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = match spawn_cli(&mut command) {
        Ok(child) => child,
        Err(error) => {
            return observed.fail_cli(
                TurnFailureCategory::ProcessStart,
                if error.kind() == std::io::ErrorKind::NotFound {
                    CliFailure::Missing
                } else {
                    CliFailure::Start
                },
            )
        }
    };
    let stdout = child.stdout.take().ok_or("CLI stdout is unavailable")?;
    let stderr = child.stderr.take().ok_or("CLI stderr is unavailable")?;
    let stdin = child.stdin.take().ok_or("CLI stdin is unavailable")?;
    let overflow = Arc::new(AtomicBool::new(false));
    let flag = overflow.clone();
    let out = std::thread::spawn(move || capture(stdout, MAX_RESPONSE_BYTES, Some(flag)));
    let err = std::thread::spawn(move || capture(stderr, MAX_STDERR, None));
    let media_rules = if connection.kind == ConnectionKind::CodexCli {
        "\nFor an explicitly requested raster mockup/concept, you may use the built-in image_gen/image generation tool if available. Shell, MCP, external scripts and API fallback remain forbidden. Generate the actual image, then return the same strict JSON reply with an explanatory message, empty actions/operations and read:null. Generation is standalone; SparkLine offers native reference and insertion controls. Never claim the image was inserted. Do not include file paths or image bytes in the reply: SparkLine admits actual output files from this run. Never claim raster output is SVG or exact geometry. If unavailable, explain without claiming success. Ordinary CAD edits never require image generation."
    } else {
        ""
    };
    let (instructions, media_rules) = match door {
        Some(_) => (
            super::chat_schema::with_read_door(&scope.instructions())?,
            media_rules.replacen("Shell, MCP,", "Shell, other MCP servers,", 1),
        ),
        None => (scope.instructions(), media_rules.to_owned()),
    };
    let payload = format!("{}{}\n\n{}", instructions, media_rules, input);
    let writer = std::thread::spawn(move || {
        let mut stdin = stdin;
        stdin.write_all(payload.as_bytes())
    });
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            break Err(None);
        }
        if overflow.load(Ordering::Acquire) {
            break Err(Some(CliFailure::ResponseLimit));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break Err(Some(CliFailure::Observe)),
        }
    };
    kill_tree(&mut child);
    let _ = child.wait();
    let _ = writer.join();
    let bytes = out.join().map_err(|_| "CLI output worker stopped")??;
    let diagnostic = err.join().map_err(|_| "CLI diagnostic worker stopped")??;
    #[cfg(test)]
    probe_raw_output(&bytes);
    observed.usage = declared_usage(connection.kind, &bytes);
    if overflow.load(Ordering::Acquire) {
        return observed.fail_cli(
            TurnFailureCategory::ResponseLimit,
            CliFailure::ResponseLimit,
        );
    }
    let status = match status {
        Ok(status) => status,
        Err(None) => {
            return observed.fail(TurnFailureCategory::Cancelled, "Chat request cancelled")
        }
        Err(Some(cause)) => return observed.fail_cli(TurnFailureCategory::ProcessExit, cause),
    };
    if !status.success() {
        // Only closed guidance may leave this boundary; never echo agent diagnostics.
        let cause = cli_failure_guidance(connection.kind, &diagnostic)
            .or_else(|| cli_failure_guidance(connection.kind, &bytes))
            .unwrap_or_else(|| status.code().map_or(CliFailure::Signal, CliFailure::Exit));
        return observed.fail_cli(TurnFailureCategory::ProcessExit, cause);
    }
    let mut reply = match decode_cli(connection.kind, &bytes) {
        Ok(reply) => reply,
        Err(failure) => {
            observed.rejected = failure.rejected;
            observed.failure = Some(failure.category);
            observed.cli_failure = failure.cli;
            return Err(failure.message);
        }
    };
    if connection.kind == ConnectionKind::CodexCli {
        reply.generated_images = super::generated_media::collect(
            &super::generated_media::codex_output_root()?,
            &bytes,
            media_started,
            cancel,
        )?;
        if !reply.generated_images.is_empty()
            && (reply.has_reads()
                || !reply.actions.is_empty()
                || !reply.operations.is_empty()
                || reply.python.is_some()
                || reply.task.is_some()
                || !reply.symbol_choices.is_empty())
        {
            return observed.fail(
                TurnFailureCategory::InvalidReply,
                "Generate a concept separately from document operations or reads",
            );
        }
    }
    Ok(reply)
}

/// Live studies keep the exact program output; production builds never write it.
#[cfg(test)]
fn probe_raw_output(bytes: &[u8]) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if let Some(directory) = std::env::var_os("SPARKLINE_PROBE_RAW_DIR") {
        let index = NEXT.fetch_add(1, Ordering::AcqRel);
        let name = format!("raw-{}-{index:03}.jsonl", std::process::id());
        let _ = std::fs::write(Path::new(&directory).join(name), bytes);
    }
}

fn cli_failure_guidance(kind: ConnectionKind, bytes: &[u8]) -> Option<CliFailure> {
    let diagnostic = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if [
        "unexpected argument",
        "unrecognized option",
        "unknown option",
        "unknown flag",
        "unknown argument",
    ]
    .iter()
    .any(|s| diagnostic.contains(s))
    {
        return Some(CliFailure::UnsupportedOption);
    }
    if [
        "not logged in",
        "not authenticated",
        "authentication failed",
        "authentication_error",
        "invalid api key",
        "unauthorized",
        "login required",
    ]
    .iter()
    .any(|s| diagnostic.contains(s))
    {
        return Some(match kind {
            ConnectionKind::CodexCli => CliFailure::CodexAuth,
            ConnectionKind::ClaudeCli => CliFailure::ClaudeAuth,
            _ => CliFailure::Authentication,
        });
    }
    if [
        "not inside a trusted directory",
        "not inside a git repository",
    ]
    .iter()
    .any(|s| diagnostic.contains(s))
    {
        return Some(CliFailure::Directory);
    }
    if [
        "model_not_found",
        "unknown model",
        "model is not supported",
        "model not found",
    ]
    .iter()
    .any(|s| diagnostic.contains(s))
    {
        return Some(CliFailure::Model);
    }
    None
}

pub fn decode_cli_reply(kind: ConnectionKind, bytes: &[u8]) -> Result<ChatReply, String> {
    decode_cli(kind, bytes).map_err(|failure| failure.message)
}

/// Why program output gave no reply. `rejected` is set when a reply text arrived
/// and the strict reader refused it.
#[derive(Debug)]
struct DecodeFailure {
    category: TurnFailureCategory,
    cli: Option<CliFailure>,
    message: String,
    rejected: Option<RejectedReply>,
}
impl DecodeFailure {
    fn event(cause: CliFailure) -> Self {
        Self {
            category: TurnFailureCategory::ProviderEvent,
            message: cause.message(),
            cli: Some(cause),
            rejected: None,
        }
    }
}

/// Reads one reply text with the strict reader, keeping what it refused.
fn read_reply(text: &[u8]) -> Result<ChatReply, DecodeFailure> {
    ChatReply::read(text).map_err(|rejection| DecodeFailure {
        category: TurnFailureCategory::InvalidReply,
        cli: None,
        message: rejection.message(),
        rejected: Some(RejectedReply::new(rejection, text)),
    })
}

/// Consumption declared by the program's own envelope, valid reply or not.
fn declared_usage(kind: ConnectionKind, bytes: &[u8]) -> Option<ReportedTokens> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    let usage = |envelope: Value| {
        envelope
            .get("usage")
            .and_then(|value| ReportedTokens::parse(kind, value))
    };
    match kind {
        ConnectionKind::ClaudeCli => usage(serde_json::from_slice(bytes).ok()?),
        ConnectionKind::CodexCli => bytes
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .rfind(|event| event.get("type").and_then(Value::as_str) == Some("turn.completed"))
            .and_then(usage),
        _ => None,
    }
}

fn decode_cli(kind: ConnectionKind, bytes: &[u8]) -> Result<ChatReply, DecodeFailure> {
    let event = DecodeFailure::event;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(DecodeFailure {
            category: TurnFailureCategory::ResponseLimit,
            cli: Some(CliFailure::ReplyLimit),
            message: CliFailure::ReplyLimit.message(),
            rejected: None,
        });
    }
    if kind == ConnectionKind::ClaudeCli {
        let envelope: Value =
            serde_json::from_slice(bytes).map_err(|_| event(CliFailure::ClaudeJson))?;
        if envelope.get("is_error").and_then(Value::as_bool) == Some(true) {
            return Err(event(
                cli_failure_guidance(kind, bytes).unwrap_or(CliFailure::ClaudeFailed),
            ));
        }
        let Some(reply) = envelope.get("structured_output") else {
            // Success prose without the structured part is a reply in the wrong form.
            let prose = envelope.get("result").and_then(Value::as_str).unwrap_or("");
            let defect = if prose.trim().is_empty() {
                super::chat_failure::ReplyDefect::Empty
            } else {
                super::chat_failure::ReplyDefect::Prose
            };
            let message = "Claude returned no structured reply. Check its login and schema support";
            return Err(DecodeFailure {
                category: TurnFailureCategory::InvalidReply,
                cli: None,
                message: message.into(),
                rejected: Some(RejectedReply::new(
                    super::chat::ReplyRejection {
                        defect,
                        detail: message.into(),
                    },
                    prose.as_bytes(),
                )),
            });
        };
        let mut reply =
            read_reply(&serde_json::to_vec(reply).map_err(|_| event(CliFailure::ClaudeReply))?)?;
        reply.reported_tokens = envelope
            .get("usage")
            .and_then(|v| ReportedTokens::parse(kind, v));
        Ok(reply)
    } else if kind == ConnectionKind::CodexCli {
        // Strict raw JSON supports verified wrappers; actual Codex uses bounded JSONL.
        if let Ok(reply) = ChatReply::parse(bytes) {
            return Ok(reply);
        }
        let mut final_message = None;
        let mut completed = false;
        let mut usage = None;
        for line in bytes
            .split(|b| *b == b'\n')
            .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        {
            let value: Value =
                serde_json::from_slice(line).map_err(|_| event(CliFailure::CodexJson))?;
            if completed {
                return Err(event(CliFailure::CodexTrailing));
            }
            match value.get("type").and_then(Value::as_str) {
                Some("turn.failed" | "error") => return Err(event(CliFailure::CodexFailed)),
                Some("turn.completed") => {
                    completed = true;
                    usage = value
                        .get("usage")
                        .and_then(|v| ReportedTokens::parse(kind, v));
                }
                Some("item.completed")
                    if value.pointer("/item/type").and_then(Value::as_str)
                        == Some("agent_message") =>
                {
                    final_message = Some(
                        value
                            .pointer("/item/text")
                            .and_then(Value::as_str)
                            .ok_or_else(|| event(CliFailure::CodexMessage))?
                            .to_owned(),
                    );
                }
                Some(
                    "thread.started" | "turn.started" | "item.started" | "item.updated"
                    | "item.completed",
                ) => {}
                _ => return Err(event(CliFailure::CodexEvent)),
            }
        }
        if !completed {
            return Err(event(CliFailure::CodexIncomplete));
        }
        let mut reply = read_reply(
            final_message
                .ok_or_else(|| event(CliFailure::CodexEmpty))?
                .as_bytes(),
        )?;
        reply.reported_tokens = usage;
        Ok(reply)
    } else {
        read_reply(bytes)
    }
}

fn spawn_cli(command: &mut Command) -> std::io::Result<Child> {
    // Some Unix emulators report a failed launch as exit 127, also a valid CLI exit.
    // Reject clear errors on resolved paths only. The OS still checks the actual launch.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = Path::new(command.get_program());
        if path.is_absolute() {
            let metadata = std::fs::metadata(path)?;
            if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
        }
    }
    command.spawn()
}

/// GUI launches often omit user-local executable directories from PATH.
fn resolve_executable(configured: &str) -> PathBuf {
    let path = Path::new(configured);
    if path.components().count() != 1 {
        return path.to_path_buf();
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            let candidate = directory.join(path);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        for directory in [".local/bin", ".cargo/bin"] {
            let candidate = Path::new(&home).join(directory).join(path);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    path.to_path_buf()
}

fn endpoint(connection: &ChatConnection) -> Result<String, String> {
    let suffix = if connection.kind == ConnectionKind::AnthropicCompatible {
        "/messages"
    } else {
        "/chat/completions"
    };
    let base = connection.endpoint.trim().trim_end_matches('/');
    let url = if base.ends_with(suffix) {
        base.to_string()
    } else {
        format!("{base}{suffix}")
    };
    let parsed: ureq::http::Uri = url.parse().map_err(|_| "Invalid AI endpoint URL")?;
    let host = parsed.host().ok_or("AI endpoint needs a host")?;
    let loopback = host == "localhost" || host == "127.0.0.1" || host == "[::1]";
    if parsed.scheme_str() != Some("https") && !(parsed.scheme_str() == Some("http") && loopback) {
        return Err("AI endpoints require HTTPS, except explicit loopback HTTP servers".into());
    }
    if parsed.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err("Credentials must not be embedded in an endpoint URL".into());
    }
    Ok(url)
}

fn image_content(input: &str, images: &[ImageAttachment], anthropic: bool) -> Value {
    if images.is_empty() {
        return json!(input);
    }
    let mut parts = vec![json!({"type":"text","text":input})];
    for image in images {
        parts.push(json!({"type":"text","text":image.descriptor().to_string()}));
        let data = crate::svg_io::base64(image.bytes());
        parts.push(if anthropic {
            json!({"type":"image","source":{"type":"base64","media_type":image.mime(),"data":data}})
        } else {
            json!({"type":"image_url","image_url":{"url":format!("data:{};base64,{data}",image.mime())}})
        });
    }
    Value::Array(parts)
}

fn generate_http(
    connection: &ChatConnection,
    input: &str,
    secret: Option<ProviderSecret>,
    cancel: &Arc<AtomicBool>,
    scope: &SchemaScope,
    images: &[ImageAttachment],
    observed: &mut Observed,
) -> Result<ChatReply, String> {
    let endpoint = endpoint(connection)?;
    let agent = super::chat_http::agent(&endpoint, None, cancel.clone());
    let anthropic = connection.kind == ConnectionKind::AnthropicCompatible;
    let content = image_content(input, images, anthropic);
    let mut body = if anthropic {
        json!({"model":connection.model,"max_tokens":8192,"system":scope.instructions(),"messages":[{"role":"user","content":content}]})
    } else {
        json!({"model":connection.model,"messages":[{"role":"system","content":scope.instructions()},{"role":"user","content":content}]})
    };
    if !anthropic && !connection.reasoning_effort.is_empty() {
        if !connection
            .reasoning_levels()
            .contains(&connection.reasoning_effort.as_str())
        {
            return Err("The selected reasoning level is not supported by this API adapter".into());
        }
        body["reasoning_effort"] = json!(connection.reasoning_effort);
    }
    let mut request = agent
        .post(&endpoint)
        .header("Content-Type", "application/json");
    if anthropic {
        request = request.header("anthropic-version", "2023-06-01");
    }
    if let Some(secret) = &secret {
        let key = secret
            .expose()
            .map_err(|_| "The AI credential is invalid")?;
        request = if anthropic {
            request.header("x-api-key", key)
        } else {
            request.header("Authorization", &format!("Bearer {key}"))
        };
    }
    use super::chat_failure::{FailureKind, FailureStage, HttpFailure};
    // Everything that fails before a readable envelope is a transport failure.
    observed.failure = Some(TurnFailureCategory::Http);
    let response = request
        .config()
        .http_status_as_error(false)
        .build()
        .send_json(&body)
        .map_err(|error| {
            HttpFailure::transport(
                &error,
                cancel.load(Ordering::Acquire),
                FailureStage::Request,
            )
            .message()
        })?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let mut bytes = Vec::new();
        let mut reader = response
            .into_body()
            .into_with_config()
            .limit(16 * 1024 + 1)
            .reader();
        let mut chunk = [0u8; 1024];
        while bytes.len() <= 16 * 1024 {
            if cancel.load(Ordering::Acquire) {
                return Err(
                    HttpFailure::new(FailureKind::Cancelled, FailureStage::Receive).message(),
                );
            }
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(_) => {
                    bytes.clear();
                    break;
                }
            }
        }
        if bytes.len() > 16 * 1024 {
            bytes.clear();
        }
        return Err(HttpFailure::http(status, &bytes).message());
    }
    let mut reader = response
        .into_body()
        .into_with_config()
        .limit((MAX_RESPONSE_BYTES + 1) as u64)
        .reader();
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Chat request cancelled".into());
        }
        let n = reader
            .read(&mut chunk)
            .map_err(|error| HttpFailure::read(&error, cancel.load(Ordering::Acquire)).message())?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > MAX_RESPONSE_BYTES {
            return observed.fail(
                TurnFailureCategory::ResponseLimit,
                "AI response exceeded the supported byte limit",
            );
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    observed.failure = Some(TurnFailureCategory::InvalidReply);
    let envelope: Value = serde_json::from_slice(&bytes).map_err(|_| "AI returned invalid JSON")?;
    observed.usage = envelope
        .get("usage")
        .and_then(|v| ReportedTokens::parse(connection.kind, v));
    let text = if anthropic {
        envelope
            .get("content")
            .and_then(Value::as_array)
            .and_then(|parts| {
                parts
                    .iter()
                    .find_map(|p| p.get("text").and_then(Value::as_str))
            })
    } else {
        envelope
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
    }
    .ok_or("AI response contained no supported text reply")?;
    let mut reply = match read_reply(text.as_bytes()) {
        Ok(reply) => reply,
        Err(failure) => {
            observed.rejected = failure.rejected;
            return Err(failure.message);
        }
    };
    reply.reported_tokens = observed.usage.clone();
    observed.failure = None;
    Ok(reply)
}

/// Explicit model discovery. Failure leaves manual model entry available.
mod models;
pub use models::list_models;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http_failures_keep_status_without_echoing_provider_content() {
        use super::super::chat_failure::{FailureKind, HttpFailure};
        use std::net::TcpListener;
        for kind in [
            ConnectionKind::OpenAiCompatible,
            ConnectionKind::AnthropicCompatible,
        ] {
            for (status, body, category) in [
                (
                    401,
                    r#"{"error":{"message":"sk-private prompt"}}"#.to_string(),
                    FailureKind::Authentication,
                ),
                (403, "<html>private</html>".into(), FailureKind::Permission),
                (
                    404,
                    r#"{"error":{"code":"model_not_found"}}"#.into(),
                    FailureKind::Model,
                ),
                (
                    429,
                    r#"{"error":{"code":"insufficient_quota"}}"#.into(),
                    FailureKind::Quota,
                ),
                (429, "{}".into(), FailureKind::RateLimit),
                (500, "private".repeat(5000), FailureKind::Server),
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap();
                let server = std::thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut bytes = Vec::new();
                    let mut chunk = [0; 4096];
                    loop {
                        let n = stream.read(&mut chunk).unwrap();
                        if n == 0 {
                            break;
                        }
                        bytes.extend_from_slice(&chunk[..n]);
                        if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                            let headers =
                                String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                            let length: usize = headers
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length: "))
                                .unwrap()
                                .trim()
                                .parse()
                                .unwrap();
                            if bytes.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    let _ = write!(stream, "HTTP/1.1 {status} Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                });
                let mut connection = ChatConnection::codex();
                connection.kind = kind;
                connection.endpoint = format!("http://{addr}/v1");
                connection.model = "synthetic".into();
                let error = generate_http(
                    &connection,
                    "synthetic",
                    None,
                    &Arc::new(AtomicBool::new(false)),
                    &SchemaScope::probe(),
                    &[],
                    &mut Observed::default(),
                )
                .unwrap_err();
                let failure = HttpFailure::from_message(&error).unwrap();
                assert_eq!(failure.status, Some(status));
                assert_eq!(failure.category, category);
                assert!(!error.contains("private"));
                server.join().unwrap();
            }
        }
    }

    #[test]
    fn process_request_quota_refuses_fifth_request_and_releases_capacity() {
        let _request_guard = test_request_guard();
        let mut permits: Vec<_> = (0..4).map(|_| RequestPermit::acquire().unwrap()).collect();
        assert!(RequestPermit::acquire().is_err());
        permits.pop();
        assert!(RequestPermit::acquire().is_ok());
        drop(permits);
        assert_eq!(LIVE_REQUESTS.load(Ordering::Acquire), 0);
    }
    #[test]
    fn codex_jsonl_usage_is_transport_owned_and_requires_a_completed_turn() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let message =
            json!({"message":"Connected","actions":[],"operations":[],"read":null}).to_string();
        let events = [
            json!({"type":"thread.started","thread_id":"fixture"}),
            json!({"type":"item.completed","item":{"type":"agent_message","text":message}}),
            json!({"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":80,"output_tokens":10}}),
        ];
        let raw = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let reply = decode_cli_reply(ConnectionKind::CodexCli, raw.as_bytes()).unwrap();
        assert_eq!(reply.reported_tokens.unwrap().input, 100);
        assert!(
            decode_cli_reply(ConnectionKind::CodexCli, events[1].to_string().as_bytes()).is_err()
        );
        assert!(decode_cli_reply(
            ConnectionKind::CodexCli,
            format!("{raw}\n{}", events[1]).as_bytes()
        )
        .is_err());
        let failed = raw.replace("turn.completed", "turn.failed");
        assert!(decode_cli_reply(ConnectionKind::CodexCli, failed.as_bytes()).is_err());
        assert!(ChatReply::parse(br#"{"message":"fake","actions":[],"read":null,"reported_tokens":{"input":1,"output":0,"cached_input":0}}"#).is_err());
    }

    #[test]
    #[ignore = "Explicit real Codex context and token-accounting qualification"]
    fn real_codex_context_probe_reports_transport_usage() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let connection = ChatConnection::codex();
        let scope = SchemaScope::default();
        let input = "Connection test only. Return message Connected, actions [], operations [], read null. Do not read files or run tools.";
        let estimate =
            super::super::chat_context::InputEstimate::measure(connection.kind, input, &scope);
        let reply = generate_scoped(
            &connection,
            input,
            None,
            &Arc::new(AtomicBool::new(false)),
            &scope,
        )
        .unwrap();
        let reported = reply
            .reported_tokens
            .expect("Actual Codex must report its token usage");
        assert!(reported.input > 0 && reported.output > 0);
        assert!(reported.cached_input <= reported.input);
        println!("application_bytes={} estimated_input_tokens={} provider_input_tokens={} provider_output_tokens={} provider_cached_input_tokens={}",estimate.total_bytes(),estimate.approximate_tokens,reported.input,reported.output,reported.cached_input);
    }
    #[test]
    fn codex_argv_passes_explicit_model_and_effort_without_changing_claude() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let mut command = Command::new("unused");
        configure_cli(
            &mut command,
            &ChatConnection::codex(),
            &SchemaScope::all(),
            None,
        )
        .unwrap();
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(args.windows(2).any(|w| w == ["--model", "gpt-6.1-terra"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["-c", "model_reasoning_effort=\"medium\""]));
        assert_eq!(args.last(), Some(&"-"));
        let mut claude = Command::new("unused");
        configure_cli(
            &mut claude,
            &ChatConnection::claude(),
            &SchemaScope::all(),
            None,
        )
        .unwrap();
        assert!(!claude
            .get_args()
            .any(|a| a.to_string_lossy().contains("reasoning_effort")));
    }

    #[test]
    fn read_door_reaches_both_clis_only_as_a_named_read_only_server() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let door = DoorEndpoint {
            relay: PathBuf::from("/Apps/Spark \"Line\"/sparkline"),
            ticket: PathBuf::from("/private/run/read-door"),
        };
        let args = |connection: ChatConnection, door: Option<&DoorEndpoint>| {
            let mut command = Command::new("unused");
            configure_cli(&mut command, &connection, &SchemaScope::all(), door).unwrap();
            command
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let codex = args(ChatConnection::codex(), Some(&door));
        let exec = codex.iter().position(|a| a == "exec").unwrap();
        let overrides = &codex[..exec];
        assert!(overrides.contains(&"features.shell_tool=false".to_owned()));
        assert!(overrides.contains(
            &"mcp_servers.sparkline.command=\"/Apps/Spark \\\"Line\\\"/sparkline\"".to_owned()
        ));
        assert!(overrides.contains(
            &"mcp_servers.sparkline.args=[\"--chat-read-relay\",\"/private/run/read-door\"]"
                .to_owned()
        ));
        assert!(overrides.contains(&"mcp_servers.sparkline.required=true".to_owned()));
        assert!(codex.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert!(!args(ChatConnection::codex(), None)
            .iter()
            .any(|a| a.contains("mcp_servers")));

        let claude = args(ChatConnection::claude(), Some(&door));
        let config = &claude[claude.iter().position(|a| a == "--mcp-config").unwrap() + 1];
        let config: Value = serde_json::from_str(config).unwrap();
        assert_eq!(
            config["mcpServers"]["sparkline"]["args"],
            json!(["--chat-read-relay", "/private/run/read-door"])
        );
        assert_eq!(config["mcpServers"].as_object().unwrap().len(), 1);
        assert!(claude
            .windows(2)
            .any(|w| w[0] == "--tools" && w[1].is_empty()));
        assert!(claude.contains(&"--strict-mcp-config".to_owned()));
        let allowed = &claude[claude.iter().position(|a| a == "--allowedTools").unwrap() + 1];
        assert_eq!(allowed, &DoorEndpoint::claude_tool_names());
        let plain = args(ChatConnection::claude(), None);
        assert!(!plain.contains(&"--allowedTools".to_owned()));
        assert!(plain.contains(&"{\"mcpServers\":{}}".to_owned()));
        // The rules state the restriction the door replaces, for every scope.
        for scope in [SchemaScope::default(), SchemaScope::all()] {
            let door_rules =
                super::super::chat_schema::with_read_door(&scope.instructions()).unwrap();
            assert!(!door_rules.contains(super::super::chat_schema::NO_TOOLS_RULE));
            assert!(door_rules.contains("server named sparkline"));
        }
    }

    #[test]
    fn claude_wrapper_requires_structured_result_not_success_prose() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let body = br#"{"is_error":false,"structured_output":{"message":"Which objects?","actions":[],"read":null}}"#;
        assert!(decode_cli_reply(ConnectionKind::ClaudeCli, body).is_ok());
        assert!(decode_cli_reply(
            ConnectionKind::ClaudeCli,
            br#"{"is_error":false,"result":"done"}"#
        )
        .is_err());
        assert!(decode_cli_reply(ConnectionKind::CodexCli, b"```json\n{}\n```").is_err());
    }
    #[test]
    fn refused_reply_text_survives_decoding_with_its_closed_defect() {
        use crate::assistant::chat_failure::ReplyDefect::*;
        let done = r#"{"type":"turn.completed","usage":{"input_tokens":12,"output_tokens":3}}"#;
        let message = |text: &str| {
            json!({"type":"item.completed","item":{"type":"agent_message","text":text}}).to_string()
        };
        let valid = r#"{"message":"Ok","actions":[],"read":null}"#;
        // Commentary before the reply, as the smaller model sends it: the last message counts.
        let commented = format!(
            "{}\n{}\n{done}\n",
            message("Leggo il documento."),
            message(valid)
        );
        assert_eq!(
            decode_cli(ConnectionKind::CodexCli, commented.as_bytes())
                .unwrap()
                .message,
            "Ok"
        );
        let fenced = format!("```json\n{valid}\n```");
        for (text, defect) in [
            ("Certo, facciamola con 4 file.", Prose),
            (fenced.as_str(), WrappedJson),
            (r#"{"message":"Ok","actions":["#, TruncatedJson),
            (r#"{"message":"Ok"}"#, WrongShape),
            ("", Empty),
        ] {
            let raw = format!("{}\n{done}\n", message(text));
            let failure = decode_cli(ConnectionKind::CodexCli, raw.as_bytes()).unwrap_err();
            assert_eq!(failure.category, TurnFailureCategory::InvalidReply);
            let rejected = failure.rejected.unwrap();
            assert_eq!((rejected.defect, rejected.text.as_str()), (defect, text));
            // The reply itself is refused the same way through a custom program.
            let custom = decode_cli(ConnectionKind::CustomCli, text.as_bytes()).unwrap_err();
            assert_eq!(custom.rejected.unwrap().defect, defect);
        }
        let prose = decode_cli(
            ConnectionKind::ClaudeCli,
            br#"{"is_error":false,"result":"done"}"#,
        )
        .unwrap_err();
        assert_eq!(prose.category, TurnFailureCategory::InvalidReply);
        let rejected = prose.rejected.unwrap();
        assert_eq!((rejected.defect, rejected.text.as_str()), (Prose, "done"));
        // A turn that never completed gave no reply to correct.
        let unfinished = decode_cli(ConnectionKind::CodexCli, message("x").as_bytes());
        assert!(unfinished.unwrap_err().rejected.is_none());
    }
    #[test]
    fn cli_failure_guidance_is_actionable_and_never_echoes_diagnostic_data() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for (kind, input, expected) in [
            (
                ConnectionKind::CodexCli,
                "Not logged in: private-token-value",
                "codex login",
            ),
            (
                ConnectionKind::ClaudeCli,
                "authentication_error private-token-value",
                "claude auth login",
            ),
            (
                ConnectionKind::CodexCli,
                "unexpected argument --private-token-value",
                "compatible version",
            ),
            (
                ConnectionKind::CodexCli,
                "Not inside a trusted directory private-token-value",
                "working directory",
            ),
            (
                ConnectionKind::CodexCli,
                "model_not_found private-token-value",
                "unavailable model",
            ),
        ] {
            let message = cli_failure_guidance(kind, input.as_bytes())
                .unwrap()
                .message();
            assert!(message.contains(expected));
            assert!(!message.contains("private-token-value"));
        }
        assert!(cli_failure_guidance(
            ConnectionKind::CodexCli,
            b"Unknown private-token-value failure"
        )
        .is_none());
        let envelope = br#"{"is_error":true,"result":"Not logged in: private-token-value"}"#;
        let error = decode_cli_reply(ConnectionKind::ClaudeCli, envelope).unwrap_err();
        assert!(error.contains("claude auth login"));
        assert!(!error.contains("private-token-value"));
    }

    #[test]
    fn transport_rejects_remote_cleartext_credentials_in_url_and_unknown_schemes() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let mut c = ChatConnection::codex();
        c.kind = ConnectionKind::OpenAiCompatible;
        for base in [
            "http://192.168.1.2/v1",
            "file:///tmp",
            "https://key@example.test/v1",
        ] {
            c.endpoint = base.into();
            assert!(endpoint(&c).is_err());
        }
        c.endpoint = "http://127.0.0.1:11434/v1/".into();
        assert_eq!(
            endpoint(&c).unwrap(),
            "http://127.0.0.1:11434/v1/chat/completions"
        );
    }
}

#[cfg(test)]
mod provider_boundary_tests {
    use super::*;
    use std::net::TcpListener;

    fn http_fixture(body: String, delay: Duration) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let task = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                let n = stream.read(&mut buffer).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buffer[..n]);
                if let Some(start) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..start]);
                    let length = headers
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= start + 4 + length {
                        break;
                    }
                }
            }
            std::thread::sleep(delay);
            let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len());
            let _ = stream
                .write_all(header.as_bytes())
                .and_then(|_| stream.write_all(body.as_bytes()));
            String::from_utf8_lossy(&request).into_owned()
        });
        (endpoint, task)
    }
    #[test]
    fn both_http_adapters_convert_valid_replies_and_preserve_authentication_boundaries() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        for kind in [
            ConnectionKind::OpenAiCompatible,
            ConnectionKind::AnthropicCompatible,
        ] {
            let reply = r#"{"message":"Fixture answer","actions":[],"read":null}"#;
            let body = if kind == ConnectionKind::OpenAiCompatible {
                json!({"choices":[{"message":{"content":reply}}]})
            } else {
                json!({"content":[{"type":"text","text":reply}]})
            };
            let (endpoint, server) = http_fixture(body.to_string(), Duration::from_millis(5500));
            let mut c = ChatConnection::codex();
            c.kind = kind;
            c.endpoint = endpoint;
            c.model = "fixture".into();
            c.timeout_seconds = 1;
            let answer = generate(
                &c,
                "Synthetic test only",
                Some(ProviderSecret::new("fixture-key".into()).unwrap()),
                &Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            assert_eq!(answer.message, "Fixture answer");
            let request = server.join().unwrap();
            let payload: Value =
                serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            if kind == ConnectionKind::OpenAiCompatible {
                assert_eq!(payload["reasoning_effort"], "medium");
            } else {
                assert!(payload.get("reasoning_effort").is_none());
            }
            let request = request.to_ascii_lowercase();
            if kind == ConnectionKind::OpenAiCompatible {
                assert!(request.contains("authorization: bearer fixture-key"));
                assert!(!request.contains("x-api-key:"));
            } else {
                assert!(request.contains("x-api-key: fixture-key"));
                assert!(!request.contains("authorization:"));
            }
        }
    }
    #[test]
    fn images_reach_both_http_providers_as_native_content() {
        let _guard = test_request_guard();
        for kind in [
            ConnectionKind::OpenAiCompatible,
            ConnectionKind::AnthropicCompatible,
        ] {
            let message = r#"{"message":"Seen","actions":[],"read":null}"#;
            let body = if kind == ConnectionKind::OpenAiCompatible {
                json!({"choices":[{"message":{"content":message}}]})
            } else {
                json!({"content":[{"type":"text","text":message}]})
            };
            let (endpoint, server) = http_fixture(body.to_string(), Duration::ZERO);
            let mut connection = ChatConnection::codex();
            connection.kind = kind;
            connection.endpoint = endpoint;
            let image = super::super::image_attachment::fixture();
            let reply = generate_with_images(
                &connection,
                "Inspect this",
                None,
                &Arc::new(AtomicBool::new(false)),
                &SchemaScope::probe(),
                std::slice::from_ref(&image),
            )
            .unwrap();
            assert_eq!(reply.message, "Seen");
            let request = server.join().unwrap();
            let body: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let content = &body["messages"].as_array().unwrap().last().unwrap()["content"];
            assert_eq!(content[0]["text"], "Inspect this");
            assert!(content[1]["text"].as_str().unwrap().contains(image.id()));
            let encoded = crate::svg_io::base64(image.bytes());
            if kind == ConnectionKind::OpenAiCompatible {
                assert_eq!(
                    content[2]["image_url"]["url"],
                    format!("data:image/png;base64,{encoded}")
                );
            } else {
                assert_eq!(content[2]["source"]["data"], encoded);
                assert_eq!(content[2]["source"]["media_type"], "image/png");
            }
        }
    }

    #[test]
    fn unsupported_cli_never_silently_drops_images() {
        let image = super::super::image_attachment::fixture();
        for kind in [ConnectionKind::ClaudeCli, ConnectionKind::CustomCli] {
            let mut connection = ChatConnection::codex();
            connection.kind = kind;
            connection.executable = "/not-an-executable".into();
            assert!(generate_with_images(
                &connection,
                "Inspect",
                None,
                &Arc::new(AtomicBool::new(false)),
                &SchemaScope::probe(),
                std::slice::from_ref(&image)
            )
            .unwrap_err()
            .contains("does not support reference images"));
        }
        assert_eq!(image_content("Text only", &[], false), json!("Text only"));
    }

    #[test]
    #[cfg(unix)]
    fn codex_stages_exact_private_images_and_cleans_up_after_request() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = test_request_guard();
        let fixture = PrivateRun::new().unwrap();
        let executable = fixture.0.join("codex-fixture");
        let receipt = fixture.0.join("path");
        // Fixture reads argv, not user input. No shell expansion of operator data.
        let script = format!(
            r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--image" ]; then
    shift
    test -f "$1" || exit 4
    printf '%s' "$1" > '{}'
    cp "$1" '{}'
  fi
  shift
done
cat > /dev/null
printf '%s\n' '{{"type":"item.completed","item":{{"type":"agent_message","text":"{{\"message\":\"Seen\",\"actions\":[],\"read\":null}}"}}}}' '{{"type":"turn.completed","usage":{{"input_tokens":12,"output_tokens":1}}}}'
"#,
            receipt.display(),
            fixture.0.join("copy.png").display()
        );
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut connection = ChatConnection::codex();
        connection.executable = executable.to_string_lossy().into_owned();
        let image = super::super::image_attachment::fixture();
        let reply = generate_with_images(
            &connection,
            "Inspect",
            None,
            &Arc::new(AtomicBool::new(false)),
            &SchemaScope::probe(),
            std::slice::from_ref(&image),
        )
        .unwrap();
        assert_eq!(reply.message, "Seen");
        assert_eq!(
            std::fs::read(fixture.0.join("copy.png")).unwrap(),
            image.bytes()
        );
        let staged = PathBuf::from(std::fs::read_to_string(receipt).unwrap());
        assert!(!staged.exists());
        assert!(!staged.parent().unwrap().exists());
    }

    #[test]
    #[cfg(unix)]
    fn refused_cli_replies_keep_declared_usage_and_a_closed_origin() {
        use std::os::unix::fs::PermissionsExt;
        use TurnFailureCategory::*;
        let _guard = test_request_guard();
        let done = r#"{"type":"turn.completed","usage":{"input_tokens":12,"output_tokens":3}}"#;
        let prose =
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"I see shapes"}}"#;
        let cases = [
            (
                format!("printf '%s\\n' '{prose}' '{done}'"),
                InvalidReply,
                true,
            ),
            (
                format!(r#"printf '%s\n' '{{"type":"error","message":"private"}}' '{done}'"#),
                ProviderEvent,
                true,
            ),
            (format!("printf '%s\\n' '{prose}'"), ProviderEvent, false),
            ("echo private >&2; exit 3".to_owned(), ProcessExit, false),
            ("echo private >&2; exit 127".to_owned(), ProcessExit, false),
        ];
        for (body, category, usage) in cases {
            let fixture = PrivateRun::new().unwrap();
            let executable = fixture.0.join("codex-fixture");
            std::fs::write(&executable, format!("#!/bin/sh\ncat > /dev/null\n{body}\n")).unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
            let mut connection = ChatConnection::codex();
            connection.executable = executable.to_string_lossy().into_owned();
            let mut observed = Observed::default();
            let error = generate_observed(
                &connection,
                "Inspect",
                None,
                &Arc::new(AtomicBool::new(false)),
                &SchemaScope::probe(),
                &[],
                &mut observed,
            )
            .unwrap_err();
            assert!(!error.contains("private"), "{error}");
            assert_eq!(observed.failure, Some(category), "{body}");
            // Only a reply that arrived and was refused is kept for correction.
            assert_eq!(
                observed.rejected.as_ref().map(|r| r.text.as_str()),
                (category == InvalidReply).then_some("I see shapes"),
                "{body}"
            );
            assert_eq!(
                observed.usage.map(|u| u.input),
                usage.then_some(12),
                "{body}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn cli_launch_errors_are_distinct_from_a_real_exit_through_a_symlink() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        use TurnFailureCategory::{ProcessExit, ProcessStart};
        let _guard = test_request_guard();
        let fixture = PrivateRun::new().unwrap();
        let executable = fixture.0.join("private-cli");
        let link = fixture.0.join("private-link");
        symlink(&executable, &link).unwrap();
        let check = |path: &Path, category| {
            let mut connection = ChatConnection::codex();
            connection.executable = path.to_string_lossy().into_owned();
            let mut observed = Observed::default();
            let error = generate_observed(
                &connection,
                "Inspect",
                None,
                &Arc::new(AtomicBool::new(false)),
                &SchemaScope::probe(),
                &[],
                &mut observed,
            )
            .unwrap_err();
            assert!(!error.contains("private") && !error.contains("Inspect"));
            assert_eq!(observed.failure, Some(category));
            assert!(observed.usage.is_none() && observed.rejected.is_none());
            error
        };
        assert!(check(&executable, ProcessStart).starts_with("CLI executable not found"));
        assert!(check(&link, ProcessStart).starts_with("CLI executable not found"));
        assert_eq!(
            check(&fixture.0, ProcessStart),
            "Could not start the CLI process"
        );
        std::fs::write(
            &executable,
            "#!/bin/sh\ncat >/dev/null\necho private >&2\nexit 127\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            check(&link, ProcessStart),
            "Could not start the CLI process"
        );
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(check(&link, ProcessExit).starts_with("CLI exited with 127."));
    }

    #[test]
    fn refused_api_replies_keep_declared_usage_and_a_closed_origin() {
        let _guard = test_request_guard();
        let usage = json!({"prompt_tokens":40,"completion_tokens":5});
        for (body, declared) in [
            (
                json!({"choices":[{"message":{"content":"I see shapes"}}],"usage":usage}),
                true,
            ),
            (json!({"choices":[],"usage":usage}), true),
            (json!({"choices":[]}), false),
        ] {
            let (endpoint, server) = http_fixture(body.to_string(), Duration::ZERO);
            let mut connection = ChatConnection::codex();
            connection.kind = ConnectionKind::OpenAiCompatible;
            connection.endpoint = endpoint;
            connection.model = "synthetic".into();
            connection.reasoning_effort = String::new();
            let mut observed = Observed::default();
            generate_observed(
                &connection,
                "Inspect",
                None,
                &Arc::new(AtomicBool::new(false)),
                &SchemaScope::probe(),
                &[],
                &mut observed,
            )
            .unwrap_err();
            assert_eq!(observed.failure, Some(TurnFailureCategory::InvalidReply));
            assert_eq!(
                observed.rejected.as_ref().map(|r| r.text.as_str()),
                (body["choices"][0]["message"]["content"] == "I see shapes")
                    .then_some("I see shapes")
            );
            assert_eq!(observed.usage.map(|u| u.input), declared.then_some(40));
            server.join().unwrap();
        }
    }

    #[test]
    fn openai_reasoning_override_is_sent_and_default_is_omitted() {
        let _guard = test_request_guard();
        for effort in ["", "high"] {
            let reply = r#"{"message":"Chosen settings","actions":[],"read":null}"#;
            let (endpoint, server) = http_fixture(
                json!({"choices":[{"message":{"content":reply}}]}).to_string(),
                Duration::ZERO,
            );
            let mut connection = ChatConnection::codex();
            connection.kind = ConnectionKind::OpenAiCompatible;
            connection.endpoint = endpoint;
            connection.model = "chosen-model".into();
            connection.reasoning_effort = effort.into();
            generate(
                &connection,
                "Synthetic settings test",
                None,
                &Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            let raw = server.join().unwrap();
            let payload: Value =
                serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            assert_eq!(payload["model"], "chosen-model");
            if effort.is_empty() {
                assert!(payload.get("reasoning_effort").is_none());
            } else {
                assert_eq!(payload["reasoning_effort"], effort);
            }
        }
    }

    #[test]
    fn model_discovery_is_bounded_and_deduplicates_without_a_generation_model() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let (endpoint, server) = http_fixture(
            json!({"data":[{"id":"b"},{"id":"a"},{"id":"b"}]}).to_string(),
            Duration::ZERO,
        );
        let mut c = ChatConnection::codex();
        c.kind = ConnectionKind::OpenAiCompatible;
        c.endpoint = endpoint;
        assert_eq!(
            list_models(&c, None, &Arc::new(AtomicBool::new(false))).unwrap(),
            vec!["a", "b"]
        );
        assert!(server.join().unwrap().starts_with("GET /v1/models"));
    }
    #[test]
    #[cfg(unix)]
    fn cli_reply_after_legacy_timeout_is_accepted() {
        let _guard = test_request_guard();
        let mut connection = ChatConnection::codex();
        connection.kind = ConnectionKind::CustomCli;
        connection.executable = "/bin/sh".into();
        connection.arguments = vec![
            "-c".into(),
            "cat >/dev/null; sleep 1.1; printf '%s' \"$1\"".into(),
            "fixture".into(),
            r#"{"message":"Slow reply","actions":[],"read":null}"#.into(),
        ];
        connection.timeout_seconds = 1;
        let reply = generate(
            &connection,
            "Synthetic slow request",
            None,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(reply.message, "Slow reply");
    }

    #[test]
    #[cfg(unix)]
    fn cancelled_cli_terminates_its_process_group_and_does_not_parse_partial_output() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let mut c = ChatConnection::codex();
        c.kind = ConnectionKind::CustomCli;
        c.executable = "/bin/sh".into();
        c.arguments = vec!["-c".into(), "cat >/dev/null; sleep 30 & wait".into()];
        c.timeout_seconds = 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let task =
            std::thread::spawn(move || generate(&c, "Synthetic cancellation test", None, &flag));
        std::thread::sleep(Duration::from_millis(1100));
        assert!(
            !task.is_finished(),
            "The legacy timeout must not terminate the CLI"
        );
        let start = Instant::now();
        cancel.store(true, Ordering::Release);
        assert!(task.join().unwrap().is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    #[test]
    #[cfg(unix)]
    fn cli_stdout_flood_fails_with_a_limit_instead_of_parsing_truncated_data() {
        let _request_guard = crate::assistant::chat_transport::test_request_guard();
        let mut c = ChatConnection::codex();
        c.kind = ConnectionKind::CustomCli;
        c.executable = "/bin/sh".into();
        c.arguments = vec![
            "-c".into(),
            "cat >/dev/null; head -c 2200000 /dev/zero".into(),
        ];
        let result = generate(
            &c,
            "Synthetic output bound test",
            None,
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(result.err().unwrap().contains("byte limit"));
    }
}
