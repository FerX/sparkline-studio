import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

PACKAGING = Path(__file__).resolve().parents[1] / "packaging"


class PackageChannels(unittest.TestCase):
    def test_debian_requires_dynamic_x11_keyboard_library(self):
        script = (PACKAGING / "linux-pack.sh").read_text()
        deps = next(line for line in script.splitlines() if line.startswith("Depends: "))
        self.assertIn("libxkbcommon-x11-0", deps.removeprefix("Depends: ").split(", "))

    def setUp(self):
        tree = tempfile.TemporaryDirectory()
        self.addCleanup(tree.cleanup)
        self.root = Path(tree.name)
        (self.root / "assets").mkdir()
        (self.root / "packaging").mkdir()
        (self.root / "BUILD_REVISION").write_text("796\n")
        (self.root / "Cargo.toml").write_text('[package]\nversion="0.2.0"\n')

    def channel(self, name):
        (self.root / "assets/update-trust.json").write_text(json.dumps({"channel": name}, indent=2))

    @unittest.skipUnless(shutil.which("sh"), "Requires POSIX shell")
    def test_linux_names_follow_build_and_channel(self):
        for script in ("linux.sh", "package-x64.sh"):
            line = (PACKAGING / script).read_text().splitlines()[-1]
            args = subprocess.check_output(["sh", "-c", "echo " + line], cwd=self.root, text=True)
            self.assertTrue(args.strip().endswith("-796.tar.gz"))
        setup = (PACKAGING / "linux-pack.sh").read_text().split("tar xzf", 1)[0]
        setup = setup.replace("/checkout", str(self.root)).replace("tmp=$(mktemp -d)", "tmp=.")
        for channel, expected in (("beta", "0.2.0~beta.796"), ("stable", "0.2.0-796")):
            self.channel(channel)
            result = subprocess.check_output(["sh", "-c", setup + 'echo "$dir $version"', "test", "x86_64"],
                                             cwd=self.root, text=True)
            self.assertEqual(result.strip(), "SparkLine-Studio-Linux-x86_64-796 " + expected)

    @unittest.skipUnless(shutil.which("makensis"), "Requires NSIS")
    def test_installer_display_version(self):
        script = self.root / "packaging/setup.nsi"
        shutil.copyfile(PACKAGING / script.name, script)
        (self.root / "remove.nsh").touch()
        for channel, expected in (("beta", "0.2.0-beta.796"), ("stable", "0.2.0")):
            self.channel(channel)
            result = subprocess.check_output(["makensis", "-PPO", "-NOCD", "-DVERSION=0.2.0",
                                              "-DREVISION=796", str(script)], cwd=self.root, text=True)
            self.assertIn(f'"DisplayVersion" "{expected}"', result)
