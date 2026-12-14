# Contributing to SparkLine Studio

English · [Italiano](CONTRIBUTING.it.md)

Report the build, operating system, expected result and minimal steps in an
[issue](https://github.com/FerX/sparkline-studio/issues). Use synthetic samples.
For vulnerabilities follow [SECURITY.md](SECURITY.md).

Keep each change focused. Preserve project compatibility, undo and numerical
precision. Add regression tests and update both language catalogs for interface
changes. Use an isolated profile. Do not run physical machines in automated tests.
Check the relevant workspace before submitting a pull request.

```sh
cargo test --locked --workspace
cargo test --locked --manifest-path extensions/box-design/Cargo.toml
cargo test --locked --manifest-path extensions/nesting/Cargo.toml
python3 -B -m unittest discover -s scripts
```

Check the [source map](docs/README.md) and [licenses](NOTICE.md). Submit only work you have permission to share under the applicable license.
