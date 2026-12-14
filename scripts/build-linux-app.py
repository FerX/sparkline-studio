#!/usr/bin/env python3
"""Build and verify a local Linux archive with both required workers."""

import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

import package_licenses
import package_privacy
import package_source

ROOT = Path(__file__).resolve().parents[1]
MACHINES = {"aarch64-unknown-linux-gnu": "AArch64", "x86_64-unknown-linux-gnu": "Advanced Micro Devices X86-64"}
WORKERS = {
    "worker": ("sparkline-python-worker", "scripting-runtime", "python-worker.json",
               "SparkLine Python worker protocol1 Monty1.4.0"),
    "pdf-worker": ("sparkline-pdf-worker", "pdf-runtime", "pdf-worker.json",
                   "SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3"),
}
GUI = "sparkline-studio"


def build(target, environment):
    flags = ["build", "--release", "--locked", "--target", target]
    subprocess.run(["cargo", *flags, "--bin", GUI], cwd=ROOT, env=environment, check=True)
    for _, directory, _, _ in WORKERS.values():
        subprocess.run(["cargo", "+1.96.0", *flags, "--manifest-path", f"{directory}/Cargo.toml"],
                       cwd=ROOT, env=environment, check=True)


def inspect_elf(binary, target, revision_marker):
    if binary.is_symlink() or not binary.is_file() or not os.access(binary, os.X_OK):
        raise ValueError(f"Expected a regular executable: {binary.name}")
    description = subprocess.check_output(
        ["readelf", "--wide", "--file-header", "--program-headers", "--dynamic", "--version-info", str(binary)],
        env=os.environ | {"LC_ALL": "C"}, text=True,
    )
    header = dict(re.findall(r"^\s*(Class|Data|Machine|Type):\s*(.+)$", description, re.M))
    interpreter = "/lib/ld-linux-aarch64.so.1" if target.startswith("aarch64") else "/lib64/ld-linux-x86-64.so.2"
    if (header.get("Class") != "ELF64" or header.get("Machine") != MACHINES[target]
            or "little endian" not in header.get("Data", "")
            or not header.get("Type", "").startswith(("DYN ", "EXEC "))
            or f"[Requesting program interpreter: {interpreter}]" not in description):
        raise ValueError(f"Wrong executable format for {target}: {binary.name}")
    if re.search(r"\((?:RPATH|RUNPATH)\)", description):
        raise ValueError(f"Unexpected embedded library search path: {binary.name}")
    needed = sorted(set(re.findall(r"\(NEEDED\).*\[([^\]]+)\]", description)))
    if any("/" in name for name in needed):
        raise ValueError(f"Unexpected library dependency path: {binary.name}")
    glibc_versions = re.findall(r"\bName: GLIBC_(\d+(?:\.\d+)+)\b", description)
    if not glibc_versions:
        raise ValueError(f"Missing glibc version information: {binary.name}")
    if revision_marker.encode() not in binary.read_bytes():
        raise ValueError(f"Expected executable version marker is missing: {binary.name}")
    return {
        "interpreter": interpreter,
        "needed": needed,
        "highest_glibc_symbol_version": max(glibc_versions, key=lambda value: tuple(map(int, value.split(".")))),
    }


def verify_archive(archive, prefix, expected):
    """Check the stream in order, including member type, mode and exact contents."""
    with gzip.open(archive, "rb") as stream, tarfile.open(fileobj=stream, mode="r|") as source:
        for name, (digest, size, mode) in expected.items():
            member = source.next()
            if (member is None or member.name != f"{prefix}/{name}" or member.type != tarfile.REGTYPE
                    or member.size != size or member.mode != mode or member.mtime != 0
                    or member.uid != 0 or member.gid != 0 or member.uname or member.gname):
                raise ValueError(f"Unexpected archive member: {name}")
            with source.extractfile(member) as payload:
                if hashlib.file_digest(payload, "sha256").hexdigest() != digest:
                    raise ValueError(f"Archived payload checksum mismatch: {name}")
        if source.next() is not None:
            raise ValueError("Unexpected extra archive member")
        # Read through the gzip trailer to verify its checksum, even after tar EOF.
        while stream.read(64 * 1024):
            pass


def write_archive(archive, stage, prefix, executables):
    sums = stage / "SHA256SUMS.txt"
    expected = {}
    for path in sorted(stage.rglob("*")):
        name = path.relative_to(stage).as_posix()
        if path.is_symlink():
            raise ValueError(f"Unexpected package symlink: {name}")
        if path.is_file():
            mode = 0o755 if name in executables else 0o644
            expected[name] = (package_source.digest(path), path.stat().st_size, mode)
    with sums.open("x", encoding="utf-8") as manifest:
        manifest.writelines(f"{checksum}  {name}\n" for name, (checksum, _, _) in expected.items())
    expected[sums.name] = (package_source.digest(sums), sums.stat().st_size, 0o644)

    with archive.open("wb") as output:
        with gzip.GzipFile(filename="", mode="wb", fileobj=output, compresslevel=6, mtime=0) as stream:
            with tarfile.open(fileobj=stream, mode="w") as result:
                for name, (_, size, mode) in expected.items():
                    member = tarfile.TarInfo(f"{prefix}/{name}")
                    member.size = size
                    member.mode = mode
                    with (stage / name).open("rb") as payload:
                        result.addfile(member, payload)
    return expected


def assemble(output, artifacts, target, revision, receipt, mappings):
    prefix = f"SparkLine-Studio-Linux-{target.split('-')[0]}-{revision}"
    markers = {"gui": f"SPARKLINE_BUILD_REVISION={revision}\n"}
    markers.update({key: entry[3] for key, entry in WORKERS.items()})
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".sparkline-package-", dir=output.parent) as temporary:
        work = Path(temporary)
        stage = work / prefix
        stage.mkdir()
        elf = {}
        for key, binary in artifacts.items():
            if binary.is_symlink() or not binary.is_file() or not os.access(binary, os.X_OK):
                raise ValueError(f"Expected a regular executable: {binary.name}")
            staged = package_source.stage_verified_binary(binary, stage / binary.name,
                                                          receipt["artifacts"][key])
            staged.chmod(0o755)
            elf[binary.name] = inspect_elf(staged, target, markers[key])
        for key, (binary, _, manifest, identity) in WORKERS.items():
            digest = receipt["artifacts"][key]
            (stage / manifest).write_text(json.dumps({"identity": identity, "sha256": digest}, indent=2) + "\n")
        package_licenses.assemble(stage / "licenses", target)
        (stage / "build-info.json").write_text(json.dumps({
            "version": tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"],
            "build": int(revision),
            "compilation_receipt": receipt,
            "elf": elf,
        }, indent=2) + "\n")
        (stage / "README.txt").write_text(f"""SparkLine Studio - {target} - build {revision}

Extract the complete archive and run ./sparkline-studio in a graphical session.
Keep both workers and their JSON manifests beside the application.
A GNU/Linux system with glibc and system graphics libraries for X11 or Wayland
is required. build-info.json records the linked dependencies and glibc symbols.
Graphics libraries loaded at runtime are supplied by the desktop system.
See licenses/ for notices and SHA256SUMS.txt for payload checksums.
""")
        package_privacy.require_no_local_paths(stage, mappings)
        archive = work / "package.tar.gz"
        expected = write_archive(archive, stage, prefix, elf)
        verify_archive(archive, prefix, expected)
        if package_source.snapshot(ROOT) != receipt["source"]:
            raise ValueError("Source changed during packaging; rebuild this source")
        with archive.open("rb") as verified:
            os.fsync(verified.fileno())
        digest = package_source.digest(archive)
        os.replace(archive, output)
    print(json.dumps({"path": str(output), "sha256": digest, "build": revision,
                      "target": target, "files": len(expected)}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-build", action="store_true", help="Use a valid release compilation receipt")
    parser.add_argument("--output", type=Path, help="Destination ending with .tar.gz")
    args = parser.parse_args()
    if sys.platform != "linux":
        parser.error("Run the packager on the target GNU/Linux architecture")
    host = re.search(r"^host: (\S+)$", subprocess.check_output(["rustc", "-vV"], cwd=ROOT, text=True), re.M)
    if not host or host[1] not in MACHINES:
        parser.error("Expected a native aarch64 or x86_64 GNU/Linux Rust toolchain")
    target = host[1]
    revision = (ROOT / "BUILD_REVISION").read_text().strip()
    if not revision.isascii() or not revision.isdecimal():
        parser.error("BUILD_REVISION must contain a decimal build number")
    output = (args.output or ROOT / "dist" / f"SparkLine-Studio-Linux-{target.split('-')[0]}-{revision}.tar.gz").resolve()
    if not output.name.endswith(".tar.gz"):
        parser.error("--output must end with .tar.gz")
    if not shutil.which("readelf") or not subprocess.check_output(["readelf", "--version"], text=True).startswith("GNU readelf"):
        parser.error("GNU readelf is required to verify ELF executables")
    mappings = package_privacy.path_mappings(ROOT, os.environ)
    environment = package_privacy.compiler_environment(mappings)
    target_dir = (ROOT / environment.get("CARGO_TARGET_DIR", "target")).resolve()
    environment["CARGO_TARGET_DIR"] = str(target_dir)
    release = target_dir / target / "release"
    artifacts = {"gui": release / GUI}
    artifacts.update({key: release / entry[0] for key, entry in WORKERS.items()})
    receipt_path = release / "compilation-receipt.json"
    if not args.skip_build:
        before = package_source.snapshot(ROOT)
        build(target, environment)
        package_source.record(ROOT, receipt_path, before, artifacts, target, "release")
    receipt = package_source.verify(ROOT, receipt_path, artifacts, target, "release")
    assemble(output, artifacts, target, revision, receipt, mappings)


if __name__ == "__main__":
    main()
