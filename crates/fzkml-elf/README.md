# fzkml-elf

A bounded parser for static ELF64 x86-64 executables. KOS-102
([#19](https://github.com/FZKML/fzkml-os/issues/19)). The UEFI and BIOS
loaders use it to load the kernel (ADR 0003, "Kernel image requirements"),
and the user-space loader will use it later (KOS-308).

- `no_std`, no `alloc`, no `unsafe`, no dependencies. Fields are read with
  `from_le_bytes` from ranges already checked against the input.
- Every count and size is bounded by `Limits`. `Limits::KERNEL` encodes the
  ADR's kernel rules: `ET_EXEC`, page-aligned `PT_LOAD` segments in the top
  2 GiB, W^X, at most 64 MiB of memory, entry in an executable segment.
- No relocations: an image with `PT_INTERP` or `PT_DYNAMIC` is rejected, and
  so is static PIE (`ET_DYN`).

```rust
let elf = fzkml_elf::parse(bytes, &fzkml_elf::Limits::KERNEL)?;
for seg in elf.load_segments() {
    // copy seg.data to seg.header.p_vaddr, zero up to p_memsz,
    // map with seg.readable() / writable() / executable()
}
let entry = elf.entry();
```

`parse` runs its checks in the order of `ElfError`'s codes (1–20) and
reports the first failure. `Display` gives `ELF-REJECT <code> <name>`.

## What it does not check

- That segments fit the physical memory a loader has; the loader decides
  where to put them.
- Section headers, symbols and notes: they are not read at all.
- `p_paddr`: reported, never used.
- The file ranges of two segments may overlap (the first segment usually
  shares its page with the headers); only memory ranges must not.

## Tests

| Test | What it shows |
|---|---|
| `tests/corpus.rs` | 38 corpus files, packed by hand without this crate, give their MANIFEST results; every error code has a file |
| `tests/properties.rs` | Seeded random valid images parse and read back; truncation, swapped headers, W+X and stray entry points give their codes |
| `tests/fuzz_smoke.rs` | The fuzz target's body over seeded mutations of the corpus |

## Fuzzing

`fuzz/` is a `cargo-fuzz` target in its own workspace. It parses each input
under `Limits::KERNEL` and a lower-half, unaligned profile, and checks the
properties in `src/fuzz.rs`. The `os-fuzz` workflow runs it, with the
BootInfo validator's target, for 120 seconds per target on every PR and
push to `main`, and 900 seconds weekly (`tools/ci/os-fuzz.sh`).
`tools/ci/fuzz-negative.sh` plants a crash in this target and checks that
the job would fail and keep the reproducer.

```bash
cd crates/fzkml-elf
cargo +nightly-2026-12-07 fuzz run parse fuzz/corpus/parse tests/corpus -- -max_total_time=60
```
