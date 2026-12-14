#!/usr/bin/env python3
"""Measure Preview opening and correlated native capture in an isolated development app."""

import argparse
import json
import os
from pathlib import Path
import tempfile
import time
import uuid

from native_frame import verified_capture


POLL_SECONDS = 0.01
REQUEST_TIMEOUT = 5
PREVIEW_TIMEOUT = 15
CAPTURE_TIMEOUT = 40  # The app allows five seconds for a frame plus 30 for encoding.


class DiagnosticBridge:
    def __init__(self, directory):
        self.directory = directory
        self.command = directory / 'command.json'
        self.status = directory / 'status.json'

    def request(self, command, deadline):
        deadline = min(deadline, time.monotonic() + REQUEST_TIMEOUT)
        if time.monotonic() >= deadline:
            raise TimeoutError(f'Timed out before sending {command}')
        request_id = uuid.uuid4().hex
        if self.command.exists():
            raise ValueError('Another diagnostic request is pending')
        with tempfile.NamedTemporaryFile(
            mode='w', dir=self.directory, prefix='.preview-request-', delete=False
        ) as pending:
            try:
                json.dump({'command': command, 'request_id': request_id}, pending)
                pending.close()
                try:
                    os.link(pending.name, self.command)
                except FileExistsError as error:
                    raise ValueError('Another diagnostic request is pending') from error
            finally:
                Path(pending.name).unlink(missing_ok=True)
        while time.monotonic() < deadline:
            try:
                response = json.loads(self.status.read_text())
            except FileNotFoundError:
                response = {}
            if response.get('request_id') == request_id:
                for field in ('diagnostic_error', 'observer_error'):
                    if response.get(field):
                        raise ValueError(response[field])
                return response
            time.sleep(POLL_SECONDS)
        raise TimeoutError(f'Timed out waiting for the {command} response')


def preview_plan(status):
    plan = status.get('preview')
    if (status['preview_open'] is True and status['preview_preparation'] is None
            and isinstance(plan, dict) and plan.get('plan_id')):
        return plan
    return None


def measure(bridge):
    initial = bridge.request('status', time.monotonic() + REQUEST_TIMEOUT)
    if initial['preview_open'] is not False or initial['preview_preparation'] is not None:
        raise ValueError('Close Preview and let existing preparation finish before measuring')

    revision = initial['revision']
    closed_transition = initial['preview_lifecycle']['last_closed_transition']
    if type(revision) is not int:
        raise ValueError('Missing document revision')

    def check_revision(state):
        if state['preview_lifecycle']['last_closed_transition'] != closed_transition:
            raise ValueError('Preview closed or reopened during measurement')
        if state.get('revision') != revision:
            raise ValueError('Document changed during Preview measurement')

    started = time.monotonic()
    deadline = started + PREVIEW_TIMEOUT
    state = bridge.request('preview', deadline)
    replied = time.monotonic()
    ready_on_reply = preview_plan(state) is not None
    while True:
        check_revision(state)
        if plan := preview_plan(state):
            break
        if time.monotonic() >= deadline:
            raise TimeoutError('Preview did not open with a prepared plan')
        time.sleep(POLL_SECONDS)
        state = bridge.request('status', deadline)
    ready = time.monotonic()
    report = {
        'scope': 'Native Preview opening',
        'preview_reply_upper_bound_ms': (replied - started) * 1000,
        'plan_ready_on_reply': ready_on_reply,
        'adopted_upper_bound_ms': (ready - started) * 1000,
        'rendered_capture_upper_bound_ms': None,
        'plan': plan,
        'document_revision': revision,
        'previous_plan_id': (initial.get('preview') or {}).get('plan_id'),
        'frame_bytes': None,
        'frame_viewport': None,
        'capture_error': None,
        'notes': 'Includes diagnostic polling and, for a complete capture, screenshot and '
                 'PNG publication. This is not compositor first-pixel timing.',
    }

    deadline = time.monotonic() + CAPTURE_TIMEOUT
    state = bridge.request('capture', deadline)
    request_id = state['request_id']
    ticket = state.get('capture') or {}
    generation = ticket.get('generation')
    if ticket.get('request_id') != request_id or not generation:
        raise ValueError('Missing capture ticket for this request')
    while time.monotonic() < deadline:
        check_revision(state)
        current = preview_plan(state)
        if not current or (current['plan_id'], current['moves']) != (plan['plan_id'], plan['moves']):
            raise ValueError('Preview closed or changed during capture')
        capture = state.get('capture') or {}
        if capture.get('request_id') != request_id or capture.get('generation') != generation:
            raise ValueError('Capture ticket changed during measurement')
        if capture.get('phase') in ('failed', 'cancelled'):
            report['capture_error'] = capture.get('error') or 'Native Preview capture cancelled'
            return report
        if capture.get('phase') == 'complete':
            finished = time.monotonic()
            size = verified_capture(bridge.directory, capture)
            report.update(
                scope='Native Preview opening and verified framebuffer capture',
                rendered_capture_upper_bound_ms=(finished - started) * 1000,
                frame_bytes=size,
                frame_viewport=capture,
            )
            return report
        time.sleep(POLL_SECONDS)
        state = bridge.request('status', deadline)
    raise TimeoutError('Timed out waiting for the native Preview capture')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', type=Path, required=True)
    directory = parser.parse_args().directory.resolve()
    try:
        report = measure(DiagnosticBridge(directory))
    except (OSError, ValueError, KeyError, AttributeError, TypeError) as error:
        report = {'error': str(error)}
    try:
        rendered = write_report(directory, report)
    except OSError as error:
        parser.exit(1, f'{error}\n')
    if 'error' in report:
        parser.exit(1, f'{report["error"]}\n')
    print(rendered, end='')
    if report['capture_error']:
        parser.exit(2, f'{report["capture_error"]}\n')


def write_report(directory, report):
    rendered = json.dumps(report, indent=2) + '\n'
    with tempfile.TemporaryDirectory(prefix='.preview-report-', dir=directory) as scratch:
        pending = Path(scratch) / 'report.json'
        pending.write_text(rendered)
        pending.replace(directory / 'native-preview-timing.json')
    return rendered


if __name__ == '__main__':
    main()
