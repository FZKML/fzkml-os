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
#
# OUT_DIR/results.json gives every target one `reason` and the exit status of
# its last step. Only `found` passes; an exit status alone never does:
#
#   found            the fuzzer's own check failed, and the input is kept
#   not-found        the time was up
#   found-elsewhere  a panic, but not in the fuzzer's own check
#   input-timeout    one input took longer than 10 s
#   out-of-memory    the memory limit
#   no-input-kept    the check failed, but there is no input to show for it
#   hung             the fuzzer did not stop by itself
#   other-stop       it ended in a way that is none of these
#   build-failed, no-seeds, seeds-failed    nothing was tried
#   no-result        this script did not get as far as a result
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
)

nightly="$(cargo run -q -p fzkml-deps-ledger --locked -- tool-version rust-nightly)"
rm -rf "$out"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
# The bugs are planted in a copy. This shows that the checkout stays as it was.
tree_digest() { git ls-files -z --cached --others --exclude-standard | xargs -0 sha256sum | sha256sum | cut -c1-64; }
tree="$(tree_digest)"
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
     # A sum that overflows would panic in the parser itself, before the
     # fuzzer's own check, so that case stays refused.
     "if end > bar.size && bar.address.checked_add(end).is_none() {"),
    ("fzkml-virtio/src/block.rs",
     "        self.gone = true;\n",
     ""),
    ("fzkml-virtio/src/net.rs",
     "        self.gone = true;\n",
     ""),
]
for path, old, new in edits:
    text = open(f"{root}/{path}").read()
    assert text.count(old) == 1, f"{path}: expected one {old!r}, found {text.count(old)}"
    open(f"{root}/{path}", "w").write(text.replace(old, new))
PY

# The reason for the end of a fuzzer run, from its exit status, log and inputs.
reason() { # reason STATUS LOG ARTIFACTS
  local status="$1" log="$2" panic
  # The first panic is the cause; what follows can be its echo.
  panic="$(grep -m1 'panicked at ' "$log" || true)"
  if [[ "$status" -eq 0 ]]; then echo not-found
  elif [[ "$status" -eq 124 || "$status" -eq 137 ]]; then echo hung
  elif grep -q '^SUMMARY: libFuzzer: timeout' "$log"; then echo input-timeout
  elif grep -q '^SUMMARY: libFuzzer: out-of-memory' "$log"; then echo out-of-memory
  elif [[ "$panic" =~ panicked\ at\ (.*/)?src/fuzz(_net)?\.rs: ]]; then
    if [[ -n "$(find "$3" -name 'crash-*' -size +0)" ]]; then echo found; else echo no-input-kept; fi
  elif [[ -n "$panic" ]]; then echo found-elsewhere
  else echo other-stop
  fi
}

run_case() { # run_case CRATE TARGET SEEDS CHECK; writes OUT/TARGET.result
  local crate="$1" name="$2" seeds="$3" check="$4" dir corpus status=0 why="" started log="$out/$2.log"
  local -a files
  dir="$work/tree/crates/$crate"
  corpus="$work/$name-corpus"
  mkdir -p "$corpus" "$out/$name-artifacts"
  : > "$log"
  started="$SECONDS"
  # shellcheck disable=SC2206 # the pattern is meant to expand
  files=("$dir"/$seeds)
  fuzz() { # fuzz LIMIT OPTION...: a run that does not end by itself is stopped
    local limit="$1"
    shift
    (cd "$dir" && timeout --kill-after=10 "$limit" cargo "+$nightly" fuzz run --fuzz-dir fuzz "$name" "$corpus" -- \
      -max_len=65536 -timeout=10 -rss_limit_mb=2048 -artifact_prefix="$out/$name-artifacts/" "$@") >> "$log" 2>&1
  }
  if [[ ! -f "${files[0]}" ]]; then
    why=no-seeds
  elif (cd "$dir" && cargo "+$nightly" fuzz build --fuzz-dir fuzz "$name") >> "$log" 2>&1 || { status=$?; false; }; then
    cp "${files[@]}" "$corpus/"
    if fuzz 120 -runs=0 || { status=$?; false; }; then
      started="$SECONDS"
      : > "$log" # the log of the run that counts
      fuzz "$((budget + 60))" -max_total_time="$budget" || status=$?
      why="$(reason "$status" "$log" "$out/$name-artifacts")"
    else
      why=seeds-failed # they fail alone, so this would prove nothing
    fi
  else
    why=build-failed
  fi
  printf '%s %s %s %s %s %s\n' "$crate" "$name" "$check" "$why" "$status" "$((SECONDS - started))" > "$out/$name.result"
  if [[ "$why" != found ]]; then
    echo "FAILED: $name: $why (exit $status)"
    grep -m1 -A1 'panicked at ' "$log" || true
    tail -15 "$log"
    return 1
  fi
  echo "ok: $name: found in $((SECONDS - started))s"
}

started="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
pids=()
names=()
for c in "${cases[@]}"; do
  read -r crate name seeds check <<<"$c"
  names+=("$crate $name $check")
  run_case "$crate" "$name" "$seeds" "$check" &
  pids+=("$!")
done
failed=0
for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
unchanged=true
[[ "$(tree_digest)" == "$tree" ]] || { unchanged=false; failed=1; echo "FAILED: the checkout changed during the run"; }

python3 -I - "$out" "$budget" "$nightly" "$(cargo "+$nightly" fuzz --version)" "$started" "$SECONDS" "$unchanged" "${names[@]}" <<'PY' | tee -a "$summary" || failed=1
import json, os, pathlib, sys
out, budget, nightly, cargo_fuzz, started, seconds, unchanged, *names = sys.argv[1:]
targets = []
for crate, name, check in map(str.split, names):
    try:
        fields = (pathlib.Path(out) / f"{name}.result").read_text().split()
        reason, status, took = fields[3], int(fields[4]), int(fields[5])
    except (OSError, ValueError, IndexError):
        reason, status, took = "no-result", None, None
    inputs = sorted(p.name for p in (pathlib.Path(out) / f"{name}-artifacts").glob("*") if p.stat().st_size)
    targets.append({"crate": crate, "target": name, "check_removed": check, "reason": reason, "exit_status": status,
                    "seconds": took, "inputs": inputs})
result = {"budget_seconds": int(budget), "started_utc": started, "seconds": int(seconds), "checkout_unchanged": unchanged == "true",
          "tools": {"rust_nightly": nightly, "cargo_fuzz": cargo_fuzz.removeprefix("cargo-fuzz ")},
          "run": {k: os.environ.get(f"GITHUB_{k.upper()}") for k in ("sha", "run_id", "run_attempt")}, "targets": targets}
(pathlib.Path(out) / "results.json").write_text(json.dumps(result, indent=2) + "\n")
print(f"## Seeded parser bugs (budget {budget}s each, {nightly}, {cargo_fuzz})\n")
print("| Target | Check removed | Result | Exit | Time |\n|---|---|---|---|---|")
for t in targets:
    reason = t["reason"] if t["reason"] == "found" else f"**{t['reason']}**"
    print(f"| `{t['target']}` | {t['check_removed']} | {reason} | {t['exit_status']} | {t['seconds']} s |")
print()
sys.exit(any(t["reason"] != "found" for t in targets))
PY
exit "$failed"
