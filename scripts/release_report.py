"""Generate a public summary from local verification results without copying raw logs."""
import argparse
import json
from pathlib import Path
import re

from prepare_update import release_tag


def rust_results(path):
    text = path.read_text()
    rows = re.findall(r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored;", text, re.M)
    starts = re.findall(r"^running (\d+) tests?$", text, re.M)
    if (not rows or len(rows) != len(starts) or "FAILED" in text
            or any(int(total) != int(passed) + int(ignored)
                   for total, (passed, ignored) in zip(starts, rows))):
        raise ValueError(f"Incomplete or failed tests in {path.name}")
    return {"passed": sum(int(r[0]) for r in rows), "ignored": sum(int(r[1]) for r in rows)}


def summarize(directory):
    def read(name):
        return json.loads((directory / name).read_bytes())

    evidence = read("verified.json")
    packages = evidence["packages"]
    commits = {p["source_commit"] for p in packages}
    if len(commits) != 1 or len({p["target"] for p in packages}) != 5 or len(packages) != 5:
        raise ValueError("Expected five builds from one source revision")
    commit = commits.pop()
    if not re.fullmatch("[0-9a-f]{40}", commit):
        raise ValueError("Invalid source revision")
    live = read("live.json")
    assets = {a["name"]: a["digest"] for a in live["assets"]}
    tag = live["tagName"]
    revision = int(evidence["revision"])
    if "channel" in evidence or "version" in evidence:
        channel = evidence.get("channel")
        version = evidence.get("version", "")
        valid_tag = (channel in ("beta", "stable")
                     and re.fullmatch(r"\d+\.\d+\.\d+", version)
                     and tag == release_tag(version, revision, channel))
    else:
        # Archived reports predate channel metadata and were beta-only.
        channel = "beta"
        valid_tag = re.fullmatch(r"v\d+\.\d+\.\d+-beta\." + str(revision), tag)
    if (live["isDraft"] or live["isPrerelease"] is not (channel == "beta") or not valid_tag
            or len(assets) != len(live["assets"]) or assets != read("upload.json")
            or any(assets.get(p["name"]) != "sha256:" + p["sha256"] for p in packages)):
        raise ValueError("Published assets differ from verified builds")
    tests = {key: rust_results(directory / (name + ".log")) for key, name in
             [("workspace", "test"), ("box-design", "box-design"), ("nesting", "nesting")]}
    scripts = (directory / "tests.log").read_text()
    result = re.search(r"^Ran (\d+) tests in [^\n]+\n\nOK$", scripts, re.M)
    if not result or "FAILED (" in scripts:
        raise ValueError("Missing successful Python test run")
    tests["python"] = {"passed": int(result[1])}
    audit = read("audit/report.json")
    locks = list(audit["lockfiles"].values())
    if len(locks) != 6 or any(x["unexpected"] for x in locks):
        raise ValueError("Review dependency audit")
    return {"tag": tag, "source_commit": commit, "build_inputs": evidence["input_count"],
            "tests": tests, "audit": {"date": audit["date"], "scanner": audit["scanner"],
            "lockfiles": len(locks), "matches": sum(x["raw_vulnerability_matches"] for x in locks),
            "recorded_decisions": sum(len(x["recorded_decisions"]) for x in locks)},
            "targets": sorted(p["target"] for p in packages), "asset_digests_checked": len(assets)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(summarize(parser.parse_args().directory), indent=2))
