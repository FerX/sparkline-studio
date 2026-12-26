"""Check the published release in development, or the candidate before tagging."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
REPO = "https://github.com/FerX/sparkline-studio"
TAG = r"v[0-9]+\.[0-9]+\.[0-9]+"


def version(tag):
    return tuple(map(int, tag[1:].split(".")))


def published(root):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

    tags = git("tag", "--merged", "HEAD", "--list", "v*").splitlines()
    stable = [t for t in tags if re.fullmatch(TAG, t)]
    if not stable:
        raise ValueError("No stable tag available. Fetch the release history.")
    tag = max(stable, key=version)
    if "v" + tomllib.loads(git("show", tag + ":Cargo.toml"))["package"]["version"] != tag:
        raise ValueError("Stable tag does not match Cargo.toml")
    return tag, git("show", tag + ":BUILD_REVISION")


def check(root, stable, release_tag=None, site=None):
    def read(path):
        return (root / path).read_text(encoding="utf-8")

    errors = []
    current = "v" + tomllib.loads(read("Cargo.toml"))["package"]["version"]
    build = read("BUILD_REVISION").strip()
    if not re.fullmatch(TAG, current) or not re.fullmatch("[1-9][0-9]*", build):
        raise ValueError("Invalid candidate version or build")
    if json.loads(read("assets/update-trust.json"))["channel"] != "stable":
        errors.append("Expected stable update channel")
    tag, revision = stable
    if not re.fullmatch("[1-9][0-9]*", revision):
        raise ValueError("Invalid published revision")
    if (current, build) != stable and (version(current) <= version(tag) or int(build) <= int(revision)):
        errors.append("Version and build must both advance beyond the published release")
    if release_tag is not None:
        if release_tag != current:
            errors.append("Release tag differs from Cargo.toml")
        tag, revision = current, build
    if site is not None:
        source = (site / "release.py").read_text(encoding="utf-8")
        if ((site / "APP_REVISION").read_text().strip() != revision
                or re.findall(r'^TAG = "([^"]+)"$', source, re.M) != [tag]):
            errors.append("Site version differs from the target release")
    for suffix in ("", ".it"):
        filename = f"README{suffix}.md"
        doc = read(filename)
        if re.findall(r"\*\*(v[\d.]+) · Build (\d+)\*\*", doc) != [(tag, revision)]:
            errors.append(f"{filename}: expected {tag} build {revision}")
        for path in ["releases/tag", "tree"]:
            if re.findall(re.escape(f"{REPO}/{path}/") + r"([^)]+)\)", doc) != [tag]:
                errors.append(f"{filename}: expected {path}/{tag}")
        packaging = read("packaging/" + filename)
        if (re.search(r"^# .*\d+\.\d+\.\d+|arm64-\d+", packaging, re.M)
                or 'REVISION=$(cat BUILD_REVISION)' not in packaging
                or any("arm64-${REVISION}" + end not in packaging for end in (".dmg", "-Portable.zip"))):
            errors.append(f"packaging/{filename}: expected BUILD_REVISION examples")
        security = read(f"SECURITY{suffix}.md")
        if ("beta" in security.lower() or "Microsoft Store" not in security
                or ("stabile" if suffix else "stable") not in security):
            errors.append(f"SECURITY{suffix}.md: check stable and Store update channels")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-tag", help="Require candidate documentation before release")
    parser.add_argument("--site", type=Path, help="Also compare the website at publication time")
    args = parser.parse_args()
    try:
        stable = published(ROOT)
        errors = check(ROOT, stable, args.release_tag, args.site)
    except (OSError, KeyError, ValueError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))
    print(json.dumps({"published": stable, "errors": errors}))
    return bool(errors)


if __name__ == "__main__":
    raise SystemExit(main())
