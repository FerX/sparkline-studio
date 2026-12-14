# SparkLine Python worker

English · [Italiano](README.it.md)

Chat runs each script request in a separate local process. The worker uses
Monty 1.4.0 (MIT) and the same Rust 1.96.0 toolchain as Studio. Build it
separately from the main workspace.

## Build and test

Run these commands from the project root on macOS or Linux. Adjust the binary
path for a custom `CARGO_TARGET_DIR` or an explicit compilation target.

```sh
cargo +1.96.0 build --locked --manifest-path scripting-runtime/Cargo.toml
cargo +1.96.0 test --locked --manifest-path scripting-runtime/Cargo.toml
SPARKLINE_PYTHON_WORKER_TEST="$PWD/scripting-runtime/target/debug/sparkline-python-worker" \
  cargo test --locked --bin sparkline-studio assistant::python:: -- --ignored
```

Use an absolute path to a verified local executable. Windows uses the `.exe`
suffix. The tests use synthetic requests without contacting a model and check
that the first call above the limit fails.

## Protocol 1

Send one JSON object per LF-terminated line. Studio sends
`{"version":1,"source":"app.read_scene()"}`. The worker sends `call` messages
with a `sequence` number and an SDK request. Studio replies with the matching
number and a result, for example `{"sequence":0,"result":{"active_page_id":42}}`.
An explicit `null` result differs from a missing field. A reply with only a
sequence and an error stops the script and reports the reason.

A script may make 1,024 calls numbered 0 through 1,023. The final message is
`complete` or `error`. Invalid sequences, conflicting replies and excess calls
fail. The SDK call count is independent of the number of proposed steps.

## Private draft and isolation

Studio validates methods and parameters. `app.apply(steps)` stages changes in
a private draft. Studio resolves aliases across the sequence, assigns IDs and
discards the draft on error. Accepted changes form a single undoable operation.
The SDK prefix affects diagnostic line numbers. Standard chat hides the source
editor and interpreter output is disabled.

Studio clears the inherited environment, limits message sizes, checks deadlines
and cancellation, and terminates and reaps the worker. The interpreter receives
no filesystem or operating system functions. These limits do not guarantee
OS-level isolation. Interpreter memory accounting covers only part of the
process’s resident memory.
