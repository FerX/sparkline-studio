#!/usr/bin/env python3
"""Build one portable Windows GUI and its runtime; never publish or run the GUI."""
import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import tomllib
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts'))
import package_licenses
import package_output
import package_privacy
import package_source
import windows_signing
TARGET = 'x86_64-pc-windows-gnu'
WORKER_IDENTITY = 'SparkLine Python worker protocol1 Monty1.4.0'
PDF_IDENTITY = 'SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3'
ZIP_TIMESTAMP = (1980, 1, 1, 0, 0, 0)
SYSTEM_DLLS = set(('kernel32 ntdll advapi32 bcrypt bcryptprimitives cfgmgr32 dwmapi gdi32 '
    'imm32 ole32 oleaut32 opengl32 setupapi shell32 uiautomationcore user32 uxtheme '
    'ws2_32 shlwapi userenv version winmm d3d12 dxgi dxcore synchronization').split())


def check_identity(gui, worker, pdf_worker, revision):
    if f'SPARKLINE_BUILD_REVISION={revision}\n'.encode() not in gui.read_bytes():
        raise ValueError('GUI build identity is stale; rebuild before packaging')
    if WORKER_IDENTITY.encode() not in worker.read_bytes():
        raise ValueError('Python worker identity is stale; rebuild the pinned runtime')
    if PDF_IDENTITY.encode() not in pdf_worker.read_bytes():
        raise ValueError('PDF worker identity is stale; rebuild the pinned runtime')


def check_renderer(directory, spec):
    for name, expected in spec['files'].items():
        if package_source.digest(directory / name) != expected:
            raise ValueError(f'Renderer integrity check failed: {name}')
    return directory


def renderer(spec):
    cache = ROOT / 'target/windows-renderer'
    directory = cache / spec['version']
    try:
        return check_renderer(directory, spec)
    except (FileNotFoundError, ValueError):
        pass
    extractor = shutil.which('7zz') or shutil.which('7z')
    if not extractor:
        raise RuntimeError('7-Zip is required once to unpack the pinned renderer (7zz or 7z)')
    cache.mkdir(parents=True, exist_ok=True)
    archive = cache / Path(spec['url']).name
    if not archive.exists() or package_source.digest(archive) != spec['archive_sha256']:
        with tempfile.TemporaryDirectory(dir=cache) as temporary:
            download = Path(temporary) / 'renderer.7z'
            with urllib.request.urlopen(spec['url'], timeout=60) as response, download.open('wb') as target:
                count = 0
                while chunk := response.read(1024 * 1024):
                    count += len(chunk)
                    if count > 100 * 1024 * 1024:
                        raise ValueError('Renderer download exceeds its size bound')
                    target.write(chunk)
            if package_source.digest(download) != spec['archive_sha256']:
                raise ValueError('Pinned renderer archive checksum mismatch')
            os.replace(download, archive)
    with tempfile.TemporaryDirectory(dir=cache) as temporary:
        extracted = Path(temporary)
        subprocess.run([extractor, 'x', '-y', f'-o{extracted}', str(archive),
            *('x64/' + name for name in spec['files'])], check=True, stdout=subprocess.DEVNULL)
        check_renderer(extracted / 'x64', spec)
        directory.mkdir(exist_ok=True)
        for name in spec['files']:
            shutil.copy2(extracted / 'x64' / name, directory / name)
    return check_renderer(directory, spec)


def build(mappings):
    env = package_privacy.compiler_environment(mappings)
    linker = shutil.which('x86_64-w64-mingw32-gcc')
    if linker:
        env.setdefault('CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER', linker)
    subprocess.run(['cargo', 'build', '--release', '--locked', '--target', TARGET,
        '--bin', 'sparkline-studio'], cwd=ROOT, env=env, check=True)
    subprocess.run(['cargo', '+1.96.0', 'build', '--release', '--locked', '--target', TARGET,
        '--manifest-path', 'scripting-runtime/Cargo.toml'], cwd=ROOT, env=env, check=True)
    subprocess.run(['cargo', '+1.96.0', 'build', '--release', '--locked', '--target', TARGET,
        '--manifest-path', 'pdf-runtime/Cargo.toml'], cwd=ROOT, env=env, check=True)


def notices(stage):
    package_licenses.assemble(stage / 'runtime/licenses', TARGET)


def audit(stage, objdump):
    expected = {'sparkline-studio.exe', 'runtime/sparkline-python-worker.exe', 'runtime/sparkline-pdf-worker.exe',
        'runtime/graphics/opengl32.dll', 'runtime/graphics/libgallium_wgl.dll'}
    binaries = {p.relative_to(stage).as_posix(): p for p in stage.rglob('*')
        if p.is_file() and p.suffix.lower() in {'.exe', '.dll'}}
    if set(binaries) != expected:
        raise ValueError(f'Unexpected, duplicated, missing or MCP binary: {sorted(binaries)}')
    imports = {}
    for name in sorted(binaries):
        path = binaries[name]
        data = path.read_bytes()
        if data[:2] != b'MZ':
            raise ValueError(f'Invalid PE: {name}')
        offset = struct.unpack_from('<I', data, 0x3c)[0]
        if data[offset:offset+4] != b'PE\0\0' or struct.unpack_from('<H', data, offset+4)[0] != 0x8664 or struct.unpack_from('<H', data, offset+24)[0] != 0x20b:
            raise ValueError(f'Expected PE32+ x64: {name}')
        if name == 'sparkline-studio.exe' and struct.unpack_from('<H', data, offset + 24 + 68)[0] != 2:
            raise ValueError('Product GUI must use the Windows GUI subsystem')
        output = subprocess.check_output([objdump, '-p', str(path)], text=True,
                                         env={**os.environ, 'LC_ALL': 'C'})
        if name == 'sparkline-studio.exe':
            # GNU objdump indents the root resource types by three spaces.
            resource_types = {int(value, 16) for value in re.findall(
                r'^[0-9a-f]+ {3}Entry: ID: 0x([0-9a-f]+), Value: 0x8', output, re.MULTILINE)}
            if not {3, 14} <= resource_types:  # RT_ICON and RT_GROUP_ICON
                raise ValueError('Product GUI must contain the Windows executable icon')
        imports[name] = sorted(set(re.findall(r'DLL Name: (.+)', output)),
                               key=lambda dll: (dll.lower(), dll))
        for dll in imports[name]:
            key = dll.lower()
            if any(p.name.lower() == key for p in path.parent.glob('*.dll')):
                continue
            if not (key.removesuffix('.dll') in SYSTEM_DLLS or key.startswith(('api-ms-win-', 'ext-ms-win-'))):
                raise ValueError(f'Unbundled DLL dependency in {name}: {dll}')
    return imports


def write_archive(archive, stage, prefix):
    with zipfile.ZipFile(archive, 'w') as zipped:
        for file in sorted(stage.rglob('*')):
            if file.is_file():
                name = f'{prefix}/{file.relative_to(stage).as_posix()}'
                member = zipfile.ZipInfo.from_file(file, name, strict_timestamps=False)
                member.date_time = ZIP_TIMESTAMP
                member.compress_type = zipfile.ZIP_DEFLATED
                with file.open('rb') as source, zipped.open(member, 'w') as payload:
                    shutil.copyfileobj(source, payload)


def verify_archive(archive, prefix, expected):
    with zipfile.ZipFile(archive) as zipped:
        members = zipped.infolist()
        expected_names = {f'{prefix}/{name}' for name in expected}
        names = {member.filename for member in members}
        if names != expected_names or len({name.casefold() for name in names}) != len(members):
            raise ValueError('Unexpected, missing or duplicate ZIP member')
        for member in members:
            name = member.filename.removeprefix(prefix + '/')
            if member.date_time != ZIP_TIMESTAMP:
                raise ValueError(f'Unexpected ZIP timestamp: {name}')
            if member.is_dir() or (member.create_system == 3 and
                                  not stat.S_ISREG(member.external_attr >> 16)):
                raise ValueError(f'Expected a regular ZIP member: {name}')
            with zipped.open(member) as payload:
                if hashlib.file_digest(payload, 'sha256').hexdigest() != expected[name]:
                    raise ValueError(f'Archived payload checksum mismatch: {name}')


def package(output, gui, worker, pdf_worker, graphics, spec, mappings):
    receipt = package_source.verify(ROOT, gui.parent / "compilation-receipt.json",
        {"gui": gui, "worker": worker, "pdf-worker": pdf_worker}, TARGET, "release")
    source = receipt['source']
    revision = (ROOT / 'BUILD_REVISION').read_text().strip()
    check_renderer(graphics, spec)
    objdump = shutil.which('x86_64-w64-mingw32-objdump')
    if not objdump:
        raise RuntimeError('MinGW objdump is required for PE/import verification')
    output.parent.mkdir(parents=True, exist_ok=True)
    prefix = f'SparkLine-Studio-Windows-x64-{revision}'
    with tempfile.TemporaryDirectory(prefix='sparkline-package-', dir=output.parent) as temporary:
        work = Path(temporary)
        stage = work / prefix
        runtime = stage / 'runtime'
        (runtime / 'graphics').mkdir(parents=True)
        staged_gui = package_source.stage_verified_binary(
            gui, stage / 'sparkline-studio.exe', receipt['artifacts']['gui'])
        staged_worker = package_source.stage_verified_binary(
            worker, runtime / 'sparkline-python-worker.exe', receipt['artifacts']['worker'])
        staged_pdf_worker = package_source.stage_verified_binary(
            pdf_worker, runtime / 'sparkline-pdf-worker.exe', receipt['artifacts']['pdf-worker'])
        check_identity(staged_gui, staged_worker, staged_pdf_worker, revision)
        signing = windows_signing.configuration()
        if signing:
            programs = {'gui': staged_gui, 'worker': staged_worker, 'pdf-worker': staged_pdf_worker}
            signed = {k: windows_signing.sign(path, signing) for k, path in programs.items()}
            receipt = dict(receipt, unsigned_artifacts=receipt['artifacts'], artifacts=signed,
                           authenticode_leaf_sha256=signing[2])
        (runtime / 'python-worker.json').write_text(json.dumps({
            'identity': WORKER_IDENTITY, 'sha256': receipt['artifacts']['worker']}, indent=2) + '\n')
        (runtime / 'pdf-worker.json').write_text(json.dumps({
            'identity': PDF_IDENTITY, 'sha256': receipt['artifacts']['pdf-worker']}, indent=2) + '\n')
        for name in spec['files']:
            shutil.copy2(graphics / name, runtime / 'graphics' / name)
        notices(stage)
        imports = audit(stage, objdump)
        (runtime / 'build-info.json').write_text(json.dumps({
            'version': tomllib.loads((ROOT/'Cargo.toml').read_text())['package']['version'],
            'build': int(revision), 'target': TARGET, 'profile': 'release',
            'compilation_receipt': receipt, 'source_commit': source['commit'],
            'source_dirty': source['dirty'], 'source_inputs': source['inputs'],
            'renderer': spec, 'dll_imports': imports, 'native_windows_verified': False,
        }, indent=2) + '\n')
        (stage / 'README.txt').write_text(f'''SparkLine Studio - Windows x64 - build {revision}

Extract the complete folder and launch sparkline-studio.exe.
Keep the runtime folder beside it. No installer, Python setup or MCP component
is needed. Do not launch the Python or PDF workers directly.

Graphics starts with hardware acceleration. If initial OpenGL startup fails,
the app retries once using the same executable and the bundled software renderer.
No executable is duplicated, extracted into a cache, or copied at startup.
The pinned Mesa renderer requires SSSE3; CPU graphics may be slower.
No driver, registry entry, user project or settings file is installed or replaced.

Package checksums, source/renderer provenance and licenses are under runtime.
Native Windows startup/rendering and actual software fallback remain pending
verification on a Windows PC. First check: launch disconnected from hardware,
confirm About build {revision}, then open Processing and Optimization/Cancel.
''')
        package_privacy.require_no_local_paths(stage, mappings)
        sums = {file.relative_to(stage).as_posix(): package_source.digest(file)
            for file in sorted(stage.rglob('*')) if file.is_file()}
        pinned = {
            'sparkline-studio.exe': receipt['artifacts']['gui'],
            'runtime/sparkline-python-worker.exe': receipt['artifacts']['worker'],
            'runtime/sparkline-pdf-worker.exe': receipt['artifacts']['pdf-worker'],
            **{f'runtime/graphics/{name}': digest for name, digest in spec['files'].items()},
        }
        for name, digest in pinned.items():
            if sums.get(name) != digest:
                raise ValueError(f'Staged binary checksum mismatch: {name}')
        manifest = runtime / 'SHA256SUMS.txt'
        manifest.write_text(''.join(f'{digest}  {name}\n' for name, digest in sums.items()))
        sums[manifest.relative_to(stage).as_posix()] = package_source.digest(manifest)
        archive = work / 'package.zip'
        write_archive(archive, stage, prefix)
        verify_archive(archive, prefix, sums)
        size = archive.stat().st_size
        checksum = package_source.digest(archive)
        sidecar = work / 'package.zip.sha256'
        sidecar.write_text(f'{checksum}  {output.name}\n', encoding='utf-8')
        if package_source.snapshot(ROOT) != source:
            raise ValueError('Source changed during packaging; rebuild this source')
        checksum_output = output.with_suffix(output.suffix + '.sha256')
        if output.is_dir() or checksum_output.is_dir():
            raise IsADirectoryError('Windows package destinations must be files')
        package_output.install_outputs(((archive, output), (sidecar, checksum_output)))
    print(json.dumps({'path': str(output), 'bytes': size,
        'sha256': checksum, 'build': revision, 'gui_copies': 1, 'mcp_binaries': 0,
        'pe_files': len(imports), 'native_windows_verified': False}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--skip-build', action='store_true', help='Package already built identity-checked executables')
    parser.add_argument('--output', type=Path, help='Portable ZIP destination')
    args = parser.parse_args()
    revision = (ROOT / 'BUILD_REVISION').read_text().strip()
    if not revision.isascii() or not revision.isdecimal():
        parser.error('BUILD_REVISION must contain a decimal build number')
    output = (args.output or ROOT / 'dist' / f'SparkLine-Studio-Windows-x64-{revision}.zip').resolve()
    if output.suffix.lower() != '.zip':
        parser.error('--output must name a ZIP file')
    spec = json.loads((ROOT / 'assets/windows-renderer.json').read_text())
    mappings = package_privacy.path_mappings(ROOT, os.environ)
    before = package_source.snapshot(ROOT)
    if not args.skip_build:
        build(mappings)
    gui = ROOT / 'target' / TARGET / 'release/sparkline-studio.exe'
    worker = ROOT / 'scripting-runtime/target' / TARGET / 'release/sparkline-python-worker.exe'
    pdf_worker = ROOT / 'pdf-runtime/target' / TARGET / 'release/sparkline-pdf-worker.exe'
    artifacts = {"gui": gui, "worker": worker, "pdf-worker": pdf_worker}
    receipt = gui.parent / "compilation-receipt.json"
    if not args.skip_build:
        package_source.record(ROOT, receipt, before, artifacts, TARGET, "release")
    package_source.verify(ROOT, receipt, artifacts, TARGET, "release")
    check_identity(gui, worker, pdf_worker, revision)
    graphics = renderer(spec)
    package(output, gui, worker, pdf_worker, graphics, spec, mappings)


if __name__ == '__main__':
    main()
