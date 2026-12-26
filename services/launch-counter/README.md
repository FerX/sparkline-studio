# Local launch counter experiment

Use a disposable synthetic profile only. Do not expose the receiver or forward
traffic. Start Python 3 in an empty scratch directory with the absolute path
to receiver.py. It binds only to 127.0.0.1:18741. Keep port 18742 unused
unless running a separate synthetic installation-count receiver.

From the application checkout:

```sh
(cd services/launch-counter && python3 -B -m unittest -v)
export SPARKLINE_LOCAL_LAUNCH_TEST=1
export SPARKLINE_USAGE_ENDPOINT=http://127.0.0.1:18742/v1/usage
cargo test --locked --offline --bin sparkline-studio -- app::launch_count:: app::usage:: app::support::welcome::
cargo run --locked --offline --bin sparkline-studio -- --preferences-file "$(mktemp -d)/synthetic.json"
```

Record the profile path to reuse it. Complete onboarding without selecting the
installation counter. Inspect synthetic.sqlite with SELECT * FROM totals.
Expect one launch and no .usage file. Relaunch with the same profile to count
again. Uncheck launches in General, apply, restart and verify no increment.
Skip or Escape on another clean profile must not count. A missing .launch
file on a prior profile means off. Only the exact version 0.4.1 is accepted.
The UTC day comes from the receiver. No access logs, per-request rows, IDs,
or deduplication. Retention runs on the next accepted request. Not a public
server or an estimate of people. Release builds have no launch endpoint.
