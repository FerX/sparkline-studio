"""Negative controls for the offline, independent geometry measurement."""
import hashlib
from pathlib import Path
import runpy
import tempfile
import unittest

reference = runpy.run_path(str(Path(__file__).resolve().parents[1]/'tests/lightburn_reference.py'))


class LightBurnReferenceTests(unittest.TestCase):
    def test_missing_and_modified_inputs_are_not_measured(self):
        with tempfile.TemporaryDirectory() as root:
            sample = Path(root)/'sample.lbrn'
            digest = hashlib.sha256(b'known').hexdigest()
            with self.assertRaises(ValueError):
                reference['checked_sample'](sample, digest)
            sample.write_bytes(b'known')
            self.assertEqual(reference['checked_sample'](sample, digest), b'known')
            sample.write_bytes(b'other')
            with self.assertRaises(ValueError):
                reference['checked_sample'](sample, digest)

    def test_bounds_are_finite_ordered_and_complete(self):
        compare = reference['compare']
        first = (0, 0, 15, 2)
        second = (0, 0, 3, 4)
        boxes = [first, second]
        self.assertEqual(compare(boxes, boxes), 0)
        for actual in [[], [first], boxes[::-1], [first, second[:3]], [first, second, first],
                       [first, (0, 0, 3, 4.00000000001)], [first, (0, 0, 3, float('nan'))]]:
            with self.subTest(actual=actual), self.assertRaises(ValueError):
                compare(boxes, actual)

    def test_error_or_empty_output_does_not_count_as_expected_rejection(self):
        check = reference['check_rejection']
        output = ('native fixture: objects=0, issues={UnsupportedContent: 1}\n'
                  'No supported artwork decoded\ntest result: FAILED. 0 passed; 1 failed')
        check('Testo senza contorno', 101, output)
        for status, code, message in [('Testo senza contorno', 0, output),
                                      ('Testo senza contorno', 101, 'unrelated panic'),
                                      ('Testo senza contorno', 101, output+'\nnative proposal:'),
                                      ('Gruppo vuoto', 101, output),
                                      ('Cubica senza maniglie', 101, output)]:
            with self.subTest(status=status), self.assertRaises(ValueError):
                check(status, code, message)

    def test_curve_uses_interior_extremum_and_forward_definition(self):
        xml = b'''<LightBurnProject>
            <Shape Type="Path" VertID="1" PrimID="2"><XForm>1 0 0 1 4 5</XForm></Shape>
            <Shape Type="Path" VertID="1" PrimID="2">
                <XForm>1 0 0 1 0 0</XForm>
                <VertList>V0 0c0x0c0y4SV5 0c1x5c1y4</VertList>
                <PrimList>B0 1</PrimList>
            </Shape></LightBurnProject>'''
        self.assertEqual(reference['reference_bounds'](xml), [(4, 0, 9, 3), (0, 5, 5, 8)])

    def test_group_transform_and_mirror_apply_once_to_backup(self):
        xml = b'''<LightBurnProject MirrorX="True" MirrorY="True">
            <Shape Type="Group"><XForm>0 1 -1 0 20 30</XForm>
             <Children><Shape Type="Text"><XForm>1 0 0 1 80 90</XForm>
              <BackupPath Type="Rect" W="8" H="2"><XForm>1 0 0 1 0 0</XForm></BackupPath>
             </Shape></Children>
            </Shape>
            <Shape Type="Ellipse" Rx="1" Ry="1"><XForm>1 0 0 1 25 36</XForm></Shape>
            </LightBurnProject>'''
        self.assertEqual(reference['reference_bounds'](xml), [(5, 0, 7, 8), (0, 9, 2, 11)])
