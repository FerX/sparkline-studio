import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import verify_upgrade as upgrade
import verify_workers


class UpgradeChecks(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.binary = self.root / 'sparkline-studio'
        self.example = self.root / 'rosone.spark'
        runs = [dict(view=view, ordinal=i, pixels=[1920, 1080], rgba_bytes=8294400, render_ms=i * 0.1)
                for view in ('whole_page', 'zoom_2x') for i in range(3)]
        self.data = dict(plan_bytes_unchanged=True, cancelled=False, motions=10, plan_id='a' * 64, runs=runs)

    def finish_preview(self, *args):
        (self.root / 'preview.json').write_text(json.dumps(self.data))
        for view in ('whole_page', 'zoom_2x'):
            (self.root / f'preview-{view}.png').write_bytes(view.encode())
        return subprocess.CompletedProcess([], 0)

    @patch('verify_upgrade.platform.system', return_value='Linux')
    def test_linux_rejects_mixed_applications_and_workers_before_launch(self, _):
        arm = 'aarch64-unknown-linux-gnu'
        intel = 'x86_64-unknown-linux-gnu'
        def header(cpu):
            return b'\x7fELF\x02\x01' + bytes(12) + cpu.to_bytes(2, 'little')

        apps = [self.root / version / 'sparkline-studio' for version in ('764', '767')]
        for app in apps:
            app.parent.mkdir()
            app.write_bytes(header(183))
            for path, _ in verify_workers.workers(app).values():
                path.write_bytes(header(183))
        self.assertEqual(upgrade.check_targets(apps, None), arm)
        with patch.object(upgrade, 'execute') as launch:
            with self.assertRaisesRegex(ValueError, 'application target'):
                upgrade.verify(*apps, 767, self.root, intel)
            apps[1].write_bytes(header(62))
            with self.assertRaisesRegex(ValueError, 'application target'):
                upgrade.verify(*apps, 767, self.root)
            apps[1].write_bytes(header(183))
            worker = verify_workers.workers(apps[1])['pdf'][0]
            worker.write_bytes(header(62))
            with self.assertRaisesRegex(ValueError, 'worker target'):
                upgrade.verify(*apps, 767, self.root)
            worker.write_bytes(header(3))
            with self.assertRaisesRegex(ValueError, 'ELF'):
                upgrade.verify(*apps, 767, self.root)
            launch.assert_not_called()

    @patch('verify_upgrade.platform.system', return_value='Darwin')
    @patch('verify_upgrade.subprocess.check_output')
    def test_mac_target_comes_from_all_mach_o_files(self, lipo, _):
        self.binary.touch()
        for path, _ in verify_workers.workers(self.binary).values():
            path.touch()
        lipo.return_value = 'x86_64\n'
        self.assertEqual(upgrade.check_targets([self.binary], None), 'x86_64-apple-darwin')
        self.assertEqual(lipo.call_count, 4)
        lipo.side_effect = ['arm64', 'arm64', 'arm64', 'x86_64', 'arm64 x86_64']
        with self.assertRaisesRegex(ValueError, 'worker target'):
            upgrade.check_targets([self.binary], 'aarch64-apple-darwin')
        with self.assertRaisesRegex(ValueError, 'single supported'):
            upgrade.binary_target(self.binary, True)

    @patch('verify_upgrade.platform.system', return_value='Windows')
    def test_windows_uses_gui_subsystem_only_for_studio(self, _):
        app = self.binary.with_suffix('.exe')
        header = (b'MZ' + bytes(58) + (64).to_bytes(4, 'little') + b'PE\0\0\x64\x86'
                  + bytes(18) + b'\x0b\x02' + bytes(66))
        app.write_bytes(header + b'\x02\0')
        (self.root / 'runtime').mkdir()
        for path, _ in verify_workers.workers(app).values():
            path.write_bytes(header + b'\x03\0')
        self.assertEqual(upgrade.check_targets([app], None), 'x86_64-pc-windows-gnu')
        app.write_bytes(header + b'\x03\0')
        with self.assertRaisesRegex(ValueError, 'GUI subsystem'):
            upgrade.check_targets([app], None)

    def test_localized_examples_cannot_share_the_same_file(self):
        self.example.write_bytes(b'Italian')
        other = self.root / 'rosette.spark'
        other.write_bytes(b'English')
        reference = {p.name: {'sha256': upgrade.digest(p)} for p in (self.example, other)}
        upgrade.check_input(other, reference)
        other.write_bytes(self.example.read_bytes())
        with self.assertRaisesRegex(ValueError, 'rosette.spark'):
            upgrade.check_input(other, reference)
        other.unlink()
        other.symlink_to(self.example)
        with self.assertRaisesRegex(ValueError, 'rosette.spark'):
            upgrade.check_input(other, reference)

    def test_common_regressions_and_rollback_only_failures_are_distinct(self):
        project = self.example
        checksum = '1' * 64
        valid = dict(plan_id='2' * 64, motions=11474, png_sha256={'whole_page': 'a' * 64, 'zoom_2x': 'b' * 64})
        reference = {project.name: dict(sha256=checksum, **valid)}
        upgrade.check_observations(project, checksum, [valid] * 3, reference)
        for change in (dict(motions=1), dict(plan_id='3' * 64), dict(unassigned=True),
                       dict(png_sha256={'whole_page': 'b' * 64, 'zoom_2x': 'a' * 64})):
            wrong = valid | change
            with self.subTest(change=change):
                with self.assertRaisesRegex(ValueError, 'reviewed beta'):
                    upgrade.check_observations(project, checksum, [wrong] * 3, reference)
                with self.assertRaisesRegex(ValueError, 'rollback'):
                    upgrade.check_observations(project, checksum, [valid, valid, wrong], reference)

    @patch('verify_upgrade.execute')
    def test_completed_projection_is_distinct_from_changed_plan(self, run):
        run.side_effect = self.finish_preview
        observed = upgrade.preview(self.binary, self.example, self.root)
        self.assertIs(observed['cancelled'], False)
        self.assertEqual(observed['png_sha256'], {
            view: upgrade.digest(self.root / f'preview-{view}.png') for view in ('whole_page', 'zoom_2x')})
        with self.assertRaisesRegex(ValueError, 'new preview'):
            upgrade.preview(self.binary, self.example, self.root)
        run.assert_called_once()
        valid = self.data
        for invalid in [dict(motions=0), dict(motions=True), dict(motions=1.5),
                        dict(plan_bytes_unchanged=False), dict(cancelled='false'), dict(plan_id='x' * 64)]:
            for path in self.root.iterdir():
                path.unlink()
            self.data = valid | invalid
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, 'Invalid or changed'):
                upgrade.preview(self.binary, self.example, self.root)

    @patch('verify_upgrade.execute')
    def test_preview_requires_both_fresh_views_and_no_other_output(self, run):
        zoom = self.root / 'preview-zoom_2x.png'
        zoom.touch()
        with self.assertRaisesRegex(ValueError, 'new preview'):
            upgrade.preview(self.binary, self.example, self.root)
        run.assert_not_called()
        zoom.unlink()
        for change in ('missing', 'link', 'extra'):
            def finish(*args):
                result = self.finish_preview()
                if change == 'extra':
                    (self.root / 'other.png').touch()
                else:
                    zoom.unlink()
                    if change == 'link':
                        zoom.symlink_to(self.root / 'preview-whole_page.png')
                return result
            run.side_effect = finish
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, 'preview output'):
                upgrade.preview(self.binary, self.example, self.root)
            for path in self.root.iterdir():
                path.unlink()

    @patch('verify_upgrade.execute')
    def test_preview_requires_six_ordered_full_size_renderings(self, run):
        run.side_effect = self.finish_preview
        runs = self.data['runs']
        changes = [dict(view='zoom_2x'), dict(ordinal=False), dict(pixels=[1920, 1079]),
                   dict(rgba_bytes=8294400.0), dict(render_ms=-1), dict(render_ms=float('nan')),
                   dict(render_ms=float('inf')), dict(render_ms=True)]
        modified = [[runs[0] | change, *runs[1:]] for change in changes]
        for invalid in [runs[:-1], runs[::-1], runs * 2, *modified]:
            self.data['runs'] = invalid
            with self.subTest(runs=invalid), self.assertRaisesRegex(ValueError, 'render'):
                upgrade.preview(self.binary, self.example, self.root)
            for path in self.root.iterdir():
                path.unlink()

    @patch('verify_upgrade.execute')
    def test_rejection_must_be_specific_and_produce_no_plan(self, run):
        fixture = self.root / 'tg06-paths-current.spark'
        run.return_value = subprocess.CompletedProcess([], 1, stderr='Cannot open project')
        with self.assertRaises(ValueError):
            upgrade.preview(self.binary, fixture, self.root)
        run.return_value.stderr = 'Assign a processing layer to all visible unassigned artwork'
        self.assertEqual(upgrade.preview(self.binary, fixture, self.root), {'unassigned': True})
        def unexpected_view(*args):
            (self.root / 'preview-whole_page.png').touch()
            return run.return_value
        run.side_effect = unexpected_view
        with self.assertRaisesRegex(ValueError, 'Unassigned'):
            upgrade.preview(self.binary, fixture, self.root)
        (self.root / 'preview-whole_page.png').unlink()
        (self.root / 'preview.json').write_text('{}')
        with self.assertRaises(ValueError):
            upgrade.preview(self.binary, fixture, self.root)

    @patch('verify_upgrade.execute')
    def test_version_needs_an_exact_revision(self, run):
        run.return_value = subprocess.CompletedProcess([], 0, stdout='SPARKLINE_BUILD_REVISION=7660')
        with self.assertRaisesRegex(ValueError, 'identity'):
            upgrade.identity(self.binary, 766, self.root)
        with self.assertRaises(ValueError):
            upgrade.verify(self.binary, self.binary, 766, self.root)

    @patch('verify_upgrade.execute')
    def test_conflicting_versions_and_worker_suffixes_are_not_accepted(self, run):
        self.binary.touch()
        banner = 'SparkLine Studio 0.1.0 (build 767)'
        marker = banner + '\nSPARKLINE_BUILD_REVISION=767'
        run.return_value = subprocess.CompletedProcess([], 0, stdout=marker.replace('(build 767)', '(build 764)'))
        with self.assertRaisesRegex(ValueError, 'studio'):
            upgrade.identity(self.binary, 767, self.root)
        run.return_value = subprocess.CompletedProcess([], 0, stdout=marker + '\nSPARKLINE_BUILD_REVISION=764')
        with self.assertRaisesRegex(ValueError, 'studio'):
            upgrade.identity(self.binary, 767, self.root)
        run.side_effect = [subprocess.CompletedProcess([], 0, stdout=marker),
                           subprocess.CompletedProcess([], 0, stdout='SparkLine Python worker protocol1 other')]
        with self.assertRaisesRegex(ValueError, 'python'):
            upgrade.identity(self.binary, 767, self.root)
        other = self.root / 'same-build'
        os.link(self.binary, other)
        with self.assertRaisesRegex(ValueError, 'independent'):
            upgrade.verify(self.binary, other, 767, self.root)

    @patch('verify_workers.platform.system', return_value='Windows')
    def test_windows_workers_are_in_the_runtime_folder(self, _):
        paths = verify_workers.workers(self.binary.with_suffix('.exe'))
        self.assertEqual(set(paths), {'pdf', 'python'})
        for name, (path, _) in paths.items():
            self.assertEqual(path, self.root / 'runtime' / f'sparkline-{name}-worker.exe')

    @patch('verify_workers.subprocess.run')
    def test_worker_must_answer_beyond_its_version_and_reject_bad_sequences(self, run):
        call = b'{"kind":"call","sequence":0,"request":{"method":"read_scene"}}\n'
        complete = b'{"kind":"complete"}\n'
        valid = subprocess.CompletedProcess([], 0, stdout=call + complete)
        for reply in [b'', complete, call + complete[:-1], call + complete * 2,
                      call.replace(b':0', b':false') + complete]:
            run.return_value = subprocess.CompletedProcess([], 0, stdout=reply)
            with self.subTest(reply=reply), self.assertRaises(ValueError):
                verify_workers.python_check(self.binary, self.root)
        run.side_effect = [valid, valid]
        with self.assertRaisesRegex(ValueError, 'exit'):
            verify_workers.python_check(self.binary, self.root)
        run.side_effect = [valid, subprocess.CompletedProcess(
            [], 1, stdout=call + b'{"kind":"error","message":"unrelated"}\n')]
        with self.assertRaisesRegex(ValueError, 'sequence'):
            verify_workers.python_check(self.binary, self.root)

    @patch('verify_workers.platform.system', return_value='Linux')
    @patch('verify_workers.python_boundaries', return_value={'completed_calls': 1024})
    @patch('verify_workers.pdf_check')
    @patch('verify_workers.python_check', side_effect=lambda *args: {})
    def test_python_boundary_applies_only_since_revision_767(self, _, pdf, boundary, system):
        for revision in (764, 766, 767, 764, 768):
            report = verify_workers.exercise(self.binary, self.root, revision)
            self.assertEqual(report['python'].get('completed_calls'), 1024 if revision >= 767 else None)
        self.assertEqual(boundary.call_count, 2)

    @patch('verify_workers.subprocess.run')
    def test_python_boundary_rejects_repeated_missing_and_excess_calls(self, run):
        calls = [b'{"kind":"call","sequence":%d,"request":{"method":"read_scene"}}\n' % i
                 for i in range(1025)]
        complete = b'{"kind":"complete"}\n'
        valid = b''.join(calls[:1024])
        for output in (valid + complete[:-1], valid + complete * 2,
                       b''.join(calls[:1023]) + complete, valid + calls[1024] + complete,
                       valid.replace(calls[1023], calls[1022]) + complete):
            run.return_value = subprocess.CompletedProcess([], 0, stdout=output)
            with self.assertRaisesRegex(ValueError, '1024 reads'):
                verify_workers.python_boundaries(self.binary, self.root)
        for output in (valid + complete, valid + b'{"kind":"error","message":"unrelated"}\n'):
            run.side_effect = [subprocess.CompletedProcess([], 0, stdout=valid + complete),
                               subprocess.CompletedProcess([], 1, stdout=output)]
            with self.assertRaisesRegex(ValueError, '1025 reads'):
                verify_workers.python_boundaries(self.binary, self.root)

    @patch('verify_workers.lines')
    def test_python_boundary_distinguishes_null_from_invalid_replies(self, lines):
        calls = [dict(kind='call', sequence=i, request=dict(method='read_scene')) for i in range(1024)]
        complete = dict(kind='complete')
        null = [calls[0], complete]
        invalid = [calls[0], dict(kind='error', message='Invalid call response')]
        responses = [[*calls, complete],
                     [*calls, dict(kind='error', message='Script host-call resource limit exceeded')],
                     null, invalid, invalid, invalid]
        lines.side_effect = responses
        verify_workers.python_boundaries(self.binary, self.root)
        self.assertEqual([call.args[-1] for call in lines.call_args_list[2:]],
                         [dict(sequence=0, result=None), dict(sequence=0), dict(sequence=0, error=False),
                          dict(sequence=0, result=None, error='refused')])
        for i in range(2, 6):
            lines.side_effect = [*responses[:i], invalid if i == 2 else null]
            with self.subTest(index=i), self.assertRaisesRegex(ValueError, 'Python'):
                verify_workers.python_boundaries(self.binary, self.root)

    def test_pdf_requires_correct_source_progress_orientation_and_closure(self):
        progress = [dict(kind='progress', version=2, completed=i, total=1) for i in [0, 1]]
        ops = [{'M': [6.35, 22.225]}, {'L': [19.05, 22.225]},
               {'L': [19.05, 15.875]}, {'L': [6.35, 15.875]}, 'Z']
        page = dict(index=0, size_mm=[50.8, 25.4], issues=[], groups=[], text_glyphs=0,
                    invisible_text_glyphs=0, objects=[dict(kind='path', ops=ops)])
        report = dict(kind='report', version=2, source_sha256='a' * 64, decoded_pixels=0, pages=[page])
        verify_workers.pdf_report([*progress, report], 'a' * 64)
        for frames in [progress[::-1] + [report], [*progress, report, report],
                       [*progress, dict(report, source_sha256='b' * 64)],
                       [*progress, dict(report, pages=[dict(page, issues=['partial'])])]]:
            with self.assertRaises(ValueError):
                verify_workers.pdf_report(frames, 'a' * 64)
        for changed in [ops[:-1], [{'M': [6.35, 3.175]}, *ops[1:]], [{'L': [6.35, 22.225]}, *ops[1:]]]:
            page['objects'][0]['ops'] = changed
            with self.assertRaises(ValueError):
                verify_workers.pdf_report([*progress, report], 'a' * 64)
