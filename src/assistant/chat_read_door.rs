//! Turn-scoped read-only MCP door for the CLI connections.
//!
//! The CLI starts `SparkLine --chat-read-relay <file>` as a stdio MCP server. The
//! relay reads the loopback port and a random token from a private file, presents
//! the token and forwards newline-delimited JSON-RPC. The chat worker answers from
//! the immutable snapshot of the current provider call with the same read
//! projections as `read`/`reads`. Nothing here can change a document.
use super::application::compact_read::{self, ReadSnapshot};
use super::chat::{ReadFamily, SceneRead};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

pub const RELAY_FLAG: &str = "--chat-read-relay";
pub const SERVER_NAME: &str = "sparkline";
/// Pure document reads: none of them loads a command schema.
pub const TOOLS: [ReadFamily; 7] = [
    ReadFamily::DocumentIndex,
    ReadFamily::Summary,
    ReadFamily::ObjectList,
    ReadFamily::Artwork,
    ReadFamily::Measurements,
    ReadFamily::GroupMembers,
    ReadFamily::Distance,
];
pub const MAX_TOOL_CALLS: usize = 32;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const AUTHENTICATION_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(25);
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Where a CLI finds the door for one provider call.
pub struct DoorEndpoint {
    pub relay: PathBuf,
    pub ticket: PathBuf,
}

impl DoorEndpoint {
    pub fn relay_args(&self) -> Vec<String> {
        vec![
            RELAY_FLAG.to_owned(),
            self.ticket.to_string_lossy().into_owned(),
        ]
    }
    /// Claude CLI names MCP tools `mcp__<server>__<tool>`.
    pub fn claude_tool_names() -> String {
        TOOLS
            .iter()
            .map(|family| format!("mcp__{SERVER_NAME}__{}", family_name(*family)))
            .collect::<Vec<_>>()
            .join(",")
    }
}

pub fn family_name(family: ReadFamily) -> String {
    serde_json::to_value(family)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn relay_executable() -> io::Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SPARKLINE_CHAT_READ_RELAY_EXE") {
        return Ok(path.into());
    }
    std::env::current_exe()
}

/// Opens the door while `work` runs and closes it before returning. When the door
/// cannot be opened the call proceeds without it.
pub fn with_door<R>(
    snapshot: ReadSnapshot<'_>,
    private_directory: &Path,
    cancel: &AtomicBool,
    work: impl FnOnce(Option<&DoorEndpoint>) -> R,
) -> R {
    let Ok((listener, token, endpoint)) = open(private_directory) else {
        return work(None);
    };
    let stop = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| serve(&listener, &token, snapshot, cancel, &stop));
        // Stops the server even when `work` unwinds, so the scope can always join.
        let _stop = StopOnDrop(&stop);
        work(Some(&endpoint))
    });
    let _ = std::fs::remove_file(&endpoint.ticket);
    result
}

struct StopOnDrop<'a>(&'a AtomicBool);
impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn open(private_directory: &Path) -> io::Result<(TcpListener, String, DoorEndpoint)> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    listener.set_nonblocking(true)?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| io::Error::other("entropy"))?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let ticket = private_directory.join("read-door");
    write_private(
        &ticket,
        format!("{}\n{token}\n", listener.local_addr()?.port()).as_bytes(),
    )?;
    Ok((
        listener,
        token,
        DoorEndpoint {
            relay: relay_executable()?,
            ticket,
        },
    ))
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

fn serve(
    listener: &TcpListener,
    token: &str,
    snapshot: ReadSnapshot<'_>,
    cancel: &AtomicBool,
    stop: &AtomicBool,
) {
    let mut calls = 0usize;
    let halted = || stop.load(Ordering::Acquire) || cancel.load(Ordering::Acquire);
    while !halted() {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = connection(stream, token, snapshot, cancel, &halted, &mut calls);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => std::thread::sleep(POLL),
            Err(_) => std::thread::sleep(POLL),
        }
    }
}

/// Reads one newline-terminated line, polling `halted` and an optional deadline.
fn read_line(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    halted: &dyn Fn() -> bool,
    deadline: Option<Instant>,
) -> io::Result<Option<Vec<u8>>> {
    loop {
        if let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            return Ok(Some(line[..line.len() - 1].to_vec()));
        }
        if pending.len() > MAX_LINE_BYTES {
            return Err(io::Error::other("line too long"));
        }
        if halted() || deadline.is_some_and(|d| Instant::now() > d) {
            return Ok(None);
        }
        let mut chunk = [0u8; 8192];
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(error) => return Err(error),
        }
    }
}

fn connection(
    mut stream: TcpStream,
    token: &str,
    snapshot: ReadSnapshot<'_>,
    cancel: &AtomicBool,
    halted: &dyn Fn() -> bool,
    calls: &mut usize,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(POLL))?;
    let mut pending = Vec::new();
    let presented = read_line(
        &mut stream,
        &mut pending,
        halted,
        Some(Instant::now() + AUTHENTICATION_TIMEOUT),
    )?;
    let authentic = presented.is_some_and(|line| bool::from(line.ct_eq(token.as_bytes())));
    if !authentic {
        return Ok(());
    }
    while let Some(line) = read_line(&mut stream, &mut pending, halted, None)? {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Some(response) = respond(&line, snapshot, cancel, calls) {
            let mut bytes = serde_json::to_vec(&response).map_err(io::Error::other)?;
            bytes.push(b'\n');
            stream.write_all(&bytes)?;
        }
    }
    Ok(())
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

/// One JSON-RPC message in, at most one response out. Notifications get none.
pub(crate) fn respond(
    line: &[u8],
    snapshot: ReadSnapshot<'_>,
    cancel: &AtomicBool,
    calls: &mut usize,
) -> Option<Value> {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Some(error(Value::Null, -32700, "Parse error"));
    };
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    // Notifications carry no id and receive no response.
    let id = id.filter(|id| !id.is_null())?;
    let result = match method {
        "initialize" => json!({
            "protocolVersion": message.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Read-only SparkLine document reads for this chat request. Results observe one immutable revision. Changes are proposed only in the final JSON reply."
        }),
        "ping" => json!({}),
        "tools/list" => {
            json!({"tools": TOOLS.iter().map(|family| tool(*family)).collect::<Vec<_>>()})
        }
        "tools/call" => call(&message, snapshot, cancel, calls),
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":text}],"isError":is_error})
}

fn call(
    message: &Value,
    snapshot: ReadSnapshot<'_>,
    cancel: &AtomicBool,
    calls: &mut usize,
) -> Value {
    *calls += 1;
    if *calls > MAX_TOOL_CALLS {
        return tool_result(
            format!("Read limit of {MAX_TOOL_CALLS} tool calls for this request reached. Answer with what you have, or return reads in the JSON reply."),
            true,
        );
    }
    let name = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(family) = TOOLS
        .iter()
        .copied()
        .find(|family| family_name(*family) == name)
    else {
        return tool_result("Unknown SparkLine read tool".into(), true);
    };
    let mut arguments = message
        .pointer("/params/arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let Some(fields) = arguments.as_object_mut() else {
        return tool_result("Tool arguments must be an object".into(), true);
    };
    fields.insert("family".into(), json!(family_name(family)));
    fields.entry("offset").or_insert(json!(0));
    fields.entry("limit").or_insert(json!(100));
    let request: SceneRead = match serde_json::from_value(arguments) {
        Ok(request) => request,
        Err(_) => {
            return tool_result(
                "Invalid arguments: use target, offset and limit only".into(),
                true,
            )
        }
    };
    let result = if compact_read::is_compact(family) {
        compact_read::capture(snapshot, &request, cancel)
    } else {
        request
            .validate()
            .and_then(|_| super::application::query::capture(snapshot.document, &request, cancel))
    };
    match result.and_then(|value| serde_json::to_string(&value).map_err(|e| e.to_string())) {
        Ok(text) => tool_result(text, false),
        Err(message) => tool_result(message, true),
    }
}

fn tool(family: ReadFamily) -> Value {
    let description = match family {
        ReadFamily::DocumentIndex => "Jobs, Pages with object counts, Unplaced counts, layers, active Page and selection. Call first.",
        ReadFamily::Summary => "Aggregate of the artwork matching target filters: counts by kind, source kind, layer and owner, bounds and the five largest. offset must be 0.",
        ReadFamily::ObjectList => "Short paginated rows (id, name, kind, owner, Job, layer, bounds mm) for artwork matching target filters.",
        ReadFamily::Artwork => "Complete native artwork records, usually with target.object_ids. Paginated.",
        ReadFamily::Measurements => "Native path length and signed area for matching artwork. Paginated.",
        ReadFamily::GroupMembers => "Members of target.group_id. Paginated.",
        ReadFamily::Distance => "Native minimum contour distance between exactly two target.object_ids on the same owner.",
        _ => "",
    };
    let mut target = super::application::query::schema();
    if let Some(object) = target.as_object_mut() {
        object.remove("required");
    }
    let schema = if family == ReadFamily::DocumentIndex {
        json!({"type":"object","properties":{},"additionalProperties":false})
    } else {
        json!({"type":"object","properties":{
            "target":{"anyOf":[target,{"type":"null"}]},
            "offset":{"type":"integer","minimum":0},
            "limit":{"type":"integer","minimum":1,"maximum":100}
        },"additionalProperties":false})
    };
    json!({"name":family_name(family),"description":description,"inputSchema":schema,
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}})
}

/// Entry point of `SparkLine --chat-read-relay <ticket>`. Returns the exit code.
pub fn run_relay(args: &[String]) -> i32 {
    let Some(ticket) = args
        .iter()
        .position(|arg| arg == RELAY_FLAG)
        .and_then(|index| args.get(index + 1))
    else {
        return 2;
    };
    let stdin = io::stdin();
    match relay(Path::new(ticket), stdin.lock(), io::stdout()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

pub(crate) fn relay(
    ticket: &Path,
    input: impl BufRead,
    output: impl Write + Send,
) -> io::Result<()> {
    let text = std::fs::read_to_string(ticket)?;
    let mut lines = text.lines();
    let port: u16 = lines
        .next()
        .and_then(|line| line.trim().parse().ok())
        .ok_or_else(|| io::Error::other("ticket"))?;
    let token = lines.next().ok_or_else(|| io::Error::other("ticket"))?;
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        AUTHENTICATION_TIMEOUT,
    )?;
    stream.write_all(format!("{token}\n").as_bytes())?;
    let reader = stream.try_clone()?;
    std::thread::scope(|scope| {
        let back = scope.spawn(move || -> io::Result<()> {
            let mut output = output;
            let mut reader = BufReader::new(reader);
            let mut line = Vec::new();
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line)? == 0 {
                    return Ok(());
                }
                output.write_all(&line)?;
                output.flush()?;
            }
        });
        let mut input = input;
        let mut line = Vec::new();
        let forward = loop {
            line.clear();
            match input.read_until(b'\n', &mut line) {
                Ok(0) => break Ok(()),
                Ok(_) => {
                    if !line.ends_with(b"\n") {
                        line.push(b'\n');
                    }
                    if let Err(error) = stream.write_all(&line) {
                        break Err(error);
                    }
                }
                Err(error) => break Err(error),
            }
        };
        // After the last request, wait for every answer: the server closes when
        // it reads the end of input or when its provider call ends.
        let _ = stream.shutdown(if forward.is_ok() {
            std::net::Shutdown::Write
        } else {
            std::net::Shutdown::Both
        });
        let back = back.join().unwrap_or(Ok(()));
        forward.and(back.or(Ok(())))
    })
}

#[cfg(test)]
#[path = "chat_read_door_tests.rs"]
mod tests;
