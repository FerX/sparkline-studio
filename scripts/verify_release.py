"""Recheck published images and archives on macOS, without rebuilding or installing."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import tarfile
import tomllib
import zipfile

import package_licenses
import package_source
from prepare_update import read_trust
import registry_evidence
from package_payload import (
    TARGETS, WORKER_IDENTITIES, check_graphics, check_layout, check_worker, executable_paths,
    macos_version, require, resource_prefix, verify_cpu, verify_receipt,
)

SCRIPTS = Path(__file__).resolve().parent
PORTABLE = {name: triple for triple, name in TARGETS.items() if not name.startswith("macOS-")}


def verify_asset(path, assets):
    checksum = path.with_name(path.name + ".sha256")
    for item in (path, checksum):
        require(item.is_file() and not item.is_symlink() and
                package_source.digest(item) == assets.get(item.name), f"Wrong public digest: {item.name}")
    require(checksum.read_text().split() == [assets[path.name], path.name],
            f"Wrong checksum contents: {path.name}")


def checksums(payload):
    result = {}
    for line in payload.decode().splitlines():
        digest, name = line.split("  ", 1)
        require(re.fullmatch("[a-f0-9]{64}", digest) and name not in result and name
                and not name.startswith("/") and ".." not in name.split("/") and "\\" not in name,
                f"Invalid or duplicate manifest entry: {name}")
        result[name] = digest
    return result


def verify_notices(index, files, inputs, target, revision):
    """Validate the packed tree against receipt inputs, without running the supplied checkout."""
    require(index.get("schema") == 1 and index.get("target") == target
            and index.get("build") == str(revision), "Wrong license inventory identity")
    require(index.get("files") == files, "License inventory differs from packaged files")
    # Earlier archives embedded the symbol catalog without a separate notice directory.
    notices = package_licenses.source_notices(inputs, include_symbols=revision >= 767)
    for name, source in notices.items():
        require(source in inputs and files.get(name) == inputs[source],
                f"Packaged notice differs from source: {name}")
    records = index.get("packages")
    require(isinstance(records, list) and records, "Missing package notices")
    if target.endswith("-linux-gnu") and "vendor/zbus/patch-provenance.json" in inputs:
        # Only Linux packages built with the local 4.x backport carry these two files.
        dbus = [p for p in records if (p["name"], p["version"]) == ("zbus", "4.4.0")]
        proof = {f"crates/zbus@4.4.0/{i:02d}-{name}": f"vendor/zbus/{name}"
                 for i, name in enumerate(("LICENSE", "patch-provenance.json"))}
        require(len(dbus) == 1 and dbus[0].get("evidence") == "vendored-dbus-backport"
                and dbus[0].get("license") == "MIT" and dbus[0].get("files") == list(proof)
                and all(src in inputs and files.get(key) == inputs[src] for key, src in proof.items()),
                "D-Bus license or patch provenance differs from source")
    covered = set(notices)
    packages = set()
    for item in records:
        key = f"{item['name']}@{item['version']}"
        require(key not in packages and item.get("files") and item.get("license")
                and item.get("scopes"), f"Invalid package notice: {key}")
        packages.add(key)
        for path in item["files"]:
            require(path.startswith(f"crates/{key}/") and path in files and path not in covered,
                    f"Missing or mismatched license file: {key}")
            covered.add(path)
    summary = "THIRD-PARTY-NOTICES.txt"
    expected = package_licenses.notice_text(target, records)
    require(files.get(summary) == hashlib.sha256(expected).hexdigest(),
            "Third-party notices differ from the license inventory")
    require(covered | {summary} == files.keys(), "Unaccounted license files")


def verify_registry_sources(index, read):
    """Check the packaged source references against the receipt-bound inputs."""
    locks = {scope: registry_evidence.locked_checksums(read("source-locks/" + path), path)
             for scope, path in (("gui", "Cargo.lock"), ("worker", "scripting-runtime/Cargo.lock"),
                                 ("pdf-worker", "pdf-runtime/Cargo.lock"))}
    catalog = json.loads(read("assets/rust-upstream/provenance.json"))
    for item in index["packages"]:
        identity = (item["name"], item["version"])
        key = "@".join(identity)
        scopes = item["scopes"]
        require(scopes and all(s in locks for s in scopes), f"Invalid license scope: {key}")
        hashes = {locks[s].get(identity) for s in scopes}
        if hashes == {None}:
            require("registry_checksum" not in item and
                    (item["evidence"] == "project" or item["evidence"].startswith("vendored-")),
                    f"Unverified package origin: {key}")
            continue
        require(None not in hashes and hashes == {item.get("registry_checksum")},
                f"Registry source differs from lockfile: {key}")
        proof = catalog.get(key)
        if not proof:
            require(item["evidence"] == "registry", f"Missing upstream record: {key}")
            continue
        offset = len(item["files"]) - len(proof["files"])
        supplement = proof.get("supplement", False)
        require((offset > 0 if supplement else offset == 0)
                and item["evidence"] == ("registry+upstream" if supplement else "pinned-upstream")
                and item["upstream_revision"] == proof["license_revision"]
                and item["license"] == proof["license"] and item["repository"] == proof["repository"]
                and item.get("clarification") == proof.get("clarification"),
                f"Upstream evidence differs from source: {key}")
        for i, record in enumerate(proof["files"], offset):
            name = f"crates/{key}/{i:02d}-{Path(record['path']).name}"
            require(item["files"][i] == name and index["files"].get(name) == record["sha256"],
                    f"Upstream notice differs from source: {key}")


def verify_resources(read, size, sums, target, revision, inputs):
    desktop = TARGETS[target]
    directory = resource_prefix(desktop)
    binaries = executable_paths(desktop)
    for kind in WORKER_IDENTITIES:
        binary = binaries["worker" if kind == "python" else "pdf-worker"]
        manifest = directory + kind + "-worker.json"
        require(manifest in sums and binary in sums, f"Missing {kind} worker or {manifest}")
        check_worker(kind, read(manifest, 4096), sums[binary], size(binary))
    prefix = directory + "licenses/"
    name = prefix + "index.json"
    require(name in sums, "Missing license inventory")
    index = json.loads(read(name, 4_000_000))
    files = {path.removeprefix(prefix): checksum for path, checksum in sums.items()
             if path.startswith(prefix) and path != name}
    verify_notices(index, files, inputs, target, revision)
    if revision >= 767:
        verify_registry_sources(index, lambda name: read(prefix + name, 4_000_000))
    check_layout(sums, desktop, files)


def portable(archive, target, revision, inputs, source, version):
    windows = archive.suffix == ".zip"
    prefix = archive.name.removesuffix(".zip" if windows else ".tar.gz")
    desktop = TARGETS[target]
    directory = resource_prefix(desktop)
    binaries = executable_paths(desktop)
    manifest = directory + "SHA256SUMS.txt"
    with (zipfile.ZipFile(archive) if windows else tarfile.open(archive, "r:gz")) as data:
        def size(name):
            member = prefix + "/" + name
            return data.getinfo(member).file_size if windows else data.getmember(member).size

        def read(name, limit, *, header=False):
            member = prefix + "/" + name
            require(header or size(name) <= limit, f"Oversized archive metadata: {name}")
            with (data.open(member) if windows else data.extractfile(member)) as file:
                return file.read(limit)

        raw = read(manifest, 2_000_000)
        sums = checksums(raw)
        require(manifest not in sums, "Manifest includes itself")
        sums[manifest] = hashlib.sha256(raw).hexdigest()
        info = json.loads(read(directory + "build-info.json", 4_000_000))
        require(info["build"] == revision and info["version"] == version, "Mismatched archive version")
        commit = verify_receipt(info, target, inputs)
        for key, name in binaries.items():
            require(sums[name] == info["compilation_receipt"]["artifacts"][key],
                    f"Binary differs from compilation receipt: {name}")
            verify_cpu(read(name, 4096, header=True), target, key == "gui")
        verify_resources(read, size, sums, target, revision, inputs)
        if windows:
            check_graphics(info, sums, source / "assets/windows-renderer.json")
            for name in ("opengl32.dll", "libgallium_wgl.dll"):
                key = "runtime/graphics/" + name
                verify_cpu(read(key, 4096, header=True), target, False)
            expected = sums
        else:
            expected = {name: (digest, size(name),
                               0o755 if name in binaries.values() else 0o644)
                        for name, digest in sums.items()}
    platform = "windows" if windows else "linux"
    tools = runpy.run_path(str(SCRIPTS / f"build-{platform}-app.py"))
    tools["verify_archive"](archive, prefix, expected)
    return commit, len(sums)


def macos(archive, folder, target, inputs, revision, version):
    dmg = runpy.run_path(str(SCRIPTS / "build-macos-dmg.py"))
    mac = runpy.run_path(str(SCRIPTS / "build-macos-app.py"))
    bundle = folder / "SparkLine Studio.app"
    manifest, digests = dmg["read_manifest"](bundle)
    dmg["verify_tree"](bundle, digests)

    def size(name):
        return (bundle / name).stat().st_size

    def read(name, limit):
        require(size(name) <= limit, f"Oversized bundle metadata: {name}")
        return (bundle / name).read_bytes()

    require(macos_version(read("Contents/Info.plist", 65536)) == (version, revision),
            "Mismatched bundle version")
    info = json.loads(read("Contents/Resources/build-info.json", 4_000_000))
    commit = verify_receipt(info, target, inputs)
    verify_resources(read, size, digests, target, revision, inputs)
    arch = "arm64" if target.startswith("aarch64-") else "x86_64"
    for name in ("sparkline-studio", "sparkline-speech-worker", "sparkline-pdf-worker", "sparkline-python-worker"):
        binary = bundle / "Contents/MacOS" / name
        mac["verify_architecture"](binary, arch)
        if name != "sparkline-studio":
            require(digests[f"Contents/MacOS/{name}"] == info["signed_workers"][name],
                    f"Incorrect signed worker: {name}")

    def check_mounted(mounted):
        dmg["ARCHIVE"]["verify_local_signature"](mounted)
        require((mounted.parent / manifest.name).read_bytes() == manifest.read_bytes(),
                "Disk image manifest differs from the verified copy")

    dmg["verify_image"](archive, bundle.name, manifest.name, digests, check_mounted)
    return commit, len(digests)


def verify(directory, source, assets):
    before = package_source.snapshot(source)
    require(not before["dirty"], "Expected a clean source checkout")
    inputs = before["inputs"]
    revision = int((source / "BUILD_REVISION").read_text())
    version = tomllib.loads((source / "Cargo.toml").read_text())["package"]["version"]
    result = {"revision": revision, "version": version,
              "input_count": len(inputs), "packages": []}

    def record(path, target, evidence):
        commit, payloads = evidence
        result["packages"].append(dict(name=path.name, target=target, sha256=assets[path.name],
                                       payloads=payloads, source_commit=commit))

    for system, target in PORTABLE.items():
        ext = "zip" if system.startswith("Windows") else "tar.gz"
        archive = directory / f"SparkLine-Studio-{system}-{revision}.{ext}"
        verify_asset(archive, assets)
        record(archive, target, portable(archive, target, revision, inputs, source, version))
    for arch, cpu, folder in [("arm64", "aarch64", directory), ("x86_64", "x86_64", directory / "intel")]:
        target = cpu + "-apple-darwin"
        archive = directory / f"SparkLine-Studio-macOS-{arch}-{revision}.dmg"
        verify_asset(archive, assets)
        record(archive, target, macos(archive, folder, target, inputs, revision, version))
    require(package_source.snapshot(source) == before, "Source changed during verification")
    _, channel, digest = read_trust(source / "assets/update-trust.json")
    require(inputs.get("assets/update-trust.json") == digest, "Update settings differ from build inputs")
    result["channel"] = channel
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True, help="Local release folder, including both app bundles")
    parser.add_argument("--source", type=Path, required=True, help="Git checkout of the matching source snapshot")
    parser.add_argument("--assets", type=Path, required=True, help="Public filenames and SHA-256 values as JSON")
    args = parser.parse_args()
    print(json.dumps(verify(args.directory.resolve(), args.source.resolve(),
                            json.loads(args.assets.read_bytes())), indent=2))
