#!/usr/bin/env python3
"""Create and verify a local Git bundle of one committed SparkLine source tree."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile


def require(condition, message):
    if not condition:
        raise ValueError(message)


def git_environment():
    environment = {key: value for key, value in os.environ.items() if not key.startswith('GIT_')}
    return environment | {
        'GIT_ATTR_NOSYSTEM': '1',
        'GIT_CONFIG_NOSYSTEM': '1',
        'GIT_CONFIG_GLOBAL': os.devnull,
        'GIT_NO_REPLACE_OBJECTS': '1',
        'GIT_NO_LAZY_FETCH': '1',
        'GIT_ALLOW_PROTOCOL': 'file',
        'GIT_TERMINAL_PROMPT': '0',
    }


def git(directory, environment, *arguments, **io):
    return subprocess.run(
        ['git', '-c', 'core.autocrlf=false', '-c', f'core.attributesFile={os.devnull}', *arguments],
        cwd=directory, env=environment, check=True, **io,
    )


def read_git(directory, environment, *arguments):
    return git(directory, environment, *arguments, stdout=subprocess.PIPE).stdout


def object_ids(directory, environment):
    return set(read_git(directory, environment, 'cat-file', '--batch-all-objects',
                        '--batch-check=%(objectname)').decode().splitlines())


def verify_checkout(checkout, environment, tree, commit, objects, object_format):
    def read(*arguments):
        return read_git(checkout, environment, *arguments)

    require(read('rev-parse', 'HEAD^{tree}').decode().strip() == tree, 'Clone tree mismatch')
    require(read('rev-list', '--all').decode().splitlines() == [commit], 'Clone contains unexpected commits')
    require(object_ids(checkout, environment) == objects | {commit}, 'Clone object inventory mismatch')
    require(not (checkout / '.git/objects/info/alternates').exists(), 'Clone uses an external object database')
    git(checkout, environment, 'fsck', '--full', '--strict', stdout=subprocess.PIPE)
    records = read('ls-tree', '-r', '-z', 'HEAD').split(b'\0')[:-1]
    expected_names = set()
    engine_files = {}
    for record in records:
        fields, raw_name = record.split(b'\t', 1)
        mode, kind, oid = fields.decode().split()
        name = os.fsdecode(raw_name)
        expected_names.add(name)
        require(kind == 'blob' and mode in {'100644', '100755'}, f'Unsupported Git tree entry: {name}')
        file = checkout / name
        actual_mode = file.lstat().st_mode
        require(stat.S_ISREG(actual_mode), f'Checkout entry is not a regular file: {name}')
        require(bool(actual_mode & stat.S_IXUSR) == (mode == '100755'), f'Checkout mode mismatch: {name}')
        data = file.read_bytes()
        if name.startswith('engine/'):
            engine_files['core/' + name] = hashlib.sha256(data).hexdigest()
        digest = hashlib.new(object_format, usedforsecurity=False)
        digest.update(f'blob {len(data)}\0'.encode())
        digest.update(data)
        require(digest.hexdigest() == oid, f'Checkout byte mismatch: {name}')
    names = set()
    for directory, subdirectories, files in os.walk(checkout):
        if Path(directory) == checkout:
            subdirectories.remove('.git')
        names.update((Path(directory) / name).relative_to(checkout).as_posix() for name in files)
    require(names == expected_names, 'Checkout path inventory mismatch')
    require(not read('status', '--porcelain', '--untracked-files=all', '--ignored'),
            'Verification clone is dirty')
    # Compare only names from this verified tree. Never open a path supplied by the manifest.
    manifest = 'evidence/core-origin.json'
    require(manifest in names, 'Engine snapshot manifest is missing')
    origin = json.loads((checkout / manifest).read_bytes())
    require(engine_files and isinstance(origin, dict) and origin.get('source_files') == engine_files,
            'Engine snapshot differs from its origin manifest')
    return len(records), len(engine_files)


def build_bundle(source, revision, output):
    require(os.name == 'posix', 'Source checkout mode verification requires a POSIX system')
    environment = git_environment()

    def read(*arguments):
        return read_git(source, environment, *arguments).decode().strip()

    require(source.resolve() == Path(read('rev-parse', '--show-toplevel')).resolve(),
            'Run from the source checkout root')
    require(output.suffix == '.bundle', 'Choose a .bundle output path')
    commit = read('rev-parse', '--verify', '--end-of-options', f'{revision}^{{commit}}')
    tree = read('rev-parse', f'{commit}^{{tree}}')
    object_format = read('rev-parse', '--show-object-format')
    objects = set(read('rev-list', '--objects', '--no-object-names', tree).splitlines())
    date = read('show', '-s', '--format=%ct', commit) + ' +0000'
    output.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix='.sparkline-source-', dir=output.parent) as temporary:
        scratch = Path(temporary)
        store = scratch / 'store.git'
        checkout = scratch / 'verify'
        candidate = scratch / 'source.bundle'
        git(scratch, environment, 'init', '--quiet', '--bare', '--template=', '--initial-branch=main',
            f'--object-format={object_format}', str(store))
        with tempfile.TemporaryFile(dir=scratch) as pack:
            git(source, environment, 'pack-objects', '--stdout', '--revs', '--no-reuse-delta',
                input=(tree + '\n').encode(), stdout=pack)
            pack.seek(0)
            git(store, environment, 'index-pack', '--stdin', '--strict', stdin=pack, stdout=subprocess.PIPE)
        require(object_ids(store, environment) == objects, 'Transferred tree object inventory mismatch')

        identity = {'NAME': 'SparkLine Local Source Review', 'EMAIL': 'snapshot@example.invalid', 'DATE': date}
        authorship = environment | {
            f'GIT_{role}_{field}': value
            for role in ('AUTHOR', 'COMMITTER') for field, value in identity.items()
        }
        root = read_git(
            store, authorship, 'commit-tree', tree, '--no-gpg-sign', '-m', 'Local source review',
        ).decode().strip()
        git(store, environment, 'update-ref', 'refs/heads/main', root)
        git(store, environment, 'bundle', 'create', str(candidate), 'refs/heads/main')
        heads = read_git(store, environment, 'bundle', 'list-heads', str(candidate)).decode().strip()
        require(heads == f'{root} refs/heads/main', 'Bundle exposes unexpected references')
        git(scratch, environment, 'clone', '--quiet', '--single-branch', '--branch', 'main',
            '--no-tags', '--template=', str(candidate), str(checkout))
        file_count, engine_count = verify_checkout(checkout, environment, tree, root, objects, object_format)
        with candidate.open('rb') as archive:
            digest = hashlib.file_digest(archive, 'sha256').hexdigest()
        size = candidate.stat().st_size
        # Both paths are on the destination filesystem. Never overwrite a prior candidate.
        os.link(candidate, output)

    return {
        'source_commit': commit, 'source_tree': tree, 'local_root_commit': root,
        'files_verified': file_count, 'engine_files_verified': engine_count, 'objects': len(objects) + 1,
        'archive_bytes': size, 'archive_sha256': digest,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--commit', default='HEAD', help='Committed source revision (default: HEAD)')
    parser.add_argument('--output', required=True, type=Path, help='Destination .bundle')
    options = parser.parse_args()
    try:
        result = build_bundle(Path.cwd(), options.commit, options.output.absolute())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{error}\n')
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
