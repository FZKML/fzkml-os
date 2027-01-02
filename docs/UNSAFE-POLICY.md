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
| `fzkml-kernel` | `kernel/` | Kernel entry symbol, port I/O, framebuffer and device window mappings, CPU tables, exception and interrupt entry, APIC, HPET and MSR access, its own page tables, PAT and CR3 load, the switch to guarded stacks (KOS-205), the heap (KOS-207) and the context switch (KOS-209); later the rest of the x86-64 architecture layer, user address spaces and their erasure, the entry to ring 3, the copy routine for user memory and the system call entry |
| `fzkml-test-stub-efi` | `tests/stubs/efi/` | UEFI entry symbol and port I/O for the QEMU harness stub; test-only |
| `fzkml-boot-uefi` | `boot/uefi/` | UEFI loader: firmware calls, control registers, page-table switch and the jump to the kernel |
| `fzkml-boot-bios` | `boot/bios/` | BIOS loader: real-mode and long-mode assembly, physical memory at fixed addresses, control registers, page-table switch and the jump to the kernel |
| `fzkml-test-stub-boot` | `tests/stubs/kernel-boot/` | UEFI calls, control registers, page-table switch and the jump to the kernel, for the QEMU stub that boots the kernel skeleton; test-only, superseded by the loader (KOS-104) |
| `fzkml-test-stub-init` | `tests/stubs/init/` | Entry symbol, the `syscall` instruction and reads of its own memory, for the ring 3 program that checks how the kernel starts `init` (KOS-308); test-only |
| `fzkml-sync` | `crates/fzkml-sync/` | Lock primitives (`Send`/`Sync` impls, `UnsafeCell` access) and interrupt masking (`pushfq`, `cli`, `sti`); admitted in KOS-208 |
| `fzkml-runtime` | `crates/fzkml-runtime/` | User-space runtime (KOS-309): the `syscall` instruction, the process entry point, StartInfo, the IPC buffer, filling a child process's memory, mapping the initramfs in `init`, memory shared with other processes (KOS-315), reading how much stack was used, and the global allocator, so that services stay unsafe-free |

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
does, or adding or removing one, changes it. When a site reads a file in
with `include_str!` or `include_bytes!` (for example
`global_asm!(include_str!("stage2.s"))`), the file's bytes are part of its
digest, so editing the file changes the inventory too.

### Kinds recorded

| Kind | What it covers |
|---|---|
| `unsafe-block` | `unsafe { }` blocks |
| `unsafe-fn` | `unsafe fn` items |
| `unsafe-impl` | `unsafe impl` items; the digest covers the whole impl (where clause and safe items included: they are what the unsafe contract is about) |
| `unsafe-trait` | `unsafe trait` items |
| `unsafe-mod` | `unsafe mod` items |
| `extern-block` | `extern` blocks |
| `static-mut` | `static mut` items |
| `asm`, `global_asm`, `naked_asm` | assembly macros |
| `unsafe-attr:*` | unsafe attributes, e.g. `#[unsafe(no_mangle)]`; `unsafe-attr:cfg_attr` when one sits inside `cfg_attr`. The digest covers what the attribute makes unsafe: a function's signature, a static's type and value, or the whole item |
| `unsafe-in-macro` | a macro call whose own tokens hold the `unsafe` keyword, `asm`, `global_asm` or `naked_asm` or an unsafe attribute's name (`no_mangle`, `export_name`, `link_section`, `naked`); the digest covers the call's tokens. A call whose tokens define a macro (`macro_rules`) is refused (`forbidden:macro-in-macro`), as is a `macro_rules!` body with unsafe code (see "Code the scan must see") |
| `macro-def` | every `macro_rules!` definition, in any crate (item `NAME!`) |
| `build-script` | every build script (`build.rs`, or the file `[package] build` names), in any crate (item `(build-script)`); its digest covers the whole file, which may not load other files with `mod`, and a crate with one may not have path build-dependencies |

The `unsafe-in-macro` kind exists because a call's tokens are not checked
until they expand. `macro-def` exists because a macro's body is pasted into
the unsafe block that calls it: `unsafe { poke!() }` records only the call,
so the definition is recorded too, and changing the body changes the
inventory. `build-script` exists because a build script runs on the
builder at build time and decides what is compiled and linked: changing
one needs a review. These two are the only kinds allowed outside
allow-listed crates.

The other direction, a macro whose body holds the unsafe code, is closed by
a rule rather than a kind: a `macro_rules!` definition may not contain unsafe
code at all (anything `unsafe-in-macro` looks for: `forbidden:unsafe-in-macro-rules`).
A call records nothing, and what a body expands to depends on where it is
called: the caller's tokens (`$x`), plain names, method calls and
`Type::item` paths all resolve at the call site (only local variables,
labels and `$crate` are hygienic), so the unsafe code a signed body runs
could differ from call site to call site with no inventory change. Put the
unsafe code in a function, recorded like any other site, and have the
macro call it (`$crate::cpu::hlt()`).

### Code the scan must see

The audit reads the `.rs` files of each workspace package and nothing else,
so it rejects every way to compile Rust from somewhere it does not read.
Names are compared as the compiler resolves them, so a raw identifier
(`r#include!`, `#[r#path]`) is the same as the plain one.
`fzkml-unsafe-audit check` fails on:

| Construct | Why |
|---|---|
| `#[path = ...]`, also inside `cfg_attr` or written in a macro | loads a module from any file, including one that is not `.rs` or lies outside the package |
| `mod x;` for which neither `x.rs` nor `x/mod.rs` is a file the scan read | the compiler would load a file written at build time (by a build script, for example), which nothing scans |
| `mod x;` in a build script, or a `[build-dependencies]` entry with a `path` | code that runs at build time and can rewrite the sources, outside the build script's digest |
| `include!`, `include_str!` or `include_bytes!` anywhere in the audit's own source, called or named (a `use` under another name included) | the file read in would change the audit without being a file of the check |
| in assembly text (an `asm!`, `global_asm!` or `naked_asm!` template, or a file one pins with `include_str!`): `.incbin`, `.include` or `.altmacro` in any letter case, a statement whose first word comes from a macro argument (`.\a`, `\a "f"`), or a macro call other than `include_str!` and `cfg!` among the arguments | the assembler would read in a file whose bytes the site's digest does not cover; `.macro`, `.irp` and `.rept` stay usable, since their text is all in the site |
| `include!`, or the word `include` anywhere in a macro's tokens | pastes in a file the scan never parses |
| in a macro's tokens (a call's or a `macro_rules!` body's): a `#` not followed by literal brackets (`# $g`), a repetition that expands to a macro's name (`$($m)* !`), the name of an assembly or include macro not called right there (`emit!(core::arch::global_asm !)`), or an unsafe attribute's name inside an attribute's brackets | each check reads one token stream, so a call and a body could each hold half of a construct none of them sees whole: an attribute passed in to a body's `# $g`, an `asm` name pasted where its `.incbin` text is, an unsafe `link_section` put on a body's `static` from the call |
| a `tt` fragment in a `macro_rules!` matcher (`$x:tt`, `$($rest:tt)*`) | a `tt` carries any single token from the call, a `!`, a `#` or a keyword, and pasted beside the body's own tokens builds what neither half holds (`$a $b (".incbin ..")` called with `global_asm ! ()`, `$h [..]` called with a `#`), which no check of either half sees. Token-muncher macros are given up for this |
| an `ident` fragment in a `macro_rules!` matcher (`$x:ident`) | an `ident` takes any keyword from the call as well as a name: `$e $c $n;` called with `(extern, crate, x)` loads a crate, and `$u { .. }` called with `unsafe` is an unsafe block whose body shows no `unsafe`. The fragments left (`expr`, `ty`, `path`, `pat`, `block`, `item`, `stmt`, `literal`, `lifetime`, `vis`, `meta`) arrive as one opaque piece that is never read again as a keyword, `!` or `#` |
| a `use` with a metavariable in its tree, in a macro's tokens (`use core::arch::$p as n`, `use $p;`) | it imports or renames a name the call chose, such as an assembly macro under a name no check knows, after which calls under the new name are read as plain macros |
| a `!` in a `macro_rules!` matcher (`($p:path ! ())`) | the pattern takes a call such as `global_asm!()` apart, so the call looks like a call while only the name reaches the body |
| `macro_rules!` inside a macro's tokens (a macro defined by an expansion) | the scan never reads that definition, and it can take `unsafe` from the outer call (`mk!(unsafe)` defining `raw!` as `unsafe { $e }`), so each later `raw!(..)` would be unsafe code with no site |
| a `!` right after `*`, `+` or `?` in a macro's tokens | that is where a repetition ends, whatever its separator (`$($m)::* !`), so the `!` calls a macro whose name the repetition pastes |
| the keyword `mod` anywhere in a macro's tokens (`id! { mod helper; }`) | the parser leaves macro tokens unread, so the module rules above never see that `mod`: in a build script it loads code outside the script's digest, in a crate a file the build may write |
| inside an unsafe site, `env!`, `option_env!`, or `include_str!`/`include_bytes!` of anything but a literal path below the source file's directory (no `..`) naming a regular file; any of these inside a macro body | the site's digest could not cover what it reads in (an `include_str!` in a macro resolves against wherever the macro is used) |
| `#![feature(..)]`, also inside `cfg_attr` | needs a nightly toolchain, and unstable syntax can be left unread by the parser |
| syntax the parser keeps as raw tokens (`macro` 2.0, `safe fn` in an extern block, unstable forms) | the scan cannot see inside it |
| a `.rs` file outside every workspace package, unless it belongs to another cargo package (one no member depends on, such as `tools/porting/verifier-probe`) | the scan never reads it; a later PR could make it part of a crate without its code appearing in any diff |
| `cargo-features` in a manifest | unstable cargo features can pass compiler flags the audit never sees |
| a `macro_rules!` definition (also one written inside a macro's tokens) whose body holds unsafe code: the `unsafe` keyword, an assembly macro or an unsafe attribute's name (`forbidden:unsafe-in-macro-rules`); a macro *call* whose own tokens hold unsafe code is allowed and recorded as an `unsafe-in-macro` site over those tokens | a definition records nothing where it is called, and the body's names resolve at each call site, so the signed body would not say what it runs |
| a `const` operand of `asm!`, `global_asm!` or `naked_asm!` that is not a literal | its value is pasted into the assembly text, so a const defined elsewhere could change the instructions |
| a static under an unsafe attribute (`no_mangle`, `export_name`, `link_section`) whose type or value uses a name (anything but primitive types, literals and a pinned `include_bytes!`/`include_str!`), or any such static written inside a macro | what the symbol or section holds would depend on code outside the site's digest (`static BLOB: [u8; 2] = CODE;` in an executable section) |
| importing `include`, `include_str`, `include_bytes`, `asm`, `global_asm` or `naked_asm` under another name (`use core::include as inc`) | the call would no longer name the macro |
| `extern crate` other than `core`, `alloc`, `std`, `test`, `proc_macro` | can load a prebuilt library from a `-L` search path |
| a macro called through a metavariable (`$m!`), or a metavariable anywhere in an attribute (`#[$a]`, `#[cfg_attr(all(), $p = "x")]`) | hides which macro or attribute the expansion uses |
| a package directory or source path with a character outside `A-Z a-z 0-9 . _ - /`, or a part starting with `-` | the inventory is tab-separated, and paths are shown to the signer and passed to git |
| a symbolic link in a package, or outside packages one that cargo or rustup go through (a `.cargo` part anywhere in its path, a root `Cargo.toml`, `Cargo.lock`, `rust-toolchain` or `rust-toolchain.toml`, in any case, or a package directory or its parent) (the audit; a root `target` link and, in a workspace without a root package, local links such as a `.venv` or `node_modules/config` are left alone; a root package's own walk refuses every link but `target`); any symbolic link in the merge result (the trusted check) | the scan does not follow links, and cargo and rustup do: a `.cargo` link makes cargo read a config under a name the audit never checks |
| a target whose source file (`[lib] path`, `build`, ...) is outside the package's own files | that file is never scanned |
| a path dependency that is not a workspace member, or a non-empty `[workspace] exclude` | that crate is never scanned |
| `[patch]` or `[replace]` in a manifest | swaps in code from elsewhere |
| any cargo config but `.cargo/config.toml` at the workspace root, or one holding anything but `[alias]` and `[target.<triple>] rustflags` made of `-C` options from a fixed list (`relocation-model`, `code-model`, `force-frame-pointers`, `target-cpu`, `target-feature`) | `paths`, `[source]`, `[build]`, `[env]`, linkers, `-L`, `--extern`, `--cfg` and `-Z` can change what is compiled |
| an alias that runs anything but `build`, `check`, `clippy`, `test` or `doc` with packages, targets and profiles by plain name, the switches `--locked`, `--frozen`, `--offline`, `--release`, `--workspace`, `--all-targets`, `--lib`, `--bins`, `--tests`, and after `--` only lint levels | `--manifest-path`, `--config`, `-Z`, `--target-dir` or a target spec file could point the documented `cargo kernel` at code the scan never reads |
| a `proc-macro` crate in the workspace | the code it generates is never scanned or signed, so changing the generator would change unsafe code with no inventory change |
| a workspace target that runs doctests (a library without `doctest = false` under `[lib]`) | rustdoc compiles doc code blocks outside every lint of the crate, `forbid(unsafe_code)` included, and the scan does not read doc text; any model of which blocks rustdoc compiles would be one more thing to get wrong |
| a `.rs` file whose first line starts with `#!` but not `#![` (a shebang) | rustc drops such a line, but only when the next token is not `[`, and it and the scan disagree on what whitespace is: `#!<NO-BREAK SPACE>[..] /*` hides the whole file from the scan while rustc compiles it |
| a crate or target on an edition other than 2024 | syn lexes Rust as edition 2021 and later do, rustc by the crate's edition: before 2021, `cr#""` is three tokens to rustc and one string to syn, so the code up to the next `"#` is compiled but never scanned |
| committed build output: a `target/` directory at the root (in any case), a `.fingerprint` or `incremental` directory, or a `.rlib`/`.rmeta` file; and any object or library (`.a`, `.o`, `.obj`, `.lib`, `.so`, `.dylib`, `.dll`, in any case) (the trusted check refuses the merge result) | a fresh checkout writes it after the sources, so cargo takes it as up to date and links machine code built from source the audit never read; an object or library is machine code no digest covers |
| a `link(...)` attribute, also inside `cfg_attr` or another attribute, or written in a macro | `#[link(name = "../../x/libfw.a", modifiers = "+verbatim")]` links a committed file into the binary, and a later PR could swap its machine code with no change to any site |
| a `debugger_visualizer(...)` attribute, also inside `cfg_attr` or written in a macro | `#![debugger_visualizer(gdb_script_file = "../docs/x.py")]` copies a file no digest covers into the binary, where gdb may run it as Python, and a later PR could change the file with no change to any site |
| a `[workspace] members` or `default-members` entry that is not a package directory spelled as lower-case `[a-z0-9_-]` parts (no glob, `.`, `..` or capital letter), members that are not exactly the package directories cargo finds, or a default member outside `members` | cargo looks a pattern part without a wildcard up through the file system: on macOS or Windows `tools/*/Q/..` also matches `tools/evil/q`, and adds a package the audit on Linux never sees as a member |
| a file name outside `[A-Za-z0-9._/-]` or with a part ending in `.`, two names (files or directories) that differ only in case, a `.rs` file (in any case) with a capital letter anywhere in its path (cargo finds `src/lib.rs`, `src/main.rs`, `src/bin`, `tests`, `examples`, `benches` and modules by name), or a name cargo, rustup or git reads (`Cargo.toml`, `Cargo.lock`, `.cargo`, `config`, `config.toml`, `rust-toolchain`, `rust-toolchain.toml`, `.gitattributes`, `target`, `build.rs`) in another case (the trusted check refuses the merge result) | the audit reads the tree on Linux, where `kernel/cargo.toml` is just a file; a checkout on macOS or Windows reads it as the manifest, and writes one of `a.rs` and `A.rs` over the other, so what is built there is not what was scanned and signed |

None of these is used today. A PR that needs one changes the audit first.

The toolchain file and `.cargo/config.toml` are watched like the
inventory (only `rust-toolchain.toml` at the workspace root is allowed:
the legacy `rust-toolchain` file, or one in a subdirectory, fails the
audit, since rustup reads the legacy file as TOML where line order
decides, while the change compares it as a set of lines): changing the toolchain
or the build configuration needs the same review, since a nightly enables
syntax the scan may not read and the config decides how the kernel is
built. The TOML files are compared by meaning, as the allow-list is; a
watched TOML file that Python's TOML 1.0 parser cannot read is refused
rather than signed as an opaque hash.

The check itself is watched too: every file under `tools/unsafe-audit/`,
the gate's scripts (`tools/ci/unsafe-review-gate.sh`,
`unsafe-review-change.py`, `unsafe-review-decide.jq`,
`unsafe-signoff.sh`), its workflows (`unsafe-review.yml`,
`unsafe-review-advisory.yml`), the packages `fzkml-unsafe-audit` is
built from as `Cargo.lock` pins them (name, version, source, checksum: a
registry package by its checksum, a git package by the full commit id
its source ends in, `#COMMIT`; one without it is refused, and so is a
second package named `fzkml-unsafe-audit`),
and the root `Cargo.toml` by meaning (its `[workspace]` tables, which the
audit's manifest inherits from, and `[profile]`, `[patch]` and `[replace]`,
which its build uses), except the lists of member directories. The audit
is built from `tools/unsafe-audit/Cargo.toml`, and `check` refuses a tree
where `fzkml-unsafe-audit` is anywhere else or named twice, so moving it
in the member list cannot swap in another program.
A PR that changes how unsafe code is checked needs a sign-off like one
that changes unsafe code. Files are entered by the SHA-256 of their bytes,
and the sign-off script shows how they differ from `main`. The audit may
not depend on a path or workspace crate (`Cargo.lock` would not pin its
code), and the files of the check must have plain names
(`[A-Za-z0-9._/-]`): every entry is checked against its format before
it is used, so no file name can write entries of its own.

The trusted check reads the committed bytes, but a checkout applies
`.gitattributes`: `working-tree-encoding`, `eol`, `text`, `filter` or
`ident` can make the file the compiler reads differ from the one the audit
read. So a merge result whose `.gitattributes` (in any directory) sets
anything but `diff`, `-merge`, `binary`, `-text`, `export-ignore`,
`whitespace`, `delta` or `linguist-*`, or defines a macro attribute, fails
the check, as does a file mode that is not a regular file, link or
submodule. A file with the old `100664` mode is read like any other.
The root `.gitattributes` must also hold the line `* -text` (and no file
may say `!text`, and every `.gitattributes` must be short lines of printable
ASCII, since git stops at a NUL byte and skips a line of 2048 bytes or more,
so it could read other lines than the check did): a file with `text` unspecified is converted by
`core.autocrlf` or `core.eol`, which Git for Windows turns on by default,
and an `include_bytes!` blob with an LF byte would gain a CR before it on
such a checkout, so the bytes compiled there would not be the ones signed.

### Rules for a PR

- `fzkml-unsafe-audit check` fails if the committed inventory is not what
  the source produces. Regenerate it with
  `cargo run -p fzkml-unsafe-audit -- write`, and commit it in the same PR as
  the code.
- The trusted `unsafe-review` check runs the base branch's audit on the
  result of merging the PR, so an inventory that does not match the code
  fails the check even when the PR's own workflows were changed or skipped
  (see *Inventory checked in the trusted job* below).
- When merging a PR would change an unsafe site (a line of
  `unsafe-inventory.txt`), an entry of `governance/unsafe-allowlist.toml`, a
  key in `governance/allowed_signers`, a line of the toolchain files or of
  `.cargo/config.toml`, a file of the check itself or a package the audit
  is built from, the `unsafe-review` check requires:
  1. the **`unsafe-review` label** on the PR; and
  2. **approvals** from at least `[review] approvals` people (1 today). An
     approval is either
     - a **review approving the PR's current head commit** from someone
       **eligible**: not the PR author, not a bot, an owner, member or
       collaborator of the repository, and, when `[review] reviewers` lists
       logins, one of them; or
     - a maintainer's **signed sign-off** covering the PR's unsafe change
       (below), which may come from the PR author. A person who both
       approves and signs counts once (logins are compared without case).

     With `[review] count_reviews = false`, as today, **reviews do not
     count at all**; only signed sign-offs do. Agents act with the
     maintainer's GitHub account, so an approval from it shows nothing: it
     could be given to any PR another account opened (a fork PR whose branch
     the maintainer account may push to, a bot's PR). Set it to `true` once
     reviewers have accounts no agent can use.

  **Signed sign-off (one maintainer).** While the project has a single
  maintainer, nobody else can approve, and agents that open PRs act on
  GitHub as that maintainer: a label, comment or approval from that account
  cannot show that a person looked. A sign-off is an SSH signature by a key
  only the maintainer holds.
  - **Entries.** `tools/ci/unsafe-review-change.py` turns what merging would
    change into entries, one per line: `+` or `-`, the file, and the line.
    Inventory and `allowed_signers` lines (split on line feeds only) are
    compared as sets once repeats are numbered: the second copy of a line
    is `LINE<TAB>#2`, the third `#3`. Order and position do not matter, but
    a new copy of a site is an entry no earlier sign-off holds. The allow-list is parsed and compared by
    meaning, flattened to lines like `crate[fzkml-kernel].scope = "..."`
    (keys that are not plain words are quoted, values are ASCII-only JSON),
    so moving a value from one crate to another is a different entry and two
    different files never give the same entries (dates are written as
    tagged JSON, so a table key starting with `$` inside a value written
    as JSON, a list that mixes tables with other values or nests lists, is
    refused). In the inventory, comments may only come before the first
    record, and a record has at most five fields; the audit escapes tabs,
    newlines and other characters outside printable ASCII in item names. A line-compared or
    TOML-compared watched file (the inventory, `allowed_signers`, the
    allow-list, the toolchain files, `.cargo/config.toml`) holding a
    control character (other than tab; a carriage return before a line
    feed is dropped, and in a line-compared file also one at the end of the
    file, while a TOML-compared file must be TOML 1.0, where a carriage
    return may only come before a line feed) or an invisible format character such as a bidi
    override fails the check: the entries a maintainer reads must be the
    entries that count. The root `Cargo.toml` and the `Cargo.lock`
    packages are entered as ASCII-escaped JSON, and the check's own files
    by SHA-256, shown as an escaped diff. The script reads git objects
    only, without global or system git configuration, so neither those,
    the working directory nor hunk layout changes the result.
  - **Signing.** From your own checkout, run main's copy of the script,
    never a copy from a PR branch (the gate's summary prints this line):

    ```sh
    git fetch --no-tags origin +refs/heads/main:refs/unsafe-signoff/main && bash <(git show refs/unsafe-signoff/main:tools/ci/unsafe-signoff.sh) PR BASE_BRANCH
    ```

    Keep the fully qualified refs. With `git show origin/main:...`, a tag
    named `origin/main`, which anyone who can push can create and which a
    plain `git fetch` copies to your checkout, is read before the
    remote-tracking branch, and you would run its script. The script warns
    when such a ref exists.

    BASE_BRANCH is the branch the PR merges into, as the summary prints it:
    for a stacked PR, its parent's branch. Left out, the script asks GitHub
    with `gh`, and stops if it gets no branch name back; given, it warns
    when GitHub says otherwise. It is only checked: what you sign is always
    the PR's change against `main`, the PR's head merged into `main` (a PR
    that conflicts with `main` needs `main` merged into it first). It takes the
    change script and the key list from `origin/main`, and finds your login
    as the name `allowed_signers` gives your `user.signingkey`. Before
    showing anything as signable, it builds `fzkml-unsafe-audit` from `main`
    (once per version of its source, kept under `.git/unsafe-signoff`) and
    runs it on the merge result the way the trusted check does; if the
    committed inventory is not what that code produces, it stops. You
    cannot check a digest against code by eye, so this is what ties the
    digests you sign to the code you are shown. It then shows the entries;
    every added site in full, as `fzkml-unsafe-audit sites` from main
    locates it in the merge result (its lines, numbered); every file those
    sites include, whole (text) or as a hex dump (binary, up to 64 KiB;
    larger is refused), since its bytes are part of the digest; and, for
    context, every file the entries name compared with `main`: a diff when
    main's inventory records the file and merging changes it, otherwise the
    whole file; a diff against `main` of every file of the check itself
    that merging changes; and every signing key the PR adds, by its
    `ssh-keygen` fingerprint, marked as your own key or not, with a warning
    when a login main already lists (yours above all) would get another
    key. A key that is not yours, or a second key for a listed login, needs
    a second answer (`add key`) before anything is signed. Nothing is
    compared with or signed against BASE_BRANCH: a digest holds
    wherever its content appears, and for a stacked PR the parent branch is
    whatever was last pushed to it, so a diff against it could leave out
    code the signature then covers in the PR into `main`, and entries
    against it could pair a removal there with an addition here. Git runs without your global and
    system configuration and the PR's attributes (the checkout's own
    `.git/config` still applies), paths are taken literally, everything but
    printable ASCII is shown as `<U+XXXX>` (a tab as `<TAB>`; so invisible
    or blank letters, bidi overrides and look-alike letters stand out),
    every line is cut to the terminal's width (read from the terminal
    itself, then `COLUMNS`, else 40) with each further piece
    indented, so the terminal never wraps PR text to the start of a line,
    and every source line is prefixed with `| ` so it cannot pass for an
    entry. Then come the
    entries again with their count, and the question. It refuses inventory
    entries without the audit's columns, and a merge result with a
    symbolic link or submodule. It then signs the entries as an annotated tag
    `unsafe-review/DIGEST/LOGIN` (message:
    `unsafe-review: approve OWNER/REPO DIGEST`, a blank line, the entries;
    DIGEST is their SHA-256), checks that the signature verifies for LOGIN
    against `allowed_signers` on main, and pushes it, replacing whatever is
    at that name (only your key can make a tag there count) and removing a
    ref that would block the name. Last, it removes and re-adds the
    `unsafe-review` label, which starts a fresh trusted run. It needs git
    2.38+ (`merge-tree --write-tree`), OpenSSH 8.2+, Python 3.11+ and Rust
    through rustup (it installs the toolchain `main` pins on first use),
    and runs under the bash 3.2 that macOS ships.
  - **Later review of code already on main.** Unsafe code that merged
    before any key was listed has no sign-off, and no PR to sign. The same
    script, run from main in the same way, has a mode for it:

    ```sh
    git fetch --no-tags origin +refs/heads/main:refs/unsafe-signoff/main && bash <(git show refs/unsafe-signoff/main:tools/ci/unsafe-signoff.sh) main
    ```

    With `main` alone it only reads: it lists every unsafe site on main and
    whether a listed key signed it, and needs no key. Followed by files or
    directories (`main boot/bios/src kernel/src/heap.rs`), it signs the
    unsigned sites in them, so the work can be done in parts small enough
    to read. `main governance/unsafe-allowlist.toml` does the same for the
    allow-list's entries, which a change merged without a sign-off also
    leaves unsigned. It makes the same checks as for a PR (main's audit must find
    that the inventory is what the code gives; every site and every file it
    includes is shown whole, escaped; the answer must be `yes`) and pushes
    the tag `unsafe-later/DIGEST/LOGIN`, whose message starts
    `unsafe-later: reviewed OWNER/REPO DIGEST`.
    - **What it means.** The maintainer reviewed that code after it had
      merged. It is not a second-person or independent review, and it does
      not say that the code was signed when it merged.
    - **What it does not do.** It approves no PR. The gate reads only
      `unsafe-review/` tags with the `unsafe-review: approve` message, so a
      later review does not count there even when renamed. If main drops a
      site and a PR brings it back, that PR needs a sign-off again.
    - **What the report counts.** A site is signed when a valid tag of
      either kind holds exactly its inventory line: the same crate, file,
      item, kind and digest, and the same copy number when the line
      repeats. A changed or copied site is unsigned. A later review counts
      only if its tag is on a commit of main. The report shows which kind
      of signature it found. No check requires it.
  - **Counting.** The gate fetches every `unsafe-review/*` tag and keeps a
    tag only if it is an annotated tag of that name, its message names this
    repository (case aside) and the SHA-256 of its entries, it is SSH-signed,
    `git verify-tag` accepts it against `allowed_signers` **as the base
    branch has it**, and the login in its name is the principal the
    signature verifies for (the first field of the matching key line, a
    GitHub login). A signer approves when every entry of the PR's change is
    covered by that signer's valid tags. A tag counts only whole: each of
    its entries must be one the PR's change makes, or hold in the
    merge result (a `+` line merging leaves in place, a `-` line it leaves
    out). So part of a signed change is never signed on its own (half of a
    refactor of the check, the new line of a key rotation without dropping
    the old one, or a PR that undoes one line of a signed change while
    using the rest); a PR that keeps only part of what was signed needs a
    new signature. Because repeats are numbered,
    adding a copy of a signed site, in the same PR or a later one, needs a
    new signature. The summary says how many are covered otherwise.
    When `[review] reviewers` lists logins, the signer must be one of them.
  - **Once per entry, not per push.** Entries name unsafe sites by content,
    not commits: pushes of safe code, rebases and merging the base keep a
    sign-off. A new or changed site, allow-list value or key is a new entry
    and needs signing. In a stack, sign each PR: each signature covers
    that PR's whole change against `main`, its parents' entries included,
    and once a parent merges, those entries hold on `main`, so the child's
    tag still counts.
  - **What it covers.** An inventory line records an unsafe site by crate,
    file, item, kind and a 48-bit digest of its tokens, and the trusted job
    checks the inventory against the code, so a signed entry stands for that
    site as written. A later change to safe code that an unsafe site relies
    on (a length check, an invariant upheld elsewhere) does not void it,
    which is why `SAFETY:` comments name their invariants (Rule 2). The
    same holds for data an unsafe block reads through a name: if a block
    copies a `const` into executable memory, the const is not part of the
    block's digest, so review such a block as covering whatever that name
    may later hold, or keep the data inside the site. More generally, a
    digest covers tokens, not what the names in them resolve to: a change
    elsewhere to an import or to the function a site calls can change what
    a signed site does, without changing its entry. Review the functions an
    unsafe site calls as part of it, and keep them in the allow-listed
    crate. An entry
    stays signed for good: removing a site and adding the identical site
    back later needs no new signature, as long as the rest of the tag that
    signed it holds in the merge result (what `main` has after this PR) or
    is part of this PR's change.
  - **Keys.** `governance/allowed_signers` lists
    `LOGIN namespaces="git" KEYTYPE KEY` lines (KEYTYPE one of
    `ssh-ed25519`, `sk-ssh-ed25519@openssh.com`,
    `ecdsa-sha2-nistp256`/`384`/`521`, `sk-ecdsa-sha2-nistp256@openssh.com`
    or `ssh-rsa`; fields separated by spaces or tabs), and only lines of
    that form (one login in lower case, no other options, no comment), the key written exactly as ssh-keygen writes it (no padded
    number, no trailing bytes, canonical base64), each key on one line only (`git verify-tag` names the first
    line holding a key, so a key on two lines would make who signed depend
    on line order): a quoted
    option can hold a second key that a reader, or a script, takes for
    the real one. A change to it is
    watched like unsafe code, and only keys already on the base count, so a
    PR cannot sign itself in with a key it adds. With no key listed,
    sign-offs are off and the summary says so. Anyone who can push tags can
    create or replace an `unsafe-review/*` tag, but only a listed key makes
    it count; a replaced or deleted tag is a denial of service, not a pass
    (run the script again). A tag ruleset does not help while agents push
    with the maintainer's account: it would only stop the script from
    replacing a squatted tag.
  - **Your setup, once** (OpenSSH 8.2+, git 2.38+, Python 3.11+): an SSH
    signing key that stays on your machine (a hardware key or one with a
    passphrase is best, since agents also run with your GitHub identity),
    and `git config --global gpg.format ssh` and
    `git config --global user.signingkey ~/.ssh/KEY.pub`.

  **Inventory checked in the trusted job.** The `pull_request_target` job
  builds `fzkml-unsafe-audit` from the base commit. The gate writes the
  merge result out from git objects (no `.gitattributes`, so `export-ignore`
  cannot hide files; attributes that would change a checkout fail the
  check, see "Code the scan must see") and runs `fzkml-unsafe-audit check` there. A merge
  result holding a symbolic link or a submodule fails the check before the
  audit runs, since neither is written out for it. The audit only runs `cargo metadata`, offline, and the gate starts
  it with the toolchain's own `cargo` and `rustc` binaries (no rustup proxy,
  so the PR's `rust-toolchain.toml` is not read), with `RUSTC` and both
  rustc wrappers set in the environment, which overrides the PR's
  `.cargo/config.toml`, and with no token in its environment. If the audit
  fails, the check fails: regenerate the inventory and commit it. The
  audit's output quotes the PR's text, so it goes to the job log only,
  never into the rendered summary. The
  advisory workflow skips this step and says so.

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
  - **The policy and the keys come from the base branch**, so a PR cannot
    lower the count, name its own reviewers, turn reviews back on or add
    its own key. A base policy the gate cannot use (`approvals` below 1 or
    not a number, `reviewers` not a list of login-shaped names (a letter or digit, then
    up to 38 letters, digits or hyphens), `count_reviews` not
    true or false) makes no decision. A base with no policy file (the PR
    that introduces it) gets the built-in floor: one eligible approval.
  - **One snapshot.** The base tip and the PR head are fetched once; the
    merge result, the policy, the keys and (in the trusted check) the gate's
    own version all come from that snapshot. The trusted check decides only
    when the commit its audit was built from is the base tip it evaluates: a
    re-run of an old run after `main` moved makes no decision, since an
    older audit might miss what the base's own audit catches. After deciding, the gate reads
    the PR and the base again; if the head, the target branch or the base
    tip moved, the run makes no decision and the run for the new state
    decides.
  - **Current state, not the event.** The PR's head, base, labels, reviews
    and sign-off tags are read when the check runs, never from the event. A
    run for a head that is no longer current makes no decision, so
    re-running an old run cannot pass.
  - **Reviews are read completely or not at all.** Pages follow the API's
    `Link: rel="next"` header, so exactly 50 full pages (5,000 reviews) is a
    complete list and a 51st page is an overflow. A non-200 page, a page that
    is not a list of review objects, or more than 5,000 reviews makes no
    decision.
  - **Three outcomes.** Exit 0: review complete, or not needed. Exit 1:
    a requirement is not met. When the change can be evaluated, the summary
    names exactly what is missing (the label; how many more signed
    sign-offs, or, with `count_reviews = true`, approvals of which head),
    the state of the signed sign-off (off, none, or how many entries a
    signer covers), the entries, the command to sign when sign-offs are on
    (`allowed_signers` on the base lists a key), and each review that did
    not count and why (with `count_reviews = false`, that reviews do not
    count; otherwise stale, dismissed, self-approval, bot or app, deleted
    account, not a collaborator, not a listed reviewer); when it cannot (a conflict, a link or submodule, a
    refused file, a failing audit such as an inventory that does not match
    the code), it names only that cause. Exit 2: no decision; an API, git, tool or data error,
    or a PR, head or base that changed under the run. Exit 2 is never a
    review verdict; re-run once the cause is fixed. Both 1 and 2 fail the
    trusted `unsafe-review` check. The advisory check fails on 2 always,
    and on 1 only while `UNSAFE_REVIEW_ENFORCE` is `true` (see "Current
    mode of the review gate" below).

  **Two workflows, one authority.**

  | Workflow | Check | Trigger | Runs | Authority |
  |---|---|---|---|---|
  | `unsafe-review.yml` | `unsafe-review` | `pull_request_target` into `main`: opened, synchronize, reopened, labeled, unlabeled, edited (incl. retarget) | the base commit's gate and audit, pinned with `GATE_SHA`; PR files only as data | **the verdict to require** |
  | `unsafe-review-advisory.yml` | `unsafe-review (advisory)` | `pull_request` and `pull_request_review` (submitted, edited, dismissed) | the base's gate copy, without the audit; the workflow file is the PR's | none: feedback only |

  GitHub runs a `pull_request_target` workflow as the base branch has it, so a
  PR cannot change the workflow, the gate or the audit that judge it, or skip
  the check by deleting the file. A `pull_request` workflow comes from the
  PR's merge result: a PR that deletes it gets no check at all (#148 is an
  example). The trusted job checks out only the base commit (`github.sha`)
  with a read-only token that it does not keep, and reads the PR only as git
  data and as files for the audit to scan.

  **After a review or sign-off.** `pull_request_target` has no review or
  tag event. The sign-off script restarts the trusted check by removing and
  re-adding the label, and later pushes find the sign-off on their own. A
  submitted or dismissed review updates the advisory check at once; the
  trusted check is refreshed by removing and re-adding the label or by any
  push (re-running an old run also works while its head and `main` are
  both unchanged since it started). It
  reads reviews and sign-offs as they are at that moment, so a dismissal
  after a pass turns the next run red. When the trusted check first lands
  on `main`, open PRs get no run of it until their next push or label
  change, including PRs that change no unsafe code: toggle the label, or
  push, to give each one a run.

  **Bootstrap.** The trusted check exists only once `unsafe-review.yml` is
  on `main`, and sign-offs count only once `main` lists a key. With
  `count_reviews = false` and no key, nothing that changes unsafe code can
  pass, so the key must land with the policy. The PR that
  introduces the check gets only the advisory check, so with one maintainer
  the order is: put your public key line in `governance/allowed_signers` in
  that PR, review it yourself and merge it; then require the check (below);
  then, on each open PR, merge `main` into it (taking `main`'s gate files),
  regenerate the inventory with `cargo run -p fzkml-unsafe-audit -- write`
  (the header changed, every `macro_rules!` now has a `macro-def` line, and
  unsafe-attribute and included-file digests changed)
  and push; sign off each PR that changes unsafe code
  with the script, which also starts its trusted
  run. Sign only after that push: signing entries computed before it is
  harmless, but may not cover what the check then sees.

  **What the gate cannot do alone** (repository settings, administrator
  only):
  - Require the `unsafe-review` check, and `ci-summary`, on `main`, and
    restrict who can push to `main`. A required check is matched by name,
    and a PR can add a workflow whose job reports a check of the same name.
    Where repository rules offer it, require the workflow itself
    (`.github/workflows/unsafe-review.yml` on `main`) instead of the check
    name; otherwise require the check from the GitHub Actions app and treat
    new or changed workflow files in a PR as something to look at.
  - Require branches to be up to date before merging (strict status
    checks) for `main`. The check judges merging the PR into the base as it
    was; once `main` moves, the same head can merge differently (for
    example, bring back unsafe code `main` removed), and nothing re-runs
    the check until the branch is updated.
  - Allow only merge commits or squash merges into `main`, not "rebase and
    merge". The check judges the three-way merge result; replaying the PR's
    commits one by one can give a different tree (a commit that `main`
    already has is skipped, and a later commit that undoes it is not).
  - While there is one maintainer, do not also require an approving pull
    request review: no one could give it, and the signed sign-off replaces
    it for unsafe changes. With a second maintainer, require an approving
    review of the most recent push from someone other than its author,
    dismissing stale approvals, and optionally CODEOWNERS for the watched
    files.
  - If a merge queue is enabled, the trusted check needs a `merge_group`
    design first.

  None of this stops someone with administrator rights from merging past
  the check. Agents acting with the maintainer's account follow their own
  rule never to merge or approve, but the check does not rely on it: with
  `count_reviews = false` an approval from that account counts for
  nothing. The check makes a missing signature visible and blocks a merge
  through the normal path.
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
- **Code that is not Rust source in a package.** C or assembly a build
  script compiles, objects or libraries a build script or linker argument
  links in (a `link` attribute and committed objects are refused, so only
  a build script, itself a signed site, can bring one in), and what a build script does when it runs. Every build script
  is an inventoried site (`build-script`), so changing one needs a
  sign-off; files it generates cannot reach the compiler unscanned
  (`include!` is rejected, and every `mod` must load a file the scan
  read), but what it passes to the linker is not checked. Review build
  scripts as you would unsafe code.
- **Procedural macros from dependencies.** They run at build time and can
  generate any code; they fall under the dependency policy.

## Checks

| Check | Where | Fails when |
|---|---|---|
| `fzkml-unsafe-audit check` | `os-unsafe` → `audit` | a non-listed crate does not inherit the workspace lints; an allow-listed crate lacks a required lint; a crate-wide `allow(unsafe_code)` appears; an unsafe site is outside an allow-listed crate; the inventory is stale; the allow-list names a missing crate or omits owner, scope or issue; code the scan cannot see (`#[path]`, `include!`, `extern crate`, a `link` or `debugger_visualizer` attribute, workspace members that are not exact lower-case package directories, macro indirection, symbolic links, sources or path dependencies outside the scanned packages, `.rs` files outside every package, `[patch]`, `[replace]`, `workspace.exclude`, cargo config beyond the root file's checked aliases and listed codegen flags, `cargo-features`, a proc-macro crate, a target that runs doctests, `#![feature]`, unparsed syntax, a shebang first line, an edition other than 2024, an unpinned `include_str!`/`include_bytes!`/`env!` in a site, a `macro_rules!` body with unsafe code, a named `const` assembly operand, a static under an unsafe attribute whose value uses a name, a `mod` that loads a file the scan did not read, a `mod` written inside a macro), with raw identifiers treated as plain ones |
| Negative cases (`tools/ci/unsafe-negative.sh`) | `os-unsafe` → `audit` | any of the deliberate violations (lints, inventory, allow-list, and each way to hide code from the scan) is *accepted*, or rejected for the wrong reason |
| Clippy with `-D warnings` | `os-build` | an unsafe block lacks `SAFETY:`, or an unsafe fn lacks `# Safety` |
| Review gate (`tools/ci/unsafe-review-gate.sh`) | `unsafe-review` (trusted; `unsafe-review (advisory)` reports only) | the base's audit fails on the merge result, the merge result holds a symbolic link or submodule, a `.gitattributes` line or file mode that changes a checkout (or no root `* -text`), a name a case-insensitive checkout reads as another file, committed build output or a linkable object, a cargo config other than the root `.cargo/config.toml` (also the legacy `.cargo/config`, which cargo reads first), a line- or TOML-compared watched file holds a hidden character or is TOML that Python cannot read, or merging would change the inventory, allow-list, signing keys, toolchain files, cargo config, the check's own files or the packages the audit is built from and the PR lacks the label or enough signed sign-offs (or, with `count_reviews = true`, eligible approvals of its head commit) |
| Review gate tests (`tools/ci/unsafe-review-test.sh`) | `audit` | the gate miscounts reviews (stale, dismissed, self, bot, app, deleted, non-collaborator, unlisted, beyond page 1, exactly 5,000 vs. more), misreads a criss-cross history, rename, deletion, conflict, stacked or retargeted PR, moved base or changed gate, decides on malformed data, an unusable base policy or an API error, counts a review under `count_reviews = false`, lets audit output or a file name into the summary, counts a tag whose body is not its digest's or holds free text, or a workflow loses its trusted/advisory shape; the sign-off script signs an inventory that does not match the code, leaves out an added site or a file it includes, compares or signs a stacked PR against its parent branch instead of `main`, leaves a local or remote ref that blocks the tag's name, takes an error for a base branch, or shows non-ASCII unescaped |

**Current mode of the review gate.** The `unsafe-review (advisory)` check
**reports** an unmet review (gate exit 1) in the job summary and as a
warning, but does not fail, until a maintainer sets the repository variable
`UNSAFE_REVIEW_ENFORCE` to `true` (a switch like `DCO_ENFORCE` in
CONTRIBUTING.md, but a separate variable). A gate error (exit 2, no
decision) fails in either mode. The advisory check runs the same gate as the
trusted one, without the audit: under the current policy
(`count_reviews = false`) both are met only by the `unsafe-review` label and
a signed sign-off, and none can be made until a maintainer key is in
`governance/allowed_signers`. So a green advisory check in report mode does
**not** mean the requirement is met: read its job summary, or the trusted
`unsafe-review` check, which runs from `main`, is unchanged by this mode and
still fails on exit 1.

The negative cases run on every push and PR. Each CI log therefore shows the
policy rejecting, among others, an unsafe block in a non-listed crate and an
unsafe block without a `SAFETY:` comment in a listed crate.
