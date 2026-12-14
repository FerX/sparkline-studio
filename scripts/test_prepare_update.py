"""Disposable signed updater packages. No credentials or real distributions."""
import base64
import hashlib
import json
from pathlib import Path
import plistlib
import subprocess
import tempfile
import time
import unittest
from unittest import mock
import zipfile

import check_asset_provenance
import package_licenses
import package_source
import prepare_update
from test_package_source import fixture_git
from package_source import digest, write_payload_manifest
from prepare_update import TARGETS, inventory, prepare, seal


def signing_pair(root, channel="beta"):
    secret = root / "temporary.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", secret], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", secret, "-pubout", "-outform", "DER"])
    trust = root / "update-trust.json"
    trust.write_text(json.dumps({"channel": channel, "ed25519": base64.b64encode(public[-32:]).decode()}))
    return secret, trust


def sign(secret, message):
    signature = message.with_suffix(".sig")
    subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", secret,
                    "-in", message, "-out", signature], check=True)
    return signature


def checksums(folder, target):
    if target.startswith("macOS-"):
        write_payload_manifest(folder)
        return
    root = folder / "runtime" if target.startswith("Windows-") else folder
    sums = root / "SHA256SUMS.txt"
    sums.unlink(missing_ok=True)
    sums.write_text("".join(f"{h}  {n}\n" for n, h in inventory(folder).items()))


def notices(folder, platform):
    names = ["product/LICENSE", "THIRD-PARTY-NOTICES.txt", *check_asset_provenance.required_notices()]
    for name in names:
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if name.startswith("assets/symbols/"):
            path.write_bytes((check_asset_provenance.ROOT / name).read_bytes())
        else:
            path.write_text("synthetic notice")
    manifest = dict(schema=1, build="768", target=platform,
                    packages=[{"files": ["product/LICENSE"]}], files=inventory(folder))
    (folder / "index.json").write_text(json.dumps(manifest))
    return manifest


def binary_header(target):
    if target.startswith("Linux-"):
        return b"\x7fELF\x02\x01" + bytes(12) + (183 if target.endswith("aarch64") else 62).to_bytes(2, "little")
    if target.startswith("Windows-"):
        return (b"MZ" + bytes(58) + (64).to_bytes(4, "little") + b"PE\0\0\x64\x86"
                + bytes(18) + b"\x0b\x02" + bytes(66) + b"\x02\0")
    return b""


def renderer():
    return {name: binary_header("Windows-x64") + name.encode()
            for name in ("opengl32.dll", "libgallium_wgl.dll")}


def sample(root, trust, platform, *, profile="release", dirty=False):
    target = TARGETS[platform]
    mac, win = target.startswith("macOS-"), target.startswith("Windows-")
    folder = root / ("SparkLine Studio.app" if mac else "payload")
    main = folder / "Contents/MacOS" if mac else folder
    worker = folder / "runtime" if win else main
    worker.mkdir(parents=True)
    suffix = ".exe" if win else ""
    artifacts = {"gui": main / ("sparkline-studio" + suffix),
                 "worker": worker / ("sparkline-python-worker" + suffix),
                 "pdf-worker": worker / ("sparkline-pdf-worker" + suffix)}
    for label, path in artifacts.items():
        path.write_bytes(binary_header(target) + label.encode())
    source = package_source.snapshot(trust.parent.parent)
    source["dirty"] = dirty
    receipt = {"schema": 1, "profile": profile, "source": source, "target": platform,
               "artifacts": {label: digest(path) for label, path in artifacts.items()}}
    info = {"compilation_receipt": receipt}
    if mac:
        (worker / "sparkline-speech-worker").write_bytes(b"synthetic")
        info["signed_workers"] = {p.name: digest(p) for p in worker.glob("*-worker")}
        (folder / "Contents/Info.plist").write_bytes(plistlib.dumps({
            "CFBundleIdentifier": "org.sparkline.prototype.studio",
            "CFBundleExecutable": "sparkline-studio", "SparkLineBuildProfile": "release",
            "CFBundleShortVersionString": "0.1.0", "CFBundleVersion": "768"}))
        metadata = folder / "Contents/Resources/build-info.json"
        metadata.parent.mkdir()
        (metadata.parent / "SparkLine.icns").write_bytes(b"synthetic icon")
        signature = folder / "Contents/_CodeSignature"
        signature.mkdir()
        (signature / "CodeResources").write_bytes(b"synthetic seal")
    else:
        info.update(version="0.1.0", build=768)
        metadata = worker / "build-info.json"
        (folder / "README.txt").write_text("Synthetic instructions")
    if win:
        graphics = worker / "graphics"
        graphics.mkdir()
        for name, data in renderer().items():
            (graphics / name).write_bytes(data)
        info["renderer"] = {"files": inventory(graphics)}
    for name, key, protocol in (
        ("python", "worker", "SparkLine Python worker protocol1 Monty1.4.0"),
        ("pdf", "pdf-worker", "SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3"),
    ):
        (metadata.parent / f"{name}-worker.json").write_text(json.dumps(
            {"identity": protocol, "sha256": digest(artifacts[key])}))
    notices(metadata.parent / "licenses", platform)
    metadata.write_text(json.dumps(info))
    checksums(folder, target)
    return folder


class UpdateTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.out = self.root / "updates"
        self.src = self.root / "checkout"
        self.trust = self.src / "assets/update-trust.json"
        self.trust.parent.mkdir(parents=True)
        (self.src / "src").mkdir()
        (self.src / "src/main.rs").write_text("fn main() {}")
        (self.src / "BUILD_REVISION").write_bytes(b"768\n")
        (self.src / "Cargo.toml").write_text('[package]\nname="sparkline-studio"\nversion="0.1.0"\n')
        (self.src / "Cargo.lock").write_text("version = 4\n")
        files = {name: hashlib.sha256(data).hexdigest() for name, data in renderer().items()}
        self.trust.with_name("windows-renderer.json").write_text(json.dumps({"files": files}))
        fixture_git(self.src, "init", "-q", "--template=", "--initial-branch=main")
        self.configure("beta")
        self.enterContext(mock.patch.object(prepare_update, "ROOT", self.src))
        self.enterContext(mock.patch.object(prepare_update, "check_macos_binaries"))
        self.enterContext(mock.patch.object(package_licenses, "ROOT", self.src))
        self.enterContext(mock.patch.object(package_licenses, "assemble", side_effect=notices))

    def configure(self, channel):
        self.secret, public = signing_pair(self.root, channel)
        self.trust.write_bytes(public.read_bytes())
        fixture_git(self.src, "add", ".")
        fixture_git(self.src, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                    "commit", "--no-gpg-sign", "-qm", "Synthetic source")

    def test_self_consistent_checksums_do_not_hide_incomplete_releases(self):
        for platform, target in TARGETS.items():
            folder = sample(self.root / target, self.trust, platform)
            resources = folder / ("Contents/Resources" if target.startswith("macOS-")
                                  else "runtime" if target.startswith("Windows-") else "")
            paths = ["pdf-worker.json", "python-worker.json", "licenses/index.json",
                     "licenses/product/LICENSE", "licenses/THIRD-PARTY-NOTICES.txt"]
            if target.startswith("Windows-"):
                paths.extend(["graphics/opengl32.dll", "graphics/libgallium_wgl.dll"])
            for name in paths:
                with self.subTest(target=target, name=name):
                    path = resources / name
                    original = path.read_bytes()
                    path.unlink()
                    checksums(folder, target)
                    with self.assertRaises(ValueError):
                        prepare(folder, self.out, trust_path=self.trust)
                    path.write_bytes(original)
                    self.assertFalse(self.out.exists())

    def test_regenerated_checksums_cannot_admit_extra_files_or_missing_resources(self):
        for platform, target in TARGETS.items():
            folder = sample(self.root / target, self.trust, platform)
            mac = target.startswith("macOS-")
            for name in ("session-notes.txt", "Contents/Resources/.DS_Store", "runtime/extra.txt"):
                with self.subTest(target=target, name=name):
                    extra = folder / name
                    extra.parent.mkdir(parents=True, exist_ok=True)
                    extra.write_text("Synthetic data")
                    checksums(folder, target)
                    with self.assertRaisesRegex(ValueError, "unexpected desktop"):
                        prepare(folder, self.out, trust_path=self.trust)
                    extra.unlink()
            required = (["Contents/Resources/SparkLine.icns", "Contents/_CodeSignature/CodeResources"]
                        if mac else ["README.txt"])
            for name in required:
                with self.subTest(target=target, missing=name):
                    path = folder / name
                    original = path.read_bytes()
                    path.unlink()
                    checksums(folder, target)
                    with self.assertRaisesRegex(ValueError, "unexpected desktop"):
                        prepare(folder, self.out, trust_path=self.trust)
                    path.write_bytes(original)
        self.assertFalse(self.out.exists())

    def test_seal_rejects_signed_extras_even_with_matching_archive_digests(self):
        folder = sample(self.root, self.trust, "x86_64-unknown-linux-gnu")
        message = prepare(folder, self.out, trust_path=self.trust)
        archive = message.with_suffix(".zip")
        original = archive.read_bytes()
        meta = json.loads(message.read_bytes())
        for case in ("comment", "prefix", "trailer", "entry", "entry-comment", "extra", "license"):
            with self.subTest(case=case):
                archive.write_bytes(original)
                entries = list(meta["files"])
                reason = "ZIP metadata"
                if case in ("prefix", "trailer"):
                    archive.write_bytes(b"notes" + original if case == "prefix" else original + b"notes")
                elif case == "license":
                    with zipfile.ZipFile(archive) as source:
                        contents = {name: source.read(name) for name in source.namelist()}
                    with zipfile.ZipFile(archive, "w") as out:
                        for i, entry in enumerate(entries):
                            name = entry["path"]
                            data = contents[name]
                            if name == "licenses/product/LICENSE":
                                data = b"changed"
                                entries[i] = entry | dict(size=len(data), sha256=hashlib.sha256(data).hexdigest())
                            out.writestr(zipfile.ZipInfo(name), data)
                    reason = "Changed license"
                else:
                    with zipfile.ZipFile(archive, "a") as out:
                        if case == "entry":
                            out.writestr("notes.txt", b"notes")
                            entries.append(dict(path="notes.txt", size=5, executable=False,
                                                sha256=hashlib.sha256(b"notes").hexdigest()))
                            reason = "unexpected desktop"
                        elif case == "comment":
                            out.comment = b"notes"
                        elif case == "entry-comment":
                            out.infolist()[0].comment = b"notes"
                            out.comment = b""
                        else:
                            out.infolist()[0].extra = b"AB\x05\x00notes"
                            out.comment = b""
                message.write_text(json.dumps(meta | dict(files=entries, bytes=archive.stat().st_size,
                                                         sha256=digest(archive))))
                with self.assertRaisesRegex(ValueError, reason):
                    seal(message, sign(self.secret, message), self.trust)
                self.assertFalse(message.with_suffix(".json").exists())

    def test_wrong_protocol_digest_or_oversized_manifest_blocks_preparation(self):
        platform = "x86_64-unknown-linux-gnu"
        folder = sample(self.root, self.trust, platform)
        for name in ("python-worker.json", "pdf-worker.json"):
            path = folder / name
            original = path.read_bytes()
            for invalid in ({"identity": "different"}, {"sha256": "0" * 64}, {"padding": "x"*4096}):
                with self.subTest(name=name, field=next(iter(invalid))):
                    path.write_text(json.dumps(json.loads(original) | invalid))
                    checksums(folder, TARGETS[platform])
                    with self.assertRaises(ValueError):
                        prepare(folder, self.out, trust_path=self.trust)
            path.write_bytes(original)
        self.assertFalse(self.out.exists())

    def test_substituted_renderer_or_notice_is_rejected_even_with_updated_metadata(self):
        platform = "x86_64-pc-windows-gnu"
        for case in ("renderer", "notices"):
            folder = sample(self.root / case, self.trust, platform)
            runtime = folder / "runtime"
            if case == "renderer":
                path = runtime / "graphics/opengl32.dll"
                path.write_bytes(b"other")
                info = runtime / "build-info.json"
                record = json.loads(info.read_bytes())
                record["renderer"]["files"][path.name] = digest(path)
            else:
                path = runtime / "licenses/product/LICENSE"
                path.write_bytes(b"other")
                info = runtime / "licenses/index.json"
                record = json.loads(info.read_bytes())
                record["files"]["product/LICENSE"] = digest(path)
            info.write_text(json.dumps(record))
            checksums(folder, TARGETS[platform])
            with self.subTest(case=case), self.assertRaises(ValueError):
                prepare(folder, self.out, trust_path=self.trust)
        self.assertFalse(self.out.exists())

    def test_wrong_bundle_or_unrepresentable_version_is_rejected(self):
        platform = "aarch64-apple-darwin"
        folder = sample(self.root, self.trust, platform)
        path = folder / "Contents/Info.plist"
        info = plistlib.loads(path.read_bytes())
        for field, value, reason in (
            ("CFBundleIdentifier", "org.sparkline.dev.loop", "application identity"),
            ("CFBundleExecutable", "other", "application identity"),
            ("SparkLineBuildProfile", "dev", "application identity"),
            ("CFBundleShortVersionString", "0.1.4294967296", "Invalid version"),
            ("CFBundleShortVersionString", "0.1.1０", "Invalid version"),
            ("CFBundleVersion", str(2**64), "Invalid version"),
        ):
            with self.subTest(field=field, value=value):
                path.write_bytes(plistlib.dumps(info | {field: value}))
                checksums(folder, TARGETS[platform])
                with self.assertRaisesRegex(ValueError, reason):
                    prepare(folder, self.out, trust_path=self.trust)
        self.assertFalse(self.out.exists())

    def test_receipt_must_match_complete_source_and_cargo_version(self):
        for platform, target in TARGETS.items():
            folder = sample(self.root / target, self.trust, platform)
            mac = target.startswith("macOS-")
            resources = folder / ("Contents/Resources" if mac else "runtime" if target.startswith("Windows-") else "")
            path = resources / "build-info.json"
            original = path.read_bytes()
            for field in ("commit", "src/main.rs", "Cargo.lock", "extra"):
                with self.subTest(target=target, field=field):
                    info = json.loads(original)
                    source = info["compilation_receipt"]["source"]
                    if field == "commit":
                        del source["commit"]
                    elif field == "Cargo.lock":
                        del source["inputs"][field]
                    else:
                        source["inputs"][field] = "0" * 64
                    path.write_text(json.dumps(info))
                    checksums(folder, target)
                    with self.assertRaisesRegex(ValueError, "source commit|build inputs"):
                        prepare(folder, self.out, trust_path=self.trust)
            path.write_bytes(original)
            if mac:
                plist = folder / "Contents/Info.plist"
                plist.write_bytes(plistlib.dumps(plistlib.loads(plist.read_bytes())
                                                 | {"CFBundleShortVersionString": "9.9.9"}))
            else:
                path.write_text(json.dumps(json.loads(original) | {"version": "9.9.9"}))
            checksums(folder, target)
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "Cargo.toml"):
                prepare(folder, self.out, trust_path=self.trust)
        self.assertFalse(self.out.exists())

    def test_dirty_or_changing_source_leaves_no_update(self):
        folder = sample(self.root, self.trust, "x86_64-unknown-linux-gnu")
        lock = self.src / "Cargo.lock"

        def change(directory, platform):
            lock.write_text("changed")
            return notices(directory, platform)

        package_licenses.assemble.side_effect = change
        with self.assertRaisesRegex(ValueError, "Source changed"):
            prepare(folder, self.out, trust_path=self.trust)
        with self.assertRaisesRegex(ValueError, "clean source"):
            prepare(folder, self.out, trust_path=self.trust)
        self.assertEqual(list(self.out.iterdir()), [])

    def test_wrong_cpu_is_rejected_with_updated_artifact_digest(self):
        for platform, target in TARGETS.items():
            if target.startswith("macOS-"):
                continue
            folder = sample(self.root / target, self.trust, platform)
            win = target.startswith("Windows-")
            gui = folder / ("sparkline-studio.exe" if win else "sparkline-studio")
            gui.write_bytes(binary_header("Linux-x86_64" if target.endswith("aarch64") else "Linux-aarch64"))
            path = (folder / "runtime" if win else folder) / "build-info.json"
            info = json.loads(path.read_bytes())
            info["compilation_receipt"]["artifacts"]["gui"] = digest(gui)
            path.write_text(json.dumps(info))
            checksums(folder, target)
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "DOS header|ELF"):
                prepare(folder, self.out, trust_path=self.trust)
        self.assertFalse(self.out.exists())

    def test_seal_rechecks_trust_for_every_target(self):
        other = self.root / "other.json"
        trust = json.loads(self.trust.read_bytes())
        for platform, target in TARGETS.items():
            folder = sample(self.root / target, self.trust, platform)
            message = prepare(folder, self.out, trust_path=self.trust)
            signature = sign(self.secret, message)
            for changed in (trust | {"channel": "stable"}, trust | {"extra": True}, trust | {"channel": "dev"}):
                other.write_text(json.dumps(changed))
                with self.subTest(target=target, fields=list(changed)), self.assertRaisesRegex(ValueError, "settings"):
                    seal(message, signature, other)
                self.assertFalse(message.with_suffix(".json").exists())

    def test_signed_metadata_must_match_archive_and_reader(self):
        self.configure("stable")
        folder = sample(self.root, self.trust, "x86_64-unknown-linux-gnu")
        message = prepare(folder, self.out, trust_path=self.trust)
        meta = json.loads(message.read_bytes())
        entries = meta["files"]
        cases = [{"tag": "v9.9.9"}, {"tag": "v0.1.0-beta.768"}, {"files": entries[:-1]},
                 {"expires": int(time.time()) + 367 * 86400}, {"extra": True}]
        for bad in ({"size": True}, {"sha256": "0"*64}, {"path": "other"},
                    {"executable": not entries[0]["executable"]}):
            cases.append({"files": [entries[0] | bad, *entries[1:]]})
        for i, changed in enumerate(cases):
            message.write_text(json.dumps(meta | changed))
            with self.subTest(case=i), self.assertRaises(ValueError):
                seal(message, sign(self.secret, message), self.trust)
            self.assertFalse(message.with_suffix(".json").exists())
        message.write_text('{"tag":"other",' + json.dumps(meta)[1:])
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            seal(message, sign(self.secret, message), self.trust)
        message.write_text(json.dumps(meta))
        self.assertTrue(seal(message, sign(self.secret, message), self.trust).is_file())

    def test_prepare_and_seal_all_desktops(self):
        for platform, target in TARGETS.items():
            with self.subTest(target=target):
                folder = sample(self.root / target, self.trust, platform)
                message = prepare(folder, self.out, trust_path=self.trust)
                envelope = seal(message, sign(self.secret, message), self.trust)
                self.assertEqual(envelope.name, f"SparkLine-Update-{target}-768.json")
                signed = json.loads(envelope.read_bytes())
                data = base64.b64decode(signed["payload"])
                self.assertEqual(data, message.read_bytes())
                meta = json.loads(data)
                self.assertEqual(meta["tag"], "v0.1.0-beta.768")
                self.assertGreater(meta["expires"], time.time())
                self.assertEqual(meta["target"], target)
                with zipfile.ZipFile(message.with_suffix(".zip")) as archive:
                    self.assertEqual([entry["path"] for entry in meta["files"]], archive.namelist())
                    for entry in meta["files"]:
                        contents = archive.read(entry["path"])
                        self.assertEqual(len(contents), entry["size"])
                        self.assertEqual(hashlib.sha256(contents).hexdigest(), entry["sha256"])
                        self.assertEqual(archive.getinfo(entry["path"]).compress_type, zipfile.ZIP_STORED)
                with self.assertRaises(ValueError):
                    prepare(folder, self.out, trust_path=self.trust)

    def test_expired_replaced_or_wrongly_signed_archives_cannot_be_sealed(self):
        self.configure("stable")
        folder = sample(self.root, self.trust, "x86_64-unknown-linux-gnu")
        message = prepare(folder, self.out, trust_path=self.trust)
        signature = sign(self.secret, message)
        meta = json.loads(message.read_bytes())
        self.assertEqual(meta["tag"], "v0.1.0")
        original = message.read_bytes()
        message.write_bytes(original + b" ")
        with self.assertRaises(subprocess.CalledProcessError):
            seal(message, signature, self.trust)
        message.write_text(json.dumps({**meta, "expires": 0}))
        with self.assertRaises(ValueError):
            seal(message, sign(self.secret, message), self.trust)
        message.write_bytes(original)
        message.with_suffix(".zip").write_bytes(b"tampered")
        with self.assertRaises(ValueError):
            seal(message, sign(self.secret, message), self.trust)
        self.assertFalse(message.with_suffix(".json").exists())

    def test_rejects_build_mismatches_before_signing(self):
        platform = "x86_64-unknown-linux-gnu"
        for label, options in [("dirty", {"dirty": True}), ("debug", {"profile": "dev"})]:
            folder = sample(self.root / label, self.trust, platform, **options)
            with self.assertRaises(ValueError):
                prepare(folder, self.out, trust_path=self.trust)
        folder = sample(self.root, self.trust, platform)
        for days in (0, 366):
            with self.assertRaises(ValueError):
                prepare(folder, self.out, days, self.trust)
        with self.assertRaises(ValueError):
            prepare(folder, folder / "output", trust_path=self.trust)
        (folder / "sparkline-studio").write_bytes(b"swapped")
        with self.assertRaisesRegex(ValueError, "Payload mismatch"):
            prepare(folder, self.out, trust_path=self.trust)
        checksums(folder, TARGETS[platform])
        with self.assertRaisesRegex(ValueError, "compilation receipt"):
            prepare(folder, self.out, trust_path=self.trust)
        self.trust.write_text('{"channel":"beta","ed25519":null}')
        with self.assertRaisesRegex(ValueError, "public key"):
            prepare(folder, self.out, trust_path=self.trust)
        self.assertFalse(self.out.exists())

    def test_rejects_unsafe_paths_and_links(self):
        folder = sample(self.root, self.trust, "aarch64-apple-darwin")
        bad = folder / "AUX.txt"
        bad.write_text("test")
        with self.assertRaisesRegex(ValueError, "path"):
            inventory(folder)
        bad.unlink()
        (folder / "extra").symlink_to(self.trust)
        with self.assertRaisesRegex(ValueError, "Symlinks"):
            inventory(folder)


if __name__ == "__main__":
    unittest.main()
