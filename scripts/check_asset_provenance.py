"""Verify bundled asset bytes and attribution from a source directory."""
import argparse
import hashlib
import json
from pathlib import Path
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
COLLECTIONS = (
    ("assets/fonts/text", "provenance.json", "files", ("LICENSE.txt", "COPYRIGHT.txt")),
    ("assets/fonts/ui", "provenance.json", "files", ("OFL.txt", "COPYRIGHT.txt")),
    ("assets/icons/freecad", "PROVENANCE.json", "files", ("LICENSE-LGPL-2.1.txt", "NOTICE.txt")),
    ("src/text/fonts", "manifest.json", "fonts", ("OFL.txt", "NOTICE.txt")),
)
FONT_READMES = ("assets/fonts/text/README.md", "assets/fonts/ui/README.md")
PROJECT_ICONS = ("assets/icons", "PROVENANCE.json", "files", ("README.md",))
SYMBOL_FILES = ("collections.json", "README.md", "provenance.json")
ASSET_MANIFESTS = tuple(f"{folder}/{name}" for folder, name, _, _ in
                        (*COLLECTIONS, PROJECT_ICONS)) + ("assets/symbols/provenance.json",)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def required_notices(*, include_symbols=True):
    files = [f"{directory}/{name}" for directory, manifest, _, notices in (*COLLECTIONS, PROJECT_ICONS)
             for name in (manifest, *notices)]
    if include_symbols:
        files.extend("assets/symbols/" + name for name in SYMBOL_FILES)
    return files


def collection_file(directory, name):
    if not name or name in (".", "..") or any(character in name for character in "/\\:"):
        raise ValueError(f"Unsafe asset path: {name}")
    path = directory / name
    if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
        raise ValueError(f"Missing or unsafe asset evidence: {path}")
    return path


def check_collection(directory, manifest, field, notices, *, separate_collections=(), separate_readme=False):
    if directory.resolve() != directory:
        raise ValueError(f"Unsafe asset collection: {directory}")
    provenance = json.loads(collection_file(directory, manifest).read_bytes())
    entries = provenance[field]
    if isinstance(entries, list):
        pinned = {item["file"]: item for item in entries}
        if len(pinned) != len(entries):
            raise ValueError(f"Duplicate asset evidence in {manifest}")
    else:
        pinned = dict(entries)
    extra_notices = provenance.get("notices", {})
    if pinned.keys() & extra_notices.keys():
        raise ValueError(f"Duplicate asset evidence in {manifest}")
    pinned.update(extra_notices)
    required = set(notices)
    if not required.issubset(pinned):
        raise ValueError(f"Attribution absent from asset evidence: {directory}")

    for name, record in pinned.items():
        path = collection_file(directory, name)
        if sha256(path) != record["sha256"] or (
            "bytes" in record and path.stat().st_size != record["bytes"]
        ):
            raise ValueError(f"Changed asset evidence: {path}")

    actual = set()
    for path in directory.rglob("*"):
        if path.is_symlink():
            raise ValueError(f"Unsafe asset path: {path}")
        relative = path.relative_to(directory)
        in_separate_collection = len(relative.parts) > 1 and relative.parts[0] in separate_collections
        if path.is_file() and not in_separate_collection:
            actual.add(relative.as_posix())
    actual.difference_update({manifest, ".DS_Store"})
    if separate_readme and "README.md" not in pinned:
        actual.discard("README.md")
    if not pinned.keys() - required or actual != set(pinned):
        raise ValueError(f"Asset inventory differs from {manifest}: {directory}")
    return len(pinned)


def check_symbols(directory):
    count = check_collection(directory, "provenance.json", "files", ("README.md",))
    proof = json.loads((directory / "provenance.json").read_bytes())
    if set(proof["files"]) != set(SYMBOL_FILES) - {"provenance.json"}:
        raise ValueError("Unexpected symbol catalog inventory")
    catalog = json.loads((directory / "collections.json").read_bytes())
    if (proof.get("repository") != "https://github.com/iconify/icon-sets"
            or proof.get("revision") != catalog["revision"]
            or proof.get("metadata_sha256") != catalog["metadata_sha256"]):
        raise ValueError("Symbol catalog and upstream provenance differ")
    return count


def manifest_hashes(root):
    registry = collection_file(root / "assets", "notice-provenance.json")
    expected = json.loads(registry.read_bytes()).get("asset_manifests", {})
    if not isinstance(expected, dict) or set(expected) != set(ASSET_MANIFESTS):
        raise ValueError("Incomplete or unexpected asset manifest inventory")
    for name in ASSET_MANIFESTS:
        path = root / name
        if path.resolve() != path or not path.is_file() or sha256(path) != expected[name]:
            raise ValueError(f"Missing or changed asset manifest: {name}")
    return expected


def font_details(data):
    svg = ET.fromstring(data)
    metadata = " ".join(svg.findtext("{*}metadata", "").split())
    font = svg.find("{*}defs/{*}font")
    if not metadata or font is None or font.find("{*}font-face") is None:
        raise ValueError("Missing SVG font attribution or metrics")
    default = font.get("horiz-adv-x")
    glyphs = [(g.get("unicode"), float(g.get("horiz-adv-x", default)))
              for g in font.findall("{*}glyph")]
    return metadata, (font.find("{*}font-face").get("units-per-em"), glyphs)


def check_ems(directory, originals):
    """Compare editable derivatives to the pinned inputs without fetching or rebuilding."""
    manifest = json.loads((directory / "manifest.json").read_bytes())

    def original(name, record):
        data = collection_file(originals, name).read_bytes()
        if hashlib.sha256(data).hexdigest() != record["source_sha256"]:
            raise ValueError(f"Changed EMS original: {name}")
        return data

    license_text = original("OFL.txt", manifest["notices"]["OFL.txt"])
    normalized = license_text.replace(b" \r\n", b"\n").replace(b"\r\n", b"\n")
    if normalized != (directory / "OFL.txt").read_bytes():
        raise ValueError("EMS license differs from the original text")
    count = 0
    for entry in manifest["fonts"]:
        if "source_sha256" not in entry:
            continue
        source, metrics = font_details(original(entry["source"], entry))
        derivative, actual = font_details(collection_file(directory, entry["file"]).read_bytes())
        if not derivative.startswith(source + " ") or actual != metrics or not metrics[1]:
            raise ValueError(f"Changed EMS attribution or metrics: {entry['file']}")
        count += 1
    if count != 5:
        raise ValueError("Incomplete EMS collection")
    return count


def check(root=ROOT):
    manifest_hashes(root)
    verified = sum(check_collection(root / directory, manifest, field, notices,
                                    separate_readme=f"{directory}/README.md" in FONT_READMES)
                   for directory, manifest, field, notices in COLLECTIONS)
    directory, manifest, field, notices = PROJECT_ICONS
    verified += check_collection(root / directory, manifest, field, notices,
                                 separate_collections=("freecad",))
    return verified + check_symbols(root / "assets/symbols")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ems-directory", type=Path, help="Compare against the original fonts/EMS directory")
    args = parser.parse_args()
    count = check()
    print(f"Verified {count} bundled assets and attribution files")
    if args.ems_directory:
        fonts = check_ems(ROOT / "src/text/fonts", args.ems_directory)
        print(f"Verified {fonts} EMS derivatives and the original license")
