"""Generate Setup and portable ZIP from one verified Windows distribution."""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

from package_output import install_outputs
from package_payload import check_graphics, check_layout, check_worker, executable_paths, require
from package_source import digest
import windows_signing

ROOT = Path(__file__).resolve().parents[1]


def validate(folder, version, revision, config):
    runtime = folder / 'runtime'
    info = json.loads((runtime / 'build-info.json').read_bytes())
    require(info['build'] == int(revision) and info['version'] == version
            and info['target'] == 'x86_64-pc-windows-gnu', 'Wrong build or platform')
    receipt = info['compilation_receipt']
    require(receipt.get('authenticode_leaf_sha256') == (config[2] if config else None),
            'Signing profile mismatch')
    for key, name in executable_paths('Windows-x64').items():
        binary = folder / name
        require(digest(binary) == receipt['artifacts'][key], 'Wrong executable digest')
        if config:
            windows_signing.verify(binary, config)
    for kind in ('python', 'pdf'):
        worker = runtime / f'sparkline-{kind}-worker.exe'
        check_worker(kind, (runtime / f'{kind}-worker.json').read_bytes(), digest(worker),
                     worker.stat().st_size)
    check_graphics(info, {f'runtime/graphics/{f.name}': digest(f)
                          for f in (runtime / 'graphics').iterdir()}, ROOT / 'assets/windows-renderer.json')
    manifest = runtime / 'SHA256SUMS.txt'
    expected = manifest.read_text().splitlines()
    files = {f.relative_to(folder).as_posix(): digest(f) for f in folder.rglob('*') if f.is_file()}
    actual = [f'{value}  {name}' for name, value in files.items() if name != 'runtime/SHA256SUMS.txt']
    require(sorted(actual) == sorted(expected), 'Package inventory mismatch')
    notices = json.loads((runtime / 'licenses/index.json').read_bytes())
    require(notices['build'] == revision and notices['target'] == info['target'], 'Wrong notices')
    check_layout(files, 'Windows-x64', notices['files'])
    require(all(files['runtime/licenses/' + n] == h for n, h in notices['files'].items()),
            'Wrong license digest')


def verified_payload(output, work):
    version = tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['version']
    revision = (ROOT / 'BUILD_REVISION').read_text().strip()
    require(re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version) and re.fullmatch('[0-9]+', revision),
            'Invalid product version')
    name = 'SparkLine-Studio-Windows-x64-' + revision
    archive = output / (name + '.zip')
    require(archive.with_suffix('.zip.sha256').read_text().strip() == f'{digest(archive)}  {archive.name}',
            'Wrong ZIP checksum')
    config = windows_signing.configuration()
    tree = work / name
    with zipfile.ZipFile(archive) as source:
        names = source.namelist()
        require(len(set(n.casefold() for n in names)) == len(names), 'Duplicate paths')
        for n in names:
            require(n.startswith(name + '/') and not set(n.split('/')) & {'', '.', '..'}
                    and not re.search(r'[\x00-\x1f"$:*?\\]', n), 'Invalid archive path')
        source.extractall(work)
    validate(tree, version, revision, config)
    return tree, version, revision, config


def build(output):
    with tempfile.TemporaryDirectory(dir=output) as temp:
        work = Path(temp)
        tree, version, revision, config = verified_payload(output, work)
        name = tree.name
        with (work / 'remove.nsh').open('w') as stream:
            for path in sorted(tree.rglob('*'), reverse=True):
                item = str(path.relative_to(tree)).replace('/', chr(92))
                command = 'RMDir' if path.is_dir() else 'Delete'
                print(f'{command} "$INSTDIR\\{item}"', file=stream)
        shutil.copyfile(ROOT / 'assets/icons/SparkLine.ico', work / 'SparkLine.ico')
        tree.rename(work / 'payload')
        options = []
        if config:
            shutil.copyfile(Path(windows_signing.__file__), work / 'windows_signing.py')
            options.append('-DSIGN_UNINSTALLER')
        subprocess.run(['makensis', '-V2', '-NOCD', *options, '-DVERSION=' + version, '-DREVISION=' + revision,
                        str(ROOT / 'packaging/setup.nsi')], cwd=work, check=True)
        setup = work / (name + '-Setup.exe')
        if config:
            windows_signing.sign(setup, config)
        (work / 'payload').rename(tree)
        (tree / 'portable.flag').touch(exist_ok=False)
        portable = work / (name + '-Portable.zip')
        with zipfile.ZipFile(portable, 'w', compression=zipfile.ZIP_DEFLATED) as z:
            for path in sorted(tree.rglob('*')):
                if path.is_file():
                    entry = zipfile.ZipInfo(path.relative_to(work).as_posix())
                    entry.compress_type = zipfile.ZIP_DEFLATED
                    with path.open('rb') as src, z.open(entry, 'w') as dst:
                        shutil.copyfileobj(src, dst)
        with zipfile.ZipFile(portable) as z:
            require(z.testzip() is None, 'Invalid portable ZIP')
        install_outputs([(setup, output / (name + '-Setup.exe')), (portable, output / portable.name)])


if __name__ == '__main__':
    build(Path(sys.argv[1]).resolve())
