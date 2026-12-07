# FZKML OS

A Rust-first operating system for FZKML that boots directly on x86-64
hardware, without Linux, Windows or macOS, and runs FZKML workloads under its
own microkernel.

> **Research software.** Nothing here is production-ready. No claim of
> security, formal verification or hardware compatibility is made unless the
> evidence retained in this repository shows it. A QEMU result is never
> reported as a hardware result.

**Status:** workspace skeleton (KOS-004). The kernel links for
`x86_64-unknown-none` and does nothing else yet. Nothing boots.

## Relationship to FZKML/fzkml

[FZKML/fzkml](https://github.com/FZKML/fzkml) owns the protocol
specifications, the independent Python references, the test vectors and the
hosted federated runtime. This repository owns the loaders, the kernel, the
drivers, the isolated services and the bootable images. Dependencies run one way only: this
repository consumes portable code and fixtures from FZKML/fzkml at a pinned
revision, and FZKML/fzkml never depends on this repository.

The plan, gates and dependency graph are in
[issue #1](https://github.com/FZKML/fzkml-os/issues/1). Issue IDs use the
`KOS-` prefix so they do not collide with FZKML/fzkml's `OS-` plan.

## Layout

| Path | Contents |
|---|---|
| `kernel/` | `fzkml-kernel`, the microkernel (`no_std`, `x86_64-unknown-none`) |
| `boot/` | UEFI and custom BIOS loaders |
| `crates/` | Shared libraries |
| `drivers/` | User-space device drivers |
| `services/` | Isolated user-space services |
| `userland/` | Shell and applications |
| `tools/` | Host tools: QEMU harness, image builder |
| `tests/` | Whole-system tests |
| `docs/` | ADRs, toolchain record, policies |

## Building

The toolchain and targets are pinned in `rust-toolchain.toml` (see
`docs/TOOLCHAIN.md`); `rustup` installs them on first use.

```bash
cargo fmt --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
cargo build -p fzkml-kernel --target x86_64-unknown-none --locked
```

`tools/ci/os-build.sh` runs everything the `os-build` workflow runs: these
checks, plus linting the kernel on its real target and dev and release
kernel builds. It also writes SHA-256 sums and toolchain versions to
`target/os-build/`.

`cargo kernel` and `cargo kernel-clippy` are aliases for the kernel build and
for linting it on its real target. The kernel is freestanding, so a plain host
`cargo build --workspace` fails at link time. Build it with `--target`.

## Unsafe code

The workspace forbids `unsafe` by default. Only crates on the allow-list in
the unsafe policy (KOS-008) may use it, and each use must carry a `SAFETY:`
justification. Today the only such crate is `fzkml-kernel`.

## Licence

Apache-2.0, matching FZKML/fzkml. See `LICENSE`.
