"""Offline checks for the Microsoft Store packaging boundary."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from xml.etree import ElementTree

import windows_store as store


class StoreTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.path = self.root / "identity.json"
        self.fields = dict(Name="Example.Studio", Publisher="CN=Example",
                           PublisherDisplayName="Studio & Co", DisplayName='Studio "X"')

    def test_application(self):
        self.path.write_text(json.dumps(self.fields))
        root = ElementTree.fromstring(store.manifest("795", store.identity(self.path)))
        package = root.find("{*}Identity")
        self.assertEqual(package.get("Version"), "1.0.795.0")
        self.assertEqual(package.get("ProcessorArchitecture"), "x64")
        self.assertEqual(root.findtext(".//{*}PublisherDisplayName"), "Studio & Co")
        app = root.find(".//{*}Application")
        self.assertEqual(app.get("Executable"), "sparkline-studio.exe")
        self.assertEqual(app.find("{*}VisualElements").get("DisplayName"), 'Studio "X"')
        self.assertEqual([x.get("Name") for x in root.find("{*}Capabilities")], ["runFullTrust"])

    def test_identity_failures(self):
        for changed in [dict(Name="A/B"), dict(Publisher="ID"), dict(DisplayName=""),
                        dict(PublisherDisplayName="Local Preview"), dict(Extra="field")]:
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                self.path.write_text(json.dumps({**self.fields, **changed}))
                store.identity(self.path)

    def test_version_bounds(self):
        for version in [0, -1, 65536]:
            with self.assertRaises(ValueError):
                store.manifest(version, store.PREVIEW)

    def test_only_preview_accepts_local_changes(self):
        runtime = self.root / "runtime"
        runtime.mkdir()
        (runtime / "build-info.json").write_text(json.dumps(
            {"compilation_receipt": {"source": {"dirty": True}}}))
        with self.assertRaisesRegex(ValueError, "clean sources"):
            store.check_source(self.root, {"dirty": True}, False)
        with self.assertRaisesRegex(ValueError, "Rebuild"):
            store.check_source(self.root, {"dirty": False}, True)

    def test_missing_round_trip_is_rejected(self):
        tree = self.root / "tree"
        tree.mkdir()
        (tree / "microsoft-store.flag").write_bytes(b"1")
        with patch.object(store.subprocess, "run"), self.assertRaisesRegex(ValueError, "round-trip"):
            store.package("makemsix", tree, self.root / "test.msix")
