# Dependency policy (KOS-009)

Status: proposed. Owner: maintainer. Enforced by `cargo-deny` (`deny.toml`),
`fzkml-deps-ledger` (`tools/deps-ledger`) and the `os-deps` workflow.

## What is a dependency

Anything from outside this repository that the build, boot or test paths
run, link or load. That includes:

| Input | Where it is pinned | Ledger section |
|---|---|---|
| Rust crates | `Cargo.toml` (exact `=x.y.z`), `Cargo.lock` | `[[crate]]` (direct only) |
| Rust toolchain and targets | `rust-toolchain.toml` | `[toolchain]` |
| QEMU, OVMF, SeaBIOS (tests only) | `tools/qemu/pins.json` (package versions and file SHA-256) | `[[package]]` |
| GitHub Actions | `.github/workflows/*.yml`, by commit SHA | `[[action]]` |
| Tools CI installs (cargo-deny) | the ledger itself | `[[tool]]` |
| Model assets | none yet; the first one adds a section | — |

The ledger is [`compliance/dependencies.toml`](../compliance/dependencies.toml).
[`compliance/dependencies.md`](../compliance/dependencies.md) is generated
from it and from `Cargo.lock`. It lists every third-party crate with its
licence and class.

## The rule

**A PR that adds or changes a dependency pins it, adds or updates its ledger
entry, and regenerates the report, all in the same PR.** The maintainer's
approval of that PR is the review. The reviewer reads:

- the ledger entry: what the dependency is for and which issue admitted it;
- the diff of `compliance/dependencies.md`: every transitive crate it brings
  in, with licence and class;
- `cargo deny` output, which must pass.

Questions for the reviewer:

- Is the dependency needed, or could a few lines of our own code replace it?
- Does it pull in crates that run on the build host (proc macros, build
  scripts)?
- Does it end up in a `guest` class?
- Are its default features off where they are not needed?

A dependency that would be linked into a guest image (class `guest`) also
needs its source read for `unsafe` and assembly. The unsafe inventory
(docs/UNSAFE-POLICY.md) covers only our own code.

## Classes

`fzkml-deps-ledger` gives every crate in `Cargo.lock` one or more classes.
It walks the resolved dependency graph from each workspace crate, for the
target that crate is built for:

| Class | Meaning |
|---|---|
| `guest` | Linked into code that runs on the target machine: kernel, loaders, later drivers and services |
| `guest-test` | Linked into test images that boot under QEMU; never shipped |
| `host-tool` | Linked into a host tool: harness, audits, image builder |
| `build-host` | A proc macro, a build script, or anything they depend on. Runs on the build host at compile time and is not linked into the crate that uses it. It still runs with the builder's privileges, so it is reviewed like any other code |
| `dev` | Used only by host-side tests |
| `not built` | In `Cargo.lock` only for platforms we do not build for (wasm, Windows); never compiled here |

The class of a workspace crate's dependencies starts from its `role` in the
ledger. Crossing a build-dependency edge, or reaching a proc macro, makes
the class `build-host` from there on. Crossing an edge gated on a test-only
cfg (today only `cfg(loom)`, used by `fzkml-sync`'s Loom models) makes it
`dev`. cargo-deny does not evaluate custom cfgs and drops such dependencies
from its graph, so a crate that uses one also declares the same pin as a
dev-dependency, which cargo-deny does check. Each workspace crate's `target` must be
one of the platforms in `deny.toml` `[graph] targets`, so cargo-deny checks
the same graph the report describes.

The first crate in the `guest` class is `zerocopy`, admitted in KOS-101
for `fzkml-boot-info` (ADR 0003). `spin` (through `fzkml-sync`, KOS-208)
followed it.

## Checks

| Check | Fails when |
|---|---|
| `cargo deny --locked check advisories` | a crate has a RustSec advisory (vulnerability, unmaintained, unsound or yanked) with no reviewed `ignore` entry |
| `cargo deny --locked check licenses` | a crate's licence is not on the `deny.toml` allow-list |
| `cargo deny --locked check bans` | two versions of a crate are present with no reviewed `skip` entry; a dependency uses a wildcard requirement |
| `cargo deny --locked check sources` | a crate comes from anywhere but crates.io (git sources or other registries) |
| `fzkml-deps-ledger check` | a workspace crate depends on a crate with no `[[crate]]` entry, or not at the listed version; a requirement is not an exact `=x.y.z` pin; `used-by` is wrong; an entry is stale; a workspace crate has no role or target; `rust-toolchain.toml` differs from `[toolchain]`; `pins.json` installs a package version not in `[[package]]`; a workflow `uses:` is not pinned to a full commit SHA, or that SHA is not in `[[action]]`; `compliance/dependencies.md` is out of date |
| Negative cases (`tools/ci/deps-negative.sh`) | any of the nine deliberate violations is *accepted*, or rejected for the wrong reason |
| Tool version cases (`tools/ci/deps-tool-negative.sh`) | a `cargo-deny` other than exactly the ledger's version (older, newer, pre-release, another tool, no output, absent) is *accepted* |

`tools/ci/os-deps.sh` runs all of them. The `os-deps` workflow runs it on
every push to `main`, every PR, and weekly, because new advisories arrive
without any change to this repository. The weekly run uses the default
branch.

### cargo-deny install, cache and advisory freshness

Measured on 2026-12-10, on a 4-core Linux host with crate sources already
downloaded:

| Step | Time |
|---|---|
| `cargo install --locked cargo-deny --version 0.22.3` alone | 247.8 s |
| whole `os-deps.sh`, nothing installed (install 285.3 s, check 0.8 s, ledger and negative cases) | 294.5 s |
| whole `os-deps.sh`, the exact version already in `CARGO_DENY_ROOT` | 18.8 s |
| `cargo deny --locked check`, advisory database fetched (empty or present `advisory-dbs`) | 0.7–4.0 s |

The install is nearly all of the job's cost; the check and the fetch are
not. Two builds of the same version gave different SHA-256s
(`7fae21cf…`, `acaaf8b7…`): `cargo install` is not bit-reproducible across
build directories, so the binary is verified by its exact version and its
digest is reported, not pinned.

So only the binary may be cached, never the database:

- `os-deps.sh` looks for cargo-deny in `CARGO_DENY_ROOT/bin` (the workflow
  sets `$RUNNER_TEMP/cargo-deny`) and accepts it only if `cargo-deny
  --version` prints exactly `cargo-deny <ledger version>`. Otherwise it runs
  `cargo install --locked --force --version =<version> --root
  CARGO_DENY_ROOT` and verifies again. It prints the binary's SHA-256.
- The `os-deps` workflow caches that directory with `actions/cache/restore`
  and `actions/cache/save` (v6.1.0, pinned in the ledger), keyed
  `cargo-deny-<version>-<runner.os>-<runner.arch>-rust-<toolchain channel>`.
  It restores on every event, and saves only on `main` (pushes, the weekly
  run, manual runs), never from a pull request, only after every check
  passed, and only on a miss. A restored binary is still only a candidate:
  the exact-version check above decides.
- The advisory database is fetched by every run (no `--disable-fetch`, no
  offline mode, no cache). Its HEAD commit and date go in the summary; the
  weekly run sets `DEPS_MAX_DB_AGE_DAYS=14` and fails (exit 5) if the
  fetched database is older, which would mean the fetch silently did nothing.

### Negative cases

Each case copies the tree, makes one change, and expects a specific
rejection:

1. A new direct dependency (`itoa`) with no ledger entry. This is the
   acceptance test for "a PR adding an unlisted dependency fails".
2. `sha2 = "0.10.9"` instead of `"=0.10.9"`.
3. A workflow step using an action commit that is not in the ledger.
4. A workflow step using an action by tag.
5. `pins.json` moving OVMF to a version not in the ledger.
6. The ledger and `rust-toolchain.toml` naming different channels.
7. A ledger change without regenerating the report.
8. A licence removed from the `deny.toml` allow-list (cargo-deny).
9. The reviewed `syn` duplicate skip removed (cargo-deny).

## Exceptions recorded today

| Where | Exception | Why |
|---|---|---|
| `deny.toml` `[bans] skip` | `syn` 2.0.119 alongside 3.0.10 | `fzkml-unsafe-audit` uses syn 2; syn 3 comes in through `ref-cast-impl`, a proc macro under `jsonschema`. Both are `build-host`/`host-tool` only. Remove when the audit tool moves to syn 3. |
| `crates/*/fuzz/` | Separate Cargo workspaces with their own committed `Cargo.lock`, outside `fzkml-deps-ledger`'s graph: `libfuzzer-sys` 0.4.13 and what it pulls in | Fuzzing only; never linked into an image or a shipped tool. `tools/ci/os-fuzz.sh` runs cargo-deny on each one with this repository's `deny.toml`, builds them with the `rust-nightly` and `cargo-fuzz` versions in `[[tool]]`, and pins are exact |
| `deny.toml` `[licenses] exceptions` | `NCSA` for `libfuzzer-sys` only | libfuzzer-sys bundles LLVM's libFuzzer, which is NCSA-licensed. It is reached only from the fuzz workspaces |
| `deny.toml` `[licenses] exceptions` | `MPL-2.0` for `ucs2` only | Required by `uefi` (ADR 0004 names it for the UEFI loader), so it is linked into `BOOTX64.EFI`. File-level copyleft: used unmodified, it only requires its source to stay available; a change to its files would have to be published under MPL-2.0 (KOS-104) |

`serde_json` was raised from 1.0.145 to 1.0.157 in this change, because
cargo-deny's first run reported RUSTSEC-2026-0649 and RUSTSEC-2026-0650
against 1.0.145.

## Updating

- **A crate:** change the `=x.y.z` requirement, run
  `cargo update -p NAME --precise x.y.z`, update `version` in the ledger,
  then run `cargo run -p fzkml-deps-ledger -- write`.
- **Firmware or QEMU:** regenerate `pins.json` with `fzkml-qemu print-pins`
  (ADR 0005), then update `[[package]]`.
- **An action:** change the SHA and its `# vX.Y.Z` comment in every workflow,
  and `[[action]]` to match.
- **cargo-deny:** change `[[tool]] version`. CI installs whatever the ledger
  names.

## What this policy does not cover

- **Whether a dependency is correct or safe.** cargo-deny reports only
  advisories that someone has published. A crate that passes is not
  thereby reviewed.
- **The crates.io index and rustup distribution servers.** These are trusted
  to serve what `Cargo.lock` checksums and the rustup channel manifest name.
- **Ubuntu packages beyond the three pinned ones,** and the GitHub-hosted
  runner image. `os-repro` builds the kernel, loaders and disk image on two
  runner images and compares every byte
  ([REPRODUCIBLE-BUILDS.md](REPRODUCIBLE-BUILDS.md), KOS-704); host tools are
  not compared.
