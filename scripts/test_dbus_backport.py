"""The legacy D-Bus library must match the reviewed local sources exactly."""
from datetime import date
import json
from pathlib import Path
import shutil
import tempfile
import unittest

import check_dependencies as audit


class DbusBackportChecks(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.policy = json.loads((audit.ROOT / "security/advisory-policy.json").read_bytes())
        self.base = self.root / "vendor/zbus"
        shutil.copytree(audit.ROOT / "vendor/zbus", self.base)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(audit.ROOT / name, self.root / name)

    def verify(self, day=date(2026, 12, 28)):
        return audit.verify_dbus_backport(self.policy, self.root, day)

    def test_pinned_sources_only_and_no_advisory_suppression(self):
        proof = self.verify()
        self.assertEqual(proof["advisory"], "RUSTSEC-2026-0724")
        self.assertEqual(proof["version"], "4.4.0")
        self.assertNotIn(proof["advisory"], json.dumps(self.policy["decisions"]))
        with self.assertRaises(ValueError):
            self.verify(date.fromisoformat(proof["review_by"]).replace(year=2028))

    def test_changed_files_new_build_script_and_symlink_are_refused(self):
        for name in ("src/message/fields.rs", "Cargo.toml", "LICENSE", "build.rs",
                     "patch-provenance.json"):
            file = self.base / name
            backup = file.read_bytes() if file.exists() else None
            file.write_bytes((backup or b"") + b"\n")
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.verify()
            if backup is None:
                file.unlink()
            else:
                file.write_bytes(backup)
        if hasattr(Path, "symlink_to"):
            path = self.base / "LICENSE"
            path.rename(self.root / "license")
            try:
                path.symlink_to(self.root / "license")
            except OSError:
                self.skipTest("Symlinks not available on this host")
            with self.assertRaises(ValueError):
                self.verify()

    def test_dependency_override_and_both_lock_sources_are_required(self):
        for name, old, new in [
            ("Cargo.toml", 'path = "vendor/zbus"', 'path = "vendor/stale"'),
            ("Cargo.lock", 'name = "zbus"\nversion = "4.4.0"',
             'name = "zbus"\nversion = "4.4.0"\nsource = "registry+other"'),
            ("Cargo.lock", 'name = "zbus"\nversion = "5.19.1"',
             'name = "zbus"\nversion = "5.19.0"'),
            ("Cargo.lock", self.verify()["reference_sha256"], "0" * 64),
            ("Cargo.lock", "", '[[package]]\nname = "zbus"\nversion = "4.3.0"\n'),
        ]:
            path = self.root / name
            original = path.read_text()
            self.assertIn(old, original)
            path.write_text(original.replace(old, new, 1) if old else original + new)
            with self.subTest(name=name, old=old), self.assertRaises(ValueError):
                self.verify()
            path.write_text(original)
