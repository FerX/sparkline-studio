#!/usr/bin/env python3
"""Archive a verified, ad-hoc-signed macOS development bundle."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import zipfile


ZIP_TIMESTAMP = (1980, 1, 1, 0, 0, 0)
ALLOWED_ATTRIBUTE = 'com.apple.provenance'
COPY_CHUNK_SIZE = 1024 * 1024


def bundle_entries(bundle):
    entries = {}
    for path in [bundle, *sorted(bundle.rglob('*'))]:
        name = path.relative_to(bundle.parent).as_posix()
        mode = path.lstat().st_mode
        if not (stat.S_ISREG(mode) or stat.S_ISDIR(mode)):
            raise ValueError(f'Unsupported bundle entry: {name}')
        if any(character in name for character in ':\\') or any(ord(character) < 32 for character in name):
            raise ValueError(f'Unsupported bundle path: {name!r}')
        if path.name.startswith('._') or path.name in {'.DS_Store', '__MACOSX'}:
            raise ValueError(f'Unexpected filesystem metadata file: {name}')
        if mode & (stat.S_ISUID | stat.S_ISGID | stat.S_ISVTX | stat.S_IWOTH):
            raise ValueError(f'Unsupported permissions on bundle entry: {name}')
        entries[name] = mode
    return entries


def verify_local_signature(bundle):
    subprocess.run(['/usr/bin/codesign', '--verify', '--deep', '--strict', str(bundle)], check=True)
    signature = subprocess.check_output(
        ['/usr/bin/codesign', '--display', '--verbose=4', str(bundle)],
        stderr=subprocess.STDOUT, text=True,
    )
    if not any(line.startswith('CodeDirectory ') and '(adhoc)' in line for line in signature.splitlines()):
        raise ValueError('Expected an ad-hoc-signed development bundle')


def verify_archive_attributes(bundle):
    # A ZIP for local builds omits filesystem provenance. Refuse other metadata.
    output = subprocess.check_output(['/usr/bin/xattr', '-r', '.'], cwd=bundle, text=True)
    for line in output.splitlines():
        if line.partition(': ')[2] != ALLOWED_ATTRIBUTE:
            raise ValueError(f'Unsupported extended attribute in bundle: {line!r}')


def zip_entry(archive, name, mode, source, size):
    info = zipfile.ZipInfo(name, ZIP_TIMESTAMP)
    info.create_system = 3  # Unix type and permission bits.
    info.external_attr = (mode << 16) | (0x10 if stat.S_ISDIR(mode) else 0)
    info.compress_type = zipfile.ZIP_DEFLATED
    info.file_size = size
    digest = hashlib.sha256()
    with archive.open(info, 'w') as destination:
        while block := source.read(COPY_CHUNK_SIZE):
            destination.write(block)
            digest.update(block)
    return digest.hexdigest()


def verify_archive(path, expected):
    with zipfile.ZipFile(path) as archive:
        if archive.namelist() != list(expected):
            raise ValueError('Archive entries differ from the expected inventory')
        for member in archive.infolist():
            mode, digest = expected[member.filename]
            if (member.create_system != 3 or member.external_attr >> 16 != mode
                    or member.date_time != ZIP_TIMESTAMP):
                raise ValueError(f'Archive metadata mismatch: {member.filename}')
            with archive.open(member) as source:
                if hashlib.file_digest(source, 'sha256').hexdigest() != digest:
                    raise ValueError(f'Archive payload digest mismatch: {member.filename}')


def write_archive(bundle, output):
    if bundle.is_symlink() or not bundle.is_dir() or bundle.suffix != '.app':
        raise ValueError('Expected a macOS .app directory')
    if output.suffix != '.zip' or output.resolve().is_relative_to(bundle.resolve()):
        raise ValueError('Choose a .zip output outside the application bundle')
    manifest_path = bundle.with_suffix('.app.payloads.json')
    manifest_mode = manifest_path.lstat().st_mode
    if not stat.S_ISREG(manifest_mode):
        raise ValueError('Expected a regular payload manifest next to the application')
    manifest_data = manifest_path.read_bytes()
    manifest = json.loads(manifest_data)
    digests = manifest.get('files') if isinstance(manifest, dict) else None
    entries = bundle_entries(bundle)
    prefix = bundle.name + '/'
    payload_paths = {name.removeprefix(prefix) for name, mode in entries.items() if stat.S_ISREG(mode)}
    if not isinstance(digests, dict) or manifest.get('schema') != 1 or set(digests) != payload_paths:
        raise ValueError('Payload manifest does not describe the application files')

    verify_local_signature(bundle)
    verify_archive_attributes(bundle)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.sparkline-archive-', dir=output.parent) as scratch:
        temporary_archive = Path(scratch) / 'archive.zip'
        expected = {}
        with zipfile.ZipFile(temporary_archive, 'x') as archive:
            for name, mode in entries.items():
                if stat.S_ISDIR(mode):
                    directory = name + '/'
                    expected[directory] = (mode, zip_entry(archive, directory, mode, io.BytesIO(), 0))
                    continue
                with (bundle.parent / name).open('rb') as source:
                    digest = zip_entry(archive, name, mode, source, os.fstat(source.fileno()).st_size)
                if digest != digests[name.removeprefix(prefix)]:
                    raise ValueError(f'Payload digest mismatch: {name}')
                expected[name] = (mode, digest)
            manifest_digest = hashlib.sha256(manifest_data).hexdigest()
            zip_entry(archive, manifest_path.name, manifest_mode, io.BytesIO(manifest_data), len(manifest_data))
            expected[manifest_path.name] = (manifest_mode, manifest_digest)
        verify_archive(temporary_archive, expected)
        temporary_archive.replace(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('bundle', type=Path, help='Local development .app with an adjacent payload manifest')
    parser.add_argument('--output', required=True, type=Path, help='Destination .zip')
    args = parser.parse_args()
    try:
        write_archive(args.bundle, args.output)
    except (OSError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        parser.exit(1, f'{error}\n')
    print(args.output)


if __name__ == '__main__':
    main()
