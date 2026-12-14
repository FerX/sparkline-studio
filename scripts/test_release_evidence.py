"""Release gates must reject incomplete, stale or silently suppressed evidence."""
from datetime import date
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest import mock

import check_asset_provenance
import check_dependencies
import check_eframe_vendor
import package_licenses


class ReleaseEvidenceTests(unittest.TestCase):
    def test_asset_sources_are_pinned_separately_from_collection_files(self):
        check = check_asset_provenance
        with tempfile.TemporaryDirectory() as work:
            root = Path(work).resolve()
            registry = "assets/notice-provenance.json"
            for name in (registry, *check.ASSET_MANIFESTS):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(check.ROOT / name, root / name)
            self.assertEqual(len(check.manifest_hashes(root)), 6)
            for name in check.ASSET_MANIFESTS:
                path = root / name
                original = path.read_bytes()
                path.write_text(json.dumps(json.loads(original) | {"source": "changed"}))
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, "changed asset manifest"):
                    check.manifest_hashes(root)
                path.write_bytes(original)
            proof = json.loads((root / registry).read_bytes())
            del proof["asset_manifests"]["src/text/fonts/manifest.json"]
            (root / registry).write_text(json.dumps(proof))
            with self.assertRaisesRegex(ValueError, "manifest inventory"):
                check.manifest_hashes(root)

    def test_original_font_comparison_preserves_credits_glyphs_metrics_and_license(self):
        check = check_asset_provenance
        with tempfile.TemporaryDirectory() as work:
            directory = Path(work)
            originals = directory / "EMS"
            originals.mkdir()
            (originals / "OFL.txt").write_bytes(b"First \r\nLast\r\n")
            (directory / "OFL.txt").write_bytes(b"First\nLast\n")
            data = '<svg><metadata>Designer</metadata><defs><font horiz-adv-x="10">' \
                   '<font-face units-per-em="1000"/><glyph unicode="A"/>' \
                   '<glyph unicode="B" horiz-adv-x="20"/></font></defs></svg>'
            derivative = data.replace("Designer", "Designer Modified").replace('"10"', '"10.0"')
            fonts = []
            for number in range(5):
                source = originals / f"source{number}.svg"
                output = directory / f"result{number}.svg"
                source.write_text(data)
                output.write_text(derivative)
                fonts.append(dict(file=output.name, source=source.name, source_sha256=check.sha256(source)))
            notices = {"OFL.txt": {"source_sha256": check.sha256(originals / "OFL.txt")}}
            (directory / "manifest.json").write_text(json.dumps(dict(fonts=fonts, notices=notices)))
            self.assertEqual(check.check_ems(directory, originals), 5)
            for before, after in (("Designer", "Other"), ("1000", "999"), ("10.0", "10.1"),
                                  ('"A"', '"X"'), ('"20"', '"21"')):
                output.write_text(derivative.replace(before, after))
                with self.subTest(change=before), self.assertRaisesRegex(ValueError, "attribution or metrics"):
                    check.check_ems(directory, originals)
            output.write_text(derivative)
            source.write_text(data + " ")
            with self.assertRaisesRegex(ValueError, "Changed EMS original"):
                check.check_ems(directory, originals)
            source.write_text(data)
            (directory / "OFL.txt").write_text("Edited license")
            with self.assertRaisesRegex(ValueError, "license differs"):
                check.check_ems(directory, originals)

    def test_reviewed_reference_text_does_not_replace_registry_notices(self):
        catalog = json.loads((package_licenses.UPSTREAM / "provenance.json").read_bytes())
        key = "serialport@4.10.1"
        self.assertTrue(package_licenses.use_upstream(key, catalog, True))
        with self.assertRaisesRegex(ValueError, "coverage"):
            package_licenses.use_upstream(key, catalog, False)
        with self.assertRaisesRegex(ValueError, "new version"):
            package_licenses.use_upstream("serialport@99.0.0", catalog, True)
        # A previous release lacking notices does not invalidate a complete crate.
        self.assertFalse(package_licenses.use_upstream("flo_curves@0.8.1", catalog, True))
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            proof = catalog[key]
            (root / ".cargo_vcs_info.json").write_text(json.dumps({"git": {"sha1": proof["revision"]}}))
            notice = root / "LICENSE.txt"
            notice.write_text("Original notice")
            package = dict(source="registry", name="serialport", version="4.10.1", license=proof["license"],
                           manifest_path=str(root / "Cargo.toml"), repository=proof["repository"],
                           authors=[], scopes=["gui"], registry_checksum="a" * 64)
            destination = root / "output"
            copy = package_licenses.copy_notice

            def tamper(source, target):
                copy(source, target)
                if target.parent.name == key and source != notice:
                    target.write_text("Changed reference text")

            with mock.patch.object(package_licenses, "product_packages", return_value={key: package}), \
                    mock.patch.object(package_licenses.registry_evidence, "verify",
                                      return_value={notice: package_licenses.sha256(notice)}):
                original = package_licenses.assemble(destination, "test")
                files = original["packages"][0]["files"]
                self.assertEqual(len(files), 2)
                self.assertEqual((destination / files[0]).read_bytes(), notice.read_bytes())
                self.assertEqual(original["files"][files[1]], proof["files"][0]["sha256"])
                with mock.patch.object(package_licenses, "copy_notice", side_effect=tamper), \
                        self.assertRaisesRegex(ValueError, "Changed upstream notice"):
                    package_licenses.assemble(destination, "test")
                self.assertEqual(package_licenses.verify(destination), original)

    def test_unreviewed_eframe_source_is_rejected_before_packaging(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            shutil.copytree(check_eframe_vendor.ROOT / "vendor/eframe", root / "vendor/eframe")
            for name in ["Cargo.toml", "Cargo.lock"]:
                shutil.copy2(check_eframe_vendor.ROOT / name, root / name)
            check_eframe_vendor.check(root)
            source = root / "vendor/eframe/src/native/glow_integration.rs"
            source.write_text(source.read_text() + "\n// Changed outside the reviewed patch.\n")
            with self.assertRaisesRegex(ValueError, "Changed eframe vendor file"):
                check_eframe_vendor.check(root)

    def test_changed_security_backport_cannot_be_packaged_as_reviewed_source(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            shutil.copytree(check_dependencies.ROOT / "vendor/i_tree", root / "vendor/i_tree")
            for relative in ["Cargo.toml", "extensions/nesting/Cargo.toml"]:
                target = root / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(check_dependencies.ROOT / relative, target)
            policy = json.loads((check_dependencies.ROOT / "security/advisory-policy.json").read_text())
            with mock.patch.object(check_dependencies, "ROOT", root):
                check_dependencies.verify_backport(policy)
                for name in ("src/tree.rs", "tests/edge_tests.rs", "tests/edge/segment.rs",
                             "patch-provenance.json"):
                    source = root / "vendor/i_tree" / name
                    original = source.read_bytes()
                    source.write_bytes(original + b"\n")
                    expected = "reviewed checked-index" if name.endswith(".json") else "Changed security-backport"
                    with self.subTest(name=name), self.assertRaisesRegex(ValueError, expected):
                        check_dependencies.verify_backport(policy)
                    source.write_bytes(original)
                check_dependencies.verify_backport(policy)

    def test_backport_review_expires_even_when_scanner_omits_path_dependencies(self):
        policy = json.loads((check_dependencies.ROOT / "security/advisory-policy.json").read_text())
        for decision in policy["decisions"]:
            if decision.get("require_local_backport"):
                decision["expires"] = "2000-01-01"
        with self.assertRaisesRegex(ValueError, "review expired"):
            check_dependencies.verify_backport(policy)

    def test_advisory_decisions_never_cover_new_versions_scopes_or_expired_dates(self):
        item = {"package": {"name": "paste", "version": "1.0.15"},
                "advisory": {"id": "RUSTSEC-2024-0436"}}
        report = {"vulnerabilities": {"list": []}, "warnings": {"unmaintained": [item]}}
        policy = json.loads((check_dependencies.ROOT / "security/advisory-policy.json").read_text())
        accepted, unexpected = check_dependencies.classify(report, "Cargo.lock", policy, date(2026, 11, 8))
        self.assertEqual(len(accepted), 1)
        self.assertFalse(unexpected)
        for scope, day in [("scripting-runtime/Cargo.lock", date(2026, 11, 8)),
                           ("Cargo.lock", date(2027, 2, 7))]:
            self.assertTrue(check_dependencies.classify(report, scope, policy, day)[1])
        item["package"]["version"] = "1.0.16"
        self.assertTrue(check_dependencies.classify(report, "Cargo.lock", policy, date(2026, 11, 8))[1])

    def test_yanked_and_unsound_findings_are_never_hidden_as_maintenance(self):
        report = {"vulnerabilities": {"list": []}, "warnings": {
            "yanked": [{"package": {"name": "async-executor", "version": "1.14.0"}, "advisory": None}],
            "unsound": [{"package": {"name": "i_tree", "version": "0.8.3",
                                      "source": "registry+https://github.com/rust-lang/crates.io-index"},
                         "advisory": {"id": "RUSTSEC-2025-0165"}}]}}
        policy = json.loads((check_dependencies.ROOT / "security/advisory-policy.json").read_text())
        accepted, unexpected = check_dependencies.classify(report, "Cargo.lock", policy, date(2026, 11, 8))
        self.assertFalse(accepted)
        self.assertEqual(len(unexpected), 2)

    def test_reviewed_lock_boundary_requires_exact_source_and_reverse_edges(self):
        source, checksum = check_dependencies.CRATES_IO, "reviewed-checksum"
        reviewed = {"library": {"version": "1.0.0", "checksum": checksum,
                                "dependents": ["owner 1.0.0"]}}
        package = {"name": "library", "version": "1.0.0", "source": source, "checksum": checksum}
        owner = {"name": "owner", "version": "1.0.0",
                 "dependencies": [f"library 1.0.0 ({source})"]}
        matches = check_dependencies.locked_boundary_matches
        self.assertTrue(matches([package, owner], reviewed))
        other_version = {**package, "version": "2.0.0"}
        other_owner = {**owner, "name": "separate", "dependencies": ["library 2.0.0"]}
        self.assertTrue(matches([package, owner, other_version, other_owner], reviewed))
        for label, changed in {
            "changed checksum": [{**package, "checksum": "changed"}, owner],
            "changed registry": [{**package, "source": "registry+https://another.invalid"}, owner],
            "changed version": [other_version, owner],
            "ambiguous source": [package, owner, {**package, "source": "registry+https://another.invalid"}],
            "added dependent": [package, owner, {**owner, "name": "second"}],
            "updated dependent": [package, {**owner, "version": "2.0.0"}],
        }.items():
            with self.subTest(label=label):
                self.assertFalse(matches(changed, reviewed))

    def test_scoped_review_rejects_revised_advisories_and_unverified_packages(self):
        advisory = "RUSTSEC-2026-0000"
        package = {"name": "library", "version": "1.0.0",
                   "source": check_dependencies.CRATES_IO, "checksum": "reviewed"}
        item = {"package": package, "advisory": {"id": advisory},
                "affected": {"functions": {"library::first": ["<2"]}}}
        report = {"vulnerabilities": {"list": []}, "warnings": {"unsound": [item]}}
        policy = {
            "advisory_definition_sha256": {advisory: check_dependencies.advisory_definition_sha256(item)},
            "decisions": [
                {"kind": "unsound", "advisories": [advisory], "package": "library", "version": "1.0.0",
                 "lockfiles": ["Cargo.lock"], "expires": "2026-12-23", "reason": "Reviewed call paths",
                 "reviewed_packages": {"library": {"version": "1.0.0", "checksum": "reviewed"}}}
            ],
        }
        classify = check_dependencies.classify
        accepted, unexpected = classify(report, "Cargo.lock", policy, date(2026, 12, 23), [package])
        self.assertEqual(len(accepted), 1)
        self.assertFalse(unexpected)
        for lockfile, today, packages in [
            ("other/Cargo.lock", date(2026, 12, 23), [package]),
            ("Cargo.lock", date(2026, 12, 24), [package]),
            ("Cargo.lock", date(2026, 12, 23), []),
        ]:
            self.assertEqual(len(classify(report, lockfile, policy, today, packages)[1]), 1)
        item["affected"]["functions"]["library::second"] = ["<2"]
        self.assertEqual(len(classify(report, "Cargo.lock", policy, date(2026, 12, 23), [package])[1]), 1)
        del item["affected"]["functions"]["library::second"]
        policy["decisions"][0]["reviewed_packages"] = {}
        self.assertEqual(len(classify(report, "Cargo.lock", policy, date(2026, 12, 23), [package])[1]), 1)

    def test_audit_report_cannot_hide_findings_with_scanner_settings(self):
        settings = {"ignore": [], "target_arch": [], "target_os": [], "severity": None,
                    "informational_warnings": ["unmaintained", "unsound", "notice"]}
        report = {"database": {"advisory-count": 1, "last-commit": "database-revision"},
                  "lockfile": {"dependency-count": 2}, "settings": settings}
        self.assertEqual(check_dependencies.verify_audit_report(report, "Cargo.lock", 2), "database-revision")
        with self.assertRaisesRegex(ValueError, "Package count differs"):
            check_dependencies.verify_audit_report(report, "Cargo.lock", 3)
        for key, value in {"ignore": ["RUSTSEC-2026-0000"], "target_arch": ["aarch64"],
                           "target_os": ["macos"], "severity": "high",
                           "informational_warnings": ["unmaintained", "notice"]}.items():
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "Filtered advisory report"):
                check_dependencies.verify_audit_report(
                    {**report, "settings": {**settings, key: value}}, "Cargo.lock", 2
                )

    def test_missing_upstream_license_cannot_replace_existing_package_notices(self):
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary) / "licenses"
            destination.mkdir()
            original = destination / "operator-reviewed.txt"
            original.write_text("preserve existing notices on failed preparation")
            package = {"source": "registry", "name": "missing", "version": "1.0.0",
                       "license": "MIT", "manifest_path": str(Path(temporary) / "Cargo.toml")}
            with mock.patch.object(package_licenses, "product_packages", return_value={"missing@1.0.0": package}), \
                 mock.patch.object(package_licenses.registry_evidence, "verify", return_value={}), \
                 mock.patch.object(package_licenses, "registry_notices", return_value=[]), \
                 mock.patch.object(package_licenses, "upstream_notices", side_effect=ValueError("Missing pinned upstream")):
                with self.assertRaisesRegex(ValueError, "Missing pinned"):
                    package_licenses.assemble(destination, "test-target")
            self.assertTrue(original.exists())

    def test_publication_failure_restores_existing_package_notices(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination = root / "licenses"
            with mock.patch.object(package_licenses, "product_packages", return_value={}):
                original = package_licenses.assemble(destination, "first-target")
                original_replace = Path.replace

                def fail_install(source, target):
                    if target == destination:
                        candidate = json.loads((source / "index.json").read_text())
                        if candidate["target"] == "new-target":
                            raise OSError("simulated install failure")
                    return original_replace(source, target)

                with mock.patch.object(Path, "replace", fail_install):
                    with self.assertRaisesRegex(OSError, "install failure"):
                        package_licenses.assemble(destination, "new-target")
                self.assertEqual(package_licenses.verify(destination), original)
                self.assertEqual(set(root.iterdir()), {destination})
                new = package_licenses.assemble(destination, "new-target")
                self.assertEqual(package_licenses.verify(destination), new)
                self.assertEqual(set(root.iterdir()), {destination})

    def test_curated_notices_reject_ignored_files_changes_and_unsafe_directories(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work).resolve()
            original = package_licenses.ROOT
            licenses = root / "assets/licenses"
            shutil.copytree(original / "assets/licenses", licenses)
            for name in ("assets/notice-provenance.json", "assets/windows-renderer.json",
                         "LICENSE", *check_asset_provenance.FONT_READMES):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(original / name, root / name)
            check = package_licenses.curated_hashes
            clean = check(root)
            for name in (".DS_Store", "private.tmp", "rust-upstream/extra.txt"):
                path = licenses / name
                path.write_bytes(b"synthetic extra file")
                with self.subTest(extra=name), self.assertRaisesRegex(ValueError, "unexpected local notice"):
                    check(root)
                path.unlink()
            for name in clean:
                path = root / name
                data = path.read_bytes()
                path.write_bytes(data + b"changed")
                with self.subTest(change=name), self.assertRaisesRegex(ValueError, "notice"):
                    check(root)
                path.unlink()
                with self.subTest(omission=name), self.assertRaisesRegex(ValueError, "notice"):
                    check(root)
                path.write_bytes(data)
            self.assertEqual(check(root), clean)
            mesa = licenses / "windows-mesa"
            mesa.rename(root / "moved")
            mesa.symlink_to(root / "moved", target_is_directory=True)
            with self.assertRaisesRegex(ValueError, "directory link"):
                check(root)

    def test_changed_local_notice_during_copy_preserves_previous_output(self):
        with tempfile.TemporaryDirectory() as work:
            destination = Path(work) / "licenses"
            destination.mkdir()
            previous = destination / "previous"
            previous.write_text("reviewed")
            copy = package_licenses.copy_notice

            def tamper(source, target):
                copy(source, target)
                if source.name == "LLVM-LICENSE.txt":
                    target.write_text("changed after source check")

            with mock.patch.object(package_licenses, "product_packages", return_value={}), \
                    mock.patch.object(package_licenses, "copy_notice", side_effect=tamper):
                with self.assertRaisesRegex(ValueError, "Changed source notice during copy"):
                    package_licenses.assemble(destination, "test")
            self.assertEqual(list(destination.iterdir()), [previous])
            self.assertEqual(previous.read_text(), "reviewed")

    def test_packaged_index_and_directories_cannot_be_links(self):
        with tempfile.TemporaryDirectory() as work:
            package = Path(work) / "package"
            package.mkdir()
            outside = Path(work) / "outside"
            outside.write_text("must not be parsed")
            index = package / "index.json"
            index.symlink_to(outside)
            with self.assertRaisesRegex(ValueError, "Unsafe packaged"):
                package_licenses.verify(package)
            index.unlink()
            index.write_text("must not be parsed")
            (package / "assets").symlink_to(work, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, "Unsafe packaged"):
                package_licenses.verify(package)

    def test_changed_or_symlinked_notice_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            notice = root / "notice.txt"
            notice.write_text("original attribution")
            manifest = {"files": {"notice.txt": package_licenses.sha256(notice)}, "packages": []}
            (root / "index.json").write_text(json.dumps(manifest))
            notice.write_text("missing original attribution")
            with self.assertRaisesRegex(ValueError, "Changed packaged"):
                package_licenses.verify(root)
            notice.unlink()
            notice.symlink_to(root / "index.json")
            with self.assertRaisesRegex(ValueError, "Unsafe packaged"):
                package_licenses.verify(root)

    def test_asset_collection_rejects_changed_bytes_and_unreviewed_assets(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            font, notice = root / "font.ttf", root / "NOTICE.txt"
            font.write_bytes(b"reviewed font")
            notice.write_text("reviewed copyright")
            pinned = {path.name: {"sha256": check_asset_provenance.sha256(path)}
                      for path in (font, notice)}
            manifest = root / "provenance.json"
            manifest.write_text(json.dumps({"files": pinned}))
            check = check_asset_provenance.check_collection
            arguments = (root, manifest.name, "files", (notice.name,))
            self.assertEqual(check(*arguments), 2)

            for path in (font, notice):
                with self.subTest(file=path.name):
                    original = path.read_bytes()
                    path.write_bytes(b"replacement bytes")
                    with self.assertRaisesRegex(ValueError, "Changed asset evidence"):
                        check(*arguments)
                    path.write_bytes(original)

            readme = root / "README.md"
            readme.write_text("unreviewed addition")
            with self.assertRaisesRegex(ValueError, "Asset inventory differs"):
                check(*arguments)
            readme.unlink()
            unreviewed = root / "unreviewed.woff2"
            unreviewed.write_bytes(b"new font")
            with self.assertRaisesRegex(ValueError, "Asset inventory differs"):
                check(*arguments)
            unreviewed.unlink()
            manifest.write_text(json.dumps({"files": {"../NOTICE.txt": pinned[notice.name], **pinned}}))
            with self.assertRaisesRegex(ValueError, "Unsafe asset path"):
                check(*arguments)

            manifest.write_text(json.dumps({"files": {font.name: pinned[font.name]}}))
            with self.assertRaisesRegex(ValueError, "Attribution absent"):
                check(*arguments)

            manifest.write_text(json.dumps({
                "fonts": [{"file": font.name, **pinned[font.name]}],
                "notices": {notice.name: pinned[notice.name]},
            }))
            list_arguments = (root, manifest.name, "fonts", (notice.name,))
            self.assertEqual(check(*list_arguments), 2)
            separate = root / "other-collection"
            separate.write_bytes(b"unreviewed direct file")
            with self.assertRaisesRegex(ValueError, "Asset inventory differs"):
                check(*list_arguments, separate_collections=(separate.name,))
            separate.unlink()
            separate.mkdir()
            (separate / "other.svg").write_bytes(b"separately verified")
            self.assertEqual(check(*list_arguments, separate_collections=(separate.name,)), 2)
            linked = separate / "linked.svg"
            linked.symlink_to(font)
            with self.assertRaisesRegex(ValueError, "Unsafe asset path"):
                check(*list_arguments, separate_collections=(separate.name,))
            linked.unlink()
            unreviewed = root / "unreviewed"
            unreviewed.mkdir()
            (unreviewed / "new.svg").write_bytes(b"unreviewed nested icon")
            with self.assertRaisesRegex(ValueError, "Asset inventory differs"):
                check(*list_arguments, separate_collections=(separate.name,))
            shutil.rmtree(unreviewed)
            shutil.rmtree(separate)
            font.unlink()
            with self.assertRaisesRegex(ValueError, "Missing or unsafe asset evidence"):
                check(*list_arguments)

    def test_symbol_catalog_is_bound_to_the_upstream_revision_and_metadata(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work).resolve() / "symbols"
            shutil.copytree(check_asset_provenance.ROOT / "assets/symbols", folder)
            check = check_asset_provenance.check_symbols
            self.assertEqual(check(folder), 2)
            path = folder / "provenance.json"
            original = json.loads(path.read_bytes())
            for key in ("repository", "revision", "metadata_sha256"):
                with self.subTest(field=key):
                    path.write_text(json.dumps(original | {key: "changed"}))
                    with self.assertRaisesRegex(ValueError, "upstream provenance"):
                        check(folder)
            path.write_text(json.dumps(original))
            catalog = folder / "collections.json"
            data = json.loads(catalog.read_bytes())
            data["collections"][0]["license"] = "changed"
            catalog.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, "Changed asset evidence"):
                check(folder)

    def test_reindexing_a_modified_symbol_catalog_does_not_change_its_provenance(self):
        with tempfile.TemporaryDirectory() as work, mock.patch.object(
            package_licenses, "product_packages", return_value={}
        ):
            folder = Path(work) / "licenses"
            index = package_licenses.assemble(folder, "test")
            for name in check_asset_provenance.SYMBOL_FILES:
                relative = "assets/symbols/" + name
                self.assertEqual((folder / relative).read_bytes(),
                                 (package_licenses.ROOT / relative).read_bytes())
            catalog = "assets/symbols/collections.json"
            (folder / catalog).write_bytes(b"{}")
            index["files"][catalog] = check_asset_provenance.sha256(folder / catalog)
            (folder / "index.json").write_text(json.dumps(index))
            with self.assertRaisesRegex(ValueError, "Changed asset evidence"):
                package_licenses.verify(folder)

    def test_packaged_license_index_cannot_omit_a_required_attribution(self):
        for missing in ("assets/icons/freecad/NOTICE.txt", "assets/icons/README.md",
                        "assets/icons/PROVENANCE.json", "assets/symbols/collections.json",
                        "assets/symbols/README.md", "assets/symbols/provenance.json"):
            with self.subTest(missing=missing), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                files = {}
                for name in ["product/LICENSE", *check_asset_provenance.required_notices()]:
                    if name == missing:
                        continue
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("indexed evidence")
                    files[name] = check_asset_provenance.sha256(path)
                (root / "index.json").write_text(json.dumps({"files": files, "packages": []}))
                with self.assertRaisesRegex(ValueError, "Required product or asset notices are missing"):
                    package_licenses.verify(root)

    def test_source_comparison_rejects_a_self_consistent_license_inventory_change(self):
        target = "test-target"
        package = {
            "source": None,
            "name": "sample",
            "version": "1.0.0",
            "license": "GPL-3.0-only",
            "repository": None,
            "authors": [],
            "scopes": ["gui"],
            "manifest_path": str(package_licenses.ROOT / "Cargo.toml"),
        }
        with tempfile.TemporaryDirectory() as temporary, mock.patch.object(
            package_licenses, "product_packages", return_value={"sample@1.0.0": package}
        ):
            root = Path(temporary)
            original = root / "original"
            expected = package_licenses.assemble(original, target)
            self.assertEqual(
                {path.name for path in (original / "assets/icons").iterdir() if path.is_file()},
                {"README.md", "PROVENANCE.json"},
            )
            self.assertEqual(package_licenses.verify_against_source(original, target), expected)
            with self.assertRaisesRegex(ValueError, "target does not match"):
                package_licenses.verify_against_source(original, "other-target")
            for mode in ("omitted dependency", "replaced license", "wrong revision"):
                with self.subTest(mode=mode):
                    copy = root / mode
                    shutil.copytree(original, copy)
                    index = copy / "index.json"
                    manifest = json.loads(index.read_text())
                    notice = manifest["packages"][0]["files"][0]
                    if mode == "omitted dependency":
                        manifest["packages"].clear()
                        del manifest["files"][notice]
                        (copy / notice).unlink()
                    elif mode == "replaced license":
                        (copy / notice).write_text("Modified license text")
                        manifest["files"][notice] = package_licenses.sha256(copy / notice)
                    else:
                        manifest["build"] = "1"
                    index.write_text(json.dumps(manifest))
                    self.assertEqual(package_licenses.verify(copy), manifest)
                    with self.assertRaisesRegex(
                        ValueError, "source inventory|source revision"
                    ):
                        package_licenses.verify_against_source(copy, target)


if __name__ == "__main__":
    unittest.main()
