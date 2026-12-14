"""Verify the pinned eframe source, local Glow patch, and license texts."""
import hashlib
import json
from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def check(root=ROOT):
    base = root / "vendor/eframe"
    proof = json.loads((base / "patch-provenance.json").read_text())
    manifest = tomllib.loads((root / "Cargo.toml").read_text())
    package_lock = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    eframe = [item for item in package_lock if item["name"] == "eframe"]
    if (manifest["patch"]["crates-io"]["eframe"]["path"] != "vendor/eframe"
            or len(eframe) != 1 or "source" in eframe[0]
            or eframe[0]["version"] != proof["version"]):
        raise ValueError("Cargo does not select the reviewed eframe patch")
    expected = {**proof["original_files"], **proof["patched_files"], **proof["license_files"],
                "glow.patch": proof["patch_sha256"]}
    actual = set()
    for path in base.rglob("*"):
        relative = path.relative_to(base)
        if relative.parts[0] == "target":
            continue
        if path.is_symlink():
            raise ValueError(f"Unexpected symlink in eframe vendor: {relative}")
        if path.is_file():
            actual.add(relative.as_posix())
    if actual != set(expected) | {"patch-provenance.json"}:
        raise ValueError("Unexpected eframe vendor files")
    for name, sha in expected.items():
        if hashlib.sha256((base / name).read_bytes()).hexdigest() != sha:
            raise ValueError(f"Changed eframe vendor file: {name}")
    return proof


if __name__ == "__main__":
    receipt = check()
    print(f"Verified eframe {receipt['version']} source, patch, and license files")
