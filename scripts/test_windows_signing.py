"""Portable refusal tests for the Windows signing boundary."""
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest import mock

import windows_signing as signing


def image_pair(magic):
    image = bytearray(509)
    struct.pack_into('<I', image, 60, 128)
    image[128:132] = b'PE\0\0'
    struct.pack_into('<H', image, 152, magic)
    signed = image + bytes(3) + bytes(64)
    struct.pack_into('<I', signed, 152+64, 42)
    struct.pack_into('<II', signed, 152+(112 if magic == 0x20b else 96)+32, 512, 64)
    return bytes(image), signed


class WindowsSigningTests(unittest.TestCase):
    def test_partial_signing_is_never_an_unsigned_build(self):
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertIsNone(signing.configuration())
            for key in ('SIGNER', 'CA', 'LEAF_SHA256'):
                with mock.patch.dict(os.environ, {'SPARKLINE_WINDOWS_' + key: ''}):
                    with self.assertRaises(ValueError):
                        signing.configuration()

    def test_only_certificate_fields_and_checksum_may_change(self):
        for magic in (0x10b, 0x20b):
            original, signed = image_pair(magic)
            signing.verify_content(original, signed)
            for i in (0, 60, 128, 207, 450, 511):
                altered = signed.copy()
                altered[i] ^= 1
                with self.assertRaises(ValueError):
                    signing.verify_content(original, altered)
            with self.assertRaises(ValueError):
                signing.verify_content(original, signed[:-1])

    def test_unverified_result_never_replaces_input(self):
        original, signed = image_pair(0x20b)
        with tempfile.TemporaryDirectory() as work:
            app = Path(work) / 'program.exe'
            app.write_bytes(original)

            def produce(command, check):
                Path(command[-1]).write_bytes(signed)

            with mock.patch.object(signing.subprocess, 'run', side_effect=produce), \
                    mock.patch.object(signing, 'verify', side_effect=ValueError('bad signature')):
                with self.assertRaisesRegex(ValueError, 'bad signature'):
                    signing.sign(app, ('tool', 'ca', 'leaf'))
            self.assertEqual(app.read_bytes(), original)
            self.assertEqual(list(app.parent.iterdir()), [app])

    @unittest.skipUnless(os.name == 'posix' and all(shutil.which(x) for x in
                         ('x86_64-w64-mingw32-gcc', 'osslsigncode', 'openssl')),
                         'Requires a MinGW cross compiler, osslsigncode and OpenSSL')
    def test_disposable_authenticode_round_trip(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            app = folder / 'test program.exe'
            pem = folder / 'cert.pem'
            (folder / 'sample.c').write_text('int main(void) { return 0; }')
            subprocess.run(['x86_64-w64-mingw32-gcc', 'sample.c', '-o', app],
                           cwd=folder, check=True)
            subprocess.run(['openssl', 'req', '-newkey', 'rsa:2048', '-x509', '-nodes',
                            '-days', '1', '-subj', '/CN=Disposable packaging test',
                            '-addext', 'extendedKeyUsage=codeSigning', '-keyout', 'key.pem',
                            '-out', pem], cwd=folder, check=True, stderr=subprocess.PIPE)
            der = subprocess.check_output(['openssl', 'x509', '-in', pem, '-outform', 'DER'])
            tool = folder / 'sign'
            tool.write_text('#!/bin/sh\ncd "$(dirname "$0")" || exit 1\n'
                            'exec osslsigncode sign -certs cert.pem -key key.pem -h sha256 '
                            '-in "$1" -out "$2"\n')
            tool.chmod(0o700)
            config = (str(tool), str(pem), hashlib.sha256(der).hexdigest())
            initial = app.read_bytes()
            with self.assertRaises(subprocess.CalledProcessError):
                signing.sign(app, (str(tool), str(pem), '0' * 64))
            self.assertEqual(app.read_bytes(), initial)
            self.assertEqual(signing.sign(app, config), hashlib.sha256(app.read_bytes()).hexdigest())
            data = bytearray(app.read_bytes())
            data[1024] ^= 1
            app.write_bytes(data)
            with self.assertRaises(subprocess.CalledProcessError):
                signing.verify(app, config)
