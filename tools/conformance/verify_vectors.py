#!/usr/bin/env python3
"""KOS-316: the native `verifyd` against the hosted `fzkml-verify`.

    tools/conformance/verify_vectors.py --upstream CHECKOUT [--damaged N] [--seed N] [--out DIR]

CHECKOUT is a checkout of FZKML/fzkml that has crates/fzkml-verifier. Both
verifiers are built from it: the hosted one as upstream does, the native one from
tools/porting/verifyd-probe. The kernel, both loaders, `init` and the client must
be built already, as `tools/ci/os-kernel.sh` does it:

    cargo build -p fzkml-qemu -p fzkml-mkimage --locked
    cargo build -p fzkml-kernel -p fzkml-boot-bios --target x86_64-unknown-none --features qemu-test --locked
    cargo build -p fzkml-boot-uefi --target x86_64-unknown-uefi --features qemu-test --locked
    cargo build --release -p fzkml-init -p fzkml-test-verify-vectors --target x86_64-unknown-none --locked

The vectors are upstream's pilot-a1 set, the oversized one its manifest describes,
lengths around the limit, what takes a parser the most memory, and N envelopes damaged at random from the seed. Each
verifier writes one line for each: name, verdict, code, and the SHA-256 of the whole
result, so equal lines are equal results. Three things are checked: both verifiers
say the same on both boot paths, and they say what upstream's manifest expects.

This compares two builds of one implementation. It says that the port changes no
verdict, and is no independent verification. All of it runs in an emulator; the
times in the record are not measurements of a machine.

Exit: 0 if all lines agree, 1 if not, 2 if a step could not be done.
"""

import argparse
import hashlib
import json
import os
import pathlib
import random
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

OS = pathlib.Path(__file__).resolve().parents[2]
VECTORS = "specs/vectors/pilot-a1"
PROFILE = "specs/profiles/pilot-a1.json"
LIMIT = 65_536
FIRMWARE = ("ovmf", "seabios")
BARE = "x86_64-unknown-none"
# An archive of the OS holds 256 files.
MOST = 256


class Failed(Exception):
    """A step that says nothing about the verifiers."""


def run(*args, cwd=OS, env=None, check=True):
    done = subprocess.run(
        [str(a) for a in args],
        cwd=cwd,
        env={**os.environ, **(env or {})},
        capture_output=True,
        text=True,
    )
    if check and done.returncode != 0:
        raise Failed(f"{args[0]} ended with {done.returncode}\n{done.stderr[-4000:]}")
    return done


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def paths(value, at=()):
    """Every place in a JSON value."""
    items = value.items() if isinstance(value, dict) else enumerate(value) if isinstance(value, list) else ()
    for key, inner in items:
        yield (*at, key)
        yield from paths(inner, (*at, key))


def damaged(good, count, seed):
    """`count` envelopes that were `good`, the same ones for the same seed."""
    rng = random.Random(seed)
    places = list(paths(json.loads(good)))

    def edited(place, change):
        value = inner = json.loads(good)
        for key in place[:-1]:
            inner = inner[key]
        change(inner, place[-1])
        return json.dumps(value).encode()

    def put(new):
        return lambda inner, key: inner.__setitem__(key, new(inner[key]))

    def flip():
        out = bytearray(good)
        out[rng.randrange(len(out))] ^= 1 << rng.randrange(8)
        return bytes(out)

    def cut():
        return good[: rng.randrange(len(good))]

    def insert():
        at = rng.randrange(len(good))
        return good[:at] + rng.choice([b" ", b"{", b"null", b'"', b"[]", b"\xff", b"0"]) + good[at:]

    def drop():
        return edited(rng.choice(places), lambda inner, key: inner.__delitem__(key))

    def replace():
        new = rng.choice([None, 0, -1, 1.5, "", [], {}, True, 2**64])
        return edited(rng.choice(places), put(lambda _: new))

    def number():
        def is_int(place):
            value = json.loads(good)
            for key in place:
                value = value[key]
            return type(value) is int

        new = rng.choice([lambda n: n + 1, lambda _: 0, lambda _: 255, lambda _: 256, lambda _: 2**32])
        return edited(rng.choice([p for p in places if is_int(p)]), put(new))

    def repeat():
        value = json.loads(good)
        key = rng.choice(list(value))
        new = rng.choice([json.dumps(value[key]), "1", "null", '{"a":[1,2]}'])
        return f"{{{json.dumps(key)}:{new},".encode() + good.lstrip()[1:]

    def digit():
        at = rng.randrange(*rng.choice(list(re.finditer(rb"[0-9a-f]{16,}", good))).span())
        return good[:at] + (b"1" if good[at] == ord("0") else b"0") + good[at + 1 :]

    kinds = [flip, cut, insert, drop, replace, number, repeat, digit]
    for i in range(count):
        kind = kinds[i % len(kinds)]
        yield f"damaged-{i:03}-{kind.__name__}", kind()


def collect(upstream, count, seed):
    """Every input by its name, and the code upstream's manifest expects of some."""
    root = upstream / VECTORS
    good = (root / "positive-001/envelope.json").read_bytes()
    inputs, expected = {}, {}
    for v in json.loads((root / "manifest.json").read_text())["vectors"]:
        name = v["name"].split(" ")[0]
        # It is not checked in. The manifest's test makes it like this.
        made = good.ljust(LIMIT + 1) if name == "oversized" else None
        inputs[name] = made or (root / name / "envelope.json").read_bytes()
        expected[name] = v["expected_code"]
    inputs |= {"empty": b"", "at-the-limit": good.ljust(LIMIT), "far-too-long": good.ljust(100_000)}
    # What takes the most of a JSON parser: nesting, and many small values.
    inputs["deep"] = b'{"x":' * 127 + b"1" + b"}" * 127
    inputs["deeper"] = b'{"x":' * (LIMIT // 6) + b"1" + b"}" * (LIMIT // 6)
    inputs["many"] = b"[" + b",".join([b'{"":0}'] * (LIMIT // 7)) + b"]"
    inputs |= damaged(good, count, seed)
    if len(inputs) > MOST:
        raise Failed(f"{len(inputs)} vectors, and an archive holds {MOST}")
    # In the order an archive has them.
    return dict(sorted(inputs.items())), expected


def line(name, text):
    result = json.loads(text)
    verdict = "accepted -" if result["accepted"] else f"rejected {result['code']}"
    return f"fzkml-verdict {name} {verdict} {sha256(text.encode())}"


def hosted(binary, upstream, name, path):
    keys, spec = upstream / VECTORS, ["contribution", "--profile", upstream / PROFILE]
    done = run(binary, *spec, "--keys", keys / "keys", "--round", keys / "round.json", "--envelope", path, check=False)
    text = done.stdout.removesuffix("\n")
    if done.returncode not in (0, 3) or json.loads(text)["accepted"] != (done.returncode == 0):
        raise Failed(f"fzkml-verify gave no verdict on {name}: {done.returncode} {done.stderr}")
    return line(name, text)


def build_native(upstream, work):
    probe = work / "probe"
    shutil.copytree(OS / "tools/porting/verifyd-probe", probe)
    manifest = probe / "Cargo.toml"
    text = manifest.read_text().replace("@OS@", str(OS)).replace("@UPSTREAM@", str(upstream))
    manifest.write_text(text)
    shutil.copy(upstream / "Cargo.lock", probe)
    shutil.copy(OS / "rust-toolchain.toml", probe)
    # The OS's flags for this target, and curve25519's code without SIMD: its
    # default uses AVX2, which neither the target nor a process has.
    flags = "-Crelocation-model=static -Ccode-model=kernel -Cforce-frame-pointers=yes"
    env = {
        "FZKML_OS": str(OS),
        "CARGO_TARGET_DIR": str(OS / "target/verifyd-probe"),
        "RUSTFLAGS": f'{flags} --cfg curve25519_dalek_backend="serial"',
    }
    # Upstream's lockfile gets the OS crates and what they need.
    run("cargo", "build", "--release", "--target", BARE, cwd=probe, env=env)
    return OS / f"target/verifyd-probe/{BARE}/release/fzkml-verifyd-probe"


def image(work, name, files, extra=()):
    debug = OS / f"target/{BARE}/debug"
    empty = work / "cmdline"
    empty.write_text("\n")
    named = [a for n, p in files.items() for a in ("--file", f"{n}={p}")]
    out = work / f"{name}.img"
    args = ["--loader-efi", OS / "target/x86_64-unknown-uefi/debug/fzkml-boot-uefi.efi"]
    args += ["--kernel", debug / "fzkml-kernel", "--cmdline", empty]
    args += ["--bios-stage1", debug / "fzkml-bios-stage1", "--bios-stage2", debug / "fzkml-bios-stage2"]
    run(OS / "target/debug/fzkml-mkimage", *args, *named, *extra, "--out", out, "--manifest", work / f"{name}.json")
    return out


def archive(work, name, files):
    """The files as an initramfs image, which is what a service can read."""
    out = work / f"{name}.cpio"
    image(work, "unused", files, ["--initramfs-out", out])
    return out


def boot(firmware, disk, out):
    harness = OS / "target/debug/fzkml-qemu"
    # Without `init` there is nothing to do, so every such run ends as a failure.
    args = ["run", "--name", f"{firmware}-verify-vectors", "--expect", "fail", "--out", out / firmware]
    run(harness, *args, "--payload", "kernel", "--firmware", firmware, "--disk", disk)
    log = (out / firmware / "serial.log").read_text(errors="replace").replace("\r", "")
    said = [x.removeprefix("user: ") for x in log.splitlines() if x.startswith("user: ")]
    ended = [x for x in log.splitlines() if x.startswith("INIT-EXIT ")]
    if ended != ["INIT-EXIT exit 0 0x0"]:
        raise Failed(f"{firmware}: not all vectors got a verdict: {ended}\n" + "\n".join(said[-5:]))
    return [x for x in said if x.startswith("fzkml-verdict ")], usage(said)


def usage(said):
    rows = [re.fullmatch(r"fzkml-usage (\S+) heap=(\d+) stack=(\d+) ns=(\d+)", x) for x in said]
    rows = [(m[1], *map(int, m.groups()[1:])) for m in rows if m]
    slowest = max(rows, key=lambda r: r[3])
    return {
        "peak_heap_bytes": max(r[1] for r in rows),
        "peak_stack_bytes": max(r[2] for r in rows),
        "slowest": {"name": slowest[0], "emulated_ns": slowest[3]},
        "emulated_ns_positive_001": next(r[3] for r in rows if r[0] == "positive-001"),
    }


def revision(tree):
    dirty = run("git", "status", "--porcelain", cwd=tree).stdout != ""
    return {"commit": run("git", "rev-parse", "HEAD", cwd=tree).stdout.strip(), "clean": not dirty}


def compare(want, got, expected):
    """What is wrong, in words. Nothing is right if it is empty."""
    wrong = []
    for name, lines in got.items():
        if lines != want:
            pairs = set(want) ^ set(lines)
            wrong.append(f"{name}: {len(pairs)} lines differ from the hosted verifier's: {sorted(pairs)[:4]}")
    said = {x.split()[1]: x.split()[2:4] for x in want}
    for name, code in expected.items():
        verdict = ["accepted", "-"] if code == "accepted" else ["rejected", code]
        if said.get(name) != verdict:
            wrong.append(f"{name}: upstream's manifest expects {code}, not {said.get(name)}")
    return wrong


def main():
    p = argparse.ArgumentParser(description="Compare the native verifier with the hosted one.")
    p.add_argument("--upstream", type=pathlib.Path, required=True)
    p.add_argument("--damaged", type=int, default=200)
    p.add_argument("--seed", type=int, default=59)
    p.add_argument("--out", type=pathlib.Path, default=OS / "target/verify-vectors")
    o = p.parse_args()
    upstream, out = o.upstream.resolve(), o.out.resolve()
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = pathlib.Path(tmp)
        inputs, expected = collect(upstream, o.damaged, o.seed)
        files = {}
        for name, data in inputs.items():
            files[name] = work / f"vector-{name}"
            files[name].write_bytes(data)
        run("cargo", "build", "--release", "--locked", "-p", "fzkml-core", "--bin", "fzkml-verify", cwd=upstream)
        reference = upstream / "target/release/fzkml-verify"
        native = build_native(upstream, work)

        with ThreadPoolExecutor(os.cpu_count()) as pool:
            want = list(pool.map(lambda f: hosted(reference, upstream, *f), files.items()))
        keys = [upstream / VECTORS / "keys/registry.json", *sorted((upstream / VECTORS / "keys").glob("*.key"))]
        given = {"profile.json": upstream / PROFILE, "round.json": upstream / VECTORS / "round.json"}
        given |= {f"keys/{k.name}": k for k in keys}
        release = OS / f"target/{BARE}/release"
        programs = {
            "init": release / "fzkml-init",
            "etc/services": OS / "tools/conformance/verify.services",
            "etc/inputs.cpio": archive(work, "inputs", given),
            "etc/vectors.cpio": archive(work, "vectors", files),
            "bin/verifyd": native,
            "bin/vectors": release / "fzkml-test-verify-vectors",
        }
        disk = image(work, "verify", programs)
        with ThreadPoolExecutor(2) as pool:
            boots = dict(zip(FIRMWARE, pool.map(lambda f: boot(f, disk, out), FIRMWARE), strict=True))
        hashes = {n: sha256(f.read_bytes()) for n, f in programs.items()}
        hashes |= {"kernel": sha256((OS / f"target/{BARE}/debug/fzkml-kernel").read_bytes())}
        hashes |= {"hosted fzkml-verify": sha256(reference.read_bytes())}

    wrong = compare(want, {f: lines for f, (lines, _) in boots.items()}, expected)
    for name, lines in [("hosted", want), *((f, b[0]) for f, b in boots.items())]:
        (out / f"{name}.txt").write_text("\n".join(lines) + "\n")
    codes = [x.split()[3] if x.split()[2] == "rejected" else "accepted" for x in want]
    record = {
        "record_kind": "emulator",
        "about": "One implementation built twice, not an independent verification. Times are an emulator's.",
        "agree": not wrong,
        "wrong": wrong,
        "os": revision(OS),
        "upstream": revision(upstream),
        "vector_manifest_sha256": sha256((upstream / VECTORS / "manifest.json").read_bytes()),
        "vectors": {"total": len(inputs), "expected_by_manifest": len(expected), "damaged": o.damaged, "seed": o.seed},
        "verdicts": {c: codes.count(c) for c in sorted(set(codes))},
        "sha256": hashes,
        "boots": {f: {"record": f"{f}/record.json", "usage": b[1]} for f, b in boots.items()},
    }
    (out / "record.json").write_text(json.dumps(record, indent=2) + "\n")
    for w in wrong:
        print(w, file=sys.stderr)
    print(f"{len(inputs)} vectors, {len(set(codes))} different outcomes: " + ("DIFFERENT" if wrong else "all lines agree"))
    return 1 if wrong else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failed as e:
        print(f"could not compare: {e}", file=sys.stderr)
        sys.exit(2)
