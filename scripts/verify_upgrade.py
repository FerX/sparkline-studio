"""Exercise two trusted local revisions with synthetic files and no hardware or GUI."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tempfile

if __package__:
    from . import verify_workers
    from .package_payload import verify_cpu
else:
    import verify_workers
    from package_payload import verify_cpu


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def binary_target(path, gui):
    """Read the actual executable format, independent of Python's reported CPU."""
    if not path.is_file() or path.is_symlink():
        raise ValueError(f'Expected a regular executable: {path.name}')
    system = platform.system()
    if system == 'Darwin':
        arch = subprocess.check_output(['lipo', '-archs', str(path)], text=True, timeout=15).strip()
        if arch not in ('arm64', 'x86_64'):
            raise ValueError(f'Expected a single supported Mac architecture: {path.name}')
        cpu = 'aarch64' if arch == 'arm64' else arch
        return cpu + '-apple-darwin'
    with path.open('rb') as stream:
        header = stream.read(4096)
    if system == 'Windows' and path.suffix.lower() == '.exe':
        target = 'x86_64-pc-windows-gnu'
    elif system == 'Linux':
        cpu = 'aarch64' if int.from_bytes(header[18:20], 'little') == 183 else 'x86_64'
        target = cpu + '-unknown-linux-gnu'
    else:
        raise ValueError(f'Unsupported platform or executable: {system}, {path.name}')
    verify_cpu(header, target, gui)
    return target


def check_targets(binaries, target):
    for binary in binaries:
        actual = binary_target(binary, True)
        if target is None:
            target = actual
        if actual != target:
            raise ValueError(f'Different application target: expected {target}, got {actual}')
        for path, _ in verify_workers.workers(binary).values():
            if binary_target(path, False) != target:
                raise ValueError(f'Different worker target: {path.name}')
    return target


def check_input(path, reference):
    if (path.is_symlink() or not path.is_file() or path.name not in reference
            or digest(path) != reference[path.name]['sha256']):
        raise ValueError(f'Unexpected upgrade fixture: {path.name}')


def check_observations(project, before, observations, reference):
    if len(observations) != 3 or not observations[0] == observations[1] == observations[2]:
        raise ValueError(f'Different preview after upgrade or rollback: {project.name}')
    if dict(sha256=before, **observations[0]) != reference[project.name]:
        raise ValueError(f'Preview differs from the reviewed beta: {project.name}')


def execute(binary, cwd, *args):
    return subprocess.run([binary, *args], cwd=cwd, timeout=180, capture_output=True,
                          text=True, encoding='utf-8')


def identity(binary, revision, cwd):
    files = {'studio': (binary, f'SPARKLINE_BUILD_REVISION={revision}')}
    files.update(verify_workers.workers(binary))
    result = {}
    for kind, (path, expected_version) in files.items():
        run = execute(path, cwd, '--version')
        run.check_returncode()
        version = run.stdout.strip()
        markers = version.splitlines()
        if kind == 'studio':
            if not markers or not re.fullmatch(rf'SparkLine Studio [0-9]+\.[0-9]+\.[0-9]+ \(build {revision}\)', markers[0]):
                raise ValueError('Unexpected process identity: studio')
            markers = markers[1:]
        if markers != [expected_version]:
            raise ValueError(f'Unexpected process identity: {kind}')
        result[kind] = dict(version=version, sha256=digest(path))
    return result


VIEWS = ('whole_page', 'zoom_2x')


def check_renderings(runs):
    if not isinstance(runs, list) or len(runs) != 3 * len(VIEWS):
        raise ValueError('Expected three renderings per view')
    for index, run in enumerate(runs):
        if not isinstance(run, dict):
            raise ValueError('Invalid rendering record')
        duration = run.get('render_ms')
        if (run.get('view') != VIEWS[index // 3]
                or type(run.get('ordinal')) is not int or run['ordinal'] != index % 3
                or run.get('pixels') != [1920, 1080] or any(type(n) is not int for n in run['pixels'])
                or type(run.get('rgba_bytes')) is not int or run['rgba_bytes'] != 1920 * 1080 * 4
                or type(duration) not in (int, float) or not math.isfinite(duration) or duration < 0):
            raise ValueError(f'Invalid preview rendering at index {index}')


def preview(binary, project, work):
    if any(work.iterdir()):
        raise ValueError('Expected an empty directory for a new preview')
    target = work / 'preview.json'
    images = {view: work / f'preview-{view}.png' for view in VIEWS}
    run = execute(binary, work, '--benchmark-preview-detail', '--project', project, '--output', target)
    if project.name == 'tg06-paths-current.spark':
        if (run.returncode != 1 or any(work.iterdir())
                or 'Assign a processing layer to all visible unassigned artwork' not in run.stderr):
            raise ValueError('Unassigned geometry was accepted or rejected for a different reason')
        return {'unassigned': True}
    run.check_returncode()
    expected = {target, *images.values()}
    if set(work.iterdir()) != expected or any(p.is_symlink() or not p.is_file() for p in expected):
        raise ValueError('Unexpected preview output files')
    data = json.loads(target.read_bytes())
    if (data['plan_bytes_unchanged'] is not True or type(data['cancelled']) is not bool
            or not re.fullmatch('[a-f0-9]{64}', data['plan_id'])
            or type(data['motions']) is not int or data['motions'] <= 0):
        raise ValueError('Invalid or changed preview')
    check_renderings(data.get('runs'))
    return dict(motions=data['motions'], plan_id=data['plan_id'], cancelled=data['cancelled'],
                png_sha256={view: digest(path) for view, path in images.items()})


def verify(baseline, candidate, revision, examples, target=None):
    if revision <= 764 or baseline == candidate or baseline.samefile(candidate):
        raise ValueError('Expected the beta and a later independent candidate')
    target = check_targets((baseline, candidate), target)
    reference = json.loads(Path(__file__).with_name('upgrade-reference-764.json').read_bytes())
    site = [examples / name for name in ('rosone.spark', 'rosette.spark')]
    for path in site:
        check_input(path, reference)
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        pairs = [(baseline, 764), (candidate, revision)]
        sequence = [*pairs, pairs[0]]
        versions = {str(n): identity(binary, n, root) for binary, n in pairs}
        workers = []
        for binary, n in sequence:
            with tempfile.TemporaryDirectory(dir=root) as work:
                workers.append(dict(revision=n, **verify_workers.exercise(binary, Path(work), n)))
        projects = []
        oracles = []
        for binary, n in pairs:
            folder = root / str(n)
            execute(binary, root, '--write-native-fixtures', folder).check_returncode()
            oracles.append(json.loads((folder / 'geometry-oracle.json').read_bytes()))
            files = sorted(folder.glob('*.spark'))
            if [f.name for f in files] != ['tg03-arrangement-current.spark', 'tg06-paths-current.spark',
                                           'tg07-boolean-current.spark']:
                raise ValueError('Unexpected fixture inventory')
            projects.extend(files)
        if oracles[0] != oracles[1]:
            raise ValueError('Different geometry descriptions')
        for original, generated in zip(projects[:3], projects[3:]):
            if digest(original) != digest(generated):
                raise ValueError(f'Different native fixture bytes: {original.name}')
        folder = root / 'site'
        folder.mkdir()
        for path in site:
            projects.append(Path(shutil.copyfile(path, folder / path.name)))
        results = {}
        for project in projects:
            check_input(project, reference)
            before = reference[project.name]['sha256']
            observations = []
            cancellations = []
            for binary, _ in sequence:
                with tempfile.TemporaryDirectory(dir=root) as work:
                    result = preview(binary, project, Path(work))
                    cancellations.append(result.pop('cancelled', None))
                    observations.append(result)
                if digest(project) != before:
                    raise ValueError(f'Input changed: {project.name}')
            check_observations(project, before, observations, reference)
            results[project.relative_to(root).as_posix()] = dict(
                sha256=before, cancelled=cancellations, **observations[0])
        for binary, n in pairs:
            if versions[str(n)] != identity(binary, n, root):
                raise ValueError('Binary changed during verification')
        for path in site:
            check_input(path, reference)
        return dict(system=platform.system(), os_release=platform.release(), host_cpu=platform.machine(),
                    binary_target=target, desktop_verified=False, versions=versions, order=[n for _, n in sequence],
                    workers=workers, projects=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'examples'):
        parser.add_argument('--' + name, type=lambda s: Path(s).resolve(strict=True), required=True)
    parser.add_argument('--revision', type=int, required=True)
    parser.add_argument('--target', help='Expected Rust target for both apps and all workers')
    print(json.dumps(verify(**vars(parser.parse_args())), indent=2))
