from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from check_release_docs import check


class ReleaseDocs(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.stable = ("v1.2.3", "50")
        self.write("Cargo.toml", '[package]\nversion = "1.2.4"')
        self.write("BUILD_REVISION", "51")
        self.write("assets/update-trust.json", '{"channel":"stable"}')
        for suffix in ["", ".it"]:
            self.write(f"README{suffix}.md", "**v1.2.3 · Build 50**\n"
                       "[notes](https://github.com/FerX/sparkline-studio/releases/tag/v1.2.3) "
                       "[source](https://github.com/FerX/sparkline-studio/tree/v1.2.3)")
            self.write(f"packaging/README{suffix}.md", "REVISION=$(cat BUILD_REVISION)\n"
                       "arm64-${REVISION}.dmg arm64-${REVISION}-Portable.zip")
            self.write(f"SECURITY{suffix}.md", "Microsoft Store stable stabile")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def test_only_one_language_has_wrong_source_tag(self):
        self.assertEqual(check(self.root, self.stable), [])
        path = self.root / "README.it.md"
        self.write(path, path.read_text().replace("tree/v1.2.3", "tree/v1.2.2"))
        self.assertEqual(check(self.root, self.stable), ["README.it.md: expected tree/v1.2.3"])

    def test_release_and_site_are_explicit(self):
        self.write("release.py", 'TAG = "v1.2.3"')
        self.write("APP_REVISION", "50")
        self.assertFalse(check(self.root, self.stable, site=self.root))
        self.assertTrue(check(self.root, self.stable, "v1.2.4"))
        for suffix in ["", ".it"]:
            path = self.root / f"README{suffix}.md"
            self.write(path, path.read_text().replace("v1.2.3", "v1.2.4").replace("50", "51"))
        self.assertFalse(check(self.root, self.stable, "v1.2.4"))
        self.assertTrue(check(self.root, self.stable, "v1.2.4", self.root))
        self.assertTrue(check(self.root, self.stable, "v1.2.5"))
        self.write("APP_REVISION", "51")
        self.write("release.py", 'TAG = "v1.2.4"')
        self.assertFalse(check(self.root, self.stable, "v1.2.4", self.root))

    def test_build_channel_and_examples(self):
        self.write("BUILD_REVISION", "50")
        self.write("assets/update-trust.json", '{"channel":"beta"}')
        self.write("packaging/README.md", "arm64-49.dmg")
        self.write("SECURITY.md", "GitHub beta")
        self.assertEqual(len(check(self.root, self.stable)), 4)
