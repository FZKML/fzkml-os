#!/usr/bin/env python3
"""Reference model of the proposed boot manifest (KOS-702, #98).

PROPOSAL, NOT IN USE. No loader reads this format and nothing in the build
or boot path calls this file. It exists so docs/proposals/verified-boot.md
can be reviewed against something that runs, and so a later Rust parser has
an independently written encoder and checker to be tested against.

    boot_manifest.py payload --kernel K [--initrd I] [--cmdline C]
        --version N --floor N --profile development --key-id HEX --out P
    boot_manifest.py attach --payload P --signature S --out MANIFEST.BIN
    boot_manifest.py dev-sign ... --out MANIFEST.BIN
    boot_manifest.py check MANIFEST.BIN --kernel K [--initrd I] [--cmdline C]

`payload` writes the exact bytes an offline signer signs; `attach` adds the
64-byte signature it returns. This tool never holds a production key: the
only private keys it can use are the development keys below, which are
derived from a published string and protect nothing.

The Ed25519 code follows RFC 8032. It is slow and not constant time, so it
must never handle a secret that matters.
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import pathlib
import struct
import sys

MAGIC = b"FZKMANIF"
VERSION = 1
HEADER = struct.Struct("<8s6IQQ16s")  # 64 bytes
ENTRY = struct.Struct("<IIQ32s")  # 48 bytes
TRAILER = struct.Struct("<I32s64s")  # 100 bytes
SIGNATURE_LEN = 64
# Prefixed to the signed bytes, so a signature made for this purpose can
# never be valid for another one.
DOMAIN = b"FZKML boot manifest v1".ljust(32, b"\0")
KEY_DOMAIN = b"FZKML boot key v1".ljust(32, b"\0")

ALG_ED25519 = 1
# ELF e_machine values, so there is no second architecture numbering.
MACHINE_X86_64 = 62
PRODUCTION, DEVELOPMENT = 1, 2
PROFILES = {"production": PRODUCTION, "development": DEVELOPMENT}
KERNEL, INITRAMFS, CMDLINE = 1, 2, 3
KINDS = {KERNEL: "kernel", INITRAMFS: "initramfs", CMDLINE: "cmdline"}
MAX_ENTRIES = len(KINDS)
MIN_LEN = HEADER.size + ENTRY.size + TRAILER.size
MAX_LEN = HEADER.size + MAX_ENTRIES * ENTRY.size + TRAILER.size

# In the order they are checked; the first that fails is reported.
ERRORS = (
    "BadLength", "BadMagic", "UnsupportedVersion", "BadEntryCount", "BadSignedSize",
    "UnsupportedAlgorithm", "UnknownKey", "BadSignature",
    # From here on every byte read is authenticated.
    "ReservedNotZero", "WrongMachine", "WrongProfile", "BadImageVersion", "BadFloor",
    "UnknownKind", "BadEntryOrder", "MissingKernel",
    "RollbackUnavailable", "Rollback",
    "FileMissing", "FileNotListed", "FileSize", "FileDigest",
)


class Refused(Exception):
    """The image must not boot. `code` is stable; `name` is in ERRORS."""

    def __init__(self, name: str, detail: str = "") -> None:
        self.name, self.code = name, ERRORS.index(name) + 1
        super().__init__(f"MANIFEST-REJECT {self.code} {name}" + (f": {detail}" if detail else ""))


# --- Ed25519 (RFC 8032) ----------------------------------------------------

P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
SQRT_M1 = pow(2, (P - 1) // 4, P)
IDENTITY = (0, 1, 1, 0)


def _add(p, q):
    a = (p[1] - p[0]) * (q[1] - q[0]) % P
    b = (p[1] + p[0]) * (q[1] + q[0]) % P
    c, d = 2 * p[3] * q[3] * D % P, 2 * p[2] * q[2] % P
    e, f, g, h = b - a, d - c, d + c, b + a
    return e * f % P, g * h % P, f * g % P, e * h % P


def _mul(s: int, p):
    q = IDENTITY
    while s:
        if s & 1:
            q = _add(q, p)
        p = _add(p, p)
        s >>= 1
    return q


def _same(p, q) -> bool:
    return (p[0] * q[2] - q[0] * p[2]) % P == 0 and (p[1] * q[2] - q[1] * p[2]) % P == 0


def _encode(p) -> bytes:
    z = pow(p[2], P - 2, P)
    x, y = p[0] * z % P, p[1] * z % P
    return (y | (x & 1) << 255).to_bytes(32, "little")


def _decode(b: bytes):
    """The point `b` encodes, or None. Non-canonical encodings are refused."""
    y = int.from_bytes(b, "little")
    sign, y = y >> 255, y & (1 << 255) - 1
    if y >= P:
        return None
    x2 = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(x2, (P + 3) // 8, P)
    if (x * x - x2) % P:
        x = x * SQRT_M1 % P
    if (x * x - x2) % P or (x == 0 and sign):
        return None
    if x & 1 != sign:
        x = P - x
    return x, y, 1, x * y % P


BASE = _decode((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))


def _hash(*parts: bytes) -> int:
    return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little")


def _expand(seed: bytes) -> tuple[int, bytes]:
    h = hashlib.sha512(seed).digest()
    return int.from_bytes(h[:32], "little") & (1 << 254) - 8 | 1 << 254, h[32:]


def public_key(seed: bytes) -> bytes:
    return _encode(_mul(_expand(seed)[0], BASE))


def sign(seed: bytes, message: bytes) -> bytes:
    a, prefix = _expand(seed)
    public = _encode(_mul(a, BASE))
    r = _hash(prefix, message) % L
    big_r = _encode(_mul(r, BASE))
    s = (r + _hash(big_r, public, message) * a) % L
    return big_r + s.to_bytes(32, "little")


def verify_signature(public: bytes, message: bytes, signature: bytes) -> bool:
    """Strict: canonical S and points, and no small-order key or R."""
    if len(public) != 32 or len(signature) != SIGNATURE_LEN:
        return False
    a, r = _decode(public), _decode(signature[:32])
    s = int.from_bytes(signature[32:], "little")
    if a is None or r is None or s >= L or any(_same(_mul(8, p), IDENTITY) for p in (a, r)):
        return False
    h = _hash(signature[:32], public, message) % L
    return _same(_mul(s, BASE), _add(r, _mul(h, a)))


# --- Keys ------------------------------------------------------------------


@dataclasses.dataclass(frozen=True)
class Anchor:
    """A public key a loader is built with, and the one profile it may sign."""

    public: bytes
    profile: int

    @property
    def key_id(self) -> bytes:
        return key_id(self.public)


def key_id(public: bytes) -> bytes:
    return hashlib.sha256(KEY_DOMAIN + struct.pack("<I", ALG_ED25519) + public).digest()


def dev_seed(n: int) -> bytes:
    """A development private key. Published on purpose: it is no secret."""
    return hashlib.sha256(b"FZKML DEVELOPMENT KEY, NOT A SECRET %d" % n).digest()


def dev_anchor(n: int) -> Anchor:
    return Anchor(public_key(dev_seed(n)), DEVELOPMENT)


# --- The manifest ----------------------------------------------------------


def payload(files: dict[int, bytes], image_version: int, floor: int, profile: int, key: bytes,
            machine: int = MACHINE_X86_64) -> bytes:
    """Everything before the signature: header, entries, algorithm, key ID."""
    entries = b"".join(
        ENTRY.pack(kind, 0, len(data), hashlib.sha256(data).digest())
        for kind, data in sorted(files.items())
    )
    header = HEADER.pack(MAGIC, VERSION, HEADER.size + len(entries), len(files), machine,
                         profile, 0, image_version, floor, bytes(16))
    return header + entries + struct.pack("<I", ALG_ED25519) + key


@dataclasses.dataclass(frozen=True)
class Image:
    """What a verified manifest says about its image."""

    version: int
    floor: int


def raised_floor(stored: int, confirmed: Image) -> int:
    """The stored floor after `confirmed` has booted and been confirmed."""
    return max(stored, confirmed.floor)


def signed_message(body: bytes) -> bytes:
    return DOMAIN + body


def verify(manifest: bytes, files: dict[int, bytes], anchors: tuple[Anchor, ...],
           stored_floor: int | None, builtin_floor: int = 1,
           machine: int = MACHINE_X86_64) -> Image:
    """The image's version and floor, or `Refused`. There is no third outcome.

    An image older than either floor is refused. `stored_floor` is None when
    the store that keeps it could not be read, which refuses every image.
    The image's own floor changes nothing here: it is what the system raises
    the stored floor to once this image is confirmed.
    """
    if not MIN_LEN <= len(manifest) <= MAX_LEN:
        raise Refused("BadLength", str(len(manifest)))
    (magic, version, signed, count, got_machine, profile, reserved, image_version, floor,
     reserved2) = HEADER.unpack_from(manifest)
    if magic != MAGIC:
        raise Refused("BadMagic")
    if version != VERSION:
        raise Refused("UnsupportedVersion", str(version))
    if not 1 <= count <= MAX_ENTRIES:
        raise Refused("BadEntryCount", str(count))
    if signed != HEADER.size + count * ENTRY.size or len(manifest) != signed + TRAILER.size:
        raise Refused("BadSignedSize", str(signed))
    algorithm, wanted, signature = TRAILER.unpack_from(manifest, signed)
    if algorithm != ALG_ED25519:
        raise Refused("UnsupportedAlgorithm", str(algorithm))
    anchor = next((a for a in anchors if a.key_id == wanted), None)
    if anchor is None:
        raise Refused("UnknownKey", wanted.hex())
    if not verify_signature(anchor.public, signed_message(manifest[:-SIGNATURE_LEN]), signature):
        raise Refused("BadSignature")

    entries = [ENTRY.unpack_from(manifest, HEADER.size + i * ENTRY.size) for i in range(count)]
    if reserved or any(reserved2) or any(e[1] for e in entries):
        raise Refused("ReservedNotZero")
    if got_machine != machine:
        raise Refused("WrongMachine", str(got_machine))
    if profile != anchor.profile:
        raise Refused("WrongProfile", str(profile))
    if image_version == 0:
        raise Refused("BadImageVersion")
    if not 1 <= floor <= image_version:
        # Above its own version, confirming the image would lock it out.
        raise Refused("BadFloor", f"{floor}, version {image_version}")
    kinds = [e[0] for e in entries]
    if any(k not in KINDS for k in kinds):
        raise Refused("UnknownKind", str(kinds))
    if any(a >= b for a, b in zip(kinds, kinds[1:])):
        raise Refused("BadEntryOrder", str(kinds))
    if kinds[0] != KERNEL:
        raise Refused("MissingKernel")
    if stored_floor is None:
        raise Refused("RollbackUnavailable")
    if image_version < (lowest := max(stored_floor, builtin_floor)):
        raise Refused("Rollback", f"{image_version} < {lowest}")
    for kind, _, size, digest in entries:
        if kind not in files:
            raise Refused("FileMissing", KINDS[kind])
        if len(files[kind]) != size:
            raise Refused("FileSize", KINDS[kind])
        if hashlib.sha256(files[kind]).digest() != digest:
            raise Refused("FileDigest", KINDS[kind])
    if extra := sorted(set(files) - set(kinds)):
        raise Refused("FileNotListed", KINDS[extra[0]])
    return Image(image_version, floor)


# --- Command line ----------------------------------------------------------


def _files(a: argparse.Namespace) -> dict[int, bytes]:
    given = {KERNEL: a.kernel, INITRAMFS: a.initrd, CMDLINE: a.cmdline}
    return {k: p.read_bytes() for k, p in given.items() if p}


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description="Proposed boot manifest (KOS-702); not in use.")
    sub = ap.add_subparsers(dest="cmd", required=True)
    cmds = {n: sub.add_parser(n) for n in ("payload", "attach", "dev-sign", "check")}
    for n in ("payload", "dev-sign", "check"):
        cmds[n].add_argument("--kernel", type=pathlib.Path, required=True)
        cmds[n].add_argument("--initrd", type=pathlib.Path)
        cmds[n].add_argument("--cmdline", type=pathlib.Path)
    for n in ("payload", "dev-sign"):
        cmds[n].add_argument("--version", type=int, required=True)
        cmds[n].add_argument("--floor", type=int, required=True)
    for n in ("payload", "attach", "dev-sign"):
        cmds[n].add_argument("--out", type=pathlib.Path, required=True)
    for n in ("dev-sign", "check"):
        cmds[n].add_argument("--dev-key", type=int, default=0)
    cmds["payload"].add_argument("--profile", choices=PROFILES, required=True)
    cmds["payload"].add_argument("--key-id", type=bytes.fromhex, required=True)
    cmds["attach"].add_argument("--payload", type=pathlib.Path, required=True)
    cmds["attach"].add_argument("--signature", type=pathlib.Path, required=True)
    cmds["check"].add_argument("manifest", type=pathlib.Path)
    cmds["check"].add_argument("--stored-floor", type=int, default=1)
    a = ap.parse_args(argv)
    if a.cmd in ("payload", "dev-sign") and not 1 <= a.floor <= a.version < 1 << 64:
        ap.error("needs 1 <= --floor <= --version")
    if a.cmd == "payload":
        if len(a.key_id) != 32:
            ap.error("--key-id takes 64 hexadecimal digits")
        body = payload(_files(a), a.version, a.floor, PROFILES[a.profile], a.key_id)
        a.out.write_bytes(signed_message(body))
    elif a.cmd == "attach":
        message, signature = a.payload.read_bytes(), a.signature.read_bytes()
        if not message.startswith(DOMAIN) or len(signature) != SIGNATURE_LEN:
            ap.error("not a payload of this tool, or not a 64-byte signature")
        a.out.write_bytes(message[len(DOMAIN):] + signature)
    elif a.cmd == "dev-sign":
        body = payload(_files(a), a.version, a.floor, DEVELOPMENT, dev_anchor(a.dev_key).key_id)
        a.out.write_bytes(body + sign(dev_seed(a.dev_key), signed_message(body)))
    else:
        try:
            image = verify(a.manifest.read_bytes(), _files(a), (dev_anchor(a.dev_key),), a.stored_floor)
        except Refused as e:
            print(e)
            return 1
        print(f"manifest ok: development profile, version {image.version}, floor {image.floor}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
