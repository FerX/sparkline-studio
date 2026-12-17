"""Build and round-trip an unsigned Store MSIX from a verified Windows x64 ZIP."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
from xml.sax.saxutils import escape, quoteattr

from package_output import install_outputs
from package_payload import require, verify_cpu, verify_receipt
from package_source import digest, snapshot
from windows_installer import ROOT, verified_payload

PREVIEW = ("SparkLine.LocalPreview", "CN=SparkLine Local Preview", "Local Preview",
           "SparkLine Studio Preview")
LOGOS = {"StoreLogo": 50, "Square44x44Logo": 44, "Square150x150Logo": 150}


def identity(path):
    if path is None:
        return PREVIEW
    data = json.loads(path.read_text(encoding="utf-8"))
    fields = ("Name", "Publisher", "PublisherDisplayName", "DisplayName")
    require(isinstance(data, dict) and set(data) == set(fields), "Expected " + ", ".join(fields))
    values = tuple(data[key] for key in fields)
    for value in values:
        require(isinstance(value, str) and value and value.strip() == value
                and value.isprintable() and value not in PREVIEW, "Invalid or preview identity")
    name, publisher, author, title = values
    require(re.fullmatch(r"[a-zA-Z0-9.-]{3,50}", name), "Invalid package name")
    require(re.fullmatch(r"CN=\S.*", publisher), "Expected Partner Center publisher")
    require(len(author) <= 256 and len(title) <= 256, "Display name too long")
    return values


def manifest(revision, values):
    require(1 <= int(revision) <= 65535, "Store build number out of range")
    name, publisher, author, title = values
    return f'''<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
 xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
 xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
 IgnorableNamespaces="uap rescap">
 <Identity Name={quoteattr(name)} Publisher={quoteattr(publisher)}
           Version="1.0.{int(revision)}.0" ProcessorArchitecture="x64"/>
 <Properties>
  <DisplayName>{escape(title)}</DisplayName>
  <PublisherDisplayName>{escape(author)}</PublisherDisplayName>
  <Logo>Assets\\StoreLogo.png</Logo>
 </Properties>
 <Dependencies>
  <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.19041.0"/>
 </Dependencies>
 <Resources><Resource Language="en-US"/><Resource Language="it-IT"/></Resources>
 <Applications>
  <Application Id="SparkLineStudio" Executable="sparkline-studio.exe" EntryPoint="Windows.FullTrustApplication">
   <uap:VisualElements DisplayName={quoteattr(title)} Description="CAD for laser cutting and engraving"
     BackgroundColor="transparent" Square44x44Logo="Assets\\Square44x44Logo.png"
     Square150x150Logo="Assets\\Square150x150Logo.png"/>
  </Application>
 </Applications>
 <Capabilities><rescap:Capability Name="runFullTrust"/></Capabilities>
</Package>
'''


def prepare(tree, revision, values):
    from PIL import Image

    assets = tree / "Assets"
    assets.mkdir()
    with Image.open(ROOT / "assets/icons/SparkLine.png") as original:
        for name, size in LOGOS.items():
            original.resize((size, size), Image.Resampling.LANCZOS).save(assets / (name + ".png"))
    (tree / "AppxManifest.xml").write_bytes(manifest(revision, values).encode())
    (tree / "microsoft-store.flag").write_bytes(b"1\n")
    # The standalone ZIP instructions do not apply to a Store installation.
    (tree / "README.txt").unlink()
    checksums = tree / "runtime/SHA256SUMS.txt"
    checksums.write_bytes("".join(
        f"{digest(f)}  {f.relative_to(tree).as_posix()}\n"
        for f in sorted(tree.rglob("*")) if f.is_file() and f != checksums
    ).encode())


def inventory(root):
    return {f.relative_to(root).as_posix(): digest(f) for f in root.rglob("*") if f.is_file()}


def package(sdk, tree, destination):
    expected = inventory(tree)
    subprocess.run([sdk, "pack", "-d", tree, "-p", destination], check=True)
    unpacked = destination.parent / "roundtrip"
    # Signatures are added by Microsoft after submission. Keep all other checks.
    subprocess.run([sdk, "unpack", "-ss", "-p", destination, "-d", unpacked], check=True)
    actual = inventory(unpacked)
    for name in ("AppxBlockMap.xml", "[Content_Types].xml"):
        actual.pop(name, None)
    require(expected == actual, "MSIX round-trip inventory mismatch")
    return len(expected)


def check_source(tree, source, preview):
    info = json.loads((tree / "runtime/build-info.json").read_bytes())
    receipt = info["compilation_receipt"]
    require(receipt["source"] == source, "Rebuild Windows ZIP from this checkout")
    if not preview:
        require(not source["dirty"], "Partner Center packaging requires clean sources")
        verify_receipt(info, "x86_64-pc-windows-gnu", source["inputs"])
    for path in tree.rglob("*"):
        if path.suffix.lower() in (".exe", ".dll"):
            with path.open("rb") as binary:
                verify_cpu(binary.read(4096), info["target"], path.name == "sparkline-studio.exe")
    require(b"microsoft-store.flag" in (tree / "sparkline-studio.exe").read_bytes(),
            "Executable does not support Store-managed updates")


def build(output, sdk, identity_file):
    values = identity(identity_file)
    with tempfile.TemporaryDirectory(dir=output) as temp:
        work = Path(temp)
        tree, _, revision, _ = verified_payload(output, work)
        source = snapshot(ROOT)
        check_source(tree, source, identity_file is None)
        prepare(tree, revision, values)
        suffix = "-LOCAL-ONLY" if not identity_file else ""
        target = work / (tree.name + suffix + ".msix")
        count = package(sdk, tree, target)
        require(snapshot(ROOT) == source, "Sources changed while packing")
        checksum = target.with_suffix(".msix.sha256")
        checksum.write_text(f"{digest(target)}  {target.name}\n", encoding="ascii")
        install_outputs([(f, output / f.name) for f in (target, checksum)])
        print(f"{target.name}: {count} files verified, unsigned, native Windows tests pending")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="Directory containing the Windows ZIP and checksum")
    parser.add_argument("--sdk", default="makemsix", help="Microsoft MSIX SDK makemsix executable")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--preview", action="store_true", help="Local validation only")
    mode.add_argument("--identity", type=Path, help="Partner Center product identity JSON")
    args = parser.parse_args()
    build(args.output.resolve(), args.sdk, args.identity)
