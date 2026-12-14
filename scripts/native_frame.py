"""Check the exact RGBA8 PNG profile and atomic receipt emitted by capture.rs."""
import hashlib
import json
import re
import struct
import zlib


def verify_png(stream, width, height):
    """Check all chunk CRCs and filtered rows without allocating a full framebuffer."""
    digest = hashlib.sha256()

    def read(size):
        data = stream.read(size)
        if len(data) != size:
            raise ValueError('Truncated capture PNG')
        digest.update(data)
        return data

    if read(8) != b'\x89PNG\r\n\x1a\n':
        raise ValueError('Capture is not a PNG')
    decoder = zlib.decompressobj()
    stride = 1 + width * 4
    expected = stride * height
    decoded = 0
    header = struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0)
    first = True
    while True:
        length, kind = struct.unpack('>I4s', read(8))
        crc = zlib.crc32(kind)
        if first:
            if kind != b'IHDR' or length != len(header) or read(length) != header:
                raise ValueError('Invalid native PNG format or dimensions')
            crc = zlib.crc32(header, crc)
            first = False
        elif kind == b'IDAT':
            while length:
                data = read(min(length, 65536))
                length -= len(data)
                crc = zlib.crc32(data, crc)
                while data:
                    try:
                        rows = decoder.decompress(data, min(65536, expected - decoded + 1))
                    except zlib.error as error:
                        raise ValueError('Invalid capture PNG compression') from error
                    if decoder.unused_data or decoded + len(rows) > expected:
                        raise ValueError('Excess capture PNG data')
                    # Only the first byte of each scanline is a filter selector.
                    first_filter = -decoded % stride
                    if any(value > 4 for value in rows[first_filter::stride]):
                        raise ValueError('Invalid capture PNG filter')
                    decoded += len(rows)
                    data = decoder.unconsumed_tail
        elif kind != b'IEND' or length:
            raise ValueError('Unexpected native PNG chunk')
        if read(4) != struct.pack('>I', crc):
            raise ValueError('Invalid capture PNG checksum')
        if kind == b'IEND':
            if not decoder.eof or decoded != expected or stream.read(1):
                raise ValueError('Incomplete or trailing capture PNG data')
            return digest.hexdigest()


def verified_capture(directory, capture):
    if capture.get('native_preview') is not True:
        raise ValueError('Capture did not originate from the native Preview window')
    generation = capture.get('generation')
    if not isinstance(generation, str) or not re.fullmatch('[0-9a-f]{32}-[0-9a-f]{8}-[0-9a-f]{16}', generation):
        raise ValueError('Invalid capture generation')
    image = directory / f'native-capture-{generation}.png'
    receipt = directory / 'native-frame.json'
    if image.name != capture.get('image'):
        raise ValueError('Capture artifact name does not match its generation')
    for path in (receipt, image):
        if path.is_symlink() or not path.is_file():
            raise ValueError('Expected regular capture receipt and image files')
    # Allow encoding overhead beyond the 128 MB raw RGBA buffer.
    if image.stat().st_size > 160 * 1024 * 1024:
        raise ValueError('Oversized native capture')
    width, height = capture.get('width'), capture.get('height')
    if (not all(type(n) is int and 0 < n <= 16384 for n in (width, height))
            or width * height > 32_000_000):
        raise ValueError('Invalid capture dimensions')
    retained = capture.get('retained')
    if (type(capture.get('capture_format')) is not int or capture['capture_format'] != 1
            or capture.get('phase') != 'complete'
            or not isinstance(capture.get('viewport'), str) or not capture['viewport']
            or not isinstance(capture.get('request_id'), str) or not capture['request_id']
            or not isinstance(retained, list) or not 1 <= len(retained) <= 2
            or retained[-1] != {'image': image.name, 'sha256': capture.get('sha256')}):
        raise ValueError('Incomplete native capture receipt')
    with image.open('rb') as stream:
        if verify_png(stream, width, height) != capture.get('sha256'):
            raise ValueError('Capture artifact SHA-256 does not match the receipt')
        size = stream.tell()
    with receipt.open('rb') as stream:
        raw = stream.read(16385)
    if len(raw) > 16384 or json.loads(raw) != capture:
        raise ValueError('Published capture receipt differs from the diagnostic response')
    return size
