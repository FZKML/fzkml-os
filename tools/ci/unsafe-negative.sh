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
