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
| `fzkml-kernel` | `kernel/` | Kernel entry symbol; later the x86-64 architecture layer |
| `fzkml-test-stub-efi` | `tests/stubs/efi/` | UEFI entry symbol and port I/O for the QEMU harness stub; test-only |
| `fzkml-sync` | `crates/fzkml-sync/` | Lock primitives (`Send`/`Sync` impls, `UnsafeCell` access) and interrupt masking (`pushfq`, `cli`, `sti`); admitted in KOS-208 |

### Expected to join, each by its own reviewed PR

| Crate (planned) | Issue | Unsafe it needs |
|---|---|---|
| UEFI loader | KOS-104 | UEFI entry, page-table setup, jump to the kernel |
| BIOS loader | KOS-106 | Real/protected/long-mode assembly, jump to the kernel |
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
  - **One snapshot.** The base tip and the PR head are fetched once; the
    merge result, the policy and (in the trusted check) the gate's own
    version all come from that snapshot. After deciding, the gate reads the
    PR and the base again; if the head, the target branch or the base tip
    moved, the run makes no decision and the run for the new state decides.
  - **Current state, not the event.** The PR's head, base, labels and
    reviews are read from the API when the check runs, never from the event.
    A run for a head that is no longer current makes no decision, so
    re-running an old run cannot pass.
  - **Reviews are read completely or not at all.** Pages follow the API's
    `Link: rel="next"` header, so exactly 50 full pages (5,000 reviews) is a
    complete list and a 51st page is an overflow. A non-200 page, a page that
    is not a list of review objects, or more than 5,000 reviews makes no
    decision.
  - **Three outcomes.** Exit 0: review complete, or not needed. Exit 1:
    a requirement is not met; the summary names exactly what is missing (the
    label, how many more approvals of which head) and lists each review that
    did not count and why (stale, dismissed, self-approval, bot or app,
    deleted account, not a collaborator, not a listed reviewer). Exit 2: no
    decision; an API, git or data error, or a PR, head or base that changed
    under the run. Exit 2 is never a review verdict; re-run once the cause is
    fixed. Both 1 and 2 fail the check.

  **Two workflows, one authority.**

  | Workflow | Check | Trigger | Runs | Authority |
  |---|---|---|---|---|
  | `unsafe-review.yml` | `unsafe-review` | `pull_request_target` into `main`: opened, synchronize, reopened, labeled, unlabeled, edited (incl. retarget) | the base commit's gate, pinned with `GATE_SHA`; PR files only as git data | **the verdict to require** |
  | `unsafe-review-advisory.yml` | `unsafe-review (advisory)` | `pull_request` and `pull_request_review` (submitted, edited, dismissed) | the base's gate copy; the workflow file is the PR's | none: feedback only |

  GitHub runs a `pull_request_target` workflow as the base branch has it, so a
  PR cannot change the workflow or the gate that judges it, or skip the check
  by deleting the file. A `pull_request` workflow comes from the PR's merge
  result: a PR that deletes it gets no check at all (#148 is an example).
  The trusted job checks out only the base commit (`github.sha`) with a
  read-only token that it does not keep, fetches the head as git objects for
  `git merge-tree` and `git diff`, and never executes anything from the PR.

  **After a review.** `pull_request_target` has no review event. A submitted
  or dismissed review updates the advisory check at once; the trusted
  `unsafe-review` check is refreshed by re-running its job (Actions → the
  run → *Re-run jobs*), by removing and re-adding the label, or by any push.
  It reads the reviews as they are at that moment, so a dismissal after a
  pass turns the next run red. A re-run of an old run for a superseded head
  makes no decision.

  **Bootstrap.** The trusted check exists only once `unsafe-review.yml` is on
  `main`; the PR that introduces it gets only the advisory check, which runs
  the PR's own copy of the gate because the base has none. That PR needs an
  independent human review in any case.

  **What the gate cannot do alone** (repository settings, administrator
  only): require the `unsafe-review` check (and `ci-summary`) on `main`;
  restrict who can push to `main`; require an approving review of the most
  recent push from someone other than its author, dismissing stale approvals;
  optionally CODEOWNERS for the watched files with required code-owner
  review. If a merge queue is enabled, the trusted check needs a
  `merge_group` design first. `os-unsafe` (inventory validity) is a separate
  check from this human decision.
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
| Review gate (`tools/ci/unsafe-review-gate.sh`) | `unsafe-review` (trusted; `unsafe-review (advisory)` reports only) | merging would change the inventory or allow-list, and the PR lacks the label or enough eligible approvals of its head commit |
| Review gate tests (`tools/ci/unsafe-review-test.sh`) | `audit` | the gate miscounts reviews (stale, dismissed, self, bot, app, deleted, non-collaborator, unlisted, beyond page 1, exactly 5,000 vs. more), misreads a criss-cross history, rename, deletion, conflict, stacked or retargeted PR, moved base or changed gate, decides on malformed data or an API error, or a workflow loses its trusted/advisory shape |

The negative cases run on every push and PR. Each CI log therefore shows the
policy rejecting, among others, an unsafe block in a non-listed crate and an
unsafe block without a `SAFETY:` comment in a listed crate.
