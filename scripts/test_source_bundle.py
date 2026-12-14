import hashlib
import json
import os
from pathlib import Path
import runpy
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch


tool = runpy.run_path(str(Path(__file__).with_name('build-source-bundle.py')))


@unittest.skipUnless(os.name == 'posix', 'Git checkout file modes require a POSIX system')
class SourceBundleTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.source = self.root / 'source'
        self.source.mkdir()
        self.env = tool['git_environment']()
        self.commit_env = self.env | {
            'GIT_AUTHOR_NAME': 'Fixture Author',
            'GIT_AUTHOR_EMAIL': 'fixture-author@example.invalid',
            'GIT_COMMITTER_NAME': 'Fixture Committer',
            'GIT_COMMITTER_EMAIL': 'fixture-committer@example.invalid',
        }
        self.git(self.source, 'init', '--quiet', '--template=')
        self.engine = self.source / 'engine' / 'src' / 'lib.rs'
        self.engine.parent.mkdir(parents=True)
        self.engine.write_bytes(b'// Snapshot\n')
        self.manifest = self.source / 'evidence' / 'core-origin.json'
        self.manifest.parent.mkdir()
        self.manifest.write_text(json.dumps({
            'source_files': {'core/engine/src/lib.rs': hashlib.sha256(self.engine.read_bytes()).hexdigest()}
        }), encoding='utf-8')

    def git(self, cwd, *args, environment=None):
        return subprocess.check_output(['git', *args], cwd=cwd, env=environment or self.env)

    def commit(self, message):
        self.git(self.source, 'add', '--all')
        self.git(self.source, 'commit', '--quiet', '--no-gpg-sign', '-m', message,
                 environment=self.commit_env)

    def test_project_checkout_preserves_bytes_across_line_ending_settings(self):
        files = {
            '.gitattributes': (Path(__file__).resolve().parents[1] / '.gitattributes').read_bytes(),
            'BUILD_REVISION': b'767\n',
            'Cargo.lock': b'version = 4\n',
            'engine/src/lib.rs': self.engine.read_bytes(),
            'scripts/run.sh': b'#!/bin/sh\nexit 0',
            'assets/licenses/windows-mesa/LICENSE.txt': b'Original\r\n',
            'assets/icons/test.png': b'\x89PNG\r\n\x1a\n\0',
        }
        for name, data in files.items():
            path = self.source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        self.commit('Line ending fixtures')
        for mode in ('true', 'input', 'false'):
            with self.subTest(autocrlf=mode):
                clone = self.root / mode
                self.git(self.root, 'clone', '--quiet', '--template=', '-c', f'core.autocrlf={mode}',
                         str(self.source), str(clone))
                for name, data in files.items():
                    self.assertEqual((clone / name).read_bytes(), data, name)

    def test_only_selected_tree_and_technical_author_are_exported(self):
        prior = self.source / 'prior.txt'
        prior.write_bytes(b'fixture from an earlier revision')
        self.commit('Initial fixture')
        old = self.git(self.source, 'rev-parse', 'HEAD:prior.txt').decode().strip()
        prior.unlink()
        runner = self.source / 'run.sh'
        runner.write_bytes(b'#!/bin/sh\necho Fixture\n')
        runner.chmod(0o755)
        self.commit('Current fixture')
        self.engine.write_bytes(b'// Uncommitted change\n')
        runner.write_bytes(b'uncommitted modification')
        (self.source / 'untracked.txt').write_bytes(b'untracked fixture')

        output = self.root / 'local.bundle'
        with patch.dict(os.environ, {'GIT_OBJECT_DIRECTORY': str(self.root / 'invalid')}):
            receipt = tool['build_bundle'](self.source, 'HEAD', output)

        with output.open('rb') as archive:
            self.assertEqual(receipt['archive_sha256'], hashlib.file_digest(archive, 'sha256').hexdigest())
        self.assertEqual(receipt['engine_files_verified'], 1)
        clone = self.root / 'clone'
        self.git(self.root, 'clone', '--quiet', '--branch', 'main', str(output), str(clone))
        self.assertEqual(self.git(clone, 'rev-list', '--all', '--count'), b'1\n')
        self.assertEqual(self.git(clone, 'rev-parse', 'HEAD^{tree}').decode().strip(), receipt['source_tree'])
        self.assertEqual(self.git(clone, 'log', '-1', '--format=%ae'), b'snapshot@example.invalid\n')
        self.assertNotIn(old, tool['object_ids'](clone, self.env))
        self.assertFalse((clone / 'untracked.txt').exists())
        self.assertEqual((clone / runner.name).read_bytes(), b'#!/bin/sh\necho Fixture\n')
        self.assertTrue((clone / runner.name).stat().st_mode & stat.S_IXUSR)
        with self.assertRaises(FileExistsError):
            tool['build_bundle'](self.source, 'HEAD', output)
        self.assertTrue(output.is_file())

    def test_modified_snapshot_stops_export_before_delivery(self):
        self.engine.write_bytes(b'// Changed\n')
        self.commit('Changed snapshot')
        output = self.root / 'rejected.bundle'
        with self.assertRaisesRegex(ValueError, 'Engine snapshot'):
            tool['build_bundle'](self.source, 'HEAD', output)
        self.assertFalse(output.exists())

    def test_missing_and_additional_engine_files_are_rejected(self):
        extra = self.engine.with_name('extra.rs')
        extra.write_bytes(b'// Extra\n')
        self.commit('Additional file')
        extra.unlink()
        self.engine.unlink()
        self.commit('Missing file')
        for revision in ('HEAD', 'HEAD~'):
            with self.subTest(revision=revision), self.assertRaisesRegex(ValueError, 'Engine snapshot'):
                tool['build_bundle'](self.source, revision, self.root / 'rejected.bundle')

    def test_missing_or_empty_manifest_is_rejected(self):
        self.manifest.write_text('{"source_files": {}}', encoding='utf-8')
        self.commit('Empty inventory')
        self.manifest.unlink()
        self.commit('Missing inventory')
        for revision in ('HEAD', 'HEAD~'):
            with self.subTest(revision=revision), self.assertRaisesRegex(ValueError, 'Engine snapshot'):
                tool['build_bundle'](self.source, revision, self.root / 'rejected.bundle')

    def test_unsupported_tree_does_not_replace_previous_bundle(self):
        (self.source / 'link').symlink_to('missing.txt')
        self.commit('Unsupported fixture')
        output = self.root / 'local.bundle'
        output.write_bytes(b'previous archive')
        with self.assertRaisesRegex(ValueError, 'Unsupported Git tree entry'):
            tool['build_bundle'](self.source, 'HEAD', output)
        self.assertEqual(output.read_bytes(), b'previous archive')


if __name__ == '__main__':
    unittest.main()
