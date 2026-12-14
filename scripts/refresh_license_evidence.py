"""Explicit maintenance: retrieve missing license texts at immutable upstream revisions.

Ordinary packaging never invokes this command. Review the resulting provenance
and license texts before committing. Registry sources and lockfiles are untouched.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import urllib.error
import urllib.parse
import urllib.request

SPEC = importlib.util.spec_from_file_location("package_licenses", Path(__file__).with_name("package_licenses.py"))
NOTICES = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(NOTICES)


def fetch(url):
    try:
        with urllib.request.urlopen(url, timeout=20) as response:
            data = response.read(4 * 1024 * 1024 + 1)
        if len(data) > 4 * 1024 * 1024 or b"\0" in data:
            raise ValueError("Unexpected upstream license content")
        return data
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        raise


def refresh(packages):
    path = NOTICES.UPSTREAM / "provenance.json"
    provenance = json.loads(path.read_text()) if path.exists() else {}
    groups = {}
    for key, package in packages.items():
        if package["source"] is None or not NOTICES.use_upstream(
                key, provenance, bool(NOTICES.registry_notices(package))):
            continue
        if key in provenance:
            NOTICES.upstream_notices(key, package, provenance)
            continue
        vcs_path = Path(package["manifest_path"]).parent / ".cargo_vcs_info.json"
        vcs = json.loads(vcs_path.read_text()) if vcs_path.exists() else {}
        revision = vcs.get("git", {}).get("sha1")
        parts = urllib.parse.urlparse(package["repository"]).path.strip("/").split("/")
        if urllib.parse.urlparse(package["repository"]).hostname != "github.com" or len(parts) < 2:
            raise ValueError(f"An explicit source review is needed: {key}")
        repository = "/".join(parts[:2]).removesuffix(".git")
        license_revision = revision
        if license_revision is None:
            if key != "winapi-x86_64-pc-windows-gnu@0.4.0":
                raise ValueError(f"No immutable source revision: {key}")
            # This import-library crate predates cargo_vcs_info. Retain that fact;
            # obtain its shared winapi license from the repository's immutable0.3.9 tag.
            line = subprocess.check_output(["git", "ls-remote", "https://github.com/retep998/winapi-rs.git",
                "refs/tags/0.3.9"], text=True).split()
            license_revision = line[0]
        if not re.fullmatch(r"[0-9a-f]{40}", license_revision):
            raise ValueError("Invalid immutable upstream revision")
        groups.setdefault((repository, license_revision), []).append((key, package, revision))
    for (repository, license_revision), members in sorted(groups.items()):
        names = ["LICENSE-MIT", "LICENSE-APACHE", "LICENSE", "LICENSE.txt", "LICENSE.md",
                 "LICENCE", "COPYING", "NOTICE", "LICENSE_1_0.txt"]
        base = f"https://raw.githubusercontent.com/{repository}/{license_revision}/"
        with ThreadPoolExecutor(max_workers=8) as executor:
            fetched = list(executor.map(lambda name: (name, fetch(base + name)), names))
        evidence = []
        for name, data in fetched:
            if data is None:
                continue
            relative = Path(repository.replace("/", "-")) / license_revision / name
            output = NOTICES.UPSTREAM / relative
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_bytes(data)
            evidence.append({"path": relative.as_posix(), "url": base + name,
                             "sha256": hashlib.sha256(data).hexdigest()})
        clarification = None
        if not evidence and repository in {"Logicalshift/flo_curves", "SSheldon/rust-dispatch"}:
            # These old releases declare a license but publish no full text.
            # Preserve the original manifest/authors, and label the canonical
            # license text explicitly; never invent a copyright holder or year.
            declared = members[0][1]["license"]
            if declared not in {"Apache-2.0", "MIT"}:
                raise ValueError("Unreviewed license clarification")
            canonical = ("https://www.apache.org/licenses/LICENSE-2.0.txt" if declared == "Apache-2.0"
                         else "https://spdx.org/licenses/MIT.txt")
            clarification = "Upstream omits full text; original license declaration/authors and official canonical text retained."
            for name, url in [("Cargo.toml", base + "Cargo.toml"),
                              ("LICENSE-" + declared, canonical)]:
                data = fetch(url)
                if data is None:
                    raise ValueError("Missing Apache declaration or canonical text")
                relative = Path(repository.replace("/", "-")) / license_revision / name
                output = NOTICES.UPSTREAM / relative
                output.parent.mkdir(parents=True, exist_ok=True)
                output.write_bytes(data)
                evidence.append({"path": relative.as_posix(), "url": url,
                                 "sha256": hashlib.sha256(data).hexdigest()})
        if not evidence and repository == "nayuki/QR-Code-generator":
            # Only the original license comment is retained, not implementation.
            url = base + "rust/src/lib.rs"
            source = fetch(url)
            if source is None or not source.startswith(b"/*"):
                raise ValueError("Missing original QR copyright/license header")
            data = source[:source.index(b"*/") + 2] + b"\n"
            if b"Permission is hereby granted" not in data or b"Copyright" not in data:
                raise ValueError("Incomplete QR license header")
            relative = Path(repository.replace("/", "-")) / license_revision / "LICENSE-MIT-header.txt"
            output = NOTICES.UPSTREAM / relative
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_bytes(data)
            evidence.append({"path": relative.as_posix(), "url": url,
                             "sha256": hashlib.sha256(data).hexdigest(),
                             "extraction": "Initial complete license comment only"})
        if not evidence:
            raise ValueError(f"No upstream root license found: {repository}@{license_revision}")
        for key, package, revision in members:
            provenance[key] = {"repository": package["repository"], "revision": revision,
                "license_revision": license_revision, "license": package["license"], "files": evidence}
            if clarification:
                provenance[key]["clarification"] = clarification
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(dict(sorted(provenance.items())), indent=2) + "\n")
        print(f"Retrieved {len(evidence)} notices: {repository}@{license_revision[:12]}", flush=True)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(dict(sorted(provenance.items())), indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package-inventory", type=Path, action="append", required=True,
                        help="Private product_packages JSON inventory; repeat for target platforms")
    args = parser.parse_args()
    items = {}
    for source in args.package_inventory:
        items.update(json.loads(source.read_text()))
    refresh(items)
