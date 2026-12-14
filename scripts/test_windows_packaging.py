"""Product packaging refusals; does not build, launch or modify an operator app."""
import hashlib
import importlib.util
import io
import os
import stat
import struct
import tempfile
import unittest
import warnings
import zipfile
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


windows = module('windows_package', 'build-windows-app.py')
macos = module('macos_package', 'build-macos-app.py')


class PackageRefusals(unittest.TestCase):
    def test_apple_arm_name_maps_to_the_rust_license_target(self):
        for name in ['arm64', 'aarch64']:
            with mock.patch.object(macos.platform, 'machine', return_value=name):
                self.assertEqual(macos.rust_target(), 'aarch64-apple-darwin')
        with mock.patch.object(macos.platform, 'machine', return_value='x86_64'):
            self.assertEqual(macos.rust_target(), 'x86_64-apple-darwin')
        with mock.patch.object(macos.platform, 'machine', return_value='unknown'):
            with self.assertRaisesRegex(ValueError, 'Unsupported'):
                macos.rust_target()

    def test_stale_gui_cannot_be_relabelled(self):
        with tempfile.TemporaryDirectory() as temporary:
            gui = Path(temporary) / 'gui.exe'
            worker = Path(temporary) / 'worker.exe'
            pdf_worker = Path(temporary) / 'pdf.exe'
            pdf_worker.write_bytes(windows.PDF_IDENTITY.encode())
            gui.write_bytes(b'SPARKLINE_BUILD_REVISION=471\n')
            worker.write_bytes(windows.WORKER_IDENTITY.encode())
            with self.assertRaisesRegex(ValueError, 'stale'):
                windows.check_identity(gui, worker, pdf_worker, '472')
            gui.write_bytes(b'SPARKLINE_BUILD_REVISION=472\n')
            windows.check_identity(gui, worker, pdf_worker, '472')
            worker.write_bytes(b'System Python must not be substituted')
            with self.assertRaisesRegex(ValueError, 'worker identity'):
                windows.check_identity(gui, worker, pdf_worker, '472')

    def test_missing_or_changed_renderer_is_not_packaged(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            spec = {'files': {'opengl32.dll': hashlib.sha256(b'original').hexdigest()}}
            with self.assertRaises(FileNotFoundError):
                windows.check_renderer(directory, spec)
            (directory / 'opengl32.dll').write_bytes(b'original')
            windows.check_renderer(directory, spec)
            (directory / 'opengl32.dll').write_bytes(b'changed')
            with self.assertRaisesRegex(ValueError, 'integrity'):
                windows.check_renderer(directory, spec)

    def test_extra_companion_and_duplicate_gui_are_rejected(self):
        for extra in ['sparkline-mcp.exe', 'runtime/graphics/sparkline-studio.exe']:
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as temporary:
                directory = Path(temporary)
                for name in ['sparkline-studio.exe', 'runtime/sparkline-python-worker.exe', 'runtime/sparkline-pdf-worker.exe',
                             'runtime/graphics/opengl32.dll', 'runtime/graphics/libgallium_wgl.dll', extra]:
                    file = directory / name
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_bytes(b'not a PE; inventory must fail first')
                with mock.patch.object(windows.subprocess, 'check_output') as command:
                    with self.assertRaisesRegex(ValueError, 'Unexpected'):
                        windows.audit(directory, 'objdump')
                    command.assert_not_called()

    def test_pe_format_and_non_system_dependencies_are_verified(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            data = bytearray(512)
            data[:2] = b'MZ'
            struct.pack_into('<I', data, 0x3c, 128)
            data[128:132] = b'PE\0\0'
            struct.pack_into('<H', data, 132, 0x8664)
            struct.pack_into('<H', data, 152, 0x20b)
            struct.pack_into('<H', data, 220, 2)
            for name in ['sparkline-studio.exe', 'runtime/sparkline-python-worker.exe', 'runtime/sparkline-pdf-worker.exe',
                         'runtime/graphics/opengl32.dll', 'runtime/graphics/libgallium_wgl.dll']:
                file = directory / name
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(data)
            imports = 'DLL Name: kernel32.dll\nDLL Name: KERNEL32.dll\nDLL Name: kernel32.dll\n'
            icon = '010   Entry: ID: 0x000003, Value: 0x80000020\n'
            group = '018   Entry: ID: 0x00000e, Value: 0x800000f0\n'
            nested_group_id = '038     Entry: ID: 0x00000e, Value: 0x80000078\n'
            for incomplete in (imports, imports + icon + nested_group_id, imports + group):
                with mock.patch.object(windows.subprocess, 'check_output', return_value=incomplete):
                    with self.assertRaisesRegex(ValueError, 'Windows executable icon'):
                        windows.audit(directory, 'objdump')
            with mock.patch.object(windows.subprocess, 'check_output', return_value=imports + icon + group):
                result = windows.audit(directory, 'objdump')
                self.assertEqual(len(result), 5)
                self.assertEqual(list(result), sorted(result))
                self.assertEqual(result['sparkline-studio.exe'], ['KERNEL32.dll', 'kernel32.dll'])
            with mock.patch.object(windows.subprocess, 'check_output',
                                   return_value='DLL Name: missing-runtime.dll\n' + icon + group):
                with self.assertRaisesRegex(ValueError, 'Unbundled DLL'):
                    windows.audit(directory, 'objdump')
            struct.pack_into('<H', data, 220, 3)
            (directory / 'sparkline-studio.exe').write_bytes(data)
            with self.assertRaisesRegex(ValueError, 'GUI subsystem'):
                windows.audit(directory, 'objdump')
            (directory / 'sparkline-studio.exe').write_bytes(b'Wrong architecture or corrupt binary')
            with self.assertRaisesRegex(ValueError, 'Invalid PE'):
                windows.audit(directory, 'objdump')

    def test_mac_running_output_is_refused(self):
        output = Path('/private/fixture/SparkLine Studio.app')
        process = str(output.resolve() / 'Contents/MacOS/sparkline-studio-real')
        with mock.patch.object(macos.subprocess, 'check_output', return_value=process + '\n'):
            with self.assertRaisesRegex(SystemExit, 'running'):
                macos.refuse_running_output(output)
        with mock.patch.object(macos.subprocess, 'check_output', return_value='/usr/bin/other-app\n'):
            macos.refuse_running_output(output)


class WindowsArchiveTests(unittest.TestCase):
    def test_staging_dates_and_creation_order_do_not_change_zip_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            payloads = [('package.exe', b'executable', 0o755), ('metadata.json', b'metadata', 0o644)]
            archives = []
            for index, entries in enumerate((payloads, list(reversed(payloads)))):
                stage = root / f'stage-{index}'
                stage.mkdir()
                for name, data, mode in entries:
                    path = stage / name
                    path.write_bytes(data)
                    path.chmod(mode)
                    os.utime(path, (1_000_000_000 + index * 86400,) * 2)
                archive = root / f'test-{index}.zip'
                windows.write_archive(archive, stage, 'SparkLine')
                archives.append(archive.read_bytes())
                windows.verify_archive(archive, 'SparkLine',
                                       {name: hashlib.sha256(data).hexdigest() for name, data, _ in entries})
                with zipfile.ZipFile(archive) as zipped:
                    self.assertEqual(zipped.namelist(), ['SparkLine/metadata.json', 'SparkLine/package.exe'])
                    for name, _, _ in entries:
                        member = zipped.getinfo(f'SparkLine/{name}')
                        self.assertEqual(member.external_attr >> 16, (stage / name).stat().st_mode)
            self.assertEqual(archives[0], archives[1])

    def test_exact_zip_inventory_checks_the_manifest_and_each_member_type(self):
        prefix = 'SparkLine'
        manifest = 'runtime/SHA256SUMS.txt'
        payloads = [('sparkline-studio.exe', b'gui'), (manifest, b'manifest')]
        expected = {name: hashlib.sha256(data).hexdigest() for name, data in payloads}
        cases = (
            (payloads, None, None),
            (payloads[:1], None, 'missing'),
            (payloads + [('runtime/extra.dll', b'')], None, 'Unexpected'),
            (payloads + payloads[:1], None, 'duplicate'),
            (payloads[:1] + [(manifest, b'changed')], None, 'checksum mismatch'),
            (payloads, manifest, 'regular ZIP member'),
        )
        with tempfile.TemporaryDirectory() as temporary:
            archive = Path(temporary) / 'package.zip'
            for entries, symlink, error in cases:
                with self.subTest(entries=entries, symlink=symlink):
                    with zipfile.ZipFile(archive, 'w') as zipped, warnings.catch_warnings():
                        warnings.filterwarnings('ignore', message='Duplicate name:', category=UserWarning)
                        for name, contents in entries:
                            member = zipfile.ZipInfo(f'{prefix}/{name}')
                            member.create_system = 3
                            member.external_attr = (stat.S_IFLNK if name == symlink else stat.S_IFREG) << 16
                            zipped.writestr(member, contents)
                    if error:
                        with self.assertRaisesRegex(ValueError, error):
                            windows.verify_archive(archive, prefix, expected)
                    else:
                        windows.verify_archive(archive, prefix, expected)

    def test_package_restores_the_previous_zip_and_checksum_if_checksum_install_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'BUILD_REVISION').write_text('42\n')
            (root / 'Cargo.toml').write_text('[package]\nversion = "0.1.0"\n')
            gui, worker, pdf = (root / name for name in ('gui.exe', 'worker.exe', 'pdf.exe'))
            gui.write_bytes(b'SPARKLINE_BUILD_REVISION=42\n')
            worker.write_bytes(windows.WORKER_IDENTITY.encode())
            pdf.write_bytes(windows.PDF_IDENTITY.encode())
            source = {'commit': 'fixture', 'dirty': False, 'inputs': {}}
            artifacts = {name: hashlib.sha256(path.read_bytes()).hexdigest()
                         for name, path in zip(('gui', 'worker', 'pdf-worker'), (gui, worker, pdf))}
            receipt = {'source': source, 'artifacts': artifacts}
            output, sidecar = root / 'portable.zip', root / 'portable.zip.sha256'
            original_replace = Path.replace

            def deny_checksum_install(path, destination):
                if destination == sidecar and path.name == 'package.zip.sha256':
                    raise OSError('simulated checksum rename failure')
                return original_replace(path, destination)

            with (
                mock.patch.object(windows, 'ROOT', root),
                mock.patch.object(windows, 'notices'),
                mock.patch.object(windows, 'audit', return_value={}),
                mock.patch.object(windows.shutil, 'which', return_value='objdump'),
                mock.patch.object(windows.package_source, 'verify', return_value=receipt),
                mock.patch.object(windows.package_source, 'snapshot', return_value=source) as snapshot,
                redirect_stdout(io.StringIO()),
            ):
                args = (output, gui, worker, pdf, root, {'files': {}}, {})
                with mock.patch.object(Path, 'replace', deny_checksum_install):
                    with self.assertRaisesRegex(OSError, 'checksum rename'):
                        windows.package(*args)
                    self.assertFalse(output.exists())
                    self.assertFalse(sidecar.exists())
                    output.write_bytes(b'old zip')
                    sidecar.write_bytes(b'old checksum')
                    with self.assertRaisesRegex(OSError, 'checksum rename'):
                        windows.package(*args)
                self.assertEqual(output.read_bytes(), b'old zip')
                self.assertEqual(sidecar.read_bytes(), b'old checksum')
                snapshot.return_value = {**source, 'dirty': True}
                with self.assertRaisesRegex(ValueError, 'Source changed during packaging'):
                    windows.package(*args)
                self.assertEqual(output.read_bytes(), b'old zip')
                self.assertEqual(sidecar.read_bytes(), b'old checksum')
                snapshot.return_value = source
                worker.write_bytes(windows.WORKER_IDENTITY.encode() + b'changed after receipt verification')
                with self.assertRaisesRegex(ValueError, 'Staged binary checksum mismatch'):
                    windows.package(*args)
                self.assertEqual(output.read_bytes(), b'old zip')
                self.assertEqual(sidecar.read_bytes(), b'old checksum')
                worker.write_bytes(windows.WORKER_IDENTITY.encode())
                sidecar.unlink()
                sidecar.mkdir()
                with self.assertRaises(IsADirectoryError):
                    windows.package(*args)
                self.assertTrue(sidecar.is_dir())
                self.assertEqual(output.read_bytes(), b'old zip')
                sidecar.rmdir()
                windows.package(*args)
                checksum = hashlib.sha256(output.read_bytes()).hexdigest()
                self.assertEqual(sidecar.read_text(), f'{checksum}  {output.name}\n')
                with zipfile.ZipFile(output) as archive:
                    self.assertIsNone(archive.testzip())
                self.assertFalse((root / '.portable.zip.sparkline-install').exists())


if __name__ == '__main__':
    unittest.main()
