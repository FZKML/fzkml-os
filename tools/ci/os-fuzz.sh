#!/usr/bin/env bash
# KOS-102: run every cargo-fuzz target for a fixed time budget. Run by
# .github/workflows/os-fuzz.yml and runnable locally from the repository root.
#
#   tools/ci/os-fuzz.sh [SECONDS_PER_TARGET] [OUT_DIR] [TARGET]
#
# Installs the nightly toolchain and cargo-fuzz versions the dependency
# ledger names (compliance/dependencies.toml [[tool]]), checks each fuzz
# workspace with cargo-deny, then fuzzes each target seeded from its corpus.
# A crash, leak or timeout fails the run; the reproducer is copied to OUT_DIR
# along with every log. OUT_DIR is meant for an `untrusted-` artifact.
# TARGET runs that one target only (fuzz-negative.sh uses it); CI runs all.
set -euo pipefail

budget="${1:-60}"
out="${2:-target/os-fuzz}"
only="${3:-}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
[[ "$budget" =~ ^[0-9]+$ && "$budget" -gt 0 ]] || { echo "budget must be a positive integer" >&2; exit 2; }

# "crate-dir target seed-dir max-len"
targets=(
  "crates/fzkml-boot-info validate tests/vectors 65536"
  "crates/fzkml-elf parse tests/corpus 65536"
  "crates/fzkml-cpio cpio tests/corpus 65536"
  "crates/fzkml-graph model tests/corpus 65536"
  "crates/fzkml-package package tests/corpus 65536"
  "crates/fzkml-link link tests/corpus 65536"
  "crates/fzkml-acpi tables tests/corpus 65536"
  "crates/fzkml-syscall dispatch tests/corpus 4096"
  "crates/fzkml-pci config tests/corpus 4096"
  "crates/fzkml-virtio block tests/corpus 256"
  "crates/fzkml-virtio net tests/corpus-net 2048"
)
if [[ -n "$only" ]]; then
  for t in "${targets[@]}"; do
    [[ "$(cut -d' ' -f2 <<<"$t")" == "$only" ]] && chosen=("$t")
  done
  [[ -n "${chosen[*]:-}" ]] || { echo "no fuzz target named $only" >&2; exit 2; }
  targets=("${chosen[@]}")
fi

step() { printf '\n== %s\n' "$*"; }
tool() { cargo run -q -p fzkml-deps-ledger --locked -- tool-version "$1"; }

nightly="$(tool rust-nightly)"
fuzz_want="$(tool cargo-fuzz)"
deny_want="$(tool cargo-deny)"

step "toolchain $nightly"
rustup toolchain install "$nightly" --profile minimal
rustc "+$nightly" -V

install() {
  local name="$1" want="$2" have
  have="$(cargo "${name#cargo-}" --version 2>/dev/null | awk '{print $2}' || true)"
  if [[ "$have" != "$want" ]]; then
    step "installing $name $want (found: ${have:-none})"
    cargo install --locked --quiet "$name" --version "$want"
  fi
}
install cargo-fuzz "$fuzz_want"
install cargo-deny "$deny_want"
cargo fuzz --version

rm -rf "$out"
mkdir -p "$out"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

failed=0
rows=()
for t in "${targets[@]}"; do
  read -r dir name seeds max_len <<<"$t"
  step "cargo deny: $dir/fuzz"
  cargo deny --manifest-path "$dir/fuzz/Cargo.toml" --locked --config "$PWD/deny.toml" check

  step "fuzz $dir $name for ${budget}s"
  # FUZZ_CORPUS_DIR, if set, keeps the corpus between runs (KOS-710).
  corpus="${FUZZ_CORPUS_DIR:-$work}/$name-corpus"
  artifacts="$work/$name-artifacts"
  mkdir -p "$corpus" "$artifacts"
  log="$out/$name.log"
  status=0
  (cd "$dir" && cargo "+$nightly" fuzz run --fuzz-dir fuzz "$name" "$corpus" "$seeds" -- \
      -max_total_time="$budget" -max_len="$max_len" -timeout=10 -rss_limit_mb=2048 \
      -artifact_prefix="$artifacts/" -print_final_stats=1) > "$log" 2>&1 || status=$?
  runs="$(sed -n 's/^Done \([0-9]*\) runs.*/\1/p' "$log" | tail -1)"
  # A crash on a seed input ends the run before any `cov:` line. That must not
  # end this script here, before the reproducer is kept.
  cov="$(grep -o 'cov: [0-9]*' "$log" | tail -1 | awk '{print $2}' || true)"
  tail -5 "$log"
  if [[ "$status" -ne 0 ]]; then
    failed=1
    cp -r "$artifacts" "$out/$name-artifacts"
    rows+=("| \`$name\` | $dir | **failed** (exit $status) | ${runs:-?} | ${cov:-?} |")
  else
    rows+=("| \`$name\` | $dir | ok | ${runs:-?} | ${cov:-?} |")
  fi
done

{
  echo "## Fuzzing (${budget}s per target, $nightly, cargo-fuzz $fuzz_want)"
  echo
  echo "| Target | Crate | Result | Runs | Coverage (edges) |"
  echo "|---|---|---|---|---|"
  printf '%s\n' "${rows[@]}"
  echo
} | tee -a "$summary"

exit "$failed"
