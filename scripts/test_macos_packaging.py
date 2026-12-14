"""Reject mixed-architecture macOS payloads before packaging."""
import importlib.util
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location('macos_packager', Path(__file__).with_name('build-macos-app.py'))
packager = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packager)


class MacArchitectureTests(unittest.TestCase):
    def test_changed_staging_copy_is_rejected_before_any_identity_check_or_signing(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'BUILD_REVISION').write_text('664\n')
            (root / 'Cargo.toml').write_text('[package]\nversion = "0.1.0"\n')
            binaries = {
                'gui': root / 'target/release/sparkline-studio',
                'worker': root / 'scripting-runtime/target/release/sparkline-python-worker',
                'pdf-worker': root / 'pdf-runtime/target/release/sparkline-pdf-worker',
            }
            for path in binaries.values():
                path.parent.mkdir(parents=True)
                path.write_bytes(b'SPARKLINE_BUILD_REVISION=664\n')
            receipt = {'artifacts': {key: packager.package_source.digest(path)
                                     for key, path in binaries.items()}}
            destination = root / 'Review.app'
            original_copy = shutil.copy2

            def corrupt_worker(source, target):
                result = original_copy(source, target)
                if source == binaries['worker']:
                    target.write_bytes(b'wrong staged bytes')
                return result

            with (mock.patch('sys.argv', ['build-macos-app.py', '--skip-build', '--output', str(destination)]),
                  mock.patch.object(packager, 'ROOT', root),
                  mock.patch.object(packager, 'rust_target', return_value='aarch64-apple-darwin'),
                  mock.patch.object(packager, 'refuse_running_output'),
                  mock.patch.object(packager.package_source, 'snapshot'),
                  mock.patch.object(packager.package_source, 'verify', return_value=receipt),
                  mock.patch.object(shutil, 'copy2', side_effect=corrupt_worker),
                  mock.patch.object(subprocess, 'check_output') as checked,
                  mock.patch.object(subprocess, 'run') as invoked):
                with self.assertRaisesRegex(ValueError, 'Staged binary checksum mismatch: sparkline-python-worker'):
                    packager.main()
                checked.assert_not_called()
                invoked.assert_not_called()
            self.assertEqual(packager.package_source.digest(binaries['worker']), receipt['artifacts']['worker'])
            self.assertFalse(destination.exists())

    def test_rust_build_keeps_uuid_and_normalizes_linker_object_paths(self):
        environment = {"CARGO_ENCODED_RUSTFLAGS": "-C\x1fopt-level=2"}
        flags = packager.rust_build_environment(
            [("/source folder", "/build/sparkline")], environment,
        )
        self.assertEqual(flags["MACOSX_DEPLOYMENT_TARGET"], "11.0")
        self.assertEqual(
            flags["CARGO_ENCODED_RUSTFLAGS"].split("\x1f"),
            ["-C", "opt-level=2", "--remap-path-prefix=/source folder=/build/sparkline",
             "-Clink-arg=-Wl,-oso_prefix,."],
        )
        self.assertEqual(environment, {"CARGO_ENCODED_RUSTFLAGS": "-C\x1fopt-level=2"})

    def test_mixed_or_wrong_architecture_is_rejected(self):
        for actual in ('arm64', 'x86_64 arm64'):
            with self.subTest(actual=actual), mock.patch.object(packager.subprocess, 'check_output', return_value=actual):
                with self.assertRaisesRegex(ValueError, 'Wrong architecture'):
                    packager.verify_architecture(Path('worker'), 'x86_64')

    def test_unreadable_executable_is_not_accepted(self):
        with mock.patch.object(packager.subprocess, 'check_output', side_effect=subprocess.CalledProcessError(1, 'lipo')):
            with self.assertRaises(subprocess.CalledProcessError):
                packager.verify_architecture(Path('worker'), 'x86_64')

    def test_cross_target_cannot_replace_installed_native_output(self):
        with mock.patch('sys.argv', ['build-macos-app.py', '--target', 'x86_64-apple-darwin']):
            with self.assertRaises(SystemExit) as result:
                packager.main()
        self.assertEqual(result.exception.code, 2)

    def test_failed_manifest_install_restores_previous_bundle_and_manifest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination = root / "SparkLine Studio.app"
            staged = root / "prepared.app"
            for bundle, content in ((destination, b"old"), (staged, b"new")):
                bundle.mkdir()
                (bundle / "binary").write_bytes(content)
            sidecar = destination.with_suffix(".app.payloads.json")
            sidecar.write_text("old manifest")
            manifest = staged.with_suffix(".app.payloads.json")
            manifest.write_text("new manifest")

            original_replace = Path.replace

            def fail_once(source, target):
                if source == manifest and target == sidecar:
                    raise OSError("simulated manifest write failure")
                return original_replace(source, target)

            with mock.patch.object(packager, "refuse_running_output"), mock.patch.object(
                Path, "replace", fail_once,
            ):
                with self.assertRaisesRegex(OSError, "manifest write"):
                    packager.replace_output(staged, manifest, destination)
            self.assertEqual((destination / "binary").read_bytes(), b"old")
            self.assertEqual(sidecar.read_text(), "old manifest")
            self.assertEqual((staged / "binary").read_bytes(), b"new")

    def test_interrupt_after_install_restores_previous_bundle(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination, staged = root / "existing.app", root / "prepared.app"
            destination.mkdir()
            staged.mkdir()
            (destination / "binary").write_bytes(b"old")
            (staged / "binary").write_bytes(b"new")
            manifest = root / "prepared.json"
            manifest.write_text("new manifest")
            original_replace = Path.replace

            def interrupt_after_move(source, target):
                result = original_replace(source, target)
                if source == staged:
                    raise KeyboardInterrupt
                return result

            with mock.patch.object(packager, "refuse_running_output"), mock.patch.object(
                Path, "replace", interrupt_after_move,
            ):
                with self.assertRaises(KeyboardInterrupt):
                    packager.replace_output(staged, manifest, destination)
            self.assertEqual((destination / "binary").read_bytes(), b"old")
            self.assertEqual((staged / "binary").read_bytes(), b"new")

    def test_same_destination_is_exclusive_during_publication(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination = root / "installed.app"
            staged, competing = root / "first.app", root / "second.app"
            for bundle in (destination, staged, competing):
                bundle.mkdir()
                (bundle / "binary").write_text(bundle.name)
            manifest, other_manifest = root / "first.json", root / "second.json"
            manifest.write_text("first")
            other_manifest.write_text("second")
            original_replace = Path.replace

            def assert_exclusive(source, target):
                if source == staged:
                    with self.assertRaisesRegex(FileExistsError, "awaiting recovery"):
                        packager.replace_output(competing, other_manifest, destination)
                return original_replace(source, target)

            with mock.patch.object(packager, "refuse_running_output"), mock.patch.object(
                Path, "replace", assert_exclusive,
            ):
                packager.replace_output(staged, manifest, destination)
            self.assertEqual((destination / "binary").read_text(), staged.name)
            self.assertEqual(destination.with_suffix(".app.payloads.json").read_text(), "first")
            self.assertEqual((competing / "binary").read_text(), competing.name)
            self.assertEqual(other_manifest.read_text(), "second")

    def test_failed_rollback_keeps_previous_package_in_recovery_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination, staged = root / "installed.app", root / "prepared.app"
            for bundle in (destination, staged):
                bundle.mkdir()
                (bundle / "binary").write_text(bundle.name)
            manifest = root / "prepared.json"
            manifest.write_text("new manifest")
            sidecar = destination.with_suffix(".app.payloads.json")
            sidecar.write_text("old manifest")
            original_replace = Path.replace

            def fail_install_and_restore(source, target):
                if source == manifest or (target == destination and source != staged):
                    raise OSError("simulated filesystem failure")
                return original_replace(source, target)

            with mock.patch.object(packager, "refuse_running_output"), mock.patch.object(
                Path, "replace", fail_install_and_restore,
            ):
                with self.assertRaisesRegex(RuntimeError, "rollback failed"):
                    packager.replace_output(staged, manifest, destination)
            recovery = root / ".installed.app.sparkline-install"
            self.assertEqual((recovery / destination.name / "binary").read_text(), destination.name)
            self.assertEqual((recovery / sidecar.name).read_text(), "old manifest")

    def test_backup_cleanup_failure_reports_that_the_new_bundle_was_installed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination, staged = root / "installed.app", root / "prepared.app"
            for bundle in (destination, staged):
                bundle.mkdir()
                (bundle / "binary").write_text(bundle.name)
            manifest = root / "prepared.json"
            manifest.write_text("new manifest")
            sidecar = destination.with_suffix(".app.payloads.json")
            sidecar.write_text("old manifest")
            with mock.patch.object(packager, "refuse_running_output"), mock.patch.object(
                packager.package_output.shutil, "rmtree", side_effect=OSError("cleanup denied"),
            ):
                with self.assertRaisesRegex(RuntimeError, "Package installed"):
                    packager.replace_output(staged, manifest, destination)
            self.assertEqual((destination / "binary").read_text(), staged.name)
            self.assertEqual(sidecar.read_text(), "new manifest")
            recovery = root / ".installed.app.sparkline-install"
            self.assertEqual((recovery / sidecar.name).read_text(), "old manifest")


if __name__ == '__main__':
    unittest.main()
