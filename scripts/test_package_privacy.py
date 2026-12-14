"""Package privacy checks with synthetic paths and payloads."""
import tempfile
import unittest
from pathlib import Path

import package_privacy as privacy


class PackagePrivacyTests(unittest.TestCase):
    def test_compiler_flags_keep_explicit_precedence_and_path_as_one_argument(self):
        mappings = [("/fixtures/local path", "/build/sparkline")]
        flag = "--remap-path-prefix=/fixtures/local path=/build/sparkline"
        for environment, original in (
            ({"RUSTFLAGS": "-C opt-level=2"}, ["-C", "opt-level=2"]),
            ({"RUSTFLAGS": "ignored", "CARGO_ENCODED_RUSTFLAGS": "-C\x1flink-arg=path with space"},
             ["-C", "link-arg=path with space"]),
            ({"RUSTFLAGS": "ignored", "CARGO_ENCODED_RUSTFLAGS": ""}, []),
        ):
            with self.subTest(environment=environment):
                flags = privacy.compiler_environment(mappings, environment)
                self.assertEqual(flags["CARGO_ENCODED_RUSTFLAGS"].split("\x1f"), original + [flag])

    def test_specific_paths_follow_parent_and_include_resolved_aliases(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            checkout = base / "checkout"
            checkout.mkdir()
            cargo = checkout / "cargo"
            cargo.mkdir()
            link = base / "checkout link"
            link.symlink_to(checkout, target_is_directory=True)
            mappings = privacy.path_mappings(link, {"CARGO_HOME": "cargo"})
            self.assertIn((str(link), "/build/sparkline"), mappings)
            self.assertLess(mappings.index((str(checkout.resolve()), "/build/sparkline")),
                            mappings.index((str(cargo.resolve()), "/build/cargo")))

    def test_staged_files_reject_local_paths_in_text_and_pe_encodings(self):
        source = "C:\\local account\\checkout"
        mappings = [(source, "/build/sparkline")]
        with tempfile.TemporaryDirectory() as temporary:
            stage = Path(temporary)
            file = stage / "payload"
            for data in (
                (source + "\\main.rs").encode("utf-16-le"),
                (source.replace("\\", "/") + "/main.rs").encode(),
                (source.replace("\\", "\\\\") + "\\\\main.rs").encode(),
            ):
                with self.subTest(data=data):
                    file.write_bytes(data)
                    with self.assertRaisesRegex(ValueError, r"Local build path in package file: payload") as error:
                        privacy.require_no_local_paths(stage, mappings)
                    self.assertNotIn(source, str(error.exception))
            file.write_bytes(b"/build/sparkline/main.rs")
            privacy.require_no_local_paths(stage, mappings)

    def test_path_match_ends_at_a_component_boundary(self):
        with tempfile.TemporaryDirectory() as temporary:
            stage = Path(temporary)
            file = stage / "payload"
            for encoding in ("utf-8", "utf-16-le"):
                with self.subTest(encoding=encoding):
                    file.write_bytes(('"https://github.com/vorot/roots" "crates/roots@0.0.8" '
                                      '"/org/a11y/atspi/accessible/root"').encode(encoding))
                    privacy.require_no_local_paths(stage, [("/root", "/build/home")])
                    for source in ('"/root"', '/root/project/app.rs', 'file:///root/project/app.rs'):
                        file.write_bytes(source.encode(encoding))
                        with self.assertRaisesRegex(ValueError, "Local build path"):
                            privacy.require_no_local_paths(stage, [("/root", "/build/home")])


if __name__ == "__main__":
    unittest.main()
