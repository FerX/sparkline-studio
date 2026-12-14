#!/usr/bin/env python3
"""Wrap a verified macOS application bundle in a drag-to-install disk image."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import stat
import subprocess
import tempfile


ARCHIVE = runpy.run_path(str(Path(__file__).with_name('archive-macos-app.py')))
VOLUME_NAME = 'SparkLine Studio'
APPLICATIONS_LINK = 'Applications'
COPY_CHUNK_SIZE = 1024 * 1024


def file_digest(path):
    digest = hashlib.sha256()
    with path.open('rb') as source:
        while block := source.read(COPY_CHUNK_SIZE):
            digest.update(block)
    return digest.hexdigest()


def read_manifest(bundle):
    """Return the payload digests after checking they describe the bundle."""
    if bundle.is_symlink() or not bundle.is_dir() or bundle.suffix != '.app':
        raise ValueError('Expected a macOS .app directory')
    manifest_path = bundle.with_suffix('.app.payloads.json')
    if not stat.S_ISREG(manifest_path.lstat().st_mode):
        raise ValueError('Expected a regular payload manifest next to the application')
    manifest = json.loads(manifest_path.read_bytes())
    digests = manifest.get('files') if isinstance(manifest, dict) else None
    entries = ARCHIVE['bundle_entries'](bundle)
    prefix = bundle.name + '/'
    payloads = {name.removeprefix(prefix) for name, mode in entries.items() if stat.S_ISREG(mode)}
    if not isinstance(digests, dict) or manifest.get('schema') != 1 or set(digests) != payloads:
        raise ValueError('Payload manifest does not describe the application files')
    return manifest_path, digests


def verify_tree(bundle, digests):
    """Every regular file under the bundle matches the manifest, and nothing else is there."""
    found = set()
    for path in sorted(bundle.rglob('*')):
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            continue
        name = path.relative_to(bundle).as_posix()
        if not stat.S_ISREG(mode) or name not in digests:
            raise ValueError(f'Unexpected entry in the application: {name}')
        if file_digest(path) != digests[name]:
            raise ValueError(f'Payload digest mismatch: {name}')
        found.add(name)
    if found != set(digests):
        raise ValueError('Application files are missing from the disk image')


def create_image(stage, image):
    subprocess.run([
        '/usr/bin/hdiutil', 'create', '-quiet', '-volname', VOLUME_NAME, '-srcfolder', str(stage),
        '-fs', 'HFS+', '-format', 'UDZO', '-imagekey', 'zlib-level=9', str(image),
    ], check=True)


def verify_image(image, bundle_name, manifest_name, digests, verify_signature):
    """Check the image checksum, then read it back mounted read-only."""
    subprocess.run(['/usr/bin/hdiutil', 'verify', '-quiet', str(image)], check=True)
    with tempfile.TemporaryDirectory(prefix='sparkline-dmg-mount-') as mount:
        subprocess.run([
            '/usr/bin/hdiutil', 'attach', '-quiet', '-nobrowse', '-readonly', '-noautoopen',
            '-mountpoint', mount, str(image),
        ], check=True)
        try:
            root = Path(mount)
            names = {path.name for path in root.iterdir() if not path.name.startswith('.')}
            if names != {bundle_name, manifest_name, APPLICATIONS_LINK}:
                raise ValueError(f'Unexpected disk image contents: {sorted(names)}')
            link = root / APPLICATIONS_LINK
            if not link.is_symlink() or os.readlink(link) != '/Applications':
                raise ValueError('The Applications shortcut does not point to /Applications')
            verify_tree(root / bundle_name, digests)
            verify_signature(root / bundle_name)
        finally:
            subprocess.run(['/usr/bin/hdiutil', 'detach', '-quiet', mount], check=True)


def write_image(bundle, output):
    if output.suffix != '.dmg' or output.resolve().is_relative_to(bundle.resolve()):
        raise ValueError('Choose a .dmg output outside the application bundle')
    manifest_path, digests = read_manifest(bundle)
    verify_tree(bundle, digests)
    ARCHIVE['verify_local_signature'](bundle)
    ARCHIVE['verify_archive_attributes'](bundle)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.sparkline-dmg-', dir=output.parent) as scratch:
        stage = Path(scratch) / 'stage'
        stage.mkdir()
        # ditto keeps the code signature and the permission bits intact.
        subprocess.run(['/usr/bin/ditto', str(bundle), str(stage / bundle.name)], check=True)
        subprocess.run(['/usr/bin/ditto', str(manifest_path), str(stage / manifest_path.name)], check=True)
        os.symlink('/Applications', stage / APPLICATIONS_LINK)
        image = Path(scratch) / 'image.dmg'
        create_image(stage, image)
        verify_image(image, bundle.name, manifest_path.name, digests, ARCHIVE['verify_local_signature'])
        digest = file_digest(image)
        checksum = Path(scratch) / 'image.sha256'
        checksum.write_text(f'{digest}  {output.name}\n')
        image.replace(output)
        checksum.replace(output.with_name(output.name + '.sha256'))
    return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('bundle', type=Path, help='Local .app with an adjacent payload manifest')
    parser.add_argument('--output', required=True, type=Path, help='Destination .dmg')
    args = parser.parse_args()
    try:
        digest = write_image(args.bundle, args.output)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f'{error}\n')
    print(f'{digest}  {args.output}')


if __name__ == '__main__':
    main()
