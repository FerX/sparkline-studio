import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


MODULE = runpy.run_path(str(Path(__file__).with_name('build-macos-dmg.py')))
write_image = MODULE['write_image']


@unittest.skipUnless(sys.platform == 'darwin', 'disk images need hdiutil')
class MacOSDiskImageTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        # The fixture is not a signed application: signature checks are replaced.
        self.enterContext(patch.dict(MODULE['ARCHIVE'], {
            'verify_local_signature': lambda _bundle: None,
            'verify_archive_attributes': lambda _bundle: None,
        }))

    def make_bundle(self):
        bundle = self.root / 'source' / 'Test.app'
        binary = bundle / 'Contents' / 'MacOS' / 'runner'
        binary.parent.mkdir(parents=True, mode=0o755)
        binary.write_bytes(b'known fixture')
        binary.chmod(0o755)
        resource = bundle / 'Contents' / 'Resources' / 'note.txt'
        resource.parent.mkdir(mode=0o755)
        resource.write_bytes(b'resource')
        bundle.with_suffix('.app.payloads.json').write_text(json.dumps({'schema': 1, 'files': {
            'Contents/MacOS/runner': hashlib.sha256(b'known fixture').hexdigest(),
            'Contents/Resources/note.txt': hashlib.sha256(b'resource').hexdigest(),
        }}))
        return bundle, binary

    def test_image_holds_the_app_the_manifest_and_the_applications_shortcut(self):
        bundle, _ = self.make_bundle()
        output = self.root / 'out' / 'Test.dmg'
        digest = write_image(bundle, output)
        self.assertEqual(hashlib.sha256(output.read_bytes()).hexdigest(), digest)
        self.assertEqual(output.with_name('Test.dmg.sha256').read_text(), f'{digest}  Test.dmg\n')
        self.assertEqual([path.name for path in output.parent.iterdir() if path.name.startswith('.')], [])
        mount = self.root / 'mount'
        mount.mkdir()
        subprocess.run(['/usr/bin/hdiutil', 'attach', '-quiet', '-nobrowse', '-readonly',
                        '-mountpoint', str(mount), str(output)], check=True)
        try:
            runner = mount / 'Test.app' / 'Contents' / 'MacOS' / 'runner'
            self.assertEqual(runner.read_bytes(), b'known fixture')
            self.assertTrue(os.access(runner, os.X_OK))
            self.assertEqual(os.readlink(mount / 'Applications'), '/Applications')
            self.assertTrue((mount / 'Test.app.payloads.json').is_file())
        finally:
            subprocess.run(['/usr/bin/hdiutil', 'detach', '-quiet', str(mount)], check=True)

    def test_changed_payload_extra_file_and_wrong_output_are_refused_without_an_image(self):
        bundle, binary = self.make_bundle()
        output = self.root / 'out' / 'Test.dmg'
        binary.write_bytes(b'changed fixture')
        with self.assertRaisesRegex(ValueError, 'digest mismatch'):
            write_image(bundle, output)
        binary.write_bytes(b'known fixture')
        extra = bundle / 'Contents' / 'extra.bin'
        extra.write_bytes(b'x')
        with self.assertRaisesRegex(ValueError, 'does not describe'):
            write_image(bundle, output)
        extra.unlink()
        with self.assertRaisesRegex(ValueError, r'\.dmg output'):
            write_image(bundle, self.root / 'out' / 'Test.zip')
        with self.assertRaisesRegex(ValueError, r'\.dmg output'):
            write_image(bundle, bundle / 'Contents' / 'inside.dmg')
        self.assertFalse(output.exists())
        self.assertFalse(output.with_name('Test.dmg.sha256').exists())

    def test_a_previous_image_survives_a_refused_rebuild(self):
        bundle, binary = self.make_bundle()
        output = self.root / 'out' / 'Test.dmg'
        first = write_image(bundle, output)
        binary.write_bytes(b'changed fixture')
        with self.assertRaises(ValueError):
            write_image(bundle, output)
        self.assertEqual(hashlib.sha256(output.read_bytes()).hexdigest(), first)


if __name__ == '__main__':
    unittest.main()
