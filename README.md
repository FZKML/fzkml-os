# FZKML OS

A Rust-first operating system for FZKML that boots directly on x86-64
hardware, without Linux, Windows or macOS, and runs FZKML workloads under its
own microkernel.

> **Research software.** Nothing here is production-ready. No claim of
> security, formal verification or hardware compatibility is made unless the
> evidence retained in this repository shows it. A QEMU result is never
> reported as a hardware result.

## Status

The kernel boots in an emulator, through its own UEFI and BIOS loaders, and
starts isolated user-space programs. Nothing has been measured on physical
hardware, and no gate is signed.

| Kind of result | What there is | Where |
|---|---|---|
| Built and linked | The kernel, both loaders, the first service (`init`) and the boot images, in CI whenever a change touches them | `tools/ci/os-build.sh`, [`tools/ci/LANES.md`](tools/ci/LANES.md) |
| Run in an emulator, recorded | Gate G1: one kernel image booted under OVMF and SeaBIOS, built from source `7abffc7c6550`. The record holds for that kernel only, not for later ones | [evidence](evidence/emulator/g1/README.md), [digests](evidence/emulator/g1/digests.txt) |
| Run in an emulator, in CI | Boot, memory, scheduling, user processes, system calls, IPC and restarting a failed service, on both boot paths. The PCI, disk and network driver libraries run against QEMU from the host, not under this kernel | `tools/ci/os-kernel.sh`, `tools/ci/os-qemu.sh` |
| Measured on hardware | Nothing yet. The reference board and what has to be measured on it | [reference machine](docs/hardware/reference-x86_64.md), [lab checklist](docs/hardware/lab-checklist.md) |
| Reproduced by a second person | Nothing yet. Each gate's sign-off table is empty until people fill it in | [gate checklists](docs/gates/README.md) |
| Reviewed unsafe code | Nothing signed yet: the unsafe code on `main` still needs the maintainer's signed review | [policy](docs/UNSAFE-POLICY.md), [reading list](docs/reviews/unsafe-on-main.md) |

Not on `main`: a native verifier, storage, networking or model service, a
driver that runs as a service, and any driver for the board's own devices.

## Relationship to FZKML/fzkml

[FZKML/fzkml](https://github.com/FZKML/fzkml) owns the protocol
specifications, the independent Python references, the test vectors and the
hosted federated runtime. This repository owns the loaders, the kernel, the
drivers, the isolated services and the bootable images. Dependencies run one way only: this
repository consumes portable code and fixtures from FZKML/fzkml at a pinned
revision, and FZKML/fzkml never depends on this repository.

What "independent" means, which repository owns what, and what may be
claimed are set out in
[ADR 0001](docs/adr/0001-scope-and-independence.md).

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
| `compliance/` | Dependency ledger and its generated report |
| `governance/` | Unsafe-code allow-list |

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

## Running under QEMU

`tools/ci/os-qemu.sh` runs the harness cases that the `os-qemu` workflow
runs. It needs the QEMU, OVMF and SeaBIOS versions pinned in
`tools/qemu/pins.json`. On Ubuntu 24.04, install them with:

```bash
sudo apt-get install --no-install-recommends $(cargo run -q -p fzkml-qemu -- apt-packages)
```

Every run writes an evidence record (`schemas/evidence-v1.json`). What a
record does and does not show is set out in
`docs/adr/0005-testing-and-evidence.md`.

## Unsafe code

The workspace forbids `unsafe` by default. Only the crates in
[`governance/unsafe-allowlist.toml`](governance/unsafe-allowlist.toml) may use
it, each for the scope given there. Each use needs a `SAFETY:` justification.
Every unsafe site is listed in `unsafe-inventory.txt`, and a PR that changes
an unsafe site (or the allow-list, the signing keys, the toolchain, cargo
config or the check itself) needs the `unsafe-review` label and a
maintainer's SSH-signed sign-off; reviews count too only when
`[review] count_reviews` is true. Rust's memory safety is not evidence of kernel security,
side-channel resistance or cryptographic correctness. See
`docs/UNSAFE-POLICY.md`.

```bash
cargo run -p fzkml-unsafe-audit -- check   # policy and inventory
cargo run -p fzkml-unsafe-audit -- write   # regenerate the inventory
tools/ci/unsafe-negative.sh                # prove violations are rejected
```

## Dependencies

Every third-party input is in the ledger, `compliance/dependencies.toml`. That
covers crates, the Rust toolchain, the QEMU and firmware packages used for
tests, GitHub Actions and CI tools. Crates are pinned with exact `=x.y.z`
requirements, and a PR that adds a dependency adds its ledger entry in the
same PR. `compliance/dependencies.md` is generated from the ledger. It lists
every crate in `Cargo.lock` with its licence and its class: linked into a
guest image, a host tool, build-host only, or not built at all. `cargo-deny`
(`deny.toml`) checks advisories, licences, duplicate versions and sources.
See `docs/DEPENDENCY-POLICY.md`.

```bash
cargo deny --locked check                    # advisories, licences, bans, sources
cargo run -p fzkml-deps-ledger -- check      # ledger matches the repository
cargo run -p fzkml-deps-ledger -- write      # regenerate compliance/dependencies.md
tools/ci/os-deps.sh                          # all of the above, plus negative cases
```

## Licence

Apache-2.0, matching FZKML/fzkml. See `LICENSE`.
