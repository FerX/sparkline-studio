"""Negative controls for evidence from existing packages."""
from collections import defaultdict
import hashlib
import json
from pathlib import Path
import plistlib
import runpy
import tempfile
import unittest
from unittest import mock

import check_asset_provenance
import package_licenses
import package_source
import verify_release as check


class ReleaseVerificationTests(unittest.TestCase):
    def test_registry_sources_match_all_consumers_and_reviewed_supplements(self):
        digest = "a" * 64
        key = "sample@1.2.3"
        original, full = [f"crates/{key}/{name}" for name in ("00-NOTICE", "01-LICENSE")]
        proof = dict(license="MIT", repository="https://example.invalid", license_revision="1" * 40,
                     supplement=True, clarification="Reference text",
                     files=[dict(path="reference/LICENSE", sha256="b" * 64)])
        record = dict(name="sample", version="1.2.3", scopes=["gui", "worker"], license="MIT",
                      evidence="registry+upstream", upstream_revision=proof["license_revision"],
                      repository=proof["repository"], clarification=proof["clarification"],
                      files=[original, full], registry_checksum=digest)
        lock = (f'[[package]]\nname="sample"\nversion="1.2.3"\nchecksum="{digest}"\n'
                f'source="{check.registry_evidence.CRATES_IO}"\n').encode()
        data = {"source-locks/Cargo.lock": lock, "source-locks/scripting-runtime/Cargo.lock": lock,
                "source-locks/pdf-runtime/Cargo.lock": b"package=[]",
                "assets/rust-upstream/provenance.json": json.dumps({key: proof}).encode()}
        index = dict(packages=[record], files={original: "c" * 64, full: "b" * 64})
        check.verify_registry_sources(index, data.__getitem__)
        text = package_licenses.notice_text("target", [record]).decode()
        self.assertIn("https://static.crates.io/crates/sample/sample-1.2.3.crate", text)
        self.assertIn(digest, text)
        for change in (dict(files=[original]), dict(files=[full]), dict(registry_checksum="d" * 64),
                       dict(scopes=["gui", "pdf-worker"]), dict(scopes=["unknown"]),
                       dict(clarification="other"), dict(evidence="project"), dict(license="other")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                check.verify_registry_sources(index | dict(packages=[record | change]), data.__getitem__)
        with self.assertRaisesRegex(ValueError, "Upstream notice"):
            check.verify_registry_sources(index | dict(files={full: "d" * 64}), data.__getitem__)
        data["source-locks/scripting-runtime/Cargo.lock"] = lock.replace(digest.encode(), b"e" * 64)
        with self.assertRaisesRegex(ValueError, "lockfile"):
            check.verify_registry_sources(index, data.__getitem__)

    def test_receipt_requires_complete_clean_inputs_and_target(self):
        inputs = {"Cargo.lock": "1" * 64}
        source = dict(commit="a" * 40, dirty=False, inputs=inputs)
        receipt = dict(schema=1, target="cpu", profile="release", source=source)
        info = dict(compilation_receipt=receipt)
        self.assertEqual(check.verify_receipt(info, "cpu", inputs), source["commit"])
        for changed in [{}, dict(inputs, extra="a"), {"Cargo.lock": "2" * 64}]:
            with self.assertRaises(ValueError):
                check.verify_receipt(info, "cpu", changed)
        for override in [dict(profile="dev"), dict(target="other"),
                         dict(source=dict(source, dirty=True))]:
            with self.assertRaises(ValueError):
                check.verify_receipt(dict(compilation_receipt=receipt | override), "cpu", inputs)

    def test_manifest_cannot_hide_a_duplicate_or_nonlocal_name(self):
        row = b"a" * 64 + b"  "
        for raw in [row+b"gui\n"+row+b"gui", row+b"../gui", row+b"/gui", b"xx  gui"]:
            with self.assertRaises(ValueError):
                check.checksums(raw)

    def test_checksum_file_must_reference_the_correct_archive(self):
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder) / "build.zip"
            archive.write_bytes(b"fixture")
            sidecar = archive.with_suffix(".zip.sha256")
            digest = package_source.digest(archive)
            assets = {archive.name: digest}
            for name in [archive.name, "wrong.zip"]:
                sidecar.write_text(f"{digest}  {name}\n")
                assets[sidecar.name] = package_source.digest(sidecar)
                if name == archive.name:
                    check.verify_asset(archive, assets)
                else:
                    with self.assertRaises(ValueError):
                        check.verify_asset(archive, assets)

    def test_cpu_and_gui_subsystem_are_verified_independently(self):
        elf = b"\x7fELF\x02\x01" + bytes(12) + b"\xb7\x00"
        check.verify_cpu(elf, check.PORTABLE["Linux-aarch64"], True)
        with self.assertRaises(ValueError):
            check.verify_cpu(elf, check.PORTABLE["Linux-x86_64"], True)
        pe = b"MZ" + bytes(58) + b"@\x00\x00\x00" + b"PE\0\0\x64\x86" + bytes(18) + b"\x0b\x02"
        check.verify_cpu(pe, check.PORTABLE["Windows-x64"], False)
        with self.assertRaises(ValueError):
            check.verify_cpu(pe, check.PORTABLE["Windows-x64"], True)

    def test_receipt_requires_a_full_commit_identifier(self):
        inputs = {"Cargo.lock": "1" * 64}
        for commit in ("", "f" * 7, "z" * 40, "0" * 40, "a" * 52):
            receipt = dict(schema=1, target="cpu", profile="release",
                           source=dict(commit=commit, dirty=False, inputs=inputs))
            with self.subTest(commit=commit), self.assertRaises(ValueError):
                check.verify_receipt(dict(compilation_receipt=receipt), "cpu", inputs)

    def test_linux_dbus_license_and_patch_receipt_survive_reindexing(self):
        target = check.PORTABLE["Linux-x86_64"]
        names = ["LICENSE", "patch-provenance.json"]
        sources = ["vendor/zbus/" + name for name in names]
        inputs = {path: hashlib.sha256(path.encode()).hexdigest() for path in
                  ["LICENSE", *package_licenses.SOURCE_LOCKS, *check_asset_provenance.required_notices(), *sources]}
        files = {path: inputs[name] for path, name in package_licenses.source_notices(inputs).items()}
        local = [f"crates/zbus@4.4.0/{i:02d}-{name}" for i, name in enumerate(names)]
        record = dict(name="zbus", version="4.4.0", scopes=["gui"], license="MIT",
                      evidence="vendored-dbus-backport", files=local)

        def verify(item=record, change=None, build_inputs=inputs):
            other = "crates/sample@1.2.3/00-LICENSE"
            packages = [dict(name="sample", version="1.2.3", scopes=["gui"], license="MIT", files=[other])]
            actual = files | {other: "a" * 64}
            if item:
                packages.append(item)
                actual.update({k: inputs[v] for k, v in zip(local, sources) if k in item["files"]})
            actual.update(change or {})
            text = package_licenses.notice_text(target, packages)
            actual["THIRD-PARTY-NOTICES.txt"] = hashlib.sha256(text).hexdigest()
            index = dict(schema=1, build="884", target=target, packages=packages, files=actual)
            check.verify_notices(index, actual, build_inputs, target, 884)

        verify()
        verify(None, build_inputs={k: v for k, v in inputs.items() if k not in sources})
        for item in [None, record | dict(evidence="project"), record | dict(files=local[:1])]:
            with self.subTest(item=item), self.assertRaisesRegex(ValueError, "D-Bus"):
                verify(item)
        for file in local:
            with self.subTest(file=file), self.assertRaisesRegex(ValueError, "D-Bus"):
                verify(change={file: "f" * 64})

    def test_notice_hashes_are_bound_to_the_source_even_after_reindexing(self):
        target = check.PORTABLE["Linux-aarch64"]
        locks = ["Cargo.lock", "extensions/box-design/Cargo.lock", "extensions/nesting/Cargo.lock",
                 "pdf-runtime/Cargo.lock", "scripting-runtime/Cargo.lock", "vendor/i_tree/Cargo.lock"]
        inputs = {name: hashlib.sha256(name.encode()).hexdigest() for name in
                  ["LICENSE", "assets/licenses/font.txt", *locks, *check_asset_provenance.required_notices()]}
        files = {"source-locks/" + name: inputs[name] for name in locks}
        files.update({name: inputs[name] for name in check_asset_provenance.required_notices()})
        files["product/LICENSE"] = inputs["LICENSE"]
        files["assets/font.txt"] = inputs["assets/licenses/font.txt"]
        license_file = "crates/sample@1.2.3/00-LICENSE"
        files[license_file] = "1" * 64
        record = dict(name="sample", version="1.2.3", scopes=["gui"], license="MIT", files=[license_file])
        files["THIRD-PARTY-NOTICES.txt"] = hashlib.sha256(package_licenses.notice_text(target, [record])).hexdigest()
        index = dict(schema=1, build="767", target=target, packages=[record], files=files)

        def verify(manifest, actual=files):
            check.verify_notices(manifest, actual, inputs, target, 767)

        verify(index)
        previous = {name: h for name, h in files.items() if not name.startswith("assets/symbols/")}
        check.verify_notices(index | dict(files=previous, build="764"), previous, inputs, target, 764)
        with self.assertRaisesRegex(ValueError, "notice differs"):
            verify(index | dict(files=previous), previous)
        for name in files.keys() - {license_file}:
            changed = files | {name: "2" * 64}
            with self.subTest(name=name), self.assertRaises(ValueError):
                verify(index | dict(files=changed), changed)
        for change in (dict(target="other"), dict(build="764"), dict(schema=2), dict(packages=[]),
                       dict(packages=[record, record]), dict(packages=[record | dict(files=["product/LICENSE"])]),
                       dict(packages=[record | dict(license="other")])):
            with self.subTest(change=change), self.assertRaises(ValueError):
                verify(index | change)
        with self.assertRaises(ValueError):
            verify(index, files | {license_file: "0" * 64})
        extra = files | {"crates/extra@1/00-LICENSE": "2" * 64}
        with self.assertRaises(ValueError):
            verify(index | dict(files=extra), extra)
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            package_licenses.source_notices(["assets/licenses/icons/PROVENANCE.json"])

    def test_changes_during_review_prevent_a_receipt(self):
        with tempfile.TemporaryDirectory() as work:
            source = Path(work)
            (source / "Cargo.toml").write_text('[package]\nversion="0.1.0"\n')
            (source / "BUILD_REVISION").write_text("764\n")
            clean = dict(inputs={"LICENSE": "1" * 64}, dirty=False, commit="a" * 40)
            dirty = clean | dict(dirty=True)
            with mock.patch.object(package_source, "snapshot", return_value=dirty), \
                    self.assertRaisesRegex(ValueError, "clean source"):
                check.verify(source, source, {})
            with mock.patch.object(package_source, "snapshot", side_effect=[clean, dirty]), \
                    mock.patch.object(check, "verify_asset"), \
                    mock.patch.object(check, "portable", return_value=("a" * 40, 100)), \
                    mock.patch.object(check, "macos", return_value=("a" * 40, 100)), \
                    self.assertRaisesRegex(ValueError, "Source changed"):
                check.verify(source, source, defaultdict(str))

    def test_bundle_identity_and_signed_worker_metadata_precede_disk_image_checks(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            bundle = root / "SparkLine Studio.app"
            resources = bundle / "Contents/Resources"
            resources.mkdir(parents=True)
            macos = bundle / "Contents/MacOS"
            macos.mkdir()
            binary = macos / "sparkline-python-worker"
            binary.write_bytes(b"synthetic signed worker")
            inputs = {"Cargo.lock": "1" * 64}
            target = "aarch64-apple-darwin"
            receipt = dict(schema=1, target=target, profile="release",
                           source=dict(commit="a" * 40, dirty=False, inputs=inputs))
            (resources / "build-info.json").write_text(json.dumps(dict(compilation_receipt=receipt)))
            (resources / "python-worker.json").write_text(json.dumps(dict(
                identity="SparkLine Python worker protocol1 Monty1.4.0", sha256="0" * 64)))
            for revision, reason in [("763", "bundle version"), ("764", "python worker")]:
                info = dict(CFBundleIdentifier="org.sparkline.prototype.studio",
                            CFBundleExecutable="sparkline-studio", SparkLineBuildProfile="release",
                            CFBundleShortVersionString="0.1.0", CFBundleVersion=revision)
                (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
                package_source.write_payload_manifest(bundle)
                with self.subTest(revision=revision), self.assertRaisesRegex(ValueError, reason):
                    check.macos(root / "absent.dmg", root, target, inputs, 764, "0.1.0")

    def test_repacked_archive_cannot_hide_missing_or_stale_worker_metadata(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            folder = root / "files"
            folder.mkdir()
            archive = root / "fixture.tar.gz"
            target = check.PORTABLE["Linux-aarch64"]
            inputs = {"Cargo.lock": "1" * 64}
            source = dict(commit="a" * 40, dirty=False, inputs=inputs)
            names = {"gui": "sparkline-studio", "pdf-worker": "sparkline-pdf-worker",
                     "worker": "sparkline-python-worker"}
            for name in names.values():
                (folder / name).write_bytes(b"\x7fELF\x02\x01" + bytes(12) + b"\xb7\x00" + name.encode())
            hashes = {key: package_source.digest(folder / name) for key, name in names.items()}
            receipt = dict(schema=1, target=target, profile="release", source=source, artifacts=hashes)
            (folder / "build-info.json").write_text(json.dumps(
                dict(version="0.1.0", build=764, compilation_receipt=receipt)))
            writer = runpy.run_path(str(Path(__file__).with_name("build-linux-app.py")))["write_archive"]
            for case in ("missing", "stale", "oversized"):
                if case != "missing":
                    worker = dict(identity="SparkLine Python worker protocol1 Monty1.4.0",
                                  sha256=hashes["worker"] if case == "oversized" else hashes["pdf-worker"])
                    (folder / "python-worker.json").write_text(
                        json.dumps(worker) + (" " * 4096 if case == "oversized" else ""))
                (folder / "SHA256SUMS.txt").unlink(missing_ok=True)
                writer(archive, folder, "fixture", names.values())
                with self.subTest(case=case), self.assertRaisesRegex(ValueError, "python-worker|python worker"):
                    check.portable(archive, target, 764, inputs, root, "0.1.0")
