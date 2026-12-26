#!/usr/bin/env python3
"""Build a local native macOS app; never publish or launch its GUI."""
import argparse
import json
import os
import plistlib
import platform
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts'))
import package_licenses
import package_output
import package_privacy
import package_source


def rust_target():
    machine = platform.machine()
    targets = {'arm64': 'aarch64-apple-darwin', 'aarch64': 'aarch64-apple-darwin',
               'x86_64': 'x86_64-apple-darwin'}
    if machine not in targets:
        raise ValueError(f'Unsupported native macOS architecture: {machine}')
    return targets[machine]

def verify_architecture(binary, architecture):
    actual = subprocess.check_output(['lipo', '-archs', str(binary)], text=True).strip()
    if actual != architecture:
        raise ValueError(f'Wrong architecture for {binary}: expected {architecture}, got {actual}')


def refuse_running_output(bundle):
    prefix = str(bundle.resolve() / 'Contents/MacOS') + '/'
    processes = subprocess.check_output(['ps', '-axww', '-o', 'comm='], text=True)
    if any(line.strip().startswith(prefix) for line in processes.splitlines()):
        raise SystemExit('The output app is running; use a separate --output or close it before packaging')


def replace_output(bundle, manifest, destination):
    refuse_running_output(destination)
    package_output.install_outputs((
        (bundle, destination),
        (manifest, destination.with_suffix(destination.suffix + '.payloads.json')),
    ))


def rust_build_environment(mappings, environment=None):
    env = package_privacy.compiler_environment(mappings, environment)
    # Rust remaps source paths. Apple ld also needs a relative prefix for object paths.
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(filter(None, (
        env["CARGO_ENCODED_RUSTFLAGS"], "-Clink-arg=-Wl,-oso_prefix,.",
    )))
    env["MACOSX_DEPLOYMENT_TARGET"] = "11.0"
    return env


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--skip-build', action='store_true', help='Assemble an already verified binary from the selected profile')
    parser.add_argument('--profile', choices=('release', 'dev'), default='release', help='Cargo profile; dev requires an explicit review output path')
    parser.add_argument('--output', type=Path, default=ROOT / 'dist' / 'SparkLine Studio.app', help='Destination app bundle')
    parser.add_argument('--target', choices=('aarch64-apple-darwin', 'x86_64-apple-darwin'), help='Explicit macOS architecture; defaults to the native target')
    args = parser.parse_args()
    target = args.target or rust_target()
    architecture = 'x86_64' if target.startswith('x86_64') else 'arm64'
    if args.target and args.output == ROOT / 'dist' / 'SparkLine Studio.app':
        parser.error('--target requires a separate explicit --output path')
    target_args = ['--target', target] if args.target else []
    mappings = package_privacy.path_mappings(ROOT, os.environ)
    env = rust_build_environment(mappings)
    if args.profile == 'dev' and args.output == ROOT / 'dist' / 'SparkLine Studio.app':
        parser.error('--profile dev requires an explicit review --output path')
    refuse_running_output(args.output)
    build_root = ROOT / 'target'
    worker_root = ROOT / 'scripting-runtime/target'
    pdf_root = ROOT / 'pdf-runtime/target'
    if args.target:
        build_root /= target
        worker_root /= target
        pdf_root /= target
    build_directory = build_root / ('debug' if args.profile == 'dev' else 'release')
    worker_source = worker_root / 'release/sparkline-python-worker'
    pdf_source = pdf_root / 'release/sparkline-pdf-worker'
    before = package_source.snapshot(ROOT)
    if not args.skip_build:
        subprocess.run(['cargo', 'build', '--bin', 'sparkline-studio', '--profile', args.profile, '--locked', *target_args], cwd=ROOT, env=env, check=True)
        subprocess.run(['cargo', '+1.96.0', 'build', '--manifest-path', 'scripting-runtime/Cargo.toml', '--release', '--locked', *target_args], cwd=ROOT, env=env, check=True)
        subprocess.run(['cargo', '+1.96.0', 'build', '--manifest-path', 'pdf-runtime/Cargo.toml', '--release', '--locked', *target_args], cwd=ROOT, env=env, check=True)
    artifacts = {'gui': build_directory / 'sparkline-studio',
                 'worker': worker_source, 'pdf-worker': pdf_source}
    receipt_path = build_directory / 'compilation-receipt.json'
    if not args.skip_build:
        package_source.record(ROOT, receipt_path, before, artifacts, target, args.profile)
    receipt = package_source.verify(ROOT, receipt_path, artifacts, target, args.profile)
    revision = (ROOT / 'BUILD_REVISION').read_text().strip()
    if not revision.isascii() or not revision.isdecimal():
        raise SystemExit('BUILD_REVISION must contain a decimal build number')
    version = tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['version']
    marker = f'SPARKLINE_BUILD_REVISION={revision}'
    refuse_running_output(args.output)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".sparkline-package-", dir=args.output.parent) as temporary:
        bundle = Path(temporary) / args.output.name
        contents = bundle / 'Contents'
        (contents / 'MacOS').mkdir(parents=True, exist_ok=True)
        (contents / 'Resources').mkdir(exist_ok=True)
        staged = {key: package_source.stage_verified_binary(binary, contents / 'MacOS' / binary.name,
                                                            receipt['artifacts'][key])
                  for key, binary in artifacts.items()}
        for binary in staged.values():
            verify_architecture(binary, architecture)
        executable = staged['gui']
        # Older binaries do not support --version and would open the GUI instead.
        if b'SPARKLINE_BUILD_REVISION=' not in executable.read_bytes():
            raise SystemExit('Build identity marker missing or stale; rebuild before packaging')
        expected = f'SparkLine Studio {version} (build {revision})\n{marker}'
        actual = subprocess.check_output([str(executable), '--version'], text=True, timeout=10).strip()
        if actual != expected:
            raise SystemExit(f'Build identity mismatch: expected {expected!r}, got {actual!r}; rebuild before packaging')
        speech = contents / 'MacOS/sparkline-speech-worker'
        swift_maps = [arg for source, alias in mappings for arg in ('-file-prefix-map', f'{source}={alias}')]
        subprocess.run(['xcrun', 'swiftc', '-swift-version', '5', '-O', '-target', f'{architecture}-apple-macos11.0', '-framework', 'Speech',
                        '-framework', 'AVFoundation', *swift_maps, 'native/speech/main.swift',
                        '-o', str(speech)], cwd=ROOT, check=True)
        verify_architecture(speech, architecture)
        if subprocess.check_output([str(speech), '--version'], text=True, timeout=10).strip() != 'SparkLine speech worker protocol1 Apple on-device':
            raise SystemExit('Speech worker identity mismatch')
        subprocess.run(['codesign', '--force', '--sign', '-', str(speech)], check=True)
        identity = 'SparkLine Python worker protocol1 Monty1.4.0'
        worker = staged['worker']
        if subprocess.check_output([str(worker), '--version'], text=True, timeout=10).strip() != identity:
            raise SystemExit('Python worker identity mismatch; rebuild the pinned runtime')
        subprocess.run(['codesign', '--force', '--sign', '-', str(worker)], check=True)
        (contents / 'MacOS/python-worker.json').unlink(missing_ok=True)
        (contents / 'Resources/python-worker.json').write_text(json.dumps({
            'identity': identity, 'sha256': package_source.digest(worker),
        }, indent=2) + '\n')
        pdf_identity = 'SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3'
        pdf_worker = staged['pdf-worker']
        if subprocess.check_output([str(pdf_worker), '--version'], text=True, timeout=10).strip() != pdf_identity:
            raise SystemExit('PDF worker identity mismatch; rebuild the pinned runtime')
        subprocess.run(['codesign', '--force', '--sign', '-', str(pdf_worker)], check=True)
        (contents / 'Resources/pdf-worker.json').write_text(json.dumps({
            'identity': pdf_identity, 'sha256': package_source.digest(pdf_worker),
        }, indent=2) + '\n')
        package_licenses.assemble(contents / 'Resources/licenses', target)
        shutil.copy2(ROOT / 'assets/icons/SparkLine.icns', contents / 'Resources/SparkLine.icns')
        (contents / 'Info.plist').write_bytes(plistlib.dumps({
            'CFBundleName': 'SparkLine Studio', 'CFBundleDisplayName': 'SparkLine Studio',
            'CFBundleIdentifier': 'org.sparkline.prototype.studio',
            'CFBundleExecutable': 'sparkline-studio', 'CFBundlePackageType': 'APPL',
            'CFBundleShortVersionString': version, 'CFBundleVersion': revision,
            'SparkLineBuildProfile': args.profile,
            'CFBundleIconFile': 'SparkLine.icns', 'NSHighResolutionCapable': True,
            'LSMinimumSystemVersion': '11.0',
            'NSMicrophoneUsageDescription': 'Use the microphone for local editable chat dictation.',
            'NSCameraUsageDescription': 'Take a still photo of the work surface for local alignment.',
            'NSSpeechRecognitionUsageDescription': 'Transcribe speech on this device into an editable chat draft.',
        }))
        package_source.verify(ROOT, receipt_path, artifacts, target, args.profile)
        (contents / 'Resources/build-info.json').write_text(json.dumps({
            'compilation_receipt': receipt,
            'signed_workers': {p.name: package_source.digest(p)
                for p in (contents / 'MacOS').iterdir() if p.is_file() and p.name != 'sparkline-studio'},
        }, indent=2) + '\n')
        subprocess.run(['codesign', '--force', '--sign', '-', str(bundle)], check=True)
        subprocess.run(['codesign', '--verify', '--deep', '--strict', str(bundle)], check=True)
        package_privacy.require_no_local_paths(bundle, mappings)
        manifest = package_source.write_payload_manifest(bundle)
        replace_output(bundle, manifest, args.output)
    print(args.output)

if __name__ == '__main__':
    main()
