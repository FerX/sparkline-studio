import hashlib
import json
from pathlib import Path
import runpy
import struct
import sys
import tempfile
import unittest
import zlib
from unittest.mock import Mock, patch


tool = runpy.run_path(str(Path(__file__).with_name('measure-native-preview.py')))
PLAN = {'plan_id': 'fixture', 'moves': 277}
CLOSED = {'preview_open': False, 'preview_preparation': None, 'preview': PLAN, 'revision': 9,
          'preview_lifecycle': {'last_closed_transition': None}}
TICKET = {'generation': '0' * 32 + '-' + '1' * 8 + '-' + '2' * 16, 'request_id': 'current'}
OPEN = CLOSED | {'preview_open': True}


def png(rows=b'\0abcd', width=1, height=1, compressed=None):
    def chunk(name, data):
        return struct.pack('>I', len(data)) + name + data + struct.pack('>I', zlib.crc32(name + data))

    data = zlib.compress(rows) if compressed is None else compressed
    header = struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0)
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', data[:1])
            + chunk(b'IDAT', data[1:]) + chunk(b'IEND', b''))


def publish(directory, data, **changes):
    name = 'native-capture-' + TICKET['generation'] + '.png'
    (directory / name).write_bytes(data)
    artifact = {'image': name, 'sha256': hashlib.sha256(data).hexdigest()}
    capture = TICKET | artifact | {
        'capture_format': 1, 'phase': 'complete', 'native_preview': True,
        'viewport': 'child', 'retained': [artifact], 'width': 1, 'height': 1,
    } | changes
    (directory / 'native-frame.json').write_text(json.dumps(capture))
    return capture


class PreviewMeasurementTests(unittest.TestCase):
    def test_partial_report_replaces_old_timing_and_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / 'native-preview-timing.json'
            output.write_text('{"rendered_capture_upper_bound_ms": 20}')
            report = {'capture_error': 'No frame', 'rendered_capture_upper_bound_ms': None}
            main = tool['main']
            with patch.dict(main.__globals__, measure=Mock(return_value=report)), \
                    patch.object(sys, 'argv', ['measure-native-preview.py', '--directory', scratch]), \
                    patch('sys.stdout'), patch('sys.stderr'), self.assertRaises(SystemExit) as result:
                main()
            self.assertEqual(result.exception.code, 2)
            self.assertEqual(json.loads(output.read_text()), report)

    def test_wrong_ticket_replaces_previous_success_with_error(self):
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / 'native-preview-timing.json'
            output.write_text('{"rendered_capture_upper_bound_ms": 20}')
            bridge = Mock()
            bridge.request.side_effect = [
                CLOSED, OPEN, OPEN | {'request_id': 'other', 'capture': TICKET},
            ]
            main = tool['main']
            with patch.dict(main.__globals__, DiagnosticBridge=Mock(return_value=bridge)), \
                    patch.object(sys, 'argv', ['measure-native-preview.py', '--directory', scratch]), \
                    patch('sys.stderr'), self.assertRaises(SystemExit) as result:
                main()
            self.assertEqual(result.exception.code, 1)
            self.assertEqual(json.loads(output.read_text()),
                             {'error': 'Missing capture ticket for this request'})

    def test_cached_plan_in_italian_and_unavailable_capture_keep_opening_time(self):
        bridge = Mock()
        bridge.request.side_effect = [
            CLOSED,
            OPEN | {'notice': 'Piano pronto'},
            OPEN | {'request_id': 'current', 'capture': TICKET | {'phase': 'waiting'}},
            OPEN | {'capture': TICKET | {'phase': 'failed', 'error': 'No frame'}},
        ]
        report = tool['measure'](bridge)
        self.assertEqual(report['previous_plan_id'], PLAN['plan_id'])
        self.assertEqual(report['plan'], PLAN)
        self.assertTrue(report['plan_ready_on_reply'])
        self.assertLessEqual(report['preview_reply_upper_bound_ms'], report['adopted_upper_bound_ms'])
        self.assertIsNone(report['rendered_capture_upper_bound_ms'])
        self.assertEqual(report['capture_error'], 'No frame')

    def test_complete_capture_requires_matching_native_artifact(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            capture = publish(directory, png())
            image = directory / capture['image']
            bridge = Mock(directory=directory)
            bridge.request.side_effect = [CLOSED, CLOSED, OPEN, OPEN | {
                'request_id': 'current', 'capture': capture,
            }]
            report = tool['measure'](bridge)
            self.assertFalse(report['plan_ready_on_reply'])
            self.assertLess(report['preview_reply_upper_bound_ms'], report['adopted_upper_bound_ms'])
            self.assertEqual(report['frame_bytes'], image.stat().st_size)
            self.assertIsNotNone(report['rendered_capture_upper_bound_ms'])

            verify = tool['verified_capture']
            for changes, error in [
                ({'native_preview': False}, 'native Preview'),
                ({'width': 2}, 'dimensions'),
                ({'sha256': 'wrong', 'retained': [{'image': image.name, 'sha256': 'wrong'}]}, 'SHA-256'),
                ({'generation': '../outside'}, 'generation'),
                ({'image': 'native-frame.png'}, 'artifact name'),
                ({'capture_format': 2}, 'receipt'),
                ({'phase': 'waiting'}, 'receipt'),
                ({'viewport': ''}, 'receipt'),
                ({'retained': []}, 'receipt'),
                ({'retained': [{'image': image.name, 'sha256': 'wrong'}]}, 'receipt'),
                ({'width': True}, 'dimensions'),
                ({'height': 16385}, 'dimensions'),
                ({'width': 8000, 'height': 4001}, 'dimensions'),
            ]:
                with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, error):
                    verify(directory, capture | changes)

    def test_pending_request_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            command = directory / 'command.json'
            command.write_text('{"command":"status","request_id":"other"}')
            bridge = tool['DiagnosticBridge'](directory)
            deadline = tool['time'].monotonic() + 5
            with self.assertRaisesRegex(ValueError, 'request is pending'):
                bridge.request('preview', deadline)
            self.assertEqual(command.read_text(), '{"command":"status","request_id":"other"}')

    def test_receipt_must_be_current_regular_and_complete(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            capture = publish(directory, png())
            receipt = directory / 'native-frame.json'
            verify = tool['verified_capture']
            for record in (dict(capture, request_id='other'), dict(capture, viewport='other')):
                receipt.write_text(json.dumps(record))
                with self.assertRaisesRegex(ValueError, 'Published'):
                    verify(directory, capture)
            receipt.unlink()
            with self.assertRaisesRegex(ValueError, 'regular'):
                verify(directory, capture)
            publish(directory, png())
            for path in (receipt, directory / capture['image']):
                target = path.rename(directory / 'copy')
                path.symlink_to(target)
                with self.assertRaisesRegex(ValueError, 'regular'):
                    verify(directory, capture)
                path.unlink()
                target.rename(path)

    def test_truncation_or_corruption_even_with_recomputed_hash(self):
        good = png()
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            for data in (good[:24], good[:-1], good[:-1] + b'x', good + b'extra',
                         png(b'\x05abcd'), png(b'\0abc'), png(b'\0abcde'),
                         png(compressed=b'invalid'), png(compressed=zlib.compress(b'\0abcd')[:-1]),
                         png(compressed=zlib.compress(b'\0abcd') * 2)):
                with self.subTest(length=len(data)), self.assertRaises(ValueError):
                    tool['verified_capture'](directory, publish(directory, data))

    def test_row_filters_across_decompression_blocks(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            for last, valid in ((4, True), (5, False)):
                rows = (b'\0' + b'x' * 4096) * 32 + bytes([last]) + b'y' * 4096
                data = png(rows, 1024, 33)
                capture = publish(directory, data, width=1024, height=33)
                if valid:
                    self.assertEqual(tool['verified_capture'](directory, capture), len(data))
                else:
                    with self.assertRaisesRegex(ValueError, 'filter'):
                        tool['verified_capture'](directory, capture)

    def test_changed_document_plan_window_or_ticket_rejects_late_frame(self):
        pending = OPEN | {'request_id': 'current', 'capture': TICKET | {'phase': 'waiting'}}
        for changes in ({'revision': 10}, {'preview_open': False},
                        {'preview_lifecycle': {'last_closed_transition': 2}},
                        {'preview': PLAN | {'moves': 278}}, {'preview': PLAN | {'plan_id': 'other'}},
                        {'capture': TICKET | {'generation': 'other'}},
                        {'capture': TICKET | {'request_id': 'stale'}}):
            bridge = Mock()
            bridge.request.side_effect = [CLOSED, OPEN, pending, pending | changes]
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                tool['measure'](bridge)
