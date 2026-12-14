#!/usr/bin/env python3
"""Explicitly fetch pinned, test-only AVR assets. No install scripts or devices.

Third-party code remains in the requested ignored evidence directory, never in
the application. Preserve upstream MIT license and original firmware bytes.
"""
import argparse
import hashlib
import io
import json
import pathlib
import tarfile
import urllib.request

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("directory", type=pathlib.Path)
parser.add_argument("--download", action="store_true", required=True)
parser.add_argument("--firmware", choices=("1.1f", "1.1h"), default="1.1h")
args = parser.parse_args()
root = args.directory.resolve()
if root.exists():
    parser.error("Use a new output directory; existing evidence is never overwritten")
root.mkdir(parents=True)


def fetch(url, name, expected):
    with urllib.request.urlopen(url, timeout=30) as response:
        data = response.read(2_000_001)
    if len(data) > 2_000_000 or hashlib.sha256(data).hexdigest() != expected:
        raise RuntimeError(f"Unexpected asset content: {name}")
    (root / name).write_bytes(data)
    return data


archive = fetch(
    "https://registry.npmjs.org/avr8js/-/avr8js-0.21.1.tgz",
    "avr8js-0.21.1.tgz",
    "febfe96e73a840cdb6cc6e583433af2badb8c85421f38545cf5d802802ed35e8",
)
with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as bundle:
    total = 0
    for member in bundle.getmembers():
        relative = pathlib.PurePosixPath(member.name)
        if relative.is_absolute() or ".." in relative.parts or relative.parts[0] != "package":
            raise RuntimeError("Unexpected archive path")
        if member.isdir():
            continue
        total += member.size
        if not member.isfile() or total > 2_000_000:
            raise RuntimeError("Unexpected archive entry")
        target = root / member.name
        target.parent.mkdir(parents=True, exist_ok=True)
        with bundle.extractfile(member) as source:
            target.write_bytes(source.read())

tag, firmware_hash = {
    "1.1f": ("v1.1f.20170801", "79152dc5c7e2539d8b3cf691159e6d61d0322afca6efa6fefd04a6532b117d6c"),
    "1.1h": ("v1.1h.20190825", "1198b33233d0d89e5798916b1d3125d16dd520bf10cfaa44caaee6074673165d"),
}[args.firmware]
fetch(f"https://github.com/gnea/grbl/releases/download/{tag}/grbl_{tag}.hex", f"grbl_{tag}.hex", firmware_hash)
timer = root / "package/dist/cjs/peripherals/timer.js"
original = timer.read_bytes()
if hashlib.sha256(original).hexdigest() != "5a4fa66fac3b6a401678aaa3e6a4b437985a3f14c89ff152d3c39a5d9ab920d2":
    raise RuntimeError("Unexpected upstream timer source")
(root / "timer.js.pristine").write_bytes(original)
# Narrow test-only repair for upstream issue122, not a firmware modification.
# avr8js copyright/permission notice remains in package/LICENSE.
text = original.decode()
for before, after in [
    ("this.timerUpdated(newVal, val);", "this.timerUpdated(newVal, val, timerMode === CTC && TOP === 0 && overflow);"),
    ("timerUpdated(value, prevValue) {", "timerUpdated(value, prevValue, zeroTopWrap = false) {"),
    ("const overflow = prevValue > value;", "const overflow = prevValue > value || zeroTopWrap;"),
]:
    if text.count(before) != 1:
        raise RuntimeError("Emulator adapter no longer applies exactly")
    text = text.replace(before, after)
modified = text.encode()
if hashlib.sha256(modified).hexdigest() != "878d1dd0005add6ce55a93493d77655129c94a47350e474be4c3498704d2443f":
    raise RuntimeError("Unexpected adapted timer hash")
timer.write_bytes(modified)
usart = root / "package/dist/cjs/peripherals/usart.js"
original_uart = usart.read_bytes()
if hashlib.sha256(original_uart).hexdigest() != "54417f9cab24659351e027a64acf3b2d0560365176ecf57c37184034c0e4cc35":
    raise RuntimeError("Unexpected upstream UART source")
(root / "usart.js.pristine").write_bytes(original_uart)
# AVR UDR has a two-level receive FIFO. Fail unsupported overrun explicitly.
text = original_uart.decode().replace(
    "this.rxByte = 0;", "this.rxByte = 0;\n        this.rxBuffer = [];"
)
text = text.replace(
    "const result = this.rxByte & mask;\n            this.rxByte = 0;\n        this.rxBuffer = [];\n            this.cpu.clearInterrupt(this.RXC);",
    "const result = (this.rxBuffer.shift() ?? 0) & mask;\n            this.rxByte = this.rxBuffer[0] ?? 0;\n            if (!this.rxBuffer.length) this.cpu.clearInterrupt(this.RXC);",
)
text = text.replace(
    "this.rxByte = value;\n            cpu.setInterruptFlag(this.RXC);",
    'if (this.rxBuffer.length >= 2) throw Error("Oracle UART FIFO overflow: physical overrun timing unsupported");\n            this.rxBuffer.push(value);\n            this.rxByte = this.rxBuffer[0];\n            cpu.setInterruptFlag(this.RXC);',
)
modified_uart = text.encode()
if hashlib.sha256(modified_uart).hexdigest() != "0755af1e04b01a0a411b098a9924ae032f3fcdc2b486d9a85a51b8f7a4f708f7":
    raise RuntimeError("Unexpected adapted UART hash")
usart.write_bytes(modified_uart)
receipt = {
    "avr8js": "0.21.1",
    "avr8js_source": "bee6f0a94e0e27786f6bc21aee3c775849fb50fd",
    "avr8js_license": "MIT; package/LICENSE preserved",
    "firmware": f"gnea/grbl {tag} official release, GPL-3.0-or-later",
    "firmware_sha256": firmware_hash,
    "firmware_modified": False,
    "physical_hardware": False,
    "install_scripts_executed": False,
    "adapter": "CTC zero-TOP compare; UART two-level FIFO; rising-I interrupt latency in test runner",
}
(root / "preparation.json").write_text(json.dumps(receipt, indent=2) + "\n")
print(root)
