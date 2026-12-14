"""Checks shared by release archives and unpacked desktop updates."""
import hashlib
import json
import plistlib
import re
import struct


TARGETS = {
    "aarch64-apple-darwin": "macOS-arm64",
    "x86_64-apple-darwin": "macOS-x86_64",
    "x86_64-pc-windows-gnu": "Windows-x64",
    "x86_64-unknown-linux-gnu": "Linux-x86_64",
    "aarch64-unknown-linux-gnu": "Linux-aarch64",
}

WORKER_IDENTITIES = {
    "python": "SparkLine Python worker protocol1 Monty1.4.0",
    "pdf": "SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3",
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def executable_paths(target):
    mac = target.startswith("macOS-")
    windows = target.startswith("Windows-")
    prefix = "Contents/MacOS/" if mac else ""
    worker = "runtime/" if windows else prefix
    suffix = ".exe" if windows else ""
    paths = {"gui": prefix + "sparkline-studio" + suffix,
             "worker": worker + "sparkline-python-worker" + suffix,
             "pdf-worker": worker + "sparkline-pdf-worker" + suffix}
    if mac:
        paths["speech"] = prefix + "sparkline-speech-worker"
    return paths


def resource_prefix(target):
    if target.startswith("macOS-"):
        return "Contents/Resources/"
    return "runtime/" if target.startswith("Windows-") else ""


def check_layout(files, target, notices):
    """Match the assembler output independently of the payload checksum manifest."""
    root = resource_prefix(target)
    expected = set(executable_paths(target).values())
    expected.update(root + name for name in ("build-info.json", "licenses/index.json"))
    expected.update(f"{root}{kind}-worker.json" for kind in WORKER_IDENTITIES)
    expected.update(root + "licenses/" + name for name in notices)
    if target.startswith("macOS-"):
        expected.update(("Contents/Info.plist", "Contents/_CodeSignature/CodeResources",
                         root + "SparkLine.icns"))
    else:
        expected.update(("README.txt", root + "SHA256SUMS.txt"))
        if target.startswith("Windows-"):
            expected.update(("runtime/graphics/opengl32.dll", "runtime/graphics/libgallium_wgl.dll"))
    require(set(files) == expected, "Missing or unexpected desktop package file")


def check_worker(kind, data, checksum, size):
    require(0 < len(data) <= 4096 and 0 < size <= 256 * 1024**2,
            f"Missing or oversized {kind} worker or manifest")
    manifest = json.loads(data)
    require(isinstance(manifest, dict) and manifest.get("identity") == WORKER_IDENTITIES[kind]
            and manifest.get("sha256") == checksum, f"Wrong {kind} worker manifest")


def macos_version(data):
    info = plistlib.loads(data)
    require(info.get("CFBundleIdentifier") == "org.sparkline.prototype.studio"
            and info.get("CFBundleExecutable") == "sparkline-studio"
            and info.get("SparkLineBuildProfile") == "release", "Wrong application identity")
    return info["CFBundleShortVersionString"], int(info["CFBundleVersion"])


def check_graphics(info, files, spec_path):
    inputs = info["compilation_receipt"]["source"]["inputs"]
    raw = spec_path.read_bytes()
    require(inputs.get("assets/windows-renderer.json") == hashlib.sha256(raw).hexdigest(),
            "Renderer settings differ from compilation inputs")
    spec = json.loads(raw)
    require(info.get("renderer") == spec and set(spec["files"]) == {"opengl32.dll", "libgallium_wgl.dll"}
            and all(files.get("runtime/graphics/" + name) == checksum
                    for name, checksum in spec["files"].items()), "Wrong or missing Windows renderer")


def verify_receipt(info, target, inputs):
    receipt = info["compilation_receipt"]
    source = receipt["source"]
    require(type(receipt["schema"]) is int and receipt["schema"] == 1 and receipt["target"] == target
            and receipt["profile"] == "release", f"Wrong compilation target or profile: {target}")
    require(source["dirty"] is False and inputs and source["inputs"] == inputs,
            f"Different build inputs or dirty source: {target}")
    commit = source.get("commit")
    require(isinstance(commit, str) and len(commit) in (40, 64)
            and re.fullmatch("[a-f0-9]+", commit) and commit.strip("0"), "Invalid source commit")
    return source["commit"]


def verify_cpu(header, target, gui):
    if target.endswith("windows-gnu"):
        require(header[:2] == b"MZ" and len(header) >= 64, "Missing DOS header")
        offset = int.from_bytes(header[60:64], "little")
        require(header[offset:offset+6] == b"PE\0\0\x64\x86" and
                header[offset+24:offset+26] == b"\x0b\x02", "Expected PE32+ x64")
        if gui:
            require(header[offset+92:offset+94] == b"\x02\0", "Expected Windows GUI subsystem")
    else:
        cpu = 183 if target.startswith("aarch64-") else 62
        require(header[:6] == b"\x7fELF\x02\x01" and header[18:20] == struct.pack("<H", cpu),
                f"Wrong ELF class, byte order or CPU for {target}")
