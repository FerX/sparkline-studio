# Packaging v0.2.0-beta.783

English · [Italiano](README.it.md)

Start with a clean Git checkout. If you extracted a source archive, initialize Git
and commit its contents locally. Install Python 3.11 or later, Rust 1.96.0 and the
platform tools. Run the commands from the repository root. The first build needs
network access.

```sh
# macOS Apple Silicon
python3 scripts/build-macos-app.py --target aarch64-apple-darwin --output "dist/arm/SparkLine Studio.app"
python3 scripts/build-macos-dmg.py "dist/arm/SparkLine Studio.app" --output dist/arm/SparkLine-Studio-macOS-arm64-783.dmg
bash packaging/portable-mac.sh "dist/arm/SparkLine Studio.app" dist/arm/SparkLine-Studio-macOS-arm64-783-Portable.zip
# Windows x64, MinGW-w64 and 7-Zip
python3 scripts/build-windows-app.py
# Linux, native architecture
python3 scripts/build-linux-app.py
```

For Intel, use x86_64-apple-darwin, separate output names and a Mac that can run
Intel binaries. macOS signing is ad hoc. Windows uses the GNU target. The portable
macOS ZIP includes portable.flag next to the app bundle.

## Container builds

Use disposable containers with a clean Git checkout mounted read-only at
`/checkout`, this directory at `/work`, and an initially empty writable
`/out` shared between stages. Start each script with Bash in a fresh container.
The scripts install system packages and require network access. Run them only
inside containers.

- **Linux ARM64 or x86_64** — Run `linux.sh` in the matching
  `rust:1.96.0-bookworm` image. To cross-compile, run `cross.sh` on ARM64 and
  then `package-x64.sh` on x86_64 with the same output directory.
- **Windows x64** — Run `win.sh` on ARM64 in `rust:1.96.0-trixie`. To create
  the installer and portable ZIP, run `windows-pack.sh` in a fresh Debian
  container with Python 3.11 or later and NSIS 3.
  See [Windows signing](README.it.md#firma-windows-facoltativa) for optional Authenticode signing.
- **DEB and AppImage** — Use Debian with dpkg, squashfs-tools, desktop-file-utils,
  file, Python 3 and the graphics libraries. Before mounting a copy of `/work`,
  add the matching runtime and verify it against [runtime.json](runtime.json).
  Stop if the digest differs. Run `linux-pack.sh` with `aarch64` or `x86_64`.

## Update archives

Run `scripts/prepare_update.py prepare` on the extracted directory or macOS app
bundle with its adjacent manifest. Official builds accept only updates signed by
the project. This repository excludes private signing keys.
