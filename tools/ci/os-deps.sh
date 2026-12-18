#!/usr/bin/env bash
# KOS-009: dependency checks for the OS workspace. Run by
# .github/workflows/os-deps.yml and runnable locally from the repository root.
#
#   1. cargo-deny: advisories, licences, duplicate versions, sources (deny.toml)
#   2. fzkml-deps-ledger check: every input is in compliance/dependencies.toml
#   3. negative cases: the checks reject what they must (deps-negative.sh,
#      deps-tool-negative.sh)
#
# cargo-deny is the exact version the ledger names. It is looked for in
# CARGO_DENY_ROOT/bin (a directory a CI cache may restore; default: none,
# use PATH) and accepted only if `cargo-deny --version` prints exactly
# "cargo-deny <version>". Anything else (missing, another version, a suffix)
# is reinstalled with `cargo install --locked --force` into that root, then
# verified again. DEPS_NO_INSTALL=1 refuses to install instead (exit 4).
#
# The advisory database is never cached and never used offline: cargo-deny
# fetches it in every run, and the HEAD commit and its date are reported.
# DEPS_MAX_DB_AGE_DAYS (the weekly run sets it) fails when the fetched
# database's newest commit is older than that: a sign the fetch did not
# really refresh it.
#
# Timings of the install and the check are printed and put in the summary.
set -euo pipefail

summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
root_dir="${CARGO_DENY_ROOT:-}"
max_age="${DEPS_MAX_DB_AGE_DAYS:-}"
now() { date +%s.%N; }
secs() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.1f", b - a }'; }

want="$(cargo run -q -p fzkml-deps-ledger --locked -- tool-version cargo-deny)"
[[ "$want" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "ledger cargo-deny version '$want' is not x.y.z" >&2; exit 2; }
if [[ -n "$root_dir" ]]; then
  mkdir -p "$root_dir/bin"
  export PATH="$root_dir/bin:$PATH"
fi

# Prints the version cargo-deny reports, or nothing.
have_version() { cargo-deny --version 2>/dev/null | awk 'NR == 1 && $1 == "cargo-deny" { print $2 }' || true; }

source="cache or PATH"
install_secs="0.0"
have="$(have_version)"
if [[ "$have" != "$want" ]]; then
  if [[ "${DEPS_NO_INSTALL:-0}" == 1 ]]; then
    echo "error: cargo-deny version mismatch: found '${have:-none}', the ledger pins $want (DEPS_NO_INSTALL=1)" >&2
    exit 4
  fi
  echo "== installing cargo-deny $want (found: ${have:-none})"
  start="$(now)"
  install_args=(--locked --quiet --force cargo-deny --version "=$want")
  [[ -n "$root_dir" ]] && install_args+=(--root "$root_dir")
  cargo install "${install_args[@]}"
  install_secs="$(secs "$start" "$(now)")"
  source="cargo install ($install_secs s)"
  have="$(have_version)"
  if [[ "$have" != "$want" ]]; then
    echo "error: cargo-deny version mismatch after install: found '${have:-none}', want $want" >&2
    exit 4
  fi
fi
binary="$(command -v cargo-deny)"
digest="$(sha256sum "$binary" | awk '{print $1}')"
echo "cargo-deny $have at $binary (sha256 $digest; from $source)"

echo
echo "== cargo deny check (advisory database fetched fresh)"
start="$(now)"
cargo deny --locked check
check_secs="$(secs "$start" "$(now)")"
echo "cargo deny check: $check_secs s"

db_line="unknown"
db="$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/advisory-dbs/*/ 2>/dev/null | head -1 || true)"
if [[ -n "$db" ]] && db_line="$(git -C "$db" log -1 --format='%H %cI' 2>/dev/null)"; then
  echo "advisory database: $db_line"
  if [[ -n "$max_age" ]]; then
    age_days=$(( ( $(date +%s) - $(git -C "$db" log -1 --format=%ct) ) / 86400 ))
    if (( age_days > max_age )); then
      echo "error: the advisory database's newest commit is $age_days days old (limit $max_age): the fetch did not refresh it" >&2
      exit 5
    fi
  fi
elif [[ -n "$max_age" ]]; then
  echo "error: no advisory database found under ${CARGO_HOME:-$HOME/.cargo}/advisory-dbs" >&2
  exit 5
fi

echo
echo "== dependency ledger"
cargo run -q -p fzkml-deps-ledger --locked -- check

{
  echo "## Dependency checks"
  echo
  echo "- \`cargo deny --locked check\` (cargo-deny $want, from $source; check ${check_secs} s): advisories, bans, licences, sources ok"
  echo "- cargo-deny binary sha256 \`$digest\`"
  echo "- RustSec advisory database (fetched this run, never cached): \`$db_line\`"
  echo "- \`fzkml-deps-ledger check\`: ledger matches the repository; report up to date"
  echo
} >> "$summary"

echo
tools/ci/deps-negative.sh
echo
tools/ci/deps-tool-negative.sh
