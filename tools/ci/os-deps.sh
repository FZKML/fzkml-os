#!/usr/bin/env bash
# KOS-009: dependency checks for the OS workspace. Run by
# .github/workflows/os-deps.yml and runnable locally from the repository root.
#
#   1. cargo-deny: advisories, licences, duplicate versions, sources (deny.toml)
#   2. fzkml-deps-ledger check: every input is in compliance/dependencies.toml
#   3. negative cases: the checks reject what they must (deps-negative.sh)
#
# Installs cargo-deny at the version the ledger names, unless that version is
# already on PATH.
set -euo pipefail

summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

want="$(cargo run -q -p fzkml-deps-ledger --locked -- tool-version cargo-deny)"
have="$(cargo deny --version 2>/dev/null | awk '{print $2}' || true)"
if [[ "$have" != "$want" ]]; then
  echo "== installing cargo-deny $want (found: ${have:-none})"
  cargo install --locked --quiet cargo-deny --version "$want"
fi
cargo deny --version

echo
echo "== cargo deny check"
cargo deny --locked check

echo
echo "== dependency ledger"
cargo run -q -p fzkml-deps-ledger --locked -- check

{
  echo "## Dependency checks"
  echo
  echo "- \`cargo deny --locked check\` (cargo-deny $want): advisories, bans, licences, sources ok"
  echo "- \`fzkml-deps-ledger check\`: ledger matches the repository; report up to date"
  echo
} >> "$summary"

echo
tools/ci/deps-negative.sh
