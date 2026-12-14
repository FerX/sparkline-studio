"""Verify that neither a path override nor another parser can bypass review."""
import json
from pathlib import Path
import shutil
import tempfile
import unittest

from check_dependencies import ROOT, verify_xml_adapter


class XmlAdapterChecks(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.policy = json.loads((ROOT / "security/advisory-policy.json").read_bytes())
        self.adapter = self.root / "vendor/zbus_xml"
        shutil.copytree(ROOT / "vendor/zbus_xml", self.adapter)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(ROOT / name, self.root / name)

    def test_patch_and_license_have_no_rustsec_exception(self):
        proof = verify_xml_adapter(self.policy, self.root)
        self.assertIn("LICENSE", proof["files"])
        self.assertFalse(any(d.get("package") == "quick-xml" for d in self.policy["decisions"]))

    def test_reject_modified_files_and_unlisted_sources(self):
        for name in ("src/lib.rs", "Cargo.toml", "LICENSE", "build.rs", "patch-provenance.json"):
            file = self.adapter / name
            data = file.read_bytes() if file.exists() else None
            file.write_bytes((data or b"") + b"\n")
            with self.subTest(name=name), self.assertRaises(ValueError):
                verify_xml_adapter(self.policy, self.root)
            if data is None:
                file.unlink()
            else:
                file.write_bytes(data)

    def test_reject_changed_path_duplicate_registry_parser_or_downgrade(self):
        for name, old, new in [
            ("Cargo.toml", 'path = "vendor/zbus_xml"', 'path = "override"'),
            ("Cargo.lock", 'name = "quick-xml"', 'name = "quick-xml"\nversion = "0.30.0"\n'
             '[[package]]\nname = "quick-xml"'),
            ("Cargo.lock", 'name = "quick-xml"\nversion = "0.41.0"',
             'name = "quick-xml"\nversion = "0.30.0"'),
            ("Cargo.lock", 'name = "zbus_xml"', 'name = "zbus_xml"\nsource = "registry"'),
        ]:
            file = self.root / name
            body = file.read_text()
            self.assertIn(old, body)
            file.write_text(body.replace(old, new))
            with self.subTest(new=new), self.assertRaisesRegex(ValueError, "XML"):
                verify_xml_adapter(self.policy, self.root)
            file.write_text(body)
