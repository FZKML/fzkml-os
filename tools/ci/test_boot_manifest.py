"""Tests for boot_manifest.py, the reference model of a proposed format."""

from __future__ import annotations

import concurrent.futures
import hashlib
import pathlib
import struct
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import boot_manifest as bm  # noqa: E402

FILES = {bm.KERNEL: b"kernel bytes", bm.INITRAMFS: b"initramfs bytes", bm.CMDLINE: b"quiet\n"}
ANCHORS = (bm.dev_anchor(0), bm.dev_anchor(1))


def resign(body: bytes, key: int = 0) -> bytes:
    return body + bm.sign(bm.dev_seed(key), bm.signed_message(body))


def make(files=None, version=5, floor=4, profile=bm.DEVELOPMENT, key=0, **kw) -> bytes:
    files = FILES if files is None else files
    return resign(bm.payload(files, version, floor, profile, bm.dev_anchor(key).key_id, **kw), key)


GOOD = make()


def accepted_flips(byte: int) -> list[int]:
    """The bits of `byte` whose change GOOD survives; there must be none."""
    accepted = []
    for bit in range(8):
        bad = bytearray(GOOD)
        bad[byte] ^= 1 << bit
        try:
            bm.verify(bytes(bad), FILES, ANCHORS, 1)
        except bm.Refused:
            continue
        accepted.append(byte * 8 + bit)
    return accepted


class Case(unittest.TestCase):
    def refused(self, name, manifest=GOOD, files=FILES, anchors=ANCHORS, floor=1, **kw):
        with self.assertRaises(bm.Refused) as e:
            bm.verify(manifest, files, anchors, floor, **kw)
        self.assertEqual(e.exception.name, name, str(e.exception))


class Ed25519(Case):
    def test_rfc_8032_vectors(self):
        # RFC 8032, section 7.1, tests 1 to 3: seed, public key, message, signature.
        for seed, public, message, signature in (
            ("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
             "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", "",
             "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"),
            ("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
             "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c", "72",
             "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"),
            ("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
             "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025", "af82",
             "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a"),
        ):
            seed, public, message, signature = map(
                bytes.fromhex, (seed, public, message, signature))
            self.assertEqual(bm.public_key(seed), public)
            self.assertEqual(bm.sign(seed, message), signature)
            self.assertTrue(bm.verify_signature(public, message, signature))
            self.assertFalse(bm.verify_signature(public, message + b"x", signature))

    def test_a_malleated_signature_is_refused(self):
        s = int.from_bytes(GOOD[-32:], "little") + bm.L
        self.refused("BadSignature", GOOD[:-32] + s.to_bytes(32, "little"))

    def test_small_order_points_are_refused(self):
        # With the identity as key, R = [s]B satisfies the plain equation for
        # any message; the strict check must refuse it.
        identity = bm._encode(bm.IDENTITY)
        r = bm._encode(bm._mul(7, bm.BASE))
        self.assertFalse(bm.verify_signature(identity, b"any", r + (7).to_bytes(32, "little")))


class Accepts(Case):
    def test_good_manifests(self):
        self.assertEqual(bm.verify(GOOD, FILES, ANCHORS, 5), bm.Image(5, 4))
        kernel_only = {bm.KERNEL: b"k"}
        self.assertEqual(bm.verify(make(kernel_only), kernel_only, ANCHORS, 1), bm.Image(5, 4))

    def test_layout_is_pinned(self):
        self.assertEqual((bm.HEADER.size, bm.ENTRY.size, bm.TRAILER.size), (64, 48, 100))
        self.assertEqual(len(GOOD), bm.MAX_LEN)
        self.assertEqual(hashlib.sha256(GOOD).hexdigest(), GOLDEN)

    def test_rotation_accepts_either_embedded_key(self):
        self.assertEqual(bm.verify(make(key=1), FILES, ANCHORS, 1), bm.Image(5, 4))
        # A loader without the retired key refuses what it signed.
        self.refused("UnknownKey", GOOD, anchors=ANCHORS[1:])


class Tampering(Case):
    def test_every_single_bit_flip_is_refused(self):
        with concurrent.futures.ProcessPoolExecutor() as pool:
            accepted = [i for found in pool.map(accepted_flips, range(len(GOOD))) for i in found]
        self.assertEqual(accepted, [])

    def test_every_length_but_the_right_one_is_refused(self):
        for n in range(len(GOOD)):
            with self.assertRaises(bm.Refused, msg=f"length {n}"):
                bm.verify(GOOD[:n], FILES, ANCHORS, 1)
        self.refused("BadLength", GOOD + b"\0")
        kernel_only = {bm.KERNEL: b"k"}
        self.refused("BadSignedSize", make(kernel_only) + b"\0", kernel_only)

    def test_changed_files(self):
        for kind, data in FILES.items():
            self.refused("FileDigest", files={**FILES, kind: bytes([data[0] ^ 1]) + data[1:]})
            self.refused("FileSize", files={**FILES, kind: data + b"\0"})
            self.refused("FileMissing", files={k: v for k, v in FILES.items() if k != kind})

    def test_an_added_file_is_refused(self):
        listed = {bm.KERNEL: FILES[bm.KERNEL]}
        for kind in (bm.INITRAMFS, bm.CMDLINE):
            self.refused("FileNotListed", make(listed), {**listed, kind: FILES[kind]})

    def test_files_cannot_swap_roles(self):
        swapped = {**FILES, bm.KERNEL: FILES[bm.INITRAMFS], bm.INITRAMFS: FILES[bm.KERNEL]}
        with self.assertRaises(bm.Refused):
            bm.verify(GOOD, swapped, ANCHORS, 1)

    def test_a_signature_without_the_domain_is_refused(self):
        body = GOOD[:-64]
        self.refused("BadSignature", body + bm.sign(bm.dev_seed(0), body))


class Malformed(Case):
    """Correctly signed but wrong: a signature does not excuse bad contents."""

    def patched(self, offset, fmt, value):
        body = bytearray(GOOD[:-64])
        struct.pack_into(fmt, body, offset, value)
        return resign(bytes(body))

    def test_framing(self):
        self.refused("BadLength", b"")
        self.refused("BadMagic", self.patched(0, "<8s", b"FZKBMAP1"))
        self.refused("UnsupportedVersion", self.patched(8, "<I", 2))
        for count in (0, 4, 2**32 - 1):
            self.refused("BadEntryCount", self.patched(16, "<I", count))
        for size in (0, 207, 2**32 - 1):
            self.refused("BadSignedSize", self.patched(12, "<I", size))

    def test_header_fields(self):
        self.refused("ReservedNotZero", self.patched(28, "<I", 1))
        self.refused("ReservedNotZero", self.patched(63, "<B", 1))
        self.refused("ReservedNotZero", self.patched(64 + 4, "<I", 1))
        self.refused("WrongMachine", self.patched(20, "<I", 183))
        self.refused("ReservedNotZero", self.patched(48, "<B", 1))
        self.refused("BadImageVersion", self.patched(32, "<Q", 0))
        for floor in (0, 6, 2**64 - 1):
            self.refused("BadFloor", self.patched(40, "<Q", floor))

    def test_entries(self):
        self.refused("UnknownKind", self.patched(64 + 96, "<I", 9))
        self.refused("BadEntryOrder", self.patched(64 + 48, "<I", bm.KERNEL))
        no_kernel = {bm.INITRAMFS: b"i", bm.CMDLINE: b"c"}
        self.refused("MissingKernel", make(no_kernel), no_kernel)

    def test_algorithm(self):
        self.refused("UnsupportedAlgorithm", self.patched(64 + 144, "<I", 0))


class Policy(Case):
    def test_no_anchor_accepts_nothing(self):
        self.refused("UnknownKey", anchors=())

    def test_development_and_production_do_not_mix(self):
        production = bm.Anchor(ANCHORS[1].public, bm.PRODUCTION)
        # A development key cannot sign a production image, or the reverse.
        self.refused("WrongProfile", make(profile=bm.PRODUCTION))
        self.refused("WrongProfile", make(key=1), anchors=(production,))
        # A production loader does not hold the development key at all.
        self.refused("UnknownKey", GOOD, anchors=(production,))

    def test_rollback(self):
        self.assertEqual(bm.verify(GOOD, FILES, ANCHORS, 5, 5).version, 5)
        self.refused("Rollback", floor=6)
        self.refused("Rollback", builtin_floor=6)
        self.refused("RollbackUnavailable", floor=None)

    def test_a_format_change_keeps_the_way_back(self):
        # 1 knows the old format only; 2 reads both; 3 writes the new one and
        # so asks for floor 2. Before 3 is confirmed all of them may boot;
        # after it, 2 is still a way back and 1 is not.
        one, two, three = make(version=1, floor=1), make(version=2, floor=1), make(version=3, floor=2)
        stored = 1
        for image in (one, two, three):
            bm.verify(image, FILES, ANCHORS, stored)
        stored = bm.raised_floor(stored, bm.verify(three, FILES, ANCHORS, stored))
        self.assertEqual(stored, 2)
        self.assertEqual(bm.verify(two, FILES, ANCHORS, stored).version, 2)
        self.refused("Rollback", one, floor=stored)
        # Going back to 2 and confirming it must not lower the floor.
        self.assertEqual(bm.raised_floor(stored, bm.verify(two, FILES, ANCHORS, stored)), 2)

    def test_every_accepted_image_can_still_boot_once_confirmed(self):
        for version in range(1, 5):
            for floor in range(1, version + 1):
                m = make(version=version, floor=floor)
                for stored in range(1, version + 1):
                    raised = bm.raised_floor(stored, bm.verify(m, FILES, ANCHORS, stored))
                    bm.verify(m, FILES, ANCHORS, raised)


GOLDEN = "bcacee5ab71ffec9e7a3c69174cf3610ea4bb718fc67e33eaede579d5b2d8b3e"


if __name__ == "__main__":
    unittest.main()
