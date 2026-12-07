# Toolchain choice (KOS-004)

The OS workspace is pinned to **Rust 1.100.1** (stable, released 2026-11-25) in
`rust-toolchain.toml`, with the `x86_64-unknown-none` and `x86_64-unknown-uefi`
targets. FZKML/fzkml keeps its own 1.85.1 pin; the two workspaces do not share
a toolchain or a lockfile.

## How it was chosen

The version was picked by building the candidate dependencies, not by reading
their declared minimums. A throwaway `no_std` crate depended on all five and
was built with `--locked` for both targets on two toolchains:

| Crate | Resolved version | Declared `rust-version` |
|---|---|---|
| `uefi` (no default features) | 0.42.0 | 1.95 |
| `x86_64` (`instructions`) | 0.15.5 | 1.59 |
| `spin` (`spin_mutex`, `once`) | 0.12.3 | 1.71 |
| `heapless` | 0.9.4 | 1.88 |
| `zerocopy` (`derive`) | 0.8.66 | — |

| Toolchain | `x86_64-unknown-none` | `x86_64-unknown-uefi` |
|---|---|---|
| 1.97.0 | builds | builds |
| 1.100.1 | builds | builds |

Both toolchains work, so the newest stable was chosen. The floor is 1.95,
set by `uefi`. None of these crates is a dependency yet: each is added, pinned
and recorded in the dependency ledger (KOS-009) by the issue that first uses it.

Probe run on 2026-12-07 on x86_64 Linux. It showed only that the crates
compile; it did not check behaviour.

## Changing the pin

Raise the pin in its own PR. Rebuild every crate for every target with
`--locked`, run the full check list in the README, and update this file.
