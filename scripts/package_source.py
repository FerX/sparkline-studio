"""Local source and compilation receipts shared by the product packagers."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess


# Cargo and rustup can read these root files even when Git excludes them.
LOCAL_CARGO_INPUTS = {
    '.cargo/config', '.cargo/config.toml', 'build.rs', 'Cargo.toml', 'Cargo.lock',
    'rust-toolchain', 'rust-toolchain.toml',
}


def digest(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def stage_verified_binary(source, destination, expected_sha256):
    shutil.copy2(source, destination)
    if digest(destination) != expected_sha256:
        raise ValueError(f'Staged binary checksum mismatch: {destination.name}')
    return destination


def _checkout_environment(root):
    local_variables = subprocess.check_output(
        ['git', 'rev-parse', '--local-env-vars'], cwd=root, text=True
    ).splitlines()
    environment = {name: value for name, value in os.environ.items() if name not in local_variables}
    checkout = subprocess.run(
        ['git', 'rev-parse', '--show-toplevel'], cwd=root, env=environment,
        capture_output=True, text=True
    )
    if checkout.returncode or Path(checkout.stdout.rstrip('\n')).resolve() != root.resolve():
        raise ValueError('Binary packaging requires the project root of its own Git checkout')
    return environment


def _inputs(root, environment):
    prefixes = ('src/', 'assets/', 'engine/', 'extensions/',
                'scripting-runtime/', 'pdf-runtime/', 'native/', 'scripts/', 'security/', 'vendor/')
    exact = LOCAL_CARGO_INPUTS | {'BUILD_REVISION', 'LICENSE'}

    def files(*options):
        return subprocess.check_output(
            ['git', 'ls-files', '-z', '--exclude-standard', *options], cwd=root, env=environment
        ).decode().split('\0')

    names = set(files('--cached', '--others')) | LOCAL_CARGO_INPUTS
    # Cargo discovers build.rs in local dependencies independently of Git.
    ignored = files('--others', '--ignored', '--', *prefixes,
                    ':(exclude,glob)**/target/**', ':(exclude)scripts/docs-check/node_modules/')
    names.update(name for name in ignored
                 if name.endswith('.rs') or name.rpartition('/')[2] in ('Cargo.toml', 'Cargo.lock'))
    result = {}
    checked = set()
    for name in sorted(names):
        if not (name.startswith(prefixes) or name in exact):
            continue
        path = root
        for component in Path(name).parts:
            path /= component
            if path not in checked:
                if path.is_symlink():
                    raise ValueError(f'Source symlink is not supported: {name}')
                checked.add(path)
        if path.is_file():
            result[name] = digest(path)
    if not result:
        raise ValueError('Empty build input inventory')
    return result


def inputs(root):
    return _inputs(root, _checkout_environment(root))


def snapshot(root):
    environment = _checkout_environment(root)
    commit = subprocess.check_output(
        ['git', 'rev-parse', 'HEAD'], cwd=root, env=environment, text=True
    ).strip()
    status = subprocess.check_output(
        ['git', 'status', '--porcelain'], cwd=root, env=environment, text=True
    )
    return {'commit': commit, 'dirty': bool(status.strip()), 'inputs': _inputs(root, environment)}


def record(root, path, before, artifacts, target, profile):
    if snapshot(root) != before:
        raise ValueError('Source changed during compilation; rebuild this source')
    receipt = {'schema': 1, 'source': before, 'target': target, 'profile': profile,
               'artifacts': {name: digest(binary) for name, binary in artifacts.items()},
               'toolchains': {tool: subprocess.check_output(command, cwd=root, text=True).strip()
                   for tool, command in {'gui': ['rustc', '--version'],
                                         'worker': ['rustc', '+1.96.0', '--version']}.items()}}
    path.write_text(json.dumps(receipt, indent=2) + '\n')
    return receipt


def verify(root, path, artifacts, target, profile):
    if not path.is_file():
        raise ValueError('Compilation receipt missing; run a real build before --skip-build')
    receipt = json.loads(path.read_text())
    if receipt.get('schema') != 1 or receipt.get('target') != target or receipt.get('profile') != profile:
        raise ValueError('Compilation receipt target/profile mismatch')
    if receipt.get('source') != snapshot(root):
        raise ValueError('Compilation source changed; rebuild before packaging')
    if receipt.get('artifacts') != {name: digest(binary) for name, binary in artifacts.items()}:
        raise ValueError('Compiled binary changed; rebuild before packaging')
    return receipt


def write_payload_manifest(bundle):
    # Keep final signed hashes outside the sealed bundle to avoid a self-reference.
    files = {}
    for path in sorted(bundle.rglob('*')):
        if path.is_symlink():
            raise ValueError('Package symlinks are not supported')
        if path.is_file():
            files[path.relative_to(bundle).as_posix()] = digest(path)
    destination = bundle.with_suffix(bundle.suffix + '.payloads.json')
    destination.write_text(json.dumps({'schema': 1, 'files': files}, indent=2) + '\n')
    return destination
