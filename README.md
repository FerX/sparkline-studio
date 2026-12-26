# SparkLine Studio

[![Star SparkLine Studio on GitHub](https://img.shields.io/github/stars/FerX/sparkline-studio?style=social)](https://github.com/FerX/sparkline-studio)
[![Download · Microsoft Store](https://img.shields.io/badge/Microsoft%20Store-Download-0078D4)](https://apps.microsoft.com/detail/9nwgh9sg5fkc?hl=en-US)

English · [Italiano](README.it.md)

**v0.5.0 · Build 866** · Desktop CAD for laser cutting and engraving on macOS, Windows and Linux.

Draw or import artwork, design boxes, arrange parts with nesting and review the job
preview. AI connections are optional. The drawing tools work offline.
Keep original files and check imported layers and
processing settings before use.

Back up and restore your profile and switch drawing tools more easily. Camera tools are experimental. Verify alignment on your material before cutting.

[Downloads](https://sparkline.studio/en/download/) · [User guide](https://sparkline.studio/en/) · [Source map](docs/README.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

Try the [30-part nesting example](https://sparkline.studio/en/projects/#series) and preview the job with the built-in GRBL simulator, even without a laser. If SparkLine helps you, select **Star** on GitHub.

**Before saving**, keep your original projects. Older versions may be unable to reopen new files.

The `.spark` format uses container 5 and document schema 40.
Optional usage statistics count participating profiles. Opting back in after withdrawal generates a new identifier.

Look below Curves for **Joinery** and **CAD construction**. Press **G** then
**F** for a finger joint or **P** for a parallel line. F3 toggles snapping.
Use **Measure → Object** for dimensions.

[Release notes](https://github.com/FerX/sparkline-studio/releases/tag/v0.5.0) · [Exact build source](https://github.com/FerX/sparkline-studio/tree/v0.5.0)

![Plywood layout with a clock face, lettering and vector shapes in SparkLine Studio](https://sparkline.studio/static/img/screens/en/light/main.jpg)

## Install SparkLine Studio

Choose the DMG for macOS, Setup.exe for Windows x64, or a DEB or AppImage for Linux.
For a portable copy, use the ZIP marked Portable on macOS and Windows or the
AppImage on Linux. See the [release notes](https://github.com/FerX/sparkline-studio/releases)
for architectures, signatures and update instructions.

[Report a problem](https://github.com/FerX/sparkline-studio/issues) with the build number,
operating system and steps to reproduce it. Use a sample project without personal data.

## Run from source

```sh
git clone https://github.com/FerX/sparkline-studio.git
cd sparkline-studio
```

Install Git, Rustup and a C toolchain. On macOS, install the Xcode command line
tools. On Debian, install build-essential, pkg-config, libdbus-1-dev and libudev-dev.
Cargo downloads the locked dependencies on first use.

### macOS and Linux

```sh
rustup toolchain install 1.96.0 --profile minimal
cargo run --locked --bin sparkline-studio -- --version
sparkline_demo_dir=$(mktemp -d "${TMPDIR:-/tmp}/sparkline-demo.XXXXXX") &&
  cargo run --locked --bin sparkline-studio -- --demo \
    --preferences-file "$sparkline_demo_dir/preferences.json"
```

### Windows x64 in PowerShell

On Windows x64 use MinGW-w64 with `gcc`, `x86_64-w64-mingw32-gcc` and
`x86_64-w64-mingw32-windres` in the `PATH`. Select the GNU toolchain for the
tools run during the build as well.

```powershell
rustup toolchain install 1.96.0-x86_64-pc-windows-gnu --profile minimal
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "x86_64-w64-mingw32-gcc"
cargo +1.96.0-x86_64-pc-windows-gnu run --locked --target x86_64-pc-windows-gnu --bin sparkline-studio -- --version
$sparklineDemoDir = Join-Path ([IO.Path]::GetTempPath()) ("SparkLine-demo-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $sparklineDemoDir -ErrorAction Stop | Out-Null
cargo +1.96.0-x86_64-pc-windows-gnu run --locked --target x86_64-pc-windows-gnu --bin sparkline-studio -- --demo --preferences-file (Join-Path $sparklineDemoDir "preferences.json")
```

The demo uses a temporary preferences file. For PDF import, scripting or
dictation, build a [complete package](packaging/README.md) with its workers.
Use **Save As** to keep an original for older versions.

## License

SparkLine Studio is distributed under [AGPL-3.0-only](LICENSE) except where
otherwise indicated. See [component licenses](NOTICE.md).
