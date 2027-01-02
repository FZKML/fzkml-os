#!/usr/bin/env python3
"""Write the package in crates/fzkml-package/tests/corpus (KOS-708). The format is
described in crates/fzkml-package/src/lib.rs; this writer shares no code with that
reader.

    tools/fixtures/package_vectors.py write|check
"""

import hashlib
import pathlib
import struct
import sys

OUT = pathlib.Path(__file__).resolve().parents[2] / "crates/fzkml-package/tests/corpus/small.fzpkg"

MANIFEST = """\
fzkml-package 1
name receipt-watch
version 3
arch x86_64
needs verify-tools 2
contents {contents}
uses verifyd
fzkml-services 1
endpoint inner
endpoint verifyd
region table etc/table
service watch
file bin/watch
memory 1M
slots 32
restart on-failure 3
grant 1 process create
grant 4 log write
grant 16 verifyd send
grant 17 inner receive
service helper
file bin/helper
memory 512K
slots 32
restart never
grant 16 inner send badge 7
grant 17 table read
"""


def entry(name, data, mode=0o100644, links=1):
    fields = (0, mode, 0, 0, links, 0, len(data), 0, 0, 0, 0, len(name) + 1, 0)
    out = b"070701" + b"".join(b"%08x" % f for f in fields) + name.encode() + b"\0"
    out += b"\0" * (-len(out) % 4) + data
    return out + b"\0" * (-len(out) % 4)


def package(manifest, files):
    contents = b"".join(entry(n, d) for n, d in files) + entry("TRAILER!!!", b"", 0)
    text = manifest.format(contents=hashlib.sha256(contents).hexdigest()).encode()
    # No key exists for this one. The tests decide which signature they accept.
    trailer = b"\x01" * 32 + b"\x02" * 64
    return struct.pack("<8sIIQ", b"FZPKG001", len(text), 0, len(contents)) + text + contents + trailer


def main():
    data = package(MANIFEST, [("bin/watch", b"watch"), ("bin/helper", b"help"), ("etc/table", b"0123456789")])
    if sys.argv[1:] == ["write"]:
        OUT.write_bytes(data)
    elif sys.argv[1:] != ["check"]:
        sys.exit(__doc__)
    elif OUT.read_bytes() != data:
        sys.exit(f"{OUT.name} is not what this script writes")


main()
