"""Audit all owned lockfiles; keep raw findings and narrowly scoped, expiring decisions."""
import argparse
from datetime import date
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
AUDIT_VERSION = "cargo-audit 0.22.2"
LOCKFILES = ["Cargo.lock", "scripting-runtime/Cargo.lock", "pdf-runtime/Cargo.lock",
             "extensions/box-design/Cargo.lock", "extensions/nesting/Cargo.lock",
             "vendor/i_tree/Cargo.lock"]


def verify_backport(policy):
    review = next(d for d in policy["decisions"] if d.get("require_local_backport"))
    if date.fromisoformat(review["expires"]) < date.today():
        raise ValueError("The security-backport review expired")
    base = ROOT / "vendor/i_tree"
    proof = json.loads((base / "patch-provenance.json").read_text())
    digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
    if digest(base / "patch-provenance.json") != policy["i_tree_backport_sha256"]:
        raise ValueError("The reviewed checked-index backport changed")
    files = {**proof["original_files"], **proof["patched_files"], **proof["added_files"]}
    for name, expected in files.items():
        path = base / name
        if path.is_symlink() or digest(path) != expected:
            raise ValueError(f"Changed security-backport source: {name}")
    actual = {p.relative_to(base).as_posix() for p in base.rglob("*") if p.is_file()
              and "target" not in p.relative_to(base).parts}
    if actual != set(files) | {"Cargo.lock", "patch-provenance.json"}:
        raise ValueError("Unexpected security-backport files")
    for manifest in [ROOT / "Cargo.toml", ROOT / "extensions/nesting/Cargo.toml"]:
        parsed = tomllib.loads(manifest.read_text())
        relative = parsed["patch"]["crates-io"]["i_tree"]["path"]
        if (manifest.parent / relative).resolve() != base.resolve():
            raise ValueError("The geometry owner no longer uses the reviewed backport")


def verified_local_patch(root, name, expected):
    """Match every source, its license, and the override for a reviewed crate."""
    relative = f"vendor/{name}"
    base = root / relative
    label = "XML adapter" if name == "zbus_xml" else "D-Bus backport"
    proof_file = base / "patch-provenance.json"
    if (base.parent.is_symlink() or base.is_symlink()
            or any(path.is_symlink() for path in base.rglob("*"))):
        raise ValueError(f"Unexpected symlink in {label}")
    raw = proof_file.read_bytes()
    if hashlib.sha256(raw).hexdigest() != expected:
        raise ValueError(f"{label} provenance changed")
    proof = json.loads(raw)
    actual = {p.relative_to(base).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
              for p in base.rglob("*") if p.is_file() and p != proof_file}
    if actual != proof["files"]:
        raise ValueError(f"Unexpected {label} files or content")
    manifest = tomllib.loads((root / "Cargo.toml").read_text())
    if manifest["patch"]["crates-io"].get(name) != {"path": relative}:
        raise ValueError(f"{label} path changed")
    return proof, tomllib.loads((root / "Cargo.lock").read_text())["package"]


def verify_dbus_backport(policy, root=ROOT, today=None):
    """Cargo audit does not match local sources. Check both D-Bus branches here."""
    proof, packages = verified_local_patch(root, "zbus", policy["zbus_backport_sha256"])
    if date.fromisoformat(proof["review_by"]) < (today or date.today()):
        raise ValueError("The D-Bus backport review expired")
    libraries = [p for p in packages if p["name"] == "zbus"]
    local = [p for p in libraries if p["version"] == proof["version"]]
    registry = [p for p in libraries if p["version"] == proof["reference_version"]]
    if (len(libraries) != 2 or len(local) != 1 or len(registry) != 1
            or "source" in local[0] or "checksum" in local[0]
            or registry[0].get("source") != CRATES_IO
            or registry[0].get("checksum") != proof["reference_sha256"]):
        raise ValueError("Unexpected local or upstream zbus dependency in Cargo.lock")
    return proof


def verify_xml_adapter(policy, root=ROOT):
    """Keep the AT-SPI path patch and the audited registry parser inseparable."""
    proof, packages = verified_local_patch(root, "zbus_xml", policy["xml_adapter_sha256"])
    adapters = [p for p in packages if p["name"] == "zbus_xml"]
    parsers = [p for p in packages if p["name"] == "quick-xml"]
    if (len(adapters) != 1 or adapters[0]["version"] != proof["version"]
            or "source" in adapters[0] or "quick-xml" not in adapters[0]["dependencies"]
            or len(parsers) != 1 or parsers[0].get("source") != CRATES_IO
            or parsers[0]["version"] != proof["parser_version"]
            or parsers[0].get("checksum") != proof["parser_sha256"]):
        raise ValueError("Unexpected XML adapter or parser in Cargo.lock")
    return proof


def locked_boundary_matches(packages, reviewed):
    """Check the exact source and reverse edges of the reviewed packages."""
    for name, pin in reviewed.items():
        version = pin["version"]
        matches = [package for package in packages
                   if package["name"] == name and package["version"] == version]
        if len(matches) != 1:
            return False
        package = matches[0]
        if (package.get("source"), package.get("checksum")) != (CRATES_IO, pin["checksum"]):
            return False
        if "dependents" in pin:
            identities = {name, f"{name} {version}"}
            dependents = sorted(
                f'{owner["name"]} {owner["version"]}'
                for owner in packages
                if any(dependency.partition(" (")[0] in identities
                       for dependency in owner.get("dependencies", ()))
            )
            if dependents != sorted(pin["dependents"]):
                return False
    return True


def advisory_definition_sha256(item):
    definition = [item["advisory"], item.get("affected"), item.get("versions")]
    return hashlib.sha256(json.dumps(definition, sort_keys=True).encode("utf-8")).hexdigest()


def classify(report, lockfile, policy, today, packages=()):
    accepted, unexpected = [], []
    decisions = []
    for decision in policy["decisions"]:
        if lockfile not in decision["lockfiles"]:
            continue
        reviewed = decision.get("reviewed_packages", {})
        if "advisories" in decision and reviewed.get(decision["package"], {}).get("version") != decision["version"]:
            continue
        if locked_boundary_matches(packages, reviewed):
            decisions.append(decision)
    findings = [("vulnerability", item) for item in report["vulnerabilities"]["list"]]
    findings += [(kind, item) for kind, items in report.get("warnings", {}).items() for item in items]
    for kind, item in findings:
        advisory_id = (item.get("advisory") or {}).get("id")
        package = item["package"]
        key = (kind, package["name"], package["version"])
        decision = next((d for d in decisions if
            (d["kind"], d["package"], d["version"]) == key
            and (d.get("advisory") == advisory_id or advisory_id in d.get("advisories", ()))
        ), None) if advisory_id else None
        if decision and decision.get("require_local_backport") and \
                ("source" not in package or package["source"] is not None):
            decision = None
        if decision and "advisories" in decision:
            expected = policy["advisory_definition_sha256"].get(advisory_id)
            if advisory_definition_sha256(item) != expected:
                decision = None
        if not decision or date.fromisoformat(decision["expires"]) < today:
            unexpected.append({"kind": kind, "advisory": advisory_id,
                               "package": package["name"], "version": package["version"]})
        else:
            accepted.append({"kind": kind, "advisory": advisory_id,
                             "package": package["name"], "reason": decision["reason"],
                             "expires": decision["expires"]})
    return accepted, unexpected


def verify_no_direct_xml_use():
    """Reject new direct parser use in owned Rust."""
    forbidden = ("quick_xml", "zbus_xml", "zbus_lockstep")
    for directory in ["src", "engine", "extensions", "scripting-runtime/src", "pdf-runtime/src"]:
        for path in (ROOT / directory).rglob("*.rs"):
            if "target" in path.relative_to(ROOT).parts:
                continue
            if any(word in path.read_text() for word in forbidden):
                raise ValueError("Direct XML dependency use requires renewed reachability review")


def verify_audit_report(report, lockfile, package_count):
    database = report.get("database", {})
    if not database.get("advisory-count") or not database.get("last-commit"):
        raise ValueError("Missing advisory database/report")
    if report.get("lockfile", {}).get("dependency-count") != package_count:
        raise ValueError(f"Package count differs from the snapshot of {lockfile}")
    settings = report["settings"]
    if (settings["ignore"] or settings["target_arch"] or settings["target_os"]
            or settings["severity"] is not None
            or not {"unmaintained", "unsound", "notice"}.issubset(settings["informational_warnings"])):
        raise ValueError(f"Filtered advisory report for {lockfile}")
    return database["last-commit"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--audit-bin", default=shutil.which("cargo-audit"))
    args = parser.parse_args()
    audit_config = ROOT / ".cargo/audit.toml"
    if not audit_config.is_file() or audit_config.is_symlink():
        parser.error("The repository's .cargo/audit.toml is required")
    binary = args.audit_bin or ROOT / "target/audit-tools/bin/cargo-audit"
    if not Path(binary).is_file():
        parser.error("Install cargo-audit with cargo +1.96.0 install cargo-audit --version 0.22.2 --locked")
    version = subprocess.check_output([str(binary), "--version"], cwd=ROOT, text=True).strip()
    if version != AUDIT_VERSION:
        parser.error(f"Expected {AUDIT_VERSION}, found {version}")
    policy = json.loads((ROOT / "security/advisory-policy.json").read_text())
    verify_backport(policy)
    verify_xml_adapter(policy)
    verify_dbus_backport(policy)
    import check_eframe_vendor
    import check_pdf_vendor
    check_eframe_vendor.check()
    check_pdf_vendor.check()
    snapshots = {lockfile: (ROOT / lockfile).read_bytes() for lockfile in LOCKFILES}
    verify_no_direct_xml_use()
    today = date.today()
    result = {"schema": 1, "date": today.isoformat(), "scanner": version, "lockfiles": {}, "unexpected": []}
    database_commit = None
    args.output.parent.mkdir(parents=True, exist_ok=True)
    for lockfile, snapshot in snapshots.items():
        command = [str(binary), "audit", "--json", "--file", "-"]
        run = subprocess.run(command, cwd=ROOT, input=snapshot, capture_output=True)
        raw = args.output.parent / ("audit-" + lockfile.replace("/", "-") + ".json")
        raw.write_bytes(run.stdout)
        if run.returncode not in (0, 1):
            raise RuntimeError(f"Dependency scanner failed for {lockfile}: {run.stderr.decode(errors='replace')}")
        report = json.loads(run.stdout)
        packages = tomllib.loads(snapshot.decode("utf-8"))["package"]
        commit = verify_audit_report(report, lockfile, len(packages))
        if database_commit and commit != database_commit:
            raise ValueError("The advisory database changed during the audit")
        database_commit = commit
        accepted, unexpected = classify(report, lockfile, policy, today, packages)
        result["lockfiles"][lockfile] = {"sha256": hashlib.sha256(snapshot).hexdigest(),
            "raw_vulnerability_matches": report["vulnerabilities"]["count"],
            "recorded_decisions": accepted, "unexpected": unexpected,
            "database": report["database"]}
        result["unexpected"] += unexpected
        print(f"{lockfile}: {report['vulnerabilities']['count']} raw vulnerability matches, "
              f"{len(accepted)} recorded decisions, {len(unexpected)} unexpected findings")
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    return 1 if result["unexpected"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
