"""Validate unpacked Cargo sources against the archives pinned by Cargo.lock."""
import hashlib
import os
from pathlib import Path
import re
import tarfile
import tomllib

from check_asset_provenance import sha256

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


def checksums(lockfile):
    return locked_checksums(lockfile.read_bytes(), lockfile)


def locked_checksums(data, lockfile):
    entries = tomllib.loads(data.decode("utf-8"))["package"]
    result = {}
    for entry in entries:
        if entry.get("source") != CRATES_IO:
            continue
        key = (entry["name"], entry["version"])
        checksum = entry.get("checksum", "")
        if key in result or not re.fullmatch("[a-f0-9]{64}", checksum):
            raise ValueError(f"Invalid or duplicate checksum for {key} in {lockfile}")
        result[key] = checksum
    return result


def regular_files(base):
    """Enumerate all regular files, failing on inaccessible paths and links."""
    def fail(error):
        raise error

    if base.is_symlink() or not base.is_dir():
        raise ValueError(f"Invalid source directory: {base}")
    for directory, folders, files in os.walk(base, onerror=fail):
        root = Path(directory)
        for folder in folders:
            if (root / folder).is_symlink():
                raise ValueError(f"Unexpected directory link: {root / folder}")
        for name in files:
            path = root / name
            if path.is_symlink() or not path.is_file():
                raise ValueError(f"Expected regular file: {path}")
            yield path


def archive_hashes(path, base, expected):
    hashes = {}
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Missing or unsafe Cargo archive: {path}")
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != expected:
            raise ValueError(f"Cargo archive checksum mismatch: {path.name}")
        stream.seek(0)
        with tarfile.open(fileobj=stream, mode="r:gz") as archive:
            for member in archive:
                parts = member.name.split("/")
                if (len(parts) < 2 or parts[0] != base.name or "\\" in member.name
                        or any(part in {"", ".", ".."} or ":" in part for part in parts)
                        or not member.isfile()):
                    raise ValueError(f"Unexpected Cargo archive entry: {member.name}")
                target = base.joinpath(*parts[1:])
                if target in hashes:
                    raise ValueError(f"Duplicate Cargo archive file: {member.name}")
                with archive.extractfile(member) as content:
                    hashes[target] = hashlib.file_digest(content, "sha256").hexdigest()
    return hashes


def verify(package):
    manifest = Path(package["manifest_path"])
    base = manifest.parent
    registry = base.parent.parent.parent
    if (package["source"] != CRATES_IO or manifest.name != "Cargo.toml"
            or base.name != f"{package['name']}-{package['version']}"
            or base.parent.parent.name != "src" or registry.name != "registry"):
        raise ValueError(f"Unexpected Cargo registry layout or source: {manifest}")
    cache = registry / "cache" / base.parent.name
    if any(p.is_symlink() for p in (registry, base.parent.parent, base.parent, cache.parent, cache)):
        raise ValueError(f"Unexpected Cargo registry link: {manifest}")
    expected = archive_hashes(cache / (base.name + ".crate"), base, package["registry_checksum"])
    actual = set(regular_files(base))
    if manifest not in expected or actual - {base / ".cargo-ok"} != set(expected):
        raise ValueError(f"Missing or unexpected Cargo source files: {base.name}")
    for path, digest in expected.items():
        if sha256(path) != digest:
            raise ValueError(f"Changed Cargo source file: {path}")
    return expected
