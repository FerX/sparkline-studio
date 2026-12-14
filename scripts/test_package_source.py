"""Compilation provenance integrity, without invoking compilers or operator apps."""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock
import package_source as source


def fixture_git(root, *arguments):
    environment = {key: value for key, value in os.environ.items()
                   if not key.upper().startswith('GIT_')}
    subprocess.run(['git', *arguments], cwd=root, env=environment, check=True)


class CompilationReceiptTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.gui = self.root / 'gui'
        self.gui.write_bytes(b'compiled')
        self.artifacts = {'gui': self.gui}
        self.path = self.root / 'receipt.json'
        self.before = {'commit': 'a' * 40, 'dirty': False, 'inputs': {'src/main.rs': '123'}}
        self.patch = mock.patch.object(source, 'snapshot', return_value=self.before)
        self.patch.start()
        self.addCleanup(self.patch.stop)

    def record(self):
        with mock.patch.object(source.subprocess, 'check_output', return_value='toolchain1'):
            return source.record(self.root, self.path, self.before, self.artifacts, 'target', 'release')

    def test_final_payload_manifest_is_outside_the_signed_bundle(self):
        bundle = self.root / 'Review.app'
        bundle.mkdir()
        binary = bundle / 'signed-gui'
        binary.write_bytes(b'final-signed-bytes')
        manifest = source.write_payload_manifest(bundle)
        self.assertEqual(manifest.parent, bundle.parent)
        self.assertEqual(json.loads(manifest.read_text())['files'], {'signed-gui': source.digest(binary)})
        binary.unlink()
        binary.symlink_to(self.gui)
        with self.assertRaisesRegex(ValueError, 'symlinks'):
            source.write_payload_manifest(bundle)

    def test_missing_receipt_cannot_be_created_by_verification(self):
        with self.assertRaisesRegex(ValueError, 'missing'):
            source.verify(self.root, self.path, self.artifacts, 'target', 'release')
        self.assertFalse(self.path.exists())

    def test_valid_receipt_roundtrips_and_binds_target_and_profile(self):
        expected = self.record()
        self.assertEqual(source.verify(self.root, self.path, self.artifacts, 'target', 'release'), expected)
        for target, profile in [('other', 'release'), ('target', 'dev')]:
            with self.assertRaisesRegex(ValueError, 'target/profile'):
                source.verify(self.root, self.path, self.artifacts, target, profile)

    def test_modified_binary_refuses_reuse(self):
        self.record()
        self.gui.write_bytes(b'changed')
        with self.assertRaisesRegex(ValueError, 'binary changed'):
            source.verify(self.root, self.path, self.artifacts, 'target', 'release')

    def test_source_drift_before_or_after_compilation_refuses_receipt(self):
        self.record()
        with mock.patch.object(source, 'snapshot', return_value={**self.before, 'inputs': {}}):
            with self.assertRaisesRegex(ValueError, 'source changed'):
                source.verify(self.root, self.path, self.artifacts, 'target', 'release')
            with self.assertRaisesRegex(ValueError, 'Source changed'):
                self.record()

    def test_input_inventory_covers_new_native_source_and_rejects_symlinks(self):
        fixture_git(self.root, 'init', '--quiet')
        (self.root / 'native').mkdir()
        file = self.root / 'native/speech.swift'
        file.write_bytes(b'original')
        self.assertEqual(source.inputs(self.root), {'native/speech.swift': source.digest(file)})
        file.unlink()
        file.symlink_to(self.gui)
        with self.assertRaisesRegex(ValueError, 'symlink'):
            source.inputs(self.root)


class SourceCheckoutTests(unittest.TestCase):
    def test_ignored_cargo_inputs_invalidate_receipt_reuse(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture_git(root, 'init', '--quiet')
            (root / 'src').mkdir()
            (root / 'src/main.rs').write_text('fn main() {}\n')
            fixture_git(root, 'add', 'src/main.rs')
            fixture_git(
                root, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
                '-c', 'commit.gpgsign=false', '-c', f'core.hooksPath={root / "no-hooks"}',
                'commit', '--quiet', '-m', 'Synthetic source',
            )
            (root / '.git/info/exclude').write_text(
                '/.cargo/\n*.rs\nCargo.toml\nCargo.lock\nrust-toolchain*\n/extensions/hidden/\n'
            )
            receipt_path = root / '.git/receipt.json'
            clean = source.snapshot(root)
            receipt = {'schema': 1, 'source': clean, 'target': 'target', 'profile': 'release',
                       'artifacts': {}}
            for name in ('.cargo/config.toml', '.cargo/config', 'build.rs', 'rust-toolchain',
                         'rust-toolchain.toml', 'Cargo.toml', 'Cargo.lock', 'src/ignored.rs',
                         'scripting-runtime/build.rs', 'pdf-runtime/build.rs', 'engine/build.rs',
                         'extensions/hidden/build.rs', 'extensions/hidden/src/module.rs',
                         'extensions/hidden/Cargo.toml', 'vendor/example/Cargo.lock',
                         'vendor/example/build.rs', 'pdf-runtime/vendor/example/build.rs'):
                with self.subTest(name=name):
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    receipt['source'] = clean
                    receipt_path.write_text(json.dumps(receipt))
                    path.write_text('first edition\n')
                    changed = source.snapshot(root)
                    self.assertFalse(changed['dirty'])
                    self.assertEqual(changed['inputs'][name], source.digest(path))
                    with self.assertRaisesRegex(ValueError, 'Compilation source changed'):
                        source.verify(root, receipt_path, {}, 'target', 'release')
                    receipt['source'] = changed
                    receipt_path.write_text(json.dumps(receipt))
                    self.assertEqual(source.verify(root, receipt_path, {}, 'target', 'release'), receipt)
                    path.write_text('second edition\n')
                    with self.assertRaisesRegex(ValueError, 'Compilation source changed'):
                        source.verify(root, receipt_path, {}, 'target', 'release')
                    path.unlink()
                    with self.assertRaisesRegex(ValueError, 'Compilation source changed'):
                        source.verify(root, receipt_path, {}, 'target', 'release')

    def test_ignored_outputs_do_not_invalidate_inputs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture_git(root, 'init', '--quiet')
            (root / 'Cargo.toml').write_text('[package]')
            (root / '.git/info/exclude').write_text('target/\n*.tmp\n')
            before = source.inputs(root)
            for name in ('target/debug/build/generated.rs', 'pdf-runtime/target/build.rs',
                         'vendor/example/target/tmp/Cargo.toml', 'src/cache.tmp'):
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'generated')
            self.assertEqual(source.inputs(root), before)

    def test_tracked_source_under_replaced_directory_is_not_read(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'checkout'
            nested = root / 'extensions/example/src'
            nested.mkdir(parents=True)
            (nested / 'lib.rs').write_bytes(b'fixture')
            fixture_git(root, 'init', '--quiet')
            fixture_git(root, 'add', '.')
            (root / '.git/info/exclude').write_text('/extensions/example\n')
            outside = root.parent / 'moved'
            nested.parent.rename(outside)
            nested.parent.symlink_to(outside, target_is_directory=True)
            with mock.patch.object(source, 'digest', side_effect=AssertionError('Read outside checkout')):
                with self.assertRaisesRegex(ValueError, 'symlink'):
                    source.inputs(root)

    def test_extracted_sources_cannot_inherit_the_containing_repository(self):
        with tempfile.TemporaryDirectory() as directory:
            parent = Path(directory)
            extracted = parent / 'extracted source'
            (extracted / 'src').mkdir(parents=True)
            (extracted / 'src/main.rs').write_text('fn main() {}\n')

            with self.assertRaisesRegex(ValueError, 'own Git checkout'):
                source.snapshot(extracted)

            fixture_git(parent, 'init', '--quiet')
            fixture_git(
                parent, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
                '-c', 'commit.gpgsign=false', '-c', f'core.hooksPath={parent / "no-hooks"}',
                'commit', '--quiet', '--allow-empty', '-m', 'Synthetic parent',
            )
            with self.assertRaisesRegex(ValueError, 'own Git checkout'):
                source.snapshot(extracted)

            (parent / 'src').mkdir()
            main = parent / 'src/main.rs'
            main.write_text('fn main() {}\n')
            (parent / 'scripts').mkdir()
            parent_script = parent / 'scripts/only-parent.py'
            parent_script.write_text('# Owned input of the checkout only.\n')
            expected = source.snapshot(parent)
            self.assertEqual(expected['inputs'], {
                'src/main.rs': source.digest(main),
                'scripts/only-parent.py': source.digest(parent_script),
            })

            git_environment = {'GIT_DIR': str(parent / '.git'), 'GIT_WORK_TREE': str(extracted)}
            with mock.patch.dict(os.environ, git_environment):
                self.assertEqual(source.snapshot(parent), expected)
                receipt = extracted / 'receipt.json'
                with self.assertRaisesRegex(ValueError, 'own Git checkout'):
                    source.record(extracted, receipt, expected, {}, 'target', 'release')
                self.assertFalse(receipt.exists())


if __name__ == '__main__':
    unittest.main()
