import hashlib
import json
import os
from pathlib import Path
import runpy
import stat
import tempfile
import unittest
from unittest.mock import patch
import zipfile


write_archive = runpy.run_path(str(Path(__file__).with_name('archive-macos-app.py')))['write_archive']


class MacOSArchiveTests(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory())
        self.root = Path(scratch)
        self.enterContext(patch.dict(write_archive.__globals__, {
            'verify_local_signature': lambda _bundle: None,
            'verify_archive_attributes': lambda _bundle: None,
        }))

    def make_bundle(self, parent, modified):
        bundle = parent / 'Test.app'
        binary = bundle / 'Contents' / 'MacOS' / 'runner'
        binary.parent.mkdir(parents=True, mode=0o755)
        binary.write_bytes(b'known fixture')
        binary.chmod(0o755)
        os.utime(binary, (modified, modified))
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        bundle.with_suffix('.app.payloads.json').write_text(json.dumps({
            'schema': 1, 'files': {'Contents/MacOS/runner': digest},
        }))
        return bundle, binary

    def test_different_source_dates_produce_the_same_archive_with_executable_mode(self):
        first, _ = self.make_bundle(self.root / 'first', 1_000_000_000)
        second, _ = self.make_bundle(self.root / 'longer-second', 1_500_000_000)
        output_a = self.root / 'a.zip'
        output_b = self.root / 'b.zip'
        write_archive(first, output_a)
        write_archive(second, output_b)
        self.assertEqual(output_a.read_bytes(), output_b.read_bytes())
        with zipfile.ZipFile(output_a) as archive:
            self.assertEqual(archive.getinfo('Test.app/Contents/MacOS/runner').external_attr >> 16,
                             stat.S_IFREG | 0o755)
            self.assertIn('Test.app.payloads.json', archive.namelist())

    def test_disagreeing_digest_keeps_the_previous_archive(self):
        bundle, binary = self.make_bundle(self.root, 1_000_000_000)
        binary.write_bytes(b'changed fixture')
        output = self.root / 'review.zip'
        output.write_bytes(b'previous archive')
        with self.assertRaisesRegex(ValueError, 'Payload digest mismatch'):
            write_archive(bundle, output)
        self.assertEqual(output.read_bytes(), b'previous archive')

    def test_bundle_symlink_is_rejected(self):
        bundle, binary = self.make_bundle(self.root, 1_000_000_000)
        (binary.parent / 'alias').symlink_to(binary.name)
        with self.assertRaisesRegex(ValueError, 'Unsupported bundle entry'):
            write_archive(bundle, self.root / 'review.zip')

    def test_payload_larger_than_a_chunk_is_archived_without_reading_it_whole(self):
        bundle, binary = self.make_bundle(self.root, 1_000_000_000)
        contents = b'a' * (1024 * 1024) + b'last block'
        binary.write_bytes(contents)
        bundle.with_suffix('.app.payloads.json').write_text(json.dumps({
            'schema': 1, 'files': {'Contents/MacOS/runner': hashlib.sha256(contents).hexdigest()},
        }))
        output = self.root / 'review.zip'
        read_bytes = Path.read_bytes

        def refuse_full_payload(path):
            if path == binary:
                raise AssertionError('Read the payload in blocks')
            return read_bytes(path)

        with patch.object(Path, 'read_bytes', refuse_full_payload):
            write_archive(bundle, output)
        with zipfile.ZipFile(output) as archive:
            self.assertEqual(archive.read('Test.app/Contents/MacOS/runner'), contents)

    def test_crc_valid_extra_member_does_not_replace_the_previous_archive(self):
        bundle, _ = self.make_bundle(self.root, 1_000_000_000)
        output = self.root / 'review.zip'
        output.write_bytes(b'previous archive')
        verify_archive = write_archive.__globals__['verify_archive']

        def verify_with_extra_member(path, expected):
            with zipfile.ZipFile(path, 'a') as archive:
                archive.writestr('unexpected.txt', b'valid CRC')
            with zipfile.ZipFile(path) as archive:
                self.assertIsNone(archive.testzip())
            verify_archive(path, expected)

        with patch.dict(write_archive.__globals__, {'verify_archive': verify_with_extra_member}):
            with self.assertRaisesRegex(ValueError, 'expected inventory'):
                write_archive(bundle, output)
        self.assertEqual(output.read_bytes(), b'previous archive')


if __name__ == '__main__':
    unittest.main()
