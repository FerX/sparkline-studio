# SparkLine Studio security policy

English · [Italiano](SECURITY.it.md)

Security fixes target the current development branch.
Older builds may miss fixes. We have no guaranteed response time or stable support period.

## Report a vulnerability

1. Open the [repository security tab](https://github.com/FerX/sparkline-studio/security).
   If **Report a vulnerability** is available, use the
   [private form](https://github.com/FerX/sparkline-studio/security/advisories/new).
2. If the private form is unavailable, open an issue asking only for a private
   contact channel. Wait for a reply. Keep details and attachments private.
3. In the private report, include the build or commit, operating system, impact
   and a minimal example with synthetic data. Omit credentials, customer files,
   personal projects and machine logs. For updates, include the original and
   proposed versions, platform and step that failed.

See [GitHub’s private reporting guide](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately).
For ordinary bugs, follow the [contribution guide](CONTRIBUTING.md).
Feedback ZIP files are unencrypted and may include attachments. Inspect them
before sharing. Asking for a contact requires neither a ZIP nor debug mode.

## Updates

Compatible builds check the project’s stable channel on GitHub. Microsoft Store
copies receive updates through the Store. The app uses an
embedded Ed25519 public key and verifies the platform, version, expiry, sizes
and file hashes before activation. The private key is excluded. Back up your
data and update portable copies and DEB packages manually. Never post keys,
private files or complete logs in public issues.
