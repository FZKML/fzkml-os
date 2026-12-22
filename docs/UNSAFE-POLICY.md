# Unsafe code and assembly policy (KOS-008)

Status: proposed. Owner: maintainer. Enforced by `fzkml-unsafe-audit`
(`tools/unsafe-audit`) and the `os-unsafe` and `unsafe-review` workflows.

## What memory safety does and does not show

Rust's memory safety removes classes of bugs from code that contains no
`unsafe`. It is **not** evidence of:

- **kernel security:** isolation, privilege separation and capability
  enforcement are design properties that need their own tests;
- **side-channel resistance:** timing, cache and speculative-execution
  leaks are unaffected by the borrow checker;
- **cryptographic correctness:** a memory-safe implementation can still
  compute the wrong thing;
- **correctness of the `unsafe` code itself,** or of anything that relies on
  the invariants that code assumes.

Nothing in this repository may claim any of these on the grounds that it is
written in Rust. The `unsafe` sites below are where the compiler stops
checking. This policy keeps them few, visible and reviewed.

## Rule 1: unsafe code lives only in allow-listed crates

The workspace sets `unsafe_code = "forbid"` (`Cargo.toml`). Every crate
inherits that with `[lints] workspace = true`, except the crates named in
[`governance/unsafe-allowlist.toml`](../governance/unsafe-allowlist.toml).

`forbid` also rejects `global_asm!`, naked functions, `#[no_mangle]`,
`#[export_name]`, `#[link_section]` and unsafe code in build scripts, so
assembly is covered by the same rule.

### Allow-listed today

| Crate | Path | Why |
|---|---|---|
| `fzkml-kernel` | `kernel/` | Kernel entry symbol, port I/O, framebuffer and device window mappings, CPU tables, exception and interrupt entry, APIC, HPET and MSR access, its own page tables, PAT and CR3 load, and the switch to guarded stacks (KOS-205); later the rest of the x86-64 architecture layer |
| `fzkml-test-stub-efi` | `tests/stubs/efi/` | UEFI entry symbol and port I/O for the QEMU harness stub; test-only |
| `fzkml-boot-uefi` | `boot/uefi/` | UEFI loader: firmware calls, control registers, page-table switch and the jump to the kernel |
| `fzkml-boot-bios` | `boot/bios/` | BIOS loader: real-mode and long-mode assembly, physical memory at fixed addresses, control registers, page-table switch and the jump to the kernel |
| `fzkml-test-stub-boot` | `tests/stubs/kernel-boot/` | UEFI calls, control registers, page-table switch and the jump to the kernel, for the QEMU stub that boots the kernel skeleton; test-only, superseded by the loader (KOS-104) |
| `fzkml-sync` | `crates/fzkml-sync/` | Lock primitives (`Send`/`Sync` impls, `UnsafeCell` access) and interrupt masking (`pushfq`, `cli`, `sti`); admitted in KOS-208 |

### Expected to join, each by its own reviewed PR

| Crate (planned) | Issue | Unsafe it needs |
|---|---|---|
| `fzkml-memory`, `fzkml-allocator` | KOS-203, KOS-207 | Frame and heap allocation over raw memory |
| `fzkml-hal` and driver MMIO shims | KOS-401…404 | Volatile MMIO, DMA buffers |

Everything else stays unsafe-free. That includes services, the protocol and
verifier code, user-space runtime libraries above the syscall layer, and
host tools. When a crate needs one unsafe operation, the preferred fix is to
move that operation into an allow-listed crate behind a safe interface.

### What an allow-listed crate must do

The audit checks each of these:

- It defines its own `[lints]` table, not `workspace = true`, which would
  inherit `forbid`. That table must set:
  - `unsafe_code = "deny"`, so every use needs an `#[allow(unsafe_code)]` on
    the specific item;
  - `unsafe_op_in_unsafe_fn = "deny"`, so the body of an `unsafe fn` still
    needs explicit `unsafe {}` blocks;
  - `clippy::undocumented_unsafe_blocks = "deny"` (Rule 2);
  - `clippy::missing_safety_doc = "deny"` (Rule 2);
  - `clippy::multiple_unsafe_ops_per_block = "deny"`, so one block holds one
    operation, with one justification.
- It has no crate-wide `#![allow(unsafe_code)]`. The allow goes on the item
  that needs it.
- Its allow-list entry names an owner, the scope of unsafe the crate may
  contain, and the issue that admitted it.

## Rule 2: every unsafe site is justified where it is written

- Every `unsafe { }` block and `unsafe impl` has a `// SAFETY:` comment
  directly above it. The comment states why the operation is sound *here*:
  which invariants hold and who guarantees them.
- Every `unsafe fn` and `unsafe trait` has a `# Safety` section in its doc
  comment, stating what the caller must guarantee.
- Assembly gets a comment saying what state it reads and writes, alongside
  the `options(...)` it declares.

Clippy enforces the first two. `os-build` runs clippy with `-D warnings`. A
missing comment fails the build, and the third point is checked in review.

## Rule 3: changes to unsafe code are inventoried and reviewed

[`unsafe-inventory.txt`](../unsafe-inventory.txt) lists every unsafe site in
the workspace, one line each. A line holds the crate, the file, the enclosing
item, the kind and a digest of the site's tokens:

```text
fzkml-test-stub-efi	tests/stubs/efi/src/main.rs	outb	unsafe-block	7ef258a9f4e0
```

Sites are identified by item and digest, not by line number. Moving code or
reformatting it leaves the inventory unchanged. Changing what an unsafe site
does, or adding or removing one, changes it.

### Kinds recorded

| Kind | What it covers |
|---|---|
| `unsafe-block` | `unsafe { }` blocks |
| `unsafe-fn` | `unsafe fn` items |
| `unsafe-impl` | `unsafe impl` items |
| `unsafe-trait` | `unsafe trait` items |
| `unsafe-mod` | `unsafe mod` items |
| `extern-block` | `extern` blocks |
| `static-mut` | `static mut` items |
| `asm`, `global_asm`, `naked_asm` | assembly macros |
| `unsafe-attr:*` | unsafe attributes, e.g. `#[unsafe(no_mangle)]` |
| `unsafe-in-macro` | the `unsafe` keyword inside a macro invocation or `macro_rules!` body |

The `unsafe-in-macro` kind exists because macro bodies are not checked
until they expand.

### Rules for a PR

- `fzkml-unsafe-audit check` fails if the committed inventory is not what
  the source produces. Regenerate it with
  `cargo run -p fzkml-unsafe-audit -- write`, and commit it in the same PR as
  the code.
- When merging a PR would change `unsafe-inventory.txt` or
  `governance/unsafe-allowlist.toml`, the `unsafe-review` check requires:
  1. the **`unsafe-review` label** on the PR; and
  2. **approvals of the PR's current head commit** from at least
     `[review] approvals` people (1 today) who are **eligible**: not the PR
     author, not a bot, an owner, member or collaborator of the repository,
     and, when `[review] reviewers` lists logins, one of them.

  How the gate decides (`tools/ci/unsafe-review-gate.sh`, tested offline by
  `tools/ci/unsafe-review-test.sh`):
  - **What merging would change.** It compares the current tip of the base
    branch with the result of merging the PR into it (`git merge-tree`).
    This stays right when the histories have several merge bases, as stacked
    PRs do, where `git diff base...head` can pick a stale one. A rename or
    deletion of a watched file is a change. A PR that conflicts with its
    base fails until the base is merged into it.
  - **Every review counts once.** All review pages are read. Each reviewer's
    latest approve, request-changes or dismissal decides; comments do not.
    An approval of an earlier commit does not count, so changing the PR
    after approval needs a fresh approval.
  - **The policy comes from the base branch**, so a PR cannot lower the
    count or name its own reviewers. A base with no policy (the PR that
    introduces it) gets the built-in floor: one eligible approval.
  - **The gate itself comes from the base commit.** The workflow runs the
    base's copy of the script and decision filter, and reads the PR's files
    only as git data. Only the PR that first adds the gate runs its own
    copy.
  - **Current state, not the event.** The PR's head, base, labels and
    reviews are read from the API when the check runs. A run for a head that
    is no longer current fails, so re-running an old run cannot pass. The
    check runs again on pushes, label and base changes, edits and reviews.
  - **Anything unexpected fails closed**: an API error, an unreadable
    policy, more than 5,000 reviews, a closed PR.

  **What the gate cannot do alone.** The workflow file that starts the gate
  is the PR's own copy, as for every `pull_request` workflow, and the check
  only blocks a merge if `main` requires it. Enforcement therefore needs two
  repository settings, which only an administrator can make: `unsafe-review`
  as a required status check on `main`, and a ruleset or branch protection
  that requires an approving review of the most recent push from someone
  other than its author.
- Reviewers check every changed line of the inventory against the code. For
  each site: is it in a crate whose allow-list scope covers it? Does the
  `SAFETY:` comment state real invariants? Could the operation move behind an
  existing safe interface?

## What this policy does not cover

- **Dependencies.** Third-party crates may contain unsafe code, and their
  macros may expand to it without the `unsafe_code` lint firing in our crate.
  They are controlled through the dependency ledger and review
  ([docs/DEPENDENCY-POLICY.md](DEPENDENCY-POLICY.md), KOS-009), not through
  this inventory.
- **Firmware, microcode and device behaviour.** These are part of the trusted
  computing base (ADR 0002, KOS-005).
- **Hardware isolation.** DMA-capable devices can bypass memory protection
  until an IOMMU is in use and evidenced (ADR 0009, KOS-401).

## Checks

| Check | Where | Fails when |
|---|---|---|
| `fzkml-unsafe-audit check` | `os-unsafe` → `audit` | a non-listed crate does not inherit the workspace lints; an allow-listed crate lacks a required lint; a crate-wide `allow(unsafe_code)` appears; an unsafe site is outside an allow-listed crate; the inventory is stale; the allow-list names a missing crate or omits owner, scope or issue |
| Negative cases (`tools/ci/unsafe-negative.sh`) | `os-unsafe` → `audit` | any of the six deliberate violations is *accepted*, or rejected for the wrong reason |
| Clippy with `-D warnings` | `os-build` | an unsafe block lacks `SAFETY:`, or an unsafe fn lacks `# Safety` |
| Review gate (`tools/ci/unsafe-review-gate.sh`) | `unsafe-review` | merging would change the inventory or allow-list, and the PR lacks the label or enough eligible approvals of its head commit |
| Review gate tests (`tools/ci/unsafe-review-test.sh`) | `audit` | the gate miscounts reviews (stale, dismissed, self, bot, non-collaborator, unlisted, beyond page 1), misreads a criss-cross history, rename, deletion, conflict or moved base, or passes where it must fail closed |

**Current mode of the review gate.** The `unsafe-review` check **reports** an
unmet review in the job summary and as a warning, but does not fail, while the
project has a single maintainer: no reviewer other than the author exists, and
GitHub does not let an author approve their own PR. It starts failing when a
maintainer sets the repository variable `UNSAFE_REVIEW_ENFORCE` to `true` (the
same switch as `DCO_ENFORCE` in CONTRIBUTING.md). In this version of the gate
an error (an API or git failure, a conflict, a moved head) also exits 1, so it
is reported the same way; re-run the job to see whether the cause persists.

The negative cases run on every push and PR. Each CI log therefore shows the
policy rejecting, among others, an unsafe block in a non-listed crate and an
unsafe block without a `SAFETY:` comment in a listed crate.
