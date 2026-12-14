import hashlib
import importlib.util
import io
import os
from pathlib import Path
import tarfile
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("linux_packaging", Path(__file__).with_name("build-linux-app.py"))
PACKAGER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PACKAGER)


class LinuxArchiveTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.archive = Path(directory.name) / "package.tar.gz"
        self.payload = b"executable contents"
        self.prefix = "SparkLine-Studio-Linux-aarch64-640"
        self.expected = {"sparkline-studio": (
            hashlib.sha256(self.payload).hexdigest(), len(self.payload), 0o755,
        )}

    def write_archive(self, *, mode=0o755, extra=False, payload=None, mtime=0, uid=0):
        payload = self.payload if payload is None else payload
        with tarfile.open(self.archive, "w:gz") as archive:
            member = tarfile.TarInfo(f"{self.prefix}/sparkline-studio")
            member.size = len(payload)
            member.mode = mode
            member.mtime = mtime
            member.uid = uid
            archive.addfile(member, io.BytesIO(payload))
            if extra:
                archive.addfile(tarfile.TarInfo(f"{self.prefix}/extra"))

    def test_archive_preserves_regular_executable(self):
        self.write_archive()
        PACKAGER.verify_archive(self.archive, self.prefix, self.expected)

    def test_archive_rejects_wrong_metadata_or_extra_member(self):
        for options in ({"mode": 0o4755}, {"extra": True}, {"mtime": 123}, {"uid": 501}):
            with self.subTest(options=options):
                self.write_archive(**options)
                with self.assertRaisesRegex(ValueError, "archive member"):
                    PACKAGER.verify_archive(self.archive, self.prefix, self.expected)

    def test_archive_rejects_payload_or_gzip_checksum_mismatch(self):
        self.write_archive(payload=b"Executable contents")
        with self.assertRaisesRegex(ValueError, "payload checksum"):
            PACKAGER.verify_archive(self.archive, self.prefix, self.expected)
        self.write_archive()
        data = bytearray(self.archive.read_bytes())
        data[-8] ^= 1
        self.archive.write_bytes(data)
        with self.assertRaises(OSError):
            PACKAGER.verify_archive(self.archive, self.prefix, self.expected)

    def test_archive_writer_ignores_file_metadata_and_output_name(self):
        name = f"licenses/{'n' * 120}-été.txt"
        notice = b"license notices"
        notice_hash = hashlib.sha256(notice).hexdigest()
        alternate = self.archive.with_name("second.tar.gz")
        for archive, timestamp, mode in ((self.archive, 1_000, 0o600), (alternate, 2_000, 0o777)):
            stage = self.archive.parent / archive.stem
            (stage / "licenses").mkdir(parents=True)
            for child, contents in (("sparkline-studio", self.payload), (name, notice)):
                path = stage / child
                path.write_bytes(contents)
                os.utime(path, (timestamp, timestamp))
                path.chmod(mode)
            expected = PACKAGER.write_archive(archive, stage, self.prefix, {"sparkline-studio"})
            self.assertEqual(list(expected), [name, "sparkline-studio", "SHA256SUMS.txt"])
            self.assertEqual(expected["sparkline-studio"], self.expected["sparkline-studio"])
            self.assertEqual(expected[name], (notice_hash, len(notice), 0o644))
            binary_hash = self.expected["sparkline-studio"][0]
            self.assertEqual((stage / "SHA256SUMS.txt").read_text(encoding="utf-8"),
                             f"{notice_hash}  {name}\n{binary_hash}  sparkline-studio\n")
            PACKAGER.verify_archive(archive, self.prefix, expected)
        data = self.archive.read_bytes()
        self.assertEqual(data, alternate.read_bytes())
        self.assertEqual(data[3] & 8, 0)
        self.assertEqual(data[4:8], bytes(4))
