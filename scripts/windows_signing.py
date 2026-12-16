"""Optional Authenticode signing of verified PE copies, never the build outputs."""
import hashlib
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile


def configuration():
    signer, ca, leaf = (os.environ.get('SPARKLINE_WINDOWS_' + key)
                        for key in ('SIGNER', 'CA', 'LEAF_SHA256'))
    if all(value is None for value in (signer, ca, leaf)):
        return None
    if not (signer and Path(signer).is_absolute() and Path(signer).is_file()
            and ca and Path(ca).is_absolute() and Path(ca).is_file()
            and re.fullmatch('[a-fA-F0-9]{64}', leaf or '')):
        raise ValueError('Incomplete Windows signing configuration')
    return signer, ca, leaf.lower()


def verify(path, config):
    _, ca, leaf = config
    subprocess.run(['osslsigncode', 'verify', '-CAfile', ca,
                    '-require-leaf-hash', 'sha256:' + leaf, '-in', str(path)],
                   check=True, stdout=subprocess.DEVNULL)


def verify_content(original, signed):
    # PE32 and PE32+ differ in the location of their data directories.
    pe = struct.unpack_from('<I', original, 60)[0]
    opt = pe + 24
    magic = struct.unpack_from('<H', original, opt)[0]
    if original[pe:pe+4] != b'PE\0\0' or magic not in (0x10b, 0x20b):
        raise ValueError('Invalid PE image')
    cert = opt + (112 if magic == 0x20b else 96) + 32
    offset, size = struct.unpack_from('<II', signed, cert)
    if (original[cert:cert+8] != bytes(8) or offset != ((len(original) + 7) & ~7)
            or size < 8 or offset + size != len(signed)):
        raise ValueError('Unexpected certificate table')
    # Only the checksum, certificate directory, zero padding and signature may change.
    restored = bytearray(signed[:offset])
    for start, length in ((opt+64, 4), (cert, 8)):
        restored[start:start+length] = original[start:start+length]
    if restored != original.ljust(offset, b'\0'):
        raise ValueError('Signer changed executable content')


def sign(path, config):
    original = path.read_bytes()
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        result = Path(tmp) / path.name
        subprocess.run([config[0], str(path.resolve()), str(result.resolve())], check=True)
        if result.is_symlink() or not result.is_file():
            raise ValueError('Missing signed file')
        data = result.read_bytes()
        verify_content(original, data)
        verify(result, config)
        result.replace(path)
        return hashlib.sha256(data).hexdigest()


if __name__ == '__main__':
    # Called by NSIS before embedding the uninstaller in Setup.
    import sys
    settings = configuration()
    if not settings or len(sys.argv) != 2:
        raise SystemExit('Expected NSIS uninstaller and explicit signing configuration')
    sign(Path(sys.argv[1]), settings)
