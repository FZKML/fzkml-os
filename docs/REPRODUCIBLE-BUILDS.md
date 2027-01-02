# Reproducible builds (KOS-704)

The same commit, built on two machines, gives the same bytes. The `os-repro`
workflow checks this on every pull request and every push to `main`: two
runners build separately, and the `reproducible` job fails unless every
SHA-256 matches.

**Covered:** the release kernel, the UEFI loader, both BIOS stages, and one
disk image made from them with a one-line placeholder initramfs. There are no
services and no real initramfs yet.

**How a service joins.** The pull request that adds the first program to the
image, in the same change:

1. builds it in `tools/ci/os-repro.sh` with the same path-remapping flags;
2. adds its file name to `artifacts` there, so that both runners must agree on
   its digest and a missing one fails the comparison;
3. replaces the placeholder with the initramfs that holds it, built with a
   fixed order and no times or host paths;
4. adds any new input to the table below.

**Nothing here is a release.** The images are experimental and unsigned, and
the workflow does not upload them.

## Reproduce it

From a clean checkout, with `rustup` installed:

```bash
tools/ci/os-repro.sh build
```

It writes `target/os-repro/digests.txt` and `inputs.txt`. To compare with
another machine's file:

```bash
tools/ci/os-repro.sh compare target/os-repro/digests.txt OTHER-DIGESTS.txt
```

A CI run shows both digest sets in its summary. `REPRO_KEEP_IMAGE=1` keeps the
disk image as well: this is how the hardware lab gets the bytes CI built on
`main` without downloading them ([hardware/lab-checklist.md](hardware/lab-checklist.md)).

## What the bytes depend on

| Input | Fixed by |
|---|---|
| Source | The commit. Its first 12 digits are in the kernel banner (`FZKML_SOURCE_REV`), so two commits never give the same kernel |
| Rust compiler, standard library and linker (`rust-lld`) | `rust-toolchain.toml`. No linker from the host is used |
| Third-party crates | `Cargo.lock`, with `--locked` |
| Compiler flags | `.cargo/config.toml`, `[profile.release]`, and the flags below. The script clears `RUSTFLAGS` |
| Kernel command line and placeholder initramfs in the image | Written by the script |

## What was removed

| Leak | Where it showed | How it is removed |
|---|---|---|
| Checkout path, cargo home and toolchain path | Kernel debug info; panic locations in the kernel and the UEFI loader | `--remap-path-prefix` to `/fzkml-os`, `/cargo` and `/rust`. The script also fails if an artifact still holds one of the three paths |
| Link time | PE header of the UEFI loader | `/Brepro`: a hash of the contents in place of the time |
| Debug-file ID | The UEFI loader's debug directory: a hash over a PDB that holds host paths | `/DEBUG:NONE`: no PDB. The kernel keeps its debug info, which the backtrace symboliser needs |
| Disk image | GUIDs, dates and layout | `fzkml-mkimage` already derives them from its inputs (KOS-105) |

## How the two runners differ

| | Runner A | Runner B |
|---|---|---|
| Runner image | `ubuntu-24.04` | `ubuntu-22.04` |
| Checkout | The default path | `other/place/tree` |
| Cargo home | The default | A new, empty directory |

## Limits

- Both runners are GitHub-hosted x86-64 Linux. Another operating system or
  host architecture has not been tried.
- Both use the same prebuilt Rust toolchain. A match shows that the build adds
  nothing of its own; it does not show that the compiler is trustworthy.
- `os-build`, `os-image`, `os-qemu` and `os-kernel` build without these flags,
  so their digests differ from the ones here. The kernel and loaders those
  lanes boot come from the same source, but are not these exact bytes.
