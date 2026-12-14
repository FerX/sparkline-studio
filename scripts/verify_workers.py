"""One-shot functional checks for trusted, local desktop workers."""
import base64
import hashlib
import json
import math
import platform
import subprocess

if __package__:
    from .package_payload import WORKER_IDENTITIES, require
else:
    from package_payload import WORKER_IDENTITIES, require


def workers(binary):
    windows = binary.suffix.lower() == '.exe'
    folder = binary.parent / 'runtime' if windows else binary.parent
    identities = WORKER_IDENTITIES.copy()
    if platform.system() == 'Darwin':
        identities['speech'] = 'SparkLine speech worker protocol1 Apple on-device'
    return {kind: (folder / f'sparkline-{kind}-worker{binary.suffix}', version)
            for kind, version in identities.items()}


def lines(executable, cwd, *requests, status=0, arguments=(), max_bytes=65536):
    stdin = b''.join(json.dumps(message).encode() + b'\n' for message in requests)
    run = subprocess.run([executable, *arguments], cwd=cwd, input=stdin,
                         capture_output=True, timeout=90)
    require(run.returncode == status and run.stdout.endswith(b'\n') and len(run.stdout) <= max_bytes,
            f'Unexpected worker exit or framing: {executable.name}')
    return [json.loads(line) for line in run.stdout[:-1].split(b'\n')]


def expect(observed, expected, label):
    # JSON booleans and floating-point values are not protocol integers.
    require(json.dumps(observed, sort_keys=True) == json.dumps(expected, sort_keys=True),
            f'Unexpected {label} response')


def python_check(executable, cwd):
    call = dict(kind='call', sequence=0, request=dict(method='read_scene'))
    request = dict(version=1, source="assert app.read_scene()['active_page_id'] == 42")
    reply = dict(sequence=0, result=dict(active_page_id=42))
    expect(lines(executable, cwd, request, reply), [call, dict(kind='complete')], 'Python read')
    expect(lines(executable, cwd, request, dict(reply, sequence=1), status=1),
           [call, dict(kind='error', message='Mismatched call response')], 'Python sequence')
    expect(lines(executable, cwd, dict(request, version=999), status=1),
           [dict(kind='error', message='Unsupported worker protocol')], 'Python protocol')
    return dict(method='read_scene', mismatched_sequence_rejected=True, unknown_version_rejected=True)


def python_boundaries(executable, cwd):
    calls = [dict(kind='call', sequence=i, request=dict(method='read_scene')) for i in range(1024)]
    replies = [dict(sequence=i, result=dict(id=i)) for i in range(1024)]
    complete = dict(kind='complete')
    limit = dict(kind='error', message='Script host-call resource limit exceeded')
    for count, status, terminal in [(1024, 0, complete), (1025, 1, limit)]:
        source = f"for i in range({count}):\n    assert app.read_scene()['id'] == i"
        # The 1,024 compact call frames alone occupy 66,474 bytes.
        try:
            frames = lines(executable, cwd, dict(version=1, source=source), *replies,
                           status=status, max_bytes=68 * 1024)
        except ValueError as error:
            raise ValueError(f'Python boundary at {count} reads: {error}') from error
        expect(frames, [*calls, terminal], f'Python boundary at {count} reads')

    request = dict(version=1, source='assert app.read_scene() is None')
    expect(lines(executable, cwd, request, dict(sequence=0, result=None)),
           [calls[0], complete], 'Python null result')
    invalid = dict(kind='error', message='Invalid call response')
    for reply in [dict(sequence=0), dict(sequence=0, error=False),
                  dict(sequence=0, result=None, error='refused')]:
        expect(lines(executable, cwd, request, reply, status=1),
               [calls[0], invalid], 'Python invalid reply')
    return dict(completed_calls=len(calls), excess_call_rejected=True,
                null_result_accepted=True, invalid_replies_rejected=True)


def sample_pdf():
    commands = b'0 0 0 RG 18 9 36 18 re S\n'
    objects = [
        b'<< /Type /Catalog /Pages 2 0 R >>',
        b'<< /Type /Pages /Count 1 /Kids [3 0 R] >>',
        b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 144 72] /Resources << >> /Contents 4 0 R >>',
        b'<< /Length %d >>\nstream\n' % len(commands) + commands + b'endstream',
    ]
    content = b'%PDF-1.4\n'
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(content))
        content += b'%d 0 obj\n' % number + body + b'\nendobj\n'
    xref = len(content)
    content += b'xref\n0 5\n0000000000 65535 f \n'
    content += b''.join(b'%010d 00000 n \n' % offset for offset in offsets)
    return content + b'trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n' % xref


def check_pair(actual, wanted):
    require(isinstance(actual, list) and len(actual) == 2
            and all(type(a) in (float, int) and math.isclose(a, b, rel_tol=0, abs_tol=1e-5)
                    for a, b in zip(actual, wanted)), 'Unexpected PDF geometry')


def pdf_report(frames, digest):
    require(len(frames) == 3, 'Unexpected PDF frame count')
    expect(frames[:2], [dict(kind='progress', version=2, completed=n, total=1) for n in (0, 1)],
           'PDF progress')
    report = frames[2].copy()
    page, = report.pop('pages')
    expect(report, dict(kind='report', version=2, source_sha256=digest, decoded_pixels=0), 'PDF report')
    expect({k: page[k] for k in ('index', 'issues', 'groups', 'text_glyphs', 'invisible_text_glyphs')},
           dict(index=0, issues=[], groups=[], text_glyphs=0, invisible_text_glyphs=0), 'PDF page')
    check_pair(page['size_mm'], [50.8, 25.4])
    shape, = page['objects']
    ops = shape['ops']
    require(shape['kind'] == 'path' and len(ops) == 5 and ops[-1] == 'Z', 'Unexpected PDF contour')
    # The PDF origin is at the bottom left. Check location and winding as well as size.
    points = [[6.35, 22.225], [19.05, 22.225], [19.05, 15.875], [6.35, 15.875]]
    for op, key, point in zip(ops, 'MLLL', points):
        require(isinstance(op, dict) and list(op) == [key], 'Unexpected PDF path operation')
        check_pair(op[key], point)
    return dict(source_sha256=digest, size_mm=page['size_mm'], ops=ops)


def pdf_check(executable, cwd):
    blob = sample_pdf()
    request = dict(version=2, pdf_base64=base64.b64encode(blob).decode('ascii'))
    report = pdf_report(lines(executable, cwd, request), hashlib.sha256(blob).hexdigest())
    expect(lines(executable, cwd, dict(request, version=999), status=1),
           [dict(kind='error', version=2, message='Unsupported PDF worker protocol')], 'PDF protocol')
    expect(lines(executable, cwd, dict(request, pdf_base64='!'), status=1),
           [dict(kind='error', version=2, message='Invalid PDF base64 input')], 'PDF input')
    return dict(report, unknown_version_rejected=True, invalid_input_rejected=True)


def exercise(binary, cwd, revision):
    paths = workers(binary)
    result = dict(python=python_check(paths['python'][0], cwd), pdf=pdf_check(paths['pdf'][0], cwd))
    if revision >= 767:
        result['python'].update(python_boundaries(paths['python'][0], cwd))
    if 'speech' in paths:
        availability = {}
        for language in ('it-IT', 'en-US'):
            frame, = lines(paths['speech'][0], cwd, arguments=(language, '--probe'))
            require(frame.get('kind') == 'availability' and frame.get('text') in ('local', 'unavailable'),
                    'Unexpected speech availability response')
            availability[language] = frame['text']
        result['speech'] = dict(availability=availability, dictation_verified=False)
    return result
