#!/usr/bin/env python3
"""Build a signed-update input from a complete, verified release directory.

Signing is a separate offline operation. This program never needs a private key.
"""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tempfile
import time
import tomllib
import zipfile

import package_licenses
from package_payload import (
    TARGETS, WORKER_IDENTITIES, check_graphics, check_layout, check_worker, executable_paths,
    macos_version, require, resource_prefix, verify_cpu, verify_receipt,
)
from package_source import digest, snapshot

ROOT = Path(__file__).resolve().parents[1]
TRUST = ROOT / "assets/update-trust.json"


def unique_fields(pairs):
    record = dict(pairs)
    require(len(record) == len(pairs), "Duplicate JSON field")
    return record


def read_trust(path):
    raw = path.read_bytes()
    trust = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_fields)
    require(isinstance(trust, dict) and trust.keys() == {"channel", "ed25519"}
            and trust["channel"] in ("stable", "beta"), "Invalid trust settings")
    encoded = trust["ed25519"]
    require(isinstance(encoded, str), "Configure the verified Ed25519 public key first")
    key = base64.b64decode(encoded, validate=True)
    require(len(key) == 32 and base64.b64encode(key).decode() == encoded, "Invalid Ed25519 public key")
    return key, trust["channel"], hashlib.sha256(raw).hexdigest()


def check_path(name, seen):
    require(len(name) <= 500 and name.lower() not in seen, "Duplicate or long path")
    seen.add(name.lower())
    for part in name.split("/"):
        stem = part.split(".")[0].rstrip()
        require(re.fullmatch(r"[a-zA-Z0-9._ +()@-]{1,200}", part)
                and not part.endswith((".", " "))
                and not re.fullmatch(r"CON|PRN|AUX|NUL|COM\d|LPT\d", stem, re.I),
                "Unsupported update path")


def inventory(folder):
    require(folder.is_dir() and not folder.is_symlink(), "Expected an unpacked release")
    files = {}
    seen = set()
    for path in sorted(folder.rglob("*")):
        require(not path.is_symlink(), "Symlinks are not supported")
        name = path.relative_to(folder).as_posix()
        check_path(name, seen)
        if not path.is_dir():
            require(path.is_file(), "Expected a regular file")
            files[name] = digest(path)
    require(0 < len(files) <= 4096, "Invalid file count")
    return files


def check_workers(folder, resources, files, worker, suffix):
    for kind in WORKER_IDENTITIES:
        binary = (worker / f"sparkline-{kind}-worker{suffix}").as_posix()
        path = resources / f"{kind}-worker.json"
        require(path.is_file() and path.stat().st_size <= 4096,
                f"Missing or oversized {kind} worker or manifest")
        check_worker(kind, path.read_bytes(), files[binary], (folder / binary).stat().st_size)


def identity(info, plist, trust_digest):
    version, revision = macos_version(plist) if plist is not None else (info["version"], info["build"])
    require(isinstance(version, str)
            and re.fullmatch(r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)", version, re.ASCII)
            and all(int(part) < 2**32 for part in version.split("."))
            and type(revision) is int and 0 < revision < 2**64, "Invalid version")
    receipt = info["compilation_receipt"]
    inputs = receipt["source"]["inputs"]
    require(inputs.get("assets/update-trust.json") == trust_digest,
            "Trust settings do not match the executable's source")
    require(inputs.get("BUILD_REVISION") == hashlib.sha256(f"{revision}\n".encode()).hexdigest(),
            "Build number differs from compilation inputs")
    require(receipt["target"] in TARGETS, "Unknown update target")
    return version, revision, TARGETS[receipt["target"]]


def release_tag(version, revision, channel):
    return f"v{version}" + (f"-beta.{revision}" if channel == "beta" else "")


def check_macos_binaries(folder, binaries, target):
    tools = runpy.run_path(str(Path(__file__).with_name("build-macos-app.py")))
    for name in binaries:
        tools["verify_architecture"](folder / name, target.removeprefix("macOS-"))
    subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", folder], check=True)


def release(folder, files, trust_digest, inputs):
    mac = folder.name == "SparkLine Studio.app"
    windows = "sparkline-studio.exe" in files
    if mac:
        require((folder / "Contents/Info.plist").stat().st_size <= 65536, "Oversized bundle metadata")
        metadata = folder / "Contents/Resources/build-info.json"
        sums = folder.with_suffix(".app.payloads.json")
        require(not sums.is_symlink(), "Invalid bundle manifest")
        record = json.loads(sums.read_bytes())
        require(record["schema"] == 1 and record["files"] == files, "Bundle mismatch")
    else:
        directory = folder / "runtime" if windows else folder
        metadata = directory / "build-info.json"
        sums = directory / "SHA256SUMS.txt"
        entries = [line.split("  ", 1) for line in sums.read_text().splitlines()]
        expected = {name: checksum for checksum, name in entries}
        payload = files.copy()
        del payload[sums.relative_to(folder).as_posix()]
        require(len(entries) == len(expected) and payload == expected, "Payload mismatch")
    require(metadata.stat().st_size <= 4_000_000, "Oversized build metadata")
    info = json.loads(metadata.read_bytes(), object_pairs_hook=unique_fields)
    plist = (folder / "Contents/Info.plist").read_bytes() if mac else None
    version, revision, target = identity(info, plist, trust_digest)
    receipt = info["compilation_receipt"]
    verify_receipt(info, receipt["target"], inputs)
    package = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]
    require(package["name"] == "sparkline-studio" and package["version"] == version,
            "Product or version differs from Cargo.toml")
    require(mac == target.startswith("macOS-") and windows == target.startswith("Windows-"),
            "Wrong package layout")
    expected = executable_paths(target)
    binaries = set(expected.values())
    require(binaries <= files.keys(), "Incomplete application")
    require(all((folder / binary).stat().st_size for binary in binaries), "Empty executable")
    if mac:
        # Signing changes the final binary hashes. Check the post-signing worker manifest.
        require(info["signed_workers"] == {Path(name).name: files[name] for name in binaries
                                           if name != expected["gui"]},
                "Signed worker hashes do not match")
        check_macos_binaries(folder, binaries, target)
    else:
        require(all(receipt["artifacts"][key] == files[name] for key, name in expected.items()),
                "Executable hashes differ from the compilation receipt")
        native = binaries.copy()
        if windows:
            check_graphics(info, files, ROOT / "assets/windows-renderer.json")
            native.update("runtime/graphics/" + name for name in info["renderer"]["files"])
        for name in native:
            with (folder / name).open("rb") as binary:
                verify_cpu(binary.read(4096), receipt["target"], name == expected["gui"])
    resources = metadata.parent
    worker = Path(expected["worker"]).parent
    check_workers(folder, resources, files, worker, ".exe" if windows else "")
    licenses = resources / "licenses"
    require(all((licenses / name).is_file() for name in
                ("index.json", "product/LICENSE", "THIRD-PARTY-NOTICES.txt")), "Missing license evidence")
    notices = package_licenses.verify_against_source(licenses, receipt["target"])
    require(notices["build"] == str(revision), "License revision differs from release")
    check_layout(files, target, notices["files"])
    return version, revision, target, binaries, (folder.name + "/" if mac else "")


def check_archive(archive, meta, channel, trust_digest):
    """Check the exact bytes being sealed without extracting or running the application."""
    require(not archive.is_symlink() and type(meta["bytes"]) is int
            and 0 < archive.stat().st_size == meta["bytes"] <= 768 * 1024**2
            and digest(archive) == meta["sha256"], "Missing or changed update")
    entries = meta["files"]
    require(isinstance(entries, list) and 0 < len(entries) <= 4096, "Invalid archive inventory")
    target = meta["target"]
    require(target in TARGETS.values(), "Unknown update target")
    mac = target.startswith("macOS-")
    prefix = "SparkLine Studio.app/" if mac else ""
    resources = prefix + resource_prefix(target)
    binaries = {prefix + name for name in executable_paths(target).values()}
    seen = set()
    with zipfile.ZipFile(archive) as check:
        members = check.infolist()
        require(len(members) == len(entries) and sum(m.file_size for m in members) <= meta["bytes"],
                "Archive inventory mismatch")
        # Stored ZIP32 with ASCII names, no data descriptors, comments or extra records.
        # Each name occurs in both the local header and the central directory.
        local_header, directory_entry, directory_end = 30, 46, 22
        expected_bytes = directory_end
        files = {}
        require(not check.comment, "Unexpected ZIP metadata")
        for member, entry in zip(members, entries):
            name = member.filename
            check_path(name, seen)
            require(name == member.orig_filename and not member.comment and not member.extra,
                    "Unexpected ZIP metadata")
            expected_bytes += local_header + directory_entry + 2 * len(name) + member.file_size
            require(name.startswith(prefix) and member.compress_type == zipfile.ZIP_STORED
                    and member.file_size == member.compress_size
                    and isinstance(entry, dict) and type(entry.get("size")) is int
                    and type(entry.get("executable")) is bool, "Invalid archive entry")
            with check.open(member) as stream:
                checksum = hashlib.file_digest(stream, "sha256").hexdigest()
            require(entry == dict(path=name, size=member.file_size, executable=name in binaries,
                                  sha256=checksum), "Archived file differs from receipt")
            files[name.removeprefix(prefix)] = checksum
        require(expected_bytes == meta["bytes"], "Unexpected ZIP metadata")
        licenses = resource_prefix(target) + "licenses/"
        index = licenses + "index.json"
        require(index in files and check.getinfo(prefix + index).file_size <= 4_000_000,
                "Missing or oversized license index")
        notices = json.loads(check.read(prefix + index), object_pairs_hook=unique_fields)
        require(isinstance(notices, dict) and isinstance(notices.get("files"), dict)
                and isinstance(notices.get("target"), str) and TARGETS.get(notices["target"]) == target
                and notices.get("build") == str(meta["revision"]), "Wrong license inventory identity")
        check_layout(files, target, notices["files"])
        require(all(files[licenses + name] == checksum
                    for name, checksum in notices["files"].items()), "Changed license in update")
        require(all(check.getinfo(name).file_size > 0 for name in binaries), "Empty executable")
        metadata = check.getinfo(resources + "build-info.json")
        require(metadata.file_size <= 4_000_000, "Oversized build metadata")
        info = json.loads(check.read(metadata), object_pairs_hook=unique_fields)
        plist = None
        if mac:
            bundle = check.getinfo(prefix + "Contents/Info.plist")
            require(bundle.file_size <= 65536, "Oversized bundle metadata")
            plist = check.read(bundle)
        version, revision, actual = identity(info, plist, trust_digest)
        require(type(meta["revision"]) is int and revision == meta["revision"] and actual == target
                and meta["tag"] == release_tag(version, revision, channel), "Wrong update identity")


def prepare(folder, destination, days=30, trust_path=TRUST):
    _, channel, trust_digest = read_trust(trust_path)
    require(type(days) is int and 1 <= days <= 365, "Invalid expiry")
    require(not destination.resolve().is_relative_to(folder.resolve()), "Use a separate output directory")
    before = snapshot(ROOT)
    require(not before["dirty"], "Expected a clean source checkout")
    files = inventory(folder)
    version, revision, target, binaries, prefix = release(folder, files, trust_digest, before["inputs"])
    tag = release_tag(version, revision, channel)
    stem = f"SparkLine-Update-{target}-{revision}"
    destination.mkdir(parents=True, exist_ok=True)
    entries = []
    with tempfile.TemporaryDirectory(dir=destination) as tmp:
        archive = Path(tmp) / (stem + ".zip")
        with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_STORED) as package:
            for name, checksum in files.items():
                source = folder / name
                size = source.stat().st_size
                require(size <= 768 * 1024**2, "Oversized input")
                entry = dict(path=prefix + name, size=size, executable=name in binaries, sha256=checksum)
                entries.append(entry)
                with source.open("rb") as src, package.open(zipfile.ZipInfo(entry["path"]), "w") as out:
                    shutil.copyfileobj(src, out)
                require(archive.stat().st_size <= 768 * 1024**2, "Oversized update")
        require(inventory(folder) == files, "Release changed during packaging")
        require(archive.stat().st_size <= 768 * 1024**2, "Oversized update")
        meta = dict(product="sparkline-studio-update-v1", tag=tag, target=target,
                    revision=revision, expires=int(time.time()) + days * 86400,
                    bytes=archive.stat().st_size, sha256=digest(archive), files=entries)
        check_archive(archive, meta, channel, trust_digest)
        require(snapshot(ROOT) == before and digest(trust_path) == trust_digest,
                "Source changed during update preparation")
        message = json.dumps(meta, sort_keys=True, separators=(",", ":")).encode()
        require(len(message) < 1500000, "Oversized manifest")
        output = destination / (stem + ".unsigned")
        require(not output.exists() and not (destination / archive.name).exists()
                and not (destination / (stem + ".json")).exists(), "Use a fresh destination")
        with output.open("xb") as file:
            file.write(message)
        archive.rename(destination / archive.name)
    return output


def seal(message, detached, trust_path=TRUST):
    key, channel, trust_digest = read_trust(trust_path)
    require(message.stat().st_size < 1500000 and detached.stat().st_size == 64, "Invalid signed input")
    data = message.read_bytes()
    sig = detached.read_bytes()
    require(len(sig) == 64 and len(data) < 1500000, "Invalid signed input")
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        public = root / "public.der"
        public.write_bytes(bytes.fromhex("302a300506032b6570032100") + key)
        (root / "signed").write_bytes(data)
        (root / "proof").write_bytes(sig)
        subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
                        "-inkey", str(public), "-in", str(root / "signed"), "-sigfile", str(root / "proof")],
                       check=True, stdout=subprocess.DEVNULL)
    meta = json.loads(data.decode("utf-8"), object_pairs_hook=unique_fields)
    require(isinstance(meta, dict) and set(meta) == {
        "product", "tag", "target", "revision", "expires", "bytes", "sha256", "files"
    }, "Invalid manifest fields")
    require(meta["product"] == "sparkline-studio-update-v1"
            and type(meta["expires"]) is int and 0 < meta["expires"] - int(time.time()) <= 366 * 86400
            and message.name == f"SparkLine-Update-{meta['target']}-{meta['revision']}.unsigned",
            "Wrong or expired update")
    check_archive(message.with_suffix(".zip"), meta, channel, trust_digest)
    envelope = dict(payload=base64.b64encode(data).decode(), signature=base64.b64encode(sig).decode())
    destination = message.with_suffix(".json")
    with destination.open("x", encoding="utf-8") as file:
        json.dump(envelope, file, sort_keys=True)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    tasks = parser.add_subparsers(dest="action", required=True)
    pack = tasks.add_parser("prepare")
    pack.add_argument("folder", type=Path)
    pack.add_argument("destination", type=Path)
    pack.add_argument("--days", type=int, default=30)
    bind = tasks.add_parser("seal")
    bind.add_argument("message", type=Path)
    bind.add_argument("signature", type=Path)
    args = parser.parse_args()
    if args.action == "prepare":
        print(prepare(args.folder, args.destination, args.days))
    else:
        print(seal(args.message, args.signature))


if __name__ == "__main__":
    main()
