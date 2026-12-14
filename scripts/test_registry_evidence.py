"""Regression cases for registry, vendored and staged license inputs."""
import io
import json
from pathlib import Path
import shutil
import tarfile
import tempfile
import unittest
from unittest import mock

import check_pdf_vendor
import package_licenses
import registry_evidence as registry


class RegistryEvidenceTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.base = self.root / "registry/src/index/demo-1.0.0"
        self.base.mkdir(parents=True)
        self.archive = self.root / "registry/cache/index/demo-1.0.0.crate"
        self.archive.parent.mkdir(parents=True)
        self.package = {"name": "demo", "version": "1.0.0", "source": registry.CRATES_IO,
                        "manifest_path": str(self.base / "Cargo.toml"), "scopes": ["gui"],
                        "license": "MIT", "repository": None, "authors": []}
        self.files = {"Cargo.toml": b"[package]", "LICENSE": b"original", "src/lib.rs": b""}
        for name, data in self.files.items():
            (self.base / name).parent.mkdir(exist_ok=True)
            (self.base / name).write_bytes(data)
        (self.base / ".cargo-ok").touch()
        self.write_archive()

    def write_archive(self, extra=None):
        with tarfile.open(self.archive, "w:gz") as archive:
            for name, data in self.files.items():
                member = tarfile.TarInfo(self.base.name + "/" + name)
                member.size = len(data)
                archive.addfile(member, io.BytesIO(data))
            if extra:
                archive.addfile(extra)
        self.package["registry_checksum"] = registry.sha256(self.archive)

    def test_exact_bytes_and_marker(self):
        self.assertEqual(registry.verify(self.package), {
            self.base / name: registry.sha256(self.base / name) for name in self.files})
        (self.base / ".cargo-ok").unlink()
        self.assertEqual(len(registry.verify(self.package)), 3)

    def test_edited_missing_and_extra_files(self):
        path = self.base / "LICENSE"
        path.write_text("changed")
        with self.assertRaisesRegex(ValueError, "Changed Cargo source"):
            registry.verify(self.package)
        path.unlink()
        with self.assertRaisesRegex(ValueError, "Missing or unexpected"):
            registry.verify(self.package)
        path.write_bytes(self.files["LICENSE"])
        (self.base / "src/.cargo-ok").touch()
        with self.assertRaisesRegex(ValueError, "Missing or unexpected"):
            registry.verify(self.package)

    def test_links_including_the_cargo_marker(self):
        marker = self.base / ".cargo-ok"
        marker.unlink()
        marker.symlink_to(self.base / "LICENSE")
        with self.assertRaisesRegex(ValueError, "regular file"):
            registry.verify(self.package)
        marker.unlink()
        (self.base / "alias").symlink_to(self.base / "src", target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "directory link"):
            registry.verify(self.package)

    def test_missing_replaced_and_linked_archive(self):
        with self.assertRaisesRegex(ValueError, "layout or source"):
            registry.verify({**self.package, "source": "other"})
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            registry.verify({**self.package, "registry_checksum": "f" * 64})
        moved = self.archive.rename(self.root / "other.crate")
        with self.assertRaisesRegex(ValueError, "Missing or unsafe"):
            registry.verify(self.package)
        self.archive.symlink_to(moved)
        with self.assertRaisesRegex(ValueError, "Missing or unsafe"):
            registry.verify(self.package)

    def test_reject_ambiguous_and_non_regular_members(self):
        for suffix in ("LICENSE", "../outside", "./nested", "/absolute", "a\\b", "link"):
            with self.subTest(suffix=suffix):
                member = tarfile.TarInfo(self.base.name + "/" + suffix)
                if suffix == "link":
                    member.type = tarfile.SYMTYPE
                    member.linkname = "LICENSE"
                self.write_archive(member)
                with self.assertRaisesRegex(ValueError, "Cargo archive"):
                    registry.verify(self.package)

    def test_lockfile_requires_one_valid_checksum(self):
        lock = self.root / "Cargo.lock"
        entry = ('[[package]]\nname="demo"\nversion="1.0.0"\n'
                 f'source="{registry.CRATES_IO}"\n')
        complete = entry + f'checksum="{self.package["registry_checksum"]}"\n'
        lock.write_text(complete)
        self.assertEqual(registry.checksums(lock)[("demo", "1.0.0")], registry.sha256(self.archive))
        for data in (entry, complete * 2, entry + 'checksum="123"'):
            lock.write_text(data)
            with self.assertRaisesRegex(ValueError, "checksum"):
                registry.checksums(lock)

    def test_cross_worker_lock_mismatch(self):
        def cargo(args, **kwargs):
            if "metadata" in args:
                return json.dumps({"packages": [self.package, {"name": "sparkline-studio",
                    "version": "1", "source": None}, {"name": "sparkline-python-worker",
                    "version": "1", "source": None}]})
            return args[args.index("-p") + 1] + " v1\ndemo v1.0.0"

        with mock.patch.object(package_licenses.subprocess, "check_output", side_effect=cargo), \
                mock.patch.object(registry, "checksums", side_effect=[
                    {("demo", "1.0.0"): digest * 64} for digest in ("a", "b")]):
            with self.assertRaisesRegex(ValueError, "Inconsistent Cargo checksums"):
                package_licenses.product_packages("test")

    def test_changed_staged_copy_preserves_previous_output(self):
        destination = self.root / "licenses"
        destination.mkdir()
        (destination / "previous").write_text("preserved")
        copy = package_licenses.copy_notice

        def tamper(source, target):
            copy(source, target)
            if source == self.base / "LICENSE":
                target.write_text("altered after verification")

        with mock.patch.object(package_licenses, "product_packages", return_value={"demo@1.0.0": self.package}), \
                mock.patch.object(package_licenses, "copy_notice", side_effect=tamper):
            with self.assertRaisesRegex(ValueError, "Changed Cargo notice during copy"):
                package_licenses.assemble(destination, "test")
        self.assertEqual((destination / "previous").read_text(), "preserved")

    def test_pdf_license_and_missing_package_fail_even_under_optimization(self):
        vendor = shutil.copytree(check_pdf_vendor.VENDOR, self.root / "vendor")
        with mock.patch.object(check_pdf_vendor, "VENDOR", vendor):
            next(vendor.glob("*/LICENSE-MIT")).write_text("changed")
            with self.assertRaisesRegex(ValueError, "Changed PDF vendor file"):
                check_pdf_vendor.check()
            provenance = vendor / "patch-provenance.json"
            data = json.loads(provenance.read_text())
            data["packages"] = []
            provenance.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, "package inventory"):
                check_pdf_vendor.check()
