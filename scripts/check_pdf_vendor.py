"""Check all original and modified PDF backend bytes against reviewed provenance."""
from pathlib import Path
import json

from check_asset_provenance import sha256
from registry_evidence import regular_files

ROOT = Path(__file__).resolve().parents[1]
VENDOR = ROOT / "pdf-runtime/vendor"


def check():
    manifest = VENDOR / "patch-provenance.json"
    patch = VENDOR / "preserve-import.patch"
    if VENDOR.is_symlink() or manifest.is_symlink() or patch.is_symlink():
        raise ValueError("Unexpected PDF vendor link")
    provenance = json.loads(manifest.read_text())
    if sha256(patch) != provenance["patch_sha256"]:
        raise ValueError("PDF backend patch changed")
    names = [entry["package"] for entry in provenance["packages"]]
    if sorted(names) != ["hayro-interpret", "hayro-syntax"]:
        raise ValueError("Unexpected PDF vendor package inventory")
    count = 0
    for package in provenance["packages"]:
        base = VENDOR / package["package"]
        original = package["original_files"]
        expected = {**original, **package["patched_files"]}
        actual = {str(path.relative_to(base)) for path in regular_files(base)}
        if actual != set(expected) | {"upstream-hashes.json"}:
            raise ValueError(f"Unexpected PDF vendor files: {package['package']}")
        if json.loads((base / "upstream-hashes.json").read_text()) != original:
            raise ValueError(f"Changed upstream PDF hashes: {package['package']}")
        for relative, digest in expected.items():
            path = base / relative
            if sha256(path) != digest:
                raise ValueError(f"Changed PDF vendor file: {path}")
            count += 1
        for license_name in ["LICENSE-APACHE", "LICENSE-MIT"]:
            if original[license_name] != expected[license_name]:
                raise ValueError("PDF upstream license modified")
    print(json.dumps({"packages": len(provenance["packages"]), "verified_files": count, "status": "ok"}))


if __name__ == "__main__":
    check()
