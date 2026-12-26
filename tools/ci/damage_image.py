#!/usr/bin/env python3
"""Write damaged copies of a disk image, for the loaders' negative tests.

os-qemu boots each copy and expects the loader to stop with one named error
(ADR 0004, "Failure behaviour"; KOS-104, KOS-106). `mkimage` refuses to build
most of these images, so they are made from a good one.

Usage: damage_image.py IMAGE MANIFEST OUT_DIR

It writes OUT_DIR/<name>.img for every name in DAMAGE. Offsets come from the
manifest `mkimage` wrote and from the boot map layout in ADR 0004; a check
that does not hold (a moved field, a digest that is not where it should be)
is an error, so a layout change cannot turn a negative test into a no-op.
"""

from __future__ import annotations

import hashlib
import json
import struct
import sys
from pathlib import Path

SECTOR = 512
MAX_CMDLINE = 4096
KERNEL, INITRD, CMDLINE = "KERNEL.ELF", "INITRD.IMG", "CMDLINE.TXT"
# Boot-map record order (ADR 0004): 48 bytes each, from byte 16.
RECORDS = (KERNEL, INITRD, CMDLINE)


class Image:
    def __init__(self, data: bytes, manifest: dict) -> None:
        self.data = bytearray(data)
        self.map = manifest["boot_map"]["lba"] * SECTOR
        self.files = {f["path"].rsplit("\\", 1)[1]: f for f in manifest["files"]}
        if self.data[self.map : self.map + 8] != b"FZKBMAP1":
            raise ValueError("no boot map where the manifest says")
        for name in RECORDS:
            if self.record(name)[2] != hashlib.sha256(self.content(name)).digest():
                raise ValueError(f"{name}: boot map and file contents disagree")

    def record_at(self, name: str) -> int:
        return self.map + 16 + 48 * RECORDS.index(name)

    def record(self, name: str) -> tuple[int, int, bytes]:
        """(LBA, length, SHA-256) from the boot map."""
        return struct.unpack_from("<QQ32s", self.data, self.record_at(name))

    def set_record(self, name: str, lba: int, length: int, digest: bytes) -> None:
        struct.pack_into("<QQ32s", self.data, self.record_at(name), lba, length, digest)

    def start(self, name: str) -> int:
        return self.files[name]["first_lba"] * SECTOR

    def content(self, name: str) -> bytes:
        start = self.start(name)
        return bytes(self.data[start : start + self.record(name)[1]])

    def flip(self, name: str, offset: int) -> None:
        """Change one byte of a file and leave the boot map alone."""
        self.data[self.start(name) + offset] ^= 0xFF

    def set_fat_size(self, name: str, old: int, new: int) -> None:
        """Change the size in the file's FAT32 directory entry."""
        stem, ext = name.split(".")
        short = f"{stem:<8}{ext:<3}".encode()
        at = [i for i in range(0, len(self.data) - 32, 32) if self.data[i : i + 11] == short]
        at = [i for i in at if struct.unpack_from("<I", self.data, i + 28)[0] == old]
        if len(at) != 1:
            raise ValueError(f"{name}: {len(at)} directory entries of {old} bytes, want 1")
        struct.pack_into("<I", self.data, at[0] + 28, new)


def stale_kernel(i: Image) -> None:
    i.flip(KERNEL, 4096)


def stale_initrd(i: Image) -> None:
    i.flip(INITRD, 0)


def no_kernel(i: Image) -> None:
    i.set_record(KERNEL, 0, 0, bytes(32))


def bad_map(i: Image) -> None:
    i.data[i.map] ^= 0xFF


def kernel_past_end(i: Image) -> None:
    _, length, digest = i.record(KERNEL)
    i.set_record(KERNEL, len(i.data) // SECTOR + 2048, length, digest)


def kernel_too_large(i: Image) -> None:
    lba, _, digest = i.record(KERNEL)
    i.set_record(KERNEL, lba, (512 << 20) + 1, digest)


def cmdline_not_utf8(i: Image) -> None:
    """Both paths: the file changes and the boot map is updated to match."""
    i.data[i.start(CMDLINE)] = 0xFF
    lba, length, _ = i.record(CMDLINE)
    i.set_record(CMDLINE, lba, length, hashlib.sha256(i.content(CMDLINE)).digest())


def cmdline_too_long(i: Image) -> None:
    """Both paths: one byte over the limit, in the FAT and the boot map."""
    lba, old, _ = i.record(CMDLINE)
    new = MAX_CMDLINE + 1
    i.set_fat_size(CMDLINE, old, new)
    i.set_record(CMDLINE, lba, new, bytes(32))
    i.set_record(CMDLINE, lba, new, hashlib.sha256(i.content(CMDLINE)).digest())


def write_sparse(path: Path, data: bytes) -> None:
    """Write `data`, leaving holes for zeros: an image is mostly empty."""
    step = 1 << 20
    with path.open("wb") as f:
        for at in range(0, len(data), step):
            chunk = data[at : at + step]
            if any(chunk):
                f.seek(at)
                f.write(chunk)
        f.truncate(len(data))


DAMAGE = {
    "stale-kernel": stale_kernel,
    "stale-initrd": stale_initrd,
    "no-kernel": no_kernel,
    "bad-map": bad_map,
    "kernel-past-end": kernel_past_end,
    "kernel-too-large": kernel_too_large,
    "cmdline-not-utf8": cmdline_not_utf8,
    "cmdline-too-long": cmdline_too_long,
}


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    image, manifest, out = Path(argv[0]), Path(argv[1]), Path(argv[2])
    good, layout = image.read_bytes(), json.loads(manifest.read_text())
    for name, damage in DAMAGE.items():
        copy = Image(good, layout)
        damage(copy)
        write_sparse(out / f"{name}.img", bytes(copy.data))
        print(f"{name}: written")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
