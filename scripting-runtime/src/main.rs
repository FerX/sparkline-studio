//! One-shot worker. No host OS handlers or filesystem mounts are installed.
use monty::{MontyRun, RunProgress};
use monty_types::{CompileOptions, MontyObject, PrintWriter, ResourceLimits, ResourceTracker};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use std::time::Duration;
const FRAME: usize = 1024 * 1024;
const MAX_CALLS: usize = 1024;
fn read_frame(input: &mut impl BufRead) -> Result<Value, String> {
    let mut bytes = Vec::new();
    input
        .take((FRAME + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.is_empty() || bytes.len() > FRAME || bytes.last() != Some(&b'\n') {
        return Err("Invalid frame size or termination".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
fn emit(output: &mut impl Write, frame: Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(&frame).map_err(|e| e.to_string())?;
    if bytes.len() >= FRAME {
        return Err("Worker frame too large".into());
    }
    output
        .write_all(&bytes)
        .and_then(|_| output.write_all(b"\n"))
        .and_then(|_| output.flush())
        .map_err(|e| e.to_string())
}
fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request = read_frame(input)?;
    if request["version"] != 1 {
        return Err("Unsupported worker protocol".into());
    }
    let source = request["source"].as_str().ok_or("Missing source")?;
    if source.len() > 128 * 1024 {
        return Err("Script too large".into());
    }
    let code = format!("{}\n{}", include_str!("../sparkline.py"), source);
    let runner = MontyRun::new(
        code,
        "sparkline_script.py",
        vec!["_sparkline".into()],
        CompileOptions::default(),
    )
    .map_err(|e| e.to_string())?;
    let limits = ResourceLimits {
        max_memory: Some(64 * 1024 * 1024),
        max_feed_duration: Some(Duration::from_secs(30)),
        ..Default::default()
    };
    let mut progress = runner
        .start(
            vec![MontyObject::function("_sparkline", None)],
            ResourceTracker::new(limits),
            PrintWriter::Disabled,
        )
        .map_err(|e| e.to_string())?;
    let mut sequence = 0;
    loop {
        match progress {
            RunProgress::Complete(_) => return emit(output, json!({"kind":"complete"})),
            RunProgress::FunctionCall(call) if call.function_name == "_sparkline" => {
                if sequence >= MAX_CALLS {
                    return Err("Script host-call resource limit exceeded".into());
                }
                let payload = call
                    .args
                    .arg(0)
                    .and_then(|arg| arg.as_str())
                    .ok_or("SDK request must be JSON text")?;
                let payload: Value = serde_json::from_str(payload).map_err(|e| e.to_string())?;
                emit(
                    output,
                    json!({"kind":"call","sequence":sequence,"request":payload}),
                )?;
                let response = read_frame(input)?;
                if response["sequence"] != sequence {
                    return Err("Mismatched call response".into());
                }
                let result = match (response.get("result"), response.get("error")) {
                    (Some(value), None) => value,
                    (None, Some(Value::String(message))) => return Err(message.clone()),
                    _ => return Err("Invalid call response".into()),
                };
                let value = serde_json::to_string(result).map_err(|e| e.to_string())?;
                progress = call
                    .resume(MontyObject::string(value), PrintWriter::Disabled)
                    .map_err(|e| e.to_string())?;
                sequence += 1;
            }
            _ => return Err("Script requested an unavailable host capability".into()),
        }
    }
}
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("SparkLine Python worker protocol1 Monty1.4.0");
        return;
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    if let Err(error) = run(&mut input, &mut output) {
        let _ = emit(&mut output, json!({"kind":"error","message":error}));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute(
        source: &str,
        replies: impl IntoIterator<Item = Value>,
    ) -> (Vec<Value>, Result<(), String>) {
        let mut input = Vec::new();
        emit(&mut input, json!({"version":1,"source":source})).unwrap();
        for reply in replies {
            emit(&mut input, reply).unwrap();
        }
        let mut output = Vec::new();
        let result = run(&mut input.as_slice(), &mut output);
        let frames = output
            .as_slice()
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        (frames, result)
    }

    #[test]
    fn completion_does_not_consume_a_call_and_overflow_is_never_sent() {
        for count in [0, 1, 1023, 1024, 1025] {
            let source = format!("for i in range({count}):\n    assert app.read_scene() == i");
            let replies = (0..count.min(1024)).map(|i| json!({"sequence":i,"result":i}));
            let (mut frames, result) = execute(&source, replies);
            if count <= 1024 {
                result.unwrap();
                assert_eq!(frames.pop(), Some(json!({"kind":"complete"})));
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    "Script host-call resource limit exceeded"
                );
            }
            assert_eq!(frames.len(), count.min(1024));
            for (i, frame) in frames.iter().enumerate() {
                assert_eq!(
                    *frame,
                    json!({"kind":"call","sequence":i,"request":{"method":"read_scene"}})
                );
            }
        }
    }

    #[test]
    fn a_null_result_is_distinct_from_a_missing_or_conflicting_result() {
        let (frames, result) = execute(
            "assert app.read_scene() is None",
            [json!({"sequence":0,"result":null})],
        );
        result.unwrap();
        assert_eq!(frames[1], json!({"kind":"complete"}));
        for (reply, message) in [
            (json!({"sequence":0}), "Invalid call response"),
            (json!({"sequence":0,"error":false}), "Invalid call response"),
            (
                json!({"sequence":0,"error":"stop","result":null}),
                "Invalid call response",
            ),
            (json!({"sequence":0,"error":"stop"}), "stop"),
            (
                json!({"sequence":1,"result":null}),
                "Mismatched call response",
            ),
        ] {
            let (frames, result) = execute("app.read_scene()\napp.read_scene()", [reply]);
            assert_eq!(result.unwrap_err(), message);
            assert_eq!(frames.len(), 1);
        }
    }
}
