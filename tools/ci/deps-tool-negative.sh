#!/usr/bin/env bash
# KOS-009: prove that tools/ci/os-deps.sh accepts only the exact cargo-deny
# version the ledger pins, whatever a cache restored. Each case puts a fake
# `cargo-deny` in a throwaway CARGO_DENY_ROOT and runs os-deps.sh with
# DEPS_NO_INSTALL=1, which must refuse (exit 4) before any check runs; the
# real binary on PATH must not be picked instead. Offline; a few seconds.
#
#   tools/ci/deps-tool-negative.sh
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
want="$(cargo run -q -p fzkml-deps-ledger --locked -- tool-version cargo-deny)"
pass=0
fail=0

# case_ NAME VERSION_OUTPUT (empty: no binary at all, and PATH holds no cargo-deny)
case_() {
  local name="$1" output="$2" code=0 path="$PATH"
  rm -rf "$work/root"
  mkdir -p "$work/root/bin"
  if [[ -n "$output" ]]; then
    printf '#!/bin/sh\necho "%s"\n' "$output" > "$work/root/bin/cargo-deny"
    chmod +x "$work/root/bin/cargo-deny"
  else
    # Hide every real cargo-deny so "missing" really is missing: directories
    # holding one leave PATH, and their other tools (cargo, rustc, rustup
    # proxies) come back through symlinks.
    mkdir -p "$work/shim"
    path="$work/shim"
    while read -r d; do
      if [[ -x "$d/cargo-deny" ]]; then
        for tool in "$d"/*; do
          [[ "$(basename "$tool")" == cargo-deny ]] || ln -sf "$tool" "$work/shim/"
        done
      else
        path="$path:$d"
      fi
    done < <(printf '%s' "$PATH" | tr ':' '\n')
  fi
  PATH="$path" CARGO_DENY_ROOT="$work/root" DEPS_NO_INSTALL=1 GITHUB_STEP_SUMMARY=/dev/null \
    tools/ci/os-deps.sh > "$work/out.txt" 2>&1 || code=$?
  if [[ "$code" == 4 ]] && grep -q "version mismatch" "$work/out.txt" && ! grep -q "cargo deny check" "$work/out.txt"; then
    pass=$((pass + 1))
    printf 'refused  %-26s %s\n' "$name" "$(grep -m1 'version mismatch' "$work/out.txt")"
  else
    fail=$((fail + 1))
    printf 'WRONG    %-26s exit %s, expected 4 (version mismatch) before any check\n' "$name" "$code"
    tail -5 "$work/out.txt"
  fi
}

IFS=. read -r major minor patch <<<"$want"
case_ older-patch "cargo-deny $major.$minor.$((patch > 0 ? patch - 1 : 9))"
case_ newer-minor "cargo-deny $major.$((minor + 1)).0"
case_ pre-release-suffix "cargo-deny $want-rc.1"
case_ other-tool-name "cargo-audit $want"
case_ empty-output " "
case_ missing ""

echo "cargo-deny version cases: $pass refused as expected, $fail not"
echo "- cargo-deny exact-version cases: $pass refused as expected, $fail not (\`tools/ci/deps-tool-negative.sh\`)" >> "$summary"
[[ $fail -eq 0 ]]
