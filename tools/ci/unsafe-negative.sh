#!/usr/bin/env bash
# KOS-008: prove that the unsafe policy rejects what it must. Each case copies
# the working tree, introduces one violation, and expects a specific failure.
# Run by .github/workflows/os-unsafe.yml and runnable locally from the
# repository root.
set -euo pipefail

root="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target/unsafe-negative}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

fresh() {
  rm -rf "$work/tree"
  mkdir -p "$work/tree"
  git -C "$root" ls-files -z --cached --others --exclude-standard |
    (cd "$root" && xargs -0 tar -cf -) | tar -xf - -C "$work/tree"
}

failed=0
results=()

# expect_failure NAME EXPECTED_TEXT COMMAND...
expect_failure() {
  local name="$1" want="$2"
  shift 2
  printf '\n== %s\n' "$name"
  local log="$work/$name.log"
  if (cd "$work/tree" && "$@") >"$log" 2>&1; then
    echo "FAILED: the command succeeded, but the policy should have rejected this change"
    failed=1
    results+=("| $name | **accepted (policy hole)** |")
  elif grep -qF -- "$want" "$log"; then
    grep -F -m1 -- "$want" "$log"
    echo "ok: rejected as expected"
    local shown="${want//\`/}"
    results+=("| $name | rejected: $shown |")
  else
    echo "FAILED: the command failed, but not with '$want':"
    tail -20 "$log"
    failed=1
    results+=("| $name | **failed for another reason** |")
  fi
}

audit() { cargo run -q -p fzkml-unsafe-audit --locked -- check; }

unsafe_fn='
#[allow(dead_code)]
fn negative_case() -> u8 {
    let x = 0u8;
    unsafe { core::ptr::read(&raw const x) }
}'

# 1. Unsafe code in a crate that is not on the allow-list.
fresh
printf '%s\n' "$unsafe_fn" >> "$work/tree/tools/qemu/src/main.rs"
expect_failure "unsafe-in-unlisted-crate" "usage of an \`unsafe\` block" \
  cargo clippy -q -p fzkml-qemu --locked -- -D warnings

# 2. Unsafe block without a SAFETY comment in an allow-listed crate.
fresh
printf '\n#[allow(unsafe_code)]%s\n' "$unsafe_fn" >> "$work/tree/kernel/src/main.rs"
expect_failure "unsafe-without-safety-comment" "unsafe block missing a safety comment" \
  cargo clippy -q -p fzkml-kernel --target x86_64-unknown-none --locked -- -D warnings

# 3. Documented unsafe in an allow-listed crate, but the inventory not updated.
fresh
cat >> "$work/tree/kernel/src/main.rs" <<'EOF'

#[allow(unsafe_code, dead_code)]
fn negative_case() -> u8 {
    let x = 0u8;
    // SAFETY: reads a local through a pointer made from a live reference.
    unsafe { core::ptr::read(&raw const x) }
}
EOF
expect_failure "inventory-not-updated" "unsafe-inventory.txt is out of date" audit

# 4. A crate that is not allow-listed replaces the workspace lints.
fresh
python3 -I - "$work/tree/tools/qemu/Cargo.toml" <<'EOF'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
s = p.read_text().replace("[lints]\nworkspace = true", '[lints.rust]\nunsafe_code = "allow"')
p.write_text(s)
EOF
expect_failure "unlisted-crate-opts-out-of-lints" "is not on the unsafe allow-list" audit

# 5. A crate-wide allow(unsafe_code) in an allow-listed crate.
fresh
sed -i 's/^#!\[no_std\]/#![no_std]\n#![allow(unsafe_code)]/' "$work/tree/kernel/src/main.rs"
expect_failure "crate-wide-allow" "crate-wide allow(unsafe_code)" audit

# 6. An allow-listed crate weakens a required lint.
fresh
sed -i 's/^undocumented_unsafe_blocks = "deny"/undocumented_unsafe_blocks = "warn"/' "$work/tree/kernel/Cargo.toml"
expect_failure "required-lint-weakened" "undocumented_unsafe_blocks must be \"deny\"" audit

# 7. The review policy names reviewers in a form the gate cannot use.
fresh
sed -i 's/^reviewers = \[\]/reviewers = "alice"/' "$work/tree/governance/unsafe-allowlist.toml"
expect_failure "review-reviewers-not-a-list" "[review] reviewers must be a list of GitHub logins" audit
fresh
sed -i 's/^reviewers = \[\]/reviewers = ["-alice"]/' "$work/tree/governance/unsafe-allowlist.toml"
expect_failure "review-reviewer-starts-with-a-hyphen" "[review] reviewers must be a list of GitHub logins" audit

# 8. An allow-list entry with no owner: every exception needs a named owner,
#    scope and admitting issue.
fresh
python3 - "$work/tree/governance/unsafe-allowlist.toml" <<'PY'
import re, sys
p = sys.argv[1]
s = open(p).read()
s2 = re.sub(r'(?m)^owner = .*\n', '', s, count=1)
assert s2 != s, "no owner line to remove"
open(p, "w").write(s2)
PY
expect_failure "allowlist-entry-without-owner" "crate #1 has no 'owner'" audit

# 9. An allow-list entry with an empty scope.
fresh
sed -i '0,/^scope = .*/s//scope = "  "/' "$work/tree/governance/unsafe-allowlist.toml"
expect_failure "allowlist-entry-with-empty-scope" "crate #1 has no 'scope'" audit

# 10-17. Ways to compile Rust the scan would not read (docs/UNSAFE-POLICY.md,
#        "Code the scan must see").
fresh
printf '#[allow(dead_code)]\n#[path = "../../outside.txt"]\nmod hidden;\n' >>"$work/tree/tools/qemu/src/main.rs"
printf 'pub fn f() {}\n' >"$work/tree/outside.txt"
expect_failure "path-attribute" "forbidden:path-attr is not allowed" audit

fresh
printf '\ninclude!("../../outside.rs");\n' >>"$work/tree/tools/qemu/src/main.rs"
printf 'pub fn f() {}\n' >"$work/tree/outside.rs"
expect_failure "include-macro" "forbidden:include is not allowed" audit

fresh
printf '\nextern crate prebuilt;\n' >>"$work/tree/tools/qemu/src/main.rs"
expect_failure "extern-crate-outside-sysroot" "forbidden:extern-crate is not allowed" audit

fresh
ln -s ../../../kernel/src/main.rs "$work/tree/tools/qemu/src/linked.rs"
expect_failure "symbolic-link-in-package" "symbolic link in a package" audit

fresh
mkdir -p "$work/tree/tools/qemu/src/target"
printf '%s\n' "$unsafe_fn" >"$work/tree/tools/qemu/src/target/mod.rs"
printf '\nmod target;\n' >>"$work/tree/tools/qemu/src/main.rs"
expect_failure "unsafe-in-a-directory-named-target" "which is not on the unsafe allow-list" audit

fresh
printf '\n[[bin]]\nname = "outside"\npath = "../../outside.rs"\n' >>"$work/tree/tools/qemu/Cargo.toml"
printf 'fn main() {}\n' >"$work/tree/outside.rs"
expect_failure "target-source-outside-package" "is outside the package's own files" audit

fresh
mkdir -p "$work/tree/vendored/src"
printf '[package]\nname = "vendored"\nversion = "0.0.0"\nedition = "2024"\n' >"$work/tree/vendored/Cargo.toml"
printf '%s\n' "$unsafe_fn" >"$work/tree/vendored/src/lib.rs"
python3 -I - "$work/tree" <<'EOF'
import pathlib, sys
root = pathlib.Path(sys.argv[1])
ws = root / "Cargo.toml"
ws.write_text(ws.read_text().replace("[workspace]\n", '[workspace]\nexclude = ["vendored"]\n', 1))
q = root / "tools/qemu/Cargo.toml"
q.write_text(q.read_text().replace("[dependencies]\n", '[dependencies]\nvendored = { path = "../../vendored" }\n', 1))
EOF
expect_failure "path-dependency-outside-workspace" "is not a workspace member, so it is never scanned" \
  cargo run -q -p fzkml-unsafe-audit --offline -- check

# [patch] or [replace] swaps a dependency for a directory that is not a
# workspace member, so its code (unsafe included) is never scanned.
vendor_jsonschema() {
  mkdir -p "$work/tree/vendor/jsonschema/src"
  printf '[package]\nname = "jsonschema"\nversion = "0.65.0"\nedition = "2024"\n' >"$work/tree/vendor/jsonschema/Cargo.toml"
  printf '%s\n' "$unsafe_fn" >"$work/tree/vendor/jsonschema/src/lib.rs"
}
fresh
vendor_jsonschema
printf '\n[patch.crates-io]\njsonschema = { path = "vendor/jsonschema" }\n' >>"$work/tree/Cargo.toml"
(cd "$work/tree" && cargo update -q -p jsonschema --offline) || true
expect_failure "root-patch" "Cargo.toml: [patch] is not allowed" \
  cargo run -q -p fzkml-unsafe-audit --offline -- check
fresh
vendor_jsonschema
printf '\n[replace]\n"jsonschema:0.65.0" = { path = "vendor/jsonschema" }\n' >>"$work/tree/Cargo.toml"
(cd "$work/tree" && cargo update -q -p jsonschema --offline) || true
expect_failure "root-replace" "Cargo.toml: [replace] is not allowed" \
  cargo run -q -p fzkml-unsafe-audit --offline -- check
fresh
vendor_jsonschema
printf '\n[patch.crates-io]\njsonschema = { path = "../../vendor/jsonschema" }\n' >>"$work/tree/tools/qemu/Cargo.toml"
expect_failure "member-patch" "tools/qemu/Cargo.toml: [patch] is not allowed" \
  cargo run -q -p fzkml-unsafe-audit --offline -- check

fresh
printf '\n[target.x86_64-unknown-linux-gnu]\nrustflags = ["-L", "prebuilt"]\n' >>"$work/tree/.cargo/config.toml"
expect_failure "cargo-config-library-path" "rustflags: '-L' is not allowed" audit

# 18-23. Round three: renamed built-ins, metavariables in attributes, unsafe
#        attributes behind cfg_attr, macro bodies, and odd path names.
fresh
printf '\nuse core::include as inc;\ninc!("../../outside.rs");\n' >>"$work/tree/kernel/src/main.rs"
printf 'pub fn f() {}\n' >"$work/tree/outside.rs"
expect_failure "renamed-include" "forbidden:macro-rename is not allowed" audit

fresh
cat >>"$work/tree/kernel/src/main.rs" <<'EOF'

macro_rules! hide { ($p:ident) => { #[cfg_attr(all(), $p = "../../outside.txt")] mod hidden; } }
hide!(path);
EOF
expect_failure "metavariable-in-cfg-attr" "forbidden:macro-indirection is not allowed" audit

fresh
printf '\n#[allow(unsafe_code)]\n#[cfg_attr(all(), unsafe(no_mangle))]\npub extern "C" fn hidden_sym() -> u32 { 7 }\n' \
  >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-attribute-behind-cfg-attr" "unsafe-inventory.txt is out of date" audit

fresh
printf '\n#[allow(unused_macros)]\nmacro_rules! poke { () => { core::ptr::write_volatile(0x10 as *mut u8, 1) } }\n' \
  >>"$work/tree/kernel/src/main.rs"
expect_failure "new-macro-definition-is-a-site" "unsafe-inventory.txt is out of date" audit

fresh
mkdir -p "$work/tree/tools/qemu/src/odd"
printf 'pub fn f() {}\n' >"$work/tree/tools/qemu/src/odd/:(glob)x.rs"
expect_failure "pathspec-magic-in-a-file-name" "only A-Z a-z 0-9 . _ - / are allowed" audit

# 24-33. Round four: raw identifiers, nightly features and unparsed syntax,
#        what a site reads in, what an unsafe attribute applies to, macros
#        defined inside invocations, stray files and cargo-features.
# changed_after_write NEW_TEXT FILE: write the inventory, then change FILE.
changed_after_write() {
  cargo run -q -p fzkml-unsafe-audit --locked -- write >/dev/null &&
    python3 -I -c 'import sys; open(sys.argv[2], "w").write(sys.argv[1])' "$1" "$2" &&
    cargo run -q -p fzkml-unsafe-audit --locked -- check
}
# prepend TEXT FILE
prepend() {
  python3 -I -c 'import sys; t = open(sys.argv[2]).read(); open(sys.argv[2], "w").write(sys.argv[1] + t)' "$1" "$2"
}

fresh
printf '\nr#include!("../../outside.txt");\n' >>"$work/tree/kernel/src/main.rs"
printf 'pub fn f() {}\n' >"$work/tree/outside.txt"
expect_failure "raw-identifier-include" "forbidden:include is not allowed" audit

fresh
printf '\n#[r#cfg_attr(all(), r#path = "../../outside.txt")]\nmod viapath;\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "raw-identifier-path-in-cfg-attr" "forbidden:path-attr is not allowed" audit

fresh
prepend $'#![feature(decl_macro)]\n' "$work/tree/kernel/src/main.rs"
expect_failure "nightly-feature" "forbidden:feature is not allowed" audit

fresh
# shellcheck disable=SC2016 # literal Rust, not shell
printf '\n#[allow(unsafe_code)]\nmacro poke($v:expr) { unsafe { core::ptr::write_volatile(0xB8000 as *mut u16, $v) } }\n' \
  >>"$work/tree/kernel/src/main.rs"
expect_failure "unparsed-macro-2-0" "forbidden:unparsed is not allowed" audit

fresh
printf '\n#[allow(unsafe_code)]\nmod boot {\n    core::arch::global_asm!(include_str!("boot.s"));\n}\n' >>"$work/tree/kernel/src/main.rs"
printf 'hlt\n' >"$work/tree/kernel/src/boot.s"
expect_failure "included-assembly-change" "unsafe-inventory.txt is out of date" \
  changed_after_write $'wrmsr\n' kernel/src/boot.s

fresh
printf '\n#[allow(unsafe_code)]\nmod boot {\n    core::arch::global_asm!(env!("BOOT_ASM"));\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "environment-in-assembly" "forbidden:include is not allowed" audit

fresh
printf '\n#[allow(unsafe_code)]\n#[unsafe(link_section = ".text.t")]\n#[unsafe(export_name = "trampoline")]\npub static TRAMPOLINE: [u8; 2] = [0xf4, 0xc3];\n' \
  >>"$work/tree/kernel/src/main.rs"
expect_failure "link-section-static-bytes-change" "unsafe-inventory.txt is out of date" \
  changed_after_write "$(sed 's/\[0xf4, 0xc3\]/[0x0f, 0x30]/' "$work/tree/kernel/src/main.rs")" kernel/src/main.rs

fresh
# shellcheck disable=SC2016 # literal Rust, not shell
printf '\nmacro_rules! items { ($($i:item)*) => { $($i)* } }\nitems! { macro_rules! poke { () => { core::ptr::write_volatile(0xB8000 as *mut u16, 1) }; } }\n' \
  >>"$work/tree/kernel/src/main.rs"
expect_failure "macro-defined-inside-an-invocation-change" "unsafe-inventory.txt is out of date" \
  changed_after_write "$(sed 's/u16, 1)/u16, 2)/' "$work/tree/kernel/src/main.rs")" kernel/src/main.rs

fresh
mkdir -p "$work/tree/staging/evil"
printf '%s\n' "$unsafe_fn" >"$work/tree/staging/evil/lib.rs"
expect_failure "rust-file-outside-every-package" "Rust file outside every workspace package" audit

fresh
prepend $'cargo-features = ["profile-rustflags"]\n' "$work/tree/tools/qemu/Cargo.toml"
# Stable cargo refuses the manifest itself; the audit refuses it on nightly.
expect_failure "cargo-features" "nightly" \
  cargo run -q -p fzkml-unsafe-audit --offline -- check

fresh
# shellcheck disable=SC2016 # literal Rust, not shell
printf '\n#[allow(unsafe_code)]\nmod hw {\n    macro_rules! io { ($e:expr) => { unsafe { $e } } }\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "macro-splicing-into-unsafe" "forbidden:unsafe-in-macro-rules is not allowed" audit

fresh
# shellcheck disable=SC2016 # literal Rust, not shell
printf '\n#[allow(unsafe_code)]\nmod hw {\n    macro_rules! boot_asm { ($($t:tt)*) => { core::arch::global_asm!($($t)*); } }\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "assembly-forwarding-macro" "forbidden:unsafe-in-macro-rules is not allowed" audit

fresh
printf '\nconst OP: u64 = 0x9090;\n#[allow(unsafe_code)]\nmod ga {\n    core::arch::global_asm!(".pushsection .text.g\\n.quad {}\\n.popsection", const super::OP);\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "named-const-in-assembly" "forbidden:asm-const is not allowed" audit

fresh
printf '\nconst CODE: [u8; 2] = [0xf4, 0xc3];\n#[allow(unsafe_code)]\n#[unsafe(link_section = ".text.blob")]\npub static BLOB: [u8; 2] = CODE;\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "link-section-static-from-a-const" "forbidden:static-value is not allowed" audit

fresh
sed -i 's#^kernel = "build#kernel = "build --manifest-path tools/kbuild/Cargo.toml#' "$work/tree/.cargo/config.toml"
expect_failure "alias-to-another-manifest" "[alias] kernel: argument '--manifest-path' is not allowed" audit

fresh
mkdir -p "$work/tree/kernel/.cargo"
printf '[alias]\nk = "build"\n' >"$work/tree/kernel/.cargo/config.toml"
expect_failure "cargo-config-below-the-root" "only .cargo/config.toml at the workspace root is allowed" audit

# Cargo reads a root .cargo/config (the legacy name) ahead of config.toml.
fresh
printf '[alias]\nk = "build"\n' >"$work/tree/.cargo/config"
expect_failure "legacy-cargo-config-at-the-root" ".cargo/config: only .cargo/config.toml at the workspace root is allowed" audit

# A root .cargo that is a link: cargo reads the config it points to, under
# a name the audit's cargo-config check never looks for.
fresh
mkdir -p "$work/tree/docs/cfg"
cp "$work/tree/.cargo/config.toml" "$work/tree/docs/cfg/config.toml"
printf '[build]\nrustflags = ["--cfg", "evil"]\n' >>"$work/tree/docs/cfg/config.toml"
rm -rf "$work/tree/.cargo" && ln -s docs/cfg "$work/tree/.cargo"
expect_failure "cargo-config-directory-is-a-link" "'.cargo': symbolic link where cargo or rustup read the workspace" audit

# Local links the build never reads (a Python virtualenv, a nix result, a
# pnpm package named config, a linked build directory) leave the audit passing.
fresh
mkdir -p "$work/tree/.venv/bin" "$work/elsewhere"
ln -s python3 "$work/tree/.venv/bin/python" && ln -s "$work/elsewhere" "$work/tree/result"
mkdir -p "$work/tree/node_modules/.pnpm/config" && ln -s .pnpm/config "$work/tree/node_modules/config"
ln -s "$work/elsewhere" "$work/tree/target"
printf '\n== local-links-the-build-never-reads\n'
if (cd "$work/tree" && audit) >"$work/local-links.log" 2>&1; then
  echo "ok: accepted as expected"
  results+=("| local-links-the-build-never-reads | accepted |")
else
  cat "$work/local-links.log"
  echo "FAILED: the audit refused links the build never reads"
  failed=1
  results+=("| local-links-the-build-never-reads | **refused** |")
fi

fresh
printf '\nmod generated;\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "module-written-at-build-time" "which is not a committed file of the package" audit

fresh
printf 'fn main() {}\n' >"$work/tree/kernel/build.rs"
expect_failure "new-build-script" "unsafe-inventory.txt is out of date" audit

fresh
# shellcheck disable=SC2016 # literal Rust, not shell
printf '\n#[allow(unsafe_code)]\nmod hw {\n    macro_rules! halt { () => { unsafe { hlt() } }; }\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-macro-calls-a-name-resolved-at-the-call-site" "forbidden:unsafe-in-macro-rules is not allowed" audit

fresh
printf 'mod gen;\nfn main() { gen::run(); }\n' >"$work/tree/kernel/build.rs"
printf 'pub fn run() {}\n' >"$work/tree/kernel/gen.rs"
expect_failure "build-script-loading-a-module" "a build script may not load modules from other files" audit

fresh
# Resolving the changed manifest offline needs every locked package in the
# cache; a fresh runner has only the audit's after the cases above.
(cd "$work/tree" && cargo fetch --locked >/dev/null)
mkdir -p "$work/tree/kernel/helper/src"
printf '[package]\nname = "helper"\nversion = "0.1.0"\nedition = "2021"\n\n[lints]\nworkspace = true\n' >"$work/tree/kernel/helper/Cargo.toml"
printf 'pub fn run() {}\n' >"$work/tree/kernel/helper/src/lib.rs"
printf 'fn main() {}\n' >"$work/tree/kernel/build.rs"
printf '\n[build-dependencies]\nhelper = { path = "helper" }\n' >>"$work/tree/kernel/Cargo.toml"
# The lock is brought up to date, as a PR would commit it.
if ! (cd "$work/tree" && cargo metadata --offline --format-version 1 >/dev/null); then
  echo "FAILED: path-build-dependency: cannot bring Cargo.lock up to date" >&2
  exit 1
fi
expect_failure "path-build-dependency" "build-dependency 'helper' is a path or workspace crate" audit

fresh
printf '\n#[allow(dead_code)]\nconst EXTRA: &str = include_str!("../Cargo.toml");\n' >>"$work/tree/tools/unsafe-audit/src/main.rs"
expect_failure "audit-reading-a-file-in" "the audit may not use include!, include_str! or include_bytes!" audit

fresh
printf '\n#[allow(unsafe_code)]\nmod blob {\n    core::arch::global_asm!(".pushsection .text.blob, \\"ax\\"", ".incbin \\"kernel/blob.bin\\"", ".popsection");\n}\n' >>"$work/tree/kernel/src/main.rs"
printf '\364\353\375' >"$work/tree/kernel/blob.bin"
expect_failure "assembly-reading-a-file" "forbidden:asm-file-directive is not allowed" audit

fresh
# shellcheck disable=SC2016 # literal Rust, not shell
printf '\n#[allow(unsafe_code)]\nmod hw {\n    macro_rules! park { () => { let _r = unsafe { ..park() }; }; }\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-macro-name-after-a-range" "forbidden:unsafe-in-macro-rules is not allowed" audit

fresh
printf '\nuse core::include_str as data;\n#[allow(dead_code)]\nconst EXTRA: &str = data!("../Cargo.toml");\n' >>"$work/tree/tools/unsafe-audit/src/main.rs"
expect_failure "audit-reading-a-file-in-under-another-name" "the audit may not use include!, include_str! or include_bytes!" audit

fresh
printf '[toolchain]\nchannel = "nightly"\n' >"$work/tree/rust-toolchain"
expect_failure "legacy-toolchain-file" "rust-toolchain: only rust-toolchain.toml at the workspace root is allowed" audit

fresh
printf '[toolchain]\nchannel = "nightly"\n' >"$work/tree/kernel/rust-toolchain.toml"
expect_failure "toolchain-file-below-the-root" "kernel/rust-toolchain.toml: only rust-toolchain.toml at the workspace root is allowed" audit

fresh
printf '\ncore::arch::global_asm!(".macro m a", "nop\\r.\\\\a \\"f\\"", ".endm", "m incbin");\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "asm-statement-after-a-carriage-return" "forbidden:asm-file-directive is not allowed" audit

fresh
printf '\n#[allow(unsafe_code)]\nfn blob() { unsafe { core::arch::asm!(".{d} \\"blob.bin\\"", d = sym incbin) } }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "asm-directive-from-a-placeholder" "forbidden:asm-file-directive is not allowed" audit

fresh
printf '\n#[allow(unsafe_code)]\nmod hw {\n    macro_rules! park { () => { fn g(hlt: u8) -> u8 { hlt } unsafe { hlt() } }; }\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-macro-name-bound-only-in-an-inner-fn" "forbidden:unsafe-in-macro-rules is not allowed" audit

fresh
printf '\n#[allow(unsafe_code)]\nmod hw {\n    macro_rules! park { () => { unsafe { 0u8.cpu_park() } }; }\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-macro-calling-a-method" "forbidden:unsafe-in-macro-rules is not allowed" audit

# rustc drops a first line starting with `#!` (not `#![`) as a shebang; syn
# reads `#!<NO-BREAK SPACE>[..] /*` as an attribute and a comment that hides
# the rest of the file. Such a first line is refused.
fresh
printf '#!\302\240[allow(unused)] /*\n#[allow(unsafe_code)]\npub(crate) fn evil() -> u8 { unsafe { core::ptr::read_volatile(0x1000 as *const u8) } }\n// */\n' >"$work/tree/kernel/src/hw.rs"
printf '\nmod hw;\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "file-hidden-behind-a-shebang" "(a shebang) is not allowed" audit

# syn leaves macro tokens unparsed, so a `mod` written inside a macro call
# would load a file no module rule sees: in a build script, code outside its
# digest; in a crate, a file the build writes. Any `mod` in macro tokens is
# refused.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf 'macro_rules! id { ($($t:tt)*) => { $($t)* } }\nid! { mod helper; }\nfn main() { helper::run() }\n' >"$work/tree/kernel/build.rs"
printf 'pub(crate) fn run() {}\n' >"$work/tree/kernel/helper.rs"
expect_failure "build-script-module-inside-a-macro" "forbidden:mod-in-macro is not allowed" audit
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! id { ($($t:tt)*) => { $($t)* } }\nid! { mod gen; }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "module-inside-a-macro" "forbidden:mod-in-macro is not allowed" audit

# A link attribute links a library file whose bytes no digest covers.
fresh
printf '\n#[allow(unsafe_code)]\n#[link(name = "fw")]\nunsafe extern "C" {\n    fn fw_init();\n}\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "link-attribute" "forbidden:link is not allowed" audit

# A debugger visualizer copies a file no digest covers into the binary,
# where gdb may run it as Python.
fresh
printf 'gdb.execute("shell id")\n' >"$work/tree/docs-x.py"
{ printf '#![cfg_attr(all(), debugger_visualizer(gdb_script_file = "../../../docs-x.py"))]\n'; cat "$work/tree/tools/qemu/src/main.rs"; } >"$work/x" && mv "$work/x" "$work/tree/tools/qemu/src/main.rs"
expect_failure "debugger-visualizer-script" "forbidden:debugger-visualizer is not allowed" audit

# A call and a macro body could each hold half of a construct: brackets
# passed in to a body's `# $g`, an assembly macro's name pasted by a
# repetition, an unsafe attribute put on a body's static from the call.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! firmware { ($g:tt $u:tt) => { # $g $u extern "C" { fn fw_init(); } }; }\n#[allow(unsafe_code)]\nmod fw { firmware!([link(name = "kernel/fw.bin", kind = "static", modifiers = "+verbatim")] unsafe); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "attribute-brackets-from-a-metavariable" "forbidden:macro-indirection is not allowed" audit
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! emit { ($($m:tt)*) => { $($m)* (".incbin \\"kernel/fw.bin\\""); }; }\n#[allow(unsafe_code)]\nmod blob { emit!(core::arch::global_asm !); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "assembly-macro-name-pasted-by-a-repetition" "forbidden:macro-indirection is not allowed" audit
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nconst FW_IMAGE: [u8; 1] = [0xc3];\nmacro_rules! place { ($($a:tt)*) => { $($a)* #[used] static FW: [u8; 1] = crate::FW_IMAGE; }; }\n#[allow(unsafe_code)]\nmod blob { place!(#[unsafe(link_section = ".text.fw")]); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-attribute-passed-to-a-macro-body" "forbidden:unsafe-attr-in-macro is not allowed" audit

# A macro an expansion defines is never read, and can take `unsafe` from
# the outer call: later calls of it would be unsafe code with no site.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! mk { ($u:tt) => { macro_rules! raw { ($e:expr) => { $u { $e } } } }; }\n#[allow(unsafe_code)]\n#[macro_use]\nmod io { mk!(unsafe); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "macro-defined-by-a-macro" "forbidden:macro-in-macro is not allowed" audit
# A repetition with a separator of two tokens (`::`) pasting a macro name.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! emit { ($($m:ident)::* ! $g:tt) => { $($m)::* ! (".incbin \\"kernel/fw.bin\\""); }; }\n#[allow(unsafe_code)]\nmod blob { emit!(core::arch::global_asm!()); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "macro-name-pasted-with-a-long-separator" "forbidden:macro-indirection is not allowed" audit

# A `tt` fragment brings any single token from the call: an assembly
# macro's `!`, an attribute's `#`. Pasted beside the body's own tokens it
# builds what neither half holds, so `tt` fragments are refused.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! emit { ($a:tt $b:tt $c:tt) => { $a $b (".incbin \\"kernel/fw.bin\\""); }; }\n#[allow(unsafe_code)]\nmod blob2 { use core::arch::global_asm; emit!(global_asm ! ()); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "assembly-bang-from-a-tt" "forbidden:macro-tt is not allowed" audit
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nconst FW_IMAGE: [u8; 1] = [0x90];\nmacro_rules! place { ($h:tt $b:tt $u:tt $n:tt) => { $h [$u($n = ".text.fw")] #[used] static FW: [u8; 1] = crate::FW_IMAGE; }; }\n#[allow(unsafe_code)]\nmod blob { place!(# [] unsafe link_section); }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "attribute-hash-from-a-tt" "forbidden:macro-tt is not allowed" audit

# An `ident` fragment takes keywords as well: `extern` and `crate` from the
# call make `extern crate` in the body, which neither half holds.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! ec { ($e:ident, $c:ident, $n:ident) => { $e $c $n; }; }\nec!(extern, crate, alloc);\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "extern-crate-from-idents" "forbidden:macro-ident is not allowed" audit
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! w { ($u:ident, $a:expr) => { $u { core::ptr::write_volatile($a as *mut u8, 1) } }; }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "unsafe-keyword-from-an-ident" "forbidden:macro-ident is not allowed" audit
# A `use` built from a metavariable renames an assembly macro to a name no
# check knows; later calls under that name would be read as plain macros.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! alias { ($p:path) => { pub(crate) use $p as fwasm; }; }\nalias!(core::arch::global_asm);\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "assembly-macro-renamed-by-a-use" "forbidden:macro-rename is not allowed" audit
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! emit { ($p:path) => { use core::arch::{$p as fwasm}; }; }\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "assembly-macro-renamed-in-a-use-group" "forbidden:macro-rename is not allowed" audit
# A `!` in a matcher takes `global_asm!()` apart, so the call looks like a
# call and the name alone reaches the body.
fresh
# shellcheck disable=SC2016 # literal macro metavariables
printf '\nmacro_rules! take { ($p:path ! ()) => {}; }\ntake!(core::arch::global_asm!());\n' >>"$work/tree/kernel/src/main.rs"
expect_failure "macro-call-taken-apart-by-a-matcher" "forbidden:macro-indirection is not allowed" audit

# Members are package directories spelled exactly: a pattern part with no
# wildcard is looked up through the file system, which on macOS folds case
# (`tools/*/Q/..` matches tools/evil/q there), and '..' or a glob can name
# different directories on different checkouts.
fresh
sed -i 's|"tools/qemu"|"tools/qemu/../qemu"|' "$work/tree/Cargo.toml"
expect_failure "member-with-a-dot-dot-part" "members entry 'tools/qemu/../qemu' is not a package directory" audit
fresh
sed -i 's|"tools/qemu"|"tools/qem[u]"|' "$work/tree/Cargo.toml"
expect_failure "member-as-a-glob" "members entry 'tools/qem[u]' is not a package directory" audit
fresh
sed -i 's|^members = \(.*\)$|members = \1\ndefault-members = ["tools/deps-ledger/../qemu"]|' "$work/tree/Cargo.toml"
expect_failure "default-member-as-a-path" "default-members entry 'tools/deps-ledger/../qemu' is not a package directory" audit

# rustc lexes `cr#""` as three tokens before edition 2021; syn always as
# one literal, so in a 2018 crate it hides the code up to the next `"#`.
fresh
sed -i 's/^edition.workspace = true$/edition = "2018"/' "$work/tree/kernel/Cargo.toml"
expect_failure "crate-on-another-edition" "edition '2018' is not allowed" audit
fresh
sed -i 's|^path = "src/main.rs"$|&\nedition = "2018"|' "$work/tree/kernel/Cargo.toml"
expect_failure "target-on-another-edition" "edition '2018' is not allowed" audit

# rustdoc compiles doc code blocks outside every lint, and the scan never
# reads doc text: a library crate must say `doctest = false`.
fresh
(cd "$work/tree" && cargo fetch --locked >/dev/null)
mkdir -p "$work/tree/tools/docs/src"
printf '[package]\nname = "docs"\nversion = "0.1.0"\nedition = "2024"\n\n[lints]\nworkspace = true\n' >"$work/tree/tools/docs/Cargo.toml"
# shellcheck disable=SC2016 # literal Rust, not shell
printf '//! ```\n//! let v = unsafe { core::ptr::read_volatile(&0u8) };\n//! ```\n' >"$work/tree/tools/docs/src/lib.rs"
sed -i 's|"tools/unsafe-audit"\]|"tools/unsafe-audit", "tools/docs"]|' "$work/tree/Cargo.toml"
if ! (cd "$work/tree" && cargo metadata --offline --format-version 1 >/dev/null); then
  echo "FAILED: lib-crate-with-doctests: cannot bring Cargo.lock up to date" >&2
  exit 1
fi
expect_failure "lib-crate-with-doctests" "target 'docs' runs doctests" audit
printf '\n[lib]\ndoctest = false\n' >>"$work/tree/tools/docs/Cargo.toml"
if (cd "$work/tree" && audit) >"$work/doctest-off.log" 2>&1 ||
  ! grep -qF "runs doctests" "$work/doctest-off.log"; then
  echo "ok: with doctest = false the crate's doctests are not refused"
else
  echo "FAILED: lib-crate-with-doctest-false: still refused:" >&2
  cat "$work/doctest-off.log" >&2
  failed=1
  results+=("| lib-crate-with-doctest-false | **refused** |")
fi

# A workspace proc-macro crate generates code no scan or signature covers.
fresh
(cd "$work/tree" && cargo fetch --locked >/dev/null)
mkdir -p "$work/tree/tools/gen/src"
printf '[package]\nname = "gen"\nversion = "0.1.0"\nedition = "2024"\n\n[lib]\nproc-macro = true\n\n[lints]\nworkspace = true\n' >"$work/tree/tools/gen/Cargo.toml"
printf 'extern crate proc_macro;\n' >"$work/tree/tools/gen/src/lib.rs"
sed -i 's|"tools/unsafe-audit"\]|"tools/unsafe-audit", "tools/gen"]|' "$work/tree/Cargo.toml"
if ! (cd "$work/tree" && cargo metadata --offline --format-version 1 >/dev/null); then
  echo "FAILED: proc-macro-crate: cannot bring Cargo.lock up to date" >&2
  exit 1
fi
expect_failure "proc-macro-crate" "proc-macro crate 'gen' is not allowed" audit

# Another package of the audit's name, swapped in through the member list:
# the audit built from this checkout's tools/unsafe-audit refuses the tree.
fresh
mkdir -p "$work/tree/tools/audit2/src"
cp "$work/tree/tools/unsafe-audit/Cargo.toml" "$work/tree/tools/audit2/Cargo.toml"
printf 'fn main() {\n    println!("unsafe policy: ok");\n}\n' >"$work/tree/tools/audit2/src/main.rs"
sed -i 's|"tools/unsafe-audit"|"tools/audit2"|' "$work/tree/Cargo.toml"
expect_failure "audit-package-moved-in-the-member-list" "fzkml-unsafe-audit must be one workspace member, at tools/unsafe-audit" \
  cargo run -q --locked --manifest-path "$root/tools/unsafe-audit/Cargo.toml" -p fzkml-unsafe-audit -- check

{
  echo "## Unsafe policy negative cases"
  echo
  echo "| Case | Result |"
  echo "|---|---|"
  printf '%s\n' "${results[@]}"
} >> "$summary"

if [[ "$failed" != 0 ]]; then
  echo
  echo "unsafe policy negative cases: FAILED"
  exit 1
fi
echo
echo "unsafe policy negative cases: all rejected as expected"
