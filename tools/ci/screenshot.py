#!/usr/bin/env python3
"""Check a harness screenshot and convert it to PNG (KOS-108).

    screenshot.py IN.ppm OUT.png

QEMU's screendump writes binary PPM (P6). This fails unless the image holds
at least two colours and some pixels lit like console text, so a blank or
uniformly cleared screen does not count as "the banner is on screen". It
then writes OUT.png, with no dependency beyond the standard library.
"""
import struct
import sys
import zlib


def read_ppm(path):
    data = open(path, "rb").read()
    fields, pos = [], 0
    while len(fields) < 4:
        while data[pos : pos + 1].isspace():
            pos += 1
        if data[pos : pos + 1] == b"#":
            pos = data.index(b"\n", pos) + 1
            continue
        end = pos
        while not data[end : end + 1].isspace():
            end += 1
        fields.append(data[pos:end])
        pos = end
    magic, width, height, maxval = fields[0], int(fields[1]), int(fields[2]), int(fields[3])
    if magic != b"P6" or maxval != 255:
        sys.exit(f"{path}: not an 8-bit binary PPM")
    pixels = data[pos + 1 : pos + 1 + width * height * 3]
    if len(pixels) != width * height * 3:
        sys.exit(f"{path}: truncated")
    return width, height, pixels


def png(width, height, pixels):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    row = width * 3
    raw = b"".join(b"\x00" + pixels[y * row : (y + 1) * row] for y in range(height))
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    width, height, pixels = read_ppm(sys.argv[1])
    colours = {pixels[i : i + 3] for i in range(0, len(pixels), 3)}
    lit = sum(1 for i in range(0, len(pixels), 3) if min(pixels[i : i + 3]) >= 0xA0)
    print(f"{sys.argv[1]}: {width}x{height}, {len(colours)} colours, {lit} text-lit pixels")
    if len(colours) < 2 or lit < 100:
        sys.exit(f"{sys.argv[1]}: screen looks blank")
    open(sys.argv[2], "wb").write(png(width, height, pixels))


if __name__ == "__main__":
    main()
