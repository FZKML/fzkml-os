#!/usr/bin/env bash
# KOS-009: prove that the dependency checks reject what they must. Each case
# copies the working tree, introduces one violation, and expects a specific
# failure. Run by tools/ci/os-deps.sh; runnable locally from the repository
# root. Needs no network: case 1 adds a crate that is already in Cargo.lock.
set -euo pipefail

root="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target/deps-negative}"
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
    echo "FAILED: the command succeeded, but the check should have rejected this change"
    failed=1
    results+=("| $name | **accepted (policy hole)** |")
  elif grep -qF -- "$want" "$log"; then
    grep -F -m1 -- "$want" "$log"
    echo "ok: rejected as expected"
    results+=("| $name | rejected: ${want//\`/} |")
  else
    echo "FAILED: the command failed, but not with '$want':"
    tail -20 "$log"
    failed=1
    results+=("| $name | **failed for another reason** |")
  fi
}

ledger() { cargo run -q -p fzkml-deps-ledger --locked -- check; }

# edit FILE PYTHON_EXPR: rewrite FILE with s = <expr over s>, failing if
# nothing changed (so a case cannot pass vacuously after a refactor).
edit() {
  python3 -I - "$work/tree/$1" "$2" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1]); s = p.read_text()
new = eval(sys.argv[2], {"s": s})
if new == s:
    sys.exit(f"edit did not change {p}")
p.write_text(new)
PY
}

# 1. A new direct dependency that is not in the ledger. itoa is already in
#    Cargo.lock, so the lockfile can be updated offline.
fresh
edit tools/qemu/Cargo.toml 's.replace("[dependencies]\n", "[dependencies]\nitoa = \"=1.0.19\"\n", 1)'
(cd "$work/tree" && cargo update -q --offline --workspace)
expect_failure "unlisted-dependency" "dependency 'itoa' (used by fzkml-qemu) is not in compliance/dependencies.toml" ledger

# 2. A dependency that is not pinned exactly.
fresh
edit tools/qemu/Cargo.toml 's.replace("sha2 = \"=0.10.9\"", "sha2 = \"0.10.9\"")'
expect_failure "unpinned-requirement" "dependency 'sha2' has requirement '^0.10.9'" ledger

# 3. A workflow uses an action pinned to a commit the ledger does not list.
fresh
edit .github/workflows/os-build.yml 's.replace("      - name: Build and check\n", "      - uses: actions/cache@0123456789abcdef0123456789abcdef01234567\n      - name: Build and check\n")'
expect_failure "unlisted-action" "action 'actions/cache@0123456789abcdef0123456789abcdef01234567' is not in" ledger

# 4. A workflow uses an action by tag instead of commit.
fresh
edit .github/workflows/os-build.yml 's.replace("actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1", "actions/checkout@v7")'
expect_failure "action-pinned-by-tag" "must be pinned to a full commit SHA" ledger

# 5. The test firmware changes without a ledger update.
fresh
edit tools/qemu/pins.json 's.replace("ovmf=2024.02-2ubuntu0.10", "ovmf=2024.02-2ubuntu0.11")'
expect_failure "firmware-not-in-ledger" "installs 'ovmf=2024.02-2ubuntu0.11', which is not in" ledger

# 6. The ledger and rust-toolchain.toml disagree about the toolchain. (The
#    ledger side is edited: changing rust-toolchain.toml would make rustup
#    download a toolchain.)
fresh
edit compliance/dependencies.toml 's.replace("channel = \"1.100.1\"", "channel = \"1.99.0\"")'
expect_failure "toolchain-mismatch" "toolchain channel is '1.99.0', but rust-toolchain.toml has '1.100.1'" ledger

# 7. The ledger changes but the generated report is not regenerated.
fresh
edit compliance/dependencies.toml 's.replace("Derive serialisation for evidence records.", "Derive serialisation.")'
expect_failure "report-out-of-date" "compliance/dependencies.md is out of date" ledger

# 8. A crate whose licence is not on the allow-list (cargo-deny).
fresh
edit deny.toml 's.replace("    \"Unicode-3.0\",\n", "")'
expect_failure "licence-not-allowed" "failed to satisfy license requirements" \
  cargo deny --locked check licenses

# 9. A second version of a crate without a reviewed skip (cargo-deny).
fresh
edit deny.toml 's.replace("    { crate = \"syn@2.0.119\"", "    # { crate = \"syn@2.0.119\"")'
expect_failure "duplicate-version" "found 2 duplicate entries for crate 'syn'" \
  cargo deny --locked check bans

{
  echo "## Dependency negative cases"
  echo
  echo "| Case | Result |"
  echo "|---|---|"
  printf '%s\n' "${results[@]}"
} >> "$summary"

if [[ "$failed" != 0 ]]; then
  echo
  echo "dependency negative cases: FAILED"
  exit 1
fi
echo
echo "dependency negative cases: all rejected as expected"
