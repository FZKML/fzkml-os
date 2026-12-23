#!/usr/bin/env bash
# KOS-710: what changed in the unsafe inventory lately. Run by
# .github/workflows/os-security.yml and runnable locally from the root of a
# full clone.
#
#   tools/ci/inventory-diff.sh [DAYS]     (default: 7)
#
# Fails if the committed inventory does not match the code; that check is
# `fzkml-unsafe-audit check`. The difference itself is a report for the
# maintainer, not a failure: each change was judged in its own pull request.
set -euo pipefail

days="${1:-7}"
[[ "$days" =~ ^[0-9]+$ && "$days" -gt 0 ]] || { echo "DAYS must be a positive integer" >&2; exit 2; }
[[ "$(git rev-parse --is-shallow-repository)" == false ]] || { echo "needs the full history (fetch-depth: 0)" >&2; exit 2; }
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

cargo run -q -p fzkml-unsafe-audit --locked -- check

files=(unsafe-inventory.txt governance/unsafe-allowlist.toml)
# First parents only: what main itself was, not when a branch was written.
base="$(git rev-list -1 --first-parent --before="$days days ago" HEAD)"
[[ -n "$base" ]] || base="$(git rev-list --first-parent HEAD | tail -1)"
{
  echo "## Unsafe inventory: last $days days"
  echo
  echo "From \`${base:0:12}\` to \`$(git rev-parse --short=12 HEAD)\`."
  echo
  if git diff --quiet "$base" HEAD -- "${files[@]}"; then
    echo "No change."
  else
    git diff --shortstat "$base" HEAD -- "${files[@]}"
    echo
    echo '```diff'
    git diff --unified=0 "$base" HEAD -- "${files[@]}" > "${TMPDIR:-/tmp}/inventory-diff.$$"
    head -200 "${TMPDIR:-/tmp}/inventory-diff.$$"
    lines="$(wc -l < "${TMPDIR:-/tmp}/inventory-diff.$$")"
    rm -f "${TMPDIR:-/tmp}/inventory-diff.$$"
    echo '```'
    [[ "$lines" -le 200 ]] || echo "Cut at 200 of $lines lines."
  fi
  echo
} | tee -a "$summary"
