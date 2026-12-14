"""Offline geometry comparison for the pinned 766 samples, not a general XML reader."""
import argparse
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
SUITE = 'lbrn_import::tests::local_native_file_probe'
TOLERANCE_MM = 1e-12
COUNTS = {'Completo': 9, 'Parziale': 17, 'Testo senza contorno': 3,
          'Gruppo vuoto': 1, 'Cubica senza maniglie': 1}


def checked_sample(path, digest):
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 4 * 1024 * 1024:
        raise ValueError(f'Expected a regular pinned sample: {path.name}')
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f'Unexpected SHA-256: {path.name}')
    return data


def cubic_extrema(a, b, c, d):
    """Interior extrema of one component, with the derivative divided by three."""
    x = d - 3*c + 3*b - a
    y = 2*(a - 2*b + c)
    z = b - a
    if x == 0:
        roots = [-z/y] if y else []
    elif y*y >= 4*x*z:
        h = -0.5 * (y + math.copysign(math.sqrt(y*y - 4*x*z), y))
        roots = [h/x, z/h] if h else []
    else:
        roots = []
    for t in roots:
        if 0 < t < 1:
            u = 1 - t
            yield a*u**3 + 3*b*t*u*u + 3*c*t*t*u + d*t**3


def path_bounds(vertices, primitives, transform):
    points = []
    for raw in vertices.split('V')[1:]:
        xy, *fields = re.split(r'c([01][xy])', raw.rstrip('S '))
        handles = dict(zip(fields[::2], fields[1::2], strict=True))
        point = transform(*map(float, xy.split()))

        def control(n):
            if n+'y' in handles:
                return transform(float(handles[n+'x']), float(handles[n+'y']))
            return point

        points.append((point, control('0'), control('1')))
    if primitives in ('LineOpen', 'LineClosed'):
        coords = list(zip(*(p[0] for p in points)))
        return tuple(min(axis) for axis in coords) + tuple(max(axis) for axis in coords)
    axes = [[], []]
    segments = re.findall(r'([LB])(\d+) (\d+)', primitives)
    if ''.join(f'{op}{i} {j}' for op, i, j in segments) != primitives:
        raise ValueError('Unexpected primitive syntax in pinned sample')
    for kind, i, j in segments:
        a, b, _ = points[int(i)]
        d, _, c = points[int(j)]
        for index, values in enumerate(axes):
            values.extend((a[index], d[index]))
            if kind == 'B':
                values.extend(cubic_extrema(a[index], b[index], c[index], d[index]))
    return min(axes[0]), min(axes[1]), max(axes[0]), max(axes[1])


def reference_bounds(xml):
    root = ET.fromstring(xml)
    sx = -1 if root.get('MirrorX') == 'True' else 1
    sy = 1 if root.get('MirrorY') == 'True' else -1
    shared = {(key, node.get(key+'ID')): node.findtext(key+'List')
              for node in root.iter() for key in ('Vert', 'Prim')
              if node.get(key+'ID') and node.findtext(key+'List')}
    bounds = []

    def walk(parent, outer):
        for shape in parent.findall('Shape'):
            if shape.get('Type') == 'Text':
                shape = shape.find('BackupPath')
                if shape is None:
                    continue
            kind = shape.get('Type')
            a, b, c, d, x, y = map(float, shape.findtext('XForm').split())

            def transform(u, v):
                return outer(x + a*u + c*v, y + b*u + d*v)

            if kind == 'Group':
                walk(shape.find('Children'), transform)
            elif kind in ('Rect', 'Bitmap'):
                w, h = float(shape.attrib['W'])/2, float(shape.attrib['H'])/2
                xs, ys = zip(*(transform(i, j) for i in (-w, w) for j in (-h, h)))
                bounds.append((min(xs), min(ys), max(xs), max(ys)))
            elif kind == 'Ellipse':
                cx, cy = transform(0, 0)
                ux, uy = transform(float(shape.attrib['Rx']), 0)
                vx, vy = transform(0, float(shape.attrib['Ry']))
                dx, dy = math.hypot(ux-cx, vx-cx), math.hypot(uy-cy, vy-cy)
                bounds.append((cx-dx, cy-dy, cx+dx, cy+dy))
            elif kind == 'Path':
                lists = [shape.findtext(key+'List') or shared[key, shape.get(key+'ID')]
                         for key in ('Vert', 'Prim')]
                bounds.append(path_bounds(*lists, transform))
            else:
                raise ValueError(f'Unexpected pinned shape: {kind}')

    walk(root, lambda x, y: (sx*x, sy*y))
    x0 = min(box[0] for box in bounds)
    y0 = min(box[1] for box in bounds)
    return [(x-x0, y-y0, u-x0, v-y0) for x, y, u, v in bounds]


def compare(expected, actual):
    if not expected or any(len(b) != 4 for b in actual):
        raise ValueError('Invalid bounds')
    errors = [abs(a-b) for ref, got in zip(expected, actual, strict=True)
              for a, b in zip(ref, got, strict=True)]
    if not all(math.isfinite(e) and e <= TOLERANCE_MM for e in errors):
        raise ValueError(f'Bounds mismatch: {max(errors)} mm')
    return max(errors)


def check_rejection(status, code, output):
    if code != 101 or 'native proposal:' in output or 'test result: FAILED. 0 passed; 1 failed' not in output:
        raise ValueError('Expected the probe to reject the file before saving')
    if status == 'Cubica senza maniglie':
        if 'Cubic has no LBRN control points' not in output:
            raise ValueError('Unexpected curve rejection')
    elif ('No supported artwork decoded' not in output or 'objects=0' not in output
          or ('UnsupportedContent: 1' in output) != (status == 'Testo senza contorno')):
        raise ValueError('Unexpected empty artwork diagnostics')


def audit(samples, probe):
    # The original Italian table preserves the status values used in baseline reports.
    rows = [line.strip('| ').split(' | ') for line in
            (ROOT/'docs/audits/lightburn-766.it.md').read_text(encoding='utf-8').splitlines()
            if line.startswith('| [') and '](https://github.com/' in line]
    pins = (ROOT/'tests/fixtures/lbrn-766.sha256').read_text(encoding='ascii').splitlines()
    if Counter(row[2] for row in rows) != COUNTS or len(set(pins)) != 31:
        raise ValueError('Unexpected sample inventory')
    cases = []
    for row, pin in zip(rows, pins, strict=True):
        source, version, status, count, refs, prefix, _ = row
        digest, name = pin.split()
        if (not re.fullmatch(r'[0-9a-f]{12}\.lbrn2?', name) or not digest.startswith(prefix)
                or name != prefix + Path(source[:-1]).suffix):
            raise ValueError(f'Wrong pin for {prefix}')
        file = samples/name
        data = checked_sample(file, digest)
        result = subprocess.run([probe, SUITE, '--exact', '--ignored', '--nocapture'],
                                env=dict(os.environ, SPARKLINE_LBRN_FIXTURE=str(file),
                                         SPARKLINE_LBRN_MEASURE='1'), timeout=60, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        checked_sample(file, digest)
        output = result.stdout
        item = dict(sha256=digest, status=status, objects=0)
        if count == '—':
            check_rejection(status, result.returncode, output)
        else:
            result.check_returncode()
            partial = str(status == 'Parziale').lower()
            app = 'None' if version == '—' else f'Some("{version}")'
            summary = (f'native proposal: objects={count}, references={refs}, '
                       f'partial={partial}, round_trip=true')
            if (summary not in output or 'test result: ok. 1 passed' not in output
                    or f'native fixture: app={app},' not in output):
                raise ValueError(f'Probe mismatch: {name}')
            actual = [tuple(map(float, s.split())) for s in
                      re.findall(r'^native bounds: (.+)$', output, re.MULTILINE)]
            if len(actual) != int(count):
                raise ValueError(f'Missing objects: {name}')
            item.update(objects=len(actual), references=int(refs),
                        max_error_mm=compare(reference_bounds(data), actual))
        cases.append(item)
    if sum(c['objects'] for c in cases) != 1417:
        raise ValueError('Unexpected object total')
    return cases


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--samples', type=Path, required=True)
    parser.add_argument('--probe', type=Path, required=True, help='Trusted local Rust test executable')
    args = parser.parse_args()
    print(json.dumps(audit(args.samples.resolve(), args.probe.resolve()), indent=2))
