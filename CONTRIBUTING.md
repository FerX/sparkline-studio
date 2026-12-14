# Contributing to SparkLine Studio

English · [Italiano](CONTRIBUTING.it.md)

Report the build, operating system, expected result and minimal steps in an
[issue](https://github.com/FerX/sparkline-studio/issues). Use synthetic samples.
For vulnerabilities follow [SECURITY.md](SECURITY.md).

Keep each change focused. Preserve project compatibility, undo and numerical
precision. Add regression tests and update both language catalogs for interface
changes. Use an isolated profile. Do not run physical machines in automated tests.
Choose the checks below for the parts you changed.

```sh
cargo test --locked --workspace
cargo test --locked --manifest-path extensions/box-design/Cargo.toml
cargo test --locked --manifest-path extensions/nesting/Cargo.toml
python3 -B -m unittest discover -s scripts
```

Check the [source map](docs/README.md) and [licenses](NOTICE.md). Submit only work you have permission to share under the applicable license.

## Your first change

Start with the [build prerequisites and isolated demo](README.md#run-from-source).
Use a fork and a short-lived branch. For larger changes, describe the use case
and expected behavior in an issue before investing in an implementation.

| Starter task | Files | How to check it |
| --- | --- | --- |
| Clarify a translation | [English](assets/i18n/en.json) and [Italian](assets/i18n/it.json) | Keep identical keys and placeholders. Check the same screen in both languages |
| Add a small import regression | [Fixtures](fixtures/lbrn/README.md) and [reader tests](src/lbrn_import/tests.rs) | Run `cargo test --locked --bin sparkline-studio lbrn_import::` and compare dimensions |
| Improve a build instruction | [Packaging](packaging/README.md) | Try the command in a clean checkout and record the operating system |

## Test scope and review

The root workspace covers the app and engine. Test the box and nesting
workspaces separately. For worker changes, follow the [PDF](pdf-runtime/README.md)
or [scripting](scripting-runtime/README.md) commands. Run Python tooling checks
with Python 3.11 or newer. Some packaging tests require platform-specific tools.
The [beta report](docs/releases/770.md) distinguishes local results from pending tests.

For Rust edits, run `cargo fmt --all -- --check` and
`cargo clippy --locked --workspace --all-targets` in the affected workspace.
Keep unrelated formatting changes out of the patch. Explain any skipped checks.
For UI changes, show the result in a running app using synthetic input.

Open a pull request against main. Describe the user-visible result, prior failure,
test commands and remaining uncertainty. Reviewers check scope, compatibility,
cancellation, translations and provenance. Avoid including local build paths,
keys, user documents or unreviewed logs. Review is asynchronous.

## Working together

Critique changes respectfully and give reproducible examples. Harassment,
personal attacks and sharing private information are unacceptable.
Use the private contact procedure in [SECURITY.md](SECURITY.md) for sensitive reports.
