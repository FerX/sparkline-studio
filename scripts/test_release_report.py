import json
from pathlib import Path
import tempfile
import unittest

from release_report import summarize


class ReleaseReportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "audit").mkdir()
        for name in ("test", "box-design", "nesting"):
            (self.root / (name + ".log")).write_text(
                "running 3 tests\ntest result: ok. 2 passed; 0 failed; 1 ignored;\n")
        (self.root / "tests.log").write_text("Ran 2 tests in 0.1s\n\nOK\n")
        packages = [dict(name=str(i), source_commit="a"*40, sha256="b"*64, target=str(i))
                    for i in range(5)]
        assets = {p["name"]: "sha256:" + p["sha256"] for p in packages}
        self.put("verified.json", dict(packages=packages, revision=770, input_count=100))
        self.put("live.json", dict(tagName="v0.2.0-beta.770", isDraft=False, isPrerelease=True,
                                   assets=[dict(name=n, digest=d) for n, d in assets.items()]))
        self.put("upload.json", assets)
        self.put("audit/report.json", dict(scanner="test", date="2026-12-14",
                 lockfiles={str(i): dict(unexpected=[], recorded_decisions=[],
                            raw_vulnerability_matches=0) for i in range(6)}))

    def put(self, name, data):
        (self.root / name).write_text(json.dumps(data))

    def test_summary_excludes_logs(self):
        report = summarize(self.root)
        self.assertEqual(report["tests"]["workspace"], {"passed": 2, "ignored": 1})
        self.assertNotIn(str(self.root), json.dumps(report))

    def test_rejects_missing_result(self):
        (self.root / "test.log").write_text("running 3 tests\n")
        with self.assertRaises(ValueError):
            summarize(self.root)

    def test_rejects_mismatched_asset_list(self):
        self.put("upload.json", {})
        with self.assertRaises(ValueError):
            summarize(self.root)
