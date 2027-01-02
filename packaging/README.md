# Packaging stable builds

English · [Italiano](README.it.md)

Start with a clean Git checkout. If you extracted a source archive, initialize Git
and commit its contents locally. Install Python 3.11 or later, Rust 1.96.0 and the
platform tools. Run the commands from the repository root. The first build needs
network access.

Before tagging, check the guides with `python3 scripts/check_release_docs.py --release-tag vX.Y.Z`. When publishing the website, add `--site /path/to/website`.

```sh
REVISION=$(cat BUILD_REVISION)
# macOS Apple Silicon
python3 scripts/build-macos-app.py --target aarch64-apple-darwin --output "dist/arm/SparkLine Studio.app"
python3 scripts/build-macos-dmg.py "dist/arm/SparkLine Studio.app" --output dist/arm/SparkLine-Studio-macOS-arm64-${REVISION}.dmg
bash packaging/portable-mac.sh "dist/arm/SparkLine Studio.app" dist/arm/SparkLine-Studio-macOS-arm64-${REVISION}-Portable.zip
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

  Include AppRun, bundle-xkb.sh and xkb.sha256 in /work. Use curl with CA certificates or set XKB_CACHE to the directory of pinned Jammy .deb files. On each architecture run sh test-appimage.sh /path/to/file.AppImage in an isolated offline Jammy container with --init, Xvfb, xauth, x11-utils and Mesa, without libxkbcommon-x11-0.

## Update archives

Run `scripts/prepare_update.py prepare` on the extracted directory or macOS app
bundle with its adjacent manifest. Official builds accept only updates signed by
the project. This repository excludes private signing keys.

## Microsoft Store (Windows x64)

Use Python 3.11+, Pillow 9.1+ and the [Microsoft MSIX SDK](https://github.com/microsoft/msix-packaging)
makemsix tool built with MSIX_PACK and XML validation. From the same checkout,
run `python3 -B scripts/windows_store.py dist --preview` after building the
normal Windows ZIP and its checksum. Supply the actual output directory in
place of dist if necessary. Use `--sdk` to specify the path to makemsix.

Never distribute the unsigned LOCAL-ONLY preview. For submission, use a
clean checkout and replace `--preview` with `--identity /path/to/identity.json`.
The external JSON object must contain exactly Name, Publisher, PublisherDisplayName
from Partner Center product identity and DisplayName (reserved app name).
Do not include credentials. The builder unpacks the unsigned MSIX and compares
the payload with the staging directory. The Store version is 1.0.N.0, where N
is BUILD_REVISION (1–65535). Increment N for each submission. The application
keeps its Cargo version. The microsoft-store.flag file delegates updates to the
Store. Test installation and upgrade on Windows and run the Windows App
Certification Kit before submission. See the [Store readiness checklist](https://learn.microsoft.com/en-us/windows/apps/publish/store-readiness-checklist).
