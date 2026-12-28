#!/usr/bin/env bash
# KOS-710: prove that the fuzz budget is long enough to find a parser bug.
# Run by .github/workflows/os-security.yml and runnable locally from the
# repository root, once tools/ci/os-fuzz.sh has installed the tools.
#
#   tools/ci/fuzz-seeded.sh [SECONDS] [OUT_DIR]   (default: 120, target/fuzz-seeded)
#
# For each parser, in a copy of the tree, one validation check is removed.
# The fuzzer starts from the parser's valid fixtures only. They must run
# clean on the broken parser, so the bug cannot be hit by replaying a file:
# the fuzzer has to find it. It must do so within SECONDS, and keep the
# input. The parsers run at the same time.
set -euo pipefail

budget="${1:-120}"
out="${2:-target/fuzz-seeded}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
[[ "$budget" =~ ^[0-9]+$ && "$budget" -gt 0 ]] || { echo "SECONDS must be a positive integer" >&2; exit 2; }

# "crate target seeds check removed"
cases=(
  "fzkml-boot-info validate tests/vectors/valid-*.bin MemoryMapOverlap"
  "fzkml-elf parse tests/corpus/valid-*.elf SegmentsOverlap"
  "fzkml-acpi tables tests/corpus/*.bin local-APIC-alignment"
  "fzkml-syscall dispatch tests/corpus/*.bin 32-bit-arguments"
  "fzkml-cpio cpio tests/corpus/*.cpio absolute-paths"
  "fzkml-pci config tests/corpus/*.bin MSI-X-table-bounds"
  "fzkml-virtio block tests/corpus/honest.bin block-device-given-up"
  "fzkml-virtio net tests/corpus-net/both-ways.bin network-device-given-up"
  "fzkml-graph model tests/corpus/*.fzmodel value-range"
  "fzkml-package package tests/corpus/*.fzpkg system-endpoint-rights"
  "fzkml-link link tests/corpus/*.bin first-failure-is-the-end"
)

nightly="$(cargo run -q -p fzkml-deps-ledger --locked -- tool-version rust-nightly)"
rm -rf "$out"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/tree"
git ls-files -z --cached --others --exclude-standard | xargs -0 tar -cf - | tar -xf - -C "$work/tree"

python3 -I - "$work/tree/crates" <<'PY'
import sys
root = sys.argv[1]
edits = [
    ("fzkml-boot-info/src/validate.rs",
     ".any(|w| w[0].end() > u128::from(w[1].phys_start.get()))",
     ".any(|_| false)"),
    ("fzkml-elf/src/lib.rs",
     "if prev.is_some_and(|q| q.vaddr_end() > u128::from(p.p_vaddr)) {",
     "if prev.is_some_and(|_| false) {"),
    ("fzkml-acpi/src/lib.rs",
     'return Err(bad("local APIC address is not page aligned"));',
     ""),
    ("fzkml-syscall/src/lib.rs",
     "if bits < 64 && a >> bits != 0 {",
     "if i >= call.arg_count() && a != 0 {"),
    ("fzkml-cpio/src/lib.rs",
     '!matches!(part, "" | "." | "..")',
     '!matches!(part, "." | "..")'),
    ("fzkml-pci/src/lib.rs",
     "if end > bar.size {",
     "if false {"),
    ("fzkml-virtio/src/block.rs",
     "        self.gone = true;\n",
     ""),
    ("fzkml-virtio/src/net.rs",
     "        self.gone = true;\n",
     ""),
    ("fzkml-package/src/lib.rs",
     "grant.rights != Right::Send.bit() || grant.badge != 0",
     "grant.badge != 0"),
    ("fzkml-link/src/lib.rs",
     "self.state = State::Failed;",
     ""),
    ("fzkml-graph/src/plan.rs",
     "Range::new(least, most)",
     "Some(Range { min: least as i32, max: most as i32 })"),
]
for path, old, new in edits:
    text = open(f"{root}/{path}").read()
    assert text.count(old) == 1, f"{path}: expected one {old!r}, found {text.count(old)}"
    open(f"{root}/{path}", "w").write(text.replace(old, new))
PY

run_case() { # run_case CRATE TARGET SEEDS CHECK; writes OUT/TARGET.row
  local crate="$1" name="$2" seeds="$3" check="$4" dir corpus found status=0 took log="$out/$2.log"
  local -a files
  dir="$work/tree/crates/$crate"
  corpus="$work/$name-corpus"
  mkdir -p "$corpus" "$out/$name-artifacts"
  fail() { echo "| \`$name\` | $check | **$1** |" > "$out/$name.row"; echo "FAILED: $name: $1"; tail -15 "$log"; return 1; }
  # shellcheck disable=SC2206 # the pattern is meant to expand
  files=("$dir"/$seeds)
  [[ -f "${files[0]}" ]] || { fail "no seed matches $seeds"; return 1; }
  cp "${files[@]}" "$corpus/"
  fuzz() {
    (cd "$dir" && cargo "+$nightly" fuzz run --fuzz-dir fuzz "$name" "$corpus" -- \
      -max_len=65536 -timeout=10 -rss_limit_mb=2048 -artifact_prefix="$out/$name-artifacts/" "$@")
  }
  fuzz -runs=0 > "$log" 2>&1 || { fail "the seeds alone fail, so this proves nothing"; return 1; }
  took="$SECONDS"
  fuzz -max_total_time="$budget" >> "$log" 2>&1 || status=$?
  took=$((SECONDS - took))
  [[ "$status" -ne 0 ]] || { fail "not found in ${budget}s"; return 1; }
  grep -q "panicked at .*src/fuzz\(_net\)\?.rs" "$log" || { fail "stopped for another reason"; return 1; }
  found="$(find "$out/$name-artifacts" -name 'crash-*' -size +0 | head -1)"
  [[ -n "$found" ]] || { fail "found, but no input kept"; return 1; }
  echo "| \`$name\` | $check | found in ${took}s |" > "$out/$name.row"
  echo "ok: $name: found in ${took}s, input kept as $(basename "$found")"
}

pids=()
for c in "${cases[@]}"; do
  read -r crate name seeds check <<<"$c"
  run_case "$crate" "$name" "$seeds" "$check" &
  pids+=("$!")
done
failed=0
for pid in "${pids[@]}"; do wait "$pid" || failed=1; done

{
  echo "## Seeded parser bugs (budget ${budget}s each)"
  echo
  echo "| Target | Check removed | Result |"
  echo "|---|---|---|"
  cat "$out"/*.row
  echo
} | tee -a "$summary"
exit "$failed"
