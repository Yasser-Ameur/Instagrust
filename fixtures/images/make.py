"""Writes every image fixture of this folder. Needs ffmpeg on PATH.

Run from the repository root: python3 fixtures/images/make.py
"""

import pathlib
import struct
import subprocess
import sys
import zlib

HERE = pathlib.Path(__file__).resolve().parent


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", *args], check=True)


def png_chunk(kind, data):
    crc = zlib.crc32(kind + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def png_file(width, height, color_type, idat, bit_depth=8, extra_chunks=b""):
    ihdr = struct.pack(">IIBBBBB", width, height, bit_depth, color_type, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + extra_chunks
        + png_chunk(b"IDAT", idat)
        + png_chunk(b"IEND", b"")
    )


def extra():
    """The fixtures of the memory budget checks."""
    # A header claiming 7071 x 7071 RGBA at 16 bits per sample: under the 50 megapixel cap, but
    # its 400 MB of decoded pixels exceed the worker's memory budget.
    (HERE / "rgba16_7071.png").write_bytes(png_file(7071, 7071, 6, zlib.compress(bytes(4096), 9), bit_depth=16))
    # A real 16 x 16 RGB image carrying an iCCP chunk that inflates to 20 MiB.
    rows = b"".join(bytes([0]) + bytes([200, 100, 50]) * 16 for _ in range(16))
    iccp = png_chunk(b"iCCP", b"bomb\x00\x00" + zlib.compress(bytes(20 * 1024 * 1024), 9))
    (HERE / "iccp_bomb.png").write_bytes(png_file(16, 16, 2, zlib.compress(rows, 9), extra_chunks=iccp))


def segments(jpeg):
    """Yields (offset, marker, length) for each segment before the first SOS."""
    pos = 2
    while pos + 4 <= len(jpeg):
        marker = jpeg[pos + 1]
        length = struct.unpack(">H", jpeg[pos + 2 : pos + 4])[0]
        yield pos, marker, length
        if marker == 0xDA:
            return
        pos += 2 + length


def strip_to_bare_jpeg(jpeg):
    """Drops every APPn and COM segment so the fixture holds only what is inserted."""
    out = bytearray(jpeg[:2])
    for pos, marker, length in segments(jpeg):
        if marker == 0xDA:
            out += jpeg[pos:]
            return bytes(out)
        if 0xE0 <= marker <= 0xEF or marker == 0xFE:
            continue
        out += jpeg[pos : pos + 2 + length]
    raise ValueError("no SOS segment")


def tiff_ifd(entries, next_ifd, data_offset):
    """entries: list of (tag, type, count, value bytes). Values over 4 bytes go after the IFD."""
    head = struct.pack(">H", len(entries))
    extra = b""
    body = b""
    after = data_offset + 2 + 12 * len(entries) + 4
    for tag, kind, count, value in entries:
        if len(value) <= 4:
            body += struct.pack(">HHI", tag, kind, count) + value.ljust(4, b"\x00")
        else:
            body += struct.pack(">HHII", tag, kind, count, after + len(extra))
            extra += value
    return head + body + struct.pack(">I", next_ifd) + extra


def exif_segment(orientation, thumbnail):
    """A big endian Exif APP1 with Orientation, a GPS IFD and an IFD1 JPEG thumbnail."""
    rational = lambda n, d: struct.pack(">II", n, d)
    ifd0_offset = 8
    ifd0_len = 2 + 12 * 2 + 4
    gps_offset = ifd0_offset + ifd0_len
    gps_entries = [
        (0x0001, 2, 2, b"N\x00"),
        (0x0002, 5, 3, rational(46, 1) + rational(31, 1) + rational(0, 1)),
        (0x0003, 2, 2, b"E\x00"),
        (0x0004, 5, 3, rational(6, 1) + rational(34, 1) + rational(0, 1)),
    ]
    gps = tiff_ifd(gps_entries, 0, gps_offset)
    ifd1_offset = gps_offset + len(gps)
    ifd1_len = 2 + 12 * 2 + 4
    thumb_offset = ifd1_offset + ifd1_len
    ifd1 = tiff_ifd(
        [
            (0x0201, 4, 1, struct.pack(">I", thumb_offset)),
            (0x0202, 4, 1, struct.pack(">I", len(thumbnail))),
        ],
        0,
        ifd1_offset,
    )
    ifd0 = tiff_ifd(
        [
            (0x0112, 3, 1, struct.pack(">H", orientation)),
            (0x8825, 4, 1, struct.pack(">I", gps_offset)),
        ],
        ifd1_offset,
        ifd0_offset,
    )
    tiff = b"MM\x00\x2a" + struct.pack(">I", ifd0_offset) + ifd0 + gps + ifd1 + thumbnail
    payload = b"Exif\x00\x00" + tiff
    return b"\xff\xe1" + struct.pack(">H", len(payload) + 2) + payload


def app_segment(marker, payload):
    return bytes([0xFF, marker]) + struct.pack(">H", len(payload) + 2) + payload


def main():
    tmp = HERE / "tmp-thumb.jpg"

    # A 1200x800 smooth gradient: wide enough for the three widths 1080, 640 and 320.
    ffmpeg("-f", "lavfi", "-i", "gradients=s=1200x800:seed=7", "-frames:v", "1", "-q:v", "6",
           str(HERE / "landscape.jpg"))

    # A small RGBA PNG, narrower than every requested width.
    rows = []
    for y in range(120):
        row = bytearray()
        for x in range(160):
            row += bytes([x * 255 // 159, y * 255 // 119, 128, 200])
        rows.append(b"\x00" + bytes(row))
    small = png_file(160, 120, 6, zlib.compress(b"".join(rows), 9))
    (HERE / "small.png").write_bytes(small)

    # 64x32 RGBA: the left half fully transparent black, the right half opaque red.
    rows = []
    for y in range(32):
        row = bytearray()
        for x in range(64):
            row += bytes([0, 0, 0, 0]) if x < 32 else bytes([255, 0, 0, 255])
        rows.append(bytes([0]) + bytes(row))
    (HERE / "alpha.png").write_bytes(png_file(64, 32, 6, zlib.compress(b"".join(rows), 9)))

    # The same PNG with the CRC of its IDAT chunk flipped.
    bad = bytearray(small)
    idat = bad.find(b"IDAT")
    length = struct.unpack(">I", bad[idat - 4 : idat])[0]
    bad[idat + 4 + length + 3] ^= 0x01
    (HERE / "bad_crc.png").write_bytes(bytes(bad))

    # A PNG header claiming 100000 x 100000 pixels over a few bytes of compressed data.
    bomb = png_file(100000, 100000, 2, zlib.compress(b"\x00" * 4096, 9))
    (HERE / "bomb.png").write_bytes(bomb)

    # 8000 x 8000 pixels (64 megapixels, over the 50 megapixel cap) whose 192 MB of pixels would
    # fit the decoder's own 512 MiB allocation limit, over a few bytes of compressed data.
    bomb = png_file(8000, 8000, 2, zlib.compress(b"\x00" * 4096, 9))
    (HERE / "bomb_64mp.png").write_bytes(bomb)

    # A real 16x16 JPEG whose SOF0 claims 65000 x 65000 pixels.
    ffmpeg("-f", "lavfi", "-i", "color=gray:s=16x16", "-frames:v", "1", str(tmp))
    jpeg = bytearray(strip_to_bare_jpeg(tmp.read_bytes()))
    for pos, marker, _ in segments(bytes(jpeg)):
        if marker == 0xC0:
            jpeg[pos + 5 : pos + 9] = struct.pack(">HH", 65000, 65000)
    (HERE / "bomb.jpg").write_bytes(bytes(jpeg))

    # A 64x32 JPEG, red on the left and blue on the right, carrying Exif orientation 6
    # (rotate 90 degrees clockwise), a GPS position, an Exif thumbnail, an ICC segment and a comment.
    ffmpeg("-f", "lavfi", "-i", "color=gray:s=8x8", "-frames:v", "1", str(tmp))
    thumbnail = strip_to_bare_jpeg(tmp.read_bytes())
    base = HERE / "tmp-base.jpg"
    ffmpeg("-f", "lavfi", "-i", "color=red:s=32x32[a];color=blue:s=32x32[b];[a][b]hstack",
           "-frames:v", "1", "-q:v", "2", str(base))
    bare = strip_to_bare_jpeg(base.read_bytes())
    icc = app_segment(0xE2, b"ICC_PROFILE\x00\x01\x01" + b"fixture icc bytes" * 4)
    comment = app_segment(0xFE, b"fixture comment: private note")
    tagged = bare[:2] + exif_segment(6, thumbnail) + icc + comment + bare[2:]
    (HERE / "orient6_gps.jpg").write_bytes(tagged)

    # A JPEG cut in the middle of its entropy coded data.
    ffmpeg("-f", "lavfi", "-i", "gradients=s=320x240:seed=3", "-frames:v", "1", "-q:v", "4", str(base))
    whole = base.read_bytes()
    (HERE / "truncated.jpg").write_bytes(whole[: len(whole) * 6 // 10])

    # Plain text under a .jpg name, and a real 1x1 GIF, a format outside the allowlist.
    (HERE / "wrong_magic.jpg").write_bytes(b"this file is text, not an image\n" * 4)
    gif = (b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff"
           b"!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;")
    (HERE / "tiny.gif").write_bytes(gif)

    # A still WebP and an animated WebP of three frames.
    ffmpeg("-f", "lavfi", "-i", "gradients=s=64x48:seed=5", "-frames:v", "1", "-c:v", "libwebp",
           str(HERE / "still.webp"))
    ffmpeg("-f", "lavfi", "-i", "testsrc=s=16x16:r=10:d=0.3", "-c:v", "libwebp_anim", "-loop", "0",
           str(HERE / "animated.webp"))

    tmp.unlink()
    base.unlink()


if __name__ == "__main__":
    # `make.py extra` writes only the memory budget fixtures, leaving the others' bytes alone.
    if sys.argv[1:] == ["extra"]:
        extra()
    else:
        main()
        extra()
