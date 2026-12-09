# Overlap search in FZKML/fzkml (KOS-014)

**Date:** 2026-12-08.

**Question:** before this repository files anything upstream, does FZKML/fzkml
already have issues, pull requests or branches covering kernel or portability
work that FZKML/fzkml-os would duplicate?

**Answer:** no.

- **Issues and pull requests.** None covers an OS kernel, a bootloader, bare
  metal, `no_std` or extracting a portable verifier. The hits for "kernel" are
  compute kernels (tensor, lookup and accelerator kernels). "Portability" and
  "portable" match the Python adapter and proof-backend conformance work.
- **Branches.** No upstream branch is named for this kind of work.
- **The OS epic.** Upstream's operating-system epic (OS-26,
  [FZKML/fzkml#214](https://github.com/FZKML/fzkml/issues/214), tracked in
  [FZKML/fzkml#234](https://github.com/FZKML/fzkml/issues/234)) is the hosted
  federated runtime on Linux, macOS and Windows. It is not a kernel. Its plan
  IDs are OS-01…OS-36. OS-04 has no issue in the search results, and OS-35 is
  listed in #234 as "not filed".

## Method and query terms

**How the searches were run.** The issue and pull-request searches used GitHub's search API
(`gh api -X GET search/issues -f q='repo:FZKML/fzkml is:issue TERM'`, and
`is:pull-request` for pull requests). This session cannot read FZKML/fzkml's
issues directly, so search was the only route. Search reaches issue titles
and bodies. Branches were listed with `git ls-remote https://github.com/FZKML/fzkml`.
On the date above, upstream's `HEAD` was
`346ba7064adaf227198375812e6e5c98ddf1ac81`.

### Results

| Term | Issues | Pull requests | Relevant hits |
|---|---:|---:|---|
| `kernel` | 12 | 4 | None: all are compute kernels or research references |
| `bootloader` | 0 | 0 | — |
| `bare-metal` | 0 | 0 | — |
| `"bare metal"` | 0 | 0 | — |
| `bootable` | 0 | 0 | — |
| `freestanding` | 0 | 0 | — |
| `uefi` | 0 | 0 | — |
| `no_std` | 0 | 1 | None: #299, a Dependabot bump of `hpke` (closed) |
| `portability` | 1 | 0 | None: #31 (Python/PyTorch adapter) |
| `portable` | 2 | 1 | None: #31, #34 (proof-backend conformance), #166 (closed) |
| `microkernel` | 0 | 0 | — |
| `"verifier extraction"` | 0 | 0 | — |
| `"KOS-"` | 0 | 0 | — |
| `"fzkml-os"` | 21 | 12 | None: these match the tokens `fzkml` and `os` in OS-plan items, not this repository |
| `"operating system" in:title` | 2 | 1 | #214, #234 (OS-26 hosted runtime); PR #223 (Session 04 CI and assurance tooling for OS-18 to OS-24) |
| `"operating system"` (anywhere) | 53 | 3 | OS-plan items, the hosted runtime |

### Branches

- **What was listed.** 75 branches, plus 162 pull-request heads.
- **Name filter.** Names were matched against `kernel|boot|uefi|bios|no.?std|bare|portab|port[^a-z]|fzkml-os|kos|elf|loader|osdev|riscv|aarch|x86`.
- **Hits.** Two: `claude/s04-export-real-round` (matched "port" in "export") and `codex/s02/os09-port-reconciliation` (OS-09, Session 02 privacy and data references). Neither is kernel or portability work.

### Upstream ID namespaces

Titles of all 154 upstream issues, as of the same date, use these prefixes:

| Prefix | Issues |
|---|---:|
| `FZK-R` | 70 |
| `OS-` | 36 |
| `CI-` | 25 |
| `GOV-` | 10 |
| `LANG-` | 5 |

One more title starts with an `S` session label. No title uses `KOS-`.
[`kos-registry.json`](kos-registry.json) reserves these prefixes and
OS-01…OS-36, and the registry check fails if a KOS ID collides with them. The
check also fails if an upstream title ever uses a KOS ID.

## What this does not cover

- **Search limits.** Search is not exhaustive: it splits terms into words (so
  `fzkml-os` matches `fzkml` and `os`), and upstream code was not searched,
  only issues, pull requests and branch names.
- **Not a substitute for repeating it.** Repeat the search before the first upstream-facing issue (KOS-313 or
  KOS-314) is filed, because upstream moves daily. The registry workflow's
  upstream check runs weekly, but it only looks for KOS IDs in upstream
  titles.
