# Optional compatibility report collector

The local collector accepts connection summaries (schema 2) and unexpected exits (schema 3). The optional macOS metadata is limited to the signal, OS version, Touch Bar flag and up to 12 numeric offsets. It rejects raw crash reports. Brand and model accept up to 64 Unicode code points including common model punctuation.

Run with Python 3.11+ under an unprivileged user. Use a private directory outside the web root (mode 0700) on persistent storage. The database is local to the service. Run one collector per database.

```sh
python3 -B -m unittest
python3 -B receiver.py /private/path/reports.sqlite
```

Only loopback port 18736 is bound. Before enabling uploads, configure a dedicated TLS reverse proxy for the exact POST path /v1/reports. Require body buffering, an 8 KiB request limit, short timeouts, rate and concurrency limits, no request or IP logging, no public database or directory access and no forwarded credentials. Do not expose the Python listener directly. Set service resource limits and restart on failure. Confirm retention and privacy terms before deployment. Review payloads as untrusted text with a local read-only SQLite client. No public retrieval API. Delete expired backups separately. The collector purges records older than 30 days at startup and hourly and refuses writes at 10,000 rows.

The desktop upload is disabled by default. Set SPARKLINE_REPORT_ENDPOINT at compile time only for the approved HTTPS endpoint ending in /v1/reports. For debug builds with an isolated automation directory, SPARKLINE_TEST_REPORTS=loopback selects the local test collector. A preview, explicit consent and a separate send action are required. No ZIP, notes, port name, account, persistent ID or raw transcript is uploaded.
