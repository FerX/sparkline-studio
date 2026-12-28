"""Build verified GUI/worker and asset notices for either product package.

License evidence is local and pinned. Fetching absent upstream notices is an
explicit maintenance command, never part of ordinary packaging.
"""
from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

import check_asset_provenance
import registry_evidence
from check_asset_provenance import sha256
from package_output import install_outputs

ROOT = Path(__file__).resolve().parents[1]
UPSTREAM = ROOT / "assets/licenses/rust-upstream"
NOTICE_NAME = re.compile(r"licen[cs]e|copying|copyright|notice|^ofl|^ufl|unlicense", re.I)
TEXT_SUFFIXES = {"", ".txt", ".md", ".rst", ".html"}


def product_packages(target):
    """Use actual normal/build feature trees, excluding unused workspace members."""
    packages = {}
    for manifest, package, scope, cargo in [
        (ROOT / "Cargo.toml", "sparkline-studio", "gui", ["cargo"]),
        (ROOT / "scripting-runtime/Cargo.toml", "sparkline-python-worker", "worker",
         ["cargo", "+1.96.0"]),
        (ROOT / "pdf-runtime/Cargo.toml", "sparkline-pdf-worker", "pdf-worker", ["cargo", "+1.96.0"]),
    ]:
        common = ["--manifest-path", str(manifest), "--locked"]
        metadata = json.loads(subprocess.check_output(
            cargo + ["metadata", "--format-version", "1", "--filter-platform", target] + common,
            cwd=ROOT, text=True))
        tree = subprocess.check_output(cargo + ["tree", "--target", target, "-p", package,
            "--edges", "normal,build", "--prefix", "none", "--format", "{p}"] + common,
            cwd=ROOT, text=True)
        selected = set(re.findall(r"^([\w-]+) v([^\s]+)", tree, re.M))
        identities = {(item["name"], item["version"]) for item in metadata["packages"]}
        if not selected or not any(name == package for name, _ in selected) or selected - identities:
            raise ValueError(f"Incomplete dependency inventory for {scope}")
        locked = registry_evidence.checksums(manifest.with_name("Cargo.lock"))
        for item in metadata["packages"]:
            identity = (item["name"], item["version"])
            if identity not in selected:
                continue
            key = "@".join(identity)
            if key in packages and packages[key]["source"] != item["source"]:
                raise ValueError(f"Ambiguous dependency origin: {key}")
            if item["source"] is not None:
                if item["source"] != registry_evidence.CRATES_IO or identity not in locked:
                    raise ValueError(f"Missing crates.io checksum for {key} in {scope}")
                if key in packages and packages[key]["registry_checksum"] != locked[identity]:
                    raise ValueError(f"Inconsistent Cargo checksums: {key}")
                item["registry_checksum"] = locked[identity]
            if key not in packages:
                packages[key] = {**item, "scopes": []}
            packages[key]["scopes"].append(scope)
    return packages


def registry_notices(package, paths=None):
    base = Path(package["manifest_path"]).parent
    result = []
    for path in (base.rglob("*") if paths is None else paths):
        if path.is_symlink() or not path.is_file():
            continue
        if path.suffix.lower() not in TEXT_SUFFIXES:
            continue
        # Font notices often use the font name, e.g. Hack-Regular.txt.
        if NOTICE_NAME.search(path.name) or ("fonts" in path.relative_to(base).parts
                                            and path.suffix.lower() == ".txt"):
            result.append(path)
    declared = package.get("license_file")
    if declared:
        path = base / declared
        if path.is_file() and path.resolve().is_relative_to(base.resolve()):
            result.append(path)
    return sorted(set(result))


def upstream_notices(key, package, entries):
    entry = entries.get(key)
    vcs = Path(package["manifest_path"]).parent / ".cargo_vcs_info.json"
    revision = json.loads(vcs.read_text())["git"]["sha1"] if vcs.exists() else None
    if not entry or entry["revision"] != revision or entry["repository"] != package["repository"] \
            or entry["license"] != package["license"]:
        raise ValueError(f"Missing pinned upstream license evidence: {key}")
    result = []
    for file in entry["files"]:
        path = UPSTREAM / file["path"]
        if not path.resolve().is_relative_to(UPSTREAM.resolve()) or path.is_symlink():
            raise ValueError(f"Invalid license evidence path: {key}")
        if sha256(path) != file["sha256"]:
            raise ValueError(f"Changed upstream license evidence: {key}")
        result.append(path)
    if not result:
        raise ValueError(f"Empty upstream license evidence: {key}")
    return result


def use_upstream(key, entries, has_notices):
    """Keep the original crate notices when adding reviewed reference texts."""
    entry = entries.get(key)
    if entry:
        if bool(entry.get("supplement")) != has_notices:
            raise ValueError(f"Unexpected registry notice coverage: {key}")
        return True
    name = key.split("@")[0]
    if any(k.startswith(name + "@") and v.get("supplement") for k, v in entries.items()):
        raise ValueError(f"Upstream license review required for new version: {key}")
    return not has_notices


def copy_notice(source, destination):
    if not source.is_file() or source.is_symlink() or source.stat().st_size > 4 * 1024 * 1024:
        raise ValueError(f"Missing, unsafe or oversized notice: {source.name}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, destination)


ASSET_DIRECTORIES = tuple(item[0] for item in check_asset_provenance.COLLECTIONS)
SOURCE_LOCKS = ("Cargo.lock", "scripting-runtime/Cargo.lock", "pdf-runtime/Cargo.lock",
                "extensions/nesting/Cargo.lock", "extensions/box-design/Cargo.lock",
                "vendor/i_tree/Cargo.lock")


def curated_hashes(root):
    """Match the full local notice tree against reviewed files, including unused upstream texts."""
    assets = root / "assets"
    if assets.is_symlink():
        raise ValueError("Unsafe notice directory")
    manifest = check_asset_provenance.collection_file(assets, "notice-provenance.json")
    pinned = json.loads(manifest.read_bytes())["files"]
    observed = {path.relative_to(root).as_posix(): path
                for path in registry_evidence.regular_files(assets / "licenses")}
    for name in ("LICENSE", "assets/windows-renderer.json", *check_asset_provenance.FONT_READMES):
        path = root / name
        if path.resolve() != root.resolve() / name or not path.is_file():
            raise ValueError(f"Missing or unsafe notice input: {name}")
        observed[name] = path

    upstream = "assets/licenses/rust-upstream/"
    catalog = upstream + "provenance.json"
    if catalog not in observed or sha256(observed[catalog]) != pinned.get(catalog):
        raise ValueError("Missing or changed upstream notice catalog")
    evidence = json.loads(observed[catalog].read_bytes())
    for item in evidence.values():
        for record in item["files"]:
            name = upstream + record["path"]
            if pinned.setdefault(name, record["sha256"]) != record["sha256"]:
                raise ValueError(f"Conflicting upstream license evidence: {name}")

    if observed.keys() != pinned.keys():
        difference = sorted(observed.keys() ^ pinned.keys())
        raise ValueError(f"Missing or unexpected local notice: {difference[0]}")
    for name, path in observed.items():
        if sha256(path) != pinned[name]:
            raise ValueError(f"Changed local notice: {name}")
    return pinned


def source_notices(paths, *, include_symbols=True):
    """Map packaged notices to the corresponding build inputs, without opening the checkout."""
    notices = {"product/LICENSE": "LICENSE"}
    notices.update({"source-locks/" + name: name for name in SOURCE_LOCKS})
    prefixes = tuple(d + "/" for d in ASSET_DIRECTORIES)
    for name in paths:
        if name.startswith("assets/licenses/"):
            destination = "assets/" + name.removeprefix("assets/licenses/")
        elif name.startswith(prefixes) and Path(name).suffix.lower() in {".txt", ".md", ".json", ".svg"}:
            destination = name
        else:
            continue
        if destination in notices:
            raise ValueError(f"Conflicting packaged notice: {destination}")
        notices[destination] = name
    for name in check_asset_provenance.required_notices(include_symbols=include_symbols):
        if notices.get(name, name) != name:
            raise ValueError(f"Conflicting packaged notice: {name}")
        notices[name] = name
    return notices


def notice_text(target, records):
    project = "AGPL" if any(p["license"] == "AGPL-3.0-only" and
                            p["name"] == "sparkline-studio" for p in records) else "GPL"
    lines = ["SparkLine Studio third-party notices", "", f"Target: {target}",
             f"Each package retains its own license; project {project} does not replace asset licenses.",
             "Build dependencies are included conservatively. See index.json for hashes and scope.", ""]
    for p in records:
        name, version = p["name"], p["version"]
        lines.append(f"{name} {version}: {p['license']} ({', '.join(p['scopes'])})")
        # Older inventories did not retain the Cargo checksum.
        if "registry_checksum" in p:
            lines.append(f"  Source: https://static.crates.io/crates/{name}/{name}-{version}.crate")
            lines.append(f"  SHA-256: {p['registry_checksum']}")
            if p.get("clarification"):
                lines.append(f"  {p['clarification']}")
    return ("\n".join(lines) + "\n").encode("utf-8")


def assemble(destination, target):
    """Prepare privately, validate all evidence, then replace only generated notices."""
    import check_dependencies

    policy = json.loads((ROOT / "security/advisory-policy.json").read_text())
    check_dependencies.verify_backport(policy)
    dbus_proof = check_dependencies.verify_dbus_backport(policy)
    xml_proof = check_dependencies.verify_xml_adapter(policy)
    import check_eframe_vendor
    import check_pdf_vendor
    eframe_proof = check_eframe_vendor.check()
    check_pdf_vendor.check()
    check_asset_provenance.check(ROOT)
    curated = curated_hashes(ROOT)
    # Keep the reviewed hashes for the post-copy check, including the manifests themselves.
    curated.update(check_asset_provenance.manifest_hashes(ROOT))
    entries = json.loads((UPSTREAM / "provenance.json").read_bytes())
    paths = {path.relative_to(ROOT).as_posix() for directory in ASSET_DIRECTORIES
             for path in registry_evidence.regular_files(ROOT / directory)}
    notices = source_notices(sorted(paths | curated.keys()))
    for name in notices.values():
        if name not in curated:
            path = ROOT / name
            if path.resolve() != ROOT / name or not path.is_file():
                raise ValueError(f"Missing or unsafe source notice: {name}")
            curated[name] = sha256(path)
    destination = Path(destination)
    if destination.is_symlink() or (destination.exists() and not destination.is_dir()):
        raise ValueError(f"Expected a directory for generated license notices: {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        stage = Path(temporary) / "licenses"
        stage.mkdir()
        records = []
        for key, package in sorted(product_packages(target).items()):
            if not package.get("license"):
                raise ValueError(f"Missing package license declaration: {key}")
            local = package["source"] is None
            verified = {} if local else registry_evidence.verify(package)
            files = [] if local else registry_notices(package, verified)
            origin = "registry"
            if local:
                origin = "project"
                own_license = Path(package["manifest_path"]).parent / "LICENSE"
                files = [own_license if own_license.is_file() else ROOT /
                    ("extensions/nesting/LICENSE" if package["license"] == "MIT" else "LICENSE")]
                if key in {"hayro-interpret@0.9.0", "hayro-syntax@0.9.0"}:
                    origin = "vendored-pdf-preservation"
                    files = registry_notices(package)
                    base = Path(package["manifest_path"]).parent
                    if (base / "assets/README.md").is_file():
                        files.append(base / "assets/README.md")
                    files += [ROOT / "pdf-runtime/vendor/patch-provenance.json", ROOT / "pdf-runtime/vendor/preserve-import.patch"]
                    if not all((base / name) in files for name in ["LICENSE-MIT", "LICENSE-APACHE"]):
                        raise ValueError("PDF vendor license evidence is incomplete")
                if key == "accesskit_macos@0.18.1":
                    origin = "vendored-kvo-backport"
                    base = ROOT / "vendor/accesskit_macos"
                    if Path(package["manifest_path"]).parent.resolve() != base.resolve():
                        raise ValueError("Unexpected AccessKit license origin")
                    files = [base / "LICENSE-MIT", base / "README.md"]
                if key == "i_tree@0.8.3":
                    origin = "vendored-security-backport"
                    files.append(ROOT / "vendor/i_tree/patch-provenance.json")
                if key == f"zbus@{dbus_proof['version']}":
                    origin = "vendored-dbus-backport"
                    base = ROOT / "vendor/zbus"
                    if own_license.resolve() != (base / "LICENSE").resolve():
                        raise ValueError("Unexpected D-Bus license origin")
                    files = [own_license, base / "patch-provenance.json"]
                if key == f"zbus_xml@{xml_proof['version']}":
                    origin = "vendored-xml-adapter"
                    base = ROOT / "vendor/zbus_xml"
                    if own_license.resolve() != (base / "LICENSE").resolve():
                        raise ValueError("Unexpected XML license origin")
                    files = [own_license, base / "patch-provenance.json"]
                if key == f"eframe@{eframe_proof['version']}":
                    origin = "vendored-glow-patch"
                    base = Path(package["manifest_path"]).parent
                    files = [base / name for name in sorted(eframe_proof["license_files"])]
                    files += [base / "patch-provenance.json", base / "glow.patch"]
            elif use_upstream(key, entries, bool(files)):
                origin = "registry+upstream" if files else "pinned-upstream"
                files.extend(upstream_notices(key, package, entries))
            record = {"name": package["name"], "version": package["version"],
                "license": package["license"], "repository": package["repository"],
                "authors": package["authors"], "scopes": sorted(set(package["scopes"])),
                "evidence": origin, "files": []}
            if not local:
                record["registry_checksum"] = package["registry_checksum"]
            if origin in {"pinned-upstream", "registry+upstream"}:
                proof = entries[key]
                record["upstream_revision"] = proof["license_revision"]
                if proof.get("clarification"):
                    record["clarification"] = proof["clarification"]
            if origin == "vendored-glow-patch":
                record["upstream_revision"] = eframe_proof["revision"]
            if origin == "vendored-dbus-backport":
                record["upstream_revision"] = dbus_proof["revision"]
            if origin == "vendored-xml-adapter":
                record["upstream_revision"] = xml_proof["revision"]
            for index, source in enumerate(files):
                relative = Path("crates") / key / f"{index:02d}-{source.name}"
                copy_notice(source, stage / relative)
                if not local and source.is_relative_to(UPSTREAM):
                    expected = curated[source.relative_to(ROOT).as_posix()]
                    if sha256(stage / relative) != expected:
                        raise ValueError(f"Changed upstream notice during copy: {key}/{source.name}")
                elif not local and sha256(stage / relative) != verified.get(source):
                    raise ValueError(f"Changed Cargo notice during copy: {key}/{source.name}")
                record["files"].append(relative.as_posix())
            records.append(record)
        # Preserve curated source notices, renderer provenance and immutable evidence.
        for name, relative in notices.items():
            copy_notice(ROOT / relative, stage / name)
            if sha256(stage / name) != curated[relative]:
                raise ValueError(f"Changed source notice during copy: {name}")
        manifest = {"schema": 1, "build": (ROOT / "BUILD_REVISION").read_text().strip(),
            "target": target, "scope": "GUI, Python and PDF worker normal/build dependency trees; no MCP binary",
            "packages": records, "files": {p.relative_to(stage).as_posix(): sha256(p)
                for p in sorted(stage.rglob("*")) if p.is_file()}}
        (stage / "THIRD-PARTY-NOTICES.txt").write_bytes(notice_text(target, records))
        manifest["files"]["THIRD-PARTY-NOTICES.txt"] = sha256(stage / "THIRD-PARTY-NOTICES.txt")
        (stage / "index.json").write_text(json.dumps(manifest, indent=2) + "\n")
        verify(stage)
        install_outputs(((stage, destination),))
    return manifest


def verify(directory):
    directory = Path(directory)
    try:
        actual = {p.relative_to(directory).as_posix() for p in registry_evidence.regular_files(directory)}
    except ValueError as error:
        raise ValueError("Unsafe packaged license path") from error
    if "index.json" not in actual:
        raise ValueError("Missing packaged license index")
    manifest = json.loads((directory / "index.json").read_text())
    if actual - {"index.json"} != set(manifest["files"]):
        raise ValueError("License inventory contains missing or unexpected files")
    for name, expected in manifest["files"].items():
        if sha256(directory / name) != expected:
            raise ValueError(f"Changed packaged license: {name}")
    required = ["product/LICENSE", *check_asset_provenance.required_notices()]
    if any(name not in manifest["files"] for name in required):
        raise ValueError("Required product or asset notices are missing")
    check_asset_provenance.check_symbols(directory.resolve() / "assets/symbols")
    for package in manifest["packages"]:
        if not package["files"] or any(name not in manifest["files"] for name in package["files"]):
            raise ValueError("Package notice coverage is incomplete")
    return manifest


def verify_against_source(directory, target):
    actual = verify(directory)
    if actual.get("target") != target:
        raise ValueError("Packaged license target does not match the requested target")
    if actual.get("build") != (ROOT / "BUILD_REVISION").read_text().strip():
        raise ValueError("Packaged license build does not match the source revision")
    # Regenerate metadata and file hashes from the checkout, independently of the package index.
    with tempfile.TemporaryDirectory() as temporary:
        expected = assemble(Path(temporary) / "licenses", target)
    if actual != expected:
        raise ValueError("Packaged licenses differ from the source inventory")
    return actual


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path, help="Assemble licenses in this directory")
    action.add_argument("--verify", type=Path, help="Verify packaged licenses against this source tree")
    args = parser.parse_args()
    if args.verify is not None:
        result = verify_against_source(args.verify, args.target)
    else:
        result = assemble(args.output, args.target)
    print(f"Verified {len(result['packages'])} package notices for {args.target}")
